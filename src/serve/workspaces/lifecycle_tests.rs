use super::*;
use crate::test_support::{TestBehavior, TestProviderPlugin};

fn fixture(label: &str) -> (Arc<WorkspaceHost>, std::path::PathBuf, std::path::PathBuf) {
    fixture_with_behavior(label, TestBehavior::Success)
}

#[test]
fn workspace_directory_keeps_fresh_identity_lazy_and_does_not_mount_projects() {
    let (host, storage, project) = fixture("workspace-directory-fresh");
    let before = host.dispatch("workspace.list", &json!({})).unwrap();
    let directory = host.dispatch("workspace.directory", &json!({}));
    let after = host.dispatch("workspace.list", &json!({})).unwrap();
    let registered = host
        .route("default")
        .unwrap()
        .app
        .lock()
        .unwrap()
        .workspaces()
        .unwrap();
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
    let directory = directory.expect("the Host must provide the read-only project directory");
    assert_eq!(
        before, after,
        "reading the directory must not mount anything"
    );
    assert!(
        registered.is_empty(),
        "a fresh project must remain unregistered"
    );
    let rows = directory["projects"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["project_id"].is_null());
    assert_eq!(rows[0]["route_id"], "default");
    assert_eq!(rows[0]["api_prefix"], "/workspace/default");
    assert_eq!(rows[0]["mounted"], true);
}

fn fixture_with_behavior(
    label: &str,
    behavior: TestBehavior,
) -> (Arc<WorkspaceHost>, std::path::PathBuf, std::path::PathBuf) {
    let (storage, project) = crate::test_support::roots(label);
    std::fs::create_dir_all(&project).unwrap();
    let app = crate::BootstrapApplication::open(Project::new(&project), storage.clone())
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
        .unwrap();
    crate::test_support::configure_test_model(&app);
    let host = WorkspaceHost::new(
        app,
        "fixture".into(),
        0,
        32,
        "fixture-build-identity".into(),
        Arc::new(AtomicBool::new(false)),
    );
    (host, storage, project)
}

