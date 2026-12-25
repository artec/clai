use super::*;

/// Spinner frames for the "thinking" indicator（状态栏唯一旋转元素）。
/// 2026-08-19 起帧步进为每 [`SPINNER_STEP_TICKS`] 个渲染 tick（160ms/帧
/// @80ms 唤醒）：80ms 下盲文旋转快得看不清。
pub(super) const SPINNER_FRAMES: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
/// spinner 帧步进（渲染 tick 数）。
pub(super) const SPINNER_STEP_TICKS: u64 = 2;

/// 动画帧号换算（纯函数，供 [`App::animation_tick`] 与不变量测试）：
/// 帧号 = 流逝时间 / 帧周期。不变量 A-CLK：同一时刻任意次重绘得到
/// 同一帧；帧差只由时间差决定——与重绘次数、绘制耗时、内容长度
/// 全部无关（2026-08-19 用户三次反馈的根因是 draw() 自增帧号）。
pub(super) fn animation_tick_for(elapsed: Duration) -> u64 {
    elapsed.as_millis() as u64 / SPINNER_FRAME.as_millis() as u64
}

/// 当前 spinner 帧字形（阶段行专用）。
pub(super) fn spinner_frame(tick: u64) -> &'static str {
    let index = ((tick / SPINNER_STEP_TICKS) % SPINNER_FRAMES.len() as u64) as usize;
    if glyphs::legacy() {
        ["|", "/", "-", "\\"][index % 4]
    } else {
        SPINNER_FRAMES[index]
    }
}

/// 会话区流式 assistant 前缀的"太阳"帧：四分圆旋转——保持圆形字形
///（用户要求：原来的点是圆的，替代品也应是圆的），灰色与落定 ⏺ 同色
/// 族、与状态栏的蓝色盲文 spinner 不同形不同色，不构成重复（2026-08-19
/// 第二轮反馈：两个盲文旋转并排不好看）。
pub(super) const MARKER_FRAMES: [&str; 4] = ["◐", "◓", "◑", "◒"];

/// 当前流式前缀帧（会话区专用，与 spinner 同步进、不同字形）。
pub(super) fn marker_frame(tick: u64) -> &'static str {
    MARKER_FRAMES[((tick / SPINNER_STEP_TICKS) % MARKER_FRAMES.len() as u64) as usize]
}

/// run 内当前派生阶段（phase-1 P1-5）：从既有事件流派生，非独立状态机
/// 输入；每个模型步（ModelRequested）重开 Waiting，步内只前进不回退。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Phase {
    WaitingFirstToken,
    Thinking,
    Responding,
    ExecutingTools,
}

impl Phase {
    #[cfg(test)]
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::WaitingFirstToken => "Waiting first token",
            Self::Thinking => "Thinking…",
            Self::Responding => "Responding",
            Self::ExecutingTools => "Executing tools",
        }
    }

    /// 终端标签上的阶段文案，与状态行同一套目录键。
    pub(super) fn tab_key(self) -> &'static str {
        match self {
            Self::WaitingFirstToken => "tui.waiting_first_token",
            Self::Thinking => "tui.thinking_536",
            Self::Responding => "tui.responding",
            Self::ExecutingTools => "tui.executing_tools",
        }
    }
}

/// 底部状态行文案最小驻留时间：避免高频工具或短说明导致 <0.1s 鬼闪。
pub(super) const PHASE_LABEL_MIN_DWELL: Duration = Duration::from_millis(1200);

/// 工具宏观分类：底部状态行只输出纯“人话”分类语义，绝不混入原始命令行或路径参数。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ToolActivityCategory {
    Read,
    Search,
    List,
    Edit,
    Command,
    WebSearch,
    WebFetch,
    Plan,
    Other,
}

