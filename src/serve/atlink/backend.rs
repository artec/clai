//! `ClatAtlinkBackend`：将 `CLAT` 共享 Host（`ServeShared` + `WorkspaceHost`）接入
//! `atlink_client::AgentBackend`，实现电脑与手机同会话实时同步与安全取消。

use super::super::remote::RemoteLocale;
use super::super::state::{ServeShared, now_ms};
use super::approver::AtlinkDualApprover;
use super::sink::{AtlinkDualSink, BridgeEvent};
use crate::ApplicationRunRequest;
use crate::message::PendingMessage;
use crate::session::id::SessionId;
use atlink_client::{
    AgentBackend, CancelHandle, ClientError, LocalPermissionCommand, PermissionRequester,
    TurnStreamEvent,
};
use atlink_core::SessionMetadata;
use atlink_core::wire::ext::{
    CAP_ACTIVITY_PUBLISH, CAP_ATTACHMENTS, CAP_AWAY, CAP_BRIEFINGS_FOLLOWUP, CAP_CONNECTORS,
    CAP_MEMORY, CAP_SCHEDULES_DRAFT, CAP_SESSION_HISTORY, CAP_SKILLS,
};
use atlink_core::wire::{
    CAP_DELIVERY_FINALIZED, CAP_FRAME_CHUNK, CAP_PROJECTS_LIST, CAP_SESSION_RESUME,
    CAP_SESSIONS_LIST,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const PUMP_POLL_INTERVAL: Duration = Duration::from_millis(40);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
const BUSY_WAIT_LIMIT: Duration = Duration::from_secs(30);

// 后端串行处理回合。目录映射不能授予取消权限，只有当前请求持有自己的运行句柄。
#[derive(Default)]
pub(crate) struct ClatCancelHandle {
    active: Mutex<Option<RemoteRun>>,
}

struct RemoteRun {
    session_id: String,
    cancelled: bool,
    handle: Option<crate::RunHandle>,
}

pub(super) struct RemoteTurn<'a>(&'a ClatCancelHandle);

impl ClatCancelHandle {
    pub(super) fn begin(&self, id: &str) -> RemoteTurn<'_> {
        let mut slot = self.active.lock().expect("remote turn");
        debug_assert!(slot.is_none());
        *slot = Some(RemoteRun {
            session_id: id.into(),
            cancelled: false,
            handle: None,
        });
        RemoteTurn(self)
    }
}

impl RemoteTurn<'_> {
    pub(super) fn cancelled(&self) -> bool {
        self.0
            .active
            .lock()
            .expect("remote turn")
            .as_ref()
            .is_none_or(|run| run.cancelled)
    }

    pub(super) fn attach(&self, handle: &crate::RunHandle) {
        let mut slot = self.0.active.lock().expect("remote turn");
        let run = slot.as_mut().expect("registered remote turn");
        if run.cancelled {
            handle.cancel();
        }
        run.handle = Some(handle.clone());
    }
}

impl Drop for RemoteTurn<'_> {
    fn drop(&mut self) {
        self.0.active.lock().expect("remote turn").take();
    }
}

impl CancelHandle for ClatCancelHandle {
    fn cancel_session(&self, session_id: &str) {
        let mut slot = self.active.lock().expect("remote turn");
        if let Some(run) = slot.as_mut().filter(|r| r.session_id == session_id) {
            run.cancelled = true;
            if let Some(handle) = &run.handle {
                handle.cancel();
            }
        }
    }
}

enum PromptTarget {
    Existing(String),
    Pending(u64),
}

impl PromptTarget {
    // 与 start_run 共用同一把应用锁，避免附件下载期间桌面切换导致串会话。
    fn select(
        &self,
        app: &mut crate::TrustedProjectApplication,
        shared: &ServeShared,
    ) -> Result<(), ClientError> {
        let current = app.current_session_id();
        match self {
            Self::Pending(generation) => {
                if current.is_some() || *generation != shared.selection_generation() {
                    return Err(ClientError::Backend("stale_session".into()));
                }
            }
            Self::Existing(target) => {
                if !current.is_some_and(|id| id.as_str() == target) {
                    app.switch_session(SessionId::new(target.clone()))
                        .map_err(|error| ClientError::Backend(error.to_string()))?;
                    shared.advance_selection_generation();
                }
            }
        }
        Ok(())
    }
}

