//! `clat serve`：本地 HTTP+SSE 前端（docs/todo/serve-rpc.md，PWA-3）。
//!
//! 给已存在的 Application facade 开一扇网络的窗：四象限 RPC、事件流
//! 即 PWA-1 的 v1 wire 换载体（INV-S2 零转译）、审批回调即 approver
//! 注入点的网络化（INV-S3）。本模块属于 clat-core 的宿主协议入口，
//! 不依赖终端 frontend。
//!
//! 不变量（INV-S1…S8，oracle 见设计文档 §10）：
//! - INV-S1 三闸 fail-closed：只绑 127.0.0.1（无 `--host`——安全边界
//!   不是配置项）；本地 Host/Origin/Fetch Metadata 三查通过即无感访问；
//!   远程 authority 须精确 Bearer 或签名会话，跨站凭证不豁免；
//!   token 仅持久化为 `~/.clat/web-token` 0600，不进 URL/日志/journal；
//!   浏览器只持 HttpOnly 会话，不发 CORS 头。
//! - INV-S6 单 run 互斥：busy 即拒；每次受理恰一 `prompt.settled`。
//! - INV-S7 背压有界：SSE 每连接 1024 帧，满即断连；run worker 永不
//!   因慢消费者阻塞。
//! - INV-S8 依赖零新增：无 HTTP 栈/异步运行时/嵌入式资产依赖。
//!
//! 本模块不安装进程级信号处理器：关停旗由进程边界（main.rs 的
//! Ctrl-C 处理器）注入（exec 同款纪律）。

mod acp;
pub(crate) mod approver;
mod atlink;
mod attention;
mod auth;
mod automatic;
mod computer_use;
mod conversation;
mod development;
mod history_archives;
mod http;
mod inputs;
mod mcp_settings;
mod model_setup;
mod models;
mod notifications;
mod page_queries;
mod plugins;
mod prompts;
pub(crate) mod protocol;
mod questions;
mod quota;
mod remote;
mod remote_prompt;
mod remote_steering;
mod schedules;
pub(crate) mod shapes;
mod skills;
mod sse;
mod startup;
mod state;
mod terminal_drive;
mod uploads;
mod workflow;
use startup::{
    serve_atlink_enabled, serve_feishu_credentials, serve_telegram_credentials,
    serve_wechat_credentials,
};
mod feishu;
mod feishu_cli;
mod feishu_link;
mod im_link;
#[cfg(test)]
mod plg6_fixture;
mod telegram;
mod telegram_cli;
mod telegram_link;
#[cfg(test)]
mod tests;
mod token;
mod web_assets;
mod wechat;
mod workspaces;

use crate::{BootstrapApplication, Project, TrustedProjectApplication};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// `clat serve` 的已解析参数。
pub const DEFAULT_SERVE_PORT: u16 = crate::host_client::DEFAULT_HOST_PORT;

mod terminal;
pub use atlink::cli::run_link_command_with_locale;
pub use feishu_cli::run_feishu_command_with_locale;
pub use telegram_cli::run_telegram_command_with_locale;
pub use terminal::run_wechat_command_with_locale;
/// English compatibility entry point; clients select their own presentation context.
pub fn run_wechat_command<I>(project: Project, args: I) -> u8
where
    I: IntoIterator<Item = String>,
{
    terminal::run_wechat_command_with_locale(project, args, crate::i18n::LocaleContext::default())
}

/// Optional IM frontend hosted by the serve process.
///
/// Each named backend stays off until the operator selects it. Feishu is a
/// self-built-app long connection. Telegram is a bot long poll. Neither is an
/// iLink poll or a public webhook.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImBackend {
    Wechat,
    Feishu,
    Telegram,
    Atlink,
}

#[derive(Clone, Debug)]
pub struct ServeArgs {
    /// Explicit authorization from the initiating terminal.
    pub trust: bool,
    /// 绑定端口；缺省 2691；0 = OS 自动分配（测试/显式多实例）。
    pub port: u16,
    /// 显式 token（脚本/测试）；缺省读取/创建 `~/.clat/web-token`。
    pub token: Option<String>,
    /// 显式轮换持久 token；与 `--token` 互斥。
    pub rotate_token: bool,
    /// Suppress automatic system browser handoff.
    pub no_open: bool,
    /// 显式启用的 IM 前端。缺省 None，保证普通 serve 零 IM 路径。
    pub im: Option<ImBackend>,
}

