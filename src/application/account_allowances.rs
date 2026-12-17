//! Read-only Host summary for configured provider accounts.
use super::console_quota::{ConsoleQuota, console_credential_provider, console_provider};
use super::run_execution::handoff_models::allowance_provider;
use super::*;
use crate::providers::{AllowanceItem, ProviderAllowance};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

mod tray_reuse;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct AccountAllowance {
    pub provider: String,
    /// The window the rest of CLAT still treats as the account's reading.
    pub item: Option<AllowanceItem>,
    /// Every 5-hour and 7-day window the status panel can show.
    #[serde(default)]
    pub windows: Vec<AllowanceItem>,
}

impl AccountAllowance {
    /// Use the same catalog data and first occurrence as the Models settings page.
    pub fn model_catalog_vendor(&self) -> Option<(usize, &'static str)> {
        let provider = vendor_provider(&self.provider);
        crate::presets::MODEL_PRESETS
            .iter()
            .enumerate()
            .find(|(_, preset)| {
                console_provider(preset.endpoint)
                    .or_else(|| {
                        crate::providers::direct_allowance_provider_for_endpoint(preset.endpoint)
                    })
                    .map(vendor_provider)
                    == Some(provider)
            })
            .map(|(position, preset)| (position, preset.vendor))
    }
}

fn vendor_provider(provider: &str) -> &str {
    // The Models page groups both Qwen entry points under Qwen Token Plan
    // and both VA plan entries under VA Coding Plan.
    match provider {
        "qianwen" => "bailian",
        "volcengine-agent" => "volcengine",
        other => other,
    }
}

type Route = (crate::ModelConfig, crate::ProviderCredentials);

pub(crate) struct AccountAllowances {
    accounts: BTreeMap<&'static str, Vec<Route>>,
    /// The storage root and what each vendor row reads (`account_identity`).
    root: std::path::PathBuf,
    identities: BTreeMap<&'static str, [u8; 32]>,
    console: ConsoleQuota,
    monitor: Option<Arc<dyn MonitorService>>,
}

impl TrustedProjectApplication {
    pub(crate) fn account_allowances(&self) -> Result<AccountAllowances, ApplicationError> {
        let routes = std::iter::once(self.model_state()?).chain(
            self.configured_model_routes()?
                .map(|(_, config, keys)| (config, keys)),
        );
        let accounts = configured_accounts(routes, &self.control);
        Ok(AccountAllowances {
            root: self.control.root_path().to_path_buf(),
            identities: account_identities(&accounts, &self.control),
            accounts,
            console: self.console_quota(),
            monitor: self.monitor.clone(),
        })
    }
}

fn configured_accounts(
    routes: impl IntoIterator<Item = Route>,
    control: &ControlStorage,
) -> BTreeMap<&'static str, Vec<Route>> {
    let mut seen = HashSet::new();
    let mut accounts = BTreeMap::<_, Vec<_>>::new();
    for (config, keys) in routes {
        let Some(provider) = allowance_provider(&config, &keys, control) else {
            continue;
        };
        let identity = if console_provider(&config.endpoint).is_some() {
            (provider, String::new(), String::new())
        } else {
            let Ok(url) = url::Url::parse(&config.endpoint) else {
                continue;
            };
            let key = keys.value(0).unwrap_or_default().trim();
            (provider, url.origin().ascii_serialization(), key.to_owned())
        };
        if seen.insert(identity) {
            accounts
                .entry(vendor_provider(provider))
                .or_default()
                .push((config, keys));
        }
    }
    accounts
}

impl AccountAllowances {
    /// The tray's display query. A vendor that answered within the last ten
    /// seconds is reused for the same account; every other vendor is read now.
    /// CLAT's own checks (the refresh after a run, Goal admission, window
    /// activation) read providers directly and never come here.
    pub(crate) fn refresh(self) -> Vec<AccountAllowance> {
        self.refresh_with_clock(std::time::Instant::now)
    }

