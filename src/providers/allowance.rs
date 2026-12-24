//! Typed monitor data; legacy labels are a projection, never the parsing source.
use super::*;
use crate::ModelConfig;
use serde::Serialize;
#[derive(Clone, Debug, Default, Serialize)]
pub struct ProviderAllowance {
    pub status: String,
    pub updated_at: Option<u64>,
    pub items: Vec<AllowanceItem>,
    /// QUOTA-2：`needs_auth` 时标识授权通道（"qianwen"/"tencent"）——
    /// 前端据此决定点击动作（浏览器设备码 / 密钥输入框）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, Serialize)]
pub struct AllowanceItem {
    pub kind: String,
    pub value: String,
    pub unit: Option<String>,
    /// Provider-reported reset instant, Unix milliseconds. Never inferred from polling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_hours: Option<u64>,
}
impl ProviderAllowance {
    pub(crate) fn state(status: &str) -> Self {
        Self {
            status: status.into(),
            ..Self::default()
        }
    }
    pub(crate) fn legacy(&self) -> Option<String> {
        self.items.first().map(|item| {
            if item.unit.as_deref() == Some("%") {
                format!(
                    "{}%",
                    item.value.parse::<f64>().unwrap_or(0.0).round() as u64
                )
            } else {
                item.value.clone()
            }
        })
    }
}
pub(crate) fn direct_allowance_provider_for_endpoint(endpoint: &str) -> Option<&'static str> {
    let url = url::Url::parse(endpoint).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    match url.host_str()? {
        "api.deepseek.com" => Some("deepseek"),
        "open.bigmodel.cn" | "api.z.ai" => Some("glm"),
        "api.kimi.com" if path == "/coding/v1" => Some("kimi"),
        "api.minimax.cn" | "api.minimax.io" | "api.minimaxi.com" if path == "/v1" => {
            Some("minimax")
        }
        "opencode.ai" if path.starts_with("/inference/go/") => Some("opencode"),
        _ => None,
    }
}

pub(crate) fn direct_allowance_provider(config: &ModelConfig) -> Option<&'static str> {
    direct_allowance_provider_for_endpoint(&config.endpoint)
}

pub(crate) fn goal_direct_allowance_provider(config: &ModelConfig) -> Option<&'static str> {
    if !config.auth_header.eq_ignore_ascii_case("Authorization")
        || config.auth_prefix != "Bearer "
        || config.extra_headers.as_object().is_some_and(|headers| {
            headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("authorization"))
        })
    {
        return None;
    }
    direct_allowance_provider(config)
}

pub(crate) fn fetch_provider_allowance(config: &ModelConfig, key: &str) -> ProviderAllowance {
    let Some(kind) = direct_allowance_provider(config) else {
        return ProviderAllowance::state("unsupported");
    };
    let endpoint = config.endpoint.trim_end_matches('/');
    let (url, bearer) = match kind {
        "deepseek" => ("https://api.deepseek.com/user/balance".into(), true),
        "glm" => {
            let Some(domain) = endpoint_domain(endpoint) else {
                return ProviderAllowance::state("failed");
            };
            (format!("{domain}/api/monitor/usage/quota/limit"), false)
        }
        "kimi" => (format!("{endpoint}/usages"), true),
        // M Plan FAQ 方式三（Bearer 订阅 Key；www 与 api 主机同路径同答）。
        "minimax" => (format!("{endpoint}/token_plan/remains"), true),
        "opencode" => (
            format!("{}/usage", endpoint.trim_end_matches("/chat/completions")),
            true,
        ),
        _ => unreachable!("known direct allowance provider"),
    };
    let user_agent = config
        .extra_headers
        .get("User-Agent")
        .and_then(Value::as_str);
    read_allowance_samples(|| {
        let started = allowance_now();
        let body = fetch_allowance_body(&url, key, bearer, user_agent)?;
        parse_allowance_sample(kind, &body, started, allowance_now())
    })
    .unwrap_or_else(|| ProviderAllowance {
        updated_at: allowance_now(),
        ..ProviderAllowance::state("failed")
    })
}

fn allowance_now() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
}

struct AllowanceSample {
    value: ProviderAllowance,
    provisional_reset: Option<u64>,
}

fn parse_allowance_sample(
    kind: &str,
    body: &Value,
    started_at: Option<u64>,
    observed_at: Option<u64>,
) -> Option<AllowanceSample> {
    let mut value = parse_allowance(kind, body, observed_at)?;
    value.updated_at = observed_at;
    let provisional_reset = (kind == "opencode")
        .then(|| opencode_provisional_reset(&body["usage"]["rolling"], started_at, observed_at))
        .flatten();
    Some(AllowanceSample {
        value,
        provisional_reset,
    })
}

fn opencode_provisional_reset(
    rolling: &Value,
    started_at: Option<u64>,
    observed_at: Option<u64>,
) -> Option<u64> {
    const FIVE_HOURS_MS: u64 = 5 * 60 * 60 * 1000;
    const CLOCK_SKEW_MS: u64 = 1_000;
    if rolling["status"] != "ok" || numeric(&rolling["percent"]) != Some(0.0) {
        return None;
    }
    let reset = allowance_reset_millis(rolling.get("resetsAt"))?;
    let implied_start = reset.checked_sub(FIVE_HOURS_MS)?;
    let earliest = started_at?.saturating_sub(CLOCK_SKEW_MS);
    let latest = observed_at?.saturating_add(CLOCK_SKEW_MS);
    (earliest..=latest)
        .contains(&implied_start)
        .then_some(reset)
}

