//! 会话转录模型（TUI 重构架构级 P0-0，DSH `renderEvent` 的对应物）。
//!
//! 单一装配：live `RunEvent` 流与 journal `ReplayEvent` 回放汇入同一组
//! item 构造器，UI 不持有独立 durable 转录状态（G2/G8）。渲染是
//! `(state, width) → lines` 的纯函数，逐 item 缓存：命中当且仅当内容
//! 代数与宽度未变，任何 mutator 置脏，宽度变化全部失效（G3）——
//! 每帧只克隆视口行，不再全量深拷贝。
//!
//! reasoning 默认以一行 Think 摘要披露、Ctrl+R 展开正文；工具调用则
//! 由工具卡呈现。两者都只消费既有事件，不建立前端持久状态。

use crate::RunEvent;
use crate::ToolCall;
use crate::model::ModelEvent;
use crate::session::replay::{ReplayEvent, ReplayTurnEnd};
use crate::tui::markdown::{
    RenderedTableBar, TableCopyFormat, TableData, render_markdown, render_markdown_streaming,
    render_markdown_with_tables,
};
use crate::tui::theme;
use crate::tui::tool_argument_lines_localized;
use crate::tui::wrap_text;
use clat_core::client_ports::presentation::{LocaleContext, UiMessage};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use std::collections::VecDeque;
use unicode_width::UnicodeWidthStr;
mod find;
mod grouping;
mod rail;
mod rounds;
mod timestamp;
mod viewport;
pub(super) use viewport::ViewportReading;

pub(crate) use find::BodyMatch;
pub(crate) use rounds::RoundSummary;
pub(super) use rounds::TurnAnchor;
pub(in crate::tui) use timestamp::style as message_time_style;

/// 工具卡状态：`Pending`（○ 模型已发起）→ `Settled`（● 已有结果）或
/// `Denied`（权限拒绝——journal 拒绝路径无 tool/call，回放侧以
/// isError 结果呈现，对拍按"错误类"归一）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CardState {
    Pending,
    Settled { output: Value, is_error: bool },
    Denied { reason: String },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ConversationItem {
    User {
        text: String,
    },
    Assistant {
        text: String,
        reasoning: Option<String>,
        reasoning_running: bool,
        tool_calls: Vec<ToolCall>,
        provider: String,
        model: String,
    },
    ToolCard {
        call_id: String,
        tool: String,
        arguments: Value,
        state: CardState,
    },
    /// 压缩摘要（journal 的 compaction/summary 与 replace 载体各产生一项，
    /// 与旧 TranscriptUnit 的 keeps-everything 语义平价）。
    Compaction {
        text: String,
        seq: u64,
        disclosure: Option<crate::session::replay::CompactionDisclosure>,
        expanded: bool,
    },
    /// Presentation of a permission decision or a retry, without changing journal data.
    ProcessNotice {
        message: UiMessage,
        foldable: bool,
    },
    Followups {
        items: Vec<String>,
        selected: Option<usize>,
    },
    /// run 终态通知（B7 起生产构造并渲染；先入模型保证 live/replay 同形）。
    #[allow(dead_code)]
    TurnEnd {
        text: String,
        presentation: Option<UiMessage>,
        /// F3/CF-R3-2：settled 来源的 `prompt_rpc_id` 主键（standalone/
        /// replay/命令回执为 None）。转录本身即不可遗忘的有界去重记忆。
        settled_id: Option<String>,
    },
}

/// 逐 item 渲染缓存：`lines` 只在（内容代数, 宽度）匹配时有效。
#[derive(Clone, Debug, Default)]
struct ItemCache {
    identity: u64,
    replay_seq: Option<u64>,
    replay_turn: Option<u64>,
    replay_time_ms: Option<i64>,
    round_hidden: bool,
    round_hide_reasoning: bool,
    round_header: Option<rounds::RoundHeader>,
    dirty: bool,
    rendered: RenderedItem,
    // Retain one other width so hiding or restoring the dock can reuse the
    // transcript layout and its matching mouse/link coordinates.
    previous_width: Option<Box<RenderedItem>>,
}

#[derive(Clone, Debug, Default)]
struct RenderedItem {
    links: Vec<super::osc8::LinkRun>,
    table_bars: Vec<RenderedTableBar>,
    folded_user_row: Option<usize>,
    day: Option<jiff::civil::Date>,
    width: Option<usize>,
    /// 流式 assistant 项渲染时使用的活动帧字形（None=落定 ⏺）。帧变
    /// 化必须触发重渲染——动画帧与内容/宽度同属缓存键。
    marker: Option<&'static str>,
    lines: Vec<Line<'static>>,
}

impl RenderedItem {
    fn matches(&self, width: usize, marker: Option<&str>, day: Option<jiff::civil::Date>) -> bool {
        self.width == Some(width) && self.marker == marker && (day.is_none() || self.day == day)
    }

    fn update_stream_marker(&mut self, marker: &'static str) -> bool {
        if self.marker.is_none_or(|old| old.width() != marker.width()) {
            return false;
        }
        let Some(first) = self
            .lines
            .first_mut()
            .and_then(|line| line.spans.first_mut())
        else {
            return false;
        };
        first.content = format!("{marker} ").into();
        self.marker = Some(marker);
        true
    }
}

impl ItemCache {
    fn fresh() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            identity: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            dirty: true,
            ..Self::default()
        }
    }
}

/// 工具卡三态（Ctrl+O 循环）。纯呈现状态：从不持久化、不进会话日志
/// （G5）；resize/重绘后重推导。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum ToolCardVisibility {
    /// 折叠预览：head/tail 各半 + 计数标记（默认）。
    #[default]
    Collapsed,
    /// 全文。
    Expanded,
    /// 整卡消失（0 行）。
    Hidden,
}

/// 折叠预览的行预算（phase-1 P1-4 默认 6 行；配置文件化后置）。
pub(crate) const MAX_TOOL_OUTPUT_LINES: usize = 6;

impl ConversationModel {
    #[cfg(test)]
    pub(super) fn block_len(&self) -> usize {
        self.items.len()
    }

    pub(super) fn queue_block_links(
        &self,
        span: &super::scrollback::BlockSpan,
        view: usize,
        area: ratatui::layout::Rect,
        skip: usize,
        visible_lines: &[Line<'static>],
    ) {
        if matches!(self.items[span.index].0, ConversationItem::ToolCard { .. }) {
            // Collapsing a tool card can keep the tail but drop its middle rows.
            // Scan the projected rows so hidden links cannot move onto other text.
            let first = span.start.saturating_sub(view).max(skip);
            let end = span.end.saturating_sub(view).min(visible_lines.len());
            for (row, line) in visible_lines.iter().enumerate().take(end).skip(first) {
                super::osc8::queue_plain_row(area, row, line);
            }
            return;
        }
        super::osc8::queue_item(
            &self.items[span.index].1.rendered.links,
            span.start,
            view,
            area,
            skip,
        );
    }

    /// 收集当前视口内可见表格复制按钮的屏幕命中矩形。
    pub(super) fn collect_table_actions(
        &self,
        span: &super::scrollback::BlockSpan,
        view: usize,
        area: ratatui::layout::Rect,
        skip: usize,
        out: &mut Vec<(
            ratatui::layout::Rect,
            TableCopyFormat,
            std::sync::Arc<TableData>,
        )>,
    ) {
        for bar in &self.items[span.index].1.rendered.table_bars {
            let Some(visible_row) = (span.start + bar.row).checked_sub(view) else {
                continue;
            };
            if visible_row < skip || visible_row >= usize::from(area.height) {
                continue;
            }
            let y = area.y + visible_row as u16;
            for button in &bar.buttons {
                if button.column + button.width > usize::from(area.width) {
                    continue;
                }
                let rect = ratatui::layout::Rect::new(
                    area.x + button.column as u16,
                    y,
                    button.width as u16,
                    1,
                );
                out.push((rect, button.format, bar.data.clone()));
            }
        }
    }

    pub(super) fn followup_row_choices(
        &self,
        block: usize,
        width: usize,
    ) -> impl Iterator<Item = usize> + '_ {
        let items = match self.items.get(block).map(|(item, _)| item) {
            Some(ConversationItem::Followups { items, .. }) => items.as_slice(),
            _ => &[],
        };
        items.iter().enumerate().flat_map(move |(index, text)| {
            std::iter::repeat_n(index, wrap_followup(text, width).len())
        })
    }

    pub(super) fn folded_user_row(&self, block: usize) -> Option<usize> {
        self.items.get(block)?.1.rendered.folded_user_row
    }

    pub(super) fn file_target(&self, index: usize) -> Option<&std::path::Path> {
        let ConversationItem::ToolCard {
            tool, arguments, ..
        } = &self.items.get(index)?.0
        else {
            return None;
        };
        if !matches!(
            tool.rsplit(":host:").next()?,
            "read_file" | "edit_file" | "write_file" | "list_files" | "list_dir"
        ) {
            return None;
        }
        arguments
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty() && !p.chars().any(char::is_control))
            .map(std::path::Path::new)
    }
    pub(super) fn block_plain(&self, index: usize) -> String {
        let Some((item, _)) = self.items.get(index) else {
            return String::new();
        };
        match item {
            ConversationItem::User { text }
            | ConversationItem::Compaction { text, .. }
            | ConversationItem::TurnEnd { text, .. } => text.clone(),
            ConversationItem::Assistant {
                text, reasoning, ..
            } => assistant_plain(text, reasoning),
            ConversationItem::ToolCard {
                tool,
                arguments,
                state,
                ..
            } => tool_block_text(tool, arguments, state),
            ConversationItem::Followups { items, .. } => items.join("\n"),
            ConversationItem::ProcessNotice { message, .. } => self.locale.render(message),
        }
    }

    pub(super) fn is_markdown_block(&self, key: u64) -> bool {
        key & 1 == 0
            && self.items.iter().any(|(item, cache)| {
                cache.identity == key >> 1
                    && matches!(
                        item,
                        ConversationItem::Assistant { .. } | ConversationItem::Compaction { .. }
                    )
            })
    }
    pub(super) fn span_plain(&self, span: &super::scrollback::BlockSpan) -> String {
        (span.index..span.index + span.count)
            .map(|i| self.block_plain(i))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn viewport_block(
        &self,
        span: Option<&super::scrollback::BlockSpan>,
        rows: &[Line<'static>],
    ) -> super::scrollback::BlockOutput {
        use super::scrollback::{BlockBackground, BlockLine, BlockOutput};
        // 合成摘要槽位（RoundFold 与探索组头，key & 1 == 1）只借用首项索引，
        // 不继承原条目的背景带；灰色 Elevated 仅归提问栏专有。
        let item = span
            .filter(|s| s.key & 1 == 0)
            .and_then(|s| self.items.get(s.index))
            .map(|pair| &pair.0);
        let background = match item {
            Some(ConversationItem::User { .. })
                if span.is_none_or(|span| !self.user_is_steering(span.index)) =>
            {
                BlockBackground::Elevated
            }
            Some(ConversationItem::ToolCard { tool, .. })
                if tool.rsplit(":host:").next() == Some("run_command") =>
            {
                BlockBackground::Sunken
            }
            _ => BlockBackground::None,
        };
        let lines = rows
            .iter()
            .map(|row| BlockLine {
                selectable: selectable_spans(row, item),
                content: row.clone(),
                background: None,
                bg_start_col: 0,
            })
            .collect();
        BlockOutput {
            lines,
            background,
            ..Default::default()
        }
    }

    pub(in crate::tui) fn block_spans(
        &mut self,
        width: usize,
        visibility: ToolCardVisibility,
    ) -> Vec<super::scrollback::BlockSpan> {
        self.ensure_rendered(width);
        self.viewport_spans(0, usize::MAX, visibility)
    }

    pub(super) fn viewport_spans(
        &self,
        start: usize,
        count: usize,
        visibility: ToolCardVisibility,
    ) -> Vec<super::scrollback::BlockSpan> {
        self.transcript_layout(visibility)
            .window(start, start.saturating_add(count))
            .iter()
            .filter(|block| block.span.end > start)
            .map(|block| block.span)
            .collect()
    }

    fn block_span(
        &self,
        slot: &grouping::DisplaySlot,
        row: usize,
        height: usize,
    ) -> super::scrollback::BlockSpan {
        use grouping::DisplaySlot;
        let index = slot_focus_index(slot);
        let (key, count) = match slot {
            DisplaySlot::Item { .. } => (self.items[index].1.identity << 1, 1),
            DisplaySlot::RoundFold { .. } => ((self.items[index].1.identity << 1) | 1, 1),
            DisplaySlot::CollapsedGroup { anchor_id, indices }
            | DisplaySlot::ExpandedGroupHeader { anchor_id, indices } => {
                ((anchor_id << 1) | 1, indices.len())
            }
        };
        super::scrollback::BlockSpan {
            index,
            key,
            count,
            start: row,
            end: row + height,
        }
    }
}

fn slot_focus_index(slot: &grouping::DisplaySlot) -> usize {
    match slot {
        grouping::DisplaySlot::Item { index }
        | grouping::DisplaySlot::RoundFold { start: index } => *index,
        grouping::DisplaySlot::CollapsedGroup { indices, .. }
        | grouping::DisplaySlot::ExpandedGroupHeader { indices, .. } => indices.start,
    }
}

fn assistant_plain(text: &str, reasoning: &Option<String>) -> String {
    let reasoning = reasoning.clone().filter(|value| !value.trim().is_empty());
    if text.trim().is_empty() {
        reasoning.unwrap_or_default()
    } else if let Some(reasoning) = reasoning {
        format!("{text}\n{reasoning}")
    } else {
        text.to_owned()
    }
}

fn tool_block_text(tool: &str, arguments: &Value, state: &CardState) -> String {
    let raw = serde_json::to_string(arguments).unwrap_or_default();
    let target = super::scrollback::tool_target(tool, &raw).unwrap_or_else(|| tool.to_owned());
    match state {
        CardState::Pending => target,
        CardState::Settled { output, .. } => {
            let body = match tool.rsplit(":host:").next().unwrap_or(tool) {
                "run_command" => super::scrollback::plain_ansi(&command_output(output)),
                "read_file" => output
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| value_display_text(output)),
                "search" if output["matches"].is_array() => search_rows(output, arguments)
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => value_display_text(output),
            };
            if body.is_empty() {
                target
            } else {
                format!("{target}\n{body}")
            }
        }
        CardState::Denied { reason } => format!("{target}\n{reason}"),
    }
}

impl ToolCardVisibility {
    pub(crate) fn presentation(self) -> clat_core::client_ports::presentation::UiMessage {
        clat_core::client_ports::presentation::UiMessage::new(match self {
            Self::Collapsed => "tui.cards_collapsed",
            Self::Expanded => "tui.cards_expanded",
            Self::Hidden => "tui.cards_hidden",
        })
    }
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Collapsed => Self::Expanded,
            Self::Expanded => Self::Hidden,
            Self::Hidden => Self::Collapsed,
        }
    }
}

#[derive(Default)]
pub(crate) struct ConversationModel {
    compact: bool,
    locale: LocaleContext,
    items: Vec<(ConversationItem, ItemCache)>,
    rendered_for: Option<(usize, jiff::civil::Date)>,
    reflow_cursor: Option<usize>,
    reflow_tail_from: Option<usize>,
    cached_round_summaries: std::cell::RefCell<Option<std::sync::Arc<[RoundSummary]>>>,
    transcript_layout: std::cell::RefCell<Option<std::sync::Arc<viewport::TranscriptLayout>>>,
    /// Exclusive cursor for loading the page immediately before this model.
    /// It tracks the earliest replay event even when that event is a
    /// non-rendered permission/retry record.
    first_replay_seq: Option<u64>,
    round_history_more: Option<bool>,
    round_expanded: std::collections::BTreeMap<u64, bool>,
    expand_settled_rounds: bool,
    hide_message_time: bool,
    hour12: bool,
    live_rounds: Vec<rounds::LiveRound>,
    /// 未 claim 的 steering 回显尾部区（纯视图状态，INV-SV1）：FIFO 与
    /// core 队列同序，渲染在全部 items 之后（流式 assistant 仍是最后
    /// 一个 item，续写不被打断，INV-SV6）。claim → `confirm`（front 出
    /// 区、在 claim 时点的尾部落为正式用户项）；ESC 召回 → `recall`
    /// （back 出区回编辑框）；run 结束/取消 → `discard` 清区。
    pending_steering: VecDeque<String>,
    /// 前台快模型即时接待实时块（纯视图态，永不写入主会话 journal）。
    steer_receptions: Vec<LiveSteerReception>,
    pending_lines: Vec<(Vec<Line<'static>>, Option<usize>)>,
    pending_width: Option<usize>,
    /// pending 区内容代数（push/recall/discard 递增）——条数相同的
    /// 换血也必须重建缓存。
    pending_generation: u64,
    pending_rendered_generation: u64,
    /// 流式 assistant 是否可续写（下一个用户/卡片/压缩项关闭它）。
    assistant_open: bool,
    /// 流式 assistant 项前缀的当前活动帧（None=落定 ⏺）：由前端每帧
    /// 设置（run 活动时为 spinner 帧），见 `set_stream_marker`。
    stream_marker: Option<&'static str>,
    /// Think 披露正文的全局展开态（Ctrl+R）。和工具卡可见性一样只是
    /// 前端状态，不持久化；默认折叠为一行摘要。
    reasoning_expanded: bool,
    /// 最近一次 ToolRequested 的 call id：live `PermissionDenied` 不带
    /// call id，只能据此回指。
    last_call_id: Option<String>,
    /// 单张工具卡的独立展开集合（TUI-OC-06，纯前端状态，键为 `ItemCache::identity`）。
    expanded_cards: std::collections::BTreeSet<u64>,
    /// 只读探索分组的展开集合（TUI-OC-06，纯前端状态，键为组首卡 `ItemCache::identity`）。
    expanded_groups: std::collections::BTreeSet<u64>,
}

impl ConversationModel {
    pub(super) fn reading_preferences(&self) -> (bool, bool) {
        (!self.hide_message_time, self.expand_settled_rounds)
    }

