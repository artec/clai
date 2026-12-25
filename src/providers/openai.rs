//! OpenAI Responses protocol adapter (SSE streaming; reasoning items
//! preserved through `provider_state`).

use super::{CancelAwareReader, STREAM_BODY_POLL_TIMEOUT, is_stream_poll_timeout};
use crate::model::{
    CancelToken, ContentPart, FinishReason, Model, ModelError, ModelEvent, ModelEventSink,
    ModelItem, ModelRequest, ModelResponse, ProviderState, Usage,
};
use crate::tool::{ToolCall, ToolResult};
use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader};
use std::time::Duration;
use ureq::http::Response;
use ureq::{Agent, Body};

/// 连接超时：防止 TCP 连接阶段无限阻塞。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// 等待响应头超时：防止服务端接受连接后不返回响应头。
const RECV_RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

pub struct OpenAiModel {
    agent: Agent,
    /// NETISO-1（R1-F1）：该 agent 是否已按武装态加固（重定向/代理）。
    /// 构造时抽样 + send 时点复核：武装晚于构造的实例在下一次 send
    /// 真正出站前重建为受约束 agent。
    transport_constrained: bool,
    api_key: Option<String>,
    base_url: String,
    model: String,
}

impl OpenAiModel {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Result<Self, ModelError> {
        let agent = Self::build_agent();
        let api_key = api_key.into();

        Ok(Self {
            agent,
            transport_constrained: super::outbound_guard::active(),
            api_key: (!api_key.trim().is_empty()).then_some(api_key),
            base_url: DEFAULT_BASE_URL.into(),
            model: model.into(),
        })
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }

    pub fn from_runtime_fields(
        mut fields: Vec<String>,
        model: impl Into<String>,
        endpoint: impl Into<String>,
    ) -> Result<Self, ModelError> {
        let value = if fields.is_empty() {
            String::new()
        } else {
            fields.remove(0)
        };
        Ok(Self::new(value, model)?.with_base_url(endpoint))
    }

    fn request_body(&self, request: ModelRequest<'_>) -> Result<Value, ModelError> {
        let mut body = Map::new();
        body.insert("model".into(), Value::String(self.model.clone()));
        body.insert("stream".into(), Value::Bool(true));
        // OpenAI 协议模型不经 ModelConfig 构造（api_key 直连），图片
        // 策略取规范化请求口径（png/jpeg × 8 × 4MiB）；MM-3 的 8MiB
        // 仅是 pre-normalization 源图上限，不放宽 provider 出口。
        let mut input =
            map_input_items(request.items, &crate::model::ImageRequestPolicy::default())?;
        super::insert_request_prefix(&mut input, request.options, 0);
        super::append_request_tail(&mut input, request.options);
        body.insert("input".into(), Value::Array(input));

        if let Some(instructions) = request.instructions {
            body.insert(
                "instructions".into(),
                Value::String(instructions.to_owned()),
            );
        }

        if !request.tools.is_empty() {
            let tools = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.input_schema,
                        "strict": tool.strict,
                    })
                })
                .collect();
            body.insert("tools".into(), Value::Array(tools));
        }

        if let Some(max_output_tokens) = request.options.output_limit {
            body.insert("max_output_tokens".into(), json!(max_output_tokens));
        }
        if let Some(temperature) = request.options.temperature {
            body.insert("temperature".into(), json!(temperature));
        }
        if let Some(parallel_tool_calls) = request.options.parallel_tool_calls {
            body.insert("parallel_tool_calls".into(), json!(parallel_tool_calls));
        }

        if let Value::Object(provider_options) = &request.options.provider_options {
            for (key, value) in provider_options {
                if is_reserved_request_key(key) {
                    return Err(ModelError::request(format!(
                        "OpenAI provider option `{key}` conflicts with a CLAT-managed request field"
                    )));
                }
                body.insert(key.clone(), value.clone());
            }
        }

        // 会话级前缀缓存分片路由键：未被用户显式覆盖时自动透传 session_id，减少副本打散导致的 0% 命中。
        if !body.contains_key("prompt_cache_key")
            && let Some(session_id) = request.session_id.filter(|s| !s.trim().is_empty())
        {
            body.insert(
                "prompt_cache_key".into(),
                Value::String(session_id.to_owned()),
            );
        }

        Ok(Value::Object(body))
    }

    /// `Ok(None)`：取消在连接/响应头等待阶段获胜（CANCEL-1）——
    /// 调用方以 Cancelled 响应短路，不进入流读取。
    /// 武装态下构造受约束 agent；未武装为普通生产 agent。
    fn build_agent() -> Agent {
        // NETISO-1：武装时加固 agent（生产未武装零变化）——见 outbound_guard。
        let mut config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RECV_RESPONSE_TIMEOUT))
            .timeout_recv_body(Some(STREAM_BODY_POLL_TIMEOUT));
        if super::outbound_guard::redirects_capped() {
            config = config.max_redirects(0);
        }
        if super::outbound_guard::proxy_cleared() {
            config = config.proxy(None);
        }
        config.build().new_agent()
    }

    /// R1-F1 + R2-F2：send 时点对称同步（进入与退出隔离都重建匹配的
    /// agent；见 openai_compatible 同名方法注释）。
    fn ensure_transport_constrained(&mut self) {
        let constrained = super::outbound_guard::active();
        if constrained != self.transport_constrained {
            self.agent = Self::build_agent();
            self.transport_constrained = constrained;
        }
    }

    fn send(
        &mut self,
        body: &Value,
        cancel: &CancelToken,
    ) -> Result<Option<Response<Body>>, ModelError> {
        self.ensure_transport_constrained();
        let url = format!("{}/responses", self.base_url);
        // NETISO-1：出站前路由准入（未武装直通）。
        super::outbound_guard::authorize(&url).map_err(ModelError::request)?;
        let body = super::serialize_request_body(body, "OpenAI")?;
        let mut request = self
            .agent
            .post(url)
            .header("Accept", "text/event-stream")
            .header("Content-Type", "application/json");
        if let Some(api_key) = &self.api_key {
            request = request.header("Authorization", &format!("Bearer {api_key}"));
        }
        if let Some(remaining) = cancel.remaining() {
            let remaining = remaining.max(Duration::from_millis(1));
            request = request
                .config()
                .timeout_global(Some(remaining))
                .timeout_connect(Some(remaining.min(CONNECT_TIMEOUT)))
                .timeout_recv_response(Some(remaining.min(RECV_RESPONSE_TIMEOUT)))
                .build();
        }
        let response = match super::race_send_with_cancel(move || request.send(body), cancel) {
            super::CancelRaceOutcome::Completed(result) => result.map_err(|error| {
                if matches!(error, ureq::Error::Timeout(_)) {
                    ModelError::timeout(format!("OpenAI request timed out: {error}"))
                } else {
                    ModelError::transport(format!("OpenAI request failed: {error}"))
                }
            })?,
            super::CancelRaceOutcome::Cancelled => return Ok(None),
            super::CancelRaceOutcome::HelperLost => {
                return Err(ModelError::transport(
                    "OpenAI send helper terminated without a response",
                ));
            }
        };
        Self::finish_send(response, cancel)
    }

    fn finish_send(
        mut response: Response<Body>,
        cancel: &CancelToken,
    ) -> Result<Option<Response<Body>>, ModelError> {
        if response.status().is_success() {
            return Ok(Some(response));
        }

        let status = response.status();
        let kind = super::error_kind_from_status(status.as_u16());
        let hint = super::retry_hint_from_headers(response.headers());
        let request_id = super::request_id_from_headers(response.headers());
        // FP-02：错误体有界读取（截断保留 + 尾标）。
        let body = match super::read_error_body_capped_cancellable(
            response.body_mut().as_reader(),
            cancel,
            super::MAX_ERROR_BODY_BYTES,
        ) {
            super::CancellingBodyRead::Body(text) => text,
            // CF2：取消在错误正文读取中获胜——与头部等待取消同型，
            // 短路为 Cancelled 响应，不把半截诊断当 429 上抛。
            super::CancellingBodyRead::Cancelled => return Ok(None),
        };
        let kind = super::capacity::from_body(&body, super::quota_error_kind(&body, kind));
        let mut error = ModelError::with_kind(
            kind,
            format!(
                "OpenAI API returned {status}: {}",
                extract_error_message(&body)
            ),
        );
        if let Some(hint) = hint {
            error = error.with_retry_hint(hint);
        }
        if let Some(request_id) = request_id {
            error = error.with_provider_request_id(request_id);
        }
        if kind == crate::model::ModelErrorKind::QuotaExhausted {
            error = error.with_model_hint(crate::model::ModelErrorHint::QuotaExhausted);
        }
        Err(error)
    }
}

