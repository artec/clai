//! configuration implementation behind the stable model contract.
use super::*;
use std::fmt;

/// 模型权重家族标识（INV-DSF9：与平台/网关能力正交解耦）。
/// 内置官方与第三方预设显式声明；自定义路由默认 `None`，用户可手动指定以启用
/// L2 模型家族插件（`builtin.deepseek`），绝不按模型名猜平台或网关能力。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFamily {
    #[serde(rename = "deepseek")]
    DeepSeek,
}

impl fmt::Display for ModelFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeepSeek => f.write_str("DeepSeek"),
        }
    }
}

/// 路由对系统提示词变更的承载方式（L3 协议与平台能力声明）。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemPromptUpdateMode {
    /// 传统头部重写：更新顶层 `system`（或首条 system 消息）。
    #[default]
    Head,
    /// 历史内追加更新：冻结首条 system 前缀，后续变化以历史内消息追加。
    InHistory,
}

/// 路由对工具集合变更的承载方式（L3 协议与平台能力声明）。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolUpdateMode {
    /// 每次全量发送当前工具定义。
    #[default]
    Full,
    /// 增量追加：支持 deferred 声明与 `tool_addition` 激活，保护 KV Cache 前缀。
    AdditionOnly,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelProtocol {
    OpenAiResponses,
    OpenAiCompatible,
    #[serde(rename = "deepseek_messages")]
    DeepSeekMessages,
}

impl ModelProtocol {
    pub const ALL: [Self; 3] = [
        Self::OpenAiCompatible,
        Self::OpenAiResponses,
        Self::DeepSeekMessages,
    ];

    pub fn next(self) -> Self {
        match self {
            Self::OpenAiCompatible => Self::OpenAiResponses,
            Self::OpenAiResponses => Self::DeepSeekMessages,
            Self::DeepSeekMessages => Self::OpenAiCompatible,
        }
    }

    pub fn previous(self) -> Self {
        match self {
            Self::OpenAiCompatible => Self::DeepSeekMessages,
            Self::OpenAiResponses => Self::OpenAiCompatible,
            Self::DeepSeekMessages => Self::OpenAiResponses,
        }
    }

    pub fn default_request_path(self) -> &'static str {
        match self {
            Self::OpenAiResponses => "/responses",
            Self::OpenAiCompatible => "/chat/completions",
            Self::DeepSeekMessages => "/v1/messages",
        }
    }
}

impl fmt::Display for ModelProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OpenAiResponses => f.write_str("OpenAI Responses"),
            Self::OpenAiCompatible => f.write_str("OpenAI Compatible"),
            Self::DeepSeekMessages => f.write_str("DeepSeek Messages"),
        }
    }
}

/// 模型路由键：与 journal `assistant/message` 的 `source {provider,
/// model}` 同一口径（provider 由 agent 运行时传 `protocol.to_string()`）。
/// 状态栏 Cache 口径按它分桶（INV-C1：按路由累计、切换不混合不清零）；
/// journal 折叠、运行事件活账（RunEvent::ModelRequested）、当前配置
/// 显示三端共用，防键漂移。
pub fn model_route_key(protocol: &str, model: &str) -> String {
    format!("{protocol}/{model}")
}

/// INV-MM2-1：模型输入模态词表（能力快照的原子）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
}

/// INV-MM2-1/2：模型输入能力的冻结快照——attach admission、serve、
/// tool catalog（view_image 门控）、provider 投影消费同一份。内置
/// 预设在 `apply` 时 stamp；custom 配置持久化自己的值（编辑器显式
/// 选择归 MM-2 W2 切片，此前默认 fail-closed 纯文本）。禁止按模型
/// 名猜能力、禁止 paid 400 探测。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelCapabilities {
    pub input_modalities: Vec<Modality>,
    pub tool_result_modalities: Vec<Modality>,
    /// 图片输入能力是否有**自有 live 探针证据**（INV-MM2-2：仅厂商
    /// 文档声明 → false，attach 拒绝并给可行动错误——不给全员为
    /// 未验证能力买单）。
    pub image_input_verified: bool,
    /// L3 能力：系统提示词变更的承载方式（默认 `Head`；声明 `InHistory` 时保护前缀缓存）。
    #[serde(default)]
    pub system_prompt_update: SystemPromptUpdateMode,
    /// L3 能力：工具集合变更的承载方式（默认 `Full`；声明 `AdditionOnly` 时增量激活）。
    #[serde(default)]
    pub tool_update: ToolUpdateMode,
}