impl ToolActivityCategory {
    pub(super) fn from_tool(name: &str) -> Self {
        let canonical = name.rsplit(":host:").next().unwrap_or(name);
        match canonical {
            "read_file" | "view_image" => Self::Read,
            "search" | "grep_search" | "tool_output_search" => Self::Search,
            "list_files" => Self::List,
            "edit_file" | "write_file" | "apply_patch" => Self::Edit,
            "run_command" | "exec_command" | "write_stdin" => Self::Command,
            "web_search" | "web_search_prime" => Self::WebSearch,
            "web_fetch" => Self::WebFetch,
            "update_plan" | "todo_write" | "exit_plan_mode" | "request_plan_mode" => Self::Plan,
            _ => Self::Other,
        }
    }

    fn doing_key(self) -> &'static str {
        match self {
            Self::Read => "round.activity_doing_read",
            Self::Search => "round.activity_doing_search",
            Self::List => "round.activity_doing_list",
            Self::Edit => "round.activity_doing_edit",
            Self::Command => "round.activity_doing_command",
            Self::WebSearch => "round.activity_doing_web_search",
            Self::WebFetch => "round.activity_doing_web_fetch",
            Self::Plan => "round.activity_doing_plan",
            Self::Other => "round.activity_doing_other",
        }
    }

    fn done_key(self) -> &'static str {
        match self {
            Self::Read => "round.activity_cat_read",
            Self::Search => "round.activity_cat_search",
            Self::List => "round.activity_cat_list",
            Self::Edit => "round.activity_cat_edit",
            Self::Command => "round.activity_cat_command",
            Self::WebSearch => "round.activity_cat_web_search",
            Self::WebFetch => "round.activity_cat_web_fetch",
            Self::Plan => "round.activity_cat_plan",
            Self::Other => "round.activity_cat_other",
        }
    }
}

/// 阶段与双时钟的纯状态机（G6 可直接单测）。
#[derive(Default)]
pub(super) struct PhaseTracker {
    pub(super) phase: Option<Phase>,
    pub(super) phase_started: Option<Instant>,
    pub(super) run_started: Option<Instant>,
    /// 当前正在执行与最近完成过的工具宏观分类，仅用于纯“人话”状态提示。
    pub(super) active_category: Option<ToolActivityCategory>,
    pub(super) recent_categories: Vec<ToolActivityCategory>,
    pub(super) step_count: usize,
    /// 当前屏幕上正在显示的文案、起始时刻与是否为取消态，保证普通状态至少驻留 1.2s 防鬼闪，
    /// 同时进出取消态立即生效绝不残留。
    displayed_label: Option<(String, Instant, bool)>,
}

impl PhaseTracker {
    /// 新模型步：阶段重开为 Waiting（DSH ttft 语义），run 钟只启一次。
    pub(super) fn model_requested(&mut self) {
        self.phase = Some(Phase::WaitingFirstToken);
        self.phase_started = Some(Instant::now());
        self.run_started.get_or_insert_with(Instant::now);
        self.active_category = None;
    }

    /// 步内只前进：Waiting→Thinking→Responding→ExecutingTools。
    pub(super) fn advance(&mut self, target: Phase) {
        if self.phase.is_none() {
            return;
        }
        if target != Phase::ExecutingTools {
            self.active_category = None;
        }
        if self.phase.is_some_and(|current| target > current) {
            self.phase = Some(target);
            self.phase_started = Some(Instant::now());
        }
    }

    /// 记录当前正在执行的工具分类并推进到 ExecutingTools 阶段。
    pub(super) fn tool_requested(&mut self, tool: impl AsRef<str>) {
        self.advance(Phase::ExecutingTools);
        let name = tool.as_ref();
        if !name.is_empty() {
            let category = ToolActivityCategory::from_tool(name);
            self.step_count = self.step_count.saturating_add(1);
            self.recent_categories.retain(|item| *item != category);
            self.recent_categories.push(category);
            if self.recent_categories.len() > 2 {
                self.recent_categories.remove(0);
            }
            if self.phase == Some(Phase::ExecutingTools) {
                self.active_category = Some(category);
            }
        }
    }

