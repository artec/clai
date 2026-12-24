//! VA Token Plan（火山方舟订阅）预设（2026-12-03 负责人令接入；
//! 同日二次令裁名单：去掉 deepseek-v4.1-flash-economy 与
//! deepseek-v4-flash，十预设收窄为八）。
//!
//! 接入口径（官方套餐概览 docs.volcengine.com/docs/ark/
//! coding-plan-personal-plan-overview，2026-12-03 核验；模型动态
//! feature-release 同日核验至 2026-11-25 条目）：
//! - **厂商名 `VA Token Plan`**（2026-12-18 负责人令改名，原名
//!   「VA Coding Plan」——厂商名只是文案：实为 **VA 订阅**，入口
//!   1=Coding Plan、2=Agent Plan，旧名易被误读成整个厂商即 Coding
//!   Plan；Volcengine Ark 简写 VA 沿用）；预设 id 加 `va-` 前缀
//!   （hy-/OC- 先例）——网关模型 id
//!   与直连/百炼/Hy 预设撞名（`glm-5.3`、`deepseek-v4-pro` 等），
//!   前缀让 `preset_by_id` 各方可达、持久化引用互不串道；
//!   **MiniMax 条目（2026-12-09 负责人令）**：`minimax-m4` 上架
//!   Agent Plan 表（进阶档全档位；原 2026-12-03"无任何 MiniMax 在列
//!   模型"的结论随 M4 发布失效），但 **Coding Plan 表仍无 MiniMax**——
//!   预设仅 Agent 入口可用（见下方 VA_MINIMAX_M4 注释）；
//! - **OpenAI 兼容腿端点 `https://ark.cn-beijing.volces.com/api/coding/v3`**
//!   （官方 Codex/OpenCode 配置页；Anthropic 腿 `/api/coding` 与按量
//!   `/api/v3` 均不适用——官方明示按量端点不消耗套餐额度而产生额外
//!   费用）；
//! - **双入口（2026-12-05 负责人令）**：同一份预设表兼走 **Agent Plan**
//!   入口 `https://ark.cn-beijing.volces.com/api/plan/v3`（官方
//!   agent-plan 其他工具页；Anthropic 腿 `/api/plan`）——Agent Plan 是
//!   Coding Plan 的进阶订阅（多模态 + Agent 场景，Small/Medium/Large/
//!   Max 四档，额度按 AFP 燃料值计），语言模型 id 与 Coding Plan 完全
//!   同表，视频/生图/语音模态在 CLAT 范围外。两套餐**各自发专属 API
//!   Key**（官方明示不通用）→ 分槽 `Volcengine` / `VolcengineAgent`
//!   （GLM/MiniMax 双入口同款机制，入口切换见
//!   `presets/entry.rs::VaPlanEntry`）；额度查询亦随入口分流——
//!   Agent 入口走管控面 `GetAFPUsage`（授权中心同一把账号 AK/SK）。
//! - **名单裁定（负责人令 2026-12-03）**：Doubao 取主力+辅助两模型
//!   （`doubao-seed-2.1-pro` / `doubao-seed-2.1-lite`，官方清单在列
//!   的其余 doubao 系不收）；glm-5.4 不收（负责人令）；`kimi-k3`
//!   官方标记"即将下线"（2026-11-11 启动下线）不收（零回退纪律）；
//!   **MiniMax 演变**——接入时（2026-12-03）`minimax-m3` 已于
//!   2026-10-19 启动下线、两表均无 MiniMax 在列（MiniMax 官方订阅
//!   M Plan 由 `presets/m_plan.rs` 独立接入）；2026-12-09 负责人令
//!   接入 `minimax-m4`（仅 Agent Plan 表在列，见上方双入口注记与
//!   下方 VA_MINIMAX_M4）；同日二次令去掉
//!   `deepseek-v4.1-flash-economy` 与 `deepseek-v4-flash`——DeepSeek
//!   家族保留 v4.1-flash（多模态主力）与 v4-pro（旗舰）两条；
//!   `ark-code-latest`（控制台切换的 Auto 模式，官方明示工具配置不
//!   支持按名调用）与 embedding 模型不收；
//! - **规格钉值**：套餐模型表的 K 口径按二进制换算——384K 输出与
//!   DeepSeek 官方 393,216 一致、128K 输出与 GLM/Kimi 官方 131,072
//!   一致互证 → 1024K 窗 = 1,048,576、256K 输出 = 262,144；
//!   `kimi-k3.1-pro` 官方表"最大输出 1024K"是与窗口共用的理论上限，
//!   按 OC-13 纪律不钉，落 Kimi 原厂默认 131,072（家族钉值）；
//! - **思考参数**：仅顶层 `reasoning_effort`（官方深度思考文档：所有
//!   支持模型接受全部取值并按逐模型归并表映射；doubao-seed 2.1 系
//!   默认 `high`，glm-5.3-flash/deepseek 系默认 `high`/`max`，
//!   kimi-k3.1-pro 默认 `max` 且官方明示"不使用 thinking 参数"）；
//!   thinking 对象不发（服务端默认思考开启；未定义参数不发给网关），
//!   Shift+Tab 逐模型阶梯见 `model/thinking.rs`；glm-5.3 不在官方
//!   思考参数表，按原厂 GLM 口径默认最高档 `max`（百炼 qwen-glm-5.3
//!   先例）；kimi-k3.1-pro / kimi-k3.2-flash（2026-12-24 换代，
//!   替换停服通知中的 kimi-k2.8-preview）官方思考参数表在列，
//!   low/high/max 原生直通；
//! - **流式 usage**：官方 Chat API 文档 `stream_options.include_usage`
//!   在 `[DONE]` 前回带完整 usage chunk（含
//!   `usage.prompt_tokens_details.cached_tokens`，状态栏缓存百分比
//!   可用）；`deepseek-v4.1-flash`/`-economy` 两模型例外——官方注明
//!   不受该参数控制、默认在带 `finish_reason` 的 chunk 回带 usage，
//!   参数无效但不报错，统一发送；
//! - **无档位门槛**：Lite/Pro 套餐共用同一模型表（差异仅额度/TPM），
//!   `min_plan_tier: None`；
//! - utility 伴生统一 `va-doubao-seed-2.1-lite`（同端点同凭据槽的
//!   官方轻档；负责人令的辅助模型）。
//!
//! 额度注记（2026-12-04 负责人令接入授权中心）：Coding Plan 推理 Key
//! 读不了额度——用量查询在火山管控面 OpenAPI（`GetCodingPlanUsage`，
//! 账号 AK/SK V4 签名，凭据存于 设置→授权，腾讯 Hy 同款模式）→ 已
//! 登记 `vendor_has_five_hour_limit`（激活目标 `va-coding-plan`）。
//!
//! 网关高峰掐断（2026-12-15 全天实测，Agent 入口；**负载相关准入，
//! 非固定秒数死线**）：高峰时段 ~46–51 万 token 未缓存 prefill 9/9
//! 被掐——现场 8/8 于 33–43s（minimax-m4 与 kimi-k3.1-pro 双模型
//! 同形态）、探针 1/1 于 35.3s，plan 网关不回 HTTP 错误而是直接掐断
//! TLS（close_notify/reset，零响应字节），重试重走同样冷 prefill 必然
//! 再撞；**同一 46.2 万纯冷请求当晚低峰 8.5s 通过**。另一过载形态：
//! 排队 ~120s 后 429 ServerOverloaded（doubao ~103 万 ×2，120.6/
//! 120.7s——准入失败非窗口拒绝，窗口拒绝应立即 OutofContextError
//! 400）。首字时长跨模型差异大且慢≠死：minimax 28.9 万纯冷 5.1s、
//! kimi 28.6 万纯冷 23.4s 且 101.5 万 47.3s 成功、doubao 28.9 万纯冷
//! 33.6s 且 78.2 万 45.1s 成功；同一 49 万会话切 Kimi Coding Plan
//! 5–6s 首字通过（排除客户端/请求体问题）。**1M 窗未被改小**（三
//! 模型实测，前缀缓存逐段推进、每步新增 ~11–24.5 万 tok）：
//! minimax-m4 1,026,035 ✅（含 39.9 万 + max_tokens=262144 合计 66.1
//! 万档 ✅）、kimi-k3.1-pro 1,015,646 ✅（含 131072 满输出预算档 ✅）、
//! doubao-seed-2.1-pro 782,432 ✅（含 262144 满输出预算档 ✅；>78.2 万
//! 当晚仅见排队 429，未能压出）；effort low/max 实测生效（reasoning
//! 493 vs 2419）。实操：跨厂商中途切换或高峰期保持单次未缓存新增
//! ≲30 万 token；VA 上逐步积累的热会话可用满 1M 窗。Coding 入口存量
//! Key 401 无法复测（providers.md 2026-12-05 已记录该 Key 失效）。
//! 该形态已由 `ModelErrorHint::GatewayFirstByte`（send 阶段零响应
//! 字节 + ≥25s 静默 + 对端掐断 io 形状）在终态追加本地化建议
//!（不改重试策略）。
//!
//! 使用条款注意（同 Hy Token Plan 的 Terms-of-use note 先例）：官方
//! 套餐概览声明额度仅在支持的 AI 编程工具中生效，非支持场景使用套餐
//! Base URL 与 API Key 可能被认定滥用。CLAT 是本地编码 Agent，与官方
//! 支持清单中的 Claude Code/OpenCode 等同类工具；接入经负责人令确认
//!（2026-12-03 交付摘要后的"请接入"令）。

