//! Provider capacity errors are surfaced; independent image errors may recover.
use super::*;
use crate::model::{ModelError, ModelErrorKind, ModelResponse};
use crate::permission::AllowAll;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct CapacityModel {
    calls: usize,
    delivered: bool,
    kind: ModelErrorKind,
}
impl Model for CapacityModel {
    fn provider(&self) -> &str {
        "offline"
    }
    fn model_id(&self) -> &str {
        "capacity"
    }
    fn stream(
        &mut self,
        _: ModelRequest<'_>,
        sink: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        self.calls += 1;
        if self.delivered {
            sink.emit(ModelEvent::ToolArgumentsDelta {
                call_id: "never-dispatched".into(),
                delta: "{".into(),
            });
        }
        if self.calls == 1 {
            return Err(ModelError::with_kind(
                self.kind,
                "provider rejected the request",
            ));
        }
        Ok(crate::test_support::response(
            "done",
            FinishReason::Completed,
        ))
    }
}
struct Maintenance {
    calls: Arc<AtomicUsize>,
    progress: bool,
}
impl RequestContextManager for Maintenance {
    fn maintain(
        &mut self,
        _: &mut Vec<ModelItem>,
        _: &mut Usage,
        _: Option<&str>,
        _: &[crate::ToolDefinition],
        _: &ModelOptions,
    ) -> Result<(), String> {
        Ok(())
    }
    fn recover(
        &mut self,
        _: ModelErrorKind,
        items: &mut Vec<ModelItem>,
        _: &mut Usage,
        _: Option<&str>,
        _: &[crate::ToolDefinition],
        _: &ModelOptions,
    ) -> Result<bool, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.progress {
            items.remove(0);
        }
        Ok(self.progress)
    }
}
fn journey(delivered: bool, progress: bool, kind: ModelErrorKind) -> (bool, usize, usize) {
    let tools = ToolRegistry::new();
    let project = Project::new(".");
    let mut model = CapacityModel {
        calls: 0,
        delivered,
        kind,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let result = Run::new(&mut model, &tools, &AllowAll, &project)
        .with_context_manager(Some(Box::new(Maintenance {
            calls: calls.clone(),
            progress,
        })))
        .execute_with_items(
            vec![
                ModelItem::user_text("history ".repeat(2000)),
                ModelItem::user_text("keep"),
            ],
            crate::message::MessageContent::text("keep"),
            None,
            &mut Vec::new(),
        );
    (result.is_ok(), model.calls, calls.load(Ordering::SeqCst))
}

#[test]
fn configured_window_provider_overflow_recovers_once_without_guessing_window() {
    // Context overflow triggers one forced compaction recovery when progress is made
    // and nothing has been delivered yet; zero progress or delivered output stops immediately.
    assert_eq!(
        journey(false, true, ModelErrorKind::ContextCapacity),
        (true, 2, 1)
    );
    assert_eq!(
        journey(false, false, ModelErrorKind::ContextCapacity),
        (false, 1, 1)
    );
    assert_eq!(
        journey(true, true, ModelErrorKind::ContextCapacity),
        (false, 1, 0)
    );
    assert_eq!(
        journey(false, true, ModelErrorKind::Authentication),
        (false, 1, 0)
    );
}

struct ScriptedFailover {
    initial: Option<(&'static str, ModelErrorKind)>,
    backup_error: Option<ModelErrorKind>,
    calls: Arc<AtomicUsize>,
    successes: Arc<AtomicUsize>,
    cancels: Arc<AtomicUsize>,
    switched: bool,
}

struct FixedModel {
    id: &'static str,
    fail: Option<ModelErrorKind>,
    emit_delta: bool,
    calls: Arc<AtomicUsize>,
}

impl Model for FixedModel {
    fn provider(&self) -> &str {
        "offline"
    }
    fn model_id(&self) -> &str {
        self.id
    }
    fn stream(
        &mut self,
        _: ModelRequest<'_>,
        sink: &mut dyn ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.emit_delta {
            sink.emit(ModelEvent::TextDelta {
                delta: "partial".into(),
            });
        }
        if let Some(kind) = self.fail {
            return Err(ModelError::with_kind(kind, "boom"));
        }
        Ok(crate::test_support::response(
            "backup ok",
            FinishReason::Completed,
        ))
    }
}

impl ModelFailover for ScriptedFailover {
    fn select_initial(
        &mut self,
        _: Option<&str>,
        _: &[ModelItem],
        _: &[crate::ToolDefinition],
        _: &ModelOptions,
        _: &crate::tool::ToolAccessPolicy,
    ) -> Option<FailoverTarget> {
        let (target_id, _) = self.initial.take()?;
        self.switched = true;
        Some(make_target(
            "primary",
            target_id,
            "circuit_open",
            self.backup_error,
            self.calls.clone(),
        ))
    }
    fn failover_on_error(
        &mut self,
        error: &ModelError,
        delivered: bool,
        _: Option<&str>,
        _: &[ModelItem],
        _: &[crate::ToolDefinition],
        _: &ModelOptions,
        _: &crate::tool::ToolAccessPolicy,
    ) -> Option<FailoverTarget> {
        if delivered || self.switched {
            return None;
        }
        if !matches!(
            error.kind(),
            ModelErrorKind::Transport
                | ModelErrorKind::Server
                | ModelErrorKind::RateLimited
                | ModelErrorKind::QuotaExhausted
        ) {
            return None;
        }
        self.switched = true;
        Some(make_target(
            "primary",
            "backup",
            "server",
            self.backup_error,
            self.calls.clone(),
        ))
    }
    fn record_success(&mut self) {
        self.successes.fetch_add(1, Ordering::SeqCst);
    }
    fn record_cancelled(&mut self) {
        self.cancels.fetch_add(1, Ordering::SeqCst);
    }
}

fn make_target(
    from: &str,
    to: &'static str,
    reason: &str,
    fail: Option<ModelErrorKind>,
    calls: Arc<AtomicUsize>,
) -> FailoverTarget {
    FailoverTarget {
        model: Box::new(FixedModel {
            id: to,
            fail,
            emit_delta: false,
            calls,
        }),
        model_options: ModelOptions::default(),
        capabilities: ModelCapabilities::default(),
        context_window: None,
        serving_model: crate::plugins::services::ServingModel {
            name: to.into(),
            id: to.into(),
            vendor: None,
        },
        tool_access: None,
        tool_definitions: None,
        config: crate::model::ModelConfig::default(),
        credentials: crate::model::ProviderCredentials::for_protocol(
            crate::model::ModelConfig::default().protocol,
        ),
        needs_pre_switch_compaction: false,
        notice: ModelFailoverNotice {
            from_model: from.into(),
            to_model: to.into(),
            reason_kind: reason.into(),
            attempt: 1,
            skipped: vec![],
        },
    }
}

#[test]
fn failover_switches_before_output_and_emits_event() {
    let tools = ToolRegistry::new();
    let project = Project::new(".");
    let primary_calls = Arc::new(AtomicUsize::new(0));
    let backup_calls = Arc::new(AtomicUsize::new(0));
    let successes = Arc::new(AtomicUsize::new(0));
    let cancels = Arc::new(AtomicUsize::new(0));
    let mut model = FixedModel {
        id: "primary",
        fail: Some(ModelErrorKind::Server),
        emit_delta: false,
        calls: primary_calls.clone(),
    };
    let mut events = Vec::new();
    let out = Run::new(&mut model, &tools, &AllowAll, &project)
        .with_failover(Some(Box::new(ScriptedFailover {
            initial: None,
            backup_error: None,
            calls: backup_calls.clone(),
            successes: successes.clone(),
            cancels: cancels.clone(),
            switched: false,
        })))
        .execute("hi", &mut events)
        .unwrap();
    assert_eq!(out.text, "backup ok");
    assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(backup_calls.load(Ordering::SeqCst), 1);
    assert_eq!(successes.load(Ordering::SeqCst), 1);
    assert_eq!(cancels.load(Ordering::SeqCst), 0);
    assert!(events.iter().any(|e| matches!(
        e,
        RunEvent::ModelFailover { from_model, to_model, reason_kind, .. }
            if from_model == "primary" && to_model == "backup" && reason_kind == "server"
    )));
}

#[test]
fn failover_never_switches_after_output_or_on_non_retryable_error() {
    let tools = ToolRegistry::new();
    let project = Project::new(".");
    for (emit_delta, kind) in [
        (true, ModelErrorKind::Server),
        (false, ModelErrorKind::Authentication),
        (false, ModelErrorKind::Client),
        (false, ModelErrorKind::ContextCapacity),
    ] {
        let primary_calls = Arc::new(AtomicUsize::new(0));
        let backup_calls = Arc::new(AtomicUsize::new(0));
        let mut model = FixedModel {
            id: "primary",
            fail: Some(kind),
            emit_delta,
            calls: primary_calls.clone(),
        };
        let mut events = Vec::new();
        let err = Run::new(&mut model, &tools, &AllowAll, &project)
            .with_failover(Some(Box::new(ScriptedFailover {
                initial: None,
                backup_error: None,
                calls: backup_calls.clone(),
                successes: Arc::new(AtomicUsize::new(0)),
                cancels: Arc::new(AtomicUsize::new(0)),
                switched: false,
            })))
            .execute("hi", &mut events);
        assert!(err.is_err());
        assert_eq!(primary_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backup_calls.load(Ordering::SeqCst), 0);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, RunEvent::ModelFailover { .. }))
        );
    }
}

