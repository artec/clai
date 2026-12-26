//! Process-local pending input. A claim is reversible until durable admission.
//! No journal vocabulary, frontend I/O or execution policy lives in the view DTO.
use crate::message::PendingMessage;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

mod actions;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SessionShareSummary {
    pub(crate) title: String,
    pub(crate) turns: usize,
    pub(crate) characters: usize,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputDraft {
    pub draft_scope_id: Option<String>,
    #[serde(default)]
    pub uploads: Vec<String>,
    #[serde(default)]
    pub references: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_shares: Vec<crate::application::SessionShareSelection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) session_share_summaries: Vec<SessionShareSummary>,
    #[serde(skip)]
    pub(crate) frozen_shares: Vec<Arc<str>>,
    #[serde(skip)]
    pub(crate) terminal_sources: Vec<std::path::PathBuf>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInputEdit {
    pub text: String,
    pub keep_uploads: Option<Vec<String>>,
    #[serde(default)]
    pub attachments: Vec<String>,
    pub draft_scope_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputPlacement {
    NextTurn,
    #[default]
    NextStep,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInputView {
    pub id: String,
    pub version: u64,
    pub phase: String,
    #[serde(default)]
    pub placement: InputPlacement,
    pub prioritized: bool,
    pub text: String,
    pub images: Vec<crate::message::AttachmentDescriptor>,
    pub draft: InputDraft,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInputsView {
    pub session_id: Option<String>,
    pub items: Vec<PendingInputView>,
    pub paused: bool,
    pub interrupting: bool,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub view: PendingInputView,
    pub message: PendingMessage,
    bound_step: bool,
    /// 前台快模型智能分流期间的有界暂挂截止时刻；超时自动 fail-open 放行给主模型。
    reception_hold_until: Option<Instant>,
}

#[derive(Default)]
struct State {
    entries: VecDeque<Entry>,
    paused: bool,
    handoff: Option<String>,
    initial: Option<String>,
    terminal: bool,
    round: u64,
    resume_after_terminal: bool,
    receipts: VecDeque<(String, String, serde_json::Value)>,
    references: VecDeque<(String, Vec<serde_json::Value>)>,
}

impl State {
    fn accepts_round(&self, round: u64) -> bool {
        round != 0 && round == self.round && !self.terminal && !self.paused
    }
}

#[derive(Default)]
struct Inner {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Clone, Default)]
pub(crate) struct InputQueue(Arc<Inner>);

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum InputSettlement {
    Completed,
    Cancelled,
    Failed,
}

impl InputQueue {
    pub(crate) fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(crate) fn snapshot(&self) -> PendingInputsView {
        let state = self.0.state.lock().expect("pending input");
        PendingInputsView {
            session_id: None,
            items: state.entries.iter().map(|e| e.view.clone()).collect(),
            paused: state.paused,
            interrupting: state.handoff.is_some(),
        }
    }

    pub(crate) fn entry_snapshot(&self, id: &str) -> Option<PendingInputView> {
        self.0
            .state
            .lock()
            .expect("pending input")
            .entries
            .iter()
            .find(|e| e.view.id == id)
            .map(|e| e.view.clone())
    }

    pub(crate) fn entry_summary_locale(&self, id: &str) -> Option<crate::i18n::Locale> {
        self.0
            .state
            .lock()
            .expect("pending input")
            .entries
            .iter()
            .find(|e| e.view.id == id)
            .and_then(|e| e.message.summary_locale)
    }

    pub(crate) fn has_queued(&self, placement: Option<InputPlacement>) -> bool {
        self.0
            .state
            .lock()
            .expect("pending input")
            .entries
            .iter()
            .any(|entry| {
                entry.view.phase == "queued" && placement.is_none_or(|p| p == entry.view.placement)
            })
    }

    pub(crate) fn summary(&self) -> Option<(usize, String)> {
        let state = self.0.state.lock().expect("pending input");
        let head = state.entries.front()?;
        Some((
            state.entries.len(),
            head.view.text.chars().take(35).collect(),
        ))
    }

    pub(crate) fn active_round(&self) -> Option<u64> {
        let state = self.0.state.lock().expect("pending input");
        state.accepts_round(state.round).then_some(state.round)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0
            .state
            .lock()
            .expect("pending input")
            .entries
            .is_empty()
    }

    /// 若当前首条待投递 `NextStep` 插话正处于前台快模型分流窗口内，则有界等待
    /// 分流结果（首行标签到达或超时即立刻唤醒），避免抢跑或过早封口。
    pub(crate) fn wait_for_reception_triage(&self) {
        let guard = self.0.state.lock().expect("pending input");
        drop(self.wait_for_triage(guard));
    }

    fn wait_for_triage<'a>(&self, mut guard: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        loop {
            let now = Instant::now();
            clear_expired_holds(&mut guard, now);
            let Some(deadline) = active_next_step_hold_deadline(&guard, now) else {
                return guard;
            };
            let wait = deadline.saturating_duration_since(now);
            let (next, _) = self
                .0
                .changed
                .wait_timeout(guard, wait)
                .unwrap_or_else(|error| error.into_inner());
            guard = next;
        }
    }

    /// 挂起纯文本 `NextStep` 条目等待快模型分流；含图片、文件引用或会话分享时
    /// 强制返回 `false`（INV-SR1：非纯文本插话绝不自动拦截，必须转交主模型）。
    pub(crate) fn hold_for_reception(&self, id: &str, version: u64, deadline: Instant) -> bool {
        let mut state = self.0.state.lock().expect("pending input");
        if state.handoff.as_deref() == Some(id) || state.initial.as_deref() == Some(id) {
            return false;
        }
        let Some(entry) = state.entries.iter_mut().find(|e| e.view.id == id) else {
            return false;
        };
        if entry.view.version != version
            || entry.view.phase != "queued"
            || entry.view.placement != InputPlacement::NextStep
            || entry.view.text.trim().is_empty()
            || !entry.view.images.is_empty()
            || !entry.view.draft.uploads.is_empty()
            || !entry.view.draft.references.is_empty()
            || !entry.view.draft.session_shares.is_empty()
            || !entry.view.draft.terminal_sources.is_empty()
        {
            return false;
        }
        entry.reception_hold_until = Some(deadline);
        true
    }

    /// 立即释放单条插话的分流挂起并唤醒等待中的主运行循环。
    pub(crate) fn release_reception_hold(&self, id: &str) {
        let mut state = self.0.state.lock().expect("pending input");
        if let Some(entry) = state.entries.iter_mut().find(|e| e.view.id == id) {
            entry.reception_hold_until = None;
        }
        self.0.changed.notify_all();
    }

    /// 释放全部暂挂条目并唤醒等待中的主运行循环（如取消/切换会话时调用）。
    pub(crate) fn release_all_reception_holds(&self) {
        let mut state = self.0.state.lock().expect("pending input");
        for entry in &mut state.entries {
            entry.reception_hold_until = None;
        }
        self.0.changed.notify_all();
    }

    /// 快模型确认纯问答/查进度且回复成功完结后，原子撤回同版本仍处挂起态的插话条目。
    pub(crate) fn withdraw_handled(&self, id: &str, version: u64) -> Option<Entry> {
        let mut state = self.0.state.lock().expect("pending input");
        if state.handoff.as_deref() == Some(id) || state.initial.as_deref() == Some(id) {
            return None;
        }
        let index = state.entries.iter().position(|e| {
            e.view.id == id
                && e.view.version == version
                && e.view.phase == "queued"
                && e.view.placement == InputPlacement::NextStep
                && e.reception_hold_until.is_some()
        })?;
        let removed = state.entries.remove(index)?;
        self.0.changed.notify_all();
        Some(removed)
    }

    /// Seal the current run's admission boundary on the same lock as enqueue.
    pub(crate) fn seal_if_no_steer(&self) -> bool {
        let mut state = self.0.state.lock().expect("pending input");
        clear_expired_holds(&mut state, Instant::now());
        let ready = !state.paused
            && state.initial.is_none()
            && state.handoff.is_none()
            && state
                .entries
                .iter()
                .find(|e| e.view.placement == InputPlacement::NextStep)
                .is_some_and(|e| e.view.phase == "queued");
        if !ready {
            state.terminal = true;
            self.0.changed.notify_all();
        }
        !ready
    }

    pub(crate) fn existing(&self, id: &str) -> Option<PendingMessage> {
        self.0
            .state
            .lock()
            .expect("pending input")
            .entries
            .iter()
            .find(|e| e.view.id == id)
            .map(|e| e.message.clone())
    }

    pub(crate) fn matches_submission(
        &self,
        id: &str,
        message: &PendingMessage,
        placement: InputPlacement,
        draft: &InputDraft,
    ) -> bool {
        self.0
            .state
            .lock()
            .expect("pending input")
            .entries
            .iter()
            .any(|entry| {
                entry.view.id == id
                    && entry.message.request_digest() == message.request_digest()
                    && entry.view.placement == placement
                    && entry.view.draft.uploads == draft.uploads
                    && entry.view.draft.references == draft.references
                    && entry.view.draft.draft_scope_id == draft.draft_scope_id
            })
    }

    #[cfg(test)]
    pub(crate) fn enqueue(
        &self,
        id: String,
        message: PendingMessage,
        draft: InputDraft,
        expected_round: Option<u64>,
    ) -> Result<(), crate::ApplicationError> {
        self.enqueue_at(id, message, draft, expected_round, InputPlacement::NextStep)
    }

    pub(crate) fn enqueue_at(
        &self,
        id: String,
        message: PendingMessage,
        draft: InputDraft,
        expected_round: Option<u64>,
        placement: InputPlacement,
    ) -> Result<(), crate::ApplicationError> {
        use crate::ApplicationError;
        let mut state = self
            .0
            .state
            .lock()
            .map_err(|_| ApplicationError::from_message("pending input poisoned"))?;
        if let Some(e) = state.entries.iter().find(|e| e.view.id == id) {
            return if e.message.request_digest() == message.request_digest()
                && e.view.draft == draft
                && e.view.placement == placement
            {
                Ok(())
            } else {
                Err(ApplicationError::from_message(
                    "input id already has different content",
                ))
            };
        }
        if expected_round.is_some_and(|round| !state.accepts_round(round)) {
            return Err(ApplicationError::presented(crate::i18n::UiMessage::new(
                "input.turn_changed",
            )));
        }
        if message.client_message_id.as_deref() != Some(id.as_str()) {
            return Err(ApplicationError::from_message(
                "input id does not match its message",
            ));
        }
        if id.is_empty() || id.len() > 200 || state.entries.len() >= 64 {
            return Err(ApplicationError::from_message(
                "pending input limit reached",
            ));
        }
        let images = message
            .content
            .image_descriptors()
            .into_iter()
            .cloned()
            .collect();
        let view = PendingInputView {
            id,
            version: 1,
            phase: "queued".into(),
            placement,
            prioritized: false,
            text: message.content.plain_text(),
            images,
            draft,
        };
        if state.terminal || state.paused {
            state.resume_after_terminal = true;
        }
        state.entries.push_back(Entry {
            view,
            message,
            bound_step: placement == InputPlacement::NextStep && expected_round.is_some(),
            reception_hold_until: None,
        });
        state.paused = false;
        self.0.changed.notify_all();
        Ok(())
    }

    pub(crate) fn claim(&self, ordinary: bool) -> Option<PendingMessage> {
        let mut state = self.0.state.lock().ok()?;
        if !ordinary {
            state = self.wait_for_triage(state);
        }
        if state.paused {
            return None;
        }
        if state
            .entries
            .iter()
            .any(|entry| entry.view.phase == "claiming")
        {
            return None;
        }
        let index = match state.handoff.as_ref().or(state.initial.as_ref()) {
            Some(id) if ordinary => state.entries.iter().position(|e| &e.view.id == id)?,
            Some(_) => return None,
            None if ordinary => 0,
            None => state
                .entries
                .iter()
                .position(|entry| entry.view.placement == InputPlacement::NextStep)?,
        };
        let entry = state.entries.get_mut(index)?;
        if !matches!(entry.view.phase.as_str(), "queued" | "interrupting") {
            return None;
        }
        entry.reception_hold_until = None;
        entry.view.phase = "claiming".into();
        let mut message = entry.message.clone();
        message
            .append_session_share_texts(entry.view.draft.frozen_shares.iter().map(AsRef::as_ref));
        Some(message)
    }

    pub(crate) fn accepts_initial(&self, message: &PendingMessage) -> bool {
        let state = self.0.state.lock().expect("pending input");
        let entry = message
            .client_message_id
            .as_ref()
            .and_then(|id| state.entries.iter().find(|entry| &entry.view.id == id));
        entry.is_none_or(|entry| {
            entry.view.phase == "claiming"
                && entry.message.request_digest() == message.request_digest()
        })
    }

    pub(crate) fn committed(&self, id: &str, digest: &str) -> Option<InputDraft> {
        let mut state = self.0.state.lock().ok()?;
        let index = state.entries.iter().position(|e| {
            e.view.id == id && e.view.phase == "claiming" && e.message.request_digest() == digest
        })?;
        let entry = state.entries.remove(index)?;
        if !entry.view.draft.references.is_empty() {
            state
                .references
                .push_back((id.to_owned(), entry.view.draft.references.clone()));
        }
        if state.handoff.as_deref() == Some(id) {
            state.handoff = None;
        }
        if state.initial.as_deref() == Some(id) {
            state.initial = None;
        }
        self.0.changed.notify_all();
        Some(entry.view.draft)
    }

    pub(crate) fn settled(&self, outcome: InputSettlement) {
        let mut state = self.0.state.lock().expect("pending input");
        let failed_handoff = outcome == InputSettlement::Failed && state.handoff.take().is_some();
        if failed_handoff {
            state.paused = true;
        }
        for entry in &mut state.entries {
            entry.reception_hold_until = None;
            if entry.bound_step {
                entry.view.placement = InputPlacement::NextTurn;
                entry.bound_step = false;
                entry.view.prioritized = false;
            }
            if entry.view.phase == "claiming"
                || (failed_handoff && entry.view.phase == "interrupting")
            {
                entry.view.phase = "queued".into();
            }
        }
        if outcome != InputSettlement::Completed
            && state.handoff.is_none()
            && !state.resume_after_terminal
        {
            state.paused = true;
        }
        self.0.changed.notify_all();
    }

    pub(crate) fn pause(&self) {
        let mut state = self.0.state.lock().expect("pending input");
        state.paused = true;
        state.resume_after_terminal = false;
        state.handoff = None;
        state.initial = None;
        for entry in &mut state.entries {
            entry.reception_hold_until = None;
            if entry.view.phase == "interrupting" {
                entry.view.phase = "queued".into();
            }
        }
        self.0.changed.notify_all();
    }

    pub(crate) fn resume_after_prompt(&self) {
        self.0.state.lock().expect("pending input").paused = false;
        self.0.changed.notify_all();
    }

    pub(crate) fn begin_run(&self) {
        let mut state = self.0.state.lock().expect("pending input");
        state.round = 0;
        state.terminal = false;
        state.resume_after_terminal = false;
        self.0.changed.notify_all();
    }

    pub(crate) fn prefer_initial(&self, id: String) {
        let mut state = self.0.state.lock().expect("pending input");
        if state.initial.is_none() && state.handoff.is_none() {
            state.initial = Some(id);
        }
        self.0.changed.notify_all();
    }

    pub(crate) fn agent_started(&self) {
        let mut state = self.0.state.lock().expect("pending input");
        state.round += 1;
        state.terminal = false;
        self.0.changed.notify_all();
    }

    pub(crate) fn terminal(&self) {
        let mut state = self.0.state.lock().expect("pending input");
        state.terminal = true;
        for entry in &mut state.entries {
            entry.reception_hold_until = None;
        }
        self.0.changed.notify_all();
    }
}

fn clear_expired_holds(state: &mut State, now: Instant) {
    for entry in &mut state.entries {
        if entry
            .reception_hold_until
            .is_some_and(|deadline| now >= deadline)
        {
            entry.reception_hold_until = None;
        }
    }
}

fn active_next_step_hold_deadline(state: &State, now: Instant) -> Option<Instant> {
    if state.paused || state.terminal || state.handoff.is_some() || state.initial.is_some() {
        return None;
    }
    state
        .entries
        .iter()
        .find(|entry| entry.view.placement == InputPlacement::NextStep)
        .filter(|entry| entry.view.phase == "queued")
        .and_then(|entry| entry.reception_hold_until)
        .filter(|&deadline| deadline > now)
}
