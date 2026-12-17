//! dsh backend（D-2 §1.3）：HTTP 任务编排 + WS 下行线程 + 连接/重连
//! 编排 + 审批/问答应答载荷构造。纯编排库——**无 UI 状态**；会话转录
//! 与弹框状态一律归 App 线程的 `DshState`（tui/dsh_events.rs）。三根
//! 工作线程（双 WS 读泵 + HTTP worker）只发 `DshEvent`，conversation
//! 与 DshState 只在 App 线程被碰（§1.3 分工铁律）。
//!
//! 协议语义与 D-1 零漂移（INV-U4）：信封、方法名、载荷形状、respond
//! 通道全部原样；结构性差异五处——① `Create` 可带 `session_id`
//!（只用于新铸或复用仍空白的会话；已有回合的会话由 TUI 直接切换）；
//! ② `run_task` 的调用失败从 D-1 的静默 `None` 改为
//! `Failed(message)`（UI 不再无应答挂起；审计 P2-1 补齐 Restore/
//! Create/History/Models 四处漏网）；③ `Models` 携带宿主原始
//! groups/failures（两级 picker 数据全宿主动态，D-1 的三元组折叠不够）；
//! ④ `Frame`/`LinkDown` 携带连接代际（审计 P2-2：重连后旧 WS 泵的
//! 迟到帧/断线不得污染新流，App 按代际过滤）；⑤ `ReconnectFailed`
//! 独立应答（审计 P1-3：重连失败须可识别，UI 才能重新武装重试）。

use crate::dsh::client::{DshApiError, DshClient};
use crate::dsh::connect::{self, ConnectFailure, OwnedDshHost};
use crate::dsh::files;
use crate::dsh::frames::DshFrame;
use crate::dsh::mux::MuxController;
#[cfg(test)]
use crate::dsh::ws::WsMessage;
use crate::session::event::SessionEvent;
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

/// 每一级只容纳少量完整协议消息。单条 WS 文本已由 `ws` 层限制为
/// 16 MiB；四槽把最坏滞留量固定在每级约 64 MiB，并把背压一直传回
/// socket 读泵。这里宁可让生产者等待，也不能丢协议事件或无限吃内存。
pub(crate) const DSH_QUEUE_CAPACITY: usize = 4;

/// 连接/WS/worker 到 App 转发线程的生产通道。所有生产入口必须走此
/// 构造器，避免某个连接路径悄悄退回无界队列。
pub(crate) fn event_channel() -> (SyncSender<DshEvent>, Receiver<DshEvent>) {
    sync_channel(DSH_QUEUE_CAPACITY)
}

#[cfg(test)]
fn ws_message_channel() -> (SyncSender<WsMessage>, Receiver<WsMessage>) {
    sync_channel(DSH_QUEUE_CAPACITY)
}

