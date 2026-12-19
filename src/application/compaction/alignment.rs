//! Match durable call identities, retaining rich live results outside the committed span.
use super::*;
use crate::model::ModelItem;
use std::collections::BTreeMap;
use std::ops::Range;

pub(super) fn live_range(
    items: &[ModelItem],
    nodes: &[CompactionNode],
    range: Range<usize>,
    checkpoints: &BTreeMap<u64, String>,
    protected_floor: Option<u64>,
) -> Result<Range<usize>, String> {
    let floor_pos = protected_floor.and_then(|floor| {
        nodes
            .iter()
            .position(|node| !node.checkpoint && node.seq >= floor)
    });
    if floor_pos.is_some_and(|pos| range.end <= pos) {
        return live_prior_prefix_range(items, nodes, range);
    }
    let shadowed = nodes
        .get(range)
        .ok_or("compaction range exceeds durable nodes")?;
    live_active_range(items, shadowed, checkpoints)
}

/// 活动路径跨历史轮前缀对齐（INV-DC4）：被选区间严格位于 `floor_pos` 之前时，
/// 要求内存 `items[..range.end]` 与持久 `nodes[..range.end]` 逐项完全相等，否则 fail-closed。
fn live_prior_prefix_range(
    items: &[ModelItem],
    nodes: &[CompactionNode],
    range: Range<usize>,
) -> Result<Range<usize>, String> {
    if range.start >= range.end || range.end > items.len() || range.end > nodes.len() {
        return Err("compaction prior prefix exceeds live context".into());
    }
    let matches_prefix = items[..range.end]
        .iter()
        .zip(nodes[..range.end].iter())
        .all(|(live, durable)| *live == durable.item);
    if !matches_prefix {
        return Err("compaction prior prefix differs from live context".into());
    }
    Ok(range)
}

fn live_active_range(
    items: &[ModelItem],
    shadowed: &[CompactionNode],
    checkpoints: &BTreeMap<u64, String>,
) -> Result<Range<usize>, String> {
    let first = shadowed
        .iter()
        .find_map(|node| match &node.item {
            ModelItem::ToolCall(call) => Some(call.id.as_str()),
            _ => None,
        })
        .ok_or("compaction range contains no tool exchange")?;
    let last = shadowed
        .iter()
        .rev()
        .find_map(|node| match &node.item {
            ModelItem::ToolResult(result) => Some(result.call_id.as_str()),
            _ => None,
        })
        .ok_or("compaction range contains no completed tool result")?;
    let (mut start, end) = match (
        unique_index(items, true, first),
        unique_index(items, false, last),
    ) {
        (Ok(s), Ok(e)) => (s, e + 1),
        _ => unique_matching_span(items, shadowed, first, last, checkpoints)?,
    };
    while start > 0
        && !matches!(
            items[start - 1],
            ModelItem::User { .. } | ModelItem::ToolResult(_)
        )
    {
        start -= 1;
    }
    if let Some(summary) = shadowed.first().and_then(|node| checkpoints.get(&node.seq)) {
        if start == 0 || items[start - 1] != ModelItem::user_text(summary.clone()) {
            return Err("compaction checkpoint differs from the live context".into());
        }
        start -= 1;
    }
    if start >= end {
        return Err("compaction live range is reversed".into());
    }
    let durable = identities(shadowed.iter().map(|node| &node.item));
    if durable != identities(items[start..end].iter()) {
        return Err("compaction call/result identities differ from the live context".into());
    }
    for item in &items[start..end] {
        if matches!(item, ModelItem::User { .. })
            && !checkpoints
                .values()
                .any(|text| *item == ModelItem::user_text(text.clone()))
        {
            return Err("compaction would shadow a live user instruction".into());
        }
    }
    Ok(start..end)
}

fn unique_index(items: &[ModelItem], call: bool, id: &str) -> Result<usize, String> {
    let mut indices = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            ModelItem::ToolCall(value) if call && value.id == id => Some(index),
            ModelItem::ToolResult(value) if !call && value.call_id == id => Some(index),
            _ => None,
        });
    let index = indices
        .next()
        .ok_or("compaction anchor is absent from the live context")?;
    if indices.next().is_some() {
        return Err("compaction anchor is ambiguous in the live context".into());
    }
    Ok(index)
}

/// 当跨步复用同一 `call_id` 导致单锚点不唯一时，枚举所有候选 `(start, end)` 窗口，
/// 仅当存在唯一满足 `identities` 完全一致且不含非检查点 `User` 消息的跨度时采用，否则仍 fail-closed。
fn unique_matching_span(
    items: &[ModelItem],
    shadowed: &[CompactionNode],
    first: &str,
    last: &str,
    checkpoints: &BTreeMap<u64, String>,
) -> Result<(usize, usize), String> {
    let expected = identities(shadowed.iter().map(|node| &node.item));
    let starts: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            matches!(item, ModelItem::ToolCall(c) if c.id == first).then_some(i)
        })
        .collect();
    let ends: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            matches!(item, ModelItem::ToolResult(r) if r.call_id == last).then_some(i + 1)
        })
        .collect();
    if starts.is_empty() || ends.is_empty() {
        return Err("compaction anchor is absent from the live context".into());
    }
    // 尾部存在未配对的同 ID 调用/结果（脏尾巴）时仍须 fail-closed 报错。
    let first_results = items
        .iter()
        .filter(|item| matches!(item, ModelItem::ToolResult(r) if r.call_id == first))
        .count();
    let last_calls = items
        .iter()
        .filter(|item| matches!(item, ModelItem::ToolCall(c) if c.id == last))
        .count();
    if starts.len() != first_results || ends.len() != last_calls {
        return Err("compaction anchor is ambiguous in the live context".into());
    }
    let mut matched = Vec::new();
    for &start in &starts {
        for &end in &ends {
            if start >= end {
                continue;
            }
            if identities(items[start..end].iter()) != expected {
                continue;
            }
            let crosses_user = items[start..end].iter().any(|item| {
                matches!(item, ModelItem::User { .. })
                    && !checkpoints
                        .values()
                        .any(|text| *item == ModelItem::user_text(text.clone()))
            });
            if !crosses_user {
                matched.push((start, end));
            }
        }
    }
    if matched.len() == 1 {
        Ok(matched[0])
    } else if matched.is_empty() {
        Err("compaction anchor is absent from the live context".into())
    } else {
        Err("compaction anchor is ambiguous in the live context".into())
    }
}

fn identities<'a>(items: impl Iterator<Item = &'a ModelItem>) -> (Vec<&'a str>, Vec<&'a str>) {
    // Replay groups calls in the assistant node; the serial live loop interleaves
    // each call with its result. Compare each stream without requiring that interleaving.
    let mut calls = Vec::new();
    let mut results = Vec::new();
    for item in items {
        match item {
            ModelItem::ToolCall(call) => calls.push(call.id.as_str()),
            ModelItem::ToolResult(result) => results.push(result.call_id.as_str()),
            _ => {}
        }
    }
    (calls, results)
}

#[cfg(test)]
#[path = "alignment_tests.rs"]
mod tests;
