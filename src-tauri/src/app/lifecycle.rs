//! Tauri application wiring: plugins, localized system tray, window
//! close-to-tray behaviour, command registration, command-line handling and
//! clean shutdown.

use super::cli::CliOptions;
use super::commands;
use super::state::AppController;
use crate::i18n;
use crate::platform::windows as win;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::utils::config::WindowConfig;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tracing::{error, info, warn};

/// Configuration of the lazily created main window. Keeping the window out of
/// `tauri.conf.json` avoids paying for WebView2 processes at all during a
/// tray-only/autostart launch; it is created on first show and destroyed again
/// when closed to the tray, releasing its Chromium processes.
fn main_window_config() -> WindowConfig {
    serde_json::from_str(
        r##"{
            "label": "main",
            "title": "Luma Overlay",
            "width": 1200,
            "height": 780,
            "minWidth": 1020,
            "minHeight": 680,
            "center": true,
            "resizable": true,
            "decorations": false,
            "transparent": false,
            "shadow": true,
            "visible": true,
            "dragDropEnabled": false,
            "backgroundColor": "#F5F5F7"
        }"##,
    )
    .unwrap_or_else(|e| {
        warn!(error = %e, "Built-in main window config failed to parse; using defaults");
        WindowConfig::default()
    })
}

fn attach_main_window_handlers(window: &WebviewWindow, controller: Arc<AppController>) {
    let c2 = controller;
    let w2 = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            if c2.close_to_tray_active() && !c2.is_quitting() {
                api.prevent_close();
                // Destroy rather than hide: this releases the WebView2
                // renderer/browser processes until the window is reopened.
                let _ = w2.destroy();
            } else {
                c2.shutdown();
            }
        }
    });
}

/// Only the bundled UI may load in the settings window. External sites,
/// `file:` URLs or `javascript:` navigation are refused, so the webview can
/// never turn into a browser tab that keeps Tauri IPC access.
fn is_trusted_navigation(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" | "ipc" => true,
        "about" => url.path() == "blank",
        "http" | "https" => matches!(
            url.host_str(),
            Some("tauri.localhost") | Some("ipc.localhost")
        ),
        _ => false,
    }
}

