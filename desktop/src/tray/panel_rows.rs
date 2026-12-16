//! Allowance rows for the status panel. Percent, tone and the countdown line are data.
use clat_core::client_ports::{
    host::{AccountAllowance, format_quota_percent},
    presentation::{LocaleContext, UiMessage},
};
use serde::Serialize;

const LOW_BELOW: f64 = 15.0;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub icon: String,
    pub name: String,
    pub meters: Vec<Meter>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meter {
    pub tone: String,
    pub value: String,
    pub percent: Option<f64>,
    pub window: Option<String>,
    pub countdown: Option<String>,
    pub line: Option<f64>,
}

pub(crate) fn shape(locale: LocaleContext, rows: &[AccountAllowance], now: u64) -> Vec<Row> {
    let mut ordered = rows.iter().enumerate().collect::<Vec<_>>();
    ordered.sort_by_key(|(index, row)| {
        (
            row.model_catalog_vendor()
                .map(|(position, _)| position)
                .unwrap_or(usize::MAX),
            *index,
        )
    });
    ordered
        .into_iter()
        .map(|(_, row)| one(locale, row, now))
        .collect()
}

fn one(locale: LocaleContext, row: &AccountAllowance, now: u64) -> Row {
    let name = row
        .model_catalog_vendor()
        .map(|(_, name)| name)
        .unwrap_or(row.provider.as_str());
    let sources = if !row.windows.is_empty() {
        row.windows.as_slice()
    } else if let Some(item) = &row.item {
        std::slice::from_ref(item)
    } else {
        &[]
    };
    let meters = if sources.is_empty() {
        vec![blank()]
    } else {
        sources
            .iter()
            .map(|item| {
                meter_of(
                    locale,
                    &item.value,
                    item.unit.as_deref(),
                    item.window_hours,
                    item.reset_at,
                    now,
                )
            })
            .collect()
    };
    Row {
        icon: icon_key(&row.provider).into(),
        name: name.into(),
        meters,
    }
}

fn blank() -> Meter {
    Meter {
        tone: "flat".into(),
        value: "—".into(),
        percent: None,
        window: None,
        countdown: None,
        line: None,
    }
}

fn meter_of(
    locale: LocaleContext,
    value: &str,
    unit: Option<&str>,
    window_hours: Option<u64>,
    reset_at: Option<u64>,
    now: u64,
) -> Meter {
    let mut view = blank();
    if unit == Some("%") {
        fill_percent(locale, &mut view, value, window_hours, reset_at, now);
    } else {
        fill_amount(&mut view, value, unit);
    }
    view
}

fn fill_percent(
    locale: LocaleContext,
    view: &mut Meter,
    raw: &str,
    window_hours: Option<u64>,
    reset_at: Option<u64>,
    now: u64,
) {
    let Some(percent) = finite(raw) else {
        view.value = raw.to_owned();
        return;
    };
    let percent = percent.clamp(0.0, 100.0);
    view.percent = Some(percent);
    view.tone = tone(percent).into();
    view.value = format!("{}%", format_quota_percent(percent));
    view.window = window_hours.map(|hours| window_text(locale, hours));
    if let Some(reset) = reset_at {
        view.countdown = countdown(locale, reset, now);
        view.line = view.countdown.as_ref().map(|_| {
            window_hours
                .and_then(|hours| line_ratio(reset, hours, now))
                .unwrap_or(1.0)
        });
    }
}

fn fill_amount(view: &mut Meter, raw: &str, unit: Option<&str>) {
    view.value = match unit {
        Some(unit) => format!("{raw} {unit}"),
        None => raw.to_owned(),
    };
    if let Some(amount) = finite(raw) {
        let percent = if amount > 0.0 { 100.0 } else { 0.0 };
        view.percent = Some(percent);
        view.tone = tone(percent).into();
    }
}

pub(crate) fn tone(percent: f64) -> &'static str {
    if percent.is_finite() && percent < LOW_BELOW {
        "low"
    } else {
        "ok"
    }
}