    /// 计算当前应展示的纯“人话”状态文案，并通过最小停留时间避免高频鬼闪。
    pub(super) fn resolve_label(
        &mut self,
        now: Instant,
        cancelling: bool,
        locale: super::LocaleContext,
    ) -> String {
        let phase = self.phase.unwrap_or(Phase::WaitingFirstToken);
        let desired = desired_phase_label(
            phase,
            self.active_category,
            &self.recent_categories,
            self.step_count,
            cancelling,
            locale,
        );
        if !cancelling
            && let Some((current, since, was_cancelling)) = &self.displayed_label
            && !*was_cancelling
            && current != &desired
            && now.saturating_duration_since(*since) < PHASE_LABEL_MIN_DWELL
        {
            return current.clone();
        }
        if self
            .displayed_label
            .as_ref()
            .is_none_or(|(current, _, was_cancelling)| {
                current != &desired || *was_cancelling != cancelling
            })
        {
            self.displayed_label = Some((desired.clone(), now, cancelling));
        }
        desired
    }

    /// run 终态：全部计时状态与活动计数清空，不留活计时器（G6）。
    pub(super) fn finish(&mut self) {
        self.phase = None;
        self.phase_started = None;
        self.run_started = None;
        self.active_category = None;
        self.recent_categories.clear();
        self.step_count = 0;
        self.displayed_label = None;
    }
}

fn summarize_recent_categories(
    categories: &[ToolActivityCategory],
    locale: super::LocaleContext,
) -> Option<String> {
    match categories {
        [] => None,
        [only] => Some(locale.text(only.done_key()).to_owned()),
        [.., first, second] => Some(
            locale.render(
                &UiMessage::new("round.activity_join_pair")
                    .arg("first", locale.text(first.done_key()))
                    .arg("second", locale.text(second.done_key())),
            ),
        ),
    }
}

fn desired_phase_label(
    phase: Phase,
    active_category: Option<ToolActivityCategory>,
    recent_categories: &[ToolActivityCategory],
    step_count: usize,
    cancelling: bool,
    locale: super::LocaleContext,
) -> String {
    if cancelling {
        return locale.text("tui.cancelling").to_owned();
    }
    if phase == Phase::ExecutingTools
        && let Some(category) = active_category
    {
        return locale.text(category.doing_key()).to_owned();
    }
    if matches!(phase, Phase::Thinking | Phase::WaitingFirstToken)
        && step_count > 0
        && let Some(summary) = summarize_recent_categories(recent_categories, locale)
    {
        return locale
            .render(&UiMessage::new("round.activity_thinking_after").arg("summary", summary));
    }
    locale
        .text(match phase {
            Phase::WaitingFirstToken => "tui.waiting_first_token",
            Phase::Thinking => "tui.thinking_536",
            Phase::Responding => "tui.responding",
            Phase::ExecutingTools => "tui.executing_tools",
        })
        .to_owned()
}

