//! 模型激活模块不变量测试：窗口分类、自动/定时调度、整点跳过、防抖冷却与最轻量模型自动选择。

use super::catalog::known_target_ids;
use super::policy::{
    AUTO_POLL_INTERVAL_MS, ActivationEngine, ActivationPort, FAILURE_BACKOFF_MS, RESET_BUFFER_MS,
    SCHEDULED_GRACE_MS, SUCCESS_COOLDOWN_MS, classify_five_hour_window, scheduled_slot_at,
};
use super::{
    ActivationConfigError, ActivationMode, ActivationOutcome, FiveHourWindowKind,
    FiveHourWindowState, ModelActivationSettings,
};
use crate::presets::{cheapest_vendor_preset, preset_vendors, vendor_has_five_hour_limit};
use crate::providers::{AllowanceItem, ProviderAllowance};
use jiff::tz::TimeZone;
use std::cell::RefCell;
use std::collections::HashMap;

struct FakePort {
    allowances: RefCell<HashMap<String, ProviderAllowance>>,
    send_results: RefCell<HashMap<String, Result<(), String>>>,
    queries: RefCell<Vec<(String, bool)>>,
    sends: RefCell<Vec<String>>,
}

impl FakePort {
    fn new() -> Self {
        Self {
            allowances: RefCell::new(HashMap::new()),
            send_results: RefCell::new(HashMap::new()),
            queries: RefCell::new(Vec::new()),
            sends: RefCell::new(Vec::new()),
        }
    }

    fn set_allowance(&self, target: &str, allowance: ProviderAllowance) {
        self.allowances
            .borrow_mut()
            .insert(target.to_owned(), allowance);
    }

    fn set_send_result(&self, target: &str, result: Result<(), String>) {
        self.send_results
            .borrow_mut()
            .insert(target.to_owned(), result);
    }

    fn sends(&self) -> Vec<String> {
        self.sends.borrow().clone()
    }

    fn query_count(&self) -> usize {
        self.queries.borrow().len()
    }
}

impl ActivationPort for FakePort {
    fn query_allowance(&self, target_id: &str, force: bool) -> ProviderAllowance {
        self.queries
            .borrow_mut()
            .push((target_id.to_owned(), force));
        self.allowances
            .borrow()
            .get(target_id)
            .cloned()
            .unwrap_or_else(|| ProviderAllowance::state("failed"))
    }

    fn send_activation(&self, target_id: &str) -> Result<(), String> {
        self.sends.borrow_mut().push(target_id.to_owned());
        self.send_results
            .borrow()
            .get(target_id)
            .cloned()
            .unwrap_or(Ok(()))
    }
}

fn five_hour_allowance(remaining: &str, reset_at: Option<u64>) -> ProviderAllowance {
    ProviderAllowance {
        status: "available".into(),
        updated_at: Some(1_000),
        auth: None,
        items: vec![AllowanceItem {
            kind: "quota".into(),
            value: remaining.into(),
            unit: Some("%".into()),
            reset_at,
            window_hours: Some(5),
        }],
    }
}

fn utc_ms(year: i16, month: i8, day: i8, hour: i8, minute: i8, second: i8) -> u64 {
    let dt = jiff::civil::date(year, month, day).at(hour, minute, second, 0);
    let ts = TimeZone::UTC
        .to_ambiguous_zoned(dt)
        .compatible()
        .unwrap()
        .timestamp();
    u64::try_from(ts.as_millisecond()).unwrap()
}

