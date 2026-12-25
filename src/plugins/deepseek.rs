//! Built-in DeepSeek model-family plugin (`builtin.deepseek`, PR-07a / PR-13 / PR-14).
//!
//! L2 model-family layer: activates strictly when the active route declares
//! `model_family == Some(ModelFamily::DeepSeek)` — covering DeepSeek official
//! endpoints as well as third-party hosted DeepSeek routes (Qwen Token Plan,
//! Hy Token Plan, VA Token Plan, MiniMax M Plan, OpenCode Go, and custom routes
//! where the user explicitly selects `ModelFamily::DeepSeek`).
//!
//! Non-DeepSeek routes incur zero behavior change and zero overhead (INV-DSF1,
//! INV-DSF9).

use crate::model::{ModelConfig, ModelFamily};
use crate::plugin::{
    Plugin, PluginContext, PluginDescriptor, PluginError, PluginId, ScopeKind, ServiceId,
    ServiceKey,
};
use std::sync::Arc;

pub(crate) const DEEPSEEK_PLUGIN_ID: PluginId = PluginId::new("builtin.deepseek");
pub(crate) const DEEPSEEK_FAMILY_SERVICE_ID: ServiceId = ServiceId::new("deepseek.family");
pub(crate) const DEEPSEEK_FAMILY_SERVICE: ServiceKey<DeepSeekFamilyService> =
    ServiceKey::new(DEEPSEEK_FAMILY_SERVICE_ID);

const PROVIDES: &[ServiceId] = &[DEEPSEEK_FAMILY_SERVICE_ID];

const DESCRIPTOR: PluginDescriptor = PluginDescriptor {
    id: DEEPSEEK_PLUGIN_ID,
    scope: ScopeKind::TrustedProject,
    provides: PROVIDES,
    requires: &[],
    optional: &[],
};

/// Platform segment matching DSH `packages/context/latest-reminder/src/reminder.ts`.
const REMINDER_PLATFORM: &str = "Web";

/// DSH 8 语星期表（行序：Zh / En / Ja / Es / Fr / De / Ru / Pt；列序：周一至周日）。
const REMINDER_WEEKDAYS: [[&str; 7]; 8] = [
    [
        "星期一",
        "星期二",
        "星期三",
        "星期四",
        "星期五",
        "星期六",
        "星期日",
    ],
    [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ],
    [
        "月曜日",
        "火曜日",
        "水曜日",
        "木曜日",
        "金曜日",
        "土曜日",
        "日曜日",
    ],
    [
        "Lunes",
        "Martes",
        "Miércoles",
        "Jueves",
        "Viernes",
        "Sábado",
        "Domingo",
    ],
    [
        "Lundi", "Mardi", "Mercredi", "Jeudi", "Vendredi", "Samedi", "Dimanche",
    ],
    [
        "Montag",
        "Dienstag",
        "Mittwoch",
        "Donnerstag",
        "Freitag",
        "Samstag",
        "Sonntag",
    ],
    [
        "Понедельник",
        "Вторник",
        "Среда",
        "Четверг",
        "Пятница",
        "Суббота",
        "Воскресенье",
    ],
    [
        "Segunda-feira",
        "Terça-feira",
        "Quarta-feira",
        "Quinta-feira",
        "Sexta-feira",
        "Sábado",
        "Domingo",
    ],
];

/// DeepSeek model-family prompt & tool discipline guidance (PR-14, L2).
///
/// Strictly isolated behind `builtin.deepseek` and active only when
/// `config.model_family == Some(ModelFamily::DeepSeek)` (official + all
/// third-party hosted DeepSeek routes). Keeps CLAT's cross-vendor 5-section
/// default prompt untouched and never assumes L3 official-only endpoints.
const DEEPSEEK_FAMILY_GUIDANCE: &str = "DeepSeek model-family execution discipline: \
    Emit structured tool calls with exact schema keys instead of describing intended calls in \
    prose, batch independent read-only calls in parallel, and plan multi-step work early with \
    the task-checklist tool when available. After any tool error, diagnose the root cause \
    before retrying with a changed input. Reply in the user's language with concise \
    plain-language checkpoint updates (1–3 sentences) stating concrete new findings or changes \
    rather than generic filler, since tools and thinking stay hidden by default, and treat \
    tail context and compacted summaries as authoritative without repeating superseded history.";

/// Supported reminder languages matching DSH `packages/context/latest-reminder`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReminderLanguage {
    Zh,
    En,
    Ja,
    Es,
    Fr,
    De,
    Ru,
    Pt,
}

impl ReminderLanguage {
    /// 从系统原始 locale 列表按序匹配 DSH 支持的 8 种提醒语言（避免先经三语 UI 折损为英文）。
    pub(crate) fn from_locales(locales: impl IntoIterator<Item = String>) -> Self {
        for tag in locales {
            if let Some(matched) = Self::parse_supported(&tag) {
                return matched;
            }
        }
        Self::En
    }

