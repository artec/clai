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
}
