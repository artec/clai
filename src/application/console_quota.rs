//! QUOTA-2：控制台凭据额度（千问设备码 + 腾讯云 Key）。
//!
//! 额度图标展示当前模型的额度，也能打开授权中心。授权和缓存按存储根
//! 共享，额度授权独立于模型 API key（INV-QA1）。
//!
//! 凭据 at-rest：嵌入式密钥 AES-256-GCM（裁定原文"防君子不防小人"的
//! 遮羞布级——开源可审、可逆，但明文永不落盘、不能直接拷贝复用）。
//! 额度拉取带 TTL 缓存，读路径零网络（INV-QA4）；数据映射不发明字段
//! （INV-QA5：腾讯 percent = 官方 (Total−Used)/Total 算术，千问窗口百分比
//! 直取）。
use super::*;
use crate::control_storage::console::ConsoleCredentialRow;
use crate::providers::{AllowanceItem, ProviderAllowance};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokenplan_quota::{
    Platform, QuotaClient, Session, Tc3Credential, TokenHubClient, UreqTransport, VolcArkClient,
};
use uuid::Uuid;

/// 遮羞布密钥（裁定：公开于源码；防拷贝、不防逆向）。
const FIG_LEAF_KEY: &[u8; 32] = include_bytes!("console_quota.fig-leaf.key");
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const AVAILABLE_TTL: Duration = Duration::from_secs(60);
const FAILED_TTL: Duration = Duration::from_secs(15);

/// 千问控制台会话（加密 blob 的明文形状）。
#[derive(serde::Serialize, serde::Deserialize)]
struct QianwenCredential {
    access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<String>,
    /// `GenerateCLIAccessToken` 派生值；`ConsoleNeedLogin` 时重派生。
    derived: String,
}

/// 百炼控制台会话（加密 blob 的明文形状）——本地回调登录交付的
/// access_token 即额度网关 Bearer，无需派生。
#[derive(serde::Serialize, serde::Deserialize)]
struct BailianCredential {
    access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    console_region: Option<String>,
}

/// 腾讯云 Key（加密 blob 的明文形状）。
#[derive(serde::Serialize, serde::Deserialize)]
struct TencentCredential {
    secret_id: String,
    secret_key: String,
}

/// 火山引擎账号 Access Key（加密 blob 的明文形状）。额度查询走火山
/// 管控面 OpenAPI（V4 签名），Coding Plan 推理 Key 读不了——与腾讯
/// Hy 同属「仅账号级凭据可读」一类（负责人令 2026-12-04 接入授权
/// 中心）。
#[derive(serde::Serialize, serde::Deserialize)]
struct VolcengineCredential {
    access_key_id: String,
    secret_access_key: String,
}

fn seal(plain: &str) -> Result<String, ApplicationError> {
    let cipher = Aes256Gcm::new(FIG_LEAF_KEY.into());
    let uuid = uuid::Uuid::new_v4();
    let nonce = Nonce::from_slice(&uuid.as_bytes()[..12]);
    let sealed = cipher
        .encrypt(nonce, plain.as_bytes())
        .map_err(|_| ApplicationError::new("console credential encryption failed"))?;
    let mut blob = Vec::with_capacity(12 + sealed.len());
    blob.extend_from_slice(nonce);
    blob.extend_from_slice(&sealed);
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.encode(blob))
}

fn unseal(blob: &str) -> Result<Vec<u8>, ApplicationError> {
    use base64::Engine;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(blob.trim())
        .map_err(|_| ApplicationError::new("console credential blob is malformed"))?;
    if raw.len() < 12 + 16 {
        return Err(ApplicationError::new(
            "console credential blob is malformed",
        ));
    }
    let (nonce, sealed) = raw.split_at(12);
    let cipher = Aes256Gcm::new(FIG_LEAF_KEY.into());
    cipher
        .decrypt(Nonce::from_slice(nonce), sealed)
        .map_err(|_| ApplicationError::new("console credential blob did not decrypt"))
}

/// 端点 → 控制台额度 provider；None = 该路由不走控制台额度。
pub(super) fn console_provider(endpoint: &str) -> Option<&'static str> {
    let endpoint = endpoint.to_ascii_lowercase();
    if endpoint.contains("token-plan.maas.qianwenaiapi") {
        Some("qianwen")
    } else if endpoint.contains("tokenhub.tencentmaas.com")
        || endpoint.contains("lkeap.cloud.tencent.com")
    {
        Some("tencent")
    } else if endpoint.contains("token-plan") && endpoint.contains("maas.aliyuncs.com") {
        // 百炼 Token Plan 入口（ap-southeast-1 与 cn-beijing 变体同判）。
        Some("bailian")
    } else if endpoint.contains("volces.com/api/coding") {
        // VA Token Plan 数据面端点（ark.<region>.volces.com/api/coding）；
        // 额度读数在火山管控面（账号 AK/SK，V4 签名）。
        Some("volcengine")
    } else if endpoint.contains("volces.com/api/plan") {
        // VA Agent Plan 数据面端点（ark.<region>.volces.com/api/plan）；
        // 额度走同一管控面的 GetAFPUsage（同一把账号 AK/SK）。独立
        // provider 串保缓存分道（两套餐额度互不相干），凭据仍读火山槽。
        Some("volcengine-agent")
    } else {
        None
    }
}

/// provider 串 → 授权中心凭据槽。火山两套餐共用同一把账号 AK/SK，
/// Agent Plan 的读数也落在 "volcengine" 槽。
pub(super) fn console_credential_provider(provider: &str) -> &str {
    match provider {
        "volcengine-agent" => "volcengine",
        other => other,
    }
}

mod callback_flow;
mod device_flow;
mod login_flow;

