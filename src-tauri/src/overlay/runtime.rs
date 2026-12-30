//! Overlay runtime: owns every overlay window (fullscreen / target-tracking
//! surfaces, floating panel, toolbar, region selector, hidden text input) on
//! one dedicated UI thread and drives the drawing engine.
//!
//! External threads (Tauri commands, hotkeys) talk to it through
//! `OverlayCommand`s and receive `OverlayEvent`s. All Win32 windows share one
//! window class and one WndProc that dispatches by HWND.

use super::backdrop;
use super::interaction::{escape_outcome, policy_for, EscapeOutcome};
use super::monitor::{
    clamp_rect_into, clamp_toolbar_origin, monitor_at, panel_rect_from_settings, select_monitors,
    virtual_screen, MonitorInfo,
};
use super::panel::{self, PanelZone};
use super::toolbar::{
    self, FlyoutKind, FlyoutPlacement, LayoutInput, QuickAction, ToolbarHit, ToolbarLayout,
    PRESS_FLASH_MS,
};
use super::window::{self, LayeredSurface};
use crate::config::settings::*;
use crate::drawing::dirty::IntRect;
use crate::drawing::engine::*;
use crate::drawing::geometry::{Point, Rect};
use crate::drawing::icons::{draw_icon, Icon};
use crate::drawing::objects::*;
use crate::drawing::renderer::{fill_round_rect_px, luminance, solid_paint};
use crate::drawing::text::FontStore;
use crate::export::SceneSnapshot;
use crate::hotkeys::manager::HotkeyManager;
use crate::input::pointer::{client_point_from_lparam, wheel_delta_from_wparam, GdiScreen};
use crate::memory;
use crate::perf::{performance_profile, PerfSnapshot, PerfTracker, PerformanceProfile};
use crate::platform::windows as win;
use crate::tablet::{pointer_event_from_wparam, TabletPointerState};
use crossbeam_channel::{Receiver, Sender, TrySendError};
use parking_lot::Mutex;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;
use tracing::{debug, error, info, warn};
use windows::core::{s, w, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    HWND, LPARAM, LRESULT, POINT, RECT, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetFocus, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_CONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: PCWSTR = w!("LumaOverlayWindow");
/// Upper bound for the selectable redraw cap (30/60/120/300 in settings).
const MAX_TARGET_FPS: u32 = 300;
const MIN_TARGET_FPS: u32 = 15;

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(u_period: u32) -> u32;
    fn timeEndPeriod(u_period: u32) -> u32;
}

// Out-of-context WinEvent hooks are declared directly so the runtime does not
// need the `Win32_UI_Accessibility` feature (and its extra generated code).
type WinEventProc = unsafe extern "system" fn(*mut c_void, u32, HWND, i32, i32, u32, u32);
#[link(name = "user32")]
extern "system" {
    fn SetWinEventHook(
        eventmin: u32,
        eventmax: u32,
        hmodwineventproc: *mut c_void,
        pfnwineventproc: Option<WinEventProc>,
        idprocess: u32,
        idthread: u32,
        dwflags: u32,
    ) -> *mut c_void;
    fn UnhookWinEvent(hwineventhook: *mut c_void) -> i32;
}
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;

const WM_APP_WAKE: u32 = WM_APP + 10;
/// Delivered directly to the dispatcher when the bounded command queue is full
/// so shutdown can never be blocked behind queued work.
const WM_APP_FORCE_QUIT: u32 = WM_APP + 11;
/// Posted by the out-of-context `SetWinEventHook` callback when the tracked
/// window moved/minimized/closed; processed on the runtime thread.
const WM_APP_TARGET_EVENT: u32 = WM_APP + 12;
/// Soft budget for adaptive quality: consecutive slow frames switch off
/// cosmetic effects/preview supersampling until frame times recover.
const ADAPTIVE_SLOW_FRAMES: u32 = 3;
const ADAPTIVE_COOLDOWN_MS: f64 = 1500.0;
/// Interval between system-memory pressure checks while actively rendering.
const MEMORY_CHECK_INTERVAL_MS: f64 = 2000.0;
/// `WM_POINTERCAPTURECHANGED` (Win32::UI::Input::Pointer is not in the enabled
/// `windows` crate features, so the constant is spelled out).
const WM_POINTERCAPTURECHANGED: u32 = 0x024C;
/// Continuously dragged sources (panel move/resize, toolbar drag, sliders)
/// coalesce full-state emission to this interval; a final state is always
/// emitted when the gesture ends.
const DRAG_STATE_EMIT_INTERVAL_MS: f64 = 80.0;
/// Retry cadence for a deferred UI event or a failed scene-surface resize.
const EVENT_RETRY_MS: f64 = 50.0;
const SCENE_RETRY_MIN_MS: f64 = 250.0;
const SCENE_RETRY_MAX_MS: f64 = 4000.0;
/// Backlog of one-shot events deferred while the bounded UI channel is full.
const EVENT_BACKLOG_CAPACITY: usize = 256;
/// Bounded command queue: UI commands are best-effort and never grow without
/// limit or block the caller when the overlay thread is stalled.
pub const COMMAND_QUEUE_CAPACITY: usize = 1024;
/// Bounded overlay→UI event queue: on overflow the oldest-news problem is
/// handled by dropping the new event; the next state flush re-sends full state.
pub const EVENT_QUEUE_CAPACITY: usize = 2048;
const CARET_BLINK_MS: f64 = 530.0;
const TOOLTIP_DELAY_MS: f64 = 420.0;
/// `WM_MOUSELEAVE` lives in Win32::UI::Controls, not WindowsAndMessaging.
const WM_MOUSELEAVE: u32 = 0x02A3;

thread_local! {
    static RT: RefCell<Option<OverlayRuntime>> = const { RefCell::new(None) };
    /// `(dispatcher HWND, internal-message nonce, tracked target HWND)` for
    /// the out-of-context WinEvent callback (which has no user data pointer).
    static TARGET_EVENT_SINK: Cell<(isize, usize, isize)> = const { Cell::new((0, 0, 0)) };
}

unsafe extern "system" fn target_win_event_proc(
    _hook: *mut c_void,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != 0 || id_child != 0 {
        return;
    }
    let (dispatcher, nonce, target) = TARGET_EVENT_SINK.with(|cell| cell.get());
    if dispatcher == 0 || hwnd.0 as isize != target {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(dispatcher as *mut c_void)),
            WM_APP_TARGET_EVENT,
            WPARAM(nonce),
            LPARAM(0),
        );
    }
}

// ---------------------------------------------------------------------------
// Public messages
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct OverlayRuntimeState {
    pub active: bool,
    pub mouse_mode: MouseInteractionMode,
    pub display_mode: DisplayMode,
    pub region_selecting: bool,
    pub toolbar_visible: bool,
    pub panel_visible: bool,
    pub panel_pinned: bool,
    pub panel_rect: [f32; 4],
    pub canvas: CanvasKind,
    pub tool: ToolKind,
    pub color: String,
    pub size: f32,
    pub opacity: f32,
    pub fill_enabled: bool,
    pub grid_enabled: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    /// Number of undo steps available (history position, 0 = oldest state).
    pub undo_depth: usize,
    /// Number of redo steps available beyond the current position.
    pub redo_depth: usize,
    pub selection_count: usize,
    pub object_count: usize,
    pub panel_object_count: usize,
    pub zoom: f32,
    pub pan: [f32; 2],
    pub text_editing: bool,
    pub frame_ms: f32,
    /// FPS, frame/stroke percentiles and activation latency.
    pub perf: PerfSnapshot,
    pub active_monitors: Vec<usize>,
    pub target_ok: bool,
    pub monitors: Vec<MonitorInfo>,
    /// Bumped whenever canvas content changes; lets the UI refresh export previews.
    pub revision: u64,
}

#[derive(Clone, Debug)]
pub enum OverlayEvent {
    State(Box<OverlayRuntimeState>),
    ParamsChanged(Box<ToolParams>),
    Toast(String),
    ScreenshotCaptured(Box<ScreenshotResult>),
    RegionSelected(ExportRegion),
    PanelRectChanged {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    PanelPinnedChanged(bool),
    ToolbarMoved {
        x: f32,
        y: f32,
    },
    /// Backdrop strength changed from the toolbar slider (persist it).
    BackdropChanged {
        intensity: f32,
    },
    QuickExportRequested,
    /// 1.2.0: toolbar orientation swapped from the Actions flyout.
    ToolbarOrientationChanged(ToolbarOrientation),
    /// 1.2.0: backdrop mode cycled from the Actions flyout.
    BackdropModeChanged(BackdropMode),
    /// 1.2.0: "Save session" quick action.
    SaveSessionRequested,
    /// 1.2.0: "Copy drawing to clipboard" quick action.
    CopyCanvasRequested,
}

pub enum OverlayCommand {
    Activate,
    Deactivate,
    Toggle,
    ApplySettings(Box<AppSettings>),
    SetMouseMode(MouseInteractionMode),
    CycleMouseMode,
    ToggleClickThrough,
    /// Built-in Escape: unlock in Locked mode, cancel region selection, or dismiss.
    Escape,
    SetTool(ToolKind),
    SetColor([u8; 3]),
    SetSize(f32),
    SetOpacity(f32),
    AdjustSize(f32),
    AdjustOpacity(f32),
    SetFill(bool),
    Undo,
    Redo,
    ClearAll,
    DeleteSelection,
    SelectAll,
    Copy,
    Paste,
    Duplicate,
    ToggleGrid,
    ResetView,
    ZoomIn,
    ZoomOut,
    TogglePanel,
    TogglePenPressure,
    ToggleAutoShape,
    CycleColor(i32),
    /// Insert a shape from the shape gallery at the centre of the active surface.
    InsertShape(ShapeKind),
    /// Insert a base64 image payload on the active canvas (centred, fitted).
    InsertImage {
        data: String,
        width: u32,
        height: u32,
    },
    /// Move the active canvas history to a specific undo depth.
    HistoryJump(usize),
    /// Apply saved tool preset `index` (0-based) from the drawing settings.
    ApplyPreset(usize),
    /// Run a quick action on the selection (or all objects).
    SelectionAction(SelectionAction),
    ToggleToolbar,
    BeginRegionSelection,
    CancelRegionSelection,
    /// Re-emit the current runtime state (used by the activation reconciler
    /// when a state event may have been lost).
    RequestState,
    Snapshot {
        reply: Sender<SceneSnapshot>,
    },
    /// Snapshot both canvases for `.luma` session saving / crash autosave.
    ExportSession {
        reply: Sender<Option<crate::session::SessionData>>,
    },
    /// Replace both canvases with a loaded session (undoable via history).
    ImportSession {
        data: Box<crate::session::SessionData>,
        reply: Sender<Result<(), String>>,
    },
    /// Add shapes parsed from text (`drawing::dsl`) to the active canvas.
    ApplyDsl {
        text: String,
        reply: Sender<Result<usize, String>>,
    },
    Quit,
}

/// Secret per-run value placed in `wParam` of internal `WM_APP_*` messages so
/// other processes of the same user cannot forge wake/force-quit messages to
/// our publicly named windows. Seeded from OS randomness (`RandomState`) mixed
/// with pid, time and address entropy.
fn generate_nonce() -> usize {
    use std::hash::{BuildHasher, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = std::collections::hash_map::RandomState::new();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let addr = &seed as *const _ as usize;
    let mut h1 = seed.build_hasher();
    h1.write_u32(std::process::id());
    h1.write_u128(now);
    h1.write_usize(addr);
    let a = h1.finish();
    let mut h2 = seed.build_hasher();
    h2.write_u64(a);
    h2.write_usize(addr.rotate_left(17));
    let b = h2.finish();
    let nonce = (a ^ b.rotate_left(29)) as usize;
    if nonce == 0 {
        1
    } else {
        nonce
    }
}

/// Internal `WM_APP_*` messages are only honoured with the exact nonce.
fn is_authenticated_internal_message(wparam: WPARAM, nonce: usize) -> bool {
    nonce != 0 && wparam.0 == nonce
}

/// Cloneable handle used by the controller and Tauri commands.
#[derive(Clone)]
pub struct OverlayHandle {
    tx: Sender<OverlayCommand>,
    dispatcher: Arc<AtomicIsize>,
    nonce: usize,
}

impl OverlayHandle {
    fn wake(&self) {
        let hwnd = self.dispatcher.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut c_void)),
                    WM_APP_WAKE,
                    WPARAM(self.nonce),
                    LPARAM(0),
                );
            }
        }
    }

    fn post_force_quit(&self) -> bool {
        let hwnd = self.dispatcher.load(Ordering::Acquire);
        if hwnd == 0 {
            return false;
        }
        unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut c_void)),
                WM_APP_FORCE_QUIT,
                WPARAM(self.nonce),
                LPARAM(0),
            )
            .is_ok()
        }
    }

    /// Enqueue a command without blocking. Returns `false` when the bounded
    /// queue is full or the overlay thread has exited. `Quit` always falls
    /// back to a direct forced-quit message when the queue is full.
    pub fn send(&self, cmd: OverlayCommand) -> bool {
        match self.tx.try_send(cmd) {
            Ok(()) => {
                self.wake();
                true
            }
            Err(crossbeam_channel::TrySendError::Full(cmd)) => {
                if matches!(cmd, OverlayCommand::Quit) {
                    return self.post_force_quit();
                }
                warn!(
                    capacity = COMMAND_QUEUE_CAPACITY,
                    "Overlay command queue is full; command dropped"
                );
                false
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
        }
    }

    /// Synchronously clone the current scene (used by export). Never called
    /// from the overlay thread itself.
    pub fn snapshot(&self, timeout: std::time::Duration) -> Option<SceneSnapshot> {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if !self.send(OverlayCommand::Snapshot { reply: reply_tx }) {
            return None;
        }
        reply_rx.recv_timeout(timeout).ok()
    }

    /// Snapshot both canvases (including views and ID counters) for saving.
    pub fn export_session(
        &self,
        timeout: std::time::Duration,
    ) -> Option<crate::session::SessionData> {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if !self.send(OverlayCommand::ExportSession { reply: reply_tx }) {
            return None;
        }
        reply_rx.recv_timeout(timeout).ok().flatten()
    }

    /// Replace the canvases with a saved session.
    pub fn import_session(
        &self,
        data: crate::session::SessionData,
        timeout: std::time::Duration,
    ) -> Result<(), String> {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if !self.send(OverlayCommand::ImportSession {
            data: Box::new(data),
            reply: reply_tx,
        }) {
            return Err("The overlay is busy right now; please try again".to_string());
        }
        reply_rx
            .recv_timeout(timeout)
            .map_err(|_| "The overlay did not respond in time".to_string())?
    }

    /// Create shapes from text on the active canvas; returns the number created.
    pub fn apply_dsl(&self, text: String, timeout: std::time::Duration) -> Result<usize, String> {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if !self.send(OverlayCommand::ApplyDsl {
            text,
            reply: reply_tx,
        }) {
            return Err("The overlay is busy right now; please try again".to_string());
        }
        reply_rx
            .recv_timeout(timeout)
            .map_err(|_| "The overlay did not respond in time".to_string())?
    }

    pub fn quit(&self) {
        if !self.send(OverlayCommand::Quit) {
            let _ = self.post_force_quit();
        }
    }

    /// Raw window handle of the main window (for parenting native dialogs).
    pub fn dispatcher_hwnd(&self) -> isize {
        self.dispatcher.load(Ordering::Acquire)
    }
}

pub struct OverlayConfig {
    pub settings: AppSettings,
    pub fonts: Arc<FontStore>,
    pub hotkeys: Option<Arc<HotkeyManager>>,
    pub event_tx: Sender<OverlayEvent>,
}

/// Bounded, non-blocking sender used by the overlay thread. A stalled UI
/// dispatcher can never block rendering:
/// - `State` is last-value: when the channel is full only the newest state is
///   kept and retried, so the UI can never stay stuck on stale state.
/// - one-shot events that hit a full channel are kept in a bounded backlog and
///   retried in order (oldest backlog entry is dropped only if the backlog
///   itself overflows), so selection/screenshot/export results are not lost.
struct EventTx {
    tx: Sender<OverlayEvent>,
    pending_state: Option<OverlayEvent>,
    backlog: VecDeque<OverlayEvent>,
}

impl EventTx {
    fn new(tx: Sender<OverlayEvent>) -> Self {
        Self {
            tx,
            pending_state: None,
            backlog: VecDeque::new(),
        }
    }

    fn has_pending(&self) -> bool {
        self.pending_state.is_some() || !self.backlog.is_empty()
    }

    /// Retry deferred events non-blockingly; stops at the first full channel.
    fn flush_pending(&mut self) {
        while !self.backlog.is_empty() {
            let Some(ev) = self.backlog.pop_front() else {
                break;
            };
            match self.tx.try_send(ev) {
                Ok(()) => {}
                Err(TrySendError::Full(ev)) => {
                    self.backlog.push_front(ev);
                    return;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.backlog.clear();
                    self.pending_state = None;
                    return;
                }
            }
        }
        if let Some(ev) = self.pending_state.take() {
            match self.tx.try_send(ev) {
                Ok(()) => {}
                Err(TrySendError::Full(ev)) => self.pending_state = Some(ev),
                Err(TrySendError::Disconnected(_)) => {}
            }
        }
    }

    /// Queue an event without blocking. Returns `true` when the event was
    /// delivered or retained for retry.
    fn send(&mut self, event: OverlayEvent) -> bool {
        self.flush_pending();
        if matches!(event, OverlayEvent::State(_)) {
            // Last-value: a newer state supersedes any older pending state.
            // The state is either delivered or retained in `pending_state`, so
            // the call always succeeds without blocking.
            self.pending_state = Some(event);
            self.flush_pending();
            return true;
        }
        match self.tx.try_send(event) {
            Ok(()) => true,
            Err(TrySendError::Full(ev)) => {
                if self.backlog.len() >= EVENT_BACKLOG_CAPACITY {
                    let _ = self.backlog.pop_front();
                    warn!(
                        capacity = EVENT_BACKLOG_CAPACITY,
                        "Overlay event backlog is full; dropping the oldest deferred event"
                    );
                }
                self.backlog.push_back(ev);
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }
}

/// Start the overlay UI thread. Returns a command handle and the thread join
/// handle. The thread exits after `OverlayCommand::Quit`.
pub fn spawn_overlay(config: OverlayConfig) -> Result<(OverlayHandle, JoinHandle<()>), String> {
    let (tx, rx) = crossbeam_channel::bounded(COMMAND_QUEUE_CAPACITY);
    let dispatcher = Arc::new(AtomicIsize::new(0));
    let nonce = generate_nonce();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<isize, String>>();
    let dispatcher_thread = dispatcher.clone();
    let join = std::thread::Builder::new()
        .name("luma-overlay".into())
        .spawn(move || runtime_thread(config, rx, dispatcher_thread, ready_tx, nonce))
        .map_err(|e| format!("Could not start the overlay thread: {e}"))?;
    match ready_rx.recv_timeout(std::time::Duration::from_secs(8)) {
        Ok(Ok(_)) => Ok((
            OverlayHandle {
                tx,
                dispatcher,
                nonce,
            },
            join,
        )),
        Ok(Err(e)) => {
            let _ = crate::concurrency::join_with_timeout(join, std::time::Duration::from_secs(1));
            Err(e)
        }
        Err(_) => {
            // Signal the thread to stop if it finishes starting later, then
            // wait a bounded time instead of blocking startup forever.
            let _ = tx.try_send(OverlayCommand::Quit);
            let _ = crate::concurrency::join_with_timeout(join, std::time::Duration::from_secs(1));
            Err("Timed out starting the overlay thread".into())
        }
    }
}

fn runtime_thread(
    config: OverlayConfig,
    cmd_rx: Receiver<OverlayCommand>,
    dispatcher_slot: Arc<AtomicIsize>,
    ready: std::sync::mpsc::Sender<Result<isize, String>>,
    nonce: usize,
) {
    unsafe {
        let hmodule = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(format!("GetModuleHandleW failed: {e}")));
                return;
            }
        };
        let hinst: windows::Win32::Foundation::HINSTANCE = hmodule.into();
        if let Err(e) = window::register_overlay_class(CLASS_NAME, overlay_wnd_proc, hinst) {
            let _ = ready.send(Err(e));
            return;
        }
        let dispatcher = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            w!("LumaDispatcher"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(format!(
                    "Could not create the overlay dispatcher window: {e}"
                )));
                return;
            }
        };
        let mut rt = match OverlayRuntime::new(config, cmd_rx, dispatcher, hinst, nonce) {
            Ok(rt) => rt,
            Err(e) => {
                let _ = DestroyWindow(dispatcher);
                let _ = ready.send(Err(e));
                return;
            }
        };
        dispatcher_slot.store(dispatcher.0 as isize, Ordering::Release);
        rt.thread_id = GetCurrentThreadId();
        RT.with(|cell| {
            *cell.borrow_mut() = Some(rt);
        });
        // Send the initial state snapshot so the UI can render immediately.
        RT.with(|cell| {
            if let Some(rt) = cell.borrow_mut().as_mut() {
                rt.state_dirty = true;
                rt.flush_now();
            }
        });
        // If the starter already gave up (timeout/dropped receiver), exit
        // immediately instead of pumping messages as an orphan thread.
        let start_ok = ready.send(Ok(dispatcher.0 as isize)).is_ok();

        let mut msg = MSG::default();
        if start_ok {
            // Event/deadline-driven message loop. No periodic WM_TIMER timers:
            // the next wake is the minimum of the frame-pacing, target-watch
            // fallback, idle-release and memory-check deadlines; otherwise the
            // thread blocks until a posted message arrives (truly idle).
            loop {
                let wait_ms = RT.with(|cell| {
                    cell.borrow_mut()
                        .as_mut()
                        .map(|rt| rt.pre_wait_ms())
                        .unwrap_or(0)
                });
                let wait =
                    MsgWaitForMultipleObjectsEx(None, wait_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                if wait == WAIT_OBJECT_0 {
                    let mut processed = 0u32;
                    let mut quit = false;
                    loop {
                        let more = PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE);
                        if !more.as_bool() {
                            break;
                        }
                        if msg.message == WM_QUIT {
                            quit = true;
                            break;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                        processed += 1;
                        if processed >= 256 {
                            break;
                        }
                    }
                    if quit {
                        break;
                    }
                } else if wait == WAIT_TIMEOUT {
                    // Deadlines are serviced by `pre_wait_ms` on the next pass.
                } else {
                    // Invalid queue / failed wait: terminate cleanly.
                    break;
                }
                let stop = RT.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map(|rt| rt.shutting_down)
                        .unwrap_or(true)
                });
                if stop {
                    break;
                }
            }
        }
        RT.with(|cell| {
            if let Some(mut rt) = cell.borrow_mut().take() {
                rt.shutdown();
            }
        });
        // Destroy the dispatcher only after its message loop has ended (never
        // from inside its own WndProc).
        if IsWindow(Some(dispatcher)).as_bool() {
            let _ = DestroyWindow(dispatcher);
        }
        dispatcher_slot.store(0, Ordering::Release);
        debug!("Overlay thread finished");
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Panics must never unwind through an `extern "system"` window procedure
    // (that aborts the whole process). Contain the entire dispatch and arm a
    // retry frame if a runtime handler panicked.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Re-entrant messages triggered while a runtime method is executing (e.g.
        // WM_WINDOWPOSCHANGED from our own SetWindowPos) fall through to
        // DefWindowProc thanks to try_borrow_mut.
        let handled = RT.with(|cell| match cell.try_borrow_mut() {
            Ok(mut borrow) => borrow
                .as_mut()
                .and_then(|rt| rt.on_window_message(hwnd, msg, wparam, lparam)),
            Err(_) => None,
        });
        match handled {
            Some(res) => res,
            None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }));
    match result {
        Ok(res) => res,
        Err(payload) => {
            let detail = panic_message(&payload);
            error!(error = %detail, msg, "Overlay window procedure panicked; scheduling a retry");
            RT.with(|cell| {
                if let Ok(mut borrow) = cell.try_borrow_mut() {
                    if let Some(rt) = borrow.as_mut() {
                        rt.schedule_panic_retry();
                    }
                }
            });
            LRESULT(0)
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

// ---------------------------------------------------------------------------
// Internal structures
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceKey {
    Monitor(usize),
    Target,
}

struct SceneSurface {
    key: SurfaceKey,
    surf: LayeredSurface,
    origin: Point,
    rect: Rect,
    visible: bool,
    /// Region-selector dirty rectangle from the previous frame (restored to
    /// the uniform dim layer before the next selection outline is drawn).
    region_dirty: IntRect,
    /// Reused label backdrop pixmap for the region selector (no per-frame
    /// Pixmap allocation while dragging the selection).
    region_pill: Option<tiny_skia::Pixmap>,
}

impl SceneSurface {
    fn create(
        hinst: windows::Win32::Foundation::HINSTANCE,
        key: SurfaceKey,
        rect: Rect,
        extra_ex: u32,
    ) -> Result<Self, String> {
        let w = rect.w.round().max(1.0) as u32;
        let h = rect.h.round().max(1.0) as u32;
        let title: PCWSTR = match key {
            SurfaceKey::Monitor(_) => w!("Luma Overlay"),
            SurfaceKey::Target => w!("Luma Overlay Target"),
        };
        let surf = LayeredSurface::create(CLASS_NAME, title, extra_ex, hinst, w, h)?;
        Ok(Self {
            key,
            surf,
            origin: Point::new(rect.x, rect.y),
            rect,
            visible: false,
            region_dirty: IntRect::EMPTY,
            region_pill: None,
        })
    }

    fn apply_rect(&mut self, rect: Rect) -> Result<(), String> {
        let w = rect.w.round().max(1.0) as u32;
        let h = rect.h.round().max(1.0) as u32;
        if self.surf.is_released()
            || (rect.w - self.rect.w).abs() > 0.01
            || (rect.h - self.rect.h).abs() > 0.01
        {
            self.surf.resize(w, h)?;
        }
        self.rect = rect;
        self.origin = Point::new(rect.x, rect.y);
        Ok(())
    }

    /// Allocate the full-size pixmap/DIB again after `release_backing`.
    fn ensure_backing(&mut self) -> Result<(), String> {
        if !self.surf.is_released() && self.surf.size() == self.surf_size() {
            return Ok(());
        }
        let (w, h) = self.surf_size();
        self.surf.resize(w, h)?;
        Ok(())
    }

    fn surf_size(&self) -> (u32, u32) {
        (
            self.rect.w.round().max(1.0) as u32,
            self.rect.h.round().max(1.0) as u32,
        )
    }

    /// Hide the surface without freeing its full-size pixmap/DIB buffers.
    /// Keeping them allocated makes repeated hotkey (Hold/Toggle) activation
    /// instant instead of zero-allocating tens of megabytes on every press.
    fn hide(&mut self) {
        self.visible = false;
        self.surf.hide();
    }
}

struct RegionState {
    start: Option<Point>,
    current: Point,
}

struct PanelUi {
    surf: LayeredSurface,
    rect: Rect,
    visible: bool,
    interactive: bool,
    hover_zone: PanelZone,
    drag: Option<PanelDragState>,
    engine_button: Option<PointerButton>,
}

enum PanelDragState {
    Move {
        start_cursor: Point,
        start_rect: Rect,
    },
    Resize {
        zone: PanelZone,
        start_cursor: Point,
        start_rect: Rect,
    },
}

#[derive(Clone)]
struct ToolbarDragState {
    start_cursor: Point,
    start_origin: Point,
    moved: bool,
}

struct ToolbarUi {
    surf: LayeredSurface,
    layout: Option<ToolbarLayout>,
    /// The toolbar geometry/theme inputs changed while it may have been hidden:
    /// rebuild the layout before the next render even if a stale layout exists.
    layout_stale: bool,
    /// Desired panel top-left in screen pixels.
    panel_origin: Point,
    window_origin: Point,
    flyout: Option<FlyoutKind>,
    placement: FlyoutPlacement,
    hovered: Option<ToolbarHit>,
    pressed: Option<ToolbarHit>,
    hover_since: f64,
    tooltip: Option<String>,
    pressed_flash: Option<(ToolbarHit, f64)>,
    dragging: Option<ToolbarDragState>,
    pressing_slider: Option<ToolbarHit>,
    visible: bool,
    last_draw: FreehandKind,
    last_shape: ShapeKind,
    last_extra: ToolKind,
    /// True until the initial auto-position has been applied.
    /// Set when the toolbar should be re-centred on next layout (startup or Reset position).
    auto_center_pending: bool,
}

/// Incremental decoder for UTF-16 code units delivered by `WM_CHAR`.
/// Windows sends a non-BMP character (emoji, CJK extension) as a high
/// surrogate followed by a low surrogate in two separate messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Utf16InputState {
    pending_high: Option<u16>,
}

impl Utf16InputState {
    fn reset(&mut self) {
        self.pending_high = None;
    }

    /// Feed one UTF-16 code unit. Returns a character once a scalar value is
    /// complete; unpaired surrogates and control characters are dropped.
    fn feed(&mut self, unit: u16) -> Option<char> {
        if let Some(high) = self.pending_high.take() {
            if (0xDC00..=0xDFFF).contains(&unit) {
                let scalar = 0x10000 + (((high as u32) - 0xD800) << 10) + ((unit as u32) - 0xDC00);
                return char::from_u32(scalar);
            }
            // A high surrogate followed by anything else was malformed; process
            // the new code unit normally below.
        }
        if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_high = Some(unit);
            return None;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            return None; // stray low surrogate
        }
        if unit >= 0x20 && unit != 0x7F {
            char::from_u32(unit as u32)
        } else {
            None
        }
    }
}