/// 双时钟格式：<1 分钟 `8s`，≥1 分钟 `1m05s`。
fn format_clock(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m{:02}s", secs / 60, secs % 60)
    }
}
/// 探照灯单字符驻留（渲染 tick）：光带每 [`SWEEP_STEP_TICKS`] 个 tick
/// 前进**一个字符**（2026-08-19 第五轮：驻留减半提速一倍——160ms 太
/// 慢，人类体感拖沓）。锚点仍是单字符照亮时长，不锚定整圈周期：标签
/// 长则整圈按比例长，视觉速度恒定。转圈不再与光带同步：spinner 保持
/// 每 [`SPINNER_STEP_TICKS`]（=2）tick 一帧——即**每照亮 2 个字符转圈
/// 换一帧**（8 帧一圈 = 16 字符 × 80ms = 1.28s），转速既不随标签长度
/// 变，也不随探照灯提速变。旧两版各自的病根：整圈周期恒定 → 每字速
/// 度随字数变（v0.6.1 的 bug）；整词呼吸 → 移动消失成霓虹。tick 墙钟
/// 驱动（A-CLK），驻留与重绘频率无关。
pub(super) const SWEEP_STEP_TICKS: u64 = 1;
/// 光带进出余量（字符）：出光后灯光完全离开尾字符、再从首字符进入，
/// 换圈处没有亮度跳变；余量足以把高斯尾压到熄灭阈之下。
pub(super) const SWEEP_MARGIN_CHARS: u64 = 3;
/// 光带柔和度（字符）。
pub(super) const SHIMMER_SIGMA: f64 = 1.2;
/// 熄灭阈：高斯尾低于此值按 0 处理——"灯光过去后回原色"是精确的
/// 基色，而不是差 1 个 RGB 值的残影。
pub(super) const SHIMMER_UNLIT_FLOOR: f64 = 0.03;

/// 派生阶段状态行（phase-1 P1-5）：spinner + 探照灯阶段标签 + 双时钟
/// `<phase> <phase-elapsed> · total <run-elapsed>`；Waiting 只报总计。
#[cfg(test)]
pub(super) fn phase_line(
    tick: u64,
    phase: Phase,
    phase_elapsed: Option<Duration>,
    run_elapsed: Option<Duration>,
    steering_queued: usize,
    cancelling: bool,
) -> Line<'static> {
    phase_line_localized(
        tick,
        phase,
        phase_elapsed,
        run_elapsed,
        steering_queued,
        cancelling,
        super::LocaleContext::default(),
    )
}
#[cfg(test)]
pub(super) fn phase_line_localized(
    tick: u64,
    phase: Phase,
    phase_elapsed: Option<Duration>,
    run_elapsed: Option<Duration>,
    steering_queued: usize,
    cancelling: bool,
    locale: super::LocaleContext,
) -> Line<'static> {
    let label = desired_phase_label(phase, None, &[], 0, cancelling, locale);
    phase_line_with_label_localized(
        tick,
        phase,
        &label,
        phase_elapsed,
        run_elapsed,
        steering_queued,
        cancelling,
        locale,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn phase_line_with_label_localized(
    tick: u64,
    phase: Phase,
    label: &str,
    phase_elapsed: Option<Duration>,
    run_elapsed: Option<Duration>,
    steering_queued: usize,
    cancelling: bool,
    locale: super::LocaleContext,
) -> Line<'static> {
    let frame = spinner_frame(tick);
    let base = Style::default().fg(theme::current().accent_running);

    let mut spans = vec![
        Span::styled(frame, base.add_modifier(Modifier::BOLD)),
        Span::styled(" ", base),
    ];

    // 探照灯：光带中心每 SWEEP_STEP_TICKS（1 tick）前进一个字符，
    // 范围 [-margin, len+margin)。先照亮的字符在灯光走过后回基色；
    // 高斯尾给出柔和的边缘。转圈独立节律（每 2 字符一帧，见常量注
    // 释）。
    // CANCEL-1（C1）：取消请求一旦发出，标签即切换为 Cancelling…，
    // 保留 spinner 与 run 总时钟——反馈即刻可见，不等待 run 真正停止。
    let len = label.chars().count() as u64;
    let cycle = len + 2 * SWEEP_MARGIN_CHARS;
    let center = ((tick / SWEEP_STEP_TICKS) % cycle) as f64 - SWEEP_MARGIN_CHARS as f64;
    for (index, ch) in label.chars().enumerate() {
        let distance = (index as f64 + 0.5 - center).abs();
        let intensity = (-(distance * distance) / (2.0 * SHIMMER_SIGMA * SHIMMER_SIGMA)).exp();
        let intensity = if intensity < SHIMMER_UNLIT_FLOOR {
            0.0
        } else {
            intensity
        };
        spans.push(Span::styled(
            ch.to_string(),
            Style::default().fg(theme::blend(
                theme::current().accent_brand,
                theme::current().accent_brand_high,
                intensity,
            )),
        ));
    }

    if let Some(run_elapsed) = run_elapsed {
        // Cancelling… 只保留 run 总时钟：当前 phase 的分项时钟在取消
        // 语境下没有意义（CANCEL-1/C1）。
        let clocks = phase_clocks(phase, phase_elapsed, run_elapsed, cancelling, locale);
        spans.push(Span::styled(clocks, theme::style(theme::Role::Faint)));
    }
    if steering_queued > 0 {
        // DSH `N queued` 徽标：advisory 实时状态，claim 后随
        // SteeringApplied 回收。
        spans.push(Span::styled(
            locale.render(&UiMessage::new("tui.phase_steering").arg("count", steering_queued)),
            theme::style(theme::Role::Warning),
        ));
    }
    Line::from(spans)
}

