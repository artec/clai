//! Dual-stream run production (plan §9): one `RunEvent` stream for
//! frontends (unchanged protocol) and one `SessionEvent` stream into the
//! durable journal, derived from the same run loop. The recorder owns the
//! DSH event vocabulary — turn/step envelope, chunk deltas, assistant
//! message composed from accumulated deltas, tool call/result pairing,
//! and the approval durability barrier.
//!
//! Terminal `RunEvent`s (completed/cancelled/failed) are withheld until
//! `finish()` flushes the closing `step/end` + `turn/end` pair — the UI
//! only learns a run is over once the log is durable (plan §16 stage 4).
//!
//! Barrier order for approved side-effecting tools follows the event
//! catalog §3: `approval/asked` flushed before the human answers, then
//! `approval/decided` + `tool/call` as one atomic flushed group, then the
//! invocation, then `tool/result`.

use crate::event::{EventSink, RunEvent};
use crate::model::ModelEvent;
use crate::permission::{PermissionApprover, PermissionDecision, PermissionRequest};
use crate::session::assistant_stream::AssistantStreamAccumulator;
use crate::session::event::{TurnEndReason, payloads};
use crate::session::run_journal::{NewSessionEvent, RunJournal};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// The canonical `request/header` body the application computes from the
/// real model request inputs (provider, model, sampling/thinking config,
/// resolved system prompt, tool definitions). Built once per run; the
/// recorder publishes it before the first dispatch (catalog §2.7).
#[derive(Clone)]
pub(crate) struct RequestHeaderData {
    pub(crate) header: Value,
    pub(crate) base_system: String,
    pub(crate) dynamic_instructions: Option<Arc<dyn crate::plugins::services::DynamicInstructions>>,
    pub(crate) tool_registry: Option<Arc<crate::tool::ToolRegistry>>,
    /// Cross-run protected-head resume: journal seq and effective prompt of
    /// the session's existing system head (`None` = no head yet, or the V2
    /// writer path where no head exists).
    pub(crate) system_head: Option<(u64, String)>,
}

/// The request/header body exactly as it persists: the current generation
/// (V3) strips the retired `header.system` member — the prompt travels as
/// the protected surface head — and omits exactly the empty `tools:[]` /
/// `adapterDefaults:{}` optionals (native v3 admission refuses them).
/// Dedupe comparisons must use this shape on both sides.
pub(crate) fn persisted_request_header(header: &Value) -> Value {
    let mut header = header.clone();
    if crate::session::compat::SYSTEM_PROMPT_AS_SURFACE
        && let Some(object) = header.as_object_mut()
    {
        object.remove("system");
        if object
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(std::vec::Vec::is_empty)
        {
            object.remove("tools");
        }
        if object
            .get("adapterDefaults")
            .and_then(Value::as_object)
            .is_some_and(serde_json::Map::is_empty)
        {
            object.remove("adapterDefaults");
        }
    }
    header
}

/// Shared between the recorder (which stashes `ToolRequested` calls) and
/// the journaling approver (which runs inside the permission check and
/// journals `approval/decided` + `tool/call` before `ToolStarted` fires).
#[derive(Default)]
struct SharedCore {
    turn: u64,
    step: u64,
    /// 流式 ToolCallStarted / ToolArgumentsDelta 专用的块索引表，不进入授权/拒绝队列。
    stream_blocks: HashMap<String, u64>,
    /// 仅由 ToolRequested 登记的本步待授权调用。
    pending: HashMap<String, PendingCall>,
    order: Vec<String>,
    /// 当前正在串行授权中的唯一调用 ID（避免同名多工具调用串台）。
    active_request: Option<String>,
    journaled: Vec<String>,
    resulted: HashSet<String>,
}

impl SharedCore {
    fn reset_step(&mut self) {
        self.stream_blocks.clear();
        self.pending.clear();
        self.order.clear();
        self.active_request = None;
        self.journaled.clear();
        self.resulted.clear();
    }

    fn stash_stream_block(&mut self, call_id: String, index: u64) {
        self.stream_blocks.insert(call_id, index);
    }

    fn stream_block_index(&self, call_id: &str) -> Option<u64> {
        self.stream_blocks.get(call_id).copied()
    }

    fn stash_requested(&mut self, call_id: String, call: PendingCall) {
        if !self.pending.contains_key(&call_id) {
            self.order.push(call_id.clone());
        }
        self.pending.insert(call_id.clone(), call);
        self.active_request = Some(call_id);
    }

    fn take(&mut self, call_id: &str) -> Option<PendingCall> {
        let call = self.pending.remove(call_id);
        if call.is_some() {
            self.order.retain(|id| id != call_id);
        }
        if self.active_request.as_deref() == Some(call_id) {
            self.active_request = None;
        }
        call
    }

    fn get(&self, call_id: &str) -> Option<&PendingCall> {
        self.pending.get(call_id)
    }

    fn clear_active_if(&mut self, call_id: &str) {
        if self.active_request.as_deref() == Some(call_id) {
            self.active_request = None;
        }
    }

    fn is_journaled(&self, call_id: &str) -> bool {
        self.journaled.iter().any(|id| id == call_id)
    }

    fn mark_journaled(&mut self, call_id: &str) {
        if !self.is_journaled(call_id) {
            self.journaled.push(call_id.to_owned());
        }
    }

    fn mark_resulted(&mut self, call_id: &str) {
        self.resulted.insert(call_id.to_owned());
    }

    fn is_resulted(&self, call_id: &str) -> bool {
        self.resulted.contains(call_id)
    }

    /// 定位本次 PermissionDenied 对应的待落盘拒绝调用。
    /// 优先绑定当前串行授权的 `active_request`：若审批已写出 `tool/result` 则直接返回 None，
    /// 绝不误伤同一步其他同名调用或流式空 call_id；若审批刚允许但随后被策略/取消覆写为拒绝，
    /// 因尚未 `is_resulted`，此处会准确落盘真实拒绝结果而非步末误补 `TOOL_OUTCOME_UNKNOWN`。
    fn take_denied(&mut self, tool: &str) -> Option<(PendingCall, u64, u64)> {
        if let Some(active_id) = self.active_request.take() {
            if self
                .pending
                .get(&active_id)
                .is_some_and(|call| call.name == tool)
            {
                let call = self.take(&active_id)?;
                if self.is_resulted(&call.id) || call.id.is_empty() {
                    return None;
                }
                return Some((call, self.turn, self.step));
            }
            self.active_request = Some(active_id);
        }
        let call_id = self
            .order
            .iter()
            .find(|id| {
                !id.is_empty()
                    && !self.is_resulted(id)
                    && self.pending.get(*id).is_some_and(|call| call.name == tool)
            })
            .cloned()?;
        let call = self.take(&call_id)?;
        Some((call, self.turn, self.step))
    }
}

#[derive(Clone)]
struct PendingCall {
    id: String,
    name: String,
    arguments: Value,
}

/// The journaling half of the approval barrier.
pub(crate) struct JournalingApprover {
    inner: Arc<dyn PermissionApprover>,
    journal: Arc<dyn RunJournal>,
    shared: Arc<Mutex<SharedCore>>,
}

impl JournalingApprover {
    fn new(
        inner: Arc<dyn PermissionApprover>,
        journal: Arc<dyn RunJournal>,
        shared: Arc<Mutex<SharedCore>>,
    ) -> Self {
        Self {
            inner,
            journal,
            shared,
        }
    }
}

/// The DSH outcome string for a decision (catalog §2.4): a human's "no" is
/// `rejected`; a fail-closed decision from an approver that could not ask
/// anyone is `unavailable`.
fn approval_outcome(decision: &PermissionDecision) -> &'static str {
    match decision {
        PermissionDecision::Allow => "allowed-once",
        PermissionDecision::Deny { .. } | PermissionDecision::Ask { .. } => "rejected",
        PermissionDecision::Unavailable { .. } => "unavailable",
    }
}

impl PermissionApprover for JournalingApprover {
    // Wrapping an approver must preserve its live per-invocation ceiling.
    // This lookup is not a human answer and adds no approval journal event.
    fn restriction(
        &self,
        tool: &crate::ToolDefinition,
        call: &crate::ToolCall,
    ) -> crate::PermissionRestriction {
        self.inner.restriction(tool, call)
    }

    fn decide(
        &self,
        request: PermissionRequest,
        cancel: &crate::model::CancelToken,
    ) -> PermissionDecision {
        let (turn, step, call) = {
            let shared = self.shared.lock().expect("recorder lock");
            (
                shared.turn,
                shared.step,
                shared.get(&request.call_id).cloned(),
            )
        };
        let approval_id = uuid::Uuid::new_v4().to_string();
        if let Err(error) = self.record_approval_asked(&approval_id, &request) {
            return PermissionDecision::Deny {
                reason: format!("session journal write failed before approval: {error}"),
            };
        }
        let request_call_id = request.call_id.clone();
        let request_tool = request.tool.clone();
        let decision = self.inner.decide(request, cancel);
        if let Err(error) = self.record_approval_outcome(
            &approval_id,
            turn,
            step,
            &request_call_id,
            &request_tool,
            call.as_ref(),
            &decision,
        ) {
            return PermissionDecision::Deny {
                reason: format!("session journal write failed after approval: {error}"),
            };
        }
        self.note_approval_journaled(
            &request_call_id,
            matches!(decision, PermissionDecision::Allow),
        );
        decision
    }
}

impl JournalingApprover {
    fn record_approval_asked(
        &self,
        approval_id: &str,
        request: &PermissionRequest,
    ) -> Result<(), String> {
        let asked = NewSessionEvent::new(
            "approval/asked",
            payloads::approval_asked(
                approval_id,
                &request.tool,
                Some(&request.call_id),
                &request.reason,
            ),
        )
        .log_only();
        // 使用 append_atomic_durable，确保持久化失败时写队列不残留未提交事件。
        self.journal.append_atomic_durable(&[asked]).map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_approval_outcome(
        &self,
        approval_id: &str,
        turn: u64,
        step: u64,
        call_id: &str,
        tool: &str,
        call: Option<&PendingCall>,
        decision: &PermissionDecision,
    ) -> Result<(), String> {
        let outcome = approval_outcome(decision);
        let mut group = vec![
            NewSessionEvent::new(
                "approval/decided",
                payloads::approval_decided(approval_id, outcome),
            )
            .log_only(),
        ];
        match (decision, call) {
            (PermissionDecision::Allow, Some(call)) => group.push(
                NewSessionEvent::new(
                    "tool/call",
                    payloads::tool_call(turn, step, call_id, &call.name, &call.arguments),
                )
                .log_only(),
            ),
            (PermissionDecision::Allow, None) => {}
            (_, _) => group.push(
                NewSessionEvent::new(
                    "tool/result",
                    payloads::tool_result(
                        turn,
                        step,
                        call_id,
                        payloads::tool_result_content(&Value::String(format!(
                            "permission denied for tool `{tool}`"
                        ))),
                        true,
                    ),
                )
                .append(Vec::new()),
            ),
        }
        // 原子持久化并回滚未提交尾部，避免短暂 flush 失败后与后续 PermissionDenied 双写 tool/result。
        self.journal.append_atomic_durable(&group).map(|_| ())
    }

    fn note_approval_journaled(&self, call_id: &str, allowed: bool) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.mark_journaled(call_id);
            if !allowed {
                shared.mark_resulted(call_id);
            }
        }
    }
}

macro_rules! define_recorder_dispatch {
    ($this:ident, $input:ident, $object:ident; $( $variant:ident $wire_pattern:tt $record_pattern:tt => $tag:literal; record $record:block wire $wire:block parse $parse:block )*) => {
        fn record(&mut self, event: RunEvent) {
            let $this = self;
            let $input = event;
            match &$input { $(RunEvent::$variant $record_pattern => $record,)* }
            $this.forwarded.push($input);
        }
    };
}