pub(crate) fn line_ratio(reset_at: u64, window_hours: u64, now: u64) -> Option<f64> {
    let window_ms = window_hours.checked_mul(3_600_000)?;
    if window_ms == 0 {
        return None;
    }
    let left = reset_at.saturating_sub(now);
    Some((left as f64 / window_ms as f64).clamp(0.0, 1.0))
}

fn window_text(locale: LocaleContext, hours: u64) -> String {
    let (key, count) = if hours >= 24 && hours.is_multiple_of(24) {
        ("desktop.tray_window_days", hours / 24)
    } else {
        ("desktop.tray_window_hours", hours)
    };
    locale.render(&UiMessage::new(key).arg("count", count))
}

pub(super) fn activity_end(messages: u64, activity_ms: i64) -> Option<i64> {
    (messages > 0 && activity_ms > 0).then_some(activity_ms)
}

pub(super) fn elapsed(locale: LocaleContext, at_ms: i64, now_ms: u64) -> String {
    let elapsed = now_ms.saturating_sub(u64::try_from(at_ms).unwrap_or(0));
    if at_ms <= 0 || elapsed < 60_000 {
        return locale.text("desktop.tray_recent_just_now").into();
    }
    duration_text(locale, elapsed / 60_000)
        .unwrap_or_else(|| locale.text("desktop.tray_recent_just_now").into())
}

fn countdown(locale: LocaleContext, reset: u64, now: u64) -> Option<String> {
    let remaining = reset
        .checked_sub(now)
        .filter(|left| *left > 0)?
        .div_ceil(60_000);
    duration_text(locale, remaining)
}

