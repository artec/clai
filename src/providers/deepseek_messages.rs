//! DeepSeek Messages (Anthropic-compatible) protocol adapter (PR-07b).
//!
//! Implements the streaming `/v1/messages` wire contract used by DeepSeek's
//! native Messages endpoint (`https://api.deepseek.com/anthropic/v1/messages`)
//! and any future third-party gateway explicitly declaring `DeepSeekMessages`.

use super::{CancelAwareReader, STREAM_BODY_POLL_TIMEOUT, is_stream_poll_timeout};
use crate::ModelConfig;
use crate::model::{
    CancelToken, ContentPart, FinishReason, ImageRequestPolicy, Model, ModelError, ModelErrorHint,
    ModelErrorKind, ModelEvent, ModelEventSink, ModelItem, ModelRequest, ModelResponse,
    ProviderState, Usage,
};
use crate::tool::{ToolCall, ToolDefinition};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::time::Duration;
use ureq::http::Response;
use ureq::{Agent, Body};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const RECV_RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);
const ANTHROPIC_VERSION: &str = "2023-06-01";
const MID_CONVERSATION_TOOLS_BETA: &str = "mid-conversation-tool-changes-2026-07-01";
const DEFAULT_MAX_TOKENS: u32 = 8192;

pub struct DeepSeekMessagesModel {
    agent: Agent,
    transport_constrained: bool,
    runtime_value: Option<String>,
    config: ModelConfig,
}

impl DeepSeekMessagesModel {
    pub fn from_runtime_fields(
        runtime_values: Vec<String>,
        config: &ModelConfig,
    ) -> Result<Self, ModelError> {
        if config.model.trim().is_empty() {
            return Err(ModelError::request(
                "DeepSeek Messages model cannot be empty",
            ));
        }
        if config.endpoint.trim().is_empty() {
            return Err(ModelError::request(
                "DeepSeek Messages endpoint cannot be empty",
            ));
        }
        let runtime_value = runtime_values
            .into_iter()
            .next()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        Ok(Self {
            agent: Self::build_agent(),
            transport_constrained: super::outbound_guard::active(),
            runtime_value,
            config: config.clone(),
        })
    }

