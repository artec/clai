//! serve 协议纯层（INV-S5）：RpcResult 编解码、SSE 帧编解码、方法
//! 分派——不碰 `TcpListener`，测试直接喂字节/值断言字节/值，不开端口。
//!
//! 错误模型（§3）：方法不抛业务错，应答恒为 RpcResult；错误码 v1
//! 全集见 [`ErrorCode`]——**新增错误码 = amend**，客户端对未知码按
//! `internal` 处理（[`ErrorCode::parse`]）。方法词汇政策（§4）：
//! 新增方法 = amend；未知方法 → `bad-request`（无 not-implemented
//! 回退，map 只收已实现方法）。

mod feishu;
mod sessions;
mod subagents;
mod telegram;
mod wechat;

pub(super) mod message_input;
use super::approver;
use super::state::ServeShared;
use crate::application::{ApplicationRunDone, ApplicationRunFailure};
use crate::event::EventSink;
use crate::{ApplicationError, ApplicationRunRequest, RunEvent, SessionId, SteerOutcome};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;

/// `workbench.info.methods` 与实际 dispatch 的同仓能力目录。新增方法
/// 时必须同时进本表；测试钉住全集，避免 PWA 显示不存在的控制面。
pub(crate) const RPC_METHODS: &[&str] = &[
    "editor.open",
    "editor.previewImage",
    "editor.inspect",
    "editor.save",
    "editor.create",
    "editor.rename",
    "editor.delete",
    "editor.restore",
    "editor.drafts",
    "editor.drafts.recover",
    "editor.draft.save",
    "editor.draft.delete",
    "git.repositories",
    "git.worktree.list",
    "git.worktree.preview",
    "git.worktree.apply",
    "git.worktree.operation",
    "git.commit.files",
    "git.snapshot",
    "git.backups",
    "git.diff",
    "git.branches",
    "git.history",
    "git.commit.detail",
    "git.settings",
    "git.settings.set",
    "git.operation",
    "git.cancel",
    "git.start",
    "terminal.directory",
    "task.directory",
    "terminal.remove",
    "terminal.removeEnded",
    "terminal.list",
    "terminal.shells",
    "terminal.create",
    "terminal.rename",
    "terminal.claim",
    "terminal.input",
    "terminal.resize",
    "terminal.close",
    "acp.agents.list",
    "acp.agents.presets",
    "acp.agents.addPreset",
    "acp.agents.addPresets",
    "acp.agents.save",
    "acp.agents.trust",
    "acp.agents.remove",
    "acp.sessions.list",
    "acp.sessions.remote",
    "acp.sessions.status",
    "acp.sessions.start",
    "acp.sessions.action",
    "acp.sessions.cancel",
    "acp.delegations.list",
    "acp.delegations.status",
    "acp.delegations.start",
    "acp.delegations.cancel",
    "mcp.manage.list",
    "mcp.manage.get",
    "mcp.manage.save",
    "mcp.manage.remove",
    "mcp.manage.test",
    "plugin.list",
    "plugin.builtin.get",
    "plugin.builtin.preview",
    "plugin.builtin.set",
    "plugin.market",
    "plugin.prepare",
    "plugin.commit",
    "plugin.cancel",
    "plugin.remove",
    "host.describe",
    "host.runtime_status",
    "host.account_allowances",
    "host.stop",
    "host.restart_idle",
    "host.takeover",
    "workspace.list",
    "workspace.directory",
    "workspace.update",
    "workspace.reorder",
    "workspace.open",
    "workbench.info",
    "jobs.list",
    "schedule.publication_target",
    "schedule.publish",
    "schedule.unpublish",
    "schedule.run_now",
    "schedule.list",
    "schedule.deliveries",
    "schedule.create",
    "schedule.update",
    "schedule.review",
    "schedule.confirm",
    "schedule.pause",
    "schedule.resume",
    "schedule.delete",
    "schedule.reload",
    "jobs.output",
    "jobs.kill",
    "jobs.retry",
    "library.list",
    "library.bookmark.add",
    "library.bookmark.remove",
    "library.reference.add",
    "history.attachment",
    "operations.list",
    "operations.detail",
    "history.conversation",
    "history.share.preview",
    "history.search",
    "history.events",
    "history.event.read",
    "history.trajectory",
    "history.trajectory.detail",
    "history.archive.list",
    "history.archive.trajectory",
    "history.archive.trajectory.detail",
    "web.settings.get",
    "web.settings.set",
    "interaction.catalog",
    "prompt.settings.get",
    "prompt.settings.save",
    "skill.manage.list",
    "skill.manage.get",
    "skill.manage.save",
    "skill.manage.remove",
    "workspace.changes",
    "workspace.diff",
    "turn.changes",
    "turn.restore",
    "files.list",
    "files.search",
    "files.resolve",
    "files.preview",
    "files.reference",
    "workflow.details",
    "subagent.list",
    "subagent.cancel",
    "workflow.action",
    "tasks.list",
    "tasks.logs",
    "session.list",
    "session.info",
    "session.new",
    "session.switch",
    "session.fork_worktree",
    "session.history",
    "session.rename",
    "session.organize",
    "session.delete",
    "session.compact",
    "session.rewind.check",
    "session.rewind.send",
    "quota.console.login",
    "quota.console.state",
    "quota.console.cancel",
    "quota.authorizations.get",
    "quota.authorizations.remove",
    "quota.tencent.key",
    "quota.volcengine.key",
    "model.overrides.set",
    "model.settings.get",
    "model.setup.get",
    "model.setup.apply",
    "model.setup.verify",
    "model.setup.status",
    "model.setup.cancel",
    "model.handoff.get",
    "model.handoff.set",
    "model.activation.get",
    "model.activation.set",
    "model.utility.get",
    "model.utility.set",
    "model.profile.get",
    "model.profile.save",
    "model.profile.activate",
    "model.profile.delete",
    "model.credential.reveal",
    "model.credential.clear",
    "model.preset.select",
    "model.preset.entry",
    "model.preset.tier",
    "model.preset.hy_tier",
    "model.thinking.cycle",
    "permission.set",
    "wechat.binding.status",
    "wechat.binding.start",
    "wechat.binding.poll",
    "wechat.binding.unbind",
    "wechat.pairing.create",
    "wechat.users.list",
    "wechat.user.revoke",
    "wechat.user.allow",
    "wechat.user.remove",
    "feishu.binding.status",
    "feishu.binding.save",
    "feishu.binding.unbind",
    "feishu.connection.set",
    "feishu.pairing.create",
    "feishu.users.list",
    "feishu.user.revoke",
    "telegram.binding.status",
    "telegram.binding.save",
    "telegram.binding.unbind",
    "telegram.connection.set",
    "telegram.pairing.create",
    "telegram.users.list",
    "telegram.user.revoke",
    "atlink.binding.status",
    "atlink.binding.start",
    "atlink.binding.poll",
    "atlink.binding.confirm",
    "atlink.binding.cancel",
    "atlink.binding.unbind",
    "atlink.connection.set",
    "atlink.policy.set",
    "draft.open",
    "prompt.suggest",
    "prompt.followups",
    "conversation.stats",
    "command.run",
    "prompt.send",
    "steer.send",
    "input.submit",
    "input.pending",
    "input.update",
    "input.recall",
    "input.delete",
    "input.interject",
    "input.interrupt",
    "input.image",
    "run.cancel",
    "approval.respond",
    "question.respond",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ErrorCode {
    BadRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Busy,
    NotPending,
    PromptInvalid,
    PromptConflict,
    PromptLimit,
    Internal,
}

impl ErrorCode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad-request",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not-found",
            Self::Busy => "busy",
            Self::NotPending => "not-pending",
            Self::PromptInvalid => "prompt_settings_invalid",
            Self::PromptConflict => "prompt_settings_conflict",
            Self::PromptLimit => "prompt_settings_limit",
            Self::Internal => "internal",
        }
    }

    /// 未知码按 `internal`（amend 政策的读侧义务）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn parse(code: &str) -> Self {
        match code {
            "bad-request" => Self::BadRequest,
            "unauthorized" => Self::Unauthorized,
            "forbidden" => Self::Forbidden,
            "not-found" => Self::NotFound,
            "busy" => Self::Busy,
            "not-pending" => Self::NotPending,
            "prompt_settings_invalid" => Self::PromptInvalid,
            "prompt_settings_conflict" => Self::PromptConflict,
            "prompt_settings_limit" => Self::PromptLimit,
            _ => Self::Internal,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RpcError {
    pub code: ErrorCode,
    pub message: String,
    pub receipt: Option<Box<crate::message::AdmissionReceipt>>,
    pub presentation: Option<Box<crate::i18n::UiMessage>>,
}

impl From<ApplicationError> for RpcError {
    fn from(error: ApplicationError) -> Self {
        app_error(error)
    }
}

impl RpcError {
    pub(crate) fn with_presentation(mut self, message: crate::i18n::UiMessage) -> Self {
        self.presentation = Some(Box::new(message));
        self
    }

    pub(crate) fn bad_request(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::BadRequest,
            message: message.into(),
            presentation: None,
            receipt: None,
        }
    }
    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::NotFound,
            message: message.into(),
            presentation: None,
            receipt: None,
        }
    }
    pub(crate) fn busy(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Busy,
            message: message.into(),
            presentation: None,
            receipt: None,
        }
    }
    pub(crate) fn not_pending(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::NotPending,
            message: message.into(),
            presentation: None,
            receipt: None,
        }
    }
    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Internal,
            message: message.into(),
            presentation: None,
            receipt: None,
        }
    }

    pub(crate) fn with_receipt(
        mut self,
        receipt: Option<Box<crate::message::AdmissionReceipt>>,
    ) -> Self {
        self.receipt = receipt;
        self
    }
}

