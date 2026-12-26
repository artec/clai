use super::*;
use crate::CommandOutcome;
use crate::model::ModelItem;
use crate::session::key::{ProjectKey, SessionKey};
use crate::session::persistence::{JsonlBackend, JsonlCompression};
use crate::test_support::{
    CountingApprover, SharedEvents, TestBehavior, TestModelScript, TestProviderPlugin,
    configure_test_model, roots,
};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, mpsc};

fn mount(
    project: &Project,
    storage_root: &std::path::Path,
    behavior: TestBehavior,
) -> TrustedProjectApplication {
    mount_result(project, storage_root, behavior).unwrap()
}

fn mount_result(
    project: &Project,
    storage_root: &std::path::Path,
    behavior: TestBehavior,
) -> Result<TrustedProjectApplication, ApplicationError> {
    BootstrapApplication::open(project.clone(), storage_root.to_path_buf())?
        .with_permission_modes()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
}

fn run_request(application: &mut TrustedProjectApplication, prompt: &str) -> ApplicationRunResult {
    run_request_with_attachments(application, prompt, Vec::new())
}

fn run_request_with_attachments(
    application: &mut TrustedProjectApplication,
    prompt: &str,
    attachments: Vec<std::path::PathBuf>,
) -> ApplicationRunResult {
    let (completion, receiver) = mpsc::channel();
    let handle = application
        .start_run(ApplicationRunRequest {
            message: crate::message::PendingMessage::from_front_end(prompt, None, attachments),
            approver: Arc::new(CountingApprover(Arc::new(AtomicUsize::new(0)))),
            asker: None,
            events: Box::new(SharedEvents(Arc::new(Mutex::new(Vec::new())))),
            completion,
        })
        .expect("start run");
    handle.join().expect("join run");
    receiver.recv().expect("run result")
}

struct LargeMeasuredInput;

impl TestModelScript for LargeMeasuredInput {
    fn stream(
        &self,
        _: crate::ModelRequest<'_>,
        events: &mut dyn crate::model::ModelEventSink,
    ) -> Result<crate::ModelResponse, crate::ModelError> {
        let mut response = crate::test_support::response("done", crate::FinishReason::Completed);
        let usage = crate::Usage {
            input_tokens: 680_765,
            output_tokens: 3,
            ..Default::default()
        };
        events.emit(crate::ModelEvent::Usage(usage.clone()));
        response.usage = Some(usage);
        Ok(response)
    }
}