#[test]
fn host_description_retains_the_identity_captured_at_startup() {
    let (host, storage, project) = fixture("cached-build-identity");
    let description = host.dispatch("host.describe", &json!({})).unwrap();
    assert_eq!(
        description["build_fingerprint"], "fixture-build-identity",
        "describe must use the identity passed into the host, not re-read its executable"
    );
    assert_eq!(
        description["product_version"],
        env!("CARGO_PKG_VERSION"),
        "upgrade arbitration needs a stable, human-readable semantic version"
    );
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn startup_availability_does_not_wait_for_project_or_session_locks() {
    let (host, storage, project) = fixture("startup-availability-locks");
    let route = host.route("default").unwrap();
    let app = route.app.lock().unwrap();
    let expected = serde_json::to_value(app.builtin_availability()).unwrap();
    let projects = host.projects.lock().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let worker = std::thread::spawn({
        let route = route.clone();
        move || {
            send.send(crate::serve::protocol::dispatch(
                "host.describe",
                &json!({}),
                &route,
            ))
            .unwrap()
        }
    });
    let early = receive.recv_timeout(std::time::Duration::from_secs(1));
    drop(projects);
    drop(app);
    worker.join().unwrap();
    drop(route);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
    let description = early
        .expect("startup facts must not wait for runtime locks")
        .unwrap();
    assert_eq!(description["builtin_availability"], expected);
}

#[test]
fn idle_host_accepts_instance_fenced_upgrade_takeover() {
    let (host, storage, project) = fixture("idle-upgrade-takeover");
    let route = host.route("default").unwrap();
    let result = host
        .dispatch(
            "host.takeover",
            &json!({
                "expected_instance_id": host.instance.clone(),
                "replacement_product_version": "999.0.0"
            }),
        )
        .expect("an idle host should yield to a newer compatible client");
    assert_eq!(result["stopping"], true);
    assert!(host.shutdown.load(Ordering::SeqCst));
    assert!(route.is_shutting_down());
    let error = super::super::protocol::dispatch(
        "prompt.send",
        &json!({"text":"must not enter a host that already yielded"}),
        &route,
    )
    .expect_err("takeover must fence later project mutations");
    assert_eq!(error.code, super::super::protocol::ErrorCode::Busy);
    assert!(route.try_upload_permit().is_none());
    assert!(route.try_attachment_download_permit().is_none());
    drop(route);
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn accessibility_restart_requires_current_idle_host() {
    let (host, storage, project) = fixture("accessibility-restart");
    let method = "host.restart_idle";
    let bad = host
        .dispatch(method, &json!({"expected_instance_id":"old"}))
        .unwrap_err();
    assert_eq!(bad.code, super::super::protocol::ErrorCode::Busy);
    assert!(!host.shutdown.load(Ordering::SeqCst));
    let route = host.route("default").unwrap();
    let permit = route.try_upload_permit().unwrap();
    let request = json!({"expected_instance_id":host.instance});
    let busy = host.dispatch(method, &request).unwrap_err();
    assert_eq!(busy.code, super::super::protocol::ErrorCode::Busy);
    assert!(!route.is_shutting_down());
    drop(permit);
    assert_eq!(host.dispatch(method, &request).unwrap()["stopping"], true);
    assert!(host.shutdown.load(Ordering::SeqCst));
    assert!(route.try_upload_permit().is_none());
    drop(route);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn same_or_older_version_cannot_request_automatic_takeover() {
    let (host, storage, project) = fixture("non-newer-upgrade-takeover");
    for replacement in [env!("CARGO_PKG_VERSION"), "0.0.0"] {
        let error = host
            .dispatch(
                "host.takeover",
                &json!({
                    "expected_instance_id": host.instance.clone(),
                    "replacement_product_version": replacement
                }),
            )
            .expect_err("only a strictly newer product version may take over automatically");
        assert_eq!(error.code, super::super::protocol::ErrorCode::BadRequest);
        assert!(error.message.contains("newer"));
        assert!(
            !host.shutdown.load(Ordering::SeqCst),
            "a rejected replacement must leave the host alive"
        );
    }
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn active_run_rejects_upgrade_takeover_without_stopping_the_host() {
    let (host, storage, project) = fixture_with_behavior(
        "busy-upgrade-takeover",
        TestBehavior::TimedDeltas {
            count: 40,
            interval_ms: 50,
        },
    );
    let route = host.route("default").unwrap();
    super::super::protocol::dispatch(
        "prompt.send",
        &json!({"text":"keep this host busy during upgrade arbitration"}),
        &route,
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while route.active_run_info().is_null() {
        assert!(
            std::time::Instant::now() < deadline,
            "fixture run never became active"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let error = host
        .dispatch(
            "host.takeover",
            &json!({
                "expected_instance_id": host.instance.clone(),
                "replacement_product_version": "999.0.0"
            }),
        )
        .expect_err("an active run must fence automatic upgrade takeover");
    assert_eq!(error.code, super::super::protocol::ErrorCode::Busy);
    assert!(error.message.contains("active work"));
    assert!(
        !host.shutdown.load(Ordering::SeqCst),
        "busy takeover rejection must leave the existing host alive"
    );
    let status = host.dispatch("host.runtime_status", &json!({})).unwrap();
    assert_eq!(status["running_workspaces"], json!(["default"]));
    assert!(
        status["activity"].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                row["items"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|item| item["kind"] == "conversation" && item["running"] == true)
                })
            })
        }),
        "an active conversation must be named for the quit notice, got {status}"
    );
    let error = host
        .dispatch(
            "host.restart_idle",
            &json!({"expected_instance_id":host.instance,"for_exit":true}),
        )
        .expect_err("an active conversation must block unconfirmed menu quit");
    assert_eq!(error.code, super::super::protocol::ErrorCode::Busy);
    assert!(!host.shutdown.load(Ordering::SeqCst));

    route.cancel_active_run();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !route.active_run_info().is_null() {
        assert!(
            std::time::Instant::now() < deadline,
            "fixture run did not cancel"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(route);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn reclaimed_routes_release_project_workers_but_keep_host_lease() {
    let (host, storage, project) = fixture("reclaimed-workers");
    let mut visited = Vec::new();
    for index in 0..24 {
        let root = project.join(format!("visit-{index}"));
        std::fs::create_dir_all(&root).unwrap();
        let opened = host
            .dispatch("workspace.open", &json!({"root":root,"trust":true}))
            .unwrap();
        let id = opened["id"].as_str().unwrap().to_owned();
        let route = host.route(&id).unwrap();
        visited.push((id, Arc::downgrade(&route), Arc::downgrade(&route.app)));
    }
    {
        let projects = host.projects.lock().unwrap();
        assert_eq!(
            projects.routes.len(),
            projects.application.project_roots().len()
        );
        assert!(projects.routes.len() <= MAX_MOUNTED_PROJECTS);
    }
    let mut reclaimed = 0;
    for (id, route, app) in visited {
        if host.route(&id).is_err() {
            reclaimed += 1;
            assert!(
                route.upgrade().is_none(),
                "notice workers cannot retain an evicted route"
            );
            assert!(
                app.upgrade().is_none(),
                "eviction must remove the core project owner too"
            );
        }
    }
    assert!(reclaimed > 0);
    host.close().unwrap();
    let probe = storage.clone();
    assert!(
        std::thread::spawn(move || crate::session::root_lease::try_acquire(&probe)
            .unwrap()
            .is_none())
        .join()
        .unwrap(),
        "unmounting every project must not release the host's root lease"
    );
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn live_drafts_and_attached_handles_prevent_eviction_until_released() {
    let (host, storage, project) = fixture("reclaim-pins");
    let mut attached = Vec::new();
    let mut draft = None;
    for index in 0..MAX_MOUNTED_PROJECTS - 1 {
        let root = project.join(format!("pinned-{index}"));
        std::fs::create_dir_all(&root).unwrap();
        let opened = host
            .dispatch("workspace.open", &json!({"root":root,"trust":true}))
            .unwrap();
        let id = opened["id"].as_str().unwrap().to_owned();
        let route = host.route(&id).unwrap();
        if index == 0 {
            let store = route.drafts.require().unwrap();
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(1, 1)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            let path = store.stage_png(bytes.get_ref()).unwrap();
            draft = Some((id, store, path));
        } else {
            attached.push(route);
        }
    }
    let next = project.join("next");
    std::fs::create_dir_all(&next).unwrap();
    let before: Vec<_> = host
        .projects
        .lock()
        .unwrap()
        .routes
        .keys()
        .cloned()
        .collect();
    assert!(
        host.dispatch("workspace.open", &json!({"root":next,"trust":true}))
            .is_err(),
        "full capacity cannot reclaim a live draft or attached project"
    );
    assert_eq!(
        before,
        host.projects
            .lock()
            .unwrap()
            .routes
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    );
    let (id, store, path) = draft.unwrap();
    assert!(path.is_file(), "capacity failure cannot erase draft files");
    assert!(store.release_clipboard_path(&path));
    host.dispatch("workspace.open", &json!({"root":next,"trust":true}))
        .unwrap();
    assert!(
        host.route(&id).is_err(),
        "releasing the draft makes that domain reclaimable"
    );
    drop(store);
    drop(attached);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn runtime_status_observes_all_projects_without_stopping_or_consuming_work() {
    let (host, storage, project) = fixture("desktop-runtime-status");
    assert_eq!(
        host.dispatch("host.runtime_status", &json!({})).unwrap()["ready"],
        true
    );
    let route = host.route("default").unwrap();
    let upload = route.try_upload_permit().unwrap();
    for _ in 0..2 {
        let status = host.dispatch("host.runtime_status", &json!({})).unwrap();
        assert_eq!(status["ready"], false);
        assert_eq!(status["busy_workspaces"], json!(["default"]));
        assert_eq!(
            status["activity"][0]["items"],
            json!([{"kind":"upload","name":"","running":true}])
        );
        assert!(
            status["activity"][0]["project"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
        );
        assert!(!host.shutdown.load(Ordering::SeqCst));
    }
    drop(upload);
    let cleared = host.dispatch("host.runtime_status", &json!({})).unwrap();
    assert_eq!(cleared["ready"], true);
    assert_eq!(cleared["activity"], json!([]));
    drop(route);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn host_menu_idle_quit_allows_a_draft_but_fences_running_work_and_the_instance() {
    let (host, storage, project) = fixture("desktop-host-menu-quit");
    let route = host.route("default").unwrap();
    let store = route.drafts.require().unwrap();
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let draft = store.stage_png(bytes.get_ref()).unwrap();
    let status = host.dispatch("host.runtime_status", &json!({})).unwrap();
    assert_eq!(status["ready"], false, "takeover still protects the draft");
    assert_eq!(status["running_workspaces"], json!([]));
    let held = status["activity"][0]["items"].as_array().unwrap();
    assert!(
        held.iter()
            .any(|item| item["kind"] == "draft" && item["running"] == false)
    );
    assert!(
        held.iter().all(|item| item["running"] == false),
        "a draft is unfinished state, not a running task: {status}"
    );
    let guarded = json!({"expected_instance_id":host.instance,"for_exit":true});
    assert!(
        host.dispatch(
            "host.restart_idle",
            &json!({"expected_instance_id":"other","for_exit":true})
        )
        .is_err()
    );

    let upload = route.try_upload_permit().unwrap();
    let running = host.dispatch("host.runtime_status", &json!({})).unwrap();
    assert_eq!(running["running_workspaces"], json!(["default"]));
    assert!(
        running["activity"][0]["items"]
            .as_array()
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item["kind"] == "upload" && item["running"] == true)
            }),
        "an upload must stay visible beside the draft, got {running}"
    );
    assert!(host.dispatch("host.restart_idle", &guarded).is_err());
    assert!(!host.shutdown.load(Ordering::SeqCst));
    drop(upload);

    assert_eq!(
        host.dispatch("host.restart_idle", &guarded).unwrap()["stopping"],
        true
    );
    assert!(draft.is_file());
    drop(store);
    drop(route);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn host_notification_observer_does_not_pin_idle_project_domains() {
    let (host, storage, project) = fixture("desktop-observer-reclaim");
    let (_, _queue, _initial) = host.notifications.subscribe();
    assert_eq!(
        host.route("default").unwrap().subscriber_count(),
        1,
        "a background desktop can receive approval/question notices without pinning every project"
    );
    for index in 0..20 {
        let root = project.join(format!("project-{index}"));
        std::fs::create_dir_all(&root).unwrap();
        host.dispatch("workspace.open", &json!({"root":root,"trust":true}))
            .expect("a host-wide notification observer must not consume project capacity");
    }
    assert!(host.projects.lock().unwrap().routes.len() <= MAX_MOUNTED_PROJECTS);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn background_job_settlement_publishes_host_activity_invalidation_without_polling() {
    use crate::test_support::ToolOnceScript;
    let (storage, project) = crate::test_support::roots("job-host-notice-settlement");
    std::fs::create_dir_all(&project).unwrap();
    let executable = project.join(if cfg!(windows) { "no-op.exe" } else { "no-op" });
    let source = project.join("no-op.rs");
    std::fs::write(
        &source,
        "fn main() { std::thread::sleep(std::time::Duration::from_millis(450)); }",
    )
    .unwrap();
    crate::process::compile_rust_test_helper(&source, &executable).unwrap();
    let script = ToolOnceScript {
        call: crate::ToolCall {
            id: "notice-job".into(),
            name: "job_start".into(),
            arguments: json!({"label":"no-op background job","argv":[executable],"timeout_ms":5000}),
        },
    };
    let app = crate::BootstrapApplication::open(Project::new(&project), storage.clone())
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Scripted(Arc::new(script)),
        }))
        .unwrap();
    crate::test_support::configure_test_model(&app);
    let host = WorkspaceHost::new(
        app,
        "fixture".into(),
        0,
        32,
        "fixture-build-identity".into(),
        Arc::new(AtomicBool::new(false)),
    );
    let (_, queue, initial) = host.notifications.subscribe();
    drop(initial);
    let route = host.route("default").unwrap();
    super::super::protocol::dispatch(
        "prompt.send",
        &json!({"text":"start a no-op background job"}),
        &route,
    )
    .unwrap();

    let mut running = false;
    let mut settled = false;
    let mut observed = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        let Ok(notice) = queue.recv_timeout(std::time::Duration::from_millis(250)) else {
            continue;
        };
        observed.push((notice.kind.clone(), notice.id.clone()));
        if notice.kind == "approval" {
            let rpc_id = notice.id.rsplit(':').next().unwrap();
            super::super::protocol::dispatch(
                "approval.respond",
                &json!({"rpcId":rpc_id,"decision":"allow"}),
                &route,
            )
            .unwrap();
            continue;
        }
        if notice.kind != "workspace.activity" {
            continue;
        }
        let row = host.dispatch("workspace.directory", &json!({})).unwrap();
        let activities = row["projects"][0]["background_activities"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if notice.id.ends_with(":running") {
            running = true;
        }
        if notice.id.ends_with(":completed") {
            settled = true;
            assert!(
                activities.is_empty(),
                "completion notice must see settled Host snapshot"
            );
            assert!(notice.session_id.is_some());
            break;
        }
    }
    assert!(running, "missing running activity notice: {observed:?}");
    assert!(settled, "missing completion activity notice");
    drop(route);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn completion_notification_carries_the_admitted_session_without_transcript() {
    use crate::host_client::NotificationOutcome;
    for (name, behavior, outcome) in [
        (
            "success",
            TestBehavior::Success,
            NotificationOutcome::Succeeded,
        ),
        (
            "failure",
            TestBehavior::Failure,
            NotificationOutcome::Failed,
        ),
    ] {
        let (host, storage, project) = fixture_with_behavior(name, behavior);
        let (_, queue, initial) = host.notifications.subscribe();
        drop(initial);
        let route = host.route("default").unwrap();
        super::super::protocol::dispatch(
            "prompt.send",
            &json!({"text":"private fixture prompt"}),
            &route,
        )
        .unwrap();
        let notice = queue
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("completion notice");
        assert_eq!(notice.kind, "completed");
        assert_eq!(notice.workspace_id, "default");
        assert_eq!(notice.project_root, project);
        assert!(notice.session_id.is_some());
        assert_eq!(
            notice.session_id,
            route
                .app
                .lock()
                .unwrap()
                .current_session_id()
                .map(|id| id.as_str().to_owned())
        );
        let result = notice.completion.as_ref().expect("completion metadata");
        assert_eq!(result.outcome, outcome);
        assert!(result.elapsed_ms.is_some());
        let payload = serde_json::to_string(&notice).unwrap();
        for private in ["private fixture prompt", "output", "intentional failure"] {
            assert!(!payload.contains(private));
        }
        drop(route);
        host.close().unwrap();
        drop(host);
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&project);
    }
}

#[test]
fn background_observer_receives_approval_and_question_and_run_continues() {
    let asker = Arc::new(crate::test_support::ScriptedAsker {
        selected: "stable".into(),
        asked: Mutex::new(Vec::new()),
    });
    for (label, behavior, kind) in [
        ("desktop-approval", TestBehavior::WriteFile, "approval"),
        ("desktop-question", TestBehavior::AskUser(asker), "question"),
    ] {
        let (host, storage, project) = fixture_with_behavior(label, behavior);
        let (_, queue, initial) = host.notifications.subscribe();
        drop(initial);
        let route = host.route("default").unwrap();
        let outcome = (|| -> Result<(), String> {
            super::super::protocol::dispatch(
                "prompt.send",
                &json!({"text":"private prompt"}),
                &route,
            )
            .map_err(|e| format!("prompt: {e:?}"))?;
            let notice = queue
                .recv_timeout(std::time::Duration::from_secs(10))
                .map_err(|e| e.to_string())?;
            if notice.kind != kind || notice.session_id.is_none() || notice.project_root != project
            {
                return Err(format!("wrong notification metadata: {notice:?}"));
            }
            let id = notice
                .id
                .rsplit(':')
                .next()
                .ok_or("notification id missing")?;
            let (method, params) = if kind == "approval" {
                ("approval.respond", json!({"rpcId":id,"decision":"deny"}))
            } else {
                (
                    "question.respond",
                    json!({"rpcId":id,"answer":{"kind":"declined"}}),
                )
            };
            super::super::protocol::dispatch(method, &params, &route)
                .map_err(|e| format!("respond: {e:?}"))?;
            let completed = queue
                .recv_timeout(std::time::Duration::from_secs(10))
                .map_err(|e| e.to_string())?;
            if completed.kind != "completed" || completed.session_id != notice.session_id {
                return Err("a rejected tool/question must still finish the same run".into());
            }
            Ok(())
        })();
        drop(route);
        host.close().unwrap();
        drop(host);
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&project);
        outcome.unwrap();
    }
}

#[cfg(unix)]
#[test]
fn human_terminal_pins_project_and_agent_stop_does_not_terminate_it() {
    let (host, storage, project) = fixture("human-terminal-project-pin");
    let route = host.route("default").unwrap();
    let service = route.app.lock().unwrap().development().unwrap();
    route
        .app
        .lock()
        .unwrap()
        .set_permission_mode(crate::PermissionMode::ReadOnly)
        .unwrap();
    service
        .request(
            "editor.create",
            json!({"operationId":"human-in-plan","path":"human.txt","directory":false}),
            None,
        )
        .unwrap();
    assert_eq!(
        route.app.lock().unwrap().permission_mode(),
        crate::PermissionMode::ReadOnly
    );
    assert!(route.is_idle_for_takeover());
    service
        .request(
            "terminal.create",
            json!({"operationId":"pin-shell","clientId":"owner","shell":"/bin/sh"}),
            None,
        )
        .unwrap();
    assert!(!route.is_idle_for_takeover());
    assert!(!route.is_idle_for_reclaim());
    route.cancel_active_run();
    assert_eq!(
        service.request("terminal.list", json!({}), None).unwrap()["terminals"][0]["phase"],
        "running"
    );
    service
        .request("terminal.close", json!({"id":"pin-shell"}), None)
        .unwrap();
    assert!(route.is_idle_for_takeover());
    drop(service);
    drop(route);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn project_organization_rpc_preserves_routes_and_emits_transient_invalidation() {
    let (host, storage, project) = fixture("workspace-organization-rpc");
    let before = host.dispatch("workspace.list", &json!({})).unwrap();
    let (_, notices, _) = host.notifications.subscribe();
    let value = host
        .dispatch(
            "workspace.update",
            &json!({"routeId":"default","edit":{"title":"RPC alias","pinned":true}}),
        )
        .unwrap();
    let id = value["project"]["project_id"].as_str().unwrap();
    assert_eq!(before, host.dispatch("workspace.list", &json!({})).unwrap());
    assert!(
        host.route("default")
            .unwrap()
            .app
            .lock()
            .unwrap()
            .list_sessions()
            .unwrap()
            .is_empty()
    );
    let notice = notices.try_recv().unwrap();
    assert_eq!(notice.kind, "workspace.updated");
    assert_eq!(notice.workspace_id, id);
    assert!(notice.session_id.is_none());
    assert_eq!(
        host.dispatch("terminal.directory", &json!({})).unwrap()["projects"][0]["title"],
        "RPC alias"
    );
    for bad in [
        json!({"root":"/arbitrary","edit":{"pinned":true}}),
        json!({"routeId":"unknown","edit":{"pinned":true}}),
        json!({"projectId":id,"routeId":"default","edit":{"pinned":true}}),
    ] {
        assert!(host.dispatch("workspace.update", &bad).is_err());
    }
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn worktree_host_restore_reopens_the_same_conversation() {
    use super::super::protocol::dispatch;
    use std::time::Duration;

    let (host, storage, project) = fixture("worktree-restore-conversation");
    let git = |args: &[&str]| {
        let mut command = crate::project::git::command(&Project::new(&project)).unwrap();
        command.args(args);
        let output =
            crate::process::capture_command(command, 64 * 1024, Duration::from_secs(5)).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--template=", "-q"]);
    std::fs::write(project.join("file.txt"), "git fixture\n").unwrap();
    git(&["add", "--", "file.txt"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@invalid",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        "fixture",
    ]);

    let source = host.route("default").unwrap();
    let (_, completions, _) = host.notifications.subscribe();
    dispatch(
        "prompt.send",
        &json!({"text":"keep this conversation"}),
        &source,
    )
    .unwrap();
    let completion = completions.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(completion.kind, "completed");
    let source_session =
        dispatch("session.info", &json!({}), &source).unwrap()["session_id"].clone();
    let review = |id, intent: Value| {
        let preview = dispatch("git.worktree.preview", &intent, &source).unwrap();
        json!({"operationId":id,"intent":intent,"confirmation":preview["confirmation"]})
    };
    let add = review("create", json!({"action":"create","name":"feature"}));
    let target = dispatch("git.worktree.apply", &add, &source).unwrap()["path"].clone();
    let route = |trust| {
        let opened = host
            .dispatch("workspace.open", &json!({"root":target,"trust":trust}))
            .unwrap();
        host.route(opened["id"].as_str().unwrap()).unwrap()
    };
    let target_route = route(true);
    let child = uuid::Uuid::new_v4().to_string();
    dispatch(
        "session.fork_worktree",
        &json!({"source":source_session,"child":child,"path":target}),
        &source,
    )
    .unwrap();
    dispatch("session.switch", &json!({"id":child}), &target_route).unwrap();

    let remove = review("remove", json!({"action":"remove","path":target}));
    assert!(
        dispatch("git.worktree.apply", &remove, &source).is_err(),
        "an attached client keeps the target live"
    );
    drop(target_route);
    dispatch("git.worktree.apply", &remove, &source).unwrap();

    let restore = review("restore", json!({"action":"restore","path":target}));
    dispatch("git.worktree.apply", &restore, &source).unwrap();
    let restored = route(false);
    assert_eq!(
        dispatch("session.info", &json!({}), &restored).unwrap()["session_id"],
        child
    );
    assert_eq!(
        dispatch("session.info", &json!({}), &source).unwrap()["session_id"],
        source_session
    );

    drop(restored);
    drop(source);
    host.close().unwrap();
    drop(host);
    let mut standalone =
        crate::BootstrapApplication::open(Project::new(target.as_str().unwrap()), storage.clone())
            .unwrap()
            .into_trusted()
            .unwrap();
    let standalone_child = crate::SessionId::generate();
    standalone
        .fork_worktree_from(
            &project,
            &crate::SessionId::new(source_session.as_str().unwrap()),
            &standalone_child,
        )
        .unwrap();
    assert_eq!(standalone.current_session_id(), Some(standalone_child));
    standalone.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn worktree_remove_waits_for_a_transient_route_holder() {
    use super::super::protocol::dispatch;
    use std::time::Duration;

    let (host, storage, project) = fixture("worktree-remove-transient-holder");
    let git = |args: &[&str]| {
        let mut command = crate::project::git::command(&Project::new(&project)).unwrap();
        command.args(args);
        let output =
            crate::process::capture_command(command, 64 * 1024, Duration::from_secs(5)).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--template=", "-q"]);
    std::fs::write(project.join("file.txt"), "git fixture\n").unwrap();
    git(&["add", "--", "file.txt"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@invalid",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        "fixture",
    ]);

    let source = host.route("default").unwrap();
    let review = |id, intent: Value| {
        let preview = dispatch("git.worktree.preview", &intent, &source).unwrap();
        json!({"operationId":id,"intent":intent,"confirmation":preview["confirmation"]})
    };
    let add = review("create", json!({"action":"create","name":"feature"}));
    let target = dispatch("git.worktree.apply", &add, &source).unwrap()["path"].clone();
    let opened = host
        .dispatch("workspace.open", &json!({"root":target,"trust":true}))
        .unwrap();
    let route_id = opened["id"].as_str().unwrap().to_owned();
    let target_route = host.route(&route_id).unwrap();
    drop(target_route);

    let remove = review("remove", json!({"action":"remove","path":target}));
    let transient = host.route(&route_id).unwrap();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(transient);
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let pending = {
        let source = Arc::clone(&source);
        std::thread::spawn(move || {
            let result = dispatch("git.worktree.apply", &remove, &source);
            let _ = done_tx.send(result);
        })
    };
    if let Ok(result) = done_rx.recv_timeout(Duration::from_millis(800)) {
        panic!(
            "remove returned while a transient holder still retained the idle worktree: {result:?}"
        );
    }
    release_tx.send(()).unwrap();
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .expect("remove must wait until a transient holder releases the idle worktree");
    pending.join().unwrap();
    holder.join().unwrap();

    drop(source);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}

#[test]
fn completion_sound_is_suppressed_while_any_host_client_is_foreground() {
    let (host, storage, project) = fixture("completion-foreground");
    let route = host.route("default").unwrap();
    let (_, queue, initial) = host.notifications.subscribe();
    drop(initial);
    let (subscriber, frames, _) = route.register_subscriber();
    let desktop = uuid::Uuid::new_v4();
    let tui = uuid::Uuid::new_v4();
    let set = |client: uuid::Uuid, foreground| {
        super::super::protocol::dispatch(
            "host.focus",
            &json!({"client":client.to_string(),"foreground":foreground}),
            &route,
        )
        .unwrap();
    };
    set(desktop, true);
    set(tui, false);
    super::super::protocol::dispatch("prompt.send", &json!({"text":"first"}), &route).unwrap();
    let notice = queue
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap();
    assert_eq!(notice.kind, "completed");
    assert_eq!(
        serde_json::to_value(&notice).unwrap()["sound_suppressed"],
        true
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let settled = loop {
        let frame = frames
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap();
        if frame.event == "prompt.settled" {
            break serde_json::from_str::<Value>(&frame.data).unwrap();
        }
    };
    assert_eq!(settled["ctl"]["sound_suppressed"], true);

    set(tui, true);
    set(desktop, false);
    let status = super::super::protocol::dispatch("host.focus.status", &json!({}), &route).unwrap();
    assert_eq!(status["foreground"], true);
    set(tui, false);
    let status = super::super::protocol::dispatch("host.focus.status", &json!({}), &route).unwrap();
    assert_eq!(status["foreground"], false);
    route.remove_subscriber(subscriber);

    drop(route);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&project);
}
