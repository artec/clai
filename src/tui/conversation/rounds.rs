//! Read-only turn navigation from replay facts already owned by the transcript.
use super::*;

/// 展开态探索组头的锚点高位标记，使其与首张工具卡的 `identity` 严格可区分。
const EXPANDED_GROUP_ANCHOR_BIT: u64 = 1 << 63;
/// 轮次折叠摘要行的锚点标记，避免和提问行或探索组头抢同一身份。
const ROUND_FOLD_ANCHOR_BIT: u64 = 1 << 62;
const ANCHOR_MARK_MASK: u64 = EXPANDED_GROUP_ANCHOR_BIT | ROUND_FOLD_ANCHOR_BIT;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RoundSummary {
    pub turn: Option<u64>,
    pub identity: u64,
    start: usize,
    answer: Option<(usize, u64)>,
}

/// Bounds are based only on durable replay facts. A tail page's first turn can
/// begin with a steering message, so it is never assumed complete until an
/// earlier page proves the boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RoundProjection {
    pub turn: u64,
    pub start: usize,
    pub end: usize,
    pub final_answer: Option<usize>,
    pub complete: bool,
    pub estimated_duration_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RoundHeader {
    elapsed_ms: Option<u64>,
    expanded: bool,
    running: bool,
    estimated: bool,
    /// 正常完成（completed）的轮次将已自愈的失败工具卡一并收入折叠过程；
    /// 异常失败或中止的轮次保持失败工具卡外露，便于一眼排查根因。
    fold_failed_tools: bool,
    /// Exclusive item index of this round. The fold summary counts members in
    /// `start + 1..fold_end` with the same membership as the hide pass.
    fold_end: usize,
}

pub(super) struct LiveRound {
    start: u64,
    end: Option<u64>,
    started: std::time::Instant,
    elapsed_ms: Option<u64>,
    expanded: Option<bool>,
}

impl RoundHeader {
    fn phrase(&self, locale: LocaleContext) -> String {
        self.elapsed_ms
            .map(|elapsed| {
                let seconds = elapsed / 1000;
                let duration = UiMessage::new("round.duration")
                    .arg("minutes", seconds / 60)
                    .arg("seconds", seconds % 60);
                let key = if self.running {
                    "round.processing"
                } else if self.estimated {
                    "round.elapsed_estimated"
                } else {
                    "round.elapsed"
                };
                locale.render(&UiMessage::new(key).arg_message("duration", duration))
            })
            .unwrap_or_else(|| locale.text("round.unknown").to_owned())
    }

    /// Duration that follows a settled turn's closing status.
    pub(super) fn suffix(&self, locale: LocaleContext) -> String {
        format!(" · {}", self.phrase(locale))
    }

    /// Round fold control for both running and settled turns. `expanded` selects `+` or `-`.
    pub(in crate::tui::conversation) fn fold_control(&self) -> (bool, usize) {
        (self.expanded, self.fold_end)
    }

    pub(in crate::tui::conversation) fn is_running(&self) -> bool {
        self.running
    }

    pub(in crate::tui::conversation) fn folds_failed_tools(&self) -> bool {
        self.running || self.fold_failed_tools
    }
}

/// 统一计算单轮在收起态下的可见性标记（`round_hidden` 与 `round_hide_reasoning`）。
/// 进行中收起所有内部工具与纯思考项，保留自然语言阶段总结并隐藏其思考；
/// 已结束只保留最终回答（隐藏其思考），中间阶段总结与过程一并收起。
fn apply_round_visibility(
    items: &[(ConversationItem, ItemCache)],
    desired: &mut [(bool, bool, Option<RoundHeader>)],
    start: usize,
    end: usize,
    running: bool,
    fold_failed_tools: bool,
    final_answer: Option<usize>,
) {
    let end = end.min(items.len());
    for (index, flags) in desired.iter_mut().enumerate().take(end).skip(start + 1) {
        match &items[index].0 {
            ConversationItem::Assistant {
                text, reasoning, ..
            } => {
                let has_reasoning = reasoning.as_deref().is_some_and(|v| !v.trim().is_empty());
                if running {
                    if text.trim().is_empty() {
                        flags.0 = true;
                    } else {
                        flags.1 = has_reasoning;
                    }
                } else if Some(index) == final_answer {
                    flags.1 = has_reasoning;
                } else {
                    flags.0 = true;
                }
            }
            ConversationItem::ToolCard { tool, state, .. }
                if !matches!(tool.as_str(), "ask_user" | "exit_plan_mode") =>
            {
                let hide = match state {
                    CardState::Pending => running,
                    CardState::Settled { is_error, .. } => {
                        running || !is_error || fold_failed_tools
                    }
                    CardState::Denied { .. } => false,
                };
                if hide {
                    flags.0 = true;
                }
            }
            ConversationItem::ProcessNotice { foldable: true, .. } => flags.0 = true,
            _ => {}
        }
    }
}

/// 判定该轮是否正常完成（completed）：用于决定已自愈的失败工具卡是否一并折叠。
fn round_completed_normally(
    items: &[(ConversationItem, ItemCache)],
    start: usize,
    end: usize,
) -> bool {
    let end = end.min(items.len());
    let Some((text, presentation)) = (start..end).rev().find_map(|index| match &items[index].0 {
        ConversationItem::TurnEnd {
            text, presentation, ..
        } => Some((text.as_str(), presentation.as_ref())),
        _ => None,
    }) else {
        return true;
    };
    match presentation {
        Some(message) => message.key == "tui.turn_completed",
        None => text.eq_ignore_ascii_case("completed"),
    }
}

impl ConversationModel {
    /// DSH supplies durable turn ids on replay events. Never infer an active
    /// round from an unrelated or metadata-free last user message.
    pub(crate) fn begin_live_replay_round(&mut self, turn: u64) -> bool {
        if turn == 0
            || !self.items.last().is_some_and(|(item, cache)| {
                matches!(item, ConversationItem::User { .. }) && cache.replay_turn == Some(turn)
            })
        {
            return false;
        }
        self.begin_live_round();
        true
    }

    /// A user message inside a turn that already has an opening prompt.
    /// Later turns stay questions. This is presentation only.
    pub(crate) fn user_is_steering(&self, index: usize) -> bool {
        let Some((ConversationItem::User { .. }, cache)) = self.items.get(index) else {
            return false;
        };
        if self
            .live_rounds
            .iter()
            .any(|round| round.start == cache.identity)
        {
            return false;
        }
        if let Some(turn) = cache.replay_turn {
            return self.items[..index]
                .iter()
                .any(|(_, earlier)| earlier.replay_turn == Some(turn));
        }
        self.live_rounds.iter().any(|round| {
            let Some(start) = self
                .items
                .iter()
                .position(|(_, item)| item.identity == round.start)
            else {
                return false;
            };
            let end = round
                .end
                .and_then(|id| {
                    self.items
                        .iter()
                        .position(|(_, item)| item.identity == id)
                        .map(|at| at + 1)
                })
                .unwrap_or(self.items.len());
            start < index && index < end
        })
    }

    pub(crate) fn begin_live_round(&mut self) {
        if self
            .live_rounds
            .last()
            .is_some_and(|round| round.end.is_none() && round.elapsed_ms.is_none())
        {
            return;
        }
        let Some((ConversationItem::User { .. }, cache)) = self.items.last() else {
            return;
        };
        self.live_rounds.push(LiveRound {
            start: cache.identity,
            end: None,
            started: std::time::Instant::now(),
            elapsed_ms: None,
            expanded: None,
        });
        self.invalidate_reflow_tail(self.items.len().saturating_sub(1));
    }

    pub(crate) fn finish_live_round(&mut self) {
        let Some(end) = self.items.last().map(|(_, cache)| cache.identity) else {
            return;
        };
        let Some(round) = self
            .live_rounds
            .last_mut()
            .filter(|round| round.end.is_none() && round.elapsed_ms.is_none())
        else {
            return;
        };
        round.elapsed_ms = Some(
            round
                .started
                .elapsed()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64,
        );
        round.end = Some(end);
        self.invalidate_rendered();
    }

    pub(crate) fn live_clock_running(&self) -> bool {
        self.live_rounds
            .last()
            .is_some_and(|round| round.end.is_none() && round.elapsed_ms.is_none())
    }