const PROVIDERS: [&str; 4] = ["qianwen", "tencent", "bailian", "volcengine"];
type Subscribers = Arc<Mutex<Vec<mpsc::Sender<ApplicationEvent>>>>;
type CacheKey = (PathBuf, &'static str);

#[derive(Default)]
struct CachedAllowance {
    last: Option<(Instant, ProviderAllowance)>,
    request: Option<Uuid>,
    listeners: Vec<Subscribers>,
}

static CACHE: Mutex<Option<HashMap<CacheKey, CachedAllowance>>> = Mutex::new(None);

#[derive(Clone)]
pub(super) struct ConsoleQuota {
    control: Arc<ControlStorage>,
    subscribers: Subscribers,
}

impl TrustedProjectApplication {
    pub(super) fn console_quota(&self) -> ConsoleQuota {
        ConsoleQuota {
            control: self.control.clone(),
            subscribers: self.subscribers.clone(),
        }
    }

    /// The rail follows the active model. Settings can read both providers.
    pub fn console_allowance(&self) -> Option<ProviderAllowance> {
        let provider = console_provider(&self.model_state().ok()?.0.endpoint)?;
        Some(self.console_quota().read_allowance(provider, false).0)
    }

    pub fn console_authorizations(
        &self,
        refresh: bool,
    ) -> Result<serde_json::Value, ApplicationError> {
        let providers = PROVIDERS
            .into_iter()
            .map(|provider| authorization_view(self, provider, refresh))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(serde_json::json!({
            "providers": providers,
            "qianwen_login": self.console_login_state()["status"],
            "bailian_login": self.console_bailian_login_state()["status"],
        }))
    }

    pub fn console_authorization_remove(&self, provider: &str) -> Result<(), ApplicationError> {
        match provider {
            "qianwen" => login_flow::DEVICE.remove(&self.control)?,
            "tencent" => remove_credential(&self.control, "tencent")?,
            "bailian" => login_flow::CALLBACK.remove(&self.control)?,
            "volcengine" => {
                remove_credential(&self.control, "volcengine")?;
                invalidate_cache(&self.control, "volcengine-agent");
            }
            _ => return Err(ApplicationError::new("unknown console credential provider")),
        }
        self.emit_console_authorization_changed();
        Ok(())
    }

    fn emit_console_authorization_changed(&self) {
        notify_changed(&self.subscribers);
    }

    /// 腾讯云 Key 落盘（遮羞布加密）并失效缓存。
    pub fn console_set_tencent_key(
        &self,
        secret_id: &str,
        secret_key: &str,
    ) -> Result<(), ApplicationError> {
        let (secret_id, secret_key) = (secret_id.trim(), secret_key.trim());
        if secret_id.is_empty() || secret_key.is_empty() {
            return Err(ApplicationError::new("secret id and key are both required"));
        }
        if secret_id.len() > 256 || secret_key.len() > 256 {
            return Err(ApplicationError::new("secret id or key is too long"));
        }
        if secret_id.chars().any(char::is_control) || secret_key.chars().any(char::is_control) {
            return Err(ApplicationError::new(
                "secret id or key has invalid characters",
            ));
        }
        let blob = seal(
            &serde_json::to_string(&TencentCredential {
                secret_id: secret_id.into(),
                secret_key: secret_key.into(),
            })
            .map_err(|_| ApplicationError::new("console credential encoding failed"))?,
        )?;
        self.control
            .write_console_credential(
                "tencent",
                &ConsoleCredentialRow {
                    client_id: None,
                    blob,
                    updated_at: None,
                },
            )
            .map_err(ApplicationError::new)?;
        invalidate_cache(&self.control, "tencent");
        self.emit_console_authorization_changed();
        Ok(())
    }

    /// 火山引擎账号 Access Key 落盘（遮羞布加密）并失效缓存。腾讯
    /// Key 同款入口与校验（负责人令 2026-12-04 接入授权中心）。
    pub fn console_set_volcengine_key(
        &self,
        access_key_id: &str,
        secret_access_key: &str,
    ) -> Result<(), ApplicationError> {
        let (access_key_id, secret_access_key) = (access_key_id.trim(), secret_access_key.trim());
        if access_key_id.is_empty() || secret_access_key.is_empty() {
            return Err(ApplicationError::new(
                "access key id and secret are both required",
            ));
        }
        if access_key_id.len() > 256 || secret_access_key.len() > 256 {
            return Err(ApplicationError::new("access key id or secret is too long"));
        }
        if access_key_id.chars().any(char::is_control)
            || secret_access_key.chars().any(char::is_control)
        {
            return Err(ApplicationError::new(
                "access key id or secret has invalid characters",
            ));
        }
        let blob = seal(
            &serde_json::to_string(&VolcengineCredential {
                access_key_id: access_key_id.into(),
                secret_access_key: secret_access_key.into(),
            })
            .map_err(|_| ApplicationError::new("console credential encoding failed"))?,
        )?;
        self.control
            .write_console_credential(
                "volcengine",
                &ConsoleCredentialRow {
                    client_id: None,
                    blob,
                    updated_at: None,
                },
            )
            .map_err(ApplicationError::new)?;
        // 同一把 AK/SK 喂两套餐的读数缓存，一起失效。
        invalidate_cache(&self.control, "volcengine");
        invalidate_cache(&self.control, "volcengine-agent");
        self.emit_console_authorization_changed();
        Ok(())
    }
}

fn authorization_view(
    app: &TrustedProjectApplication,
    provider: &'static str,
    refresh: bool,
) -> Result<serde_json::Value, ApplicationError> {
    let row = app
        .control
        .read_console_credential(provider)
        .map_err(ApplicationError::new)?;
    let (allowance, refreshing) = if row.is_some() {
        // 火山卡读数跟随活动入口（2026-12-05 负责人令：选择哪个显示
        // 哪个，与边栏同源）——活动端点在 Agent 入口时读
        // volcengine-agent（GetAFPUsage），否则 Coding（GetCodingPlanUsage）；
        // 活动模型不在火山上时跟随用户配置的 VA 入口（2026-12-18
        // 补充裁定，见 `volcengine_card_provider`）。
        let reader = if provider == "volcengine" {
            volcengine_card_provider(app)
        } else {
            provider
        };
        app.console_quota().read_allowance(reader, refresh)
    } else {
        (needs_auth(provider), false)
    };
    Ok(serde_json::json!({
        "provider": provider,
        "configured": row.is_some(),
        "configured_at": row.and_then(|row| row.updated_at),
        "allowance": allowance,
        "refreshing": refreshing,
    }))
}

/// 火山授权卡的读数 provider（2026-12-05 负责人令 + 2026-12-18 补充
/// 裁定）：活动模型端点在火山双入口上时跟随其套餐（coding→
/// volcengine / agent→volcengine-agent，与 `console_allowance` 的
/// 边栏判据同源）；活动模型在别的厂商上时跟随**用户配置的 VA 入口**
/// （`vaEntry`）——授权卡显示用户实际在用的套餐，与千问/腾讯卡同律
/// （不选该厂商也照常显示自己的套餐读数）。旧「恒回落 Coding」行为
/// 会把从未订阅过 Coding Plan 的 Agent-only 用户导向一个不存在的
/// 套餐读数。
fn volcengine_card_provider(app: &TrustedProjectApplication) -> &'static str {
    if let Some(active) = app
        .model_state()
        .ok()
        .and_then(|(config, _)| console_provider(&config.endpoint))
        && matches!(active, "volcengine" | "volcengine-agent")
    {
        return active;
    }
    match app.control.va_entry() {
        crate::presets::VaPlanEntry::Agent => "volcengine-agent",
        crate::presets::VaPlanEntry::Coding => "volcengine",
    }
}