/// The dual-stream `EventSink`. One per run; `finish` closes the turn and
/// publishes the withheld terminal event.
pub(crate) struct SessionRecorder {
    journal: Arc<dyn RunJournal>,
    /// FP-09（架构层）：待转发给 frontend sink 的 RunEvent 队列——
    /// sink 不再在 recorder 临界区内执行（`inner` 字段已移除），
    /// 调用方（RecorderHandle）锁外转发。
    forwarded: Vec<RunEvent>,
    /// finish 扣住的终态事件（journal 健康性裁决后发布）——同样由
    /// 调用方锁外转发。
    published: Vec<RunEvent>,
    shared: Arc<Mutex<SharedCore>>,
    provider: String,
    model: String,
    /// Why this run's first dispatch may append a `request/header`
    /// (`initial` / `resume` / `change`), or `None` to suppress: the
    /// catalog (§2.7) appends a header event only when it differs from
    /// the previous one; the application owns that comparison.
    header_reason: Option<&'static str>,
    /// Canonical request/header body from the real model-request inputs.
    request_header: Value,
    /// 故障转移暂时剥离 `view_image` 时保留原始定义，切回支持图模型时恢复。
    stashed_view_image: Option<Value>,
    request_witness_pending: bool,
    tool_registry: Option<Arc<crate::tool::ToolRegistry>>,
    /// V3 protected-head bookkeeping: the journaled system head's journal
    /// seq (`None` until the first step) and the prompt text it carries
    /// (`""` = an empty head). A changed prompt inserts a replacement that
    /// covers exactly the head and cites it.
    system_head_seq: Option<u64>,
    journaled_system_prompt: String,
    step_open: bool,
    /// The open step's assistant/message was already journaled.
    message_emitted: bool,
    /// 当前步已落盘的 `assistant/message` seq，供步末合成 `tool/result` 引用 `sourceEventSeqs`。
    last_assistant_seq: Option<u64>,
    next_block_index: u64,
    /// State accumulated for the open step's assistant message.
    text: String,
    reasoning: String,
    completed_calls: Vec<crate::tool::ToolCall>,
    /// Released-v2 compact stream for the current model attempt. Chunks are
    /// process-local until the attempt settles into one durable message or
    /// diagnostic attempt event.
    assistant_stream: AssistantStreamAccumulator,
    stream_finish: Option<crate::model::FinishReason>,
    /// The step's final token usage (stream-end `ModelEvent::Usage`), landed
    /// on the assistant/message payload (DSH `usage` field). Reset per step.
    stream_usage: Option<crate::model::Usage>,
    /// Input usage from the main response paired with the estimate of that same request.
    request_calibration: Option<crate::model::RequestCalibration>,
    /// 插件 sampling 的记账单元（INV-S6）：`ModelResponded` 落账时归并
    /// 进本条 assistant/message 的 usage——journal 侧的唯一记账点；取
    /// 消/失败路径的余量由 run worker 补进终态总量。None = 本 run 无
    /// 桥接（零字节影响）。
    aux_usage: Option<Arc<Mutex<crate::model::Usage>>>,
    /// Provider opaque state to persist on this step's assistant message
    /// (`source.replayState`), carried by `ModelResponded`.
    replay_state: Option<Value>,
    /// Correlates one `llm/retry` with the following
    /// `llm/retry-started`; both events use the same DSH retryId.
    pending_retry_id: Option<String>,
    terminal: Option<RunEvent>,
    journal_error: Option<String>,
    /// B1 花费护栏的预警状态（50%/90% 各恰好一次；hard-stop 在 run.rs）。
    budget: RunBudgetEvents,
}

