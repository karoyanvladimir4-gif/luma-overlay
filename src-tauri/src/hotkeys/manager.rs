//! Win32 global hotkey listener: a low-level keyboard hook plus a watchdog
//! timer that reconciles state with `GetAsyncKeyState` (so lost key-up events
//! can never leave Hold Mode or a stuck shortcut behind).

use super::actions::{meta, usable_binding, ActionScope, HotkeyAction};
use super::chord::{modifier_for_vk, Chord, Key};
use super::state::{BindingSpec, HotkeySignal, HotkeyState};
use crate::config::settings::{ActivationMode, HotkeysSettings};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::{Mutex, RwLock};
use smallvec::SmallVec;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use thiserror::Error;
use tracing::{debug, info, warn};

/// Bounded hotkey-signal queue. Signals are emitted from the low-level hook
/// with `try_send`; if the dispatcher stalls, the watchdog reconciles physical
/// key state so a dropped signal cannot leave a shortcut latched forever.
const SIGNAL_QUEUE_CAPACITY: usize = 512;
const SHUTDOWN_JOIN_TIMEOUT: Duration = Duration::from_millis(300);

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL,
    MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Debug, Error)]
pub enum HotkeyError {
    #[error("The global keyboard hook could not be started: {0}")]
    StartFailed(String),
    #[error("The hotkey listener stopped unexpectedly")]
    ThreadGone,
}

/// Snapshot of what the listener should currently react to. Rebuilt by the
/// controller whenever settings, activation mode or overlay visibility change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookConfig {
    /// Bindings that are currently live (activation + active-only when overlay is visible).
    pub bindings: Vec<BindingSpec>,
    /// Only global activation bindings; used while the user is typing text in the overlay.
    pub global_bindings: Vec<BindingSpec>,
    pub caps_passthrough: bool,
    pub watchdog_ms: u32,
    pub generation: u64,
    /// Built-in active-only Escape: leaves Locked mode, or dismisses the overlay
    /// in every other mode. Ignored (not suppressed) while text is being typed.
    pub escape_exit: bool,
    /// True while the overlay is visible; drives the adaptive watchdog cadence
    /// (20 ms only for active overlay/keypresses, slow health ticks at idle).
    pub overlay_active: bool,
}

/// Built-in Escape shortcut spec. It reuses the `ToggleOff` signal slot so the
/// controller routes it to `OverlayCommand::Escape` (unlock in Locked mode,
/// deactivate otherwise).
pub(crate) fn escape_exit_spec() -> BindingSpec {
    BindingSpec {
        action: HotkeyAction::ToggleOff,
        chord: Chord {
            ctrl: false,
            shift: false,
            alt: false,
            win: false,
            key: Key::Escape,
        },
        suppress: true,
    }
}

/// Build the hook configuration from settings, the activation mode and whether
/// the overlay is currently visible. Unusable/unsafe bindings are never added.
pub fn build_hook_config(
    settings: &HotkeysSettings,
    mode: ActivationMode,
    overlay_active: bool,
    watchdog_ms: u32,
) -> HookConfig {
    build_hook_config_for(settings, mode, overlay_active, false, false, watchdog_ms)
}

/// Like [`build_hook_config`], but the built-in Escape exit is also kept live
/// while the export region selector is open, so Escape cancels it even when the
/// overlay itself is inactive.
///
/// While the settings UI is recording a shortcut (`recording == true`) every
/// binding is suspended **including the built-in Escape exit**: the hook must
/// not swallow the key the user is trying to record or the Escape used to
/// cancel recording.
pub fn build_hook_config_for(
    settings: &HotkeysSettings,
    mode: ActivationMode,
    overlay_active: bool,
    region_selecting: bool,
    recording: bool,
    watchdog_ms: u32,
) -> HookConfig {
    let mut cfg = HookConfig {
        caps_passthrough: matches!(
            settings.capslock_behavior,
            crate::config::settings::CapsLockBehavior::Passthrough
        ),
        watchdog_ms,
        generation: 0,
        // Escape is a built-in overlay control, independent of user hotkey bindings.
        escape_exit: !recording && (overlay_active || region_selecting),
        overlay_active,
        ..Default::default()
    };
    if !settings.enabled || recording {
        return cfg;
    }
    for m in super::actions::CATALOG {
        let Some(chord) = usable_binding(m.action, settings.bindings.get(&m.action)) else {
            continue;
        };
        let live = match m.action {
            HotkeyAction::HoldActivate => mode == ActivationMode::Hold,
            HotkeyAction::ToggleActivate => mode == ActivationMode::Toggle,
            _ => overlay_active,
        };
        if !live {
            continue;
        }
        let spec = BindingSpec {
            action: m.action,
            chord,
            suppress: true,
        };
        cfg.bindings.push(spec);
        if m.scope == ActionScope::Global {
            cfg.global_bindings.push(spec);
        }
    }
    cfg
}

/// Result of probing whether Windows lets an application claim a shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    Available,
    /// Another application already registered this shortcut.
    InUse,
    Unavailable(String),
}

