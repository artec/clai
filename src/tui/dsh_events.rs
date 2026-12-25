//! dsh 模式的事件归约与后端编排接线（D-2 §1.3/§2/§3）——与本地
//! `run_events.rs` 对称的 App 线程侧。`DshState` 是 App 上的 dsh 会话
//! 状态（local 模式恒 None）；三根工作线程只发 `DshEvent`，本文件把
//! 事件归约进 conversation/弹框/phase/usage（§1.3 分工铁律：
//! conversation 与 DshState 只在 App 线程被碰）。
//!
//! 帧拦截次序（§3 表）：`session/title` → App.session_title（不进
//! 转录）；`turn/start|end` → running/phase；权限选择来自宿主投影
//! 投影（latest-wins，不做落定文本匹配——宿主现行文本与设计档案引用
//! 不一致，事件类型才是稳定源）；`request/context` → contextWindow
//! 投影（models 应答无此字段）；`assistant/message` usage → DshUsageAcc
//! （DSH 三计数不相交，显式换算）；词汇违规 → 计数 + flash；其余进
//! `DshTranscript`。

mod approvals;
mod cancel;
pub(super) mod commands;
mod history;
mod jobs;
mod mcp;
mod model;
mod plugin_manager;
mod presets;
mod projections;
mod questions;
mod queue;
mod references;
mod rename;
mod schedule;
mod session_search;
mod settings;
mod skills;
mod workspace;
use super::dialogs::{AskDialogAnswer, AskDialogSender};
use super::*;
use crate::dsh::backend::{
    self, CommandCatalogTarget, DshEvent, DshTask, HistoryPage, OlderHistoryRequest,
    SessionListTarget, TaskReply,
};
use crate::dsh::client::DshClient;
use crate::dsh::frames::{AssistantStream, DshFrame, event_vocabulary_violation};
use crate::dsh::transcript::DshTranscript;
use crate::interaction::AskAnswer;
use crate::session::event::SessionEvent;
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError};

/// 断线自动重连间隔（§0-2 负责人拍板：断线即自动重连，刷新循环驱
/// 动重试，状态栏同步显示重连中）。
const DSH_RECONNECT_INTERVAL: Duration = Duration::from_secs(2);

/// DSH usage 口径（§0-5）：`inputTokens` 仅未缓存部分、缓存在
/// `cacheReadTokens`（llm/types.ts:130 三计数不相交）——在适配层
/// 显式换算，不伪造 CLAT `Usage` 字段（本地口径 input 含缓存，公式
/// 不可移植）。
pub(crate) struct DshUsageAcc {
    input: u64,
    cache_read: Option<u64>,
}

impl DshUsageAcc {
    fn new() -> Self {
        Self {
            input: 0,
            cache_read: None,
        }
    }

    fn observe(&mut self, usage: &Value) {
        if let Some(input) = usage.get("inputTokens").and_then(Value::as_u64) {
            self.input = input;
        }
        // 字段缺席 = 宿主未上报缓存计数：保留旧值（不清零——与本地
        // "未上报不覆盖"同纪律）。
        if let Some(cache) = usage.get("cacheReadTokens").and_then(Value::as_u64) {
            self.cache_read = Some(cache);
        }
    }

    /// Cache 命中率 = cacheRead / (input + cacheRead)，两位小数同本地
    /// 格式；无缓存计数或分母 0 → None（段隐藏）。
    fn cache_percent(&self) -> Option<String> {
        let cached = self.cache_read?;
        let total = self.input.saturating_add(cached);
        if total == 0 {
            return None;
        }
        Some(format!("{:.2}", cached as f64 / total as f64 * 100.0))
    }

    /// Context 分子 = input + cacheRead（下一次请求的近似起点）。
    fn context_current(&self) -> u64 {
        self.input.saturating_add(self.cache_read.unwrap_or(0))
    }
}

/// 宿主 preset journal 值 → 输入框右上角显示词汇（§2.6：与 web 端
/// transform 后的产品标签一致；未知/自定义值原样显示 name）。
#[cfg(test)]
pub(crate) fn dsh_preset_label(preset: &str) -> String {
    dsh_preset_label_localized(preset, LocaleContext::default())
}
pub(crate) fn dsh_preset_label_localized(preset: &str, locale: LocaleContext) -> String {
    dsh_permission_option_label(preset, preset, locale)
}

/// 官方 Web 只替换它认得的预设名。宿主若已经给了别的显示名，原样保留。
pub(crate) fn dsh_permission_option_label(
    value: &str,
    name: &str,
    locale: LocaleContext,
) -> String {
    if value == "auto" {
        return locale.text("tui.dsh_preset_auto").into();
    }
    let Some((key, english)) = (match value {
        "read-only" => Some(("tui.dsh_preset_read_only", "Read Only")),
        "workspace-write" => Some(("tui.dsh_preset_workspace_write", "Workspace Write")),
        "danger-full-access" => Some(("tui.dsh_preset_full_access", "Full access")),
        _ => None,
    }) else {
        return name.to_owned();
    };
    if name == value || name == english {
        locale.text(key).into()
    } else {
        name.to_owned()
    }
}

pub(crate) fn dsh_permission_option_detail(
    value: &str,
    description: Option<&str>,
    locale: LocaleContext,
) -> String {
    if value == "auto" {
        locale.text("tui.dsh_preset_auto_description").into()
    } else {
        description.unwrap_or("").to_owned()
    }
}

/// 在途问答：多题推进状态机（D-1 逐题推进迁此）+ 当前题应答通道。
pub(crate) struct DshPendingQuestion {
    channel: questions::Channel,
    session_id: String,
    questions: Vec<Value>,
    index: usize,
    answers: Vec<Value>,
    answer_rx: Receiver<AskDialogAnswer>,
    hidden: Option<PendingAskUser>,
}

/// 模型展示名索引（标题栏标签，2026-08-23 负责人 dogfood 反馈：标签
/// 此前拼裸 id——`deepseek-official · deepseek-v4-flash`；web 端与
/// /model picker 显示的是 `groups[].name` / `models[].name`）。来自
/// `session.models` 应答（启动 prime + /model 刷新共用）；索引未命中
/// 诚实回落裸 id，不编名字。
#[derive(Default)]
struct ModelNameIndex {
    default_selection: Option<Value>,
    providers: std::collections::BTreeMap<String, String>,
    models: std::collections::BTreeMap<(String, String), String>,
    /// (provider, model) id 对 → 该模型的档位表 [(id, name)]（宿主
    /// adapter 自有词汇，展示序即宿主序；缺席 = 无推理档位）。
    efforts: std::collections::BTreeMap<(String, String), Vec<(String, String)>>,
}