use super::{
    CLAT_UA, ModelPreset, ModelProtocol, OFFICIAL_VISION_CAPS, PresetCapabilities, TEXT_CAPS,
};

/// 共用钉值的 const 构造器（opencode_preset 同款九参形态）：各条仅
/// id/伴生/能力/名称/模型 id/窗口/输出/effort 不同，端点级参数钉死。
#[allow(clippy::too_many_arguments)]
const fn va_coding_preset(
    id: &'static str,
    utility_model: Option<&'static str>,
    capabilities: PresetCapabilities,
    name: &'static str,
    description: &'static str,
    model: &'static str,
    context_window: u32,
    output_limit: u32,
    reasoning_effort: Option<&'static str>,
) -> ModelPreset {
    ModelPreset {
        id,
        utility_model,
        capabilities,
        name,
        description,
        vendor: "VA Token Plan",
        protocol: ModelProtocol::OpenAiCompatible,
        model,
        endpoint: "https://ark.cn-beijing.volces.com/api/coding/v3",
        request_path: "/chat/completions",
        output_limit,
        context_window,
        // 官方深度思考文档逐模型行；归并表保证取值安全映射。
        reasoning_effort,
        preserve_thinking: false,
        // thinking 对象不发：网关按模型族自行默认开启思考，官方工具
        // 配置均不携带；kimi 系官方明示不使用该参数。
        thinking_object: false,
        // 见模块文档：usage chunk + cached_tokens。
        include_usage: true,
        // 自家身份 UA（负责人令 2026-12-04，与 MiniMax M Plan 同令）：
        // 火山方舟控制台用量的「来源」识别同样读 User-Agent——CLAT 亮明
        // clat/<version>，不冒充官方工具。官方无 UA 白名单要求
        // （2026-12-03 核验，工具配置页无 UA 项）。
        user_agent: Some(CLAT_UA),
        min_plan_tier: None,
        model_family: None,
    }
}

