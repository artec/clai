//! 只读探索工具自动分组（TUI-OC-06）与单卡展开投影。
//!
//! 连续 ≥ 2 张正常结束的只读探索工具卡在全局 `Collapsed` 态下合并为单行摘要组，
//! 待审批（`Pending`）、失败（`is_error`）、拒绝（`Denied`）与人机交互工具强制破壳外露，
//! 永不被折叠隐藏；所有行数、视口切片、选区复制、锚点定位与点击命中共享同一份 `DisplaySlot`。

use std::collections::BTreeSet;
use std::ops::Range;

use clat_core::client_ports::presentation::{LocaleContext, UiMessage};
use ratatui::text::{Line, Span};

use super::{
    CardState, ConversationItem, ItemCache, Rows, ToolCardVisibility, item_row_count, item_rows,
};
use crate::tui::theme;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ExplorationBucket {
    Read,
    Search,
    List,
    Web,
    Inspect,
}

/// 统一展示槽位：由 `ConversationModel::items` 派生，作为全部行号与渲染路径的单一真源。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DisplaySlot {
    /// 普通条目或展开探索组内的单张子卡。
    Item { index: usize },
    /// 折叠态只读探索摘要组（合并 `indices` 区间为 1 行摘要）。
    CollapsedGroup {
        indices: Range<usize>,
        anchor_id: u64,
    },
    /// 展开态探索组头行（1 行 `▾` 摘要，下方紧跟逐条 `Item`；再次点击收回整组）。
    ExpandedGroupHeader {
        indices: Range<usize>,
        anchor_id: u64,
    },
    /// 已结束轮次的折叠摘要。单独一行，`start` 是该轮开头的用户消息。
    RoundFold { start: usize },
}

/// 识别只读探索类工具；人机交互与写/执行类工具返回 `None`，绝不并入探索组。
pub(super) fn exploration_bucket(tool: &str) -> Option<ExplorationBucket> {
    let canonical = tool.rsplit(":host:").next().unwrap_or(tool);
    match canonical {
        "read_file" | "view_image" | "session_event_read" | "read_task" => {
            Some(ExplorationBucket::Read)
        }
        "search"
        | "memory_search"
        | "session_search"
        | "session_event_search"
        | "tool_output_search" => Some(ExplorationBucket::Search),
        "list_files" | "job_list" | "schedule_list" | "ui_apps" | "query_capabilities" => {
            Some(ExplorationBucket::List)
        }
        "web_search" | "web_search_prime" | "web_fetch" => Some(ExplorationBucket::Web),
        "lsp"
        | "skill"
        | "ui_tree"
        | "ui_wait"
        | "session_info"
        | "terminal_snapshot"
        | "verify_observation"
        | "job_output"
        | "check_task_acceptance"
        | "describe_capability" => Some(ExplorationBucket::Inspect),
        _ => None,
    }
}

/// 只有未随轮次隐藏且已正常落定的只读探索工具卡才允许归入探索组；
/// `Pending` / `is_error` / `Denied` 强制破壳外露，永不折叠隐藏。
fn is_groupable_exploration(item: &ConversationItem, cache: &ItemCache) -> bool {
    if cache.round_hidden {
        return false;
    }
    matches!(
        item,
        ConversationItem::ToolCard {
            tool,
            state: CardState::Settled { is_error: false, .. },
            ..
        } if exploration_bucket(tool).is_some()
    )
}

/// 从 `items` 构造展示槽位序列；仅在全局 `Collapsed` 态下将连续 ≥ 2 张可分组探索卡成组。
pub(super) fn build_display_slots(
    items: &[(ConversationItem, ItemCache)],
    visibility: ToolCardVisibility,
    expanded_groups: &BTreeSet<u64>,
) -> Vec<DisplaySlot> {
    let mut slots = Vec::with_capacity(items.len());
    let mut idx = 0usize;
    while idx < items.len() {
        if visibility == ToolCardVisibility::Collapsed
            && is_groupable_exploration(&items[idx].0, &items[idx].1)
        {
            let start = idx;
            while idx < items.len() && is_groupable_exploration(&items[idx].0, &items[idx].1) {
                idx += 1;
            }
            if idx - start >= 2 {
                let anchor_id = items[start].1.identity;
                if expanded_groups.contains(&anchor_id) {
                    slots.push(DisplaySlot::ExpandedGroupHeader {
                        indices: start..idx,
                        anchor_id,
                    });
                    for item_index in start..idx {
                        push_transcript_item(&mut slots, items, item_index);
                    }
                } else {
                    slots.push(DisplaySlot::CollapsedGroup {
                        indices: start..idx,
                        anchor_id,
                    });
                }
                continue;
            }
            push_transcript_item(&mut slots, items, start);
            continue;
        }
        push_transcript_item(&mut slots, items, idx);
        idx += 1;
    }
    slots
}