/// 会话累计的缓存命中百分比文本（如 "99.99%"，两位小数）。无输入
/// token 或服务端未上报缓存命中时不显示（返回 None）。
pub(super) fn cache_hit_percent(usage: &Usage) -> Option<String> {
    let cached = usage.cached_input_tokens?;
    if usage.input_tokens == 0 {
        return None;
    }
    // Some(0) 是"服务端上报了零命中"——真实的 0.00%，不是未知；上限夹紧至 100%。
    let percent = (cached as f64 / usage.input_tokens as f64 * 100.0).clamp(0.0, 100.0);
    Some(format!("{percent:.2}%"))
}

/// token 数的紧凑展示：`1M` / `1.5M` / `120k` / `999`。千位以上四舍
/// 五入到 k，百万以上保留一位小数（整数则省略小数部分）。
pub(super) fn format_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        // 一位小数，整数值省略小数部分（1.0M → 1M）。
        let millions = format!("{:.1}", tokens as f64 / 1_000_000.0);
        format!("{}M", millions.trim_end_matches(".0"))
    } else if tokens >= 1_000 {
        format!("{}k", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
    }
}

/// Exact binary-sized windows (e.g. 262_144 = 256K) must agree with
/// the model picker; arbitrary configured windows retain decimal notation.
pub(super) fn format_context_window(window: u64) -> String {
    if window >= 1_048_576 && window.is_multiple_of(1_048_576) {
        format!("{}M", window / 1_048_576)
    } else if window >= 16_384 && window.is_power_of_two() {
        format!("{}K", window / 1_024)
    } else {
        format_tokens(window)
    }
}

/// 状态栏用的家目录替换：home 前缀换成 `~`
/// （如 `~/Documents/GitHub/clat`），非 home 路径原样返回。
/// 顶栏再走 [`display_project_path`]，把更早的目录收成首字母。
pub(super) fn abbreviate_home(path: &Path) -> String {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    match home {
        Some(home) => abbreviate_with(path, &home),
        None => path.display().to_string(),
    }
}

