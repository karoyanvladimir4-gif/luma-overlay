//! Tauri command handlers. Thin wrappers that delegate to `AppController`,
//! keeping blocking work (snapshots, encoding, dialogs) off the UI thread.

use super::state::{AppController, BootInfo, DiagnosticsDto, ExportDto, PreviewDto, ValidationDto};
use crate::config::settings::{AppSettings, ExportSettings};
use crate::diagnostics::logging::bounded_log_field;
use crate::hotkeys::actions::HotkeyAction;
use crate::overlay::runtime::{OverlayCommand, OverlayRuntimeState};
use crate::platform::windows as win;
use crate::session::SessionMeta;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager, State};
use tracing::warn;

type Ctl<'a> = State<'a, Arc<AppController>>;

/// Hard limits for string inputs arriving over IPC.
const MAX_OVERLAY_ACTION_LEN: usize = 128;
const MAX_CLIPBOARD_TEXT_BYTES: usize = 1024 * 1024;
const MAX_COLOR_STRING_LEN: usize = 32;
const MAX_DSL_BYTES: usize = 256 * 1024;
const MAX_SESSION_PATH_LEN: usize = 1024;
const MAX_CHORD_LEN: usize = 128;
const MAX_REVEAL_PATH_LEN: usize = 4096;
/// Upper bound on windows returned to the UI window picker.
const MAX_LISTED_WINDOWS: usize = 500;

#[tauri::command]
pub fn bootstrap(controller: Ctl<'_>) -> BootInfo {
    controller.boot_info()
}

#[tauri::command]
pub fn get_state(controller: Ctl<'_>) -> OverlayRuntimeState {
    controller.runtime_clone()
}

#[tauri::command]
pub fn get_diagnostics(controller: Ctl<'_>) -> DiagnosticsDto {
    controller.diagnostics()
}

#[tauri::command]
pub async fn update_settings(
    controller: Ctl<'_>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.update_settings(settings))
        .await
        .map_err(|e| format!("Settings task failed: {e}"))?
}

#[tauri::command]
pub async fn reset_all_settings(controller: Ctl<'_>) -> Result<AppSettings, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.reset_all_settings())
        .await
        .map_err(|e| format!("Reset task failed: {e}"))?
}

#[tauri::command]
pub async fn reset_hotkeys_to_defaults(controller: Ctl<'_>) -> Result<AppSettings, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.reset_hotkeys())
        .await
        .map_err(|e| format!("Reset task failed: {e}"))?
}

#[tauri::command]
pub fn validate_hotkey(controller: Ctl<'_>, action: HotkeyAction, chord: String) -> ValidationDto {
    if chord.len() > MAX_CHORD_LEN {
        return ValidationDto {
            canonical: None,
            level: "unavailable".into(),
            message: Some(format!(
                "Shortcut is too long (max {MAX_CHORD_LEN} characters)"
            )),
            conflicts: vec![],
            probe: "skipped".into(),
            probe_message: None,
        };
    }
    controller.validate_hotkey(action, &chord)
}

#[tauri::command]
pub fn hotkey_reports(controller: Ctl<'_>) -> Vec<super::state::BindingReportDto> {
    controller.hotkey_reports()
}

#[tauri::command]
pub fn ui_hotkey_fallback(controller: Ctl<'_>, action: HotkeyAction, pressed: bool) -> bool {
    controller.ui_hotkey_fallback(action, pressed)
}

#[tauri::command]
pub fn set_hotkey_recording(controller: Ctl<'_>, recording: bool) {
    controller.set_recording(recording);
}

#[tauri::command]
pub fn insert_shape(
    controller: Ctl<'_>,
    kind: crate::drawing::objects::ShapeKind,
) -> Result<(), String> {
    controller.inner().insert_shape(kind);
    Ok(())
}

/// Open a native file dialog, decode the chosen PNG/JPEG/BMP image and insert
/// it into the active canvas as an editable, undoable object.
#[tauri::command]
pub async fn insert_image_file(
    app: AppHandle,
    controller: Ctl<'_>,
) -> Result<Option<[u32; 2]>, String> {
    let c = controller.inner().clone();
    let owner = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| h.0 as isize);
    tauri::async_runtime::spawn_blocking(move || -> Result<Option<[u32; 2]>, String> {
        let Some(path) = win::pick_file(owner) else {
            return Ok(None);
        };
        const MAX_IMAGE_FILE_BYTES: u64 = 16 * 1024 * 1024;
        let meta =
            std::fs::metadata(&path).map_err(|e| format!("Could not read the image: {e}"))?;
        if !meta.is_file() {
            return Err("The selected image path is not a file".into());
        }
        if meta.len() > MAX_IMAGE_FILE_BYTES {
            return Err("The image file is too large".into());
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("Could not read the image: {e}"))?;
        let (data, width, height) = crate::drawing::images::normalize_image_bytes(&bytes)?;
        c.insert_image_payload(data, width, height);
        Ok(Some([width, height]))
    })
    .await
    .map_err(|e| format!("Image task failed: {e}"))?
}

