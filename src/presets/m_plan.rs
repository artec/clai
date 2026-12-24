//! MiniMax M Plan 预设（2026-12-03 负责人令）。
//!
//! 接入口径（官方 M Plan 概览 platform.minimax.cn/docs/m-plan/intro
//! 与工具接入页，2026-12-03 核验）：
//! - **双入口（GLM bigmodel/zai 同款）**：同一份预设表、两个官方
//!   OpenAI 兼容入口各自发 Key——国内 `https://api.minimax.cn/v1`、
//!   国际 `https://api.minimax.io/v1`（模型 id 完全相同；Anthropic
//!   腿 `/anthropic` 不适用于 CLAT）。预设钉国内入口为缺省，选择器
//!   二选一由 [`super::entry::MiniMaxPlanEntry`] 承载（设置页单选、
//!   `model.preset.entry` RPC、记忆入口跨模型切换与重启存活——全套
//!   复用 GLM 入口机制）；凭据槽 `MiniMax` / `MiniMaxIo` 分槽。
//!   **订阅 Key 与按量计费 API Key 不通用**（FAQ 明示）；
//! - **档位核验（2026-12-03 负责人问询；2026-12-16 DeepSeek 加入
//!   复核）**：官方 intro 页四档语言模型行同文"M4 M3.1 Flash
//!   DeepSeek V4.1 Flash"→ 三款语言模型全档可用，无模型门槛。档位
//!   差异仅额度倍数（1x/3x/12x/33x）、视频模型 H3 与 H3 Image
//!   Highspeed 的 Explore+ 门槛（视频/图片生成模型，CLAT 文本 Agent
//!   范围外不设预设）、窗口消耗语义（Scale 全模型仅周额度；
//!   Go–Build 中 **M4 与 DeepSeek V4.1 Flash 仅周额度**、M3.1 Flash
//!   双窗口）——无 Kimi 式模型门槛，无按档位差的上下文窗口
//!   （官方 512K 建议是第三方工具客户端配置，非档位差异）→
//!   `min_plan_tier: None`，无档位选择器；
//! - **预设 id 不带前缀**（直连订阅先例：GLM/Kimi 直连预设均裸 id）：
//!   `minimax-m4` / `minimax-m3.1-flash` 与 `hy-`/`opencode-` 前缀
//!   托管条目互不撞名；`model` 字段用官方大小写 id `MiniMax-M4` /
//!   `MiniMax-M3.1-Flash`。**撞名例外**：DeepSeek 条目的官方 id
//!   `DeepSeek-Flash` 小写化后与 DeepSeek 直连预设 `deepseek-flash`
//!   撞名 → 按 hy- 前缀纪律加 `minimax-` 前缀（仅撞名条目；
//!   `minimax-deepseek-flash`），`model` 字段仍用官方大小写；
//! - **规格钉值**（官方模型概览表 + Chat API 参考）：三模型上下文
//!   1,000,000（概览表原值十进制）；输出上限 M4 262,144（256K）/
//!   M3.1 Flash 524,288（512K）——API 参考明示两值（另有推荐值
//!   131,072，是使用建议非上限，output_limit 语义钉官方上限）；
//! - **思考**（OpenAI 兼容腿）：官方模型顶层 `reasoning_effort` 枚举
//!   low/medium/high/xhigh/max，默认 `max`，**不接受 none（400），
//!   思考不可关闭**（`thinking:{"type":"disabled"}` 同样 400）；
//!   `reasoning_split` 是输出格式开关（reasoning_content vs
//!   `<think>` 标签），非思考开关，不发。CLAT 三档 low/high/max 全是
//!   官方原生取值直通（无需 Qwen 式 medium/xhigh 重映射）；预设默认
//!   选择最高档 `max`。**三方模型
//!   DeepSeek-Flash 例外**（官方模型对比矩阵三方行，2026-12-16 核验）：
//!   effort 同五档枚举但**默认 `high`**、`none` 合法（关思考）、
//!   thinking 对象 enabled/adaptive/disabled 可关——CLAT 无 Off 档
//!   永不发 none，thinking 对象仍不发（服务端默认开）；同样默认最高档
//!   `max`；
//! - **流式 usage**：官方 `stream_options.include_usage`（默认 false
//!   → 发 true），`usage.prompt_tokens_details.cached_tokens` 标准
//!   形状（状态栏缓存百分比可用）；
//! - **视觉**：官方模型声明"原生多模态"且 Chat API 文档携带
//!   image_url 图片理解示例 → OFFICIAL_VISION_CAPS；三方
//!   DeepSeek-Flash 官方矩阵行"输入模态 文本、图片"（无视频）→
//!   同款 officially-declared；tool_result 携图无官方证据 → 仍
//!   [Text]；
//! - `temperature`/`top_p` 服务端固定（1 / 0.95，传值不生效；三方
//!   DeepSeek-Flash 开思考时同固定值）→ 不发；
//! - utility 伴生：M4 与 DeepSeek-Flash 用同端点官方轻档
//!   `minimax-m3.1-flash`（官方搭配指南："Flash 模型指 M3.1 Flash
//!   及 DeepSeek V4.1 Flash"——两者同为官方 Flash 快档，自身即轻 →
//!   伴生 None）。
//!
//! 五小时窗口注记（2026-12-04 更新）：Go–Build 档的 M3.1 Flash 消耗
//! 5 小时+周双窗口；额度可经 `GET /v1/token_plan/remains`（官方 FAQ
//! 方式三，Bearer 订阅 Key；cn/io/www/minimaxi 各 API 主机同路径同答）
//! 读取 → 已登记 `vendor_has_five_hour_limit`，cn/io 双入口各一个激活
//! 目标（`minimax:cn`/`minimax:io`，GLM bigmodel/zai 同款语义）。
//! 计数为 0 且剩余时长仍是整窗的占位不算出倒计时，激活才会发出。
//! 窗打开后计数可以一直是 0，倒计时改看剩余时长。

