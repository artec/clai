//! 额度伴读视图：对齐桌面版左侧导航栏额度弹窗（`web/rail-allowance.js`），
//! 按模型路由、多周期进度条、剩余警示色阶、重置倒计时与本地时区时间呈现。
use super::*;
use serde_json::Value;

struct QuotaWindow {
    remaining: f64,
    value_text: String,
    window_hours: u64,
    reset_at_ms: Option<i64>,
}

impl App {
    pub(super) fn allowance_lines(&self, view: &Workbench, width: usize) -> Vec<Line<'static>> {
        let width = width.max(12);
        let mut rows = Vec::new();
        if let Some(route) = self.allowance_model_header(width) {
            rows.push(route);
            rows.push(Line::default());
        }
        if view.allowance_failed || view.allowance_route != self.allowance_route() {
            rows.push(Line::styled(
                self.locale.text("tui.allowance_unavailable"),
                theme::style(theme::Role::Dim),
            ));
            return rows;
        }
        let Some(value) = &view.allowance else {
            rows.push(Line::styled(
                self.locale.text("tui.allowance_loading"),
                theme::style(theme::Role::Dim),
            ));
            return rows;
        };
        if value["status"] == "loading" {
            rows.push(Line::styled(
                self.locale.text("tui.allowance_loading"),
                theme::style(theme::Role::Dim),
            ));
            return rows;
        }
        if value["status"] == "needs_auth" {
            let key = match value["auth"].as_str() {
                Some("tencent" | "volcengine") => "rail.auth_needed_key",
                _ => "rail.auth_needed",
            };
            rows.extend(
                wrap_text(self.locale.text(key), width)
                    .into_iter()
                    .map(|line| Line::styled(line, theme::style(theme::Role::Warning))),
            );
            return rows;
        }
        // 无有效订阅是套餐生命周期应答（Host 状态 "reclaimed"）：
        // 诚实显示「该套餐暂无有效订阅」，绝不落回「暂时无法读取
        // 额度」的读失败措辞——读得出来，答案是套餐不在。
        if value["status"] == "reclaimed" {
            rows.extend(
                wrap_text(self.locale.text("rail.plan_reclaimed"), width)
                    .into_iter()
                    .map(|line| Line::styled(line, theme::style(theme::Role::Dim))),
            );
            return rows;
        }
        let now_ms = jiff::Timestamp::now().as_millisecond();
        if !append_allowance_body(&mut rows, value, width, now_ms, self.locale) {
            return rows;
        }
        if let Some(updated_ms) = value["updated_at"]
            .as_u64()
            .and_then(|v| i64::try_from(v).ok())
        {
            rows.push(Line::default());
            rows.push(fact_line(
                self.locale.text("rail.updated"),
                &format_local_timestamp(updated_ms, now_ms),
                theme::style(theme::Role::Dim),
                width,
            ));
        }
        rows
    }

    fn allowance_model_header(&self, width: usize) -> Option<Line<'static>> {
        let model = self.config.model.trim();
        if model.is_empty() {
            return None;
        }
        // 与桌面版 web/rail-allowance.js 对齐：优先取 Host 下发的权威 vendor，
        // Standalone 取 config.vendor()，不再误用 preset 配置档 ID。
        let vendor = self.native_vendor().unwrap_or_else(|| self.config.vendor());
        let provider = allowance_vendor_label(vendor);
        let text = match provider {
            Some(provider) => self.locale.render(
                &UiMessage::new("web.model_route_label")
                    .arg("provider", provider)
                    .arg("model", model),
            ),
            None => model.to_owned(),
        };
        let p = theme::current();
        Some(Line::from(Span::styled(
            truncate_display_width(&text, width),
            Style::default()
                .fg(p.text_primary)
                .add_modifier(Modifier::BOLD),
        )))
    }
}

fn allowance_vendor_label(vendor: crate::ModelVendor) -> Option<&'static str> {
    match vendor {
        crate::ModelVendor::Glm => Some("GLM"),
        other => other.storage_key(),
    }
}

