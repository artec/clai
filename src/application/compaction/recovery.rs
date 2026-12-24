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
                let count = self.maintain_images(items, instructions, definitions, options, true)?;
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
        self.boundary()?;
        let pruned = self.prune_results(items)? + self.sweep_tool_groups(items)?;
        self.notify_maintenance(pruned, 0);
        let mut changed = pruned > 0;
        if self.can_summarize() && !self.cancel.is_cancelled() {
            let budget = crate::model::ContextBudget::resolve(&self.config)?;
            let sessions = self.sessions.clone();
            let config = self.config.clone();
            let tail = options.request_overhead_tokens();
            let cost = |items: &[ModelItem]| {
                sessions
                    .measure_request(&config, instructions, items, definitions, tail)
                    .input
            };
            let current = cost(items);
            let forced_ceiling = current.saturating_mul(3) / 4;
            let target = budget.map_or(forced_ceiling, |b| b.drain_target.min(forced_ceiling));
            broadcast_to(
                &self.subscribers,
                ApplicationEvent::CompactionUpdated(CompactionStatus::Started),
            );
            let result = self.reduce(
                items,
                usage,
                instructions,
                definitions,
                &cost,
                target,
                true,
            );
            self.report_summary(&result);
            if result.as_ref().is_ok_and(|(count, _)| *count > 0) {
                changed = true;
            }
            result?;
        }
        self.history_changed |= changed;
        Ok(changed)
    }
}
