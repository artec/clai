//! Input protocol adapter. Application/Run own admission, queue order and interruption.
use super::{
    approver,
    protocol::{FanoutSink, RpcError, optional_str},
    state::ServeShared,
};
use crate::application::InputDraft;
use serde_json::{Map, Value, json};
use std::sync::{Arc, mpsc};
mod media;

pub(super) fn replay(
    method: &str,
    params: &Value,
    shared: &Arc<ServeShared>,
) -> Option<Result<Value, RpcError>> {
    let params = params.as_object()?;
    let operation = params.get("operationId")?.as_str()?;
    let digest = format!("{method}:{}", serde_json::to_string(params).ok()?);
    match shared
        .app
        .lock()
        .expect("application")
        .input_queue()
        .receipt(operation, &digest)
    {
        Ok(Some(value)) => Some(Ok(value)),
        Ok(None) => None,
        Err(error) => Some(Err(failed(&error))),
    }
}

pub(super) fn dispatch(
    method: &str,
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    if method == "input.pending" {
        return snapshot(shared);
    }
    if method == "input.image" {
        return media::image(params, shared);
    }
    let operation = string(params, "operationId")?;
    if operation.len() > 200 {
        return Err(failed("invalid operation id"));
    }
    let digest = format!(
        "{method}:{}",
        serde_json::to_string(params).map_err(|e| failed(&e.to_string()))?
    );
    let queue = shared
        .app
        .lock()
        .expect("application")
        .input_queue()
        .clone();
    if let Some(value) = queue.receipt(operation, &digest).map_err(|e| failed(&e))? {
        if method != "input.interject" {
            dispatch_ready(shared);
        }
        return Ok(value);
    }
    let value = match method {
        "input.submit" => submit(params, shared)?,
        "input.update" | "input.recall" | "input.delete" | "input.interject"
        | "input.interrupt" => mutate(method, params, shared)?,
        _ => return Err(failed("unknown input operation")),
    };
    queue.remember(operation.to_owned(), digest, value.clone());
    shared.notify_queue_changed();
    if method != "input.interject" {
        dispatch_ready(shared);
    }
    Ok(value)
}

fn submit(params: &Map<String, Value>, shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    if !shared.active_compaction_info().is_null() {
        return Err(failed("compaction is active"));
    }
    let id = string(params, "clientMessageId")?;
    let target = optional_str(params, "expectedTurn")?;
    let placement = params
        .get("placement")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| failed("invalid input placement"))?
        .unwrap_or_default();
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
    let skip_reception = params
        .get("skipReception")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let draft = media::draft(params)?;
    let mut message = crate::message::PendingMessage::from_front_end(
        text,
        Some(id.to_owned()),
        draft.uploads.iter().map(std::path::PathBuf::from).collect(),
    );
    message.summary_locale = super::protocol::message_input::summary_locale(params)?;
    let reception_locale = message.summary_locale;
    message.bind_session_share_identity(&draft.session_shares);
    if text.trim().is_empty() && draft.uploads.is_empty() && draft.session_shares.is_empty() {
        return Err(failed("empty input"));
    }
    let app = shared.app.lock().expect("application");
    if app.input_queue().existing(id).is_some() {
        if !app
            .input_queue()
            .matches_submission(id, &message, placement, &draft)
        {
            return Err(failed("input id conflict"));
        }
        return Ok(json!({"outcome":"queued"}));
    }
    if let Some(record) = app.committed_admission(id) {
        if record.request_digest.as_deref() != Some(message.request_digest().as_str()) {
            return Err(failed("input id conflict"));
        }
        return Ok(json!({"outcome":"received"}));
    }
    let expected_round = target
        .as_deref()
        .map(|target| shared.matching_input_round(target).ok_or_else(turn_changed))
        .transpose()?;
    enqueue(
        shared,
        &app,
        id,
        message,
        draft,
        (expected_round, placement),
    )?;
    if placement == crate::input::InputPlacement::NextStep && !skip_reception {
        app.trigger_steer_reception(id, reception_locale);
    }
    Ok(json!({"outcome":"queued"}))
}

fn enqueue(
    shared: &ServeShared,
    app: &crate::TrustedProjectApplication,
    id: &str,
    mut message: crate::message::PendingMessage,
    mut draft: InputDraft,
    scheduling: (Option<u64>, crate::input::InputPlacement),
) -> Result<(), RpcError> {
    let shares = app.freeze_session_shares(&draft.session_shares, &crate::CancelToken::new())?;
    for share in shares {
        draft
            .session_share_summaries
            .push(crate::input::SessionShareSummary {
                title: share.title,
                turns: share.turns,
                characters: share.characters,
            });
        draft.frozen_shares.push(share.text.into());
    }
    app.ensure_user_images(&message)?;
    if let Some(scope) = &draft.draft_scope_id {
        let paths = shared
            .drafts
            .reserve_uploads(
                scope,
                shared.selection_generation(),
                shared.token_generation(),
                &draft.uploads,
            )
            .map_err(|e| failed(&e))?;
        message.resolve_staged_attachments(paths);
    }
    if let Err(error) = app.enqueue_input_for_round(
        id.to_owned(),
        message,
        draft.clone(),
        scheduling.0,
        scheduling.1,
    ) {
        app.release_input_draft(&draft, false);
        return Err(match error.presentation().key.as_str() {
            "input.turn_changed" => turn_changed(),
            "input.share_too_large" | "input.share_host_frame_too_large" => RpcError::from(error),
            _ => failed(&error.to_string()),
        });
    }
    Ok(())
}

