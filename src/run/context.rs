//! Request-boundary maintenance; persistence and summarization stay outside the loop.
use crate::model::{ModelItem, ModelOptions, Usage};
use crate::tool::ToolDefinition;

pub(crate) trait RequestContextManager: Send {
    fn stage_request(&mut self, _snapshot: &crate::plugins::services::RuntimeSnapshot) {}
    fn flush_request(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn observe(
        &mut self,
        _instructions: Option<&str>,
        _items: &[ModelItem],
        _tools: &[ToolDefinition],
        _usage: &Usage,
        _tail_tokens: u64,
    ) {
    }
    fn failed_capacity_attempt(
        &mut self,
        _kind: crate::model::ModelErrorKind,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Return true only after durable maintenance changed this request.
    fn recover(
        &mut self,
        _kind: crate::model::ModelErrorKind,
        _items: &mut Vec<ModelItem>,
        _usage: &mut Usage,
        _instructions: Option<&str>,
        _definitions: &[ToolDefinition],
        _options: &ModelOptions,
    ) -> Result<bool, String> {
        Ok(false)
    }
    /// PR-12：面向目标故障转移模型的容量预压缩（按目标模型的窗口与压缩策略计算压透目标）。
    #[allow(clippy::too_many_arguments)]
    fn recover_for_target(
        &mut self,
        _target_config: &crate::model::ModelConfig,
        items: &mut Vec<ModelItem>,
        usage: &mut Usage,
        instructions: Option<&str>,
        definitions: &[ToolDefinition],
        options: &ModelOptions,
    ) -> Result<bool, String> {
        self.recover(
            crate::model::ModelErrorKind::ContextCapacity,
            items,
            usage,
            instructions,
            definitions,
            options,
        )
    }
    /// Whether the last maintenance call rewrote model-visible history.
    /// Only a durable history change invalidates the Run's read-evidence cache:
    /// reading previously seen bytes again can be essential after compaction.
    fn take_history_change(&mut self) -> bool {
        false
    }
    /// 估算本次请求的输入 token（含端点回传思考链与会话校准锚点），供输出上限适配使用。
    fn measure_input(
        &self,
        instructions: Option<&str>,
        items: &[ModelItem],
        definitions: &[ToolDefinition],
        options: &ModelOptions,
    ) -> u64 {
        crate::model::estimate_request_tokens(instructions, items, definitions)
            .saturating_add(options.request_overhead_tokens())
    }
    /// Update only after durable admission. Usage also survives a failed update.
    fn maintain(
        &mut self,
        items: &mut Vec<ModelItem>,
        usage: &mut Usage,
        instructions: Option<&str>,
        definitions: &[ToolDefinition],
        options: &ModelOptions,
    ) -> Result<(), String>;
    /// 故障转移切换模型后同步更新上下文管理器的路由配置与凭证，并按新模型硬容量门控首请求。
    fn switch_model(
        &mut self,
        _config: &crate::model::ModelConfig,
        _credentials: &crate::model::ProviderCredentials,
    ) {
    }
}

/// 单步内故障转移事件载荷，供 live `RunEvent::ModelFailover` 与持久化审计事件复用。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ModelFailoverNotice {
    pub from_model: String,
    pub to_model: String,
    pub reason_kind: String,
    pub attempt: usize,
    pub skipped: Vec<(String, String)>,
}

/// 故障转移切换后的目标模型与关联运行态快照。
pub(crate) struct FailoverTarget {
    pub model: Box<dyn crate::model::Model>,
    pub model_options: ModelOptions,
    pub capabilities: crate::model::ModelCapabilities,
    pub context_window: Option<u32>,
    pub serving_model: crate::plugins::services::ServingModel,
    pub tool_access: Option<crate::tool::ToolAccessPolicy>,
    pub tool_definitions: Option<std::sync::Arc<[ToolDefinition]>>,
    pub config: crate::model::ModelConfig,
    pub credentials: crate::model::ProviderCredentials,
    /// PR-12：当目标路由上下文窗口小于当前估算请求时为 `true`，要求切换前先执行强制压缩。
    pub needs_pre_switch_compaction: bool,
    pub notice: ModelFailoverNotice,
}

/// 可选的运行时故障转移端口：由核心 `Run` 在 `!delivered && !cancelled` 边界调用。
pub(crate) trait ModelFailover: Send {
    /// 启动前预检：若当前路由在进程内熔断器中处于 `Open` 且存在健康兼容备选，直接切走。
    fn select_initial(
        &mut self,
        instructions: Option<&str>,
        items: &[ModelItem],
        definitions: &[ToolDefinition],
        options: &ModelOptions,
        tool_access: &crate::tool::ToolAccessPolicy,
    ) -> Option<FailoverTarget>;

    /// 单步请求失败后的故障转移判定（仅当未交付输出且未取消时调用）。
    #[allow(clippy::too_many_arguments)]
    fn failover_on_error(
        &mut self,
        error: &crate::model::ModelError,
        delivered: bool,
        instructions: Option<&str>,
        items: &[ModelItem],
        definitions: &[ToolDefinition],
        options: &ModelOptions,
        tool_access: &crate::tool::ToolAccessPolicy,
    ) -> Option<FailoverTarget>;

    /// 请求成功（非 Cancelled/Error）时通知熔断器记 Success 并释放半开探测权。
    fn record_success(&mut self);

    /// 请求被取消时释放可能持有的半开探测权，绝不计为失败。
    fn record_cancelled(&mut self);

    /// PR-12：预压缩成功后原子提交延迟的路由切换（更新 recorder/subagent/plugin_host 与当前路由）。
    fn commit_pre_switch(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// PR-12：预压缩失败后中止候选切换，释放可能占用的半开探测权而不污染原路由状态。
    fn abort_pre_switch(&mut self) {}
}