/// Probe OS-level availability with `RegisterHotKey`, then immediately release
/// the probe registration. Pure OS-reserved combinations are rejected first.
pub fn probe_chord(chord: &Chord) -> ProbeResult {
    if let Some(reason) = super::actions::os_reserved_reason(chord) {
        return ProbeResult::Unavailable(reason);
    }
    let mut mods = MOD_NOREPEAT.0;
    if chord.ctrl {
        mods |= MOD_CONTROL.0;
    }
    if chord.alt {
        mods |= MOD_ALT.0;
    }
    if chord.shift {
        mods |= MOD_SHIFT.0;
    }
    if chord.win {
        mods |= MOD_WIN.0;
    }
    const PROBE_ID: i32 = 0x4C55; // "LU"
    let result = unsafe { RegisterHotKey(None, PROBE_ID, HOT_KEY_MODIFIERS(mods), chord.key.vk()) };
    match result {
        Ok(()) => {
            let _ = unsafe { UnregisterHotKey(None, PROBE_ID) };
            ProbeResult::Available
        }
        Err(err) => {
            let code = err.code().0 as u32 & 0xFFFF;
            if code == 1409 {
                ProbeResult::InUse
            } else {
                ProbeResult::Unavailable(format!("Windows rejected this shortcut ({err})"))
            }
        }
    }
}

struct HookShared {
    config: RwLock<HookConfig>,
    /// Set by the overlay while a text caret is active; active-only shortcuts
    /// are ignored and unsuppressed so typing works normally.
    text_capture: AtomicBool,
    generation: AtomicU64,
    /// Set before posting WM_QUIT so a thread that becomes ready after a
    /// startup timeout exits instead of waiting forever.
    stop_requested: AtomicBool,
    /// Whether the OS keyboard hook is currently installed.
    hook_alive: AtomicBool,
    /// Forces an immediate hook reinstall on the next tick (startup repair).
    force_reinstall: AtomicBool,
    /// Message-only sink window of the hook thread (0 until created). Used
    /// for the real round-trip liveness probe.
    hwnd: AtomicIsize,
}

impl HookShared {
    fn new() -> Self {
        Self {
            config: RwLock::new(HookConfig::default()),
            text_capture: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            stop_requested: AtomicBool::new(false),
            hook_alive: AtomicBool::new(false),
            force_reinstall: AtomicBool::new(false),
            hwnd: AtomicIsize::new(0),
        }
    }
}

/// How often the low-level hook is reinstalled. Windows can silently remove a
/// hook that exceeded LowLevelHooksTimeout; reinstalling periodically (cheap,
/// microsecond gap) guarantees a live hook without guesswork or retry storms.
const HOOK_REINSTALL_INTERVAL: Duration = Duration::from_secs(5);

/// Response marker for the hook-thread liveness probe.
const PROBE_MAGIC: usize = 0x4C55_5052;
const PROBE_TIMEOUT_MS: u32 = 250;

/// True when the hook thread's message loop answers a round-trip message
/// within [`PROBE_TIMEOUT_MS`]. A hung or dead thread never replies.
fn ping_hook_thread(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            HWND(hwnd as *mut core::ffi::c_void),
            WM_LUMA_PROBE,
            WPARAM(PROBE_MAGIC),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            PROBE_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    ok.0 != 0 && result == PROBE_MAGIC
}

fn hook_reinstall_due(last_attempt: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last_attempt) >= HOOK_REINSTALL_INTERVAL
}

struct HookRuntime {
    state: HotkeyState,
    shared: Arc<HookShared>,
    tx: Sender<HotkeySignal>,
    last_config_gen: u64,
    last_text_capture: bool,
    last_watchdog: Instant,
    /// Owned hook handle (RAII: unhooked on shutdown or before reinstall).
    hook: Option<windows::Win32::UI::WindowsAndMessaging::HHOOK>,
    hmodule: windows::Win32::Foundation::HMODULE,
    last_hook_check: Instant,
    last_probe: Instant,
    health: super::health::HotkeyHealth,
    /// Last keyboard event; keeps the 20 ms watchdog warm for a short window
    /// after a press/release so lost key-ups are recovered quickly.
    last_activity: Instant,
    /// Current Win32 timer interval (ms) so timer cadence changes only happen
    /// on idle↔fast transitions, never on every tick/key event.
    timer_interval_ms: u32,
    /// Reused scratch buffers so key events/reconciliation do not allocate
    /// for the common case (small bindings lists live inline on the stack).
    scratch_specs: SmallVec<[BindingSpec; 16]>,
    reconcile_specs: SmallVec<[BindingSpec; 32]>,
}

/// Specs the hook should evaluate for one key event. The built-in plain-Escape
/// exit is *appended* rather than handled exclusively, so a user binding like
/// Shift+Escape still fires while the overlay is active. `scratch` is reused to
/// avoid allocating on ordinary keystrokes.
fn key_event_specs<'a>(
    base: &'a [BindingSpec],
    scratch: &'a mut SmallVec<[BindingSpec; 16]>,
    escape_exit: bool,
    text_capture: bool,
    vk: u32,
    own_process: bool,
) -> &'a [BindingSpec] {
    if escape_exit && !text_capture && vk == 0x1B && !own_process {
        scratch.clear();
        scratch.extend_from_slice(base);
        scratch.push(escape_exit_spec());
        scratch
    } else {
        base
    }
}