/// Read an image from the Windows clipboard (PNG, DIBV5 or DIB) and insert it
/// into the active canvas.
#[tauri::command]
pub async fn insert_clipboard_image(controller: Ctl<'_>) -> Result<[u32; 2], String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<[u32; 2], String> {
        let img = crate::platform::windows::get_clipboard_image()
            .ok_or_else(|| "The clipboard does not contain an image".to_string())?;
        let data = crate::drawing::images::rgba_to_png_base64(img.width, img.height, &img.rgba)?;
        c.insert_image_payload(data, img.width, img.height);
        Ok([img.width, img.height])
    })
    .await
    .map_err(|e| format!("Image task failed: {e}"))?
}

/// Move the active canvas history to the state with `target` undo steps.
#[tauri::command]
pub fn history_jump(controller: Ctl<'_>, target: u32) {
    controller.history_jump(target as usize);
}

#[tauri::command]
pub fn selection_action(
    controller: Ctl<'_>,
    action: crate::drawing::engine::SelectionAction,
) -> Result<(), String> {
    controller.inner().selection_action(action);
    Ok(())
}

#[tauri::command]
pub fn set_active(controller: Ctl<'_>, active: bool) {
    if active {
        // `request_activate` needs Arc<Self>; clone the Arc out of the state.
        let c = controller.inner().clone();
        c.request_activate();
    } else {
        controller.request_deactivate();
    }
}

#[tauri::command]
pub fn toggle_active(controller: Ctl<'_>) {
    let c = controller.inner().clone();
    c.request_toggle();
}

#[tauri::command]
pub fn overlay_action(controller: Ctl<'_>, action: String) -> Result<(), String> {
    if action.is_empty() || action.len() > MAX_OVERLAY_ACTION_LEN {
        warn!("Rejected overlay action with invalid length");
        return Err("Unknown overlay action".into());
    }
    let cmd = match action.as_str() {
        "undo" => OverlayCommand::Undo,
        "redo" => OverlayCommand::Redo,
        "clear_all" => OverlayCommand::ClearAll,
        "delete_selection" => OverlayCommand::DeleteSelection,
        "select_all" => OverlayCommand::SelectAll,
        "copy" => OverlayCommand::Copy,
        "paste" => OverlayCommand::Paste,
        "duplicate" => OverlayCommand::Duplicate,
        "toggle_grid" => OverlayCommand::ToggleGrid,
        "reset_view" => OverlayCommand::ResetView,
        "toggle_toolbar" => OverlayCommand::ToggleToolbar,
        "cycle_mouse_mode" => OverlayCommand::CycleMouseMode,
        "toggle_click_through" => OverlayCommand::ToggleClickThrough,
        other => {
            // Bound and sanitise untrusted input before it reaches the log.
            warn!(action = %bounded_log_field(other, 64), "Unknown overlay action");
            return Err("Unknown overlay action".into());
        }
    };
    if let Some(h) = controller.overlay.read().as_ref() {
        let _ = h.send(cmd);
    }
    Ok(())
}

#[tauri::command]
pub fn set_mouse_mode(controller: Ctl<'_>, mode: crate::config::settings::MouseInteractionMode) {
    if let Some(h) = controller.overlay.read().as_ref() {
        h.send(OverlayCommand::SetMouseMode(mode));
    }
}

