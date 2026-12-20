//! 可插拔内置扩展插件 `builtin.output_shield`：执行后无损大输出卸载与意图感知 BM25 整块选择。
//!
//! 完整原文始终保存在会话 journal，插件仅在工具结果首次送给模型前生成精选整块视图并附带无损回查指针，
//! 卸载后核心零残留。

mod bm25;
mod tool;
#[cfg(test)]
mod tests;

use crate::plugin::{
    DisposeError, Plugin, PluginContext, PluginDescriptor, PluginError, PluginId, ScopeKind,
};
use crate::plugins::services::{
    SESSION_SERVICE, SESSION_SERVICE_ID, ShieldInput, TOOL_OUTPUT_SHIELD_SERVICE,
    TOOL_OUTPUT_SHIELD_SERVICE_ID, TOOL_SERVICE, TOOL_SERVICE_ID, ToolOutputShield,
};
use crate::session::use_cases::SessionService;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) const PLUGIN_ID: PluginId = PluginId::new("builtin.output_shield");
pub(crate) const TOOL_NAME: &str = "tool_output_search";
pub(super) const SHIELD_TRIGGER_BYTES: usize = 8192;
pub(super) const SHIELD_RETURN_BYTES: usize = 3072;
pub(super) const SHIELD_ERROR_RETURN_BYTES: usize = 4096;
pub(super) const CHUNK_MAX_BYTES: usize = 1024;
pub(super) const SHIELD_MARKER: &str = "[output-shield]";

const DESCRIPTOR: PluginDescriptor = PluginDescriptor {
    id: PLUGIN_ID,
    scope: ScopeKind::TrustedProject,
    provides: &[TOOL_OUTPUT_SHIELD_SERVICE_ID],
    requires: &[SESSION_SERVICE_ID, TOOL_SERVICE_ID],
    optional: &[],
};

/// 契约保护名单：携带分页游标、工作流控制语义或自身为回查工具的输出一律原样放行。
const EXEMPT_TOOLS: &[&str] = &[
    "read_file",
    "search",
    "list_files",
    "job_output",
    TOOL_NAME,
    "session_event_read",
    "session_search",
    "session_event_search",
    "update_goal",
    "todo_write",
    "ask_user",
    "propose_goal",
    "update_plan",
    "exit_plan_mode",
    "request_plan_mode",
    "test_discrimination",
    "verify_observation",
];

/// 动态游标键名：任意 JSON 工具输出携带非空分页游标时 fail-closed 原样放行。
const CURSOR_KEYS: &[&str] = &[
    "next_cursor",
    "next_offset",
    "cursor",
    "next_seq",
    "continuation_token",
];

pub(crate) struct OutputShieldPlugin;

impl Plugin for OutputShieldPlugin {
    fn descriptor(&self) -> &'static PluginDescriptor {
        &DESCRIPTOR
    }

    fn mount(&self, context: &mut PluginContext<'_>) -> Result<(), PluginError> {
        #[cfg(test)]
        crate::test_support::execution_observation::record("compaction.output_shield.create");
        let sessions = context
            .require(SESSION_SERVICE)
            .map_err(|error| PluginError::new(error.to_string()))?;
        let tools = context
            .require(TOOL_SERVICE)
            .map_err(|error| PluginError::new(error.to_string()))?;
        let lease = tools
            .register(
                context.owner(),
                Arc::new(tool::ToolOutputSearchTool { sessions }),
            )
            .map_err(|error| PluginError::new(error.to_string()))?;
        context.defer(move || {
            lease
                .revoke()
                .map_err(|error| DisposeError::new(error.to_string()))
        });
        let shield: Arc<dyn ToolOutputShield> = Arc::new(DefaultOutputShield);
        context
            .provide(TOOL_OUTPUT_SHIELD_SERVICE, shield)
            .map_err(|error| PluginError::new(error.to_string()))
    }
}

/// 为独立目标运行时（后台任务）生成绑定其自有 `SessionService` 的 `tool_output_search` 工具实例。
pub(crate) fn execution_tool(sessions: Arc<SessionService>) -> Arc<dyn crate::Tool> {
    Arc::new(tool::ToolOutputSearchTool { sessions })
}

struct DefaultOutputShield;

impl ToolOutputShield for DefaultOutputShield {
    fn min_trigger_bytes(&self) -> usize {
        SHIELD_TRIGGER_BYTES
    }