    fn parse_supported(locale: &str) -> Option<Self> {
        let primary = locale
            .trim()
            .split(['.', '@', '-', '_'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match primary.as_str() {
            "zh" => Some(Self::Zh),
            "en" => Some(Self::En),
            "ja" => Some(Self::Ja),
            "es" => Some(Self::Es),
            "fr" => Some(Self::Fr),
            "de" => Some(Self::De),
            "ru" => Some(Self::Ru),
            "pt" => Some(Self::Pt),
            _ => None,
        }
    }

    /// Selects the reminder language from a BCP 47 / POSIX locale tag,
    /// falling back to English when unrecognized.
    #[cfg(test)]
    pub(crate) fn from_locale(locale: &str) -> Self {
        Self::parse_supported(locale).unwrap_or(Self::En)
    }

    fn language_name(self) -> &'static str {
        match self {
            Self::Zh => "中文",
            Self::En => "English",
            Self::Ja => "日本語",
            Self::Es => "español",
            Self::Fr => "français",
            Self::De => "Deutsch",
            Self::Ru => "русский",
            Self::Pt => "português",
        }
    }

    fn weekday_name(self, weekday: jiff::civil::Weekday) -> &'static str {
        let lang = match self {
            Self::Zh => 0,
            Self::En => 1,
            Self::Ja => 2,
            Self::Es => 3,
            Self::Fr => 4,
            Self::De => 5,
            Self::Ru => 6,
            Self::Pt => 7,
        };
        REMINDER_WEEKDAYS[lang][weekday.to_monday_zero_offset() as usize]
    }
}

/// Renders `<YYYY-MM-DD>,<weekday>,,Web,<language>` matching DSH
/// `packages/context/latest-reminder/src/reminder.ts`.
pub(crate) fn render_reminder_line(now: &jiff::Zoned, language: ReminderLanguage) -> String {
    let date = now.date();
    let weekday = language.weekday_name(date.weekday());
    format!(
        "{:04}-{:02}-{:02},{weekday},,{REMINDER_PLATFORM},{}",
        date.year(),
        date.month(),
        date.day(),
        language.language_name()
    )
}

/// L2 DeepSeek model-family runtime hook service.
///
/// Hosts model-weight-specific optimizations (`latest-reminder` in PR-13,
/// DeepSeek prompt/tool guidance in PR-14) while preserving strict
/// orthogonality with L3 protocol/gateway capabilities.
#[derive(Debug, Default)]
pub(crate) struct DeepSeekFamilyService;

impl DeepSeekFamilyService {
    /// Returns `true` only when the active route explicitly declares the
    /// DeepSeek model family (never guesses from model name strings).
    pub(crate) fn is_active_for(&self, config: &ModelConfig) -> bool {
        config.model_family == Some(ModelFamily::DeepSeek)
    }

    /// PR-13 (L2): renders the DeepSeek training-format `latest-reminder`
    /// block for an explicit instant and locale tag. Returns `None` for
    /// non-DeepSeek routes (INV-DSF1, INV-DSF9).
    #[cfg(test)]
    pub(crate) fn latest_reminder_for(
        &self,
        config: &ModelConfig,
        now: &jiff::Zoned,
        locale: &str,
    ) -> Option<String> {
        if !self.is_active_for(config) {
            return None;
        }
        let line = render_reminder_line(now, ReminderLanguage::from_locale(locale));
        Some(format!("<latest-reminder>\n{line}\n</latest-reminder>"))
    }

    /// PR-13 (L2): captures current local time and renders `latest-reminder`
    /// using the host's raw system locale list (preserving all 8 DSH reminder languages).
    pub(crate) fn latest_reminder_system(&self, config: &ModelConfig) -> Option<String> {
        if !self.is_active_for(config) {
            return None;
        }
        let now = jiff::Zoned::now();
        let language = ReminderLanguage::from_locales(sys_locale::get_locales());
        let line = render_reminder_line(&now, language);
        Some(format!("<latest-reminder>\n{line}\n</latest-reminder>"))
    }

    /// PR-14 (L2): returns concise DeepSeek-family prompt/tool guidance when
    /// active, and `None` for all non-DeepSeek routes.
    pub(crate) fn prompt_guidance(&self, config: &ModelConfig) -> Option<&'static str> {
        self.is_active_for(config)
            .then_some(DEEPSEEK_FAMILY_GUIDANCE)
    }
}

pub(crate) struct DeepSeekPlugin;

impl Plugin for DeepSeekPlugin {
    fn descriptor(&self) -> &'static PluginDescriptor {
        &DESCRIPTOR
    }

    fn mount(&self, context: &mut PluginContext<'_>) -> Result<(), PluginError> {
        context
            .provide(DEEPSEEK_FAMILY_SERVICE, Arc::new(DeepSeekFamilyService))
            .map_err(|error| PluginError::new(error.to_string()))
    }
}

#[cfg(test)]
#[path = "deepseek_eval_tests.rs"]
mod eval_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::preset_by_id;

    #[test]
    fn activates_only_for_routes_with_deepseek_model_family() {
        let service = DeepSeekFamilyService;
        let plain = ModelConfig::default();
        assert!(!service.is_active_for(&plain));

        for id in [
            "deepseek-flash",
            "deepseek-v4-pro",
            "deepseek-flash-openai",
            "deepseek-v4-pro-openai",
            "deepseek-v4.1-flash-1214",
            "deepseek-v4-pro-0813",
            "hy-deepseek-v4.1-flash-1214",
            "minimax-deepseek-flash",
            "opencode-deepseek-v4-pro",
            "opencode-deepseek-v4.1-flash",
            "va-deepseek-v4.1-flash",
            "va-deepseek-v4-pro",
        ] {
            let mut config = ModelConfig::default();
            preset_by_id(id)
                .unwrap_or_else(|| panic!("missing preset {id}"))
                .apply(&mut config);
            assert!(
                service.is_active_for(&config),
                "DeepSeek preset `{id}` must activate builtin.deepseek"
            );
        }

        for non_ds in ["glm-5.4", "k3.1-pro", "qwen4-max", "minimax-m4"] {
            let mut config = ModelConfig::default();
            preset_by_id(non_ds)
                .unwrap_or_else(|| panic!("missing preset {non_ds}"))
                .apply(&mut config);
            assert!(
                !service.is_active_for(&config),
                "non-DeepSeek preset `{non_ds}` must not activate builtin.deepseek"
            );
        }
    }
}