impl Model for OpenAiModel {
    fn provider(&self) -> &str {
        "openai"
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    fn stream(
        &mut self,
        request: ModelRequest<'_>,
        events: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        let cancel = request.cancel;
        let body = self.request_body(request)?;
        let Some(response) = self.send(&body, cancel)? else {
            return Ok(super::cancelled_response());
        };
        let (_, body) = response.into_parts();
        consume_sse(
            BufReader::new(CancelAwareReader::new(body.into_reader(), cancel)),
            events,
            cancel,
            // FP-02：聚合帽与 output_limit 联动 + 绝对硬顶。
            crate::model::aggregate_response_budget(request.options.output_limit),
        )
    }
}

/// 按顺序配对消息切片，返回没有配对 `ToolResult` 的 `ToolCall` 索引（正确处理跨轮复用同 `call_id`）。
fn dangling_call_indices(items: &[ModelItem]) -> std::collections::HashSet<usize> {
    let mut pending = std::collections::HashMap::<&str, usize>::new();
    let mut dangling = std::collections::HashSet::new();
    for (index, item) in items.iter().enumerate() {
        match item {
            ModelItem::ToolCall(call) => {
                if let Some(previous) = pending.insert(call.id.as_str(), index) {
                    dangling.insert(previous);
                }
            }
            ModelItem::ToolResult(result) => {
                pending.remove(result.call_id.as_str());
            }
            ModelItem::User { .. } => {
                dangling.extend(pending.drain().map(|(_, idx)| idx));
            }
            _ => {}
        }
    }
    dangling.extend(pending.into_values());
    dangling
}

fn flush_responses_tool_images(
    input: &mut Vec<Value>,
    pending_parts: &mut Vec<ContentPart>,
    pending_reject: &mut bool,
    policy: &crate::model::ImageRequestPolicy,
) -> Result<(), ModelError> {
    if pending_parts.is_empty() {
        return Ok(());
    }
    let failure = if *pending_reject {
        ImageFailureMode::RejectCurrent
    } else {
        ImageFailureMode::DegradeHistory
    };
    *pending_reject = false;
    let parts = std::mem::take(pending_parts);
    input.push(json!({
        "role": "user",
        "content": user_content_with_mode(&parts, policy, failure)?,
    }));
    Ok(())
}

fn push_responses_user_item(
    input: &mut Vec<Value>,
    content: &[ContentPart],
    pending_tool_images: &mut Vec<ContentPart>,
    pending_tool_reject: &mut bool,
    image_failure: ImageFailureMode,
    policy: &crate::model::ImageRequestPolicy,
) -> Result<(), ModelError> {
    let (merged, failure) = if pending_tool_images.is_empty() {
        (content.to_vec(), image_failure)
    } else {
        let mut parts = std::mem::take(pending_tool_images);
        parts.extend(content.iter().cloned());
        let merged_failure =
            if *pending_tool_reject || matches!(image_failure, ImageFailureMode::RejectCurrent) {
                ImageFailureMode::RejectCurrent
            } else {
                ImageFailureMode::DegradeHistory
            };
        *pending_tool_reject = false;
        (parts, merged_failure)
    };
    input.push(json!({
        "role": "user",
        "content": user_content_with_mode(&merged, policy, failure)?,
    }));
    Ok(())
}

fn push_responses_tool_result(
    input: &mut Vec<Value>,
    result: &ToolResult,
    pending_tool_images: &mut Vec<ContentPart>,
    pending_tool_reject: &mut bool,
    image_failure: ImageFailureMode,
) {
    input.push(json!({
        "type": "function_call_output",
        "call_id": result.call_id,
        "output": tool_output_text(result),
    }));
    // INV-MMU2：等本批所有 function_call_output 连续输出完后再追加一条
    // 合成 user 图片消息，不打断并行调用配对。
    if !result.image_parts.is_empty() {
        if matches!(image_failure, ImageFailureMode::RejectCurrent) {
            *pending_tool_reject = true;
        }
        pending_tool_images.push(ContentPart::Text(format!(
            "[Tool image result for call {}]",
            result.call_id
        )));
        pending_tool_images.extend(result.image_parts.iter().cloned());
    }
}

fn map_input_items(
    items: &[ModelItem],
    policy: &crate::model::ImageRequestPolicy,
) -> Result<Vec<Value>, ModelError> {
    let mut input = Vec::new();
    let mut pending_tool_images: Vec<ContentPart> = Vec::new();
    let mut pending_tool_reject = false;
    let protected_start = items
        .iter()
        .rposition(|item| matches!(item, ModelItem::User { .. }))
        .unwrap_or(items.len());
    let dangling = dangling_call_indices(items);
    for (index, item) in items.iter().enumerate() {
        let image_failure = if index >= protected_start {
            ImageFailureMode::RejectCurrent
        } else {
            ImageFailureMode::DegradeHistory
        };
        if !matches!(item, ModelItem::ToolResult(_) | ModelItem::User { .. }) {
            flush_responses_tool_images(
                &mut input,
                &mut pending_tool_images,
                &mut pending_tool_reject,
                policy,
            )?;
        }
        match item {
            ModelItem::User { content } => push_responses_user_item(
                &mut input,
                content,
                &mut pending_tool_images,
                &mut pending_tool_reject,
                image_failure,
                policy,
            )?,
            ModelItem::Assistant { content, .. } => {
                let text = content_text(content);
                if !text.is_empty() {
                    input.push(json!({"role": "assistant", "content": text}));
                }
            }
            ModelItem::ToolCall(call) => {
                input.push(json!({
                    "type": "function_call",
                    "call_id": call.id,
                    "name": call.name,
                    "arguments": serde_json::to_string(&call.arguments)
                        .map_err(|error| ModelError::request(format!("invalid tool arguments: {error}")))?,
                }));
                if dangling.contains(&index) {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": call.id,
                        "output": "[no recorded result]",
                    }));
                }
            }
            ModelItem::ToolResult(result) => push_responses_tool_result(
                &mut input,
                result,
                &mut pending_tool_images,
                &mut pending_tool_reject,
                image_failure,
            ),
            ModelItem::ProviderState(state) if state.provider == "openai" => {
                input.push(state.data.clone())
            }
            ModelItem::ProviderState(_) => {}
        }
    }
    flush_responses_tool_images(
        &mut input,
        &mut pending_tool_images,
        &mut pending_tool_reject,
        policy,
    )?;
    Ok(input)
}

