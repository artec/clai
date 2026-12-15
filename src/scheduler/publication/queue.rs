use super::*;

pub(super) fn unavailable(_: atlink_client::ClientError) -> ScheduleError {
    ScheduleError::new("publication_unavailable")
}

impl SchedulerService {
    pub(crate) fn publication_ledger(
        &self,
    ) -> Result<(LocalLedger, ActivityTarget), ScheduleError> {
        let dir = crate::im::atlink::state_dir_for_storage_root(self.control.root_path());
        let identity = BoundIdentity::load_from_dir(&dir).map_err(unavailable)?;
        let ledger = LocalLedger::open(&dir, &identity.ledger_id).map_err(unavailable)?;
        let target = ledger.activity_target(&identity).map_err(unavailable)?;
        Ok((ledger, target))
    }
    pub(crate) fn publish_rule(&self, b: Binding) -> Result<(), ScheduleError> {
        // Commit consent before allowing the transport to register. Restart scans
        // Registering even if the process exited before the SQLite commit.
        self.transaction(|doc| doc.install(b.clone()))?;
        let (mut ledger, target) = self.publication_ledger()?;
        if !b.matches(&target) {
            return Err(ScheduleError::new("publication_changed"));
        }
        self.sync_grant(&mut ledger, &b)
    }
    pub(crate) fn unpublish_rule(&self, project: &str, id: &str) -> Result<(), ScheduleError> {
        self.transaction(|doc| {
            if !doc.binding(id).is_some_and(|b| b.project == project) {
                return Err(ScheduleError::new("not_found"));
            }
            self.stop_publication(doc, id)
        })
    }
    pub(in crate::scheduler) fn stop_publication(
        &self,
        doc: &mut Document,
        id: &str,
    ) -> Result<(), ScheduleError> {
        let Some(b) = doc
            .atlink_schedule_publish_bindings
            .iter_mut()
            .find(|b| b.schedule_id == id)
        else {
            return Ok(());
        };
        // Fence already queued content before committing the change locally.
        // A crash between commits leaves the older document fenced in SQLite.
        if b.state != GrantState::Stopped {
            let dir = crate::im::atlink::state_dir_for_storage_root(self.control.root_path());
            let request = RevokeSchedule {
                schedule_id: b.schedule_id.clone(),
                revoked_up_to_auth_epoch: b.publish_auth_epoch,
            };
            b.state = match LocalLedger::revoke_existing(&dir, &b.target, &request)
                .map_err(unavailable)?
            {
                None | Some(ActivityOutcome::Accepted(_)) => GrantState::Stopped,
                Some(_) => GrantState::Revoking,
            };
        }
        doc.publications.retain(|i| i.rule_id != id);
        Ok(())
    }
    pub(crate) fn sync_grant(
        &self,
        ledger: &mut LocalLedger,
        b: &Binding,
    ) -> Result<(), ScheduleError> {
        let state = if b.state == GrantState::Revoking {
            match b.revoke(ledger)? {
                ActivityOutcome::Accepted(_) => GrantState::Stopped,
                ActivityOutcome::Rejected { .. } => GrantState::Rejected,
                _ => return Ok(()),
            }
        } else if b.enabled() {
            match b.register(ledger)? {
                ActivityOutcome::Accepted(_) => GrantState::Active,
                ActivityOutcome::Rejected { .. } => GrantState::Rejected,
                _ => return Ok(()),
            }
        } else {
            return Ok(());
        };
        if state == b.state {
            return Ok(());
        }
        self.transaction(|doc| {
            if let Some(old) = doc
                .atlink_schedule_publish_bindings
                .iter_mut()
                .find(|old| *old == b)
            {
                old.state = state;
                if !old.enabled() {
                    doc.publications.retain(|i| i.rule_id != b.schedule_id)
                }
            }
            Ok(())
        })?;
        if state == GrantState::Rejected {
            return Err(ScheduleError::new("publication_changed"));
        }
        Ok(())
    }
    pub(crate) fn sync_event(
        &self,
        ledger: &mut LocalLedger,
        b: &Binding,
        i: &Intent,
        d: &Delivery,
        scrub: &OutboundScrubber,
        read: impl FnOnce() -> Option<String>,
    ) -> Result<(), ScheduleError> {
        let stored = ledger
            .publication_outcome(&b.target, &b.schedule_id, i.epoch, &i.delivery_id)
            .map_err(unavailable)?;
        let mut new = i.clone();
        let outcome = if let Some((state, hash)) = stored {
            if i.content_sha256.is_some() && hash.is_some() && i.content_sha256 != hash {
                return Err(ScheduleError::new("publication_changed"));
            }
            new.content_sha256 = hash;
            state
        } else {
            let Some(payload) = b.payload(d, i, scrub, read) else {
                new.state = PublicationState::Unrecoverable;
                self.save_intent(i, new)?;
                return Err(ScheduleError::new("publication_lost"));
            };
            let hash = canonical_activity_digest(&payload);
            if i.content_sha256.as_ref() != Some(&hash) {
                new.state = PublicationState::Unrecoverable;
                self.save_intent(i, new)?;
                return Err(ScheduleError::new("publication_lost"));
            }
            new.content_sha256 = Some(hash);
            ledger
                .enqueue_activity(&b.target, ActivityOperation::Publish(&payload))
                .map_err(unavailable)?
        };
        new.state = match outcome {
            ActivityOutcome::Pending => PublicationState::Queued,
            ActivityOutcome::Accepted(v) => {
                new.briefing_id = v["briefingId"].as_str().map(str::to_owned);
                PublicationState::Accepted
            }
            ActivityOutcome::Rejected { .. } => PublicationState::Rejected,
            ActivityOutcome::Overflow => PublicationState::Overflow,
        };
        if b.allow_followup
            && d.phase == DeliveryPhase::Completed
            && new.state == PublicationState::Accepted
        {
            new.preserve_source(ledger, &b.target, d)?;
        }
        self.save_intent(i, new)
    }
    fn save_intent(&self, old: &Intent, new: Intent) -> Result<(), ScheduleError> {
        if &new == old {
            return Ok(());
        }
        self.transaction(|doc| {
            if let Some(row) = doc.publications.iter_mut().find(|i| *i == old) {
                *row = new
            }
            Ok(())
        })
    }
}
impl Binding {
    fn register(&self, ledger: &mut LocalLedger) -> Result<ActivityOutcome, ScheduleError> {
        let grant = RegisterGrant {
            schedule_id: self.schedule_id.clone(),
            publish_auth_epoch: self.publish_auth_epoch,
            expected_revoke_version: self.expected_revoke_version,
            publish_mode: self.publish_mode,
            allow_followup: self.allow_followup,
        };
        ledger
            .enqueue_activity(&self.target, ActivityOperation::Register(&grant))
            .map_err(unavailable)
    }
    fn revoke(&self, ledger: &mut LocalLedger) -> Result<ActivityOutcome, ScheduleError> {
        let r = RevokeSchedule {
            schedule_id: self.schedule_id.clone(),
            revoked_up_to_auth_epoch: self.publish_auth_epoch,
        };
        ledger
            .enqueue_activity(&self.target, ActivityOperation::Revoke(&r))
            .map_err(unavailable)
    }
    pub(super) fn header(&self, d: &Delivery, i: &Intent) -> Option<ActivityPublishPayload> {
        let briefing = d.phase == DeliveryPhase::Completed;
        Some(ActivityPublishPayload {
            action_id: None,
            body_markdown: None,
            body_truncated: false,
            kind: if briefing {
                ActivityKind::Briefing
            } else {
                ActivityKind::Failed
            },
            occurred_at_ms: d.finished_at?,
            origin_session_id: briefing.then(|| d.scope.session.clone()),
            original_bytes: 0,
            project_alias: self.project_alias.clone(),
            project_id: self.project_id.clone(),
            publish_auth_epoch: i.epoch,
            publish_mode: self.publish_mode,
            schedule_id: self.schedule_id.clone(),
            source_event_id: d.id.clone(),
            stats_window_label: d.report_window.as_ref().map(|window| window.label.clone()),
            summary: self.project_alias.clone(),
            title: self.title.clone(),
        })
    }
    pub(crate) fn payload(
        &self,
        d: &Delivery,
        i: &Intent,
        scrub: &OutboundScrubber,
        read: impl FnOnce() -> Option<String>,
    ) -> Option<ActivityPublishPayload> {
        let mut p = self.header(d, i)?;
        if d.phase == DeliveryPhase::Completed && self.publish_mode == PublishMode::WithBody {
            let raw = read()?;
            if raw.trim().is_empty()
                || atlink_core::sha256_hex_lower(raw.as_bytes())
                    != *i.local_full_body_sha256.as_ref()?
            {
                return None;
            }
            let mut text = scrub.scrub_text(&crate::redact::redact_secrets(&raw));
            p.original_bytes = text.len().try_into().ok()?;
            if text.len() > MAX_BODY_BYTES {
                text.truncate(text.floor_char_boundary(MAX_BODY_BYTES));
                p.body_truncated = true;
            }
            p.summary = text
                .split_whitespace()
                .take(64)
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(220)
                .collect();
            p.body_markdown = Some(text);
        }
        p.is_valid().then_some(p)
    }
}
