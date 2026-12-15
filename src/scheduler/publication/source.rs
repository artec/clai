//! The scheduler keeps a bounded delivery history. Preserve the facts needed
//! to verify an accepted briefing before letting that history rotate. This
//! local side record is never a new execution intent or publication payload.
use super::*;

const RETENTION_MS: i64 = 30 * 86_400_000;

impl Intent {
    pub(super) fn preserve_source(
        &self,
        ledger: &mut LocalLedger,
        target: &ActivityTarget,
        d: &Delivery,
    ) -> Result<(), ScheduleError> {
        let error = || ScheduleError::new("publication_lost");
        let finished = d.finished_at.ok_or_else(error)?;
        let mut source = d.clone();
        source.diagnostic = None;
        let bytes = serde_json::to_vec(&(self, source)).map_err(|_| error())?;
        ledger
            .preserve_local_source(target, &d.id, finished.saturating_add(RETENTION_MS), &bytes)
            .map_err(queue::unavailable)
    }
}

impl Document {
    pub(crate) fn followup_source(
        &self,
        ledger: &LocalLedger,
        target: &ActivityTarget,
        t: &FollowupTarget,
    ) -> Option<(Intent, Delivery)> {
        let event = &t.source_event_id;
        let live = self.deliveries.iter().find(|d| d.id == *event);
        let (i, d) = if let Some(d) = live {
            let i = self.publications.iter().find(|i| i.delivery_id == *event)?;
            (i.clone(), d.clone())
        } else {
            let bytes = ledger.local_source(target, event).ok()??;
            let (i, d): (Intent, Delivery) = serde_json::from_slice(&bytes).ok()?;
            if i.state != PublicationState::Accepted
                || i.briefing_id.as_ref() != Some(&t.briefing_id)
            {
                return None;
            }
            d.validate().ok()?;
            (i, d)
        };
        let rule = self.rules.iter().find(|r| r.id == i.rule_id)?;
        (d.id == *event
            && i.delivery_id == d.id
            && i.epoch == t.publish_auth_epoch
            && d.rule_id == rule.id
            && d.scope == rule.scope
            && d.phase == DeliveryPhase::Completed
            && d.finished_at?.saturating_add(RETENTION_MS) > now_ms())
        .then_some((i, d))
    }
}
