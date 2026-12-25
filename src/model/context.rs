//! context implementation behind the stable model contract.
use super::*;

/// 保守 token 估算（INV-C8 同规：ASCII ~4 chars/token，非 ASCII
/// ≥1 token/char，每串 +8 常数）。
pub(crate) fn estimate_tokens_conservative(text: &str) -> usize {
    let ascii = text.chars().filter(char::is_ascii).count();
    let other = text.chars().count() - ascii;
    ascii / 4 + other + 8
}

/// Model-facing image parts in their provider projection order. Tool-result
/// images are deliberately included: they are emitted as a following user
/// image message by both provider adapters and must consume the same context
/// budget as top-level user/assistant images.
pub(crate) fn model_item_image_parts(item: &ModelItem) -> impl Iterator<Item = &ContentPart> {
    let parts = match item {
        ModelItem::User { content } | ModelItem::Assistant { content, .. } => content.as_slice(),
        ModelItem::ToolResult(result) => result.image_parts.as_slice(),
        ModelItem::ToolCall(_) | ModelItem::ProviderState(_) => &[],
    };
    parts
        .iter()
        .filter(|part| matches!(part, ContentPart::Image { .. }))
}

/// MS-1 发前模态预检：投影后的请求仍含图片部件而活跃模型不收图时
/// 立即明确失败（DSH `llm-deepseek/adapter.ts` 的 UNSUPPORTED_CONTENT
/// 同型）——绝不把厂商 400 透传给用户，也绝不静默把图换成文本
/// （替换文本 = 篡改用户消息，与 `PendingMessage::model_parts` 同一
/// 立场）。工具结果图像经 [`model_item_image_parts`] 一并计入。
/// 调用点在图片预算投影**之后**：已被投影卸载为占位文本的旧图不在
/// 请求里，不触发预检——预算卸载是 MM-2 既有语义，不因纯文本模型
/// 而收紧。
pub(crate) fn modality_preflight(
    items: &[ModelItem],
    capabilities: &ModelCapabilities,
    model_id: &str,
) -> Result<(), String> {
    let images = items.iter().flat_map(model_item_image_parts).count();
    if images > 0 && !capabilities.accepts_image_input() {
        return Err(format!(
            "this model ({model_id}) does not accept image input but the request still carries \
             {images} image part(s) (images already in this session's history included); switch \
             back to a vision model (e.g. GLM 5.3 Flash) or start a fresh session with /new"
        ));
    }
    Ok(())
}

impl ModelOptions {
    pub(crate) fn request_prefix_tokens(&self) -> u64 {
        self.request_prefix
            .as_deref()
            .map_or(0, |text| 16 + estimate_tokens_conservative(text) as u64)
    }

    pub(crate) fn runtime_updates_tokens(&self) -> u64 {
        self.runtime_updates.iter().fold(0u64, |acc, update| {
            acc.saturating_add(16 + estimate_tokens_conservative(&update.text) as u64)
        })
    }

    pub(crate) fn request_tail_tokens(&self) -> u64 {
        self.request_tail
            .as_deref()
            .map_or(0, |text| 16 + estimate_tokens_conservative(text) as u64)
    }

    /// 稳定前缀块、追加式更新与易变尾部块的合并 token 开销，供压力计、校准器与预算扣除共用。
    pub(crate) fn request_overhead_tokens(&self) -> u64 {
        self.request_prefix_tokens()
            .saturating_add(self.runtime_updates_tokens())
            .saturating_add(self.request_tail_tokens())
    }
}

/// Conservative per-item estimate shared by request preflight, compaction,
/// `/context`, steering, and goal continuation. Keeping ToolResult images in
/// this walker closes the otherwise easy-to-miss recursive visual-cost gap.
pub(crate) fn estimate_model_item_tokens(item: &ModelItem) -> u64 {
    estimate_model_item_tokens_for_family(item, None)
}

/// Family-aware per-item estimate: applies DeepSeek v41 soft vision token
/// pricing (14px patch, 3:1 downsample, 544×544 floor, 1024 cap) on
/// `ModelFamily::DeepSeek` routes while leaving non-DeepSeek routes unchanged.
pub(crate) fn estimate_model_item_tokens_for_family(
    item: &ModelItem,
    family: Option<ModelFamily>,
) -> u64 {
    estimate_model_item_tokens_for_route(item, family, None)
}

