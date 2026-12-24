//! Built-in plugins assembled by the explicit catalogs: tools, providers,
//! MCP/WASM adapters, permissions, prompts, commands, compaction, todo,
//! titles, monitor — capabilities are plugins over the `plugin/` kernel.

mod context;
pub(crate) mod extension_status;
use context::{context_inspector, goal, instructions, memory, plan_mode, prompt, skills};
pub(crate) mod conversation;
use conversation::{compaction, pruner, title, todo, utility};

mod agent;
mod commands;
pub(crate) mod deepseek;
pub(crate) mod inventory;
mod language_intelligence;
mod mcp;
mod monitor;
mod permission;
pub(crate) mod process;
pub(crate) mod providers;
mod run_scope;
mod search;
pub(crate) mod services;
mod storage;
mod subagent;
mod tools;
mod view_image;
mod wasm;

#[cfg(test)]
mod tests;

pub(crate) use agent::{DefaultAgentPlugin, ToolPipelinePlugin};
pub(crate) use commands::{BuiltinCommandsPlugin, CommandsPlugin};
pub(crate) use compaction::{CompactionPlugin, compaction_recommended};
pub(crate) use context::runtime_packs;
pub(crate) use context_inspector::ContextInspectorPlugin;
pub(crate) use conversation::image_offload::{CompactionImageOffloadPlugin, ImageOffloadPolicy};
pub(crate) use conversation::output_shield::OutputShieldPlugin;
pub(crate) use deepseek::DeepSeekPlugin;
pub(crate) use goal::GoalPlugin;
pub(crate) use instructions::ProjectInstructionsPlugin;
pub(crate) use language_intelligence::LanguageIntelligencePlugin;
pub(crate) use mcp::McpAdapterPlugin;
pub(crate) use memory::MemoryPlugin;
pub(crate) use monitor::MonitorPlugin;
pub(crate) use permission::DefaultPermissionPlugin;
pub(crate) use plan_mode::PlanModePlugin;
pub(crate) use process::{ExecToolsPlugin, ProcessServicePlugin, SandboxPlugin};
pub(crate) use prompt::{DefaultPromptPlugin, PromptRegistryPlugin, ReplyLinksPlugin};
pub(crate) use providers::{
    DeepSeekMessagesPlugin, OpenAiCompatiblePlugin, OpenAiResponsesPlugin, ProviderRegistryPlugin,
};
pub(crate) use pruner::ResultPruner;
pub(crate) use pruner::{THRESHOLD_CHARS, ToolResultPrunerPlugin};
pub(crate) use run_scope::RunScopePlugin;
pub(crate) use search::SearchPlugin;
#[cfg(test)]
pub(crate) use search::SearchTool;
pub(crate) use skills::SkillsPlugin;
pub(crate) use storage::{ProjectControlStoragePlugin, SessionPersistencePlugin};
pub(crate) use subagent::SubagentPlugin;
pub(crate) use title::SessionTitlePlugin;
#[cfg(test)]
pub(crate) use title::test_support::test_titler;
pub(crate) use todo::{TODO_WORKFLOW_GUIDANCE, TodoPlugin};
pub(crate) use tools::{
    NativeInteractionToolsPlugin, NativeReadToolsPlugin, NativeWriteToolsPlugin, ToolRegistryPlugin,
};
pub(crate) use utility::{CompanionUtilityPlugin, UtilityRuntime};
pub(crate) use view_image::ViewImagePlugin;
pub(crate) use wasm::WasmAdapterPlugin;

use crate::plugin::Plugin;
use crate::{CancelToken, PermissionApprover};
use std::sync::Arc;

/// The run scope mounts a fixed catalog (cancel + approver resources). The
/// Trusted Project catalog is hidden behind `TrustedProjectComposition`,
/// which consumes the control-plane and session-service handles created by
/// `authorize_and_mount` and exposes only typed application ports.
pub(crate) fn run_catalog(
    cancel: CancelToken,
    approver: Arc<dyn PermissionApprover>,
) -> Vec<Arc<dyn Plugin>> {
    vec![Arc::new(RunScopePlugin::new(cancel, approver))]
}

#[cfg(test)]
pub(crate) use permission::network_test_factory;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use permission::network_test_factory_with_access;

pub(crate) use process::acceptance::{
    command_observation, command_plan, prior_command_matches, task_checkers,
};

pub(crate) use conversation::output_shield::execution_tool as target_output_shield_tool;
pub(crate) use goal::execution_tool as target_goal_tool;
pub(crate) use instructions::execution_observer as target_instruction_observer;
pub(crate) use permission::execution_factory as target_permission_factory;
pub(crate) use plan_mode::execution_tool as target_plan_tool;
pub(crate) use todo::execution_tool as target_todo_tool;

pub(crate) use conversation::compaction::CompactionCandidate;
#[cfg(all(test, feature = "runtime-tests"))]
pub(crate) use conversation::compaction::directive_for_test;
pub(crate) use conversation::compaction::plan::CompactionPlan;
#[cfg(test)]
pub(crate) use conversation::compaction::valid_checkpoint_structure;
#[cfg(test)]
pub(crate) use conversation::compaction::{checkpoint_body, frame_checkpoint};

#[cfg(all(test, feature = "runtime-tests"))]
pub(crate) use conversation::compaction::{harness2_compactor, harness2_default_guidance};