pub(super) type HistoryAliases = Arc<std::sync::Mutex<HashMap<String, SessionAlias>>>;

#[derive(Clone)]
pub(super) struct SessionAlias {
    pub(super) shared: Arc<ServeShared>,
    pub(super) materialized_id: Option<String>,
    pub(super) generation: u64,
}

/// 面向 `atlink-client` 的 CLAT 原生后端实现。
pub(crate) struct ClatAtlinkBackend {
    pub(super) default_shared: Arc<ServeShared>,
    locale: RemoteLocale,
    local_perm_tx: mpsc::Sender<LocalPermissionCommand>,
    pub(super) cancel_handle: Arc<ClatCancelHandle>,
    session_routes: HashMap<String, Option<Arc<ServeShared>>>,
    pub(super) session_aliases: HistoryAliases,
    #[cfg(test)]
    pub(super) before_start: Option<Box<dyn FnOnce() + Send>>,
}

impl ClatAtlinkBackend {
    pub(crate) fn new(
        default_shared: Arc<ServeShared>,
        locale: RemoteLocale,
        local_perm_tx: mpsc::Sender<LocalPermissionCommand>,
    ) -> Self {
        Self {
            default_shared,
            locale,
            local_perm_tx,
            cancel_handle: Arc::new(ClatCancelHandle::default()),
            session_routes: HashMap::new(),
            session_aliases: Default::default(),
            #[cfg(test)]
            before_start: None,
        }
    }

    fn resolve_route_for_cwd(&self, cwd: Option<&str>) -> Result<Arc<ServeShared>, ClientError> {
        let Some(raw_cwd) = cwd.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(Arc::clone(&self.default_shared));
        };
        let target = Path::new(raw_cwd);
        if let Some(host) = self
            .default_shared
            .host
            .lock()
            .expect("host link")
            .upgrade()
            && let Ok(route) = host.open_trusted_root(target)
        {
            return Ok(route);
        }
        let default_root = self
            .default_shared
            .app
            .lock()
            .expect("application lock")
            .project()
            .root()
            .to_path_buf();
        if same_canonical_path(&default_root, target) {
            return Ok(Arc::clone(&self.default_shared));
        }
        Err(ClientError::Backend(
            "requested workspace is not trusted or mounted in CLAT host".to_owned(),
        ))
    }

    fn resolve_prompt(&self, id: &str) -> Option<(Arc<ServeShared>, PromptTarget)> {
        let shared = self.session_routes.get(id)?.as_ref()?.clone();
        let target = match self.session_aliases.lock().expect("aliases").get(id) {
            Some(alias) if !Arc::ptr_eq(&alias.shared, &shared) => return None,
            Some(alias) => match &alias.materialized_id {
                Some(real) => PromptTarget::Existing(real.clone()),
                None => PromptTarget::Pending(alias.generation),
            },
            None => PromptTarget::Existing(id.to_owned()),
        };
        Some((shared, target))
    }

    fn refused(
        &self,
        emit: &mut dyn FnMut(TurnStreamEvent),
        key: &str,
    ) -> Result<String, ClientError> {
        // 返回终态，避免只发 RPC 错误导致云端一直等待。
        emit(TurnStreamEvent::TextDelta(
            self.locale.current().text(key).to_owned(),
        ));
        Ok("cancelled".into())
    }

    pub(super) fn route_for_session(&self, session_id: &str) -> Option<Arc<ServeShared>> {
        self.session_routes.get(session_id)?.clone()
    }

    pub(super) fn track_session_route(&mut self, session_id: String, shared: Arc<ServeShared>) {
        // prompt 只有会话编号。若两个不同工作区声明同一编号，禁止后来的目录覆盖原路由。
        self.session_routes
            .entry(session_id)
            .and_modify(|route| {
                if route
                    .as_ref()
                    .is_some_and(|existing| !Arc::ptr_eq(existing, &shared))
                {
                    *route = None;
                }
            })
            .or_insert(Some(shared));
        self.default_shared
            .atlink_mapped_chats
            .store(self.session_routes.len(), Ordering::Release);
    }

    fn record_session(&mut self, id: &str, real_id: String, shared: &Arc<ServeShared>) {
        self.track_session_route(real_id.clone(), Arc::clone(shared));
        if let Some(alias) = self.session_aliases.lock().expect("aliases").get_mut(id)
            && Arc::ptr_eq(&alias.shared, shared)
        {
            alias.materialized_id = Some(real_id);
        }
    }

    fn bind_or_open_session(
        &mut self,
        shared: &Arc<ServeShared>,
        requested_id: Option<&str>,
        force_new: bool,
    ) -> Result<String, ClientError> {
        if requested_id.is_some_and(private_session) {
            return Err(ClientError::Backend("private_session".into()));
        }
        let needs_switch = force_new || requested_id.is_some_and(|id| !id.is_empty());
        if needs_switch && shared.has_running_work() {
            return Err(ClientError::Backend(
                "CLAT workspace is busy running a turn; stop or wait before switching sessions"
                    .to_owned(),
            ));
        }
        let (session_id, fresh_alias) = {
            let mut app = shared.app.lock().expect("application lock");
            if let Some(target_id) = requested_id.filter(|id| !id.is_empty()) {
                let current_matches = app
                    .current_session_id()
                    .is_some_and(|cur| cur.as_str() == target_id);
                if !current_matches {
                    app.switch_session(SessionId::new(target_id.to_owned()))
                        .map_err(|error| ClientError::Backend(error.to_string()))?;
                    shared.advance_selection_generation();
                }
                (target_id.to_owned(), None)
            } else if !force_new && let Some(current) = app.current_session_id() {
                // 默认首次接入：承接电脑 CLAT 当前会话，实现电脑 ↔ 手机同会话无缝续聊。
                if private_session(current.as_str()) {
                    return Err(ClientError::Backend("private_session".into()));
                }
                (current.as_str().to_owned(), None)
            } else {
                app.new_session()
                    .map_err(|error| ClientError::Backend(error.to_string()))?;
                shared.advance_selection_generation();
                match app.current_session_id() {
                    Some(id) => (id.as_str().to_owned(), None),
                    None => (
                        format!("clat-{}", uuid::Uuid::new_v4()),
                        Some(shared.selection_generation()),
                    ),
                }
            }
        };
        let mut aliases = self.session_aliases.lock().expect("aliases");
        aliases.retain(|id, alias| {
            if alias.materialized_id.is_none() && Arc::ptr_eq(&alias.shared, shared) {
                self.session_routes.remove(id);
                return false;
            }
            true
        });
        if let Some(generation) = fresh_alias {
            aliases.insert(
                session_id.clone(),
                SessionAlias {
                    shared: Arc::clone(shared),
                    materialized_id: None,
                    generation,
                },
            );
        }
        drop(aliases);
        self.track_session_route(session_id.clone(), Arc::clone(shared));
        Ok(session_id)
    }
}

