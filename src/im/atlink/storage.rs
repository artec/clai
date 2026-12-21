//! ATLink 本机状态目录管理、脱敏状态快照与参数校验。
//!
//! 凭据（`identity.json`）与去重账本（`ledger.sqlite3`）完全由 `atlink-client`
//! 在 `<storage_root>/atlink/`（`0700`/`0600`）管理；本模块只读取非涉密元数据
//! 或在解绑时清理状态文件，绝不将 `agent_token` 或私钥返回给任何调用方。

use atlink_client::{BoundIdentity, IDENTITY_FILE_NAME, LEDGER_FILE_NAME};
use atlink_core::{DetailLevel, DomainFence};
use std::path::{Path, PathBuf};

/// 官方默认 ATLink Hub 接入域（可通过 `--hub-url` 或界面配置指向任意自托管 Hub）。
pub(crate) const DEFAULT_ATLINK_HUB_URL: &str = "https://link.at.cn";

/// 本机 ATLink 出站脱敏与信任策略。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AtlinkPolicy {
    pub(crate) detail_level: DetailLevel,
    pub(crate) strict_zero_hub_tcb: bool,
    /// 主人是否允许手机按需读取已完成的问答（默认开启，可按绑定关闭）。
    pub(crate) remote_history_enabled: bool,
    /// 是否由主人在本机显式开放手机端查看与编辑项目记忆（默认关闭）。
    pub(crate) remote_memory_enabled: bool,
}

impl Default for AtlinkPolicy {
    fn default() -> Self {
        Self {
            detail_level: DetailLevel::Summary,
            strict_zero_hub_tcb: false,
            remote_history_enabled: true,
            remote_memory_enabled: false,
        }
    }
}

/// 从 `identity.json` 提取的非涉密身份摘要。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AtlinkIdentitySummary {
    pub(crate) agent_id: String,
    pub(crate) hub_url: String,
    pub(crate) assurance_level: String,
    pub(crate) owner_key_count: usize,
    pub(crate) has_token: bool,
}

/// 面向 CLI 与 Host RPC 的完整 ATLink 状态快照（严禁包含任何令牌或私钥）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AtlinkStatusSnapshot {
    pub(crate) bound: bool,
    pub(crate) bound_at: Option<String>,
    pub(crate) agent_id: Option<String>,
    pub(crate) hub_url: String,
    pub(crate) machine_label: Option<String>,
    pub(crate) assurance_level: Option<String>,
    pub(crate) owner_key_count: usize,
    pub(crate) policy: AtlinkPolicy,
    pub(crate) receiving: bool,
}

/// 计算指定 CLAT `storage_root` 对应的独立 ATLink 状态目录。
pub(crate) fn state_dir_for_storage_root(storage_root: &Path) -> PathBuf {
    storage_root.join("atlink")
}

/// 读取 `<state_dir>/identity.json` 的脱敏摘要；未绑定或文件缺失时返回 `Ok(None)`。
pub(crate) fn load_identity_summary(
    state_dir: &Path,
) -> Result<Option<AtlinkIdentitySummary>, String> {
    let identity_path = state_dir.join(IDENTITY_FILE_NAME);
    if !identity_path.exists() {
        return Ok(None);
    }
    let identity = BoundIdentity::load_from_dir(state_dir).map_err(|error| error.to_string())?;
    let has_token = identity
        .agent_token
        .as_ref()
        .is_some_and(|token| !token.is_empty());
    let owner_key_count = identity.keyring.len();
    let assurance_level = highest_assurance_level(&identity.keyring);
    Ok(Some(AtlinkIdentitySummary {
        agent_id: identity.agent_id,
        hub_url: identity.hub_url,
        assurance_level,
        owner_key_count,
        has_token,
    }))
}

