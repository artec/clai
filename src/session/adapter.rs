//! Surface → CLAT `ModelItem` adapter (plan §11.1): the provider request
//! history is built exclusively from the surface projection; log-only
//! events never reach the model.

use crate::model::{ModelCapabilities, ModelItem};
use crate::session::event::SessionEvent;
use crate::session::surface::Surface;
use serde_json::Value;

/// 能力驱动的历史投影结果（PR-08）：
/// - `Head + Full` 路由与既有 `surface_to_model_items_with_seq` 完全等价；
/// - `InHistory` 路由冻结首条 `system/message` 为受保护头，后续系统变更按时间线追加为历史消息；
/// - `AdditionOnly` 路由记录 `developer/message` 中的增量工具新增与移除重置信号。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct InHistoryProjection {
    pub protected_system_head: Option<String>,
    pub items: Vec<(u64, ModelItem)>,
    pub in_history_system_updates: Vec<(u64, String)>,
    pub added_tools: Vec<String>,
    pub tool_set_reset: bool,
}

/// Build the provider-neutral conversation from surface nodes in order.
/// Tool calls ride inside assistant messages (DSH shape) and are unpacked
/// into CLAT's paired `ToolCall` items after their assistant item.
pub(crate) fn surface_to_model_items(
    events: &[SessionEvent],
    surface: &Surface,
) -> Result<Vec<ModelItem>, String> {
    Ok(surface_to_model_items_with_seq(events, surface)?
        .into_iter()
        .map(|(_, item)| item)
        .collect())
}

pub(crate) fn surface_to_model_items_with_seq(
    events: &[SessionEvent],
    surface: &Surface,
) -> Result<Vec<(u64, ModelItem)>, String> {
    let mut items = Vec::new();
    for seq in &surface.nodes {
        let event = events
            .get(*seq as usize)
            .ok_or_else(|| format!("surface node {seq} has no event"))?;
        let data = surface.messages.get(seq).unwrap_or(&event.data);
        match event.event_type.as_str() {
            // These snapshots are host-owned. Preserve their journal events and
            // transcript, but rebuild current authority before dispatch.
            "user/message" if is_foreign_context(data) => {}
            "user/message" => {
                items.push((
                    *seq,
                    ModelItem::User {
                        content: content_parts(&data["content"]),
                    },
                ));
            }
            "assistant/message" => append_assistant_items(&mut items, *seq, &data["message"])?,
            "tool/result" => items.push((*seq, model_tool_result(data)?)),
            "system/message" => {
                // The protected system head is a surface node for surface
                // math (protected-head shadowing, resume state) but never a
                // conversation item: CLAT feeds the prompt through the
                // request's instructions, so mapping it here would duplicate
                // it in every provider call (and compaction must not shadow
                // the head — excluded nodes can never enter a cut).
            }
            "developer/message" => {
                // CLAT preserves developer history but does not implement
                // deferred tool-schema mutation in provider requests.
            }
            other => return Err(format!("surface node {seq} has unexpected type `{other}`")),
        }
    }
    Ok(items)
}

/// 按 L3 路由能力投影 surface 节点：
/// 仅在声明 `SystemPromptUpdateMode::InHistory` 或 `ToolUpdateMode::AdditionOnly`
/// 时启用历史内系统/工具增量投影；否则与 `surface_to_model_items_with_seq` 逐项一致。
pub(crate) fn surface_to_model_items_for_capabilities(
    events: &[SessionEvent],
    surface: &Surface,
    capabilities: &ModelCapabilities,
) -> Result<InHistoryProjection, String> {
    let in_history = capabilities.supports_in_history_system_updates();
    let addition_only = capabilities.supports_addition_only_tools();
    if !in_history && !addition_only {
        return Ok(InHistoryProjection {
            items: surface_to_model_items_with_seq(events, surface)?,
            ..InHistoryProjection::default()
        });
    }
    let mut projection = InHistoryProjection::default();
    for seq in &surface.nodes {
        let event = events
            .get(*seq as usize)
            .ok_or_else(|| format!("surface node {seq} has no event"))?;
        let data = surface.messages.get(seq).unwrap_or(&event.data);
        match event.event_type.as_str() {
            "user/message" if is_foreign_context(data) => {}
            "user/message" => {
                projection.items.push((
                    *seq,
                    ModelItem::User {
                        content: content_parts(&data["content"]),
                    },
                ));
            }
            "assistant/message" => {
                append_assistant_items(&mut projection.items, *seq, &data["message"])?;
            }
            "tool/result" => projection.items.push((*seq, model_tool_result(data)?)),
            "system/message" if in_history => {
                apply_in_history_system_message(&mut projection, *seq, data);
            }
            "system/message" => {}
            "developer/message" if addition_only => {
                apply_developer_tool_update(&mut projection, *seq, data);
            }
            "developer/message" => {}
            other => return Err(format!("surface node {seq} has unexpected type `{other}`")),
        }
    }
    Ok(projection)
}

