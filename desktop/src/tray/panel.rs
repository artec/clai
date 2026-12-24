//! Status panel beside the menu-bar or taskbar icon. Both buttons open the same window.
use super::{Recent, allowance, panel_rows};
use clat_core::client_ports::host::HostClient;
use clat_core::client_ports::presentation::{Locale, LocaleContext, UiMessage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{
    Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

pub(crate) const LABEL: &str = "tray-panel";
const WIDTH: f64 = 320.0;
const HEIGHT: f64 = 420.0;
const MIN_HEIGHT: f64 = 168.0;
const MAX_HEIGHT: f64 = 560.0;
const GAP: f64 = 8.0;
const MARGIN: f64 = 8.0;
const BLUR_GRACE: Duration = Duration::from_millis(280);

#[derive(Clone, Copy)]
struct Anchor {
    icon: (f64, f64, f64, f64),
    work: (f64, f64, f64, f64),
    scale: f64,
    width: f64,
}

struct Slot {
    hidden_at: Option<Instant>,
    anchor: Option<Anchor>,
    place_gen: u64,
    height: f64,
    awaiting_reveal: bool,
}

pub(crate) fn is_panel_click(
    button: tauri::tray::MouseButton,
    state: tauri::tray::MouseButtonState,
) -> bool {
    matches!(state, tauri::tray::MouseButtonState::Up)
        && matches!(
            button,
            tauri::tray::MouseButton::Left | tauri::tray::MouseButton::Right
        )
}

/// Build the hidden panel after the tray icon exists, so the first click only shows it.
pub(crate) fn prepare(app: &tauri::AppHandle) {
    if crate::app::smoke_mode() {
        return;
    }
    let _ = ensure(app);
    allowance::refresh(app);
}

pub(crate) fn toggle(app: &tauri::AppHandle, rect: &tauri::Rect) {
    let awaiting = app
        .try_state::<Mutex<Slot>>()
        .is_some_and(|slot| slot.lock().expect("panel slot").awaiting_reveal);
    if awaiting
        || app
            .get_webview_window(LABEL)
            .is_some_and(|window| window.is_visible().unwrap_or(false))
    {
        hide(app);
        return;
    }
    let recent = app.try_state::<Mutex<Slot>>().is_some_and(|slot| {
        slot.lock()
            .expect("panel slot")
            .hidden_at
            .is_some_and(|at| at.elapsed() < BLUR_GRACE)
    });
    if recent {
        return;
    }
    let Some(window) = ensure(app) else {
        return;
    };
    allowance::refresh(app);
    show_at(app, &window, rect);
}

pub(crate) fn hide(app: &tauri::AppHandle) {
    if let Some(slot) = app.try_state::<Mutex<Slot>>() {
        let mut slot = slot.lock().expect("panel slot");
        slot.hidden_at = Some(Instant::now());
        slot.awaiting_reveal = false;
    }
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.hide();
    }
    #[cfg(target_os = "macos")]
    if let Some(recheck) = app.try_state::<crate::host_menu::Recheck>() {
        recheck.closed();
    }
}

pub(crate) fn publish(app: &tauri::AppHandle) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    let _ = window.emit("tray-panel-refresh", ());
}

pub(crate) fn place(
    icon: (f64, f64, f64, f64),
    panel: (f64, f64),
    work: (f64, f64, f64, f64),
) -> (f64, f64) {
    let (ix, iy, iw, ih) = icon;
    let (pw, ph) = panel;
    let (wx, wy, ww, wh) = work;
    let below = iy + ih / 2.0 <= wy + wh / 2.0;
    let y = if below { iy + ih + GAP } else { iy - GAP - ph };
    let max_x = (wx + ww - pw - MARGIN).max(wx + MARGIN);
    let max_y = (wy + wh - ph - MARGIN).max(wy + MARGIN);
    let x = ix + iw / 2.0 - pw / 2.0;
    (x.clamp(wx + MARGIN, max_x), y.clamp(wy + MARGIN, max_y))
}

