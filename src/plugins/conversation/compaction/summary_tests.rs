use super::*;
use crate::model::{
    ModelError, ModelEventSink, ModelFactory, ModelResponse, ProviderCredentials,
    ProviderDescriptor,
};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Copy)]
enum Reply {
    Thinking,
    Truncated,
    EmptyOnce,
    EmptyAlways,
    LengthOnce,
    Refusal,
    Cancelled,
    Incomplete,
    AlternateEmpty,
    PreCancelled,
    RetryAndRecover,
    LongOnce,
    LongAlways,
    ToolUnlessDisabled,
    ToolAlways,
    Panic,
}
#[derive(Clone)]
struct Factory {
    reply: Reply,
    seen: Arc<Mutex<Vec<(ModelConfig, ModelOptions)>>>,
    calls: Arc<AtomicUsize>,
    inputs: Arc<Mutex<Vec<String>>>,
    tools_seen: Arc<Mutex<Vec<usize>>>,
    image_counts: Arc<Mutex<Vec<usize>>>,
    directives: Arc<Mutex<Vec<String>>>,
    time_limits: Arc<Mutex<Vec<Option<std::time::Duration>>>>,
    ledger: Arc<crate::model::RunSpendLedger>,
}
impl ModelFactory for Factory {
    fn protocol(&self) -> crate::ModelProtocol {
        crate::ModelProtocol::OpenAiCompatible
    }
    fn describe(&self, _: &ProviderCredentials) -> ProviderDescriptor {
        ProviderDescriptor {
            protocol: self.protocol(),
            display_name: "test".into(),
            fields: vec![],
        }
    }
    fn build(
        &self,
        config: &ModelConfig,
        _: &ProviderCredentials,
    ) -> Result<Box<dyn Model>, ModelError> {
        Ok(Box::new(Attempt {
            factory: self.clone(),
            config: config.clone(),
        }))
    }
}
struct Attempt {
    factory: Factory,
    config: ModelConfig,
}
impl Model for Attempt {
    fn provider(&self) -> &str {
        "test"
    }
    fn model_id(&self) -> &str {
        "test"
    }
    fn stream(
        &mut self,
        request: ModelRequest<'_>,
        _: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        let attempt = self.factory.calls.fetch_add(1, Ordering::SeqCst);
        self.factory
            .seen
            .lock()
            .unwrap()
            .push((self.config.clone(), request.options.clone()));
        if let Some(window) = self.config.max_context_tokens {
            let input = crate::model::estimate_request_tokens(
                request.instructions,
                request.items,
                request.tools,
            );
            assert!(
                input + u64::from(request.options.output_limit.unwrap()) + 512 <= u64::from(window)
            );
        }
        self.factory
            .directives
            .lock()
            .unwrap()
            .push(format!("{:?}", request.items.last()));
        let evidence = &request.items[..request.items.len() - 1];
        self.factory.image_counts.lock().unwrap().push(
            evidence
                .iter()
                .flat_map(crate::model::model_item_image_parts)
                .count(),
        );
        let input = match evidence {
            [ModelItem::User { content }] => content_text(content),
            _ => chunks::rendered_units(evidence, true).join("\n"),
        };
        self.factory.inputs.lock().unwrap().push(input);
        self.factory
            .tools_seen
            .lock()
            .unwrap()
            .push(request.tools.len());
        if matches!(self.factory.reply, Reply::RetryAndRecover) && attempt.is_multiple_of(2) {
            return Err(ModelError::transport(
                "injected retryable transport failure",
            ));
        }
        self.factory
            .time_limits
            .lock()
            .unwrap()
            .push(request.cancel.remaining());
        let exhausted = self.config.extra_body["reasoning_effort"] == "high"
            || request.options.output_limit.unwrap_or(0) < 4096;
        let long_answer = "证据".repeat(40000);
        // INV-CP3 红③：零工具请求下的**持续**幻觉——两次都返回
        // tool_calls → 降级（一次重试后仍犯）。
        if matches!(self.factory.reply, Reply::ToolAlways) && request.tools.is_empty() {
            let mut response = crate::test_support::response("", FinishReason::ToolCalls);
            response.tool_calls.push(crate::ToolCall {
                id: "persistent-hallucination".into(),
                name: "hallucinated_tool".into(),
                arguments: serde_json::json!({}),
            });
            response.usage = Some(Usage {
                input_tokens: 100,
                output_tokens: 50,
                ..Default::default()
            });
            return Ok(response);
        }
        // INV-CP3：摘要请求零工具——工具调用是无工具可用的幻觉；首次
        // 幻觉后同源重试一次（CP-C3 契约），再犯降级。
        if matches!(self.factory.reply, Reply::ToolUnlessDisabled)
            && attempt == 0
            && request.tools.is_empty()
        {
            let mut response = crate::test_support::response("", FinishReason::ToolCalls);
            response.tool_calls.push(crate::ToolCall {
                id: "unexpected-summary-call".into(),
                name: "hallucinated_tool".into(),
                arguments: serde_json::json!({}),
            });
            return Ok(response);
        }
        let (text, finish) = match self.factory.reply {
            Reply::Thinking if exhausted => ("", FinishReason::MaxTokens),
            Reply::Thinking => (
                "Complete observations and remaining work.",
                FinishReason::Completed,
            ),
            Reply::LongOnce if attempt == 0 => (long_answer.as_str(), FinishReason::Completed),
            Reply::LongAlways => (long_answer.as_str(), FinishReason::Completed),
            Reply::LongOnce => ("Recovered short summary", FinishReason::Completed),
            Reply::ToolUnlessDisabled | Reply::ToolAlways => {
                ("Recovered without tools", FinishReason::Completed)
            }
            Reply::Truncated => ("An unfinished summary", FinishReason::MaxTokens),
            Reply::EmptyOnce if attempt == 0 => ("", FinishReason::Completed),
            Reply::EmptyAlways => ("", FinishReason::Completed),
            Reply::LengthOnce if attempt == 0 => ("", FinishReason::MaxTokens),
            Reply::EmptyOnce | Reply::LengthOnce => ("Recovered summary", FinishReason::Completed),
            Reply::Refusal => ("Refused", FinishReason::Refusal),
            Reply::Cancelled => ("Must not be committed", FinishReason::Cancelled),
            Reply::Incomplete => ("Must not be committed", FinishReason::Incomplete),
            Reply::AlternateEmpty if attempt.is_multiple_of(2) => ("", FinishReason::Completed),
            Reply::AlternateEmpty => ("Recovered summary", FinishReason::Completed),
            Reply::Panic => panic!("injected provider panic"),
            Reply::PreCancelled => panic!("cancelled summary cannot reach the provider"),
            Reply::RetryAndRecover if attempt % 4 == 1 => ("", FinishReason::Completed),
            Reply::RetryAndRecover => ("Recovered summary", FinishReason::Completed),
        };
        let text = if finish == FinishReason::Completed && !text.is_empty() {
            crate::test_support::checkpoint(text)
        } else {
            text.to_owned()
        };
        let mut response = crate::test_support::response(&text, finish);
        response.reasoning = Some("Reasoning is not a summary.".into());
        response.usage = Some(Usage {
            input_tokens: 100,
            output_tokens: 50,
            ..Default::default()
        });
        Ok(response)
    }
}
fn factory(reply: Reply) -> Factory {
    Factory {
        reply,
        seen: Default::default(),
        calls: Default::default(),
        inputs: Default::default(),
        tools_seen: Default::default(),
        image_counts: Default::default(),
        directives: Default::default(),
        time_limits: Default::default(),
        ledger: Arc::new(crate::model::RunSpendLedger::new(None)),
    }
}
fn compact(reply: Reply, active: bool) -> (CompactionOutcome, Factory, ModelConfig) {
    let pairs = if matches!(reply, Reply::AlternateEmpty | Reply::RetryAndRecover) {
        72
    } else {
        0
    };
    compact_with_capacity(
        reply,
        active,
        pairs,
        if pairs > 0 { None } else { Some(1_000_000) },
    )
}
fn compact_with_pairs(
    reply: Reply,
    active: bool,
    pairs: usize,
) -> (CompactionOutcome, Factory, ModelConfig) {
    compact_with_capacity(reply, active, pairs, Some(1_000_000))
}
fn compact_with_capacity(
    reply: Reply,
    active: bool,
    pairs: usize,
    window: Option<u32>,
) -> (CompactionOutcome, Factory, ModelConfig) {
    let factory = factory(reply);
    let providers = Arc::new(ProviderRegistry::new());
    let _lease = providers
        .register(
            crate::plugin::PluginOwner::for_test(ID),
            Arc::new(factory.clone()),
        )
        .unwrap();
    let compactor = DefaultHistoryCompactor {
        guidance: Arc::from(SUMMARY_INSTRUCTIONS),
        providers,
        prompts: Arc::new(PromptRegistry::new()),
        tools: Arc::new(ToolRegistry::new()),
    };
    let config = ModelConfig {
        protocol: crate::ModelProtocol::OpenAiCompatible,
        max_context_tokens: window,
        thinking_level: Some(crate::model::ThinkingLevel::High),
        overrides: crate::model::ModelOverrides {
            thinking_level: crate::model::Override::Set(crate::model::ThinkingLevel::High),
            ..Default::default()
        },
        extra_body: serde_json::json!({"thinking":{"type":"enabled"},"reasoning_effort":"high","stream_options":{"include_usage":true}}),
        ..Default::default()
    };
    let call = |id: &str| {
        ModelItem::ToolCall(crate::ToolCall {
            id: id.into(),
            name: "read_file".into(),
            arguments: serde_json::json!({}),
        })
    };
    let result = |id: &str| {
        ModelItem::ToolResult(crate::ToolResult {
            call_id: id.into(),
            tool_name: "read_file".into(),
            output: serde_json::json!({"evidence":"read ".repeat(800)}),
            is_error: false,
            blocks: vec![],
            image_parts: vec![],
        })
    };
    let mut items = [
        ModelItem::user_text("intent"),
        call("a"),
        result("a"),
        call("b"),
        result("b"),
        ModelItem::user_text("recent"),
    ]
    .to_vec();
    if pairs > 0 {
        items = vec![ModelItem::user_text("intent")];
        for index in 0..pairs {
            let id = format!("large-{index}");
            items.push(call(&id));
            let ModelItem::ToolResult(mut item) = result(&id) else {
                unreachable!()
            };
            item.output = serde_json::json!({"evidence":format!("HEAD_{index}_{}TAIL_{index}_", "证🙂".repeat(800))});
            items.push(ModelItem::ToolResult(item));
        }
        items.push(ModelItem::user_text("recent"));
    }
    let nodes = items
        .into_iter()
        .enumerate()
        .map(|(seq, item)| CompactionNode {
            checkpoint: false,
            seq: seq as u64,
            item,
        })
        .collect::<Vec<_>>();
    let cancel = CancelToken::new();
    if matches!(reply, Reply::PreCancelled) {
        cancel.cancel();
    }

    let outcome = compactor.compact(CompactionRequest {
        config: &config,
        credentials: &ProviderCredentials::for_protocol(config.protocol),
        nodes: &nodes,
        measured_input: None,
        protected_boundaries: Vec::new(),
        active_checkpoints: active.then_some(&[]),
        active_protected_floor: None,
        protected_head: None,
        spend_ledger: Some(factory.ledger.clone()),
        instructions: String::new(),
        tool_definitions: if matches!(reply, Reply::ToolUnlessDisabled) {
            vec![crate::tool::ToolDefinition {
                name: "read_file".into(),
                description: "Read a file".into(),
                input_schema: serde_json::json!({"type":"object"}),
                effect: crate::tool::ToolEffect::Read,
                strict: false,
            }]
        } else {
            vec![]
        },
        intent: CompactionIntent::Forced,
        cancel,
    });
    (outcome, factory, config)
}
#[test]
fn summary_job_recovers_from_tool_calls_with_the_same_source_in_both_modes() {
    for active in [false, true] {
        let (outcome, factory, _) = compact(Reply::ToolUnlessDisabled, active);
        let summary = outcome.summary.expect("summary retries without tools");
        assert!(summary.contains("Recovered without tools"));
        let inputs = factory.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0], inputs[1]);
        assert!(inputs[1].contains("read "));
    }
}

