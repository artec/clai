//! 极简只读回查工具 `tool_output_search`：按词 BM25 检索被护盾卸载的原始工具输出，无命中退化为顺序整块分页。

use super::bm25::{
    MAX_BM25_BYTES, MAX_BM25_CHUNKS, TextChunk, chunk_lines, linear_keyword_match, rank_chunks,
    tokenize,
};
use super::{CHUNK_MAX_BYTES, TOOL_NAME};
use crate::session::use_cases::SessionService;
use crate::{CancelToken, Project, Tool, ToolCapability, ToolDefinition, ToolEffect, ToolError};
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_QUERY_BYTES: usize = 256;
pub(super) const MAX_REPLY_BYTES: usize = 4096;
const MAX_CHUNKS_PER_PAGE: usize = 6;
const MAX_REDACT_DEPTH: usize = 12;

pub(super) struct ToolOutputSearchTool {
    pub(super) sessions: Arc<SessionService>,
}

struct ParsedArgs<'a> {
    event_seq: u64,
    query: &'a str,
    offset: usize,
    session_id: Option<&'a str>,
}

impl ToolOutputSearchTool {
    fn run(&self, args: &Value, cancel: &CancelToken) -> Result<Value, ToolError> {
        if cancel.is_cancelled() {
            return Err(ToolError::new("tool_output_search cancelled"));
        }
        let parsed = parse_args(args)?;
        let (active_id, orig_seq, result) = self
            .sessions
            .archived_tool_result_for_session(parsed.session_id, parsed.event_seq)
            .map_err(ToolError::new)?
            .ok_or_else(|| {
                ToolError::new(format!(
                    "no archived tool result available for event_seq {}",
                    parsed.event_seq
                ))
            })?;
        let raw_text = extract_redacted_text(&result.output);
        if cancel.is_cancelled() {
            return Err(ToolError::new("tool_output_search cancelled"));
        }
        let total_bytes = raw_text.len();
        let total_lines = raw_text.split('\n').count();
        let chunks = chunk_lines(&raw_text, CHUNK_MAX_BYTES);
        let (mode, ordered) = select_order(&chunks, parsed.query, total_bytes, cancel)?;
        if parsed.offset > ordered.len() {
            return Err(ToolError::new("`offset` is past the end of matched chunks"));
        }
        let mut reply = json!({
            "event_seq": orig_seq,
            "session_id": active_id.as_str(),
            "tool_name": result.tool_name,
            "mode": mode,
            "total_bytes": total_bytes,
            "total_lines": total_lines,
            "total_chunks": chunks.len(),
            "matched_chunks": ordered.len(),
            "offset": parsed.offset,
            "next_offset": ordered.len().max(9999),
            "chunks": [],
        });
        let base_bytes = serde_json::to_string(&reply).map_or(256, |s| s.len());
        let (items, next_offset) = build_page(&chunks, &ordered, parsed.offset, base_bytes);
        reply["next_offset"] = json!(next_offset);
        reply["chunks"] = Value::Array(items);
        Ok(reply)
    }
}

fn parse_args(args: &Value) -> Result<ParsedArgs<'_>, ToolError> {
    let obj = args
        .as_object()
        .ok_or_else(|| ToolError::new("tool_output_search requires a JSON object"))?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "event_seq" | "query" | "offset" | "session_id") {
            return Err(ToolError::new(format!("unknown argument `{key}`")));
        }
    }
    let event_seq = obj
        .get("event_seq")
        .and_then(Value::as_u64)
        .ok_or_else(|| ToolError::new("tool_output_search requires integer `event_seq`"))?;
    let session_id = match obj.get("session_id") {
        None => None,
        Some(v) => {
            let s = v
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolError::new("`session_id` must be a non-empty string"))?;
            Some(s)
        }
    };
    let query = match obj.get("query") {
        None => "",
        Some(v) => v
            .as_str()
            .ok_or_else(|| ToolError::new("`query` must be a string"))?
            .trim(),
    };
    if query.len() > MAX_QUERY_BYTES {
        return Err(ToolError::new("`query` exceeds 256 bytes"));
    }
    let raw_offset = match obj.get("offset") {
        None => 0u64,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| ToolError::new("`offset` must be a non-negative integer"))?,
    };
    let offset =
        usize::try_from(raw_offset).map_err(|_| ToolError::new("`offset` is out of range"))?;
    Ok(ParsedArgs {
        event_seq,
        query,
        offset,
        session_id,
    })
}

fn select_order(
    chunks: &[TextChunk],
    query: &str,
    total_bytes: usize,
    cancel: &CancelToken,
) -> Result<(&'static str, Vec<usize>), ToolError> {
    if cancel.is_cancelled() {
        return Err(ToolError::new("tool_output_search cancelled"));
    }
    if !query.is_empty() {
        let terms = tokenize(query);
        if !terms.is_empty() {
            if total_bytes > MAX_BM25_BYTES || chunks.len() > MAX_BM25_CHUNKS {
                let matched = linear_keyword_match(chunks, &terms, cancel);
                if cancel.is_cancelled() {
                    return Err(ToolError::new("tool_output_search cancelled"));
                }
                if !matched.is_empty() {
                    return Ok(("bm25", matched));
                }
            } else {
                let ranked = rank_chunks(chunks, &terms, false, cancel);
                if cancel.is_cancelled() {
                    return Err(ToolError::new("tool_output_search cancelled"));
                }
                if !ranked.is_empty() {
                    return Ok(("bm25", ranked.into_iter().map(|(i, _)| i).collect()));
                }
            }
        }
    }
    // H9 退化策略：空 query 或无词命中时退化为顺序整块浏览，绝不返回死胡同。
    Ok(("sequential", (0..chunks.len()).collect()))
}

