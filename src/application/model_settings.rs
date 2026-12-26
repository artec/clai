//! Transport-neutral model editing contract. Ordinary reads stay redacted.
//! The Models page reveals or clears one saved key through explicit methods.
use super::*;
use crate::presets::{
    GlmCodingEntry, MiniMaxPlanEntry, ModelPreset, VaPlanEntry, preset_accepts_endpoint,
    preset_entry_endpoint, qwen_entry_endpoint, qwen_entry_for_key, qwen_token_plan_entry,
};
use crate::{ModelConfig, ModelProtocol, ProviderCredentials};
use serde::{Deserialize, Serialize};

mod tuning;
use tuning::ModelProfileTuning;
mod auth;
use auth::ModelProfileAuth;
mod body;
mod credentials;
mod headers;
pub(super) mod setup;
pub use setup::{ModelSetupOperation, ModelSetupView};

#[derive(Clone, Serialize, Deserialize)]
pub struct ModelSettingsView {
    pub current: ModelRouteView,
    pub active_profile: Option<String>,
    pub profiles: Vec<String>,
    #[serde(default)]
    pub profile_image_input: std::collections::BTreeMap<String, bool>,
    pub presets: Vec<ModelPresetView>,
    #[serde(default)]
    pub qwen_entry: String,
    #[serde(default)]
    pub glm_entry: String,
    /// MiniMax M Plan 入口（"cn"/"io"，2026-12-03；GLM 同款单选回显）。
    #[serde(default)]
    pub minimax_entry: String,
    /// VA Coding/Agent Plan 入口（"coding"/"agent"，2026-12-05；同款
    /// 单选回显——同一份预设表、两个订阅端点各自发 Key）。
    #[serde(default)]
    pub va_entry: String,
    #[serde(default)]
    pub kimi_tier: String,
    /// Hy Token Plan 套餐（2026-11-28，"hy"/"common"；旧 Host 缺省 hy）。
    #[serde(default)]
    pub hy_tier: String,
    /// Saved-key flags for the Models page. The key itself stays on reveal.
    #[serde(default)]
    pub preset_keys: Vec<PresetKeySlot>,
    pub utility: UtilitySettingsView,
}