fn remove_credential(
    control: &ControlStorage,
    provider: &'static str,
) -> Result<(), ApplicationError> {
    control
        .remove_console_credential(provider)
        .map_err(ApplicationError::new)?;
    invalidate_cache(control, provider);
    Ok(())
}

fn notify_changed(subscribers: &Mutex<Vec<mpsc::Sender<ApplicationEvent>>>) {
    subscribers
        .lock()
        .expect("subscribers")
        .retain(|sender| sender.send(ApplicationEvent::MonitorUpdated(None)).is_ok());
}

fn cache_key(control: &ControlStorage, provider: &'static str) -> CacheKey {
    (control.root_path().to_owned(), provider)
}

impl ConsoleQuota {
    pub(super) fn wait_for_allowance(
        &self,
        provider: &'static str,
        force: bool,
        cancel: &crate::CancelToken,
    ) -> ProviderAllowance {
        let deadline = Instant::now() + FETCH_TIMEOUT;
        let (mut allowance, mut pending) = self.read_allowance(provider, force);
        while pending && !cancel.is_cancelled() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            (allowance, pending) = self.read_allowance(provider, false);
        }
        if pending || cancel.is_cancelled() {
            ProviderAllowance::state("unavailable")
        } else {
            allowance
        }
    }

    pub(super) fn read_allowance(
        &self,
        provider: &'static str,
        force: bool,
    ) -> (ProviderAllowance, bool) {
        let key = cache_key(&self.control, provider);
        let mut cache = CACHE.lock().expect("console quota cache");
        let entry = cache
            .get_or_insert_with(HashMap::new)
            .entry(key.clone())
            .or_default();
        let fresh = entry
            .last
            .as_ref()
            .is_some_and(|(at, value)| at.elapsed() < cache_ttl(value));
        if entry.request.is_none() && (force || !fresh) {
            entry.request = spawn_refresh(self.control.clone(), key);
        }
        if entry.request.is_some()
            && !entry
                .listeners
                .iter()
                .any(|other| Arc::ptr_eq(other, &self.subscribers))
        {
            entry.listeners.push(self.subscribers.clone());
        }
        let value = entry
            .last
            .as_ref()
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| {
                if entry.request.is_some() {
                    ProviderAllowance::state("loading")
                } else {
                    ProviderAllowance::state("failed")
                }
            });
        (value, entry.request.is_some())
    }
}

fn spawn_refresh(control: Arc<ControlStorage>, key: CacheKey) -> Option<Uuid> {
    let request = Uuid::new_v4();
    std::thread::Builder::new()
        .name("clat-console-quota".into())
        .spawn(move || {
            let value = fetch_for(&control, key.1);
            for subscribers in finish_refresh(&key, request, value) {
                notify_changed(&subscribers);
            }
        })
        .ok()
        .map(|_| request)
}

fn finish_refresh(key: &CacheKey, request: Uuid, value: ProviderAllowance) -> Vec<Subscribers> {
    let mut cache = CACHE.lock().expect("console quota cache");
    if let Some(entry) = cache.as_mut().and_then(|map| map.get_mut(key))
        && entry.request == Some(request)
    {
        entry.last = Some((Instant::now(), value));
        entry.request = None;
        return std::mem::take(&mut entry.listeners);
    }
    Vec::new()
}

fn fetch_for(control: &ControlStorage, provider: &str) -> ProviderAllowance {
    let mut value = fetch_once(control, provider);
    if provider == "qianwen"
        && value.status == "failed"
        && let Some(retried) = rederive_retry(control)
    {
        value = retried;
    }
    value.updated_at = now_millis();
    value
}

fn fetch_once(control: &ControlStorage, provider: &str) -> ProviderAllowance {
    match provider {
        "qianwen" => qianwen_allowance(control),
        "tencent" => tencent_allowance(control),
        "bailian" => bailian_allowance(control),
        "volcengine" => volcengine_allowance(control),
        "volcengine-agent" => volcengine_agent_allowance(control),
        _ => ProviderAllowance::state("unsupported"),
    }
}

/// 百炼额度：本地回调登录的 access_token 直接作 Bearer 打
/// `bailian-cs.console.aliyun.com` form 信封（百分比 0..100 标度）。
fn bailian_allowance(control: &ControlStorage) -> ProviderAllowance {
    let Some(row) = control.read_console_credential("bailian").ok().flatten() else {
        return needs_auth("bailian");
    };
    let bytes = match unseal(&row.blob) {
        Ok(bytes) => bytes,
        Err(_) => return needs_auth("bailian"),
    };
    let credential = match serde_json::from_slice::<BailianCredential>(&bytes) {
        Ok(credential) => credential,
        Err(_) => return needs_auth("bailian"),
    };
    if credential.access_token.trim().is_empty() {
        return needs_auth("bailian");
    }
    let transport = UreqTransport::new(FETCH_TIMEOUT);
    let client = QuotaClient::new(&transport, Platform::Bailian, credential.access_token);
    match client.query_usage() {
        Ok(windows) if !windows.is_empty() => ProviderAllowance {
            status: "available".into(),
            updated_at: None,
            auth: None,
            items: windows
                .into_iter()
                .map(|window| AllowanceItem {
                    kind: "quota".into(),
                    value: crate::providers::format_quota_percent(window.remaining_percent),
                    unit: Some("%".into()),
                    reset_at: window.reset_at_ms,
                    window_hours: Some(window.window_hours),
                })
                .collect(),
        },
        Ok(_) => ProviderAllowance::state("failed"),
        Err(_) => ProviderAllowance::state("failed"),
    }
}