/// Pure classification of `WM_POWERBROADCAST` wParam values handled by the
/// overlay dispatcher (suspend vs. resume/display-on).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PowerAction {
    None,
    Suspend,
    Resume,
}

fn power_action(wparam: u32) -> PowerAction {
    match wparam {
        0x0004 => PowerAction::Suspend,                  // PBT_APMSUSPEND
        0x0006 | 0x0007 | 0x0012 => PowerAction::Resume, // PBT_APMRESUMEAUTOMATIC / SUSPEND / CRITICAL
        _ => PowerAction::None,
    }
}

/// Top-level broadcast messages that require monitor/DPI/work-area resync.
fn is_display_resync_message(msg: u32) -> bool {
    matches!(msg, WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE)
}

fn next_panic_backoff(previous_ms: f64) -> f64 {
    if previous_ms <= 0.0 || !previous_ms.is_finite() {
        50.0
    } else {
        (previous_ms * 2.0).clamp(50.0, 2000.0)
    }
}

/// Next timer deadline needed to reveal the toolbar tooltip, if any.
/// Once the delay has elapsed the timer must stop: `on_frame_timer` either
/// shows the tooltip (which clears the condition) or determines that this hit
/// has no tooltip. Never return `now + 1 ms` after expiry --- that used to
/// keep a 1 kHz WM_TIMER loop alive while the pointer rested over the toolbar
/// background/grip (pegging a CPU core with no visual change).
fn tooltip_due_ms(
    visible: bool,
    tooltip_open: bool,
    hovered: Option<&ToolbarHit>,
    hover_since: f64,
    now: f64,
) -> Option<f64> {
    if !visible || tooltip_open {
        return None;
    }
    let hit = hovered?;
    if matches!(hit, ToolbarHit::PanelBackground | ToolbarHit::Grip) {
        return None;
    }
    let due = hover_since + TOOLTIP_DELAY_MS;
    if due > now {
        Some(due.max(now + 1.0))
    } else {
        None
    }
}

/// True when losing focus must commit/close an active text edit. Both a real
/// other window and NULL (`WM_KILLFOCUS` wParam = 0) end the edit.
fn focus_loss_commits(active: bool, new_focus_is_self: bool) -> bool {
    active && !new_focus_is_self
}