#[test]
fn failover_preflight_skips_open_primary_immediately() {
    let tools = ToolRegistry::new();
    let project = Project::new(".");
    let primary_calls = Arc::new(AtomicUsize::new(0));
    let backup_calls = Arc::new(AtomicUsize::new(0));
    let mut model = FixedModel {
        id: "primary",
        fail: Some(ModelErrorKind::Server),
        emit_delta: false,
        calls: primary_calls.clone(),
    };
    let mut events = Vec::new();
    let out = Run::new(&mut model, &tools, &AllowAll, &project)
        .with_failover(Some(Box::new(ScriptedFailover {
            initial: Some(("backup", ModelErrorKind::Server)),
            backup_error: None,
            calls: backup_calls.clone(),
            successes: Arc::new(AtomicUsize::new(0)),
            cancels: Arc::new(AtomicUsize::new(0)),
            switched: false,
        })))
        .execute("hi", &mut events)
        .unwrap();
    assert_eq!(out.text, "backup ok");
    assert_eq!(primary_calls.load(Ordering::SeqCst), 0);
    assert_eq!(backup_calls.load(Ordering::SeqCst), 1);
    assert!(events.iter().any(|e| matches!(
        e,
        RunEvent::ModelFailover { reason_kind, .. } if reason_kind == "circuit_open"
    )));
}

