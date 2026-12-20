//! Payload contracts owned by the static event catalog.
use super::is_surface_type;
use crate::session::event::SessionEvent;

/// Read-only metadata contracts from DSH 0.2.1-rc.2 (687f282e8625).
/// Unknown additions are preserved; these seats have no CLAT producer or
/// cwd/job consumer. Do not turn TypeScript number fields into integer or
/// monotonic-clock requirements that the upstream contract does not impose.
pub(super) fn working_directory(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_str(&event.data, "cwd")?;
    Ok(())
}

pub(super) fn job_registered(event: &SessionEvent, _version: u32) -> Result<(), String> {
    crate::background_jobs::validate(event)?;
    for field in ["jobId", "owner", "kind", "label"] {
        require_str(&event.data, field)?;
    }
    require_number(&event.data, "startedAt")?;
    if event.data.get("toolCall").is_some() {
        require_object(&event.data, "toolCall")?;
        for field in ["callId", "rootCallId"] {
            require_str(&event.data["toolCall"], field)?;
        }
    }
    Ok(())
}

pub(super) fn job_settled(event: &SessionEvent, version: u32) -> Result<(), String> {
    job_registered(event, version)?;
    require_number(&event.data, "finishedAt")?;
    if !matches!(
        event.data.get("status").and_then(|value| value.as_str()),
        Some("completed" | "killed" | "failed")
    ) {
        return Err("job status must be completed, killed or failed".into());
    }
    if !matches!(
        event.data.get("cause").and_then(|value| value.as_str()),
        Some("producer" | "kill" | "teardown")
    ) {
        return Err("job cause must be producer, kill or teardown".into());
    }
    if event
        .data
        .get("producerReported")
        .and_then(|value| value.as_bool())
        .is_none()
    {
        return Err("job producerReported must be a boolean".into());
    }
    if event.data.get("detail").is_some() {
        require_str(&event.data, "detail")?;
    }
    Ok(())
}

fn require_number(data: &serde_json::Value, key: &str) -> Result<(), String> {
    if data.get(key).is_some_and(serde_json::Value::is_number) {
        Ok(())
    } else {
        Err(format!("`{key}` must be a number"))
    }
}

pub(super) fn turn(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_u64(&event.data, "turn")?;
    Ok(())
}

pub(super) fn step(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_u64(&event.data, "turn")?;
    require_u64(&event.data, "step")?;
    Ok(())
}

pub(super) fn user_message(event: &SessionEvent, version: u32) -> Result<(), String> {
    let message = require_message(&event.data)?;
    if version >= 4 {
        if message.get("role").and_then(|value| value.as_str()) != Some("user") {
            return Err("v4 user/message requires user role".into());
        }
        require_v4_source(require_object(&event.data, "source")?)?;
        validate_v4_blocks(message, false)?;
    }
    require_admission_metadata(&event.data)?;
    if !is_surface_type(&event.event_type) || event.surface_op.is_none() {
        return Err("surface event lacks surfaceOp".into());
    }
    Ok(())
}

/// The protected system head (format v3): the message is the payload's
/// carrier with role `system` and a plugin source; empty `content` records
/// "no system prompt" (upstream `assertSystem`, exact members). An empty
/// head keeps its surface protection, so surfaceOp presence is required
/// exactly like the other surface types.
pub(super) fn system_message(event: &SessionEvent, version: u32) -> Result<(), String> {
    require_u64(&event.data, "turn")?;
    require_u64(&event.data, "step")?;
    let message = require_object(&event.data, "message")?;
    if message
        .get("id")
        .and_then(serde_json::Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err("system message requires a non-empty id".into());
    }
    if message.get("role").and_then(|v| v.as_str()) != Some("system") {
        return Err("system message role must be system".into());
    }
    let source = message
        .get("source")
        .and_then(serde_json::Value::as_object)
        .ok_or("system message source must be an object")?;
    if version >= 4 {
        require_v4_source(source)?;
    } else if source.get("kind").and_then(|v| v.as_str()) != Some("plugin")
        || source
            .get("plugin")
            .and_then(serde_json::Value::as_str)
            .is_none_or(str::is_empty)
    {
        return Err("system message requires a non-empty plugin source".into());
    }
    require_content_array(message)?;
    if version >= 4 {
        validate_v4_blocks(message, false)?;
    }
    if !is_surface_type(&event.event_type) || event.surface_op.is_none() {
        return Err("surface event lacks surfaceOp".into());
    }
    Ok(())
}