/// 应答编码（象限②）。
pub(crate) fn rpc_result_json(result: &Result<Value, RpcError>) -> String {
    match result {
        Ok(value) => json!({ "ok": true, "value": value }).to_string(),
        Err(error) => {
            let mut body = json!({
                "ok": false,
                "error": { "code": error.code.as_str(), "message": error.message },
            });
            if let Some(presentation) = &error.presentation {
                body["error"]["presentation"] = json!(presentation);
            }
            if let Some(receipt) = &error.receipt {
                body["error"]["receipt"] = crate::wire::admission_receipt_to_json(receipt);
            }
            body.to_string()
        }
    }
}

/// 应答解码（测试/未来客户端读侧）：保留值或错误；未知码折叠为
/// `internal` 但原始 message 保留。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct ParsedRpcResult {
    pub ok: bool,
    pub value: Option<Value>,
    ///（分类码，原始码字符串， message）。PWA2-04：未知码折叠为
    /// `internal` 分类但**保留原值**——未来客户端可按原码细分
    /// 重试/取消语义，不丢信息。
    pub error: Option<(ErrorCode, String, String)>,
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn parse_rpc_result(body: &str) -> Result<ParsedRpcResult, String> {
    let parsed: Value =
        serde_json::from_str(body).map_err(|error| format!("not valid JSON: {error}"))?;
    let object = parsed.as_object().ok_or("result is not an object")?;
    let ok = object
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or("missing `ok`")?;
    if ok {
        Ok(ParsedRpcResult {
            ok,
            value: object.get("value").cloned(),
            error: None,
        })
    } else {
        let error = object
            .get("error")
            .and_then(Value::as_object)
            .ok_or("missing `error` object")?;
        let code = error
            .get("code")
            .and_then(Value::as_str)
            .ok_or("missing `error.code`")?;
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Ok(ParsedRpcResult {
            ok,
            value: None,
            error: Some((ErrorCode::parse(code), code.to_owned(), message)),
        })
    }
}

// —— SSE 帧编解码（§5.1）———————————————————————————————————————————

/// 三行式帧 + 空行：`event:` / `id:` / `data:`。
pub(crate) use crate::wire::host::encode_sse_frame;

/// 心跳 comment（SSE 规范：`:` 开头的行被客户端忽略）。
pub(crate) fn encode_heartbeat() -> &'static str {
    ": keep-alive\n\n"
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct ParsedSseFrame {
    pub event: Option<String>,
    pub id: Option<u64>,
    /// 多行 `data:` 以 `\n` 拼接（SSE 规范）。
    pub data: String,
}

/// 解析一段 SSE 字节流（测试读侧）：comment 行忽略、空行成帧、
/// 无 data 的帧丢弃（规范行为）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn parse_sse_frames(input: &str) -> Vec<ParsedSseFrame> {
    let mut frames = Vec::new();
    let mut event: Option<String> = None;
    let mut id: Option<u64> = None;
    let mut data_lines: Vec<String> = Vec::new();
    for line in input.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            if !data_lines.is_empty() {
                frames.push(ParsedSseFrame {
                    event: event.take(),
                    id: id.take(),
                    data: data_lines.join("\n"),
                });
                data_lines.clear();
            } else {
                event = None;
                id = None;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix(':') {
            let _ = rest; // comment（心跳）——忽略
        } else if let Some(rest) = line.strip_prefix("event:") {
            event = Some(rest.trim_start().to_owned());
        } else if let Some(rest) = line.strip_prefix("id:") {
            id = rest.trim().parse().ok();
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
        }
    }
    frames
}

// —— 方法分派（象限①，§4）———————————————————————————————————————————

/// POST 体（已 JSON 化）→ 方法应答。`params` 必须是对象（空体由
/// HTTP 层归一为 `{}`）；未知字段一律容忍（amend 政策），除
/// `approval.respond.escalate_to`（显式保留字段，见 approver 模块）。
pub(crate) fn dispatch(
    method: &str,
    params: &Value,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    if super::workspaces::HOST_METHODS.contains(&method) {
        let host = shared
            .host
            .lock()
            .expect("host link")
            .upgrade()
            .ok_or_else(|| RpcError::not_found("host unavailable"))?;
        return host.dispatch(method, params);
    }
    if method.starts_with("editor.")
        || method.starts_with("git.")
        || method.starts_with("terminal.")
    {
        return super::development::dispatch(method, params, shared);
    }
    if method == "question.respond" {
        return super::questions::respond(shared, params);
    }
    if method == "acp.sessions.remote" {
        return super::acp::remote(shared, params);
    }
    if matches!(method, "conversation.stats" | "prompt.followups") {
        return super::conversation::dispatch(method, params, shared);
    }
    if method.starts_with("model.") && method != "model.overrides.set" {
        return super::models::dispatch(method, params, shared);
    }
    if method.starts_with("quota.") {
        return super::quota::dispatch(method, params, shared);
    }
    // iLink binding/outbound serialization is root-scoped, not project-scoped.
    // Every project window consumes the original host-owned control lane.
    if method.starts_with("wechat.")
        && let Some(host) = shared.host.lock().expect("host link").upgrade()
    {
        return dispatch_project(method, params, &host.route("default")?);
    }
    dispatch_guarded_project(method, params, shared)
}

fn dispatch_guarded_project(
    method: &str,
    params: &Value,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let mutating = project_mutation(method);
    let _mutation = mutating.then(|| shared.rpc_mutations.lock().expect("project RPC mutation"));
    if mutating && shared.is_shutting_down() {
        return Err(RpcError::busy(
            "host is shutting down; refresh after the replacement host is online",
        ));
    }
    if mutating
        && let Some(expected) = params.get("expected_selection_generation")
        && expected.as_u64() != Some(shared.selection_generation())
    {
        return replay_after_selection_change(method, params, shared);
    }
    if method.starts_with("acp.") {
        return super::acp::dispatch(shared, method, params);
    }
    if method == "workflow.action" {
        return super::workflow::action(shared, params);
    }
    if method.starts_with("input.") {
        return super::inputs::dispatch(
            method,
            params
                .as_object()
                .ok_or_else(|| RpcError::bad_request("params must be an object"))?,
            shared,
        );
    }
    dispatch_project(method, params, shared)
}

fn replay_after_selection_change(
    method: &str,
    params: &Value,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    if let Some(receipt) = super::acp::replay_start(shared, method, params) {
        return receipt;
    }
    // Only replay an already-produced receipt across a selection change.
    // This cannot pop input from the newly selected session.
    if matches!(method, "prompt.send" | "steer.send")
        && let Some(params) = params.as_object()
        && let Ok(message_input::Submission { message, .. }) =
            message_input::parse(params, method == "steer.send")
        && let Some(receipt) = committed_retry_check(shared, &message)
    {
        return receipt.map(|value| {
            if method == "steer.send" {
                json!({"outcome":"queued", "receipt":value["receipt"]})
            } else {
                value
            }
        });
    }
    if method.starts_with("input.")
        && let Some(receipt) = super::inputs::replay(method, params, shared)
    {
        return receipt;
    }
    Err(RpcError::busy(
        "session selection changed; refresh before submitting",
    ))
}