impl AgentBackend for ClatAtlinkBackend {
    fn control_handle(&self) -> Option<Arc<dyn atlink_client::backend::ControlHandle>> {
        Some(Arc::new(super::briefing::Control(
            self.default_shared.clone(),
            self.session_aliases.clone(),
        )))
    }
    fn cancel_handle(&self) -> Arc<dyn CancelHandle> {
        Arc::clone(&self.cancel_handle) as Arc<dyn CancelHandle>
    }

    fn initialize(&mut self, _params: Value) -> Result<Value, ClientError> {
        let app = self.default_shared.app.lock().expect("application lock");
        let policy = app.atlink_policy().ok();
        let away = policy.is_some_and(|p| !p.strict_zero_hub_tcb);
        let memory = policy.is_some_and(|p| p.remote_memory_enabled && !p.strict_zero_hub_tcb)
            && app.builtin_available("builtin.memory");
        let library = policy.is_some_and(|p| !p.strict_zero_hub_tcb);
        let skills = library && app.builtin_available("builtin.skills");
        let connectors = library && app.builtin_available("builtin.mcp_adapter");
        Ok(json!({
            "protocolVersion": 1,
            "agentInfo": {
                "name": "clat",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "agentCapabilities": {
                "loadSession": true,
                "mcpCapabilities": { "http": false },
                "_meta": {
                    CAP_ACTIVITY_PUBLISH: true,
                    CAP_AWAY: away,
                    CAP_ATTACHMENTS: library,
                    CAP_BRIEFINGS_FOLLOWUP:true,
                    CAP_SESSION_HISTORY: library && app.builtin_available("builtin.history"),
                    CAP_MEMORY: memory,
                    CAP_SKILLS: skills,
                    CAP_CONNECTORS: connectors,
                    CAP_SCHEDULES_DRAFT:app.builtin_available("builtin.scheduler"),
                    CAP_DELIVERY_FINALIZED: true,
                    CAP_FRAME_CHUNK: true,
                    CAP_SESSION_RESUME: true,
                    CAP_PROJECTS_LIST: true,
                    CAP_SESSIONS_LIST: true,
                }
            }
        }))
    }

    fn create_session(&mut self, params: Value) -> Result<Value, ClientError> {
        let cwd = session_cwd(&params)?;
        let force_new = params
            .pointer("/_meta/cn.at~1forceNewSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let shared = self.resolve_route_for_cwd(cwd)?;
        let session_id = self.bind_or_open_session(&shared, None, force_new)?;
        Ok(json!({ "sessionId": session_id }))
    }

    fn load_or_resume_session(
        &mut self,
        _method: &str,
        params: Value,
    ) -> Result<Value, ClientError> {
        let cwd = session_cwd(&params)?;
        let id = params["sessionId"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| ClientError::Backend("missing_session".into()))?;
        let shared = self.resolve_route_for_cwd(cwd)?;
        let alias = self
            .session_aliases
            .lock()
            .expect("aliases")
            .get(id)
            .cloned();
        let target = match alias {
            None => id.to_owned(),
            Some(alias) => {
                if !Arc::ptr_eq(&alias.shared, &shared) || self.route_for_session(id).is_none() {
                    return Err(ClientError::Backend("invalid_session_route".into()));
                }
                match alias.materialized_id {
                    Some(real) => real,
                    None => {
                        if shared.has_running_work() {
                            return Err(ClientError::Backend("workspace_busy".into()));
                        }
                        let mut app = shared.app.lock().expect("application lock");
                        PromptTarget::Pending(alias.generation).select(&mut app, &shared)?;
                        return Ok(json!({"sessionId":id}));
                    }
                }
            }
        };
        self.bind_or_open_session(&shared, Some(&target), false)?;
        Ok(json!({"sessionId":id}))
    }

    fn list_sessions(&mut self, cwd: &str) -> Result<Option<Vec<SessionMetadata>>, ClientError> {
        let shared = self.resolve_route_for_cwd(Some(cwd))?;
        let app = shared.app.lock().expect("application lock");
        let current_id = app.current_session_id().map(|id| id.as_str().to_owned());
        let mut sessions = app
            .list_sessions()
            .map_err(|error| ClientError::Backend(error.to_string()))?;
        sessions.retain(|s| !s.archived && !private_session(s.id.as_str()));
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_activity_ms));
        // 最近恢复的旧会话可能不在最新 30 项中，仍须让手机确认它的路由。
        if let Some(index) = sessions
            .iter()
            .position(|s| Some(s.id.as_str()) == current_id.as_deref())
            && index >= 30
        {
            sessions.swap(29, index);
        }
        sessions.truncate(30);
        let metadata: Vec<SessionMetadata> = sessions
            .into_iter()
            .map(|s| {
                let sid = s.id.as_str().to_owned();
                SessionMetadata {
                    is_active: current_id.as_deref() == Some(sid.as_str()),
                    session_id: sid,
                    title: s.title,
                    last_activity_ms: s.last_activity_ms,
                    turns: s.turns,
                }
            })
            .collect();
        for session in &metadata {
            self.track_session_route(session.session_id.clone(), Arc::clone(&shared));
        }
        Ok(Some(metadata))
    }

