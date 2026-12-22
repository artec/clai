//! ATLink 原生集成不变量测试套件：
//! 1. 手机发起回合实时同屏到本地 SSE 订阅者，并承接电脑端已有会话；
//! 2. 双面首答即赢权限抢答（本地先答转发 LocalPermissionCommand / 远端先答关闭本地弹窗 / fail-closed）；
//! 3. Host RPC 绑定状态、策略、接收开关、空闲回收保护与解绑清理；
//! 4. 远端 4001 token_revoked 自动关闭接收开关并广播通知；
//! 5. Web 非阻塞绑定状态机（QR 无 userCode、SAS 核对落盘、拒绝不落盘、秒级取消）。

use super::super::approver;
use super::super::remote::RemoteLocale;
use super::super::state::ServeShared;
use super::backend::ClatAtlinkBackend;
use super::bind_flow::{WebBindPhase, WebBindSession, WebBindStartConfig};
use super::link::{AtlinkProbe, handle_runner_exit};
use super::rpc;
use crate::i18n::{Locale, LocaleContext};
use crate::im::atlink::seed_bound_identity;
use crate::test_support::{
    TestBehavior, TestProviderPlugin, cleanup_tree, configure_test_model, roots,
};
use crate::{BootstrapApplication, Project};
use atlink_client::{AgentBackend, ClientError, LocalPermissionCommand, TurnStreamEvent};
use atlink_core::{
    AssuranceLevel, Ed25519KeyPair, ErrorDisposition, LocalDecisionSource, PermissionOptionKind,
    crypto::sign_bind_confirm,
};
use serde_json::{Map, Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

fn build_test_shared(tag: &str, behavior: TestBehavior) -> (PathBuf, PathBuf, Arc<ServeShared>) {
    let (storage, project_root) = roots(tag);
    std::fs::create_dir_all(&project_root).unwrap();
    let app = BootstrapApplication::open(Project::new(&project_root), storage.clone())
        .unwrap()
        .with_permission_modes()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
        .unwrap();
    configure_test_model(&app);
    let shared = Arc::new(ServeShared::new(Arc::new(Mutex::new(app)), "tok".into(), 0));
    (storage, project_root, shared)
}

fn run_prompt_to(
    backend: &mut ClatAtlinkBackend,
    session_id: &str,
    delivery_id: &str,
    text: &str,
) -> String {
    let mut emit = |_event: TurnStreamEvent| {};
    let mut req_perm = |_req| Ok("reject_once".to_owned());
    backend
        .run_prompt(
            json!({
                "sessionId": session_id,
                "deliveryId": delivery_id,
                "prompt": [{ "type": "text", "text": text }]
            }),
            &mut emit,
            &mut req_perm,
        )
        .unwrap()
}

fn call_rpc(shared: &Arc<ServeShared>, method: &str, params: Value) -> Result<Value, String> {
    let map: Map<String, Value> = params.as_object().cloned().unwrap_or_default();
    rpc::dispatch(method, &map, shared)
        .expect("method handled by atlink rpc")
        .map_err(|error| error.message)
}

#[test]
fn shared_session_streams_live_to_local_sse_and_continues_existing_session() {
    let (storage, project_root, shared) =
        build_test_shared("atlink-shared-session", TestBehavior::Success);
    let (local_perm_tx, _local_perm_rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut backend = ClatAtlinkBackend::new(Arc::clone(&shared), locale, local_perm_tx);

    // 1. 先检查 initialize 能力声明（不含任何私密字段，且声明列项目与列会话能力）
    let init = backend.initialize(json!({ "protocolVersion": 1 })).unwrap();
    assert_eq!(init["agentInfo"]["name"], "clat");
    assert_eq!(
        init["agentCapabilities"]["_meta"]["cn.at/attachments"],
        true
    );
    assert_eq!(init["agentCapabilities"]["loadSession"], true);
    assert_eq!(
        init["agentCapabilities"]["_meta"][atlink_core::wire::CAP_PROJECTS_LIST],
        true
    );
    assert_eq!(
        init["agentCapabilities"]["_meta"][atlink_core::wire::CAP_SESSIONS_LIST],
        true
    );

    // 2. 未授权的外部目录必须被拒绝（虚拟路径围栏）
    assert!(
        backend.create_session(json!({ "cwd": "/etc" })).is_err(),
        "未挂载目录必须被拒绝"
    );

    // 3. 在默认项目目录建会话并挂本地 SSE 订阅者，验证手机消息实时同屏到本地端
    let created = backend
        .create_session(json!({ "cwd": project_root.to_string_lossy() }))
        .unwrap();
    let session_id = created["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(shared.atlink_mapped_chats.load(Ordering::Acquire), 1);
    let (_sub_id, sse_rx, _) = shared.register_replay_subscriber();

    let mut remote_deltas = String::new();
    let mut emit = |ev: TurnStreamEvent| {
        if let TurnStreamEvent::TextDelta(delta) = ev {
            remote_deltas.push_str(&delta);
        }
    };
    let mut req_perm = |_req| Ok("reject_once".to_owned());
    let stop_reason = backend
        .run_prompt(
            json!({
                "sessionId": session_id,
                "deliveryId": "del-sync-1",
                "prompt": [{ "type": "text", "text": "hello from phone" }]
            }),
            &mut emit,
            &mut req_perm,
        )
        .unwrap();

    assert_eq!(stop_reason, "end_turn");
    assert!(!remote_deltas.trim().is_empty(), "远端必须收到完整正文");

    // 校验本地 SSE 订阅者同时收到实时事件帧和 prompt.settled 终态帧
    let mut saw_event = false;
    let mut saw_settled = false;
    while let Ok(frame) = sse_rx.try_recv() {
        if frame.event == "event" {
            saw_event = true;
        }
        if frame.event == "prompt.settled" {
            saw_settled = true;
        }
    }
    assert!(saw_event, "电脑端本地 SSE 必须实时收到 RunEvent 流");
    assert!(saw_settled, "电脑端本地 SSE 必须收到 prompt.settled 收尾帧");

    // 4. 再次 create_session 时应自动承接该工作区当前活跃会话（电脑 <-> 手机续聊连续性）
    let current_sid = shared
        .app
        .lock()
        .unwrap()
        .current_session_id()
        .map(|id| id.as_str().to_owned())
        .expect("回合落盘后必须有持久化 session_id");
    let query = atlink_core::wire::ext::HistoryRequest {
        project_id: "default".into(),
        session_id: session_id.clone(),
        before_seq: None,
        limit: 20,
    };
    let reader = shared.app.lock().unwrap().history_reader();
    let page = reader.remote_history(&query, &current_sid).unwrap();
    assert_eq!(page.turns.len(), 1);
    assert_eq!(page.turns[0].delivery_id.as_deref(), Some("del-sync-1"));
    assert_eq!(page.turns[0].question, "hello from phone");
    let reused = backend
        .create_session(json!({ "cwd": project_root.to_string_lossy() }))
        .unwrap();
    assert_eq!(reused["sessionId"].as_str(), Some(current_sid.as_str()));

    // 5. 显式传入 cn.at/forceNewSession=true 时必须创建全新会话，且 list_sessions 仅返回元数据并能切回旧会话
    let forced_new = backend
        .create_session(json!({
            "cwd": project_root.to_string_lossy(),
            "_meta": { atlink_core::wire::META_FORCE_NEW_SESSION: true }
        }))
        .unwrap();
    let forced_sid = forced_new["sessionId"].as_str().unwrap().to_owned();
    assert_ne!(
        forced_sid, current_sid,
        "显式新建必须产生不同于旧会话的 sessionId"
    );

    let sessions = backend
        .list_sessions(&project_root.to_string_lossy())
        .unwrap()
        .expect("CLAT 后端必须返回会话目录");
    assert!(
        sessions
            .iter()
            .any(|s| s.session_id == current_sid && s.turns >= 1),
        "会话目录必须包含已完成的历史会话元数据"
    );
    assert!(
        backend.list_sessions("/etc").is_err(),
        "未授权外部目录必须拒绝列举会话"
    );

    let reloaded = backend
        .load_or_resume_session(
            "session/load",
            json!({
                "cwd": project_root.to_string_lossy(),
                "sessionId": current_sid
            }),
        )
        .unwrap();
    assert_eq!(reloaded["sessionId"].as_str(), Some(current_sid.as_str()));

    cleanup_tree(&storage);
    cleanup_tree(&project_root);
}

#[test]
fn listed_sessions_restore_atlink_route_mapping_after_restart() {
    let (storage, project_root, shared) =
        build_test_shared("atlink-listed-session-route", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut initial = ClatAtlinkBackend::new(Arc::clone(&shared), locale, tx);
    let created = initial
        .create_session(json!({ "cwd": project_root.to_string_lossy() }))
        .unwrap();
    let created_id = created["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(
        run_prompt_to(&mut initial, &created_id, "del-listed-seed", "seed"),
        "end_turn"
    );
    let session_id = shared
        .app
        .lock()
        .unwrap()
        .current_session_id()
        .map(|id| id.as_str().to_owned())
        .expect("seed prompt must materialize a durable session");

    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut restarted = ClatAtlinkBackend::new(Arc::clone(&shared), locale, tx);
    assert!(restarted.route_for_session(&session_id).is_none());
    restarted
        .list_sessions(&project_root.to_string_lossy())
        .unwrap()
        .expect("CLAT backend must list sessions");
    let route = restarted
        .route_for_session(&session_id)
        .expect("listed sessions must retain their project route after reconnect");
    assert!(Arc::ptr_eq(&route, &shared));
    assert_eq!(
        run_prompt_to(&mut restarted, &session_id, "del-after-restart", "continue"),
        "end_turn"
    );
    let (other_storage, other_root, other) =
        build_test_shared("conflicting-route", TestBehavior::Success);
    restarted.track_session_route(session_id.clone(), other.clone());
    assert_eq!(
        run_prompt_to(&mut restarted, &session_id, "del-conflict", "stop"),
        "cancelled"
    );
    assert!(other.app.lock().unwrap().current_session_id().is_none());
    drop(other);
    cleanup_tree(&other_storage);
    cleanup_tree(&other_root);

    drop(restarted);
    drop(initial);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&project_root);
}

#[test]
fn prompt_switches_to_requested_existing_session_instead_of_current_selection() {
    let (storage, project_root, shared) =
        build_test_shared("atlink-prompt-session-target", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut backend = ClatAtlinkBackend::new(Arc::clone(&shared), locale, tx);
    let first = backend
        .create_session(json!({ "cwd": project_root.to_string_lossy() }))
        .unwrap();
    let first_alias = first["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(
        run_prompt_to(&mut backend, &first_alias, "del-first-seed", "seed first"),
        "end_turn"
    );
    let first_sid = shared
        .app
        .lock()
        .unwrap()
        .current_session_id()
        .map(|id| id.as_str().to_owned())
        .expect("first prompt must materialize a durable session");
    let second = backend
        .create_session(json!({
            "cwd": project_root.to_string_lossy(),
            "_meta": { atlink_core::wire::META_FORCE_NEW_SESSION: true }
        }))
        .unwrap();
    let second_alias = second["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(
        run_prompt_to(
            &mut backend,
            &second_alias,
            "del-second-seed",
            "seed second"
        ),
        "end_turn"
    );
    let second_sid = shared
        .app
        .lock()
        .unwrap()
        .current_session_id()
        .map(|id| id.as_str().to_owned())
        .expect("second prompt must materialize a durable session");
    assert_ne!(first_sid, second_sid);

    // 在附件准备完成、即将启动模型的确定时刻，模拟电脑切回第二个会话。
    let desktop = shared.clone();
    let second = second_sid.clone();
    backend.before_start = Some(Box::new(move || {
        let mut app = desktop.app.lock().unwrap();
        app.switch_session(crate::SessionId::new(second)).unwrap();
        desktop.advance_selection_generation();
    }));
    let stop_reason = run_prompt_to(
        &mut backend,
        &first_sid,
        "del-target-1",
        "continue the older session",
    );
    assert_eq!(stop_reason, "end_turn");
    assert_eq!(
        shared
            .app
            .lock()
            .unwrap()
            .current_session_id()
            .as_ref()
            .map(|id| id.as_str().to_owned()),
        Some(first_sid.clone())
    );
    let listed = backend
        .list_sessions(&project_root.to_string_lossy())
        .unwrap()
        .unwrap();
    let turns = |id: &str| {
        listed
            .iter()
            .find(|session| session.session_id == id)
            .map(|session| session.turns)
            .unwrap()
    };
    assert_eq!(turns(&first_sid), 2);
    assert_eq!(turns(&second_sid), 1);
    assert_eq!(
        run_prompt_to(&mut backend, &second_alias, "del-alias", "go back"),
        "end_turn"
    );
    assert_eq!(
        shared
            .app
            .lock()
            .unwrap()
            .current_session_id()
            .unwrap()
            .as_str(),
        second_sid
    );

    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&project_root);
}

#[test]
fn dual_approver_local_workbench_wins_and_forwards_local_permission_command() {
    let (storage, project_root, shared) =
        build_test_shared("atlink-perm-local-win", TestBehavior::RunCommandNetwork);
    let (local_perm_tx, local_perm_rx) = mpsc::channel::<LocalPermissionCommand>();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut backend = ClatAtlinkBackend::new(Arc::clone(&shared), locale, local_perm_tx);

    let created = backend
        .create_session(json!({ "cwd": project_root.to_string_lossy() }))
        .unwrap();
    let session_id = created["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(shared.atlink_mapped_chats.load(Ordering::Acquire), 1);
    let (_sub_id, sse_rx, _) = shared.register_replay_subscriber();

    // 另起线程扮演电脑端 CLAT Web/Desktop：一收到 approval.requested 立即点击允许
    let shared_local = Arc::clone(&shared);
    let local_ui = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(frame) = sse_rx.recv_timeout(Duration::from_millis(50))
                && frame.event == "approval.requested"
            {
                let payload: Value = serde_json::from_str(&frame.data).unwrap();
                let rpc_id = payload["ctl"]["rpc_id"].as_str().unwrap().to_owned();
                let mut params = Map::new();
                params.insert("rpcId".into(), Value::String(rpc_id.clone()));
                params.insert("decision".into(), Value::String("allow".into()));
                approver::respond(&shared_local, &params).unwrap();
                return rpc_id;
            }
        }
        panic!("本地 SSE 未收到 approval.requested");
    });

    // 远端回调等待 local_perm_rx 抢答信号（模拟 atlink-client 收到 LocalPermissionCommand 后解阻塞）
    let observed_perm_id = Arc::new(Mutex::new(None::<String>));
    let observed_clone = Arc::clone(&observed_perm_id);
    let mut emit = |_ev: TurnStreamEvent| {};
    let mut req_perm = |req: atlink_client::BackendPermissionRequest| {
        // 核验严禁向远端暴露 allow_always 且摘要绝不泄露原始 run_command 名称
        assert!(
            req.options
                .iter()
                .all(|opt| opt.kind != PermissionOptionKind::AllowAlways)
        );
        assert!(!req.summary_text.contains("run_command"));
        let pid = req
            .perm_request_id
            .clone()
            .expect("必须透传 perm_request_id");
        *observed_clone.lock().unwrap() = Some(pid.clone());
        let cmd = local_perm_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("本地抢答后必须收到 LocalPermissionCommand");
        assert_eq!(cmd.perm_request_id, pid);
        assert_eq!(cmd.source, LocalDecisionSource::LocalWorkbench);
        assert_eq!(cmd.option_id, "allow_once");
        Ok(cmd.option_id)
    };

    let stop_reason = backend
        .run_prompt(
            json!({
                "sessionId": session_id,
                "deliveryId": "del-perm-local",
                "prompt": [{ "type": "text", "text": "run network command" }]
            }),
            &mut emit,
            &mut req_perm,
        )
        .unwrap();
    assert_eq!(stop_reason, "end_turn");

    let local_rpc_id = local_ui.join().unwrap();
    assert_eq!(
        observed_perm_id.lock().unwrap().as_deref(),
        Some(local_rpc_id.as_str()),
        "本机 pending 表与远端审批帧必须共享同一 perm_request_id"
    );
    assert!(
        shared.pending.lock().unwrap().is_empty(),
        "审批结束后本机 pending 表必须清空"
    );

    cleanup_tree(&storage);
    cleanup_tree(&project_root);
}

#[test]
fn dual_approver_remote_owner_wins_and_dismisses_local_pending_prompt() {
    let (storage, project_root, shared) =
        build_test_shared("atlink-perm-remote-win", TestBehavior::RunCommandNetwork);
    let (local_perm_tx, _local_perm_rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::English));
    let mut backend = ClatAtlinkBackend::new(Arc::clone(&shared), locale, local_perm_tx);

    let created = backend
        .create_session(json!({ "cwd": project_root.to_string_lossy() }))
        .unwrap();
    let session_id = created["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(shared.atlink_mapped_chats.load(Ordering::Acquire), 1);
    let (_sub_id, sse_rx, _) = shared.register_replay_subscriber();

    let mut emit = |_ev: TurnStreamEvent| {};
    let mut req_perm = |req: atlink_client::BackendPermissionRequest| {
        assert!(req.perm_request_id.is_some());
        Ok("allow_once".to_owned())
    };
    let stop_reason = backend
        .run_prompt(
            json!({
                "sessionId": session_id,
                "deliveryId": "del-perm-remote",
                "prompt": [{ "type": "text", "text": "run network command" }]
            }),
            &mut emit,
            &mut req_perm,
        )
        .unwrap();
    assert_eq!(stop_reason, "end_turn");
    assert!(shared.pending.lock().unwrap().is_empty());

    // 本地 SSE 应依次收到 approval.requested 与 approval_resolved 撤回通知
    let mut saw_requested = false;
    let mut saw_resolved = false;
    while let Ok(frame) = sse_rx.try_recv() {
        if frame.event == "approval.requested" {
            saw_requested = true;
        }
        if frame.event == "notice" && frame.data.contains("approval_resolved") {
            saw_resolved = true;
        }
    }
    assert!(saw_requested && saw_resolved);

    cleanup_tree(&storage);
    cleanup_tree(&project_root);
}

#[test]
fn atlink_rpc_status_policy_connection_unbind_and_revoked_exit_invariants() {
    let (storage, project_root, shared) =
        build_test_shared("atlink-rpc-lifecycle", TestBehavior::Success);
    let probe = Arc::new(AtlinkProbe {
        started: AtomicUsize::new(0),
    });
    shared.install_atlink_probe(Arc::clone(&probe));

    // 未绑定状态检查：严禁返回任何 token/secret 字段，开启接收必须报错
    let initial = call_rpc(&shared, "atlink.binding.status", json!({})).unwrap();
    assert_eq!(initial["bound"], false);
    assert_eq!(initial["paired_users"], 0);
    assert_eq!(initial["mapped_chats"], 0);
    assert_eq!(initial["receiving"], false);
    assert_eq!(initial["online"], false);
    assert!(
        call_rpc(
            &shared,
            "atlink.connection.set",
            json!({ "receiving": true })
        )
        .is_err()
    );

    // 写入合法隔离状态目录凭据后验证连接启动、空闲回收保护、策略持久化与 4001 收口
    let state_dir = shared.app.lock().unwrap().atlink_state_dir();
    seed_bound_identity(&state_dir, "https://link.at.cn");
    shared
        .app
        .lock()
        .unwrap()
        .record_atlink_bound("测试 Mac")
        .unwrap();

    let status = call_rpc(&shared, "atlink.binding.status", json!({})).unwrap();
    let status_text = serde_json::to_string(&status).unwrap();
    assert_eq!(status["bound"], true);
    assert_eq!(status["owner_key_count"], 1);
    assert_eq!(status["paired_users"], 1);
    assert_eq!(status["mapped_chats"], 0);
    assert!(!status_text.contains("secret_agent_token_never_leak"));

    let connected = call_rpc(
        &shared,
        "atlink.connection.set",
        json!({ "receiving": true }),
    )
    .unwrap();
    assert_eq!(connected["receiving"], true);
    assert_eq!(connected["online"], true);
    assert_eq!(probe.started.load(Ordering::SeqCst), 1);
    assert!(
        !shared.is_idle_for_reclaim(),
        "活跃 ATLink 连接必须阻止空闲项目卸载"
    );

    // 策略切换持久化并平滑重启连接
    let policy = call_rpc(
        &shared,
        "atlink.policy.set",
        json!({ "detailLevel": "detailed", "strictZeroHubTcb": true }),
    )
    .unwrap();
    assert_eq!(policy["detail_level"], "detailed");
    assert_eq!(policy["strict_zero_hub_tcb"], true);
    assert_eq!(probe.started.load(Ordering::SeqCst), 2);

    // 模拟 4001 token_revoked：自动关闭 receiving 开关并向前端广播 atlink_revoked
    let (_sub_id, sse_rx, _) = shared.register_replay_subscriber();
    handle_runner_exit(
        &shared,
        Err(ClientError::WebSocketClosed {
            code: Some(4001),
            reason: "token_revoked".into(),
            disposition: ErrorDisposition::FailClosedRevoked,
        }),
    );
    assert!(!shared.app.lock().unwrap().atlink_receiving().unwrap());
    let mut saw_revoked = false;
    while let Ok(frame) = sse_rx.try_recv() {
        if frame.event == "notice" && frame.data.contains("atlink_revoked") {
            saw_revoked = true;
        }
    }
    assert!(saw_revoked);

    // 显式解绑要求精确 confirm，并彻底清理 identity.json 与 ledger
    assert!(
        call_rpc(
            &shared,
            "atlink.binding.unbind",
            json!({ "confirm": "wrong" })
        )
        .is_err()
    );
    let unbound = call_rpc(
        &shared,
        "atlink.binding.unbind",
        json!({ "confirm": "unbind-atlink" }),
    )
    .unwrap();
    assert_eq!(unbound["bound"], false);
    assert!(!state_dir.join(atlink_client::IDENTITY_FILE_NAME).exists());

    cleanup_tree(&storage);
    cleanup_tree(&project_root);
}

#[test]
fn web_bind_session_enforces_qr_isolation_sas_confirm_and_fast_cancel() {
    let (storage, _project_root) = roots("atlink-web-bind");
    std::fs::create_dir_all(&storage).unwrap();
    let (_, owner_kp) = Ed25519KeyPair::generate().unwrap();
    let owner_pub = owner_kp.public_key();
    let confirmed_flag = Arc::new(AtomicBool::new(false));
    let spoof_aal2 = Arc::new(AtomicBool::new(false));
    let stop_server = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let hub_url = format!("http://{addr}");

    let hub_url_bg = hub_url.clone();
    let confirmed_bg = Arc::clone(&confirmed_flag);
    let spoof_bg = Arc::clone(&spoof_aal2);
    let stop_bg = Arc::clone(&stop_server);
    let host_pub_slot: Arc<Mutex<Option<atlink_core::Ed25519PublicKey>>> =
        Arc::new(Mutex::new(None));
    let host_pub_bg = Arc::clone(&host_pub_slot);

    let server = thread::spawn(move || {
        while !stop_bg.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let req = read_http_request(&mut stream);
            let body_str = req.split("\r\n\r\n").nth(1).unwrap_or("{}");
            let resp_body = if req.starts_with("POST /link/v0/device/authorize ") {
                let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                if let Some(hex) = parsed.get("hostSigningPubKey").and_then(Value::as_str)
                    && let Ok(pk) = atlink_core::Ed25519PublicKey::from_hex(hex)
                {
                    *host_pub_bg.lock().unwrap() = Some(pk);
                }
                json!({
                    "deviceCode": "dev_mock_1",
                    "userCode": "ABCD-EFGH",
                    "verificationUri": format!("{hub_url_bg}/device"),
                    "qrHandle": "opaque_qr_handle_999",
                    "expiresIn": 300,
                    "pollInterval": 5
                })
            } else if confirmed_bg.load(Ordering::Acquire) {
                let host_pub = host_pub_bg.lock().unwrap().unwrap();
                let sig = sign_bind_confirm(&owner_kp, &host_pub, AssuranceLevel::Aal1HubHosted);
                let claimed = if spoof_bg.load(Ordering::Acquire) {
                    Value::String("aal2_independent".into())
                } else {
                    Value::Null
                };
                json!({
                    "status": "confirmed",
                    "agentId": "ag_web_bound",
                    "agentToken": "tok_web_bound",
                    "discoveryUrl": format!("{hub_url_bg}/link/v0/endpoint"),
                    "ownerApprovalPubKey": owner_pub.to_hex_lower(),
                    "bindConfirmSigBase64": sig.to_base64(),
                    "claimedAssuranceLevel": claimed
                })
            } else {
                json!({ "status": "pending" })
            };
            let payload = serde_json::to_string(&resp_body).unwrap();
            let http = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            let _ = stream.write_all(http.as_bytes());
        }
    });

    // 1. 取消路径：核验 QR 链接不含 userCode 且 cancel 在 1 秒内秒退
    let dir_cancel = storage.join("cancel-dir");
    let (mut sess_cancel, phase) = WebBindSession::start(WebBindStartConfig {
        state_dir: dir_cancel.clone(),
        hub_url: hub_url.clone(),
        machine_label: "CLAT-Cancel".into(),
        allow_loopback: true,
        poll_interval_override_ms: Some(5_000),
        auto_confirm: true,
        on_confirmed: None,
    })
    .unwrap();
    match phase {
        WebBindPhase::WaitingMobile {
            user_code,
            qr_convenience_url,
            qr_svg,
            ..
        } => {
            assert_eq!(user_code, "ABCD-EFGH");
            assert!(!qr_convenience_url.contains("ABCD"));
            assert!(qr_convenience_url.contains("h=opaque_qr_handle_999"));
            assert!(qr_svg.contains("<svg"));
        }
        other => panic!("预期 WaitingMobile，实际 {other:?}"),
    }
    let t0 = Instant::now();
    sess_cancel.cancel();
    assert!(t0.elapsed() < Duration::from_secs(2));
    assert!(!dir_cancel.join(atlink_client::IDENTITY_FILE_NAME).exists());

    // 2. 正常托管流自动确认 + 自动开启接收：零二次点击即落盘并激活长连接
    let (auto_storage, auto_project, auto_shared) =
        build_test_shared("atlink-auto-activate", TestBehavior::Success);
    let probe = Arc::new(AtlinkProbe {
        started: AtomicUsize::new(0),
    });
    auto_shared.install_atlink_probe(Arc::clone(&probe));
    let auto_dir = auto_shared.app.lock().unwrap().atlink_state_dir();
    let auto_cb = Arc::clone(&auto_shared);
    let (sess_auto, _) = WebBindSession::start(WebBindStartConfig {
        state_dir: auto_dir.clone(),
        hub_url: hub_url.clone(),
        machine_label: "CLAT-Auto".into(),
        allow_loopback: true,
        poll_interval_override_ms: Some(50),
        auto_confirm: true,
        on_confirmed: Some(Box::new(move |label| {
            rpc::activate_bound_connection(&auto_cb, label)
        })),
    })
    .unwrap();
    confirmed_flag.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match sess_auto.poll() {
            WebBindPhase::Confirmed { .. } => break,
            WebBindPhase::WaitingMobile { .. } if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(30));
            }
            other => panic!("自动确认路径异常：{other:?}"),
        }
    }
    let auto_status = call_rpc(&auto_shared, "atlink.binding.status", json!({})).unwrap();
    assert_eq!(auto_status["bound"], true);
    assert_eq!(auto_status["receiving"], true);
    assert_eq!(auto_status["online"], true);
    assert_eq!(auto_status["paired_users"], 1);
    assert_eq!(probe.started.load(Ordering::SeqCst), 1);
    assert!(auto_dir.join(atlink_client::IDENTITY_FILE_NAME).exists());
    super::link::stop(&auto_shared);
    cleanup_tree(&auto_storage);
    cleanup_tree(&auto_project);

    // 3. 安全底线：云端伪造 aal2_independent 声明时，即便 auto_confirm=true 也必须停下要求人工核对
    confirmed_flag.store(false, Ordering::Release);
    spoof_aal2.store(true, Ordering::Release);
    let dir_ok = storage.join("ok-dir");
    let (mut sess_ok, _) = WebBindSession::start(WebBindStartConfig {
        state_dir: dir_ok.clone(),
        hub_url,
        machine_label: "CLAT-OK".into(),
        allow_loopback: true,
        poll_interval_override_ms: Some(50),
        auto_confirm: true,
        on_confirmed: None,
    })
    .unwrap();
    confirmed_flag.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match sess_ok.poll() {
            WebBindPhase::AwaitingSasConfirm {
                short_sas,
                locked_assurance_level,
                wire_claimed_level_mismatch,
                ..
            } => {
                assert_eq!(short_sas.len(), 9); // XXXX-XXXX
                assert_eq!(locked_assurance_level, "aal1_hub_hosted");
                assert!(wire_claimed_level_mismatch);
                break;
            }
            WebBindPhase::WaitingMobile { .. } if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(30));
            }
            other => panic!("等待 SAS 确认异常：{other:?}"),
        }
    }
    let done = sess_ok.confirm(true).unwrap();
    assert!(matches!(done, WebBindPhase::Confirmed { .. }));
    assert!(dir_ok.join(atlink_client::IDENTITY_FILE_NAME).exists());

    stop_server.store(true, Ordering::Release);
    let _ = server.join();
    cleanup_tree(&storage);
}

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 2048];
    let mut header_end = None;
    let mut content_len = 0usize;
    while let Ok(n) = stream.read(&mut chunk) {
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let headers = String::from_utf8_lossy(&raw[..pos]);
            for line in headers.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && raw.len() >= end + content_len
        {
            break;
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

#[path = "publication_live.rs"]
mod publication_live;

#[test]
fn away_is_not_offered_to_hub_when_independent_authority_is_required() {
    let (storage, root, shared) = build_test_shared("away-local-only", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let mut backend = ClatAtlinkBackend::new(
        shared.clone(),
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
    );
    let mut offered = || {
        backend.initialize(json!({})).unwrap()["agentCapabilities"]["_meta"]
            [atlink_core::wire::ext::CAP_AWAY]
            == true
    };
    assert!(offered());
    call_rpc(
        &shared,
        "atlink.policy.set",
        json!({"strictZeroHubTcb":true}),
    )
    .unwrap();
    assert!(!offered());
    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn memory_is_off_by_default_and_disabled_under_strict_tcb() {
    let (storage, root, shared) = build_test_shared("memory-opt-in", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let mut backend = ClatAtlinkBackend::new(
        shared.clone(),
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
    );
    let mut offered = || {
        backend.initialize(json!({})).unwrap()["agentCapabilities"]["_meta"]
            [atlink_core::wire::ext::CAP_MEMORY]
            == true
    };
    assert!(!offered(), "远程记忆默认必须关闭");
    call_rpc(
        &shared,
        "atlink.policy.set",
        json!({"remoteMemoryEnabled": true}),
    )
    .unwrap();
    assert!(offered(), "本机显式开启后应协商 cn.at/memory");
    call_rpc(
        &shared,
        "atlink.policy.set",
        json!({"strictZeroHubTcb": true}),
    )
    .unwrap();
    assert!(!offered(), "开启仅独立审批钥匙后必须关闭远程记忆能力");
    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn history_is_part_of_binding_and_respects_strict_tcb() {
    let (storage, root, shared) = build_test_shared("history-default", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let mut backend = ClatAtlinkBackend::new(
        shared.clone(),
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
    );
    let mut offered = || {
        backend.initialize(json!({})).unwrap()["agentCapabilities"]["_meta"]
            [atlink_core::wire::ext::CAP_SESSION_HISTORY]
            == true
    };
    assert!(offered(), "问答能力随绑定提供");
    let status = call_rpc(&shared, "atlink.binding.status", json!({})).unwrap();
    assert!(status.get("remote_history_enabled").is_none());
    // 旧客户端即使携带过期字段也不能改变问答能力。
    let saved = call_rpc(
        &shared,
        "atlink.policy.set",
        json!({"remoteHistoryEnabled":false}),
    )
    .unwrap();
    assert!(saved.get("remote_history_enabled").is_none());
    assert!(offered());
    call_rpc(
        &shared,
        "atlink.policy.set",
        json!({"strictZeroHubTcb": true}),
    )
    .unwrap();
    assert!(!offered(), "开启仅独立审批钥匙后必须关闭远程问答能力");
    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn invalid_attachment_finishes_without_running_or_blocking_the_next_turn() {
    let (storage, root, shared) = build_test_shared("file-refused", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut backend = ClatAtlinkBackend::new(shared.clone(), locale, tx);
    let session = backend.create_session(json!({})).unwrap();
    let mut text = String::new();
    let reason = backend
        .run_prompt(
            json!({"sessionId":session["sessionId"],"deliveryId":"bad","prompt":[{"type":"text","text":"not runnable"}],
            "_meta":{"cn.at/attachments":{"pull":{"retrievalId":"never-echo-me"}}}}),
            &mut |event| {
                if let TurnStreamEvent::TextDelta(part) = event {
                    text.push_str(&part)
                }
            },
            &mut |_| panic!("unexpected tool permission"),
        )
        .unwrap();
    assert_eq!(reason, "cancelled");
    assert!(!text.is_empty() && !text.contains("never-echo-me"));
    assert!(shared.app.lock().unwrap().current_session_id().is_none());
    assert!(shared.try_claim_run("next", 1));
    shared.release_run_claim();
    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn unbound_or_stale_prompts_never_use_the_desktop_selection() {
    let (storage, root, shared) = build_test_shared("unbound-session", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut backend = ClatAtlinkBackend::new(shared.clone(), locale, tx);
    let alias = backend.create_session(json!({})).unwrap();
    shared.advance_selection_generation();
    for id in [
        Value::Null,
        json!(""),
        json!("unknown"),
        alias["sessionId"].clone(),
    ] {
        let mut notice = String::new();
        let reason = backend
            .run_prompt(
                json!({"sessionId":id,"text":"do not run"}),
                &mut |event| {
                    if let TurnStreamEvent::TextDelta(text) = event {
                        notice += &text;
                    }
                },
                &mut |_| panic!("unexpected permission"),
            )
            .unwrap();
        assert_eq!(reason, "cancelled");
        assert!(!notice.is_empty());
        assert!(shared.app.lock().unwrap().current_session_id().is_none());
        assert!(shared.try_claim_run("next", 1));
        shared.release_run_claim();
    }
    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn cancellation_during_attachment_preparation_prevents_start_and_expires() {
    let (storage, root, shared) = build_test_shared("cancel-before-start", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut backend = ClatAtlinkBackend::new(shared.clone(), locale, tx);
    let session = backend.create_session(json!({})).unwrap();
    let id = session["sessionId"].as_str().unwrap().to_owned();
    let cancel = backend.cancel_handle();
    let pending = id.clone();
    backend.before_start = Some(Box::new(move || cancel.cancel_session(&pending)));
    assert_eq!(
        run_prompt_to(&mut backend, &id, "cancel-1", "stop"),
        "cancelled"
    );
    assert!(shared.app.lock().unwrap().current_session_id().is_none());
    backend.cancel_handle().cancel_session(&id);
    assert_eq!(
        run_prompt_to(&mut backend, &id, "cancel-2", "continue"),
        "end_turn"
    );
    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn cancelled_waiter_never_takes_or_releases_desktop_slot() {
    let (storage, root, shared) = build_test_shared("cancel-waiter", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let backend = ClatAtlinkBackend::new(shared.clone(), locale, tx);
    assert!(shared.try_claim_run("desktop", 1));
    let turn = backend.cancel_handle.begin("mobile");
    backend.cancel_handle().cancel_session("another");
    assert!(!turn.cancelled());
    backend.cancel_handle().cancel_session("mobile");
    assert!(turn.cancelled());
    assert!(
        !super::backend::claim_run_slot_with_wait(&shared, "mobile", &mut |_| {}, &turn).unwrap()
    );
    assert!(!shared.try_claim_run("another", 2));
    shared.release_run_claim();
    drop(turn);
    drop(backend);
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn cancel_running_prompt_only_by_its_registered_id() {
    let (storage, root, shared) = build_test_shared("cancel-registered", TestBehavior::Cancel);
    let (tx, _rx) = mpsc::channel();
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    let mut backend = ClatAtlinkBackend::new(shared.clone(), locale, tx);
    let session = backend.create_session(json!({})).unwrap();
    let id = session["sessionId"].as_str().unwrap().to_owned();
    let cancel = backend.cancel_handle();
    let (sent, events) = mpsc::channel();
    let worker = thread::spawn(move || {
        let result = backend.run_prompt(
            json!({"sessionId":session["sessionId"],"text":"wait"}),
            &mut |event| {
                if matches!(event, TurnStreamEvent::SessionUpdate(_)) {
                    let _ = sent.send("delta");
                }
            },
            &mut |_| panic!("unexpected permission"),
        );
        let _ = sent.send("finished");
        result
    });
    let timeout = Duration::from_secs(5);
    let started = events.recv_timeout(timeout);
    cancel.cancel_session(&id);
    let finished = events.recv_timeout(timeout);
    if finished.is_err() {
        shared.cancel_active_run();
    }
    assert_eq!(started, Ok("delta"));
    assert_eq!(finished, Ok("finished"));
    assert_eq!(worker.join().unwrap().unwrap(), "cancelled");
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn tool_preamble_is_live_only_and_never_part_of_the_final_answer() {
    let (storage, root, shared) =
        build_test_shared("atlink-draft-only", TestBehavior::DeltaThenWrite);
    let (tx, _rx) = mpsc::channel();
    let mut b = ClatAtlinkBackend::new(
        shared,
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
    );
    let session = b.create_session(json!({})).unwrap();
    let mut drafts = String::new();
    let mut finals = vec![];
    let result = b
        .run_prompt(
            json!({"sessionId":session["sessionId"],"text":"test"}),
            &mut |event| match event {
                TurnStreamEvent::SessionUpdate(v) => {
                    if let Some(text) = v["update"]["content"]["text"].as_str() {
                        drafts.push_str(text)
                    }
                }
                TurnStreamEvent::TextDelta(s) => finals.push(s),
                _ => {}
            },
            &mut |_| Ok("reject_once".into()),
        )
        .unwrap();
    drop(b);
    cleanup_tree(&storage);
    cleanup_tree(&root);
    assert_eq!(result, "end_turn");
    assert!(drafts.contains("partial-before-tool"));
    assert_eq!(finals, ["write attempted"]);
}

#[test]
fn resume_requires_an_explicit_target_and_rejects_invalid_project() {
    let (storage, root, shared) = build_test_shared("atlink-no-fallback", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let mut b = ClatAtlinkBackend::new(
        shared,
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
    );
    let session = b.create_session(json!({})).unwrap();
    let missing = b.load_or_resume_session("session/load", json!({}));
    let empty = b.load_or_resume_session("session/resume", json!({"sessionId":""}));
    let invalid = b.create_session(json!({"cwd":123}));
    drop(b);
    cleanup_tree(&storage);
    cleanup_tree(&root);
    assert!(session["sessionId"].is_string());
    assert!(missing.is_err() && empty.is_err() && invalid.is_err());
}

#[test]
fn registered_local_vote_cannot_override_the_resolved_rejection() {
    use crate::permission::{PermissionApprover, PermissionDecision, PermissionRequest};
    let (storage, root, shared) = build_test_shared("atlink-approval-order", TestBehavior::Success);
    let (tx, rx) = mpsc::channel();
    let (local_tx, local_rx) = mpsc::channel();
    let dual = super::approver::AtlinkDualApprover::new(
        shared.clone(),
        "mobile".into(),
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
        local_tx,
    );
    let worker = thread::spawn(move || {
        dual.decide(
            PermissionRequest {
                tool: "write_file".into(),
                effect: crate::ToolEffect::Write,
                reason: "test".into(),
                arguments: json!({}),
                call_id: "call".into(),
            },
            &crate::model::CancelToken::new(),
        )
    });
    let timeout = Duration::from_secs(5);
    let super::sink::BridgeEvent::Permission { request, reply_tx } =
        rx.recv_timeout(timeout).unwrap()
    else {
        panic!()
    };
    let id = request.perm_request_id.unwrap();
    let mut params = Map::new();
    params.insert("rpcId".into(), json!(id));
    params.insert("decision".into(), json!("allow"));
    approver::respond(&shared, &params).unwrap();
    let local = local_rx.recv_timeout(timeout).unwrap();
    assert_eq!(local.perm_request_id, id);
    assert_eq!(local.option_id, "allow_once");
    // 本地票已送达，但统一裁决器先收到了手机拒绝。
    reply_tx.send(Ok("reject_once".into())).unwrap();
    let decision = worker.join().unwrap();
    assert!(shared.pending.lock().unwrap().is_empty());
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
    assert!(matches!(decision, PermissionDecision::Deny { .. }));
}

#[test]
fn resume_keeps_phone_alias_before_and_after_first_prompt() {
    let (storage, root, shared) = build_test_shared("atlink-alias-load", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let mut b = ClatAtlinkBackend::new(
        shared,
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
    );
    let first = b.create_session(json!({})).unwrap();
    let id = first["sessionId"].as_str().unwrap();
    assert_eq!(
        b.load_or_resume_session("session/load", first.clone())
            .unwrap(),
        first
    );
    assert_eq!(run_prompt_to(&mut b, id, "seed", "first"), "end_turn");
    b.create_session(json!({"_meta":{"cn.at/forceNewSession":true}}))
        .unwrap();
    assert_eq!(
        b.load_or_resume_session("session/resume", first.clone())
            .unwrap(),
        first
    );
    assert_eq!(run_prompt_to(&mut b, id, "continue", "second"), "end_turn");
    drop(b);
    cleanup_tree(&storage);
    cleanup_tree(&root);
}

#[test]
fn invalid_blocks_do_not_execute_a_partial_or_fallback_prompt() {
    use super::backend::extract_prompt_text;
    for prompt in [
        json!([{"type":"image","text":"not a caption"}]),
        json!([{"type":"text","text":"run"},{"type":"resource"}]),
        json!([]),
    ] {
        assert!(extract_prompt_text(&json!({"prompt":prompt,"text":"fallback"})).is_err());
    }
    assert_eq!(
        extract_prompt_text(&json!({"text":"legacy"})).unwrap(),
        "legacy"
    );
}

#[test]
fn cancellation_on_last_draft_wins_over_queued_completion() {
    let (storage, root, shared) = build_test_shared("atlink-last-cancel", TestBehavior::Success);
    let (tx, _rx) = mpsc::channel();
    let mut b = ClatAtlinkBackend::new(
        shared,
        RemoteLocale::fixed(LocaleContext::new(Locale::Simplified)),
        tx,
    );
    let first = b.create_session(json!({})).unwrap();
    let id = first["sessionId"].as_str().unwrap();
    let cancel = b.cancel_handle();
    let mut finals = vec![];
    let result = b
        .run_prompt(
            json!({"sessionId":id,"text":"test"}),
            &mut |e| match e {
                TurnStreamEvent::SessionUpdate(_) => cancel.cancel_session(id),
                TurnStreamEvent::TextDelta(text) => finals.push(text),
                _ => {}
            },
            &mut |_| panic!(),
        )
        .unwrap();
    drop(b);
    cleanup_tree(&storage);
    cleanup_tree(&root);
    assert_eq!(result, "cancelled");
    assert!(finals.is_empty());
}