impl Default for ModelCapabilities {
    fn default() -> Self {
        // fail-closed：custom/旧配置一律纯文本、Head 系统更新与全量工具发送。
        Self {
            input_modalities: vec![Modality::Text],
            tool_result_modalities: vec![Modality::Text],
            image_input_verified: false,
            system_prompt_update: SystemPromptUpdateMode::Head,
            tool_update: ToolUpdateMode::Full,
        }
    }
}

impl ModelCapabilities {
    /// attach admission 的唯一判据（INV-MM2-2）。
    pub fn accepts_image_input(&self) -> bool {
        self.input_modalities.contains(&Modality::Image) && self.image_input_verified
    }

    /// 原生 `role: "tool"` 直接内联图片的能力判定（如 GLM 实证路线）；
    /// 未声明该能力的视觉模型由 provider adapter 通过紧随工具结果之后的
    /// `role: "user"` 图片消息安全投递（INV-MMU2）。
    pub fn accepts_image_tool_results(&self) -> bool {
        self.accepts_image_input() && self.tool_result_modalities.contains(&Modality::Image)
    }

    /// `view_image` 工具可见性的唯一判据（INV-MMU1）：任何已验证或官方声明
    /// 支持图片输入的模型（含全部第三方多模态预设与 `/vision-probe` 自定义模型）
    /// 均可使用 `view_image`。
    pub fn can_use_view_image(&self) -> bool {
        self.accepts_image_input()
    }

    pub fn supports_in_history_system_updates(&self) -> bool {
        self.system_prompt_update == SystemPromptUpdateMode::InHistory
    }

    pub fn supports_addition_only_tools(&self) -> bool {
        self.tool_update == ToolUpdateMode::AdditionOnly
    }
}

/// 请求侧整图预览长边默认上限（与高清持久原图解耦，INV-MMU4）。
pub const DEFAULT_PREVIEW_MAX_LONG_EDGE: u32 = 2048;

fn default_preview_max_long_edge() -> u32 {
    DEFAULT_PREVIEW_MAX_LONG_EDGE
}

/// 请求侧图片策略（F-2/F-3/F-5 的词表冻结；MM-2 W6 与 MM-U3 消费并
/// 强制）。custom 配置默认 = CLAT 全局 admission 口径。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageRequestPolicy {
    /// 发给该通道的 media type 白名单。
    pub media_types: Vec<String>,
    pub max_images: usize,
    pub max_bytes: u64,
    /// 发往模型的整图预览长边上限（小图与局部裁片若未超过则直通原分辨率）。
    #[serde(default = "default_preview_max_long_edge")]
    pub preview_max_long_edge: u32,
}

