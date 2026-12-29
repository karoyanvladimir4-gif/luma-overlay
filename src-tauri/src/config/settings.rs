//! The single source of truth for all user preferences. Every field here is
//! consumed by the runtime – there are no decorative settings.

use crate::drawing::objects::ToolKind;
use crate::drawing::shape_catalog::{ShapeAlgorithm, ShapeBaseId, ShapePower};
use crate::hotkeys::actions::{default_bindings, HotkeyAction};
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SETTINGS_VERSION: u32 = 2;
/// Number of recent colours kept in `drawing.recent_colors`.
pub const RECENT_COLORS_LIMIT: usize = 20;
/// Longest persisted `export.directory` we accept (characters).
pub const MAX_EXPORT_DIRECTORY_LEN: usize = 1024;
/// Longest persisted target-window title.
pub const MAX_TARGET_TITLE_LEN: usize = 512;
/// Longest persisted target-window process name.
pub const MAX_TARGET_PROCESS_LEN: usize = 512;
/// Longest persisted font family name.
pub const MAX_FONT_FAMILY_LEN: usize = 128;
/// Persisted panel/toolbar coordinates are clamped to ±this many pixels.
pub const MAX_SAVED_POSITION: f32 = 100_000.0;
/// Smart shape recognition: hold-still time before a drawn stroke turns into a
/// clean geometric shape. Default is the Apple Notes-like 600 ms; the slider
/// allows fine-tuning around the 500–700 ms sweet spot.
pub const DEFAULT_AUTO_SHAPE_HOLD_MS: u32 = 600;
pub const AUTO_SHAPE_HOLD_MIN_MS: u32 = 250;
pub const AUTO_SHAPE_HOLD_MAX_MS: u32 = 3000;
/// Hold time used by releases up to 1.2.1 (so old default configs migrate).
const LEGACY_AUTO_SHAPE_HOLD_MS: u32 = 4000;

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActivationMode {
    #[default]
    Hold,
    Toggle,
}