/// Doubao Seed 2.1 Pro（主力，负责人令 2026-12-03）：官方套餐表
/// 1024K 窗 / 256K 输出；输入模态"文本、图片、视频" →
/// officially-declared；effort 官方默认 `high`（doubao-seed 2.1 系
/// 归并表行）→ 默认最高档 `high`（该族阶梯 [Low, High]，
/// 见 thinking.rs）。
pub(super) const VA_DOUBAO_SEED_21_PRO: ModelPreset = va_coding_preset(
    "va-doubao-seed-2.1-pro",
    Some("va-doubao-seed-2.1-lite"),
    OFFICIAL_VISION_CAPS,
    "Doubao Seed 2.1 Pro",
    "ByteDance flagship agent model via VA Token Plan (reads images)",
    "doubao-seed-2.1-pro",
    1_048_576,
    262_144,
    Some("high"),
);

/// Doubao Seed 2.1 Lite（辅助/官方轻档，负责人令 2026-12-03）：规格与
/// 主力同表（1024K/256K；输入模态额外列音频，音频维持 CLAT 范围外）；
/// 自身即轻档 → utility_model 为 None。
pub(super) const VA_DOUBAO_SEED_21_LITE: ModelPreset = va_coding_preset(
    "va-doubao-seed-2.1-lite",
    None,
    OFFICIAL_VISION_CAPS,
    "Doubao Seed 2.1 Lite",
    "ByteDance light coding tier via VA Token Plan (reads images)",
    "doubao-seed-2.1-lite",
    1_048_576,
    262_144,
    Some("high"),
);

