//! Read the exact approved report again at both prepare and execution admission.
use super::schedules::{schedule_error, schedule_message};
use super::target_run::{AutomaticSource, TargetRunRequest};
use super::*;
use atlink_client::storage::activity::ActivityOutcome;
use atlink_core::{OutboundScrubber, wire::ext::*};

struct VerifiedReport {
    session: SessionId,
    rule: Rule,
    body: String,
}
fn denied() -> ApplicationError {
    schedule_message("publication_changed")
}

impl TrustedProjectApplication {
    fn verified_report(
        &self,
        t: &FollowupTarget,
        scrub: &OutboundScrubber,
    ) -> Result<VerifiedReport, ApplicationError> {
        if !t.valid() {
            return Err(denied());
        }
        let service = self.scheduler_service()?;
        let doc = service.publication_snapshot().map_err(schedule_error)?;
        let (ledger, target) = service.publication_ledger().map_err(schedule_error)?;
        let (i, d) = doc
            .followup_source(&ledger, &target, t)
            .ok_or_else(denied)?;
        let b = doc
            .binding(&i.rule_id)
            .filter(|b| {
                b.publish_auth_epoch == i.epoch
                    && b.enabled()
                    && b.allow_followup
                    && b.publish_mode == PublishMode::WithBody
                    && b.project_id == t.project_id
                    && b.project == self.schedule_project()
            })
            .ok_or_else(denied)?;
        self.schedule_scope(&d.scope.session)?;
        if !b.matches(&target)
            || ledger
                .activity_fence(&target, &b.schedule_id)
                .map_err(|_| denied())?
                .0
                > i.epoch
        {
            return Err(denied());
        }
        let (ActivityOutcome::Accepted(receipt), _) = ledger
            .publication_outcome(&target, &b.schedule_id, i.epoch, &d.id)
            .map_err(|_| denied())?
            .ok_or_else(denied)?
        else {
            return Err(denied());
        };
        if receipt["briefingId"] != t.briefing_id
            || receipt["contentSha256"] != t.content_sha256
            || i.content_sha256.as_ref() != Some(&t.content_sha256)
        {
            return Err(denied());
        }
        let body = self.automatic_terminal(&d, true)?.1.ok_or_else(denied)?;
        let payload = b
            .payload(&d, &i, scrub, || Some(body.clone()))
            .ok_or_else(denied)?;
        if canonical_activity_digest(&payload) != t.content_sha256 {
            return Err(denied());
        }
        let identity =
            crate::scheduler::digest(&(&target.hub_url, &target.agent_id, &target.hub_user_id, t));
        let session = SessionId::new(format!("briefing-{identity}"));
        let rule = self.schedule_rule(&i.rule_id)?;
        Ok(VerifiedReport {
            session,
            rule,
            body,
        })
    }

    pub(crate) fn prepare_briefing(
        &self,
        t: &FollowupTarget,
        scrub: &OutboundScrubber,
    ) -> Result<String, ApplicationError> {
        let report = self.verified_report(t, scrub)?;
        let id = report.session;
        match self.list_sessions()?.iter().find(|s| s.id == id) {
            Some(s) if s.archived => return Err(denied()),
            Some(_) => {}
            None => self
                .sessions
                .create_detached(&self.session_key(&id))
                .map_err(session_error)?,
        }
        Ok(id.to_string())
    }

    pub(crate) fn start_briefing(
        &mut self,
        t: &FollowupTarget,
        scrub: &OutboundScrubber,
        id: &str,
        message: crate::message::PendingMessage,
        request: AutomaticRequest,
    ) -> Result<RunHandle, ApplicationError> {
        let report = self.verified_report(t, scrub)?;
        if report.session.as_str() != id
            || self.current_session_id().as_ref() == Some(&report.session)
        {
            return Err(denied());
        }
        let (config, credentials) = self.resolve_automatic_model(&report.rule)?;
        self.start_target_run(TargetRunRequest {
            session: report.session,
            config,
            credentials,
            message,
            timeout: std::time::Duration::from_secs(u64::from(report.rule.spec.budget.run_seconds)),
            web_budget: request.web_budget,
            meter: request.meter,
            approver: request.approver,
            asker: request.asker,
            source: AutomaticSource::Briefing {
                source_event_id: t.source_event_id.clone(),
                body: report.body,
            },
            completion: request.completion,
            events: request.events,
        })
    }
}