fn panel_width(work: (f64, f64, f64, f64)) -> f64 {
    WIDTH.min((work.2 - MARGIN * 2.0).max(1.0))
}

fn height_limit(work: (f64, f64, f64, f64)) -> f64 {
    (work.3 - MARGIN * 2.0).max(MIN_HEIGHT)
}

/// WebView2 CSS pixels can differ from native logical pixels on scaled Windows displays.
fn coordinate_scale(pixel_ratio: Option<f64>, native_scale: f64, windows: bool) -> f64 {
    if !windows || !native_scale.is_finite() || native_scale <= 0.0 {
        return 1.0;
    }
    pixel_ratio
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .map_or(1.0, |ratio| ratio / native_scale)
}

fn physical_size(width: f64, height: f64, scale: f64) -> (u32, u32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    (
        (width * scale).round().max(1.0) as u32,
        (height * scale).round().max(1.0) as u32,
    )
}

fn physical_position(x: f64, y: f64, scale: f64) -> (i32, i32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    ((x * scale).round() as i32, (y * scale).round() as i32)
}

fn set_frame(window: &WebviewWindow, width: f64, height: f64, scale: f64) {
    let (width, height) = physical_size(width, height, scale);
    let _ = window.set_size(PhysicalSize::new(width, height));
}

fn set_position(window: &WebviewWindow, anchor: Anchor, height: f64) {
    let (x, y) = place(anchor.icon, (anchor.width, height), anchor.work);
    let (x, y) = physical_position(x, y, anchor.scale);
    let _ = window.set_position(PhysicalPosition::new(x, y));
}

fn ensure(app: &tauri::AppHandle) -> Option<WebviewWindow> {
    if let Some(window) = app.get_webview_window(LABEL) {
        return Some(window);
    }
    if app.try_state::<Mutex<Slot>>().is_none() {
        app.manage(Mutex::new(Slot {
            hidden_at: None,
            anchor: None,
            place_gen: 0,
            height: HEIGHT,
            awaiting_reveal: false,
        }));
    }
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("tray-panel.html".into()))
        .title("CLAT")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .resizable(false)
        .visible(false)
        .focused(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .transparent(true)
        .background_color(tauri::webview::Color(0, 0, 0, 0))
        .shadow(true)
        .build()
        .ok()?;
    let _ = window.hide();
    let handle = window.clone();
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::Focused(false) if handle.is_visible().unwrap_or(false) => {
            hide(handle.app_handle());
        }
        tauri::WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            hide(handle.app_handle());
        }
        _ => {}
    });
    Some(window)
}

fn show_at(app: &tauri::AppHandle, window: &WebviewWindow, rect: &tauri::Rect) {
    let pos = rect.position.to_physical::<f64>(1.0);
    let size = rect.size.to_physical::<f64>(1.0);
    let center = (pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    let _ = window.hide();
    if let Some((origin, work)) = work_area(app, window, center) {
        let icon = (
            pos.x / origin,
            pos.y / origin,
            size.width / origin,
            size.height / origin,
        );
        let width = panel_width(work);
        if let Some((anchor, height)) = remember(app, icon, work, origin, width) {
            set_frame(window, anchor.width, height, anchor.scale);
            set_position(window, anchor, height);
        }
    }
    if let Some(slot) = app.try_state::<Mutex<Slot>>() {
        slot.lock().expect("panel slot").awaiting_reveal = true;
    }
    let _ = window.emit("tray-panel-refresh", ());
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(800));
        let reveal = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if let Some(window) = reveal.get_webview_window(LABEL) {
                reveal_panel(&reveal, &window);
            }
        });
    });
}

fn reveal_panel(app: &tauri::AppHandle, window: &WebviewWindow) {
    let Some(slot) = app.try_state::<Mutex<Slot>>() else {
        return;
    };
    let (anchor, height) = {
        let mut slot = slot.lock().expect("panel slot");
        if !slot.awaiting_reveal {
            return;
        }
        slot.awaiting_reveal = false;
        (slot.anchor, slot.height)
    };
    if let Some(anchor) = anchor {
        set_position(window, anchor, height);
    }
    let _ = window.show();
    let _ = window.set_focus();
    #[cfg(target_os = "macos")]
    if let Some(recheck) = app.try_state::<crate::host_menu::Recheck>() {
        recheck.opened();
    }
}