#[test]
fn summary_job_keeps_reasoning_from_consuming_the_answer_budget_in_both_modes() {
    for active in [false, true] {
        let (outcome, factory, primary) = compact(Reply::Thinking, active);
        assert!(outcome.summary.is_some(), "{:?}", outcome.degraded);
        assert!(outcome.usage.output_tokens > 0);
        let seen = factory.seen.lock().unwrap();
        assert!(
            seen.iter().all(
                |(config, options)| config.extra_body["reasoning_effort"] == "low"
                    && config.extra_body.get("thinking").is_none()
                    && options.output_limit.unwrap() >= 4096
            )
        );
        assert_eq!(primary.extra_body["reasoning_effort"], "high");
        assert_eq!(
            seen[0].0.extra_body["stream_options"]["include_usage"],
            true
        );
    }
}
#[test]
fn summary_job_never_accepts_a_truncated_answer_as_completed_context() {
    let (outcome, factory, _) = compact(Reply::Truncated, false);
    assert!(
        outcome.summary.is_none(),
        "partial text cannot replace durable history"
    );
    assert_eq!(outcome.shadowed_count, 0);
    assert!(outcome.degraded.is_some());
    let inputs = factory.inputs.lock().unwrap();
    assert_eq!(
        inputs[0], inputs[1],
        "a truncated candidate must not become the recovery input"
    );
}