/// GLM 5.3（腾讯/百炼/Hy 同款托管先例）：官方套餐表 1024K/128K；输入
/// 模态仅"文本" → TEXT_CAPS；不在官方思考参数表 → 按原厂 GLM 口径
/// （low/high/max）默认最高档 `max`。
pub(super) const VA_GLM_53: ModelPreset = va_coding_preset(
    "va-glm-5.3",
    Some("va-doubao-seed-2.1-lite"),
    TEXT_CAPS,
    "GLM 5.3",
    "Zhipu coding model via VA Token Plan",
    "glm-5.3",
    1_048_576,
    131_072,
    Some("max"),
);

/// GLM 5.3 Flash：官方套餐表 1024K/128K；输入模态"文本、图片、视频"
/// → officially-declared；官方思考参数表行（默认 `max`，low/high/max
/// 原生直通）→ 默认最高档 `max`。
pub(super) const VA_GLM_53_FLASH: ModelPreset = va_coding_preset(
    "va-glm-5.3-flash",
    Some("va-doubao-seed-2.1-lite"),
    OFFICIAL_VISION_CAPS,
    "GLM 5.3 Flash",
    "Zhipu multimodal vision model via VA Token Plan (reads images)",
    "glm-5.3-flash",
    1_048_576,
    131_072,
    Some("max"),
);

/// DeepSeek V4.1 Flash：官方套餐表 1024K/384K；输入模态"文本、图片、
/// 视频"（2026-09-23 上架行）→ officially-declared；官方思考参数表
/// 快照行 → 默认最高档 `max`。
pub(super) const VA_DEEPSEEK_V41_FLASH: ModelPreset = va_coding_preset(
    "va-deepseek-v4.1-flash",
    Some("va-doubao-seed-2.1-lite"),
    OFFICIAL_VISION_CAPS,
    "DeepSeek V4.1 Flash",
    "DeepSeek multimodal flash via VA Token Plan (reads images)",
    "deepseek-v4.1-flash",
    1_048_576,
    393_216,
    Some("max"),
)
.with_model_family(crate::ModelFamily::DeepSeek);

/// DeepSeek V4.0 Pro（GA 260813，2026-08-26 正式版）：1024K/384K；
/// 输入模态仅"文本" → TEXT_CAPS；官方思考参数表 GA 行 →
/// 默认最高档 `max`。
pub(super) const VA_DEEPSEEK_V4_PRO: ModelPreset = va_coding_preset(
    "va-deepseek-v4-pro",
    Some("va-doubao-seed-2.1-lite"),
    TEXT_CAPS,
    "DeepSeek V4.0 Pro",
    "DeepSeek V4 Pro flagship via VA Token Plan",
    "deepseek-v4-pro",
    1_048_576,
    393_216,
    Some("max"),
)
.with_model_family(crate::ModelFamily::DeepSeek);