fn dispatch_project_subsystems(
    method: &str,
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Option<Result<Value, RpcError>> {
    sessions::dispatch(method, params, shared)
        .or_else(|| subagents::dispatch(method, params, shared))
        .or_else(|| wechat::dispatch(method, params, shared))
        .or_else(|| feishu::dispatch(method, params, shared))
        .or_else(|| telegram::dispatch(method, params, shared))
        .or_else(|| super::atlink::rpc::dispatch(method, params, shared))
}

fn dispatch_project(
    method: &str,
    params: &Value,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let params = params
        .as_object()
        .ok_or_else(|| RpcError::bad_request("params must be an object"))?;
    if let Some(result) = dispatch_workbench_tools(shared, method, params) {
        return result;
    }
    if let Some(result) = dispatch_project_subsystems(method, params, shared) {
        return result;
    }
    match method {
        "prompt.settings.get" | "prompt.settings.save" => {
            super::prompts::dispatch(method, params, shared)
        }
        // Skill settings follow the selected trusted project. MCP settings are
        // Host-wide and route separately through workspaces::HOST_METHODS.
        "skill.manage.list" | "skill.manage.get" | "skill.manage.save" | "skill.manage.remove" => {
            super::skills::dispatch(method, params, shared)
        }
        "workbench.info" => workbench_info(shared),
        "interaction.catalog" | "workspace.changes" | "workspace.diff" => {
            dispatch_read_discovery(shared, method, params)
        }
        "model.overrides.set" => model_overrides_set(params, shared),
        "permission.set" => set_permission(params, shared),
        "draft.open" => {
            with_app(shared, |app| app.ensure_image_input_available())?;
            let client_draft_id = required_str(params, "clientDraftId")?;
            let selection_generation = shared.selection_generation();
            let target = with_app(shared, |app| app.current_session_id()).map_or_else(
                || crate::DraftTarget::PendingSession {
                    nonce: uuid::Uuid::new_v4().to_string(),
                },
                |session_id| crate::DraftTarget::ExistingSession {
                    session_id: session_id.as_str().to_owned(),
                },
            );
            let scope = shared
                .drafts
                .open_scope(
                    &client_draft_id,
                    selection_generation,
                    shared.token_generation(),
                    target,
                )
                .map_err(RpcError::bad_request)?;
            let target = match scope.target {
                crate::DraftTarget::ExistingSession { session_id } => {
                    json!({ "kind": "existing_session", "sessionId": session_id })
                }
                crate::DraftTarget::PendingSession { nonce } => {
                    json!({ "kind": "pending_session", "nonce": nonce })
                }
            };
            Ok(json!({
                "draftScopeId": scope.draft_scope_id,
                "selectionGeneration": scope.selection_generation,
                "target": target,
                "expiresAt": scope.expires_at,
            }))
        }
        "prompt.suggest" => prompt_suggest(params, shared),
        "command.run" => command_run(params, shared),
        "prompt.send" => prompt_send(params, shared),
        "steer.send" => steer_send(params, shared),
        "run.cancel" => cancel_run(params, shared),
        "approval.respond" => approver::respond(shared, params),
        other => Err(RpcError::bad_request(format!("unknown method: {other}"))),
    }
}

fn cancel_run(params: &Map<String, Value>, shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let session = optional_str(params, "session_id")?;
    let expected = optional_str(params, "expectedTurn")?;
    with_app(shared, |app| {
        if let Some(target) = &expected
            && shared.matching_input_round(target).is_none()
        {
            let message = crate::i18n::UiMessage::new("input.turn_changed");
            return Err(RpcError::not_pending(message.english()).with_presentation(message));
        }
        // Unscoped Stop remains idempotent even when no run is active.
        if let Some(session) = &session {
            if !app.cancel_conversation_run(session) {
                let message = crate::i18n::UiMessage::new("pages.conversation_unavailable");
                return Err(RpcError::busy(message.english()).with_presentation(message));
            }
        } else {
            app.cancel_active_run();
        }
        Ok(json!({}))
    })
}

fn set_permission(
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let raw_mode = required_str(params, "mode")?;
    let mode = crate::PermissionMode::from_journal_value(&raw_mode).ok_or_else(|| {
        RpcError::bad_request("mode must be read-only, workspace-write, or danger-full-access")
    })?;
    if mode == crate::PermissionMode::FullAccess
        && params.get("confirm").and_then(Value::as_str)
            != Some(crate::PermissionMode::FullAccess.journal_value())
    {
        return Err(RpcError::bad_request(
            "danger-full-access requires matching `confirm`",
        ));
    }
    with_app(shared, |app| app.set_permission_mode(mode)).map_err(app_error)?;
    Ok(json!({ "mode": mode.journal_value(), "label": mode.to_string() }))
}

fn dispatch_history(
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let before_seq = params
        .get("before_seq")
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| RpcError::bad_request("before_seq must be an unsigned integer"))
        })
        .transpose()?;
    let max_messages = params
        .get("max_messages")
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| RpcError::bad_request("max_messages must be an unsigned integer"))
        })
        .transpose()?
        .unwrap_or(50);
    if !(1..=200).contains(&max_messages) {
        return Err(RpcError::bad_request(
            "max_messages must be between 1 and 200",
        ));
    }
    let page = with_app(shared, |app| {
        if params
            .get("expected_selection_generation")
            .is_some_and(|expected| expected.as_u64() != Some(shared.selection_generation()))
        {
            return Err(RpcError::busy("session selection changed; refresh history"));
        }
        app.session_history(before_seq, max_messages as usize)
            .map_err(app_error)
    })?;
    Ok(json!({
        "events": page.events.iter().map(super::shapes::replay_event_json).collect::<Vec<_>>(),
        "has_more": page.has_more,
    }))
}

fn prompt_suggest(
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    if params
        .keys()
        .any(|key| key != "expected_selection_generation")
    {
        return Err(RpcError::bad_request(
            "prompt suggestion accepts only selection generation",
        ));
    }
    let (prepared, selection) = {
        let _mutation = shared.rpc_mutations.lock().expect("project RPC mutation");
        let selection = shared.selection_generation();
        if let Some(expected) = params.get("expected_selection_generation")
            && expected.as_u64() != Some(selection)
        {
            return Err(RpcError::busy(
                "session selection changed; refresh before submitting",
            ));
        }
        if !shared.active_run_info().is_null() {
            return Err(RpcError::busy(
                "prompt suggestions are unavailable while a run is active",
            ));
        }
        let prepared =
            with_app(shared, |app| app.prepare_prompt_suggestion()).map_err(app_error)?;
        (prepared, selection)
    };
    let suggestion = prepared
        .generate(&crate::CancelToken::new())
        .map_err(RpcError::internal)?;
    Ok(json!({
        "session_id": suggestion.session_id.as_str(),
        "selection_generation": selection,
        "text": suggestion.text,
    }))
}

/// W2b's deliberately narrow model mutation surface. It changes one typed
/// preset override at a time and never accepts or returns credentials.
/// The worker owns its model config, so thinking changes can be saved for
/// the next run while the current run keeps its original setting.
fn model_overrides_set(
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let field = required_str(params, "field")?;
    if field != "thinking_level" && !shared.active_run_info().is_null() {
        return Err(RpcError::busy(
            "model overrides cannot change while a run is active",
        ));
    }
    let state = required_str(params, "state")?;
    if !matches!(state.as_str(), "inherit" | "set" | "clear") {
        return Err(RpcError::bad_request(
            "state must be inherit, set, or clear",
        ));
    }
    let value = params.get("value");
    if state == "set" && value.is_none() {
        return Err(RpcError::bad_request("set requires value"));
    }
    if state != "set" && value.is_some_and(|value| !value.is_null()) {
        return Err(RpcError::bad_request(
            "value is only allowed when state is set",
        ));
    }

    let app = shared.app.lock().expect("application lock");
    app.update_model_config(|config| {
        let response_override = edit_model_override(config, &field, &state, value)?;
        config.overrides_version = Some(1);
        config.apply_overrides();
        Ok(json!({ "field": field, "override": response_override }))
    })
}

fn edit_model_override(
    config: &mut crate::ModelConfig,
    field: &str,
    state: &str,
    value: Option<&Value>,
) -> Result<Value, RpcError> {
    if matches!(field, "output_limit" | "temperature" | "max_context_tokens") {
        return edit_numeric_override(config, field, state, value);
    }
    let preset = config
        .preset
        .as_deref()
        .and_then(crate::presets::preset_by_id);
    Ok(match field {
        "parallel_tool_calls" => {
            config.overrides.parallel_tool_calls = match state {
                "inherit" => {
                    config.parallel_tool_calls =
                        preset.is_none_or(|preset| preset.parallel_managed_default());
                    crate::Override::Inherit
                }
                "clear" => crate::Override::Clear,
                "set" => crate::Override::Set(value.and_then(Value::as_bool).ok_or_else(|| {
                    RpcError::bad_request("parallel_tool_calls set value must be boolean")
                })?),
                _ => unreachable!(),
            };
            super::shapes::override_value(&config.overrides.parallel_tool_calls)
        }
        "thinking_level" => {
            config.overrides.thinking_level = match state {
                "inherit" => {
                    config.thinking_level = None;
                    if let Some(preset) = preset {
                        config.extra_body = preset.extra_body();
                    } else if let Some(body) = config.extra_body.as_object_mut() {
                        body.remove("reasoning_effort");
                    }
                    crate::Override::Inherit
                }
                "clear" => crate::Override::Clear,
                "set" => crate::Override::Set(parse_thinking_override(value)?),
                _ => unreachable!(),
            };
            super::shapes::override_value(&config.overrides.thinking_level)
        }

        _ => return Err(RpcError::bad_request("unknown model override field")),
    })
}