#[test]
fn summary_job_recovers_empty_or_reasoning_only_answers_once_and_accounts_both_attempts() {
    for reply in [Reply::EmptyOnce, Reply::LengthOnce] {
        for active in [false, true] {
            let (outcome, factory, _) = compact(reply, active);
            assert_eq!(
                outcome.summary.as_deref(),
                Some(crate::test_support::checkpoint("Recovered summary").as_str())
            );
            assert_eq!(factory.calls.load(Ordering::SeqCst), 2);
            assert_eq!(outcome.usage.input_tokens, 200);
            assert_eq!(outcome.usage.output_tokens, 100);
            let seen = factory.seen.lock().unwrap();
            assert!(
                seen.iter()
                    .all(|(config, _)| config.thinking_level
                        == Some(crate::model::ThinkingLevel::Low))
            );
            if matches!(reply, Reply::LengthOnce) {
                assert!(seen[1].1.output_limit >= seen[0].1.output_limit);
                assert_eq!(
                    outcome.summary_output_limit,
                    u64::from(seen[1].1.output_limit.unwrap())
                );
            }
        }
    }
}
#[test]
fn summary_job_rejects_terminal_failures_and_bounds_empty_recovery() {
    for (reply, calls) in [
        (Reply::EmptyAlways, 2),
        (Reply::Refusal, 1),
        (Reply::Cancelled, 1),
        (Reply::Incomplete, 1),
    ] {
        for active in [false, true] {
            let (outcome, factory, _) = compact(reply, active);
            assert!(outcome.summary.is_none());
            assert_eq!(outcome.shadowed_count, 0);
            assert_eq!(factory.calls.load(Ordering::SeqCst), calls);
            assert_eq!(outcome.usage.output_tokens, 50 * calls as u64);
        }
    }
}
#[test]
fn summary_job_small_window_bounds_generation_and_recovery_together() {
    let config = ModelConfig {
        max_context_tokens: Some(4096),
        ..Default::default()
    };
    let policy = summary::Policy::new(&config).unwrap();
    let factory = factory(Reply::LengthOnce);
    let mut model = Attempt {
        factory: factory.clone(),
        config,
    };
    let cancel = CancelToken::new();
    let mut run = summary::SummaryRun::new(&mut model, &cancel, policy);
    run.summarize(&[ModelItem::user_text("evidence ".repeat(200))], true)
        .unwrap();
    for (_, options) in factory.seen.lock().unwrap().iter() {
        assert!(options.output_limit.unwrap() < 4096);
        assert!(options.output_limit.unwrap() >= 1024);
    }
}

