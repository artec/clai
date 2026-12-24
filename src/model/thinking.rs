//! thinking implementation behind the stable model contract.
use super::*;

/// 思考强度档位。DeepSeek V4 与 GLM 5.3 都接受
/// `reasoning_effort` + `thinking.type`，CLAT 据此提供统一抽象。
/// 快捷档位只负责开启状态下的强度：DeepSeek 另有 non-thinking 模式
/// （本项目不暴露），GLM 5.3 则不可关闭思考（`disabled` 请求失败）。
/// [`apply_thinking_level`] 因而始终写 enabled。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    Low,
    High,
    Max,
}

impl ThinkingLevel {
    /// 展示名（标题栏 `Thinking · High`、flash 提示）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::High => "High",
            Self::Max => "Max",
        }
    }

    /// 线上 `reasoning_effort` 取值，厂商感知：DeepSeek/GLM/Kimi 拼写
    /// 一致（low/high/max）；Qwen3.8-Max 官方档位是 low/medium/xhigh
    /// （默认 xhigh），CLAT 的三档按阶梯映射 Low→low、High→medium、
    /// Max→xhigh，保证三档各自有效果（官方兼容表里 high/max 都归并
    /// 为 xhigh，直接透传会让 High/Max 两档无差别）。
    ///
    /// 共享端点上的第三方家族例外（快照 id 含后缀同样命中）由
    /// [`Self::wire_effort_for`] 按模型分流；本函数保持纯厂商默认。
    pub(crate) fn wire_effort(self, vendor: ModelVendor) -> &'static str {
        match (self, vendor) {
            (Self::Low, _) => "low",
            (Self::High, ModelVendor::Qwen) => "medium",
            (Self::Max, ModelVendor::Qwen) => "xhigh",
            (Self::High, _) => "high",
            (Self::Max, _) => "max",
        }
    }

    /// 模型感知版线上取值：共享厂商端点上代管的第三方模型家族按
    /// 各自官方档位拼写分流，其余落厂商默认（[`Self::wire_effort`]）。
    /// 当前家族：Qwen Token Plan / 百炼端点上的 DeepSeek 与 GLM 系列
    /// （见 [`bailian_third_party_ladder`]）。
    pub(crate) fn wire_effort_for(self, vendor: ModelVendor, model: &str) -> &'static str {
        if bailian_third_party_ladder(vendor, model) {
            return match self {
                Self::Low => "low",
                Self::High => "high",
                Self::Max => "max",
            };
        }
        self.wire_effort(vendor)
    }

    /// 从线上取值解析（厂商感知的逆映射）。此处保留 CLAT 的三档规范
    /// 值；厂商对兼容档位的二次映射由其服务端执行。未声明时按预设
    /// 显式 pin 的档位处理。
    pub(super) fn from_wire_effort(vendor: ModelVendor, effort: &str) -> Self {
        if effort.eq_ignore_ascii_case("low") {
            Self::Low
        } else if effort.eq_ignore_ascii_case("max") {
            Self::Max
        } else if effort.eq_ignore_ascii_case("xhigh") && vendor == ModelVendor::Qwen {
            // Qwen 的 xhigh 是顶档＝CLAT 的 Max；其它厂商的 xhigh 按
            // 官方兼容表归并为 high（DeepSeek 映射表）。
            Self::Max
        } else {
            Self::High
        }
    }
}

/// 共享厂商端点上的第三方模型家族档位拼写分支（OC-17 逐模型阶梯的
/// 厂商侧推广）：Qwen Token Plan / 百炼代管的第三方系列官方
/// `reasoning_effort` 档位都是默认拼写 low/high/max，**不是** Qwen
/// 自家的 low/medium/xhigh——纯厂商映射会把 High/Max 档发成端点
/// 不认识的 medium/xhigh。已核验两族（help.aliyun.com/zh/model-studio，
/// 2026-11-28）：DeepSeek 系列（deepseek-api：low/high/max 默认
/// high，含 deepseek-v4.1-flash-1214 / deepseek-v4-pro-0813 快照）、
/// GLM 系列（glm-5-3：low/high/max 三档深度思考）。前缀枚举按
/// 证据走；后续新家族（kimi/minimax 上百炼）探针核验后再入表。
fn bailian_third_party_ladder(vendor: ModelVendor, model: &str) -> bool {
    vendor == ModelVendor::Qwen
        && model
            .to_ascii_lowercase()
            .split('-')
            .next()
            .is_some_and(|family| matches!(family, "deepseek" | "glm"))
}

