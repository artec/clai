//! Local publication consent is separate from execution authorization.
//! The scheduler owns source facts. The transport owns retries and receipts.
use super::*;
use atlink_client::storage::activity::{ActivityOperation, ActivityOutcome, ActivityTarget};
use atlink_client::{BoundIdentity, LocalLedger};
use atlink_core::OutboundScrubber;
use atlink_core::wire::ext::*;
use std::path::Path;
mod actions;
mod queue;
mod source;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub target: ActivityTarget,
    pub project: String,
    pub project_id: String,
    pub project_alias: String,
    pub title: String,
    pub schedule_id: String,
    pub revision: u64,
    pub spec_digest: String,
    pub publish_auth_epoch: i64,
    pub expected_revoke_version: i64,
    pub publish_mode: PublishMode,
    pub allow_followup: bool,
    pub retention_days: u8,
    pub state: GrantState,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GrantState {
    Registering,
    Active,
    Revoking,
    Stopped,
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intent {
    pub delivery_id: String,
    pub rule_id: String,
    pub epoch: i64,
    pub state: PublicationState,
    pub local_full_body_sha256: Option<String>,
    pub content_sha256: Option<String>,
    pub briefing_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<actions::Action>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PublicationState {
    Reserved,
    Ready,
    Queued,
    Accepted,
    Unrecoverable,
    Rejected,
    Overflow,
}

pub(crate) struct Proof<'a> {
    pub raw: String,
    pub scrub: &'a OutboundScrubber,
}

impl Binding {
    pub fn enabled(&self) -> bool {
        matches!(self.state, GrantState::Registering | GrantState::Active)
    }
    pub fn pending(&self) -> bool {
        matches!(self.state, GrantState::Registering | GrantState::Revoking)
    }
    pub fn matches(&self, t: &ActivityTarget) -> bool {
        self.target.agent_id == t.agent_id
            && self.target.hub_url == t.hub_url
            && self.target.hub_user_id == t.hub_user_id
    }
    pub(crate) fn proposal(
        rule: &Rule,
        scrub: &OutboundScrubber,
        target: ActivityTarget,
        mode: PublishMode,
        followup: bool,
        fence: (i64, i64),
        last: i64,
    ) -> Result<Self, ScheduleError> {
        if !rule.authorization_valid()
            || !matches!(rule.spec.trigger, Trigger::Time { .. })
            || !matches!(rule.phase, RulePhase::Enabled | RulePhase::Paused)
            || (mode == PublishMode::StatusOnly && followup)
        {
            return Err(ScheduleError::new("publication_invalid"));
        }
        let mapper = scrub.path_mapper();
        let info = mapper
            .list_virtual_projects()
            .into_iter()
            .find(|p| {
                mapper
                    .virtual_to_host(&format!("/@at-project/{}", p.project_id))
                    .is_ok_and(|s| {
                        std::fs::canonicalize(s)
                            .is_ok_and(|root| root == Path::new(&rule.scope.project))
                    })
            })
            .ok_or_else(|| ScheduleError::new("untrusted"))?;
        let clean = |s: &str| {
            scrub
                .scrub_text(&crate::redact::redact_secrets(s))
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect::<String>()
        };
        let mut alias = clean(&info.name);
        if alias.trim().is_empty() || alias.contains(['/', '\\']) {
            alias = info.project_id.clone()
        }
        let title = rule
            .spec
            .title
            .as_deref()
            .map(clean)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| alias.clone());
        Ok(Self {
            target,
            project: rule.scope.project.clone(),
            project_id: info.project_id,
            project_alias: alias,
            title,
            schedule_id: rule.id.clone(),
            revision: rule.revision,
            spec_digest: rule.spec_digest(),
            publish_auth_epoch: fence.0.max(last.saturating_add(1)),
            expected_revoke_version: fence.1,
            publish_mode: mode,
            allow_followup: followup,
            retention_days: 30,
            state: GrantState::Registering,
        })
    }
}
impl Intent {
    pub fn needs_sync(&self) -> bool {
        !self.actions.is_empty() || self.pending() && self.state != PublicationState::Reserved
    }
    pub fn pending(&self) -> bool {
        !self.actions.is_empty()
            || matches!(
                self.state,
                PublicationState::Reserved | PublicationState::Ready | PublicationState::Queued
            )
    }
}

