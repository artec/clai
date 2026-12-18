//! 数据驱动的五小时限额厂商目录与最轻量激活模型自动解析。

use crate::control_storage::ControlStorage;
use crate::model::{ModelConfig, ProviderCredentials, internal_text_config};
use crate::plugins::services::ConfigStore;
use crate::presets::{
    GlmCodingEntry, MiniMaxPlanEntry, ModelPreset, VaPlanEntry, cheapest_vendor_preset,
    preset_vendors, qwen_entry_endpoint, qwen_entry_for_key, qwen_token_plan_entry,
    vendor_credential_slot, vendor_has_five_hour_limit,
};
use std::collections::HashSet;

/// 一个独立的五小时限额厂商目标（按厂商/独立凭据槽去重）。
#[derive(Clone, Debug)]
pub(crate) struct ActivationTarget {
    pub id: String,
    pub vendor: String,
    pub entry: Option<String>,
    pub model: String,
    pub configured: bool,
    pub quota_ready: bool,
    pub quota_auth: Option<&'static str>,
    pub route: Option<(ModelConfig, ProviderCredentials)>,
}

/// 生成供 UI 展示与校验用的全部五小时限额厂商目标。
pub(crate) fn discover_targets(
    store: &dyn ConfigStore,
    control: &ControlStorage,
) -> Vec<ActivationTarget> {
    let mut targets = Vec::new();
    for vendor in preset_vendors() {
        if !vendor_has_five_hour_limit(vendor) {
            continue;
        }
        let Some(preset) = cheapest_vendor_preset(vendor) else {
            continue;
        };
        if let Some(pair) = dual_entry_pair(preset) {
            append_dual_entry_targets(store, control, preset, &mut targets, pair);
        } else {
            targets.push(build_single_target(store, control, preset));
        }
    }
    targets
}

/// 当前所有合法的五小时限额厂商目标 ID（用于配置保存校验）。
pub(crate) fn known_target_ids() -> HashSet<String> {
    let mut ids = HashSet::new();
    for vendor in preset_vendors() {
        if !vendor_has_five_hour_limit(vendor) {
            continue;
        }
        let Some(preset) = cheapest_vendor_preset(vendor) else {
            continue;
        };
        if let Some(pair) = dual_entry_pair(preset) {
            ids.insert(pair[0].0.clone());
            ids.insert(pair[1].0.clone());
        } else {
            ids.insert(vendor_target_id(vendor));
        }
    }
    ids
}