fn edit_numeric_override(
    config: &mut crate::ModelConfig,
    field: &str,
    state: &str,
    value: Option<&Value>,
) -> Result<Value, RpcError> {
    let preset = config
        .preset
        .as_deref()
        .and_then(crate::presets::preset_by_id);
    Ok(match field {
        "output_limit" => {
            config.overrides.output_limit = match state {
                "inherit" => {
                    config.output_limit = preset.map(|preset| preset.output_limit);
                    crate::Override::Inherit
                }
                "clear" => crate::Override::Clear,
                "set" => crate::Override::Set(parse_override_u32(value, field, 1)?),
                _ => unreachable!(),
            };
            super::shapes::override_value(&config.overrides.output_limit)
        }
        "temperature" => {
            config.overrides.temperature = match state {
                "inherit" => {
                    config.temperature = None;
                    crate::Override::Inherit
                }
                "clear" => crate::Override::Clear,
                "set" => {
                    let value = value
                        .and_then(Value::as_f64)
                        .filter(|value| value.is_finite() && *value >= 0.0)
                        .ok_or_else(|| {
                            RpcError::bad_request(
                                "temperature set value must be a finite non-negative number",
                            )
                        })?;
                    crate::Override::Set(value)
                }
                _ => unreachable!(),
            };
            super::shapes::override_value(&config.overrides.temperature)
        }
        "max_context_tokens" => {
            config.overrides.max_context_tokens = match state {
                "inherit" => {
                    config.max_context_tokens = preset.map(|preset| preset.context_window);
                    crate::Override::Inherit
                }
                "clear" => crate::Override::Clear,
                "set" => crate::Override::Set(parse_override_u32(value, field, 4_096)?),
                _ => unreachable!(),
            };
            super::shapes::override_value(&config.overrides.max_context_tokens)
        }

        _ => unreachable!("numeric family checked by caller"),
    })
}

fn parse_override_u32(value: Option<&Value>, field: &str, minimum: u32) -> Result<u32, RpcError> {
    let value = value
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value >= minimum)
        .ok_or_else(|| {
            RpcError::bad_request(format!("{field} set value must be an integer >= {minimum}"))
        })?;
    Ok(value)
}

fn parse_thinking_override(value: Option<&Value>) -> Result<crate::ThinkingLevel, RpcError> {
    match value.and_then(Value::as_str) {
        Some("low") => Ok(crate::ThinkingLevel::Low),
        Some("high") => Ok(crate::ThinkingLevel::High),
        Some("max") => Ok(crate::ThinkingLevel::Max),
        _ => Err(RpcError::bad_request(
            "thinking_level set value must be low, high, or max",
        )),
    }
}

/// Browser-thin slash-command bridge. Commands with an existing dedicated PWA
/// interaction (model/session/permission/title), compaction ownership, or app
/// shutdown are rejected before dispatch; all informational commands and the
/// phase-4 goal continuation remain core-owned.
fn command_run(params: &Map<String, Value>, shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let command = required_str(params, "command")?;
    let summary_locale = message_input::summary_locale(params)?;
    let trimmed = command.trim();
    let token = trimmed
        .strip_prefix('/')
        .and_then(|tail| tail.split_whitespace().next())
        .unwrap_or_default();
    if token.is_empty() {
        return Err(RpcError::bad_request("command must start with /"));
    }
    if matches!(
        token,
        "model"
            | "new"
            | "clear"
            | "resume"
            | "perm"
            | "permission"
            | "rename"
            | "compact"
            | "quit"
            | "exit"
    ) {
        return Err(RpcError::bad_request(format!(
            "/{token} uses a dedicated interactive frontend surface"
        )));
    }
    let words = trimmed.split_whitespace().collect::<Vec<_>>();
    let wants_task_run =
        words.first().copied() == Some("/task") && words.get(1).copied() == Some("continue");
    let wants_goal_run = wants_task_run
        || crate::goal::command_starts_goal(trimmed)
        || plan_command_sends_prompt(words.as_slice());
    let claimed_goal_run = wants_goal_run.then(|| uuid::Uuid::new_v4().to_string());
    if let Some(rpc_id) = &claimed_goal_run
        && !shared.try_claim_run(rpc_id, super::state::now_ms())
    {
        return Err(RpcError::busy("another run is already active"));
    }
    let outcome = match with_app(shared, |app| dispatch_checked_command(app, trimmed, params)) {
        Ok(outcome) => outcome,
        Err(error) => {
            if claimed_goal_run.is_some() {
                shared.release_run_claim();
            }
            return Err(
                RpcError::bad_request(error.to_string()).with_presentation(error.presentation())
            );
        }
    };
    if !matches!(
        &outcome,
        crate::CommandOutcome::StartGoalRun { .. }
            | crate::CommandOutcome::StartTaskRun(_)
            | crate::CommandOutcome::StartPrompt { .. }
    ) && claimed_goal_run.is_some()
    {
        shared.release_run_claim();
    }
    command_reply(outcome, claimed_goal_run, shared, summary_locale)
}

fn command_reply(
    outcome: crate::CommandOutcome,
    claimed_goal_run: Option<String>,
    shared: &Arc<ServeShared>,
    summary_locale: Option<crate::i18n::Locale>,
) -> Result<Value, RpcError> {
    match outcome {
        crate::CommandOutcome::StartPluginManagement => Ok(json!({"kind":"plugin_manager"})),
        crate::CommandOutcome::Status(message) => Ok(
            json!({ "kind": "status", "message": message.raw, "presentation":message.presentation }),
        ),
        crate::CommandOutcome::ShowMemory(view) => Ok(json!({
            "kind": "memory", "memory": view, "message": view.to_text(),"presentation":view.presentation(),
        })),
        crate::CommandOutcome::ShowCapabilities(message) => {
            Ok(json!({"kind":"capabilities", "message":message}))
        }
        crate::CommandOutcome::ShowUiConsents(view) => Ok(super::shapes::ui_consents_reply(view)),
        crate::CommandOutcome::QueryHistory(request) => {
            let reader = with_app(shared, |app| Ok(app.history_reader())).map_err(app_error)?;
            let view = reader
                .execute(request, &crate::CancelToken::new())
                .map_err(app_error)?;
            Ok(json!({"kind":"history","history":view}))
        }
        crate::CommandOutcome::ShowTask(message) => Ok(json!({"kind":"task", "message":message})),
        crate::CommandOutcome::ShowJobs(jobs) => Ok(json!({"kind":"jobs", "jobs":jobs})),
        crate::CommandOutcome::ShowSchedules(value) => {
            Ok(json!({"kind":"schedules","schedules":value}))
        }
        crate::CommandOutcome::StartTaskRun(request) => {
            let id = claimed_goal_run.ok_or_else(|| RpcError::internal("task run lacks claim"))?;
            start_goal_run(shared, id, Some(request), summary_locale)
        }
        crate::CommandOutcome::ShowGoal(view) => Ok(json!({
            "kind": "goal", "goal": view, "message": view.to_text(),"presentation":view.presentation(),
        })),
        crate::CommandOutcome::ShowSubagentStatus(view) => Ok(json!({
            "kind": "subagent_status", "subagent_status": view, "message": view.to_text(),"presentation":view.presentation(),
        })),
        crate::CommandOutcome::ShowHelp { commands } => help_reply(commands),
        crate::CommandOutcome::ShowMcpStatus(status) => mcp_reply(status),
        crate::CommandOutcome::ShowPrompts(parts) => Ok(super::prompts::command(parts)),
        crate::CommandOutcome::ShowContext(snapshot) => context_reply(snapshot),
        // SC-2：与 ShowHelp 同姿势——结构化 DTO 渲染为文本、以 status
        // kind 回给 PWA（workbench 的 /help 即此形态，零前端改动）。
        crate::CommandOutcome::ShowSkills(overview) => skills_reply(overview),
        crate::CommandOutcome::StartGoalRun { .. } => {
            let rpc_id = claimed_goal_run.ok_or_else(|| {
                RpcError::internal("goal run command reached execution without a run claim")
            })?;
            start_goal_run(shared, rpc_id, None, summary_locale)
        }
        crate::CommandOutcome::StartPrompt { message } => {
            let rpc_id = claimed_goal_run.ok_or_else(|| {
                RpcError::internal("plan prompt reached execution without a run claim")
            })?;
            start_prompt_run(shared, rpc_id, message, summary_locale)
        }
        crate::CommandOutcome::SessionReset => Ok(json!({ "kind": "session_reset" })),
        crate::CommandOutcome::StartVisionProbe(_) => {
            // VP-1 serve 入口：探测异步执行，判定以 notice 事件回流
            //（notice_ctl 的 VisionProbeNotice 腿）；句柄在此弃置——
            // worker 自行收尾并广播，无需 join。
            Ok(json!({
                "kind": "status",
                "message": "vision probe started; the verdict arrives as a vision_probe notice",
            }))
        }
        crate::CommandOutcome::StartModelSelection
        | crate::CommandOutcome::StartSessionSelection { .. }
        | crate::CommandOutcome::StartPermissionModeSelection { .. }
        | crate::CommandOutcome::StartTitleEdit { .. }
        | crate::CommandOutcome::StartCompaction(_)
        | crate::CommandOutcome::QuitRequested => Err(RpcError::bad_request(
            "command requires a dedicated interactive frontend surface",
        )),
    }
}

fn plan_command_sends_prompt(words: &[&str]) -> bool {
    words.first().copied() == Some("/plan")
        && words
            .get(1)
            .is_some_and(|word| !word.eq_ignore_ascii_case("off"))
}