/// Whether a built-in vendor slot already has a saved API key.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct PresetKeySlot {
    pub vendor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    pub configured: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct UtilitySettingsView {
    pub naming_enabled: bool,
    #[serde(default = "automatic_followups_default")]
    pub summary_enabled: bool,
    pub suggestions_enabled: bool,
    #[serde(default = "automatic_followups_default")]
    pub automatic_followups: bool,
    #[serde(default = "automatic_followups_default")]
    pub steer_reception_enabled: bool,
    pub profile: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UtilitySettingsEdit {
    pub naming_enabled: bool,
    pub summary_enabled: Option<bool>,
    pub suggestions_enabled: bool,
    #[serde(default = "automatic_followups_default")]
    pub automatic_followups: bool,
    #[serde(default)]
    pub steer_reception_enabled: Option<bool>,
    pub profile: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ModelPresetView {
    pub id: String,
    pub name: String,
    pub vendor: String,
    #[serde(default)]
    pub image_input: bool,
}

/// Deliberately not ModelConfig: headers, bodies, auth prefixes and credentials
/// may contain secrets. Those fields never enter this read model. A saved key
/// is returned only by the explicit reveal call.
#[derive(Clone, Serialize, Deserialize)]
pub struct ModelRouteView {
    #[serde(default)]
    pub thinking_levels: Vec<crate::ThinkingLevel>,
    #[serde(default)]
    pub thinking_level: Option<crate::ThinkingLevel>,
    pub protocol: ModelProtocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_family: Option<crate::ModelFamily>,
    pub model: String,
    /// 与运行快照 `RunModelSnapshot::vendor` 同源的厂商显示 key：模型选
    /// 择器"当前"行与每轮模型请求行显示同一厂商名；无匹配预设时为
    /// None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    pub endpoint: String,
    pub request_path: String,
    pub preset: Option<String>,
    pub credential_set: bool,
    pub advanced_settings_present: bool,
    #[serde(default)]
    pub auth_edit_supported: bool,
    #[serde(default)]
    pub extra_headers_edit_supported: bool,
    #[serde(default)]
    pub extra_body_edit_supported: bool,
    #[serde(default)]
    pub image_input: bool,
    #[serde(default)]
    pub route_redacted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<ModelProfileLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuning: Option<ModelProfileTuning>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelProfileLimits {
    pub output_limit: Option<u32>,
    pub max_context_tokens: Option<u32>,
    pub run_token_budget: Option<u64>,
}

impl ModelProfileLimits {
    fn validate(&self) -> Result<(), ApplicationError> {
        if self.output_limit == Some(0) || self.max_context_tokens.is_some_and(|value| value < 4096)
        {
            return Err(ApplicationError::new("invalid model limits"));
        }
        Ok(())
    }

    fn apply(self, config: &mut ModelConfig) {
        config.migrate_legacy_overrides();
        config.output_limit = self.output_limit;
        config.max_context_tokens = self.max_context_tokens;
        config.run_token_budget = self.run_token_budget;
        config.overrides.output_limit = self
            .output_limit
            .map_or(crate::Override::Clear, crate::Override::Set);
        config.overrides.max_context_tokens = self
            .max_context_tokens
            .map_or(crate::Override::Clear, crate::Override::Set);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelProfileEdit {
    pub name: String,
    pub protocol: ModelProtocol,
    #[serde(default)]
    pub model_family: crate::Override<crate::ModelFamily>,
    pub model: String,
    pub endpoint: String,
    pub request_path: String,
    /// Omitted preserves an existing key only for the exact same endpoint.
    /// Empty explicitly clears; a changed route never inherits another key.
    pub api_key: Option<String>,
    /// Omitted by older clients: retain the existing route's limits.
    pub limits: Option<ModelProfileLimits>,
    /// Only explicit Set/Clear entries update the matching field.
    pub tuning: Option<ModelProfileTuning>,
    /// Write-only replacements; omitted entries preserve same-route fields.
    pub auth: Option<ModelProfileAuth>,
    /// Write-only whole-map replacement; omission preserves the same route.
    pub extra_headers: Option<serde_json::Value>,
    /// Whole-object replacement also relinquishes typed thinking ownership.
    pub extra_body: Option<serde_json::Value>,
}

impl TrustedProjectApplication {
    pub fn cycle_model_thinking(&self) -> Result<crate::ThinkingLevel, ApplicationError> {
        self.update_model_config(|config| {
            let vendor = config.vendor();
            let current =
                crate::effective_thinking_level(config).unwrap_or(crate::ThinkingLevel::High);
            // OC-17：按该模型的阶梯循环（网关 effort 数组逐模型收窄）。
            let next = crate::next_thinking_level_for(vendor, &config.model, current)
                .ok_or_else(|| ApplicationError::new("model has no adjustable thinking levels"))?;
            config.thinking_level = Some(next);
            config.overrides_version = Some(1);
            config.overrides.thinking_level = crate::Override::Set(next);
            crate::apply_thinking_level(&mut config.extra_body, vendor, &config.model, next);
            Ok(next)
        })
    }

    pub(crate) fn update_model_config<T, E: From<ApplicationError>>(
        &self,
        update: impl FnOnce(&mut ModelConfig) -> Result<T, E>,
    ) -> Result<T, E> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (mut config, credentials) = self.model_state()?;
        let result = update(&mut config)?;
        self.save_model_state_locked(&config, &credentials)?;
        Ok(result)
    }
    pub(super) fn probe_model_snapshot(
        &self,
    ) -> Result<(ModelConfig, ProviderCredentials, u64), ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (config, credentials) = self.model_state()?;
        Ok((config, credentials, self.host_storage.model_revision()))
    }
    pub fn model_settings_view(&self) -> Result<ModelSettingsView, ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (config, credentials) = self.model_state()?;
        let profiles = self.list_model_profiles()?;
        let profile_image_input = profiles
            .iter()
            .filter_map(|profile| {
                self.load_model_profile(&profile.name)
                    .ok()
                    .flatten()
                    .map(|(config, _)| {
                        (
                            profile.name.clone(),
                            config.capabilities.accepts_image_input(),
                        )
                    })
            })
            .collect();
        Ok(ModelSettingsView {
            current: route_view(&config, &credentials),
            active_profile: self.active_model_profile()?,
            profiles: profiles.into_iter().map(|item| item.name).collect(),
            profile_image_input,
            presets: self.visible_presets(),
            preset_keys: credentials::preset_key_slots(self, &config, &credentials),
            // VP-2C 单选回显的单一事实源（2026-11-21 负责人报告"设置页
            // 单选显示百炼但实际记忆千问"）：当前模型是 Qwen Token Plan
            // 预设时按配置端点；否则按 "Qwen" 记忆槽 key 平台前缀
            // （INV-VC8 同源）；无 key → 百炼默认。
            qwen_entry: qwen_token_plan_entry(&config.endpoint)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let remembered = self
                        .vendor_key(
                            config.protocol,
                            crate::presets::QWEN_TOKEN_PLAN_ALIYUN_ENDPOINT,
                        )
                        .and_then(|credentials| credentials.value(0).map(str::to_owned))
                        .unwrap_or_default();
                    qwen_entry_for_key(&remembered).to_owned()
                }),
            glm_entry: GlmCodingEntry::from_preset_config(&config)
                .unwrap_or_else(|| self.control.glm_entry())
                .as_str()
                .to_owned(),
            minimax_entry: MiniMaxPlanEntry::from_preset_config(&config)
                .unwrap_or_else(|| self.control.minimax_entry())
                .as_str()
                .to_owned(),
            va_entry: VaPlanEntry::from_preset_config(&config)
                .unwrap_or_else(|| self.control.va_entry())
                .as_str()
                .to_owned(),
            kimi_tier: self.control.kimi_tier().as_str().to_owned(),
            hy_tier: self.control.hy_tier().as_str().to_owned(),
            utility: self.utility_settings_view_locked()?,
        })
    }

    fn visible_presets(&self) -> Vec<ModelPresetView> {
        let kimi = self.control.kimi_tier();
        let hy = self.control.hy_tier();
        crate::presets::MODEL_PRESETS
            .iter()
            // 订阅档位可见性（2026-11-28）：Kimi Plus 档隐藏 Pro
            // 门槛预设、Hy 档隐藏通用套餐预设——web/desktop 从本
            // 视图取名单，与 TUI picker/editor 同源
            //（hidden_by_plan_tier 单一规则）。
            .filter(|preset| !preset_hidden_by_plan_tier(preset, kimi, hy))
            .map(|preset| ModelPresetView {
                id: preset.id.into(),
                name: preset.name.into(),
                vendor: preset.vendor.into(),
                image_input: preset.owned_capabilities().accepts_image_input(),
            })
            .collect()
    }

    pub fn utility_settings_view(&self) -> Result<UtilitySettingsView, ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        self.utility_settings_view_locked()
    }

    fn utility_settings_view_locked(&self) -> Result<UtilitySettingsView, ApplicationError> {
        let settings = self.config.load_utility_settings().map_err(store_error)?;
        Ok(UtilitySettingsView {
            naming_enabled: settings.naming_enabled,
            summary_enabled: settings.summary_enabled,
            suggestions_enabled: settings.suggestions_enabled,
            automatic_followups: settings.automatic_followups,
            steer_reception_enabled: settings.steer_reception_enabled,
            profile: settings.profile,
        })
    }

    pub fn edit_utility_settings(&self, edit: UtilitySettingsEdit) -> Result<(), ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let profile = edit
            .profile
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        let current = self.config.load_utility_settings().map_err(store_error)?;
        let summary_enabled = edit.summary_enabled.unwrap_or(current.summary_enabled);
        let steer_reception_enabled = edit
            .steer_reception_enabled
            .unwrap_or(current.steer_reception_enabled);
        self.config
            .save_utility_settings(crate::plugins::services::UtilitySettings {
                naming_enabled: edit.naming_enabled,
                summary_enabled,
                suggestions_enabled: edit.suggestions_enabled,
                automatic_followups: edit.automatic_followups,
                steer_reception_enabled,
                profile,
            })
            .map_err(store_error)?;
        if !edit.automatic_followups {
            self.cancel_followups();
        }
        if !steer_reception_enabled {
            self.cancel_steer_receptions();
        }
        self.host_storage.publish_model_settings();
        Ok(())
    }

    pub fn model_profile_view(
        &self,
        name: &str,
    ) -> Result<Option<ModelRouteView>, ApplicationError> {
        Ok(self
            .load_model_profile(name)?
            .map(|(config, credentials)| route_view(&config, &credentials)))
    }

    pub fn select_model_preset(
        &self,
        id: &str,
        api_key: Option<String>,
        entry: Option<&str>,
    ) -> Result<(), ApplicationError> {
        let preset = crate::presets::preset_by_id(id)
            .ok_or_else(|| ApplicationError::new("unknown model preset"))?;
        // 档位门槛（2026-11-28）：选择面已隐藏的预设不允许绕过视图
        // 直接选入（RPC 直呼 model.preset.select 同样拒）。
        if preset_hidden_by_plan_tier(preset, self.control.kimi_tier(), self.control.hy_tier()) {
            return Err(ApplicationError::new(
                "model preset requires a Kimi Pro plan or above",
            ));
        }
        validate_key(api_key.as_deref())?;
        let entry_endpoint = entry
            .map(|entry| resolve_preset_entry(preset, entry))
            .transpose()?;
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        // Without an explicit choice, keep the active built-in entry or restore
        // the vendor's remembered entry when switching back. 双入口厂商
        //（GLM/MiniMax，2026-12-03 泛化）只在当前配置本身就是同族预设
        // 配置时携带其端点——换厂商不携带，回退记忆入口。
        let carried_endpoint = self
            .model_state()
            .ok()
            .filter(|(config, _)| carries_active_entry(config, preset))
            .map(|(config, _)| config.endpoint)
            .filter(|endpoint| preset_accepts_endpoint(preset, endpoint));
        let mut config = ModelConfig::default();
        preset.apply(&mut config);
        apply_kimi_tier(&mut config, self.control.kimi_tier());
        config.endpoint = entry_endpoint
            .or(carried_endpoint.as_deref())
            .unwrap_or_else(|| self.remembered_preset_endpoint(preset))
            .into();
        let mut credentials = self
            .vendor_key(config.protocol, &config.endpoint)
            .unwrap_or_else(|| ProviderCredentials::for_protocol(config.protocol));
        if let Some(key) = api_key {
            credentials.set_value(0, key);
        }
        self.save_model_state_locked(&config, &credentials)
    }

    /// The GLM Coding Plan choice applies to all its built-in presets.
    pub fn glm_preset_endpoint(&self, preset: &ModelPreset) -> Option<&'static str> {
        GlmCodingEntry::from_endpoint(preset.endpoint)?;
        Some(self.control.glm_entry().endpoint())
    }

    /// The MiniMax M Plan choice applies to all its built-in presets
    ///（2026-12-03，GLM 同款）。
    pub fn minimax_preset_endpoint(&self, preset: &ModelPreset) -> Option<&'static str> {
        MiniMaxPlanEntry::from_endpoint(preset.endpoint)?;
        Some(self.control.minimax_entry().endpoint())
    }

    /// The VA Coding/Agent Plan choice applies to all its built-in
    /// presets（2026-12-05，GLM/MiniMax 同款）。
    pub fn va_preset_endpoint(&self, preset: &ModelPreset) -> Option<&'static str> {
        VaPlanEntry::from_endpoint(preset.endpoint)?;
        Some(self.control.va_entry().endpoint())
    }

    fn remembered_preset_endpoint(&self, preset: &ModelPreset) -> &'static str {
        if let Some(endpoint) = self.glm_preset_endpoint(preset) {
            return endpoint;
        }
        if let Some(endpoint) = self.minimax_preset_endpoint(preset) {
            return endpoint;
        }
        if let Some(endpoint) = self.va_preset_endpoint(preset) {
            return endpoint;
        }
        if qwen_token_plan_entry(preset.endpoint).is_some() {
            return self
                .vendor_key(preset.protocol, preset.endpoint)
                .as_ref()
                .and_then(|credentials| credentials.value(0))
                .and_then(|key| qwen_entry_endpoint(qwen_entry_for_key(key)))
                .unwrap_or(preset.endpoint);
        }
        preset.endpoint
    }

    /// Switch the active preset's entry while preserving its model overrides.
    pub fn set_model_preset_entry(
        &self,
        entry: &str,
        api_key: Option<String>,
    ) -> Result<(), ApplicationError> {
        validate_key(api_key.as_deref())?;
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (mut config, mut credentials) = self.model_state()?;
        let preset = super::dto::matching_preset(&config)
            .ok_or_else(|| ApplicationError::new("the active model is not a built-in preset"))?;
        let endpoint = resolve_preset_entry(preset, entry)?;
        // 双入口厂商（GLM/MiniMax/VA）各自入口独立 Key 槽：切到另一入口
        // 时重载目标槽的既有 Key（无则空凭据，待用户填写）。
        let dual_slot_entry = GlmCodingEntry::from_endpoint(endpoint).is_some()
            || MiniMaxPlanEntry::from_endpoint(endpoint).is_some()
            || VaPlanEntry::from_endpoint(endpoint).is_some();
        if dual_slot_entry && config.endpoint != endpoint {
            credentials = self
                .vendor_key(config.protocol, endpoint)
                .unwrap_or_else(|| ProviderCredentials::for_protocol(config.protocol));
        }
        config.endpoint = endpoint.into();
        if let Some(key) = api_key {
            credentials.set_value(0, key);
        }
        self.save_model_state_locked(&config, &credentials)
    }

    /// Kimi subscription is a persisted vendor preference, not an API guess.
    pub fn set_kimi_tier(&self, value: &str) -> Result<(), ApplicationError> {
        let tier = crate::control_storage::settings::KimiTier::parse(value)
            .ok_or_else(|| ApplicationError::new("tier must be plus or pro"))?;
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (mut config, credentials) = self.model_state()?;
        // 降档守卫（2026-11-28）：当前路由是 Pro 门槛预设时拒绝降
        // Plus——否则档位 stamp 会把 Plus 窗口写进一个该档位根本不可
        // 调用的模型，下一次运行才在端点侧失败。先换模型再降档。
        if let Some(preset) = super::dto::matching_preset(&config)
            && preset.vendor == "Kimi Coding Plan"
            && preset.hidden_by_plan_tier(tier.as_str())
        {
            return Err(ApplicationError::new(
                "the active model requires a Kimi Pro plan or above; switch models before downgrading",
            ));
        }
        self.control
            .set_kimi_tier(tier)
            .map_err(|error| ApplicationError::new(error.to_string()))?;
        let active = super::dto::matching_preset(&config)
            .is_some_and(|preset| preset.vendor == "Kimi Coding Plan");
        if active {
            apply_kimi_tier(&mut config, tier);
            self.host_storage.publish_models(&config, &credentials);
        } else {
            self.host_storage.publish_model_settings();
        }
        Ok(())
    }

    /// Hy Token Plan 套餐（2026-11-28）：同为持久厂商偏好。套餐只切
    /// 换选择面名单（通用含第三方八模型），不改窗口——无 stamp；降档
    /// 守卫同 Kimi：活动模型是通用门槛预设时拒绝降回 Hy。
    pub fn set_hy_tier(&self, value: &str) -> Result<(), ApplicationError> {
        let tier = crate::control_storage::settings::HyTier::parse(value)
            .ok_or_else(|| ApplicationError::new("tier must be hy or common"))?;
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (config, _credentials) = self.model_state()?;
        if let Some(preset) = super::dto::matching_preset(&config)
            && preset.vendor == "Hy Token Plan"
            && preset.hidden_by_plan_tier(tier.as_str())
        {
            return Err(ApplicationError::new(
                "the active model requires the Hy common plan; switch models before downgrading",
            ));
        }
        self.control
            .set_hy_tier(tier)
            .map_err(|error| ApplicationError::new(error.to_string()))?;
        self.host_storage.publish_model_settings();
        Ok(())
    }
    pub fn edit_model_profile(&self, edit: ModelProfileEdit) -> Result<(), ApplicationError> {
        let _update = self
            .host_storage
            .model_updates
            .lock()
            .expect("model updates");
        let (name, config, credentials) = self.prepare_model_profile(edit)?;
        self.save_model_profile_locked(&name, &config, &credentials)
    }

    fn prepare_model_profile(
        &self,
        edit: ModelProfileEdit,
    ) -> Result<(String, ModelConfig, ProviderCredentials), ApplicationError> {
        validate_edit(&edit)?;
        let old = self.load_model_profile(&edit.name)?;
        let unchanged = old.as_ref().is_some_and(|(config, _)| {
            config.protocol == edit.protocol
                && config.endpoint == edit.endpoint
                && config.request_path == edit.request_path
                && config.model == edit.model
        });
        let (mut config, mut credentials) = if unchanged {
            old.expect("existing unchanged route")
        } else {
            (
                ModelConfig::default(),
                ProviderCredentials::for_protocol(edit.protocol),
            )
        };
        config.preset = None;
        config.protocol = edit.protocol;
        match edit.model_family {
            crate::Override::Inherit => {}
            crate::Override::Set(family) => config.model_family = Some(family),
            crate::Override::Clear => config.model_family = None,
        }
        config.model = edit.model;
        config.endpoint = edit.endpoint;
        config.request_path = edit.request_path;
        if let Some(headers) = edit.extra_headers {
            config.extra_headers = headers;
        }
        if let Some(auth) = edit.auth {
            auth.apply(&mut config);
        }
        if let Some(limits) = edit.limits {
            limits.apply(&mut config);
        }
        if let Some(tuning) = edit.tuning {
            tuning.apply(&mut config);
        }
        if let Some(body) = edit.extra_body {
            body::apply(body, &mut config);
        }
        if let Some(key) = edit.api_key {
            credentials.set_value(0, key);
        }
        Ok((edit.name, config, credentials))
    }
}