    pub(super) fn set_reading_preferences(&mut self, (show_time, expanded): (bool, bool)) {
        self.expand_settled_rounds = expanded;
        self.hide_message_time = !show_time;
        self.invalidate_theme_cache();
    }

    pub(super) fn hour12(&self) -> bool {
        self.hour12
    }

    pub(super) fn set_hour12(&mut self, hour12: bool) {
        if self.hour12 != hour12 {
            self.hour12 = hour12;
            self.invalidate_theme_cache();
        }
    }

    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_compact(&mut self, value: bool) {
        if self.compact != value {
            self.compact = value;
            self.invalidate_theme_cache();
        }
    }

    pub(super) fn is_compact(&self) -> bool {
        self.compact
    }
    pub(crate) fn set_locale(&mut self, locale: LocaleContext) {
        if self.locale.locale == locale.locale {
            return;
        }
        self.locale = locale;
        self.invalidate_theme_cache();
    }

    /// 主题或语言切换时使全部渲染缓存失效，下次绘制按新样式重算。
    pub(crate) fn invalidate_theme_cache(&mut self) {
        self.invalidate_rendered();
        for (_, cache) in &mut self.items {
            cache.dirty = true;
        }
        self.pending_width = None;
    }

    pub(super) fn last_user_identity(&self) -> Option<u64> {
        self.items.iter().rev().find_map(|(item, cache)| {
            matches!(item, ConversationItem::User { .. }).then_some(cache.identity)
        })
    }

    /// 最近一条非空助手回答原文（供 `/copy` 与 `Alt+C` 一键复制）。
    pub(crate) fn latest_assistant_text(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|(item, _)| match item {
            ConversationItem::Assistant { text, .. } if !text.trim().is_empty() => {
                Some(text.as_str())
            }
            _ => None,
        })
    }

    /// 最近一条非空助手回答中的最后一个围栏代码块正文（供 `/copy code`）。
    /// 严格限定在最新一条回复内，避免最新纯文本回复后误复制更早回复中的旧命令。
    pub(crate) fn latest_assistant_code_block(&self) -> Option<String> {
        self.latest_assistant_text()
            .and_then(extract_last_code_block)
    }

    // ---- 共享构造器（live 与 replay 的唯一汇合点，G8）----

    fn push_item(&mut self, item: ConversationItem) {
        self.invalidate_reflow_tail(self.open_assistant_index().unwrap_or(self.items.len()));
        self.assistant_open = false;
        self.items.push((item, ItemCache::fresh()));
    }

    pub(crate) fn push_user(&mut self, text: String) {
        self.clear_followups();
        self.push_item(ConversationItem::User { text });
        if let Some((_, cache)) = self.items.last_mut() {
            cache.replay_time_ms = Some(jiff::Timestamp::now().as_millisecond());
        }
    }

    pub(crate) fn clear_followups(&mut self) {
        let before = self.items.len();
        self.items
            .retain(|(item, _)| !matches!(item, ConversationItem::Followups { .. }));
        if self.items.len() != before {
            self.invalidate_rendered();
        }
    }

    pub(crate) fn set_followups(&mut self, items: Vec<String>) {
        self.clear_followups();
        if !items.is_empty() {
            self.push_item(ConversationItem::Followups {
                items,
                selected: None,
            });
        }
    }

    pub(super) fn followup_focus(&self) -> Option<bool> {
        self.items.iter().rev().find_map(|(item, _)| match item {
            ConversationItem::Followups { selected, .. } => Some(selected.is_some()),
            _ => None,
        })
    }

    pub(super) fn navigate_followups(
        &mut self,
        action: super::followups::Navigation,
    ) -> Option<Option<String>> {
        use super::followups::Navigation;
        let (item, cache) = self
            .items
            .iter_mut()
            .rev()
            .find(|(item, _)| matches!(item, ConversationItem::Followups { .. }))?;
        let ConversationItem::Followups { items, selected } = item else {
            unreachable!()
        };
        match action {
            Navigation::Open => *selected = Some(0),
            Navigation::Close if selected.is_some() => *selected = None,
            Navigation::Previous if selected.is_some() => {
                *selected = Some(selected.unwrap().saturating_sub(1))
            }
            Navigation::Next if selected.is_some() => {
                *selected = Some((selected.unwrap() + 1).min(items.len() - 1))
            }
            Navigation::Pick if selected.is_some() => {
                let text = items[selected.unwrap()].clone();
                self.clear_followups();
                return Some(Some(text));
            }
            Navigation::Click { block, index } if block == cache.identity << 1 => {
                let text = items.get(index)?.clone();
                self.clear_followups();
                return Some(Some(text));
            }
            _ => return None,
        }
        cache.dirty = true;
        self.invalidate_rendered();
        Some(None)
    }

    pub(crate) fn push_turn_end(&mut self, text: String) {
        self.push_item(ConversationItem::TurnEnd {
            text,
            presentation: None,
            settled_id: None,
        });
    }

    pub(crate) fn push_turn_end_message(&mut self, message: UiMessage) {
        self.push_presented_turn_end(message, None);
    }
    pub(crate) fn push_presented_turn_end(
        &mut self,
        message: UiMessage,
        settled_id: Option<String>,
    ) {
        self.push_item(ConversationItem::TurnEnd {
            text: message.english(),
            presentation: Some(message),
            settled_id,
        });
    }
    /// 该 prompt 的终态卡是否已在转录中（任意历史距离，O(轮数)，
    /// 每轮结算至多查一次；转录无删除路径，记忆与会话同生命周期）。
    pub(crate) fn has_settled_card(&self, settled_id: &str) -> bool {
        self.items.iter().any(|(item, _)| {
            matches!(
                item,
                ConversationItem::TurnEnd {
                    settled_id: Some(id),
                    ..
                } if id == settled_id
            )
        })
    }

    // ---- steering 回显尾部区（docs/todo/steering-visibility-recall.md）----

    /// steer 入队回显：FIFO 尾部（与 core 队列同序）。
    pub(crate) fn push_pending_steering(&mut self, text: String) {
        self.pending_steering.push_back(text);
        self.pending_generation += 1;
    }

    pub(super) fn set_pending_steering(&mut self, items: VecDeque<String>) {
        if self.pending_steering != items {
            self.pending_steering = items;
            self.pending_generation += 1;
        }
    }

    pub(crate) fn forget_pending_steering(&mut self, text: &str) {
        if let Some(index) = self
            .pending_steering
            .iter()
            .position(|pending| pending == text)
        {
            self.pending_steering.remove(index);
            self.pending_generation += 1;
        }
    }

    /// `SteeringApplied` 的 claim 升级（INV-SV2）：按事件文本出区、在
    /// 当前尾部落为正式用户项（事件文本是权威）——升级后的 items 序 ==
    /// journal 顺序 == 回放顺序。W1-29：确认**按文本匹配**出区——陈旧
    /// 事件（上一 run 收尾窗口送达，`RunEvent` 不携带 run 身份）失配时
    /// 不弹本 run 的队首，降级为普通用户项追加；区为空（测试直灌事件
    /// 等）同样 `push_user`，向后兼容。
    pub(crate) fn confirm_pending_steering(&mut self, text: String) {
        if let Some(position) = self
            .pending_steering
            .iter()
            .position(|pending| pending == &text)
        {
            self.pending_steering.remove(position);
        }
        for reception in &mut self.steer_receptions {
            if !reception.withdrawn && reception.input_text == text {
                reception.settled = true;
            }
        }
        self.pending_generation += 1;
        self.push_user(text);
    }

    pub(crate) fn apply_steer_reception(&mut self, event: &crate::SteerReceptionEvent) {
        match event.phase {
            crate::SteerReceptionPhase::Failed | crate::SteerReceptionPhase::Cancelled => {
                let before = self.steer_receptions.len();
                self.steer_receptions
                    .retain(|entry| entry.input_id != event.input_id || entry.withdrawn);
                if self.steer_receptions.len() != before {
                    self.pending_generation += 1;
                }
                return;
            }
            _ => {}
        }
        if let Some(existing) = self
            .steer_receptions
            .iter_mut()
            .find(|entry| entry.input_id == event.input_id)
        {
            existing.phase = event.phase;
            existing.verdict = event.verdict;
            existing.withdrawn = event.withdrawn;
            existing.interrupted = event.interrupted;
            if event.phase == crate::SteerReceptionPhase::Completed && !event.text.is_empty() {
                existing.text = event.text.clone();
            } else if !event.delta.is_empty() {
                existing.text.push_str(&event.delta);
            } else if !event.text.is_empty() {
                existing.text = event.text.clone();
            }
        } else {
            let initial_text = if !event.text.is_empty() {
                event.text.clone()
            } else {
                event.delta.clone()
            };
            self.steer_receptions.push(LiveSteerReception {
                input_id: event.input_id.clone(),
                input_text: event.input_text.clone(),
                phase: event.phase,
                verdict: event.verdict,
                text: initial_text,
                withdrawn: event.withdrawn,
                interrupted: event.interrupted,
                settled: false,
            });
        }
        if event.phase == crate::SteerReceptionPhase::Completed && event.withdrawn {
            self.forget_pending_steering(&event.input_text);
        }
        self.pending_generation += 1;
    }

    #[cfg(test)]
    pub(crate) fn recall_pending_steering(&mut self) -> Option<String> {
        let text = self.pending_steering.pop_back()?;
        self.pending_generation += 1;
        Some(text)
    }

    /// run 结束/取消：清区并返回条数（INV-SV5，丢弃提示的计数来源）。
    pub(crate) fn discard_pending_steering(&mut self) -> usize {
        let count = self.pending_steering.len();
        self.pending_steering.clear();
        self.steer_receptions
            .retain(|entry| entry.withdrawn || entry.interrupted);
        self.pending_generation += 1;
        count
    }

    /// pending 条数（徽标的单一事实源，INV-SV1）。
    pub(crate) fn pending_steering_count(&self) -> usize {
        self.pending_steering.len()
    }

    /// 测试便利：压入一条已落定的 assistant（占位 provider/model）。
    #[cfg(all(test, feature = "runtime-tests"))]
    pub(crate) fn push_assistant_for_test(&mut self, text: &str) {
        self.push_item(ConversationItem::Assistant {
            text: text.to_owned(),
            reasoning: None,
            reasoning_running: false,
            tool_calls: Vec::new(),
            provider: "application-test".into(),
            model: "deterministic".into(),
        });
    }