fn append_allowance_body(
    rows: &mut Vec<Line<'static>>,
    value: &Value,
    width: usize,
    now_ms: i64,
    locale: LocaleContext,
) -> bool {
    let quotas = parse_quota_windows(value);
    if !quotas.is_empty() {
        for (index, item) in quotas.iter().enumerate() {
            if index > 0 {
                rows.push(Line::default());
            }
            append_quota_block(rows, item, width, now_ms, locale);
        }
        return true;
    }
    let money = parse_money_items(value);
    if money.is_empty() {
        rows.push(Line::styled(
            locale.text("tui.allowance_unavailable"),
            theme::style(theme::Role::Dim),
        ));
        return false;
    }
    for (amount, zero) in money {
        let value_style = if zero {
            theme::style(theme::Role::Error)
        } else {
            theme::style(theme::Role::Bold)
        };
        rows.push(fact_line(
            locale.text("rail.wallet"),
            &amount,
            value_style,
            width,
        ));
    }
    true
}

fn parse_quota_windows(value: &Value) -> Vec<QuotaWindow> {
    let mut windows: Vec<QuotaWindow> = value["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["kind"] == "quota" && item["unit"] == "%")
        .filter_map(|item| {
            let raw = item["value"].as_str()?.trim();
            let remaining = raw.parse::<f64>().ok()?;
            if !remaining.is_finite() || !(0.0..=100.0).contains(&remaining) {
                return None;
            }
            let window_hours = item["window_hours"].as_u64().unwrap_or(0);
            let reset_at_ms = item["reset_at"]
                .as_u64()
                .and_then(|v| i64::try_from(v).ok())
                .filter(|&v| v > 0);
            Some(QuotaWindow {
                remaining,
                value_text: format_percent(remaining),
                window_hours,
                reset_at_ms,
            })
        })
        .collect();
    // 最小时间窗口置顶（如 5h 排在每周前面），同窗口剩余更低者优先提醒。
    windows.sort_by(|a, b| {
        let ah = if a.window_hours == 0 {
            u64::MAX
        } else {
            a.window_hours
        };
        let bh = if b.window_hours == 0 {
            u64::MAX
        } else {
            b.window_hours
        };
        ah.cmp(&bh)
            .then_with(|| a.remaining.total_cmp(&b.remaining))
    });
    windows
}

fn parse_money_items(value: &Value) -> Vec<(String, bool)> {
    value["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["kind"] == "money")
        .filter_map(|item| {
            let raw = item["value"].as_str()?.trim();
            let amount = raw.parse::<f64>().ok()?;
            if !amount.is_finite() || amount < 0.0 {
                return None;
            }
            let unit = item["unit"].as_str().unwrap_or("").trim();
            let text = if unit.is_empty() {
                raw.to_owned()
            } else {
                format!("{raw} {unit}")
            };
            Some((text, amount == 0.0))
        })
        .collect()
}

fn append_quota_block(
    rows: &mut Vec<Line<'static>>,
    item: &QuotaWindow,
    width: usize,
    now_ms: i64,
    locale: LocaleContext,
) {
    let p = theme::current();
    let accent = quota_color(item.remaining, &p);
    let label = window_label(item.window_hours, locale);
    let pct_text = format!("{}%", item.value_text);
    rows.push(fact_line(
        &label,
        &pct_text,
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
        width,
    ));
    rows.push(quota_bar(item.remaining, accent, width));
    if let Some(reset_ms) = item.reset_at_ms {
        let mins = (reset_ms - now_ms + 59_999).div_euclid(60_000);
        let countdown = reset_countdown(mins, locale);
        rows.push(fact_line(
            locale.text("rail.reset_in"),
            &countdown,
            Style::default().fg(p.text_secondary),
            width,
        ));
        rows.push(fact_line(
            locale.text("rail.reset"),
            &format_local_timestamp(reset_ms, now_ms),
            theme::style(theme::Role::Dim),
            width,
        ));
    }
}

fn quota_color(remaining: f64, p: &theme::Palette) -> ratatui::style::Color {
    if remaining <= 5.0 {
        p.accent_error
    } else if remaining <= 20.0 {
        p.accent_warning
    } else {
        p.accent_brand
    }
}

fn quota_bar(remaining: f64, color: ratatui::style::Color, width: usize) -> Line<'static> {
    let bar_w = width.max(4);
    let filled = ((remaining.clamp(0.0, 100.0) / 100.0) * bar_w as f64).round() as usize;
    let filled = filled.min(bar_w);
    let empty = bar_w.saturating_sub(filled);
    let full_glyph = glyphs::choose("█", "#");
    let empty_glyph = glyphs::choose("░", "-");
    Line::from(vec![
        Span::styled(full_glyph.repeat(filled), Style::default().fg(color)),
        Span::styled(empty_glyph.repeat(empty), theme::style(theme::Role::Faint)),
    ])
}

/// 窗口自然语言名称，与桌面版 `railWindowLabel` 100% 同规则。
fn window_label(hours: u64, locale: LocaleContext) -> String {
    if hours == 0 {
        return locale.text("rail.remaining").to_owned();
    }
    if hours == 24 {
        return locale.text("rail.window_daily").to_owned();
    }
    if hours.is_multiple_of(720) {
        let months = hours / 720;
        return if months == 1 {
            locale.text("rail.window_month").to_owned()
        } else {
            locale.render(&UiMessage::new("rail.window_months").arg("count", months))
        };
    }
    if hours.is_multiple_of(168) {
        let weeks = hours / 168;
        return if weeks == 1 {
            locale.text("rail.window_week").to_owned()
        } else {
            locale.render(&UiMessage::new("rail.window_weeks").arg("count", weeks))
        };
    }
    locale.render(&UiMessage::new("rail.window_hours").arg("count", hours))
}

/// 重置倒计时，与桌面版 `railResetCountdown` 100% 同规则（跳过零单位）。
fn reset_countdown(minutes: i64, locale: LocaleContext) -> String {
    if minutes <= 0 {
        return locale.text("rail.reset_due").to_owned();
    }
    let days = minutes / 1440;
    let hours = (minutes % 1440) / 60;
    let mins = minutes % 60;
    if days == 0 && hours == 0 {
        return locale.render(&UiMessage::new("rail.minutes").arg("count", mins));
    }
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(locale.render(&UiMessage::new("rail.days").arg("count", days)));
    }
    if hours > 0 {
        parts.push(locale.render(&UiMessage::new("rail.hours").arg("count", hours)));
    }
    if mins > 0 {
        parts.push(locale.render(&UiMessage::new("rail.minutes").arg("count", mins)));
    }
    parts.join(" ")
}