fn route_view(config: &ModelConfig, credentials: &ProviderCredentials) -> ModelRouteView {
    ModelRouteView {
        // OC-17：逐模型阶梯（网关 effort 数组按模型收窄）。
        thinking_levels: crate::model_thinking_levels(config.vendor(), &config.model).to_vec(),
        thinking_level: crate::effective_thinking_level(config),
        auth_edit_supported: true,
        extra_headers_edit_supported: true,
        extra_body_edit_supported: true,
        tuning: Some(ModelProfileTuning::from_config(config)),
        limits: Some(ModelProfileLimits {
            output_limit: config.output_limit,
            max_context_tokens: config.max_context_tokens,
            run_token_budget: config.run_token_budget,
        }),
        route_redacted: public_url(&config.endpoint) != config.endpoint
            || config.request_path.contains(['?', '#']),
        image_input: config.capabilities.accepts_image_input(),
        protocol: config.protocol,
        model_family: config.model_family,
        model: config.model.clone(),
        vendor: super::dto::route_vendor_key(config).map(str::to_owned),
        endpoint: public_url(&config.endpoint),
        request_path: config
            .request_path
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .into(),
        preset: config.preset.clone(),
        credential_set: credentials.value(0).is_some_and(|key| !key.is_empty()),
        advanced_settings_present: config
            .extra_headers
            .as_object()
            .is_some_and(|map| !map.is_empty())
            || config
                .extra_body
                .as_object()
                .is_some_and(|map| !map.is_empty()),
    }
}