impl Document {
    pub fn binding(&self, id: &str) -> Option<&Binding> {
        self.atlink_schedule_publish_bindings
            .iter()
            .find(|b| b.schedule_id == id)
    }
    pub fn validate_publication(&self) -> Result<(), ScheduleError> {
        let mut ids = std::collections::HashSet::new();
        for b in &self.atlink_schedule_publish_bindings {
            if !ids.insert(&b.schedule_id)
                || !(1..i64::MAX).contains(&b.publish_auth_epoch)
                || b.retention_days != 30
                || b.expected_revoke_version < 0
                || b.allow_followup && b.publish_mode != PublishMode::WithBody
                || b.enabled()
                    && !self.rules.iter().any(|r| {
                        r.id == b.schedule_id
                            && r.scope.project == b.project
                            && r.authorization_valid()
                            && r.revision >= b.revision
                            && r.spec_digest() == b.spec_digest
                            && matches!(r.spec.trigger, Trigger::Time { .. })
                    })
            {
                return Err(ScheduleError::new("invalid_store"));
            }
        }
        ids.clear();
        for i in &self.publications {
            if !ids.insert(&i.delivery_id)
                || !self
                    .binding(&i.rule_id)
                    .is_some_and(|b| b.enabled() && b.publish_auth_epoch == i.epoch)
                || !self.deliveries.iter().any(|d| {
                    d.id == i.delivery_id
                        && d.rule_id == i.rule_id
                        && d.unsettled() == (i.state == PublicationState::Reserved)
                })
            {
                return Err(ScheduleError::new("invalid_store"));
            }
        }
        Ok(())
    }
    pub fn capture_publication(&mut self, d: &Delivery) {
        if let Some(b) = self.binding(&d.rule_id).filter(|b| b.enabled()) {
            self.publications.push(Intent {
                delivery_id: d.id.clone(),
                rule_id: d.rule_id.clone(),
                epoch: b.publish_auth_epoch,
                state: PublicationState::Reserved,
                local_full_body_sha256: None,
                content_sha256: None,
                briefing_id: None,
                actions: vec![],
            });
        }
    }
    pub fn settle_publication(&mut self, d: &Delivery, proof: Option<Proof<'_>>) {
        let Some(binding) = self.binding(&d.rule_id).cloned() else {
            return;
        };
        let Some(i) = self.publications.iter_mut().find(|i| i.delivery_id == d.id) else {
            return;
        };
        for action in &mut i.actions {
            action.resolution.get_or_insert(ActionResolution::Cancelled);
        }
        // Freeze both digests in the very same commit as the immutable delivery
        // receipt and finish time. No body or prompt is copied into the document.
        let payload = if d.phase == DeliveryPhase::Completed
            && binding.publish_mode == PublishMode::WithBody
        {
            proof.and_then(|Proof { raw, scrub }| {
                d.receipt.as_ref()?.committed_message_id.as_ref()?;
                i.local_full_body_sha256 = Some(atlink_core::sha256_hex_lower(raw.as_bytes()));
                binding.payload(d, i, scrub, || Some(raw))
            })
        } else {
            binding
                .header(d, i)
                .filter(ActivityPublishPayload::is_valid)
        };
        i.content_sha256 = payload.as_ref().map(canonical_activity_digest);
        i.state = if i.content_sha256.is_some() {
            PublicationState::Ready
        } else {
            PublicationState::Unrecoverable
        };
    }
    fn install(&mut self, b: Binding) -> Result<(), ScheduleError> {
        let rule = super::store::find(self, &b.project, &b.schedule_id, b.revision)?;
        if rule.spec_digest() != b.spec_digest || !rule.authorization_valid() {
            return Err(ScheduleError::new("stale_revision"));
        }
        if let Some(old) = self.binding(&b.schedule_id)
            && (old.publish_auth_epoch >= b.publish_auth_epoch
                || old.state == GrantState::Revoking && old.matches(&b.target))
        {
            return Err(ScheduleError::new("publication_changed"));
        }
        self.publications.retain(|i| i.rule_id != b.schedule_id);
        self.atlink_schedule_publish_bindings
            .retain(|old| old.schedule_id != b.schedule_id);
        self.atlink_schedule_publish_bindings.push(b);
        Ok(())
    }
}