#[test]
fn five_hour_vendors_automatically_resolve_cheapest_flash_models() {
    assert!(!vendor_has_five_hour_limit("DeepSeek"));
    assert!(!vendor_has_five_hour_limit("Qwen Token Plan"));
    assert!(!vendor_has_five_hour_limit("Hy Token Plan"));
    assert!(vendor_has_five_hour_limit("GLM Coding Plan"));
    assert!(vendor_has_five_hour_limit("Kimi Coding Plan"));
    assert!(vendor_has_five_hour_limit("OpenCode Go"));
    assert!(vendor_has_five_hour_limit("MiniMax M Plan"));
    // 2026-12-04 负责人令接入授权中心（AK/SK 读管控面 GetCodingPlanUsage）。
    assert!(vendor_has_five_hour_limit("VA Token Plan"));

    assert_eq!(
        cheapest_vendor_preset("GLM Coding Plan").map(|p| p.model),
        Some("glm-5.3-flash")
    );
    assert_eq!(
        cheapest_vendor_preset("Kimi Coding Plan").map(|p| p.model),
        Some("kimi-for-coding")
    );
    assert_eq!(
        cheapest_vendor_preset("OpenCode Go").map(|p| p.model),
        Some("deepseek-v4.1-flash")
    );
    assert_eq!(
        cheapest_vendor_preset("MiniMax M Plan").map(|p| p.model),
        Some("MiniMax-M3.1-Flash")
    );
    assert_eq!(
        cheapest_vendor_preset("VA Token Plan").map(|p| p.model),
        Some("doubao-seed-2.1-lite")
    );

    // 所有声明有五小时限额的内置厂商都必须能自动解析出轻量预设，不遗漏。
    for vendor in preset_vendors() {
        if vendor_has_five_hour_limit(vendor) {
            assert!(
                cheapest_vendor_preset(vendor).is_some(),
                "{vendor} 必须存在可自动推导的激活预设"
            );
        }
    }
}

#[test]
fn settings_validation_enforces_intervals_known_vendors_and_non_empty_active_targets() {
    let known = known_target_ids();
    assert!(known.contains("glm:bigmodel"));
    assert!(known.contains("glm:zai"));
    assert!(known.contains("kimi"));
    assert!(known.contains("opencode"));
    assert!(known.contains("minimax:cn"));
    assert!(known.contains("minimax:io"));
    // 2026-12-05 双入口：VA Coding/Agent Plan 各一个激活目标（替换原
    // 单目标 va-coding-plan）。
    assert!(known.contains("va:coding"));
    assert!(known.contains("va:agent"));
    assert!(!known.contains("va-coding-plan"));
    assert!(!known.contains("qwen"));
    assert!(!known.contains("deepseek"));

    let bad_interval = ModelActivationSettings {
        mode: ActivationMode::Scheduled,
        interval_hours: 5,
        vendors: vec!["kimi".into()],
    };
    assert_eq!(
        bad_interval.validate(&known),
        Err(ActivationConfigError::InvalidInterval)
    );

    let unknown_vendor = ModelActivationSettings {
        mode: ActivationMode::Auto,
        interval_hours: 1,
        vendors: vec!["qwen".into()],
    };
    assert_eq!(
        unknown_vendor.validate(&known),
        Err(ActivationConfigError::InvalidVendors)
    );

    let empty_when_enabled = ModelActivationSettings {
        mode: ActivationMode::Auto,
        interval_hours: 1,
        vendors: Vec::new(),
    };
    assert_eq!(
        empty_when_enabled.validate(&known),
        Err(ActivationConfigError::EmptyVendors)
    );

    // 关闭状态允许保留空列表或既有已选列表。
    let off_valid = ModelActivationSettings {
        mode: ActivationMode::Off,
        interval_hours: 2,
        vendors: vec!["kimi".into(), "opencode".into()],
    };
    assert_eq!(off_valid.validate(&known), Ok(off_valid));
}