impl SessionRecorder {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        journal: Arc<dyn RunJournal>,
        request_header: RequestHeaderData,
        provider: &str,
        model: &str,
        turn: u64,
        header_reason: Option<&'static str>,
    ) -> Self {
        Self {
            journal,
            forwarded: Vec::new(),
            published: Vec::new(),
            shared: Arc::new(Mutex::new(SharedCore {
                turn,
                // First step is 1 (DSH 1-based turn/step coordinates, pinned
                // by the V0 frozen relationship chain); it advances when the
                // step closes, so every reader between open and close sees
                // the same step number.
                step: 1,
                ..SharedCore::default()
            })),
            provider: provider.into(),
            model: model.into(),
            header_reason,
            request_header: request_header.header,
            stashed_view_image: None,
            request_witness_pending: false,
            tool_registry: request_header.tool_registry,
            system_head_seq: request_header.system_head.as_ref().map(|(seq, _)| *seq),
            journaled_system_prompt: request_header
                .system_head
                .as_ref()
                .map(|(_, text)| text.clone())
                .unwrap_or_default(),
            step_open: false,
            message_emitted: false,
            last_assistant_seq: None,
            stream_usage: None,
            request_calibration: None,
            aux_usage: None,
            next_block_index: 0,
            text: String::new(),
            reasoning: String::new(),
            completed_calls: Vec::new(),
            assistant_stream: AssistantStreamAccumulator::default(),
            stream_finish: None,
            replay_state: None,
            pending_retry_id: None,
            terminal: None,
            journal_error: None,
            budget: RunBudgetEvents::default(),
        }
    }

    /// The journaling approver sharing this run's call bookkeeping.
    pub(crate) fn approver(&self, inner: Arc<dyn PermissionApprover>) -> JournalingApprover {
        JournalingApprover::new(inner, Arc::clone(&self.journal), Arc::clone(&self.shared))
    }

    /// 挂接插件 sampling 记账单元（run worker 构造 recorder 后立即调
    /// 用；单元由 start_run 创建，宿主桥与 recorder 共享）。
    pub(crate) fn attach_aux_usage(&mut self, cell: Arc<Mutex<crate::model::Usage>>) {
        self.aux_usage = Some(cell);
    }

    pub(crate) fn stage_request_calibration(
        &mut self,
        calibration: crate::model::RequestCalibration,
    ) {
        self.request_calibration = Some(calibration);
    }

    /// Build the recorder and its journaling approver in one step: the
    /// caller immediately moves the recorder into shared storage for the
    /// `EventSink` handle, so the approver must be created here, before
    /// that. The UI sink attaches afterwards via `attach_sink`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn with_approver(
        journal: Arc<dyn RunJournal>,
        inner: Arc<dyn PermissionApprover>,
        request_header: RequestHeaderData,
        provider: &str,
        model: &str,
        turn: u64,
        header_reason: Option<&'static str>,
    ) -> (Self, JournalingApprover) {
        let recorder = Self::new(
            journal,
            request_header,
            provider,
            model,
            turn,
            header_reason,
        );
        let approver = recorder.approver(inner);
        (recorder, approver)
    }

    /// Close the step (if open), close the turn, flush, and prepare the
    /// withheld terminal RunEvent for publication. Returns the journal
    /// error (merged into the run result by the caller) plus the RunEvents
    /// to publish to the frontend — FP-09: publication happens outside the
    /// recorder lock in the caller.
    ///
    /// Audit P1-09: a successful terminal (completed/cancelled) may only
    /// reach the frontend after the closing `turn/end` is durable. When
    /// the final flush fails, the withheld success is replaced by a
    /// `RunFailed` carrying the journal error so the event stream and the
    /// completion channel agree.
    /// PR-03（INV-DSF3）：安全拒答绝不写入正式 `assistant/message`，先保留已计费 usage
    /// 并对账 run 账本，再以 `content_refused` 失败块记入 `assistant/attempt`。
    pub(crate) fn record_refusal_attempt(&mut self, request_id: Option<&str>) {
        self.text.clear();
        self.reasoning.clear();
        self.completed_calls.clear();
        let usage = self.stream_usage.take();
        if let Some(usage) = &usage {
            self.assistant_stream.push(
                crate::session::event::now_ms(),
                serde_json::json!({"type": "usage", "usage": usage_value(usage)}),
            );
        }
        let mut failure = serde_json::json!({
            "message": "model refused to answer",
            "code": "content_refused",
        });
        if let Some(id) = request_id.filter(|id| !id.trim().is_empty()) {
            failure["requestId"] = serde_json::json!(id);
        }
        self.assistant_stream.push(
            crate::session::event::now_ms(),
            serde_json::json!({
                "type": "finish",
                "reason": {
                    "kind": "error",
                    "failure": failure,
                }
            }),
        );
        let actual = usage.map(|u| u.input_tokens.saturating_add(u.output_tokens));
        if actual.is_none()
            && let Some(ledger) = &self.budget.ledger
        {
            ledger.commit_pending();
        }
        for event in self.budget.crossing_events(actual, 0) {
            self.append_quietly(event);
        }
    }

    pub(crate) fn finish(&mut self, reason: TurnEndReason) -> (Option<String>, Vec<RunEvent>) {
        // PR-03：安全拒答绝不写入正式 assistant/message，仅记录 assistant/attempt 并保留计费 usage。
        if let TurnEndReason::Error { error } = &reason
            && error.get("hint").and_then(Value::as_str) == Some("content_refused")
        {
            let request_id = error.get("requestId").and_then(Value::as_str);
            self.record_refusal_attempt(request_id);
        }
        // B2（DSH 0.1.1-rc.1 对齐）：aborted 终态的部分产出前缀定稿为
        // `interrupted: true` 的 assistant/message（恢复合成收尾不经过
        // 本路径，语义不变）。
        let interrupted = matches!(reason, TurnEndReason::Aborted { .. });
        self.close_open_step_interrupted(interrupted);
        let turn = self.shared.lock().map(|shared| shared.turn).unwrap_or(0);
        self.append_quietly(NewSessionEvent::new(
            "turn/end",
            payloads::turn_end(turn, &reason),
        ));
        let flush_error = self.journal.flush().err();
        if let Some(error) = flush_error {
            self.journal_error.get_or_insert(error.clone());
        }
        self.publish_terminal()
    }
    /// Flush the final step without writing a turn terminal. Task workers still
    /// have scope disposal and acceptance gates to settle before that terminal.
    pub(crate) fn prepare_terminal(&mut self, interrupted: bool) -> Option<String> {
        self.close_open_step_interrupted(interrupted);
        self.flush_quietly();
        self.journal_error.clone()
    }
    /// The caller already committed turn/end with its Task acceptance CAS.
    pub(crate) fn terminal_committed(&mut self) -> (Option<String>, Vec<RunEvent>) {
        self.publish_terminal()
    }
    fn publish_terminal(&mut self) -> (Option<String>, Vec<RunEvent>) {
        // A success terminal requires the journal to be healthy for the
        // WHOLE turn, not just the final flush: an append that failed
        // mid-run already made the durable log incomplete, and the
        // completion channel will report failure — the event stream must
        // not claim success (audit P1-09, second pass).
        if self.journal_error.is_some() {
            let base = match self.terminal.take() {
                Some(RunEvent::RunFailed { message }) => message,
                _ => String::new(),
            };
            let error = self.journal_error.clone().expect("just checked");
            let message = if base.is_empty() {
                format!("session journal failed: {error}")
            } else {
                format!("{base}; session journal failed: {error}")
            };
            self.published.push(RunEvent::RunFailed { message });
        } else if let Some(terminal) = self.terminal.take() {
            self.published.push(terminal);
        }
        (
            self.journal_error.clone(),
            std::mem::take(&mut self.published),
        )
    }

    /// Capacity recovery records a failed attempt before maintenance; it never fabricates tool output.
    pub(crate) fn finish_capacity_failure(
        &mut self,
        kind: crate::model::ModelErrorKind,
    ) -> Result<(), String> {
        let usage = self.stream_usage.take();
        if let Some(usage) = &usage {
            self.assistant_stream.push(
                crate::session::event::now_ms(),
                serde_json::json!({"type":"usage","usage":usage_value(usage)}),
            );
        }
        self.assistant_stream.push(crate::session::event::now_ms(),serde_json::json!({"type":"finish","reason":{"kind":"error","failure":{"message":"request capacity exceeded","code":kind.as_code()}}}));
        self.assistant_attempt();
        let actual = usage.map(|usage| usage.input_tokens.saturating_add(usage.output_tokens));
        if actual.is_none()
            && let Some(ledger) = &self.budget.ledger
        {
            ledger.commit_pending();
        }
        for event in self.budget.crossing_events(actual, 0) {
            self.append_quietly(event);
        }
        self.prepare_context_boundary()
    }

    /// 故障转移前落盘失败尝试并关闭当前 step（不结束 user turn）。
    pub(crate) fn finish_failover_failure(
        &mut self,
        kind: crate::model::ModelErrorKind,
    ) -> Result<(), String> {
        let usage = self.stream_usage.take();
        if let Some(usage) = &usage {
            self.assistant_stream.push(
                crate::session::event::now_ms(),
                serde_json::json!({"type":"usage","usage":usage_value(usage)}),
            );
        }
        let code = kind.as_code();
        self.assistant_stream.push(
            crate::session::event::now_ms(),
            serde_json::json!({
                "type": "finish",
                "reason": {"kind": "error", "failure": {"message": "model failover triggered", "code": code}},
            }),
        );
        self.assistant_attempt();
        let actual = usage.map(|usage| usage.input_tokens.saturating_add(usage.output_tokens));
        if actual.is_none()
            && let Some(ledger) = &self.budget.ledger
        {
            ledger.commit_pending();
        }
        for event in self.budget.crossing_events(actual, 0) {
            self.append_quietly(event);
        }
        self.prepare_context_boundary()
    }

    /// 切换后续 step 的记录路由，下次 `open_step()` 自动落盘 `request/header`。
    /// 保留已挂起的 `"initial"` / `"resume"` 原因，仅在未设置时置为 `"change"`。
    pub(crate) fn switch_model_route(
        &mut self,
        provider: &str,
        model: &str,
        route_patch: serde_json::Map<String, Value>,
        strip_view_image: bool,
    ) {
        self.provider = provider.to_owned();
        self.model = model.to_owned();
        if let Some(current) = self.request_header.as_object_mut() {
            current.extend(route_patch);
        }
        if let Some(tools) = self.request_header["tools"].as_array_mut() {
            if strip_view_image {
                if let Some(index) = tools.iter().position(|tool| tool["name"] == "view_image") {
                    self.stashed_view_image = Some(tools.remove(index));
                }
            } else if let Some(saved) = self.stashed_view_image.take()
                && !tools.iter().any(|tool| tool["name"] == "view_image")
            {
                tools.push(saved);
            }
        }
        self.header_reason.get_or_insert("change");
    }

    /// A compaction boundary closes a complete step, without ending the user turn.
    pub(crate) fn prepare_context_boundary(&mut self) -> Result<(), String> {
        self.close_open_step();
        for event in self.budget.crossing_events(None, 0) {
            self.append_quietly(event);
        }
        self.flush_quietly();
        self.journal_error.clone().map_or(Ok(()), Err)
    }

    /// Emit `step/end` for the open step, keeping any partial assistant
    /// message first: a step cut short by a stream failure still keeps the
    /// partial text the UI already showed (the same guarantee `finish`
    /// gives the whole turn).
    fn close_open_step(&mut self) {
        self.close_open_step_interrupted(false);
    }

    /// [`Self::close_open_step`] 的参数化核：`interrupted` 仅在取消
    /// 终态的部分产出定稿上为真（settled 路径恒假）。
    fn close_open_step_interrupted(&mut self, interrupted: bool) {
        if !self.step_open {
            return;
        }
        if !self.message_emitted && self.has_partial_message() {
            let finish = self
                .stream_finish
                .clone()
                .unwrap_or(crate::model::FinishReason::Cancelled);
            self.assistant_message_interrupted(interrupted, &finish);
            self.message_emitted = true;
        } else if !self.message_emitted
            && (!self.assistant_stream.is_empty() || self.stream_finish.is_some())
        {
            self.assistant_attempt();
        }
        if self.message_emitted {
            self.pair_unfinished_tool_calls();
        }
        let (turn, step) = self.state();
        self.append_quietly(NewSessionEvent::new(
            "step/end",
            payloads::step_end(turn, step),
        ));
        if let Ok(mut shared) = self.shared.lock() {
            shared.step = step + 1;
        }
        self.step_open = false;
    }

    /// Close every current-step tool call that will not receive a real result.
    /// Crash recovery already synthesizes the same pair for an open turn; a
    /// user abort that writes `step/end` first would otherwise leave a hole
    /// that later compaction cannot cross.
    fn pair_unfinished_tool_calls(&mut self) {
        let unfinished = self
            .completed_calls
            .iter()
            .filter(|call| {
                self.shared
                    .lock()
                    .map(|shared| !shared.is_resulted(&call.id))
                    .unwrap_or(false)
            })
            .cloned()
            .collect::<Vec<_>>();
        if unfinished.is_empty() {
            return;
        }
        let (turn, step) = self.state();
        let sources = self.last_assistant_seq.into_iter().collect::<Vec<_>>();
        for call in unfinished {
            let started = self
                .shared
                .lock()
                .map(|shared| shared.is_journaled(&call.id))
                .unwrap_or(false);
            let event = NewSessionEvent::new(
                "tool/result",
                crate::session::recovery::interrupted_tool_result(turn, step, &call.id, started),
            )
            .append(sources.clone());
            self.append_quietly(event);
            if let Ok(mut shared) = self.shared.lock() {
                shared.mark_resulted(&call.id);
            }
        }
        self.flush_quietly();
    }

    fn append_quietly(&mut self, event: NewSessionEvent) -> Option<u64> {
        if self.journal_error.is_some() {
            return None;
        }
        match self.journal.append(event) {
            Ok(seq) => Some(seq),
            Err(error) => {
                self.journal_error.get_or_insert(error);
                None
            }
        }
    }

    fn flush_quietly(&mut self) {
        if self.journal_error.is_some() {
            return;
        }
        if let Err(error) = self.journal.flush() {
            self.journal_error.get_or_insert(error);
        }
    }

    fn open_step(&mut self) {
        if self.step_open {
            return;
        }
        // `shared.step` is the number of the step now opening (1-based,
        // DSH coordinate chain); it advances when the step closes, so every
        // reader between open and close sees the same step number.
        let (turn, step) = {
            let shared = self.shared.lock().expect("recorder lock");
            (shared.turn, shared.step)
        };
        self.append_quietly(NewSessionEvent::new(
            "step/start",
            payloads::step_start(turn, step),
        ));
        if crate::session::compat::SYSTEM_PROMPT_AS_SURFACE {
            self.journal_system_head(turn, step);
        }
        if let Some(reason) = self.header_reason.take() {
            self.request_witness_pending = true;
            // V3: the system prompt travels as the protected surface head,
            // never as `header.system` (native admission refuses it). The
            // working copy keeps `system` so the change detector can compare
            // prompts; only the persisted header is stripped.
            let header = persisted_request_header(&self.request_header);
            let payload = serde_json::json!({
                "header": header,
                "reason": reason,
            });
            self.append_quietly(NewSessionEvent::new("request/header", payload));
        }
        self.step_open = true;
        self.message_emitted = false;
        self.last_assistant_seq = None;
        self.text.clear();
        self.reasoning.clear();
        self.completed_calls.clear();
        if let Ok(mut shared) = self.shared.lock() {
            // 新步骤开启必须清空步级调用状态，防止跨步复用 call_id 跳过 tool/call 屏障或漏补中断结果。
            shared.reset_step();
        }
        self.assistant_stream = AssistantStreamAccumulator::default();
        self.stream_finish = None;
        self.replay_state = None;
        self.stream_usage = None;
        self.request_calibration = None;
        self.pending_retry_id = None;
        self.next_block_index = 0;
    }

    /// The V3 protected head: the first step reserves it (empty prompt →
    /// `content: []`), a changed prompt inserts a replacement covering
    /// exactly the head and citing it. DSH: "The first `step/start` is
    /// followed immediately by an empty `system/message` append"; later
    /// steps never create another head.
    fn journal_system_head(&mut self, turn: u64, step: u64) {
        let prompt = self
            .request_header
            .get("system")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if prompt == self.journaled_system_prompt && self.system_head_seq.is_some() {
            return;
        }
        let message = serde_json::json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "role": "system",
            "content": if prompt.is_empty() {
                Vec::<Value>::new()
            } else {
                vec![payloads::text_block(&prompt)]
            },
            "source": { "kind": "plugin:clat" },
        });
        let event = match self.system_head_seq {
            None => NewSessionEvent::new(
                "system/message",
                serde_json::json!({ "turn": turn, "step": step, "message": message }),
            )
            .append(Vec::new()),
            Some(head) => NewSessionEvent::new(
                "system/message",
                serde_json::json!({ "turn": turn, "step": step, "message": message }),
            )
            .replace(head, head, vec![head]),
        };
        if let Some(seq) = self.append_quietly(event) {
            self.request_witness_pending = true;
            self.system_head_seq = Some(seq);
            self.journaled_system_prompt = prompt;
        }
    }

    pub(crate) fn stage_model_request(
        &mut self,
        snapshot: &crate::plugins::services::RuntimeSnapshot,
    ) {
        if snapshot.apply(&mut self.request_header) {
            self.header_reason.get_or_insert("change");
        }
    }

    pub(crate) fn flush_model_request(&mut self) -> Result<(), String> {
        if self.request_witness_pending {
            self.flush_quietly();
            self.request_witness_pending = false;
        }
        self.journal_error.clone().map_or(Ok(()), Err)
    }

    /// Whether deltas accumulated for the open step have content worth a
    /// partial assistant/message (a step cut short by a stream failure).
    fn has_partial_message(&self) -> bool {
        !self.text.is_empty() || !self.reasoning.is_empty()
    }

    fn chunk(&mut self, chunk: Value) {
        self.assistant_stream
            .push(crate::session::event::now_ms(), chunk);
    }

    /// Streaming deltas of an open step (everything except the retry
    /// meta-events, which journal even between steps).
    fn handle_stream_chunk(&mut self, stream: ModelEvent) {
        match stream {
            ModelEvent::TextDelta { delta } | ModelEvent::RefusalDelta { delta } => {
                self.text.push_str(&delta);
                self.chunk(payloads::chunks::text_delta(0, &delta));
            }
            ModelEvent::ReasoningDelta { delta } | ModelEvent::ReasoningSummaryDelta { delta } => {
                self.reasoning.push_str(&delta);
                self.chunk(payloads::chunks::reasoning_delta(1, &delta));
            }
            ModelEvent::ToolCallStarted { call_id, name } => {
                let index = 2 + self.next_block_index();
                self.chunk(payloads::chunks::tool_call_delta(
                    index,
                    &call_id,
                    name.as_deref(),
                    "",
                ));
                if let Ok(mut shared) = self.shared.lock() {
                    shared.stash_stream_block(call_id, index);
                }
            }
            ModelEvent::ToolArgumentsDelta { call_id, delta } => {
                let index = self
                    .shared
                    .lock()
                    .ok()
                    .and_then(|shared| shared.stream_block_index(&call_id))
                    .unwrap_or(2);
                self.chunk(payloads::chunks::tool_call_delta(
                    index, &call_id, None, &delta,
                ));
            }
            ModelEvent::ToolCallCompleted { call } => {
                self.completed_calls.push(call.clone());
            }
            // 流末 usage 暂存：随 ModelResponded 落进本条 assistant/
            // message（DSH usage 字段）。每个 step 重置——重试的失败
            // 尝试不上报 usage，不能让上一次的值渗进本条消息。
            ModelEvent::Usage(usage) => {
                self.stream_usage = Some(usage.clone());
            }
            ModelEvent::ResponseCompleted { finish_reason } => {
                self.stream_finish = Some(finish_reason.clone());
            }
            ModelEvent::ResponseStarted { .. } | ModelEvent::ProviderEvent { .. } => {}
            ModelEvent::RetryScheduled { .. } | ModelEvent::RetryStarted { .. } => {}
        }
    }

    fn next_block_index(&mut self) -> u64 {
        self.next_block_index += 1;
        self.next_block_index - 1
    }

    /// Compose and append the `assistant/message` for the open step.
    fn assistant_message(&mut self, finish: &crate::model::FinishReason) {
        self.assistant_message_interrupted(false, finish);
    }

    /// [`Self::assistant_message`] 的参数化核（B2）：部分产出定稿时
    /// 由取消路径传入 `interrupted: true`。
    fn assistant_message_interrupted(
        &mut self,
        interrupted: bool,
        finish: &crate::model::FinishReason,
    ) {
        let (turn, step) = {
            let shared = self.shared.lock().expect("recorder lock");
            (shared.turn, shared.step)
        };
        let mut content = Vec::new();
        if !self.reasoning.is_empty() {
            content.push(payloads::reasoning_block(&self.reasoning));
        }
        if !self.text.is_empty() {
            content.push(payloads::text_block(&self.text));
        }
        for call in &self.completed_calls {
            content.push(payloads::tool_call_block(
                &call.id,
                &call.name,
                &call.arguments,
            ));
        }
        // INV-S6：sampling usage 在 assistant/message 落账点归并（DSH
        // 字节形状不变——只是 usage 数值含桥接调用的 token）。空单元
        // 不落 usage，保持零桥接 run 的 journal 字节与从前一致。
        // FP-01：主循环与 aux 分开记账——主循环走预留对账（usage 到达
        // → reconcile 替换预留；无 usage → 预留兑现），aux 照旧 charge。
        let main_usage = self.stream_usage.take();
        let aux_usage = self.take_aux_usage();
        let usage = merged_usage(main_usage.clone(), aux_usage.clone());
        let mut payload = payloads::assistant_message(
            turn,
            step,
            content,
            &self.provider,
            &self.model,
            usage.as_ref(),
        );
        if let Some(replay) = self.replay_state.take() {
            payload = payloads::with_replay_state(payload, &replay);
        }
        let replay_state = payload["message"]["source"].get("replayState").cloned();
        self.finish_embedded_stream(usage.as_ref(), replay_state.as_ref(), finish);
        payload["stream"] = self.assistant_stream.take_value();
        if let Some(calibration) = self.request_calibration.take() {
            payload[crate::model::RequestCalibration::FIELD] = serde_json::json!(calibration);
        }
        if interrupted {
            // B2：可选信封级字段（DSH types.ts:277），跨工具读取时取消
            // 前缀可辨。settled 路径永不写入（B2 反向腿测试钉住）。
            payload["interrupted"] = serde_json::json!(true);
        }
        let event = NewSessionEvent::new("assistant/message", payload).append(Vec::new());
        self.last_assistant_seq = self.append_quietly(event);
        // B1/FP-01：落账即累计护栏口径（input+output；缓存命中已在
        // input 内，不重复计），跨 50%/90% 各发一次持久化预警。
        let main_spent = match main_usage {
            Some(usage) => Some(usage.input_tokens.saturating_add(usage.output_tokens)),
            None => {
                // 无主循环 usage：预留兑现（若 run.rs 未预留则无操作——
                // recorder 直驱的测试路径等同旧 charge 语义）。
                if let Some(ledger) = &self.budget.ledger {
                    ledger.commit_pending();
                }
                None
            }
        };
        let aux_spent = aux_usage
            .map(|usage| usage.input_tokens.saturating_add(usage.output_tokens))
            .unwrap_or(0);
        if main_spent.is_some() || aux_spent > 0 {
            for event in self.budget.crossing_events(main_spent, aux_spent) {
                self.append_quietly(event);
            }
        }
    }

    fn assistant_attempt(&mut self) {
        let (turn, step) = self.state();
        if let Some(finish) = self.stream_finish.clone() {
            let usage = self.stream_usage.clone();
            let replay = self.replay_state.clone();
            self.finish_embedded_stream(usage.as_ref(), replay.as_ref(), &finish);
        }
        let payload = serde_json::json!({
            "turn": turn,
            "step": step,
            "stream": self.assistant_stream.take_value(),
        });
        self.append_quietly(NewSessionEvent::new("assistant/attempt", payload));
        self.text.clear();
        self.reasoning.clear();
        self.completed_calls.clear();
        if let Ok(mut shared) = self.shared.lock() {
            // 重试前的失败 attempt 必须清理暂存块与调用队列，避免残留污染下一次尝试。
            shared.reset_step();
        }
        self.stream_usage = None;
        self.replay_state = None;
        self.stream_finish = None;
    }

    fn finish_embedded_stream(
        &mut self,
        usage: Option<&crate::model::Usage>,
        replay_state: Option<&Value>,
        finish: &crate::model::FinishReason,
    ) {
        let time = crate::session::event::now_ms();
        if let Some(usage) = usage {
            self.assistant_stream.push(
                time,
                serde_json::json!({
                    "type": "usage",
                    "usage": usage_value(usage),
                }),
            );
        }
        let mut chunk = serde_json::json!({
            "type": "finish",
            "reason": finish_reason_value(finish),
        });
        if let Some(replay_state) = replay_state {
            chunk["replayState"] = replay_state.clone();
        }
        self.assistant_stream.push(time, chunk);
        self.stream_finish = None;
    }

    /// B1：装入花费护栏（run_lifecycle 于 run 组装时调用）。
    pub(crate) fn set_run_ledger(&mut self, ledger: std::sync::Arc<crate::model::RunSpendLedger>) {
        self.budget = RunBudgetEvents {
            ledger: Some(ledger),
            warned_half: false,
            warned_most: false,
        };
    }

    fn state(&self) -> (u64, u64) {
        let shared = self.shared.lock().expect("recorder lock");
        (shared.turn, shared.step)
    }

    /// 取空 sampling 记账单元；全零（本步无桥接调用）返回 None，避免
    /// 给无 usage 的消息落一个全零 usage 对象。
    fn take_aux_usage(&mut self) -> Option<crate::model::Usage> {
        let cell = self.aux_usage.as_ref()?;
        let drained = cell
            .lock()
            .ok()
            .map(|mut guard| std::mem::take(&mut *guard))?;
        if drained == crate::model::Usage::default() {
            None
        } else {
            Some(drained)
        }
    }
}

