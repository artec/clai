//! Frontend-neutral input admission and interrupt intent. Execution is never awaited under the Application lock.
use super::*;
use crate::message::PendingMessage;
mod edit;
mod references;

#[derive(Default)]
pub(super) struct TransientInputs {
    pub(super) queue: crate::input::InputQueue,
    pub(super) goal_after_interrupt: Arc<Mutex<Option<String>>>,
}

pub(super) struct InputPreparationError {
    pub(super) reason: String,
    pub(super) phase: &'static str,
}

fn preparation_error(reason: impl Into<String>, phase: &'static str) -> InputPreparationError {
    InputPreparationError {
        reason: reason.into(),
        phase,
    }
}

fn share_text_fits<'a>(
    text: &str,
    shares: impl Iterator<Item = &'a str>,
    limit: usize,
) -> Result<bool, serde_json::Error> {
    let mut size = serde_json::to_vec(text)?.len();
    for share in shares {
        let encoded = serde_json::to_vec(share)?;
        size = size
            .saturating_add(encoded.len().saturating_sub(2))
            .saturating_add(4);
        if size > limit {
            return Ok(false);
        }
    }
    Ok(size <= limit)
}

pub(super) fn validate_share_size<'a>(
    text: &str,
    shares: impl Iterator<Item = &'a str>,
) -> Result<(), ApplicationError> {
    let mut shares = shares.peekable();
    if shares.peek().is_none() {
        return Ok(());
    }
    if !share_text_fits(
        text,
        shares,
        crate::providers::MAX_PROVIDER_REQUEST_BODY_BYTES,
    )
    .map_err(|error| ApplicationError::new(error.to_string()))?
    {
        return Err(ApplicationError::presented(crate::i18n::UiMessage::new(
            "input.share_too_large",
        )));
    }
    Ok(())
}

impl TrustedProjectApplication {
    pub(super) fn clear_session_transient_inputs(&mut self) {
        self.cancel_steer_receptions();
        self.cancel_workflow_continuation();
        self.invoked_skill = None;
        self.tools.clear_capabilities();
    }

    pub(super) fn reject_pending_input_session_switch(&self) -> Result<(), ApplicationError> {
        self.flush_input_references()?;
        if !self.transient_inputs.queue.is_empty() {
            return Err(ApplicationError::presented(crate::i18n::UiMessage::new(
                "input.switch_blocked",
            )));
        }
        self.reject_session_switch_while_busy()
    }

    pub fn enqueue_terminal_input(
        &self,
        message: PendingMessage,
        placement: crate::input::InputPlacement,
    ) -> Result<(), ApplicationError> {
        let id = message
            .client_message_id
            .clone()
            .ok_or_else(|| ApplicationError::new("input id required"))?;
        let turn = if placement == crate::input::InputPlacement::NextStep {
            Some(
                self.input_queue()
                    .active_round()
                    .ok_or_else(terminal_turn_changed)?,
            )
        } else {
            None
        };
        let locale = message.summary_locale;
        let draft = InputDraft {
            terminal_sources: message.staged_attachments.clone(),
            ..Default::default()
        };
        self.enqueue_input_for_round(id.clone(), message, draft, turn, placement)?;
        if placement == crate::input::InputPlacement::NextStep {
            self.trigger_steer_reception(&id, locale);
        }
        Ok(())
    }

    pub fn promote_terminal_input(&self, id: &str, version: u64) -> Result<(), ApplicationError> {
        self.check_input_run()?;
        let round = self
            .input_queue()
            .active_round()
            .ok_or_else(terminal_turn_changed)?;
        let outcome = self
            .input_queue()
            .interject_at(id, version, Some(round))
            .map_err(ApplicationError::new)?;
        if outcome == "queued" {
            self.trigger_steer_reception(id, None);
        }
        Ok(())
    }

    pub fn recall_terminal_input(
        &self,
        id: &str,
        version: u64,
        restore: impl FnOnce(&[std::path::PathBuf]) -> Result<(), String>,
    ) -> Result<PendingInputView, ApplicationError> {
        self.input_queue()
            .recall(id, version, |entry| {
                if entry.view.draft.draft_scope_id.is_some()
                    || !entry.view.draft.session_shares.is_empty()
                    || !entry.view.draft.references.is_empty()
                {
                    return Err("use the input owner to recall this draft".into());
                }
                restore(&entry.message.staged_attachments)
            })
            .map_err(ApplicationError::new)
    }

    pub(crate) fn input_queue(&self) -> &crate::input::InputQueue {
        &self.transient_inputs.queue
    }

    pub fn has_pending_input(&self, placement: Option<crate::input::InputPlacement>) -> bool {
        self.input_queue().has_queued(placement)
    }

    pub fn pending_input_summary(&self) -> Option<(usize, String)> {
        self.input_queue().summary()
    }

    pub fn pending_inputs(&self) -> PendingInputsView {
        let mut view = self.transient_inputs.queue.snapshot();
        view.session_id = self.current_session_id().map(|id| id.as_str().to_owned());
        view
    }

