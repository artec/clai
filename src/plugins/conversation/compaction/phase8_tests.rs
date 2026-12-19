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

/// 判别 P0-2：`cap_summary_region` 截断超阈值历史时，必须按完整 `seq` 组与工具交换原子段边界对齐，
/// 绝不能把 `range.start` 停在孤儿 `ToolResult` 或拆开同 `seq` 组的 `ToolCall` 上导致压缩卡死。
#[test]
fn cap_summary_region_never_splits_seq_group_or_tool_exchange() {
    let nodes = vec![
        CompactionNode {
            checkpoint: false,
            seq: 0,
            item: ModelItem::user_text("initial prompt ".repeat(40)),
        },
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: ModelItem::assistant_text("inspecting file ".repeat(40)),
        },
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: ModelItem::ToolCall(crate::tool::ToolCall {
                id: "call-big".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "big.rs"}),
            }),
        },
        CompactionNode {
            checkpoint: false,
            seq: 2,
            item: ModelItem::ToolResult(crate::tool::ToolResult {
                blocks: Vec::new(),
                image_parts: Vec::new(),
                call_id: "call-big".into(),
                tool_name: "read_file".into(),
                output: serde_json::json!("payload ".repeat(600)),
                is_error: false,
            }),
        },
        CompactionNode {
            checkpoint: false,
            seq: 3,
            item: ModelItem::user_text("follow-up ".repeat(20)),
        },
        CompactionNode {
            checkpoint: false,
            seq: 4,
            item: ModelItem::assistant_text("answer ".repeat(20)),
        },
        CompactionNode {
            checkpoint: false,
            seq: 5,
            item: ModelItem::user_text("latest"),
        },
    ];
    let config = ModelConfig::default();
    let request = CompactionRequest {
        config: &config,
        credentials: &crate::ProviderCredentials::default(),
        nodes: &nodes,
        measured_input: None,
        protected_boundaries: vec![],
        active_checkpoints: None,
        active_protected_floor: None,
        protected_head: None,
        spend_ledger: None,
        instructions: String::new(),
        tool_definitions: vec![],
        intent: CompactionIntent::Forced,
        cancel: CancelToken::default(),
    };
    let tail_only = estimate_item(&nodes[4].item) + estimate_item(&nodes[5].item);
    let result_plus_tail = tail_only + estimate_item(&nodes[3].item);
    let call_plus_result_tail = result_plus_tail + estimate_item(&nodes[2].item);
    // 分别构造刚好把 start 逼向 ToolResult(3) 与同 seq ToolCall(2) 的临界阈值。
    for threshold in [result_plus_tail + 10, call_plus_result_tail + 10] {
        let range = selection::choose_range(&request, Some(threshold), "", &[])
            .expect("超阈值分块必须选出合法区间，不得缩空瘫痪");
        let plan = plan::CompactionPlan::new_for_config(&nodes, range.clone(), &config, false)
            .expect("所选区间不得拆开同 seq 组或工具交换对");
        assert!(!plan.range().is_empty());
        assert!(
            !matches!(nodes[range.start].item, ModelItem::ToolResult(_)),
            "起点不得落在孤儿 ToolResult 上: {range:?}"
        );
    }
}