#[test]
fn failover_records_cancel_without_switching() {
    let tools = ToolRegistry::new();
    let project = Project::new(".");
    let primary_calls = Arc::new(AtomicUsize::new(0));
    let backup_calls = Arc::new(AtomicUsize::new(0));
    let cancels = Arc::new(AtomicUsize::new(0));
    let token = CancelToken::new();
    token.cancel();
    let mut model = FixedModel {
        id: "primary",
        fail: Some(ModelErrorKind::Transport),
        emit_delta: false,
        calls: primary_calls.clone(),
    };
    let mut events = Vec::new();
    let out = Run::new(&mut model, &tools, &AllowAll, &project)
        .with_cancel_token(token)
        .with_failover(Some(Box::new(ScriptedFailover {
            initial: None,
            backup_error: None,
            calls: backup_calls.clone(),
            successes: Arc::new(AtomicUsize::new(0)),
            cancels: cancels.clone(),
            switched: false,
        })))
        .execute("hi", &mut events)
        .unwrap();
    assert!(out.cancelled);
    assert_eq!(primary_calls.load(Ordering::SeqCst), 0);
    assert_eq!(backup_calls.load(Ordering::SeqCst), 0);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RunEvent::ModelFailover { .. }))
    );
}

#[test]
fn context_capacity_recovery_retries_at_most_once_and_sets_hint() {
    struct AlwaysOverflowModel {
        calls: usize,
    }
    impl Model for AlwaysOverflowModel {
        fn provider(&self) -> &str {
            "offline"
        }
        fn model_id(&self) -> &str {
            "overflow"
        }
        fn stream(
            &mut self,
            _: ModelRequest<'_>,
            _: &mut dyn ModelEventSink,
        ) -> Result<ModelResponse, ModelError> {
            self.calls += 1;
            Err(ModelError::with_kind(
                ModelErrorKind::ContextCapacity,
                "context length exceeded",
            ))
        }
    }
    let tools = ToolRegistry::new();
    let project = Project::new(".");
    let mut model = AlwaysOverflowModel { calls: 0 };
    let recover_calls = Arc::new(AtomicUsize::new(0));
    let err = Run::new(&mut model, &tools, &AllowAll, &project)
        .with_context_manager(Some(Box::new(Maintenance {
            calls: recover_calls.clone(),
            progress: true,
        })))
        .execute_with_items(
            vec![
                ModelItem::user_text("history ".repeat(2000)),
                ModelItem::user_text("more ".repeat(1000)),
                ModelItem::user_text("keep"),
            ],
            crate::message::MessageContent::text("keep"),
            None,
            &mut Vec::new(),
        )
        .expect_err("second overflow must surface");
    assert_eq!(model.calls, 2);
    assert_eq!(recover_calls.load(Ordering::SeqCst), 1);
    assert_eq!(err.model_kind, Some(ModelErrorKind::ContextCapacity));
    assert_eq!(
        err.model_hint,
        Some(crate::model::ModelErrorHint::ContextCapacity)
    );
}

