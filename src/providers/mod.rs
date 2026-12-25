//! Provider adapters: OpenAI Responses and OpenAI-compatible streaming
//! implementations of the `Model` trait — vendor specifics live here,
//! never in the core.

pub mod deepseek_messages;
pub mod openai;
pub mod openai_compatible;
pub(crate) mod outbound_guard;

mod allowance;
mod capacity;
pub use allowance::AllowanceItem;
pub use allowance::ProviderAllowance;
pub use allowance::format_quota_percent;
pub(crate) use allowance::{
    direct_allowance_provider_for_endpoint, fetch_provider_allowance,
    goal_direct_allowance_provider,
};

use crate::CancelToken;
use crate::model::{
    FinishReason, Model, ModelError, ModelErrorKind, ModelEvent, ModelEventSink, ModelRequest,
    ModelResponse,
};
use serde_json::Value;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ureq::Agent;

pub use deepseek_messages::DeepSeekMessagesModel;
pub use openai::OpenAiModel;
pub use openai_compatible::OpenAiCompatibleModel;

const MONITOR_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const STREAM_BODY_POLL_TIMEOUT: Duration = Duration::from_millis(250);
/// DV-7（dsh-llm-params.md §2 确诊缺口转正）：流读的 chunk 间空闲
/// 上限。250ms body 轮询超时在适配器循环里是可重试常态，但对端挂死
/// 时若只有轮询没有总空闲上界，run 仅靠手动取消才能断开。DSH 同源
/// 同值：`DEFAULT_STREAM_IDLE_TIMEOUT_MS = 300_000`——量级容纳长
/// 思考的首字延迟。任何字节推进即重置；耗尽后经
/// [`CancelAwareReader`] 浮出**非轮询形态**的空闲错误，落入适配器
/// 的 Transport 错误臂，由重试层有界终止（4 次尝试 × 每次新窗口）。
pub(super) const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// 空闲超时错误的载荷标记——让 [`is_stream_poll_timeout`] 把它与
/// ureq 的 body 轮询超时区分开（后者会被适配器 continue 吞掉）。
#[derive(Debug)]
struct StreamIdleTimedOut(Duration);

impl std::fmt::Display for StreamIdleTimedOut {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "stream idle for over {:?} without any data",
            self.0
        )
    }
}

impl std::error::Error for StreamIdleTimedOut {}

/// FP-02（2026-08-22 审计）：SSE 单行/单事件字节帽——无换行洪水不能
/// 先于检查进入内存（`output_limit`/timeout 只约束守规端点，自定义
/// compatible endpoint 是一等能力，对端不可当可信内存调度器）。
pub(crate) const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
/// FP-02：错误响应体读取帽（诊断价值优先——截断保留 + 尾标）。
pub(crate) const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
/// Final serialized provider request cap. Image admission/token estimates and
/// per-route image policies are earlier, independent budgets; this is the
/// final byte fence before an adapter hands JSON to HTTP.
pub(crate) const MAX_PROVIDER_REQUEST_BODY_BYTES: usize = 32 * 1024 * 1024;

/// FIX-1/CA-01（2026-08-24 审计）：provider 自报 token 字段的 sane 域
/// 上限（1 << 40 ≈ 1.1 万亿）。adapter admission 处按字段夹取：夹取值
/// 必然超过任何真实请求的保守估计、也必然触发默认 10M 硬顶
/// （fail-closed）；journal / durable stats / 投影从此只见有界值。
pub(crate) const MAX_USAGE_FIELD_TOKENS: u64 = 1 << 40;

/// FIX-1/CA-01：单字段夹取（`None` 透传——字段缺席语义不变）。
pub(crate) fn clamp_usage_field(tokens: Option<u64>) -> Option<u64> {
    tokens.map(|value| value.min(MAX_USAGE_FIELD_TOKENS))
}

/// FP-02：错误响应体的有界读取——读满 cap 即止并标注截断。
/// CF2 后生产路径全部走 [`read_error_body_capped_cancellable`]；此函
/// 数仅存续于测试构建，钉住有界读取的基线语义（cap 截断标注）。
#[cfg(test)]
pub(crate) fn read_error_body_capped(body: impl Read, cap: usize) -> String {
    let mut bytes = Vec::new();
    let _ = body.take(cap as u64).read_to_end(&mut bytes);
    if bytes.len() >= cap {
        format!("{}…[truncated]", String::from_utf8_lossy(&bytes))
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// CF2（返工单 2026-10-13）：错误正文的取消感知读取。保留
/// [`read_error_body_capped`] 的字节帽、截断标注与"读取失败保留已读
/// 前缀"语义（CF5/CF6，复审 2026-10-14：分段读入约束在剩余额度内，
/// 错误臂不清空已读诊断）；取消获胜时以
/// [`CancellingBodyRead::Cancelled`] 通知调用方短路——不吞错误、不
/// 假造诊断、不把取消伪装成 429 上抛。滴漏正文的读取因此最多再等
/// 一个 body 轮询窗（250ms）即被取消截断。
pub(super) enum CancellingBodyRead {
    Body(String),
    Cancelled,
}

pub(super) fn read_error_body_capped_cancellable<R: Read>(
    body: R,
    cancel: &CancelToken,
    cap: usize,
) -> CancellingBodyRead {
    let mut reader = CancelAwareReader::new(body, cancel);
    let mut bytes = Vec::new();
    let mut scratch = [0u8; 8192];
    loop {
        if cancel.is_cancelled() {
            return CancellingBodyRead::Cancelled;
        }
        match reader.read(&mut scratch) {
            Ok(0) => {
                if cancel.is_cancelled() {
                    return CancellingBodyRead::Cancelled;
                }
                return CancellingBodyRead::Body(String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(byte_count) => {
                // CF5：读入量先约束在剩余额度内——先追加后检查会让
                // 一个分段越过帽界（66560 > 65536 实测）。
                let remaining = cap.saturating_sub(bytes.len());
                let take = byte_count.min(remaining);
                bytes.extend_from_slice(&scratch[..take]);
                if bytes.len() >= cap {
                    return CancellingBodyRead::Body(format!(
                        "{}…[truncated]",
                        String::from_utf8_lossy(&bytes)
                    ));
                }
            }
            Err(error) if is_stream_poll_timeout(&error) => continue,
            Err(_) => {
                // CF6：对齐旧 read_error_body_capped 语义——read_to_end
                // 忽略错误但保留已读字节；这里同样返回已读前缀。
                return CancellingBodyRead::Body(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
    }
}

/// 为三协议适配器统一生成确定性、零路径泄露的轻量图片元信息句柄（INV-MMU3）。
/// 当图片不带任何描述元数据且未经过预览缩放时返回 `None`，避免对裸测试夹具引入噪声。
pub(super) fn format_image_handle(
    meta: Option<&crate::model::ImageHandleMeta>,
    prepared: &crate::session::attachments::variants::PreparedRequestImage,
) -> Option<String> {
    if meta.is_none() && !prepared.resized {
        return None;
    }
    let clean_name = meta
        .and_then(|m| m.display_name.as_deref())
        .and_then(|raw| raw.rsplit(['/', '\\']).next())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let id = meta
        .and_then(|m| m.attachment_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let crop = meta
        .and_then(|m| m.crop_summary.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let stored_w = meta
        .and_then(|m| m.stored_width)
        .unwrap_or(prepared.stored_width);
    let stored_h = meta
        .and_then(|m| m.stored_height)
        .unwrap_or(prepared.stored_height);
    let sent_w = prepared.sent_width;
    let sent_h = prepared.sent_height;

    let mut head = if crop.is_some() {
        String::from("[Image crop")
    } else {
        String::from("[Image")
    };
    if let Some(name) = clean_name {
        head.push_str(": ");
        head.push_str(name);
    }
    if let Some(crop_text) = crop {
        head.push(' ');
        head.push_str(crop_text);
    }
    if let Some(attachment_id) = id {
        head.push_str(" | id: ");
        head.push_str(attachment_id);
    }
    if prepared.resized && stored_w > 0 && stored_h > 0 && sent_w > 0 && sent_h > 0 {
        head.push_str(&format!(
            " | stored: {stored_w}x{stored_h}px, preview: {sent_w}x{sent_h}px — use view_image with crop for fine details"
        ));
    } else if sent_w > 0 && sent_h > 0 {
        head.push_str(&format!(" | {sent_w}x{sent_h}px"));
    } else if stored_w > 0 && stored_h > 0 {
        head.push_str(&format!(" | {stored_w}x{stored_h}px"));
    }
    head.push(']');
    Some(head)
}

/// Serialize into the one outbound allocation without first materializing an
/// unbounded JSON `String`. `String::from_utf8` reuses this `Vec` allocation,
/// so a successful request has one final body buffer, while an oversized one
/// never grows beyond the hard cap.
pub(crate) fn serialize_request_body(body: &Value, adapter: &str) -> Result<String, ModelError> {
    serialize_request_body_with_limit(body, adapter, MAX_PROVIDER_REQUEST_BODY_BYTES)
}

/// Replay malformed ask_user calls with an empty object. The tool rejects it
/// before showing a prompt and returns a correction to the model.
/// All other tool calls must decode to a JSON object; errors retain the tool
/// name, failure reason, and a bounded slice of the received arguments (INV-DSF5).
pub(super) fn decode_tool_arguments_object(name: &str, raw: &str) -> Result<Value, String> {
    if name == "ask_user" && serde_json::from_str::<crate::interaction::AskUserInput>(raw).is_err()
    {
        return Ok(serde_json::json!({}));
    }
    let preview = bounded_raw_arguments(raw);
    let value: Value = serde_json::from_str(raw).map_err(|error| {
        format!(
            "invalid JSON arguments for tool `{name}`: {error}\n\nReceived arguments:\n{preview}"
        )
    })?;
    if !value.is_object() {
        return Err(format!(
            "tool `{name}` arguments must be a JSON object\n\nReceived arguments:\n{preview}"
        ));
    }
    Ok(value)
}

fn bounded_raw_arguments(raw: &str) -> String {
    const MAX_PREVIEW_BYTES: usize = 512;
    if raw.len() <= MAX_PREVIEW_BYTES {
        return raw.to_owned();
    }
    let end = raw.floor_char_boundary(MAX_PREVIEW_BYTES);
    format!("{}...(truncated)", &raw[..end])
}

#[cfg(test)]
fn runtime_prefix_fixture(second: bool) -> String {
    use crate::plugins::services::{InstructionSnapshot, RuntimeContext};
    let revision = if second { "SECOND" } else { "FIRST" };
    RuntimeContext {
        permission: Some(std::sync::Arc::new(std::sync::RwLock::new(if second {
            crate::PermissionMode::ReadOnly
        } else {
            crate::PermissionMode::FullAccess
        }))),
        memory: format!("{revision}_MEMORY"),
        enabled: true,
        ..Default::default()
    }
    .snapshot(Some(InstructionSnapshot {
        text: format!("{revision}_PROJECT"),
        digest: String::new(),
        sources: Vec::new(),
    }))
    .request_prefix()
    .unwrap()
}

#[cfg(test)]
fn runtime_tail_fixture(second: bool) -> String {
    use crate::plugins::services::{InstructionSnapshot, RuntimeContext};
    let revision = if second { "SECOND" } else { "FIRST" };
    RuntimeContext {
        permission: Some(std::sync::Arc::new(std::sync::RwLock::new(if second {
            crate::PermissionMode::ReadOnly
        } else {
            crate::PermissionMode::FullAccess
        }))),
        memory: format!("{revision}_MEMORY"),
        enabled: true,
        ..Default::default()
    }
    .snapshot(Some(InstructionSnapshot {
        text: format!("{revision}_PROJECT"),
        digest: String::new(),
        sources: Vec::new(),
    }))
    .request_tail(Some(&format!("{revision}_SCRATCH")))
    .unwrap()
}

/// 将稳定的运行时上下文（AGENTS.md、插件静态上下文、权限与模型元数据）插入消息前缀，
/// 紧随 system 之后、首条历史消息之前，保障连续步与跨轮前缀缓存命中（INV-CACHE2）。
fn insert_request_prefix(
    items: &mut Vec<serde_json::Value>,
    options: &crate::model::ModelOptions,
    index: usize,
) {
    if let Some(prefix) = &options.request_prefix {
        let at = index.min(items.len());
        items.insert(at, serde_json::json!({"role":"user","content":prefix}));
    }
}

fn append_request_tail(items: &mut Vec<serde_json::Value>, options: &crate::model::ModelOptions) {
    for update in &options.runtime_updates {
        if !update.text.trim().is_empty() {
            items.push(serde_json::json!({"role":"user","content":update.text}));
        }
    }
    if let Some(context) = &options.request_tail {
        items.push(serde_json::json!({"role":"user","content":context}));
    }
}

fn serialize_request_body_with_limit(
    body: &Value,
    adapter: &str,
    limit: usize,
) -> Result<String, ModelError> {
    struct BoundedJsonWriter {
        bytes: Vec<u8>,
        limit: usize,
        exceeded: bool,
    }

    impl Write for BoundedJsonWriter {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            let remaining = self.limit.saturating_sub(self.bytes.len());
            if buffer.len() > remaining {
                self.bytes.extend_from_slice(&buffer[..remaining]);
                self.exceeded = true;
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "provider request body limit exceeded",
                ));
            }
            self.bytes.extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut writer = BoundedJsonWriter {
        bytes: Vec::new(),
        limit,
        exceeded: false,
    };
    if let Err(error) = serde_json::to_writer(&mut writer, body) {
        if writer.exceeded {
            let limit_label = if limit.is_multiple_of(1024 * 1024) {
                format!("{} MiB", limit / (1024 * 1024))
            } else {
                format!("{limit} bytes")
            };
            return Err(ModelError::request(format!(
                "{adapter} request exceeds the {limit_label} body limit"
            )));
        }
        return Err(ModelError::request(format!(
            "failed to serialize {adapter} request: {error}"
        )));
    }
    String::from_utf8(writer.bytes).map_err(|error| {
        ModelError::request(format!(
            "failed to encode {adapter} request as UTF-8: {error}"
        ))
    })
}

/// FP-02：monitor 成功响应体的有界读取——超限视为无额度（fail-soft
/// None，与解析失败同路）。时间上限（15s 超时）不是字节上限：高速
/// body 足以在超时内耗尽内存。
pub(super) fn read_monitor_body_capped(body: impl Read) -> Option<String> {
    const MONITOR_BODY_CAP: usize = 1024 * 1024;
    let mut text = String::new();
    body.take(MONITOR_BODY_CAP as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > MONITOR_BODY_CAP {
        return None;
    }
    Some(text)
}

pub(super) struct CancelAwareReader<'a, R> {
    inner: R,
    cancel: &'a CancelToken,
    /// DV-7：最近一次字节推进时刻与空闲窗口宽度。
    last_progress: Instant,
    idle_timeout: Duration,
}

impl<'a, R> CancelAwareReader<'a, R> {
    pub(super) fn new(inner: R, cancel: &'a CancelToken) -> Self {
        Self::with_idle_timeout(inner, cancel, STREAM_IDLE_TIMEOUT)
    }

    pub(super) fn with_idle_timeout(
        inner: R,
        cancel: &'a CancelToken,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            inner,
            cancel,
            last_progress: Instant::now(),
            idle_timeout,
        }
    }
}

impl<R: Read> Read for CancelAwareReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Ok(0);
        }
        match self.inner.read(buffer) {
            // EOF 不推进空闲钟（无数据到达）。
            Ok(0) => Ok(0),
            Ok(byte_count) => {
                self.last_progress = Instant::now();
                Ok(byte_count)
            }
            Err(error) if is_stream_poll_timeout(&error) => {
                let idle_for = self.last_progress.elapsed();
                if idle_for >= self.idle_timeout {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        StreamIdleTimedOut(idle_for),
                    ));
                }
                Err(error)
            }
            Err(error) => Err(error),
        }
    }
}

pub(super) fn is_stream_idle_timeout(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|source| source.downcast_ref::<StreamIdleTimedOut>().is_some())
}

pub(super) fn is_stream_poll_timeout(error: &io::Error) -> bool {
    // DV-7：空闲超时错误带 StreamIdleTimedOut 标记——它不是可继续
    // 轮询的常态，必须逃离适配器的 continue 臂。
    if is_stream_idle_timeout(error) {
        return false;
    }
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ) || error
        .get_ref()
        .and_then(|source| source.downcast_ref::<ureq::Error>())
        .is_some_and(|source| matches!(source, ureq::Error::Timeout(_)))
}

