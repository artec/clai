//! Companion presets kept beside, but outside, the main picker table.
//!
//! Keeping the larger provider notes here prevents the root preset module from
//! regaining the shape budget that the preset-table refactor paid down.

use super::{CLAT_UA, ModelPreset, ModelProtocol, OFFICIAL_VISION_CAPS};

/// Kimi Code `kimi-for-coding`（K2.8 Preview，2026-09-11 已全量上线）：
/// 官方模型表确认同一 Coding 端点、1M 上下文与 low/high/max 档位；
/// 作为旗舰（2026-11-03 起 `k3.1-pro`）的 utility 轻档，使用同一能力
/// 矩阵与凭据槽。负责人裁定：高速版与海外端点不接。
pub(super) const KIMI_FOR_CODING: ModelPreset = ModelPreset {
    id: "kimi-for-coding",
    utility_model: None,
    capabilities: OFFICIAL_VISION_CAPS,
    name: "Kimi for Coding",
    description: "Efficient Kimi Code companion for routine coding work",
    vendor: "Kimi Coding Plan",
    protocol: ModelProtocol::OpenAiCompatible,
    model: "kimi-for-coding",
    endpoint: "https://api.kimi.com/coding/v1",
    request_path: "/chat/completions",
    output_limit: 131_072,
    context_window: 1_000_000,
    reasoning_effort: Some("max"),
    preserve_thinking: false,
    thinking_object: false,
    include_usage: true,
    user_agent: Some(CLAT_UA),
    min_plan_tier: None,
    model_family: None,
};

/// Tencent Hy4 正式版（GA，2026-11-07 负责人令：丢弃 hy4-preview、
/// 全面拥抱 hy4，端点域名跟随官方最新）：参数以官方调用指南为准、
/// TC-0 live probe（docs/research/tc0-probe/manifest.json，授权 key、
/// 产物脱敏）验证意外：
/// - 端点：Hy Token Plan 的 OpenAI 兼容端点，官方套餐文档（2026-11-04
///   更新）现主推 `tokenhub.tencentmaas.com/plan/v3`（与旧拼写
///   `api.lkeap.cloud.tencent.com/plan/v3` 并存，预设随新；厂商识别
///   两个域名都推导为 ModelVendor::Tencent——旧域名只为存量自定义
///   配置保留）。负责人裁定只接 Hy Token Plan，不接通用 Token Plan
///   （多模型聚合，DeepSeek/GLM/Kimi/MiniMax 已有直连预设）；Hy3 作为
///   utility 伴生预设复用该端点；
/// - vendor "Hy Token Plan"（TC-2 ②裁定维持）：归队 GLM Coding Plan /
///   Qwen Token Plan / Kimi Coding Plan 的计划名命名模式；
/// - GA 模型 id `hy4`（官方模型清单 2026-11-04：hy4 与 hy4-preview
///   并列；规格表两 id 同参数：1024k 总窗 / 960k 最大输入 / 64k 最大
///   输出——与 TC-2 钉值同口径，参数零变化）。旧 `hy4-preview` 不留
///   兼容别名（SF-1/K3.1 同款零回退纪律），持久化引用旧 id 的存量
///   配置不再解析为预设；
/// - thinking 由服务端控制：2026-11-30 GA 复测与 2026-12-25 受控复测
///   均确认 plan/v3 上 `reasoning_effort: "none"` / `thinking.type:
///   disabled` 可关闭思考（reasoning_tokens = 0）；`low`/`medium`/
///   `high`/`xhigh`/`max` 均被接受但重复配对采样无稳定单调强度梯度，
///   非法值返回 400 → 前台预设不发 thinking 对象、不发 reasoning_effort，
///   由服务端默认控制；Shift+Tab 维持无档位（thinking.rs Tencent 阶梯）。
///   内部轻量文本任务经 `internal_text_config` 对伴生 `hy4-flash` 发送
///   `reasoning_effort: "none"` 关闭思考以降低 token、加快速度；
/// - output_limit 65,536：网关无上限校验（1,048,576 也受理）、
///   max_tokens 遵守（64→length@64），最长自然生成实测 44,240
///   token——取其上的下一个 2 的幂留余量；GA 官方表 64k 最大输出
///   同口径；
/// - context_window 1,000,000（TC-2 ①：官方口径 1M 总窗口，GLM
///   同款钉法；接口实给分解 ~960K 输入 + 64K 输出——正好解释
///   TC-0 探针的输入 958,177 受理、~1.0M 输入 500 code 20057。
///   纪律（负责人 2026-09-02）：官方文档口径优先，探针只验证
///   意外，不得拿单样本异常压官方声明）；
/// - 流式 usage 随每个 chunk（终 chunk 真值，TC-0 实测）→
///   include_usage=false。GA 指南另文档化 `stream_options.
///   include_usage` 路径，未采纳（现端点行为已带 usage，零参数
///   优先，待探针复核）；
/// - 多模态：**支持视觉输入**（2026-11-07 负责人裁定：此前判 text-only
///   系误判——11-04 Token Plan 清单的"暂不支持多模态"与 image-silent-drop
///   探针结论一并被推翻）。能力位走 OFFICIAL_VISION_CAPS（VP-2
///   officially-declared 通道：input [Text, Image] + verified、图片策略
///   保守档 png+jpeg/≤8 张/≤4MiB）；hy4-flash 伴生同为多模态(负责人确认,2026-11-18)。
pub(super) const HY4: ModelPreset = ModelPreset {
    id: "hy4",
    utility_model: Some("hy4-flash"),
    capabilities: OFFICIAL_VISION_CAPS,
    name: "Hy 4",
    description: "Tencent Hunyuan flagship model via Hy Token Plan",
    vendor: "Hy Token Plan",
    protocol: ModelProtocol::OpenAiCompatible,
    model: "hy4",
    endpoint: "https://tokenhub.tencentmaas.com/plan/v3",
    request_path: "/chat/completions",
    output_limit: 65_536,
    context_window: 1_000_000,
    reasoning_effort: None,
    preserve_thinking: false,
    thinking_object: false,
    include_usage: false,
    user_agent: None,
    min_plan_tier: None,
    model_family: None,
};