struct TextInputUi {
    hwnd: HWND,
    active: bool,
    prev_foreground: HWND,
    input: Utf16InputState,
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

pub struct OverlayRuntime {
    cmd_rx: Receiver<OverlayCommand>,
    event_tx: EventTx,
    dispatcher: HWND,
    hinst: windows::Win32::Foundation::HINSTANCE,
    thread_id: u32,
    settings: AppSettings,
    fonts: Arc<FontStore>,
    hotkeys: Option<Arc<HotkeyManager>>,
    monitors: Vec<MonitorInfo>,
    vscreen: Rect,
    system_dark: bool,
    dark: bool,
    epoch: Instant,
    engine: Engine,
    /// Secret wParam for internal `WM_APP_*` messages to the dispatcher.
    nonce: usize,
    // runtime session state
    active: bool,
    mouse_mode: MouseInteractionMode,
    mode_before_clickthrough: MouseInteractionMode,
    /// True while scene surfaces (fullscreen / target) are actually visible.
    target_visible: bool,
    /// Set once shutdown starts; makes teardown idempotent and stops command
    /// processing after Quit/force-quit.
    shutting_down: bool,
    panel_rect: Rect,
    panel_visible: bool,
    caret_blink_on: bool,
    next_blink_ms: f64,
    // windows
    scene_surfaces: Vec<SceneSurface>,
    panel: Option<PanelUi>,
    toolbar: ToolbarUi,
    text_input: Option<TextInputUi>,
    region: Option<RegionState>,
    region_surfaces: Vec<SceneSurface>,
    // dirty / frame scheduling
    scene_dirty: bool,
    panel_dirty: bool,
    toolbar_dirty: bool,
    region_dirty: bool,
    state_dirty: bool,
    force_flush: bool,
    last_present_ms: f64,
    frame_ms_ema: f32,
    perf: PerfTracker,
    /// Runtime-clock timestamp of the first pointer event awaiting its frame.
    input_latency_start_ms: Option<f64>,
    /// Set on activation; cleared once the first frame is presented.
    activation_started: Option<Instant>,
    /// Absolute runtime-clock deadlines (ms) serviced by the message loop.
    frame_deadline_ms: Option<f64>,
    track_deadline_ms: Option<f64>,
    idle_release_deadline_ms: Option<f64>,
    idle_release_ms: f64,
    next_memory_check_ms: f64,
    prewarm_deadline_ms: Option<f64>,
    revision: u64,
    /// Graphics-tablet / Windows Ink pointer state: owning pointer ID, its
    /// button (Middle while the stylus barrel button pans), the tool active
    /// before an eraser-tip stroke and whether a pen hovers in range (palm
    /// rejection). Logic lives in `crate::tablet`.
    tablet: TabletPointerState,
    /// Latest state always reflects completed gestures; during continuous
    /// drags/slider moves emission is coalesced to `DRAG_STATE_EMIT_INTERVAL_MS`.
    last_state_emit_ms: f64,
    /// Latest `ParamsChanged` payload deferred during a slider drag.
    pending_params: Option<Box<ToolParams>>,
    /// Latest backdrop-strength value deferred during the backdrop slider drag.
    pending_backdrop: Option<f32>,
    /// Whether ending a text edit should restore the previous foreground window.
    /// Disabled while handling `WM_KILLFOCUS` (the user switched away).
    restore_focus_on_text_end: bool,
    /// Backoff for the next panic retry frame (0 after a successful frame).
    panic_backoff_ms: f64,
    /// True while this runtime holds a 1 ms multimedia timer resolution
    /// (enabled only while the overlay is active so idle power stays low).
    high_res_timer: bool,
    /// Scene surface resize/create failure: retry with backoff instead of
    /// rendering with a rect that does not match the allocated surface.
    scene_retry_pending: bool,
    next_scene_retry_ms: f64,
    scene_retry_backoff_ms: f64,
    /// Last full state snapshot sent to the UI: identical snapshots are not
    /// re-serialised/re-sent, and nothing is sent when no receiver exists.
    last_sent_state: Option<Box<OverlayRuntimeState>>,
    /// Adaptive-quality governor: after several frames slower than the target
    /// budget, cosmetic effects and preview supersampling are reduced until
    /// frame times recover for a cooldown window.
    adaptive_reduced: bool,
    adaptive_heavy_frames: u32,
    adaptive_cooldown_until_ms: f64,
    /// Primary display refresh rate (Hz), refreshed on activation/display
    /// resync; used by the maximum-performance profile.
    display_refresh_hz: u32,
    /// Last time the adaptive governor counted a coalesced cosmetic frame.
    last_skip_count_ms: f64,
    /// Out-of-context WinEvent hooks watching the Above-app target window.
    win_event_hooks: Vec<isize>,
    target_watch_hwnd: i64,
}

impl OverlayRuntime {
    fn new(
        config: OverlayConfig,
        cmd_rx: Receiver<OverlayCommand>,
        dispatcher: HWND,
        hinst: windows::Win32::Foundation::HINSTANCE,
        nonce: usize,
    ) -> Result<Self, String> {
        let mut settings = config.settings;
        settings.sanitize();
        let monitors = super::monitor::enumerate_monitors();
        let vscreen = virtual_screen(&monitors);
        let system_dark = win::system_uses_dark_theme();
        let dark = resolve_dark(&settings, system_dark);
        let panel_rect = panel_rect_from_settings(
            &monitors,
            match (settings.overlay.panel.x, settings.overlay.panel.y) {
                (Some(x), Some(y)) => Some([x, y]),
                _ => None,
            },
            settings.overlay.panel.width,
            settings.overlay.panel.height,
        );
        let mut engine = Engine::new(&settings, config.fonts.clone());
        engine.set_panel_rect(panel_rect);
        let active_canvas = match settings.overlay.display_mode {
            DisplayMode::FloatingPanel => CanvasKind::Panel,
            _ => CanvasKind::Desktop,
        };
        let _ = engine.set_active_canvas(active_canvas);
        let toolbar_surf = LayeredSurface::create(CLASS_NAME, w!("Luma Toolbar"), 0, hinst, 1, 1)
            .map_err(|e| format!("Toolbar window: {e}"))?;
        let mouse_mode = settings.overlay.interaction_mode;
        let display_refresh_hz = super::monitor::primary_refresh_hz();
        let idle_release_override = std::env::var("LUMA_WARM_RELEASE_MS")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0);
        let idle_release_ms =
            idle_release_override.unwrap_or_else(|| settings.performance.mode.idle_release_ms());
        let toolbar_pos = settings
            .appearance
            .toolbar_position
            .unwrap_or([f32::NAN, f32::NAN]);
        let toolbar = ToolbarUi {
            surf: toolbar_surf,
            layout: None,
            layout_stale: true,
            panel_origin: Point::new(toolbar_pos[0], toolbar_pos[1]),
            window_origin: Point::new(0.0, 0.0),
            flyout: None,
            placement: FlyoutPlacement::Below,
            hovered: None,
            pressed: None,
            hover_since: 0.0,
            tooltip: None,
            pressed_flash: None,
            dragging: None,
            pressing_slider: None,
            visible: false,
            last_draw: match engine.params.tool.freehand() {
                Some(k) => k,
                None => FreehandKind::Pen,
            },
            last_shape: engine
                .params
                .tool
                .shape_kind()
                .unwrap_or(ShapeKind::Rectangle),
            last_extra: match engine.params.tool {
                ToolKind::Spotlight
                | ToolKind::Ruler
                | ToolKind::ColorPicker
                | ToolKind::Screenshot => engine.params.tool,
                _ => ToolKind::Spotlight,
            },
            auto_center_pending: !(toolbar_pos[0].is_finite() && toolbar_pos[1].is_finite()),
        };
        let mut rt = Self {
            cmd_rx,
            event_tx: EventTx::new(config.event_tx),
            dispatcher,
            hinst,
            thread_id: 0,
            settings,
            fonts: config.fonts,
            hotkeys: config.hotkeys,
            monitors,
            vscreen,
            system_dark,
            dark,
            epoch: Instant::now(),
            engine,
            nonce,
            active: false,
            mouse_mode,
            mode_before_clickthrough: if mouse_mode == MouseInteractionMode::ClickThrough {
                MouseInteractionMode::Drawing
            } else {
                mouse_mode
            },
            target_visible: false,
            shutting_down: false,
            panel_rect,
            panel_visible: true,
            caret_blink_on: true,
            next_blink_ms: 0.0,
            scene_surfaces: Vec::new(),
            panel: None,
            toolbar,
            text_input: None,
            region: None,
            region_surfaces: Vec::new(),
            // Inactive at startup: nothing to render except a pinned static
            // panel (created below) and the initial state snapshot.
            scene_dirty: false,
            panel_dirty: false,
            toolbar_dirty: false,
            region_dirty: false,
            state_dirty: true,
            force_flush: false,
            last_present_ms: -10_000.0,
            frame_ms_ema: 0.0,
            perf: PerfTracker::new(),
            input_latency_start_ms: None,
            activation_started: None,
            frame_deadline_ms: None,
            track_deadline_ms: None,
            idle_release_deadline_ms: None,
            idle_release_ms,
            next_memory_check_ms: f64::INFINITY,
            prewarm_deadline_ms: None,
            revision: 0,
            tablet: TabletPointerState::default(),
            last_state_emit_ms: f64::NEG_INFINITY,
            pending_params: None,
            pending_backdrop: None,
            restore_focus_on_text_end: true,
            panic_backoff_ms: 0.0,
            high_res_timer: false,
            scene_retry_pending: false,
            next_scene_retry_ms: 0.0,
            scene_retry_backoff_ms: 0.0,
            last_sent_state: None,
            adaptive_reduced: false,
            adaptive_heavy_frames: 0,
            adaptive_cooldown_until_ms: 0.0,
            display_refresh_hz,
            last_skip_count_ms: f64::NEG_INFINITY,
            win_event_hooks: Vec::new(),
            target_watch_hwnd: 0,
        };
        // A pinned floating panel must exist immediately at startup, before
        // any ApplySettings/display resync arrives.
        rt.sync_panel_window();
        // Pre-allocate full-screen pixmap+DIB pairs in the background for the
        // first activation; untouched prefetch is cleared after 30 s or on
        // activation/memory pressure so it never lingers in the idle process.
        // The energy-saving profile skips this prefetch to minimise RAM and
        // background work while the overlay is inactive.
        if rt.settings.overlay.display_mode != DisplayMode::FloatingPanel
            && rt.settings.performance.mode != PerformanceMode::EnergySaver
        {
            let sizes: Vec<(u32, u32)> = select_monitors(&rt.monitors, rt.settings.overlay.monitor)
                .iter()
                .take(2)
                .map(|m| {
                    (
                        m.rect.w.round().max(1.0) as u32,
                        m.rect.h.round().max(1.0) as u32,
                    )
                })
                .collect();
            if !sizes.is_empty() {
                window::spawn_prewarm(sizes);
                rt.prewarm_deadline_ms = Some(rt.now() + 30_000.0);
            }
        }
        Ok(rt)
    }

    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64() * 1000.0
    }

    /// Human-readable zoom level for the on-screen HUD after keyboard zoom.
    fn zoom_toast(&self) -> String {
        let zoom = match self.engine.active {
            CanvasKind::Panel => self.engine.panel.view.zoom,
            _ => self.engine.desktop.view.zoom,
        };
        format!("Zoom {}%", (zoom * 100.0).round() as i32)
    }

    /// Centre of the active drawing surface, used by keyboard zoom commands.
    /// Largest canvas-space extent (pixels) an inserted image may occupy so it
    /// opens comfortably inside the active viewport instead of overflowing it.
    fn insert_image_extent(&self) -> f32 {
        let (w, h) = if self.panel_visible && self.engine.active == CanvasKind::Panel {
            (self.panel_rect.w, self.panel_rect.h)
        } else if let Some(s) = self.scene_surfaces.iter().find(|s| s.visible) {
            let (sw, sh) = s.surf.size();
            (sw as f32, sh as f32)
        } else {
            (self.vscreen.w, self.vscreen.h)
        };
        let zoom = self.engine.active_canvas().view.zoom.max(0.01);
        ((w.min(h) / zoom) * 0.7).clamp(96.0, 4000.0)
    }

    fn zoom_center(&self) -> Point {
        if self.panel_visible && self.engine.active == CanvasKind::Panel {
            Point::new(
                self.panel_rect.x + self.panel_rect.w / 2.0,
                self.panel_rect.y + self.panel_rect.h / 2.0,
            )
        } else {
            Point::new(
                self.vscreen.x + self.vscreen.w / 2.0,
                self.vscreen.y + self.vscreen.h / 2.0,
            )
        }
    }

    fn shutdown(&mut self) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        self.uninstall_target_watch();
        self.frame_deadline_ms = None;
        self.track_deadline_ms = None;
        self.idle_release_deadline_ms = None;
        self.prewarm_deadline_ms = None;
        self.next_memory_check_ms = f64::INFINITY;
        window::clear_prewarmed();
        self.disable_high_res_timer();
        self.reset_pointer_state(None);
        self.close_text_input(false);
        if let Some(rt) = self.region.take() {
            let _ = rt;
        }
        for s in self.region_surfaces.drain(..) {
            s.surf.destroy();
        }
        for s in self.scene_surfaces.drain(..) {
            s.surf.destroy();
        }
        if let Some(p) = self.panel.take() {
            p.surf.destroy();
        }
        self.toolbar.surf.hide();
        if let Some(t) = self.text_input.take() {
            unsafe {
                let _ = DestroyWindow(t.hwnd);
            }
        }
        // The dispatcher itself is destroyed by `runtime_thread` after its
        // message loop exits — never from inside its own WndProc.
        info!("Overlay runtime shut down");
    }

    /// Release any in-progress pointer/pen state and, when given, the capture
    /// held by `hwnd`. Also drops stylus pressure so later mouse strokes are
    /// not modulated by a stale pen value.
    fn reset_pointer_state(&mut self, hwnd: Option<HWND>) {
        self.engine.set_pen_pressure(None);
        self.engine.set_pen_tilt(None);
        // A stylus eraser-tip stroke restores the user's previous tool.
        if let Some(prev) = self.tablet.clear_contact() {
            if self.engine.params.tool == ToolKind::Eraser {
                for e in self.engine.set_tool(prev) {
                    if let EngineEvent::ParamsChanged(p) = e {
                        let _ = self.event_tx.send(OverlayEvent::ParamsChanged(p));
                    }
                }
            }
        }
        unsafe {
            match hwnd {
                Some(h) => {
                    if GetCapture() == h {
                        let _ = ReleaseCapture();
                    }
                }
                None => {
                    if !GetCapture().0.is_null() {
                        let _ = ReleaseCapture();
                    }
                }
            }
        }
    }

    /// Forward a pointer-move to the engine and only mark the scene dirty when
    /// the move actually changed drawable state (active gesture, laser trail,
    /// eraser ring, auto-shape preview). Plain cursor movement over Pen/Shape/
    /// Text with no gesture no longer clears/repaints/swizzles every monitor.
    fn forward_pointer_move(&mut self, screen: Point, mods: Mods, now: f64) {
        // Drop any stale engine dirty flag so only this move counts.
        let _ = self.engine.take_dirty();
        let ev = self.engine.pointer_move(screen, mods, now);
        let drew = !ev.is_empty() || self.engine.take_dirty();
        if !ev.is_empty() {
            self.handle_engine_events(ev, now);
        }
        if drew {
            self.mark_input_latency(now);
            self.scene_dirty = true;
        }
    }

    /// True while a panel drag/resize, toolbar drag or toolbar slider is in
    /// progress (sources whose intermediate state is coalesced).
    fn continuous_drag_active(&self) -> bool {
        let panel_drag = self
            .panel
            .as_ref()
            .is_some_and(|p| p.drag.is_some() || p.engine_button.is_some());
        panel_drag || self.toolbar.dragging.is_some() || self.toolbar.pressing_slider.is_some()
    }

    // -----------------------------------------------------------------------
    // Window message dispatch
    // -----------------------------------------------------------------------

    fn on_window_message(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        // Hit-testing must fall through to DefWindowProc (HTCLIENT for our
        // borderless popups). Returning 0 here would mean HTNOWHERE and make
        // every overlay window click-through.
        if msg == WM_NCHITTEST {
            return None;
        }
        // Never let external WM_CLOSE / WM_DESTROY tear down overlay windows;
        // they are only destroyed by our own teardown after the message loop.
        if matches!(msg, WM_CLOSE | WM_DESTROY | WM_NCDESTROY) {
            return Some(LRESULT(0));
        }
        if hwnd == self.dispatcher {
            return Some(self.on_dispatcher(msg, wparam, lparam));
        }
        let h = hwnd;
        let result = if h == self.toolbar.surf.hwnd() {
            Some(self.on_toolbar_message(msg, wparam, lparam))
        } else if self.panel.as_ref().is_some_and(|p| h == p.surf.hwnd()) {
            Some(self.on_panel_message(msg, wparam, lparam))
        } else if self.text_input.as_ref().is_some_and(|t| h == t.hwnd) {
            Some(self.on_text_input_message(msg, wparam, lparam))
        } else if let Some(idx) = self.region_surfaces.iter().position(|s| s.surf.hwnd() == h) {
            Some(self.on_region_message(idx, msg, wparam, lparam))
        } else {
            self.scene_surfaces
                .iter()
                .position(|s| s.surf.hwnd() == h)
                .map(|idx| self.on_scene_message(idx, msg, wparam, lparam))
        };
        // Any state-changing window message may have changed engine/runtime
        // state: schedule dirty frames/state emission. Pure cursor/paint
        // messages never need to enter the frame scheduler (WndProc fast path).
        let passive = matches!(msg, WM_SETCURSOR | WM_PAINT | WM_ERASEBKGND);
        if result.is_some() && !passive {
            self.after_activity();
        }
        result
    }

    fn on_dispatcher(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_APP_WAKE => {
                if !is_authenticated_internal_message(wparam, self.nonce) {
                    return LRESULT(0);
                }
                self.drain_commands();
                LRESULT(0)
            }
            WM_APP_FORCE_QUIT => {
                if !is_authenticated_internal_message(wparam, self.nonce) {
                    return LRESULT(0);
                }
                self.shutdown();
                unsafe {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_CLOSE | WM_DESTROY | WM_NCDESTROY => LRESULT(0),
            WM_APP_TARGET_EVENT => {
                if is_authenticated_internal_message(wparam, self.nonce) && self.active {
                    self.on_target_window_event();
                }
                LRESULT(0)
            }
            WM_POWERBROADCAST => {
                match power_action(wparam.0 as u32) {
                    PowerAction::Suspend => {
                        // Suspend: drop any in-progress pointer capture / gesture so nothing stays stuck.
                        let ev = self.engine.pointer_cancel();
                        self.reset_pointer_state(None);
                        self.handle_engine_events(ev, self.now());
                    }
                    PowerAction::Resume => {
                        // Resume (critical / suspend / automatic): monitors, DPI and topmost z-order
                        // may have changed while asleep; re-enumerate and force a full redraw.
                        self.queue_display_resync();
                        self.assert_overlay_z_order();
                        self.scene_dirty = self.active && !self.region_selecting();
                        self.panel_dirty = self.panel.as_ref().is_some_and(|p| p.visible);
                        self.toolbar_dirty = self.active && self.toolbar.visible;
                        self.state_dirty = true;
                        self.force_flush = true;
                    }
                    PowerAction::None => {}
                }
                LRESULT(1)
            }
            // Broadcast display / DPI / work-area changes also arrive at the top-level dispatcher,
            // even when no scene windows exist yet.
            msg if is_display_resync_message(msg) => {
                self.queue_display_resync();
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(self.dispatcher, msg, wparam, lparam) },
        }
    }

    fn drain_commands(&mut self) {
        if self.shutting_down {
            return;
        }
        let mut processed = 0;
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            processed += 1;
            self.process_command(cmd);
            if self.shutting_down {
                // Quit / force-quit: drop every command queued after it.
                return;
            }
            if processed > 256 {
                break;
            }
        }
        if !self.cmd_rx.is_empty() {
            // More work is queued; make sure another wake-up is pending.
            unsafe {
                let _ = PostMessageW(
                    Some(self.dispatcher),
                    WM_APP_WAKE,
                    WPARAM(self.nonce),
                    LPARAM(0),
                );
            }
        }
        self.after_activity();
    }

    fn after_activity(&mut self) {
        if self.shutting_down {
            return;
        }
        // Never render synchronously inside a window procedure: high-rate
        // pointer messages would block the message queue while a frame is
        // rasterised and present the oldest queued input. Scheduling an
        // immediate deadline lets the dispatcher drain pending input first,
        // coalesce it into one frame and then render from `pre_wait_ms`.
        if self.force_flush {
            let now = self.now();
            self.schedule_timer_at(now);
        } else {
            self.pump_frame();
        }
    }

    // -----------------------------------------------------------------------
    // Commands
    // -----------------------------------------------------------------------

    fn process_command(&mut self, cmd: OverlayCommand) {
        if self.shutting_down {
            return;
        }
        match cmd {
            OverlayCommand::Snapshot { reply } => {
                let snap = self.build_snapshot();
                let _ = reply.send(snap);
                return; // no visual change
            }
            OverlayCommand::ExportSession { reply } => {
                // Pure read: never commits text edits or cancels gestures.
                let data = self
                    .engine
                    .export_session("Session", crate::session::now_unix_ms());
                let _ = reply.send(Some(data));
                return;
            }
            OverlayCommand::ImportSession { data, reply } => {
                match self.engine.import_session(&data) {
                    Ok(events) => {
                        let now = self.now();
                        // Commit/close any active text edit through the normal
                        // event path so the hidden input window is hidden and
                        // text capture is released.
                        self.handle_engine_events(events, now);
                        self.close_text_input(true);
                        self.revision = self.revision.wrapping_add(1);
                        self.state_dirty = true;
                        self.scene_dirty = true;
                        self.panel_dirty = true;
                        self.toolbar_dirty = true;
                        self.toolbar.layout_stale = true;
                        self.force_flush = true;
                        let _ = reply.send(Ok(()));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
                return;
            }
            OverlayCommand::ApplyDsl { text, reply } => {
                let now = self.now();
                // Commit any in-progress text edit through the normal event path first.
                let ev = self.engine.finish_text_edit(true);
                self.handle_engine_events(ev, now);
                let result = self.engine.apply_dsl(&text);
                if result.is_ok() {
                    self.revision = self.revision.wrapping_add(1);
                    self.state_dirty = true;
                    self.scene_dirty = true;
                    self.panel_dirty = true;
                    self.toolbar_dirty = true;
                    self.toolbar.layout_stale = true;
                    self.force_flush = true;
                }
                let _ = reply.send(result);
                return;
            }
            OverlayCommand::Quit => {
                self.shutdown();
                unsafe {
                    PostQuitMessage(0);
                }
                return;
            }
            _ => {}
        }
        let now = self.now();
        match cmd {
            OverlayCommand::Activate => self.activate(now),
            OverlayCommand::Deactivate => self.deactivate(now),
            OverlayCommand::Toggle => {
                if self.active {
                    self.deactivate(now);
                } else {
                    self.activate(now);
                }
            }
            OverlayCommand::ApplySettings(settings) => self.apply_settings(*settings, now),
            OverlayCommand::SetMouseMode(mode) => self.set_mouse_mode(mode, now),
            OverlayCommand::CycleMouseMode => {
                let next = self.mouse_mode.next();
                self.set_mouse_mode(next, now);
            }
            OverlayCommand::ToggleClickThrough => {
                if self.mouse_mode == MouseInteractionMode::ClickThrough {
                    let back = self.mode_before_clickthrough;
                    self.set_mouse_mode(back, now);
                } else {
                    self.mode_before_clickthrough = self.mouse_mode;
                    self.set_mouse_mode(MouseInteractionMode::ClickThrough, now);
                }
            }
            OverlayCommand::SetTool(tool) => {
                if !self.region_selecting() {
                    let ev = self.engine.set_tool(tool);
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::SetColor(rgb) => {
                let ev = self.engine.set_color(rgb);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::SetSize(size) => {
                let ev = self.engine.set_size(size);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::SetOpacity(op) => {
                let ev = self.engine.set_opacity(op);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::SetFill(enabled) => {
                let ev = self.engine.set_fill_enabled(enabled);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::ApplyPreset(index) => {
                if let Some(p) = self.settings.drawing.tool_presets.get(index).cloned() {
                    if let Some(rgb) = parse_hex_color(&p.color) {
                        let ev = self.engine.apply_tool_preset(
                            p.tool,
                            rgb,
                            p.size,
                            p.opacity,
                            p.smoothing,
                        );
                        self.handle_engine_events(ev, now);
                    }
                }
            }
            OverlayCommand::Undo => {
                if !self.region_selecting() {
                    let ev = self.engine.undo();
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::Redo => {
                if !self.region_selecting() {
                    let ev = self.engine.redo();
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::ClearAll => {
                if !self.region_selecting() {
                    let ev = self.engine.clear_all();
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::DeleteSelection => {
                if !self.region_selecting() {
                    let ev = self.engine.delete_selection();
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::SelectAll => {
                if !self.region_selecting() {
                    let ev = self.engine.select_all();
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::Copy => {
                let ev = self.engine.copy_selection();
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::Paste => {
                if !self.region_selecting() {
                    let ev = self.engine.paste_clipboard();
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::Duplicate => {
                if !self.region_selecting() {
                    let ev = self.engine.duplicate_selection();
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::ToggleGrid => {
                let ev = self.engine.toggle_grid();
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::ResetView => {
                let ev = self.engine.reset_view();
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::AdjustSize(delta) => {
                let size = self.engine.params.size + delta;
                let ev = self.engine.set_size(size);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::AdjustOpacity(delta) => {
                let opacity = self.engine.params.opacity + delta;
                let ev = self.engine.set_opacity(opacity);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::ZoomIn => {
                let center = self.zoom_center();
                let mut ev = self.engine.zoom_at(center, 1.25);
                ev.push(EngineEvent::Toast(self.zoom_toast()));
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::ZoomOut => {
                let center = self.zoom_center();
                let mut ev = self.engine.zoom_at(center, 0.8);
                ev.push(EngineEvent::Toast(self.zoom_toast()));
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::TogglePanel => {
                if self.active {
                    self.panel_visible = !self.panel_visible;
                    self.sync_panel_window();
                    self.state_dirty = true;
                    self.force_flush = true;
                }
            }
            OverlayCommand::TogglePenPressure => {
                let ev = self.engine.toggle_pen_pressure();
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::ToggleAutoShape => {
                let ev = self.engine.toggle_auto_shape();
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::CycleColor(step) => {
                let ev = self.engine.cycle_color(step);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::InsertShape(kind) => {
                let center = self.engine.screen_to_canvas(self.zoom_center());
                let ev = self.engine.insert_shape(kind, center, 160.0);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::InsertImage {
                data,
                width,
                height,
            } => {
                let center = self.engine.screen_to_canvas(self.zoom_center());
                let extent = self.insert_image_extent();
                let ev = self
                    .engine
                    .insert_image(data, width, height, center, extent);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::HistoryJump(target) => {
                if !self.region_selecting() {
                    let ev = self.engine.history_jump(target);
                    self.handle_engine_events(ev, now);
                }
            }
            OverlayCommand::SelectionAction(action) => {
                let ev = self.engine.apply_selection_action(action);
                self.handle_engine_events(ev, now);
            }
            OverlayCommand::ToggleToolbar => {
                if self.active && !self.region_selecting() {
                    self.toolbar.visible = !self.toolbar.visible;
                    self.on_toolbar_visibility_changed();
                    self.state_dirty = true;
                }
            }
            OverlayCommand::BeginRegionSelection => self.begin_region_selection(now),
            OverlayCommand::CancelRegionSelection => self.finish_region_selection(None, now),
            OverlayCommand::RequestState => {
                self.state_dirty = true;
                self.force_flush = true;
            }
            OverlayCommand::Escape => self.escape_pressed(now),
            OverlayCommand::Snapshot { .. }
            | OverlayCommand::ExportSession { .. }
            | OverlayCommand::ImportSession { .. }
            | OverlayCommand::ApplyDsl { .. }
            | OverlayCommand::Quit => {}
        }
    }

    fn region_selecting(&self) -> bool {
        self.region.is_some()
    }

    /// Remember when the current pointer input burst started, so the frame
    /// that renders it can report input-to-present latency.
    fn mark_input_latency(&mut self, now: f64) {
        if self.input_latency_start_ms.is_none() {
            self.input_latency_start_ms = Some(now);
        }
    }

    // -----------------------------------------------------------------------
    // Engine event handling
    // -----------------------------------------------------------------------

    fn handle_engine_events(&mut self, events: Vec<EngineEvent>, now: f64) {
        let mut visual = false;
        for ev in events {
            match ev {
                EngineEvent::DocumentChanged { .. } => {
                    visual = true;
                    self.revision = self.revision.wrapping_add(1);
                    self.state_dirty = true;
                    // History buttons / active canvas changed in the toolbar.
                    self.toolbar.layout_stale = true;
                }
                EngineEvent::ViewChanged { .. } => {
                    visual = true;
                    self.revision = self.revision.wrapping_add(1);
                    self.state_dirty = true;
                }
                EngineEvent::ParamsChanged(params) => {
                    visual = true;
                    self.revision = self.revision.wrapping_add(1);
                    self.state_dirty = true;
                    self.update_tool_memory(&params);
                    self.toolbar.layout_stale = true;
                    if self.continuous_drag_active() {
                        // Slider drag fires ParamsChanged every mouse move; keep
                        // only the newest value and emit it with the coalesced
                        // state/final drag frame.
                        self.pending_params = Some(params);
                    } else {
                        let _ = self.event_tx.send(OverlayEvent::ParamsChanged(params));
                    }
                    self.toolbar_dirty = true;
                }
                EngineEvent::TextEditingChanged(editing) => {
                    if editing {
                        self.open_text_input(now);
                    } else {
                        self.close_text_input(self.restore_focus_on_text_end);
                    }
                    visual = true;
                    self.state_dirty = true;
                }
                EngineEvent::Toast(msg) => {
                    let _ = self.event_tx.send(OverlayEvent::Toast(msg));
                }
                EngineEvent::ScreenshotCaptured(res) => {
                    let _ = self.event_tx.send(OverlayEvent::ScreenshotCaptured(res));
                    self.toolbar_dirty = true;
                    visual = true;
                    self.state_dirty = true;
                }
            }
        }
        if visual {
            self.scene_dirty = true;
            self.panel_dirty = true;
            self.toolbar_dirty = true;
        }
    }

    fn update_tool_memory(&mut self, params: &ToolParams) {
        if let Some(k) = params.tool.freehand() {
            self.toolbar.last_draw = k;
        }
        if let Some(k) = params.tool.shape_kind() {
            self.toolbar.last_shape = k;
        }
        if matches!(
            params.tool,
            ToolKind::Spotlight | ToolKind::Ruler | ToolKind::ColorPicker | ToolKind::Screenshot
        ) {
            self.toolbar.last_extra = params.tool;
        }
    }

    // -----------------------------------------------------------------------
    // Activation / deactivation
    // -----------------------------------------------------------------------

    fn policy(&self) -> super::interaction::ModePolicy {
        policy_for(self.mouse_mode, self.active)
    }

    /// Raise the system timer resolution to 1 ms only while the overlay is
    /// active. Without this, SetTimer fires at the default ~15.6 ms tick, so
    /// 120/300 fps targets could never actually be reached.
    fn enable_high_res_timer(&mut self) {
        if !self.high_res_timer {
            unsafe {
                let _ = timeBeginPeriod(1);
            }
            self.high_res_timer = true;
        }
    }

    fn disable_high_res_timer(&mut self) {
        if self.high_res_timer {
            unsafe {
                let _ = timeEndPeriod(1);
            }
            self.high_res_timer = false;
        }
    }

    fn performance_profile(&self) -> PerformanceProfile {
        performance_profile(
            self.settings.performance.mode,
            self.settings.performance.target_fps,
            self.display_refresh_hz,
        )
    }

    fn effective_target_fps(&self) -> f64 {
        self.performance_profile()
            .fps
            .clamp(MIN_TARGET_FPS as f64, MAX_TARGET_FPS as f64)
    }

    fn activate(&mut self, now: f64) {
        if self.region_selecting() {
            self.finish_region_selection(None, now);
        }
        if self.active {
            return;
        }
        // The display mode/refresh rate may have changed while hidden.
        self.display_refresh_hz = super::monitor::primary_refresh_hz();
        let dm = self.settings.overlay.display_mode;
        if dm == DisplayMode::TargetWindow {
            let ok = match &self.settings.overlay.target {
                Some(t) => {
                    let st = win::query_target_window(t.hwnd);
                    st.valid
                        && st.visible
                        && st.rect.is_some()
                        && win::target_process_matches(t.hwnd, &t.process)
                }
                None => false,
            };
            if !ok {
                let msg = "Choose a target window in Overlay settings before using Above-app mode"
                    .to_string();
                let _ = self.event_tx.send(OverlayEvent::Toast(msg));
                self.state_dirty = true;
                self.force_flush = true;
                return;
            }
        }
        self.active = true;
        self.enable_high_res_timer();
        self.activation_started = Some(Instant::now());
        self.panel_visible = true;
        self.toolbar.visible = self.settings.overlay.show_toolbar;
        self.toolbar.flyout = None;
        self.toolbar.hovered = None;
        self.toolbar.pressed = None;
        self.toolbar.pressed_flash = None;
        self.toolbar.tooltip = None;
        self.toolbar.pressing_slider = None;
        self.toolbar.dragging = None;
        self.mouse_mode = self.settings.overlay.interaction_mode;
        if self.mouse_mode == MouseInteractionMode::ClickThrough {
            self.mode_before_clickthrough = MouseInteractionMode::Drawing;
        }
        let canvas = match dm {
            DisplayMode::FloatingPanel => CanvasKind::Panel,
            _ => CanvasKind::Desktop,
        };
        let mut ev = self.engine.set_active_canvas(canvas);
        let policy = policy_for(self.mouse_mode, true);
        ev.extend(self.engine.set_force_select(policy.force_select));
        self.handle_engine_events(ev, now);
        self.reset_pointer_state(None);
        // `sync_scene_surfaces` also applies surface styles.
        self.sync_scene_surfaces();
        self.sync_panel_window();
        self.rebuild_toolbar_layout(now);
        self.scene_dirty = true;
        self.panel_dirty = true;
        self.toolbar_dirty = true;
        self.state_dirty = true;
        self.force_flush = true;
        self.sync_timers();
        self.assert_overlay_z_order();
        self.idle_release_deadline_ms = None;
        self.prewarm_deadline_ms = None;
        window::clear_prewarmed();
        self.next_memory_check_ms = now + MEMORY_CHECK_INTERVAL_MS;
        self.check_memory_pressure(now);
        debug!(mode = ?self.mouse_mode, display = ?dm, "Overlay activated");
    }

    fn deactivate(&mut self, now: f64) {
        if !self.active {
            return;
        }
        self.disable_high_res_timer();
        let ev = self.engine.on_deactivate();
        self.handle_engine_events(ev, now);
        if self.settings.drawing.clear_on_deactivate {
            let ev = self.engine.clear_all();
            self.handle_engine_events(ev, now);
        }
        self.engine.clear_selected();
        self.engine.set_force_select(false);
        self.reset_pointer_state(None);
        self.tablet.clear_pen_range();
        self.active = false;
        self.toolbar.flyout = None;
        self.toolbar.hovered = None;
        self.toolbar.pressed = None;
        self.toolbar.pressed_flash = None;
        self.toolbar.dragging = None;
        self.toolbar.tooltip = None;
        self.toolbar.pressing_slider = None;
        self.pending_params = None;
        self.pending_backdrop = None;
        // Hide scene surfaces but keep their pixmap/DIB buffers and committed
        // scene cache allocated: the next hotkey activation then only swaps
        // and presents the already-rendered frame instead of reallocating and
        // re-rasterising everything while the user is waiting for the overlay.
        for s in &mut self.scene_surfaces {
            s.hide();
        }
        self.target_visible = false;
        self.scene_retry_pending = false;
        self.sync_panel_window();
        self.on_toolbar_visibility_changed();
        // Only sources that are still drawn stay dirty (e.g. a pinned static
        // panel). Inactive scene/toolbar flags must not keep the frame timer
        // spinning at idle.
        self.scene_dirty = false;
        self.toolbar_dirty = false;
        self.panel_dirty = self.panel.as_ref().is_some_and(|p| p.visible);
        self.state_dirty = true;
        self.force_flush = true;
        self.sync_timers();
        self.next_memory_check_ms = f64::INFINITY;
        if self.idle_release_ms <= 0.0 {
            self.release_idle_buffers();
        } else {
            self.idle_release_deadline_ms = Some(now + self.idle_release_ms);
        }
        // Release warm buffers immediately under memory pressure; otherwise
        // the idle deadline above bounds how long they may stay warm.
        self.check_memory_pressure(now);
        if !self.active && self.idle_release_deadline_ms.is_none() && self.idle_release_ms > 0.0 {
            self.idle_release_deadline_ms = Some(now + self.idle_release_ms);
        }
        debug!("Overlay deactivated");
    }

    /// Single entry point for changing the mouse interaction mode, used by
    /// hotkeys/commands and `ApplySettings`. Keeps `engine.force_select`,
    /// click-through styles, panel/toolbar geometry and text editing in sync.
    fn apply_mouse_mode(&mut self, mode: MouseInteractionMode, now: f64) {
        let previous = self.mouse_mode;
        self.mouse_mode = mode;
        self.settings.overlay.interaction_mode = mode;
        if mode != MouseInteractionMode::ClickThrough {
            self.mode_before_clickthrough = mode;
        } else if previous != MouseInteractionMode::ClickThrough
            && self.mode_before_clickthrough == MouseInteractionMode::ClickThrough
        {
            self.mode_before_clickthrough = MouseInteractionMode::Drawing;
        }
        if self.active {
            let policy = self.policy();
            // `set_force_select(true)` also commits any active text edit.
            let ev = self.engine.set_force_select(policy.force_select);
            self.handle_engine_events(ev, now);
            self.sync_surface_styles();
            self.sync_panel_window();
            self.rebuild_toolbar_layout(now);
            self.scene_dirty = true;
            self.panel_dirty = true;
            self.toolbar_dirty = true;
            self.assert_overlay_z_order();
        }
        self.state_dirty = true;
        self.force_flush = true;
        self.sync_timers();
    }

    fn set_mouse_mode(&mut self, mode: MouseInteractionMode, now: f64) {
        if self.mouse_mode == mode {
            return;
        }
        self.apply_mouse_mode(mode, now);
    }

    /// Built-in Escape: cancel region selection or dismiss the active overlay.
    fn escape_pressed(&mut self, now: f64) {
        match escape_outcome(self.active, self.region_selecting(), self.mouse_mode) {
            EscapeOutcome::Ignore => {}
            EscapeOutcome::CancelRegion => self.finish_region_selection(None, now),
            EscapeOutcome::Deactivate => self.deactivate(now),
        }
    }

    // -----------------------------------------------------------------------
    // Settings application
    // -----------------------------------------------------------------------

    fn apply_settings(&mut self, settings: AppSettings, now: f64) {
        let mut settings = settings;
        settings.sanitize();
        let old = self.settings.clone();
        let display_changed = settings.overlay.display_mode != old.overlay.display_mode;
        let monitor_changed = settings.overlay.monitor != old.overlay.monitor;
        let target_changed = settings.overlay.target != old.overlay.target;
        let appearance_changed = settings.appearance != old.appearance;
        let panel_cfg_changed = settings.overlay.panel != old.overlay.panel;
        let pinned_changed = settings.overlay.panel.pinned != old.overlay.panel.pinned;
        let mode_changed = settings.overlay.interaction_mode != old.overlay.interaction_mode;
        let show_toolbar_changed = settings.overlay.show_toolbar != old.overlay.show_toolbar;

        let old_perf_mode = old.performance.mode;
        self.settings = settings;
        let perf_mode = self.settings.performance.mode;
        let perf_mode_changed = perf_mode != old_perf_mode;
        self.engine.set_performance_mode(perf_mode);
        if perf_mode_changed {
            // Reset the governor and apply the new memory/quality policy
            // immediately — no restart required.
            self.adaptive_reduced = false;
            self.adaptive_heavy_frames = 0;
            self.adaptive_cooldown_until_ms = 0.0;
            self.last_skip_count_ms = f64::NEG_INFINITY;
            self.idle_release_ms = std::env::var("LUMA_WARM_RELEASE_MS")
                .ok()
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or_else(|| perf_mode.idle_release_ms());
            if perf_mode == PerformanceMode::EnergySaver {
                self.engine.trim_caches();
                window::clear_prewarmed();
                self.prewarm_deadline_ms = None;
                if !self.active {
                    self.release_idle_buffers();
                }
            } else if !self.active {
                self.idle_release_deadline_ms = Some(now + self.idle_release_ms);
            }
            if self.active || self.panel.as_ref().is_some_and(|p| p.visible) {
                self.scene_dirty = true;
                self.panel_dirty = self.panel.as_ref().is_some_and(|p| p.visible);
            }
            self.state_dirty = true;
            self.force_flush = true;
            debug!(
                ?perf_mode,
                idle_release_ms = self.idle_release_ms,
                "Performance profile changed"
            );
        }
        self.system_dark = win::system_uses_dark_theme();
        self.dark = resolve_dark(&self.settings, self.system_dark);
        // Any settings change may alter toolbar geometry/scale/theme/flyout fit;
        // rebuild the layout even if the toolbar is currently hidden so a later
        // ToggleToolbar does not reuse a stale one.
        self.toolbar.layout_stale = true;

        // Engine params (tool, colour, thickness, smoothing, history limits…).
        let params = ToolParams::from_settings(&self.settings);
        let params_changed = params != self.engine.params;
        if params_changed {
            let ev = self.engine.update_params(params);
            self.handle_engine_events(ev, now);
            self.toolbar_dirty = true;
            self.scene_dirty = true;
            self.panel_dirty = true;
            self.state_dirty = true;
        }

        // Panel geometry from settings (the UI may have edited size/position).
        if panel_cfg_changed || monitor_changed {
            let p = &self.settings.overlay.panel;
            let pos = match (p.x, p.y) {
                (Some(x), Some(y)) => Some([x, y]),
                _ => None,
            };
            let new_rect = panel_rect_from_settings(&self.monitors, pos, p.width, p.height);
            if (new_rect.x - self.panel_rect.x).abs() > 0.5
                || (new_rect.y - self.panel_rect.y).abs() > 0.5
                || (new_rect.w - self.panel_rect.w).abs() > 0.5
                || (new_rect.h - self.panel_rect.h).abs() > 0.5
            {
                self.panel_rect = new_rect;
                self.engine.set_panel_rect(new_rect);
                self.panel_visible = true;
                self.panel_dirty = true;
            }
        }

        if display_changed {
            let canvas = match self.settings.overlay.display_mode {
                DisplayMode::FloatingPanel => CanvasKind::Panel,
                _ => CanvasKind::Desktop,
            };
            let ev = self.engine.set_active_canvas(canvas);
            self.handle_engine_events(ev, now);
        }
        if monitor_changed || target_changed || display_changed {
            self.sync_scene_surfaces();
            if display_changed && self.active {
                self.panel_visible = true;
                self.toolbar.visible = self.settings.overlay.show_toolbar || self.toolbar.visible;
            }
        }

        if mode_changed {
            // One code path for hotkeys and ApplySettings: updates
            // engine.force_select, commits text edits, styles and panel.
            if self.active {
                let next_mode = self.settings.overlay.interaction_mode;
                self.apply_mouse_mode(next_mode, now);
            } else {
                // Keep the persisted preference in sync so the next activation uses it.
                self.mouse_mode = self.settings.overlay.interaction_mode;
                if self.mouse_mode == MouseInteractionMode::ClickThrough {
                    self.mode_before_clickthrough = MouseInteractionMode::Drawing;
                }
            }
        }
        if show_toolbar_changed && self.active {
            self.toolbar.visible = self.settings.overlay.show_toolbar;
        }
        if appearance_changed {
            if self.settings.appearance.toolbar_position.is_none()
                && old.appearance.toolbar_position.is_some()
            {
                self.toolbar.auto_center_pending = true;
            }
            let pos = self.settings.appearance.toolbar_position;
            if let Some([x, y]) = pos {
                if (x - self.toolbar.panel_origin.x).abs() > 0.5
                    || (y - self.toolbar.panel_origin.y).abs() > 0.5
                {
                    self.toolbar.panel_origin = Point::new(x, y);
                }
                self.toolbar_dirty = true;
            }
        }
        self.update_tool_memory(&self.engine.params.clone());
        self.sync_surface_styles();
        self.sync_panel_window();
        if pinned_changed {
            // Pinning/unpinning can create or hide the static inactive panel.
            self.panel_dirty = self.panel.as_ref().is_some_and(|p| p.visible);
            self.state_dirty = true;
        }
        self.on_toolbar_visibility_changed();
        // Refresh layout (scale/theme/flyout fit may have changed).
        if self.toolbar.visible {
            self.rebuild_toolbar_layout(now);
            self.toolbar_dirty = true;
        }
        self.scene_dirty = true;
        self.panel_dirty = self.panel.as_ref().is_some_and(|p| p.visible);
        self.state_dirty = true;
        self.sync_timers();
    }

    // -----------------------------------------------------------------------
    // Surface management
    // -----------------------------------------------------------------------

    fn scene_specs(&self) -> Vec<(SurfaceKey, Rect)> {
        if self.region_selecting() {
            return Vec::new();
        }
        match self.settings.overlay.display_mode {
            DisplayMode::Fullscreen => {
                select_monitors(&self.monitors, self.settings.overlay.monitor)
                    .into_iter()
                    .map(|m| (SurfaceKey::Monitor(m.id), m.rect))
                    .collect()
            }
            DisplayMode::TargetWindow => {
                let Some(target) = &self.settings.overlay.target else {
                    return Vec::new();
                };
                let st = win::query_target_window(target.hwnd);
                if st.valid
                    && st.visible
                    && win::target_process_matches(target.hwnd, &target.process)
                {
                    if let Some(rect) = st.rect {
                        return vec![(SurfaceKey::Target, rect)];
                    }
                }
                Vec::new()
            }
            DisplayMode::FloatingPanel => Vec::new(),
        }
    }

    fn sync_scene_surfaces(&mut self) {
        // Hide surfaces while inactive or behind region selection, keeping
        // their allocated buffers warm for instant reactivation.
        if !self.active || self.region_selecting() {
            for s in &mut self.scene_surfaces {
                s.hide();
            }
            self.target_visible = false;
            self.scene_retry_pending = false;
            self.scene_retry_backoff_ms = 0.0;
            return;
        }
        let specs = self.scene_specs();
        let now = self.now();
        let mut old = std::mem::take(&mut self.scene_surfaces);
        let mut next: Vec<SceneSurface> = Vec::with_capacity(specs.len());
        let mut failed = false;
        for (key, rect) in specs {
            if let Some(pos) = old.iter().position(|s| s.key == key) {
                let mut s = old.remove(pos);
                if s.surf.is_released()
                    || (s.rect.x - rect.x).abs() > 0.01
                    || (s.rect.y - rect.y).abs() > 0.01
                    || (s.rect.w - rect.w).abs() > 0.01
                    || (s.rect.h - rect.h).abs() > 0.01
                {
                    if let Err(e) = s.apply_rect(rect) {
                        // Never keep a surface whose geometry no longer matches
                        // the spec: drop it and retry creation with backoff.
                        warn!(error = %e, "Could not resize an overlay surface; will retry");
                        failed = true;
                        continue;
                    }
                }
                next.push(s);
            } else {
                match SceneSurface::create(self.hinst, key, rect, 0) {
                    Ok(s) => next.push(s),
                    Err(e) => {
                        warn!(error = %e, "Could not create an overlay surface; will retry");
                        failed = true;
                        let _ = self
                            .event_tx
                            .send(OverlayEvent::Toast(format!("Overlay window error: {e}")));
                    }
                }
            }
        }
        for leftover in old {
            leftover.surf.destroy();
        }
        self.scene_surfaces = next;
        self.scene_retry_pending = failed;
        if failed {
            let backoff = if self.scene_retry_backoff_ms <= 0.0 {
                SCENE_RETRY_MIN_MS
            } else {
                (self.scene_retry_backoff_ms * 2.0).clamp(SCENE_RETRY_MIN_MS, SCENE_RETRY_MAX_MS)
            };
            self.scene_retry_backoff_ms = backoff;
            self.next_scene_retry_ms = now + backoff;
        } else {
            self.scene_retry_backoff_ms = 0.0;
        }
        self.sync_surface_styles();
        self.scene_dirty = !self.scene_surfaces.is_empty() || failed;
    }

    /// Apply WS_EX_TRANSPARENT and visibility rules to overlay surfaces for the
    /// active mouse mode. Also allocates/releases the full-size backing buffers
    /// so hidden surfaces cost no 4K pixmap/DIB memory.
    fn sync_surface_styles(&mut self) {
        let active_scene = self.active
            && !self.region_selecting()
            && self.settings.overlay.display_mode != DisplayMode::FloatingPanel;
        let policy = policy_for(self.mouse_mode, self.active);
        for s in &mut self.scene_surfaces {
            if active_scene {
                s.visible = true;
                if let Err(e) = s.ensure_backing() {
                    warn!(error = %e, "Could not allocate an overlay surface backing");
                    s.visible = false;
                    s.surf.hide();
                    continue;
                }
                s.surf.set_click_through(policy.ex_transparent);
            } else {
                s.hide();
            }
        }
        self.target_visible = active_scene && self.scene_surfaces.iter().any(|s| s.visible);
    }

    /// Hide the scene surfaces when the tracked target becomes hidden/minimised
    /// (cloaked or on another virtual desktop): cancels the active gesture,
    /// releases capture and marks the scene not visible so restoration is
    /// detected even when the target rect is unchanged.
    fn hide_scene_for_hidden_target(&mut self, now: f64) {
        let was_visible = self.target_visible
            || self
                .scene_surfaces
                .iter()
                .any(|s| s.visible || s.surf.is_shown());
        if !was_visible {
            return;
        }
        self.target_visible = false;
        for s in &mut self.scene_surfaces {
            // Keep the allocated buffers; only hide the window while the
            // tracked target is minimised/on another virtual desktop.
            s.hide();
        }
        self.reset_pointer_state(None);
        let ev = self.engine.pointer_cancel();
        self.handle_engine_events(ev, now);
        // Nothing to draw while hidden; keep state consistent for the UI.
        self.scene_dirty = false;
        self.state_dirty = true;
    }

    /// Create / update / hide the floating panel window.
    fn sync_panel_window(&mut self) {
        let dm = self.settings.overlay.display_mode;
        let want_interactive = self.active
            && dm == DisplayMode::FloatingPanel
            && self.panel_visible
            && !self.region_selecting();
        let want_static = !self.active
            && dm == DisplayMode::FloatingPanel
            && self.panel_visible
            && self.settings.overlay.panel.pinned
            && !self.region_selecting();
        if !(want_interactive || want_static) {
            if let Some(p) = &mut self.panel {
                p.surf.hide();
                p.visible = false;
                p.hover_zone = PanelZone::Body;
                p.drag = None;
                p.engine_button = None;
            }
            return;
        }
        if self.panel.is_none() {
            let w = self.panel_rect.w.round().max(1.0) as u32;
            let h = self.panel_rect.h.round().max(1.0) as u32;
            match LayeredSurface::create(CLASS_NAME, w!("Luma Floating Panel"), 0, self.hinst, w, h)
            {
                Ok(surf) => {
                    self.panel = Some(PanelUi {
                        surf,
                        rect: self.panel_rect,
                        visible: false,
                        interactive: false,
                        hover_zone: PanelZone::Body,
                        drag: None,
                        engine_button: None,
                    });
                }
                Err(e) => {
                    warn!(error = %e, "Could not create floating panel window");
                    return;
                }
            }
        }
        let policy = policy_for(self.mouse_mode, self.active && want_interactive);
        let transparent = !want_interactive || policy.ex_transparent;
        let rect = self.panel_rect;
        let Some(panel) = &mut self.panel else { return };
        let (w, h) = (
            rect.w.round().max(1.0) as u32,
            rect.h.round().max(1.0) as u32,
        );
        if let Err(e) = panel.surf.resize(w, h) {
            warn!(error = %e, "Could not resize the floating panel surface");
            return;
        }
        panel.rect = rect;
        panel.visible = true;
        panel.interactive = want_interactive;
        if !want_interactive {
            panel.drag = None;
            panel.engine_button = None;
        }
        panel.surf.set_click_through(transparent);
        self.panel_dirty = true;
        // Z-order is only re-asserted on visibility transitions / creation
        // (first show is handled by `render_panel_frame` -> `show_topmost`).
    }

    fn on_toolbar_visibility_changed(&mut self) {
        let should_show = self.active
            && !self.region_selecting()
            && self.toolbar.visible
            && self.policy().toolbar_visible;
        if !should_show {
            self.toolbar.surf.hide();
            self.toolbar.flyout = None;
            self.toolbar.hovered = None;
            self.toolbar.pressed = None;
            self.toolbar.tooltip = None;
            self.toolbar.dragging = None;
        } else {
            self.toolbar_dirty = true;
        }
    }

    // -----------------------------------------------------------------------
    // Snapshot & state
    // -----------------------------------------------------------------------

    fn build_snapshot(&self) -> SceneSnapshot {
        SceneSnapshot {
            desktop_objects: self.engine.desktop.objects.clone(),
            panel_objects: self.engine.panel.objects.clone(),
            panel_size: (self.panel_rect.w, self.panel_rect.h),
            virtual_screen: self.vscreen,
            fonts: self.fonts.clone(),
        }
    }

    fn build_state(&self) -> OverlayRuntimeState {
        let c = self.engine.active_canvas();
        let params = &self.engine.params;
        let active_monitors: Vec<usize> = self
            .scene_surfaces
            .iter()
            .filter(|s| s.visible)
            .filter_map(|s| match s.key {
                SurfaceKey::Monitor(id) => Some(id),
                SurfaceKey::Target => None,
            })
            .collect();
        OverlayRuntimeState {
            active: self.active,
            mouse_mode: self.mouse_mode,
            display_mode: self.settings.overlay.display_mode,
            region_selecting: self.region_selecting(),
            toolbar_visible: self.toolbar.visible && self.active,
            panel_visible: self.panel_visible,
            panel_pinned: self.settings.overlay.panel.pinned,
            panel_rect: [
                self.panel_rect.x,
                self.panel_rect.y,
                self.panel_rect.w,
                self.panel_rect.h,
            ],
            canvas: self.engine.active,
            tool: params.tool,
            color: rgb_to_hex(params.color),
            size: params.size,
            opacity: params.opacity,
            fill_enabled: params.fill_enabled,
            grid_enabled: params.grid_enabled,
            can_undo: c.history.can_undo(),
            can_redo: c.history.can_redo(),
            undo_depth: c.history.undo_depth(),
            redo_depth: c.history.redo_depth(),
            selection_count: c.selected.len(),
            object_count: c.objects.len(),
            panel_object_count: self.engine.panel.objects.len(),
            zoom: c.view.zoom,
            pan: [c.view.offset.x, c.view.offset.y],
            text_editing: self.engine.is_text_editing(),
            frame_ms: self.frame_ms_ema,
            perf: self.perf.snapshot(self.now()),
            active_monitors,
            target_ok: self
                .settings
                .overlay
                .target
                .as_ref()
                .map(|t| {
                    let st = win::query_target_window(t.hwnd);
                    st.valid && st.visible && win::target_process_matches(t.hwnd, &t.process)
                })
                .unwrap_or(false),
            monitors: self.monitors.clone(),
            revision: self.revision,
        }
    }

    // -----------------------------------------------------------------------
    // Text input window
    // -----------------------------------------------------------------------

    fn ensure_text_input_window(&mut self) -> Option<HWND> {
        if let Some(ti) = &self.text_input {
            return Some(ti.hwnd);
        }
        unsafe {
            // A normal (non-layered, activatable) tiny window receives WM_CHAR.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS_NAME,
                w!("LumaTextInput"),
                WS_POPUP,
                0,
                0,
                2,
                2,
                None,
                None,
                Some(self.hinst),
                None,
            )
            .ok()?;
            self.text_input = Some(TextInputUi {
                hwnd,
                active: false,
                prev_foreground: HWND::default(),
                input: Utf16InputState::default(),
            });
            Some(hwnd)
        }
    }

    /// Position the hidden 2×2 input window at the caret and point the IME
    /// composition/candidate windows at the same spot. Only meaningful while
    /// the input window is active.
    fn reposition_text_input_window(&mut self) {
        let Some((hwnd, active)) = self.text_input.as_ref().map(|t| (t.hwnd, t.active)) else {
            return;
        };
        if !active {
            return;
        }
        let caret = self
            .engine
            .caret_screen_point()
            .unwrap_or_else(current_cursor_pos);
        let (x, y) = (caret.x.round() as i32, caret.y.round() as i32);
        window::place_topmost(hwnd, x, y, 2, 2);
        imm::sync_ime_position(hwnd, x, y);
    }

    fn open_text_input(&mut self, now: f64) {
        let Some(hwnd) = self.ensure_text_input_window() else {
            return;
        };
        let prev = unsafe { GetForegroundWindow() };
        let caret_screen = self
            .engine
            .caret_screen_point()
            .unwrap_or_else(current_cursor_pos);
        let (cx, cy) = (caret_screen.x.round() as i32, caret_screen.y.round() as i32);
        self.caret_blink_on = true;
        self.next_blink_ms = now + CARET_BLINK_MS;
        // Position the hidden input window at the caret so IME candidate windows appear nearby.
        window::place_topmost(hwnd, cx, cy, 2, 2);
        imm::sync_ime_position(hwnd, cx, cy);
        // Only claim text capture / editing focus when this process actually
        // acquired the foreground window. Otherwise keystrokes would go to the
        // previously focused application while hotkeys are disabled.
        let focused = win::force_foreground(hwnd)
            && unsafe { GetForegroundWindow() == hwnd && GetFocus() == hwnd };
        if !focused {
            warn!("Text input window could not take foreground focus; cancelling text edit");
            if let Some(ti) = self.text_input.as_mut() {
                ti.active = false;
                ti.prev_foreground = HWND::default();
                ti.input.reset();
            }
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            // Roll back the just-created text object and keep hotkeys active.
            let ev = self.engine.finish_text_edit(false);
            self.handle_engine_events(ev, now);
            self.scene_dirty = true;
            self.panel_dirty = true;
            self.state_dirty = true;
            self.force_flush = true;
            let _ = self.event_tx.send(OverlayEvent::Toast(
                "Could not focus the text input window; text edit cancelled".into(),
            ));
            return;
        }
        if let Some(hk) = &self.hotkeys {
            hk.set_text_capture(true);
        }
        if let Some(ti) = self.text_input.as_mut() {
            ti.active = true;
            ti.prev_foreground = prev;
            ti.input.reset();
        }
        self.scene_dirty = true;
        self.panel_dirty = true;
    }

    fn close_text_input(&mut self, restore_focus: bool) {
        if let Some(hk) = &self.hotkeys {
            hk.set_text_capture(false);
        }
        let Some(ti) = self.text_input.as_mut() else {
            return;
        };
        ti.input.reset();
        if !ti.active {
            return;
        }
        ti.active = false;
        unsafe {
            let _ = ShowWindow(ti.hwnd, SW_HIDE);
            // Restore the previous foreground window only when explicitly asked
            // (overlay gesture/Escape) and only if our hidden input window is
            // still the foreground window: never steal focus back from an app
            // the user switched to.
            if restore_focus
                && GetForegroundWindow() == ti.hwnd
                && !ti.prev_foreground.0.is_null()
                && ti.prev_foreground != ti.hwnd
                && IsWindow(Some(ti.prev_foreground)).as_bool()
            {
                let _ = SetForegroundWindow(ti.prev_foreground);
            }
        }
        self.scene_dirty = true;
        self.panel_dirty = true;
    }

    /// DR-22: paste clipboard text into the active text/sticky object.
    /// Bounded (64 k chars) and routed through the engine's normal char/key
    /// entry so text quotas, grapheme editing and refresh logic still apply.
    fn paste_clipboard_text(&mut self) {
        const MAX_PASTE_CHARS: usize = 64 * 1024;
        let Some(text) = win::get_clipboard_text() else {
            return;
        };
        if text.is_empty() || !self.engine.is_text_editing() {
            return;
        }
        if let Some(ti) = self.text_input.as_mut() {
            ti.input.reset();
        }
        let now = self.now();
        for ch in text.chars().take(MAX_PASTE_CHARS) {
            if ch == '\r' {
                continue;
            }
            let ev = if ch == '\n' {
                self.engine.text_input_key(0x0D)
            } else {
                self.engine.text_input_char(ch)
            };
            self.handle_engine_events(ev, now);
        }
        self.reposition_text_input_window();
        self.scene_dirty = true;
        self.panel_dirty = true;
        self.flush_now();
    }

    fn on_text_input_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_CHAR => {
                let unit = wparam.0 as u16;
                let decoded = self.text_input.as_mut().and_then(|ti| ti.input.feed(unit));
                if let Some(ch) = decoded {
                    if self.engine.is_text_editing() {
                        let ev = self.engine.text_input_char(ch);
                        let now = self.now();
                        self.handle_engine_events(ev, now);
                        self.reposition_text_input_window();
                        self.scene_dirty = true;
                        self.panel_dirty = true;
                        self.flush_now();
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u32;
                match vk {
                    0x08 | 0x0D | 0x1B | 0x2E | 0x25 | 0x27 | 0x24 | 0x23 | 0x09 => {
                        // Editing keys commit/replace text; never combine them
                        // with a pending surrogate from an earlier message.
                        if let Some(ti) = self.text_input.as_mut() {
                            ti.input.reset();
                        }
                        if vk != 0x09 && self.engine.is_text_editing() {
                            let ev = self.engine.text_input_key(vk);
                            let now = self.now();
                            self.handle_engine_events(ev, now);
                            self.reposition_text_input_window();
                            self.scene_dirty = true;
                            self.panel_dirty = true;
                            self.flush_now();
                        }
                        LRESULT(0)
                    }
                    // Ctrl+V: paste clipboard text into the active text/sticky edit.
                    0x56 => {
                        let ctrl_down =
                            unsafe { (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
                        if ctrl_down && self.engine.is_text_editing() {
                            self.paste_clipboard_text();
                        }
                        LRESULT(0)
                    }
                    _ => LRESULT(0),
                }
            }
            // WM_PASTE (0x0302) — Shift+Insert / context paste on the hidden edit window.
            0x0302 => {
                if self.engine.is_text_editing() {
                    self.paste_clipboard_text();
                }
                LRESULT(0)
            }
            WM_SETFOCUS => {
                if let Some(ti) = self.text_input.as_mut() {
                    ti.input.reset();
                }
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                let new_focus = HWND(wparam.0 as *mut c_void);
                let is_self =
                    new_focus == self.text_input.as_ref().map(|t| t.hwnd).unwrap_or_default();
                let active = self.text_input.as_ref().map(|t| t.active).unwrap_or(false);
                if let Some(ti) = self.text_input.as_mut() {
                    ti.input.reset();
                }
                // Focus moved to another window or to NULL: commit the edit
                // cleanly in both cases so text capture/hidden input never stick.
                // Never restore the previous foreground window here — the user
                // deliberately switched away (Alt-Tab, click in another app).
                if focus_loss_commits(active, is_self) {
                    let now = self.now();
                    self.restore_focus_on_text_end = false;
                    let ev = self.engine.finish_text_edit(true);
                    self.handle_engine_events(ev, now);
                    // Safety net when the engine was not editing (no event sent).
                    if self.text_input.as_ref().is_some_and(|t| t.active) {
                        self.close_text_input(false);
                    }
                    self.restore_focus_on_text_end = true;
                    self.force_flush = true;
                }
                LRESULT(0)
            }
            // IME composition: keep the hidden input window under the caret so
            // the IME composition/candidate windows follow it. Default handling
            // is preserved so WM_CHAR/WM_IME_CHAR text still reaches the editor.
            WM_IME_STARTCOMPOSITION => {
                self.reposition_text_input_window();
                LRESULT(0)
            }
            WM_IME_COMPOSITION => {
                self.reposition_text_input_window();
                unsafe {
                    DefWindowProcW(
                        self.text_input.as_ref().map(|t| t.hwnd).unwrap_or_default(),
                        msg,
                        wparam,
                        lparam,
                    )
                }
            }
            WM_IME_ENDCOMPOSITION => LRESULT(0),
            WM_CLOSE | WM_DESTROY | WM_NCDESTROY => LRESULT(0),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => unsafe {
                DefWindowProcW(
                    self.text_input.as_ref().map(|t| t.hwnd).unwrap_or_default(),
                    msg,
                    wparam,
                    lparam,
                )
            },
        }
    }

    // -----------------------------------------------------------------------
    // Fullscreen / target surfaces: input
    // -----------------------------------------------------------------------

    fn surface_visible_scene(&self, idx: usize) -> bool {
        self.scene_surfaces
            .get(idx)
            .map(|s| s.visible)
            .unwrap_or(false)
    }

    fn on_scene_message(
        &mut self,
        idx: usize,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let Some(surface) = self.scene_surfaces.get(idx) else {
            return LRESULT(0);
        };
        let origin = surface.origin;
        let hwnd = surface.surf.hwnd();
        match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                if self.active && self.policy().forward_pointer {
                    let hint = self.engine.cursor_at(current_cursor_pos());
                    set_cursor_hint(hint);
                } else {
                    window::apply_cursor(IDC_ARROW);
                }
                return LRESULT(1);
            }
            _ => {}
        }
        if !self.active || self.region_selecting() || !self.surface_visible_scene(idx) {
            return LRESULT(0);
        }
        let policy = self.policy();
        let now = self.now();
        let mods = mods_from_mouse_wparam(wparam);
        let access = GdiScreen;
        match msg {
            0x0246 /* WM_POINTERDOWN */ => {
                if !policy.forward_pointer { return LRESULT(0); }
                if let Some(pi) = pointer_event_from_wparam(wparam) {
                    self.tablet.pen_hover_updated(&pi);
                    if !pi.is_pen_or_touch { return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }; }
                    // Palm rejection: a finger touching the glass while the pen
                    // is hovering in range must never start a stroke.
                    if self.tablet.palm_rejects_touch(&pi, self.engine.params.pen_palm_rejection) {
                        return LRESULT(0);
                    }
                    // One primary contact at a time: ignore extra fingers/pens
                    // until the owning pointer ends or is cancelled.
                    let Some(button) = self.tablet.begin_contact(
                        &pi,
                        self.engine.params.pen_barrel_pan,
                        self.engine.params.middle_button_pan,
                    ) else {
                        return LRESULT(0);
                    };
                    self.engine.set_pen_pressure(pi.pressure);
                    self.engine.set_pen_tilt(pi.tilt);
                    // Stylus eraser tip: erase temporarily, restore the tool later.
                    if self.tablet.wants_eraser(
                        &pi,
                        self.engine.params.pen_eraser_tip,
                        self.engine.params.tool,
                    ) {
                        self.tablet.remember_tool_for_eraser(self.engine.params.tool);
                        let ev = self.engine.set_tool(ToolKind::Eraser);
                        self.handle_engine_events(ev, now);
                    }
                    self.mark_input_latency(now);
                    unsafe { SetCapture(hwnd); }
                    let ev = self.engine.pointer_down(button, pi.screen, mods, now, &access);
                    self.handle_engine_events(ev, now);
                    self.scene_dirty = true;
                    self.force_flush = true;
                    return LRESULT(0);
                }
                LRESULT(0)
            }
            0x0245 /* WM_POINTERUPDATE */ => {
                if !policy.forward_pointer { return LRESULT(0); }
                if let Some(pi) = pointer_event_from_wparam(wparam) {
                    self.tablet.pen_hover_updated(&pi);
                    if !pi.is_pen_or_touch { return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }; }
                    if self.tablet.palm_rejects_touch(&pi, self.engine.params.pen_palm_rejection) {
                        return LRESULT(0);
                    }
                    match self.tablet.active_pointer_id {
                        Some(id) if id != pi.pointer_id => return LRESULT(0),
                        Some(_) => {
                            self.engine.set_pen_pressure(pi.pressure);
                            self.engine.set_pen_tilt(pi.tilt);
                            self.forward_pointer_move(pi.screen, mods, now);
                        }
                        None => {
                            // A contact without a tracked DOWN is stray; hover
                            // updates (pen in range) only redraw on change.
                            if pi.contact {
                                return LRESULT(0);
                            }
                            self.forward_pointer_move(pi.screen, mods, now);
                        }
                    }
                    return LRESULT(0);
                }
                LRESULT(0)
            }
            0x0247 /* WM_POINTERUP */ => {
                if !policy.forward_pointer { return LRESULT(0); }
                if let Some(pi) = pointer_event_from_wparam(wparam) {
                    if !pi.is_pen_or_touch { return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }; }
                    if !self.tablet.matches_pointer(pi.pointer_id) {
                        if pi.is_pen && !pi.in_range {
                            self.tablet.clear_pen_range();
                        }
                        return LRESULT(0);
                    }
                    self.engine.set_pen_pressure(pi.pressure);
                    self.engine.set_pen_tilt(pi.tilt);
                    let button = self.tablet.active_pointer_button;
                    let ev = self.engine.pointer_up(button, pi.screen, mods, now, &access);
                    self.reset_pointer_state(Some(hwnd));
                    if pi.is_pen && !pi.in_range {
                        self.tablet.clear_pen_range();
                    }
                    self.handle_engine_events(ev, now);
                    self.scene_dirty = true;
                    self.force_flush = true;
                    return LRESULT(0);
                }
                LRESULT(0)
            }
            WM_POINTERCAPTURECHANGED => {
                // Capture was lost (window deactivation, desktop switch, …):
                // end the pen/touch gesture and release all pointer state.
                if self.tablet.is_active() {
                    self.reset_pointer_state(None);
                    let ev = self.engine.pointer_cancel();
                    self.handle_engine_events(ev, now);
                    self.scene_dirty = true;
                    self.force_flush = true;
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                // Pen/touch contacts also promote legacy mouse messages; the
                // WM_POINTER path above already handled this contact.
                if self.tablet.is_active() {
                    return LRESULT(0);
                }
                if !policy.forward_pointer {
                    return LRESULT(0); // Locked: swallow, underlying apps stay blocked.
                }
                self.mark_input_latency(now);
                unsafe {
                    SetCapture(hwnd);
                }
                let screen = origin.add(0.0, 0.0).add(
                    client_point_from_lparam(lparam.0).x,
                    client_point_from_lparam(lparam.0).y,
                );
                let ev = self
                    .engine
                    .pointer_down(PointerButton::Left, screen, mods, now, &access);
                self.handle_engine_events(ev, now);
                self.scene_dirty = true;
                self.force_flush = true;
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if self.tablet.is_active() {
                    return LRESULT(0);
                }
                if !policy.forward_pointer {
                    return LRESULT(0);
                }
                let local = client_point_from_lparam(lparam.0);
                let screen = origin.add(local.x, local.y);
                let ev = self
                    .engine
                    .pointer_up(PointerButton::Left, screen, mods, now, &access);
                unsafe {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                }
                self.handle_engine_events(ev, now);
                self.scene_dirty = true;
                self.force_flush = true;
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                if !policy.forward_pointer {
                    return LRESULT(0);
                }
                self.mark_input_latency(now);
                let local = client_point_from_lparam(lparam.0);
                let screen = origin.add(local.x, local.y);
                let ev = self
                    .engine
                    .pointer_down(PointerButton::Right, screen, mods, now, &access);
                self.handle_engine_events(ev, now);
                self.scene_dirty = true;
                self.force_flush = true;
                LRESULT(0)
            }
            WM_MBUTTONDOWN => {
                if !policy.forward_pointer {
                    return LRESULT(0);
                }
                self.mark_input_latency(now);
                unsafe {
                    SetCapture(hwnd);
                }
                let local = client_point_from_lparam(lparam.0);
                let screen = origin.add(local.x, local.y);
                let ev =
                    self.engine
                        .pointer_down(PointerButton::Middle, screen, mods, now, &access);
                self.handle_engine_events(ev, now);
                self.scene_dirty = true;
                self.force_flush = true;
                LRESULT(0)
            }
            WM_MBUTTONUP => {
                let local = client_point_from_lparam(lparam.0);
                let screen = origin.add(local.x, local.y);
                let ev = self
                    .engine
                    .pointer_up(PointerButton::Middle, screen, mods, now, &access);
                unsafe {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                }
                self.handle_engine_events(ev, now);
                self.scene_dirty = true;
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if self.tablet.is_active() {
                    // Promoted legacy message for a pen/touch contact already
                    // handled through WM_POINTER.
                    return LRESULT(0);
                }
                track_mouse_leave(hwnd);
                let local = client_point_from_lparam(lparam.0);
                let screen = origin.add(local.x, local.y);
                if policy.forward_pointer {
                    // Only repaint when the pointer actually changed drawable
                    // state (active gesture, laser trail, eraser ring, hover
                    // preview). Plain cursor changes are handled by SetCursor.
                    self.forward_pointer_move(screen, mods, now);
                    set_cursor_hint(self.engine.cursor_at(screen));
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                if policy.forward_pointer {
                    let screen = crate::input::pointer::screen_point_from_lparam(lparam.0);
                    let delta = wheel_delta_from_wparam(wparam.0);
                    let ev = self
                        .engine
                        .pointer_wheel(screen, delta, 0.0, mods_from_keys(wparam));
                    if !ev.is_empty() {
                        self.handle_engine_events(ev, now);
                        self.scene_dirty = true;
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEHWHEEL => {
                if policy.forward_pointer {
                    let screen = crate::input::pointer::screen_point_from_lparam(lparam.0);
                    let delta = wheel_delta_from_wparam(wparam.0);
                    let ev = self
                        .engine
                        .pointer_wheel(screen, 0.0, delta, mods_from_keys(wparam));
                    if !ev.is_empty() {
                        self.handle_engine_events(ev, now);
                        self.scene_dirty = true;
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                self.engine.pointer_leave();
                self.scene_dirty = true;
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                // Capture lost: cancel the active gesture and clear all
                // pointer/pen state so mouse input works again afterwards.
                let ev = self.engine.pointer_cancel();
                self.reset_pointer_state(None);
                self.handle_engine_events(ev, now);
                self.scene_dirty = true;
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                self.queue_display_resync();
                LRESULT(0)
            }
            WM_PAINT => {
                unsafe {
                    let _ = ValidateRect(Some(hwnd), None);
                }
                LRESULT(0)
            }
            _ => LRESULT(0),
        }
    }

    fn queue_display_resync(&mut self) {
        // Re-enumerate monitors and refresh windows. Called for WM_DISPLAYCHANGE / WM_DPICHANGED,
        // WM_SETTINGCHANGE and after resuming from sleep.
        self.monitors = super::monitor::enumerate_monitors();
        self.display_refresh_hz = super::monitor::primary_refresh_hz();
        self.vscreen = virtual_screen(&self.monitors);
        let now = self.now();
        self.apply_settings(self.settings.clone(), now);
        // The monitor list changed outside of settings, so apply_settings saw identical settings
        // and skipped the geometry that depends on it. Re-fit everything explicitly:
        if self.region_selecting() {
            // Region surfaces were built for the old monitor layout; cancel the selector safely.
            self.finish_region_selection(None, now);
        }
        // Scene surfaces: create for new monitors, resize/reposition existing ones, drop removed.
        self.sync_scene_surfaces();
        self.sync_surface_styles();
        // Floating panel: keep it inside the new virtual screen / work area.
        let p = self.settings.overlay.panel.clone();
        let pos = match (p.x, p.y) {
            (Some(x), Some(y)) => Some([x, y]),
            _ => None,
        };
        let new_rect = panel_rect_from_settings(&self.monitors, pos, p.width, p.height);
        if (new_rect.x - self.panel_rect.x).abs() > 0.5
            || (new_rect.y - self.panel_rect.y).abs() > 0.5
            || (new_rect.w - self.panel_rect.w).abs() > 0.5
            || (new_rect.h - self.panel_rect.h).abs() > 0.5
        {
            self.panel_rect = new_rect;
            self.engine.set_panel_rect(new_rect);
            self.panel_dirty = true;
        }
        self.sync_panel_window();
        // Toolbar: re-clamp / re-centre for the new work area and redraw.
        // Any DPI/scale change also invalidates the cached toolbar layout even
        // while the toolbar is hidden.
        self.toolbar.layout_stale = true;
        if self.active || self.toolbar.surf.is_shown() {
            self.rebuild_toolbar_layout(now);
        }
        self.toolbar_dirty = self.active && self.toolbar.visible;
        self.scene_dirty = self.active && !self.region_selecting();
        self.panel_dirty = self.panel.as_ref().is_some_and(|p| p.visible);
        self.state_dirty = true;
        self.force_flush = true;
        self.assert_overlay_z_order();
        unsafe {
            let _ = PostMessageW(
                Some(self.dispatcher),
                WM_APP_WAKE,
                WPARAM(self.nonce),
                LPARAM(0),
            );
        }
    }

    // -----------------------------------------------------------------------
    // Region selection (export "choose region on screen")
    // -----------------------------------------------------------------------

    fn begin_region_selection(&mut self, now: f64) {
        if self.region_selecting() {
            return;
        }
        let mut ev = self.engine.finish_text_edit(true);
        ev.extend(self.engine.pointer_cancel());
        self.reset_pointer_state(None);
        self.handle_engine_events(ev, now);
        // Refresh monitor list so the selector matches the current layout.
        self.monitors = super::monitor::enumerate_monitors();
        self.vscreen = virtual_screen(&self.monitors);
        // Hide normal overlay windows but keep their warm scene buffers/cache.
        for s in &mut self.scene_surfaces {
            s.hide();
        }
        self.target_visible = false;
        if let Some(p) = &mut self.panel {
            p.surf.hide();
            p.visible = false;
            p.drag = None;
            p.engine_button = None;
        }
        self.toolbar.surf.hide();
        self.toolbar.dragging = None;
        self.toolbar.pressing_slider = None;
        self.scene_dirty = false;
        self.panel_dirty = false;
        self.toolbar_dirty = false;
        // Build region surfaces across all monitors.
        for s in self.region_surfaces.drain(..) {
            s.surf.destroy();
        }
        for m in &self.monitors {
            match SceneSurface::create(self.hinst, SurfaceKey::Monitor(m.id), m.rect, 0) {
                Ok(mut s) => {
                    s.visible = true;
                    s.surf.set_click_through(false);
                    self.region_surfaces.push(s);
                }
                Err(e) => warn!(error = %e, "Region selector surface failed"),
            }
        }
        self.region = Some(RegionState {
            start: None,
            current: current_cursor_pos(),
        });
        self.region_dirty = true;
        self.state_dirty = true;
        self.force_flush = true;
        self.sync_timers();
    }

    fn finish_region_selection(&mut self, selected: Option<Rect>, now: f64) {
        if !self.region_selecting() {
            return;
        }
        self.region = None;
        self.region_dirty = false;
        for s in self.region_surfaces.drain(..) {
            s.surf.destroy();
        }
        self.sync_surfaces_after_region();
        self.scene_dirty = self.active && !self.region_selecting();
        self.panel_dirty = self.panel.as_ref().is_some_and(|p| p.visible);
        self.toolbar_dirty = self.active && self.toolbar.visible;
        self.state_dirty = true;
        self.force_flush = true;
        let _ = now;
        if let Some(r) = selected {
            let region = ExportRegion {
                x: r.x,
                y: r.y,
                width: r.w,
                height: r.h,
            };
            let _ = self.event_tx.send(OverlayEvent::RegionSelected(region));
        }
        self.sync_timers();
    }

    fn sync_surfaces_after_region(&mut self) {
        self.sync_scene_surfaces();
        self.sync_surface_styles();
        self.sync_panel_window();
        self.on_toolbar_visibility_changed();
        if self.active && !self.region_selecting() {
            let now = self.now();
            self.rebuild_toolbar_layout(now);
        }
    }

    fn on_region_message(
        &mut self,
        idx: usize,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let Some(surface) = self.region_surfaces.get(idx) else {
            return LRESULT(0);
        };
        let origin = surface.origin;
        let hwnd = surface.surf.hwnd();
        let now = self.now();
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                window::apply_cursor(IDC_CROSS);
                LRESULT(1)
            }
            WM_LBUTTONDOWN => {
                if !self.region_selecting() {
                    return LRESULT(0);
                }
                unsafe {
                    SetCapture(hwnd);
                }
                let local = client_point_from_lparam(lparam.0);
                let screen = origin.add(local.x, local.y);
                if let Some(region) = &mut self.region {
                    region.start = Some(screen);
                    region.current = screen;
                }
                self.region_dirty = true;
                self.force_flush = true;
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if let Some(region) = &self.region {
                    if region.start.is_some() {
                        let local = client_point_from_lparam(lparam.0);
                        let screen = origin.add(local.x, local.y);
                        if let Some(region) = &mut self.region {
                            region.current = screen;
                        }
                        self.region_dirty = true;
                        self.pump_region(now);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let local = client_point_from_lparam(lparam.0);
                let screen = origin.add(local.x, local.y);
                let start = self.region.as_ref().and_then(|r| r.start);
                unsafe {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                }
                if let Some(start_pt) = start {
                    let rect = Rect::from_points(start_pt, screen);
                    if rect.w >= 8.0 && rect.h >= 8.0 {
                        self.finish_region_selection(Some(rect), now);
                    } else {
                        self.finish_region_selection(None, now);
                    }
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                self.finish_region_selection(None, now);
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if self
                    .region
                    .as_ref()
                    .map(|r| r.start.is_some())
                    .unwrap_or(false)
                {
                    self.finish_region_selection(None, now);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                unsafe {
                    let _ = ValidateRect(Some(hwnd), None);
                }
                LRESULT(0)
            }
            _ => LRESULT(0),
        }
    }

    // -----------------------------------------------------------------------
    // Floating panel: input
    // -----------------------------------------------------------------------

    fn panel_chrome_scale(&self) -> f32 {
        let m = monitor_at(&self.monitors, self.panel_rect.center())
            .map(|m| m.scale)
            .unwrap_or(1.0);
        (m * self.settings.appearance.ui_scale).clamp(0.75, 2.0)
    }

    fn on_panel_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let Some(panel) = &self.panel else {
            return LRESULT(0);
        };
        let hwnd = panel.surf.hwnd();
        let interactive = panel.interactive;
        let cs = self.panel_chrome_scale();
        let show_chrome = self.settings.overlay.panel.show_chrome;
        let rect = self.panel_rect;
        let now = self.now();
        match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_PAINT => {
                unsafe {
                    let _ = ValidateRect(Some(hwnd), None);
                }
                return LRESULT(0);
            }
            _ => {}
        }
        if !interactive {
            return LRESULT(0);
        }
        let policy = self.policy();
        if !policy.forward_pointer && !policy.show_handles {
            // Locked / ClickThrough: pointer is captured (or passes through) without engine input.
            return LRESULT(0);
        }
        let mods = mods_from_mouse_wparam(wparam);
        let access = GdiScreen;
        match msg {
            WM_LBUTTONDOWN => {
                let local = client_point_from_lparam(lparam.0);
                let zone = panel::hit_zone(local, (rect.w, rect.h), cs, show_chrome, true);
                match zone {
                    PanelZone::HeaderPin if policy.show_handles => {
                        let new_val = !self.settings.overlay.panel.pinned;
                        self.settings.overlay.panel.pinned = new_val;
                        let _ = self
                            .event_tx
                            .send(OverlayEvent::PanelPinnedChanged(new_val));
                        self.panel_dirty = true;
                        self.state_dirty = true;
                        self.force_flush = true;
                    }
                    PanelZone::HeaderHide if policy.show_handles => {
                        self.panel_visible = false;
                        self.sync_panel_window();
                        self.state_dirty = true;
                        self.force_flush = true;
                    }
                    PanelZone::Header => {
                        unsafe {
                            SetCapture(hwnd);
                        }
                        let start_cursor = current_cursor_pos();
                        if let Some(p) = &mut self.panel {
                            p.drag = Some(PanelDragState::Move {
                                start_cursor,
                                start_rect: rect,
                            });
                        }
                    }
                    z if z.is_resize() => {
                        unsafe {
                            SetCapture(hwnd);
                        }
                        let start_cursor = current_cursor_pos();
                        if let Some(p) = &mut self.panel {
                            p.drag = Some(PanelDragState::Resize {
                                zone: z,
                                start_cursor,
                                start_rect: rect,
                            });
                        }
                    }
                    PanelZone::Body if policy.forward_pointer => {
                        unsafe {
                            SetCapture(hwnd);
                        }
                        let screen = Point::new(rect.x + local.x, rect.y + local.y);
                        let ev = self.engine.pointer_down(
                            PointerButton::Left,
                            screen,
                            mods,
                            now,
                            &access,
                        );
                        if let Some(p) = &mut self.panel {
                            p.engine_button = Some(PointerButton::Left);
                        }
                        self.handle_engine_events(ev, now);
                        self.panel_dirty = true;
                        self.force_flush = true;
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(panel) = &mut self.panel {
                    if let Some(drag) = panel.drag.take() {
                        let _ = drag;
                        unsafe {
                            if GetCapture() == hwnd {
                                let _ = ReleaseCapture();
                            }
                        }
                        let _ = self.event_tx.send(OverlayEvent::PanelRectChanged {
                            x: self.panel_rect.x,
                            y: self.panel_rect.y,
                            width: self.panel_rect.w,
                            height: self.panel_rect.h,
                        });
                        self.panel_dirty = true;
                        self.state_dirty = true;
                        self.force_flush = true;
                        return LRESULT(0);
                    }
                    if panel.engine_button.take().is_some() {
                        let cursor = current_cursor_pos();
                        let ev =
                            self.engine
                                .pointer_up(PointerButton::Left, cursor, mods, now, &access);
                        unsafe {
                            if GetCapture() == hwnd {
                                let _ = ReleaseCapture();
                            }
                        }
                        self.handle_engine_events(ev, now);
                        self.panel_dirty = true;
                        self.force_flush = true;
                        return LRESULT(0);
                    }
                }
                LRESULT(0)
            }
            WM_MBUTTONDOWN => {
                if policy.forward_pointer {
                    unsafe {
                        SetCapture(hwnd);
                    }
                    let cursor = current_cursor_pos();
                    let ev =
                        self.engine
                            .pointer_down(PointerButton::Middle, cursor, mods, now, &access);
                    if let Some(p) = &mut self.panel {
                        p.engine_button = Some(PointerButton::Middle);
                    }
                    self.handle_engine_events(ev, now);
                    self.panel_dirty = true;
                }
                LRESULT(0)
            }
            WM_MBUTTONUP => {
                if let Some(p) = &mut self.panel {
                    if p.engine_button == Some(PointerButton::Middle) {
                        p.engine_button = None;
                        let cursor = current_cursor_pos();
                        let ev = self.engine.pointer_up(
                            PointerButton::Middle,
                            cursor,
                            mods,
                            now,
                            &access,
                        );
                        unsafe {
                            if GetCapture() == hwnd {
                                let _ = ReleaseCapture();
                            }
                        }
                        self.handle_engine_events(ev, now);
                        self.panel_dirty = true;
                    }
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                if policy.forward_pointer {
                    let local = client_point_from_lparam(lparam.0);
                    let screen = Point::new(rect.x + local.x, rect.y + local.y);
                    let ev =
                        self.engine
                            .pointer_down(PointerButton::Right, screen, mods, now, &access);
                    self.handle_engine_events(ev, now);
                    self.panel_dirty = true;
                    self.force_flush = true;
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                track_mouse_leave(hwnd);
                // Drag handling first (uses physical cursor so the moving window can't skew deltas).
                let drag_kind = self.panel.as_ref().and_then(|p| match &p.drag {
                    Some(PanelDragState::Move { .. }) => Some(true),
                    Some(PanelDragState::Resize { .. }) => Some(false),
                    None => None,
                });
                if let Some(is_move) = drag_kind {
                    let cursor = current_cursor_pos();
                    let drag = self.panel.as_ref().and_then(|p| p.drag.as_ref());
                    if let Some(drag) = drag {
                        match drag {
                            PanelDragState::Move {
                                start_cursor,
                                start_rect,
                            } => {
                                let dx = cursor.x - start_cursor.x;
                                let dy = cursor.y - start_cursor.y;
                                let new_rect =
                                    panel::drag_panel_rect(*start_rect, dx, dy, self.vscreen);
                                self.apply_panel_rect(new_rect);
                            }
                            PanelDragState::Resize {
                                zone,
                                start_cursor,
                                start_rect,
                            } => {
                                let dx = cursor.x - start_cursor.x;
                                let dy = cursor.y - start_cursor.y;
                                let proposed = panel::resize_rect(*start_rect, *zone, dx, dy, cs);
                                let constrained = panel::constrain_resized_rect(
                                    proposed,
                                    *zone,
                                    self.vscreen,
                                    cs,
                                );
                                self.apply_panel_rect(constrained);
                            }
                        }
                    }
                    let _ = is_move;
                    self.pump_frame();
                    return LRESULT(0);
                }
                let engine_button = self.panel.as_ref().and_then(|p| p.engine_button);
                if let Some(btn) = engine_button {
                    let cursor = current_cursor_pos();
                    let _ = self.engine.take_dirty();
                    let ev = self.engine.pointer_move(cursor, mods, now);
                    let drew = !ev.is_empty() || self.engine.take_dirty();
                    self.handle_engine_events(ev, now);
                    if drew {
                        self.panel_dirty = true;
                        self.pump_frame();
                    }
                    let _ = btn;
                    return LRESULT(0);
                }
                if !policy.forward_pointer {
                    return LRESULT(0);
                }
                let local = client_point_from_lparam(lparam.0);
                let zone = panel::hit_zone(
                    local,
                    (rect.w, rect.h),
                    cs,
                    show_chrome,
                    policy.show_handles,
                );
                let changed = self
                    .panel
                    .as_ref()
                    .map(|p| p.hover_zone != zone)
                    .unwrap_or(false);
                if changed {
                    if let Some(p) = &mut self.panel {
                        p.hover_zone = zone;
                    }
                    self.panel_dirty = true;
                }
                let screen = current_cursor_pos();
                let _ = self.engine.take_dirty();
                let ev = self.engine.pointer_move(screen, mods, now);
                let drew = !ev.is_empty() || self.engine.take_dirty();
                self.handle_engine_events(ev, now);
                if drew {
                    self.panel_dirty = true;
                }
                // Keep the correct cursor while not captured.
                if unsafe { GetCapture() } != hwnd {
                    set_panel_cursor(zone, Some(self.engine.cursor_at(screen)));
                }
                if changed || drew {
                    self.pump_frame();
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                if policy.forward_pointer {
                    let cursor = current_cursor_pos();
                    let delta = wheel_delta_from_wparam(wparam.0);
                    let ev = if msg == WM_MOUSEWHEEL {
                        self.engine
                            .pointer_wheel(cursor, delta, 0.0, mods_from_keys(wparam))
                    } else {
                        self.engine
                            .pointer_wheel(cursor, 0.0, delta, mods_from_keys(wparam))
                    };
                    if !ev.is_empty() {
                        self.handle_engine_events(ev, now);
                        self.panel_dirty = true;
                        self.pump_frame();
                    }
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if let Some(p) = &self.panel {
                    if let Some(drag) = &p.drag {
                        match drag {
                            PanelDragState::Move { .. } => window::apply_cursor(IDC_SIZEALL),
                            PanelDragState::Resize { zone, .. } => set_panel_cursor(*zone, None),
                        }
                        return LRESULT(1);
                    }
                }
                let cursor = current_cursor_pos();
                let local = Point::new(cursor.x - rect.x, cursor.y - rect.y);
                let zone = panel::hit_zone(
                    local,
                    (rect.w, rect.h),
                    cs,
                    show_chrome,
                    policy.show_handles,
                );
                if zone == PanelZone::Body {
                    set_cursor_hint(self.engine.cursor_at(cursor));
                } else {
                    set_panel_cursor(zone, Some(self.engine.cursor_at(cursor)));
                }
                LRESULT(1)
            }
            WM_MOUSELEAVE => {
                if let Some(p) = &mut self.panel {
                    if p.hover_zone != PanelZone::Body && p.drag.is_none() {
                        p.hover_zone = PanelZone::Body;
                        self.panel_dirty = true;
                    }
                }
                self.engine.pointer_leave();
                self.panel_dirty = true;
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if let Some(p) = &mut self.panel {
                    if p.drag.take().is_some() {
                        let _ = self.event_tx.send(OverlayEvent::PanelRectChanged {
                            x: self.panel_rect.x,
                            y: self.panel_rect.y,
                            width: self.panel_rect.w,
                            height: self.panel_rect.h,
                        });
                        self.panel_dirty = true;
                        self.state_dirty = true;
                    }
                    if p.engine_button.take().is_some() {
                        let ev = self.engine.pointer_cancel();
                        self.engine.set_pen_pressure(None);
                        self.handle_engine_events(ev, now);
                        self.panel_dirty = true;
                    }
                }
                LRESULT(0)
            }
            _ => LRESULT(0),
        }
    }

    fn apply_panel_rect(&mut self, rect: Rect) {
        let rect = clamp_rect_into(rect, self.vscreen);
        if (rect.x - self.panel_rect.x).abs() < 0.01
            && (rect.y - self.panel_rect.y).abs() < 0.01
            && (rect.w - self.panel_rect.w).abs() < 0.01
            && (rect.h - self.panel_rect.h).abs() < 0.01
        {
            return;
        }
        self.panel_rect = rect;
        self.engine.set_panel_rect(rect);
        if let Some(p) = &mut self.panel {
            if let Err(e) = p.surf.resize(
                rect.w.round().max(1.0) as u32,
                rect.h.round().max(1.0) as u32,
            ) {
                warn!(error = %e, "Could not resize the floating panel while moving it");
            } else {
                p.rect = rect;
            }
        }
        self.panel_dirty = true;
        self.state_dirty = true;
    }

    // -----------------------------------------------------------------------
    // Toolbar: input
    // -----------------------------------------------------------------------

    fn toolbar_local_point(&self, lparam: LPARAM) -> Point {
        let p = client_point_from_lparam(lparam.0);
        // Client area of the layered toolbar window matches window coordinates.
        Point::new(p.x, p.y)
    }

    fn on_toolbar_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if !self.active || !self.toolbar.visible || self.region_selecting() {
            return match msg {
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                _ => LRESULT(0),
            };
        }
        let hwnd = self.toolbar.surf.hwnd();
        let now = self.now();
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_PAINT => {
                unsafe {
                    let _ = ValidateRect(Some(hwnd), None);
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let cursor = self.toolbar_cursor_kind();
                window::apply_cursor(cursor);
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                track_mouse_leave(hwnd);
                let local = self.toolbar_local_point(lparam);
                // 1. Dragging the toolbar.
                if let Some(mut drag) = self.toolbar.dragging.take() {
                    let cursor = current_cursor_pos();
                    let dx = cursor.x - drag.start_cursor.x;
                    let dy = cursor.y - drag.start_cursor.y;
                    if dx.abs() > 0.01 || dy.abs() > 0.01 {
                        drag.moved = true;
                        // Work area follows the monitor under the proposed
                        // centre so the toolbar can be dragged across monitors.
                        let proposed = drag.start_origin.add(dx, dy);
                        let new_origin = clamp_toolbar_origin(
                            &self.monitors,
                            proposed,
                            self.toolbar_footprint(),
                        );
                        self.toolbar.panel_origin = new_origin;
                        self.rebuild_toolbar_layout(now);
                        self.toolbar_dirty = true;
                    }
                    self.toolbar.dragging = Some(drag);
                    self.pump_frame();
                    return LRESULT(0);
                }
                // 2. Dragging a toolbar slider.
                if let Some(kind) = self.toolbar.pressing_slider.clone() {
                    match kind {
                        ToolbarHit::SizeSlider => {
                            let size = self
                                .toolbar
                                .layout
                                .as_ref()
                                .and_then(|l| toolbar::slider_value_at(l, local));
                            if let Some(size) = size {
                                let ev = self.engine.set_size(size);
                                self.handle_engine_events(ev, now);
                                self.toolbar.pressed = Some(ToolbarHit::SizeSlider);
                                self.rebuild_toolbar_layout(now);
                                self.toolbar_dirty = true;
                                self.pump_frame();
                            }
                        }
                        ToolbarHit::BackdropSlider => {
                            let value = self
                                .toolbar
                                .layout
                                .as_ref()
                                .and_then(|l| toolbar::backdrop_value_at(l, local));
                            if let Some(value) = value {
                                self.toolbar.pressed = Some(ToolbarHit::BackdropSlider);
                                self.set_backdrop_intensity(value, now);
                            }
                        }
                        ToolbarHit::FontSizeSlider => {
                            let size = self
                                .toolbar
                                .layout
                                .as_ref()
                                .and_then(|l| toolbar::font_slider_value_at(l, local));
                            if let Some(size) = size {
                                let ev = self.engine.set_font_size(size);
                                self.handle_engine_events(ev, now);
                                self.toolbar.pressed = Some(ToolbarHit::FontSizeSlider);
                                self.rebuild_toolbar_layout(now);
                                self.toolbar_dirty = true;
                                self.pump_frame();
                            }
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                // 3. Hover tracking.
                let hit = self
                    .toolbar
                    .layout
                    .as_ref()
                    .and_then(|l| toolbar::hit_test(l, local));
                if hit != self.toolbar.hovered {
                    self.toolbar.hovered = hit.clone();
                    self.toolbar.hover_since = now;
                    self.toolbar.tooltip = None;
                    self.toolbar_dirty = true;
                    let cursor = toolbar_cursor_for(hit.as_ref());
                    window::apply_cursor(cursor);
                    self.pump_frame();
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if self.toolbar.dragging.is_none() && self.toolbar.pressing_slider.is_none() {
                    self.toolbar.hovered = None;
                    self.toolbar.tooltip = None;
                    self.toolbar_dirty = true;
                    self.pump_frame();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let local = self.toolbar_local_point(lparam);
                let hit = self
                    .toolbar
                    .layout
                    .as_ref()
                    .and_then(|l| toolbar::hit_test(l, local));
                self.toolbar.pressed = hit.clone();
                unsafe {
                    SetCapture(hwnd);
                }
                match &hit {
                    Some(ToolbarHit::SizeSlider) => {
                        self.toolbar.pressing_slider = Some(ToolbarHit::SizeSlider);
                        let size = self
                            .toolbar
                            .layout
                            .as_ref()
                            .and_then(|l| toolbar::slider_value_at(l, local));
                        if let Some(size) = size {
                            let ev = self.engine.set_size(size);
                            self.handle_engine_events(ev, now);
                            self.rebuild_toolbar_layout(now);
                        }
                        self.toolbar_dirty = true;
                        self.pump_frame();
                    }
                    Some(ToolbarHit::BackdropSlider) => {
                        self.toolbar.pressing_slider = Some(ToolbarHit::BackdropSlider);
                        let value = self
                            .toolbar
                            .layout
                            .as_ref()
                            .and_then(|l| toolbar::backdrop_value_at(l, local));
                        if let Some(value) = value {
                            self.set_backdrop_intensity(value, now);
                        }
                        self.toolbar_dirty = true;
                        self.pump_frame();
                    }
                    Some(ToolbarHit::FontSizeSlider) => {
                        self.toolbar.pressing_slider = Some(ToolbarHit::FontSizeSlider);
                        let size = self
                            .toolbar
                            .layout
                            .as_ref()
                            .and_then(|l| toolbar::font_slider_value_at(l, local));
                        if let Some(size) = size {
                            let ev = self.engine.set_font_size(size);
                            self.handle_engine_events(ev, now);
                            self.rebuild_toolbar_layout(now);
                        }
                        self.toolbar_dirty = true;
                        self.pump_frame();
                    }
                    Some(ToolbarHit::Grip) => {
                        let start_cursor = current_cursor_pos();
                        self.toolbar.dragging = Some(ToolbarDragState {
                            start_cursor,
                            start_origin: self.toolbar.panel_origin,
                            moved: false,
                        });
                    }
                    Some(ToolbarHit::PanelBackground) => {
                        // Only drag when clicking the panel's own background, not the flyout padding.
                        if self.toolbar.flyout.is_none()
                            && self
                                .toolbar
                                .layout
                                .as_ref()
                                .map(|l| l.panel.contains(local))
                                .unwrap_or(false)
                        {
                            let start_cursor = current_cursor_pos();
                            self.toolbar.dragging = Some(ToolbarDragState {
                                start_cursor,
                                start_origin: self.toolbar.panel_origin,
                                moved: false,
                            });
                        }
                    }
                    _ => {}
                }
                if !matches!(
                    hit,
                    Some(ToolbarHit::SizeSlider)
                        | Some(ToolbarHit::BackdropSlider)
                        | Some(ToolbarHit::FontSizeSlider)
                        | Some(ToolbarHit::Grip)
                        | Some(ToolbarHit::PanelBackground)
                ) {
                    if let Some(h) = &hit {
                        self.toolbar.pressed_flash = Some((h.clone(), now));
                    }
                }
                self.toolbar_dirty = true;
                self.pump_frame();
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let local = self.toolbar_local_point(lparam);
                unsafe {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                }
                if self.toolbar.pressing_slider.is_some() {
                    self.toolbar.pressing_slider = None;
                    self.toolbar.pressed = None;
                    self.toolbar_dirty = true;
                    self.state_dirty = true;
                    self.force_flush = true;
                    return LRESULT(0);
                }
                if let Some(drag) = self.toolbar.dragging.take() {
                    self.toolbar.pressed = None;
                    if drag.moved {
                        let pos = self.toolbar.panel_origin;
                        let _ = self
                            .event_tx
                            .send(OverlayEvent::ToolbarMoved { x: pos.x, y: pos.y });
                    }
                    self.toolbar_dirty = true;
                    self.force_flush = true;
                    return LRESULT(0);
                }
                let pressed = self.toolbar.pressed.take();
                let released_over = self
                    .toolbar
                    .layout
                    .as_ref()
                    .and_then(|l| toolbar::hit_test(l, local));
                if let (Some(p), Some(h)) = (pressed, released_over) {
                    if p == h && p != ToolbarHit::PanelBackground && p != ToolbarHit::Grip {
                        self.activate_toolbar_hit(p, now);
                    }
                }
                self.toolbar_dirty = true;
                self.force_flush = true;
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                if self.toolbar.flyout.is_some() {
                    self.toolbar.flyout = None;
                    self.toolbar.hovered = None;
                    self.toolbar.tooltip = None;
                    self.rebuild_toolbar_layout(now);
                    self.toolbar_dirty = true;
                    self.pump_frame();
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                if self.settings.mouse.scroll_moves_toolbar && self.toolbar.dragging.is_none() {
                    let delta = wheel_delta_from_wparam(wparam.0);
                    let step = 0.35;
                    let (dx, dy) = if msg == WM_MOUSEWHEEL {
                        (0.0, -delta * step)
                    } else {
                        (delta * step, 0.0)
                    };
                    let proposed = self.toolbar.panel_origin.add(dx, dy);
                    let new_origin =
                        clamp_toolbar_origin(&self.monitors, proposed, self.toolbar_footprint());
                    if (new_origin.x - self.toolbar.panel_origin.x).abs() > 0.01
                        || (new_origin.y - self.toolbar.panel_origin.y).abs() > 0.01
                    {
                        self.toolbar.panel_origin = new_origin;
                        self.rebuild_toolbar_layout(now);
                        self.toolbar_dirty = true;
                        let _ = self.event_tx.send(OverlayEvent::ToolbarMoved {
                            x: new_origin.x,
                            y: new_origin.y,
                        });
                        self.pump_frame();
                    }
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                self.toolbar.pressing_slider = None;
                if let Some(drag) = self.toolbar.dragging.take() {
                    if drag.moved {
                        let pos = self.toolbar.panel_origin;
                        let _ = self
                            .event_tx
                            .send(OverlayEvent::ToolbarMoved { x: pos.x, y: pos.y });
                    }
                }
                self.toolbar.pressed = None;
                self.toolbar_dirty = true;
                self.state_dirty = true;
                LRESULT(0)
            }
            WM_SIZE | WM_MOVE => LRESULT(0),
            _ => LRESULT(0),
        }
    }

    fn toolbar_cursor_kind(&self) -> PCWSTR {
        if self.toolbar.dragging.is_some() {
            return IDC_SIZEALL;
        }
        toolbar_cursor_for(self.toolbar.hovered.as_ref())
    }

    fn activate_toolbar_hit(&mut self, hit: ToolbarHit, now: f64) {
        self.toolbar.tooltip = None;
        match hit {
            ToolbarHit::DrawGroup => {
                self.toggle_toolbar_flyout(FlyoutKind::Draw, now);
            }
            ToolbarHit::ShapesGroup => {
                self.toggle_toolbar_flyout(FlyoutKind::Shapes, now);
            }
            ToolbarHit::ExtraGroup => {
                self.toggle_toolbar_flyout(FlyoutKind::Extra, now);
            }
            ToolbarHit::ActionsGroup => {
                self.toggle_toolbar_flyout(FlyoutKind::Actions, now);
            }
            ToolbarHit::Quick(action) => {
                self.perform_quick_action(action, now);
            }
            ToolbarHit::ColorSwatch => {
                self.toggle_toolbar_flyout(FlyoutKind::Palette, now);
            }
            ToolbarHit::FlyoutTool(tool) => {
                self.toolbar.flyout = None;
                self.toolbar.hovered = None;
                let ev = self.engine.set_tool(tool);
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::PaletteColor(hex) => {
                self.toolbar.flyout = None;
                self.toolbar.hovered = None;
                if let Some(rgb) = parse_hex_color(&hex) {
                    let ev = self.engine.set_color(rgb);
                    self.handle_engine_events(ev, now);
                }
            }
            ToolbarHit::RecentColor(i) => {
                let hex = self.engine.params.recent_colors.get(i).cloned();
                if let Some(hex) = hex {
                    if let Some(rgb) = parse_hex_color(&hex) {
                        let ev = self.engine.set_color(rgb);
                        self.handle_engine_events(ev, now);
                    }
                }
            }
            ToolbarHit::Select => {
                self.close_flyout_quiet();
                let ev = self.engine.set_tool(ToolKind::Select);
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Eraser => {
                self.close_flyout_quiet();
                let ev = self.engine.set_tool(ToolKind::Eraser);
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Text => {
                self.close_flyout_quiet();
                let ev = self.engine.set_tool(ToolKind::Text);
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Sticky => {
                self.close_flyout_quiet();
                let ev = self.engine.set_tool(ToolKind::StickyNote);
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Marker => {
                self.close_flyout_quiet();
                let ev = self.engine.set_tool(ToolKind::NumberedMarker);
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Laser => {
                self.close_flyout_quiet();
                let ev = self.engine.set_tool(ToolKind::Laser);
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Fill => {
                self.close_flyout_quiet();
                let new_val = !self.engine.params.fill_enabled;
                let ev = self.engine.set_fill_enabled(new_val);
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Grid => {
                self.close_flyout_quiet();
                let ev = self.engine.toggle_grid();
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Undo => {
                self.close_flyout_quiet();
                let ev = self.engine.undo();
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Redo => {
                self.close_flyout_quiet();
                let ev = self.engine.redo();
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Clear => {
                self.close_flyout_quiet();
                let ev = self.engine.clear_all();
                self.handle_engine_events(ev, now);
            }
            ToolbarHit::Export => {
                self.close_flyout_quiet();
                let _ = self.event_tx.send(OverlayEvent::QuickExportRequested);
            }
            ToolbarHit::Hide => {
                self.close_flyout_quiet();
                self.toolbar.visible = false;
                self.on_toolbar_visibility_changed();
                self.state_dirty = true;
            }
            ToolbarHit::Grip
            | ToolbarHit::SizeSlider
            | ToolbarHit::BackdropSlider
            | ToolbarHit::FontSizeSlider
            | ToolbarHit::PanelBackground => {}
        }
        self.rebuild_toolbar_layout(now);
        self.toolbar_dirty = true;
        self.scene_dirty = true;
        self.panel_dirty = true;
        self.state_dirty = true;
        self.force_flush = true;
    }

    /// 1.2.0: one-click quick actions of the Actions flyout / toolbar font
    /// controls. Engine-side actions persist through `ParamsChanged` ->
    /// `ToolParams::apply_to_settings`; settings that do not live in the engine
    /// (toolbar orientation, backdrop mode, session/canvas requests) are sent
    /// to the app controller as dedicated events.
    fn perform_quick_action(&mut self, action: QuickAction, now: f64) {
        let font_step = |size: f32| -> f32 {
            if size < 16.0 {
                1.0
            } else if size < 40.0 {
                2.0
            } else if size < 96.0 {
                8.0
            } else {
                20.0
            }
        };
        let ev = match action {
            QuickAction::FontDown => {
                let step = font_step(self.engine.params.font_size);
                self.engine.adjust_font_size(-step)
            }
            QuickAction::FontUp => {
                let step = font_step(self.engine.params.font_size);
                self.engine.adjust_font_size(step)
            }
            QuickAction::FontDefault => self
                .engine
                .set_font_size(crate::drawing::engine::DEFAULT_FONT_SIZE),
            QuickAction::Bold => self.engine.toggle_font_bold(),
            QuickAction::AlignLeft => self.engine.set_text_align(TextAlign::Left),
            QuickAction::AlignCenter => self.engine.set_text_align(TextAlign::Center),
            QuickAction::AlignRight => self.engine.set_text_align(TextAlign::Right),
            QuickAction::PenPressure => self.engine.toggle_pen_pressure(),
            QuickAction::AutoShape => self.engine.toggle_auto_shape(),
            QuickAction::SnapGrid => self.engine.toggle_snap_to_grid(),
            QuickAction::SmoothLess => self.engine.adjust_smoothing(-0.05),
            QuickAction::SmoothMore => self.engine.adjust_smoothing(0.05),
            QuickAction::SelectAll => self.engine.select_all(),
            QuickAction::Duplicate => self.engine.duplicate_selection(),
            QuickAction::Delete => self.engine.delete_selection(),
            QuickAction::BringToFront => self
                .engine
                .apply_selection_action(SelectionAction::BringToFront),
            QuickAction::SendToBack => self
                .engine
                .apply_selection_action(SelectionAction::SendToBack),
            QuickAction::Copy => self.engine.copy_selection(),
            QuickAction::Paste => self.engine.paste_clipboard(),
            QuickAction::ZoomIn => {
                let center = self.zoom_center();
                let mut ev = self.engine.zoom_at(center, 1.25);
                ev.push(EngineEvent::Toast(self.zoom_toast()));
                ev
            }
            QuickAction::ZoomOut => {
                let center = self.zoom_center();
                let mut ev = self.engine.zoom_at(center, 0.8);
                ev.push(EngineEvent::Toast(self.zoom_toast()));
                ev
            }
            QuickAction::ResetView => self.engine.reset_view(),
            QuickAction::ToggleOrientation => {
                let next = match self.settings.appearance.toolbar_orientation {
                    ToolbarOrientation::Horizontal => ToolbarOrientation::Vertical,
                    ToolbarOrientation::Vertical => ToolbarOrientation::Horizontal,
                };
                self.settings.appearance.toolbar_orientation = next;
                // Keep the toolbar on-screen for the new orientation.
                self.toolbar.auto_center_pending = true;
                self.toolbar.layout_stale = true;
                let _ = self
                    .event_tx
                    .send(OverlayEvent::ToolbarOrientationChanged(next));
                Vec::new()
            }
            QuickAction::CycleBackdrop => {
                let next = match self.settings.overlay.backdrop {
                    BackdropMode::Transparent => BackdropMode::Dim,
                    BackdropMode::Dim => BackdropMode::Paper,
                    BackdropMode::Paper => BackdropMode::Custom,
                    BackdropMode::Custom => BackdropMode::Transparent,
                };
                self.settings.overlay.backdrop = next;
                self.scene_dirty = true;
                self.panel_dirty = true;
                let _ = self.event_tx.send(OverlayEvent::BackdropModeChanged(next));
                Vec::new()
            }
            QuickAction::SaveSession => {
                let _ = self.event_tx.send(OverlayEvent::SaveSessionRequested);
                Vec::new()
            }
            QuickAction::CopyCanvas => {
                let _ = self.event_tx.send(OverlayEvent::CopyCanvasRequested);
                Vec::new()
            }
        };
        if !ev.is_empty() {
            self.handle_engine_events(ev, now);
        }
    }

    fn close_flyout_quiet(&mut self) {
        if self.toolbar.flyout.take().is_some() {
            self.toolbar.hovered = None;
            self.toolbar.tooltip = None;
        }
    }

    fn toggle_toolbar_flyout(&mut self, kind: FlyoutKind, now: f64) {
        if self.toolbar.flyout == Some(kind) {
            self.toolbar.flyout = None;
        } else {
            self.toolbar.flyout = Some(kind);
        }
        self.toolbar.hovered = None;
        self.toolbar.tooltip = None;
        self.toolbar.pressed = None;
        self.rebuild_toolbar_layout(now);
        self.toolbar_dirty = true;
    }

    // -----------------------------------------------------------------------
    // Toolbar: layout helpers
    // -----------------------------------------------------------------------

    fn toolbar_footprint(&self) -> (f32, f32) {
        let s = self.toolbar_scale();
        let (lw, lh) = match self.settings.appearance.toolbar_orientation {
            ToolbarOrientation::Horizontal => (616.0, 94.0),
            ToolbarOrientation::Vertical => (92.0, 408.0),
        };
        (
            (lw + toolbar::MARGIN * 2.0) * s,
            (lh + toolbar::MARGIN * 2.0) * s,
        )
    }

    fn toolbar_scale(&self) -> f32 {
        let m = monitor_at(&self.monitors, self.toolbar.panel_origin)
            .map(|m| m.scale)
            .unwrap_or(1.0);
        (m * self.settings.appearance.ui_scale).clamp(0.6, 2.2)
    }

    fn toolbar_work_area(&self, origin: Point) -> Rect {
        monitor_at(&self.monitors, origin)
            .map(|m| m.work)
            .unwrap_or(self.vscreen)
    }

    fn make_layout_input(
        &self,
        flyout: Option<FlyoutKind>,
        placement: FlyoutPlacement,
    ) -> LayoutInput<'_> {
        let s = self.toolbar_scale();
        let params = &self.engine.params;
        let c = self.engine.active_canvas();
        LayoutInput {
            orientation: self.settings.appearance.toolbar_orientation,
            scale: s,
            icon_scale: self.settings.appearance.icon_scale,
            radius: self.settings.appearance.radius,
            tool: params.tool,
            color: params.color,
            size: params.size,
            backdrop_intensity: self.settings.overlay.backdrop_intensity,
            fill_enabled: params.fill_enabled,
            grid_enabled: params.grid_enabled,
            can_undo: c.history.can_undo(),
            can_redo: c.history.can_redo(),
            recent_colors: &params.recent_colors,
            last_draw: self.toolbar.last_draw,
            last_shape: self.toolbar.last_shape,
            last_extra: self.toolbar.last_extra,
            flyout,
            placement,
            font_size: params.font_size,
            font_bold: params.font_bold,
            text_align: params.text_align,
            pen_pressure: params.pen_pressure_enabled,
            auto_shape: params.auto_shape_enabled,
            snap_to_grid: params.snap_to_grid,
            show_actions: self.settings.appearance.toolbar_show_actions,
            show_font_controls: self.settings.appearance.toolbar_show_font_controls,
        }
    }

    /// Live backdrop strength from the toolbar slider: repaint immediately and
    /// let the controller persist the new value.
    fn set_backdrop_intensity(&mut self, value: f32, now: f64) {
        let v = value.clamp(0.0, 1.0);
        self.settings.overlay.backdrop_intensity = v;
        self.scene_dirty = true;
        self.toolbar_dirty = true;
        self.rebuild_toolbar_layout(now);
        if self.toolbar.pressing_slider == Some(ToolbarHit::BackdropSlider) {
            // Persist only the final value once the drag ends.
            self.pending_backdrop = Some(v);
        } else {
            let _ = self
                .event_tx
                .send(OverlayEvent::BackdropChanged { intensity: v });
        }
    }

    fn rebuild_toolbar_layout(&mut self, _now: f64) {
        if !self.toolbar.visible || !self.active || self.region_selecting() {
            return;
        }
        let orientation = self.settings.appearance.toolbar_orientation;
        let s = self.toolbar_scale();
        // First pass: measure the panel without a flyout.
        let base = toolbar::layout(&self.make_layout_input(None, FlyoutPlacement::Below));
        let panel_px = (base.panel.w, base.panel.h);
        // Auto-position: horizontally centred near the top of the primary work area.
        if self.toolbar.auto_center_pending {
            // Centre the visible panel itself (the window has transparent margins).
            let work = super::monitor::primary_monitor(&self.monitors)
                .map(|m| m.work)
                .unwrap_or(self.vscreen);
            let panel_w = base.panel.w;
            let panel_h = base.panel.h;
            let x = work.x + (work.w - panel_w) * 0.5;
            let y = work.y + 12.0 * s;
            self.toolbar.panel_origin = Point::new(
                x.clamp(work.x, (work.right() - panel_w).max(work.x)),
                y.clamp(work.y, (work.bottom() - panel_h).max(work.y)),
            );
            self.toolbar.auto_center_pending = false;
        }
        // Clamp the panel inside the work area of the monitor under its centre.
        let fp = self.toolbar_footprint();
        self.toolbar.panel_origin =
            clamp_toolbar_origin(&self.monitors, self.toolbar.panel_origin, fp);
        let work = self.toolbar_work_area(self.toolbar.panel_origin.add(fp.0 * 0.5, fp.1 * 0.5));
        let placement = match self.toolbar.flyout {
            Some(kind) => toolbar::preferred_placement(
                orientation,
                self.toolbar.panel_origin,
                panel_px,
                kind.logical_size(),
                s,
                work,
            ),
            None => FlyoutPlacement::Below,
        };
        let layout = toolbar::layout(&self.make_layout_input(self.toolbar.flyout, placement));
        self.toolbar.placement = placement;
        let (w, h) = layout.window_size;
        if let Err(e) = self.toolbar.surf.resize(w, h) {
            warn!(error = %e, "Could not resize the toolbar surface; keeping the previous layout");
            return;
        }
        self.toolbar.window_origin = Point::new(
            self.toolbar.panel_origin.x - layout.panel_offset.x,
            self.toolbar.panel_origin.y - layout.panel_offset.y,
        );
        self.toolbar.layout = Some(layout);
        self.toolbar.layout_stale = false;
    }

    // -----------------------------------------------------------------------
    // Timers & frame scheduling
    // -----------------------------------------------------------------------

    fn track_poll_interval_ms(&self) -> f64 {
        let configured = self
            .settings
            .advanced
            .window_tracking_interval_ms
            .clamp(16, 250) as f64;
        if self.win_event_hooks.is_empty() {
            configured
        } else {
            // WinEvent hooks deliver moves/minimize/destroy immediately; the
            // deadline timer is only a slow reconciliation fallback.
            configured.max(200.0)
        }
    }

    fn sync_timers(&mut self) {
        // Target window tracking: event-driven via SetWinEventHook with a slow
        // fallback poll; no SetTimer/KillTimer churn.
        let need_track = self.active
            && self.settings.overlay.display_mode == DisplayMode::TargetWindow
            && !self.region_selecting();
        self.sync_target_watch(need_track);
        if need_track {
            if self.track_deadline_ms.is_none() {
                let now = self.now();
                self.track_deadline_ms = Some(now + self.track_poll_interval_ms());
            }
        } else {
            self.track_deadline_ms = None;
        }
    }

    fn sync_target_watch(&mut self, need: bool) {
        let target = if need {
            self.settings
                .overlay
                .target
                .as_ref()
                .map(|t| t.hwnd)
                .unwrap_or(0)
        } else {
            0
        };
        if self.target_watch_hwnd == target && (target == 0 || !self.win_event_hooks.is_empty()) {
            return;
        }
        self.uninstall_target_watch();
        self.target_watch_hwnd = target;
        if target == 0 {
            return;
        }
        TARGET_EVENT_SINK.with(|cell| {
            cell.set((self.dispatcher.0 as isize, self.nonce, target as isize));
        });
        unsafe {
            for (min_event, max_event) in [
                (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
                (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
                (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            ] {
                let hook = SetWinEventHook(
                    min_event,
                    max_event,
                    std::ptr::null_mut(),
                    Some(target_win_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );
                if !hook.is_null() {
                    self.win_event_hooks.push(hook as isize);
                }
            }
        }
        debug!(
            target = target,
            hooks = self.win_event_hooks.len(),
            "Installed target window WinEvent hooks"
        );
    }

    fn uninstall_target_watch(&mut self) {
        for raw in self.win_event_hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(raw as *mut c_void);
            }
        }
        TARGET_EVENT_SINK.with(|cell| cell.set((0, 0, 0)));
    }

    fn on_target_window_event(&mut self) {
        if !self.active
            || self.settings.overlay.display_mode != DisplayMode::TargetWindow
            || self.region_selecting()
        {
            return;
        }
        self.on_track_timer();
        if self.active
            && self.settings.overlay.display_mode == DisplayMode::TargetWindow
            && !self.region_selecting()
        {
            let now = self.now();
            self.track_deadline_ms = Some(now + self.track_poll_interval_ms());
        }
    }

    /// Service all due deadlines and compute how long the message loop can
    /// sleep before the next one. Runs on the runtime thread, outside WndProc.
    fn pre_wait_ms(&mut self) -> u32 {
        self.service_deadlines();
        if self.shutting_down {
            return 0;
        }
        let now = self.now();
        let mut due: Option<f64> = None;
        for item in [
            self.frame_deadline_ms,
            self.track_deadline_ms,
            self.idle_release_deadline_ms,
            self.prewarm_deadline_ms,
            Some(self.next_memory_check_ms).filter(|d| d.is_finite()),
        ]
        .into_iter()
        .flatten()
        {
            due = Some(match due {
                Some(current) => current.min(item),
                None => item,
            });
        }
        match due {
            Some(d) => {
                let delta = d - now;
                if delta <= 0.0 {
                    1
                } else {
                    (delta.ceil() as u32).clamp(1, 60_000)
                }
            }
            // No deadlines at all: block until a message arrives.
            None => 0xFFFF_FFFF,
        }
    }

    fn service_deadlines(&mut self) {
        // Bound the work per pass so a clock jump can never trap the loop.
        let now = self.now();
        if self.track_deadline_ms.is_some_and(|d| now >= d) {
            self.track_deadline_ms = None;
            self.on_track_timer();
            if self.active
                && self.settings.overlay.display_mode == DisplayMode::TargetWindow
                && !self.region_selecting()
            {
                self.track_deadline_ms = Some(self.now() + self.track_poll_interval_ms());
            }
        }
        if self.frame_deadline_ms.is_some_and(|d| now >= d) {
            self.frame_deadline_ms = None;
            self.on_frame_timer();
        }
        if self.idle_release_deadline_ms.is_some_and(|d| now >= d) {
            self.idle_release_deadline_ms = None;
            self.release_idle_buffers();
        }
        if self.prewarm_deadline_ms.is_some_and(|d| now >= d) {
            self.prewarm_deadline_ms = None;
            window::clear_prewarmed();
        }
        if self.next_memory_check_ms.is_finite() && now >= self.next_memory_check_ms {
            self.check_memory_pressure(now);
        }
    }

    /// Release warm full-screen surface backings and the committed scene cache
    /// once the overlay has been inactive for the idle window (or immediately
    /// under memory pressure). The next activation restores them lazily.
    fn release_idle_buffers(&mut self) {
        if self.active {
            return;
        }
        let mut released_pixels = 0u64;
        for s in &mut self.scene_surfaces {
            if !s.surf.is_released() {
                let (w, h) = s.surf.size();
                released_pixels =
                    released_pixels.saturating_add(u64::from(w).saturating_mul(u64::from(h)));
                s.surf.release_backing();
            }
        }
        self.engine.drop_scene_cache();
        window::clear_prewarmed();
        self.prewarm_deadline_ms = None;
        self.idle_release_deadline_ms = None;
        if released_pixels > 0 {
            info!(
                released_pixels,
                "Released idle warm overlay buffers to bound memory use"
            );
        }
    }

    fn check_memory_pressure(&mut self, now: f64) {
        let status = memory::memory_status();
        self.next_memory_check_ms = if self.active {
            now + MEMORY_CHECK_INTERVAL_MS
        } else {
            f64::INFINITY
        };
        if status.should_trim() {
            if self.active {
                self.engine.trim_caches();
                debug!(
                    load = status.load_percent,
                    avail_mb = status.available_mb(),
                    ws_mb = status.working_set_bytes / (1024 * 1024),
                    "Memory pressure: trimmed derived render/text/path caches"
                );
            } else {
                self.release_idle_buffers();
            }
        }
    }

    fn on_track_timer(&mut self) {
        if !self.active
            || self.settings.overlay.display_mode != DisplayMode::TargetWindow
            || self.region_selecting()
        {
            return;
        }
        let now = self.now();
        let Some(target) = self.settings.overlay.target.clone() else {
            self.deactivate(now);
            return;
        };
        let st = win::query_target_window(target.hwnd);
        if !st.valid || !win::target_process_matches(target.hwnd, &target.process) {
            let title = if target.title.is_empty() {
                "Target window".to_string()
            } else {
                format!("\"{}\"", target.title)
            };
            let _ = self.event_tx.send(OverlayEvent::Toast(format!(
                "{title} was closed. Pick another window in Overlay settings."
            )));
            self.deactivate(now);
            self.force_flush = true;
            return;
        }
        if !st.visible || st.rect.is_none() {
            // Target minimised/hidden/cloaked: hide the overlay surfaces and
            // remember that they are not visible until the target returns.
            self.hide_scene_for_hidden_target(now);
            return;
        }
        let Some(rect) = st.rect else { return };
        let changed = self.scene_surfaces.len() != 1
            || self
                .scene_surfaces
                .first()
                .map(|s| {
                    (s.rect.x - rect.x).abs() > 0.5
                        || (s.rect.y - rect.y).abs() > 0.5
                        || (s.rect.w - rect.w).abs() > 0.5
                        || (s.rect.h - rect.h).abs() > 0.5
                })
                .unwrap_or(true);
        let hidden = !self.target_visible
            || self
                .scene_surfaces
                .iter()
                .any(|s| !s.visible || !s.surf.is_shown() || s.surf.is_released());
        if changed {
            self.sync_scene_surfaces();
            self.scene_dirty = true;
            self.state_dirty = true;
            self.pump_frame();
        } else if hidden {
            // Target restored at the same rect: show surfaces again and
            // repaint (sync_surface_styles re-allocates released buffers).
            self.sync_surface_styles();
            self.target_visible = self.scene_surfaces.iter().any(|s| s.visible);
            self.scene_dirty = true;
            self.state_dirty = true;
            self.force_flush = true;
        }
    }

    /// Called by the WndProc panic handler: keep the dirty flags and arm a
    /// backoff retry so a transient panic cannot freeze the overlay forever.
    fn schedule_panic_retry(&mut self) {
        self.scene_dirty = true;
        self.panel_dirty = true;
        self.toolbar_dirty = true;
        self.region_dirty = self.region_selecting();
        self.state_dirty = true;
        self.engine.mark_dirty();
        let backoff = next_panic_backoff(self.panic_backoff_ms);
        self.panic_backoff_ms = backoff;
        let now = self.now();
        self.schedule_timer_at(now + backoff);
    }

    fn on_frame_timer(&mut self) {
        let now = self.now();
        // Retry a failed scene surface resize/create with backoff.
        if self.scene_retry_pending
            && self.active
            && !self.region_selecting()
            && now >= self.next_scene_retry_ms
        {
            self.sync_scene_surfaces();
            self.scene_dirty = true;
        }
        if self.active {
            // Animation frames (laser trail fade, stroke → shape morph) are
            // driven by this timer: mark the surface showing the active canvas
            // dirty so the frame is actually re-rendered. `laser_point_count`
            // covers the final cleanup frame after the last point has expired
            // (has_animation() is already false then, but the faded trail must
            // still be erased from the overlay).
            let needs_animation_frame = animation_redraw_needed(
                self.engine.has_animation(now),
                self.engine.laser_point_count(),
            );
            if needs_animation_frame && !self.region_selecting() {
                match self.engine.active {
                    CanvasKind::Panel => {
                        if self.panel.as_ref().is_some_and(|p| p.visible) {
                            self.panel_dirty = true;
                        }
                    }
                    CanvasKind::Desktop => self.scene_dirty = true,
                }
            }
            // Auto-shape: while the pointer is held still the stroke turns into a
            // clean shape preview even without any further mouse event.
            if let Some(canvas) = self.engine.auto_shape_tick(now) {
                match canvas {
                    CanvasKind::Panel => self.panel_dirty = true,
                    CanvasKind::Desktop => self.scene_dirty = true,
                }
            }
        }
        if self.active && self.engine.is_text_editing() && now >= self.next_blink_ms {
            self.caret_blink_on = !self.caret_blink_on;
            self.next_blink_ms = now + CARET_BLINK_MS;
            self.scene_dirty = true;
            self.panel_dirty = true;
        }
        // Tooltip delay elapsed?
        if self.active && self.toolbar.visible && self.toolbar.tooltip.is_none() {
            if let Some(hit) = self.toolbar.hovered.clone() {
                if now - self.toolbar.hover_since >= TOOLTIP_DELAY_MS
                    && hit != ToolbarHit::PanelBackground
                {
                    if let Some(layout) = &self.toolbar.layout {
                        let tip = if hit == ToolbarHit::FontSizeSlider {
                            Some(format!(
                                "Font size · {:.0} px",
                                self.engine.params.font_size
                            ))
                        } else {
                            toolbar::tooltip_for(layout, &hit, self.engine.params.size)
                        };
                        if tip.is_some() {
                            self.toolbar.tooltip = tip;
                            self.toolbar_dirty = true;
                        }
                    }
                }
            }
        }
        // Expire press flash (its render life is also PRESS_FLASH_MS).
        if let Some((_, t)) = &self.toolbar.pressed_flash {
            if now - *t >= PRESS_FLASH_MS {
                self.toolbar.pressed_flash = None;
                self.toolbar_dirty = true;
            }
        }
        self.flush_now();
    }

    fn pump_frame(&mut self) {
        let now = self.now();
        let profile = self.performance_profile();
        let base_interval = 1000.0 / profile.fps.max(1.0);
        let mut min_interval = base_interval;
        let visual_dirty =
            self.scene_dirty || self.panel_dirty || self.toolbar_dirty || self.region_dirty;
        // During continuous drags full state snapshots are coalesced. Do not
        // treat the still-dirty state as a visual frame to render immediately.
        if !visual_dirty && self.state_dirty && self.continuous_drag_active() && !self.force_flush {
            let due = self.last_state_emit_ms + DRAG_STATE_EMIT_INTERVAL_MS;
            if now < due {
                self.schedule_timer_at(due);
                return;
            }
        }
        let has_dirty = visual_dirty || self.state_dirty;
        // Balanced adaptive quality coalesces purely cosmetic animation frames
        // (laser fade / auto-shape hold ticks) to half cadence instead of
        // accumulating lag. Energy saver already runs at its 30 fps cap and
        // maximum performance never drops frames.
        let cosmetic_only = profile.coalesces_cosmetic(self.adaptive_reduced)
            && !self.state_dirty
            && !self.region_dirty
            && !self.panel_dirty
            && !self.toolbar_dirty
            && self.engine.has_animation(now);
        if cosmetic_only {
            min_interval *= 2.0;
            if has_dirty
                && now - self.last_present_ms >= base_interval
                && now - self.last_skip_count_ms >= base_interval
            {
                self.perf.record_skipped_frame();
                self.last_skip_count_ms = now;
            }
        }
        if has_dirty {
            if now - self.last_present_ms >= min_interval {
                // Due now: serviced by the dispatcher after the input batch.
                self.schedule_timer_at(now);
            } else {
                self.schedule_timer_at(self.last_present_ms + min_interval);
            }
        } else {
            self.schedule_animation_timer(now);
        }
    }

    fn pump_region(&mut self, now: f64) {
        // Region selection is lightweight; throttle to ~60 fps.
        if now - self.last_present_ms >= 15.0 {
            self.flush_now();
        } else {
            self.schedule_timer_at(self.last_present_ms + 15.0);
        }
    }

    fn next_animation_due(&self, now: f64) -> Option<f64> {
        let mut due: Option<f64> = None;
        let mut consider = |t: f64| {
            due = Some(match due {
                Some(d) => d.min(t),
                None => t,
            });
        };
        if self.active && !self.region_selecting() {
            if self.engine.is_text_editing() {
                consider(self.next_blink_ms);
            }
            if self.engine.has_animation(now) {
                consider(now + 1000.0 / self.effective_target_fps());
            }
            // Smart shape recognition needs ticks while the pointer is held
            // still on a live freehand stroke and while the stroke → shape
            // morph animation is running (not after the preview is final).
            if self.engine.wants_auto_shape_tick()
                && self.engine.params.auto_shape_enabled
                && self.engine.params.auto_shape_hold_ms > 0
            {
                consider(now + 1000.0 / self.effective_target_fps());
            }
            if let Some(due) = tooltip_due_ms(
                self.toolbar.visible,
                self.toolbar.tooltip.is_some(),
                self.toolbar.hovered.as_ref(),
                self.toolbar.hover_since,
                now,
            ) {
                consider(due);
            }
            // Press-flash expiry is independent of text editing.
            if let Some((_, t)) = &self.toolbar.pressed_flash {
                let end = t + PRESS_FLASH_MS;
                if end > now {
                    consider(end);
                }
            }
            if self.scene_retry_pending {
                consider(self.next_scene_retry_ms.max(now + 1.0));
            }
        }
        due
    }

    fn schedule_animation_timer(&mut self, now: f64) {
        if let Some(due) = self.next_animation_due(now) {
            self.schedule_timer_at(due);
        } else {
            self.kill_frame_timer();
        }
    }

    fn schedule_timer_at(&mut self, due_ms: f64) {
        // Deadline only — the message loop turns this into a
        // MsgWaitForMultipleObjectsEx timeout; no Win32 timer is created,
        // reset or destroyed per frame.
        self.frame_deadline_ms = Some(match self.frame_deadline_ms {
            Some(existing) => existing.min(due_ms),
            None => due_ms,
        });
    }

    fn kill_frame_timer(&mut self) {
        self.frame_deadline_ms = None;
    }

    /// Render everything that is dirty, present windows, emit state and arm
    /// the next timer for animations. Wrapped in `catch_unwind` so a panic in a
    /// rasteriser (e.g. a tiny-skia debug assertion on a degenerate path) skips
    /// the frame instead of unwinding through the Win32 window procedure and
    /// terminating the whole application.
    fn flush_now(&mut self) {
        let force_flush = std::mem::take(&mut self.force_flush);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.flush_now_inner(force_flush)
        }));
        if let Err(payload) = result {
            let msg = panic_message(&*payload);
            error!(error = %msg, "Frame rendering panicked; the frame was skipped and a retry is scheduled");
            // Keep the dirty flags and re-arm a backoff timer so the frame is
            // retried instead of leaving a frozen/stale overlay.
            self.schedule_panic_retry();
        }
    }

    fn flush_now_inner(&mut self, force_flush: bool) {
        let frame_start = Instant::now();
        let now = self.now();
        self.frame_deadline_ms = None;
        let profile = self.performance_profile();
        let mode = profile.mode;
        // Adaptive quality: compare the last frame's work time with the target
        // interval and trim cosmetic work/supersampling when frames run long.
        if !profile.adaptive_governor && self.adaptive_reduced {
            self.adaptive_reduced = false;
            self.adaptive_heavy_frames = 0;
        }
        if profile.adaptive_governor
            && self.adaptive_reduced
            && now >= self.adaptive_cooldown_until_ms
        {
            self.adaptive_reduced = false;
            self.adaptive_heavy_frames = 0;
            debug!("Adaptive quality restored full effects");
        }
        self.engine.set_performance_mode(mode);
        self.engine
            .set_reduce_effects(profile.effects_reduced(self.adaptive_reduced));
        // Retry any deferred UI events first (non-blocking).
        self.event_tx.flush_pending();
        // Clear dirty flags of sources that cannot be drawn right now: an
        // inactive/hidden source must never keep the frame timer alive.
        let region_draw = self.region_selecting();
        if self.region_dirty && !region_draw {
            self.region_dirty = false;
        }
        let scene_draw = self.active
            && !region_draw
            && self.settings.overlay.display_mode != DisplayMode::FloatingPanel;
        if self.scene_dirty && !scene_draw {
            self.scene_dirty = false;
        }
        let panel_draw = self.panel.as_ref().is_some_and(|p| p.visible) && !region_draw;
        if self.panel_dirty && !panel_draw {
            self.panel_dirty = false;
        }
        let toolbar_should_draw =
            self.active && self.toolbar.visible && !region_draw && self.policy().toolbar_visible;
        if self.toolbar_dirty && !toolbar_should_draw {
            self.toolbar_dirty = false;
        }

        let mut presented = false;
        if self.region_dirty {
            presented |= self.render_region_frames(now);
            self.region_dirty = false;
        }
        if self.scene_dirty {
            presented |= self.render_scene_surfaces(now);
            self.scene_dirty = false;
        }
        if self.panel_dirty {
            presented |= self.render_panel_frame(now);
            self.panel_dirty = false;
        }
        if self.toolbar_dirty {
            if self.toolbar.layout.is_none() || self.toolbar.layout_stale {
                self.rebuild_toolbar_layout(now);
            }
            if self.toolbar.layout.is_some() {
                presented |= self.render_toolbar_frame(now);
            }
            self.toolbar_dirty = false;
        }

        // Emit state (full snapshot). During continuous drags/slider moves this
        // is coalesced to ~12 Hz with a final emission at gesture end.
        let dragging = self.continuous_drag_active();
        let emit_state = self.state_dirty
            && (!dragging
                || force_flush
                || now - self.last_state_emit_ms >= DRAG_STATE_EMIT_INTERVAL_MS);
        if emit_state {
            self.state_dirty = false;
            // Send only real changes: identical snapshots are skipped instead
            // of re-serialising/re-sending the full runtime state; parameter
            // and backdrop updates travel via compact dedicated events.
            let state = self.build_state();
            let unchanged = self
                .last_sent_state
                .as_deref()
                .is_some_and(|prev| *prev == state);
            if !unchanged {
                let boxed = Box::new(state);
                self.last_sent_state = Some(boxed.clone());
                self.event_tx.send(OverlayEvent::State(boxed));
            }
            self.last_state_emit_ms = now;
        }
        if !dragging {
            if let Some(params) = self.pending_params.take() {
                self.event_tx.send(OverlayEvent::ParamsChanged(params));
            }
            if let Some(intensity) = self.pending_backdrop.take() {
                self.event_tx
                    .send(OverlayEvent::BackdropChanged { intensity });
            }
        }
        // Drop an already-expired press flash (its ring is no longer drawn).
        if let Some((_, t)) = &self.toolbar.pressed_flash {
            if now - *t >= PRESS_FLASH_MS {
                self.toolbar.pressed_flash = None;
            }
        }

        let frame_end = self.now();
        let elapsed = frame_start.elapsed().as_secs_f32() * 1000.0;
        if presented {
            if elapsed < 500.0 {
                self.frame_ms_ema = if self.frame_ms_ema <= 0.0 {
                    elapsed
                } else {
                    self.frame_ms_ema * 0.85 + elapsed * 0.15
                };
                self.perf.record_frame(now, elapsed);
            }
            if let Some(started) = self.activation_started.take() {
                self.perf
                    .record_activation(started.elapsed().as_secs_f32() * 1000.0);
            }
            if let Some(started) = self.input_latency_start_ms.take() {
                let latency = (self.now() - started).max(0.0) as f32;
                self.perf.record_stroke_latency(latency);
            }
            self.panic_backoff_ms = 0.0;
            self.next_memory_check_ms = self.now() + MEMORY_CHECK_INTERVAL_MS;
            let target_interval = 1000.0 / profile.fps.max(1.0);
            let overran = elapsed as f64 > target_interval;
            // Balanced/max keep a fixed cadence anchored to frame start (a long
            // frame is followed immediately by the next one); energy saver keeps
            // the cadence while frames fit the budget and paces from completion
            // once a frame overruns, so a busy device never spins back-to-back.
            self.last_present_ms = if profile.pace_after_completion && overran {
                frame_end
            } else {
                now
            };
            if profile.adaptive_governor {
                let heavy = elapsed as f64 > target_interval * 1.6;
                if heavy {
                    self.adaptive_heavy_frames = self.adaptive_heavy_frames.saturating_add(1);
                    if !self.adaptive_reduced && self.adaptive_heavy_frames >= ADAPTIVE_SLOW_FRAMES
                    {
                        self.adaptive_reduced = true;
                        self.adaptive_cooldown_until_ms = frame_end + ADAPTIVE_COOLDOWN_MS;
                        debug!(
                            frame_ms = elapsed,
                            target_ms = target_interval,
                            mode = ?mode,
                            "Adaptive quality: reducing cosmetic effects and preview resolution"
                        );
                    }
                } else {
                    self.adaptive_heavy_frames = self.adaptive_heavy_frames.saturating_sub(1);
                }
            } else {
                self.adaptive_heavy_frames = 0;
            }
        }
        self.event_tx.flush_pending();
        let has_dirty = self.scene_dirty
            || self.panel_dirty
            || self.toolbar_dirty
            || self.region_dirty
            || self.state_dirty;
        if has_dirty {
            self.pump_frame();
        } else if self.scene_retry_pending || self.event_tx.has_pending() {
            let due = if self.scene_retry_pending {
                self.next_scene_retry_ms.min(now + EVENT_RETRY_MS)
            } else {
                now + EVENT_RETRY_MS
            };
            self.schedule_timer_at(due);
        } else {
            let interval = 1000.0 / profile.fps.max(1.0);
            let base = if profile.pace_after_completion && elapsed as f64 > interval {
                frame_end
            } else {
                now
            };
            self.schedule_animation_timer(base);
        }
    }

    // -----------------------------------------------------------------------
    // Rendering
    // -----------------------------------------------------------------------

    fn render_scene_surfaces(&mut self, now: f64) -> bool {
        let dark = self.dark;
        let accent = parse_hex_color(&self.settings.appearance.accent).unwrap_or([10, 132, 255]);
        let policy = policy_for(self.mouse_mode, true);
        let backdrop = self.settings.overlay.backdrop;
        let intensity = self.settings.overlay.backdrop_intensity;
        let backdrop_color = &self.settings.overlay.backdrop_color;
        let caret_visible = self.caret_blink_on;
        // Opaque stamp of everything that affects the painted backdrop; the
        // engine folds it into its committed-scene cache key (DR-12) so any
        // change of mode / colour / opacity repaints the layer with the new
        // backdrop instead of serving a stale cached one.
        let backdrop_stamp =
            backdrop::backdrop_stamp(backdrop, backdrop_color, intensity, policy.allow_backdrop);
        let allow_backdrop = policy.allow_backdrop;
        let backdrop_paint = if allow_backdrop {
            backdrop::backdrop_fill(backdrop, backdrop_color, intensity)
        } else {
            None
        };
        let fill_veil = policy.fill_veil;
        let engine = &mut self.engine;
        engine.set_backdrop_stamp(backdrop_stamp);
        let mut presented = false;
        let mut newly_shown = false;
        let mut stage_stats: Option<crate::drawing::engine::RenderStats> = None;
        let mut stage_swizzle_us = 0.0f32;
        let mut stage_present_us = 0.0f32;
        for s in self.scene_surfaces.iter_mut() {
            if !s.visible || !self.active {
                continue;
            }
            // Lazily restore backing buffers released while inactive; never
            // render into a 1×1 placeholder.
            if let Err(e) = s.ensure_backing() {
                warn!(error = %e, "Could not restore overlay surface backing");
                continue;
            }
            let (w, h) = s.surf.size();
            let opts = RenderOptions {
                now_ms: now,
                show_interaction_ui: policy.show_handles,
                allow_grid: policy.allow_grid,
                grid_light: !dark,
                caret_visible,
                accent,
            };
            // Layered cache: the engine only repaints the backdrop+grid base on
            // a base-layer miss, returns the exact dirty rectangle of dynamic
            // overlays (preview/laser/selection) and restores just that area.
            let (_, dirty_rect) =
                engine.render_active_tracked(&mut s.surf.pixmap, s.origin, (w, h), &opts, |base| {
                    match backdrop_paint {
                        Some((rgb, alpha)) if alpha > 0.0 => {
                            backdrop::fill_pixmap_solid(base, rgb, alpha);
                        }
                        _ => base.data_mut().fill(0),
                    }
                });
            stage_stats = Some(engine.last_render_stats());
            let x = s.origin.x.round() as i32;
            let y = s.origin.y.round() as i32;
            // Dirty-rect presentation: swizzle only changed rows and pass
            // prcDirty to UpdateLayeredWindowIndirect. A hit veil toggle or
            // the first frame after hiding automatically escalates to full.
            if s.surf
                .present_with_veil_dirty(x, y, fill_veil, Some(dirty_rect))
            {
                presented = true;
                stage_swizzle_us = s.surf.last_swizzle_us;
                stage_present_us = s.surf.last_present_us;
            }
            if !s.surf.is_shown() {
                s.surf.show_topmost(x, y, w as i32, h as i32);
                newly_shown = true;
            }
        }
        if presented {
            if let Some(st) = stage_stats {
                self.perf.record_stages(
                    st.fingerprint_us,
                    st.raster_us,
                    st.copy_us,
                    st.overlay_us,
                    stage_swizzle_us,
                    stage_present_us,
                    st.dirty_rect.pixel_count(),
                );
            }
        }
        // Only re-assert owner z-order when a scene window first appears (after
        // hide/activate); steady-state frames never reorder topmost windows.
        if newly_shown {
            self.assert_overlay_z_order();
        }
        presented
    }

    /// Fullscreen / target surfaces live in the topmost band; the panel and
    /// especially the toolbar must stay above them so clicks always reach the
    /// controls first.
    fn assert_overlay_z_order(&mut self) {
        if let Some(panel) = &self.panel {
            panel.surf.bring_to_top();
        }
        if self.active && self.toolbar.visible && self.toolbar.layout.is_some() {
            self.toolbar.surf.bring_to_top();
        }
    }

    fn render_region_frames(&mut self, now: f64) -> bool {
        let _ = now;
        let accent = parse_hex_color(&self.settings.appearance.accent).unwrap_or([10, 132, 255]);
        let fonts = self.fonts.clone();
        let region = self.region.as_ref().map(|r| (r.start, r.current));
        let mut label_info: Option<(Rect, String, u32, u32)> = None;
        if let Some((Some(start), current)) = region {
            let rect = Rect::from_points(start, current);
            if rect.w >= 1.0 && rect.h >= 1.0 {
                let label = format!("{} × {}", rect.w.round() as i32, rect.h.round() as i32);
                let px = 13.0f32;
                let tw = fonts.line_width(&label, "Segoe UI", px, true);
                let lw = (tw + 18.0).ceil() as u32;
                let lh = 26u32;
                if lw > 4 && lw < 500 {
                    label_info = Some((rect, label, lw, lh));
                }
            }
        }
        const DIM_PREMUL: [u8; 4] = [0, 0, 0, 122];
        let mut presented = false;
        for s in self.region_surfaces.iter_mut() {
            let (w, h) = s.surf.size();
            if w < 2 || h < 2 {
                continue;
            }
            let fresh = !s.surf.is_shown();
            let prev = if fresh {
                IntRect::EMPTY
            } else {
                s.region_dirty
            };
            if fresh {
                // One-time full dim layer; subsequent frames only restore the
                // previous selection's dirty rectangle back to this veil.
                backdrop::fill_pixmap_solid(&mut s.surf.pixmap, [0, 0, 0], 0.48);
            } else if !prev.is_empty() {
                crate::drawing::dirty::fill_rect_u32(
                    s.surf.pixmap.data_mut(),
                    w,
                    h,
                    prev,
                    DIM_PREMUL,
                );
            }
            let mut cur = IntRect::EMPTY;
            if let Some((rect, label, lw, lh)) = label_info.as_ref() {
                let local =
                    Rect::from_xywh(rect.x - s.origin.x, rect.y - s.origin.y, rect.w, rect.h);
                let intersects = local.x < w as f32
                    && local.y < h as f32
                    && local.right() > 0.0
                    && local.bottom() > 0.0;
                if intersects {
                    // Clear the selection area (shows the real screen underneath).
                    let clear = tiny_skia::Paint {
                        blend_mode: tiny_skia::BlendMode::Clear,
                        anti_alias: false,
                        ..tiny_skia::Paint::default()
                    };
                    if let Some(sk) = local.to_skia() {
                        s.surf
                            .pixmap
                            .fill_rect(sk, &clear, tiny_skia::Transform::identity(), None);
                    }
                    // White halo + accent border.
                    let halo = 3.0f32;
                    for (thick, color) in [
                        (halo, solid_paint([255, 255, 255], 0.85)),
                        (1.6, solid_paint(accent, 1.0)),
                    ] {
                        draw_rect_outline(&mut s.surf.pixmap, local, thick, &color);
                    }
                    cur = cur.union(&IntRect::from_rect_f32(local, 8.0).clamp_to(w, h));
                    // Size label pill near the bottom-right corner; the pill
                    // pixmap is reused across frames (only cleared/redrawn).
                    let lx = (local.x + local.w - *lw as f32)
                        .clamp(8.0, (w as f32 - *lw as f32 - 8.0).max(8.0));
                    let ly = (local.y + local.h + 8.0)
                        .min(h as f32 - *lh as f32 - 8.0)
                        .max(8.0);
                    let need_new_pill = s
                        .region_pill
                        .as_ref()
                        .map(|p| p.width() != *lw || p.height() != *lh)
                        .unwrap_or(true);
                    if need_new_pill {
                        s.region_pill = tiny_skia::Pixmap::new(*lw, *lh);
                    }
                    if let Some(pill) = s.region_pill.as_mut() {
                        pill.data_mut().fill(0);
                        fill_round_rect_px(
                            pill,
                            0.0,
                            0.0,
                            *lw as f32,
                            *lh as f32,
                            13.0,
                            &solid_paint([24, 24, 28], 0.9),
                        );
                        fonts.draw_text(
                            pill,
                            label,
                            "Segoe UI",
                            13.0,
                            true,
                            TextAlign::Center,
                            [255, 255, 255],
                            1.0,
                            9.0,
                            4.0,
                            None,
                        );
                        let paint = tiny_skia::PixmapPaint::default();
                        s.surf.pixmap.draw_pixmap(
                            lx.round() as i32,
                            ly.round() as i32,
                            pill.as_ref(),
                            &paint,
                            tiny_skia::Transform::identity(),
                            None,
                        );
                        cur = cur.union(
                            &IntRect::from_xyxy(
                                lx.floor() as i32 - 2,
                                ly.floor() as i32 - 2,
                                (lx + *lw as f32).ceil() as i32 + 2,
                                (ly + *lh as f32).ceil() as i32 + 2,
                            )
                            .clamp_to(w, h),
                        );
                    }
                }
            }
            s.region_dirty = cur;
            let present_dirty = if fresh {
                IntRect::from_size(w, h)
            } else {
                prev.union(&cur)
            };
            if present_dirty.is_empty() {
                continue;
            }
            let x = s.origin.x.round() as i32;
            let y = s.origin.y.round() as i32;
            if s.surf
                .present_with_veil_dirty(x, y, false, Some(present_dirty))
            {
                presented = true;
            }
            if !s.surf.is_shown() {
                s.surf.show_topmost(x, y, w as i32, h as i32);
            }
        }
        presented
    }

    fn render_panel_frame(&mut self, now: f64) -> bool {
        let Some(panel) = &self.panel else {
            return false;
        };
        if !panel.visible {
            return false;
        }
        let interactive = panel.interactive;
        let rect = self.panel_rect;
        let (w, h) = (
            rect.w.round().max(1.0) as i32,
            rect.h.round().max(1.0) as i32,
        );
        let dark = self.dark;
        let cs = self.panel_chrome_scale();
        let dpi_scale = monitor_at(&self.monitors, rect.center())
            .map(|m| m.scale)
            .unwrap_or(1.0);
        let policy = policy_for(self.mouse_mode, interactive);
        let accent = parse_hex_color(&self.settings.appearance.accent).unwrap_or([10, 132, 255]);
        let bg = if dark { [22, 22, 27] } else { [250, 250, 252] };
        let bg_alpha = if interactive {
            self.settings.overlay.panel.opacity
        } else {
            (self.settings.overlay.panel.opacity * 0.96).clamp(0.2, 1.0)
        };
        let radius = ((self.settings.appearance.radius + 2.0).clamp(8.0, 26.0)) * dpi_scale;
        let chrome_scale = cs;
        let show_chrome =
            interactive && self.settings.overlay.panel.show_chrome && policy.show_handles;
        let pinned = self.settings.overlay.panel.pinned;
        let hover_zone = self
            .panel
            .as_ref()
            .map(|p| p.hover_zone)
            .unwrap_or(PanelZone::Body);
        let fonts = self.fonts.clone();
        let accent_for_chrome = accent;

        let Some(panel) = &mut self.panel else {
            return false;
        };
        let pixmap = &mut panel.surf.pixmap;
        pixmap.data_mut().fill(0);
        fill_round_rect_px(
            pixmap,
            0.0,
            0.0,
            w as f32,
            h as f32,
            radius,
            &solid_paint(bg, bg_alpha),
        );

        // Content (engine renders the panel canvas using its own view transform).
        let opts = RenderOptions {
            now_ms: now,
            show_interaction_ui: interactive && policy.show_handles,
            allow_grid: interactive && policy.allow_grid,
            grid_light: !dark,
            caret_visible: self.caret_blink_on,
            accent,
        };
        let _ = self.engine.render_active(
            pixmap,
            Point::new(rect.x, rect.y),
            (w as u32, h as u32),
            &opts,
        );

        // Header chrome.
        if show_chrome {
            let hh = panel::header_height(chrome_scale);
            let header_bg = if dark { [34, 34, 40] } else { [243, 243, 247] };
            fill_pixmap_rect(pixmap, 0.0, 0.0, w as f32, hh, header_bg, 0.92);
            fill_pixmap_rect(
                pixmap,
                0.0,
                hh - 1.0,
                w as f32,
                1.0,
                if dark { [255, 255, 255] } else { [0, 0, 0] },
                0.08,
            );
            let text_rgb = if dark { [245, 245, 247] } else { [28, 28, 30] };
            // Grip dots + title.
            draw_icon(
                pixmap,
                Icon::Grip,
                17.0 * chrome_scale,
                hh * 0.5,
                15.0 * chrome_scale,
                text_rgb,
                0.35,
            );
            let title_x = 32.0 * chrome_scale;
            let title_px = 12.0 * chrome_scale;
            let zoom = self.engine.panel.view.zoom;
            let title = if (zoom - 1.0).abs() > 0.01 {
                format!("Luma Panel  ·  {:.0}%", zoom * 100.0)
            } else {
                "Luma Panel".to_string()
            };
            fonts.draw_text(
                pixmap,
                &title,
                "Segoe UI",
                title_px,
                true,
                TextAlign::Left,
                text_rgb,
                0.72,
                title_x,
                (hh - title_px * 1.32) * 0.5,
                None,
            );
            // Pin & hide buttons.
            let (pin_c, hide_c) = panel::header_button_centers((w as f32, h as f32), chrome_scale);
            let btn_r = 13.0 * chrome_scale;
            for (center, zone, icon, active) in [
                (pin_c, PanelZone::HeaderPin, Icon::Pin, pinned),
                (hide_c, PanelZone::HeaderHide, Icon::Hide, false),
            ] {
                if hover_zone == zone {
                    if let Some(p) = tiny_skia::PathBuilder::from_circle(center.x, center.y, btn_r)
                    {
                        pixmap.fill_path(
                            &p,
                            &solid_paint(if dark { [255, 255, 255] } else { [0, 0, 0] }, 0.10),
                            tiny_skia::FillRule::Winding,
                            tiny_skia::Transform::identity(),
                            None,
                        );
                    }
                }
                let color = if active { accent_for_chrome } else { text_rgb };
                let alpha = if active { 1.0 } else { 0.70 };
                draw_icon(
                    pixmap,
                    icon,
                    center.x,
                    center.y,
                    16.5 * chrome_scale,
                    color,
                    alpha,
                );
            }
        }

        // Clip everything to the rounded panel outline.
        let mut mask = solid_paint([255, 255, 255], 1.0);
        mask.blend_mode = tiny_skia::BlendMode::DestinationIn;
        fill_round_rect_px(pixmap, 0.0, 0.0, w as f32, h as f32, radius, &mask);

        let x = rect.x.round() as i32;
        let y = rect.y.round() as i32;
        let presented = panel.surf.present(x, y);
        let mut newly_shown = false;
        if !panel.surf.is_shown() {
            panel.surf.show_topmost(x, y, w, h);
            newly_shown = true;
        }
        if newly_shown {
            // First appearance after hiding: keep panel/toolbar above scenes.
            self.assert_overlay_z_order();
        }
        presented
    }

    fn render_toolbar_frame(&mut self, now: f64) -> bool {
        if !self.toolbar.visible || self.toolbar.layout.is_none() {
            return false;
        }
        let dark = self.dark;
        let accent = parse_hex_color(&self.settings.appearance.accent).unwrap_or([10, 132, 255]);
        let fonts = self.fonts.clone();
        let size = self.engine.params.size;
        let font_size = self.engine.params.font_size;
        let s = self.toolbar.layout.as_ref().map(|l| l.scale).unwrap_or(1.0);
        let hover = self.toolbar.hovered.clone();
        // Compute tooltip anchor: below the panel (or below the flyout for "Below" flyouts).
        let tooltip_anchor = hover.as_ref().and_then(|hit| {
            let layout = self.toolbar.layout.as_ref()?;
            if matches!(hit, ToolbarHit::PanelBackground | ToolbarHit::Grip) {
                return None;
            }
            // While a flyout is open, panel controls are dimmed behind it: only
            // explain flyout entries (the tooltip would otherwise cover the flyout).
            if self.toolbar.flyout.is_some()
                && !matches!(
                    hit,
                    ToolbarHit::FlyoutTool(_)
                        | ToolbarHit::PaletteColor(_)
                        | ToolbarHit::Quick(_)
                        | ToolbarHit::FontSizeSlider
                )
            {
                return None;
            }
            let item = layout.items.iter().find(|i| &i.hit == hit)?;
            let mut anchor_y = layout.panel.bottom() - 2.0 * s;
            if matches!(
                hit,
                ToolbarHit::FlyoutTool(_)
                    | ToolbarHit::PaletteColor(_)
                    | ToolbarHit::Quick(_)
                    | ToolbarHit::FontSizeSlider
            ) && self.toolbar.placement == FlyoutPlacement::Below
            {
                if let Some((_, fr)) = &layout.flyout {
                    anchor_y = fr.bottom() - 2.0 * s;
                }
            } else if let Some(sl) = &layout.slider {
                if *hit == ToolbarHit::SizeSlider {
                    anchor_y = sl.track.bottom() + 0.0 - 2.0 * s;
                }
            } else if let Some(sl) = &layout.backdrop_slider {
                if *hit == ToolbarHit::BackdropSlider {
                    anchor_y = sl.track.bottom() + 0.0 - 2.0 * s;
                }
            }
            Some(Point::new(item.rect.center().x, anchor_y))
        });
        let style = toolbar::ToolbarStyle {
            dark,
            accent,
            opacity: self.settings.appearance.toolbar_opacity,
            radius: self.settings.appearance.radius,
            hovered: hover,
            pressed: self.toolbar.pressed.clone(),
            tooltip: self.toolbar.tooltip.clone(),
            tooltip_anchor,
            now_ms: now,
            pressed_flash: self.toolbar.pressed_flash.clone(),
        };
        let toolbar = &mut self.toolbar;
        let Some(layout) = toolbar.layout.as_ref() else {
            return false;
        };
        toolbar::render_toolbar(
            &mut toolbar.surf.pixmap,
            layout,
            &fonts,
            size,
            font_size,
            &style,
        );
        let (w, h) = layout.window_size;
        let x = toolbar.window_origin.x.round() as i32;
        let y = toolbar.window_origin.y.round() as i32;
        let presented = toolbar.surf.present(x, y);
        let mut newly_shown = false;
        if !toolbar.surf.is_shown() {
            toolbar.surf.show_topmost(x, y, w as i32, h as i32);
            newly_shown = true;
        }
        if newly_shown {
            self.assert_overlay_z_order();
        }
        presented
    }
}

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

fn resolve_dark(settings: &AppSettings, system_dark: bool) -> bool {
    match settings.appearance.theme {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => system_dark,
        ThemeMode::Custom => {
            luminance(
                parse_hex_color(&settings.appearance.custom_background).unwrap_or([242, 242, 247]),
            ) < 0.5
        }
    }
}

fn fill_pixmap_rect(
    pixmap: &mut tiny_skia::Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) {
        pixmap.fill_rect(
            rect,
            &solid_paint(rgb, alpha),
            tiny_skia::Transform::identity(),
            None,
        );
    }
}

fn draw_rect_outline(
    pixmap: &mut tiny_skia::Pixmap,
    rect: Rect,
    thickness: f32,
    paint: &tiny_skia::Paint,
) {
    let half = thickness * 0.5;
    let stroke = tiny_skia::Stroke {
        width: thickness,
        line_cap: tiny_skia::LineCap::Butt,
        line_join: tiny_skia::LineJoin::Miter,
        miter_limit: 4.0,
        dash: None,
    };
    let outer = Rect::from_xywh(
        rect.x + half,
        rect.y + half,
        (rect.w - thickness).max(0.1),
        (rect.h - thickness).max(0.1),
    );
    if let Some(sk) = outer.to_skia() {
        let path = tiny_skia::PathBuilder::from_rect(sk);
        pixmap.stroke_path(
            &path,
            paint,
            &stroke,
            tiny_skia::Transform::identity(),
            None,
        );
    }
}

fn current_cursor_pos() -> Point {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            Point::new(pt.x as f32, pt.y as f32)
        } else {
            Point::new(0.0, 0.0)
        }
    }
}

fn track_mouse_leave(hwnd: HWND) {
    unsafe {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        let _ = TrackMouseEvent(&mut tme);
    }
}

fn set_cursor_hint(hint: CursorHint) {
    let idc = match hint {
        CursorHint::Arrow => IDC_ARROW,
        CursorHint::Crosshair => IDC_CROSS,
        CursorHint::IBeam => IDC_IBEAM,
        CursorHint::Move => IDC_SIZEALL,
        CursorHint::SizeAll => IDC_SIZEALL,
        CursorHint::ResizeNS => IDC_SIZENS,
        CursorHint::ResizeEW => IDC_SIZEWE,
        CursorHint::ResizeNWSE => IDC_SIZENWSE,
        CursorHint::ResizeNESW => IDC_SIZENESW,
        CursorHint::Hand => IDC_HAND,
    };
    window::apply_cursor(idc);
}

fn set_panel_cursor(zone: PanelZone, fallback: Option<CursorHint>) {
    let idc = match zone {
        PanelZone::Left | PanelZone::Right => IDC_SIZEWE,
        PanelZone::Top | PanelZone::Bottom => IDC_SIZENS,
        PanelZone::TopLeft | PanelZone::BottomRight => IDC_SIZENWSE,
        PanelZone::TopRight | PanelZone::BottomLeft => IDC_SIZENESW,
        PanelZone::Header => IDC_SIZEALL,
        PanelZone::HeaderPin | PanelZone::HeaderHide => IDC_HAND,
        _ => {
            if let Some(h) = fallback {
                set_cursor_hint(h);
                return;
            }
            IDC_ARROW
        }
    };
    window::apply_cursor(idc);
}

fn toolbar_cursor_for(hit: Option<&ToolbarHit>) -> PCWSTR {
    match hit {
        Some(ToolbarHit::Grip) => IDC_SIZEALL,
        Some(ToolbarHit::SizeSlider) | Some(ToolbarHit::BackdropSlider) => IDC_HAND,
        Some(ToolbarHit::FontSizeSlider) => IDC_HAND,
        Some(ToolbarHit::PanelBackground) | None => IDC_ARROW,
        Some(_) => IDC_HAND,
    }
}

fn mods_from_mouse_wparam(wparam: WPARAM) -> Mods {
    let flags = (wparam.0 & 0xFFFF) as u32;
    let (_, _, alt) = win::modifier_keys_down();
    let win_down = unsafe {
        ((GetAsyncKeyState(0x5B) as u16 & 0x8000) != 0)
            || ((GetAsyncKeyState(0x5C) as u16 & 0x8000) != 0)
    };
    Mods {
        ctrl: flags & MK_CONTROL.0 != 0 || unsafe { (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0 },
        shift: flags & MK_SHIFT.0 != 0 || unsafe { (GetAsyncKeyState(0x10) as u16 & 0x8000) != 0 },
        alt,
        win: win_down,
    }
}

fn mods_from_keys(wparam: WPARAM) -> Mods {
    mods_from_mouse_wparam(wparam)
}

// Ensure a `Send` bound for the runtime state used only on its own thread.
#[allow(dead_code)]
fn _assert_overlay_types(_h: &OverlayHandle, _p: &mut Mutex<()>) {}

/// Minimal dynamic IMM32 bindings (the `windows` crate is built without
/// `Win32_UI_Input_Ime`, so the handful of entry points are resolved lazily).
/// Keeps the hidden text input window's IME composition/candidate windows at
/// the caret instead of only at the position where editing started.
mod imm {
    use super::*;

    type Himc = *mut c_void;
    type ImmGetContextFn = unsafe extern "system" fn(HWND) -> Himc;
    type ImmReleaseContextFn = unsafe extern "system" fn(HWND, Himc) -> i32;
    type ImmSetCompositionWindowFn = unsafe extern "system" fn(Himc, *const CompositionForm) -> i32;
    type ImmSetCandidateWindowFn = unsafe extern "system" fn(Himc, *const CandidateForm) -> i32;

    const CFS_POINT: u32 = 0x0002;
    const CFS_EXCLUDE: u32 = 0x0080;

    #[repr(C)]
    struct CompositionForm {
        style: u32,
        current_pos: POINT,
        area: RECT,
    }

    #[repr(C)]
    struct CandidateForm {
        index: u32,
        style: u32,
        current_pos: POINT,
        area: RECT,
    }

    type ImmProc = unsafe extern "system" fn() -> isize;

    unsafe fn resolve(module: windows::Win32::Foundation::HMODULE, name: PCSTR) -> Option<ImmProc> {
        GetProcAddress(module, name)
    }

    /// Point the IME composition and candidate windows at screen pixel (x, y).
    pub fn sync_ime_position(hwnd: HWND, x: i32, y: i32) {
        unsafe {
            let Ok(module) = GetModuleHandleW(w!("imm32.dll")) else {
                return;
            };
            let Some(get_ctx_proc) = resolve(module, s!("ImmGetContext")) else {
                return;
            };
            let get_ctx: ImmGetContextFn = std::mem::transmute(get_ctx_proc);
            let himc = get_ctx(hwnd);
            if himc.is_null() {
                return;
            }
            let pt = POINT { x, y };
            if let Some(proc) = resolve(module, s!("ImmSetCompositionWindow")) {
                let set_composition: ImmSetCompositionWindowFn = std::mem::transmute(proc);
                let form = CompositionForm {
                    style: CFS_POINT,
                    current_pos: pt,
                    area: RECT::default(),
                };
                let _ = set_composition(himc, &form);
            }
            if let Some(proc) = resolve(module, s!("ImmSetCandidateWindow")) {
                let set_candidate: ImmSetCandidateWindowFn = std::mem::transmute(proc);
                let form = CandidateForm {
                    index: 0,
                    style: CFS_EXCLUDE,
                    current_pos: pt,
                    area: RECT {
                        left: x,
                        top: y,
                        right: x + 2,
                        bottom: y + 2,
                    },
                };
                let _ = set_candidate(himc, &form);
            }
            if let Some(proc) = resolve(module, s!("ImmReleaseContext")) {
                let release: ImmReleaseContextFn = std::mem::transmute(proc);
                let _ = release(hwnd, himc);
            }
        }
    }
}

/// Whether an animation timer tick must re-render the active surface. The
/// engine's `has_animation` goes false as soon as the last laser point ages
/// out, but the points still exist until `render_active` trims them, so one
/// final cleanup frame is required to erase the faded trail.
fn animation_redraw_needed(has_animation: bool, laser_points: usize) -> bool {
    has_animation || laser_points > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tablet::pointer_id_from_wparam;

    #[test]
    fn animation_redraw_covers_laser_fade_and_cleanup_frame() {
        assert!(!animation_redraw_needed(false, 0));
        assert!(animation_redraw_needed(true, 0));
        assert!(animation_redraw_needed(true, 4));
        // Last point already expired (has_animation == false) but the stale
        // trail must still get one frame that trims it and clears the screen.
        assert!(animation_redraw_needed(false, 4));
    }

    #[test]
    fn utf16_input_decodes_bmp_characters() {
        let mut st = Utf16InputState::default();
        for ch in ['A', 'z', 'Ж', '中', '€'] {
            let mut units = [0u16; 2];
            let encoded = ch.encode_utf16(&mut units);
            assert_eq!(encoded.len(), 1);
            assert_eq!(st.feed(encoded[0]), Some(ch));
        }
    }

    #[test]
    fn utf16_input_combines_surrogate_pairs() {
        let mut st = Utf16InputState::default();
        // U+1F600 GRINNING FACE = D83D DE00
        assert_eq!(st.feed(0xD83D), None);
        assert_eq!(st.feed(0xDE00), Some('\u{1F600}'));
        // U+20000 CJK Extension B = D840 DC00
        assert_eq!(st.feed(0xD840), None);
        assert_eq!(st.feed(0xDC00), Some('\u{20000}'));
        // Two emoji back-to-back.
        assert_eq!(st.feed(0xD83D), None);
        assert_eq!(st.feed(0xDE00), Some('\u{1F600}'));
        assert_eq!(st.feed(0xD83D), None);
        assert_eq!(st.feed(0xDE03), Some('\u{1F603}'));
    }

    #[test]
    fn utf16_input_drops_unpaired_surrogates_and_controls() {
        let mut st = Utf16InputState::default();
        assert_eq!(st.feed(0xDE00), None, "lone low surrogate");
        assert_eq!(st.feed(0xD83D), None, "lone high surrogate");
        assert_eq!(st.feed(b'\r' as u16), None, "control drops pending high");
        assert_eq!(st.feed(b'A' as u16), Some('A'));
        // High surrogate followed by a normal char yields that char.
        assert_eq!(st.feed(0xD83D), None);
        assert_eq!(st.feed(b'B' as u16), Some('B'));
        // A new high surrogate replaces the pending one.
        assert_eq!(st.feed(0xD83D), None);
        assert_eq!(st.feed(0xD83D), None);
        assert_eq!(st.feed(0xDE00), Some('\u{1F600}'));
        // DEL is ignored.
        assert_eq!(st.feed(0x7F), None);
        st.reset();
        assert_eq!(st.feed(0xDE00), None);
    }

    #[test]
    fn focus_loss_commits_for_other_windows_and_null() {
        assert!(focus_loss_commits(true, false));
        assert!(!focus_loss_commits(false, false));
        assert!(!focus_loss_commits(true, true));
    }

    #[test]
    fn power_broadcast_classification_covers_suspend_resume_and_noise() {
        assert_eq!(power_action(0x0004), PowerAction::Suspend);
        assert_eq!(power_action(0x0006), PowerAction::Resume);
        assert_eq!(power_action(0x0007), PowerAction::Resume);
        assert_eq!(power_action(0x0012), PowerAction::Resume);
        assert_eq!(power_action(0x000A), PowerAction::None);
        assert_eq!(power_action(0x8013), PowerAction::None);
    }

    #[test]
    fn display_resync_messages_are_recognised() {
        assert!(is_display_resync_message(WM_DISPLAYCHANGE));
        assert!(is_display_resync_message(WM_DPICHANGED));
        assert!(is_display_resync_message(WM_SETTINGCHANGE));
        assert!(!is_display_resync_message(WM_POWERBROADCAST));
        assert!(!is_display_resync_message(WM_CHAR));
        assert!(!is_display_resync_message(WM_KILLFOCUS));
    }

    #[test]
    fn command_queue_is_bounded_and_never_blocks() {
        let (tx, rx) = crossbeam_channel::bounded(2);
        let handle = OverlayHandle {
            tx,
            dispatcher: Arc::new(AtomicIsize::new(0)),
            nonce: 0x5EED_1234,
        };
        assert!(handle.send(OverlayCommand::Undo));
        assert!(handle.send(OverlayCommand::Redo));
        let started = Instant::now();
        assert!(
            !handle.send(OverlayCommand::ClearAll),
            "third command must be dropped"
        );
        assert!(started.elapsed() < std::time::Duration::from_millis(100));
        assert!(matches!(rx.try_recv(), Ok(OverlayCommand::Undo)));
        assert!(matches!(rx.try_recv(), Ok(OverlayCommand::Redo)));
        assert!(rx.try_recv().is_err());
        // After draining, sending works again.
        assert!(handle.send(OverlayCommand::Undo));
    }

    #[test]
    fn event_sender_keeps_one_shot_backlog_and_coalesces_state() {
        let (tx, rx) = crossbeam_channel::bounded(2);
        let mut events = EventTx::new(tx);
        assert!(events.send(OverlayEvent::Toast("one".into())));
        assert!(events.send(OverlayEvent::Toast("two".into())));
        // Channel full: the one-shot event is retained, not dropped, and
        // sending never blocks.
        let started = Instant::now();
        assert!(events.send(OverlayEvent::QuickExportRequested));
        assert!(events.send(OverlayEvent::Toast("four".into())));
        assert!(started.elapsed() < std::time::Duration::from_millis(100));
        assert!(events.has_pending());
        assert!(matches!(rx.try_recv(), Ok(OverlayEvent::Toast(_))));
        assert!(matches!(rx.try_recv(), Ok(OverlayEvent::Toast(_))));
        // Retry delivers the deferred one-shots in order.
        events.flush_pending();
        assert!(matches!(
            rx.try_recv(),
            Ok(OverlayEvent::QuickExportRequested)
        ));
        assert!(matches!(rx.try_recv(), Ok(OverlayEvent::Toast(_))));
        assert!(!events.has_pending());
        // Last-value state: when full, only the newest state is kept.
        let state = |rev: u64| {
            OverlayEvent::State(Box::new(OverlayRuntimeState {
                active: false,
                mouse_mode: MouseInteractionMode::Drawing,
                display_mode: DisplayMode::Fullscreen,
                region_selecting: false,
                toolbar_visible: false,
                panel_visible: false,
                panel_pinned: false,
                panel_rect: [0.0; 4],
                canvas: CanvasKind::Desktop,
                tool: ToolKind::Pen,
                color: String::new(),
                size: 1.0,
                opacity: 1.0,
                fill_enabled: false,
                grid_enabled: false,
                can_undo: false,
                can_redo: false,
                undo_depth: 0,
                redo_depth: 0,
                selection_count: 0,
                object_count: 0,
                panel_object_count: 0,
                zoom: 1.0,
                pan: [0.0; 2],
                text_editing: false,
                frame_ms: 0.0,
                perf: PerfSnapshot::default(),
                active_monitors: Vec::new(),
                target_ok: false,
                monitors: Vec::new(),
                revision: rev,
            }))
        };
        assert!(events.send(state(1)));
        assert!(events.send(state(2)));
        assert!(events.send(state(3)));
        assert!(events.send(state(4)));
        let rev = |rx: &crossbeam_channel::Receiver<OverlayEvent>| match rx.try_recv() {
            Ok(OverlayEvent::State(s)) => s.revision,
            other => panic!("expected state, got {other:?}"),
        };
        assert_eq!(rev(&rx), 1);
        assert_eq!(rev(&rx), 2);
        events.flush_pending();
        assert_eq!(rev(&rx), 4, "only the newest pending state survives");
        assert!(!events.has_pending());
    }

    #[test]
    fn event_sender_backlog_is_bounded_and_drops_oldest() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut events = EventTx::new(tx);
        assert!(events.send(OverlayEvent::Toast("filled".into())));
        for i in 0..(EVENT_BACKLOG_CAPACITY + 10) {
            assert!(events.send(OverlayEvent::Toast(format!("queued {i}"))));
        }
        assert_eq!(events.backlog.len(), EVENT_BACKLOG_CAPACITY);
        assert!(matches!(rx.try_recv(), Ok(OverlayEvent::Toast(_))));
        // The oldest deferred entries were dropped; the newest are delivered.
        // The channel holds one item, so drain it while retrying the backlog.
        let mut delivered: Vec<String> = Vec::new();
        for _ in 0..(EVENT_BACKLOG_CAPACITY + 4) {
            events.flush_pending();
            while let Ok(ev) = rx.try_recv() {
                if let OverlayEvent::Toast(msg) = ev {
                    delivered.push(msg);
                }
            }
            if !events.has_pending() {
                break;
            }
        }
        assert_eq!(delivered.len(), EVENT_BACKLOG_CAPACITY);
        assert_eq!(delivered[0], "queued 10");
        assert_eq!(
            delivered[delivered.len() - 1],
            format!("queued {}", EVENT_BACKLOG_CAPACITY + 9)
        );
        assert!(!events.has_pending());
    }

    #[test]
    fn internal_message_nonce_is_validated() {
        let nonce = generate_nonce();
        assert_ne!(nonce, 0);
        assert!(is_authenticated_internal_message(WPARAM(nonce), nonce));
        assert!(!is_authenticated_internal_message(WPARAM(nonce ^ 1), nonce));
        assert!(!is_authenticated_internal_message(WPARAM(0), nonce));
        assert!(!is_authenticated_internal_message(WPARAM(0), 0));
        // Two runs use independent secrets.
        assert_ne!(generate_nonce(), generate_nonce());
    }

    #[test]
    fn tooltip_due_never_keeps_a_polling_timer_alive_after_expiry() {
        // Hovering the panel background / grip has no tooltip: no timer at all.
        assert_eq!(
            tooltip_due_ms(
                true,
                false,
                Some(&ToolbarHit::PanelBackground),
                100.0,
                200.0
            ),
            None
        );
        assert_eq!(
            tooltip_due_ms(true, false, Some(&ToolbarHit::Grip), 100.0, 200.0),
            None
        );
        // A tooltippable button schedules exactly the delay deadline.
        let due = tooltip_due_ms(true, false, Some(&ToolbarHit::Undo), 100.0, 200.0)
            .expect("tooltip deadline");
        assert!((due - 520.0).abs() < 1e-6, "due={due}");
        // After the deadline the timer must stop (on_frame_timer has already
        // run and shown the tooltip or found none to show).
        assert_eq!(
            tooltip_due_ms(true, false, Some(&ToolbarHit::Undo), 100.0, 521.0),
            None
        );
        // Once the tooltip is open no further deadline is needed.
        assert_eq!(
            tooltip_due_ms(true, true, Some(&ToolbarHit::Undo), 100.0, 200.0),
            None
        );
        assert_eq!(
            tooltip_due_ms(false, false, Some(&ToolbarHit::Undo), 100.0, 200.0),
            None
        );
    }

    #[test]
    fn pointer_id_is_extracted_from_low_word_of_wparam() {
        assert_eq!(pointer_id_from_wparam(WPARAM(0x1234_0007)), 7);
        assert_eq!(pointer_id_from_wparam(WPARAM(0xFFFF_0003)), 3);
        assert_eq!(pointer_id_from_wparam(WPARAM(0)), 0);
    }

    #[test]
    fn panic_retry_backoff_is_bounded_exponential() {
        assert_eq!(next_panic_backoff(0.0), 50.0);
        assert_eq!(next_panic_backoff(f64::NAN), 50.0);
        assert_eq!(next_panic_backoff(50.0), 100.0);
        assert_eq!(next_panic_backoff(600.0), 1200.0);
        assert_eq!(next_panic_backoff(1500.0), 2000.0);
        assert_eq!(next_panic_backoff(2000.0), 2000.0);
    }
}
