//! Page zoom for the main webview. Native chrome stays independent of Host state.
use clat_core::client_ports::presentation::{UiMessage, load_ui_preferences, save_ui_preferences};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;
use tauri::Manager;

const PREFERENCE: &str = "pageZoom";
const ZOOM_LEVELS: [f64; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    ZoomIn,
    ZoomOut,
    Reset,
}

fn sanitize(value: f64) -> f64 {
    if value.is_finite() && value > 0.1 {
        value.clamp(ZOOM_LEVELS[0], ZOOM_LEVELS[ZOOM_LEVELS.len() - 1])
    } else {
        1.0
    }
}

fn next_level(current: f64, zoom_in: bool) -> f64 {
    let current = sanitize(current);
    if zoom_in {
        ZOOM_LEVELS
            .iter()
            .copied()
            .find(|&level| level > current)
            .unwrap_or(ZOOM_LEVELS[ZOOM_LEVELS.len() - 1])
    } else {
        ZOOM_LEVELS
            .iter()
            .rev()
            .copied()
            .find(|&level| level < current)
            .unwrap_or(ZOOM_LEVELS[0])
    }
}

fn target(current: f64, action: Action) -> f64 {
    match action {
        Action::ZoomIn => next_level(current, true),
        Action::ZoomOut => next_level(current, false),
        Action::Reset => 1.0,
    }
}

fn load_zoom(path: &Path) -> f64 {
    load_ui_preferences(path)
        .ok()
        .and_then(|preferences| preferences[PREFERENCE].as_f64())
        .map(sanitize)
        .unwrap_or(1.0)
}

fn save_zoom(path: &Path, zoom: f64) -> Result<(), String> {
    save_ui_preferences(path, &json!({ PREFERENCE: zoom }))
}

fn commit_zoom(
    current: f64,
    next: f64,
    mut set_zoom: impl FnMut(f64) -> Result<(), String>,
    mut save: impl FnMut(f64) -> Result<(), String>,
) -> Result<(), UiMessage> {
    set_zoom(next).map_err(|reason| UiMessage::new("desktop.zoom_failed").arg("reason", reason))?;
    if let Err(error) = save(next) {
        let _ = set_zoom(current);
        return Err(error.into());
    }
    Ok(())
}

pub(crate) fn restore(window: &tauri::WebviewWindow) {
    let Ok(path) = crate::localization::path(window.app_handle()) else {
        return;
    };
    let zoom = load_zoom(&path);
    if let Err(error) = window.set_zoom(zoom) {
        eprintln!("[CLAT] page zoom restore: {error}");
    }
}

fn apply(window: &tauri::WebviewWindow, action: Action) -> Result<(), UiMessage> {
    let path = crate::localization::path(window.app_handle())?;
    let current = load_zoom(&path);
    let next = target(current, action);
    commit_zoom(
        current,
        next,
        |zoom| window.set_zoom(zoom).map_err(|error| error.to_string()),
        |zoom| save_zoom(&path, zoom),
    )
}

#[tauri::command]
pub fn desktop_page_zoom(window: tauri::WebviewWindow, action: Action) -> Result<(), UiMessage> {
    crate::commands::guard(&window)?;
    apply(&window, action)
}

pub(crate) fn menu_event(app: &tauri::AppHandle, id: &str) {
    let action = match id {
        "desktop-zoom-in" => Action::ZoomIn,
        "desktop-zoom-out" => Action::ZoomOut,
        "desktop-zoom-reset" => Action::Reset,
        _ => return,
    };
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if let Err(error) = apply(&window, action) {
        eprintln!("[CLAT] page zoom menu: {}", error.english());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn preferences_path(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "clat-page-zoom-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root.join("preferences.json")
    }

    #[test]
    fn zoom_steps_follow_the_browser_levels_and_saturate_at_the_ends() {
        let mut zoom = 1.0;
        for expected in [1.1, 1.25, 1.5, 1.75, 2.0, 2.0] {
            zoom = target(zoom, Action::ZoomIn);
            assert_eq!(zoom, expected);
        }
        for expected in [1.75, 1.5, 1.25, 1.1, 1.0, 0.9, 0.8, 0.75, 0.67, 0.5, 0.5] {
            zoom = target(zoom, Action::ZoomOut);
            assert_eq!(zoom, expected);
        }
        assert_eq!(target(0.5, Action::Reset), 1.0);
        assert_eq!(target(2.0, Action::Reset), 1.0);
        assert_eq!(target(1.05, Action::ZoomIn), 1.1);
        assert_eq!(target(1.05, Action::ZoomOut), 1.0);
    }

    #[test]
    fn invalid_or_extreme_saved_zoom_is_sanitized() {
        assert_eq!(sanitize(f64::NAN), 1.0);
        assert_eq!(sanitize(f64::INFINITY), 1.0);
        assert_eq!(sanitize(0.0), 1.0);
        assert_eq!(sanitize(-2.0), 1.0);
        assert_eq!(sanitize(0.05), 1.0);
        assert_eq!(sanitize(0.2), 0.5);
        assert_eq!(sanitize(5.0), 2.0);
        assert_eq!(sanitize(1.25), 1.25);
    }

    #[test]
    fn zoom_preference_round_trips_and_preserves_unrelated_preferences() {
        let path = preferences_path("roundtrip");
        save_ui_preferences(
            &path,
            &json!({"language": "zh-Hans", "lastProject": "/tmp/project"}),
        )
        .unwrap();
        assert_eq!(load_zoom(&path), 1.0);
        save_zoom(&path, 1.5).unwrap();
        assert_eq!(load_zoom(&path), 1.5);
        let saved = load_ui_preferences(&path).unwrap();
        assert_eq!(saved["language"], "zh-Hans");
        assert_eq!(saved["lastProject"], "/tmp/project");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn missing_invalid_or_out_of_range_zoom_preferences_fall_back_safely() {
        let path = preferences_path("fallback");
        assert_eq!(load_zoom(&path), 1.0);
        save_ui_preferences(&path, &json!({"pageZoom": "large"})).unwrap();
        assert_eq!(load_zoom(&path), 1.0);
        save_ui_preferences(&path, &json!({"pageZoom": 0})).unwrap();
        assert_eq!(load_zoom(&path), 1.0);
        save_ui_preferences(&path, &json!({"pageZoom": 10})).unwrap();
        assert_eq!(load_zoom(&path), 2.0);
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(load_zoom(&path), 1.0);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn failed_persistence_rolls_back_the_visible_zoom_and_failed_apply_skips_save() {
        let mut applied = Vec::new();
        let mut saved = Vec::new();
        let result = commit_zoom(
            1.0,
            1.1,
            |zoom| {
                applied.push(zoom);
                Ok(())
            },
            |zoom| {
                saved.push(zoom);
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert_eq!(applied, vec![1.1]);
        assert_eq!(saved, vec![1.1]);

        applied.clear();
        saved.clear();
        let result = commit_zoom(
            1.0,
            1.25,
            |zoom| {
                applied.push(zoom);
                Ok(())
            },
            |_| Err("disk full".into()),
        );
        assert!(result.is_err());
        assert_eq!(applied, vec![1.25, 1.0]);
        assert!(saved.is_empty());

        applied.clear();
        let result = commit_zoom(
            1.0,
            1.5,
            |zoom| {
                applied.push(zoom);
                Err("unsupported".into())
            },
            |zoom| {
                saved.push(zoom);
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().key, "desktop.zoom_failed");
        assert_eq!(applied, vec![1.5]);
        assert!(saved.is_empty());
    }
}
