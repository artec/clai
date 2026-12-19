//! Active requests preserve every genuine user and retain the newest complete exchange.
use super::*;
use std::collections::HashSet;
use std::ops::Range;

pub(super) fn choose_range(
    request: &CompactionRequest<'_>,
    threshold: Option<usize>,
    instructions: &str,
    definitions: &[crate::tool::ToolDefinition],
) -> Option<Range<usize>> {
    let _ = (instructions, definitions);
    match request.active_checkpoints {
        Some(checkpoints) => choose_active_range(request, checkpoints, threshold),
        None => choose_idle_range(request, threshold),
    }
}

/// 定位当前运行轮次的起点：首个非检查点且 `seq >= floor` 的节点位置。
pub(crate) fn active_floor_index(nodes: &[CompactionNode], floor: Option<u64>) -> Option<usize> {
    let floor = floor?;
    nodes
        .iter()
        .position(|node| !node.checkpoint && node.seq >= floor)
}

fn protected_head_start(nodes: &[CompactionNode], protected_head: Option<u64>) -> usize {
    protected_head.map_or(0, |head| {
        nodes
            .iter()
            .position(|node| node.seq == head)
            .map_or(0, |index| index + 1)
    })
}

fn trim_to_balanced_end(nodes: &[CompactionNode], start: usize, mut end: usize) -> usize {
    while end > start
        && (!plan::compactable_range(nodes, start..end)
            || nodes
                .get(end)
                .is_some_and(|next| next.seq == nodes[end - 1].seq))
    {
        end -= 1;
    }
    end
}

/// 若起点被保护边界或截断切入同 seq 组或孤儿 ToolResult，则向右对齐到首个可压缩起点。
fn align_compactable_start(nodes: &[CompactionNode], mut start: usize, end: usize) -> usize {
    while start < end
        && ((start > 0 && nodes[start - 1].seq == nodes[start].seq)
            || matches!(nodes[start].item, ModelItem::ToolResult(_)))
    {
        start += 1;
    }
    start
}

/// 活动路径优先整吞已完成历史轮次前缀（`..floor_pos`），一次压透旧对话而不触碰当前轮现场。
fn prior_history_range(
    request: &CompactionRequest<'_>,
    floor_pos: usize,
    threshold: Option<usize>,
) -> Option<Range<usize>> {
    if floor_pos == 0 {
        return None;
    }
    let nodes = request.nodes;
    let start = protected_head_start(nodes, request.protected_head);
    if start >= floor_pos {
        return None;
    }
    let mut end = floor_pos;
    if !request.intent.is_forced() {
        let retain = crate::model::ContextBudget::resolve(request.config)
            .ok()
            .flatten()?
            .retain;
        end = end.min(
            historical_range_for_config(
                nodes,
                retain,
                request.protected_head,
                Some((request.config, !request.tool_definitions.is_empty())),
            )?
            .end,
        );
    }
    end = trim_to_balanced_end(nodes, start, end);
    if start >= end {
        return None;
    }
    let has_tools = !request.tool_definitions.is_empty();
    let range = cap_summary_region_for_config(
        nodes,
        start..end,
        threshold,
        Some((request.config, has_tools)),
    );
    let selected = protected_segment(nodes, range, &request.protected_boundaries, false)?;
    // 跳过单个已是检查点的历史前缀，避免空转并把压缩机会交给当前轮工具交互段。
    if selected.len() == 1 && nodes[selected.start].checkpoint {
        return None;
    }
    // 过短的旧对话前缀即使套上最短合法 8 节骨架与证据框架也无法缩短原文；
    // 直接放弃并把压缩机会让给当前轮可缩短的旧工具交互，避免浪费一次摘要调用。
    let source = &nodes[selected.clone()];
    let source_items: Vec<_> = source.iter().map(|node| node.item.clone()).collect();
    let source_tokens = crate::model::estimate_items_tokens_for_config(
        request.config,
        &source_items,
        !request.tool_definitions.is_empty(),
        None,
    );
    if super::evidence::frame(
        super::structure::MIN_VALID_SUMMARY_FLOOR,
        source,
        None,
        &|_| None,
    )
    .is_ok_and(|framed| estimate_item(&ModelItem::user_text(framed)) as u64 >= source_tokens)
    {
        return None;
    }
    Some(selected)
}