impl Default for ImageRequestPolicy {
    fn default() -> Self {
        Self {
            media_types: vec!["image/png".into(), "image/jpeg".into()],
            max_images: 8,
            max_bytes: 4 * 1024 * 1024,
            preview_max_long_edge: DEFAULT_PREVIEW_MAX_LONG_EDGE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    /// Identifier of the built-in preset this configuration came from, if any.
    pub preset: Option<String>,
    /// INV-DSF9：模型权重家族标识（与平台/网关能力正交解耦；旧配置默认 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_family: Option<ModelFamily>,
    pub protocol: ModelProtocol,
    pub model: String,
    pub endpoint: String,
    pub request_path: String,
    pub auth_header: String,
    pub auth_prefix: String,
    pub extra_headers: Value,
    pub extra_body: Value,
    pub output_limit: Option<u32>,
    pub temperature: Option<f64>,
    pub parallel_tool_calls: bool,
    /// 上下文窗口预算（tokens）。`None`（旧配置默认）时自动压缩关闭；
    /// `/compact` 手动路径不受此限制。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u32>,
    /// 思考强度档位（DeepSeek/GLM）。`None`（旧配置默认）跟随预设与
    /// 服务端默认；`Some` 是用户显式选择，加载时经
    /// [`apply_thinking_level`] 映射进 `extra_body` 后随请求发送。
    /// 存成一等字段而不是直接放 `extra_body`：`model_state()` 每次加载
    /// 都会 `preset.apply` 整体重置 `extra_body`，只有独立字段能在
    /// 回填后存活。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
    /// per-run token 花费护栏（B1，2026-08-22 定案；BUDGET-1 2026-10-15
    /// 修订缺省语义）：口径 `input_tokens + output_tokens`（缓存命中
    /// 计入 input、不重复计）。`None` = **无本地累计硬顶**（缺省；不再
    /// 解析为任何 CLAT 私设的默认 cap）；`Some(0)` = 显式关闭（文档
    /// 标注不建议）；`Some(n>0)` = 用户明确上限 n。独立一等字段（同
    /// `thinking_level` 的存活理由）；过顶 → run 以三要素错误终止，
    /// 50%/90% 各一次持久化预警（`clat/budget`，ignorable 事件）——
    /// 预警与硬停都只在显式 cap 存在时发生。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_token_budget: Option<u64>,
    /// INV-MM2-1：模型输入能力快照。内置预设 `apply` 时 stamp；旧
    /// 配置/未选择能力的 custom 配置反序列化为 fail-closed 纯文本。
    #[serde(default)]
    pub capabilities: ModelCapabilities,
    /// INV-MM2-6 词表（F-2/F-3/F-5）：请求侧图片策略。预设 stamp；
    /// custom 默认 = CLAT 全局 admission 口径（W6 起强制）。
    #[serde(default)]
    pub image_policy: ImageRequestPolicy,
    /// INV-MM2-3（MM-2 W2）：typed 显式 overrides——preset 切换不
    /// 碰它（用户真正的 override 存活），merge 在
    /// [`ModelConfig::apply_overrides`]。
    #[serde(default)]
    pub overrides: ModelOverrides,
    /// INV-MM2-3 迁移版本：`None` = 旧配置未迁移（load 时按字段
    /// 精确相等语义生成 overrides 并写 1，见
    /// [`ModelConfig::migrate_legacy_overrides`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides_version: Option<u32>,
    /// PR-12：per-route 压缩阈值覆写（默认空，保持全局 95% 阈值与余量驱动策略不变）。
    #[serde(default, skip_serializing_if = "CompactionOverrides::is_empty")]
    pub compaction: CompactionOverrides,
    /// PR-05：按路由覆写最大请求尝试次数（含首次；None 走协议/全局默认，旧配置零变化）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_max_attempts: Option<usize>,
}

/// PR-12：按路由可配置的压缩水位覆写（所有字段可选，缺省回落 CLAT 全局默认策略）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompactionOverrides {
    /// 自动压缩阈值封顶百分比（1..=99，默认 95）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_percent: Option<u8>,
    /// 基于消息可用空间的渐进安全缓冲百分比（0..=99，默认 6）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headroom_percent: Option<u8>,
    /// 压缩尾部保留 token 数（默认 `min(16%, 16_384)`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain_tokens: Option<u64>,
    /// 迟滞压透低水位占阈值的百分比（1..=99，默认 40）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_target_percent: Option<u8>,
}

impl CompactionOverrides {
    pub fn is_empty(&self) -> bool {
        self.threshold_percent.is_none()
            && self.headroom_percent.is_none()
            && self.retain_tokens.is_none()
            && self.drain_target_percent.is_none()
    }
}

/// INV-MM2-3：一等字段的三态 override。`Inherit` 跟随 preset-managed
/// 默认；`Set` 显式用户值（预设切换存活）；`Clear` 是 suppress/
/// tombstone——字段完全不发（如 output_limit Clear → 请求不带
/// `max_tokens`）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Override<T> {
    #[default]
    Inherit,
    Set(T),
    Clear,
}

impl<T> Override<T> {
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }
}

/// INV-MM2-3：typed overrides 词表（冻结面）。`run_token_budget` 是
/// 纯用户 run policy，**不在** preset/override 词表内——预设与
/// overrides 都不重置它。受控 extra body/header 的 allowlist 层走
/// `extra_body`/`extra_headers`（值 `null` = tombstone，W2 起
/// provider 侧抑制该键）。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct ModelOverrides {
    #[serde(default, skip_serializing_if = "Override::is_inherit")]
    pub output_limit: Override<u32>,
    #[serde(default, skip_serializing_if = "Override::is_inherit")]
    pub temperature: Override<f64>,
    #[serde(default, skip_serializing_if = "Override::is_inherit")]
    pub parallel_tool_calls: Override<bool>,
    #[serde(default, skip_serializing_if = "Override::is_inherit")]
    pub thinking_level: Override<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Override::is_inherit")]
    pub max_context_tokens: Override<u32>,
}

/// CLAT's own reply reserve for automatic compaction and the context ring.
/// Built-in presets keep the vendor maximum as the request ceiling. A
/// user-set Max Output replaces this reserve.
pub const CLAT_OUTPUT_RESERVE: u32 = 32 * 1024;