    fn run_prompt(
        &mut self,
        params: Value,
        emit_event: &mut dyn FnMut(TurnStreamEvent),
        request_permission: PermissionRequester<'_>,
    ) -> Result<String, ClientError> {
        if params["_meta"].get(CAP_BRIEFINGS_FOLLOWUP).is_some() {
            return self.run_briefing(&params, emit_event);
        }
        let session_id = params["sessionId"].as_str().unwrap_or_default();
        let Some((shared, target)) = self.resolve_prompt(session_id) else {
            return self.refused(emit_event, "atlink.session_unavailable");
        };
        let delivery_id = extract_delivery_id(&params);
        let prompt_text = extract_prompt_text(&params)?;
        let rpc_id = format!("atlink-{delivery_id}");
        let cancel = self.cancel_handle.clone();
        let turn = cancel.begin(session_id);
        match claim_run_slot_with_wait(&shared, &rpc_id, emit_event, &turn) {
            Ok(true) => (),
            Ok(false) => return Ok("cancelled".into()),
            Err(_) => return self.refused(emit_event, "atlink.workspace_busy"),
        }
        let (bridge_tx, bridge_rx) = mpsc::channel();
        let (completion_tx, completion_rx) = mpsc::channel();

        let input = crate::application::remote_attachments::receive(
            &shared.app,
            &params,
            prompt_text,
            &delivery_id,
        );
        let input = match input {
            Ok(input) => input,
            Err(_) => {
                shared.release_run_claim();
                return self.refused(emit_event, "atlink.attachment_unavailable");
            }
        };
        #[cfg(test)]
        if let Some(hook) = self.before_start.take() {
            hook();
        }
        let started = start_clat_run(
            &shared,
            session_id,
            target,
            &turn,
            input.message,
            self.locale.clone(),
            bridge_tx,
            self.local_perm_tx.clone(),
            completion_tx,
        );
        let (handle, actual_session_id) = match started {
            Ok(pair) => pair,
            Err(_) => {
                shared.release_run_claim();
                if turn.cancelled() {
                    return Ok("cancelled".into());
                }
                return self.refused(emit_event, "atlink.session_unavailable");
            }
        };
        turn.attach(&handle);
        if let Some(real_id) = actual_session_id {
            self.record_session(session_id, real_id, &shared);
        }
        let run_result = pump_run_until_settled(
            &bridge_rx,
            &completion_rx,
            &turn,
            emit_event,
            request_permission,
        );
        let stop_reason = finish_remote(&turn, &run_result, emit_event);
        shared.settle_run_result(&rpc_id, handle, run_result);
        stop_reason
    }
}