    fn refresh_with_clock(
        self,
        now: impl Fn() -> std::time::Instant + Sync,
    ) -> Vec<AccountAllowance> {
        // Different providers can answer independently. Reusing their quota readers
        // keeps provider I/O outside the application and Host routing locks.
        let mut rows = tray_reuse::reusable_at(&self.root, &self.identities, now());
        std::thread::scope(|scope| {
            let reader = &self;
            let clock = &now;
            let pending = self
                .accounts
                .iter()
                .filter(|entry| !rows.contains_key(*entry.0))
                .map(|entry| {
                    let vendor: &'static str = entry.0;
                    let routes: &[Route] = entry.1;
                    scope.spawn(move || {
                        let (row, cacheable) = reader.read_provider(vendor, routes);
                        // 在单个供应商响应返回当下记录时刻，避免慢供应商阻塞 join 时拉长快供应商的缓存窗口。
                        let read_at = clock();
                        (vendor, row, cacheable, read_at)
                    })
                })
                .collect::<Vec<_>>();
            for worker in pending {
                let (vendor, row, cacheable, read_at) = worker.join().expect("allowance worker");
                if cacheable {
                    tray_reuse::store_at(
                        &self.root,
                        vendor,
                        self.identities[vendor],
                        &row,
                        read_at,
                    );
                }
                rows.insert(vendor, row);
            }
        });
        self.accounts
            .keys()
            .filter_map(|vendor| rows.remove(*vendor))
            .collect()
    }

    fn read_provider(&self, provider: &'static str, routes: &[Route]) -> (AccountAllowance, bool) {
        let values: Vec<ProviderAllowance> = routes
            .iter()
            .map(|(config, keys)| {
                if let Some(console) = console_provider(&config.endpoint) {
                    self.console
                        .wait_for_allowance(console, true, &crate::CancelToken::new())
                } else {
                    self.monitor.as_ref().map_or_else(
                        || ProviderAllowance::state("unavailable"),
                        |monitor| monitor.goal_allowance(config, keys, true),
                    )
                }
            })
            .collect();
        // 同厂商存在多条路由时，仅当全部路由均可读且产生有效值才允许缓存，避免部分失败被静默复用 10 秒。
        let all_available =
            !values.is_empty() && values.iter().all(|value| value.status == "available");
        let windows = display_windows(provider, &values);
        let item = summary(values);
        let cacheable = all_available && item.is_some();
        (
            AccountAllowance {
                provider: provider.into(),
                item,
                windows,
            },
            cacheable,
        )
    }
}

fn account_identities(
    accounts: &BTreeMap<&'static str, Vec<Route>>,
    control: &ControlStorage,
) -> BTreeMap<&'static str, [u8; 32]> {
    accounts
        .iter()
        .map(|(&vendor, routes)| (vendor, account_identity(routes, control)))
        .collect()
}

/// What one vendor row reads: providers, endpoints, keys and console
/// credentials. A replaced key or another console account is a different
/// account, so its earlier row is never reused.
fn account_identity(routes: &[Route], control: &ControlStorage) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut facts = routes
        .iter()
        .map(|(config, keys)| match console_provider(&config.endpoint) {
            Some(console) => (
                console.to_owned(),
                "console".to_owned(),
                control
                    .read_console_credential(console_credential_provider(console))
                    .ok()
                    .flatten()
                    .map(|row| row.blob)
                    .unwrap_or_default(),
            ),
            None => direct_account(config, keys),
        })
        .collect::<Vec<_>>();
    // 归一化路由顺序，防止切换当前激活模型导致同厂商多路由哈希漂移。
    facts.sort();
    Sha256::digest(serde_json::to_vec(&facts).expect("serializable account facts")).into()
}

fn direct_account(
    config: &crate::ModelConfig,
    keys: &crate::ProviderCredentials,
) -> (String, String, String) {
    let provider = crate::providers::goal_direct_allowance_provider(config).unwrap_or_default();
    let origin = url::Url::parse(&config.endpoint)
        .ok()
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default();
    (
        provider.to_owned(),
        origin,
        keys.value(0).unwrap_or_default().trim().to_owned(),
    )
}