pub(super) fn abbreviate_with(path: &Path, home: &Path) -> String {
    // 退化 HOME（空串或 "/"——无 passwd 条目的容器环境常见）会让
    // strip_prefix 匹配一切绝对路径，把所有路径都吞成 `~/…`；退化为
    // 不缩写。
    if home.as_os_str().is_empty() || home == Path::new("/") {
        return path.display().to_string();
    }
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// 顶栏工作目录：先替换 home，再保留最后两段、缩短更早的段。
pub(super) fn display_project_path(path: &Path) -> String {
    super::location_path::shorten_location_path(&abbreviate_home(path)).into_owned()
}

#[cfg(test)]
pub(super) fn display_project_path_with(path: &Path, home: &Path) -> String {
    super::location_path::shorten_location_path(&abbreviate_with(path, home)).into_owned()
}

/// 状态栏右侧遥测段，按优先级降序（额度 > Cache > Context）。Wallet/
/// Token 段随余额查询就绪；Cache/Context 对 DeepSeek/GLM **常驻**——
/// 无数据时显示 `--%` / `0`（2026-08-19 用户反馈：启动/首跑中途三段
/// 必须齐全，布局不跳变）。journal 还原 + 流式实时累计让真实值尽早
/// 出现。渲染时 `fit_status_suffix` 在窄终端从尾部（最低优先）开始
/// 让位。
///
/// - DeepSeek：`Wallet: ￥89.35 · Cache: 99.99% · Context: 120k/1M`
/// - GLM Coding Plan：`Token: 87% · Cache: 99.99% · Context: 120k/1M`
///   （Token 段是 5 小时窗口剩余额度）
///
/// INV-C1（2026-08-21，用户报告切模型 Cache 残留）：Cache 口径按模型
/// 路由分桶——`route_usage` 是**当前配置路由**的桶，切换模型后不与
/// 其它模型的累计混合；桶缺席（该路由还没跑过）显示 `--%`。来回切换
/// 不清零：服务端缓存跨往返存活，各路由的口径也跨往返保留。
///
/// 思考档位不在这里——它属于标题栏（`compose_header_rest`）。
/// INV-C1：取"当前配置路由"的用量桶；键与 journal `source {provider,
/// model}` 同口径（provider = `protocol.to_string()`，agent 运行时
/// 同源传参），三端（折叠/活账/显示）共用防漂移。
pub(super) fn current_route_usage<'a>(
    routes: &'a BTreeMap<String, Usage>,
    config: &ModelConfig,
) -> Option<&'a Usage> {
    routes.get(&crate::model::model_route_key(
        &config.protocol.to_string(),
        &config.model,
    ))
}

pub(super) fn status_suffix_segments_localized(
    config: &ModelConfig,
    balance: &Option<String>,
    route_usage: Option<&Usage>,
    last_turn_usage: Option<&Usage>,
    locale: LocaleContext,
) -> Vec<String> {
    // The user-configured limit, including an explicit Clear, is authoritative.
    let window = config.max_context_tokens.map(u64::from);
    status_telemetry_segments_localized(
        config.vendor(),
        balance,
        route_usage,
        last_turn_usage,
        window,
        locale,
    )
}

pub(super) fn status_telemetry_segments_localized(
    vendor: ModelVendor,
    balance: &Option<String>,
    route_usage: Option<&Usage>,
    last_turn_usage: Option<&Usage>,
    window: Option<u64>,
    locale: LocaleContext,
) -> Vec<String> {
    let mut parts = Vec::new();
    // Even a custom/unknown vendor has a configured context window.
    // Keep provider-only balance/cache fields hidden for that vendor.
    // DeepSeek 槽位存余额文本，加 Wallet 标签与货币符号；GLM 槽位存
    // 5 小时窗口剩余额度百分比（如 "87%"），加 Token 标签。
    if vendor != ModelVendor::Other {
        if let Some(balance) = balance {
            if vendor == ModelVendor::DeepSeek {
                parts.push(
                    locale.render(
                        &UiMessage::new("tui.wallet_value").arg("balance", balance.clone()),
                    ),
                );
            } else {
                parts
                    .push(locale.render(
                        &UiMessage::new("tui.token_value").arg("balance", balance.clone()),
                    ));
            }
        }
        // Cache 段对 DeepSeek/GLM 常驻：无数据时显示 `--%`（该路由尚未跑
        // 过、或适配器未上报），三段布局自启动起稳定。
        let cache = route_usage
            .and_then(cache_hit_percent)
            .unwrap_or_else(|| "--%".into());
        parts.push(locale.render(&UiMessage::new("tui.cache_value").arg("cache", cache)));
    }
    // Context 当前值 ≈ 最近一次模型请求的 input+output（下一次请求
    // 的近似起点）；分母始终来自用户配置的当前模型窗口，包括自定义
    // 模型。没有配置窗口时省略整段。新会话无请求历史时按 0 计。
    if let Some(window) = window {
        let current = last_turn_usage
            .map(|usage| usage.input_tokens.saturating_add(usage.output_tokens))
            .unwrap_or(0);
        parts.push(
            locale.render(
                &UiMessage::new("tui.context_value")
                    .arg("current", format_tokens(current))
                    .arg("window", format_context_window(window)),
            ),
        );
    }
    parts
}