fn public_url(endpoint: &str) -> String {
    let Ok(mut url) = url::Url::parse(endpoint) else {
        return String::new();
    };
    if url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        return endpoint.to_owned();
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.to_string().trim_end_matches('/').to_owned()
}

/// The explicit account choice wins over old Kimi model overrides and
/// applies to both built-in Kimi Coding Plan presets, never custom routes.
/// `kimi-for-coding`（K2.8 Preview）豁免档位门槛：官方 Kimi Code 模型表
/// 的最高 1,048,576 无档位注记（Plus 及以上可用），k3.1-pro 的 1M
/// 才是 Pro/Allegretto 解锁项。负责人裁定 2026-11-21 放开实测，
/// Plus 档真机验证通过（端点受理 1M 长上下文）——豁免转正，非实验态。
/// 订阅档位可见性的 typed 入口（2026-11-28）：规则本体在
/// [`ModelPreset::hidden_by_plan_tier`]（单一 home）；按预设厂商取
/// 对应套餐设置（Kimi→KimiTier，Hy→HyTier），其余厂商无档位机制。
pub(super) fn preset_hidden_by_plan_tier(
    preset: &ModelPreset,
    kimi: crate::control_storage::settings::KimiTier,
    hy: crate::control_storage::settings::HyTier,
) -> bool {
    match preset.vendor {
        "Kimi Coding Plan" => preset.hidden_by_plan_tier(kimi.as_str()),
        "Hy Token Plan" => preset.hidden_by_plan_tier(hy.as_str()),
        _ => false,
    }
}