fn start_prompt_run(
    shared: &Arc<ServeShared>,
    rpc_id: String,
    message: String,
    summary_locale: Option<crate::i18n::Locale>,
) -> Result<Value, RpcError> {
    let (completion_tx, completion_rx) =
        mpsc::channel::<Result<ApplicationRunDone, ApplicationRunFailure>>();
    let started = {
        let mut app = shared.app.lock().expect("application lock");
        let mut input = crate::message::PendingMessage::text(message);
        input.summary_locale = summary_locale;
        app.start_run(ApplicationRunRequest {
            message: input,
            asker: Some(Arc::new(super::questions::ServeAsker::new(shared))),
            approver: Arc::new(approver::ServeApprover::new(Arc::clone(shared))),
            events: Box::new(FanoutSink {
                shared: Arc::clone(shared),
            }),
            completion: completion_tx,
        })
        .inspect(|handle| shared.publish_run_boundary(handle))
    };
    match started {
        Ok(handle) => {
            shared.spawn_settler(rpc_id.clone(), completion_rx, handle);
            Ok(json!({ "kind": "prompt", "prompt_rpc_id": rpc_id }))
        }
        Err(error) => {
            shared.release_run_claim();
            Err(RpcError::internal(format!(
                "plan prompt failed to start: {error}"
            )))
        }
    }
}

fn start_goal_run(
    shared: &Arc<ServeShared>,
    rpc_id: String,
    task: Option<crate::task::TaskResume>,
    summary_locale: Option<crate::i18n::Locale>,
) -> Result<Value, RpcError> {
    let kind = if task.is_some() {
        "task_run"
    } else {
        "goal_run"
    };
    let (completion_tx, completion_rx) =
        mpsc::channel::<Result<ApplicationRunDone, ApplicationRunFailure>>();
    let started = {
        let mut app = shared.app.lock().expect("application lock");
        // Another client may clear an approved plan between command dispatch
        // and run admission. Describe the state frozen at the actual start.
        let message = if task.is_some() {
            "Task run started".into()
        } else {
            app.goal_run_message()
        };
        let mut input = crate::message::PendingMessage::text(String::new());
        input.summary_locale = summary_locale;
        let request = ApplicationRunRequest {
            message: input,
            asker: Some(Arc::new(super::questions::ServeAsker::new(shared))),
            approver: Arc::new(approver::ServeApprover::new(Arc::clone(shared))),
            events: Box::new(FanoutSink {
                shared: Arc::clone(shared),
            }),
            completion: completion_tx,
        };
        let started = match task {
            Some(task) => app.start_task_run(task, request),
            None => app.start_goal_run(request),
        };
        started.map(|started| {
            shared.publish_run_boundary(&started.0);
            (started, message)
        })
    };
    match started {
        Ok(((handle, _), message)) => {
            shared.spawn_settler(rpc_id.clone(), completion_rx, handle);
            Ok(json!({ "kind": kind, "prompt_rpc_id": rpc_id, "message": message }))
        }
        Err(error) => {
            shared.release_run_claim();
            Err(RpcError::internal(format!(
                "could not start goal run: {error}"
            )))
        }
    }
}

/// `prompt.send`：受理即应答（结果在事件流，§5.5）。busy 即拒——
/// run 队列是产品语义，无病历不立（§4/§11-6）。
fn prompt_send(params: &Map<String, Value>, shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let message_input::Submission {
        mut message,
        upload_ids,
        draft_scope_id,
        shares,
    } = message_input::parse(params, false)?;
    let share_generation = (!shares.is_empty()).then(|| shared.selection_generation());
    // 第一道（claim 前）：挡住绝大多数已完成的重复提交。
    if let Some(outcome) = committed_retry_check(shared, &message) {
        return outcome;
    }

    with_app(shared, |app| app.ensure_user_images(&message))?;
    let rpc_id = uuid::Uuid::new_v4().to_string();
    // Claim the run before taking the application lock.
    if !shared.try_claim_run(&rpc_id, super::state::now_ms()) {
        return Err(RpcError::busy("another run is already active")
            .with_receipt(rolled_back_receipt(&message, "run-busy")));
    }
    // Recheck after the claim serializes concurrent admissions.
    if let Some(outcome) = committed_retry_check(shared, &message) {
        shared.release_run_claim();
        return outcome;
    }
    #[cfg(test)]
    shared.wait_at_prompt_pre_admission_barrier();
    let (completion_tx, completion_rx) =
        mpsc::channel::<Result<ApplicationRunDone, ApplicationRunFailure>>();
    let client_key = message.client_message_id.clone();
    let started = {
        let mut app = shared.app.lock().expect("application lock");
        if let Err(error) = append_shares(shared, &app, share_generation, &mut message, &shares) {
            drop(app);
            shared.release_run_claim();
            return Err(RpcError::from(error));
        }
        if let Some(scope_id) = draft_scope_id.as_deref() {
            // Selection commit + generation publication and draft
            // reservation serialize on the Application lock. A reservation
            // can therefore observe either the old selection/generation or
            // the new pair, never old authority with the new session.
            let paths = reserve_prompt_uploads(shared, scope_id, &upload_ids)?;
            message.resolve_staged_attachments(paths);
        }
        app.start_run(ApplicationRunRequest {
            message,
            asker: Some(Arc::new(super::questions::ServeAsker::new(shared))),
            approver: Arc::new(approver::ServeApprover::new(Arc::clone(shared))),
            events: Box::new(FanoutSink {
                shared: Arc::clone(shared),
            }),
            completion: completion_tx,
        })
        .inspect(|handle| shared.publish_run_boundary(handle))
    };
    match started {
        Ok(handle) => {
            if let Some(scope_id) = draft_scope_id.as_deref() {
                shared.drafts.commit_uploads(scope_id, &upload_ids);
            }
            shared.spawn_settler(rpc_id.clone(), completion_rx, handle);
            Ok(prompt_committed_response(
                shared,
                &rpc_id,
                client_key.as_deref(),
            ))
        }
        Err(error) => Err(prompt_start_error(
            shared,
            error,
            draft_scope_id.as_deref(),
            &upload_ids,
        )),
    }
}

fn append_shares(
    shared: &ServeShared,
    app: &crate::TrustedProjectApplication,
    generation: Option<u64>,
    message: &mut crate::message::PendingMessage,
    shares: &[crate::application::SessionShareSelection],
) -> Result<(), crate::ApplicationError> {
    check_share_generation(shared, generation)?;
    app.append_session_shares(message, shares, &crate::CancelToken::new())
}

// start_run has flushed the user message and folded its admission receipt.
fn prompt_committed_response(
    shared: &Arc<ServeShared>,
    rpc_id: &str,
    client_key: Option<&str>,
) -> Value {
    let mut response = json!({ "prompt_rpc_id": rpc_id });
    if let Some(id) = client_key
        && let Some(record) = with_app(shared, |app| app.committed_admission(id))
    {
        response["receipt"] = super::shapes::admission_receipt_value(&record.receipt);
    }
    response
}

fn prompt_start_error(
    shared: &Arc<ServeShared>,
    error: crate::application::ApplicationError,
    scope: Option<&str>,
    uploads: &[String],
) -> RpcError {
    shared.release_run_claim();
    let receipt = error.admission_receipt().cloned().map(Box::new);
    if let Some(scope_id) = scope {
        if receipt
            .as_deref()
            .is_some_and(|receipt| receipt.state == crate::message::AdmissionState::Committed)
        {
            shared.drafts.commit_uploads(scope_id, uploads);
        } else {
            shared.drafts.rollback_uploads(scope_id, uploads);
        }
    }
    let presentation = error.presentation();
    let reply = RpcError::internal(format!("could not start run: {error}")).with_receipt(receipt);
    if presentation.key == "input.share_host_frame_too_large" {
        return reply.with_presentation(presentation);
    }
    reply
}

// Caller holds Application: selection and the reservation share one boundary.
fn reserve_prompt_uploads(
    shared: &Arc<ServeShared>,
    scope_id: &str,
    upload_ids: &[String],
) -> Result<Vec<PathBuf>, RpcError> {
    shared
        .drafts
        .reserve_uploads(
            scope_id,
            shared.selection_generation(),
            shared.token_generation(),
            upload_ids,
        )
        .map_err(|error| {
            shared.release_run_claim();
            RpcError::bad_request(error)
        })
}