/// B1 花费护栏的预警状态：cap 与已发标志。事件名 `clat/budget`，
/// 信封 `ignorable: true`（DSH 读取器按规跳过——CLAT 自产词表外的
/// 唯一事件类型，四道门见 catalog/admission/replay 注记）。
#[derive(Default)]
struct RunBudgetEvents {
    /// F-1（审计）：累计与硬顶都在共享账本（run.rs 检查点同源——
    /// 预警数字与硬停文案唯一仪表）；这里只留一次性预警的已发标志。
    ledger: Option<std::sync::Arc<crate::model::RunSpendLedger>>,
    warned_half: bool,
    warned_most: bool,
}

impl RunBudgetEvents {
    /// 跨阈值检查：返回本步需要新发的预警事件（50% 文案预告重置语义）。
    /// FP-01：主循环 usage 走对账（`Some(actual)` → reconcile 替换预留；
    /// `None` → 调用方已 commit_pending，这里不重复）；aux 照旧 charge。
    fn crossing_events(&mut self, main_spent: Option<u64>, aux_spent: u64) -> Vec<NewSessionEvent> {
        let Some(ledger) = &self.ledger else {
            return Vec::new();
        };
        if let Some(actual) = main_spent {
            ledger.reconcile(actual);
        }
        if aux_spent > 0 {
            ledger.charge(aux_spent);
        }
        let Some(cap) = ledger.cap else {
            return Vec::new();
        };
        let used = ledger.used();
        let mut events = Vec::new();
        if !self.warned_half && used >= cap / 2 {
            self.warned_half = true;
            events.push(
                NewSessionEvent::new(
                    "clat/budget",
                    serde_json::json!({
                        "kind": "warn",
                        "level": 50,
                        "usedTokens": used,
                        "capTokens": cap,
                    }),
                )
                .log_only(),
            );
        }
        // FIX-1/CA-01：`cap * 9` 在大 cap（用户可自定义到 u64::MAX）下
        // 溢出。精确无溢出等价：cap = 10a + b 时 cap*9/10 == 9a + 9b/10
        // （90a 整除 10，两项各自不越 u64）。
        let most = cap / 10 * 9 + cap % 10 * 9 / 10;
        if !self.warned_most && used >= most {
            self.warned_most = true;
            events.push(
                NewSessionEvent::new(
                    "clat/budget",
                    serde_json::json!({
                        "kind": "warn",
                        "level": 90,
                        "usedTokens": used,
                        "capTokens": cap,
                    }),
                )
                .log_only(),
            );
        }
        events
    }
}

/// 流末 usage + sampling 归并：任一侧缺失时保留另一侧。
fn merged_usage(
    streamed: Option<crate::model::Usage>,
    aux: Option<crate::model::Usage>,
) -> Option<crate::model::Usage> {
    match (streamed, aux) {
        (None, None) => None,
        (Some(usage), None) | (None, Some(usage)) => Some(usage),
        (Some(mut total), Some(aux)) => {
            total.add_assign(&aux);
            Some(total)
        }
    }
}

fn usage_value(usage: &crate::model::Usage) -> Value {
    let mut value = serde_json::json!({
        "inputTokens": usage.input_tokens,
        "outputTokens": usage.output_tokens,
    });
    if let Some(cached) = usage.cached_input_tokens {
        value["cacheReadTokens"] = serde_json::json!(cached);
    }
    if let Some(reasoning) = usage.reasoning_tokens {
        value["reasoningTokens"] = serde_json::json!(reasoning);
    }
    value
}

fn finish_reason_value(finish: &crate::model::FinishReason) -> Value {
    use crate::model::FinishReason;
    match finish {
        FinishReason::Completed | FinishReason::Refusal | FinishReason::Incomplete => {
            serde_json::json!({ "kind": "stop" })
        }
        FinishReason::ToolCalls => serde_json::json!({ "kind": "tool-calls" }),
        FinishReason::MaxTokens => serde_json::json!({ "kind": "max-tokens" }),
        FinishReason::Cancelled => serde_json::json!({
            "kind": "aborted",
            "failure": { "message": "model stream cancelled", "code": "CANCELLED" },
        }),
        FinishReason::Error => serde_json::json!({
            "kind": "error",
            "failure": { "message": "model stream failed", "code": "MODEL_ERROR" },
        }),
        FinishReason::Unknown(reason) => serde_json::json!({
            "kind": "error",
            "failure": { "message": reason, "code": "UNKNOWN_FINISH_REASON" },
        }),
    }
}

impl SessionRecorder {
    /// FP-09：journal 变换 + 返回待转发事件（终态扣到 `finish`）。
    /// 兼容面：`EventSink::emit` 调它并丢弃返回——recorder 直驱的
    /// 测试不变；需要断言转发面的测试用本方法/`take_forwarded`。
    pub(crate) fn emit_and_forward(&mut self, event: RunEvent) -> Vec<RunEvent> {
        self.record(event);
        std::mem::take(&mut self.forwarded)
    }

    /// 取走累积的待转发事件（`EventSink::emit` 兼容路径累积于此）。
    pub(crate) fn take_forwarded(&mut self) -> Vec<RunEvent> {
        std::mem::take(&mut self.forwarded)
    }

    pub(crate) fn force_terminal_failure(&mut self, message: impl Into<String>) {
        self.terminal = Some(RunEvent::RunFailed {
            message: message.into(),
        });
    }

    crate::session::catalog::run_event_seats!(define_recorder_dispatch, recorder, input, object);
}

impl EventSink for SessionRecorder {
    fn emit(&mut self, event: RunEvent) {
        self.emit_and_forward(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::run_journal::SeqRange;
    use crate::tool::ToolResult;
    use serde_json::json;
    use std::sync::Mutex as StdMutex;

    /// A journal that records appends and can be inspected; `fail_flush_at`
    /// makes the Nth flush fail (1-based) to exercise the terminal barrier.
    struct RecordingJournal {
        events: StdMutex<Vec<NewSessionEvent>>,
        flushes: StdMutex<usize>,
        fail_flush_at: Option<usize>,
        /// Fail every append: models a journal that broke mid-run while the
        /// final flush still succeeds (audit P1-09, second pass).
        fail_appends: bool,
    }

    impl RecordingJournal {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                events: StdMutex::new(Vec::new()),
                flushes: StdMutex::new(0),
                fail_flush_at: None,
                fail_appends: false,
            })
        }

        fn with_failing_flush(fail_flush_at: usize) -> Arc<Self> {
            Arc::new(Self {
                events: StdMutex::new(Vec::new()),
                flushes: StdMutex::new(0),
                fail_flush_at: Some(fail_flush_at),
                fail_appends: false,
            })
        }

        fn with_failing_appends() -> Arc<Self> {
            Arc::new(Self {
                events: StdMutex::new(Vec::new()),
                flushes: StdMutex::new(0),
                fail_flush_at: None,
                fail_appends: true,
            })
        }