    #[cfg(all(test, feature = "runtime-tests"))]
    pub(crate) fn last_assistant_text(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|(item, _)| match item {
            ConversationItem::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
    }

    fn open_assistant(&mut self, provider: String, model: String) {
        self.invalidate_reflow_tail(self.open_assistant_index().unwrap_or(self.items.len()));
        self.assistant_open = true;
        self.items.push((
            ConversationItem::Assistant {
                text: String::new(),
                reasoning: None,
                reasoning_running: false,
                tool_calls: Vec::new(),
                provider,
                model,
            },
            ItemCache::fresh(),
        ));
    }

    /// 流式写入 assistant；仅在开放态（上一 item 为流式 assistant）生效。
    fn append_assistant(&mut self, with: impl FnOnce(&mut ConversationItem)) {
        if !self.assistant_open {
            return;
        }
        let mut visibility_transition = false;
        if let Some((item, cache)) = self.items.last_mut()
            && matches!(item, ConversationItem::Assistant { .. })
        {
            let (had_text, had_reasoning) = assistant_content_flags(item);
            with(item);
            let (has_text, has_reasoning) = assistant_content_flags(item);
            visibility_transition = had_text != has_text || had_reasoning != has_reasoning;
            cache.dirty = true;
            self.cached_round_summaries.get_mut().take();
        }
        // 正文或思考从空跃迁为非空时，按尾部增量失效刷新轮次可见性与折叠行统计，
        // 既保证纯思考隐藏、自然语言首字即刻浮现，又不打断后台全历史渐进重排。
        if visibility_transition {
            self.invalidate_reflow_tail(self.items.len().saturating_sub(1));
        }
    }

    /// INV-DSF3：安全拒答终态撤回未定稿的流式 assistant 拒绝气泡，
    /// 防止拒绝内容留在对话界面伪装成正式回答。
    pub(crate) fn discard_open_assistant(&mut self) -> bool {
        if !self.assistant_open {
            return false;
        }
        let is_unsettled_assistant = self.items.last().is_some_and(|(item, _)| {
            matches!(
                item,
                ConversationItem::Assistant { tool_calls, .. } if tool_calls.is_empty()
            )
        });
        if !is_unsettled_assistant {
            return false;
        }
        let idx = self.items.len() - 1;
        self.items.pop();
        self.assistant_open = false;
        self.invalidate_reflow_tail(idx);
        self.invalidate_rendered();
        true
    }

    pub(crate) fn open_tool_card(&mut self, call_id: String, tool: String, arguments: Value) {
        self.last_call_id = Some(call_id.clone());
        self.push_item(ConversationItem::ToolCard {
            call_id,
            tool,
            arguments,
            state: CardState::Pending,
        });
    }

    /// 落定已有卡；找不到对应 call id 时忽略（防御 journal 异态）。
    pub(crate) fn settle_tool_card(&mut self, call_id: &str, state: CardState) {
        for (item, cache) in self.items.iter_mut().rev() {
            if let ConversationItem::ToolCard {
                call_id: id,
                state: slot,
                ..
            } = item
                && id == call_id
            {
                *slot = state;
                cache.dirty = true;
                self.invalidate_rendered();
                return;
            }
        }
    }

    /// 非流式 provider 的回填：run 完成时若开放态 assistant 仍无正文，
    /// 以最终输出填充（镜像旧 finish_run 兜底与 journal 侧 assistant/
    /// message 的 settled 文本，保持 live/replay 对拍成立）。
    pub(crate) fn settle_streamed_output(&mut self, output: &str) {
        self.append_assistant(|item| {
            if let ConversationItem::Assistant { text, .. } = item
                && text.trim().is_empty()
            {
                *text = output.to_owned();
            }
        });
    }

    // ---- DSH 桥流式入口（D-1，INV-D6 的 chunk 粒度补充）----

    /// 开启（或复用已开放态的）流式 assistant 项：DSH `assistant/chunk`
    /// 的 block-start 时调用；provider/model 未知时以占位名进入。
    pub(crate) fn open_stream_assistant(&mut self, provider: &str, model: &str) {
        if !self.assistant_open {
            self.open_assistant(provider.to_owned(), model.to_owned());
        }
    }

    /// chunk 文本增量（`text-delta`）。
    pub(crate) fn append_stream_text(&mut self, delta: &str) {
        self.append_assistant(|item| {
            if let ConversationItem::Assistant {
                text,
                reasoning_running,
                ..
            } = item
            {
                *reasoning_running = false;
                text.push_str(delta);
            }
        });
    }

    /// DSH `reasoning-delta` 的流式入口；本地 RunEvent 走同一字段，最终
    /// 汇入完全相同的 Think 披露渲染。
    pub(crate) fn append_stream_reasoning(&mut self, delta: &str) {
        self.append_assistant(|item| {
            if let ConversationItem::Assistant {
                reasoning,
                reasoning_running,
                ..
            } = item
            {
                *reasoning_running = true;
                reasoning.get_or_insert_with(String::new).push_str(delta);
            }
        });
    }

    /// 落定前丢弃开放态的流式 assistant 项：整消息即将经 replay 通路以
    /// 完整形态进入（`assistant/message`），部分文本不得与完整消息
    /// 重复呈现。
    pub(crate) fn discard_open_stream_assistant(&mut self) {
        if self.assistant_open {
            self.invalidate_reflow_tail(self.items.len().saturating_sub(1));
            self.items.pop();
            self.assistant_open = false;
        }
    }

    fn push_process_notice(&mut self, message: UiMessage, foldable: bool) {
        let item = ConversationItem::ProcessNotice { message, foldable };
        if self.assistant_open {
            self.invalidate_rendered();
            let index = self.items.len().saturating_sub(1);
            self.items.insert(index, (item, ItemCache::fresh()));
        } else {
            self.push_item(item);
        }
    }

    fn permission_notice(&mut self, tool: &str, decision: &crate::PermissionDecision) {
        let message = match decision {
            crate::PermissionDecision::Allow => return,
            crate::PermissionDecision::Ask { reason } => {
                UiMessage::new("tui.permission_asked").arg("reason", reason.as_str())
            }
            // Replay retains the request reason, not the user's rejection reason.
            // The denied tool card carries the available error details separately.
            crate::PermissionDecision::Deny { .. }
            | crate::PermissionDecision::Unavailable { .. } => {
                UiMessage::new("tui.permission_denied_generic")
            }
        };
        self.push_process_notice(
            message.arg_message("tool", super::localization::workflow_tool_name(tool)),
            false,
        );
    }

    fn retry_notice(&mut self, retry: usize, max: usize, reason: &str) {
        self.push_process_notice(
            UiMessage::new("tui.retry_notice")
                .arg("retry", retry)
                .arg("max", max)
                .arg("reason", reason),
            true,
        );
    }

    fn failover_notice(&mut self, from_model: &str, to_model: &str, reason_kind: &str) {
        let reason_key = match reason_kind {
            "transport" => "web.failover_reason_transport",
            "server" => "web.failover_reason_server",
            "rate_limited" => "web.failover_reason_rate_limited",
            "quota_exhausted" => "web.failover_reason_quota_exhausted",
            "circuit_open" => "web.failover_reason_circuit_open",
            _ => "web.failover_reason_transport",
        };
        let reason = self.locale.render(&UiMessage::new(reason_key));
        self.push_process_notice(
            UiMessage::new("web.model_failover_detail")
                .arg("from", from_model)
                .arg("to", to_model)
                .arg("reason", reason),
            true,
        );
    }

    // ---- live 入口 ----

    pub(crate) fn apply_run_event(&mut self, event: &RunEvent) {
        match event {
            RunEvent::ModelRequested {
                provider, model, ..
            } => {
                self.open_assistant(provider.clone(), model.clone());
            }
            RunEvent::ModelFailover {
                from_model,
                to_model,
                reason_kind,
                ..
            } => self.failover_notice(from_model, to_model, reason_kind),
            RunEvent::ModelStream { event, .. } => self.apply_model_stream(event),
            RunEvent::ToolRequested { call } => {
                self.open_tool_card(call.id.clone(), call.name.clone(), call.arguments.clone());
            }
            RunEvent::ToolFinished { result } => {
                self.settle_tool_card(
                    &result.call_id,
                    CardState::Settled {
                        output: result.output.clone(),
                        is_error: result.is_error,
                    },
                );
            }
            RunEvent::PermissionChecked { tool, decision } => {
                self.permission_notice(tool, decision)
            }
            RunEvent::PermissionDenied { reason, .. } => {
                if let Some(call_id) = self.last_call_id.clone() {
                    self.settle_tool_card(
                        &call_id,
                        CardState::Denied {
                            reason: reason.clone(),
                        },
                    );
                }
            }
            RunEvent::SteeringApplied { message, .. } => {
                // 与 replay 侧的 UserMessage 同一位点：claim 发生在上一步
                // assistant/工具卡之后、下一步模型请求之前。pending 回显
                // 升级为正式用户项（INV-SV2）。steering admission 只放行
                // 纯文本（MM-1A fail-closed），plain_text 即完整内容。
                self.confirm_pending_steering(message.plain_text());
            }
            _ => {}
        }
    }

    fn apply_model_stream(&mut self, event: &ModelEvent) {
        match event {
            ModelEvent::TextDelta { delta } | ModelEvent::RefusalDelta { delta } => {
                self.append_assistant(|item| {
                    if let ConversationItem::Assistant {
                        text,
                        reasoning_running,
                        ..
                    } = item
                    {
                        *reasoning_running = false;
                        text.push_str(delta);
                    }
                });
            }
            ModelEvent::ReasoningDelta { delta } | ModelEvent::ReasoningSummaryDelta { delta } => {
                self.append_assistant(|item| {
                    if let ConversationItem::Assistant {
                        reasoning,
                        reasoning_running,
                        ..
                    } = item
                    {
                        *reasoning_running = true;
                        reasoning.get_or_insert_with(String::new).push_str(delta);
                    }
                });
            }
            ModelEvent::RetryScheduled {
                retry,
                max_retries,
                failure,
                ..
            } => {
                self.retry_notice(*retry, *max_retries, &failure.message);
            }
            ModelEvent::ToolCallCompleted { call } => {
                self.append_assistant(|item| {
                    if let ConversationItem::Assistant {
                        tool_calls,
                        reasoning_running,
                        ..
                    } = item
                    {
                        *reasoning_running = false;
                        tool_calls.push(call.clone());
                    }
                });
            }
            _ => {}
        }
    }

    // ---- replay 入口 ----

    pub(crate) fn from_replay(events: &[ReplayEvent]) -> Self {
        let mut model = Self::new();
        model.apply_replay(events);
        model
    }

    pub(crate) fn apply_replay(&mut self, events: &[ReplayEvent]) {
        for event in events {
            let inserted_before_stream = self.assistant_open
                && matches!(
                    event,
                    ReplayEvent::PermissionChecked {
                        decision: crate::PermissionDecision::Ask { .. }
                            | crate::PermissionDecision::Deny { .. }
                            | crate::PermissionDecision::Unavailable { .. },
                        ..
                    } | ReplayEvent::RetryScheduled { .. }
                        | ReplayEvent::ModelFailover { .. }
                );
            let first_new_item = self
                .items
                .len()
                .saturating_sub(usize::from(inserted_before_stream));
            self.first_replay_seq = Some(
                self.first_replay_seq
                    .map_or(event.seq(), |first| first.min(event.seq())),
            );
            self.apply_replay_item(event);
            let end_new_items = if inserted_before_stream {
                first_new_item + 1
            } else {
                self.items.len()
            };
            for (_, cache) in &mut self.items[first_new_item..end_new_items] {
                cache.replay_seq = Some(event.seq());
                cache.replay_turn = (event.turn() != 0).then_some(event.turn());
                cache.replay_time_ms = (event.time_ms() > 0).then_some(event.time_ms());
            }
        }
    }

    fn apply_replay_item(&mut self, event: &ReplayEvent) {
        match event {
            ReplayEvent::UserMessage { text, .. } => self.push_user(text.clone()),
            ReplayEvent::AssistantMessage {
                reasoning,
                text,
                tool_calls,
                provider,
                model,
                ..
            } => {
                self.push_item(ConversationItem::Assistant {
                    text: text.clone(),
                    reasoning: reasoning.clone(),
                    reasoning_running: false,
                    tool_calls: tool_calls.clone(),
                    provider: provider.clone(),
                    model: model.clone(),
                });
            }
            ReplayEvent::ToolRequested { call, .. } => {
                self.open_tool_card(call.id.clone(), call.name.clone(), call.arguments.clone());
            }
            ReplayEvent::ToolFinished {
                call_id,
                output,
                is_error,
                ..
            } => {
                self.settle_tool_card(
                    call_id,
                    CardState::Settled {
                        output: output.clone(),
                        is_error: *is_error,
                    },
                );
            }
            ReplayEvent::Compaction {
                seq,
                summary_text,
                disclosure,
                ..
            } => {
                let exists = self
                    .items
                    .iter()
                    .any(|(item, _)| compaction_matches(item, *seq, disclosure.as_ref()));
                if !exists {
                    self.push_item(ConversationItem::Compaction {
                        text: summary_text.clone(),
                        seq: *seq,
                        disclosure: disclosure.clone(),
                        expanded: false,
                    });
                }
            }
            ReplayEvent::TurnEnded { reason, .. } => {
                self.push_turn_end_message(turn_end_notice_message(reason));
                // GFB：定向提示行紧随错误行（未知码无第二行）。
                if let Some(hint) = turn_end_hint_message(reason) {
                    self.push_turn_end_message(hint);
                }
            }
            ReplayEvent::PermissionChecked { tool, decision, .. } => {
                self.permission_notice(tool, decision)
            }
            ReplayEvent::RetryScheduled {
                retry,
                max_retries,
                failure,
                ..
            } => self.retry_notice(*retry, *max_retries, &failure.message),
            ReplayEvent::ModelFailover {
                from_model,
                to_model,
                reason_kind,
                ..
            } => self.failover_notice(from_model, to_model, reason_kind),
        }
    }

    pub(crate) fn record_compaction(
        &mut self,
        seq: u64,
        summary: String,
        disclosure: crate::session::replay::CompactionDisclosure,
    ) {
        if self
            .items
            .iter()
            .any(|(item, _)| compaction_matches(item, seq, Some(&disclosure)))
        {
            return;
        }
        let item = ConversationItem::Compaction {
            text: summary,
            seq,
            disclosure: Some(disclosure),
            expanded: false,
        };
        // Application notices and run deltas travel through separate channels.
        // A delayed completion must not close the next assistant's open stream.
        if self.assistant_open {
            self.invalidate_rendered();
            let index = self.items.len().saturating_sub(1);
            self.items.insert(index, (item, ItemCache::fresh()));
        } else {
            self.push_item(item);
        }
    }

    pub(crate) fn record_replay_compaction(&mut self, event: &ReplayEvent) -> bool {
        let ReplayEvent::Compaction {
            seq,
            turn,
            time_ms,
            summary_text,
            disclosure: Some(disclosure),
        } = event
        else {
            return false;
        };
        self.record_compaction(*seq, summary_text.clone(), disclosure.clone());
        if let Some((_, cache)) = self
            .items
            .iter_mut()
            .find(|(item, _)| compaction_matches(item, *seq, Some(disclosure)))
        {
            cache.replay_seq = Some(*seq);
            cache.replay_turn = (*turn != 0).then_some(*turn);
            cache.replay_time_ms = (*time_ms > 0).then_some(*time_ms);
        }
        self.first_replay_seq = Some(self.first_replay_seq.map_or(*seq, |first| first.min(*seq)));
        self.invalidate_rendered();
        true
    }

    /// Prepend one complete, message-aligned history page without disturbing
    /// the live tail, pending steering, stream-open state, or disclosure mode.
    /// Page boundaries are guaranteed by the session core/DSH `session/page`,
    /// so tool-card pairing can be folded independently inside the prefix.
    pub(crate) fn prepend_replay(&mut self, events: &[ReplayEvent]) {
        if events.is_empty() {
            return;
        }
        self.invalidate_rendered();
        let mut prefix = Self::new();
        prefix.reasoning_expanded = self.reasoning_expanded;
        prefix.apply_replay(events);
        prefix.items.retain(|(item, _)| {
            let ConversationItem::Compaction {
                seq, disclosure, ..
            } = item
            else {
                return true;
            };
            !self
                .items
                .iter()
                .any(|(existing, _)| compaction_matches(existing, *seq, disclosure.as_ref()))
        });
        prefix.items.append(&mut self.items);
        self.items = prefix.items;
        self.first_replay_seq = match (prefix.first_replay_seq, self.first_replay_seq) {
            (Some(prefix), Some(current)) => Some(prefix.min(current)),
            (prefix, current) => prefix.or(current),
        };
    }

    pub(crate) fn first_replay_seq(&self) -> Option<u64> {
        self.first_replay_seq
    }

    // ---- 渲染（G3 缓存契约）----

    /// Refresh item rows only after a content, width or calendar change.
    /// Scrolling alone can reuse both the rows and the viewport index.
    pub(crate) fn ensure_rendered(&mut self, width: usize) {
        let now = jiff::Zoned::now();
        let key = (width, now.date());
        self.refresh_pending_lines(width);
        if self.rendered_for == Some(key) && self.reflow_cursor.is_none() {
            self.refresh_stream_marker(width, &now);
            return;
        }
        self.reflow_cursor = None;
        self.reflow_tail_from = None;
        self.transcript_layout.get_mut().take();
        self.refresh_replay_rounds();
        let open_index = self.open_assistant_index();
        for index in 0..self.items.len() {
            let marker = (Some(index) == open_index)
                .then_some(self.stream_marker)
                .flatten();
            self.refresh_item_cache(index, width, marker, &now);
        }
        self.rendered_for = Some(key);
    }

    fn invalidate_rendered(&mut self) {
        self.rendered_for = None;
        self.reflow_cursor = None;
        self.reflow_tail_from = None;
        self.cached_round_summaries.get_mut().take();
        self.transcript_layout.get_mut().take();
    }

    fn invalidate_reflow_tail(&mut self, first: usize) {
        if self.reflow_cursor.is_none() {
            self.invalidate_rendered();
            return;
        }
        self.reflow_tail_from = Some(self.reflow_tail_from.map_or(first, |old| old.min(first)));
        self.cached_round_summaries.get_mut().take();
        self.transcript_layout.get_mut().take();
    }

    fn refresh_stream_marker(&mut self, width: usize, now: &jiff::Zoned) {
        if let Some(index) = self.open_assistant_index() {
            let previous_height = self.items[index].1.rendered.lines.len();
            self.refresh_item_cache(index, width, self.stream_marker, now);
            let height = self.items[index].1.rendered.lines.len();
            if height != previous_height {
                self.resize_stream_tail_in_layout(index, height);
            }
        }
    }

    fn refresh_item_cache(
        &mut self,
        index: usize,
        width: usize,
        marker: Option<&'static str>,
        now: &jiff::Zoned,
    ) {
        let (item, cache) = &mut self.items[index];
        // 被轮次折叠隐藏的项在屏幕上占 0 行，跳过昂贵的 Markdown / syntect / Diff 渲染，
        // 待用户展开该轮或全文查找显式命中时再按需渲染。
        if cache.round_hidden {
            return;
        }
        let day = matches!(item, ConversationItem::User { .. }).then(|| now.date());
        if !cache.dirty && cache.rendered.matches(width, marker, day) {
            return;
        }
        if !cache.dirty
            && let Some(previous) = cache.previous_width.as_deref_mut()
            && previous.matches(width, marker, day)
        {
            std::mem::swap(&mut cache.rendered, previous);
            return;
        }
        let steering = self.user_is_steering(index);
        let mut folded_user_row = None;
        let mut table_bars = Vec::new();
        let (rendered, links) = super::osc8::capture(|| {
            let (rows, folded, bars) = self.render_cached_rows(index, width, marker, now, steering);
            folded_user_row = folded;
            table_bars = bars;
            rows
        });
        let (_, cache) = &mut self.items[index];
        let previous = std::mem::replace(
            &mut cache.rendered,
            RenderedItem {
                links,
                table_bars,
                folded_user_row,
                lines: rendered,
                width: Some(width),
                marker,
                day,
            },
        );
        if cache.dirty {
            cache.previous_width = None;
        } else if previous.width.is_some_and(|old_width| old_width != width) {
            cache.previous_width = Some(Box::new(previous));
        }
        cache.dirty = false;
    }

    /// 供全文查找在文本确实命中某条折叠隐藏项时按需补渲染，避免常规滚动/历史加载浪费 CPU。
    pub(super) fn refresh_hidden_item_for_find(&mut self, index: usize, width: usize) {
        let now = jiff::Zoned::now();
        let (item, cache) = &mut self.items[index];
        let day = matches!(item, ConversationItem::User { .. }).then(|| now.date());
        if !cache.dirty && cache.rendered.matches(width, None, day) {
            return;
        }
        let steering = self.user_is_steering(index);
        let mut folded_user_row = None;
        let mut table_bars = Vec::new();
        let (rendered, links) = super::osc8::capture(|| {
            let (rows, folded, bars) = self.render_cached_rows(index, width, None, &now, steering);
            folded_user_row = folded;
            table_bars = bars;
            rows
        });
        let (_, cache) = &mut self.items[index];
        cache.rendered = RenderedItem {
            links,
            table_bars,
            folded_user_row,
            lines: rendered,
            width: Some(width),
            marker: None,
            day,
        };
        cache.dirty = false;
    }

    fn render_cached_rows(
        &self,
        index: usize,
        width: usize,
        marker: Option<&'static str>,
        now: &jiff::Zoned,
        steering: bool,
    ) -> (Vec<Line<'static>>, Option<usize>, Vec<RenderedTableBar>) {
        let (item, cache) = &self.items[index];
        let mut table_bars = Vec::new();
        let mut rendered = render_item(
            item,
            width,
            marker,
            self.reasoning_expanded,
            cache.round_hide_reasoning,
            self.locale,
            steering,
            &mut table_bars,
        );
        let user = matches!(item, ConversationItem::User { .. });
        let mut folded = if user {
            super::paste_preview::fold_user_rows(&mut rendered, width, self.locale, true)
        } else {
            None
        };
        if !self.hide_message_time && user {
            let before = rendered.len();
            timestamp::append(
                &mut rendered,
                width,
                self.items[index].1.replay_time_ms,
                now,
                self.locale,
                self.hour12,
            );
            folded = folded.map(|row| row + rendered.len() - before);
        }
        if user && !steering && !self.compact {
            let pad = Line::from(Span::styled(
                " ".repeat(width),
                theme::style(theme::Role::UserBlock),
            ));
            rendered.insert(0, pad.clone());
            rendered.push(pad);
            folded = folded.map(|row| row + 1);
        }
        if matches!(self.items[index].0, ConversationItem::TurnEnd { .. })
            && let Some(header) = &self.items[index].1.round_header
        {
            append_round_duration(&mut rendered, header, self.locale);
        }
        (rendered, folded, table_bars)
    }

    fn refresh_pending_lines(&mut self, width: usize) {
        if self.pending_rendered_generation == self.pending_generation
            && self.pending_width == Some(width)
        {
            return;
        }
        let mut pending_lines: Vec<(Vec<Line<'static>>, Option<usize>)> = self
            .pending_steering
            .iter()
            .map(|text| {
                let mut rows = render_pending_steering(text, width, self.locale);
                let folded =
                    super::paste_preview::fold_user_rows(&mut rows, width, self.locale, false);
                (rows, folded)
            })
            .collect();
        for reception in &self.steer_receptions {
            pending_lines.push((render_steer_reception(reception, width, self.locale), None));
        }
        self.pending_lines = pending_lines;
        self.pending_width = Some(width);
        self.pending_rendered_generation = self.pending_generation;
    }

    /// 流式 assistant 项的开放下标（assistant_open ⇒ 末项为 assistant）。
    fn open_assistant_index(&self) -> Option<usize> {
        self.assistant_open
            .then(|| self.items.len().checked_sub(1))
            .flatten()
    }

    /// 设置流式 assistant 前缀的活动帧（`None` = 落定 ⏺）。变化时使
    /// 开放项缓存失效（G3 的帧驱动例外：每帧至多重渲染一个 item）。
    pub(crate) fn set_stream_marker(&mut self, marker: Option<&'static str>) {
        if self.stream_marker != marker {
            self.stream_marker = marker;
            if let Some(index) = self.open_assistant_index() {
                let (item, cache) = &mut self.items[index];
                if marker.is_none()
                    && let ConversationItem::Assistant {
                        reasoning_running, ..
                    } = item
                {
                    *reasoning_running = false;
                }
                if let Some(marker) = marker
                    && !cache.dirty
                    && cache.rendered.update_stream_marker(marker)
                {
                    if let Some(previous) = &mut cache.previous_width {
                        previous.update_stream_marker(marker);
                    }
                } else {
                    cache.dirty = true;
                }
            }
        }
    }

    /// Ctrl+R：所有 Think 行在一行摘要与完整正文之间切换。返回切换后
    /// 是否展开，供状态栏给出即时反馈。
    pub(crate) fn toggle_reasoning(&mut self) -> bool {
        self.invalidate_rendered();
        self.reasoning_expanded = !self.reasoning_expanded;
        for (item, cache) in &mut self.items {
            if matches!(
                item,
                ConversationItem::Assistant {
                    reasoning: Some(reasoning),
                    ..
                } if !reasoning.trim().is_empty()
            ) {
                cache.dirty = true;
            }
        }
        self.reasoning_expanded
    }

    /// Toggle the compaction disclosure at the viewport's current row.
    pub(crate) fn toggle_compaction_at(
        &mut self,
        start: usize,
        end: usize,
        visibility: ToolCardVisibility,
    ) -> Option<usize> {
        let slots = grouping::build_display_slots(&self.items, visibility, &self.expanded_groups);
        let mut row = 0;
        for slot in &slots {
            let count =
                grouping::slot_row_count(slot, &self.items, visibility, &self.expanded_cards);
            if let grouping::DisplaySlot::Item { index } = slot
                && count > 0
                && row < end
                && row + count > start
                && matches!(self.items[*index].0, ConversationItem::Compaction { .. })
            {
                let (item, cache) = &mut self.items[*index];
                if let ConversationItem::Compaction { expanded, .. } = item {
                    *expanded = !*expanded;
                    cache.dirty = true;
                    self.invalidate_rendered();
                    return Some(row);
                }
            }
            row += count + usize::from(count > 0);
        }
        None
    }

    /// 切换指定内容行处的只读探索分组或单张工具卡展开态，返回命中槽位起始行供视口锚定。
    pub(crate) fn toggle_tool_or_group_at_row(
        &mut self,
        target_row: usize,
        visibility: ToolCardVisibility,
    ) -> Option<usize> {
        let slots = grouping::build_display_slots(&self.items, visibility, &self.expanded_groups);
        let mut row = 0usize;
        for slot in &slots {
            let count =
                grouping::slot_row_count(slot, &self.items, visibility, &self.expanded_cards);
            if count > 0 && target_row >= row && target_row < row + count {
                if let grouping::DisplaySlot::RoundFold { start } = slot {
                    self.toggle_round_at_start(*start);
                    return Some(row);
                }
                return self.toggle_display_slot(slot, row, visibility);
            }
            row += count + usize::from(count > 0);
        }
        None
    }

    /// 切换视口 `[start, end)` 内首个可见的探索分组或工具卡（`Alt+O`），返回起始行供锚定。
    pub(crate) fn toggle_tool_or_group_in_viewport(
        &mut self,
        start: usize,
        end: usize,
        visibility: ToolCardVisibility,
    ) -> Option<usize> {
        let slots = grouping::build_display_slots(&self.items, visibility, &self.expanded_groups);
        let mut row = 0usize;
        for slot in &slots {
            let count =
                grouping::slot_row_count(slot, &self.items, visibility, &self.expanded_cards);
            if count > 0
                && row < end
                && row + count > start
                && let Some(anchor) = self.toggle_display_slot(slot, row, visibility)
            {
                return Some(anchor);
            }
            row += count + usize::from(count > 0);
        }
        None
    }

    fn toggle_display_slot(
        &mut self,
        slot: &grouping::DisplaySlot,
        row: usize,
        visibility: ToolCardVisibility,
    ) -> Option<usize> {
        let toggled = match slot {
            grouping::DisplaySlot::CollapsedGroup { anchor_id, .. } => {
                self.expanded_groups.insert(*anchor_id);
                Some(row)
            }
            grouping::DisplaySlot::ExpandedGroupHeader { anchor_id, .. } => {
                self.expanded_groups.remove(anchor_id);
                Some(row)
            }
            grouping::DisplaySlot::Item { index }
                if visibility == ToolCardVisibility::Collapsed
                    && matches!(self.items[*index].0, ConversationItem::ToolCard { .. }) =>
            {
                let id = self.items[*index].1.identity;
                if !self.expanded_cards.remove(&id) {
                    self.expanded_cards.insert(id);
                }
                Some(row)
            }
            _ => None,
        };
        if toggled.is_some() {
            self.transcript_layout.get_mut().take();
        }
        toggled
    }

    /// 空会话（无 items、无 pending 且无即时接待）：draw 以 LOGO 欢迎页接管会话区。
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
            && self.pending_steering.is_empty()
            && self.steer_receptions.is_empty()
    }

    pub(super) fn user_row(&self, identity: u64, visibility: ToolCardVisibility) -> Option<usize> {
        self.transcript_layout(visibility).user_row(identity)
    }

    /// 内容总行数（空会话为 0——空态由欢迎页渲染，不占内容行）。
    pub(crate) fn total_lines(&self, visibility: ToolCardVisibility) -> usize {
        if self.is_empty() {
            return 0;
        }
        // pending 回显区：与 items 同构（行数 + 条目间分隔行）。
        let pending = self
            .pending_lines
            .iter()
            .map(|(lines, _)| lines.len() + usize::from(!lines.is_empty()))
            .sum::<usize>();
        self.transcript_layout(visibility).end + pending
    }

    /// 取视口行——消息行零拷贝借用，卡片行与探索组按 visibility 物化，每帧成本 O(viewport)。
    #[cfg(test)]
    pub(crate) fn visible_lines(
        &mut self,
        start: usize,
        count: usize,
        width: usize,
        visibility: ToolCardVisibility,
    ) -> Vec<Line<'static>> {
        self.ensure_rendered(width);
        self.rendered_visible_lines(start, count, visibility)
    }