fn turn_changed() -> RpcError {
    let message = crate::i18n::UiMessage::new("input.turn_changed");
    RpcError::not_pending(message.english()).with_presentation(message)
}

fn interject(
    app: &crate::TrustedProjectApplication,
    id: &str,
    version: u64,
    round: Option<u64>,
    locale: Option<crate::i18n::Locale>,
) -> Result<Value, RpcError> {
    let outcome = match app.input_queue().interject_at(id, version, round) {
        Err(error) if error == "input turn changed" => return Err(turn_changed()),
        Ok(outcome) => outcome,
        Err(error)
            if error == "input already received" && app.committed_admission(id).is_some() =>
        {
            "received"
        }
        Err(error) => return Err(failed(&error)),
    };
    if outcome == "queued" {
        app.trigger_steer_reception(id, locale);
    }
    Ok(json!({"outcome":outcome}))
}

fn mutate(
    method: &str,
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let id = string(params, "id")?;
    let version = params
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| failed("version required"))?;
    let draft_uploads: Option<Vec<String>> = params
        .get("draftUploads")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
        .map_err(|_| failed("invalid draft image selection"))?;
    let app = shared.app.lock().expect("application");
    let result = match method {
        "input.interject" => {
            let round = optional_str(params, "expectedTurn")?
                .map(|target| {
                    shared
                        .matching_input_round(&target)
                        .ok_or_else(turn_changed)
                })
                .transpose()?;
            let locale = super::protocol::message_input::summary_locale(params)?;
            return interject(&app, id, version, round, locale);
        }
        "input.update" => app
            .update_pending_input(
                id,
                version,
                serde_json::from_value(json!(params)).map_err(|_| failed("invalid input edit"))?,
                shared.selection_generation(),
                shared.token_generation(),
            )
            .map(|_| json!({})),
        "input.interrupt" => app
            .interrupt_pending_input(id, version)
            .map(|_| json!({"outcome":"interrupting"})),
        "input.delete" => app.delete_pending_input(id, version).map(|_| json!({})),
        "input.recall" => app
            .recall_pending_input(
                id,
                version,
                string(params, "draftScopeId")?,
                draft_uploads.as_deref(),
                (shared.selection_generation(), shared.token_generation()),
            )
            .map(|item| json!({"item":item})),
        _ => unreachable!(),
    };
    result.map_err(RpcError::from)
}

pub(super) fn snapshot(shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    // Reopening a desktop reattaches to the same Host. Reconcile previously
    // authorized inputs under the same admission lock, without unpausing Stop.
    let _mutation = shared.rpc_mutations.lock().expect("project RPC mutation");
    dispatch_ready(shared);
    shared
        .app
        .lock()
        .expect("application")
        .flush_input_references()
        .map_err(|e| failed(&e.to_string()))?;
    serde_json::to_value(shared.app.lock().expect("application").pending_inputs())
        .map_err(|e| failed(&e.to_string()))
}

pub(super) fn settled(shared: &Arc<ServeShared>) {
    let _mutation = shared.rpc_mutations.lock().expect("project RPC mutation");
    if let Err(error) = shared
        .app
        .lock()
        .expect("application")
        .flush_input_references()
    {
        shared.broadcast(super::state::SseFrame { event:"notice", data:super::shapes::ctl_data(&json!({"kind":"input_error","payload":{"message":error.to_string(),"presentation":crate::i18n::UiMessage::new("input.failed")}})) });
    }
    dispatch_ready(shared);
    shared.notify_queue_changed();
}

pub(super) fn dispatch_ready(shared: &Arc<ServeShared>) {
    if shared.is_shutting_down()
        || !shared.active_run_info().is_null()
        || !shared.active_compaction_info().is_null()
    {
        return;
    }
    let queue = shared.app.lock().expect("application").pending_inputs();
    if queue.paused || queue.items.is_empty() {
        return;
    }
    let rpc_id = uuid::Uuid::new_v4().to_string();
    if !shared.try_claim_run(&rpc_id, super::state::now_ms()) {
        return;
    }
    let (completion, completed) = mpsc::channel();
    let request = crate::ApplicationRunRequest {
        message: crate::message::PendingMessage::text(""),
        asker: Some(Arc::new(super::questions::ServeAsker::new(shared))),
        approver: Arc::new(approver::ServeApprover::new(Arc::clone(shared))),
        events: Box::new(FanoutSink {
            shared: shared.clone(),
        }),
        completion,
    };
    let result = shared
        .app
        .lock()
        .expect("application")
        .start_pending_input(request);
    match result {
        Ok(Some(handle)) => {
            shared.publish_run_boundary(&handle);
            shared.spawn_settler(rpc_id, completed, handle);
        }
        Ok(None) => shared.release_run_claim(),
        Err(error) => {
            shared.release_run_claim();
            shared.broadcast(super::state::SseFrame { event:"notice", data:super::shapes::ctl_data(&json!({"kind":"input_error","payload":{"message":error.to_string(),"presentation":error.presentation()}})) });
        }
    }
}

fn string<'a>(params: &'a Map<String, Value>, key: &str) -> Result<&'a str, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| failed("required input field missing"))
}

fn failed(reason: &str) -> RpcError {
    let key = match reason {
        "input already received" | "input is being received" => "input.received",
        "input changed; refresh before editing" => "input.changed",
        "an input interruption is already in progress" => "input.interrupting",
        "combined draft images exceed the existing message limit" => "input.merge_limit",
        _ => "input.failed",
    };
    RpcError::bad_request(reason).with_presentation(crate::i18n::UiMessage::new(key))
}
