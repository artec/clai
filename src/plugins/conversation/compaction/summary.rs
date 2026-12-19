//! One owner for summary request policy, map/reduce, recovery and attempt accounting.
use super::*;
use crate::i18n::{PresentedText, UiMessage};
use crate::providers::{ModelBuildFn, RetryPolicy, retry_model_with};
use std::sync::Mutex;
use std::time::Duration;

pub(super) const FALLBACK_INPUT_TOKENS: usize = 24_000;
/// INV-CP4 / INV-DC5：摘要预算为**固定常量，不随窗口线性放大**——
/// 生成额度（含低档思考）保持 16,384；接受上限收紧至 5,120；指令正文目标 ~3,000。
/// 小窗口安全夹逼（`fits` 系列检查与 `bind_prefix` 收口）保持。
const SUMMARY_TARGET_TOKENS: usize = 3_000;
const SUMMARY_ACCEPT_LIMIT: usize = 5_120;
const GENERATION_LIMIT: u32 = 16_384;
const RECOVERY_LIMIT: u32 = GENERATION_LIMIT;

fn instructions_for(guidance: &str, tokens: usize) -> String {
    format!(
        "{guidance} Keep the complete checkpoint within approximately {tokens} tokens; preserve all eight sections."
    )
}

#[cfg(all(test, feature = "runtime-tests"))]
pub(crate) fn directive_for_test(config: &ModelConfig) -> String {
    Policy::new(config).unwrap().instructions()
}

#[derive(Clone)]
pub(super) struct Policy {
    input: usize,
    summary_limit: usize,
    output: u32,
    window: Option<u32>,
    guidance: Arc<str>,
    /// 摘要实际发送用的模型配置（与 SummaryJob 构造完全同源），用于准确核算回传思考链开销。
    config: ModelConfig,
}
impl Policy {
    #[cfg(test)]
    pub(super) fn new(config: &ModelConfig) -> Result<Self, String> {
        Self::with_guidance(config, Arc::from(SUMMARY_INSTRUCTIONS))
    }
    pub(super) fn with_guidance(config: &ModelConfig, guidance: Arc<str>) -> Result<Self, String> {
        // Generation includes reasoning; the visible summary keeps its separate bound.
        // INV-CP4：生成额度是常量（不随窗口放大）；小窗口安全夹逼保持
        // ——额度被压到"窗口 − 指令 − 余量 − 最小输入 256"以内。
        let mut summary_config = crate::model::internal_text_config(config);
        if let Some(body) = summary_config.extra_body.as_object_mut() {
            body.remove("tool_choice");
        }
        let directive = estimate_tokens_str(&instructions_for(&guidance, SUMMARY_TARGET_TOKENS));
        let output_ceiling = |window: u32| {
            (window as usize)
                .saturating_sub(directive + MARGIN_TOKENS + 32 + 256)
                .min(GENERATION_LIMIT as usize)
        };
        let output = config
            .max_context_tokens
            .map(output_ceiling)
            .filter(|limit| *limit > 0)
            .map_or(GENERATION_LIMIT, |limit| limit as u32);
        let input_ceiling = config
            .max_context_tokens
            .map(|window| {
                (window as usize).saturating_sub(output as usize + directive + MARGIN_TOKENS + 32)
            })
            .unwrap_or(FALLBACK_INPUT_TOKENS);
        let input = input_ceiling;
        if input < 256 {
            return Err(format!(
                "model context window {} is too small for compaction reserves",
                config.max_context_tokens.unwrap_or_default()
            ));
        }
        Ok(Self {
            input,
            // INV-CP4：接受上限是常量；小窗口夹逼由 bind_prefix 收口。
            summary_limit: SUMMARY_ACCEPT_LIMIT,
            output,
            window: config.max_context_tokens,
            guidance,
            config: summary_config,
        })
    }
    /// 判别测试探针（CP-C3）：生成额度 / 接受上限 / 指令文本。
    #[cfg(test)]
    pub(super) fn output_limit(&self) -> u32 {
        self.output
    }
    #[cfg(test)]
    pub(super) fn accept_limit(&self) -> usize {
        self.summary_limit
    }
    #[cfg(test)]
    pub(super) fn directive_text(&self) -> String {
        self.instructions()
    }
    fn instructions(&self) -> String {
        instructions_for(&self.guidance, SUMMARY_TARGET_TOKENS)
    }
    fn recovery_output(&self, text: &str) -> u32 {
        let items = [ModelItem::user_text(text)];
        let input = crate::model::estimate_request_tokens_for_config(
            &self.config,
            Some(&self.instructions()),
            &items,
            &[],
            None,
        );
        let headroom = self
            .window
            .map(|window| {
                u64::from(window).saturating_sub(input.saturating_add(MARGIN_TOKENS as u64))
            })
            .unwrap_or(u64::from(RECOVERY_LIMIT));
        self.output
            .saturating_mul(2)
            .min(RECOVERY_LIMIT)
            .min(headroom.min(u64::from(u32::MAX)) as u32)
    }
}

