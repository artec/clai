//! UI-independent application facade and explicit plugin-scope lifecycle.
//!
//! Storage cutover (MP-1): session facts live exclusively in the DSH JSONL
//! logs behind `SessionService`; the control plane is the `~/.clat/` JSON
//! file family (`ControlStorage`) — model settings, credentials, trust,
//! and the multi-workspace registry with per-workspace current-session
//! pointers. Bootstrap is a zero-write preflight; `authorize_and_mount`
//! owns the storage-root lease for the whole Trusted Project lifetime.

use crate::Project;
use crate::control_storage::ControlStorage;
use crate::plugins::services::{
    ConfigStore, HistoryCompactor, McpStatus, MonitorService, ProviderRegistry, SessionTitler,
    StoreError, TodoService,
};
use crate::session::id::SessionId;
use crate::session::use_cases::SessionService;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

/// AG-DOGFOOD-6 R1-F1：utility 证据/展示文本的防御性截断。仅用于 CLAT
/// 自有的 SessionError/IO 文本（磁盘与路径信息）；provider 错误正文一概
/// 不进此路径——它们在 utility 层就被收敛为 `UtilityFailure` 类别码。
pub(crate) fn bounded_reason(reason: &str) -> String {
    reason.chars().take(160).collect()
}

pub(crate) mod acp;
mod bootstrap;
mod enhancement_features;
use enhancement_features::{ImageToolPort, InstructionPort};
mod followups;
mod history;
pub use followups::{FollowupReply, PreparedFollowups};
mod jobs;
mod telemetry;
pub use jobs::*;
mod automatic;
mod automatic_recovery;
mod briefing;
mod publication;
pub(crate) mod remote_attachments;
mod remote_memory;
mod remote_schedules;
pub(crate) use automatic::AutomaticRequest;
mod schedules;
pub use schedules::*;
mod web;
pub use history::*;
pub use web::{FetchProvider, WebSettingsEdit, WebSettingsView};
mod builtin_config;
mod capabilities;
mod changes;
mod compaction;
mod composition;
mod content_views;
mod context;
mod development;
mod discovery;
mod execution_features;
mod features;
pub(crate) mod prompts;
mod user_images;
pub use development::{DevelopmentService, GitModel, OperationView};
pub use features::{BuiltinAvailability, BuiltinAvailabilityMap};
pub(crate) use user_images::DraftImages;
mod files;
mod library;
mod mcp_management;
mod model_activation;
mod session_organization;
mod skill_management;
mod task_acceptance;
#[cfg(test)]
mod task_acceptance_tests;
mod task_directory;
mod task_recovery;
#[cfg(test)]
mod task_recovery_tests;
mod workflow;
pub use crate::plan_mode::documents::PlanDocument;
pub(crate) use workflow::model_requests::{ModelRequestPort, RequestKind};
pub(crate) use workflow::state::{Handoff, WorkflowState};
pub(crate) use workflow::workflow_error;
pub use workflow::{WorkflowIntent, WorkflowRequest};
mod host_activity;
mod workspace_directory;
mod worktree;
pub use changes::{WorkspaceChanges, WorkspaceDiff, WorkspaceReview};
pub use discovery::{InteractionCatalog, InteractionCommand};
pub use files::FileBrowser;
pub(crate) mod account_allowances;
mod console_quota;
#[cfg(test)]
mod context_tests;
mod dto;
#[cfg(test)]
mod goal_tests;
mod host;
mod host_storage;
#[cfg(test)]
mod host_tests;
mod inputs;
#[cfg(test)]
mod language_intelligence_tests;
#[cfg(test)]
mod memory_tests;
mod model_settings;
mod plugin_control;
mod rewind;
pub use model_settings::{
    ModelProfileEdit, ModelRouteView, ModelSettingsView, ModelSetupOperation, ModelSetupView,
    UtilitySettingsEdit, UtilitySettingsView,
};
use plugin_control::missing_builtin;
#[cfg(test)]
mod plan_mode_tests;
mod remote_control;
mod run_admission;
mod run_context;
mod run_execution;
mod run_lifecycle;
#[cfg(test)]
mod skills_tests;
mod steer_reception;
pub use steer_reception::{SteerReceptionEvent, SteerReceptionPhase, SteerReceptionVerdict};
#[cfg(test)]
mod subagent_tests;
mod suggestion;
mod target_run;
mod target_services;
#[cfg(test)]
mod tests;
mod threads;
mod title;
mod trusted;
#[cfg(test)]
mod utility_tests;
mod vision_probe;