pub(super) fn apply_kimi_tier(
    config: &mut ModelConfig,
    tier: crate::control_storage::settings::KimiTier,
) {
    let Some(preset) = super::dto::matching_preset(config) else {
        return;
    };
    if preset.vendor != "Kimi Coding Plan" {
        return;
    }
    // 全 1M 无档位注记的模型（官方 Kimi Code 模型表门槛列无「1M：
    // Pro 及以上」限定）：kimi-for-coding（K2.8 Preview）与
    // k3.2-flash（2026-12-24 换代接入——Flash 档 Plus 即全 1M，与
    // k3.1-pro/k3 的 Pro+ 解锁 1M 不同）。其余模型按档位 stamp。
    let window = if preset.id == "kimi-for-coding" || preset.id == "k3.2-flash" {
        1_048_576
    } else {
        tier.context_window()
    };
    config.max_context_tokens = Some(window);
    config.overrides_version = Some(1);
    config.overrides.max_context_tokens = crate::Override::Set(window);
}
pub(super) fn resolve_preset_entry(
    preset: &ModelPreset,
    entry: &str,
) -> Result<&'static str, ApplicationError> {
    preset_entry_endpoint(preset, entry)
        .ok_or_else(|| ApplicationError::new("entry is not supported by this model preset"))
}