fn content_text(content: &[ContentPart]) -> String {
    content
        .iter()
        .map(|part| match part {
            ContentPart::Text(text) => text.as_str(),
            ContentPart::Image { .. } => "",
        })
        .collect::<Vec<_>>()
        .join("")
}

/// user content（Responses 协议）：纯文本保持字符串；含图片时升级为
/// 多 part 数组——`input_text` + `input_image`（data URL）。历史读失败
/// 图片降级为文本注记；最新 user 及其后的 tool-result 图片 fail closed
///（与 chat 协议同语义）。
#[cfg(test)]
fn user_content(
    content: &[ContentPart],
    policy: &crate::model::ImageRequestPolicy,
) -> Result<Value, ModelError> {
    user_content_with_mode(content, policy, ImageFailureMode::DegradeHistory)
}

#[derive(Clone, Copy)]
enum ImageFailureMode {
    DegradeHistory,
    RejectCurrent,
}

fn unavailable_image_part(
    parts: &mut Vec<Value>,
    note: impl Into<String>,
    failure: ImageFailureMode,
) -> Result<(), ModelError> {
    let note = note.into();
    if matches!(failure, ImageFailureMode::RejectCurrent) {
        return Err(ModelError::request(format!(
            "current request image was not projected: {note}"
        )));
    }
    parts.push(json!({ "type": "input_text", "text": note }));
    Ok(())
}

fn user_content_with_mode(
    content: &[ContentPart],
    policy: &crate::model::ImageRequestPolicy,
    image_failure: ImageFailureMode,
) -> Result<Value, ModelError> {
    let has_image = content
        .iter()
        .any(|part| matches!(part, ContentPart::Image { .. }));
    if !has_image {
        return Ok(Value::String(content_text(content)));
    }
    let mut parts = Vec::new();
    let mut images_sent = 0usize;
    for part in content {
        match part {
            // Application replay preserves the legacy empty text block for
            // image-only messages. It carries no semantics and some provider
            // validators reject an empty `input_text`, so omit it only after
            // the message has been classified as multimodal.
            ContentPart::Text(text) if text.is_empty() => {}
            ContentPart::Text(text) => parts.push(json!({
                "type": "input_text",
                "text": text,
            })),
            ContentPart::Image {
                path,
                media_type,
                meta,
            } => {
                if images_sent >= policy.max_images {
                    unavailable_image_part(
                        &mut parts,
                        format!(
                            "[image unavailable: this provider accepts at most {} images per message]",
                            policy.max_images
                        ),
                        image_failure,
                    )?;
                    continue;
                }
                match super::openai_compatible::prepare_verified_image_base64(
                    path, media_type, policy,
                ) {
                    Some((prepared, encoded)) => {
                        images_sent += 1;
                        if let Some(handle) = super::format_image_handle(meta.as_ref(), &prepared) {
                            parts.push(json!({
                                "type": "input_text",
                                "text": handle,
                            }));
                        }
                        parts.push(json!({
                            "type": "input_image",
                            "image_url": format!("data:{};base64,{}", prepared.media_type, encoded),
                        }));
                    }
                    None => unavailable_image_part(
                        &mut parts,
                        "[image unavailable: the referenced attachment could not be read]",
                        image_failure,
                    )?,
                }
            }
        }
    }
    Ok(Value::Array(parts))
}

fn tool_output_text(result: &ToolResult) -> String {
    match &result.output {
        Value::String(text) => text.clone(),
        value => serde_json::to_string(value).unwrap_or_else(|_| "null".into()),
    }
}

/// FP-02：消费 SSE 流（三层字节帽与 openai_compatible 同型——单行
/// `read_capped_line`、单事件聚合帽、与 output_limit 联动的整响应
/// 累计帽；超限结构化失败，不无界扩容）。
fn consume_sse<R: BufRead>(
    mut reader: R,
    events: &mut dyn ModelEventSink,
    cancel: &CancelToken,
    byte_budget: usize,
) -> Result<ModelResponse, ModelError> {
    let mut data_lines = Vec::new();
    let mut event_bytes = 0usize;
    let mut accumulator = OpenAiAccumulator::default();

    loop {
        if cancel.is_cancelled() {
            accumulator.finish_reason = Some(FinishReason::Cancelled);
            events.emit(ModelEvent::ResponseCompleted {
                finish_reason: FinishReason::Cancelled,
            });
            break;
        }

        let line =
            match crate::mcp::transport::read_capped_line(&mut reader, super::MAX_SSE_LINE_BYTES) {
                Ok(Some(line)) => line,
                Ok(None) => {
                    if cancel.is_cancelled() {
                        accumulator.finish_reason = Some(FinishReason::Cancelled);
                        events.emit(ModelEvent::ResponseCompleted {
                            finish_reason: FinishReason::Cancelled,
                        });
                        break;
                    }
                    if !data_lines.is_empty() {
                        dispatch_sse_data(
                            &data_lines.join("\n"),
                            &mut accumulator,
                            events,
                            byte_budget,
                        )?;
                    }
                    break;
                }
                Err(error) if is_stream_poll_timeout(&error) => {
                    continue;
                }
                Err(error) if super::is_stream_idle_timeout(&error) => {
                    return Err(ModelError::timeout(format!(
                        "OpenAI stream idle timeout: {error}"
                    )));
                }
                Err(error) => {
                    return Err(ModelError::transport(format!(
                        "failed to read OpenAI stream: {error}"
                    )));
                }
            };

        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data_lines.is_empty() {
                dispatch_sse_data(
                    &data_lines.join("\n"),
                    &mut accumulator,
                    events,
                    byte_budget,
                )?;
                data_lines.clear();
                event_bytes = 0;
            }
            continue;
        }

        if let Some(data) = trimmed.strip_prefix("data:") {
            let data = data.trim_start();
            event_bytes = event_bytes.saturating_add(data.len());
            if event_bytes > super::MAX_SSE_LINE_BYTES {
                return Err(ModelError::decode(format!(
                    "SSE event exceeds the {}-byte limit",
                    super::MAX_SSE_LINE_BYTES
                )));
            }
            data_lines.push(data.to_owned());
        }
    }

    accumulator.finish()
}

#[derive(Default)]
struct OpenAiAccumulator {
    text: String,
    refusal: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<Usage>,
    response_id: Option<String>,
    provider_state: Vec<ProviderState>,
    finish_reason: Option<FinishReason>,
}

impl OpenAiAccumulator {
    fn finish(self) -> Result<ModelResponse, ModelError> {
        let finish_reason = self.finish_reason.unwrap_or_else(|| {
            if !self.tool_calls.is_empty() {
                FinishReason::ToolCalls
            } else {
                FinishReason::Unknown("stream ended without terminal response event".into())
            }
        });
        if matches!(finish_reason, FinishReason::Refusal) {
            let message = if self.refusal.trim().is_empty() {
                "OpenAI refused to answer".to_owned()
            } else {
                self.refusal
            };
            return Err(ModelError::content_refused(message)
                .with_model_hint(crate::model::ModelErrorHint::ContentRefused));
        }

        let text = if self.text.is_empty() {
            self.refusal
        } else {
            self.text
        };

        Ok(ModelResponse {
            text,
            tool_calls: self.tool_calls,
            finish_reason,
            usage: self.usage,
            provider_response_id: self.response_id,
            provider_state: self.provider_state,
            reasoning: None,
        })
    }
}

