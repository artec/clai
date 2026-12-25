//! Hy Token Plan 通用（Common）套餐预设（2026-11-28 负责人令）。
//!
//! 接入口径（官方个人版概览 cloud.tencent.com/document/product/1823/
//! 130060，2026-11-28 核验；积分规则 133811）：
//! - **两个独立套餐共用同一 API Key 与端点**
//!   `https://tokenhub.tencentmaas.com/plan/v3`：Hy（混元系，现有
//!   hy4/hy4-flash 预设）与通用 Common（多厂商聚合）。通用名单 =
//!   Hy 系全部 + 第三方模型——本模块九条（2026-12-09 负责人令：M3
//!   原位替换为 M4、新增 Step 5；不含下线/直供/GLM-5.2/MiMo 等未
//!   点名条目）；
//! - **预设 id 加 `hy-` 前缀**（OC-Go 先例）：网关模型 id 与直连
//!   预设撞名（`deepseek-v4.1-flash-1214`/`glm-5.4`/`glm-5.3`/
//!   `glm-5.3-flash`），且腾讯侧 Kimi id（`kimi-k3.1-pro`/`kimi-k3`）
//!   与已退役的 `kimi-k3` 仅一步之遥——统一前缀让 `preset_by_id`
//!   各方可达、退役 id 不复活（静默兜底警告仍有效）、持久化引用
//!   互不串道。`model` 字段仍用网关原始 id；
//! - **全部挂 Common 档**（`min_plan_tier: Some("common")`）：官方
//!   Hy 套餐名单只有混元系，第三方九模型仅通用套餐在列；hy4/
//!   hy4-flash 两套餐都在列（保持无门槛）；
//! - **思考参数零下发（前台，由服务端控制）**：2026-12-25 受控复测确认
//!   plan/v3 上 GA `hy4`/`hy4-flash` 可用 `reasoning_effort: "none"` /
//!   `thinking.type: disabled` 关闭思考；`low`/`medium`/`high`/`xhigh`/`max`
//!   均被接受但无稳定可复现的强度梯度，非法值返回 400——前台不发
//!   thinking 对象、不发 effort（服务端默认），Shift+Tab 维持无档位；
//!   内部轻量文本任务经伴生 `hy4-flash` 发送 `reasoning_effort: "none"`；
//! - **规格钉值来源**：套餐文档不发布逐模型上下文/输出口径（仅
//!   价格与名单；MiniMax-M3 的 ≤512k/>512k 是计费分档非上限）——
//!   按各模型**原厂官方文档**钉值（DeepSeek/智谱/Kimi Code/
//!   MiniMax 官方页，2026-11-28 核验），与 OpenCode 网关"以各自
//!   端点为准"的纪律同理；腾讯网关若实测出意外按钉值纪律另开
//!   修正小批；
//! - utility 伴生统一 `hy4-flash`（同端点同凭据槽的既有轻档）。

use super::{ModelPreset, ModelProtocol, OFFICIAL_VISION_CAPS, PresetCapabilities, TEXT_CAPS};

/// 共用钉值的 const 构造器（opencode_preset 同款九参形态）：九条
/// 仅 id/名称/能力/模型 id/窗口与输出不同，端点级参数全部钉死。
#[allow(clippy::too_many_arguments)]
const fn hy_common_preset(
    id: &'static str,
    capabilities: PresetCapabilities,
    name: &'static str,
    description: &'static str,
    model: &'static str,
    context_window: u32,
    output_limit: u32,
) -> ModelPreset {
    ModelPreset {
        id,
        // 轻任务伴生：同端点既有轻档 hy4-flash（resolve_default 校验
        // vendor/endpoint 一致即放行，凭据同槽）。
        utility_model: Some("hy4-flash"),
        capabilities,
        name,
        description,
        vendor: "Hy Token Plan",
        protocol: ModelProtocol::OpenAiCompatible,
        model,
        endpoint: "https://tokenhub.tencentmaas.com/plan/v3",
        request_path: "/chat/completions",
        output_limit,
        context_window,
        // TC-0：plan/v3 上 effort 无可复现效果 → 零思考参数。
        reasoning_effort: None,
        preserve_thinking: false,
        thinking_object: false,
        // TC-0：流式 usage 随每个 chunk（终 chunk 真值）→ 不发开关。
        include_usage: false,
        user_agent: None,
        min_plan_tier: Some("common"),
        model_family: None,
    }
}

/// DeepSeek V4.1 Flash 快照（腾讯网关原 id；2026-12-16 负责人令由
/// 1017 换新：腾讯通用表已列 `deepseek-v4.1-flash-1214`（1017 仍在
/// 列），DeepSeek 官方 1214 规格与 1017 零变化——上下文 1,000,000 /
/// 输出 393,216 / Text+Image（官方页 1214 行核验），钉值原样平移）。
pub(super) const HY_DEEPSEEK_V41_FLASH: ModelPreset = hy_common_preset(
    "hy-deepseek-v4.1-flash-1214",
    OFFICIAL_VISION_CAPS,
    "DeepSeek V4.1 Flash (Hy Common)",
    "DeepSeek multimodal flash snapshot on the Hy common plan (reads images)",
    "deepseek-v4.1-flash-1214",
    1_000_000,
    384 * 1024,
)
.with_model_family(crate::ModelFamily::DeepSeek);