#[test]
fn classify_five_hour_window_distinguishes_active_idle_needs_auth_and_unknown() {
    let now = 1_795_000_000_000u64;
    // 即使剩余百分比四舍五入为 100%，只要 reset_at 在未来即视为已激活倒计时中。
    assert_eq!(
        classify_five_hour_window(&five_hour_allowance("100", Some(now + 10_000)), now),
        FiveHourWindowState::Active {
            reset_at_ms: Some(now + 10_000)
        }
    );
    // reset_at 已过期 → 需要激活。
    assert_eq!(
        classify_five_hour_window(&five_hour_allowance("100", Some(now)), now),
        FiveHourWindowState::Idle
    );
    // 无 reset_at 且剩余 100% → 未启动倒计时，需要激活。
    assert_eq!(
        classify_five_hour_window(&five_hour_allowance("100", None), now),
        FiveHourWindowState::Idle
    );
    // 无 reset_at 但已消耗（<100%）→ 窗口活跃运行中。
    assert_eq!(
        classify_five_hour_window(&five_hour_allowance("92.5", None), now),
        FiveHourWindowState::Active { reset_at_ms: None }
    );
    // 需要授权中心登录 → NeedsAuth。
    let auth_needed = ProviderAllowance {
        status: "needs_auth".into(),
        auth: Some("qianwen".into()),
        ..ProviderAllowance::default()
    };
    assert_eq!(
        classify_five_hour_window(&auth_needed, now),
        FiveHourWindowState::NeedsAuth
    );
    // 仅含周额度无 5h 窗口 → Unknown。
    let weekly_only = ProviderAllowance {
        status: "available".into(),
        updated_at: Some(now),
        auth: None,
        items: vec![AllowanceItem {
            kind: "quota".into(),
            value: "100".into(),
            unit: Some("%".into()),
            reset_at: Some(now + 3_600_000),
            window_hours: Some(168),
        }],
    };
    assert_eq!(
        classify_five_hour_window(&weekly_only, now),
        FiveHourWindowState::Unknown
    );
}

#[test]
fn auto_mode_waits_for_reset_buffer_then_activates_once_with_cooldown() {
    let tz = TimeZone::UTC;
    let t0 = utc_ms(2026, 11, 29, 10, 0, 0);
    let reset_at = t0 + 3_600_000;
    let settings = ModelActivationSettings {
        mode: ActivationMode::Auto,
        interval_hours: 1,
        vendors: vec!["kimi".into()],
    };
    let port = FakePort::new();
    port.set_allowance("kimi", five_hour_allowance("80", Some(reset_at)));
    let mut engine = ActivationEngine::new();

    // 初次检查发现仍在倒计时中：不发送激活。
    engine.tick(&settings, t0, &tz, &port);
    assert!(port.sends().is_empty());
    assert_eq!(port.query_count(), 1);
    assert_eq!(
        engine.snapshot("kimi").unwrap().state,
        FiveHourWindowKind::Active
    );

    // 到达 reset_at 前不会重复查额度接口（零网络开销）。
    engine.tick(&settings, reset_at + RESET_BUFFER_MS - 1_000, &tz, &port);
    assert_eq!(port.query_count(), 1);
    assert!(port.sends().is_empty());

    // 跨过 reset_at + 缓冲后，额度变为 Idle：立刻发送激活！
    port.set_allowance("kimi", five_hour_allowance("100", None));
    let t_expired = reset_at + RESET_BUFFER_MS;
    engine.tick(&settings, t_expired, &tz, &port);
    assert_eq!(port.sends(), vec!["kimi"]);
    assert_eq!(
        engine.snapshot("kimi").unwrap().last_outcome,
        Some(ActivationOutcome::Activated)
    );

    // 冷却期内（哪怕额度接口仍有缓存延迟返回 Idle）绝不重复发送。
    engine.tick(
        &settings,
        t_expired + SUCCESS_COOLDOWN_MS - 1_000,
        &tz,
        &port,
    );
    assert_eq!(port.sends().len(), 1);

    // 冷却期结束后再次查询，若服务端已刷新新的 reset_at，则进入新一轮等待。
    let next_reset = t_expired + 5 * 3_600_000;
    port.set_allowance("kimi", five_hour_allowance("99.9", Some(next_reset)));
    engine.tick(&settings, t_expired + SUCCESS_COOLDOWN_MS, &tz, &port);
    assert_eq!(port.sends().len(), 1);
    assert_eq!(engine.snapshot("kimi").unwrap().reset_at, Some(next_reset));
}