#[allow(clippy::too_many_arguments)]
fn start_clat_run(
    shared: &Arc<ServeShared>,
    session_id: &str,
    target: PromptTarget,
    turn: &RemoteTurn<'_>,
    message: PendingMessage,
    locale: RemoteLocale,
    bridge_tx: mpsc::Sender<BridgeEvent>,
    local_perm_tx: mpsc::Sender<LocalPermissionCommand>,
    completion: mpsc::Sender<crate::ApplicationRunResult>,
) -> Result<(crate::RunHandle, Option<String>), ClientError> {
    let sink = AtlinkDualSink::new(
        Arc::clone(shared),
        session_id.to_owned(),
        locale.clone(),
        bridge_tx.clone(),
    );
    let approver = Arc::new(AtlinkDualApprover::new(
        Arc::clone(shared),
        session_id.to_owned(),
        locale,
        bridge_tx,
        local_perm_tx,
    ));
    let mut app = shared.app.lock().expect("application lock");
    if turn.cancelled() {
        return Err(ClientError::Backend("cancelled".into()));
    }
    target.select(&mut app, shared)?;
    if app
        .current_session_id()
        .is_some_and(|id| private_session(id.as_str()))
    {
        return Err(ClientError::Backend("private_session".into()));
    }
    if turn.cancelled() {
        return Err(ClientError::Backend("cancelled".into()));
    }
    let handle = app
        .start_run(ApplicationRunRequest {
            message,
            approver,
            asker: None,
            events: Box::new(sink),
            completion,
        })
        .map_err(|error| ClientError::Backend(error.to_string()))?;
    shared.publish_run_boundary(&handle);
    let actual_session_id = handle.session_id().map(|id| id.as_str().to_owned());
    Ok((handle, actual_session_id))
}

pub(super) fn claim_run_slot_with_wait(
    shared: &ServeShared,
    rpc_id: &str,
    emit_event: &mut dyn FnMut(TurnStreamEvent),
    turn: &RemoteTurn<'_>,
) -> Result<bool, ClientError> {
    let deadline = Instant::now() + BUSY_WAIT_LIMIT;
    let mut last_beat = Instant::now();
    loop {
        if turn.cancelled() {
            return Ok(false);
        }
        if shared.try_claim_run(rpc_id, now_ms()) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Err(ClientError::Backend(
                "CLAT host is busy executing another turn".to_owned(),
            ));
        }
        if last_beat.elapsed() >= HEARTBEAT_INTERVAL {
            emit_event(TurnStreamEvent::Heartbeat);
            last_beat = Instant::now();
        }
        std::thread::sleep(PUMP_POLL_INTERVAL);
    }
}