    pub fn enqueue_input(
        &self,
        id: String,
        message: PendingMessage,
        draft: InputDraft,
    ) -> Result<(), ApplicationError> {
        self.enqueue_input_for_round(
            id,
            message,
            draft,
            None,
            crate::input::InputPlacement::NextStep,
        )
    }

    pub(crate) fn enqueue_input_for_round(
        &self,
        id: String,
        mut message: PendingMessage,
        draft: InputDraft,
        expected_round: Option<u64>,
        placement: crate::input::InputPlacement,
    ) -> Result<(), ApplicationError> {
        if draft.session_shares.len() != draft.frozen_shares.len() {
            return Err(ApplicationError::presented(
                crate::i18n::UiMessage::new("history.source_unavailable").arg("detail", ""),
            ));
        }

        self.ensure_user_images(&message)?;
        if !draft.uploads.is_empty() {
            self.ensure_image_input_available()?;
        }
        self.check_input_run()?;
        let idle = self.active_run.as_ref().is_none_or(|run| run.is_finished())
            && !self.pending_inputs().interrupting;
        if idle && expected_round.is_some() {
            return Err(ApplicationError::presented(crate::i18n::UiMessage::new(
                "input.turn_changed",
            )));
        }
        let initial_id = id.clone();
        self.flush_input_references()?;
        references::validate(&message.content.plain_text(), &draft.references)?;
        if message.content.plain_text().len() > 64 * 1024 || draft.references.len() > 64 {
            return Err(ApplicationError::new("pending input limit reached"));
        }
        if self.active_run.as_ref().is_some_and(|h| !h.is_finished()) {
            message = self
                .prepare_input_message(message)
                .map_err(|error| ApplicationError::new(error.reason))?;
        }
        self.validate_frozen_input(&message, &draft)?;
        let result =
            self.transient_inputs
                .queue
                .enqueue_at(id, message, draft, expected_round, placement);
        if result.is_ok() {
            if idle {
                self.input_queue().prefer_initial(initial_id);
            }
            if idle {
                self.disarm_goal();
            }
        }
        result
    }

    fn validate_frozen_input(
        &self,
        message: &PendingMessage,
        draft: &InputDraft,
    ) -> Result<(), ApplicationError> {
        if draft.frozen_shares.is_empty() {
            return Ok(());
        }
        let texts = draft.frozen_shares.iter().map(AsRef::as_ref);
        validate_share_size(&message.content.plain_text(), texts.clone())?;
        let mut composed = message.clone();
        composed.append_session_share_texts(texts);
        crate::wire::share_frames::validate(&self.project, &composed, &composed.content, false)
    }

    pub fn interrupt_pending_input(&self, id: &str, version: u64) -> Result<(), ApplicationError> {
        self.check_input_run()?;
        if self
            .active_run
            .as_ref()
            .is_none_or(|run| run.is_finished() || run.steering().is_sealed())
        {
            return Err(ApplicationError::presented(crate::i18n::UiMessage::new(
                "input.not_running",
            )));
        }
        self.cancel_steer_reception(id);
        self.transient_inputs
            .queue
            .interrupt(id, version)
            .map_err(ApplicationError::new)?;
        self.workflow.revoke_handoff();
        if let Some(goal) = self
            .goal()
            .map_err(|e| ApplicationError::new(e.to_string()))?
            .filter(|g| g.armed)
        {
            *self
                .transient_inputs
                .goal_after_interrupt
                .lock()
                .expect("goal interruption") = Some(goal.state.id);
        }
        self.disarm_goal();
        if let Some(run) = &self.active_run {
            run.cancel();
        }
        Ok(())
    }

    pub fn delete_pending_input(
        &self,
        id: &str,
        version: u64,
    ) -> Result<PendingInputView, ApplicationError> {
        self.cancel_steer_reception(id);
        let entry = self
            .transient_inputs
            .queue
            .remove(id, version)
            .map_err(ApplicationError::new)?;
        self.release_input_draft(&entry.view.draft, true);
        Ok(entry.view)
    }

    pub fn recall_pending_input(
        &self,
        id: &str,
        version: u64,
        destination: &str,
        draft_uploads: Option<&[String]>,
        authority: (u64, u64),
    ) -> Result<PendingInputView, ApplicationError> {
        self.cancel_steer_reception(id);
        // The queue lock also excludes a model-boundary claim during the transfer.
        self.transient_inputs
            .queue
            .recall(id, version, |entry| {
                if let Some(source) = &entry.view.draft.draft_scope_id {
                    self.draft_images.transfer_uploads(
                        source,
                        destination,
                        authority,
                        &entry.view.draft.uploads,
                        false,
                        draft_uploads,
                    )?;
                }
                Ok(())
            })
            .map(|mut entry| {
                entry.draft.draft_scope_id = Some(destination.to_owned());
                entry
            })
            .map_err(ApplicationError::new)
    }

    pub(crate) fn release_input_draft(&self, draft: &InputDraft, discard: bool) {
        if discard {
            self.draft_images.commit_pending_input(draft);
        } else if let Some(scope) = &draft.draft_scope_id {
            self.draft_images.rollback_uploads(scope, &draft.uploads);
        }
    }