fn dispatch_sse_data(
    data: &str,
    accumulator: &mut OpenAiAccumulator,
    events: &mut dyn ModelEventSink,
    byte_budget: usize,
) -> Result<(), ModelError> {
    if data == "[DONE]" {
        return Ok(());
    }

    let value: Value = serde_json::from_str(data)
        .map_err(|error| ModelError::decode(format!("invalid OpenAI SSE event: {error}")))?;
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        return Err(ModelError::with_kind(
            super::capacity::from_value(&value, crate::model::ModelErrorKind::Server),
            error["message"].as_str().unwrap_or("provider stream error"),
        ));
    }
    let event_type = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();

    match event_type.as_str() {
        "response.created" => {
            let id = value
                .pointer("/response/id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            accumulator.response_id = id.clone();
            events.emit(ModelEvent::ResponseStarted { response_id: id });
        }
        "response.output_text.delta" => {
            if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                accumulator.text.push_str(delta);
                events.emit(ModelEvent::TextDelta {
                    delta: delta.to_owned(),
                });
            }
        }
        "response.refusal.delta" => {
            if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                accumulator.refusal.push_str(delta);
                events.emit(ModelEvent::RefusalDelta {
                    delta: delta.to_owned(),
                });
            }
        }
        "response.output_item.added" => {
            if value.pointer("/item/type").and_then(Value::as_str) == Some("function_call") {
                let call_id = value
                    .pointer("/item/call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let name = value
                    .pointer("/item/name")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                events.emit(ModelEvent::ToolCallStarted { call_id, name });
            }
        }
        "response.function_call_arguments.delta" => {
            let call_id = value
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                events.emit(ModelEvent::ToolArgumentsDelta {
                    call_id,
                    delta: delta.to_owned(),
                });
            }
        }
        "response.function_call_arguments.done" => {
            let call_id = required_string(&value, "call_id", &event_type)?;
            let name = required_string(&value, "name", &event_type)?;
            let raw_arguments = required_string(&value, "arguments", &event_type)?;
            let arguments =
                super::decode_tool_arguments_object(&name, &raw_arguments).map_err(|error| {
                    ModelError::invalid_tool_arguments(format!("OpenAI returned {error}"))
                        .with_model_hint(crate::model::ModelErrorHint::InvalidToolArguments)
                })?;
            let call = ToolCall {
                id: call_id,
                name,
                arguments,
            };
            accumulator.tool_calls.push(call.clone());
            events.emit(ModelEvent::ToolCallCompleted { call });
        }
        "response.reasoning_summary_text.delta" => {
            if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                events.emit(ModelEvent::ReasoningSummaryDelta {
                    delta: delta.to_owned(),
                });
            }
        }
        "response.output_item.done" => {
            if value.pointer("/item/type").and_then(Value::as_str) == Some("reasoning")
                && let Some(item) = value.get("item")
            {
                accumulator.provider_state.push(ProviderState {
                    provider: "openai".into(),
                    data: item.clone(),
                });
            }
        }
        "response.completed" => {
            accumulator.usage = parse_usage(value.pointer("/response/usage"));
            if let Some(usage) = &accumulator.usage {
                events.emit(ModelEvent::Usage(usage.clone()));
            }
            if !accumulator.refusal.is_empty() && accumulator.tool_calls.is_empty() {
                return Err(ModelError::content_refused(accumulator.refusal.clone())
                    .with_model_hint(crate::model::ModelErrorHint::ContentRefused));
            }
            if accumulator.text.is_empty()
                && accumulator.tool_calls.is_empty()
                && accumulator.provider_state.is_empty()
            {
                return Err(
                    ModelError::empty_response("OpenAI returned an empty response")
                        .with_model_hint(crate::model::ModelErrorHint::EmptyResponse),
                );
            }
            let reason = if !accumulator.tool_calls.is_empty() {
                FinishReason::ToolCalls
            } else {
                FinishReason::Completed
            };
            accumulator.finish_reason = Some(reason.clone());
            events.emit(ModelEvent::ResponseCompleted {
                finish_reason: reason,
            });
        }
        "response.incomplete" => record_incomplete(&value, accumulator, events),
        "response.failed" => {
            let message = value
                .pointer("/response/error/message")
                .and_then(Value::as_str)
                .unwrap_or("OpenAI response failed");
            return Err(ModelError::with_kind(
                super::capacity::from_value(
                    &value["response"],
                    crate::model::ModelErrorKind::Server,
                ),
                message,
            ));
        }
        "response.cancelled" => {
            accumulator.finish_reason = Some(FinishReason::Cancelled);
            events.emit(ModelEvent::ResponseCompleted {
                finish_reason: FinishReason::Cancelled,
            });
        }
        other => events.emit(ModelEvent::ProviderEvent {
            name: other.to_owned(),
        }),
    }

    // FP-02（③层）：整响应累计帽——text + refusal + tool 参数 JSON +
    // reasoning provider state。
    let consumed = accumulator.text.len()
        + accumulator.refusal.len()
        + accumulator
            .tool_calls
            .iter()
            .map(|call| call.name.len() + call.arguments.to_string().len())
            .sum::<usize>()
        + accumulator
            .provider_state
            .iter()
            .map(|state| state.data.to_string().len())
            .sum::<usize>();
    if consumed > byte_budget {
        return Err(ModelError::decode(format!(
            "response exceeded the {byte_budget}-byte aggregate budget \
             (linked to output_limit); the endpoint may be flooding"
        )));
    }
    Ok(())
}

fn record_incomplete(
    value: &Value,
    accumulator: &mut OpenAiAccumulator,
    events: &mut dyn ModelEventSink,
) {
    accumulator.usage = parse_usage(value.pointer("/response/usage"));
    if let Some(usage) = &accumulator.usage {
        events.emit(ModelEvent::Usage(usage.clone()));
    }
    let reason = if value
        .pointer("/response/incomplete_details/reason")
        .and_then(Value::as_str)
        == Some("max_output_tokens")
    {
        FinishReason::MaxTokens
    } else {
        FinishReason::Incomplete
    };
    accumulator.finish_reason = Some(reason.clone());
    events.emit(ModelEvent::ResponseCompleted {
        finish_reason: reason,
    });
}

fn required_string(value: &Value, key: &str, event_type: &str) -> Result<String, ModelError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            ModelError::decode(format!("OpenAI event `{event_type}` is missing `{key}`"))
        })
}

fn parse_usage(value: Option<&Value>) -> Option<Usage> {
    let value = value?;
    // RA-01/CA-01：主计费字段是一个整体 admission。usage 缺席 → None；
    // usage 存在但主字段缺席/负数/字符串/浮点/超 u64 → 同样 None，交给
    // recorder 兑现保守预留。绝不能把非法字段 `unwrap_or(0)` 成可信零值，
    // 否则 reconcile(0) 会清空本轮 pending、让 tool-call 循环绕过硬顶。
    let input_tokens = value.get("input_tokens")?.as_u64()?;
    let output_tokens = value.get("output_tokens")?.as_u64()?;
    Some(Usage {
        input_tokens: input_tokens.min(super::MAX_USAGE_FIELD_TOKENS),
        output_tokens: output_tokens.min(super::MAX_USAGE_FIELD_TOKENS),
        cached_input_tokens: super::clamp_usage_field(
            value
                .pointer("/input_tokens_details/cached_tokens")
                .and_then(Value::as_u64),
        ),
        reasoning_tokens: super::clamp_usage_field(
            value
                .pointer("/output_tokens_details/reasoning_tokens")
                .and_then(Value::as_u64),
        ),
    })
}

