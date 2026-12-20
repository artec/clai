//! Fail-closed admission for replacing the last text turn.
//! A user cancellation may be replaced only before any tool call. A model or
//! runtime error may be replaced even after tool calls; those calls leave the
//! journal with the question, and their effects on files stay. A completed
//! turn may not. In-turn compaction is maintenance, not a second question.
use super::{ReplayKind, SessionEvent, event_spec};

/// The caller must bind this result to the inspected physical log revision.
/// Unknown events stay outside this gate. Tool calls stay outside it unless
/// the turn ended in a model or runtime error.
pub(crate) fn last_aborted_text_turn(events: &[SessionEvent], message_seq: u64) -> Option<usize> {
    let start = events.iter().rposition(|event| {
        event_spec(&event.event_type).is_some_and(|spec| spec.replay == ReplayKind::TurnStart)
    })?;
    let tail = events.get(start + 1..)?;
    let end = tail.iter().rposition(|event| {
        !matches!(
            event.event_type.as_str(),
            "session/end-seed" | super::conversation_summary::EVENT
        )
    })?;
    let (end, body) = tail.get(..=end)?.split_last()?;
    let (user, rest) = body.split_first()?;
    let turn = events[start].data.get("turn")?.as_u64()?;
    if event_spec(&end.event_type)?.replay != ReplayKind::TurnEnd
        || end.data.get("turn")?.as_u64()? != turn
        || !turn_end_allows_rewind(&end.data)
        || event_spec(&user.event_type)?.replay != ReplayKind::UserMessage
        || user.seq != message_seq
        || user.data.pointer("/source/kind")?.as_str()? != "user"
    {
        return None;
    }
    let [text] = user.data.get("content")?.as_array()?.as_slice() else {
        return None;
    };
    if text.get("type")?.as_str()? != "text" || text.get("text")?.as_str()?.is_empty() {
        return None;
    }
    let failed = turn_end_is_error(&end.data);
    rest.iter()
        .all(|event| is_rewindable_observation(event, failed))
        .then_some(start)
}

fn turn_end_allows_rewind(data: &serde_json::Value) -> bool {
    match data.pointer("/reason/kind").and_then(|kind| kind.as_str()) {
        Some("aborted") => {
            data.pointer("/reason/reason")
                .and_then(|cause| cause.as_str())
                == Some("user")
        }
        Some("error") => true,
        _ => false,
    }
}

fn turn_end_is_error(data: &serde_json::Value) -> bool {
    data.pointer("/reason/kind").and_then(|kind| kind.as_str()) == Some("error")
}

fn is_rewindable_observation(event: &SessionEvent, failed: bool) -> bool {
    if super::is_model_context_message(event) {
        return true;
    }
    matches!(
        event.event_type.as_str(),
        super::conversation_summary::EVENT
            | "assistant/attempt"
            | "assistant/chunk"
            | "assistant/message"
            | "request/context"
            | "request/header"
            | "system/message"
            | "step/start"
            | "step/end"
            | "llm/retry"
            | "llm/retry-started"
            | "clat/model-failover"
            | "compaction/start"
            | "compaction/summary"
            | "compaction/end"
            | "compaction/prune"
            | "image/offload"
    ) || (failed && matches!(event.event_type.as_str(), "tool/call" | "tool/result"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::event::payloads;
    use serde_json::json;

    #[test]
    fn rewind_admission_requires_the_latest_explicitly_aborted_text_turn() {
        let mut message = payloads::user_message("old request");
        message["id"] = json!("original");
        let mut events = vec![
            SessionEvent::new("turn/start", 0, 0, payloads::turn_start(1)),
            SessionEvent::new("user/message", 1, 0, message),
            SessionEvent::new("step/start", 2, 0, payloads::step_start(1, 1)),
            SessionEvent::new(
                "turn/end",
                3,
                0,
                json!({"turn":1,"reason":{"kind":"aborted","reason":"user"}}),
            ),
        ];
        assert_eq!(last_aborted_text_turn(&events, 1), Some(0));
        assert_eq!(last_aborted_text_turn(&events, 0), None);
        for kind in ["tool/call", "tool/result", "job/registered", "future/event"] {
            let mut unsafe_events = events.clone();
            unsafe_events[2].event_type = kind.into();
            assert_eq!(last_aborted_text_turn(&unsafe_events, 1), None, "{kind}");
        }
        events[3].data["reason"] = json!({"kind":"interrupted"});
        assert_eq!(last_aborted_text_turn(&events, 1), None);
    }

    #[test]
    fn model_error_on_the_latest_tool_free_text_turn_can_be_replaced() {
        let mut message = payloads::user_message("retry this");
        message["id"] = json!("original");
        let mut events = vec![
            SessionEvent::new("turn/start", 0, 0, payloads::turn_start(1)),
            SessionEvent::new("user/message", 1, 0, message),
            SessionEvent::new(
                "llm/retry",
                2,
                0,
                json!({"turn":1,"step":1,"retry":4,"maxRetries":4,"delayMs":10,"failure":{"message":"closed","code":"eof"}}),
            ),
            SessionEvent::new(
                "turn/end",
                3,
                0,
                json!({"turn":1,"reason":{"kind":"error","error":{"message":"model error: closed"}}}),
            ),
        ];
        assert_eq!(last_aborted_text_turn(&events, 1), Some(0));
        events[3].data["reason"] = json!({"kind":"completed"});
        assert_eq!(last_aborted_text_turn(&events, 1), None);
        events[2].event_type = "tool/call".into();
        events[3].data["reason"] =
            json!({"kind":"error","error":{"message":"model error: closed"}});
        assert_eq!(last_aborted_text_turn(&events, 1), Some(0));
        events[3].data["reason"] = json!({"kind":"completed"});
        assert_eq!(last_aborted_text_turn(&events, 1), None);
    }

    #[test]
    fn failed_turn_stays_rewindable_after_compaction_and_after_tools() {
        let mut message = payloads::user_message("delete the page");
        message["id"] = json!("original");
        let checkpoint = json!({
            "id": "checkpoint",
            "role": "user",
            "content": [{ "type": "text", "text": "Automatically generated task checkpoint" }],
            "source": { "kind": "compact-checkpoint" },
        });
        let events = vec![
            SessionEvent::new("turn/start", 0, 0, payloads::turn_start(38)),
            SessionEvent::new("user/message", 1, 0, message),
            SessionEvent::new("compaction/start", 2, 0, json!({"turn":38})),
            SessionEvent::new("compaction/summary", 3, 0, json!({"summary":"kept"})),
            SessionEvent::new("user/message", 4, 0, checkpoint),
            SessionEvent::new("compaction/end", 5, 0, json!({"turn":38})),
            SessionEvent::new(
                "turn/end",
                6,
                0,
                json!({"turn":38,"reason":{"kind":"error","error":{"message":"conversation cannot fit the configured model capacity; model request was not dispatched"}}}),
            ),
        ];
        assert_eq!(last_aborted_text_turn(&events, 1), Some(0));

        let mut with_tools = events;
        with_tools[2].event_type = "tool/call".into();
        with_tools[3].event_type = "tool/result".into();
        assert_eq!(last_aborted_text_turn(&with_tools, 1), Some(0));
        with_tools[6].data["reason"] = json!({"kind":"aborted","reason":"user"});
        assert_eq!(last_aborted_text_turn(&with_tools, 1), None);
    }
}
