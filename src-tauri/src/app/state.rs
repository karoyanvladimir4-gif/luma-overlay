//! Application controller: owns persisted settings, the hotkey manager, the
//! overlay runtime handle and all background workers. Tauri commands and the
//! tray only call into this single coordinator.

use super::cli::CliOptions;
use super::selfcheck::{self, SelfCheckReport};
use crate::concurrency::{join_with_timeout, ShutdownSignal};
use crate::config::settings::*;
use crate::config::SettingsStore;
use crate::diagnostics::logging::{self, LogHandle};
use crate::drawing::engine::{CanvasKind, ToolParams};
use crate::drawing::objects::ToolKind;
use crate::drawing::text::FontStore;
use crate::export::{self, ExportOutcome, SceneSnapshot};
use crate::hotkeys::actions::{self, BindingAvailability, HotkeyAction};
use crate::hotkeys::chord::Chord;
use crate::hotkeys::manager::{
    self, build_hook_config_for, HookConfig, HotkeyManager, ProbeResult,
};
use crate::i18n::{self, I18nBundle};
use crate::overlay::monitor::MonitorInfo;
use crate::overlay::runtime::{
    spawn_overlay, OverlayCommand, OverlayConfig, OverlayEvent, OverlayHandle, OverlayRuntimeState,
    EVENT_QUEUE_CAPACITY,
};
use crate::perf::PerfSnapshot;
use crate::platform::windows as win;
use crate::session::{self, SessionData, SessionMeta, SessionStore};
use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tracing::{debug, error, info, warn};

