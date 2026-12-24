use super::*;
use crate::application::BootstrapApplication;
use crate::event::RunEvent;
use crate::goal::{GoalAcceptance, GoalLimits, HandoffSettings};
use crate::model::{
    FinishReason, Modality, ModelCapabilities, ModelConfig, ModelError, ModelErrorKind,
    ModelResponse,
};
use crate::project::Project;
use crate::session::catalog;
use crate::session::event::SessionEvent;
use crate::session::key::{ProjectKey, SessionKey};
use crate::session::persistence::{JsonlBackend, JsonlCompression};
use crate::session::projection::{CheckpointIdentity, ProjectionRegistry};
use crate::session::replay::{ReplayAdapter, ReplayEvent};
use crate::test_support::{
    CountingApprover, TestBehavior, TestModelScript, TestProviderPlugin, configure_test_model,
    roots,
};
use serde_json::json;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, mpsc};

fn sample_key(model: &str, secret: &str) -> RouteKey {
    let config = ModelConfig {
        model: model.into(),
        endpoint: "https://api.example.com/v1/".into(),
        ..ModelConfig::default()
    };
    let mut creds = ProviderCredentials::for_protocol(config.protocol);
    creds.set_value(0, secret.into());
    RouteKey::from_route(&config, &creds)
}

fn vision_caps() -> ModelCapabilities {
    ModelCapabilities {
        input_modalities: vec![Modality::Text, Modality::Image],
        tool_result_modalities: vec![Modality::Text, Modality::Image],
        image_input_verified: true,
        ..ModelCapabilities::default()
    }
}

fn load_session_events(storage: &std::path::Path, id: &str) -> Vec<SessionEvent> {
    let backend = JsonlBackend::new(storage.join("sessions"), JsonlCompression::Zstd, false);
    let header = backend
        .list_headers()
        .unwrap()
        .into_iter()
        .find(|header| header.id.as_str() == id)
        .unwrap();
    let key = SessionKey {
        project: ProjectKey::from_cwd(header.cwd.as_ref().unwrap()),
        id: header.id,
    };
    backend.load(&key, false).unwrap().events
}

#[test]
fn legacy_handoff_settings_defaults_to_goal_only() {
    let parsed: HandoffSettings = serde_json::from_value(json!({
        "profiles": ["backup"],
        "threshold": 15,
        "note": "keep going"
    }))
    .unwrap();
    assert!(parsed.use_for_goal);
    assert!(!parsed.use_for_failover);

    let unknown = serde_json::from_value::<HandoffSettings>(json!({
        "profiles": ["backup"],
        "threshold": 15,
        "unexpected": true
    }));
    assert!(unknown.is_err());
}

#[test]
fn error_whitelist_rejects_non_failover_errors() {
    for kind in [
        ModelErrorKind::Transport,
        ModelErrorKind::Server,
        ModelErrorKind::RateLimited,
        ModelErrorKind::QuotaExhausted,
    ] {
        assert!(is_failover_error(kind), "{kind:?} should fail over");
    }
    for kind in [
        ModelErrorKind::Authentication,
        ModelErrorKind::Client,
        ModelErrorKind::ContextCapacity,
        ModelErrorKind::ImageCapacity,
        ModelErrorKind::Decode,
        ModelErrorKind::Request,
        ModelErrorKind::Cancelled,
        ModelErrorKind::Other,
    ] {
        assert!(!is_failover_error(kind), "{kind:?} must not fail over");
    }
}

#[test]
fn route_key_hashes_credentials_without_plaintext() {
    let a = sample_key("m1", "sk-secret-alpha-12345");
    let b = sample_key("m1", "sk-secret-beta-67890");
    assert_ne!(a, b);
    let debug = format!("{a:?}");
    assert!(!debug.contains("sk-secret-alpha-12345"));
    assert!(debug.contains("https://api.example.com/v1"));
}

