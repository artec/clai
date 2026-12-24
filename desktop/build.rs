fn main() {
    let target = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target == "macos" || target == "windows" {
        let manifest = tauri_build::AppManifest::new().commands(&[
            "desktop_info",
            "desktop_activate_backend",
            "desktop_open_browser",
            "desktop_open_source_notices",
            "desktop_fonts",
            "desktop_locale",
            "desktop_open_project",
            "desktop_retry_project",
            "desktop_pick_directory",
            "desktop_remember_conversation",
            "desktop_take_tray_intent",
            "desktop_tray_panel_snapshot",
            "desktop_tray_panel_fit",
            "desktop_tray_panel_reveal",
            "desktop_tray_panel_act",
            "desktop_check_update",
            "desktop_download_update",
            "desktop_install_update",
            "desktop_cancel_update",
            "desktop_preferences",
            "desktop_shared_settings",
            "desktop_notification_sounds",
            "desktop_set_notification_sound",
            "desktop_preview_notification_sound",
            "desktop_quit",
            "desktop_stop_host",
            "desktop_refresh_accessibility",
            "desktop_computer_use_preview",
            "desktop_window",
            "desktop_background",
            "desktop_page_zoom",
        ]);
        tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
            .expect("desktop resource and ACL generation");
    }
}