#[test]
fn auto_mode_does_not_blind_send_on_needs_auth_or_unknown_and_backs_off_on_failure() {
    let tz = TimeZone::UTC;
    let t0 = utc_ms(2026, 11, 29, 10, 0, 0);
    let settings = ModelActivationSettings {
        mode: ActivationMode::Auto,
        interval_hours: 1,
        vendors: vec!["qwen".into(), "glm:bigmodel".into()],
    };
    let port = FakePort::new();
    port.set_allowance(
        "qwen",
        ProviderAllowance {
            status: "needs_auth".into(),
            auth: Some("qianwen".into()),
            ..ProviderAllowance::default()
        },
    );
    port.set_allowance("glm:bigmodel", five_hour_allowance("100", None));
    port.set_send_result("glm:bigmodel", Err("Transport".into()));

    let mut engine = ActivationEngine::new();
    engine.tick(&settings, t0, &tz, &port);

    // 未授权的千问在自动模式下绝不盲发。
    assert_eq!(port.sends(), vec!["glm:bigmodel"]);
    assert_eq!(
        engine.snapshot("qwen").unwrap().state,
        FiveHourWindowKind::NeedsAuth
    );
    assert_eq!(
        engine.snapshot("glm:bigmodel").unwrap().last_outcome,
        Some(ActivationOutcome::Failed)
    );

    // 失败退避期内不会重复重打，退避期过后自动重试。
    engine.tick(&settings, t0 + FAILURE_BACKOFF_MS - 1_000, &tz, &port);
    assert_eq!(port.sends().len(), 1);

    port.set_send_result("glm:bigmodel", Ok(()));
    engine.tick(&settings, t0 + FAILURE_BACKOFF_MS, &tz, &port);
    assert_eq!(port.sends().len(), 2);
    assert_eq!(
        engine.snapshot("glm:bigmodel").unwrap().last_outcome,
        Some(ActivationOutcome::Activated)
    );

    // 5 分钟巡检到达前，NeedsAuth 不会每分钟狂刷。
    let q_before = port.query_count();
    engine.tick(&settings, t0 + AUTO_POLL_INTERVAL_MS - 1_000, &tz, &port);
    assert_eq!(port.query_count(), q_before);
}

#[test]
fn scheduled_mode_aligns_to_midnight_skips_active_and_fires_when_idle_or_unknown() {
    let tz = TimeZone::fixed(jiff::tz::offset(8)); // UTC+8
    let settings = ModelActivationSettings {
        mode: ActivationMode::Scheduled,
        interval_hours: 2,
        vendors: vec!["kimi".into(), "qwen".into()],
    };
    let port = FakePort::new();
    let mut engine = ActivationEngine::new();

    // 本地 11:23（UTC 03:23）：不在 10:00 整点 5 分钟宽限窗内，不补发旧整点！
    let local_11_23 = utc_ms(2026, 11, 29, 3, 23, 0);
    let slot = scheduled_slot_at(local_11_23, 2, &tz).unwrap();
    assert_eq!(slot.slot_key, "2026-11-29T10");
    engine.tick(&settings, local_11_23, &tz, &port);
    assert!(port.sends().is_empty());
    assert_eq!(port.query_count(), 0);

    // 本地 12:00:10（UTC 04:00:10）：进入 12:00 整点触发窗！
    // kimi 正在倒计时中 → 跳过！
    // qwen 未授权（NeedsAuth）→ 定时模式不依赖额度接口，照常发激活！
    let local_12_00_10 = utc_ms(2026, 11, 29, 4, 0, 10);
    port.set_allowance(
        "kimi",
        five_hour_allowance("60", Some(local_12_00_10 + 3_600_000)),
    );
    port.set_allowance(
        "qwen",
        ProviderAllowance {
            status: "needs_auth".into(),
            auth: Some("qianwen".into()),
            ..ProviderAllowance::default()
        },
    );
    engine.tick(&settings, local_12_00_10, &tz, &port);
    assert_eq!(port.sends(), vec!["qwen"]);
    assert_eq!(
        engine.snapshot("kimi").unwrap().last_outcome,
        Some(ActivationOutcome::SkippedActive)
    );
    assert_eq!(
        engine.snapshot("qwen").unwrap().last_outcome,
        Some(ActivationOutcome::Activated)
    );

    // 同一 12:00 宽限窗内（12:02:00）再次 tick：幂等不重复触发！
    engine.tick(&settings, local_12_00_10 + 110_000, &tz, &port);
    assert_eq!(port.sends(), vec!["qwen"]);

    // 超过 5 分钟宽限窗（12:05:01）同样不重复。
    engine.tick(&settings, local_12_00_10 + SCHEDULED_GRACE_MS, &tz, &port);
    assert_eq!(port.sends(), vec!["qwen"]);

    // 本地 14:00:05（UTC 06:00:05）：下一整点到达，kimi 已到期（Idle）→ 发送激活！
    let local_14_00_05 = utc_ms(2026, 11, 29, 6, 0, 5);
    port.set_allowance("kimi", five_hour_allowance("100", None));
    port.set_allowance(
        "qwen",
        five_hour_allowance("99", Some(local_14_00_05 + 3 * 3_600_000)),
    );
    engine.tick(&settings, local_14_00_05, &tz, &port);
    assert_eq!(port.sends(), vec!["qwen", "kimi"]);
    assert_eq!(
        engine.snapshot("kimi").unwrap().last_outcome,
        Some(ActivationOutcome::Activated)
    );
    assert_eq!(
        engine.snapshot("qwen").unwrap().last_outcome,
        Some(ActivationOutcome::SkippedActive)
    );
}