impl ModelConfig {
    /// Output tokens compaction and the context ring hold back.
    ///
    /// Preset inherit uses [`CLAT_OUTPUT_RESERVE`], never above the vendor
    /// maximum. An explicit Max Output, including Clear, keeps the previous
    /// configured value.
    pub(crate) fn compaction_output_reserve(&self) -> u32 {
        let configured = self.output_limit.unwrap_or(4096);
        if !self.overrides.output_limit.is_inherit() {
            return configured;
        }
        let Some(vendor) = self
            .preset
            .as_deref()
            .and_then(crate::presets::preset_by_id)
            .map(|preset| preset.output_limit)
        else {
            return configured;
        };
        configured.min(vendor).min(CLAT_OUTPUT_RESERVE)
    }

    /// Effective configuration: migrate → preset defaults → explicit overrides.
    pub(crate) fn normalized(mut self) -> Self {
        self.migrate_legacy_overrides();
        if let Some(preset) = self
            .preset
            .as_deref()
            .and_then(crate::presets::preset_by_id)
        {
            preset.apply(&mut self);
        }
        self.apply_overrides();
        self
    }
    /// Provider request projection for the tri-state parallel-tools field.
    /// The legacy/effective bool remains available to UI code, while Clear
    /// must omit the wire key entirely instead of silently sending `true`.
    pub fn request_parallel_tool_calls(&self) -> Option<bool> {
        match self.overrides.parallel_tool_calls {
            Override::Clear => None,
            Override::Inherit | Override::Set(_) => Some(self.parallel_tool_calls),
        }
    }

    /// INV-MM2-3 冻结合并序的第三步：preset-managed 默认（apply 已
    /// stamp）之上应用 typed 显式 overrides。**thinking_level 的厂商
    /// 映射在本函数内一次完成**——`model_state()` 之后不得再二次改
    /// `extra_body`。allowlisted extra 层（第四步）在 provider 请求
    /// 构造时合并（`merge_extra_body`，null = tombstone）。
    pub fn apply_overrides(&mut self) {
        let preset = self
            .preset
            .as_deref()
            .and_then(crate::presets::preset_by_id);
        apply_seeded_u32_override(
            &mut self.overrides.output_limit,
            &mut self.output_limit,
            preset.map(|p| (p.output_limit, historical_preset_output(p.id))),
        );
        match self.overrides.temperature {
            Override::Inherit => {}
            Override::Set(value) => self.temperature = Some(value),
            Override::Clear => self.temperature = None,
        }
        match self.overrides.parallel_tool_calls {
            Override::Inherit => {}
            Override::Set(value) => self.parallel_tool_calls = value,
            // Clear：请求不携带 parallel_tool_calls（provider 侧按
            // Option<bool>=None 处理——由 build_request_options 消费
            // config 的 None 语义；这里保持 true/false 一等字段在
            // Clear 时回落端点默认）。
            Override::Clear => self.parallel_tool_calls = true,
        }
        apply_seeded_u32_override(
            &mut self.overrides.max_context_tokens,
            &mut self.max_context_tokens,
            preset.map(|p| (p.context_window, historical_preset_window(p.id))),
        );
        match self.overrides.thinking_level {
            Override::Inherit => {}
            Override::Set(level) => {
                let vendor = endpoint_vendor(&self.endpoint);
                // OC-17：按**该模型**的阶梯门控注入——OpenCode 网关
                // effort 数组逐模型各异，跨模型携带的档位（如 grok 上
                // 的 Max）注入即网关 400。阶梯外的 Set 保留预设 stamp
                // 的 effort 不动（有效 pin 照发）；一等字段仍回填，
                // effective_thinking_level 同口径回落显示。
                if crate::model::model_thinking_levels(vendor, &self.model).contains(&level) {
                    apply_thinking_level(&mut self.extra_body, vendor, &self.model, level);
                }
                // 一等字段回填（UI/持久层继续读它；merge 的唯一事实
                // 源是 overrides）。
                self.thinking_level = Some(level);
            }
            Override::Clear => {
                if let Some(map) = self.extra_body.as_object_mut() {
                    map.remove("reasoning_effort");
                }
                self.thinking_level = None;
            }
        }
    }

