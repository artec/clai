use super::{ApplicationError, TrustedProjectApplication, session_error};
use crate::ModelItem;

/// Shared catalog-diagnostics projection for `/context` and `/skill` (SC-2).
pub(super) fn skill_diagnostics_dto(
    snapshot: &crate::skills::SkillCatalogSnapshot,
) -> Vec<super::ContextSkillDiagnostic> {
    snapshot
        .diagnostics
        .iter()
        .map(|diagnostic| super::ContextSkillDiagnostic {
            source: diagnostic.source.as_str().to_owned(),
            name: diagnostic.name.clone(),
            kind: diagnostic.kind.clone(),
            message: diagnostic.message.clone(),
        })
        .collect()
}

impl TrustedProjectApplication {
    pub(super) fn current_model_history(
        &self,
    ) -> Result<Vec<crate::model::ModelItem>, ApplicationError> {
        model_history(&self.sessions)
    }

    pub fn context_snapshot(&self) -> Result<super::ContextEstimateSnapshot, ApplicationError> {
        let (config, _) = self.model_state()?;
        let prompts = self.freeze_prompts()?;
        let instruction_snapshot = if prompts.project_instructions {
            self.dynamic_instructions
                .snapshot()
                .map_err(ApplicationError::new)?
        } else {
            None
        };
        let (run_context, invoked_diagnostic) = self.inspect_context(&config, prompts)?;
        let system = &run_context.instructions.with_goal;
        let runtime = run_context
            .runtime_context
            .snapshot(instruction_snapshot.clone());
        let history = self.current_model_history()?;
        let base_tail = runtime.request_tail(None);
        let task_only_extra = run_context.ephemeral_tail(None, Some(""));
        let task_only_tail = runtime.request_tail(task_only_extra.as_deref());
        let extra_tail = run_context.ephemeral_tail(None, None);
        let prefix = runtime.request_prefix();
        let base_overhead =
            context_model_options(&config, prefix.clone(), base_tail).request_overhead_tokens();
        let task_overhead = context_model_options(&config, prefix.clone(), task_only_tail)
            .request_overhead_tokens();
        let options =
            context_model_options(&config, prefix, runtime.request_tail(extra_tail.as_deref()));
        let measured = self.sessions.measure_request(
            &config,
            Some(system),
            &history,
            &run_context.tool_definitions,
            options.request_overhead_tokens(),
        );
        let mut result = estimate_snapshot(
            &run_context,
            &options,
            &history,
            invoked_diagnostic,
            measured,
            (
                instruction_snapshot.as_ref().map_or(0, |snapshot| {
                    crate::model::estimate_request_tokens(Some(&snapshot.text), &[], &[])
                }),
                base_overhead,
                task_overhead,
            ),
        );
        result.image_offloaded_count = self.sessions.offloaded_images();
        result.image_original_count = result
            .image_count
            .saturating_add(result.image_offloaded_count);
        Ok(result)
    }
    pub(super) fn inspect_context(
        &self,
        config: &crate::model::ModelConfig,
        prompts: crate::plugins::services::FrozenPrompts,
    ) -> Result<
        (
            super::run_context::RunContextSnapshot,
            Option<super::ContextSkillDiagnostic>,
        ),
        ApplicationError,
    > {
        let skills = self.skills_snapshot()?;
        // `/context` has no next user prompt yet, so it reports a zero actual
        // memory injection rather than guessing which records a future query
        // would retrieve. The fixed budget remains visible in the DTO.
        let goal = self
            .goal_port()
            .injection()
            .map_err(ApplicationError::new)?;
        // SC-2: `/skill <name>` 武装的显式调用属于"下一次请求"，/context
        // 如实计入其指令层（只读一瞥，不消费武装位）。
        let (invoked_skill, invoked_diagnostic) = self.peek_invoked_skill(&skills);
        let run_context = self.run_context_snapshot(
            config,
            std::sync::Arc::clone(&skills),
            invoked_skill,
            crate::memory::MemoryInjection::default(),
            (
                goal,
                self.task_port()
                    .injection()
                    .map_err(ApplicationError::new)?,
            ),
            prompts,
        );
        Ok((run_context, invoked_diagnostic))
    }
}