impl ModelNameIndex {
    fn fold(&mut self, value: &Value) {
        self.default_selection = value.get("default").cloned();
        let Some(groups) = value.get("groups").and_then(Value::as_array) else {
            return;
        };
        for group in groups {
            let (Some(id), Some(name)) = (
                group.get("id").and_then(Value::as_str),
                group.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            self.providers.insert(id.to_owned(), name.to_owned());
            if let Some(models) = group.get("models").and_then(Value::as_array) {
                for model in models {
                    let Some(model_id) = model.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(model_name) = model.get("name").and_then(Value::as_str) {
                        self.models
                            .insert((id.to_owned(), model_id.to_owned()), model_name.to_owned());
                    }
                    // 档位表（档位接入 2026-08-23）：reasoning.efforts 的
                    // adapter 自有 id + 展示名；字段缺席 = 无档位模型。
                    if let Some(efforts) = model
                        .get("reasoning")
                        .and_then(|r| r.get("efforts"))
                        .and_then(Value::as_array)
                    {
                        let table = efforts
                            .iter()
                            .filter_map(|effort| {
                                Some((
                                    effort.get("id").and_then(Value::as_str)?.to_owned(),
                                    effort
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                ))
                            })
                            .collect::<Vec<_>>();
                        if !table.is_empty() {
                            self.efforts
                                .insert((id.to_owned(), model_id.to_owned()), table);
                        }
                    }
                }
            }
        }
    }

    fn provider_name(&self, id: &str) -> Option<&str> {
        self.providers.get(id).map(String::as_str)
    }

    fn model_name(&self, provider: &str, model: &str) -> Option<&str> {
        self.models
            .get(&(provider.to_owned(), model.to_owned()))
            .map(String::as_str)
    }

    /// 该模型的档位表（无档位模型 → None 或空）。
    fn efforts_for(&self, provider: &str, model: &str) -> &[(String, String)] {
        self.efforts
            .get(&(provider.to_owned(), model.to_owned()))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// App 上的 dsh 会话状态（§1.1；running 不在此——App.running 是唯一
/// 事实源，键位/输入框标题/标题栏状态字全读它，防双源漂移）。
pub(crate) struct DshState {
    pub(crate) connected: bool,
    client: DshClient,
    port: u16,
    /// Browser-session cookie shared by unary requests and the event stream.
    cookie: Option<String>,
    describe: Value,
    pub(crate) model_label: String,
    /// 当前选择的原始 id 对（provider, model）——标签经名字索引解析成
    /// 展示名。会话投影、选择回执和历史请求可以更新这对标识。
    model_ids: (String, String),
    /// 模型目录名字索引（启动 prime 一次 + /model 刷新）。
    model_names: ModelNameIndex,
    /// 名字目录 prime 只发一次（每连接；目录是宿主全局的）。
    names_primed: bool,
    /// 当前生效档位的原始 id（档位接入 2026-08-23）：latest-wins，
    /// 来源会话模型投影、历史请求或 selectModel 落定回执；缺席 =
    /// 该选择不带档位（标题栏档位段隐藏）。展示名经 efforts 表解析。
    current_effort: Option<String>,
    transcript: DshTranscript,
    projections: crate::dsh::projections::Projections,
    pub(super) change_seq: Option<u64>,
    workspace_state: Option<crate::dsh::workspace::State>,
    organizing_session: Option<(String, crate::dsh::workspace::Operation)>,
    fork_pending: bool,
    pub(super) account: crate::tui::workbench::dsh_account::State,
    mcp: mcp::State,
    mux: Option<crate::dsh::mux::MuxController>,
    jobs: Option<jobs::Panel>,
    schedule: Option<schedule::Panel>,
    plugin_manager: Option<plugin_manager::Panel>,
    plugin_request: u64,
    schedule_request: u64,
    settings: Option<settings::Panel>,
    settings_request: u64,
    permission_request: u64,
    file_reference_request: Option<u64>,
    pub(super) clipboard_drafts: std::sync::OnceLock<Arc<crate::draft::DraftImageStore>>,
    queue_pending: Option<queue::Pending>,
    stop_request: Option<cancel::Ticket>,
    prompt_attempts: std::collections::HashMap<String, queue::PromptAttempt>,
    attachment_requests: std::collections::HashMap<uuid::Uuid, attachments::DshAttachmentSnapshot>,
    admitted_inputs: std::collections::BTreeMap<String, i64>,
    current_session: Option<String>,
    pending_round_start: Option<(u64, i64)>,
    pub(crate) session_tail: String,
    /// 词汇违规计数（INV-D8 呈现：状态栏 flash + 标题栏 ⚠）。
    pub(crate) unknown_events: usize,
    /// 会话区顶部通知条文本（断线/重连中/流错误）。
    pub(crate) banner: Option<clat_core::client_ports::presentation::PresentedText>,
    reconnect_at: Option<Instant>,
    reconnecting: bool,
    ws_open: bool,
    /// contextWindow（latest-wins fold `request/context`；缺席隐藏段）。
    pub(crate) context_window: Option<u64>,
    usage: DshUsageAcc,
    approvals: std::collections::VecDeque<approvals::Pending>,
    rename_pending: Option<backend::RenameRequest>,
    pending_question: Option<DshPendingQuestion>,
    late_answers: std::collections::HashMap<String, questions::Submission>,
    tasks: Sender<DshTask>,
    events: SyncSender<DshEvent>,
    /// 当前 WS 连接代际（审计 P2-2）：每次开新一对 downlink 自增；
    /// 旧代际泵的 Frame/LinkDown 一概作废（迟到断线不得把健康的新
    /// 连接再标成断线，重复流不得造成文本重复）。
    pub(crate) generation: u64,
    /// 代际的线程共享镜像：App 写、下行泵读（发现退役即静默弃连接）。
    epoch: Arc<AtomicU64>,
    /// 目标会话的整页历史装载在途（审计 P1-1）：live 帧先入
    /// `staged_events` 暂存，回执后统一补放——装载阶段由显式状态表达，
    /// 不再从「视图是否为空」反推。
    history_loading: bool,
    resyncing_history: bool,
    /// Earliest raw event seq in the loaded DSH page; this is the exclusive
    /// `beforeSeq` cursor for the next older page.
    history_before_seq: Option<u64>,
    older_history_request: Option<OlderHistoryRequest>,
    /// 当前会话的 workspace（会话级真来源，2026-08-24 负责人对齐：
    /// clat dsh 是宿主的终端客户端——和 3080 页面同位，显示的是会话
    /// 所属项目目录，与 clat 的本地运行目录无关；本地目录只在本地
    /// 模式有语义）。来源：Restore 回执带回的会话 cwd，或 /resume
    /// 选中行的 workspace。缺席回落 describe.cwd——那是**宿主进程目录**
    ///（host.ts:39），被我们 spawn 时恰为本地运行目录，仅作降级。
    workspace: Option<String>,
    staged_events: Vec<StagedEvent>,
    /// 本进程 spawn 的宿主句柄（退出清理拍板 2026-08-23：Drop 时带走
    /// ——探测直连的宿主从不在此）。FIX-3/CA-03：进程组句柄，Drop 经
    /// connect::terminate_dsh_host 树级清理（unix 进程组 / Windows
    /// Job Object）。
    spawned_host: Option<crate::dsh::connect::OwnedDshHost>,
}

enum StagedEvent {
    Journal(SessionEvent),
    Assistant(AssistantStream),
}

impl Drop for DshState {
    fn drop(&mut self) {
        // 退出清理：clat dsh 退出（含 panic unwind）时带走自己 spawn 的
        // 宿主，不留孤儿——整棵进程树（FIX-3/CA-03：TERM 宽限 → 组
        // KILL → 有界收割；超宽限如实上报，不无限阻塞）。DSH journal
        // 逐事件落盘、崩溃安全由宿主自身保证。
        if let Some(child) = self.spawned_host.take()
            && let Err(warning) = child.terminate()
        {
            eprintln!("clat: dsh: {warning}");
        }
    }
}

impl DshState {
    pub(super) fn permission_preset(&self) -> Option<&str> {
        self.projections
            .get("permissions")?
            .get("currentValue")?
            .as_str()
    }

    pub(super) fn has_selected_model(&self) -> bool {
        let model = self.model_ids.1.trim();
        !model.is_empty() && model != "?"
    }

    pub(super) fn new(
        port: u16,
        describe: Value,
        tasks: Sender<DshTask>,
        events: SyncSender<DshEvent>,
    ) -> Self {
        let model_field = |key: &str| {
            describe
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_owned()
        };
        let model_ids = (model_field("provider"), model_field("model"));
        let model_label = format!("{} · {}", model_ids.0, model_ids.1);
        Self {
            connected: true,
            client: DshClient::new(port),
            port,

            cookie: None,
            describe,
            model_label,
            model_ids,
            model_names: ModelNameIndex::default(),
            names_primed: false,
            current_effort: None,
            transcript: DshTranscript::new(),
            current_session: None,
            projections: Default::default(),
            change_seq: None,
            workspace_state: None,
            organizing_session: None,
            fork_pending: false,
            account: Default::default(),
            permission_request: 0,
            mcp: Default::default(),
            mux: None,
            jobs: None,
            schedule: None,
            plugin_manager: None,
            plugin_request: 0,
            schedule_request: 0,
            settings: None,
            settings_request: 0,
            file_reference_request: None,
            clipboard_drafts: std::sync::OnceLock::new(),
            queue_pending: None,
            stop_request: None,
            prompt_attempts: Default::default(),
            attachment_requests: Default::default(),
            admitted_inputs: Default::default(),
            pending_round_start: None,
            session_tail: String::new(),
            unknown_events: 0,
            banner: None,
            reconnect_at: None,
            reconnecting: false,
            ws_open: false,
            context_window: None,
            usage: DshUsageAcc::new(),
            approvals: Default::default(),
            rename_pending: None,
            pending_question: None,
            late_answers: Default::default(),
            tasks,
            events,
            generation: 0,
            epoch: Arc::new(AtomicU64::new(0)),
            history_loading: false,
            resyncing_history: false,
            history_before_seq: None,
            older_history_request: None,
            staged_events: Vec::new(),
            workspace: None,
            spawned_host: None,
        }
    }

    /// 收下一次连接/重连的宿主句柄：旧的（本进程 spawn 的）**整树**
    /// 带走，新的入座（None = 探测直连，不持有）。
    fn adopt_spawned_host(&mut self, child: Option<crate::dsh::connect::OwnedDshHost>) {
        if let Some(old) = self.spawned_host.take()
            && let Err(warning) = old.terminate()
        {
            eprintln!("clat: dsh: {warning}");
        }
        self.spawned_host = child;
    }

    /// 设置当前选择（原始 id）并重解析标签：展示名优先（名字索引），
    /// 未命中诚实回落裸 id（describe / request/context / selectModel /
    /// models.current 四路来源统一入口）。
    fn set_model_ids(&mut self, provider: &str, model: &str) {
        self.model_ids = (provider.to_owned(), model.to_owned());
        self.refresh_model_label();
    }

    /// 依当前 id 对 + 名字索引重解析标签。索引更新后调用让已知的裸 id
    /// 升级为展示名。
    fn refresh_model_label(&mut self) {
        let (provider_id, model_id) = self.model_ids.clone();
        let provider = self
            .model_names
            .provider_name(&provider_id)
            .unwrap_or(provider_id.as_str())
            .to_owned();
        let model = self
            .model_names
            .model_name(&provider_id, &model_id)
            .unwrap_or(model_id.as_str())
            .to_owned();
        self.model_label = format!("{provider} · {model}");
    }

    fn fold_model_catalog(&mut self, value: &Value) {
        self.model_names.fold(value);
        self.refresh_model_label();
        self.publish_projected_model();
    }

    fn projected_model(&self) -> Option<&Value> {
        // Only an explicit null means the session inherits the host default.
        // A missing projection may still be in flight.
        match self.projections.get("modelSelection")?.get("next")? {
            Value::Null => self.model_names.default_selection.as_ref(),
            selection => Some(selection),
        }
    }

    fn publish_projected_model(&mut self) {
        let Some(next) = self.projected_model() else {
            return;
        };
        if let (Some(provider), Some(model)) = (next["provider"].as_str(), next["model"].as_str()) {
            let (provider, model) = (provider.to_owned(), model.to_owned());
            self.current_effort = next["reasoningEffort"].as_str().map(str::to_owned);
            self.set_model_ids(&provider, &model);
        }
    }

    /// `request/context` 投影（会话级真来源，审计 P2-4 + 名字解析）：
    /// contextWindow 与 provider/model 一并落位——切换到不同模型的旧
    /// 会话后，标题栏不残留前一会话的模型（describe 是宿主级快照，
    /// 不随会话走）。
    fn apply_request_context(&mut self, event: &SessionEvent) {
        if let Some(window) = event.data.get("contextWindow").and_then(Value::as_u64) {
            self.context_window = Some(window);
        }
        if let (Some(provider), Some(model)) = (
            event.data.get("provider").and_then(Value::as_str),
            event.data.get("model").and_then(Value::as_str),
        ) {
            self.set_model_ids(provider, model);
        }
    }

    /// `request/header` 投影（档位接入 2026-08-23）：header.config 是
    /// 请求构建的权威快照——provider/model/reasoningEffort 一并重投影
    ///（历史 fold 与实时共用；切换会话后档位由此恢复，不必等下一个
    /// request/context）。effort 缺席 = 清除（该请求不带档位）。
    fn apply_request_header(&mut self, event: &SessionEvent) {
        let Some(config) = event
            .data
            .get("header")
            .and_then(|header| header.get("config"))
        else {
            return;
        };
        let effort = config
            .get("reasoningEffort")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let (Some(provider), Some(model)) = (
            config.get("provider").and_then(Value::as_str),
            config.get("model").and_then(Value::as_str),
        ) {
            self.set_model_ids(provider, model);
        }
        self.current_effort = effort;
        self.publish_projected_model();
    }

    /// 当前模型的档位表（[(id, name)]，宿主展示序；空 = 无档位模型）。
    fn current_efforts(&self) -> &[(String, String)] {
        let (provider, model) = &self.model_ids;
        self.model_names.efforts_for(provider, model)
    }

    /// 标题栏档位段：当前档位的展示名（efforts 表解析，未命中回落
    /// 裸 id——宿主自定义档位 id 原样可见；无档位 → None 隐藏段）。
    pub(super) fn effort_display(&self) -> Option<String> {
        let id = self.current_effort.as_deref()?;
        let name = self
            .current_efforts()
            .iter()
            .find(|(effort_id, _)| effort_id == id)
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| id.to_owned());
        Some(name)
    }

    /// 下一个档位 id（循环）：当前档位在表内 → 其后一个（回绕）；
    /// 未设/不在表（宿主自定义 id）→ 首档（宿主展示序）。空表 → None
    ///（无推理档位的模型）。
    fn next_effort(&self) -> Option<String> {
        let efforts = self.current_efforts();
        let first = efforts.first().map(|(id, _)| id.clone())?;
        let next = self
            .current_effort
            .as_deref()
            .and_then(|current| efforts.iter().position(|(id, _)| id == current))
            .map(|index| efforts[(index + 1) % efforts.len()].0.clone())
            .unwrap_or(first);
        Some(next)
    }

    /// 当前显示根：会话 workspace 优先（会话级真来源），缺席回落
    /// describe.cwd（宿主进程目录——诚实降级，标题栏第二行与状态栏
    /// 同源；/new 亦从这里继承新会话的 workspace）。
    pub(crate) fn cwd(&self) -> String {
        if let Some(cwd) = self
            .projections
            .get("workingDirectory")
            .and_then(Value::as_str)
        {
            return cwd.to_owned();
        }
        self.workspace.clone().unwrap_or_else(|| {
            self.describe
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        })
    }

    /// 断线重连的下次唤醒点（主循环 repaint deadline 融合；连接在途
    /// 或已连时不产生唤醒需求）。
    pub(crate) fn reconnect_deadline(&self) -> Option<Instant> {
        if !self.connected && !self.reconnecting {
            self.reconnect_at
        } else {
            None
        }
    }

    /// 当前（mux 过滤目标）会话 id。
    pub(crate) fn current_session(&self) -> Option<&str> {
        self.current_session.as_deref()
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    /// 快照测试钩子：标记 WS 已开（快照不触网，跳过真实 downlink）。
    #[cfg(all(test, feature = "runtime-tests"))]
    pub(crate) fn test_mark_ws_open(&mut self) {
        self.ws_open = true;
    }

    /// 测试钩子：模拟「一对新代际 downlink 已打开」（不触网——代际
    /// 过滤的判别腿用：随后旧代际的 Frame/LinkDown 必须被作废）。
    #[cfg(all(test, feature = "runtime-tests"))]
    pub(crate) fn test_simulate_stream_generation(&mut self) {
        self.generation += 1;
        self.epoch.store(self.generation, Ordering::SeqCst);
        self.ws_open = true;
    }

    /// 测试钩子：把重连排程拨到过去（poll_dsh 立即到期）。
    #[cfg(all(test, feature = "runtime-tests"))]
    pub(crate) fn test_due_reconnect_now(&mut self) {
        if self.reconnect_at.is_some() {
            self.reconnect_at = Some(Instant::now() - DSH_RECONNECT_INTERVAL);
        }
    }

    pub(crate) fn send_task(&self, task: DshTask) {
        let _ = self.tasks.send(task);
    }

    pub(super) fn request_changes(&self, request: String, query: crate::dsh::changes::Query) {
        let Some(session) = self.current_session().map(str::to_owned) else {
            return;
        };
        let generation = self.generation;
        let client = self.client.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = query.execute(&client, &session);
            let _ = events.send(DshEvent::Reply(TaskReply::Changes {
                session,
                generation,
                request,
                result,
            }));
        });
    }

    pub(super) fn request_dsh_subagent(
        &self,
        request: String,
        child: crate::dsh::subagents::Child,
        action: crate::dsh::subagents::Action,
    ) {
        let Some(session) = self.current_session().map(str::to_owned) else {
            return;
        };
        let generation = self.generation;
        let client = self.client.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = action.execute(&client, &session, &child);
            let _ = events.send(DshEvent::Reply(TaskReply::Subagent {
                session,
                generation,
                request,
                result,
            }));
        });
    }

    pub(super) fn request_account(
        &self,
        request: u64,
        locale: &'static str,
        action: crate::dsh::account::Action,
    ) {
        let generation = self.generation;
        let client = self.client.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = action.execute(&client, locale);
            let _ = events.send(DshEvent::Reply(TaskReply::Account {
                generation,
                request,
                result,
            }));
        });
    }
}

