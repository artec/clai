//! Control transitions used by the Host pump, never by model tools.
use super::*;
impl SchedulerService {
    pub(crate) fn projects(&self) -> Result<Vec<String>, ScheduleError> {
        self.project_roots()
    }
    pub(crate) fn due_times(
        &self,
        project: &str,
        now: i64,
    ) -> Result<Vec<(Rule, i64)>, ScheduleError> {
        let mut due = vec![];
        for rule in self.list(project)? {
            if rule.phase != RulePhase::Enabled || !rule.can_reserve() {
                continue;
            }
            if let Trigger::Time { rule: time } = &rule.spec.trigger
                && rule.next_at.is_some_and(|next| next <= now)
                && let Some(at) = time.latest(now)?
            {
                due.push((rule, at));
            }
        }
        due.sort_by_key(|(_, at)| *at);
        Ok(due)
    }
    pub(crate) fn has_schedule_rules(
        &self,
        project: &str,
        session: Option<&str>,
    ) -> Result<bool, ScheduleError> {
        // The dedicated session can already exist before the rule is visible.
        // Keep it and the project mounted throughout recovery.
        let doc = self.publication_snapshot()?;
        let matches = |scope: &WorkScope| {
            scope.project == project && session.is_none_or(|id| scope.session == id)
        };
        Ok(doc.rules.iter().any(|r| matches(&r.scope))
            || doc
                .remote_drafts
                .iter()
                .any(|o| o.pending.is_some() && matches(&o.scope)))
    }
    pub(crate) fn has_unsettled(&self, project: &str) -> Result<bool, ScheduleError> {
        Ok(self.deliveries(project)?.iter().any(Delivery::unsettled))
    }
}