#[test]
fn summary_job_leaves_room_for_effective_guidance_and_source_on_small_windows() {
    let window = 16_384;
    let config = ModelConfig {
        max_context_tokens: Some(window),
        ..Default::default()
    };
    let policy = summary::Policy::new(&config).unwrap();
    let factory = factory(Reply::Thinking);
    let mut model = Attempt {
        factory: factory.clone(),
        config,
    };
    let cancel = CancelToken::new();
    let system = "Use the source evidence to attribute each observation.\n".repeat(64);
    let source = ModelItem::user_text("A durable observation from the previous turn. ".repeat(128));
    let mut run = summary::SummaryRun::new(&mut model, &cancel, policy);
    run.summarize_context(&[source], true, &system, &[])
        .unwrap();
    assert!(factory.calls.load(Ordering::SeqCst) > 0);
}

#[test]
fn summary_job_recovery_handles_all_chunks_and_accounts_every_attempt() {
    let (outcome, factory, _) = compact(Reply::AlternateEmpty, false);
    assert!(outcome.summary.is_some(), "{:?}", outcome.degraded);
    let calls = factory.calls.load(Ordering::SeqCst);
    assert!(
        calls > 8,
        "history length must not exhaust a job request allowance"
    );
    assert_eq!(outcome.usage.output_tokens, 50 * calls as u64);
    assert_eq!(
        factory.ledger.used(),
        outcome.usage.input_tokens + outcome.usage.output_tokens
    );
    assert_eq!(factory.ledger.used(), factory.ledger.committed());
    let (cancelled, factory, _) = compact(Reply::PreCancelled, false);
    assert!(cancelled.summary.is_none());
    assert_eq!(factory.calls.load(Ordering::SeqCst), 0);
    assert_eq!(factory.ledger.used(), 0);
}

