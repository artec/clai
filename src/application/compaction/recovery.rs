//! Capacity recovery for image-capacity and context-capacity provider rejections.
//! Never guesses or mutates the configured context window; shrinks existing history only.
use super::*;
use crate::model::{ModelErrorKind, ModelItem, ModelOptions, Usage};
use crate::tool::ToolDefinition;

impl ActiveContext {
    pub(super) fn recover_capacity(
        &mut self,
        kind: ModelErrorKind,
        items: &mut Vec<ModelItem>,
        usage: &mut Usage,
        instructions: Option<&str>,
        definitions: &[ToolDefinition],
        options: &ModelOptions,
    ) -> Result<bool, String> {
        if self.cancel.is_cancelled() {
            return Ok(false);
        }
        match kind {
            ModelErrorKind::ImageCapacity => {
                self.boundary()?;
                let count =
                    self.maintain_images(items, instructions, definitions, options, true)?;
                self.history_changed |= count > 0;
                self.notify_maintenance(0, count);
                Ok(count > 0)
            }
            ModelErrorKind::ContextCapacity => {
                self.recover_context_capacity(items, usage, instructions, definitions, options)
            }
            _ => Ok(false),
        }
    }

    fn recover_context_capacity(
        &mut self,
        items: &mut Vec<ModelItem>,
        usage: &mut Usage,
        instructions: Option<&str>,
        definitions: &[ToolDefinition],
        options: &ModelOptions,
    ) -> Result<bool, String> {
        let budget_config = self.config.clone();
        self.recover_context_capacity_for_budget(
            &budget_config,
            items,
            usage,
            instructions,
            definitions,
            options,
        )
    }

    pub(super) fn recover_context_capacity_for_budget(
        &mut self,
        budget_config: &ModelConfig,
        items: &mut Vec<ModelItem>,
        usage: &mut Usage,
        instructions: Option<&str>,
        definitions: &[ToolDefinition],
        options: &ModelOptions,
    ) -> Result<bool, String> {
        self.boundary()?;
        let pruned = self.prune_results(items)? + self.sweep_tool_groups(items)?;
        self.notify_maintenance(pruned, 0);
        let mut changed = pruned > 0;
        if self.can_summarize() && !self.cancel.is_cancelled() {
            let budget = crate::model::ContextBudget::resolve(budget_config)?;
            let sessions = self.sessions.clone();
            let config = budget_config.clone();
            let tail = options.request_overhead_tokens();
            let cost = |items: &[ModelItem]| {
                sessions
                    .measure_request(&config, instructions, items, definitions, tail)
                    .input
            };
            let current = cost(items);
            let forced_ceiling = current.saturating_mul(3) / 4;
            let target = budget.map_or(forced_ceiling, |b| {
                b.drain_target.min(forced_ceiling).min(b.capacity)
            });
            broadcast_to(
                &self.subscribers,
                ApplicationEvent::CompactionUpdated(CompactionStatus::Started),
            );
            let result = self.reduce(items, usage, instructions, definitions, &cost, target, true);
            self.report_summary(&result);
            match result {
                Ok((count, _)) => {
                    if count > 0 {
                        changed = true;
                    }
                }
                // 若剪枝/工具组清理已实际缩减历史，保留已落盘成果允许调用方以缩减后历史继续校验/重试。
                Err(_) if changed => {}
                Err(error) => return Err(error),
            }
        }
        self.history_changed |= changed;
        Ok(changed)
    }
}