// ---------------------------------------------------------------------------
// Serialisable DTOs for the frontend
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct BindingReportDto {
    pub action: String,
    pub chord: Option<String>,
    pub level: String,
    pub message: Option<String>,
    pub conflicts: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ValidationDto {
    pub canonical: Option<String>,
    pub level: String,
    pub message: Option<String>,
    pub conflicts: Vec<String>,
    pub probe: String,
    pub probe_message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PathsDto {
    pub config_dir: String,
    pub config_file: String,
    pub log_dir: String,
    pub export_dir: String,
    pub default_export_dir: String,
    pub sessions_dir: String,
    pub portable: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiagnosticsDto {
    pub version: String,
    pub os_version: String,
    pub paths: PathsDto,
    pub hotkeys_available: bool,
    pub fonts_count: usize,
    pub monitors: Vec<MonitorInfo>,
    pub last_export: Option<String>,
    pub log_file: String,
    pub portable: bool,
    pub webview2: Option<String>,
    pub dpi_awareness: String,
    pub autostart: Option<String>,
    pub autostart_ok: bool,
    pub autostart_expected: String,
    pub language: String,
    pub language_resolved: String,
    /// Live runtime performance metrics (frame/stroke percentiles, FPS, activation).
    pub perf: PerfSnapshot,
}

#[derive(Clone, Debug, Serialize)]
pub struct ActionMetaDto {
    pub id: String,
    pub group: String,
    pub label: String,
    pub description: String,
    pub scope: String,
    pub holdable: bool,
    pub default_binding: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BootInfo {
    pub settings: AppSettings,
    pub state: OverlayRuntimeState,
    pub hotkeys_available: bool,
    pub hotkey_reports: Vec<BindingReportDto>,
    pub hotkey_catalog: Vec<ActionMetaDto>,
    pub fonts: Vec<String>,
    pub diagnostics: DiagnosticsDto,
    /// Localized message table for the active language + the language list.
    pub i18n: I18nBundle,
    /// True when the first-run wizard should be shown.
    pub first_run: bool,
    /// True when settings/logs live next to the executable.
    pub portable: bool,
    /// Present when a crashed previous run left a restorable session.
    pub recovery: Option<SessionMeta>,
    /// True when an unreadable settings.json was backed up and defaults restored.
    pub settings_recovered: bool,
    /// Absolute path of the timestamped backup written during recovery.
    pub settings_backup: Option<String>,
    /// Why global hotkeys are degraded this session ("unavailable"/"broken").
    pub hotkey_warning: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PreviewDto {
    pub data_url: String,
    pub export_width: u32,
    pub export_height: u32,
    pub preview_width: u32,
    pub preview_height: u32,
    pub estimated_bytes: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExportDto {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub bytes_len: usize,
    pub format: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToastPayload {
    pub message: String,
    pub path: Option<String>,
    pub kind: String,
}

// ---------------------------------------------------------------------------
// Activation reconciliation
// ---------------------------------------------------------------------------

/// How long after a requested activation change we ask the runtime to
/// re-report its state, and when we stop waiting and trust the last report.
const ACTIVATION_RECONCILE_AFTER: Duration = Duration::from_millis(600);
const ACTIVATION_GIVE_UP_AFTER: Duration = Duration::from_secs(4);

#[derive(Debug, PartialEq, Eq)]
enum ActivationWatchStep {
    Idle,
    RequestState,
    GiveUp,
}

/// Single source of truth for the activation state.
///
/// `desired` is what the user asked for (hotkey / tray / UI), `observed` is
/// what the overlay runtime last reported, and `pending` counts commands that
/// were sent but not acknowledged yet. A state report only overwrites
/// `desired` when nothing is in flight, so a stale echo can never flip the
/// meaning of the next press (the classic toggle-race).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ActivationState {
    desired: bool,
    observed: bool,
    pending: u32,
}

impl ActivationState {
    /// Ask for `active`. Returns true when a command must be sent.
    fn request(&mut self, active: bool) -> bool {
        if self.desired == active {
            return false;
        }
        self.desired = active;
        self.pending = self.pending.saturating_add(1);
        true
    }

    /// Flip the desired state; returns the state that was requested.
    fn toggle(&mut self) -> bool {
        let next = !self.desired;
        self.request(next);
        next
    }

    /// Apply an authoritative report from the overlay runtime.
    fn observe(&mut self, actual: bool) {
        self.observed = actual;
        if self.pending > 0 {
            self.pending -= 1;
        }
        if self.pending == 0 {
            // Every command has been acknowledged: the report is the truth
            // (activation may have failed, the target window may have
            // vanished, etc.). While commands are still in flight the user's
            // newer intent must win over stale echoes.
            self.desired = actual;
        }
    }

    /// After a bounded timeout: trust the last report and drop pending work.
    fn give_up(&mut self) {
        self.desired = self.observed;
        self.pending = 0;
    }

    /// Either side believes the overlay is (or should be) active. Used for
    /// Escape interception so a desync can never trap the user.
    fn effective(&self) -> bool {
        self.desired || self.observed
    }
}

/// Bounded reconciliation between the requested activation state
/// (`ActivationState::desired`) and the state reported by the overlay runtime.
///
/// A single request is sent to the runtime, and if no state event arrives in
/// time the controller falls back to the last reported state. There are no
/// unbounded retries, timers or sleeps: every step is driven by the existing
/// 100 ms event-dispatch loop and is fully deterministic.
#[derive(Default)]
struct ActivationWatch {
    pending_since: Option<Instant>,
    requested_state: bool,
}

impl ActivationWatch {
    fn begin(&mut self, now: Instant) {
        if self.pending_since.is_none() {
            self.pending_since = Some(now);
            self.requested_state = false;
        }
    }

    fn resolved(&mut self) {
        self.pending_since = None;
        self.requested_state = false;
    }

    fn poll(&mut self, now: Instant) -> ActivationWatchStep {
        let Some(since) = self.pending_since else {
            return ActivationWatchStep::Idle;
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= ACTIVATION_GIVE_UP_AFTER {
            self.resolved();
            return ActivationWatchStep::GiveUp;
        }
        if elapsed >= ACTIVATION_RECONCILE_AFTER && !self.requested_state {
            self.requested_state = true;
            return ActivationWatchStep::RequestState;
        }
        ActivationWatchStep::Idle
    }
}

// ---------------------------------------------------------------------------
// Controller
// ---------------------------------------------------------------------------

pub struct AppController {
    pub store: SettingsStore,
    pub settings: RwLock<AppSettings>,
    pub runtime: RwLock<OverlayRuntimeState>,
    pub hotkeys: Option<Arc<HotkeyManager>>,
    /// Why global hotkeys are degraded this session ("unavailable"/"broken").
    pub hotkey_warning: Option<String>,
    pub fonts: Arc<FontStore>,
    pub overlay: RwLock<Option<OverlayHandle>>,
    overlay_join: Mutex<Option<JoinHandle<()>>>,
    app: OnceLock<AppHandle>,
    /// Single source of truth for activation (desired/observed/pending).
    activation: Mutex<ActivationState>,
    /// Bounded reconciliation between the requested and the reported
    /// activation state (see [`ActivationWatch`]).
    activation_watch: Mutex<ActivationWatch>,
    quitting: AtomicBool,
    recording: AtomicBool,
    /// Set while a "copy region to clipboard" selection is awaiting its
    /// `RegionSelected` event, so it is not mistaken for an export region.
    pending_region_copy: AtomicBool,
    /// Last signal produced by the OS hook, for deduplicating the UI fallback.
    last_hook_signal: Mutex<Option<(HotkeyAction, bool, Instant)>>,
    save_dirty: AtomicBool,
    /// Serialises every settings snapshot+write (command save, retry worker, shutdown).
    save_lock: Mutex<()>,
    /// `Some(reason)` when the settings file on disk must not be modified this
    /// session (written by a newer version, unreadable, or read-only self-check).
    read_only: Mutex<Option<String>>,
    /// True for the read-only `--selfcheck` bootstrap (no overlay/hook/workers).
    readonly_bootstrap: bool,
    /// Whether the tray icon was created successfully. Without a tray the
    /// app must never hide its only window.
    tray_available: AtomicBool,
    /// Dedicated critical writers, joined without detaching during shutdown.
    saver: Mutex<Option<JoinHandle<()>>>,
    autosave: Mutex<Option<JoinHandle<()>>>,
    log: LogHandle,
    last_export: Mutex<Option<ExportOutcome>>,
    last_screenshot: Mutex<Option<std::path::PathBuf>>,
    started: Instant,
    cli: CliOptions,
    portable: bool,
    sessions: SessionStore,
    i18n_text: RwLock<I18nBundle>,
    recovery: Mutex<Option<(SessionMeta, SessionData)>>,
    /// `(runtime revision, autosave holds objects)` of the last autosave tick.
    autosave_rev: Mutex<Option<(u64, bool)>>,
    /// Window receiving `WM_QUERYENDSESSION` / `WM_ENDSESSION`.
    session_watcher: Mutex<Option<win::SessionEndWatcher>>,
    /// Last time full settings were emitted for a geometry drag event.
    last_geometry_emit: Mutex<Option<Instant>>,
    /// Trailing-edge flag for throttled geometry emissions.
    geometry_emit_pending: AtomicBool,
    /// Broadcast stop signal + join handles for all background worker threads.
    shutdown_signal: ShutdownSignal,
    workers: Mutex<Vec<JoinHandle<()>>>,
    /// Backup path when corrupt settings were recovered at startup.
    settings_backup: Option<String>,
}

impl AppController {
    /// Load settings, start logging, fonts, hotkeys and the overlay thread.
    pub fn bootstrap(cli: CliOptions) -> Result<Arc<Self>, String> {
        Self::bootstrap_inner(cli, true)
    }

    /// Read-only bootstrap for `--selfcheck`: never writes settings, registry
    /// entries, autosaves or logs-to-be-saved, and starts no overlay, keyboard
    /// hook or background workers. Only logging and font discovery run.
    pub fn bootstrap_readonly(cli: CliOptions) -> Result<Arc<Self>, String> {
        Self::bootstrap_inner(cli, false)
    }

    fn bootstrap_inner(cli: CliOptions, full: bool) -> Result<Arc<Self>, String> {
        let mut portable = cli.portable_mode();
        let mut portable_warning: Option<String> = None;
        let store = if portable {
            // Portable mode needs a writable folder next to the exe; otherwise
            // fall back to the per-user config folder with a visible warning
            // instead of silently losing every change.
            let exe_dir = std::env::current_exe()
                .map_err(|e| format!("Could not locate the executable: {e}"))?
                .parent()
                .ok_or_else(|| "The executable has no parent folder".to_string())?
                .to_path_buf();
            match crate::config::storage::probe_dir_writable(&exe_dir) {
                Ok(()) => SettingsStore::new(exe_dir.join("settings.json")),
                Err(e) => {
                    let msg = format!(
                        "Portable mode is unavailable ({e}); falling back to the per-user configuration folder"
                    );
                    eprintln!("Luma Overlay: {msg}");
                    portable = false;
                    portable_warning = Some(msg);
                    SettingsStore::default_store()
                }
            }
        } else {
            SettingsStore::default_store()
        };
        let (mut settings, outcome) = store.load();
        let settings_backup_path = settings_recovery_backup(&outcome);
        settings.sanitize();
        let log_dir: PathBuf = if portable {
            store.directory().join("logs")
        } else {
            logging::log_directory()
        };
        let log = logging::init_in(
            log_dir,
            settings.advanced.log_level,
            settings.advanced.log_to_file,
        );
        if let Some(w) = &portable_warning {
            warn!("{w}");
        }
        let mut read_only_reason: Option<String> = None;
        if full {
            match &outcome {
                crate::config::LoadOutcome::Fresh => {
                    info!(path = %store.path().display(), "No settings file yet; writing defaults");
                    if let Err(e) = store.save(&settings) {
                        warn!(error = %e, "Could not write the initial settings file");
                    }
                }
                crate::config::LoadOutcome::Loaded => info!("Settings loaded"),
                crate::config::LoadOutcome::Migrated { from } => {
                    info!(
                        from,
                        to = SETTINGS_VERSION,
                        "Settings migrated and re-saved"
                    );
                    if let Err(e) = store.save(&settings) {
                        warn!(error = %e, "Could not save migrated settings (will retry)");
                    }
                }
                crate::config::LoadOutcome::Recovered { backup } => {
                    warn!(backup = %backup.display(), "Corrupt settings were backed up; valid sections restored")
                }
                crate::config::LoadOutcome::NewerVersion { found } => {
                    let reason = format!(
                        "Settings were written by a newer version of Luma Overlay (version {found}); the file is kept untouched and changes cannot be saved in this session"
                    );
                    warn!(found, supported = SETTINGS_VERSION, "{reason}");
                    read_only_reason = Some(reason);
                }
                crate::config::LoadOutcome::Unreadable { error } => {
                    let reason = format!(
                        "The settings file could not be read ({error}); it is kept untouched and changes cannot be saved in this session"
                    );
                    warn!("{reason}");
                    read_only_reason = Some(reason);
                }
            }
        } else {
            read_only_reason = Some("Self-check runs in read-only mode".to_string());
        }
        info!(version = env!("CARGO_PKG_VERSION"), "Starting Luma Overlay");
        info!(log_dir = %log.log_dir.display(), portable, full, "Logs directory");

        if full {
            // HWNDs are reused across processes/sessions: only keep a persisted
            // "Above app" target when the same window (process + title) is
            // still alive in this session, otherwise clear it so the user is
            // asked to choose again instead of silently tracking another app.
            let target_stale = settings
                .overlay
                .target
                .as_ref()
                .is_some_and(|t| !win::persisted_target_matches(t.hwnd, &t.process, &t.title));
            if target_stale {
                info!("Clearing a persisted target window that does not match a live window in this session");
                settings.overlay.target = None;
                if read_only_reason.is_none() {
                    if let Err(e) = store.save(&settings) {
                        warn!(error = %e, "Could not persist the cleared target window");
                    }
                }
            }
        }

        if full && read_only_reason.is_none() {
            // The 1.0.1 installer registers autostart before the first launch. Mirror that
            // registry entry into a fresh configuration so the wizard shows the real state
            // and choosing "Off" (or toggling the setting later) removes the entry.
            if !settings.general.launch_at_startup
                && !settings.general.first_run_done
                && win::autostart_matches_current()
            {
                info!("Adopting the installer-provided autostart entry into the fresh settings");
                settings.general.launch_at_startup = true;
                if let Err(e) = store.save(&settings) {
                    warn!(error = %e, "Could not persist the autostart state");
                }
            }

            // Repair / register the startup entry so it always points at this exe with --autostart.
            if settings.general.launch_at_startup {
                match win::ensure_autostart_entry(true) {
                    Ok(true) => info!("Repaired the launch-at-startup registry entry"),
                    Ok(false) => {}
                    Err(e) => warn!(error = %e, "Could not refresh launch-at-startup entry"),
                }
            }
        }

        let fonts = Arc::new(FontStore::new());
        info!("System fonts queued for background discovery");

        let mut hotkey_warning: Option<String> = None;
        let hotkeys = if full {
            match HotkeyManager::start() {
                Ok(m) => {
                    let m = Arc::new(m);
                    // Startup check: verify Escape and the OS hook, repair once if needed.
                    let report = crate::hotkeys::startup::check_escape_path(
                        || m.probe(),
                        || {
                            m.repair_hook();
                            std::thread::sleep(std::time::Duration::from_millis(80));
                            m.probe()
                        },
                    );
                    if report.repaired() {
                        info!("Keyboard hook repaired during the startup check");
                    }
                    if !report.is_ok() {
                        warn!(
                            "Escape/hotkey startup check failed; reporting hotkeys as unavailable"
                        );
                        hotkey_warning = Some("broken".to_string());
                    }
                    Some(m)
                }
                Err(e) => {
                    error!(error = %e, "Global hotkeys are unavailable in this session");
                    hotkey_warning = Some("unavailable".to_string());
                    None
                }
            }
        } else {
            None
        };

        let sessions = SessionStore::new(store.directory().join("sessions"));
        let recovery = if full {
            let rec = sessions
                .recovery_candidate()
                .or_else(|| read_pending_recovery(&sessions));
            if let Some((meta, _)) = &rec {
                info!(
                    objects = meta.desktop_objects + meta.panel_objects,
                    "Unclean previous run detected: session recovery is available"
                );
            }
            rec
        } else {
            None
        };
        let i18n_text = i18n::bundle(&settings.general.ui_language);

        let initial_state = placeholder_state(&settings);
        let controller = Arc::new(Self {
            store,
            settings: RwLock::new(settings.clone()),
            runtime: RwLock::new(initial_state),
            hotkeys,
            hotkey_warning,
            fonts: fonts.clone(),
            overlay: RwLock::new(None),
            overlay_join: Mutex::new(None),
            app: OnceLock::new(),
            activation: Mutex::new(ActivationState::default()),
            activation_watch: Mutex::new(ActivationWatch::default()),
            quitting: AtomicBool::new(false),
            recording: AtomicBool::new(false),
            pending_region_copy: AtomicBool::new(false),
            last_hook_signal: Mutex::new(None),
            save_dirty: AtomicBool::new(false),
            save_lock: Mutex::new(()),
            read_only: Mutex::new(read_only_reason),
            readonly_bootstrap: !full,
            tray_available: AtomicBool::new(false),
            saver: Mutex::new(None),
            autosave: Mutex::new(None),
            log,
            last_export: Mutex::new(None),
            last_screenshot: Mutex::new(None),
            started: Instant::now(),
            cli,
            portable,
            sessions,
            i18n_text: RwLock::new(i18n_text),
            recovery: Mutex::new(recovery),
            autosave_rev: Mutex::new(None),
            session_watcher: Mutex::new(None),
            last_geometry_emit: Mutex::new(None),
            geometry_emit_pending: AtomicBool::new(false),
            shutdown_signal: ShutdownSignal::new(),
            workers: Mutex::new(Vec::new()),
            settings_backup: settings_backup_path,
        });

        if !full {
            return Ok(controller);
        }

        let (event_tx, event_rx) = crossbeam_channel::bounded::<OverlayEvent>(EVENT_QUEUE_CAPACITY);
        let (handle, join) = match spawn_overlay(OverlayConfig {
            settings: settings.clone(),
            fonts: fonts.clone(),
            hotkeys: controller.hotkeys.clone(),
            event_tx,
        }) {
            Ok(pair) => pair,
            Err(e) => {
                controller.shutdown_signal.stop();
                if let Some(hk) = &controller.hotkeys {
                    hk.shutdown();
                }
                return Err(e);
            }
        };
        *controller.overlay.write() = Some(handle);
        *controller.overlay_join.lock() = Some(join);
        info!("Overlay runtime started");

        let mut workers = Vec::with_capacity(4);

        // Overlay event dispatcher (bounded channel; wakes periodically to notice shutdown).
        {
            let weak = Arc::downgrade(&controller);
            let stop = controller.shutdown_signal.clone();
            let worker = std::thread::Builder::new()
                .name("luma-events".into())
                .spawn(move || {
                    while !stop.is_stopped() {
                        match event_rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(ev) => match weak.upgrade() {
                                Some(c) => c.handle_overlay_event(ev),
                                None => break,
                            },
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                                if let Some(c) = weak.upgrade() {
                                    c.poll_activation_watch();
                                    c.flush_geometry_emit();
                                }
                                continue;
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                });
            match worker {
                Ok(join) => workers.push(join),
                Err(e) => warn!(error = %e, "Could not start the event dispatcher thread"),
            }
        }
        // Hotkey signal dispatcher (blocking receive for lowest latency).
        if let Some(hk) = &controller.hotkeys {
            if let Some(rx) = hk.take_receiver() {
                let weak = Arc::downgrade(&controller);
                let stop = controller.shutdown_signal.clone();
                let worker = std::thread::Builder::new()
                    .name("luma-hotkey-dispatch".into())
                    .spawn(move || {
                        while !stop.is_stopped() {
                            match rx.recv_timeout(Duration::from_millis(50)) {
                                Ok(sig) => match weak.upgrade() {
                                    Some(c) => c.on_hotkey_signal(sig),
                                    None => break,
                                },
                                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                    });
                match worker {
                    Ok(join) => workers.push(join),
                    Err(e) => warn!(error = %e, "Could not start the hotkey dispatcher thread"),
                }
            } else {
                warn!("Hotkey signal receiver was already taken; dispatcher not started");
            }
        }
        // Debounced settings saver with exponential backoff on failures.
        {
            let weak = Arc::downgrade(&controller);
            let stop = controller.shutdown_signal.clone();
            let worker = std::thread::Builder::new()
                .name("luma-settings-saver".into())
                .spawn(move || {
                    let mut retry_delay: Option<Duration> = None;
                    let mut error_announced = false;
                    loop {
                        let wait = retry_delay.unwrap_or(Duration::from_millis(180));
                        if stop.wait_timeout(wait) {
                            break;
                        }
                        let Some(c) = weak.upgrade() else { break };
                        if stop.is_stopped() || c.quitting.load(Ordering::Acquire) {
                            break;
                        }
                        if !c.save_dirty.swap(false, Ordering::AcqRel) {
                            retry_delay = None;
                            continue;
                        }
                        match c.save_settings_now() {
                            Ok(()) => {
                                retry_delay = None;
                                error_announced = false;
                            }
                            Err(e) => {
                                if c.is_read_only() {
                                    // No point retrying a read-only store.
                                    c.save_dirty.store(false, Ordering::Release);
                                    retry_delay = None;
                                    continue;
                                }
                                warn!(error = %e, "Could not save settings; will retry with backoff");
                                c.save_dirty.store(true, Ordering::Release);
                                retry_delay = Some(
                                    retry_delay
                                        .map(|d| (d * 2).min(Duration::from_secs(30)))
                                        .unwrap_or(Duration::from_millis(500)),
                                );
                                if !error_announced {
                                    error_announced = true;
                                    c.toast(format!("Could not save settings: {e}"), None);
                                }
                            }
                        }
                    }
                });
            match worker {
                Ok(join) => *controller.saver.lock() = Some(join),
                Err(e) => warn!(error = %e, "Could not start the settings saver thread"),
            }
        }
        // Crash-recovery autosave: writes the current scene to sessions/autosave.luma
        // a few seconds after the last change while it contains objects.
        {
            let weak = Arc::downgrade(&controller);
            let stop = controller.shutdown_signal.clone();
            let worker = std::thread::Builder::new()
                .name("luma-autosave".into())
                .spawn(move || loop {
                    // Re-read the interval every tick so the Advanced setting
                    // applies immediately without restarting the thread.
                    let interval = weak
                        .upgrade()
                        .map(|c| c.settings.read().advanced.autosave_debounce_ms)
                        .unwrap_or(3500)
                        .clamp(500, 15000);
                    if stop.wait_timeout(Duration::from_millis(interval as u64)) {
                        break;
                    }
                    let Some(c) = weak.upgrade() else { break };
                    if stop.is_stopped() || c.quitting.load(Ordering::Acquire) {
                        break;
                    }
                    c.autosave_tick();
                });
            match worker {
                Ok(join) => *controller.autosave.lock() = Some(join),
                Err(e) => warn!(error = %e, "Could not start the autosave thread"),
            }
        }
        // System font discovery is deliberately off the startup critical path:
        // UI/overlay begin immediately and this worker fills the family list.
        {
            let weak = Arc::downgrade(&controller);
            let fonts = fonts.clone();
            let stop = controller.shutdown_signal.clone();
            let worker = std::thread::Builder::new()
                .name("luma-fonts".into())
                .spawn(move || {
                    let started = Instant::now();
                    fonts.preload();
                    let families = fonts.families().to_vec();
                    info!(
                        families = families.len(),
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "System fonts loaded"
                    );
                    // Warm hot UI/toolbar glyphs + layouts off the startup and
                    // activation paths (first tooltip/draw frame avoids shaping).
                    let warm_started = Instant::now();
                    fonts.prewarm_hot_texts();
                    debug!(
                        elapsed_ms = warm_started.elapsed().as_millis() as u64,
                        "Hot text layouts prewarmed"
                    );
                    if !stop.is_stopped() {
                        if let Some(c) = weak.upgrade() {
                            c.emit("luma://fonts-loaded", families);
                        }
                    }
                });
            match worker {
                Ok(join) => workers.push(join),
                Err(e) => warn!(error = %e, "Could not start the font preload thread"),
            }
        }
        *controller.workers.lock() = workers;

        // Windows logoff/shutdown: flush settings and mark the autosave clean.
        {
            let weak = Arc::downgrade(&controller);
            if let Some(watcher) = win::spawn_session_end_watcher(move || {
                if let Some(c) = weak.upgrade() {
                    info!("Windows session is ending; flushing settings and autosave");
                    c.shutdown();
                }
            }) {
                *controller.session_watcher.lock() = Some(watcher);
            } else {
                warn!("Windows session-end notifications are unavailable");
            }
        }

        controller.refresh_hook_config();
        Ok(controller)
    }

    pub fn attach_app(&self, app: AppHandle) {
        let _ = self.app.set(app);
    }

    pub fn app_handle(&self) -> Option<&AppHandle> {
        self.app.get()
    }

    /// Mark the recovery autosave as clean before a normal shutdown so the next
    /// launch does not offer to "recover" an intentionally closed session.
    ///
    /// While an unclaimed crash-recovery autosave exists, `autosave.luma` is
    /// never deleted or overwritten here: only Restore/Discard resolves it.
    /// New work is persisted to the separate pending slot instead.
    fn finalize_autosave(&self) {
        let recovery_pending = self.recovery.lock().is_some();
        let Some(mut data) = self
            .overlay
            .read()
            .clone()
            .and_then(|handle| handle.export_session(Duration::from_millis(500)))
        else {
            return;
        };
        data.name = "Autosave".into();
        let has_objects = data.object_count() > 0;
        match finalize_autosave_plan(recovery_pending) {
            FinalizeAutosavePlan::PendingSlotOnly => {
                if has_objects {
                    if let Err(e) = write_pending_autosave(&self.sessions, &data, true) {
                        warn!(error = %e, "Could not mark the pending autosave clean");
                    }
                } else {
                    remove_pending_autosave(&self.sessions);
                }
            }
            FinalizeAutosavePlan::MainSlot => {
                if has_objects {
                    if let Err(e) = self.sessions.write_autosave(&data, true) {
                        warn!(error = %e, "Could not mark the autosave clean");
                    } else {
                        remove_pending_autosave(&self.sessions);
                    }
                } else {
                    self.sessions.remove_autosave();
                    remove_pending_autosave(&self.sessions);
                }
            }
        }
    }

    /// Stop every background thread, persist settings/autosave and shut the
    /// overlay thread down within a bounded time (never an unbounded join).
    pub fn shutdown(&self) {
        if self.quitting.swap(true, Ordering::AcqRel) {
            return;
        }
        info!("Shutting down (uptime {:?})", self.started.elapsed());
        // Closing the notification window never blocks, even from inside its
        // own WM_ENDSESSION callback.
        // Take the handles out of their mutexes before waiting so the lock is
        // never held for up to two seconds while a worker is being joined.
        let watcher = self.session_watcher.lock().take();
        if let Some(watcher) = watcher {
            watcher.stop();
        }
        self.shutdown_signal.stop();
        if let Some(hk) = &self.hotkeys {
            hk.shutdown();
        }
        // Critical writers are joined, never detached: a detached saver could
        // overwrite the final settings with an older snapshot. If one cannot
        // be joined in time, the corresponding final write is skipped instead.
        let mut saver_stopped = true;
        let saver_join = self.saver.lock().take();
        if let Some(join) = saver_join {
            if !join_with_timeout(join, Duration::from_millis(2000)) {
                warn!("Settings saver did not stop within the shutdown timeout; skipping the final settings write");
                saver_stopped = false;
            }
        }
        let mut autosave_stopped = true;
        let autosave_join = self.autosave.lock().take();
        if let Some(join) = autosave_join {
            if !join_with_timeout(join, Duration::from_millis(2000)) {
                warn!("Autosave worker did not stop within the shutdown timeout; skipping the final autosave write");
                autosave_stopped = false;
            }
        }
        // Non-writing workers (event dispatch, hotkey dispatch, font scan) may
        // be detached safely after the bounded wait.
        let workers = std::mem::take(&mut *self.workers.lock());
        let workers_deadline = Instant::now() + Duration::from_millis(400);
        for join in workers {
            let remaining = workers_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || !join_with_timeout(join, remaining) {
                warn!("A background worker did not stop within the shutdown timeout");
            }
        }
        if saver_stopped && !self.is_read_only() {
            let _guard = self.save_lock.lock();
            let s = self.settings.read().clone();
            if let Err(e) = self.store.save(&s) {
                warn!(error = %e, "Could not save settings during shutdown");
            }
            self.save_dirty.store(false, Ordering::Release);
        }
        if autosave_stopped {
            self.finalize_autosave();
        }
        if let Some(h) = self.overlay.read().as_ref() {
            h.quit();
        }
        let overlay_join = self.overlay_join.lock().take();
        if let Some(join) = overlay_join {
            if !join_with_timeout(join, Duration::from_millis(700)) {
                warn!("Overlay thread did not stop within the shutdown timeout");
            }
        }
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::Acquire)
    }

    /// True when the settings file must not be modified this session.
    pub fn is_read_only(&self) -> bool {
        self.read_only.lock().is_some()
    }

    /// Why settings are read-only this session, if they are.
    pub fn read_only_reason(&self) -> Option<String> {
        self.read_only.lock().clone()
    }

    /// True for the read-only `--selfcheck` bootstrap (no overlay/hook/workers).
    pub fn is_readonly_bootstrap(&self) -> bool {
        self.readonly_bootstrap
    }

    /// Record whether the tray icon was created. Without a tray the app must
    /// never hide its only window.
    pub fn set_tray_available(&self, available: bool) {
        self.tray_available.store(available, Ordering::Release);
    }

    pub fn tray_available(&self) -> bool {
        self.tray_available.load(Ordering::Acquire)
    }

    /// Close-to-tray only makes sense when there is a tray icon to restore from.
    pub fn close_to_tray_active(&self) -> bool {
        self.tray_available() && self.settings.read().general.close_to_tray
    }

    /// Serialised synchronous settings write. Returns the reason when the
    /// store is read-only, or the I/O error when the write failed.
    fn save_settings_now(&self) -> Result<(), String> {
        if let Some(reason) = self.read_only.lock().clone() {
            return Err(reason);
        }
        let _guard = self.save_lock.lock();
        let s = self.settings.read().clone();
        self.store
            .save(&s)
            .map_err(|e| format!("Could not save settings: {e}"))
    }

    // -----------------------------------------------------------------------
    // Sessions, crash recovery, localization, self-check
    // -----------------------------------------------------------------------

    fn current_session(&self, name: &str) -> Result<SessionData, String> {
        let handle = self
            .overlay
            .read()
            .clone()
            .ok_or_else(|| "The overlay is not running".to_string())?;
        let mut data = handle
            .export_session(Duration::from_millis(2500))
            .ok_or_else(|| "The overlay did not respond in time".to_string())?;
        data.name = name.to_string();
        data.saved_at_unix_ms = session::now_unix_ms();
        Ok(data)
    }

    /// Save both canvases to a new `sessions/session-*.luma` file.
    pub fn save_session(&self) -> Result<SessionMeta, String> {
        let data = self.current_session("Session")?;
        let meta = self.sessions.save_named(&data)?;
        *self.autosave_rev.lock() = None;
        Ok(meta)
    }

    pub fn list_sessions(&self) -> Vec<SessionMeta> {
        self.sessions.list()
    }

    /// Load a saved session into the overlay. The previous scene stays
    /// available through Undo on each canvas.
    pub fn load_session(&self, path: String) -> Result<SessionMeta, String> {
        let handle = self
            .overlay
            .read()
            .clone()
            .ok_or_else(|| "The overlay is not running".to_string())?;
        let (meta, data) = self.sessions.load_with_meta(&path)?;
        handle.import_session(data, Duration::from_millis(2500))?;
        *self.autosave_rev.lock() = None;
        info!(name = %meta.name, "Session loaded");
        Ok(meta)
    }

    pub fn delete_session(&self, path: String) -> Result<(), String> {
        self.sessions.delete(&path)
    }

    pub fn recovery_info(&self) -> Option<SessionMeta> {
        self.recovery.lock().as_ref().map(|(m, _)| m.clone())
    }

    /// Restore the session found in the unclean autosave.
    pub fn restore_recovery(&self) -> Result<SessionMeta, String> {
        let (meta, data) = self
            .recovery
            .lock()
            .clone()
            .ok_or_else(|| "There is no saved session to recover".to_string())?;
        let handle = self
            .overlay
            .read()
            .clone()
            .ok_or_else(|| "The overlay is not running".to_string())?;
        handle.import_session(data, Duration::from_millis(2500))?;
        *self.recovery.lock() = None;
        self.sessions.remove_autosave();
        remove_pending_autosave(&self.sessions);
        *self.autosave_rev.lock() = None;
        info!(
            objects = meta.desktop_objects + meta.panel_objects,
            "Recovered the session from the previous run"
        );
        Ok(meta)
    }

    pub fn discard_recovery(&self) {
        *self.recovery.lock() = None;
        self.sessions.remove_autosave();
        remove_pending_autosave(&self.sessions);
        *self.autosave_rev.lock() = None;
    }

    pub fn sessions_dir(&self) -> &std::path::Path {
        self.sessions.dir()
    }

    /// Periodic crash-recovery copier; cheap no-op when nothing changed.
    fn autosave_tick(&self) {
        if self.quitting.load(Ordering::Acquire) {
            return;
        }
        let Some(handle) = self.overlay.read().clone() else {
            return;
        };
        let rev = self.runtime.read().revision;
        let prev = *self.autosave_rev.lock();
        if let Some((last_rev, _)) = prev {
            if last_rev == rev {
                return;
            }
        }
        let Some(data) = handle.export_session(Duration::from_millis(1500)) else {
            return;
        };
        if self.quitting.load(Ordering::Acquire) {
            return;
        }
        // While an unclaimed crash-recovery autosave exists, new autosaves go
        // to the separate pending slot so the recovery file is never touched.
        let recovery_pending = self.recovery.lock().is_some();
        let had = prev.map(|(_, h)| h).unwrap_or(false);
        if data.object_count() == 0 {
            if had {
                if recovery_pending {
                    remove_pending_autosave(&self.sessions);
                } else {
                    self.sessions.remove_autosave();
                }
            }
            *self.autosave_rev.lock() = Some((rev, false));
        } else {
            let result = if recovery_pending {
                write_pending_autosave(&self.sessions, &data, false)
            } else {
                self.sessions.write_autosave(&data, false)
            };
            match result {
                Ok(()) => *self.autosave_rev.lock() = Some((rev, true)),
                Err(e) => warn!(error = %e, "Autosave failed"),
            }
        }
    }

    pub fn i18n_bundle(&self) -> I18nBundle {
        self.i18n_text.read().clone()
    }

    /// Run every installation check. Blocking (fonts are preloaded) – callers
    /// on the UI or tray path must run it via `spawn_blocking`/a thread.
    /// Does not write files; use [`Self::write_self_check_report`] for that.
    pub fn run_self_check(&self) -> SelfCheckReport {
        // Explicit self-check waits for (or reuses) font discovery so the
        // reported family count is always real.
        self.fonts.preload();
        selfcheck::run(self)
    }

    /// Persist `selfcheck-report.txt` in the log folder and return its path.
    pub fn write_self_check_report(&self, report: &SelfCheckReport) -> Result<PathBuf, String> {
        selfcheck::write_report_file(&self.log.log_dir, report)
    }

    /// Installed font families; waits for background discovery if needed.
    pub fn list_fonts(&self) -> Vec<String> {
        self.fonts.families().to_vec()
    }

    /// `(entry, matches_current_exe, expected_command)` for diagnostics.
    pub fn autostart_diagnostics(&self) -> (Option<String>, bool, String) {
        let expected = win::autostart_command().unwrap_or_default();
        let entry = win::autostart_entry();
        let ok = entry
            .as_deref()
            .map(|e| e.trim().eq_ignore_ascii_case(expected.trim()))
            .unwrap_or(false);
        (entry, ok, expected)
    }

    pub fn log_directory(&self) -> &std::path::Path {
        &self.log.log_dir
    }

    pub fn log_file(&self) -> PathBuf {
        self.log.current_log_file()
    }

    /// Rebuild the tray menu in the currently active language.
    pub fn refresh_tray(&self) {
        if let Some(app) = self.app.get() {
            crate::app::lifecycle::refresh_tray(app);
        }
    }

    // -----------------------------------------------------------------------
    // Emitting to the frontend
    // -----------------------------------------------------------------------

    fn emit<T: Serialize + Clone>(&self, event: &str, payload: T) {
        if let Some(app) = self.app.get() {
            if let Err(e) = app.emit(event, payload) {
                warn!(error = %e, event, "Frontend emit failed");
            }
        }
    }

    pub fn toast(&self, message: impl Into<String>, path: Option<String>) {
        let payload = ToastPayload {
            message: message.into(),
            path,
            kind: "info".into(),
        };
        self.emit("luma://toast", payload);
    }

    fn emit_settings(&self) {
        let s = self.settings.read().clone();
        self.emit("luma://settings", s);
    }

    fn mark_save(&self) {
        self.save_dirty.store(true, Ordering::Release);
    }

    /// Throttled variant for high-frequency geometry drag events: emits full
    /// settings immediately, then at most once per [`GEOMETRY_EMIT_INTERVAL`],
    /// with a trailing flush scheduled through [`Self::flush_geometry_emit`].
    fn emit_geometry_settings(&self) {
        let now = Instant::now();
        let mut last = self.last_geometry_emit.lock();
        if should_emit_geometry(*last, now) {
            *last = Some(now);
            self.geometry_emit_pending.store(false, Ordering::Release);
            drop(last);
            self.emit_settings();
        } else {
            self.geometry_emit_pending.store(true, Ordering::Release);
        }
    }

    /// Called from the event-dispatch loop's idle wake-up to deliver the final
    /// throttled geometry update after a drag ends.
    pub fn flush_geometry_emit(&self) {
        if self.geometry_emit_pending.swap(false, Ordering::AcqRel) {
            *self.last_geometry_emit.lock() = Some(Instant::now());
            self.emit_settings();
        }
    }

    fn send_overlay(&self, cmd: OverlayCommand) {
        let _ = self.try_send_overlay(cmd);
    }

    /// Insert a shape from the shape gallery (UI command).
    pub fn insert_shape(&self, kind: crate::drawing::objects::ShapeKind) {
        self.send_overlay(OverlayCommand::InsertShape(kind));
    }

    /// Insert a normalized base64 image payload into the active canvas.
    pub fn insert_image_payload(&self, data: String, width: u32, height: u32) {
        self.send_overlay(OverlayCommand::InsertImage {
            data,
            width,
            height,
        });
    }

    /// Jump the active canvas history to a specific undo depth.
    pub fn history_jump(&self, target: usize) {
        self.send_overlay(OverlayCommand::HistoryJump(target));
    }

    /// Run a selection quick action (UI command).
    pub fn selection_action(&self, action: crate::drawing::engine::SelectionAction) {
        self.send_overlay(OverlayCommand::SelectionAction(action));
    }

    /// Like `send_overlay` but reports whether the command was accepted, so
    /// activation requests can reconcile instead of silently desyncing.
    fn try_send_overlay(&self, cmd: OverlayCommand) -> bool {
        match self.overlay.read().as_ref() {
            Some(h) => h.send(cmd),
            None => false,
        }
    }

    // -----------------------------------------------------------------------
    // Hotkeys
    // -----------------------------------------------------------------------

    pub fn refresh_hook_config(&self) {
        let Some(hk) = &self.hotkeys else { return };
        let intent_active = self.activation.lock().effective();
        let (runtime_active, region_selecting) = {
            let rt = self.runtime.read();
            (rt.active, rt.region_selecting)
        };
        // Escape must stay live if either the requested or the reported state is
        // active; a desync between them must never leave the user unable to exit.
        let active = intent_active || runtime_active;
        // While the UI is recording a new shortcut, no shortcut may fire or be
        // swallowed - including the built-in Escape exit (the recorder needs it).
        let recording = self.recording.load(Ordering::Acquire);
        // The built-in Escape exit stays live for the active overlay and for the export region
        // selector (which can be open while the overlay itself is inactive).
        // Borrow the settings for the short config build instead of cloning the
        // whole AppSettings (bindings map, recent colours, strings) on every
        // hotkey activation/deactivation.
        let cfg: HookConfig = {
            let s = self.settings.read();
            build_hook_config_for(
                &s.hotkeys,
                s.overlay.activation_mode,
                active,
                region_selecting,
                recording,
                s.advanced.hotkey_watchdog_ms,
            )
        };
        hk.set_config(cfg);
    }

    /// Suspend or resume global hotkey processing while the UI records a shortcut.
    pub fn set_recording(&self, recording: bool) {
        self.recording.store(recording, Ordering::Release);
        self.refresh_hook_config();
    }

    /// Fallback for chords typed into the settings window. On some systems the
    /// low-level hook does not receive input while our own window is focused,
    /// so the UI forwards matching chords. A very recent hook signal wins, so a
    /// working hook and this fallback can never fire the same press twice.
    pub fn ui_hotkey_fallback(self: &Arc<Self>, action: HotkeyAction, pressed: bool) -> bool {
        {
            let mut last = self.last_hook_signal.lock();
            if let Some((a, p, at)) = *last {
                if a == action && p == pressed && at.elapsed() < Duration::from_millis(300) {
                    return false;
                }
            }
            *last = Some((action, pressed, Instant::now()));
        }
        self.on_hotkey_signal(crate::hotkeys::state::HotkeySignal { action, pressed });
        true
    }

    pub fn on_hotkey_signal(self: &Arc<Self>, sig: crate::hotkeys::state::HotkeySignal) {
        if self.quitting.load(Ordering::Acquire) {
            return;
        }
        *self.last_hook_signal.lock() = Some((sig.action, sig.pressed, Instant::now()));
        let mode = self.settings.read().overlay.activation_mode;
        let active = self.activation.lock().desired;
        if sig.action != HotkeyAction::HoldActivate {
            tracing::debug!(action = ?sig.action, pressed = sig.pressed, active, "hotkey signal");
        }
        match sig.action {
            HotkeyAction::HoldActivate => {
                if mode != ActivationMode::Hold {
                    return;
                }
                if sig.pressed {
                    self.request_activate();
                } else {
                    self.request_deactivate();
                }
            }
            HotkeyAction::ToggleActivate => {
                if mode != ActivationMode::Toggle || !sig.pressed {
                    return;
                }
                if active {
                    self.request_deactivate();
                } else {
                    self.request_activate();
                }
            }
            HotkeyAction::ToggleOff => {
                // Built-in Escape (and any user-assigned "Turn off overlay" chord) is routed
                // over the runtime: in Locked mode it unlocks back to the previous mode,
                // in every other mode it dismisses the overlay, and during region selection
                // (even while the overlay is inactive) it cancels the selection.
                let region_selecting = self.runtime.read().region_selecting;
                let runtime_active = self.runtime.read().active;
                // Send it even if only the runtime (not the intent) believes the
                // overlay is active: Escape is harmless when it is not.
                if sig.pressed && (active || runtime_active || region_selecting) {
                    self.send_overlay(OverlayCommand::Escape);
                }
            }
            _ => {
                if !sig.pressed || !active {
                    return;
                }
                match sig.action {
                    HotkeyAction::ToggleClickThrough => {
                        self.send_overlay(OverlayCommand::ToggleClickThrough)
                    }
                    HotkeyAction::CycleMouseMode => {
                        self.send_overlay(OverlayCommand::CycleMouseMode)
                    }
                    HotkeyAction::Undo => self.send_overlay(OverlayCommand::Undo),
                    HotkeyAction::Redo => self.send_overlay(OverlayCommand::Redo),
                    HotkeyAction::SelectAll => self.send_overlay(OverlayCommand::SelectAll),
                    HotkeyAction::CopySelection => self.send_overlay(OverlayCommand::Copy),
                    HotkeyAction::PasteClipboard => self.send_overlay(OverlayCommand::Paste),
                    HotkeyAction::DuplicateSelection => {
                        self.send_overlay(OverlayCommand::Duplicate)
                    }
                    HotkeyAction::DeleteSelection => {
                        self.send_overlay(OverlayCommand::DeleteSelection)
                    }
                    HotkeyAction::ClearAll => self.send_overlay(OverlayCommand::ClearAll),
                    HotkeyAction::ExportQuick => self.spawn_quick_export(),
                    HotkeyAction::ToggleToolbar => self.send_overlay(OverlayCommand::ToggleToolbar),
                    HotkeyAction::ToggleGrid => self.send_overlay(OverlayCommand::ToggleGrid),
                    HotkeyAction::ResetView => self.send_overlay(OverlayCommand::ResetView),
                    HotkeyAction::ZoomIn => self.send_overlay(OverlayCommand::ZoomIn),
                    HotkeyAction::ZoomOut => self.send_overlay(OverlayCommand::ZoomOut),
                    HotkeyAction::CopyCanvasImage => self.spawn_copy_canvas(),
                    HotkeyAction::TogglePanel => self.send_overlay(OverlayCommand::TogglePanel),
                    HotkeyAction::BeginRegionSelect => self.begin_region_selection(),
                    HotkeyAction::SaveSession => self.spawn_save_session(),
                    HotkeyAction::TogglePenPressure => {
                        self.send_overlay(OverlayCommand::TogglePenPressure)
                    }
                    HotkeyAction::ToggleAutoShape => {
                        self.send_overlay(OverlayCommand::ToggleAutoShape)
                    }
                    HotkeyAction::ColorNext => self.send_overlay(OverlayCommand::CycleColor(1)),
                    HotkeyAction::ColorPrev => self.send_overlay(OverlayCommand::CycleColor(-1)),
                    HotkeyAction::SizeUp => self.send_overlay(OverlayCommand::AdjustSize(2.0)),
                    HotkeyAction::SizeDown => self.send_overlay(OverlayCommand::AdjustSize(-2.0)),
                    HotkeyAction::OpacityUp => {
                        self.send_overlay(OverlayCommand::AdjustOpacity(0.05))
                    }
                    HotkeyAction::OpacityDown => {
                        self.send_overlay(OverlayCommand::AdjustOpacity(-0.05))
                    }
                    HotkeyAction::ToolSelect => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Select))
                    }
                    HotkeyAction::ToolPen => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Pen))
                    }
                    HotkeyAction::ToolPencil => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Pencil))
                    }
                    HotkeyAction::ToolBrush => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Brush))
                    }
                    HotkeyAction::ToolHighlighter => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Highlighter))
                    }
                    HotkeyAction::ToolMarker => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Marker))
                    }
                    HotkeyAction::ToolEraser => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Eraser))
                    }
                    HotkeyAction::ToolLine => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Line))
                    }
                    HotkeyAction::ToolArrow => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Arrow))
                    }
                    HotkeyAction::ToolRectangle => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Rectangle))
                    }
                    HotkeyAction::ToolEllipse => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Ellipse))
                    }
                    HotkeyAction::ToolText => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Text))
                    }
                    HotkeyAction::ToolStickyNote => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::StickyNote))
                    }
                    HotkeyAction::ToolNumberedMarker => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::NumberedMarker))
                    }
                    HotkeyAction::ToolLaser => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Laser))
                    }
                    HotkeyAction::ToolSpotlight => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Spotlight))
                    }
                    HotkeyAction::ToolRuler => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Ruler))
                    }
                    HotkeyAction::ToolColorPicker => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::ColorPicker))
                    }
                    HotkeyAction::ToolScreenshot => {
                        self.send_overlay(OverlayCommand::SetTool(ToolKind::Screenshot))
                    }
                    HotkeyAction::Preset1 => self.send_overlay(OverlayCommand::ApplyPreset(0)),
                    HotkeyAction::Preset2 => self.send_overlay(OverlayCommand::ApplyPreset(1)),
                    HotkeyAction::Preset3 => self.send_overlay(OverlayCommand::ApplyPreset(2)),
                    HotkeyAction::Preset4 => self.send_overlay(OverlayCommand::ApplyPreset(3)),
                    HotkeyAction::Preset5 => self.send_overlay(OverlayCommand::ApplyPreset(4)),
                    HotkeyAction::Preset6 => self.send_overlay(OverlayCommand::ApplyPreset(5)),
                    HotkeyAction::Preset7 => self.send_overlay(OverlayCommand::ApplyPreset(6)),
                    HotkeyAction::Preset8 => self.send_overlay(OverlayCommand::ApplyPreset(7)),
                    HotkeyAction::Preset9 => self.send_overlay(OverlayCommand::ApplyPreset(8)),
                    HotkeyAction::HoldActivate
                    | HotkeyAction::ToggleActivate
                    | HotkeyAction::ToggleOff => {}
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Activation requests
    // -----------------------------------------------------------------------

    pub fn request_activate(self: &Arc<Self>) {
        if self.quitting.load(Ordering::Acquire) {
            return;
        }
        if self.activation.lock().request(true) {
            self.dispatch_activation(true);
        }
    }

    pub fn request_deactivate(&self) {
        if self.activation.lock().request(false) {
            self.dispatch_activation(false);
        }
    }

    pub fn request_toggle(self: &Arc<Self>) {
        if self.quitting.load(Ordering::Acquire) {
            return;
        }
        // The decision and the state change happen under one lock, so two
        // rapid presses can never both see the same old value.
        let next = self.activation.lock().toggle();
        self.dispatch_activation(next);
    }

    fn dispatch_activation(&self, active: bool) {
        self.refresh_hook_config();
        self.begin_activation_watch();
        let cmd = if active {
            OverlayCommand::Activate
        } else {
            OverlayCommand::Deactivate
        };
        if !self.try_send_overlay(cmd) {
            warn!(
                active,
                "Overlay command queue rejected the activation command; reverting"
            );
            self.activation.lock().give_up();
            self.resolve_activation_watch();
            self.refresh_hook_config();
        }
    }

    fn begin_activation_watch(&self) {
        self.activation_watch.lock().begin(Instant::now());
    }

    fn resolve_activation_watch(&self) {
        self.activation_watch.lock().resolved();
    }

    /// Called periodically by the overlay event dispatcher. Never retries
    /// forever: it asks the runtime for its state once, and if no answer
    /// arrives within a bounded time it returns to the last reported state.
    pub fn poll_activation_watch(&self) {
        let step = self.activation_watch.lock().poll(Instant::now());
        match step {
            ActivationWatchStep::Idle => {}
            ActivationWatchStep::RequestState => {
                tracing::debug!("Activation state not confirmed yet; asking the overlay");
                self.send_overlay(OverlayCommand::RequestState);
            }
            ActivationWatchStep::GiveUp => {
                let mut act = self.activation.lock();
                let actual = self.runtime.read().active;
                warn!(
                    desired = act.desired,
                    observed = act.observed,
                    actual,
                    "Activation state did not converge; falling back to the overlay's reported state"
                );
                act.give_up();
                drop(act);
                self.refresh_hook_config();
            }
        }
    }

    // -----------------------------------------------------------------------
    // Overlay events
    // -----------------------------------------------------------------------

    fn handle_overlay_event(self: &Arc<Self>, ev: OverlayEvent) {
        match ev {
            OverlayEvent::State(state) => {
                let actual_active = state.active;
                let actual_mode = state.mouse_mode;
                let prev_region_selecting = self.runtime.read().region_selecting;
                *self.runtime.write() = (*state).clone();
                // Reconcile activation intent (activation may fail or the target window may vanish).
                // Region selection also changes the live hook config (built-in Escape exit).
                let activation_changed = {
                    let mut act = self.activation.lock();
                    let before = (act.effective(), act.desired);
                    act.observe(actual_active);
                    before != (act.effective(), act.desired)
                };
                // Any authoritative state report resolves a pending activation
                // request, even when the value did not change.
                self.resolve_activation_watch();
                if activation_changed || prev_region_selecting != state.region_selecting {
                    self.refresh_hook_config();
                }
                // Persist a mouse mode changed from the overlay (hotkey / toolbar).
                let mut settings_changed = false;
                {
                    let mut s = self.settings.write();
                    if s.overlay.interaction_mode != actual_mode && actual_active {
                        s.overlay.interaction_mode = actual_mode;
                        settings_changed = true;
                    }
                }
                if settings_changed {
                    self.mark_save();
                    self.emit_settings();
                }
                self.emit("luma://state", (*state).clone());
            }
            OverlayEvent::ParamsChanged(params) => {
                // Map every engine parameter back into settings through the
                // exhaustive `ToolParams::apply_to_settings` (DR-21) so that
                // hotkey toggles (pen pressure, auto-shape, …) persist and
                // cannot be reverted by a later WebView save.
                let changed = {
                    let mut s = self.settings.write();
                    let changed = params.apply_to_settings(&mut s);
                    if changed {
                        s.sanitize();
                    }
                    changed
                };
                if changed {
                    self.mark_save();
                    self.emit_settings();
                }
            }
            OverlayEvent::Toast(message) => self.toast(message, None),
            OverlayEvent::ScreenshotCaptured(res) => {
                let settings = self.settings.read().clone();
                let weak = Arc::downgrade(self);
                let _ = std::thread::Builder::new()
                    .name("luma-screenshot-save".into())
                    .spawn(move || {
                        if settings.export.screenshot_copy_to_clipboard {
                            match export::encode_screenshot_png(&res.capture) {
                                Ok(png) => {
                                    #[cfg(windows)]
                                    if let Err(e) = crate::platform::windows::set_clipboard_image(
                                        res.capture.width,
                                        res.capture.height,
                                        &res.capture.rgba,
                                        &png,
                                    ) {
                                        warn!(error = %e, "Screenshot clipboard copy failed");
                                    }
                                    let _ = png;
                                }
                                Err(e) => {
                                    warn!(error = %e, "Screenshot clipboard encoding failed");
                                }
                            }
                        }
                        match export::save_screenshot_png(&res.capture, &settings.export) {
                            Ok(path) => {
                                if let Some(c) = weak.upgrade() {
                                    *c.last_screenshot.lock() = Some(path.clone());
                                    let name = path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_default();
                                    c.toast(
                                        format!("Screenshot saved · {name}"),
                                        Some(path.to_string_lossy().to_string()),
                                    );
                                }
                            }
                            Err(e) => {
                                if let Some(c) = weak.upgrade() {
                                    c.toast(format!("Screenshot failed: {e}"), None);
                                }
                            }
                        }
                    });
            }
            OverlayEvent::RegionSelected(region) => {
                // A region picked for "copy to clipboard" is consumed here and
                // must not overwrite the export region setting.
                if self.pending_region_copy.swap(false, Ordering::SeqCst) {
                    self.spawn_copy_region(region);
                    return;
                }
                let mut s = self.settings.write();
                s.export.region = Some(region);
                s.export.scope = ExportScope::SelectedRegion;
                s.sanitize();
                drop(s);
                self.mark_save();
                self.emit_settings();
                self.toast(
                    format!(
                        "Region selected · {} × {} px",
                        region.width.round() as i32,
                        region.height.round() as i32
                    ),
                    None,
                );
            }
            OverlayEvent::PanelRectChanged {
                x,
                y,
                width,
                height,
            } => {
                {
                    let mut s = self.settings.write();
                    s.overlay.panel.x = Some(x);
                    s.overlay.panel.y = Some(y);
                    s.overlay.panel.width = width;
                    s.overlay.panel.height = height;
                }
                // Persist the latest geometry (the saver debounces), but do
                // not clone/broadcast the full settings on every mouse move.
                self.mark_save();
                self.emit_geometry_settings();
            }
            OverlayEvent::PanelPinnedChanged(pinned) => {
                self.settings.write().overlay.panel.pinned = pinned;
                self.mark_save();
                self.emit_settings();
            }
            OverlayEvent::ToolbarMoved { x, y } => {
                self.settings.write().appearance.toolbar_position = Some([x, y]);
                self.mark_save();
                self.emit_geometry_settings();
            }
            OverlayEvent::BackdropChanged { intensity } => {
                let changed = {
                    let mut s = self.settings.write();
                    if (s.overlay.backdrop_intensity - intensity).abs() > 0.001 {
                        s.overlay.backdrop_intensity = intensity;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    self.mark_save();
                    self.emit_settings();
                }
            }
            OverlayEvent::QuickExportRequested => self.spawn_quick_export(),
            OverlayEvent::ToolbarOrientationChanged(orientation) => {
                let changed = {
                    let mut s = self.settings.write();
                    if s.appearance.toolbar_orientation != orientation {
                        s.appearance.toolbar_orientation = orientation;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    self.mark_save();
                    self.emit_settings();
                }
            }
            OverlayEvent::BackdropModeChanged(mode) => {
                let changed = {
                    let mut s = self.settings.write();
                    if s.overlay.backdrop != mode {
                        s.overlay.backdrop = mode;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    self.mark_save();
                    self.emit_settings();
                }
            }
            OverlayEvent::SaveSessionRequested => self.spawn_save_session(),
            OverlayEvent::CopyCanvasRequested => self.spawn_copy_canvas(),
        }
    }

    // -----------------------------------------------------------------------
    // Settings
    // -----------------------------------------------------------------------

    pub fn update_settings(self: &Arc<Self>, incoming: AppSettings) -> Result<AppSettings, String> {
        if let Some(reason) = self.read_only.lock().clone() {
            return Err(reason);
        }
        if self.quitting.load(Ordering::Acquire) {
            return Err("The application is shutting down".into());
        }
        let mut new = incoming;
        new.sanitize();
        let old = self.settings.read().clone();
        let mut notes: Vec<String> = Vec::new();
        if new.general.launch_at_startup != old.general.launch_at_startup {
            match win::set_launch_at_startup(new.general.launch_at_startup) {
                Ok(()) => {}
                Err(e) => {
                    new.general.launch_at_startup = old.general.launch_at_startup;
                    notes.push(format!("Startup setting not changed: {e}"));
                }
            }
        }
        if new.advanced.log_level != old.advanced.log_level
            || new.advanced.log_to_file != old.advanced.log_to_file
        {
            self.log
                .apply(new.advanced.log_level, new.advanced.log_to_file);
        }
        let language_changed = new.general.ui_language != old.general.ui_language;
        *self.settings.write() = new.clone();
        self.mark_save();
        if language_changed {
            *self.i18n_text.write() = i18n::bundle(&new.general.ui_language);
            self.refresh_tray();
        }
        let hotkey_deps_changed = new.hotkeys != old.hotkeys
            || new.overlay.activation_mode != old.overlay.activation_mode
            || new.advanced.hotkey_watchdog_ms != old.advanced.hotkey_watchdog_ms;
        if hotkey_deps_changed {
            self.refresh_hook_config();
        }
        self.send_overlay(OverlayCommand::ApplySettings(Box::new(new.clone())));
        self.emit_settings();
        for n in notes {
            self.toast(n, None);
        }
        // Persist synchronously before reporting success so a read-only or
        // full disk is surfaced to the caller instead of being silently lost.
        self.save_dirty.store(true, Ordering::Release);
        match self.save_settings_now() {
            Ok(()) => {
                self.save_dirty.store(false, Ordering::Release);
                Ok(new)
            }
            Err(e) => {
                warn!(error = %e, "Could not save settings after an update; the retry worker will keep trying");
                Err(e)
            }
        }
    }

    pub fn reset_all_settings(self: &Arc<Self>) -> Result<AppSettings, String> {
        let old = self.settings.read().clone();
        let mut defaults = AppSettings::default();
        // Reset restores every preference but keeps the user's chosen language
        // and never replays the first-run wizard.
        defaults.general.ui_language = old.general.ui_language;
        defaults.general.first_run_done = true;
        self.update_settings(defaults)
    }

    pub fn reset_hotkeys(self: &Arc<Self>) -> Result<AppSettings, String> {
        let mut s = self.settings.read().clone();
        s.hotkeys = HotkeysSettings::default();
        self.update_settings(s)
    }

    /// Reset a single settings page to its factory defaults while leaving every
    /// other page untouched. The General page keeps the interface language and
    /// the completed-wizard flag, matching the full reset behaviour.
    pub fn reset_settings_section(self: &Arc<Self>, section: &str) -> Result<AppSettings, String> {
        let mut s = self.settings.read().clone();
        if !reset_settings_section_values(&mut s, section) {
            return Err("Unknown settings section".into());
        }
        s.sanitize();
        self.update_settings(s)
    }

    /// Write a portable JSON snapshot of every preference into `folder` and
    /// return the new file path. The folder must pass the same validation as
    /// export destinations; the file name is unique and never overwritten.
    pub fn export_settings_profile(&self, folder: &str) -> Result<PathBuf, String> {
        let dir = export::validate_export_directory(std::path::Path::new(folder.trim()))
            .map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create the profile folder: {e}"))?;
        let settings = self.settings.read().clone();
        let json = serde_json::to_vec_pretty(&settings)
            .map_err(|e| format!("Could not serialise settings: {e}"))?;
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        for attempt in 0..100u32 {
            let name = if attempt == 0 {
                format!("Luma-Profile-{secs}.json")
            } else {
                format!("Luma-Profile-{secs}-{attempt}.json")
            };
            let path = dir.join(name);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut f) => {
                    use std::io::Write as _;
                    f.write_all(&json)
                        .and_then(|_| f.sync_all())
                        .map_err(|e| format!("Could not write the settings profile: {e}"))?;
                    return Ok(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Could not write the settings profile: {e}")),
            }
        }
        Err("Could not find a free profile file name".into())
    }

    /// Read a settings profile chosen by the user and apply it atomically.
    /// Oversized, malformed or newer-version files are rejected before any
    /// current setting changes.
    pub fn import_settings_profile(self: &Arc<Self>, path: &str) -> Result<AppSettings, String> {
        const MAX_PROFILE_BYTES: u64 = 2 * 1024 * 1024;
        let p = std::path::Path::new(path);
        let meta = std::fs::metadata(p).map_err(|e| format!("Could not read the profile: {e}"))?;
        if !meta.is_file() {
            return Err("The profile path is not a file".into());
        }
        if meta.len() > MAX_PROFILE_BYTES {
            return Err("The profile file is too large".into());
        }
        let raw =
            std::fs::read_to_string(p).map_err(|e| format!("Could not read the profile: {e}"))?;
        let imported = parse_settings_profile(&raw)?;
        self.update_settings(imported)
    }

    pub fn validate_hotkey(&self, action: HotkeyAction, raw: &str) -> ValidationDto {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return ValidationDto {
                canonical: None,
                level: "ok".into(),
                message: None,
                conflicts: vec![],
                probe: "skipped".into(),
                probe_message: None,
            };
        }
        let chord = match trimmed.parse::<Chord>() {
            Ok(c) => c,
            Err(e) => {
                return ValidationDto {
                    canonical: None,
                    level: "unavailable".into(),
                    message: Some(e.to_string()),
                    conflicts: vec![],
                    probe: "skipped".into(),
                    probe_message: None,
                }
            }
        };
        let pure = actions::validate_single(action, &chord);
        let settings = self.settings.read().clone();
        let conflicts = actions::find_conflicts(action, &chord, &settings.hotkeys.bindings);
        let mut level = "ok";
        let mut message: Option<String> = None;
        match &pure {
            BindingAvailability::Available => {}
            BindingAvailability::Warning(m) => {
                level = "warning";
                message = Some(m.clone());
            }
            BindingAvailability::Unavailable(m) => {
                level = "unavailable";
                message = Some(m.clone());
            }
        }
        if !conflicts.is_empty() && level != "unavailable" {
            let names: Vec<String> = conflicts
                .iter()
                .map(|a| actions::meta(*a).label.to_string())
                .collect();
            let conflict_msg = format!(
                "Also assigned to {}. Only the first matching action will run — pick a unique shortcut.",
                names.join(", ")
            );
            level = "warning";
            message = Some(match message {
                Some(existing) => format!("{existing} {conflict_msg}"),
                None => conflict_msg,
            });
        }
        let mut probe = "skipped".to_string();
        let mut probe_message: Option<String> = None;
        if pure.is_usable() {
            match manager::probe_chord(&chord) {
                ProbeResult::Available => probe = "available".into(),
                ProbeResult::InUse => {
                    probe = "in_use".into();
                    let msg = "Another application has already registered this shortcut. It may not reach Luma — consider choosing another.".to_string();
                    probe_message = Some(msg.clone());
                    if level == "ok" {
                        level = "warning";
                        message = Some(msg);
                    }
                }
                ProbeResult::Unavailable(reason) => {
                    probe = "unavailable".into();
                    probe_message = Some(reason.clone());
                    level = "unavailable";
                    message = Some(match message {
                        Some(existing) => format!("{existing} {reason}"),
                        None => reason,
                    });
                }
            }
        }
        ValidationDto {
            canonical: Some(chord.to_string()),
            level: level.into(),
            message,
            conflicts: conflicts
                .iter()
                .map(|a| actions::meta(*a).id.to_string())
                .collect(),
            probe,
            probe_message,
        }
    }

    pub fn hotkey_reports(&self) -> Vec<BindingReportDto> {
        let settings = self.settings.read().clone();
        actions::validate_bindings(&settings.hotkeys.bindings)
            .into_iter()
            .map(|r| BindingReportDto {
                action: actions::meta(r.action).id.to_string(),
                chord: r.chord.map(|c| c.to_string()),
                level: match &r.availability {
                    BindingAvailability::Available => "ok".into(),
                    BindingAvailability::Warning(_) => "warning".into(),
                    BindingAvailability::Unavailable(_) => "unavailable".into(),
                },
                message: r.availability.message().map(str::to_string),
                conflicts: r
                    .conflicts
                    .iter()
                    .map(|a| actions::meta(*a).id.to_string())
                    .collect(),
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // Snapshots, export, region selection
    // -----------------------------------------------------------------------

    pub fn snapshot(&self, timeout: Duration) -> Option<SceneSnapshot> {
        self.overlay
            .read()
            .as_ref()
            .and_then(|h| h.snapshot(timeout))
    }

    pub fn export_state(&self) -> SettingsStore {
        self.store.clone()
    }

    fn export_settings(&self) -> ExportSettings {
        self.settings.read().export.clone()
    }

    pub fn export_preview_blocking(&self, settings: ExportSettings) -> Result<PreviewDto, String> {
        let snap = self
            .snapshot(Duration::from_millis(2500))
            .ok_or_else(|| "The overlay did not respond in time".to_string())?;
        let p = export::preview_export(&snap, &settings).map_err(|e| e.to_string())?;
        Ok(PreviewDto {
            data_url: p.data_url,
            export_width: p.export_width,
            export_height: p.export_height,
            preview_width: p.preview_width,
            preview_height: p.preview_height,
            estimated_bytes: p.estimated_bytes,
        })
    }

    pub fn export_blocking(
        self: &Arc<Self>,
        settings: ExportSettings,
    ) -> Result<ExportDto, String> {
        let snap = self
            .snapshot(Duration::from_millis(2500))
            .ok_or_else(|| "The overlay did not respond in time".to_string())?;
        let outcome = export::export_to_file(&snap, &settings).map_err(|e| e.to_string())?;
        let dto = ExportDto {
            path: outcome.path.to_string_lossy().to_string(),
            width: outcome.width,
            height: outcome.height,
            bytes_len: outcome.bytes_len,
            format: outcome.format.extension().into(),
        };
        *self.last_export.lock() = Some(outcome.clone());
        if settings.open_folder_after_export {
            win::reveal_in_explorer(&outcome.path);
        }
        let name = outcome
            .path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        self.emit("luma://export", dto.clone());
        self.toast(
            format!("Exported {name} · {} × {}", outcome.width, outcome.height),
            Some(outcome.path.to_string_lossy().to_string()),
        );
        Ok(dto)
    }

    pub fn spawn_quick_export(self: &Arc<Self>) {
        let settings = self.export_settings();
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("luma-quick-export".into())
            .spawn(move || {
                let Some(c) = weak.upgrade() else { return };
                match c.export_blocking(settings.clone()) {
                    Ok(_) => {}
                    Err(e) => {
                        // Quick export uses the configured scope; fall back to all displays if no region exists yet.
                        if settings.scope == ExportScope::SelectedRegion
                            && settings.region.is_none()
                        {
                            let mut fallback = settings.clone();
                            fallback.scope = ExportScope::AllDisplays;
                            if let Err(e2) = c.export_blocking(fallback) {
                                c.toast(format!("Export failed: {e2}"), None);
                            }
                        } else {
                            c.toast(format!("Export failed: {e}"), None);
                        }
                    }
                }
            });
    }

    /// Copy the current drawing (all displays, 1:1, transparent PNG) to the
    /// Windows clipboard as a bitmap plus PNG.
    pub fn copy_canvas_blocking(&self) -> Result<(u32, u32), String> {
        let snap = self
            .snapshot(Duration::from_millis(2500))
            .ok_or_else(|| "The overlay did not respond in time".to_string())?;
        let mut settings = self.export_settings();
        settings.format = crate::config::settings::ExportFormat::Png;
        settings.scope = ExportScope::AllDisplays;
        settings.scale = 1.0;
        settings.transparent_background = true;
        settings.region = None;
        let plan = crate::export::plan_export(&snap, &settings).map_err(|e| e.to_string())?;
        let pixmap = crate::export::render_plan(&plan, &snap.fonts).map_err(|e| e.to_string())?;
        let (w, h) = (pixmap.width(), pixmap.height());
        let png = crate::export::encode_plan(&pixmap, &plan).map_err(|e| e.to_string())?;
        // DR-18: return an error instead of aborting on allocation failure and
        // release the premultiplied pixmap as soon as the straight-alpha copy
        // exists so the clipboard path never holds an extra 320 MB buffer.
        let rgba = crate::export::try_unpremultiply(&pixmap).map_err(|e| e.to_string())?;
        drop(pixmap);
        #[cfg(windows)]
        crate::platform::windows::set_clipboard_image(w, h, &rgba, &png)?;
        Ok((w, h))
    }

    pub fn spawn_save_session(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("luma-save-session".into())
            .spawn(move || {
                let Some(c) = weak.upgrade() else { return };
                match c.save_session() {
                    Ok(meta) => c.toast(format!("Session saved: {}", meta.file_name), None),
                    Err(e) => c.toast(format!("Session save failed: {e}"), None),
                }
            });
    }

    pub fn spawn_copy_canvas(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("luma-copy-canvas".into())
            .spawn(move || {
                let Some(c) = weak.upgrade() else { return };
                match c.copy_canvas_blocking() {
                    Ok((w, h)) => c.toast(format!("Copied {w} × {h} image to clipboard"), None),
                    Err(e) => c.toast(format!("Copy failed: {e}"), None),
                }
            });
    }

    pub fn begin_region_selection(&self) {
        // An export region pick always wins over a stale pending copy request
        // (for example after a copy selection was cancelled).
        self.pending_region_copy.store(false, Ordering::SeqCst);
        self.send_overlay(OverlayCommand::BeginRegionSelection);
        // Bring the overlay thread to the front even when it is idle by sending a no-op wake:
        // BeginRegionSelection itself creates the selector windows immediately.
    }

    pub fn cancel_region_selection(&self) {
        self.pending_region_copy.store(false, Ordering::SeqCst);
        self.send_overlay(OverlayCommand::CancelRegionSelection);
    }

    /// Let the user pick a screen region and copy its pixels (not the
    /// annotations) straight into the Windows clipboard as a bitmap + PNG.
    pub fn copy_region_to_clipboard(&self) {
        self.pending_region_copy.store(true, Ordering::SeqCst);
        self.send_overlay(OverlayCommand::BeginRegionSelection);
    }

    fn spawn_copy_region(self: &Arc<Self>, region: ExportRegion) {
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("luma-copy-region".into())
            .spawn(move || {
                use crate::drawing::engine::ScreenAccess;
                let rect = crate::drawing::geometry::Rect::from_xywh(
                    region.x,
                    region.y,
                    region.width,
                    region.height,
                );
                let result = (|| -> Result<(u32, u32), String> {
                    let capture = crate::input::pointer::GdiScreen
                        .capture_region(rect)
                        .ok_or_else(|| "Could not capture the selected region".to_string())?;
                    let png = export::encode_screenshot_png(&capture).map_err(|e| e.to_string())?;
                    #[cfg(windows)]
                    crate::platform::windows::set_clipboard_image(
                        capture.width,
                        capture.height,
                        &capture.rgba,
                        &png,
                    )?;
                    Ok((capture.width, capture.height))
                })();
                let Some(c) = weak.upgrade() else { return };
                match result {
                    Ok((w, h)) => c.toast(format!("Copied {w} × {h} image to clipboard"), None),
                    Err(e) => c.toast(format!("Copy failed: {e}"), None),
                }
            });
    }

    // -----------------------------------------------------------------------
    // Boot info & diagnostics
    // -----------------------------------------------------------------------

    pub fn paths(&self) -> PathsDto {
        let export_dir = export::resolve_export_directory(&self.export_settings());
        let default_export_dir = export::default_export_directory();
        PathsDto {
            config_dir: self.store.directory().to_string_lossy().to_string(),
            config_file: self.store.path().to_string_lossy().to_string(),
            log_dir: self.log.log_dir.to_string_lossy().to_string(),
            export_dir: export_dir.to_string_lossy().to_string(),
            default_export_dir: default_export_dir.to_string_lossy().to_string(),
            sessions_dir: self.sessions.dir().to_string_lossy().to_string(),
            portable: self.portable,
        }
    }

    /// Hotkeys count as available only when the hook exists and passed the
    /// startup check.
    pub fn hotkeys_available(&self) -> bool {
        self.hotkeys.is_some() && self.hotkey_warning.is_none()
    }

    pub fn diagnostics(&self) -> DiagnosticsDto {
        let last = self
            .last_export
            .lock()
            .as_ref()
            .map(|o| o.path.to_string_lossy().to_string());
        let (autostart, autostart_ok, autostart_expected) = self.autostart_diagnostics();
        let bundle = self.i18n_bundle();
        DiagnosticsDto {
            version: env!("CARGO_PKG_VERSION").to_string(),
            os_version: win::windows_version_string(),
            paths: self.paths(),
            hotkeys_available: self.hotkeys_available(),
            fonts_count: self.fonts.families_if_loaded().map_or(0, |f| f.len()),
            monitors: self.runtime.read().monitors.clone(),
            last_export: last,
            log_file: self.log_file().to_string_lossy().to_string(),
            portable: self.portable,
            webview2: win::webview2_version(),
            dpi_awareness: win::dpi_awareness_name().to_string(),
            autostart,
            autostart_ok,
            autostart_expected,
            language: bundle.language,
            language_resolved: bundle.resolved,
            perf: self.runtime.read().perf.clone(),
        }
    }

    pub fn boot_info(&self) -> BootInfo {
        let hotkey_catalog = actions::CATALOG
            .iter()
            .map(|m| ActionMetaDto {
                id: m.id.to_string(),
                group: m.group.to_string(),
                label: m.label.to_string(),
                description: m.description.to_string(),
                scope: match m.scope {
                    actions::ActionScope::Global => "global".into(),
                    actions::ActionScope::ActiveOnly => "active".into(),
                },
                holdable: m.holdable,
                default_binding: m.default_binding.map(str::to_string),
            })
            .collect();
        let settings = self.settings.read().clone();
        let first_run = !settings.general.first_run_done || self.cli.wizard;
        BootInfo {
            settings,
            state: self.runtime.read().clone(),
            hotkeys_available: self.hotkeys_available(),
            hotkey_reports: self.hotkey_reports(),
            hotkey_catalog,
            fonts: self.fonts.families_if_loaded().unwrap_or(&[]).to_vec(),
            diagnostics: self.diagnostics(),
            i18n: self.i18n_bundle(),
            first_run,
            portable: self.portable,
            recovery: self.recovery_info(),
            settings_recovered: self.settings_backup.is_some(),
            settings_backup: self.settings_backup.clone(),
            hotkey_warning: self.hotkey_warning.clone(),
        }
    }

    pub fn runtime_clone(&self) -> OverlayRuntimeState {
        self.runtime.read().clone()
    }

    pub fn last_export_path(&self) -> Option<String> {
        self.last_export
            .lock()
            .as_ref()
            .map(|o| o.path.to_string_lossy().to_string())
    }

    pub fn last_screenshot_path(&self) -> Option<String> {
        self.last_screenshot
            .lock()
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
    }
}

/// Full-settings broadcasts for geometry drag events are coalesced to this interval.
const GEOMETRY_EMIT_INTERVAL: Duration = Duration::from_millis(100);

fn should_emit_geometry(last: Option<Instant>, now: Instant) -> bool {
    match last {
        None => true,
        Some(t) => now.saturating_duration_since(t) >= GEOMETRY_EMIT_INTERVAL,
    }
}

/// Which autosave slot the end-of-session routine may touch. An unclaimed
/// crash-recovery autosave keeps ownership of `autosave.luma`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FinalizeAutosavePlan {
    MainSlot,
    PendingSlotOnly,
}

fn finalize_autosave_plan(recovery_pending: bool) -> FinalizeAutosavePlan {
    if recovery_pending {
        FinalizeAutosavePlan::PendingSlotOnly
    } else {
        FinalizeAutosavePlan::MainSlot
    }
}

/// Separate slot used for new autosaves while an older recovery autosave is
/// still waiting for the user's Restore/Discard decision.
const PENDING_AUTOSAVE_FILE: &str = "autosave-pending.luma";

fn pending_autosave_path(sessions: &SessionStore) -> PathBuf {
    sessions.dir().join(PENDING_AUTOSAVE_FILE)
}

fn write_pending_autosave(
    sessions: &SessionStore,
    data: &SessionData,
    clean: bool,
) -> Result<(), String> {
    session::validate_session(data)?;
    sessions
        .ensure_dir()
        .map_err(|e| format!("Could not create the sessions folder: {e}"))?;
    let mut copy = data.clone();
    copy.clean = clean;
    copy.name = "Autosave".into();
    let json = serde_json::to_vec_pretty(&copy)
        .map_err(|e| format!("Could not serialise the session: {e}"))?;
    crate::config::storage::write_atomic(&pending_autosave_path(sessions), &json)
        .map_err(|e| format!("Could not save the pending autosave: {e}"))
}

fn remove_pending_autosave(sessions: &SessionStore) {
    let _ = std::fs::remove_file(pending_autosave_path(sessions));
}

/// Recovery candidate from the pending slot (used only when the main
/// `autosave.luma` has no unclaimed unclean session).
fn read_pending_recovery(sessions: &SessionStore) -> Option<(SessionMeta, SessionData)> {
    let path = pending_autosave_path(sessions);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > session::MAX_SESSION_FILE_BYTES {
        return None;
    }
    let raw = std::fs::read(&path).ok()?;
    let mut data: SessionData = serde_json::from_slice(&raw).ok()?;
    session::validate_session(&data).ok()?;
    if data.clean || data.object_count() == 0 {
        return None;
    }
    data.name = "Autosave".into();
    let meta = SessionMeta {
        path: path.to_string_lossy().to_string(),
        file_name: path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        name: "Autosave".into(),
        saved_at_unix_ms: data.saved_at_unix_ms,
        desktop_objects: data.desktop.objects.len(),
        panel_objects: data.panel.objects.len(),
        bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
    };
    Some((meta, data))
}

/// Extract the backup path when startup recovered from corrupt settings.
fn settings_recovery_backup(outcome: &crate::config::LoadOutcome) -> Option<String> {
    match outcome {
        crate::config::LoadOutcome::Recovered { backup } if !backup.as_os_str().is_empty() => {
            Some(backup.to_string_lossy().to_string())
        }
        _ => None,
    }
}

/// A conservative initial runtime state used until the overlay thread reports.
pub fn placeholder_state(settings: &AppSettings) -> OverlayRuntimeState {
    let params = ToolParams::from_settings(settings);
    OverlayRuntimeState {
        active: false,
        mouse_mode: settings.overlay.interaction_mode,
        display_mode: settings.overlay.display_mode,
        region_selecting: false,
        toolbar_visible: false,
        panel_visible: false,
        panel_pinned: settings.overlay.panel.pinned,
        panel_rect: [
            0.0,
            0.0,
            settings.overlay.panel.width,
            settings.overlay.panel.height,
        ],
        canvas: match settings.overlay.display_mode {
            DisplayMode::FloatingPanel => CanvasKind::Panel,
            _ => CanvasKind::Desktop,
        },
        tool: params.tool,
        color: settings.drawing.color.clone(),
        size: params.size,
        opacity: params.opacity,
        fill_enabled: params.fill_enabled,
        grid_enabled: params.grid_enabled,
        can_undo: false,
        can_redo: false,
        undo_depth: 0,
        redo_depth: 0,
        selection_count: 0,
        object_count: 0,
        panel_object_count: 0,
        zoom: 1.0,
        pan: [0.0, 0.0],
        text_editing: false,
        frame_ms: 0.0,
        perf: PerfSnapshot::default(),
        active_monitors: Vec::new(),
        target_ok: false,
        monitors: Vec::new(),
        revision: 0,
    }
}

/// Helper so commands can access the controller from Tauri state.
pub type ControllerState<'a> = tauri::State<'a, Arc<AppController>>;

#[allow(dead_code)]
fn _weak_type_anchor(_: Weak<AppController>) {}
#[cfg(test)]
mod activation_watch_tests {
    use super::*;

    fn t0() -> Instant {
        Instant::now()
    }

    #[test]
    fn watch_is_idle_until_an_activation_change_begins() {
        let mut w = ActivationWatch::default();
        assert_eq!(w.poll(t0()), ActivationWatchStep::Idle);
    }

    #[test]
    fn watch_requests_state_once_then_gives_up_after_the_bound() {
        let base = t0();
        let mut w = ActivationWatch::default();
        w.begin(base);
        assert_eq!(
            w.poll(base + Duration::from_millis(100)),
            ActivationWatchStep::Idle
        );
        assert_eq!(
            w.poll(base + Duration::from_millis(650)),
            ActivationWatchStep::RequestState
        );
        // The same request is never repeated.
        assert_eq!(
            w.poll(base + Duration::from_millis(1500)),
            ActivationWatchStep::Idle
        );
        assert_eq!(
            w.poll(base + Duration::from_millis(3900)),
            ActivationWatchStep::Idle
        );
        assert_eq!(
            w.poll(base + Duration::from_millis(4000)),
            ActivationWatchStep::GiveUp
        );
        // After giving up the watch is idle again.
        assert_eq!(
            w.poll(base + Duration::from_millis(5000)),
            ActivationWatchStep::Idle
        );
    }

    #[test]
    fn state_report_resolves_the_watch() {
        let base = t0();
        let mut w = ActivationWatch::default();
        w.begin(base);
        w.resolved();
        assert_eq!(
            w.poll(base + Duration::from_secs(10)),
            ActivationWatchStep::Idle
        );
    }

    #[test]
    fn begin_while_pending_keeps_the_first_deadline() {
        let base = t0();
        let mut w = ActivationWatch::default();
        w.begin(base);
        w.begin(base + Duration::from_millis(500));
        assert_eq!(
            w.poll(base + Duration::from_millis(650)),
            ActivationWatchStep::RequestState
        );
    }

    #[test]
    fn a_thousand_alternating_requests_always_converge() {
        // Simulates 1000 activate/deactivate requests where every request is
        // resolved by a state report: the watch never stays pending.
        let base = t0();
        let mut w = ActivationWatch::default();
        for i in 0..1000 {
            let now = base + Duration::from_millis(i);
            w.begin(now);
            assert_eq!(w.poll(now), ActivationWatchStep::Idle);
            w.resolved();
        }
        assert_eq!(
            w.poll(base + Duration::from_secs(60)),
            ActivationWatchStep::Idle
        );
    }
}
#[cfg(test)]
mod activation_state_tests {
    use super::*;

    #[test]
    fn request_is_idempotent_and_tracks_pending_commands() {
        let mut a = ActivationState::default();
        assert!(a.request(true));
        assert!(
            !a.request(true),
            "no duplicate command for the same request"
        );
        assert_eq!(a.pending, 1);
        a.observe(true);
        assert_eq!(a.pending, 0);
        assert!(a.desired && a.observed);
    }

    #[test]
    fn stale_state_echo_cannot_flip_the_next_toggle() {
        // Press 1 -> on, press 2 -> off before any state echo arrives.
        let mut a = ActivationState::default();
        assert!(a.toggle());
        assert!(!a.toggle());
        // Late echoes for the two commands (true then false) must not
        // resurrect the "on" intent.
        a.observe(true);
        assert!(!a.desired, "stale echo must not flip desired back to on");
        assert!(a.observed);
        a.observe(false);
        assert!(!a.desired && !a.observed);
        // Next press goes on again.
        assert!(a.toggle());
    }

    #[test]
    fn toggle_parity_survives_arbitrary_delays_and_dropped_echoes() {
        for presses in 0..=21u32 {
            let mut a = ActivationState::default();
            for _ in 0..presses {
                a.toggle();
            }
            // Only half of the echoes arrive, and always in order.
            for i in 0..(presses / 2) {
                a.observe(i % 2 == 0);
            }
            let expected = presses % 2 == 1;
            if a.pending > 0 {
                // Without all acknowledgements the desired state still has the
                // correct parity (that is the invariant that matters).
                assert_eq!(
                    a.desired, expected,
                    "presses={presses} pending={}",
                    a.pending
                );
            } else {
                assert_eq!(a.desired, expected, "presses={presses}");
                assert_eq!(a.observed, expected, "presses={presses}");
            }
        }
    }

    #[test]
    fn a_full_acknowledged_sequence_matches_the_runtime() {
        let mut a = ActivationState::default();
        for i in 0..1000 {
            let want = i % 2 == 0;
            let next = a.toggle();
            assert_eq!(next, want);
            a.observe(want);
            assert_eq!(a.desired, want);
            assert_eq!(a.pending, 0);
        }
    }

    #[test]
    fn failed_activation_is_reconciled_by_the_echo_or_by_give_up() {
        // The runtime rejects activation (e.g. no target window): its echo
        // reports "false" and, with nothing else pending, the intent follows.
        let mut a = ActivationState::default();
        a.request(true);
        a.observe(false);
        assert!(!a.desired);
        // If the echo never arrives, the bounded watch gives up the same way.
        a.request(true);
        a.give_up();
        assert!(!a.desired && a.pending == 0);
    }

    #[test]
    fn effective_state_covers_both_sides_for_escape() {
        let mut a = ActivationState::default();
        assert!(!a.effective());
        a.request(true);
        assert!(a.effective(), "requested but not yet observed still counts");
        a.observe(true);
        assert!(a.effective());
        a.request(false);
        assert!(a.effective(), "still observed active while disabling");
        a.observe(false);
        assert!(!a.effective());
    }
}

#[cfg(test)]
mod autosave_and_throttle_tests {
    use super::*;

    fn sample_session_with_object() -> SessionData {
        use crate::drawing::geometry::Rect;
        use crate::drawing::objects::{
            Object, ObjectGeometry, ShapeData, ShapeGeometry, ShapeKind,
        };
        let mut data = SessionData::new("Autosave", 1);
        data.clean = false;
        let object = Object::new(
            1,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Rectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(10.0, 20.0, 100.0, 50.0)),
                width: 3.0,
                fill: None,
                corner_radius: 0.0,
            }),
            [255, 59, 48],
            1.0,
        );
        data.desktop.objects = vec![object];
        data.desktop.next_id = 2;
        data
    }

    #[test]
    fn finalize_autosave_never_touches_the_main_slot_while_recovery_is_pending() {
        assert_eq!(
            finalize_autosave_plan(false),
            FinalizeAutosavePlan::MainSlot
        );
        assert_eq!(
            finalize_autosave_plan(true),
            FinalizeAutosavePlan::PendingSlotOnly,
            "an unclaimed recovery autosave must never be deleted or overwritten"
        );
    }

    #[test]
    fn pending_slot_round_trips_and_ignores_clean_files() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionStore::new(dir.path().join("sessions"));
        let data = sample_session_with_object();
        // A clean pending file is not offered as recovery.
        write_pending_autosave(&sessions, &data, true).unwrap();
        assert!(read_pending_recovery(&sessions).is_none());
        // An unclean pending file is offered and does not touch autosave.luma.
        write_pending_autosave(&sessions, &data, false).unwrap();
        assert!(!sessions.autosave_path().exists());
        assert!(read_pending_recovery(&sessions).is_some());
        remove_pending_autosave(&sessions);
        assert!(read_pending_recovery(&sessions).is_none());
    }

    #[test]
    fn geometry_emission_is_throttled_but_always_starts_immediately() {
        let t0 = Instant::now();
        assert!(should_emit_geometry(None, t0));
        assert!(!should_emit_geometry(
            Some(t0),
            t0 + Duration::from_millis(50)
        ));
        assert!(!should_emit_geometry(
            Some(t0),
            t0 + Duration::from_millis(99)
        ));
        assert!(should_emit_geometry(
            Some(t0),
            t0 + Duration::from_millis(100)
        ));
        assert!(should_emit_geometry(Some(t0), t0 + Duration::from_secs(5)));
    }
}