pub use crate::control_storage::WorkspaceUpdate;
pub use crate::input::{InputDraft, PendingInputEdit, PendingInputView, PendingInputsView};
pub use bootstrap::{BootstrapApplication, ProjectAuthorization};
pub use compaction::{CompactHandle, CompactReport};
pub use content_views::{GoalViewDto, MemoryEntryDto, MemoryOverviewDto, SubagentStatusDto};
pub use dto::{
    ContextEstimateSnapshot, ContextSkillDiagnostic, McpServerInfoDto, McpStatusDto,
    MessageOutlineDto, ProjectSnapshot, RunModelSnapshot, SessionSnapshot, SkillEntryDto,
    SkillsOverviewDto, WORKBENCH_RECENT_INPUTS_LIMIT, WorkbenchModelSnapshot,
    WorkbenchProjectSnapshot, WorkbenchSessionSnapshot, WorkbenchSnapshot, WorkspaceInfo,
};
pub use host::HostApplication;
pub(crate) use remote_control::{
    RemoteChatReadiness, RemoteChatStatus, RemoteChatTicket, RemoteDeliveryDisposition,
    RemoteNewChatOutcome, RemotePromptStartOutcome, RemoteSteerOutcome,
};
pub use run_execution::RunHandle;
pub use run_lifecycle::{
    ApplicationRunDone, ApplicationRunFailure, ApplicationRunRequest, ApplicationRunResult,
    RecalledSteering, RenameOutcome, SteerOutcome,
};
pub use suggestion::{PreparedPromptSuggestion, PromptSuggestion};
pub(crate) use threads::{EXIT_JOIN_GRACE, join_with_grace};
pub use vision_probe::{VisionProbeHandle, VisionProbeOutcome, VisionProbeReport};
pub use workspace_directory::WorkspaceDirectoryEntry;

/// Frontend-local window metadata kept outside the stable public snapshot
/// DTOs. Full consumers keep their existing shapes and semantics.
pub struct HistoryWindow<T> {
    pub snapshot: T,
    pub has_more: bool,
}

use title::TitleWorker;

// Narrow compatibility DTO port for the read-only DSH projection. Frontends
// name the Application boundary, never the control-storage owner module.
pub use crate::control_storage::workspace::WorkspaceFile as DshWorkspaceFile;

mod error;
pub use error::ApplicationError;
use error::session_error;