fn choose_active_range(
    request: &CompactionRequest<'_>,
    checkpoints: &[u64],
    threshold: Option<usize>,
) -> Option<Range<usize>> {
    if let Some(floor_pos) = active_floor_index(request.nodes, request.active_protected_floor)
        && let Some(prior) = prior_history_range(request, floor_pos, threshold)
    {
        return Some(prior);
    }
    let mut range = active_range(request.nodes, checkpoints)?;
    range.start = range
        .start
        .max(protected_head_start(request.nodes, request.protected_head));
    let has_tools = !request.tool_definitions.is_empty();
    if !request.intent.is_forced() {
        let retain = crate::model::ContextBudget::resolve(request.config)
            .ok()
            .flatten()?
            .retain;
        range.end = range.end.min(
            historical_range_for_config(
                request.nodes,
                retain,
                request.protected_head,
                Some((request.config, has_tools)),
            )?
            .end,
        );
        range.end = trim_to_balanced_end(request.nodes, range.start, range.end);
    }
    if range.start >= range.end {
        return None;
    }
    let range = cap_summary_region_for_config(
        request.nodes,
        range,
        threshold,
        Some((request.config, has_tools)),
    );
    protected_segment(request.nodes, range, &request.protected_boundaries, true)
}

fn choose_idle_range(
    request: &CompactionRequest<'_>,
    threshold: Option<usize>,
) -> Option<Range<usize>> {
    let retain = if request.intent.is_forced() {
        0
    } else {
        crate::model::ContextBudget::resolve(request.config)
            .ok()
            .flatten()?
            .retain
    };
    let has_tools = !request.tool_definitions.is_empty();
    let range = historical_range_for_config(
        request.nodes,
        retain,
        request.protected_head,
        Some((request.config, has_tools)),
    )?;
    // Automatic maintenance retains its bounded cut. Manual compaction sends the
    // full protected span to the capacity-checked, chunked summary executor, so
    // the boundary of one model request does not leave an old prefix in context.
    let range = if request.intent == CompactionIntent::Manual {
        range
    } else {
        cap_summary_region_for_config(
            request.nodes,
            range,
            threshold,
            Some((request.config, has_tools)),
        )
    };
    protected_segment(request.nodes, range, &request.protected_boundaries, false)
}

fn protected_segment(
    nodes: &[CompactionNode],
    range: Range<usize>,
    boundaries: &[usize],
    active: bool,
) -> Option<Range<usize>> {
    let mut edges = vec![range.start];
    edges.extend(
        boundaries
            .iter()
            .copied()
            .filter(|index| *index > range.start && *index < range.end),
    );
    edges.push(range.end);
    edges.sort_unstable();
    edges.dedup();
    edges
        .windows(2)
        .filter_map(|edge| {
            let start = align_compactable_start(nodes, edge[0], edge[1]);
            let end = trim_to_balanced_end(nodes, start, edge[1]);
            let range = start..end;
            if active {
                return exchange_ends_in(nodes, range).last().map(|end| start..*end);
            }
            (!range.is_empty()).then_some(range)
        })
        .max_by_key(|range| {
            nodes[range.clone()]
                .iter()
                .map(|node| estimate_item(&node.item))
                .sum::<usize>()
        })
}

/// 找出区间内所有既不拆同 seq 组、也不拆活跃 ToolCall/ToolResult 配对的合法切分点。
fn atomic_segment_edges(nodes: &[CompactionNode], range: Range<usize>) -> Vec<usize> {
    let dangling = plan::dangling_call_indices(nodes);
    let mut pending = HashSet::<&str>::new();
    let mut edges = vec![range.start];
    for index in range.start..range.end {
        match &nodes[index].item {
            ModelItem::ToolCall(call) if !dangling.contains(&index) => {
                pending.insert(call.id.as_str());
            }
            ModelItem::ToolResult(result) => {
                pending.remove(result.call_id.as_str());
            }
            ModelItem::User { .. } => pending.clear(),
            _ => {}
        }
        let next = index + 1;
        if next < range.end && pending.is_empty() && nodes[index].seq != nodes[next].seq {
            edges.push(next);
        }
    }
    edges.push(range.end);
    edges
}

/// 逆向累加单个节点在给定配置下的有效 token（O(1) 步进、零克隆，与 `assistant_has_tool_calls` 严格等价）。
fn step_reverse_node_tokens(
    item: &ModelItem,
    pricing: Option<(&ModelConfig, bool)>,
    step_has_tool_call: &mut bool,
) -> u64 {
    let assistant_has_tools = *step_has_tool_call;
    match item {
        ModelItem::ToolCall(_) => *step_has_tool_call = true,
        ModelItem::User { .. } | ModelItem::Assistant { .. } => *step_has_tool_call = false,
        ModelItem::ToolResult(_) | ModelItem::ProviderState(_) => {}
    }
    match pricing {
        Some((config, replay_plain)) => crate::model::estimate_single_item_tokens_for_config(
            config,
            item,
            replay_plain,
            assistant_has_tools,
        ),
        None => estimate_item(item) as u64,
    }
}

