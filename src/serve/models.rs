//! Thin model-settings projection. Errors never echo submitted configuration.
use super::{protocol::RpcError, state::ServeShared};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) fn dispatch(
    method: &str,
    params: &Value,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    if method.starts_with("model.setup.") {
        return super::model_setup::dispatch(method, params, shared);
    }
    let params = params
        .as_object()
        .ok_or_else(|| RpcError::bad_request("params must be an object"))?;
    let app = shared.app.lock().expect("application lock");
    if method.starts_with("model.handoff.") {
        return handoff(method, params, &app);
    }
    if method.starts_with("model.activation.") {
        return activation(method, params, &app);
    }
    if method.starts_with("model.preset.") {
        return preset(method, params, &app);
    }
    if method.starts_with("model.credential.") {
        return credential(method, params, &app);
    }
    match method {
        "model.thinking.cycle" => {
            if !params.is_empty() {
                return Err(RpcError::bad_request("thinking cycle accepts no fields"));
            }
            let level = app.cycle_model_thinking().map_err(failure)?;
            Ok(json!({"thinking_level":level}))
        }
        "model.settings.get" => serde_json::to_value(app.model_settings_view().map_err(failure)?)
            .map_err(|_| RpcError::internal("model settings unavailable")),
        "model.utility.get" => {
            if !params.is_empty() {
                return Err(RpcError::bad_request("utility get accepts no fields"));
            }
            serde_json::to_value(app.utility_settings_view().map_err(failure)?)
                .map_err(|_| RpcError::internal("utility settings unavailable"))
        }
        "model.utility.set" => {
            let edit = serde_json::from_value(Value::Object(params.clone()))
                .map_err(|_| RpcError::bad_request("invalid utility settings fields"))?;
            app.edit_utility_settings(edit).map_err(failure)?;
            Ok(json!({"saved": true}))
        }
        "model.profile.get" => {
            serde_json::to_value(app.model_profile_view(name(params)?).map_err(failure)?)
                .map_err(|_| RpcError::internal("model profile unavailable"))
        }
        "model.profile.save" => {
            let edit = serde_json::from_value(Value::Object(params.clone()))
                .map_err(|_| RpcError::bad_request("invalid model profile fields"))?;
            app.edit_model_profile(edit).map_err(failure)?;
            Ok(json!({"saved": true}))
        }
        "model.profile.activate" => {
            app.activate_model_profile(name(params)?)
                .map_err(failure)?
                .ok_or_else(|| RpcError::not_found("model profile not found"))?;
            Ok(json!({"activated": true}))
        }
        "model.profile.delete" => {
            app.delete_model_profile_with_fallback(name(params)?)
                .map_err(failure)?;
            Ok(json!({"deleted": true}))
        }
        _ => Err(RpcError::bad_request("unknown model method")),
    }
}

fn preset(
    method: &str,
    params: &serde_json::Map<String, Value>,
    app: &crate::application::TrustedProjectApplication,
) -> Result<Value, RpcError> {
    match method {
        "model.preset.select" => {
            let id = params
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::bad_request("preset id required"))?;
            let key = match params.get("api_key") {
                None => None,
                Some(Value::String(key)) => Some(key.clone()),
                _ => return Err(RpcError::bad_request("API key must be a string")),
            };
            // The Application validates the entry against the selected preset.
            let entry = match params.get("entry") {
                None => None,
                Some(Value::String(entry)) => Some(entry.as_str()),
                _ => return Err(RpcError::bad_request("entry must be a string")),
            };
            app.select_model_preset(id, key, entry).map_err(failure)?;
            Ok(json!({"selected": true}))
        }
        "model.preset.entry" => {
            let entry = params
                .get("entry")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::bad_request("entry required"))?;
            // An optional key is submitted with the destination entry.
            let key = match params.get("api_key") {
                None => None,
                Some(Value::String(key)) => Some(key.clone()),
                _ => return Err(RpcError::bad_request("API key must be a string")),
            };
            app.set_model_preset_entry(entry, key).map_err(failure)?;
            Ok(json!({"entry": entry}))
        }
        "model.preset.tier" => {
            if params.len() != 1 {
                return Err(RpcError::bad_request("tier selection accepts only tier"));
            }
            let tier = params
                .get("tier")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::bad_request("tier must be plus or pro"))?;
            if !matches!(tier, "plus" | "pro") {
                return Err(RpcError::bad_request("tier must be plus or pro"));
            }
            app.set_kimi_tier(tier).map_err(failure)?;
            Ok(json!({"tier": tier}))
        }
        // Hy Token Plan 套餐（2026-11-28）：同 Kimi 档位的设置页单选
        // 通道；名单切换见 presets/hy_plan.rs。
        "model.preset.hy_tier" => {
            if params.len() != 1 {
                return Err(RpcError::bad_request("hy tier selection accepts only tier"));
            }
            let tier = params
                .get("tier")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::bad_request("tier must be hy or common"))?;
            if !matches!(tier, "hy" | "common") {
                return Err(RpcError::bad_request("tier must be hy or common"));
            }
            app.set_hy_tier(tier).map_err(failure)?;
            Ok(json!({"tier": tier}))
        }
        _ => Err(RpcError::bad_request("unknown model method")),
    }
}

