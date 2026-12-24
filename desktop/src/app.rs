use clat_core::client_ports::host::{FocusReporter, HostClient, PackagedBackend};
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

pub struct Desktop {
    pub backend: Option<Arc<PackagedBackend>>,
    pub backend_error: Option<String>,
    pub connection_error: Mutex<Option<clat_core::client_ports::presentation::PresentedText>>,
    // Publish navigation and Host state in the same order as lifecycle operations.
    pub connection: Mutex<()>,
    pub startup: crate::startup::Startup,
    pub host: Mutex<Option<HostClient>>,
    pub focus_reporter: Mutex<Option<(String, FocusReporter)>>,
    pub updates: Mutex<crate::update::Updates>,
    pub language: Mutex<clat_core::client_ports::presentation::LanguagePreference>,
    pub notification_sounds: crate::notification_sounds::SoundState,
    pub quitting: AtomicBool,
    pub quit_pending: AtomicBool,
    pub notification_targets:
        Mutex<BTreeMap<i32, (HostClient, clat_core::client_ports::host::HostNotification)>>,
    pub streams: Mutex<BTreeMap<String, clat_core::client_ports::host::HostEventsInterrupt>>,
}

pub fn show(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn welcome(app: &tauri::AppHandle) -> Result<(), String> {
    let url = if cfg!(windows) {
        "http://tauri.localhost/index.html"
    } else {
        "tauri://localhost/index.html"
    };
    app.get_webview_window("main")
        .ok_or("main window missing")?
        .navigate(url.parse().map_err(|_| "invalid welcome URL")?)
        .map_err(|e| e.to_string())
}

pub fn connected(app: &tauri::AppHandle, client: HostClient) -> Result<(), String> {
    connected_at(app, client, None)
}

pub fn connected_at(
    app: &tauri::AppHandle,
    client: HostClient,
    fragment: Option<&str>,
) -> Result<(), String> {
    let address = client.browser_url();
    if !crate::policy::permitted_page(&address) {
        return Err(crate::localization::text(app, "desktop.port_required").into());
    }
    let mut url: url::Url = address.parse().map_err(|_| "invalid workbench URL")?;
    url.set_fragment(fragment);
    if fragment.is_some() {
        // Force a new document even when reconnecting on the same loopback URL.
        url.query_pairs_mut()
            .append_pair("host", client.instance_id());
    }
    crate::notifications::bind_focus(app, &client);
    *app.state::<Desktop>()
        .host
        .lock()
        .map_err(|_| "desktop state unavailable")? = Some(client);
    let window = app
        .get_webview_window("main")
        .ok_or("main window missing")?;
    window.navigate(url).map_err(|e| e.to_string())?;
    *app.state::<Desktop>()
        .connection_error
        .lock()
        .map_err(|_| "connection state unavailable")? = None;
    #[cfg(windows)]
    let _ = crate::tray::refresh(app);
    Ok(())
}

fn initial_preferences(app: &tauri::AppHandle) -> bool {
    crate::localization::path(app).map_or(true, |path| {
        clat_core::client_ports::upgrade::discovery::automatic_checks_enabled(&path)
    })
}

pub fn smoke_mode() -> bool {
    cfg!(debug_assertions) && std::env::var_os("CLAT_DESKTOP_SMOKE").is_some()
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let smoke = smoke_mode();
    let prepared = (|| {
        if smoke {
            return Err("isolated UI validation mode: shared Host is disconnected".to_owned());
        }
        let resources = app
            .path()
            .resource_dir()
            .map_err(|e| e.to_string())?
            .join("backend");
        let cache = app
            .path()
            .app_cache_dir()
            .map_err(|e| e.to_string())?
            .join("runtimes");
        PackagedBackend::prepare(&resources, &cache).map(Arc::new)
    })();
    let (backend, backend_error) = match prepared {
        Ok(b) => (Some(b), None),
        Err(e) => (None, Some(e)),
    };
    let auto_check = initial_preferences(app.handle());
    app.manage(Desktop {
        backend,
        backend_error,
        connection_error: Mutex::new(None),
        connection: Mutex::new(()),
        startup: crate::startup::Startup::default(),
        host: Mutex::new(None),
        focus_reporter: Mutex::new(None),
        updates: Mutex::new(crate::update::Updates::new(auto_check)),
        language: Mutex::new(crate::localization::load(app.handle())),
        notification_sounds: crate::notification_sounds::SoundState::new(
            crate::notification_sounds::load(app.handle()),
        ),
        quitting: AtomicBool::new(false),
        quit_pending: AtomicBool::new(false),
        notification_targets: Mutex::new(BTreeMap::new()),
        streams: Mutex::new(BTreeMap::new()),
    });
    app.manage(crate::tray::State {
        rows: Mutex::new(crate::tray::load(app.handle())),
        ..Default::default()
    });
    #[cfg(windows)]
    app.manage(crate::tray::allowance::State::default());
    create_window(app)?;
    #[cfg(target_os = "macos")]
    if let Err(error) = crate::quit_ipc::start(app.handle()) {
        eprintln!("[CLAT] local desktop quit channel: {error}");
    }
    #[cfg(windows)]
    if let Err(error) = create_tray(app) {
        eprintln!("[CLAT] Windows tray: {error}");
    }
    #[cfg(target_os = "macos")]
    crate::localization::menu(app.handle())?;
    #[cfg(windows)]
    app.remove_menu()?;
    if !smoke {
        #[cfg(target_os = "macos")]
        crate::host_menu::start();
        #[cfg(windows)]
        crate::computer_use::start_windows(app);
        crate::notifications::start(app.handle().clone());
        crate::update::start_automatic_checks(app.handle().clone());
    }
    #[cfg(target_os = "macos")]
    crate::tray::activate_launch(app.handle(), std::env::args());
    Ok(())
}

fn create_window(app: &tauri::App) -> tauri::Result<()> {
    let opener = app.handle().clone();
    let popup = app.handle().clone();
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("CLAT")
        .inner_size(1280.0, 820.0)
        .min_inner_size(960.0, 640.0)
        .disable_drag_drop_handler()
        .initialization_script(clat_core::client_ports::presentation::browser_runtime())
        .initialization_script(crate::window_frame::initialization_script())
        .initialization_script(include_str!("../ui/window-bar.js"))
        .initialization_script(include_str!("../ui/page-zoom.js"))
        .initialization_script(include_str!("../../web/rail-popover.js"))
        .initialization_script(include_str!("../ui/update-controller.js"))
        .initialization_script(include_str!("../ui/update-rail.js"))
        .initialization_script(include_str!("../../web/open-source-notices.js"))
        .initialization_script(include_str!("../ui/bridge.js"))
        .initialization_script(include_str!("../ui/background.js"))
        .on_page_load(|window, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                crate::page_zoom::restore(&window);
            }
        })
        .on_new_window(move |url, _| {
            if matches!(url.scheme(), "http" | "https")
                && !crate::policy::permitted_page(url.as_str())
            {
                use tauri_plugin_opener::OpenerExt;
                let _ = popup.opener().open_url(url.as_str(), None::<&str>);
            }
            tauri::webview::NewWindowResponse::Deny
        })
        .on_navigation(move |url| {
            if crate::policy::permitted_page(url.as_str()) {
                return !opener
                    .state::<Desktop>()
                    .updates
                    .lock()
                    .expect("updates")
                    .preserve_page();
            }
            if matches!(url.scheme(), "http" | "https") {
                use tauri_plugin_opener::OpenerExt;
                let _ = opener.opener().open_url(url.as_str(), None::<&str>);
            }
            false
        });
    let window = crate::window_frame::configure(builder).build()?;
    crate::page_zoom::restore(&window);
    use tauri_plugin_window_state::WindowExt;
    window.restore_state(window_flags())?;
    fit_window(&window)?;
    Ok(())
}