fn qianwen_allowance(control: &ControlStorage) -> ProviderAllowance {
    let Some(row) = control.read_console_credential("qianwen").ok().flatten() else {
        return needs_auth("qianwen");
    };
    let Some(credential) = qianwen_credential(&row) else {
        return needs_auth("qianwen");
    };
    if credential.derived.trim().is_empty() {
        return needs_auth("qianwen");
    }
    let transport = UreqTransport::new(FETCH_TIMEOUT);
    let client = QuotaClient::new(
        &transport,
        Platform::Qianwen {
            gateway_json: String::new(),
        },
        credential.derived,
    );
    match client.query_usage() {
        Ok(windows) if !windows.is_empty() => ProviderAllowance {
            status: "available".into(),
            updated_at: None,
            auth: None,
            items: windows
                .into_iter()
                .map(|window| AllowanceItem {
                    kind: "quota".into(),
                    value: crate::providers::format_quota_percent(window.remaining_percent),
                    unit: Some("%".into()),
                    reset_at: window.reset_at_ms,
                    window_hours: Some(window.window_hours),
                })
                .collect(),
        },
        Ok(_) => ProviderAllowance::state("failed"),
        Err(_) => ProviderAllowance::state("failed"),
    }
}

fn qianwen_credential(row: &ConsoleCredentialRow) -> Option<QianwenCredential> {
    let bytes = unseal(&row.blob).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn rederive_retry(control: &ControlStorage) -> Option<ProviderAllowance> {
    let row = control.read_console_credential("qianwen").ok()??;
    let mut credential = qianwen_credential(&row)?;
    let session = Session {
        access_token: credential.access_token.clone(),
        refresh_token: None,
        expires_at: None,
        user: None,
    };
    let transport = UreqTransport::new(FETCH_TIMEOUT);
    let derived = tokenplan_quota::derive_cli_access_token(
        &transport,
        &session,
        tokenplan_quota::DEFAULT_GATEWAY_JSON,
    )
    .ok()?;
    credential.derived = derived;
    let blob = seal(&serde_json::to_string(&credential).ok()?).ok()?;
    if !control
        .refresh_console_credential("qianwen", &row, blob)
        .ok()?
    {
        return None;
    }
    Some(qianwen_allowance(control))
}

/// 腾讯周期刷新时刻：ExpireTime → epoch ms；无字段 = 无承诺。
fn tencent_reset_at(package: &tokenplan_quota::PersonalPackage) -> Option<u64> {
    package
        .expire_time
        .as_deref()
        .and_then(tokenplan_quota::beijing_time_to_epoch_ms)
}

/// 窗口长度是开通到到期的整天数。腾讯 Token Plan 按自然月续期，实际跨度
/// 可能是 28–31 天，统一归到 720 小时（每月），与其它厂商的月度窗口同口径；
/// 短一截的套餐按自己的跨度标，缺一端就不发明窗口。
fn tencent_window_hours(package: &tokenplan_quota::PersonalPackage) -> Option<u64> {
    let start = package
        .start_time
        .as_deref()
        .and_then(tokenplan_quota::beijing_time_to_epoch_ms)?;
    let end = tencent_reset_at(package)?;
    let span = end.checked_sub(start).filter(|span| *span > 0)?;
    let day = 86_400_000u64;
    let days = span.saturating_add(day / 2) / day;
    if (28..=31).contains(&days) {
        return Some(720);
    }
    (days > 0).then_some(days.saturating_mul(24))
}

fn tencent_allowance(control: &ControlStorage) -> ProviderAllowance {
    let Some(credential) = tencent_credential(control) else {
        return needs_auth("tencent");
    };
    let transport = UreqTransport::new(FETCH_TIMEOUT);
    let client = TokenHubClient::new(&transport, credential);
    // 2026-12-23：读数跟随套餐旋钮（与模型选择面同源），且**只读旋钮侧**
    // （负责人令：选的哪边就显示哪边，不跨侧回落）——通用旋钮读
    // common（ProductType personal），Hy 旋钮读 hy（personal-hunyuan）。
    // 活体判定与无活体语义见下方两个纯函数，判别测试钉住。接线只有
    // 这一行：任何跨侧回退都意味着在此处新增第二次查询——离线测试
    // 无传输注入缝盯不到这条胶水，改这里须人工复核。
    let series = tencent_series(control.hy_tier());
    tencent_series_reading(client.personal_package(series))
}

/// 从 "tencent" 控制台凭据槽解出云 SecretId/SecretKey；缺/坏凭据 None。
fn tencent_credential(control: &ControlStorage) -> Option<Tc3Credential> {
    let row = control.read_console_credential("tencent").ok().flatten()?;
    let bytes = unseal(&row.blob).ok()?;
    let credential = serde_json::from_slice::<TencentCredential>(&bytes).ok()?;
    Some(Tc3Credential {
        secret_id: credential.secret_id,
        secret_key: credential.secret_key,
        token: None,
    })
}

/// 套餐旋钮 → 查询序列：两套餐共用同一把 Key 与端点，读哪侧由用户
/// 配置的套餐决定（2026-11-28 起选择面同源判据）。
fn tencent_series(tier: crate::control_storage::settings::HyTier) -> &'static str {
    use crate::control_storage::settings::HyTier;
    match tier {
        HyTier::Common => "common",
        HyTier::Hy => "hy",
    }
}

/// 套餐记录是否为活体读数：仅 `ACTIVE` 且配额为正。2026-12-23 活体
/// 词汇：ACTIVE 在役 / DESTROYED 已销毁（记录仍报 TotalQuota 但
/// TotalUsed 归零——把它当读数就是「恒 100%」bug 的根因）；其余
/// 状态（到期、冻结等）对用户同样是「暂无有效订阅」，不枚举发明
/// 状态串，一律不视为活体。
fn tencent_package_is_live(package: &tokenplan_quota::PersonalPackage) -> bool {
    package.status == "ACTIVE" && package.total_quota > 0.0
}

/// 活体套餐 → 读数（INV-QA5：percent 是官方报数的算术
/// (Total−Used)/Total；窗口与刷新时刻取该套餐自身的时间戳）。
fn tencent_package_allowance(package: &tokenplan_quota::PersonalPackage) -> ProviderAllowance {
    let remaining = (100.0 * (package.total_quota - package.total_used) / package.total_quota)
        .clamp(0.0, 100.0);
    ProviderAllowance {
        status: "available".into(),
        updated_at: None,
        auth: None,
        items: vec![AllowanceItem {
            kind: "quota".into(),
            value: crate::providers::format_quota_percent(remaining),
            unit: Some("%".into()),
            // 周期刷新时间 = ExpireTime（北京时钟裸串；2026-11-23
            // live：套餐 13:12 开通、ExpireTime 恰为 +30 天——按
            // UTC 解读会是未来时刻，钉死 UTC+8）。
            reset_at: tencent_reset_at(package),
            window_hours: tencent_window_hours(package),
        }],
    }
}