fn monitor_agent(timeout: Duration) -> Agent {
    Agent::config_builder()
        .http_status_as_error(false)
        // Monitor shutdown joins its worker synchronously. The global timeout
        // bounds the whole request, including a server that sends headers and
        // then trickles or withholds the body; recv_body also bounds an
        // individual body read.
        .timeout_global(Some(timeout))
        .timeout_connect(Some(timeout))
        .timeout_recv_response(Some(timeout))
        .timeout_recv_body(Some(timeout))
        .build()
        .new_agent()
}

/// 查询 DeepSeek 账户余额（`GET /user/balance`），返回可用总余额文本
/// （如 "110.00"）。任何失败——网络错误、非 2xx、解析失败——都返回
/// None，余额展示随之留空，不影响主流程。
#[allow(dead_code)] // Legacy monitor adapter retained for existing clients.
pub(crate) fn fetch_deepseek_balance(endpoint: &str, api_key: &str) -> Option<String> {
    fetch_deepseek_balance_with_timeout(endpoint, api_key, MONITOR_HTTP_TIMEOUT)
}

fn fetch_deepseek_balance_with_timeout(
    endpoint: &str,
    api_key: &str,
    timeout: Duration,
) -> Option<String> {
    let agent = monitor_agent(timeout);
    let base = endpoint.trim().trim_end_matches('/');
    let url = format!("{base}/user/balance");
    let mut response = agent
        .get(url)
        .header("Authorization", format!("Bearer {api_key}"))
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    // FP-02：有界读取——超限按无额度处理（fail-soft）。
    let body = read_monitor_body_capped(response.body_mut().as_reader())?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    value
        .get("balance_infos")?
        .as_array()?
        .first()?
        .get("total_balance")?
        .as_str()
        .map(str::to_owned)
}

/// 查询 GLM Coding Plan 的 5 小时窗口剩余额度（`GET /api/monitor/
/// usage/quota/limit`，官方 zai-coding-plugins 的 usage-query 同款
/// 端点）。返回剩余百分比文本（如 "62%"）；失败返回 None，不影响
/// 主流程。
///
/// 注意该监控接口的鉴权与模型接口不同：`Authorization` 头直接传
/// token，不带 Bearer 前缀。
#[allow(dead_code)] // Legacy monitor adapter retained for existing clients.
pub(crate) fn fetch_glm_quota(endpoint: &str, api_key: &str) -> Option<String> {
    fetch_glm_quota_with_timeout(endpoint, api_key, MONITOR_HTTP_TIMEOUT)
}

fn fetch_glm_quota_with_timeout(
    endpoint: &str,
    api_key: &str,
    timeout: Duration,
) -> Option<String> {
    let agent = monitor_agent(timeout);
    let domain = endpoint_domain(endpoint)?;
    let url = format!("{domain}/api/monitor/usage/quota/limit");
    let mut response = agent
        .get(url)
        .header("Authorization", api_key)
        .header("Accept-Language", "en-US,en")
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    // FP-02：有界读取——超限按无额度处理（fail-soft）。
    let body = read_monitor_body_capped(response.body_mut().as_reader())?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    parse_glm_quota(&value)
}

/// 从端点 URL 提取 `scheme://host` 部分（如
/// `https://open.bigmodel.cn/api/coding/paas/v4` →
/// `https://open.bigmodel.cn`）。监控接口挂在域名根路径下，与模型
/// 端点的 `/api/coding/paas/v4` 前缀无关。
fn endpoint_domain(endpoint: &str) -> Option<String> {
    let (scheme, rest) = endpoint.trim().split_once("://")?;
    let host = rest.split('/').next()?;
    if host.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{host}"))
}

/// 解析 quota/limit 响应：`data.limits[]` 中 `type == "TOKENS_LIMIT"`
/// 的条目即 5 小时窗口额度，`percentage` 为已用百分比，剩余 =
/// 100 − 已用。percentage 可能是数字或字符串，两种都兼容。
fn parse_glm_quota(value: &serde_json::Value) -> Option<String> {
    let limits = value.get("data")?.get("limits")?.as_array()?;
    let used = limits
        .iter()
        .filter(|item| item.get("type").and_then(|kind| kind.as_str()) == Some("TOKENS_LIMIT"))
        .find_map(|item| {
            item.get("percentage").and_then(|percentage| {
                percentage
                    .as_f64()
                    .or_else(|| percentage.as_str().and_then(|text| text.parse().ok()))
            })
        })?;
    let remaining = (100.0 - used).clamp(0.0, 100.0);
    Some(format!("{}%", remaining.round() as u64))
}

/// 查询 Kimi Coding 会员的 5 小时窗口剩余额度（`GET
/// {coding_base}/usages`，Bearer Key；cc-switch `coding_plan.rs` 的
/// `query_kimi` 同款端点，2026-08 核验）。额度接口与模型接口同源
/// UA 白名单——请求必须带预设注入的 User-Agent（取自
/// `extra_headers`），否则 403。响应 `limits[0].detail.{limit,
/// remaining}` 是 5 小时滚动窗口，剩余百分比 = remaining/limit×100
/// （与 GLM 的 Token 槽位同语义）；失败返回 None，不影响主流程。
#[allow(dead_code)] // Legacy monitor adapter retained for existing clients.
pub(crate) fn fetch_kimi_quota(
    endpoint: &str,
    api_key: &str,
    user_agent: Option<&str>,
) -> Option<String> {
    fetch_kimi_quota_with_timeout(endpoint, api_key, user_agent, MONITOR_HTTP_TIMEOUT)
}

fn fetch_kimi_quota_with_timeout(
    endpoint: &str,
    api_key: &str,
    user_agent: Option<&str>,
    timeout: Duration,
) -> Option<String> {
    let agent = monitor_agent(timeout);
    let base = endpoint.trim().trim_end_matches('/');
    let url = format!("{base}/usages");
    let mut request = agent
        .get(url)
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Accept", "application/json");
    if let Some(user_agent) = user_agent {
        request = request.header("User-Agent", user_agent);
    }
    let mut response = request.call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    // FP-02：有界读取——超限按无额度处理（fail-soft）。
    let body = read_monitor_body_capped(response.body_mut().as_reader())?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    parse_kimi_quota(&value)
}

/// 解析 `GET /coding/v1/usages` 响应：`limits[]` 首个条目的
/// `detail.{limit, remaining}` 是 5 小时滚动窗口（数字或字符串两种
/// 形态都兼容，与 GLM 的 percentage 兼容口径一致）。
fn parse_kimi_quota(value: &serde_json::Value) -> Option<String> {
    let number = |field: &serde_json::Value| {
        field
            .as_f64()
            .or_else(|| field.as_str().and_then(|text| text.parse().ok()))
    };
    let detail = value
        .get("limits")?
        .as_array()?
        .iter()
        .find_map(|item| item.get("detail"))?;
    let limit = number(detail.get("limit")?)?;
    let remaining = number(detail.get("remaining")?)?;
    if limit <= 0.0 {
        return None;
    }
    let remaining_pct = (remaining / limit * 100.0).clamp(0.0, 100.0);
    Some(format!("{}%", remaining_pct.round() as u64))
}

// ─── LLM 重试（能力批次 1 / A）────────────────────────────────────────────
//
// 重试是 provider 层横切行为：factory-backed wrapper 每次尝试构造新的底层
// Model，失败实例绝不复用。取消语义遵循 INV-R2：取消返回携带
// `FinishReason::Cancelled` 的正常响应，绝不降格为 ModelError。

/// HTTP status → 领域错误分类。401/403 与 402 先于其余 4xx 判定。
fn quota_error_kind(body: &str, kind: ModelErrorKind) -> ModelErrorKind {
    if matches!(kind, ModelErrorKind::RateLimited | ModelErrorKind::Client)
        && serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .is_some_and(|value| {
                matches!(
                    value["error"]["code"].as_str(),
                    Some("insufficient_quota" | "quota_exhausted" | "insufficient_balance")
                )
            })
    {
        ModelErrorKind::QuotaExhausted
    } else {
        kind
    }
}

pub(crate) fn error_kind_from_status(status: u16) -> ModelErrorKind {
    match status {
        429 => ModelErrorKind::RateLimited,
        402 => ModelErrorKind::QuotaExhausted,
        401 | 403 => ModelErrorKind::Authentication,
        400..=499 => ModelErrorKind::Client,
        500..=599 => ModelErrorKind::Server,
        _ => ModelErrorKind::Other,
    }
}

/// 从响应头提取厂商请求 ID（`request-id` / `x-request-id` / `x-deepseek-request-id`）。
pub(crate) fn request_id_from_headers(headers: &ureq::http::HeaderMap) -> Option<String> {
    for name in ["request-id", "x-request-id", "x-deepseek-request-id"] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// 从响应头提取 `Retry-After`（delta-seconds 或 HTTP-date 两种标准形态）。
pub(crate) fn retry_hint_from_headers(headers: &ureq::http::HeaderMap) -> Option<crate::RetryHint> {
    let value = headers.get("Retry-After")?.to_str().ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let seconds = parse_retry_after(value, now)?;
    Some(crate::RetryHint {
        retry_after: Duration::from_secs(seconds),
    })
}

/// 解析 `Retry-After` 值为延迟秒数。纯函数，`now_unix` 由调用方注入以便
/// 测试 HTTP-date 分支。
fn parse_retry_after(value: &str, now_unix: i64) -> Option<u64> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds);
    }
    let date = parse_http_date(value)?;
    Some((date - now_unix).max(0) as u64)
}

