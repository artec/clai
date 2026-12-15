//! Only the local host surface can propose and confirm a recipient.
use super::schedules::{schedule_error, schedule_message};
use super::*;
use crate::scheduler::publication::Binding;
use atlink_core::{OutboundScrubber, wire::ext::PublishMode};
use serde_json::json;

impl TrustedProjectApplication {
    pub(crate) fn publication_consent(
        &self,
        id: &str,
        mode: PublishMode,
        followup: bool,
        scrub: &OutboundScrubber,
        confirm: Option<&str>,
    ) -> Result<Value, ApplicationError> {
        let service = self.scheduler_service()?;
        let rule = self.schedule_rule(id)?;
        self.schedule_scope(&rule.scope.session)?;
        let (ledger, target) = service.publication_ledger().map_err(schedule_error)?;
        let fence = ledger
            .activity_fence(&target, id)
            .map_err(|_| schedule_message("publication_unavailable"))?;
        let doc = service.publication_snapshot().map_err(schedule_error)?;
        let last = doc.binding(id).map_or(0, |b| b.publish_auth_epoch);
        let b = Binding::proposal(&rule, scrub, target, mode, followup, fence, last)
            .map_err(schedule_error)?;
        let digest = crate::scheduler::digest(&b);
        if let Some(confirmation) = confirm {
            if confirmation != digest {
                return Err(schedule_message("publication_changed"));
            }
            service.publish_rule(b.clone()).map_err(schedule_error)?;
            return Ok(
                json!({"registeredLocally":true,"publishAuthEpoch":b.publish_auth_epoch,"id":id}),
            );
        }
        Ok(
            json!({"id":id,"revision":b.revision,"title":b.title,"project":b.project_alias,
            "recipient":b.target,"mode":mode,"allowFollowup":followup,"retentionDays":b.retention_days,
            "publishAuthEpoch":b.publish_auth_epoch,"expectedRevokeVersion":b.expected_revoke_version,
            "confirmation":digest}),
        )
    }
    pub(crate) fn schedule_unpublish(&self, id: &str) -> Result<(), ApplicationError> {
        self.scheduler_service()?
            .unpublish_rule(&self.schedule_project(), id)
            .map_err(schedule_error)
    }
    pub(crate) fn has_reserved_body(&self) -> bool {
        let Ok(service) = self.scheduler_service() else {
            return false;
        };
        let Ok(doc) = service.publication_snapshot() else {
            return false;
        };
        doc.publications.iter().any(|i| {
            i.state == crate::scheduler::publication::PublicationState::Reserved
                && doc.binding(&i.rule_id).is_some_and(|b| {
                    b.project == self.schedule_project() && b.publish_mode == PublishMode::WithBody
                })
        })
    }
    pub(super) fn requires_publication_body(&self, id: &str) -> Result<bool, ApplicationError> {
        let doc = self
            .scheduler_service()?
            .publication_snapshot()
            .map_err(schedule_error)?;
        Ok(doc
            .publications
            .iter()
            .find(|i| i.delivery_id == id)
            .and_then(|i| doc.binding(&i.rule_id))
            .is_some_and(|b| b.publish_mode == PublishMode::WithBody))
    }
    pub(crate) fn publication_action(
        &self,
        delivery: &str,
        id: &str,
        resolution: Option<atlink_core::wire::ext::ActionResolution>,
    ) -> Result<(), ApplicationError> {
        self.scheduler_service()?
            .publication_action(&self.schedule_project(), delivery, id, resolution)
            .map_err(schedule_error)
    }
    pub(crate) fn publication_work(&self) -> Result<bool, ApplicationError> {
        let doc = self
            .scheduler_service()?
            .publication_snapshot()
            .map_err(schedule_error)?;
        let project = self.schedule_project();
        Ok(doc
            .remote_drafts
            .iter()
            .any(|o| o.scope.project == project && o.pending.is_some())
            || doc.atlink_schedule_publish_bindings.iter().any(|b| {
                b.project == project
                    && (b.pending()
                        || doc
                            .publications
                            .iter()
                            .any(|i| i.rule_id == b.schedule_id && i.needs_sync()))
            }))
    }
    pub(crate) fn sync_publications(
        &self,
        scrub: &OutboundScrubber,
    ) -> Result<(), ApplicationError> {
        let service = self.scheduler_service()?;
        let doc = service.publication_snapshot().map_err(schedule_error)?;
        let project = self.schedule_project();
        let mut error = None;
        for origin in doc
            .remote_drafts
            .iter()
            .filter(|o| o.scope.project == project && o.pending.is_some())
        {
            if let Err(e) = self.recover_remote_draft(scrub, origin) {
                error = Some(e);
            }
        }
        if !doc
            .atlink_schedule_publish_bindings
            .iter()
            .any(|b| b.project == project)
        {
            return error.map_or(Ok(()), Err);
        }
        let (mut ledger, target) = service.publication_ledger().map_err(schedule_error)?;
        for b in doc
            .atlink_schedule_publish_bindings
            .iter()
            .filter(|b| b.project == project && b.matches(&target))
        {
            if let Err(e) = service.sync_grant(&mut ledger, b) {
                error = Some(schedule_error(e));
                continue;
            }
            if !b.enabled() || !self.control.is_project_trusted(&self.canonical_root) {
                continue;
            }
            let path = scrub
                .path_mapper()
                .virtual_to_host(&format!("/@at-project/{}", b.project_id));
            if !path.is_ok_and(|p| {
                std::fs::canonicalize(p).is_ok_and(|root| root == self.canonical_root)
            }) {
                continue;
            }
            for i in doc
                .publications
                .iter()
                .filter(|i| i.rule_id == b.schedule_id && i.needs_sync())
            {
                if !i.actions.is_empty() {
                    if let Err(e) = service.sync_actions(&mut ledger, b, i) {
                        error = Some(schedule_error(e));
                    }
                    continue;
                }
                let Some(d) = doc.deliveries.iter().find(|d| d.id == i.delivery_id) else {
                    continue;
                };
                if let Err(e) = service.sync_event(&mut ledger, b, i, d, scrub, || {
                    self.automatic_terminal(d, true).ok()?.1
                }) {
                    error = Some(schedule_error(e));
                }
            }
        }
        error.map_or(Ok(()), Err)
    }
}