pub(super) fn developer_message(event: &SessionEvent, version: u32) -> Result<(), String> {
    if version < 4 {
        return Err("developer/message requires v4".into());
    }
    for field in ["turn", "step"] {
        if require_u64(&event.data, field)? == 0 {
            return Err(format!("developer/message {field} must be positive"));
        }
    }
    let message = require_object(&event.data, "message")?;
    if message.get("role").and_then(|v| v.as_str()) != Some("developer") {
        return Err("developer/message requires developer role".into());
    }
    if message
        .get("id")
        .and_then(|v| v.as_str())
        .is_none_or(str::is_empty)
    {
        return Err("developer/message requires a non-empty id".into());
    }
    let source = require_object(&event.data["message"], "source")?;
    require_v4_source(source)?;
    require_content_array(message)?;
    validate_v4_blocks(message, true)?;
    let additions = message["content"].as_array().is_some_and(|blocks| {
        blocks
            .iter()
            .any(|block| block.get("type").and_then(|v| v.as_str()) == Some("tool-addition"))
    });
    if additions != event.data.get("headerSeq").is_some() {
        return Err("developer/message headerSeq must occur exactly with tool additions".into());
    }
    if additions {
        require_u64(&event.data, "headerSeq")?;
    }
    if event.surface_op.is_none() {
        return Err("developer/message lacks surfaceOp".into());
    }
    Ok(())
}

fn require_v4_source(source: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    match source.get("kind").and_then(|value| value.as_str()) {
        Some(kind) if !kind.is_empty() && kind != "plugin" => Ok(()),
        _ => Err("v4 message requires a producer-owned source kind".into()),
    }
}

fn validate_v4_blocks(
    message: &serde_json::Map<String, serde_json::Value>,
    developer: bool,
) -> Result<(), String> {
    for block in require_content_array(message)? {
        let kind = block.get("type").and_then(|value| value.as_str());
        if !matches!(kind, Some("tool-addition" | "tool-removal")) {
            continue;
        }
        if !developer {
            return Err("tool-change blocks require developer role".into());
        }
        if block
            .get("toolName")
            .and_then(|value| value.as_str())
            .is_none_or(str::is_empty)
        {
            return Err("tool-change block requires nonempty toolName".into());
        }
        if kind == Some("tool-addition") && block.get("tool").is_some() {
            return Err("tool-addition must omit inline tool definition".into());
        }
    }
    Ok(())
}

pub(super) fn assistant_message(event: &SessionEvent, version: u32) -> Result<(), String> {
    let message = require_object(&event.data, "message")?;
    // Content may be empty: a tool-call turn's assistant message is
    // an empty carrier — the calls live in the following tool/call
    // events (CLAT's own production shape).
    require_content_array(message)?;
    if version >= 4 {
        validate_v4_blocks(message, false)?;
    }
    let source = message
        .get("source")
        .and_then(serde_json::Value::as_object)
        .ok_or("message.source must be an object")?;
    if source.get("kind").and_then(|v| v.as_str()) != Some("model") {
        return Err("assistant/message source.kind must be model".into());
    }
    require_u64(&event.data, "turn")?;
    require_u64(&event.data, "step")?;
    if version == 2 {
        let stream = event
            .data
            .get("stream")
            .ok_or("assistant/message lacks required v2 stream")?;
        crate::session::assistant_stream::validate_assistant_stream(stream)?;
    }
    // Canonical v3: the embedded stream replaces provenance citations —
    // an assistant surface node never carries sourceEventSeqs.
    if version >= 3 && event.source_event_seqs.is_some() {
        return Err("assistant/message embeds its stream and cannot carry sourceEventSeqs".into());
    }
    Ok(())
}