pub(crate) fn estimate_model_item_tokens_for_route(
    item: &ModelItem,
    family: Option<ModelFamily>,
    preview_max_long_edge: Option<u32>,
) -> u64 {
    let mut tokens = 16usize;
    match item {
        ModelItem::User { content } | ModelItem::Assistant { content, .. } => {
            for part in content {
                match part {
                    ContentPart::Text(text) => {
                        tokens += estimate_tokens_conservative(text);
                    }
                    ContentPart::Image { path, meta, .. } => {
                        tokens += super::deepseek_vision::estimate_image_tokens_for_route(
                            std::path::Path::new(path),
                            family,
                            preview_max_long_edge,
                        ) as usize;
                        if meta.is_some() {
                            tokens += 32;
                        }
                    }
                }
            }
        }
        ModelItem::ToolResult(result) => {
            tokens += serde_json::to_string(item)
                .map(|text| estimate_tokens_conservative(&text))
                .unwrap_or(64);
            for part in &result.image_parts {
                match part {
                    ContentPart::Text(text) => {
                        tokens += estimate_tokens_conservative(text);
                    }
                    ContentPart::Image { path, meta, .. } => {
                        tokens += super::deepseek_vision::estimate_image_tokens_for_route(
                            std::path::Path::new(path),
                            family,
                            preview_max_long_edge,
                        ) as usize;
                        if meta.is_some() {
                            tokens += 32;
                        }
                    }
                }
            }
        }
        ModelItem::ToolCall(_) | ModelItem::ProviderState(_) => {
            tokens += serde_json::to_string(item)
                .map(|text| estimate_tokens_conservative(&text))
                .unwrap_or(64);
        }
    }
    tokens as u64
}

/// 判定指定端点与生效请求体是否会回传纯文本助手消息的 `reasoning_content`；
/// `providers::openai_compatible::messages` 与本地上下文估算共用这一唯一判定规则。
pub(crate) fn replay_plain_reasoning(
    endpoint: &str,
    body: &serde_json::Map<String, Value>,
) -> bool {
    if body
        .get("thinking")
        .and_then(|v| v.get("type"))
        .and_then(Value::as_str)
        == Some("disabled")
    {
        return false;
    }
    let Ok(url) = url::Url::parse(endpoint) else {
        return false;
    };
    match url.host_str().unwrap_or_default() {
        "api.deepseek.com" => body
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty()),
        "open.bigmodel.cn" | "api.z.ai" => body
            .get("thinking")
            .and_then(|v| v.get("clear_thinking"))
            .and_then(Value::as_bool)
            .map(|clear| !clear)
            .unwrap_or_else(|| url.path().starts_with("/api/coding/")),
        _ => false,
    }
}

/// 从 `ModelConfig`、是否携带工具及可选的请求级 `provider_options` 推导纯文本思考回传策略。
pub(crate) fn config_replays_plain_reasoning(
    config: &ModelConfig,
    has_tools: bool,
    provider_options: Option<&Value>,
) -> bool {
    if config.protocol != ModelProtocol::OpenAiCompatible {
        return false;
    }
    let mut body = serde_json::Map::new();
    if let Value::Object(extra) = &config.extra_body
        && let Some(thinking) = extra.get("thinking")
    {
        body.insert("thinking".into(), thinking.clone());
    }
    if let Some(Value::Object(options)) = provider_options
        && let Some(thinking) = options.get("thinking")
    {
        body.insert("thinking".into(), thinking.clone());
    }
    if has_tools {
        body.insert("tools".into(), serde_json::json!([true]));
    }
    replay_plain_reasoning(&config.endpoint, &body)
}

/// 检查某条 `ModelItem::Assistant` 所属的助手步是否紧随工具调用（与 Chat Completions 分组一致）。
fn assistant_has_tool_calls(items: &[ModelItem], assistant_index: usize) -> bool {
    for next in &items[assistant_index + 1..] {
        match next {
            ModelItem::ToolCall(_) => return true,
            ModelItem::User { .. } | ModelItem::Assistant { .. } => return false,
            ModelItem::ToolResult(_) | ModelItem::ProviderState(_) => {}
        }
    }
    false
}

/// 按当前模型协议与端点规则估算单条消息的有效 token（零克隆；`assistant_has_tools` 表示该助手步后紧跟工具调用）。
pub(crate) fn estimate_single_item_tokens_for_config(
    config: &ModelConfig,
    item: &ModelItem,
    replay_plain: bool,
    assistant_has_tools: bool,
) -> u64 {
    // 非当前协议的 ProviderState 不会上线发往模型，不计入 token 估算。
    if let ModelItem::ProviderState(state) = item {
        let active_provider = match config.protocol {
            ModelProtocol::OpenAiResponses => Some("openai"),
            ModelProtocol::DeepSeekMessages => Some("deepseek-messages"),
            ModelProtocol::OpenAiCompatible => None,
        };
        if active_provider != Some(state.provider.as_str()) {
            return 0;
        }
    }
    let mut tokens = estimate_model_item_tokens_for_route(
        item,
        config.model_family,
        Some(config.image_policy.preview_max_long_edge),
    );
    if let ModelItem::Assistant {
        reasoning: Some(reasoning),
        ..
    } = item
        && !reasoning.is_empty()
    {
        let replays_reasoning = match config.protocol {
            ModelProtocol::OpenAiCompatible => replay_plain || assistant_has_tools,
            // DeepSeek Messages 在 push_item_blocks 中始终以 thinking 块回放非空 reasoning。
            ModelProtocol::DeepSeekMessages => true,
            ModelProtocol::OpenAiResponses => false,
        };
        if replays_reasoning {
            tokens = tokens.saturating_add(estimate_tokens_conservative(reasoning) as u64);
        }
    }
    tokens
}