    pub(crate) fn stop_live_clock(&mut self) {
        if let Some(round) = self
            .live_rounds
            .last_mut()
            .filter(|round| round.end.is_none() && round.elapsed_ms.is_none())
        {
            round.elapsed_ms = Some(
                round
                    .started
                    .elapsed()
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
            );
            self.invalidate_rendered();
        }
    }

    pub(crate) fn set_live_host_started(&mut self, started_ms: u64) {
        let Some(round) = self
            .live_rounds
            .last_mut()
            .filter(|round| round.end.is_none() && round.elapsed_ms.is_none())
        else {
            return;
        };
        let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
            return;
        };
        let now_ms = now.as_millis().min(u128::from(u64::MAX)) as u64;
        let Some(elapsed) = now_ms.checked_sub(started_ms) else {
            return;
        };
        if let Some(start) =
            std::time::Instant::now().checked_sub(std::time::Duration::from_millis(elapsed))
        {
            round.started = start;
            self.invalidate_reflow_tail(self.items.len().saturating_sub(1));
        }
    }

    pub(crate) fn row_anchor(
        &self,
        target: usize,
        visibility: ToolCardVisibility,
    ) -> Option<(u64, usize)> {
        let layout = self.transcript_layout(visibility);
        let block = layout.window(target, target.saturating_add(1)).first()?;
        let id = match &block.slot {
            grouping::DisplaySlot::Item { index } => self.items[*index].1.identity,
            grouping::DisplaySlot::CollapsedGroup { anchor_id, .. } => *anchor_id,
            grouping::DisplaySlot::ExpandedGroupHeader { anchor_id, .. } => {
                *anchor_id | EXPANDED_GROUP_ANCHOR_BIT
            }
            grouping::DisplaySlot::RoundFold { start } => {
                self.items[*start].1.identity | ROUND_FOLD_ANCHOR_BIT
            }
        };
        Some((id, target - block.span.start))
    }

    pub(crate) fn row_for_anchor(
        &self,
        anchor: (u64, usize),
        visibility: ToolCardVisibility,
    ) -> Option<usize> {
        let layout = self.transcript_layout(visibility);
        let raw_id = anchor.0 & !ANCHOR_MARK_MASK;
        let is_group_header = (anchor.0 & EXPANDED_GROUP_ANCHOR_BIT) != 0;
        let is_fold_line = (anchor.0 & ROUND_FOLD_ANCHOR_BIT) != 0;
        for block in layout.blocks() {
            let matches_anchor = match &block.slot {
                grouping::DisplaySlot::Item { index } => {
                    !is_group_header && !is_fold_line && self.items[*index].1.identity == anchor.0
                }
                grouping::DisplaySlot::CollapsedGroup { indices, anchor_id } => {
                    !is_fold_line
                        && (*anchor_id == raw_id
                            || indices
                                .clone()
                                .any(|idx| self.items[idx].1.identity == raw_id))
                }
                grouping::DisplaySlot::ExpandedGroupHeader { anchor_id, .. } => {
                    is_group_header && *anchor_id == raw_id
                }
                grouping::DisplaySlot::RoundFold { start } => {
                    is_fold_line && self.items[*start].1.identity == raw_id
                }
            };
            if matches_anchor {
                return Some(block.span.start + anchor.1.min(block.span.end - block.span.start));
            }
        }
        None
    }

    pub(crate) fn set_rounds_context(&mut self, has_more: bool) {
        if self.round_history_more != Some(has_more) {
            self.round_history_more = Some(has_more);
            self.invalidate_rendered();
        }
    }

    pub(super) fn refresh_replay_rounds(&mut self) {
        let Some(has_more) = self.round_history_more else {
            return;
        };
        let projections = self.replay_round_projections(has_more);
        let mut desired = vec![(false, false, None); self.items.len()];
        for (proj_idx, round) in projections.iter().enumerate() {
            let active_tail =
                !round.complete && !(has_more && proj_idx == 0) && round.end == self.items.len();
            if !round.complete && !active_tail {
                continue;
            }
            let Some(key) = self.items[round.start].1.replay_seq else {
                continue;
            };
            let expanded = self
                .round_expanded
                .get(&key)
                .copied()
                .unwrap_or(self.expand_settled_rounds);
            let running = !round.complete;
            let fold_failed_tools =
                !running && round_completed_normally(&self.items, round.start, round.end);
            let header = RoundHeader {
                elapsed_ms: round.estimated_duration_ms,
                expanded,
                running,
                estimated: true,
                fold_failed_tools,
                fold_end: round.end,
            };
            self.stamp_settled_duration(&mut desired, round.start, round.end, &header);
            desired[round.start].2 = Some(header);
            if !expanded {
                apply_round_visibility(
                    &self.items,
                    &mut desired,
                    round.start,
                    round.end,
                    running,
                    fold_failed_tools,
                    round.final_answer,
                );
            }
        }
        self.apply_live_rounds(&mut desired);
        for ((_, cache), (hidden, hide_reasoning, header)) in self.items.iter_mut().zip(desired) {
            if cache.round_hidden != hidden
                || cache.round_hide_reasoning != hide_reasoning
                || cache.round_header != header
            {
                cache.round_hidden = hidden;
                cache.round_hide_reasoning = hide_reasoning;
                cache.round_header = header;
                cache.dirty = true;
            }
        }
    }

    fn stamp_settled_duration(
        &self,
        desired: &mut [(bool, bool, Option<RoundHeader>)],
        start: usize,
        end: usize,
        header: &RoundHeader,
    ) {
        if header.running {
            return;
        }
        let Some(index) = (start..end.min(self.items.len()))
            .rev()
            .find(|index| matches!(self.items[*index].0, ConversationItem::TurnEnd { .. }))
        else {
            return;
        };
        desired[index].2 = Some(header.clone());
    }

    fn apply_live_rounds(&self, desired: &mut [(bool, bool, Option<RoundHeader>)]) {
        for (start, (end, round)) in self.indexed_live_rounds() {
            let elapsed = round
                .elapsed_ms
                .unwrap_or_else(|| round.started.elapsed().as_secs().saturating_mul(1000));
            let running = round.end.is_none();
            let fold_failed_tools = !running && round_completed_normally(&self.items, start, end);
            let header = RoundHeader {
                elapsed_ms: Some(elapsed),
                expanded: round.expanded.unwrap_or(self.expand_settled_rounds),
                running,
                estimated: false,
                fold_failed_tools,
                fold_end: end,
            };
            self.stamp_settled_duration(desired, start, end, &header);
            let expanded = header.expanded;
            desired[start].2 = Some(header);
            // Live and replay facts can refer to the same DSH turn. Its live
            // expansion choice owns the whole range, including when reopening.
            for flags in &mut desired[start + 1..end] {
                flags.0 = false;
                flags.1 = false;
            }
            if !expanded {
                let final_answer = (!running)
                    .then(|| {
                        (start + 1..end).rev().find(|&index| {
                            matches!(
                                &self.items[index].0,
                                ConversationItem::Assistant { text, tool_calls, .. }
                                    if !text.trim().is_empty() && tool_calls.is_empty()
                            )
                        })
                    })
                    .flatten();
                apply_round_visibility(
                    &self.items,
                    desired,
                    start,
                    end,
                    running,
                    fold_failed_tools,
                    final_answer,
                );
            }
        }
    }

    pub(crate) fn expand_round_for_identity(&mut self, identity: u64) -> bool {
        self.expand_round_identity(identity, false)
    }

    pub(crate) fn preserve_round_for_identity(&mut self, identity: u64) -> bool {
        // 只保留真正被折叠藏起的中间过程项，绝不因最终回答隐藏思考过程就把整轮收缩内容炸开。
        self.expand_round_identity(identity, false)
    }

    fn expand_round_identity(&mut self, identity: u64, include_reasoning: bool) -> bool {
        let raw_identity = identity & !ANCHOR_MARK_MASK;
        let Some(index) = self.items.iter().position(|(_, cache)| {
            cache.identity == raw_identity
                && (cache.round_hidden || include_reasoning && cache.round_hide_reasoning)
        }) else {
            return false;
        };
        for round in &mut self.live_rounds {
            let Some(start) = self
                .items
                .iter()
                .position(|(_, cache)| cache.identity == round.start)
            else {
                continue;
            };
            let end = round
                .end
                .and_then(|id| {
                    self.items
                        .iter()
                        .position(|(_, cache)| cache.identity == id)
                })
                .unwrap_or_else(|| self.items.len().saturating_sub(1));
            if (start..=end).contains(&index) {
                round.expanded = Some(true);
                self.invalidate_rendered();
                return true;
            }
        }
        let Some(has_more) = self.round_history_more else {
            return false;
        };
        let Some(round) = self
            .replay_round_projections(has_more)
            .into_iter()
            .enumerate()
            .find(|(proj_idx, round)| {
                let foldable = round.complete
                    || (!(has_more && *proj_idx == 0) && round.end == self.items.len());
                foldable && (round.start..round.end).contains(&index)
            })
            .map(|(_, round)| round)
        else {
            return false;
        };
        let Some(key) = self.items[round.start].1.replay_seq else {
            return false;
        };
        self.round_expanded.insert(key, true);
        self.invalidate_rendered();
        true
    }

    /// Click on the fold summary toggles that round and refreshes hide flags.
    pub(super) fn toggle_round_at_start(&mut self, start: usize) -> bool {
        let Some(identity) = self.items.get(start).map(|(_, cache)| cache.identity) else {
            return false;
        };
        if let Some(round) = self
            .live_rounds
            .iter_mut()
            .find(|round| round.start == identity)
        {
            round.expanded = Some(!round.expanded.unwrap_or(self.expand_settled_rounds));
            self.invalidate_rendered();
            self.refresh_replay_rounds();
            return true;
        }
        let Some(key) = self.items[start].1.replay_seq else {
            return false;
        };
        let expanded = self
            .round_expanded
            .get(&key)
            .copied()
            .unwrap_or(self.expand_settled_rounds);
        self.round_expanded.insert(key, !expanded);
        self.invalidate_rendered();
        self.refresh_replay_rounds();
        true
    }

    /// 键盘聚焦到轮次折叠摘要或只读探索组头时，按 Enter/Space 直接原地展开/收起。
    pub(crate) fn toggle_focused_fold_by_key(
        &mut self,
        key: u64,
        visibility: ToolCardVisibility,
    ) -> Option<usize> {
        let layout = self.transcript_layout(visibility);
        let block = layout.blocks().iter().find(|b| b.span.key == key)?;
        let anchor_row = block.span.start;
        match &block.slot {
            grouping::DisplaySlot::RoundFold { start } => {
                self.toggle_round_at_start(*start).then_some(anchor_row)
            }
            grouping::DisplaySlot::CollapsedGroup { anchor_id, .. }
            | grouping::DisplaySlot::ExpandedGroupHeader { anchor_id, .. } => {
                let id = *anchor_id;
                if !self.expanded_groups.remove(&id) {
                    self.expanded_groups.insert(id);
                }
                self.invalidate_rendered();
                Some(anchor_row)
            }
            grouping::DisplaySlot::Item { .. } => None,
        }
    }

    pub(crate) fn toggle_replay_round_at(
        &mut self,
        start: usize,
        end: usize,
        visibility: ToolCardVisibility,
    ) -> Option<usize> {
        let has_more = self.round_history_more?;
        let rounds = self.replay_round_projections(has_more);
        let prefix = grouping::item_prefix_rows(
            &self.items,
            visibility,
            &self.expanded_groups,
            &self.expanded_cards,
        );
        // 优先切换视口内最新/正在进行的实时轮次，避免顶部露出的上一轮抢占 F7 快捷键。
        for round in self.live_rounds.iter_mut().rev() {
            let Some(first) = self
                .items
                .iter()
                .position(|(_, cache)| cache.identity == round.start)
            else {
                continue;
            };
            let last = round
                .end
                .and_then(|id| {
                    self.items
                        .iter()
                        .position(|(_, cache)| cache.identity == id)
                })
                .unwrap_or_else(|| self.items.len().saturating_sub(1));
            let row = prefix[first];
            if row < end && prefix[last + 1] > start {
                let anchor = row + self.items[first].1.rendered.lines.len().saturating_sub(1);
                round.expanded = Some(!round.expanded.unwrap_or(self.expand_settled_rounds));
                self.invalidate_rendered();
                return Some(anchor);
            }
        }
        for (proj_idx, round) in rounds.into_iter().enumerate().rev() {
            if self
                .live_rounds
                .iter()
                .any(|live| live.start == self.items[round.start].1.identity)
            {
                continue;
            }
            let foldable =
                round.complete || (!(has_more && proj_idx == 0) && round.end == self.items.len());
            let row = prefix[round.start];
            let count = prefix[round.end] - row;
            if foldable && row < end && row + count > start {
                let cache = &self.items[round.start].1;
                let key = cache.replay_seq?;
                let anchor = row + cache.rendered.lines.len().saturating_sub(1);
                let expanded = self
                    .round_expanded
                    .get(&key)
                    .copied()
                    .unwrap_or(self.expand_settled_rounds);
                self.round_expanded.insert(key, !expanded);
                self.invalidate_rendered();
                return Some(anchor);
            }
        }
        None
    }
    pub(super) fn replay_round_projections(&self, has_more: bool) -> Vec<RoundProjection> {
        let mut rounds = Vec::new();
        let mut index = 0;
        let mut first_known = true;
        while index < self.items.len() {
            let Some(turn) = self.items[index].1.replay_turn else {
                index += 1;
                continue;
            };
            let start = index;
            while index < self.items.len() && self.items[index].1.replay_turn == Some(turn) {
                index += 1;
            }
            let end = index;
            let items = &self.items[start..end];
            let begins_with_user = matches!(
                items.first().map(|(item, _)| item),
                Some(ConversationItem::User { .. })
            );
            let terminal = items.iter().rposition(|(item, cache)| {
                matches!(item, ConversationItem::TurnEnd { .. }) && cache.replay_seq.is_some()
            });
            let response_end = terminal.map_or(items.len(), |position| position + 1);
            let final_answer = items[..response_end].iter().rposition(|(item, _)| matches!(item, ConversationItem::Assistant { text, tool_calls, .. } if !text.trim().is_empty() && tool_calls.is_empty())).map(|i| start + i);
            let complete = begins_with_user && terminal.is_some() && !(has_more && first_known);
            let estimated_duration_ms = terminal.filter(|_| complete).and_then(|last| {
                let start_time = items.first()?.1.replay_time_ms?;
                let end_time = items[last].1.replay_time_ms?;
                u64::try_from(end_time.checked_sub(start_time)?).ok()
            });
            if begins_with_user {
                rounds.push(RoundProjection {
                    turn,
                    start,
                    end,
                    final_answer,
                    complete,
                    estimated_duration_ms,
                });
            }
            first_known = false;
        }
        rounds
    }
    pub(in crate::tui) fn ready_round_summaries(&self) -> Option<std::sync::Arc<[RoundSummary]>> {
        self.cached_round_summaries.borrow().clone()
    }

    pub(crate) fn round_summaries(&self) -> std::sync::Arc<[RoundSummary]> {
        if let Some(summaries) = self.ready_round_summaries() {
            return summaries;
        }
        let summaries: std::sync::Arc<[RoundSummary]> = self.build_round_summaries().into();
        *self.cached_round_summaries.borrow_mut() = Some(summaries.clone());
        summaries
    }

    fn build_round_summaries(&self) -> Vec<RoundSummary> {
        let projections = self.replay_round_projections(false);
        let live_rounds = self.indexed_live_rounds();
        let mut next = projections.iter().peekable();
        let mut result: Vec<RoundSummary> = Vec::new();
        for (index, (item, cache)) in self.items.iter().enumerate() {
            if next.peek().is_some_and(|round| round.start == index) {
                let round = next.next().expect("peeked round");
                if let ConversationItem::User { text } = item
                    && !text.trim().is_empty()
                    && !live_rounds.contains_key(&index)
                {
                    result.push(RoundSummary {
                        turn: Some(round.turn),
                        identity: cache.identity,
                        start: index,
                        answer: round.final_answer.map(|i| (i, self.items[i].1.identity)),
                    });
                }
            }
            if let Some(&(end, _)) = live_rounds.get(&index)
                && matches!(item, ConversationItem::User { .. })
            {
                let answer = (index + 1..end).rev().find_map(|answer| {
                    let (item, cache) = &self.items[answer];
                    matches!(item, ConversationItem::Assistant { text, .. } if !text.trim().is_empty())
                        .then_some((answer, cache.identity))
                });
                result.push(RoundSummary {
                    turn: None,
                    identity: cache.identity,
                    start: index,
                    answer,
                });
            }
        }
        result
    }

    pub(in crate::tui) fn round_summary_preview(&self, round: &RoundSummary) -> (String, String) {
        let question = match self.round_item(round.start, round.identity) {
            Some(ConversationItem::User { text }) => round_preview(text),
            _ => return Default::default(),
        };
        let answer = match round
            .answer
            .and_then(|(index, identity)| self.round_item(index, identity))
        {
            Some(ConversationItem::Assistant { text, .. }) => round_preview(text),
            _ => String::new(),
        };
        (question, answer)
    }

    fn round_item(&self, index: usize, identity: u64) -> Option<&ConversationItem> {
        if let Some((item, cache)) = self.items.get(index)
            && cache.identity == identity
        {
            return Some(item);
        }
        self.items
            .iter()
            .find(|(_, cache)| cache.identity == identity)
            .map(|(item, _)| item)
    }

    fn indexed_live_rounds(&self) -> std::collections::BTreeMap<usize, (usize, &LiveRound)> {
        if self.live_rounds.is_empty() {
            return Default::default();
        }
        let indices: std::collections::HashMap<_, _> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, (_, cache))| (cache.identity, index))
            .collect();
        self.live_rounds
            .iter()
            .filter_map(|round| {
                let start = *indices.get(&round.start)?;
                let end = round
                    .end
                    .and_then(|id| indices.get(&id))
                    .map_or(self.items.len(), |index| index + 1);
                Some((start, (end, round)))
            })
            .collect()
    }
}