impl App {
    /// UiEvent::Dsh 的归口（§1.3：四变体）。
    pub(super) fn handle_dsh_event(&mut self, event: DshEvent) {
        match event {
            DshEvent::Frame { generation, frame } => self.handle_dsh_frame(generation, frame),
            DshEvent::Reply(reply) => self.handle_dsh_reply(reply),
            DshEvent::LinkDown { generation, reason } => {
                self.handle_dsh_link_down(generation, reason);
            }
            DshEvent::Reconnected {
                port,
                describe,

                cookie,
                child,
            } => {
                self.handle_dsh_reconnected(port, describe, cookie, child);
            }
        }
    }

    /// Schedule reconnection and collect the current question editor's answer.
    pub(super) fn poll_dsh(&mut self) {
        let Some(dsh) = self.dsh.as_mut() else {
            return;
        };
        // 自动重连（§0-2）：到点且无在途任务 → 发 Reconnect。
        if !dsh.connected
            && !dsh.reconnecting
            && dsh.reconnect_at.is_some_and(|at| at <= Instant::now())
        {
            dsh.reconnecting = true;
            dsh.reconnect_at = None;
            dsh.send_task(DshTask::Reconnect);
        }
        let question = dsh.pending_question.take();
        // 问答应答排水（多题推进）。
        if let Some(pending) = question {
            match pending.answer_rx.try_recv() {
                Ok(answer) => self.dsh_advance_question(pending, answer),
                Err(TryRecvError::Empty) => {
                    if let Some(dsh) = self.dsh.as_mut() {
                        dsh.pending_question = Some(pending);
                    }
                }
                Err(TryRecvError::Disconnected) => {}
            }
        }
    }

    /// 一题应答落位：累积 → 下一题弹框 / 末题发全量；Declined → 整个
    /// rpc 取消（Esc 语义，宿主 claimQuestion 走 cancelled 分支）。
    fn dsh_advance_question(&mut self, mut pending: DshPendingQuestion, answer: AskDialogAnswer) {
        let question = pending
            .questions
            .get(pending.index)
            .cloned()
            .unwrap_or(Value::Null);
        let id = question.get("id").cloned().unwrap_or(Value::Null);
        if matches!(answer, AskDialogAnswer::Single(AskAnswer::Declined)) {
            self.pending_ask_user = None;
            if let questions::Channel::Waterfall { rpc_id, .. } = pending.channel {
                if let Some(dsh) = self.dsh.as_ref() {
                    dsh.send_task(DshTask::Respond {
                        rpc_id,
                        result: backend::question_cancelled_response(),
                    });
                }
                self.flash_message(UiMessage::new("tui.dsh_question_cancelled"));
            }
            return;
        }
        let entry = match answer {
            AskDialogAnswer::Single(AskAnswer::Selected(label)) => {
                backend::question_answer_entry(&id, vec![label], None)
            }
            AskDialogAnswer::Single(AskAnswer::Custom(text)) => {
                backend::question_answer_entry(&id, Vec::new(), Some(text))
            }
            AskDialogAnswer::Multiple { selected, custom } => {
                backend::question_answer_entry(&id, selected, custom)
            }
            AskDialogAnswer::Single(AskAnswer::Declined) => unreachable!("handled above"),
        };
        pending.answers.push(entry);
        if pending.index + 1 < pending.questions.len() {
            pending.index += 1;
            // 下一题弹框（§2.5：(i/N) 前缀融入题面；单题不加——与 local
            // ask 弹框同构）。
            let next = pending.questions[pending.index].clone();
            let (answer_tx, answer_rx) = mpsc::channel();
            self.pending_ask_user = Some(dsh_ask_dialog(
                next,
                pending.index,
                pending.questions.len(),
                answer_tx,
            ));
            pending.answer_rx = answer_rx;
            if let Some(dsh) = self.dsh.as_mut() {
                dsh.pending_question = Some(pending);
            }
            return;
        }
        self.pending_ask_user = None;
        match pending.channel {
            questions::Channel::Waterfall { rpc_id, .. } => {
                if let Some(dsh) = self.dsh.as_ref() {
                    dsh.send_task(DshTask::Respond {
                        rpc_id,
                        result: backend::question_answer_response(
                            &pending.session_id,
                            pending.answers,
                        ),
                    });
                }
                self.flash_message(UiMessage::new("tui.dsh_question_answered"));
            }
            questions::Channel::Continued(call) => {
                self.submit_dsh_late_answer(call, pending.session_id, pending.answers);
            }
        }
    }