    pub(super) fn rendered_visible_lines(
        &self,
        start: usize,
        count: usize,
        visibility: ToolCardVisibility,
    ) -> Vec<Line<'static>> {
        if self.is_empty() {
            return Vec::new();
        }
        let layout = self.transcript_layout(visibility);
        let mut out = Vec::with_capacity(count.min(64));
        let end = start.saturating_add(count);
        for block in layout.window(start, end) {
            let rows = grouping::slot_rows(
                &block.slot,
                &self.items,
                visibility,
                &self.expanded_cards,
                self.locale,
            );
            viewport::append_window_lines(&mut out, rows.as_slice(), block.span.start, start..end);
        }
        // pending 回显区续接在 items 之后（尾部，INV-SV1/SV6）。
        let mut row = layout.end;
        for (lines, _) in &self.pending_lines {
            if row >= end {
                break;
            }
            viewport::append_window_lines(&mut out, lines, row, start..end);
            row += lines.len() + usize::from(!lines.is_empty());
        }
        out
    }

    /// 内容行纯文本（选区复制路径，G4：无行尾装饰）。
    #[cfg(test)]
    pub(crate) fn row_plain_text(
        &mut self,
        row: usize,
        width: usize,
        visibility: ToolCardVisibility,
    ) -> String {
        self.row_selection_text(row, width, visibility, 0, usize::MAX)
    }

    pub(crate) fn row_selection_text(
        &mut self,
        row: usize,
        width: usize,
        visibility: ToolCardVisibility,
        from: usize,
        to: usize,
    ) -> String {
        self.ensure_rendered(width);
        if self.is_empty() {
            return String::new();
        }
        let slots = grouping::build_display_slots(&self.items, visibility, &self.expanded_groups);
        let mut current = 0usize;
        for slot in &slots {
            let rows = grouping::slot_rows(
                slot,
                &self.items,
                visibility,
                &self.expanded_cards,
                self.locale,
            );
            for (line_index, line) in rows.as_slice().iter().enumerate() {
                if current == row {
                    // Only numbered diff rows created by the tool preview have this
                    // distinct gutter/sign pair. Keep column offsets in screen space.
                    let item = match slot {
                        grouping::DisplaySlot::Item { index } => {
                            let (item, cache) = &self.items[*index];
                            if cache.rendered.folded_user_row == Some(line_index) {
                                return String::new();
                            }
                            Some(item)
                        }
                        _ => None,
                    };
                    return copy_transcript_columns(line, item, from, to);
                }
                current += 1;
            }
            if rows.as_slice().is_empty() {
                continue;
            }
            if current == row {
                return String::new();
            }
            current += 1;
        }
        // pending 回显区同样可复制（用户自己的文本）。
        for (lines, folded) in &self.pending_lines {
            for (index, line) in lines.iter().enumerate() {
                if current == row {
                    if *folded == Some(index) {
                        return String::new();
                    }
                    let text: String = line
                        .spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect();
                    return super::slice_by_columns(text.trim_end(), from, to);
                }
                current += 1;
            }
            if lines.is_empty() {
                continue;
            }
            if current == row {
                return String::new();
            }
            current += 1;
        }
        String::new()
    }
}

/// 单 item 的展示行：消息直接借用缓存（零拷贝），卡片按 visibility
/// 物化（折叠标记行是构造出来的）。
enum Rows<'a> {
    Borrowed(&'a [Line<'static>]),
    Owned(Vec<Line<'static>>),
}

impl Rows<'_> {
    fn as_slice(&self) -> &[Line<'static>] {
        match self {
            Self::Borrowed(lines) => lines,
            Self::Owned(lines) => lines,
        }
    }
}

fn copy_transcript_columns(
    line: &Line<'_>,
    item: Option<&ConversationItem>,
    from: usize,
    to: usize,
) -> String {
    let selected = selectable_spans(line, item);
    let Some(range) = selected.range(line.spans.len()) else {
        return String::new();
    };
    let start = line.spans[..range.start].iter().map(Span::width).sum();
    let text: String = line.spans[range]
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    super::slice_by_columns(
        text.trim_end(),
        from.saturating_sub(start),
        to.saturating_sub(start),
    )
}

fn selectable_spans(
    line: &Line<'_>,
    item: Option<&ConversationItem>,
) -> super::scrollback::Selectable {
    use super::scrollback::Selectable;
    let tool = item.and_then(|item| match item {
        ConversationItem::ToolCard { tool, .. } => tool.rsplit(":host:").next(),
        _ => None,
    });
    let user = matches!(item, Some(ConversationItem::User { .. }));
    let gutter = line.spans.first().filter(|span| {
        matches!(tool, Some("edit_file" | "read_file" | "search"))
            && span.style == theme::style(theme::Role::DiffGutter)
            && span.content.chars().all(|c| c.is_ascii_digit() || c == ' ')
            && (tool != Some("edit_file")
                || line
                    .spans
                    .get(1)
                    .is_some_and(|s| matches!(s.content.as_ref(), "- " | "+ " | "  ")))
    });
    let decoration = gutter.or_else(|| {
        line.spans
            .first()
            .filter(|s| tool.is_some() && s.content == super::glyphs::choose("◆", "♦"))
    });
    let start = usize::from(decoration.is_some());
    let end = line
        .spans
        .iter()
        .position(|s| user && s.style == timestamp::style())
        .unwrap_or(line.spans.len());
    if start >= end {
        Selectable::None
    } else if start == 0 && end == line.spans.len() {
        Selectable::All
    } else {
        Selectable::Spans(start..end)
    }
}

fn item_rows<'a>(
    item: &'a ConversationItem,
    cache: &'a ItemCache,
    visibility: ToolCardVisibility,
    locale: LocaleContext,
) -> Rows<'a> {
    if cache.round_hidden {
        return Rows::Borrowed(&[]);
    }
    match item {
        ConversationItem::ToolCard { state, tool, .. } => {
            let visibility = card_visibility(tool, state, visibility);
            Rows::Owned(card_display_lines(tool, state, cache, visibility, locale))
        }
        _ => Rows::Borrowed(&cache.rendered.lines),
    }
}

fn card_visibility(
    tool: &str,
    state: &CardState,
    visibility: ToolCardVisibility,
) -> ToolCardVisibility {
    if matches!(tool, "ask_user" | "exit_plan_mode") {
        ToolCardVisibility::Expanded
    } else if matches!(
        state,
        CardState::Denied { .. } | CardState::Settled { is_error: true, .. }
    ) && visibility == ToolCardVisibility::Hidden
    {
        ToolCardVisibility::Collapsed
    } else {
        visibility
    }
}

fn card_shows_identifier(tool: &str, state: &CardState, visibility: ToolCardVisibility) -> bool {
    visibility != ToolCardVisibility::Hidden
        && (visibility == ToolCardVisibility::Expanded
            || matches!(
                state,
                CardState::Denied { .. } | CardState::Settled { is_error: true, .. }
            ))
        && !matches!(tool, "request_plan_mode" | "propose_goal")
}

fn item_row_count(
    item: &ConversationItem,
    cache: &ItemCache,
    visibility: ToolCardVisibility,
) -> usize {
    if cache.round_hidden {
        return 0;
    }
    if let ConversationItem::ToolCard { state, tool, .. } = item {
        let effective = card_visibility(tool, state, visibility);
        let base = match effective {
            ToolCardVisibility::Hidden => 0,
            ToolCardVisibility::Expanded => cache.rendered.lines.len(),
            ToolCardVisibility::Collapsed => {
                cache.rendered.lines.len().min(MAX_TOOL_OUTPUT_LINES)
                    + usize::from(cache.rendered.lines.len() > MAX_TOOL_OUTPUT_LINES)
            }
        };
        return base + usize::from(card_shows_identifier(tool, state, effective));
    }
    cache.rendered.lines.len()
}

fn append_round_duration(
    lines: &mut [Line<'static>],
    header: &rounds::RoundHeader,
    locale: LocaleContext,
) {
    let Some(line) = lines.last_mut() else {
        return;
    };
    line.spans.push(Span::styled(
        header.suffix(locale),
        theme::style(theme::Role::Dim),
    ));
}

#[allow(clippy::too_many_arguments)]
fn render_item(
    item: &ConversationItem,
    width: usize,
    stream_marker: Option<&'static str>,
    reasoning_expanded: bool,
    hide_reasoning: bool,
    locale: LocaleContext,
    steering: bool,
    table_bars: &mut Vec<RenderedTableBar>,
) -> Vec<Line<'static>> {
    match item {
        ConversationItem::User { text } if steering => render_steering_block(text, width),
        ConversationItem::User { text } => render_user_block(text, width),
        ConversationItem::Compaction {
            text,
            disclosure,
            expanded,
            ..
        } => render_compaction(text, disclosure.as_ref(), *expanded, width, locale),
        ConversationItem::Assistant {
            text,
            reasoning,
            reasoning_running,
            ..
        } => render_assistant(
            text,
            if hide_reasoning {
                None
            } else {
                reasoning.as_deref()
            },
            *reasoning_running,
            reasoning_expanded,
            width,
            stream_marker,
            locale,
            table_bars,
        ),
        ConversationItem::ToolCard {
            tool,
            arguments,
            state,
            ..
        } => render_tool_card_localized(tool, arguments, state, width, locale),
        ConversationItem::ProcessNotice { message, .. } => super::osc8::wrap_plain(
            &locale.render(message),
            width.max(1),
            theme::style(theme::Role::Dim),
        ),
        ConversationItem::Followups { items, selected } => {
            render_followups(items, *selected, width, locale)
        }
        // run 终态通知（G7）：dim 单行，每个停止都解释自己。
        ConversationItem::TurnEnd {
            text, presentation, ..
        } => vec![Line::from(Span::styled(
            format!(
                "· {}",
                presentation
                    .as_ref()
                    .map(|m| locale.render(m))
                    .unwrap_or_else(|| text.clone())
            ),
            theme::style(theme::Role::Dim),
        ))],
    }
}

fn render_followups(
    items: &[String],
    selected: Option<usize>,
    width: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(Span::styled(
        locale.text("tui.followups_title").to_owned(),
        theme::style(theme::Role::Faint),
    ))];
    for (index, text) in items.iter().enumerate() {
        let (row_style, marker_style) = if selected == Some(index) {
            (theme::style(theme::Role::Selected), Style::default())
        } else {
            (Style::default(), theme::style(theme::Role::Faint))
        };
        for (line_index, line) in wrap_followup(text, width).into_iter().enumerate() {
            let marker = if line_index == 0 {
                super::glyphs::choose("✦ ", "* ")
            } else {
                "  "
            };
            lines.push(
                Line::from(vec![Span::styled(marker, marker_style), Span::raw(line)])
                    .style(row_style),
            );
        }
    }
    lines
}

fn wrap_followup(text: &str, width: usize) -> Vec<String> {
    wrap_text(text, width.saturating_sub(2).max(1))
}

fn assistant_content_flags(item: &ConversationItem) -> (bool, bool) {
    match item {
        ConversationItem::Assistant {
            text, reasoning, ..
        } => (
            !text.trim().is_empty(),
            reasoning.as_deref().is_some_and(|v| !v.trim().is_empty()),
        ),
        _ => (false, false),
    }
}

fn compaction_matches(
    item: &ConversationItem,
    seq: u64,
    disclosure: Option<&crate::session::replay::CompactionDisclosure>,
) -> bool {
    let ConversationItem::Compaction {
        seq: existing_seq,
        disclosure: existing,
        ..
    } = item
    else {
        return false;
    };
    *existing_seq == seq
        || disclosure
            .and_then(|data| data.id.as_ref())
            .is_some_and(|id| existing.as_ref().and_then(|data| data.id.as_ref()) == Some(id))
}