/// 按真实序列化 JSON 字节数装页，防止引号/反斜杠/控制字符转义膨胀突破 `MAX_REPLY_BYTES`。
fn build_page(
    chunks: &[TextChunk],
    ordered: &[usize],
    offset: usize,
    base_bytes: usize,
) -> (Vec<Value>, Option<usize>) {
    let mut items = Vec::new();
    let mut used = base_bytes;
    for &idx in ordered.iter().skip(offset).take(MAX_CHUNKS_PER_PAGE) {
        let chunk = &chunks[idx];
        let sep = usize::from(!items.is_empty());
        let candidate = chunk_item(chunk, &chunk.text);
        let item_bytes = serde_json::to_string(&candidate).map_or(usize::MAX, |s| s.len());
        if used.saturating_add(sep).saturating_add(item_bytes) <= MAX_REPLY_BYTES {
            used += sep + item_bytes;
            items.push(candidate);
            continue;
        }
        if items.is_empty() {
            let budget = MAX_REPLY_BYTES.saturating_sub(used);
            items.push(fit_single_chunk(chunk, budget));
        }
        break;
    }
    let next = offset + items.len();
    let next_offset = (next < ordered.len()).then_some(next);
    (items, next_offset)
}

fn chunk_item(chunk: &TextChunk, text: &str) -> Value {
    json!({
        "chunk_index": chunk.index,
        "start_line": chunk.start_line,
        "end_line": chunk.end_line,
        "text": text,
    })
}

/// 在字符边界表上二分收敛首块在 JSON 转义后的实际字节数，保证哪怕全是转义字符也严格落在预算内。
fn fit_single_chunk(chunk: &TextChunk, max_item_bytes: usize) -> Value {
    let empty_item = chunk_item(chunk, "");
    let empty_len = serde_json::to_string(&empty_item).map_or(usize::MAX, |s| s.len());
    if empty_len >= max_item_bytes {
        return empty_item;
    }
    let boundaries: Vec<usize> = chunk
        .text
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(chunk.text.len()))
        .collect();
    let mut lo = 0usize;
    let mut hi = boundaries.len() - 1;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let prefix = &chunk.text[..boundaries[mid]];
        let len = serde_json::to_string(&chunk_item(chunk, prefix)).map_or(usize::MAX, |s| s.len());
        if len <= max_item_bytes {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chunk_item(chunk, &chunk.text[..boundaries[lo]])
}

/// 递归解析并脱敏内嵌 JSON 字符串（与 `session_query` 同口径），消除结构化工具结果中的凭证明文泄露。
fn extract_redacted_text(output: &Value) -> String {
    match output {
        Value::String(text) => {
            if let Some(parsed) = parse_embedded_json(text) {
                let redacted = redact_value(&parsed, 0);
                super::bm25::render_json_searchable(&redacted)
            } else {
                crate::redact::redact_secrets(text)
            }
        }
        other => {
            let redacted = redact_value(other, 0);
            super::bm25::render_json_searchable(&redacted)
        }
    }
}

fn parse_embedded_json(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .filter(|v| v.is_object() || v.is_array())
}

fn redact_value(value: &Value, depth: usize) -> Value {
    if depth >= MAX_REDACT_DEPTH {
        return match value {
            Value::String(s) => Value::String(crate::redact::redact_secrets(s)),
            other => other.clone(),
        };
    }
    match value {
        Value::String(text) => {
            if let Some(embedded) = parse_embedded_json(text) {
                let redacted = redact_value(&embedded, depth + 1);
                if redacted == embedded {
                    Value::String(text.clone())
                } else {
                    Value::String(serde_json::to_string(&redacted).unwrap_or_default())
                }
            } else {
                Value::String(crate::redact::redact_secrets(text))
            }
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    if crate::redact::credential_name(k) {
                        (k.clone(), json!("[REDACTED]"))
                    } else {
                        (k.clone(), redact_value(v, depth + 1))
                    }
                })
                .collect(),
        ),
        Value::Array(list) => Value::Array(
            list.iter()
                .map(|v| redact_value(v, depth + 1))
                .collect(),
        ),
        other => other.clone(),
    }
}

impl Tool for ToolOutputSearchTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: TOOL_NAME.into(),
            description: "Search or page through an archived full tool output in this session by event_seq. Pass `query` for BM25 keyword search or omit `query` to read sequential chunks with `offset`.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "event_seq": {"type": "integer", "minimum": 0},
                    "query": {"type": "string", "maxLength": MAX_QUERY_BYTES},
                    "offset": {"type": "integer", "minimum": 0},
                    "session_id": {"type": "string", "minLength": 1, "maxLength": 1024}
                },
                "required": ["event_seq"],
                "additionalProperties": false
            }),
            effect: ToolEffect::Read,
            strict: true,
        }
    }

    fn capability_metadata(&self) -> ToolCapability {
        ToolCapability::native(
            &["output", "search", "tool", "输出", "检索"],
            &["active-session"],
            &["event_seq"],
            "Read-only BM25 search over archived tool output in the current session.",
        )
    }

    fn invoke(
        &self,
        arguments: &Value,
        _project: &Project,
        cancel: &CancelToken,
    ) -> Result<Value, ToolError> {
        self.run(arguments, cancel)
    }
}