/// Adaptive watchdog cadence: 20 ms only while the overlay is active, a
/// shortcut is latched, or a key event happened within the recent window;
/// otherwise a slow 1 s health/liveness tick lets the thread sleep in GetMessage.
fn adaptive_watchdog_interval_ms(
    overlay_active: bool,
    has_active: bool,
    since_activity: Duration,
    watchdog_ms: u32,
) -> u32 {
    let recent_window = Duration::from_millis(u64::from(watchdog_ms.max(20)) * 2 + 120);
    if since_activity < recent_window || overlay_active || has_active {
        20
    } else {
        1000
    }
}

impl HookRuntime {
    fn desired_interval_ms(&self) -> u32 {
        let cfg = self.shared.config.read();
        adaptive_watchdog_interval_ms(
            cfg.overlay_active,
            self.state.has_active(),
            self.last_activity.elapsed(),
            cfg.watchdog_ms,
        )
    }

    fn sync_timer_cadence(&mut self) {
        let want = self.desired_interval_ms();
        if want == self.timer_interval_ms {
            return;
        }
        let hwnd = self.shared.hwnd.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                // Reuse the single timer ID; SetTimer replaces the interval
                // without KillTimer/SetTimer churn.
                let _ = SetTimer(
                    Some(HWND(hwnd as *mut core::ffi::c_void)),
                    TIMER_ID,
                    want,
                    None,
                );
            }
            self.timer_interval_ms = want;
        }
    }

    fn handle_key(&mut self, vk: u32, down: bool) -> bool {
        self.last_activity = Instant::now();
        let tx = self.tx.clone();
        let shared = self.shared.clone();
        let cfg = shared.config.read();
        let text_capture = shared.text_capture.load(Ordering::Relaxed);
        let specs: &[BindingSpec] = if text_capture {
            &cfg.global_bindings
        } else {
            &cfg.bindings
        };
        let caps_passthrough = cfg.caps_passthrough;
        // Built-in Escape exit: only while the overlay is active and no text caret is
        // capturing the keyboard. In text-capture mode Escape must reach the hidden
        // input window so it can commit the text being edited. While the user works
        // in Luma's own settings window, Escape is a normal UI key.
        let own_process = vk == 0x1B && foreground_is_own_process();
        let mut scratch = std::mem::take(&mut self.scratch_specs);
        scratch.clear();
        let specs = key_event_specs(
            specs,
            &mut scratch,
            cfg.escape_exit,
            text_capture,
            vk,
            own_process,
        );
        let mut emit = |sig: HotkeySignal| {
            let _ = tx.try_send(sig);
        };
        let suppressed = self
            .state
            .on_key(vk, down, specs, caps_passthrough, &mut emit);
        if modifier_for_vk(vk).is_some() || specs.iter().any(|s| s.chord.key.vk() == vk) {
            tracing::debug!(vk = format_args!("0x{vk:02X}"), down, suppressed, mods = ?self.state.modifiers(), "hook key");
        }
        self.scratch_specs = scratch;
        drop(cfg);
        // Fast watchdog while keys are down/right after an event; the single
        // timer interval is updated only on an idle→fast transition.
        self.sync_timer_cadence();
        suppressed
    }

    fn tick(&mut self) {
        self.tick_inner();
        self.sync_timer_cadence();
    }

    fn tick_inner(&mut self) {
        // 0a. Silent self-test: the Escape path must still produce its signal.
        // On failure the state is reset and the hook reinstalled without any
        // user-visible error.
        let now = Instant::now();
        let mut force_reinstall = false;
        if self.health.due(now) {
            self.health.mark_check(now);
            if !super::health::escape_self_test() {
                warn!("Escape self-test failed; resetting hotkey state and reinstalling the hook");
                self.state.clear();
                self.health.mark_repair();
                force_reinstall = true;
            }
        }

        // 0c. Real liveness probe: the message loop must answer a round-trip
        // message. If it does not, the hook is treated as dead and reinstalled.
        if !force_reinstall
            && self.hook.is_some()
            && self.last_probe.elapsed() >= Duration::from_secs(1)
        {
            self.last_probe = Instant::now();
            let hwnd = self.shared.hwnd.load(Ordering::Acquire);
            if !ping_hook_thread(hwnd) {
                warn!(
                    "Keyboard hook thread did not answer the liveness probe; reinstalling the hook"
                );
                self.shared.hook_alive.store(false, Ordering::Release);
                self.health.mark_repair();
                force_reinstall = true;
            }
        }

        // 0b. Keep the low-level hook alive: Windows may silently remove it.
        let forced = self.shared.force_reinstall.swap(false, Ordering::AcqRel);
        if force_reinstall || forced || hook_reinstall_due(self.last_hook_check, now) {
            self.last_hook_check = Instant::now();
            if let Some(old) = self.hook.take() {
                unsafe {
                    let _ = UnhookWindowsHookEx(old);
                }
            }
            match unsafe {
                SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(ll_keyboard_proc),
                    Some(self.hmodule.into()),
                    0,
                )
            } {
                Ok(h) => {
                    self.hook = Some(h);
                    self.shared.hook_alive.store(true, Ordering::Release);
                    debug!("Keyboard hook reinstalled");
                }
                Err(e) => {
                    self.shared.hook_alive.store(false, Ordering::Release);
                    warn!(error = %e, "Could not reinstall the keyboard hook; retrying later")
                }
            }
        }

        // 1. Configuration changes invalidate latched keys (e.g. activation mode switched).
        let generation = self.shared.generation.load(Ordering::Acquire);
        if generation != self.last_config_gen {
            self.last_config_gen = generation;
            let tx = self.tx.clone();
            self.state.reset_active(&mut |sig| {
                let _ = tx.try_send(sig);
            });
        }

        // 2. Entering text capture releases active-only shortcuts but never Hold/Toggle.
        let text_capture = self.shared.text_capture.load(Ordering::Relaxed);
        if text_capture != self.last_text_capture {
            self.last_text_capture = text_capture;
            if text_capture {
                let tx = self.tx.clone();
                self.state.release_active_except(
                    |a| meta(a).scope == ActionScope::Global,
                    &mut |sig| {
                        let _ = tx.try_send(sig);
                    },
                );
            }
        }

        // 3. Watchdog: reconcile with the physical keyboard.
        let (watchdog_ms, caps_passthrough) = {
            let cfg = self.shared.config.read();
            (cfg.watchdog_ms, cfg.caps_passthrough)
        };
        if watchdog_ms == 0 {
            return;
        }
        if self.last_watchdog.elapsed() < Duration::from_millis(watchdog_ms as u64) {
            return;
        }
        self.last_watchdog = Instant::now();
        let tx = self.tx.clone();
        let shared = self.shared.clone();
        let cfg = shared.config.read();
        let specs: &[BindingSpec] = if text_capture {
            &cfg.global_bindings
        } else {
            &cfg.bindings
        };
        let mut reconstructed = 0u64;
        let mut emit = |sig: HotkeySignal| {
            reconstructed = reconstructed.saturating_add(1);
            let _ = tx.try_send(sig);
        };
        // The watchdog also watches the built-in Escape exit, so Escape still
        // works if the hook ever misses an event (e.g. after a system stall).
        let mut reconcile_specs = std::mem::take(&mut self.reconcile_specs);
        reconcile_specs.clear();
        reconcile_specs.extend_from_slice(specs);
        if cfg.escape_exit && !text_capture && !foreground_is_own_process() {
            reconcile_specs.push(escape_exit_spec());
        }
        self.state.reconcile(
            &|vk| unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 },
            &reconcile_specs,
            caps_passthrough,
            &mut emit,
        );
        self.reconcile_specs = reconcile_specs;
        self.health.mark_recovered(reconstructed);
    }
}