#[test]
fn circuit_breaker_transitions_half_open_single_flight_cancel_and_backoff() {
    let breaker = ModelCircuitBreaker::default();
    let key = sample_key("primary", "k");
    let t0 = Instant::now();

    assert_eq!(
        breaker.allow(&key, t0),
        AllowDecision::Allowed {
            half_open_probe: false
        }
    );
    // 第一次失败不熔断；第二次连续失败进入 Open 60s。
    breaker.record_failure(&key, None, t0);
    assert_eq!(
        breaker.allow(&key, t0),
        AllowDecision::Allowed {
            half_open_probe: false
        }
    );
    breaker.record_failure(&key, None, t0);
    match breaker.allow(&key, t0 + Duration::from_secs(10)) {
        AllowDecision::Open { retry_in } => assert_eq!(retry_in, Duration::from_secs(50)),
        other => panic!("expected Open, got {other:?}"),
    }
    // 冷却到期进入 HalfOpen 单飞探测。
    let t1 = t0 + Duration::from_secs(60);
    assert_eq!(
        breaker.allow(&key, t1),
        AllowDecision::Allowed {
            half_open_probe: true
        }
    );
    assert!(matches!(
        breaker.allow(&key, t1),
        AllowDecision::Open { .. }
    ));
    // 取消只释放探测权，不计入失败。
    breaker.record_cancelled(&key, t1);
    assert_eq!(
        breaker.allow(&key, t1),
        AllowDecision::Allowed {
            half_open_probe: true
        }
    );
    // 探测失败重新 Open，退避翻倍至 120s。
    breaker.record_failure(&key, None, t1);
    match breaker.allow(&key, t1 + Duration::from_secs(1)) {
        AllowDecision::Open { retry_in } => assert_eq!(retry_in, Duration::from_secs(119)),
        other => panic!("expected doubled Open, got {other:?}"),
    }
    // Retry-After 钳制在 15s..=300s。
    let t2 = t1 + Duration::from_secs(120);
    assert_eq!(
        breaker.allow(&key, t2),
        AllowDecision::Allowed {
            half_open_probe: true
        }
    );
    breaker.record_failure(&key, Some(Duration::from_secs(3)), t2);
    match breaker.allow(&key, t2) {
        AllowDecision::Open { retry_in } => assert_eq!(retry_in, Duration::from_secs(15)),
        other => panic!("expected clamped min cooldown, got {other:?}"),
    }
    // 探测成功回到 Closed 并清零计数。
    let t3 = t2 + Duration::from_secs(15);
    assert_eq!(
        breaker.allow(&key, t3),
        AllowDecision::Allowed {
            half_open_probe: true
        }
    );
    breaker.record_success(&key, t3);
    breaker.record_failure(&key, None, t3);
    assert_eq!(
        breaker.allow(&key, t3),
        AllowDecision::Allowed {
            half_open_probe: false
        }
    );
}

#[test]
fn circuit_breaker_evicts_oldest_idle_entry_at_cap() {
    let breaker = ModelCircuitBreaker::default();
    let base = Instant::now();
    for i in 0..=MAX_CIRCUIT_ENTRIES {
        let key = sample_key(&format!("m{i}"), "k");
        breaker.record_failure(&key, None, base + Duration::from_secs(i as u64));
    }
    let map = breaker.inner.lock().unwrap();
    assert_eq!(map.len(), MAX_CIRCUIT_ENTRIES);
    assert!(!map.contains_key(&sample_key("m0", "k")));
    assert!(map.contains_key(&sample_key(&format!("m{MAX_CIRCUIT_ENTRIES}"), "k")));
}