/// 按当前模型协议与端点规则估算消息切片的 token，准确计入会上线的 `reasoning_content` 开销。
pub(crate) fn estimate_items_tokens_for_config(
    config: &ModelConfig,
    items: &[ModelItem],
    has_tools: bool,
    provider_options: Option<&Value>,
) -> u64 {
    let replay_plain = config_replays_plain_reasoning(config, has_tools, provider_options);
    let mut tokens = 0u64;
    for (index, item) in items.iter().enumerate() {
        let has_calls =
            matches!(item, ModelItem::Assistant { .. }) && assistant_has_tool_calls(items, index);
        tokens = tokens.saturating_add(estimate_single_item_tokens_for_config(
            config,
            item,
            replay_plain,
            has_calls,
        ));
    }
    tokens
}

/// 按目标模型配置估算完整请求输入 token（含按端点规则实际回传的 `reasoning_content`）。
pub(crate) fn estimate_request_tokens_for_config(
    config: &ModelConfig,
    instructions: Option<&str>,
    items: &[ModelItem],
    tools: &[crate::tool::ToolDefinition],
    provider_options: Option<&Value>,
) -> u64 {
    let mut tokens = 0u64;
    if let Some(text) = instructions {
        tokens = tokens.saturating_add(estimate_tokens_conservative(text) as u64);
    }
    tokens = tokens.saturating_add(estimate_items_tokens_for_config(
        config,
        items,
        !tools.is_empty(),
        provider_options,
    ));
    for definition in tools {
        let schema = serde_json::to_string(&definition.input_schema)
            .map(|text| estimate_tokens_conservative(&text))
            .unwrap_or(256);
        let tool_tokens = estimate_tokens_conservative(&definition.name)
            + estimate_tokens_conservative(&definition.description)
            + schema;
        tokens = tokens.saturating_add(tool_tokens as u64);
    }
    tokens
}

/// FP-01 预留制的请求估算（非 tokenizer，宁可高估）：instructions +
/// 对话 items + 工具定义全部计入——兼容端点每轮请求都会真实计费
/// 这些 input（累计制账单的同构面）。
pub fn estimate_request_tokens(
    instructions: Option<&str>,
    items: &[ModelItem],
    tools: &[crate::tool::ToolDefinition],
) -> u64 {
    let mut tokens = 0usize;
    if let Some(text) = instructions {
        tokens += estimate_tokens_conservative(text);
    }
    for item in items {
        tokens = tokens.saturating_add(estimate_model_item_tokens(item) as usize);
    }
    for definition in tools {
        let schema = serde_json::to_string(&definition.input_schema)
            .map(|text| estimate_tokens_conservative(&text))
            .unwrap_or(256);
        tokens += estimate_tokens_conservative(&definition.name)
            + estimate_tokens_conservative(&definition.description)
            + schema;
    }
    tokens as u64
}

pub(crate) fn image_projection_totals(items: &[ModelItem]) -> (u64, u64, u64) {
    image_projection_totals_for_family(items, None)
}

pub(crate) fn image_projection_totals_for_family(
    items: &[ModelItem],
    family: Option<ModelFamily>,
) -> (u64, u64, u64) {
    let mut images = 0u64;
    let mut bytes = 0u64;
    let mut tokens = 0u64;
    for part in items.iter().flat_map(model_item_image_parts) {
        let ContentPart::Image { path, .. } = part else {
            unreachable!("image walker yields only image parts")
        };
        images = images.saturating_add(1);
        tokens = tokens.saturating_add(super::deepseek_vision::estimate_image_tokens_for_family(
            std::path::Path::new(path),
            family,
        ));
        // An unreadable image is not credited with zero bytes. The adapter
        // will turn it into a path-free unavailable notice, while projection
        // treats it as over-budget and removes it when it is old.
        bytes = bytes.saturating_add(
            std::fs::symlink_metadata(path)
                .ok()
                .filter(|metadata| metadata.file_type().is_file())
                .map_or(u64::MAX, |metadata| metadata.len()),
        );
    }
    (images, bytes, tokens)
}

