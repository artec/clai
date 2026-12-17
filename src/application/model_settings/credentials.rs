//! 模型设置页对已保存 API 密钥的显式查看与清空。
//!
//! `model.settings.get` 与 `model.profile.get` 仍然只报告有没有密钥。
//! 查看和复制走 reveal，一次只返回一把密钥；清空会删掉记忆槽，并且
//! 仅当这把密钥正是当前预设路由时，才把活动路由恢复为未配置。
use super::PresetKeySlot;
use crate::presets::ModelPreset;
use crate::{ApplicationError, ModelConfig, ModelProtocol, ProviderCredentials};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
struct KeyTarget {
    vendor: &'static str,
    entry: Option<&'static str>,
    endpoint: &'static str,
    protocol: ModelProtocol,
}

struct VendorDraft {
    protocol: ModelProtocol,
    fallback: &'static str,
    slots: Vec<KeyTarget>,
}

/// 两个入口铸出不同记忆槽时才拆开。千问百炼和千问平台共用一把密钥，
/// 因此收成一条不带 entry 的记录。
fn split_entries(preset: &ModelPreset) -> Vec<(&'static str, &'static str)> {
    const CANDIDATES: &[&str] = &[
        "aliyun", "qianwen", "bigmodel", "zai", "cn", "io", "coding", "agent",
    ];
    let mut found = Vec::new();
    let mut slots = BTreeSet::new();
    for entry in CANDIDATES {
        let Some(endpoint) = crate::presets::preset_entry_endpoint(preset, entry) else {
            continue;
        };
        let Some(slot) = crate::presets::vendor_credential_slot(endpoint) else {
            continue;
        };
        if slots.insert(slot) {
            found.push((*entry, endpoint));
        }
    }
    if found.len() < 2 { Vec::new() } else { found }
}

fn key_targets() -> Vec<KeyTarget> {
    let mut drafts = std::collections::BTreeMap::<&'static str, VendorDraft>::new();
    for preset in crate::presets::MODEL_PRESETS {
        let draft = drafts.entry(preset.vendor).or_insert_with(|| VendorDraft {
            protocol: preset.protocol,
            fallback: preset.endpoint,
            slots: Vec::new(),
        });
        for (entry, endpoint) in split_entries(preset) {
            if draft.slots.iter().any(|slot| slot.entry == Some(entry)) {
                continue;
            }
            draft.slots.push(KeyTarget {
                vendor: preset.vendor,
                entry: Some(entry),
                endpoint,
                protocol: preset.protocol,
            });
        }
    }
    let mut targets = Vec::new();
    for (vendor, draft) in drafts {
        if draft.slots.len() >= 2 {
            targets.extend(draft.slots);
            continue;
        }
        targets.push(KeyTarget {
            vendor,
            entry: None,
            endpoint: draft.fallback,
            protocol: draft.protocol,
        });
    }
    targets
}

fn find_target(vendor: &str, entry: Option<&str>) -> Result<KeyTarget, ApplicationError> {
    let matches: Vec<KeyTarget> = key_targets()
        .into_iter()
        .filter(|target| target.vendor == vendor)
        .collect();
    if matches.is_empty() {
        return Err(ApplicationError::new("unknown model vendor"));
    }
    if matches.iter().all(|target| target.entry.is_none()) {
        if entry.is_some() {
            return Err(ApplicationError::new("this model vendor has one API key"));
        }
        return Ok(matches[0]);
    }
    let entry = entry.ok_or_else(|| ApplicationError::new("model entry required"))?;
    matches
        .into_iter()
        .find(|target| target.entry == Some(entry))
        .ok_or_else(|| ApplicationError::new("unknown model entry"))
}

fn nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn remembered_key(app: &crate::TrustedProjectApplication, target: KeyTarget) -> Option<String> {
    app.vendor_key(target.protocol, target.endpoint)
        .and_then(|credentials| nonempty(credentials.value(0)))
}