/// True when the foreground window belongs to this process (the settings UI).
/// Escape is then a normal UI key and must not be intercepted globally.
fn foreground_is_own_process() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(fg, Some(&mut pid));
        pid == std::process::id()
    }
}

thread_local! {
    static HOOK_RUNTIME: RefCell<Option<HookRuntime>> = const { RefCell::new(None) };
}

const TIMER_ID: usize = 0x4C55;
const WM_LUMA_SINK_TIMER: u32 = WM_APP + 1;
const WM_LUMA_PROBE: u32 = WM_APP + 2;
const WM_LUMA_WAKE: u32 = WM_APP + 3;

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let msg = wparam.0 as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if down || up {
            let suppress = HOOK_RUNTIME.with(|cell| match cell.borrow_mut().as_mut() {
                Some(rt) => rt.handle_key(kb.vkCode, down),
                None => false,
            });
            if suppress {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn sink_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_LUMA_PROBE {
        return LRESULT(if wparam.0 == PROBE_MAGIC {
            PROBE_MAGIC as isize
        } else {
            0
        });
    }
    if msg == WM_LUMA_SINK_TIMER || msg == WM_LUMA_WAKE {
        HOOK_RUNTIME.with(|cell| {
            if let Some(rt) = cell.borrow_mut().as_mut() {
                rt.tick();
            }
        });
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn hotkey_thread(
    shared: Arc<HookShared>,
    tx: Sender<HotkeySignal>,
    ready: std::sync::mpsc::Sender<Result<u32, String>>,
) {
    unsafe {
        let hmodule = match windows::Win32::System::LibraryLoader::GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(format!("GetModuleHandleW failed: {e}")));
                return;
            }
        };
        let class_name = windows::core::w!("LumaHotkeySink");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(sink_wnd_proc),
            hInstance: hmodule.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            windows::core::w!("LumaHotkeySink"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hmodule.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(format!("CreateWindowExW failed: {e}")));
                return;
            }
        };
        let hook = match SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(ll_keyboard_proc),
            Some(hmodule.into()),
            0,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = DestroyWindow(hwnd);
                let _ = ready.send(Err(format!("SetWindowsHookExW failed: {e}")));
                return;
            }
        };
        // Adaptive cadence: one timer, slow (1 s) while idle and 20 ms only
        // while the overlay is active or a key is held/recently pressed. The
        // interval is changed in place via SetTimer on state transitions.
        let _ = SetTimer(Some(hwnd), TIMER_ID, 1000, None);
        shared.hwnd.store(hwnd.0 as isize, Ordering::Release);
        shared.hook_alive.store(true, Ordering::Release);
        let tid = windows::Win32::System::Threading::GetCurrentThreadId();
        HOOK_RUNTIME.with(|cell| {
            *cell.borrow_mut() = Some(HookRuntime {
                state: HotkeyState::new(),
                shared: shared.clone(),
                tx: tx.clone(),
                last_config_gen: 0,
                last_text_capture: false,
                last_watchdog: Instant::now(),
                hook: Some(hook),
                hmodule,
                last_hook_check: Instant::now(),
                last_probe: Instant::now(),
                health: super::health::HotkeyHealth::default(),
                last_activity: Instant::now() - Duration::from_secs(5),
                timer_interval_ms: 1000,
                scratch_specs: SmallVec::new(),
                reconcile_specs: SmallVec::new(),
            });
        });
        info!(thread_id = tid, "Keyboard hook installed");
        let ready_accepted = ready.send(Ok(tid)).is_ok();
        let should_run = ready_accepted && !shared.stop_requested.load(Ordering::Acquire);

        let mut msg = MSG::default();
        if should_run {
            loop {
                let r = GetMessageW(&mut msg, None, 0, 0);
                if r.0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Cleanup: release any latched actions and remove the hook.
        shared.hook_alive.store(false, Ordering::Release);
        shared.hwnd.store(0, Ordering::Release);
        let _ = KillTimer(Some(hwnd), TIMER_ID);
        let _ = DestroyWindow(hwnd);
        HOOK_RUNTIME.with(|cell| {
            if let Some(mut rt) = cell.borrow_mut().take() {
                if let Some(h) = rt.hook.take() {
                    let _ = UnhookWindowsHookEx(h);
                }
                let tx = rt.tx.clone();
                rt.state.reset_active(&mut |sig| {
                    let _ = tx.try_send(sig);
                });
            }
        });
        debug!("Keyboard hook thread stopped");
    }
}