#[test]
fn model_failover_event_passes_all_four_gates() {
    assert!(catalog::is_known_type("clat/model-failover"));
    let payload = json!({
        "version": 1,
        "turn": 2,
        "fromModel": "primary",
        "toModel": "backup",
        "reasonKind": "server",
        "attempt": 1,
        "skipped": [{"model": "text-only", "reason": "image-unsupported"}],
    });
    let mut ev = SessionEvent::new("clat/model-failover", 4, 100, payload);
    ev.ignorable = Some(true);
    let spec = catalog::event_spec("clat/model-failover").unwrap();
    assert!(spec.validate(&ev, 4).is_ok());

    // 非 ignorable、非法 reasonKind、超长模型名均须被拒绝。
    let mut required = ev.clone();
    required.ignorable = None;
    assert!(spec.validate(&required, 4).is_err());
    let mut bad_reason = ev.clone();
    bad_reason.data["reasonKind"] = json!("mystery");
    assert!(spec.validate(&bad_reason, 4).is_err());
    let mut long_name = ev.clone();
    long_name.data["fromModel"] = json!("a".repeat(300));
    assert!(spec.validate(&long_name, 4).is_err());

    // Projection fold + checkpoint/restore 一致性。
    let mut registry = ProjectionRegistry::clat();
    registry.fold_one(&ev).unwrap();
    let snap = registry.state_snapshot("modelFailover").unwrap();
    assert_eq!(snap["count"], 1);
    assert_eq!(snap["last"]["toModel"], "backup");
    let record = registry.checkpoint(
        CheckpointIdentity {
            created_at: 0,
            cwd: None,
        },
        1,
    );
    let mut restored = ProjectionRegistry::clat();
    restored.restore(&record, &[], 5).unwrap();
    assert_eq!(restored.state_snapshot("modelFailover").unwrap(), snap);

    // Live RunEvent -> wire -> parse 与 ReplayAdapter 回放一致。
    let live = RunEvent::ModelFailover {
        turn: 2,
        from_model: "primary".into(),
        to_model: "backup".into(),
        reason_kind: "server".into(),
        attempt: 1,
        skipped: vec![("text-only".into(), "image-unsupported".into())],
    };
    let line = crate::wire::envelope_line(&live);
    let parsed = crate::wire::parse_envelope_line(&line).unwrap();
    assert_eq!(parsed, crate::wire::WireEvent::Run(live));
    let replayed = ReplayAdapter::fold(&[ev]);
    assert_eq!(replayed.len(), 1);
    assert!(matches!(
        &replayed[0],
        ReplayEvent::ModelFailover {
            from_model,
            to_model,
            reason_kind,
            attempt: 1,
            skipped,
            ..
        } if from_model == "primary"
            && to_model == "backup"
            && reason_kind == "server"
            && skipped == &vec![("text-only".to_owned(), "image-unsupported".to_owned())]
    ));
}

struct FailoverScript {
    trace: Arc<Mutex<Vec<String>>>,
    fail_models: Vec<&'static str>,
    fail_kind: ModelErrorKind,
}

impl TestModelScript for FailoverScript {
    fn stream(
        &self,
        request: crate::ModelRequest<'_>,
        events: &mut dyn crate::ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        let prefix = request.options.request_prefix.as_deref().unwrap_or("");
        let model = ["deterministic", "text-only", "tiny", "backup"]
            .into_iter()
            .find(|name| prefix.contains(&format!(r#""id":"{name}""#)))
            .unwrap_or("unknown");
        self.trace.lock().unwrap().push(model.to_owned());
        if self.fail_models.contains(&model) {
            return Err(ModelError::with_kind(self.fail_kind, "upstream 503"));
        }
        let text = format!("answered by {model}");
        events.emit(crate::ModelEvent::TextDelta {
            delta: text.clone(),
        });
        Ok(ModelResponse {
            text,
            tool_calls: Vec::new(),
            finish_reason: FinishReason::Completed,
            usage: Some(crate::Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..crate::Usage::default()
            }),
            provider_response_id: None,
            provider_state: Vec::new(),
            reasoning: None,
        })
    }
}

fn setup_app(
    name: &str,
    script: Arc<FailoverScript>,
) -> (std::path::PathBuf, crate::TrustedProjectApplication) {
    let (storage, root) = roots(name);
    std::fs::create_dir_all(&root).unwrap();
    let app = BootstrapApplication::open(Project::new(&root), storage.clone())
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Scripted(script),
        }))
        .unwrap();
    configure_test_model(&app);
    (storage, app)
}