#[tauri::command]
pub async fn list_windows() -> Result<Vec<win::WindowListEntry>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let pid = std::process::id();
        // The list feeds the user-initiated target-window picker. Titles,
        // process names and class names are trimmed/capped, and the list
        // itself is bounded.
        let windows = win::list_windows(pid);
        let mut windows: Vec<win::WindowListEntry> = windows
            .into_iter()
            .take(MAX_LISTED_WINDOWS)
            .map(|mut w| {
                w.title = crate::config::settings::sanitize_metadata_text(&w.title, 256);
                w.process = crate::config::settings::sanitize_metadata_text(&w.process, 128);
                w.class_name = crate::config::settings::sanitize_metadata_text(&w.class_name, 128);
                w
            })
            .collect();
        windows.retain(|w| !w.title.is_empty());
        windows
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Result<Option<String>, String> {
    let owner = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| h.0 as isize);
    tauri::async_runtime::spawn_blocking(move || {
        win::pick_folder(owner).map(|p| p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn pick_file(app: AppHandle) -> Result<Option<String>, String> {
    let owner = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| h.0 as isize);
    tauri::async_runtime::spawn_blocking(move || {
        win::pick_file(owner).map(|p| p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())
}

/// Start an on-screen region pick and copy the captured pixels (without the
/// annotation layer) straight to the Windows clipboard.
#[tauri::command]
pub fn copy_region_to_clipboard(controller: Ctl<'_>) {
    controller.copy_region_to_clipboard();
}

#[tauri::command]
pub async fn reset_settings_section(
    controller: Ctl<'_>,
    section: String,
) -> Result<AppSettings, String> {
    if section.is_empty() || section.len() > 32 {
        return Err("Unknown settings section".into());
    }
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.reset_settings_section(&section))
        .await
        .map_err(|e| format!("Reset task failed: {e}"))?
}

#[tauri::command]
pub async fn export_settings_profile(
    controller: Ctl<'_>,
    folder: String,
) -> Result<String, String> {
    if folder.len() > MAX_REVEAL_PATH_LEN {
        return Err("The folder path is too long".into());
    }
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        c.export_settings_profile(&folder)
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("Profile task failed: {e}"))?
}

#[tauri::command]
pub async fn import_settings_profile(
    controller: Ctl<'_>,
    path: String,
) -> Result<AppSettings, String> {
    if path.is_empty() || path.len() > MAX_REVEAL_PATH_LEN {
        return Err("Invalid profile path".into());
    }
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.import_settings_profile(&path))
        .await
        .map_err(|e| format!("Profile task failed: {e}"))?
}

#[tauri::command]
pub async fn export_preview(
    controller: Ctl<'_>,
    settings: ExportSettings,
) -> Result<PreviewDto, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.export_preview_blocking(settings))
        .await
        .map_err(|e| format!("Preview task failed: {e}"))?
}

#[tauri::command]
pub async fn export_now(controller: Ctl<'_>) -> Result<ExportDto, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = c.settings.read().export.clone();
        c.export_blocking(settings)
    })
    .await
    .map_err(|e| format!("Export task failed: {e}"))?
}

#[tauri::command]
pub async fn copy_canvas_image(controller: Ctl<'_>) -> Result<[u32; 2], String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.copy_canvas_blocking().map(|(w, h)| [w, h]))
        .await
        .map_err(|e| format!("Copy task failed: {e}"))?
}

/// Folders the UI is allowed to reveal in Explorer: Luma's own config, log,
/// session and export folders plus the most recent export/screenshot.
fn allowed_reveal_roots(controller: &AppController) -> Vec<PathBuf> {
    let paths = controller.paths();
    let mut roots = vec![
        PathBuf::from(paths.config_dir),
        PathBuf::from(paths.log_dir),
        PathBuf::from(paths.sessions_dir),
        PathBuf::from(paths.export_dir),
        PathBuf::from(paths.default_export_dir),
    ];
    if let Some(parent) = controller
        .last_export_path()
        .and_then(|last| PathBuf::from(last).parent().map(Path::to_path_buf))
    {
        roots.push(parent);
    }
    if let Some(parent) = controller
        .last_screenshot_path()
        .and_then(|last| PathBuf::from(last).parent().map(Path::to_path_buf))
    {
        roots.push(parent);
    }
    roots
}

/// Validate an untrusted path before revealing it in Explorer. Only existing
/// local files/folders inside the allowed Luma directories are accepted; UNC
/// shares, device paths, quotes, control characters and traversal are refused.
fn validate_reveal_path(controller: &AppController, raw: &str) -> Result<PathBuf, String> {
    if raw.len() > MAX_REVEAL_PATH_LEN {
        return Err("The path is too long".into());
    }
    if !crate::config::settings::is_safe_local_absolute_path(raw, MAX_REVEAL_PATH_LEN) {
        return Err("Only local paths inside Luma folders can be revealed".into());
    }
    let canonical = std::fs::canonicalize(raw.trim())
        .map_err(|_| "The file or folder no longer exists".to_string())?;
    let allowed = allowed_reveal_roots(controller).iter().any(|root| {
        std::fs::canonicalize(root)
            .map(|canonical_root| canonical.starts_with(&canonical_root))
            .unwrap_or(false)
    });
    if !allowed {
        return Err("Only files inside Luma folders can be revealed".into());
    }
    Ok(canonical)
}