    fn shield(&self, input: &ShieldInput<'_>) -> Option<Vec<Value>> {
        if input.already_replaced
            || input.cancel.is_cancelled()
            || EXEMPT_TOOLS.contains(&input.tool_name)
            || input.blocks.is_empty()
        {
            return None;
        }
        // 仅拦截纯文本块（含图片、音频或未知媒体块一律 fail-closed 原样放行）。
        if !input
            .blocks
            .iter()
            .all(|block| block["type"] == "text" && block["text"].as_str().is_some())
        {
            return None;
        }
        let combined = join_text_blocks(input.blocks);
        let original_bytes = combined.len();
        if original_bytes <= SHIELD_TRIGGER_BYTES || has_pagination_cursor(&combined) {
            return None;
        }
        let cap = if input.is_error {
            SHIELD_ERROR_RETURN_BYTES
        } else {
            SHIELD_RETURN_BYTES
        };
        if original_bytes > bm25::MAX_BM25_BYTES {
            return shield_oversized(input, &combined, original_bytes, cap);
        }
        let searchable = bm25::extract_searchable_text(&combined);
        let chunks = bm25::chunk_lines(&searchable, CHUNK_MAX_BYTES);
        if chunks.len() <= 1 {
            return None;
        }
        let total_lines = searchable.split('\n').count();
        let terms = bm25::extract_intent_terms(
            input.tool_name,
            input.call_arguments,
            input.recent_user_text,
        );
        let ranked = bm25::rank_chunks(&chunks, &terms, input.is_error, input.cancel);
        if input.cancel.is_cancelled() {
            return None;
        }
        let header = build_header(input, original_bytes, Some(total_lines));
        let footer = build_footer(input, original_bytes, Some(total_lines), Some(chunks.len()));
        let body_budget = cap.saturating_sub(header.len() + footer.len() + 2);
        if body_budget < 256 {
            return None;
        }
        let (picked, body) = bm25::select_and_render(&chunks, &ranked, body_budget);
        if picked.len() >= chunks.len() {
            return None;
        }
        let replaced = format!("{header}\n{body}\n{footer}");
        if replaced.len() >= original_bytes || replaced.len() > cap {
            return None;
        }
        Some(vec![json!({"type": "text", "text": replaced})])
    }
}

fn shield_oversized(
    input: &ShieldInput<'_>,
    combined: &str,
    original_bytes: usize,
    cap: usize,
) -> Option<Vec<Value>> {
    let header = build_header(input, original_bytes, None);
    let footer = build_footer(input, original_bytes, None, None);
    let body_budget = cap.saturating_sub(header.len() + footer.len() + 2);
    if body_budget < 256 {
        return None;
    }
    let body = bm25::fast_head_tail_render(combined, body_budget);
    let replaced = format!("{header}\n{body}\n{footer}");
    if replaced.len() >= original_bytes || replaced.len() > cap {
        return None;
    }
    Some(vec![json!({"type": "text", "text": replaced})])
}

fn join_text_blocks(blocks: &[Value]) -> String {
    let mut out = String::new();
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if let Some(text) = block["text"].as_str() {
            out.push_str(text);
        }
    }
    out
}

/// 检测顶层 JSON 对象是否携带非空分页游标，避免破坏任意工具（含第三方 MCP）的续读契约。
fn has_pagination_cursor(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || trimmed.len() > bm25::MAX_BM25_BYTES {
        return false;
    }
    if !CURSOR_KEYS.iter().any(|key| trimmed.contains(key)) {
        return false;
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) else {
        return false;
    };
    CURSOR_KEYS.iter().any(|key| match map.get(*key) {
        Some(Value::Null) | None => false,
        Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    })
}

fn build_header(input: &ShieldInput<'_>, bytes: usize, lines: Option<usize>) -> String {
    let tool = if input.tool_name.is_empty() {
        "tool"
    } else {
        input.tool_name
    };
    let mut head = match lines {
        Some(lines) => format!("{SHIELD_MARKER} {tool} output ({bytes} B, {lines} lines)"),
        None => format!("{SHIELD_MARKER} {tool} output ({bytes} B, oversized)"),
    };
    if !input.recorded_facts.is_empty() {
        let facts = Value::Object(input.recorded_facts.clone());
        let facts_str = facts.to_string();
        if facts_str.len() <= 512 {
            head.push_str(&format!("; recorded fields: {facts_str}"));
        }
    }
    head
}

fn build_footer(
    input: &ShieldInput<'_>,
    bytes: usize,
    lines: Option<usize>,
    total_chunks: Option<usize>,
) -> String {
    let stats = match (lines, total_chunks) {
        (Some(lines), Some(chunks)) => format!("{bytes} B, {lines} lines, {chunks} chunks"),
        _ => format!("{bytes} B"),
    };
    format!(
        "{SHIELD_MARKER} Full output archived ({stats}). Call {TOOL_NAME} with {{\"event_seq\":{},\"query\":\"<keywords>\"}} to search omitted lines, or omit query and pass offset to page (session_id: {}).",
        input.event_seq, input.session_id
    )
}
