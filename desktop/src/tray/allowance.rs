//! Cached provider allowances for the status panel. Reads stay off the UI thread.
use clat_core::client_ports::host::{AccountAllowance, HostClient};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

#[derive(Default)]
pub(crate) struct State(Mutex<View>);

#[derive(Default)]
struct View {
    instance: Option<String>,
    rows: Option<Vec<AccountAllowance>>,
    version: Option<String>,
    busy: Option<bool>,
    refreshing: bool,
}

pub(crate) struct Sample {
    pub rows: Option<Vec<AccountAllowance>>,
    pub version: Option<String>,
    pub busy: Option<bool>,
}

/// Point the cache at the current Host. A new instance drops the previous answer.
pub(crate) fn attach(app: &AppHandle, instance: Option<&str>) -> bool {
    let state = app.state::<State>();
    let mut view = state.0.lock().expect("tray allowances");
    let changed = view.instance.as_deref() != instance;
    if changed {
        view.instance = instance.map(str::to_owned);
        view.rows = None;
        view.version = None;
        view.busy = None;
        view.refreshing = false;
    }
    changed && instance.is_some()
}

pub(crate) fn sample(app: &AppHandle) -> Sample {
    let state = app.state::<State>();
    let view = state.0.lock().expect("tray allowances");
    Sample {
        rows: view.rows.clone(),
        version: view.version.clone(),
        busy: view.busy,
    }
}

pub(crate) fn refresh(app: &AppHandle) {
    let state = app.state::<State>();
    let mut view = state.0.lock().expect("tray allowances");
    let Some(instance) = view.instance.clone() else {
        return;
    };
    if view.refreshing {
        return;
    }
    view.refreshing = true;
    drop(view);
    let app = app.clone();
    std::thread::spawn(move || {
        let sample = read_host(&instance);
        let _ = app
            .clone()
            .run_on_main_thread(move || finish(&app, &instance, sample));
    });
}

fn read_host(instance: &str) -> (Option<Vec<AccountAllowance>>, Option<String>, Option<bool>) {
    let Some(host) = HostClient::local_host().ok().flatten() else {
        return (None, None, None);
    };
    if host.instance_id() != instance {
        return (None, None, None);
    }
    let rows = host.account_allowances().ok();
    let banner = host
        .runtime_status()
        .ok()
        .and_then(|status| banner(instance, &status));
    (
        rows,
        banner.as_ref().map(|item| item.0.clone()),
        banner.map(|item| item.1),
    )
}

fn banner(instance: &str, value: &serde_json::Value) -> Option<(String, bool)> {
    if value["instance_id"].as_str()? != instance {
        return None;
    }
    let version = value["product_version"].as_str()?.to_owned();
    semver::Version::parse(&version).ok()?;
    Some((version, !value["ready"].as_bool()?))
}

fn finish(
    app: &AppHandle,
    instance: &str,
    (rows, version, busy): (Option<Vec<AccountAllowance>>, Option<String>, Option<bool>),
) {
    let state = app.state::<State>();
    let mut view = state.0.lock().expect("tray allowances");
    if view.instance.as_deref() != Some(instance) {
        return;
    }
    view.refreshing = false;
    if rows.is_some() {
        view.rows = rows;
    } else if view.rows.is_none() {
        view.rows = Some(Vec::new());
    }
    if version.is_some() {
        view.version = version;
        view.busy = busy;
    }
    drop(view);
    super::panel::publish(app);
}