/// 双入口厂商（GLM/MiniMax）的携带判据：只有当前配置本身就是同族
/// 预设配置时才携带其端点（同族内换模型保入口；跨厂商换模型回退
/// 记忆入口）。非双入口预设恒真（原 GLM 单族判据的泛化，语义不变）。
fn carries_active_entry(config: &ModelConfig, preset: &ModelPreset) -> bool {
    if GlmCodingEntry::from_endpoint(preset.endpoint).is_some() {
        return GlmCodingEntry::from_preset_config(config).is_some();
    }
    if MiniMaxPlanEntry::from_endpoint(preset.endpoint).is_some() {
        return MiniMaxPlanEntry::from_preset_config(config).is_some();
    }
    if VaPlanEntry::from_endpoint(preset.endpoint).is_some() {
        return VaPlanEntry::from_preset_config(config).is_some();
    }
    true
}

fn validate_key(key: Option<&str>) -> Result<(), ApplicationError> {
    if key.is_some_and(|key| key.len() > 8192 || key.chars().any(char::is_control)) {
        return Err(ApplicationError::new(
            "API key has invalid length or control characters",
        ));
    }
    Ok(())
}

fn validate_edit(edit: &ModelProfileEdit) -> Result<(), ApplicationError> {
    if let Some(value) = &edit.extra_body {
        body::validate(value)?;
        if edit
            .tuning
            .is_some_and(|tuning| !tuning.thinking_level.is_inherit())
        {
            return Err(ApplicationError::new(
                "save Extra Body and thinking changes separately",
            ));
        }
    }
    if let Some(value) = &edit.extra_headers {
        headers::validate(value)?;
    }
    validate_key(edit.api_key.as_deref())?;
    if let Some(auth) = &edit.auth {
        auth.validate()?;
    }
    if let Some(limits) = &edit.limits {
        limits.validate()?;
    }
    if let Some(tuning) = &edit.tuning {
        tuning.validate()?;
    }
    if edit.name.trim().is_empty()
        || edit.name.len() > 128
        || edit.model.trim().is_empty()
        || edit.model.len() > 256
        || edit.name.chars().any(char::is_control)
        || edit.model.chars().any(char::is_control)
    {
        return Err(ApplicationError::new("profile name or model is invalid"));
    }
    let url = url::Url::parse(&edit.endpoint)
        .map_err(|_| ApplicationError::new("endpoint must be an HTTP(S) URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !edit.request_path.starts_with('/')
        || edit.request_path.starts_with("//")
        || edit.request_path.contains(['?', '#'])
        || edit.request_path.chars().any(char::is_control)
    {
        return Err(ApplicationError::new(
            "endpoint/path must not contain credentials, query, or fragment",
        ));
    }
    Ok(())
}

fn automatic_followups_default() -> bool {
    true
}