impl Default for ServeArgs {
    fn default() -> Self {
        Self {
            trust: false,
            port: DEFAULT_SERVE_PORT,
            token: None,
            rotate_token: false,
            no_open: false,
            im: None,
        }
    }
}

/// 解析 `clat serve` 之后的参数。用法错误返回 `Err(message)`（退出码 2）。
/// 注意：`--host` 落到 unknown option 分支——放宽绑定是产品决策，
/// 不是配置项（INV-S1a，设计文档 §14-5 否决记录）。
pub fn parse_serve_args<I>(args: I) -> Result<ServeArgs, String>
where
    I: IntoIterator<Item = String>,
{
    parse_serve_args_presented(args).map_err(|e| e.raw)
}
pub fn parse_serve_args_presented<I: IntoIterator<Item = String>>(
    args: I,
) -> Result<ServeArgs, crate::i18n::PresentedText> {
    let mut parsed = ServeArgs::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--trust" => parsed.trust = true,
            "--no-open" => parsed.no_open = true,
            "--port" => {
                let value = iter
                    .next()
                    .ok_or_else(|| crate::i18n::UiMessage::new("serve.port_required"))?;
                parsed.port = value.parse().map_err(|_| {
                    crate::i18n::UiMessage::new("serve.invalid_port").arg("value", value)
                })?;
            }
            "--token" => {
                let value = iter
                    .next()
                    .ok_or_else(|| crate::i18n::UiMessage::new("serve.token_required"))?;
                token::validate_presented(&value)?;
                parsed.token = Some(value);
            }
            "--rotate-token" => parsed.rotate_token = true,
            "--im" => {
                let value = iter
                    .next()
                    .ok_or_else(|| crate::i18n::UiMessage::new("serve.im_required"))?;
                let backend = match value.as_str() {
                    "wechat" => ImBackend::Wechat,
                    "feishu" => ImBackend::Feishu,
                    "telegram" => ImBackend::Telegram,
                    "atlink" => ImBackend::Atlink,
                    _ => {
                        return Err(crate::i18n::UiMessage::new("serve.invalid_im")
                            .arg("value", value)
                            .into());
                    }
                };
                if parsed.im.replace(backend).is_some() {
                    return Err(crate::i18n::UiMessage::new("serve.duplicate_im").into());
                }
            }
            "--" => return Err(crate::i18n::UiMessage::new("serve.no_positionals").into()),
            other => {
                return Err(crate::i18n::UiMessage::new("serve.unknown_option")
                    .arg("value", other)
                    .into());
            }
        }
    }
    if parsed.rotate_token && parsed.token.is_some() {
        return Err(crate::i18n::UiMessage::new("serve.token_conflict").into());
    }
    Ok(parsed)
}

/// 生产入口（main.rs 挂 `Some("serve")`）。阻塞直到关停旗置位。
pub fn run_serve_with_shutdown(args: ServeArgs, shutdown: Arc<AtomicBool>) -> i32 {
    run_serve_with_locale(args, shutdown, crate::i18n::LocaleContext::default())
}
pub fn run_serve_with_locale(
    args: ServeArgs,
    shutdown: Arc<AtomicBool>,
    locale: crate::i18n::LocaleContext,
) -> i32 {
    run_serve_with_remote_locale(args, shutdown, locale, remote::RemoteLocale::fixed(locale))
}

/// Resolve remote messages from the current terminal preference while preserving
/// a command-line language override for the lifetime of this Host.
pub fn run_serve_with_terminal_language(
    args: ServeArgs,
    shutdown: Arc<AtomicBool>,
    locale: crate::i18n::LocaleContext,
    explicit: Option<String>,
) -> i32 {
    let remote_locale = remote::RemoteLocale::terminal(explicit, locale);
    run_serve_with_remote_locale(args, shutdown, locale, remote_locale)
}