pub(super) fn assistant_attempt(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_u64(&event.data, "turn")?;
    require_u64(&event.data, "step")?;
    let stream = event
        .data
        .get("stream")
        .ok_or("assistant/attempt lacks stream")?;
    crate::session::assistant_stream::validate_assistant_stream(stream)?;
    Ok(())
}

pub(super) fn tool_result(event: &SessionEvent, version: u32) -> Result<(), String> {
    let message = require_object(&event.data, "message")?;
    if version >= 4 {
        let source = require_object(&event.data["message"], "source")?;
        if message
            .get("id")
            .and_then(|v| v.as_str())
            .is_none_or(str::is_empty)
            || message.get("role").and_then(|v| v.as_str()) != Some("tool")
            || source.get("kind").and_then(|v| v.as_str()) != Some("tool")
            || message
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .is_none_or(str::is_empty)
            || message.get("toolCallId") != source.get("callId")
        {
            return Err("v4 tool/result requires a matching first-class tool message".into());
        }
        require_content_array(message)?;
        validate_v4_blocks(message, false)?;
        if message["content"].as_array().is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block.get("type").and_then(|v| v.as_str()) == Some("tool-result"))
        }) {
            return Err("v4 tool/result rejects a retired wrapper".into());
        }
        if message.get("isError").is_some_and(|v| !v.is_boolean())
            || (event.data.get("error").is_some()
                && message.get("isError").and_then(|v| v.as_bool()) != Some(true))
        {
            return Err("v4 tool/result has contradictory error metadata".into());
        }
        require_u64(&event.data, "turn")?;
        require_u64(&event.data, "step")?;
        return Ok(());
    }
    let content = message
        .get("content")
        .and_then(|value| value.as_array())
        .ok_or("tool/result content must be an array")?;
    let first = content
        .first()
        .ok_or("tool/result content must not be empty")?;
    if first.get("toolCallId").and_then(|v| v.as_str()).is_none() {
        return Err("tool/result block lacks toolCallId".into());
    }
    let first = first
        .as_object()
        .ok_or("tool/result block must be an object")?;
    // W5 adds descriptor-only images to the nested tool-result
    // content. Apply the same typed-block/ref validation as ordinary
    // messages so malformed producers cannot create a durable image
    // authority that the adapter later interprets differently.
    require_content_array(first)?;
    if first
        .get("isError")
        .and_then(|value| value.as_bool())
        .is_none()
    {
        return Err("tool/result block lacks boolean isError".into());
    }
    require_u64(&event.data, "turn")?;
    require_u64(&event.data, "step")?;
    // Canonical v3: `data.error` is diagnostic metadata that must agree
    // with the single outcome block — contradictions refuse, never repair
    // (v2-to-v3 README, "Canonical envelopes and tool errors").
    if version >= 3 && event.data.get("error").is_some() {
        let contradictory = content.len() != 1
            || first.get("type").and_then(|v| v.as_str()) != Some("tool-result")
            || first.get("isError").and_then(|v| v.as_bool()) != Some(true);
        if contradictory {
            return Err("tool/result carries error metadata for a non-error result".into());
        }
    }
    Ok(())
}

pub(super) fn tool_call(event: &SessionEvent, _version: u32) -> Result<(), String> {
    for field in ["callId", "name", "arguments"] {
        if !event.data.is_object() || event.data.get(field).is_none() {
            return Err(format!("tool/call lacks `{field}`"));
        }
    }
    require_u64(&event.data, "turn")?;
    require_u64(&event.data, "step")?;
    Ok(())
}

pub(super) fn assistant_chunk(event: &SessionEvent, _version: u32) -> Result<(), String> {
    let chunk = require_object(&event.data, "chunk")?;
    if chunk.get("type").and_then(|v| v.as_str()).is_none() {
        return Err("chunk lacks a type discriminator".into());
    }
    require_u64(&event.data, "turn")?;
    require_u64(&event.data, "step")?;
    Ok(())
}