impl ActivationMode {
    pub fn label(self) -> &'static str {
        match self {
            ActivationMode::Hold => "Hold",
            ActivationMode::Toggle => "Toggle",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    #[default]
    Fullscreen,
    TargetWindow,
    FloatingPanel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MouseInteractionMode {
    #[default]
    Drawing,
    Selective,
    ClickThrough,
    Interactive,
    Locked,
}

impl MouseInteractionMode {
    pub fn label(self) -> &'static str {
        match self {
            MouseInteractionMode::Drawing => "Draw",
            MouseInteractionMode::Selective => "Selective",
            MouseInteractionMode::ClickThrough => "Click-through",
            MouseInteractionMode::Interactive => "Interactive",
            MouseInteractionMode::Locked => "Locked",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            MouseInteractionMode::Drawing => "The overlay captures the pointer everywhere so you can draw freely. Underlying apps do not receive clicks.",
            MouseInteractionMode::Selective => "Only existing annotations and the toolbar capture input; clicks on empty areas reach the app underneath.",
            MouseInteractionMode::ClickThrough => "All pointer input passes through the overlay to the apps below. Drawings stay visible.",
            MouseInteractionMode::Interactive => "Clicks are captured by the overlay but only select and transform existing objects. New strokes are not started.",
            MouseInteractionMode::Locked => "The overlay captures and blocks pointer input without changing anything. Release with the mode hotkey.",
        }
    }

    /// Cycle order used by the "Cycle mouse mode" hotkey.
    pub fn next(self) -> Self {
        match self {
            MouseInteractionMode::Drawing => MouseInteractionMode::Selective,
            MouseInteractionMode::Selective => MouseInteractionMode::ClickThrough,
            MouseInteractionMode::ClickThrough => MouseInteractionMode::Interactive,
            MouseInteractionMode::Interactive => MouseInteractionMode::Locked,
            MouseInteractionMode::Locked => MouseInteractionMode::Drawing,
        }
    }

    /// Modes where the overlay surface accepts pointer hit-testing at all.
    pub fn captures_pointer(self) -> bool {
        !matches!(self, MouseInteractionMode::ClickThrough)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BackdropMode {
    #[default]
    Transparent,
    Dim,
    Paper,
    /// Any colour chosen by the user (`overlay.backdrop_color`).
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MonitorSelection {
    #[default]
    All,
    Primary,
    Index(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolbarOrientation {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WheelMode {
    /// Scroll pans the canvas, Ctrl+scroll zooms.
    #[default]
    PanZoom,
    /// Scroll changes the active tool size.
    AdjustSize,
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CapsLockBehavior {
    /// The shortcut swallows Caps Lock so the OS state never changes.
    #[default]
    Intercept,
    /// Caps Lock is also delivered to Windows and keeps toggling the LED/state.
    Passthrough,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[default]
    Png,
    Jpeg,
    /// Lossless uncompressed bitmap, always opaque over the matte colour.
    Bmp,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Png => "png",
            ExportFormat::Jpeg => "jpg",
            ExportFormat::Bmp => "bmp",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExportScope {
    #[default]
    AllDisplays,
    SelectedRegion,
    PanelContent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    pub fn as_filter(self) -> &'static str {
        match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
            LogLevel::Trace => "trace",
        }
    }
}

/// High-level active-overlay rendering/animation profile. The mode changes
/// real runtime behaviour (animation cadence, adaptive quality, laser trail
/// density, cache/memory policy) and can be switched without a restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceMode {
    /// Lowest CPU/GPU/RAM use: 30 fps animation cap, lightest effects, coarse
    /// laser sampling, trimmed caches and quicker idle memory release.
    EnergySaver,
    /// Recommended: follows `target_fps`, full effects with adaptive quality
    /// reduction (and cosmetic frame coalescing) only when frames run long.
    #[default]
    Balanced,
    /// Highest smoothness: uses the display refresh rate when it is higher
    /// than `target_fps`, denser laser sampling and finer fade buckets; the
    /// adaptive governor trims overdraw but never halves the animation cadence.
    MaxPerformance,
}

impl PerformanceMode {
    pub fn label(self) -> &'static str {
        match self {
            PerformanceMode::EnergySaver => "Energy saver",
            PerformanceMode::Balanced => "Balanced",
            PerformanceMode::MaxPerformance => "Maximum performance",
        }
    }

    /// Effective animation/redraw cap for the active overlay.
    pub fn effective_fps(self, target_fps: u32, refresh_hz: u32) -> f64 {
        let target = (target_fps.clamp(15, 300)) as f64;
        let refresh = if (24..=1000).contains(&refresh_hz) {
            refresh_hz
        } else {
            60
        };
        match self {
            PerformanceMode::EnergySaver => target.min(30.0),
            PerformanceMode::Balanced => target,
            PerformanceMode::MaxPerformance => target.max(refresh as f64).min(300.0),
        }
    }

    /// Cosmetic effects (laser glow layers, supersampling) are always reduced.
    pub fn reduces_effects(self) -> bool {
        matches!(self, PerformanceMode::EnergySaver)
    }

    /// Whether the runtime's frame-time governor may engage for this mode.
    pub fn adaptive_governor(self) -> bool {
        !matches!(self, PerformanceMode::EnergySaver)
    }

    /// Balanced mode coalesces purely cosmetic animation frames to half
    /// cadence while the adaptive governor is active. Energy saver already runs
    /// at its (30 fps) animation cap; maximum performance never drops frames.
    pub fn coalesces_cosmetic_when_slow(self) -> bool {
        matches!(self, PerformanceMode::Balanced)
    }

    /// Energy saver anchors the next frame after the previous frame finished,
    /// so a busy device never spins rendering back-to-back frames.
    pub fn paces_after_completion(self) -> bool {
        matches!(self, PerformanceMode::EnergySaver)
    }

    /// Maximum number of live laser trail samples retained.
    pub fn laser_max_points(self) -> usize {
        match self {
            PerformanceMode::EnergySaver => 160,
            PerformanceMode::Balanced => 320,
            PerformanceMode::MaxPerformance => 512,
        }
    }

    /// Minimum pointer travel (physical px) between laser trail samples.
    pub fn laser_min_step_px(self) -> f32 {
        match self {
            PerformanceMode::EnergySaver => 4.0,
            PerformanceMode::Balanced => 1.5,
            PerformanceMode::MaxPerformance => 0.5,
        }
    }

    /// Fade gradient buckets used to batch laser trail strokes.
    pub fn laser_fade_buckets(self) -> usize {
        match self {
            PerformanceMode::EnergySaver => 5,
            PerformanceMode::Balanced => 12,
            PerformanceMode::MaxPerformance => 24,
        }
    }

    /// How long warm full-screen backings are kept after the overlay closes.
    pub fn idle_release_ms(self) -> f64 {
        match self {
            PerformanceMode::EnergySaver => 60_000.0,
            PerformanceMode::Balanced | PerformanceMode::MaxPerformance => 600_000.0,
        }
    }

    /// Thread-local path cache budget multiplier (derived render caches).
    pub fn path_cache_scale(self) -> f32 {
        match self {
            PerformanceMode::EnergySaver => 0.5,
            PerformanceMode::Balanced => 1.0,
            PerformanceMode::MaxPerformance => 1.25,
        }
    }
}

// ---------------------------------------------------------------------------
// Section structs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    /// Register Luma in HKCU Run so it starts with Windows.
    pub launch_at_startup: bool,
    /// Closing the main window keeps Luma in the notification area.
    pub close_to_tray: bool,
    /// Start without showing the main window (tray only).
    pub start_minimized: bool,
    /// Interface language: `"system"` or a code from `i18n::LANGUAGES`.
    pub ui_language: String,
    /// True once the first-run wizard was finished or skipped. 1.0.0 configs
    /// migrate as `true` so existing users are not interrupted.
    pub first_run_done: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            launch_at_startup: false,
            close_to_tray: true,
            start_minimized: false,
            ui_language: "system".into(),
            first_run_done: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TargetWindowInfo {
    /// Raw window handle value; only valid for the current Windows session.
    pub hwnd: i64,
    pub title: String,
    pub process: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FloatingPanelSettings {
    /// Top-left position in physical virtual-screen pixels. `None` = auto (centred).
    pub x: Option<f32>,
    pub y: Option<f32>,
    /// Physical pixel size of the panel window.
    pub width: f32,
    pub height: f32,
    /// Background opacity of the floating board (0.2 – 1.0).
    pub opacity: f32,
    /// Keep the board visible (click-through) when the overlay is inactive.
    pub pinned: bool,
    /// Draw the slim drag bar with pin and hide buttons inside the board.
    pub show_chrome: bool,
}

impl Default for FloatingPanelSettings {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: 960.0,
            height: 600.0,
            opacity: 0.94,
            pinned: false,
            show_chrome: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlaySettings {
    pub activation_mode: ActivationMode,
    pub display_mode: DisplayMode,
    pub monitor: MonitorSelection,
    pub backdrop: BackdropMode,
    /// Strength of Dim/Paper/Custom backdrops, 0.0 – 1.0.
    pub backdrop_intensity: f32,
    /// Fill colour used by `BackdropMode::Custom`.
    pub backdrop_color: String,
    /// Pointer behaviour while the overlay is active.
    pub interaction_mode: MouseInteractionMode,
    /// Application tracked in "Above app" mode.
    pub target: Option<TargetWindowInfo>,
    pub show_toolbar: bool,
    pub panel: FloatingPanelSettings,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            activation_mode: ActivationMode::Hold,
            display_mode: DisplayMode::Fullscreen,
            monitor: MonitorSelection::All,
            backdrop: BackdropMode::Transparent,
            backdrop_intensity: 0.32,
            backdrop_color: "#FFFFFF".into(),
            interaction_mode: MouseInteractionMode::Drawing,
            target: None,
            show_toolbar: true,
            panel: FloatingPanelSettings::default(),
        }
    }
}

/// Maximum number of saved tool presets (hotkeys Ctrl+1 … Ctrl+9 apply the
/// first nine slots while the overlay is active).
pub const MAX_TOOL_PRESETS: usize = 9;

/// A saved tool configuration: tool, colour, size, opacity and smoothing.
/// Applied with one click in the settings window or via the `Preset 1…9`
/// hotkeys while drawing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolPreset {
    pub name: String,
    pub tool: ToolKind,
    pub color: String,
    /// Stroke width in physical pixels (0.5 - 240).
    pub size: f32,
    /// Tool opacity (0.05 - 1.0).
    pub opacity: f32,
    /// Input smoothing (0 - 1).
    pub smoothing: f32,
}

impl Default for ToolPreset {
    fn default() -> Self {
        Self {
            name: "Preset".into(),
            tool: ToolKind::Pen,
            color: "#FF3B30".into(),
            size: 4.0,
            opacity: 0.95,
            smoothing: 0.45,
        }
    }
}

impl ToolPreset {
    fn sanitized(mut self, slot: usize) -> Self {
        self.name = sanitize_metadata_text(&self.name, 40);
        if self.name.trim().is_empty() {
            self.name = format!("Preset {}", slot + 1);
        }
        self.color = normalize_color(&self.color, "#FF3B30");
        self.size = clamp_finite(self.size, 0.5, 240.0, 4.0);
        self.opacity = clamp_finite(self.opacity, 0.05, 1.0, 0.95);
        self.smoothing = clamp_finite(self.smoothing, 0.0, 1.0, 0.45);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrawingSettings {
    pub tool: ToolKind,
    pub color: String,
    /// Stroke width in physical pixels (logical value scaled by monitor DPI at draw time? No: overlay works in physical pixels; size is physical at 100% zoom).
    pub size: f32,
    /// Tool opacity, 0.05 – 1.0.
    pub opacity: f32,
    /// Input smoothing / stabiliser strength, 0 – 1.
    pub smoothing: f32,
    pub tip: crate::drawing::objects::TipShape,
    /// Vary brush width with stroke speed.
    pub speed_sensitive: bool,
    pub fill_enabled: bool,
    pub fill_color: String,
    /// Corner radius for rounded rectangles, physical px.
    pub corner_radius: f32,
    /// Side count for the regular polygon shape (3 – 12).
    pub polygon_sides: u32,
    pub font_family: String,
    pub font_size: f32,
    pub font_bold: bool,
    pub text_align: TextAlign,
    pub grid_enabled: bool,
    pub grid_size: f32,
    /// Recent colour swatches, most recent first.
    pub recent_colors: Vec<String>,
    /// Clear the active canvas when the overlay is dismissed.
    pub clear_on_deactivate: bool,
    /// Auto-recognize a freehand stroke into a neat shape when the pointer is held still.
    pub auto_shape_enabled: bool,
    /// Hold time (milliseconds) before auto shape recognition triggers.
    pub auto_shape_hold_ms: u32,
    /// Smart-shape power mode: light / medium / ultra.
    pub shape_power: ShapePower,
    /// Smart-shape algorithm: geometric / vector_invariant / multi_candidate.
    pub shape_algo: ShapeAlgorithm,
    /// Smart-shape base: base_user_geometry / base_pro_invariant.
    pub shape_base: ShapeBaseId,
    /// Use stylus pressure (graphics tablets) to modulate stroke width.
    pub pen_pressure_enabled: bool,
    /// Exponent applied to raw pen pressure (1.0 linear, <1 softer, >1 firmer).
    pub pen_pressure_curve: f32,
    /// Snap shape endpoints to the alignment grid while drawing.
    pub snap_to_grid: bool,
    /// 1.2.0 tablet: turning the stylus around (eraser tip) erases temporarily.
    pub pen_eraser_tip: bool,
    /// 1.2.0 tablet: holding the stylus barrel/side button and dragging pans.
    pub pen_barrel_pan: bool,
    /// 1.2.0 tablet: tilting the stylus widens freehand strokes.
    pub pen_tilt_enabled: bool,
    /// 1.2.0 tablet: ignore finger touches while the pen is in range.
    pub pen_palm_rejection: bool,
    /// Saved one-click tool presets (slots 1–9 are bound to Ctrl+1 … Ctrl+9).
    pub tool_presets: Vec<ToolPreset>,
}

impl Default for DrawingSettings {
    fn default() -> Self {
        Self {
            tool: ToolKind::Pen,
            color: "#FF3B30".into(),
            size: 4.0,
            opacity: 0.95,
            smoothing: 0.45,
            tip: crate::drawing::objects::TipShape::Auto,
            speed_sensitive: true,
            fill_enabled: false,
            fill_color: "#FFD60A".into(),
            corner_radius: 18.0,
            polygon_sides: 5,
            font_family: "Segoe UI".into(),
            font_size: 28.0,
            font_bold: false,
            text_align: TextAlign::Left,
            grid_enabled: false,
            grid_size: 64.0,
            recent_colors: vec![
                "#FF3B30".into(),
                "#FFD60A".into(),
                "#34C759".into(),
                "#0A84FF".into(),
                "#FFFFFF".into(),
                "#1C1C1E".into(),
            ],
            clear_on_deactivate: false,
            auto_shape_enabled: true,
            auto_shape_hold_ms: DEFAULT_AUTO_SHAPE_HOLD_MS,
            shape_power: ShapePower::Medium,
            shape_algo: ShapeAlgorithm::VectorInvariant,
            shape_base: ShapeBaseId::BaseUserGeometry,
            pen_pressure_enabled: true,
            pen_pressure_curve: 1.0,
            snap_to_grid: false,
            pen_eraser_tip: true,
            pen_barrel_pan: true,
            pen_tilt_enabled: true,
            pen_palm_rejection: true,
            tool_presets: vec![
                ToolPreset {
                    name: "Red pen".into(),
                    tool: ToolKind::Pen,
                    color: "#FF3B30".into(),
                    size: 4.0,
                    opacity: 0.95,
                    smoothing: 0.45,
                },
                ToolPreset {
                    name: "Highlighter".into(),
                    tool: ToolKind::Highlighter,
                    color: "#FFD60A".into(),
                    size: 18.0,
                    opacity: 0.45,
                    smoothing: 0.3,
                },
                ToolPreset {
                    name: "Eraser".into(),
                    tool: ToolKind::Eraser,
                    color: "#FF3B30".into(),
                    size: 24.0,
                    opacity: 0.95,
                    smoothing: 0.45,
                },
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MouseSettings {
    pub wheel_mode: WheelMode,
    /// Ctrl + wheel zooms the canvas in PanZoom mode.
    pub ctrl_wheel_zoom: bool,
    pub zoom_sensitivity: f32,
    pub min_zoom: f32,
    pub max_zoom: f32,
    /// Middle mouse button drag pans the canvas.
    pub middle_button_pan: bool,
    /// Discard tiny accidental strokes / taps (touchpad tap-to-click).
    pub tap_guard_enabled: bool,
    pub tap_guard_distance: f32,
    pub tap_guard_time_ms: u32,
    /// Minimum pointer movement between captured stroke points (physical px).
    pub min_point_distance: f32,
    /// Two-finger scroll over the floating toolbar moves it.
    pub scroll_moves_toolbar: bool,
}

impl Default for MouseSettings {
    fn default() -> Self {
        Self {
            wheel_mode: WheelMode::PanZoom,
            ctrl_wheel_zoom: true,
            zoom_sensitivity: 1.0,
            min_zoom: 0.01,
            max_zoom: 32.0,
            middle_button_pan: true,
            tap_guard_enabled: true,
            tap_guard_distance: 3.0,
            tap_guard_time_ms: 220,
            min_point_distance: 0.5,
            scroll_moves_toolbar: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeysSettings {
    /// Master switch. When off no shortcut is intercepted or fired.
    pub enabled: bool,
    /// Canonical chord strings keyed by action. Missing / empty = unbound.
    pub bindings: BTreeMap<HotkeyAction, String>,
    pub capslock_behavior: CapsLockBehavior,
}

impl Default for HotkeysSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            bindings: default_bindings(),
            capslock_behavior: CapsLockBehavior::Intercept,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub theme: ThemeMode,
    pub accent: String,
    /// Background colour used by the Custom theme.
    pub custom_background: String,
    /// Card / surface colour used by the Custom theme.
    pub custom_surface: String,
    /// Corner radius scale for UI cards, toolbar and panel (0 – 24).
    pub radius: f32,
    /// Interface scale factor (0.85 – 1.25).
    pub ui_scale: f32,
    /// Toolbar icon scale factor (0.85 – 1.3).
    pub icon_scale: f32,
    /// Toolbar panel opacity (0.55 – 1.0).
    pub toolbar_opacity: f32,
    pub animations: bool,
    /// Animation speed multiplier (0.5 – 2.0).
    pub animation_speed: f32,
    pub toolbar_orientation: ToolbarOrientation,
    /// Toolbar top-left position in physical virtual-screen pixels. `None` = auto.
    pub toolbar_position: Option<[f32; 2]>,
    /// 1.2.0: show the Quick actions button/flyout in the overlay toolbar.
    pub toolbar_show_actions: bool,
    /// 1.2.0: show the A− / A+ text-size buttons directly on the toolbar.
    pub toolbar_show_font_controls: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            accent: "#0A84FF".into(),
            custom_background: "#F2F2F7".into(),
            custom_surface: "#FFFFFF".into(),
            radius: 14.0,
            ui_scale: 1.0,
            icon_scale: 1.0,
            toolbar_opacity: 1.0,
            animations: true,
            animation_speed: 1.0,
            toolbar_orientation: ToolbarOrientation::Horizontal,
            toolbar_position: None,
            toolbar_show_actions: true,
            toolbar_show_font_controls: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceSettings {
    /// Active-overlay animation/performance profile (energy / balanced / max).
    pub mode: PerformanceMode,
    /// Redraw cap; also used for laser / hover animations (30, 60, 120 or 300).
    pub target_fps: u32,
    /// Soft limit on undo snapshots per canvas (5 – 2000).
    pub max_undo_steps: usize,
    /// Memory budget for undo/redo snapshots per canvas (8 – 1024 MB). The
    /// oldest snapshots are dropped once either limit is exceeded.
    pub history_memory_mb: u32,
}

impl Default for PerformanceSettings {
    fn default() -> Self {
        Self {
            mode: PerformanceMode::Balanced,
            target_fps: 60,
            max_undo_steps: 200,
            history_memory_mb: 64,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportRegion {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    pub format: ExportFormat,
    pub scope: ExportScope,
    /// Output resolution multiplier (0.25 – 4.0).
    pub scale: f32,
    /// JPEG quality 1 – 100.
    pub jpeg_quality: u8,
    /// Keep the background transparent (PNG only).
    pub transparent_background: bool,
    /// Matte colour used for JPEG and for PNG when transparency is off.
    pub matte_color: String,
    /// Destination folder. Empty string = Pictures\Luma Overlay.
    pub directory: String,
    pub open_folder_after_export: bool,
    /// Region chosen on screen for the "Selected region" scope (desktop canvas coordinates).
    pub region: Option<ExportRegion>,
    /// PNG pixels-per-inch metadata written into a pHYs chunk (0 = omit).
    pub png_dpi: u32,
    /// Export file name template. Supported tokens: `{date}`, `{time}`,
    /// `{datetime}`, `{format}`, `{width}`, `{height}`, `{scale}`.
    pub filename_template: String,
    /// Put exports into `<folder>/<YYYY>/<YYYY-MM-DD>/` date subfolders.
    pub date_subfolders: bool,
    /// Burn a small caption strip into the bottom-right corner of exports.
    pub watermark_enabled: bool,
    /// Watermark caption. Tokens `{date}`, `{time}` and `{datetime}` expand
    /// like in the file name template.
    pub watermark_text: String,
    /// Also place Screenshot region captures on the clipboard.
    pub screenshot_copy_to_clipboard: bool,
}

pub const DEFAULT_WATERMARK_TEXT: &str = "Luma Overlay";
pub const MAX_WATERMARK_LEN: usize = 120;

/// Reset one named settings section to factory defaults in place. Returns
/// `false` for an unknown section name (nothing changes). The General section
/// keeps the interface language and the completed-wizard flag, matching the
/// full reset behaviour.
pub fn reset_settings_section_values(s: &mut AppSettings, section: &str) -> bool {
    match section {
        "general" => {
            let language = s.general.ui_language.clone();
            let first_run_done = s.general.first_run_done;
            s.general = GeneralSettings::default();
            s.general.ui_language = language;
            s.general.first_run_done = first_run_done;
        }
        "overlay" => s.overlay = OverlaySettings::default(),
        "drawing" => s.drawing = DrawingSettings::default(),
        "mouse" => s.mouse = MouseSettings::default(),
        "hotkeys" => s.hotkeys = HotkeysSettings::default(),
        "appearance" => s.appearance = AppearanceSettings::default(),
        "performance" => s.performance = PerformanceSettings::default(),
        "export" => s.export = ExportSettings::default(),
        "advanced" => s.advanced = AdvancedSettings::default(),
        _ => return false,
    }
    true
}

/// Parse a JSON settings profile exported by `export_settings_profile`.
/// Malformed files and profiles written by a newer schema are rejected.
pub fn parse_settings_profile(raw: &str) -> Result<AppSettings, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("The profile is not valid JSON: {e}"))?;
    let (imported, _migrated) = AppSettings::from_json_value(value)
        .map_err(|e| format!("Invalid settings profile: {e}"))?;
    Ok(imported)
}

pub const DEFAULT_FILENAME_TEMPLATE: &str = "Luma-{date}-{time}";
pub const MAX_FILENAME_TEMPLATE_LEN: usize = 96;
pub const PNG_DPI_CHOICES: [u32; 6] = [0, 72, 96, 150, 300, 600];
pub const DEFAULT_PNG_DPI: u32 = 96;

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            format: ExportFormat::Png,
            scope: ExportScope::AllDisplays,
            scale: 1.0,
            jpeg_quality: 92,
            transparent_background: true,
            matte_color: "#FFFFFF".into(),
            directory: String::new(),
            open_folder_after_export: false,
            region: None,
            png_dpi: DEFAULT_PNG_DPI,
            filename_template: DEFAULT_FILENAME_TEMPLATE.into(),
            date_subfolders: false,
            watermark_enabled: false,
            watermark_text: DEFAULT_WATERMARK_TEXT.into(),
            screenshot_copy_to_clipboard: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedSettings {
    pub log_level: LogLevel,
    pub log_to_file: bool,
    /// Polling interval for the hotkey watchdog. 0 disables polling (not recommended).
    pub hotkey_watchdog_ms: u32,
    /// How often the "Above app" overlay tracks the target window.
    pub window_tracking_interval_ms: u32,
    /// Delay after the last change before the crash-recovery autosave runs.
    pub autosave_debounce_ms: u32,
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self {
            log_level: LogLevel::Info,
            log_to_file: true,
            hotkey_watchdog_ms: 60,
            window_tracking_interval_ms: 33,
            autosave_debounce_ms: 3500,
        }
    }
}

// ---------------------------------------------------------------------------
// Root settings
// ---------------------------------------------------------------------------

/// Result of tolerant settings deserialization (see
/// [`AppSettings::from_json_value_lossy`]).
#[derive(Clone, Debug)]
pub struct DeserializedSettings {
    pub settings: AppSettings,
    pub migrated: bool,
    pub from_version: u32,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub version: u32,
    pub general: GeneralSettings,
    pub overlay: OverlaySettings,
    pub drawing: DrawingSettings,
    pub mouse: MouseSettings,
    pub hotkeys: HotkeysSettings,
    pub appearance: AppearanceSettings,
    pub performance: PerformanceSettings,
    pub export: ExportSettings,
    pub advanced: AdvancedSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            general: GeneralSettings::default(),
            overlay: OverlaySettings::default(),
            drawing: DrawingSettings::default(),
            mouse: MouseSettings::default(),
            hotkeys: HotkeysSettings::default(),
            appearance: AppearanceSettings::default(),
            performance: PerformanceSettings::default(),
            export: ExportSettings::default(),
            advanced: AdvancedSettings::default(),
        }
    }
}

/// Parse `#RGB`, `#RRGGBB` or `#RRGGBBAA` into sRGB bytes (alpha ignored).
pub fn parse_hex_color(input: &str) -> Option<[u8; 3]> {
    let s = input.trim().trim_start_matches('#');
    let hex = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let bytes = s.as_bytes();
    match bytes.len() {
        3 => {
            let r = hex(bytes[0])?;
            let g = hex(bytes[1])?;
            let b = hex(bytes[2])?;
            Some([r * 17, g * 17, b * 17])
        }
        6 | 8 => {
            let r = hex(bytes[0])? * 16 + hex(bytes[1])?;
            let g = hex(bytes[2])? * 16 + hex(bytes[3])?;
            let b = hex(bytes[4])? * 16 + hex(bytes[5])?;
            Some([r, g, b])
        }
        _ => None,
    }
}

/// Normalise any valid colour string to uppercase `#RRGGBB`, otherwise use `fallback`.
pub fn normalize_color(input: &str, fallback: &str) -> String {
    match parse_hex_color(input) {
        Some([r, g, b]) => format!("#{r:02X}{g:02X}{b:02X}"),
        None => fallback.to_string(),
    }
}

/// True for Windows device names (`CON`, `NUL`, `COM1` …) that must never be
/// used as a path component or passed to Explorer.
pub fn is_reserved_device_name(component: &str) -> bool {
    let base = component
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    match base.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        other => {
            let bytes = other.as_bytes();
            bytes.len() == 4
                && (other.starts_with("COM") || other.starts_with("LPT"))
                && (b'1'..=b'9').contains(&bytes[3])
        }
    }
}

/// True when `raw` is an absolute local drive path (`C:\…`) that contains no
/// UNC/device prefix, quotes, control characters, parent traversal or reserved
/// device components, and fits within `max_len` characters.
pub fn is_safe_local_absolute_path(raw: &str, max_len: usize) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.chars().count() > max_len {
        return false;
    }
    if s.chars().any(|c| c.is_control() || c == '"') {
        return false;
    }
    // UNC shares (`\\server\share`), device namespaces (`\\?\`, `\\.\`) and
    // forward-slash variants are all refused: opening them can leak NTLM
    // credentials or bypass normal path validation.
    if s.starts_with("\\\\") || s.starts_with("//") || s.starts_with("\\/") || s.starts_with("/\\")
    {
        return false;
    }
    let bytes = s.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !(bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return false;
    }
    for comp in s[2..].split(['\\', '/']) {
        if comp == ".." {
            return false;
        }
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp.ends_with('.') || comp.ends_with(' ') || is_reserved_device_name(comp) {
            return false;
        }
    }
    true
}

/// Strip control characters, trim and truncate to at most `max_chars`
/// characters (on a UTF-8 boundary).
pub fn sanitize_metadata_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

/// Sanitise a user-editable export file name template. Control characters,
/// path separators and characters Windows forbids in file names are removed;
/// an empty result falls back to [`DEFAULT_FILENAME_TEMPLATE`].
pub fn sanitize_filename_template(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .take(MAX_FILENAME_TEMPLATE_LEN)
        .collect();
    // Windows strips trailing dots/spaces from file names; drop them up front so
    // the template cannot silently collapse into a different name.
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']).trim();
    if trimmed.is_empty() {
        DEFAULT_FILENAME_TEMPLATE.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Validate a user-chosen export directory. Empty means "use the default
/// Pictures folder"; anything that is not an existing, safe, local absolute
/// directory falls back to empty.
pub fn sanitize_export_directory(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    if !is_safe_local_absolute_path(s, MAX_EXPORT_DIRECTORY_LEN) {
        return String::new();
    }
    match std::fs::metadata(std::path::Path::new(s)) {
        Ok(meta) if meta.is_dir() => s.to_string(),
        _ => String::new(),
    }
}

impl AppSettings {
    /// Clamp and repair values so malformed or hand-edited files can never
    /// break rendering, leak input or crash the app.
    pub fn sanitize(&mut self) {
        self.version = SETTINGS_VERSION;

        let g = &mut self.general;
        g.ui_language = if g.ui_language.trim().is_empty()
            || g.ui_language
                .trim()
                .eq_ignore_ascii_case(crate::i18n::SYSTEM)
        {
            crate::i18n::SYSTEM.to_string()
        } else {
            crate::i18n::normalize_code(&g.ui_language)
                .unwrap_or(crate::i18n::SYSTEM)
                .to_string()
        };

        self.overlay.backdrop_intensity =
            clamp_finite(self.overlay.backdrop_intensity, 0.0, 1.0, 0.32);
        self.overlay.backdrop_color = normalize_color(&self.overlay.backdrop_color, "#FFFFFF");
        if let Some(target) = &mut self.overlay.target {
            target.title = sanitize_metadata_text(&target.title, MAX_TARGET_TITLE_LEN);
            target.process = sanitize_metadata_text(&target.process, MAX_TARGET_PROCESS_LEN);
            // A target without a plausible handle or identity can never be
            // matched to a live window; drop it instead of persisting garbage.
            if target.hwnd <= 0 || (target.title.is_empty() && target.process.is_empty()) {
                self.overlay.target = None;
            }
        }

        let panel = &mut self.overlay.panel;
        panel.width = clamp_finite(panel.width, 240.0, 8000.0, 960.0);
        panel.height = clamp_finite(panel.height, 180.0, 8000.0, 600.0);
        panel.opacity = clamp_finite(panel.opacity, 0.2, 1.0, 0.9);
        panel.x = panel.x.and_then(|x| {
            x.is_finite()
                .then(|| x.clamp(-MAX_SAVED_POSITION, MAX_SAVED_POSITION))
        });
        panel.y = panel.y.and_then(|y| {
            y.is_finite()
                .then(|| y.clamp(-MAX_SAVED_POSITION, MAX_SAVED_POSITION))
        });

        let d = &mut self.drawing;
        d.color = normalize_color(&d.color, "#FF3B30");
        d.fill_color = normalize_color(&d.fill_color, "#FFD60A");
        d.size = clamp_finite(d.size, 0.5, 240.0, 4.0);
        d.opacity = clamp_finite(d.opacity, 0.05, 1.0, 0.95);
        d.smoothing = clamp_finite(d.smoothing, 0.0, 1.0, 0.45);
        d.corner_radius = clamp_finite(d.corner_radius, 0.0, 400.0, 18.0);
        d.polygon_sides = d.polygon_sides.clamp(3, 12);
        let family = sanitize_metadata_text(&d.font_family, MAX_FONT_FAMILY_LEN);
        d.font_family = if family.is_empty() {
            "Segoe UI".into()
        } else {
            family
        };
        d.font_size = clamp_finite(d.font_size, 8.0, 300.0, 28.0);
        d.grid_size = clamp_finite(d.grid_size, 16.0, 512.0, 64.0);
        d.tool_presets.truncate(MAX_TOOL_PRESETS);
        let presets = std::mem::take(&mut d.tool_presets);
        d.tool_presets = presets
            .into_iter()
            .enumerate()
            .map(|(i, p)| p.sanitized(i))
            .collect();
        d.auto_shape_hold_ms = d
            .auto_shape_hold_ms
            .clamp(AUTO_SHAPE_HOLD_MIN_MS, AUTO_SHAPE_HOLD_MAX_MS);
        d.pen_pressure_curve = clamp_finite(d.pen_pressure_curve, 0.3, 3.0, 1.0);
        d.recent_colors = d
            .recent_colors
            .iter()
            .filter_map(|c| parse_hex_color(c).map(|_| normalize_color(c, "#000000")))
            .take(RECENT_COLORS_LIMIT)
            .collect();
        // An explicitly cleared list stays empty: the UI offers "Clear", and
        // restoring defaults here would silently undo it. Fresh installs still
        // start with the defaults from `DrawingSettings::default()`.

        let m = &mut self.mouse;
        m.zoom_sensitivity = clamp_finite(m.zoom_sensitivity, 0.25, 3.0, 1.0);
        // "No limits" in practice: allow an extremely wide but finite/safe range.
        m.min_zoom = clamp_finite(m.min_zoom, 0.01, 1.0, 0.01);
        m.max_zoom = clamp_finite(m.max_zoom, 1.0, 100.0, 32.0);
        if m.min_zoom > m.max_zoom {
            m.min_zoom = 0.01;
            m.max_zoom = 32.0;
        }
        m.tap_guard_distance = clamp_finite(m.tap_guard_distance, 0.0, 40.0, 3.0);
        m.tap_guard_time_ms = m.tap_guard_time_ms.clamp(0, 2000);
        m.min_point_distance = clamp_finite(m.min_point_distance, 0.0, 8.0, 0.5);

        // Hotkey bindings: canonicalise valid shortcuts, drop garbage.
        let mut cleaned = BTreeMap::new();
        for (action, raw) in std::mem::take(&mut self.hotkeys.bindings) {
            if let Ok(chord) = raw.parse::<crate::hotkeys::chord::Chord>() {
                cleaned.insert(action, chord.to_string());
            }
        }
        self.hotkeys.bindings = cleaned;

        let a = &mut self.appearance;
        a.accent = normalize_color(&a.accent, "#0A84FF");
        a.custom_background = normalize_color(&a.custom_background, "#F2F2F7");
        a.custom_surface = normalize_color(&a.custom_surface, "#FFFFFF");
        a.radius = clamp_finite(a.radius, 0.0, 24.0, 14.0);
        a.ui_scale = clamp_finite(a.ui_scale, 0.85, 1.5, 1.0);
        a.icon_scale = clamp_finite(a.icon_scale, 0.85, 1.3, 1.0);
        a.toolbar_opacity = clamp_finite(a.toolbar_opacity, 0.55, 1.0, 1.0);
        a.animation_speed = clamp_finite(a.animation_speed, 0.5, 2.0, 1.0);
        if let Some(pos) = a.toolbar_position {
            if pos[0].is_finite() && pos[1].is_finite() {
                a.toolbar_position = Some([
                    pos[0].clamp(-MAX_SAVED_POSITION, MAX_SAVED_POSITION),
                    pos[1].clamp(-MAX_SAVED_POSITION, MAX_SAVED_POSITION),
                ]);
            } else {
                a.toolbar_position = None;
            }
        }

        // `performance.mode` is a closed enum: serde rejects unknown values and
        // the section fallback restores the default Balanced profile.
        self.performance.target_fps = match self.performance.target_fps {
            0..=35 => 30,
            36..=75 => 60,
            76..=144 => 120,
            _ => 300,
        };
        self.performance.max_undo_steps = self.performance.max_undo_steps.clamp(5, 2000);
        self.performance.history_memory_mb = self.performance.history_memory_mb.clamp(8, 1024);

        let e = &mut self.export;
        e.scale = clamp_finite(e.scale, 0.25, 4.0, 1.0);
        e.jpeg_quality = e.jpeg_quality.clamp(1, 100);
        e.matte_color = normalize_color(&e.matte_color, "#FFFFFF");
        e.directory = sanitize_export_directory(&e.directory);
        if !PNG_DPI_CHOICES.contains(&e.png_dpi) {
            e.png_dpi = DEFAULT_PNG_DPI;
        }
        e.filename_template = sanitize_filename_template(&e.filename_template);
        e.watermark_text = sanitize_metadata_text(&e.watermark_text, MAX_WATERMARK_LEN);
        if e.watermark_text.trim().is_empty() {
            e.watermark_text = DEFAULT_WATERMARK_TEXT.into();
        }
        if let Some(region) = &mut e.region {
            region.width = clamp_finite(region.width, 1.0, 100_000.0, 100.0);
            region.height = clamp_finite(region.height, 1.0, 100_000.0, 100.0);
            // Coordinates normally come from the on-screen selector, but
            // settings.json is user-editable: keep them finite and within a
            // sane range so a typo cannot produce an absurd capture rectangle.
            region.x = clamp_finite(region.x, -100_000.0, 100_000.0, 0.0);
            region.y = clamp_finite(region.y, -100_000.0, 100_000.0, 0.0);
        }

        let adv = &mut self.advanced;
        adv.hotkey_watchdog_ms = if adv.hotkey_watchdog_ms == 0 {
            0
        } else {
            adv.hotkey_watchdog_ms.clamp(20, 1000)
        };
        adv.window_tracking_interval_ms = adv.window_tracking_interval_ms.clamp(16, 250);
        adv.autosave_debounce_ms = adv.autosave_debounce_ms.clamp(500, 15000);
    }

    pub fn sanitized(mut self) -> Self {
        self.sanitize();
        self
    }

    /// Deserialize settings from an arbitrary JSON document, migrating older
    /// config layouts. Returns `(settings, migrated)` where `migrated` is true
    /// when the document was written by an older version (currently 1.0.0,
    /// `version: 1`) and should be re-saved.
    ///
    /// Migration 1.0.0 → 1.0.1 (config version 1 → 2):
    /// - every existing 1.0.0 field is preserved verbatim (same names/types);
    /// - new fields (`general.ui_language`, `general.first_run_done`,
    ///   `performance.history_memory_mb`) receive their defaults via serde;
    /// - `performance.max_undo_steps` keeps the user's value (its range only
    ///   widens, nothing is reduced);
    /// - `general.first_run_done` becomes `true` for legacy configs so an
    ///   existing user is not greeted by the first-run wizard after updating.
    pub fn from_json_value(value: serde_json::Value) -> Result<(Self, bool), serde_json::Error> {
        let parsed = Self::from_json_value_lossy(value)?;
        Ok((parsed.settings, parsed.migrated))
    }

    /// Tolerant variant of [`Self::from_json_value`]: each top-level section is
    /// parsed independently, and a section that fails to deserialize falls
    /// back to its default instead of discarding the whole file. Problems are
    /// reported as warnings in the result.
    pub fn from_json_value_lossy(
        value: serde_json::Value,
    ) -> Result<DeserializedSettings, serde_json::Error> {
        let serde_json::Value::Object(map) = value else {
            return Err(serde_json::Error::custom(
                "settings document must be a JSON object",
            ));
        };
        let from_version = map
            .get("version")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .min(u32::MAX as u64) as u32;
        if from_version > SETTINGS_VERSION {
            return Err(serde_json::Error::custom(
                "settings were written by a newer version of Luma Overlay",
            ));
        }
        let had_first_run = map
            .get("general")
            .and_then(|g| g.get("first_run_done"))
            .is_some();
        let mut warnings = Vec::new();
        fn section<T>(
            map: &serde_json::Map<String, serde_json::Value>,
            key: &str,
            warnings: &mut Vec<String>,
        ) -> T
        where
            T: serde::de::DeserializeOwned + Default,
        {
            match map.get(key) {
                None | Some(serde_json::Value::Null) => T::default(),
                Some(raw) => match serde_json::from_value::<T>(raw.clone()) {
                    Ok(v) => v,
                    Err(e) => {
                        warnings.push(format!(
                            "settings section `{key}` was invalid and was reset to defaults: {e}"
                        ));
                        T::default()
                    }
                },
            }
        }
        let mut settings = AppSettings {
            version: SETTINGS_VERSION,
            general: section(&map, "general", &mut warnings),
            overlay: section(&map, "overlay", &mut warnings),
            drawing: section(&map, "drawing", &mut warnings),
            mouse: section(&map, "mouse", &mut warnings),
            hotkeys: section(&map, "hotkeys", &mut warnings),
            appearance: section(&map, "appearance", &mut warnings),
            performance: section(&map, "performance", &mut warnings),
            export: section(&map, "export", &mut warnings),
            advanced: section(&map, "advanced", &mut warnings),
        };
        let migrated = from_version < SETTINGS_VERSION;
        if from_version < 2 && !had_first_run {
            settings.general.first_run_done = true;
        }
        // Older builds shipped with a 4000 ms default hold time. Move that
        // untouched default to the new 600 ms smart-shape hold so existing
        // users get the Notes-like gesture right after updating.
        if settings.drawing.auto_shape_hold_ms == LEGACY_AUTO_SHAPE_HOLD_MS {
            settings.drawing.auto_shape_hold_ms = DEFAULT_AUTO_SHAPE_HOLD_MS;
        }
        settings.sanitize();
        Ok(DeserializedSettings {
            settings,
            migrated,
            from_version,
            warnings,
        })
    }

    /// Record a used colour at the front of the recent swatches.
    pub fn remember_color(&mut self, color: &str) {
        let c = normalize_color(color, "#FF3B30");
        self.drawing
            .recent_colors
            .retain(|x| !x.eq_ignore_ascii_case(&c));
        self.drawing.recent_colors.insert(0, c);
        self.drawing.recent_colors.truncate(RECENT_COLORS_LIMIT);
    }
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_quick_action_settings_default_on_and_round_trip() {
        let s = AppSettings::default();
        assert!(s.appearance.toolbar_show_actions);
        assert!(s.appearance.toolbar_show_font_controls);
        let mut json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["appearance"]["toolbar_show_actions"], true);
        json["appearance"]["toolbar_show_actions"] = serde_json::json!(false);
        json["appearance"]["toolbar_show_font_controls"] = serde_json::json!(false);
        let mut parsed: AppSettings = serde_json::from_value(json).unwrap();
        parsed.sanitize();
        assert!(!parsed.appearance.toolbar_show_actions);
        assert!(!parsed.appearance.toolbar_show_font_controls);
        // Older settings without the new keys fall back to enabled.
        let old: AppSettings =
            serde_json::from_str(r#"{"appearance":{"toolbar_orientation":"vertical"}}"#).unwrap();
        assert!(old.appearance.toolbar_show_actions);
        assert!(old.appearance.toolbar_show_font_controls);
    }

    #[test]
    fn performance_mode_defaults_to_balanced_and_round_trips() {
        let s = AppSettings::default();
        assert_eq!(s.performance.mode, PerformanceMode::Balanced);
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["performance"]["mode"], "balanced");
        // Every mode serialises in snake_case and survives load/sanitize.
        for (mode, raw) in [
            (PerformanceMode::EnergySaver, "energy_saver"),
            (PerformanceMode::Balanced, "balanced"),
            (PerformanceMode::MaxPerformance, "max_performance"),
        ] {
            assert_eq!(serde_json::to_value(mode).unwrap(), raw);
            let mut parsed: AppSettings =
                serde_json::from_str(&format!(r#"{{"performance":{{"mode":"{raw}"}}}}"#)).unwrap();
            parsed.sanitize();
            assert_eq!(parsed.performance.mode, mode);
        }
        // Older configs without `performance.mode` default to Balanced.
        let old: AppSettings =
            serde_json::from_str(r#"{"performance":{"target_fps":120}}"#).unwrap();
        assert_eq!(old.performance.mode, PerformanceMode::Balanced);
        assert_eq!(old.performance.target_fps, 120);
    }

    #[test]
    fn performance_modes_have_distinct_runtime_profiles() {
        use PerformanceMode::*;
        assert_eq!(EnergySaver.effective_fps(120, 144), 30.0);
        assert_eq!(Balanced.effective_fps(120, 144), 120.0);
        assert_eq!(MaxPerformance.effective_fps(120, 144), 144.0);
        assert_eq!(MaxPerformance.effective_fps(60, 60), 60.0);
        assert!(EnergySaver.reduces_effects());
        assert!(!Balanced.reduces_effects());
        assert!(!MaxPerformance.reduces_effects());
        assert!(!EnergySaver.adaptive_governor());
        assert!(Balanced.adaptive_governor() && MaxPerformance.adaptive_governor());
        assert!(Balanced.coalesces_cosmetic_when_slow());
        assert!(!MaxPerformance.coalesces_cosmetic_when_slow());
        assert!(EnergySaver.paces_after_completion());
        assert!(!Balanced.paces_after_completion());
        assert!(EnergySaver.laser_max_points() < Balanced.laser_max_points());
        assert!(Balanced.laser_max_points() < MaxPerformance.laser_max_points());
        assert!(EnergySaver.idle_release_ms() < Balanced.idle_release_ms());
        assert!(EnergySaver.path_cache_scale() < Balanced.path_cache_scale());
    }

    #[test]
    fn defaults_are_sane_and_start_in_hold_mode() {
        let s = AppSettings::default();
        assert_eq!(s.overlay.activation_mode, ActivationMode::Hold);
        assert_eq!(s.overlay.display_mode, DisplayMode::Fullscreen);
        assert_eq!(
            s.hotkeys
                .bindings
                .get(&HotkeyAction::HoldActivate)
                .map(String::as_str),
            Some("F1")
        );
        assert_eq!(
            s.hotkeys
                .bindings
                .get(&HotkeyAction::ToggleActivate)
                .map(String::as_str),
            Some("F1")
        );
        let mut s2 = s.clone();
        s2.sanitize();
        assert_eq!(s, s2, "defaults must already be sanitized");
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let partial =
            r#"{ "overlay": { "activation_mode": "toggle" }, "drawing": { "size": 12.0 } }"#;
        let s: AppSettings = serde_json::from_str(partial).unwrap();
        assert_eq!(s.overlay.activation_mode, ActivationMode::Toggle);
        assert_eq!(s.drawing.size, 12.0);
        assert_eq!(s.drawing.color, "#FF3B30");
        assert_eq!(
            s.hotkeys
                .bindings
                .get(&HotkeyAction::Undo)
                .map(String::as_str),
            Some("Ctrl+Z")
        );
    }

    #[test]
    fn cleared_recent_colors_are_not_restored() {
        let mut s = AppSettings::default();
        assert!(
            !s.drawing.recent_colors.is_empty(),
            "fresh installs start with recent colours"
        );
        s.drawing.recent_colors.clear();
        s.sanitize();
        assert!(
            s.drawing.recent_colors.is_empty(),
            "an explicitly cleared list must stay empty"
        );
    }

    #[test]
    fn sanitize_clamps_invalid_values() {
        let mut s = AppSettings::default();
        s.drawing.color = "not-a-color".into();
        s.drawing.size = f32::NAN;
        s.drawing.opacity = 99.0;
        s.drawing.polygon_sides = 1;
        s.overlay.panel.width = -50.0;
        s.overlay.panel.opacity = 0.0;
        s.appearance.ui_scale = 10.0;
        s.appearance.accent = "#abc".into();
        s.performance.target_fps = 1000;
        s.performance.max_undo_steps = 0;
        s.export.scale = 100.0;
        s.export.jpeg_quality = 250;
        s.hotkeys
            .bindings
            .insert(HotkeyAction::Redo, "Ctrl+NotAKey".into());
        s.mouse.min_zoom = 3.0;
        s.mouse.max_zoom = 0.5;
        s.sanitize();
        assert_eq!(s.drawing.color, "#FF3B30");
        assert_eq!(s.drawing.size, 4.0);
        assert_eq!(s.drawing.opacity, 1.0);
        assert_eq!(s.drawing.polygon_sides, 3);
        assert_eq!(s.overlay.panel.width, 240.0);
        assert_eq!(s.overlay.panel.opacity, 0.2);
        assert_eq!(s.appearance.ui_scale, 1.5);
        assert_eq!(s.appearance.accent, "#AABBCC");
        assert_eq!(s.performance.target_fps, 300);
        assert_eq!(s.performance.max_undo_steps, 5);
        assert_eq!(s.export.scale, 4.0);
        assert_eq!(s.export.jpeg_quality, 100);
        assert!(!s.hotkeys.bindings.contains_key(&HotkeyAction::Redo));
        assert!(s.mouse.min_zoom <= s.mouse.max_zoom);
    }

    #[test]
    fn sanitize_keeps_120_and_300_fps_buckets() {
        let mut s = AppSettings::default();
        for (raw, expected) in [
            (30, 30),
            (60, 60),
            (120, 120),
            (144, 120),
            (145, 300),
            (300, 300),
            (1000, 300),
        ] {
            s.performance.target_fps = raw;
            s.sanitize();
            assert_eq!(s.performance.target_fps, expected, "raw={raw}");
        }
    }

    #[test]
    fn color_parsing_and_normalisation() {
        assert_eq!(parse_hex_color("#FF3B30"), Some([255, 59, 48]));
        assert_eq!(parse_hex_color("0a84ff"), Some([10, 132, 255]));
        assert_eq!(parse_hex_color("#abc"), Some([170, 187, 204]));
        assert_eq!(parse_hex_color("#11223344"), Some([17, 34, 51]));
        assert_eq!(parse_hex_color("#12"), None);
        assert_eq!(parse_hex_color("red"), None);
        assert_eq!(normalize_color(" #0a84ff ", "#000000"), "#0A84FF");
        assert_eq!(normalize_color("nope", "#123456"), "#123456");
    }

    #[test]
    fn remember_color_dedupes_and_caps() {
        let mut s = AppSettings::default();
        for i in 0..30 {
            s.remember_color(&format!("#{:06X}", i * 811));
        }
        assert_eq!(s.drawing.recent_colors.len(), 20);
        let last = s.drawing.recent_colors.last().cloned().unwrap();
        s.remember_color(&last);
        assert_eq!(s.drawing.recent_colors.len(), 20);
        assert_eq!(s.drawing.recent_colors[0], last);
        // normalize + dedupe is case-insensitive
        s.remember_color(&last.to_lowercase());
        assert_eq!(s.drawing.recent_colors.len(), 20);
        assert_eq!(
            s.drawing
                .recent_colors
                .iter()
                .filter(|c| c.eq_ignore_ascii_case(&last))
                .count(),
            1
        );
    }

    #[test]
    fn v1_config_migrates_to_v2_without_losing_settings() {
        // A realistic 1.0.0 settings document (version 1, no new fields).
        let legacy = serde_json::json!({
            "version": 1,
            "general": { "launch_at_startup": true, "close_to_tray": false, "start_minimized": true },
            "overlay": { "activation_mode": "toggle", "display_mode": "floating_panel", "backdrop": "dim", "backdrop_intensity": 0.5,
                "interaction_mode": "selective", "show_toolbar": false,
                "panel": { "x": 100.0, "y": 120.0, "width": 800.0, "height": 500.0, "opacity": 0.8, "pinned": true, "show_chrome": false } },
            "drawing": { "tool": "highlighter", "color": "#34C759", "size": 9.5, "grid_enabled": true, "recent_colors": ["#34C759", "#FFD60A"], "font_bold": true },
            "mouse": { "wheel_mode": "adjust_size", "tap_guard_enabled": false },
            "hotkeys": { "enabled": true, "capslock_behavior": "passthrough", "bindings": { "toggle_activate": "F8", "undo": "Ctrl+U" } },
            "appearance": { "theme": "light", "accent": "#FF9F0A", "radius": 20.0, "toolbar_orientation": "vertical", "toolbar_position": [300.0, 200.0] },
            "performance": { "target_fps": 120, "max_undo_steps": 250 },
            "export": { "format": "jpeg", "scope": "selected_region", "scale": 2.0, "jpeg_quality": 80,
                "region": { "x": 10.0, "y": 20.0, "width": 300.0, "height": 200.0 } },
            "advanced": { "log_level": "debug", "log_to_file": false, "hotkey_watchdog_ms": 45, "window_tracking_interval_ms": 50 }
        });
        let (s, migrated) = AppSettings::from_json_value(legacy).unwrap();
        assert!(migrated, "version 1 document must be reported as migrated");
        assert_eq!(s.version, SETTINGS_VERSION);
        assert_eq!(SETTINGS_VERSION, 2);
        // Old fields survive verbatim.
        assert!(s.general.launch_at_startup);
        assert!(!s.general.close_to_tray);
        assert!(s.general.start_minimized);
        assert_eq!(s.overlay.activation_mode, ActivationMode::Toggle);
        assert_eq!(s.overlay.display_mode, DisplayMode::FloatingPanel);
        assert_eq!(s.overlay.backdrop, BackdropMode::Dim);
        assert_eq!(s.overlay.panel.x, Some(100.0));
        assert!(s.overlay.panel.pinned);
        assert_eq!(s.drawing.color, "#34C759");
        assert_eq!(s.drawing.size, 9.5);
        assert!(s.drawing.font_bold);
        assert_eq!(
            s.drawing.recent_colors,
            vec!["#34C759".to_string(), "#FFD60A".to_string()]
        );
        assert_eq!(s.mouse.wheel_mode, WheelMode::AdjustSize);
        assert_eq!(s.hotkeys.capslock_behavior, CapsLockBehavior::Passthrough);
        assert_eq!(
            s.hotkeys
                .bindings
                .get(&HotkeyAction::ToggleActivate)
                .map(String::as_str),
            Some("F8")
        );
        assert_eq!(
            s.hotkeys
                .bindings
                .get(&HotkeyAction::Undo)
                .map(String::as_str),
            Some("Ctrl+U")
        );
        // Missing default bindings are NOT injected into a migrated config.
        assert!(!s.hotkeys.bindings.contains_key(&HotkeyAction::Redo));
        assert_eq!(s.appearance.theme, ThemeMode::Light);
        assert_eq!(
            s.appearance.toolbar_orientation,
            ToolbarOrientation::Vertical
        );
        assert_eq!(s.appearance.toolbar_position, Some([300.0, 200.0]));
        assert_eq!(s.performance.target_fps, 120);
        assert_eq!(s.performance.max_undo_steps, 250);
        assert_eq!(s.export.format, ExportFormat::Jpeg);
        assert_eq!(s.export.jpeg_quality, 80);
        assert!(s.export.region.is_some());
        assert_eq!(s.advanced.log_level, LogLevel::Debug);
        assert_eq!(s.advanced.hotkey_watchdog_ms, 45);
        // New fields get defaults; existing users skip the first-run wizard.
        assert_eq!(s.performance.history_memory_mb, 64);
        assert_eq!(s.general.ui_language, "system");
        assert!(s.general.first_run_done);
    }

    #[test]
    fn v2_config_keeps_first_run_flag_and_unknown_keys_do_not_break_migration() {
        let fresh = serde_json::json!({ "version": 2, "general": { "first_run_done": false, "ui_language": "ru" }, "future_section": { "x": 1 } });
        let (s, migrated) = AppSettings::from_json_value(fresh).unwrap();
        assert!(!migrated);
        assert!(!s.general.first_run_done);
        assert_eq!(s.general.ui_language, "ru");
        assert_eq!(
            s.performance.max_undo_steps,
            PerformanceSettings::default().max_undo_steps
        );

        // A legacy document that explicitly asked for the wizard keeps that value.
        let legacy_flag =
            serde_json::json!({ "version": 1, "general": { "first_run_done": false } });
        let (s2, migrated2) = AppSettings::from_json_value(legacy_flag).unwrap();
        assert!(migrated2);
        assert!(!s2.general.first_run_done);
        assert_eq!(s2.version, 2);
    }

    #[test]
    fn sanitize_repairs_language_history_and_limits() {
        let mut s = AppSettings::default();
        s.general.ui_language = "zh_CN".into();
        s.performance.max_undo_steps = 100_000;
        s.performance.history_memory_mb = 0;
        s.sanitize();
        assert_eq!(s.general.ui_language, "zh-CN");
        assert_eq!(s.performance.max_undo_steps, 2000);
        assert_eq!(s.performance.history_memory_mb, 8);

        s.general.ui_language = "klingon".into();
        s.performance.max_undo_steps = 1;
        s.performance.history_memory_mb = 100_000;
        s.sanitize();
        assert_eq!(s.general.ui_language, "system");
        assert_eq!(s.performance.max_undo_steps, 5);
        assert_eq!(s.performance.history_memory_mb, 1024);

        let mut many = AppSettings::default();
        many.drawing.recent_colors = (0..40).map(|i| format!("#{:06X}", i * 1000)).collect();
        many.sanitize();
        assert_eq!(many.drawing.recent_colors.len(), 20);
    }

    #[test]
    fn export_pipeline_fields_are_sanitized_and_round_trip() {
        let mut s = AppSettings::default();
        assert_eq!(s.export.format, ExportFormat::Png);
        assert_eq!(s.export.png_dpi, DEFAULT_PNG_DPI);
        assert_eq!(s.export.filename_template, DEFAULT_FILENAME_TEMPLATE);
        assert!(!s.export.date_subfolders);

        s.export.format = ExportFormat::Bmp;
        s.export.png_dpi = 123; // not an offered choice → default
        s.export.filename_template = "  bad/name:*?<>|.  ".into();
        s.export.date_subfolders = true;
        s.sanitize();
        assert_eq!(s.export.png_dpi, DEFAULT_PNG_DPI);
        assert_eq!(s.export.filename_template, "badname");
        assert_eq!(sanitize_filename_template("   "), DEFAULT_FILENAME_TEMPLATE);
        assert_eq!(
            sanitize_filename_template(&"x".repeat(200)).len(),
            MAX_FILENAME_TEMPLATE_LEN
        );

        let mut keep = AppSettings::default();
        keep.export.png_dpi = 300;
        keep.export.filename_template = "Lesson {date} {format}".into();
        keep.sanitize();
        assert_eq!(keep.export.png_dpi, 300);
        assert_eq!(keep.export.filename_template, "Lesson {date} {format}");

        // Unknown format strings reset the export section to its defaults
        // instead of breaking the whole settings load.
        let raw = serde_json::json!({ "export": { "format": "webp", "png_dpi": 600 } });
        let (parsed, _) = AppSettings::from_json_value(raw).unwrap();
        assert_eq!(parsed.export.format, ExportFormat::Png);
        assert_eq!(parsed.export.png_dpi, DEFAULT_PNG_DPI);

        // Round-trip of the new format and fields through JSON.
        let json = serde_json::to_string(&keep).unwrap();
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.export.png_dpi, 300);
        assert_eq!(back.export.filename_template, "Lesson {date} {format}");

        // Watermark and screenshot defaults + sanitisation.
        let mut wm = AppSettings::default();
        assert!(!wm.export.watermark_enabled);
        assert_eq!(wm.export.watermark_text, DEFAULT_WATERMARK_TEXT);
        assert!(wm.export.screenshot_copy_to_clipboard);
        wm.export.watermark_text = "  \u{0007}  ".into();
        wm.sanitize();
        assert_eq!(wm.export.watermark_text, DEFAULT_WATERMARK_TEXT);
        wm.export.watermark_text = format!("{}\u{0001}", "x".repeat(300));
        wm.sanitize();
        assert_eq!(wm.export.watermark_text.len(), MAX_WATERMARK_LEN);
    }

    #[test]
    fn tool_presets_are_sanitized_capped_and_have_defaults() {
        let mut s = AppSettings::default();
        assert!(!s.drawing.tool_presets.is_empty());
        assert!(s.drawing.tool_presets.len() <= MAX_TOOL_PRESETS);
        let before = s.drawing.tool_presets.clone();
        s.sanitize();
        assert_eq!(s.drawing.tool_presets, before, "valid defaults are stable");

        s.drawing.tool_presets = (0..20)
            .map(|i| ToolPreset {
                name: format!("  P{i}\u{0007}  "),
                tool: ToolKind::Highlighter,
                color: "nope".into(),
                size: 9999.0,
                opacity: -1.0,
                smoothing: 9.0,
            })
            .collect();
        s.sanitize();
        assert_eq!(s.drawing.tool_presets.len(), MAX_TOOL_PRESETS);
        let p = &s.drawing.tool_presets[0];
        assert_eq!(p.name, "P0");
        assert_eq!(p.color, "#FF3B30");
        assert_eq!(p.size, 240.0);
        assert_eq!(p.opacity, 0.05);
        assert_eq!(p.smoothing, 1.0);
        assert_eq!(p.tool, ToolKind::Highlighter);

        let mut unnamed = AppSettings::default();
        unnamed.drawing.tool_presets = vec![ToolPreset {
            name: "   ".into(),
            ..ToolPreset::default()
        }];
        unnamed.sanitize();
        assert_eq!(unnamed.drawing.tool_presets[0].name, "Preset 1");
    }

    #[test]
    fn section_reset_only_touches_the_named_section() {
        let mut s = AppSettings::default();
        s.general.ui_language = "de".into();
        s.general.first_run_done = true;
        s.general.close_to_tray = false;
        s.drawing.size = 33.0;
        s.export.format = ExportFormat::Bmp;

        assert!(!reset_settings_section_values(&mut s, "nope"));
        assert!(reset_settings_section_values(&mut s, "drawing"));
        assert_eq!(s.drawing.size, DrawingSettings::default().size);
        // Other pages keep their values.
        assert_eq!(s.export.format, ExportFormat::Bmp);
        assert!(!s.general.close_to_tray);

        assert!(reset_settings_section_values(&mut s, "export"));
        assert_eq!(s.export.format, ExportFormat::Png);
        assert!(reset_settings_section_values(&mut s, "general"));
        assert!(s.general.close_to_tray);
        assert_eq!(
            s.general.ui_language, "de",
            "language survives a General reset"
        );
        assert!(s.general.first_run_done, "wizard is not replayed");
    }

    #[test]
    fn settings_profile_parses_exported_json_and_rejects_future_versions() {
        let mut s = AppSettings::default();
        s.general.ui_language = "fr".into();
        s.drawing.size = 12.5;
        s.export.format = ExportFormat::Bmp;
        s.export.png_dpi = 300;
        let raw = serde_json::to_string_pretty(&s).unwrap();
        let parsed = parse_settings_profile(&raw).unwrap();
        assert_eq!(parsed.general.ui_language, "fr");
        assert_eq!(parsed.drawing.size, 12.5);
        assert_eq!(parsed.export.format, ExportFormat::Bmp);
        assert_eq!(parsed.export.png_dpi, 300);

        assert!(parse_settings_profile("not json").is_err());
        let future = serde_json::json!({ "version": 9999 });
        assert!(parse_settings_profile(&future.to_string()).is_err());
        // A partial profile fills missing sections with defaults.
        let partial = parse_settings_profile(r#"{"drawing":{"size":20.0}}"#).unwrap();
        assert_eq!(partial.drawing.size, 20.0);
        assert_eq!(partial.export.filename_template, DEFAULT_FILENAME_TEMPLATE);
    }

    #[test]
    fn mouse_mode_cycle_visits_all_modes() {
        let mut m = MouseInteractionMode::Drawing;
        let mut seen = vec![m];
        for _ in 0..5 {
            m = m.next();
            seen.push(m);
        }
        assert_eq!(m, MouseInteractionMode::Drawing);
        assert_eq!(seen.len(), 6);
        assert!(seen.contains(&MouseInteractionMode::Selective));
        assert!(seen.contains(&MouseInteractionMode::ClickThrough));
        assert!(seen.contains(&MouseInteractionMode::Interactive));
        assert!(seen.contains(&MouseInteractionMode::Locked));
    }

    #[test]
    fn export_region_coordinates_are_finite_and_bounded() {
        let mut s = AppSettings::default();
        s.export.region = Some(ExportRegion {
            x: f32::INFINITY,
            y: -1e9,
            width: 0.0,
            height: f32::NAN,
        });
        s.sanitize();
        let r = s.export.region.expect("region kept");
        assert_eq!(r.x, 0.0);
        assert_eq!(r.y, -100_000.0);
        assert_eq!(r.width, 1.0);
        assert_eq!(r.height, 100.0);
        // Legitimate negative coordinates on a multi-monitor desktop survive.
        s.export.region = Some(ExportRegion {
            x: -1920.0,
            y: -120.0,
            width: 800.0,
            height: 600.0,
        });
        s.sanitize();
        let r = s.export.region.expect("region kept");
        assert_eq!(
            (r.x, r.y, r.width, r.height),
            (-1920.0, -120.0, 800.0, 600.0)
        );
    }

    #[test]
    fn backdrop_intensity_accepts_the_full_range() {
        let mut s = AppSettings::default();
        s.overlay.backdrop_intensity = 2.5;
        s.sanitize();
        assert_eq!(s.overlay.backdrop_intensity, 1.0);
        s.overlay.backdrop_intensity = -1.0;
        s.sanitize();
        assert_eq!(s.overlay.backdrop_intensity, 0.0);
        s.overlay.backdrop_intensity = f32::NAN;
        s.sanitize();
        assert_eq!(s.overlay.backdrop_intensity, 0.32);
    }

    #[test]
    fn settings_round_trip_json() {
        let mut s = AppSettings::default();
        s.overlay.activation_mode = ActivationMode::Toggle;
        s.drawing.tool = ToolKind::Highlighter;
        s.export.scope = ExportScope::SelectedRegion;
        s.export.region = Some(ExportRegion {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 200.0,
        });
        let json = serde_json::to_string(&s).unwrap();
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn sanitize_bounds_positions_and_metadata_strings() {
        let mut s = AppSettings::default();
        s.overlay.panel.x = Some(1e30);
        s.overlay.panel.y = Some(-1e30);
        s.appearance.toolbar_position = Some([f32::INFINITY, 2e30]);
        s.drawing.font_family = format!("{}\u{0007}bad", "F".repeat(500));
        s.overlay.target = Some(TargetWindowInfo {
            hwnd: 42,
            title: format!("{}\n{}", "T".repeat(900), "U".repeat(900)),
            process: format!("{}\t{}", "P".repeat(900), "Q".repeat(900)),
        });
        s.sanitize();
        assert_eq!(s.overlay.panel.x, Some(MAX_SAVED_POSITION));
        assert_eq!(s.overlay.panel.y, Some(-MAX_SAVED_POSITION));
        assert_eq!(s.appearance.toolbar_position, None);
        assert_eq!(s.drawing.font_family.chars().count(), MAX_FONT_FAMILY_LEN);
        let target = s.overlay.target.as_ref().expect("valid hwnd target stays");
        assert_eq!(target.title.chars().count(), MAX_TARGET_TITLE_LEN);
        assert_eq!(target.process.chars().count(), MAX_TARGET_PROCESS_LEN);
        assert!(!target.title.contains('\n') && !target.process.contains('\t'));

        // Invalid/empty targets are dropped instead of persisted.
        s.overlay.target = Some(TargetWindowInfo {
            hwnd: 0,
            title: "x".into(),
            process: "y".into(),
        });
        s.sanitize();
        assert!(s.overlay.target.is_none());
        s.overlay.target = Some(TargetWindowInfo {
            hwnd: 7,
            title: "  \n ".into(),
            process: String::new(),
        });
        s.sanitize();
        assert!(s.overlay.target.is_none());
    }

    #[test]
    fn sanitize_accepts_only_existing_safe_export_directories() {
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().to_string_lossy().to_string();
        let mut s = AppSettings::default();
        s.export.directory = format!("  {ok}  ");
        s.sanitize();
        assert_eq!(s.export.directory, ok);

        let long_bad = format!(r"C:\{}", "a".repeat(1500));
        for bad in [
            r"\\attacker\share",
            r"\\?\C:\Windows",
            r"C:\Windows\..\Windows",
            r#"C:\bad"quote"#,
            "C:\\bad\nline",
            r"relative\dir",
            "",
            long_bad.as_str(),
            r"C:\definitely-missing-luma-export",
        ] {
            s.export.directory = bad.to_string();
            s.sanitize();
            assert_eq!(s.export.directory, "", "must reject {bad:?}");
        }
    }

    #[test]
    fn tolerant_parsing_keeps_valid_sections_and_warns_about_bad_ones() {
        let value = serde_json::json!({
            "version": 2,
            "general": { "close_to_tray": false, "ui_language": "fr" },
            "drawing": { "size": "huge" },
            "hotkeys": { "enabled": false, "bindings": { "undo": "Ctrl+Z" } },
            "mouse": { "zoom_sensitivity": 2.0 }
        });
        let parsed = AppSettings::from_json_value_lossy(value).unwrap();
        assert_eq!(parsed.warnings.len(), 1, "{:?}", parsed.warnings);
        assert!(parsed.warnings[0].contains("drawing"));
        assert!(!parsed.settings.general.close_to_tray);
        assert_eq!(parsed.settings.general.ui_language, "fr");
        assert_eq!(parsed.settings.mouse.zoom_sensitivity, 2.0);
        assert!(!parsed.settings.hotkeys.enabled);
        assert_eq!(
            parsed
                .settings
                .hotkeys
                .bindings
                .get(&HotkeyAction::Undo)
                .map(String::as_str),
            Some("Ctrl+Z")
        );
        // The broken section fell back to its defaults.
        assert_eq!(
            parsed.settings.drawing.size,
            DrawingSettings::default().size
        );
        assert!(!parsed.migrated);
        assert_eq!(parsed.from_version, 2);

        // A non-object document is still an error.
        assert!(AppSettings::from_json_value_lossy(serde_json::json!([1, 2])).is_err());
        // A document from the future is refused instead of downgraded.
        assert!(AppSettings::from_json_value_lossy(serde_json::json!({
            "version": SETTINGS_VERSION + 1
        }))
        .is_err());
    }

    #[test]
    fn smart_shape_hold_defaults_to_notes_like_600ms_and_migrates_legacy_default() {
        let defaults = AppSettings::default();
        assert!(defaults.drawing.auto_shape_enabled);
        assert_eq!(
            defaults.drawing.auto_shape_hold_ms,
            DEFAULT_AUTO_SHAPE_HOLD_MS
        );
        assert!(
            (500..=700).contains(&defaults.drawing.auto_shape_hold_ms),
            "default hold window matches the 500–700 ms Apple Notes feel"
        );

        // The old 4000 ms default migrates to the new smart-shape default so
        // existing installations get the gesture immediately after updating.
        let (legacy, _) = AppSettings::from_json_value(serde_json::json!({
            "version": 2,
            "drawing": { "auto_shape_hold_ms": 4000 }
        }))
        .unwrap();
        assert_eq!(
            legacy.drawing.auto_shape_hold_ms,
            DEFAULT_AUTO_SHAPE_HOLD_MS
        );

        // A user-chosen hold time is preserved; out-of-range values clamp.
        let (custom, _) = AppSettings::from_json_value(serde_json::json!({
            "version": 2,
            "drawing": { "auto_shape_hold_ms": 1200 }
        }))
        .unwrap();
        assert_eq!(custom.drawing.auto_shape_hold_ms, 1200);
        let (low, _) = AppSettings::from_json_value(serde_json::json!({
            "version": 2,
            "drawing": { "auto_shape_hold_ms": 10 }
        }))
        .unwrap();
        assert_eq!(low.drawing.auto_shape_hold_ms, AUTO_SHAPE_HOLD_MIN_MS);
        let (high, _) = AppSettings::from_json_value(serde_json::json!({
            "version": 2,
            "drawing": { "auto_shape_hold_ms": 99999 }
        }))
        .unwrap();
        assert_eq!(high.drawing.auto_shape_hold_ms, AUTO_SHAPE_HOLD_MAX_MS);
    }

    #[test]
    fn shape_recognition_base_power_and_algo_settings_round_trip() {
        let defaults = AppSettings::default();
        assert_eq!(defaults.drawing.shape_power, ShapePower::Medium);
        assert_eq!(defaults.drawing.shape_algo, ShapeAlgorithm::VectorInvariant);
        assert_eq!(defaults.drawing.shape_base, ShapeBaseId::BaseUserGeometry);

        let (custom, _) = AppSettings::from_json_value(serde_json::json!({
            "version": 2,
            "drawing": {
                "shape_power": "ultra",
                "shape_algo": "multi_candidate",
                "shape_base": "base_pro_invariant"
            }
        }))
        .unwrap();
        assert_eq!(custom.drawing.shape_power, ShapePower::Ultra);
        assert_eq!(custom.drawing.shape_algo, ShapeAlgorithm::MultiCandidate);
        assert_eq!(custom.drawing.shape_base, ShapeBaseId::BaseProInvariant);
        let json = serde_json::to_string(&custom).unwrap();
        assert!(json.contains("\"shape_power\":\"ultra\""));
        assert!(json.contains("\"shape_algo\":\"multi_candidate\""));
        assert!(json.contains("\"shape_base\":\"base_pro_invariant\""));
        // Old configs without these fields fall back to defaults.
        let (old, _) = AppSettings::from_json_value(serde_json::json!({
            "version": 2,
            "drawing": { "auto_shape_hold_ms": 600 }
        }))
        .unwrap();
        assert_eq!(old.drawing.shape_power, ShapePower::Medium);
        assert_eq!(old.drawing.shape_algo, ShapeAlgorithm::VectorInvariant);
        assert_eq!(old.drawing.shape_base, ShapeBaseId::BaseUserGeometry);
    }
}