/// 解析 RFC 1123 HTTP-date（`Sun, 06 Nov 1994 08:49:37 GMT`）为 Unix 秒。
/// 天数换算用 Howard Hinnant 的 civil 算法（days_from_civil），正确覆盖
/// 闰年；不支持已废弃的 asctime / RFC 850 形态（现代服务端不会发出）。
fn parse_http_date(value: &str) -> Option<i64> {
    let value = value
        .trim()
        .strip_suffix(" GMT")
        .or_else(|| value.trim().strip_suffix(" UTC"))?;
    let rest = value.split_once(", ")?.1;
    let mut parts = rest.split(' ');
    let day: i64 = parts.next()?.parse().ok()?;
    let month: i64 = month_index(parts.next()?)?;
    let year: i64 = parts.next()?.parse().ok()?;
    let mut time = parts.next()?.split(':');
    let hour: i64 = time.next()?.parse().ok()?;
    let minute: i64 = time.next()?.parse().ok()?;
    let second: i64 = time.next()?.parse().ok()?;
    if !(1..=31).contains(&day) || !(1..=12).contains(&month) {
        return None;
    }
    // days_from_civil（Hinnant）：以 1970-03-01 为纪元的公历天数。
    let years = if month <= 2 { year - 1 } else { year };
    let era = if years >= 0 { years } else { years - 399 } / 400;
    let year_of_era = years - era * 400;
    let month_shifted = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

fn month_index(name: &str) -> Option<i64> {
    Some(match name {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    })
}

/// 重试策略。默认 4 次尝试、1s/2s/4s 退避、`Retry-After` 钳制 30s、无总
/// deadline（依靠 CancelToken）；title/compaction 等内部请求传入更短的
/// 总 deadline。
#[derive(Clone, Debug)]
pub(crate) struct RetryPolicy {
    /// 包含首次在内的最大尝试次数。
    pub max_attempts: usize,
    /// 第 n 次失败后的退避（下标 n-1）；超出表长时取最后一项。
    pub backoff: Vec<Duration>,
    /// 退避抖动比例（默认 0.1，即 ±10%，钳制在 `[0.0, 0.5]`；仅作用于退避表，不作用于 `Retry-After`）。
    pub jitter_ratio: f64,
    /// 单次 `Retry-After` 提示的上限。
    pub retry_after_cap: Duration,
    /// 覆盖全部尝试与退避的总期限；None 表示只受 CancelToken 约束。
    pub total_deadline: Option<Duration>,
    /// 一个 RetryModel 生命周期内允许的底层 HTTP/factory attempts 总数。
    /// None 时每次 stream 仅受 max_attempts 约束；compaction 用它跨
    /// map/reduce 调用共享“最多 8 次”的硬上限。
    pub total_attempt_cap: Option<usize>,
    /// 当存在可用故障转移备选时，遇 `RateLimited` 且 `Retry-After >= cutoff`
    /// 立即返回错误以触发快速切换，而非原地等待。
    pub failover_retry_after_cutoff: Option<Duration>,
    /// 可选的可重试错误集合覆盖；None 时采用默认集合（Transport / Timeout / RateLimited / Server / EmptyResponse / InvalidToolArguments）。
    pub retryable_kinds: Option<Vec<ModelErrorKind>>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 4,
            backoff: vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
            ],
            jitter_ratio: 0.1,
            retry_after_cap: Duration::from_secs(30),
            total_deadline: None,
            total_attempt_cap: None,
            failover_retry_after_cutoff: None,
            retryable_kinds: None,
        }
    }
}

impl RetryPolicy {
    /// 启用故障自动转移且存在可用备选路由时使用的快切策略：首发 + 1 次快重试。
    pub(crate) fn for_failover() -> Self {
        Self {
            max_attempts: 2,
            backoff: vec![Duration::from_secs(1)],
            jitter_ratio: 0.1,
            retry_after_cap: Duration::from_secs(30),
            total_deadline: None,
            total_attempt_cap: None,
            failover_retry_after_cutoff: Some(Duration::from_secs(15)),
            retryable_kinds: None,
        }
    }

    /// 按路由配置解析重试策略（PR-05）：
    /// - 存在可用故障转移备选时走快切策略；
    /// - 显式配置 `retry_max_attempts` 时优先使用（钳制在 `1..=10`）；
    /// - DeepSeek Messages 路由默认首次 + 5 次重试（对齐 DSH `DEFAULT_MAX_RETRIES = 5`）；
    /// - 其余路由维持既有默认（4 次尝试）零变化（INV-DSF1）。
    pub(crate) fn for_config(config: &crate::ModelConfig, has_failover: bool) -> Self {
        if has_failover {
            return Self::for_failover();
        }
        let mut policy = Self::default();
        if let Some(custom) = config.retry_max_attempts {
            policy.max_attempts = custom.clamp(1, 10);
        } else if config.protocol == crate::ModelProtocol::DeepSeekMessages {
            policy.max_attempts = 6;
            policy.backoff = vec![
                Duration::from_millis(500),
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
                Duration::from_secs(8),
            ];
        }
        policy
    }
}

pub(crate) type ModelBuildFn = Box<dyn Fn() -> Result<Box<dyn Model>, ModelError>>;

const SLEEP_CHUNK: Duration = Duration::from_millis(250);