fn is_reserved_request_key(key: &str) -> bool {
    matches!(
        key,
        "model"
            | "stream"
            | "input"
            | "instructions"
            | "tools"
            | "max_output_tokens"
            | "temperature"
            | "parallel_tool_calls"
    )
}

/// 从错误响应体提取人话消息；B6（INV-K1）：出函数即已脱敏（同
/// openai_compatible 的同名函数——提取结果与裸 body 回退都过
/// [`crate::redact::redact_secrets`]）。
fn extract_error_message(body: &str) -> String {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.to_owned());
    crate::redact::redact_secrets(&message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelOptions, ModelRequest};
    use crate::tool::{ToolDefinition, ToolEffect};
    use serde_json::json;

    /// B6（INV-K1）：错误体提取结果进入任何显示/持久化面前脱敏——
    /// provider 回显密钥的 401 形态与裸 body 回退都不得带出密钥。
    ///（pre-fix 红：旧实现原样返回 message / body。）
    #[test]
    fn error_messages_are_redacted_before_leaving_the_provider() {
        let extracted = extract_error_message(
            r#"{"error":{"message":"Incorrect API key provided: sk-proj-0123456789abc."}}"#,
        );
        assert!(
            !extracted.contains("sk-proj-0123456789abc"),
            "echoed key must be redacted: {extracted}"
        );
        assert!(extracted.contains("[REDACTED]"));
        let fallback = extract_error_message("Authorization failed for token=live-fedcba987654321");
        assert_eq!(fallback, "Authorization failed for token=[REDACTED]");
        let benign = extract_error_message(r#"{"error":{"message":"rate limited, retry later"}}"#);
        assert_eq!(benign, "rate limited, retry later");
    }

    /// FIX-1/CA-01（2026-08-24 审计，pre-fix 红）：对端自报 token 必须
    /// 在 adapter admission 处夹取进 sane 域（1 << 40/字段）——u64::MAX
    /// 原样透传会在预算账本/统计层变成不可信计数。
    #[test]
    fn parse_usage_clamps_hostile_fields_into_the_sane_domain() {
        let usage = parse_usage(Some(&serde_json::json!({
            "input_tokens": u64::MAX,
            "output_tokens": u64::MAX,
            "input_tokens_details": {"cached_tokens": u64::MAX},
            "output_tokens_details": {"reasoning_tokens": u64::MAX}
        })))
        .expect("usage parses");
        let sane = crate::providers::MAX_USAGE_FIELD_TOKENS;
        assert_eq!(usage.input_tokens, sane);
        assert_eq!(usage.output_tokens, sane);
        assert_eq!(usage.cached_input_tokens, Some(sane));
        assert_eq!(usage.reasoning_tokens, Some(sane));
    }

    /// RA-01/CA-01（pre-fix 红）：usage 对象存在但主字段非法时必须按
    /// `usage=None` 处理，让 recorder 兑现保守预留；旧实现把两字段
    /// `unwrap_or(0)` 后会发出可信零 usage，进而 reconcile(0) 清空硬闸。
    #[test]
    fn malformed_main_usage_fields_never_become_trusted_zeroes() {
        for malformed in [
            json!({"input_tokens": -1, "output_tokens": 0}),
            json!({"input_tokens": 1, "output_tokens": "0"}),
            json!({"input_tokens": 1.5, "output_tokens": 0}),
            json!({"input_tokens": 1}),
        ] {
            assert_eq!(
                parse_usage(Some(&malformed)),
                None,
                "malformed usage must preserve the conservative reservation: {malformed}"
            );
        }

        // 生产 SSE 接线腿：有效 tool call + 非法 usage 不得发 Usage 事件，
        // ModelResponse 同样保持 None。只测 parse helper 不足以锁 dispatch。
        let stream = concat!(
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"call_id\":\"call_bad_usage\",\"name\":\"echo\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"call_id\":\"call_bad_usage\",\"name\":\"echo\",\"arguments\":\"{\\\"text\\\":\\\"hello\\\"}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":-1,\"output_tokens\":\"0\"}}}\n\n"
        );
        let mut events = Vec::new();
        let response = consume_sse(
            Cursor::new(stream.as_bytes()),
            &mut events,
            &CancelToken::new(),
            usize::MAX,
        )
        .expect("malformed usage degrades to the conservative no-usage path");
        assert_eq!(response.finish_reason, FinishReason::ToolCalls);
        assert_eq!(response.tool_calls.len(), 1);
        assert_eq!(response.usage, None);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ModelEvent::Usage(_))),
            "invalid usage must not reach recorder as a trusted zero"
        );
    }
    use std::io::{BufRead, BufReader, Cursor, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    #[test]
    fn serializes_responses_api_request_with_json_schema_tools() {
        let model = OpenAiModel::new("test-key", "gpt-test").expect("model");
        let items = vec![ModelItem::user_text("echo hello")];
        let tools = vec![ToolDefinition {
            name: "echo".into(),
            description: "Echo text".into(),
            input_schema: json!({
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "required": ["text"],
                "additionalProperties": false
            }),
            effect: ToolEffect::Pure,
            strict: true,
        }];
        let options = ModelOptions {
            parallel_tool_calls: Some(true),
            request_tail: Some(crate::providers::runtime_tail_fixture(false)),
            ..ModelOptions::default()
        };

        let body = model
            .request_body(ModelRequest {
                instructions: Some("Use tools when useful"),
                items: &items,
                tools: &tools,
                options: &options,
                cancel: &CancelToken::new(),
                session_id: None,
            })
            .expect("request body");

        assert_eq!(body["model"], "gpt-test");
        assert_eq!(body["stream"], true);
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["strict"], true);
        assert_eq!(body["tools"][0]["parameters"]["type"], "object");
        assert_eq!(body["parallel_tool_calls"], true);
        assert_eq!(body["instructions"], "Use tools when useful");
        assert_eq!(body["input"][0]["content"], "echo hello");
        assert_eq!(
            body["input"][1],
            json!({"role":"user","content":crate::providers::runtime_tail_fixture(false)})
        );
        let updated = model
            .request_body(ModelRequest {
                instructions: Some("Use tools when useful"),
                items: &items,
                tools: &tools,
                options: &ModelOptions {
                    request_tail: Some(crate::providers::runtime_tail_fixture(true)),
                    ..options
                },
                cancel: &CancelToken::new(),
                session_id: None,
            })
            .unwrap();
        assert_eq!(
            body["instructions"].to_string(),
            updated["instructions"].to_string()
        );
        assert_eq!(body["tools"].to_string(), updated["tools"].to_string());
        let input = updated["input"].as_array().unwrap();
        assert_eq!(input.len(), 2);
        assert_eq!(body["input"][0].to_string(), input[0].to_string());
        assert_eq!(
            input[1],
            json!({"role":"user","content":crate::providers::runtime_tail_fixture(true)})
        );
        assert!(!updated.to_string().contains("FIRST_"));
    }

    #[test]
    fn request_prefix_stays_stable_at_input_zero_and_forwards_prompt_cache_key() {
        let model = OpenAiModel::new("test-key", "gpt-test").expect("model");
        let prefix = crate::providers::runtime_prefix_fixture(false);
        let mut items = vec![ModelItem::user_text("turn 1")];
        let options = ModelOptions {
            request_prefix: Some(prefix.clone()),
            request_tail: Some(crate::providers::runtime_tail_fixture(false)),
            ..ModelOptions::default()
        };
        let first = model
            .request_body(ModelRequest {
                instructions: Some("stable system"),
                items: &items,
                tools: &[],
                options: &options,
                cancel: &CancelToken::new(),
                session_id: Some("sess-cache-1"),
            })
            .expect("first body");
        assert_eq!(first["prompt_cache_key"], "sess-cache-1");
        assert_eq!(first["input"][0], json!({"role":"user","content":prefix}));
        assert_eq!(first["input"][1]["content"], "turn 1");

        items.extend([
            ModelItem::assistant_text("reply 1"),
            ModelItem::user_text("turn 2"),
        ]);
        let next = model
            .request_body(ModelRequest {
                instructions: Some("stable system"),
                items: &items,
                tools: &[],
                options: &ModelOptions {
                    request_prefix: Some(prefix),
                    request_tail: Some(crate::providers::runtime_tail_fixture(true)),
                    provider_options: json!({"prompt_cache_key": "explicit-key"}),
                    ..ModelOptions::default()
                },
                cancel: &CancelToken::new(),
                session_id: Some("sess-cache-1"),
            })
            .expect("second body");
        // 前缀块和首轮历史逐字节保持稳定，且尊重显式 prompt_cache_key 覆盖。
        assert_eq!(next["prompt_cache_key"], "explicit-key");
        assert_eq!(first["input"][0], next["input"][0]);
        assert_eq!(first["input"][1], next["input"][1]);

        // 无正文工具调用步的空 Assistant 边界项不会序列化出多余空消息，避免活体/回放前缀漂移。
        let items_with_empty_assistant = vec![
            ModelItem::user_text("run tool"),
            ModelItem::assistant_with_reasoning("", None),
            ModelItem::ToolCall(ToolCall {
                id: "call-1".into(),
                name: "echo".into(),
                arguments: json!({"text":"hi"}),
            }),
        ];
        let tool_body = model
            .request_body(ModelRequest {
                instructions: Some("stable system"),
                items: &items_with_empty_assistant,
                tools: &[],
                options: &ModelOptions::default(),
                cancel: &CancelToken::new(),
                session_id: None,
            })
            .expect("tool body");
        let tool_input = tool_body["input"].as_array().unwrap();
        assert_eq!(tool_input.len(), 3);
        assert_eq!(tool_input[0]["role"], "user");
        assert_eq!(tool_input[1]["type"], "function_call");
        assert_eq!(tool_input[2]["type"], "function_call_output");
        assert_eq!(tool_input[2]["output"], "[no recorded result]");
    }

    /// M3：图片消息的 Responses 序列化——`input_image` data URL；纯
    /// 文本消息保持字符串（既有请求形状不变）。
    #[test]
    fn user_content_serializes_images_for_responses() {
        let path = std::env::temp_dir().join(format!(
            "clat-img-resp-{}.png",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, crate::test_support::png_bytes(2, 2, [1, 2, 3])).unwrap();
        let content = user_content(
            &[
                ContentPart::Text("look".into()),
                ContentPart::Image {
                    path: path.display().to_string(),
                    media_type: "image/png".into(),
                    meta: None,
                },
            ],
            &crate::model::ImageRequestPolicy::default(),
        )
        .unwrap();
        let parts = content.as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0], json!({"type": "input_text", "text": "look"}));
        assert_eq!(parts[1]["type"], json!("input_image"));
        assert!(
            parts[1]["image_url"]
                .as_str()
                .is_some_and(|url| url.starts_with("data:image/png;base64,"))
        );
        let _ = std::fs::remove_file(&path);
        // 纯文本仍是字符串。
        assert_eq!(
            user_content(
                &[ContentPart::Text("hi".into())],
                &crate::model::ImageRequestPolicy::default()
            )
            .unwrap(),
            json!("hi")
        );

        // Image-only replay carries an empty compatibility text block; the
        // provider projection must not turn it into an invalid empty part.
        let path = std::env::temp_dir().join(format!(
            "clat-img-resp-image-only-{}.png",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, crate::test_support::png_bytes(2, 2, [4, 5, 6])).unwrap();
        let content = user_content(
            &[
                ContentPart::Text(String::new()),
                ContentPart::Image {
                    path: path.display().to_string(),
                    media_type: "image/png".into(),
                    meta: None,
                },
            ],
            &crate::model::ImageRequestPolicy::default(),
        )
        .unwrap();
        let parts = content.as_array().unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0]["type"], json!("input_image"));
        let _ = std::fs::remove_file(path);
    }

    /// Responses must preserve the same latest-turn fail-closed boundary as
    /// the compatible adapter; historical damage remains a visible note.
    #[test]
    fn latest_user_image_read_failure_is_rejected_while_history_degrades() {
        let missing = || ContentPart::Image {
            path: "/nonexistent/current-image.png".into(),
            media_type: "image/png".into(),
            meta: None,
        };
        let history = map_input_items(
            &[
                ModelItem::User {
                    content: vec![missing()],
                },
                ModelItem::user_text("continue"),
            ],
            &crate::model::ImageRequestPolicy::default(),
        )
        .expect("an older missing image degrades visibly");
        assert!(
            history[0]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.contains("image unavailable"))
        );

        let error = map_input_items(
            &[ModelItem::User {
                content: vec![ContentPart::Text("inspect".into()), missing()],
            }],
            &crate::model::ImageRequestPolicy::default(),
        )
        .expect_err("the latest user image must fail before provider I/O");
        assert!(error.to_string().contains("current request image"));
        assert!(!error.to_string().contains("/nonexistent"));

        let error = map_input_items(
            &[
                ModelItem::user_text("inspect with the tool"),
                ModelItem::ToolResult(ToolResult {
                    call_id: "view-missing".into(),
                    tool_name: "view_image".into(),
                    output: json!({"viewed": false}),
                    is_error: false,
                    blocks: Vec::new(),
                    image_parts: vec![missing()],
                }),
            ],
            &crate::model::ImageRequestPolicy::default(),
        )
        .expect_err("a current-turn tool image must also fail before provider I/O");
        assert!(error.to_string().contains("current request image"));
    }

    /// INV-MM2-6：Responses 与 OpenAI-compatible 必须消费同一图片
    /// 策略。此前只有后者执行 F-5 张数闸，Responses 会静默越过模型
    /// 上限；删掉计数分支时第三个 part 会重新成为 input_image。
    #[test]
    fn responses_image_policy_enforces_the_per_message_count_cap() {
        let path = std::env::temp_dir().join(format!(
            "clat-responses-policy-count-{}.png",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, crate::test_support::png_bytes(2, 2, [7, 8, 9])).unwrap();
        let policy = crate::model::ImageRequestPolicy {
            media_types: vec!["image/png".into()],
            max_images: 2,
            max_bytes: 1024,
            ..crate::model::ImageRequestPolicy::default()
        };
        let content = user_content(
            &[
                ContentPart::Image {
                    path: path.display().to_string(),
                    media_type: "image/png".into(),
                    meta: None,
                },
                ContentPart::Image {
                    path: path.display().to_string(),
                    media_type: "image/png".into(),
                    meta: None,
                },
                ContentPart::Image {
                    path: path.display().to_string(),
                    media_type: "image/png".into(),
                    meta: None,
                },
            ],
            &policy,
        )
        .unwrap();
        let parts = content.as_array().expect("multi-part input");
        assert_eq!(parts[0]["type"], json!("input_image"));
        assert_eq!(parts[1]["type"], json!("input_image"));
        assert_eq!(parts[2]["type"], json!("input_text"));
        assert!(
            parts[2]["text"]
                .as_str()
                .expect("degradation text")
                .contains("at most 2 images")
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn responses_projects_tool_images_after_the_paired_output() {
        let path = std::env::temp_dir().join(format!(
            "clat-tool-response-{}.png",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, crate::test_support::png_bytes(2, 2, [10, 11, 12])).unwrap();
        let items = vec![ModelItem::ToolResult(ToolResult {
            call_id: "view-1".into(),
            tool_name: "view_image".into(),
            output: json!({"viewed": true}),
            is_error: false,
            blocks: Vec::new(),
            image_parts: vec![ContentPart::Image {
                path: path.display().to_string(),
                media_type: "image/png".into(),
                meta: None,
            }],
        })];
        let input =
            map_input_items(&items, &crate::model::ImageRequestPolicy::default()).expect("input");
        assert_eq!(input.len(), 2);
        assert_eq!(input[0]["type"], json!("function_call_output"));
        assert_eq!(input[1]["role"], json!("user"));
        let parts = input[1]["content"].as_array().expect("multipart user");
        assert_eq!(parts[0]["type"], json!("input_text"));
        assert!(
            parts[0]["text"]
                .as_str()
                .is_some_and(|t| t.contains("view-1"))
        );
        assert_eq!(parts[1]["type"], json!("input_image"));
        assert!(
            !serde_json::to_string(&input)
                .unwrap()
                .contains(path.to_string_lossy().as_ref()),
            "provider payload must not expose the local path"
        );

        // 并行调用：两条 function_call_output 必须连续出现，再紧跟一条合成 user 图片消息。
        let parallel_items = vec![
            ModelItem::ToolResult(ToolResult {
                call_id: "view-a".into(),
                tool_name: "view_image".into(),
                output: json!({"viewed": true}),
                is_error: false,
                blocks: Vec::new(),
                image_parts: vec![ContentPart::image(path.display().to_string(), "image/png")],
            }),
            ModelItem::ToolResult(ToolResult {
                call_id: "read-b".into(),
                tool_name: "read_file".into(),
                output: json!({"ok": true}),
                is_error: false,
                blocks: Vec::new(),
                image_parts: Vec::new(),
            }),
            ModelItem::ToolResult(ToolResult {
                call_id: "view-c".into(),
                tool_name: "view_image".into(),
                output: json!({"viewed": true}),
                is_error: false,
                blocks: Vec::new(),
                image_parts: vec![ContentPart::image(path.display().to_string(), "image/png")],
            }),
        ];
        let parallel = map_input_items(
            &parallel_items,
            &crate::model::ImageRequestPolicy::default(),
        )
        .expect("parallel input");
        assert_eq!(parallel.len(), 4);
        assert_eq!(parallel[0]["type"], json!("function_call_output"));
        assert_eq!(parallel[1]["type"], json!("function_call_output"));
        assert_eq!(parallel[2]["type"], json!("function_call_output"));
        assert_eq!(parallel[3]["role"], json!("user"));
        let img_count = parallel[3]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["type"] == "input_image")
            .count();
        assert_eq!(img_count, 2);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn parses_text_tool_call_usage_and_terminal_event() {
        let stream = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Checking. \"}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"echo\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"call_id\":\"call_1\",\"delta\":\"{\\\"text\\\":\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"call_id\":\"call_1\",\"name\":\"echo\",\"arguments\":\"{\\\"text\\\":\\\"hello\\\"}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"input_tokens_details\":{\"cached_tokens\":2},\"output_tokens_details\":{\"reasoning_tokens\":1}}}}\n\n"
        );
        let mut events = Vec::new();

        let response = consume_sse(
            Cursor::new(stream.as_bytes()),
            &mut events,
            &CancelToken::new(),
            usize::MAX,
        )
        .expect("response");

        assert_eq!(response.provider_response_id.as_deref(), Some("resp_1"));
        assert_eq!(response.text, "Checking. ");
        assert_eq!(response.finish_reason, FinishReason::ToolCalls);
        assert_eq!(response.tool_calls.len(), 1);
        assert_eq!(response.tool_calls[0].name, "echo");
        assert_eq!(response.tool_calls[0].arguments, json!({"text": "hello"}));
        assert_eq!(response.usage.expect("usage").input_tokens, 10);
        assert!(events.iter().any(|event| matches!(
            event,
            ModelEvent::ToolCallCompleted { call } if call.id == "call_1"
        )));
    }

    #[test]
    fn sends_real_http_post_and_consumes_sse_response() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let (request_tx, request_rx) = mpsc::channel();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let mut expected_len = None;

            loop {
                let read = stream.read(&mut buffer).expect("read request");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);

                if expected_len.is_none()
                    && let Some(headers_end) = find_bytes(&request, b"\r\n\r\n")
                {
                    let headers = String::from_utf8_lossy(&request[..headers_end]);
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    expected_len = Some(headers_end + 4 + content_length);
                }

                if expected_len.is_some_and(|length| request.len() >= length) {
                    break;
                }
            }

            request_tx
                .send(String::from_utf8_lossy(&request).into_owned())
                .expect("send request");

            let body = concat!(
                "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_http\"}}\n\n",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello from stream\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":4}}}\n\n"
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .expect("write response headers");
            stream.flush().expect("flush response headers");
            // Exceed one body poll interval: an idle poll timeout must be
            // retryable when the run has not been cancelled.
            thread::sleep(STREAM_BODY_POLL_TIMEOUT + Duration::from_millis(100));
            stream
                .write_all(body.as_bytes())
                .expect("write response body");
            stream.flush().expect("flush response body");
        });

        let mut model = OpenAiModel::new("test-key", "gpt-test")
            .expect("model")
            .with_base_url(format!("http://{address}/v1"));
        let items = vec![ModelItem::user_text("hello")];
        let tools = vec![];
        let options = ModelOptions::default();
        let mut events = Vec::new();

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
                &mut events,
            )
            .expect("stream response");
        server.join().expect("server");
        let request = request_rx.recv().expect("captured request");

        assert!(request.starts_with("POST /v1/responses HTTP/1.1"));
        assert!(
            request.contains("authorization: Bearer test-key")
                || request.contains("Authorization: Bearer test-key")
        );
        assert!(request.contains("\"stream\":true"));
        assert_eq!(response.text, "hello from stream");
        assert_eq!(response.finish_reason, FinishReason::Completed);
        assert_eq!(response.usage.expect("usage").output_tokens, 4);
    }

    #[test]
    fn cancellation_interrupts_a_server_silent_after_response_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).expect("read request");
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n",
                )
                .expect("write response headers");
            stream.flush().expect("flush response headers");
            thread::sleep(Duration::from_secs(1));
        });

        let mut model = OpenAiModel::new("test-key", "gpt-test")
            .expect("model")
            .with_base_url(format!("http://{address}/v1"));
        let token = CancelToken::new();
        let worker_token = token.clone();
        let (result_tx, result_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let items = vec![ModelItem::user_text("hello")];
            let tools = Vec::new();
            let options = ModelOptions::default();
            let mut events = Vec::new();
            let result = model.stream(
                ModelRequest {
                    instructions: None,
                    items: &items,
                    tools: &tools,
                    options: &options,
                    cancel: &worker_token,

                    session_id: None,
                },
                &mut events,
            );
            result_tx.send(result).expect("send stream result");
        });

        thread::sleep(Duration::from_millis(50));
        let cancelled_at = std::time::Instant::now();
        token.cancel();
        let response = result_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("cancelled stream returned")
            .expect("cancellation is a normal response");

        assert_eq!(response.finish_reason, FinishReason::Cancelled);
        assert!(
            cancelled_at.elapsed() < Duration::from_millis(750),
            "silent SSE cancellation exceeded the polling deadline"
        );
        worker.join().expect("stream worker");
        server.join().expect("server");
    }

    fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    /// Reads from the inner reader and sets the cancellation token after a
    /// fixed number of `read_line` calls, simulating a client pressing Esc
    /// mid-stream.
    struct LineCountingReader {
        inner: BufReader<Cursor<Vec<u8>>>,
        token: CancelToken,
        lines_until_cancel: usize,
    }

    impl Read for LineCountingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.inner.read(buf)
        }
    }

    impl BufRead for LineCountingReader {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            self.inner.fill_buf()
        }

        // FP-02 起 consume_sse 走 fill_buf/consume 型有界行读取
        //（read_capped_line），不再经过 read_line——计数挂到「被消费的
        // 换行」上，触发点与旧的逐行计数等价。
        fn consume(&mut self, amount: usize) {
            if let Ok(buffer) = self.inner.fill_buf() {
                let visible = amount.min(buffer.len());
                for byte in &buffer[..visible] {
                    if *byte == b'\n' {
                        self.lines_until_cancel = self.lines_until_cancel.saturating_sub(1);
                        if self.lines_until_cancel == 0 {
                            self.token.cancel();
                        }
                    }
                }
            }
            self.inner.consume(amount);
        }
    }

    #[test]
    fn cancellation_stops_stream_and_preserves_partial_text() {
        let part1 = "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_c\"}}\n\n";
        let part2 = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial \"}\n\n";
        let part3 = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"IGNORED\"}\n\n";
        let stream = format!("{part1}{part2}{part3}");
        let token = CancelToken::new();
        // Four lines: created, blank, delta, blank. Cancellation lands right
        // after the first text delta is dispatched.
        let reader = LineCountingReader {
            inner: BufReader::new(Cursor::new(stream.into_bytes())),
            token: token.clone(),
            lines_until_cancel: 4,
        };
        let mut events = Vec::new();

        let response = consume_sse(reader, &mut events, &token, usize::MAX).expect("response");

        assert_eq!(response.provider_response_id.as_deref(), Some("resp_c"));
        assert_eq!(response.text, "partial ");
        assert!(!response.text.contains("IGNORED"));
        assert_eq!(response.finish_reason, FinishReason::Cancelled);
        assert!(events.iter().any(|event| matches!(
            event,
            ModelEvent::ResponseCompleted { finish_reason }
                if *finish_reason == FinishReason::Cancelled
        )));
    }
}