fn preset_slot_is_active(config: &ModelConfig, target: KeyTarget) -> bool {
    let Some(id) = config.preset.as_deref() else {
        return false;
    };
    let Some(preset) = crate::presets::preset_by_id(id) else {
        return false;
    };
    if preset.vendor != target.vendor {
        return false;
    }
    matches!(
        (
            crate::presets::vendor_credential_slot(&config.endpoint),
            crate::presets::vendor_credential_slot(target.endpoint),
        ),
        (Some(active), Some(wanted)) if active == wanted
    )
}

fn active_key(
    config: &ModelConfig,
    credentials: &ProviderCredentials,
    target: KeyTarget,
) -> Option<String> {
    if !preset_slot_is_active(config, target) {
        return None;
    }
    nonempty(credentials.value(0))
}

pub(super) fn preset_key_slots(
    app: &crate::TrustedProjectApplication,
    active: &ModelConfig,
    credentials: &ProviderCredentials,
) -> Vec<PresetKeySlot> {
    let kimi = app.control.kimi_tier();
    let hy = app.control.hy_tier();
    let visible: BTreeSet<&str> = crate::presets::MODEL_PRESETS
        .iter()
        .filter(|preset| !super::preset_hidden_by_plan_tier(preset, kimi, hy))
        .map(|preset| preset.vendor)
        .collect();
    key_targets()
        .into_iter()
        .filter(|target| visible.contains(target.vendor))
        .map(|target| PresetKeySlot {
            configured: remembered_key(app, target).is_some()
                || active_key(active, credentials, target).is_some(),
            vendor: target.vendor.to_owned(),
            entry: target.entry.map(str::to_owned),
        })
        .collect()
}

fn profile_name(name: &str) -> Result<&str, ApplicationError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ApplicationError::new("profile name required"));
    }
    Ok(name)
}

fn control_failure(error: impl std::fmt::Display) -> ApplicationError {
    ApplicationError::new(error.to_string())
}

impl crate::TrustedProjectApplication {
    pub(crate) fn reveal_preset_key(
        &self,
        vendor: &str,
        entry: Option<&str>,
    ) -> Result<String, ApplicationError> {
        let target = find_target(vendor, entry)?;
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (config, credentials) = self.model_state()?;
        remembered_key(self, target)
            .or_else(|| active_key(&config, &credentials, target))
            .ok_or_else(|| ApplicationError::new("api key is not set"))
    }

    /// 先删记忆槽，再把活动预设的密钥写成空。空保存不会把密钥写回去。
    pub(crate) fn clear_preset_key(
        &self,
        vendor: &str,
        entry: Option<&str>,
    ) -> Result<(), ApplicationError> {
        let target = find_target(vendor, entry)?;
        let slot = crate::presets::vendor_credential_slot(target.endpoint)
            .ok_or_else(|| ApplicationError::new("unknown model vendor"))?;
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (config, mut credentials) = self.model_state()?;
        let active = preset_slot_is_active(&config, target);
        self.control
            .delete_vendor_key(slot)
            .map_err(control_failure)?;
        if active {
            credentials.set_value(0, String::new());
            self.save_model_state_locked(&config, &credentials)?;
        } else {
            self.host_storage.publish_model_settings();
        }
        Ok(())
    }

    pub(crate) fn reveal_profile_key(&self, name: &str) -> Result<String, ApplicationError> {
        let name = profile_name(name)?;
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (_config, credentials) = self
            .load_model_profile(name)?
            .ok_or_else(|| ApplicationError::new("model profile not found"))?;
        nonempty(credentials.value(0)).ok_or_else(|| ApplicationError::new("api key is not set"))
    }