/// Kimi K3.1 Pro（2026-10-24 上架）：官方套餐表 1024K 窗；输出钉 Kimi
/// 原厂默认 131,072（家族钉值，直连/Hy 同款）——官方表"最大输出
/// 1024K"是与窗口共用的理论上限，按 OC-13 纪律（grok 500K/500K、
/// OC 网关 kimi 1M/1M 真机红类：窗=输出会让容量预算无正输入容量）
/// 不作钉值；输入模态"文本、图片、视频" → officially-declared；
/// 官方思考参数表行"始终开启思考，不使用 thinking 参数"、默认
/// `max` → 默认最高档 `max`。
pub(super) const VA_KIMI_K31_PRO: ModelPreset = va_coding_preset(
    "va-kimi-k3.1-pro",
    Some("va-doubao-seed-2.1-lite"),
    OFFICIAL_VISION_CAPS,
    "Kimi K3.1 Pro",
    "Moonshot flagship via VA Token Plan (reads images)",
    "kimi-k3.1-pro",
    1_048_576,
    131_072,
    Some("max"),
);

/// Kimi K3.2 Flash（2026-12-24 负责人令换代）：官方停服通知——方舟
/// Agent/Coding Plan 的 Kimi-K2.8-Preview 自 2026-12-23 起不再向新
/// 用户开放、2027-01-06 起下线停服；VA 套餐表已上 `kimi-k3.2-flash`
///（12-22 上线，1049K 窗、文本/图片/视频输入），按通知完成模型切换，
/// 不等停服日。思考参数按官方深度思考文档行：始终开启思考 → 默认
/// 最高档 `max`（kimi-k3.1-pro 同款钉法；low/high/max 原生直通）；
/// 输出钉 Kimi 原厂默认 131,072（官方表"最大输出 1024K"是与窗口共用
/// 的理论上限，OC-13 纪律不作钉值）。
pub(super) const VA_KIMI_K32_FLASH: ModelPreset = va_coding_preset(
    "va-kimi-k3.2-flash",
    Some("va-doubao-seed-2.1-lite"),
    OFFICIAL_VISION_CAPS,
    "Kimi K3.2 Flash",
    "Moonshot flash tier via VA Token Plan (reads images)",
    "kimi-k3.2-flash",
    1_048_576,
    131_072,
    Some("max"),
);

/// MiniMax M4（2026-12-09 负责人令接入）：**Agent Plan 表在列**（文本
/// 生成·进阶档，Small/Medium/Large/Max 全档位；官方 agent-plan 概览
/// 2026-12-09 核验），**Coding Plan 表仍无任何 MiniMax 条目**——预设
/// 在 Agent 入口（api/plan/v3）可用，coding 入口上调用会因模型不在
/// 表内而失败（描述注明 Agent 入口）。表值"1049K 窗 / 256K 输出"按
/// K 口径二进制换算：1049K 是 1,048,576 的千进制取整（与 doubao 256K
/// =262,144 互证）→ 1,048,576 / 262,144；输入模态"文本、图片"（无
/// 视频）→ officially-declared。官方深度思考参数表无 minimax 行
///（2026-12-09 核验）→ 按原厂 MiniMax 口径（reasoning_effort 枚举
/// low..max、默认 max，M Plan / OC 网关同款）默认最高档 `max`
///（2026-12-15 实测 effort
/// low/max reasoning 493 vs 2419 生效）。**规格实测背书**（2026-12-15）：
/// 前缀缓存逐段推进下 102.6 万输入通过、39.9 万输入 + 262144 输出预算
/// 通过——1,048,576 窗与 262,144 输出未被平台改小（详见模块首字死线
/// 注记）。伴生同 VA 统一轻档。
pub(super) const VA_MINIMAX_M4: ModelPreset = va_coding_preset(
    "va-minimax-m4",
    Some("va-doubao-seed-2.1-lite"),
    OFFICIAL_VISION_CAPS,
    "MiniMax M4",
    "MiniMax flagship coding model via the VA Agent Plan entry (reads images)",
    "minimax-m4",
    1_048_576,
    262_144,
    Some("max"),
);