    // ---- 连接生命周期 ----

    fn handle_dsh_link_down(&mut self, generation: u64, reason: String) {
        if self.dsh_connect.is_some() {
            // 初始连接失败：报错退出（D-1 语义——启动是单次尝试）。
            // DV-10/C：不自带 `clat: ` 前缀——打印点（tui::run 的
            // close_error 出口）会统一加一层。
            self.close_error = Some(format!("dsh: {reason}"));
            self.should_quit = true;
            return;
        }
        // 代际过滤（审计 P2-2）：旧代际泵的迟到断线与当前连接无关，
        // 作废——否则瞬时 WS 故障重连成功后，旧流的死讯会把健康的
        // 新连接再标成断线，引发重连抖动。
        if let Some(dsh) = self.dsh.as_ref()
            && dsh.generation != generation
        {
            return;
        }
        let mut flash = None;
        if let Some(dsh) = self.dsh.as_mut()
            && dsh.connected
        {
            dsh.connected = false;
            dsh.approvals.clear();
            dsh.pending_question = None;
            self.pending_ask_user = None;
            dsh.stop_request = None;
            self.cancel_requested = false;
            if dsh.older_history_request.take().is_some() {
                self.conversation_history_loading = false;
            }
            self.p1.command_palette = None;
            dsh.mcp.disconnected();
            dsh.jobs = None;
            dsh.schedule = None;
            dsh.plugin_manager = None;
            dsh.mux = None;
            dsh.pending_round_start = None;
            dsh.reconnect_at = Some(Instant::now() + DSH_RECONNECT_INTERVAL);
            dsh.banner = Some(
                UiMessage::new("tui.message_disconnected_value_reconnecting")
                    .arg("reason", (reason).to_string())
                    .into(),
            );
            flash = Some(UiMessage::new("tui.dsh_reconnecting"));
        }
        // running 归约以 turn 帧为准；断线期间无帧可依，先落 false。
        self.running = false;
        self.conversation.stop_live_clock();
        self.phases.finish();
        if let Some(message) = flash {
            self.dismiss_loading_dsh_resume();
            self.invalidate_dsh_file_references();
            self.flash_status(message);
        }
    }

    fn handle_dsh_reconnected(
        &mut self,
        port: u16,
        describe: Value,

        cookie: Option<String>,
        child: Option<crate::dsh::connect::OwnedDshHost>,
    ) {
        if self.dsh_connect.is_some() {
            // 初始连接落地：消费连接占位，构造 DshState、起 HTTP worker
            //（复用连接期的 DshEvent 通道与 UiEvent 转发线程——由 run()
            // 安装），恢复最近活跃会话（§1.0 启动序列）。
            let (_, events_tx) = self.dsh_connect.take().expect("checked above");
            let (task_tx, task_rx) = mpsc::channel::<DshTask>();
            let client = negotiated_client(port, cookie.as_deref());
            backend::spawn_worker(client.clone(), port, task_rx, events_tx.clone());
            let mut dsh = DshState::new(port, describe, task_tx, events_tx);
            dsh.client = client;

            dsh.cookie = cookie;
            dsh.adopt_spawned_host(child);
            self.default_status = abbreviate_home(std::path::Path::new(&dsh.cwd()));
            // 拍板 A：优先恢复自己上次打开的会话（记忆缺席/已删回落
            // 宿主列表头）。
            let prefer = crate::dsh::last_session::read_last_session_at(&self.dsh_memory_path);
            dsh.send_task(DshTask::Restore { prefer });
            self.dsh = Some(dsh);
            self.status = self.default_status.clone();
            self.status_presentation = None;
            self.status_until = None;
            self.flash_message(UiMessage::new("tui.dsh_restoring"));
            return;
        }
        // 重连成功：换 client/port/describe，App 线程重开一对新代际
        // WS（旧泵自此作废；mux 基线自带 pending 审批/问答重放，弹框
        // 自然恢复）。
        if let Some(dsh) = self.dsh.as_mut() {
            dsh.port = port;
            let client = negotiated_client(port, cookie.as_deref());
            dsh.client = client;

            dsh.cookie = cookie;
            dsh.describe = describe;
            // 宿主句柄的归属甄别（审计 P1-4）：只有本次重连真的 respawn
            // 了宿主（child = Some）才换句柄；探测直连（child = None）
            // 时命中端口的很可能正是我们自己 spawn 且仍健在的宿主——
            // 保留原句柄，绝不能把瞬时的 WS 故障升级成「杀掉自家宿主
            // 再复活」。若原宿主确已死、端口被外部宿主接管，保留的
            // 旧句柄在 Drop 时 kill 只是无害的失败操作。
            if child.is_some() {
                dsh.adopt_spawned_host(child);
            }
            // 重连后的 describe 是宿主级快照：先按它落 id（名字索引
            // 跨重连保留，标签随之重解析）。
            let describe_ids = (
                dsh.describe
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                dsh.describe
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            );
            if let (Some(provider), Some(model)) = describe_ids {
                dsh.set_model_ids(&provider, &model);
            }
        }
        let outcome = self.dsh_open_downlink_pair();
        let mut flash = None;
        if let Some(dsh) = self.dsh.as_mut() {
            match outcome {
                Ok(()) => {
                    dsh.ws_open = true;
                    dsh.connected = true;
                    dsh.reconnecting = false;
                    dsh.reconnect_at = None;
                    dsh.banner = None;
                    flash = Some(UiMessage::new("tui.dsh_reconnected_status"));
                }
                Err(message) => {
                    dsh.connected = false;
                    dsh.reconnecting = false;
                    dsh.reconnect_at = Some(Instant::now() + DSH_RECONNECT_INTERVAL);
                    dsh.banner = Some(
                        UiMessage::new("tui.message_reconnect_failed_value_reconnecting")
                            .arg("message", (message).to_string())
                            .into(),
                    );
                }
            }
        }
        if let Some(message) = flash {
            self.flash_status(message);
        }
    }

    /// 启动序列/切换共用的开 WS 步骤（设计 §1.0：历史装载后开双 WS，
    /// 等 Subscribed → baseline）。
    fn dsh_open_downlinks(&mut self) {
        if self.dsh.as_ref().is_none_or(|dsh| dsh.ws_open) {
            return;
        }
        match self.dsh_open_downlink_pair() {
            Ok(()) => {
                if let Some(dsh) = self.dsh.as_mut() {
                    dsh.ws_open = true;
                }
            }
            Err(message) => {
                if let Some(dsh) = self.dsh.as_mut() {
                    dsh.connected = false;
                    dsh.reconnect_at = Some(Instant::now() + DSH_RECONNECT_INTERVAL);
                    dsh.banner = Some(
                        UiMessage::new("tui.message_stream_failed_value_reconnecting")
                            .arg("message", (message).to_string())
                            .into(),
                    );
                }
            }
        }
    }

    /// 开一对新代际 downlink（mux + host）。自增代际并写入 epoch——
    /// 旧代际泵自此退役（其后续帧/断线被 App 按代际作废，泵线程在
    /// 下一条消息后自行退出弃连接）。部分失败（mux 成、host 败）同样
    /// 已完成自增：孤儿的 mux 泵属当前代际，数据仍可用；下一次重连
    /// 再自增后自然作废。
    fn dsh_open_downlink_pair(&mut self) -> Result<(), String> {
        self.dismiss_loading_dsh_resume();
        self.invalidate_dsh_file_references();
        let Some(dsh) = self.dsh.as_mut() else {
            return Ok(());
        };
        if dsh.older_history_request.take().is_some() {
            self.conversation_history_loading = false;
        }
        dsh.stop_request = None;
        self.cancel_requested = false;
        dsh.rename_pending = None;
        dsh.retire_late_answer_requests();
        if dsh.resyncing_history {
            dsh.history_loading = false;
            dsh.resyncing_history = false;
            dsh.staged_events.clear();
        }
        self.permission_picker = None;
        dsh.approvals.clear();
        dsh.generation += 1;
        dsh.epoch.store(dsh.generation, Ordering::SeqCst);
        dsh.projections = Default::default();
        dsh.workspace_state = None;
        dsh.organizing_session = None;
        dsh.fork_pending = false;
        dsh.account = Default::default();
        dsh.mcp.disconnected();
        dsh.jobs = None;
        dsh.schedule = None;
        dsh.plugin_manager = None;
        dsh.mux = None;
        dsh.queue_pending = None;
        self.conversation.discard_pending_steering();
        let generation = dsh.generation;
        let port = dsh.port;
        let cookie = dsh
            .cookie
            .as_deref()
            .ok_or_else(|| "DSH host without a session cookie".to_owned())?;
        let controller = crate::dsh::mux::open(
            port,
            cookie,
            dsh.current_session.as_deref(),
            dsh.events.clone(),
            generation,
            &dsh.epoch,
        )
        .map_err(|error| format!("cannot open the DSH mux: {error}"))?;
        dsh.mux = Some(controller.clone());
        dsh.send_task(DshTask::AdoptMux { controller });
        Ok(())
    }