    pub(crate) fn clear_profile_key(&self, name: &str) -> Result<(), ApplicationError> {
        let name = profile_name(name)?;
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (config, mut credentials) = self
            .load_model_profile(name)?
            .ok_or_else(|| ApplicationError::new("model profile not found"))?;
        credentials.set_value(0, String::new());
        self.save_model_profile_locked(name, &config, &credentials)?;
        if self.active_model_profile()?.as_deref() == Some(name) {
            let Some((config, credentials)) = self
                .control
                .activate_profile(name)
                .map_err(control_failure)?
            else {
                return Err(ApplicationError::new("model profile not found"));
            };
            self.host_storage.publish_models(&config, &credentials);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ModelProfileEdit, ModelSettingsView};

    fn save_preset(
        app: &crate::TrustedProjectApplication,
        id: &str,
        endpoint: Option<&str>,
        key: &str,
    ) {
        let preset = crate::presets::preset_by_id(id).expect("preset");
        let mut config = crate::ModelConfig::default();
        preset.apply(&mut config);
        if let Some(endpoint) = endpoint {
            config.endpoint = endpoint.to_owned();
        }
        let mut credentials = crate::ProviderCredentials::for_protocol(config.protocol);
        credentials.set_value(0, key.to_owned());
        app.save_model_state(&config, &credentials).unwrap();
    }

    fn remembered(
        app: &crate::TrustedProjectApplication,
        id: &str,
        endpoint: Option<&str>,
    ) -> Option<String> {
        let preset = crate::presets::preset_by_id(id).expect("preset");
        let endpoint = endpoint.unwrap_or(preset.endpoint);
        app.vendor_key(preset.protocol, endpoint)
            .and_then(|credentials| credentials.value(0).map(str::to_owned))
            .filter(|key| !key.trim().is_empty())
    }

    fn configured(view: &ModelSettingsView, vendor: &str, entry: Option<&str>) -> bool {
        view.preset_keys
            .iter()
            .any(|slot| slot.vendor == vendor && slot.entry.as_deref() == entry && slot.configured)
    }

    fn vendor_slots(app: &crate::TrustedProjectApplication) {
        save_preset(app, "k3.1-pro", None, "kimi-secret");
        save_preset(app, "deepseek-flash", None, "deepseek-secret");
        let view = app.model_settings_view().unwrap();
        let encoded = serde_json::to_string(&view).unwrap();
        assert!(!encoded.contains("kimi-secret"), "{encoded}");
        assert!(!encoded.contains("deepseek-secret"), "{encoded}");
        assert!(configured(&view, "Kimi Coding Plan", None));
        assert!(configured(&view, "DeepSeek", None));
        assert!(view.current.credential_set);
        assert!(
            view.preset_keys
                .iter()
                .any(|slot| { slot.vendor == "Qwen Token Plan" && slot.entry.is_none() })
        );
        assert_eq!(
            view.preset_keys
                .iter()
                .filter(|slot| slot.vendor == "Qwen Token Plan")
                .count(),
            1
        );
        assert!(
            app.reveal_preset_key("Kimi Coding Plan", Some("zai"))
                .is_err()
        );
        assert_eq!(
            app.reveal_preset_key("Kimi Coding Plan", None).unwrap(),
            "kimi-secret"
        );
        assert_eq!(
            app.reveal_preset_key("DeepSeek", None).unwrap(),
            "deepseek-secret"
        );
        app.clear_preset_key("Kimi Coding Plan", None).unwrap();
        assert!(remembered(app, "k3.1-pro", None).is_none());
        assert_eq!(
            remembered(app, "deepseek-flash", None).as_deref(),
            Some("deepseek-secret")
        );
        assert!(app.model_settings_view().unwrap().current.credential_set);
        app.clear_preset_key("DeepSeek", None).unwrap();
        assert!(remembered(app, "deepseek-flash", None).is_none());
        assert!(!app.model_settings_view().unwrap().current.credential_set);
        assert!(app.reveal_preset_key("DeepSeek", None).is_err());
    }

    fn glm_slots(app: &crate::TrustedProjectApplication) {
        let zai = crate::presets::GlmCodingEntry::Zai.endpoint();
        let domestic = crate::presets::GlmCodingEntry::BigModel.endpoint();
        save_preset(app, "glm-5.3", None, "glm-domestic-secret");
        save_preset(app, "glm-5.3", Some(zai), "glm-zai-secret");
        let view = app.model_settings_view().unwrap();
        assert_eq!(
            view.preset_keys
                .iter()
                .filter(|slot| slot.vendor == "GLM Coding Plan")
                .count(),
            2
        );
        assert!(configured(&view, "GLM Coding Plan", Some("bigmodel")));
        assert!(configured(&view, "GLM Coding Plan", Some("zai")));
        assert!(app.clear_preset_key("GLM Coding Plan", None).is_err());
        assert_eq!(
            remembered(app, "glm-5.3", Some(domestic)).as_deref(),
            Some("glm-domestic-secret")
        );
        app.clear_preset_key("GLM Coding Plan", Some("zai"))
            .unwrap();
        assert!(remembered(app, "glm-5.3", Some(zai)).is_none());
        assert_eq!(
            remembered(app, "glm-5.3", Some(domestic)).as_deref(),
            Some("glm-domestic-secret")
        );
        let view = app.model_settings_view().unwrap();
        assert!(!view.current.credential_set);
        assert!(configured(&view, "GLM Coding Plan", Some("bigmodel")));
        assert!(!configured(&view, "GLM Coding Plan", Some("zai")));
        assert_eq!(
            app.reveal_preset_key("GLM Coding Plan", Some("bigmodel"))
                .unwrap(),
            "glm-domestic-secret"
        );
    }

    fn profile_key(app: &crate::TrustedProjectApplication) {
        app.edit_model_profile(ModelProfileEdit {
            name: "Local".into(),
            protocol: crate::ModelProtocol::OpenAiCompatible,
            model: "local-test".into(),
            endpoint: "http://127.0.0.1:9/v1".into(),
            request_path: "/chat/completions".into(),
            api_key: Some("profile-secret".into()),
            limits: None,
            tuning: None,
            auth: None,
            extra_headers: None,
            extra_body: None,
        })
        .unwrap();
        let encoded = serde_json::to_string(&app.model_profile_view("Local").unwrap()).unwrap();
        assert!(!encoded.contains("profile-secret"), "{encoded}");
        assert_eq!(app.reveal_profile_key("Local").unwrap(), "profile-secret");
        assert!(app.reveal_profile_key("missing").is_err());
        app.activate_model_profile("Local").unwrap();
        assert!(app.model_settings_view().unwrap().current.credential_set);
        app.clear_profile_key("Local").unwrap();
        let view = app.model_settings_view().unwrap();
        assert_eq!(view.active_profile.as_deref(), Some("Local"));
        assert!(!view.current.credential_set);
        assert!(
            !app.model_profile_view("Local")
                .unwrap()
                .unwrap()
                .credential_set
        );
        assert_eq!(
            remembered(
                app,
                "glm-5.3",
                Some(crate::presets::GlmCodingEntry::BigModel.endpoint())
            )
            .as_deref(),
            Some("glm-domestic-secret")
        );
    }

    #[test]
    fn saved_model_keys_can_be_revealed_and_cleared_without_riding_along() {
        for method in ["model.credential.reveal", "model.credential.clear"] {
            assert!(
                crate::serve::protocol::RPC_METHODS.contains(&method),
                "{method} missing from RPC_METHODS"
            );
        }
        let (root, mut host, first, _) =
            crate::application::host_tests::fixture("saved-model-keys");
        let project = host.attach(first).unwrap();
        let app = project.lock().unwrap();
        vendor_slots(&app);
        glm_slots(&app);
        profile_key(&app);
        drop(app);
        drop(project);
        host.close().unwrap();
        crate::test_support::cleanup_tree(&root);
    }
}