fn credential(
    method: &str,
    params: &serde_json::Map<String, Value>,
    app: &crate::application::TrustedProjectApplication,
) -> Result<Value, RpcError> {
    let profile = optional_text(params, "profile")?;
    let vendor = optional_text(params, "vendor")?;
    let entry = optional_text(params, "entry")?;
    match (method, profile.as_deref(), vendor.as_deref()) {
        ("model.credential.reveal", Some(profile), None) if entry.is_none() => {
            Ok(json!({"api_key": app.reveal_profile_key(profile).map_err(failure)?}))
        }
        ("model.credential.reveal", None, Some(vendor)) => Ok(json!({
            "api_key": app.reveal_preset_key(vendor, entry.as_deref()).map_err(failure)?
        })),
        ("model.credential.clear", Some(profile), None) if entry.is_none() => {
            app.clear_profile_key(profile).map_err(failure)?;
            Ok(json!({"cleared": true}))
        }
        ("model.credential.clear", None, Some(vendor)) => {
            app.clear_preset_key(vendor, entry.as_deref())
                .map_err(failure)?;
            Ok(json!({"cleared": true}))
        }
        ("model.credential.reveal" | "model.credential.clear", _, _) => {
            Err(RpcError::bad_request("name either a profile or a vendor"))
        }
        _ => Err(RpcError::bad_request("unknown model method")),
    }
}

fn optional_text(
    params: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, RpcError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(Some(value.clone())),
        Some(Value::String(_)) => Ok(None),
        _ => Err(RpcError::bad_request("credential target must be a string")),
    }
}

fn name(params: &serde_json::Map<String, Value>) -> Result<&str, RpcError> {
    params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::bad_request("profile name required"))
}

fn failure(_: crate::ApplicationError) -> RpcError {
    RpcError::bad_request(
        "model operation failed; check the route, profile name, and storage availability",
    )
}

fn handoff(
    method: &str,
    params: &serde_json::Map<String, Value>,
    app: &crate::application::TrustedProjectApplication,
) -> Result<Value, RpcError> {
    match method {
        "model.handoff.get" if params.is_empty() => app.handoff_settings_view().map_err(failure),
        "model.handoff.set" if params.len() == 1 => {
            let settings = params
                .get("settings")
                .ok_or_else(|| RpcError::bad_request("settings required"))?;
            let settings = serde_json::from_value(settings.clone())
                .map_err(|_| RpcError::bad_request("invalid handoff settings"))?;
            app.save_handoff_settings(settings)
                .map_err(super::protocol::app_error)?;
            Ok(json!({"saved": true}))
        }
        _ => Err(RpcError::bad_request("invalid handoff settings request")),
    }
}