/// 计算单张卡片的有效可见性（叠加单卡独立展开覆盖）。
pub(super) fn effective_item_visibility(
    cache: &ItemCache,
    visibility: ToolCardVisibility,
    expanded_cards: &BTreeSet<u64>,
) -> ToolCardVisibility {
    if visibility == ToolCardVisibility::Collapsed && expanded_cards.contains(&cache.identity) {
        ToolCardVisibility::Expanded
    } else {
        visibility
    }
}

/// 单槽展示行数（不含末尾空分隔行）。
pub(super) fn slot_row_count(
    slot: &DisplaySlot,
    items: &[(ConversationItem, ItemCache)],
    visibility: ToolCardVisibility,
    expanded_cards: &BTreeSet<u64>,
) -> usize {
    match slot {
        DisplaySlot::CollapsedGroup { .. }
        | DisplaySlot::ExpandedGroupHeader { .. }
        | DisplaySlot::RoundFold { .. } => 1,
        DisplaySlot::Item { index } => {
            let (item, cache) = &items[*index];
            let effective = effective_item_visibility(cache, visibility, expanded_cards);
            item_row_count(item, cache, effective)
        }
    }
}

/// 单槽渲染行。
pub(super) fn slot_rows<'a>(
    slot: &DisplaySlot,
    items: &'a [(ConversationItem, ItemCache)],
    visibility: ToolCardVisibility,
    expanded_cards: &BTreeSet<u64>,
    locale: LocaleContext,
) -> Rows<'a> {
    match slot {
        DisplaySlot::CollapsedGroup { indices, .. } => Rows::Owned(vec![render_group_line(
            items,
            indices.clone(),
            false,
            locale,
        )]),
        DisplaySlot::ExpandedGroupHeader { indices, .. } => Rows::Owned(vec![render_group_line(
            items,
            indices.clone(),
            true,
            locale,
        )]),
        DisplaySlot::RoundFold { start } => {
            Rows::Owned(vec![render_round_fold(items, *start, locale)])
        }
        DisplaySlot::Item { index } => {
            let (item, cache) = &items[*index];
            let effective = effective_item_visibility(cache, visibility, expanded_cards);
            item_rows(item, cache, effective, locale)
        }
    }
}

/// 按 `DisplaySlot` 计算每个原始 item 索引对应的内容起始行号前缀表（长度 = `items.len() + 1`）。
pub(super) fn item_prefix_rows(
    items: &[(ConversationItem, ItemCache)],
    visibility: ToolCardVisibility,
    expanded_groups: &BTreeSet<u64>,
    expanded_cards: &BTreeSet<u64>,
) -> Vec<usize> {
    let slots = build_display_slots(items, visibility, expanded_groups);
    let mut prefix = vec![0usize; items.len() + 1];
    let mut row = 0usize;
    for slot in &slots {
        let count = slot_row_count(slot, items, visibility, expanded_cards);
        let step = count + usize::from(count > 0);
        match slot {
            DisplaySlot::CollapsedGroup { indices, .. } => {
                for index in indices.clone() {
                    prefix[index] = row;
                }
            }
            DisplaySlot::ExpandedGroupHeader { indices, .. } => {
                prefix[indices.start] = row;
            }
            DisplaySlot::Item { index } => {
                prefix[*index] = row;
            }
            DisplaySlot::RoundFold { .. } => {}
        }
        row += step;
    }
    prefix[items.len()] = row;
    prefix
}

/// 构造探索组单行本地化摘要（`▸` 折叠 / `▾` 展开）。
fn render_group_line(
    items: &[(ConversationItem, ItemCache)],
    indices: Range<usize>,
    expanded: bool,
    locale: LocaleContext,
) -> Line<'static> {
    let mut counts = [0usize; 5];
    let total = indices.len();
    for idx in indices {
        if let ConversationItem::ToolCard { tool, .. } = &items[idx].0
            && let Some(bucket) = exploration_bucket(tool)
        {
            counts[bucket as usize] += 1;
        }
    }
    let keys = [
        "tui.exploration_bucket_read",
        "tui.exploration_bucket_search",
        "tui.exploration_bucket_list",
        "tui.exploration_bucket_web",
        "tui.exploration_bucket_inspect",
    ];
    let sep = locale.text("tui.exploration_sep");
    let detail = counts
        .iter()
        .zip(keys)
        .filter(|(n, _)| **n > 0)
        .map(|(n, key)| locale.render(&UiMessage::new(key).arg("count", n.to_string())))
        .collect::<Vec<_>>()
        .join(sep);
    let summary = locale.render(
        &UiMessage::new("tui.exploration_group_summary")
            .arg("count", total.to_string())
            .arg("detail", detail),
    );
    let glyph = if expanded { "▾ " } else { "▸ " };
    Line::from(vec![
        Span::styled(glyph, theme::style(theme::Role::Dim)),
        Span::styled(summary, theme::style(theme::Role::Dim)),
    ])
}