fn run_serve_with_remote_locale(
    args: ServeArgs,
    shutdown: Arc<AtomicBool>,
    locale: crate::i18n::LocaleContext,
    remote_locale: remote::RemoteLocale,
) -> i32 {
    // NETISO-1（R1-F2）：严格测试专用环境武装入口——`CLAT_NETISO_ALLOWLIST`
    // 未设置时零效果，普通用户契约不变；设置时本 serve 进程的所有
    // provider HTTP 出站被限制在授权字面环回监听器内（含重定向/代理）。
    crate::providers::outbound_guard::arm_from_environment();
    let no_open = args.no_open;
    let project = match Project::current() {
        Ok(project) => project,
        Err(error) => {
            eprintln!(
                "clat: {}",
                locale.render(
                    &crate::i18n::UiMessage::new("serve.current_project_failed")
                        .arg("error", error.to_string())
                )
            );
            return 1;
        }
    };
    let handle = match serve_with_with_queue_locale(
        project,
        None,
        args,
        |bootstrap| bootstrap.with_permission_modes().into_trusted(),
        shutdown,
        state::SUBSCRIBER_QUEUE_FRAMES,
        remote_locale,
    ) {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("clat: {}", error.render(locale));
            return 1;
        }
    };
    println!(
        "{}",
        locale.render(
            &crate::i18n::UiMessage::new("serve.listening").arg("port", handle.addr.port())
        )
    );
    crate::host_client::browser::open(
        &format!("http://127.0.0.1:{}/", handle.addr.port()),
        no_open,
    );
    println!("{}", locale.text("serve.stop_hint"));
    serve_join_exit_with_locale(handle, locale)
}

/// FIX-3/CA-05：join + 退出码映射（生产与测试共用同一接线——映射
/// 不在生产入口被旁路）。
#[cfg(test)]
pub(crate) fn serve_join_exit(handle: ServeHandle) -> i32 {
    serve_join_exit_with_locale(handle, crate::i18n::LocaleContext::default())
}
fn serve_join_exit_with_locale(handle: ServeHandle, locale: crate::i18n::LocaleContext) -> i32 {
    serve_exit_code_with_locale(&handle.join(), locale)
}

/// INV-F3-3 退出码语义：**显式 shutdown + accept 线程正常结束 +
/// Application close 成功**三者同时成立才返回 0；accept 线程意外退出/
/// panic、close Err、close_outcome None（归一失败降级）任一发生 →
/// 非零，根因写 stderr。
#[cfg(test)]
pub(crate) fn serve_exit_code(exit: &ServeExit) -> i32 {
    serve_exit_code_with_locale(exit, crate::i18n::LocaleContext::default())
}
fn serve_exit_code_with_locale(exit: &ServeExit, locale: crate::i18n::LocaleContext) -> i32 {
    let mut clean = true;
    match &exit.accept {
        Ok(()) => {}
        Err(reason) => {
            eprintln!(
                "clat: serve: {}",
                locale.render(
                    &crate::i18n::UiMessage::new("serve.accept_failed")
                        .arg("error", reason.as_str())
                )
            );
            clean = false;
        }
    }
    match &exit.close {
        Some(Ok(())) => {}
        Some(Err(error)) => {
            eprintln!(
                "clat: serve: {}",
                locale.render(
                    &crate::i18n::UiMessage::new("serve.close_failed").arg("error", error.as_str())
                )
            );
            clean = false;
        }
        None => {
            eprintln!("clat: serve: {}", locale.text("serve.close_incomplete"));
            clean = false;
        }
    }
    if clean { 0 } else { 1 }
}

/// serve 的完整退出视图（`ServeHandle::join` 的产物）。
pub struct ServeExit {
    /// accept 线程结局：`Ok` = 正常（shutdown 旗位退出）；`Err` = accept
    /// fatal 错误或线程 panic（根因在内，panic 已转译为消息）。
    pub accept: Result<(), String>,
    /// 显式应用 close 的结果（语义同 `ServeHandle::close_outcome` 注释）。
    pub close: Option<Result<(), String>>,
}

pub struct ServeHandle {
    pub addr: SocketAddr,
    pub token: String,
    /// 持久 token 路径；显式 `--token` 时为 None。
    pub token_path: Option<PathBuf>,
    shutdown: Arc<AtomicBool>,
    /// 显式应用 close 的结果（accept 线程写入，`join()` 后读取）：
    /// `Some` = 归一成功、显式 close 已执行（Ok/Err 皆算）；
    /// `None` = 归一失败走了降级路径（残留连接/worker 超宽限期），
    /// 应用由 Drop 兜底关闭。
    close_outcome: Arc<Mutex<Option<Result<(), String>>>>,
    join: JoinHandle<Result<(), String>>,
}

