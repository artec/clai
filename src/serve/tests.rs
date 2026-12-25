//! serve 集成测试（§12 验收清单 5–14）。协议纯层的编解码/分派测试
//! 在各模块内（INV-S5）；这里是真 socket 腿——全部绑 `127.0.0.1:0`
//!（与 mcp/providers 既有测试同形态）、TestProvider 经 `serve_with`
//! 注入，无外部进程。

use super::ServeArgs;
use super::protocol::{self, ErrorCode, ParsedSseFrame};
use super::state::ServeShared;
use crate::serve::ServeHandle;
use crate::test_support::{
    LiveGlmProviderPlugin, SteerGate, TestBehavior, TestProviderPlugin, roots,
};
use crate::{BootstrapApplication, Project};
use image::GenericImageView;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TEST_TOKEN: &str = "tok-3f9d2c7a-serve-test";
const WAIT: Duration = Duration::from_secs(30);

#[path = "manual_compaction_tests.rs"]
mod manual_compaction_tests;

#[path = "inputs_tests.rs"]
mod inputs_tests;
#[path = "navigation_tests.rs"]
mod navigation_tests;
#[path = "schedule_tests.rs"]
mod schedule_tests;
#[path = "workspace_tests.rs"]
mod workspace_tests;

#[path = "local_auth_tests.rs"]
mod local_auth_tests;

#[path = "suggestion_tests.rs"]
mod suggestion_tests;

#[path = "plugin_absence_tests.rs"]
mod plugin_absence_tests;
#[path = "workflow_tests.rs"]
mod workflow_tests;

#[path = "workbench_tests.rs"]
mod workbench;

fn setup(name: &str) -> (PathBuf, PathBuf, Project) {
    let (storage_root, project_root) = roots(name);
    std::fs::create_dir_all(&project_root).expect("project dir");
    let project = Project::new(&project_root);
    (storage_root, project_root, project)
}

pub(super) fn prepare_storage(project: &Project, storage_root: &Path, behavior: TestBehavior) {
    let bootstrap =
        BootstrapApplication::open(project.clone(), storage_root.to_path_buf()).unwrap();
    let application = bootstrap
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
        .unwrap();
    crate::test_support::configure_test_model(&application);
    application.close().unwrap();
}

fn spawn_serve(name: &str, behavior: TestBehavior) -> (ServeHandle, PathBuf, PathBuf) {
    spawn_serve_with_queue(name, behavior, super::state::SUBSCRIBER_QUEUE_FRAMES)
}

// Approval/reconnect tests use an explicit gate, independent of PW containment.
fn spawn_approval_serve(name: &str) -> (ServeHandle, PathBuf, PathBuf) {
    let fixture = spawn_serve(name, TestBehavior::RunCommand);
    let (status, result) = post(
        fixture.0.addr,
        TEST_TOKEN,
        "permission.set",
        r#"{"mode":"read-only"}"#,
    );
    assert_eq!(status, 200);
    result.expect("set explicit approval gate");
    fixture
}

fn spawn_serve_with_queue(
    name: &str,
    behavior: TestBehavior,
    queue_frames: usize,
) -> (ServeHandle, PathBuf, PathBuf) {
    spawn_serve_observed(name, behavior, queue_frames, |_| {})
}

fn spawn_serve_observed(
    name: &str,
    behavior: TestBehavior,
    queue_frames: usize,
    observe: impl FnOnce(&crate::TrustedProjectApplication),
) -> (ServeHandle, PathBuf, PathBuf) {
    let (storage_root, project_root, project) = setup(name);
    prepare_storage(&project, &storage_root, behavior.clone());
    let handle = crate::serve::serve_with_with_queue(
        project,
        Some(storage_root.clone()),
        ServeArgs {
            trust: false,
            port: 0,
            token: Some(TEST_TOKEN.into()),
            rotate_token: false,
            no_open: true,
            im: None,
        },
        |bootstrap| {
            let app = bootstrap
                .with_permission_modes()
                .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))?;
            observe(&app);
            Ok(app)
        },
        Arc::new(AtomicBool::new(false)),
        queue_frames,
    )
    .expect("serve_with");
    (handle, storage_root, project_root)
}

fn spawn_serve_with_start_receive_failure(name: &str) -> (ServeHandle, PathBuf, PathBuf) {
    let behavior = TestBehavior::Success;
    let (storage_root, project_root, project) = setup(name);
    prepare_storage(&project, &storage_root, behavior.clone());
    let handle = crate::serve::serve_with_with_queue(
        project,
        Some(storage_root.clone()),
        ServeArgs {
            trust: false,
            port: 0,
            token: Some(TEST_TOKEN.into()),
            rotate_token: false,
            no_open: true,
            im: None,
        },
        |bootstrap| {
            let mut application = bootstrap
                .with_permission_modes()
                .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))?;
            application.fail_next_run_start_receive_for_test();
            Ok(application)
        },
        Arc::new(AtomicBool::new(false)),
        super::state::SUBSCRIBER_QUEUE_FRAMES,
    )
    .expect("serve_with fault seam");
    (handle, storage_root, project_root)
}