/// 按目标模型配置零克隆估算节点切片的有效 token（含按端点规则会回传的 `reasoning_content`）。
fn node_slice_tokens(
    nodes: &[CompactionNode],
    range: Range<usize>,
    pricing: Option<(&ModelConfig, bool)>,
) -> u64 {
    let resolved = pricing.map(|(config, has_tools)| {
        (
            config,
            crate::model::config_replays_plain_reasoning(config, has_tools, None),
        )
    });
    let mut step_has_tool_call = false;
    let mut total = 0u64;
    for node in nodes[range].iter().rev() {
        total = total.saturating_add(step_reverse_node_tokens(
            &node.item,
            resolved,
            &mut step_has_tool_call,
        ));
    }
    total
}

/// 摘要范围分块：按不拆 seq 组与工具交换对的原子段，从最新一侧往回累计 token，
/// 使摘要请求的 prompt 能在模型窗口内发出且起点始终合法；至少保留最新一个原子段。
#[cfg(test)]
fn cap_summary_region(
    nodes: &[CompactionNode],
    range: Range<usize>,
    threshold: Option<usize>,
) -> Range<usize> {
    cap_summary_region_for_config(nodes, range, threshold, None)
}

fn cap_summary_region_for_config(
    nodes: &[CompactionNode],
    range: Range<usize>,
    threshold: Option<usize>,
    pricing: Option<(&ModelConfig, bool)>,
) -> Range<usize> {
    let Some(threshold) = threshold else {
        return range;
    };
    let threshold = threshold as u64;
    if range.start >= range.end {
        return range;
    }
    let edges = atomic_segment_edges(nodes, range.clone());
    let mut tokens = 0u64;
    let mut start = range.end;
    for window in edges.windows(2).rev() {
        let seg_tokens = node_slice_tokens(nodes, window[0]..window[1], pricing);
        if tokens.saturating_add(seg_tokens) > threshold && start < range.end {
            break;
        }
        tokens = tokens.saturating_add(seg_tokens);
        start = window[0];
    }
    start..range.end
}

/// DSH's backwards token tail and balanced seq-group boundary. Even zero retains the last group.
pub(super) fn historical_range(
    nodes: &[CompactionNode],
    retain: u64,
    protected_head: Option<u64>,
) -> Option<Range<usize>> {
    historical_range_for_config(nodes, retain, protected_head, None)
}

fn historical_range_for_config(
    nodes: &[CompactionNode],
    retain: u64,
    protected_head: Option<u64>,
    pricing: Option<(&ModelConfig, bool)>,
) -> Option<Range<usize>> {
    let start = protected_head.map_or(0, |head| {
        nodes
            .iter()
            .position(|node| node.seq == head)
            .map_or(0, |index| index + 1)
    });
    let resolved = pricing.map(|(config, has_tools)| {
        (
            config,
            crate::model::config_replays_plain_reasoning(config, has_tools, None),
        )
    });
    let mut accumulated = 0u64;
    let mut step_has_tool_call = false;
    let mut keep = nodes.len();
    for index in (start..nodes.len()).rev() {
        // O(N) 零克隆逆向累加（含按端点规则回传的 reasoning_content），防止思考链突破 retain 预算。
        accumulated = accumulated.saturating_add(step_reverse_node_tokens(
            &nodes[index].item,
            resolved,
            &mut step_has_tool_call,
        ));
        keep = index;
        if accumulated >= retain {
            break;
        }
    }
    while keep > start {
        if nodes
            .get(keep)
            .is_some_and(|node| nodes[keep - 1].seq == node.seq)
        {
            keep -= 1;
            continue;
        }
        if plan::compactable_range(nodes, start..keep) {
            return Some(start..keep);
        }
        keep -= 1;
    }
    None
}

pub(super) fn active_range(nodes: &[CompactionNode], checkpoints: &[u64]) -> Option<Range<usize>> {
    let ends = exchange_ends(nodes);
    let newest = *ends.last()?;
    let mut start = 0;
    let mut best = None;
    let mut best_tokens = 0;
    for end in ends.into_iter().filter(|end| *end < newest) {
        // A protected user splits the candidate; never summarize user intent in a run.
        if let Some(index) = (start..end).rev().find(|index| {
            matches!(nodes[*index].item, ModelItem::User { .. })
                && !checkpoints.contains(&nodes[*index].seq)
        }) {
            start = index + 1;
        }
        if start >= end {
            continue;
        }
        let tokens: usize = nodes[start..end]
            .iter()
            .map(|node| estimate_item(&node.item))
            .sum();
        if tokens > best_tokens {
            best_tokens = tokens;
            best = Some(start..end);
        }
    }
    best
}