fn highest_assurance_level(keyring: &atlink_core::TrustedKeyRing) -> String {
    let serialized = serde_json::to_value(keyring).ok();
    let has_aal2 = serialized
        .as_ref()
        .and_then(|value| value.get("keys"))
        .and_then(serde_json::Value::as_object)
        .is_some_and(|map| {
            map.values().any(|entry| {
                entry
                    .get("assuranceLevel")
                    .and_then(serde_json::Value::as_str)
                    == Some("aal2_independent")
            })
        });
    if has_aal2 {
        "aal2_independent".to_owned()
    } else {
        "aal1_hub_hosted".to_owned()
    }
}

/// 解绑时原子清理 `<state_dir>` 下的凭据与 SQLite 账本文件。
pub(crate) fn clear_state_dir(state_dir: &Path) -> Result<(), String> {
    let files = [
        IDENTITY_FILE_NAME.to_owned(),
        LEDGER_FILE_NAME.to_owned(),
        format!("{LEDGER_FILE_NAME}-wal"),
        format!("{LEDGER_FILE_NAME}-shm"),
    ];
    for name in files {
        let path = state_dir.join(name);
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("failed to remove {}: {error}", path.display()))?;
        }
    }
    Ok(())
}

/// 生成友好的默认设备名称（避免空值或控制字符）。
pub(crate) fn default_machine_label() -> String {
    let raw = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_default();
    let trimmed = raw.trim();
    if !trimmed.is_empty() && validate_machine_label(trimmed).is_ok() {
        return trimmed.to_owned();
    }
    "CLAT".to_owned()
}

/// 校验设备显示名称（1..=64 字符，禁止控制字符）。
pub(crate) fn validate_machine_label(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return Err("machine label must be 1..=64 characters".to_owned());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("machine label must not contain control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// 使用 `atlink-core` 的 `DomainFence` 校验 Hub URL（生产强制 HTTPS，禁止凭证或片段）。
pub(crate) fn validate_hub_url(raw: &str, allow_loopback: bool) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(DEFAULT_ATLINK_HUB_URL.to_owned());
    }
    let fence = if allow_loopback {
        DomainFence::for_loopback_testing(trimmed)
    } else {
        DomainFence::new(trimmed)
    }
    .map_err(|error| error.to_string())?;
    let endpoint = format!("{trimmed}/link/v0/endpoint");
    fence
        .validate_machine_http_endpoint(&endpoint)
        .map_err(|error| error.to_string())?;
    Ok(trimmed.to_owned())
}

/// 解析出站详情级别字符串。
pub(crate) fn parse_detail_level(raw: &str) -> Result<DetailLevel, String> {
    match raw.trim() {
        "summary" => Ok(DetailLevel::Summary),
        "detailed" => Ok(DetailLevel::Detailed),
        other => Err(format!(
            "detail level must be summary or detailed, got `{other}`"
        )),
    }
}

/// 序列化出站详情级别为稳定枚举字符串。
pub(crate) fn detail_level_as_str(level: DetailLevel) -> &'static str {
    match level {
        DetailLevel::Summary => "summary",
        DetailLevel::Detailed => "detailed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_hub_url_enforces_https_and_rejects_embedded_credentials() {
        assert_eq!(
            validate_hub_url("https://link.at.cn/", false).unwrap(),
            "https://link.at.cn"
        );
        assert!(validate_hub_url("http://link.at.cn", false).is_err());
        assert!(validate_hub_url("https://user:pass@link.at.cn", false).is_err());
        assert!(validate_hub_url("http://127.0.0.1:8080", true).is_ok());
    }

    #[test]
    fn detail_level_and_machine_label_validation_cover_boundaries() {
        assert_eq!(parse_detail_level("summary").unwrap(), DetailLevel::Summary);
        assert_eq!(
            parse_detail_level("detailed").unwrap(),
            DetailLevel::Detailed
        );
        assert!(parse_detail_level("full").is_err());
        assert!(validate_machine_label("   ").is_err());
        assert!(validate_machine_label("mac\npro").is_err());
        assert_eq!(validate_machine_label(" 我的 Mac ").unwrap(), "我的 Mac");
    }
}