fn window_flags() -> tauri_plugin_window_state::StateFlags {
    tauri_plugin_window_state::StateFlags::all() & !tauri_plugin_window_state::StateFlags::VISIBLE
}

fn fit_window(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    let Some(monitor) = window.current_monitor()?.or(window.primary_monitor()?) else {
        return Ok(());
    };
    if window.is_maximized()? || window.is_fullscreen()? {
        return Ok(());
    }
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let outer = window.outer_size()?;
    let inner = window.inner_size()?;
    let frame_width = outer.width.saturating_sub(inner.width);
    let frame_height = outer.height.saturating_sub(inner.height);
    let width = area.size.width.saturating_sub(frame_width).max(1);
    let height = area.size.height.saturating_sub(frame_height).max(1);
    window.set_min_size(Some(tauri::PhysicalSize::new(
        width.min((960.0 * scale) as u32),
        height.min((640.0 * scale) as u32),
    )))?;
    let size = tauri::PhysicalSize::new(inner.width.min(width), inner.height.min(height));
    if size != inner {
        window.set_size(size)?;
    }
    let position = window.outer_position()?;
    if let Some((x, y)) = crate::window_frame::confined_position(
        (position.x, position.y),
        (area.position.x, area.position.y),
        (
            area.position.x + width.saturating_sub(size.width) as i32,
            area.position.y + height.saturating_sub(size.height) as i32,
        ),
    ) {
        window.set_position(tauri::PhysicalPosition::new(x, y))?;
    }
    Ok(())
}

#[cfg(any(windows, test))]
const WINDOWS_TRAY_ICON: tauri::image::Image<'static> =
    tauri::include_image!("icons/clat-tray-windows.png");

#[cfg(windows)]
fn create_tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::tray::TrayIconBuilder;
    TrayIconBuilder::with_id("clat")
        .icon(WINDOWS_TRAY_ICON)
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
    crate::tray::windows_click::install(app.handle());
    Ok(())
}