fn extract_system_message_text(data: &Value) -> String {
    let content = data
        .pointer("/message/content")
        .or_else(|| data.get("content"));
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(blocks @ Value::Array(_)) => content_text(blocks),
        _ => String::new(),
    }
}

fn apply_in_history_system_message(projection: &mut InHistoryProjection, seq: u64, data: &Value) {
    let text = extract_system_message_text(data);
    if text.trim().is_empty() {
        return;
    }
    if projection.protected_system_head.is_none() {
        projection.protected_system_head = Some(text);
    } else {
        projection
            .in_history_system_updates
            .push((seq, text.clone()));
        projection.items.push((
            seq,
            ModelItem::user_text(format!("<system-update>\n{text}\n</system-update>")),
        ));
    }
}

fn apply_developer_tool_update(projection: &mut InHistoryProjection, seq: u64, data: &Value) {
    let Some(blocks) = data.pointer("/message/content").and_then(Value::as_array) else {
        return;
    };
    let mut newly_added = Vec::new();
    for block in blocks {
        let kind = block.get("type").and_then(Value::as_str);
        let tool_name = block.get("toolName").and_then(Value::as_str).unwrap_or("");
        match kind {
            Some("tool-addition") if !tool_name.is_empty() => {
                if !projection.added_tools.iter().any(|name| name == tool_name) {
                    projection.added_tools.push(tool_name.to_owned());
                }
                newly_added.push(tool_name.to_owned());
            }
            Some("tool-removal") if !tool_name.is_empty() => {
                projection.tool_set_reset = true;
                projection.added_tools.clear();
            }
            _ => {}
        }
    }
    if !newly_added.is_empty() {
        projection.items.push((
            seq,
            ModelItem::user_text(format!(
                "<tool-update action=\"addition\">{}</tool-update>",
                newly_added.join(", ")
            )),
        ));
    }
}