    // ---- HTTP 应答归约 ----

    fn handle_dsh_reply(&mut self, reply: TaskReply) {
        match reply {
            TaskReply::ContinuedAnswered { target, result } => {
                self.handle_dsh_late_answer(target, result)
            }
            TaskReply::Presets { generation, result } => {
                self.dsh_presets_loaded(generation, result)
            }
            TaskReply::PresetCreated {
                generation,
                source,
                result,
            } => self.dsh_preset_created(generation, source, result),
            TaskReply::Account {
                generation,
                request,
                result,
            } => self.dsh_account_reply(generation, request, result),
            TaskReply::SkillPreview {
                session,
                generation,
                skill,
                picker,
                result,
            } => self.dsh_skill_preview_loaded(&session, generation, &skill, picker, result),
            TaskReply::PluginManager {
                generation,
                request,
                cancellation,
                result,
            } => self.dsh_plugin_manager_reply(generation, request, cancellation, result),
            TaskReply::Schedule {
                generation,
                request,
                result,
            } => self.dsh_schedule_reply(generation, request, result),
            TaskReply::JobKilled {
                generation,
                session,
                roster,
                result,
            } => self.dsh_job_killed(generation, &session, &roster, result),
            TaskReply::Mcp {
                generation,
                request,
                result,
            } => self.dsh_mcp_reply(generation, request, result),
            TaskReply::Settings {
                generation,
                request,
                result,
            } => self.dsh_settings_reply(generation, request, result),
            TaskReply::Subagent {
                session,
                generation,
                request,
                result,
            } => {
                self.dsh_subagent_loaded(&session, generation, &request, result);
            }
            TaskReply::Changes {
                session,
                generation,
                request,
                result,
            } => {
                self.dsh_changes_loaded(&session, generation, &request, result);
            }
            TaskReply::SessionSearch {
                generation,
                request,
                result,
            } => {
                self.dsh_session_search_reply(generation, request, result);
            }
            reply @ (TaskReply::Forked { .. }
            | TaskReply::Organized { .. }
            | TaskReply::SessionList { .. }
            | TaskReply::Queue { .. }
            | TaskReply::Cancelled { .. }
            | TaskReply::FileReferences { .. }
            | TaskReply::PermissionCatalog { .. }
            | TaskReply::Commands { .. }
            | TaskReply::Command { .. }) => self.handle_dsh_native_reply(reply),
            TaskReply::Restored { session, cwd } => self.dsh_restored_session(session, cwd),
            TaskReply::GatewayProbeFailed { port, status } => {
                let mut reason = self.locale.render(
                    &UiMessage::new("tui.dsh_gateway_probe_failed").arg("port", port.to_string()),
                );
                if let Some(status) = status {
                    reason.push_str(&format!(" (HTTP {status})"));
                }
                if self.dsh_connect.is_some() {
                    self.handle_dsh_link_down(0, reason);
                } else {
                    self.dsh_reconnect_failed(reason);
                }
            }
            TaskReply::History {
                session,
                events,
                first_seq,
                has_more,
            } => self.dsh_load_history(session, events, first_seq, has_more),
            TaskReply::Renamed { request, result } => self.dsh_renamed(request, result),
            TaskReply::CatchUpHistory {
                session,
                generation,
                result,
            } => {
                self.dsh_catch_up_history(session, generation, result);
            }
            TaskReply::OlderHistory { request, result } => {
                self.dsh_prepend_history(request, result);
            }
            TaskReply::Created(session) => {
                // /new（以及仍空白的显式 id）走 session/create。已开始的
                // 会话不能走这条：0.2.2-rc.5 会另铸空白 id。
                self.dsh_switch_session(session);
                self.flash_message(UiMessage::new("tui.dsh_created"));
            }
            TaskReply::Models { scope, result } => self.dsh_models_loaded(scope, result),
            TaskReply::ModelNames(value) => {
                // 启动 prime 回执：只折名字索引与 current 校正（标签升
                // 级为展示名），不开 picker、无 flash——装饰性获取。
                if let Some(dsh) = self.dsh.as_mut() {
                    dsh.fold_model_catalog(&value);
                }
            }
            TaskReply::Selected { scope, result } => self.dsh_model_selected(scope, result),
            TaskReply::Status(message) => self.flash_status(message),
            TaskReply::Failed(message) => {
                // 装载在途失败：解除暂存态并补放 live 帧（fail-soft——
                // 宁可缺历史页 + 报错，不让 loading 悬挂，审计 P2-1）。
                self.dsh_abort_history_loading();
                self.flash_message(
                    UiMessage::new("tui.message_error_value").arg("message", (message).to_string()),
                );
                // 启动链 fail-soft：Restore/History 失败时流尚未打开，
                // 照常开流（HTTP 一次失败不代表 WS 不可用）；开不了则
                // 由其错误路径转入重连机制，不再永久停在 restoring。
                self.dsh_open_downlinks();
            }
            TaskReply::ReconnectFailed(message) => self.dsh_reconnect_failed(message),
            TaskReply::Reconnected { .. } => {
                unreachable!("worker reroutes Reconnected to DshEvent")
            }
        }
    }

    fn dsh_restored_session(&mut self, session: Option<String>, cwd: Option<String>) {
        match session {
            Some(session) => {
                // 恢复带回会话自己的 workspace——显示与 /new 继承
                // 都以它为准（describe.cwd 是宿主进程目录，此前被
                // 误当会话项目显示）。
                // FIX-4/CA-04：workspace 是会话级状态，`Restored` 按
                // 回执**覆盖**——None 也是覆盖（清除 → 回落
                // describe.cwd）。不清除会让上一会话的 workspace
                // 遮住回落，并被随后的 /new 继承到错误目录。
                match cwd {
                    Some(cwd) => self.dsh_set_workspace(cwd),
                    None => self.dsh_clear_workspace(),
                }
                self.dsh_switch_session(session);
            }
            None => {
                self.flash_message(UiMessage::new("tui.dsh_no_previous"));
                self.dsh_open_downlinks();
            }
        }
    }

    fn handle_dsh_native_reply(&mut self, reply: TaskReply) {
        match reply {
            TaskReply::Forked {
                source,
                generation,
                result,
            } => {
                self.dsh_fork_finished(&source, generation, result);
            }
            TaskReply::Organized { generation, result } => self.dsh_organized(generation, result),
            TaskReply::SessionList {
                generation,
                target,
                result,
            } => match target {
                SessionListTarget::Resume { current, request } => {
                    self.dsh_show_sessions(generation, current, request, result);
                }
                SessionListTarget::Palette { request } => {
                    self.dsh_palette_sessions_reply(generation, request, result);
                }
            },
            TaskReply::Cancelled {
                session,
                generation,
                request,
                result,
            } => {
                self.dsh_cancel_reply(&session, generation, request, result);
            }
            TaskReply::Queue {
                session,
                generation,
                request,
                operation,
                result,
            } => {
                self.dsh_queue_finished(&session, generation, request, operation, result);
            }
            TaskReply::FileReferences {
                generation,
                session,
                seq,
                result,
            } => {
                self.dsh_file_references_loaded(&session, generation, seq, result);
            }
            TaskReply::PermissionCatalog {
                session,
                generation,
                request,
                result,
            } => {
                self.dsh_permissions_loaded(&session, generation, request, result);
            }
            TaskReply::Commands {
                session,
                generation,
                target,
                result,
            } => {
                self.dsh_commands_loaded(&session, generation, target, result);
            }
            TaskReply::Command {
                session,
                generation,
                line,
                draft,
                result,
            } => {
                self.dsh_command_finished(&session, generation, line, draft, result);
            }
            _ => unreachable!("not a native feature reply"),
        }
    }

    /// 历史装载（首次整页重建 + 投影 fold；间隙补齐只追加未见事件）。
    /// 装载阶段由 `history_loading` 显式表达（审计 P1-1）：切换/启动
    /// 的整页回执必走重建支；期间暂存的 live 帧在重建后统一补放
    /// （先到 live 帧后到回执的竞态不再依赖「视图是否为空」猜测）。
    fn handle_dsh_frame(&mut self, generation: u64, frame: DshFrame) {
        // 代际过滤（审计 P2-2）：只接受当前代际的帧——旧泵的迟到帧
        // 一概作废（重复流不再能造成文本重复/计数扰动）。
        if let Some(dsh) = self.dsh.as_ref()
            && dsh.generation != generation
        {
            return;
        }
        match frame {
            DshFrame::Account(state) => self.dsh_account_frame(state),
            DshFrame::Mcp(frame) => self.dsh_mcp_frame(frame),
            DshFrame::Job { stream, frame } => self.dsh_job_frame(&stream, frame),
            DshFrame::Workspace(frame) => self.dsh_workspace_frame(frame),
            DshFrame::Subscribed {
                session_id,
                last_seq,
            } => {
                self.dsh_follow_snapshot(&session_id, last_seq);
            }
            DshFrame::SessionEvent { session_id, event } => {
                self.dsh_apply_session_event(session_id, event);
            }
            DshFrame::AssistantStream { session_id, frame } => {
                self.dsh_stage_or_reduce(&session_id, StagedEvent::Assistant(frame));
            }
            DshFrame::ProjectionBaseline {
                session_id,
                baseline,
            } => {
                self.dsh_projection_baseline(&session_id, baseline);
            }
            DshFrame::ProjectionChanges {
                session_id,
                seq,
                changes,
            } => {
                self.dsh_projection_changes(&session_id, seq, changes);
            }
            frame @ (DshFrame::ApprovalRequested { .. }
            | DshFrame::ApprovalResolved { .. }
            | DshFrame::QuestionRequested { .. }
            | DshFrame::QuestionResolved { .. }) => self.handle_dsh_interaction(frame),
            frame @ (DshFrame::Queue { .. } | DshFrame::SessionStatus { .. }) => {
                self.handle_dsh_session_status(frame)
            }
            DshFrame::SessionAdded { .. } | DshFrame::SessionRemoved { .. } => {}
            DshFrame::StreamError { message, retryable } => {
                self.handle_dsh_stream_error(message, retryable);
            }
            DshFrame::Unknown { .. } => {}
        }
    }

