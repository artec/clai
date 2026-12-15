//! A device may reserve a private read-only draft. All execution authority
//! and model settings are resolved locally, outside the conversation worker.
use super::*;
use crate::scheduler::{
    self, ScheduleError, WorkSpec,
    remote::{Origin, Owner, Remote, conflict, denied},
};
use atlink_client::{BoundIdentity, LocalLedger, backend::ScheduleAuthority};
use atlink_core::{OutboundScrubber, wire::ext::*};
use serde_json::json;
type Error = (i64, &'static str);
const INVALID: Error = (400, "invalid_schedule");
const FORBIDDEN: Error = (403, "draft_denied");

pub(super) fn draft_spec(
    app: &TrustedProjectApplication,
    p: &CreateScheduleDraft,
) -> Result<WorkSpec, ScheduleError> {
    let (model, _) = scheduler::model::load(app.config.as_ref(), None)?;
    let n = if matches!(p.time, ScheduleTimeRule::OnceAt { .. }) {
        1
    } else {
        30
    };
    Ok(WorkSpec {
        title: Some(p.title.clone()),
        instruction: p.instruction.clone(),
        previous_day: p.previous_day,
        notification: None,
        trigger: Trigger::Time {
            rule: p.time.clone().into(),
        },
        budget: WorkBudget {
            max_runs: n,
            run_tokens: 100_000,
            run_seconds: 300,
            max_tokens: u64::from(n) * 100_000,
            max_seconds: u64::from(n) * 300,
            max_paid_web_calls: 0,
            run_paid_web_calls: 0,
        },
        model: scheduler::model::approved(&model, None),
    })
}

impl TrustedProjectApplication {
    fn inspect_dedicated(&self, id: &str) -> Result<bool, ScheduleError> {
        let key = self.session_key(&SessionId::new(id));
        if self.current_session_id().as_ref() == Some(&key.id) {
            return Err(conflict());
        }
        if !self.sessions.has_log(&key) {
            return Ok(false);
        }
        let mut count = 0;
        let mode = crate::permission::PermissionMode::ReadOnly.journal_value();
        self.sessions
            .query_reader()
            .visit(&key, &mut |event| {
                count += 1;
                if event.event_type != "sandbox/mode" || event.data != json!({"mode": mode}) {
                    return Err("nonempty".into());
                }
                Ok(())
            })
            .map_err(|_| conflict())?;
        if count != 1 {
            return Err(conflict());
        }
        Ok(true)
    }

    fn create_dedicated(&self, id: &str) -> Result<(), ScheduleError> {
        self.sessions
            .create_detached(&self.session_key(&SessionId::new(id)))
            .map_err(|_| conflict())
    }

    pub(super) fn recover_remote_draft(
        &self,
        scrub: &OutboundScrubber,
        origin: &Origin,
    ) -> Result<(), ApplicationError> {
        let dir = self.atlink_state_dir();
        let mapped = scrub
            .path_mapper()
            .virtual_to_host(&format!("/@at-project/{}", origin.project_id))
            .ok()
            .and_then(|path| std::fs::canonicalize(path).ok());
        let live = || {
            mapped.as_ref() == Some(&self.canonical_root)
                && self.control.is_project_trusted(&self.canonical_root)
                && BoundIdentity::load_from_dir(&dir).is_ok_and(|b| {
                    b.agent_id == origin.owner.agent_id
                        && b.hub_url == origin.owner.hub_url
                        && b.require_agent_token().is_ok()
                })
        };
        if !live() {
            return Err(super::schedules::schedule_error(conflict()));
        }
        let remote = Remote {
            owner: origin.owner.clone(),
            project: &self.schedule_project(),
            project_id: &origin.project_id,
            active_grants: &Default::default(),
            live: &live,
        };
        self.scheduler_service()?
            .recover_remote_draft(
                &remote,
                origin,
                |id| self.inspect_dedicated(id),
                |id| self.create_dedicated(id),
            )
            .map_err(super::schedules::schedule_error)
    }

    pub(crate) fn remote_schedules(
        &self,
        a: &ScheduleAuthority,
        project_id: &str,
        method: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, Error> {
        let project = self.schedule_project();
        let dir = self.atlink_state_dir();
        let identity = BoundIdentity::load_from_dir(&dir).map_err(|_| FORBIDDEN)?;
        if identity.agent_id != a.connection.agent_id
            || identity.hub_url != a.hub_url
            || identity.require_agent_token().is_err()
        {
            return Err(FORBIDDEN);
        }
        let ledger = LocalLedger::open(&dir, &identity.ledger_id).map_err(|_| FORBIDDEN)?;
        let live = || {
            a.live()
                && self.control.is_project_trusted(&self.canonical_root)
                && ledger.last_committed_lease_epoch().ok() == Some(a.connection.lease_epoch)
                && BoundIdentity::load_from_dir(&dir).is_ok_and(|b| {
                    b.agent_id == identity.agent_id
                        && b.hub_url == identity.hub_url
                        && b.require_agent_token().is_ok()
                })
        };
        let remote = Remote {
            owner: Owner {
                agent_id: identity.agent_id.clone(),
                hub_url: identity.hub_url.clone(),
            },
            project: &project,
            project_id,
            active_grants: &a.active_grants,
            live: &live,
        };
        self.apply_schedule_control(&remote, method, params, scrub)
    }
    fn apply_schedule_control(
        &self,
        remote: &Remote<'_>,
        method: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, Error> {
        let project = remote.project;
        let project_id = remote.project_id;
        remote.check().map_err(|_| FORBIDDEN)?;
        let service = self.scheduler_service().map_err(|_| FORBIDDEN)?;
        match method {
            SCHEDULE_LIST => {
                let req: ScheduleList = serde_json::from_value(params).map_err(|_| INVALID)?;
                if req.project_id.as_deref() != Some(project_id) {
                    return Err(INVALID);
                }
                let doc = service
                    .publication_snapshot()
                    .map_err(|e| e.remote_error())?;
                let rows: Vec<_> = doc
                    .rules
                    .iter()
                    .filter(|r| {
                        r.scope.project == project
                            && (remote.draft(&doc, r) || remote.shared(&doc, r))
                    })
                    .map(|r| self.schedule_summary(r, remote.draft(&doc, r), scrub))
                    .collect();
                Ok(json!({"tasks":rows}))
            }
            SCHEDULE_CREATE => {
                let p: CreateScheduleDraft = serde_json::from_value(params).map_err(|_| INVALID)?;
                let rule = service
                    .create_remote_schedule_draft(
                        remote,
                        &p,
                        || draft_spec(self, &p),
                        |id| self.inspect_dedicated(id),
                        |id| self.create_dedicated(id),
                    )
                    .map_err(|e| e.remote_error())?;
                Ok(json!({"task":self.schedule_summary(&rule,true,scrub)}))
            }
            SCHEDULE_DELETE | SCHEDULE_PAUSE => {
                let req: ScheduleMutation = serde_json::from_value(params).map_err(|_| INVALID)?;
                if req.project_id != project_id {
                    return Err(INVALID);
                }
                service
                    .remote_mutate(remote, &req.id, req.revision, method == SCHEDULE_PAUSE)
                    .map_err(|e| e.remote_error())?;
                Ok(json!({"ok":true}))
            }
            _ => Err(denied().remote_error()),
        }
    }

    fn schedule_summary(&self, r: &Rule, draft: bool, scrub: &OutboundScrubber) -> Value {
        let time = match &r.spec.trigger {
            Trigger::Time { rule } => Some(ScheduleTimeRule::from(rule.clone())),
            Trigger::Job { .. } => None,
        };
        let blocked = if !r.can_reserve() {
            Some("budget_exhausted".to_string())
        } else if draft
            && matches!(time,Some(ScheduleTimeRule::OnceAt{at_ms}) if at_ms<=scheduler::now_ms())
        {
            Some("once_expired".into())
        } else if let Err(e) = self.resolve_automatic_model(r) {
            Some(e.presentation().key)
        } else {
            r.blocked.clone()
        };
        let title = r
            .spec
            .title
            .as_deref()
            .map(|t| scrub.scrub_text(&crate::redact::redact_secrets(t)));
        let b = &r.spec.budget;
        let remaining = u64::from(b.max_runs.saturating_sub(r.used.runs))
            .min(b.max_tokens.saturating_sub(r.used.tokens) / b.run_tokens)
            .min(b.max_seconds.saturating_sub(r.used.seconds) / u64::from(b.run_seconds));
        let paid = u64::from(b.max_paid_web_calls.saturating_sub(r.used.paid_web_calls));
        let remaining = paid
            .checked_div(u64::from(b.run_paid_web_calls))
            .map(|quota| remaining.min(quota))
            .unwrap_or(remaining);
        json!({"id":r.id,"revision":r.revision,"title":title,"phase":r.phase,"time":time,
            "remainingRuns":remaining,"budget":b,"nextAtMs":r.next_at,"blocked":blocked,
            "canDelete":draft,"canPause":!draft && r.phase==RulePhase::Enabled})
    }
}