    /// INV-MM2-3 旧配置迁移（版本门 + 幂等）：与**当时 preset-managed
    /// key/value 精确相等**的值归 Inherit；不相等归显式 Set。旧 schema
    /// 无 Clear 表达（None 即跟随预设 = Inherit），如实记档。无预设的
    /// custom 配置按 ModelConfig 缺省为 managed 基线同律比较。
    /// OC-18：比较族包含 `historical_preset_output`/`historical_preset_window`
    /// （私有，同文件下方）的历史种值——预设表在种值之后变更时，旧种值不得被升格为用户
    /// 显式 Set（真机红：grok 的 500,000 毒化链——旧二进制种下、
    /// OC-13 改钉后迁移误判，override 把新钉值永久盖回）。
    pub fn migrate_legacy_overrides(&mut self) {
        if self.overrides_version.is_some() {
            return;
        }
        let preset = self
            .preset
            .as_deref()
            .and_then(crate::presets::preset_by_id);
        let managed_output = preset.map(|preset| preset.output_limit);
        let managed_window = preset.map(|preset| preset.context_window);
        let managed_parallel = preset.is_none_or(|preset| preset.parallel_managed_default());
        let seed_output = preset.map(|preset| historical_preset_output(preset.id));
        let seed_window = preset.map(|preset| historical_preset_window(preset.id));

        self.overrides.output_limit = match self.output_limit {
            Some(value)
                if Some(value) != managed_output
                    && !seed_output.is_some_and(|seeds| seeds.contains(&value)) =>
            {
                Override::Set(value)
            }
            _ => Override::Inherit,
        };
        self.overrides.temperature = match self.temperature {
            Some(value) => Override::Set(value),
            None => Override::Inherit,
        };
        self.overrides.parallel_tool_calls = if self.parallel_tool_calls == managed_parallel {
            Override::Inherit
        } else {
            Override::Set(self.parallel_tool_calls)
        };
        self.overrides.thinking_level = match self.thinking_level {
            Some(level) => Override::Set(level),
            None => Override::Inherit,
        };
        self.overrides.max_context_tokens = match self.max_context_tokens {
            Some(value)
                if Some(value) != managed_window
                    && !seed_window.is_some_and(|seeds| seeds.contains(&value)) =>
            {
                Override::Set(value)
            }
            _ => Override::Inherit,
        };
        self.overrides_version = Some(1);
    }
}

/// OC-18 自愈：若 Override::Set 命中该预设的历史种值，则回落当前预设值并同步恢复 Inherit，
/// 避免老配置绕过预设管理规则（如 `CLAT_OUTPUT_RESERVE`）。
fn apply_seeded_u32_override(
    slot: &mut Override<u32>,
    target: &mut Option<u32>,
    preset: Option<(u32, &'static [u32])>,
) {
    match *slot {
        Override::Inherit => {}
        Override::Set(value) => {
            if let Some((current, seeds)) = preset
                && seeds.contains(&value)
            {
                *slot = Override::Inherit;
                *target = Some(current);
            } else {
                *target = Some(value);
            }
        }
        Override::Clear => *target = None,
    }
}

/// OC-18：CLAT 自己种过、后因钉值修正而改变的**历史种值**（TC-6 的
/// 950,000 僵尸种值同族语义，收口为 per-preset 表）。两个消费点：
/// legacy 迁移分类（旧种值归 Inherit）与 `apply_overrides` 自愈
///（已毒化的 `Set` 加载即回落当前预设值）。设计常数口径（TC-6 反证：
/// 合法用户值撞上历史种值的概率可忽略）；预设钉值再次变更时把被替换
/// 的旧值追加进对应表。
fn historical_preset_output(preset_id: &str) -> &'static [u32] {
    match preset_id {
        // OC-13：窗=输出钉值改 262,144 实用档。
        "opencode-grok-4.7" => &[500_000],
        // OC-13：同因（原始 1M/1M）。
        "opencode-kimi-k3" | "opencode-kimi-k3.1-pro" => &[1_000_000],
        // OC-14：网关原值 384,000（十进制）修正。
        "opencode-deepseek-v4-pro" | "opencode-deepseek-v4.1-flash" => &[384 * 1024],
        _ => &[],
    }
}

fn historical_preset_window(preset_id: &str) -> &'static [u32] {
    match preset_id {
        // OC-14：网关原值 1,048,576 修正（旧钉 1M 整）。
        "opencode-kimi-k3" | "opencode-kimi-k3.1-pro" => &[1_000_000],
        _ => &[],
    }
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            preset: None,
            model_family: None,
            protocol: ModelProtocol::OpenAiCompatible,
            model: String::new(),
            endpoint: String::new(),
            request_path: "/chat/completions".into(),
            auth_header: "Authorization".into(),
            auth_prefix: "Bearer ".into(),
            extra_headers: Value::Object(Default::default()),
            extra_body: Value::Object(Default::default()),
            output_limit: Some(4096),
            temperature: None,
            parallel_tool_calls: true,
            max_context_tokens: None,
            run_token_budget: None,
            thinking_level: None,
            capabilities: ModelCapabilities::default(),
            image_policy: ImageRequestPolicy::default(),
            overrides: ModelOverrides::default(),
            overrides_version: None,
            compaction: CompactionOverrides::default(),
            retry_max_attempts: None,
        }
    }
}
