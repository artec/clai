mod acp;
pub(crate) mod activation;
#[cfg(test)]
#[path = "test_support/agent_eval.rs"]
mod agent_eval;
pub mod application;
mod command;
mod control_storage;
pub mod demo;
mod development;
mod draft;
pub mod event;
pub mod exec;
pub mod goal;
mod host_client;
mod i18n;
pub(crate) mod im;
mod input;
mod interaction;
mod language_intelligence;
mod legal;
mod mcp;
pub mod media;
pub mod memory;
pub mod message;
pub mod model;
mod native_tools;
mod permission;
mod plan_mode;
mod plugin;
pub mod plugin_cli;
mod plugin_host;
mod plugins;
pub mod presets;
mod private_fs;
mod process;
pub mod project;
mod project_instructions;
mod providers;
mod redact;
mod remote;
pub mod run;
mod rust_support;
mod sandbox;
mod scheduler;
mod search;
pub mod serve;
mod skills;
pub mod subagent;
pub mod task;
// DSH-compatible session stack (docs/todo/dsh-session-persistence.md):
// session facts live exclusively in these logs since the stage-5 cutover.
// Format-documentation items (catalog constants, layout helpers) exceed the
// current production surface; they stay as the compatibility reference.
mod background_jobs;
#[allow(dead_code)]
pub(crate) mod session;
mod session_query;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;
mod tool;
pub mod upgrade;
mod view_image;
mod web_tools;
mod wire;

pub use application::{
    ApplicationError, ApplicationEvent, ApplicationRunDone, ApplicationRunFailure,
    ApplicationRunRequest, ApplicationRunResult, BootstrapApplication, CompactHandle,
    CompactReport, CompactionStatus, ContextEstimateSnapshot, ContextSkillDiagnostic,
    InteractionCatalog, InteractionCommand, McpServerInfoDto, McpStatusDto, MessageOutlineDto,
    ProjectAuthorization, ProjectSnapshot, RecalledSteering, RenameOutcome, RunHandle,
    RunModelSnapshot, SessionSnapshot, SkillEntryDto, SkillsOverviewDto, SteerOutcome,
    SteerReceptionEvent, SteerReceptionPhase, SteerReceptionVerdict, TrustedProjectApplication,
    VisionProbeHandle, VisionProbeOutcome, VisionProbeReport, WORKBENCH_RECENT_INPUTS_LIMIT,
    WorkbenchModelSnapshot, WorkbenchProjectSnapshot, WorkbenchSessionSnapshot, WorkbenchSnapshot,
    WorkspaceChanges, WorkspaceDiff, WorkspaceReview,
};
pub use command::{CommandError, CommandGroup, CommandInfo, CommandOutcome};
pub use control_storage::ModelProfileSummary;
pub use event::{EventSink, ModelOutcome, RunEvent};
pub use interaction::{AskAnswer, AskOption, AskQuestion, UserAsker};
pub use message::{
    AdmissionReceipt, AdmissionState, AttachmentDescriptor, ClientMessageId, CommittedAdmission,
    ContentBlock, DraftScope, DraftTarget, MessageContent, PendingMessage, ToolResultContent,
};
pub use model::{
    CancelToken, CompactionOverrides, ContentPart, FinishReason, ImageRequestPolicy, Modality,
    Model, ModelCapabilities, ModelConfig, ModelError, ModelErrorKind, ModelEvent, ModelEventSink,
    ModelFactory, ModelFamily, ModelItem, ModelOptions, ModelOverrides, ModelProtocol,
    ModelRequest, ModelResponse, ModelVendor, Override, ProviderCredentials, ProviderDescriptor,
    ProviderFieldDescriptor, ProviderFieldKind, ProviderState, RetryHint, SystemPromptUpdateMode,
    ThinkingLevel, ToolUpdateMode, Usage, apply_thinking_level, default_thinking_level,
    effective_thinking_level, endpoint_vendor, model_thinking_levels, next_thinking_level,
    next_thinking_level_for, thinking_display, thinking_levels,
};
pub use permission::{
    AllowAll, InteractivePermissionPolicy, ModePolicy, PermissionApprover, PermissionDecision,
    PermissionMode, PermissionPolicy, PermissionRequest, PermissionRestriction, SafeByDefault,
    WriteScope, escalation_targets, mode_allows, mode_decision, mode_guidance, mode_write_scope,
};
pub use presets::{MODEL_PRESETS, ModelPreset, preset_by_id};
pub use project::Project;
pub(crate) use run::Run;
pub use run::{RunError, RunOutput};
pub(crate) use session::id::SessionId;
pub(crate) use session::use_cases::SessionSummary;
pub use tool::{
    PreparedTool, Tool, ToolCall, ToolCapability, ToolDefinition, ToolEffect, ToolError, ToolResult,
};
pub(crate) use tool::{ToolExecutionPipeline, ToolRegistry};

#[doc(hidden)]
pub mod client_ports;

/// Internal single-binary restricted-token runner. Not a client or plugin API.
#[cfg(windows)]
#[doc(hidden)]
pub fn run_windows_sandbox_internal(args: Vec<std::ffi::OsString>) -> u32 {
    sandbox::windows::run_internal(args)
}