    fn handle_dsh_interaction(&mut self, frame: DshFrame) {
        match frame {
            DshFrame::ApprovalRequested {
                rpc_id,
                session_id,
                approval_id,
                tool_name,
                call_id: _,
                reason,
            } => {
                if self.dsh_interaction_is_current(&session_id, &rpc_id) {
                    self.dsh_open_approval(approvals::Pending::new(
                        rpc_id,
                        session_id,
                        approval_id,
                        tool_name,
                        reason,
                    ));
                }
            }
            DshFrame::ApprovalResolved {
                session_id,
                approval_id,
                ..
            } => {
                if let Some(dsh) = self.dsh.as_mut() {
                    dsh.approvals
                        .retain(|approval| !approval.matches(&session_id, &approval_id));
                }
            }
            DshFrame::QuestionRequested {
                rpc_id,
                session_id,
                questions,
                wait,
            } => {
                if self.dsh_interaction_is_current(&session_id, &rpc_id) {
                    self.dsh_open_question(rpc_id, session_id, questions, wait)
                }
            }
            DshFrame::QuestionResolved {
                session_id, rpc_id, ..
            } => {
                // 精确关联（审计 P1-2）：会话 + rpcId 双匹配才清问答态。
                let mine = self.dsh.as_ref().is_some_and(|dsh| {
                    dsh.pending_question.as_ref().is_some_and(|pending| {
                        pending.session_id == session_id && matches!(&pending.channel, questions::Channel::Waterfall { rpc_id: id, .. } if *id == rpc_id)
                    })
                });
                if mine {
                    if let Some(dsh) = self.dsh.as_mut() {
                        dsh.pending_question = None;
                    }
                    self.pending_ask_user = None;
                }
            }
            _ => unreachable!("not an interactive DSH frame"),
        }
    }

    fn dsh_interaction_is_current(&self, session: &str, rpc_id: &str) -> bool {
        let Some(dsh) = self.dsh.as_ref() else {
            return false;
        };
        if dsh.current_session() == Some(session) {
            return true;
        }
        // Release this peer's delivery so the host can fall through if no
        // other client answers the background session's interaction.
        if dsh.connected && !rpc_id.is_empty() {
            dsh.send_task(DshTask::DelegateInteraction {
                rpc_id: rpc_id.into(),
            });
        }
        false
    }

    fn handle_dsh_session_status(&mut self, frame: DshFrame) {
        match frame {
            DshFrame::Queue { .. } => {}
            DshFrame::SessionStatus {
                session_id,
                running,
            } => {
                // host 帧面（辅助源）：归约冲突以 turn 帧为准，故只在
                // 无冲突风险时同步（直接赋值，turn 帧随到随覆盖）。
                if let Some(dsh) = self.dsh.as_mut()
                    && dsh.current_session() == Some(session_id.as_str())
                {
                    self.running = running;
                    if !running {
                        dsh.stop_request = None;
                    }
                }
            }
            _ => unreachable!("not a DSH session status frame"),
        }
    }

    /// Gateway 流错误的唯一 UI 归口：暂态重连，契约/请求错误停住。
    fn handle_dsh_stream_error(&mut self, message: String, retryable: bool) {
        let mut flash = None;
        if let Some(dsh) = self.dsh.as_mut()
            && dsh.connected
        {
            dsh.connected = false;
            dsh.stop_request = None;
            self.cancel_requested = false;
            dsh.reconnect_at = retryable.then(|| Instant::now() + DSH_RECONNECT_INTERVAL);
            let suffix = UiMessage::new(if retryable {
                "tui.dsh_reconnecting"
            } else {
                "tui.dsh_restart_hint"
            });
            dsh.banner = Some(
                UiMessage::new("tui.dsh_stream_banner")
                    .arg("message", message)
                    .arg_message("suffix", suffix.clone())
                    .into(),
            );
            flash = Some(UiMessage::new("tui.dsh_stream_status").arg_message("suffix", suffix));
        }
        if let Some(text) = flash {
            self.dismiss_loading_dsh_resume();
            self.invalidate_dsh_file_references();
            self.running = false;
            self.phases.finish();
            self.flash_status(text);
        }
    }

    fn dsh_apply_session_event(&mut self, session_id: String, event: SessionEvent) {
        self.dsh_stage_or_reduce(&session_id, StagedEvent::Journal(event));
    }

    fn dsh_stage_or_reduce(&mut self, session_id: &str, event: StagedEvent) {
        let Some(dsh) = self.dsh.as_mut() else {
            return;
        };
        if dsh.current_session.as_deref() != Some(session_id) {
            return;
        }
        if let StagedEvent::Journal(event) = &event
            && dsh.transcript.gap_before(event).is_some()
        {
            dsh.resync_history(session_id);
        }
        if dsh.history_loading {
            // 整页装载在途（审计 P1-1 竞态腿）：live 帧先暂存——与整页
            // 重建交错应用会造成重复/错序（历史页快照可能不含该帧，
            // 重建又会把已应用的冲掉）。回执到达后统一补放。
            dsh.staged_events.push(event);
            return;
        }
        self.dsh_reduce_staged_event(session_id, event);
    }

    fn dsh_reduce_staged_event(&mut self, session: &str, event: StagedEvent) {
        match event {
            StagedEvent::Journal(event) => self.dsh_reduce_session_event(session, event),
            StagedEvent::Assistant(frame) => self.dsh_reduce_assistant_frame(frame),
        }
    }

    fn dsh_reduce_assistant_frame(&mut self, frame: AssistantStream) {
        let Some(dsh) = self.dsh.as_mut() else { return };
        let kind = match &frame {
            AssistantStream::Chunk { chunk, .. } => chunk["type"].as_str(),
            AssistantStream::Snapshot { chunks, .. } => {
                chunks.last().and_then(|chunk| chunk["type"].as_str())
            }
            _ => None,
        };
        let phase = match kind {
            Some("text-delta") => Some(Phase::Responding),
            Some("reasoning-delta") => Some(Phase::Thinking),
            _ => None,
        };
        if dsh
            .transcript
            .apply_assistant(&mut self.conversation, frame)
            .is_err()
        {
            self.handle_dsh_stream_error("missing DSH assistant stream chunk".into(), true);
        } else if let Some(phase) = phase {
            self.phases.advance(phase);
        }
    }

    /// 单条会话事件的完整归约（session 归属与暂存Redirect由调用方完成）。
    fn dsh_reduce_session_event(&mut self, session_id: &str, event: SessionEvent) {
        let Some(dsh) = self.dsh.as_ref() else { return };
        if dsh
            .transcript
            .last_applied()
            .is_some_and(|seq| event.seq <= seq)
        {
            return;
        }
        let ring_bell = self.dsh_reduce_event_metadata(session_id, &event);
        if event.event_type == "workspace/changes" {
            self.refresh_dsh_changes();
        }
        self.dsh_reduce_event_phase_and_transcript(&event);
        if ring_bell {
            self.notify_completion();
        }
    }

    fn dsh_reduce_event_metadata(&mut self, session_id: &str, event: &SessionEvent) -> bool {
        let Some(dsh) = self.dsh.as_mut() else {
            return false;
        };
        let mut ring_bell = false;
        if event_vocabulary_violation(session_id, event).is_some() {
            dsh.unknown_events += 1;
        }
        match event.event_type.as_str() {
            "session/title" if dsh.projections.get("title").is_none() => {
                if let Some(title) = event.data.get("title").and_then(Value::as_str) {
                    self.session_title = Some(title.to_owned());
                }
            }
            "turn/start" => {
                dsh.stop_request = None;
                self.cancel_requested = false;
                self.running = true;
                self.phases.model_requested();
                dsh.pending_round_start = event
                    .data
                    .get("turn")
                    .and_then(Value::as_u64)
                    .filter(|turn| *turn != 0)
                    .map(|turn| (turn, event.time));
            }
            "turn/end" => {
                dsh.stop_request = None;
                self.running = false;
                self.phases.finish();
                dsh.pending_round_start = None;
                self.cancel_requested = false;
                ring_bell =
                    event.data.pointer("/reason/kind").and_then(Value::as_str) != Some("aborted");
            }
            "request/context" => dsh.apply_request_context(event),
            "request/header" => dsh.apply_request_header(event),
            "workspace/changes" => dsh.change_seq = Some(event.seq),
            _ => {}
        }
        ring_bell
    }