fn read_allowance_samples(
    mut read: impl FnMut() -> Option<AllowanceSample>,
) -> Option<ProviderAllowance> {
    let first = read()?;
    let Some(previous_reset) = first.provisional_reset else {
        return Some(first.value);
    };
    // OpenCode Go returns now + 5h before the window starts. Its whole-number
    // percentage can also round a small active window's usage to zero, so
    // confirm that a fresh read advances the provisional timestamp.
    let mut second = read()?;
    if second
        .provisional_reset
        .is_some_and(|reset| reset > previous_reset)
        && let Some(rolling) = second
            .value
            .items
            .iter_mut()
            .find(|item| item.window_hours == Some(5))
    {
        rolling.reset_at = None;
    }
    Some(second.value)
}

fn fetch_allowance_body(url: &str, key: &str, bearer: bool, ua: Option<&str>) -> Option<Value> {
    let agent = monitor_agent(MONITOR_HTTP_TIMEOUT);
    let auth = if bearer {
        format!("Bearer {key}")
    } else {
        key.into()
    };
    let mut request = agent
        .get(url)
        .header("Authorization", auth)
        .header("Accept-Language", "en-US,en");
    if let Some(ua) = ua {
        request = request.header("User-Agent", ua);
    }
    let mut response = request.call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    serde_json::from_str(&read_monitor_body_capped(response.body_mut().as_reader())?).ok()
}
fn numeric(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|v| v.is_finite())
}

/// Quota percentages keep at most two decimal places. Further digits are
/// binary residue from `100 - used`, not a quantity the provider reported.
pub fn format_quota_percent(value: f64) -> String {
    let rounded = if value.is_finite() {
        (value * 100.0).round() / 100.0
    } else {
        0.0
    };
    let text = format!("{rounded:.2}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" {
        "0".into()
    } else {
        trimmed.to_owned()
    }
}
fn glm_allowance_items(body: &Value) -> Option<Vec<AllowanceItem>> {
    let items = body["data"]["limits"]
        .as_array()?
        .iter()
        .filter(|row| row["type"] == "TOKENS_LIMIT")
        .filter_map(|row| {
            let remaining = (100.0 - numeric(&row["percentage"])?).clamp(0.0, 100.0);
            let count = row["number"].as_u64();
            let window_hours = match row["unit"].as_u64() {
                Some(3) => count,
                Some(6) => count.and_then(|n| n.checked_mul(168)),
                _ => None,
            }
            .filter(|hours| *hours > 0);
            Some(AllowanceItem {
                kind: "quota".into(),
                value: format_quota_percent(remaining),
                unit: Some("%".into()),
                reset_at: row["nextResetTime"]
                    .as_u64()
                    .filter(|time| *time > 0 && *time <= 8_640_000_000_000_000),
                window_hours,
            })
        })
        .collect::<Vec<_>>();
    (!items.is_empty()).then_some(items)
}
/// OC-Go：OpenCode 网关 `GET /v1/usage` 的三窗额度。响应形如
/// `{"code":200,"usage":{"rolling":{…},"weekly":{…},"monthly":{…}}}`；
/// 每窗 `percent` 是**已用**百分比（剩余 = 100 − percent），
/// `resetsAt` 可能是 ISO 字符串或 epoch 毫秒（两端都试），缺失时省略
/// （不发明）。窗口 → window_hours：rolling(5h)→5、weekly→168、
/// monthly→720（官方文档口径）。
fn opencode_allowance_items(body: &Value) -> Option<Vec<AllowanceItem>> {
    let usage = body.get("usage")?;
    let items = [("rolling", 5u64), ("weekly", 168), ("monthly", 720)]
        .into_iter()
        .filter_map(|(window, hours)| {
            let row = usage.get(window)?;
            let remaining = (100.0 - numeric(&row["percent"])?).clamp(0.0, 100.0);
            Some(AllowanceItem {
                kind: "quota".into(),
                value: format_quota_percent(remaining),
                unit: Some("%".into()),
                reset_at: allowance_reset_millis(row.get("resetsAt")),
                window_hours: Some(hours),
            })
        })
        .collect::<Vec<_>>();
    (!items.is_empty()).then_some(items)
}

/// Kimi Coding `GET /coding/v1/usages` 全窗口展示（负责人裁定
/// 2026-11-21；同日 live 抓取）：顶层 `usages` 对象每窗一条
/// `{used_ratio, reset_time}`——used_ratio 是已用比例（剩余 =
/// 100 − used×100），窗口由键名定（`limit_5h`→5、`limit_week*`→168、
/// `limit_month*`→720；月为名义窗长，实际重置以 reset_time 为准）。
/// 厂商当前不返回周窗口，日后出现即自动展示（不发明）。`usages`
/// 缺失或无已知窗口时回落旧形状：`limits[].detail` 绝对值（窗口按
/// `window.duration/timeUnit` 换算小时）+ 顶层 `usage` 周窗口
/// （168h，cc-switch 语义）。两形状同存时取 usages——同一 5h 窗
/// 不重复展示；月窗只读 total（code 口径按负责人 2026-11-21 裁定
/// 忽略），同窗口意外多口径由 `keep_tightest_per_window` 兜底合并。
fn kimi_allowance_items(body: &Value) -> Option<Vec<AllowanceItem>> {
    if let Some(usages) = body["usages"].as_object() {
        let mut items = usages
            .iter()
            .filter_map(|(key, row)| {
                let hours = kimi_usage_window_hours(key)?;
                let used = numeric(row.get("used_ratio")?)?;
                Some(AllowanceItem {
                    kind: "quota".into(),
                    value: format_quota_percent((100.0 - used * 100.0).clamp(0.0, 100.0)),
                    unit: Some("%".into()),
                    reset_at: allowance_reset_millis(row.get("reset_time")),
                    window_hours: Some(hours),
                })
            })
            .collect::<Vec<_>>();
        if !items.is_empty() {
            keep_tightest_per_window(&mut items);
            return Some(items);
        }
    }
    kimi_legacy_allowance_items(body)
}

/// 同一窗口的多条计量口径合并为一条，取剩余百分比更紧（更小）的
/// ——与 Web rail 图标"同窗口多值取更紧"的 2026-11-19 负责人裁定
/// 同语义。负责人 2026-11-21 口径：有多少种窗口就显示多少条，不
/// 凑数也不重复；月窗 code 口径已按同日裁定忽略（只读 total），
/// 此处仅作厂商日后新增同窗口口径的兑底（修复背景：月窗
/// total/code 两口径曾同现两条"每月额度"）。
fn keep_tightest_per_window(items: &mut Vec<AllowanceItem>) {
    let mut kept: Vec<AllowanceItem> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        match kept
            .iter_mut()
            .find(|existing| existing.window_hours == item.window_hours)
        {
            Some(existing) => {
                let existing_remaining = existing.value.parse::<f64>().unwrap_or(f64::INFINITY);
                let item_remaining = item.value.parse::<f64>().unwrap_or(f64::INFINITY);
                if item_remaining < existing_remaining {
                    *existing = item;
                }
            }
            None => kept.push(item),
        }
    }
    *items = kept;
}