/// 启动主机级单例「模型激活」后台线程（按配置执行自动/定时五小时限额激活）。
pub(super) fn start_model_activation(
    shared: &Arc<ServeShared>,
    shutdown: &Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let weak = Arc::downgrade(shared);
    let stop = Arc::clone(shutdown);
    let worker = std::thread::Builder::new()
        .name("clat-model-activation".into())
        .spawn(move || {
            loop {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                if stop.load(Ordering::Acquire) || shared.is_shutting_down() {
                    return;
                }
                let ctx = {
                    let app = shared.app.lock().expect("application lock");
                    app.prepare_model_activation_tick()
                };
                let coordinator = ctx.coordinator();
                let generation = ctx.generation();
                drop(shared);
                let wait = ctx.run();
                if stop.load(Ordering::Acquire) {
                    return;
                }
                coordinator.wait_timeout(generation, wait);
            }
        })
        .map_err(|error| format!("could not spawn model activation worker: {error}"))?;
    shared.register_worker(worker);
    Ok(())
}

fn activation(
    method: &str,
    params: &serde_json::Map<String, Value>,
    app: &crate::application::TrustedProjectApplication,
) -> Result<Value, RpcError> {
    match method {
        "model.activation.get" if params.is_empty() => app.model_activation_view().map_err(failure),
        "model.activation.set" if params.len() == 1 => {
            let settings = params
                .get("settings")
                .ok_or_else(|| RpcError::bad_request("settings required"))?;
            let settings = serde_json::from_value(settings.clone())
                .map_err(|_| RpcError::bad_request("invalid model activation settings"))?;
            app.save_model_activation(settings)
                .map_err(super::protocol::app_error)?;
            Ok(json!({"saved": true}))
        }
        _ => Err(RpcError::bad_request("invalid model activation request")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::protocol;
    use super::super::state::ServeShared;
    use crate::test_support::{TestBehavior, TestProviderPlugin};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn saved_model_keys_round_trip_through_credential_rpc() {
        let (storage, project_root) = crate::test_support::roots("credential-rpc");
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::create_dir_all(&project_root).unwrap();
        let application =
            crate::BootstrapApplication::open(crate::Project::new(&project_root), storage.clone())
                .unwrap()
                .with_permission_modes()
                .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
                    behavior: TestBehavior::Success,
                }))
                .unwrap();
        let preset = crate::presets::preset_by_id("k3.1-pro").unwrap();
        let mut config = crate::ModelConfig::default();
        preset.apply(&mut config);
        let mut credentials = crate::ProviderCredentials::for_protocol(config.protocol);
        credentials.set_value(0, "rpc-kimi-secret".into());
        application.save_model_state(&config, &credentials).unwrap();
        let app = Arc::new(Mutex::new(application));
        let shared = Arc::new(ServeShared::new(Arc::clone(&app), "unit".into(), 0));
        let revealed = protocol::dispatch(
            "model.credential.reveal",
            &json!({"vendor": "Kimi Coding Plan"}),
            &shared,
        )
        .unwrap();
        assert_eq!(revealed["api_key"], "rpc-kimi-secret");
        let settings = protocol::dispatch("model.settings.get", &json!({}), &shared).unwrap();
        assert!(!settings.to_string().contains("rpc-kimi-secret"));
        protocol::dispatch(
            "model.credential.clear",
            &json!({"vendor": "Kimi Coding Plan"}),
            &shared,
        )
        .unwrap();
        let after = protocol::dispatch("model.settings.get", &json!({}), &shared).unwrap();
        assert_eq!(after["current"]["credential_set"], false);
        let missing = protocol::dispatch(
            "model.credential.reveal",
            &json!({"vendor": "Kimi Coding Plan"}),
            &shared,
        )
        .unwrap_err();
        assert!(!missing.message.contains("rpc-kimi-secret"));
        {
            let locked = app.lock().unwrap();
            assert!(
                locked
                    .vendor_key(preset.protocol, preset.endpoint)
                    .is_none()
            );
        }
        drop(shared);
        let application = Arc::try_unwrap(app)
            .ok()
            .expect("sole application owner")
            .into_inner()
            .unwrap();
        application.close().unwrap();
        crate::test_support::cleanup_tree(storage.parent().unwrap());
    }
}