fn cleanup(handle: ServeHandle, storage_root: &Path, project_root: &Path) {
    handle.shutdown();
    handle.join();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

// —— HTTP 客户端助手 ————————————————————————————————————————————————

fn connect(addr: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(addr).expect("connect");
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream
}

fn post(
    addr: SocketAddr,
    token: &str,
    method: &str,
    body: &str,
) -> (u16, Result<serde_json::Value, ErrorCode>) {
    let mut stream = connect(addr);
    let path = if method.starts_with('/') {
        method.to_owned()
    } else {
        format!("/api/{method}")
    };
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("write request");
    let (status, response_body) = read_response(&mut stream);
    let parsed = protocol::parse_rpc_result(&response_body).expect("rpc result json");
    if parsed.ok {
        (status, Ok(parsed.value.unwrap_or(serde_json::json!(null))))
    } else {
        let (code, _raw, _message) = parsed.error.expect("error triple");
        (status, Err(code))
    }
}

fn post_rpc_json(
    addr: SocketAddr,
    token: &str,
    method: &str,
    body: &str,
) -> (u16, serde_json::Value) {
    let mut stream = connect(addr);
    let request = format!(
        "POST /api/{method} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("write request");
    let (status, response_body) = read_response(&mut stream);
    let value = serde_json::from_str(&response_body).expect("rpc json body");
    (status, value)
}

fn validate_pairing(addr: SocketAddr, token: &str) -> u16 {
    let mut stream = connect(addr);
    let request = format!(
        "POST /auth HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).expect("write auth");
    let raw = read_raw_response(&mut stream);
    let (status, _) = parse_response(&raw);
    if status == 200 {
        assert!(!raw.contains(token), "pairing response must not echo token");
        assert!(
            raw.contains("HttpOnly") && raw.contains("SameSite=Strict"),
            "browser sessions must be private and same-site"
        );
    }
    status
}

fn get(addr: SocketAddr, target: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let mut stream = connect(addr);
    let mut request = format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).expect("write request");
    read_response(&mut stream)
}

/// 读到 EOF（Connection: close 语义），返回 (status, body)。
fn read_response(stream: &mut TcpStream) -> (u16, String) {
    parse_response(&read_raw_response(stream))
}

fn read_raw_response(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).expect("read to end");
    String::from_utf8_lossy(&bytes).into_owned()
}

fn get_raw_response(addr: SocketAddr, target: &str, token: &str) -> Vec<u8> {
    let mut stream = connect(addr);
    let request = format!(
        "GET {target} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).expect("write raw GET");
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .expect("read raw response");
    response
}

fn parse_raw_response_bytes(response: &[u8]) -> (u16, String, &[u8]) {
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response head terminator");
    let head = std::str::from_utf8(&response[..split]).expect("ASCII response head");
    let status = head
        .split_once(' ')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|code| code.parse().ok())
        .expect("status code");
    (status, head.to_owned(), &response[split + 4..])
}

fn parse_response(text: &str) -> (u16, String) {
    let status = text
        .split_once(' ')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|code| code.parse().ok())
        .expect("status code");
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

fn prompt_send(addr: SocketAddr, text: &str) -> serde_json::Value {
    let (status, result) = post(
        addr,
        TEST_TOKEN,
        "prompt.send",
        &format!(r#"{{"text":"{text}"}}"#),
    );
    assert_eq!(status, 200, "{result:?}");
    match result {
        Ok(value) => value,
        Err(error) => panic!("prompt.send failed: {error:?}"),
    }
}

/// M-02：带客户端幂等键的 prompt.send（原始 body 直发）。
fn prompt_send_keyed(
    addr: SocketAddr,
    text: &str,
    client_message_id: &str,
) -> (u16, Result<serde_json::Value, ErrorCode>) {
    post(
        addr,
        TEST_TOKEN,
        "prompt.send",
        &format!(r#"{{"text":"{text}","clientMessageId":"{client_message_id}"}}"#),
    )
}

/// M-02：数 journal 里携带指定客户端键的 user/message 条数（幂等重试
/// 不得重复 append 的直接证据——读物理日志，不依赖进程内状态）。
fn count_keyed_user_messages(storage_root: &Path, client_message_id: &str) -> usize {
    let backend = crate::session::persistence::JsonlBackend::new(
        storage_root.join("sessions"),
        crate::session::persistence::JsonlCompression::Zstd,
        false,
    );
    backend
        .list_headers()
        .unwrap()
        .iter()
        .filter_map(|header| {
            let cwd = header.cwd.clone().expect("header carries the project cwd");
            let key = crate::session::key::SessionKey {
                project: crate::session::key::ProjectKey::from_cwd(&cwd),
                id: header.id.clone(),
            };
            backend.load(&key, false).ok().map(|loaded| loaded.events)
        })
        .flat_map(|events| {
            events
                .into_iter()
                .filter(|event| event.event_type == "user/message")
        })
        .filter(|event| {
            event.data.get("clientMessageId").and_then(|v| v.as_str()) == Some(client_message_id)
        })
        .count()
}

// —— SSE 客户端助手 ————————————————————————————————————————————————

/// 只握手不读（慢消费者腿）：订阅已在服务端注册，客户端零消费。
fn sse_connect_raw(addr: SocketAddr) -> TcpStream {
    let mut stream = connect(addr);
    let request = format!(
        "GET /api/events HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .expect("write sse request");
    stream
}

struct SseClient {
    stream: TcpStream,
    /// connect() 等到 subscribed 时置位（wait_for 会消费该帧，
    /// 事后按位置查找会扑空——PWA2-01 断言用此标志）。
    subscribed_seen: bool,
    pending: String,
    /// 已扫描到的偏移：新帧边界只可能出现在 `scanned` 之后——巨帧
    ///（MiB 级 replay）下避免每次追加都从头全量扫描（PWA2-01 复现
    /// 根因之一：负载下 30s 预算被 O(n²) 吃光）。
    scanned: usize,
    frames: Vec<ParsedSseFrame>,
}

impl SseClient {
    /// 连接并等到 `subscribed`（订阅六步完成；活跃 run 场景下其后还
    /// 会有缓冲重发，由调用方继续断言）。
    fn connect(addr: SocketAddr) -> Self {
        let mut client = Self::pending(addr);
        client.wait_for("subscribed", WAIT);
        client.subscribed_seen = true;
        client
    }

    fn pending(addr: SocketAddr) -> Self {
        Self {
            stream: sse_connect_raw(addr),
            subscribed_seen: false,
            pending: String::new(),
            scanned: 0,
            frames: Vec::new(),
        }
    }

    fn pump_once(&mut self) -> bool {
        let mut chunk = [0u8; 4096];
        match self.stream.read(&mut chunk) {
            Ok(0) => false,
            Ok(count) => {
                self.pending
                    .push_str(&String::from_utf8_lossy(&chunk[..count]));
                true
            }
            Err(_) => false,
        }
    }

    fn consume_available(&mut self) {
        while let Some(position) = self.pending[self.scanned..].find("\n\n") {
            let boundary = self.scanned + position;
            let block: String = self.pending.drain(..boundary + 2).collect();
            self.frames.extend(protocol::parse_sse_frames(&block));
            self.scanned = 0;
        }
        // 未找到完整帧：下一轮只需从 len-1 起扫（跨块边界）。
        self.scanned = self.pending.len().saturating_sub(1);
    }

    fn wait_for(&mut self, event: &str, within: Duration) -> ParsedSseFrame {
        let deadline = Instant::now() + within;
        loop {
            self.consume_available();
            if let Some(position) = self
                .frames
                .iter()
                .position(|frame| frame.event.as_deref() == Some(event))
            {
                return self.frames.remove(position);
            }
            if Instant::now() > deadline {
                panic!(
                    "timeout waiting for `{event}`; seen: {:?}",
                    self.frames
                        .iter()
                        .map(|frame| frame.event.clone())
                        .collect::<Vec<_>>()
                );
            }
            if !self.pump_once() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn wait_settled(&mut self) -> ParsedSseFrame {
        self.wait_for("prompt.settled", WAIT)
    }

    /// 等待某个 RunEvent 类型的实时帧到达（缓冲重发完成度的确定性
    /// 屏障：重发段以它收尾即证明前缀完整投递）。
    fn wait_for_run_event(&mut self, tag: &str, within: Duration) {
        let deadline = Instant::now() + within;
        loop {
            self.consume_available();
            let hit = self.run_events().iter().any(|event| match event {
                crate::wire::WireEvent::Run(event) => crate::wire::event_type_tag(event) == tag,
                _ => false,
            });
            if hit {
                return;
            }
            if Instant::now() > deadline {
                panic!("timeout waiting for run event `{tag}`");
            }
            if !self.pump_once() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn events(&self) -> Vec<&ParsedSseFrame> {
        self.frames
            .iter()
            .filter(|frame| frame.event.as_deref() == Some("event"))
            .collect()
    }

    /// 实时帧的 RunEvent 解析（零转译断言的基础）。
    fn run_events(&self) -> Vec<crate::wire::WireEvent> {
        self.events()
            .iter()
            .map(|frame| {
                crate::wire::parse_envelope_line(&frame.data).expect("realtime frame parses")
            })
            .collect()
    }
}

fn ctl_of(frame: &ParsedSseFrame) -> serde_json::Value {
    let data: serde_json::Value = serde_json::from_str(&frame.data).expect("ctl data json");
    data.get("ctl").cloned().unwrap_or(data)
}

fn wait_for_compaction_notice(client: &mut SseClient, status: &str) -> serde_json::Value {
    for _ in 0..64 {
        let ctl = ctl_of(&client.wait_for("notice", WAIT));
        if ctl["kind"] == "compaction" && ctl["payload"]["status"] == status {
            return ctl;
        }
    }
    panic!("did not receive compaction notice with status `{status}`");
}

/// 重放族帧的 replay.type 标签。
fn replay_kind_of(frame: &ParsedSseFrame) -> String {
    serde_json::from_str::<serde_json::Value>(&frame.data)
        .expect("replay data json")
        .get("replay")
        .and_then(|replay| replay.get("type"))
        .and_then(|kind| kind.as_str())
        .unwrap_or("?")
        .to_owned()
}

/// settled 帧的 outcome.type。
fn settled_outcome_type(settled: &ParsedSseFrame) -> String {
    ctl_of(settled)
        .get("outcome")
        .and_then(|outcome| outcome.get("type"))
        .and_then(|kind| kind.as_str())
        .expect("outcome type")
        .to_owned()
}

// ---- 参数解析（验收 8：--host 是用法错误，安全边界不是配置项）----

#[test]
fn parse_serve_args_defaults_to_2691_and_accepts_explicit_controls() {
    let defaults = super::parse_serve_args([]).unwrap();
    assert_eq!(defaults.port, 2691);
    assert!(!defaults.no_open);
    assert!(
        super::parse_serve_args(["--no-open".into()])
            .unwrap()
            .no_open
    );
    assert_eq!(defaults.token, None);
    assert!(!defaults.rotate_token);
    assert_eq!(defaults.im, None);

    let parsed = super::parse_serve_args([
        "--port".into(),
        "8099".into(),
        "--token".into(),
        "abc".into(),
    ])
    .unwrap();
    assert_eq!(parsed.port, 8099);
    assert_eq!(parsed.token.as_deref(), Some("abc"));
    assert!(!parsed.rotate_token);
    assert_eq!(parsed.im, None);
    assert_eq!(
        super::parse_serve_args(["--port".into(), "0".into()])
            .unwrap()
            .port,
        0,
        "explicit OS-assigned ports remain available; MF-1b only fixes background auto-start"
    );
    assert_eq!(
        super::parse_serve_args(["--im".into(), "wechat".into()])
            .unwrap()
            .im,
        Some(super::ImBackend::Wechat)
    );
    assert_eq!(
        super::parse_serve_args(["--im".into(), "feishu".into()])
            .unwrap()
            .im,
        Some(super::ImBackend::Feishu)
    );
    assert!(
        super::parse_serve_args(["--rotate-token".into()])
            .unwrap()
            .rotate_token
    );
    assert_eq!(
        super::parse_serve_args(["--rotate-token".into(), "--token".into(), "abc".into()])
            .unwrap_err(),
        "--rotate-token cannot be used with --token"
    );
    assert_eq!(
        super::parse_serve_args(["--host".into(), "0.0.0.0".into()]).unwrap_err(),
        "unknown option: --host"
    );
    assert!(super::parse_serve_args(["--port".into(), "not-a-number".into()]).is_err());
    assert!(super::parse_serve_args(["--token".into(), "unsafe token".into()]).is_err());
    assert_eq!(
        super::parse_serve_args(["--im".into(), "telegram".into()])
            .unwrap()
            .im,
        Some(super::ImBackend::Telegram)
    );
    assert_eq!(
        super::parse_serve_args(["--im".into(), "irc".into()]).unwrap_err(),
        "unsupported IM backend: irc"
    );
    assert_eq!(
        super::parse_serve_args([
            "--im".into(),
            "wechat".into(),
            "--im".into(),
            "wechat".into(),
        ])
        .unwrap_err(),
        "--im may only be specified once"
    );
    assert!(super::parse_serve_args(["positional".into()]).is_err());
}

#[test]
fn wechat_switch_is_default_off_and_fails_closed_before_binding_exists() {
    let behavior = TestBehavior::Success;
    let (storage_root, project_root, project) = setup("serve-im-gate");
    prepare_storage(&project, &storage_root, behavior.clone());
    let error = match crate::serve::serve_with_with_queue(
        project,
        Some(storage_root.clone()),
        ServeArgs {
            trust: false,
            port: 0,
            token: None,
            rotate_token: true,
            no_open: true,
            im: Some(super::ImBackend::Wechat),
        },
        |bootstrap| {
            bootstrap
                .with_permission_modes()
                .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
        },
        Arc::new(AtomicBool::new(false)),
        super::state::SUBSCRIBER_QUEUE_FRAMES,
    ) {
        Ok(handle) => {
            handle.shutdown();
            let _ = handle.join();
            panic!("unbound WeChat host unexpectedly started")
        }
        Err(error) => error,
    };
    assert_eq!(
        error,
        "WeChat IM is not configured yet; complete QR binding before starting with `--im wechat`"
    );
    assert!(
        !storage_root.join(super::token::FILE_NAME).exists(),
        "IM preflight must fail before listener/token side effects"
    );
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn feishu_switch_fails_closed_before_a_binding_exists() {
    let behavior = TestBehavior::Success;
    let (storage_root, project_root, project) = setup("serve-feishu-gate");
    prepare_storage(&project, &storage_root, behavior.clone());
    let error = match crate::serve::serve_with_with_queue(
        project,
        Some(storage_root.clone()),
        ServeArgs {
            trust: false,
            port: 0,
            token: None,
            rotate_token: true,
            no_open: true,
            im: Some(super::ImBackend::Feishu),
        },
        |bootstrap| {
            bootstrap
                .with_permission_modes()
                .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
        },
        Arc::new(AtomicBool::new(false)),
        super::state::SUBSCRIBER_QUEUE_FRAMES,
    ) {
        Ok(handle) => {
            handle.shutdown();
            let _ = handle.join();
            panic!("unbound Feishu host unexpectedly started")
        }
        Err(error) => error,
    };
    assert_eq!(
        error,
        "Feishu is not configured yet; run `clat feishu bind` before starting with `--im feishu`"
    );
    assert!(
        !storage_root.join(super::token::FILE_NAME).exists(),
        "IM preflight must fail before listener/token side effects"
    );
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn feishu_binding_rpc_keeps_the_secret_out_of_status() {
    let (storage_root, project_root, project) = setup("serve-feishu-rpc");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let application = BootstrapApplication::open(project, storage_root.clone())
        .unwrap()
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));
    let secret = "secret-value";
    assert_eq!(
        protocol::dispatch(
            "feishu.binding.save",
            &serde_json::json!({"appId": "cli_a1b2c3d4", "appSecret": ""}),
            &shared,
        )
        .unwrap_err()
        .code,
        ErrorCode::BadRequest
    );
    let saved = protocol::dispatch(
        "feishu.binding.save",
        &serde_json::json!({"appId": "cli_a1b2c3d4", "appSecret": secret}),
        &shared,
    )
    .unwrap();
    assert_eq!(saved["bound"], true);
    assert!(!saved.to_string().contains(secret));
    let status =
        protocol::dispatch("feishu.binding.status", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(status["bound"], true);
    assert_eq!(status["app_id"], "cli_a1b2c3d4");
    assert_eq!(status["receiving"], false);
    assert_eq!(status["online"], false);
    assert!(!status.to_string().contains(secret));
    assert_eq!(
        protocol::dispatch("wechat.binding.status", &serde_json::json!({}), &shared).unwrap()["bound"],
        false
    );
    assert_eq!(
        protocol::dispatch(
            "feishu.binding.save",
            &serde_json::json!({"appId": "cli_a1b2c3d4", "appSecret": secret}),
            &shared,
        )
        .unwrap_err()
        .code,
        ErrorCode::BadRequest
    );
    let pairing =
        protocol::dispatch("feishu.pairing.create", &serde_json::json!({}), &shared).unwrap();
    let code = pairing["code"].as_str().unwrap().to_owned();
    {
        let app = shared.app.lock().unwrap();
        assert_eq!(
            app.submit_feishu_pairing_code("delivery-one", "remote-user", &code)
                .unwrap(),
            crate::remote::PairingAttempt::Paired
        );
    }
    let users = protocol::dispatch("feishu.users.list", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(users["users"][0]["user_id"], "remote-user");
    assert!(
        protocol::dispatch("wechat.users.list", &serde_json::json!({}), &shared).unwrap()["users"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    protocol::dispatch(
        "feishu.user.revoke",
        &serde_json::json!({"userId": "remote-user"}),
        &shared,
    )
    .unwrap();
    assert!(
        protocol::dispatch("feishu.users.list", &serde_json::json!({}), &shared).unwrap()["users"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        protocol::dispatch(
            "feishu.binding.unbind",
            &serde_json::json!({"confirm": "wrong"}),
            &shared,
        )
        .unwrap_err()
        .code,
        ErrorCode::BadRequest
    );
    protocol::dispatch(
        "feishu.binding.unbind",
        &serde_json::json!({"confirm": "unbind-feishu"}),
        &shared,
    )
    .unwrap();
    let cleared =
        protocol::dispatch("feishu.binding.status", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(cleared["bound"], false);
    assert_eq!(cleared["receiving"], false);
    assert!(cleared["app_id"].is_null());
    assert!(!cleared.to_string().contains(secret));
    for method in [
        "feishu.binding.status",
        "feishu.binding.save",
        "feishu.binding.unbind",
        "feishu.connection.set",
        "feishu.pairing.create",
        "feishu.users.list",
        "feishu.user.revoke",
    ] {
        assert!(protocol::RPC_METHODS.contains(&method));
    }
    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

/// 2026-12-04 回归：`quota.volcengine.key` 写进了 quota.rs 的 dispatch，
/// 却漏登 serve 的 RPC_METHODS 注册表——HTTP `/api/` 层按注册表放行，
/// 实测返回 `unknown RPC method`（授权卡表现为「无法保存密钥」）。
/// 注册表与 dispatch 必须同步；本测试在注册表修复前红。
#[test]
fn quota_console_key_rpcs_are_registered_and_save_encrypted() {
    for method in ["quota.tencent.key", "quota.volcengine.key"] {
        assert!(
            protocol::RPC_METHODS.contains(&method),
            "{method} missing from RPC_METHODS"
        );
    }
    let (storage_root, project_root, project) = setup("serve-volcengine-key-rpc");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let application = BootstrapApplication::open(project, storage_root.clone())
        .unwrap()
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));
    // 缺字段 → bad-request（字段校验先于落盘）。
    assert_eq!(
        protocol::dispatch("quota.volcengine.key", &serde_json::json!({}), &shared)
            .unwrap_err()
            .code,
        ErrorCode::BadRequest
    );
    let saved = protocol::dispatch(
        "quota.volcengine.key",
        &serde_json::json!({
            "access_key_id": "AKLTtest0123456789",
            "secret_access_key": "dGVzdC1zZWNyZXQ="
        }),
        &shared,
    )
    .unwrap();
    assert_eq!(saved["saved"], true);
    let text = std::fs::read_to_string(storage_root.join("console-credentials.json")).unwrap();
    assert!(
        !text.contains("AKLTtest0123456789"),
        "access key id must not be plaintext"
    );
    assert!(
        !text.contains("dGVzdC1zZWNyZXQ="),
        "secret access key must not be plaintext"
    );
    assert!(
        text.contains("volcengine"),
        "row is filed under the volcengine provider"
    );
    // 授权卡同链路的移除也可达。
    let removed = protocol::dispatch(
        "quota.authorizations.remove",
        &serde_json::json!({"provider": "volcengine"}),
        &shared,
    )
    .unwrap();
    assert_eq!(removed["removed"], true);
    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

/// FocusReporter 走真实 HTTP `/api/host.focus` 上报桌面/TUI 焦点；HTTP
/// 层只按 RPC_METHODS 放行。任何 HOST_METHODS 漏登都会被拒绝为
/// `unknown RPC method`，导致 attention 失效、后台客户端在另一前端前台时响铃。
#[test]
fn every_host_method_is_registered_for_http_dispatch() {
    for method in super::workspaces::HOST_METHODS {
        assert!(
            protocol::RPC_METHODS.contains(method),
            "{method} missing from RPC_METHODS"
        );
    }
}

/// 模型凭据 RPC 的注册表同步腿（注册断言归 serve：application 模块文件
/// 不得引用 `crate::serve`，见 tests/architecture_boundaries.rs 边界守卫；
/// 行为测试在 application::model_settings::credentials）。漏登时 HTTP
/// `/api/` 层按注册表放行会返回 `unknown RPC method`——同 12-04 quota 案。
#[test]
fn model_credential_rpcs_are_registered() {
    for method in ["model.credential.reveal", "model.credential.clear"] {
        assert!(
            protocol::RPC_METHODS.contains(&method),
            "{method} missing from RPC_METHODS"
        );
    }
}

#[test]
fn feishu_connection_switch_starts_and_stops_inside_the_running_host() {
    let (storage_root, project_root, project) = setup("serve-feishu-switch");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let application = BootstrapApplication::open(project.clone(), storage_root.clone())
        .unwrap()
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));
    let probe = Arc::new(super::feishu_link::FeishuProbe {
        started: std::sync::atomic::AtomicUsize::new(0),
    });
    shared.install_feishu_probe(Arc::clone(&probe));
    let secret = "secret-value";
    assert_eq!(
        protocol::dispatch(
            "feishu.connection.set",
            &serde_json::json!({"receiving": true}),
            &shared,
        )
        .unwrap_err()
        .code,
        ErrorCode::BadRequest
    );
    assert_eq!(probe.started.load(std::sync::atomic::Ordering::SeqCst), 0);
    protocol::dispatch(
        "feishu.binding.save",
        &serde_json::json!({"appId": "cli_a1b2c3d4", "appSecret": secret}),
        &shared,
    )
    .unwrap();
    let started = protocol::dispatch(
        "feishu.connection.set",
        &serde_json::json!({"receiving": true}),
        &shared,
    )
    .unwrap();
    assert_eq!(started["receiving"], true);
    assert_eq!(started["online"], true);
    assert!(!started.to_string().contains(secret));
    assert_eq!(probe.started.load(std::sync::atomic::Ordering::SeqCst), 1);
    protocol::dispatch(
        "feishu.connection.set",
        &serde_json::json!({"receiving": true}),
        &shared,
    )
    .unwrap();
    assert_eq!(probe.started.load(std::sync::atomic::Ordering::SeqCst), 1);
    protocol::dispatch(
        "feishu.binding.save",
        &serde_json::json!({"appId": "cli_a1b2c3d4", "appSecret": "secret-value-2", "replace": true}),
        &shared,
    )
    .unwrap();
    assert_eq!(probe.started.load(std::sync::atomic::Ordering::SeqCst), 2);
    let status =
        protocol::dispatch("feishu.binding.status", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(status["receiving"], true);
    assert_eq!(status["online"], true);
    assert!(!status.to_string().contains("secret-value"));
    protocol::dispatch(
        "feishu.connection.set",
        &serde_json::json!({"receiving": false}),
        &shared,
    )
    .unwrap();
    assert_eq!(probe.started.load(std::sync::atomic::Ordering::SeqCst), 2);
    let stopped =
        protocol::dispatch("feishu.binding.status", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(stopped["receiving"], false);
    assert_eq!(stopped["online"], false);
    protocol::dispatch(
        "feishu.connection.set",
        &serde_json::json!({"receiving": true}),
        &shared,
    )
    .unwrap();
    super::feishu_link::stop(&shared);
    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    application.close().unwrap();

    let application = BootstrapApplication::open(project, storage_root.clone())
        .unwrap()
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    assert!(application.feishu_receiving().unwrap());
    let resumed = super::startup::serve_feishu_credentials(&application, &ServeArgs::default())
        .unwrap()
        .expect("saved switch starts Feishu without --im");
    assert_eq!(resumed.app_id(), "cli_a1b2c3d4");
    let wechat = ServeArgs {
        im: Some(super::ImBackend::Wechat),
        ..ServeArgs::default()
    };
    assert!(
        super::startup::serve_feishu_credentials(&application, &wechat)
            .unwrap()
            .is_none()
    );
    assert!(application.feishu_receiving().unwrap());
    application.set_feishu_receiving(false).unwrap();
    assert!(
        super::startup::serve_feishu_credentials(&application, &ServeArgs::default())
            .unwrap()
            .is_none()
    );
    let feishu = ServeArgs {
        im: Some(super::ImBackend::Feishu),
        ..ServeArgs::default()
    };
    assert!(
        super::startup::serve_feishu_credentials(&application, &feishu)
            .unwrap()
            .is_some()
    );
    assert!(application.feishu_receiving().unwrap());
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn serve_accepts_the_telegram_backend_name() {
    assert_eq!(
        super::parse_serve_args(["--im".into(), "telegram".into()])
            .unwrap()
            .im,
        Some(super::ImBackend::Telegram)
    );
}

#[test]
fn telegram_switch_fails_closed_before_a_binding_exists() {
    let behavior = TestBehavior::Success;
    let (storage_root, project_root, project) = setup("serve-telegram-gate");
    prepare_storage(&project, &storage_root, behavior.clone());
    let error = match crate::serve::serve_with_with_queue(
        project,
        Some(storage_root.clone()),
        ServeArgs {
            trust: false,
            port: 0,
            token: None,
            rotate_token: true,
            no_open: true,
            im: Some(super::ImBackend::Telegram),
        },
        |bootstrap| {
            bootstrap
                .with_permission_modes()
                .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))
        },
        Arc::new(AtomicBool::new(false)),
        super::state::SUBSCRIBER_QUEUE_FRAMES,
    ) {
        Ok(handle) => {
            handle.shutdown();
            let _ = handle.join();
            panic!("unbound Telegram host unexpectedly started")
        }
        Err(error) => error,
    };
    assert_eq!(
        error,
        "Telegram is not configured yet; run `clat telegram bind` before starting with `--im telegram`"
    );
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn telegram_binding_rpc_keeps_the_token_out_of_status() {
    let (storage_root, project_root, project) = setup("serve-telegram-rpc");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let application = BootstrapApplication::open(project, storage_root.clone())
        .unwrap()
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));
    let token = "123456:telegram-secret-token";
    assert_eq!(
        protocol::dispatch(
            "telegram.connection.set",
            &serde_json::json!({"receiving": true}),
            &shared,
        )
        .unwrap_err()
        .code,
        ErrorCode::BadRequest
    );
    let saved = protocol::dispatch(
        "telegram.binding.save",
        &serde_json::json!({"token": token}),
        &shared,
    )
    .unwrap();
    assert_eq!(saved["bound"], true);
    assert!(!saved.to_string().contains("telegram-secret-token"));
    let status =
        protocol::dispatch("telegram.binding.status", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(status["bound"], true);
    assert_eq!(status["receiving"], false);
    assert_eq!(status["online"], false);
    assert!(status.get("token").is_none());
    assert!(!status.to_string().contains("telegram-secret-token"));
    assert_eq!(
        protocol::dispatch("feishu.binding.status", &serde_json::json!({}), &shared).unwrap()["bound"],
        false
    );
    let pairing =
        protocol::dispatch("telegram.pairing.create", &serde_json::json!({}), &shared).unwrap();
    let code = pairing["code"].as_str().unwrap().to_owned();
    {
        let app = shared.app.lock().unwrap();
        assert_eq!(
            app.submit_telegram_pairing_code("delivery-one", "42", &code)
                .unwrap(),
            crate::remote::PairingAttempt::Paired
        );
    }
    let users = protocol::dispatch("telegram.users.list", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(users["users"][0]["user_id"], "42");
    assert!(
        protocol::dispatch("feishu.users.list", &serde_json::json!({}), &shared).unwrap()["users"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    protocol::dispatch(
        "telegram.user.revoke",
        &serde_json::json!({"userId": "42"}),
        &shared,
    )
    .unwrap();
    protocol::dispatch(
        "telegram.binding.unbind",
        &serde_json::json!({"confirm": "unbind-telegram"}),
        &shared,
    )
    .unwrap();
    let cleared =
        protocol::dispatch("telegram.binding.status", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(cleared["bound"], false);
    assert!(!cleared.to_string().contains("telegram-secret-token"));
    for method in [
        "telegram.binding.status",
        "telegram.binding.save",
        "telegram.binding.unbind",
        "telegram.connection.set",
        "telegram.pairing.create",
        "telegram.users.list",
        "telegram.user.revoke",
    ] {
        assert!(protocol::RPC_METHODS.contains(&method));
    }
    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn telegram_and_feishu_switches_stay_independent() {
    let (storage_root, project_root, project) = setup("serve-telegram-switch");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let application = BootstrapApplication::open(project.clone(), storage_root.clone())
        .unwrap()
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));
    let probe = Arc::new(super::telegram_link::TelegramProbe {
        started: std::sync::atomic::AtomicUsize::new(0),
    });
    let feishu_probe = Arc::new(super::feishu_link::FeishuProbe {
        started: std::sync::atomic::AtomicUsize::new(0),
    });
    shared.install_telegram_probe(Arc::clone(&probe));
    shared.install_feishu_probe(Arc::clone(&feishu_probe));
    let token = "123456:telegram-secret-token";
    protocol::dispatch(
        "telegram.binding.save",
        &serde_json::json!({"token": token}),
        &shared,
    )
    .unwrap();
    protocol::dispatch(
        "feishu.binding.save",
        &serde_json::json!({"appId": "cli_a1b2c3d4", "appSecret": "feishu-secret"}),
        &shared,
    )
    .unwrap();
    let started = protocol::dispatch(
        "telegram.connection.set",
        &serde_json::json!({"receiving": true}),
        &shared,
    )
    .unwrap();
    assert_eq!(started["online"], true);
    assert!(!started.to_string().contains("telegram-secret-token"));
    assert_eq!(probe.started.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        feishu_probe
            .started
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    protocol::dispatch(
        "feishu.connection.set",
        &serde_json::json!({"receiving": true}),
        &shared,
    )
    .unwrap();
    assert_eq!(
        feishu_probe
            .started
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(probe.started.load(std::sync::atomic::Ordering::SeqCst), 1);
    super::telegram_link::stop(&shared);
    super::feishu_link::stop(&shared);
    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    assert!(application.telegram_receiving().unwrap());
    assert!(application.feishu_receiving().unwrap());
    let plain = ServeArgs::default();
    assert!(
        super::startup::serve_telegram_credentials(&application, &plain)
            .unwrap()
            .is_some()
    );
    assert!(
        super::startup::serve_feishu_credentials(&application, &plain)
            .unwrap()
            .is_some()
    );
    let wechat = ServeArgs {
        im: Some(super::ImBackend::Wechat),
        ..ServeArgs::default()
    };
    assert!(
        super::startup::serve_telegram_credentials(&application, &wechat)
            .unwrap()
            .is_none()
    );
    assert!(application.telegram_receiving().unwrap());
    let feishu = ServeArgs {
        im: Some(super::ImBackend::Feishu),
        ..ServeArgs::default()
    };
    assert!(
        super::startup::serve_telegram_credentials(&application, &feishu)
            .unwrap()
            .is_none()
    );
    assert!(application.telegram_receiving().unwrap());
    let telegram = ServeArgs {
        im: Some(super::ImBackend::Telegram),
        ..ServeArgs::default()
    };
    assert!(
        super::startup::serve_feishu_credentials(&application, &telegram)
            .unwrap()
            .is_none()
    );
    assert!(application.feishu_receiving().unwrap());
    assert!(
        super::startup::serve_telegram_credentials(&application, &telegram)
            .unwrap()
            .is_some()
    );
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn wechat_unbind_serializes_after_inflight_binding_poll_before_clearing_storage() {
    let (storage_root, project_root, project) = setup("serve-wechat-unbind-race");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let application = BootstrapApplication::open(project, storage_root.clone())
        .unwrap()
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    application
        .replace_wechat_binding(
            &crate::im::ilink::Credentials::new(
                "old-token".into(),
                "old-bot".into(),
                None,
                "https://ilinkai.weixin.qq.com".into(),
            )
            .unwrap(),
        )
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));

    let slot_guard = shared.wechat_binding.lock().unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let unbind_shared = Arc::clone(&shared);
    let unbind_barrier = Arc::clone(&barrier);
    let unbind = std::thread::spawn(move || {
        unbind_barrier.wait();
        protocol::dispatch(
            "wechat.binding.unbind",
            &serde_json::json!({"confirm":"unbind-wechat"}),
            &unbind_shared,
        )
    });
    barrier.wait();
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        shared
            .app
            .lock()
            .unwrap()
            .wechat_binding()
            .unwrap()
            .status
            .bound,
        "storage revocation must happen after the in-flight binding slot is acquired"
    );
    drop(slot_guard);
    unbind.join().unwrap().unwrap();
    assert!(
        !shared
            .app
            .lock()
            .unwrap()
            .wechat_binding()
            .unwrap()
            .status
            .bound
    );

    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn wechat_unbind_waits_for_inflight_outbound_before_revocation_ack() {
    let (storage_root, project_root, project) = setup("serve-wechat-outbound-revoke");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let application = BootstrapApplication::open(project, storage_root.clone())
        .unwrap()
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    application
        .replace_wechat_binding(
            &crate::im::ilink::Credentials::new(
                "old-token".into(),
                "old-bot".into(),
                None,
                "https://ilinkai.weixin.qq.com".into(),
            )
            .unwrap(),
        )
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));

    let outbound_guard = shared.wechat_outbound.lock().unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let unbind_shared = Arc::clone(&shared);
    let unbind_barrier = Arc::clone(&barrier);
    let unbind = std::thread::spawn(move || {
        unbind_barrier.wait();
        protocol::dispatch(
            "wechat.binding.unbind",
            &serde_json::json!({"confirm":"unbind-wechat"}),
            &unbind_shared,
        )
    });
    barrier.wait();
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        shared
            .app
            .lock()
            .unwrap()
            .wechat_binding()
            .unwrap()
            .status
            .bound
    );
    assert!(
        !unbind.is_finished(),
        "unbind acknowledgement waits for the send"
    );
    drop(outbound_guard);
    unbind.join().unwrap().unwrap();
    assert!(
        !shared
            .app
            .lock()
            .unwrap()
            .wechat_binding()
            .unwrap()
            .status
            .bound
    );

    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

// ---- 方法分派全集（验收 3，进程内直调：INV-S5）----

#[test]
fn dispatch_covers_the_full_method_set() {
    let (storage_root, project_root, project) = setup("serve-dispatch");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let bootstrap = BootstrapApplication::open(project, storage_root.clone()).unwrap();
    let application = bootstrap
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));

    let list = protocol::dispatch("session.list", &serde_json::json!({}), &shared).unwrap();
    assert!(list.get("sessions").unwrap().is_array());
    let history = protocol::dispatch("session.history", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(
        history,
        serde_json::json!({"events": [], "has_more": false})
    );
    let invalid_history = protocol::dispatch(
        "session.history",
        &serde_json::json!({"max_messages": 0}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(invalid_history.code, ErrorCode::BadRequest);

    let workbench = protocol::dispatch("workbench.info", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(
        workbench["project"]["root"],
        project_root
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(workbench["permission"]["mode"], "workspace-write");
    assert_eq!(workbench["model"]["model"], "deterministic");
    assert_eq!(workbench["model"]["image_input"], true);
    assert_eq!(
        workbench["methods"].as_array().unwrap().len(),
        protocol::RPC_METHODS.len()
    );
    assert!(
        workbench["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|capability| capability == "permission-modes")
    );
    let encoded_workbench = workbench.to_string();
    let discovery =
        protocol::dispatch("interaction.catalog", &serde_json::json!({}), &shared).unwrap();
    assert!(
        discovery["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "model" && c["usage"] == "/model")
    );
    assert!(discovery["skills"]["entries"].is_array());
    assert!(discovery["skills"]["diagnostics"].is_array());
    assert!(!discovery.to_string().contains("test-key"));
    let changes = protocol::dispatch("workspace.changes", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(changes["scope"], "workspace");
    assert!(changes["files"].is_array());
    let invalid_diff = protocol::dispatch(
        "workspace.diff",
        &serde_json::json!({"path":"../secret"}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(invalid_diff.code, ErrorCode::BadRequest);
    for method in ["interaction.catalog", "workspace.changes", "workspace.diff"] {
        assert!(protocol::RPC_METHODS.contains(&method));
    }
    let stale_history = protocol::dispatch(
        "session.history",
        &serde_json::json!({"expected_selection_generation": shared.selection_generation() + 1}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(stale_history.code, ErrorCode::Busy);
    assert!(!encoded_workbench.contains("test-key"));
    assert!(!encoded_workbench.contains("credentials"));
    assert!(
        workbench["model"]["overrides"]["output_limit"]["state"].is_string(),
        "serve exposes the typed override state"
    );

    {
        let app = shared.app.lock().unwrap();
        app.replace_wechat_binding(
            &crate::im::ilink::Credentials::new(
                "secret-wechat-token".into(),
                "secret-wechat-bot".into(),
                None,
                "https://ilinkai.weixin.qq.com".into(),
            )
            .unwrap(),
        )
        .unwrap();
    }
    let wechat =
        protocol::dispatch("wechat.binding.status", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(wechat["bound"], true);
    assert!(!wechat.to_string().contains("secret-wechat"));
    let pairing =
        protocol::dispatch("wechat.pairing.create", &serde_json::json!({}), &shared).unwrap();
    let code = pairing["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 6);
    {
        let app = shared.app.lock().unwrap();
        assert_eq!(
            app.submit_wechat_pairing_code("delivery-one", "remote-user", &code)
                .unwrap(),
            crate::im::PairingAttempt::Paired
        );
        let session = crate::SessionId::new("remote-session");
        app.bind_wechat_chat_for_test("remote-user", "remote-chat", &session)
            .unwrap();
        assert_eq!(
            app.inspect_wechat_chat_binding("remote-chat")
                .expect("mapping")
                .session_id,
            session
        );
    }
    let paired =
        protocol::dispatch("wechat.binding.status", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(paired["paired_users"], 1);
    assert_eq!(paired["mapped_chats"], 1);
    assert_eq!(
        protocol::dispatch(
            "wechat.binding.unbind",
            &serde_json::json!({"confirm":"wrong"}),
            &shared,
        )
        .unwrap_err()
        .code,
        ErrorCode::BadRequest
    );
    protocol::dispatch(
        "wechat.binding.unbind",
        &serde_json::json!({"confirm":"unbind-wechat"}),
        &shared,
    )
    .unwrap();
    assert_eq!(
        protocol::dispatch("wechat.binding.status", &serde_json::json!({}), &shared,).unwrap()["bound"],
        false
    );

    let cleared = protocol::dispatch(
        "model.overrides.set",
        &serde_json::json!({"field": "output_limit", "state": "clear"}),
        &shared,
    )
    .unwrap();
    assert_eq!(cleared["override"]["state"], "clear");
    let after_clear = protocol::dispatch("workbench.info", &serde_json::json!({}), &shared)
        .expect("workbench after clear");
    assert_eq!(
        after_clear["model"]["overrides"]["output_limit"]["state"],
        "clear"
    );
    assert!(
        shared
            .app
            .lock()
            .unwrap()
            .model_state()
            .unwrap()
            .0
            .output_limit
            .is_none(),
        "Clear is applied, not merely projected"
    );
    let set = protocol::dispatch(
        "model.overrides.set",
        &serde_json::json!({
            "field": "output_limit",
            "state": "set",
            "value": 65536
        }),
        &shared,
    )
    .unwrap();
    assert_eq!(set["override"]["state"], "set");
    assert_eq!(set["override"]["value"], 65_536);
    let invalid = protocol::dispatch(
        "model.overrides.set",
        &serde_json::json!({"field": "output_limit", "state": "set", "value": 0}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::BadRequest);

    let info = protocol::dispatch("session.info", &serde_json::json!({}), &shared).unwrap();
    assert!(info.get("session_id").is_some());
    assert!(info.get("title").is_some());
    assert!(info.get("last_seq").is_some());
    assert!(info.get("active_run").is_some());

    protocol::dispatch("session.new", &serde_json::json!({}), &shared).unwrap();

    let switch = protocol::dispatch(
        "session.switch",
        &serde_json::json!({"id": "no-such-session"}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(switch.code, ErrorCode::NotFound, "{switch:?}");

    let steer = protocol::dispatch(
        "steer.send",
        &serde_json::json!({
            "text": "hello",
            "clientMessageId": "mm2-w7-not-running"
        }),
        &shared,
    )
    .unwrap();
    assert_eq!(steer.get("outcome").unwrap(), "not_running");
    assert_eq!(steer["receipt"]["state"], "rolled-back");
    assert_eq!(steer["receipt"]["retryable"], true);
    assert_eq!(steer["receipt"]["failure_phase"], "steering-not-running");

    protocol::dispatch("run.cancel", &serde_json::json!({}), &shared).unwrap();

    let invalid_mode = protocol::dispatch(
        "permission.set",
        &serde_json::json!({"mode": "write-everywhere"}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(invalid_mode.code, ErrorCode::BadRequest);
    let unconfirmed_full_access = protocol::dispatch(
        "permission.set",
        &serde_json::json!({"mode": "danger-full-access"}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(unconfirmed_full_access.code, ErrorCode::BadRequest);
    let permission = protocol::dispatch(
        "permission.set",
        &serde_json::json!({
            "mode": "danger-full-access",
            "confirm": "danger-full-access",
        }),
        &shared,
    )
    .unwrap();
    assert_eq!(permission["mode"], "danger-full-access");
    assert_eq!(
        protocol::dispatch("workbench.info", &serde_json::json!({}), &shared).unwrap()["permission"]
            ["mode"],
        "danger-full-access"
    );

    let command = protocol::dispatch(
        "command.run",
        &serde_json::json!({"command": "/subagents on"}),
        &shared,
    )
    .unwrap();
    assert_eq!(command["kind"], "status");
    assert!(command["message"].as_str().unwrap().contains("enabled"));
    let context = protocol::dispatch(
        "command.run",
        &serde_json::json!({"command": "/context"}),
        &shared,
    )
    .unwrap();
    assert_eq!(context["kind"], "context");
    assert!(context["context"]["memory_budget_bytes"].as_u64().unwrap() > 0);
    let help = protocol::dispatch(
        "command.run",
        &serde_json::json!({"command": "/help"}),
        &shared,
    )
    .unwrap();
    assert_eq!(help["kind"], "help");
    assert!(help["message"].as_str().unwrap().contains("/help"));
    let commands = help["commands"].as_array().unwrap();
    assert!(commands.iter().any(|command| {
        command["name"] == "help"
            && command["description"].is_string()
            && command["group"] == "meta"
    }));
    assert_eq!(
        protocol::dispatch(
            "command.run",
            &serde_json::json!({"command": "/model"}),
            &shared,
        )
        .unwrap_err()
        .code,
        ErrorCode::BadRequest
    );
    for command in ["/new", "/clear"] {
        assert_eq!(
            protocol::dispatch(
                "command.run",
                &serde_json::json!({"command": command}),
                &shared,
            )
            .unwrap_err()
            .code,
            ErrorCode::BadRequest,
            "session selection commands must use session.new so generation publication cannot be bypassed"
        );
    }
    assert!(shared.try_claim_run("held-by-another-client", super::state::now_ms()));
    assert_eq!(
        protocol::dispatch(
            "command.run",
            &serde_json::json!({"command": "/plan must-not-start"}),
            &shared,
        )
        .unwrap_err()
        .code,
        ErrorCode::Busy
    );
    shared.release_run_claim();
    let goal = protocol::dispatch(
        "command.run",
        &serde_json::json!({"command": "/goal"}),
        &shared,
    )
    .unwrap();
    // 行为契约：空 goal 状态携带 command.goal_none 呈现键（措辞不入 CI）。
    assert_eq!(goal["presentation"][0]["key"], "command.goal_none");

    // SC-2：/skill 经 command.run 列表（status 文本，ShowHelp 同姿势）
    // 与武装确认；别名 /sub（A3）经同一注册表派发。
    let skills = protocol::dispatch(
        "command.run",
        &serde_json::json!({"command": "/skill"}),
        &shared,
    )
    .unwrap();
    assert_eq!(skills["kind"], "status");
    assert!(skills["message"].as_str().unwrap().contains("grill-me"));
    let armed = protocol::dispatch(
        "command.run",
        &serde_json::json!({"command": "/skill grill-me"}),
        &shared,
    )
    .unwrap();
    assert!(armed["message"].as_str().unwrap().contains("grill-me"));

    let rename = protocol::dispatch(
        "session.rename",
        &serde_json::json!({"id": "whatever", "title": "t"}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(rename.code, ErrorCode::NotFound, "id 必须是活跃会话");

    let respond = protocol::dispatch(
        "approval.respond",
        &serde_json::json!({"rpcId": "none", "decision": "allow"}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(respond.code, ErrorCode::NotPending);

    let escalate = protocol::dispatch(
        "approval.respond",
        &serde_json::json!({"rpcId": "r", "decision": "allow", "escalate_to": "full_access"}),
        &shared,
    )
    .unwrap_err();
    assert_eq!(
        escalate.code,
        ErrorCode::BadRequest,
        "escalate_to 是 v1 保留字段"
    );

    let unknown =
        protocol::dispatch("quantum.collapse", &serde_json::json!({}), &shared).unwrap_err();
    assert_eq!(unknown.code, ErrorCode::BadRequest);

    let empty =
        protocol::dispatch("prompt.send", &serde_json::json!({"text": ""}), &shared).unwrap_err();
    assert_eq!(empty.code, ErrorCode::BadRequest);

    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn command_run_starts_and_settles_an_explicit_web_goal_continuation() {
    let (handle, storage_root, project_root) = spawn_serve(
        "serve-goal-command",
        TestBehavior::Scripted(Arc::new(crate::test_support::GoalCandidateScript)),
    );
    let _client = SseClient::connect(handle.addr);
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        r#"{"command":"/goal web-goal"}"#,
    );
    assert_eq!(status, 200);
    let result = result.unwrap();
    assert_eq!(result["kind"], "status");
    drop(_client);
    let (status, shown) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        r#"{"command":"/goal"}"#,
    );
    assert_eq!(status, 200);
    let shown = shown.unwrap();
    assert_eq!(shown["kind"], "goal");
    assert_eq!(shown["goal"]["goal"]["phase"], "active");
    assert_eq!(shown["goal"]["goal"]["objective"], "web-goal");
    assert_eq!(shown["goal"]["armed"], false);
    cleanup(handle, &storage_root, &project_root);
}

// ---- 零转译（验收 5，INV-S2）----

#[test]
fn pu_serve_content_kinds_and_workflow_refusals_preserve_state_and_release_claims() {
    let (storage, root, project) = setup("pu-serve-views");
    let app = BootstrapApplication::open(project, storage.clone())
        .unwrap()
        .with_permission_modes()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(app)),
        "unit".into(),
        0,
    ));
    let command = |text: &str| {
        protocol::dispatch("command.run", &serde_json::json!({"command":text}), &shared)
    };
    // Presentation is an additive display contract; the original payload stays byte-exact.
    let mut memory = command("/local-memory list").unwrap();
    assert_eq!(
        memory
            .as_object_mut()
            .unwrap()
            .remove("presentation")
            .unwrap(),
        serde_json::json!([{
            "key": "command.memory_none", "args": {}, "fallback": "No explicit memories."
        }])
    );
    assert_eq!(
        memory.to_string(),
        r#"{"kind":"memory","memory":{"entries":[],"omitted":0},"message":"No explicit memories."}"#
    );
    let mut goal = command("/goal").unwrap();
    assert_eq!(
        goal.as_object_mut()
            .unwrap()
            .remove("presentation")
            .unwrap(),
        serde_json::json!([{
            "key": "command.goal_none", "args": {},
            "fallback": crate::i18n::UiMessage::new("command.goal_none").english()
        }])
    );
    // 结构契约：kind/goal 形状；message 措辞不入 CI（呈现键已钉）。
    goal.as_object_mut().unwrap().remove("message");
    assert_eq!(
        goal.to_string(),
        r#"{"kind":"goal","goal":{"goal":null,"armed":false}}"#
    );
    for (command_text, enabled) in [
        ("/sub", Some(true)),
        ("/sub off", None),
        ("/sub status", Some(false)),
        ("/sub on", None),
        ("/sub status", Some(true)),
    ] {
        let value = command(command_text).unwrap();
        if let Some(enabled) = enabled {
            assert_eq!(value["kind"], "subagent_status");
            assert_eq!(
                value["subagent_status"],
                serde_json::json!({"enabled":enabled})
            );
        } else {
            assert_eq!(value["kind"], "status");
        }
    }
    command("/local-memory add project first\nsecond").unwrap();
    let memory = command("/local-memory").unwrap();
    assert_eq!(memory["memory"]["entries"][0]["content"], "first\nsecond");
    let id = memory["memory"]["entries"][0]["id"].as_str().unwrap();
    assert_eq!(
        command(&format!("/local-memory show {id}")).unwrap()["memory"],
        memory["memory"]
    );
    command("/plan").unwrap();
    let info = protocol::dispatch("workbench.info", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(info["plan_mode_active"], true);
    assert_eq!(info["goal_armed"], false);
    command("/goal allowed").unwrap();
    assert!(!shared.app.lock().unwrap().goal().unwrap().unwrap().armed);
    assert!(shared.try_claim_run("claim-released", super::state::now_ms()));
    shared.release_run_claim();
    command("/plan off").unwrap();
    {
        let app = shared.app.lock().unwrap();
        app.goal_arm(app.goal().unwrap().unwrap().state.revision)
            .unwrap();
    }
    let before = shared.app.lock().unwrap().goal().unwrap();
    let error = command("/plan").unwrap_err();
    assert!(error.message.contains("disarm the goal first"));
    assert_eq!(shared.app.lock().unwrap().goal().unwrap(), before);
    let info = protocol::dispatch("workbench.info", &serde_json::json!({}), &shared).unwrap();
    assert_eq!(info["plan_mode_active"], false);
    assert_eq!(info["goal_armed"], true);
    command("/goal pause").unwrap();
    assert_eq!(
        protocol::dispatch("workbench.info", &serde_json::json!({}), &shared).unwrap()["goal_armed"],
        false
    );
    let shared = Arc::try_unwrap(shared).ok().unwrap();
    Arc::try_unwrap(shared.app)
        .ok()
        .unwrap()
        .into_inner()
        .unwrap()
        .close()
        .unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
    assert!(!root.exists());
}

#[test]
fn realtime_frames_are_byte_identical_to_envelope_line() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-zero-translation", TestBehavior::Success);
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "hi");
    client.wait_settled();

    let events = client.run_events();
    assert!(!events.is_empty(), "至少收到一个实时帧");
    // 每个实时帧的数据必须与 wire::envelope_line 对同一事件的序列化
    // 逐字节相等（去掉行尾换行）——serve 不改写任何字节。
    for frame in client.events() {
        let parsed = crate::wire::parse_envelope_line(&frame.data).expect("frame parses");
        let canonical = match parsed {
            crate::wire::WireEvent::Run(event) => crate::wire::envelope_line(&event),
            other => panic!("serve 流上不该出现 exec 层事件: {other:?}"),
        };
        assert_eq!(
            format!("{}\n", frame.data),
            canonical,
            "realtime frame must be envelope_line byte-for-byte"
        );
    }
    let types: Vec<&str> = client
        .run_events()
        .iter()
        .map(crate::wire::wire_event_type_tag)
        .collect();
    assert_eq!(types.first(), Some(&"run_started"), "{types:?}");
    assert!(types.contains(&"run_completed"), "{types:?}");

    cleanup(handle, &storage_root, &project_root);
}

// ---- 安全面三闸（验收 6，INV-S1）----

#[test]
fn security_gates_fail_closed() {
    let (handle, storage_root, project_root) = spawn_serve("serve-gates", TestBehavior::Success);

    // 本地可信 shell 不含凭据；跨站特权请求没有本地信任 → 403。
    let (status, body) = get(handle.addr, "/", &[]);
    assert_eq!(status, 200);
    assert!(!body.contains(TEST_TOKEN));
    let (status, _) = get(
        handle.addr,
        "/api/events",
        &[("Sec-Fetch-Site", "cross-site")],
    );
    assert_eq!(status, 403);
    // 历史 query token 不再具有鉴权语义。
    let (status, _) = get(
        handle.addr,
        &format!("/api/events?t={TEST_TOKEN}"),
        &[("Sec-Fetch-Site", "cross-site")],
    );
    assert_eq!(status, 403);
    // 恶意 Origin 即使请求公开 shell 也先被拒绝。
    let (status, _) = get(handle.addr, "/", &[("Origin", "http://evil.example")]);
    assert_eq!(status, 403);
    // 恶意 Origin + Bearer → 仍 403（Origin 闸先于 token 放行判定）。
    let (status, _) = post_error_origin(handle.addr);
    assert_eq!(status, 403);
    // 允许集 Origin + Bearer → 200。
    let allowed = format!("http://127.0.0.1:{}", handle.port());
    let (status, result) = post_with_headers(
        handle.addr,
        TEST_TOKEN,
        "session.list",
        "{}",
        &[("Origin", &allowed), ("Sec-Fetch-Site", "same-origin")],
    );
    assert_eq!(status, 200);
    assert!(result.is_ok());
    // 显式错误 Bearer → 401，不能由本地信任掩盖。
    let (status, _) = post(handle.addr, "wrong-token", "session.list", "{}");
    assert_eq!(status, 401);
    // query token 形态拒绝。
    let (status, _) = post_query_token(handle.addr);
    assert_eq!(status, 403);
    // 配对端点验证 Bearer 但不回显 token；错 token 仍 fail-closed。
    assert_eq!(validate_pairing(handle.addr, TEST_TOKEN), 200);
    assert_eq!(validate_pairing(handle.addr, "wrong-token"), 401);
    // POST 未知方法（带 token）→ 200 + bad-request（方法词汇政策）。
    let (status, result) = post(handle.addr, TEST_TOKEN, "no.such.method", "{}");
    assert_eq!(status, 200);
    assert_eq!(result.unwrap_err(), ErrorCode::BadRequest);

    cleanup(handle, &storage_root, &project_root);
}

fn post_with_headers(
    addr: SocketAddr,
    token: &str,
    method: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (u16, Result<serde_json::Value, ErrorCode>) {
    let mut stream = connect(addr);
    let mut request = format!(
        "POST /api/{method} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str(&format!("Connection: close\r\n\r\n{body}"));
    stream.write_all(request.as_bytes()).unwrap();
    let (status, response_body) = read_response(&mut stream);
    let parsed = protocol::parse_rpc_result(&response_body).expect("rpc result json");
    if parsed.ok {
        (status, Ok(parsed.value.unwrap_or(serde_json::json!(null))))
    } else {
        let (code, _, _) = parsed.error.expect("error triple");
        (status, Err(code))
    }
}

/// POST 只带 query token（无 Authorization 头）——PWA2-02 拒绝腿。
fn post_query_token(addr: SocketAddr) -> (u16, Result<serde_json::Value, ErrorCode>) {
    let mut stream = connect(addr);
    let request = format!(
        "POST /api/session.list?t={TEST_TOKEN} HTTP/1.1\r\nHost: remote.example\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    stream.write_all(request.as_bytes()).unwrap();
    let (status, body) = read_response(&mut stream);
    let parsed = protocol::parse_rpc_result(&body).expect("rpc result json");
    if parsed.ok {
        (status, Ok(parsed.value.unwrap_or(serde_json::json!(null))))
    } else {
        let (code, _raw, _message) = parsed.error.expect("error triple");
        (status, Err(code))
    }
}

fn post_error_origin(addr: SocketAddr) -> (u16, String) {
    let mut stream = connect(addr);
    let request = format!(
        "POST /api/session.list HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://evil.example\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    stream.write_all(request.as_bytes()).unwrap();
    read_response(&mut stream)
}

#[test]
fn security_gates_reject_before_reading_a_declared_large_body() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-auth-before-body", TestBehavior::Success);

    // Deliberately send headers only and keep the write side open. The old
    // parser waited for the declared body before checking auth; this request
    // would time out instead of producing an immediate 401.
    let mut stream = connect(handle.addr);
    let request = format!(
        "POST /api/session.list HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer wrong\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        handle.addr,
        super::http::MAX_BODY_BYTES
    );
    stream.write_all(request.as_bytes()).unwrap();
    assert_eq!(read_response(&mut stream).0, 401);

    // An uncredentialed remote Host is rejected before consuming its body.
    let mut stream = connect(handle.addr);
    let request = format!(
        "POST /api/session.list HTTP/1.1\r\nHost: attacker.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        super::http::MAX_BODY_BYTES
    );
    stream.write_all(request.as_bytes()).unwrap();
    assert_eq!(read_response(&mut stream).0, 403);

    // Route-specific Content-Type rejection also precedes body consumption.
    let mut stream = connect(handle.addr);
    let request = format!(
        "POST /api/session.list HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/octet-stream\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n",
        handle.addr
    );
    stream.write_all(request.as_bytes()).unwrap();
    assert_eq!(read_response(&mut stream).0, 400);

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn json_body_split_across_tcp_writes_is_reassembled_without_losing_prefix() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-body-fragmentation", TestBehavior::Success);
    let body = br#"{"text":"cross packet body"}"#;
    let mut stream = connect(handle.addr);
    let head = format!(
        "POST /api/prompt.send HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        handle.addr,
        body.len()
    );
    // Put a body prefix in the same write as the header, then fragment every
    // remaining byte. `read_body` must preserve both sides of the boundary.
    let split = 7;
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(&body[..split]).unwrap();
    for byte in &body[split..] {
        stream.write_all(std::slice::from_ref(byte)).unwrap();
    }
    let (status, response) = read_response(&mut stream);
    assert_eq!(status, 200, "{response}");
    let parsed = protocol::parse_rpc_result(&response).expect("rpc result");
    assert!(parsed.ok, "fragmented body must dispatch successfully");

    cleanup(handle, &storage_root, &project_root);
}

fn open_draft(addr: SocketAddr, client_draft_id: &str) -> serde_json::Value {
    let (status, result) = post(
        addr,
        TEST_TOKEN,
        "draft.open",
        &format!(r#"{{"clientDraftId":"{client_draft_id}"}}"#),
    );
    assert_eq!(status, 200, "{result:?}");
    result.expect("draft.open result")
}

fn upload_image(
    addr: SocketAddr,
    scope_id: &str,
    content_type: &str,
    display_name: &str,
    body: &[u8],
) -> (u16, serde_json::Value) {
    let mut stream = connect(addr);
    let head = format!(
        "POST /api/drafts/{scope_id}/images HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: {content_type}\r\nX-CLAT-Display-Name: {display_name}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    for chunk in body.chunks(5) {
        stream.write_all(chunk).unwrap();
    }
    let (status, response) = read_response(&mut stream);
    (
        status,
        serde_json::from_str(&response).expect("upload RPC result"),
    )
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([8, 15, 42, 255]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

#[test]
fn opaque_upload_id_supports_image_only_prompt_and_committed_retry() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-image-upload-prompt", TestBehavior::Success);
    let draft = open_draft(handle.addr, "draft-image-only-1");
    let scope = draft["draftScopeId"].as_str().unwrap();
    let second = open_draft(handle.addr, "draft-image-only-1");
    assert_eq!(second["draftScopeId"], draft["draftScopeId"]);

    let (status, uploaded) = upload_image(
        handle.addr,
        scope,
        "image/png",
        "browser-shot.png",
        &png_bytes(24, 16),
    );
    assert_eq!(status, 200, "{uploaded}");
    let upload_id = uploaded["value"]["uploadId"].as_str().unwrap();
    assert!(!upload_id.contains('/') && !upload_id.contains("browser-shot"));

    let body = serde_json::json!({
        "text": "",
        "draftScopeId": scope,
        "attachments": [upload_id],
        "clientMessageId": "web-image-message-1",
    })
    .to_string();
    let (status, accepted) = post_rpc_json(handle.addr, TEST_TOKEN, "prompt.send", &body);
    assert_eq!(status, 200, "{accepted}");
    assert_eq!(accepted["ok"], true);
    assert_eq!(accepted["value"]["receipt"]["state"], "committed");
    let attachment_id = accepted["value"]["receipt"]["attachment_ids"][0]
        .as_str()
        .unwrap();
    assert_ne!(attachment_id, upload_id, "commit mints durable identity");

    // Raw upload staging is gone, yet a same-key retry is answered from the
    // durable receipt before attempting to resolve the now-consumed id.
    let (status, retried) = post_rpc_json(handle.addr, TEST_TOKEN, "prompt.send", &body);
    assert_eq!(status, 200, "{retried}");
    assert_eq!(retried["value"]["receipt"], accepted["value"]["receipt"]);
    assert_eq!(
        count_keyed_user_messages(&storage_root, "web-image-message-1"),
        1
    );

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn attachment_bytes_are_readable_only_by_opaque_reachable_id_in_active_session() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-attachment-read-fence", TestBehavior::Success);
    let draft = open_draft(handle.addr, "draft-read-image-1");
    let scope = draft["draftScopeId"].as_str().unwrap();
    let source = png_bytes(24, 16);
    let (status, uploaded) = upload_image(
        handle.addr,
        scope,
        "image/png",
        "private-browser-shot.png",
        &source,
    );
    assert_eq!(status, 200, "{uploaded}");
    let upload_id = uploaded["value"]["uploadId"].as_str().unwrap();
    let request = serde_json::json!({
        "text": "",
        "draftScopeId": scope,
        "attachments": [upload_id],
        "clientMessageId": "web-image-read-message-1",
    })
    .to_string();
    let (_, accepted) = post_rpc_json(handle.addr, TEST_TOKEN, "prompt.send", &request);
    let attachment_id = accepted["value"]["receipt"]["attachment_ids"][0]
        .as_str()
        .unwrap();

    let raw = get_raw_response(
        handle.addr,
        &format!("/api/attachments/{attachment_id}"),
        TEST_TOKEN,
    );
    let (status, headers, body) = parse_raw_response_bytes(&raw);
    assert_eq!(status, 200, "{headers}\n{}", String::from_utf8_lossy(body));
    assert!(headers.contains("Content-Type: image/png"));
    assert!(headers.contains("Cache-Control: no-store"));
    let image = image::load_from_memory(body).expect("returned image bytes");
    assert_eq!(image.dimensions(), (24, 16));
    assert!(
        !String::from_utf8_lossy(&raw).contains("private-browser-shot"),
        "read response never echoes a host staging name"
    );

    let guessed = get_raw_response(
        handle.addr,
        "/api/attachments/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        TEST_TOKEN,
    );
    assert_eq!(parse_raw_response_bytes(&guessed).0, 404);
    let anonymous = get_raw_response(
        handle.addr,
        &format!("/api/attachments/{attachment_id}"),
        "wrong-token",
    );
    assert_eq!(parse_raw_response_bytes(&anonymous).0, 401);

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn opaque_image_draft_can_be_queued_as_active_run_steering() {
    let (handle, storage_root, project_root) = spawn_approval_serve("serve-image-steering");
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "hold at an approval boundary");
    client.wait_for("approval.requested", WAIT);
    let draft = open_draft(handle.addr, "draft-steering-image-1");
    let scope = draft["draftScopeId"].as_str().unwrap();
    let (status, uploaded) = upload_image(
        handle.addr,
        scope,
        "image/png",
        "steering-shot.png",
        &png_bytes(9, 7),
    );
    assert_eq!(status, 200, "{uploaded}");
    let upload_id = uploaded["value"]["uploadId"].as_str().unwrap();
    let body = serde_json::json!({
        "text": "inspect this while you work",
        "draftScopeId": scope,
        "attachments": [upload_id],
        "clientMessageId": "web-image-steering-1",
    })
    .to_string();
    let missing_key = serde_json::json!({
        "text": "inspect this while you work",
        "draftScopeId": scope,
        "attachments": [upload_id],
    })
    .to_string();
    let (_, unkeyed) = post_rpc_json(handle.addr, TEST_TOKEN, "steer.send", &missing_key);
    assert_eq!(unkeyed["ok"], false);
    assert_eq!(unkeyed["error"]["code"], "bad-request");

    let (status, queued) = post_rpc_json(handle.addr, TEST_TOKEN, "steer.send", &body);
    assert_eq!(status, 200, "{queued}");
    assert_eq!(queued["ok"], true);
    assert_eq!(queued["value"]["outcome"], "queued");
    assert_eq!(queued["value"]["receipt"]["state"], "reserved");
    assert_eq!(
        queued["value"]["receipt"]["attachment_ids"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // HTTP 应答在浏览器收到前丢失时，同 key/same digest 的 steer 重试
    // 只能取回同一 Reserved receipt，绝不再把 opaque id 当作新的文件
    // 能力接纳一次。
    let (status, replay) = post_rpc_json(handle.addr, TEST_TOKEN, "steer.send", &body);
    assert_eq!(status, 200, "{replay}");
    assert_eq!(replay["ok"], true);
    assert_eq!(replay["value"]["receipt"], queued["value"]["receipt"]);

    let conflicting = serde_json::json!({
        "text": "different payload",
        "draftScopeId": scope,
        "attachments": [upload_id],
        "clientMessageId": "web-image-steering-1",
    })
    .to_string();
    let (_, conflict) = post_rpc_json(handle.addr, TEST_TOKEN, "steer.send", &conflicting);
    assert_eq!(conflict["ok"], false);
    assert_eq!(conflict["error"]["code"], "bad-request");

    // 尚未在下一轮被 claim 的 steering 被取消时，raw upload 不能随
    // Reserved receipt 一起丢掉。浏览器保留草稿后以同一 opaque upload
    // id / client key 作为普通 prompt 重发，必须仍能完成受理。
    let (status, cancelled) = post(handle.addr, TEST_TOKEN, "run.cancel", "{}");
    assert_eq!(status, 200, "{cancelled:?}");
    client.wait_settled();
    let (status, restored) = post_rpc_json(handle.addr, TEST_TOKEN, "prompt.send", &body);
    assert_eq!(status, 200, "{restored}");
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(restored["value"]["receipt"]["state"], "committed");

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn claimed_image_steering_is_immediately_readable_as_a_session_attachment() {
    let gate = Arc::new(SteerGate::default());
    let (handle, storage_root, project_root) = spawn_serve(
        "serve-claimed-image-steering-read",
        TestBehavior::Steer(Arc::clone(&gate)),
    );
    prompt_send(handle.addr, "begin work");
    gate.wait_entered();
    let draft = open_draft(handle.addr, "draft-claimed-steering-image-1");
    let scope = draft["draftScopeId"].as_str().unwrap();
    let (status, uploaded) = upload_image(
        handle.addr,
        scope,
        "image/png",
        "claimed-shot.png",
        &png_bytes(6, 5),
    );
    assert_eq!(status, 200, "{uploaded}");
    let upload_id = uploaded["value"]["uploadId"].as_str().unwrap();
    let request = serde_json::json!({
        "text": "also run the tests",
        "draftScopeId": scope,
        "attachments": [upload_id],
        "clientMessageId": "claimed-image-steering-1",
    })
    .to_string();
    let (_, queued) = post_rpc_json(handle.addr, TEST_TOKEN, "steer.send", &request);
    let attachment_id = queued["value"]["receipt"]["attachment_ids"][0]
        .as_str()
        .unwrap()
        .to_owned();
    gate.release();

    let deadline = Instant::now() + WAIT;
    loop {
        let raw = get_raw_response(
            handle.addr,
            &format!("/api/attachments/{attachment_id}"),
            TEST_TOKEN,
        );
        let (status, _, body) = parse_raw_response_bytes(&raw);
        if status == 200 {
            assert_eq!(image::load_from_memory(body).unwrap().dimensions(), (6, 5));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "claimed image never became readable"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // Reachability is published at the recorder's durable claim point,
    // before the run necessarily enters its next provider call. The HTTP
    // read becoming 200 therefore cannot be used as a timing witness for
    // `saw_steering`; under the full parallel suite that assertion raced the
    // second request. Wait for the independent provider witness explicitly.
    let provider_deadline = Instant::now() + WAIT;
    while !gate.saw_steering.load(std::sync::atomic::Ordering::Acquire) {
        assert!(
            Instant::now() < provider_deadline,
            "the claimed steering image never reached the next model request"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn upload_scope_and_image_validation_fail_closed_without_host_paths() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-image-upload-fences", TestBehavior::Success);
    let first = open_draft(handle.addr, "draft-fence-1");
    let second = open_draft(handle.addr, "draft-fence-2");
    let first_scope = first["draftScopeId"].as_str().unwrap();
    let second_scope = second["draftScopeId"].as_str().unwrap();

    let (status, bad) = upload_image(
        handle.addr,
        first_scope,
        "image/png",
        "broken.png",
        b"not a png",
    );
    assert_eq!(status, 400, "{bad}");

    let (status, uploaded) = upload_image(
        handle.addr,
        first_scope,
        "image/png",
        "valid.png",
        &png_bytes(2, 2),
    );
    assert_eq!(status, 200, "{uploaded}");
    let upload_id = uploaded["value"]["uploadId"].as_str().unwrap();

    let cross_scope = serde_json::json!({
        "text": "cross scope",
        "draftScopeId": second_scope,
        "attachments": [upload_id],
    })
    .to_string();
    let (status, rejected) = post_rpc_json(handle.addr, TEST_TOKEN, "prompt.send", &cross_scope);
    assert_eq!(status, 200);
    assert_eq!(rejected["ok"], false);

    let forged_path = serde_json::json!({
        "text": "forged",
        "draftScopeId": first_scope,
        "attachments": [project_root.join("secret.png").display().to_string()],
    })
    .to_string();
    let (_, rejected) = post_rpc_json(handle.addr, TEST_TOKEN, "prompt.send", &forged_path);
    assert_eq!(rejected["ok"], false);
    assert!(
        !rejected
            .to_string()
            .contains(project_root.to_string_lossy().as_ref()),
        "error response must not echo a forged host path"
    );

    // Selection changes invalidate every prior scope even if its id leaks.
    let (status, result) = post(handle.addr, TEST_TOKEN, "session.new", "{}");
    assert_eq!(status, 200, "{result:?}");
    let (status, stale) = upload_image(
        handle.addr,
        first_scope,
        "image/png",
        "stale.png",
        &png_bytes(1, 1),
    );
    assert_eq!(status, 400, "{stale}");

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn selection_commit_cannot_race_an_old_draft_reservation_into_the_new_session() {
    let (storage_root, project_root, project) = setup("serve-selection-draft-linearization");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let bootstrap = BootstrapApplication::open(project, storage_root.clone()).unwrap();
    let application = bootstrap
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    crate::test_support::configure_test_model(&application);
    let app = Arc::new(Mutex::new(application));
    let shared = Arc::new(ServeShared::new(Arc::clone(&app), "unit".into(), 0));

    let generation = shared.selection_generation();
    let scope = shared
        .drafts
        .open_scope(
            "selection-race-draft",
            generation,
            shared.token_generation(),
            crate::DraftTarget::PendingSession {
                nonce: "selection-race".into(),
            },
        )
        .unwrap();
    let bytes = png_bytes(1, 1);
    let mut writer = shared
        .drafts
        .require()
        .unwrap()
        .begin_upload(
            &scope.draft_scope_id,
            generation,
            shared.token_generation(),
            bytes.len() as u64,
            "image/png",
            Some("race.png"),
        )
        .unwrap();
    writer.write_all(&bytes).unwrap();
    let upload = writer.finish().unwrap();

    // Stop prompt.send immediately before it acquires Application. The
    // selection writer already owns that lock, so its commit + generation
    // publication linearizes before draft reservation. Moving reservation
    // back above the Application lock makes this test admit the stale upload.
    let reached = Arc::new(std::sync::Barrier::new(2));
    let release = Arc::new(std::sync::Barrier::new(2));
    shared.inject_prompt_pre_admission_barriers(Arc::clone(&reached), Arc::clone(&release));
    let prompt_shared = Arc::clone(&shared);
    let scope_id = scope.draft_scope_id.clone();
    let upload_id = upload.upload_id.clone();
    let prompt = std::thread::spawn(move || {
        protocol::dispatch(
            "prompt.send",
            &serde_json::json!({
                "text": "must not cross selection",
                "draftScopeId": scope_id,
                "attachments": [upload_id],
            }),
            &prompt_shared,
        )
    });
    reached.wait();
    let mut application = shared.app.lock().unwrap();
    release.wait();
    application.new_session().unwrap();
    shared.advance_selection_generation();
    drop(application);

    let error = prompt
        .join()
        .unwrap()
        .expect_err("the old generation must fail before admission");
    assert_eq!(error.code, ErrorCode::BadRequest);
    assert!(shared.active_run_info().is_null());

    shared.mark_shutting_down();
    shared.drain_workers();
    drop(app);
    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

#[test]
fn session_share_prompt_cannot_cross_a_concurrent_selection_change() {
    let (storage, root, project) = setup("serve-share-selection-race");
    prepare_storage(&project, &storage, TestBehavior::Success);
    let bootstrap = BootstrapApplication::open(project, storage.clone()).unwrap();
    let mut application = bootstrap
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    crate::test_support::configure_test_model(&application);
    let (tx, rx) = std::sync::mpsc::channel();
    let run = application
        .start_run(crate::application::ApplicationRunRequest {
            message: crate::message::PendingMessage::from_front_end("source", None, Vec::new()),
            asker: None,
            approver: Arc::new(|_: crate::PermissionRequest, _: &crate::CancelToken| {
                crate::PermissionDecision::Allow
            }),
            events: Box::new(crate::test_support::SharedEvents(Arc::new(Mutex::new(
                Vec::new(),
            )))),
            completion: tx,
        })
        .unwrap();
    run.join().unwrap();
    rx.recv_timeout(crate::test_support::HANG).unwrap().unwrap();
    // 完成通知先于 journal 最后一次落盘。这段窗口里流式读会拒绝
    // “读到一半文件变了”；下一次读即成功。见 ag8_wait_idle。
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut reference = loop {
        match application.history_reader().search(
            crate::application::HistorySearch {
                query: "source".into(),
                ..Default::default()
            },
            &crate::CancelToken::new(),
        ) {
            Ok(page) => {
                if let Some(hit) = page.hits.into_iter().next() {
                    break hit.reference;
                }
            }
            Err(error) if error.to_string().contains("changed while streaming") => {}
            Err(error) => panic!("history search failed: {error}"),
        }
        assert!(
            Instant::now() < deadline,
            "committed history stayed unreadable after the run"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    reference.seq = None;
    application.new_session().unwrap();
    let preview = application
        .history_reader()
        .share(&reference, None, &crate::CancelToken::new())
        .unwrap();
    let app = Arc::new(Mutex::new(application));
    let shared = Arc::new(ServeShared::new(Arc::clone(&app), "unit".into(), 0));
    let (reached_tx, reached_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    shared.inject_prompt_pre_admission_channels(reached_tx, release_rx);
    let prompt_shared = shared.clone();
    let prompt = std::thread::spawn(move || {
        protocol::dispatch(
            "prompt.send",
            &serde_json::json!({
                "text":"", "sessionShares":[{"reference":reference,"recent_turns":null,"version":preview.version}]
            }),
            &prompt_shared,
        )
    });
    reached_rx.recv_timeout(crate::test_support::HANG).unwrap();
    let mut application = shared.app.lock().unwrap();
    application.new_session().unwrap();
    shared.advance_selection_generation();
    drop(application);
    release_tx.send(()).unwrap();
    assert!(prompt.join().unwrap().is_err());
    assert!(shared.active_run_info().is_null());
    shared.mark_shutting_down();
    shared.drain_workers();
    drop(app);
    let shared = Arc::try_unwrap(shared).ok().unwrap();
    Arc::try_unwrap(shared.app)
        .ok()
        .unwrap()
        .into_inner()
        .unwrap()
        .close()
        .unwrap();
    crate::test_support::cleanup_tree(&storage);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn rpc_selection_errors_publish_the_committed_generation_before_returning() {
    let (storage_root, project_root, project) = setup("serve-selection-error-generation");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let bootstrap = BootstrapApplication::open(project, storage_root.clone()).unwrap();
    let application = bootstrap
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    crate::test_support::configure_test_model(&application);
    let app = Arc::new(Mutex::new(application));

    let materialize = |app: &Arc<Mutex<crate::TrustedProjectApplication>>, text: &str| {
        fn allow_all(
            _request: crate::PermissionRequest,
            _cancel: &crate::model::CancelToken,
        ) -> crate::PermissionDecision {
            crate::PermissionDecision::Allow
        }
        let (completion_tx, completion_rx) = std::sync::mpsc::channel();
        let handle = app
            .lock()
            .unwrap()
            .start_run(crate::ApplicationRunRequest {
                message: crate::message::PendingMessage::text(text),
                approver: Arc::new(allow_all),
                asker: None,
                events: Box::new(crate::test_support::SharedEvents(Arc::new(Mutex::new(
                    Vec::new(),
                )))),
                completion: completion_tx,
            })
            .unwrap();
        handle.join().unwrap();
        completion_rx.recv().unwrap().unwrap();
    };

    materialize(&app, "first session");
    materialize(&app, "first session follow-up");
    let first = app.lock().unwrap().current_session_id().unwrap();
    let shared = Arc::new(ServeShared::new(Arc::clone(&app), "unit".into(), 0));

    let history = protocol::dispatch(
        "session.history",
        &serde_json::json!({"max_messages": 1}),
        &shared,
    )
    .unwrap();
    assert_eq!(history["has_more"], true);
    let history_events = history["events"].as_array().unwrap();
    assert_eq!(
        history_events
            .iter()
            .filter(|event| matches!(
                event["type"].as_str(),
                Some("user_message" | "assistant_message")
            ))
            .count(),
        2
    );
    assert!(
        history_events
            .iter()
            .all(|event| { event["seq"].is_u64() && event["turn"].is_u64() })
    );
    let first_seq = history_events.first().unwrap()["seq"].as_u64().unwrap();
    let older = protocol::dispatch(
        "session.history",
        &serde_json::json!({"before_seq": first_seq, "max_messages": 1}),
        &shared,
    )
    .unwrap();
    assert_eq!(older["has_more"], false);
    assert!(
        older["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["seq"].as_u64().is_some_and(|seq| seq < first_seq))
    );

    let generation = shared.selection_generation();
    app.lock().unwrap().inject_next_session_quiesce_failure();
    let error = protocol::dispatch("session.new", &serde_json::json!({}), &shared)
        .expect_err("post-commit new cleanup failure remains visible");
    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(app.lock().unwrap().current_session_id(), None);
    assert_eq!(shared.selection_generation(), generation + 1);

    materialize(&app, "second session");
    let generation = shared.selection_generation();
    app.lock().unwrap().inject_next_session_quiesce_failure();
    let error = protocol::dispatch(
        "session.switch",
        &serde_json::json!({"id": first.as_str()}),
        &shared,
    )
    .expect_err("post-commit switch cleanup failure remains visible");
    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(app.lock().unwrap().current_session_id(), Some(first));
    assert_eq!(shared.selection_generation(), generation + 1);

    shared.mark_shutting_down();
    shared.drain_workers();
    drop(app);
    let shared = Arc::try_unwrap(shared).ok().expect("sole shared owner");
    let application = Arc::try_unwrap(shared.app)
        .ok()
        .expect("sole application owner")
        .into_inner()
        .unwrap();
    application.close().unwrap();
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

// ---- 显式 --token 只属本次进程，不污染持久 token/journal ----

#[test]
fn explicit_token_never_reaches_disk() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-token-hygiene", TestBehavior::Success);
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "hi");
    client.wait_settled();

    // 全量扫描 storage 树：journal（zstd 压缩）、控制面、一切文件。
    // 缺省模式唯一允许的凭据文件由下一测试单独锁定。
    let mut found = Vec::new();
    scan_for(&storage_root, TEST_TOKEN.as_bytes(), &mut found);
    assert!(found.is_empty(), "token 出现在落盘文件里: {found:?}");

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn persistent_token_survives_restart_and_rotation_revokes_the_old_bearer() {
    let (storage_root, project_root, project) = setup("serve-token-lifecycle");
    prepare_storage(&project, &storage_root, TestBehavior::Success);

    let start = |port, rotate_token| {
        crate::serve::serve_with_with_queue(
            project.clone(),
            Some(storage_root.clone()),
            ServeArgs {
                trust: false,
                port,
                token: None,
                rotate_token,
                no_open: true,
                im: None,
            },
            |bootstrap| {
                bootstrap
                    .with_permission_modes()
                    .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
                        behavior: TestBehavior::Success,
                    }))
            },
            Arc::new(AtomicBool::new(false)),
            super::state::SUBSCRIBER_QUEUE_FRAMES,
        )
        .unwrap()
    };

    let first = start(0, false);
    let port = first.port();
    let first_token = first.token.clone();
    let expected_token_path = storage_root.join(super::token::FILE_NAME);
    assert_eq!(
        first.token_path.as_deref(),
        Some(expected_token_path.as_path())
    );
    assert_eq!(validate_pairing(first.addr, &first_token), 200);
    first.shutdown();
    assert!(first.join().accept.is_ok());

    let second = start(port, false);
    assert_eq!(second.token, first_token, "restart must reuse web-token");
    assert_eq!(
        post(second.addr, &first_token, "session.list", "{}").0,
        200,
        "stable port + token keeps the installed PWA credential valid"
    );
    second.shutdown();
    assert!(second.join().accept.is_ok());

    let rotated = start(port, true);
    assert_ne!(rotated.token, first_token);
    assert_eq!(
        post(rotated.addr, &first_token, "session.list", "{}").0,
        401,
        "rotation must revoke the old browser Bearer"
    );
    assert_eq!(validate_pairing(rotated.addr, &rotated.token), 200);
    cleanup(rotated, &storage_root, &project_root);
}

fn scan_for(root: &Path, needle: &[u8], found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_for(&path, needle, found);
        } else if let Ok(bytes) = std::fs::read(&path)
            && bytes.windows(needle.len()).any(|window| window == needle)
        {
            found.push(path);
        }
    }
}

// ---- 订阅六步 + 活跃 run 缓冲重发（验收 9，INV-S4 判别锚）----

#[test]
fn mid_run_subscription_gets_full_replay_and_complete_run_buffer() {
    let (handle, storage_root, project_root) = spawn_approval_serve("serve-mid-run-subscribe");

    // 首连接：订阅 → 发起 run → 等审批请求（确定性半途闸：run 稳定
    // 停在 approval.requested）。
    let mut first = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "run echo");
    let approval = first.wait_for("approval.requested", WAIT);

    // 中途第二连接：仅回放本轮之前的历史 + subscribed +
    // 本 run 缓冲全量重发（从 run 头开始，无中段截断）。
    let mut second = SseClient::connect(handle.addr);
    // 屏障：重发段覆盖到 tool_requested（审批 pending 期间 RunEvent 流
    // 的最后事实——permission_checked 在 decide 返回后才发射，此刻尚
    // 不存在）。到达即证明前缀完整投递、无中段截断。
    second.wait_for_run_event("tool_requested", WAIT);
    let boundary = |client: &SseClient| {
        client
            .frames
            .iter()
            .find_map(|frame| {
                if frame.event.as_deref() != Some("notice") {
                    return None;
                }
                let control = ctl_of(frame);
                (control["kind"] == "run_turn_target").then(|| {
                    control["payload"]["turn_target"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
            })
            .expect("the live prefix includes the turn target")
    };
    let target = boundary(&first);
    assert_eq!(boundary(&second), target);
    let (_, workbench) = post_rpc_json(handle.addr, TEST_TOKEN, "workbench.info", "{}");
    assert_eq!(workbench["value"]["active_run"]["turn_target"], target);
    let replay_types: Vec<String> = second
        .frames
        .iter()
        .filter(|frame| frame.event.as_deref() == Some("replay"))
        .map(replay_kind_of)
        .collect();
    assert!(
        !replay_types.iter().any(|kind| kind == "user_message"),
        "本轮消息只由 live 前缀承载: {replay_types:?}"
    );
    // 实时族从 run 头开始：第一个事件帧是 run_started。
    let second_events = second.run_events();
    assert_eq!(
        second_events.first().map(crate::wire::wire_event_type_tag),
        Some("run_started"),
        "缓冲重发必须从 run 头开始: {:?}",
        second
            .frames
            .iter()
            .map(|frame| frame.event.clone())
            .collect::<Vec<_>>()
    );
    // 无重复帧（缓冲段与队列段不重叠）：每帧 id 唯一。
    let mut ids: Vec<u64> = second.frames.iter().filter_map(|frame| frame.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids.len(),
        second.frames.iter().filter(|f| f.id.is_some()).count(),
        "帧 id 不得重复"
    );
    // 第二连接能看到审批请求之前的完整事件序列（run 头 → tool_requested）。
    let second_types: Vec<&str> = second_events
        .iter()
        .map(crate::wire::wire_event_type_tag)
        .collect();
    assert!(second_types.contains(&"tool_requested"), "{second_types:?}");

    // 放行审批：两个连接都收到 settled，run 完成。
    let rpc_id = ctl_of(&approval)
        .get("rpc_id")
        .and_then(|value| value.as_str())
        .expect("rpc_id")
        .to_owned();
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "approval.respond",
        &format!(r#"{{"rpcId":"{rpc_id}","decision":"allow"}}"#),
    );
    assert_eq!(status, 200, "{result:?}");
    result.expect("respond ok");

    let first_settled = first.wait_settled();
    let second_settled = second.wait_settled();
    for settled in [&first_settled, &second_settled] {
        assert_eq!(settled_outcome_type(settled), "completed");
    }
    // 放行后工具真实执行（run_command 的结构化结果在 ToolFinished）。
    let second_types: Vec<&str> = second
        .run_events()
        .iter()
        .map(crate::wire::wire_event_type_tag)
        .collect();
    assert!(second_types.contains(&"tool_started"), "{second_types:?}");
    assert!(second_types.contains(&"tool_finished"), "{second_types:?}");
    assert_eq!(
        second_types.last(),
        Some(&"run_completed"),
        "{second_types:?}"
    );

    cleanup(handle, &storage_root, &project_root);
}

// ---- prompt.settled 三 outcome 恰一（验收 10，INV-S6）----

#[test]
fn prompt_settled_covers_all_three_outcomes_exactly_once() {
    // 腿 1：成功。
    let (handle, storage_root, project_root) =
        spawn_serve("serve-settled-success", TestBehavior::Success);
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "hi");
    let settled = client.wait_settled();
    let ctl = ctl_of(&settled);
    assert_eq!(
        ctl.get("outcome")
            .and_then(|o| o.get("type"))
            .and_then(|t| t.as_str()),
        Some("completed")
    );
    assert_eq!(
        ctl.get("prompt_rpc_id").and_then(|id| id.as_str()),
        Some(prompt_rpc_of(&settled).as_str()),
        "settled 携带受理时的 rpc id"
    );
    let outline = ctl
        .get("message_outline")
        .and_then(serde_json::Value::as_array)
        .expect("settlement refreshes the durable navigator outline");
    assert_eq!(outline.len(), 2);
    assert!(outline.iter().all(|item| item["seq"].is_u64()));
    // 恰一 settled：wait_settled 已取走那一帧，此后不应再出现第二个。
    std::thread::sleep(Duration::from_millis(300));
    client.consume_available();
    assert_eq!(
        client
            .frames
            .iter()
            .filter(|f| f.event.as_deref() == Some("prompt.settled"))
            .count(),
        0,
        "settled 恰一（不得出现第二帧）"
    );
    cleanup(handle, &storage_root, &project_root);

    // 腿 2：失败。
    let (handle, storage_root, project_root) =
        spawn_serve("serve-settled-fail", TestBehavior::Failure);
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "hi");
    let settled = client.wait_settled();
    assert_eq!(
        ctl_of(&settled)
            .get("outcome")
            .and_then(|o| o.get("type"))
            .and_then(|t| t.as_str()),
        Some("failed")
    );
    cleanup(handle, &storage_root, &project_root);

    // 腿 3：steering 后取消（steer 排队成功 → run.cancel → cancelled）。
    let (handle, storage_root, project_root) =
        spawn_serve("serve-settled-cancel", TestBehavior::Cancel);
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "slow work");
    // 等首个实时帧（run 已在跑），steer 应排队。
    client.wait_for("event", WAIT);
    let (status, result) = post(handle.addr, TEST_TOKEN, "steer.send", r#"{"text":"more"}"#);
    assert_eq!(status, 200, "{result:?}");
    assert_eq!(result.expect("steer ok").get("outcome").unwrap(), "queued");
    let (status, result) = post(handle.addr, TEST_TOKEN, "run.cancel", "{}");
    assert_eq!(status, 200, "{result:?}");
    result.expect("cancel ok");
    let settled = client.wait_settled();
    assert_eq!(
        ctl_of(&settled)
            .get("outcome")
            .and_then(|o| o.get("type"))
            .and_then(|t| t.as_str()),
        Some("cancelled")
    );
    let types: Vec<&str> = client
        .run_events()
        .iter()
        .map(crate::wire::wire_event_type_tag)
        .collect();
    assert_eq!(types.last().copied(), Some("run_cancelled"), "{types:?}");
    cleanup(handle, &storage_root, &project_root);
}

fn prompt_rpc_of(settled: &ParsedSseFrame) -> String {
    ctl_of(settled)
        .get("prompt_rpc_id")
        .and_then(|id| id.as_str())
        .expect("prompt_rpc_id")
        .to_owned()
}

// ---- busy（验收 11，INV-S6）----

#[test]
fn prompt_send_is_busy_while_a_run_is_active() {
    let (handle, storage_root, project_root) = spawn_serve("serve-busy", TestBehavior::Cancel);
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "slow work");
    client.wait_for("event", WAIT);

    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "prompt.send",
        r#"{"text":"again"}"#,
    );
    assert_eq!(status, 200);
    assert_eq!(result.unwrap_err(), ErrorCode::Busy);
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "model.overrides.set",
        r#"{"field":"output_limit","state":"clear"}"#,
    );
    assert_eq!(status, 200);
    assert_eq!(result.unwrap_err(), ErrorCode::Busy);

    // 收尾：取消活跃 run，第二次受理恢复可用（Cancel 行为会再次阻塞
    // 直到取消——发完 prompt 后再取消一次）。
    post(handle.addr, TEST_TOKEN, "run.cancel", "{}")
        .1
        .expect("cancel ok");
    client.wait_settled();
    prompt_send(handle.addr, "next");
    client.wait_for("event", WAIT);
    post(handle.addr, TEST_TOKEN, "run.cancel", "{}")
        .1
        .expect("cancel ok");
    client.wait_settled();

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn thinking_override_during_run_applies_only_to_the_next_run() {
    let gate = Arc::new(SteerGate::default());
    let (handle, storage, project) = spawn_serve_observed(
        "serve-next-run-thinking",
        TestBehavior::Steer(Arc::clone(&gate)),
        super::state::SUBSCRIBER_QUEUE_FRAMES,
        |app| {
            app.update_model_config::<_, crate::ApplicationError>(|config| {
                config.endpoint = "https://api.deepseek.com".into();
                Ok(())
            })
            .unwrap();
        },
    );
    let update = |level| {
        post_rpc_json(
            handle.addr,
            TEST_TOKEN,
            "model.overrides.set",
            &serde_json::json!({"field":"thinking_level","state":"set","value":level}).to_string(),
        )
        .1
    };
    assert_eq!(update("high")["ok"], true);
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "start work");
    gate.wait_entered();
    let updated = update("max");
    let (_, queued) = post(
        handle.addr,
        TEST_TOKEN,
        "steer.send",
        r#"{"text":"also run the tests"}"#,
    );
    gate.release();
    assert_eq!(updated["ok"], true, "{updated}");
    assert_eq!(updated["value"]["override"]["value"], "max");
    assert_eq!(queued.unwrap()["outcome"], "queued");
    client.wait_settled();
    prompt_send(handle.addr, "next run");
    client.wait_settled();
    let efforts = gate.request_efforts.lock().unwrap();
    assert_eq!(
        *efforts,
        [Some("high".into()), Some("high".into()), Some("max".into())]
    );
    drop(efforts);
    cleanup(handle, &storage, &project);
}

#[test]
fn session_compact_rpc_is_durable_replayable_and_releases_the_frontend_slot() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-session-compact", TestBehavior::Success);
    let mut client = SseClient::connect(handle.addr);

    // Title commits independently advance the journal revision; isolate the
    // successful compaction contract from that legitimate competing writer.
    post(
        handle.addr,
        TEST_TOKEN,
        "model.utility.set",
        r#"{"naming_enabled":false,"suggestions_enabled":false,"automatic_followups":false}"#,
    )
    .1
    .expect("disable unrelated utility writes");

    let (_, no_session) = post(
        handle.addr,
        TEST_TOKEN,
        "session.compact",
        r#"{"action":"start"}"#,
    );
    assert_eq!(no_session.unwrap_err(), ErrorCode::BadRequest);

    for turn in 0..5 {
        // The checkpoint frame must strictly shrink real source content.
        prompt_send(
            handle.addr,
            &format!("history turn {turn} {}", "evidence ".repeat(300)),
        );
        assert_eq!(settled_outcome_type(&client.wait_settled()), "completed");
    }

    let (status, started) = post(
        handle.addr,
        TEST_TOKEN,
        "session.compact",
        r#"{"action":"start"}"#,
    );
    assert_eq!(status, 200, "{started:?}");
    assert_eq!(started.expect("compaction starts")["status"], "started");
    let (_, duplicate) = post(
        handle.addr,
        TEST_TOKEN,
        "session.compact",
        r#"{"action":"start"}"#,
    );
    assert_eq!(duplicate.unwrap_err(), ErrorCode::Busy);

    let started_notice = wait_for_compaction_notice(&mut client, "started");
    assert_eq!(started_notice["kind"], "compaction");
    assert_eq!(started_notice["payload"]["status"], "started");
    let finished_notice = wait_for_compaction_notice(&mut client, "finished");
    assert_eq!(finished_notice["kind"], "compaction");
    assert_eq!(finished_notice["payload"]["status"], "finished");
    assert_eq!(
        finished_notice["payload"]["succeeded"], true,
        "{finished_notice}"
    );

    let (_, snapshot) = post(handle.addr, TEST_TOKEN, "workbench.info", "{}");
    let snapshot = snapshot.expect("workbench snapshot");
    assert!(snapshot["active_compaction"].is_null());
    assert!(
        snapshot["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|capability| capability == "session-compaction")
    );
    let (_, idle_cancel) = post(
        handle.addr,
        TEST_TOKEN,
        "session.compact",
        r#"{"action":"cancel"}"#,
    );
    assert_eq!(idle_cancel.expect("idle cancellation")["status"], "idle");

    // A cold SSE projection must recover the durable compaction event, then a
    // subsequent run must still use the folded history successfully.
    drop(client);
    let mut reconnected = SseClient::connect(handle.addr);
    let mut saw_compaction = false;
    for _ in 0..64 {
        let frame = reconnected.wait_for("replay", WAIT);
        if replay_kind_of(&frame) == "compaction" {
            saw_compaction = true;
            break;
        }
    }
    assert!(saw_compaction, "cold replay must expose durable compaction");
    prompt_send(handle.addr, "after compact");
    assert_eq!(
        settled_outcome_type(&reconnected.wait_settled()),
        "completed"
    );

    cleanup(handle, &storage_root, &project_root);
}

// ---- M-02/M-03（审查 2026-08-27）：committed 幂等重试的执行侧闭环 ----

/// 不变量（MM-I11 执行侧，删掉 `committed_retry_check` 拦截即红）：
/// - 同 key 同 payload 重试 → **不重复 append**（物理日志里该键的
///   user/message 恒为 1 条），返回原 committed 回执（duplicate 应答）；
/// - 同 key 异 payload → conflict（bad-request），journal 不新增；
/// - 异 key → 照常接纳；
/// - M-03：prompt.send 受理响应与 `prompt.settled` 帧均携带回执
///   （受理时点 user/message 已 append+flush，journal 即权威）。
#[test]
fn prompt_send_committed_retry_is_idempotent_and_conflicts_on_divergence() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-mm1a-idempotent", TestBehavior::Success);
    let mut client = SseClient::connect(handle.addr);

    // 首次提交：受理响应已携带 committed 回执。
    let (status, result) = prompt_send_keyed(handle.addr, "do it once", "mm1a-key-1");
    assert_eq!(status, 200, "{result:?}");
    let accepted = result.expect("accepted");
    assert_eq!(
        accepted["receipt"]["state"], "committed",
        "the acceptance answer carries the committed receipt: {accepted}"
    );
    assert_eq!(accepted["receipt"]["client_message_id"], "mm1a-key-1");
    let first_message_id = accepted["receipt"]["committed_message_id"]
        .as_str()
        .expect("committed message id")
        .to_owned();
    // settled 帧同样携带回执（完成态）。
    let settled = client.wait_settled();
    let settled_ctl = ctl_of(&settled);
    assert_eq!(settled_ctl["receipt"]["state"], "committed");
    assert_eq!(
        settled_ctl["receipt"]["committed_message_id"].as_str(),
        Some(first_message_id.as_str())
    );

    // 同 key 同 payload 重试：幂等成功，journal 不重复。
    let (status, result) = prompt_send_keyed(handle.addr, "do it once", "mm1a-key-1");
    assert_eq!(status, 200, "{result:?}");
    let replayed = result.expect("idempotent success");
    assert_eq!(replayed["kind"], "receipt");
    assert_eq!(replayed["duplicate"], true);
    assert_eq!(
        replayed["receipt"]["committed_message_id"].as_str(),
        Some(first_message_id.as_str()),
        "the retry returns the ORIGINAL receipt"
    );
    assert_eq!(
        count_keyed_user_messages(&storage_root, "mm1a-key-1"),
        1,
        "an idempotent retry must not append a second user/message"
    );

    // 同 key 异 payload：conflict，journal 不新增。
    let (status, result) = prompt_send_keyed(handle.addr, "different payload", "mm1a-key-1");
    assert_eq!(status, 200, "{result:?}");
    assert_eq!(result.unwrap_err(), ErrorCode::BadRequest);
    assert_eq!(
        count_keyed_user_messages(&storage_root, "mm1a-key-1"),
        1,
        "a conflicting retry must not append"
    );

    // 异 key：照常接纳（受理响应照常可用）。
    let (status, result) = prompt_send_keyed(handle.addr, "another", "mm1a-key-2");
    assert_eq!(status, 200, "{result:?}");
    assert!(result.expect("accepted").get("prompt_rpc_id").is_some());
    client.wait_settled();
    assert_eq!(count_keyed_user_messages(&storage_root, "mm1a-key-2"), 1);
    assert_eq!(count_keyed_user_messages(&storage_root, "mm1a-key-1"), 1);

    cleanup(handle, &storage_root, &project_root);
}

/// W7 end-to-end contract: an injected worker-start channel loss occurs after
/// user/message append+flush. The RPC error carries the authoritative
/// Committed/non-retryable receipt; replaying the same client key is then an
/// idempotent success and does not append a second message.
#[test]
fn mm2_w7_post_commit_start_failure_projects_receipt_and_retry_is_idempotent() {
    let (handle, storage_root, project_root) =
        spawn_serve_with_start_receive_failure("serve-mm2-w7-postcommit");
    let body = r#"{"text":"land exactly once","clientMessageId":"mm2-w7-rpc"}"#;

    let (status, failed) = post_rpc_json(handle.addr, TEST_TOKEN, "prompt.send", body);
    assert_eq!(status, 200, "{failed}");
    assert_eq!(failed["ok"], false);
    assert_eq!(failed["error"]["code"], "internal");
    assert_eq!(failed["error"]["receipt"]["state"], "committed");
    assert_eq!(failed["error"]["receipt"]["retryable"], false);
    assert_eq!(
        failed["error"]["receipt"]["failure_phase"],
        "worker-start-send"
    );
    let committed_message_id = failed["error"]["receipt"]["committed_message_id"]
        .as_str()
        .expect("committed message id")
        .to_owned();
    assert_eq!(count_keyed_user_messages(&storage_root, "mm2-w7-rpc"), 1);

    let (status, retried) = prompt_send_keyed(handle.addr, "land exactly once", "mm2-w7-rpc");
    assert_eq!(status, 200, "{retried:?}");
    let retried = retried.expect("committed retry is success");
    assert_eq!(retried["kind"], "receipt");
    assert_eq!(retried["duplicate"], true);
    assert_eq!(
        retried["receipt"]["committed_message_id"].as_str(),
        Some(committed_message_id.as_str())
    );
    assert_eq!(count_keyed_user_messages(&storage_root, "mm2-w7-rpc"), 1);

    cleanup(handle, &storage_root, &project_root);
}

// ---- 审批穿网（验收 12，INV-S3）----

#[test]
fn approval_callback_fail_closed_first_answer_wins_and_late_allow_is_not_pending() {
    // 腿 a：deny → 结构化拒绝、工具不执行、run 完成。
    let (handle, storage_root, project_root) = spawn_approval_serve("serve-approval-deny");
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "run echo");
    let approval = client.wait_for("approval.requested", WAIT);
    let rpc_id = approval_rpc_id(&approval);
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "approval.respond",
        &format!(r#"{{"rpcId":"{rpc_id}","decision":"deny"}}"#),
    );
    assert_eq!(status, 200, "{result:?}");
    result.expect("respond ok");
    client.wait_settled();
    let types: Vec<&str> = client
        .run_events()
        .iter()
        .map(crate::wire::wire_event_type_tag)
        .collect();
    assert!(types.contains(&"permission_denied"), "{types:?}");
    assert!(
        !types.contains(&"tool_started") && !types.contains(&"tool_finished"),
        "被拒调用从不执行: {types:?}"
    );
    assert_eq!(types.last(), Some(&"run_completed"), "{types:?}");
    // 首答即赢：对同一 rpcId 的第二次 respond → not-pending。
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "approval.respond",
        &format!(r#"{{"rpcId":"{rpc_id}","decision":"allow"}}"#),
    );
    assert_eq!(status, 200, "{result:?}");
    assert_eq!(result.unwrap_err(), ErrorCode::NotPending);
    // 迟到 allow 零效果：settled 已是终局，不再出现新事件。
    let settled_before = client.frames.len();
    std::thread::sleep(Duration::from_millis(300));
    client.consume_available();
    assert!(
        client.frames[settled_before..]
            .iter()
            .all(|frame| frame.event.as_deref() != Some("event")),
        "迟到 allow 不得产生任何新实时事件"
    );
    cleanup(handle, &storage_root, &project_root);

    // 腿 b：run 取消解锁审批（fail-closed 之一）。
    let (handle, storage_root, project_root) = spawn_approval_serve("serve-approval-cancel");
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "run echo");
    client.wait_for("approval.requested", WAIT);
    post(handle.addr, TEST_TOKEN, "run.cancel", "{}")
        .1
        .expect("cancel ok");
    let settled = client.wait_settled();
    assert_eq!(
        ctl_of(&settled)
            .get("outcome")
            .and_then(|o| o.get("type"))
            .and_then(|t| t.as_str()),
        Some("cancelled")
    );
    // 取消路径的审批拒绝在 RunEvent 词汇里可见（permission_denied）。
    let types: Vec<&str> = client
        .run_events()
        .iter()
        .map(crate::wire::wire_event_type_tag)
        .collect();
    assert!(types.contains(&"permission_denied"), "{types:?}");
    cleanup(handle, &storage_root, &project_root);

    // 腿 c：订阅全断 → Deny（fail-closed 之二）。
    let (handle, storage_root, project_root) = spawn_approval_serve("serve-approval-disconnect");
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "run echo");
    client.wait_for("approval.requested", WAIT);
    drop(client); // 唯一订阅连接离开：无人可答
    // 断线检测走心跳 tick 的 peek（≤15s + 1s 探测）→ Deny → run 完成。
    // 用 session.info 轮询等待（不占订阅席位——重连本身会顶回订阅数，
    // 轮询订阅会让「全断」判定反复推迟）。
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let (_, result) = post(handle.addr, TEST_TOKEN, "session.info", "{}");
        if let Ok(value) = result
            && value.get("active_run") == Some(&serde_json::Value::Null)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "断线即拒未在期限内完成 run（active_run 仍非空）"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    // 晚到订阅者看不到 settled（活控制面帧不重放——重连=重建以
    // journal 为准）：拒绝事实经重放族可见。
    let reconnect = SseClient::connect(handle.addr);
    let replay_all: Vec<String> = reconnect
        .frames
        .iter()
        .filter(|frame| frame.event.as_deref() == Some("replay"))
        .map(|frame| frame.data.clone())
        .collect();
    assert!(
        replay_all
            .iter()
            .any(|data| data.contains("permission_checked")
                && (data.contains("deny") || data.contains("unavailable"))),
        "断线即拒必须在 journal 重放可见: {replay_all:?}"
    );
    assert!(
        reconnect.events().is_empty(),
        "无活跃 run：重建后没有实时帧"
    );
    cleanup(handle, &storage_root, &project_root);
}

fn approval_rpc_id(frame: &ParsedSseFrame) -> String {
    ctl_of(frame)
        .get("rpc_id")
        .and_then(|value| value.as_str())
        .expect("rpc_id")
        .to_owned()
}

#[test]
fn subscribed_outline_matches_settled_navigation_metadata() {
    let (handle, storage, project) = spawn_serve("subscribed-outline", TestBehavior::Success);
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "outline metadata");
    let settled = ctl_of(&client.wait_settled());
    let mut rebuilt = SseClient::pending(handle.addr);
    let subscribed = ctl_of(&rebuilt.wait_for("subscribed", WAIT));
    let expected = settled["message_outline"]
        .as_array()
        .expect("settled outline");
    assert!(!expected.is_empty());
    assert!(
        expected
            .iter()
            .all(|item| item["renderable"].is_boolean() && item["time_ms"].as_i64().is_some())
    );
    let actual = subscribed["message_outline"].clone();
    drop(client);
    drop(rebuilt);
    cleanup(handle, &storage, &project);
    assert_eq!(
        actual, settled["message_outline"],
        "reconnect must preserve eligibility and timing, not drop every map item"
    );
}

// ---- 慢消费者（验收 13，INV-S7）----

#[test]
fn slow_consumer_is_disconnected_and_reconnect_rebuilds() {
    // 48 × 128KiB ≈ 6MiB 事件流：单请求、不撞 B1 花费护栏（每请求
    // 预留 ~16K token），却确定性打满「内核缓冲 + 队列 16」——INV-S7
    // 的溢出摘除必然触发。精确语义另由状态层单测钉住。
    let (handle, storage_root, project_root) = spawn_serve_with_queue(
        "serve-slow-consumer",
        TestBehavior::HugeDeltas { count: 48 },
        16,
    );

    // 只连不读：订阅已在服务端注册，客户端零消费。
    let mut silent = sse_connect_raw(handle.addr);
    // 观察者连接：正常消费——慢消费者不得拖累 run（INV-S7）。
    let mut reader = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "hi");
    let settled = reader.wait_settled();
    assert_eq!(
        settled_outcome_type(&settled),
        "completed",
        "run 不受慢消费者影响，照常完成"
    );

    // 慢消费者已被服务端摘除并半关：读它返回 EOF（排空内核缓冲后
    // 连接结束，心跳不再喂它）。
    let mut leftover = Vec::new();
    let _ = silent.read_to_end(&mut leftover);
    assert!(!leftover.is_empty(), "摘除前积累的帧已写入");

    // PWA2-01 回归腿（确定性）：第一客户端被关后，第二客户端必达
    // `subscribed`——生命周期状态机 CONNECT → REPLAYING → SUBSCRIBED
    // 或显式失败，不得悬挂在重放段。
    let rebuilt = SseClient::connect(handle.addr);
    // 次序锁定：replay.begin → 重放族 → replay.end → subscribed。
    let events_of = |frame: &ParsedSseFrame| frame.event.clone().unwrap_or_default();
    let order: Vec<String> = rebuilt.frames.iter().map(events_of).collect();
    let begin = order
        .iter()
        .position(|event| event == "replay.begin")
        .expect("replay.begin");
    let end = order
        .iter()
        .position(|event| event == "replay.end")
        .expect("replay.end");
    // connect() 已等到 subscribed（否则当场超时）——此处锁定次序：
    // replay.begin → 重放族 → replay.end，subscribed 在其后到达。
    assert!(
        rebuilt.subscribed_seen && begin < end,
        "subscribed must always follow the replay phase (PWA2-01): {order:?}"
    );
    let replay_kinds: Vec<String> = rebuilt
        .frames
        .iter()
        .filter(|frame| frame.event.as_deref() == Some("replay"))
        .map(replay_kind_of)
        .collect();
    assert!(
        replay_kinds.iter().any(|kind| kind == "user_message"),
        "{replay_kinds:?}"
    );
    assert!(
        replay_kinds.iter().any(|kind| kind == "assistant_message"),
        "{replay_kinds:?}"
    );
    assert!(
        rebuilt.events().is_empty(),
        "无活跃 run，重建后不应有实时帧重发"
    );

    cleanup(handle, &storage_root, &project_root);
}

/// INV-S7 的精确语义（状态层，确定性）：队列满 → try_send 失败 →
/// 订阅者摘除；不消费者下线后，其余订阅者与 run 缓冲不受影响。
#[test]
fn slow_subscriber_overflow_is_dropped_and_run_buffer_is_intact() {
    let (storage_root, project_root, project) = setup("serve-overflow-unit");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let bootstrap = BootstrapApplication::open(project, storage_root.clone()).unwrap();
    let application = bootstrap
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let mut shared = ServeShared::new(Arc::new(Mutex::new(application)), "unit".into(), 0);
    shared.queue_frames = 2;
    let shared = Arc::new(shared);

    assert!(shared.try_claim_run("rpc-1", 0));
    let (slow_id, slow_rx, buffered_at) = shared.register_subscriber();
    assert_eq!(buffered_at, Some(vec![]), "run 已开跑，注册点在队首");
    let (_fast_id, fast_rx, _) = shared.register_subscriber();

    // 快订阅者逐帧排空、慢订阅者零排空：前两帧双方存活；第三帧慢
    // 订阅者队列（容量 2）满 → 摘除，快订阅者三帧全收；run 缓冲全记
    // （重发源不受消费者影响）。
    for (index, text) in ["one", "two", "three"].iter().enumerate() {
        shared.broadcast(super::state::SseFrame {
            event: "notice",
            data: format!("{{\"{text}\":true}}"),
        });
        assert_eq!(
            fast_rx
                .recv_timeout(Duration::from_millis(500))
                .expect("fast frame")
                .data,
            format!("{{\"{text}\":true}}"),
            "快订阅者第 {} 帧",
            index + 1
        );
    }
    assert_eq!(
        shared.subscriber_count(),
        1,
        "慢订阅者已被摘除，快订阅者存活"
    );
    drop(slow_rx);
    shared.remove_subscriber(slow_id);

    // run 缓冲经 fanout_run_event 记账（实时族才进缓冲）。
    shared.fanout_run_event(&crate::RunEvent::SteeringApplied {
        message: crate::message::MessageContent::text("steer"),
        client_message_id: None,
        request_digest: None,
        receipt: None,
    });
    assert_eq!(shared.register_subscriber().2.unwrap().len(), 1);
    shared.release_run_claim();

    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

// ---- web 资产 + PWA（验收⑤⑥⑦，PWA-4）----

#[test]
fn web_assets_are_public_but_contain_no_credentials() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-web-assets", TestBehavior::Success);

    // 应用资产：200 + content-type（验收⑥：编译期嵌入）。
    let (status, body) = get(handle.addr, "/", &[]);
    assert_eq!(status, 200, "{body:?}");
    assert!(get_response_content_type(handle.addr, "/").contains("text/html"));
    assert!(
        get_response_header(handle.addr, "/", "content-security-policy")
            .contains("default-src 'self'")
    );
    assert!(
        get_response_header(handle.addr, "/", "content-security-policy")
            .contains("connect-src 'self' https://pi.at.cn")
    );
    let csp = get_response_header(handle.addr, "/", "content-security-policy");
    let directives: std::collections::BTreeMap<_, _> = csp
        .split(';')
        .filter_map(|part| part.trim().split_once(' '))
        .collect();
    assert_eq!(
        directives.get("style-src"),
        Some(&"'self' 'unsafe-inline'"),
        "bundled terminal/editor renderers need generated style sheets"
    );
    assert_eq!(
        directives.get("script-src"),
        Some(&"'self'"),
        "allowing renderer styles must not admit inline scripts or eval"
    );
    assert_eq!(
        get_response_header(handle.addr, "/", "referrer-policy"),
        "no-referrer"
    );
    assert!(!body.contains(TEST_TOKEN));
    assert!(!body.contains("?t="));
    for (path, kind) in [
        ("/app.js", "application/javascript"),
        ("/project-workbench.js", "application/javascript"),
        ("/project-context.js", "application/javascript"),
        ("/project-host.js", "application/javascript"),
        ("/style.css", "text/css"),
        ("/select.css", "text/css"),
    ] {
        let content_type = get_response_content_type(handle.addr, path);
        assert_eq!(get(handle.addr, path, &[]).0, 200, "{path} must be served");
        assert!(content_type.contains(kind), "{path}: {content_type}");
    }

    // manifest 与图标 URL 全部干净；安装后的 start_url 跨重启稳定。
    let (status, body) = get(handle.addr, "/manifest.webmanifest", &[]);
    assert_eq!(status, 200, "{body:?}");
    let manifest: serde_json::Value = serde_json::from_str(&body).expect("manifest json");
    assert_eq!(manifest["display"], "standalone");
    assert_eq!(manifest["start_url"], "/");
    let icons = manifest["icons"].as_array().expect("icons");
    for icon in icons {
        let src = icon["src"].as_str().expect("src");
        assert!(
            !src.contains('?'),
            "icon URL must be credential-free: {src}"
        );
    }
    assert!(!body.contains(TEST_TOKEN));
    assert!(!body.contains("{TOKEN}"));

    // 图标属于公开 shell；API 仍在鉴权闸之后。
    for icon in ["/icons/icon-192.png", "/icons/icon-512.png"] {
        assert_eq!(get(handle.addr, icon, &[]).0, 200, "{icon}");
        assert!(get_response_content_type(handle.addr, icon).contains("image/png"));
    }
    assert_eq!(
        get(
            handle.addr,
            "/api/events",
            &[("Sec-Fetch-Site", "cross-site")]
        )
        .0,
        403
    );

    cleanup(handle, &storage_root, &project_root);
}

/// 图片下载有独立于连接总数的 slow-reader 预算：四条挂起传输不能让
/// 第五条继续占用文件句柄/连接 worker；permit Drop 后必须即时归还。
#[test]
fn attachment_download_permit_is_bounded_and_releases_on_drop() {
    let (storage_root, project_root, project) = setup("serve-attachment-download-permit");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let bootstrap = BootstrapApplication::open(project, storage_root.clone()).unwrap();
    let application = bootstrap
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));

    let mut permits = (0..super::state::MAX_CONCURRENT_ATTACHMENT_DOWNLOADS)
        .map(|_| {
            shared
                .try_attachment_download_permit()
                .expect("each budgeted download gets a permit")
        })
        .collect::<Vec<_>>();
    assert!(
        shared.try_attachment_download_permit().is_none(),
        "the slow-reader budget must reject one over capacity"
    );
    drop(permits.pop());
    assert!(
        shared.try_attachment_download_permit().is_some(),
        "closing one download must release exactly one slot"
    );
    drop(permits);
    drop(shared);
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

/// Raw ingress 与下载同样独立限流：慢上传不能无界占用 writer/connection；
/// permit drop 后下一条上传才能进入。这一层不读取 HTTP body，故能稳定
/// 钉住路由在读 body 前使用的同一个 permit 原语。
#[test]
fn raw_upload_permit_is_bounded_and_releases_on_drop() {
    let (storage_root, project_root, project) = setup("serve-raw-upload-permit");
    prepare_storage(&project, &storage_root, TestBehavior::Success);
    let bootstrap = BootstrapApplication::open(project, storage_root.clone()).unwrap();
    let application = bootstrap
        .into_trusted_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let shared = Arc::new(ServeShared::new(
        Arc::new(Mutex::new(application)),
        "unit".into(),
        0,
    ));

    let mut permits = (0..super::state::MAX_CONCURRENT_UPLOADS)
        .map(|_| {
            shared
                .try_upload_permit()
                .expect("each upload gets a permit")
        })
        .collect::<Vec<_>>();
    assert!(
        shared.try_upload_permit().is_none(),
        "the fifth concurrent raw upload must be rejected"
    );
    drop(permits.pop());
    assert!(
        shared.try_upload_permit().is_some(),
        "closing one raw upload must release exactly one slot"
    );
    drop(permits);
    drop(shared);
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

fn get_response_content_type(addr: SocketAddr, target: &str) -> String {
    get_response_header(addr, target, "content-type")
}

fn get_response_header(addr: SocketAddr, target: &str, wanted: &str) -> String {
    let mut stream = connect(addr);
    let request = format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).expect("write");
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).expect("read");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    text.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case(wanted)
                .then(|| value.trim().to_owned())
        })
        .unwrap_or_default()
}

/// Product assets reference explicit public destinations only. The release page
/// is a user-opened recovery link; local facts and writes remain Host-owned.
#[test]
fn web_assets_reference_only_explicit_public_destinations() {
    let web_root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("web");
    let mut seen = BTreeSet::new();
    let mut offenders = Vec::new();
    scan_web_for_urls(&web_root, &mut seen, &mut offenders);
    assert!(
        offenders.is_empty(),
        "web assets reference unexpected external destinations: {offenders:?}"
    );
}

const PUBLIC_WEB_DESTINATIONS: &[&str] = &[
    "https://pi.at.cn",
    "https://pi.at.cn/catalog.json",
    // ATLink 绑定的默认 Hub 与设备管理页回退（用户可见静态目的地；
    // 运行时实际请求由用户配置的 Hub 地址，这些字面量仅作默认值/展示）。
    "https://link.at.cn",
    "https://my.at.cn/device",
    "https://github.com/artec/clat/releases",
    // vendor README 的文档引证（canvas 字体查证的 WebKit 缺陷说明），
    // 非运行时目的地；离线 bundle 不发任何网络请求。
    "https://bugs.webkit.org/show_bug.cgi?id=316777",
    // marked bundle 的报错模板文案（"Please report this to …."），错误
    // 消息字符串，非运行时目的地；句号属于模板文案的一部分。
    "https://github.com/markedjs/marked.",
    // web/tests 夹具里"远程 URL 必须被拒"的反例；RFC 2606 保留域
    // 永不解析，仅存在于测试源码，非运行时目的地。
    "https://example.com",
    // ACP 面向用户的运行时安装指引（External Agents 设置页"去哪装
    // node/python/bun/deno/WSL"），官方厂商文档页，静态展示不发请求。
    "https://nodejs.org/en/download",
    "https://www.python.org/downloads/",
    "https://bun.sh/docs/installation",
    "https://docs.deno.com/runtime/getting_started/installation/",
    "https://learn.microsoft.com/windows/wsl/install",
    // web/tests markdown 自动链接夹具；loopback 字面量仅存在于测试
    // 源码（含"带凭据形态必须被脱敏"的反例），非运行时目的地。
    "http://[::1]:3000/a_b_c",
    "http://localhost:3000/a_b_c。",
    "https://someone@localhost:3000",
    "http://localhost:3000?mode=clean",
    "http://localhost:3000/view_",
    "http://localhost:3000/",
    // 开源声明（open-source-notices.js）的厂商主页归属引用；静态
    // 许可证文本，非运行时目的地。
    "https://www.rust-lang.org/",
    "https://www.typescriptlang.org/",
    "https://github.com/WhiteBr1ck/agy-powertools",
    "https://github.com/xai-org/grok-build",
    "https://github.com/lobehub/lobe-icons",
];

#[test]
fn web_asset_url_guard_rejects_unknown_and_credential_bearing_destinations() {
    let (root, _) = roots("web-destinations");
    std::fs::create_dir_all(&root).unwrap();
    let unknown = "https://example.invalid/collect";
    let leaking = "https://github.com/artec/clat/releases?token=private";
    let public = "https://github.com/artec/clat/releases";
    std::fs::write(
        root.join("fixture.js"),
        format!("const links = ['{unknown}', '{leaking}', '{public}'];"),
    )
    .unwrap();
    for path in [
        "vendor/licenses/dependency-LICENSE",
        "vendor/THIRD-PARTY-NOTICES.txt",
        "vendor/node_modules/dependency/index.js",
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "https://dependency.invalid/license").unwrap();
    }
    std::fs::write(
        root.join("vendor/runtime.js"),
        format!("fetch('{unknown}');"),
    )
    .unwrap();
    let mut seen = BTreeSet::new();
    let mut offenders = Vec::new();
    scan_web_for_urls(&root, &mut seen, &mut offenders);
    assert!(seen.contains(public));
    assert_eq!(offenders.len(), 3);
    assert!(offenders.iter().any(|entry| entry.ends_with(unknown)));
    assert!(offenders.iter().any(|entry| entry.ends_with(leaking)));
    crate::test_support::cleanup_tree(&root);
}

fn scan_web_for_urls(dir: &Path, seen: &mut BTreeSet<String>, offenders: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // e2e 工具链整体不是产品资产——INV-W2 扫的是会被
            // include_bytes! 编进二进制的东西。
            if path
                .file_name()
                .is_some_and(|name| name == "e2e" || name == "node_modules")
                || path.ends_with("vendor/licenses")
            {
                continue;
            }
            scan_web_for_urls(&path, seen, offenders);
        } else if path.ends_with("vendor/THIRD-PARTY-NOTICES.txt") {
            // Legal attribution is displayed as text, never used as a network
            // destination. Keep scanning the bundled vendor runtime itself.
            continue;
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                for url in urls_in_line(line) {
                    // W3C 命名空间标识符不是网络目的地（xhtml 用于
                    // markdown 预览的 DOMParser 元素校验比较）。
                    if url == "http://www.w3.org/2000/svg" || url == "http://www.w3.org/1999/xhtml"
                    {
                        continue;
                    }
                    seen.insert(url.clone());
                    if !PUBLIC_WEB_DESTINATIONS.contains(&url.as_str()) {
                        offenders.push(format!("{}: {url}", path.display()));
                    }
                }
            }
        }
    }
}

fn urls_in_line(line: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for scheme in ["https://", "http://"] {
        let mut rest = line;
        while let Some(start) = rest.find(scheme) {
            let candidate = &rest[start..];
            let end = candidate
                .find(|character: char| {
                    character.is_ascii_whitespace()
                        || matches!(character, '"' | '\'' | '`' | '<' | '>' | '(' | ')')
                })
                .unwrap_or(candidate.len());
            // 裸 scheme 字面量（`'http://' + host` 拼接、`.startsWith('https://')`
            // 校验）不带主机，不是目的地——只跳过这两种，空主机之外的照收。
            if end > scheme.len() {
                urls.push(candidate[..end].to_owned());
            }
            rest = &candidate[end..];
        }
    }
    urls
}

// ---- Playwright e2e 宿主（验收⑧基建；门控腿）--------------------
//
// 由 web/e2e/global-setup.js 以
// `cargo test --lib -- --ignored serve_e2e_host --nocapture` 拉起：
// 进程内 serve_with + TestProvider（真协议、真 socket、脚本模型——
// 二进制零测试钩子），写 Playwright 为本次运行专设的临时
// `.serve-<key>.json` 握手文件后驻留，直到 teardown 写 `.stop-<key>`
// 或 10 分钟超时。

const E2E_HOST_TIMEOUT: Duration = Duration::from_secs(600);

fn plugin_market_for_playwright() -> Option<crate::plugin::Market> {
    let base = std::env::var("CLAT_PLG2_MARKET_URL").ok()?;
    let key_path = std::env::var("CLAT_PLG2_MARKET_PUBLIC_KEY").expect("test market public key");
    let text = std::fs::read_to_string(key_path).unwrap();
    let encoded = text
        .lines()
        .find(|line| !line.starts_with("untrusted comment:") && !line.trim().is_empty())
        .unwrap();
    let key = minisign_verify::PublicKey::from_base64(encoded).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    Some(crate::plugin::Market::load_with_key(&base, &key, now).expect("signed staging index"))
}

fn mount_playwright_application(
    bootstrap: BootstrapApplication,
    key: &str,
    behavior: TestBehavior,
    permission_modes: bool,
) -> Result<crate::TrustedProjectApplication, crate::ApplicationError> {
    // permission_modes：接线会话权限档（新会话默认 Project Write）；
    // 不接线保持 classic 逐次 Ask 面（既有审批类 spec 依赖）。
    let bootstrap = if permission_modes {
        bootstrap.with_permission_modes()
    } else {
        bootstrap
    };
    let app =
        bootstrap.authorize_and_mount_with_provider(Arc::new(TestProviderPlugin { behavior }))?;
    if key == "plugin-market" {
        app.set_plugin_market_fixture(
            plugin_market_for_playwright().expect("configure PLG-2 staging market"),
        );
    }
    Ok(app)
}

fn host_serve_for_playwright(key: &str, behavior: TestBehavior, seed_turns: usize) {
    host_serve_modes_for_playwright(key, behavior, seed_turns, false)
}

fn seed_playwright_messages(
    project: &Project,
    storage: &Path,
    behavior: TestBehavior,
    messages: impl Iterator<Item = String>,
    separate: bool,
) -> Vec<String> {
    fn allow_seed(
        _: crate::PermissionRequest,
        _: &crate::model::CancelToken,
    ) -> crate::PermissionDecision {
        crate::PermissionDecision::Allow
    }
    let bootstrap = BootstrapApplication::open(project.clone(), storage.to_path_buf()).unwrap();
    let mut application = bootstrap
        .with_permission_modes()
        .into_trusted_with_provider(Arc::new(TestProviderPlugin { behavior }))
        .unwrap();
    let mut sessions = Vec::new();
    for message in messages {
        if separate {
            application.new_session().unwrap();
        }
        let (completion, result) = std::sync::mpsc::channel();
        let handle = application
            .start_run(crate::ApplicationRunRequest {
                message: crate::message::PendingMessage::text(message.clone()),
                approver: Arc::new(allow_seed),
                asker: None,
                events: Box::new(crate::test_support::SharedEvents(Arc::new(Mutex::new(
                    Vec::new(),
                )))),
                completion,
            })
            .unwrap();
        handle.join().unwrap();
        result.recv_timeout(WAIT).unwrap().unwrap();
        if separate {
            application.rename_session(&message).unwrap();
        }
        sessions.push(application.current_session_id().unwrap().to_string());
    }
    application.close().unwrap();
    sessions
}

#[test]
#[ignore = "Playwright project tree fixture; needs CLAT_E2E_HOST=1"]
fn serve_e2e_host_project_tree() {
    if std::env::var("CLAT_E2E_HOST").ok().as_deref() != Some("1") {
        return;
    }
    let (storage, root, project) = setup("serve-e2e-project-tree");
    prepare_storage(&project, &storage, TestBehavior::Success);
    seed_playwright_messages(
        &project,
        &storage,
        TestBehavior::Success,
        [
            "内置搜索配置问题",
            "梳理当前项目架构",
            "审阅本轮工作区改动",
            "改进文件引用流程",
            "重新组织项目与会话",
            "界面重设计验收",
        ]
        .into_iter()
        .map(str::to_owned),
        true,
    );
    let secondary = root.parent().unwrap().join("ECAR");
    std::fs::create_dir_all(&secondary).unwrap();
    let secondary = std::fs::canonicalize(secondary).unwrap();
    let second_project = Project::new(&secondary);
    prepare_storage(&second_project, &storage, TestBehavior::Success);
    let sessions = seed_playwright_messages(
        &second_project,
        &storage,
        TestBehavior::Success,
        ["首页新闻聚合", "车型资料更新", "检查图片资源"]
            .into_iter()
            .map(str::to_owned),
        true,
    );
    let token = format!("e2e-tree-{}", uuid::Uuid::new_v4().simple());
    let handle = crate::serve::serve_with_with_queue(
        project,
        Some(storage.clone()),
        ServeArgs {
            trust: false,
            port: 0,
            token: Some(token.clone()),
            rotate_token: false,
            no_open: true,
            im: None,
        },
        |bootstrap| {
            mount_playwright_application(bootstrap, "project-tree", TestBehavior::Success, true)
        },
        Arc::new(AtomicBool::new(false)),
        super::state::SUBSCRIBER_QUEUE_FRAMES,
    )
    .unwrap();
    wait_for_playwright(
        handle,
        &storage,
        &root,
        "project-tree",
        token,
        serde_json::json!({"secondaryProject":{"root":secondary,"sessions":sessions}}),
    );
    let _ = std::fs::remove_dir_all(secondary);
}

/// AG-DOGFOOD-5：带会话权限档的宿主装配（ag5-joint 用 Project Write 默认，
/// 与生产 TUI/serve 日常档一致；写效果免逐次审批，permission_checked
/// 通知仍可见）。
fn host_serve_modes_for_playwright(
    key: &str,
    behavior: TestBehavior,
    seed_turns: usize,
    permission_modes: bool,
) {
    // 武装开关：仅当 Playwright（web/e2e/global-setup.js）以
    // CLAT_E2E_HOST=1 拉起时才起服驻留——CI 的 `-- --ignored` 门控面
    // 不带此变量，本测试瞬过不驻留（否则 CI 会在此挂 10 分钟）。
    if std::env::var("CLAT_E2E_HOST").ok().as_deref() != Some("1") {
        eprintln!("serve_e2e_host[{key}]: not armed (set CLAT_E2E_HOST=1 via web/e2e)");
        return;
    }
    let (storage_root, project_root, project) = setup(&format!("serve-e2e-{key}"));
    prepare_storage(&project, &storage_root, behavior.clone());
    if seed_turns > 0 {
        seed_playwright_messages(
            &project,
            &storage_root,
            behavior.clone(),
            (0..seed_turns).map(|turn| format!("history question {turn:02}")),
            false,
        );
    }
    let token = format!("e2e-{key}-{}", uuid::Uuid::new_v4().simple());
    let handle = crate::serve::serve_with_with_queue(
        project,
        Some(storage_root.clone()),
        ServeArgs {
            trust: false,
            port: 0,
            token: Some(token.clone()),
            rotate_token: false,
            no_open: true,
            im: None,
        },
        |bootstrap| mount_playwright_application(bootstrap, key, behavior, permission_modes),
        Arc::new(AtomicBool::new(false)),
        super::state::SUBSCRIBER_QUEUE_FRAMES,
    )
    .expect("serve_with");

    wait_for_playwright(
        handle,
        &storage_root,
        &project_root,
        key,
        token,
        serde_json::json!({}),
    );
}

fn wait_for_playwright(
    handle: ServeHandle,
    storage_root: &Path,
    project_root: &Path,
    key: &str,
    token: String,
    extra: serde_json::Value,
) {
    // The Playwright setup mints a private per-invocation handshake directory.
    // Falling back preserves the explicit manual-host workflow, while the
    // normal path prevents concurrent test invocations from deleting each
    // other's live host metadata.
    let e2e_dir = std::env::var_os("CLAT_E2E_RUN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("web/e2e")
        });
    std::fs::create_dir_all(&e2e_dir).expect("create e2e handshake directory");
    let info_path = e2e_dir.join(format!(".serve-{key}.json"));
    let stop_path = e2e_dir.join(format!(".stop-{key}"));
    let mut info = serde_json::json!({"origin":format!("http://{}",handle.addr),"token":token,"pid":std::process::id()});
    info.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    std::fs::write(&info_path, info.to_string()).expect("write e2e info");

    let deadline = Instant::now() + E2E_HOST_TIMEOUT;
    while !stop_path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_file(&stop_path);
    cleanup(handle, storage_root, project_root);
    let _ = std::fs::remove_file(&info_path);
}

fn host_live_glm_for_playwright() {
    if std::env::var("CLAT_E2E_HOST").ok().as_deref() != Some("1")
        || std::env::var("CLAT_LIVE_GLM_E2E").ok().as_deref() != Some("1")
    {
        eprintln!("serve_e2e_host[live-glm]: not armed");
        return;
    }
    assert!(
        std::env::var_os("CLAT_GLM_CODING_PLAN_KEY").is_some(),
        "CLAT_GLM_CODING_PLAN_KEY must be set explicitly"
    );
    let (storage_root, project_root, project) = setup("serve-e2e-live-glm");
    let config = crate::model::ModelConfig {
        preset: Some("glm-5.3-flash".into()),
        overrides: crate::model::ModelOverrides {
            output_limit: crate::Override::Set(4_096),
            ..crate::model::ModelOverrides::default()
        },
        overrides_version: Some(1),
        ..crate::model::ModelConfig::default()
    };
    let bootstrap = BootstrapApplication::open(project.clone(), storage_root.clone()).unwrap();
    let application = bootstrap
        .authorize_and_mount_with_provider(Arc::new(LiveGlmProviderPlugin))
        .unwrap();
    application
        .save_model_state(
            &config,
            &crate::model::ProviderCredentials::for_protocol(config.protocol),
        )
        .unwrap();
    application.close().unwrap();

    let token = format!("e2e-live-glm-{}", uuid::Uuid::new_v4().simple());
    let handle = crate::serve::serve_with_with_queue(
        project,
        Some(storage_root.clone()),
        ServeArgs {
            trust: false,
            port: 0,
            token: Some(token.clone()),
            rotate_token: false,
            no_open: true,
            im: None,
        },
        |bootstrap| {
            bootstrap
                .with_permission_modes()
                .authorize_and_mount_with_provider(Arc::new(LiveGlmProviderPlugin))
        },
        Arc::new(AtomicBool::new(false)),
        super::state::SUBSCRIBER_QUEUE_FRAMES,
    )
    .expect("serve_with live GLM");
    let e2e_dir = std::env::var_os("CLAT_E2E_RUN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("web/e2e")
        });
    std::fs::create_dir_all(&e2e_dir).expect("create live e2e handshake directory");
    let info_path = e2e_dir.join(".serve-live-glm.json");
    let stop_path = e2e_dir.join(".stop-live-glm");
    std::fs::write(
        &info_path,
        serde_json::json!({
            "origin": format!("http://{}", handle.addr),
            "token": token,
            "pid": std::process::id(),
        })
        .to_string(),
    )
    .expect("write live e2e info");

    let deadline = Instant::now() + E2E_HOST_TIMEOUT;
    while !stop_path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_file(&stop_path);
    cleanup(handle, &storage_root, &project_root);
    let _ = std::fs::remove_file(&info_path);
}

#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_run_command() {
    host_serve_for_playwright("run-command", TestBehavior::RunCommand, 0);
}

#[test]
#[ignore = "Playwright queue e2e host; needs CLAT_E2E_HOST=1"]
fn serve_e2e_host_queue_command() {
    host_serve_for_playwright("queue-command", TestBehavior::RunCommandPerTurn, 0);
}

/// AG-DOGFOOD-5 / J1：ORDER-1 + CONT-1 浏览器联合宿主。同一 Session 的
/// 多步任务（todo 登记、两个产物、延迟结果、可控制失败、带未尽工作的
/// Completed）与用户明确续办（仅剩余动作）。见
/// web/e2e/tests/ag5-order-cont.spec.js 与 src/test_support.rs 的
/// Ag5JointScript。
#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_ag5_joint() {
    host_serve_modes_for_playwright(
        "ag5-joint",
        TestBehavior::Scripted(Arc::new(crate::test_support::Ag5JointScript::new())),
        0,
        true,
    );
}

/// AG-DOGFOOD-8 / ORDER-LIVE-1 宿主：正文→工具→无正文中间步→工具→终文
/// 案的因果链（Ag8OrderLiveScript），供 web/e2e/tests/ag8-orderlive.spec.js
/// 在真实 Run/工具/持久化路径上钉 live DOM 顺序与冷刷新回放等价。
#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_ag8_orderlive() {
    host_serve_modes_for_playwright(
        "ag8-orderlive",
        TestBehavior::Scripted(Arc::new(crate::test_support::Ag8OrderLiveScript::new())),
        0,
        true,
    );
}

/// AG-DOGFOOD-8 / HIST-PWA-1 宿主：普通快回对话，供
/// web/e2e/tests/ag8-hist-pwa.spec.js 验证 composer ↑/↓ 从同一 Session
/// transcript 提交历史召回（与 TUI recent_inputs 同源）。
#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_ag8_hist() {
    host_serve_for_playwright("ag8-hist", TestBehavior::Success, 0);
}

// ---- AG-DOGFOOD-8 / J1+J2：双端共用的提交历史线契约 --------------------
//
// 已提交输入的唯一权威是 journal（transcript 投影）。TUI 与 PWA 的提交都
// 终结于同一 prompt.send/command.run 面，召回都从 workbench.info 的
// session.recent_inputs 读取——本组在真实 serve 宿主上钉住这条共享契约：
// 顺序（旧→新）、有界、slash 命令缺席、会话隔离。

fn ag8_wait_idle(handle: &ServeHandle) {
    let deadline = Instant::now() + WAIT;
    // 既有独立隐患（不在本轮三项范围内）：活跃 Run 追加 journal 的窗口内，
    // workbench.info 的 usage 追平（catch_up_replay）可能瞬时报
    // “session log changed while streaming”，下一次刷新即成功。此处容忍
    // 瞬时错误（与 PWA 的 console.warn 容忍一致），连续失败才罢休。
    let mut consecutive_failures = 0;
    loop {
        let (status, raw) = post_rpc_json(handle.addr, TEST_TOKEN, "workbench.info", "{}");
        assert_eq!(status, 200, "workbench.info status: {raw}");
        if !raw["ok"].as_bool().unwrap_or(false) {
            consecutive_failures += 1;
            assert!(
                consecutive_failures < 40,
                "workbench.info keeps failing: {raw}"
            );
            std::thread::sleep(Duration::from_millis(50));
            assert!(Instant::now() < deadline, "host run never settled");
            continue;
        }
        consecutive_failures = 0;
        let info = &raw["value"];
        if info.get("active_run").is_none_or(|run| run.is_null()) {
            return;
        }
        assert!(Instant::now() < deadline, "host run never settled");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn ag8_recent_inputs_wire_reflects_journal_and_is_session_scoped() {
    let (handle, storage_root, project_root) =
        spawn_serve("ag8-recent-inputs", TestBehavior::Success);

    // 双端提交（TUI/PWA 同一 RPC 面）依次入账，顺序旧→新。
    for turn in ["alpha from tui", "beta from pwa"] {
        let (status, result) = post(
            handle.addr,
            TEST_TOKEN,
            "prompt.send",
            &serde_json::json!({ "text": turn }).to_string(),
        );
        assert_eq!(status, 200);
        result.expect("prompt.send admitted");
        ag8_wait_idle(&handle);
    }
    let (status, result) = post(handle.addr, TEST_TOKEN, "workbench.info", "{}");
    assert_eq!(status, 200);
    let info = result.expect("workbench.info");
    assert_eq!(
        info["session"]["recent_inputs"],
        serde_json::json!(["alpha from tui", "beta from pwa"]),
        "recent_inputs must mirror the journal transcript order (oldest -> newest)"
    );

    // J2 会话隔离：新会话的快照不得携带前任会话文本。
    let (status, result) = post(handle.addr, TEST_TOKEN, "session.new", "{}");
    assert_eq!(status, 200);
    result.expect("session.new");
    let (status, result) = post(handle.addr, TEST_TOKEN, "workbench.info", "{}");
    assert_eq!(status, 200);
    let fresh = result.expect("workbench.info");
    assert_eq!(
        fresh["session"]["recent_inputs"],
        serde_json::json!([]),
        "a fresh session must not expose another session's inputs"
    );

    cleanup(handle, &storage_root, &project_root);
}

/// AG-DOGFOOD-8 / J1（B 审返工）：同一真实 serve 宿主、同一 Session 的双
/// 客户端联合。客户端 T（TUI 的 wire 面：/api/events SSE 订阅 +
/// prompt.send + workbench.info）与客户端 P（PWA 的 wire 面：prompt.send +
/// workbench.info）在同一活跃会话上交替提交，双向都经 journal 权威
///（session.recent_inputs + SSE user 帧）可见，且会话隔离对两端同时成立。
/// TUI App 结构与真 serve 同进程受 crate 物理边界限制（client_ports 是唯一
/// 面），该层由 src/tui/paste_settled_tests.rs 的协议 fixture 覆盖。
#[test]
fn ag8_joint_two_clients_one_host_one_session() {
    let (handle, storage_root, project_root) =
        spawn_serve("ag8-joint-two-clients", TestBehavior::Success);

    // 客户端 T 附着（TUI 的第一步：SSE 订阅到 subscribed）。
    let mut client_t = SseClient::connect(handle.addr);

    // T 提交 alpha（TUI wire 面）；T 自己的 run 在其事件流上可见。
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "prompt.send",
        &serde_json::json!({ "text": "joint alpha from tui" }).to_string(),
    );
    assert_eq!(status, 200);
    result.expect("client T prompt.send admitted");
    client_t.wait_for_run_event("run_started", WAIT);
    client_t.wait_settled();
    ag8_wait_idle(&handle);

    // 客户端 P（PWA wire 面）同一会话提交 beta。
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "prompt.send",
        &serde_json::json!({ "text": "joint beta from pwa" }).to_string(),
    );
    assert_eq!(status, 200);
    result.expect("client P prompt.send admitted");
    ag8_wait_idle(&handle);

    // 跨客户端转录可见性：T 的事件流必须看到 P 的 beta 用户消息
    //（TUI 转录/how the other end's commit becomes visible）。
    let deadline = Instant::now() + WAIT;
    loop {
        client_t.consume_available();
        let seen = client_t.frames.iter().any(|frame| {
            frame.event.as_deref() == Some("event") && frame.data.contains("joint beta from pwa")
        });
        if seen {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "client T never saw client P's committed message"
        );
        if !client_t.pump_once() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    // 双向召回权威：两端的读面（同一 RPC）都是 [alpha, beta]（旧→新）。
    for reader in ["client T", "client P"] {
        let (status, result) = post(handle.addr, TEST_TOKEN, "workbench.info", "{}");
        assert_eq!(status, 200, "{reader} workbench.info");
        let info = result.expect("workbench.info");
        assert_eq!(
            info["session"]["recent_inputs"],
            serde_json::json!(["joint alpha from tui", "joint beta from pwa"]),
            "{reader} must see the same journal order"
        );
    }

    // J2 隔离（双端同源）：P 切新会话后，两端读面立即不再暴露旧会话文本。
    let (status, result) = post(handle.addr, TEST_TOKEN, "session.new", "{}");
    assert_eq!(status, 200);
    result.expect("session.new");
    let (status, result) = post(handle.addr, TEST_TOKEN, "workbench.info", "{}");
    assert_eq!(status, 200);
    let fresh = result.expect("workbench.info");
    assert_eq!(
        fresh["session"]["recent_inputs"],
        serde_json::json!([]),
        "both clients' recall authority must reset with the session"
    );

    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn ag8_recent_inputs_wire_excludes_commands_and_is_bounded() {
    let _heavy = crate::test_support::heavy();
    let (handle, storage_root, project_root) =
        spawn_serve("ag8-recent-inputs-bounded", TestBehavior::Success);

    // slash 命令（command.run）不是 user journal 事件，不入 recent_inputs。
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        &serde_json::json!({ "command": "/help" }).to_string(),
    );
    assert_eq!(status, 200);
    result.expect("command.run");
    let (status, result) = post(handle.addr, TEST_TOKEN, "workbench.info", "{}");
    assert_eq!(status, 200);
    let info = result.expect("workbench.info");
    assert_eq!(
        info["session"]["recent_inputs"],
        serde_json::json!([]),
        "slash commands must never join committed input history"
    );

    // 有界：超过 WORKBENCH_RECENT_INPUTS_LIMIT 的长会话只暴露最近 N 条
    //（旧→新保留尾部）。TestBehavior::Success 每 run ~100ms，53 轮可控。
    let limit = crate::application::WORKBENCH_RECENT_INPUTS_LIMIT;
    for turn in 0..(limit + 3) {
        let text = format!("bound probe {turn:03}");
        let (status, result) = post(
            handle.addr,
            TEST_TOKEN,
            "prompt.send",
            &serde_json::json!({ "text": text }).to_string(),
        );
        assert_eq!(status, 200);
        result.expect("prompt.send admitted");
        ag8_wait_idle(&handle);
    }
    let (status, result) = post(handle.addr, TEST_TOKEN, "workbench.info", "{}");
    assert_eq!(status, 200);
    let info = result.expect("workbench.info");
    let inputs = info["session"]["recent_inputs"]
        .as_array()
        .expect("recent_inputs array");
    assert_eq!(inputs.len(), limit, "the wire list must be bounded");
    assert_eq!(
        inputs.last(),
        Some(&serde_json::json!(format!("bound probe {:03}", limit + 2))),
        "the newest committed input must be the last entry"
    );

    cleanup(handle, &storage_root, &project_root);
}

#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_long_stream() {
    host_serve_for_playwright(
        "long-stream",
        TestBehavior::TimedDeltas {
            count: 160,
            interval_ms: 50,
        },
        0,
    );
}

struct RewindScript;

impl crate::test_support::TestModelScript for RewindScript {
    fn stream(
        &self,
        request: crate::model::ModelRequest<'_>,
        events: &mut dyn crate::model::ModelEventSink,
    ) -> Result<crate::model::ModelResponse, crate::model::ModelError> {
        use crate::model::{ContentPart, FinishReason, ModelEvent, ModelItem};
        let last_user = request.items.iter().rev().find_map(|item| match item {
            ModelItem::User { content } => Some(content),
            _ => None,
        });
        let waits_for_stop = last_user.is_some_and(|content| {
            content.iter().any(|part| {
                matches!(part, ContentPart::Text(text) if text.ends_with("stopped question"))
            })
        });
        let silent_until_stop = last_user.is_some_and(|content| {
            content.iter().any(|part| {
                matches!(part, ContentPart::Text(text) if text == "A silent stopped question")
            })
        });
        let text = if silent_until_stop {
            ""
        } else if waits_for_stop {
            "An unfinished answer"
        } else {
            "A completed answer"
        };
        if !text.is_empty() {
            events.emit(ModelEvent::TextDelta { delta: text.into() });
        }
        if waits_for_stop {
            let deadline = Instant::now() + WAIT;
            while !request.cancel.is_cancelled() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let reason = if request.cancel.is_cancelled() {
            FinishReason::Cancelled
        } else {
            FinishReason::Completed
        };
        Ok(crate::test_support::response(text, reason))
    }
}

#[test]
#[ignore = "Playwright rewind host; needs CLAT_E2E_HOST=1"]
fn serve_e2e_host_rewind() {
    host_serve_for_playwright("rewind", TestBehavior::Scripted(Arc::new(RewindScript)), 0);
}

#[test]
#[ignore = "PLG-2 signed staging Playwright host, armed by explicit test environment"]
fn serve_e2e_host_plugin_market() {
    if std::env::var_os("CLAT_PLG2_MARKET_URL").is_none() {
        return;
    }
    host_serve_for_playwright(
        "plugin-market",
        TestBehavior::Scripted(Arc::new(super::plugins::e2e::PluginSearchScript)),
        0,
    );
}

#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_success() {
    host_serve_for_playwright("success", TestBehavior::Success, 0);
}

#[test]
#[ignore = "Playwright workbench host with production interactive policy"]
fn serve_e2e_host_workbench() {
    host_serve_modes_for_playwright("workbench", TestBehavior::Success, 0, true);
}

#[test]
#[ignore = "Playwright session summary host with deterministic utility output"]
fn serve_e2e_host_session_summary() {
    host_serve_modes_for_playwright("session-summary", TestBehavior::SessionSummary, 0, true);
}

#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_native_write() {
    host_serve_for_playwright("native-write", TestBehavior::WriteFile, 0);
}

#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_question() {
    host_serve_for_playwright(
        "question",
        TestBehavior::AskUser(Arc::new(crate::test_support::ScriptedAsker {
            selected: "not-used".into(),
            asked: Mutex::new(vec![]),
        })),
        0,
    );
}

#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_reasoning() {
    host_serve_for_playwright("reasoning", TestBehavior::ReasoningDeltas, 0);
}

#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_history() {
    host_serve_for_playwright("history", TestBehavior::Success, 28);
}

#[test]
#[ignore = "Playwright e2e host (needs CLAT_E2E_HOST=1, set by web/e2e/global-setup.js)"]
fn serve_e2e_host_compact_slow() {
    host_serve_for_playwright("compact-slow", TestBehavior::SlowCompaction, 0);
}

#[test]
#[ignore = "paid live GLM Playwright host (needs explicit env arm and process-local key)"]
fn serve_e2e_host_live_glm() {
    host_live_glm_for_playwright();
}

// ---- 依赖零新增（验收 14，INV-S8）----

#[test]
fn cargo_dependencies_stay_minimal() {
    let manifest =
        std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join("Cargo.toml");
    let contents = std::fs::read_to_string(manifest).expect("Cargo.toml");
    let dependencies = contents
        .split("[dependencies]")
        .nth(1)
        .and_then(|section| section.split('[').next())
        .unwrap_or_default();
    for forbidden in [
        "tokio",
        "async-std",
        "axum",
        "actix",
        "tiny_http",
        "hyper",
        "warp",
        "tungstenite",
        "websocket",
        "rust-embed",
    ] {
        assert!(
            !dependencies.contains(forbidden),
            "INV-S8 违例：[dependencies] 出现了 {forbidden}"
        );
    }
}

/// 2026-08-23 关停修复判别：显式 close 路径必须真正执行——此前
/// accept 线程在自身仍持有 `ServeShared`（内嵌 app 克隆）、notice
/// 转发 worker 未 join 时就 `Arc::try_unwrap`，归一结构性必败，
/// close 只能靠 Drop 兜底（错误被吞 + 每次关停误报 "could not
/// close application cleanly"）。修复后 join 完成 = 显式 close 已
/// 执行（判别：撤掉 drain_workers 提前 / drop(shared) 任一环即红
/// ——outcome 停在 None）。
#[test]
fn shutdown_runs_the_explicit_application_close() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-close-explicit", TestBehavior::Success);
    handle.shutdown();
    let exit = handle.join();
    assert!(
        exit.accept.is_ok(),
        "accept ended cleanly: {:?}",
        exit.accept
    );
    let outcome = exit
        .close
        .expect("the explicit close path must run (the app Arc reaches one)");
    assert!(outcome.is_ok(), "close failed: {outcome:?}");
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

/// FIX-3/CA-05（2026-08-24 审计）：退出码语义——「显式 shutdown +
/// accept 正常 + close 成功」三者同时成立才 0。R3-3 纯映射逐腿：
/// accept Err / accept panic 形 / close Err / close None 任一 → 非零。
/// pre-fix：生产入口 `handle.join(); 0` 恒 0（映射函数不存在）。
#[test]
fn serve_exit_code_is_zero_only_when_fully_clean() {
    use super::{ServeExit, serve_exit_code};

    let clean = ServeExit {
        accept: Ok(()),
        close: Some(Ok(())),
    };
    assert_eq!(serve_exit_code(&clean), 0, "fully clean exit is 0");

    let accept_fatal = ServeExit {
        accept: Err("accept failed: too many open files".into()),
        close: Some(Ok(())),
    };
    assert_ne!(
        serve_exit_code(&accept_fatal),
        0,
        "fatal accept is non-zero"
    );

    let accept_panic = ServeExit {
        accept: Err("accept thread panicked: boom".into()),
        close: Some(Ok(())),
    };
    assert_ne!(
        serve_exit_code(&accept_panic),
        0,
        "accept panic is non-zero"
    );

    let close_failed = ServeExit {
        accept: Ok(()),
        close: Some(Err("flush failed".into())),
    };
    assert_ne!(
        serve_exit_code(&close_failed),
        0,
        "close failure is non-zero"
    );

    let close_degraded = ServeExit {
        accept: Ok(()),
        close: None,
    };
    assert_ne!(
        serve_exit_code(&close_degraded),
        0,
        "degraded close (Arc never unified) is non-zero"
    );
}

/// R3-3 真接线腿：生产与测试共用的 `serve_join_exit` 在正常关停下
/// 返回 0——映射不在生产入口被旁路。判别（删修复即红）：把
/// `serve_exit_code` 体临时还原为恒 0 → 上一测试红。
#[test]
fn serve_join_exit_reports_zero_on_a_clean_shutdown() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-exit-zero", TestBehavior::Success);
    handle.shutdown();
    let code = super::serve_join_exit(handle);
    assert_eq!(code, 0, "explicit shutdown + clean close must exit 0");
    std::fs::remove_dir_all(storage_root).ok();
    std::fs::remove_dir_all(project_root).ok();
}

/// RA-06 生产失败 seam：构造真实 `ServeHandle` 的异常 join 结果，穿过
/// 与生产入口相同的 `serve_join_exit`，必须得到非零；这不是只测纯映射。
#[test]
fn serve_join_exit_reports_nonzero_for_synthetic_production_failures() {
    fn synthetic_handle(
        accept: Result<(), String>,
        close: Option<Result<(), String>>,
    ) -> ServeHandle {
        let shutdown = Arc::new(AtomicBool::new(false));
        let close_outcome = Arc::new(Mutex::new(close));
        ServeHandle {
            addr: "127.0.0.1:0".parse().unwrap(),
            token: "synthetic".into(),
            token_path: None,
            shutdown,
            close_outcome,
            join: std::thread::spawn(move || accept),
        }
    }

    assert_ne!(
        super::serve_join_exit(synthetic_handle(
            Err("accept failed: injected".into()),
            Some(Ok(())),
        )),
        0,
        "fatal accept result must reach the process exit mapping"
    );
    assert_ne!(
        super::serve_join_exit(synthetic_handle(
            Ok(()),
            Some(Err("close failed: injected".into())),
        )),
        0,
        "close failure must reach the process exit mapping"
    );
}

/// RA-06 接线守卫：异常句柄测试只有在生产入口确实调用同一 seam 时才
/// 有意义。若入口退回 `handle.join(); 0`，本腿直接红。
#[test]
fn production_serve_entry_uses_the_checked_join_exit_seam() {
    // include_str! 按磁盘字节嵌入：Windows 的 CRLF 检出会让含 `\n` 的
    // 查找串失配——先归一化行尾再扫描源码。
    let source = include_str!("../serve.rs").replace("\r\n", "\n");
    let start = source
        .find("pub fn run_serve_with_shutdown")
        .expect("production entry exists");
    let tail = &source[start..];
    let end = tail
        .find("\n}\n\n/// FIX-3/CA-05")
        .expect("production entry boundary");
    let body = &tail[..end];
    assert!(
        body.contains("serve_join_exit_with_locale(handle, locale)"),
        "production entry must route the real handle through the checked exit seam"
    );
    assert!(
        !body.contains("handle.join();"),
        "production entry must not discard the join outcome"
    );
}

#[test]
fn serve_argument_errors_keep_three_language_recovery_and_token_privacy() {
    for (args, key) in [
        (vec!["--port"], "serve.port_required"),
        (vec!["--port", "bad-port"], "serve.invalid_port"),
        (vec!["--token", ""], "serve.token_empty"),
        (vec!["--token", "secret token value"], "serve.token_ascii"),
        (vec!["--im", "missing"], "serve.invalid_im"),
    ] {
        let error =
            super::parse_serve_args_presented(args.into_iter().map(str::to_owned)).unwrap_err();
        assert_eq!(error.message().key, key);
        for locale in [
            crate::i18n::Locale::Simplified,
            crate::i18n::Locale::Traditional,
        ] {
            let text = error.render(crate::i18n::LocaleContext::new(locale));
            assert_ne!(text, error.raw);
            assert!(!text.contains("secret token value"));
        }
    }
}

#[test]
fn next_turn_queue_is_separate_dispatches_after_success_and_survives_cancel() {
    let (handle, storage_root, project_root) =
        spawn_serve("serve-next-turn", TestBehavior::RunCommandPerTurn);
    post_rpc_json(
        handle.addr,
        TEST_TOKEN,
        "permission.set",
        r#"{"mode":"read-only"}"#,
    );
    let mut client = SseClient::connect(handle.addr);
    prompt_send(handle.addr, "first task");
    let approval = client.wait_for("approval.requested", WAIT);
    let body =
        serde_json::json!({"text":"second task", "clientMessageId":"queue-serve-1","operationId":"op-1","placement":"next-turn"}).to_string();
    let (_, queued) = post_rpc_json(handle.addr, TEST_TOKEN, "input.submit", &body);
    assert_eq!(queued["ok"], true, "{queued}");
    let (_, list) = post_rpc_json(handle.addr, TEST_TOKEN, "input.pending", "{}");
    assert_eq!(list["value"]["items"][0]["text"], "second task");
    assert_eq!(list["value"]["items"][0]["placement"], "next-turn");
    let (_, history) = post_rpc_json(handle.addr, TEST_TOKEN, "session.history", "{}");
    assert!(
        !history.to_string().contains("second task"),
        "enqueue is not durable"
    );
    let id = ctl_of(&approval)["rpc_id"].as_str().unwrap().to_owned();
    let (_, allowed) = post_rpc_json(
        handle.addr,
        TEST_TOKEN,
        "approval.respond",
        &serde_json::json!({"rpcId":id,"decision":"allow"}).to_string(),
    );
    assert_eq!(allowed["ok"], true);
    assert_eq!(settled_outcome_type(&client.wait_settled()), "completed");
    client.wait_for("approval.requested", WAIT);
    let (_, history) = post_rpc_json(handle.addr, TEST_TOKEN, "session.history", "{}");
    assert!(
        history.to_string().contains("second task"),
        "next task is now ordinary durable user input"
    );
    let (_, queued) = post_rpc_json(
        handle.addr,
        TEST_TOKEN,
        "input.submit",
        &serde_json::json!({"text":"retained after cancel", "clientMessageId":"queue-serve-2","operationId":"op-2","placement":"next-turn"})
            .to_string(),
    );
    assert_eq!(queued["ok"], true, "{queued}");
    post_rpc_json(handle.addr, TEST_TOKEN, "run.cancel", "{}");
    assert_eq!(settled_outcome_type(&client.wait_settled()), "cancelled");
    let (_, list) = post_rpc_json(handle.addr, TEST_TOKEN, "input.pending", "{}");
    assert_eq!(list["value"]["items"][0]["text"], "retained after cancel");
    let (_, info) = post_rpc_json(handle.addr, TEST_TOKEN, "workbench.info", "{}");
    let selection = info["value"]["selection_generation"].as_u64().unwrap();
    assert!(info["value"].get("next_turn_queue").is_none());
    assert_eq!(
        info["value"]["pending_inputs"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let request = serde_json::json!({"operationId":"recall-serve-1","id":"queue-serve-2",
        "version":1,"draftScopeId":"terminal-draft","expected_selection_generation":selection});
    let (_, recalled) = post_rpc_json(
        handle.addr,
        TEST_TOKEN,
        "input.recall",
        &request.to_string(),
    );
    assert_eq!(recalled["value"]["item"]["text"], "retained after cancel");
    let (_, switched) = post_rpc_json(handle.addr, TEST_TOKEN, "session.new", "{}");
    assert_eq!(switched["ok"], true, "{switched}");
    let (_, replayed) = post_rpc_json(
        handle.addr,
        TEST_TOKEN,
        "input.recall",
        &request.to_string(),
    );
    assert_eq!(replayed["value"]["item"], recalled["value"]["item"]);
    cleanup(handle, &storage_root, &project_root);
}

#[test]
fn ga1_command_run_maps_task_recovery_to_the_existing_run_and_event_paths() {
    let gate = Arc::new(SteerGate::default());
    let (handle, storage, root) = spawn_serve("ga1-serve", TestBehavior::Steer(gate.clone()));
    let mut client = SseClient::connect(handle.addr);
    let spec = serde_json::json!({"objective":"web task","acceptance":["human review"],"budget":{"max_tokens":1000000,"max_runs":4,"max_seconds":60,"run_tokens":200000,"run_seconds":20}});
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        &serde_json::json!({"command":format!("/task create {spec}")}).to_string(),
    );
    assert_eq!(status, 200);
    assert_eq!(result.unwrap()["kind"], "task");
    let (_, result) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        r#"{"command":"/task check"}"#,
    );
    let result = result.unwrap();
    let check: serde_json::Value =
        serde_json::from_str(result["message"].as_str().unwrap()).unwrap();
    let command = format!(
        "/task continue {} {} {}",
        check["task"]["id"].as_str().unwrap(),
        check["task"]["revision"],
        check["digest"].as_str().unwrap()
    );
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        &serde_json::json!({"command":command.clone()}).to_string(),
    );
    assert_eq!(status, 200);
    assert_eq!(result.unwrap()["kind"], "task_run");
    gate.wait_entered();
    let (_, competing) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        &serde_json::json!({"command":command}).to_string(),
    );
    assert!(matches!(competing, Err(ErrorCode::Busy)));
    gate.release();
    client.wait_settled();
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        r#"{"command":"/task show"}"#,
    );
    assert_eq!(status, 200);
    let state: serde_json::Value =
        serde_json::from_str(result.unwrap()["message"].as_str().unwrap()).unwrap();
    assert_eq!(state["runs"][0]["settled"], true);
    assert_eq!(state["runs"].as_array().unwrap().len(), 1);
    cleanup(handle, &storage, &root);
}

#[test]
fn ga2_pwa_command_mapping_exposes_same_read_only_results_and_core_completion() {
    let (handle, storage, root) = spawn_serve("ga2-serve", TestBehavior::Success);
    std::fs::write(root.join("report.md"), "Results\nTotal: 5\n").unwrap();
    let command = |text: String| {
        let (status, result) = post(
            handle.addr,
            TEST_TOKEN,
            "command.run",
            &serde_json::json!({"command":text}).to_string(),
        );
        assert_eq!(status, 200);
        let result = result.unwrap();
        assert_eq!(result["kind"], "task");
        serde_json::from_str::<serde_json::Value>(result["message"].as_str().unwrap()).unwrap()
    };
    let s=command(r#"/task create {"objective":"web verified report","acceptance":[],"budget":{"max_tokens":1000,"max_runs":2,"max_seconds":30,"run_tokens":1000,"run_seconds":10}}"#.into());
    let contract = include_str!("../../tests/fixtures/task-text-contract.json");
    let s = command(format!(
        "/task acceptance {} {} {contract}",
        s["id"].as_str().unwrap(),
        s["revision"]
    ));
    let r = command("/task verify".into());
    assert_eq!(r["results"][0]["status"], "passed");
    assert_eq!(command("/task show".into()), s);
    let s = command(format!(
        "/task verify-save {} {}",
        s["id"].as_str().unwrap(),
        s["revision"]
    ));
    let r = s["acceptance_state"]["reports"][0]["id"].as_str().unwrap();
    let done = command(format!(
        "/task complete-verified {} {} {r}",
        s["id"].as_str().unwrap(),
        s["revision"]
    ));
    assert_eq!(done["phase"], "complete");
    assert_eq!(done["acceptance_state"]["completion"]["kind"], "verified");
    let view = command("/task verification-status".into());
    assert_eq!(view["task"], done);
    assert!(done["runs"].as_array().unwrap().is_empty());
    cleanup(handle, &storage, &root);
}

#[test]
fn ga3_pwa_current_command_run_mapping_has_same_core_content_and_no_model_invocation() {
    let (handle, storage, root) = spawn_serve("ga3-serve", TestBehavior::Panic);
    let command = |text: String| {
        let (status, result) = post(
            handle.addr,
            TEST_TOKEN,
            "command.run",
            &serde_json::json!({"command":text}).to_string(),
        );
        assert_eq!(status, 200);
        let result = result.unwrap();
        assert_eq!(result["kind"], "capabilities");
        serde_json::from_str::<serde_json::Value>(result["message"].as_str().unwrap()).unwrap()
    };
    let page = command(r#"/capabilities {"name":"read_file"}"#.into());
    assert_eq!(page["domain"], "idle-user");
    assert_eq!(page["candidates"][0]["owner"], "builtin.native_read");
    let detail = command(format!(
        "/capabilities {{\"id\":{}}}",
        page["candidates"][0]["id"]
    ));
    assert_eq!(detail["tool"]["name"], "read_file");
    assert_eq!(detail["tool"]["checks"]["login"], "unknown");
    let (status, result) = post(
        handle.addr,
        TEST_TOKEN,
        "command.run",
        r#"{"command":"/capabilities {\"name\":\"not-installed\"}"}"#,
    );
    assert_eq!(status, 200);
    let result = result.unwrap();
    let value: serde_json::Value =
        serde_json::from_str(result["message"].as_str().unwrap()).unwrap();
    assert_eq!(value["candidates"], serde_json::json!([]));
    cleanup(handle, &storage, &root);
}

#[test]
#[ignore = "Playwright e2e host; requires CLAT_E2E_HOST=1"]
fn serve_e2e_host_native_jobs() {
    if std::env::var("CLAT_E2E_HOST").ok().as_deref() != Some("1") {
        return;
    }
    let root = std::env::temp_dir().join(format!("clat-job-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("helper.rs");
    let helper = root.join(if cfg!(windows) {
        "helper.exe"
    } else {
        "helper"
    });
    std::fs::write(&source, r#"fn main(){println!("background-e2e-output");std::thread::sleep(std::time::Duration::from_secs(60));}"#).unwrap();
    crate::process::compile_rust_test_helper(&source, &helper).unwrap();
    host_serve_for_playwright(
        "native-jobs",
        TestBehavior::Scripted(Arc::new(crate::test_support::ToolOnceScript {
            call: crate::ToolCall {
                id: "native-job-e2e-call".into(),
                name: "job_start".into(),
                arguments: serde_json::json!({"label":"native-job-e2e","argv":[helper],"timeout_ms":70000}),
            },
        })),
        0,
    );
    crate::test_support::cleanup_tree(&root);
}

#[path = "model_setup_tests.rs"]
mod model_setup;

/// 不变量：设置页发起的 `model.preset.tier` 必须能经真实 HTTP 路由到达
/// 分发器——它曾只在 `models::dispatch` 里实现，却漏登 `RPC_METHODS`，
/// 浏览器收到 `unknown RPC method`。
#[test]
fn model_preset_tier_http_route_switches_kimi_tier() {
    assert!(protocol::RPC_METHODS.contains(&"model.preset.tier"));
    let (handle, storage, project) =
        spawn_serve("serve-kimi-tier", TestBehavior::RunCommandPerTurn);
    for tier in ["pro", "plus"] {
        let body = serde_json::json!({ "tier": tier }).to_string();
        let (_, reply) = post_rpc_json(handle.addr, TEST_TOKEN, "model.preset.tier", &body);
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["value"]["tier"], tier);
        let (_, view) = post_rpc_json(handle.addr, TEST_TOKEN, "model.settings.get", "{}");
        assert_eq!(view["value"]["kimi_tier"], tier, "{view}");
        // 档位可见性（2026-11-28）：Host 视图的预设名单按档位过滤
        // ——Plus 档不含 Pro 门槛的 k3.1-pro-highspeed，web/desktop
        // 选择面与 TUI 同源。
        let highspeed_hidden = view["value"]["presets"]
            .as_array()
            .expect("presets list")
            .iter()
            .any(|preset| preset["id"] == "k3.1-pro-highspeed");
        assert_eq!(
            highspeed_hidden,
            tier == "pro",
            "{tier}: k3.1-pro-highspeed visibility follows the tier"
        );
    }
    cleanup(handle, &storage, &project);
}

/// Hy Token Plan 套餐路由（2026-11-28）：`model.preset.hy_tier` 经
/// 真实 HTTP 分发并切名单——hy 档仅混元两条，common 档放行通用
/// 八预设（视图名单与 TUI 同源）。
#[test]
fn model_preset_hy_tier_http_route_switches_roster() {
    assert!(protocol::RPC_METHODS.contains(&"model.preset.hy_tier"));
    let (handle, storage, project) = spawn_serve("serve-hy-tier", TestBehavior::RunCommandPerTurn);
    for tier in ["common", "hy"] {
        let body = serde_json::json!({ "tier": tier }).to_string();
        let (_, reply) = post_rpc_json(handle.addr, TEST_TOKEN, "model.preset.hy_tier", &body);
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["value"]["tier"], tier);
        let (_, view) = post_rpc_json(handle.addr, TEST_TOKEN, "model.settings.get", "{}");
        assert_eq!(view["value"]["hy_tier"], tier, "{view}");
        let hy_presets: Vec<&str> = view["value"]["presets"]
            .as_array()
            .expect("presets list")
            .iter()
            .filter(|preset| preset["vendor"] == "Hy Token Plan")
            .map(|preset| preset["id"].as_str().expect("preset id"))
            .collect();
        let expected = if tier == "hy" { 2 } else { 11 };
        assert_eq!(hy_presets.len(), expected, "{tier}: {hy_presets:?}");
        assert_eq!(
            hy_presets.contains(&"hy-deepseek-v4.1-flash-1214"),
            tier == "common",
            "{tier}: common-plan preset visibility follows the tier"
        );
    }
    cleanup(handle, &storage, &project);
}

fn drive_upgrade(addr: SocketAddr, id: &str) -> TcpStream {
    let mut stream = connect(addr);
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let request = format!(
        "GET /api/terminal/{id}/drive HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).unwrap();
    let head = read_drive_head(&mut stream);
    assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
    assert!(
        head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "{head}"
    );
    assert!(
        !head.to_ascii_lowercase().contains("text/event-stream"),
        "{head}"
    );
    stream
}

fn read_drive_head(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        let mut chunk = [0u8; 512];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("drive head: {error}"),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn send_client_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
    let mask = [1u8, 2, 3, 4];
    let mut frame = vec![0x80 | opcode];
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (index, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[index % 4]);
    }
    stream.write_all(&frame).unwrap();
}

fn hello_payload(client: &str, lease: u64) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&(client.len() as u16).to_be_bytes());
    payload.extend_from_slice(client.as_bytes());
    payload.extend_from_slice(&lease.to_be_bytes());
    payload
}

fn read_server_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut pending = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(frame) = take_server_frame(&mut pending) {
            return frame;
        }
        assert!(Instant::now() < deadline, "drive frame missing");
        let mut chunk = [0u8; 1024];
        match stream.read(&mut chunk) {
            Ok(0) => panic!("drive closed before a frame"),
            Ok(count) => pending.extend_from_slice(&chunk[..count]),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("drive frame: {error}"),
        }
    }
}

fn take_server_frame(pending: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    if pending.len() < 2 || pending[0] & 0x80 == 0 || pending[1] & 0x80 != 0 {
        return None;
    }
    let (len, header) = match pending[1] & 0x7f {
        126 if pending.len() < 4 => return None,
        126 => (u16::from_be_bytes([pending[2], pending[3]]) as usize, 4),
        len => (len as usize, 2),
    };
    if pending.len() < header + len {
        return None;
    }
    let opcode = pending[0] & 0x0f;
    let payload = pending[header..header + len].to_vec();
    pending.drain(..header + len);
    Some((opcode, payload))
}

#[cfg(unix)]
fn read_drive_text(stream: &mut TcpStream, marker: &str) -> String {
    let mut pending = Vec::new();
    let mut text = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !text.contains(marker) {
        while let Some((opcode, payload)) = take_server_frame(&mut pending) {
            if opcode == 0x2 {
                text.push_str(&String::from_utf8_lossy(&payload));
            }
        }
        if text.contains(marker) {
            break;
        }
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => pending.extend_from_slice(&chunk[..count]),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
    text
}

#[test]
fn terminal_drive_answers_with_the_websocket_accept_key() {
    let (handle, storage, project) = spawn_serve("terminal-drive-upgrade", TestBehavior::Success);
    let mut stream = drive_upgrade(handle.addr, "missing-terminal");
    send_client_frame(&mut stream, 2, &hello_payload("drive-owner", 1));
    let (opcode, _) = read_server_frame(&mut stream);
    assert_eq!(opcode, 0x8, "a missing terminal closes the drive");
    drop(stream);
    cleanup(handle, &storage, &project);
}

#[test]
fn browser_drive_accepts_matching_origin_without_fetch_metadata() {
    let (handle, storage, project) =
        spawn_serve("terminal-drive-browser-origin", TestBehavior::Success);
    let allowed = format!("http://{}", handle.addr);
    let (status, _) = get(handle.addr, "/api/events", &[("Origin", allowed.as_str())]);
    assert_eq!(status, 403, "ordinary requests still fail closed");
    let mut stream = connect(handle.addr);
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let upgrade = format!(
        "GET /api/terminal/missing-terminal/drive HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        addr = handle.addr
    );
    stream.write_all(upgrade.as_bytes()).unwrap();
    let head = read_drive_head(&mut stream);
    assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
    drop(stream);
    let mut rejected = connect(handle.addr);
    rejected
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let evil = format!(
        "GET /api/terminal/missing-terminal/drive HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://evil.example\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        addr = handle.addr
    );
    rejected.write_all(evil.as_bytes()).unwrap();
    let rejected_head = read_drive_head(&mut rejected);
    assert!(
        rejected_head.starts_with("HTTP/1.1 403 "),
        "{rejected_head}"
    );
    drop(rejected);
    cleanup(handle, &storage, &project);
}

#[cfg(unix)]
#[test]
fn desktop_terminal_drive_delivers_owner_bytes_and_closes_an_observer() {
    let (handle, storage, project) = spawn_serve("terminal-drive-bytes", TestBehavior::Success);
    let body = r#"{"operationId":"drive-one","clientId":"drive-owner","shell":"/bin/sh","rows":24,"cols":80}"#;
    let (status, reply) = post_rpc_json(handle.addr, TEST_TOKEN, "terminal.create", body);
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply["ok"], true, "{reply}");
    let mut owner = drive_upgrade(handle.addr, "drive-one");
    send_client_frame(&mut owner, 2, &hello_payload("drive-owner", 1));
    send_client_frame(&mut owner, 2, b"printf 'DRIVE_WS_MARKER\\n'\n");
    let text = read_drive_text(&mut owner, "DRIVE_WS_MARKER");
    assert!(text.contains("DRIVE_WS_MARKER"), "{text}");
    let mut other = drive_upgrade(handle.addr, "drive-one");
    send_client_frame(&mut other, 2, &hello_payload("drive-other", 1));
    let (opcode, _) = read_server_frame(&mut other);
    assert_eq!(opcode, 0x8, "an observer drive closes");
    drop(owner);
    drop(other);
    cleanup(handle, &storage, &project);
}
