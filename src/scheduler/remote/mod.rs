//! Remote draft ownership lives in the scheduler control unit. No session
//! selection, approval token or model credentials cross the connection.
use super::*;
use atlink_core::wire::ext::{CreateScheduleDraft, ScheduleTimeRule};
mod creation;
mod time;
type Result<T> = std::result::Result<T, ScheduleError>;
pub(crate) fn conflict() -> ScheduleError {
    ScheduleError::new("draft_conflict")
}
pub(crate) fn denied() -> ScheduleError {
    ScheduleError::new("draft_denied")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Owner {
    pub hub_url: String,
    pub agent_id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Origin {
    pub owner: Owner,
    pub project_id: String,
    pub client_request_id: String,
    pub request_digest: String,
    pub rule_id: String,
    pub scope: WorkScope,
    pub dedicated_schedule: bool,
    pub ever_confirmed_locally: bool,
    pub created_at: i64,
    pub deleted_at: Option<i64>,
    pub pending: Option<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_digest: Option<String>,
}

pub(crate) struct Remote<'a> {
    pub owner: Owner,
    pub project: &'a str,
    pub project_id: &'a str,
    pub active_grants: &'a std::collections::BTreeMap<String, i64>,
    pub live: &'a dyn Fn() -> bool,
}
impl Remote<'_> {
    pub fn check(&self) -> Result<()> {
        if !(self.live)() {
            return Err(denied());
        }
        Ok(())
    }
    fn owns(&self, o: &Origin) -> bool {
        o.owner == self.owner && o.scope.project == self.project && o.project_id == self.project_id
    }
    pub fn draft(&self, doc: &Document, r: &Rule) -> bool {
        r.phase == RulePhase::Draft
            && doc.remote_drafts.iter().any(|o| {
                self.owns(o)
                    && o.pending.is_none()
                    && o.deleted_at.is_none()
                    && !o.ever_confirmed_locally
                    && r.id == o.rule_id
                    && o.scope == r.scope
            })
    }
    pub fn shared(&self, doc: &Document, r: &Rule) -> bool {
        doc.binding(&r.id).is_some_and(|b| {
            b.state == publication::GrantState::Active
                && self.active_grants.get(&r.id) == Some(&b.publish_auth_epoch)
                && b.target.hub_url == self.owner.hub_url
                && b.target.agent_id == self.owner.agent_id
                && b.project == self.project
                && b.project_id == self.project_id
        })
    }
}
impl Document {
    pub(super) fn occupied(&self) -> usize {
        self.rules.len()
            + self
                .remote_drafts
                .iter()
                .filter(|o| o.pending.is_some() && !self.rules.iter().any(|r| r.id == o.rule_id))
                .count()
    }
    pub(super) fn validate_remote(&self) -> Result<()> {
        let mut rules = std::collections::HashSet::new();
        let mut requests = std::collections::HashSet::new();
        if self.occupied() > 64 {
            return Err(conflict());
        }
        for o in &self.remote_drafts {
            let current = self.rules.iter().find(|r| r.id == o.rule_id);
            if !rules.insert(&o.rule_id)
                || !requests.insert((&o.owner.hub_url, &o.owner.agent_id, &o.client_request_id))
                || !o.dedicated_schedule
                || !o.scope.session.starts_with("schedule-")
                || o.request_digest.len() != 64
                || o.owner.agent_id.is_empty()
                || o.owner.hub_url.is_empty()
                || o.deleted_at.is_some() && (current.is_some() || o.pending.is_some())
                || o.pending.is_none() && o.deleted_at.is_none() && current.is_none()
                || current.is_some_and(|r| {
                    r.scope != o.scope || !o.ever_confirmed_locally && r.authorization.is_some()
                })
                || o.pending.as_ref().is_some_and(|r| {
                    r.id != o.rule_id
                        || r.scope != o.scope
                        || r.phase != RulePhase::Draft
                        || r.authorization.is_some()
                })
            {
                return Err(conflict());
            }
        }
        Ok(())
    }
    pub(super) fn remove_rule(&mut self, id: &str, now: i64) {
        self.rules.retain(|r| r.id != id);
        if let Some(o) = self.remote_drafts.iter_mut().find(|o| o.rule_id == id) {
            o.deleted_at = Some(now);
        }
    }
}

impl SchedulerService {
    pub(crate) fn remote_mutate(
        &self,
        remote: &Remote<'_>,
        id: &str,
        revision: u64,
        pause: bool,
    ) -> Result<()> {
        self.transaction(|doc| {
            remote.check()?;
            let rule = doc
                .rules
                .iter()
                .find(|r| r.id == id && r.scope.project == remote.project)
                .ok_or_else(denied)?;
            if pause && remote.draft(doc, rule) {
                return Err(ScheduleError::new("cannot_pause_draft"));
            }
            let allowed = if pause {
                remote.shared(doc, rule) && rule.phase == RulePhase::Enabled
            } else {
                remote.draft(doc, rule)
            };
            if !allowed {
                return Err(denied());
            }
            let r = store::find(doc, remote.project, id, revision)?;
            if pause {
                r.revision = store::next(r.revision)?;
                r.phase = RulePhase::Paused;
                r.review = None;
            } else {
                doc.remove_rule(id, now_ms());
            }
            remote.check()
        })
    }
}
impl ScheduleError {
    pub(crate) fn remote_error(&self) -> (i64, &'static str) {
        match self.code {
            "draft_denied" | "untrusted" => (403, "draft_denied"),
            "draft_conflict" | "stale_revision" | "cannot_pause_draft" => (409, self.code),
            "capacity" => (429, "schedule_capacity"),
            "invalid_time" | "invalid_rule" | "once_expired" => (400, self.code),
            _ => (503, "schedule_unavailable"),
        }
    }
}