/// `steer.send` 的附件版与 prompt 采用同一 opaque draft 协议，但 commit
/// 点不同：core 在 `Application::steer` 内先把 source 导入会话私有 blob，
/// 但 raw upload 必须保留到下一请求边界 claim 并 flush：若 run 在此前
/// cancel，浏览器还能把同一草稿作为普通 prompt 重试。NotRunning/Refused
/// 均立即回滚 raw reservation。
fn steer_send(params: &Map<String, Value>, shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let message_input::Submission {
        mut message,
        upload_ids,
        draft_scope_id,
        shares,
    } = message_input::parse(params, true)?;
    let share_generation = (!shares.is_empty()).then(|| shared.selection_generation());
    let request_digest = message.request_digest();
    if let Some(outcome) = steering_retry(shared, &message, &request_digest) {
        return outcome;
    }
    with_app(shared, |app| app.ensure_user_images(&message))?;
    if let Some(scope_id) = draft_scope_id.as_deref() {
        let paths = shared
            .drafts
            .reserve_uploads(
                scope_id,
                shared.selection_generation(),
                shared.token_generation(),
                &upload_ids,
            )
            .map_err(RpcError::bad_request)?;
        message.resolve_staged_attachments(paths);
    }
    let outcome = with_app(shared, |app| {
        append_shares(shared, app, share_generation, &mut message, &shares)?;
        Ok::<_, crate::application::ApplicationError>(app.steer(message))
    });
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            if let Some(scope_id) = draft_scope_id.as_deref() {
                shared.drafts.rollback_uploads(scope_id, &upload_ids);
            }
            return Err(RpcError::from(error));
        }
    };
    match outcome {
        SteerOutcome::Queued { receipt } => {
            if let (Some(client_message_id), Some(receipt)) = (
                params.get("clientMessageId").and_then(Value::as_str),
                receipt.as_deref(),
            ) {
                shared.remember_pending_steering(
                    client_message_id.to_owned(),
                    request_digest,
                    (*receipt).clone(),
                    draft_scope_id.clone(),
                    upload_ids.clone(),
                );
            }
            Ok(steer_outcome_value("queued", receipt.as_deref()))
        }
        SteerOutcome::NotRunning { receipt } => {
            if let Some(scope_id) = draft_scope_id.as_deref() {
                shared.drafts.rollback_uploads(scope_id, &upload_ids);
            }
            Ok(steer_outcome_value("not_running", receipt.as_deref()))
        }
        SteerOutcome::Refused { reason, receipt } => {
            if let Some(scope_id) = draft_scope_id.as_deref() {
                shared.drafts.rollback_uploads(scope_id, &upload_ids);
            }
            let host_frame = receipt
                .as_ref()
                .and_then(|receipt| receipt.failure_phase.as_deref())
                == Some("steering-host-frame");
            let mut error = RpcError::bad_request(reason).with_receipt(receipt);
            if host_frame {
                error = error.with_presentation(crate::i18n::UiMessage::new(
                    "input.share_host_frame_too_large",
                ));
            }
            Err(error)
        }
    }
}

fn check_share_generation(
    shared: &ServeShared,
    expected: Option<u64>,
) -> Result<(), crate::application::ApplicationError> {
    if expected.is_some_and(|generation| generation != shared.selection_generation()) {
        return Err(crate::application::ApplicationError::presented(
            crate::i18n::UiMessage::new("history.scope_changed").arg("detail", ""),
        ));
    }
    Ok(())
}

fn steering_retry(
    shared: &Arc<ServeShared>,
    message: &crate::message::PendingMessage,
    digest: &str,
) -> Option<Result<Value, RpcError>> {
    let id = message.client_message_id.as_deref()?;
    if let Some(record) = with_app(shared, |app| app.committed_admission(id)) {
        if record
            .request_digest
            .as_deref()
            .is_some_and(|recorded| recorded != digest)
        {
            return Some(Err(RpcError::bad_request(
                "clientMessageId is already committed with a different payload",
            )
            .with_receipt(Some(Box::new(
                record.receipt.with_failure_phase("idempotency-conflict"),
            )))));
        }
        return Some(Ok(steer_outcome_value("queued", Some(&record.receipt))));
    }
    match shared.pending_steering_retry(id, digest) {
        Ok(Some(receipt)) => Some(Ok(steer_outcome_value("queued", Some(&receipt)))),
        Ok(None) => None,
        Err(receipt) => Some(Err(RpcError::bad_request(
            "clientMessageId is already queued with a different payload",
        )
        .with_receipt(Some(Box::new(receipt))))),
    }
}

fn rolled_back_receipt(
    message: &crate::message::PendingMessage,
    phase: &'static str,
) -> Option<Box<crate::message::AdmissionReceipt>> {
    message.client_message_id.clone().map(|client_message_id| {
        Box::new(crate::message::AdmissionReceipt::rolled_back(
            client_message_id,
            message.content.attachment_ids(),
            phase,
        ))
    })
}

fn steer_outcome_value(
    outcome: &'static str,
    receipt: Option<&crate::message::AdmissionReceipt>,
) -> Value {
    let mut value = json!({ "outcome": outcome });
    if let Some(receipt) = receipt {
        value["receipt"] = super::shapes::admission_receipt_value(receipt);
    }
    value
}

/// M-02：committed 重试的幂等/conflict 判定。返回 `Some(outcome)` =
/// 命中已提交键（调用方直接应答，不再 append）；`None` = 正常接纳。
/// digest 缺失（本仓库写入方在有键时恒写 digest；缺失只可能来自
/// 篡改/异常日志）按"无法证伪即同一提交"处理——键归属客户端，威胁
/// 模型是事故性重试而非键盗用。
fn committed_retry_check(
    shared: &Arc<ServeShared>,
    message: &crate::message::PendingMessage,
) -> Option<Result<Value, RpcError>> {
    let client_message_id = message.client_message_id.as_ref()?;
    let record = {
        let app = shared.app.lock().expect("application lock");
        app.committed_admission(client_message_id)
    }?;
    let incoming = message.request_digest();
    if let Some(recorded) = record.request_digest.as_deref()
        && recorded != incoming
    {
        let receipt = Box::new(
            record
                .receipt
                .clone()
                .with_failure_phase("idempotency-conflict"),
        );
        return Some(Err(RpcError::bad_request(
            "clientMessageId is already committed with a different payload",
        )
        .with_receipt(Some(receipt))));
    }
    Some(Ok(json!({
        "kind": "receipt",
        "duplicate": true,
        "receipt": super::shapes::admission_receipt_value(&record.receipt),
    })))
}

fn dispatch_workbench_tools(
    shared: &Arc<ServeShared>,
    method: &str,
    params: &Map<String, Value>,
) -> Option<Result<Value, RpcError>> {
    Some(match method {
        "web.settings.get" => with_app(shared, |app| app.web_settings())
            .map_err(app_error)
            .and_then(|v| {
                serde_json::to_value(v).map_err(|e| RpcError::bad_request(e.to_string()))
            }),
        "web.settings.set" => dispatch_web_settings(shared, params),
        _ if method.starts_with("schedule.") => super::schedules::dispatch(shared, method, params),
        "jobs.list" | "jobs.output" | "jobs.kill" | "jobs.retry" => {
            dispatch_jobs(shared, method, params)
        }
        "library.list"
        | "library.bookmark.add"
        | "library.bookmark.remove"
        | "library.reference.add" => super::page_queries::library(shared, method, params),
        "history.attachment"
        | "history.conversation"
        | "history.share.preview"
        | "history.search"
        | "history.events"
        | "history.trajectory"
        | "history.trajectory.detail"
        | "history.archive.list"
        | "history.archive.trajectory"
        | "history.archive.trajectory.detail"
        | "history.event.read" => super::page_queries::history(shared, method, params),
        "operations.list" | "operations.detail" => {
            super::page_queries::operations(shared, method, params)
        }
        "turn.changes" | "turn.restore" => dispatch_turn_review(shared, method, params),
        "files.list" | "files.search" | "files.resolve" | "files.preview" | "files.reference" => {
            dispatch_files(shared, method, params)
        }
        "session.organize" => dispatch_organization(shared, params),
        "workflow.details" => with_app(shared, |app| app.workflow_details()).map_err(app_error),
        "tasks.list" | "tasks.logs" => dispatch_tasks(shared, method, params),
        _ => return None,
    })
}

fn job_request_error() -> RpcError {
    let message = crate::i18n::UiMessage::new("job.invalid_request");
    RpcError::bad_request(message.english()).with_presentation(message)
}

fn dispatch_jobs(
    shared: &Arc<ServeShared>,
    method: &str,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    let reader = with_app(shared, |app| Ok(app.jobs_reader())).map_err(app_error)?;
    let result = match method {
        "jobs.list" => return Ok(json!({"jobs":reader.list().map_err(app_error)?})),
        "jobs.output" => {
            let id = params
                .get("job_id")
                .and_then(Value::as_str)
                .ok_or_else(job_request_error)?;
            let offset = match params.get("offset") {
                None => 0,
                Some(value) => value.as_u64().ok_or_else(job_request_error)?,
            };
            serde_json::to_value(reader.read_output(id, offset).map_err(app_error)?)
        }
        "jobs.kill" | "jobs.retry" => {
            let id = params
                .get("job_id")
                .and_then(Value::as_str)
                .ok_or_else(job_request_error)?;
            if params.get("confirm").and_then(Value::as_str) != Some(id) {
                let message = crate::i18n::UiMessage::new("job.stop_confirm");
                return Err(RpcError::bad_request(message.english()).with_presentation(message));
            }
            serde_json::to_value(
                if method == "jobs.retry" {
                    reader.retry_settlement(id)
                } else {
                    reader.kill(id)
                }
                .map_err(app_error)?,
            )
        }
        _ => unreachable!(),
    };
    result.map_err(|e| RpcError::internal(e.to_string()))
}

fn dispatch_web_settings(
    shared: &Arc<ServeShared>,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    let edit = serde_json::from_value(Value::Object(params.clone())).map_err(|_| {
        let message = crate::i18n::UiMessage::new("webtool.invalid_settings");
        RpcError::bad_request(message.english()).with_presentation(message)
    })?;
    with_app(shared, |app| app.save_web_settings(edit))
        .map_err(app_error)
        .and_then(|view| {
            serde_json::to_value(view).map_err(|e| RpcError::bad_request(e.to_string()))
        })
}