fn pump_run_until_settled(
    bridge_rx: &mpsc::Receiver<BridgeEvent>,
    completion_rx: &mpsc::Receiver<crate::ApplicationRunResult>,
    turn: &RemoteTurn<'_>,
    emit_event: &mut dyn FnMut(TurnStreamEvent),
    request_permission: PermissionRequester<'_>,
) -> Option<crate::ApplicationRunResult> {
    let mut last_beat = Instant::now();
    loop {
        while let Ok(msg) = bridge_rx.try_recv() {
            dispatch_bridge_event(msg, turn, emit_event, request_permission);
            last_beat = Instant::now();
        }
        match completion_rx.try_recv() {
            Ok(result) => {
                while let Ok(msg) = bridge_rx.try_recv() {
                    dispatch_bridge_event(msg, turn, emit_event, request_permission);
                }
                return Some(result);
            }
            Err(mpsc::TryRecvError::Disconnected) => return None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        match bridge_rx.recv_timeout(PUMP_POLL_INTERVAL) {
            Ok(msg) => {
                dispatch_bridge_event(msg, turn, emit_event, request_permission);
                last_beat = Instant::now();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if last_beat.elapsed() >= HEARTBEAT_INTERVAL {
                    emit_event(TurnStreamEvent::Heartbeat);
                    last_beat = Instant::now();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return completion_rx.recv().ok(),
        }
    }
}

fn dispatch_bridge_event(
    msg: BridgeEvent,
    turn: &RemoteTurn<'_>,
    emit_event: &mut dyn FnMut(TurnStreamEvent),
    request_permission: PermissionRequester<'_>,
) {
    if turn.cancelled() {
        // 丢弃待审批消息会关闭回复通道，审批端按拒绝处理。
        return;
    }
    match msg {
        BridgeEvent::Stream(event) => emit_event(event),
        BridgeEvent::Permission { request, reply_tx } => {
            let outcome = request_permission(request);
            let _ = reply_tx.send(outcome);
        }
    }
}

pub(super) fn finish_remote(
    turn: &RemoteTurn<'_>,
    result: &Option<crate::ApplicationRunResult>,
    emit: &mut dyn FnMut(TurnStreamEvent),
) -> Result<String, ClientError> {
    if turn.cancelled() {
        return Ok("cancelled".into());
    }
    if let Some(Ok(done)) = result
        && !done.cancelled
        && !done.output.is_empty()
    {
        emit(TurnStreamEvent::TextDelta(crate::redact::redact_secrets(
            &done.output,
        )));
    }
    classify_stop_reason(result)
}

fn classify_stop_reason(
    result: &Option<crate::ApplicationRunResult>,
) -> Result<String, ClientError> {
    match result {
        Some(Ok(done)) if done.cancelled => Ok("cancelled".to_owned()),
        Some(Ok(_)) => Ok("end_turn".to_owned()),
        Some(Err(failure)) => Err(ClientError::Backend(crate::redact::redact_secrets(
            &failure.error,
        ))),
        None => Err(ClientError::Backend(
            "CLAT run worker exited without a result".to_owned(),
        )),
    }
}

fn extract_delivery_id(params: &Value) -> String {
    params
        .pointer("/_meta/cn.at~1deliveryId")
        .or_else(|| params.get("deliveryId"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string())
}

fn session_cwd(params: &Value) -> Result<Option<&str>, ClientError> {
    params
        .get("cwd")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| ClientError::Backend("invalid_project".into()))
        })
        .transpose()
}

pub(super) fn extract_prompt_text(params: &Value) -> Result<String, ClientError> {
    let invalid = || ClientError::Backend("invalid text prompt".into());
    let text = if let Some(prompt) = params.get("prompt") {
        let mut parts = Vec::new();
        for block in prompt.as_array().ok_or_else(invalid)? {
            if block["type"] != "text" {
                return Err(invalid());
            }
            parts.push(block["text"].as_str().ok_or_else(invalid)?);
        }
        parts.join("\n")
    } else {
        params["text"].as_str().ok_or_else(invalid)?.to_owned()
    };
    if text.trim().is_empty() {
        return Err(invalid());
    }
    Ok(text)
}

pub(super) fn same_canonical_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    let left_canon = std::fs::canonicalize(left).unwrap_or_else(|_| PathBuf::from(left));
    let right_canon = std::fs::canonicalize(right).unwrap_or_else(|_| PathBuf::from(right));
    left_canon == right_canon
}

pub(super) fn private_session(id: &str) -> bool {
    id.starts_with("briefing-") || id.starts_with("schedule-")
}