/// 按端点识别的模型厂商。DeepSeek 与 GLM 提供思考档位与额度监控，
/// Kimi（月之暗面）与 Qwen（阿里云百炼）提供思考档位（额度监控暂无
/// 官方文档支撑，状态栏只显示 usage 派生的 Cache/Context），Tencent
/// （Hy Token Plan）只提供 key 记忆与 usage 派生状态——TC-0 探针实证
/// `reasoning_effort` 在 Hy Token Plan 订阅端点上无可复现效果（无效
/// 值也不报错，网关接受但忽略；2026-11-07 GA 后官方调用指南在
/// TokenHub 平台 `/v1` 端点文档化了该参数；2026-12-09 复测：网关
/// 已开始解析该参数——无效值改回 400——但 low/max 配对 12 发思考
/// token 中位 108 vs 102、配对命中 2/6，效果仍不可复现，结论维持），
/// 思考档位留空、不发送无效果参数，其它端点
/// 一律 `Other`（不提供该功能，显示层隐藏相关内容）。OpenCode
/// （OC-Go，2026-11-18 接入）：opencode.ai 合规网关提供思考档位
/// （网关统一 low/medium/high/max）与额度查询（`/usage` 三窗）。
/// Volcengine（VA Token Plan，2026-12-03 接入）：ark.cn-beijing.
/// volces.com 订阅网关提供思考档位（`reasoning_effort` 顶层，逐模型
/// 默认值与归并表见官方深度思考文档；thinking 对象不发送——服务端
/// 默认思考开启，Kimi 系官方明示"不使用 thinking 参数"）。
/// MiniMax（M Plan，2026-12-03 接入）：订阅网关国内/国际双入口
/// （api.minimax.cn / api.minimax.io）提供思考档位——官方 OpenAI
/// 兼容腿 `reasoning_effort` 枚举 low/medium/high/xhigh/max（官方
/// 模型默认 max；不接受 none——传 none 返回 400，思考不可关闭，
/// `thinking: {"type":"disabled"}` 同样 400）。CLAT 三档 low/high/max
/// 都是官方原生取值，直通发送。三方 DeepSeek-Flash（2026-12-16）同
/// 枚举但默认 `high` 且 none 合法（可关思考）——CLAT 无 Off 档，
/// 行为不变仍直通三档。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelVendor {
    DeepSeek,
    Glm,
    Kimi,
    Qwen,
    Tencent,
    OpenCode,
    Volcengine,
    MiniMax,
    Other,
}

impl ModelVendor {
    /// 厂商 key 记忆库的存储键（INV-VK1：每个已知厂商一把持久 key，
    /// "同 vendor 共享一个 API key 槽位"的兑现）。`Other` 返回 None——
    /// 自定义端点互不相干，绝不互相串 key。
    pub fn storage_key(self) -> Option<&'static str> {
        match self {
            Self::DeepSeek => Some("DeepSeek"),
            Self::Glm => Some("Glm"),
            Self::Kimi => Some("Kimi"),
            Self::Qwen => Some("Qwen"),
            Self::Tencent => Some("Tencent"),
            Self::OpenCode => Some("OpenCode"),
            Self::Volcengine => Some("Volcengine"),
            Self::MiniMax => Some("MiniMax"),
            Self::Other => None,
        }
    }
}