fn round_preview(text: &str) -> String {
    use unicode_segmentation::UnicodeSegmentation;

    // The workbench shows one row per turn. Keep its projection bounded even
    // when a single question or reply contains a very large pasted document.
    const MAX_PREVIEW_GRAPHEMES: usize = 256;
    if let Some((end, _)) = text.grapheme_indices(true).nth(MAX_PREVIEW_GRAPHEMES) {
        format!("{}…", text[..end].replace(['\r', '\n'], " "))
    } else {
        text.replace(['\r', '\n'], " ")
    }
}

pub(crate) struct TurnAnchor {
    pub identity: u64,
    pub row: usize,
    pub prompt: String,
    /// Right side of the pinned question: the send time while the turn is
    /// running, or only the settled duration afterwards.
    pub trail: String,
}

impl ConversationModel {
    pub(super) fn build_turn_anchors(
        &self,
        layout: &super::viewport::TranscriptLayout,
    ) -> Vec<TurnAnchor> {
        let mut starts = std::collections::BTreeSet::new();
        for round in self.replay_round_projections(self.round_history_more.unwrap_or(false)) {
            starts.insert(self.items[round.start].1.identity);
        }
        starts.extend(self.live_rounds.iter().map(|r| r.start));
        self.items
            .iter()
            .enumerate()
            .filter_map(|(index, (item, cache))| {
                let ConversationItem::User { text } = item else {
                    return None;
                };
                if !starts.contains(&cache.identity) {
                    return None;
                }
                Some(TurnAnchor {
                    identity: cache.identity,
                    row: layout.user_row(cache.identity)?,
                    prompt: text
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(256)
                        .collect(),
                    trail: self.sticky_trail(index),
                })
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn set_round_elapsed_for_test(&mut self, index: usize, elapsed_ms: u64) {
        if let Some(round) = self.live_rounds.get_mut(index) {
            round.elapsed_ms = Some(elapsed_ms);
            self.invalidate_rendered();
        }
    }

    fn sticky_trail(&self, index: usize) -> String {
        let cache = &self.items[index].1;
        if let Some(header) = &cache.round_header
            && !header.running
            && let Some(elapsed) = header.elapsed_ms
        {
            return clock_text(elapsed, self.locale);
        }
        if self.hide_message_time {
            return String::new();
        }
        let now = jiff::Zoned::now();
        cache
            .replay_time_ms
            .and_then(|time| timestamp::label(time, &now, self.hour12, self.locale))
            .unwrap_or_default()
    }
}

pub(in crate::tui) fn clock_text(elapsed_ms: u64, locale: LocaleContext) -> String {
    let total = elapsed_ms / 1000;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(locale.render(&UiMessage::new("round.clock_hours").arg("count", hours)));
    }
    if minutes > 0 {
        parts.push(locale.render(&UiMessage::new("round.clock_minutes").arg("count", minutes)));
    }
    if seconds > 0 || parts.is_empty() {
        parts.push(locale.render(&UiMessage::new("round.clock_seconds").arg("count", seconds)));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use clat_core::client_ports::presentation::UiMessage;

    fn user(seq: u64, turn: u64, text: &str) -> ReplayEvent {
        ReplayEvent::UserMessage {
            seq,
            turn,
            time_ms: seq as i64,
            text: text.into(),
            content_blocks: vec![],
            client_message_id: None,
            receipt: None,
        }
    }

    fn answer(seq: u64, turn: u64, text: &str) -> ReplayEvent {
        ReplayEvent::AssistantMessage {
            seq,
            turn,
            step: 1,
            time_ms: seq as i64,
            reasoning: None,
            text: text.into(),
            tool_calls: vec![],
            provider: String::new(),
            model: String::new(),
            replay_state: None,
        }
    }

    #[test]
    fn sticky_trail_shows_send_time_while_running_and_clock_time_once_settled() {
        use clat_core::client_ports::presentation::{Locale, LocaleContext};

        let mut model = ConversationModel::default();
        model.set_locale(LocaleContext::new(Locale::English));
        model.push_user("question".into());
        model.begin_live_round();
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        let running = model.turn_anchors(ToolCardVisibility::Collapsed);
        let now = jiff::Zoned::now();
        let expected = super::super::timestamp::label(
            model.items[0].1.replay_time_ms.unwrap(),
            &now,
            model.hour12(),
            model.locale,
        )
        .unwrap();
        assert_eq!(running[0].trail, expected);
        model.set_reading_preferences((false, true));
        assert!(
            model.turn_anchors(ToolCardVisibility::Collapsed)[0]
                .trail
                .is_empty()
        );

        model.set_reading_preferences((true, true));
        model.push_turn_end("completed".into());
        model.finish_live_round();
        model.set_round_elapsed_for_test(0, 7_388_000);
        model.ensure_rendered(80);
        assert_eq!(
            model.turn_anchors(ToolCardVisibility::Collapsed)[0].trail,
            "2h 3m 8s"
        );
        model.set_locale(LocaleContext::new(Locale::Simplified));
        assert_eq!(
            model.turn_anchors(ToolCardVisibility::Collapsed)[0].trail,
            "2 小时 3 分 8 秒"
        );
        model.set_locale(LocaleContext::new(Locale::Traditional));
        assert_eq!(
            model.turn_anchors(ToolCardVisibility::Collapsed)[0].trail,
            "2 小時 3 分 8 秒"
        );
        let english = LocaleContext::new(Locale::English);
        assert_eq!(clock_text(8_000, english), "8s");
        assert_eq!(clock_text(0, english), "0s");
        assert_eq!(clock_text(3 * 60 * 1000, english), "3m");
        assert_eq!(clock_text((2 * 3600 + 8) * 1000, english), "2h 8s");
    }

    #[test]
    fn settings_panel_process_default_keeps_manual_live_round_choice() {
        let mut model = ConversationModel::default();
        model.set_rounds_context(false);
        model.push_user("question".into());
        model.begin_live_round();
        model.push_assistant_for_test("intermediate");
        model.push_assistant_for_test("answer");
        model.push_turn_end("completed".into());
        model.finish_live_round();
        model.ensure_rendered(80);
        assert!(model.items[1].1.round_hidden);

        model.set_reading_preferences((true, true));
        model.ensure_rendered(80);
        assert!(!model.items[1].1.round_hidden);
        assert!(model.toggle_round_at_start(0));
        model.set_reading_preferences((false, true));
        model.ensure_rendered(80);
        assert!(model.items[1].1.round_hidden);
        assert!(!model.items[2].1.round_hidden);
    }

    #[test]
    fn live_round_folds_only_after_real_settlement_and_can_be_reopened() {
        let mut model = ConversationModel::default();
        model.push_user("question".into());
        model.begin_live_round();
        model.live_rounds[0].started =
            std::time::Instant::now() - std::time::Duration::from_secs(3);
        model.push_assistant_for_test("intermediate");
        model.push_user("steering".into());
        model.push_assistant_for_test("final answer");
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        assert!(model.items[0].1.round_header.as_ref().unwrap().running);
        assert!(!model.items[1].1.round_hidden);
        let summaries = model.round_summaries();
        assert_eq!(summaries.len(), 1);
        assert_eq!(
            model.round_summary_preview(&summaries[0]),
            ("question".into(), "final answer".into())
        );
        model.push_turn_end("completed".into());
        model.finish_live_round();
        model.ensure_rendered(80);
        let header = model.items[0].1.round_header.as_ref().unwrap();
        assert!(!header.running);
        assert!(header.elapsed_ms.unwrap() >= 3000);
        assert!(model.items[1].1.round_hidden);
        assert!(!model.items[2].1.round_hidden);
        assert!(!model.items[3].1.round_hidden);
        let lines = model.visible_lines(0, 40, 80, ToolCardVisibility::Collapsed);
        let suffix = model.items[0]
            .1
            .round_header
            .as_ref()
            .unwrap()
            .suffix(model.locale);
        let rendered: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();
        let status = rendered
            .iter()
            .find(|row| row.contains("completed"))
            .expect("turn status");
        assert!(
            status.contains(&suffix),
            "duration follows the closing status: {status}"
        );
        assert!(
            rendered
                .iter()
                .take_while(|row| !row.contains("completed"))
                .all(|row| !row.contains(suffix.trim())),
            "the question no longer carries the duration line: {rendered:?}"
        );
        assert!(!status.contains('▸') && !status.contains('▾'));
        let fold = rendered
            .iter()
            .position(|row| row.starts_with("+ "))
            .expect("folded work is its own line");
        assert!(rendered[fold - 1].is_empty(), "blank above the summary");
        assert!(rendered[fold + 1].is_empty(), "blank below the summary");
        assert!(rendered.iter().all(|row| !row.contains("intermediate")));
        let identity = model.items[1].1.identity;
        assert!(model.expand_round_for_identity(identity));
        model.ensure_rendered(80);
        assert!(!model.items[1].1.round_hidden);
        let opened = plain_rows(&mut model);
        assert!(opened.iter().any(|row| row.starts_with("- ")));
        assert!(opened.iter().any(|row| row.contains("intermediate")));
    }

    #[test]
    fn round_fold_summary_has_no_elevated_user_background() {
        let mut model = ConversationModel::default();
        model.set_rounds_context(false);
        model.push_user("question".into());
        model.begin_live_round();
        model.open_tool_card(
            "t1".into(),
            "read_file".into(),
            serde_json::json!({"path": "README.md"}),
        );
        model.settle_tool_card(
            "t1",
            CardState::Settled {
                output: serde_json::json!("ok"),
                is_error: false,
            },
        );
        model.push_assistant_for_test("final answer");
        model.finish_live_round();
        let spans = model.block_spans(60, ToolCardVisibility::Collapsed);
        let opening = spans
            .iter()
            .find(|span| span.index == 0 && span.key & 1 == 0)
            .expect("opening user question span");
        let fold = spans
            .iter()
            .find(|span| span.key & 1 == 1)
            .expect("round fold summary span");
        // 灰色背景带（Elevated）仅归提问栏专有；缩略总结条必须保持无底色。
        assert_eq!(
            model.viewport_block(Some(opening), &[]).background,
            crate::tui::scrollback::BlockBackground::Elevated
        );
        assert_eq!(
            model.viewport_block(Some(fold), &[]).background,
            crate::tui::scrollback::BlockBackground::None
        );
    }

    #[test]
    fn mid_turn_user_drops_the_question_band_and_the_next_turn_keeps_it() {
        let mut model = ConversationModel::default();
        model.push_user("question".into());
        model.begin_live_round();
        model.push_assistant_for_test("working");
        model.push_user("wait".into());
        model.ensure_rendered(40);
        let question = line_text(&model.items[0].1.rendered.lines);
        let steering = line_text(&model.items[2].1.rendered.lines);
        assert!(question.contains(crate::tui::glyphs::prompt_arrow()));
        assert!(question.contains(&" ".repeat(40)));
        assert!(steering.contains(crate::tui::glyphs::steer_mark()));
        assert!(!steering.contains(&" ".repeat(40)));
        if crate::tui::glyphs::steer_mark() != crate::tui::glyphs::prompt_arrow() {
            assert!(!steering.contains(crate::tui::glyphs::prompt_arrow()));
        }
        let band = theme::style(theme::Role::UserBlock);
        assert!(
            model.items[0]
                .1
                .rendered
                .lines
                .iter()
                .any(|line| line.spans.iter().any(|span| span.style == band))
        );
        assert!(
            model.items[2]
                .1
                .rendered
                .lines
                .iter()
                .all(|line| line.spans.iter().all(|span| span.style != band))
        );
        let spans = model.block_spans(40, ToolCardVisibility::Collapsed);
        let steer = spans
            .iter()
            .find(|span| span.index == 2)
            .expect("steering block");
        assert_eq!(
            model.viewport_block(Some(steer), &[]).background,
            crate::tui::scrollback::BlockBackground::None
        );
        let rails = model.accent_rails(0, 20, ToolCardVisibility::Collapsed, 0);
        assert_eq!(
            rails
                .iter()
                .filter(|(_, span)| span.content.contains(crate::tui::glyphs::accent_bar()))
                .count(),
            3,
            "only the opening question keeps the accent rail"
        );

        let mut replay = ConversationModel::from_replay(&[
            user(1, 7, "question"),
            answer(2, 7, "working"),
            user(3, 7, "wait"),
            user(4, 8, "next question"),
        ]);
        replay.ensure_rendered(40);
        assert!(
            line_text(&replay.items[2].1.rendered.lines).contains(crate::tui::glyphs::steer_mark())
        );
        assert!(
            line_text(&replay.items[3].1.rendered.lines)
                .contains(crate::tui::glyphs::prompt_arrow())
        );
    }

    #[test]
    fn folded_round_counts_hidden_work_and_click_opens_it() {
        let mut model = ConversationModel::default();
        model.push_user("question".into());
        model.begin_live_round();
        model.push_assistant_for_test("intermediate");
        for (id, tool) in [
            ("r", "read_file"),
            ("c", "run_command"),
            ("s", "bash"),
            ("q", "ask_user"),
        ] {
            model.push_item(ConversationItem::ToolCard {
                call_id: id.into(),
                tool: tool.into(),
                arguments: serde_json::json!({}),
                state: CardState::Settled {
                    output: serde_json::json!({}),
                    is_error: false,
                },
            });
        }
        model.push_assistant_for_test("final answer");
        model.push_turn_end("completed".into());
        model.finish_live_round();
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        let lines = plain_rows(&mut model);
        let fold = lines
            .iter()
            .position(|row| row.starts_with("+ "))
            .expect("summary");
        let phrase = |key: &str| model.locale.render(&UiMessage::new(key).arg("count", 1u64));
        let row = &lines[fold];
        let at = |key: &str| row.find(phrase(key).as_str()).expect(key);
        let thought = at("round.fold_thought");
        let command = at("round.fold_command");
        let shell = at("round.fold_shell");
        let read = at("round.fold_read");
        assert!(thought < command && command < shell && shell < read);
        assert!(!row.contains(&phrase("round.fold_tool")));
        assert!(lines[fold - 1].is_empty() && lines[fold + 1].is_empty());
        let hidden = |name: &str| {
            model.items.iter().any(|(item, cache)| {
                matches!(item, ConversationItem::ToolCard { tool, .. } if tool == name)
                    && cache.round_hidden
            })
        };
        assert!(hidden("read_file") && hidden("run_command") && hidden("bash"));
        assert!(!hidden("ask_user"));
        assert!(
            model
                .toggle_tool_or_group_at_row(fold, ToolCardVisibility::Collapsed)
                .is_some()
        );
        let opened = plain_rows(&mut model);
        assert!(opened[fold].starts_with("- "));
        assert!(opened.iter().any(|row| row.contains("intermediate")));
    }

    fn line_text(lines: &[ratatui::text::Line<'_>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn plain_rows(model: &mut ConversationModel) -> Vec<String> {
        model
            .visible_lines(0, 80, 80, ToolCardVisibility::Collapsed)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn replay_backed_live_round_has_one_navigation_entry_and_one_fold_state() {
        let mut model = ConversationModel::from_replay(&[user(1, 3, "question")]);
        model.set_rounds_context(false);
        assert!(!model.begin_live_replay_round(2));
        assert!(model.begin_live_replay_round(3));
        model.apply_replay(&[answer(2, 3, "working"), answer(3, 3, "answer")]);
        model.ensure_rendered(80);
        assert!(model.items[0].1.round_header.as_ref().unwrap().running);
        model.apply_replay(&[ReplayEvent::TurnEnded {
            seq: 4,
            turn: 3,
            time_ms: 4,
            reason: crate::session::replay::ReplayTurnEnd::Completed,
        }]);
        model.finish_live_round();
        model.ensure_rendered(80);
        assert_eq!(model.round_summaries().len(), 1);
        assert!(model.items[1].1.round_hidden);
        assert!(
            model
                .toggle_replay_round_at(0, usize::MAX, ToolCardVisibility::Collapsed)
                .is_some()
        );
        model.ensure_rendered(80);
        assert!(!model.items[1].1.round_hidden);
    }

    #[test]
    fn disconnected_live_round_stops_clock_without_inventing_terminal() {
        let mut model = ConversationModel::default();
        model.push_user("question".into());
        model.begin_live_round();
        model.push_assistant_for_test("working");
        model.stop_live_clock();
        assert!(!model.live_clock_running());
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        assert!(model.items[0].1.round_header.as_ref().unwrap().running);
        assert!(!model.items[1].1.round_hidden);
    }

    #[test]
    fn round_navigation_uses_replay_identity_and_ignores_steering() {
        let events = [
            user(1, 1, "first"),
            answer(2, 1, "intermediate"),
            user(3, 1, "steering"),
            answer(4, 1, "final"),
            user(5, 2, "second"),
            answer(6, 2, "answer"),
        ];
        let mut model = ConversationModel::from_replay(&events);
        let rounds = model.round_summaries();
        model.ensure_rendered(80);
        assert_eq!(rounds.len(), 2);
        assert_eq!(
            model.round_summary_preview(&rounds[0]),
            ("first".into(), "final".into())
        );
        assert_eq!(model.round_summary_preview(&rounds[1]).0, "second");
        assert!(
            model.row_for_anchor((rounds[1].identity, 0), ToolCardVisibility::Collapsed)
                > model.row_for_anchor((rounds[0].identity, 0), ToolCardVisibility::Collapsed)
        );
    }

    #[test]
    fn unknown_turns_and_orphaned_answers_are_not_invented() {
        let events = [
            user(1, 0, "unknown"),
            answer(2, 2, "orphaned answer"),
            user(3, 3, "known question"),
            answer(4, 3, "known answer"),
        ];
        let model = ConversationModel::from_replay(&events);
        let rounds = model.round_summaries();
        assert_eq!(rounds.len(), 1);
        assert_eq!(rounds[0].turn, Some(3));
        assert_eq!(model.round_summary_preview(&rounds[0]).0, "known question");
    }

    #[test]
    fn replay_boundaries_require_terminal_and_do_not_fold_a_partial_first_page() {
        let end = |seq, turn, time_ms| ReplayEvent::TurnEnded {
            seq,
            turn,
            time_ms,
            reason: crate::session::replay::ReplayTurnEnd::Completed,
        };
        let events = [
            user(1, 1, "question"),
            answer(2, 1, "draft"),
            user(3, 1, "steer"),
            answer(4, 1, "final"),
            end(5, 1, 5001),
            user(6, 2, "running"),
            answer(7, 2, "partial"),
        ];
        let model = ConversationModel::from_replay(&events);
        let rounds = model.replay_round_projections(false);
        assert_eq!(rounds.len(), 2);
        assert!(rounds[0].complete);
        assert_eq!(rounds[0].estimated_duration_ms, Some(5000));
        assert_eq!(rounds[0].final_answer, Some(3));
        assert!(!rounds[1].complete);
        let partial = &model.replay_round_projections(true)[0];
        assert!(!partial.complete);
        assert_eq!(partial.estimated_duration_ms, None);
    }

    #[test]
    fn missing_or_reversed_timestamps_never_invent_duration() {
        let end = ReplayEvent::TurnEnded {
            seq: 3,
            turn: 1,
            time_ms: 0,
            reason: crate::session::replay::ReplayTurnEnd::Completed,
        };
        let model =
            ConversationModel::from_replay(&[user(1, 1, "question"), answer(2, 1, "answer"), end]);
        let round = &model.replay_round_projections(false)[0];
        assert!(round.complete);
        assert_eq!(round.estimated_duration_ms, None);
        let end = ReplayEvent::TurnEnded {
            seq: 4,
            turn: 1,
            time_ms: 1,
            reason: crate::session::replay::ReplayTurnEnd::Completed,
        };
        let mut question = user(1, 1, "question");
        if let ReplayEvent::UserMessage { time_ms, .. } = &mut question {
            *time_ms = 200;
        }
        let model = ConversationModel::from_replay(&[
            question,
            answer(2, 1, "answer"),
            end,
            answer(5, 1, "late"),
        ]);
        let round = &model.replay_round_projections(false)[0];
        assert_eq!(round.estimated_duration_ms, None);
        assert_eq!(round.final_answer, Some(1));
    }

    #[test]
    fn folded_turn_keeps_approval_and_question_but_hides_retries() {
        use crate::session::replay::ReplayRetryFailure;
        let events = vec![
            user(1, 1, "question"),
            ReplayEvent::PermissionChecked {
                seq: 2,
                turn: 1,
                time_ms: 2,
                tool: "write_file".into(),
                decision: crate::PermissionDecision::Deny {
                    reason: "user declined".into(),
                },
            },
            ReplayEvent::RetryScheduled {
                seq: 3,
                turn: 1,
                step: 1,
                time_ms: 3,
                retry: 1,
                max_retries: 2,
                delay_ms: 10,
                failure: ReplayRetryFailure {
                    message: "temporary".into(),
                    code: "transport".into(),
                    provider_retry_after_ms: None,
                },
            },
            ReplayEvent::ToolRequested {
                seq: 4,
                turn: 1,
                time_ms: 4,
                call: crate::ToolCall {
                    id: "question-call".into(),
                    name: "ask_user".into(),
                    arguments: serde_json::json!({"question":"Which choice?"}),
                },
            },
            ReplayEvent::ToolFinished {
                seq: 5,
                turn: 1,
                time_ms: 5,
                call_id: "question-call".into(),
                tool: "ask_user".into(),
                output: serde_json::json!({"answer":"yes"}),
                is_error: false,
                content_blocks: vec![],
            },
            answer(6, 1, "final"),
            ReplayEvent::TurnEnded {
                seq: 7,
                turn: 1,
                time_ms: 7,
                reason: crate::session::replay::ReplayTurnEnd::Completed,
            },
        ];
        let mut model = ConversationModel::from_replay(&events);
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        let permission = model
            .items
            .iter()
            .find(|(_, cache)| cache.replay_seq == Some(2))
            .unwrap();
        assert!(!permission.1.round_hidden);
        let retry = model
            .items
            .iter()
            .find(|(_, cache)| cache.replay_seq == Some(3))
            .unwrap();
        assert!(retry.1.round_hidden);
        let question = model
            .items
            .iter()
            .find(|(_, cache)| cache.replay_seq == Some(4))
            .unwrap();
        assert!(!question.1.round_hidden);
        assert!(item_row_count(&question.0, &question.1, ToolCardVisibility::Hidden) > 0);
        let id = retry.1.identity;
        assert!(model.expand_round_for_identity(id));
        model.ensure_rendered(80);
        assert!(
            !model
                .items
                .iter()
                .find(|(_, cache)| cache.identity == id)
                .unwrap()
                .1
                .round_hidden
        );
    }

    #[test]
    fn commentary_text_is_not_chosen_as_final_answer() {
        let end = ReplayEvent::TurnEnded {
            seq: 4,
            turn: 1,
            time_ms: 4000,
            reason: crate::session::replay::ReplayTurnEnd::Completed,
        };
        let mut commentary = answer(2, 1, "checking files");
        if let ReplayEvent::AssistantMessage { tool_calls, .. } = &mut commentary {
            tool_calls.push(crate::ToolCall {
                id: "c1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({}),
            });
        }
        let mut model = ConversationModel::from_replay(&[
            user(1, 1, "question"),
            commentary,
            answer(3, 1, "final"),
            end,
        ]);
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        assert!(
            model.items[1].1.round_hidden,
            "commentary folds into the process"
        );
        assert!(!model.items[2].1.round_hidden, "final answer stays exposed");
    }

    #[test]
    fn completed_replay_folds_process_but_keeps_steering_and_answer_searchable() {
        let end = ReplayEvent::TurnEnded {
            seq: 5,
            turn: 1,
            time_ms: 5000,
            reason: crate::session::replay::ReplayTurnEnd::Error {
                message: "failed".into(),
                hint: None,
            },
        };
        let mut final_answer = answer(4, 1, "final");
        if let ReplayEvent::AssistantMessage { reasoning, .. } = &mut final_answer {
            *reasoning = Some("private reasoning".into());
        }
        let mut model = ConversationModel::from_replay(&[
            user(1, 1, "question"),
            answer(2, 1, "draft needle"),
            user(3, 1, "steering"),
            final_answer,
            end,
        ]);
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        assert!(model.items[1].1.round_hidden);
        assert!(!model.items[2].1.round_hidden);
        assert!(!model.items[3].1.round_hidden);
        assert!(model.items[3].1.round_hide_reasoning);
        assert!(!model.items[4].1.round_hidden);
        let hits = model.find_body("needle", 80, ToolCardVisibility::Collapsed);
        assert_eq!(hits.len(), 1);
        assert!(model.expand_round_for_identity(hits[0].identity));
        model.ensure_rendered(80);
        assert!(!model.items[1].1.round_hidden);
        assert!(!model.items[3].1.round_hide_reasoning);
        assert!(
            model
                .toggle_replay_round_at(0, usize::MAX, ToolCardVisibility::Collapsed)
                .is_some()
        );
        model.ensure_rendered(80);
        assert!(model.items[1].1.round_hidden);
    }

    #[test]
    fn older_page_keeps_item_anchor_and_reveals_newly_foldable_process() {
        let end = ReplayEvent::TurnEnded {
            seq: 15,
            turn: 1,
            time_ms: 15,
            reason: crate::session::replay::ReplayTurnEnd::Completed,
        };
        let mut model = ConversationModel::from_replay(&[
            user(10, 1, "steer"),
            answer(11, 1, "reading this"),
            answer(12, 1, "final"),
            end,
        ]);
        model.set_rounds_context(true);
        model.ensure_rendered(40);
        let identity = model.items[1].1.identity;
        let anchor = (identity, 0);
        assert!(
            model
                .row_for_anchor(anchor, ToolCardVisibility::Collapsed)
                .is_some()
        );
        model.prepend_replay(&[user(1, 1, "original"), answer(2, 1, "earlier")]);
        model.set_rounds_context(false);
        model.ensure_rendered(40);
        assert!(
            model
                .row_for_anchor(anchor, ToolCardVisibility::Collapsed)
                .is_none()
        );
        assert!(model.expand_round_for_identity(identity));
        model.ensure_rendered(40);
        let row = model
            .row_for_anchor(anchor, ToolCardVisibility::Collapsed)
            .unwrap();
        assert!(
            model
                .row_plain_text(row, 40, ToolCardVisibility::Collapsed)
                .contains("reading this")
        );
    }

    #[test]
    fn failed_tool_result_folds_on_completed_round_and_stays_visible_on_failed_round_or_expand() {
        let make_events = |reason: crate::session::replay::ReplayTurnEnd| {
            [
                user(1, 1, "question"),
                ReplayEvent::ToolRequested {
                    seq: 2,
                    turn: 1,
                    time_ms: 2,
                    call: ToolCall {
                        id: "call".into(),
                        name: "run_command".into(),
                        arguments: serde_json::json!({}),
                    },
                },
                ReplayEvent::ToolFinished {
                    seq: 3,
                    turn: 1,
                    time_ms: 3,
                    call_id: "call".into(),
                    tool: "run_command".into(),
                    output: serde_json::json!("diagnostic"),
                    is_error: true,
                    content_blocks: vec![],
                },
                answer(4, 1, "answer"),
                ReplayEvent::TurnEnded {
                    seq: 5,
                    turn: 1,
                    time_ms: 5,
                    reason,
                },
            ]
        };

        // 正常完成（Completed）的轮次：已自愈的失败工具卡折叠进过程，摘要计数包含失败项；
        // 展开该轮后即便全局隐藏工具卡依然可见。
        let completed_events = make_events(crate::session::replay::ReplayTurnEnd::Completed);
        let mut completed = ConversationModel::from_replay(&completed_events);
        completed.set_rounds_context(false);
        completed.ensure_rendered(80);
        let (_, cache) = &completed.items[1];
        assert!(
            cache.round_hidden,
            "completed round must fold recovered tool error"
        );
        let rows = plain_rows(&mut completed).join("\n");
        assert!(
            rows.contains("1 failed"),
            "fold summary should softly note failed count: {rows}"
        );
        assert!(completed.toggle_round_at_start(0));
        completed.ensure_rendered(80);
        let (item, cache) = &completed.items[1];
        assert!(!cache.round_hidden);
        assert!(item_row_count(item, cache, ToolCardVisibility::Hidden) > 0);

        // 异常失败（Error）的轮次：失败工具卡必须保持外露以便一眼排查。
        let failed_events = make_events(crate::session::replay::ReplayTurnEnd::Error {
            message: "boom".into(),
            hint: None,
        });
        let mut failed = ConversationModel::from_replay(&failed_events);
        failed.set_rounds_context(false);
        failed.ensure_rendered(80);
        assert!(
            !failed.items[1].1.round_hidden,
            "failed round must keep tool error exposed"
        );
    }

    #[test]
    fn expanded_exploration_group_anchor_roundtrips_every_row_without_jumping_to_header() {
        let mut model = ConversationModel::default();
        model.open_tool_card(
            "c1".into(),
            "read_file".into(),
            serde_json::json!({"path": "a.rs"}),
        );
        model.open_tool_card(
            "c2".into(),
            "search".into(),
            serde_json::json!({"query": "foo"}),
        );
        for id in ["c1", "c2"] {
            model.settle_tool_card(
                id,
                CardState::Settled {
                    output: serde_json::json!("ok"),
                    is_error: false,
                },
            );
        }
        model.ensure_rendered(80);
        // 展开探索组（槽位依次为组头、首卡、次卡）。
        assert!(
            model
                .toggle_tool_or_group_at_row(0, ToolCardVisibility::Collapsed)
                .is_some()
        );
        model.ensure_rendered(80);
        let total = model.total_lines(ToolCardVisibility::Collapsed);
        assert!(total >= 5, "expanded group must have header + two cards");
        // 组头与首卡均必须各自正反向定位回原行。
        for row in 0..total {
            let anchor = model
                .row_anchor(row, ToolCardVisibility::Collapsed)
                .unwrap_or_else(|| panic!("row {row} must yield an anchor"));
            let mapped = model
                .row_for_anchor(anchor, ToolCardVisibility::Collapsed)
                .unwrap_or_else(|| panic!("anchor {anchor:?} must map back"));
            assert_eq!(
                mapped, row,
                "row {row} anchor {anchor:?} jumped to {mapped}"
            );
        }
    }

    #[test]
    fn live_round_hides_internal_tools_and_reasoning_while_showing_prose_until_settlement() {
        let mut model = ConversationModel::default();
        model.set_rounds_context(false);
        model.push_user("帮我排查默认值".into());
        model.begin_live_round();

        // 1. 纯思考步骤（无自然语言正文）在进行中默认完全隐藏，不占正文行。
        model.open_stream_assistant("deepseek", "deepseek-v4");
        model.append_stream_reasoning("internal thought 1");
        model.ensure_rendered(80);
        assert!(
            model.items[1].1.round_hidden,
            "thinking-only assistant must stay hidden while running"
        );
        let rows = plain_rows(&mut model);
        assert!(
            rows.iter().any(|row| row.starts_with("+ ")),
            "running round exposes a single fold entry once internal work exists: {rows:?}"
        );
        assert!(rows.iter().all(|row| !row.contains("internal thought 1")));

        // 2. 同一流式气泡开始输出自然语言阶段总结时，立即浮现正文且隐藏其思考行。
        model.append_stream_text("我先梳理思考档位默认值路径。");
        model.ensure_rendered(80);
        assert!(
            !model.items[1].1.round_hidden,
            "prose progress update must surface immediately while running"
        );
        assert!(
            model.items[1].1.round_hide_reasoning,
            "prose progress update must hide inline reasoning"
        );
        let rows = plain_rows(&mut model);
        assert!(
            rows.iter()
                .any(|row| row.contains("我先梳理思考档位默认值路径"))
        );
        assert!(rows.iter().all(|row| !row.contains("internal thought 1")));

        // 3. 进行中的工具卡（Pending、成功、可自愈失败）默认隐藏；权限拒绝与 ask_user 保持外露。
        model.open_tool_card(
            "t_read".into(),
            "read_file".into(),
            serde_json::json!({"path": "src/main.rs"}),
        );
        model.open_tool_card(
            "t_err".into(),
            "exec_command".into(),
            serde_json::json!({"command": "false"}),
        );
        model.settle_tool_card(
            "t_err",
            CardState::Settled {
                output: serde_json::json!({"error": "temporary"}),
                is_error: true,
            },
        );
        model.open_tool_card(
            "t_deny".into(),
            "write_file".into(),
            serde_json::json!({"path": "a.txt"}),
        );
        model.settle_tool_card(
            "t_deny",
            CardState::Denied {
                reason: "user denied".into(),
            },
        );
        model.open_tool_card(
            "t_ask".into(),
            "ask_user".into(),
            serde_json::json!({"question": "继续？"}),
        );
        model.ensure_rendered(80);
        assert!(
            model.items[2].1.round_hidden,
            "pending tool hidden while running"
        );
        assert!(
            model.items[3].1.round_hidden,
            "in-flight recoverable tool error hidden while running"
        );
        assert!(
            !model.items[4].1.round_hidden,
            "denied tool must stay exposed while running"
        );
        assert!(
            !model.items[5].1.round_hidden,
            "ask_user must stay exposed while running"
        );

        // 4. 进行中点击总折叠入口可原地展开/收起内部思考与工具。
        let rows = plain_rows(&mut model);
        let fold = rows
            .iter()
            .position(|row| row.starts_with("+ "))
            .expect("running fold line");
        assert!(
            model
                .toggle_tool_or_group_at_row(fold, ToolCardVisibility::Collapsed)
                .is_some()
        );
        model.ensure_rendered(80);
        assert!(
            !model.items[2].1.round_hidden,
            "manual expand shows pending tool"
        );
        assert!(
            !model.items[1].1.round_hide_reasoning,
            "manual expand shows reasoning"
        );
        assert!(model.toggle_round_at_start(0));
        model.ensure_rendered(80);
        assert!(
            model.items[2].1.round_hidden,
            "second toggle re-hides running tools"
        );

        // 5. 最终回答落定并正常完成：之前的阶段总结一并收进总折叠区，仅保留最终回答。
        model.settle_tool_card(
            "t_read",
            CardState::Settled {
                output: serde_json::json!({"content": "ok"}),
                is_error: false,
            },
        );
        model.push_assistant_for_test("已定位并修复默认值逻辑。");
        model.push_turn_end("completed".into());
        model.finish_live_round();
        model.ensure_rendered(80);
        assert!(
            model.items[1].1.round_hidden,
            "commentary folds once turn completes"
        );
        assert!(model.items[2].1.round_hidden, "settled read stays folded");
        assert!(
            model.items[3].1.round_hidden,
            "recovered tool error stays folded"
        );
        assert!(!model.items[4].1.round_hidden, "denied tool stays exposed");
        assert!(!model.items[6].1.round_hidden, "final answer stays visible");
    }

    #[test]
    fn live_round_find_and_viewport_toggle_expand_hidden_running_items() {
        let mut model = ConversationModel::default();
        model.set_rounds_context(false);
        model.push_user("question".into());
        model.begin_live_round();
        model.open_tool_card(
            "c1".into(),
            "read_file".into(),
            serde_json::json!({"path": "secret_needle.rs"}),
        );
        model.settle_tool_card(
            "c1",
            CardState::Settled {
                output: serde_json::json!("secret_needle_body"),
                is_error: false,
            },
        );
        model.ensure_rendered(80);
        assert!(model.items[1].1.round_hidden);

        // 全文查找命中进行中被隐藏的工具时，可以自动展开该运行中轮次。
        let tool_id = model.items[1].1.identity;
        assert!(model.expand_round_for_identity(tool_id));
        model.ensure_rendered(80);
        assert!(!model.items[1].1.round_hidden);

        // 快捷键视口切换可重新收起该进行中轮次。
        assert!(
            model
                .toggle_replay_round_at(0, usize::MAX, ToolCardVisibility::Collapsed)
                .is_some()
        );
        model.ensure_rendered(80);
        assert!(model.items[1].1.round_hidden);

        // 切换为“全部步骤”全局偏好时，进行中轮次全部展开。
        model.set_reading_preferences((true, true));
        model.live_rounds[0].expanded = None;
        model.ensure_rendered(80);
        assert!(!model.items[1].1.round_hidden);
    }

    #[test]
    fn active_replay_tail_folds_internal_tools_on_reconnect() {
        let mut commentary = answer(2, 1, "正在核对配置。");
        if let ReplayEvent::AssistantMessage { reasoning, .. } = &mut commentary {
            *reasoning = Some("hidden reasoning".into());
        }
        let events = vec![
            user(1, 1, "check"),
            commentary,
            ReplayEvent::ToolRequested {
                seq: 3,
                turn: 1,
                time_ms: 3,
                call: crate::ToolCall {
                    id: "c1".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({"path": "a.rs"}),
                },
            },
        ];
        let mut model = ConversationModel::from_replay(&events);
        model.set_rounds_context(false);
        model.ensure_rendered(80);
        assert!(
            !model.items[1].1.round_hidden,
            "prose update visible on reconnect"
        );
        assert!(
            model.items[1].1.round_hide_reasoning,
            "reasoning hidden on reconnect"
        );
        assert!(
            model.items[2].1.round_hidden,
            "running tool hidden on reconnect"
        );
        assert!(model.toggle_round_at_start(0));
        model.ensure_rendered(80);
        assert!(
            !model.items[2].1.round_hidden,
            "toggle opens active replay tail"
        );
    }

    #[test]
    fn f7_prioritizes_active_round_and_focused_fold_toggles_by_key() {
        let mut model = ConversationModel::default();
        model.set_rounds_context(false);

        // 第 1 轮（已结束）
        model.push_user("older question".into());
        model.begin_live_round();
        model.open_tool_card(
            "t1".into(),
            "read_file".into(),
            serde_json::json!({"path": "old.rs"}),
        );
        model.settle_tool_card(
            "t1",
            CardState::Settled {
                output: serde_json::json!("ok"),
                is_error: false,
            },
        );
        model.push_assistant_for_test("older answer");
        model.push_turn_end("completed".into());
        model.finish_live_round();

        // 第 2 轮（当前进行中）
        model.push_user("active question".into());
        model.begin_live_round();
        model.open_tool_card(
            "t2".into(),
            "exec_command".into(),
            serde_json::json!({"command": "cargo test"}),
        );
        model.ensure_rendered(80);

        let old_tool = model
            .items
            .iter()
            .position(|(item, _)| matches!(item, ConversationItem::ToolCard { call_id, .. } if call_id == "t1"))
            .unwrap();
        let active_tool = model
            .items
            .iter()
            .position(|(item, _)| matches!(item, ConversationItem::ToolCard { call_id, .. } if call_id == "t2"))
            .unwrap();
        assert!(model.items[old_tool].1.round_hidden);
        assert!(model.items[active_tool].1.round_hidden);

        // 两轮同时在视口内时，F7 必须优先展开当前活跃轮次而非旧轮次。
        assert!(
            model
                .toggle_replay_round_at(0, usize::MAX, ToolCardVisibility::Collapsed)
                .is_some()
        );
        model.ensure_rendered(80);
        assert!(
            !model.items[active_tool].1.round_hidden,
            "F7 must toggle active round first"
        );
        assert!(
            model.items[old_tool].1.round_hidden,
            "older round must remain untouched"
        );

        // 键盘焦点落在 RoundFold 摘要行上时，Enter/Space 通过 key 原地收起/展开。
        let active_user = model
            .items
            .iter()
            .position(|(item, _)| matches!(item, ConversationItem::User { text } if text == "active question"))
            .unwrap();
        let fold_key = (model.items[active_user].1.identity << 1) | 1;
        assert!(
            model
                .toggle_focused_fold_by_key(fold_key, ToolCardVisibility::Collapsed)
                .is_some()
        );
        model.ensure_rendered(80);
        assert!(
            model.items[active_tool].1.round_hidden,
            "focused fold toggle collapses active round in place"
        );
    }
}