/// `usages` 键名 → 窗口小时：`limit_<n>h`→n、week 族→168、month 族→720；
/// 不认识的键丢弃（不发明窗口语义）。`limit_month_code` 按负责人
/// 2026-11-21 裁定显式忽略（code 口径不用，月窗只读 total）。
fn kimi_usage_window_hours(key: &str) -> Option<u64> {
    if key == "limit_month_code" {
        return None;
    }
    let name = key.strip_prefix("limit_")?;
    if let Some(hours) = name.strip_suffix('h') {
        return hours.parse::<u64>().ok().filter(|h| *h > 0);
    }
    if name == "week" || name.starts_with("week_") {
        return Some(168);
    }
    if name == "month" || name.starts_with("month_") {
        return Some(720);
    }
    None
}

/// 旧形状 `limits[]` 行的窗口描述符 → 小时（300 分钟 → 5 小时）。
fn kimi_limit_window_hours(window: &Value) -> Option<u64> {
    let duration = window.get("duration")?.as_u64()?;
    let hours = match window.get("timeUnit")?.as_str()? {
        "TIME_UNIT_MINUTE" => duration.checked_div(60),
        "TIME_UNIT_HOUR" => Some(duration),
        "TIME_UNIT_DAY" => duration.checked_mul(24),
        _ => None,
    };
    hours.filter(|h| *h > 0)
}

/// 旧形状回落：`limits[].detail.{limit,remaining}` 绝对值 → 剩余百分比，
/// 顶层 `usage.{limit,remaining}` 是周窗口（168h）。重置时间缺失即省略。
fn kimi_legacy_allowance_items(body: &Value) -> Option<Vec<AllowanceItem>> {
    let mut items = Vec::new();
    if let Some(row) = body["limits"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row.get("detail").is_some()))
    {
        let detail = row.get("detail")?;
        let total = numeric(detail.get("limit")?)?;
        if total <= 0.0 {
            return None;
        }
        let remaining = numeric(detail.get("remaining")?)?;
        items.push(AllowanceItem {
            kind: "quota".into(),
            value: format_quota_percent((remaining / total * 100.0).clamp(0.0, 100.0)),
            unit: Some("%".into()),
            reset_at: allowance_reset_millis(detail.get("resetTime")),
            window_hours: row.get("window").and_then(kimi_limit_window_hours),
        });
    }
    if let Some(item) = body.get("usage").and_then(|row| {
        let total = numeric(row.get("limit")?)?;
        if total <= 0.0 {
            return None;
        }
        let remaining = numeric(row.get("remaining")?)?;
        Some(AllowanceItem {
            kind: "quota".into(),
            value: format_quota_percent((remaining / total * 100.0).clamp(0.0, 100.0)),
            unit: Some("%".into()),
            reset_at: None,
            window_hours: Some(168),
        })
    }) {
        items.push(item);
    }
    (!items.is_empty()).then_some(items)
}

/// MiniMax（M Plan / Token Plan）`GET /v1/token_plan/remains`（M Plan FAQ
/// 方式三，Bearer 订阅 Key）：顶层 `model_remains[]` 每类目一行
/// （M Plan 为 `general` 等类目，旧 Token Plan 为模型族名），每行两窗：
/// `current_interval_*`（5 小时）与 `current_weekly_*`（周，168h）。
/// 读取口径随官方 CLI（MiniMax-AI/cli `resolveQuotaCounts`/quota-table）：
/// `*_remaining_percent` 是剩余百分比（在场即权威直读）；缺失时
/// `*_usage_count` 按旧语义=剩余次数（官方 CLI 无百分比时的默认读法，
/// 新响应的已用语义由百分比场消歧，在场时本就不走此分支）。
/// `*_status`：3=无限量（该类目不受此窗限制，跳过）、2=耗尽（剩余 0）。
/// 周窗 `weekly_boost_permille` 为加成系数（1500=1.5×，官方展示口径
/// base×permille/1000），保守封顶 100。重置时刻优先绝对 `end_time`/
/// `weekly_end_time`（epoch 毫秒，官方类型必填），缺失时观测时刻 +
/// `remains_time`（距窗末毫秒）。计数都是 0、剩余仍是 100%、剩余时长
/// 仍是整窗时，窗还没打开：服务端把起止时刻写成「这次查询 + 整窗」，
/// 每次刷新都重新滑动，不能当成已启动的倒计时。打开后计数可以一直
/// 是 0，剩余百分比和剩余时长才是实值，倒计时照常保留。类目间同窗
/// 取更紧（`general` 与 `video` 的周窗合并，keep_tightest_per_window）。
fn minimax_allowance_items(body: &Value, observed_at: Option<u64>) -> Option<Vec<AllowanceItem>> {
    let rows = body["model_remains"].as_array()?;
    let mut items = Vec::new();
    for row in rows {
        for fields in [MINIMAX_INTERVAL_WINDOW, MINIMAX_WEEKLY_WINDOW] {
            if let Some(item) = minimax_window_item(row, &fields, observed_at) {
                items.push(item);
            }
        }
    }
    keep_tightest_per_window(&mut items);
    (!items.is_empty()).then_some(items)
}

