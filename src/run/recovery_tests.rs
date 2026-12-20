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
fn configured_window_provider_overflow_is_reported_without_probe_or_retry() {
    // A context error is not permission to change the user-selected window.
    assert_eq!(
        journey(false, true, ModelErrorKind::ContextCapacity),
        (false, 1, 0)
    );
    assert_eq!(
        journey(false, false, ModelErrorKind::ContextCapacity),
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