pub fn endpoint_vendor(endpoint: &str) -> ModelVendor {
    let endpoint = endpoint.to_lowercase();
    if endpoint.contains("deepseek.com") {
        ModelVendor::DeepSeek
    } else if endpoint.contains("bigmodel.cn") || endpoint.contains("z.ai") {
        ModelVendor::Glm
    } else if endpoint.contains("moonshot.") || endpoint.contains("kimi.com") {
        // Kimi Coding 会员端点（api.kimi.com/coding/v1）与开放平台
        // 端点（api.moonshot.cn / api.moonshot.ai）。
        ModelVendor::Kimi
    } else if endpoint.contains("aliyuncs.com")
        || endpoint.contains("dashscope")
        || endpoint.contains("qianwenaiapi")
    {
        // Qwen Token Plan 专用 MaaS 域名（百炼/千问双入口，VP-2C——
        // 同厂商同 Key 槽同阶梯）与百炼按量域名。
        ModelVendor::Qwen
    } else if endpoint.contains("tokenhub.tencentmaas.com")
        || endpoint.contains("lkeap.cloud.tencent.com")
    {
        // Tencent Hy Token Plan 的 OpenAI 兼容端点。官方套餐文档
        // （2026-11-04 更新）主推 tokenhub.tencentmaas.com/plan/v3，
        // 预设 2026-11-07 随新；旧 lkeap 域名并存，为存量自定义配置
        // 保留推导（key 记忆槽与思考显示不因域名拼写漂移）。
        ModelVendor::Tencent
    } else if endpoint.contains("opencode.ai") {
        // OC-Go（2026-11-18）：OpenCode Go/Go Plus 合规推理网关
        // （opencode.ai/inference/go）。端点判据与适配器侧
        // `x-opencode-session` 头的门控（openai_compatible.rs）一致。
        ModelVendor::OpenCode
    } else if endpoint.contains("volces.com") {
        // VA Token Plan（2026-12-03）：火山方舟订阅网关。Coding Plan
        // 专用 OpenAI 兼容端点 ark.cn-beijing.volces.com/api/coding/v3
        // 与按量端点 /api/v3 同域，key 记忆槽与思考显示不因路径漂移
        // （官方文档明示按量端点不消耗套餐额度，预设只钉 coding 腿）。
        ModelVendor::Volcengine
    } else if endpoint.contains("minimax.cn") || endpoint.contains("minimax.io") {
        // MiniMax M Plan（2026-12-03）：订阅网关双入口
        // （api.minimax.cn/v1 国内、api.minimax.io/v1 国际，
        // GLM bigmodel/zai 同款；文档平台域名 minimaxi.com 不在此列）。
        ModelVendor::MiniMax
    } else {
        ModelVendor::Other
    }
}

/// 该厂商支持的思考档位，循环切换按此列表 wrap。
pub fn thinking_levels(vendor: ModelVendor) -> &'static [ThinkingLevel] {
    match vendor {
        ModelVendor::DeepSeek => &[ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max],
        // GLM 5.3 官方支持 low/high/max 三档（无 medium），且不可关闭
        // 思考（disabled 请求失败，见 presets.rs 证据链）。
        ModelVendor::Glm => &[ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max],
        // Kimi 官方支持 low/high/max（2026-08 核验；k3.1-pro 与
        // k3.2-flash 官方默认均 high，发布注「日常任务推荐使用 high
        // 档思考程度」——预设按全产品政策 pin 最高档 max，用户可
        // Shift+Tab 降档）。
        ModelVendor::Kimi => &[ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max],
        // Qwen3.8-Max 官方档位 low/medium/xhigh（默认 xhigh），CLAT 三档
        // 经 wire_effort 映射后各有效果（见 wire_effort 注释）。
        ModelVendor::Qwen => &[ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max],
        // Tencent hy4（GA；原 hy4-preview）：思考服务端常开
        //（reasoning_content 恒在），但 TC-0 探针实证 reasoning_effort
        // 无可复现效果且无效值被静默接受（docs/research/tc0-probe/）
        // ——档位循环会是"切换无效果"的谎话，留空 = Shift+Tab 对该
        // 厂商无效（同 Other）。GA 调用指南在 TokenHub 平台 API
        // 文档化了 effort（默认 high），plan/v3 订阅端点待重新探针
        // 后再评估开档。
        ModelVendor::Tencent => &[],
        // OC-Go：厂商级默认三档——但该网关的 effort 数组是**逐模型**
        // 的（OC-17），实际可用档位以 [`model_thinking_levels`] 的
        // 逐模型表为准；此函数保留作非网关路径的厂商默认。
        ModelVendor::OpenCode => &[ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max],
        // VA Token Plan：已知套餐模型走 [`model_thinking_levels`] 的
        // 逐模型阶梯（官方深度思考文档逐模型归并表，2026-12-03）；
        // 厂商级默认留空 fail-closed——volces.com 上的自定义按量模型
        // 不提供无证据的档位（Tencent 同款口径）。
        ModelVendor::Volcengine => &[],
        // MiniMax M Plan：官方枚举 low/medium/high/xhigh/max，CLAT 三档
        // low/high/max 全是原生取值（厂商默认 wire 映射即直通）——
        // 三款语言模型（M4/M3.1-Flash/DeepSeek-Flash）档位表相同
        //（DeepSeek-Flash 默认 high、none 合法可关，CLAT 无 Off 档不
        // 涉及），无需逐模型分支。
        ModelVendor::MiniMax => &[ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max],
        ModelVendor::Other => &[],
    }
}