fn duration_text(locale: LocaleContext, minutes: u64) -> Option<String> {
    let units = [
        ("rail.days", minutes / 1440),
        ("desktop.tray_allowance_hours", minutes % 1440 / 60),
        ("desktop.tray_allowance_minutes", minutes % 60),
    ];
    let text = units
        .into_iter()
        .filter(|&(_, count)| count > 0)
        .take(2)
        .map(|(key, count)| locale.render(&UiMessage::new(key).arg("count", count)))
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

fn finite(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

fn icon_key(provider: &str) -> &'static str {
    match provider {
        "deepseek" => "deepseek",
        "glm" => "glm",
        "kimi" => "kimi",
        "minimax" => "minimax",
        "qianwen" | "bailian" => "qwen",
        "tencent" => "hy",
        "volcengine" | "volcengine-agent" => "va",
        "opencode" => "opencode",
        _ => "generic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clat_core::client_ports::presentation::Locale;

    fn locale() -> LocaleContext {
        LocaleContext::new(Locale::English)
    }

    fn row(
        provider: &str,
        value: &str,
        unit: Option<&str>,
        window: Option<u64>,
        reset: Option<u64>,
    ) -> AccountAllowance {
        let item = serde_json::json!({
            "kind": "quota",
            "value": value,
            "unit": unit,
            "window_hours": window,
            "reset_at": reset,
        });
        serde_json::from_value(serde_json::json!({"provider": provider, "item": item})).unwrap()
    }

    #[test]
    fn low_remaining_colors_the_bar_and_the_countdown_line_together() {
        let now = 1_000_000_u64;
        let window_ms = 5 * 3_600_000;
        let reset = now + window_ms / 2;
        let rows = shape(
            locale(),
            &[row("glm", "8", Some("%"), Some(5), Some(reset))],
            now,
        );
        let meter = &rows[0].meters[0];
        assert_eq!(meter.tone, "low");
        assert_eq!(meter.value, "8%");
        assert_eq!(meter.percent, Some(8.0));
        assert_eq!(meter.window.as_deref(), Some("5h"));
        assert_eq!(meter.line, Some(0.5));
        assert!(meter.countdown.is_some());
        assert_eq!(tone(0.0), "low");
        assert_eq!(tone(34.0), "ok");
        assert_eq!(tone(100.0), "ok");
    }

    #[test]
    fn balance_uses_a_full_bar_without_inventing_a_percent_label() {
        let rows = shape(
            locale(),
            &[row("deepseek", "17.58", Some("CNY"), None, None)],
            0,
        );
        assert_eq!(rows[0].icon, "deepseek");
        assert_eq!(rows[0].meters[0].value, "17.58 CNY");
        assert_eq!(rows[0].meters[0].percent, Some(100.0));
        assert_eq!(rows[0].meters[0].tone, "ok");
        assert!(rows[0].meters[0].countdown.is_none());
        assert!(rows[0].meters[0].line.is_none());
        let empty = shape(
            locale(),
            &[row("deepseek", "0", Some("CNY"), None, None)],
            0,
        );
        assert_eq!(empty[0].meters[0].percent, Some(0.0));
        assert_eq!(empty[0].meters[0].tone, "low");
    }

    #[test]
    fn countdown_line_clamps_to_the_reported_window() {
        let hour = 3_600_000;
        assert_eq!(line_ratio(hour + 1_000, 1, 0), Some(1.0));
        assert_eq!(line_ratio(1_000, 1, 2_000), Some(0.0));
        assert_eq!(line_ratio(1_000, 0, 0), None);
    }

    #[test]
    fn window_labels_use_days_only_for_whole_days() {
        let locale = locale();
        assert_eq!(window_text(locale, 5), "5h");
        assert_eq!(window_text(locale, 30), "30h");
        assert_eq!(window_text(locale, 48), "2d");
        let chinese = LocaleContext::new(Locale::Simplified);
        assert_eq!(window_text(chinese, 5), "5时");
        let reset = 3 * 3_600_000 + 12 * 60_000;
        assert_eq!(countdown(chinese, reset, 0).as_deref(), Some("3 时 12 分"));
        let ended = 1_000_000_i64;
        assert_eq!(elapsed(chinese, ended, ended as u64 + 30_000), "刚刚");
        assert_eq!(elapsed(chinese, ended, ended as u64 + 90_000), "1 分");
        assert_eq!(
            elapsed(chinese, ended, ended as u64 + 3 * 3_600_000 + 12 * 60_000),
            "3 时 12 分"
        );
        assert_eq!(elapsed(locale, ended, ended as u64 + 45_000), "Just now");
        assert_eq!(
            elapsed(locale, ended, ended as u64 + 2 * 86_400_000 + 4 * 3_600_000),
            "2d 4h"
        );
        assert_eq!(activity_end(0, 5), None);
        assert_eq!(activity_end(2, 5), Some(5));
    }

    #[test]
    fn rows_follow_the_model_catalog_and_keep_an_unreadable_provider() {
        let now = 0;
        let rows = shape(
            locale(),
            &[
                row("opencode", "70", Some("%"), Some(5), None),
                row("deepseek", "1", Some("CNY"), None, None),
            ],
            now,
        );
        assert_eq!(rows[0].icon, "deepseek");
        assert_eq!(rows[1].icon, "opencode");
        let missing = shape(
            locale(),
            &[serde_json::from_value(serde_json::json!({"provider":"glm","item":null})).unwrap()],
            now,
        );
        assert_eq!(missing[0].meters[0].value, "—");
        assert!(missing[0].meters[0].percent.is_none());
    }

    #[test]
    fn a_provider_shows_its_five_hour_and_seven_day_windows() {
        let now = 1_000_000_u64;
        let item = |value: &str, window: u64| {
            serde_json::json!({
                "kind": "quota",
                "value": value,
                "unit": "%",
                "window_hours": window,
                "reset_at": now + window * 3_600_000 / 2,
            })
        };
        let row = serde_json::from_value(serde_json::json!({
            "provider": "glm",
            "item": item("8", 5),
            "windows": [item("8", 5), item("34", 168)],
        }))
        .unwrap();
        let rows = shape(locale(), &[row], now);
        assert_eq!(rows[0].meters.len(), 2);
        assert_eq!(rows[0].meters[0].window.as_deref(), Some("5h"));
        assert_eq!(rows[0].meters[0].tone, "low");
        assert_eq!(rows[0].meters[1].window.as_deref(), Some("7d"));
        assert_eq!(rows[0].meters[1].tone, "ok");
        assert_eq!(rows[0].meters[1].value, "34%");
    }
}