fn render_compaction(
    text: &str,
    disclosure: Option<&crate::session::replay::CompactionDisclosure>,
    expanded: bool,
    width: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let label = match disclosure.and_then(|value| value.records) {
        Some(count) => {
            locale.render(&UiMessage::new("round.compacted_records").arg("count", count))
        }
        None => locale.text("round.compacted").to_owned(),
    };
    let mut lines = vec![Line::from(Span::styled(
        format!("{} {label}", if expanded { "▾" } else { "▸" }),
        theme::style(theme::Role::Dim),
    ))];
    if !expanded {
        return lines;
    }
    if let Some(value) = disclosure {
        if let Some((start, end)) = value.range {
            lines.push(Line::from(
                locale.render(
                    &UiMessage::new("round.range")
                        .arg("start", start)
                        .arg("end", end),
                ),
            ));
        }
        if let Some(count) = value.estimated_tokens {
            lines.push(Line::from(
                locale.render(&UiMessage::new("round.tokens").arg("count", count)),
            ));
        }
    }
    lines.push(Line::from(locale.text("round.summary").to_owned()));
    lines.extend(render_markdown(text, width.max(1)));
    lines
}

/// 终态原因 → 通知文本。终态是封闭集之外的兜底已在回放适配器侧
/// 归并为 Error（"unsupported turn-end kind: …"），此处任何变体都
/// 产出非空解释（G7：未知终态显示通用解释而非静默）。
#[cfg(test)]
pub(crate) fn turn_end_notice_text(reason: &ReplayTurnEnd) -> String {
    turn_end_notice_message(reason).english()
}
fn turn_end_notice_message(reason: &ReplayTurnEnd) -> UiMessage {
    match reason {
        ReplayTurnEnd::Completed => UiMessage::new("tui.turn_completed"),
        ReplayTurnEnd::Aborted { cause } if cause == "user" => UiMessage::new("tui.turn_cancelled"),
        ReplayTurnEnd::Aborted { cause } => {
            UiMessage::new("tui.turn_aborted").arg("cause", cause.clone())
        }
        ReplayTurnEnd::Blocked => UiMessage::new("tui.turn_blocked"),
        ReplayTurnEnd::MaxTokens => UiMessage::new("tui.turn_max_tokens"),
        ReplayTurnEnd::Interrupted => UiMessage::new("tui.turn_interrupted"),
        ReplayTurnEnd::Error { message, .. } => {
            UiMessage::new("tui.turn_error").arg("detail", diagnostic_notice_text(message))
        }
    }
}

/// GFB（2026-12-15）：终态携带的定向提示码 → 额外一行可行动建议
///（`tui.turn_hint_*`）。错误行照常先行（原始诊断保持可见），提示行
/// 紧随其后；未知码返回 None（呈现层不猜测，沿用通用错误通知）。
/// 将结构化提示码（`ModelErrorHint::as_str()`）映射为可行动的本地化提示行。
/// 未知码返回 `None`（呈现层不猜测，沿用通用错误通知）。
pub(crate) fn turn_hint_message(code: &str) -> Option<UiMessage> {
    let key = match code {
        "gateway_first_byte" => "tui.turn_hint_gateway_first_byte",
        "content_refused" => "tui.turn_hint_content_refused",
        "quota_exhausted" => "tui.turn_hint_quota_exhausted",
        "empty_response" => "tui.turn_hint_empty_response",
        "invalid_tool_arguments" => "tui.turn_hint_invalid_tool_arguments",
        "context_capacity" => "tui.turn_hint_context_capacity",
        "pre_switch_compaction_failed" => "tui.turn_hint_pre_switch_compaction_failed",
        _ => return None,
    };
    Some(UiMessage::new(key))
}

fn turn_end_hint_message(reason: &ReplayTurnEnd) -> Option<UiMessage> {
    match reason {
        ReplayTurnEnd::Error {
            hint: Some(code), ..
        } => turn_hint_message(code),
        _ => None,
    }
}

/// `prompt.settled` 控制帧 outcome → 转录通知文本（RUNERR-1，attached
/// 实时路径）。standalone（`settle_finished_run`）与 journal 回放
/// （`turn_end_notice_text`）已显示 `error: …`，本函数让第三条腿同源：
///
/// - `failed` 带原因 → `error: {原因}`，与另两条面完全同词汇；
/// - `failed` 缺原因字段（旧版/异常宿主）→ 明确的 no-reason 标注，
///   不伪装成有原因也不静默（E1/E3）；
/// - `completed`/`cancelled` 原样，取消绝不误标失败（E3）；
/// - 缺失/未知 type 沿用既有的 `settled` 兜底文案。
///
/// 原因文本经 `diagnostic_notice_text`（E4：凭据遮蔽 + 单行折叠 +
/// 有界截断）。
pub(crate) fn settled_outcome_notice(payload: &serde_json::Value) -> UiMessage {
    let outcome = &payload["outcome"];
    match outcome["type"].as_str() {
        Some("failed") => match outcome["error"].as_str() {
            Some(error) if !error.is_empty() => {
                UiMessage::new("tui.turn_error").arg("detail", diagnostic_notice_text(error))
            }
            _ => UiMessage::new("tui.turn_no_reason"),
        },
        Some("completed") => UiMessage::new("tui.turn_completed"),
        Some("cancelled") => UiMessage::new("tui.turn_cancelled"),
        _ => UiMessage::new("tui.turn_settled"),
    }
}

/// GFB：settled 帧 outcome 的定向提示码 → 额外提示行（与回放腿的
/// [`turn_end_hint_message`] 同码表；未知码 None）。
pub(crate) fn settled_outcome_hint(payload: &serde_json::Value) -> Option<UiMessage> {
    let outcome = &payload["outcome"];
    if outcome["type"].as_str() == Some("failed") {
        return outcome["hint"].as_str().and_then(turn_hint_message);
    }
    None
}

/// 诊断文本进转录前的统一管线（E4，返工 F1/r3/r4）：
/// **折叠 → 遮蔽 → 截断**。两个边界反例钉住这个顺序：
/// - CF-R2-1：凭据扫描只认空白分隔，`Bearer\n<值>` 若在折叠前扫描，
///   LF 阻断识别、折叠又把 LF 变空格——凭据可见。折叠必须在遮蔽前。
/// - CF-R3-1：截断若在遮蔽前，会把本来可识别的完整 token（如 232
///   字符前缀后的 `sk-…29 字符`）切成低于识别阈值的 8 字符片段泄露。
///   遮蔽必须看到完整文本；截断只处理已遮蔽文本，不产生半截凭据。
///
/// live 与 replay 共用同一归属，保证跨端一致。
pub(crate) fn diagnostic_notice_text(raw: &str) -> String {
    truncate_notice(
        &redact_for_notice(&fold_notice_whitespace(raw)),
        NOTICE_LIMIT,
    )
}

/// 折叠行内不可见字符：控制字符与 Unicode 行/段分隔符（U+2028/U+2029
/// 是 Zl/Zp 类，**不是** `char::is_control` 的 Cc 类，返工 F1 反例）→ 空格。
fn fold_notice_whitespace(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

/// 超过 `limit` 个字符时截断并加省略号。
fn truncate_notice(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.trim_end().to_owned();
    }
    let mut truncated: String = text.chars().take(limit).collect();
    truncated.push('…');
    truncated
}

const NOTICE_LIMIT: usize = 240;

/// 遮蔽入口（E4/返工 F1）：复用 core 的单一脱敏原语 `redact_secrets`
///（INV-K1：Bearer 标记值、`sk-` 前缀长 token、keyish 赋值值三族），
/// 经 client_ports 出口供前端共享——不另立第二套凭据词表。provider/
/// journal 出口已按不变量脱敏；这里是前端转录入口对绕过那些出口的
/// 错误来源（异常宿主帧、宿主 worker 崩溃文案等）的同一道闸。
fn redact_for_notice(text: &str) -> String {
    crate::redact_secrets(text)
}

/// 工具卡 = 单行状态头 + dim 正文（参数 + 结果）。缓存持有**展开全文**，
/// 折叠/隐藏在展平阶段按 visibility 裁剪（先渲染后截断——上游 07-23
/// 教训：先截断源文本会撕开多行结构）。
#[cfg(test)]
fn render_tool_card(
    tool: &str,
    arguments: &Value,
    state: &CardState,
    width: usize,
) -> Vec<Line<'static>> {
    render_tool_card_localized(tool, arguments, state, width, LocaleContext::default())
}
fn tool_heading(tool: &str, state: &CardState, locale: LocaleContext) -> Line<'static> {
    let role = match state {
        CardState::Denied { .. } | CardState::Settled { is_error: true, .. } => theme::Role::Error,
        CardState::Settled { .. } => theme::Role::Dim,
        CardState::Pending => theme::Role::Dim,
    };
    let glyph = super::glyphs::choose("◆", "♦");
    let heading = locale.render(
        &UiMessage::new("tui.tool_heading")
            .arg("glyph", glyph)
            .arg_message("tool", super::localization::workflow_tool_name(tool)),
    );
    let style = theme::style(role);
    let mut line = Line::from(vec![
        Span::styled(glyph, style),
        Span::styled(heading.trim_start_matches(glyph).to_owned(), style),
    ]);
    match state {
        CardState::Settled {
            is_error: false, ..
        } => line.spans.push(Span::styled(
            super::glyphs::choose(" ✓", " √"),
            theme::style(theme::Role::Success),
        )),
        CardState::Denied { .. } | CardState::Settled { is_error: true, .. } => {
            line.spans.push(Span::styled(
                super::glyphs::choose(" ✗", " x"),
                theme::style(theme::Role::Error),
            ))
        }
        CardState::Pending => {}
    }
    line
}
fn render_tool_card_localized(
    tool: &str,
    arguments: &Value,
    state: &CardState,
    width: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let mut lines = vec![tool_heading(tool, state, locale)];
    push_tool_target(lines.first_mut(), tool, arguments);
    let canonical = tool.rsplit(":host:").next().unwrap_or(tool);
    let preview = if canonical == "run_command" && arguments["command"].is_string() {
        None
    } else if tool.rsplit(":host:").next() == Some("edit_file") {
        arguments
            .as_object()
            .and_then(|args| super::popup::edit_preview(args, width, locale, false))
    } else {
        tool_argument_lines_localized(tool, arguments, width, locale)
    };
    if let Some(argument_lines) = preview {
        lines.extend(argument_lines);
    } else if super::scrollback::tool_target(tool, &arguments.to_string()).is_none() {
        // 未知工具：参数 JSON 兜底（dim）。
        lines.push(Line::from(Span::styled(
            serde_json::to_string_pretty(arguments).unwrap_or_default(),
            theme::style(theme::Role::Dim),
        )));
    }
    if matches!(tool, "request_plan_mode" | "propose_goal") {
        lines.push(Line::from(locale.render(
            &UiMessage::new("web.tool_action.identifier").arg("name", tool),
        )));
    }
    match state {
        CardState::Pending => {}
        CardState::Settled { output, is_error } => {
            if *is_error {
                if matches!(tool, "ui_apps" | "ui_tree" | "ui_wait" | "ui_act")
                    && let Ok(message) =
                        serde_json::from_value::<UiMessage>(output["presentation"].clone())
                {
                    lines.push(Line::from(Span::styled(
                        locale.render(&message),
                        theme::style(theme::Role::Error),
                    )));
                }
                lines.push(Line::from(Span::styled(
                    format!("✗ {}", concise_error_text(output)),
                    theme::style(theme::Role::Error),
                )));
            } else {
                push_settled_text(&mut lines, tool, output, arguments);
            }
        }
        CardState::Denied { reason } => {
            lines.push(Line::from(Span::styled(
                locale.render(&UiMessage::new("tui.card_denied").arg("reason", reason.clone())),
                theme::style(theme::Role::Error),
            )));
        }
    }
    lines
}

fn push_tool_target(line: Option<&mut Line<'static>>, tool: &str, arguments: &Value) {
    let Some(line) = line else {
        return;
    };
    let raw = serde_json::to_string(arguments).unwrap_or_default();
    let Some(target) = super::scrollback::tool_target(tool, &raw) else {
        return;
    };
    line.spans.push(Span::styled(
        format!(" {target}"),
        theme::style(theme::Role::Dim),
    ));
}

fn command_output(output: &Value) -> String {
    if !["stdout", "stderr", "pty"]
        .iter()
        .any(|key| output[*key].is_string())
    {
        return value_display_text(output);
    }
    let mut result = String::new();
    for text in ["stdout", "stderr", "pty"]
        .iter()
        .filter_map(|key| output[*key].as_str())
        .filter(|s| !s.is_empty())
    {
        if !result.is_empty() && !result.ends_with('\n') {
            result.push('\n');
        }
        result.push_str(text);
    }
    result
}

fn search_rows(output: &Value, args: &Value) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    let mut last = None;
    let query = args["query"].as_str().filter(|s| !s.is_empty());
    for found in output["matches"].as_array().into_iter().flatten() {
        let path = found["path"].as_str();
        if path != last
            && let Some(path) = path
        {
            rows.push(Line::styled(
                super::diff::visible_text(path),
                Style::default().fg(theme::current().path),
            ));
            last = Some(path);
        }
        let Some(text) = found["text"].as_str() else {
            continue;
        };
        let text = super::diff::visible_text(text);
        let mut spans = vec![Span::styled(
            format!("{} ", found["line"].as_u64().unwrap_or(1)),
            theme::style(theme::Role::DiffGutter),
        )];
        let mut cursor = 0;
        if let Some(query) = query {
            for (index, matched) in text.match_indices(query) {
                spans.push(Span::raw(text[cursor..index].to_owned()));
                spans.push(Span::styled(
                    matched.to_owned(),
                    Style::default()
                        .fg(theme::current().fuzzy_accent)
                        .add_modifier(Modifier::BOLD),
                ));
                cursor = index + matched.len();
            }
        }
        spans.push(Span::raw(text[cursor..].to_owned()));
        rows.push(Line::from(spans));
    }
    rows
}

fn push_settled_text(lines: &mut Vec<Line<'static>>, tool: &str, output: &Value, args: &Value) {
    match tool.rsplit(":host:").next().unwrap_or(tool) {
        "run_command" => lines.extend(super::scrollback::ansi_lines(&command_output(output))),
        "search" if output["matches"].is_array() => lines.extend(search_rows(output, args)),
        "read_file" if output["content"].is_string() => {
            let lang = args["path"]
                .as_str()
                .and_then(|p| std::path::Path::new(p).extension())
                .and_then(|ext| ext.to_str())
                .unwrap_or("");
            let mut engine = super::syntax::SyntectHighlighter::new(lang);
            let first = output["start_line"].as_u64().unwrap_or(1);
            for (i, row) in output["content"]
                .as_str()
                .unwrap_or_default()
                .lines()
                .enumerate()
            {
                let mut spans = vec![Span::styled(
                    format!("{:>3} ", first.saturating_add(i as u64)),
                    theme::style(theme::Role::DiffGutter),
                )];
                spans.extend(engine.paint(&super::diff::visible_text(row)));
                lines.push(Line::from(spans));
            }
        }
        _ => {
            let text = super::scrollback::plain_ansi(&value_display_text(output));
            lines.push(Line::from(vec![
                Span::styled("✓", theme::style(theme::Role::Success)),
                Span::styled(format!(" {text}"), theme::style(theme::Role::Dim)),
            ]));
        }
    }
}

fn value_display_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// 失败工具卡默认呈现人类可读的 error/message 摘要，避免把 argument_recovery 等
/// 机器恢复 JSON 直接糊进对话流；完整原始 JSON 仍保留在展开技术详情中。
fn concise_error_text(value: &Value) -> String {
    if let Some(error) = value
        .get("error")
        .or_else(|| value.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return error.to_owned();
    }
    value_display_text(value)
}

/// 从 Markdown 文本中提取最后一个围栏代码块正文（支持 3+ 个 `` ` `` 或 `~` 围栏）。
pub(super) fn extract_last_code_block(markdown: &str) -> Option<String> {
    let mut open: Option<(char, usize)> = None;
    let mut current: Vec<&str> = Vec::new();
    let mut last_block: Option<String> = None;

    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim_start();
        if let Some((fence_ch, fence_len)) = open {
            let close_len = trimmed.chars().take_while(|&c| c == fence_ch).count();
            let rest = trimmed[close_len..].trim();
            if close_len >= fence_len && rest.is_empty() {
                last_block = Some(current.join("\n"));
                current.clear();
                open = None;
            } else {
                current.push(raw_line);
            }
            continue;
        }
        if let Some(first) = trimmed.chars().next().filter(|&c| c == '`' || c == '~') {
            let count = trimmed.chars().take_while(|&c| c == first).count();
            if count >= 3 {
                let info = &trimmed[count..];
                if first == '~' || !info.contains('`') {
                    open = Some((first, count));
                    current.clear();
                }
            }
        }
    }
    if open.is_some() && !current.is_empty() {
        last_block = Some(current.join("\n"));
    }
    last_block.filter(|code| !code.is_empty())
}

fn fold_cached_card(tool: &str, cache: &ItemCache, locale: LocaleContext) -> Vec<Line<'static>> {
    if tool.rsplit(":host:").next() == Some("run_command") {
        return fold_command_card(&cache.rendered.lines, locale);
    }
    let budget = MAX_TOOL_OUTPUT_LINES;
    if cache.rendered.lines.len() <= budget {
        return cache.rendered.lines.clone();
    }
    let head = budget.div_ceil(2);
    let tail = budget - head;
    fold_with_marker(
        &cache.rendered.lines,
        head,
        tail,
        locale,
        "tui.card_more",
        cache.rendered.lines.len() - budget,
    )
}