    fn dsh_reduce_event_phase_and_transcript(&mut self, event: &SessionEvent) {
        let Some(dsh) = self.dsh.as_mut() else {
            return;
        };
        match event.event_type.as_str() {
            "assistant/chunk" => {
                match event
                    .data
                    .get("chunk")
                    .and_then(|chunk| chunk.get("type"))
                    .and_then(Value::as_str)
                {
                    Some("text-delta") => self.phases.advance(Phase::Responding),
                    Some("reasoning-delta") => self.phases.advance(Phase::Thinking),
                    _ => {}
                }
            }
            "tool/call" => {
                if let Some(name) = event
                    .data
                    .get("name")
                    .or_else(|| event.data.get("tool"))
                    .and_then(Value::as_str)
                {
                    self.phases.tool_requested(name);
                } else {
                    self.phases.advance(Phase::ExecutingTools);
                }
            }
            _ => {}
        }
        if event.event_type == "assistant/message"
            && let Some(usage) = event.data.get("usage")
        {
            dsh.usage.observe(usage);
        }
        if event.event_type != "session/title" {
            dsh.transcript.apply(&mut self.conversation, event);
        }
        if matches!(event.event_type.as_str(), "turn/start" | "user/message")
            && let Some((turn, started)) = dsh.pending_round_start
        {
            if self.conversation.begin_live_replay_round(turn) {
                if let Ok(started) = u64::try_from(started) {
                    self.conversation.set_live_host_started(started);
                }
                dsh.pending_round_start = None;
            } else if event.event_type == "user/message" {
                dsh.pending_round_start = None;
            }
        }
        if matches!(
            event.event_type.as_str(),
            "assistant/chunk" | "assistant/message" | "tool/call"
        ) {
            dsh.pending_round_start = None;
        }
        if event.event_type == "turn/end" {
            self.conversation.finish_live_round();
        }
        self.dsh_observe_admitted_input(event);
    }

    // ---- 审批/问答弹框（既有类型 + 通道桥接，INV-U9） ----

    fn dsh_open_question(
        &mut self,
        rpc_id: String,
        session_id: String,
        questions: Value,
        wait: Option<crate::dsh::questions::Wait>,
    ) {
        let questions = questions.as_array().cloned().unwrap_or_default();
        if self
            .dsh_start_question(
                questions::Channel::Waterfall { rpc_id, wait },
                session_id,
                questions,
            )
            .is_some()
        {
            self.phases.finish();
            self.notify();
            self.flash_message(UiMessage::new("tui.dsh_question"));
        }
    }

    fn dsh_start_question(
        &mut self,
        channel: questions::Channel,
        session_id: String,
        questions: Vec<Value>,
    ) -> Option<&mut DshPendingQuestion> {
        let first = questions.first()?.clone();
        let dsh = self.dsh.as_mut()?;
        if dsh.pending_question.is_some() || self.pending_ask_user.is_some() {
            return None;
        }
        let (answer_tx, answer_rx) = mpsc::channel();
        self.pending_ask_user = Some(dsh_ask_dialog(first, 0, questions.len(), answer_tx));
        Some(dsh.pending_question.insert(DshPendingQuestion {
            channel,
            session_id,
            questions,
            index: 0,
            answers: Vec::new(),
            answer_rx,
            hidden: None,
        }))
    }

    fn dsh_open_resume_picker(&mut self, current: Option<String>) {
        let Some(dsh) = self.dsh.as_ref().filter(|dsh| dsh.connected) else {
            self.flash_message(UiMessage::new("tui.dsh_connecting"));
            return;
        };
        let request = uuid::Uuid::new_v4();
        let task = DshTask::ListSessions {
            generation: dsh.generation,
            target: SessionListTarget::Resume {
                current: current.clone(),
                request,
            },
        };
        if dsh.tasks.send(task).is_ok() {
            self.session_picker = Some(SessionPicker::loading_dsh(current, request));
        } else {
            self.flash_message(UiMessage::new("tui.dsh_connecting"));
        }
    }

    fn dismiss_loading_dsh_resume(&mut self) {
        if self.session_picker.as_ref().is_some_and(|picker| {
            picker.dsh_list_request().is_some() || picker.dsh_search_pending()
        }) {
            self.session_picker = None;
        }
    }

    pub(super) fn request_dsh_palette_entries(&mut self) {
        let Some(dsh) = self.dsh.as_ref().filter(|dsh| dsh.connected) else {
            return;
        };
        let Some(palette) = &mut self.p1.command_palette else {
            return;
        };
        let request = uuid::Uuid::new_v4();
        palette.dsh_sessions_request = Some(request);
        if let Some(session) = dsh.current_session() {
            palette.dsh_catalog_request = Some(request);
            dsh.send_task(DshTask::Commands {
                session: session.to_owned(),
                generation: dsh.generation,
                target: CommandCatalogTarget::Palette(request),
            });
        }
        dsh.send_task(DshTask::ListSessions {
            generation: dsh.generation,
            target: SessionListTarget::Palette { request },
        });
    }

    fn dsh_palette_sessions_reply(
        &mut self,
        generation: u64,
        request: uuid::Uuid,
        result: Result<Vec<crate::dsh::files::DshSessionRow>, crate::dsh::client::DshApiError>,
    ) {
        let Some(dsh) = self
            .dsh
            .as_ref()
            .filter(|state| state.connected && state.generation == generation)
        else {
            return;
        };
        let Some(palette) = self
            .p1
            .command_palette
            .as_mut()
            .filter(|palette| palette.dsh_sessions_request == Some(request))
        else {
            return;
        };
        palette.dsh_sessions_request = None;
        let Ok(mut rows) = result else {
            self.flash_message(UiMessage::new("tui.dsh_palette_sessions_failed"));
            return;
        };
        if let Some(workspace) = &dsh.workspace_state {
            rows.retain(|row| !workspace.archived_session_ids.contains(&row.session_id));
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.activity_ms));
        palette.add_dsh_sessions(rows);
    }

    fn dsh_show_sessions(
        &mut self,
        generation: u64,
        current: Option<String>,
        request: uuid::Uuid,
        result: Result<Vec<crate::dsh::files::DshSessionRow>, crate::dsh::client::DshApiError>,
    ) {
        if !self.dsh.as_ref().is_some_and(|dsh| {
            dsh.connected
                && dsh.generation == generation
                && dsh.current_session() == current.as_deref()
        }) || self
            .session_picker
            .as_ref()
            .and_then(SessionPicker::dsh_list_request)
            != Some(request)
        {
            return;
        }
        match result {
            Ok(rows) => {
                let mut picker = SessionPicker::new_dsh(rows, current);
                picker.dsh_workspace(
                    self.dsh
                        .as_ref()
                        .and_then(|dsh| dsh.workspace_state.as_ref()),
                );
                self.session_picker = Some(picker);
            }
            Err(error) => {
                self.session_picker = None;
                self.flash_status(error.to_string());
            }
        }
    }

    /// 打开 /resume 选中的已有会话。
    ///
    /// DSH 0.2.2-rc.5 的 `session/create` 只复用仍空白的会话。日志里
    /// 已经有 `turn/start` 时，原会话不动，回执是新铸的空白 id。拿它
    /// 做切换会连上变绿，转录却是空的。恢复本来就直接切到已有 id 再拉
    /// `session/page`，这里走同一条。
    pub(super) fn dsh_adopt_session(&mut self, row: crate::tui::session_picker::DshResumeRow) {
        if self.dsh.is_none() {
            return;
        }
        self.dsh_set_workspace(row.workspace_path);
        self.dsh_switch_session(row.session_id);
    }

    /// 会话 workspace 落位（恢复带回 / /resume 选中行）：常驻状态行改为
    /// 会话项目目录——clat dsh 是宿主的终端客户端（2026-08-24 负责
    /// 人对齐），与 clat 的本地运行目录无关；标题栏第二行读 cwd()
    /// 自然跟随。
    fn dsh_set_workspace(&mut self, cwd: String) {
        if let Some(dsh) = self.dsh.as_mut() {
            dsh.workspace = Some(cwd.clone());
        }
        self.default_status = abbreviate_home(std::path::Path::new(&cwd));
    }

    /// FIX-4/CA-04：清除会话级 workspace（`Restored` 无 cwd）——回落
    /// describe.cwd（宿主进程目录，仅作降级显示与 /new 继承）。
    fn dsh_clear_workspace(&mut self) {
        let fallback = self.dsh.as_mut().map(|dsh| {
            dsh.workspace = None;
            dsh.cwd()
        });
        if let Some(fallback) = fallback {
            self.default_status = abbreviate_home(std::path::Path::new(&fallback));
        }
    }

    pub(super) fn dispatch_dsh_command(&mut self, input: &str) {
        let name = input.split_whitespace().next().unwrap_or_default();
        // Closing this terminal never asks the host. A 401 from another Web
        // client's carrier must not trap /exit in the composer.
        if matches!(name, "/quit" | "/exit") && self.dispatch_dsh_client_command(input) {
            return;
        }
        // 这些操作只属于当前终端：语言、主题、复制、未发送的图片草稿。
        // 普通 CLAT 和 clat dsh 都先在本地处理，不交给任何 Host。
        if self.handle_local_presentation_command(input)
            || self.handle_language_command_text(input)
            || self.handle_attachment_command(input)
        {
            return;
        }
        let connected = self.dsh.as_ref().filter(|dsh| dsh.connected);
        let ready = connected.is_some_and(|dsh| dsh.current_session().is_some());
        if !ready
            && (name == "/help" || matches!(name, "/new" | "/resume") && connected.is_some())
            && self.dispatch_dsh_client_command(input)
        {
            return;
        }
        self.send_dsh_command(input.to_owned(), Some(self.input.generation()));
    }

    fn dispatch_dsh_client_command(&mut self, input: &str) -> bool {
        let input = input.trim();
        if self.handle_local_presentation_command(input)
            || self.handle_language_command_text(input)
            || self.handle_attachment_command(input)
        {
            return true;
        }
        let head = input.split_whitespace().next().unwrap_or_default();
        let args = input[head.len()..].trim();
        let name = head.trim_start_matches('/');
        if self.dispatch_dsh_management(name, args) {
            return true;
        }
        let Some(dsh) = self.dsh.as_mut() else {
            return false;
        };
        match name {
            "quit" | "exit" if args.is_empty() => self.should_quit = true,
            "presets" if args.is_empty() => dsh.send_task(DshTask::Presets {
                generation: dsh.generation,
            }),
            "new" if !args.is_empty() => self.dsh_new_with_preset(args),
            "new" => {
                let cwd = dsh.cwd();
                dsh.send_task(DshTask::Create {
                    session_id: None,
                    cwd: (!cwd.is_empty()).then_some(cwd),
                });
                self.flash_message(UiMessage::new("tui.dsh_creating"));
            }
            "rename" => self.rename_dsh_session(args),
            "resume" if args.is_empty() => {
                let current = dsh.current_session().map(str::to_owned);
                self.dsh_open_resume_picker(current);
            }
            "fork" if args.is_empty() => self.dsh_fork_session(),
            "model" if args.is_empty() => self.open_dsh_models(),
            "perm" | "permission" if args.is_empty() => self.open_dsh_permission_picker(),
            "help" if args.is_empty() => {
                self.discovery.help_commands = dsh_help_commands(self.locale);
                self.info_dialog = Some(InfoDialog::new(InfoDialogKind::Help));
                self.request_dsh_commands(None);
            }
            "perm" if !args.is_empty() => {
                self.send_dsh_command(format!("/permission {args}"), Some(self.input.generation()))
            }
            _ => return false,
        }
        true
    }

    fn dispatch_dsh_management(&mut self, name: &str, args: &str) -> bool {
        match name {
            "questions" => self.open_dsh_continued_questions(args),
            "account" if args.is_empty() => self.open_dsh_account(),
            "mcp" if args.is_empty() => self.open_dsh_mcp(),
            "jobs" if args.is_empty() => self.open_dsh_jobs(),
            "schedule" if args.is_empty() => self.open_dsh_schedule(),
            "plugin" if args.is_empty() => self.open_dsh_plugin_manager(),
            "skill" | "skills" => self.open_dsh_skill_picker(args),
            "web" if args.is_empty() => self.open_dsh_settings(
                crate::dsh::settings::web::SELECTION_NS,
                settings::Scope::Web,
            ),
            "host-settings" => self.open_dsh_settings(args, settings::Scope::All),
            "host-models" if args.is_empty() => self.open_dsh_settings("", settings::Scope::Models),
            _ => return false,
        }
        true
    }

    /// 主视图 Shift+Tab（档位接入 2026-08-23，与 local 的
    /// `cycle_thinking_level` 同键同义）：循环当前模型的档位——
    /// selectModel 携带 reasoningEffort 重选当前模型；落定以 Selected
    /// 回执 / request/header 事件为准（不乐观更新本地，失败不残留）。
    pub(super) fn cycle_dsh_effort(&mut self) {
        let Some(dsh) = self.dsh.as_ref() else {
            return;
        };
        let Some(next) = dsh.next_effort() else {
            self.flash_message(UiMessage::new("tui.dsh_no_efforts"));
            return;
        };
        let (provider, model) = dsh.model_ids.clone();
        self.submit_dsh_model(provider, model, Some(next));
    }

    /// dsh 状态栏右侧段（§2.4：Wallet 隐藏——余额是本地 MonitorService
    /// 对本地 key 的监视，与宿主模型无关；Cache/Context 按 DSH 口径；
    /// 数据缺席整段隐藏，INV-U7 不编数字）。
    pub(in crate::tui) fn dsh_context(&self) -> Option<(u64, u64)> {
        let dsh = self.dsh.as_ref()?;
        if let Some(pressure) = dsh.projections.get("contextPressure") {
            return Some((
                pressure["projectedTokens"]
                    .as_u64()
                    .or_else(|| pressure["pressureTokens"].as_u64())?,
                pressure["contextWindow"].as_u64()?,
            ));
        }
        Some((dsh.usage.context_current(), dsh.context_window?))
    }
    pub(crate) fn dsh_status_segments(&self) -> Vec<String> {
        let Some(dsh) = self.dsh.as_ref() else {
            return Vec::new();
        };
        let mut parts = Vec::new();
        if let Some(percent) = dsh.usage.cache_percent() {
            parts
                .push(self.locale.render(
                    &UiMessage::new("tui.cache_value").arg("cache", format!("{percent}%")),
                ));
        }
        if let Some((current, window)) = self.dsh_context() {
            parts.push(
                self.locale.render(
                    &UiMessage::new("tui.context_value")
                        .arg("current", format_tokens(current))
                        .arg("window", format_tokens(window)),
                ),
            );
        }
        parts
    }
}

