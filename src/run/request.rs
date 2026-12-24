//! One request boundary: steering admission, frozen tool view, modality and spend reservation.
use super::*;
pub(super) struct RequestInputs {
    pub instructions: Option<String>,
    pub snapshot: crate::plugins::services::RuntimeSnapshot,
    pub options: ModelOptions,
    pub definitions: Vec<crate::tool::ToolDefinition>,
    pub items: Vec<ModelItem>,
}
impl RequestInputs {
    pub(super) fn estimated_input(&self) -> u64 {
        crate::model::estimate_request_tokens(
            self.instructions.as_deref(),
            &self.items,
            &self.definitions,
        )
        .saturating_add(self.options.request_overhead_tokens())
    }
}

impl Run<'_> {
    pub(super) fn claim_steering(
        &self,
        state: &mut StepState,
        events: &mut dyn EventSink,
    ) -> Result<(), RunError> {
        while let Some(pending) = self.steering.pop() {
            self.apply_pending(pending, state, events)?;
        }
        // Initial admission already supplies this request's human input.
        // Deferred input is one-per-step; legacy steering still drains as before.
        if state.turn > 1
            && let Some(pending) = self.steering.inputs().claim(false)
        {
            self.apply_pending(pending, state, events)?;
        }
        Ok(())
    }

    fn apply_pending(
        &self,
        pending: crate::message::PendingMessage,
        state: &mut StepState,
        events: &mut dyn EventSink,
    ) -> Result<(), RunError> {
        crate::wire::share_frames::validate(self.project, &pending, &pending.content, false)
            .map_err(|error| state.fail(events, &self.steering, error.to_string()))?;
        let parts = pending.model_parts().map_err(|error| {
            state.fail(
                events,
                &self.steering,
                format!("steering image projection failed: {error}"),
            )
        })?;
        let request_digest = pending
            .client_message_id
            .as_ref()
            .map(|_| pending.request_digest());
        events.emit(RunEvent::SteeringApplied {
            message: pending.content.clone(),
            client_message_id: pending.client_message_id.clone(),
            request_digest,
            receipt: None,
        });
        state.items.push(ModelItem::User { content: parts });
        // A fresh human input is the strongest new information: it re-arms the
        // no-progress correction (repeated evidence still corrects immediately,
        // but the user's new words must not inherit the previous fuse). The
        // seen-evidence ledger itself stays.
        state.repeat.note_user_input();
        Ok(())
    }
    fn apply_runtime_prefix(
        &mut self,
        snapshot: &crate::plugins::services::RuntimeSnapshot,
        options: &mut ModelOptions,
    ) {
        let reconciled = self.runtime_prefix_tracker.reconcile(
            snapshot.request_prefix(),
            self.capabilities.supports_in_history_system_updates(),
        );
        options.request_prefix = reconciled.request_prefix;
        options.runtime_updates = reconciled.runtime_updates;
    }

    pub(super) fn prepare_request(
        &mut self,
        state: &mut StepState,
    ) -> Result<RequestInputs, String> {
        let snapshot = self
            .dynamic_instructions
            .as_ref()
            .map(|source| source.snapshot())
            .transpose()
            .map_err(|error| format!("project instructions failed: {error}"))?
            .flatten();
        let snapshot = self.runtime_context.snapshot(snapshot);
        let mut options = self.model_options.clone();
        self.apply_runtime_prefix(&snapshot, &mut options);
        options.request_tail = snapshot.request_tail(options.request_tail.as_deref());
        if !self.cancel.is_cancelled()
            && let Some(notice) = self.request_notice.as_mut().and_then(|notice| notice())
        {
            let tail = options.request_tail.get_or_insert_with(String::new);
            if !tail.is_empty() {
                tail.push('\n');
            }
            tail.push_str(&notice);
        }
        let instructions = self
            .instructions
            .as_ref()
            .filter(|text| !text.is_empty())
            .cloned();
        let definitions = self.tool_definitions.as_deref().map_or_else(
            || self.tools.definitions_for(&self.tool_access),
            |defs| defs.to_vec(),
        );
        if let Some(manager) = &mut self.context_manager {
            manager.maintain(
                &mut state.items,
                &mut state.usage,
                instructions.as_deref(),
                &definitions,
                &options,
            )?;
            if manager.take_history_change() {
                state.repeat.clear();
                self.runtime_prefix_tracker.reset();
                self.apply_runtime_prefix(&snapshot, &mut options);
            }
        }
        if self.cancel.is_cancelled() {
            return Ok(RequestInputs {
                instructions,
                snapshot,
                options,
                definitions,
                items: Vec::new(),
            });
        }
        let (items, _) = crate::model::project_items_for_image_budget(
            &state.items,
            instructions.as_deref(),
            &definitions,
            &options,
        )?;
        crate::model::modality_preflight(&items, &self.capabilities, self.active_model_id())?;
        self.fit_request_output(&mut options, instructions.as_deref(), &items, &definitions);
        Ok(RequestInputs {
            instructions,
            snapshot,
            options,
            definitions,
            items,
        })
    }

    fn fit_request_output(
        &self,
        options: &mut crate::model::ModelOptions,
        instructions: Option<&str>,
        items: &[crate::model::ModelItem],
        definitions: &[crate::tool::ToolDefinition],
    ) {
        let input = match &self.context_manager {
            Some(manager) => manager.measure_input(instructions, items, definitions, options),
            None => crate::model::estimate_request_tokens(instructions, items, definitions)
                .saturating_add(options.request_overhead_tokens()),
        };
        options.output_limit =
            crate::model::fit_output_limit(options.output_limit, self.context_window, input);
    }

    /// 故障转移切换模型后按新路由元数据重建本次请求输入，不重复触发历史维护。
    pub(super) fn rebuild_request_for_model(
        &mut self,
        instructions: Option<String>,
        state: &StepState,
    ) -> Result<RequestInputs, String> {
        let snapshot = self
            .dynamic_instructions
            .as_ref()
            .map(|source| source.snapshot())
            .transpose()
            .map_err(|error| format!("project instructions failed: {error}"))?
            .flatten();
        let snapshot = self.runtime_context.snapshot(snapshot);
        let mut options = self.model_options.clone();
        let reconciled = self.runtime_prefix_tracker.reconcile(
            snapshot.request_prefix(),
            self.capabilities.supports_in_history_system_updates(),
        );
        options.request_prefix = reconciled.request_prefix;
        options.runtime_updates = reconciled.runtime_updates;
        options.request_tail = snapshot.request_tail(self.base_request_tail.as_deref());
        let definitions = self.tool_definitions.as_deref().map_or_else(
            || self.tools.definitions_for(&self.tool_access),
            |defs| defs.to_vec(),
        );
        let (items, _) = crate::model::project_items_for_image_budget(
            &state.items,
            instructions.as_deref(),
            &definitions,
            &options,
        )?;
        crate::model::modality_preflight(&items, &self.capabilities, self.active_model_id())?;
        self.fit_request_output(&mut options, instructions.as_deref(), &items, &definitions);
        Ok(RequestInputs {
            instructions,
            snapshot,
            options,
            definitions,
            items,
        })
    }

    pub(super) fn reserve_request(&self, request: &RequestInputs) -> Result<(), String> {
        if let Some(ledger) = &self.spend_ledger {
            if ledger.exceeds_cap() {
                let used = ledger.used();
                let cap = ledger.cap.expect("exceeds_cap implies a cap");
                return Err(format!(
                    "run token budget exceeded: used {used} / cap {cap} tokens (input+output; raise or disable via /model — a new run restarts the count)"
                ));
            }
            let output_limit = u64::from(request.options.output_limit.unwrap_or(4096));
            ledger.reserve(request.estimated_input().saturating_add(output_limit));
        }
        Ok(())
    }
}