fn dispatch_tasks(
    shared: &Arc<ServeShared>,
    method: &str,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    let reader = with_app(shared, |app| app.task_reader()).map_err(app_error)?;
    match method {
        "tasks.list" => Ok(reader.list()),
        "tasks.logs" => {
            let unsigned = |name: &str| {
                params
                    .get(name)
                    .and_then(Value::as_u64)
                    .ok_or_else(|| RpcError::bad_request("task id/generation required"))
            };
            reader
                .logs(unsigned("generation")?, unsigned("id")?)
                .map_err(RpcError::bad_request)
        }
        _ => Err(RpcError::bad_request("unknown task method")),
    }
}

fn workbench_info(shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let pending_inputs = super::inputs::snapshot(shared)?;
    let (snapshot, suggestions_enabled) = with_app(shared, |app| {
        let snapshot = app.workbench_snapshot()?;
        let suggestions_enabled = app
            .utility_settings_view()
            .is_ok_and(|settings| settings.suggestions_enabled);
        Ok((snapshot, suggestions_enabled))
    })
    .map_err(app_error)?;
    let mut value = super::shapes::workbench_snapshot_json(
        &snapshot,
        shared.active_run_info(),
        shared.active_compaction_info(),
        RPC_METHODS,
    );
    value["pending_inputs"] = pending_inputs;
    value["selection_generation"] = json!(shared.selection_generation());
    value["suggestions_enabled"] = json!(suggestions_enabled);
    Ok(value)
}

fn dispatch_checked_command(
    app: &mut crate::TrustedProjectApplication,
    command: &str,
    params: &Map<String, Value>,
) -> Result<crate::CommandOutcome, crate::CommandError> {
    if let Some(expected) = params.get("expected_goal_revision") {
        let goal = app.goal().map_err(|e| crate::CommandError::Failed {
            message: e.to_string(),
        })?;
        if expected.as_u64().is_none()
            || goal.as_ref().map(|g| g.state.revision) != expected.as_u64()
            || goal.as_ref().map(|g| g.state.id.as_str())
                != params.get("expected_goal_id").and_then(Value::as_str)
        {
            return Err(crate::CommandError::Failed {
                message: "Goal changed; reopen details before acting".into(),
            });
        }
    }
    app.dispatch_command(command)
}

fn dispatch_organization(
    shared: &Arc<ServeShared>,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    let boolean = |name: &str| {
        params
            .get(name)
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| RpcError::bad_request("organization flag must be boolean"))
            })
            .transpose()
    };
    let pinned = boolean("pinned")?;
    let archived = boolean("archived")?;
    if pinned.is_none() && archived.is_none() {
        return Err(RpcError::bad_request("pinned or archived required"));
    }
    let id = required_str(params, "id")?;
    let stop_activity = boolean("stopActivity")?.unwrap_or(false);
    if stop_activity && archived != Some(true) {
        return Err(RpcError::bad_request(
            "stopActivity requires an archive request",
        ));
    }
    with_app(shared, |app| {
        app.organize_session(&id, pinned, archived, stop_activity)
    })
    .map_err(|error| {
        let message = error.presentation();
        if message.key == "session.archive_active" {
            RpcError::busy(message.english()).with_presentation(message)
        } else {
            session_error(error)
        }
    })?;
    Ok(json!({"organized":true}))
}

fn dispatch_files(
    shared: &Arc<ServeShared>,
    method: &str,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    let browser = with_app(shared, |app| app.file_browser());
    let result = match method {
        "files.list" => browser.list(&optional_str(params, "directory")?.unwrap_or_default()),
        "files.search" => {
            let query = match params.get("query") {
                None | Some(Value::Null) => "",
                Some(Value::String(query)) => query,
                Some(_) => return Err(RpcError::bad_request("field 'query' must be a string")),
            };
            browser.search(query)
        }
        "files.resolve" => {
            let paths = params
                .get("paths")
                .and_then(Value::as_array)
                .filter(|paths| paths.len() <= 64)
                .ok_or_else(|| RpcError::bad_request("invalid project file references"))?;
            let paths = paths
                .iter()
                .map(|path| {
                    path.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| RpcError::bad_request("invalid project file reference"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            browser.resolve(&paths)
        }
        "files.preview" | "files.reference" => {
            let path = required_str(params, "path")?;
            let line = |name: &str, default| {
                params
                    .get(name)
                    .map(|v| {
                        v.as_u64()
                            .ok_or_else(|| RpcError::bad_request("line must be unsigned"))
                    })
                    .transpose()
                    .map(|v| v.unwrap_or(default))
            };
            let start = line("start_line", 1)?;
            let end = line("end_line", start.saturating_add(199))?;
            if method == "files.preview" {
                browser.preview(&path, start, end)
            } else {
                browser.reference(&path, start, end, &required_str(params, "version")?)
            }
        }
        _ => return Err(RpcError::bad_request("unknown files method")),
    };
    result.map_err(RpcError::bad_request)
}

fn dispatch_turn_review(
    shared: &Arc<ServeShared>,
    method: &str,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    let turn = params
        .get("turn")
        .map(|v| {
            v.as_u64()
                .ok_or_else(|| RpcError::bad_request("turn must be unsigned"))
        })
        .transpose()?;
    with_app(shared, |app| {
        if params
            .get("expected_selection_generation")
            .is_some_and(|v| v.as_u64() != Some(shared.selection_generation()))
        {
            return Err(RpcError::busy("session selection changed; refresh review"));
        }
        if method == "turn.changes" {
            app.turn_changes(turn, optional_str(params, "path")?.as_deref())
                .map_err(app_error)
        } else {
            if params
                .get("expected_selection_generation")
                .and_then(Value::as_u64)
                .is_none()
            {
                return Err(RpcError::bad_request("selection generation required"));
            }
            app.restore_turn_files(
                turn.ok_or_else(|| RpcError::bad_request("turn required"))?,
                &required_str(params, "revision")?,
                params.get("confirmed").and_then(Value::as_bool) == Some(true),
            )
            .map_err(app_error)
        }
    })
}

fn dispatch_read_discovery(
    shared: &Arc<ServeShared>,
    method: &str,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    if method == "interaction.catalog" {
        let catalog = with_app(shared, |app| app.interaction_catalog()).map_err(app_error)?;
        return serde_json::to_value(catalog).map_err(|e| RpcError::internal(e.to_string()));
    }
    let reader = with_app(shared, |app| Ok(app.workspace_review())).map_err(app_error)?;
    if method == "workspace.changes" {
        serde_json::to_value(reader.changes()).map_err(|e| RpcError::internal(e.to_string()))
    } else {
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::bad_request("path must be a string"))?;
        if path.len() > 4096 {
            return Err(RpcError::bad_request("path is too long"));
        }
        let diff = reader.diff(path).map_err(RpcError::bad_request)?;
        serde_json::to_value(diff).map_err(|e| RpcError::internal(e.to_string()))
    }
}

pub(super) fn with_app<T>(
    shared: &Arc<ServeShared>,
    call: impl FnOnce(&mut crate::TrustedProjectApplication) -> T,
) -> T {
    let mut app = shared.app.lock().expect("application lock");
    call(&mut app)
}

pub(super) fn app_error(error: ApplicationError) -> RpcError {
    let receipt = error.admission_receipt().cloned().map(Box::new);
    RpcError::internal(error.to_string())
        .with_presentation(error.presentation())
        .with_receipt(receipt)
}

/// Map the Application's classification without interpreting its diagnostic.
fn session_error(error: ApplicationError) -> RpcError {
    if error.is_not_found() {
        RpcError::not_found(error.to_string())
    } else {
        app_error(error)
    }
}

#[cfg(test)]
#[test]
fn session_rpc_does_not_classify_io_diagnostics_as_a_missing_session() {
    let failure = ApplicationError::from_message("journal directory does not exist on the mount");
    assert_eq!(session_error(failure).code, ErrorCode::Internal);
}

pub(super) fn required_str(params: &Map<String, Value>, field: &str) -> Result<String, RpcError> {
    params
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| RpcError::bad_request(format!("missing field: {field}")))
}

/// MM-1A：可选字符串参数——缺席/Null = None；出现但非字符串/空/
/// 超界 = bad-request（幂等键不吞畸形值）。
pub(super) fn optional_str(
    params: &Map<String, Value>,
    field: &str,
) -> Result<Option<String>, RpcError> {
    match params.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.is_empty() && value.len() <= 256 => {
            Ok(Some(value.clone()))
        }
        Some(_) => Err(RpcError::bad_request(format!(
            "field `{field}` must be a non-empty string of at most 256 bytes"
        ))),
    }
}

/// 实时族 sink（§5.2）：emit → 零转译过线。挂在 run worker 上，
/// `try_send` 非阻塞（INV-S7）。
pub(super) struct FanoutSink {
    pub(super) shared: Arc<ServeShared>,
}

impl EventSink for FanoutSink {
    fn emit(&mut self, event: RunEvent) {
        self.shared.fanout_run_event(&event);
    }
}