pub(super) struct SummaryResult {
    pub summary: Result<String, PresentedText>,
    pub usage: Usage,
    pub output_limit: u32,
}

pub(super) struct SummaryJob {
    model: Box<dyn Model>,
    usage: Arc<Mutex<Usage>>,
    policy: Policy,
    cancel: CancelToken,
    active: bool,
    config: ModelConfig,
    instructions: String,
}
impl SummaryJob {
    pub(super) fn new(
        providers: &Arc<ProviderRegistry>,
        request: &CompactionRequest<'_>,
        guidance: Arc<str>,
    ) -> Result<Self, PresentedText> {
        let policy = Policy::with_guidance(request.config, guidance)?;
        let usage = Arc::new(Mutex::new(Usage::default()));
        let build: ModelBuildFn = {
            let providers = providers.clone();
            let mut config = crate::model::internal_text_config(request.config);
            if let Some(body) = config.extra_body.as_object_mut() {
                body.remove("tool_choice");
            }
            let credentials = request.credentials.clone();
            let ledger = request.spend_ledger.clone();
            let usage = usage.clone();
            Box::new(move || {
                Ok(Box::new(accounting::SummaryModel {
                    inner: providers.build(&config, &credentials)?,
                    ledger: ledger.clone(),
                    usage: usage.clone(),
                }))
            })
        };
        let model = retry_model_with(
            request.config.protocol.to_string(),
            request.config.model.clone(),
            build,
            RetryPolicy {
                max_attempts: 2,
                backoff: vec![Duration::from_secs(1)],
                // Retry only this failed request; history length never limits the job.
                ..Default::default()
            },
        );
        Ok(Self {
            model,
            usage,
            policy,
            cancel: request.cancel.clone(),
            active: request.active_checkpoints.is_some(),
            config: request.config.clone(),
            instructions: request.instructions.clone(),
        })
    }
    pub(super) fn execute(mut self, region: &[ModelItem]) -> SummaryResult {
        let mut run = SummaryRun::new(self.model.as_mut(), &self.cancel, self.policy);
        // INV-CP3（CP-C3）：摘要请求**不携带任何工具 schema**——活动中
        // 区域以工具交互为主体，携带全部工具会诱使摘要模型"接管任务"
        // 发起工具调用（M2）；前缀缓存损失接受，换取劫持面消除。指令
        // 首尾双重 NO-TOOLS 声明见 SUMMARY_INSTRUCTIONS。
        let summary =
            crate::model::modality_preflight(region, &self.config.capabilities, &self.config.model)
                .map_err(Into::into)
                .and_then(|()| run.summarize_context(region, self.active, &self.instructions, &[]));
        let output_limit = run.max_output;
        let usage = self
            .usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        SummaryResult {
            summary,
            usage,
            output_limit,
        }
    }
}

