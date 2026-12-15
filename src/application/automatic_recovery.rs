//! Reconcile control claims against committed original-session replay only.
use super::schedules::schedule_error;
use super::*;
#[path = "report_source.rs"]
mod report_source;
use crate::{
    scheduler::{Delivery, DeliveryPhase, RulePhase},
    session::replay::{ReplayAdapter, ReplayEvent, ReplayTurnEnd},
};
impl TrustedProjectApplication {
    #[cfg(test)]
    pub(crate) fn recover_automatic(&self) -> Result<(), ApplicationError> {
        self.recover_automatic_with(None)
    }
    pub(crate) fn recover_automatic_with(
        &self,
        scrub: Option<&atlink_core::OutboundScrubber>,
    ) -> Result<(), ApplicationError> {
        if self.scheduler.is_none() {
            return Ok(());
        }
        let paused_jobs: std::collections::BTreeSet<_> = if self.jobs.is_none() {
            self.schedules()?
                .into_iter()
                .filter(|rule| matches!(rule.spec.trigger, crate::scheduler::Trigger::Job { .. }))
                .map(|r| r.id)
                .collect()
        } else {
            Default::default()
        };
        for delivery in self
            .schedule_deliveries()?
            .into_iter()
            .filter(|d| d.unsettled() && !paused_jobs.contains(&d.rule_id))
        {
            let receipt = self.automatic_receipt(&delivery.id)?;
            if let Some(receipt) = receipt {
                self.scheduler_service()?
                    .admitted(&self.schedule_project(), &delivery.id, receipt)
                    .map_err(schedule_error)?;
                let body = self.requires_publication_body(&delivery.id)?;
                let (phase, text) = self.automatic_terminal(&delivery, body)?;
                let phase = phase.unwrap_or(DeliveryPhase::Interrupted);
                let proof = text
                    .zip(scrub)
                    .map(|(raw, scrub)| crate::scheduler::publication::Proof { raw, scrub });
                self.scheduler_service()?
                    .settle_proven(
                        &self.schedule_project(),
                        &delivery.id,
                        phase,
                        None,
                        None,
                        (crate::scheduler::now_ms(), proof),
                    )
                    .map_err(schedule_error)?;
            } else if delivery.phase == DeliveryPhase::Admitted {
                self.scheduler_service()?
                    .settle(
                        &self.schedule_project(),
                        &delivery.id,
                        DeliveryPhase::Interrupted,
                        None,
                        None,
                        crate::scheduler::now_ms(),
                    )
                    .map_err(schedule_error)?;
            } else if !self
                .schedules()?
                .iter()
                .any(|r| r.id == delivery.rule_id && r.phase == RulePhase::Enabled)
            {
                self.scheduler_service()?
                    .settle(
                        &self.schedule_project(),
                        &delivery.id,
                        DeliveryPhase::Cancelled,
                        Some(Default::default()),
                        None,
                        crate::scheduler::now_ms(),
                    )
                    .map_err(schedule_error)?;
            }
        }
        Ok(())
    }
    pub(super) fn automatic_terminal(
        &self,
        delivery: &Delivery,
        capture_body: bool,
    ) -> Result<(Option<DeliveryPhase>, Option<String>), ApplicationError> {
        let key = self.session_key(&SessionId::new(&delivery.scope.session));
        let mut replay = ReplayAdapter::new();
        let mut rows = vec![];
        let mut admitted_turn = None;
        let mut phase = None;
        let mut body = None;
        let mut admissions = 0;
        let mut source = delivery
            .report_window
            .as_ref()
            .map(report_source::Source::new);
        let client = format!("auto-{}", delivery.id);
        self.sessions
            .query_reader()
            .visit(&key, &mut |event| {
                replay.push(event, &mut rows);
                for row in rows.drain(..) {
                    if let (Some(s), Some(turn)) = (&mut source, admitted_turn) {
                        s.observe(turn, &row);
                    }
                    match row {
                        ReplayEvent::UserMessage {
                            turn,
                            client_message_id: Some(id),
                            ..
                        } if id == client => {
                            admissions += 1;
                            admitted_turn = Some(turn);
                            body = None;
                        }
                        ReplayEvent::AssistantMessage {
                            turn,
                            text,
                            tool_calls,
                            ..
                        } if capture_body && admitted_turn == Some(turn) => {
                            body =
                                (tool_calls.is_empty() && !text.trim().is_empty()).then_some(text);
                        }
                        ReplayEvent::UserMessage { turn, .. } if admitted_turn == Some(turn) => {
                            // A steered turn cannot establish a single automatic source.
                            admissions += 1;
                        }
                        ReplayEvent::TurnEnded { turn, reason, .. }
                            if admitted_turn == Some(turn) =>
                        {
                            admitted_turn = None;
                            phase = Some(match reason {
                                ReplayTurnEnd::Completed => DeliveryPhase::Completed,
                                ReplayTurnEnd::Aborted { .. } => DeliveryPhase::Cancelled,
                                ReplayTurnEnd::Interrupted => DeliveryPhase::Interrupted,
                                _ => DeliveryPhase::Failed,
                            });
                        }
                        _ => {}
                    }
                }
                Ok(())
            })
            .map_err(session_error)?;
        if phase == Some(DeliveryPhase::Completed)
            && source.is_some_and(|s| admissions != 1 || !s.verified())
        {
            phase = Some(DeliveryPhase::Failed);
        }
        if admissions != 1 || phase != Some(DeliveryPhase::Completed) {
            body = None
        }
        Ok((phase, body))
    }
}
