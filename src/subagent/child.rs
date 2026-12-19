use super::*;
use crate::event::{EventSink, RunEvent};
use crate::model::{ModelEvent, ModelItem, ModelOptions, RunSpendLedger, estimate_request_tokens};
use crate::permission::AllowAll;
use crate::tool::{ToolAccessPolicy, ToolDefinition};
use crate::{Run, RunError, RunOutput};

impl SubagentService {
    pub(super) fn run_one(
        self: &Arc<Self>,
        binding: RunBinding,
        id: String,
        input_digest: String,
        task: SubagentTask,
        parent_cancel: &CancelToken,
    ) -> Result<SubagentResult, String> {
        let deadline = Instant::now() + Duration::from_secs(task.timeout_secs);
        let cancel = parent_cancel.child_with_deadline(deadline);
        let worker = self.register_worker(&binding.session, &id, &task, cancel.clone())?;
        let started = Instant::now();
        let definitions: Arc<[ToolDefinition]> = self
            .tools
            .definitions_for(&ToolAccessPolicy::readonly_child())
            .into();
        let items = vec![ModelItem::user_text(child_prompt(&task))];
        let input = estimate_request_tokens(Some(task.role.instructions()), &items, &definitions);
        let budget = Arc::new(RunSpendLedger::new(Some(task.max_tokens)));
        let mut events = ChildEvents::new(&worker);
        let (output, usage, stop_reason) = if input >= task.max_tokens {
            let message = format!(
                "child request estimate {input} reaches token cap {}; narrow the task or increase delegate_readonly max_tokens",
                task.max_tokens
            );
            (message, Usage::default(), "error")
        } else {
            self.execute_child(
                &binding,
                &task,
                ChildInput { items, definitions },
                &cancel,
                &budget,
                &mut events,
            )
        };
        // A provider panic can unwind between reserve and settlement.
        budget.commit_pending();
        let stop_reason = if worker.begin_settlement() {
            "aborted"
        } else {
            stop_reason
        };
        let output = truncate_utf8(&output, MAX_CHILD_OUTPUT_BYTES);
        let result = SubagentResult {
            id,
            role: task.role,
            output_digest: sha256(output.as_bytes()),
            output,
            stop_reason: stop_reason.into(),
            usage,
            charged_tokens: budget.committed(),
            elapsed_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            tools: events.tools.into_iter().collect(),
            input_digest,
        };
        let saved = binding
            .journal
            .append(
                NewSessionEvent::new("clat/subagent", lifecycle_end(&result, &binding, &task))
                    .log_only(),
            )
            .and_then(|_| binding.journal.flush());
        worker.finish(&result, saved.as_ref().err().map(String::as_str));
        saved?;
        Ok(result)
    }

    fn execute_child(
        &self,
        binding: &RunBinding,
        task: &SubagentTask,
        input: ChildInput,
        cancel: &CancelToken,
        ledger: &Arc<RunSpendLedger>,
        events: &mut ChildEvents<'_>,
    ) -> (String, Usage, &'static str) {
        let config = super::budget::child_model_config(binding.config.clone());
        let context_window = config.max_context_tokens;
        let options = ModelOptions {
            output_limit: config.output_limit,
            temperature: config.temperature,
            parallel_tool_calls: Some(false),
            ..ModelOptions::default()
        };
        let providers = Arc::clone(&self.providers);
        let ledger = Arc::clone(ledger);
        let credentials = binding.credentials.clone();
        let capabilities = config.capabilities.clone();
        let mut model = crate::providers::retry_model(
            config.protocol.to_string(),
            config.model.clone(),
            Box::new(move || {
                let model = providers.build(&config, &credentials)?;
                Ok(Box::new(super::budget::BudgetedModel::new(
                    model,
                    Arc::clone(&ledger),
                )))
            }),
        );
        let mut run = Run::new(model.as_mut(), &self.tools, &AllowAll, &self.project)
            .with_model_options(options)
            .with_context_window(context_window)
            .with_cancel_token(cancel.clone())
            .with_tool_access(ToolAccessPolicy::readonly_child())
            .with_tool_definitions(input.definitions)
            .with_instructions(task.role.instructions())
            .with_capabilities(capabilities)
            // OpenCode assigns a child's requests to the parent's gateway session.
            .with_session_id(Some(binding.session.to_string()));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run.execute_with_items(
                input.items,
                crate::message::MessageContent::text(task.task.clone()),
                None,
                events,
            )
        }));
        child_outcome(outcome, cancel.is_cancelled() || events.cancelled)
    }
}

struct ChildInput {
    items: Vec<ModelItem>,
    definitions: Arc<[ToolDefinition]>,
}

fn child_outcome(
    outcome: std::thread::Result<Result<RunOutput, RunError>>,
    cancelled: bool,
) -> (String, Usage, &'static str) {
    match outcome {
        Ok(Ok(done)) => (
            done.text,
            done.usage,
            if cancelled { "aborted" } else { "completed" },
        ),
        Ok(Err(error)) => {
            let (message, _, usage, _) = error.into_parts();
            (message, usage, if cancelled { "aborted" } else { "error" })
        }
        Err(payload) => (
            format!(
                "subagent panicked: {}",
                crate::plugin::panic_message(payload)
            ),
            Usage::default(),
            "error",
        ),
    }
}

struct ChildEvents<'a> {
    worker: &'a super::supervision::WorkerGuard,
    tools: BTreeSet<String>,
    cancelled: bool,
    completed_usage: Usage,
    model_usage: Usage,
    recent_text: String,
    last_preview: Instant,
}

impl<'a> ChildEvents<'a> {
    fn new(worker: &'a super::supervision::WorkerGuard) -> Self {
        Self {
            worker,
            tools: BTreeSet::new(),
            cancelled: false,
            completed_usage: Usage::default(),
            model_usage: Usage::default(),
            recent_text: String::new(),
            last_preview: Instant::now(),
        }
    }

    fn show_text(&mut self, delta: &str) {
        self.recent_text.push_str(delta);
        let mut trim = self.recent_text.len().saturating_sub(8192);
        while !self.recent_text.is_char_boundary(trim) {
            trim += 1;
        }
        self.recent_text.drain(..trim);
        if self.last_preview.elapsed() >= Duration::from_millis(250) {
            self.worker.preview(&self.recent_text);
            self.last_preview = Instant::now();
        }
    }
}

impl EventSink for ChildEvents<'_> {
    fn emit(&mut self, event: RunEvent) {
        match event {
            RunEvent::ToolStarted { tool, .. } => {
                self.tools.insert(tool);
            }
            RunEvent::RunCancelled { .. } => self.cancelled = true,
            RunEvent::ModelRequested { .. } => {
                self.completed_usage
                    .add_assign(&std::mem::take(&mut self.model_usage));
            }
            RunEvent::ModelStream {
                event: ModelEvent::Usage(usage),
                ..
            } => {
                self.model_usage = usage;
                let mut total = self.completed_usage.clone();
                total.add_assign(&self.model_usage);
                self.worker.usage(&total);
            }
            RunEvent::ModelStream {
                event: ModelEvent::TextDelta { delta },
                ..
            } => {
                self.show_text(&delta);
            }
            _ => {}
        }
    }
}