/// A durable assistant node can project several calls. Only cut after all results,
/// and only at the end of its seq group; parallel calls remain together.
fn exchange_ends(nodes: &[CompactionNode]) -> Vec<usize> {
    exchange_ends_in(nodes, 0..nodes.len())
}

fn exchange_ends_in(all: &[CompactionNode], range: Range<usize>) -> Vec<usize> {
    let dangling = plan::dangling_call_indices(all);
    let mut pending = std::collections::HashMap::<&str, usize>::new();
    let mut ends = Vec::new();
    let mut valid = true;
    for index in range.start..range.end {
        let node = &all[index];
        match &node.item {
            ModelItem::User { .. } => {
                // 仅在跨入新一轮用户输入时清理已确认悬空的旧调用，保留同轮并行批次的完整性检查。
                pending.retain(|_, idx| !dangling.contains(idx));
                valid = pending.is_empty();
                pending.clear();
            }
            ModelItem::ToolCall(call) => {
                if let Some(previous) = pending.insert(call.id.as_str(), index) {
                    valid &= dangling.contains(&previous);
                }
            }
            ModelItem::ToolResult(result) => {
                valid &= pending.remove(result.call_id.as_str()).is_some();
                if valid
                    && pending.is_empty()
                    && all.get(index + 1).is_none_or(|next| next.seq != node.seq)
                {
                    ends.push(index + 1);
                }
            }
            _ => {}
        }
    }
    ends
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phase8_selection_never_crosses_omitted_system_boundaries() {
        let nodes = (0..5)
            .map(|seq| CompactionNode {
                checkpoint: false,
                seq,
                item: ModelItem::user_text("historical evidence ".repeat(100)),
            })
            .collect::<Vec<_>>();
        let mut request = CompactionRequest {
            config: &ModelConfig::default(),
            credentials: &crate::ProviderCredentials::default(),
            nodes: &nodes,
            measured_input: None,
            protected_boundaries: vec![1, 3],
            active_checkpoints: None,
            active_protected_floor: None,
            protected_head: Some(99),
            spend_ledger: None,
            instructions: String::new(),
            tool_definitions: vec![],
            intent: CompactionIntent::Manual,
            cancel: CancelToken::default(),
        };
        let selected = choose_range(&request, Some(1), "", &[]).unwrap();
        assert!(selected.end < nodes.len());
        assert!(
            !request
                .protected_boundaries
                .iter()
                .any(|boundary| selected.start < *boundary && *boundary < selected.end)
        );
        assert_eq!(
            selected.len(),
            2,
            "manual compaction takes the whole eligible span between boundaries"
        );
        request.intent = CompactionIntent::Forced;
        let bounded = choose_range(&request, Some(1), "", &[]).unwrap();
        assert_eq!(
            bounded.len(),
            1,
            "automatic recovery retains the bounded cut"
        );
    }

    /// 第六层（2026-11-21 Kimi Plus 档 live）：摘要请求自身的 prompt 必须
    /// 能在档位窗口内发出，否则摘要 403 降级、什么都没压掉。cap 从最新
    /// 一侧往回保留尽可能多的条目；None 不封顶；单条超限仍包含（降级
    /// 行为与既有一致）。预修复（无分块，全量范围一次性摘要）上本测试红。
    #[test]
    fn summary_region_caps_from_the_oldest_side() {
        let nodes: Vec<CompactionNode> = (0..20)
            .map(|seq| CompactionNode {
                checkpoint: false,
                seq,
                item: ModelItem::assistant_text(format!("turn-{seq} {}", "x".repeat(100))),
            })
            .collect();
        // None 不封顶：完整范围。
        assert_eq!(cap_summary_region(&nodes, 0..20, None), 0..20);
        // 小 threshold：从最旧一侧淘汰，保留最新条目在预算内。
        let capped = cap_summary_region(&nodes, 0..20, Some(1));
        assert!(
            capped.start > 0,
            "oldest items are dropped to fit the threshold"
        );
        assert_eq!(capped.end, 20, "newest boundary is kept");
        assert!(!capped.is_empty(), "at least the newest item remains");
        // 大 threshold：完整范围不动。
        let full = cap_summary_region(&nodes, 0..20, Some(1_000_000));
        assert_eq!(full, 0..20);
        // 单条范围：即使超限也不为空（保证进展）。
        assert_eq!(cap_summary_region(&nodes, 0..1, Some(1)), 0..1);
    }
}