/// 旋钮侧一次查询 → 读数（纯决策，离线判别测试钉住）：
/// - 活体（ACTIVE 且配额为正）→ 该侧读数；
/// - 读到记录但非活体（DESTROYED/到期等）→ `reclaimed`（该套餐暂无
///   有效订阅——官方权威应答，销毁记录绝不渲染成剩余额度）；
/// - 没读成（网络/HTTP/信封错误）→ `failed`（无法下结论，与
///   「无有效订阅」严格区分）。
///
/// 不跨侧回落（2026-12-23 负责人令：选的哪边就显示哪边）。
fn tencent_series_reading(
    result: Result<tokenplan_quota::PersonalPackage, tokenplan_quota::QuotaError>,
) -> ProviderAllowance {
    match result {
        Ok(package) if tencent_package_is_live(&package) => tencent_package_allowance(&package),
        Ok(_) => ProviderAllowance::state("reclaimed"),
        Err(_) => ProviderAllowance::state("failed"),
    }
}

/// 火山方舟 Coding Plan 额度：`GetCodingPlanUsage`（管控面 OpenAPI，
/// V4 签名）报 `session`/`weekly`/`monthly` 三窗的已用百分比与重置秒。
/// 剩余 = 100 − 已用；窗口换算 session→5h、weekly→168h、monthly→720h。
fn volcengine_allowance(control: &ControlStorage) -> ProviderAllowance {
    let Some(credential) = volcengine_credential(control) else {
        // 缺/坏凭据 → 指回火山授权卡（两套餐同一张卡）。
        return needs_auth("volcengine");
    };
    let transport = UreqTransport::new(FETCH_TIMEOUT);
    let client = VolcArkClient::new(&transport, credential);
    volc_usage_allowance(client.coding_plan_usage())
}

/// 火山方舟 Agent Plan 额度（2026-12-05）：`GetAFPUsage` 报 AFP 燃料值
/// 四窗（5h/24h/168h/720h）的 Quota/Used 与重置毫秒；凭据与 Coding
/// Plan 共用同一把账号 AK/SK（授权中心 "volcengine" 槽）。
fn volcengine_agent_allowance(control: &ControlStorage) -> ProviderAllowance {
    let Some(credential) = volcengine_credential(control) else {
        return needs_auth("volcengine");
    };
    let transport = UreqTransport::new(FETCH_TIMEOUT);
    let client = VolcArkClient::new(&transport, credential);
    volc_usage_allowance(client.afp_usage())
}

/// 火山两套餐共用：一次读数 → 展示状态。「无有效订阅」是套餐生命
/// 周期应答（2026-12-18 活体：未订阅或已回收的套餐，
/// `GetCodingPlanUsage`/`GetAFPUsage` 只回 `Status:"Reclaimed"`、不
/// 带任何用量行；对该应答无法区分从未订阅与已被回收）——诚实映射为
/// 独立的 `reclaimed` 状态，授权卡显示「该套餐暂无有效订阅」而不是
/// 误导性的「暂时无法读取额度」（读得出来，答案是套餐不在）。
fn volc_usage_allowance(
    usage: Result<tokenplan_quota::PlanUsage, tokenplan_quota::QuotaError>,
) -> ProviderAllowance {
    match usage {
        Ok(tokenplan_quota::PlanUsage::Windows(windows)) => remaining_allowance(windows),
        Ok(tokenplan_quota::PlanUsage::Reclaimed) => ProviderAllowance::state("reclaimed"),
        Err(_) => ProviderAllowance::state("failed"),
    }
}

/// 从 "volcengine" 控制台凭据槽解出账号 AK/SK；缺/坏凭据 None。
fn volcengine_credential(control: &ControlStorage) -> Option<tokenplan_quota::VolcCredential> {
    let row = control
        .read_console_credential("volcengine")
        .ok()
        .flatten()?;
    let bytes = unseal(&row.blob).ok()?;
    let credential = serde_json::from_slice::<VolcengineCredential>(&bytes).ok()?;
    Some(tokenplan_quota::VolcCredential {
        access_key_id: credential.access_key_id,
        secret_access_key: credential.secret_access_key,
    })
}

/// 火山两套餐共用：窗口已用百分比 → 剩余百分比 + 重置时刻读数。
fn remaining_allowance(windows: Vec<tokenplan_quota::VolcUsageWindow>) -> ProviderAllowance {
    ProviderAllowance {
        status: "available".into(),
        updated_at: None,
        auth: None,
        items: windows
            .into_iter()
            .map(|window| AllowanceItem {
                kind: "quota".into(),
                value: crate::providers::format_quota_percent(
                    (100.0 - window.used_percent).clamp(0.0, 100.0),
                ),
                unit: Some("%".into()),
                reset_at: window.reset_at_ms,
                window_hours: Some(window.window_hours),
            })
            .collect(),
    }
}

fn needs_auth(provider: &str) -> ProviderAllowance {
    ProviderAllowance {
        status: "needs_auth".into(),
        updated_at: None,
        auth: Some(provider.into()),
        items: Vec::new(),
    }
}

fn cache_ttl(value: &ProviderAllowance) -> Duration {
    match value.status.as_str() {
        "available" => AVAILABLE_TTL,
        // 无有效订阅是稳定应答：同 60s 档（订阅后一分钟内自然翻新），
        // 绝不每次读都打真网。
        "reclaimed" => AVAILABLE_TTL,
        "failed" => FAILED_TTL,
        // needs_auth 无网络（纯存储读）；2s 只为挡线程风暴。
        "needs_auth" => Duration::from_secs(2),
        // loading 由在途刷新线程兜底转正。
        "loading" => Duration::from_secs(20),
        _ => Duration::ZERO,
    }
}

fn invalidate_cache(control: &ControlStorage, provider: &'static str) {
    if let Some(map) = CACHE.lock().expect("console quota cache").as_mut() {
        map.remove(&cache_key(control, provider));
    }
}