fn help_reply(commands: Vec<crate::CommandInfo>) -> Result<Value, RpcError> {
    let message = commands
        .iter()
        .map(|info| {
            let aliases = info
                .aliases
                .iter()
                .map(|alias| format!("/{alias}"))
                .collect::<Vec<_>>();
            let names = if aliases.is_empty() {
                format!("/{}", info.name)
            } else {
                format!("/{} ({})", info.name, aliases.join(", "))
            };
            format!("{names} — {}", info.description)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let commands = commands
        .iter()
        .map(|info| {
            json!({
                "name": info.name,
                "aliases": info.aliases,
                "description": info.description,
                "description_presentation": crate::i18n::command_presentation(&info.name,&info.description),
                "group": info.group.as_str(),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({ "kind": "help", "commands": commands, "message": message }))
}

fn mcp_reply(status: crate::McpStatusDto) -> Result<Value, RpcError> {
    let mut lines = vec![format!(
        "mcp: {}/{} connected · {} connecting",
        status.connected, status.configured, status.connecting
    )];
    lines.extend(status.servers.iter().map(|server| {
        format!(
            "{} · {} · {} · {} tools",
            server.name, server.transport, server.protocol_version, server.tools
        )
    }));
    lines.extend(
        status
            .failures
            .iter()
            .map(|failure| format!("failure: {failure}")),
    );
    Ok(
        json!({ "kind": "status", "message": lines.join("\n"), "presentation":status.presentation() }),
    )
}

fn skills_reply(overview: crate::SkillsOverviewDto) -> Result<Value, RpcError> {
    let mut lines = vec![format!("skills: {}", overview.entries.len())];
    for entry in &overview.entries {
        let execution = if entry.requires_execution {
            " · requires-execution"
        } else {
            ""
        };
        lines.push(format!(
            "● {}  {} layer{} — {}",
            entry.name, entry.source, execution, entry.description
        ));
    }
    for diagnostic in &overview.diagnostics {
        let name = diagnostic.name.as_deref().unwrap_or("-");
        lines.push(format!(
            "! {}/{}/{}: {}",
            diagnostic.source, name, diagnostic.kind, diagnostic.message
        ));
    }
    Ok(
        json!({ "kind": "status", "message": lines.join("\n"), "presentation":overview.presentation() }),
    )
}

fn context_reply(snapshot: crate::ContextEstimateSnapshot) -> Result<Value, RpcError> {
    Ok(json!({
        "kind": "context",
        "context": {
            "estimator": snapshot.estimator,
            "unit": snapshot.unit,
            "base_prompt": snapshot.base_prompt_estimate,
            "project_instructions": snapshot.project_instructions_estimate,
            "runtime_context": snapshot.runtime_context_estimate,
            "plan_policy": snapshot.plan_policy_estimate,
            "skill_catalog": snapshot.skill_catalog_estimate,
            "invoked_skill": snapshot.invoked_skill_estimate,
            "task_policy": snapshot.task_policy_estimate,
            "goal_policy": snapshot.goal_policy_estimate,
            "memory": snapshot.memory_estimate,
            "memory_budget_bytes": snapshot.memory_budget_bytes,
            "tool_schemas": snapshot.tool_schemas_estimate,
            "history": snapshot.history_estimate,
            "image_count": snapshot.image_count,
            "image_original_count": snapshot.image_original_count,
            "image_offloaded_count": snapshot.image_offloaded_count,
            "image_bytes": snapshot.image_bytes,
            "image_tokens": snapshot.image_token_estimate,
            "image_safety_factor": snapshot.image_token_safety_factor,
            "output_reserve": snapshot.output_reserve_estimate,
            "input": snapshot.input_estimate,
            "input_calibrated": snapshot.input_calibrated,
            "total": snapshot.total_estimate,
            "tools": snapshot.tool_names,
            "skills": snapshot.skill_names,
            "skill_diagnostics": snapshot.skill_diagnostics.iter().map(|item| json!({
                "source": item.source,
                "name": item.name,
                "kind": item.kind,
                "message": item.message,
            })).collect::<Vec<_>>(),
        }
    }))
}

fn project_mutation(method: &str) -> bool {
    matches!(
        method,
        "prompt.settings.save"
            | "skill.manage.save"
            | "skill.manage.remove"
            | "session.new"
            | "session.switch"
            | "session.fork_worktree"
            | "session.rename"
            | "session.organize"
            | "session.delete"
            | "session.compact"
            | "session.rewind.send"
            | "permission.set"
            | "draft.open"
            | "command.run"
            | "prompt.send"
            | "steer.send"
            | "run.cancel"
            | "model.overrides.set"
            | "turn.restore"
            | "workflow.action"
    ) || method.starts_with("acp.")
        && !matches!(
            method,
            "acp.agents.list"
                | "acp.agents.presets"
                | "acp.sessions.list"
                | "acp.sessions.status"
                | "acp.delegations.list"
                | "acp.delegations.status"
        )
        || method.starts_with("input.") && !matches!(method, "input.pending" | "input.image")
        || method.starts_with("schedule.")
            && !matches!(method, "schedule.list" | "schedule.deliveries")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M-04（审查 2026-08-27）：`optional_str` 解析层的直接判别——
    /// 缺省/Null 合法放行，非字符串/空串/超长 fail-closed（幂等键
    /// 不吞畸形值；admission 侧的等价校验是第二道，不是替身）。
    #[test]
    fn optional_str_admits_absent_and_rejects_malformed_values() {
        let params = |value: Option<Value>| {
            let mut map = serde_json::Map::new();
            if let Some(value) = value {
                map.insert("clientMessageId".into(), value);
            }
            map
        };
        // 缺席 / Null：None。
        assert_eq!(
            optional_str(&params(None), "clientMessageId").expect("absent is fine"),
            None
        );
        assert_eq!(
            optional_str(&params(Some(Value::Null)), "clientMessageId").expect("null is fine"),
            None
        );
        // 合法值：Some。
        assert_eq!(
            optional_str(
                &params(Some(Value::String("key-1".into()))),
                "clientMessageId"
            )
            .expect("valid id"),
            Some("key-1".to_owned())
        );
        // 畸形：非字符串 / 空串 / 超过 256 字节。
        assert!(optional_str(&params(Some(json!(7))), "clientMessageId").is_err());
        assert!(optional_str(&params(Some(json!(""))), "clientMessageId").is_err());
        assert!(
            optional_str(&params(Some(json!("x".repeat(257)))), "clientMessageId").is_err(),
            "an over-long id must be rejected at the parse layer"
        );
        // 边界值本身合法。
        assert_eq!(
            optional_str(&params(Some(json!("x".repeat(256)))), "clientMessageId")
                .expect("the bound itself is valid"),
            Some("x".repeat(256))
        );
    }

    #[test]
    fn rpc_result_roundtrips_and_unknown_codes_fold_to_internal() {
        let ok = rpc_result_json(&Ok(json!({"value_a": 1})));
        assert_eq!(ok, r#"{"ok":true,"value":{"value_a":1}}"#);
        let parsed = parse_rpc_result(&ok).expect("parse");
        assert!(parsed.ok);
        assert_eq!(parsed.value, Some(json!({"value_a": 1})));

        for code in [
            "bad-request",
            "unauthorized",
            "forbidden",
            "not-found",
            "busy",
            "not-pending",
            "internal",
        ] {
            let body = rpc_result_json(&Err(RpcError {
                code: ErrorCode::parse(code),
                message: format!("{code} message"),
                presentation: None,
                receipt: None,
            }));
            let parsed = parse_rpc_result(&body).expect("parse");
            assert!(!parsed.ok);
            let (parsed_code, raw_code, message) = parsed.error.expect("error triple");
            assert_eq!(parsed_code.as_str(), code);
            assert_eq!(raw_code, code);
            assert_eq!(message, format!("{code} message"));
        }

        // 未知码（未来 amend 新增）→ internal 分类，原值保留（PWA2-04）。
        let future = r#"{"ok":false,"error":{"code":"rate-limited","message":"slow down"}}"#;
        let parsed = parse_rpc_result(future).expect("parse");
        let (code, raw_code, message) = parsed.error.expect("error triple");
        assert_eq!(code, ErrorCode::Internal);
        assert_eq!(raw_code, "rate-limited");
        assert_eq!(message, "slow down");
    }

    #[test]
    fn sse_frames_encode_and_parse_with_multiline_data_and_heartbeats() {
        let frame = encode_sse_frame("event", 7, r#"{"v":1,"event":{"type":"run_started"}}"#);
        assert_eq!(
            frame,
            "event: event\nid: 7\ndata: {\"v\":1,\"event\":{\"type\":\"run_started\"}}\n\n"
        );
        let parsed = parse_sse_frames(&frame);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].event.as_deref(), Some("event"));
        assert_eq!(parsed[0].id, Some(7));
        assert_eq!(parsed[0].data, r#"{"v":1,"event":{"type":"run_started"}}"#);

        // 多行 data 以 \n 拼接；comment 心跳忽略；无 data 的帧丢弃。
        let stream = ": keep-alive\n\n\
                      event: replay\n\
                      data: line one\n\
                      data: line two\n\
                      id: 2\n\n";
        let parsed = parse_sse_frames(stream);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].event.as_deref(), Some("replay"));
        assert_eq!(parsed[0].id, Some(2));
        assert_eq!(parsed[0].data, "line one\nline two");

        assert_eq!(encode_heartbeat(), ": keep-alive\n\n");
        assert!(parse_sse_frames(": keep-alive\n\n").is_empty());
    }
}
