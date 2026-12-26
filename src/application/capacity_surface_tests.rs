use super::*;
use crate::Project;
use crate::test_support::{TestBehavior, TestProviderPlugin, roots};
use std::sync::Arc;

fn mount(
    project: &Project,
    storage_root: &std::path::Path,
    behavior: TestBehavior,
) -> TrustedProjectApplication {
    BootstrapApplication::open(project.clone(), storage_root.to_path_buf())
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
        .unwrap()
}

#[test]
fn context_capacity_surfaces_follow_active_model_and_membership_immediately() {
    let (storage_root, project_root) = roots("context-capacity-surfaces");
    std::fs::create_dir_all(&project_root).unwrap();
    let project = Project::new(&project_root);
    let application = mount(&project, &storage_root, TestBehavior::Success);

    let assert_window = |expected: Option<u32>| {
        let host = application.workbench_snapshot().unwrap();
        assert_eq!(host.model.max_context_tokens, expected);
        let stats = application.conversation_stats().unwrap();
        assert_eq!(
            stats["context"]["capacity"],
            serde_json::to_value(expected).unwrap(),
            "composer popover must read the current Host model window"
        );
        let expected_threshold =
            crate::model::ContextBudget::resolve(&application.model_state().unwrap().0)
                .ok()
                .flatten()
                .map(|b| b.threshold);
        assert_eq!(
            stats["context"]["compaction_threshold"],
            serde_json::to_value(expected_threshold).unwrap(),
            "conversation.stats must publish the authoritative compaction threshold for UI ring tinting"
        );
    };

    application
        .select_model_preset("k3.1-pro", Some("kimi-test-key".into()), None)
        .unwrap();
    assert_window(Some(262_144));
    application.set_kimi_tier("pro").unwrap();
    assert_window(Some(1_048_576));
    application.set_kimi_tier("plus").unwrap();
    assert_window(Some(262_144));

    application
        .select_model_preset("opencode-grok-4.7", Some("grok-test-key".into()), None)
        .unwrap();
    assert_window(Some(500_000));
    let (mut config, credentials) = application.model_state().unwrap();
    config.max_context_tokens = Some(131_072);
    config.overrides.max_context_tokens = crate::Override::Set(131_072);
    config.overrides_version = Some(1);
    application.save_model_state(&config, &credentials).unwrap();
    assert_window(Some(131_072));

    // Explicitly clearing the window does not resurrect preset defaults.
    config.max_context_tokens = None;
    config.overrides.max_context_tokens = crate::Override::Clear;
    application.save_model_state(&config, &credentials).unwrap();
    assert_window(None);

    application
        .select_model_preset("k3.1-pro", None, None)
        .unwrap();
    assert_window(Some(262_144));

    application.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

struct MixedCacheUsageScript(std::sync::atomic::AtomicUsize);

impl crate::test_support::TestModelScript for MixedCacheUsageScript {
    fn stream(
        &self,
        _request: crate::ModelRequest<'_>,
        events: &mut dyn crate::model::ModelEventSink,
    ) -> Result<crate::ModelResponse, crate::ModelError> {
        let step = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let usage = if step == 0 {
            crate::Usage {
                input_tokens: 4_000,
                output_tokens: 100,
                cached_input_tokens: None,
                reasoning_tokens: None,
            }
        } else {
            crate::Usage {
                input_tokens: 1_000,
                output_tokens: 80,
                cached_input_tokens: Some(750),
                reasoning_tokens: None,
            }
        };
        events.emit(crate::ModelEvent::Usage(usage.clone()));
        let mut response = crate::test_support::response("ok", crate::FinishReason::Completed);
        response.usage = Some(usage);
        Ok(response)
    }
}

#[test]
fn conversation_stats_scopes_last_request_and_cache_rate_denominator_by_route() {
    let (storage_root, project_root) = roots("stats-route-cache-denominator");
    std::fs::create_dir_all(&project_root).unwrap();
    let project = Project::new(&project_root);
    let script = Arc::new(MixedCacheUsageScript(std::sync::atomic::AtomicUsize::new(
        0,
    )));
    let mut app = mount(&project, &storage_root, TestBehavior::Scripted(script));
    crate::test_support::configure_test_model(&app);
    app.edit_utility_settings(crate::application::UtilitySettingsEdit {
        naming_enabled: false,
        summary_enabled: Some(false),
        suggestions_enabled: false,
        automatic_followups: false,
        steer_reception_enabled: None,
        profile: None,
    })
    .unwrap();

    let run_once = |app: &mut TrustedProjectApplication, text: &str| {
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = app
            .start_run(ApplicationRunRequest {
                message: crate::message::PendingMessage::text(text),
                approver: Arc::new(crate::test_support::CountingApprover(Arc::new(
                    std::sync::atomic::AtomicUsize::new(0),
                ))),
                asker: None,
                events: Box::new(crate::test_support::SharedEvents(Arc::new(
                    std::sync::Mutex::new(Vec::new()),
                ))),
                completion: tx,
            })
            .unwrap();
        handle.join().unwrap();
        rx.recv_timeout(crate::test_support::HANG)
            .expect("run must publish a completion receipt")
            .unwrap();
    };

    run_once(&mut app, "first turn without cache reporting");
    run_once(&mut app, "second turn with 75% cache hit");

    let stats = app.conversation_stats().unwrap();
    assert_eq!(stats["route"]["input_tokens"], 5_000);
    assert_eq!(stats["route"]["cached_input_tokens"], 750);
    assert_eq!(
        stats["route"]["cache_rate_input_tokens"], 1_000,
        "cache hit denominator must exclude requests where cached_input_tokens was None"
    );
    assert_eq!(stats["last_request"]["input_tokens"], 1_000);
    assert_eq!(stats["last_request"]["cached_input_tokens"], 750);
    assert_eq!(stats["last_request"]["model"], "deterministic");
    assert_eq!(stats["session"]["input_tokens"], 5_000);
    assert_eq!(stats["session"]["cache_rate_input_tokens"], 1_000);

    // 方案 A：切换到尚未跑过的新模型后，route 严格为 null，
    // 但 last_request（附原模型名）与 session（全会话累计）仍保留可见，不出现大片空白。
    let (original_config, original_creds) = app.model_state().unwrap();
    let mut switched = original_config.clone();
    switched.model = "other-switched-model".into();
    app.save_model_state(&switched, &original_creds).unwrap();
    let switched_stats = app.conversation_stats().unwrap();
    assert!(switched_stats["route"].is_null());
    assert_eq!(switched_stats["last_request"]["input_tokens"], 1_000);
    assert_eq!(switched_stats["last_request"]["model"], "deterministic");
    assert_eq!(switched_stats["session"]["input_tokens"], 5_000);
    assert_eq!(switched_stats["session"]["cache_rate_input_tokens"], 1_000);

    // 切回原路由后统计完整恢复。
    app.save_model_state(&original_config, &original_creds)
        .unwrap();
    let restored_stats = app.conversation_stats().unwrap();
    assert_eq!(restored_stats["last_request"]["cached_input_tokens"], 750);
    assert_eq!(restored_stats["route"]["cache_rate_input_tokens"], 1_000);

    app.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}