#[test]
fn summary_job_splits_large_history_without_a_job_request_limit() {
    let pairs = 200;
    let (outcome, factory, _) = compact_with_capacity(Reply::Thinking, false, pairs, None);
    assert!(outcome.summary.is_some(), "{:?}", outcome.degraded);
    assert_eq!(outcome.shadowed_count, 1 + pairs * 2);
    assert!(factory.calls.load(Ordering::SeqCst) > 8);
    let inputs = factory.inputs.lock().unwrap();
    let map_inputs = &inputs[..inputs.len() - 1];
    assert!(
        map_inputs
            .iter()
            .all(|text| estimate_tokens_str(text) <= summary::FALLBACK_INPUT_TOKENS),
        "chunking must adapt requests without discarding history"
    );
    let reconstructed = map_inputs.concat();
    for index in 0..pairs {
        assert!(reconstructed.contains(&format!("HEAD_{index}_")));
        assert!(reconstructed.contains(&format!("TAIL_{index}_")));
    }
    assert_eq!(reconstructed.matches("证🙂").count(), pairs * 800);
    assert!(!reconstructed.contains("[user] recent"));
    assert!(
        map_inputs
            .iter()
            .all(|text| estimate_tokens_str(text) <= summary::FALLBACK_INPUT_TOKENS)
    );
}

#[test]
fn summary_job_reduces_large_history_even_with_small_or_unknown_windows() {
    for window in [None, Some(4096)] {
        let config = ModelConfig {
            max_context_tokens: window,
            ..Default::default()
        };
        let policy = summary::Policy::new(&config).unwrap();
        let factory = factory(Reply::AlternateEmpty);
        let mut model = Attempt {
            factory: factory.clone(),
            config,
        };
        let cancel = CancelToken::new();
        let mut run = summary::SummaryRun::new(&mut model, &cancel, policy);
        let result = run.summarize(&[ModelItem::user_text("证🙂".repeat(100_000))], true);
        assert!(result.is_ok(), "{result:?}");
        assert!(factory.calls.load(Ordering::SeqCst) > 8);
        let inputs = factory.inputs.lock().unwrap();
        let maps = inputs
            .iter()
            .step_by(2)
            .take_while(|text| !text.starts_with("## Part"));
        assert_eq!(
            maps.cloned()
                .collect::<Vec<_>>()
                .concat()
                .matches("证🙂")
                .count(),
            100_000
        );
        assert!(
            inputs
                .iter()
                .all(|text| estimate_tokens_str(text) <= 24_000)
        );
    }
}

#[test]
fn summary_job_transport_retries_apply_per_request_and_preserve_total_usage() {
    let _heavy = crate::test_support::heavy();
    let (outcome, factory, _) = compact(Reply::RetryAndRecover, false);
    assert!(outcome.summary.is_some(), "{:?}", outcome.degraded);
    assert!(factory.calls.load(Ordering::SeqCst) > 8);
    assert_eq!(
        factory.ledger.used(),
        outcome.usage.input_tokens + outcome.usage.output_tokens
    );
    assert_eq!(factory.ledger.used(), factory.ledger.committed());
}

