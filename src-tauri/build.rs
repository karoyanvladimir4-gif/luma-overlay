/// Every `#[tauri::command]` registered in `lifecycle.rs`.
///
/// Declaring them in the app manifest makes `tauri-build` generate an
/// `allow-<command>` permission for each one, so the main webview can only
/// call the commands explicitly listed in `capabilities/default.json`.
const COMMANDS: &[&str] = &[
    "bootstrap",
    "get_state",
    "get_diagnostics",
    "update_settings",
    "reset_all_settings",
    "reset_hotkeys_to_defaults",
    "reset_settings_section",
    "export_settings_profile",
    "import_settings_profile",
    "pick_file",
    "copy_region_to_clipboard",
    "validate_hotkey",
    "hotkey_reports",
    "set_hotkey_recording",
    "ui_hotkey_fallback",
    "insert_shape",
    "insert_image_file",
    "insert_clipboard_image",
    "history_jump",
    "selection_action",
    "set_active",
    "toggle_active",
    "overlay_action",
    "set_mouse_mode",
    "list_windows",
    "pick_folder",
    "export_preview",
    "export_now",
    "copy_canvas_image",
    "reveal_path",
    "open_app_folder",
    "begin_region_selection",
    "cancel_region_selection",
    "hide_main_window",
    "get_i18n",
    "run_self_check",
    "list_fonts",
    "copy_clipboard",
    "color_formats",
    "create_dsl_shapes",
    "save_session",
    "list_sessions",
    "load_session",
    "delete_session",
    "restore_recovery",
    "discard_recovery",
    "collect_diagnostics_report",
    "open_log_file",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