    fn build_agent() -> Agent {
        let mut builder = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RECV_RESPONSE_TIMEOUT))
            .timeout_recv_body(Some(STREAM_BODY_POLL_TIMEOUT));
        if super::outbound_guard::redirects_capped() {
            builder = builder.max_redirects(0);
        }
        if super::outbound_guard::proxy_cleared() {
            builder = builder.proxy(None);
        }
        builder.build().new_agent()
    }

    fn ensure_transport_constrained(&mut self) {
        let constrained = super::outbound_guard::active();
        if constrained != self.transport_constrained {
            self.agent = Self::build_agent();
            self.transport_constrained = constrained;
        }
    }

    fn send(
        &self,
        url: &str,
        body: &Value,
        addition_only_tools: bool,
        cancel: &CancelToken,
    ) -> Result<Option<Response<Body>>, ModelError> {
        let encoded = super::serialize_request_body(body, "DeepSeek Messages")?;
        let mut request = self
            .agent
            .post(url)
            .header("Accept", "text/event-stream")
            .header("Content-Type", "application/json")
            .header("anthropic-version", ANTHROPIC_VERSION);

        let mut has_custom_beta = false;
        if let Value::Object(headers) = &self.config.extra_headers {
            for (name, value) in headers {
                let value = value.as_str().ok_or_else(|| {
                    ModelError::request(format!("extra header `{name}` must be a string"))
                })?;
                if name.eq_ignore_ascii_case("anthropic-beta") {
                    has_custom_beta = true;
                }
                request = request.header(name, value);
            }
        } else if !self.config.extra_headers.is_null() {
            return Err(ModelError::request("extra headers must be a JSON object"));
        }
        if addition_only_tools && !has_custom_beta {
            request = request.header("anthropic-beta", MID_CONVERSATION_TOOLS_BETA);
        }

        if let Some(value) = &self.runtime_value {
            let header = self.config.auth_header.trim();
            if !header.is_empty() {
                request = request.header(header, &format!("{}{}", self.config.auth_prefix, value));
            }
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

        let response = match super::race_send_with_cancel(move || request.send(encoded), cancel) {
            super::CancelRaceOutcome::Completed(result) => result.map_err(|error| {
                ModelError::transport(format!("DeepSeek Messages request failed: {error}"))
            })?,
            super::CancelRaceOutcome::Cancelled => return Ok(None),
            super::CancelRaceOutcome::HelperLost => {
                return Err(ModelError::transport(
                    "DeepSeek Messages send helper terminated without a response",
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
        let retry_hint = super::retry_hint_from_headers(response.headers());
        let request_id = super::request_id_from_headers(response.headers());
        let body = match super::read_error_body_capped_cancellable(
            response.body_mut().as_reader(),
            cancel,
            super::MAX_ERROR_BODY_BYTES,
        ) {
            super::CancellingBodyRead::Body(text) => text,
            super::CancellingBodyRead::Cancelled => return Ok(None),
        };
        let mut error = classify_messages_error(Some(status.as_u16()), &body);
        if let Some(hint) = retry_hint {
            error = error.with_retry_hint(hint);
        }
        if let Some(id) = request_id {
            error = error.with_provider_request_id(id);
        }
        Err(error)
    }
}

impl Model for DeepSeekMessagesModel {
    fn provider(&self) -> &str {
        "deepseek-messages"
    }

    fn model_id(&self) -> &str {
        &self.config.model
    }

    fn stream(
        &mut self,
        request: ModelRequest<'_>,
        events: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        if request.cancel.is_cancelled() {
            events.emit(ModelEvent::ResponseCompleted {
                finish_reason: FinishReason::Cancelled,
            });
            return Ok(cancelled_response());
        }
        self.ensure_transport_constrained();
        let url = join_endpoint(&self.config.endpoint, &self.config.request_path);
        super::outbound_guard::authorize(&url).map_err(ModelError::transport)?;
        let body = build_request_body(&self.config, &request)?;
        let addition_only_tools =
            self.config.capabilities.supports_addition_only_tools() && !request.tools.is_empty();
        let Some(mut response) = self.send(&url, &body, addition_only_tools, request.cancel)?
        else {
            events.emit(ModelEvent::ResponseCompleted {
                finish_reason: FinishReason::Cancelled,
            });
            return Ok(cancelled_response());
        };
        let reader = BufReader::new(CancelAwareReader::new(
            response.body_mut().as_reader(),
            request.cancel,
        ));
        let budget = crate::model::aggregate_response_budget(request.options.output_limit);
        consume_sse(reader, events, request.cancel, budget)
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

pub(crate) fn join_endpoint(endpoint: &str, path: &str) -> String {
    let base = endpoint.trim().trim_end_matches('/');
    let suffix = path.trim();
    if suffix.is_empty() {
        return format!("{base}/v1/messages");
    }
    if suffix.starts_with('/') {
        format!("{base}{suffix}")
    } else {
        format!("{base}/{suffix}")
    }
}

fn build_request_body(
    config: &ModelConfig,
    request: &ModelRequest<'_>,
) -> Result<Value, ModelError> {
    let mut body = Map::new();
    body.insert("model".into(), Value::String(config.model.clone()));
    body.insert("stream".into(), Value::Bool(true));
    let max_tokens = request
        .options
        .output_limit
        .or(config.output_limit)
        .unwrap_or(DEFAULT_MAX_TOKENS);
    body.insert("max_tokens".into(), json!(max_tokens));

    if let Some(instructions) = request.instructions.filter(|s| !s.trim().is_empty()) {
        body.insert("system".into(), Value::String(instructions.to_owned()));
    }
    if let Some(temp) = request.options.temperature.or(config.temperature) {
        body.insert("temperature".into(), json!(temp));
    }
    if !request.tools.is_empty() {
        let tools = request.tools.iter().map(wire_tool).collect();
        body.insert("tools".into(), Value::Array(tools));
    }
    apply_extra_body(&mut body, &config.extra_body);
    apply_extra_body(&mut body, &request.options.provider_options);

    let messages = map_messages(
        request.items,
        request.options.request_prefix.as_deref(),
        &request.options.runtime_updates,
        request.options.request_tail.as_deref(),
        &config.image_policy,
    )?;
    body.insert("messages".into(), Value::Array(messages));
    Ok(Value::Object(body))
}

fn apply_extra_body(body: &mut Map<String, Value>, extra: &Value) {
    let Some(map) = extra.as_object() else {
        return;
    };
    for (key, value) in map {
        if value.is_null() {
            body.remove(key);
            continue;
        }
        match key.as_str() {
            // OpenAI-compatible keys that Anthropic Messages rejects or maps differently.
            "stream_options" | "parallel_tool_calls" | "model" | "stream" | "messages" => {}
            "reasoning_effort" => {
                if !body.contains_key("output_config")
                    && let Some(effort) = value.as_str()
                {
                    body.insert("output_config".into(), json!({ "effort": effort }));
                }
            }
            _ => {
                body.insert(key.clone(), value.clone());
            }
        }
    }
}

fn wire_tool(tool: &ToolDefinition) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "input_schema": tool.input_schema,
    })
}

fn map_messages(
    items: &[ModelItem],
    request_prefix: Option<&str>,
    runtime_updates: &[String],
    request_tail: Option<&str>,
    image_policy: &ImageRequestPolicy,
) -> Result<Vec<Value>, ModelError> {
    let mut messages: Vec<(&'static str, Vec<Value>)> = Vec::new();
    if let Some(prefix) = request_prefix.filter(|s| !s.trim().is_empty()) {
        push_role_blocks(
            &mut messages,
            "user",
            vec![json!({"type": "text", "text": prefix})],
        );
    }
    for item in items {
        push_item_blocks(&mut messages, item, image_policy)?;
    }
    for update in runtime_updates.iter().filter(|s| !s.trim().is_empty()) {
        push_role_blocks(
            &mut messages,
            "user",
            vec![json!({"type": "text", "text": update})],
        );
    }
    if let Some(tail) = request_tail.filter(|s| !s.trim().is_empty()) {
        push_role_blocks(
            &mut messages,
            "user",
            vec![json!({"type": "text", "text": tail})],
        );
    }
    Ok(messages
        .into_iter()
        .map(|(role, content)| json!({"role": role, "content": content}))
        .collect())
}

fn push_item_blocks(
    messages: &mut Vec<(&'static str, Vec<Value>)>,
    item: &ModelItem,
    image_policy: &ImageRequestPolicy,
) -> Result<(), ModelError> {
    match item {
        ModelItem::User { content } => {
            let blocks = map_content_parts(content, image_policy)?;
            if !blocks.is_empty() {
                push_role_blocks(messages, "user", blocks);
            }
        }
        ModelItem::Assistant { content, reasoning } => {
            let mut blocks = Vec::new();
            if let Some(thought) = reasoning.as_deref().filter(|s| !s.is_empty()) {
                blocks.push(json!({"type": "thinking", "thinking": thought}));
            }
            for part in content {
                if let ContentPart::Text(text) = part
                    && !text.is_empty()
                {
                    blocks.push(json!({"type": "text", "text": text}));
                }
            }
            if !blocks.is_empty() {
                push_role_blocks(messages, "assistant", blocks);
            }
        }
        ModelItem::ToolCall(call) => {
            let block = json!({
                "type": "tool_use",
                "id": call.id,
                "name": call.name,
                "input": call.arguments,
            });
            push_role_blocks(messages, "assistant", vec![block]);
        }
        ModelItem::ToolResult(result) => {
            let content = map_tool_result_blocks(result, image_policy)?;
            let mut block = json!({
                "type": "tool_result",
                "tool_use_id": result.call_id,
                "content": content,
            });
            if result.is_error {
                block["is_error"] = Value::Bool(true);
            }
            push_role_blocks(messages, "user", vec![block]);
        }
        ModelItem::ProviderState(_) => {}
    }
    Ok(())
}

fn push_role_blocks(
    messages: &mut Vec<(&'static str, Vec<Value>)>,
    role: &'static str,
    mut blocks: Vec<Value>,
) {
    if let Some((last_role, last_blocks)) = messages.last_mut()
        && *last_role == role
    {
        last_blocks.append(&mut blocks);
    } else {
        messages.push((role, blocks));
    }
}

fn map_content_parts(
    parts: &[ContentPart],
    policy: &ImageRequestPolicy,
) -> Result<Vec<Value>, ModelError> {
    let mut blocks = Vec::new();
    for part in parts {
        match part {
            ContentPart::Text(text) if !text.is_empty() => {
                blocks.push(json!({"type": "text", "text": text}));
            }
            ContentPart::Text(_) => {}
            ContentPart::Image { path, media_type } => {
                if let Some(block) = encode_image_block(path, media_type, policy)? {
                    blocks.push(block);
                }
            }
        }
    }
    Ok(blocks)
}

fn map_tool_result_blocks(
    result: &crate::tool::ToolResult,
    policy: &ImageRequestPolicy,
) -> Result<Vec<Value>, ModelError> {
    let mut blocks = Vec::new();
    let text = match &result.output {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if !text.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    for part in &result.image_parts {
        if let ContentPart::Image { path, media_type } = part
            && let Some(block) = encode_image_block(path, media_type, policy)?
        {
            blocks.push(block);
        }
    }
    if blocks.is_empty() {
        blocks.push(json!({"type": "text", "text": ""}));
    }
    Ok(blocks)
}

fn encode_image_block(
    path: &str,
    media_type: &str,
    policy: &ImageRequestPolicy,
) -> Result<Option<Value>, ModelError> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(None);
    };
    if bytes.len() as u64 > policy.max_bytes {
        return Err(ModelError::with_kind(
            ModelErrorKind::ImageCapacity,
            format!("image exceeds {} byte policy limit", policy.max_bytes),
        ));
    }
    Ok(Some(json!({
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": media_type,
            "data": base64_encode(&bytes),
        }
    })))
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(crate) fn classify_messages_error(status: Option<u16>, body: &str) -> ModelError {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let error_obj = parsed.as_ref().and_then(|v| v.get("error"));
    let err_type = error_obj
        .and_then(|e| e.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let message = error_obj
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| match status {
            Some(code) => format!("DeepSeek Messages API returned HTTP {code}: {body}"),
            None => format!("DeepSeek Messages stream error: {body}"),
        });

    let base_kind = match status {
        Some(code) => super::error_kind_from_status(code),
        None => ModelErrorKind::Server,
    };
    let kind = if matches!(err_type, "authentication_error" | "permission_error")
        || matches!(status, Some(401 | 403))
    {
        ModelErrorKind::Authentication
    } else if super::quota_error_kind(body, base_kind) == ModelErrorKind::QuotaExhausted {
        ModelErrorKind::QuotaExhausted
    } else if err_type == "rate_limit_error" || status == Some(429) {
        ModelErrorKind::RateLimited
    } else if super::capacity::from_body(body, base_kind) == ModelErrorKind::ContextCapacity {
        ModelErrorKind::ContextCapacity
    } else if super::capacity::from_body(body, base_kind) == ModelErrorKind::ImageCapacity {
        ModelErrorKind::ImageCapacity
    } else if err_type == "invalid_request_error" || matches!(status, Some(400 | 413)) {
        ModelErrorKind::Client
    } else if matches!(err_type, "api_error" | "overloaded_error")
        || status.is_some_and(|s| s >= 500)
    {
        ModelErrorKind::Server
    } else {
        base_kind
    };

    let mut error = ModelError::with_kind(kind, message);
    if kind == ModelErrorKind::QuotaExhausted {
        error = error.with_model_hint(ModelErrorHint::QuotaExhausted);
    }
    error
}

#[derive(Default)]
struct BlockState {
    kind: BlockKind,
    text: String,
    signature: String,
    tool_id: String,
    tool_name: String,
    tool_json: String,
    initial_input: Option<Value>,
    closed: bool,
}

#[derive(Default, PartialEq, Eq)]
enum BlockKind {
    #[default]
    Text,
    Thinking,
    ToolUse,
}

#[derive(Default)]
struct RawUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
    seen: bool,
}

impl RawUsage {
    fn update(&mut self, value: &Value) {
        let Some(obj) = value.as_object() else {
            return;
        };
        self.seen = true;
        if let Some(v) = obj.get("input_tokens").and_then(Value::as_u64) {
            self.input_tokens = v;
        }
        if let Some(v) = obj.get("output_tokens").and_then(Value::as_u64) {
            self.output_tokens = v;
        }
        if let Some(v) = obj.get("cache_read_input_tokens").and_then(Value::as_u64) {
            self.cache_read_input_tokens = v;
        }
        if let Some(v) = obj
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
        {
            self.cache_creation_input_tokens = v;
        }
    }

    fn to_usage(&self) -> Option<Usage> {
        if !self.seen {
            return None;
        }
        let total_input = self
            .input_tokens
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens);
        Some(Usage {
            input_tokens: super::clamp_usage_field(Some(total_input)).unwrap_or(0),
            output_tokens: super::clamp_usage_field(Some(self.output_tokens)).unwrap_or(0),
            cached_input_tokens: (self.cache_read_input_tokens > 0)
                .then_some(self.cache_read_input_tokens),
            reasoning_tokens: None,
        })
    }
}

#[derive(Default)]
struct MessagesAccumulator {
    response_id: Option<String>,
    started: bool,
    stopped: bool,
    blocks: BTreeMap<usize, BlockState>,
    usage: RawUsage,
    finish_reason: Option<FinishReason>,
    refusal_reason: Option<String>,
    total_bytes: usize,
}

fn consume_sse<R: BufRead>(
    mut reader: R,
    events: &mut dyn ModelEventSink,
    cancel: &CancelToken,
    byte_budget: usize,
) -> Result<ModelResponse, ModelError> {
    let mut data_lines = Vec::new();
    let mut event_bytes = 0usize;
    let mut acc = MessagesAccumulator::default();

    loop {
        if cancel.is_cancelled() {
            acc.finish_reason = Some(FinishReason::Cancelled);
            break;
        }
        let line =
            match crate::mcp::transport::read_capped_line(&mut reader, super::MAX_SSE_LINE_BYTES) {
                Ok(Some(line)) => line,
                Ok(None) => {
                    if !data_lines.is_empty() {
                        dispatch_sse_data(&data_lines.join("\n"), &mut acc, events, byte_budget)?;
                    }
                    break;
                }
                Err(error) if is_stream_poll_timeout(&error) => continue,
                Err(error) if super::is_stream_idle_timeout(&error) => {
                    return Err(ModelError::timeout(format!(
                        "DeepSeek Messages stream idle timeout: {error}"
                    )));
                }
                Err(error) => {
                    return Err(ModelError::transport(format!(
                        "failed to read DeepSeek Messages stream: {error}"
                    )));
                }
            };
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data_lines.is_empty() {
                dispatch_sse_data(&data_lines.join("\n"), &mut acc, events, byte_budget)?;
                data_lines.clear();
                event_bytes = 0;
                if acc.stopped {
                    break;
                }
            }
            continue;
        }
        if let Some(data) = trimmed.strip_prefix("data:") {
            let data = data.trim_start();
            event_bytes = event_bytes.saturating_add(data.len());
            if event_bytes > super::MAX_SSE_LINE_BYTES {
                return Err(ModelError::malformed_response(format!(
                    "DeepSeek Messages SSE event exceeds {}-byte limit",
                    super::MAX_SSE_LINE_BYTES
                )));
            }
            data_lines.push(data.to_owned());
        }
    }
    finish_stream(acc, events)
}

fn dispatch_sse_data(
    data: &str,
    acc: &mut MessagesAccumulator,
    events: &mut dyn ModelEventSink,
    byte_budget: usize,
) -> Result<(), ModelError> {
    let value: Value = serde_json::from_str(data).map_err(|error| {
        ModelError::malformed_response(format!("DeepSeek Messages invalid SSE JSON: {error}"))
    })?;
    let event_type = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| ModelError::malformed_response("DeepSeek Messages SSE missing `type`"))?;
    match event_type {
        "error" => Err(classify_messages_error(None, data)),
        "message_start" => handle_message_start(&value, acc, events),
        "content_block_start" => handle_block_start(&value, acc, events, byte_budget),
        "content_block_delta" => handle_block_delta(&value, acc, events, byte_budget),
        "content_block_stop" => handle_block_stop(&value, acc),
        "message_delta" => handle_message_delta(&value, acc),
        "message_stop" => {
            acc.stopped = true;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn handle_message_start(
    value: &Value,
    acc: &mut MessagesAccumulator,
    events: &mut dyn ModelEventSink,
) -> Result<(), ModelError> {
    acc.started = true;
    if let Some(message) = value.get("message") {
        if let Some(id) = message.get("id").and_then(Value::as_str) {
            acc.response_id = Some(id.to_owned());
        }
        if let Some(usage) = message.get("usage") {
            acc.usage.update(usage);
        }
    }
    events.emit(ModelEvent::ResponseStarted {
        response_id: acc.response_id.clone(),
    });
    Ok(())
}

fn handle_block_start(
    value: &Value,
    acc: &mut MessagesAccumulator,
    events: &mut dyn ModelEventSink,
    byte_budget: usize,
) -> Result<(), ModelError> {
    let index = value
        .get("index")
        .and_then(Value::as_u64)
        .ok_or_else(|| ModelError::malformed_response("content_block_start missing index"))?
        as usize;
    let block = value
        .get("content_block")
        .ok_or_else(|| ModelError::malformed_response("content_block_start missing block"))?;
    let state = match block.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => start_text_block(block, acc, events, byte_budget)?,
        "thinking" => start_thinking_block(block, acc, events, byte_budget)?,
        "tool_use" => start_tool_use_block(block, events)?,
        other => {
            return Err(ModelError::malformed_response(format!(
                "DeepSeek Messages unsupported content block `{other}`"
            )));
        }
    };
    acc.blocks.insert(index, state);
    Ok(())
}

fn start_text_block(
    block: &Value,
    acc: &mut MessagesAccumulator,
    events: &mut dyn ModelEventSink,
    byte_budget: usize,
) -> Result<BlockState, ModelError> {
    let text = block.get("text").and_then(Value::as_str).unwrap_or("");
    charge_bytes(acc, text.len(), byte_budget)?;
    if !text.is_empty() {
        events.emit(ModelEvent::TextDelta {
            delta: text.to_owned(),
        });
    }
    Ok(BlockState {
        kind: BlockKind::Text,
        text: text.to_owned(),
        ..BlockState::default()
    })
}

fn start_thinking_block(
    block: &Value,
    acc: &mut MessagesAccumulator,
    events: &mut dyn ModelEventSink,
    byte_budget: usize,
) -> Result<BlockState, ModelError> {
    let thinking = block.get("thinking").and_then(Value::as_str).unwrap_or("");
    let signature = block.get("signature").and_then(Value::as_str).unwrap_or("");
    charge_bytes(acc, thinking.len() + signature.len(), byte_budget)?;
    if !thinking.is_empty() {
        events.emit(ModelEvent::ReasoningDelta {
            delta: thinking.to_owned(),
        });
    }
    Ok(BlockState {
        kind: BlockKind::Thinking,
        text: thinking.to_owned(),
        signature: signature.to_owned(),
        ..BlockState::default()
    })
}

fn start_tool_use_block(
    block: &Value,
    events: &mut dyn ModelEventSink,
) -> Result<BlockState, ModelError> {
    let id = block
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let name = block
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if id.is_empty() || name.is_empty() {
        return Err(ModelError::malformed_response(
            "DeepSeek Messages tool_use missing id or name",
        ));
    }
    events.emit(ModelEvent::ToolCallStarted {
        call_id: id.clone(),
        name: Some(name.clone()),
    });
    Ok(BlockState {
        kind: BlockKind::ToolUse,
        tool_id: id,
        tool_name: name,
        initial_input: block.get("input").cloned(),
        ..BlockState::default()
    })
}

fn handle_block_delta(
    value: &Value,
    acc: &mut MessagesAccumulator,
    events: &mut dyn ModelEventSink,
    byte_budget: usize,
) -> Result<(), ModelError> {
    let index = value
        .get("index")
        .and_then(Value::as_u64)
        .ok_or_else(|| ModelError::malformed_response("content_block_delta missing index"))?
        as usize;
    let delta = value
        .get("delta")
        .ok_or_else(|| ModelError::malformed_response("content_block_delta missing delta"))?;
    let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or("");
    let piece_len = match delta_type {
        "text_delta" => delta
            .get("text")
            .and_then(Value::as_str)
            .map_or(0, str::len),
        "thinking_delta" => delta
            .get("thinking")
            .and_then(Value::as_str)
            .map_or(0, str::len),
        "signature_delta" => delta
            .get("signature")
            .and_then(Value::as_str)
            .map_or(0, str::len),
        "input_json_delta" => delta
            .get("partial_json")
            .and_then(Value::as_str)
            .map_or(0, str::len),
        _ => 0,
    };
    charge_bytes(acc, piece_len, byte_budget)?;
    let block = acc
        .blocks
        .get_mut(&index)
        .ok_or_else(|| ModelError::malformed_response("content_block_delta for unknown index"))?;
    match delta_type {
        "text_delta" if block.kind == BlockKind::Text => {
            if let Some(text) = delta.get("text").and_then(Value::as_str) {
                block.text.push_str(text);
                events.emit(ModelEvent::TextDelta {
                    delta: text.to_owned(),
                });
            }
        }
        "thinking_delta" if block.kind == BlockKind::Thinking => {
            if let Some(thought) = delta.get("thinking").and_then(Value::as_str) {
                block.text.push_str(thought);
                events.emit(ModelEvent::ReasoningDelta {
                    delta: thought.to_owned(),
                });
            }
        }
        "signature_delta" if block.kind == BlockKind::Thinking => {
            if let Some(sig) = delta.get("signature").and_then(Value::as_str) {
                block.signature.push_str(sig);
            }
        }
        "input_json_delta" if block.kind == BlockKind::ToolUse => {
            if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                block.tool_json.push_str(partial);
                events.emit(ModelEvent::ToolArgumentsDelta {
                    call_id: block.tool_id.clone(),
                    delta: partial.to_owned(),
                });
            }
        }
        other => {
            return Err(ModelError::malformed_response(format!(
                "DeepSeek Messages unsupported delta `{other}`"
            )));
        }
    }
    Ok(())
}

fn handle_block_stop(value: &Value, acc: &mut MessagesAccumulator) -> Result<(), ModelError> {
    let index = value
        .get("index")
        .and_then(Value::as_u64)
        .ok_or_else(|| ModelError::malformed_response("content_block_stop missing index"))?
        as usize;
    let block = acc
        .blocks
        .get_mut(&index)
        .ok_or_else(|| ModelError::malformed_response("content_block_stop for unknown index"))?;
    block.closed = true;
    Ok(())
}

fn handle_message_delta(value: &Value, acc: &mut MessagesAccumulator) -> Result<(), ModelError> {
    if let Some(usage) = value.get("usage") {
        acc.usage.update(usage);
    }
    if let Some(delta) = value.get("delta")
        && let Some(stop) = delta.get("stop_reason").and_then(Value::as_str)
    {
        match stop {
            "end_turn" | "stop_sequence" => acc.finish_reason = Some(FinishReason::Completed),
            "tool_use" => acc.finish_reason = Some(FinishReason::ToolCalls),
            "max_tokens" => acc.finish_reason = Some(FinishReason::MaxTokens),
            "refusal" => {
                acc.finish_reason = Some(FinishReason::Refusal);
                let explanation = delta
                    .pointer("/stop_details/explanation")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!("DeepSeek refused to answer: {s}"))
                    .unwrap_or_else(|| {
                        "DeepSeek refused to answer under its content safety review".to_owned()
                    });
                acc.refusal_reason = Some(explanation);
            }
            other => {
                return Err(ModelError::malformed_response(format!(
                    "DeepSeek Messages unsupported stop_reason `{other}`"
                )));
            }
        }
    }
    Ok(())
}

fn charge_bytes(
    acc: &mut MessagesAccumulator,
    bytes: usize,
    budget: usize,
) -> Result<(), ModelError> {
    acc.total_bytes = acc.total_bytes.saturating_add(bytes);
    if acc.total_bytes > budget {
        return Err(ModelError::malformed_response(format!(
            "DeepSeek Messages response exceeds {budget}-byte budget"
        )));
    }
    Ok(())
}

struct CollectedBlocks {
    text: String,
    reasoning: String,
    tool_calls: Vec<ToolCall>,
    provider_state: Vec<ProviderState>,
}

fn collect_stream_blocks(
    blocks: BTreeMap<usize, BlockState>,
    max_tokens: bool,
    events: &mut dyn ModelEventSink,
) -> Result<CollectedBlocks, ModelError> {
    let mut out = CollectedBlocks {
        text: String::new(),
        reasoning: String::new(),
        tool_calls: Vec::new(),
        provider_state: Vec::new(),
    };
    for (_, block) in blocks {
        match block.kind {
            BlockKind::Text => out.text.push_str(&block.text),
            BlockKind::Thinking => {
                out.reasoning.push_str(&block.text);
                if !block.signature.is_empty() {
                    out.provider_state.push(ProviderState {
                        provider: "deepseek-messages".into(),
                        data: json!({ "signature": block.signature }),
                    });
                }
            }
            BlockKind::ToolUse => {
                if let Some(call) = decode_tool_block(block, max_tokens)? {
                    events.emit(ModelEvent::ToolCallCompleted { call: call.clone() });
                    out.tool_calls.push(call);
                }
            }
        }
    }
    Ok(out)
}

fn decode_tool_block(block: BlockState, max_tokens: bool) -> Result<Option<ToolCall>, ModelError> {
    let raw = if !block.tool_json.trim().is_empty() {
        block.tool_json.trim().to_owned()
    } else {
        block
            .initial_input
            .map(|v| v.to_string())
            .unwrap_or_else(|| "{}".to_owned())
    };
    match super::decode_tool_arguments_object(&block.tool_name, &raw) {
        Ok(arguments) => Ok(Some(ToolCall {
            id: block.tool_id,
            name: block.tool_name,
            arguments,
        })),
        Err(_) if max_tokens => Ok(None),
        Err(detail) => Err(ModelError::invalid_tool_arguments(format!(
            "DeepSeek Messages returned {detail}"
        ))
        .with_model_hint(ModelErrorHint::InvalidToolArguments)),
    }
}

fn finish_stream(
    acc: MessagesAccumulator,
    events: &mut dyn ModelEventSink,
) -> Result<ModelResponse, ModelError> {
    let usage = acc.usage.to_usage();
    if matches!(acc.finish_reason, Some(FinishReason::Cancelled)) {
        events.emit(ModelEvent::ResponseCompleted {
            finish_reason: FinishReason::Cancelled,
        });
        return Ok(cancelled_response());
    }
    if !acc.stopped {
        return Err(ModelError::stream_closed(
            "DeepSeek Messages stream ended before message_stop",
        ));
    }
    if let Some(usage) = &usage {
        events.emit(ModelEvent::Usage(usage.clone()));
    }
    if let Some(reason) = acc.refusal_reason {
        return Err(
            ModelError::content_refused(reason).with_model_hint(ModelErrorHint::ContentRefused)
        );
    }
    let max_tokens = matches!(acc.finish_reason, Some(FinishReason::MaxTokens));
    let collected = collect_stream_blocks(acc.blocks, max_tokens, events)?;
    let finish_reason = acc.finish_reason.unwrap_or(if collected.tool_calls.is_empty() {
        FinishReason::Completed
    } else {
        FinishReason::ToolCalls
    });
    if finish_reason == FinishReason::Completed
        && collected.text.is_empty()
        && collected.reasoning.is_empty()
        && collected.tool_calls.is_empty()
    {
        return Err(
            ModelError::empty_response("DeepSeek Messages returned an empty response")
                .with_model_hint(ModelErrorHint::EmptyResponse),
        );
    }
    events.emit(ModelEvent::ResponseCompleted {
        finish_reason: finish_reason.clone(),
    });
    Ok(ModelResponse {
        text: collected.text,
        tool_calls: collected.tool_calls,
        finish_reason,
        usage,
        provider_response_id: acc.response_id,
        provider_state: collected.provider_state,
        reasoning: (!collected.reasoning.is_empty()).then_some(collected.reasoning),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_thinking_text_tool_use_and_cache_usage() {
        let stream = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":90,\"cache_creation_input_tokens\":5,\"output_tokens\":0}}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_1\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":12}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let mut events = Vec::new();
        let resp = consume_sse(
            Cursor::new(stream.as_bytes()),
            &mut events,
            &CancelToken::new(),
            usize::MAX,
        )
        .expect("valid stream");
        assert_eq!(resp.provider_response_id.as_deref(), Some("msg_1"));
        assert_eq!(resp.reasoning.as_deref(), Some("plan"));
        assert_eq!(resp.text, "hi");
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].arguments, json!({"path": "a.rs"}));
        assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
        let usage = resp.usage.expect("usage");
        assert_eq!(usage.input_tokens, 105);
        assert_eq!(usage.cached_input_tokens, Some(90));
        assert_eq!(usage.output_tokens, 12);
        assert_eq!(resp.provider_state.len(), 1);
    }

    #[test]
    fn refusal_emits_usage_and_fails_with_content_refused() {
        let stream = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_r\",\"usage\":{\"input_tokens\":8,\"output_tokens\":0}}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\",\"stop_details\":{\"explanation\":\"policy\"}},\"usage\":{\"output_tokens\":2}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let mut events = Vec::new();
        let err = consume_sse(
            Cursor::new(stream.as_bytes()),
            &mut events,
            &CancelToken::new(),
            usize::MAX,
        )
        .expect_err("refusal must fail");
        assert_eq!(err.kind(), ModelErrorKind::ContentRefused);
        assert_eq!(err.model_hint(), Some(ModelErrorHint::ContentRefused));
        assert!(err.to_string().contains("policy"));
        assert!(events.iter().any(|e| matches!(e, ModelEvent::Usage(_))));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ModelEvent::ResponseCompleted { .. }))
        );
    }

    #[test]
    fn empty_response_and_invalid_tool_args_and_truncated_stream() {
        let empty = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_e\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":0}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let err = consume_sse(
            Cursor::new(empty.as_bytes()),
            &mut Vec::new(),
            &CancelToken::new(),
            usize::MAX,
        )
        .expect_err("empty must fail");
        assert_eq!(err.kind(), ModelErrorKind::EmptyResponse);
        assert_eq!(err.model_hint(), Some(ModelErrorHint::EmptyResponse));

        let bad_tool = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_t\"}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"[1,2]\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let err = consume_sse(
            Cursor::new(bad_tool.as_bytes()),
            &mut Vec::new(),
            &CancelToken::new(),
            usize::MAX,
        )
        .expect_err("non-object args must fail");
        assert_eq!(err.kind(), ModelErrorKind::InvalidToolArguments);
        assert_eq!(err.model_hint(), Some(ModelErrorHint::InvalidToolArguments));

        let truncated = "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_x\"}}\n\n";
        let err = consume_sse(
            Cursor::new(truncated.as_bytes()),
            &mut Vec::new(),
            &CancelToken::new(),
            usize::MAX,
        )
        .expect_err("missing message_stop must fail");
        assert_eq!(err.kind(), ModelErrorKind::StreamClosed);
    }

    #[test]
    fn error_classification_maps_auth_quota_rate_limit_overflow_and_server() {
        assert_eq!(
            classify_messages_error(
                Some(401),
                r#"{"error":{"type":"authentication_error","message":"bad key"}}"#
            )
            .kind(),
            ModelErrorKind::Authentication
        );
        let quota = classify_messages_error(
            Some(402),
            r#"{"error":{"type":"invalid_request_error","message":"insufficient_balance"}}"#,
        );
        assert_eq!(quota.kind(), ModelErrorKind::QuotaExhausted);
        assert_eq!(quota.model_hint(), Some(ModelErrorHint::QuotaExhausted));
        assert_eq!(
            classify_messages_error(
                Some(429),
                r#"{"error":{"type":"rate_limit_error","message":"slow down"}}"#
            )
            .kind(),
            ModelErrorKind::RateLimited
        );
        assert_eq!(
            classify_messages_error(
                Some(400),
                r#"{"error":{"type":"invalid_request_error","code":"context_length_exceeded","message":"maximum context length exceeded"}}"#
            )
            .kind(),
            ModelErrorKind::ContextCapacity
        );
        assert_eq!(
            classify_messages_error(
                None,
                r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#
            )
            .kind(),
            ModelErrorKind::Server
        );
    }

    #[test]
    fn request_body_maps_reasoning_effort_and_strips_openai_stream_options() {
        let mut config = ModelConfig::default();
        config.model = "deepseek-flash".into();
        config.extra_body = json!({
            "thinking": { "type": "enabled" },
            "reasoning_effort": "max",
            "stream_options": { "include_usage": true }
        });
        let items = [ModelItem::user_text("hello")];
        let options = crate::model::ModelOptions::default();
        let cancel = CancelToken::new();
        let req = ModelRequest {
            instructions: Some("be concise"),
            items: &items,
            tools: &[],
            options: &options,
            cancel: &cancel,
            session_id: None,
        };
        let body = build_request_body(&config, &req).expect("body");
        assert_eq!(body["model"], "deepseek-flash");
        assert_eq!(body["system"], "be concise");
        assert_eq!(body["thinking"], json!({"type": "enabled"}));
        assert_eq!(body["output_config"], json!({"effort": "max"}));
        assert!(body.get("stream_options").is_none());
        assert!(body.get("reasoning_effort").is_none());
    }
}

#[cfg(test)]
mod kv_and_error_tests;