fn format_percent(value: f64) -> String {
    crate::host::format_quota_percent(value)
}

fn format_local_timestamp(ms: i64, now_ms: i64) -> String {
    let Ok(ts) = jiff::Timestamp::from_millisecond(ms) else {
        return session_picker::format_timestamp_utc(ms);
    };
    let tz = jiff::tz::TimeZone::system();
    let local = ts.to_zoned(tz.clone());
    let now = jiff::Timestamp::from_millisecond(now_ms)
        .map(|t| t.to_zoned(tz))
        .unwrap_or_else(|_| jiff::Zoned::now());
    if local.date() == now.date() {
        format!("{:02}:{:02}", local.hour(), local.minute())
    } else if local.year() == now.year() {
        format!(
            "{:02}-{:02} {:02}:{:02}",
            local.month(),
            local.day(),
            local.hour(),
            local.minute()
        )
    } else {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            local.year(),
            local.month(),
            local.day(),
            local.hour(),
            local.minute()
        )
    }
}

/// 左右对齐键值行：左淡灰标签 + 右清晰值，窄栏永不挤乱。
fn fact_line(label: &str, value: &str, value_style: Style, width: usize) -> Line<'static> {
    let value_shown = truncate_display_width(value, width);
    let label_budget = width.saturating_sub(value_shown.width() + 1);
    let label_shown = truncate_display_width(label, label_budget);
    let gap = width.saturating_sub(label_shown.width() + value_shown.width());
    Line::from(vec![
        Span::styled(label_shown, theme::style(theme::Role::Dim)),
        Span::raw(" ".repeat(gap.max(1))),
        Span::styled(value_shown, value_style),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use clat_core::client_ports::presentation::Locale;

    #[test]
    fn allowance_window_labels_and_countdown_match_desktop_rail() {
        let zh = LocaleContext::new(Locale::Simplified);
        assert_eq!(window_label(24, zh), "每天额度");
        assert_eq!(window_label(168, zh), "每周额度");
        assert_eq!(window_label(720, zh), "每月额度");
        assert_eq!(window_label(5, zh), "5 小时额度");
        assert_eq!(window_label(0, zh), "剩余额度");

        assert_eq!(reset_countdown(0, zh), zh.text("rail.reset_due"));
        assert_eq!(reset_countdown(45, zh), "45 分钟");
        assert_eq!(reset_countdown(120, zh), "2 小时");
        assert_eq!(reset_countdown(1505, zh), "1 天 1 小时 5 分钟");
    }

    #[test]
    fn allowance_sorts_shortest_window_first_and_applies_color_thresholds() {
        let p = theme::current();
        assert_eq!(quota_color(4.5, &p), p.accent_error);
        assert_eq!(quota_color(15.0, &p), p.accent_warning);
        assert_eq!(quota_color(80.0, &p), p.accent_brand);

        let payload = serde_json::json!({
            "items": [
                {"kind": "quota", "unit": "%", "value": "90", "window_hours": 168},
                {"kind": "quota", "unit": "%", "value": "62.5", "window_hours": 5}
            ]
        });
        let windows = parse_quota_windows(&payload);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].window_hours, 5);
        assert_eq!(windows[0].value_text, "62.5");
        assert_eq!(windows[1].window_hours, 168);
        assert_eq!(windows[1].value_text, "90");

        let wallet = serde_json::json!({
            "items": [{"kind": "money", "value": "128.50", "unit": "CNY"}]
        });
        assert_eq!(
            parse_money_items(&wallet),
            vec![("128.50 CNY".to_owned(), false)]
        );
    }

    #[test]
    fn allowance_model_header_uses_vendor_name_not_preset_id() {
        let mut harness = crate::tui::snapshot_tests::Harness::trusted(
            "workbench-allowance-vendor-header",
            80,
            24,
        );
        harness.app.config.preset = Some("minimax-m3.1-flash".into());
        harness.app.config.model = "MiniMax-M3.1-Flash".into();
        harness.app.config.endpoint = "https://api.minimax.cn/v1".into();

        let header = harness
            .app
            .allowance_model_header(44)
            .expect("model header")
            .to_string();
        assert_eq!(header, "MiniMax · MiniMax-M3.1-Flash");
        assert!(!header.contains("minimax-m3.1-flash"));

        harness.app.config.preset = Some("glm-5.4".into());
        harness.app.config.model = "glm-5.4".into();
        harness.app.config.endpoint = "https://open.bigmodel.cn/api/coding/paas/v4".into();
        let glm_header = harness
            .app
            .allowance_model_header(44)
            .expect("glm header")
            .to_string();
        assert_eq!(glm_header, "GLM · glm-5.4");

        harness.app.config.preset = Some("my-custom-profile".into());
        harness.app.config.model = "custom-model".into();
        harness.app.config.endpoint = "https://example.invalid/v1".into();
        let other_header = harness
            .app
            .allowance_model_header(44)
            .expect("custom header")
            .to_string();
        assert_eq!(other_header, "custom-model");
    }
}