/// 在 `budget` 显示宽度内按优先级保留遥测段：装不下低优先段时，它
/// 及其后继全部省略；首段都装不下则整体让位（左侧状态优先）。
pub(super) fn fit_status_suffix(segments: &[String], budget: usize) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for segment in segments {
        let width = kept
            .iter()
            .map(|text| UnicodeWidthStr::width(*text))
            .chain(std::iter::once(UnicodeWidthStr::width(segment.as_str())))
            .sum::<usize>()
            + 3 * kept.len();
        if width > budget {
            break;
        }
        kept.push(segment.as_str());
    }
    kept.join(" · ")
}

/// 标题栏首行的数据源参数（D-2 §2.1：local 与 dsh 两模式共用同一
/// 组合器——model 来自 config 预设名或 `DshState.model_label`，level
/// 来自本地 ThinkingLevel 或 dsh 档位展示名（档位接入 2026-08-23），
/// 退化规则与组内间距两模式逐字节一致）。
#[allow(dead_code)] // 顶栏不再重复模型名；窄宽降级仍由标题测试锁定。
pub(super) struct HeaderModel<'a> {
    pub(super) model: &'a str,
    pub(super) level: Option<&'a str>,
    /// VP-3：local 由当前 config 的能力方法注入；dsh 没有 CLAT 能力
    /// 矩阵事实，调用方固定传 false。
    pub(super) image_input: bool,
}

/// The level stays visible on narrow terminals. On wide terminals the model
/// and its image capability form one unit, followed by the thinking level.
#[allow(dead_code)] // 见 HeaderModel。
pub(super) fn compose_header_rest_localized(
    header: &HeaderModel<'_>,
    width: usize,
    locale: LocaleContext,
) -> Vec<Span<'static>> {
    let icon = if header.image_input { " ⧉" } else { "" };
    let model = format!("{}{icon}", header.model);
    let full = header
        .level
        .map(|level| format!(" · {} · {level}", locale.text("tui.header_thinking")))
        .unwrap_or_default();
    let short = header
        .level
        .map(|level| format!(" · {level}"))
        .unwrap_or_default();
    for suffix in [full, short] {
        if model.width() + suffix.width() <= width {
            return vec![
                Span::styled(model, super::theme::style(super::theme::Role::ModelAccent)),
                Span::styled(suffix, super::theme::style(super::theme::Role::Dim)),
            ];
        }
    }
    if let Some(level) = header.level {
        vec![Span::styled(
            super::truncate_display_width(level, width),
            super::theme::style(super::theme::Role::Dim),
        )]
    } else {
        vec![Span::styled(
            super::truncate_display_width(&model, width),
            super::theme::style(super::theme::Role::ModelAccent),
        )]
    }
}

/// 瞬时提示是否已到期：无过期时刻（常驻状态）视为未到期。
pub(super) fn status_expired(until: Option<Instant>, now: Instant) -> bool {
    until.is_some_and(|until| now >= until)
}

