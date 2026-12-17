//! D-1v3：真实 Typert 宿主 gated e2e——bunx 固定
//! `@deepseek-ai/dsh@0.2.2-rc.5`，跑 S1–S3 全链：就绪行 token 捕获
//! → cookie 交换 → 能力面探测 → session/list/create/rename → mux 连接
//! + follow 快照。会话、审批和问答使用隔离的回环模型替身。
//!
//! 门控：`CLAT_LIVE_DSH_E2E=1` 且 bunx 可用；两者缺一自跳过（CI 无
//! bunx 静默过）。隔离：`DSH_HOME=<temp>`——绝不触碰负责人 `~/.dsh`
//!（settings-file/src/index.ts:25 实证 DSH_HOME 覆盖语义）。

use crate::dsh::client::{DshClient, exchange_token, probe_typert};
use crate::dsh::connect::OwnedDshHost;
use crate::dsh::mux;
use serde_json::json;
use std::io::Read as _;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

mod cross;
mod jobs;
mod mcp;
mod model;
mod plugins;
mod questions;
mod schedule;
mod workspace;

const READY_TIMEOUT: Duration = Duration::from_secs(45);
const PINNED_DSH_PACKAGE: &str = "@deepseek-ai/dsh@0.2.2-rc.5";

fn dsh_web_command() -> std::process::Command {
    let mut command = if let Some(bin) = std::env::var_os("CLAT_DSH_TEST_BIN") {
        std::process::Command::new(bin)
    } else {
        let mut command = std::process::Command::new("bunx");
        command.arg(PINNED_DSH_PACKAGE);
        command
    };
    command.args(["web", "--no-open"]);
    command
}