use super::{CLAT_UA, MiniMaxPlanEntry, ModelPreset, ModelProtocol, OFFICIAL_VISION_CAPS};

/// 共用钉值的 const 构造器（va_coding_preset 同款形态）：三条仅
/// id/伴生/名称/模型 id/窗口/输出不同，端点级参数全部钉死。
#[allow(clippy::too_many_arguments)]
const fn m_plan_preset(
    id: &'static str,
    utility_model: Option<&'static str>,
    name: &'static str,
    description: &'static str,
    model: &'static str,
    context_window: u32,
    output_limit: u32,
) -> ModelPreset {
    ModelPreset {
        id,
        utility_model,
        capabilities: OFFICIAL_VISION_CAPS,
        name,
        description,
        vendor: "MiniMax M Plan",
        protocol: ModelProtocol::OpenAiCompatible,
        model,
        // 双入口缺省国内腿；国际腿经 MiniMaxPlanEntry 切换。
        endpoint: MiniMaxPlanEntry::Cn.endpoint(),
        request_path: "/chat/completions",
        output_limit,
        context_window,
        // 官方枚举 low/medium/high/xhigh/max 默认 max → 默认最高档 max。
        reasoning_effort: Some("max"),
        preserve_thinking: false,
        // 无 thinking 对象：effort 是顶层参数；reasoning_split 是输出
        // 格式开关非思考开关，均不发未定义/多余参数。
        thinking_object: false,
        // 官方 stream_options.include_usage + cached_tokens 标准形状。
        include_usage: true,
        // 自家身份 UA（负责人令 2026-12-04：控制台订阅用量「来源」列
        // 读 User-Agent——官方 CLI 发 mmx-cli/<version>，CLAT 同样亮明
        // clat/<version>，不冒充任何官方工具）。
        user_agent: Some(CLAT_UA),
        min_plan_tier: None,
        model_family: None,
    }
}

/// MiniMax M4（旗舰，2.74T 总参数原生多模态）：1M 窗 / 256K 输出上限
/// （API 参考；另有 131,072 推荐值）。effort 默认最高档 max。
pub(super) const MINIMAX_M4: ModelPreset = m_plan_preset(
    "minimax-m4",
    Some("minimax-m3.1-flash"),
    "MiniMax M4",
    "MiniMax flagship coding model via M Plan (reads images)",
    "MiniMax-M4",
    1_000_000,
    262_144,
);

/// MiniMax M3.1 Flash（轻档，稀疏注意力 Frontier Coding）：1M 窗 /
/// 512K 输出上限（API 参考 M3.1-Flash 行）；自身即轻档 → 伴生 None。
pub(super) const MINIMAX_M3_1_FLASH: ModelPreset = m_plan_preset(
    "minimax-m3.1-flash",
    None,
    "MiniMax M3.1 Flash",
    "MiniMax fast sparse-attention model via M Plan (reads images)",
    "MiniMax-M3.1-Flash",
    1_000_000,
    524_288,
);

/// DeepSeek V4.1 Flash（三方托管，2026-12-16 负责人令）：官方模型
/// 列表行"DeepSeek-Flash：DeepSeek V4.1 Flash（1214）三方模型，支持
/// 1M 上下文与图文输入、可开关思考"——底层即 1214 快照（与百炼/
/// 腾讯同日替换的快照同源）。1M 窗 / 384K 输出上限（官方矩阵三方行
/// "最大 384K"= 393,216，直连/百炼/腾讯同值）；Text+Image →
/// OFFICIAL_VISION_CAPS；effort 五档枚举**默认 `high`**（非官方模型
/// 的 max）→ 默认最高档 max；none 合法可关思考（CLAT 无 Off 档不涉及）；
/// 四档全开、Go–Build 仅耗周额度 → 无门槛。预设 id 与直连
/// `deepseek-flash` 撞名 → `minimax-` 前缀（模块 doc 撞名例外）。
pub(super) const MINIMAX_DEEPSEEK_FLASH: ModelPreset = m_plan_preset(
    "minimax-deepseek-flash",
    Some("minimax-m3.1-flash"),
    "DeepSeek V4.1 Flash",
    "DeepSeek multimodal flash snapshot via M Plan (reads images)",
    "DeepSeek-Flash",
    1_000_000,
    384 * 1024,
)
.with_model_family(crate::ModelFamily::DeepSeek);