/// GLM 5.4（腾讯网关原 id）：1M 窗 / 128K 输出（智谱官方三核验）；
/// 视觉面沿用 glm-5.3-flash 探针实证矩阵（同 glm-5.4 直连预设）。
pub(super) const HY_GLM_54: ModelPreset = hy_common_preset(
    "hy-glm-5.4",
    super::GLM_FLASH_VERIFIED_CAPS,
    "GLM 5.4 (Hy Common)",
    "Zhipu flagship multimodal coding model on the Hy common plan (reads images)",
    "glm-5.4",
    1_000_000,
    128 * 1024,
);

/// GLM 5.3（腾讯网关原 id）：1M 窗 / 128K 输出；纯文本（同直连）。
pub(super) const HY_GLM_53: ModelPreset = hy_common_preset(
    "hy-glm-5.3",
    TEXT_CAPS,
    "GLM 5.3 (Hy Common)",
    "Zhipu coding model on the Hy common plan",
    "glm-5.3",
    1_000_000,
    128 * 1024,
);

/// GLM 5.3 Flash（腾讯网关原 id）：1M 窗 / 131,072 输出（官方 schema
/// maximum）；探针实证视觉矩阵。
pub(super) const HY_GLM_53_FLASH: ModelPreset = hy_common_preset(
    "hy-glm-5.3-flash",
    super::GLM_FLASH_VERIFIED_CAPS,
    "GLM 5.3 Flash (Hy Common)",
    "Zhipu multimodal vision model on the Hy common plan (reads images)",
    "glm-5.3-flash",
    1_000_000,
    131_072,
);

/// Kimi K3.1 Pro（腾讯网关 id 带 kimi- 前缀）：官方 Kimi Code 模型表
/// context 最高 1,048,576 / 家族输出 131,072；官方声明视觉输入。
pub(super) const HY_K3_1_PRO: ModelPreset = hy_common_preset(
    "hy-k3.1-pro",
    OFFICIAL_VISION_CAPS,
    "Kimi K3.1 Pro (Hy Common)",
    "Moonshot flagship on the Hy common plan (auto context cache, reads images)",
    "kimi-k3.1-pro",
    1_048_576,
    131_072,
);

/// Kimi K3（腾讯网关 id `kimi-k3`——CLAT 预设 id 用 hy- 前缀，与已
/// 退役的直连 `kimi-k3` 预设 id 无关）：官方表 K3 最高 1,048,576 窗 /
/// effort low/high/max 默认 high（端点零下发，语义等价）；
/// 官方声明视觉输入。
pub(super) const HY_K3: ModelPreset = hy_common_preset(
    "hy-k3",
    OFFICIAL_VISION_CAPS,
    "Kimi K3 (Hy Common)",
    "Moonshot K3 on the Hy common plan (auto context cache, reads images)",
    "kimi-k3",
    1_048_576,
    131_072,
);

/// MiniMax M4（2026-12-09 负责人令替换 M3——官方通用套餐表已列
/// `minimax-m4`；M3 虽仍在腾讯表，按令原位替换）：原厂规格 1M 窗 /
/// 262,144 输出（M Plan / OC 网关同表互证）；原生多模态（文本+
/// 图片）→ officially-declared。
pub(super) const HY_MINIMAX_M4: ModelPreset = hy_common_preset(
    "hy-minimax-m4",
    OFFICIAL_VISION_CAPS,
    "MiniMax M4 (Hy Common)",
    "MiniMax flagship coding model on the Hy common plan (reads images)",
    "minimax-m4",
    1_000_000,
    262_144,
);

/// MiniMax M3.1 Flash（腾讯网关原 id；CLAT 首次收录该模型）：官方
/// 规格 1M 窗 / 约 131K 输出（稀疏注意力快速版，agentic coding
/// 定位）；Text+Image 输入（官方）→ officially-declared。
pub(super) const HY_MINIMAX_M31_FLASH: ModelPreset = hy_common_preset(
    "hy-minimax-m3.1-flash",
    OFFICIAL_VISION_CAPS,
    "MiniMax M3.1 Flash (Hy Common)",
    "MiniMax fast sparse-attention model on the Hy common plan (reads images)",
    "minimax-m3.1-flash",
    1_000_000,
    131_072,
);

/// Step 5（2026-12-09 负责人令接入；官方通用套餐表已列 `step-5`）：
/// 阶跃星辰旗舰；原厂规格 1M 窗 / 65,536 输出（"64K"——OC 网关快照
/// 同值 65,536 互证）；输入 文本、图片、视频 → officially-declared
///（视频维持 CLAT 范围外）。原厂 Chat Completions 腿原生
/// `reasoning_effort` low..max——但 plan/v3 前台零思考参数下发
///（由服务端控制）。
pub(super) const HY_STEP_5: ModelPreset = hy_common_preset(
    "hy-step-5",
    OFFICIAL_VISION_CAPS,
    "Step 5 (Hy Common)",
    "StepFun flagship coding model on the Hy common plan (reads images)",
    "step-5",
    1_000_000,
    65_536,
);