/// Tencent Hy4 Flash（Hy Token Plan，2026-11-18 负责人令：退役 hy3、
/// hy4-flash 接任 utility 伴生）：官方 Token Plan 模型清单（2026-11-16
/// 更新）已收录 `hy4-flash`——与 hy4 完全同形（1024k 总窗 / 960k 最大
/// 输入 / 64k 最大输出），定位"轻量高效日常主力"，积分单价更低，
/// 标题/建议等 utility 任务足够。Token Plan 页仍注"暂不支持多模态"
/// → 多模态(负责人确认 2026-11-18)。2026-11-30 GA 流式复测：plan/v3 上
/// `hy4` 与 `hy4-flash` 均已支持 `reasoning_effort: "none"` /
/// `thinking: {"type":"disabled"}` 彻底关闭思考（`reasoning_tokens = 0`）；
/// 主对话维持服务端默认（不发思考参数），内部轻量文本任务经
/// `internal_text_config` 自动发送 `reasoning_effort: "none"` 关闭思考。
///
/// 2026-12-24 静默升级（TokenHub 产品页原文：「Hy4 flash 模型静默
/// 升级为 Hy4.1 flash」——模型本体换代，调用 id **仍是 `hy4-flash`**，
/// 无任何平台上线 `hy4.1-flash` id；Hy4.1 Flash 12-24 正式发布并开源，
/// 约 1/12 成本略好于 Hy4）。同日活体复测（本机 key 只读探针）：id
/// 回包不变、规格不变（1M/960k/64k）、`reasoning_effort: "none"` 关
/// 思考仍工作（reasoning_tokens=0）——utility 伴生依赖完好，预设零
/// 改动。OC-Go 网关未跟随（2026-12-24 `/v1/models` 快照仍只有
/// hy4/hy4-flash 两 id），`opencode` 侧与本预设互不相干。
pub(super) const HY4_FLASH: ModelPreset = ModelPreset {
    id: "hy4-flash",
    utility_model: None,
    capabilities: OFFICIAL_VISION_CAPS,
    name: "Hy 4 Flash",
    description: "Tencent Hy4 Flash companion model via Hy Token Plan",
    vendor: "Hy Token Plan",
    protocol: ModelProtocol::OpenAiCompatible,
    model: "hy4-flash",
    endpoint: "https://tokenhub.tencentmaas.com/plan/v3",
    request_path: "/chat/completions",
    output_limit: 65_536,
    context_window: 1_000_000,
    reasoning_effort: None,
    preserve_thinking: false,
    thinking_object: false,
    include_usage: false,
    user_agent: None,
    min_plan_tier: None,
    model_family: None,
};

/// 将内置主模型配置安全解析为其同厂商、同端点的轻量伴生模型（如 flash）。
/// 仅在协议、模型名、路径及端点均符合该内置预设官方入口时切换，且严格保留原
/// `endpoint` 与认证头，绝不将凭据路由至陌生或跨渠道端点。
pub(crate) fn resolve_utility_companion(primary: &super::ModelConfig) -> super::ModelConfig {
    let Some(preset) = primary.preset.as_deref().and_then(super::preset_by_id) else {
        return primary.clone();
    };
    if primary.protocol != preset.protocol
        || primary.model != preset.model
        || primary.request_path != preset.request_path
        || !super::preset_accepts_endpoint(preset, &primary.endpoint)
    {
        return primary.clone();
    }
    let Some(companion_id) = preset.utility_model else {
        return primary.clone();
    };
    if companion_id == preset.id {
        return primary.clone();
    }
    let Some(companion) = super::preset_by_id(companion_id) else {
        return primary.clone();
    };
    if companion.vendor != preset.vendor
        || companion.protocol != primary.protocol
        || companion.request_path != primary.request_path
        || !super::preset_accepts_endpoint(companion, &primary.endpoint)
    {
        return primary.clone();
    }
    let mut config = super::ModelConfig::default();
    companion.apply(&mut config);
    config.endpoint = primary.endpoint.clone();
    config.auth_header = primary.auth_header.clone();
    config.auth_prefix = primary.auth_prefix.clone();
    config.extra_headers = primary.extra_headers.clone();
    config
}