/// OC-17：**逐模型**思考档位。OpenCode 网关的 effort 数组按模型各异
/// （deepseek-v4-pro 无 low、qwen4-max/gemini/grok 无 max、minimax
/// 仅 toggle），厂商级阶梯会让 Shift+Tab 选到网关必拒的档位——真机
/// 红值与钉值同源于 2026-11-19 `/v1/models` 快照（2026-12-24 复测：
/// kimi 换代为 kimi-k3.2-flash，数组 low,high,max）。判据：
/// CLAT 档位 L 可用 ⇔ `wire_effort(L)` ∈ 该模型网关数组。未知网关
/// 模型 fail-closed 返回空阶梯（同 Other/Tencent：不提供无证据的
/// 档位；预设 pin 的 effort 照常发送）。
pub fn model_thinking_levels(vendor: ModelVendor, model: &str) -> &'static [ThinkingLevel] {
    match vendor {
        ModelVendor::OpenCode => match model {
            "deepseek-v4.1-flash"
            | "kimi-k3.1-pro"
            | "kimi-k3.2-flash"
            | "glm-5.3"
            | "glm-5.3-flash"
            | "claude-haiku-5-5"
            | "gpt-6-luna"
            // 2026-12-09 快照：MiniMax M4 / M3.1-Flash 数组 low..max。
            | "minimax-m4"
            | "minimax-m3.1-flash" => &[ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max],
            // 数组 high,max：无 low。
            "deepseek-v4-pro" => &[ThinkingLevel::High, ThinkingLevel::Max],
            // 数组止于 xhigh（qwen4-max）/ high（gemini-4-argon、grok-4.7）：无 max。
            "qwen4-max" | "gemini-4-argon" | "grok-4.7" => {
                &[ThinkingLevel::Low, ThinkingLevel::High]
            }
            // 2026-12-09 快照：qwen3.8-flash 数组 low,medium,xhigh——
            // 厂商级 wire 映射（low/high/max）只有 low 在数组内，阶梯
            // 收敛为仅 Low（无证据档不提供，fail-closed 纪律）。
            "qwen3.8-flash" => &[ThinkingLevel::Low],
            // reasoning 无 effort 数组（OC-14 minimax-m3 先例；2026-12-09
            // 起在列的是 Step 5——m3 已随升级令退役）。
            _ => &[],
        },
        // VA Token Plan（2026-12-03；同日二次令裁名单后 DeepSeek 家族
        // 仅剩 v4.1-flash 与 v4-pro）：官方深度思考文档的逐模型
        // `reasoning_effort` 归并表钉阶梯——doubao-seed 2.1 系官方行
        // "传入 xhigh/max：将映射为 high"（Max 档无差别效果，不留
        // 无效档，Tencent 谎话档同款纪律）；glm-5.3-flash / deepseek
        // 系 / kimi-k3.1-pro / kimi-k3.2-flash 的 low/high/max 原生
        // 直通；glm-5.3 未列表行，按原厂 GLM 口径（low/high/max，同
        // 百炼 qwen-glm-5.3 先例）。未知模型 fail-closed 空阶梯
        //（2026-12-03 裁掉的 economy/v4-flash 与 2026-12-24 停服换代
        // 替换掉的 kimi-k2.8-preview 同样回落空阶梯）。
        ModelVendor::Volcengine => match model {
            "doubao-seed-2.1-pro" | "doubao-seed-2.1-lite" => {
                &[ThinkingLevel::Low, ThinkingLevel::High]
            }
            "glm-5.3"
            | "glm-5.3-flash"
            | "deepseek-v4.1-flash"
            | "deepseek-v4-pro"
            | "kimi-k3.1-pro"
            | "kimi-k3.2-flash"
            // 2026-12-09：minimax-m4 上架（仅 Agent Plan 表）——思考
            // 参数表无行，按原厂 MiniMax 口径 low/high/max 原生直通。
            | "minimax-m4" => &[ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max],
            _ => &[],
        },
        // MiniMax M Plan 无逐模型分支：两款语言模型档位表相同
        //（low/high/max 直通），未知模型（M3 等）官方枚举同样一致
        //（M3 只是忽略 effort——不发即无效果，非报错）→ 厂商级阶梯。
        other => thinking_levels(other),
    }
}