/// DSH 单题 → CLAT ask 弹框（多题时题面前缀 `(i/N)`；选项题
/// allow_custom=false、自由题 true——D-1 同款取舍）。
fn dsh_ask_dialog(
    question: Value,
    index: usize,
    total: usize,
    answer_tx: Sender<AskDialogAnswer>,
) -> PendingAskUser {
    let text = question
        .get("question")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let options: Vec<crate::interaction::AskOption> = question
        .get("options")
        .and_then(Value::as_array)
        .map(|options| {
            options
                .iter()
                .map(|option| crate::interaction::AskOption {
                    label: option
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_owned(),
                    description: option
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default();
    let multiple = question["multiSelect"] == true && !options.is_empty();
    let plan = (total == 1
        && question["intent"]["kind"] == "plan-review"
        && question["multiSelect"] != true
        && options.len() <= 2
        && question["intent"]["approve"]
            .as_str()
            .is_some_and(|approve| options.iter().any(|option| option.label == approve)))
    .then(|| question["detail"].as_str())
    .flatten();
    let allow_custom = question["intent"]["kind"] != "approval";
    let mut question_text = if total > 1 {
        format!("({}/{total}) {text}", index + 1)
    } else {
        text.to_owned()
    };
    if let Some(detail) = question["detail"]
        .as_str()
        .filter(|detail| !detail.is_empty())
    {
        question_text.push_str("\n\n");
        question_text.push_str(detail);
    }
    PendingAskUser {
        question: crate::interaction::AskQuestion {
            presentation: None,
            question: question_text,
            options,
            allow_custom,
        },
        answer_tx: AskDialogSender::Dsh(answer_tx),
        checked: multiple.then(Default::default),
        selection: 0,
        custom: None,
        plan_review: None,
        scroll: 0,
        follow_selection: true,
        selected_line: None,
        fullscreen: plan.is_some(),
        max_scroll: 0,
        page_size: 1,
    }
}

fn negotiated_client(port: u16, cookie: Option<&str>) -> DshClient {
    let client = DshClient::new(port);
    match cookie {
        Some(cookie) => client.with_cookie(cookie),
        None => client,
    }
}

impl App {
    fn dsh_reconnect_failed(&mut self, message: String) {
        // 重连尝试失败（审计 P1-3）：复位单飞守卫并重新排程——
        // 否则 reconnecting 永真，自动重连一次失败后永久停摆。
        if let Some(dsh) = self.dsh.as_mut() {
            dsh.reconnecting = false;
            if !dsh.connected {
                dsh.reconnect_at = Some(Instant::now() + DSH_RECONNECT_INTERVAL);
                dsh.banner = Some(
                    UiMessage::new("tui.message_reconnect_failed_value_retrying")
                        .arg("message", (message).to_string())
                        .into(),
                );
            }
        }
        self.flash_message(
            UiMessage::new("tui.message_reconnect_failed_value")
                .arg("message", (message).to_string()),
        );
    }
}

pub(super) fn dsh_help_commands(locale: LocaleContext) -> Vec<CommandInfo> {
    use crate::command::CommandGroup::{Context, Conversation, Meta, Model, Safety};

    [
        ("new", None, "command.new.description", Conversation),
        ("resume", None, "command.resume.description", Conversation),
        ("fork", None, "tui.dsh_fork_description", Conversation),
        (
            "questions",
            None,
            "tui.dsh_questions_description",
            Conversation,
        ),
        (
            "attach-file",
            None,
            "tui.dsh_attach_file_description",
            Context,
        ),
        ("account", None, "tui.dsh_account_description", Model),
        ("presets", None, "tui.dsh_agent_presets_description", Model),
        ("mcp", None, "tui.dsh_mcp_description", Context),
        ("jobs", None, "tui.dsh_jobs_description", Context),
        ("schedule", None, "tui.dsh_schedule_description", Context),
        ("plugin", None, "tui.dsh_plugin_description", Context),
        ("web", None, "tui.dsh_web_description", Context),
        (
            "skills",
            Some("skill"),
            "tui.dsh_skill_description",
            Context,
        ),
        (
            "host-models",
            None,
            "tui.dsh_host_models_description",
            Model,
        ),
        (
            "host-settings",
            None,
            "tui.dsh_host_settings_description",
            Meta,
        ),
        ("rename", None, "command.rename.description", Conversation),
        ("model", None, "command.model.description", Model),
        (
            "perm",
            Some("permission"),
            "tui.dsh_permission_description",
            Safety,
        ),
        ("quit", Some("exit"), "command.quit.description", Meta),
        ("editor", None, "tui.command_editor", Meta),
    ]
    .into_iter()
    .map(|(name, alias, description, group)| CommandInfo {
        name: name.into(),
        aliases: alias.map(str::to_owned).into_iter().collect(),
        description: locale.text(description).into(),
        group,
    })
    .collect()
}

#[cfg(all(test, feature = "runtime-tests"))]
mod tests;