fn ensure_main_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(window) = app.get_webview_window("main") {
        return Some(window);
    }
    let cfg = main_window_config();
    match WebviewWindowBuilder::from_config(app, &cfg) {
        // The settings shell needs no WebView permissions (camera, microphone,
        // geolocation, notifications, clipboard-read, ...): deny every request
        // explicitly instead of relying on the platform default.
        Ok(builder) => match builder
            .on_permission_request(|_, _| tauri::webview::PermissionResponse::Deny)
            .on_navigation(is_trusted_navigation)
            .build()
        {
            Ok(window) => {
                let controller = app.state::<Arc<AppController>>().inner().clone();
                attach_main_window_handlers(&window, controller);
                info!("Main window created on demand");
                Some(window)
            }
            Err(e) => {
                warn!(error = %e, "Could not create the main window");
                None
            }
        },
        Err(e) => {
            warn!(error = %e, "Could not prepare the main window builder");
            None
        }
    }
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = ensure_main_window(app) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Build the tray menu in the given language setting (`"system"` or a code).
fn build_tray_menu(app: &AppHandle, language: &str) -> tauri::Result<Menu<tauri::Wry>> {
    let t = |key: &str| i18n::translate(language, key);
    let open = MenuItem::with_id(app, "open", t("tray.open"), true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", t("tray.toggle"), true, None::<&str>)?;
    let region = MenuItem::with_id(app, "region", t("tray.region"), true, None::<&str>)?;
    let selfcheck = MenuItem::with_id(app, "selfcheck", t("tray.selfcheck"), true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", t("tray.quit"), true, None::<&str>)?;
    Menu::with_items(
        app,
        &[&open, &toggle, &region, &selfcheck, &separator, &quit],
    )
}

/// Rebuild the tray menu after the language setting changed (no restart needed).
pub fn refresh_tray(app: &AppHandle) {
    let lang = app
        .state::<Arc<AppController>>()
        .settings
        .read()
        .general
        .ui_language
        .clone();
    if let Some(tray) = app.tray_by_id("luma-tray") {
        match build_tray_menu(app, &lang) {
            Ok(menu) => {
                if let Err(e) = tray.set_menu(Some(menu)) {
                    error!(error = %e, "Could not update the tray menu");
                }
            }
            Err(e) => error!(error = %e, "Could not build the tray menu"),
        }
    }
}

fn setup_tray(app: &tauri::App, controller: &Arc<AppController>) -> tauri::Result<()> {
    let language = controller.settings.read().general.ui_language.clone();
    let menu = build_tray_menu(app.handle(), &language)?;

    let mut builder = TrayIconBuilder::with_id("luma-tray")
        .tooltip("Luma Overlay")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let id = event.id.as_ref();
            let controller = app.state::<Arc<AppController>>().inner().clone();
            match id {
                "open" => show_main_window(app),
                "toggle" => controller.request_toggle(),
                "region" => controller.begin_region_selection(),
                "selfcheck" => {
                    // Never block the tray/menu thread on the font scan.
                    let app_handle = app.clone();
                    let c = controller.clone();
                    let _ = std::thread::Builder::new()
                        .name("luma-selfcheck".into())
                        .spawn(move || {
                            let report = c.run_self_check();
                            if let Err(e) = c.write_self_check_report(&report) {
                                warn!(error = %e, "Could not write the self-check report");
                            }
                            let emit_app = app_handle.clone();
                            let _ = app_handle.run_on_main_thread(move || {
                                let _ = emit_app.emit("luma://selfcheck", report);
                                show_main_window(&emit_app);
                            });
                        });
                }
                "quit" => {
                    controller.shutdown();
                    app.exit(0);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

fn write_stdout(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

/// Attach to the parent console when the GUI-subsystem binary is started from
/// a terminal, so `--version` / `--help` / `--selfcheck` output is visible.
/// Harmless when there is no parent console or stdout is redirected.
#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_parent_console() {}

/// `--selfcheck`: start headlessly in read-only mode (no overlay, hook,
/// registry changes, settings writes or autosave writes), run every check,
/// write the report next to the logs, then exit.
/// Exit codes: 0 = all passed, 1 = check failures, 2 = startup error,
/// 3 = the report could not be written.
fn run_selfcheck_cli(cli: &CliOptions, exclusive: bool) -> i32 {
    let controller = match AppController::bootstrap_readonly(cli.clone()) {
        Ok(c) => c,
        Err(e) => {
            write_stdout(&format!("Luma Overlay self-check could not start: {e}\n"));
            return 2;
        }
    };
    if !exclusive {
        write_stdout(
            "Note: another Luma Overlay instance is running; this self-check is read-only.\n",
        );
    }
    let report = controller.run_self_check();
    write_stdout(&report.text);
    let mut report_saved = true;
    match controller.write_self_check_report(&report) {
        Ok(path) => write_stdout(&format!("Report saved to {}\n", path.display())),
        Err(e) => {
            report_saved = false;
            write_stdout(&format!("Could not save the self-check report: {e}\n"));
        }
    }
    controller.shutdown();
    if !report.ok {
        1
    } else if !report_saved {
        3
    } else {
        0
    }
}

/// Entry point called from `lib::run` on the main thread.
/// Extra WebView2 flags that cut the settings window's Chromium footprint.
/// The settings UI is a static form, so software compositing is enough, and
/// merging the GPU process into the browser process measured ~74 MB less RSS
/// (395 -> 322 MB, 6 -> 5 processes) with identical rendering.
const WEBVIEW2_MEMORY_FLAGS: &str = "--disable-gpu --in-process-gpu";

/// Compose the WebView2 browser arguments, preserving any flags the user or a
/// test harness already set. Returns `None` when nothing needs to change.
fn webview2_memory_args(existing: Option<&str>) -> Option<String> {
    let current = existing.unwrap_or("").trim();
    let has_gpu_off = current.split_whitespace().any(|f| f == "--disable-gpu");
    let has_in_process = current.split_whitespace().any(|f| f == "--in-process-gpu");
    if has_gpu_off && has_in_process {
        return None;
    }
    let extra = match (has_gpu_off, has_in_process) {
        (false, false) => WEBVIEW2_MEMORY_FLAGS,
        (false, true) => "--disable-gpu",
        (true, false) => "--in-process-gpu",
        (true, true) => unreachable!(),
    };
    Some(if current.is_empty() {
        extra.to_string()
    } else {
        format!("{current} {extra}")
    })
}

fn configure_webview2_memory() {
    let current = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").ok();
    if let Some(args) = webview2_memory_args(current.as_deref()) {
        std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", args);
    }
}

pub fn run() {
    // Must happen before the first webview is created.
    configure_webview2_memory();
    // Per-Monitor-V2 awareness must be requested before any window is created.
    win::enable_dpi_awareness();

    let cli = CliOptions::from_env();
    if cli.version {
        attach_parent_console();
        write_stdout(&format!("Luma Overlay {}\n", env!("CARGO_PKG_VERSION")));
        return;
    }
    if cli.help {
        attach_parent_console();
        write_stdout(&CliOptions::help_text());
        return;
    }
    if cli.selfcheck {
        attach_parent_console();
        // Self-check runs read-only; it still prefers the exclusive lock so it
        // never interleaves with a startup in progress, but a running Luma
        // instance does not block diagnostics.
        let lock = win::SingleInstanceLock::acquire();
        let code = run_selfcheck_cli(&cli, lock.is_some());
        drop(lock);
        std::process::exit(code);
    }
    let hide_main = cli.hide_main();

    // Automated E2E runs of a portable copy in an isolated folder may opt out
    // of the single-instance lock, but only in debug/test builds: a release
    // binary never lets an environment variable disable the lock.
    let e2e_multi = cfg!(debug_assertions)
        && cli.portable_mode()
        && cli.portable
        && std::env::var_os("LUMA_E2E_ALLOW_MULTI").is_some();
    if e2e_multi {
        info!("Debug E2E isolation enabled: single-instance lock skipped for this portable run");
    }

    // The single-instance lock is taken BEFORE any bootstrap side effect
    // (settings, registry, keyboard hook, overlay, workers).
    let _instance_lock = if e2e_multi {
        None
    } else {
        match win::SingleInstanceLock::acquire() {
            Some(lock) => Some(lock),
            None => {
                info!("Another Luma Overlay instance is already running; focusing it");
                win::focus_existing_instance_window();
                return;
            }
        }
    };

    let controller = match AppController::bootstrap(cli) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Luma Overlay failed to start: {e}");
            error!(error = %e, "Startup failed");
            std::process::exit(1);
        }
    };
    if hide_main {
        info!("Command line requested a hidden start; the main window stays in the tray");
    }

    let builder = tauri::Builder::default()
        .manage(controller.clone())
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            commands::get_state,
            commands::get_diagnostics,
            commands::update_settings,
            commands::reset_all_settings,
            commands::reset_hotkeys_to_defaults,
            commands::reset_settings_section,
            commands::export_settings_profile,
            commands::import_settings_profile,
            commands::pick_file,
            commands::copy_region_to_clipboard,
            commands::validate_hotkey,
            commands::hotkey_reports,
            commands::set_hotkey_recording,
            commands::ui_hotkey_fallback,
            commands::insert_shape,
            commands::insert_image_file,
            commands::insert_clipboard_image,
            commands::history_jump,
            commands::selection_action,
            commands::set_active,
            commands::toggle_active,
            commands::overlay_action,
            commands::set_mouse_mode,
            commands::list_windows,
            commands::pick_folder,
            commands::export_preview,
            commands::export_now,
            commands::copy_canvas_image,
            commands::reveal_path,
            commands::open_app_folder,
            commands::begin_region_selection,
            commands::cancel_region_selection,
            commands::hide_main_window,
            commands::get_i18n,
            commands::run_self_check,
            commands::list_fonts,
            commands::copy_clipboard,
            commands::color_formats,
            commands::create_dsl_shapes,
            commands::save_session,
            commands::list_sessions,
            commands::load_session,
            commands::delete_session,
            commands::restore_recovery,
            commands::discard_recovery,
            commands::collect_diagnostics_report,
            commands::open_log_file,
        ])
        .setup({
            let controller = controller.clone();
            move |app| {
                let c = controller.clone();
                c.attach_app(app.handle().clone());
                let tray_ok = match setup_tray(app, &c) {
                    Ok(()) => true,
                    Err(e) => {
                        error!(error = %e, "Could not create the tray icon");
                        false
                    }
                };
                c.set_tray_available(tray_ok);

                let close_to_tray = c.close_to_tray_active();
                let start_minimized = c.settings.read().general.start_minimized;
                let tray_only_start = start_minimized || hide_main;
                if tray_only_start {
                    if tray_ok {
                        // No WebView2/Chromium process is started until the user
                        // actually opens the window from the tray.
                        info!("Main window deferred (tray-only start)");
                    } else {
                        // Starting hidden without a tray would leave an
                        // invisible process with no way to open or quit it.
                        warn!("Tray is unavailable; showing the main window instead of starting hidden");
                        let Some(window) = ensure_main_window(app.handle()) else {
                            error!("Tray and main window are both unavailable; aborting startup");
                            return Err(
                                "Luma Overlay could not create its tray icon or main window".into(),
                            );
                        };
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                } else if let Some(window) = ensure_main_window(app.handle()) {
                    let _ = window.show();
                    let _ = window.set_focus();
                } else if !tray_ok {
                    error!("Tray and main window are both unavailable; aborting startup");
                    return Err(
                        "Luma Overlay could not create its tray icon or main window".into(),
                    );
                } else {
                    warn!("Main window could not be created; staying available in the tray");
                }
                info!(
                    close_to_tray,
                    start_minimized = tray_only_start,
                    tray_ok,
                    "Application ready"
                );
                Ok(())
            }
        })
        .build(tauri::generate_context!());

    match builder {
        Ok(app) => {
            let shutdown_controller = controller.clone();
            app.run(move |_handle, event| match event {
                tauri::RunEvent::ExitRequested { api, code, .. } => {
                    // Destroying the last window (close-to-tray) triggers an exit
                    // request; keep the tray process alive unless quitting for real.
                    let tray_mode = shutdown_controller.close_to_tray_active();
                    if tray_mode && code.is_none() && !shutdown_controller.is_quitting() {
                        api.prevent_exit();
                    } else {
                        shutdown_controller.shutdown();
                    }
                }
                tauri::RunEvent::Exit => shutdown_controller.shutdown(),
                _ => {}
            });
        }
        Err(e) => {
            error!(error = %e, "Could not build the Tauri application");
            controller.shutdown();
            eprintln!("Luma Overlay failed to start: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_trusted_navigation, webview2_memory_args};

    #[test]
    fn webview2_memory_flags_are_merged_with_existing_arguments() {
        assert_eq!(
            webview2_memory_args(None).as_deref(),
            Some("--disable-gpu --in-process-gpu")
        );
        assert_eq!(
            webview2_memory_args(Some("--remote-debugging-port=1234")).as_deref(),
            Some("--remote-debugging-port=1234 --disable-gpu --in-process-gpu")
        );
        assert_eq!(
            webview2_memory_args(Some("--disable-gpu")).as_deref(),
            Some("--disable-gpu --in-process-gpu")
        );
        assert_eq!(
            webview2_memory_args(Some("--in-process-gpu")).as_deref(),
            Some("--in-process-gpu --disable-gpu")
        );
        assert_eq!(
            webview2_memory_args(Some("--disable-gpu --in-process-gpu")),
            None
        );
        // Quoted user flags are preserved verbatim.
        assert_eq!(
            webview2_memory_args(Some("--js-flags=\"--max-old-space-size=64\"")).as_deref(),
            Some("--js-flags=\"--max-old-space-size=64\" --disable-gpu --in-process-gpu")
        );
    }

    fn trusted(raw: &str) -> bool {
        is_trusted_navigation(&tauri::Url::parse(raw).expect("valid url"))
    }

    #[test]
    fn webview_navigation_is_limited_to_bundled_origins() {
        assert!(trusted("http://tauri.localhost/index.html"));
        assert!(trusted("http://tauri.localhost/"));
        assert!(trusted("http://ipc.localhost/bootstrap"));
        assert!(trusted("tauri://localhost/index.html"));
        assert!(trusted("about:blank"));
        assert!(!trusted("https://evil.example.com/"));
        assert!(!trusted("http://evil.example.com/"));
        assert!(!trusted("file:///C:/Windows/System32/calc.exe"));
        assert!(!trusted("javascript:alert(1)"));
        assert!(!trusted("data:text/html,<script>alert(1)</script>"));
    }
}