#[test]
fn content_refused_surfaces_kind_and_hint() {
    struct RefusalModel;
    impl Model for RefusalModel {
        fn provider(&self) -> &str {
            "offline"
        }
        fn model_id(&self) -> &str {
            "refusal"
        }
        fn stream(
            &mut self,
            _: ModelRequest<'_>,
            sink: &mut dyn ModelEventSink,
        ) -> Result<ModelResponse, ModelError> {
            sink.emit(ModelEvent::TextDelta {
                delta: "partial refusal".into(),
            });
            Err(ModelError::content_refused("policy refusal")
                .with_model_hint(crate::model::ModelErrorHint::ContentRefused))
        }
    }
    let tools = ToolRegistry::new();
    let project = Project::new(".");
    let mut model = RefusalModel;
    let err = Run::new(&mut model, &tools, &AllowAll, &project)
        .execute("hi", &mut Vec::new())
        .expect_err("refusal must fail the run");
    assert_eq!(err.model_kind, Some(ModelErrorKind::ContentRefused));
    assert_eq!(
        err.model_hint,
        Some(crate::model::ModelErrorHint::ContentRefused)
    );
}

/// PR-12 判别：故障转移目标需要切换前压缩时，成功压缩后继续切走；压缩无进展时中止并给出
/// `PreSwitchCompactionFailed` 提示且不发 `ModelFailover` 事件。
#[test]
fn failover_pre_switch_compaction_succeeds_or_surfaces_hint_on_failure() {
    struct CompactFailover {
        backup_calls: Arc<AtomicUsize>,
        window: u32,
        switched: bool,
    }
    impl ModelFailover for CompactFailover {
        fn select_initial(
            &mut self,
            _: Option<&str>,
            _: &[ModelItem],
            _: &[crate::ToolDefinition],
            _: &ModelOptions,
            _: &crate::tool::ToolAccessPolicy,
        ) -> Option<FailoverTarget> {
            None
        }
        fn failover_on_error(
            &mut self,
            _: &ModelError,
            delivered: bool,
            _: Option<&str>,
            _: &[ModelItem],
            _: &[crate::ToolDefinition],
            _: &ModelOptions,
            _: &crate::tool::ToolAccessPolicy,
        ) -> Option<FailoverTarget> {
            if delivered || self.switched {
                return None;
            }
            self.switched = true;
            let mut target = make_target("primary", "narrow", "server", None, self.backup_calls.clone());
            target.config.model = "narrow".into();
            target.config.max_context_tokens = Some(self.window);
            target.config.output_limit = Some(512);
            target.needs_pre_switch_compaction = true;
            Some(target)
        }
        fn record_success(&mut self) {}
        fn record_cancelled(&mut self) {}
    }

    let tools = ToolRegistry::new();
    let project = Project::new(".");

    // 场景 1：压缩成功且压缩后能装入目标窗口 → 切往 narrow 并返回成功。
    let backup_calls = Arc::new(AtomicUsize::new(0));
    let recover_calls = Arc::new(AtomicUsize::new(0));
    let mut model = FixedModel {
        id: "primary",
        fail: Some(ModelErrorKind::Server),
        emit_delta: false,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let mut events = Vec::new();
    let ok = Run::new(&mut model, &tools, &AllowAll, &project)
        .with_context_manager(Some(Box::new(Maintenance {
            calls: recover_calls.clone(),
            progress: true,
        })))
        .with_failover(Some(Box::new(CompactFailover {
            backup_calls: backup_calls.clone(),
            window: 8_192,
            switched: false,
        })))
        .execute_with_items(
            vec![
                ModelItem::user_text("history ".repeat(2000)),
                ModelItem::user_text("keep"),
            ],
            crate::message::MessageContent::text("keep"),
            None,
            &mut events,
        )
        .expect("pre-switch compaction should allow failover");
    assert_eq!(ok.text, "backup ok");
    assert_eq!(recover_calls.load(Ordering::SeqCst), 1);
    assert_eq!(backup_calls.load(Ordering::SeqCst), 1);
    assert!(events.iter().any(|e| matches!(e, RunEvent::ModelFailover { to_model, .. } if to_model == "narrow")));

    // 场景 2：压缩无进展 → 不切换模型、不发 ModelFailover，返回 PreSwitchCompactionFailed。
    let backup_calls_fail = Arc::new(AtomicUsize::new(0));
    let recover_calls_fail = Arc::new(AtomicUsize::new(0));
    let mut model_fail = FixedModel {
        id: "primary",
        fail: Some(ModelErrorKind::Server),
        emit_delta: false,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let mut fail_events = Vec::new();
    let err = Run::new(&mut model_fail, &tools, &AllowAll, &project)
        .with_context_manager(Some(Box::new(Maintenance {
            calls: recover_calls_fail.clone(),
            progress: false,
        })))
        .with_failover(Some(Box::new(CompactFailover {
            backup_calls: backup_calls_fail.clone(),
            window: 8_192,
            switched: false,
        })))
        .execute_with_items(
            vec![
                ModelItem::user_text("history ".repeat(2000)),
                ModelItem::user_text("keep"),
            ],
            crate::message::MessageContent::text("keep"),
            None,
            &mut fail_events,
        )
        .expect_err("failed pre-switch compaction must fail run");
    assert_eq!(recover_calls_fail.load(Ordering::SeqCst), 1);
    assert_eq!(backup_calls_fail.load(Ordering::SeqCst), 0);
    assert_eq!(err.model_kind, Some(ModelErrorKind::ContextCapacity));
    assert_eq!(
        err.model_hint,
        Some(crate::model::ModelErrorHint::PreSwitchCompactionFailed)
    );
    assert!(!fail_events.iter().any(|e| matches!(e, RunEvent::ModelFailover { .. })));
}