#[test]
fn summary_job_does_not_add_a_request_or_job_deadline() {
    let (outcome, factory, _) = compact_with_pairs(Reply::Thinking, false, 200);
    assert!(outcome.summary.is_some());
    assert!(
        factory
            .time_limits
            .lock()
            .unwrap()
            .iter()
            .all(Option::is_none),
        "compaction must observe parent cancellation without adding a time budget"
    );
}
#[test]
fn summary_job_does_not_report_a_provider_stop_as_user_cancellation() {
    let (outcome, _, _) = compact(Reply::Cancelled, false);
    assert!(outcome.summary.is_none());
    assert_ne!(outcome.degraded.as_deref(), Some("compaction cancelled"));
    assert_eq!(
        outcome.degraded.unwrap().message().key,
        "compaction.provider_cancelled"
    );
}

#[test]
fn summary_job_resummarizes_complete_oversized_output_without_truncating_it() {
    for active in [false, true] {
        let (outcome, factory, _) = compact(Reply::LongOnce, active);
        assert_eq!(
            outcome.summary.as_deref(),
            Some(crate::test_support::checkpoint("Recovered short summary").as_str())
        );
        assert_eq!(factory.calls.load(Ordering::SeqCst), 2);
        let inputs = factory.inputs.lock().unwrap();
        assert_eq!(
            inputs[1],
            crate::test_support::checkpoint(&"证据".repeat(40000)),
            "recovery preserves the complete candidate summary"
        );
    }
    let (outcome, factory, _) = compact(Reply::LongAlways, false);
    assert!(outcome.summary.is_none());
    assert_eq!(factory.calls.load(Ordering::SeqCst), 2);
}

#[test]
fn summary_job_uses_the_model_capacity_without_a_separate_input_allowance() {
    let (outcome, factory, _) = compact_with_pairs(Reply::Thinking, false, 200);
    assert!(outcome.summary.is_some(), "{:?}", outcome.degraded);
    assert_eq!(factory.calls.load(Ordering::SeqCst), 1);
    let inputs = factory.inputs.lock().unwrap();
    assert!(estimate_tokens_str(&inputs[0]) > 24_000);
    assert_eq!(inputs[0].matches("证🙂").count(), 160_000);
}

#[test]
fn idle_summary_receives_late_evidence_in_long_user_tool_and_assistant_items() {
    let items = vec![
        ModelItem::user_text(format!("{}USER_CONSTRAINT_END", "甲".repeat(6000))),
        ModelItem::assistant_text(format!("{}OBSERVED_ERROR_END", "乙".repeat(6000))),
    ];
    let units = chunks::rendered_units(&items, false);
    let input = units.join("\n");
    assert!(
        input.contains("USER_CONSTRAINT_END"),
        "idle compaction must not discard late user constraints before summarization"
    );
    assert!(
        input.contains("OBSERVED_ERROR_END"),
        "idle compaction must not discard late observations"
    );
}

#[test]
fn phase8_summary_panic_is_an_accounted_failure_not_a_committed_checkpoint() {
    let (outcome, factory, _) = compact(Reply::Panic, false);
    assert!(outcome.summary.is_none());
    assert!(outcome.degraded.is_some());
    assert_eq!(factory.calls.load(Ordering::SeqCst), 1);
    assert!(outcome.usage.input_tokens > 0 && outcome.usage.output_tokens > 0);
    assert_eq!(factory.ledger.used(), factory.ledger.committed());
}