        fn events(&self) -> Vec<(String, Value)> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .map(|event| (event.event_type.clone(), event.data.clone()))
                .collect()
        }
    }

    impl RunJournal for RecordingJournal {
        fn append_atomic(&self, events: &[NewSessionEvent]) -> Result<SeqRange, String> {
            if self.fail_appends {
                return Err("injected append failure".into());
            }
            let mut inner = self.events.lock().unwrap();
            for event in events {
                inner.push(event.clone());
            }
            Ok(SeqRange {
                start: 0,
                end_inclusive: 0,
            })
        }
        fn flush(&self) -> Result<(), String> {
            let mut flushes = self.flushes.lock().unwrap();
            *flushes += 1;
            if Some(*flushes) == self.fail_flush_at {
                return Err("injected flush failure".into());
            }
            Ok(())
        }
    }

    fn header_data() -> RequestHeaderData {
        RequestHeaderData {
            header: json!({
                "config": { "provider": "prov", "model": "mdl", "thinking": "high" },
                "system": "you are clat",
                "tools": [{ "name": "read_file" }],
            }),
            base_system: "you are clat".into(),
            dynamic_instructions: None,
            tool_registry: None,
            system_head: None,
        }
    }

    fn recorder() -> (
        SessionRecorder,
        Arc<RecordingJournal>,
        Arc<StdMutex<Vec<RunEvent>>>,
    ) {
        let journal = RecordingJournal::new();
        // FP-09 起 recorder 不再持有 frontend sink；seen 仅保持 helper
        // 签名兼容（恒空）。需要断言转发面的测试改用
        // emit_and_forward / finish 的返回值。
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let recorder = SessionRecorder::new(
            Arc::clone(&journal) as Arc<dyn RunJournal>,
            header_data(),
            "prov",
            "mdl",
            1,
            Some("initial"),
        );
        (recorder, journal, seen)
    }

    /// S2：steering claim 落 mid-turn `user/message`——surface Append、
    /// 夹在上一条 assistant/message 与下一条之间；写侧先于消费它的下一
    /// step（durability barrier）。
    #[test]
    fn steering_applied_journals_a_mid_turn_user_message() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "first answer".into(),
            },
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        let forwarded = recorder.emit_and_forward(RunEvent::SteeringApplied {
            message: crate::message::MessageContent::text("also run the tests"),
            client_message_id: Some("mm2-w7-steering".into()),
            request_digest: None,
            receipt: None,
        });
        recorder.emit(RunEvent::ModelRequested {
            turn: 2,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 2,
            event: ModelEvent::TextDelta {
                delta: "steering handled".into(),
            },
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 2,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        assert!(recorder.finish(TurnEndReason::Completed).0.is_none());

        let events = journal.events();
        let types: Vec<&str> = events.iter().map(|(kind, _)| kind.as_str()).collect();
        let steering_index = types
            .iter()
            .position(|kind| *kind == "user/message")
            .expect("steering user/message journaled");
        // 夹在两条 assistant/message 之间（第一条 assistant 之前没有任何
        // user/message——recorder 不写首条，那是 prepare_run 的职责）。
        let first_assistant = types
            .iter()
            .position(|kind| *kind == "assistant/message")
            .expect("first assistant");
        let second_assistant = types
            .iter()
            .rposition(|kind| *kind == "assistant/message")
            .expect("second assistant");
        assert!(
            first_assistant < steering_index && steering_index < second_assistant,
            "steering user/message must sit between the two assistant messages: {types:?}"
        );
        // DSH 兼容载荷：role=user、source.kind=user、正文原样。
        let (_, payload) = &events[steering_index];
        assert_eq!(payload["role"], "user");
        assert_eq!(payload["source"]["kind"], "user");
        assert_eq!(payload["content"][0]["text"], "also run the tests");
        let receipt = forwarded
            .iter()
            .find_map(|event| match event {
                RunEvent::SteeringApplied { receipt, .. } => receipt.as_deref(),
                _ => None,
            })
            .expect("durable steering is forwarded with its committed receipt");
        assert_eq!(receipt.state, crate::message::AdmissionState::Committed);
        assert_eq!(receipt.client_message_id, "mm2-w7-steering");
        assert_eq!(
            receipt.committed_message_id.as_deref(),
            payload["id"].as_str()
        );
        assert!(!receipt.retryable);
    }

    #[test]
    fn streamed_usage_lands_on_its_own_step_and_resets_between_steps() {
        // DSH assistant/message.usage（TokenUsage 字段名）：流末 usage 落
        // 在当步的 assistant 消息上；每个 step 重置——上一步的值不得
        // 渗进未上报的下一步（重启还原的状态栏依赖此形状）。
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "with usage".into(),
            },
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::Usage(crate::model::Usage {
                input_tokens: 10,
                output_tokens: 2,
                cached_input_tokens: Some(4),
                reasoning_tokens: Some(1),
            }),
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        // 第二步不上报 usage：消息不得携带第一步的旧值。
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "no usage".into(),
            },
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        assert!(recorder.finish(TurnEndReason::Completed).0.is_none());

        let events = journal.events();
        let messages: Vec<&serde_json::Value> = events
            .iter()
            .filter(|(kind, _)| kind == "assistant/message")
            .map(|(_, payload)| payload)
            .collect();
        assert_eq!(messages.len(), 2);
        let usage = &messages[0]["usage"];
        assert_eq!(usage["inputTokens"], 10);
        assert_eq!(usage["outputTokens"], 2);
        assert_eq!(usage["cacheReadTokens"], 4);
        assert_eq!(usage["reasoningTokens"], 1);
        assert!(
            messages[1].get("usage").is_none(),
            "an unreported step must not inherit the previous step's usage"
        );
    }

    /// INV-S6（sampling 记账，2026-08-21）：桥接 usage 经 aux cell 在
    /// assistant/message 落账点归并进当步 usage——journal 侧的唯一记
    /// 账点，live/replay 平价靠它；落账即清空 cell（余量归 run worker
    /// 的终态补充路径）。空单元不落 usage 对象：零桥接 run 的 journal
    /// 字节与从前一致。
    #[test]
    fn aux_sampling_usage_merges_into_the_step_message_and_empty_cells_write_nothing() {
        let (mut recorder, journal, _seen) = recorder();
        let cell = Arc::new(Mutex::new(crate::model::Usage::default()));
        recorder.attach_aux_usage(Arc::clone(&cell));

        let step = |recorder: &mut SessionRecorder, delta: &str| {
            recorder.emit(RunEvent::ModelRequested {
                turn: 1,
                provider: "p".into(),
                model: "m".into(),
            });
            recorder.emit(RunEvent::ModelStream {
                turn: 1,
                event: ModelEvent::TextDelta {
                    delta: delta.into(),
                },
            });
        };
        let responded = |recorder: &mut SessionRecorder| {
            recorder.emit(RunEvent::ModelResponded {
                turn: 1,
                outcome: crate::event::ModelOutcome {
                    has_text: true,
                    tool_calls: 0,
                },
                finish_reason: crate::model::FinishReason::Completed,
                provider_replay: None,
            });
        };

        // 第一步：模型 usage 10/2 + 桥接 usage 3/1 → 落 13/3。
        step(&mut recorder, "a");
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::Usage(crate::model::Usage {
                input_tokens: 10,
                output_tokens: 2,
                ..crate::model::Usage::default()
            }),
        });
        cell.lock().unwrap().add_assign(&crate::model::Usage {
            input_tokens: 3,
            output_tokens: 1,
            ..crate::model::Usage::default()
        });
        responded(&mut recorder);

        // 第二步：模型不上报 usage，但桥接有 5/0 → 仍落 usage 5/0
        //（取消余量走 worker 路径，这里是常规归并）。
        step(&mut recorder, "b");
        cell.lock().unwrap().add_assign(&crate::model::Usage {
            input_tokens: 5,
            ..crate::model::Usage::default()
        });
        responded(&mut recorder);

        // 第三步：模型不上报、桥接为零 → 无 usage 字段（字节不变）。
        step(&mut recorder, "c");
        responded(&mut recorder);
        assert!(recorder.finish(TurnEndReason::Completed).0.is_none());

        let events = journal.events();
        let messages: Vec<&serde_json::Value> = events
            .iter()
            .filter(|(kind, _)| kind == "assistant/message")
            .map(|(_, payload)| payload)
            .collect();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["usage"]["inputTokens"], 13);
        assert_eq!(messages[0]["usage"]["outputTokens"], 3);
        assert_eq!(messages[1]["usage"]["inputTokens"], 5);
        assert_eq!(messages[1]["usage"]["outputTokens"], 0);
        assert!(
            messages[2].get("usage").is_none(),
            "an empty aux cell must not materialize a zero usage object"
        );
        // 落账清空 cell：worker 的终态余量补充只看取消/失败尾巴。
        assert_eq!(
            *cell.lock().unwrap(),
            crate::model::Usage::default(),
            "landed usage must drain the cell"
        );
    }

    /// SV 判别腿：持久 request/header 的 canonical 形——空 tools:[],
    /// 必须缺省（native V3 admission 拒绝空可选字段）。pre-fix 红：
    /// 写侧原样落盘空数组，自家准入即拒载。
    #[test]
    fn persisted_header_omits_empty_tools() {
        let journal = RecordingJournal::new();
        let mut data = header_data();
        if let Some(object) = data.header.as_object_mut() {
            object.insert("tools".into(), json!([]));
        }
        let mut recorder = SessionRecorder::new(
            Arc::clone(&journal) as Arc<dyn RunJournal>,
            data,
            "prov",
            "mdl",
            1,
            Some("initial"),
        );
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        let _ = recorder.finish(TurnEndReason::Completed);
        let header = journal
            .events()
            .into_iter()
            .find(|(kind, _)| kind == "request/header")
            .map(|(_, data)| data)
            .expect("request/header journaled");
        assert!(
            header["header"].get("tools").is_none(),
            "empty tools must be omitted in the persisted header: {header}"
        );
    }

    #[test]
    fn text_turn_produces_dsh_event_sequence() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta { delta: "He".into() },
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta { delta: "y".into() },
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        recorder.emit(RunEvent::RunCompleted {
            output: "Hey".into(),
            turns: 1,
            usage: Default::default(),
        });
        let (error, published) = recorder.finish(TurnEndReason::Completed);
        assert!(error.is_none());

        let types: Vec<String> = journal.events().into_iter().map(|(kind, _)| kind).collect();
        let types: Vec<&str> = types.iter().map(String::as_str).collect();
        assert_eq!(
            types,
            vec![
                "step/start",
                "system/message",
                "request/header",
                "assistant/message",
                "step/end",
                "turn/end",
            ]
        );
        let events = journal.events();
        // 首个 step 是 1（DSH 1 基 turn/step 坐标链，V3 对齐）。
        assert_eq!(events[0].1["step"], json!(1));
        // 受保护头随首 step/start 落位并携带系统提示词（V3 面）。
        let head = &events[1].1;
        assert_eq!(head["turn"], json!(1));
        assert_eq!(head["step"], json!(1));
        assert_eq!(head["message"]["role"], json!("system"));
        assert_eq!(head["message"]["content"][0]["text"], json!("you are clat"));
        assert_eq!(head["message"]["source"], json!({"kind": "plugin:clat"}));
        // request/header 记录模型实际看到的配置/tools——system 不再进头
        //（V3 native 准入拒绝），提示词的唯一持久面是受保护头。
        assert_eq!(events[2].1["reason"], json!("initial"));
        assert_eq!(events[2].1["header"]["config"]["model"], json!("mdl"));
        assert!(events[2].1["header"].get("system").is_none());
        assert_eq!(
            events[2].1["header"]["tools"][0]["name"],
            json!("read_file")
        );
        let message = &events[3].1;
        assert_eq!(message["message"]["content"][0]["text"], "Hey");
        assert_eq!(message["stream"][0]["type"], "text-chunks");
        assert_eq!(message["stream"][0]["texts"], json!(["He", "y"]));
        assert_eq!(message["stream"][1]["type"], "chunk");
        assert_eq!(message["stream"][1]["chunk"]["type"], "finish");
        assert_eq!(message["message"]["source"]["kind"], "model");
        assert_eq!(message["step"], json!(1));
        // The terminal event reached the UI only after the flush in finish.
        let seen = &published;
        assert!(
            seen.iter()
                .any(|event| matches!(event, RunEvent::RunCompleted { .. }))
        );
    }

    #[test]
    fn provider_replay_state_persists_into_the_assistant_message_source() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: Some(json!({ "reasoning": ["item-1", "item-2"] })),
        });
        let _ = recorder.finish(TurnEndReason::Completed);
        let events = journal.events();
        let message = events
            .into_iter()
            .find(|(kind, _)| kind == "assistant/message")
            .expect("assistant message");
        // 修复前：replayState 从不落盘，冷恢复后 OpenAI Responses 的
        // reasoning items 丢失（审计 P1-11 的失败序列）。
        assert_eq!(
            message.1["message"]["source"]["replayState"]["reasoning"],
            json!(["item-1", "item-2"])
        );
    }

    #[test]
    fn terminal_flush_failure_publishes_only_run_failed() {
        let journal = RecordingJournal::with_failing_flush(1);
        let mut recorder = SessionRecorder::new(
            Arc::clone(&journal) as Arc<dyn RunJournal>,
            header_data(),
            "prov",
            "mdl",
            1,
            Some("initial"),
        );
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::RunCompleted {
            output: "done".into(),
            turns: 1,
            usage: Default::default(),
        });
        let (error, published) = recorder.finish(TurnEndReason::Completed);
        let error = error.expect("error");
        assert!(error.contains("injected flush failure"));
        // 修复前：UI 事件流收到 RunCompleted，而 completion 通道携带失败
        // ——两个公开通道互相矛盾（审计 P1-09 的失败序列）。FP-09 起
        // 断言面 = finish 返回的待发布终态（锁外转发由调用方执行）。
        let seen = &published;
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event, RunEvent::RunCompleted { .. })),
            "no success terminal may be published after a failed final flush"
        );
        assert!(
            seen.iter().any(|event| matches!(
                event,
                RunEvent::RunFailed { message } if message.contains("session journal failed")
            )),
            "the journal failure must reach the UI as RunFailed"
        );
    }

    #[test]
    fn mid_run_append_failure_publishes_only_run_failed_even_if_final_flush_succeeds() {
        let journal = RecordingJournal::with_failing_appends();
        let mut recorder = SessionRecorder::new(
            Arc::clone(&journal) as Arc<dyn RunJournal>,
            header_data(),
            "prov",
            "mdl",
            1,
            Some("initial"),
        );
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::RunCompleted {
            output: "done".into(),
            turns: 1,
            usage: Default::default(),
        });
        // 修复前：只检查最终 flush——中途 append 已失败而最终 flush 成功
        // 时仍发布 RunCompleted，completion 通道却报告失败（复审第二轮
        // 发现的半修复）。
        let (error, published) = recorder.finish(TurnEndReason::Completed);
        let error = error.expect("error");
        assert!(error.contains("injected append failure"));
        assert!(
            !published
                .iter()
                .any(|event| matches!(event, RunEvent::RunCompleted { .. })),
            "no success terminal may survive a mid-run journal failure"
        );
        assert!(published.iter().any(|event| matches!(
            event,
            RunEvent::RunFailed { message } if message.contains("session journal failed")
        )));
    }

    #[test]
    fn retry_events_journal_llm_retry_family() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::RetryScheduled {
                retry: 1,
                max_retries: 3,
                delay_ms: 1000,
                failure: crate::model::RetryFailure {
                    message: "boom".into(),
                    code: "transport".into(),
                    status: None,
                    provider_retry_after_ms: None,
                },
            },
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::RetryStarted { retry: 1 },
        });
        let _ = recorder.finish(TurnEndReason::Completed);
        let events = journal.events();
        let attempt_index = events
            .iter()
            .position(|(kind, _)| kind == "assistant/attempt")
            .expect("failed model request is journaled as an attempt");
        let retry_index = events
            .iter()
            .position(|(kind, _)| kind == "llm/retry")
            .expect("llm/retry journaled");
        assert!(
            attempt_index < retry_index,
            "attempt closes before retry metadata"
        );
        assert_eq!(events[attempt_index].1["stream"][0]["type"], "chunk");
        assert_eq!(
            events[attempt_index].1["stream"][0]["chunk"]["reason"]["failure"]["code"],
            "transport"
        );
        let retry = events
            .iter()
            .find(|(kind, _)| kind == "llm/retry")
            .expect("llm/retry journaled");
        assert_eq!(retry.1["provider"], json!("prov"));
        assert_eq!(retry.1["retry"], json!(1));
        assert_eq!(retry.1["delayMs"], json!(1000));
        assert_eq!(retry.1["failure"]["code"], json!("transport"));
        assert_eq!(retry.1["policyKey"], json!("clat-default"));
        let started = events
            .iter()
            .find(|(kind, _)| kind == "llm/retry-started")
            .expect("llm/retry-started journaled");
        assert_eq!(
            started.1["retryId"], retry.1["retryId"],
            "the scheduled and started facts describe one retry"
        );
    }

    #[test]
    fn tool_calls_pair_results_and_barrier_flushes_before_execution() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ToolRequested {
            call: crate::tool::ToolCall {
                id: "call-1".into(),
                name: "read_file".into(),
                arguments: json!({"path": "x"}),
            },
        });
        recorder.emit(RunEvent::ToolStarted {
            call_id: "call-1".into(),
            tool: "read_file".into(),
        });
        recorder.emit(RunEvent::ToolFinished {
            result: ToolResult {
                blocks: Vec::new(),
                image_parts: Vec::new(),
                call_id: "call-1".into(),
                tool_name: "read_file".into(),
                output: json!("body"),
                is_error: false,
            },
        });
        let _ = recorder.finish(TurnEndReason::Completed);

        let events = journal.events();
        let types: Vec<&str> = events.iter().map(|(kind, _)| kind.as_str()).collect();
        assert!(types.contains(&"tool/call"));
        assert!(types.contains(&"tool/result"));
        let result = events
            .iter()
            .find(|(kind, _)| kind == "tool/result")
            .unwrap();
        assert_eq!(result.1["message"]["toolCallId"], "call-1");
        assert_eq!(result.1["message"]["content"][0]["text"], "body");
    }

    #[test]
    fn approver_barrier_writes_asked_then_decided_with_call() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ToolRequested {
            call: crate::tool::ToolCall {
                id: "call-9".into(),
                name: "write_file".into(),
                arguments: json!({"path": "y"}),
            },
        });
        let approver = recorder.approver(Arc::new(
            |request: PermissionRequest, _cancel: &crate::model::CancelToken| {
                assert_eq!(request.call_id, "call-9");
                PermissionDecision::Allow
            },
        ));
        let decision = approver.decide(
            PermissionRequest {
                tool: "write_file".into(),
                effect: crate::tool::ToolEffect::Write,
                reason: "side effects".into(),
                arguments: json!({"path": "y"}),
                call_id: "call-9".into(),
            },
            &crate::model::CancelToken::new(),
        );
        assert!(matches!(decision, PermissionDecision::Allow));
        let events = journal.events();
        let types: Vec<&str> = events.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(
            types,
            vec!["approval/asked", "approval/decided", "tool/call"]
        );
        let decided = &events[1].1;
        assert_eq!(decided["outcome"], "allowed-once");
        let call = &events[2].1;
        assert_eq!(call["callId"], "call-9");
        assert_eq!(call["arguments"], "{\"path\":\"y\"}");
    }

    #[test]
    fn approver_deny_writes_decided_rejected_and_error_result_without_call() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ToolRequested {
            call: crate::tool::ToolCall {
                id: "call-d".into(),
                name: "write_file".into(),
                arguments: json!({"path": "z"}),
            },
        });
        let approver = recorder.approver(Arc::new(
            |_: PermissionRequest, _cancel: &crate::model::CancelToken| PermissionDecision::Deny {
                reason: "no".into(),
            },
        ));
        let decision = approver.decide(
            PermissionRequest {
                tool: "write_file".into(),
                effect: crate::tool::ToolEffect::Write,
                reason: "side effects".into(),
                arguments: json!({}),
                call_id: "call-d".into(),
            },
            &crate::model::CancelToken::new(),
        );
        assert!(matches!(decision, PermissionDecision::Deny { .. }));
        let events = journal.events();
        let types: Vec<&str> = events.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(
            types,
            vec!["approval/asked", "approval/decided", "tool/result"],
            "deny path journals no tool/call"
        );
        assert_eq!(events[1].1["outcome"], "rejected");
        assert_eq!(events[2].1["message"]["isError"], json!(true));
    }

    #[test]
    fn fail_closed_approver_maps_to_unavailable() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ToolRequested {
            call: crate::tool::ToolCall {
                id: "call-u".into(),
                name: "write_file".into(),
                arguments: json!({}),
            },
        });
        let approver = recorder.approver(Arc::new(
            |_: PermissionRequest, _cancel: &crate::model::CancelToken| {
                PermissionDecision::Unavailable {
                    reason: "non-interactive".into(),
                }
            },
        ));
        let decision = approver.decide(
            PermissionRequest {
                tool: "write_file".into(),
                effect: crate::tool::ToolEffect::Write,
                reason: "side effects".into(),
                arguments: json!({}),
                call_id: "call-u".into(),
            },
            &crate::model::CancelToken::new(),
        );
        assert!(matches!(decision, PermissionDecision::Unavailable { .. }));
        let events = journal.events();
        // 修复前：统一写 rejected（审计 P1-14 的失败序列）。
        assert_eq!(events[1].1["outcome"], "unavailable");
    }

    #[test]
    fn policy_denial_journals_only_an_error_result() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ToolRequested {
            call: crate::tool::ToolCall {
                id: "call-p".into(),
                name: "bash".into(),
                arguments: json!({"cmd": "rm -rf /"}),
            },
        });
        recorder.emit(RunEvent::PermissionDenied {
            tool: "bash".into(),
            reason: "destructive".into(),
        });
        let _ = recorder.finish(TurnEndReason::Completed);
        let events = journal.events();
        let types: Vec<&str> = events.iter().map(|(kind, _)| kind.as_str()).collect();
        // 修复前：这里写入 tool/call + tool/result（审计 P1-14：计划 deny
        // 路径不产生 tool/call）。
        assert_eq!(
            types,
            vec![
                "step/start",
                "system/message",
                "request/header",
                "tool/result",
                "step/end",
                "turn/end",
            ]
        );
        let result = events
            .iter()
            .find(|(kind, _)| kind == "tool/result")
            .unwrap();
        assert_eq!(result.1["message"]["isError"], json!(true));
    }

    /// B1：50%/90% 预警各恰好一次、`clat/budget` 信封 ignorable、跨步
    /// 累计不重复发。判别：删除 crossing_events 调用即无事件而红。
    #[test]
    fn budget_warnings_fire_once_per_threshold_and_are_ignorable() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.set_run_ledger(std::sync::Arc::new(crate::model::RunSpendLedger::new(
            Some(1000),
        )));
        let respond_with_usage = |input: u64, output: u64, recorder: &mut SessionRecorder| {
            recorder.emit(RunEvent::ModelRequested {
                turn: 1,
                provider: "p".into(),
                model: "m".into(),
            });
            recorder.emit(RunEvent::ModelStream {
                turn: 1,
                event: ModelEvent::Usage(crate::model::Usage {
                    input_tokens: input,
                    output_tokens: output,
                    ..crate::model::Usage::default()
                }),
            });
            recorder.emit(RunEvent::ModelResponded {
                turn: 1,
                outcome: crate::event::ModelOutcome {
                    has_text: true,
                    tool_calls: 0,
                },
                finish_reason: crate::model::FinishReason::Completed,
                provider_replay: None,
            });
        };
        // 步 1：600/1000 = 60% → 只发 50% 预警。
        respond_with_usage(500, 100, &mut recorder);
        // 步 2：再 400 → 100% → 只发 90% 预警。
        respond_with_usage(350, 50, &mut recorder);
        // 步 3：继续超额 → 无新事件（各阈值恰好一次）。
        respond_with_usage(200, 100, &mut recorder);
        let _ = recorder.finish(TurnEndReason::Completed);

        let budget_events: Vec<_> = journal
            .events()
            .iter()
            .filter(|(event_type, _)| event_type == "clat/budget")
            .cloned()
            .collect();
        assert_eq!(budget_events.len(), 2, "exactly one warn per threshold");
        assert_eq!(budget_events[0].1["level"], serde_json::json!(50));
        assert_eq!(budget_events[1].1["level"], serde_json::json!(90));
        for (_, data) in &budget_events {
            assert_eq!(data["kind"], serde_json::json!("warn"));
        }
        // ignorable 信封由 RecordingJournal 不记录——单独钉住构造形状。
        let probe = NewSessionEvent::new("clat/budget", serde_json::json!({})).log_only();
        assert_eq!(probe.ignorable, Some(true));
        assert_eq!(budget_events[1].1["usedTokens"], serde_json::json!(1000));
    }

    /// FIX-1/CA-01（2026-08-24 审计，pre-fix 红）：对端回 u64::MAX usage
    /// 必须单调落账（触顶）并保持硬停 armed。pre-fix：reconcile 经
    /// `as i64` 记成 -1、`used()` 裁回 0 → 预警不发、exceeds_cap 失效
    /// → 红。
    #[test]
    fn hostile_usage_keeps_the_hard_stop_armed() {
        let (mut recorder, journal, _seen) = recorder();
        let ledger = std::sync::Arc::new(crate::model::RunSpendLedger::new(Some(10_000_000)));
        recorder.set_run_ledger(std::sync::Arc::clone(&ledger));
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::Usage(crate::model::Usage {
                input_tokens: u64::MAX,
                output_tokens: 0,
                ..crate::model::Usage::default()
            }),
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        let _ = recorder.finish(TurnEndReason::Completed);

        assert!(
            ledger.exceeds_cap(),
            "a hostile usage report must trip the hard stop, used: {}",
            ledger.used()
        );
        let budget_events: Vec<_> = journal
            .events()
            .iter()
            .filter(|(event_type, _)| event_type == "clat/budget")
            .cloned()
            .collect();
        assert!(
            budget_events
                .iter()
                .any(|(_, data)| data["usedTokens"] == serde_json::json!(u64::MAX)),
            "the warnings must carry the saturated used value: {budget_events:?}"
        );
    }

    /// FIX-1/CA-01（pre-fix 红）：`cap * 9 / 10` 在用户自定义大 cap
    /// （可到 u64::MAX）下溢出 panic。修复后阈值判定无 panic 且语义
    /// 正确：小用量远低于 50% 不预警；巨量落账时 50%/90% 各恰好一次。
    #[test]
    fn budget_thresholds_handle_an_exhausting_cap() {
        let (mut recorder, journal, _seen) = recorder();
        let ledger = std::sync::Arc::new(crate::model::RunSpendLedger::new(Some(u64::MAX)));
        recorder.set_run_ledger(std::sync::Arc::clone(&ledger));
        let respond_with_usage = |input: u64, output: u64, recorder: &mut SessionRecorder| {
            recorder.emit(RunEvent::ModelRequested {
                turn: 1,
                provider: "p".into(),
                model: "m".into(),
            });
            recorder.emit(RunEvent::ModelStream {
                turn: 1,
                event: ModelEvent::Usage(crate::model::Usage {
                    input_tokens: input,
                    output_tokens: output,
                    ..crate::model::Usage::default()
                }),
            });
            recorder.emit(RunEvent::ModelResponded {
                turn: 1,
                outcome: crate::event::ModelOutcome {
                    has_text: true,
                    tool_calls: 0,
                },
                finish_reason: crate::model::FinishReason::Completed,
                provider_replay: None,
            });
        };
        // 小用量：任何非零已耗都远低于 u64::MAX 的 50% → 零预警。
        respond_with_usage(10, 5, &mut recorder);
        assert!(
            !journal
                .events()
                .iter()
                .any(|(event_type, _)| event_type == "clat/budget"),
            "small usage must not warn against an exhausting cap"
        );
        // 巨量：50%/90% 同一步各恰好一次，无 panic。
        respond_with_usage(u64::MAX, 0, &mut recorder);
        let _ = recorder.finish(TurnEndReason::Completed);
        let levels: Vec<_> = journal
            .events()
            .iter()
            .filter(|(event_type, _)| event_type == "clat/budget")
            .map(|(_, data)| data["level"].clone())
            .collect();
        assert_eq!(levels, vec![serde_json::json!(50), serde_json::json!(90)]);
    }

    /// FP-01：retry 的每次 attempt 都计入同一 run 预算——两次
    /// RetryScheduled 各兑现一次预留，最终成功 attempt 的实际 usage
    /// 替换（而非叠加）预留。总账 = 2×预留 + 实际。
    #[test]
    fn budget_counts_failed_retry_attempts_and_reconciles_the_last() {
        let (mut recorder, _journal, _seen) = recorder();
        let ledger = std::sync::Arc::new(crate::model::RunSpendLedger::new(None));
        recorder.set_run_ledger(std::sync::Arc::clone(&ledger));
        // run.rs 的请求前预留（FP-01）。
        ledger.reserve(100);

        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        for _ in 0..2 {
            recorder.emit(RunEvent::ModelStream {
                turn: 1,
                event: ModelEvent::RetryScheduled {
                    retry: 1,
                    max_retries: 3,
                    delay_ms: 1,
                    failure: crate::model::RetryFailure {
                        message: "transport glitch".into(),
                        code: "E".into(),
                        status: None,
                        provider_retry_after_ms: None,
                    },
                },
            });
        }
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::Usage(crate::model::Usage {
                input_tokens: 7,
                output_tokens: 3,
                ..crate::model::Usage::default()
            }),
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        assert_eq!(
            ledger.committed(),
            2 * 100 + 10,
            "two failed attempts keep their reservations; the final attempt is reconciled to actual"
        );
        assert_eq!(ledger.used(), ledger.committed(), "no pending remains");
    }

    /// FP-01（不双算钉子）：usage 到达时对账以实际值**替换**预留——
    /// 落账后的账本恰好等于实际 usage，不含预留残差（若实现错误地把
    /// 实际值叠加在预留上，本测试红）。
    #[test]
    fn budget_reconcile_replaces_the_reservation_no_double_count() {
        let (mut recorder, _journal, _seen) = recorder();
        let ledger = std::sync::Arc::new(crate::model::RunSpendLedger::new(None));
        recorder.set_run_ledger(std::sync::Arc::clone(&ledger));
        // run.rs 的请求前预留（保守值远大于实际 usage）。
        ledger.reserve(4100);

        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::Usage(crate::model::Usage {
                input_tokens: 5,
                output_tokens: 1,
                ..crate::model::Usage::default()
            }),
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        assert_eq!(
            ledger.committed(),
            6,
            "actual usage replaces the reservation"
        );
        assert_eq!(ledger.used(), 6, "no pending residue remains");
    }

    /// RA-01/CA-01 记账接线腿：adapter 对非法 usage 返回 None 后，
    /// recorder 必须兑现而不是释放请求前的保守预留。删除 commit_pending
    /// 或让 adapter 生成零 Usage，跨层组合都会使硬闸归零。
    #[test]
    fn missing_or_rejected_usage_commits_the_conservative_reservation() {
        let (mut recorder, _journal, _seen) = recorder();
        let ledger = std::sync::Arc::new(crate::model::RunSpendLedger::new(Some(100)));
        recorder.set_run_ledger(std::sync::Arc::clone(&ledger));
        ledger.reserve(100);

        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        // 没有 ModelEvent::Usage：这是 adapter 拒绝非法 usage 后的生产形状。
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: false,
                tool_calls: 1,
            },
            finish_reason: crate::model::FinishReason::ToolCalls,
            provider_replay: None,
        });

        assert_eq!(ledger.committed(), 100, "the reservation becomes spent");
        assert_eq!(ledger.used(), 100, "no pending residue remains");
        assert!(ledger.exceeds_cap(), "the next provider request is blocked");
    }

    /// B2（DSH 0.1.1-rc.1 对齐）：流中被取消的轮次把已产出的部分前缀
    /// 定稿为带 `interrupted: true` 的 assistant/message（未派发 tool
    /// calls 不出现）；正常完成路径永不携带。pre-fix 红：无该字段。
    #[test]
    fn cancelled_stream_prefix_finalizes_with_interrupted_flag() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::RunStarted {
            project: "/proj".into(),
            message: crate::message::MessageContent::text("hi"),
            client_message_id: None,
        });
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "partial answer".into(),
            },
        });
        // 无 ModelResponded：流中被取消。
        let _ = recorder.finish(TurnEndReason::Aborted {
            reason: crate::session::event::TurnEndCancelCause::User,
        });
        let events = journal.events();
        let partial = events
            .iter()
            .find(|(event_type, _)| event_type == "assistant/message")
            .expect("the partial prefix finalizes as an assistant/message");
        assert_eq!(
            partial.1.get("interrupted"),
            Some(&serde_json::json!(true)),
            "the cancelled prefix carries interrupted: true"
        );
        assert_eq!(
            partial.1["message"]["content"][0]["text"],
            serde_json::json!("partial answer")
        );
        let turn_end = events
            .iter()
            .find(|(event_type, _)| event_type == "turn/end")
            .expect("turn/end");
        assert_eq!(turn_end.1["reason"]["kind"], serde_json::json!("aborted"));
    }

    /// B2 反向腿：正常完成的 assistant/message 永不携带 interrupted。
    #[test]
    fn completed_messages_never_carry_the_interrupted_flag() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "done".into(),
            },
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        let _ = recorder.finish(TurnEndReason::Completed);
        let events = journal.events();
        let settled = events
            .iter()
            .find(|(event_type, _)| event_type == "assistant/message")
            .expect("settled message");
        assert!(
            settled.1.get("interrupted").is_none(),
            "completed messages never carry interrupted"
        );
    }

    /// F-1（审计）：插件采样（aux cell）与主循环 usage 落进**同一账本**
    /// ——预警含采样、硬停读同一实例，两仪表不再各说各话。判别：拆开
    /// 两个账本（回旧实现）即本测试的 used 断言红。
    #[test]
    fn sampling_usage_lands_in_the_same_ledger_as_the_hard_stop() {
        let (mut recorder, _journal, _seen) = recorder();
        let ledger = std::sync::Arc::new(crate::model::RunSpendLedger::new(Some(1000)));
        recorder.set_run_ledger(std::sync::Arc::clone(&ledger));
        // 桥侧采样烧掉 300（aux cell，INV-S6 落账点归并）。
        let aux = Arc::new(StdMutex::new(crate::model::Usage {
            input_tokens: 280,
            output_tokens: 20,
            ..crate::model::Usage::default()
        }));
        recorder.attach_aux_usage(Arc::clone(&aux));
        // 主循环本步 500 + 100。
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::Usage(crate::model::Usage {
                input_tokens: 500,
                output_tokens: 100,
                ..crate::model::Usage::default()
            }),
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        assert_eq!(
            ledger.used(),
            900,
            "stream (600) + sampling aux (300) land in the shared ledger"
        );
        assert!(!ledger.exceeds_cap());
        // 再落一步 200 → 1100 ≥ 1000：硬停判据与 90% 预警同一数字。
        recorder.emit(RunEvent::ModelRequested {
            turn: 2,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 2,
            event: ModelEvent::Usage(crate::model::Usage {
                input_tokens: 200,
                output_tokens: 0,
                ..crate::model::Usage::default()
            }),
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 2,
            outcome: crate::event::ModelOutcome {
                has_text: true,
                tool_calls: 0,
            },
            finish_reason: crate::model::FinishReason::Completed,
            provider_replay: None,
        });
        assert_eq!(ledger.used(), 1100);
        assert!(
            ledger.exceeds_cap(),
            "a sampling-heavy run crosses the same cap the hard stop reads"
        );
    }

    fn emit_tool_call_response(recorder: &mut SessionRecorder, call: &crate::tool::ToolCall) {
        recorder.emit(RunEvent::RunStarted {
            project: "/proj".into(),
            message: crate::message::MessageContent::text("run the tool"),
            client_message_id: None,
        });
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::ToolCallCompleted { call: call.clone() },
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: false,
                tool_calls: 1,
            },
            finish_reason: crate::model::FinishReason::ToolCalls,
            provider_replay: None,
        });
    }

    fn event_index(events: &[(String, Value)], kind: &str) -> usize {
        events
            .iter()
            .position(|(event_type, _)| event_type == kind)
            .unwrap_or_else(|| panic!("missing {kind}"))
    }

    /// A user abort after `tool/call` must pair the call before the step and
    /// turn close. Pre-fix the closer wrote `step/end` + `turn/end` with no
    /// `tool/result`, leaving a durable hole that later compaction cannot cross.
    #[test]
    fn cancelled_started_tool_writes_result_before_turn_closes() {
        let (mut recorder, journal, _seen) = recorder();
        let call = crate::tool::ToolCall {
            id: "call-started".into(),
            name: "exec_command".into(),
            arguments: json!({"cmd": "sleep 30"}),
        };
        emit_tool_call_response(&mut recorder, &call);
        recorder.emit(RunEvent::ToolRequested { call: call.clone() });
        recorder.emit(RunEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: call.name.clone(),
        });
        let _ = recorder.finish(TurnEndReason::Aborted {
            reason: crate::session::event::TurnEndCancelCause::User,
        });

        let events = journal.events();
        let results: Vec<_> = events
            .iter()
            .filter(|(kind, _)| kind == "tool/result")
            .collect();
        assert_eq!(results.len(), 1, "the started call is paired exactly once");
        assert_eq!(results[0].1["message"]["toolCallId"], "call-started");
        assert_eq!(results[0].1["message"]["isError"], json!(true));
        assert_eq!(
            results[0].1["error"]["code"],
            json!(crate::session::recovery::TOOL_OUTCOME_UNKNOWN)
        );
        let result_at = event_index(&events, "tool/result");
        let step_end_at = event_index(&events, "step/end");
        let turn_end_at = event_index(&events, "turn/end");
        assert!(
            event_index(&events, "tool/call") < result_at
                && result_at < step_end_at
                && step_end_at < turn_end_at,
            "the synthetic result is durable before the step and turn close"
        );
    }

    /// A recorded assistant tool call that never started still needs a durable
    /// result before close-out. The surface unpacks the call from the assistant
    /// message even when `tool/call` was never written.
    #[test]
    fn cancelled_unstarted_tool_call_is_paired_before_turn_closes() {
        let (mut recorder, journal, _seen) = recorder();
        let call = crate::tool::ToolCall {
            id: "call-pending".into(),
            name: "read_file".into(),
            arguments: json!({"path": "x"}),
        };
        emit_tool_call_response(&mut recorder, &call);
        let _ = recorder.finish(TurnEndReason::Aborted {
            reason: crate::session::event::TurnEndCancelCause::User,
        });

        let events = journal.events();
        assert!(
            events.iter().all(|(kind, _)| kind != "tool/call"),
            "the call never started"
        );
        let result = events
            .iter()
            .find(|(kind, _)| kind == "tool/result")
            .expect("unstarted call still receives a durable result");
        assert_eq!(result.1["message"]["toolCallId"], "call-pending");
        assert_eq!(
            result.1["error"]["code"],
            json!(crate::session::recovery::TOOL_NOT_STARTED)
        );
        assert!(
            event_index(&events, "tool/result") < event_index(&events, "step/end"),
            "the synthetic result lands before step/end"
        );
    }

    /// Task workers close the step through `prepare_terminal` before the turn
    /// terminal is committed. The same pairing invariant applies there.
    #[test]
    fn prepare_terminal_pairs_an_unfinished_tool_call() {
        let (mut recorder, journal, _seen) = recorder();
        let call = crate::tool::ToolCall {
            id: "call-task".into(),
            name: "exec_command".into(),
            arguments: json!({"cmd": "sleep 30"}),
        };
        emit_tool_call_response(&mut recorder, &call);
        recorder.emit(RunEvent::ToolRequested { call: call.clone() });
        recorder.emit(RunEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: call.name.clone(),
        });
        recorder.prepare_terminal(true);

        let events = journal.events();
        assert_eq!(
            events
                .iter()
                .filter(|(kind, _)| kind == "tool/result")
                .count(),
            1
        );
        assert!(event_index(&events, "tool/result") < event_index(&events, "step/end"));
        assert!(events.iter().all(|(kind, _)| kind != "turn/end"));
    }

    /// A finished tool already wrote its result. Close-out must not invent a
    /// second result for the same call.
    #[test]
    fn finished_tool_is_not_paired_again_on_close() {
        let (mut recorder, journal, _seen) = recorder();
        let call = crate::tool::ToolCall {
            id: "call-done".into(),
            name: "read_file".into(),
            arguments: json!({"path": "x"}),
        };
        emit_tool_call_response(&mut recorder, &call);
        recorder.emit(RunEvent::ToolRequested { call: call.clone() });
        recorder.emit(RunEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: call.name.clone(),
        });
        recorder.emit(RunEvent::ToolFinished {
            result: ToolResult {
                blocks: Vec::new(),
                image_parts: Vec::new(),
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                output: json!("body"),
                is_error: false,
            },
        });
        let _ = recorder.finish(TurnEndReason::Completed);

        let results: Vec<_> = journal
            .events()
            .into_iter()
            .filter(|(kind, _)| kind == "tool/result")
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1["message"]["content"][0]["text"], "body");
        assert!(results[0].1.get("error").is_none());
    }

    struct FixedApprover(PermissionDecision);
    impl PermissionApprover for FixedApprover {
        fn decide(
            &self,
            _request: PermissionRequest,
            _cancel: &crate::model::CancelToken,
        ) -> PermissionDecision {
            self.0.clone()
        }
    }

    /// 判别 P0-3：同一 run 跨步复用同一 call_id（如兼容端缺 id 生成的 "call-1"）时，
    /// Step 2 必须正常写入 tool/call 屏障，并在中断时补写合成 tool/result。
    #[test]
    fn step_reset_allows_reused_call_id_to_journal_and_pair_in_later_step() {
        let (mut recorder, journal, _seen) = recorder();
        let call = crate::tool::ToolCall {
            id: "call-1".into(),
            name: "exec_command".into(),
            arguments: json!({"cmd": "echo 1"}),
        };
        // Step 1：正常完成 call-1。
        emit_tool_call_response(&mut recorder, &call);
        recorder.emit(RunEvent::ToolRequested { call: call.clone() });
        recorder.emit(RunEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: call.name.clone(),
        });
        recorder.emit(RunEvent::ToolFinished {
            result: ToolResult {
                blocks: Vec::new(),
                image_parts: Vec::new(),
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                output: json!("ok"),
                is_error: false,
            },
        });
        // Step 2：再次发出同 ID "call-1"，启动后用户中止。
        recorder.emit(RunEvent::ModelRequested {
            turn: 2,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 2,
            event: ModelEvent::ToolCallCompleted { call: call.clone() },
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 2,
            outcome: crate::event::ModelOutcome {
                has_text: false,
                tool_calls: 1,
            },
            finish_reason: crate::model::FinishReason::ToolCalls,
            provider_replay: None,
        });
        recorder.emit(RunEvent::ToolRequested { call: call.clone() });
        recorder.emit(RunEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: call.name.clone(),
        });
        let _ = recorder.finish(TurnEndReason::Aborted {
            reason: crate::session::event::TurnEndCancelCause::User,
        });

        let events = journal.events();
        let tool_calls: Vec<_> = events
            .iter()
            .filter(|(kind, _)| kind == "tool/call")
            .collect();
        let tool_results: Vec<_> = events
            .iter()
            .filter(|(kind, _)| kind == "tool/result")
            .collect();
        assert_eq!(
            tool_calls.len(),
            2,
            "Step 2 复用同 ID 必须照常落盘 tool/call"
        );
        assert_eq!(
            tool_results.len(),
            2,
            "Step 2 复用同 ID 中断时必须补写合成 tool/result"
        );
        assert_eq!(
            tool_results[1].1["error"]["code"],
            json!(crate::session::recovery::TOOL_OUTCOME_UNKNOWN)
        );
    }

    /// 判别 P0-4（路径 1 & 2）：同一步包含两个同名工具调用时，无论审批拒绝还是策略拒绝，
    /// PermissionDenied 都必须精确归属当前调用，绝不误伤另一个调用或双写 tool/result。
    #[test]
    fn same_tool_parallel_denials_never_misattribute_or_duplicate_results() {
        for approval_denied in [true, false] {
            let (mut recorder, journal, _seen) = recorder();
            let approver = recorder.approver(Arc::new(FixedApprover(PermissionDecision::Deny {
                reason: "rejected".into(),
            })));
            let c1 = crate::tool::ToolCall {
                id: "call-1".into(),
                name: "write_file".into(),
                arguments: json!({"path": "a"}),
            };
            let c2 = crate::tool::ToolCall {
                id: "call-2".into(),
                name: "write_file".into(),
                arguments: json!({"path": "b"}),
            };
            recorder.emit(RunEvent::ModelRequested {
                turn: 1,
                provider: "p".into(),
                model: "m".into(),
            });
            // 流式阶段两个同名调用均先发 ToolCallStarted。
            for call in [&c1, &c2] {
                recorder.emit(RunEvent::ModelStream {
                    turn: 1,
                    event: ModelEvent::ToolCallStarted {
                        call_id: call.id.clone(),
                        name: Some(call.name.clone()),
                    },
                });
                recorder.emit(RunEvent::ModelStream {
                    turn: 1,
                    event: ModelEvent::ToolCallCompleted { call: call.clone() },
                });
            }
            recorder.emit(RunEvent::ModelResponded {
                turn: 1,
                outcome: crate::event::ModelOutcome {
                    has_text: false,
                    tool_calls: 2,
                },
                finish_reason: crate::model::FinishReason::ToolCalls,
                provider_replay: None,
            });

            // 先执行 call-1 并被拒绝。
            recorder.emit(RunEvent::ToolRequested { call: c1.clone() });
            if approval_denied {
                let _ = approver.decide(
                    PermissionRequest {
                        tool: c1.name.clone(),
                        effect: crate::ToolEffect::Write,
                        reason: "confirm".into(),
                        arguments: c1.arguments.clone(),
                        call_id: c1.id.clone(),
                    },
                    &crate::CancelToken::new(),
                );
            }
            recorder.emit(RunEvent::PermissionDenied {
                tool: c1.name.clone(),
                reason: "denied".into(),
            });

            // 接着执行 call-2 并正常完成。
            recorder.emit(RunEvent::ToolRequested { call: c2.clone() });
            recorder.emit(RunEvent::ToolStarted {
                call_id: c2.id.clone(),
                tool: c2.name.clone(),
            });
            recorder.emit(RunEvent::ToolFinished {
                result: ToolResult {
                    blocks: Vec::new(),
                    image_parts: Vec::new(),
                    call_id: c2.id.clone(),
                    tool_name: c2.name.clone(),
                    output: json!("written"),
                    is_error: false,
                },
            });
            let _ = recorder.finish(TurnEndReason::Completed);

            let results: Vec<_> = journal
                .events()
                .into_iter()
                .filter(|(kind, _)| kind == "tool/result")
                .collect();
            assert_eq!(results.len(), 2, "approval_denied={approval_denied}");
            assert_eq!(results[0].1["message"]["toolCallId"], "call-1");
            assert_eq!(results[0].1["message"]["isError"], json!(true));
            assert_eq!(results[1].1["message"]["toolCallId"], "call-2");
            assert_eq!(results[1].1["message"]["isError"], json!(false));
        }
    }

    /// 判别 P0-4（路径 3 & 4）：流式首块空 call_id 与重试 attempt 残留不得泄漏进拒绝落盘，
    /// 否则将写出 toolCallId == "" 或孤儿 tool/result 导致 V4 准入永久拒载。
    #[test]
    fn streaming_empty_call_id_and_retry_attempt_never_leak_into_denial() {
        let (mut recorder, journal, _seen) = recorder();
        let approver = recorder.approver(Arc::new(FixedApprover(PermissionDecision::Deny {
            reason: "rejected".into(),
        })));
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        // Attempt 1：空 call_id 与旧 call_id 随后触发重试。
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::ToolCallStarted {
                call_id: String::new(),
                name: Some("write_file".into()),
            },
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::ToolCallStarted {
                call_id: "c-old".into(),
                name: Some("write_file".into()),
            },
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::RetryScheduled {
                retry: 1,
                max_retries: 2,
                delay_ms: 10,
                failure: crate::model::RetryFailure {
                    message: "reset".into(),
                    code: "TRANSPORT".into(),
                    status: None,
                    provider_retry_after_ms: None,
                },
            },
        });
        // Attempt 2：空 id 流式起头，完成时合成 call-1 并审批被拒。
        let call = crate::tool::ToolCall {
            id: "call-1".into(),
            name: "write_file".into(),
            arguments: json!({"path": "x"}),
        };
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::ToolCallStarted {
                call_id: String::new(),
                name: Some("write_file".into()),
            },
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::ToolCallCompleted { call: call.clone() },
        });
        recorder.emit(RunEvent::ModelResponded {
            turn: 1,
            outcome: crate::event::ModelOutcome {
                has_text: false,
                tool_calls: 1,
            },
            finish_reason: crate::model::FinishReason::ToolCalls,
            provider_replay: None,
        });
        recorder.emit(RunEvent::ToolRequested { call: call.clone() });
        let _ = approver.decide(
            PermissionRequest {
                tool: call.name.clone(),
                effect: crate::ToolEffect::Write,
                reason: "confirm".into(),
                arguments: call.arguments.clone(),
                call_id: call.id.clone(),
            },
            &crate::CancelToken::new(),
        );
        recorder.emit(RunEvent::PermissionDenied {
            tool: call.name.clone(),
            reason: "rejected".into(),
        });
        let _ = recorder.finish(TurnEndReason::Completed);

        let results: Vec<_> = journal
            .events()
            .into_iter()
            .filter(|(kind, _)| kind == "tool/result")
            .collect();
        assert_eq!(results.len(), 1, "只应落盘 call-1 的唯一拒绝结果");
        assert_eq!(results[0].1["message"]["toolCallId"], "call-1");
    }

    /// 判别 P1-6（路径 1）：审批通过落盘 tool/call 后若被外层策略变更/取消覆写为拒绝，
    /// 必须落盘真实的 permission denied 结果，而不是在步末误补 TOOL_OUTCOME_UNKNOWN。
    #[test]
    fn post_approval_override_denial_journals_permission_denied_instead_of_outcome_unknown() {
        let (mut recorder, journal, _seen) = recorder();
        let approver = recorder.approver(Arc::new(FixedApprover(PermissionDecision::Allow)));
        let call = crate::tool::ToolCall {
            id: "call-override".into(),
            name: "write_file".into(),
            arguments: json!({"path": "x"}),
        };
        emit_tool_call_response(&mut recorder, &call);
        recorder.emit(RunEvent::ToolRequested { call: call.clone() });
        let decision = approver.decide(
            PermissionRequest {
                tool: call.name.clone(),
                effect: crate::ToolEffect::Write,
                reason: "confirm".into(),
                arguments: call.arguments.clone(),
                call_id: call.id.clone(),
            },
            &crate::CancelToken::new(),
        );
        assert_eq!(decision, PermissionDecision::Allow);
        // 模拟 InteractivePermissionPolicy 二次检查权限档位变化覆写为 Deny。
        recorder.emit(RunEvent::PermissionDenied {
            tool: call.name.clone(),
            reason: "permission profile changed during authorization".into(),
        });
        let _ = recorder.finish(TurnEndReason::Completed);

        let results: Vec<_> = journal
            .events()
            .into_iter()
            .filter(|(kind, _)| kind == "tool/result")
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1["message"]["toolCallId"], "call-override");
        assert!(
            results[0].1["message"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("permission denied"),
            "应记录真实拒绝语义而非 TOOL_OUTCOME_UNKNOWN: {:?}",
            results[0].1
        );
        assert!(results[0].1.get("error").is_none());
    }

    /// 判别 M-1（孤儿写入防御）：若步末未写出 assistant/message（如无流式块直接中断），
    /// 不得凭空写出孤儿 tool/result。
    #[test]
    fn unemitted_assistant_message_never_writes_orphan_tool_result() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::ToolCallCompleted {
                call: crate::tool::ToolCall {
                    id: "call-orphan".into(),
                    name: "read_file".into(),
                    arguments: json!({}),
                },
            },
        });
        let _ = recorder.finish(TurnEndReason::Aborted {
            reason: crate::session::event::TurnEndCancelCause::User,
        });
        let events = journal.events();
        assert!(events.iter().all(|(kind, _)| kind != "assistant/message"));
        assert!(
            events.iter().all(|(kind, _)| kind != "tool/result"),
            "无前置 assistant/message 时不得写出孤儿 tool/result"
        );
    }

    /// 判别 INV-DSF3 + PR-05：安全拒答必须保留已计费 usage 与 provider requestId
    /// 写入 `assistant/attempt`，绝不写入 `assistant/message`（含 ModelResponded 防御腿）。
    #[test]
    fn content_refused_records_usage_and_request_id_in_attempt_without_assistant_message() {
        let (mut recorder, journal, _seen) = recorder();
        recorder.emit(RunEvent::ModelRequested {
            turn: 1,
            provider: "deepseek-messages".into(),
            model: "deepseek-flash".into(),
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "refused partial".into(),
            },
        });
        recorder.emit(RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::Usage(crate::model::Usage {
                input_tokens: 120,
                output_tokens: 15,
                cached_input_tokens: Some(80),
                reasoning_tokens: None,
            }),
        });
        let _ = recorder.finish(TurnEndReason::Error {
            error: json!({
                "message": "model refused to answer",
                "hint": "content_refused",
                "requestId": "req-refuse-99",
            }),
        });
        let events = journal.events();
        assert!(
            events.iter().all(|(kind, _)| kind != "assistant/message"),
            "refusal must never produce durable assistant/message"
        );
        let (_, attempt) = events
            .iter()
            .find(|(kind, _)| kind == "assistant/attempt")
            .expect("refusal must record assistant/attempt");
        let stream_text = serde_json::to_string(&attempt["stream"]).unwrap();
        assert!(
            stream_text.contains("\"inputTokens\":120")
                && stream_text.contains("\"outputTokens\":15"),
            "refusal attempt must preserve billed usage: {stream_text}"
        );
        assert!(
            stream_text.contains("req-refuse-99"),
            "refusal attempt must preserve provider requestId: {stream_text}"
        );
        assert!(
            stream_text.contains("content_refused"),
            "refusal attempt must record content_refused code: {stream_text}"
        );
    }
}