#[test]
fn application_persists_activation_settings_across_reopen_and_rejects_unconfigured_vendor() {
    let dir = std::env::temp_dir().join(format!("clat-activation-{}", uuid::Uuid::new_v4()));
    let project_root = dir.join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    let storage_root = dir.join("state");

    let app =
        crate::BootstrapApplication::open(crate::Project::new(&project_root), storage_root.clone())
            .unwrap()
            .authorize_and_mount(crate::ProjectAuthorization::grant())
            .unwrap();

    // 初始视图：默认关闭，且未配 Key 时保存自动模式应被拒绝。
    let initial = app.model_activation_view().unwrap();
    assert_eq!(initial["settings"]["mode"], "off");
    assert!(
        app.save_model_activation(ModelActivationSettings {
            mode: ActivationMode::Auto,
            interval_hours: 1,
            vendors: vec!["kimi".into()],
        })
        .is_err()
    );

    // 为 Kimi 配置 API Key 后，视图自动标记 kimi configured=true 且采用最轻伴生模型 kimi-for-coding。
    app.select_model_preset("k3.1-pro", Some("sk-kimi-test".into()), None)
        .unwrap();
    let view = app.model_activation_view().unwrap();
    let kimi_row = view["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "kimi")
        .expect("kimi vendor row");
    assert_eq!(kimi_row["configured"], true);
    assert_eq!(kimi_row["model"], "kimi-for-coding");
    assert_eq!(kimi_row["quota_ready"], true);

    // 保存定时每 3 小时整点激活策略。
    let saved = ModelActivationSettings {
        mode: ActivationMode::Scheduled,
        interval_hours: 3,
        vendors: vec!["kimi".into()],
    };
    app.save_model_activation(saved.clone()).unwrap();
    app.close().unwrap();

    // 重新打开同一存储根，验证 settings.json 完整保留策略。
    let reopened =
        crate::BootstrapApplication::open(crate::Project::new(&project_root), storage_root)
            .unwrap()
            .authorize_and_mount(crate::ProjectAuthorization::grant())
            .unwrap();
    let after = reopened.model_activation_view().unwrap();
    assert_eq!(after["settings"]["mode"], "scheduled");
    assert_eq!(after["settings"]["interval_hours"], 3);
    assert_eq!(after["settings"]["vendors"], serde_json::json!(["kimi"]));
    reopened.close().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn activation_lists_only_the_chosen_entry_and_keeps_the_other_key() {
    let dir = std::env::temp_dir().join(format!("clat-activation-entry-{}", uuid::Uuid::new_v4()));
    let project_root = dir.join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    let app =
        crate::BootstrapApplication::open(crate::Project::new(&project_root), dir.join("state"))
            .unwrap()
            .authorize_and_mount(crate::ProjectAuthorization::grant())
            .unwrap();

    app.select_model_preset(
        "va-doubao-seed-2.1-lite",
        Some("shared-va-key".into()),
        Some("coding"),
    )
    .unwrap();
    app.set_model_preset_entry("agent", Some("shared-va-key".into()))
        .unwrap();
    let view = app.model_activation_view().unwrap();
    assert_eq!(listed_ids(&view, "va:"), vec!["va:agent"]);
    assert_eq!(api_key(&app, VA_CODING), Some("shared-va-key".into()));
    assert_eq!(api_key(&app, VA_AGENT), Some("shared-va-key".into()));
    assert!(save_activation(&app, &["va:coding"]).is_err());
    save_activation(&app, &["va:agent"]).unwrap();

    app.select_model_preset("glm-5.3", Some("bigmodel-key".into()), Some("bigmodel"))
        .unwrap();
    app.set_model_preset_entry("zai", Some("zai-key".into()))
        .unwrap();
    let view = app.model_activation_view().unwrap();
    assert_eq!(listed_ids(&view, "glm:"), vec!["glm:zai"]);
    assert_eq!(listed_ids(&view, "va:"), vec!["va:agent"]);
    assert_eq!(api_key(&app, GLM_BIGMODEL), Some("bigmodel-key".into()));
    assert_eq!(api_key(&app, GLM_ZAI), Some("zai-key".into()));

    app.set_model_preset_entry("bigmodel", None).unwrap();
    save_activation(&app, &["glm:bigmodel"]).unwrap();
    app.set_model_preset_entry("zai", None).unwrap();
    let hidden = app.model_activation_view().unwrap();
    assert_eq!(listed_ids(&hidden, "glm:"), vec!["glm:zai"]);
    assert!(!chosen_vendors(&hidden).contains(&"glm:bigmodel".to_owned()));
    app.set_model_preset_entry("bigmodel", None).unwrap();
    let restored = app.model_activation_view().unwrap();
    assert_eq!(listed_ids(&restored, "glm:"), vec!["glm:bigmodel"]);
    assert_eq!(chosen_vendors(&restored), vec!["glm:bigmodel"]);
    assert_eq!(api_key(&app, GLM_ZAI), Some("zai-key".into()));
    assert_eq!(api_key(&app, VA_CODING), Some("shared-va-key".into()));
    assert_eq!(api_key(&app, VA_AGENT), Some("shared-va-key".into()));

    app.close().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

const VA_CODING: &str = "https://ark.cn-beijing.volces.com/api/coding/v3";
const VA_AGENT: &str = "https://ark.cn-beijing.volces.com/api/plan/v3";
const GLM_BIGMODEL: &str = "https://open.bigmodel.cn/api/coding/paas/v4";
const GLM_ZAI: &str = "https://api.z.ai/api/coding/paas/v4";

fn api_key(app: &crate::TrustedProjectApplication, endpoint: &str) -> Option<String> {
    app.vendor_key(crate::ModelProtocol::OpenAiCompatible, endpoint)
        .and_then(|keys| keys.value(0).map(str::to_owned))
}

fn save_activation(
    app: &crate::TrustedProjectApplication,
    vendors: &[&str],
) -> Result<(), crate::ApplicationError> {
    app.save_model_activation(ModelActivationSettings {
        mode: ActivationMode::Auto,
        interval_hours: 1,
        vendors: vendors.iter().map(|id| (*id).to_owned()).collect(),
    })
}

fn chosen_vendors(view: &serde_json::Value) -> Vec<String> {
    view["settings"]["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect()
}

fn listed_ids(view: &serde_json::Value, prefix: &str) -> Vec<String> {
    view["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .filter(|id| id.starts_with(prefix))
        .map(str::to_owned)
        .collect()
}
