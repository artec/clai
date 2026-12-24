//! Retry only the failed model request, after durable, strictly smaller maintenance.
use super::request::RequestInputs;
use super::*;
use crate::model::{ModelError, ModelErrorHint, ModelErrorKind, ModelResponse};

const MAX_CONTEXT_OVERFLOW_RETRIES: usize = 1;

impl Run<'_> {
    pub(super) fn stream_with_recovery(
        &mut self,
        mut input: RequestInputs,
        state: &mut StepState,
        events: &mut dyn EventSink,
    ) -> Result<ModelResponse, RunError> {
        if let Some(target) = self.preflight_failover(&input) {
            input = self.apply_failover_target(target, input, state, events)?;
        }
        let mut context_overflow_retries = 0usize;
        loop {
            let (result, partial, delivered, usage) =
                self.capacity_attempt(&input, state.turn, events);
            if let Some(usage) = usage {
                state.usage.add_assign(&usage);
            }
            if let Ok(response) = result {
                self.handle_stream_ok(&input, &response);
                return Ok(response);
            }
            let error = result.unwrap_err();
            if (self.cancel.is_cancelled() || error.kind() == ModelErrorKind::Cancelled)
                && let Some(failover) = &mut self.failover
            {
                failover.record_cancelled();
            }
            let is_context_capacity = error.kind() == ModelErrorKind::ContextCapacity;
            let eligible = !delivered
                && !self.cancel.is_cancelled()
                && (error.kind() == ModelErrorKind::ImageCapacity
                    || (is_context_capacity
                        && context_overflow_retries < MAX_CONTEXT_OVERFLOW_RETRIES));
            if !partial.is_empty() && error.kind() != ModelErrorKind::ContentRefused {
                state.items.push(ModelItem::assistant_text(partial));
            }
            let mut recovery_error = None;
            if eligible {
                match self.recover_request(&error, &input, state) {
                    Ok(Some(next)) => {
                        if is_context_capacity {
                            context_overflow_retries += 1;
                        }
                        input = next;
                        continue;
                    }
                    Ok(None) => {}
                    Err(recovery) => {
                        recovery_error = Some(recovery);
                    }
                }
            }
            if let Some(target) = self.try_failover(&error, delivered, &input) {
                input = self.apply_failover_target(target, input, state, events)?;
                continue;
            }
            let message = match recovery_error {
                Some(recovery) => {
                    format!("model error: {error}; context maintenance failed: {recovery}")
                }
                None => format!("model error: {error}"),
            };
            let mut failure = state.fail(events, &self.steering, message);
            failure.model_kind = Some(error.kind());
            failure.model_hint = error
                .model_hint()
                .or_else(|| is_context_capacity.then_some(ModelErrorHint::ContextCapacity));
            failure.set_provider_request_id(error.provider_request_id().map(str::to_owned));
            return Err(failure);
        }
    }

    fn handle_stream_ok(&mut self, input: &RequestInputs, response: &ModelResponse) {
        match response.finish_reason {
            FinishReason::Cancelled => {
                if let Some(failover) = &mut self.failover {
                    failover.record_cancelled();
                }
            }
            FinishReason::Error => {}
            _ => {
                if let Some(failover) = &mut self.failover {
                    failover.record_success();
                }
                if let Some(usage) = &response.usage
                    && let Some(manager) = &mut self.context_manager
                {
                    manager.observe(
                        input.instructions.as_deref(),
                        &input.items,
                        &input.definitions,
                        usage,
                        input.options.request_overhead_tokens(),
                    );
                }
            }
        }
    }

    fn preflight_failover(&mut self, input: &RequestInputs) -> Option<FailoverTarget> {
        let failover = self.failover.as_mut()?;
        failover.select_initial(
            input.instructions.as_deref(),
            &input.items,
            &input.definitions,
            &input.options,
            &self.tool_access,
        )
    }

    fn try_failover(
        &mut self,
        error: &ModelError,
        delivered: bool,
        input: &RequestInputs,
    ) -> Option<FailoverTarget> {
        if delivered || self.cancel.is_cancelled() {
            return None;
        }
        let failover = self.failover.as_mut()?;
        failover.failover_on_error(
            error,
            delivered,
            input.instructions.as_deref(),
            &input.items,
            &input.definitions,
            &input.options,
            &self.tool_access,
        )
    }

    fn apply_failover_target(
        &mut self,
        target: FailoverTarget,
        input: RequestInputs,
        state: &mut StepState,
        events: &mut dyn EventSink,
    ) -> Result<RequestInputs, RunError> {
        if target.needs_pre_switch_compaction {
            if let Err(failure) = self.compact_before_failover(&target, &input, state, events) {
                if let Some(failover) = &mut self.failover {
                    failover.abort_pre_switch();
                }
                return Err(failure);
            }
            if let Some(failover) = &mut self.failover
                && let Err(error) = failover.commit_pre_switch()
            {
                return Err(self.pre_switch_compaction_failure(
                    state,
                    events,
                    &target.config.model,
                    &error,
                ));
            }
        }
        self.owned_model = Some(target.model);
        self.model_options = target.model_options;
        self.capabilities = target.capabilities;
        self.context_window = target.context_window;
        self.runtime_context.model = Some(target.serving_model);
        // INV-DSF1 / INV-DSF9：故障转移离开 DeepSeek 家族时剥离 L2 latest-reminder，避免泄漏到非 DeepSeek 模型。
        if target.config.model_family != Some(crate::model::ModelFamily::DeepSeek) {
            self.runtime_context.latest_reminder = None;
        }
        if let Some(access) = target.tool_access {
            self.tool_access = access;
        }
        if let Some(defs) = target.tool_definitions {
            self.tool_definitions = Some(defs);
        }
        if let Some(manager) = &mut self.context_manager {
            manager.switch_model(&target.config, &target.credentials);
        }
        self.runtime_prefix_tracker.reset();
        let notice = target.notice;
        events.emit(RunEvent::ModelFailover {
            turn: state.turn,
            from_model: notice.from_model,
            to_model: notice.to_model,
            reason_kind: notice.reason_kind,
            attempt: notice.attempt,
            skipped: notice.skipped,
        });
        self.rebuild_request_for_model(input.instructions, state)
            .map_err(|error| state.fail(events, &self.steering, error))
    }

    /// PR-12：切往更窄上下文窗口的目标模型前，先按目标模型预算执行强制压缩并校验含开销后的真实估算能装入目标窗口。
    fn compact_before_failover(
        &mut self,
        target: &FailoverTarget,
        input: &RequestInputs,
        state: &mut StepState,
        events: &mut dyn EventSink,
    ) -> Result<(), RunError> {
        let target_capacity = crate::model::ContextBudget::resolve(&target.config)
            .ok()
            .flatten()
            .map(|budget| budget.capacity);
        let Some(manager) = &mut self.context_manager else {
            return Err(self.pre_switch_compaction_failure(
                state,
                events,
                &target.config.model,
                "no context manager available",
            ));
        };
        let progress = match manager.recover_for_target(
            &target.config,
            &mut state.items,
            &mut state.usage,
            input.instructions.as_deref(),
            &input.definitions,
            &input.options,
        ) {
            Ok(progress) => progress,
            Err(error) => {
                return Err(self.pre_switch_compaction_failure(
                    state,
                    events,
                    &target.config.model,
                    &error,
                ));
            }
        };
        if !progress || self.cancel.is_cancelled() {
            return Err(self.pre_switch_compaction_failure(
                state,
                events,
                &target.config.model,
                "compaction made no progress",
            ));
        }
        let target_defs = target
            .tool_definitions
            .as_deref()
            .unwrap_or(&input.definitions);
        // 必须计入当前请求的稳定前缀与易变尾部开销（target.model_options 尚未挂载 prefix/tail）。
        let overhead = input
            .options
            .request_overhead_tokens()
            .max(target.model_options.request_overhead_tokens());
        let estimated = crate::model::estimate_request_tokens_for_config(
            &target.config,
            input.instructions.as_deref(),
            &state.items,
            target_defs,
            None,
        )
        .saturating_add(overhead);
        if target_capacity.is_some_and(|capacity| estimated > capacity) {
            return Err(self.pre_switch_compaction_failure(
                state,
                events,
                &target.config.model,
                &format!("compacted request ({estimated} tokens) still exceeds target capacity"),
            ));
        }
        state.repeat.clear();
        Ok(())
    }

    fn pre_switch_compaction_failure(
        &self,
        state: &mut StepState,
        events: &mut dyn EventSink,
        target_model: &str,
        detail: &str,
    ) -> RunError {
        let mut failure = state.fail(
            events,
            &self.steering,
            format!("pre-switch compaction for failover target `{target_model}` failed: {detail}"),
        );
        failure.model_kind = Some(ModelErrorKind::ContextCapacity);
        failure.model_hint = Some(ModelErrorHint::PreSwitchCompactionFailed);
        failure
    }
    fn capacity_attempt(
        &mut self,
        input: &RequestInputs,
        turn: usize,
        events: &mut dyn EventSink,
    ) -> (
        Result<ModelResponse, ModelError>,
        String,
        bool,
        Option<Usage>,
    ) {
        if let Err(error) = self.reserve_request(input) {
            return (Err(ModelError::request(error)), String::new(), false, None);
        }
        if let Some(manager) = &mut self.context_manager {
            manager.stage_request(&input.snapshot);
        }
        let provider = self.active_provider().to_owned();
        let model_id = self.active_model_id().to_owned();
        events.emit(RunEvent::ModelRequested {
            turn,
            provider,
            model: model_id,
        });
        if let Some(manager) = &mut self.context_manager
            && let Err(error) = manager.flush_request()
        {
            if let Some(ledger) = &self.spend_ledger {
                ledger.reconcile(0);
            }
            return (Err(ModelError::request(error)), String::new(), false, None);
        }
        let mut partial = String::new();
        let mut sink = RunModelEventForwarder {
            turn,
            events,
            partial_text: &mut partial,
            usage_seen: false,
            delivered: false,
            last_usage: None,
        };
        let cancel = self.cancel.clone();
        let session_id = self.session_id.clone();
        let result = self.active_model().stream(
            ModelRequest {
                instructions: input.instructions.as_deref(),
                items: &input.items,
                tools: &input.definitions,
                options: &input.options,
                cancel: &cancel,

                session_id: session_id.as_deref(),
            },
            &mut sink,
        );
        if let Ok(response) = &result
            && let Some(usage) = &response.usage
            && !sink.usage_seen
        {
            sink.emit(ModelEvent::Usage(usage.clone()));
        }
        let delivered = sink.delivered;
        let usage = sink.last_usage.clone();
        (result, partial, delivered, usage)
    }
    fn recover_request(
        &mut self,
        error: &ModelError,
        input: &RequestInputs,
        state: &mut StepState,
    ) -> Result<Option<RequestInputs>, String> {
        let Some(manager) = &mut self.context_manager else {
            return Ok(None);
        };
        manager.failed_capacity_attempt(error.kind())?;
        // Release only the completed attempt's pending reservation, before a summary reserves its own.
        if let Some(ledger) = &self.spend_ledger {
            ledger.commit_pending();
        }
        let progress = manager.recover(
            error.kind(),
            &mut state.items,
            &mut state.usage,
            input.instructions.as_deref(),
            &input.definitions,
            &input.options,
        )?;
        if !progress || self.cancel.is_cancelled() {
            return Ok(None);
        }
        // A capacity-recovery rewrite also invalidates remembered read
        // evidence. The model may need to revisit a pruned source.
        state.repeat.clear();
        let next = self.prepare_request(state)?;
        let smaller = match error.kind() {
            ModelErrorKind::ImageCapacity => {
                let images = |input: &RequestInputs| {
                    input
                        .items
                        .iter()
                        .flat_map(crate::model::model_item_image_parts)
                        .count()
                };
                images(&next) < images(input)
            }
            _ => next.estimated_input() < input.estimated_input(),
        };
        Ok((smaller && !self.cancel.is_cancelled()).then_some(next))
    }
}