/// 一窗的字段名（5 小时 `current_interval_*` 与周 `current_weekly_*`）。
struct MinimaxWindowFields {
    hours: u64,
    total: &'static str,
    reported: &'static str,
    percent: &'static str,
    status: &'static str,
    ends: &'static str,
    remains: &'static str,
}

const MINIMAX_INTERVAL_WINDOW: MinimaxWindowFields = MinimaxWindowFields {
    hours: 5,
    total: "current_interval_total_count",
    reported: "current_interval_usage_count",
    percent: "current_interval_remaining_percent",
    status: "current_interval_status",
    ends: "end_time",
    remains: "remains_time",
};
const MINIMAX_WEEKLY_WINDOW: MinimaxWindowFields = MinimaxWindowFields {
    hours: 168,
    total: "current_weekly_total_count",
    reported: "current_weekly_usage_count",
    percent: "current_weekly_remaining_percent",
    status: "current_weekly_status",
    ends: "weekly_end_time",
    remains: "weekly_remains_time",
};

fn minimax_counts_are_zero(row: &Value, fields: &MinimaxWindowFields) -> bool {
    let count = |name: &str| row.get(name).and_then(numeric).unwrap_or(0.0);
    count(fields.total) == 0.0 && count(fields.reported) == 0.0
}

/// 未打开的占位窗：计数是 0、剩余仍是 100%，并且剩余时长还是整窗
/// （实测只比 5 小时 / 7 天少几毫秒，每次查询都整段滑动）。
/// 打开之后计数可以一直是 0，剩余百分比和剩余时长才会往下走。
fn minimax_unopened_placeholder(
    row: &Value,
    fields: &MinimaxWindowFields,
    observed_at: Option<u64>,
) -> bool {
    if !minimax_counts_are_zero(row, fields) {
        return false;
    }
    if row
        .get(fields.percent)
        .and_then(numeric)
        .is_some_and(|percent| percent < 100.0)
    {
        return false;
    }
    let full_ms = fields.hours.saturating_mul(3_600_000);
    let near_full =
        |span: u64| span <= full_ms.saturating_add(5_000) && span.saturating_add(5_000) >= full_ms;
    if let Some(span) = row.get(fields.remains).and_then(Value::as_u64) {
        return near_full(span);
    }
    match (allowance_reset_millis(row.get(fields.ends)), observed_at) {
        (Some(end), Some(observed)) if end > observed => near_full(end - observed),
        _ => false,
    }
}

fn minimax_window_item(
    row: &Value,
    fields: &MinimaxWindowFields,
    observed_at: Option<u64>,
) -> Option<AllowanceItem> {
    // 无限窗（status 3）：该类目不受此窗限制，无剩余百分比可言。
    if row.get(fields.status).and_then(Value::as_i64) == Some(3) {
        return None;
    }
    let exhausted = row.get(fields.status).and_then(Value::as_i64) == Some(2);
    let mut remaining = if exhausted {
        Some(0.0)
    } else {
        row.get(fields.percent).and_then(numeric).or_else(|| {
            let total = numeric(row.get(fields.total)?)?;
            let reported = numeric(row.get(fields.reported)?)?;
            (total > 0.0 && (0.0..=total).contains(&reported)).then(|| reported / total * 100.0)
        })
    }?;
    if fields.hours == 168
        && let Some(permille) = row
            .get("weekly_boost_permille")
            .and_then(numeric)
            .filter(|p| *p > 0.0)
    {
        remaining *= permille / 1000.0;
    }
    // 只有整窗占位才丢掉重置时刻。打开后计数仍可能是 0，
    // 倒计时要留着。耗尽窗（status 2）同样保留重置时刻。
    let reset_at = if !exhausted && minimax_unopened_placeholder(row, fields, observed_at) {
        None
    } else {
        allowance_reset_millis(row.get(fields.ends)).or_else(|| {
            let remains_ms = row.get(fields.remains)?.as_u64().filter(|ms| *ms > 0)?;
            observed_at
                .and_then(|observed| observed.checked_add(remains_ms))
                .filter(|reset| (0..=8_640_000_000_000_000).contains(reset))
        })
    };
    Some(AllowanceItem {
        kind: "quota".into(),
        value: format_quota_percent(remaining.clamp(0.0, 100.0)),
        unit: Some("%".into()),
        reset_at,
        window_hours: Some(fields.hours),
    })
}

/// `resetsAt`/`reset_time` 的两种钉值形状：数字（epoch 毫秒）或字符串
/// （ISO 时间或 epoch 毫秒文本）。与 glm 相同的合理上界过滤；
/// opencode/kimi 共用。
fn allowance_reset_millis(value: Option<&Value>) -> Option<u64> {
    let valid = |millis: u64| (millis > 0 && millis <= 8_640_000_000_000_000).then_some(millis);
    match value? {
        Value::Number(number) => number.as_u64().and_then(valid),
        Value::String(text) => text.parse::<u64>().ok().and_then(valid).or_else(|| {
            text.parse::<jiff::Timestamp>()
                .ok()
                .and_then(|time| u64::try_from(time.as_millisecond()).ok())
                .and_then(valid)
        }),
        _ => None,
    }
}