pub(super) struct SummaryRun<'a> {
    model: &'a mut dyn Model,
    cancel: &'a CancelToken,
    policy: Policy,
    max_output: u32,
    system: Option<String>,
    pub(super) tools: Vec<crate::tool::ToolDefinition>,
}
impl<'a> SummaryRun<'a> {
    pub(super) fn new(model: &'a mut dyn Model, cancel: &'a CancelToken, policy: Policy) -> Self {
        let max_output = policy.output;
        Self {
            model,
            cancel,
            policy,
            max_output,
            system: None,
            tools: Vec::new(),
        }
    }
    pub(super) fn summarize(
        &mut self,
        region: &[ModelItem],
        active: bool,
    ) -> Result<String, PresentedText> {
        if self.cancel.is_cancelled() {
            return Err(UiMessage::new("compaction.cancelled").into());
        }
        let mut groups = self.prepare(region, active)?;
        loop {
            let mut summaries = Vec::new();
            for group in groups {
                summaries.push(self.request(&group.join("\n\n"))?);
            }
            if summaries.len() == 1 {
                return Ok(summaries.remove(0));
            }
            if summaries.is_empty() {
                return Err("empty summary reduction".into());
            }
            let count = summaries.len();
            let labelled = summaries
                .into_iter()
                .enumerate()
                .map(|(index, text)| format!("## Part {}\n{text}", index + 1))
                .collect();
            groups = chunks::groups(labelled, self.policy.input)?;
            if groups.len() >= count {
                return Err("summary parts cannot be reduced within the model window".into());
            }
        }
    }
    fn prepare(
        &self,
        region: &[ModelItem],
        active: bool,
    ) -> Result<Vec<Vec<String>>, PresentedText> {
        let units = chunks::rendered_units(region, active)
            .iter()
            .flat_map(|text| chunks::text_units(text, self.policy.input))
            .collect();
        Ok(chunks::groups(units, self.policy.input)?)
    }
    fn request(&mut self, text: &str) -> Result<String, PresentedText> {
        if estimate_tokens_str(text) > self.policy.input {
            return Err("summary input exceeds the per-request capacity".into());
        }
        self.request_items(
            vec![ModelItem::user_text(text)],
            self.system.clone().as_deref(),
            &self.tools.clone(),
        )
    }
    pub(super) fn accept(
        &self,
        response: crate::model::ModelResponse,
        recovery: usize,
        input: &mut String,
        output: &mut u32,
    ) -> Result<Option<String>, PresentedText> {
        if response.finish_reason == FinishReason::Cancelled {
            return Err(UiMessage::new("compaction.provider_cancelled").into());
        }
        let answer = response.text.trim();
        if response.finish_reason == FinishReason::Completed && !answer.is_empty() {
            if !super::structure::valid(answer) {
                return Err(UiMessage::new("compaction.invalid_structure").into());
            }
            let tokens = estimate_tokens_str(answer);
            if tokens <= self.policy.summary_limit {
                return Ok(Some(answer.to_owned()));
            }
            if recovery == 0 && tokens <= self.policy.input {
                // A complete candidate may be condensed; an incomplete answer never replaces its source.
                *input = answer.to_owned();
                *output = self.policy.output;
                return Ok(None);
            }
            return Err(UiMessage::new("compaction.summary_too_large")
                .arg("tokens", tokens as u64)
                .arg("limit", self.policy.summary_limit as u64)
                .into());
        }
        let recoverable = response.finish_reason == FinishReason::MaxTokens
            || (response.finish_reason == FinishReason::Completed && answer.is_empty());
        if recovery == 0 && recoverable {
            if response.finish_reason == FinishReason::MaxTokens {
                *output = self.policy.recovery_output(input);
            }
            return Ok(None);
        }
        if answer.is_empty() {
            return Err(UiMessage::new("compaction.empty_summary").into());
        }
        Err(UiMessage::new("compaction.incomplete_summary")
            .arg("finish", format!("{:?}", response.finish_reason))
            .into())
    }
}