#[test]
#[ignore = "live: set CLAT_LIVE_DSH_E2E=1 with bunx available"]
fn live_typert_host_round_trip() {
    if std::env::var("CLAT_LIVE_DSH_E2E").ok().as_deref() != Some("1") {
        eprintln!("live_typert_host: not armed (set CLAT_LIVE_DSH_E2E=1)");
        return;
    }
    if std::env::var_os("CLAT_DSH_TEST_BIN").is_none() && !bunx_available() {
        eprintln!("live_typert_host: bunx not found — skipping");
        return;
    }

    // 临时家目录 + 空闲端口。
    let home = std::env::temp_dir().join(format!(
        "clat-dsh-live-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&home).expect("temp DSH_HOME");
    #[cfg(unix)]
    let home = home.canonicalize().expect("physical DSH home");
    write_skill_fixture(&home);
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").expect("scratch port");
    let port = scratch.local_addr().expect("addr").port();
    drop(scratch);
    let provider = model::Server::open();
    questions::write_timed_preset(&home);
    clat_core::test_support::seed_dsh_tui_journal(&home, &home, 400);

    // 起宿主（进程组，Drop 树级清理）。
    let mut child = OwnedDshHost::spawn(
        dsh_web_command()
            .env("DSH_HOME", &home)
            .env("DSH_AGENTS_HOME", home.join("agents"))
            .env("DSH_TELEMETRY_DISABLED", "1")
            .env("DEEPSEEK_API_KEY", "clat-local-fixture")
            .env("DEEPSEEK_BASE_URL", &provider.url)
            .current_dir(&home)
            .arg("--port")
            .arg(port.to_string())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .stdin(std::process::Stdio::null()),
    )
    .expect("spawn the live dsh web host");
    // 就绪行：`dsh web: http://127.0.0.1:P/?token=T`（research §2：
    // launch token 只打印一次）。stdout 句柄先取走，守卫后建（借用
    // 分离）。
    let stdout = child.take_stdout().expect("piped stdout");
    let _guard = DropGuard(Some(child), &home);
    let token = super::connect::wait_for_live_host(stdout, port, READY_TIMEOUT);

    // S1：token → cookie → 能力面。
    let cookie = exchange_token(port, &token).expect("live token exchange");
    assert!(cookie.starts_with("dsh-auth-"));
    assert_eq!(cookie.matches('=').count(), 1, "only one cookie name=value");
    let client = DshClient::new(port).with_cookie(&cookie);
    probe_typert(&client).expect("live capability probe");
    let native_connection =
        super::connect::ensure_native_online(port, "/nonexistent/dsh", Some(&home)).expect(
            "rc.5 native connection recognizes and authenticates to the already running host",
        );
    assert_eq!(native_connection.port, port);
    assert!(native_connection.child.is_none());
    let legacy_describe = client
        .call("host.describe", json!({}))
        .expect_err("rc.5 does not serve the legacy fingerprint");
    assert_eq!(legacy_describe.code, "http-404");
    let account = super::account::Action::Refresh
        .execute(&client, "en")
        .expect("native account state");
    assert_eq!(account.state.status, "signed-out");
    assert!(
        account.balance.is_none(),
        "an unsigned session has no wallet balance"
    );

    let presets = super::presets::list(&client).expect("native agent presets");
    assert!(
        presets
            .iter()
            .any(|preset| preset.id == "standard" && preset.broken.is_none())
    );
    let preset_session = super::presets::create(&client, &home.to_string_lossy(), "minimal")
        .expect("native preset create");
    let chosen = client
        .call(
            "session/projections",
            json!({"request": {"sessionId": preset_session}}),
        )
        .unwrap();
    assert_eq!(chosen["values"]["agentPreset"], "minimal");
    verify_host_settings(&client, &home);
    verify_web_settings(&client);
    verify_native_provider_credentials(&client);
    verify_native_provider_model_list(&client);

    // S2：会话面单发（载荷与 run_task 同源：args 包裹在传输缝、参数名
    // = TS 参数名——list(_request)/其余 request）。
    let list = client
        .call("session/list", json!({"_request": {}}))
        .expect("session/list");
    assert!(list.get("items").is_some(), "list shape: {list}");
    let created = client
        .call(
            "session/create",
            json!({"request": {"cwd": home.to_string_lossy(), "agentPreset": "standard"}}),
        )
        .expect("session/create");
    let session = created["sessionId"]
        .as_str()
        .expect("create returns sessionId")
        .to_owned();
    let renamed = client
        .call(
            "session/rename",
            json!({"request": {"sessionId": session, "title": "clat-live-e2e"}}),
        )
        .expect("session/rename");
    assert_eq!(renamed["title"], json!("clat-live-e2e"));
    let rows = super::files::list_sessions(&client).expect("native resume catalog");
    assert!(
        rows.iter().any(|row| row.session_id == session
            && row.workspace_path == home.to_string_lossy()
            && row.title.as_deref() == Some("clat-live-e2e")),
        "{rows:?}"
    );
    verify_model_catalog(&client, port, &session);
    verify_native_file_references(&client, &session, &home);
    verify_native_command_and_history(&client, &session);
    cross::exercise(&client, port, &cookie, &session);
    verify_dsh_skill_preview(&client, &session);
    let empty_fork = super::files::fork_session(&client, &session).unwrap_err();
    assert_eq!(empty_fork.code, "session/fork-unavailable");

    mcp_round_trip(&client, port, &cookie);
    jobs::exercise(&client, port, &cookie, &home);
    schedule::exercise(&client, &home);
    plugins::exercise(&client, &home);

    // S3：mux + follow 快照锚。
    let (events_tx, events_rx) = std::sync::mpsc::sync_channel(16);
    let epoch = Arc::new(AtomicU64::new(1));
    let controller =
        mux::open(port, &cookie, Some(&session), events_tx, 1, &epoch).expect("live mux opens");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut workspace = false;
    let mut subscribed = false;
    while !workspace || !subscribed {
        use super::{backend::DshEvent, frames::DshFrame, workspace::Frame};
        match events_rx.try_recv() {
            Ok(DshEvent::Frame {
                frame: DshFrame::Subscribed { .. },
                ..
            }) => subscribed = true,
            Ok(DshEvent::Frame {
                frame: DshFrame::Workspace(Frame::Baseline { .. }),
                ..
            }) => workspace = true,
            _ => {}
        }
        assert!(
            Instant::now() < deadline,
            "the live follow snapshot never anchored"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let completed_fork = model::exercise(
        &client,
        model::BusyPeer {
            other: &DshClient::new(port).with_cookie(&cookie),
            port,
            cookie: &cookie,
        },
        &session,
        &provider,
        &events_rx,
        &home,
    );
    verify_live_older_history(&client, session.as_str(), port, &controller);
    model::exercise_changes(&client, &session, &events_rx, &home);
    model::exercise_approval_delegation(&client, &session, &events_rx, &home, &controller);
    model::exercise_questions(&client, &session, &events_rx, &controller);
    model::exercise_plan_review(&client, &session, &events_rx, &controller);
    model::exercise_cancel(&client, &session, &provider, &events_rx);
    model::exercise_subagent(&client, &home, &provider);
    epoch.store(2, std::sync::atomic::Ordering::Release);
    drop(controller);
    workspace::exercise(&client, port, &cookie, &completed_fork);
    model::exercise_cross_client_approval(&client, port, &cookie, &home);
    questions::exercise(&client, port, &cookie, &home);
    verify_live_history_catch_up(&client, port, &cookie);
    let (fault_code, heartbeat_interval) = observe_mux_wire(port, &cookie);
    assert!(fault_code.starts_with("gateway/"), "{fault_code}");
    assert!(
        (Duration::from_secs(1)..=Duration::from_secs(4)).contains(&heartbeat_interval),
        "host heartbeat interval: {heartbeat_interval:?}"
    );
    eprintln!("live DSH mux: unknown endpoint={fault_code}, ping interval={heartbeat_interval:?}");
}

fn verify_model_catalog(client: &DshClient, mut port: u16, session: &str) {
    use super::backend::{DshTask, ModelScope, TaskReply, run_task};
    let mut client = client.clone();
    let mut run = |task| run_task(&task, &mut client, &mut port, None);
    let scope = ModelScope {
        session: session.into(),
        generation: 1,
    };
    let Some(TaskReply::ModelNames(names)) = run(DshTask::ModelNames) else {
        panic!("startup model name lookup failed");
    };
    let Some(TaskReply::Models {
        result: Ok(catalog),
        ..
    }) = run(DshTask::Models(scope.clone()))
    else {
        panic!("model picker lookup failed");
    };
    let provider = names["default"]["provider"]
        .as_str()
        .expect("default provider");
    let model = names["default"]["model"].as_str().expect("default model");
    for value in [&names, &catalog] {
        let group = value["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == provider)
            .expect("provider group");
        assert!(
            group["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == model && m["name"].as_str().is_some_and(|s| !s.is_empty()))
        );
    }
    let selected = run(DshTask::Select {
        scope,
        provider: provider.into(),
        model: model.into(),
        effort: None,
    });
    assert!(
        matches!(selected, Some(TaskReply::Selected { result: Ok(_), .. })),
        "{selected:?}"
    );
}

fn mcp_round_trip(client: &DshClient, port: u16, cookie: &str) {
    let (events_tx, events_rx) = std::sync::mpsc::sync_channel(32);
    let epoch = Arc::new(AtomicU64::new(1));
    let _mcp = mux::open(port, cookie, None, events_tx, 1, &epoch).expect("native MCP mux");
    mcp::exercise(client, &events_rx);
    mcp::exercise_http(client, &events_rx, || {
        let (tx, rx) = std::sync::mpsc::sync_channel(32);
        let second = mux::open(port, cookie, None, tx, 1, &epoch).expect("second MCP mux");
        mcp::expect_http_connected(&rx);
        drop(second);
    });
    epoch.store(2, std::sync::atomic::Ordering::Relaxed);
}

fn verify_native_file_references(client: &DshClient, session: &str, home: &std::path::Path) {
    let folder = "00 fixture docs";
    let nested = format!("{folder}/notes with spaces.md");
    std::fs::create_dir(home.join(folder)).unwrap();
    std::fs::write(home.join(&nested), "isolated fixture").unwrap();
    std::fs::write(home.join("probe with spaces.md"), "isolated fixture").unwrap();
    let root = super::references::list(client, session, "").expect("native root candidates");
    assert!(
        root.iter().any(|path| path == "probe with spaces.md"),
        "{root:?}"
    );
    let directory = format!("{folder}/");
    assert!(root.contains(&directory), "{root:?}");
    assert!(!root.contains(&nested), "{root:?}");
    let contents =
        super::references::list(client, session, &directory).expect("native directory candidates");
    assert_eq!(contents, vec![nested]);
}

fn verify_host_settings(client: &DshClient, home: &std::path::Path) {
    use super::settings::{DEFAULT_PRESET, Operation, PRESET_NAMESPACE, describe, mutate};

    let settings = describe(client).expect("read the native settings descriptor");
    assert!(settings.writable);
    let before = settings
        .namespaces
        .iter()
        .find(|section| section.ns == PRESET_NAMESPACE)
        .expect("default agent preset namespace");
    let path = [DEFAULT_PRESET.to_owned()];
    let saved = mutate(
        client,
        PRESET_NAMESPACE,
        before.revision,
        &path,
        Operation::Set(json!("minimal")),
    )
    .expect("save the default preset using one path edit");
    assert_eq!(saved.value[DEFAULT_PRESET], "minimal");
    assert!(saved.revision > before.revision);

    let conflict = mutate(
        client,
        PRESET_NAMESPACE,
        before.revision,
        &path,
        Operation::Set(json!("standard")),
    )
    .expect_err("a stale editor cannot overwrite the newer value");
    assert_eq!(conflict.code, "settings/conflict");
    let created = client
        .call(
            "session/create",
            json!({"request": {"cwd": home.to_string_lossy()}}),
        )
        .unwrap();
    let projection = client
        .call(
            "session/projections",
            json!({"request": {"sessionId": created["sessionId"]}}),
        )
        .unwrap();
    assert_eq!(projection["values"]["agentPreset"], "minimal");

    let restored = mutate(
        client,
        PRESET_NAMESPACE,
        saved.revision,
        &path,
        Operation::Unset,
    )
    .expect("remove the user override without replacing the section");
    assert!(restored.user.get(DEFAULT_PRESET).is_none());
    assert_eq!(restored.value["default"], before.value["default"]);
}

fn verify_native_provider_credentials(client: &DshClient) {
    use super::settings::{describe, providers};

    let settings = describe(client).expect("read settings for the model provider directory");
    let providers =
        providers::Catalog::read(client, &settings).expect("native model provider directory");
    assert!(providers.sections().any(|ns| ns.starts_with("llm-")));
    let advertised = settings
        .namespaces
        .iter()
        .flat_map(|section| providers.rows(section));
    assert!(
        advertised
            .into_iter()
            .any(|row| row.status.is_some_and(|status| status.configured))
    );

    let fixture_ref = "CLAT_DSH_FIXTURE_KEY";
    let fixture_value = "synthetic-key-only-isolated-host";
    let before = providers::describe_credentials(client, &[fixture_ref.to_owned()]).unwrap();
    assert!(!before[fixture_ref].configured);
    assert!(before[fixture_ref].writable);
    assert!(
        providers::write_credential(client, fixture_ref, Some(fixture_value.to_owned()))
            .unwrap()
            .configured
    );
    let descriptor = client
        .call("credentials/describe", json!({"refs": [fixture_ref]}))
        .unwrap();
    assert!(!descriptor.to_string().contains(fixture_value));
    assert!(
        !providers::write_credential(client, fixture_ref, None)
            .unwrap()
            .configured
    );
}

fn verify_native_provider_model_list(client: &DshClient) {
    use super::settings::{Action, Operation, Reply, describe, providers::Catalog};

    let snapshot = describe(client).expect("configured model settings");
    let providers = Catalog::read(client, &snapshot).unwrap();
    let directory = client
        .call("llm/listConfigurableProviders", json!({}))
        .unwrap();
    let provider = directory
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["provider"] == "deepseek-official")
        .unwrap();
    let section = snapshot
        .namespaces
        .iter()
        .find(|section| provider["settingsNs"] == section.ns)
        .unwrap();
    let path = vec!["models".to_owned()];
    assert!(providers.is_model_list(&section.ns, &path));
    assert!(section.user.get("models").is_none());
    let edit = |revision, operation| {
        Action::Edit {
            ns: section.ns.clone(),
            revision,
            path: path.clone(),
            operation,
        }
        .execute(client)
    };

    let configured = json!([{
        "id": "deepseek-v4-flash", "name": "Fixture model", "inputModalities": ["text"]
    }]);
    let Reply::Saved(initial) =
        edit(section.revision, Operation::Set(configured.clone())).expect("seed a declared model")
    else {
        panic!("expected the configured model list");
    };
    let mut edited = configured.clone();
    edited[0]["name"] = json!("CLAT isolated model edit");
    let Reply::Saved(saved) =
        edit(initial.revision, Operation::Set(edited.clone())).expect("native model list saved")
    else {
        panic!("expected updated settings namespace");
    };
    let reread = describe(client).unwrap();
    let updated = reread
        .namespaces
        .iter()
        .find(|row| row.ns == section.ns)
        .unwrap();
    assert_eq!(updated.value["models"], edited);
    assert_eq!(
        edit(initial.revision, Operation::Unset).unwrap_err().code,
        "settings/conflict"
    );
    let Reply::Saved(restored) = edit(saved.revision, Operation::Unset).unwrap() else {
        panic!("expected the restored settings namespace");
    };
    assert_eq!(restored.value["models"], section.value["models"]);
    assert!(restored.user.get("models").is_none());
}

fn write_skill_fixture(home: &std::path::Path) {
    let path = home.join(".agents/skills/clat-preview");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("SKILL.md"),
        "---\nname: clat-preview\ndescription: Skill catalog fixture\ndisable-model-invocation: true\n---\n\nLocal fixture instructions.\n").unwrap();
}

fn verify_dsh_skill_preview(client: &DshClient, session: &str) {
    use super::commands::{Catalog, preview_skill};
    let entries = Catalog::read(client, session).unwrap().skills.unwrap();
    let skill = entries
        .iter()
        .find(|entry| entry.name == "clat-preview")
        .expect("workspace skill in native catalog");
    assert_eq!(skill.model_invocable, Some(false));
    let preview =
        preview_skill(client, session, &skill.name).expect("native workspace skill preview");
    assert!(preview.eof);
    assert!(preview.text.contains("Local fixture instructions."));
    let missing = preview_skill(client, session, "missing-local-skill").unwrap_err();
    assert_eq!(missing.code, "skill-preview-unavailable");
}

fn verify_web_settings(client: &DshClient) {
    use crate::dsh::settings::{Action, Operation, Reply, describe, web};

    let Reply::Loaded {
        snapshot,
        web: Some(directory),
        ..
    } = (Action::Load { web_only: true })
        .execute(client)
        .expect("native web settings")
    else {
        panic!("missing provider directory")
    };
    assert!(!directory.search.is_empty());
    assert!(!directory.fetch.is_empty());
    let namespace = snapshot
        .namespaces
        .iter()
        .find(|row| row.ns == web::SELECTION_NS)
        .unwrap();
    let (field, provider) = [
        ("fetchProvider", &directory.fetch),
        ("searchProvider", &directory.search),
    ]
    .into_iter()
    .find_map(|(field, rows)| {
        let previous = namespace.value[field].as_str();
        rows.iter()
            .find(|row| Some(row.id.as_str()) != previous)
            .map(|row| (field, &row.id))
    })
    .expect("a provider choice distinct from the host default");
    let change = |revision, operation| Action::Edit {
        ns: web::SELECTION_NS.to_owned(),
        revision,
        path: vec![field.into()],
        operation,
    };
    let missing = change(
        namespace.revision,
        Operation::Set(json!("clat-fixture-unregistered")),
    )
    .execute(client)
    .unwrap_err();
    assert_eq!(missing.code, "settings/rejected");
    let Reply::Saved(updated) = change(namespace.revision, Operation::Set(json!(provider)))
        .execute(client)
        .expect("set a registered fetch provider")
    else {
        panic!("expected host as source")
    };
    let observed = describe(&client.clone())
        .unwrap()
        .namespaces
        .into_iter()
        .find(|row| row.ns == web::SELECTION_NS)
        .unwrap();
    assert_eq!(observed.user[field], *provider);
    assert_eq!(
        change(namespace.revision, Operation::Unset)
            .execute(client)
            .unwrap_err()
            .code,
        "settings/conflict"
    );
    let Reply::Saved(restored) = change(updated.revision, Operation::Unset)
        .execute(client)
        .expect("restore inherited routing")
    else {
        panic!("expected host as source")
    };
    assert!(restored.user.get(field).is_none());

    let api = snapshot
        .namespaces
        .iter()
        .find(|row| row.ns == web::API_NS)
        .unwrap();
    let Reply::Saved(billing) = (Action::Edit {
        ns: web::API_NS.to_owned(),
        revision: api.revision,
        path: vec!["searchBilling".into()],
        operation: Operation::Set(json!("api-key")),
    })
    .execute(client)
    .expect("set search billing") else {
        panic!("expected billing receipt")
    };
    assert_eq!(billing.value["searchBilling"], "api-key");
    assert_eq!(billing.value["fetchBilling"], api.value["fetchBilling"]);
}

fn verify_live_history_catch_up(client: &DshClient, port: u16, cookie: &str) {
    use super::backend::{DshTask, TaskReply, run_task};

    let session = "pty-performance";
    let epoch = Arc::new(AtomicU64::new(1));
    let (tx, _rx) = std::sync::mpsc::sync_channel(32);
    let follow = mux::open(port, cookie, Some(session), tx, 1, &epoch).unwrap();
    let result = run_task(
        &DshTask::CatchUpHistory {
            session: session.into(),
            generation: 1,
            after: 2_000,
        },
        &mut client.clone(),
        &mut 0,
        Some(&follow),
    );
    let Some(TaskReply::CatchUpHistory {
        result: Ok(page), ..
    }) = result
    else {
        panic!("native catch-up: {result:?}");
    };
    assert_eq!(page.first_seq, Some(2_001));
    assert_eq!(page.events.len(), 399);
    assert!(page.events.iter().map(|event| event.seq).eq(2_001..=2_399));
    epoch.store(2, std::sync::atomic::Ordering::Release);
}

fn verify_live_older_history(
    client: &DshClient,
    session: &str,
    mut port: u16,
    controller: &mux::MuxController,
) {
    use super::backend::{DshTask, OlderHistoryRequest, TaskReply, run_task};

    let before_seq = u64::try_from(
        controller
            .history_cursor(session)
            .expect("live follow cursor"),
    )
    .expect("a completed turn advances the cursor");
    let request = OlderHistoryRequest {
        id: uuid::Uuid::new_v4(),
        session: session.into(),
        generation: 1,
        before_seq,
    };
    let reply = run_task(
        &DshTask::OlderHistory(request.clone()),
        &mut client.clone(),
        &mut port,
        Some(controller),
    );
    let Some(TaskReply::OlderHistory {
        request: returned,
        result: Ok(page),
    }) = reply
    else {
        panic!("native older session page: {reply:?}");
    };
    assert_eq!(returned, request);
    assert!(page.events.iter().all(|event| event.seq < before_seq));
    assert!(
        page.events
            .iter()
            .any(|event| event.event_type == "user/message")
    );
}

fn verify_native_command_and_history(client: &DshClient, session: &str) {
    use super::commands::{Catalog, CommandOutcome, Submission, submit};
    let catalog = Catalog::read(client, session).expect("native command catalog");
    assert!(
        catalog
            .commands
            .iter()
            .any(|command| command.name == "compact")
    );
    assert!(
        catalog.skills.is_ok(),
        "the published skill catalog shape is readable"
    );
    let presets = client
        .call("permissionPresets/catalog", json!({}))
        .expect("permission catalog");
    assert!(
        presets["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| option["value"] == "read-only")
    );
    assert!(
        matches!(submit(client, session, "/permission read-only").expect("native permission execution"),
        Submission::Executed(execution) if matches!(execution.result, CommandOutcome::Success { .. }))
    );
    let projections = client
        .call(
            "session/projections",
            json!({"request": {"sessionId": session}}),
        )
        .expect("session projection snapshot");
    assert_eq!(
        projections["values"]["permissions"]["currentValue"],
        json!("read-only")
    );
    let page = client
        .call(
            "session/events",
            json!({"request": {
                "address": {"kind": "session", "sessionId": session}, "maxMessages": 20
            }}),
        )
        .expect("native session/events page");
    let events = page["records"].as_array().expect("history records");
    assert!(
        events
            .iter()
            .any(|record| record["event"]["type"] == "command/done")
    );
    assert!(
        events
            .iter()
            .all(|record| record["event"]["type"] != "user/message")
    );
}

fn probe_mux_socket(port: u16, cookie: &str) -> std::net::TcpStream {
    use crate::dsh::ws;
    use std::io::Write as _;
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).expect("mux TCP");
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("probe timeout");
    let key = ws::base64_encode(&ws::uuid_key_bytes());
    let request = format!(
        "GET /api/remote.mux HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\nCookie: {cookie}\r\n\r\n"
    );
    socket.write_all(request.as_bytes()).expect("mux request");
    let mut header = Vec::new();
    let mut byte = [0u8; 1];
    while !header.ends_with(b"\r\n\r\n") {
        socket.read_exact(&mut byte).expect("mux response header");
        header.push(byte[0]);
        assert!(header.len() < 4096, "bounded mux handshake");
    }
    ws::verify_handshake(&String::from_utf8_lossy(&header), &key).expect("101 accept");
    socket
}

/// 独立原始 WS 探针：验证带 cookie 的 101、逻辑流错误形状和服务端
/// ping 周期。只返回结构数据，不泄露 launch token 或签名 cookie。
fn observe_mux_wire(port: u16, cookie: &str) -> (String, Duration) {
    use crate::dsh::ws::{self, FrameAssembler, WsMessage};
    use std::io::Write as _;
    let mut socket = probe_mux_socket(port, cookie);
    socket
        .write_all(&ws::encode_client_text(
            &json!({"type":"open", "streamId":"bad", "endpoint":"session/notAMethod",
                "payload":{"args":{}}})
            .to_string(),
        ))
        .expect("bad stream open");
    let mut assembler = FrameAssembler::new();
    let mut buffer = [0u8; 4096];
    let mut fault_code = None;
    let mut first_ping = None;
    let mut interval = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while (fault_code.is_none() || interval.is_none()) && Instant::now() < deadline {
        let read = socket.read(&mut buffer).expect("mux probe read");
        assert!(read > 0, "host closed mux before probe completed");
        for message in assembler.push(&buffer[..read]).expect("WS frame") {
            match message {
                WsMessage::Text(text) => {
                    let frame: serde_json::Value = serde_json::from_str(&text).expect("mux JSON");
                    if frame["type"] == "error" && frame["streamId"] == "bad" {
                        fault_code = frame["error"]["code"].as_str().map(str::to_owned);
                    }
                }
                WsMessage::Ping(payload) => {
                    let now = Instant::now();
                    if let Some(first) = first_ping {
                        interval = Some(now.duration_since(first));
                    } else {
                        first_ping = Some(now);
                    }
                    socket
                        .write_all(&ws::encode_client_pong(&payload))
                        .expect("pong");
                }
                WsMessage::Closed(reason) | WsMessage::Failed(reason) => {
                    panic!("mux probe closed: {reason}")
                }
            }
        }
    }
    (
        fault_code.expect("error code"),
        interval.expect("two pings"),
    )
}

fn bunx_available() -> bool {
    std::process::Command::new("bunx")
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// First attach with only the browser-session record created by DSH itself.
/// Never use the launch token or open the index before connecting.
#[test]
#[ignore = "live: set CLAT_LIVE_DSH_E2E=1 with bunx available"]
fn live_minted_cookie_connects_to_a_real_host() {
    use crate::dsh::connect::{ConnectFailure, ensure_native_online};
    if std::env::var("CLAT_LIVE_DSH_E2E").ok().as_deref() != Some("1") {
        eprintln!("live_minted_cookie: not armed (set CLAT_LIVE_DSH_E2E=1)");
        return;
    }
    if std::env::var_os("CLAT_DSH_TEST_BIN").is_none() && !bunx_available() {
        eprintln!("live_minted_cookie: bunx not found — skipping");
        return;
    }
    let home = std::env::temp_dir().join(format!(
        "clat-dsh-live-mint-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&home).expect("temp DSH_HOME");
    #[cfg(unix)]
    let home = home.canonicalize().expect("physical DSH home");
    write_skill_fixture(&home);
    // 起宿主（读同一 DSH_HOME）；就绪即弃 token——本腿只允许走铸
    // cookie 通路。
    let scratch = std::net::TcpListener::bind("127.0.0.1:0").expect("scratch port");
    let port = scratch.local_addr().expect("addr").port();
    drop(scratch);
    let mut child = OwnedDshHost::spawn(
        dsh_web_command()
            .env("DSH_HOME", &home)
            .env("DSH_TELEMETRY_DISABLED", "1")
            .current_dir(&home)
            .arg("--port")
            .arg(port.to_string())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .stdin(std::process::Stdio::null()),
    )
    .expect("spawn the live dsh web host");
    let stdout = child.take_stdout().expect("piped stdout");
    let _guard = DropGuard(Some(child), &home);
    // RC2 can return 401 before the credential provider is even initialized.
    drop(super::connect::wait_for_live_host(
        stdout,
        port,
        READY_TIMEOUT,
    ));

    match ensure_native_online(port, "/nonexistent/dsh", Some(&home)) {
        Ok(online) => {
            assert_eq!(online.port, port);
            assert!(
                online
                    .cookie
                    .as_deref()
                    .is_some_and(|c| c.starts_with("dsh-auth-"))
            );
            assert!(online.child.is_none(), "a foreign live host is never owned");
        }
        Err(ConnectFailure::Failed(message)) => {
            panic!("the real host must accept our minted cookie: {message}");
        }
        other => panic!("expected an Online or Failed, got {other:?}"),
    }
}

/// 树级清理 + 临时家目录回收（连失败路径也不留孤儿/垃圾）。
struct DropGuard<'a>(Option<OwnedDshHost>, &'a std::path::Path);

impl Drop for DropGuard<'_> {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            let _ = child.terminate();
        }
        let _ = std::fs::remove_dir_all(self.1);
    }
}
