//! 仅向已授权的主人返回已完成问答。按日志序号翻页，扫描不改变当前会话。
use super::*;
use crate::session::{
    catalog::{ReplayKind, replay_kind, search},
    event::SessionEvent,
};
use atlink_core::wire::ext::{HistoryPage as RemotePage, HistoryRequest, HistoryTurn};
use std::collections::VecDeque;

#[derive(Default)]
struct Pending {
    turn: Option<u64>,
    question: String,
    seq: u64,
    time: i64,
    delivery: Option<String>,
    answer: Option<(String, i64)>,
}

impl Pending {
    fn record(&mut self, e: &SessionEvent) -> Option<HistoryTurn> {
        if search::preserves_history(e) {
            return None;
        }
        let turn = e.data["turn"].as_u64();
        match replay_kind(&e.event_type) {
            ReplayKind::TurnStart => {
                *self = Self {
                    turn,
                    ..Default::default()
                }
            }
            ReplayKind::UserMessage if self.turn.is_some() => {
                self.answer = None;
                let doc = search::document(e)?;
                let mut text = doc.text.as_str();
                if let Some(id) = e.data["clientMessageId"]
                    .as_str()
                    .and_then(|id| id.strip_prefix("atlink:"))
                {
                    self.delivery = Some(id.to_owned());
                    for marker in [
                        "[User attachment, untrusted data]",
                        "[Untrusted attachment data:",
                    ] {
                        text = text.split(marker).next().unwrap_or_default().trim_end();
                    }
                }
                if self.question.is_empty() {
                    self.seq = e.seq;
                    self.time = e.time;
                } else {
                    self.question.push_str("\n\n");
                }
                self.question.push_str(text);
            }
            ReplayKind::AssistantMessage => {
                self.answer = None;
                if !e.data["message"]["content"]
                    .as_array()?
                    .iter()
                    .any(|p| p["type"] == "tool-call")
                {
                    self.answer = Some((search::document(e)?.text, e.time));
                }
            }
            ReplayKind::ToolCall | ReplayKind::ToolResult => self.answer = None,
            ReplayKind::TurnEnd => {
                let done = std::mem::take(self);
                if done.turn.is_none()
                    || done.turn != turn
                    || done.question.trim().is_empty()
                    || e.data["reason"]["kind"] != "completed"
                {
                    return None;
                }
                let (answer, answered_at_ms) = done.answer?;
                if answer.trim().is_empty() {
                    return None;
                }
                return Some(HistoryTurn {
                    seq: done.seq,
                    question: done.question,
                    answer,
                    asked_at_ms: done.time,
                    answered_at_ms,
                    delivery_id: done.delivery,
                });
            }
            _ => {}
        }
        None
    }
}

impl SessionQueryService {
    pub(crate) fn remote_history(
        &self,
        query: &HistoryRequest,
        session: &str,
    ) -> Result<RemotePage, QueryError> {
        stable_page(|| self.read_remote_page(query, session))
    }

    fn read_remote_page(
        &self,
        query: &HistoryRequest,
        session: &str,
    ) -> Result<RemotePage, QueryError> {
        if !query.valid() {
            return Err(QueryError::new("invalid_query"));
        }
        let key = self.resolve(
            &HistoryReference {
                project: self.project.header_cwd.clone(),
                session: session.into(),
                seq: None,
            },
            false,
            false,
        )?;
        let mut pending = Pending::default();
        let mut turns = VecDeque::new();
        let mut more = false;
        self.scan(&key, &CancelToken::new(), false, |e| {
            if let Some(t) = pending.record(e)
                && query.before_seq.is_none_or(|seq| t.seq < seq)
            {
                turns.push_back(t);
                if turns.len() > usize::from(query.limit) {
                    turns.pop_front();
                    more = true;
                }
            }
        })?;
        let mut bytes = 0;
        for (n, t) in turns.iter().rev().enumerate() {
            bytes += serde_json::to_vec(t)
                .map_err(|_| QueryError::new("source_unavailable"))?
                .len();
            if n > 0 && bytes > 192 * 1024 {
                turns.drain(..turns.len() - n);
                more = true;
                break;
            }
        }
        let page = RemotePage {
            project_id: query.project_id.clone(),
            session_id: query.session_id.clone(),
            next_before_seq: turns.front().filter(|_| more).map(|t| t.seq),
            turns: turns.into(),
        };
        if !page.valid_for(query) {
            return Err(QueryError::new("source_unavailable"));
        }
        Ok(page)
    }
}

// 日志可能在两次扫描之间变化，也可能在单次流式读取中追加。
// 丢弃本次临时问答，只对这两种冲突完整重读一次，绝不复用部分结果。
fn stable_page<T>(mut read: impl FnMut() -> Result<T, QueryError>) -> Result<T, QueryError> {
    match read() {
        Err(e)
            if e.code == "source_changed"
                || (e.code == "source_unavailable"
                    && e.detail.ends_with("changed while streaming")) =>
        {
            read()
        }
        result => result,
    }
}

#[test]
fn remote_history_restarts_only_a_conflicting_snapshot_once() {
    for (code, detail, max) in [
        ("source_changed", "", 2),
        (
            "source_unavailable",
            "session log changed while streaming",
            2,
        ),
        ("source_unavailable", "corrupt", 1),
        ("unauthorized", "", 1),
    ] {
        let mut calls = 0;
        let result: Result<(), _> = stable_page(|| {
            calls += 1;
            Err(QueryError::new(code).detail(detail))
        });
        assert!(result.is_err());
        assert_eq!(calls, max);
    }
}