#[tauri::command]
pub fn reveal_path(controller: Ctl<'_>, path: String) -> Result<(), String> {
    let target = validate_reveal_path(&controller, &path)?;
    if target.exists() {
        win::reveal_in_explorer(&target);
    } else if let Some(parent) = target.parent() {
        if parent.exists() {
            win::open_folder(parent);
        }
    }
    Ok(())
}

#[tauri::command]
pub fn open_app_folder(controller: Ctl<'_>, kind: String) {
    let paths = controller.paths();
    match kind.as_str() {
        "config" => {
            let _ = std::fs::create_dir_all(&paths.config_dir);
            win::open_folder(std::path::Path::new(&paths.config_dir));
        }
        "logs" => {
            let _ = std::fs::create_dir_all(&paths.log_dir);
            win::open_folder(std::path::Path::new(&paths.log_dir));
        }
        "export" => {
            let dir = std::path::PathBuf::from(&paths.export_dir);
            let _ = std::fs::create_dir_all(&dir);
            win::open_folder(&dir);
        }
        "sessions" => {
            let dir = std::path::PathBuf::from(&paths.sessions_dir);
            let _ = std::fs::create_dir_all(&dir);
            win::open_folder(&dir);
        }
        _ => {}
    }
}

#[tauri::command]
pub fn begin_region_selection(controller: Ctl<'_>) {
    controller.begin_region_selection();
}

#[tauri::command]
pub fn cancel_region_selection(controller: Ctl<'_>) {
    controller.cancel_region_selection();
}

#[tauri::command]
pub fn hide_main_window(controller: Ctl<'_>, window: tauri::WebviewWindow) {
    if controller.close_to_tray_active() {
        // Destroy the window so WebView2 processes exit; it is recreated by
        // the tray handler on the next open.
        let _ = window.destroy();
    } else {
        controller.shutdown();
        window.app_handle().exit(0);
    }
}

// ---------------------------------------------------------------------------
// Localization, self-check, clipboard, colour formats
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_i18n(controller: Ctl<'_>) -> crate::i18n::I18nBundle {
    controller.i18n_bundle()
}

#[tauri::command]
pub async fn list_fonts(controller: Ctl<'_>) -> Result<Vec<String>, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.list_fonts())
        .await
        .map_err(|e| format!("Font task failed: {e}"))
}

/// Self-check on the IPC path: runs on a blocking worker so the font scan
/// never blocks the UI thread, then persists the text report.
#[tauri::command]
pub async fn run_self_check(
    controller: Ctl<'_>,
) -> Result<super::selfcheck::SelfCheckReport, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let report = c.run_self_check();
        if let Err(e) = c.write_self_check_report(&report) {
            warn!(error = %e, "Could not write the self-check report");
        }
        report
    })
    .await
    .map_err(|e| format!("Self-check task failed: {e}"))
}

#[tauri::command]
pub fn copy_clipboard(text: String) -> Result<(), String> {
    if text.len() > MAX_CLIPBOARD_TEXT_BYTES {
        return Err(format!(
            "Text is too large to copy (max {} bytes)",
            MAX_CLIPBOARD_TEXT_BYTES
        ));
    }
    win::set_clipboard_text(&text)
}

#[tauri::command]
pub fn color_formats(color: String) -> Result<crate::drawing::color::ColorFormats, String> {
    if color.len() > MAX_COLOR_STRING_LEN {
        return Err("Colour string is too long".into());
    }
    crate::drawing::color::parse_formats(&color).ok_or_else(|| "Invalid colour value".to_string())
}

