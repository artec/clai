//! Frozen, side-effect-free span used by every compaction path.
use super::*;
use std::collections::HashSet;
use std::ops::Range;

pub(crate) struct CompactionPlan<'a> {
    range: Range<usize>,
    tokens: u64,
    nodes: &'a [CompactionNode],
}
impl<'a> CompactionPlan<'a> {
    #[cfg(test)]
    pub fn new(nodes: &'a [CompactionNode], range: Range<usize>) -> Result<Self, String> {
        Self::build(nodes, range, None, false)
    }

    /// 结合目标模型配置估算源区间体积（含按端点规则会回传的 `reasoning_content`）。
    pub fn new_for_config(
        nodes: &'a [CompactionNode],
        range: Range<usize>,
        config: &ModelConfig,
        has_tools: bool,
    ) -> Result<Self, String> {
        Self::build(nodes, range, Some(config), has_tools)
    }

    fn build(
        nodes: &'a [CompactionNode],
        range: Range<usize>,
        config: Option<&ModelConfig>,
        has_tools: bool,
    ) -> Result<Self, String> {
        let selected = nodes
            .get(range.clone())
            .filter(|nodes| !nodes.is_empty())
            .ok_or("invalid compaction range")?;
        if range.start > 0 && nodes[range.start - 1].seq == selected[0].seq
            || nodes
                .get(range.end)
                .is_some_and(|node| node.seq == selected.last().unwrap().seq)
            || !compactable(selected, nodes)
        {
            return Err("compaction range splits a node or tool exchange".into());
        }
        let tokens = match config {
            Some(config) => {
                let items: Vec<_> = selected.iter().map(|node| node.item.clone()).collect();
                crate::model::estimate_items_tokens_for_config(config, &items, has_tools, None)
            }
            None => selected
                .iter()
                .map(|node| estimate_item(&node.item) as u64)
                .sum(),
        };
        Ok(Self {
            range,
            tokens,
            nodes,
        })
    }
    pub fn items(&self) -> Vec<ModelItem> {
        pair_dangling_calls(&self.nodes[self.range.clone()], self.nodes)
    }
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }
    pub fn selected_tokens(&self) -> u64 {
        self.tokens
    }
    pub fn validate_summary(&self, summary: &str) -> Result<(), String> {
        self.candidate(summary).map(|_| ())
    }
    pub fn candidate(
        &self,
        summary: &str,
    ) -> Result<super::candidate::CompactionCandidate<'a>, String> {
        self.candidate_with_sources(summary, None, &|_| None)
    }

    pub(crate) fn candidate_with_sources(
        &self,
        summary: &str,
        session_id: Option<&str>,
        recover: &dyn Fn(u64) -> Option<(u64, crate::tool::ToolResult)>,
    ) -> Result<super::candidate::CompactionCandidate<'a>, String> {
        super::candidate::CompactionCandidate::new(
            self.nodes,
            self.range.clone(),
            self.tokens,
            summary,
            session_id,
            recover,
        )
    }
}

#[cfg(test)]
pub(super) fn balanced(nodes: &[CompactionNode]) -> bool {
    compactable(nodes, nodes) && dangling_call_ids(nodes).is_empty()
}

/// Calls whose result is absent from the whole history. A finished turn can
/// leave such a hole; compaction may swallow it, but must not split a call
/// from a result that still exists later.
pub(super) fn dangling_call_ids(nodes: &[CompactionNode]) -> HashSet<&str> {
    let mut calls = HashSet::new();
    let mut results = HashSet::new();
    for node in nodes {
        match &node.item {
            ModelItem::ToolCall(call) => {
                calls.insert(call.id.as_str());
            }
            ModelItem::ToolResult(result) => {
                results.insert(result.call_id.as_str());
            }
            _ => {}
        }
    }
    calls.difference(&results).copied().collect()
}

pub(super) fn compactable(span: &[CompactionNode], all: &[CompactionNode]) -> bool {
    let dangling = dangling_call_ids(all);
    let mut pending = HashSet::new();
    for node in span {
        match &node.item {
            ModelItem::ToolCall(call) => {
                if !pending.insert(call.id.as_str()) {
                    return false;
                }
            }
            ModelItem::ToolResult(result) => {
                if !pending.remove(result.call_id.as_str()) {
                    return false;
                }
            }
            ModelItem::User { .. } => {
                pending.retain(|id| !dangling.contains(id));
                if !pending.is_empty() {
                    return false;
                }
            }
            _ => {}
        }
    }
    pending.iter().all(|id| dangling.contains(id))
}

fn pair_dangling_calls(selected: &[CompactionNode], all: &[CompactionNode]) -> Vec<ModelItem> {
    let dangling = dangling_call_ids(all);
    let mut items = Vec::new();
    for node in selected {
        items.push(node.item.clone());
        if let ModelItem::ToolCall(call) = &node.item
            && dangling.contains(call.id.as_str())
        {
            items.push(ModelItem::ToolResult(crate::tool::ToolResult {
                blocks: Vec::new(),
                image_parts: Vec::new(),
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                output: serde_json::json!(crate::session::recovery::OUTCOME_UNKNOWN_TEXT),
                is_error: true,
            }));
        }
    }
    items
}