fn work_area(
    app: &tauri::AppHandle,
    window: &WebviewWindow,
    point: (f64, f64),
) -> Option<(f64, (f64, f64, f64, f64))> {
    let monitors = app.available_monitors().ok()?;
    let monitor = monitors
        .into_iter()
        .find(|monitor| contains(monitor, point))
        .or_else(|| window.current_monitor().ok().flatten())?;
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    Some((
        scale,
        (
            area.position.x as f64 / scale,
            area.position.y as f64 / scale,
            area.size.width as f64 / scale,
            area.size.height as f64 / scale,
        ),
    ))
}

fn remember(
    app: &tauri::AppHandle,
    icon: (f64, f64, f64, f64),
    work: (f64, f64, f64, f64),
    scale: f64,
    width: f64,
) -> Option<(Anchor, f64)> {
    let slot = app.try_state::<Mutex<Slot>>()?;
    let mut slot = slot.lock().expect("panel slot");
    slot.height = slot.height.clamp(MIN_HEIGHT, height_limit(work));
    let anchor = Anchor {
        icon,
        work,
        scale,
        width,
    };
    slot.anchor = Some(anchor);
    slot.place_gen = slot.place_gen.wrapping_add(1);
    Some((anchor, slot.height))
}

fn fit_may_place(started: u64, current: u64, visible: bool, awaiting: bool) -> bool {
    (visible || awaiting) && started == current
}

fn contains(monitor: &tauri::Monitor, point: (f64, f64)) -> bool {
    let area = monitor.work_area();
    point.0 >= area.position.x as f64
        && point.0 < area.position.x as f64 + area.size.width as f64
        && point.1 >= area.position.y as f64
        && point.1 < area.position.y as f64 + area.size.height as f64
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    subtitle: String,
    update: bool,
    loading: bool,
    allowances: Vec<panel_rows::Row>,
    recents: Vec<RecentView>,
    texts: Texts,
}