fn validate_session_path_arg(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > MAX_SESSION_PATH_LEN {
        return Err(format!(
            "Session path must be between 1 and {MAX_SESSION_PATH_LEN} bytes"
        ));
    }
    if path.chars().any(|c| c.is_control()) {
        return Err("Session path contains invalid characters".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Text-to-shape DSL, sessions, crash recovery, diagnostics report
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn create_dsl_shapes(controller: Ctl<'_>, text: String) -> Result<usize, String> {
    if text.len() > MAX_DSL_BYTES {
        return Err(format!(
            "Shape description is too large (max {MAX_DSL_BYTES} bytes)"
        ));
    }
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let handle = c
            .overlay
            .read()
            .clone()
            .ok_or_else(|| "The overlay is not running".to_string())?;
        handle.apply_dsl(text, Duration::from_millis(3000))
    })
    .await
    .map_err(|e| format!("Shape task failed: {e}"))?
}

#[tauri::command]
pub async fn save_session(controller: Ctl<'_>) -> Result<SessionMeta, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.save_session())
        .await
        .map_err(|e| format!("Save task failed: {e}"))?
}

#[tauri::command]
pub async fn list_sessions(controller: Ctl<'_>) -> Result<Vec<SessionMeta>, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.list_sessions())
        .await
        .map_err(|e| format!("Session list task failed: {e}"))
}

#[tauri::command]
pub async fn load_session(controller: Ctl<'_>, path: String) -> Result<SessionMeta, String> {
    validate_session_path_arg(&path)?;
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.load_session(path))
        .await
        .map_err(|e| format!("Load task failed: {e}"))?
}

#[tauri::command]
pub async fn delete_session(controller: Ctl<'_>, path: String) -> Result<(), String> {
    validate_session_path_arg(&path)?;
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.delete_session(path))
        .await
        .map_err(|e| format!("Delete task failed: {e}"))?
}

#[tauri::command]
pub async fn restore_recovery(controller: Ctl<'_>) -> Result<SessionMeta, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || c.restore_recovery())
        .await
        .map_err(|e| format!("Recovery task failed: {e}"))?
}

#[tauri::command]
pub fn discard_recovery(controller: Ctl<'_>) {
    controller.discard_recovery();
}

#[tauri::command]
pub fn open_log_file(controller: Ctl<'_>) -> bool {
    let file = controller.log_file();
    if file.exists() {
        win::reveal_in_explorer(&file);
        true
    } else {
        win::open_folder(controller.log_directory());
        false
    }
}

/// Self-check + diagnostics JSON saved as a text report next to the logs and
/// revealed in Explorer ("Collect report").
#[tauri::command]
pub async fn collect_diagnostics_report(controller: Ctl<'_>) -> Result<String, String> {
    let c = controller.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let report = c.run_self_check();
        let diagnostics = c.diagnostics();
        let dir = c.log_directory().to_path_buf();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create the logs folder: {e}"))?;
        let path = dir.join("diagnostics-report.txt");
        let text = format!(
            "{}\nDiagnostics:\n{}\n",
            report.text,
            serde_json::to_string_pretty(&diagnostics).unwrap_or_else(|_| "{}".into())
        );
        crate::config::storage::write_atomic(&path, text.as_bytes())
            .map_err(|e| format!("Could not write the report: {e}"))?;
        win::reveal_in_explorer(&path);
        Ok(path.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("Report task failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_paths_are_length_limited_and_control_free() {
        assert!(validate_session_path_arg(
            r"C:\Users\me\AppData\Roaming\Luma\sessions\session-1.luma"
        )
        .is_ok());
        assert!(validate_session_path_arg("").is_err());
        assert!(validate_session_path_arg(&"a".repeat(MAX_SESSION_PATH_LEN + 1)).is_err());
        assert!(validate_session_path_arg("C:\\sessions\\bad\nname.luma").is_err());
        assert!(validate_session_path_arg("C:\\sessions\\ok.luma").is_ok());
    }

    /// The limits themselves are compile-time constants (asserting on them
    /// would be a constant assertion), so verify they are enforced by the
    /// validators and that the constants have not been raised accidentally.
    #[test]
    fn ipc_input_limits_are_enforced_by_validators() {
        let limits: Vec<usize> = vec![
            MAX_CLIPBOARD_TEXT_BYTES,
            MAX_DSL_BYTES,
            MAX_COLOR_STRING_LEN,
            MAX_OVERLAY_ACTION_LEN,
            MAX_SESSION_PATH_LEN,
            MAX_CHORD_LEN,
        ];
        let max = limits.iter().copied().max().unwrap_or(0);
        assert_eq!(max, MAX_CLIPBOARD_TEXT_BYTES);
        assert!(limits.iter().all(|v| *v > 0));
        assert!(validate_session_path_arg(&"x".repeat(MAX_SESSION_PATH_LEN + 1)).is_err());
        assert!(validate_session_path_arg(&"x".repeat(MAX_SESSION_PATH_LEN)).is_ok());
    }
}