/// 对基础退避施加 ±jitter_ratio 均匀抖动（零外部依赖 SplitMix64）。
fn apply_backoff_jitter(base: Duration, jitter_ratio: f64, attempt: usize) -> Duration {
    let ratio = jitter_ratio.clamp(0.0, 0.5);
    if ratio == 0.0 || base.is_zero() {
        return base;
    }
    static JITTER_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = JITTER_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() as u64)
        .unwrap_or(0);
    let mut state = seq.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ nanos
        ^ (attempt as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    state = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    state = (state ^ (state >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    state ^= state >> 31;
    let unit = ((state >> 11) as f64 / ((1u64 << 53) as f64)) * 2.0 - 1.0;
    let factor = (1.0 + ratio * unit).max(0.0);
    Duration::from_secs_f64((base.as_secs_f64() * factor).max(0.0))
}

/// 以默认策略包装一个 Model 工厂。每次尝试都通过工厂构造新实例。
pub(crate) fn retry_model(
    provider: impl Into<String>,
    model_id: impl Into<String>,
    build: ModelBuildFn,
) -> Box<dyn Model> {
    retry_model_with(provider, model_id, build, RetryPolicy::default())
}

/// 以自定义策略包装 Model 工厂。
pub(crate) fn retry_model_with(
    provider: impl Into<String>,
    model_id: impl Into<String>,
    build: ModelBuildFn,
    policy: RetryPolicy,
) -> Box<dyn Model> {
    Box::new(RetryModel::new(
        provider,
        model_id,
        build,
        policy,
        Box::new(std::thread::sleep),
        Box::new(Instant::now),
    ))
}

struct RetryModel {
    provider: String,
    model_id: String,
    build: ModelBuildFn,
    policy: RetryPolicy,
    sleep: Box<dyn FnMut(Duration)>,
    now: Box<dyn Fn() -> Instant>,
    deadline_at: Option<Instant>,
    total_attempts: usize,
}

enum RetryOutcome {
    Retry,
    Cancelled,
}

impl RetryModel {
    fn new(
        provider: impl Into<String>,
        model_id: impl Into<String>,
        build: ModelBuildFn,
        policy: RetryPolicy,
        sleep: Box<dyn FnMut(Duration)>,
        now: Box<dyn Fn() -> Instant>,
    ) -> Self {
        let deadline_at = policy.total_deadline.map(|deadline| now() + deadline);
        Self {
            provider: provider.into(),
            model_id: model_id.into(),
            build,
            policy,
            sleep,
            now,
            deadline_at,
            total_attempts: 0,
        }
    }

    fn is_retryable(&self, kind: ModelErrorKind) -> bool {
        if let Some(allowed) = &self.policy.retryable_kinds {
            return allowed.contains(&kind);
        }
        matches!(
            kind,
            ModelErrorKind::Transport
                | ModelErrorKind::Timeout
                | ModelErrorKind::RateLimited
                | ModelErrorKind::Server
                | ModelErrorKind::EmptyResponse
                | ModelErrorKind::InvalidToolArguments
        )
    }

    fn should_fast_failover(&self, error: &ModelError) -> bool {
        let Some(cutoff) = self.policy.failover_retry_after_cutoff else {
            return false;
        };
        error.kind() == ModelErrorKind::RateLimited
            && error
                .retry_hint()
                .is_some_and(|hint| hint.retry_after >= cutoff)
    }

    fn delay_for(&self, error: &ModelError, attempt: usize) -> Duration {
        if let Some(hint) = error.retry_hint() {
            return hint.retry_after.min(self.policy.retry_after_cap);
        }
        let base = self
            .policy
            .backoff
            .get(attempt.saturating_sub(1))
            .or_else(|| self.policy.backoff.last())
            .copied()
            .unwrap_or(Duration::from_secs(1));
        apply_backoff_jitter(base, self.policy.jitter_ratio, attempt)
    }

    fn emit_retry_failure_message(error: &ModelError) -> String {
        match error.provider_request_id() {
            Some(id) => format!("{error} [request_id: {id}]"),
            None => error.to_string(),
        }
    }

    fn exhausted(error: ModelError, attempts: usize, suffix: &str) -> ModelError {
        let message = format!(
            "{} (after {attempts} attempts{suffix})",
            Self::emit_retry_failure_message(&error)
        );
        let mut annotated = ModelError::with_kind(error.kind(), message);
        if let Some(hint) = error.retry_hint() {
            annotated = annotated.with_retry_hint(hint);
        }
        // GFB：定向提示随耗尽包装透传（仅呈现用，不影响重试判定）。
        if let Some(model_hint) = error.model_hint() {
            annotated = annotated.with_model_hint(model_hint);
        }
        if let Some(request_id) = error.provider_request_id() {
            annotated = annotated.with_provider_request_id(request_id);
        }
        annotated
    }

    fn handle_attempt_failure(
        &mut self,
        error: ModelError,
        attempt: usize,
        is_build: bool,
        cancel: &CancelToken,
        start: Instant,
        events: &mut dyn ModelEventSink,
    ) -> Result<RetryOutcome, ModelError> {
        if !self.is_retryable(error.kind()) {
            return Err(error);
        }
        if self.should_fast_failover(&error) {
            let suffix = if is_build {
                " (build failover)"
            } else {
                " (failover)"
            };
            return Err(Self::exhausted(error, attempt, suffix));
        }
        if attempt >= self.policy.max_attempts {
            let suffix = if is_build { " (build)" } else { "" };
            return Err(Self::exhausted(error, attempt, suffix));
        }
        let delay = self.delay_for(&error, attempt);
        if let Some(deadline_at) = self.deadline_at
            && (self.now)() + delay >= deadline_at
        {
            return Err(Self::exhausted(error, attempt, " (deadline exceeded)"));
        }
        emit_retry_scheduled(events, self, attempt, &error, delay);
        if self.sleep_interruptibly(delay, cancel, start) {
            return Ok(RetryOutcome::Cancelled);
        }
        events.emit(ModelEvent::RetryStarted { retry: attempt });
        Ok(RetryOutcome::Retry)
    }

    /// 分段休眠（≤250ms），段间检查取消与总 deadline；返回 true 表示已被
    /// 取消。deadline 到达返回 false，由调用方统一判定并报耗尽。
    fn sleep_interruptibly(
        &mut self,
        mut remaining: Duration,
        cancel: &CancelToken,
        start: Instant,
    ) -> bool {
        while !remaining.is_zero() {
            if cancel.is_cancelled() {
                return true;
            }
            if let Some(deadline) = self.policy.total_deadline
                && (self.now)().saturating_duration_since(start) >= deadline
            {
                return false;
            }
            let chunk = remaining.min(SLEEP_CHUNK);
            (self.sleep)(chunk);
            remaining = remaining.saturating_sub(chunk);
        }
        false
    }
}

impl Model for RetryModel {
    fn provider(&self) -> &str {
        &self.provider
    }

    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn stream(
        &mut self,
        request: ModelRequest<'_>,
        events: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        let start = (self.now)();
        let mut attempt: usize = 0;
        // CB1-01：total_deadline 必须约束**正在进行的网络读取**，而不只是
        // 退避间隔。带 deadline 的请求换用联动子令牌：父令牌（用户 Esc、
        // run 取消）或 deadline 到期任一触发即取消；provider 在 body 轮询
        // 中感知并按 Cancelled 返回。请求结束后 guard 被 drop，watchdog
        // 线程随之退出，不泄漏。
        let _guard = self
            .deadline_at
            .map(|deadline| DeadlineGuard::spawn(request.cancel, deadline));
        let effective_cancel: &CancelToken = _guard
            .as_ref()
            .map(|guard| guard.token())
            .unwrap_or(request.cancel);
        let request = ModelRequest {
            instructions: request.instructions,
            items: request.items,
            tools: request.tools,
            options: request.options,
            cancel: effective_cancel,
            // OC-1：会话 id 必须穿透重试包装——此前硬编码 None，把
            // x-opencode-session 头在主路径上整个剥掉（OC-Go 400 案，
            // 2026-11-18 wire 探针实证）。
            session_id: request.session_id,
        };
        loop {
            if request.cancel.is_cancelled() {
                return Ok(cancelled_response());
            }
            if self
                .policy
                .total_attempt_cap
                .is_some_and(|cap| self.total_attempts >= cap)
            {
                return Err(ModelError::request("model request attempt cap exceeded"));
            }
            attempt += 1;
            self.total_attempts += 1;
            // INV-R6 / CB1-12：构造是本地行为，非瞬态构造失败直接上抛；
            // 瞬态构造失败与 stream 失败走同一重试路径——尚未发出任何可见输出，重试无重复风险。
            let mut model = match (self.build)() {
                Ok(model) => model,
                Err(error) => match self.handle_attempt_failure(
                    error,
                    attempt,
                    true,
                    request.cancel,
                    start,
                    events,
                )? {
                    RetryOutcome::Retry => continue,
                    RetryOutcome::Cancelled => return Ok(cancelled_response()),
                },
            };
            let mut counting = CountingSink::new(events);
            match model.stream(request, &mut counting) {
                Ok(response) => return Ok(response),
                Err(error) => {
                    // INV-R1：已向 sink 发出可见模型输出的失败不可重试——重发会让调用方看到重复输出。
                    if counting.visible_emitted() > 0 {
                        return Err(error);
                    }
                    match self.handle_attempt_failure(
                        error,
                        attempt,
                        false,
                        request.cancel,
                        start,
                        events,
                    )? {
                        RetryOutcome::Retry => {}
                        RetryOutcome::Cancelled => return Ok(cancelled_response()),
                    }
                }
            }
        }
    }
}

/// `llm/retry` 前置事件（catalog §2.3）：一次可重试失败 + 即将退避。
/// 仅在尚未发出任何流事件时到达这里（INV-R1），因此直接走外层 sink。
fn emit_retry_scheduled(
    events: &mut dyn ModelEventSink,
    model: &RetryModel,
    attempt: usize,
    error: &ModelError,
    delay: Duration,
) {
    events.emit(ModelEvent::RetryScheduled {
        retry: attempt,
        max_retries: model.policy.max_attempts.saturating_sub(1),
        delay_ms: delay.as_millis() as u64,
        failure: crate::model::RetryFailure {
            message: RetryModel::emit_retry_failure_message(error),
            code: error_code(error.kind()),
            status: None,
            provider_retry_after_ms: error
                .retry_hint()
                .map(|hint| hint.retry_after.as_millis() as u64),
        },
    });
}

/// CLAT ModelErrorKind 的小写串（catalog §2.6 的 code 口径）。
fn error_code(kind: ModelErrorKind) -> String {
    let text = match kind {
        ModelErrorKind::ContextCapacity => "context_capacity",
        ModelErrorKind::ImageCapacity => "image_capacity",
        ModelErrorKind::Transport => "transport",
        ModelErrorKind::RateLimited => "rate_limited",
        ModelErrorKind::QuotaExhausted => "quota_exhausted",
        ModelErrorKind::Server => "server",
        ModelErrorKind::Client => "client",
        ModelErrorKind::Authentication => "authentication",
        ModelErrorKind::Decode => "decode",
        ModelErrorKind::Request => "request",
        ModelErrorKind::Cancelled => "cancelled",
        ModelErrorKind::ContentRefused => "content_refused",
        ModelErrorKind::EmptyResponse => "empty_response",
        ModelErrorKind::InvalidToolArguments => "invalid_tool_arguments",
        ModelErrorKind::Timeout => "timeout",
        ModelErrorKind::StreamClosed => "stream_closed",
        ModelErrorKind::MalformedResponse => "malformed_response",
        ModelErrorKind::Other => "other",
    };
    text.to_owned()
}

/// deadline watchdog：监控父令牌与绝对到期时刻，任一触发即取消交给
/// provider 的子令牌；`done` 置位后线程立即退出（请求已返回，无需再等）。
/// Drop 时 join，保证线程生命周期与请求一致。
struct DeadlineGuard {
    token: CancelToken,
    done: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl DeadlineGuard {
    fn spawn(parent: &CancelToken, deadline_at: Instant) -> Self {
        let token = CancelToken::with_deadline(deadline_at);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watcher_token = token.clone();
        let watcher_done = Arc::clone(&done);
        let parent = parent.clone();
        let handle = std::thread::Builder::new()
            .name("clat-deadline".into())
            .spawn(move || {
                loop {
                    if watcher_done.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    if parent.is_cancelled() || Instant::now() >= deadline_at {
                        watcher_token.cancel();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            })
            .expect("spawn deadline watchdog");
        Self {
            token,
            done,
            handle: Some(handle),
        }
    }

    fn token(&self) -> &CancelToken {
        &self.token
    }
}

impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        self.done.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// 转发并计数的 ModelEventSink 装饰器：重试边界用它判定"本次尝试是否已
/// 向调用方发出过流事件"。
struct CountingSink<'a> {
    inner: &'a mut dyn ModelEventSink,
    visible_count: usize,
}

impl<'a> CountingSink<'a> {
    fn new(inner: &'a mut dyn ModelEventSink) -> Self {
        Self {
            inner,
            visible_count: 0,
        }
    }

    fn visible_emitted(&self) -> usize {
        self.visible_count
    }
}

impl ModelEventSink for CountingSink<'_> {
    fn emit(&mut self, event: ModelEvent) {
        if matches!(
            event,
            ModelEvent::TextDelta { .. }
                | ModelEvent::RefusalDelta { .. }
                | ModelEvent::ReasoningDelta { .. }
                | ModelEvent::ReasoningSummaryDelta { .. }
                | ModelEvent::ToolCallCompleted { .. }
                | ModelEvent::ResponseCompleted { .. }
        ) {
            self.visible_count += 1;
        }
        self.inner.emit(event);
    }
}

fn cancelled_response() -> ModelResponse {
    ModelResponse {
        text: String::new(),
        tool_calls: Vec::new(),
        finish_reason: FinishReason::Cancelled,
        usage: None,
        provider_response_id: None,
        provider_state: Vec::new(),
        reasoning: None,
    }
}

/// CANCEL-1（AG-DOGFOOD-2）：手动取消令牌没有可预置的请求级超时
/// （deadline 令牌经 `remaining()` 配 timeout_global，见各 send()），
/// 因此 connect / 响应头等待阶段完全观察不到取消——思考型端点按住
/// 响应头时按 Esc，run 要等端点写头或 60s 超时才停（2026-10-13 实测
/// 5.0s+，docs/todo/ag-dogfood2-cancel1-party-ab-2026-10-13.md C2/S3）。
/// 这里把阻塞 send 挪到一次性辅助线程，调用方以 STREAM_BODY_POLL_TIMEOUT
/// 为节拍竞速取消：任一先到。
///
/// 辅助线程在取消获胜时不 join：它在 ureq 的 connect(30s)/响应头(60s)
/// 超时或端点响应后丢弃 Response（关闭套接字）自行退出——有界、发送
/// 后无共享可变状态；run 已终态，不得为它等待。已发出请求的服务端成
/// 本不可撤回（C3 best-effort 边界）。
pub(super) enum CancelRaceOutcome<T> {
    Completed(T),
    Cancelled,
    /// 辅助线程未交付值就退出（未预期——闭包不 panic 是构造前提）。
    /// 不冒称用户取消，由调用方按 Transport 错误上抛。
    HelperLost,
}

pub(super) fn race_send_with_cancel<F, T>(send: F, cancel: &CancelToken) -> CancelRaceOutcome<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    if cancel.is_cancelled() {
        return CancelRaceOutcome::Cancelled;
    }
    let (delivered, inbox) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("clat-provider-send".into())
        .spawn(move || {
            let _ = delivered.send(send());
        })
        .expect("provider send helper thread");
    loop {
        match inbox.recv_timeout(STREAM_BODY_POLL_TIMEOUT) {
            Ok(value) => return CancelRaceOutcome::Completed(value),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() {
                    return CancelRaceOutcome::Cancelled;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return CancelRaceOutcome::HelperLost;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FP-02：错误体/monitor 体的有界读取——无限源只读帽量字节即止
    ///（错误体截断保留 + 尾标；monitor 超限 → 无额度 None）。pre-fix
    /// 的 read_to_string 对无限源是先读满内存——有界形状即判别面。
    #[test]
    fn error_and_monitor_body_reads_are_bounded() {
        struct InfiniteBody;
        impl Read for InfiniteBody {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                buffer.fill(b'e');
                Ok(buffer.len())
            }
        }
        let error_body = read_error_body_capped(InfiniteBody, MAX_ERROR_BODY_BYTES);
        assert!(
            error_body.len() <= MAX_ERROR_BODY_BYTES + "[truncated]".len() + 3,
            "error body stays capped: {}",
            error_body.len()
        );
        assert!(error_body.ends_with("[truncated]"));
        assert!(
            read_monitor_body_capped(InfiniteBody).is_none(),
            "oversized monitor bodies mean no quota"
        );
        let small = read_error_body_capped("bad request".as_bytes(), MAX_ERROR_BODY_BYTES);
        assert_eq!(small, "bad request", "small bodies pass through verbatim");
    }

    /// Final request bytes are a separate budget from image admission and
    /// provider policy. Use a tiny injected cap so this discriminates the
    /// writer's stop-before-growth behavior without allocating a 32MiB fixture.
    #[test]
    fn provider_request_serialization_is_bounded_before_outbound_allocation() {
        assert_eq!(
            serialize_request_body_with_limit(&serde_json::json!({"ok": true}), "test", 32)
                .expect("small body"),
            r#"{"ok":true}"#
        );
        let error = serialize_request_body_with_limit(
            &serde_json::json!({"payload": "this string cannot fit"}),
            "test",
            12,
        )
        .expect_err("body beyond the cap must not be serialized for transport");
        assert!(
            error
                .to_string()
                .contains("exceeds the 12 bytes body limit"),
            "error stays actionable: {error}"
        );
    }

    use crate::{ModelProtocol, ProviderCredentials};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    #[test]
    fn masks_provider_credentials_values() {
        let mut credentials = ProviderCredentials::for_protocol(ModelProtocol::OpenAiResponses);
        credentials.push_str(0, "abcdef");
        assert_eq!(credentials.masked_value(0), "••••••");
        for protocol in [
            ModelProtocol::OpenAiResponses,
            ModelProtocol::OpenAiCompatible,
        ] {
            assert_eq!(ProviderCredentials::field_label(protocol, 0), "API Key");
            assert_eq!(
                ProviderCredentials::field_label(protocol, 1),
                "Provider value"
            );
        }
    }

    #[test]
    fn extracts_the_domain_from_endpoint_urls() {
        assert_eq!(
            endpoint_domain("https://open.bigmodel.cn/api/coding/paas/v4").as_deref(),
            Some("https://open.bigmodel.cn")
        );
        assert_eq!(
            endpoint_domain("https://api.z.ai/api/anthropic").as_deref(),
            Some("https://api.z.ai")
        );
        assert_eq!(endpoint_domain("open.bigmodel.cn").as_deref(), None);
    }

    #[test]
    fn parses_glm_quota_remaining_percentage() {
        // 官方 usage-query 响应结构：TOKENS_LIMIT 为 5 小时窗口已用百分比。
        let body = serde_json::json!({
            "data": {
                "limits": [
                    {"type": "TIME_LIMIT", "percentage": 12.3},
                    {"type": "TOKENS_LIMIT", "percentage": 40.5}
                ]
            }
        });
        assert_eq!(parse_glm_quota(&body).as_deref(), Some("60%"));

        // percentage 为字符串时同样兼容。
        let string_body = serde_json::json!({
            "data": {"limits": [{"type": "TOKENS_LIMIT", "percentage": "75.4"}]}
        });
        assert_eq!(parse_glm_quota(&string_body).as_deref(), Some("25%"));

        // 已用超限钳制为 0%，缺失 TOKENS_LIMIT 返回 None。
        let exhausted = serde_json::json!({
            "data": {"limits": [{"type": "TOKENS_LIMIT", "percentage": 105.0}]}
        });
        assert_eq!(parse_glm_quota(&exhausted).as_deref(), Some("0%"));
        let missing = serde_json::json!({"data": {"limits": [{"type": "TIME_LIMIT"}]}});
        assert_eq!(parse_glm_quota(&missing), None);
    }

    /// Kimi Coding `/coding/v1/usages` 的解析（cc-switch query_kimi
    /// 同款响应结构）：`limits[0].detail.{limit, remaining}` 是 5 小时
    /// 滚动窗口的绝对值，剩余百分比与 GLM Token 槽位同语义。
    #[test]
    fn parses_kimi_quota_remaining_percentage() {
        let body = serde_json::json!({
            "limits": [
                {"detail": {"limit": 200.0, "remaining": 130.0, "resetTime": "2026-08-20T00:00:00Z"}}
            ],
            "usage": {"limit": 5000.0, "remaining": 4200.0}
        });
        assert_eq!(parse_kimi_quota(&body).as_deref(), Some("65%"));

        // 数值为字符串时同样兼容；只认 limits[]，周窗口 usage 不参与。
        let string_body = serde_json::json!({
            "limits": [
                {"detail": {"limit": "200", "remaining": "50"}}
            ],
            "usage": {"limit": 5000.0, "remaining": 4900.0}
        });
        assert_eq!(parse_kimi_quota(&string_body).as_deref(), Some("25%"));

        // 用尽钳制为 0%；limit 非正数、缺 detail 都返回 None。
        let exhausted = serde_json::json!({
            "limits": [{"detail": {"limit": 100.0, "remaining": -3.0}}]
        });
        assert_eq!(parse_kimi_quota(&exhausted).as_deref(), Some("0%"));
        let missing = serde_json::json!({"usage": {"limit": 5000.0, "remaining": 1.0}});
        assert_eq!(parse_kimi_quota(&missing), None);
    }

    #[test]
    fn monitor_request_has_an_end_to_end_body_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow monitor server");
        let address = listener.local_addr().expect("monitor server address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept monitor request");
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request).expect("read monitor request");
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 54\r\nConnection: close\r\n\r\n",
                )
                .expect("write response headers");
            stream.flush().expect("flush response headers");
            std::thread::sleep(Duration::from_millis(250));
            let _ = stream.write_all(br#"{"balance_infos":[{"total_balance":"110.00"}]}"#);
        });

        let started = Instant::now();
        let result = fetch_deepseek_balance_with_timeout(
            &format!("http://{address}"),
            "test-key",
            Duration::from_millis(50),
        );
        let elapsed = started.elapsed();

        assert_eq!(result, None);
        assert!(
            elapsed < Duration::from_millis(200),
            "body read exceeded its end-to-end deadline: {elapsed:?}"
        );
        server.join().expect("join slow monitor server");
    }

    // ─── Retry-After 解析（A.3 前置单测）─────────────────────────────────

    #[test]
    fn parses_retry_after_delta_seconds_and_http_dates() {
        // delta-seconds 直接透传。
        assert_eq!(parse_retry_after("3", 1_000_000), Some(3));
        assert_eq!(parse_retry_after(" 0 ", 1_000_000), Some(0));
        // RFC 1123 HTTP-date：与 now 的差值即延迟；过去的日期钳制为 0。
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:49:37 GMT", 784_111_777),
            Some(0)
        );
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:49:37 GMT", 784_111_767),
            Some(10)
        );
        // 已知锚点：Unix 纪元与 2024-02-29（闰日）各换算一次。
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            parse_http_date("Thu, 29 Feb 2024 00:00:00 GMT"),
            Some(1_709_164_800)
        );
        // 非法输入返回 None，绝不猜测。
        assert_eq!(parse_retry_after("soon", 1_000_000), None);
        assert_eq!(parse_retry_after("", 1_000_000), None);
        assert_eq!(parse_http_date("not a date"), None);
    }

    #[test]
    fn goal_handoff_recognizes_structured_quota_errors() {
        use ModelErrorKind::{QuotaExhausted, RateLimited};
        assert_eq!(
            quota_error_kind(r#"{"error":{"code":"insufficient_quota"}}"#, RateLimited),
            QuotaExhausted,
        );
        for body in [
            r#"{"error":{"code":"rate_limit_exceeded"}}"#,
            r#"{"error":{"message":"quota_exhausted"}}"#,
        ] {
            assert_eq!(quota_error_kind(body, RateLimited), RateLimited);
        }
    }

    #[test]
    fn classifies_http_status_into_domain_kinds() {
        use crate::ModelErrorKind as K;
        assert_eq!(error_kind_from_status(429), K::RateLimited);
        assert_eq!(error_kind_from_status(402), K::QuotaExhausted);
        assert_eq!(error_kind_from_status(401), K::Authentication);
        assert_eq!(error_kind_from_status(403), K::Authentication);
        assert_eq!(error_kind_from_status(400), K::Client);
        assert_eq!(error_kind_from_status(404), K::Client);
        assert_eq!(error_kind_from_status(422), K::Client);
        assert_eq!(error_kind_from_status(500), K::Server);
        assert_eq!(error_kind_from_status(503), K::Server);
        assert_eq!(error_kind_from_status(302), K::Other);
    }

    // ─── RetryModel（A.3）────────────────────────────────────────────────

    use crate::model::{FinishReason, ModelItem, ModelOptions};
    use crate::tool::ToolDefinition;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// 脚本化 Fake：工厂每次产出新实例，实例消费脚本队列的一个条目并
    /// 记录自身被调用次数——INV-R6 要求失败实例绝不复用。
    struct ScriptedModel {
        behavior: Behavior,
        calls: Arc<AtomicUsize>,
    }

    enum Behavior {
        RateLimited(Option<Duration>),
        Client,
        EventsThenTransport,
        Success,
        CancelThenRateLimited(CancelToken),
    }

    impl Model for ScriptedModel {
        fn provider(&self) -> &str {
            "scripted"
        }

        fn model_id(&self) -> &str {
            "scripted-1"
        }

        fn stream(
            &mut self,
            _request: ModelRequest<'_>,
            events: &mut dyn ModelEventSink,
        ) -> Result<ModelResponse, ModelError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match &self.behavior {
                Behavior::RateLimited(hint) => {
                    let mut error =
                        ModelError::with_kind(ModelErrorKind::RateLimited, "scripted rate limit");
                    if let Some(delay) = hint {
                        error = error.with_retry_hint(crate::RetryHint {
                            retry_after: *delay,
                        });
                    }
                    Err(error)
                }
                Behavior::Client => Err(ModelError::with_kind(
                    ModelErrorKind::Client,
                    "scripted bad request",
                )),
                Behavior::EventsThenTransport => {
                    events.emit(ModelEvent::ResponseStarted { response_id: None });
                    events.emit(ModelEvent::TextDelta {
                        delta: "partial".into(),
                    });
                    Err(ModelError::transport("scripted broken pipe"))
                }
                Behavior::Success => {
                    events.emit(ModelEvent::ResponseCompleted {
                        finish_reason: FinishReason::Completed,
                    });
                    Ok(ModelResponse {
                        text: "ok".into(),
                        tool_calls: Vec::new(),
                        finish_reason: FinishReason::Completed,
                        usage: None,
                        provider_response_id: None,
                        provider_state: Vec::new(),
                        reasoning: None,
                    })
                }
                Behavior::CancelThenRateLimited(cancel) => {
                    cancel.cancel();
                    Err(ModelError::with_kind(
                        ModelErrorKind::RateLimited,
                        "scripted rate limit",
                    ))
                }
            }
        }
    }

    struct Script {
        queue: Mutex<VecDeque<Behavior>>,
        instance_calls: Mutex<Vec<Arc<AtomicUsize>>>,
        builds: Arc<AtomicUsize>,
    }

    impl Script {
        fn new(behaviors: Vec<Behavior>) -> Arc<Self> {
            Arc::new(Self {
                queue: Mutex::new(behaviors.into()),
                instance_calls: Mutex::new(Vec::new()),
                builds: Arc::new(AtomicUsize::new(0)),
            })
        }

        fn factory(self: &Arc<Self>) -> Box<dyn Fn() -> Result<Box<dyn Model>, ModelError>> {
            let script = Arc::clone(self);
            Box::new(move || {
                script.builds.fetch_add(1, Ordering::SeqCst);
                let behavior = script
                    .queue
                    .lock()
                    .expect("script queue")
                    .pop_front()
                    .unwrap_or(Behavior::Success);
                let calls = Arc::new(AtomicUsize::new(0));
                script
                    .instance_calls
                    .lock()
                    .expect("instance calls")
                    .push(Arc::clone(&calls));
                Ok(Box::new(ScriptedModel { behavior, calls }) as Box<dyn Model>)
            })
        }

        fn builds(&self) -> usize {
            self.builds.load(Ordering::SeqCst)
        }

        fn assert_each_instance_called_once(&self) {
            for (index, calls) in self
                .instance_calls
                .lock()
                .expect("calls")
                .iter()
                .enumerate()
            {
                assert_eq!(
                    calls.load(Ordering::SeqCst),
                    1,
                    "instance {index} was invoked more than once"
                );
            }
        }
    }

    struct FakeTime {
        now: Mutex<Instant>,
        slept: Mutex<Vec<Duration>>,
    }

    impl FakeTime {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                now: Mutex::new(Instant::now()),
                slept: Mutex::new(Vec::new()),
            })
        }

        fn sleeper(self: &Arc<Self>) -> Box<dyn FnMut(Duration)> {
            let time = Arc::clone(self);
            Box::new(move |chunk| {
                time.slept.lock().expect("slept").push(chunk);
                *time.now.lock().expect("now") += chunk;
            })
        }

        fn clock(self: &Arc<Self>) -> Box<dyn Fn() -> Instant> {
            let time = Arc::clone(self);
            Box::new(move || *time.now.lock().expect("now"))
        }

        fn total_slept(&self) -> Duration {
            self.slept
                .lock()
                .expect("slept")
                .iter()
                .copied()
                .fold(Duration::ZERO, |sum, chunk| sum + chunk)
        }
    }

    /// OC-1 判别（2026-11-18 OC-Go 400 案）：RetryModel 重建 ModelRequest
    /// 时曾硬编码 `session_id: None`，把 x-opencode-session 头在主路径
    /// 整个剥掉（主路径模型都经重试包装）。删透传即红。
    #[test]
    fn retry_wrapper_passes_the_session_id_through_to_the_provider() {
        struct CaptureModel(Arc<std::sync::Mutex<Vec<Option<String>>>>);
        impl Model for CaptureModel {
            fn provider(&self) -> &str {
                "capture"
            }
            fn model_id(&self) -> &str {
                "capture-1"
            }
            fn stream(
                &mut self,
                request: ModelRequest<'_>,
                _events: &mut dyn ModelEventSink,
            ) -> Result<ModelResponse, ModelError> {
                self.0
                    .lock()
                    .expect("captured sessions")
                    .push(request.session_id.map(str::to_owned));
                Ok(ModelResponse {
                    text: "ok".into(),
                    tool_calls: Vec::new(),
                    finish_reason: FinishReason::Completed,
                    usage: None,
                    provider_response_id: None,
                    provider_state: Vec::new(),
                    reasoning: None,
                })
            }
        }
        let seen: Arc<std::sync::Mutex<Vec<Option<String>>>> = Arc::default();
        let capture = Arc::clone(&seen);
        let build: ModelBuildFn = {
            Box::new(move || {
                let capture = Arc::clone(&capture);
                Ok(Box::new(CaptureModel(capture)) as Box<dyn Model>)
            })
        };
        let mut model = retry_model_with("capture", "capture-1", build, RetryPolicy::default());
        let scope = RequestScope::new(CancelToken::new());
        let mut request = scope.request();
        request.session_id = Some("sess-oc-9");
        model.stream(request, &mut Vec::new()).expect("stream");
        assert_eq!(
            *seen.lock().expect("captured sessions"),
            vec![Some("sess-oc-9".to_owned())],
            "the retry wrapper must forward the run's session id"
        );
    }

    /// 持有 ModelRequest 引用的栈上数据，测试期间保持存活。
    struct RequestScope {
        items: [ModelItem; 0],
        tools: [ToolDefinition; 0],
        options: ModelOptions,
        cancel: CancelToken,
    }

    impl RequestScope {
        fn new(cancel: CancelToken) -> Self {
            Self {
                items: [],
                tools: [],
                options: ModelOptions::default(),
                cancel,
            }
        }

        fn request(&self) -> ModelRequest<'_> {
            ModelRequest {
                instructions: None,
                items: &self.items,
                tools: &self.tools,
                options: &self.options,
                cancel: &self.cancel,

                session_id: None,
            }
        }
    }

    fn retry_fixture(
        behaviors: Vec<Behavior>,
        policy: RetryPolicy,
    ) -> (RetryModel, Arc<Script>, Arc<FakeTime>, Vec<ModelEvent>) {
        let script = Script::new(behaviors);
        let time = FakeTime::new();
        let model = RetryModel::new(
            "scripted",
            "scripted-1",
            script.factory(),
            policy,
            time.sleeper(),
            time.clock(),
        );
        (model, script, time, Vec::new())
    }

    #[test]
    fn retry_recovers_from_rate_limits_with_fresh_instances() {
        let (mut model, script, _time, mut sink) = retry_fixture(
            vec![
                Behavior::RateLimited(None),
                Behavior::RateLimited(None),
                Behavior::Success,
            ],
            RetryPolicy {
                backoff: vec![Duration::from_millis(1)],
                ..RetryPolicy::default()
            },
        );
        let scope = RequestScope::new(CancelToken::new());
        let response = model
            .stream(scope.request(), &mut sink)
            .expect("third attempt succeeds");
        assert_eq!(response.text, "ok");
        assert_eq!(response.finish_reason, FinishReason::Completed);
        // 每个实例只调用一次（INV-R6），工厂恰好构造 3 个实例。
        script.assert_each_instance_called_once();
        assert_eq!(script.builds(), 3);
        // 恰好一次 ResponseCompleted（INV-R4：重试对上层不可见）。
        let completed = sink
            .iter()
            .filter(|event| matches!(event, ModelEvent::ResponseCompleted { .. }))
            .count();
        assert_eq!(completed, 1);
    }

    #[test]
    fn stream_failure_after_events_is_not_retried() {
        let (mut model, script, _time, mut sink) = retry_fixture(
            vec![Behavior::EventsThenTransport, Behavior::Success],
            RetryPolicy {
                backoff: vec![Duration::from_millis(1)],
                ..RetryPolicy::default()
            },
        );
        let scope = RequestScope::new(CancelToken::new());
        let error = model
            .stream(scope.request(), &mut sink)
            .expect_err("must propagate");
        assert_eq!(error.kind(), ModelErrorKind::Transport);
        // INV-R1：已发流事件后绝不重试——工厂只构造了一个实例。
        assert_eq!(script.builds(), 1);
        script.assert_each_instance_called_once();
        assert_eq!(sink.len(), 2, "events must not be replayed");
    }

    #[test]
    fn client_errors_are_not_retried() {
        let (mut model, script, _time, mut sink) = retry_fixture(
            vec![Behavior::Client, Behavior::Success],
            RetryPolicy::default(),
        );
        let scope = RequestScope::new(CancelToken::new());
        let error = model
            .stream(scope.request(), &mut sink)
            .expect_err("4xx is final");
        assert_eq!(error.kind(), ModelErrorKind::Client);
        assert_eq!(script.builds(), 1, "INV-R3: zero retries for 4xx");
    }

    #[test]
    fn cancel_during_backoff_returns_cancelled_response() {
        // Fake 在第一次尝试内触发取消：退避分段的第一段之前即可观察到。
        let trigger = CancelToken::new();
        let (mut model, script, _time, mut sink) = retry_fixture(
            vec![
                Behavior::CancelThenRateLimited(trigger.clone()),
                Behavior::Success,
            ],
            RetryPolicy {
                backoff: vec![Duration::from_secs(1)],
                ..RetryPolicy::default()
            },
        );
        let scope = RequestScope::new(trigger);
        let response = model
            .stream(scope.request(), &mut sink)
            .expect("cancel is not an error");
        // INV-R2：取消降格为正常 Cancelled 响应，绝不变成 ModelError。
        assert_eq!(response.finish_reason, FinishReason::Cancelled);
        assert!(response.text.is_empty());
        assert_eq!(script.builds(), 1);
        // 重试元事件（llm/retry 的模型层载体）允许出现；文本类流事件
        // 仍然一个都没有——重发不会产生重复输出（INV-R1 仍成立）。
        assert!(
            sink.iter().all(|event| matches!(
                event,
                ModelEvent::RetryScheduled { .. } | ModelEvent::RetryStarted { .. }
            )),
            "unexpected stream events in sink: {sink:?}"
        );
    }

    /// GFB：定向提示码必须穿过 exhausted 包装（终态呈现依赖它）。
    #[test]
    fn exhausted_keeps_the_model_hint_for_presentation() {
        let error = ModelError::transport("compatible API request failed: cut")
            .with_model_hint(crate::model::ModelErrorHint::GatewayFirstByte);
        let annotated = RetryModel::exhausted(error, 4, "");
        assert_eq!(
            annotated.model_hint(),
            Some(crate::model::ModelErrorHint::GatewayFirstByte),
            "hint must survive the exhausted wrapper"
        );
        assert_eq!(annotated.kind(), ModelErrorKind::Transport);
        assert!(annotated.to_string().contains("4 attempts"));
    }

    #[test]
    fn exhausted_retries_report_attempt_count() {
        let (mut model, script, _time, mut sink) = retry_fixture(
            vec![
                Behavior::RateLimited(None),
                Behavior::RateLimited(None),
                Behavior::RateLimited(None),
                Behavior::RateLimited(None),
                Behavior::Success,
            ],
            RetryPolicy {
                backoff: vec![Duration::from_millis(1)],
                ..RetryPolicy::default()
            },
        );
        let scope = RequestScope::new(CancelToken::new());
        let error = model
            .stream(scope.request(), &mut sink)
            .expect_err("retries exhausted");
        assert_eq!(error.kind(), ModelErrorKind::RateLimited);
        assert!(error.to_string().contains("4 attempts"), "got: {error}");
        assert_eq!(script.builds(), 4);
    }

    #[test]
    fn retry_after_hint_is_capped_at_thirty_seconds() {
        let (mut model, _script, time, mut sink) = retry_fixture(
            vec![
                Behavior::RateLimited(Some(Duration::from_secs(120))),
                Behavior::Success,
            ],
            RetryPolicy {
                backoff: vec![Duration::from_millis(1)],
                ..RetryPolicy::default()
            },
        );
        let scope = RequestScope::new(CancelToken::new());
        let response = model
            .stream(scope.request(), &mut sink)
            .expect("second attempt succeeds");
        assert_eq!(response.text, "ok");
        // INV-R5：120s 提示被钳制到 30s，以 250ms 分段睡满。
        assert_eq!(time.total_slept(), Duration::from_secs(30));
    }

    #[test]
    fn total_deadline_bounds_attempts_and_backoff() {
        // 退避 1s/2s/4s、总 deadline 5s：第 3 次尝试后 elapsed=3s，3+4>=5
        // → 不再进行第 4 次尝试，报 3 attempts。
        let (mut model, script, _time, mut sink) = retry_fixture(
            vec![
                Behavior::RateLimited(None),
                Behavior::RateLimited(None),
                Behavior::RateLimited(None),
                Behavior::RateLimited(None),
                Behavior::Success,
            ],
            RetryPolicy {
                backoff: vec![
                    Duration::from_secs(1),
                    Duration::from_secs(2),
                    Duration::from_secs(4),
                ],
                total_deadline: Some(Duration::from_secs(5)),
                ..RetryPolicy::default()
            },
        );
        let scope = RequestScope::new(CancelToken::new());
        let error = model
            .stream(scope.request(), &mut sink)
            .expect_err("deadline reached");
        assert!(error.to_string().contains("3 attempts"), "got: {error}");
        assert!(error.to_string().contains("deadline"), "got: {error}");
        assert_eq!(script.builds(), 3);
    }

    #[test]
    fn total_deadline_bounds_a_silent_sse_body() {
        // 审计 CB1-01：服务器返回响应头后永远沉默——deadline watchdog 必须
        // 取消进行中的读取，stream 在墙钟上有界返回，而不是无限轮询。
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            // 响应头声明很长的 body，但一个字节都不发。
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 100000\r\n\r\n"
            )
            .expect("headers");
            let _ = stream.flush();
            std::thread::sleep(Duration::from_secs(5));
        });
        let config = crate::ModelConfig {
            protocol: ModelProtocol::OpenAiCompatible,
            model: "silent".into(),
            endpoint: format!("http://{address}/v1"),
            request_path: "/chat/completions".into(),
            ..crate::ModelConfig::default()
        };
        let mut model = retry_model_with(
            "silent",
            "silent",
            {
                let config = config.clone();
                Box::new(move || {
                    Ok(Box::new(
                        super::OpenAiCompatibleModel::from_runtime_fields(Vec::new(), &config)
                            .expect("model"),
                    ) as Box<dyn Model>)
                })
            },
            RetryPolicy {
                max_attempts: 2,
                backoff: vec![Duration::from_millis(100)],
                total_deadline: Some(Duration::from_millis(400)),
                ..RetryPolicy::default()
            },
        );
        let items = vec![crate::ModelItem::user_text("hello")];
        let tools = vec![];
        let options = crate::ModelOptions::default();
        let mut sink = Vec::new();
        let started = Instant::now();
        let response = model
            .stream(
                ModelRequest {
                    instructions: None,
                    items: &items,
                    tools: &tools,
                    options: &options,
                    cancel: &CancelToken::new(),

                    session_id: None,
                },
                &mut sink,
            )
            .expect("bounded return");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(3),
            "stream must be wall-clock bounded, took {elapsed:?}"
        );
        assert_eq!(response.finish_reason, FinishReason::Cancelled);
        // 服务器线程 5s 后自行退出；不 join，测试结束即 detach。
        drop(server);
    }

    #[test]
    fn total_deadline_also_bounds_waiting_for_response_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            // 接收请求后连响应头也不发。provider 的 60s 默认 header timeout
            // 不得覆盖内部请求的 400ms 绝对 deadline。
            std::thread::sleep(Duration::from_secs(3));
        });
        let config = crate::ModelConfig {
            protocol: ModelProtocol::OpenAiCompatible,
            model: "silent-headers".into(),
            endpoint: format!("http://{address}/v1"),
            request_path: "/chat/completions".into(),
            ..crate::ModelConfig::default()
        };
        let mut model = retry_model_with(
            "silent-headers",
            "silent-headers",
            {
                let config = config.clone();
                Box::new(move || {
                    Ok(Box::new(
                        super::OpenAiCompatibleModel::from_runtime_fields(Vec::new(), &config)
                            .expect("model"),
                    ) as Box<dyn Model>)
                })
            },
            RetryPolicy {
                max_attempts: 1,
                total_deadline: Some(Duration::from_millis(400)),
                total_attempt_cap: Some(1),
                ..RetryPolicy::default()
            },
        );
        let items = vec![crate::ModelItem::user_text("hello")];
        let tools = vec![];
        let options = crate::ModelOptions::default();
        let mut sink = Vec::new();
        let started = Instant::now();
        let _ = model.stream(
            ModelRequest {
                instructions: None,
                items: &items,
                tools: &tools,
                options: &options,
                cancel: &CancelToken::new(),

                session_id: None,
            },
            &mut sink,
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "response-header wait ignored the request deadline"
        );
        drop(server);
    }

    #[test]
    fn parent_cancellation_fires_the_deadline_guard_child_token() {
        // 审计 CB1-01：带 deadline 的请求换用联动子令牌——父令牌（用户
        // Esc/run 取消）必须即时传导，不能等满 deadline。
        struct HangUntilCancelled;
        impl Model for HangUntilCancelled {
            fn provider(&self) -> &str {
                "hang"
            }
            fn model_id(&self) -> &str {
                "hang"
            }
            fn stream(
                &mut self,
                request: ModelRequest<'_>,
                _events: &mut dyn ModelEventSink,
            ) -> Result<ModelResponse, ModelError> {
                while !request.cancel.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(ModelResponse {
                    text: String::new(),
                    tool_calls: Vec::new(),
                    finish_reason: FinishReason::Cancelled,
                    usage: None,
                    provider_response_id: None,
                    provider_state: Vec::new(),
                    reasoning: None,
                })
            }
        }
        let parent = CancelToken::new();
        let canceler = parent.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            canceler.cancel();
        });
        let mut model = retry_model_with(
            "hang",
            "hang",
            Box::new(|| Ok(Box::new(HangUntilCancelled) as Box<dyn Model>)),
            RetryPolicy {
                max_attempts: 1,
                total_deadline: Some(Duration::from_secs(30)),
                ..RetryPolicy::default()
            },
        );
        let items = vec![crate::ModelItem::user_text("x")];
        let tools = vec![];
        let options = crate::ModelOptions::default();
        let mut sink = Vec::new();
        let started = Instant::now();
        let response = model
            .stream(
                ModelRequest {
                    instructions: None,
                    items: &items,
                    tools: &tools,
                    options: &options,
                    cancel: &parent,

                    session_id: None,
                },
                &mut sink,
            )
            .expect("returns after parent cancel");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "parent cancel must short-circuit the 30s deadline, took {elapsed:?}"
        );
        assert_eq!(response.finish_reason, FinishReason::Cancelled);
    }

    // ─── DV-7：流空闲上限（dsh-llm-params.md §2 确诊缺口转正）─────────

    /// 参数钉值：DSH `DEFAULT_STREAM_IDLE_TIMEOUT_MS = 300_000`（官方
    /// 口径，量级容纳长思考首字延迟）。CLAT 同源同值。
    #[test]
    fn stream_idle_timeout_pins_the_dsh_reference_value() {
        assert_eq!(STREAM_IDLE_TIMEOUT, Duration::from_secs(300));
    }

    /// DV-7（判别腿）：对端发完响应头后挂死——轮询超时在空闲窗口内
    /// 照常透传（适配器循环继续），窗口耗尽后读侧必须浮出**空闲
    /// 超时错误**，且该错误不匹配 `is_stream_poll_timeout`（否则会被
    /// 适配器的 continue 臂吞掉、永远到不了 ModelError）。挂死 run
    /// 从此以 Transport 错误经重试层有界终止，而非无限挂起。
    #[test]
    fn poll_timeouts_propagate_while_fresh_and_surface_the_idle_error_when_hung() {
        /// 先交付一段真实数据（推进空闲钟），随后永远返回 WouldBlock
        ///（ureq 250ms body 轮询超时的 io 形态）。
        struct HangingBody {
            delivered: bool,
        }
        impl Read for HangingBody {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if !self.delivered {
                    self.delivered = true;
                    buffer[..1].copy_from_slice(b"x");
                    return Ok(1);
                }
                Err(io::Error::new(io::ErrorKind::WouldBlock, "poll timeout"))
            }
        }

        let cancel = CancelToken::new();
        let mut reader = CancelAwareReader::with_idle_timeout(
            HangingBody { delivered: false },
            &cancel,
            Duration::from_millis(40),
        );

        // 首读是真实数据：空闲钟推进。
        let mut scratch = [0u8; 8];
        assert_eq!(reader.read(&mut scratch).expect("first byte"), 1);

        // 空闲窗口内：轮询超时原样透传（适配器 continue 臂的输入）。
        let early = reader
            .read(&mut scratch)
            .expect_err("poll timeouts propagate while fresh");
        assert!(is_stream_poll_timeout(&early), "fresh poll timeout shape");

        // 窗口耗尽：浮出空闲超时——不匹配轮询超时（落入适配器错误臂）。
        std::thread::sleep(Duration::from_millis(60));
        let idle = reader
            .read(&mut scratch)
            .expect_err("idle deadline must surface");
        assert!(
            !is_stream_poll_timeout(&idle),
            "the idle error must escape the adapters' continue arm: {idle}"
        );
        assert!(
            idle.to_string().contains("idle"),
            "error stays actionable: {idle}"
        );
    }

    /// DV-7（腿 2）：数据推进重置空闲钟——慢流只要仍有字节到达就不
    /// 断流。间隔 30ms 的滴流（< 80ms 窗口）持续 200ms 后仍正常读取。
    #[test]
    fn trickling_data_resets_the_idle_clock() {
        struct TrickleBody {
            reads: usize,
        }
        impl Read for TrickleBody {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.reads += 1;
                if self.reads.is_multiple_of(2) {
                    buffer[..1].copy_from_slice(b"y");
                    Ok(1)
                } else {
                    Err(io::Error::new(io::ErrorKind::WouldBlock, "poll timeout"))
                }
            }
        }

        let cancel = CancelToken::new();
        let mut reader = CancelAwareReader::with_idle_timeout(
            TrickleBody { reads: 0 },
            &cancel,
            Duration::from_millis(80),
        );
        let mut scratch = [0u8; 8];
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(200) {
            match reader.read(&mut scratch) {
                Ok(n) => assert_eq!(n, 1, "trickled bytes still arrive"),
                Err(error) => {
                    assert!(
                        is_stream_poll_timeout(&error),
                        "trickle must never surface the idle error: {error}"
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    // ─── CANCEL-1（AG-DOGFOOD-2）：取消传播进 provider 的阻塞阶段 ──────

    use crate::model::{Model, ModelEvent, ModelEventSink, ModelRequest};
    use std::net::TcpStream;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;

    /// 受控慢端点：读完请求头后按住响应头 `header_delay`（模拟思考型
    /// 端点首字节前挂起），随后以 `chunk_gap` 为间隔持续写 SSE 行，直
    /// 到写失败（对端关闭）或测试置位 `stop`。时间线标签：
    /// `request`（请求头读毕）/`headers`（响应头写出）/`close`（对端
    /// 拆链被观察到）。
    struct SlowEndpoint {
        port: u16,
        timeline: Arc<Mutex<Vec<(&'static str, Instant)>>>,
        stop: Arc<AtomicBool>,
    }

    impl SlowEndpoint {
        fn spawn(header_delay: Duration, chunk_gap: Duration, chunks: Vec<String>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind cancel test endpoint");
            let port = listener.local_addr().expect("endpoint address").port();
            let timeline = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let server_timeline = Arc::clone(&timeline);
            let server_stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("clat-cancel-endpoint".into())
                .spawn(move || {
                    let Ok((mut stream, _)) = listener.accept() else {
                        return;
                    };
                    if !read_request_head(&mut stream) {
                        return;
                    }
                    server_timeline
                        .lock()
                        .unwrap()
                        .push(("request", Instant::now()));
                    std::thread::sleep(header_delay);
                    let head = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/event-stream\r\n",
                        "Cache-Control: no-cache\r\n\r\n"
                    );
                    if stream.write_all(head.as_bytes()).is_err() {
                        server_timeline
                            .lock()
                            .unwrap()
                            .push(("close", Instant::now()));
                        return;
                    }
                    server_timeline
                        .lock()
                        .unwrap()
                        .push(("headers", Instant::now()));
                    let mut index = 0usize;
                    while !server_stop.load(Ordering::Relaxed) {
                        let line = chunks
                            .get(index % chunks.len().max(1))
                            .cloned()
                            .unwrap_or_default();
                        if stream
                            .write_all(line.as_bytes())
                            .and_then(|_| stream.flush())
                            .is_err()
                        {
                            server_timeline
                                .lock()
                                .unwrap()
                                .push(("close", Instant::now()));
                            return;
                        }
                        index += 1;
                        std::thread::sleep(chunk_gap);
                    }
                })
                .expect("spawn cancel test endpoint");
            Self {
                port,
                timeline,
                stop,
            }
        }

        /// CF2（返工单 2026-10-13）：429 + 声明 80 字节 JSON 正文，每
        /// `chunk_gap` 滴漏 1 字节——错误正文读取期间的取消必须及时终
        /// 止，不能等正文读完（pre-fix 约 80×gap）。
        fn spawn_slow_error(chunk_gap: Duration) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind cancel test endpoint");
            let port = listener.local_addr().expect("endpoint address").port();
            let timeline = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let server_timeline = Arc::clone(&timeline);
            let server_stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("clat-cancel-endpoint".into())
                .spawn(move || {
                    let Ok((mut stream, _)) = listener.accept() else {
                        return;
                    };
                    if !read_request_head(&mut stream) {
                        return;
                    }
                    server_timeline
                        .lock()
                        .unwrap()
                        .push(("request", Instant::now()));
                    let head = concat!(
                        "HTTP/1.1 429 Too Many Requests\r\n",
                        "Content-Type: application/json\r\n",
                        "Content-Length: 80\r\n\r\n"
                    );
                    if stream.write_all(head.as_bytes()).is_err() {
                        server_timeline
                            .lock()
                            .unwrap()
                            .push(("close", Instant::now()));
                        return;
                    }
                    server_timeline
                        .lock()
                        .unwrap()
                        .push(("headers", Instant::now()));
                    let body = b"{\"error\":{\"message\":\"slow drip body for cancel tests\"}}";
                    let mut index = 0usize;
                    while !server_stop.load(Ordering::Relaxed) && index < body.len() {
                        if stream
                            .write_all(&body[index..index + 1])
                            .and_then(|_| stream.flush())
                            .is_err()
                        {
                            server_timeline
                                .lock()
                                .unwrap()
                                .push(("close", Instant::now()));
                            return;
                        }
                        index += 1;
                        std::thread::sleep(chunk_gap);
                    }
                    // 滴漏完毕后按住连接（取消观察窗内不主动结束）。
                    while !server_stop.load(Ordering::Relaxed) {
                        std::thread::sleep(chunk_gap);
                    }
                })
                .expect("spawn cancel test endpoint");
            Self {
                port,
                timeline,
                stop,
            }
        }

        /// 有界轮询共享时间线（无未注册的无限阻塞等待）。
        fn wait_for(&self, label: &'static str) -> Option<Instant> {
            for _ in 0..300 {
                let found = self
                    .timeline
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(entry, _)| *entry == label)
                    .map(|(_, moment)| *moment);
                if found.is_some() {
                    return found;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        }

        fn saw(&self, label: &'static str) -> Option<Instant> {
            self.timeline
                .lock()
                .unwrap()
                .iter()
                .find(|(entry, _)| *entry == label)
                .map(|(_, moment)| *moment)
        }
    }

    fn read_request_head(stream: &mut TcpStream) -> bool {
        let mut seen = Vec::new();
        let mut byte = [0u8; 1];
        while !seen.ends_with(b"\r\n\r\n") {
            match stream.read(&mut byte) {
                Ok(0) | Err(_) => return false,
                Ok(_) => seen.push(byte[0]),
            }
            if seen.len() > 64 * 1024 {
                return false;
            }
        }
        true
    }

    struct NoopSink;
    impl ModelEventSink for NoopSink {
        fn emit(&mut self, _event: ModelEvent) {}
    }

    fn compatible_model(port: u16) -> OpenAiCompatibleModel {
        let config = crate::ModelConfig {
            protocol: ModelProtocol::OpenAiCompatible,
            model: "cancel-test-model".into(),
            endpoint: format!("http://127.0.0.1:{port}"),
            request_path: "/chat/completions".into(),
            ..crate::ModelConfig::default()
        };
        OpenAiCompatibleModel::from_runtime_fields(vec!["test-key".into()], &config)
            .expect("compatible test model")
    }

    fn compatible_delta(text: &str) -> String {
        format!(
            "data: {{\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{{\
             \"index\":0,\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":null}}]}}\n\n"
        )
    }

    /// CANCEL-1 判别面（S3）：端点按住响应头期间取消，provider 的
    /// `stream` 必须在短、有界的时间内以 `FinishReason::Cancelled` 返
    /// 回，而不是等端点自己写出响应头（pre-fix：send 阻塞在响应头等
    /// 待，取消不被观察，5s 后才返回 → 红）。
    #[test]
    fn cancel_propagates_into_provider_header_wait() {
        let endpoint = SlowEndpoint::spawn(
            Duration::from_secs(5),
            Duration::from_millis(50),
            vec![compatible_delta("x")],
        );
        let token = CancelToken::new();
        let driver_token = token.clone();
        let port = endpoint.port;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut model = compatible_model(port);
            let items = vec![ModelItem::user_text("hello")];
            let options = ModelOptions::default();
            let request = ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &driver_token,

                session_id: None,
            };
            let mut sink = NoopSink;
            let _ = tx.send(model.stream(request, &mut sink));
        });
        assert!(
            endpoint.wait_for("request").is_some(),
            "endpoint must observe the request before cancel"
        );
        token.cancel();
        let cancelled_at = Instant::now();
        let result = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("stream thread returns");
        let after_cancel = cancelled_at.elapsed();
        let response = result.expect("cancelled header wait is a Cancelled response");
        assert_eq!(response.finish_reason, FinishReason::Cancelled);
        assert!(
            after_cancel < Duration::from_millis(1500),
            "cancel must interrupt the header wait promptly: {after_cancel:?}"
        );
        endpoint.stop.store(true, Ordering::Relaxed);
    }

    /// CANCEL-1 判别面（S3，OpenAI Responses 协议同型）：同一阻塞窗口
    /// 的取消传播。
    #[test]
    fn cancel_propagates_into_openai_responses_header_wait() {
        let endpoint = SlowEndpoint::spawn(
            Duration::from_secs(5),
            Duration::from_millis(50),
            vec![String::from(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}\n\n",
            )],
        );
        let token = CancelToken::new();
        let driver_token = token.clone();
        let port = endpoint.port;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut model = OpenAiModel::new("test-key", "cancel-test-model")
                .expect("openai test model")
                .with_base_url(format!("http://127.0.0.1:{port}"));
            let items = vec![ModelItem::user_text("hello")];
            let options = ModelOptions::default();
            let request = ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &driver_token,

                session_id: None,
            };
            let mut sink = NoopSink;
            let _ = tx.send(model.stream(request, &mut sink));
        });
        assert!(
            endpoint.wait_for("request").is_some(),
            "endpoint must observe the request before cancel"
        );
        token.cancel();
        let cancelled_at = Instant::now();
        let result = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("stream thread returns");
        let after_cancel = cancelled_at.elapsed();
        let response = result.expect("cancelled header wait is a Cancelled response");
        assert_eq!(response.finish_reason, FinishReason::Cancelled);
        assert!(
            after_cancel < Duration::from_millis(1500),
            "cancel must interrupt the header wait promptly: {after_cancel:?}"
        );
        endpoint.stop.store(true, Ordering::Relaxed);
    }

    /// CANCEL-1 判别面（C3）：已取消的 run 不得再发出新的模型请求。
    /// pre-fix：先取消后 stream 仍会先 POST（send 不预检取消）→ 红。
    #[test]
    fn pre_cancelled_provider_request_never_reaches_the_endpoint() {
        let endpoint = SlowEndpoint::spawn(
            Duration::ZERO,
            Duration::from_millis(50),
            vec![compatible_delta("x")],
        );
        let token = CancelToken::new();
        token.cancel();
        let mut model = compatible_model(endpoint.port);
        let items = vec![ModelItem::user_text("hello")];
        let options = ModelOptions::default();
        let request = ModelRequest {
            instructions: None,
            items: &items,
            tools: &[],
            options: &options,
            cancel: &token,

            session_id: None,
        };
        let mut sink = NoopSink;
        let started = Instant::now();
        let result = model.stream(request, &mut sink);
        let elapsed = started.elapsed();
        let response = result.expect("pre-cancelled stream is a Cancelled response");
        assert_eq!(response.finish_reason, FinishReason::Cancelled);
        assert!(
            elapsed < Duration::from_millis(500),
            "pre-cancelled request must fail fast: {elapsed:?}"
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            endpoint.saw("request").is_none(),
            "a cancelled run must not schedule a new model request"
        );
        endpoint.stop.store(true, Ordering::Relaxed);
    }

    /// CANCEL-1 回归腿（S1）：持续输出中的取消已有界（250ms body 轮询
    /// 可见取消）；此测试钉住该行为，并要求拆链传播回端点（对端观察
    /// 到 close），证明不是"等流自然结束"。
    #[test]
    fn cancel_during_active_stream_is_prompt_and_teardown_reaches_endpoint() {
        let endpoint = SlowEndpoint::spawn(
            Duration::from_millis(100),
            Duration::from_millis(50),
            vec![compatible_delta("x")],
        );
        let token = CancelToken::new();
        let driver_token = token.clone();
        let port = endpoint.port;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut model = compatible_model(port);
            let items = vec![ModelItem::user_text("hello")];
            let options = ModelOptions::default();
            let request = ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &driver_token,

                session_id: None,
            };
            let mut sink = NoopSink;
            let _ = tx.send(model.stream(request, &mut sink));
        });
        assert!(
            endpoint.wait_for("headers").is_some(),
            "stream must be active before cancel"
        );
        std::thread::sleep(Duration::from_millis(250));
        token.cancel();
        let cancelled_at = Instant::now();
        let result = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("stream thread returns");
        let after_cancel = cancelled_at.elapsed();
        let response = result.expect("cancelled stream is a Cancelled response");
        assert_eq!(response.finish_reason, FinishReason::Cancelled);
        assert!(
            after_cancel < Duration::from_millis(1500),
            "active-stream cancel must stay prompt: {after_cancel:?}"
        );
        let closed_at = endpoint
            .wait_for("close")
            .expect("endpoint observes teardown");
        assert!(
            closed_at.duration_since(cancelled_at) < Duration::from_secs(2),
            "socket teardown must reach the endpoint after cancel"
        );
        endpoint.stop.store(true, Ordering::Relaxed);
    }

    /// CF5（复审 2026-10-14）判别面：分段读取下的硬字节帽。Reader 以
    /// 1024 字节分段持续供数（复现参数：帽 65536）——pre-fix 先整段追
    /// 加再检查 cap，保留正文可超帽一个分段（乙方实测 66560 > 65536）
    /// → 红。保护必须落在**生产读取路径**（本函数），不再以 cfg(test)
    /// 旧函数的字节帽测试代替。
    #[test]
    fn cancellable_error_body_respects_the_hard_cap_across_partial_reads() {
        struct ChunkyBody {
            total: usize,
            delivered: usize,
        }
        impl Read for ChunkyBody {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.delivered >= self.total {
                    return Ok(0);
                }
                // 乙方复现向量：首段 1024 字节，其后按调用方缓冲大小
                // （8192）返回——非对齐分段跨过帽界，pre-fix 保留正文
                // 66560 > 65536。
                let base = if self.delivered == 0 { 1024 } else { buf.len() };
                let want = base.min(self.total - self.delivered);
                for slot in buf[..want].iter_mut() {
                    *slot = b'x';
                }
                self.delivered += want;
                Ok(want)
            }
        }
        let cancel = CancelToken::new();
        let body = ChunkyBody {
            total: 200_000,
            delivered: 0,
        };
        let result = read_error_body_capped_cancellable(body, &cancel, 65_536);
        let CancellingBodyRead::Body(text) = result else {
            panic!("an uncancelled read is a Body")
        };
        let marker = "…[truncated]";
        assert!(
            text.ends_with(marker),
            "truncation marker present: {text:?}"
        );
        let retained = &text[..text.len() - marker.len()];
        assert!(
            retained.len() <= 65_536,
            "hard body cap violated: {} > 65536",
            retained.len()
        );
        assert_eq!(
            retained.len(),
            65_536,
            "the cap is fully used, not under-read"
        );
    }

    /// CF6（复审 2026-10-14）判别面：未取消时读取失败的已读前缀保
    /// 留。旧 [`read_error_body_capped`] 经 `read_to_end` 忽略错误但保
    /// 留已读字节；pre-fix 新函数错误臂返回空串，丢失 "bad request"
    /// 前缀 → 红。
    #[test]
    fn cancellable_error_body_keeps_partial_diagnostics_on_read_failure() {
        struct FailingAfterPrefix {
            delivered: bool,
        }
        impl Read for FailingAfterPrefix {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.delivered {
                    return Err(io::Error::new(io::ErrorKind::ConnectionReset, "reset"));
                }
                self.delivered = true;
                buf[..11].copy_from_slice(b"bad request");
                Ok(11)
            }
        }
        let cancel = CancelToken::new();
        let result = read_error_body_capped_cancellable(
            FailingAfterPrefix { delivered: false },
            &cancel,
            1024,
        );
        let CancellingBodyRead::Body(text) = result else {
            panic!("an uncancelled read is a Body")
        };
        assert_eq!(
            text, "bad request",
            "the already-read prefix must survive a read failure"
        );
    }

    /// CF2（返工单 2026-10-13）判别面（C2，compatible 适配器）：429 错
    /// 误正文以 100ms/字节滴漏（声明 80 字节）期间取消，`stream` 必须
    /// 短、有界地以 Cancelled 终止，而不是等正文读完（pre-fix：读取
    /// 无取消感知，~8s 后才返回且形状是 429 错误 → 红）。终态必须是
    /// 取消，不是吞错误或假造。
    #[test]
    fn cancel_interrupts_slow_error_body_read_compatible() {
        let endpoint = SlowEndpoint::spawn_slow_error(Duration::from_millis(100));
        let token = CancelToken::new();
        let driver_token = token.clone();
        let port = endpoint.port;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut model = compatible_model(port);
            let items = vec![ModelItem::user_text("hello")];
            let options = ModelOptions::default();
            let request = ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &driver_token,

                session_id: None,
            };
            let mut sink = NoopSink;
            let _ = tx.send(model.stream(request, &mut sink));
        });
        assert!(
            endpoint.wait_for("headers").is_some(),
            "the drip must be underway before cancel"
        );
        std::thread::sleep(Duration::from_millis(300));
        token.cancel();
        let cancelled_at = Instant::now();
        let result = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("stream thread returns");
        let after_cancel = cancelled_at.elapsed();
        let response = result.expect("cancelled error-body read is a Cancelled response");
        assert_eq!(
            response.finish_reason,
            FinishReason::Cancelled,
            "cancel during a slow error body must end cancelled, not as a surfaced 429"
        );
        assert!(
            after_cancel < Duration::from_millis(1500),
            "cancel must interrupt the slow error body read promptly: {after_cancel:?}"
        );
        endpoint.stop.store(true, Ordering::Relaxed);
    }

    /// CF2 判别面（C2，OpenAI Responses 适配器同型路径，独立实测——
    /// 返工单要求不把源码核对写成实测）。
    #[test]
    fn cancel_interrupts_slow_error_body_read_openai_responses() {
        let endpoint = SlowEndpoint::spawn_slow_error(Duration::from_millis(100));
        let token = CancelToken::new();
        let driver_token = token.clone();
        let port = endpoint.port;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut model = OpenAiModel::new("test-key", "cancel-test-model")
                .expect("openai test model")
                .with_base_url(format!("http://127.0.0.1:{port}"));
            let items = vec![ModelItem::user_text("hello")];
            let options = ModelOptions::default();
            let request = ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &driver_token,

                session_id: None,
            };
            let mut sink = NoopSink;
            let _ = tx.send(model.stream(request, &mut sink));
        });
        assert!(
            endpoint.wait_for("headers").is_some(),
            "the drip must be underway before cancel"
        );
        std::thread::sleep(Duration::from_millis(300));
        token.cancel();
        let cancelled_at = Instant::now();
        let result = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("stream thread returns");
        let after_cancel = cancelled_at.elapsed();
        let response = result.expect("cancelled error-body read is a Cancelled response");
        assert_eq!(
            response.finish_reason,
            FinishReason::Cancelled,
            "cancel during a slow error body must end cancelled, not as a surfaced 429"
        );
        assert!(
            after_cancel < Duration::from_millis(1500),
            "cancel must interrupt the slow error body read promptly: {after_cancel:?}"
        );
        endpoint.stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn failover_retry_policy_skips_long_retry_after_and_limits_attempts() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let slept = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let sleep_calls = slept.clone();
        let mut model = RetryModel::new(
            "openai",
            "primary",
            Box::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(ErrorOnceModel {
                    error: ModelError::with_kind(ModelErrorKind::RateLimited, "429")
                        .with_retry_hint(crate::model::RetryHint {
                            retry_after: Duration::from_secs(20),
                        }),
                }))
            }),
            RetryPolicy::for_failover(),
            Box::new(move |_| {
                sleep_calls.fetch_add(1, Ordering::SeqCst);
            }),
            Box::new(Instant::now),
        );
        let mut sink = NoopSink;
        let scope = RequestScope::new(CancelToken::new());
        let err = model.stream(scope.request(), &mut sink).unwrap_err();
        assert_eq!(err.kind(), ModelErrorKind::RateLimited);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(slept.load(Ordering::SeqCst), 0);

        let attempts = Arc::new(AtomicUsize::new(0));
        let slept = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let sleep_calls = slept.clone();
        let mut model = RetryModel::new(
            "openai",
            "primary",
            Box::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(ErrorOnceModel {
                    error: ModelError::with_kind(ModelErrorKind::RateLimited, "429")
                        .with_retry_hint(crate::model::RetryHint {
                            retry_after: Duration::from_secs(2),
                        }),
                }))
            }),
            RetryPolicy::for_failover(),
            Box::new(move |_| {
                sleep_calls.fetch_add(1, Ordering::SeqCst);
            }),
            Box::new(Instant::now),
        );
        let mut sink = NoopSink;
        let err = model.stream(scope.request(), &mut sink).unwrap_err();
        assert_eq!(err.kind(), ModelErrorKind::RateLimited);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert!(slept.load(Ordering::SeqCst) > 0);
    }

    struct ErrorOnceModel {
        error: ModelError,
    }
    impl Model for ErrorOnceModel {
        fn provider(&self) -> &str {
            "openai"
        }
        fn model_id(&self) -> &str {
            "primary"
        }
        fn stream(
            &mut self,
            _: ModelRequest<'_>,
            _: &mut dyn ModelEventSink,
        ) -> Result<ModelResponse, ModelError> {
            Err(self.error.clone())
        }
    }

    #[test]
    fn quota_error_kind_recognizes_insufficient_balance_and_request_id_headers() {
        assert_eq!(
            quota_error_kind(
                r#"{"error":{"code":"insufficient_balance"}}"#,
                ModelErrorKind::Client
            ),
            ModelErrorKind::QuotaExhausted
        );
        let mut headers = ureq::http::HeaderMap::new();
        headers.insert("x-deepseek-request-id", "  ds-req-9  ".parse().unwrap());
        assert_eq!(
            request_id_from_headers(&headers).as_deref(),
            Some("ds-req-9")
        );
        headers.insert("x-request-id", "x-req-2".parse().unwrap());
        assert_eq!(
            request_id_from_headers(&headers).as_deref(),
            Some("x-req-2")
        );
        headers.insert("request-id", "req-1".parse().unwrap());
        assert_eq!(request_id_from_headers(&headers).as_deref(), Some("req-1"));
    }

    #[test]
    fn decode_tool_arguments_object_requires_json_object_except_ask_user() {
        assert!(decode_tool_arguments_object("shell", r#"{"cmd":"ls"}"#).is_ok());
        assert!(decode_tool_arguments_object("shell", r#"[1, 2, 3]"#).is_err());
        assert!(decode_tool_arguments_object("shell", r#""plain""#).is_err());
        assert!(decode_tool_arguments_object("shell", r#"{"broken":"#).is_err());
        assert_eq!(
            decode_tool_arguments_object("ask_user", "not-json").unwrap(),
            serde_json::json!({})
        );
    }

    #[test]
    fn backoff_jitter_stays_within_bounds_and_does_not_alter_retry_after() {
        let base = Duration::from_secs(10);
        for attempt in 1..=32 {
            let jittered = apply_backoff_jitter(base, 0.1, attempt);
            assert!(
                jittered >= Duration::from_secs(9) && jittered <= Duration::from_secs(11),
                "jittered delay {jittered:?} out of ±10% range"
            );
        }
        assert_eq!(apply_backoff_jitter(base, 0.0, 1), base);
    }

    #[test]
    fn retry_recovers_empty_response_and_invalid_tool_args_after_non_visible_events() {
        struct NonVisibleThenError {
            attempts: Arc<AtomicUsize>,
            error_kind: ModelErrorKind,
        }
        impl Model for NonVisibleThenError {
            fn provider(&self) -> &str {
                "test"
            }
            fn model_id(&self) -> &str {
                "test-1"
            }
            fn stream(
                &mut self,
                _: ModelRequest<'_>,
                events: &mut dyn ModelEventSink,
            ) -> Result<ModelResponse, ModelError> {
                let n = self.attempts.fetch_add(1, Ordering::SeqCst);
                events.emit(ModelEvent::ResponseStarted { response_id: None });
                if n == 0 {
                    events.emit(ModelEvent::ToolCallStarted {
                        call_id: "c1".into(),
                        name: Some("shell".into()),
                    });
                    events.emit(ModelEvent::ToolArgumentsDelta {
                        call_id: "c1".into(),
                        delta: "{broken".into(),
                    });
                    events.emit(ModelEvent::Usage(crate::model::Usage::default()));
                    return Err(ModelError::with_kind(self.error_kind, "transient anomaly"));
                }
                events.emit(ModelEvent::ResponseCompleted {
                    finish_reason: FinishReason::Completed,
                });
                Ok(ModelResponse {
                    text: "recovered".into(),
                    tool_calls: Vec::new(),
                    finish_reason: FinishReason::Completed,
                    usage: None,
                    provider_response_id: None,
                    provider_state: Vec::new(),
                    reasoning: None,
                })
            }
        }

        for kind in [
            ModelErrorKind::EmptyResponse,
            ModelErrorKind::InvalidToolArguments,
            ModelErrorKind::Timeout,
        ] {
            let attempts = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&attempts);
            let time = FakeTime::new();
            let mut model = RetryModel::new(
                "test",
                "test-1",
                Box::new(move || {
                    Ok(Box::new(NonVisibleThenError {
                        attempts: Arc::clone(&counter),
                        error_kind: kind,
                    }))
                }),
                RetryPolicy {
                    backoff: vec![Duration::from_millis(1)],
                    ..RetryPolicy::default()
                },
                time.sleeper(),
                time.clock(),
            );
            let scope = RequestScope::new(CancelToken::new());
            let response = model
                .stream(scope.request(), &mut Vec::new())
                .expect("should retry and succeed");
            assert_eq!(response.text, "recovered");
            assert_eq!(attempts.load(Ordering::SeqCst), 2);
        }
    }

    #[test]
    fn retry_policy_retryable_kinds_override_and_exhausted_request_id() {
        let error = ModelError::server("upstream 502").with_provider_request_id("req-xyz-42");
        let annotated = RetryModel::exhausted(error, 4, "");
        assert_eq!(annotated.provider_request_id(), Some("req-xyz-42"));

        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let time = FakeTime::new();
        let mut model = RetryModel::new(
            "test",
            "test-1",
            Box::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(ErrorOnceModel {
                    error: ModelError::empty_response("empty"),
                }))
            }),
            RetryPolicy {
                retryable_kinds: Some(vec![ModelErrorKind::RateLimited]),
                ..RetryPolicy::default()
            },
            time.sleeper(),
            time.clock(),
        );
        let scope = RequestScope::new(CancelToken::new());
        let err = model.stream(scope.request(), &mut Vec::new()).unwrap_err();
        assert_eq!(err.kind(), ModelErrorKind::EmptyResponse);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn retry_policy_for_config_applies_route_overrides_without_changing_generic_default() {
        let generic = crate::ModelConfig::default();
        assert_eq!(RetryPolicy::for_config(&generic, false).max_attempts, 4);
        assert_eq!(RetryPolicy::for_config(&generic, true).max_attempts, 2);

        let messages = crate::ModelConfig {
            protocol: crate::ModelProtocol::DeepSeekMessages,
            ..Default::default()
        };
        assert_eq!(RetryPolicy::for_config(&messages, false).max_attempts, 6);
        assert_eq!(RetryPolicy::for_config(&messages, true).max_attempts, 2);

        let custom = crate::ModelConfig {
            retry_max_attempts: Some(7),
            ..Default::default()
        };
        assert_eq!(RetryPolicy::for_config(&custom, false).max_attempts, 7);
    }

    #[test]
    fn decode_tool_arguments_object_includes_bounded_raw_snippet() {
        let err = decode_tool_arguments_object("read_file", "[1, 2, 3]").unwrap_err();
        assert!(
            err.contains("read_file") && err.contains("[1, 2, 3]"),
            "{err}"
        );
        let huge = format!("{{{}", "a".repeat(1024));
        let truncated = decode_tool_arguments_object("read_file", &huge).unwrap_err();
        assert!(truncated.contains("...(truncated)"), "{truncated}");
        assert!(truncated.len() < 800, "error preview must stay bounded");
    }
}