#[test]
fn context_calibration_survives_reopening_the_same_session() {
    let (storage, root) = roots("context-calibration-reopen");
    std::fs::create_dir_all(&root).unwrap();
    let project = Project::new(&root);
    let mut app = mount(
        &project,
        &storage,
        TestBehavior::Scripted(Arc::new(LargeMeasuredInput)),
    );
    crate::test_support::configure_test_model_with_budget(&app, 1_000_000);
    app.edit_utility_settings(crate::application::UtilitySettingsEdit {
        naming_enabled: false,
        summary_enabled: Some(false),
        suggestions_enabled: false,
        automatic_followups: false,
        steer_reception_enabled: None,
        profile: None,
    })
    .unwrap();
    run_request(&mut app, "Keep the same history across a Host restart.").unwrap();
    let live = app.context_snapshot().unwrap();
    assert!(live.input_estimate >= 680_000, "{live:?}");
    assert!(live.input_calibrated);
    let session = app.current_session_id().unwrap();
    app.close().unwrap();

    let app = crate::test_support::reopen_after_close(|| {
        mount_result(&project, &storage, TestBehavior::Panic)
    });
    assert_eq!(app.current_session_id(), Some(session));
    let restored = app.context_snapshot().unwrap();
    assert_eq!(restored.input_estimate, live.input_estimate);
    assert!(restored.input_calibrated);

    let (mut config, credentials) = app.model_state().unwrap();
    config.endpoint = "https://other-context-calibration-route.invalid".into();
    app.save_model_state(&config, &credentials).unwrap();
    let stats = app.conversation_stats().unwrap();
    assert_eq!(stats["context"]["calibrated"], false);
    assert_eq!(stats["last_request"]["input_tokens"], 680_765);
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn context_reports_normalized_image_count_bytes_tokens_and_survives_cold_replay() {
    let (storage_root, project_root) = roots("context-images");
    std::fs::create_dir_all(&project_root).unwrap();
    let source = project_root.join("source.png");
    let canvas = image::RgbImage::from_pixel(8, 6, image::Rgb([20, 120, 220]));
    image::DynamicImage::ImageRgb8(canvas)
        .save_with_format(&source, image::ImageFormat::Png)
        .unwrap();

    let project = Project::new(&project_root);
    let mut application = mount(&project, &storage_root, TestBehavior::Success);
    configure_test_model(&application);
    run_request_with_attachments(&mut application, "inspect the attached image", vec![source])
        .expect("image run");

    let live = application.context_snapshot().unwrap();
    assert_estimate_identity(&live);
    assert_eq!(live.image_count, 1);
    assert_eq!(live.image_original_count, 1);
    assert_eq!(live.image_offloaded_count, 0);
    assert!(live.image_bytes > 0, "normalized blob bytes are visible");
    assert_eq!(live.image_token_estimate, (100 + 350) * 2);
    assert_eq!(live.image_token_safety_factor, 2);
    assert!(live.history_estimate >= live.image_token_estimate);
    let expected = (
        live.image_count,
        live.image_original_count,
        live.image_offloaded_count,
        live.image_bytes,
        live.image_token_estimate,
        live.image_token_safety_factor,
    );

    application.close().unwrap();
    let application = crate::test_support::reopen_after_close(|| {
        mount_result(&project, &storage_root, TestBehavior::Panic)
    });
    let cold = application.context_snapshot().unwrap();
    assert_estimate_identity(&cold);
    assert_eq!(
        (
            cold.image_count,
            cold.image_original_count,
            cold.image_offloaded_count,
            cold.image_bytes,
            cold.image_token_estimate,
            cold.image_token_safety_factor,
        ),
        expected,
        "cold replay resolves the same normalized image identity and budget"
    );
    application.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

#[test]
fn context_is_read_only_and_preserves_images_across_cold_replay() {
    let (storage_root, project_root) = roots("context-image-offload");
    std::fs::create_dir_all(&project_root).unwrap();
    let source = project_root.join("source.png");
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        512,
        512,
        image::Rgb([40, 160, 80]),
    ))
    .save_with_format(&source, image::ImageFormat::Png)
    .unwrap();

    let project = Project::new(&project_root);
    let mut application = mount(&project, &storage_root, TestBehavior::Success);
    configure_test_model(&application);
    for turn in 0..5 {
        run_request_with_attachments(
            &mut application,
            &format!("inspect retained image {turn}"),
            vec![source.clone()],
        )
        .expect("image run");
    }

    let unbounded = application.context_snapshot().unwrap();
    assert_eq!(unbounded.image_count, 5);
    let output_limit = 256u64;
    let pressure_quantum = 1_024u64;
    // Pick the largest quantized pressure line still below the current
    // request. The shared projector must therefore omit at least one old
    // image while keeping the newest user turn protected.
    let quantized_pressure = unbounded
        .input_estimate
        .saturating_add(output_limit)
        .saturating_sub(1)
        / pressure_quantum
        * pressure_quantum;
    assert!(quantized_pressure >= pressure_quantum);
    let max_context_tokens = u32::try_from(quantized_pressure * 10 / 8).unwrap();
    let (mut config, credentials) = application.model_state().unwrap();
    config.output_limit = Some(output_limit as u32);
    config.max_context_tokens = Some(max_context_tokens);
    config.overrides.output_limit = crate::Override::Set(output_limit as u32);
    config.overrides.max_context_tokens = crate::Override::Set(max_context_tokens);
    config.overrides_version = Some(1);
    application
        .save_model_state(&config, &credentials)
        .expect("save bounded projection config");

    let live = application.context_snapshot().unwrap();
    assert_estimate_identity(&live);
    assert_eq!(live.image_original_count, 5);
    assert_eq!(
        live.image_count, 5,
        "read-only inspection cannot silently offload images"
    );
    assert_eq!(live.image_offloaded_count, 0);
    assert_eq!(live.input_estimate, unbounded.input_estimate);
    let expected = (
        live.input_estimate,
        live.history_estimate,
        live.image_count,
        live.image_original_count,
        live.image_offloaded_count,
        live.image_bytes,
        live.image_token_estimate,
    );

    application.close().unwrap();
    let application = crate::test_support::reopen_after_close(|| {
        mount_result(&project, &storage_root, TestBehavior::Panic)
    });
    let cold = application.context_snapshot().unwrap();
    assert_eq!(
        (
            cold.input_estimate,
            cold.history_estimate,
            cold.image_count,
            cold.image_original_count,
            cold.image_offloaded_count,
            cold.image_bytes,
            cold.image_token_estimate,
        ),
        expected,
        "cold replay must reproduce the exact provider-facing projection"
    );
    application.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

fn durable_event_count(storage_root: &std::path::Path, id: &crate::SessionId) -> usize {
    let backend = JsonlBackend::new(storage_root.join("sessions"), JsonlCompression::Zstd, false);
    let header = backend
        .list_headers()
        .unwrap()
        .into_iter()
        .find(|header| &header.id == id)
        .expect("session header");
    let key = SessionKey {
        project: ProjectKey::from_cwd(&header.cwd.expect("header cwd")),
        id: header.id,
    };
    backend.load(&key, false).unwrap().events.len()
}

fn assert_estimate_identity(snapshot: &ContextEstimateSnapshot) {
    let parts = snapshot
        .base_prompt_estimate
        .saturating_add(snapshot.project_instructions_estimate)
        .saturating_add(snapshot.runtime_context_estimate)
        .saturating_add(snapshot.invoked_skill_estimate)
        .saturating_add(snapshot.plan_policy_estimate)
        .saturating_add(snapshot.skill_catalog_estimate)
        .saturating_add(snapshot.task_policy_estimate)
        .saturating_add(snapshot.goal_policy_estimate)
        .saturating_add(snapshot.tool_schemas_estimate)
        .saturating_add(snapshot.history_estimate);
    assert_eq!(parts, snapshot.input_estimate);
    assert_eq!(
        snapshot
            .input_estimate
            .saturating_add(snapshot.output_reserve_estimate),
        snapshot.total_estimate
    );
    assert_eq!(snapshot.unit, "tokens");
    assert!(snapshot.estimator.contains("estimate_request_tokens"));
}

#[test]
fn context_stats_remain_numeric_when_text_history_exceeds_the_budget() {
    let (storage, root) = roots("context-over-budget-stats");
    std::fs::create_dir_all(&root).unwrap();
    let mut app = mount(&Project::new(&root), &storage, TestBehavior::Success);
    configure_test_model(&app);
    // Inspection must not write; unrelated automatic titles are separate writers.
    app.title_worker.as_mut().unwrap().shutdown().unwrap();
    for _ in 0..5 {
        run_request(&mut app, &"retained history ".repeat(240)).unwrap();
    }
    let (mut config, credentials) = app.model_state().unwrap();
    config.max_context_tokens = Some(4096);
    config.output_limit = Some(256);
    config.overrides.max_context_tokens = crate::Override::Set(4096);
    config.overrides.output_limit = crate::Override::Set(256);
    config.overrides_version = Some(1);
    app.save_model_state(&config, &credentials).unwrap();
    let before = app.committed_seq();
    let stats = app.conversation_stats().unwrap();
    let snapshot = app.context_snapshot();
    let after = app.committed_seq();
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());

    let used = stats["context"]["used"]
        .as_u64()
        .expect("over-budget usage must remain measurable");
    assert!(used > 4096);
    assert_eq!(stats["context"]["capacity"], 4096);
    assert_eq!(snapshot.unwrap().input_estimate, used);
    assert_eq!(before, after, "inspection must not mutate session history");
}