fn fold_command_card(lines: &[Line<'static>], locale: LocaleContext) -> Vec<Line<'static>> {
    if lines.len() <= 1 {
        return lines.to_vec();
    }
    let body = &lines[1..];
    if body.len() <= 5 {
        return lines.to_vec();
    }
    let mut rows = vec![lines[0].clone()];
    rows.extend(super::scrollback::execute_truncation(body, |count| {
        Line::styled(
            locale.render(&UiMessage::new("tui.exec_lines_hidden").arg("count", count.to_string())),
            theme::style(theme::Role::Dim),
        )
    }));
    rows
}

fn fold_with_marker(
    lines: &[Line<'static>],
    head: usize,
    tail: usize,
    locale: LocaleContext,
    key: &str,
    hidden: usize,
) -> Vec<Line<'static>> {
    let mut rows = lines[..head].to_vec();
    rows.push(Line::from(Span::styled(
        locale.render(&UiMessage::new(key).arg("count", hidden.to_string())),
        theme::style(theme::Role::Dim),
    )));
    rows.extend(lines[lines.len() - tail..].to_vec());
    rows
}

/// 卡片在当前 visibility 下的展示行。折叠 = head/tail 各
/// `MAX_TOOL_OUTPUT_LINES/2` + 计数标记；隐藏 = 0 行（G5）。
/// `run_command` 只在折叠时按头 2 + 省略 + 尾 3 截断，缓存保留全文。
/// 展开态及错误/拒绝态保留原始技术标识符（宪法：展开技术详情保留原名）。
fn card_display_lines(
    tool: &str,
    state: &CardState,
    cache: &ItemCache,
    visibility: ToolCardVisibility,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let mut out = match visibility {
        ToolCardVisibility::Hidden => return Vec::new(),
        ToolCardVisibility::Expanded => cache.rendered.lines.clone(),
        ToolCardVisibility::Collapsed => fold_cached_card(tool, cache, locale),
    };
    if cache.rendered.lines.len() > MAX_TOOL_OUTPUT_LINES
        && let Some(title) = out.first_mut()
    {
        let chevron = if visibility == ToolCardVisibility::Expanded {
            super::glyphs::choose(" ▾", " v")
        } else {
            super::glyphs::choose(" ›", " >")
        };
        title
            .spans
            .push(Span::styled(chevron, theme::current().dim()));
    }
    if card_shows_identifier(tool, state, visibility) {
        out.push(Line::from(Span::styled(
            locale.render(&UiMessage::new("web.tool_action.identifier").arg("name", tool)),
            theme::style(theme::Role::Dim),
        )));
    }
    out
}

/// 用户消息块：`❯ ` 前缀 + 背景填充到内容区满宽（横贯左右的视觉长条，
/// 用户 2026-08-19 反馈恢复）。行尾填充是**纯视觉**：复制出口
/// [`ConversationModel::row_plain_text`] 统一裁尾，复制文本保持干净（G4
/// 守在出口而非行内容）。
/// pending steering 回显块：与用户块同构但整体 dim、尾行追加 queued
/// 标记——它是"已入队、下一模型步生效"的视图状态（INV-SV1），claim
/// 后由 `confirm_pending_steering` 升级为正式用户块。
fn render_pending_steering(text: &str, width: usize, locale: LocaleContext) -> Vec<Line<'static>> {
    let style = theme::style(theme::Role::Dim);
    let marker = theme::style(theme::Role::Faint);
    let text_width = width.saturating_sub(2).max(1);
    let wrapped = wrap_text(text, text_width.saturating_sub(2).max(1));
    let last = wrapped.len().saturating_sub(1);
    wrapped
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            let (prefix, prefix_style) = if index == 0 {
                (crate::tui::glyphs::prompt_arrow(), marker)
            } else {
                ("  ", style)
            };
            let queued = if index == last {
                locale.text("tui.queued_suffix")
            } else {
                ""
            };
            let used = UnicodeWidthStr::width(prefix)
                + UnicodeWidthStr::width(line.as_str())
                + UnicodeWidthStr::width(queued);
            let padding = " ".repeat(width.saturating_sub(used));
            Line::from(vec![
                Span::styled(prefix.to_owned(), prefix_style),
                Span::styled(line, style),
                Span::styled(queued.to_owned(), marker),
                Span::styled(padding, style),
            ])
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
struct LiveSteerReception {
    input_id: String,
    input_text: String,
    phase: crate::SteerReceptionPhase,
    verdict: crate::SteerReceptionVerdict,
    text: String,
    withdrawn: bool,
    interrupted: bool,
    settled: bool,
}

fn steer_reception_status_key(reception: &LiveSteerReception) -> &'static str {
    if reception.settled {
        "reception.status_settled"
    } else if reception.phase == crate::SteerReceptionPhase::Completed && reception.withdrawn {
        "reception.status_handled"
    } else if reception.interrupted || reception.verdict == crate::SteerReceptionVerdict::Interrupt
    {
        "reception.status_interrupt"
    } else if reception.verdict == crate::SteerReceptionVerdict::Pass {
        "reception.status_pass"
    } else {
        "reception.status_pending"
    }
}

fn render_steer_reception(
    reception: &LiveSteerReception,
    width: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let body_width = width.saturating_sub(2).max(1);
    if reception.withdrawn && !reception.input_text.is_empty() {
        let prompt_style = theme::style(theme::Role::Dim);
        let arrow = crate::tui::glyphs::prompt_arrow();
        for (idx, part) in wrap_text(&reception.input_text, body_width.saturating_sub(2).max(1))
            .into_iter()
            .enumerate()
        {
            let prefix = if idx == 0 { arrow } else { "  " };
            lines.push(Line::from(vec![
                Span::styled(prefix.to_owned(), theme::style(theme::Role::Faint)),
                Span::styled(part, prompt_style),
            ]));
        }
    }
    let badge_role = if reception.withdrawn {
        theme::Role::Success
    } else if reception.settled {
        theme::Role::Dim
    } else {
        theme::Role::AssistantMarker
    };
    let status = locale.text(steer_reception_status_key(reception));
    lines.push(Line::from(vec![
        Span::styled("✦ ", theme::style(badge_role)),
        Span::styled(
            locale.text("reception.title").to_owned(),
            theme::style(theme::Role::AssistantMarker).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", theme::style(theme::Role::Faint)),
        Span::styled(status.to_owned(), theme::style(theme::Role::Dim)),
    ]));
    if !reception.text.trim().is_empty() {
        let text_style = if reception.settled {
            theme::style(theme::Role::Dim)
        } else {
            Style::default()
        };
        for part in wrap_text(reception.text.trim(), body_width) {
            lines.push(Line::from(vec![
                Span::styled("  ", theme::style(theme::Role::Faint)),
                Span::styled(part, text_style),
            ]));
        }
    }
    lines
}

/// Applied steering stays in the transcript without the question band.
fn render_steering_block(text: &str, width: usize) -> Vec<Line<'static>> {
    let style = theme::style(theme::Role::Dim);
    let text_width = width.saturating_sub(2).max(1);
    super::osc8::wrap_plain(text, text_width.saturating_sub(2).max(1), style)
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            let prefix = if index == 0 {
                crate::tui::glyphs::steer_mark()
            } else {
                "  "
            };
            let used = UnicodeWidthStr::width(prefix) + line.width();
            let padding = " ".repeat(width.saturating_sub(used));
            let mut spans = vec![Span::styled(prefix.to_owned(), style)];
            spans.extend(line.spans);
            spans.push(Span::styled(padding, style));
            Line::from(spans)
        })
        .collect()
}

fn render_user_block(text: &str, width: usize) -> Vec<Line<'static>> {
    let style = theme::style(theme::Role::UserBlock);
    let marker = theme::style(theme::Role::UserMarker);
    let text_width = width.saturating_sub(2).max(1);
    super::osc8::wrap_plain(text, text_width.saturating_sub(2).max(1), style)
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            let (prefix, prefix_style) = if index == 0 {
                (crate::tui::glyphs::prompt_arrow(), marker)
            } else {
                ("  ", style)
            };
            let used = UnicodeWidthStr::width(prefix) + line.width();
            let padding = " ".repeat(width.saturating_sub(used));
            let mut spans = vec![Span::styled(prefix.to_owned(), prefix_style)];
            for span in line.spans {
                if super::theme::link_span_tag(span.style).is_some() {
                    spans.push(span);
                    continue;
                }
                for word in span.content.split_inclusive(char::is_whitespace) {
                    let token = word.trim_end();
                    if token.len() > 1 && token.starts_with(['/', '@']) {
                        spans.push(Span::styled(
                            token.to_owned(),
                            style.fg(theme::current().accent_thinking),
                        ));
                        spans.push(Span::styled(word[token.len()..].to_owned(), style));
                    } else {
                        spans.push(Span::styled(word.to_owned(), style))
                    }
                }
            }
            spans.push(Span::styled(padding, style));
            Line::from(spans)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn render_assistant(
    text: &str,
    reasoning: Option<&str>,
    reasoning_running: bool,
    reasoning_expanded: bool,
    width: usize,
    stream_marker: Option<&'static str>,
    locale: LocaleContext,
    table_bars: &mut Vec<RenderedTableBar>,
) -> Vec<Line<'static>> {
    // 流式进行中的 assistant 以"太阳"四分圆帧作前缀（灰色，保持圆形
    // 字形——与落定 ⏺ 同色族，与状态栏蓝色盲文 spinner 不同形不同
    // 色），等待首 token / 长思考时不再是静止的 ⏺；落定后（run 结束）
    // 回到常驻 ⏺。
    let marker = match stream_marker {
        Some(frame) => Span::styled(
            format!("{frame} "),
            theme::style(theme::Role::AssistantMarker),
        ),
        None => Span::styled("⏺ ", theme::style(theme::Role::AssistantMarker)),
    };
    let reasoning = reasoning.filter(|value| !value.trim().is_empty());
    let mut lines = Vec::new();
    if let Some(reasoning) = reasoning {
        lines.push(reasoning_summary(
            reasoning,
            reasoning_running,
            reasoning_expanded,
            width,
            &marker,
            locale,
        ));
        if reasoning_expanded {
            let style = theme::style(theme::Role::Faint).add_modifier(if super::glyphs::legacy() {
                Modifier::empty()
            } else {
                Modifier::ITALIC
            });
            lines.extend(super::osc8::wrap_plain(reasoning, width.max(1), style));
        }
        // Think 是回答前的独立披露区：只在回答正文已经出现时留一行
        // 呼吸空间。纯思考阶段不凭空增加尾部空行，展开态则在完整推理
        // 正文之后、正式回答之前保持同一间距。
        if !text.is_empty() {
            lines.push(Line::from(""));
        }
    }

    if !text.is_empty() {
        let text_width = width.saturating_sub(2).max(1);
        let rendered = render_assistant_markdown(
            text,
            text_width,
            lines.len(),
            stream_marker.is_some(),
            locale,
            table_bars,
        );
        let has_reasoning = reasoning.is_some();
        lines.extend(rendered.into_iter().enumerate().map(|(index, line)| {
            let mut spans = vec![if index == 0 && !has_reasoning {
                marker.clone()
            } else {
                Span::raw("  ")
            }];
            spans.extend(line.spans);
            Line::from(spans)
        }));
    }
    // Preserve the existing waiting-first-token marker before either
    // reasoning or answer text arrives.
    if lines.is_empty() {
        lines.push(Line::from(marker));
    }
    lines
}

fn render_assistant_markdown(
    text: &str,
    text_width: usize,
    row_offset: usize,
    streaming: bool,
    locale: LocaleContext,
    table_bars: &mut Vec<RenderedTableBar>,
) -> Vec<Line<'static>> {
    if streaming {
        return render_markdown_streaming(text, text_width);
    }
    let (rows, mut bars) = render_markdown_with_tables(text, text_width, locale);
    for bar in &mut bars {
        bar.row += row_offset;
        for button in &mut bar.buttons {
            button.column += 2;
        }
    }
    table_bars.extend(bars);
    rows
}

fn truncate_display_width(text: &str, max: usize) -> String {
    use unicode_width::UnicodeWidthChar;

    if max == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(text) <= max {
        return text.to_owned();
    }
    let content_width = max.saturating_sub(1);
    let mut used = 0usize;
    let mut out = String::new();
    for character in text.chars() {
        let width = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + width > content_width {
            break;
        }
        used += width;
        out.push(character);
    }
    out.push('…');
    out
}

fn reasoning_summary(
    reasoning: &str,
    reasoning_running: bool,
    reasoning_expanded: bool,
    width: usize,
    marker: &Span<'static>,
    locale: LocaleContext,
) -> Line<'static> {
    let summary = if reasoning_running {
        reasoning.lines().rev().find(|line| !line.trim().is_empty())
    } else {
        reasoning.lines().find(|line| !line.trim().is_empty())
    }
    .unwrap_or(reasoning)
    .trim();
    let disclosure = if reasoning_expanded { "▾" } else { "▸" };
    let prefix_width = 2 + 2 + UnicodeWidthStr::width(locale.text("tui.think_prefix"));
    let summary = truncate_display_width(summary, width.saturating_sub(prefix_width));
    Line::from(vec![
        marker.clone(),
        Span::styled(
            locale.render(&UiMessage::new("tui.think_label").arg("disclosure", disclosure)),
            theme::style(theme::Role::ThinkingGlyph).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", theme::style(theme::Role::Faint)),
        Span::styled(summary, theme::style(theme::Role::Faint)),
    ])
}

#[cfg(all(test, feature = "runtime-tests"))]
mod tests {
    #[test]
    fn followup_selection_requires_explicit_confirmation_and_new_turn_clears_it() {
        let mut model = super::ConversationModel::new();
        model.set_followups(vec!["one".into(), "two".into(), "three".into()]);
        use crate::tui::followups::Navigation;
        assert_eq!(model.navigate_followups(Navigation::Next), None);
        assert_eq!(model.navigate_followups(Navigation::Open), Some(None));
        assert_eq!(model.navigate_followups(Navigation::Next), Some(None));
        assert_eq!(model.navigate_followups(Navigation::Close), Some(None));
        assert_eq!(model.navigate_followups(Navigation::Pick), None);
        assert_eq!(model.navigate_followups(Navigation::Open), Some(None));
        assert_eq!(model.navigate_followups(Navigation::Next), Some(None));
        assert_eq!(
            model.navigate_followups(Navigation::Pick),
            Some(Some("two".into()))
        );
        assert_eq!(model.navigate_followups(Navigation::Open), None);
        model.set_followups(vec!["stale".into()]);
        model.push_user("new turn".into());
        assert_eq!(model.navigate_followups(Navigation::Open), None);
    }

    #[test]
    fn live_compaction_is_deduplicated_against_both_replay_and_older_pages() {
        use crate::session::replay::{CompactionDisclosure, ReplayEvent};
        let data = CompactionDisclosure {
            id: Some("same-compaction".into()),
            records: Some(3),
            ..Default::default()
        };
        let event = ReplayEvent::Compaction {
            seq: 42,
            turn: 1,
            time_ms: 100,
            summary_text: "summary".into(),
            disclosure: Some(data.clone()),
        };
        let mut model = super::ConversationModel::new();
        model.record_compaction(42, "summary".into(), data.clone());
        model.record_compaction(42, "summary".into(), data);
        model.apply_replay(std::slice::from_ref(&event));
        model.prepend_replay(&[event]);
        assert_eq!(model.items.len(), 1);
        assert!(
            matches!(&model.items[0].0, super::ConversationItem::Compaction { text, .. } if text == "summary")
        );
    }

    #[test]
    fn delayed_compaction_notice_preserves_open_assistant_stream() {
        use crate::session::replay::CompactionDisclosure;
        let mut model = super::ConversationModel::new();
        model.open_stream_assistant("provider", "model");
        model.append_stream_text("before ");
        model.record_compaction(42, "summary".into(), CompactionDisclosure::default());
        model.append_stream_text("after");
        assert!(matches!(
            &model.items[0].0,
            super::ConversationItem::Compaction { .. }
        ));
        assert!(
            matches!(&model.items[1].0, super::ConversationItem::Assistant { text, .. } if text == "before after")
        );
    }

    #[test]
    fn replay_preserves_compaction_disclosure_and_legacy_absence() {
        use crate::session::replay::{CompactionDisclosure, ReplayEvent};
        let disclosure = CompactionDisclosure {
            id: Some("compact-1".into()),
            range: Some((2, 9)),
            records: Some(4),
            estimated_tokens: Some(123),
        };
        let events = [
            ReplayEvent::Compaction {
                seq: 10,
                turn: 1,
                time_ms: 1,
                summary_text: "summary".into(),
                disclosure: Some(disclosure.clone()),
            },
            ReplayEvent::Compaction {
                seq: 11,
                turn: 1,
                time_ms: 2,
                summary_text: "old summary".into(),
                disclosure: None,
            },
        ];
        let mut model = super::ConversationModel::from_replay(&events);
        assert_eq!(model.items[0].1.replay_seq, Some(10));
        assert_eq!(model.items[0].1.replay_turn, Some(1));
        assert!(matches!(&model.items[0].0,
            super::ConversationItem::Compaction { disclosure: Some(value), .. } if value == &disclosure));
        assert!(matches!(
            &model.items[1].0,
            super::ConversationItem::Compaction {
                disclosure: None,
                ..
            }
        ));
        model.ensure_rendered(80);
        assert_eq!(model.items[0].1.rendered.lines.len(), 1);
        assert_eq!(
            model.toggle_compaction_at(0, 1, super::ToolCardVisibility::Collapsed),
            Some(0)
        );
        model.ensure_rendered(80);
        let lines = model.items[0]
            .1
            .rendered
            .lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        assert!(lines.iter().any(|line| line.contains("123")));
        assert!(lines.iter().any(|line| line.contains("summary")));
        assert_eq!(
            model.toggle_compaction_at(0, 1, super::ToolCardVisibility::Collapsed),
            Some(0)
        );
        model.ensure_rendered(80);
        assert_eq!(model.items[0].1.rendered.lines.len(), 1);
        model.apply_replay(&events);
        assert_eq!(
            model.items.len(),
            2,
            "replayed compactions must not duplicate"
        );
        model.prepend_replay(&events);
        assert_eq!(
            model.items.len(),
            2,
            "overlapping history must not duplicate"
        );
    }