fn summary(values: impl IntoIterator<Item = ProviderAllowance>) -> Option<AllowanceItem> {
    let mut balance = None;
    let mut quota: Option<(f64, AllowanceItem)> = None;
    let rank = |percent: f64, item: &AllowanceItem| {
        (
            item.window_hours != Some(5),
            percent,
            item.reset_at.unwrap_or(u64::MAX),
        )
    };
    for item in values
        .into_iter()
        .filter(|value| value.status == "available")
        .flat_map(|value| value.items)
    {
        let Ok(number) = item.value.parse::<f64>() else {
            continue;
        };
        if !number.is_finite() {
            continue;
        }
        match (item.kind.as_str(), item.unit.as_deref()) {
            ("quota", Some("%")) if (0.0..=100.0).contains(&number) => {
                if quota
                    .as_ref()
                    .is_none_or(|(old, current)| rank(number, &item) < rank(*old, current))
                {
                    quota = Some((number, item));
                }
            }
            ("money", Some(unit)) if !unit.is_empty() && balance.is_none() => {
                balance = Some(item);
            }
            _ => {}
        }
    }
    quota.map(|(_, item)| item).or(balance)
}

/// Five-hour and seven-day windows are both shown. Kimi Coding Plan is the
/// exception: every other coding plan's long window is weekly, and Kimi's is
/// monthly, so its 30-day meter stays beside the five-hour meter. A provider
/// with neither keeps its other percentage windows, or its balance when it
/// has no percentage.
fn display_windows(provider: &str, values: &[ProviderAllowance]) -> Vec<AllowanceItem> {
    let mut paired = Vec::new();
    let mut other = Vec::new();
    let mut balance = None;
    for item in values
        .iter()
        .filter(|value| value.status == "available")
        .flat_map(|value| value.items.iter())
    {
        let Ok(number) = item.value.parse::<f64>() else {
            continue;
        };
        if !number.is_finite() {
            continue;
        }
        match (item.kind.as_str(), item.unit.as_deref()) {
            ("quota", Some("%")) if (0.0..=100.0).contains(&number) => {
                let bucket = if matches!(item.window_hours, Some(5) | Some(168)) {
                    &mut paired
                } else {
                    &mut other
                };
                remember(bucket, item);
            }
            ("money", Some(unit)) if !unit.is_empty() && balance.is_none() => {
                balance = Some(item.clone());
            }
            _ => {}
        }
    }
    if provider == "kimi" {
        if let Some(month) = other.iter().find(|item| item.window_hours == Some(720)) {
            remember(&mut paired, month);
        }
    }
    let mut shown = if paired.is_empty() { other } else { paired };
    shown.sort_by_key(|item| item.window_hours.unwrap_or(u64::MAX));
    if shown.is_empty() {
        balance.into_iter().collect()
    } else {
        shown
    }
}

fn remember(bucket: &mut Vec<AllowanceItem>, item: &AllowanceItem) {
    if let Some(found) = bucket
        .iter_mut()
        .find(|old| old.window_hours == item.window_hours)
    {
        if tighter(item, found) {
            *found = item.clone();
        }
    } else {
        bucket.push(item.clone());
    }
}

