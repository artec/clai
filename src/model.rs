//! Model abstraction: provider-neutral configuration, streaming events,
//! usage accounting, and cancellation. Vendors are adapters behind these
//! types (see `providers/`).

mod cancel;
mod configuration;
mod context;
pub(crate) use context::image_projection_is_over_budget;
mod context_budget;
mod deepseek_vision;
mod request_meter;
pub(crate) use request_meter::{RequestCalibration, measure_request};
mod credentials;
mod errors;
pub use errors::*;
mod spend;
mod thinking;
pub use cancel::CancelToken;
pub use configuration::*;
pub(crate) use context::*;
pub use context::{ImageProjectionBudget, estimate_request_tokens};
pub(crate) use context_budget::*;
pub use credentials::*;
pub use spend::*;
pub use thinking::*;

use crate::tool::{ToolCall, ToolDefinition, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 模型可见的图片轻量元信息句柄（INV-MMU3）：仅承载不可变展示与尺寸信息，
/// 严禁包含宿主机绝对路径或密钥，供三协议统一输出确定性句柄文本。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImageHandleMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_width: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_height: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_width: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_height: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop_summary: Option<String>,
}

impl ImageHandleMeta {
    pub fn from_descriptor(descriptor: &crate::message::AttachmentDescriptor) -> Self {
        Self {
            attachment_id: (!descriptor.attachment_id.is_empty())
                .then(|| descriptor.attachment_id.clone()),
            display_name: descriptor.display_name.clone(),
            stored_width: (descriptor.width > 0).then_some(descriptor.width),
            stored_height: (descriptor.height > 0).then_some(descriptor.height),
            original_width: descriptor.original_width.filter(|&w| w > 0),
            original_height: descriptor.original_height.filter(|&h| h > 0),
            crop_summary: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.attachment_id.is_none()
            && self.display_name.is_none()
            && self.stored_width.is_none()
            && self.stored_height.is_none()
            && self.original_width.is_none()
            && self.original_height.is_none()
            && self.crop_summary.is_none()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ContentPart {
    Text(String),
    /// Provider-facing local image. Before the session fence this may be a
    /// durable relative `blobs/<attachmentId>` ref; afterward it is an
    /// absolute path inside the active session store. Live `view_image`
    /// results use the same transient shape. The journal and event protocol
    /// never serialize this path: they carry descriptor-only ContentBlocks.
    /// Provider projection reads it no-follow and emits a bounded data URL.
    Image {
        path: String,
        media_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        meta: Option<ImageHandleMeta>,
    },
}

impl ContentPart {
    pub fn image(path: impl Into<String>, media_type: impl Into<String>) -> Self {
        Self::Image {
            path: path.into(),
            media_type: media_type.into(),
            meta: None,
        }
    }

    pub fn image_with_meta(
        path: impl Into<String>,
        media_type: impl Into<String>,
        meta: ImageHandleMeta,
    ) -> Self {
        Self::Image {
            path: path.into(),
            media_type: media_type.into(),
            meta: (!meta.is_empty()).then_some(meta),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderState {
    pub provider: String,
    pub data: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ModelItem {
    User {
        content: Vec<ContentPart>,
    },
    Assistant {
        content: Vec<ContentPart>,
        /// Chain-of-thought reasoning produced alongside this turn
        /// (DeepSeek `reasoning_content` and friends). Providers that
        /// require it for multi-turn tool replay read it back from here.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
    },
    ToolCall(ToolCall),
    ToolResult(ToolResult),
    ProviderState(ProviderState),
}

impl ModelItem {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self::User {
            content: vec![ContentPart::Text(text.into())],
        }
    }

    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self::Assistant {
            content: vec![ContentPart::Text(text.into())],
            reasoning: None,
        }
    }

    pub fn assistant_with_reasoning(text: impl Into<String>, reasoning: Option<String>) -> Self {
        Self::Assistant {
            content: vec![ContentPart::Text(text.into())],
            reasoning,
        }
    }
}

/// 锚定在历史切片位置的追加式运行时上下文更新（PR-09）。
/// `after_items` 记录首次产生该更新时的历史消息数量，序列化时固定插入该位置，
/// 后续轮次继续追加历史消息时绝不漂移，保障 KV Cache 前缀逐字节稳定（INV-DSF4）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnchoredRuntimeUpdate {
    pub after_items: usize,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelOptions {
    pub output_limit: Option<u32>,
    pub temperature: Option<f64>,
    pub parallel_tool_calls: Option<bool>,
    pub provider_options: Value,
    /// Agent-request image projection. Internal text-only requests (title,
    /// compaction, MCP sampling) leave this disabled.
    pub image_projection: Option<ImageProjectionBudget>,
    /// 稳定运行时前缀上下文（AGENTS.md、插件上下文、权限与模型元数据），由 provider
    /// 放在 system 之后、首条历史消息之前，保证多步/多轮复用前缀缓存（INV-CACHE2）。
    pub request_prefix: Option<String>,
    /// 追加式运行时上下文更新（PR-09）：仅在 `SystemPromptUpdateMode::InHistory` 路由且
    /// 稳定前缀发生变化时产生，按 `after_items` 锚定插入历史，不改写已缓存前缀。
    pub runtime_updates: Vec<AnchoredRuntimeUpdate>,
    /// 易变尾部上下文（当前 Todo、记忆片段、临时 scratch 路径与 Goal 提示），追加在末尾。
    pub request_tail: Option<String>,
}

/// FP-02：单次模型响应的累计字节预算（text/reasoning/tool 参数等
/// 的聚合帽）。`output_limit` 是发给守规 provider 的请求参数，不能
/// 当内存安全边界——预算与它**联动**（64 字节/token 的宽松倍率）并
/// 夹在 [1MiB, 64MiB]：floor 容纳元数据与短回复，ceiling 是主机侧
/// 绝对硬顶；`None`（不限）取硬顶。合法长回复不会被误杀，恶意/异常
/// 端点的无限 delta 洪水有界失败。
pub fn aggregate_response_budget(output_limit: Option<u32>) -> usize {
    const FLOOR_BYTES: usize = 1024 * 1024;
    const CEILING_BYTES: usize = 64 * 1024 * 1024;
    const BYTES_PER_TOKEN: usize = 64;
    match output_limit {
        Some(limit) => (limit as usize * BYTES_PER_TOKEN).clamp(FLOOR_BYTES, CEILING_BYTES),
        None => CEILING_BYTES,
    }
}

impl ModelConfig {
    /// 生效的 per-run 花费护栏（BUDGET-1，2026-10-15 产品裁定）：
    /// `None`（未设置/缺字段/新建 profile/preset 切换）= **无 CLAT
    /// 本地累计硬顶**——用户从未授权过本地私自决定的 10M 默认值，
    /// 不允许任何替代阈值；`Some(0)` 显式关闭 → None；`Some(n>0)`
    /// 用户明确 cap 照常执行（预留→对账→失败尝试归并与请求前检查）。
    /// 无累计硬顶不等于无限上下文/无限真实额度：单请求护栏
    /// （`aggregate_response_budget`）、上下文窗口与 provider 限额独立生效。
    pub fn effective_run_token_budget(&self) -> Option<u64> {
        match self.run_token_budget {
            Some(0) | None => None,
            Some(cap) => Some(cap),
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.model.trim().is_empty() && !self.endpoint.trim().is_empty()
    }

    pub fn needs_preset_credentials(&self, credentials: &ProviderCredentials) -> bool {
        self.preset.is_some() && credentials.value(0).is_none_or(|key| key.trim().is_empty())
    }

    pub fn vendor(&self) -> ModelVendor {
        endpoint_vendor(&self.endpoint)
    }
}

pub trait ModelFactory: Send + Sync {
    fn protocol(&self) -> ModelProtocol;

    fn describe(&self, credentials: &ProviderCredentials) -> ProviderDescriptor;

    fn build(
        &self,
        config: &ModelConfig,
        credentials: &ProviderCredentials,
    ) -> Result<Box<dyn Model>, ModelError>;
}

#[derive(Clone, Copy)]
pub struct ModelRequest<'a> {
    pub instructions: Option<&'a str>,
    pub items: &'a [ModelItem],
    pub tools: &'a [ToolDefinition],
    pub options: &'a ModelOptions,
    /// Cooperative cancellation signal for this request. Providers should
    /// poll it while streaming and stop promptly when it is set.
    pub cancel: &'a CancelToken,
    /// Stable per-conversation identity for providers that attribute
    /// traffic by session (OpenCode Go requires the `x-opencode-session`
    /// header; a missing header is a hard 400). `None` when the caller
    /// has no conversation context (utility titles, plugin probes).
    pub session_id: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinishReason {
    Completed,
    ToolCalls,
    MaxTokens,
    Refusal,
    Cancelled,
    Incomplete,
    Error,
    Unknown(String),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
}

impl Usage {
    pub fn add_assign(&mut self, other: &Usage) {
        // FIX-1/CA-01：usage 全链 saturating——账本/统计只单调不减。
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cached_input_tokens =
            add_optional(self.cached_input_tokens, other.cached_input_tokens);
        self.reasoning_tokens = add_optional(self.reasoning_tokens, other.reasoning_tokens);
    }
}

fn add_optional(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (None, None) => None,
        (left, right) => Some(left.unwrap_or(0).saturating_add(right.unwrap_or(0))),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelEvent {
    ResponseStarted {
        response_id: Option<String>,
    },
    TextDelta {
        delta: String,
    },
    RefusalDelta {
        delta: String,
    },
    ToolCallStarted {
        call_id: String,
        name: Option<String>,
    },
    ToolArgumentsDelta {
        call_id: String,
        delta: String,
    },
    ToolCallCompleted {
        call: ToolCall,
    },
    ReasoningDelta {
        delta: String,
    },
    ReasoningSummaryDelta {
        delta: String,
    },
    Usage(Usage),
    ResponseCompleted {
        finish_reason: FinishReason,
    },
    /// A retryable model attempt failed and a backoff was scheduled. Emitted
    /// before the wait so journals can record `llm/retry` (event catalog
    /// §2.3); only fires when no stream event has been emitted yet.
    RetryScheduled {
        retry: usize,
        max_retries: usize,
        delay_ms: u64,
        failure: RetryFailure,
    },
    /// The backoff after a retryable failure elapsed; the next attempt is
    /// about to start (`llm/retry-started`).
    RetryStarted {
        retry: usize,
    },
    ProviderEvent {
        name: String,
    },
}

/// The failure half of `ModelEvent::RetryScheduled`: what the journal needs
/// to reconstruct the retry decision (message, classification, HTTP status,
/// server-provided `Retry-After`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetryFailure {
    pub message: String,
    pub code: String,
    pub status: Option<u16>,
    pub provider_retry_after_ms: Option<u64>,
}

pub trait ModelEventSink {
    fn emit(&mut self, event: ModelEvent);
}

impl ModelEventSink for Vec<ModelEvent> {
    fn emit(&mut self, event: ModelEvent) {
        self.push(event);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelResponse {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: FinishReason,
    pub usage: Option<Usage>,
    pub provider_response_id: Option<String>,
    pub provider_state: Vec<ProviderState>,
    /// Chain-of-thought reasoning streamed with this response, when the
    /// provider exposes it (e.g. DeepSeek `reasoning_content`).
    pub reasoning: Option<String>,
}

pub trait Model {
    fn provider(&self) -> &str;

    fn model_id(&self) -> &str;

    fn stream(
        &mut self,
        request: ModelRequest<'_>,
        events: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError>;
}

#[cfg(test)]
mod tests;