impl ImageProjectionBudget {
    /// The common request pressure line, including the output reserve.
    pub(crate) fn request_token_limit(&self) -> Option<u64> {
        let window = u64::from(self.max_context_tokens?);
        Some(window)
    }
}

pub(crate) fn image_projection_is_over_budget(
    items: &[ModelItem],
    instructions: Option<&str>,
    tools: &[crate::tool::ToolDefinition],
    options: &ModelOptions,
    budget: &ImageProjectionBudget,
) -> bool {
    let (images, bytes, _) = image_projection_totals_for_family(items, budget.model_family);
    if images > budget.max_request_images as u64 || bytes > budget.max_request_image_bytes {
        return true;
    }
    budget.request_token_limit().is_some_and(|limit| {
        // 与 ContextBudget 保持单一输出预留口径（预设继承态使用 CLAT_OUTPUT_RESERVE，
        // 避免大输出上限预设在远低于自动压缩阈值处被误判超限）。
        let reserve = budget.output_reserve.or(options.output_limit);
        let config = ModelConfig {
            model_family: budget.model_family,
            max_context_tokens: Some(limit as u32),
            output_limit: reserve,
            ..Default::default()
        };
        ContextBudget::resolve(&config).map_or(true, |resolved| {
            resolved.is_some_and(|resolved| {
                estimate_request_tokens_for_config(&config, instructions, items, tools, None)
                    .saturating_add(options.request_overhead_tokens())
                    > resolved.capacity
            })
        })
    })
}

/// Apply the same image preview at a run boundary and reject any remaining
/// budget overflow before provider I/O. The latest user turn stays protected.
pub(crate) fn project_items_for_image_budget(
    items: &[ModelItem],
    instructions: Option<&str>,
    tools: &[crate::tool::ToolDefinition],
    options: &ModelOptions,
) -> Result<(Vec<ModelItem>, ImageProjectionReport), String> {
    let (projected, report) = preview_items_for_image_budget(items, instructions, tools, options);
    if let Some(budget) = options.image_projection.as_ref()
        && image_projection_is_over_budget(&projected, instructions, tools, options, budget)
    {
        let protected_start = projected
            .iter()
            .rposition(|item| matches!(item, ModelItem::User { .. }))
            .unwrap_or(0);
        let (images, bytes, _) = image_projection_totals(&projected[protected_start..]);
        return Err(format!(
            "the current request remains above the frozen visual/context budget (current turn: {images} images, {bytes} bytes); remove images, reduce the prompt, or choose a model with a larger context window"
        ));
    }
    Ok((projected, report))
}

/// Read-only preview of image offload, including requests still over budget.
/// Inspection must be able to report the usage that prevents a request from fitting.
pub(crate) fn preview_items_for_image_budget(
    items: &[ModelItem],
    instructions: Option<&str>,
    tools: &[crate::tool::ToolDefinition],
    options: &ModelOptions,
) -> (Vec<ModelItem>, ImageProjectionReport) {
    let _ = (instructions, tools);
    let family = options
        .image_projection
        .as_ref()
        .and_then(|budget| budget.model_family);
    let (images, bytes, tokens) = image_projection_totals_for_family(items, family);
    (
        items.to_vec(),
        ImageProjectionReport {
            original_images: images,
            retained_images: images,
            retained_bytes: bytes,
            retained_tokens: tokens,
            ..Default::default()
        },
    )
}

/// Frozen per-run bounds for deterministic image offload. These are distinct
/// from per-message admission and the final serialized HTTP-body fence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageProjectionBudget {
    pub max_context_tokens: Option<u32>,
    /// 与自动压缩及容量环一致的输出预留；None 时回退到请求自身的 output_limit。
    pub output_reserve: Option<u32>,
    pub max_request_images: usize,
    pub max_request_image_bytes: u64,
    /// 模型家族（DeepSeek 走 v41 软视觉 token 计价，None 走通用 512px tile 估算）。
    pub model_family: Option<ModelFamily>,
}

impl ImageProjectionBudget {
    pub const MAX_REQUEST_IMAGES: usize = 12;
    pub const MAX_REQUEST_IMAGE_BYTES: u64 = 20_000_000;

    pub fn for_config(config: &ModelConfig) -> Self {
        Self {
            max_context_tokens: config.max_context_tokens,
            output_reserve: Some(config.compaction_output_reserve()),
            max_request_images: Self::MAX_REQUEST_IMAGES,
            max_request_image_bytes: Self::MAX_REQUEST_IMAGE_BYTES,
            model_family: config.model_family,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ImageProjectionReport {
    pub original_images: u64,
    pub retained_images: u64,
    pub retained_bytes: u64,
    pub retained_tokens: u64,
    pub offloaded_images: u64,
    pub first_offloaded_image: Option<u64>,
}