    use super::*;
    use crate::test_support::{
        SharedEvents, TestBehavior, TestProviderPlugin, configure_test_model, roots,
    };
    use crate::{BootstrapApplication, Project};
    use std::sync::{Arc, Mutex};

    #[test]
    fn tool_card_success_emphasizes_only_the_checkmark() {
        let lines = render_tool_card(
            "read_file",
            &serde_json::json!({"path":"demo.rs"}),
            &CardState::Settled {
                output: Value::String("contents".into()),
                is_error: false,
            },
            60,
        );
        assert_eq!(lines[0].spans[0].style, theme::style(theme::Role::Dim));
        let result = lines.last().expect("result row");
        assert_eq!(result.spans[0].content, "✓");
        assert_eq!(result.spans[0].style, theme::style(theme::Role::Success));
        assert_eq!(result.spans[1].content, " contents");
        assert_eq!(result.spans[1].style, theme::style(theme::Role::Dim));

        let pending = render_tool_card("read_file", &Value::Null, &CardState::Pending, 60);
        assert_eq!(pending[0].spans[0].style, theme::style(theme::Role::Dim));
        let failed = render_tool_card(
            "read_file",
            &Value::Null,
            &CardState::Settled {
                output: Value::String("failed".into()),
                is_error: true,
            },
            60,
        );
        assert_eq!(failed[0].spans[0].style, theme::style(theme::Role::Error));
        assert_eq!(
            failed.last().unwrap().spans[0].style,
            theme::style(theme::Role::Error)
        );

        // 带机器恢复 JSON（argument_recovery / edit_recovery）的失败输出，
        // 默认渲染只显示人类可读的 error 摘要，完整原始 JSON 保留在技术详情（tool_block_text）。
        let recovery_output = serde_json::json!({
            "error": "edit_file: 'old_str' not found — read the file and copy the exact text",
            "edit_recovery": { "code": "not_found", "edit_index": 0 }
        });
        let state = CardState::Settled {
            output: recovery_output,
            is_error: true,
        };
        let rendered = render_tool_card(
            "edit_file",
            &serde_json::json!({"path": "src/lib.rs"}),
            &state,
            100,
        );
        let text = rendered
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("edit_file: 'old_str' not found"));
        assert!(
            !text.contains("edit_recovery"),
            "raw recovery JSON must not clutter card summary: {text}"
        );
        let detail = tool_block_text(
            "edit_file",
            &serde_json::json!({"path": "src/lib.rs"}),
            &state,
        );
        assert!(
            detail.contains("edit_recovery"),
            "expanded technical detail must keep original diagnostics: {detail}"
        );
    }

    #[test]
    fn streaming_assistant_marker_spins_while_open_and_settles_when_closed() {
        // 2026-08-19 用户反馈：等待首 token / 长思考时，转录区是一动不
        // 动的 ⏺。不变量：run 进行中（前端设置活动帧），开放 assistant
        // 项的前缀是 spinner 帧（品牌蓝）；帧切换触发重渲染（缓存键含
        // 帧）；run 结束落定回 ⏺。
        let mut model = ConversationModel::new();
        model.push_user("hello".into());
        model.apply_run_event(&RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        let has = |model: &mut ConversationModel, glyph: &str| {
            let lines = model.visible_lines(0, 20, 40, ToolCardVisibility::Collapsed);
            lines
                .iter()
                .any(|line| line.spans.iter().any(|span| span.content == glyph))
        };
        model.set_stream_marker(Some("◐"));
        assert!(
            has(&mut model, "◐ "),
            "open assistant carries the sun frame"
        );
        // 换帧必须重渲染（缓存键含帧），不能停留在旧帧。
        model.set_stream_marker(Some("◓"));
        assert!(
            has(&mut model, "◓ "),
            "frame change re-renders the open item"
        );
        // 落定：run 结束后回到常驻 ⏺。
        model.set_stream_marker(None);
        assert!(
            has(&mut model, "⏺ "),
            "settled assistant keeps the static marker"
        );
    }

    /// 用户实测：Thinking 阶段只有状态栏动画，对话区没有推理摘要。
    /// 不变量：开放态展示最新非空行，落定态展示首个非空行；推理正文
    /// 不得因为 assistant 正文尚为空而消失。预修复渲染器只读取 text，
    /// 本测试在 `Think`/摘要断言处失败。
    #[test]
    fn reasoning_has_a_live_latest_line_and_a_settled_first_line() {
        let mut model = ConversationModel::new();
        model.apply_run_event(&RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        model.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::ReasoningDelta {
                delta: "first thought\nlatest thought".into(),
            },
        });
        let plain = |model: &mut ConversationModel| {
            model
                .visible_lines(0, 20, 60, ToolCardVisibility::Collapsed)
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        model.set_stream_marker(Some("◐"));
        let live = plain(&mut model);
        assert!(live.contains("Think"), "{live:?}");
        assert!(live.contains("latest thought"), "{live:?}");

        model.set_stream_marker(None);
        let settled = plain(&mut model);
        assert!(settled.contains("first thought"), "{settled:?}");

        model.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "final answer".into(),
            },
        });
        let answered = plain(&mut model);
        assert!(
            answered.contains("first thought\n\n  final answer"),
            "Think disclosure and answer need one blank row: {answered:?}"
        );

        assert!(model.toggle_reasoning(), "first Ctrl+R expands reasoning");
        let expanded = plain(&mut model);
        assert!(expanded.contains("\nfirst thought"), "{expanded:?}");
        assert!(expanded.contains("\nlatest thought"), "{expanded:?}");
        assert!(
            expanded.contains("\nlatest thought\n\n  final answer"),
            "expanded reasoning and answer need one blank row: {expanded:?}"
        );
        assert!(
            !model.toggle_reasoning(),
            "second Ctrl+R collapses reasoning"
        );
        let collapsed = plain(&mut model);
        assert!(!collapsed.contains("\nlatest thought"), "{collapsed:?}");
    }

    #[test]
    fn cache_hits_until_content_or_width_changes() {
        let mut model = ConversationModel::new();
        model.push_user("hello".into());
        model.ensure_rendered(40);
        let first = model.visible_lines(0, 10, 40, ToolCardVisibility::Collapsed);
        assert_eq!(
            first
                .iter()
                .filter(|row| row.to_string().contains("hello"))
                .count(),
            1
        );
        model.ensure_rendered(40);
        let second = model.visible_lines(0, 10, 40, ToolCardVisibility::Collapsed);
        assert_eq!(first, second);
        // 新内容置脏：重渲染后总行数增长（total_rows 随 ensure 刷新）。
        model.push_user("again".into());
        model.ensure_rendered(40);
        assert!(model.total_lines(ToolCardVisibility::Collapsed) > first.len());
        // 宽度变化使缓存失效但不崩溃。
        let wide = model.visible_lines(0, 50, 80, ToolCardVisibility::Collapsed);
        assert!(!wide.is_empty());
    }

    #[test]
    fn unchanged_transcript_reuses_both_widths_and_content_changes_invalidate_them() {
        let mut model = ConversationModel::new();
        model.push_assistant_for_test("Initial response with enough words to wrap.");
        model.ensure_rendered(80);
        let wide = model.items[0].1.rendered.lines.as_ptr();
        model.ensure_rendered(20);
        let narrow = model.items[0].1.rendered.lines.as_ptr();
        model.ensure_rendered(80);
        assert_eq!(model.items[0].1.rendered.lines.as_ptr(), wide);
        model.ensure_rendered(20);
        assert_eq!(model.items[0].1.rendered.lines.as_ptr(), narrow);

        let (item, cache) = &mut model.items[0];
        let ConversationItem::Assistant { text, .. } = item else {
            unreachable!()
        };
        *text = "Updated response".into();
        cache.dirty = true;
        for width in [80, 20] {
            let lines = model.visible_lines(0, 10, width, ToolCardVisibility::Collapsed);
            assert!(
                lines
                    .iter()
                    .any(|line| line.to_string().contains("Updated response"))
            );
        }
    }

    /// pending steering 区生命周期（docs/todo/steering-visibility-recall.md
    /// INV-SV1/SV2/SV4/SV5）：入队即刻可见（dim + queued 标记，位于
    /// 流式 assistant 之后）；claim 升级 front、落为正式用户项；召回
    /// LIFO；区为空时直灌事件向后兼容；run 结束清区。
    #[test]
    fn pending_steering_zone_lifecycle() {
        let plain = |model: &mut ConversationModel| {
            model
                .visible_lines(0, 40, 60, ToolCardVisibility::Collapsed)
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut model = ConversationModel::new();
        model.push_user("start".into());
        model.apply_run_event(&RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        model.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "working".into(),
            },
        });

        // 入队即刻可见（INV-SV1），徽标计数派生自同一区。
        model.push_pending_steering("first".into());
        model.push_pending_steering("second".into());
        assert_eq!(model.pending_steering_count(), 2);
        let joined = plain(&mut model);
        let arrow = crate::tui::glyphs::prompt_arrow();
        assert!(
            joined.contains(&format!("{arrow}first · queued")),
            "{joined:?}"
        );
        assert!(
            joined.contains(&format!("{arrow}second · queued")),
            "{joined:?}"
        );

        // LIFO 召回（INV-SV4 区侧半边）。
        assert_eq!(model.recall_pending_steering(), Some("second".to_owned()));
        assert_eq!(model.pending_steering_count(), 1);
        let joined = plain(&mut model);
        assert!(
            !joined.contains("second"),
            "the recalled echo disappears: {joined:?}"
        );

        // claim 升级（INV-SV2）：front 出区、落为正式用户项——无 queued
        // 标记，且位置在 assistant 之后（journal/回放同序）。
        model.apply_run_event(&RunEvent::SteeringApplied {
            message: crate::message::MessageContent::text("first"),
            client_message_id: None,
            request_digest: None,
            receipt: None,
        });
        assert_eq!(model.pending_steering_count(), 0);
        let joined = plain(&mut model);
        assert!(
            joined.contains(&format!("{}first", crate::tui::glyphs::prompt_arrow()))
                && !joined.contains("queued"),
            "the confirmed message renders as a regular user block: {joined:?}"
        );

        // 区为空时直灌事件（向后兼容：不 panic，直接 push_user）。
        model.apply_run_event(&RunEvent::SteeringApplied {
            message: crate::message::MessageContent::text("direct"),
            client_message_id: None,
            request_digest: None,
            receipt: None,
        });
        assert!(
            plain(&mut model).contains(&format!("{}direct", crate::tui::glyphs::prompt_arrow()))
        );

        // 丢弃（INV-SV5）。
        model.push_pending_steering("gone".into());
        assert_eq!(model.discard_pending_steering(), 1);
        assert_eq!(model.pending_steering_count(), 0);
        assert!(!plain(&mut model).contains("gone"));
    }

    /// W1-29/W1-13：陈旧的 `SteeringApplied`（上一 run 收尾窗口送达，
    /// 事件不携带 run 身份）不得弹掉**本** run 的队首 pending——确认按
    /// 文本匹配出区，失配时降级为普通用户项追加，队列不动。pre-fix 红：
    /// 无条件 `pop_front` 会把 "second" 弹掉。
    #[test]
    fn stale_steering_applied_does_not_pop_the_newer_runs_pending_queue() {
        let plain = |model: &mut ConversationModel| {
            model
                .visible_lines(0, 40, 60, ToolCardVisibility::Collapsed)
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut model = ConversationModel::default();
        model.push_pending_steering("second".into());
        model.confirm_pending_steering("first".into());
        assert_eq!(
            model.pending_steering_count(),
            1,
            "a mismatched confirmation must leave the queue untouched"
        );
        let joined = plain(&mut model);
        assert!(
            joined.contains(&format!(
                "{}second · queued",
                crate::tui::glyphs::prompt_arrow()
            )),
            "the pending echo survives the stale event: {joined:?}"
        );
        assert!(
            joined.contains(&format!("{}first", crate::tui::glyphs::prompt_arrow()))
                && !joined.contains("first · queued"),
            "the stale text still lands as a regular user item (journal 顺序权威): {joined:?}"
        );
    }

    /// INV-SV6：pending 区不进 items——流式 assistant 仍是最后一个
    /// item 且继续续写。
    #[test]
    fn pending_steering_does_not_break_streaming_appends() {
        let mut model = ConversationModel::new();
        model.apply_run_event(&RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        model.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "working".into(),
            },
        });
        model.push_pending_steering("queued".into());
        model.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: " more".into(),
            },
        });
        let joined = model
            .visible_lines(0, 40, 60, ToolCardVisibility::Collapsed)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("working more"),
            "the open assistant still appends after the pending zone: {joined:?}"
        );
        assert!(
            joined.contains(&format!(
                "{}queued · queued",
                crate::tui::glyphs::prompt_arrow()
            )),
            "{joined:?}"
        );
    }

    /// G4 双面不变式：复制出口无行尾空白；用户块渲染满宽（视觉长条，
    /// 2026-08-19 用户反馈恢复）。
    #[test]
    fn user_block_spans_full_width_but_copies_clean() {
        let mut model = ConversationModel::new();
        model.push_user("hello world".into());
        model.ensure_rendered(30);
        // 视觉：每行总显示宽度 = 内容区满宽（含背景填充）。
        let lines = model.visible_lines(0, 4, 30, ToolCardVisibility::Collapsed);
        let row = &lines[0];
        let total: usize = row
            .spans
            .iter()
            .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
            .sum();
        assert_eq!(total, 30, "user block fills the content width");
        // 复制：row_plain_text（选区复制的唯一出口）无行尾空白。
        for row_index in 0..model.total_lines(ToolCardVisibility::Collapsed) {
            let plain = model.row_plain_text(row_index, 30, ToolCardVisibility::Collapsed);
            assert_eq!(plain.trim_end(), plain, "G4 copy boundary: {plain:?}");
        }
    }

    /// GFB：定向提示码的选择纪律——只有已知码产出第二行提示，未知码
    /// 与无码保持通用错误通知（呈现层不猜测）。settled 腿同码表。
    #[test]
    fn turn_end_hint_selects_only_the_known_gateway_first_byte_code() {
        for code in [
            "gateway_first_byte",
            "content_refused",
            "quota_exhausted",
            "empty_response",
            "invalid_tool_arguments",
            "context_capacity",
            "pre_switch_compaction_failed",
        ] {
            let hinted = ReplayTurnEnd::Error {
                message: "cut".into(),
                hint: Some(code.into()),
            };
            assert!(
                turn_end_hint_message(&hinted).is_some(),
                "known hint `{code}` must produce a hint line"
            );
            let settled = serde_json::json!({
                "outcome": {"type": "failed", "error": "cut", "hint": code}
            });
            assert!(
                settled_outcome_hint(&settled).is_some(),
                "settled hint `{code}` must produce a hint line"
            );
        }
        let plain = ReplayTurnEnd::Error {
            message: "cut".into(),
            hint: None,
        };
        let unknown = ReplayTurnEnd::Error {
            message: "cut".into(),
            hint: Some("mystery".into()),
        };
        assert!(turn_end_hint_message(&plain).is_none());
        assert!(turn_end_hint_message(&unknown).is_none());
        let no_hint = serde_json::json!({"outcome": {"type": "failed", "error": "cut"}});
        assert!(settled_outcome_hint(&no_hint).is_none());
    }

    /// G7（停止原因全覆盖）：每个终态变体（含上游未知 kind 的兜底
    /// Error）都产出非空通知——没有静默的停止。
    #[test]
    fn every_turn_end_reason_has_a_notice() {
        let reasons = [
            ReplayTurnEnd::Completed,
            ReplayTurnEnd::Aborted {
                cause: "user".into(),
            },
            ReplayTurnEnd::Aborted {
                cause: "disposed".into(),
            },
            ReplayTurnEnd::Blocked,
            ReplayTurnEnd::MaxTokens,
            ReplayTurnEnd::Interrupted,
            ReplayTurnEnd::Error {
                message: "boom".into(),
                hint: None,
            },
            // 回放适配器对未知 kind 的兜底形态。
            ReplayTurnEnd::Error {
                message: "unsupported turn-end kind: future".into(),
                hint: None,
            },
        ];
        for reason in &reasons {
            let text = turn_end_notice_text(reason);
            assert!(!text.trim().is_empty(), "{reason:?} must explain itself");
        }
        // 通知渲染为 dim 单行。
        let mut model = ConversationModel::new();
        model.push_turn_end(turn_end_notice_text(&ReplayTurnEnd::Completed));
        model.ensure_rendered(40);
        // 通知 1 行 + 统一分隔空行。
        assert_eq!(model.total_lines(ToolCardVisibility::Collapsed), 2);
        let line = model.visible_lines(0, 1, 40, ToolCardVisibility::Collapsed);
        assert_eq!(
            line[0]
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            "· completed"
        );
    }

    #[test]
    fn zero_row_items_do_not_contribute_separator_rows() {
        let mut model = ConversationModel::new();
        model.push_user("hi".into());
        model.ensure_rendered(40);
        let user_rows = model.total_lines(ToolCardVisibility::Hidden);
        model.open_tool_card("call-1".into(), "read_file".into(), Value::Null);
        model.settle_tool_card(
            "call-1",
            CardState::Settled {
                output: Value::String("ok".into()),
                is_error: false,
            },
        );
        model.ensure_rendered(40);
        // B5 之前卡片不渲染：行数 = 用户块 1 行 + 分隔 1 行。
        assert_eq!(
            model.total_lines(ToolCardVisibility::Hidden),
            user_rows,
            "hidden cards contribute zero rows (G5)"
        );
        assert!(model.total_lines(ToolCardVisibility::Collapsed) > user_rows);
        assert!(
            model.total_lines(ToolCardVisibility::Expanded)
                >= model.total_lines(ToolCardVisibility::Collapsed)
        );
    }

    /// G2（live = replay，前端侧）：真实会话经完整 application 跑一遍，
    /// live `RunEvent` 流与 journal 回放分别喂两个模型，item 事实必须
    /// 相等。呈现性差异按下列规则归一（与 core 侧 T1 对拍的规则一致）：
    /// - 拒绝路径 live 记 `Denied{reason}`、journal 只落 isError 结果
    ///   （decided 无理由字段、无被拒参数）→ 双方归一为"错误卡"；
    /// - 工具输出的字符串/JSON 形态差异 → 统一比较文本形式。
    #[derive(Debug, PartialEq)]
    enum Fact {
        User(String),
        Assistant {
            text: String,
            reasoning: Option<String>,
            tool_calls: usize,
        },
        Card {
            call_id: String,
            tool: String,
            errored: bool,
        },
    }

    fn facts(model: &ConversationModel) -> Vec<Fact> {
        model
            .items
            .iter()
            .filter(|(item, _)| !matches!(item, ConversationItem::Followups { .. }))
            .map(|(item, _)| match item {
                ConversationItem::User { text } => Fact::User(text.clone()),
                ConversationItem::Compaction { text, .. } => {
                    Fact::User(format!("<compaction> {text}"))
                }
                ConversationItem::Followups { .. } => unreachable!(),
                ConversationItem::ProcessNotice { message, .. } => {
                    Fact::User(format!("<process> {}", message.english()))
                }
                ConversationItem::Assistant {
                    text,
                    reasoning,
                    tool_calls,
                    ..
                } => Fact::Assistant {
                    text: text.clone(),
                    reasoning: reasoning.clone(),
                    tool_calls: tool_calls.len(),
                },
                ConversationItem::ToolCard {
                    call_id,
                    tool,
                    state,
                    ..
                } => Fact::Card {
                    call_id: call_id.clone(),
                    tool: tool.clone(),
                    errored: !matches!(
                        state,
                        CardState::Settled {
                            is_error: false,
                            ..
                        }
                    ),
                },
                ConversationItem::TurnEnd { .. } => Fact::User("<turn-end>".into()),
            })
            .collect()
    }

    use crate::test_support::load_replay;

    fn assert_frontend_parity(tag: &str, behavior: TestBehavior, deny: bool) {
        let (storage_root, project_root) = roots(tag);
        std::fs::create_dir_all(&project_root).expect("project dir");
        let bootstrap =
            BootstrapApplication::open(Project::new(&project_root), storage_root.clone())
                .expect("bootstrap");
        let mut application = bootstrap
            .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
            .expect("mount");
        configure_test_model(&application);

        let prompt = "please write the file";
        let live = Arc::new(Mutex::new(Vec::new()));
        let (completion, receiver) = std::sync::mpsc::channel();
        let approver: Arc<dyn crate::PermissionApprover> = if deny {
            Arc::new(
                |_request: crate::PermissionRequest, _cancel: &crate::model::CancelToken| {
                    crate::PermissionDecision::Deny {
                        reason: "not allowed".into(),
                    }
                },
            )
        } else {
            Arc::new(
                |_request: crate::PermissionRequest, _cancel: &crate::model::CancelToken| {
                    crate::PermissionDecision::Allow
                },
            )
        };
        let handle = application
            .start_run(crate::ApplicationRunRequest {
                message: crate::message::PendingMessage::text(prompt),
                asker: None,
                approver,
                events: Box::new(SharedEvents(Arc::clone(&live))),
                completion,
            })
            .expect("start");
        handle.join().expect("run joins");
        let result = receiver.recv().expect("completion");
        application.close().expect("close");

        // live：用户消息由提交路径压入（RunEvent 不携带用户输入），
        // 其余事件逐条喂模型。
        let mut live_model = ConversationModel::new();
        live_model.push_user(prompt.into());
        for event in live.lock().expect("live events").iter() {
            live_model.apply_run_event(event);
        }
        live_model.settle_streamed_output("write attempted");
        // 镜像 finish_run 的终态通知（B7/G7：live 与 replay 同源文本）。
        let notice = match &result {
            Ok(done) if done.cancelled => "cancelled".to_owned(),
            Ok(_) => "completed".to_owned(),
            Err(failure) => format!("error: {}", failure.error),
        };
        live_model.push_turn_end(notice);

        let replay_events = load_replay(&storage_root);
        let replay_model = ConversationModel::from_replay(&replay_events);

        assert_eq!(
            facts(&live_model),
            facts(&replay_model),
            "G2: live 与回放必须构造同一组转录事实（{tag}）"
        );
        std::fs::remove_dir_all(storage_root.parent().expect("base")).ok();
    }

    #[test]
    fn live_and_replay_agree_for_an_allowed_tool_run() {
        assert_frontend_parity("conv-parity-allow", TestBehavior::WriteFile, false);
    }

    #[test]
    fn live_and_replay_agree_for_a_denied_tool_run() {
        assert_frontend_parity("conv-parity-deny", TestBehavior::WriteFile, true);
    }

    #[test]
    fn live_and_replay_agree_for_a_failed_run() {
        assert_frontend_parity("conv-parity-fail", TestBehavior::Failure, false);
    }

    #[test]
    fn tool_card_identifier_rows_are_counted_in_total_lines_and_bottom_viewport() {
        let mut model = ConversationModel::new();
        // 连续多张展开/失败/拒绝工具卡，每张在显示详情时都会额外生成一行技术名称。
        for (idx, tool) in ["read_file", "edit_file", "run_command", "write_file"]
            .iter()
            .enumerate()
        {
            let call_id = format!("call-{idx}");
            model.open_tool_card(call_id.clone(), (*tool).into(), serde_json::json!({}));
            if idx % 2 == 0 {
                model.settle_tool_card(
                    &call_id,
                    CardState::Settled {
                        output: serde_json::json!("boom"),
                        is_error: true,
                    },
                );
            } else {
                model.settle_tool_card(
                    &call_id,
                    CardState::Denied {
                        reason: "denied".into(),
                    },
                );
            }
        }
        model.apply_run_event(&RunEvent::ModelRequested {
            provider: "p".into(),
            model: "m".into(),
            turn: 1,
        });
        model.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "line 1\nline 2\nline 3\nFINAL_TAIL_LINE".into(),
            },
        });
        model.settle_streamed_output("line 1\nline 2\nline 3\nFINAL_TAIL_LINE");
        model.ensure_rendered(80);

        for vis in [ToolCardVisibility::Expanded, ToolCardVisibility::Collapsed] {
            let total = model.total_lines(vis);
            let all = model.visible_lines(0, total + 32, 80, vis);
            assert_eq!(
                total,
                all.len(),
                "total_lines must match rendered row count including technical identifier rows ({vis:?})"
            );
            let viewport = 6usize;
            let bottom_start = total.saturating_sub(viewport);
            let bottom_view = model.visible_lines(bottom_start, viewport, 80, vis);
            let last_non_empty = bottom_view
                .iter()
                .rev()
                .map(|l| l.to_string())
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default();
            assert!(
                last_non_empty.contains("FINAL_TAIL_LINE"),
                "scrolling to bottom must reveal the final reply line ({vis:?}), got: {last_non_empty:?}"
            );
        }
    }

    #[test]
    fn exploration_tools_group_in_collapsed_mode_while_pending_errors_and_interactive_break_out() {
        let mut model = ConversationModel::new();
        model.set_locale(LocaleContext::new(
            clat_core::client_ports::presentation::Locale::English,
        ));
        // 连续 3 张正常结束的只读探索工具卡应合并为 1 条 Exploration 摘要组。
        for (id, tool) in [("e1", "read_file"), ("e2", "search"), ("e3", "list_files")] {
            model.open_tool_card(id.into(), tool.into(), serde_json::json!({"path": "a.rs"}));
            model.settle_tool_card(
                id,
                CardState::Settled {
                    output: serde_json::json!("ok"),
                    is_error: false,
                },
            );
        }
        // 紧接着一张失败只读卡与一张 Pending 只读卡，必须破壳外露不被折叠。
        model.open_tool_card("err".into(), "read_file".into(), serde_json::json!({}));
        model.settle_tool_card(
            "err",
            CardState::Settled {
                output: serde_json::json!("not found"),
                is_error: true,
            },
        );
        model.open_tool_card("pend".into(), "search".into(), serde_json::json!({}));
        model.ensure_rendered(80);

        let vis = ToolCardVisibility::Collapsed;
        let total = model.total_lines(vis);
        let lines = model.visible_lines(0, total + 10, 80, vis);
        assert_eq!(
            total,
            lines.len(),
            "total_lines must equal materialized slot rows"
        );
        let joined = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("▸ Explored 3 steps · 1 read, 1 search, 1 list"),
            "3 consecutive settled exploration tools must collapse into one group: {joined}"
        );
        assert!(
            joined.contains("Tool / Read a file") && joined.contains("Technical name: read_file"),
            "failed read_file must stay ungrouped and expose technical id: {joined}"
        );
        assert!(
            joined.contains("Tool / Search project files"),
            "pending search must stay ungrouped: {joined}"
        );

        // 点击第 0 行展开探索组：组头变 ▾，3 张子卡全部现身，且 total_lines 精确对齐。
        assert_eq!(model.toggle_tool_or_group_at_row(0, vis), Some(0));
        let expanded_total = model.total_lines(vis);
        let expanded_lines = model.visible_lines(0, expanded_total + 10, 80, vis);
        assert_eq!(expanded_total, expanded_lines.len());
        let expanded_joined = expanded_lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(expanded_joined.contains("▾ Explored 3 steps"));
        assert!(expanded_joined.contains(&format!(
            "{} Tool / Read a file",
            super::super::glyphs::choose("◆", "♦")
        )));

        // 单独点击展开组内的第一张子卡（行 2，紧跟组头行 0 + 空行 1），该单卡独立展开并露出 Technical name。
        assert_eq!(model.toggle_tool_or_group_at_row(2, vis), Some(2));
        let card_expanded = model
            .visible_lines(0, 40, 80, vis)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            card_expanded.contains("Technical name: read_file"),
            "single card click must expand card details: {card_expanded}"
        );

        // 再次点击组头（行 0）收回整组回 1 行。
        assert_eq!(model.toggle_tool_or_group_at_row(0, vis), Some(0));
        assert_eq!(model.total_lines(vis), total);
    }

    #[test]
    fn native_file_and_search_results_render_content_and_preserve_copy() {
        let mut model = super::ConversationModel::new();
        model.open_tool_card(
            "read".into(),
            "read_file".into(),
            serde_json::json!({"path":"src/a.rs","max_bytes":42}),
        );
        model.settle_tool_card(
            "read",
            CardState::Settled {
                output: serde_json::json!({"content":"let x = 1;\nlet y = 2;","start_line":23}),
                is_error: false,
            },
        );
        let lines = model.visible_lines(0, 64, 80, ToolCardVisibility::Expanded);
        assert!(lines.iter().any(|l| l.to_string() == " 23 let x = 1;"));
        assert_eq!(model.block_plain(0), "src/a.rs\nlet x = 1;\nlet y = 2;");
        let mut search = super::ConversationModel::new();
        search.open_tool_card(
            "search".into(),
            "search".into(),
            serde_json::json!({"query":"needle"}),
        );
        search.settle_tool_card("search",CardState::Settled{output:serde_json::json!({"matches":[{"path":"a.rs","line":3,"text":"first needle"},{"path":"a.rs","line":4,"text":"next needle"}]}),is_error:false});
        let rows = search.visible_lines(0, 64, 80, ToolCardVisibility::Expanded);
        assert_eq!(rows.iter().filter(|r| r.to_string() == "a.rs").count(), 1);
        let hit = rows
            .iter()
            .position(|r| r.to_string() == "4 next needle")
            .unwrap();
        assert_eq!(
            search.row_selection_text(hit, 80, ToolCardVisibility::Expanded, 0, usize::MAX),
            "next needle"
        );
    }

    #[test]
    fn collapsed_command_hides_the_middle_while_plain_text_keeps_it() {
        use crate::{ModelEvent, RunEvent};
        let mut model = super::ConversationModel::new();
        let output = [
            "\u{1b}[31mred-head\u{1b}[0m",
            "unique-middle-1",
            "unique-middle-2",
            "unique-middle-4",
            "unique-middle-5",
            "unique-middle-6",
            "unique-middle-7",
            "unique-tail-8",
            "unique-tail-9",
            "unique-tail-10",
        ]
        .join("\n");
        model.open_tool_card(
            "call-cmd".into(),
            "run_command".into(),
            serde_json::json!({"command": "echo probe"}),
        );
        model.settle_tool_card(
            "call-cmd",
            super::CardState::Settled {
                output: serde_json::json!({"stdout":output,"stderr":"native-stderr","exit_code":0}),
                is_error: false,
            },
        );
        let collapsed = super::ToolCardVisibility::Collapsed;
        let folded = model.visible_lines(0, 80, 80, collapsed);
        model.ensure_rendered(80);
        let total = model.total_lines(collapsed);
        let folded_again = model.visible_lines(0, total + 5, 80, collapsed);
        assert_eq!(
            folded_again.len(),
            total,
            "folded rows must match the count"
        );
        let folded_text = folded
            .iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !folded_text.contains("unique-middle-4"),
            "collapsed card must hide the middle line: {folded_text}"
        );
        assert!(
            folded_text.contains("unique-tail-10"),
            "collapsed card must keep the tail: {folded_text}"
        );
        let expanded = super::ToolCardVisibility::Expanded;
        let full = model.visible_lines(0, 80, 80, expanded);
        let red = full
            .iter()
            .find(|line| {
                line.spans
                    .iter()
                    .any(|span| span.content.contains("red-head"))
            })
            .expect("expanded card keeps the colored line");
        let span = red
            .spans
            .iter()
            .find(|span| span.content.contains("red-head"))
            .expect("colored span");
        assert_eq!(
            span.style.fg,
            crate::tui::theme::ansi_sgr(false, Some(31)).fg
        );
        let full_text = full
            .iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            folded_text.contains("unique-middle-1") && folded_text.contains("native-stderr"),
            "{folded_text}"
        );
        assert!(full_text.contains("unique-middle-4"), "{full_text}");
        let plain = model.block_plain(0);
        assert!(plain.contains("echo probe"), "{plain}");
        assert!(plain.contains("unique-middle-4"), "{plain}");
        model.open_tool_card(
            "call-deny".into(),
            "run_command".into(),
            serde_json::json!({"command": "rm probe"}),
        );
        model.settle_tool_card(
            "call-deny",
            super::CardState::Denied {
                reason: "policy-blocked".into(),
            },
        );
        let denied = model.block_plain(1);
        assert!(
            denied.contains("rm probe") && denied.contains("policy-blocked"),
            "{denied}"
        );
        model.apply_run_event(&RunEvent::ModelRequested {
            turn: 1,
            provider: "p".into(),
            model: "m".into(),
        });
        model.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::ReasoningDelta {
                delta: "only-thought".into(),
            },
        });
        let assistant = model.block_len() - 1;
        assert_eq!(model.block_plain(assistant), "only-thought");
        model.apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "said-this".into(),
            },
        });
        assert_eq!(model.block_plain(assistant), "said-this\nonly-thought");
        assert!(
            model.discard_open_assistant(),
            "open assistant without tool calls must be retractable on refusal"
        );
        assert!(
            !model.discard_open_assistant(),
            "second discard must be a no-op"
        );
        assert_eq!(model.block_len(), assistant);
    }

    #[test]
    fn steer_reception_renders_handled_and_pass_lifecycle() {
        let plain = |model: &mut ConversationModel| {
            model
                .visible_lines(0, 80, 72, ToolCardVisibility::Collapsed)
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut model = ConversationModel::new();
        model.push_pending_steering("where are we?".into());
        model.apply_steer_reception(&crate::SteerReceptionEvent {
            session_id: "s1".into(),
            input_id: "in-1".into(),
            input_text: "where are we?".into(),
            phase: crate::SteerReceptionPhase::Started,
            verdict: crate::SteerReceptionVerdict::Pending,
            delta: String::new(),
            text: String::new(),
            withdrawn: false,
            interrupted: false,
            model: None,
        });
        model.apply_steer_reception(&crate::SteerReceptionEvent {
            session_id: "s1".into(),
            input_id: "in-1".into(),
            input_text: "where are we?".into(),
            phase: crate::SteerReceptionPhase::Completed,
            verdict: crate::SteerReceptionVerdict::Handled,
            delta: String::new(),
            text: "Running unit tests right now.".into(),
            withdrawn: true,
            interrupted: false,
            model: Some("flash".into()),
        });
        // 直接解答并撤回后，pending steering 队列项应移除，但问答卡片保持可见。
        assert_eq!(model.pending_steering_count(), 0);
        let rendered = plain(&mut model);
        assert!(rendered.contains("where are we?"), "{rendered}");
        assert!(
            rendered.contains("Running unit tests right now."),
            "{rendered}"
        );
        assert!(
            rendered.contains("Answered directly"),
            "handled status should render cleanly: {rendered}"
        );

        // Pass 路径：保留 pending steering，并在 confirm_pending_steering 后切换为 settled 状态。
        model.push_pending_steering("switch to json".into());
        model.apply_steer_reception(&crate::SteerReceptionEvent {
            session_id: "s1".into(),
            input_id: "in-2".into(),
            input_text: "switch to json".into(),
            phase: crate::SteerReceptionPhase::Completed,
            verdict: crate::SteerReceptionVerdict::Pass,
            delta: String::new(),
            text: "Forwarded for the next step.".into(),
            withdrawn: false,
            interrupted: false,
            model: Some("flash".into()),
        });
        assert_eq!(model.pending_steering_count(), 1);
        model.confirm_pending_steering("switch to json".into());
        let after_confirm = plain(&mut model);
        assert!(
            after_confirm.contains("Primary model has received"),
            "settled status should update after claim: {after_confirm}"
        );
    }
}