pub(super) fn todo(event: &SessionEvent, _version: u32) -> Result<(), String> {
    let todos = event
        .data
        .get("todos")
        .and_then(|value| value.as_array())
        .ok_or("todo/write todos must be an array")?;
    for todo in todos {
        if todo.get("content").and_then(|v| v.as_str()).is_none()
            || todo.get("status").and_then(|v| v.as_str()).is_none()
        {
            return Err("todo entry lacks content/status".into());
        }
    }
    Ok(())
}

pub(super) fn goal(event: &SessionEvent, _version: u32) -> Result<(), String> {
    crate::goal::validate_change_payload(&event.data)
}

pub(super) fn descriptor(event: &SessionEvent, _version: u32) -> Result<(), String> {
    crate::subagent::validate_descriptor(&event.data)
}

pub(super) fn subagent(event: &SessionEvent, _version: u32) -> Result<(), String> {
    crate::subagent::validate_lifecycle(&event.data)
}

pub(super) fn compaction(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_str(&event.data, "compactionId")?;
    Ok(())
}

pub(super) fn summary(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_str(&event.data, "compactionId")?;
    let shadowed = event
        .data
        .get("shadowedRange")
        .and_then(serde_json::Value::as_object)
        .ok_or("`shadowedRange` must be an object")?;
    for field in ["start", "end"] {
        if shadowed
            .get(field)
            .and_then(serde_json::Value::as_u64)
            .is_none()
        {
            return Err(format!(
                "shadowedRange.{field} must be a non-negative integer"
            ));
        }
    }
    Ok(())
}

pub(super) fn title(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_str(&event.data, "title")?;
    Ok(())
}

pub(super) fn sandbox(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_str(&event.data, "mode")?;
    Ok(())
}

pub(super) fn plan(event: &SessionEvent, _version: u32) -> Result<(), String> {
    let active = event
        .data
        .get("active")
        .and_then(serde_json::Value::as_bool)
        .ok_or("plan/mode active must be a boolean")?;
    match event.data.get("approved") {
        None => Ok(()),
        Some(_) if active => Err("plan/mode approved is valid only when active=false".into()),
        Some(approved) => {
            let approved = approved
                .as_object()
                .ok_or("plan/mode approved must be an object")?;
            let text = approved
                .get("text")
                .and_then(serde_json::Value::as_str)
                .ok_or("plan/mode approved.text must be a string")?;
            crate::plan_mode::validate_plan_text(text)?;
            let digest = approved
                .get("digest")
                .and_then(serde_json::Value::as_str)
                .ok_or("plan/mode approved.digest must be a string")?;
            if digest != crate::plan_mode::plan_digest(text) {
                return Err("plan/mode approved.digest does not match approved.text".into());
            }
            Ok(())
        }
    }
}

pub(super) fn approval(event: &SessionEvent, _version: u32) -> Result<(), String> {
    require_str(&event.data, "id")?;
    if event.event_type == "approval/decided"
        && !matches!(
            event.data.get("outcome").and_then(|v| v.as_str()),
            Some("allowed-once" | "rejected" | "cancelled" | "unavailable")
        )
    {
        return Err("approval/decided outcome is not in the vocabulary".into());
    }
    Ok(())
}

