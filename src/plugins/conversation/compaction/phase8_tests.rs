use super::*;

#[test]
fn phase9_summary_rejects_completed_but_unstructured_model_output() {
    struct Unused;
    impl Model for Unused {
        fn provider(&self) -> &str {
            "test"
        }
        fn model_id(&self) -> &str {
            "test"
        }
        fn stream(
            &mut self,
            _: ModelRequest<'_>,
            _: &mut dyn crate::model::ModelEventSink,
        ) -> Result<crate::ModelResponse, crate::ModelError> {
            unreachable!()
        }
    }
    let cancel = CancelToken::new();
    let mut model = Unused;
    let policy = summary::Policy::new(&ModelConfig::default()).unwrap();
    let run = summary::SummaryRun::new(&mut model, &cancel, policy);
    let response = crate::test_support::response(
        r#"{"answer":"a complete JSON reply is not a checkpoint"}"#,
        FinishReason::Completed,
    );
    assert!(
        run.accept(response, 0, &mut String::new(), &mut 8192)
            .is_err(),
        "complete text must still satisfy the checkpoint structure"
    );
}

#[test]
fn phase8_pressure_prices_input_without_reserving_output_twice() {
    let config = ModelConfig {
        output_limit: Some(8192),
        ..Default::default()
    };
    let items = [ModelItem::user_text("preserve this instruction")];
    let refs = items.iter().collect::<Vec<_>>();
    assert_eq!(
        view_budget_tokens(&refs, "system", &[], &config) as u64,
        crate::model::estimate_request_tokens(Some("system"), &items, &[])
    );
}

#[test]
fn phase8_summary_directive_requires_all_eight_checkpoint_sections() {
    for section in [
        "Primary Request and Intent",
        "Key Technical Concepts",
        "Files and Code",
        "Errors and Fixes",
        "Pending Jobs",
        "Current Work",
        "Next Step",
        "Critical Context",
    ] {
        assert!(
            SUMMARY_INSTRUCTIONS.contains(section),
            "missing checkpoint section {section}"
        );
    }
}

#[test]
fn phase8_replaced_system_head_sequence_is_not_a_chronological_cutoff() {
    let nodes = (0..4)
        .map(|seq| CompactionNode {
            checkpoint: false,
            seq,
            item: ModelItem::user_text(format!("evidence {seq}")),
        })
        .collect::<Vec<_>>();
    // System heads are omitted from model items; a replacement at surface position 0 has a newer seq.
    let range = selection::historical_range(&nodes, 0, Some(99))
        .expect("ordinary history before a replaced head remains compactable");
    assert_eq!(range, 0..3);
}

#[test]
fn phase8_checkpoint_shrink_includes_the_complete_frame() {
    let nodes = vec![CompactionNode {
        checkpoint: false,
        seq: 1,
        item: ModelItem::user_text("source ".repeat(10)),
    }];
    let plan = plan::CompactionPlan::new(&nodes, 0..1).unwrap();
    assert!(
        plan.validate_summary("short").is_err(),
        "the framing alone must not grow the selected span"
    );
    let nodes = vec![CompactionNode {
        checkpoint: false,
        seq: 1,
        item: ModelItem::user_text("source ".repeat(1000)),
    }];
    let plan = plan::CompactionPlan::new(&nodes, 0..1).unwrap();
    assert!(plan.validate_summary("short").is_ok());
    assert!(plan.validate_summary(&"long ".repeat(3000)).is_err());
}

fn dangling_history() -> Vec<CompactionNode> {
    vec![
        CompactionNode {
            checkpoint: false,
            seq: 0,
            item: ModelItem::user_text("first question"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: ModelItem::assistant_text("calling a tool"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: ModelItem::ToolCall(crate::tool::ToolCall {
                id: "call-hole".into(),
                name: "exec_command".into(),
                arguments: serde_json::json!({"cmd": "sleep 30"}),
            }),
        },
        CompactionNode {
            checkpoint: false,
            seq: 2,
            item: ModelItem::user_text("later question ".repeat(40)),
        },
        CompactionNode {
            checkpoint: false,
            seq: 3,
            item: ModelItem::assistant_text("later answer ".repeat(40)),
        },
        CompactionNode {
            checkpoint: false,
            seq: 4,
            item: ModelItem::user_text("newest question"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 5,
            item: ModelItem::assistant_text("newest answer"),
        },
    ]
}

/// A finished turn that closed without a tool result must not freeze every
/// later prefix. Pre-fix, `historical_range` stopped at the tiny head before
/// the dangling call, so idle compaction could not reclaim the session.
#[test]
fn historical_dangling_call_does_not_freeze_later_history() {
    let nodes = dangling_history();
    let range = selection::historical_range(&nodes, 0, None)
        .expect("later history remains compactable after a closed-turn hole");
    assert!(
        range.end > 3,
        "selection must cross the dangling call, got {range:?}"
    );
    assert!(
        nodes[range.clone()]
            .iter()
            .any(|node| matches!(&node.item, ModelItem::ToolCall(call) if call.id == "call-hole")),
        "the swallowed span includes the unpaired call"
    );
}

/// Compaction may swallow a call whose result is absent everywhere. The
/// summary input still has to present a paired exchange.
#[test]
fn compaction_plan_swallows_a_closed_turn_dangling_call() {
    let nodes = dangling_history();
    let plan = plan::CompactionPlan::new(&nodes, 0..5)
        .expect("a span containing a result-less call is a legal replacement");
    let items = plan.items();
    let call_at = items
        .iter()
        .position(|item| matches!(item, ModelItem::ToolCall(call) if call.id == "call-hole"))
        .expect("selected span keeps the call");
    assert!(
        items[call_at + 1..].iter().any(
            |item| matches!(item, ModelItem::ToolResult(result) if result.call_id == "call-hole")
        ),
        "summary input pairs the dangling call"
    );
}

/// A span that keeps the call and leaves its later result outside still
/// splits a live exchange and must stay rejected.
#[test]
fn compaction_plan_rejects_a_span_that_splits_a_later_result() {
    let mut nodes = dangling_history();
    nodes.insert(
        3,
        CompactionNode {
            checkpoint: false,
            seq: 2,
            item: ModelItem::ToolResult(crate::tool::ToolResult {
                blocks: Vec::new(),
                image_parts: Vec::new(),
                call_id: "call-hole".into(),
                tool_name: "exec_command".into(),
                output: serde_json::json!("done"),
                is_error: false,
            }),
        },
    );
    // After the insert, index 3 is the real result. A span that ends at the
    // call (0..3) leaves that result outside.
    let error = plan::CompactionPlan::new(&nodes, 0..3)
        .err()
        .expect("splitting a call from its later result stays illegal");
    assert!(
        error.contains("tool exchange"),
        "unexpected rejection: {error}"
    );
}