fn tighter(item: &AllowanceItem, current: &AllowanceItem) -> bool {
    let rank = |row: &AllowanceItem| {
        let percent = row.value.parse::<f64>().unwrap_or(f64::MAX).to_bits();
        (percent, row.reset_at.unwrap_or(u64::MAX))
    };
    rank(item) < rank(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ModelConfig, ProviderCredentials};

    #[test]
    fn account_allowance_keeps_reset_attached_to_the_limiting_window() {
        let quota = |value: &str, reset_at| AllowanceItem {
            kind: "quota".into(),
            value: value.into(),
            unit: Some("%".into()),
            reset_at: Some(reset_at),
            ..Default::default()
        };
        let tightest = quota("18", 42);
        let item = summary([ProviderAllowance {
            status: "available".into(),
            items: vec![quota("99", 23), tightest.clone(), quota("18", 81)],
            ..Default::default()
        }]);
        assert_eq!(item, Some(tightest));
    }

    #[test]
    fn account_allowance_prefers_the_five_hour_window_over_a_lower_monthly_balance() {
        let allowance = ProviderAllowance {
            status: "available".into(),
            items: [
                (5, "99", 1_790_018_000_000),
                (168, "68", 1_790_604_800_000),
                (720, "43", 1_792_592_000_000),
            ]
            .into_iter()
            .map(|(window, percent, reset)| AllowanceItem {
                kind: "quota".into(),
                value: percent.into(),
                unit: Some("%".into()),
                reset_at: Some(reset),
                window_hours: Some(window),
            })
            .collect(),
            ..Default::default()
        };
        let shown = summary([allowance]).unwrap();
        assert_eq!(shown.window_hours, Some(5));
        assert_eq!(shown.value, "99");
        assert_eq!(shown.reset_at, Some(1_790_018_000_000));
    }

    #[test]
    fn tray_panel_keeps_both_the_five_hour_and_seven_day_windows() {
        let allowance = |windows: &[(u64, &str)]| ProviderAllowance {
            status: "available".into(),
            items: windows
                .iter()
                .map(|(window, percent)| AllowanceItem {
                    kind: "quota".into(),
                    value: (*percent).into(),
                    unit: Some("%".into()),
                    window_hours: Some(*window),
                    reset_at: Some(1),
                })
                .collect(),
            ..Default::default()
        };
        let hours = |provider: &str, windows: &[(u64, &str)]| {
            display_windows(provider, &[allowance(windows)])
                .iter()
                .map(|item| item.window_hours)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            hours("glm", &[(5, "99"), (168, "68"), (720, "43")]),
            vec![Some(5), Some(168)]
        );
        // The same 5h + 30-day pair is Kimi's real second limit. A weekly
        // vendor with that shape keeps only the five-hour meter.
        let kimi = display_windows("kimi", &[allowance(&[(5, "88"), (720, "41")])]);
        assert_eq!(
            kimi.iter()
                .map(|item| (item.window_hours, item.value.as_str()))
                .collect::<Vec<_>>(),
            vec![(Some(5), "88"), (Some(720), "41")]
        );
        assert_eq!(hours("glm", &[(5, "88"), (720, "41")]), vec![Some(5)]);
        assert_eq!(hours("tencent", &[(720, "43")]), vec![Some(720)]);
    }

    #[test]
    fn account_allowance_vendor_names_and_order_follow_model_catalog() {
        let vendor = |provider: &str| {
            AccountAllowance {
                provider: provider.into(),
                item: None,
                windows: Vec::new(),
            }
            .model_catalog_vendor()
            .unwrap()
        };
        let mut rows = [
            "opencode",
            "tencent",
            "qianwen",
            "kimi",
            "glm",
            "deepseek",
            "minimax",
            "volcengine",
        ]
        .map(vendor);
        rows.sort();
        // Every catalog vendor is quota-wired (direct key or console
        // credential); the fixture above must enumerate one provider per
        // vendor, and the sorted rows follow the catalog order.
        let mut expected: Vec<&'static str> = Vec::new();
        for preset in crate::presets::MODEL_PRESETS {
            let quota_wired = console_provider(preset.endpoint)
                .or_else(|| {
                    crate::providers::direct_allowance_provider_for_endpoint(preset.endpoint)
                })
                .is_some();
            if quota_wired && !expected.contains(&preset.vendor) {
                expected.push(preset.vendor);
            }
        }
        assert_eq!(rows.map(|(_, name)| name).as_slice(), expected.as_slice());
        assert_eq!(vendor("qianwen"), vendor("bailian"));
        // VA Agent Plan 读数（volcengine-agent）同归 VA Coding Plan 行
        //（2026-12-05 双入口；同一厂商一行，tray 不丢该读数）。
        assert_eq!(vendor("volcengine-agent"), vendor("volcengine"));
    }

    #[test]
    fn account_allowance_discovers_inactive_presets_and_deduplicates_models() {
        let (storage, root) = crate::test_support::roots("tray-allowance-accounts");
        std::fs::create_dir_all(&root).unwrap();
        let app =
            super::super::BootstrapApplication::open(crate::Project::new(&root), storage.clone())
                .unwrap()
                .authorize_and_mount(crate::ProjectAuthorization::grant())
                .unwrap();
        let config = crate::ModelConfig {
            endpoint: "https://api.deepseek.com/v1".into(),
            ..Default::default()
        };
        let mut keys = crate::ProviderCredentials::for_protocol(config.protocol);
        keys.set_value(0, "deepseek-fixture".into());
        app.config.save_model_state(&config, &keys).unwrap();
        app.config.save_profile("another", &config, &keys).unwrap();
        let kimi =
            crate::presets::vendor_credential_slot("https://api.kimi.com/coding/v1").unwrap();
        keys.set_value(0, "kimi-fixture".into());
        app.config.upsert_vendor_key(kimi, &keys).unwrap();
        let accounts = app.account_allowances().unwrap().accounts;
        assert_eq!(
            accounts.keys().copied().collect::<Vec<_>>(),
            ["deepseek", "kimi"]
        );
        assert_eq!(accounts["deepseek"].len(), 1);
        assert_eq!(accounts["kimi"].len(), 1);
        drop(app);
        crate::test_support::cleanup_tree(&storage);
        crate::test_support::cleanup_tree(&root);
    }

    const DEEPSEEK: &str = "https://api.deepseek.com/v1";
    const KIMI: &str = "https://api.kimi.com/coding/v1";
    const GLM_BIGMODEL: &str = "https://open.bigmodel.cn/api/coding/paas/v4";
    const GLM_ZAI: &str = "https://api.z.ai/api/coding/paas/v4";
    const TENCENT: &str = "https://tokenhub.tencentmaas.com/v1";

    /// Records every allowance read instead of contacting a provider. A vendor
    /// in `failing` or an endpoint in `failing_endpoints` answers that its
    /// allowance could not be read.
    #[derive(Default)]
    struct TrayMonitor {
        reads: std::sync::Mutex<Vec<&'static str>>,
        failing: Vec<&'static str>,
        failing_endpoints: Vec<&'static str>,
        on_read: Option<Arc<dyn Fn(&'static str) + Send + Sync>>,
    }

    impl crate::plugins::services::MonitorService for TrayMonitor {
        fn goal_allowance(
            &self,
            config: &ModelConfig,
            _: &ProviderCredentials,
            _: bool,
        ) -> ProviderAllowance {
            let vendor = crate::providers::goal_direct_allowance_provider(config)
                .expect("direct allowance vendor");
            self.reads.lock().expect("tray reads").push(vendor);
            if let Some(hook) = &self.on_read {
                hook(vendor);
            }
            if self.failing.contains(&vendor)
                || self
                    .failing_endpoints
                    .iter()
                    .any(|endpoint| *endpoint == config.endpoint)
            {
                return ProviderAllowance::state("failed");
            }
            ProviderAllowance {
                status: "available".into(),
                items: vec![AllowanceItem {
                    kind: "quota".into(),
                    value: "42".into(),
                    unit: Some("%".into()),
                    window_hours: Some(5),
                    ..Default::default()
                }],
                ..Default::default()
            }
        }
        fn configure(&self, _: ModelConfig, _: ProviderCredentials) {}
        fn subscribe(&self, _: mpsc::Sender<ApplicationEvent>) {}
        fn refresh(&self) {}
        fn refresh_account(&self, _: &ModelConfig, _: &ProviderCredentials) {}
    }

    fn add_vendor(app: &TrustedProjectApplication, endpoint: &str, key: &str) {
        let config = ModelConfig {
            endpoint: endpoint.into(),
            ..Default::default()
        };
        let mut keys = ProviderCredentials::for_protocol(config.protocol);
        keys.set_value(0, key.into());
        if endpoint == KIMI {
            let slot = crate::presets::vendor_credential_slot(endpoint).unwrap();
            app.config.upsert_vendor_key(slot, &keys).unwrap();
        } else {
            app.config.save_model_state(&config, &keys).unwrap();
        }
    }

    fn save_profile_route(app: &TrustedProjectApplication, name: &str, endpoint: &str, key: &str) {
        let config = ModelConfig {
            endpoint: endpoint.into(),
            ..Default::default()
        };
        let mut keys = ProviderCredentials::for_protocol(config.protocol);
        keys.set_value(0, key.into());
        app.config.save_profile(name, &config, &keys).unwrap();
    }

    /// 测试用确定性单调时钟：只在基准 `Instant` 上做前向加法，规避低开机时长下溢与墙钟抖动。
    struct FakeClock {
        base: std::time::Instant,
        offset_ms: std::sync::atomic::AtomicU64,
    }

    impl FakeClock {
        fn new() -> Self {
            Self {
                base: std::time::Instant::now(),
                offset_ms: std::sync::atomic::AtomicU64::new(0),
            }
        }

        fn now(&self) -> std::time::Instant {
            let ms = self.offset_ms.load(std::sync::atomic::Ordering::SeqCst);
            self.base + std::time::Duration::from_millis(ms)
        }

        fn set_ms(&self, ms: u64) {
            self.offset_ms
                .store(ms, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// A mounted project whose tray query reaches providers only through the
    /// recording monitor.
    struct Tray {
        app: TrustedProjectApplication,
        storage: std::path::PathBuf,
        root: std::path::PathBuf,
        monitor: Arc<TrayMonitor>,
    }

    impl Tray {
        fn open(name: &str, endpoints: &[&str], failing: &[&'static str]) -> Self {
            Self::open_with_monitor(
                name,
                endpoints,
                TrayMonitor {
                    failing: failing.to_vec(),
                    ..Default::default()
                },
            )
        }

        fn open_with_monitor(name: &str, endpoints: &[&str], monitor: TrayMonitor) -> Self {
            let (storage, root) = crate::test_support::roots(name);
            std::fs::create_dir_all(&root).unwrap();
            let mut app = super::super::BootstrapApplication::open(
                crate::Project::new(&root),
                storage.clone(),
            )
            .unwrap()
            .authorize_and_mount(crate::ProjectAuthorization::grant())
            .unwrap();
            for endpoint in endpoints {
                add_vendor(&app, endpoint, &format!("{endpoint}-fixture"));
            }
            let monitor = Arc::new(monitor);
            app.monitor = Some(monitor.clone());
            Self {
                app,
                storage,
                root,
                monitor,
            }
        }

        fn refresh(&self) -> Vec<AccountAllowance> {
            self.app.account_allowances().unwrap().refresh()
        }

        fn refresh_with_clock(
            &self,
            now: impl Fn() -> std::time::Instant + Sync,
        ) -> Vec<AccountAllowance> {
            self.app
                .account_allowances()
                .unwrap()
                .refresh_with_clock(now)
        }

        fn reads(&self, vendor: &str) -> usize {
            self.monitor
                .reads
                .lock()
                .expect("tray reads")
                .iter()
                .filter(|read| **read == vendor)
                .count()
        }

        fn close(self) {
            drop(self.app);
            crate::test_support::cleanup_tree(&self.storage);
            crate::test_support::cleanup_tree(&self.root);
        }
    }

    fn shown<'a>(rows: &'a [AccountAllowance], vendor: &str) -> Option<&'a str> {
        rows.iter()
            .find(|row| row.provider == vendor)?
            .item
            .as_ref()
            .map(|item| item.value.as_str())
    }

    /// Opening the tray again within ten seconds does not query a vendor that
    /// answered the first time.
    #[test]
    fn tray_allowance_reuses_a_successful_vendor_read_within_ten_seconds() {
        let tray = Tray::open("tray-allowance-reuse", &[DEEPSEEK], &[]);
        let first = tray.refresh();
        let second = tray.refresh();
        assert_eq!(tray.reads("deepseek"), 1);
        assert_eq!(second, first);
        assert_eq!(shown(&second, "deepseek"), Some("42"));
        tray.close();
    }

    /// Only a successful read is reused. A vendor that could not be read is
    /// read again by the next opening, while the vendor that answered is not.
    #[test]
    fn tray_allowance_reads_again_a_vendor_that_could_not_be_read() {
        let tray = Tray::open("tray-allowance-unreadable", &[DEEPSEEK, KIMI], &["kimi"]);
        let first = tray.refresh();
        let second = tray.refresh();
        assert_eq!(tray.reads("deepseek"), 1);
        assert_eq!(tray.reads("kimi"), 2);
        assert_eq!(shown(&first, "kimi"), None);
        assert_eq!(shown(&second, "kimi"), None);
        assert_eq!(shown(&second, "deepseek"), Some("42"));
        tray.close();
    }

    /// A replaced key is a different account and is read again at once.
    #[test]
    fn tray_allowance_reads_again_for_a_replaced_account() {
        let tray = Tray::open("tray-allowance-replaced-key", &[DEEPSEEK], &[]);
        tray.refresh();
        add_vendor(&tray.app, DEEPSEEK, "another-account-fixture");
        tray.refresh();
        assert_eq!(tray.reads("deepseek"), 2);
        tray.close();
    }

    /// A vendor configured after a successful read is read by the next opening;
    /// the vendor that already answered is not queried again.
    #[test]
    fn tray_allowance_reads_a_vendor_configured_after_a_successful_read() {
        let tray = Tray::open("tray-allowance-added-vendor", &[DEEPSEEK], &[]);
        tray.refresh();
        add_vendor(&tray.app, KIMI, "kimi-fixture");
        let rows = tray.refresh();
        assert_eq!(tray.reads("deepseek"), 1);
        assert_eq!(tray.reads("kimi"), 1);
        assert_eq!(shown(&rows, "kimi"), Some("42"));
        tray.close();
    }

    /// The window is ten seconds: a read from 9.999 seconds ago is still
    /// reused, one from 10.000 seconds ago is read again.
    #[test]
    fn tray_allowance_reuses_a_read_for_exactly_ten_seconds() {
        let tray = Tray::open("tray-allowance-window", &[DEEPSEEK], &[]);
        let clock = FakeClock::new();
        tray.refresh_with_clock(|| clock.now());
        assert_eq!(tray.reads("deepseek"), 1);
        clock.set_ms(9_999);
        tray.refresh_with_clock(|| clock.now());
        assert_eq!(tray.reads("deepseek"), 1);
        clock.set_ms(10_000);
        tray.refresh_with_clock(|| clock.now());
        assert_eq!(tray.reads("deepseek"), 2);
        tray.close();
    }

    /// 慢供应商不得拉长同批次更早返回供应商的 10 秒复用窗口，且乱序落库不得驱逐较新条目。
    #[test]
    fn tray_allowance_stamps_each_vendor_when_it_answers_not_after_slow_peers() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Condvar, Mutex};
        use std::time::Duration;

        let clock = Arc::new(FakeClock::new());
        let kimi_done = Arc::new(AtomicBool::new(false));
        let kimi_stamped = Arc::new((Mutex::new(false), Condvar::new()));

        let hook_clock = Arc::clone(&clock);
        let hook_kimi_done = Arc::clone(&kimi_done);
        let hook_kimi_stamped = Arc::clone(&kimi_stamped);
        let tray = Tray::open_with_monitor(
            "tray-allowance-slow-peer",
            &[DEEPSEEK, KIMI],
            TrayMonitor {
                on_read: Some(Arc::new(move |vendor| {
                    if vendor == "kimi" {
                        hook_kimi_done.store(true, Ordering::SeqCst);
                    } else if vendor == "deepseek" {
                        let (lock, cvar) = &*hook_kimi_stamped;
                        let deadline = std::time::Instant::now() + Duration::from_secs(5);
                        let mut done = lock.lock().expect("kimi stamp lock");
                        while !*done {
                            let remaining =
                                deadline.saturating_duration_since(std::time::Instant::now());
                            if remaining.is_zero() {
                                break;
                            }
                            let (guard, timeout) =
                                cvar.wait_timeout(done, remaining).expect("kimi stamp wait");
                            done = guard;
                            if timeout.timed_out() {
                                break;
                            }
                        }
                        assert!(
                            *done,
                            "kimi stamp was not recorded before the deepseek read continued"
                        );
                        // deepseek 在 kimi 已经记录 t=0 之后又耗时 12 秒才返回。
                        hook_clock.set_ms(12_000);
                    }
                })),
                ..Default::default()
            },
        );

        tray.refresh_with_clock(|| {
            let now = clock.now();
            if kimi_done.load(Ordering::SeqCst) {
                let (lock, cvar) = &*kimi_stamped;
                let mut stamped = lock.lock().expect("kimi stamp lock");
                if !*stamped {
                    *stamped = true;
                    cvar.notify_all();
                }
            }
            now
        });
        assert_eq!(tray.reads("deepseek"), 1);
        assert_eq!(tray.reads("kimi"), 1);

        // 在 t = 12.1s 再次打开托盘：deepseek 仅过 0.1s 应复用；kimi 已过 12.1s 必须重查。
        clock.set_ms(12_100);
        tray.refresh_with_clock(|| clock.now());
        assert_eq!(tray.reads("deepseek"), 1);
        assert_eq!(tray.reads("kimi"), 2);
        tray.close();
    }

    /// 同厂商存在多条路由且部分失败时，当次仍展示成功路由的值，但不得将不完整汇总缓存 10 秒。
    #[test]
    fn tray_allowance_does_not_cache_partial_failure_under_multi_route_vendor() {
        let tray = Tray::open_with_monitor(
            "tray-allowance-partial-vendor",
            &[GLM_BIGMODEL],
            TrayMonitor {
                failing_endpoints: vec![GLM_ZAI],
                ..Default::default()
            },
        );
        save_profile_route(&tray.app, "glm-zai", GLM_ZAI, "zai-fixture");

        let first = tray.refresh();
        assert_eq!(shown(&first, "glm"), Some("42"));
        assert_eq!(tray.reads("glm"), 2);

        let second = tray.refresh();
        assert_eq!(shown(&second, "glm"), Some("42"));
        assert_eq!(tray.reads("glm"), 4);
        tray.close();
    }

    /// 同厂商存在多条路由时，切换当前激活模型不应因路由顺序颠倒导致无意义缓存失效。
    #[test]
    fn tray_allowance_identity_is_stable_across_active_model_switch_for_multi_route_vendor() {
        let tray = Tray::open("tray-allowance-route-order", &[GLM_BIGMODEL], &[]);
        save_profile_route(&tray.app, "glm-bigmodel", GLM_BIGMODEL, "bigmodel-fixture");
        save_profile_route(&tray.app, "glm-zai", GLM_ZAI, "zai-fixture");
        add_vendor(&tray.app, GLM_BIGMODEL, "bigmodel-fixture");

        let clock = FakeClock::new();
        tray.refresh_with_clock(|| clock.now());
        assert_eq!(tray.reads("glm"), 2);

        // 切换到同一厂商另一入口作为激活模型，账号集合不变，窗口内应继续命中缓存。
        add_vendor(&tray.app, GLM_ZAI, "zai-fixture");
        clock.set_ms(5_000);
        tray.refresh_with_clock(|| clock.now());
        assert_eq!(tray.reads("glm"), 2);
        tray.close();
    }

    /// 替换控制台账号凭据后，对应 vendor 的账号身份必须变化并立即跳过 10 秒复用。
    #[test]
    fn tray_allowance_invalidates_reuse_when_console_account_changes() {
        let tray = Tray::open("tray-allowance-console-account", &[TENCENT], &[]);
        tray.app
            .console_set_tencent_key("tencent-id-1", "tencent-secret-1")
            .unwrap();
        let first = tray.app.account_allowances().unwrap();
        let id_first = first.identities["tencent"];
        let base = std::time::Instant::now();
        let sample = AccountAllowance {
            provider: "tencent".into(),
            item: Some(AllowanceItem {
                kind: "quota".into(),
                value: "88".into(),
                unit: Some("%".into()),
                window_hours: Some(5),
                ..Default::default()
            }),
            windows: Vec::new(),
        };
        tray_reuse::store_at(&first.root, "tencent", id_first, &sample, base);
        assert_eq!(
            tray_reuse::reusable_at(
                &first.root,
                &first.identities,
                base + std::time::Duration::from_secs(5),
            )
            .get("tencent"),
            Some(&sample)
        );

        tray.app
            .console_set_tencent_key("tencent-id-2", "tencent-secret-2")
            .unwrap();
        let second = tray.app.account_allowances().unwrap();
        assert_ne!(second.identities["tencent"], id_first);
        assert!(
            tray_reuse::reusable_at(
                &second.root,
                &second.identities,
                base + std::time::Duration::from_secs(5),
            )
            .is_empty()
        );
        tray.close();
    }
}