impl SummaryRun<'_> {
    pub(super) fn directive(&self) -> String {
        self.policy.instructions()
    }
    pub(super) fn output(&self) -> u32 {
        self.policy.output
    }
    pub(super) fn bind_prefix(
        &mut self,
        system: &str,
        tools: &[crate::tool::ToolDefinition],
    ) -> Result<(), PresentedText> {
        self.system = (!system.is_empty()).then(|| system.to_owned());
        self.tools = tools.to_vec();
        let cost =
            crate::model::estimate_request_tokens(self.system.as_deref(), &[], tools) as usize;
        if let Some(input) = self.policy.input.checked_sub(cost).filter(|n| *n >= 256) {
            self.policy.input = input;
        } else {
            // The initial generation reserve precedes the effective system
            // prompt. On a small window, share the remaining space between
            // source text and generation once the prompt cost is known.
            let available = (self.policy.input + self.policy.output as usize)
                .checked_sub(cost)
                .filter(|n| *n >= 512)
                .ok_or("summary guidance exceeds capacity")?;
            self.policy.output = self.policy.output.min((available / 2) as u32);
            self.policy.input = available - self.policy.output as usize;
            self.max_output = self.policy.output;
        }
        // INV-CP4：`输入/3` 公式已移除；仅保留小窗口安全夹逼（接受上限
        // 不得超过请求容量）。
        self.policy.summary_limit = self.policy.summary_limit.min(self.policy.input);
        Ok(())
    }
    pub(super) fn input_budget(&self) -> usize {
        self.policy.input
    }
    pub(super) fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
    pub(super) fn fits(
        &self,
        items: &[ModelItem],
        system: Option<&str>,
        tools: &[crate::tool::ToolDefinition],
        output: u32,
    ) -> bool {
        if output == 0 {
            return false;
        }
        // 多模态直发路径同样必须受单请求图片数量与总字节硬顶约束，超限时回落分批。
        let (images, bytes, _) = crate::model::image_projection_totals(items);
        if images > crate::model::ImageProjectionBudget::MAX_REQUEST_IMAGES as u64
            || bytes > crate::model::ImageProjectionBudget::MAX_REQUEST_IMAGE_BYTES
        {
            return false;
        }
        let estimated = crate::model::estimate_request_tokens_for_config(
            &self.policy.config,
            system,
            items,
            tools,
            None,
        );
        match self.policy.window {
            Some(window) => {
                estimated
                    .saturating_add(u64::from(output))
                    .saturating_add(MARGIN_TOKENS as u64)
                    <= u64::from(window)
            }
            None => {
                estimated
                    <= (FALLBACK_INPUT_TOKENS + estimate_tokens_str(&self.directive()) + 32) as u64
            }
        }
    }
    pub(super) fn available_generation(
        &self,
        items: &[ModelItem],
        system: Option<&str>,
        tools: &[crate::tool::ToolDefinition],
        output: u32,
    ) -> u32 {
        self.policy.window.map_or(output, |window| {
            u64::from(window)
                .saturating_sub(
                    crate::model::estimate_request_tokens_for_config(
                        &self.policy.config,
                        system,
                        items,
                        tools,
                        None,
                    )
                    .saturating_add(MARGIN_TOKENS as u64),
                )
                .min(u64::from(output)) as u32
        })
    }
    pub(super) fn stream_summary(
        &mut self,
        system: Option<&str>,
        items: &[ModelItem],
        tools: &[crate::tool::ToolDefinition],
        output: u32,
    ) -> Result<crate::model::ModelResponse, PresentedText> {
        self.max_output = self.max_output.max(output);
        self.model
            .stream(
                ModelRequest {
                    instructions: system,
                    items,
                    tools,
                    options: &ModelOptions {
                        output_limit: Some(output),
                        ..Default::default()
                    },
                    cancel: self.cancel,

                    session_id: None,
                },
                &mut Vec::new(),
            )
            .map_err(|error| format!("summary request failed: {error}").into())
    }
}

#[cfg(test)]
#[path = "guidance_tests.rs"]
mod guidance_tests;