impl ServeHandle {
    /// 请求关停（accept 循环检测到后走完整关停序列）。
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    /// 阻塞到 serve 完整退出（连接/worker 有界 join、应用显式 close），
    /// 返回完整退出视图（accept 结局 + 显式 close 结果）。
    pub fn join(self) -> ServeExit {
        let Self {
            join,
            close_outcome,
            ..
        } = self;
        // FIX-3/CA-05：accept 线程的 panic 不再被吞——转译为根因。
        let accept = match join.join() {
            Ok(outcome) => outcome,
            Err(panic) => Err(format!(
                "accept thread panicked: {}",
                panic
                    .downcast_ref::<&str>()
                    .map(|message| (*message).to_owned())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic payload".to_owned())
            )),
        };
        let close = close_outcome
            .lock()
            .expect("serve close outcome lock")
            .clone();
        ServeExit { accept, close }
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// 显式 close 的结果（`join()` 之后读取；语义见字段注释）。
    pub fn close_outcome(&self) -> Option<Result<(), String>> {
        self.close_outcome
            .lock()
            .expect("serve close outcome lock")
            .clone()
    }
}

/// 组装并启动 serve（测试缝：`into_trusted` 注入 TestProvider，与
/// exec 的 `exec_with` 同款）。绑定成功即返回句柄；accept 循环在
/// 后台线程，随 `shutdown` 旗退出。
#[cfg(test)]
pub(crate) fn serve_with_with_queue<F>(
    project: Project,
    storage_root: Option<PathBuf>,
    args: ServeArgs,
    into_trusted: F,
    shutdown: Arc<AtomicBool>,
    queue_frames: usize,
) -> Result<ServeHandle, crate::i18n::PresentedText>
where
    F: FnOnce(BootstrapApplication) -> Result<TrustedProjectApplication, crate::ApplicationError>,
{
    serve_with_with_queue_locale(
        project,
        storage_root,
        args,
        into_trusted,
        shutdown,
        queue_frames,
        remote::RemoteLocale::fixed(crate::i18n::LocaleContext::default()),
    )
}

fn serve_with_with_queue_locale<F>(
    project: Project,
    storage_root: Option<PathBuf>,
    args: ServeArgs,
    into_trusted: F,
    shutdown: Arc<AtomicBool>,
    queue_frames: usize,
    remote_locale: remote::RemoteLocale,
) -> Result<ServeHandle, crate::i18n::PresentedText>
where
    F: FnOnce(BootstrapApplication) -> Result<TrustedProjectApplication, crate::ApplicationError>,
{
    let (trusted, storage_root) =
        mount_serve_project(project, storage_root, args.trust, into_trusted)?;
    let wechat_credentials = serve_wechat_credentials(&trusted, &args)?;
    let feishu_credentials = serve_feishu_credentials(&trusted, &args)?;
    let telegram_credentials = serve_telegram_credentials(&trusted, &args)?;
    let atlink_enabled = serve_atlink_enabled(&trusted, &args)?;
    // INV-S1a：只绑 IPv4 loopback。
    let listener = TcpListener::bind(("127.0.0.1", args.port))
        .map_err(|error| format!("could not bind 127.0.0.1:{}: {error}", args.port))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("could not set nonblocking: {error}"))?;
    let addr = listener
        .local_addr()
        .map_err(|error| format!("could not read local addr: {error}"))?;
    // 端口成功占用后才读取/轮换凭据，避免 bind 失败却先撤销浏览器中
    // 已配对的 Bearer。显式 --token 是临时覆盖，resolve 不碰持久文件。
    let resolved = token::resolve(&storage_root, args.token, args.rotate_token)?;
    let token = resolved.value;
    let token_path = resolved.path;