fn append_assistant_items(
    items: &mut Vec<(u64, ModelItem)>,
    seq: u64,
    message: &Value,
) -> Result<(), String> {
    let text = content_text(&message["content"]);
    let reasoning = reasoning_text(&message["content"]);
    let replay_state = replay_state(message);
    items.push((seq, ModelItem::assistant_with_reasoning(text, reasoning)));
    if let Some(replay_state) = replay_state {
        let provider = provider_of(message);
        for state in replay_states(replay_state) {
            items.push((
                seq,
                ModelItem::ProviderState(crate::model::ProviderState {
                    provider: provider.clone(),
                    data: state,
                }),
            ));
        }
    }
    if let Some(blocks) = message["content"].as_array() {
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("tool-call") {
                items.push((
                    seq,
                    ModelItem::ToolCall(crate::tool::ToolCall {
                        id: block
                            .get("id")
                            .and_then(Value::as_str)
                            .ok_or("tool-call block without id")?
                            .to_owned(),
                        name: block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        arguments: serde_json::from_str(
                            block
                                .get("arguments")
                                .and_then(Value::as_str)
                                .unwrap_or("{}"),
                        )
                        .unwrap_or(serde_json::json!({})),
                    }),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn is_foreign_context(data: &Value) -> bool {
    matches!(
        data.pointer("/source/kind").and_then(Value::as_str),
        Some("runtime-context" | "agent-instructions")
    )
}

/// 沿单条 `tool/result` 替换链回溯至最初的 `Append` 事件序号。
pub(crate) fn original_tool_result_seq(
    events: &[SessionEvent],
    replacement_seq: u64,
) -> Option<u64> {
    let mut seq = replacement_seq;
    loop {
        let event = events.get(usize::try_from(seq).ok()?)?;
        if event.seq != seq
            || crate::session::catalog::replay_kind(&event.event_type)
                != crate::session::catalog::ReplayKind::ToolResult
        {
            return None;
        }
        match event.surface_op.as_ref() {
            Some(super::event::SurfaceOp::Replace { start, end })
                if start == end && *start < seq =>
            {
                seq = *start
            }
            Some(super::event::SurfaceOp::Append) => return Some(seq),
            _ => return None,
        }
    }
}

/// 在 `result_seq` 及之前事件中定位对应 `call_id` 的工具名（按同 `call_id` 出现序号对齐）。
pub(crate) fn resolve_tool_name(events: &[SessionEvent], result_seq: u64, call_id: &str) -> String {
    if call_id.is_empty() {
        return String::new();
    }
    let Ok(limit) = usize::try_from(result_seq) else {
        return String::new();
    };
    let end = (limit + 1).min(events.len());
    let mut matching_calls = Vec::new();
    let mut prior_results = 0usize;
    for event in &events[..end] {
        if event.event_type == "assistant/message"
            && let Some(blocks) = event.data["message"]["content"].as_array()
        {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("tool-call")
                    && block.get("id").and_then(Value::as_str) == Some(call_id)
                    && let Some(name) = block.get("name").and_then(Value::as_str)
                {
                    matching_calls.push(name);
                }
            }
        } else if event.seq < result_seq
            && event.event_type == "tool/result"
            && matches!(event.surface_op, Some(super::event::SurfaceOp::Append))
            && tool_result_call_id(&event.data) == Some(call_id)
        {
            prior_results += 1;
        }
    }
    matching_calls
        .get(prior_results)
        .or_else(|| matching_calls.last())
        .copied()
        .unwrap_or_default()
        .to_owned()
}

fn tool_result_call_id(data: &Value) -> Option<&str> {
    let message = &data["message"];
    let result = if message["role"] == "tool" {
        message
    } else {
        &message["content"][0]
    };
    result.get("toolCallId").and_then(Value::as_str)
}

pub(crate) fn original_tool_result(
    events: &[SessionEvent],
    replacement_seq: u64,
) -> Option<(u64, crate::tool::ToolResult)> {
    let seq = original_tool_result_seq(events, replacement_seq)?;
    let event = events.get(usize::try_from(seq).ok()?)?;
    match model_tool_result(&event.data).ok()? {
        ModelItem::ToolResult(mut result) => {
            if result.tool_name.is_empty() {
                result.tool_name = resolve_tool_name(events, seq, &result.call_id);
            }
            Some((seq, result))
        }
        _ => None,
    }
}

pub(crate) fn model_tool_result(data: &Value) -> Result<ModelItem, String> {
    let message = &data["message"];
    let result = if message["role"] == "tool" {
        message
    } else {
        &message["content"][0]
    };
    let blocks = content_blocks(&result["content"])
        .into_iter()
        .filter(|block| matches!(block, crate::message::ContentBlock::Image { .. }))
        .collect();
    let output_text = content_parts(&result["content"])
        .into_iter()
        .filter_map(|part| match part {
            crate::model::ContentPart::Text(text) => Some(text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let crop_summary = serde_json::from_str::<Value>(&output_text)
        .ok()
        .and_then(|v| {
            v.pointer("/crop/summary")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let mut image_parts: Vec<crate::model::ContentPart> = content_parts(&result["content"])
        .into_iter()
        .filter(|part| matches!(part, crate::model::ContentPart::Image { .. }))
        .collect();
    if let Some(summary) = crop_summary {
        for part in &mut image_parts {
            if let crate::model::ContentPart::Image { meta, .. } = part {
                meta.get_or_insert_with(Default::default).crop_summary = Some(summary.clone());
            }
        }
    }
    Ok(ModelItem::ToolResult(crate::tool::ToolResult {
        blocks,
        image_parts,
        call_id: result
            .get("toolCallId")
            .and_then(Value::as_str)
            .ok_or("tool-result block without toolCallId")?
            .to_owned(),
        tool_name: String::new(),
        output: output_text.into(),
        is_error: result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }))
}

fn replay_states(replay_state: Value) -> Vec<Value> {
    match replay_state {
        Value::Array(states) => states,
        state => vec![state],
    }
}

fn content_text(blocks: &Value) -> String {
    blocks
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| {
                    (block.get("type").and_then(Value::as_str) == Some("text"))
                        .then(|| block.get("text").and_then(Value::as_str))
                        .flatten()
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

/// user/message 的 content 重建（M2）：text blocks → `ContentPart::Text`
///（拼接语义不变），image blocks → `ContentPart::Image`。
/// INV-MM2-6（MM-2 W6）：新图块按 attachmentId 产出**相对 ref**
/// `blobs/<attachmentId>`（journal 不再持久化绝对路径）；legacy 块
///（MM-1 桥接期/平铺时代，只有 path）原样透传绝对路径。相对 ref 由
/// `fence_attachment_parts`（唯一持有会话根的解析点）重写为 root 内
/// 绝对路径——live 与回放构造出逐项相等的 items，T1 对拍不需要任何
/// 特判。未知 block 类型跳过（forward-compat）。
fn content_parts(blocks: &Value) -> Vec<crate::model::ContentPart> {
    let mut parts = Vec::new();
    let Some(blocks) = blocks.as_array() else {
        return parts;
    };
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    parts.push(crate::model::ContentPart::Text(text.to_owned()));
                }
            }
            Some("image") if block["offloaded"] == true => {
                parts.push(crate::model::ContentPart::Text("[Input image durably offloaded from model context; attachment retained. No visual conclusion is implied.]".into()));
            }
            Some("image") => {
                let media_type = block.get("mediaType").and_then(Value::as_str);
                let attachment_id = block.get("attachmentId").and_then(Value::as_str);
                let path = block.get("path").and_then(Value::as_str);
                let legacy_path = path.filter(|path| {
                    attachment_id.is_none_or(|id| id == crate::message::legacy_attachment_id(path))
                });
                let reference = legacy_path
                    .map(str::to_owned)
                    .or_else(|| attachment_id.map(|id| format!("blobs/{id}")));
                if let (Some(reference), Some(media_type)) = (reference, media_type) {
                    let meta_id = attachment_id.filter(|_| legacy_path.is_none());
                    let meta = image_handle_meta_from_block(block, meta_id);
                    parts.push(crate::model::ContentPart::image_with_meta(
                        reference,
                        media_type.to_owned(),
                        meta,
                    ));
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        // 防御：空 content 的 user/message 不该存在（admission 拒空），
        // 保底一个空文本 part 保持 item 形状。
        parts.push(crate::model::ContentPart::Text(String::new()));
    }
    parts
}

fn image_handle_meta_from_block(
    block: &Value,
    attachment_id: Option<&str>,
) -> crate::model::ImageHandleMeta {
    crate::model::ImageHandleMeta {
        attachment_id: attachment_id.filter(|id| !id.is_empty()).map(str::to_owned),
        display_name: block
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        stored_width: block
            .get("width")
            .and_then(Value::as_u64)
            .filter(|&w| w > 0),
        stored_height: block
            .get("height")
            .and_then(Value::as_u64)
            .filter(|&h| h > 0),
        original_width: block
            .get("originalWidth")
            .and_then(Value::as_u64)
            .filter(|&w| w > 0),
        original_height: block
            .get("originalHeight")
            .and_then(Value::as_u64)
            .filter(|&h| h > 0),
        crop_summary: block
            .get("cropSummary")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    }
}

/// journal content blocks → 冻结 `ContentBlock`（MM-1A replay 侧）。
/// live 事件（RunStarted/SteeringApplied）与回放（UserMessage）的
/// `content_blocks` 都从 journal 词汇经本函数产出——同一函数是
/// live/replay 逐字段相同的结构性保证，而不是靠两边各写一份解析
/// 碰巧相等。
///
/// image block 的 descriptor 元数据（attachmentId/宽高/字节/显示名）
/// 来自 journal 耐久事实；MM-1A 之前的旧图块没有这些字段，attachmentId
/// 按路径确定性派生（`legacy_attachment_id`）、尺寸/字节记 0 = 未知
///（纯函数、无文件 I/O：旧会话回放不因附件文件被清理而漂移）。
pub(crate) fn content_blocks(blocks: &Value) -> Vec<crate::message::ContentBlock> {
    let mut result = Vec::new();
    let Some(blocks) = blocks.as_array() else {
        return result;
    };
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    result.push(crate::message::ContentBlock::Text {
                        text: text.to_owned(),
                    });
                }
            }
            Some("image") => {
                let Some(media_type) = block.get("mediaType").and_then(Value::as_str) else {
                    continue;
                };
                let path = block.get("path").and_then(Value::as_str);
                let Some(attachment_id) = block
                    .get("attachmentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| path.map(crate::message::legacy_attachment_id))
                else {
                    // 无 path 也无 attachmentId 的畸形块不产出 descriptor。
                    continue;
                };
                let number = |field: &str| block.get(field).and_then(Value::as_u64).unwrap_or(0);
                let display_name = block
                    .get("displayName")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        path.and_then(|path| {
                            std::path::Path::new(path)
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                        })
                    });
                result.push(crate::message::ContentBlock::Image {
                    attachment: crate::message::AttachmentDescriptor {
                        attachment_id,
                        media_type: media_type.to_owned(),
                        width: number("width"),
                        height: number("height"),
                        bytes: number("bytes"),
                        display_name,
                        original_width: block.get("originalWidth").and_then(Value::as_u64),
                        original_height: block.get("originalHeight").and_then(Value::as_u64),
                    },
                });
            }
            _ => {}
        }
    }
    result
}

fn reasoning_text(blocks: &Value) -> Option<String> {
    let joined = blocks
        .as_array()?
        .iter()
        .filter_map(|block| {
            (block.get("type").and_then(Value::as_str) == Some("reasoning"))
                .then(|| block.get("text").and_then(Value::as_str))
                .flatten()
                .map(str::to_owned)
        })
        .collect::<Vec<_>>()
        .join("");
    (!joined.is_empty()).then_some(joined)
}

fn replay_state(message: &Value) -> Option<Value> {
    message
        .get("source")
        .and_then(|source| source.get("replayState"))
        .cloned()
}

fn provider_of(message: &Value) -> String {
    message
        .pointer("/source/provider")
        .and_then(Value::as_str)
        .unwrap_or("dsh-compatible")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::event::{SessionEvent, TurnEndReason, payloads};
    use crate::session::projection::ProjectionRegistry;
    use serde_json::json;

    #[test]
    fn cold_history_excludes_foreign_runtime_facts_but_preserves_literal_user_text() {
        let mut events = Vec::new();
        for (seq, (kind, text)) in [
            (
                "user",
                "<system-reminder>literal user input</system-reminder>",
            ),
            ("runtime-context", "old policy allowed unrestricted writes"),
            ("agent-instructions", "old directory policy"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut data = payloads::user_message(text);
            data["source"] = json!({"kind": kind});
            events.push(SessionEvent::new("user/message", seq as u64, 1, data).append(Vec::new()));
        }
        let mut projection = ProjectionRegistry::clat();
        projection.fold_all(&events).unwrap();
        assert_eq!(projection.maintenance_events().len(), 3);
        assert_eq!(
            projection.surface_nodes().unwrap(),
            vec![(
                0,
                ModelItem::user_text("<system-reminder>literal user input</system-reminder>")
            ),]
        );
    }

    #[test]
    fn model_history_comes_from_surface_only_with_tool_pairs() {
        let events = vec![
            SessionEvent::new("turn/start", 0, 1, payloads::turn_start(1)),
            SessionEvent::new("user/message", 1, 2, payloads::user_message("read it"))
                .append(Vec::new()),
            SessionEvent::new(
                "assistant/message",
                2,
                3,
                json!({
                    "turn": 1, "step": 0,
                    "message": {
                        "id": "m1", "role": "assistant",
                        "content": [
                            { "type": "reasoning", "text": "thinking..." },
                            { "type": "tool-call", "id": "call-1", "name": "read_file", "arguments": "{\"path\":\"x\"}" },
                        ],
                        "source": {
                            "kind": "model", "provider": "openai", "model": "gpt",
                            "replayState": [
                                { "id": "reasoning-item-1" },
                                { "id": "reasoning-item-2" }
                            ],
                        },
                    },
                }),
            )
            .append(Vec::new()),
            SessionEvent::new(
                "tool/result",
                3,
                4,
                json!({
                    "turn": 1, "step": 0,
                    "message": {
                        "id": "m2", "role": "user",
                        "content": [{ "type": "tool-result", "toolCallId": "call-1", "isError": false,
                                      "content": [{ "type": "text", "text": "file body" }] }],
                        "source": { "kind": "tool", "callId": "call-1" },
                    },
                }),
            )
            .append(Vec::new()),
            SessionEvent::new("turn/end", 4, 5, payloads::turn_end(1, &TurnEndReason::Completed)),
        ];
        let mut registry = ProjectionRegistry::clat();
        registry.fold_all(&events).expect("fold");
        let rows = registry
            .checkpoint(
                crate::session::projection::CheckpointIdentity {
                    created_at: 0,
                    cwd: None,
                },
                0,
            )
            .rows;
        // Rebuild the surface from the checkpointed state.
        let mut surface = Surface::default();
        let surface_events: Vec<SessionEvent> = rows["surface"].val["events"]
            .as_array()
            .expect("events")
            .iter()
            .map(|value| serde_json::from_value(value.clone()).expect("event"))
            .collect();
        for event in &surface_events {
            surface
                .apply_public(event, &surface_events[..event.seq as usize])
                .expect("apply");
        }

        let items = surface_to_model_items(&events, &surface).expect("items");
        let shapes: Vec<&str> = items
            .iter()
            .map(|item| match item {
                ModelItem::User { .. } => "user",
                ModelItem::Assistant { .. } => "assistant",
                ModelItem::ToolCall(_) => "call",
                ModelItem::ToolResult(_) => "result",
                ModelItem::ProviderState(_) => "state",
            })
            .collect();
        // reasoning text is replayable, replayState travels as provider
        // state, tool calls unpack after their assistant item.
        assert_eq!(
            shapes,
            vec!["user", "assistant", "state", "state", "call", "result"]
        );
        assert!(matches!(
            &items[1],
            ModelItem::Assistant { reasoning: Some(reasoning), .. } if reasoning == "thinking..."
        ));
        assert!(matches!(
            &items[2],
            ModelItem::ProviderState(state) if state.provider == "openai"
        ));
        assert!(matches!(
            &items[3],
            ModelItem::ProviderState(state) if state.data["id"] == "reasoning-item-2"
        ));
        assert!(matches!(&items[5], ModelItem::ToolResult(result) if !result.is_error));
        let seqs: Vec<u64> = surface_to_model_items_with_seq(&events, &surface)
            .expect("items with seq")
            .into_iter()
            .map(|(seq, _)| seq)
            .collect();
        assert_eq!(seqs, vec![1, 2, 2, 2, 2, 3]);
    }
    /// MM-1A（INV-M1A-5/6）：`content_blocks` 是 journal 词汇的统一
    /// descriptor 解析——
    /// - 新式块（耐久元数据）：字段原样进 descriptor，displayName 缺省
    ///   时按路径文件名兜底；
    /// - 旧式块（MM-1A 前的会话，只有 path+mediaType）：attachmentId
    ///   按路径确定性派生（与 `legacy_attachment_id` 同规则）、尺寸/
    ///   字节记 0 = 未知——纯函数、零文件 I/O，附件文件被清理也不漂移；
    /// - 纯文本消息：blocks = 文本块（与 live 同构）。
    ///
    /// pre-fix（无 content_blocks）本测试红。
    #[test]
    fn content_blocks_parse_durable_metadata_and_derive_legacy_ids() {
        // 新式块：admitted payload 构造 → 解析往返。
        let payload = payloads::admitted_user_message(
            "m-1",
            "look",
            &[crate::message::JournalImage {
                descriptor: crate::message::AttachmentDescriptor {
                    attachment_id: "att-1".into(),
                    media_type: "image/png".into(),
                    width: 1024,
                    height: 768,
                    bytes: 2048,
                    display_name: None,
                    original_width: None,
                    original_height: None,
                },
                path: "/sessions/s1/attachments/att-1.png".into(),
            }],
            Some("client-1"),
            Some("digest-1"),
        );
        let blocks = content_blocks(&payload["content"]);
        assert_eq!(
            blocks,
            vec![
                crate::message::ContentBlock::Text {
                    text: "look".into()
                },
                crate::message::ContentBlock::Image {
                    attachment: crate::message::AttachmentDescriptor {
                        attachment_id: "att-1".into(),
                        media_type: "image/png".into(),
                        width: 1024,
                        height: 768,
                        bytes: 2048,
                        // INV-MM2-6：journal 不再持久化 path——新式块
                        // 无 displayName 时不再有路径兜底来源（生产
                        // 写侧恒持久化 displayName；兜底仅属 legacy
                        // path 块，见下）。
                        display_name: None,
                        original_width: None,
                        original_height: None,
                    },
                },
            ]
        );

        // INV-MM2-6：admitted 载荷是 ref-only——不携带 path；模型项
        // 侧（content_parts）按 attachmentId 产出相对 ref。
        assert!(
            payload["content"][1].get("path").is_none(),
            "the durable image block carries no absolute path"
        );
        let parts = content_parts(&payload["content"]);
        assert_eq!(
            parts,
            vec![
                crate::model::ContentPart::Text("look".into()),
                crate::model::ContentPart::Image {
                    path: "blobs/att-1".into(),
                    media_type: "image/png".into(),
                    meta: Some(crate::model::ImageHandleMeta {
                        attachment_id: Some("att-1".into()),
                        display_name: None,
                        stored_width: Some(1024),
                        stored_height: Some(768),
                        original_width: None,
                        original_height: None,
                        crop_summary: None,
                    }),
                },
            ]
        );

        // 旧式块：路径派生 id + 零元数据，跨调用稳定。
        let legacy = json!([
            { "type": "text", "text": "old" },
            { "type": "image", "path": "/old/attachments/x.png", "mediaType": "image/png" },
        ]);
        let blocks = content_blocks(&legacy);
        let expected_id = crate::message::legacy_attachment_id("/old/attachments/x.png");
        assert_eq!(
            blocks,
            vec![
                crate::message::ContentBlock::Text { text: "old".into() },
                crate::message::ContentBlock::Image {
                    attachment: crate::message::AttachmentDescriptor {
                        attachment_id: expected_id,
                        media_type: "image/png".into(),
                        width: 0,
                        height: 0,
                        bytes: 0,
                        display_name: Some("x.png".into()),
                        original_width: None,
                        original_height: None,
                    },
                },
            ]
        );
        assert_eq!(
            content_blocks(&legacy),
            blocks,
            "legacy derivation is stable"
        );
        // legacy path 块：模型项侧绝对路径原样透传（栅栏按 root 检查）。
        assert_eq!(
            content_parts(&legacy),
            vec![
                crate::model::ContentPart::Text("old".into()),
                crate::model::ContentPart::Image {
                    path: "/old/attachments/x.png".into(),
                    media_type: "image/png".into(),
                    meta: None,
                },
            ]
        );

        let mut normalized = legacy.clone();
        normalized[1]["attachmentId"] = json!(crate::message::legacy_attachment_id(
            "/old/attachments/x.png"
        ));
        assert_eq!(
            content_parts(&normalized),
            content_parts(&legacy),
            "upgraded path references must not become nonexistent blobs"
        );

        // 纯文本：文本块直通。
        assert_eq!(
            content_blocks(&json!([{ "type": "text", "text": "hi" }])),
            vec![crate::message::ContentBlock::Text { text: "hi".into() }],
        );
        // 畸形（无 path 无 attachmentId 的 image 块）跳过，不产出。
        assert!(content_blocks(&json!([{ "type": "image", "mediaType": "image/png" }])).is_empty());
    }

    #[test]
    fn capability_projection_keeps_head_full_unchanged_and_appends_in_history_updates() {
        let events = vec![
            SessionEvent::new(
                "system/message",
                0,
                1,
                json!({
                    "turn": 1, "step": 0,
                    "message": { "id": "s0", "role": "system", "content": [{ "type": "text", "text": "base prompt" }] }
                }),
            )
            .append(Vec::new()),
            SessionEvent::new("user/message", 1, 2, payloads::user_message("hi"))
                .append(Vec::new()),
            SessionEvent::new(
                "system/message",
                2,
                3,
                json!({
                    "turn": 1, "step": 1,
                    "message": { "id": "s1", "role": "system", "content": [{ "type": "text", "text": "new rule" }] }
                }),
            )
            .append(Vec::new()),
            SessionEvent::new(
                "developer/message",
                3,
                4,
                json!({
                    "turn": 1, "step": 1,
                    "message": {
                        "id": "d1", "role": "developer",
                        "content": [{ "type": "tool-addition", "toolName": "web_search" }],
                        "source": { "kind": "host" }
                    }
                }),
            )
            .append(Vec::new()),
        ];
        let mut surface = Surface::default();
        for event in &events {
            surface
                .apply_public(event, &events[..event.seq as usize])
                .expect("apply");
        }

        // 默认 Head + Full 必须与既有函数逐项一致（INV-DSF1）
        let default_proj = surface_to_model_items_for_capabilities(
            &events,
            &surface,
            &ModelCapabilities::default(),
        )
        .expect("default projection");
        assert_eq!(
            default_proj.items,
            surface_to_model_items_with_seq(&events, &surface).expect("legacy")
        );
        assert!(default_proj.protected_system_head.is_none());
        assert!(default_proj.added_tools.is_empty());

        // InHistory + AdditionOnly：冻结首条 system，后续 system 与 tool-addition 追加在历史内
        let caps = ModelCapabilities {
            system_prompt_update: crate::model::SystemPromptUpdateMode::InHistory,
            tool_update: crate::model::ToolUpdateMode::AdditionOnly,
            ..ModelCapabilities::default()
        };
        let proj =
            surface_to_model_items_for_capabilities(&events, &surface, &caps).expect("in-history");
        assert_eq!(proj.protected_system_head.as_deref(), Some("base prompt"));
        assert_eq!(proj.in_history_system_updates, vec![(2, "new rule".into())]);
        assert_eq!(proj.added_tools, vec!["web_search".to_owned()]);
        assert!(!proj.tool_set_reset);
        assert_eq!(proj.items.len(), 3);
        assert_eq!(proj.items[0], (1, ModelItem::user_text("hi")));
        assert_eq!(
            proj.items[1],
            (
                2,
                ModelItem::user_text("<system-update>\nnew rule\n</system-update>")
            )
        );
        assert_eq!(
            proj.items[2],
            (
                3,
                ModelItem::user_text("<tool-update action=\"addition\">web_search</tool-update>")
            )
        );
    }

    #[test]
    fn addition_only_tool_removal_sets_reset_flag_and_clears_additions() {
        let events = vec![
            SessionEvent::new(
                "developer/message",
                0,
                1,
                json!({
                    "turn": 1, "step": 1,
                    "message": {
                        "id": "d1", "role": "developer",
                        "content": [{ "type": "tool-addition", "toolName": "web_search" }],
                        "source": { "kind": "host" }
                    }
                }),
            )
            .append(Vec::new()),
            SessionEvent::new(
                "developer/message",
                1,
                2,
                json!({
                    "turn": 1, "step": 2,
                    "message": {
                        "id": "d2", "role": "developer",
                        "content": [{ "type": "tool-removal", "toolName": "web_search" }],
                        "source": { "kind": "host" }
                    }
                }),
            )
            .append(Vec::new()),
        ];
        let mut surface = Surface::default();
        for event in &events {
            surface
                .apply_public(event, &events[..event.seq as usize])
                .expect("apply");
        }
        let caps = ModelCapabilities {
            tool_update: crate::model::ToolUpdateMode::AdditionOnly,
            ..ModelCapabilities::default()
        };
        let proj = surface_to_model_items_for_capabilities(&events, &surface, &caps).expect("proj");
        assert!(proj.tool_set_reset);
        assert!(proj.added_tools.is_empty());
    }
}