/// 判别 P0-3（plan.rs）：跨轮复用同一 `call_id`（一轮悬空、另一轮正常完成）时，
/// 按位置配对必须精准识别唯一悬空节点，不得冻结压缩也不得给正常调用重复补结果。
#[test]
fn reused_call_id_with_earlier_or_later_dangling_call_remains_compactable() {
    let call = |seq| CompactionNode {
        checkpoint: false,
        seq,
        item: ModelItem::ToolCall(crate::tool::ToolCall {
            id: "call-1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "a.rs"}),
        }),
    };
    let result = |seq| CompactionNode {
        checkpoint: false,
        seq,
        item: ModelItem::ToolResult(crate::tool::ToolResult {
            blocks: Vec::new(),
            image_parts: Vec::new(),
            call_id: "call-1".into(),
            tool_name: "read_file".into(),
            output: serde_json::json!("real-output"),
            is_error: false,
        }),
    };
    // 场景 A：Turn 1 悬空 call-1，Turn 2 正常完成 call-1 + result，Turn 3 为保留尾。
    let earlier_dangling = vec![
        CompactionNode {
            checkpoint: false,
            seq: 0,
            item: ModelItem::user_text("t1"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: ModelItem::assistant_text("a1"),
        },
        call(1),
        CompactionNode {
            checkpoint: false,
            seq: 2,
            item: ModelItem::user_text("t2"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 3,
            item: ModelItem::assistant_text("a2"),
        },
        call(3),
        result(4),
        CompactionNode {
            checkpoint: false,
            seq: 5,
            item: ModelItem::user_text("t3"),
        },
    ];
    let range = selection::historical_range(&earlier_dangling, 0, None)
        .expect("Turn 1 悬空且 Turn 2 复用同 ID 时仍可压缩");
    assert_eq!(range, 0..7);
    let plan = plan::CompactionPlan::new(&earlier_dangling, range).unwrap();
    let results: Vec<_> = plan
        .items()
        .into_iter()
        .filter(|item| matches!(item, ModelItem::ToolResult(r) if r.call_id == "call-1"))
        .collect();
    assert_eq!(
        results.len(),
        2,
        "仅对悬空 Turn 1 补 1 条合成结果，Turn 2 保留原结果"
    );

    // 场景 B：Turn 1 正常完成 call-1，Turn 2 悬空 call-1，Turn 3 为保留尾。
    let later_dangling = vec![
        CompactionNode {
            checkpoint: false,
            seq: 0,
            item: ModelItem::user_text("t1"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: ModelItem::assistant_text("a1"),
        },
        call(1),
        result(2),
        CompactionNode {
            checkpoint: false,
            seq: 3,
            item: ModelItem::user_text("t2"),
        },
        CompactionNode {
            checkpoint: false,
            seq: 4,
            item: ModelItem::assistant_text("a2"),
        },
        call(4),
        CompactionNode {
            checkpoint: false,
            seq: 5,
            item: ModelItem::user_text("t3"),
        },
    ];
    let range = selection::historical_range(&later_dangling, 0, None)
        .expect("Turn 2 悬空且复用 Turn 1 同 ID 时仍可压缩");
    assert_eq!(range, 0..7);
    let plan = plan::CompactionPlan::new(&later_dangling, range).unwrap();
    let results: Vec<_> = plan
        .items()
        .into_iter()
        .filter(|item| matches!(item, ModelItem::ToolResult(r) if r.call_id == "call-1"))
        .collect();
    assert_eq!(results.len(), 2, "仅对悬空 Turn 2 补 1 条合成结果");

    // 场景 C：活动轮次前存在悬空 call-1，当前轮复用 call-1 并完成两轮工具交换时，
    // active_range 必须仍能选出较旧的完整交换而不被上一轮悬空同 ID 冻结。
    let mut active_reused = earlier_dangling[..7].to_vec();
    active_reused.push(CompactionNode {
        checkpoint: false,
        seq: 6,
        item: ModelItem::ToolCall(crate::tool::ToolCall {
            id: "call-2".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "b.rs"}),
        }),
    });
    active_reused.push(CompactionNode {
        checkpoint: false,
        seq: 7,
        item: ModelItem::ToolResult(crate::tool::ToolResult {
            blocks: Vec::new(),
            image_parts: Vec::new(),
            call_id: "call-2".into(),
            tool_name: "read_file".into(),
            output: serde_json::json!("second-output"),
            is_error: false,
        }),
    });
    let active = selection::active_range(&active_reused, &[])
        .expect("跨轮复用 call_id 的悬空前轮不得冻结当前轮 active_range");
    assert_eq!(active, 4..7);
}

/// 判别 P2-2：`historical_range_for_config` 与 `cap_summary_region_for_config` 必须计入
/// 按端点规则回传的 `Assistant.reasoning`，避免保留尾表面达标但实际思考链超窗。
#[test]
fn compaction_selection_counts_replayed_reasoning() {
    let config = ModelConfig {
        protocol: crate::model::ModelProtocol::OpenAiCompatible,
        endpoint: "https://open.bigmodel.cn/api/coding/paas/v4/chat/completions".into(),
        max_context_tokens: Some(100_000),
        ..Default::default()
    };
    let mut no_replay = config.clone();
    no_replay.endpoint = "https://example.invalid/v1/chat/completions".into();
    let nodes = vec![
        CompactionNode {
            checkpoint: false,
            seq: 1,
            item: ModelItem::user_text("old-1 ".repeat(600)),
        },
        CompactionNode {
            checkpoint: false,
            seq: 2,
            item: ModelItem::user_text("old-2 ".repeat(600)),
        },
        CompactionNode {
            checkpoint: false,
            seq: 3,
            item: ModelItem::Assistant {
                content: vec![crate::model::ContentPart::Text("short".into())],
                reasoning: Some("thought ".repeat(15000)),
            },
        },
        CompactionNode {
            checkpoint: false,
            seq: 4,
            item: ModelItem::user_text("tail"),
        },
    ];
    let credentials = crate::ProviderCredentials::default();
    let glm_range = selection::choose_range(
        &CompactionRequest {
            config: &config,
            credentials: &credentials,
            nodes: &nodes,
            measured_input: None,
            protected_boundaries: vec![],
            active_checkpoints: None,
            active_protected_floor: None,
            protected_head: None,
            spend_ledger: None,
            instructions: String::new(),
            tool_definitions: vec![],
            intent: CompactionIntent::Automatic,
            cancel: CancelToken::default(),
        },
        None,
        "",
        &[],
    )
    .expect("GLM 端点计入 reasoning 后应更早满足 retain 并压缩旧轮次");
    let plain_range = selection::choose_range(
        &CompactionRequest {
            config: &no_replay,
            credentials: &credentials,
            nodes: &nodes,
            measured_input: None,
            protected_boundaries: vec![],
            active_checkpoints: None,
            active_protected_floor: None,
            protected_head: None,
            spend_ledger: None,
            instructions: String::new(),
            tool_definitions: vec![],
            intent: CompactionIntent::Automatic,
            cancel: CancelToken::default(),
        },
        None,
        "",
        &[],
    );
    assert!(
        plain_range.is_none() || glm_range.end >= plain_range.as_ref().unwrap().end,
        "glm={glm_range:?}, plain={plain_range:?}"
    );
    assert_eq!(
        glm_range,
        0..2,
        "计入 reasoning 后 seq=3 自身已满足 retain，应可压掉 seq=1..=2"
    );
    // 比较无思考回传端点：在同样 16K retain 下，去掉 reasoning 后只剩短文本，无法压到 seq=2。
    assert_ne!(
        plain_range,
        Some(0..2),
        "不回传 reasoning 时 seq=3..=4 不足 retain，不得与计入 reasoning 的区间相同"
    );
}