pub(super) fn header(event: &SessionEvent, version: u32) -> Result<(), String> {
    let data = require_object(&event.data, "header")?;
    if version >= 4 {
        crate::plugins::services::validate_runtime_header(data)?;
    }
    if !matches!(
        event.data.get("reason").and_then(|value| value.as_str()),
        Some("initial" | "resume" | "change" | "series")
    ) {
        return Err("request/header reason is not in the vocabulary".into());
    }
    if event
        .data
        .get("startsSeries")
        .is_some_and(|value| value.as_bool() != Some(true))
    {
        return Err("request/header startsSeries must be true when present".into());
    }
    // Canonical v3 (native admission): the system prompt lives in the
    // message history, so every retired `header.system` refuses — even
    // empty — and the two empty header optionals must be omitted.
    if version >= 3 {
        if data.contains_key("system") {
            return Err("format v3 request/header rejects retired header.system".into());
        }
        if data
            .get("tools")
            .and_then(serde_json::Value::as_array)
            .is_some_and(std::vec::Vec::is_empty)
        {
            return Err("format v3 request/header must omit empty header.tools".into());
        }
        if data
            .get("adapterDefaults")
            .and_then(serde_json::Value::as_object)
            .is_some_and(serde_json::Map::is_empty)
        {
            return Err("format v3 request/header must omit empty header.adapterDefaults".into());
        }
    }
    Ok(())
}

fn require_object<'a>(
    value: &'a serde_json::Value,
    key: &str,
) -> Result<&'a serde_json::Map<String, serde_json::Value>, String> {
    value
        .get(key)
        .and_then(|value| value.as_object())
        .ok_or_else(|| format!("`{key}` must be an object"))
}

fn require_u64(value: &serde_json::Value, key: &str) -> Result<u64, String> {
    value
        .get(key)
        .and_then(|value| value.as_u64())
        .ok_or_else(|| format!("`{key}` must be a non-negative integer"))
}

fn require_str(value: &serde_json::Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("`{key}` must be a string"))
}

fn require_message(
    data: &serde_json::Value,
) -> Result<&serde_json::Map<String, serde_json::Value>, String> {
    let message_fields = data
        .as_object()
        .ok_or("payload must be an object (the message is the payload)")?;
    if message_fields
        .get("role")
        .and_then(|v| v.as_str())
        .is_none()
    {
        return Err("message lacks role".into());
    }
    require_content_blocks(message_fields)?;
    Ok(message_fields)
}

fn require_content_blocks(
    container: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    let content = require_content_array(container)?;
    if content.is_empty() {
        return Err("content must not be empty".into());
    }
    Ok(())
}

/// `content` must be an array of typed blocks; emptiness allowed only
/// where the caller permits it.
fn require_content_array(
    container: &serde_json::Map<String, serde_json::Value>,
) -> Result<&Vec<serde_json::Value>, String> {
    let content = container
        .get("content")
        .and_then(|value| value.as_array())
        .ok_or("content must be an array of blocks")?;
    for block in content {
        if block.get("type").and_then(|value| value.as_str()).is_none() {
            return Err("content block lacks a type".into());
        }
        // image part 的引用不变量：mediaType 非空 + **attachmentId**
        // 非空（INV-MM2-6：journal 图块 ref-only，path 不再持久化——
        // MM-1 桥接期的旧事件带 path，但那是既有日志，不进本校验）。
        // 缺 id 的图片 part 会在回放侧静默变成空气。
        if block.get("type").and_then(|value| value.as_str()) == Some("image")
            && (block
                .get("attachmentId")
                .and_then(|value| value.as_str())
                .is_none_or(str::is_empty)
                || block
                    .get("mediaType")
                    .and_then(|value| value.as_str())
                    .is_none_or(str::is_empty))
        {
            return Err("image content block needs non-empty attachmentId and mediaType".into());
        }
        // MM-1A 元数据不变量：attachmentId/宽高/字节是可选的耐久事实，
        // 一旦出现必须类型正确（attachmentId 非空字符串，数值非负），
        // 否则回放侧会静默把坏元数据当 0/派生值吞掉。
        if block.get("type").and_then(|value| value.as_str()) == Some("image")
            && let Some(id) = block.get("attachmentId")
            && id.as_str().is_none_or(str::is_empty)
        {
            return Err("image attachmentId must be a non-empty string".into());
        }
        if block.get("type").and_then(|value| value.as_str()) == Some("image") {
            for field in [
                "width",
                "height",
                "bytes",
                "originalWidth",
                "originalHeight",
            ] {
                if let Some(value) = block.get(field)
                    && value.as_u64().is_none()
                {
                    return Err(format!("image {field} must be a non-negative integer"));
                }
            }
        }
    }
    Ok(content)
}