fn parse_allowance(
    kind: &str,
    body: &Value,
    observed_at: Option<u64>,
) -> Option<ProviderAllowance> {
    let mut items = Vec::new();
    match kind {
        "deepseek" => {
            for row in body["balance_infos"].as_array()? {
                let value = row["total_balance"].as_str()?;
                numeric(&row["total_balance"])?;
                items.push(AllowanceItem {
                    kind: "money".into(),
                    value: value.into(),
                    unit: row["currency"].as_str().map(str::to_owned),
                    ..Default::default()
                });
            }
        }
        "glm" => items.extend(glm_allowance_items(body)?),
        "opencode" => items.extend(opencode_allowance_items(body)?),
        "kimi" => items.extend(kimi_allowance_items(body)?),
        "minimax" => items.extend(minimax_allowance_items(body, observed_at)?),
        _ => return None,
    }
    if items.is_empty() {
        return None;
    }
    Some(ProviderAllowance {
        status: "available".into(),
        items,
        updated_at: None,
        auth: None,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_percent_stops_at_two_decimal_places() {
        let residue = 100.0 - 0.8677 * 100.0;
        assert_eq!(residue.to_string(), "13.230000000000004");
        assert_eq!(format_quota_percent(residue), "13.23");
        assert_eq!(format_quota_percent(99.0), "99");
        assert_eq!(format_quota_percent(100.0), "100");
        assert_eq!(format_quota_percent(13.6), "13.6");
        assert_eq!(format_quota_percent(92.4), "92.4");
        assert_eq!(format_quota_percent(0.004), "0");
        let kimi = parse_allowance(
            "kimi",
            &serde_json::json!({"usages":{"limit_5h":{"used_ratio":0.8677}}}),
            None,
        )
        .unwrap();
        assert_eq!(kimi.items[0].value, "13.23");
    }

    fn opencode_rolling_sample(start: u64, reset: u64, spent: u64) -> AllowanceSample {
        let body = serde_json::json!({"usage": {
            "rolling": {"status": "ok", "percent": spent, "resetsAt": reset},
            "weekly": {"status": "ok", "percent": 1, "resetsAt": 1_796_000_000_000_u64}
        }});
        parse_allowance_sample("opencode", &body, Some(start), Some(start + 660)).unwrap()
    }

    #[test]
    fn opencode_allowance_moving_placeholder_allows_automatic_activation() {
        use crate::activation::{FiveHourWindowState, policy::classify_five_hour_window};

        let start = 1_795_936_000_000;
        let reset = start + 18_000_600;
        let mut reads = [
            opencode_rolling_sample(start, reset, 0),
            opencode_rolling_sample(start + 660, reset + 660, 0),
        ]
        .into_iter();
        let allowance = read_allowance_samples(|| reads.next()).unwrap();
        assert!(reads.next().is_none());
        assert_eq!(allowance.items[0].reset_at, None);
        assert_eq!(allowance.items[1].reset_at, Some(1_796_000_000_000));
        assert_eq!(
            classify_five_hour_window(&allowance, start + 1_320),
            FiveHourWindowState::Idle
        );
    }

    #[test]
    fn opencode_allowance_keeps_a_fixed_rolling_reset_at_zero_rounded_usage() {
        let start = 1_795_936_000_000;
        let reset = start + 18_000_100;
        let mut reads = [
            opencode_rolling_sample(start, reset, 0),
            opencode_rolling_sample(start + 700, reset, 0),
        ]
        .into_iter();
        let allowance = read_allowance_samples(|| reads.next()).unwrap();
        assert_eq!(allowance.items[0].value, "100");
        assert_eq!(allowance.items[0].reset_at, Some(reset));
    }

    #[test]
    fn opencode_allowance_needs_no_confirmation_when_usage_is_positive() {
        let start = 1_795_936_000_000;
        let reset = start + 18_000_600;
        let mut read = Some(opencode_rolling_sample(start, reset, 1));
        let allowance = read_allowance_samples(|| read.take()).unwrap();
        assert_eq!(allowance.items[0].value, "99");
        assert_eq!(allowance.items[0].reset_at, Some(reset));
    }

    /// OC-Go：三窗完整（ISO 与 epoch 毫秒两种 resetsAt 形状）、剩余
    /// 百分比换算（percent 是已用）、window_hours 口径。
    #[test]
    fn opencode_allowance_maps_three_windows_with_remaining_percent() {
        let body = serde_json::json!({"code":200,"usage":{
            "rolling":{"status":"ok","percent":35.2,"resetsAt":"2026-11-18T12:00:00Z"},
            "weekly":{"status":"ok","percent":50,"resetsAt":1793600000000u64},
            "monthly":{"status":"ok","percent":99.9,"resetsAt":"1793600100000"}
        }});
        let value = parse_allowance("opencode", &body, None).unwrap();
        assert_eq!(value.status, "available");
        assert_eq!(value.items.len(), 3);
        assert_eq!(value.items[0].kind, "quota");
        // percent 是已用：35.2 已用 → 64.8 剩余。
        assert_eq!(value.items[0].value, "64.8");
        assert_eq!(value.items[0].unit.as_deref(), Some("%"));
        assert_eq!(value.items[0].window_hours, Some(5));
        assert_eq!(value.items[0].reset_at, Some(1_795_003_200_000));
        assert_eq!(value.items[1].value, "50");
        assert_eq!(value.items[1].window_hours, Some(168));
        assert_eq!(value.items[1].reset_at, Some(1_793_600_000_000));
        assert_eq!(value.items[2].window_hours, Some(720));
        // epoch 毫秒的字符串形状同样解析。
        assert_eq!(value.items[2].reset_at, Some(1_793_600_100_000));
    }

    /// OC-Go：resetsAt 缺失 → 省略（不发明）；缺整个 usage → fail
    /// closed；percent 100（耗尽）→ 剩余 0。
    #[test]
    fn opencode_allowance_omits_missing_resets_and_reports_exhaustion() {
        let body = serde_json::json!({"usage":{
            "rolling":{"status":"ok","percent":100.0},
            "weekly":{"status":"ok","percent":100}
        }});
        let value = parse_allowance("opencode", &body, None).unwrap();
        assert_eq!(value.items.len(), 2);
        assert_eq!(value.items[0].value, "0");
        assert!(
            value.items[0].reset_at.is_none(),
            "missing resetsAt stays absent"
        );
        assert_eq!(value.items[0].window_hours, Some(5));
        let wire = serde_json::to_value(&value).unwrap();
        assert!(wire["items"][0].get("reset_at").is_none());
        // 单独一个窗口也成立；完全没有窗口 → None（failed）。
        assert!(
            parse_allowance(
                "opencode",
                &serde_json::json!({"usage":{"monthly":{"percent":10}}}),
                None
            )
            .unwrap()
            .items
            .len()
                == 1
        );
        assert!(parse_allowance("opencode", &serde_json::json!({"code":200}), None).is_none());
    }

    #[test]
    fn allowance_preserves_matching_window_resets_without_inventing_missing_metadata() {
        let body = serde_json::json!({"data":{"limits":[
            {"type":"TOKENS_LIMIT","percentage":40,"unit":3,"number":5,"nextResetTime":1793600000000u64},
            {"type":"TOKENS_LIMIT","percentage":"90","unit":6,"number":1},
            {"type":"TIME_LIMIT","percentage":99,"nextResetTime":1793601000000u64}
        ]}});
        let value = parse_allowance("glm", &body, None).unwrap();
        assert_eq!(value.items.len(), 2);
        assert_eq!(value.items[0].value, "60");
        assert_eq!(value.items[0].reset_at, Some(1793600000000));
        assert_eq!(value.items[0].window_hours, Some(5));
        assert_eq!(value.items[1].window_hours, Some(168));
        let wire = serde_json::to_value(&value).unwrap();
        assert!(wire["items"][1].get("reset_at").is_none());
        assert!(value.updated_at.is_none());
        let legacy = parse_allowance("glm", &serde_json::json!({"data":{"limits":[{"type":"TOKENS_LIMIT","percentage":100,"nextResetTime":-1}]}}), None).unwrap();
        assert_eq!(legacy.items[0].value, "0");
        assert!(legacy.items[0].reset_at.is_none());
        assert!(legacy.items[0].window_hours.is_none());
    }
    #[test]
    fn kimi_reset_is_optional_and_does_not_change_remaining_percentage() {
        let data = |time| serde_json::json!({"limits":[{"detail":{"limit":200,"remaining":130,"resetTime":time}}]});
        let value = parse_allowance("kimi", &data("2026-08-20T00:00:00Z"), None).unwrap();
        assert_eq!(value.items[0].value, "65");
        assert_eq!(value.items[0].reset_at, Some(1787184000000));
        assert!(
            parse_allowance("kimi", &data("invalid"), None)
                .unwrap()
                .items[0]
                .reset_at
                .is_none()
        );
    }
    /// 2026-11-21 live /usages 形状：`usages` 携带全部窗口，月窗只读
    /// total（code 口径按负责人 2026-11-21 裁定忽略，即使比 total
    /// 更紧也不采用）；厂商当前不返回周窗口——日后出现即自动展示；
    /// 不认识的键丢弃；usages 在场时 limits[] 不参与。预修复（code
    /// 参与同窗口取更紧）上本测试红。
    #[test]
    fn kimi_allowance_reports_every_window_from_usages() {
        let body = serde_json::json!({
            "limits": [{"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                        "detail": {"limit": "100", "remaining": "100",
                                   "resetTime": "2026-11-21T06:46:26.241719Z"}}],
            "usages": {
                "limit_5h": {"used_ratio": 0.0625, "reset_time": "2026-11-21T06:46:26Z"},
                "limit_month_total": {"used_ratio": 0.25, "reset_time": "2026-12-22T00:00:00Z"},
                "limit_month_code": {"used_ratio": 0.5, "reset_time": 1797897600000u64},
                "limit_mystery": {"used_ratio": 0.5}
            }
        });
        let value = parse_allowance("kimi", &body, None).unwrap();
        // 有多少种窗口显示多少条：5h + 月 = 2 条；月窗只读 total
        // （剩 75），code（剩 50，更紧）被忽略不参与。
        assert_eq!(value.items.len(), 2);
        let five_hour = value
            .items
            .iter()
            .find(|item| item.window_hours == Some(5))
            .expect("5h window");
        assert_eq!(five_hour.value, "93.75");
        assert_eq!(five_hour.reset_at, Some(1795243586000));
        let monthly: Vec<_> = value
            .items
            .iter()
            .filter(|item| item.window_hours == Some(720))
            .collect();
        assert_eq!(monthly.len(), 1);
        assert_eq!(monthly[0].value, "75");
        assert_eq!(monthly[0].reset_at, Some(1797897600000));
    }

    /// 旧形状回落：limits[] 绝对值 + 窗口描述符换算小时；顶层 usage
    /// 周窗口（168h）参与展示；usages 为空对象时同样回落。
    #[test]
    fn kimi_allowance_falls_back_to_limits_and_weekly_usage() {
        let body = serde_json::json!({
            "limits": [{"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                        "detail": {"limit": 200, "remaining": 130}}],
            "usage": {"limit": 5000, "remaining": 4200}
        });
        let value = parse_allowance("kimi", &body, None).unwrap();
        assert_eq!(value.items.len(), 2);
        assert_eq!(value.items[0].value, "65");
        assert_eq!(value.items[0].window_hours, Some(5));
        assert_eq!(value.items[1].value, "84");
        assert_eq!(value.items[1].window_hours, Some(168));
        let empty_usages = serde_json::json!({
            "usages": {},
            "limits": [{"detail": {"limit": 10, "remaining": 5}}]
        });
        let fallback = parse_allowance("kimi", &empty_usages, None).unwrap();
        assert_eq!(fallback.items.len(), 1);
        assert_eq!(fallback.items[0].value, "50");
    }

    #[test]
    fn allowance_keeps_zero_currency_and_quota_units_without_reading_labels() {
        let value = parse_allowance(
            "deepseek",
            &serde_json::json!({"balance_infos":[{"total_balance":"0.00","currency":"CNY"}]}),
            None,
        )
        .unwrap();
        assert_eq!(value.status, "available");
        assert_eq!(value.items[0].value, "0.00");
        assert_eq!(value.items[0].unit.as_deref(), Some("CNY"));
        assert!(
            parse_allowance("deepseek", &serde_json::json!({"balance_infos":[]}), None).is_none()
        );
        let quota = parse_allowance(
            "glm",
            &serde_json::json!({"data":{"limits":[{"type":"TOKENS_LIMIT","percentage":100}]}}),
            None,
        )
        .unwrap();
        assert_eq!(quota.items[0].value, "0");
        assert_eq!(quota.items[0].unit.as_deref(), Some("%"));
    }

    /// 官方 CLI fixture（MiniMax-AI/cli test/fixtures/quota-response.json）
    /// 的旧 Token Plan 形状：无 `*_remaining_percent` 时 `*_usage_count`
    /// 按官方 CLI 无百分比默认读法=剩余次数；total=0 且无百分比即无桶
    /// （跳过）；同类目多行同窗取更紧。
    #[test]
    fn minimax_allowance_reads_official_fixture_counts_as_remaining() {
        let body = serde_json::json!({"base_resp":{"status_code":0},"model_remains":[
            {"model_name":"MiniMax-M*","start_time":1776355200000u64,"end_time":1776373200000u64,
             "remains_time":7151954,
             "current_interval_total_count":1500,"current_interval_usage_count":228,
             "current_weekly_total_count":0,"current_weekly_usage_count":0,
             "weekly_start_time":1776009600000u64,"weekly_end_time":1776614400000u64,
             "weekly_remains_time":248351954},
            {"model_name":"speech-hd","start_time":1776355200000u64,"end_time":1776441600000u64,
             "remains_time":75551954,
             "current_interval_total_count":9000,"current_interval_usage_count":0,
             "current_weekly_total_count":63000,"current_weekly_usage_count":0,
             "weekly_start_time":1776009600000u64,"weekly_end_time":1776614400000u64,
             "weekly_remains_time":248351954}
        ]});
        let value = parse_allowance("minimax", &body, None).unwrap();
        // 5h 窗两行取更紧：speech-hd 0/9000 → 0%；周窗仅 speech-hd 有桶
        // （0/63000 → 0%）——官方 CLI 无百分比读法如实保留字段歧义。
        assert_eq!(value.items.len(), 2);
        let interval = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(5))
            .unwrap();
        assert_eq!(interval.value, "0");
        assert_eq!(interval.reset_at, Some(1776441600000));
        let weekly = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(168))
            .unwrap();
        assert_eq!(weekly.value, "0");
        assert_eq!(weekly.reset_at, Some(1776614400000));
    }

    /// M Plan 形状：`*_remaining_percent` 在场即权威直读（计数歧义不参
    /// 与）；status 3 的类目窗跳过（video 仅周窗）；周窗 boost_permille
    /// 按官方展示口径 base×permille/1000；status 2 → 剩余 0 且保留重置。
    #[test]
    fn minimax_allowance_prefers_remaining_percent_and_applies_weekly_boost() {
        let body = serde_json::json!({"base_resp":{"status_code":0},"model_remains":[
            {"model_name":"general",
             "current_interval_total_count":1500,"current_interval_usage_count":1425,
             "current_interval_remaining_percent":5,"current_interval_status":1,
             "end_time":1776373200000u64,"remains_time":7151954,
             "current_weekly_total_count":30000,"current_weekly_usage_count":7500,
             "current_weekly_remaining_percent":75,"current_weekly_status":1,
             "weekly_end_time":1776614400000u64,"weekly_remains_time":248351954,
             "weekly_boost_permille":1200},
            {"model_name":"video",
             "current_interval_total_count":0,"current_interval_usage_count":0,
             "current_interval_status":3,
             "current_weekly_total_count":500,"current_weekly_usage_count":200,
             "current_weekly_remaining_percent":60,"current_weekly_status":1,
             "weekly_end_time":1776614400000u64,"weekly_remains_time":248351954}
        ]});
        let value = parse_allowance("minimax", &body, None).unwrap();
        assert_eq!(value.items.len(), 2);
        let interval = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(5))
            .unwrap();
        // percent 权威：5% 剩余（计数 1425/1500 若当剩余会算出 95%）。
        assert_eq!(interval.value, "5");
        assert_eq!(interval.reset_at, Some(1776373200000));
        let weekly = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(168))
            .unwrap();
        // general 75×1.2=90 与 video 60 取更紧 → 60。
        assert_eq!(weekly.value, "60");
        assert_eq!(weekly.reset_at, Some(1776614400000));
    }

    /// status 2（耗尽）→ 剩余 0 且保留重置时刻；`base_resp` 登录失败
    /// 封套（HTTP 200 包 status_code 1004，实测 2026-12-04）没有
    /// `model_remains` → None（failed，fail closed）。
    #[test]
    fn minimax_allowance_reports_exhaustion_and_fails_closed_on_error_envelope() {
        let body = serde_json::json!({"model_remains":[
            {"model_name":"general",
             "current_interval_total_count":1500,"current_interval_usage_count":0,
             "current_interval_remaining_percent":0,"current_interval_status":2,
             "end_time":1776373200000u64,"remains_time":7151954,
             "current_weekly_total_count":30000,"current_weekly_usage_count":0,
             "current_weekly_remaining_percent":80,"current_weekly_status":1,
             "weekly_end_time":1776614400000u64,"weekly_remains_time":248351954}
        ]});
        let value = parse_allowance("minimax", &body, None).unwrap();
        let interval = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(5))
            .unwrap();
        assert_eq!(interval.value, "0");
        assert_eq!(interval.reset_at, Some(1776373200000));
        let weekly = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(168))
            .unwrap();
        assert_eq!(weekly.value, "80");
        let login_fail = serde_json::json!({"base_resp":{"status_code":1004,
            "status_msg":"login fail: Please carry the API secret key in the 'Authorization' field of the request header"}});
        assert!(parse_allowance("minimax", &login_fail, None).is_none());
    }

    /// 窗还没打开时，服务端把 `start_time` 写成本次查询时刻、
    /// `end_time` 写成整窗之后，计数保持 0。这不是已启动的倒计时，
    /// 不能带重置时刻，否则激活会把它当成进行中而跳过。
    #[test]
    fn minimax_unopened_window_does_not_publish_a_sliding_countdown() {
        let body = serde_json::json!({"model_remains":[{
            "model_name":"general",
            "start_time":1797556428597u64,
            "end_time":1797574428597u64,
            "remains_time":17999992u64,
            "current_interval_total_count":0,
            "current_interval_usage_count":0,
            "current_interval_status":1,
            "current_interval_remaining_percent":100,
            "current_weekly_total_count":0,
            "current_weekly_usage_count":0,
            "weekly_start_time":1797556428597u64,
            "weekly_end_time":1798161228597u64,
            "weekly_remains_time":604799992u64,
            "current_weekly_status":1,
            "current_weekly_remaining_percent":100
        }]});
        let value = parse_allowance("minimax", &body, Some(1797556428597)).unwrap();
        assert_eq!(value.items.len(), 2);
        for item in &value.items {
            assert_eq!(item.value, "100");
            assert!(
                item.reset_at.is_none(),
                "unopened {}h window published a countdown",
                item.window_hours.unwrap_or(0)
            );
        }
    }

    /// 窗打开后计数可以一直是 0，剩余百分比和 `end_time` 才是实值。
    /// 已经走了约 11 分钟的 5 小时 / 7 天窗必须保留倒计时。
    #[test]
    fn minimax_opened_window_keeps_countdown_when_counts_stay_zero() {
        let body = serde_json::json!({"model_remains":[{
            "model_name":"general",
            "start_time":1797557502260u64,
            "end_time":1797575502260u64,
            "remains_time":17325609u64,
            "current_interval_total_count":0,
            "current_interval_usage_count":0,
            "current_interval_status":1,
            "current_interval_remaining_percent":99,
            "current_weekly_total_count":0,
            "current_weekly_usage_count":0,
            "weekly_start_time":1797557502260u64,
            "weekly_end_time":1798162302260u64,
            "weekly_remains_time":604125609u64,
            "current_weekly_status":1,
            "current_weekly_remaining_percent":99
        }]});
        let value = parse_allowance("minimax", &body, Some(1797558176487)).unwrap();
        let interval = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(5))
            .unwrap();
        let weekly = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(168))
            .unwrap();
        assert_eq!(interval.value, "99");
        assert_eq!(interval.reset_at, Some(1797575502260));
        assert_eq!(weekly.value, "99");
        assert_eq!(weekly.reset_at, Some(1798162302260));
    }

    /// 刚打开、百分比四舍五入仍是 100% 时，剩余时长已经短于整窗，倒计时要留着。
    #[test]
    fn minimax_started_window_keeps_countdown_while_percent_still_reads_full() {
        let body = serde_json::json!({"model_remains":[{
            "model_name":"general",
            "end_time":1797574428597u64,
            "remains_time":17325609u64,
            "current_interval_total_count":0,
            "current_interval_usage_count":0,
            "current_interval_status":1,
            "current_interval_remaining_percent":100,
            "weekly_end_time":1798161628597u64,
            "weekly_remains_time":604125609u64,
            "current_weekly_total_count":0,
            "current_weekly_usage_count":0,
            "current_weekly_status":1,
            "current_weekly_remaining_percent":100
        }]});
        let value = parse_allowance("minimax", &body, Some(1797557102988)).unwrap();
        let interval = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(5))
            .unwrap();
        let weekly = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(168))
            .unwrap();
        assert_eq!(interval.reset_at, Some(1797574428597));
        assert_eq!(weekly.reset_at, Some(1798161628597));
    }

    /// `end_time` 缺失时用观测时刻 + `remains_time`（距窗末毫秒）推导
    /// 重置；`remains_time` 为 0（越界）时省略。
    #[test]
    fn minimax_allowance_derives_reset_from_remains_time_when_end_absent() {
        let observed = 1_776_366_000_000u64;
        let body = serde_json::json!({"model_remains":[
            {"model_name":"general",
             "current_interval_total_count":100,"current_interval_usage_count":100,
             "current_interval_remaining_percent":100,"current_interval_status":1,
             "remains_time":7151954,
             "current_weekly_total_count":700,"current_weekly_usage_count":0,
             "current_weekly_remaining_percent":100,"current_weekly_status":1,
             "weekly_remains_time":0}
        ]});
        let value = parse_allowance("minimax", &body, Some(observed)).unwrap();
        let interval = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(5))
            .unwrap();
        assert_eq!(interval.reset_at, Some(observed + 7151954));
        let weekly = value
            .items
            .iter()
            .find(|i| i.window_hours == Some(168))
            .unwrap();
        assert!(weekly.reset_at.is_none(), "zero remains_time stays absent");
    }

    #[test]
    fn deepseek_messages_endpoint_resolves_direct_allowance_provider() {
        let mut config = ModelConfig::default();
        crate::presets::preset_by_id("deepseek-flash")
            .expect("deepseek-flash preset")
            .apply(&mut config);
        assert_eq!(config.endpoint, "https://api.deepseek.com/anthropic");
        assert_eq!(direct_allowance_provider(&config), Some("deepseek"));
        assert_eq!(goal_direct_allowance_provider(&config), Some("deepseek"));
    }
}
