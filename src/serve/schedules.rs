use super::{
    protocol::{RpcError, app_error},
    state::ServeShared,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::Arc;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    id: String,
    revision: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    id: String,
    revision: u64,
    nonce: String,
    digest: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: String,
    revision: u64,
    draft: crate::application::ScheduleDraft,
}
fn decode<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, RpcError> {
    serde_json::from_value(value.clone()).map_err(|_| {
        let m = crate::i18n::UiMessage::new("schedule.invalid_request");
        RpcError::bad_request(m.english()).with_presentation(m)
    })
}
pub(super) fn dispatch(
    shared: &Arc<ServeShared>,
    method: &str,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    let mut params = params.clone();
    params.remove("expected_selection_generation");
    let value = Value::Object(params);
    if matches!(
        method,
        "schedule.publication_target" | "schedule.publish" | "schedule.unpublish"
    ) {
        return publication(shared, method, value);
    }
    let app = shared.app.lock().expect("application lock");
    let data = match method {
        "schedule.list" => json!({"rules":app.schedules().map_err(app_error)?}),
        "schedule.deliveries" => {
            json!({"deliveries":app.schedule_deliveries().map_err(app_error)?})
        }
        "schedule.create" => {
            json!({"rule":app.schedule_create(decode(&value)?).map_err(app_error)?})
        }
        "schedule.update" => {
            let edit: Edit = decode(&value)?;
            json!({"rule":app.schedule_update(&edit.id, edit.revision, edit.draft).map_err(app_error)?})
        }
        "schedule.confirm" => {
            let c: Confirmation = decode(&value)?;
            json!({"rule":app.schedule_confirm(&c.id,c.revision,&c.nonce,&c.digest).map_err(app_error)?})
        }
        "schedule.run_now" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct RunOnce {
                id: String,
                revision: u64,
                request_id: String,
            }
            let run: RunOnce = decode(&value)?;
            json!({"delivery":app.schedule_run_now(&run.id,run.revision,&run.request_id).map_err(app_error)?})
        }
        "schedule.reload" if value["confirm"] == "reload" => {
            app.schedule_reload().map_err(app_error)?;
            json!({"reloaded":true})
        }
        _ => {
            let i: Identity = decode(&value)?;
            match method {
                "schedule.review" => {
                    json!({"review":app.schedule_review(&i.id,i.revision).map_err(app_error)?})
                }
                "schedule.pause" => {
                    json!({"rule":app.schedule_pause(&i.id,i.revision).map_err(app_error)?})
                }
                "schedule.resume" => {
                    json!({"rule":app.schedule_resume(&i.id,i.revision).map_err(app_error)?})
                }
                "schedule.delete" => {
                    app.schedule_delete(&i.id, i.revision).map_err(app_error)?;
                    json!({"deleted":true})
                }
                _ => return Err(RpcError::bad_request("unknown schedule operation")),
            }
        }
    };
    Ok(data)
}

pub(super) fn scrubber(
    shared: &ServeShared,
) -> Result<atlink_core::OutboundScrubber, crate::ApplicationError> {
    let policy = shared
        .app
        .lock()
        .expect("application lock")
        .atlink_policy()?;
    super::atlink::link::build_scrubber(shared, policy).map_err(|_| {
        crate::ApplicationError::presented(crate::i18n::UiMessage::new(
            "schedule.publication_unavailable",
        ))
    })
}
pub(super) fn sync_publications(shared: &ServeShared) -> Result<(), crate::ApplicationError> {
    if !shared
        .app
        .lock()
        .expect("application lock")
        .publication_work()?
    {
        return Ok(());
    }
    let scrub = scrubber(shared)?;
    shared
        .app
        .lock()
        .expect("application lock")
        .sync_publications(&scrub)
}
fn publication(shared: &ServeShared, method: &str, value: Value) -> Result<Value, RpcError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Stop {
        id: String,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Publish {
        id: String,
        mode: atlink_core::wire::ext::PublishMode,
        allow_followup: bool,
        confirmation: Option<String>,
    }
    if method == "schedule.unpublish" {
        let p: Stop = decode(&value)?;
        shared
            .app
            .lock()
            .expect("application lock")
            .schedule_unpublish(&p.id)
            .map_err(app_error)?;
        return Ok(json!({"stoppedLocally":true,"id":p.id}));
    }
    let p: Publish = decode(&value)?;
    if (method == "schedule.publish") != p.confirmation.is_some() {
        let m = crate::i18n::UiMessage::new("schedule.confirmation_required");
        return Err(RpcError::bad_request(m.english()).with_presentation(m));
    }
    let scrub = scrubber(shared).map_err(app_error)?;
    shared
        .app
        .lock()
        .expect("application lock")
        .publication_consent(
            &p.id,
            p.mode,
            p.allow_followup,
            &scrub,
            p.confirmation.as_deref(),
        )
        .map_err(app_error)
}