/// Handle to the hotkey listener thread. Cheap to share behind an `Arc`.
pub struct HotkeyManager {
    thread_id: u32,
    shared: Arc<HookShared>,
    /// Exactly one consumer may own the signal stream: `take_receiver` hands
    /// it out once and `drain` can only be used while nobody took it. This
    /// rules out two dispatchers silently splitting hotkey events.
    receiver: Mutex<Option<Receiver<HotkeySignal>>>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl HotkeyManager {
    pub fn start() -> Result<Self, HotkeyError> {
        let shared = Arc::new(HookShared::new());
        let (tx, rx) = crossbeam_channel::bounded(SIGNAL_QUEUE_CAPACITY);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let shared_thread = shared.clone();
        let join = std::thread::Builder::new()
            .name("luma-hotkeys".into())
            .spawn(move || hotkey_thread(shared_thread, tx, ready_tx))
            .map_err(|e| HotkeyError::StartFailed(e.to_string()))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                shared,
                receiver: Mutex::new(Some(rx)),
                join: Mutex::new(Some(join)),
            }),
            Ok(Err(e)) => {
                shared.stop_requested.store(true, Ordering::Release);
                let _ = crate::concurrency::join_with_timeout(join, Duration::from_secs(1));
                Err(HotkeyError::StartFailed(e))
            }
            Err(_) => {
                // Make sure a late starter exits, then wait only a bounded time.
                shared.stop_requested.store(true, Ordering::Release);
                let _ = crate::concurrency::join_with_timeout(join, Duration::from_secs(1));
                Err(HotkeyError::StartFailed(
                    "timed out waiting for the keyboard hook".into(),
                ))
            }
        }
    }

    /// Replace the live bindings. Safe to call from any thread.
    ///
    /// Re-applying an identical configuration is a no-op: without this guard
    /// the activation-state echo after every hotkey press bumped `generation`
    /// again and made the hook thread reset latched keys for no reason.
    pub fn set_config(&self, mut cfg: HookConfig) {
        cfg.generation = 0;
        {
            let current = self.shared.config.read();
            if *current == cfg {
                return;
            }
        }
        let gen = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
        cfg.generation = gen;
        debug!(
            generation = gen,
            bindings = cfg.bindings.len(),
            "Hotkey config updated"
        );
        *self.shared.config.write() = cfg;
        let hwnd = self.shared.hwnd.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(HWND(hwnd as *mut core::ffi::c_void)),
                    WM_LUMA_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    /// Wake the idle listener for an immediate tick (configuration, text
    /// capture changes, repair requests) without waiting for the slow ticker.
    fn wake_listener(&self) {
        let hwnd = self.shared.hwnd.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(HWND(hwnd as *mut core::ffi::c_void)),
                    WM_LUMA_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    /// Tell the listener whether the overlay is currently capturing typed text.
    pub fn set_text_capture(&self, active: bool) {
        self.shared.text_capture.store(active, Ordering::Relaxed);
        self.wake_listener();
    }

    pub fn text_capture(&self) -> bool {
        self.shared.text_capture.load(Ordering::Relaxed)
    }

    /// Non-blocking drain of signals produced by the hook thread.
    pub fn drain(&self) -> Vec<HotkeySignal> {
        let mut out = Vec::new();
        if let Some(rx) = self.receiver.lock().as_ref() {
            while let Ok(sig) = rx.try_recv() {
                out.push(sig);
            }
        }
        out
    }

    /// Hand the signal stream to the dedicated low-latency dispatcher thread.
    /// Can only succeed once; afterwards `drain` returns nothing. This makes
    /// "two consumers splitting hotkey events" impossible by construction.
    pub fn take_receiver(&self) -> Option<Receiver<HotkeySignal>> {
        self.receiver.lock().take()
    }

    pub fn thread_id(&self) -> u32 {
        self.thread_id
    }

    /// Real liveness probe: the OS keyboard hook must be installed *and* the
    /// hook thread must answer a round-trip message within the timeout. A
    /// silent flag or dead thread is reported as `false` and schedules a
    /// hook reinstall.
    pub fn probe(&self) -> bool {
        if !self.shared.hook_alive.load(Ordering::Acquire) {
            return false;
        }
        let hwnd = self.shared.hwnd.load(Ordering::Acquire);
        if ping_hook_thread(hwnd) {
            true
        } else {
            self.shared.hook_alive.store(false, Ordering::Release);
            false
        }
    }

    /// Ask the hook thread to reinstall the keyboard hook and wake it now.
    pub fn repair_hook(&self) {
        self.shared.force_reinstall.store(true, Ordering::Release);
        self.wake_listener();
    }

    /// Ask the hook thread to exit and wait a bounded time for it. Safe to
    /// call more than once (subsequent calls are no-ops).
    pub fn shutdown(&self) {
        self.shared.stop_requested.store(true, Ordering::Release);
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        let join = self.join.lock().take();
        if let Some(join) = join {
            if !crate::concurrency::join_with_timeout(join, SHUTDOWN_JOIN_TIMEOUT) {
                warn!("Hotkey thread did not stop within the shutdown timeout");
            }
        }
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Helper for the UI: classify a chord string, combining pure validation with
/// the OS probe. Unavailable strings return both the pure reason and probe.
pub fn validate_with_probe(
    action: HotkeyAction,
    chord: &Chord,
) -> (super::actions::BindingAvailability, ProbeResult) {
    let pure = super::actions::validate_single(action, chord);
    let probe = if pure.is_usable() {
        probe_chord(chord)
    } else {
        ProbeResult::Unavailable("Rejected before probing".into())
    };
    (pure, probe)
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<HotkeyManager>();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_with(bindings: &[(HotkeyAction, &str)]) -> HotkeysSettings {
        let mut s = HotkeysSettings::default();
        s.bindings.clear();
        for (a, c) in bindings {
            s.bindings.insert(*a, c.to_string());
        }
        s
    }

    #[test]
    fn build_config_selects_only_bindings_live_for_mode() {
        let s = settings_with(&[
            (HotkeyAction::HoldActivate, "F1"),
            (HotkeyAction::ToggleActivate, "F2"),
            (HotkeyAction::Undo, "Ctrl+Z"),
            (HotkeyAction::ToolPen, "P"),
        ]);
        let hold_idle = build_hook_config(&s, ActivationMode::Hold, false, 60);
        assert_eq!(
            hold_idle
                .bindings
                .iter()
                .map(|b| b.action)
                .collect::<Vec<_>>(),
            vec![HotkeyAction::HoldActivate]
        );
        assert_eq!(hold_idle.global_bindings.len(), 1);

        let hold_active = build_hook_config(&s, ActivationMode::Hold, true, 60);
        let actions: Vec<_> = hold_active.bindings.iter().map(|b| b.action).collect();
        assert!(actions.contains(&HotkeyAction::HoldActivate));
        assert!(
            !actions.contains(&HotkeyAction::ToggleActivate),
            "toggle shortcut must stay dormant in Hold mode"
        );
        assert!(actions.contains(&HotkeyAction::Undo));
        assert!(actions.contains(&HotkeyAction::ToolPen));
        assert_eq!(hold_active.global_bindings.len(), 1);

        let toggle_active = build_hook_config(&s, ActivationMode::Toggle, true, 60);
        let actions: Vec<_> = toggle_active.bindings.iter().map(|b| b.action).collect();
        assert!(actions.contains(&HotkeyAction::ToggleActivate));
        assert!(!actions.contains(&HotkeyAction::HoldActivate));
    }

    #[test]
    fn build_config_skips_unusable_and_disabled_bindings() {
        let s = settings_with(&[
            (HotkeyAction::ToggleActivate, "Win+L"),
            (HotkeyAction::HoldActivate, "A"),
            (HotkeyAction::Undo, "Ctrl+Z"),
        ]);
        let cfg = build_hook_config(&s, ActivationMode::Toggle, true, 60);
        assert_eq!(
            cfg.bindings.iter().map(|b| b.action).collect::<Vec<_>>(),
            vec![HotkeyAction::Undo]
        );

        let mut disabled = s.clone();
        disabled.enabled = false;
        assert!(
            build_hook_config(&disabled, ActivationMode::Toggle, true, 60)
                .bindings
                .is_empty()
        );
    }

    #[test]
    fn caps_passthrough_is_carried_into_config() {
        let mut s = HotkeysSettings {
            capslock_behavior: crate::config::settings::CapsLockBehavior::Passthrough,
            ..HotkeysSettings::default()
        };
        assert!(build_hook_config(&s, ActivationMode::Hold, false, 60).caps_passthrough);
        s.capslock_behavior = crate::config::settings::CapsLockBehavior::Intercept;
        assert!(!build_hook_config(&s, ActivationMode::Hold, false, 60).caps_passthrough);
    }

    #[test]
    fn probe_rejects_reserved_shortcuts_without_registering() {
        let c: Chord = "Win+L".parse().unwrap();
        assert!(matches!(probe_chord(&c), ProbeResult::Unavailable(_)));
        let c: Chord = "Ctrl+Alt+Delete".parse().unwrap();
        assert!(matches!(probe_chord(&c), ProbeResult::Unavailable(_)));
    }

    #[test]
    fn escape_exit_is_enabled_only_while_overlay_is_active() {
        let s = HotkeysSettings::default();
        assert!(!build_hook_config(&s, ActivationMode::Hold, false, 60).escape_exit);
        assert!(build_hook_config(&s, ActivationMode::Hold, true, 60).escape_exit);
        assert!(build_hook_config(&s, ActivationMode::Toggle, true, 60).escape_exit);
        let disabled = HotkeysSettings {
            enabled: false,
            ..HotkeysSettings::default()
        };
        assert!(
            build_hook_config(&disabled, ActivationMode::Toggle, true, 60).escape_exit,
            "built-in Escape must work even when user hotkeys are disabled"
        );
        assert!(!build_hook_config(&disabled, ActivationMode::Toggle, false, 60).escape_exit);
        // Escape is not injected into the user binding lists (it is a built-in overlay control).
        assert!(build_hook_config(&s, ActivationMode::Hold, true, 60)
            .bindings
            .iter()
            .all(|b| b.chord.key != Key::Escape));
        // The export region selector also needs Escape while the overlay itself is inactive.
        assert!(
            !build_hook_config_for(&s, ActivationMode::Hold, false, false, false, 60).escape_exit
        );
        assert!(
            build_hook_config_for(&s, ActivationMode::Hold, false, true, false, 60).escape_exit
        );
        let region_active =
            build_hook_config_for(&disabled, ActivationMode::Hold, false, true, false, 60);
        assert!(region_active.escape_exit);
        assert!(
            region_active.bindings.is_empty(),
            "only the built-in Escape is live during region selection when hotkeys are disabled"
        );
        // While recording, nothing is swallowed - not even Escape, which must
        // reach the recorder modal so the user can cancel it.
        let recording = build_hook_config_for(&s, ActivationMode::Hold, true, true, true, 60);
        assert!(!recording.escape_exit, "Escape must reach the recorder");
        assert!(
            recording.bindings.is_empty(),
            "no binding may fire while recording"
        );
        assert!(recording.global_bindings.is_empty());
    }

    #[test]
    fn escape_spec_is_plain_escape_routed_through_toggle_off_signal() {
        let spec = escape_exit_spec();
        assert_eq!(spec.action, HotkeyAction::ToggleOff);
        assert!(spec.suppress);
        assert_eq!(
            spec.chord,
            Chord {
                ctrl: false,
                shift: false,
                alt: false,
                win: false,
                key: Key::Escape
            }
        );
        let mut st = HotkeyState::new();
        let mut out: Vec<HotkeySignal> = Vec::new();
        assert!(
            st.on_key(0x1B, true, std::slice::from_ref(&spec), false, &mut |s| out
                .push(s)),
            "Escape down is swallowed while the overlay is active"
        );
        assert!(
            st.on_key(0x1B, true, std::slice::from_ref(&spec), false, &mut |s| out
                .push(s)),
            "auto-repeat is swallowed without a second signal"
        );
        assert_eq!(
            out,
            vec![HotkeySignal {
                action: HotkeyAction::ToggleOff,
                pressed: true
            }]
        );
        assert!(
            st.on_key(0x1B, false, std::slice::from_ref(&spec), false, &mut |s| {
                out.push(s)
            })
        );
        assert_eq!(
            out.last(),
            Some(&HotkeySignal {
                action: HotkeyAction::ToggleOff,
                pressed: false
            })
        );
        // Ctrl+Escape (reserved by Windows) does not match the plain Escape spec and is never swallowed.
        let mut st2 = HotkeyState::new();
        let mut out2 = Vec::new();
        st2.on_key(0x11, true, std::slice::from_ref(&spec), false, &mut |s| {
            out2.push(s)
        });
        assert!(
            !st2.on_key(0x1B, true, std::slice::from_ref(&spec), false, &mut |s| {
                out2.push(s)
            })
        );
        assert!(out2.is_empty());
        // Unrelated keys are untouched.
        let mut st3 = HotkeyState::new();
        let mut out3 = Vec::new();
        assert!(
            !st3.on_key(0x41, true, std::slice::from_ref(&spec), false, &mut |s| {
                out3.push(s)
            })
        );
        assert!(out3.is_empty());
    }

    #[test]
    fn manager_starts_and_never_intercepts_unmatched_keys() {
        // Integration-ish smoke test: starts the real hook thread, pushes a
        // config with no bindings, checks it shuts down cleanly.
        let manager = match HotkeyManager::start() {
            Ok(m) => m,
            Err(e) => {
                // Non-interactive CI sessions may not allow hooks; do not fake success silently.
                eprintln!("hotkey hook unavailable in this session: {e}");
                return;
            }
        };
        let s = HotkeysSettings {
            enabled: false,
            ..HotkeysSettings::default()
        };
        manager.set_config(build_hook_config(&s, ActivationMode::Hold, false, 60));
        std::thread::sleep(Duration::from_millis(80));
        assert!(manager.drain().is_empty());
        drop(manager);
    }
}

#[cfg(test)]
mod hook_lifecycle_tests {
    use super::*;

    #[test]
    fn adaptive_watchdog_cadence_is_fast_only_when_needed() {
        let idle_long_ago = Duration::from_secs(30);
        assert_eq!(
            adaptive_watchdog_interval_ms(false, false, idle_long_ago, 60),
            1000,
            "idle listener uses the slow health tick"
        );
        assert_eq!(
            adaptive_watchdog_interval_ms(false, false, Duration::from_millis(10), 60),
            20,
            "recent key press keeps the fast watchdog warm"
        );
        assert_eq!(
            adaptive_watchdog_interval_ms(true, false, idle_long_ago, 60),
            20,
            "active overlay uses the fast watchdog"
        );
        assert_eq!(
            adaptive_watchdog_interval_ms(false, true, idle_long_ago, 60),
            20,
            "latched shortcut uses the fast watchdog"
        );
    }

    #[test]
    fn escape_exit_is_combined_with_user_escape_bindings() {
        let base = vec![BindingSpec {
            action: HotkeyAction::Undo,
            chord: "Shift+Escape".parse().unwrap(),
            suppress: true,
        }];
        let mut scratch: SmallVec<[BindingSpec; 16]> = SmallVec::new();
        let plain = key_event_specs(&base, &mut scratch, true, false, 0x1B, false);
        assert_eq!(
            plain.len(),
            2,
            "plain Escape keeps the user specs and adds the built-in exit"
        );
        assert!(plain.iter().any(|s| s.action == HotkeyAction::ToggleOff));
        assert!(plain.iter().any(|s| s.action == HotkeyAction::Undo));
        // Own settings window, text capture and unrelated keys keep user specs only.
        assert_eq!(
            key_event_specs(&base, &mut scratch, true, false, 0x1B, true).len(),
            1
        );
        assert_eq!(
            key_event_specs(&base, &mut scratch, true, true, 0x1B, false).len(),
            1
        );
        assert_eq!(
            key_event_specs(&base, &mut scratch, true, false, 0x41, false).len(),
            1
        );
        // No Escape exit configured -> untouched.
        assert_eq!(
            key_event_specs(&base, &mut scratch, false, false, 0x1B, false).len(),
            1
        );
    }

    #[test]
    fn shift_escape_fires_the_user_binding_not_the_built_in_exit() {
        let specs = vec![
            BindingSpec {
                action: HotkeyAction::Undo,
                chord: "Shift+Escape".parse().unwrap(),
                suppress: true,
            },
            escape_exit_spec(),
        ];
        let mut st = HotkeyState::new();
        let mut out = Vec::new();
        st.on_key(0xA0, true, &specs, false, &mut |s| out.push(s)); // Shift down
        st.on_key(0x1B, true, &specs, false, &mut |s| out.push(s)); // Shift+Escape
        st.on_key(0x1B, false, &specs, false, &mut |s| out.push(s));
        st.on_key(0xA0, false, &specs, false, &mut |s| out.push(s));
        assert_eq!(
            out,
            vec![
                HotkeySignal {
                    action: HotkeyAction::Undo,
                    pressed: true
                },
                HotkeySignal {
                    action: HotkeyAction::Undo,
                    pressed: false
                },
            ]
        );
        // Plain Escape still triggers the built-in exit.
        out.clear();
        st.on_key(0x1B, true, &specs, false, &mut |s| out.push(s));
        st.on_key(0x1B, false, &specs, false, &mut |s| out.push(s));
        assert_eq!(
            out,
            vec![
                HotkeySignal {
                    action: HotkeyAction::ToggleOff,
                    pressed: true
                },
                HotkeySignal {
                    action: HotkeyAction::ToggleOff,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn hook_reinstall_is_periodic_and_bounded() {
        let t = Instant::now();
        assert!(!hook_reinstall_due(t, t));
        assert!(!hook_reinstall_due(
            t,
            t + HOOK_REINSTALL_INTERVAL - Duration::from_millis(1)
        ));
        assert!(hook_reinstall_due(t, t + HOOK_REINSTALL_INTERVAL));
        assert!(hook_reinstall_due(t, t + Duration::from_secs(600)));
        assert!(
            HOOK_REINSTALL_INTERVAL <= Duration::from_secs(10),
            "silently removed hooks must be reinstalled promptly"
        );
    }

    #[test]
    fn liveness_probe_is_a_real_round_trip_and_fails_after_shutdown() {
        let manager = match HotkeyManager::start() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("hotkey hook unavailable in this session: {e}");
                return;
            }
        };
        assert!(manager.probe(), "fresh hook thread must answer the probe");
        // Probing a non-existent window must report false, not hang.
        assert!(!ping_hook_thread(0));
        manager.shutdown();
        assert!(
            !manager.probe(),
            "a stopped hook thread must never be reported alive"
        );
    }

    #[test]
    fn signal_receiver_can_only_be_taken_once() {
        let manager = match HotkeyManager::start() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("hotkey hook unavailable in this session: {e}");
                return;
            }
        };
        let first = manager.take_receiver();
        assert!(first.is_some(), "the dispatcher gets the only receiver");
        assert!(
            manager.take_receiver().is_none(),
            "a second consumer must be refused"
        );
        assert!(manager.drain().is_empty());
    }
}