#[cfg(test)]
mod phase8_errors {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn phase8_responses_null_error_field_keeps_valid_stream_content() {
        let mut accumulator = OpenAiAccumulator::default();
        dispatch_sse_data(
            r#"{"type":"response.output_text.delta","delta":"hello","error":null}"#,
            &mut accumulator,
            &mut Vec::new(),
            100000,
        )
        .unwrap();
        assert_eq!(accumulator.text, "hello");
    }

    #[test]
    fn phase8_responses_stream_capacity_failure_is_not_network_retryable() {
        let result = dispatch_sse_data(
            r#"{"type":"response.failed","response":{"error":{"code":"context_length_exceeded","message":"too big"}}}"#,
            &mut OpenAiAccumulator::default(),
            &mut Vec::new(),
            100000,
        );
        let error = result.expect_err("capacity failure must propagate");
        assert_ne!(error.kind(), crate::model::ModelErrorKind::Server);
    }

    /// 判别 P2-4：OpenAI Responses `map_input_items` 必须按位置识别悬空 `function_call`
    /// 并补 `[no recorded result]` 占位，正确处理跨轮复用 `call_id`。
    #[test]
    fn responses_map_input_items_pairs_dangling_call_by_position() {
        let items = vec![
            ModelItem::user_text("turn 1"),
            ModelItem::ToolCall(ToolCall {
                id: "dup".into(),
                name: "read_file".into(),
                arguments: json!({"path": "a.rs"}),
            }),
            ModelItem::user_text("turn 2"),
            ModelItem::ToolCall(ToolCall {
                id: "dup".into(),
                name: "read_file".into(),
                arguments: json!({"path": "b.rs"}),
            }),
            ModelItem::ToolResult(crate::tool::ToolResult {
                call_id: "dup".into(),
                tool_name: "read_file".into(),
                output: json!("ok"),
                is_error: false,
                blocks: vec![],
                image_parts: vec![],
            }),
        ];
        let policy = crate::model::ImageRequestPolicy::default();
        let mapped = map_input_items(&items, &policy).unwrap();
        let outputs: Vec<_> = mapped
            .iter()
            .filter(|v| v.get("type").and_then(Value::as_str) == Some("function_call_output"))
            .collect();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0]["output"], "[no recorded result]");
        assert_eq!(outputs[1]["output"], "ok");
    }

    #[test]
    fn openai_refusal_and_empty_completed_return_structured_errors() {
        let refusal_stream = concat!(
            "data: {\"type\":\"response.refusal.delta\",\"delta\":\"policy refusal\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":2}}}\n\n"
        );
        let mut events = Vec::new();
        let err = consume_sse(
            Cursor::new(refusal_stream.as_bytes()),
            &mut events,
            &CancelToken::new(),
            usize::MAX,
        )
        .expect_err("refusal must return ContentRefused");
        assert_eq!(err.kind(), crate::model::ModelErrorKind::ContentRefused);
        assert_eq!(
            err.model_hint(),
            Some(crate::model::ModelErrorHint::ContentRefused)
        );
        assert!(events.iter().any(|e| matches!(e, ModelEvent::Usage(_))));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ModelEvent::ResponseCompleted { .. }))
        );

        let empty_stream = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":0}}}\n\n";
        let mut empty_events = Vec::new();
        let empty_err = consume_sse(
            Cursor::new(empty_stream.as_bytes()),
            &mut empty_events,
            &CancelToken::new(),
            usize::MAX,
        )
        .expect_err("empty response.completed must return EmptyResponse");
        assert_eq!(
            empty_err.kind(),
            crate::model::ModelErrorKind::EmptyResponse
        );
        assert_eq!(
            empty_err.model_hint(),
            Some(crate::model::ModelErrorHint::EmptyResponse)
        );
    }

    #[test]
    fn openai_non_object_tool_arguments_return_invalid_tool_arguments() {
        let stream = concat!(
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"call_id\":\"call_arr\",\"name\":\"read_file\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"call_id\":\"call_arr\",\"name\":\"read_file\",\"arguments\":\"[1,2]\"}\n\n"
        );
        let err = consume_sse(
            Cursor::new(stream.as_bytes()),
            &mut Vec::new(),
            &CancelToken::new(),
            usize::MAX,
        )
        .expect_err("non-object JSON arguments must fail");
        assert_eq!(
            err.kind(),
            crate::model::ModelErrorKind::InvalidToolArguments
        );
        assert_eq!(
            err.model_hint(),
            Some(crate::model::ModelErrorHint::InvalidToolArguments)
        );
    }
}