/// 循环切换的下一档；`Other` 厂商返回 `None`（按键无效）。当前档位
/// 不在厂商列表（未来厂商列表收窄时的历史遗留状态）时从首档起步——
/// Shift+Tab 永不静默失效。
pub fn next_thinking_level(vendor: ModelVendor, current: ThinkingLevel) -> Option<ThinkingLevel> {
    let levels = thinking_levels(vendor);
    wrap_level(levels, current)
}

/// OC-17：逐模型版循环（网关模型用 [`model_thinking_levels`] 的阶梯；
/// 其余厂商等同 [`next_thinking_level`]）。
pub fn next_thinking_level_for(
    vendor: ModelVendor,
    model: &str,
    current: ThinkingLevel,
) -> Option<ThinkingLevel> {
    let levels = model_thinking_levels(vendor, model);
    wrap_level(levels, current)
}

fn wrap_level(levels: &[ThinkingLevel], current: ThinkingLevel) -> Option<ThinkingLevel> {
    levels.first().map(
        |first| match levels.iter().position(|&level| level == current) {
            Some(index) => levels[(index + 1) % levels.len()],
            None => *first,
        },
    )
}

/// 把档位写进 `extra_body`（线上格式的唯一写入口）：`reasoning_effort`
/// 按厂商+模型映射（见 `ThinkingLevel::wire_effort_for`——Qwen 端点上
/// 的第三方 DeepSeek 系列按 DeepSeek 拼写）；`thinking` 对象只写给
/// 使用 DeepSeek/GLM 风格开关的厂商——Kimi K3、Qwen 系与百炼代管的
/// DeepSeek 系列思考强度都是顶层 `reasoning_effort`，不携带 `thinking`
/// 对象（避免未定义参数），对象内的其它键（GLM 的 `clear_thinking`）
/// 原样保留。
pub fn apply_thinking_level(
    extra_body: &mut Value,
    vendor: ModelVendor,
    model: &str,
    level: ThinkingLevel,
) {
    if !extra_body.is_object() {
        *extra_body = Value::Object(Default::default());
    }
    let Some(map) = extra_body.as_object_mut() else {
        return;
    };
    if matches!(vendor, ModelVendor::DeepSeek | ModelVendor::Glm) {
        let thinking = map
            .entry("thinking")
            .or_insert_with(|| Value::Object(Default::default()));
        if !thinking.is_object() {
            *thinking = Value::Object(Default::default());
        }
        if let Some(thinking) = thinking.as_object_mut() {
            thinking.insert("type".into(), Value::String("enabled".into()));
        }
    }
    map.insert(
        "reasoning_effort".into(),
        Value::String(level.wire_effort_for(vendor, model).into()),
    );
}