fn push_transcript_item(
    slots: &mut Vec<DisplaySlot>,
    items: &[(ConversationItem, ItemCache)],
    index: usize,
) {
    slots.push(DisplaySlot::Item { index });
    if shows_round_fold(items, index) {
        slots.push(DisplaySlot::RoundFold { start: index });
    }
}

fn shows_round_fold(items: &[(ConversationItem, ItemCache)], index: usize) -> bool {
    let Some((ConversationItem::User { .. }, cache)) = items.get(index) else {
        return false;
    };
    let Some(header) = cache.round_header.as_ref() else {
        return false;
    };
    let (_, end) = header.fold_control();
    !fold_counts(
        items,
        index,
        end,
        header.is_running(),
        header.folds_failed_tools(),
    )
    .is_empty()
}

const FOLD_KEYS: [&str; 10] = [
    "round.fold_thought",
    "round.fold_command",
    "round.fold_shell",
    "round.fold_read",
    "round.fold_search",
    "round.fold_list",
    "round.fold_edit",
    "round.fold_web",
    "round.fold_tool",
    "round.fold_failed",
];

struct FoldCounts([usize; 10]);

impl FoldCounts {
    fn is_empty(&self) -> bool {
        self.0.iter().all(|count| *count == 0)
    }

    fn label(&self, locale: LocaleContext) -> String {
        let sep = locale.text("tui.exploration_sep");
        self.0
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .map(|(index, count)| {
                locale.render(
                    &UiMessage::new(FOLD_KEYS[index])
                        .arg("count", u64::try_from(*count).unwrap_or(u64::MAX)),
                )
            })
            .collect::<Vec<_>>()
            .join(sep)
    }
}

/// Counts exactly the members the round hide pass conceals. Thoughts are
/// hidden assistant turns, plus reasoning kept off still-visible prose replies.
fn fold_counts(
    items: &[(ConversationItem, ItemCache)],
    start: usize,
    end: usize,
    running: bool,
    fold_failed_tools: bool,
) -> FoldCounts {
    let end = end.min(items.len());
    let mut counts = [0usize; 10];
    if start >= end {
        return FoldCounts(counts);
    }
    let final_answer = (!running).then(|| {
        (start + 1..end).rev().find(|&index| {
            matches!(&items[index].0, ConversationItem::Assistant { text, tool_calls, .. } if !text.trim().is_empty() && tool_calls.is_empty())
        })
    }).flatten();
    for (index, item) in items.iter().enumerate().take(end).skip(start + 1) {
        match &item.0 {
            ConversationItem::Assistant { reasoning, .. } => {
                let has_reasoning = reasoning.as_deref().is_some_and(|v| !v.trim().is_empty());
                if running {
                    if has_reasoning {
                        counts[0] += 1;
                    }
                } else if Some(index) == final_answer {
                    if has_reasoning {
                        counts[0] += 1;
                    }
                } else {
                    counts[0] += 1;
                }
            }
            ConversationItem::ToolCard { tool, state, .. } => {
                let Some(bucket) = fold_bucket(tool) else {
                    continue;
                };
                match state {
                    CardState::Pending if running => counts[bucket] += 1,
                    CardState::Settled { is_error, .. }
                        if running || !is_error || fold_failed_tools =>
                    {
                        if *is_error {
                            counts[9] += 1;
                        } else {
                            counts[bucket] += 1;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    FoldCounts(counts)
}

fn fold_bucket(tool: &str) -> Option<usize> {
    let name = tool.rsplit(":host:").next().unwrap_or(tool);
    match name {
        "ask_user" | "exit_plan_mode" => None,
        "run_command" | "exec_command" | "write_stdin" => Some(1),
        "bash" | "shell" => Some(2),
        "read_file" | "view_image" | "session_event_read" | "read_task" => Some(3),
        "search"
        | "memory_search"
        | "session_search"
        | "session_event_search"
        | "tool_output_search" => Some(4),
        "list_files" | "list_dir" | "job_list" | "schedule_list" | "ui_apps"
        | "query_capabilities" => Some(5),
        "edit_file" | "write_file" | "apply_patch" => Some(6),
        "web_search" | "web_search_prime" | "web_fetch" => Some(7),
        _ => Some(8),
    }
}

fn render_round_fold(
    items: &[(ConversationItem, ItemCache)],
    start: usize,
    locale: LocaleContext,
) -> Line<'static> {
    let header = items[start].1.round_header.as_ref();
    let (expanded, end) = header.map_or((false, start), |header| header.fold_control());
    let running = header.is_some_and(|header| header.is_running());
    let fold_failed = header.is_some_and(|header| header.folds_failed_tools());
    let mark = if expanded { "- " } else { "+ " };
    Line::from(Span::styled(
        format!(
            "{mark}{}",
            fold_counts(items, start, end, running, fold_failed).label(locale)
        ),
        theme::style(theme::Role::Dim),
    ))
}