/// 压缩进度事件负载。`Started` 表示压缩已启动；`Finished` 携带结果
/// 说明与成功标志——成功 = 摘要事件族 + replace 已耐久落盘。失败、
/// 降级或 nothing-to-compact 均为 `succeeded: false`：前端不得据此
/// 丢弃仍有效的上下文水位（TUI-L05）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompactionStatus {
    Started,
    Finished {
        note: crate::i18n::PresentedText,
        succeeded: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApplicationEvent {
    BackgroundJobChanged {
        job: Box<crate::background_jobs::JobView>,
    },
    /// Root-global model settings changed. Contains no configuration or secrets.
    ModelsUpdated,
    MonitorUpdated(Option<String>),
    /// 自动压缩的结果提示；绝不携带 RunEvent 语义（协议冻结）。
    CompactionUpdated(CompactionStatus),
    /// A committed summary, sent after its existing journal family is durable.
    CompactionRecorded {
        session: crate::SessionId,
        seq: u64,
        summary: String,
        disclosure: crate::session::replay::CompactionDisclosure,
    },
    /// 会话标题变化（自动命名/用户改名落盘成功后广播一次）。前端据此
    /// 刷新标题显示，无需重新拉快照。
    TitleUpdated {
        title: String,
    },
    /// The session's durable presentation summary was updated.
    ConversationSummaryUpdated {
        session_id: crate::SessionId,
    },
    /// A4-1（W1-21）：MCP/WASM 启动落定时的失败一次性响亮通知
    ///（详情在 /mcp 面板）。绝不携带 RunEvent 语义（协议冻结）。
    McpStartupNotice {
        failures: usize,
    },
    /// User-level LSP configuration was invalid at project mount. This is a
    /// one-shot frontend notice; diagnostics remain available from the service.
    LanguageIntelligenceNotice {
        message: String,
    },
    /// A run-owned background process settled. Raw process output and command
    /// text stay in ProcessService/tool results; this notice is metadata only.
    ProcessFinished {
        session_id: u64,
        exit_code: Option<i32>,
        signal: Option<String>,
        timed_out: bool,
        cancelled: bool,
        terminated: bool,
    },
    /// VP-1：custom 一次性视觉探针（`/vision-probe`）的判定通知。
    /// Pass 且配置为 custom 时能力覆盖位已随写盘；证据另落
    /// vision-probe-log.jsonl。绝不携带 RunEvent 语义（协议冻结）。
    VisionProbeNotice {
        report: VisionProbeReport,
    },
    /// 前台伴生快模型即时接待与智能分流事件（临时态，绝不写入主会话 journal）。
    SteerReception(SteerReceptionEvent),
}

pub struct TrustedProjectApplication {
    development: Option<Arc<crate::development::DevelopmentService>>,
    web: Option<Arc<crate::web_tools::WebService>>,
    history: Option<Arc<crate::session_query::SessionQueryService>>,
    jobs: Option<Arc<crate::background_jobs::JobRegistry>>,
    scheduler: Option<Arc<crate::scheduler::SchedulerService>>,
    project: Project,
    composition: composition::TrustedProjectComposition,
    sessions: Arc<SessionService>,
    control: Arc<ControlStorage>,
    /// Process-local, core-owned pre-admission image staging. Clipboard bytes
    /// never become frontend-owned temp paths outside this scope.
    draft_images: crate::application::DraftImages,
    config: Arc<dyn ConfigStore>,
    providers: Arc<ProviderRegistry>,
    /// 进程内跨 Run 共享的模型故障熔断器（仅在启用故障自动转移时使用）。
    circuit_breaker: run_execution::failover::ModelCircuitBreaker,
    /// Frozen tool registry: `request/header.tools` reads what the model
    /// actually sees (audit P1-14).
    tools: Arc<crate::tool::ToolRegistry>,
    tool_pipeline: Arc<crate::tool::ToolExecutionPipeline>,
    /// Frozen prompt registry: `request/header.system` reads the resolved
    /// instructions (audit P1-14).
    prompts: Arc<crate::plugins::services::PromptRegistry>,
    /// Cached scope-aware project instructions. The service is owned by the
    /// internal plugin; Application only restores its source scopes from the
    /// durable request/header when sessions change.
    dynamic_instructions: InstructionPort,
    process_service: Arc<crate::process::ProcessService>,
    plan_mode: Option<Arc<crate::plan_mode::PlanModeService>>,
    workflow: Arc<WorkflowState>,
    tool_access: Arc<crate::tool::ToolAccessSlot>,
    /// Current-run visual attachment/scratch authority. The tool registry is
    /// project-owned, while this slot is reset at every run boundary.
    view_image: ImageToolPort,
    skills: Option<Arc<crate::skills::SkillsService>>,
    skill_catalog: Option<Arc<crate::skills::SkillCatalogSlot>>,
    /// `/skill <name>` 武装的一次性显式调用（SC-2，INV-SC-4：只是提示侧
    /// 指令，不带来新权力）。run 边界消费一次；会话切换与 `/new` 清除
    /// （草稿不跨会话）；不持久化——重启后不再武装，与 goal 武装位同
    /// 纪律。
    invoked_skill: Option<String>,
    /// Explicit, local knowledge service. Mutations are user-only Application
    /// APIs; runs consume immutable bounded injections.
    memory: Option<Arc<crate::memory::MemoryService>>,
    /// Event-sourced same-session goal state. Only the activation bit is
    /// process-local and is reset on every session boundary.
    goal: Option<Arc<crate::goal::GoalService>>,
    task: Option<Arc<crate::task::TaskService>>,
    /// Default-off, process-local gate and bounded run binding for fixed-role
    /// read-only children.
    subagents: Option<Arc<crate::subagent::SubagentService>>,
    /// Frozen command registry（`core.commands`）：斜杠命令的唯一语义
    /// 源，前端经 `dispatch_command` 触达（INV-C1）。
    commands: Arc<crate::command::CommandRegistry>,
    /// 插件宿主桥（sampling/elicitation 的传输无关层）：MCP 服务器发
    /// 起的服务端请求经此过权限门、记账与问答；上下文按 run 安装
    /// （INV-S1，镜像 asker_slot 姿势）。
    plugin_host: Arc<crate::plugin_host::PluginHostBridge>,
    agent: Arc<dyn crate::plugins::services::AgentRuntime>,
    mcp_status: Arc<McpStatus>,
    monitor: Option<Arc<dyn MonitorService>>,
    /// 可选服务：最小 Catalog（无 CompactionPlugin）下为 None。
    compactor: Option<Arc<dyn HistoryCompactor>>,
    pruner: Option<Arc<crate::plugins::ResultPruner>>,
    output_shield: Option<Arc<dyn crate::plugins::services::ToolOutputShield>>,
    image_offload: Option<Arc<crate::plugins::ImageOffloadPolicy>>,
    /// 可选服务：最小 Catalog（无 TodoPlugin）下为 None。
    todo: Option<Arc<TodoService>>,
    /// 可选服务：最小 Catalog（无 SessionTitlePlugin）下为 None。
    titler: Option<Arc<dyn SessionTitler>>,
    utility: Option<Arc<crate::plugins::UtilityRuntime>>,
    /// 可选 L2 DeepSeek 模型家族服务：仅在 `builtin.deepseek` 启用且当前路由为 DeepSeek 家族时生效。
    deepseek: Option<Arc<crate::plugins::deepseek::DeepSeekFamilyService>>,
    /// 单 worker + 容量 1 的旁路标题队列。enqueue 永不阻塞 run，Scope
    /// close 取消并 join 唯一线程——运行期不存在 detached title 任务。
    /// 例外（2026-08-19 退出延迟修复）：进程退出路径上 join 有
    /// EXIT_JOIN_GRACE 上限，超时放弃（见 `join_with_grace`）——放弃
    /// 等价于一次失败的自动命名（INV-F 静默语义），线程随进程回收。
    followups: Arc<Mutex<followups::FollowupStore>>,
    run_activity: Arc<Mutex<steer_reception::LiveRunActivity>>,
    steer_receptions: Arc<steer_reception::SteerReceptionCoordinator>,
    title_worker: Option<TitleWorker>,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<ApplicationEvent>>>>,
    /// Invalid user-level LSP configuration notice, delivered to the first
    /// frontend subscriber after mount instead of being broadcast before any
    /// subscriber exists. Config is not watched in v1, so this is one-shot.
    language_startup_notice: Arc<Mutex<Option<String>>>,
    /// 当前工作区（MP-1）：realpath 规范形——workspace 身份、会话 bucket
    /// （project_key 正向编码）与信任键的统一推导源。
    canonical_root: PathBuf,
    /// 当前工作区在注册表里的 id（None = 尚未注册——首条耐久会话落盘
    /// 或恢复旧会话时惰性注册）。
    workspace_id: Option<String>,
    /// The current-session selection mirror (the workspace record's
    /// `activeSessionId` is authoritative; None = Fresh).
    selection: Option<SessionId>,
    /// No run has dispatched in the current session within this process
    /// (mount/switch//new set it): the first dispatch appends
    /// `request/header` with `initial` (nothing journaled yet) or
    /// `resume` (a reopened session — the catalog always marks the
    /// reopen boundary, equality dedupe applies only to a continuing
    /// session).
    fresh_session_open: bool,
    /// The request/header body already journaled for the current session
    /// (catalog §2.7: an unchanged header appends nothing; a change
    /// appends `reason: "change"`). Seeded from the log's requestHeader
    /// projection on resume; updated only after a run really prepares.
    emitted_request_header: Option<Value>,
    /// Mount-time diagnostic (e.g. an unresolvable workspace pointer);
    /// surfaced by the frontend after it subscribes.
    startup_diagnostic: Option<String>,
    transient_inputs: inputs::TransientInputs,
    active_run: Option<RunHandle>,
    active_remote_route: Option<crate::remote::RemoteRoute>,
    active_compaction: Option<CompactHandle>,
    /// VP-1：进行中的视觉探针句柄（同一时刻至多一个；重启/新会话不
    /// 保留——探针是一次性动作，判定经事件回流后句柄即退役）。
    active_vision_probe: Option<VisionProbeHandle>,
    /// 权限档位共享 cell（P3）：`permission_mode()`/`set_permission_mode`
    /// 的存储；ModeSource::Shared 的策略委托逐检查读取。Classic 模式
    /// （exec）下 cell 存在但无策略读它——写它无效果。
    permission_mode: Arc<std::sync::RwLock<crate::permission::PermissionMode>>,
    /// 档位系统是否对本 Application 生效（TUI true / exec false）：
    /// 决定系统指令是否注入档位说明。
    permission_modes_enabled: bool,
    /// ask-user 前端插槽：与 `ask_user` 工具共享，每次 run 启动时按
    /// 请求装入（前端 Some / headless None）。
    asker_slot: Arc<crate::interaction::AskUserSlot>,
    /// Shared host control-plane owner; released after this project's fields.
    host_storage: Arc<host_storage::HostStorage>,
    #[cfg(any(test, feature = "test-support"))]
    fail_next_run_spawn: bool,
    #[cfg(test)]
    fail_next_run_start_receive: bool,
}

fn broadcast_to(
    subscribers: &Arc<Mutex<Vec<mpsc::Sender<ApplicationEvent>>>>,
    event: ApplicationEvent,
) {
    if let Ok(mut subscribers) = subscribers.lock() {
        subscribers.retain(|sender| sender.send(event.clone()).is_ok());
    }
}

fn store_error(error: StoreError) -> ApplicationError {
    ApplicationError::new(error.to_string())
}

#[cfg(test)]
#[path = "application/phase8_history_tests.rs"]
mod phase8_history_tests;

#[cfg(test)]
#[path = "application/phase8_maintenance_tests.rs"]
mod phase8_maintenance_tests;

#[cfg(all(test, feature = "runtime-tests"))]
#[path = "application/test_support/reliability/mod.rs"]
mod reliability_tests;