fn estimate_snapshot(
    run_context: &super::run_context::RunContextSnapshot,
    model_options: &crate::model::ModelOptions,
    history: &[ModelItem],
    invoked_diagnostic: Option<super::ContextSkillDiagnostic>,
    measured: crate::model::RequestMeasurement,
    (project_instructions_estimate, base_overhead, task_overhead): (u64, u64, u64),
) -> super::ContextEstimateSnapshot {
    let tools = &run_context.tool_definitions;

    let estimate_instructions = |text: &str| {
        crate::model::estimate_request_tokens((!text.is_empty()).then_some(text), &[], &[])
    };
    let base_total = estimate_instructions(&run_context.instructions.base);
    let plan_total = estimate_instructions(&run_context.instructions.with_plan);
    let skills_total = estimate_instructions(&run_context.instructions.with_skills);
    let invoked_total = estimate_instructions(&run_context.instructions.with_invoked);
    let goal_total = estimate_instructions(&run_context.instructions.with_goal);
    let full_overhead = model_options.request_overhead_tokens();
    let task_tail_estimate = task_overhead.saturating_sub(base_overhead);
    let goal_tail_estimate = full_overhead.saturating_sub(task_overhead);
    let final_system = run_context.instructions.with_goal.as_str();
    let (_, image_projection) = crate::model::preview_items_for_image_budget(
        history,
        (!final_system.is_empty()).then_some(final_system),
        tools,
        model_options,
    );
    let input_total = measured.input;
    let output_reserve = measured.output;

    super::ContextEstimateSnapshot {
        estimator: estimator(),
        unit: "tokens".into(),
        base_prompt_estimate: base_total,
        project_instructions_estimate,
        runtime_context_estimate: base_overhead.saturating_sub(project_instructions_estimate),
        plan_policy_estimate: plan_total.saturating_sub(base_total),
        skill_catalog_estimate: skills_total.saturating_sub(plan_total),
        invoked_skill_estimate: invoked_total.saturating_sub(skills_total),
        task_policy_estimate: task_tail_estimate,
        goal_policy_estimate: goal_total
            .saturating_sub(invoked_total)
            .saturating_add(goal_tail_estimate),
        memory_estimate: run_context.memory_bytes as u64,
        memory_budget_bytes: crate::memory::MAX_INJECTION_BYTES as u64,
        tool_schemas_estimate: crate::model::estimate_request_tokens(None, &[], tools),
        history_estimate: input_total
            .saturating_sub(goal_total)
            .saturating_sub(full_overhead)
            .saturating_sub(crate::model::estimate_request_tokens(None, &[], tools)),
        image_count: image_projection.retained_images,
        image_original_count: image_projection.original_images,
        image_offloaded_count: image_projection.offloaded_images,
        image_bytes: image_projection.retained_bytes,
        image_token_estimate: image_projection.retained_tokens,
        image_token_safety_factor: crate::media::IMAGE_TOKEN_SAFETY_FACTOR,
        output_reserve_estimate: output_reserve,
        input_estimate: input_total,
        input_calibrated: measured.calibrated,
        total_estimate: measured.total(),
        tool_names: tools.iter().map(|tool| tool.name.clone()).collect(),
        skill_names: run_context
            .skills
            .entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect(),
        skill_diagnostics: {
            let mut diagnostics = skill_diagnostics_dto(&run_context.skills);
            if let Some(diagnostic) = invoked_diagnostic {
                diagnostics.push(diagnostic);
            }
            diagnostics
        },
    }
}

fn context_model_options(
    config: &crate::model::ModelConfig,
    request_prefix: Option<String>,
    request_tail: Option<String>,
) -> crate::model::ModelOptions {
    crate::model::ModelOptions {
        request_prefix,
        request_tail,
        output_limit: config.output_limit,
        temperature: config.temperature,
        parallel_tool_calls: config.request_parallel_tool_calls(),
        image_projection: Some(crate::model::ImageProjectionBudget::for_config(config)),
        ..crate::model::ModelOptions::default()
    }
}

/// Shared history for selected/targeted requests and read-only inspection.
/// INV-CACHE1：严格等价于 `surface_nodes()`，绝不在索引 0 插队注入动态 Todo。
pub(super) fn model_history(
    sessions: &crate::session::use_cases::SessionService,
) -> Result<Vec<ModelItem>, ApplicationError> {
    Ok(sessions
        .surface_nodes()
        .map_err(session_error)?
        .into_iter()
        .map(|(_, item)| item)
        .collect::<Vec<_>>())
}

pub(super) fn estimator() -> String {
    format!(
        "model::estimate_request_tokens conservative estimate ({})",
        crate::media::IMAGE_TOKEN_ESTIMATOR_VERSION
    )
}