/// 该模型阶梯的最高档位（默认选择）。无档位模型返回 `None`。
pub fn default_thinking_level(vendor: ModelVendor, model: &str) -> Option<ThinkingLevel> {
    model_thinking_levels(vendor, model).last().copied()
}

/// 当前生效的思考档位：一等字段优先（OC-17：仅当它在**该模型**的
/// 阶梯内——跨模型/跨预设携带的陈旧值不显示也不发送，回落到
/// `extra_body` 的预设 pin 解析，显示与实际发送一致），其次解析
/// `extra_body`（预设默认写法）；两者都未声明时选择该模型阶梯的
/// 最高档位。手工把 `extra_body` 编辑成 `thinking.type: "disabled"`
/// 视为用户明确关闭思考——返回 `None`，标题栏不显示，下一次
/// Shift+Tab 会恢复成 `enabled` + 阶梯内档位。
/// 无档位模型（`Other`、Tencent Hy、无 effort 数组的网关模型）
/// 一律 `None`。
pub fn effective_thinking_level(config: &ModelConfig) -> Option<ThinkingLevel> {
    let vendor = config.vendor();
    let levels = model_thinking_levels(vendor, &config.model);
    if levels.is_empty() {
        return None;
    }
    let level = if let Some(level) = config.thinking_level
        && levels.contains(&level)
    {
        level
    } else {
        let disabled = config
            .extra_body
            .get("thinking")
            .and_then(|thinking| thinking.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("disabled"));
        if disabled {
            return None;
        }
        match config
            .extra_body
            .get("reasoning_effort")
            .and_then(Value::as_str)
        {
            Some(effort) => ThinkingLevel::from_wire_effort(vendor, effort),
            None => *levels.last().expect("non-empty thinking ladder"),
        }
    };
    Some(level)
}

/// 标题栏思考段的三态显示（TC-3，2026-09-02）：可循环档位 → 档位名
/// （`Thinking · High`）；**服务端常开但无档位**（Tencent Hy——TC-0
/// 实证 effort 无效果、disabled 被忽略，思考关不掉）→ `"Server"`
/// （`Thinking · Server`：状态可见，Shift+Tab 不可循环，wire 零参数
/// ——不违背探针结论）；无思考面 → `None`（整段省略）。
pub fn thinking_display(config: &ModelConfig) -> Option<&'static str> {
    if let Some(level) = effective_thinking_level(config) {
        return Some(level.label());
    }
    matches!(config.vendor(), ModelVendor::Tencent).then_some("Server")
}

/// 已实测确认支持在一次性内部轻量文本任务中通过 `reasoning_effort: "none"`
/// 彻底关闭思考（200 且 `reasoning_content` / `reasoning_tokens == 0`）的内置模型。
/// 实证日期：2026-11-30，全六家伴生模型流式真机验证（`hy4` / `hy4-flash`、
/// `deepseek-flash`、`glm-5.3-flash`、`kimi-for-coding`、`qwen3.8-flash`、
/// `opencode` 网关的 `deepseek-v4.1-flash` / `glm-5.3-flash` / `gpt-6-luna`）。
/// 未实测模型不盲发 `"none"`，统一走 `low` 降档兜底，避免严格网关 400。
pub(crate) fn supports_internal_thinking_off(config: &ModelConfig) -> bool {
    let model = config.model.as_str();
    match config.vendor() {
        ModelVendor::Tencent => matches!(model, "hy4" | "hy4-flash"),
        ModelVendor::DeepSeek => model == "deepseek-flash",
        ModelVendor::Glm => model == "glm-5.3-flash",
        ModelVendor::Kimi => model == "kimi-for-coding",
        ModelVendor::Qwen => model == "qwen3.8-flash",
        ModelVendor::OpenCode => {
            matches!(
                model,
                "deepseek-v4.1-flash" | "glm-5.3-flash" | "gpt-6-luna"
            )
        }
        // VA Token Plan 未做关思考真机验证（官方归并表列 doubao 系
        // `none`→关闭，但未实测不盲发），fail-closed。
        ModelVendor::Volcengine => false,
        // MiniMax 官方模型明示 effort none → 400（思考不可关闭），永不
        // 盲发；三方 DeepSeek-Flash 的 none 合法（可关思考），但 CLAT
        // 无 Off 档、永不发 none，行为一致。
        ModelVendor::MiniMax => false,
        ModelVendor::Other => false,
    }
}

