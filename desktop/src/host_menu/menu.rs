use super::{Settings, activity, discovery, open, stop};
use crate::computer_use::Live;
use crate::tray::{self, Recent};
use clat_core::client_ports::{host::HostClient, presentation::Locale};
use serde_json::Value;
use std::sync::Mutex;
use tauri::{Manager, tray::TrayIconBuilder};

const ID: &str = "clat-host";

#[derive(Clone, Debug, Eq, PartialEq)]
struct Runtime {
    instance: String,
    version: String,
    busy: bool,
}

impl Runtime {
    fn parse(instance: &str, value: &Value) -> Option<Self> {
        if value["instance_id"].as_str()? != instance {
            return None;
        }
        let version = value["product_version"].as_str()?;
        semver::Version::parse(version).ok()?;
        Some(Self {
            instance: instance.into(),
            version: version.into(),
            busy: !value["ready"].as_bool()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct View {
    runtime: Option<Runtime>,
    update: Option<String>,
    locale: Locale,
    recent: Vec<Recent>,
}

impl View {
    pub(super) fn read(
        config: &Settings,
        was_visible: bool,
        release: Option<&Value>,
        installed: &str,
    ) -> Option<Self> {
        let runtime = match HostClient::local_runtime_observation() {
            Ok(Some((client, status))) => Runtime::parse(client.instance_id(), &status),
            Ok(None) => return None,
            Err(_) if !was_visible => return None,
            Err(_) => None,
        };
        let update =
            if runtime.is_some() && discovery::automatic_checks_enabled(&config.preferences) {
                available_update(release, installed, &crate::update::target())
            } else {
                None
            };
        Some(Self {
            runtime,
            update,
            locale: config.locale().locale,
            recent: tray::load_at(&config.preferences),
        })
    }
}

fn available_update(release: Option<&Value>, installed: &str, target: &str) -> Option<String> {
    crate::policy::validate_update(release?, installed, target)
        .ok()
        .map(|(version, _)| version)
}

fn sync_icon(app: &tauri::AppHandle, view: Option<&View>) -> tauri::Result<()> {
    let Some(view) = view else {
        crate::tray::allowance::attach(app, None);
        crate::tray::panel::hide(app);
        return app
            .tray_by_id(ID)
            .map_or(Ok(()), |tray| tray.set_visible(false));
    };
    ensure_icon(app)?;
    if let Some(tray) = app.tray_by_id(ID) {
        let _ = tray.set_menu(None::<tauri::menu::Menu<tauri::Wry>>);
        tray.set_visible(true)?;
    }
    let instance = view
        .runtime
        .as_ref()
        .map(|runtime| runtime.instance.as_str());
    if crate::tray::allowance::attach(app, instance) {
        crate::tray::allowance::refresh(app);
    }
    crate::tray::panel::publish(app);
    Ok(())
}

fn ensure_icon(app: &tauri::AppHandle) -> tauri::Result<()> {
    if app.tray_by_id(ID).is_some() {
        return Ok(());
    }
    TrayIconBuilder::with_id(ID)
        .icon(tauri::include_image!("icons/clat-stat.png"))
        .icon_as_template(false)
        .tooltip("CLAT")
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button,
                button_state,
                rect,
                ..
            } = &event
                && crate::tray::panel::is_panel_click(*button, *button_state)
            {
                crate::tray::panel::toggle(tray.app_handle(), rect);
            }
        })
        .build(app)?;
    Ok(())
}

#[derive(Default)]
pub(super) struct State {
    host: Mutex<Option<View>>,
    live: Mutex<Option<Live>>,
}

pub(crate) struct PanelContext {
    pub version: Option<String>,
    pub busy: Option<bool>,
    pub update: Option<String>,
    pub instance: Option<String>,
    pub recents: Vec<Recent>,
    pub locale: Locale,
}

pub(crate) fn panel_context(app: &tauri::AppHandle) -> Option<PanelContext> {
    let view = app
        .try_state::<State>()?
        .host
        .lock()
        .expect("host tray")
        .clone()?;
    let runtime = view.runtime.as_ref();
    Some(PanelContext {
        version: runtime.map(|runtime| runtime.version.clone()),
        busy: runtime.map(|runtime| runtime.busy),
        update: view.update,
        instance: runtime.map(|runtime| runtime.instance.clone()),
        recents: view.recent,
        locale: view.locale,
    })
}

pub(super) fn host_changed(app: &tauri::AppHandle, config: &Settings, view: Option<View>) {
    let state = app.state::<State>();
    let mut current = state.host.lock().expect("host tray");
    if *current == view {
        return;
    }
    let live = state.live.lock().expect("computer use tray");
    let done = sync_icon(app, view.as_ref());
    if current.as_ref().map(|view| view.locale) != view.as_ref().map(|view| view.locale) {
        let _ = activity::refresh(app, &config.locale(), live.as_ref());
    }
    if done.is_ok() {
        *current = view;
    }
}

pub(super) fn activity_changed(app: &tauri::AppHandle, config: &Settings, live: Option<Live>) {
    let state = app.state::<State>();
    let view = state.host.lock().expect("host tray");
    let mut current = state.live.lock().expect("computer use tray");
    let _ = sync_icon(app, view.as_ref());
    let _ = activity::refresh(app, &config.locale(), live.as_ref());
    *current = live;
}

pub(super) fn activate(app: &tauri::AppHandle, config: &Settings, id: &str) {
    if let Some((action, row)) = id.strip_prefix("cua:").and_then(|id| id.split_once(':')) {
        let state = app.state::<State>();
        if let Some(live) = state.live.lock().expect("computer use tray").as_ref()
            && let Some(activity) = live
                .activities
                .iter()
                .find(|activity| activity.target.run_id == row)
        {
            activity::activate(app, config, action, &live.host, &activity.target);
        }
    } else if let Some(instance) = id.strip_prefix("host-stop:") {
        stop(app, config.clone(), instance.to_owned());
    } else if matches!(
        id,
        "tray-open" | "tray-tasks" | "tray-settings" | tray::OPEN_UPDATE
    ) || (id.starts_with("tray-recent-") && id != "tray-recent-label")
    {
        open(app, config.clone(), id.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_menu_uses_only_observed_instance_and_version() {
        let status = json!({"instance_id":"live","product_version":"2.2.0","ready":false});
        let runtime = Runtime::parse("live", &status).unwrap();
        assert_eq!(runtime.version, "2.2.0");
        assert!(runtime.busy);
        assert!(Runtime::parse("previous", &status).is_none());
        assert!(Runtime::parse("live", &json!({"instance_id":"live","ready":true})).is_none());
    }

    #[test]
    fn host_menu_update_requires_a_newer_installable_desktop_release() {
        let target = "darwin-aarch64";
        let valid = json!({"version":"2.3.0","platforms":{(target):{"url":"https://github.com/artec/clat/releases/download/v2.3.0/clat-desktop-v2.3.0-macos-arm64.app.tar.gz"}}});
        assert_eq!(
            available_update(Some(&valid), "2.2.0", target).as_deref(),
            Some("2.3.0")
        );
        assert!(available_update(Some(&valid), "2.3.0", target).is_none());
        assert!(available_update(Some(&valid), "2.2.0", "darwin-x86_64").is_none());
        assert!(available_update(None, "2.2.0", target).is_none());
    }

    #[test]
    fn host_menu_shows_a_release_recorded_by_tui_or_desktop() {
        let root = std::env::temp_dir().join(format!(
            "clat-observed-release-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let preferences = root.join("preferences.json");
        let target = "darwin-aarch64";
        let release = json!({
            "version": "2.3.0",
            "platforms": {
                target: {
                    "url": "https://github.com/artec/clat/releases/download/v2.3.0/clat-desktop-v2.3.0-macos-arm64.app.tar.gz"
                }
            }
        });
        discovery::notify_observed_release(Some(&preferences), &release, "2.2.0");
        let recorded = discovery::load_observed_release(&preferences).unwrap();
        assert_eq!(
            available_update(Some(&recorded), "2.2.0", target).as_deref(),
            Some("2.3.0")
        );
        assert!(available_update(Some(&recorded), "2.3.0", target).is_none());
        let _ = std::fs::remove_dir_all(root);
    }
}