/// MM-1A 幂等元数据校验：`clientMessageId`/`requestDigest` 可选，出现
/// 时必须是有界非空字符串（幂等键无界会让 receipts 投影被恶意/事故
/// 载荷撑爆）。有键无 digest 合法（合成回执场景）；digest 的精确形状
///（64 hex）不在此强校——版本演进留余地，长度仍需有界。
fn require_admission_metadata(data: &serde_json::Value) -> Result<(), String> {
    let Some(fields) = data.as_object() else {
        return Ok(());
    };
    for (field, bound) in [("clientMessageId", 256), ("requestDigest", 128)] {
        if let Some(value) = fields.get(field) {
            let text = value
                .as_str()
                .filter(|text| !text.is_empty() && text.len() <= bound)
                .ok_or_else(|| {
                    format!("{field} must be a non-empty string of at most {bound} bytes")
                })?;
            if text.chars().any(char::is_whitespace) {
                return Err(format!("{field} must not contain whitespace"));
            }
        }
    }
    Ok(())
}

pub(super) fn task(event: &SessionEvent, _version: u32) -> Result<(), String> {
    crate::task::decode_change(&event.data).map(|_| ())
}

pub(super) fn plan_document(event: &SessionEvent, _version: u32) -> Result<(), String> {
    if event.ignorable != Some(true) {
        return Err("CLAT plan extensions must be ignorable".into());
    }
    crate::plan_mode::documents::decode(&event.data).map(|_| ())
}

/// 校验 `clat/model-failover` 载荷：必须 `ignorable: true`，且全部字段有界、原因码受白名单约束。
pub(super) fn model_failover(event: &SessionEvent, _version: u32) -> Result<(), String> {
    if event.ignorable != Some(true) {
        return Err("clat/model-failover must be ignorable".into());
    }
    validate_model_failover_data(&event.data)
}

pub(crate) fn validate_model_failover_data(data: &serde_json::Value) -> Result<(), String> {
    let obj = data
        .as_object()
        .ok_or_else(|| "clat/model-failover payload must be an object".to_owned())?;
    if obj.get("version").and_then(|v| v.as_u64()) != Some(1) {
        return Err("clat/model-failover version must be 1".into());
    }
    for num_field in ["turn", "attempt"] {
        if obj
            .get(num_field)
            .and_then(|v| v.as_u64())
            .is_none_or(|n| n == 0)
        {
            return Err(format!("clat/model-failover {num_field} must be >= 1"));
        }
    }
    for text_field in ["fromModel", "toModel"] {
        let valid = obj
            .get(text_field)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty() && s.len() <= 256);
        if !valid {
            return Err(format!(
                "clat/model-failover {text_field} must be a non-empty string <= 256 bytes"
            ));
        }
    }
    let reason = obj.get("reasonKind").and_then(|v| v.as_str());
    if !matches!(
        reason,
        Some("transport" | "server" | "rate_limited" | "quota_exhausted" | "circuit_open")
    ) {
        return Err("clat/model-failover reasonKind is invalid".into());
    }
    if let Some(skipped) = obj.get("skipped") {
        let items = skipped
            .as_array()
            .ok_or_else(|| "clat/model-failover skipped must be an array".to_owned())?;
        if items.len() > 32 {
            return Err("clat/model-failover skipped exceeds 32 entries".into());
        }
        for entry in items {
            let entry_obj = entry
                .as_object()
                .ok_or_else(|| "clat/model-failover skipped entry must be an object".to_owned())?;
            for key in ["model", "reason"] {
                let valid = entry_obj
                    .get(key)
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.is_empty() && s.len() <= 128);
                if !valid {
                    return Err(format!(
                        "clat/model-failover skipped.{key} must be a non-empty string <= 128 bytes"
                    ));
                }
            }
        }
    }
    Ok(())
}