#[cfg(test)]
#[test]
fn windows_tray_icon_is_visible_on_light_and_dark_backgrounds() {
    fn luminance(rgb: [f64; 3]) -> f64 {
        let [red, green, blue] = rgb.map(|channel| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    }

    let icon = WINDOWS_TRAY_ICON;
    let rgba = icon.rgba();
    let total_pixels = rgba.len() / 4;
    for background in [247.0 / 255.0, 36.0 / 255.0] {
        let backdrop = luminance([background; 3]);
        let visible_pixels = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| {
                let alpha = f64::from(pixel[3]) / 255.0;
                let composite = [pixel[0], pixel[1], pixel[2]]
                    .map(|channel| f64::from(channel) / 255.0 * alpha + background * (1.0 - alpha));
                let foreground = luminance(composite);
                (backdrop.max(foreground) + 0.05) / (backdrop.min(foreground) + 0.05) >= 3.0
            })
            .count();
        assert!(
            visible_pixels * 8 >= total_pixels,
            "too little of the tray icon is visible against background {background:.2}"
        );
    }
}

pub fn run() {
    crate::update::initialize_tls();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _| {
            show(app);
            #[cfg(target_os = "macos")]
            crate::tray::activate_launch(app, _args);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_flags())
                .skip_initial_state("main")
                .build(),
        )
        .plugin(
            tauri_plugin_updater::Builder::new()
                .pubkey(crate::policy::PUBLIC_KEY.trim())
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            crate::commands::desktop_info,
            crate::commands::desktop_activate_backend,
            crate::commands::desktop_open_browser,
            crate::commands::desktop_open_source_notices,
            crate::fonts::desktop_fonts,
            crate::commands::desktop_locale,
            crate::commands::desktop_open_project,
            crate::commands::desktop_retry_project,
            crate::commands::desktop_pick_directory,
            crate::commands::desktop_check_update,
            crate::commands::desktop_download_update,
            crate::commands::desktop_install_update,
            crate::commands::desktop_cancel_update,
            crate::commands::desktop_preferences,
            crate::commands::desktop_shared_settings,
            crate::notification_sounds::desktop_notification_sounds,
            crate::notification_sounds::desktop_set_notification_sound,
            crate::notification_sounds::desktop_preview_notification_sound,
            crate::commands::desktop_quit,
            crate::commands::desktop_stop_host,
            crate::commands::desktop_refresh_accessibility,
            crate::computer_use::desktop_computer_use_preview,
            crate::tray::desktop_remember_conversation,
            crate::tray::desktop_take_tray_intent,
            crate::tray::panel::desktop_tray_panel_snapshot,
            crate::tray::panel::desktop_tray_panel_fit,
            crate::tray::panel::desktop_tray_panel_reveal,
            crate::tray::panel::desktop_tray_panel_act,
            crate::window_frame::desktop_window,
            crate::background::desktop_background,
            crate::page_zoom::desktop_page_zoom
        ])
        .on_menu_event(|app, event| {
            crate::window_frame::navigate_menu(app, event.id().as_ref());
            crate::page_zoom::menu_event(app, event.id().as_ref());
            if matches!(
                event.id().as_ref(),
                "desktop-about" | "desktop-check-update" | "desktop-quit"
            ) {
                crate::tray::activate(app, event.id().as_ref());
            }
        })
        .on_window_event(handle_window_event)
        .setup(setup);
    builder
        .build(context())
        .expect("CLAT startup")
        .run(run_event);
}

pub(super) fn context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

fn handle_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    crate::window_frame::sync_fullscreen(window, event);
    let main = window.label() == "main";
    if main && let tauri::WindowEvent::Focused(foreground) = event {
        crate::notifications::update_focus(window.app_handle(), *foreground);
    }
    if let tauri::WindowEvent::CloseRequested { api, .. } = event
        && !window.state::<Desktop>().quitting.load(Ordering::Acquire)
    {
        api.prevent_close();
        let _ = window.hide();
        if main {
            crate::notifications::update_focus(window.app_handle(), false);
        }
    }
}

fn run_event(app: &tauri::AppHandle, event: tauri::RunEvent) {
    match event {
        tauri::RunEvent::ExitRequested { code, api, .. } => {
            crate::quit::on_exit_requested(app, code, api);
        }
        tauri::RunEvent::Ready => {
            #[cfg(windows)]
            crate::tray::panel::prepare(app);
        }
        tauri::RunEvent::Exit => {
            let state = app.state::<Desktop>();
            state.quitting.store(true, Ordering::Release);
            state.focus_reporter.lock().expect("focus reporter").take();
            state.notification_sounds.stop_preview();
            #[cfg(target_os = "macos")]
            crate::quit_ipc::close(app);
            #[cfg(windows)]
            if let Some(observer) = app.try_state::<Arc<crate::computer_use::Observer>>() {
                observer.stop();
            }
            for (_, stream) in std::mem::take(&mut *state.streams.lock().expect("streams")) {
                stream.interrupt();
            }
            let _ = crate::update::cancel(app);
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => show(app),
        _ => {}
    }
}