/// 双入口厂商（GLM bigmodel/zai、MiniMax cn/io）：每入口一个激活目标
/// （入口各自发 Key、各自记额度），返回 `(目标 ID, 入口词, 端点)` 对。
fn dual_entry_pair(preset: &ModelPreset) -> Option<[(String, Option<String>, &'static str); 2]> {
    if GlmCodingEntry::from_endpoint(preset.endpoint).is_some() {
        Some([
            (
                "glm:bigmodel".to_owned(),
                Some("bigmodel".to_owned()),
                GlmCodingEntry::BigModel.endpoint(),
            ),
            (
                "glm:zai".to_owned(),
                Some("zai".to_owned()),
                GlmCodingEntry::Zai.endpoint(),
            ),
        ])
    } else if MiniMaxPlanEntry::from_endpoint(preset.endpoint).is_some() {
        Some([
            (
                "minimax:cn".to_owned(),
                Some("cn".to_owned()),
                MiniMaxPlanEntry::Cn.endpoint(),
            ),
            (
                "minimax:io".to_owned(),
                Some("io".to_owned()),
                MiniMaxPlanEntry::Io.endpoint(),
            ),
        ])
    } else if VaPlanEntry::from_endpoint(preset.endpoint).is_some() {
        Some([
            (
                "va:coding".to_owned(),
                Some("coding".to_owned()),
                VaPlanEntry::Coding.endpoint(),
            ),
            (
                "va:agent".to_owned(),
                Some("agent".to_owned()),
                VaPlanEntry::Agent.endpoint(),
            ),
        ])
    } else {
        None
    }
}

/// 双入口厂商只列出模型设置里当前选定的入口。另一入口已保存的钥匙留在
/// 原槽，不因槽里有钥匙、或激活里曾经勾过，而再出现一行。
fn append_dual_entry_targets(
    store: &dyn ConfigStore,
    control: &ControlStorage,
    preset: &'static ModelPreset,
    out: &mut Vec<ActivationTarget>,
    pair: [(String, Option<String>, &'static str); 2],
) {
    let chosen = remembered_entry_word(control, preset);
    let index = usize::from(pair[1].1.as_deref() == Some(chosen));
    let (id, entry, endpoint) = pair.into_iter().nth(index).expect("dual entry pair");
    out.push(build_entry_target(
        store, control, preset, id, entry, endpoint,
    ));
}

fn remembered_entry_word(control: &ControlStorage, preset: &ModelPreset) -> &'static str {
    if GlmCodingEntry::from_endpoint(preset.endpoint).is_some() {
        control.glm_entry().as_str()
    } else if MiniMaxPlanEntry::from_endpoint(preset.endpoint).is_some() {
        control.minimax_entry().as_str()
    } else {
        control.va_entry().as_str()
    }
}

fn build_single_target(
    store: &dyn ConfigStore,
    control: &ControlStorage,
    preset: &'static ModelPreset,
) -> ActivationTarget {
    let id = vendor_target_id(preset.vendor);
    let endpoint = resolve_single_endpoint(store, preset);
    let entry = qwen_token_plan_entry(&endpoint).map(str::to_owned);
    build_entry_target(store, control, preset, id, entry, &endpoint)
}

fn build_entry_target(
    store: &dyn ConfigStore,
    control: &ControlStorage,
    preset: &'static ModelPreset,
    id: String,
    entry: Option<String>,
    endpoint: &str,
) -> ActivationTarget {
    let route = load_target_route(store, control, preset, endpoint);
    let configured = route.is_some();
    let quota_auth = quota_console_provider(endpoint);
    let quota_ready = match quota_auth {
        Some(provider) => control
            .read_console_credential(console_credential_slot(provider))
            .ok()
            .flatten()
            .is_some(),
        None => {
            configured
                && crate::providers::direct_allowance_provider_for_endpoint(endpoint).is_some()
        }
    };
    ActivationTarget {
        id,
        vendor: preset.vendor.to_owned(),
        entry,
        model: preset.model.to_owned(),
        configured,
        quota_ready,
        quota_auth,
        route,
    }
}

fn resolve_single_endpoint(store: &dyn ConfigStore, preset: &ModelPreset) -> String {
    if qwen_token_plan_entry(preset.endpoint).is_some()
        && let Some(slot) = vendor_credential_slot(preset.endpoint)
        && let Ok(Some(keys)) = store.load_vendor_key(slot, preset.protocol)
        && let Some(key) = keys.value(0).filter(|value| !value.trim().is_empty())
    {
        let entry = qwen_entry_for_key(key);
        if let Some(url) = qwen_entry_endpoint(entry) {
            return url.to_owned();
        }
    }
    preset.endpoint.to_owned()
}

fn load_target_route(
    store: &dyn ConfigStore,
    control: &ControlStorage,
    preset: &ModelPreset,
    endpoint: &str,
) -> Option<(ModelConfig, ProviderCredentials)> {
    let credentials = find_credentials_for_endpoint(store, preset, endpoint)?;
    let mut config = ModelConfig::default();
    preset.apply(&mut config);
    config.endpoint = endpoint.to_owned();
    if crate::model::endpoint_vendor(endpoint) == crate::model::ModelVendor::Kimi {
        config.max_context_tokens = Some(control.kimi_tier().context_window());
    }
    let shaped = internal_text_config(&config);
    Some((shaped, credentials))
}

fn find_credentials_for_endpoint(
    store: &dyn ConfigStore,
    preset: &ModelPreset,
    endpoint: &str,
) -> Option<ProviderCredentials> {
    let slot = vendor_credential_slot(endpoint)?;
    if let Ok(Some(keys)) = store.load_vendor_key(slot, preset.protocol)
        && has_non_empty_key(&keys)
    {
        return Some(keys);
    }
    if let Ok(Some((active_cfg, active_keys))) = store.load_model_state()
        && vendor_credential_slot(&active_cfg.endpoint) == Some(slot)
        && has_non_empty_key(&active_keys)
    {
        return Some(active_keys);
    }
    let profiles = store.list_profiles().ok()?;
    for summary in profiles {
        if let Ok(Some((cfg, keys))) = store.load_profile(&summary.name)
            && vendor_credential_slot(&cfg.endpoint) == Some(slot)
            && has_non_empty_key(&keys)
        {
            return Some(keys);
        }
    }
    None
}

fn has_non_empty_key(keys: &ProviderCredentials) -> bool {
    keys.value(0).is_some_and(|value| !value.trim().is_empty())
}

fn quota_console_provider(endpoint: &str) -> Option<&'static str> {
    let lower = endpoint.to_ascii_lowercase();
    if lower.contains("token-plan.maas.qianwenaiapi") {
        Some("qianwen")
    } else if lower.contains("token-plan") && lower.contains("maas.aliyuncs.com") {
        Some("bailian")
    } else if lower.contains("tokenhub.tencentmaas.com")
        || lower.contains("lkeap.cloud.tencent.com")
    {
        Some("tencent")
    } else if lower.contains("volces.com/api/coding") {
        // VA Token Plan 数据面端点；额度读数在火山管控面（账号 AK/SK）。
        Some("volcengine")
    } else if lower.contains("volces.com/api/plan") {
        // VA Agent Plan 数据面端点（2026-12-05）；额度走 GetAFPUsage，
        // 凭据与 Coding Plan 同一把账号 AK/SK（console_credential_slot）。
        Some("volcengine-agent")
    } else {
        None
    }
}

/// provider 串 → 授权中心凭据槽（火山两套餐共用 "volcengine" 槽）。
fn console_credential_slot(provider: &str) -> &str {
    match provider {
        "volcengine-agent" => "volcengine",
        other => other,
    }
}

/// 将内置厂商名归一为稳定机器目标 ID（未来新厂商自动生成 slug）。
pub(crate) fn vendor_target_id(vendor: &str) -> String {
    match vendor {
        "Kimi Coding Plan" => "kimi".to_owned(),
        "Qwen Token Plan" => "qwen".to_owned(),
        "OpenCode Go" => "opencode".to_owned(),
        other => other
            .to_ascii_lowercase()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-"),
    }
}