#[test]
fn failover_disabled_leaves_503_untouched_and_enabled_switches_without_duplicate_user() {
    for enabled in [false, true] {
        let trace = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(FailoverScript {
            trace: trace.clone(),
            fail_models: vec!["deterministic"],
            fail_kind: ModelErrorKind::Server,
        });
        let (storage, mut app) = setup_app(&format!("failover-toggle-{enabled}"), script);
        let (config, keys) = app.model_state().unwrap();
        let backup = ModelConfig {
            model: "backup".into(),
            ..config.clone()
        };
        app.save_model_profile("backup", &backup, &keys).unwrap();
        app.save_handoff_settings(Some(HandoffSettings {
            profiles: vec!["profile:backup".into()],
            threshold: 15,
            note: String::new(),
            use_for_goal: false,
            use_for_failover: enabled,
        }))
        .unwrap();

        let (completion, rx) = mpsc::channel();
        let handle = app
            .start_run(crate::ApplicationRunRequest {
                message: crate::message::PendingMessage::text("hello failover"),
                approver: Arc::new(CountingApprover(Arc::new(AtomicUsize::new(0)))),
                asker: None,
                events: Box::new(Vec::<RunEvent>::new()),
                completion,
            })
            .unwrap();
        let session_id = handle.session_id().unwrap().to_string();
        handle.join().unwrap();
        let outcome = rx.recv_timeout(crate::test_support::HANG).unwrap();
        assert_eq!(app.model_state().unwrap().0.model, "deterministic");
        app.close().unwrap();

        let events = load_session_events(&storage, &session_id);
        let user_count = events
            .iter()
            .filter(|e| e.event_type == "user/message")
            .count();
        let failover_events: Vec<_> = events
            .iter()
            .filter(|e| e.event_type == "clat/model-failover")
            .collect();
        let headers: Vec<_> = events
            .iter()
            .filter(|e| e.event_type == "request/header")
            .collect();
        if enabled {
            assert_eq!(outcome.unwrap().output, "answered by backup");
            assert_eq!(user_count, 1, "failover must never duplicate user/message");
            assert_eq!(failover_events.len(), 1);
            assert_eq!(failover_events[0].ignorable, Some(true));
            assert_eq!(failover_events[0].data["toModel"], "backup");
            assert!(headers.iter().any(|h| {
                h.data["reason"] == "change" && h.data["header"]["config"]["model"] == "backup"
            }));
        } else {
            assert!(outcome.is_err());
            assert!(failover_events.is_empty());
            assert!(!trace.lock().unwrap().iter().any(|m| m == "backup"));
        }
        crate::test_support::cleanup_tree(storage.parent().unwrap());
    }
}

