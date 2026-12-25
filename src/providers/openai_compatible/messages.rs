//! Provider-specific reasoning replay; the neutral history remains lossless.
use super::*;

/// Decide from the effective request, after config and per-request overrides.
pub(super) fn replay_plain_reasoning(endpoint: &str, body: &Map<String, Value>) -> bool {
    crate::model::replay_plain_reasoning(endpoint, body)
}

#[derive(Default)]
struct PendingToolImages {
    parts: Vec<ContentPart>,
    reject_current: bool,
}

impl PendingToolImages {
    fn push(&mut self, call_id: &str, image_parts: &[ContentPart], failure: ImageFailureMode) {
        if image_parts.is_empty() {
            return;
        }
        if matches!(failure, ImageFailureMode::RejectCurrent) {
            self.reject_current = true;
        }
        self.parts.push(ContentPart::Text(format!(
            "[Tool image result for call {call_id}]"
        )));
        self.parts.extend(image_parts.iter().cloned());
    }

    fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    fn take(&mut self) -> Option<(Vec<ContentPart>, ImageFailureMode)> {
        if self.parts.is_empty() {
            return None;
        }
        let failure = if self.reject_current {
            ImageFailureMode::RejectCurrent
        } else {
            ImageFailureMode::DegradeHistory
        };
        self.reject_current = false;
        Some((std::mem::take(&mut self.parts), failure))
    }
}

#[derive(Default)]
struct PendingAssistant {
    content: Option<String>,
    reasoning: Option<String>,
    calls: Vec<Value>,
    results: Vec<Value>,
    tool_images: PendingToolImages,
}

impl PendingAssistant {
    fn flush(
        messages: &mut Vec<Value>,
        pending: &mut Option<Self>,
        replay_plain: bool,
    ) -> Option<(Vec<ContentPart>, ImageFailureMode)> {
        let mut pending = pending.take()?;
        let has_calls = !pending.calls.is_empty();
        // 无载荷的纯思考轮（无正文、无调用、无结果，且 reasoning 不
        // 回放）序列化后是完全空的 assistant 消息——严格校验端点拒绝
        // （Moonshot 系 2026-11-21 Kimi K3.1 实测 400 "must not be
        // empty"）。整条跳过：空消息不携带任何信息。
        let reasoning_replayed =
            replay_plain && pending.reasoning.as_deref().is_some_and(|v| !v.is_empty());
        let empty_content = pending.content.as_deref().is_none_or(str::is_empty);
        if !has_calls && empty_content && pending.results.is_empty() && !reasoning_replayed {
            return pending.tool_images.take();
        }
        // Empty tool-call content stays an empty string, never null.
        let mut message =
            json!({"role":"assistant", "content":pending.content.unwrap_or_default()});
        if has_calls {
            message["tool_calls"] = json!(pending.calls);
        }
        if (has_calls || replay_plain)
            && let Some(reasoning) = pending.reasoning.filter(|value| !value.is_empty())
        {
            message["reasoning_content"] = json!(reasoning);
        }
        messages.push(message);
        let unanswered: Vec<String> = pending
            .calls
            .iter()
            .filter_map(|call| call["id"].as_str())
            .filter(|id| {
                !pending
                    .results
                    .iter()
                    .any(|result| result["tool_call_id"].as_str() == Some(*id))
            })
            .map(str::to_owned)
            .collect();
        messages.extend(pending.results);
        for id in unanswered {
            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": "[no recorded result]",
            }));
        }
        pending.tool_images.take()
    }
}

fn push_followup_tool_images(
    messages: &mut Vec<Value>,
    staged: Option<(Vec<ContentPart>, ImageFailureMode)>,
    policy: &crate::model::ImageRequestPolicy,
) -> Result<(), ModelError> {
    let Some((parts, failure)) = staged else {
        return Ok(());
    };
    messages.push(json!({
        "role": "user",
        "content": user_content_with_mode(&parts, policy, failure)?,
    }));
    Ok(())
}

fn merge_followup_failure(a: ImageFailureMode, b: ImageFailureMode) -> ImageFailureMode {
    if matches!(a, ImageFailureMode::RejectCurrent) || matches!(b, ImageFailureMode::RejectCurrent)
    {
        ImageFailureMode::RejectCurrent
    } else {
        ImageFailureMode::DegradeHistory
    }
}