fn now_millis() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_finish_refreshes_fresh_console_allowance_and_joins_inflight() {
        use crate::application::tests::{mount, run};
        use crate::test_support::{TestBehavior, roots};

        let (storage, project) = roots("run-console-refresh");
        std::fs::create_dir_all(&project).unwrap();
        let mut app = mount(&Project::new(&project), &storage, TestBehavior::Success);
        app.select_model_preset("qwen4-max", Some("sp-test".into()), Some("qianwen"))
            .unwrap();
        let key = cache_key(&app.control, "qianwen");
        let pending = Uuid::new_v4();
        for request in [None, Some(pending)] {
            CACHE
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(
                    key.clone(),
                    CachedAllowance {
                        last: Some((Instant::now(), ProviderAllowance::state("available"))),
                        request,
                        ..Default::default()
                    },
                );
            let (sender, events) = mpsc::channel();
            app.subscribe(sender);
            run(&mut app, "hello").unwrap();
            if request.is_some() {
                let cache = CACHE.lock().unwrap();
                let entry = &cache.as_ref().unwrap()[&key];
                assert_eq!(entry.request, Some(pending));
                assert!(
                    entry
                        .listeners
                        .iter()
                        .any(|s| Arc::ptr_eq(s, &app.subscribers))
                );
                assert_eq!(entry.last.as_ref().unwrap().1.status, "available");
            } else {
                // With no saved console credential a fresh fetch returns needs_auth locally.
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    let allowance = app.console_allowance().unwrap();
                    if allowance.status == "needs_auth" {
                        break;
                    }
                    events
                        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .expect("run completion must refresh even a fresh console balance");
                }
            }
        }
        invalidate_cache(&app.control, "qianwen");
        drop(app);
        crate::test_support::cleanup_tree(storage.parent().unwrap());
    }

    #[test]
    fn git_generation_requests_a_refresh_on_its_console_account() {
        use crate::application::tests::mount;
        use crate::test_support::{TestBehavior, TestModelScript, roots};

        struct Throttled;
        impl TestModelScript for Throttled {
            fn stream(
                &self,
                _: crate::ModelRequest<'_>,
                _: &mut dyn crate::ModelEventSink,
            ) -> Result<crate::ModelResponse, crate::ModelError> {
                Err(crate::ModelError::with_kind(
                    crate::ModelErrorKind::RateLimited,
                    "quota exhausted in test request",
                ))
            }
        }

        let (storage, project) = roots("git-console-refresh");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("staged.txt"), "Git evidence\n").unwrap();
        for arguments in [
            &["init", "-q", "--template="][..],
            &["add", "--", "staged.txt"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&project)
                    .args(arguments)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let app = mount(
            &Project::new(&project),
            &storage,
            TestBehavior::Scripted(Arc::new(Throttled)),
        );
        app.select_model_preset("qwen4-max", Some("sp-test".into()), Some("qianwen"))
            .unwrap();
        let model = app.development_model().unwrap();
        let key = cache_key(&app.control, "qianwen");
        let pending = Uuid::new_v4();
        CACHE
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(
                key.clone(),
                CachedAllowance {
                    request: Some(pending),
                    ..Default::default()
                },
            );
        let service = app.development().unwrap();
        let snapshot = service
            .request("git.snapshot", serde_json::json!({}), None)
            .unwrap();
        let id = Uuid::new_v4().to_string();
        let mut view = service
            .request(
                "git.start",
                serde_json::json!({"operationId":id,"action":"generate","expected":snapshot}),
                Some(model),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while matches!(
            view["phase"].as_str(),
            Some("pending" | "running" | "generating")
        ) {
            assert!(Instant::now() < deadline, "{view}");
            std::thread::sleep(Duration::from_millis(10));
            view = service
                .request("git.operation", serde_json::json!({"operationId":id}), None)
                .unwrap();
        }
        assert_eq!(view["phase"], "failed", "{view}");
        assert_eq!(view["error"], "generation_rate_limited");
        let entry = CACHE
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .remove(&key)
            .unwrap();
        assert_eq!(entry.request, Some(pending));
        assert_eq!(
            entry.listeners.len(),
            1,
            "Git should join the in-flight quota lookup"
        );
        assert!(Arc::ptr_eq(&entry.listeners[0], &app.subscribers));
        drop(app);
        crate::test_support::cleanup_tree(storage.parent().unwrap());
    }

    #[test]
    fn seal_unseal_round_trips_and_rejects_tampering() {
        let blob = seal("secret-payload").unwrap();
        assert_ne!(blob, "secret-payload");
        assert_eq!(unseal(&blob).unwrap(), b"secret-payload");
        let tampered = format!("{}AA", &blob[..blob.len() - 2]);
        assert!(unseal(&tampered).is_err());
        assert!(unseal("not-base64!!!").is_err());
        assert!(unseal("AAAA").is_err());
    }

    /// 火山授权卡读数来源（2026-12-05 负责人令 + 2026-12-18 补充裁定）：
    /// 活动模型在火山入口上 → 跟随活动入口（不并排、选择哪个显示哪个）；
    /// 活动模型在别的厂商 → 跟随用户配置的 VA 入口（`vaEntry`，授权卡
    /// 显示「用户实际在用的套餐」——与千问/腾讯卡同律：不选该厂商也照常
    /// 显示自己的套餐读数；Agent-only 用户不再被迫看 Coding Plan——
    /// 那可能是ta从未订阅过的套餐）。判别锚：删掉 vaEntry 回落（回退
    /// 恒读 Coding）后，Agent 配置腿红。预置缓存离线取证，不打真网。
    #[test]
    fn volcengine_authorization_card_follows_active_then_configured_entry() {
        use crate::application::tests::mount;
        use crate::test_support::{TestBehavior, roots};

        let (storage, project) = roots("volcengine-plan-card");
        std::fs::create_dir_all(&project).unwrap();
        let app = mount(
            &crate::Project::new(&project),
            &storage,
            TestBehavior::Success,
        );
        // 先落 Key 再预置缓存（保存 Key 会失效两路火山缓存）。
        app.console_set_volcengine_key("AKLTtest0123456789", "dGVzdC1zZWNyZXQ=")
            .unwrap();
        for (provider, percent) in [("volcengine", 55.0), ("volcengine-agent", 25.0)] {
            CACHE
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(
                    cache_key(&app.control, provider),
                    CachedAllowance {
                        last: Some((
                            Instant::now(),
                            ProviderAllowance {
                                status: "available".into(),
                                updated_at: None,
                                auth: None,
                                items: vec![AllowanceItem {
                                    kind: "quota".into(),
                                    value: format!("{percent:.1}"),
                                    unit: Some("%".into()),
                                    reset_at: None,
                                    window_hours: Some(5),
                                }],
                            },
                        )),
                        ..Default::default()
                    },
                );
        }
        let card_allowance = || {
            app.console_authorizations(false).unwrap()["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["provider"] == "volcengine")
                .cloned()
                .unwrap()["allowance"]
                .clone()
        };
        let card_percent = || card_allowance()["items"][0]["value"].clone();
        // 活动模型在 Agent 入口 → 卡读 Agent 套餐（25%）。
        app.select_model_preset(
            "va-doubao-seed-2.1-pro",
            Some("agent-plan-key".into()),
            Some("agent"),
        )
        .unwrap();
        assert_eq!(card_percent(), serde_json::json!("25.0"));
        // 边栏同源：console_allowance 也是 Agent 读数。
        assert_eq!(app.console_allowance().unwrap().items[0].value, "25.0");
        // 切回 Coding 入口 → 卡读 Coding 套餐（55%）。
        app.set_model_preset_entry("coding", None).unwrap();
        assert_eq!(card_percent(), serde_json::json!("55.0"));
        // 活动模型切去别的厂商（vaEntry 仍是 coding）→ 卡跟 vaEntry
        // 读 Coding（55%）。
        app.select_model_preset("deepseek-v4-pro", Some("sk-probe".into()), None)
            .unwrap();
        assert_eq!(
            card_percent(),
            serde_json::json!("55.0"),
            "away from VA the card follows the configured coding entry"
        );
        // 再把 VA 入口配置回 agent（vaEntry=agent），切走活动模型 →
        // 卡必须读 Agent 套餐（25%）——Agent-only 用户的核心腿。
        app.select_model_preset(
            "va-doubao-seed-2.1-pro",
            Some("agent-plan-key".into()),
            Some("agent"),
        )
        .unwrap();
        assert_eq!(card_percent(), serde_json::json!("25.0"));
        app.select_model_preset("deepseek-v4-pro", Some("sk-probe".into()), None)
            .unwrap();
        assert_eq!(
            card_percent(),
            serde_json::json!("25.0"),
            "away from VA the card follows the configured agent entry, never a plan the user never subscribed to"
        );
        drop(app);
        crate::test_support::cleanup_tree(storage.parent().unwrap());
    }

    #[test]
    fn console_provider_maps_endpoints() {
        assert_eq!(
            console_provider("https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1"),
            Some("qianwen")
        );
        assert_eq!(
            console_provider("https://tokenhub.tencentmaas.com/plan/v3"),
            Some("tencent")
        );
        assert_eq!(
            console_provider("https://lkeap.cloud.tencent.com/v1"),
            Some("tencent")
        );
        assert_eq!(
            console_provider(
                "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1"
            ),
            Some("bailian")
        );
        assert_eq!(
            console_provider("https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"),
            Some("bailian")
        );
        assert_eq!(
            console_provider("https://ark.cn-beijing.volces.com/api/coding/v3"),
            Some("volcengine")
        );
        // Agent Plan 数据面（2026-12-05）：独立 provider 串（缓存分道），
        // 凭据仍读火山槽。
        assert_eq!(
            console_provider("https://ark.cn-beijing.volces.com/api/plan/v3"),
            Some("volcengine-agent")
        );
        // Anthropic 腿同判；按量腿不走控制台额度。
        assert_eq!(
            console_provider("https://ark.cn-beijing.volces.com/api/plan"),
            Some("volcengine-agent")
        );
        assert_eq!(
            console_provider("https://ark.cn-beijing.volces.com/api/v3"),
            None
        );
        assert_eq!(console_provider("https://bailian.console.aliyun.com"), None);
        assert_eq!(console_provider("https://api.deepseek.com/v1"), None);
    }

    #[test]
    fn volcengine_agent_provider_reads_the_volcengine_credential_slot() {
        assert_eq!(console_credential_provider("volcengine"), "volcengine");
        assert_eq!(
            console_credential_provider("volcengine-agent"),
            "volcengine"
        );
        assert_eq!(console_credential_provider("tencent"), "tencent");
    }

    #[test]
    fn needs_auth_marks_the_provider() {
        let value = needs_auth("tencent");
        assert_eq!(value.status, "needs_auth");
        assert_eq!(value.auth.as_deref(), Some("tencent"));
        assert!(value.items.is_empty());
    }

    /// 腾讯包 → 额度条目：percent 是 (Total−Used)/Total 算术（INV-QA5
    /// 的判别锚——改成发明值必红）。
    #[test]
    fn tencent_expire_time_feeds_the_reset_at_slot() {
        use tokenplan_quota::PersonalPackage;
        let package = PersonalPackage {
            expire_time: Some("2026-12-23 13:12:43".into()),
            ..Default::default()
        };
        assert_eq!(tencent_reset_at(&package), Some(1_798_002_763_000));
        assert_eq!(tencent_reset_at(&PersonalPackage::default()), None);
        // The start of the cycle is not the refresh moment.
        let started = PersonalPackage {
            start_time: Some("2026-11-23 13:12:44".into()),
            ..Default::default()
        };
        assert_eq!(tencent_reset_at(&started), None);
        let month = PersonalPackage {
            start_time: Some("2026-11-23 13:12:43".into()),
            expire_time: Some("2026-12-23 13:12:43".into()),
            ..Default::default()
        };
        assert_eq!(tencent_window_hours(&month), Some(720));
        for (start_time, expire_time) in [
            ("2026-12-23 13:28:10", "2027-01-23 13:28:10"), // 31 days
            ("2026-02-23 00:00:00", "2026-03-23 00:00:00"), // 28 days
            ("2028-02-23 00:00:00", "2028-03-23 00:00:00"), // 29 days
            ("2027-04-23 00:00:00", "2027-05-23 00:00:00"), // 30 days
        ] {
            let calendar_month = PersonalPackage {
                start_time: Some(start_time.into()),
                expire_time: Some(expire_time.into()),
                ..Default::default()
            };
            assert_eq!(
                tencent_window_hours(&calendar_month),
                Some(720),
                "calendar month {start_time} → {expire_time} must use the monthly window"
            );
        }
        let week = PersonalPackage {
            start_time: Some("2026-12-16 13:12:43".into()),
            expire_time: Some("2026-12-23 13:12:43".into()),
            ..Default::default()
        };
        assert_eq!(tencent_window_hours(&week), Some(168));
        assert_eq!(tencent_window_hours(&package), None);
    }

    /// PRE-RED：回收（套餐生命周期终态）是稳定状态——新回收读数在 TTL
    /// 内不得每次 read 都 spawn 拉取。旧 `cache_ttl` 对未知状态回
    /// `ZERO`，授权卡/边栏每读一次打一次真网。判别锚：把 "reclaimed"
    /// 归入 60s 档后此测试绿；回退 ZERO（或删除该档）即红。
    #[test]
    fn a_reclaimed_reading_is_a_stable_state_not_refetched_per_read() {
        use crate::application::tests::mount;
        use crate::test_support::{TestBehavior, roots};

        let (storage, project) = roots("volc-reclaimed-ttl");
        std::fs::create_dir_all(&project).unwrap();
        let app = mount(
            &crate::Project::new(&project),
            &storage,
            TestBehavior::Success,
        );
        let key = cache_key(&app.control, "volcengine");
        CACHE
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(
                key,
                CachedAllowance {
                    last: Some((Instant::now(), ProviderAllowance::state("reclaimed"))),
                    ..Default::default()
                },
            );
        let (value, refreshing) = app.console_quota().read_allowance("volcengine", false);
        assert_eq!(value.status, "reclaimed");
        assert!(
            !refreshing,
            "a fresh reclaimed reading must not refetch on every read"
        );
        drop(app);
        crate::test_support::cleanup_tree(storage.parent().unwrap());
    }

    /// 回收读数的展示映射（判别锚）：`Reclaimed` 必须映射为独立诚实
    /// 状态 `reclaimed`，绝不能并进 `failed`——后者会让授权卡退回
    /// 误导性的「暂时无法读取额度」（本 bug 的表象）。真实读数和
    /// 失败路径同时钉住。
    #[test]
    fn volc_usage_allowance_maps_reclaimed_away_from_failure() {
        let reclaimed = volc_usage_allowance(Ok(tokenplan_quota::PlanUsage::Reclaimed));
        assert_eq!(reclaimed.status, "reclaimed");
        assert!(reclaimed.items.is_empty());
        let failed = volc_usage_allowance(Err(tokenplan_quota::QuotaError::Transport(
            "probe timeout".into(),
        )));
        assert_eq!(failed.status, "failed");
        assert!(failed.items.is_empty());
        let live = volc_usage_allowance(Ok(tokenplan_quota::PlanUsage::Windows(vec![
            tokenplan_quota::VolcUsageWindow {
                window_hours: 5,
                used_percent: 25.0,
                reset_at_ms: Some(1),
            },
        ])));
        assert_eq!(live.status, "available");
        assert_eq!(live.items.len(), 1);
        assert_eq!(live.items[0].value, "75");
    }

    /// 2026-12-23 活体捕获形状（负责人换套餐场景）：Hy 侧记录 DESTROYED
    /// 且 TotalUsed=0——旧读数把它渲染成恒 100% 的剩余额度。判别锚：
    /// 活体判定退回「仅配额为正」（删掉 ACTIVE 条件）后此测试红。
    #[test]
    fn tencent_reading_never_renders_a_destroyed_package_as_quota() {
        let destroyed = package("DESTROYED", 560.0, 0.0);
        let reading = tencent_series_reading(Ok(destroyed));
        assert_eq!(reading.status, "reclaimed");
        assert!(reading.items.is_empty());
    }

    /// 决策语义（2026-12-23 负责人令：**选的哪边就显示哪边，不跨侧
    /// 回落**）：旋钮侧活体 → 该侧读数；旋钮侧读到记录但非活体 →
    /// 暂无有效订阅（reclaimed，绝不渲染销毁/到期记录的剩余额度）；
    /// 旋钮侧没读成（网络/HTTP/信封错误）→ failed（无法下结论，与
    /// 「无有效订阅」严格区分）。另一侧永远不被查询。活体判定 =
    /// ACTIVE 且配额为正；任一跨侧回落复活后此测试红。
    #[test]
    fn tencent_series_reading_shows_exactly_the_radio_series_no_fallback() {
        let live = package("ACTIVE", 1000.0, 250.0);
        // 旋钮侧活体 → 该侧读数（75%），另一侧的值无关紧要。
        assert_eq!(tencent_series_reading(Ok(live)).items[0].value, "75");
        // 旋钮侧销毁 → 暂无有效订阅，即使另一侧是活体也绝不顶替。
        let reading = tencent_series_reading(Ok(package("DESTROYED", 560.0, 0.0)));
        assert_eq!(reading.status, "reclaimed");
        assert!(reading.items.is_empty());
        // 旋钮侧读失败 → 无法下结论，failed。
        let err = tokenplan_quota::QuotaError::Transport("probe timeout".into());
        assert_eq!(
            tencent_series_reading(Err(err)).status,
            "failed",
            "an unread series is a read failure, never a no-subscription verdict"
        );
        // 活体判定两个条件缺一不可。
        assert!(!tencent_package_is_live(&package("ACTIVE", 0.0, 0.0)));
        assert!(!tencent_package_is_live(&package("PAUSED", 100.0, 1.0)));
        assert!(tencent_package_is_live(&package("ACTIVE", 100.0, 1.0)));
    }

    /// 旋钮 → 查询序列（通用 common 缺省在前；2026-11-28 起与选择面
    /// 同源）。映射对调后此测试红。
    #[test]
    fn tencent_series_follows_the_plan_radio() {
        use crate::control_storage::settings::HyTier;
        assert_eq!(tencent_series(HyTier::Common), "common");
        assert_eq!(tencent_series(HyTier::Hy), "hy");
    }

    fn package(status: &str, quota: f64, used: f64) -> tokenplan_quota::PersonalPackage {
        tokenplan_quota::PersonalPackage {
            status: status.into(),
            total_quota: quota,
            total_used: used,
            ..Default::default()
        }
    }

    #[test]
    fn tencent_package_maps_to_arithmetic_percent() {
        let package = tokenplan_quota::PersonalPackage {
            status: "ACTIVE".into(),
            total_quota: 1000.0,
            total_used: 250.0,
            ..Default::default()
        };
        let remaining = (100.0 * (package.total_quota - package.total_used) / package.total_quota)
            .clamp(0.0, 100.0);
        assert!((remaining - 75.0).abs() < f64::EPSILON);
        let exhausted = tokenplan_quota::PersonalPackage {
            status: "ACTIVE".into(),
            total_quota: 100.0,
            total_used: 100.0,
            ..Default::default()
        };
        let zero = (100.0 * (exhausted.total_quota - exhausted.total_used) / exhausted.total_quota)
            .clamp(0.0, 100.0);
        assert!(zero.abs() < f64::EPSILON);
    }
}