#[test]
#[cfg(feature = "runtime-tests")]
fn harness2_candidate_guidance_reaches_real_summary_requests_without_changing_generation() {
    let config = ModelConfig {
        max_context_tokens: Some(24000),
        ..Default::default()
    };
    let baseline = summary::directive_for_test(&config);
    let guidance = Arc::from(format!(
        "{}\nEXPERIMENT_SOURCE_BINDING",
        SUMMARY_INSTRUCTIONS
    ));
    let policy = summary::Policy::with_guidance(&config, guidance).unwrap();
    let factory = factory(Reply::Thinking);
    let mut model = Attempt {
        factory: factory.clone(),
        config,
    };
    let cancel = CancelToken::new();
    let mut run = summary::SummaryRun::new(&mut model, &cancel, policy);
    run.summarize_context(
        &[ModelItem::user_text("evidence ".repeat(200))],
        false,
        "effective guidance",
        &[],
    )
    .unwrap();
    assert!(
        factory
            .directives
            .lock()
            .unwrap()
            .iter()
            .all(|s| s.contains("EXPERIMENT_SOURCE_BINDING"))
    );
    assert!(!baseline.contains("EXPERIMENT_SOURCE_BINDING"));
    // CP-C3/INV-CP4 映射：旧值 6000 = 窗口/4（24000/4）；预算钉常量后
    // 生成额度不再随窗口放大——大窗口一律 16,384（小窗口仍夹逼）。
    assert_eq!(factory.seen.lock().unwrap()[0].1.output_limit, Some(16_384));
}

// ── CP-C3 判别测试（2026-11-20，docs/todo/cp1-compaction-stability）──

/// INV-CP3 红①：摘要请求**零工具**——即便 CompactionRequest 携带全部
/// 会话工具 schema，wire 上发出的每个摘要请求 tools 恒空（修前为保
/// 前缀缓存全量下发）。
#[test]
#[cfg(feature = "runtime-tests")]
fn cp3_summary_requests_carry_no_tool_schemas() {
    for active in [false, true] {
        let (outcome, factory, _) = compact(Reply::ToolUnlessDisabled, active);
        assert!(outcome.summary.is_some(), "{:?}", outcome.degraded);
        assert!(
            factory
                .tools_seen
                .lock()
                .unwrap()
                .iter()
                .all(|count| *count == 0),
            "every summary request must carry zero tool schemas (INV-CP3)"
        );
    }
}

/// INV-CP4 / INV-DC5 红②：摘要预算钉常量——128K、200K 与 1M 窗口下生成额度相同
/// （修前随窗口 /4 放大），接受上限 5,120，指令目标恒 ~3,000。
#[test]
#[cfg(feature = "runtime-tests")]
fn cp3_summary_budget_is_constant_across_windows() {
    for window in [128_000u32, 200_000, 1_048_576] {
        let config = ModelConfig {
            max_context_tokens: Some(window),
            ..Default::default()
        };
        let policy = summary::Policy::new(&config).unwrap();
        assert_eq!(policy.output_limit(), 16_384, "{window}-token window");
        assert_eq!(policy.accept_limit(), 5_120, "{window}-token window");
        assert!(
            policy.directive_text().contains("3000 tokens"),
            "the instruction names the fixed ~3,000 target"
        );
    }
}

/// INV-CP3 红③：供应商幻觉工具调用（请求本就零工具）→ 一次同源重试
/// 后仍犯 → 降级（degraded outcome，非运行级硬错），且两次尝试都被
/// 计账。
#[test]
#[cfg(feature = "runtime-tests")]
fn cp3_persistent_tool_hallucination_degrades_after_one_retry() {
    for active in [false, true] {
        let (outcome, factory, _) = compact(Reply::ToolAlways, active);
        let degraded = outcome.degraded.as_ref().unwrap();
        assert!(
            degraded.message().key == "compaction.summary_tool_call",
            "the degradation names the tool-call refusal: {degraded:?}"
        );
        assert!(
            outcome.summary.is_none(),
            "a hallucinating provider never yields a checkpoint"
        );
        assert_eq!(
            factory.calls.load(Ordering::SeqCst),
            2,
            "one retry, then degrade"
        );
        assert_eq!(outcome.usage.output_tokens, 100, "both attempts accounted");
    }
}