#[test]
fn failover_skips_tiny_context_and_prevents_loops() {
    let trace = Arc::new(Mutex::new(Vec::new()));
    let script = Arc::new(FailoverScript {
        trace: trace.clone(),
        fail_models: vec!["deterministic", "backup"],
        fail_kind: ModelErrorKind::Server,
    });
    let (storage, mut app) = setup_app("failover-skip-and-loop", script);
    let (mut primary, keys) = app.model_state().unwrap();
    primary.capabilities = vision_caps();
    app.save_model_state(&primary, &keys).unwrap();
    let tiny = ModelConfig {
        model: "tiny".into(),
        max_context_tokens: Some(4),
        output_limit: Some(1),
        ..primary.clone()
    };
    let backup = ModelConfig {
        model: "backup".into(),
        ..primary.clone()
    };
    app.save_model_profile("tiny", &tiny, &keys).unwrap();
    app.save_model_profile("backup", &backup, &keys).unwrap();
    app.save_handoff_settings(Some(HandoffSettings {
        profiles: vec!["profile:tiny".into(), "profile:backup".into()],
        threshold: 15,
        note: String::new(),
        use_for_goal: false,
        use_for_failover: true,
    }))
    .unwrap();

    let (completion, rx) = mpsc::channel();
    let handle = app
        .start_run(crate::ApplicationRunRequest {
            message: crate::message::PendingMessage::text("x".repeat(64)),
            approver: Arc::new(CountingApprover(Arc::new(AtomicUsize::new(0)))),
            asker: None,
            events: Box::new(Vec::<RunEvent>::new()),
            completion,
        })
        .unwrap();
    handle.join().unwrap();
    assert!(rx.recv_timeout(crate::test_support::HANG).unwrap().is_err());
    // primary 失败 2 次 -> 跳过 tiny（容量不足）-> backup 失败 2 次 -> 停止（绝不回环 primary）。
    let calls = trace.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["deterministic", "deterministic", "backup", "backup"]
    );
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn goal_handoff_disabled_blocks_configuration_and_save_validates_allowance() {
    let trace = Arc::new(Mutex::new(Vec::new()));
    let script = Arc::new(FailoverScript {
        trace,
        fail_models: Vec::new(),
        fail_kind: ModelErrorKind::Server,
    });
    let (storage, app) = setup_app("failover-goal-disabled", script);
    let (config, keys) = app.model_state().unwrap();
    let backup = ModelConfig {
        model: "backup".into(),
        ..config
    };
    app.save_model_profile("backup", &backup, &keys).unwrap();
    let goal_only = HandoffSettings {
        profiles: vec!["profile:backup".into()],
        threshold: 15,
        note: String::new(),
        use_for_goal: true,
        use_for_failover: false,
    };
    // 测试离线模型无额度源：仅开 Goal 时须拒绝，开启故障转移时放行。
    assert!(app.save_handoff_settings(Some(goal_only.clone())).is_err());
    let failover_on = HandoffSettings {
        use_for_goal: false,
        use_for_failover: true,
        ..goal_only
    };
    assert!(app.save_handoff_settings(Some(failover_on.clone())).is_ok());

    let goal = app
        .goal_service()
        .unwrap()
        .create(
            "Ship it",
            GoalAcceptance::User,
            GoalLimits::default(),
            false,
        )
        .unwrap();
    assert!(
        app.workflow_configure_goal_handoff(
            &goal.state.id,
            goal.state.revision,
            Some(&failover_on)
        )
        .is_err()
    );
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn circuit_open_skips_primary_and_all_open_picks_shortest_cooldown() {
    let trace = Arc::new(Mutex::new(Vec::new()));
    let script = Arc::new(FailoverScript {
        trace: trace.clone(),
        fail_models: vec!["deterministic"],
        fail_kind: ModelErrorKind::Server,
    });
    let (storage, mut app) = setup_app("failover-circuit-preflight", script);
    let (config, keys) = app.model_state().unwrap();
    let backup = ModelConfig {
        model: "backup".into(),
        ..config.clone()
    };
    app.save_model_profile("backup", &backup, &keys).unwrap();
    app.save_handoff_settings(Some(HandoffSettings {
        profiles: vec!["profile:backup".into()],
        threshold: 15,
        note: String::new(),
        use_for_goal: false,
        use_for_failover: true,
    }))
    .unwrap();
    // 连续记录 2 次故障使主模型直接进入 Open 冷却。
    let primary_key = RouteKey::from_route(&config, &keys);
    let now = Instant::now();
    app.circuit_breaker.record_failure(&primary_key, None, now);
    app.circuit_breaker.record_failure(&primary_key, None, now);

    let (completion, rx) = mpsc::channel();
    let handle = app
        .start_run(crate::ApplicationRunRequest {
            message: crate::message::PendingMessage::text("preflight skip"),
            approver: Arc::new(CountingApprover(Arc::new(AtomicUsize::new(0)))),
            asker: None,
            events: Box::new(Vec::<RunEvent>::new()),
            completion,
        })
        .unwrap();
    handle.join().unwrap();
    assert_eq!(
        rx.recv_timeout(crate::test_support::HANG)
            .unwrap()
            .unwrap()
            .output,
        "answered by backup"
    );
    assert_eq!(trace.lock().unwrap().as_slice(), &["backup"]);
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn timeout_is_failover_eligible_and_maps_to_transport_reason() {
    assert!(is_failover_error(ModelErrorKind::Timeout));
    assert_eq!(failover_reason_code(ModelErrorKind::Timeout), "transport");
    assert!(!is_failover_error(ModelErrorKind::ContentRefused));
    assert!(!is_failover_error(ModelErrorKind::ContextCapacity));
}
