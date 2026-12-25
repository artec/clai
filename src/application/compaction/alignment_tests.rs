use super::*;
use crate::model::{ContentPart, ProviderState};
use crate::tool::{ToolCall, ToolResult};
use serde_json::json;

fn call(id: &str) -> ModelItem {
    ModelItem::ToolCall(ToolCall {
        id: id.into(),
        name: "read_file".into(),
        arguments: json!({}),
    })
}
fn result(id: &str) -> ModelItem {
    ModelItem::ToolResult(ToolResult {
        call_id: id.into(),
        tool_name: "read_file".into(),
        output: json!({"rich":true}),
        is_error: false,
        blocks: vec![],
        image_parts: vec![],
    })
}
fn replay() -> Vec<CompactionNode> {
    vec![
        ModelItem::assistant_text("work"),
        call("a"),
        call("b"),
        result("a"),
        result("b"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, item)| CompactionNode {
        checkpoint: false,
        seq: if index < 3 { 1 } else { index as u64 },
        item,
    })
    .collect()
}
#[test]
fn active_compaction_aligns_parallel_replay_and_serial_live_without_consuming_rich_tail() {
    let tail = vec![
        ModelItem::ProviderState(ProviderState {
            provider: "test".into(),
            data: json!({"opaque":"retained"}),
        }),
        ModelItem::ToolResult(ToolResult {
            image_parts: vec![ContentPart::Image {
                path: "opaque-image".into(),
                media_type: "image/png".into(),
                meta: None,
            }],
            ..match result("recent") {
                ModelItem::ToolResult(r) => r,
                _ => unreachable!(),
            }
        }),
    ];
    let mut live = vec![
        ModelItem::user_text("task"),
        ModelItem::assistant_text("work"),
        call("a"),
        result("a"),
        call("b"),
        result("b"),
    ];
    live.extend(tail.clone());
    let nodes = replay();
    let range = live_range(&live, &nodes, 0..nodes.len(), &BTreeMap::new(), None).unwrap();
    assert_eq!(range, 1..6);
    assert_eq!(&live[range.end..], &tail);
}
#[test]
fn active_compaction_rejects_ambiguous_or_missing_call_identity() {
    let mut live = vec![
        ModelItem::user_text("task"),
        call("a"),
        result("a"),
        call("b"),
        result("b"),
    ];
    let nodes = replay();
    live.push(call("a"));
    assert!(
        live_range(&live, &nodes, 0..nodes.len(), &BTreeMap::new(), None)
            .unwrap_err()
            .contains("ambiguous")
    );
    live.retain(|item| !matches!(item,ModelItem::ToolCall(call) if call.id=="a"));
    assert!(
        live_range(&live, &nodes, 0..nodes.len(), &BTreeMap::new(), None)
            .unwrap_err()
            .contains("absent")
    );
}
#[test]
fn active_compaction_rejects_shadowing_user_steering_even_with_matching_calls() {
    let live = vec![
        ModelItem::user_text("task"),
        call("a"),
        result("a"),
        ModelItem::user_text("steering"),
        call("b"),
        result("b"),
    ];
    let nodes = replay();
    assert!(
        live_range(&live, &nodes, 0..nodes.len(), &BTreeMap::new(), None)
            .unwrap_err()
            .contains("user instruction")
    );
}
#[test]
fn active_compaction_requires_the_exact_owned_checkpoint_before_recompacting_it() {
    let checkpoints = BTreeMap::from([(20, "owned summary".into())]);
    let mut nodes = vec![CompactionNode {
        checkpoint: false,
        seq: 20,
        item: ModelItem::user_text("owned summary"),
    }];
    nodes.extend(replay());
    let mut live = vec![
        ModelItem::user_text("task"),
        ModelItem::user_text("owned summary"),
        call("a"),
        result("a"),
        call("b"),
        result("b"),
    ];
    assert_eq!(
        live_range(&live, &nodes, 0..nodes.len(), &checkpoints, None).unwrap(),
        1..6
    );
    live[1] = ModelItem::user_text("different genuine user");
    assert!(
        live_range(&live, &nodes, 0..nodes.len(), &checkpoints, None)
            .unwrap_err()
            .contains("checkpoint differs")
    );
}

/// INV-DC4 判别：历史前缀对齐要求 `items[..range.end]` 与 `nodes[..range.end]`
/// 逐项完全相等；任何漂移立即 fail-closed 拒绝替换。
#[test]
fn active_compaction_aligns_prior_history_prefix_strictly_and_fails_closed_on_drift() {
    let nodes = vec![
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: ModelItem::user_text("old turn 1"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 2,
            item: ModelItem::assistant_text("old answer 1"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 3,
            item: ModelItem::user_text("old turn 2"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 4,
            item: ModelItem::assistant_text("old answer 2"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 10,
            item: ModelItem::user_text("current live task"),
        },
    ];
    let mut live: Vec<ModelItem> = nodes.iter().map(|n| n.item.clone()).collect();
    assert_eq!(
        live_range(&live, &nodes, 0..4, &BTreeMap::new(), Some(10)).unwrap(),
        0..4
    );
    live[0] = ModelItem::user_text("drifted prefix item");
    assert!(
        live_range(&live, &nodes, 0..4, &BTreeMap::new(), Some(10))
            .unwrap_err()
            .contains("prior prefix differs")
    );
}

/// 判别 P2-7：跨步复用同一 `call_id` 导致单锚点不唯一时，
/// 只要存在唯一匹配 `identities` 且不跨非检查点用户的窗口，仍应成功对齐。
#[test]
fn active_compaction_aligns_unique_span_when_call_id_is_reused() {
    let live = vec![
        ModelItem::user_text("task"),
        call("dup"),
        result("dup"),
        call("mid"),
        result("mid"),
        call("dup"),
        result("dup"),
        call("tail"),
        result("tail"),
    ];
    let nodes = vec![
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: call("dup"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 2,
            item: result("dup"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 3,
            item: call("mid"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 4,
            item: result("mid"),
        },
    ];
    let aligned = live_range(&live, &nodes, 0..nodes.len(), &BTreeMap::new(), None)
        .expect("复用 call_id 时应唯一匹配 [dup, mid] 跨度");
    assert_eq!(aligned, 1..5);
}