fn phase_clocks(
    phase: Phase,
    phase_elapsed: Option<Duration>,
    run_elapsed: Duration,
    cancelling: bool,
    locale: LocaleContext,
) -> String {
    if cancelling {
        format!(" {}", format_clock(run_elapsed))
    } else {
        match (phase, phase_elapsed) {
            (Phase::WaitingFirstToken, _) => format!(" {}", format_clock(run_elapsed)),
            (_, Some(phase_elapsed)) => locale.render(
                &UiMessage::new("tui.phase_clocks")
                    .arg("phase", format_clock(phase_elapsed))
                    .arg("total", format_clock(run_elapsed)),
            ),
            (_, None) => locale
                .render(&UiMessage::new("tui.phase_total").arg("total", format_clock(run_elapsed))),
        }
    }
}

#[cfg(test)]
pub(super) fn status_suffix_segments(
    config: &ModelConfig,
    balance: &Option<String>,
    route_usage: Option<&Usage>,
    last_turn_usage: Option<&Usage>,
) -> Vec<String> {
    status_suffix_segments_localized(
        config,
        balance,
        route_usage,
        last_turn_usage,
        LocaleContext::default(),
    )
}
#[cfg(test)]
#[allow(dead_code)] // 见 HeaderModel。
pub(super) fn compose_header_rest(header: &HeaderModel<'_>, width: usize) -> Vec<Span<'static>> {
    compose_header_rest_localized(header, width, LocaleContext::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_tab_key_matches_the_status_line_catalog() {
        assert_eq!(
            Phase::WaitingFirstToken.tab_key(),
            "tui.waiting_first_token"
        );
        assert_eq!(Phase::Thinking.tab_key(), "tui.thinking_536");
        assert_eq!(Phase::Responding.tab_key(), "tui.responding");
        assert_eq!(Phase::ExecutingTools.tab_key(), "tui.executing_tools");
    }

    #[test]
    fn phase_tracker_uses_plain_language_and_enforces_minimum_display_dwell() {
        use clat_core::client_ports::presentation::{Locale, LocaleContext};

        let locale = LocaleContext::new(Locale::Simplified);
        let t0 = Instant::now();
        let mut tracker = PhaseTracker::default();
        tracker.model_requested();
        tracker.tool_requested("exec_command");
        assert_eq!(tracker.phase, Some(Phase::ExecutingTools));
        assert_eq!(tracker.active_category, Some(ToolActivityCategory::Command));
        assert_eq!(tracker.step_count, 1);

        // 首次展示立即呈现纯“人话”，不含原始工具名或命令行碎片。
        let first = tracker.resolve_label(t0, false, locale);
        assert_eq!(first, "正在运行终端命令");
        assert!(!first.contains("exec_command"));

        // 100ms 后快速切到下一轮思考：在 1.2s 最小停留期内保持原展示不鬼闪。
        tracker.model_requested();
        tracker.advance(Phase::Thinking);
        let held = tracker.resolve_label(t0 + Duration::from_millis(100), false, locale);
        assert_eq!(
            held, "正在运行终端命令",
            "status must hold for at least 1.2s to avoid sub-second ghost flicker"
        );

        // 取消态属于紧急反馈，立即穿透最小停留时间；退出取消态后也不得残留旧“取消中”文案。
        let cancelled = tracker.resolve_label(t0 + Duration::from_millis(150), true, locale);
        assert_eq!(cancelled, locale.text("tui.cancelling"));
        let resumed = tracker.resolve_label(t0 + Duration::from_millis(200), false, locale);
        assert_eq!(resumed, "已执行命令，正在思考下一步");

        // 组合两类操作后超过 1.2s 平滑切换到自然连接短语。
        tracker.tool_requested("read_file");
        tracker.model_requested();
        tracker.advance(Phase::Thinking);
        let combined = tracker.resolve_label(t0 + Duration::from_millis(1600), false, locale);
        assert_eq!(combined, "已执行命令并读取文件，正在思考下一步");

        tracker.finish();
        assert_eq!(tracker.active_category, None);
        assert!(tracker.recent_categories.is_empty());
        assert_eq!(tracker.step_count, 0);
    }
}
