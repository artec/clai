use super::backend::*;
use super::link;
use crate::serve::state::ServeShared;
use atlink_client::backend::ControlHandle;
use atlink_client::{ClientError, TurnStreamEvent};
use atlink_core::OutboundScrubber;
use atlink_core::wire::ext::*;
use serde_json::{Value, json};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, mpsc};
use std::time::Duration;

pub(super) struct Control(pub Arc<ServeShared>, pub HistoryAliases);
type Error = (i64, &'static str);
const DENIED: Error = (403, "followup_not_authorized");
impl Control {
    fn library(
        &self,
        auth: &atlink_client::backend::ScheduleAuthority,
        method: &str,
        params: Value,
        skills: bool,
    ) -> Result<Value, Error> {
        let deny = if skills {
            (403, "skill_denied")
        } else {
            (403, "connector_denied")
        };
        let invalid = if skills {
            (400, "invalid_skill")
        } else {
            (400, "invalid_connector")
        };
        if !auth.live() || !self.library_open(skills) {
            return Err(if auth.live() {
                (-32601, "unsupported_capability")
            } else {
                deny
            });
        }
        if params.get("projectId").is_none() {
            let scrub = self.scrubber().map_err(|_| deny)?;
            return Ok(json!({ "projects": scrub.path_mapper().list_virtual_projects() }));
        }
        let project = params["projectId"].as_str().ok_or(invalid)?.to_owned();
        let scrub = self.scrubber().map_err(|_| deny)?;
        let (shared, _) = self.project(&project, scrub).map_err(|_| deny)?;
        let app = shared.app.lock().expect("app");
        if !app.atlink_control_is_current(auth) {
            return Err(deny);
        }
        if skills {
            app.remote_skills(true, method, &params)
        } else {
            app.remote_connectors(true, method, &params)
        }
    }

    fn library_open(&self, skills: bool) -> bool {
        let app = self.0.app.lock().expect("app");
        let open = app
            .atlink_policy()
            .is_ok_and(|policy| !policy.strict_zero_hub_tcb);
        let builtin = if skills {
            "builtin.skills"
        } else {
            "builtin.mcp_adapter"
        };
        open && app.builtin_available(builtin)
    }

    fn route(&self, t: &FollowupTarget) -> Result<(Arc<ServeShared>, OutboundScrubber), Error> {
        if !t.valid() {
            return Err(DENIED);
        }
        let scrub = self.scrubber()?;
        self.project(&t.project_id, scrub)
    }
    fn scrubber(&self) -> Result<OutboundScrubber, Error> {
        let policy = self
            .0
            .app
            .lock()
            .expect("app")
            .atlink_policy()
            .map_err(|_| DENIED)?;
        link::build_scrubber(&self.0, policy).map_err(|_| DENIED)
    }
    fn project(
        &self,
        project_id: &str,
        scrub: OutboundScrubber,
    ) -> Result<(Arc<ServeShared>, OutboundScrubber), Error> {
        let mapper = scrub.path_mapper();
        if !mapper
            .list_virtual_projects()
            .iter()
            .any(|p| p.project_id == project_id)
        {
            return Err(DENIED);
        }
        let root = mapper
            .virtual_to_host(&format!("/@at-project/{project_id}"))
            .map_err(|_| DENIED)?;
        let path = std::path::Path::new(&root);
        let host = self.0.host.lock().expect("host").upgrade();
        let shared = if let Some(host) = host {
            host.open_trusted_root(path).map_err(|_| DENIED)?
        } else if same_canonical_path(self.0.app.lock().expect("app").project().root(), path) {
            self.0.clone()
        } else {
            return Err(DENIED);
        };
        Ok((shared, scrub))
    }
}
impl ControlHandle for Control {
    fn away(
        &self,
        auth: &atlink_client::backend::ScheduleAuthority,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        let deny = (403, "away_denied");
        if !auth.live()
            || !away_method(method)
            || !self
                .0
                .app
                .lock()
                .expect("app")
                .atlink_policy()
                .is_ok_and(|p| !p.strict_zero_hub_tcb)
        {
            return Err(deny);
        }
        let scrub = self.scrubber().map_err(|_| deny)?;
        let (id, change) = if method == AWAY_GET {
            let query: AwayQuery = serde_json::from_value(params).map_err(|_| deny)?;
            let Some(id) = query.project_id else {
                return Ok(json!({"projects":scrub.path_mapper().list_virtual_projects()}));
            };
            (id, None)
        } else {
            let c: AwayChange = serde_json::from_value(params).map_err(|_| deny)?;
            (c.project_id.clone(), Some(c))
        };
        let (shared, _) = self.project(&id, scrub).map_err(|_| deny)?;
        let app = shared.app.lock().expect("app");
        if !app.atlink_control_is_current(auth) {
            return Err(deny);
        }
        shared.atlink_away.control(auth, &id, change)
    }

    fn history(
        &self,
        auth: &atlink_client::backend::ScheduleAuthority,
        query: HistoryRequest,
    ) -> Result<HistoryPage, Error> {
        let denied = (403, "history_denied");
        if !auth.live() || !query.valid() || private_session(&query.session_id) {
            return Err(denied);
        }
        let allowed = |shared: &ServeShared| {
            let app = shared.app.lock().expect("app");
            app.atlink_control_is_current(auth)
                && app.atlink_policy().is_ok_and(|p| p.remote_history_enabled)
                && app.builtin_available("builtin.history")
        };
        if !allowed(&self.0) {
            return Err(denied);
        }
        let (shared, _) = self.project(&query.project_id, self.scrubber()?)?;
        // 与发消息共用别名表。释放表锁后再访问应用，避免与首次写入互锁。
        let alias = self
            .1
            .lock()
            .expect("aliases")
            .get(&query.session_id)
            .cloned();
        let id = match alias {
            None => query.session_id.clone(),
            Some(a) if !Arc::ptr_eq(&shared, &a.shared) => return Err(denied),
            Some(a) => match a.materialized_id {
                Some(real) => real,
                None if allowed(&shared)
                    && a.generation == shared.selection_generation()
                    && shared
                        .app
                        .lock()
                        .expect("app")
                        .current_session_id()
                        .is_none() =>
                {
                    return Ok(HistoryPage {
                        project_id: query.project_id,
                        session_id: query.session_id,
                        turns: vec![],
                        next_before_seq: None,
                    });
                }
                None => return Err(denied),
            },
        };
        let visible = || {
            allowed(&shared)
                && !private_session(&id)
                && shared
                    .app
                    .lock()
                    .expect("app")
                    .list_sessions()
                    .is_ok_and(|rows| rows.iter().any(|s| !s.archived && s.id.as_str() == id))
        };
        if !visible() {
            return Err(denied);
        }
        let reader = shared.app.lock().expect("app").history_reader();
        let page = reader
            .remote_history(&query, &id)
            .map_err(|_| (409, "history_unavailable"))?;
        if !visible() || !allowed(&self.0) {
            return Err(denied);
        }
        Ok(page)
    }

    fn memory(
        &self,
        auth: &atlink_client::backend::ScheduleAuthority,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        let deny = (403, "memory_denied");
        if !auth.live()
            || !memory_method(method)
            || !self.0.app.lock().expect("app").atlink_memory_allowed(auth)
        {
            return Err(deny);
        }
        let scrub = self.scrubber().map_err(|_| deny)?;
        if method == MEMORY_LIST && params.get("projectId").is_none() {
            let query: MemoryListRequest =
                serde_json::from_value(params).map_err(|_| (400, "invalid_memory"))?;
            if !query.valid() {
                return Err((400, "invalid_memory"));
            }
            return Ok(json!({
                "projects": scrub.path_mapper().list_virtual_projects(),
                "remoteMemoryEnabled": true,
            }));
        }
        let project = params["projectId"]
            .as_str()
            .ok_or((400, "invalid_memory"))?
            .to_owned();
        let (shared, scrub) = self.project(&project, scrub).map_err(|_| deny)?;
        let app = shared.app.lock().expect("app");
        app.remote_memory(auth, &project, method, params, &scrub)
    }

    fn skills(
        &self,
        auth: &atlink_client::backend::ScheduleAuthority,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        self.library(auth, method, params, true)
    }

    fn connectors(
        &self,
        auth: &atlink_client::backend::ScheduleAuthority,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        self.library(auth, method, params, false)
    }

    fn schedule(
        &self,
        auth: &atlink_client::backend::ScheduleAuthority,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        let deny = (403, "draft_denied");
        if !auth.live() || !schedule_method(method) {
            return Err(deny);
        }
        let scrub = self.scrubber().map_err(|_| deny)?;
        if method == SCHEDULE_LIST && params.get("projectId").is_none() {
            let _: ScheduleList = serde_json::from_value(params).map_err(|_| deny)?;
            return Ok(json!({"projects":scrub.path_mapper().list_virtual_projects()}));
        }
        let project = params["projectId"].as_str().ok_or(deny)?.to_owned();
        let (shared, scrub) = self.project(&project, scrub).map_err(|_| deny)?;
        let app = shared.app.lock().expect("app");
        app.remote_schedules(auth, &project, method, params, &scrub)
    }

    fn request(&self, method: &str, params: Value) -> Result<Value, Error> {
        if method != PREPARE_FOLLOWUP {
            return Err((-32601, "method_not_found"));
        }
        let t = serde_json::from_value(params).map_err(|_| DENIED)?;
        let (shared, scrub) = self.route(&t)?;
        let id = shared
            .app
            .lock()
            .expect("app")
            .prepare_briefing(&t, &scrub)
            .map_err(|_| DENIED)?;
        Ok(json!({"followupSessionId":id}))
    }
}

fn denied() -> ClientError {
    ClientError::Backend("followup_not_authorized".to_owned())
}
impl ClatAtlinkBackend {
    pub(super) fn run_briefing(
        &mut self,
        params: &Value,
        emit: &mut dyn FnMut(TurnStreamEvent),
    ) -> Result<String, ClientError> {
        let t = serde_json::from_value(params["_meta"][CAP_BRIEFINGS_FOLLOWUP].clone())
            .map_err(|_| denied())?;
        let id = params["sessionId"].as_str().ok_or_else(denied)?;
        let delivery = params["deliveryId"]
            .as_str()
            .filter(|s| valid_activity_id(s))
            .ok_or_else(denied)?;
        let text = extract_prompt_text(params)?;
        let (shared, scrub) = Control(self.default_shared.clone(), self.session_aliases.clone())
            .route(&t)
            .map_err(|_| denied())?;
        let rpc = format!("atlink-{delivery}");
        let turn = self.cancel_handle.begin(id);
        if !claim_run_slot_with_wait(&shared, &rpc, emit, &turn)? {
            return Ok("cancelled".into());
        }
        let (completion, rx) = mpsc::channel();
        let request = crate::application::AutomaticRequest {
            completion,
            events: Box::new(QuietSink),
            approver: Arc::new(crate::serve::approver::ServeApprover::new(shared.clone())),
            asker: None,
            meter: Arc::new(AtomicU64::new(u64::MAX)),
            web_budget: Arc::new(crate::web_tools::PaidCallBudget::new(0)),
        };
        let msg = crate::message::PendingMessage::from_front_end(
            text,
            Some(format!("atlink:{delivery}")),
            vec![],
        );
        let start = shared
            .app
            .lock()
            .expect("app")
            .start_briefing(&t, &scrub, id, msg, request);
        let Ok(handle) = start else {
            shared.release_run_claim();
            return Err(denied());
        };
        turn.attach(&handle);
        let result = loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(result) => break Some(result),
                Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                Err(mpsc::RecvTimeoutError::Timeout) => emit(TurnStreamEvent::Heartbeat),
            }
        };
        let _ = handle.join();
        shared.release_run_claim();
        crate::serve::inputs::settled(&shared);
        if let Some(Ok(done)) = &result
            && !done.cancelled
        {
            emit(TurnStreamEvent::TextDelta(crate::redact::redact_secrets(
                &done.output,
            )));
        }
        classify_stop_reason(&result)
    }
}
struct QuietSink;
impl crate::EventSink for QuietSink {
    fn emit(&mut self, _: crate::RunEvent) {}
}