/// 判定给定请求配置是否已显式关闭思考（`reasoning_effort: "none"` 或 `thinking.type: "disabled"`）。
pub(crate) fn is_internal_thinking_disabled(config: &ModelConfig) -> bool {
    config
        .extra_body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .is_some_and(|effort| effort.eq_ignore_ascii_case("none"))
        || config
            .extra_body
            .get("thinking")
            .and_then(|thinking| thinking.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("disabled"))
}

/// 派生一次性内部文本任务配置（不修改持久化主配置）：
/// 1. 对已实测支持关闭思考的内置模型（如各厂商 flash 伴生模型、GA 版 `hy4`/`hy4-flash`），
///    显式发送 `reasoning_effort: "none"` 彻底关闭思考，加快响应并避免思考耗尽输出预算；
/// 2. 对不支持或未实测关闭思考的模型，移除 `thinking` 对象并将已声明的思考强度收敛为 `low`
///    （若该模型在阶梯内支持 `Low` 或属于自定义端点）。
pub(crate) fn internal_text_config(config: &ModelConfig) -> ModelConfig {
    let mut shaped = config.clone();
    if supports_internal_thinking_off(&shaped) {
        if !shaped.extra_body.is_object() {
            shaped.extra_body = Value::Object(Default::default());
        }
        if let Some(body) = shaped.extra_body.as_object_mut() {
            body.remove("thinking");
            body.insert("reasoning_effort".into(), serde_json::json!("none"));
        }
        shaped.thinking_level = None;
        shaped.overrides.thinking_level = Override::Inherit;
        return shaped;
    }
    let vendor = shaped.vendor();
    let supports_low = vendor == ModelVendor::Other
        || model_thinking_levels(vendor, &shaped.model).contains(&ThinkingLevel::Low);
    if let Some(body) = shaped.extra_body.as_object_mut() {
        body.remove("thinking");
        if supports_low && body.contains_key("reasoning_effort") {
            body.insert("reasoning_effort".into(), serde_json::json!("low"));
        }
    }
    if supports_low {
        if shaped.thinking_level.is_some() {
            shaped.thinking_level = Some(ThinkingLevel::Low);
        }
        if matches!(shaped.overrides.thinking_level, Override::Set(_)) {
            shaped.overrides.thinking_level = Override::Set(ThinkingLevel::Low);
        }
    }
    shaped
}

/// 一次性内部辅助文本任务（持续命名、会话摘要、提示词建议、轮末建议、Git 提交说明）
/// 的统一输出上限计算：按是否已关闭思考选取对应预算，并受模型自身 `output_limit`
/// 与上下文窗口三分之一钳制（防止小窗口输入证据被挤空）。
pub(crate) fn internal_text_output_limit(
    config: &ModelConfig,
    thinking_off_limit: u32,
    thinking_on_limit: u32,
    context_window: Option<u32>,
) -> u32 {
    let target = if is_internal_thinking_disabled(config) {
        thinking_off_limit
    } else {
        thinking_on_limit
    };
    let clamped = target.min(config.output_limit.unwrap_or(target));
    match context_window {
        Some(window) => clamped.min(window / 3).max(1),
        None => clamped,
    }
}