#[test]
fn summary_job_batches_neighboring_text_around_an_image() {
    let config = ModelConfig {
        max_context_tokens: None,
        ..Default::default()
    };
    let factory = factory(Reply::Thinking);
    let mut model = Attempt {
        factory: factory.clone(),
        config: config.clone(),
    };
    let cancel = CancelToken::new();
    let mut run =
        summary::SummaryRun::new(&mut model, &cancel, summary::Policy::new(&config).unwrap());
    let mut items = (0..96)
        .map(|i| ModelItem::user_text(format!("record-{i}: {}", "x".repeat(1200))))
        .collect::<Vec<_>>();
    let image_dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&image_dir).unwrap();
    let path = image_dir.join("summary.png");
    std::fs::write(&path, crate::test_support::png_bytes(2, 2, [0, 0, 0])).unwrap();
    for item in &mut items[46..48] {
        let ModelItem::User { content } = item else {
            unreachable!()
        };
        content.push(crate::model::ContentPart::Image {
            path: path.to_string_lossy().into_owned(),
            media_type: "image/png".into(),
            meta: None,
        });
    }
    run.summarize_context(&items, true, "", &[]).unwrap();
    let calls = factory.calls.load(Ordering::SeqCst);
    assert!(calls < 10, "summary requests: {calls}");
    let counts = factory.image_counts.lock().unwrap();
    assert_eq!(counts.iter().sum::<usize>(), 2);
    assert!(counts.contains(&2), "neighboring images fit together");
    let seen = factory.inputs.lock().unwrap().join("\n");
    let offsets: Vec<_> = (0..96)
        .map(|i| seen.find(&format!("record-{i}:")).unwrap())
        .collect();
    assert!(offsets.windows(2).all(|pair| pair[0] < pair[1]));
    crate::test_support::cleanup_tree(&image_dir);
}

/// 判别 P1-2 & M-2：`SummaryRun::fits` 必须计入按当前协议会回传的 `reasoning_content`、
/// 校验单请求最大图片数量/字节上限，并拒绝 `output == 0`，避免绕过分块直发超窗或 400。
#[test]
fn summary_fits_accounts_for_replayed_reasoning_image_limits_and_zero_output() {
    let config = ModelConfig {
        protocol: crate::ModelProtocol::OpenAiCompatible,
        max_context_tokens: Some(32_000),
        ..Default::default()
    };
    let factory = factory(Reply::Thinking);
    let mut model = Attempt {
        factory,
        config: config.clone(),
    };
    let cancel = CancelToken::new();
    let run = summary::SummaryRun::new(&mut model, &cancel, summary::Policy::new(&config).unwrap());

    // 腿 1：带工具调用的助手步携带超长 reasoning_content，正文很小但回传思考链撑爆 32K 窗口。
    let reasoning_items = vec![
        ModelItem::user_text("check"),
        ModelItem::assistant_with_reasoning("ok", Some("思".repeat(35_000))),
        ModelItem::ToolCall(crate::tool::ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "a.rs"}),
        }),
        ModelItem::ToolResult(crate::tool::ToolResult {
            call_id: "c1".into(),
            tool_name: "read_file".into(),
            output: serde_json::json!("done"),
            is_error: false,
            blocks: Vec::new(),
            image_parts: Vec::new(),
        }),
    ];
    assert!(
        !run.fits(&reasoning_items, None, &[], 1024),
        "含大量回传 reasoning_content 的工具步不得被 fits 误放行直发"
    );

    // 腿 2：大窗口（1M）内 13 张小图（token 远低于窗口，但超过 MAX_REQUEST_IMAGES=12）必须回落分批。
    let big_config = ModelConfig {
        max_context_tokens: Some(1_000_000),
        ..Default::default()
    };
    let big_run = summary::SummaryRun::new(
        &mut model,
        &cancel,
        summary::Policy::new(&big_config).unwrap(),
    );
    let dir = std::env::temp_dir().join(format!("clat-fits-img-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let img = dir.join("tiny.png");
    std::fs::write(&img, crate::test_support::png_bytes(2, 2, [0, 0, 0])).unwrap();
    let too_many_images: Vec<ModelItem> = (0
        ..=crate::model::ImageProjectionBudget::MAX_REQUEST_IMAGES)
        .map(|i| ModelItem::User {
            content: vec![
                crate::model::ContentPart::Text(format!("img-{i}")),
                crate::model::ContentPart::Image {
                    path: img.to_string_lossy().into_owned(),
                    media_type: "image/png".into(),
                    meta: None,
                },
            ],
        })
        .collect();
    assert!(
        !big_run.fits(&too_many_images, None, &[], 1024),
        "超过单请求最大图片张数时 fits 必须返回 false 以进入 multimodal_chunks 分批"
    );

    // 腿 3：output == 0 时绝不允许放行发送 max_tokens: 0。
    assert!(!big_run.fits(&[ModelItem::user_text("hi")], None, &[], 0));
    crate::test_support::cleanup_tree(&dir);
}