    pub(super) fn resume_pending_after_admission(&self, human_prompt: bool) {
        if human_prompt {
            self.input_queue().resume_after_prompt();
        }
    }

    pub(super) fn commit_initial_input(&self, message: &PendingMessage) {
        if let Some(id) = &message.client_message_id
            && let Some(draft) = self.input_queue().committed(id, &message.request_digest())
        {
            self.release_input_draft(&draft, true);
        }
    }

    pub fn start_pending_input(
        &mut self,
        mut request: ApplicationRunRequest,
    ) -> Result<Option<RunHandle>, ApplicationError> {
        if self.active_run.as_ref().is_some_and(|h| !h.is_finished()) {
            return Ok(None);
        }
        let Some(message) = self.transient_inputs.queue.claim(true) else {
            return Ok(None);
        };
        let id = message.client_message_id.clone().expect("input id");
        let digest = message.request_digest();
        request.message = message;
        let result = self.start_run(request);
        let committed = result.is_ok()
            || result
                .as_ref()
                .err()
                .and_then(|e| e.admission_receipt())
                .is_some_and(|r| r.state == crate::message::AdmissionState::Committed);
        if committed && let Some(draft) = self.transient_inputs.queue.committed(&id, &digest) {
            self.release_input_draft(&draft, true);
        }
        if result.is_err() {
            self.transient_inputs.queue.pause();
            self.transient_inputs
                .queue
                .settled(crate::input::InputSettlement::Failed);
        }
        result.map(Some)
    }

    pub(super) fn prepare_input_message(
        &self,
        mut message: PendingMessage,
    ) -> Result<PendingMessage, InputPreparationError> {
        self.ensure_user_images(&message)
            .map_err(|error| preparation_error(error.to_string(), "image-unavailable"))?;
        if message.content.has_images() && message.admitted_images.is_empty() {
            return Err(preparation_error(
                "image content must be admitted from staged sources by core",
                "steering-admission",
            ));
        }
        if message.staged_attachments.is_empty() || !message.admitted_images.is_empty() {
            return Ok(message);
        }
        message.freeze_request_digest();
        let (config, _) = self
            .model_state()
            .map_err(|e| preparation_error(e.to_string(), "steering-model-state"))?;
        if !config.capabilities.accepts_image_input() {
            return Err(preparation_error(
                format!(
                    "this model ({}) does not accept image input; switch to a verified vision model or remove the image(s)",
                    config.model
                ),
                "steering-capability",
            ));
        }
        if message.staged_attachments.len() > config.image_policy.max_images {
            return Err(preparation_error(
                format!(
                    "this model ({}) accepts at most {} images per message; remove {} image(s) before sending",
                    config.model,
                    config.image_policy.max_images,
                    message.staged_attachments.len() - config.image_policy.max_images
                ),
                "steering-route-policy",
            ));
        }
        let images = self
            .sessions
            .import_attachments(&message.staged_attachments)
            .map_err(|e| preparation_error(e.to_string(), "steering-import"))?;
        super::run_lifecycle::validate_route_images(&config, &images)
            .map_err(|reason| preparation_error(reason, "steering-route-policy"))?;
        message.content.blocks.extend(images.iter().map(|image| {
            crate::message::ContentBlock::Image {
                attachment: image.descriptor.clone(),
            }
        }));
        message.admitted_images = images;
        Ok(message)
    }

    fn check_input_run(&self) -> Result<(), ApplicationError> {
        if let Some(run) = &self.active_run
            && !run.is_finished()
            && (run.session_id() != self.selection.as_ref()
                || !run.steering().inputs().same_owner(self.input_queue()))
        {
            return Err(ApplicationError::presented(crate::i18n::UiMessage::new(
                "input.failed",
            )));
        }
        Ok(())
    }
}

fn terminal_turn_changed() -> ApplicationError {
    ApplicationError::presented(crate::i18n::UiMessage::new("input.turn_changed"))
}

#[cfg(test)]
mod share_size_tests {
    use super::*;

    #[test]
    fn shared_message_checks_the_encoded_provider_body_lower_bound() {
        let shares = ["引文\n\"\\".to_owned(), "another".to_owned()];
        let text = "user\ntext";
        let combined = format!("{text}\n\n{}\n\n{}", shares[0], shares[1]);
        let encoded = serde_json::to_vec(&combined).unwrap();
        assert!(share_text_fits(text, shares.iter().map(String::as_str), encoded.len()).unwrap());
        assert!(
            !share_text_fits(text, shares.iter().map(String::as_str), encoded.len() - 1).unwrap()
        );
    }

    #[test]
    fn shared_message_accepts_more_than_ordinary_draft_limit_and_rejects_provider_limit() {
        let acceptable = ["x".repeat(128 * 1024)];
        assert!(validate_share_size("", acceptable.iter().map(String::as_str)).is_ok());
        let oversized = ["x".repeat(crate::providers::MAX_PROVIDER_REQUEST_BODY_BYTES)];
        let error = validate_share_size("", oversized.iter().map(String::as_str)).unwrap_err();
        assert_eq!(error.presentation().key, "input.share_too_large");
    }
}