/// App 线程外三线程 → App 线程的唯一消息面（D-2 §1.3，四变体定死，
/// 增删语义须上报）。`Frame` 不区分 mux/host 来路——归约按
/// `DshFrame` 变体分发（两路帧词汇不相交）。
pub(crate) enum DshEvent {
    /// WS 下行帧（mux 与 host 两路同形）。`generation` 是发送泵的
    /// 连接代际（审计 P2-2）：App 只接受当前代际的帧，重连后旧泵的
    /// 迟到帧一律作废（重复流不再能造成文本重复）。
    Frame { generation: u64, frame: DshFrame },
    /// HTTP worker 任务应答。
    Reply(TaskReply),
    /// WS 断开（连接期收到 = 初始连接失败，App 按 close_error 处置）。
    /// `generation` 同 `Frame`——旧代际泵的迟到断线不属于新流的断线，
    /// App 按代际过滤（连接期无 downlink，恒 0）。
    LinkDown { generation: u64, reason: String },
    /// 连接/重连成功。字段级修正记档：设计档案 §1.3 只写
    /// `Reconnected(Value)`（新 describe）——重开 WS 与重建 client 都
    /// 需要 port，故携带 `{ port, describe }`；`child` 是本次连接
    /// spawn 的宿主句柄（None = 探测直连，非本进程所有）——DshState
    /// 持有至退出（退出清理拍板 2026-08-23）。变体语义不变。
    Reconnected {
        port: u16,
        describe: Value,
        cookie: Option<String>,
        /// FIX-3/CA-03：进程组句柄（树级清理语义见 connect.rs）。
        child: Option<OwnedDshHost>,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum SessionListTarget {
    Resume {
        current: Option<String>,
        request: uuid::Uuid,
    },
    Palette {
        request: uuid::Uuid,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum CommandCatalogTarget {
    Help,
    Picker(u64),
    Palette(uuid::Uuid),
}

/// The older page belongs to one view and one in-flight read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OlderHistoryRequest {
    pub(crate) id: uuid::Uuid,
    pub(crate) session: String,
    pub(crate) generation: u64,
    pub(crate) before_seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenameRequest {
    pub(crate) id: uuid::Uuid,
    pub(crate) session: String,
    pub(crate) generation: u64,
    pub(crate) dialog_generation: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct ModelScope {
    pub(crate) session: String,
    pub(crate) generation: u64,
}

#[derive(Debug)]
pub(crate) struct SelectedModel {
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) effort: Option<String>,
}

#[derive(Debug)]
pub(crate) struct HistoryPage {
    pub(crate) events: Vec<SessionEvent>,
    pub(crate) first_seq: Option<u64>,
    pub(crate) has_more: bool,
}

/// HTTP 任务（D-1 WorkerTask 十变体原样；`Create` 扩展收养参数；
/// DV-9/S3 增 `AdoptMux`）。
#[derive(Debug)]
pub(crate) enum DshTask {
    Presets {
        generation: u64,
    },
    CreatePreset {
        generation: u64,
        source: Option<String>,
        cwd: String,
        preset: String,
    },
    Organize {
        session: String,
        generation: u64,
        operation: super::workspace::Operation,
    },
    Fork {
        session: String,
        generation: u64,
    },
    SearchSessions {
        generation: u64,
        request: uuid::Uuid,
        query: String,
    },
    ListSessions {
        generation: u64,
        target: SessionListTarget,
    },
    Queue {
        session: String,
        generation: u64,
        request: uuid::Uuid,
        operation: super::queue::Operation,
    },
    PermissionCatalog {
        session: String,
        generation: u64,
        request: u64,
    },
    Commands {
        session: String,
        generation: u64,
        target: CommandCatalogTarget,
    },
    Command {
        session: String,
        generation: u64,
        line: String,
        draft: Option<u64>,
    },
    /// `prefer` = 客户端自记的最后打开会话（拍板 A，2026-08-24）：仍在
    /// 宿主列表（仍存在）则优先恢复它；缺席/已删 → 列表头。
    Restore {
        prefer: Option<String>,
    },
    /// `session_id = Some` 只表示新铸或复用一个仍空白的会话。
    /// 0.2.2-rc.5 对已有 `turn/start` 的 id 会另铸空白会话。
    Create {
        session_id: Option<String>,
        cwd: Option<String>,
    },
    History {
        session: String,
    },
    OlderHistory(OlderHistoryRequest),
    CatchUpHistory {
        session: String,
        generation: u64,
        after: u64,
    },
    Models(ModelScope),
    /// 宿主全局模型目录，用于解析标题栏展示名。
    ModelNames,
    Select {
        scope: ModelScope,
        provider: String,
        model: String,
        /// reasoningEffort（档位接入 2026-08-23）：Some → 随 selectModel
        /// 携带；None = 不带（宿主 adapter 默认）。
        effort: Option<String>,
    },
    Rename {
        request: RenameRequest,
        title: String,
    },
    AnswerContinued {
        target: super::questions::ReplyTarget,
        answers: Vec<Value>,
    },
    Respond {
        rpc_id: String,
        result: Value,
    },
    DelegateInteraction {
        rpc_id: String,
    },
    /// DV-9/S3：App 开完 mux 连接后把控制器移交 worker（History 的
    /// follow 切换与 Respond 的 clientId 都在 worker 侧消费）。
    AdoptMux {
        controller: MuxController,
    },
    Reconnect,
}

/// 任务应答。`Reconnected` 经 worker 循环改发 `DshEvent::Reconnected`
/// （与初始连接线程同一条 App 侧处理路径）。
#[derive(Debug)]
pub(crate) enum TaskReply {
    Renamed {
        request: RenameRequest,
        result: Result<(), DshApiError>,
    },
    ContinuedAnswered {
        target: super::questions::ReplyTarget,
        result: Result<bool, DshApiError>,
    },
    CatchUpHistory {
        session: String,
        generation: u64,
        result: Result<HistoryPage, String>,
    },
    Cancelled {
        session: String,
        generation: u64,
        request: uuid::Uuid,
        result: Result<(), DshApiError>,
    },
    Presets {
        generation: u64,
        result: Result<Vec<super::presets::Preset>, DshApiError>,
    },
    PresetCreated {
        generation: u64,
        source: Option<String>,
        result: Result<String, DshApiError>,
    },
    Account {
        generation: u64,
        request: u64,
        result: Result<super::account::Reply, DshApiError>,
    },
    SkillPreview {
        session: String,
        generation: u64,
        skill: String,
        picker: u64,
        result: Result<super::commands::SkillPreview, DshApiError>,
    },
    PluginManager {
        generation: u64,
        request: u64,
        cancellation: bool,
        result: Result<super::plugins::Reply, DshApiError>,
    },
    Schedule {
        generation: u64,
        request: u64,
        result: Result<super::schedule::Reply, DshApiError>,
    },
    JobKilled {
        generation: u64,
        session: String,
        roster: String,
        result: Result<super::jobs::KillOutcome, DshApiError>,
    },
    Mcp {
        generation: u64,
        request: u64,
        result: Result<super::mcp::Reply, DshApiError>,
    },
    Settings {
        generation: u64,
        request: u64,
        result: Result<super::settings::Reply, DshApiError>,
    },
    Subagent {
        session: String,
        generation: u64,
        request: String,
        result: Result<super::subagents::Reply, DshApiError>,
    },
    Changes {
        session: String,
        generation: u64,
        request: String,
        result: Result<super::changes::Reply, DshApiError>,
    },
    Organized {
        generation: u64,
        result: Result<(), DshApiError>,
    },
    Forked {
        source: String,
        generation: u64,
        result: Result<String, DshApiError>,
    },
    SessionSearch {
        generation: u64,
        request: uuid::Uuid,
        result: Result<files::SearchResults, DshApiError>,
    },
    SessionList {
        generation: u64,
        target: SessionListTarget,
        result: Result<Vec<files::DshSessionRow>, DshApiError>,
    },
    Queue {
        session: String,
        generation: u64,
        request: uuid::Uuid,
        operation: super::queue::Operation,
        result: Result<(), DshApiError>,
    },
    FileReferences {
        generation: u64,
        session: String,
        seq: u64,
        result: super::references::Matches,
    },
    PermissionCatalog {
        session: String,
        generation: u64,
        request: u64,
        result: Result<super::commands::PermissionCatalog, DshApiError>,
    },
    Commands {
        session: String,
        generation: u64,
        target: CommandCatalogTarget,
        result: Result<super::commands::Catalog, DshApiError>,
    },
    Command {
        session: String,
        generation: u64,
        line: String,
        draft: Option<u64>,
        result: Result<super::commands::Submission, DshApiError>,
    },
    Restored {
        session: Option<String>,
        /// 选中会话的 workspace（session.list 条目的 cwd passthrough；
        /// None = 未记录/无会话，UI 回落 describe.cwd）。
        cwd: Option<String>,
    },
    History {
        session: String,
        events: Vec<SessionEvent>,
        first_seq: Option<u64>,
        has_more: bool,
    },
    OlderHistory {
        request: OlderHistoryRequest,
        result: Result<HistoryPage, String>,
    },
    Status(String),
    Created(String),
    /// 宿主模型目录原始应答。
    Models {
        scope: ModelScope,
        result: Result<Value, DshApiError>,
    },
    /// 同一应答的 prime 形态（`DshTask::ModelNames`）：UI 只折名字
    /// 索引，不开 picker——与用户 `/model` 的
    /// `Models` 应答区分开。
    ModelNames(Value),
    /// selectModel 成功（携带所选，供 model_label 刷新——修 D-1 只
    /// flash 不刷新的缺陷）。effort 是宿主解析后的落定档位
    /// （`selected.reasoningEffort`，可能与请求值不同）。
    Selected {
        scope: ModelScope,
        result: Result<SelectedModel, DshApiError>,
    },
    Failed(String),
    /// 重连尝试失败（审计 P1-3）：独立于 `Failed`——UI 须凭它复位
    /// 单飞守卫并重新排程，普通 `Failed` 只 flash。混用会让
    /// `reconnecting` 永真，自动重连一次失败后永久停摆。
    ReconnectFailed(String),
    GatewayProbeFailed {
        port: u16,
        status: Option<u16>,
    },
    Reconnected {
        port: u16,
        describe: Value,

        cookie: Option<String>,
        child: Option<OwnedDshHost>,
    },
}

/// 初始连接线程：`ensure_online`（探测 → spawn → 就绪轮询）→
/// `Reconnected`；失败以 `LinkDown` 报告（App 连接期收到即退出）。
pub(crate) fn spawn_connect(preferred_port: u16, events: SyncSender<DshEvent>) {
    std::thread::spawn(move || {
        let home = files::dsh_home();
        match connect::ensure_native_online(preferred_port, "dsh", home.as_deref()) {
            Ok(online) => {
                let _ = deliver_reconnected(
                    &events,
                    online.port,
                    online.describe,
                    online.cookie,
                    online.child,
                );
            }
            Err(ConnectFailure::NotInstalled) => {
                let _ = events.send(DshEvent::LinkDown {
                    generation: 0,
                    reason: "dsh is not installed (no dsh executable and no ~/.dsh)".into(),
                });
            }
            Err(ConnectFailure::GatewayProbe { port, status }) => {
                let _ = events.send(DshEvent::Reply(TaskReply::GatewayProbeFailed {
                    port,
                    status,
                }));
            }
            Err(ConnectFailure::Failed(message)) => {
                let _ = events.send(DshEvent::LinkDown {
                    generation: 0,
                    reason: message,
                });
            }
        }
    });
}

/// HTTP worker 线程：拥有自己的 `DshClient`/port 副本（重连时原地
/// 替换）。任务串行执行；`Reconnected` 应答改发 `DshEvent`。
pub(crate) fn spawn_worker(
    client: DshClient,
    port: u16,
    tasks: Receiver<DshTask>,
    events: SyncSender<DshEvent>,
) {
    std::thread::spawn(move || {
        let mut client = client;
        let mut port = port;
        // DV-9/S3：Typert mux 控制器（AdoptMux 移交）。
        let mut mux: Option<MuxController> = None;
        while let Ok(task) = tasks.recv() {
            if matches!(task, DshTask::AdoptMux { .. }) {
                if let DshTask::AdoptMux { controller } = task {
                    mux = Some(controller);
                }
                continue;
            }
            let reply = run_task(&task, &mut client, &mut port, mux.as_ref());
            let delivered = match reply {
                Some(TaskReply::Reconnected {
                    port,
                    describe,

                    cookie,
                    child,
                }) => deliver_reconnected(&events, port, describe, cookie, child),
                Some(reply) => events.send(DshEvent::Reply(reply)).is_ok(),
                None => true,
            };
            if !delivered {
                return;
            }
        }
    });
}

/// 初连与重连共享的所有权交接点。发送失败时 `SendError` 持有的
/// `OwnedDshHost` 随即 Drop；发送成功但 App 先退出时，接收队列中的
/// 事件被 Drop。两条路径都不会留下宿主树。
fn deliver_reconnected(
    events: &SyncSender<DshEvent>,
    port: u16,
    describe: Value,

    cookie: Option<String>,
    child: Option<OwnedDshHost>,
) -> bool {
    events
        .send(DshEvent::Reconnected {
            port,
            describe,

            cookie,
            child,
        })
        .is_ok()
}

// ---- 应答载荷构造（纯函数，钉靶形状逐字） ----

/// selectModel 载荷（档位接入 2026-08-23）：`reasoningEffort` 只在
/// Some 时携带——缺席 = 交给宿主 adapter 默认（api-proxy.ts:2203 的
/// 可选语义同款）。
pub(crate) fn select_model_payload(
    session: &str,
    provider: &str,
    model: &str,
    effort: Option<&str>,
) -> Value {
    let mut payload = json!({"sessionId": session, "provider": provider, "model": model});
    if let Some(effort) = effort {
        payload["reasoningEffort"] = json!(effort);
    }
    payload
}

fn selected_effort(value: &Value) -> Option<String> {
    value
        .get("selected")
        .and_then(|selected| selected.get("reasoningEffort"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// 审批应答：`{sessionId, approvalId, outcome}`（outcome ∈
/// allowed-once | rejected——api-proxy respond 的 approvalResponsePayload）。
pub(crate) fn approval_response(session_id: &str, approval_id: &str, outcome: &str) -> Value {
    json!({
        "sessionId": session_id,
        "approvalId": approval_id,
        "outcome": outcome,
    })
}

/// 问答全量应答：`{sessionId, answer: {answers: [...]}}`。
pub(crate) fn question_answer_response(session_id: &str, answers: Vec<Value>) -> Value {
    json!({
        "sessionId": session_id,
        "answer": {"answers": answers},
    })
}

pub(crate) fn question_cancelled_response() -> Value {
    json!({"kind": "rejected", "error": {
        "name": "UserQuestionError",
        "code": "ASK_CANCELLED",
        "message": "the user cancelled ask_user_question",
    }})
}

/// 单题答案条目：选中标签 `{id, selected: [labels]}` / 自由输入
/// `{id, selected: [], custom: text}`。
pub(crate) fn question_answer_entry(
    id: &Value,
    selected: Vec<String>,
    custom: Option<String>,
) -> Value {
    match custom {
        Some(custom) => json!({"id": id, "selected": selected, "custom": custom}),
        None => json!({"id": id, "selected": selected}),
    }
}

pub(crate) fn run_task(
    task: &DshTask,
    client: &mut DshClient,
    port: &mut u16,
    mux: Option<&MuxController>,
) -> Option<TaskReply> {
    // 重连是特殊路径：可能 spawn，阻塞到就绪，随后本线程换 client，
    // App 侧收到 Reconnected 后重开 WS。失败走独立的 ReconnectFailed
    //（审计 P1-3：UI 凭它重新武装自动重试）。
    if matches!(task, DshTask::Reconnect) {
        let home = files::dsh_home();
        return match connect::ensure_native_online(*port, "dsh", home.as_deref()) {
            Ok(online) => {
                *port = online.port;
                let cookie = online.cookie.clone();
                let mut next = DshClient::new(online.port);
                if let Some(cookie) = &cookie {
                    next = next.with_cookie(cookie);
                }
                *client = next;
                Some(TaskReply::Reconnected {
                    port: online.port,
                    describe: online.describe,

                    cookie,
                    child: online.child,
                })
            }
            Err(ConnectFailure::GatewayProbe { port, status }) => {
                Some(TaskReply::GatewayProbeFailed { port, status })
            }
            Err(ConnectFailure::Failed(message)) => Some(TaskReply::ReconnectFailed(message)),
            Err(ConnectFailure::NotInstalled) => Some(TaskReply::ReconnectFailed(
                "dsh is not installed".to_owned(),
            )),
        };
    }
    if let DshTask::CatchUpHistory {
        session,
        generation,
        after,
    } = task
    {
        return Some(TaskReply::CatchUpHistory {
            session: session.clone(),
            generation: *generation,
            result: read_catch_up_history(client, mux, session, *after),
        });
    }
    native_task(task, client).or_else(|| session_task(task, client, mux))
}

fn native_task(task: &DshTask, client: &DshClient) -> Option<TaskReply> {
    preset_task(task, client).or_else(|| native_session_task(task, client))
}

fn preset_task(task: &DshTask, client: &DshClient) -> Option<TaskReply> {
    if let DshTask::Presets { generation } = task {
        return Some(TaskReply::Presets {
            generation: *generation,
            result: super::presets::list(client),
        });
    }
    if let DshTask::CreatePreset {
        generation,
        source,
        cwd,
        preset,
    } = task
    {
        return Some(TaskReply::PresetCreated {
            generation: *generation,
            source: source.clone(),
            result: super::presets::create(client, cwd, preset),
        });
    }
    None
}

fn native_session_task(task: &DshTask, client: &DshClient) -> Option<TaskReply> {
    match task {
        DshTask::Organize {
            session,
            generation,
            operation,
        } => Some(TaskReply::Organized {
            generation: *generation,
            result: operation.execute(client, session),
        }),
        DshTask::Fork {
            session,
            generation,
        } => Some(TaskReply::Forked {
            source: session.clone(),
            generation: *generation,
            result: files::fork_session(client, session),
        }),
        DshTask::SearchSessions {
            generation,
            request,
            query,
        } => Some(TaskReply::SessionSearch {
            generation: *generation,
            request: *request,
            result: files::search_sessions(client, query),
        }),
        DshTask::ListSessions { generation, target } => Some(TaskReply::SessionList {
            generation: *generation,
            target: target.clone(),
            result: files::list_sessions(client),
        }),
        DshTask::Queue {
            session,
            generation,
            request,
            operation,
        } => Some(TaskReply::Queue {
            session: session.clone(),
            generation: *generation,
            request: *request,
            result: operation.execute(client, session),
            operation: operation.clone(),
        }),
        DshTask::PermissionCatalog {
            session,
            generation,
            request,
        } => Some(TaskReply::PermissionCatalog {
            session: session.clone(),
            generation: *generation,
            request: *request,
            result: super::commands::PermissionCatalog::read(client),
        }),
        DshTask::Commands {
            session,
            generation,
            target,
        } => Some(TaskReply::Commands {
            session: session.clone(),
            generation: *generation,
            target: *target,
            result: super::commands::Catalog::read(client, session),
        }),
        DshTask::Command {
            session,
            generation,
            line,
            draft,
        } => Some(TaskReply::Command {
            session: session.clone(),
            generation: *generation,
            line: line.clone(),
            draft: *draft,
            result: super::commands::submit(client, session, line),
        }),
        _ => None,
    }
}

fn session_task(
    task: &DshTask,
    client: &DshClient,
    mux: Option<&MuxController>,
) -> Option<TaskReply> {
    match task {
        DshTask::Restore { prefer } => {
            let list = match client.call("session/list", json!({"_request": {}})) {
                Ok(value) => value,
                Err(error) => return Some(TaskReply::Failed(error.to_string())),
            };
            // 选择序（拍板 A，2026-08-24）：客户端自记的最后会话优先
            //（命中 = 仍存在于宿主列表；web 端 localStorage 记忆的
            // CLAT 同款）；缺席/已删回落**列表头**——列表本身已按
            // updatedAt newest-first 排序（最近创建/提示过的会话），
            // 不做 blank 跳过（原「跳过 blank」会在 web 切到新开的空
            // 会话后落到旧的非空会话）。选中条目的 sessionId + cwd
            // 一并带回（cwd 是会话 workspace 的 passthrough——客户端
            // 显示用；缺席 = 未记录，调用方回落 describe.cwd）。
            let items = list.get("items").and_then(Value::as_array);
            let chosen = items.and_then(|items| {
                prefer.as_deref().and_then(|id| {
                    items
                        .iter()
                        .find(|item| item.get("sessionId").and_then(Value::as_str) == Some(id))
                })
            });
            let restored = chosen
                .or_else(|| items.and_then(|items| items.first()))
                .map(|item| {
                    (
                        item.get("sessionId")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        item.get("cwd").and_then(Value::as_str).map(str::to_owned),
                    )
                });
            match restored {
                Some((session, cwd)) => Some(TaskReply::Restored { session, cwd }),
                None => Some(TaskReply::Restored {
                    session: None,
                    cwd: None,
                }),
            }
        }
        DshTask::Create { session_id, cwd } => {
            let mut payload = serde_json::Map::new();
            if let Some(session_id) = session_id {
                payload.insert("sessionId".into(), json!(session_id));
            }
            if let Some(cwd) = cwd {
                payload.insert("cwd".into(), json!(cwd));
            }
            let value = match client.call("session/create", json!({"request": payload})) {
                Ok(value) => value,
                Err(error) => return Some(TaskReply::Failed(error.to_string())),
            };
            let Some(session) = value
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                return Some(TaskReply::Failed(
                    "session/create reply lacks sessionId".to_owned(),
                ));
            };
            Some(TaskReply::Created(session))
        }
        DshTask::History { session } => {
            // page 的 throughSeq 是 follow 的真实持久游标；-1 是空
            // 前缀，不是“最新”。只取尾部 50 条；更早页由 TUI 上翻
            // 显式请求，不能在 worker 内急切循环到会话起点。
            Some(match read_typert_history_page(client, mux, session, None) {
                Ok(page) => TaskReply::History {
                    session: session.clone(),
                    events: page.events,
                    first_seq: page.first_seq,
                    has_more: page.has_more,
                },
                Err(error) => TaskReply::Failed(error),
            })
        }
        DshTask::OlderHistory(request) => Some(TaskReply::OlderHistory {
            request: request.clone(),
            result: read_typert_history_page(
                client,
                mux,
                &request.session,
                Some(request.before_seq),
            ),
        }),
        DshTask::Models(_) | DshTask::ModelNames | DshTask::Select { .. } => {
            model_task(task, client)
        }
        DshTask::Rename { request, title } => Some(TaskReply::Renamed {
            request: request.clone(),
            result: rename_session(client, &request.session, title),
        }),
        DshTask::AnswerContinued { target, answers } => Some(TaskReply::ContinuedAnswered {
            target: target.clone(),
            result: super::questions::answer(client, target, answers),
        }),
        DshTask::Respond { rpc_id, result } => respond(client, mux, rpc_id, result),
        DshTask::DelegateInteraction { rpc_id } => {
            send_event_result(client, mux, rpc_id, json!({"kind": "next"}))
                .err()
                .map(TaskReply::Failed)
        }
        DshTask::AdoptMux { .. } => unreachable!("intercepted by the worker loop"),
        _ => unreachable!("handled by native task or reconnect"),
    }
}

fn model_task(task: &DshTask, client: &DshClient) -> Option<TaskReply> {
    match task {
        DshTask::Models(scope) => Some(TaskReply::Models {
            scope: scope.clone(),
            result: request_model_catalog(client),
        }),
        DshTask::ModelNames => {
            // prime 形态：同一调用；失败降 Status（装饰性获取——名字
            // 缺席只是标签回落裸 id，不配触发 Failed 的 fail-soft/装载
            // 中止路径，也不打扰用户）。
            Some(match request_model_catalog(client) {
                Ok(value) => TaskReply::ModelNames(value),
                Err(error) => TaskReply::Status(format!("model names unavailable ({error})")),
            })
        }
        DshTask::Select {
            scope,
            provider,
            model,
            effort,
        } => {
            let payload = select_model_payload(&scope.session, provider, model, effort.as_deref());
            let (provider, model) = (provider.clone(), model.clone());
            let result = client
                .call("session/selectModel", json!({"request": payload}))
                .map(|value| SelectedModel {
                    provider,
                    model,
                    effort: selected_effort(&value),
                });
            Some(TaskReply::Selected {
                scope: scope.clone(),
                result,
            })
        }
        _ => unreachable!("not a DSH model task"),
    }
}

fn respond(
    client: &DshClient,
    mux: Option<&MuxController>,
    rpc_id: &str,
    result: &Value,
) -> Option<TaskReply> {
    // A late reply can receive the same transport receipt as the winning reply.
    typert_interaction_outcome(result)
        .and_then(|outcome| send_event_result(client, mux, rpc_id, outcome))
        .err()
        .map(TaskReply::Failed)
}

fn typert_interaction_outcome(result: &Value) -> Result<Value, String> {
    if result["kind"] == "rejected" {
        return Ok(result.clone());
    }
    result
        .get("outcome")
        .or_else(|| result.get("answer"))
        .map(|value| json!({"kind": "result", "value": value}))
        .ok_or_else(|| "DSH interaction reply has no outcome".to_owned())
}

fn send_event_result(
    client: &DshClient,
    mux: Option<&MuxController>,
    rpc_id: &str,
    outcome: Value,
) -> Result<(), String> {
    let controller = mux.ok_or("answers need the mux controller (AdoptMux missing)")?;
    let client_id = controller
        .client_id
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
        .ok_or("the host event stream is not ready yet (no clientId)")?;
    client
        .call(
            "$events/result",
            json!({"clientId": client_id, "eventId": rpc_id, "outcome": outcome}),
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn request_model_catalog(client: &DshClient) -> Result<Value, DshApiError> {
    // DSH 0.3 moved the catalog out of session. Only a missing route
    // warrants a second request to the 0.2 endpoint.
    match client.call("models/catalog", json!({})) {
        Err(error) if error.code == "http-404" => client.call("session/modelCatalog", json!({})),
        result => result,
    }
}

fn read_typert_history_page(
    client: &DshClient,
    mux: Option<&MuxController>,
    session: &str,
    before_seq: Option<u64>,
) -> Result<HistoryPage, String> {
    let through_seq = mux
        .ok_or("typert history needs the mux controller (AdoptMux missing)")?
        .history_cursor(session)?;
    read_history_at(client, session, through_seq, before_seq)
}

fn read_catch_up_history(
    client: &DshClient,
    mux: Option<&MuxController>,
    session: &str,
    after: u64,
) -> Result<HistoryPage, String> {
    let cut = mux
        .ok_or("catch-up requires a DSH follow cursor")?
        .history_cursor(session)?;
    let cut = u64::try_from(cut).map_err(|_| "catch-up cursor is empty")?;
    collect_history_gap(after, cut, |before| {
        read_history_at(client, session, cut as i64, before)
    })
}

fn collect_history_gap(
    after: u64,
    through: u64,
    mut read: impl FnMut(Option<u64>) -> Result<HistoryPage, String>,
) -> Result<HistoryPage, String> {
    let mut pages = Vec::new();
    let mut before = None;
    let mut expected_end = through;
    while expected_end > after {
        let page = read(before)?;
        let first = page.first_seq.ok_or("empty DSH catch-up page")?;
        if page.events.last().map(|event| event.seq) != Some(expected_end)
            || page
                .events
                .windows(2)
                .any(|pair| pair[0].seq.checked_add(1) != Some(pair[1].seq))
        {
            return Err("DSH catch-up page has missing events".into());
        }
        let end_of_gap = first <= after + 1;
        if !end_of_gap && !page.has_more {
            return Err("DSH history no longer covers the previous cursor".into());
        }
        let events = page
            .events
            .into_iter()
            .filter(|event| event.seq > after)
            .collect::<Vec<_>>();
        pages.push(events);
        if end_of_gap {
            break;
        }
        before = Some(first);
        expected_end = first - 1;
    }
    let events: Vec<_> = pages.into_iter().rev().flatten().collect();
    Ok(HistoryPage {
        first_seq: events.first().map(|event| event.seq),
        events,
        has_more: false,
    })
}

fn read_history_at(
    client: &DshClient,
    session: &str,
    through_seq: i64,
    before_seq: Option<u64>,
) -> Result<HistoryPage, String> {
    let mut request = json!({
        "address": {"kind": "session", "sessionId": session},
        "throughSeq": through_seq,
        "maxMessages": 50,
    });
    if let Some(before) = before_seq {
        request["beforeSeq"] = json!(before);
    }
    let value = client
        .call("session/events", json!({"request": request}))
        .map_err(|error| error.to_string())?;
    let records = value["records"]
        .as_array()
        .ok_or("session/events reply lacks records")?;
    let has_more = value["hasMore"]
        .as_bool()
        .ok_or("session/events reply lacks hasMore")?;
    let mut events = Vec::with_capacity(records.len());
    for record in records {
        let mut event_value = record.get("event").cloned().unwrap_or(Value::Null);
        crate::dsh::frames::canonicalize_wire_event(&mut event_value);
        let event = serde_json::from_value::<SessionEvent>(event_value)
            .map_err(|error| format!("invalid history event: {error}"))?;
        if i64::try_from(event.seq).map_or(true, |seq| seq > through_seq)
            || before_seq.is_some_and(|before| event.seq >= before)
        {
            return Err("session/events returned an event outside the requested cut".into());
        }
        events.push(event);
    }
    events.sort_by_key(|event| event.seq);
    let first_seq = events.first().map(|event| event.seq);
    if has_more && first_seq.is_none_or(|seq| seq == 0) {
        return Err("session/events hasMore without backwards progress".into());
    }
    Ok(HistoryPage {
        events,
        first_seq,
        has_more,
    })
}

pub(crate) fn cancel_session(client: &DshClient, session: &str) -> Result<(), DshApiError> {
    let result = client.call("session/cancel", json!({"request": {"sessionId": session}}))?;
    if result["accepted"] == true {
        Ok(())
    } else {
        Err(DshApiError {
            code: "protocol".into(),
            message: "session/cancel reply did not confirm acceptance".into(),
        })
    }
}

fn rename_session(client: &DshClient, session: &str, title: &str) -> Result<(), DshApiError> {
    let result = client.call(
        "session/rename",
        json!({"request": {
            "sessionId": session, "title": title
        }}),
    )?;
    if result["title"].as_str().is_some() && result["seq"].as_u64().is_some() {
        Ok(())
    } else {
        Err(DshApiError {
            code: "protocol".into(),
            message: "session/rename reply lacks the title or event sequence".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RA-02 判别腿：两个生产队列分别由生产构造器创建，填满后必须
    /// 明确返回 Full。删掉任一 `sync_channel` 都会让对应腿不再成立。
    #[test]
    fn both_dsh_transport_queues_apply_backpressure() {
        use std::sync::mpsc::TrySendError;

        let (ws_tx, _ws_rx) = ws_message_channel();
        for index in 0..DSH_QUEUE_CAPACITY {
            assert!(
                ws_tx.try_send(WsMessage::Text(index.to_string())).is_ok(),
                "WS queue slot {index}"
            );
        }
        assert!(matches!(
            ws_tx.try_send(WsMessage::Text("overflow".into())),
            Err(TrySendError::Full(_))
        ));

        let (event_tx, _event_rx) = event_channel();
        for index in 0..DSH_QUEUE_CAPACITY {
            assert!(
                event_tx
                    .try_send(DshEvent::LinkDown {
                        generation: index as u64,
                        reason: "fill".into(),
                    })
                    .is_ok(),
                "event queue slot {index}"
            );
        }
        assert!(matches!(
            event_tx.try_send(DshEvent::LinkDown {
                generation: u64::MAX,
                reason: "overflow".into(),
            }),
            Err(TrySendError::Full(_))
        ));
    }

    /// RA-03：初连和重连共用 `deliver_reconnected`。接收端已经离开时，
    /// 发送失败所携带的所有权守卫必须同步带走刚 spawn 的宿主。
    #[cfg(unix)]
    #[test]
    fn failed_reconnected_delivery_drops_the_owned_host() {
        let child = OwnedDshHost::spawn(std::process::Command::new("sleep").arg("60"))
            .expect("sleeper spawns");
        let pid = child.id();
        let (events, receiver) = event_channel();
        drop(receiver);
        assert!(!deliver_reconnected(
            &events,
            3080,
            json!({}),
            None,
            Some(child),
        ));
        assert!(
            !process_alive(pid),
            "failed delivery must not leak the host"
        );
    }

    /// RA-03：发送成功不等于已被 App 收养。事件仍在队列中时 App 退出，
    /// Receiver::drop 必须经守卫清掉 leader 与忽略 TERM 的后代。
    #[cfg(unix)]
    #[test]
    fn queued_reconnected_event_owns_and_cleans_the_whole_tree() {
        use std::os::unix::fs::PermissionsExt as _;

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let pidfile = std::env::temp_dir().join(format!("clat-queued-dsh-{stamp}.pid"));
        let script = std::env::temp_dir().join(format!("clat-queued-dsh-{stamp}.sh"));
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n(trap '' TERM; exec sleep 60) &\necho $! > \"{pidfile}\"\nsleep 60\n",
                pidfile = pidfile.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let child =
            OwnedDshHost::spawn(&mut std::process::Command::new(&script)).expect("tree spawns");
        let leader = child.id();
        let mut descendant = None;
        for _ in 0..100 {
            if let Ok(text) = std::fs::read_to_string(&pidfile)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                descendant = Some(pid);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let descendant = descendant.expect("descendant pid recorded");

        let (events, receiver) = event_channel();
        assert!(deliver_reconnected(
            &events,
            3080,
            json!({}),
            None,
            Some(child),
        ));
        drop(receiver);
        assert!(!process_alive(leader), "queued owner cleans the leader");
        assert!(
            !process_alive(descendant),
            "queued owner cleans the descendant"
        );
        std::fs::remove_file(&script).ok();
        std::fs::remove_file(&pidfile).ok();
    }

    #[cfg(unix)]
    fn process_alive(pid: u32) -> bool {
        std::process::Command::new("ps")
            .arg("-p")
            .arg(pid.to_string())
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    /// 载荷形状逐字钉靶：approval 应答字段与 outcome 词汇。
    #[test]
    fn approval_response_payload_matches_the_pinned_shape() {
        let allowed = approval_response("s-1", "a-9", "allowed-once");
        assert_eq!(
            allowed,
            json!({"sessionId": "s-1", "approvalId": "a-9", "outcome": "allowed-once"})
        );
        let rejected = approval_response("s-1", "a-9", "rejected");
        assert_eq!(rejected["outcome"], json!("rejected"));
    }

    /// 问答答案条目：选中与自由输入两形态；全量应答包 answers 数组。
    #[test]
    fn question_payloads_match_the_pinned_shapes() {
        let id = json!("q-1");
        let selected = question_answer_entry(&id, vec!["Alpha".into()], None);
        assert_eq!(selected, json!({"id": "q-1", "selected": ["Alpha"]}));
        let custom = question_answer_entry(&id, Vec::new(), Some("free text".into()));
        assert_eq!(
            custom,
            json!({"id": "q-1", "selected": [], "custom": "free text"})
        );
        let full = question_answer_response("s-1", vec![selected, custom]);
        assert_eq!(full["sessionId"], json!("s-1"));
        assert_eq!(full["answer"]["answers"].as_array().map(Vec::len), Some(2));
    }

    /// 取消信封：client-response-error + code cancelled（宿主
    /// claimQuestion 按 result.error.code 分支）。
    #[test]
    fn typert_question_cancel_rejects_instead_of_returning_an_answer() {
        let outcome = typert_interaction_outcome(&question_cancelled_response()).unwrap();
        assert_eq!(outcome["kind"], "rejected");
        assert_eq!(outcome["error"]["name"], "UserQuestionError");
        assert_eq!(outcome["error"]["code"], "ASK_CANCELLED");
        assert!(outcome.get("value").is_none());
        let answer = json!({"answers":[{"id":"q", "selected":["A"]}]});
        let result = typert_interaction_outcome(&json!({"answer":answer})).unwrap();
        assert_eq!(result, json!({"kind":"result", "value":answer}));
    }

    /// 档位接入判别：selectModel 载荷按需携带 reasoningEffort（缺席
    /// 不造字段——宿主 adapter 默认语义）；应答档位取
    /// selected.reasoningEffort（宿主解析后的权威值）。
    #[test]
    fn select_model_payload_carries_effort_only_when_present() {
        let without = select_model_payload("s-1", "deepseek", "m-1", None);
        assert_eq!(
            without,
            json!({"sessionId": "s-1", "provider": "deepseek", "model": "m-1"})
        );
        let with = select_model_payload("s-1", "deepseek", "m-1", Some("high"));
        assert_eq!(with["reasoningEffort"], json!("high"));
        assert_eq!(selected_effort(&json!({"selected": {"provider": "deepseek", "model": "m-1", "reasoningEffort": "max"}})).as_deref(), Some("max"));
        assert_eq!(
            selected_effort(&json!({"selected": {"provider": "deepseek", "model": "m-1"}})),
            None
        );
    }

    /// 录制式 Typert 假宿主：`POST /api/<endpoint>` 信封往返 + 方法/
    /// 载荷记录。与 client.rs 的 mini host 同款手写 TcpListener 模式。
    struct TypertHost {
        port: u16,
        requests: std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>,
    }

    impl TypertHost {
        fn spawn() -> Self {
            Self::with_catalog_status(200)
        }

        fn with_catalog_status(status: u16) -> Self {
            use std::io::{Read as _, Write as _};
            use std::net::TcpListener;
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind typert host");
            let port = listener.local_addr().expect("addr").port();
            let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = std::sync::Arc::clone(&requests);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let seen = std::sync::Arc::clone(&seen);
                    std::thread::spawn(move || {
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 4096];
                        loop {
                            let text = String::from_utf8_lossy(&buffer).into_owned();
                            if let Some(header_end) = text.find("\r\n\r\n") {
                                let body_have = buffer.len() - header_end - 4;
                                let want = text
                                    .lines()
                                    .find_map(|line| {
                                        let lowered = line.to_ascii_lowercase();
                                        lowered
                                            .strip_prefix("content-length:")
                                            .and_then(|v| v.trim().parse::<usize>().ok())
                                    })
                                    .unwrap_or(0);
                                if body_have >= want {
                                    break;
                                }
                            }
                            match stream.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                            }
                            if buffer.len() > 65536 {
                                break;
                            }
                        }
                        let text = String::from_utf8_lossy(&buffer).into_owned();
                        let endpoint = text
                            .lines()
                            .next()
                            .and_then(|request_line| request_line.split(' ').nth(1))
                            .unwrap_or_default()
                            .trim_start_matches("/api/")
                            .to_owned();
                        let body = text
                            .split_once("\r\n\r\n")
                            .map(|(_, body)| body)
                            .unwrap_or_default();
                        let envelope: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                        let payload = envelope.get("payload").cloned().unwrap_or(Value::Null);
                        let rpc_id = envelope
                            .get("rpcId")
                            .and_then(Value::as_str)
                            .unwrap_or("x")
                            .to_owned();
                        seen.lock()
                            .expect("requests")
                            .push((endpoint.clone(), payload.clone()));
                        if endpoint == "models/catalog" && status != 200 {
                            write!(
                                stream,
                                "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\n\r\n"
                            )
                            .unwrap();
                            return;
                        }
                        let value: Value = match endpoint.as_str() {
                            "session/list" => json!({"items": []}),
                            "commands/execute" => Value::Null,
                            "skills/list" => {
                                json!({"skills": [{"name": "fixture-skill", "description": "Fixture skill"}]})
                            }
                            "models/catalog" | "session/modelCatalog"
                                if status == 404 || endpoint == "models/catalog" =>
                            {
                                json!({
                                    "default": {"provider": "p", "model": "m", "reasoningEffort": "high"},
                                    "routableProviders": ["p"],
                                    "groups": [{"id": "p", "name": "P", "models": [{"id": "m", "name": "M"}]}],
                                    "failures": []
                                })
                            }
                            "session/create" => json!({"sessionId": "s-new"}),
                            "session/rename" => json!({"title": "t", "seq": 8}),
                            "session/selectModel" => json!({"selected": {
                                "provider": "p", "model": "m", "reasoningEffort": "max"
                            }}),
                            _ => json!({"accepted": true}),
                        };
                        let reply = json!({
                            "type": "server-response",
                            "rpcId": rpc_id,
                            "result": {"ok": true, "value": value}
                        });
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                            reply.to_string().len(),
                            reply
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    });
                }
            });
            Self { port, requests }
        }

        fn client(&self) -> DshClient {
            DshClient::new(self.port)
        }

        fn methods(&self) -> Vec<String> {
            self.requests
                .lock()
                .expect("requests")
                .iter()
                .map(|(method, _)| method.clone())
                .collect()
        }

        fn payload_of(&self, method: &str) -> Value {
            self.requests
                .lock()
                .expect("requests")
                .iter()
                .find(|(seen, _)| seen == method)
                .map(|(_, payload)| payload.clone())
                .expect("method was called")
        }
    }

    #[test]
    fn unhandled_host_command_is_not_submitted_as_a_prompt() {
        let host = TypertHost::spawn();
        let outcome =
            crate::dsh::commands::submit(&host.client(), "fixture-session", "/fixture-skill")
                .expect("unhandled command has a successful transport receipt");
        assert!(matches!(outcome, crate::dsh::commands::Submission::Unknown));
        assert_eq!(host.methods(), ["commands/execute"]);
        assert_eq!(
            host.payload_of("commands/execute")["args"]["line"],
            "/fixture-skill"
        );
    }

    #[test]
    fn model_catalog_uses_the_legacy_route_only_for_missing_endpoints() {
        let host = TypertHost::with_catalog_status(404);
        let catalog = request_model_catalog(&host.client()).unwrap();
        assert_eq!(catalog["default"]["model"], "m");
        assert_eq!(host.methods(), ["models/catalog", "session/modelCatalog"]);
        for status in [401, 403, 500] {
            let host = TypertHost::with_catalog_status(status);
            let error = request_model_catalog(&host.client()).unwrap_err();
            assert_eq!(error.code, format!("http-{status}"));
            assert_eq!(host.methods(), ["models/catalog"]);
        }
    }

    #[test]
    fn model_picker_and_name_lookup_share_the_host_catalog() {
        let host = TypertHost::spawn();
        let mut port = host.port;
        let mut client = host.client();
        let models = run_task(
            &DshTask::Models(ModelScope {
                session: "fixture-session".into(),
                generation: 1,
            }),
            &mut client,
            &mut port,
            None,
        );
        let names = run_task(&DshTask::ModelNames, &mut client, &mut port, None);
        let (
            Some(TaskReply::Models {
                result: Ok(models), ..
            }),
            Some(TaskReply::ModelNames(names)),
        ) = (models, names)
        else {
            panic!("both callers must receive the catalog");
        };
        assert_eq!(names, models);
        assert_eq!(names["default"]["model"], "m");
        assert_eq!(names["routableProviders"], json!(["p"]));
        assert!(names.get("current").is_none());
        assert_eq!(host.payload_of("models/catalog"), json!({"args": {}}));
        assert_eq!(host.methods(), ["models/catalog", "models/catalog"]);
    }

    #[test]
    fn typert_era_round_trips_the_slash_method_family() {
        let host = TypertHost::spawn();
        let mut client = host.client();
        let mut port = 0;

        let reply = run_task(
            &DshTask::Restore { prefer: None },
            &mut client,
            &mut port,
            None,
        );
        assert!(
            matches!(reply, Some(TaskReply::Restored { session: None, .. })),
            "restore reply: {reply:?}"
        );

        let reply = run_task(
            &DshTask::Queue {
                session: "s-1".into(),
                generation: 1,
                request: uuid::Uuid::new_v4(),
                operation: super::super::queue::Operation::Enqueue {
                    prompt_id: uuid::Uuid::new_v4(),
                    retry: false,
                    text: "go".into(),
                    draft: 0,
                    attachments: Vec::new(),
                    delivery: super::super::queue::Delivery::Steer,
                },
            },
            &mut client,
            &mut port,
            None,
        );
        assert!(matches!(
            reply,
            Some(TaskReply::Queue { result: Ok(()), .. })
        ));
        let prompt = host.payload_of("session/prompt");
        assert!(
            uuid::Uuid::parse_str(
                prompt["args"]["request"]["requestId"]
                    .as_str()
                    .unwrap_or("")
            )
            .is_ok(),
            "requestId rides inside args.request: {prompt}"
        );

        cancel_session(&client, "s-1").expect("native cancellation acknowledgement");
        let reply = run_task(
            &DshTask::Create {
                session_id: None,
                cwd: Some("/w".into()),
            },
            &mut client,
            &mut port,
            None,
        );
        assert!(matches!(reply, Some(TaskReply::Created(id)) if id == "s-new"));

        let reply = run_task(
            &DshTask::Models(ModelScope {
                session: "s-1".into(),
                generation: 1,
            }),
            &mut client,
            &mut port,
            None,
        );
        match reply {
            Some(TaskReply::Models {
                result: Ok(value), ..
            }) => {
                assert_eq!(value["default"]["model"], json!("m"), "catalog folded");
                assert_eq!(value["groups"][0]["models"][0]["id"], json!("m"));
            }
            other => panic!("Models reply: {other:?}"),
        }
        assert_eq!(
            host.payload_of("models/catalog"),
            json!({"args": {}}),
            "catalog takes no endpoint args (args wrapper at the seam)"
        );

        let reply = run_task(
            &DshTask::Select {
                scope: ModelScope {
                    session: "s-1".into(),
                    generation: 1,
                },
                provider: "p".into(),
                model: "m".into(),
                effort: Some("high".into()),
            },
            &mut client,
            &mut port,
            None,
        );
        assert!(matches!(
            reply,
            Some(TaskReply::Selected { result: Ok(SelectedModel { effort: Some(e), .. }), .. }) if e == "max"
        ));

        let reply = run_task(
            &DshTask::Rename {
                request: RenameRequest {
                    id: uuid::Uuid::new_v4(),
                    session: "s-1".into(),
                    generation: 1,
                    dialog_generation: None,
                },
                title: "t".into(),
            },
            &mut client,
            &mut port,
            None,
        );
        assert!(
            matches!(&reply, Some(TaskReply::Renamed { result: Ok(()), .. })),
            "rename reply must reach the host (CI 2026-09-10: a pooled-connection reuse \
             failure surfaced as a missing session/rename): {reply:?}"
        );

        let methods = host.methods();
        for expected in [
            "session/list",
            "session/prompt",
            "session/cancel",
            "session/create",
            "models/catalog",
            "session/selectModel",
            "session/rename",
        ] {
            assert!(
                methods.iter().any(|m| m == expected),
                "missing {expected} in {methods:?}"
            );
        }
        assert!(
            !methods.iter().any(|m| m.contains('.')),
            "legacy dotted names never fire in typert era: {methods:?}"
        );

        // 半桥惰性：S3 范围的 History/Respond 在 Typert 世代明确拒绝。
        for task in [
            DshTask::History {
                session: "s-1".into(),
            },
            DshTask::Respond {
                rpc_id: "r-1".into(),
                result: json!({}),
            },
        ] {
            let reply = run_task(&task, &mut client, &mut port, None);
            assert!(
                matches!(reply, Some(TaskReply::Failed(_))),
                "{task:?} must defer to S3, got {reply:?}"
            );
        }
    }

    /// 审计 P2-1 判别：Restore/History/Create/Models 的 HTTP 调用失败
    /// 必须以 `Failed` 应答浮出——D-1 的 `.ok()?` 静默 None 会让 UI
    /// 收不到任何事件（启动链永久停在 restoring）。
    #[test]
    fn call_failures_surface_as_failed_replies() {
        fn scratch_port() -> u16 {
            // 绑一个临时端口再立刻释放 → 连接必拒（不写死端口，抗环境）。
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("scratch port");
            let port = listener.local_addr().expect("addr").port();
            drop(listener);
            port
        }
        let mut client = DshClient::new(scratch_port());
        let mut port = 0;
        for task in [
            DshTask::Restore { prefer: None },
            DshTask::History {
                session: "s-1".into(),
            },
            DshTask::Create {
                session_id: Some("s-1".into()),
                cwd: Some("/w".into()),
            },
            DshTask::Models(ModelScope {
                session: "s-1".into(),
                generation: 1,
            }),
        ] {
            let reply = run_task(&task, &mut client, &mut port, None);
            assert!(
                matches!(
                    reply,
                    Some(TaskReply::Failed(_) | TaskReply::Models { result: Err(_), .. })
                ),
                "{task:?} must surface its call failure, got {reply:?}"
            );
        }
    }
}
