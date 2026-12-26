use super::*;

/// Mutable worker progress. Only this owner advances rounds and releases run resources.
pub(super) struct RunWorker {
    pub(super) deps: RunWorkerDeps,
    pub(super) input: PreparedRun,
    pub(super) context: RunContextSnapshot,
    header_reason: Option<&'static str>,
    pub(super) durable_request_header: RequestHeaderData,
    first_round: bool,
    pub(super) task_run: Option<String>,
    pub(super) task_terminal: Option<Arc<Mutex<SessionRecorder>>>,
    pub(super) goal_mode: bool,
    round_started: std::time::Instant,
    aggregate_usage: Usage,
    aggregate_turns: usize,
    pub(super) subagent_bind_error: Option<String>,
    pub(super) captured_text: Arc<Mutex<String>>,
    pub(super) ui_sink: Arc<Mutex<Box<dyn EventSink + Send>>>,
    /// INV-CP2：连续自动摘要失败计数（阈值见 compaction::SUMMARY_FAILURE_LIMIT）。
    pub(super) automatic_summary_failures: Arc<std::sync::atomic::AtomicU32>,
    /// 切换模型后首个请求按目标硬容量放行，避免紧接着被活动高水位重复压透。
    pub(super) switched_first_request: bool,
}
pub(super) struct RoundAccounting {
    usage: Usage,
    turns: usize,
    text: String,
    pub(super) succeeded: bool,
    pub(super) cancelled: bool,
}
impl RunWorker {
    pub(super) fn new(
        deps: RunWorkerDeps,
        start: RunExecutionStart,
        events: Box<dyn EventSink + Send>,
    ) -> Self {
        let RunExecutionStart {
            prepared: input,
            request_header,
            header_reason,
            context,
        } = start;
        if let Some(jobs) = &deps.jobs {
            jobs.bind(input.session_id.clone());
        }
        if let Some(todo) = &deps.todo_service {
            todo.bind_run(&input.session_id, Arc::clone(&input.journal));
        }
        let subagent_bind_error = deps.subagent_service.as_ref().and_then(|service| {
            service
                .bind_run(
                    &input.session_id,
                    input.turn,
                    Arc::clone(&input.journal),
                    deps.config.clone(),
                    deps.credentials.clone(),
                )
                .err()
        });
        if let Some(activity) = &deps.run_activity
            && let Ok(mut guard) = activity.lock()
        {
            guard.begin(input.session_id.clone());
        }
        let capture = CapturingEventSink::new(events, deps.run_activity.clone());
        let captured_text = Arc::clone(&capture.text);
        let ui_sink = Arc::new(Mutex::new(Box::new(capture) as Box<dyn EventSink + Send>));
        let goal_mode = input.goal_round_started.is_some();
        let round_started = input
            .goal_round_started
            .unwrap_or_else(std::time::Instant::now);
        let task_run = deps.task_service.binding_run();
        Self {
            task_run,
            task_terminal: None,
            deps,
            input,
            context,
            header_reason,
            durable_request_header: request_header,
            first_round: true,
            goal_mode,
            round_started,
            aggregate_usage: Usage::default(),
            aggregate_turns: 0,
            subagent_bind_error,
            captured_text,
            ui_sink,
            automatic_summary_failures: Arc::default(),
            switched_first_request: false,
        }
    }
    fn clear_run_slots(&self) {
        if let Some(jobs) = &self.deps.jobs {
            jobs.unbind();
        }
        self.deps.slots.clear();
    }
    pub(super) fn run(mut self) {
        if self.input.turn == 1 {
            self.schedule_autotitle();
        }
        let result = self.rounds();
        self.finish(result);
    }
    fn schedule_autotitle(&self) {
        if let Some(sender) = &self.deps.title_sender {
            let _ = sender.try_send(AutotitleJob {
                session_id: self.input.session_id.clone(),
                summary_locale: self.deps.summary_locale,
                config: self.deps.config.clone(),
                credentials: self.deps.credentials.clone(),
            });
        }
    }
    fn rounds(&mut self) -> ApplicationRunResult {
        loop {
            let preparation = self.prepare_round().err();
            let mut round = self.execute_round(preparation);
            let accounting = self.account_round(&round.result, round.cancelled);
            let tokens = round.spent_tokens();
            if self.goal_mode && self.continue_goal(&mut round, accounting, tokens)? {
                continue;
            }
            return round
                .result
                .map(|mut done| {
                    done.turns = self.aggregate_turns;
                    done.usage = self.aggregate_usage.clone();
                    done
                })
                .map_err(|mut failure| {
                    failure.turns = self.aggregate_turns;
                    failure.usage = self.aggregate_usage.clone();
                    failure
                });
        }
    }
    fn prepare_round(&mut self) -> Result<(), String> {
        if self.goal_mode
            && let Some(service) = &self.deps.goal_service.0
        {
            service.start_round_clock(&self.input.session_id, self.round_started);
        }
        if let Some(service) = &self.deps.subagent_service {
            service.update_turn(self.input.turn);
        }
        self.switched_first_request = self.prepare_capacity()?;
        self.deps
            .slots
            .plugin_host
            .update_run_metadata(&self.input.session_id.to_string(), &self.input.history);
        Ok(())
    }
    fn execute_round(&mut self, preparation: Option<String>) -> round::SettledRound {
        // Each recorder may replace the protected system head. The next round
        // must follow its current durable position rather than the first request.
        self.durable_request_header.system_head = self.deps.sessions.last_system_head();
        let mut context = self.context.round_context(
            &self.durable_request_header,
            self.header_reason,
            self.first_round,
            self.goal_mode.then(|| self.deps.goal_service.injection()),
        );
        context.error = preparation.or(context.error);
        self.durable_request_header = context.header.clone();
        RoundExecution::execute(self, context)
    }
    fn account_round(
        &mut self,
        result: &ApplicationRunResult,
        was_cancelled: bool,
    ) -> RoundAccounting {
        let (mut usage, turns, text, succeeded) = match result {
            Ok(done) => (
                done.usage.clone(),
                done.turns,
                done.output.clone(),
                !done.cancelled,
            ),
            Err(failure) => (
                failure.usage.clone(),
                failure.turns,
                failure.error.clone(),
                false,
            ),
        };
        if let Some(service) = &self.deps.subagent_service {
            usage.add_assign(&service.take_round_usage());
        }
        let cancelled = was_cancelled || matches!(result, Ok(done) if done.cancelled);
        self.aggregate_usage.add_assign(&usage);
        self.aggregate_turns = self.aggregate_turns.saturating_add(turns);
        RoundAccounting {
            usage,
            turns,
            text,
            succeeded,
            cancelled,
        }
    }
    fn continue_goal(
        &mut self,
        round: &mut round::SettledRound,
        accounting: RoundAccounting,
        tokens: u64,
    ) -> Result<bool, ApplicationRunFailure> {
        let switch = self.choose_goal_handoff(round, &accounting);
        match self.deps.goal_service.settle_handoff_round(
            tokens,
            self.round_started.elapsed(),
            accounting.succeeded,
            accounting.cancelled || self.deps.cancel.is_cancelled(),
            &accounting.text,
            switch
                .as_ref()
                .map(|choice| (choice.position, choice.record.clone())),
        ) {
            Ok(crate::goal::GoalContinuation::Continue) if !accounting.cancelled => {
                if self.deps.cancel.is_cancelled() {
                    return Ok(false);
                }
                self.advance_goal(accounting)?;
                if let Some(route) = switch.and_then(|choice| choice.route) {
                    self.apply_goal_route(route);
                }
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(error) => {
                self.deps.goal_service.disarm();
                round.result = Err(ApplicationRunFailure {
                    receipt: None,
                    hint: None,
                    error: format!("goal progress could not commit after the round: {error}"),
                    turns: accounting.turns,
                    usage: accounting.usage,
                });
                Ok(false)
            }
        }
    }
    fn advance_goal(&mut self, accounting: RoundAccounting) -> Result<(), ApplicationRunFailure> {
        let next = self.deps.goal_service.next_round().map_err(|error| {
            self.deps.goal_service.disarm();
            ApplicationRunFailure {
                receipt: None,
                hint: None,
                error: format!("goal continuation reservation failed: {error}"),
                turns: accounting.turns,
                usage: accounting.usage,
            }
        })?;
        let next_turn = self
            .deps
            .sessions
            .active_turns()
            .map(|turns| turns.saturating_add(1))
            .map_err(|error| {
                self.continuation_failure(format!(
                    "goal continuation could not read turn state: {error}"
                ))
            })?;
        let display_message = next.display_message();
        let batch = [
            NewSessionEvent::new("turn/start", payloads::turn_start(next_turn)),
            NewSessionEvent::new("user/message", next.message).append(Vec::new()),
        ];
        self.round_started = next.started_at;
        let range = self.input.journal.append_atomic(&batch).map_err(|error| {
            self.continuation_failure(format!("goal continuation durable prelude failed: {error}"))
        })?;
        self.input.journal.flush().map_err(|error| {
            self.continuation_failure(format!("goal continuation durable prelude failed: {error}"))
        })?;
        let _ = self.deps.sessions.sync_active();
        self.input.history = self
            .deps
            .sessions
            .surface_nodes()
            .map_err(|error| {
                self.continuation_failure(format!(
                    "goal continuation history rebuild failed: {error}"
                ))
            })?
            .into_iter()
            .map(|(_, item)| item)
            .collect();
        // 同步推进保护底线至新续轮的 user/message，使前序已完成轮次可被清组、卸载旧图与整吞压缩。
        self.input.replay_before_seq = range.end_inclusive;
        // 新一轮 Goal 续跑重置自动摘要连续失败计数，避免上一轮短暂故障永久熔断后续轮次压缩。
        self.automatic_summary_failures
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.input.turn = next_turn;
        self.input.display_message = display_message;
        self.input.client_message_id = None;
        self.first_round = false;
        Ok(())
    }
    fn continuation_failure(&self, error: String) -> ApplicationRunFailure {
        self.deps.goal_service.disarm();
        ApplicationRunFailure {
            receipt: None,
            hint: None,
            error,
            turns: self.aggregate_turns,
            usage: self.aggregate_usage.clone(),
        }
    }
    fn finish(mut self, result: ApplicationRunResult) {
        if let Some(activity) = &self.deps.run_activity
            && let Ok(mut guard) = activity.lock()
        {
            guard.finish();
        }
        if let Some(receptions) = &self.deps.steer_receptions {
            receptions.cancel_for_run_end();
        }
        if let Some(todo_service) = &self.deps.todo_service {
            todo_service.unbind();
        }
        if let Some(service) = &self.deps.subagent_service {
            service.unbind();
        }
        let close_result = self.deps.run_scope.close();
        if let Some(provider) =
            super::super::console_quota::console_provider(&self.deps.config.endpoint)
        {
            self.deps.console_quota.read_allowance(provider, true);
        } else if let Some(monitor) = &self.deps.monitor {
            monitor.refresh();
        }
        let result = match (result, close_result) {
            (result, Ok(())) => result,
            (Ok(done), Err(error)) => Err(ApplicationRunFailure {
                receipt: None,
                hint: None,
                error: format!("run scope cleanup failed: {error}"),
                turns: done.turns,
                usage: done.usage,
            }),
            (Err(mut failure), Err(error)) => {
                failure
                    .error
                    .push_str(&format!("; run scope cleanup failed: {error}"));
                Err(failure)
            }
        };
        self.clear_run_slots();
        let result = self.merge_sampling_usage(result);
        let result = if let (Some(run), Some(recorder)) =
            (self.task_run.as_deref(), self.task_terminal.take())
        {
            super::terminal::finish(
                result,
                &self.deps.task_service,
                run,
                self.input.turn,
                &self.deps.cancel,
                &recorder,
                &self.ui_sink,
            )
        } else {
            result
        };
        if result.as_ref().is_ok_and(|done| !done.cancelled) {
            self.schedule_autotitle();
        }
        let result = self.close_target(result);
        let result = result
            .map(|mut done| {
                done.receipt = self.input.receipt.clone();
                done
            })
            .map_err(|mut failure| {
                failure.receipt = self.input.receipt.clone();
                failure
            });
        self.settle_inputs(&result);
        self.publish_completion(result);
    }
    fn publish_completion(&self, result: ApplicationRunResult) {
        self.deps.workflow.settle_model_request(
            &self.input.session_id,
            result.as_ref().is_ok_and(|done| !done.cancelled),
        );
        self.deps.busy.store(false, Ordering::Release);
        let _ = self.deps.completion.send(result);
    }
}

impl RunWorker {
    fn settle_inputs(&self, result: &ApplicationRunResult) {
        use crate::input::InputSettlement;
        let outcome = match result {
            Ok(done) if done.cancelled => InputSettlement::Cancelled,
            Ok(_) => InputSettlement::Completed,
            Err(_) => InputSettlement::Failed,
        };
        self.deps.steering.inputs().settled(outcome);
    }

    fn merge_sampling_usage(&self, result: ApplicationRunResult) -> ApplicationRunResult {
        let sampled = self
            .deps
            .sampling_usage
            .lock()
            .map(|mut cell| std::mem::take(&mut *cell))
            .unwrap_or_default();
        result
            .map(|mut done| {
                done.usage.add_assign(&sampled);
                done
            })
            .map_err(|mut failure| {
                failure.usage.add_assign(&sampled);
                failure
            })
    }
}

impl RunWorker {
    fn close_target(&self, result: ApplicationRunResult) -> ApplicationRunResult {
        match (
            result,
            self.deps.target.as_ref().map_or(Ok(()), |t| t.close()),
        ) {
            (result, Ok(())) => result,
            (Ok(done), Err(error)) => Err(ApplicationRunFailure {
                receipt: done.receipt,
                hint: None,
                error: format!("target cleanup failed: {error}"),
                turns: done.turns,
                usage: done.usage,
            }),
            (Err(mut failure), Err(error)) => {
                failure
                    .error
                    .push_str(&format!("; target cleanup failed: {error}"));
                Err(failure)
            }
        }
    }
}