    // Snapshot before publishing or accepting: cargo may replace the executable
    // while this long-lived process is still serving an older build.
    let build_fingerprint = crate::host_client::build_identity::current()?.to_owned();
    #[cfg(test)]
    let build_fingerprint = if let Some(path) = std::env::var_os("CLAT_PLG6_TUI_BINARY") {
        plg6_fixture::frontend_identity(&PathBuf::from(path))
    } else {
        build_fingerprint
    };
    let host = workspaces::WorkspaceHost::new(
        trusted,
        token.clone(),
        addr.port(),
        queue_frames,
        build_fingerprint,
        Arc::clone(&shutdown),
    );
    host.pin_runtime()?;
    let shared = host.route("default").expect("default project");
    let app = Arc::clone(&shared.app);
    start_remote_bridges(
        &shared,
        &app,
        &shutdown,
        wechat_credentials,
        feishu_credentials,
        telegram_credentials,
        atlink_enabled,
        remote_locale,
    )?;
    models::start_model_activation(&shared, &shutdown)?;
    host.publish_endpoint(&storage_root, addr.port())?;

    drop(app);
    let accept_shared = Arc::clone(&shared);
    let accept_shutdown = Arc::clone(&shutdown);
    let close_outcome = Arc::new(Mutex::new(None));
    let accept_close_outcome = Arc::clone(&close_outcome);
    let join = std::thread::Builder::new()
        .name("clat-serve-accept".into())
        .spawn(move || {
            accept_loop(
                listener,
                accept_shared,
                host,
                accept_shutdown,
                accept_close_outcome,
            )
        })
        .map_err(|error| format!("could not spawn accept loop: {error}"))?;
    Ok(ServeHandle {
        addr,
        token,
        token_path,
        shutdown,
        close_outcome,
        join,
    })
}

fn mount_serve_project<F>(
    project: Project,
    storage_root: Option<PathBuf>,
    trust: bool,
    into_trusted: F,
) -> Result<(TrustedProjectApplication, PathBuf), crate::i18n::PresentedText>
where
    F: FnOnce(BootstrapApplication) -> Result<TrustedProjectApplication, crate::ApplicationError>,
{
    let bootstrap = match storage_root {
        Some(root) => BootstrapApplication::open(project.clone(), root),
        None => BootstrapApplication::open_default(project.clone()),
    };
    let bootstrap =
        bootstrap.map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?;
    let storage_root = bootstrap.storage_root().to_path_buf();
    let trusted = match bootstrap.is_trusted() {
        Ok(true) => into_trusted(bootstrap)
            .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?,
        Ok(false) if trust => bootstrap
            .with_permission_modes()
            .authorize_and_mount(crate::ProjectAuthorization::grant())
            .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?,
        Ok(false) => {
            // serve 是常驻服务，不做信任授权交互——信任动作应发生在
            // 发起它的终端上下文（§9）。
            return Err(crate::i18n::UiMessage::new("serve.project_untrusted").into());
        }
        Err(error) => return Err(error.presentation().into()),
    };

    Ok((trusted, storage_root))
}
fn start_wechat_bridge(
    shared: &Arc<state::ServeShared>,
    app: &Arc<Mutex<TrustedProjectApplication>>,
    shutdown: &Arc<AtomicBool>,
    wechat_credentials: Option<crate::im::ilink::Credentials>,
    locale: remote::RemoteLocale,
) -> Result<(), String> {
    if let Some(credentials) = wechat_credentials {
        let (bridge, outbox_worker) = wechat::WechatBridge::spawn(
            Arc::clone(shared),
            credentials.clone(),
            Arc::clone(shutdown),
            locale,
        )?;
        let handler: Arc<dyn crate::im::AuthorizedMessageHandler> = bridge;
        let poller = match crate::im::spawn_wechat_host(
            Arc::clone(app),
            credentials,
            Arc::clone(shutdown),
            handler,
        ) {
            Ok(worker) => worker,
            Err(error) => {
                shutdown.store(true, Ordering::Release);
                let _ = outbox_worker.join();
                return Err(error);
            }
        };
        shared.register_worker(outbox_worker);
        shared.register_worker(poller);
    }

    Ok(())
}

