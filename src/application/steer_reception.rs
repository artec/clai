//! 前台快模型即时接待与智能分流协调器（ephemeral，永不写入主会话 journal）。
//!
//! 职责边界：
//! - 仅在主运行活跃且用户发起「插话」（`NextStep`）时并发触发；
//! - 主运行（后厨）绝不被粗暴打断，仍按安全边界推进；
//! - 快模型首行输出路由标签 `[[HANDLED]]` / `[[PASS]]`，第 2 行起流式输出自然语言答复；
//! - 纯文本问答/查进度（`[[HANDLED]]`）在安全完结后原子撤回队列条目，不打扰主模型；
//! - 含附件/引用/会话分享、任何报错/取消/超时或 `[[PASS]]` 一律 fail-open 立刻放行主模型。

use super::*;
use crate::event::RunEvent;
use crate::model::ModelEvent;
use crate::plugins::services::UtilityTask;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 前台快模型决定是否拦截的硬性暂挂上限，防止快模型异常拖慢主模型。
pub(crate) const TRIAGE_HOLD_LIMIT: Duration = Duration::from_secs(3);
const MAX_HEADER_BYTES: usize = 32;
const MAX_RECENT_TOOLS: usize = 6;
const MAX_ASSISTANT_TAIL_CHARS: usize = 600;
const MAX_CONTEXT_CHARS: usize = 2400;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerReceptionPhase {
    Started,
    Delta,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerReceptionVerdict {
    Pending,
    Pass,
    Handled,
    Interrupt,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SteerReceptionEvent {
    pub session_id: String,
    pub input_id: String,
    pub input_text: String,
    pub phase: SteerReceptionPhase,
    pub verdict: SteerReceptionVerdict,
    pub delta: String,
    pub text: String,
    pub withdrawn: bool,
    #[serde(default)]
    pub interrupted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// 主运行实时只读活动快照，供前台快模型回答“做到哪了”等进度问题。
#[derive(Default)]
pub(crate) struct LiveRunActivity {
    active: bool,
    session_id: Option<SessionId>,
    turn: usize,
    phase: &'static str,
    active_tool: Option<String>,
    recent_tools: VecDeque<String>,
    assistant_tail: String,
}

impl LiveRunActivity {
    pub(crate) fn begin(&mut self, session_id: SessionId) {
        self.active = true;
        self.session_id = Some(session_id);
        self.turn = 1;
        self.phase = "thinking";
        self.active_tool = None;
        self.recent_tools.clear();
        self.assistant_tail.clear();
    }

    pub(crate) fn finish(&mut self) {
        self.active = false;
        self.active_tool = None;
    }

    pub(crate) fn observe(&mut self, event: &RunEvent) {
        match event {
            RunEvent::ModelRequested { turn, .. } => {
                self.active = true;
                self.turn = *turn;
                self.phase = "thinking";
                self.active_tool = None;
            }
            RunEvent::ModelStream {
                event: ModelEvent::ReasoningDelta { .. },
                ..
            } => {
                self.phase = "thinking";
            }
            RunEvent::ModelStream {
                event: ModelEvent::TextDelta { delta },
                ..
            } => {
                self.phase = "streaming";
                append_bounded_tail(&mut self.assistant_tail, delta, MAX_ASSISTANT_TAIL_CHARS);
            }
            RunEvent::ToolRequested { call, .. } => {
                self.phase = "running_tool";
                self.active_tool = Some(call.name.clone());
            }
            RunEvent::ToolFinished { result } => {
                self.active_tool = None;
                self.phase = "thinking";
                let status = if result.is_error { "error" } else { "ok" };
                self.recent_tools
                    .push_back(format!("{}({status})", result.tool_name));
                while self.recent_tools.len() > MAX_RECENT_TOOLS {
                    self.recent_tools.pop_front();
                }
            }
            RunEvent::ModelFailover { .. } => {
                self.phase = "retrying";
            }
            RunEvent::SteeringApplied { .. } => {
                self.phase = "thinking";
            }
            RunEvent::RunCompleted { .. }
            | RunEvent::RunFailed { .. }
            | RunEvent::RunCancelled { .. } => {
                self.finish();
            }
            _ => {}
        }
    }

    pub(crate) fn format_for_session(&self, session_id: &SessionId) -> String {
        if !self.active || self.session_id.as_ref() != Some(session_id) {
            return "Primary agent is active.".to_owned();
        }
        let mut lines = vec![format!(
            "Step {} · phase: {}",
            self.turn.max(1),
            if self.phase.is_empty() {
                "working"
            } else {
                self.phase
            }
        )];
        if let Some(tool) = &self.active_tool {
            lines.push(format!("Currently running tool: {tool}"));
        }
        if !self.recent_tools.is_empty() {
            let joined = self
                .recent_tools
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("Recent completed tools: {joined}"));
        }
        let tail = self.assistant_tail.trim();
        if !tail.is_empty() {
            lines.push(format!("Latest partial output from primary agent:\n{tail}"));
        }
        lines.join("\n")
    }
}

fn append_bounded_tail(target: &mut String, delta: &str, max_chars: usize) {
    if delta.is_empty() {
        return;
    }
    target.push_str(delta);
    let count = target.chars().count();
    if count > max_chars {
        let drop_chars = count - max_chars;
        if let Some((byte_idx, _)) = target.char_indices().nth(drop_chars) {
            target.drain(..byte_idx);
        }
    }
}

/// 增量解析首行路由标签 `[[HANDLED]]` / `[[PASS]]`，绝不向前端泄漏内部控制标签。
pub(crate) struct TriageLineParser {
    decided: Option<SteerReceptionVerdict>,
    header_buf: String,
    trim_leading_newlines: bool,
}

impl TriageLineParser {
    pub(crate) fn new() -> Self {
        Self {
            decided: None,
            header_buf: String::new(),
            trim_leading_newlines: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn verdict(&self) -> Option<SteerReceptionVerdict> {
        self.decided
    }

    pub(crate) fn push(&mut self, chunk: &str) -> (Option<SteerReceptionVerdict>, String) {
        if chunk.is_empty() {
            return (None, String::new());
        }
        if self.decided.is_some() {
            return (None, self.take_body(chunk));
        }
        self.header_buf.push_str(chunk);
        if let Some(nl) = self.header_buf.find('\n') {
            let first_line = self.header_buf[..nl].trim();
            let rest = self.header_buf[nl + 1..].to_owned();
            if let Some(verdict) = parse_routing_tag(first_line) {
                self.header_buf.clear();
                self.decided = Some(verdict);
                self.trim_leading_newlines = true;
                return (Some(verdict), self.take_body(&rest));
            }
            let full = std::mem::take(&mut self.header_buf);
            self.decided = Some(SteerReceptionVerdict::Pass);
            return (Some(SteerReceptionVerdict::Pass), full);
        }
        let trimmed = self.header_buf.trim_start_matches([' ', '\t', '\r']);
        if !trimmed.is_empty() && !is_possible_routing_prefix(trimmed)
            || self.header_buf.len() > MAX_HEADER_BYTES
        {
            let full = std::mem::take(&mut self.header_buf);
            self.decided = Some(SteerReceptionVerdict::Pass);
            return (Some(SteerReceptionVerdict::Pass), full);
        }
        (None, String::new())
    }

    pub(crate) fn finish(&mut self) -> (SteerReceptionVerdict, String) {
        if let Some(verdict) = self.decided {
            return (verdict, String::new());
        }
        let buf = std::mem::take(&mut self.header_buf);
        if parse_routing_tag(buf.trim()).is_some() {
            // 仅返回标签而无实际正文时强制 fail-open 放行，避免空回复误撤回。
            self.decided = Some(SteerReceptionVerdict::Pass);
            return (SteerReceptionVerdict::Pass, String::new());
        }
        self.decided = Some(SteerReceptionVerdict::Pass);
        (SteerReceptionVerdict::Pass, buf)
    }

    fn take_body(&mut self, chunk: &str) -> String {
        if !self.trim_leading_newlines {
            return chunk.to_owned();
        }
        let trimmed = chunk.trim_start_matches(['\r', '\n']);
        if !trimmed.is_empty() {
            self.trim_leading_newlines = false;
        }
        trimmed.to_owned()
    }
}

fn parse_routing_tag(line: &str) -> Option<SteerReceptionVerdict> {
    if line.eq_ignore_ascii_case("[[HANDLED]]") {
        Some(SteerReceptionVerdict::Handled)
    } else if line.eq_ignore_ascii_case("[[PASS]]") {
        Some(SteerReceptionVerdict::Pass)
    } else if line.eq_ignore_ascii_case("[[INTERRUPT]]") {
        Some(SteerReceptionVerdict::Interrupt)
    } else {
        None
    }
}

fn is_possible_routing_prefix(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    "[[HANDLED]]".starts_with(&upper)
        || "[[PASS]]".starts_with(&upper)
        || "[[INTERRUPT]]".starts_with(&upper)
}

#[derive(Default)]
pub(crate) struct SteerReceptionCoordinator {
    active: Arc<Mutex<HashMap<String, crate::CancelToken>>>,
    /// 已主动触发 `[[INTERRUPT]]` 中断切换的接待任务 ID：旧 run 结束时不得截断它尚未说完的一句确认回复。
    protected_interrupts: Arc<Mutex<HashSet<String>>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl SteerReceptionCoordinator {
    pub(crate) fn cancel_input(&self, input_id: &str) {
        if let Ok(mut protected) = self.protected_interrupts.lock() {
            protected.remove(input_id);
        }
        if let Ok(mut map) = self.active.lock()
            && let Some(token) = map.remove(input_id)
        {
            token.cancel();
        }
    }

    /// 供 `RunWorker::finish` 在旧 run 收尾时调用：保留刚触发自动切换的确认流，其余进行中接待一律取消。
    pub(crate) fn cancel_for_run_end(&self) {
        let protected = self
            .protected_interrupts
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        if let Ok(mut map) = self.active.lock() {
            let to_cancel: Vec<String> = map
                .keys()
                .filter(|id| !protected.contains(*id))
                .cloned()
                .collect();
            for id in to_cancel {
                if let Some(token) = map.remove(&id) {
                    token.cancel();
                }
            }
        }
    }

    pub(crate) fn cancel_all(&self) {
        if let Ok(mut protected) = self.protected_interrupts.lock() {
            protected.clear();
        }
        if let Ok(mut map) = self.active.lock() {
            for (_, token) in map.drain() {
                token.cancel();
            }
        }
    }

    pub(crate) fn close(&self) {
        self.cancel_all();
        let handles = {
            let Ok(mut workers) = self.workers.lock() else {
                return;
            };
            std::mem::take(&mut *workers)
        };
        for handle in handles {
            let _ = join_with_grace(handle, Duration::from_millis(250), "steer-reception");
        }
    }

    fn register(&self, input_id: &str) -> crate::CancelToken {
        let token = crate::CancelToken::new();
        if let Ok(mut map) = self.active.lock()
            && let Some(old) = map.insert(input_id.to_owned(), token.clone())
        {
            old.cancel();
        }
        token
    }

    fn record_worker(&self, handle: JoinHandle<()>) {
        if let Ok(mut workers) = self.workers.lock() {
            workers.retain(|h| !h.is_finished());
            workers.push(handle);
        }
    }
}

enum InterruptDriver {
    Runtime {
        run: RunHandle,
        workflow: Arc<WorkflowState>,
        goal: Option<Arc<crate::goal::GoalService>>,
        goal_after_interrupt: Arc<Mutex<Option<String>>>,
    },
    #[cfg(test)]
    Test(Arc<dyn Fn() + Send + Sync>),
}

impl InterruptDriver {
    fn trigger(
        &self,
        queue: &crate::input::InputQueue,
        input_id: &str,
        version: u64,
        protected: &Arc<Mutex<HashSet<String>>>,
    ) -> bool {
        match self {
            Self::Runtime {
                run,
                workflow,
                goal,
                goal_after_interrupt,
            } => {
                if run.is_finished() || run.steering().is_sealed() {
                    return false;
                }
                if queue.interrupt(input_id, version).is_err() {
                    return false;
                }
                if let Ok(mut guard) = protected.lock() {
                    guard.insert(input_id.to_owned());
                }
                workflow.revoke_handoff();
                if let Some(goal_service) = goal
                    && let Ok(Some(view)) = goal_service.current()
                    && view.armed
                {
                    if let Ok(mut slot) = goal_after_interrupt.lock() {
                        *slot = Some(view.state.id);
                    }
                    goal_service.disarm();
                }
                run.cancel();
                true
            }
            #[cfg(test)]
            Self::Test(cb) => {
                if queue.interrupt(input_id, version).is_err() {
                    return false;
                }
                if let Ok(mut guard) = protected.lock() {
                    guard.insert(input_id.to_owned());
                }
                cb();
                true
            }
        }
    }
}

struct ReceptionJob {
    session_id: SessionId,
    input_id: String,
    version: u64,
    input_text: String,
    holding: bool,
    locale: crate::i18n::Locale,
    prompt: String,
    utility: Arc<crate::plugins::UtilityRuntime>,
    config: crate::ModelConfig,
    credentials: crate::ProviderCredentials,
    queue: crate::input::InputQueue,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<ApplicationEvent>>>>,
    active_map: Arc<Mutex<HashMap<String, crate::CancelToken>>>,
    protected_interrupts: Arc<Mutex<HashSet<String>>>,
    interrupt_driver: Option<InterruptDriver>,
    cancel: crate::CancelToken,
}

struct ReceptionEventFields {
    phase: SteerReceptionPhase,
    verdict: SteerReceptionVerdict,
    delta: String,
    text: String,
    withdrawn: bool,
    interrupted: bool,
    model: Option<String>,
}

impl ReceptionEventFields {
    fn completed(
        verdict: SteerReceptionVerdict,
        text: &str,
        withdrawn: bool,
        interrupted: bool,
        model: String,
    ) -> Self {
        Self {
            phase: SteerReceptionPhase::Completed,
            verdict,
            delta: String::new(),
            text: text.to_owned(),
            withdrawn,
            interrupted,
            model: Some(model),
        }
    }
}

impl ReceptionJob {
    fn make_event(&self, fields: ReceptionEventFields) -> SteerReceptionEvent {
        SteerReceptionEvent {
            session_id: self.session_id.as_str().to_owned(),
            input_id: self.input_id.clone(),
            input_text: self.input_text.clone(),
            phase: fields.phase,
            verdict: fields.verdict,
            delta: fields.delta,
            text: fields.text,
            withdrawn: fields.withdrawn,
            interrupted: fields.interrupted,
            model: fields.model,
        }
    }

    fn apply_decided_verdict(
        &self,
        raw: SteerReceptionVerdict,
        hold_released: &mut bool,
        interrupted: &mut bool,
    ) -> SteerReceptionVerdict {
        match raw {
            SteerReceptionVerdict::Handled if self.holding => SteerReceptionVerdict::Handled,
            SteerReceptionVerdict::Interrupt => {
                let switched = !*interrupted
                    && self.interrupt_driver.as_ref().is_some_and(|driver| {
                        driver.trigger(
                            &self.queue,
                            &self.input_id,
                            self.version,
                            &self.protected_interrupts,
                        )
                    });
                if switched {
                    *interrupted = true;
                    *hold_released = true;
                    SteerReceptionVerdict::Interrupt
                } else {
                    if !*hold_released {
                        self.queue.release_reception_hold(&self.input_id);
                        *hold_released = true;
                    }
                    SteerReceptionVerdict::Pass
                }
            }
            _ => {
                if !*hold_released {
                    self.queue.release_reception_hold(&self.input_id);
                    *hold_released = true;
                }
                SteerReceptionVerdict::Pass
            }
        }
    }
}

fn run_reception_job(job: ReceptionJob) {
    let initial_verdict = if job.holding {
        SteerReceptionVerdict::Pending
    } else {
        SteerReceptionVerdict::Pass
    };
    emit_reception(
        &job.subscribers,
        job.make_event(ReceptionEventFields {
            phase: SteerReceptionPhase::Started,
            verdict: initial_verdict,
            delta: String::new(),
            text: String::new(),
            withdrawn: false,
            interrupted: false,
            model: None,
        }),
    );

    let mut parser = TriageLineParser::new();
    let mut accumulated = String::new();
    let mut current_verdict = initial_verdict;
    let mut hold_released = !job.holding;
    let mut interrupted = false;

    let result = job.utility.generate_stream(
        UtilityTask::SteerReception { locale: job.locale },
        &job.config,
        &job.credentials,
        &job.prompt,
        &job.cancel,
        &mut |chunk| {
            if job.cancel.is_cancelled() {
                return;
            }
            let (decided, body) = parser.push(chunk);
            let mut just_interrupted = false;
            if let Some(raw_verdict) = decided {
                let was_interrupted = interrupted;
                current_verdict =
                    job.apply_decided_verdict(raw_verdict, &mut hold_released, &mut interrupted);
                just_interrupted = interrupted && !was_interrupted;
            }
            if !body.is_empty() || just_interrupted {
                accumulated.push_str(&body);
                emit_reception(
                    &job.subscribers,
                    job.make_event(ReceptionEventFields {
                        phase: SteerReceptionPhase::Delta,
                        verdict: current_verdict,
                        delta: body,
                        text: String::new(),
                        withdrawn: false,
                        interrupted,
                        model: None,
                    }),
                );
            }
        },
    );

    let (tail_verdict, tail_body) = parser.finish();
    if !tail_body.is_empty() && !job.cancel.is_cancelled() {
        accumulated.push_str(&tail_body);
        if !interrupted {
            current_verdict =
                job.apply_decided_verdict(tail_verdict, &mut hold_released, &mut interrupted);
        }
    }

    finish_reception_job(
        job,
        result,
        current_verdict,
        hold_released,
        interrupted,
        accumulated,
    );
}

fn resolve_reception_outcome(
    job: &ReceptionJob,
    result: Result<
        crate::plugins::services::UtilityOutput,
        crate::plugins::services::UtilityFailure,
    >,
    verdict: SteerReceptionVerdict,
    hold_released: bool,
    interrupted: bool,
    cleaned: &str,
) -> ReceptionEventFields {
    if let Ok(output) = result
        && !job.cancel.is_cancelled()
        && !cleaned.is_empty()
    {
        if interrupted {
            return ReceptionEventFields::completed(
                SteerReceptionVerdict::Interrupt,
                cleaned,
                false,
                true,
                output.model,
            );
        }
        if verdict == SteerReceptionVerdict::Handled
            && job.holding
            && !hold_released
            && job
                .queue
                .withdraw_handled(&job.input_id, job.version)
                .is_some()
        {
            return ReceptionEventFields::completed(
                SteerReceptionVerdict::Handled,
                cleaned,
                true,
                false,
                output.model,
            );
        }
        if !hold_released {
            job.queue.release_reception_hold(&job.input_id);
        }
        return ReceptionEventFields::completed(
            SteerReceptionVerdict::Pass,
            cleaned,
            false,
            false,
            output.model,
        );
    }
    if !hold_released {
        job.queue.release_reception_hold(&job.input_id);
    }
    ReceptionEventFields {
        phase: if job.cancel.is_cancelled() {
            SteerReceptionPhase::Cancelled
        } else {
            SteerReceptionPhase::Failed
        },
        verdict: if interrupted {
            SteerReceptionVerdict::Interrupt
        } else {
            SteerReceptionVerdict::Pass
        },
        delta: String::new(),
        text: String::new(),
        withdrawn: false,
        interrupted,
        model: None,
    }
}

fn finish_reception_job(
    job: ReceptionJob,
    result: Result<
        crate::plugins::services::UtilityOutput,
        crate::plugins::services::UtilityFailure,
    >,
    verdict: SteerReceptionVerdict,
    hold_released: bool,
    interrupted: bool,
    accumulated: String,
) {
    let cleaned = accumulated.trim().to_owned();
    let fields =
        resolve_reception_outcome(&job, result, verdict, hold_released, interrupted, &cleaned);
    if let Ok(mut map) = job.active_map.lock() {
        map.remove(&job.input_id);
    }
    if let Ok(mut protected) = job.protected_interrupts.lock() {
        protected.remove(&job.input_id);
    }
    let event = job.make_event(fields);
    emit_reception(&job.subscribers, event);
}

fn emit_reception(
    subscribers: &Arc<Mutex<Vec<mpsc::Sender<ApplicationEvent>>>>,
    event: SteerReceptionEvent,
) {
    broadcast_to(subscribers, ApplicationEvent::SteerReception(event));
}

fn build_reception_prompt(
    live_status: &str,
    todo_summary: Option<&str>,
    recent_conversation: &str,
    interjection: &str,
    allow_withdraw: bool,
) -> String {
    let mut prompt = String::new();
    prompt.push_str("[Live primary agent status]\n");
    prompt.push_str(live_status);
    if let Some(todos) = todo_summary
        && !todos.is_empty()
    {
        prompt.push_str("\n\n[Current task checklist]\n");
        prompt.push_str(todos);
    }
    if !recent_conversation.is_empty() {
        prompt.push_str("\n\n[Recent conversation]\n");
        prompt.push_str(recent_conversation);
    }
    if !allow_withdraw {
        prompt.push_str(
            "\n\n[Routing constraint]\nThis interjection carries attachments, file references, or shared session context; you MUST NOT output [[HANDLED]] — choose [[PASS]] or [[INTERRUPT]] on line 1.",
        );
    }
    prompt.push_str("\n\n[New user interjection]\n");
    prompt.push_str(interjection);
    prompt
}

impl TrustedProjectApplication {
    pub(crate) fn cancel_steer_reception(&self, input_id: &str) {
        self.steer_receptions.cancel_input(input_id);
        self.transient_inputs.queue.release_reception_hold(input_id);
    }

    pub(crate) fn cancel_steer_receptions(&self) {
        self.steer_receptions.cancel_all();
        self.transient_inputs.queue.release_all_reception_holds();
    }

    /// 触发前台快模型即时接待 + 智能分流（仅在主运行活跃且目标插话已处于 `NextStep` 时生效）。
    /// 返回 `true` 表示已成功启动异步接待线程；开关关闭/无辅助模型/非运行态静默返回 `false`。
    pub fn trigger_steer_reception(
        &self,
        input_id: &str,
        locale: Option<crate::i18n::Locale>,
    ) -> bool {
        let Some(job) = self.prepare_reception_job(input_id, locale) else {
            return false;
        };
        let holding = job.holding;
        match std::thread::Builder::new()
            .name("clat-steer-reception".into())
            .spawn(move || run_reception_job(job))
        {
            Ok(worker) => {
                self.steer_receptions.record_worker(worker);
                true
            }
            Err(_) => {
                if holding {
                    self.transient_inputs.queue.release_reception_hold(input_id);
                }
                false
            }
        }
    }

    fn prepare_reception_job(
        &self,
        input_id: &str,
        locale: Option<crate::i18n::Locale>,
    ) -> Option<ReceptionJob> {
        let handle = self.selected_run()?;
        if handle.is_finished() || handle.steering().is_sealed() {
            return None;
        }
        let session_id = handle.session_id()?.clone();
        let utility = self.utility_service().ok()?;
        let resolved_locale = locale
            .or_else(|| self.transient_inputs.queue.entry_summary_locale(input_id))
            .unwrap_or_default();
        let task = UtilityTask::SteerReception {
            locale: resolved_locale,
        };
        if !utility.enabled(task) {
            return None;
        }
        let entry = self.transient_inputs.queue.entry_snapshot(input_id)?;
        if entry.phase != "queued"
            || entry.placement != crate::input::InputPlacement::NextStep
            || entry.text.trim().is_empty()
        {
            return None;
        }
        let (config, credentials) = self.model_state().ok()?;
        let holding = self.transient_inputs.queue.hold_for_reception(
            &entry.id,
            entry.version,
            Instant::now() + TRIAGE_HOLD_LIMIT,
        );
        let live_status = self
            .run_activity
            .lock()
            .map(|activity| activity.format_for_session(&session_id))
            .unwrap_or_else(|_| "Primary agent is active.".to_owned());
        let todo_summary = self.reception_todo_summary();
        let recent_conversation = self.reception_recent_conversation();
        let prompt = build_reception_prompt(
            &live_status,
            todo_summary.as_deref(),
            &recent_conversation,
            &entry.text,
            holding,
        );
        let cancel = self.steer_receptions.register(&entry.id);
        let interrupt_driver = Some(InterruptDriver::Runtime {
            run: handle.clone(),
            workflow: Arc::clone(&self.workflow),
            goal: self.goal.clone(),
            goal_after_interrupt: Arc::clone(&self.transient_inputs.goal_after_interrupt),
        });
        Some(ReceptionJob {
            session_id,
            input_id: entry.id,
            version: entry.version,
            input_text: entry.text,
            holding,
            locale: resolved_locale,
            prompt,
            utility: Arc::clone(utility),
            config,
            credentials,
            queue: self.transient_inputs.queue.clone(),
            subscribers: Arc::clone(&self.subscribers),
            active_map: Arc::clone(&self.steer_receptions.active),
            protected_interrupts: Arc::clone(&self.steer_receptions.protected_interrupts),
            interrupt_driver,
            cancel,
        })
    }

    fn reception_todo_summary(&self) -> Option<String> {
        let items = self.todo.as_ref()?.snapshot();
        if items.is_empty() {
            return None;
        }
        let lines = items
            .into_iter()
            .take(8)
            .map(|item| format!("- [{}] {}", item.status.as_str(), item.content))
            .collect::<Vec<_>>();
        Some(lines.join("\n"))
    }

    fn reception_recent_conversation(&self) -> String {
        let Ok(nodes) = self.sessions.surface_nodes() else {
            return String::new();
        };
        let mut lines = Vec::new();
        for (_, item) in nodes.iter().rev().take(8).rev() {
            match item {
                crate::model::ModelItem::User { content } => {
                    let text: String = content
                        .iter()
                        .filter_map(|p| match p {
                            crate::model::ContentPart::Text(t) => Some(t.as_str()),
                            crate::model::ContentPart::Image { .. } => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        lines.push(format!("user: {}", truncate_chars(trimmed, 400)));
                    }
                }
                crate::model::ModelItem::Assistant { content, .. } => {
                    let text: String = content
                        .iter()
                        .filter_map(|p| match p {
                            crate::model::ContentPart::Text(t) => Some(t.as_str()),
                            crate::model::ContentPart::Image { .. } => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        lines.push(format!("assistant: {}", truncate_chars(trimmed, 400)));
                    }
                }
                _ => {}
            }
        }
        let joined = lines.join("\n");
        truncate_tail_chars(&joined, MAX_CONTEXT_CHARS)
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}…")
}

fn truncate_tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    text.chars().skip(count - max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triage_parser_strips_handled_and_pass_headers_across_arbitrary_chunks() {
        let mut p = TriageLineParser::new();
        assert_eq!(p.push("["), (None, String::new()));
        assert_eq!(p.push("[HAN"), (None, String::new()));
        let (v, b) = p.push("DLED]\n");
        // 第一行 `[HANDLED]` 缺右括弧 → 立刻 fail-open 为 Pass 并吐出原文。
        assert_eq!(v, Some(SteerReceptionVerdict::Pass));
        assert_eq!(b, "[[HANDLED]\n");
        assert_eq!(p.verdict(), Some(SteerReceptionVerdict::Pass));
        assert_eq!(p.push("正在跑测试。"), (None, "正在跑测试。".to_owned()));

        let mut ok_handled = TriageLineParser::new();
        assert_eq!(ok_handled.push("[["), (None, String::new()));
        assert_eq!(ok_handled.push("HANDLED"), (None, String::new()));
        let (v, b) = ok_handled.push("]]\n\n主模型正在第 3 步跑单测。");
        assert_eq!(v, Some(SteerReceptionVerdict::Handled));
        assert_eq!(b, "主模型正在第 3 步跑单测。");
        assert_eq!(ok_handled.push("马上好。"), (None, "马上好。".to_owned()));
        assert_eq!(
            ok_handled.finish(),
            (SteerReceptionVerdict::Handled, String::new())
        );

        let mut ok_pass = TriageLineParser::new();
        let (v, b) = ok_pass.push("[[PASS]]\r\n收到，已排入下一步。");
        assert_eq!(v, Some(SteerReceptionVerdict::Pass));
        assert_eq!(b, "收到，已排入下一步。");

        let mut ok_interrupt = TriageLineParser::new();
        assert_eq!(ok_interrupt.push("[[INTER"), (None, String::new()));
        let (v, b) = ok_interrupt.push("RUPT]]\n收到，立刻停止并切换。");
        assert_eq!(v, Some(SteerReceptionVerdict::Interrupt));
        assert_eq!(b, "收到，立刻停止并切换。");
    }

    #[test]
    fn triage_parser_fails_open_immediately_on_untagged_or_empty_replies() {
        let mut untagged = TriageLineParser::new();
        let (v, b) = untagged.push("好的，我已收到");
        assert_eq!(v, Some(SteerReceptionVerdict::Pass));
        assert_eq!(b, "好的，我已收到");

        let mut tag_only = TriageLineParser::new();
        assert_eq!(tag_only.push("[[HANDLED]]"), (None, String::new()));
        assert_eq!(
            tag_only.finish(),
            (SteerReceptionVerdict::Pass, String::new())
        );
    }

    struct StubStreamUtility {
        chunks: Vec<String>,
        fail: bool,
    }

    impl crate::plugins::services::UtilityModel for StubStreamUtility {
        fn enabled(&self, _task: UtilityTask) -> bool {
            true
        }

        fn generate(
            &self,
            _task: UtilityTask,
            _primary: &crate::ModelConfig,
            _primary_credentials: &crate::ProviderCredentials,
            _conversation: &str,
            _cancel: &crate::CancelToken,
        ) -> Result<crate::plugins::services::UtilityOutput, crate::plugins::services::UtilityFailure>
        {
            if self.fail {
                return Err(crate::plugins::services::UtilityFailure::RequestFailed(
                    crate::model::ModelErrorKind::Server,
                ));
            }
            Ok(crate::plugins::services::UtilityOutput {
                text: self.chunks.concat(),
                provider: "stub".into(),
                model: "stub-flash".into(),
            })
        }

        fn generate_stream(
            &self,
            _task: UtilityTask,
            _primary: &crate::ModelConfig,
            _primary_credentials: &crate::ProviderCredentials,
            _conversation: &str,
            _cancel: &crate::CancelToken,
            on_delta: &mut dyn FnMut(&str),
        ) -> Result<crate::plugins::services::UtilityOutput, crate::plugins::services::UtilityFailure>
        {
            if self.fail {
                return Err(crate::plugins::services::UtilityFailure::RequestFailed(
                    crate::model::ModelErrorKind::Server,
                ));
            }
            let mut full = String::new();
            for chunk in &self.chunks {
                full.push_str(chunk);
                on_delta(chunk);
            }
            Ok(crate::plugins::services::UtilityOutput {
                text: full,
                provider: "stub".into(),
                model: "stub-flash".into(),
            })
        }
    }

    fn make_test_job(
        queue: &crate::input::InputQueue,
        input_id: &str,
        text: &str,
        holding: bool,
        chunks: &[&str],
        fail: bool,
    ) -> (ReceptionJob, mpsc::Receiver<ApplicationEvent>) {
        let (tx, rx) = mpsc::channel();
        let subscribers = Arc::new(Mutex::new(vec![tx]));
        let utility = Arc::new(crate::plugins::conversation::utility::UtilityRuntime::new(
            Arc::new(StubStreamUtility {
                chunks: chunks.iter().map(|s| (*s).to_owned()).collect(),
                fail,
            }),
            None,
        ));
        let job = ReceptionJob {
            session_id: SessionId::new("sess-test-1"),
            input_id: input_id.to_owned(),
            version: 1,
            input_text: text.to_owned(),
            holding,
            locale: crate::i18n::Locale::Simplified,
            prompt: "test prompt".into(),
            utility,
            config: crate::ModelConfig::default(),
            credentials: crate::ProviderCredentials::default(),
            queue: queue.clone(),
            subscribers,
            active_map: Arc::new(Mutex::new(HashMap::new())),
            protected_interrupts: Arc::new(Mutex::new(HashSet::new())),
            interrupt_driver: None,
            cancel: crate::CancelToken::new(),
        };
        (job, rx)
    }

    fn collect_reception_events(rx: &mpsc::Receiver<ApplicationEvent>) -> Vec<SteerReceptionEvent> {
        rx.try_iter()
            .filter_map(|event| match event {
                ApplicationEvent::SteerReception(ev) => Some(ev),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn reception_job_handled_streams_cleanly_and_withdraws_entry_from_queue() {
        let queue = crate::input::InputQueue::default();
        queue.begin_run();
        queue.agent_started();
        queue
            .enqueue_at(
                "in-handled".into(),
                crate::message::PendingMessage::from_front_end(
                    "进度如何？",
                    Some("in-handled".into()),
                    Vec::new(),
                ),
                crate::application::InputDraft::default(),
                Some(1),
                crate::input::InputPlacement::NextStep,
            )
            .unwrap();
        assert!(
            queue.hold_for_reception("in-handled", 1, Instant::now() + Duration::from_secs(3),)
        );
        let (job, rx) = make_test_job(
            &queue,
            "in-handled",
            "进度如何？",
            true,
            &["[[HAN", "DLED]]\n", "主模型正在跑", "单测。"],
            false,
        );
        run_reception_job(job);

        let events = collect_reception_events(&rx);
        assert_eq!(events.first().unwrap().phase, SteerReceptionPhase::Started);
        for ev in &events {
            assert!(!ev.delta.contains("[[HANDLED]]"), "never leak routing tag");
            assert!(!ev.text.contains("[[HANDLED]]"), "never leak routing tag");
        }
        let last = events.last().unwrap();
        assert_eq!(last.phase, SteerReceptionPhase::Completed);
        assert_eq!(last.verdict, SteerReceptionVerdict::Handled);
        assert!(last.withdrawn);
        assert_eq!(last.text, "主模型正在跑单测。");
        assert!(
            queue.claim(false).is_none(),
            "handled interjection must be withdrawn so primary model stays undisturbed"
        );
    }

    #[test]
    fn reception_job_pass_and_attachment_override_keep_entry_for_primary_model() {
        let queue = crate::input::InputQueue::default();
        queue.begin_run();
        queue.agent_started();
        queue
            .enqueue_at(
                "in-pass".into(),
                crate::message::PendingMessage::from_front_end(
                    "顺便改一下错误提示",
                    Some("in-pass".into()),
                    Vec::new(),
                ),
                crate::application::InputDraft::default(),
                Some(1),
                crate::input::InputPlacement::NextStep,
            )
            .unwrap();
        assert!(queue.hold_for_reception("in-pass", 1, Instant::now() + Duration::from_secs(3),));
        let (job, rx) = make_test_job(
            &queue,
            "in-pass",
            "顺便改一下错误提示",
            true,
            &["[[PASS]]\n", "收到，已排入主模型下一步。"],
            false,
        );
        run_reception_job(job);
        let events = collect_reception_events(&rx);
        let last = events.last().unwrap();
        assert_eq!(last.phase, SteerReceptionPhase::Completed);
        assert_eq!(last.verdict, SteerReceptionVerdict::Pass);
        assert!(!last.withdrawn);
        assert_eq!(
            queue.claim(false).unwrap().client_message_id.as_deref(),
            Some("in-pass")
        );

        // INV-SR1：当 holding == false（例如含附件/引用），即使快模型误输出 [[HANDLED]] 也绝不撤回。
        let queue2 = crate::input::InputQueue::default();
        queue2.begin_run();
        queue2.agent_started();
        queue2
            .enqueue_at(
                "in-attach".into(),
                crate::message::PendingMessage::from_front_end(
                    "看下这张图",
                    Some("in-attach".into()),
                    Vec::new(),
                ),
                crate::application::InputDraft::default(),
                Some(1),
                crate::input::InputPlacement::NextStep,
            )
            .unwrap();
        let (job2, rx2) = make_test_job(
            &queue2,
            "in-attach",
            "看下这张图",
            false,
            &["[[HANDLED]]\n", "这是普通回复"],
            false,
        );
        run_reception_job(job2);
        let last2 = collect_reception_events(&rx2).pop().unwrap();
        assert_eq!(last2.verdict, SteerReceptionVerdict::Pass);
        assert!(!last2.withdrawn);
        assert_eq!(
            queue2.claim(false).unwrap().client_message_id.as_deref(),
            Some("in-attach")
        );
    }

    #[test]
    fn reception_job_failure_fails_open_and_releases_hold() {
        let queue = crate::input::InputQueue::default();
        queue.begin_run();
        queue.agent_started();
        queue
            .enqueue_at(
                "in-fail".into(),
                crate::message::PendingMessage::from_front_end(
                    "帮我改配色",
                    Some("in-fail".into()),
                    Vec::new(),
                ),
                crate::application::InputDraft::default(),
                Some(1),
                crate::input::InputPlacement::NextStep,
            )
            .unwrap();
        assert!(queue.hold_for_reception("in-fail", 1, Instant::now() + Duration::from_secs(3),));
        let (job, rx) = make_test_job(&queue, "in-fail", "帮我改配色", true, &[], true);
        run_reception_job(job);
        let last = collect_reception_events(&rx).pop().unwrap();
        assert_eq!(last.phase, SteerReceptionPhase::Failed);
        assert_eq!(last.verdict, SteerReceptionVerdict::Pass);
        assert!(!last.withdrawn);
        assert_eq!(
            queue.claim(false).unwrap().client_message_id.as_deref(),
            Some("in-fail")
        );
    }

    #[test]
    fn reception_job_interrupt_triggers_handoff_and_protects_confirmation_stream() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let queue = crate::input::InputQueue::default();
        queue.begin_run();
        queue.agent_started();
        queue
            .enqueue_at(
                "in-int".into(),
                crate::message::PendingMessage::from_front_end(
                    "停一下，改用方案 B",
                    Some("in-int".into()),
                    Vec::new(),
                ),
                crate::application::InputDraft::default(),
                Some(1),
                crate::input::InputPlacement::NextStep,
            )
            .unwrap();
        assert!(queue.hold_for_reception("in-int", 1, Instant::now() + Duration::from_secs(3)));

        let coordinator = Arc::new(SteerReceptionCoordinator::default());
        let cancel = coordinator.register("in-int");
        let cancelled_old_run = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled_old_run);
        let coord_for_cb = Arc::clone(&coordinator);
        let (mut job, rx) = make_test_job(
            &queue,
            "in-int",
            "停一下，改用方案 B",
            true,
            &[
                "[[INTER",
                "RUPT]]\n",
                "收到，立刻停下当前步骤，",
                "直接切换到方案 B。",
            ],
            false,
        );
        job.active_map = Arc::clone(&coordinator.active);
        job.protected_interrupts = Arc::clone(&coordinator.protected_interrupts);
        job.cancel = cancel;
        job.interrupt_driver = Some(InterruptDriver::Test(Arc::new(move || {
            flag.store(true, Ordering::SeqCst);
            // 模拟旧 run 被打断后立刻在流式确认中途收尾：protected_interrupts 必须保住这句确认流。
            coord_for_cb.cancel_for_run_end();
        })));

        run_reception_job(job);

        assert!(cancelled_old_run.load(Ordering::SeqCst));
        let snapshot = queue.snapshot();
        assert!(
            snapshot.interrupting,
            "queue must enter interrupting handoff"
        );
        assert_eq!(snapshot.items[0].phase, "interrupting");

        let events = collect_reception_events(&rx);
        for ev in &events {
            assert!(
                !ev.delta.contains("[[INTERRUPT]]"),
                "never leak routing tag"
            );
            assert!(!ev.text.contains("[[INTERRUPT]]"), "never leak routing tag");
        }
        let last = events.last().unwrap();
        assert_eq!(last.phase, SteerReceptionPhase::Completed);
        assert_eq!(last.verdict, SteerReceptionVerdict::Interrupt);
        assert!(last.interrupted);
        assert!(!last.withdrawn);
        assert_eq!(last.text, "收到，立刻停下当前步骤，直接切换到方案 B。");
    }
}