fn push_user_with_staged_images(
    messages: &mut Vec<Value>,
    content: &[ContentPart],
    staged: Option<(Vec<ContentPart>, ImageFailureMode)>,
    image_failure: ImageFailureMode,
    policy: &crate::model::ImageRequestPolicy,
) -> Result<(), ModelError> {
    let (merged_parts, failure) = match staged {
        Some((mut tool_parts, tool_failure)) => {
            tool_parts.extend(content.iter().cloned());
            (
                tool_parts,
                merge_followup_failure(tool_failure, image_failure),
            )
        }
        None => (content.to_vec(), image_failure),
    };
    messages.push(json!({
        "role": "user",
        "content": user_content_with_mode(&merged_parts, policy, failure)?,
    }));
    Ok(())
}

fn push_tool_result_item(
    messages: &mut Vec<Value>,
    pending: &mut Option<PendingAssistant>,
    orphan_images: &mut PendingToolImages,
    result: &crate::tool::ToolResult,
    policy: &crate::model::ImageRequestPolicy,
    image_failure: ImageFailureMode,
    direct_tool_images: bool,
) -> Result<(), ModelError> {
    let content = if direct_tool_images {
        tool_result_content(result, policy, image_failure)?
    } else {
        Value::String(tool_output_text(result))
    };
    let result_message = json!({
        "role": "tool",
        "tool_call_id": result.call_id,
        "content": content,
    });
    match pending {
        Some(turn) => {
            turn.results.push(result_message);
            if !direct_tool_images {
                turn.tool_images
                    .push(&result.call_id, &result.image_parts, image_failure);
            }
        }
        None => {
            messages.push(result_message);
            if !direct_tool_images {
                orphan_images.push(&result.call_id, &result.image_parts, image_failure);
            }
        }
    }
    Ok(())
}

/// Group each assistant's calls and results without changing their order.
/// When `direct_tool_images` is false, `role: "tool"` always stays a plain
/// string and any tool result images are emitted in a single synthetic
/// `role: "user"` message right after all tool results of the batch (or merged
/// into an immediately following user turn).
pub(super) fn map_messages(
    instructions: Option<&str>,
    items: &[ModelItem],
    policy: &crate::model::ImageRequestPolicy,
    replay_plain: bool,
    direct_tool_images: bool,
) -> Result<Vec<Value>, ModelError> {
    let mut messages = Vec::new();
    if let Some(instructions) = instructions {
        messages.push(json!({"role": "system", "content": instructions}));
    }
    let mut pending: Option<PendingAssistant> = None;
    let mut orphan_images = PendingToolImages::default();
    let protected_start = items
        .iter()
        .rposition(|item| matches!(item, ModelItem::User { .. }))
        .unwrap_or(items.len());
    for (index, item) in items.iter().enumerate() {
        let image_failure = if index >= protected_start {
            ImageFailureMode::RejectCurrent
        } else {
            ImageFailureMode::DegradeHistory
        };
        match item {
            ModelItem::User { content } => {
                let staged = PendingAssistant::flush(&mut messages, &mut pending, replay_plain)
                    .or_else(|| orphan_images.take());
                push_user_with_staged_images(
                    &mut messages,
                    content,
                    staged,
                    image_failure,
                    policy,
                )?;
            }
            ModelItem::Assistant { content, reasoning } => {
                let staged = PendingAssistant::flush(&mut messages, &mut pending, replay_plain)
                    .or_else(|| orphan_images.take());
                push_followup_tool_images(&mut messages, staged, policy)?;
                pending = Some(PendingAssistant {
                    content: Some(content_text(content)),
                    reasoning: reasoning.clone(),
                    calls: Vec::new(),
                    results: Vec::new(),
                    tool_images: PendingToolImages::default(),
                });
            }
            ModelItem::ToolCall(call) => {
                if !orphan_images.is_empty() {
                    push_followup_tool_images(&mut messages, orphan_images.take(), policy)?;
                }
                let calls = &mut pending.get_or_insert_with(PendingAssistant::default).calls;
                calls.push(json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": serde_json::to_string(&call.arguments)
                            .map_err(|error| ModelError::request(format!("invalid tool arguments: {error}")))?,
                    }
                }));
            }
            ModelItem::ToolResult(result) => push_tool_result_item(
                &mut messages,
                &mut pending,
                &mut orphan_images,
                result,
                policy,
                image_failure,
                direct_tool_images,
            )?,
            ModelItem::ProviderState(_) => {}
        }
    }
    let trailing = PendingAssistant::flush(&mut messages, &mut pending, replay_plain)
        .or_else(|| orphan_images.take());
    push_followup_tool_images(&mut messages, trailing, policy)?;
    Ok(messages)
}