fn start_telegram_bridge(
    shared: &Arc<state::ServeShared>,
    shutdown: &Arc<AtomicBool>,
    credentials: Option<crate::im::telegram::Credentials>,
    locale: remote::RemoteLocale,
) -> Result<(), String> {
    let Some(credentials) = credentials else {
        return Ok(());
    };
    if let Err(error) = telegram_link::start(shared, credentials, locale) {
        shutdown.store(true, Ordering::Release);
        telegram_link::stop(shared);
        return Err(error);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn start_remote_bridges(
    shared: &Arc<state::ServeShared>,
    app: &Arc<Mutex<TrustedProjectApplication>>,
    shutdown: &Arc<AtomicBool>,
    wechat_credentials: Option<crate::im::ilink::Credentials>,
    feishu_credentials: Option<crate::im::feishu::Credentials>,
    telegram_credentials: Option<crate::im::telegram::Credentials>,
    atlink_enabled: bool,
    locale: remote::RemoteLocale,
) -> Result<(), String> {
    start_wechat_bridge(shared, app, shutdown, wechat_credentials, locale.clone())?;
    start_feishu_bridge(shared, shutdown, feishu_credentials, locale.clone())?;
    if let Err(error) =
        start_telegram_bridge(shared, shutdown, telegram_credentials, locale.clone())
    {
        shutdown.store(true, Ordering::Release);
        feishu_link::stop(shared);
        telegram_link::stop(shared);
        return Err(error);
    }
    if atlink_enabled && let Err(error) = atlink::link::start(shared, locale) {
        shutdown.store(true, Ordering::Release);
        feishu_link::stop(shared);
        telegram_link::stop(shared);
        atlink::link::stop(shared);
        return Err(error);
    }
    Ok(())
}

fn start_feishu_bridge(
    shared: &Arc<state::ServeShared>,
    shutdown: &Arc<AtomicBool>,
    credentials: Option<crate::im::feishu::Credentials>,
    locale: remote::RemoteLocale,
) -> Result<(), String> {
    let Some(credentials) = credentials else {
        return Ok(());
    };
    // `--im feishu` and a saved Remote-page switch both arrive as credentials.
    if let Err(error) = feishu_link::start(shared, credentials, locale) {
        shutdown.store(true, Ordering::Release);
        feishu_link::stop(shared);
        return Err(error);
    }
    Ok(())
}

fn accept_loop(
    listener: TcpListener,
    shared: Arc<state::ServeShared>,
    host: Arc<workspaces::WorkspaceHost>,
    shutdown: Arc<AtomicBool>,
    close_outcome: Arc<Mutex<Option<Result<(), String>>>>,
) -> Result<(), String> {
    let mut fatal: Option<String> = None;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let Some(connection_permit) = shared.try_connection_permit() else {
                    let _ = http::write_response(
                        &mut stream,
                        503,
                        "application/json",
                        br#"{"ok":false,"error":{"code":"busy","message":"server connection limit reached"}}"#,
                    );
                    continue;
                };
                let conn_shared = Arc::clone(&shared);
                if let Ok(handle) = std::thread::Builder::new()
                    .name("clat-serve-conn".into())
                    .spawn(move || {
                        let _permit = connection_permit;
                        handle_connection(stream, conn_shared);
                    })
                {
                    shared.register_connection(handle);
                }
            }
            // Brief pause keeps shutdown responsive; 10ms bounds how long a
            // fresh browser connection can sit in the backlog before the
            // per-connection thread even starts reading it.
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            // FIX-3/CA-05（INV-F3-4）：fatal accept 错误记录根因、仍走
            // 完整关停序列（不静默消失）；退出码由结果映射判定非零。
            Err(error) => {
                fatal = Some(format!("accept failed: {error}"));
                break;
            }
        }
    }

    drop(shared);
    let outcome = host.close();
    if let Err(error) = &outcome {
        eprintln!("clat: serve: {error}");
    }
    *close_outcome.lock().expect("serve close outcome lock") = Some(outcome);
    match fatal {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// 每连接处理：读请求 → 三闸 → 路由。任何错误路径都写一个 4xx/5xx
/// JSON 应答再断连（fail-closed，不静默）。
fn handle_connection(mut stream: TcpStream, shared: Arc<state::ServeShared>) {
    let mut request = match http::read_request_head(&mut stream) {
        Ok(request) => request,
        Err(http::HttpReadError::TooLarge(part)) => {
            let _ = write_json(
                &mut stream,
                413,
                protocol::rpc_result_json(&Err(protocol::RpcError::bad_request(format!(
                    "{part} exceeds the size limit"
                )))),
            );
            return;
        }
        Err(http::HttpReadError::TimedOut) | Err(http::HttpReadError::Closed) => return,
        Err(http::HttpReadError::BadRequest(reason)) => {
            let _ = write_json(
                &mut stream,
                400,
                protocol::rpc_result_json(&Err(protocol::RpcError::bad_request(reason))),
            );
            return;
        }
        Err(http::HttpReadError::Io) => return,
    };

    if !auth::admit(&mut stream, &request, &shared) {
        return;
    }

    let Some(shared) = route_project_request(&mut stream, &mut request, shared) else {
        return;
    };
    if request.method == "POST" && history_archives::handles(&request.path) {
        history_archives::handle(&mut stream, &mut request, &shared);
        return;
    }

    // Image bytes never travel in the replay/SSE protocol. The sole browser
    // read route accepts an opaque attachment id, resolves it through the
    // active session's durable content reachability fence, then streams a
    // no-follow bounded core reader in 64KiB pieces. No filesystem path is a
    // web capability.
    if request.method == "GET"
        && let Some(attachment_id) = attachment_read_id(&request.path)
    {
        let Some(_download_permit) = shared.try_attachment_download_permit() else {
            let _ = write_json(
                &mut stream,
                503,
                protocol::rpc_result_json(&Err(protocol::RpcError::busy(
                    "attachment download limit reached",
                ))),
            );
            return;
        };
        let result = {
            let app = shared.app.lock().expect("application lock");
            app.open_current_attachment(attachment_id)
        };
        match result {
            Ok(mut image)
                if matches!(
                    image.descriptor.media_type.as_str(),
                    "image/png" | "image/jpeg"
                ) =>
            {
                let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
                let _ = http::write_file_response_with_headers(
                    &mut stream,
                    200,
                    &image.descriptor.media_type,
                    &mut image.file,
                    image.bytes,
                    &[
                        ("Cache-Control", "no-store"),
                        ("X-Content-Type-Options", "nosniff"),
                        ("Referrer-Policy", "no-referrer"),
                    ],
                );
            }
            _ => {
                let _ = write_json(
                    &mut stream,
                    404,
                    protocol::rpc_result_json(&Err(protocol::RpcError::not_found(
                        "image is unavailable in the active session",
                    ))),
                );
            }
        }
        return;
    }

    // Raw single-image ingress is deliberately outside JSON RPC: no Base64
    // expansion and no whole-body Vec allocation. Only a server-minted scope
    // id is accepted, then core owns the private create-new staging writer.
    if request.method == "POST"
        && let Some(scope_id) = draft_upload_scope(&request.path)
    {
        let scope_id = scope_id.to_owned();
        uploads::accept(&mut stream, &mut request, &scope_id, &shared);
        return;
    }

    let rpc_method = request.path.strip_prefix("/api/").map(str::to_owned);
    match request.method.as_str() {
        "GET" => match request.path.as_str() {
            "/api/events" => sse::handle(&mut stream, &shared),
            path if path.starts_with("/api/terminal/") => {
                route_terminal(&mut stream, path, &request, &shared)
            }
            "/api/notifications" => notifications::handle(&mut stream, &shared),
            path => {
                let _ = write_json(
                    &mut stream,
                    404,
                    protocol::rpc_result_json(&Err(protocol::RpcError::not_found(format!(
                        "no such path: {path}"
                    )))),
                );
            }
        },
        "POST" => match rpc_method.as_deref() {
            Some(method) if protocol::RPC_METHODS.contains(&method) => {
                if !request.content_type.as_deref().is_some_and(|content_type| {
                    content_type
                        .split(';')
                        .next()
                        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
                }) {
                    let _ = write_json(
                        &mut stream,
                        400,
                        protocol::rpc_result_json(&Err(protocol::RpcError::bad_request(
                            "RPC requests require Content-Type: application/json",
                        ))),
                    );
                    return;
                }
                let body = match http::read_body(&mut stream, &mut request, http::MAX_BODY_BYTES) {
                    Ok(body) => body,
                    Err(http::HttpReadError::TooLarge(part)) => {
                        let _ = write_json(
                            &mut stream,
                            413,
                            protocol::rpc_result_json(&Err(protocol::RpcError::bad_request(
                                format!("{part} exceeds the Host HTTP request size limit"),
                            )
                            .with_presentation(crate::i18n::UiMessage::new(
                                "input.host_request_too_large",
                            )))),
                        );
                        return;
                    }
                    Err(http::HttpReadError::BadRequest(reason)) => {
                        let _ = write_json(
                            &mut stream,
                            400,
                            protocol::rpc_result_json(&Err(protocol::RpcError::bad_request(
                                reason,
                            ))),
                        );
                        return;
                    }
                    Err(http::HttpReadError::TimedOut | http::HttpReadError::Closed) => return,
                    Err(http::HttpReadError::Io) => return,
                };
                let params: serde_json::Value = if body.is_empty() {
                    serde_json::json!({})
                } else {
                    match serde_json::from_slice(&body) {
                        Ok(value) => value,
                        Err(error) => {
                            let _ = write_json(
                                &mut stream,
                                400,
                                protocol::rpc_result_json(&Err(protocol::RpcError::bad_request(
                                    format!("params are not valid JSON: {error}"),
                                ))),
                            );
                            return;
                        }
                    }
                };
                let outcome = protocol::dispatch(method, &params, &shared);
                let _ = write_json(&mut stream, 200, protocol::rpc_result_json(&outcome));
            }
            Some(method) if !method.is_empty() => {
                let _ = write_json(
                    &mut stream,
                    200,
                    protocol::rpc_result_json(&Err(protocol::RpcError::bad_request(format!(
                        "unknown RPC method: {method}"
                    )))),
                );
            }
            _ => {
                let _ = write_json(
                    &mut stream,
                    404,
                    protocol::rpc_result_json(&Err(protocol::RpcError::not_found(
                        "no such path: /api/",
                    ))),
                );
            }
        },
        // http 层把非 GET/POST 的方法原样上交（parse_head），此处 405。
        _ => {
            let _ = write_json(
                &mut stream,
                405,
                protocol::rpc_result_json(&Err(protocol::RpcError::bad_request(
                    "only GET and POST are supported",
                ))),
            );
        }
    }
}

fn route_terminal(
    stream: &mut TcpStream,
    path: &str,
    request: &http::HttpRequestHead,
    shared: &Arc<state::ServeShared>,
) {
    if terminal_drive::handles(path) {
        terminal_drive::accept(stream, path, request.websocket_key.as_deref(), shared);
        return;
    }
    development::stream(stream, path, shared);
}

fn route_project_request(
    stream: &mut TcpStream,
    request: &mut http::HttpRequestHead,
    shared: Arc<state::ServeShared>,
) -> Option<Arc<state::ServeShared>> {
    if computer_use::handles(&request.path) {
        computer_use::handle(stream, request, &shared);
        return None;
    }
    if let Some(expected) = &request.expected_instance {
        let matches = shared
            .host
            .lock()
            .expect("host link")
            .upgrade()
            .is_some_and(|host| host.matches_instance(expected));
        if !matches {
            let _ = write_json(
                stream,
                409,
                protocol::rpc_result_json(&Err(protocol::RpcError::busy(
                    "host instance changed; reconnect explicitly",
                ))),
            );
            return None;
        }
    }

    let shared = if let Some(tail) = request.path.strip_prefix("/workspace/") {
        let Some((id, path)) = tail.split_once('/') else {
            let _ = write_json(
                stream,
                404,
                protocol::rpc_result_json(&Err(protocol::RpcError::not_found(
                    "invalid workspace route",
                ))),
            );
            return None;
        };
        let host = shared.host.lock().expect("host link").upgrade();
        let resolved = host
            .ok_or_else(|| protocol::RpcError::not_found("host unavailable"))
            .and_then(|host| host.route(id));
        match resolved {
            Ok(project) => {
                request.path = format!("/{path}");
                project
            }
            Err(error) => {
                let _ = write_json(stream, 404, protocol::rpc_result_json(&Err(error)));
                return None;
            }
        }
    } else {
        shared
    };
    Some(shared)
}

fn draft_upload_scope(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/api/drafts/")?;
    let scope_id = rest.strip_suffix("/images")?;
    (!scope_id.is_empty() && !scope_id.contains('/')).then_some(scope_id)
}

fn attachment_read_id(path: &str) -> Option<&str> {
    let attachment_id = path.strip_prefix("/api/attachments/")?;
    (!attachment_id.is_empty() && !attachment_id.contains('/')).then_some(attachment_id)
}

fn write_json(stream: &mut TcpStream, status: u16, body: String) -> std::io::Result<()> {
    http::write_response(stream, status, "application/json", body.as_bytes())
}