#[test]
fn context_estimate_is_additive_and_plan_skills_and_tool_view_are_live() {
    let (storage_root, project_root) = roots("context-components");
    std::fs::create_dir_all(&storage_root).unwrap();
    std::fs::create_dir_all(project_root.join("src")).unwrap();
    std::fs::write(
        project_root.join("AGENTS.md"),
        "Project context instructions.\n",
    )
    .unwrap();
    std::fs::write(
        project_root.join("src/lib.rs"),
        "pub fn answer() -> i32 { 42 }\n",
    )
    .unwrap();
    std::fs::write(
        storage_root.join("lsp.json"),
        r#"{"version":1,"servers":{"rust":{"command":"definitely-not-a-real-context-lsp","args":[],"extensions":{".rs":"rust"}}}}"#,
    )
    .unwrap();

    let project = Project::new(&project_root);
    let mut application = mount(&project, &storage_root, TestBehavior::Panic);
    let baseline = application.context_snapshot().unwrap();
    assert_estimate_identity(&baseline);
    assert!(baseline.project_instructions_estimate > 0);
    assert!(application.tools.get("lsp").is_some());
    assert!(
        baseline.tool_names.iter().any(|name| name == "lsp"),
        "a registered lsp tool is part of the resident schema"
    );
    assert_eq!(baseline.plan_policy_estimate, 0);
    assert_eq!(baseline.goal_policy_estimate, 0);

    let good = project_root.join(".clat/skills/context-probe");
    std::fs::create_dir_all(&good).unwrap();
    std::fs::write(
        good.join("SKILL.md"),
        "---\nname: context-probe\ndescription: Context estimate fixture.\n---\nUse this fixture for context inspection.\n",
    )
    .unwrap();
    let bad = project_root.join(".clat/skills/bad-probe");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(
        bad.join("SKILL.md"),
        "---\nname: Bad Name\ndescription: malformed fixture\n---\ninvalid\n",
    )
    .unwrap();

    let with_skills = application.context_snapshot().unwrap();
    assert_estimate_identity(&with_skills);
    assert!(
        with_skills
            .skill_names
            .contains(&"context-probe".to_owned())
    );
    assert!(with_skills.skill_catalog_estimate > baseline.skill_catalog_estimate);
    assert!(!with_skills.skill_diagnostics.is_empty());

    application.set_plan_mode(true).unwrap();
    let in_plan = application.context_snapshot().unwrap();
    assert_estimate_identity(&in_plan);
    assert!(in_plan.plan_policy_estimate > 0);
    assert!(!in_plan.tool_names.contains(&"lsp".to_owned()));
    assert!(in_plan.tool_schemas_estimate < with_skills.tool_schemas_estimate);
    // Layer estimates are differences of rounded cumulative totals. Changing
    // the preceding plan text can move the same catalog by one token.
    assert_eq!(in_plan.skill_names, with_skills.skill_names);
    assert!(
        in_plan
            .skill_catalog_estimate
            .abs_diff(with_skills.skill_catalog_estimate)
            <= 1
    );

    application
        .goal_create(
            "explain goal context",
            crate::goal::GoalAcceptance::User,
            crate::goal::GoalLimits::default(),
            false,
        )
        .unwrap();
    let with_goal = application.context_snapshot().unwrap();
    assert_estimate_identity(&with_goal);
    assert!(with_goal.goal_policy_estimate > 0);

    application.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

#[test]
fn development_git_commit_instructions_stay_out_of_chat_requests() {
    let (storage_root, project_root) = roots("context-git-commit-guidance");
    std::fs::create_dir_all(&project_root).unwrap();
    let script = Arc::new(ContextProbe::default());
    let mut application = mount(
        &Project::new(&project_root),
        &storage_root,
        TestBehavior::Scripted(script.clone()),
    );
    configure_test_model(&application);
    let dev = application.development().unwrap();
    let guidance = "Prefix the commit subject with RELEASE.";
    dev.request(
        "git.settings.set",
        serde_json::json!({"commitInstructions":guidance}),
        None,
    )
    .unwrap();
    run_request(&mut application, "Review my Git changes").unwrap();
    let captured = script.0.lock().unwrap();
    let [instructions] = captured.as_slice() else {
        panic!("expected one model request, got {}", captured.len());
    };
    assert!(!instructions.contains(guidance));

    application.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

#[test]
fn run_header_and_context_inspector_share_authoritative_instruction_layers() {
    let (storage_root, project_root) = roots("context-shared-layers");
    std::fs::create_dir_all(project_root.join(".clat/skills/shared-layer")).unwrap();
    std::fs::write(
        project_root.join("AGENTS.md"),
        "Shared project instruction.\n",
    )
    .unwrap();
    std::fs::write(
        project_root.join(".clat/skills/shared-layer/SKILL.md"),
        "---\nname: shared-layer\ndescription: Shared run context fixture.\n---\nApply shared-layer policy.\n",
    )
    .unwrap();

    let project = Project::new(&project_root);
    let mut application = mount(&project, &storage_root, TestBehavior::Panic);
    configure_test_model(&application);
    application.set_plan_mode(true).unwrap();
    application
        .goal_create(
            "preserve shared run context",
            crate::goal::GoalAcceptance::User,
            crate::goal::GoalLimits::default(),
            false,
        )
        .unwrap();
    application
        .subagent_service()
        .unwrap()
        .set_enabled(None, true)
        .unwrap();

    let (config, _) = application.model_state().unwrap();
    let instruction_snapshot = application.dynamic_instructions.snapshot().unwrap();
    let skills = application.skills_service().unwrap().snapshot().unwrap();
    let goal = application.goal.as_ref().unwrap().injection().unwrap();
    let context = application.run_context_snapshot(
        &config,
        skills,
        None,
        crate::memory::MemoryInjection::default(),
        (goal, None),
        application.freeze_prompts().unwrap(),
    );
    application
        .subagent_service()
        .unwrap()
        .set_enabled(None, false)
        .unwrap();
    let mut frozen_probe = context.clone();
    frozen_probe.tool_definitions = Vec::new().into();
    let frozen_header = application.request_header_data(&config, &frozen_probe, None);
    assert_eq!(frozen_header.header["subagents"]["enabled"], true);
    assert!(frozen_header.header.get("tools").is_none());
    application
        .subagent_service()
        .unwrap()
        .set_enabled(None, true)
        .unwrap();
    let mut header = application.request_header_data(&config, &context, None);
    context
        .runtime_context
        .snapshot(instruction_snapshot.clone())
        .apply(&mut header.header);

    assert_eq!(header.base_system, context.instructions.with_goal);
    assert_eq!(
        header.header["system"],
        serde_json::json!(context.instructions.with_goal)
    );
    assert!(
        header.header["clatRuntimeContext"]["text"]
            .as_str()
            .unwrap()
            .contains("Shared project instruction.")
    );
    assert!(
        !header.header["system"]
            .as_str()
            .unwrap()
            .contains("Shared project instruction.")
    );
    let snapshot = application.context_snapshot().unwrap();
    let estimate = |text: &str| {
        crate::model::estimate_request_tokens((!text.is_empty()).then_some(text), &[], &[])
    };
    let base = estimate(&context.instructions.base);
    let with_plan = estimate(&context.instructions.with_plan);
    let with_skills = estimate(&context.instructions.with_skills);
    let with_goal = estimate(&context.instructions.with_goal);
    let project_tokens = estimate(&instruction_snapshot.as_ref().unwrap().text);
    let runtime_snap = context
        .runtime_context
        .snapshot(instruction_snapshot.clone());
    let goal_tail_tokens = crate::ModelOptions {
        request_prefix: runtime_snap.request_prefix(),
        request_tail: runtime_snap.request_tail(context.ephemeral_tail(None, None).as_deref()),
        ..Default::default()
    }
    .request_overhead_tokens()
    .saturating_sub(
        crate::ModelOptions {
            request_prefix: runtime_snap.request_prefix(),
            request_tail: runtime_snap.request_tail(None),
            ..Default::default()
        }
        .request_overhead_tokens(),
    );
    assert!(
        context
            .goal_tail
            .as_deref()
            .is_some_and(|t| t.contains("revision="))
    );
    assert_eq!(snapshot.base_prompt_estimate, base);
    assert_eq!(snapshot.plan_policy_estimate, with_plan - base);
    assert_eq!(snapshot.skill_catalog_estimate, with_skills - with_plan);
    assert_eq!(
        snapshot.goal_policy_estimate,
        (with_goal - with_skills) + goal_tail_tokens
    );
    assert_eq!(snapshot.project_instructions_estimate, project_tokens);
    let header_tools = header.header["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let frozen_tools = context
        .tool_definitions
        .iter()
        .map(|tool| tool.name.clone())
        .collect::<Vec<_>>();
    assert_eq!(header_tools, frozen_tools);
    assert_eq!(snapshot.tool_names, header_tools);

    application.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

#[test]
fn runtime_snapshot_matches_sent_requests_and_reuses_unchanged_headers() {
    let (storage, root) = roots("runtime-request-witness");
    std::fs::create_dir_all(&root).unwrap();
    let rules = root.join("AGENTS.md");
    std::fs::write(&rules, "FIRST_PROJECT_RULE").unwrap();
    let probe = Arc::new(RuntimeRequestProbe {
        rules: rules.clone(),
        replacement: b"SECOND_PROJECT_RULE",
        requests: Mutex::new(Vec::new()),
    });
    let mut app = mount(
        &Project::new(&root),
        &storage,
        TestBehavior::Scripted(probe.clone()),
    );
    configure_test_model(&app);
    app.set_permission_mode(crate::PermissionMode::FullAccess)
        .unwrap();
    run_request(&mut app, "first task").unwrap();
    run_request(&mut app, "same runtime state").unwrap();
    app.set_permission_mode(crate::PermissionMode::ReadOnly)
        .unwrap();
    run_request(&mut app, "changed permission").unwrap();
    let requests = probe.requests.lock().unwrap();
    let [first, refreshed, identical, changed] = requests.as_slice() else {
        panic!("expected four model requests, got {}", requests.len());
    };
    assert!(first.prefix.contains("FIRST_PROJECT_RULE"));
    assert!(first.prefix.contains("danger-full-access"));
    assert!(refreshed.prefix.contains("SECOND_PROJECT_RULE"));
    assert!(!refreshed.prefix.contains("FIRST_PROJECT_RULE"));
    assert_eq!(refreshed.prefix, identical.prefix);
    assert!(changed.prefix.contains("read-only"));
    assert!(!changed.prefix.contains("danger-full-access"));
    assert_ne!(changed.prefix, identical.prefix);
    for next in &requests[1..] {
        assert_eq!(first.system, next.system);
        assert_eq!(first.tools, next.tools);
    }
    assert!(changed.items.starts_with(&identical.items));
    assert!(requests.iter().all(|request| {
        !request.system.contains("_PROJECT_RULE")
            && !request
                .tail
                .as_deref()
                .unwrap_or_default()
                .contains("_PROJECT_RULE")
    }));
    let expected = [first, refreshed, changed].map(|request| request.prefix.clone());
    drop(requests);
    app.close().unwrap();
    let backend = JsonlBackend::new(storage.join("sessions"), JsonlCompression::Zstd, false);
    let header = backend.list_headers().unwrap().pop().unwrap();
    let key = SessionKey {
        project: ProjectKey::from_cwd(&header.cwd.unwrap()),
        id: header.id,
    };
    let events = backend.load(&key, false).unwrap().events;
    let parse_runtime_snapshot = |text: &str, strip_memory: bool| {
        let (intro, body) = text.split_once("\n\n").unwrap();
        let mut parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        if strip_memory {
            parsed.as_object_mut().unwrap().remove("memory");
        }
        (intro.to_owned(), parsed)
    };
    let expected_parsed: Vec<_> = expected
        .iter()
        .map(|text| parse_runtime_snapshot(text, false))
        .collect();
    let actual = events
        .iter()
        .filter(|event| event.event_type == "request/header")
        .map(|event| {
            parse_runtime_snapshot(
                event.data["header"]["clatRuntimeContext"]["text"]
                    .as_str()
                    .unwrap(),
                true,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(actual, expected_parsed);
    assert!(
        events
            .iter()
            .all(|event| !event.data.to_string().contains("Host run context"))
    );
    let mut cold = crate::test_support::reopen_after_close(|| {
        mount_result(
            &Project::new(&root),
            &storage,
            TestBehavior::Scripted(probe.clone()),
        )
    });
    run_request(&mut cold, "continue after cold recovery").unwrap();
    let requests = probe.requests.lock().unwrap();
    assert_eq!(requests.last().unwrap().prefix, expected[2]);
    drop(requests);
    cold.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn invalid_project_rules_after_first_dispatch_stop_the_next_request() {
    let (storage, root) = roots("runtime-project-rule-read-failure");
    std::fs::create_dir_all(&root).unwrap();
    let rules = root.join("AGENTS.md");
    std::fs::write(&rules, "VALID_FIRST_RULE").unwrap();
    let probe = Arc::new(RuntimeRequestProbe {
        rules,
        replacement: b"\xffinvalid",
        requests: Mutex::new(Vec::new()),
    });
    let mut app = mount(
        &Project::new(&root),
        &storage,
        TestBehavior::Scripted(probe.clone()),
    );
    configure_test_model(&app);
    let failure = run_request(&mut app, "verify project instruction read errors").unwrap_err();
    assert!(failure.error.contains("AGENTS.md") && failure.error.contains("not valid UTF-8"));
    assert_eq!(probe.requests.lock().unwrap().len(), 1);
    assert!(
        app.sessions.last_request_header().unwrap()["clatRuntimeContext"]["text"]
            .as_str()
            .unwrap()
            .contains("VALID_FIRST_RULE")
    );
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

struct CapturedRuntimeRequest {
    system: String,
    tools: Vec<String>,
    prefix: String,
    tail: Option<String>,
    items: Vec<ModelItem>,
}

struct RuntimeRequestProbe {
    rules: std::path::PathBuf,
    replacement: &'static [u8],
    requests: Mutex<Vec<CapturedRuntimeRequest>>,
}

impl TestModelScript for RuntimeRequestProbe {
    fn stream(
        &self,
        request: crate::ModelRequest<'_>,
        _events: &mut dyn crate::ModelEventSink,
    ) -> Result<crate::ModelResponse, crate::ModelError> {
        let mut requests = self.requests.lock().unwrap();
        requests.push(CapturedRuntimeRequest {
            system: request.instructions.unwrap_or_default().into(),
            tools: request
                .tools
                .iter()
                .map(|tool| format!("{tool:?}"))
                .collect(),
            prefix: request
                .options
                .request_prefix
                .clone()
                .expect("one runtime prefix"),
            tail: request.options.request_tail.clone(),
            items: request.items.to_vec(),
        });
        let tool_calls = if requests.len() == 1 {
            std::fs::write(&self.rules, self.replacement).unwrap();
            vec![crate::ToolCall {
                id: "runtime-witness-read".into(),
                // Keep this independent of project file-tool observation.
                name: "memory_search".into(),
                arguments: serde_json::json!({"query": "unrelated scope", "top_k": 1}),
            }]
        } else {
            Vec::new()
        };
        let finish_reason = if tool_calls.is_empty() {
            crate::FinishReason::Completed
        } else {
            crate::FinishReason::ToolCalls
        };
        Ok(crate::ModelResponse {
            text: "done".into(),
            tool_calls,
            finish_reason,
            usage: None,
            provider_response_id: None,
            provider_state: Vec::new(),
            reasoning: None,
        })
    }
}

#[derive(Default)]
struct ContextProbe(Mutex<Vec<String>>);

impl TestModelScript for ContextProbe {
    fn stream(
        &self,
        request: crate::ModelRequest<'_>,
        events: &mut dyn crate::ModelEventSink,
    ) -> Result<crate::ModelResponse, crate::ModelError> {
        self.0
            .lock()
            .unwrap()
            .push(request.instructions.unwrap_or_default().to_owned());
        events.emit(crate::ModelEvent::TextDelta {
            delta: "done".into(),
        });
        Ok(crate::ModelResponse {
            text: "done".into(),
            tool_calls: Vec::new(),
            finish_reason: crate::FinishReason::Completed,
            usage: None,
            provider_response_id: None,
            provider_state: Vec::new(),
            reasoning: None,
        })
    }
}

#[test]
fn model_requests_explain_available_built_in_capabilities() {
    let (storage, root) = roots("context-builtin-capabilities");
    std::fs::create_dir_all(&root).unwrap();
    let probe = Arc::new(ContextProbe::default());
    let mut app = mount(
        &Project::new(&root),
        &storage,
        TestBehavior::Scripted(probe.clone()),
    );
    configure_test_model(&app);
    run_request(&mut app, "Resume work based on the previous discussion").unwrap();
    app.set_plan_mode(true).unwrap();
    run_request(&mut app, "Inspect the proposed workflow").unwrap();

    let requests = probe.0.lock().unwrap();
    let [standard, plan] = requests.as_slice() else {
        panic!("expected two model requests, got {}", requests.len());
    };
    assert!(
        standard.contains("read_file"),
        "normal prompt should explain read_file"
    );
    assert!(
        plan.contains("read_file"),
        "plan prompt should explain read_file"
    );
    assert!(
        standard.contains("exec_command"),
        "normal prompt should explain exec_command"
    );
    assert!(
        !plan.contains("exec_command"),
        "plan prompt must omit exec_command"
    );
    assert!(
        standard.contains("Within this turn, use exec_command"),
        "resident command guidance stays in the normal prompt"
    );
    assert!(
        !standard.contains("omitted from this request"),
        "the prompt must not send the model looking for omitted tools"
    );
    assert!(!plan.contains("omitted from this request"));
    for tool in ["session_search", "schedule_create", "job_start"] {
        assert!(
            !standard.contains(&format!("{tool}:")),
            "guidance must not advertise {tool} as a deferred index line"
        );
    }
    drop(requests);
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn registered_tool_schemas_are_published_on_the_initial_request() {
    let (storage, root) = roots("context-initial-tools");
    std::fs::create_dir_all(&root).unwrap();
    let probe = Arc::new(InitialToolsScript {
        step: AtomicUsize::new(0),
        prefix: Mutex::new(Vec::new()),
    });
    let mut app = mount(
        &Project::new(&root),
        &storage,
        TestBehavior::Scripted(probe.clone()),
    );
    configure_test_model(&app);
    run_request(&mut app, "Need a schedule").unwrap();
    let prefix = probe.prefix.lock().unwrap().clone();
    assert!(prefix.iter().any(|name| name == "schedule_create"));
    assert!(prefix.iter().any(|name| name == "describe_capability"));
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

struct InitialToolsScript {
    step: AtomicUsize,
    prefix: Mutex<Vec<String>>,
}

impl TestModelScript for InitialToolsScript {
    fn stream(
        &self,
        request: crate::ModelRequest<'_>,
        _events: &mut dyn crate::ModelEventSink,
    ) -> Result<crate::ModelResponse, crate::ModelError> {
        let names = request
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>();
        match self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => {
                let guidance = request.instructions.unwrap_or_default();
                assert!(
                    !guidance.contains("omitted from this request"),
                    "the prompt must not hide registered tools"
                );
                assert!(
                    names.iter().any(|name| name == "schedule_create"),
                    "a registered tool is in the initial schema"
                );
                *self.prefix.lock().unwrap() = names;
                Ok(crate::ModelResponse {
                    text: "schedule is available".into(),
                    tool_calls: Vec::new(),
                    finish_reason: crate::FinishReason::Completed,
                    usage: None,
                    provider_response_id: None,
                    provider_state: Vec::new(),
                    reasoning: None,
                })
            }
            _ => Err(crate::ModelError::request("unexpected model step")),
        }
    }
}

#[test]
fn registered_tool_can_be_called_without_describing_it_first() {
    let (storage, root) = roots("context-direct-tool-call");
    std::fs::create_dir_all(&root).unwrap();
    let probe = Arc::new(DirectToolCall {
        step: AtomicUsize::new(0),
    });
    let mut app = mount(
        &Project::new(&root),
        &storage,
        TestBehavior::Scripted(probe),
    );
    configure_test_model(&app);
    run_request(&mut app, "Start a schedule immediately").unwrap();
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

struct DirectToolCall {
    step: AtomicUsize,
}

impl TestModelScript for DirectToolCall {
    fn stream(
        &self,
        request: crate::ModelRequest<'_>,
        _events: &mut dyn crate::ModelEventSink,
    ) -> Result<crate::ModelResponse, crate::ModelError> {
        let names = request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>();
        match self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => {
                assert!(names.contains(&"schedule_create"));
                Ok(crate::ModelResponse {
                    text: String::new(),
                    tool_calls: vec![crate::ToolCall {
                        id: "early-schedule".into(),
                        name: "schedule_create".into(),
                        arguments: serde_json::json!({}),
                    }],
                    finish_reason: crate::FinishReason::ToolCalls,
                    usage: None,
                    provider_response_id: None,
                    provider_state: Vec::new(),
                    reasoning: None,
                })
            }
            1 => {
                assert!(names.contains(&"schedule_create"));
                let blocked = request.items.iter().any(|item| {
                    matches!(item, crate::ModelItem::ToolResult(result)
                        if result.tool_name == "schedule_create"
                            && result.output.to_string().contains("describe_capability"))
                });
                assert!(
                    !blocked,
                    "a registered tool is not refused only because its schema is deferred"
                );
                Ok(crate::ModelResponse {
                    text: "stopped".into(),
                    tool_calls: Vec::new(),
                    finish_reason: crate::FinishReason::Completed,
                    usage: None,
                    provider_response_id: None,
                    provider_state: Vec::new(),
                    reasoning: None,
                })
            }
            _ => Err(crate::ModelError::request("unexpected model step")),
        }
    }
}

#[test]
fn context_command_is_read_only_zero_durable_and_starts_no_model() {
    let (storage_root, project_root) = roots("context-zero-durable");
    std::fs::create_dir_all(&project_root).unwrap();
    let script = Arc::new(ContextProbe::default());
    let project = Project::new(&project_root);
    let mut application = mount(
        &project,
        &storage_root,
        TestBehavior::Scripted(script.clone()),
    );
    configure_test_model(&application);
    run_request(&mut application, "materialize history").unwrap();
    let id = application.current_session_id().expect("session");
    let before_events = durable_event_count(&storage_root, &id);
    let before_calls = script.0.lock().unwrap().len();

    let outcome = application.dispatch_command("/context").unwrap();
    let CommandOutcome::ShowContext(snapshot) = outcome else {
        panic!("expected context snapshot");
    };
    assert_estimate_identity(&snapshot);
    assert!(snapshot.history_estimate > 0);
    assert_eq!(script.0.lock().unwrap().len(), before_calls);
    assert_eq!(durable_event_count(&storage_root, &id), before_events);

    application.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

#[test]
fn runtime_context_names_the_serving_model_and_does_not_guess_a_vendor() {
    let (storage_root, project_root) = roots("runtime-model-name");
    std::fs::create_dir_all(&project_root).unwrap();
    let application = mount(
        &Project::new(&project_root),
        &storage_root,
        TestBehavior::Panic,
    );
    let skills = application.skills_service().unwrap().snapshot().unwrap();
    let prefix = |config: &crate::model::ModelConfig| {
        application
            .run_context_snapshot(
                config,
                skills.clone(),
                None,
                crate::memory::MemoryInjection::default(),
                (crate::goal::GoalInjection::default(), None),
                application.freeze_prompts().unwrap(),
            )
            .runtime_context
            .snapshot(None)
            .request_prefix()
            .unwrap()
    };

    let mut config = crate::model::ModelConfig::default();
    crate::presets::preset_by_id("deepseek-v4-pro")
        .unwrap()
        .apply(&mut config);
    let preset = prefix(&config);
    assert!(preset.contains("do not infer a provider"));
    assert!(preset.contains("\"vendor\":\"DeepSeek\""));
    assert!(preset.contains("\"name\":\"DeepSeek V4.0 Pro\""));
    assert!(preset.contains("\"id\":\"deepseek-v4-pro\""));
    assert!(!preset.contains("api.deepseek.com"));

    config.model = "renamed".into();
    let renamed = prefix(&config);
    assert!(renamed.contains("\"vendor\":null"));
    assert!(renamed.contains("\"name\":\"renamed\""));
    assert!(renamed.contains("\"id\":\"renamed\""));
    assert!(!renamed.contains("DeepSeek"));
    assert!(!renamed.contains("api.deepseek.com"));

    application.close().unwrap();
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

struct TodoCachePrefixProbe {
    step: AtomicUsize,
    requests: Mutex<Vec<CapturedRuntimeRequest>>,
}

impl TestModelScript for TodoCachePrefixProbe {
    fn stream(
        &self,
        request: crate::ModelRequest<'_>,
        events: &mut dyn crate::model::ModelEventSink,
    ) -> Result<crate::ModelResponse, crate::ModelError> {
        self.requests.lock().unwrap().push(CapturedRuntimeRequest {
            system: request.instructions.unwrap_or_default().into(),
            tools: request
                .tools
                .iter()
                .map(|tool| format!("{tool:?}"))
                .collect(),
            prefix: request
                .options
                .request_prefix
                .clone()
                .expect("stable runtime prefix"),
            tail: request.options.request_tail.clone(),
            items: request.items.to_vec(),
        });
        let step = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let call = match step {
            0 => Some(crate::ToolCall {
                id: "todo-1".into(),
                name: "todo_write".into(),
                arguments: serde_json::json!({
                    "todos": [
                        {"content": "FIRST_TODO_STEP", "status": "in_progress"},
                        {"content": "SECOND_TODO_STEP", "status": "pending"}
                    ]
                }),
            }),
            2 => Some(crate::ToolCall {
                id: "todo-2".into(),
                name: "todo_write".into(),
                arguments: serde_json::json!({
                    "todos": [
                        {"content": "FIRST_TODO_STEP", "status": "completed"},
                        {"content": "SECOND_TODO_STEP", "status": "in_progress"}
                    ]
                }),
            }),
            _ => None,
        };
        if let Some(call) = call {
            events.emit(crate::ModelEvent::ToolCallCompleted { call: call.clone() });
            Ok(crate::ModelResponse {
                text: String::new(),
                tool_calls: vec![call],
                finish_reason: crate::FinishReason::ToolCalls,
                ..crate::test_support::response("", crate::FinishReason::ToolCalls)
            })
        } else {
            Ok(crate::test_support::response(
                "done",
                crate::FinishReason::Completed,
            ))
        }
    }
}

#[test]
fn todo_updates_keep_model_history_prefix_unchanged_and_project_into_request_tail() {
    let (storage, root) = roots("todo-cache-prefix");
    std::fs::create_dir_all(&root).unwrap();
    let probe = Arc::new(TodoCachePrefixProbe {
        step: AtomicUsize::new(0),
        requests: Mutex::new(Vec::new()),
    });
    let mut app = mount(
        &Project::new(&root),
        &storage,
        TestBehavior::Scripted(probe.clone()),
    );
    configure_test_model(&app);

    run_request(&mut app, "first turn writes todo").unwrap();
    run_request(&mut app, "second turn updates todo").unwrap();

    let requests = probe.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        4,
        "expected two tool steps across two turns"
    );
    // 稳态前缀和 system/tools 在 Todo 更新前后逐字节保持稳定。
    for req in &requests[1..] {
        assert_eq!(requests[0].system, req.system);
        assert_eq!(requests[0].tools, req.tools);
        assert_eq!(requests[0].prefix, req.prefix);
    }
    // 历史项在 wire 语义上严格追加，绝不在 items[0] 插入 todo 文本破坏前缀缓存。
    let wire_canonical = |item: &ModelItem| match item {
        ModelItem::ToolResult(result) => {
            let wire_output = match &result.output {
                serde_json::Value::String(text) => text.clone(),
                other => serde_json::to_string(other).unwrap(),
            };
            format!(
                "tool_result:{}:{}:{}",
                result.call_id, result.is_error, wire_output
            )
        }
        other => format!("{other:?}"),
    };
    for (idx, pair) in requests.windows(2).enumerate() {
        let prev: Vec<_> = pair[0].items.iter().map(&wire_canonical).collect();
        let next: Vec<_> = pair[1].items[..pair[0].items.len()]
            .iter()
            .map(&wire_canonical)
            .collect();
        assert_eq!(
            next, prev,
            "model_history wire prefix must stay append-only across todo_write updates at transition {idx}"
        );
    }
    assert!(
        !format!("{:?}", requests[2].items[0]).contains("FIRST_TODO_STEP"),
        "todo must not be inserted at history[0]"
    );
    // 更新后的实时 Todo 投影在易变尾部 request_tail 中，且反映最新状态。
    let turn2_start_tail = requests[2].tail.as_deref().unwrap_or("");
    assert!(turn2_start_tail.contains("FIRST_TODO_STEP"));
    assert!(turn2_start_tail.contains("in_progress"));
    let turn2_after_update_tail = requests[3].tail.as_deref().unwrap_or("");
    assert!(turn2_after_update_tail.contains("completed"));
    assert!(turn2_after_update_tail.contains("SECOND_TODO_STEP"));

    drop(requests);
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn prompt_settings_change_only_next_run_and_its_journal_witness() {
    let (storage, root) = roots("prompt-settings-freeze");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("AGENTS.md"), "PROJECT_PROMPT_SENTINEL").unwrap();
    // Change the control file between the first and second model requests of one Run.
    let probe = Arc::new(RuntimeRequestProbe {
        rules: storage.join("prompts.json"),
        replacement: br#"{"unit":{"name":"prompts","version":1},"user":{"disabled":["builtin.reply_links:clat:reply-links","builtin.project_instructions"],"custom":[{"id":"a","title":"A","enabled":true,"text":"NEXT_RUN_ONLY"}]},"projects":{}}"#,
        requests: Mutex::new(Vec::new()),
    });
    let mut app = mount(
        &Project::new(&root),
        &storage,
        TestBehavior::Scripted(probe.clone()),
    );
    configure_test_model(&app);
    app.set_permission_mode(crate::PermissionMode::FullAccess)
        .unwrap();
    run_request(&mut app, "first").unwrap();
    assert!(
        app.sessions
            .last_request_header()
            .unwrap()
            .get("clatInstructionContext")
            .is_some()
    );
    run_request(&mut app, "second").unwrap();
    let requests = probe.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for r in &requests[..2] {
        assert!(r.system.contains("[macOS implementation]"));
        assert!(r.prefix.contains("PROJECT_PROMPT_SENTINEL"));
        assert!(!r.system.contains("NEXT_RUN_ONLY"));
    }
    let last = &requests[2];
    assert!(last.system.contains("NEXT_RUN_ONLY"));
    assert!(!last.system.contains("[macOS implementation]"));
    assert!(!last.prefix.contains("PROJECT_PROMPT_SENTINEL"));
    assert_eq!(
        app.context_snapshot()
            .unwrap()
            .project_instructions_estimate,
        0
    );
    let header = app.sessions.last_request_header().unwrap();
    assert_eq!(app.sessions.last_system_head().unwrap().1, last.system);
    assert!(header.get("clatInstructionContext").is_none());
    assert!(
        !header["clatRuntimeContext"]
            .to_string()
            .contains("PROJECT_PROMPT_SENTINEL")
    );
    let contributors = header["clatPromptContributors"].as_array().unwrap();
    assert!(
        contributors
            .iter()
            .any(|w| w["owner"] == "custom" && w["source"] == "user" && w["name"] == "a")
    );
    assert!(
        !contributors
            .iter()
            .any(|w| w["owner"] == "builtin.reply_links")
    );
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn prompt_settings_task_does_not_count_as_a_goal() {
    let (storage, root) = roots("prompt-settings-task");
    std::fs::create_dir_all(&root).unwrap();
    let mut app = mount(&Project::new(&root), &storage, TestBehavior::Panic);
    configure_test_model(&app);
    app.task_create(
        "Verify the sample".into(),
        vec![],
        super::task_recovery_tests::budget(),
    )
    .unwrap();
    assert_eq!(app.context_snapshot().unwrap().goal_policy_estimate, 0);
    let resume = super::task_recovery_tests::task_request(&app);
    app.task_service()
        .unwrap()
        .begin(&resume, &app.task_check().unwrap(), None)
        .unwrap();
    let snapshot = app.context_snapshot().unwrap();
    assert!(snapshot.task_policy_estimate > 0);
    assert_eq!(
        snapshot.goal_policy_estimate, 0,
        "a task is active without a goal"
    );
    let view = app.prompt_settings().unwrap();
    assert!(view.entries.iter().any(|r| r.id == "task" && r.tokens > 0));
    app.task_port().settle(0).unwrap();
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}