#[derive(Serialize)]
pub struct RecentView {
    id: String,
    title: String,
    project: String,
    ended: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Texts {
    allowance: String,
    recent: String,
    settings: String,
    open_main: String,
    quit: String,
    empty_allowance: String,
    empty_recent: String,
    loading: String,
    countdown_width: String,
}

struct Context {
    version: Option<String>,
    busy: Option<bool>,
    update: Option<String>,
    recents: Vec<Recent>,
    locale: Locale,
}

#[tauri::command]
pub fn desktop_tray_panel_snapshot(window: WebviewWindow) -> Result<Snapshot, UiMessage> {
    guard(&window)?;
    let app = window.app_handle();
    let context = context(app);
    let locale = LocaleContext::new(context.locale);
    let sample = allowance::sample(app);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let ends = recent_ends(&context.recents);
    Ok(Snapshot {
        subtitle: subtitle(
            locale,
            context.version.as_deref(),
            context.busy,
            context.update.as_deref(),
        ),
        update: context.update.is_some(),
        loading: sample.rows.is_none(),
        allowances: sample
            .rows
            .as_deref()
            .map(|rows| panel_rows::shape(locale, rows, now))
            .unwrap_or_default(),
        recents: context
            .recents
            .iter()
            .map(|row| recent_view(locale, row, ends.get(&super::item_id(row)).copied(), now))
            .collect(),
        texts: texts(locale),
    })
}

fn recent_view(locale: LocaleContext, row: &Recent, ended: Option<i64>, now: u64) -> RecentView {
    RecentView {
        id: super::item_id(row),
        title: super::recent_title(&locale, row),
        project: super::project_name(row),
        ended: ended
            .map(|at| panel_rows::elapsed(locale, at, now))
            .unwrap_or_default(),
    }
}

fn recent_ends(rows: &[Recent]) -> BTreeMap<String, i64> {
    let mut ends = BTreeMap::new();
    let Ok(Some(host)) = HostClient::local_host() else {
        return ends;
    };
    let mut roots = BTreeSet::new();
    for row in rows {
        if roots.insert(row.root.clone()) {
            record_ends(&host, rows, &row.root, &mut ends);
        }
    }
    ends
}

fn record_ends(host: &HostClient, rows: &[Recent], root: &str, ends: &mut BTreeMap<String, i64>) {
    let Ok(scoped) = host.for_mounted_project(Path::new(root), LocaleContext::new(Locale::English))
    else {
        return;
    };
    let Ok(sessions) = scoped.sessions() else {
        return;
    };
    for session in sessions {
        let Some(at) = panel_rows::activity_end(session.message_count, session.last_activity_ms)
        else {
            continue;
        };
        for row in rows
            .iter()
            .filter(|row| row.root == root && row.session == session.id.as_str())
        {
            ends.insert(super::item_id(row), at);
        }
    }
}

fn texts(locale: LocaleContext) -> Texts {
    let line = |key| locale.text(key).to_owned();
    Texts {
        allowance: line("desktop.tray_allowance"),
        recent: line("desktop.tray_recent"),
        settings: line("desktop.tray_settings"),
        open_main: line("desktop.tray_open_main"),
        quit: line("desktop.tray_panel_quit"),
        empty_allowance: line("desktop.tray_panel_empty_allowance"),
        empty_recent: line("desktop.tray_panel_empty_recent"),
        loading: line("desktop.tray_panel_loading"),
        countdown_width: countdown_width(locale),
    }
}

fn countdown_width(locale: LocaleContext) -> String {
    // 30 天窗口里，两段倒计时最长是 29 天 23 时。7 天 24 时少一位，
    // 百分比会因此靠右一格。
    let days = locale.render(&UiMessage::new("rail.days").arg("count", 29_u64));
    let hours = locale.render(&UiMessage::new("desktop.tray_allowance_hours").arg("count", 23_u64));
    format!("{days} {hours}")
}

fn subtitle(
    locale: LocaleContext,
    version: Option<&str>,
    busy: Option<bool>,
    update: Option<&str>,
) -> String {
    let Some(version) = version else {
        return locale.text("desktop.tray_panel_unknown").into();
    };
    if let Some(update) = update {
        return locale.render(
            &UiMessage::new("desktop.tray_host_update")
                .arg("version", version)
                .arg("update", update),
        );
    }
    let status = match busy {
        Some(true) => "desktop.tray_panel_busy",
        Some(false) => "desktop.tray_panel_idle",
        None => "desktop.tray_panel_unknown",
    };
    locale.render(
        &UiMessage::new("desktop.tray_panel_subtitle")
            .arg("version", version)
            .arg("status", locale.text(status)),
    )
}

fn context(app: &tauri::AppHandle) -> Context {
    #[cfg(target_os = "macos")]
    if let Some(context) = crate::host_menu::panel_context(app) {
        return Context {
            version: context.version,
            busy: context.busy,
            update: context.update,
            recents: context.recents,
            locale: context.locale,
        };
    }
    let sample = allowance::sample(app);
    Context {
        version: sample.version,
        busy: sample.busy,
        update: observed_update(app),
        recents: app
            .try_state::<super::State>()
            .map(|state| state.rows.lock().expect("recents").clone())
            .unwrap_or_default(),
        locale: panel_locale(app),
    }
}

fn panel_locale(app: &tauri::AppHandle) -> Locale {
    #[cfg(target_os = "macos")]
    if crate::host_menu::installed(app) {
        return crate::host_menu::locale(app).locale;
    }
    if app.try_state::<crate::app::Desktop>().is_some() {
        return crate::localization::context(app).locale;
    }
    Locale::English
}

fn observed_update(app: &tauri::AppHandle) -> Option<String> {
    let path = crate::localization::path(app).ok()?;
    let release = clat_core::client_ports::upgrade::discovery::load_observed_release(&path)?;
    crate::policy::validate_update(
        &release,
        env!("CARGO_PKG_VERSION"),
        &crate::update::target(),
    )
    .ok()
    .map(|(version, _)| version)
}

#[derive(Deserialize)]
pub struct Act {
    action: String,
    id: Option<String>,
}

#[tauri::command]
pub fn desktop_tray_panel_fit(
    window: WebviewWindow,
    height: f64,
    pixel_ratio: Option<f64>,
) -> Result<(), UiMessage> {
    guard(&window)?;
    if !height.is_finite() || height <= 0.0 {
        return Ok(());
    }
    let app = window.app_handle();
    let placement = app.try_state::<Mutex<Slot>>().and_then(|slot| {
        let slot = slot.lock().expect("panel slot");
        slot.anchor
            .map(|anchor| (slot.place_gen, slot.awaiting_reveal, anchor))
    });
    let Some((started, awaiting, anchor)) = placement else {
        let scale = window.scale_factor().unwrap_or(1.0).max(0.1);
        let native_height =
            height * coordinate_scale(pixel_ratio, scale, cfg!(target_os = "windows"));
        let height = native_height.clamp(MIN_HEIGHT, MAX_HEIGHT);
        set_frame(&window, WIDTH, height, scale);
        return Ok(());
    };
    let native_height =
        height * coordinate_scale(pixel_ratio, anchor.scale, cfg!(target_os = "windows"));
    let height = native_height.clamp(MIN_HEIGHT, height_limit(anchor.work));
    if let Some(slot) = app.try_state::<Mutex<Slot>>() {
        slot.lock().expect("panel slot").height = height;
    }
    set_frame(&window, anchor.width, height, anchor.scale);
    let current = app
        .try_state::<Mutex<Slot>>()
        .map(|slot| slot.lock().expect("panel slot").place_gen)
        .unwrap_or(started);
    if !fit_may_place(
        started,
        current,
        window.is_visible().unwrap_or(false),
        awaiting,
    ) {
        return Ok(());
    }
    set_position(&window, anchor, height);
    Ok(())
}

#[tauri::command]
pub fn desktop_tray_panel_reveal(window: WebviewWindow) -> Result<(), UiMessage> {
    guard(&window)?;
    reveal_panel(window.app_handle(), &window);
    Ok(())
}

#[tauri::command]
pub fn desktop_tray_panel_act(window: WebviewWindow, act: Act) -> Result<(), UiMessage> {
    guard(&window)?;
    let app = window.app_handle().clone();
    perform(&app, &act.action, act.id.as_deref());
    hide(&app);
    Ok(())
}

fn perform(app: &tauri::AppHandle, action: &str, id: Option<&str>) {
    let command = match action {
        "open" => "tray-open",
        "settings" => "tray-settings",
        "update" => super::OPEN_UPDATE,
        "quit" => return quit(app),
        "recent" => {
            let Some(id) = id else { return };
            if !known_recent(app, id) {
                return;
            };
            id
        }
        _ => return,
    };
    dispatch(app, command);
}

fn known_recent(app: &tauri::AppHandle, id: &str) -> bool {
    context(app)
        .recents
        .iter()
        .any(|row| super::item_id(row) == id)
}

fn quit(app: &tauri::AppHandle) {
    #[cfg(target_os = "macos")]
    if let Some(instance) =
        crate::host_menu::panel_context(app).and_then(|context| context.instance)
    {
        crate::host_menu::dispatch(app, &format!("host-stop:{instance}"));
        return;
    }
    #[cfg(windows)]
    super::activate(app, "tray-quit");
    #[cfg(not(windows))]
    let _ = app;
}

fn dispatch(app: &tauri::AppHandle, id: &str) {
    #[cfg(target_os = "macos")]
    crate::host_menu::dispatch(app, id);
    #[cfg(windows)]
    if id == "tray-open" {
        crate::app::show(app);
    } else {
        super::activate(app, id);
    }
}

fn guard(window: &WebviewWindow) -> Result<(), UiMessage> {
    if window.label() != LABEL {
        return Err(UiMessage::new("desktop.command_forbidden"));
    }
    let url = window
        .url()
        .map_err(|_| UiMessage::new("desktop.command_forbidden"))?;
    if !crate::policy::permitted_page(url.as_str()) {
        return Err(UiMessage::new("desktop.command_forbidden"));
    }
    let _ = url;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_buttons_open_the_panel_and_presses_do_not() {
        use tauri::tray::{MouseButton, MouseButtonState};
        assert!(is_panel_click(MouseButton::Left, MouseButtonState::Up));
        assert!(is_panel_click(MouseButton::Right, MouseButtonState::Up));
        assert!(!is_panel_click(MouseButton::Left, MouseButtonState::Down));
        assert!(!is_panel_click(MouseButton::Right, MouseButtonState::Down));
        assert!(!is_panel_click(MouseButton::Middle, MouseButtonState::Up));
    }

    #[test]
    fn the_panel_sits_below_a_menu_bar_icon_and_above_a_taskbar_icon() {
        let work = (0.0, 0.0, 1440.0, 900.0);
        let below = place((1200.0, 0.0, 24.0, 24.0), (320.0, 520.0), work);
        assert_eq!(below.0, 1052.0);
        assert_eq!(below.1, 32.0);
        let above = place((400.0, 860.0, 24.0, 24.0), (320.0, 520.0), work);
        assert!(above.1 < 860.0);
        let clamped = place((-40.0, 0.0, 24.0, 24.0), (320.0, 520.0), work);
        assert_eq!(clamped.0, MARGIN);
    }

    #[test]
    fn a_fit_from_the_previous_icon_does_not_move_the_reopened_panel() {
        assert!(!fit_may_place(1, 2, true, false));
        assert!(fit_may_place(2, 2, true, false));
        assert!(!fit_may_place(2, 2, false, false));
        assert!(fit_may_place(2, 2, false, true));
        let work = (0.0, 0.0, 1440.0, 900.0);
        let moved = place((980.0, 0.0, 24.0, 24.0), (288.0, 320.0), work);
        assert_eq!(moved.0, 848.0);
    }

    #[test]
    fn windows_coordinate_scale_tracks_webview_ratio_over_monitor_scale() {
        assert!((coordinate_scale(Some(1.1), 1.0, true) - 1.1).abs() < 1e-9);
        assert!((coordinate_scale(Some(1.65), 1.5, true) - 1.1).abs() < 1e-9);
        assert_eq!(coordinate_scale(Some(2.0), 2.0, true), 1.0);
        assert_eq!(coordinate_scale(Some(1.5), 1.0, false), 1.0);
        assert_eq!(coordinate_scale(None, 1.25, true), 1.0);
        assert_eq!(coordinate_scale(Some(f64::NAN), 1.25, true), 1.0);
        assert_eq!(coordinate_scale(Some(1.5), 0.0, true), 1.0);
    }

    #[test]
    fn panel_narrows_on_small_work_areas_and_converts_logical_to_physical_pixels() {
        assert_eq!(panel_width((0.0, 0.0, 1440.0, 900.0)), WIDTH);
        assert_eq!(panel_width((0.0, 0.0, 300.0, 900.0)), 284.0);
        assert_eq!(panel_width((0.0, 0.0, 10.0, 900.0)), 1.0);
        assert_eq!(physical_size(320.0, 200.0, 1.25), (400, 250));
        assert_eq!(physical_position(-100.4, 20.6, 1.5), (-151, 31));
    }

    #[test]
    fn countdown_column_fits_the_longest_thirty_day_remainder() {
        assert_eq!(
            countdown_width(LocaleContext::new(Locale::Simplified)),
            "29 天 23 时"
        );
        assert_eq!(
            countdown_width(LocaleContext::new(Locale::English)),
            "29d 23h"
        );
    }
}
