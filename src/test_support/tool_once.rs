//! Shared deterministic model fixture for native capability call-chain tests.
use super::*;
use crate::ModelItem;
pub struct ToolOnceScript {
    pub call: ToolCall,
}
impl TestModelScript for ToolOnceScript {
    fn stream(
        &self,
        request: ModelRequest<'_>,
        events: &mut dyn crate::model::ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        if let Some(result) = request.items.iter().rev().find_map(|item| match item {
            ModelItem::ToolResult(result) if result.tool_name == self.call.name => Some(result),
            _ => None,
        }) {
            assert!(
                !result.is_error,
                "native capability failed: {}",
                result.output
            );
        }
        let offered = request.tools.iter().any(|tool| tool.name == self.call.name);
        let calls = if request.items.iter().any(|item| {
            matches!(item, ModelItem::ToolResult(result) if result.tool_name == self.call.name)
        }) {
            vec![]
        } else if offered || !request.tools.is_empty() {
            vec![self.call.clone()]
        } else {
            vec![]
        };
        for call in &calls {
            events.emit(crate::model::ModelEvent::ToolCallCompleted { call: call.clone() });
        }
        let reason = if calls.is_empty() {
            FinishReason::Completed
        } else {
            FinishReason::ToolCalls
        };
        events.emit(crate::model::ModelEvent::ResponseCompleted {
            finish_reason: reason.clone(),
        });
        Ok(ModelResponse {
            text: if calls.is_empty() {
                "done".into()
            } else {
                String::new()
            },
            tool_calls: calls,
            finish_reason: reason,
            usage: None,
            provider_response_id: None,
            provider_state: vec![],
            reasoning: None,
        })
    }
}

/// A finite Goal fixture ends by submitting a real completion candidate.
/// Ordinary text runs and utility requests still complete normally;
/// maintenance requests (compaction summary, title) answer with their
/// contract-valid shapes——脚本被 checkpoint 包装明确排除（phase9 起只有
/// 非脚本行为自动包装），维护请求必须自己给合法应答，否则压缩八段
/// 契约与 title 管线会把 "done"/工具调用当违约（GOAL-REG-1）。
pub struct GoalCandidateScript;

impl TestModelScript for GoalCandidateScript {
    fn stream(
        &self,
        request: ModelRequest<'_>,
        events: &mut dyn crate::model::ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        if super::is_summary_request(&request) {
            return Ok(super::response(
                &super::checkpoint("goal continuation checkpoint"),
                FinishReason::Completed,
            ));
        }
        if request.tools.is_empty()
            && request
                .instructions
                .is_some_and(|text| text.starts_with("Generate a concise title"))
        {
            return Ok(super::response("goal title", FinishReason::Completed));
        }
        let goal = request
            .options
            .request_tail
            .as_deref()
            .unwrap_or_default()
            .split_once("CLAT active goal state (ephemeral, latest durable snapshot):\n")
            .map(|(_, goal)| goal.lines().next().unwrap_or_default())
            .or_else(|| {
                request
                    .instructions
                    .unwrap_or_default()
                    .split_once("CLAT active goal context (durable, not a new user command):\n")
                    .map(|(_, goal)| goal.lines().next().unwrap_or_default())
            });
        let revision = goal
            .filter(|goal| goal.contains("phase=active armed=true"))
            .and_then(|goal| {
                goal.split_whitespace()
                    .find_map(|word| word.strip_prefix("revision="))
            })
            .and_then(|revision| revision.parse::<u64>().ok())
            // goal 批次起续轮以 <goal_round> 用户消息下发，两种形态都认。
            .or_else(|| {
                super::goal_round_completion(&request).map(|call| {
                    call.arguments["expected_revision"]
                        .as_u64()
                        .unwrap_or_default()
                })
            });
        if let Some(revision) = revision {
            return ToolOnceScript {
                call: ToolCall {
                    id: format!("goal-review-{revision}"),
                    name: "update_goal".into(),
                    arguments: json!({
                        "operation": "complete",
                        "expected_revision": revision,
                        "summary": "ready for human review"
                    }),
                },
            }
            .stream(request, events);
        }
        Ok(response("done", FinishReason::Completed))
    }
}

/// Kept outside the Host and its storage, so restoring a snapshot cannot reset
/// the number of provider calls. Utility requests and unrelated turns do not count.
#[derive(Default)]
pub struct CountedTurn {
    pub user_text: &'static str,
    pub approval_text: Option<&'static str>,
    pub calls: std::sync::atomic::AtomicUsize,
}

impl TestModelScript for CountedTurn {
    fn stream(
        &self,
        request: ModelRequest<'_>,
        events: &mut dyn crate::model::ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        if let Some(text) = self.approval_text
            && request.tools.iter().any(|tool| tool.name == "run_command")
            && request.items.iter().rev().find_map(|item| match item {
                ModelItem::User { content } => {
                    Some(content.iter().any(
                        |part| matches!(part, crate::model::ContentPart::Text(s) if s == text),
                    ))
                }
                ModelItem::ToolResult(_) => Some(false),
                _ => None,
            }) == Some(true)
        {
            return ToolOnceScript {
                call: ToolCall {
                    id: "approval-wait".into(),
                    name: "run_command".into(),
                    arguments: json!({"command": "echo waiting", "network": true}),
                },
            }
            .stream(request, events);
        }
        let matching = request.items.iter().rev().find_map(|item| match item {
            ModelItem::User { content } => Some(content.iter().any(
                |part| matches!(part, crate::model::ContentPart::Text(s) if s == self.user_text),
            )),
            _ => None,
        });
        if matching == Some(true) {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        events.emit(crate::model::ModelEvent::TextDelta {
            delta: "done".into(),
        });
        events.emit(crate::model::ModelEvent::ResponseCompleted {
            finish_reason: FinishReason::Completed,
        });
        Ok(response("done", FinishReason::Completed))
    }
}
