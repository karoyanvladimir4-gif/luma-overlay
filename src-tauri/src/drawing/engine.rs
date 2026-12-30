//! The drawing engine: a headless, deterministic state machine that owns two
//! canvases (desktop + floating panel), tool parameters, selection, gestures,
//! text editing, view transforms and history. The overlay runtime feeds it
//! pointer events and renders its output; tests drive it directly.

use super::dirty::{copy_rect, IntRect};
use super::geometry::{distance_point_segment, rotate_point, Point, Rect};
use super::history::{History, SceneSnapshot};
use super::limits::*;
use super::objects::*;
use super::recognize::{recognize_detailed, RecognitionOutcome, RecognizeOptions, ShapeCandidate};
use super::renderer::{
    path_cache_stats, render_grid, render_laser, render_objects_layer_excluding,
    render_preview_object, render_scene_filtered, render_scene_spotlights, render_selection_ui,
    reset_preview_path_cache, set_path_cache_scale, set_render_quality, trim_path_caches,
    wrap_text, ChoiceVisual, Handle, LaserPoint, PathCacheStats, RenderCtx, RenderQuality,
    SelectionVisual, VertexVisual, CHOICE_FONT_PX, CHOICE_GAP, CHOICE_ITEM_H, CHOICE_MIN_W,
    CHOICE_PAD, CHOICE_TEXT_PAD, LASER_LIFETIME_MS,
};
use super::shape_catalog::{ShapeAlgorithm, ShapeBaseId, ShapePower};
use super::spatial::{SpatialBuildKey, SpatialIndex};
use super::stroke::StrokeSmoother;
use super::text::{next_grapheme_boundary, prev_grapheme_boundary, FontStore};
use crate::config::settings::{
    parse_hex_color, AppSettings, PerformanceMode, TextAlign, WheelMode,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;
use std::time::Instant;
use tracing::debug;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasKind {
    Desktop,
    Panel,
}

impl CanvasKind {
    pub fn label(self) -> &'static str {
        match self {
            CanvasKind::Desktop => "Desktop",
            CanvasKind::Panel => "Panel",
        }
    }
}

/// Text size bounds shared by the settings sanitiser, the engine and the
/// toolbar quick controls (physical px at 100% zoom).
pub const FONT_SIZE_MIN: f32 = 8.0;
pub const FONT_SIZE_MAX: f32 = 300.0;
/// Default text size used by the "reset font size" quick action.
pub const DEFAULT_FONT_SIZE: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub zoom: f32,
    pub offset: Point,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            offset: Point::new(0.0, 0.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// Captured screen pixels for the screenshot tool (straight RGBA, top-down).
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenCapture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Access to pixels underneath the overlay. Implemented with GDI in the
/// overlay runtime and with fakes in unit tests.
pub trait ScreenAccess {
    fn pick_color(&self, _screen_pt: Point) -> Option<[u8; 3]> {
        None
    }
    fn capture_region(&self, _screen_rect: Rect) -> Option<ScreenCapture> {
        None
    }
}

pub struct NoScreen;

impl ScreenAccess for NoScreen {}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenshotResult {
    pub region_canvas: Rect,
    pub region_screen: Rect,
    pub capture: ScreenCapture,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    DocumentChanged {
        canvas: CanvasKind,
    },
    ViewChanged {
        canvas: CanvasKind,
    },
    /// Tool-related parameters changed from inside the overlay (toolbar).
    ParamsChanged(Box<ToolParams>),
    TextEditingChanged(bool),
    Toast(String),
    ScreenshotCaptured(Box<ScreenshotResult>),
}

/// Live tool parameters mirrored into `AppSettings`.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolParams {
    pub tool: ToolKind,
    pub color: [u8; 3],
    pub size: f32,
    pub opacity: f32,
    pub smoothing: f32,
    pub tip: TipShape,
    pub speed_sensitive: bool,
    pub fill_enabled: bool,
    pub fill_color: [u8; 3],
    pub corner_radius: f32,
    pub polygon_sides: u32,
    pub font_family: String,
    pub font_size: f32,
    pub font_bold: bool,
    pub text_align: TextAlign,
    pub grid_enabled: bool,
    pub grid_size: f32,
    pub recent_colors: Vec<String>,
    pub tap_guard_enabled: bool,
    pub tap_guard_distance: f32,
    pub tap_guard_time_ms: u32,
    pub min_point_distance: f32,
    pub wheel_mode: WheelMode,
    pub ctrl_wheel_zoom: bool,
    pub zoom_sensitivity: f32,
    pub min_zoom: f32,
    pub max_zoom: f32,
    pub middle_button_pan: bool,
    pub max_undo_steps: usize,
    pub history_memory_bytes: usize,
    pub auto_shape_enabled: bool,
    pub auto_shape_hold_ms: u32,
    pub shape_power: ShapePower,
    pub shape_algo: ShapeAlgorithm,
    pub shape_base: ShapeBaseId,
    pub pen_pressure_enabled: bool,
    pub pen_pressure_curve: f32,
    pub snap_to_grid: bool,
    pub pen_eraser_tip: bool,
    pub pen_barrel_pan: bool,
    pub pen_tilt_enabled: bool,
    pub pen_palm_rejection: bool,
}

impl ToolParams {
    pub fn from_settings(s: &AppSettings) -> Self {
        let color = parse_hex_color(&s.drawing.color).unwrap_or([255, 59, 48]);
        let fill_color = parse_hex_color(&s.drawing.fill_color).unwrap_or([255, 214, 10]);
        Self {
            tool: s.drawing.tool,
            color,
            size: s.drawing.size,
            opacity: s.drawing.opacity,
            smoothing: s.drawing.smoothing,
            tip: s.drawing.tip,
            speed_sensitive: s.drawing.speed_sensitive,
            fill_enabled: s.drawing.fill_enabled,
            fill_color,
            corner_radius: s.drawing.corner_radius,
            polygon_sides: s.drawing.polygon_sides,
            font_family: s.drawing.font_family.clone(),
            font_size: s.drawing.font_size,
            font_bold: s.drawing.font_bold,
            text_align: s.drawing.text_align,
            grid_enabled: s.drawing.grid_enabled,
            grid_size: s.drawing.grid_size,
            recent_colors: s.drawing.recent_colors.clone(),
            tap_guard_enabled: s.mouse.tap_guard_enabled,
            tap_guard_distance: s.mouse.tap_guard_distance,
            tap_guard_time_ms: s.mouse.tap_guard_time_ms,
            min_point_distance: s.mouse.min_point_distance,
            wheel_mode: s.mouse.wheel_mode,
            ctrl_wheel_zoom: s.mouse.ctrl_wheel_zoom,
            zoom_sensitivity: s.mouse.zoom_sensitivity,
            min_zoom: s.mouse.min_zoom,
            max_zoom: s.mouse.max_zoom,
            middle_button_pan: s.mouse.middle_button_pan,
            max_undo_steps: s.performance.max_undo_steps,
            history_memory_bytes: (s.performance.history_memory_mb as usize)
                .saturating_mul(1024 * 1024)
                .max(1),
            auto_shape_enabled: s.drawing.auto_shape_enabled,
            auto_shape_hold_ms: s.drawing.auto_shape_hold_ms,
            shape_power: s.drawing.shape_power,
            shape_algo: s.drawing.shape_algo,
            shape_base: s.drawing.shape_base,
            pen_pressure_enabled: s.drawing.pen_pressure_enabled,
            pen_pressure_curve: s.drawing.pen_pressure_curve,
            snap_to_grid: s.drawing.snap_to_grid,
            pen_eraser_tip: s.drawing.pen_eraser_tip,
            pen_barrel_pan: s.drawing.pen_barrel_pan,
            pen_tilt_enabled: s.drawing.pen_tilt_enabled,
            pen_palm_rejection: s.drawing.pen_palm_rejection,
        }
    }

    /// Write every live tool parameter back into `settings`. Destructuring is
    /// exhaustive so a new `ToolParams` field cannot be forgotten here. This
    /// also covers parameters toggled from the overlay (pen pressure, auto
    /// shape, grid, snap) that the WebView settings UI does not send.
    /// Returns `true` when at least one stored value changed.
    pub fn apply_to_settings(&self, s: &mut AppSettings) -> bool {
        let ToolParams {
            tool,
            color,
            size,
            opacity,
            smoothing,
            tip,
            speed_sensitive,
            fill_enabled,
            fill_color,
            corner_radius,
            polygon_sides,
            font_family,
            font_size,
            font_bold,
            text_align,
            grid_enabled,
            grid_size,
            recent_colors,
            tap_guard_enabled,
            tap_guard_distance,
            tap_guard_time_ms,
            min_point_distance,
            wheel_mode,
            ctrl_wheel_zoom,
            zoom_sensitivity,
            min_zoom,
            max_zoom,
            middle_button_pan,
            max_undo_steps,
            history_memory_bytes,
            auto_shape_enabled,
            auto_shape_hold_ms,
            shape_power,
            shape_algo,
            shape_base,
            pen_pressure_enabled,
            pen_pressure_curve,
            snap_to_grid,
            pen_eraser_tip,
            pen_barrel_pan,
            pen_tilt_enabled,
            pen_palm_rejection,
        } = self;
        let mut changed = false;
        let d = &mut s.drawing;
        let color_hex = rgb_to_hex(*color);
        let fill_hex = rgb_to_hex(*fill_color);
        if !d.color.eq_ignore_ascii_case(&color_hex) {
            d.color = color_hex;
            changed = true;
        }
        if !d.fill_color.eq_ignore_ascii_case(&fill_hex) {
            d.fill_color = fill_hex;
            changed = true;
        }
        if d.tool != *tool {
            d.tool = *tool;
            changed = true;
        }
        if (d.size - *size).abs() > 0.005 {
            d.size = *size;
            changed = true;
        }
        if (d.opacity - *opacity).abs() > 0.002 {
            d.opacity = *opacity;
            changed = true;
        }
        if (d.smoothing - *smoothing).abs() > 0.002 {
            d.smoothing = *smoothing;
            changed = true;
        }
        if d.tip != *tip {
            d.tip = *tip;
            changed = true;
        }
        if d.speed_sensitive != *speed_sensitive {
            d.speed_sensitive = *speed_sensitive;
            changed = true;
        }
        if d.fill_enabled != *fill_enabled {
            d.fill_enabled = *fill_enabled;
            changed = true;
        }
        if (d.corner_radius - *corner_radius).abs() > 0.005 {
            d.corner_radius = *corner_radius;
            changed = true;
        }
        if d.polygon_sides != *polygon_sides {
            d.polygon_sides = *polygon_sides;
            changed = true;
        }
        if d.font_family != *font_family {
            d.font_family = font_family.clone();
            changed = true;
        }
        if (d.font_size - *font_size).abs() > 0.005 {
            d.font_size = *font_size;
            changed = true;
        }
        if d.font_bold != *font_bold {
            d.font_bold = *font_bold;
            changed = true;
        }
        if d.text_align != *text_align {
            d.text_align = *text_align;
            changed = true;
        }
        if d.grid_enabled != *grid_enabled {
            d.grid_enabled = *grid_enabled;
            changed = true;
        }
        if (d.grid_size - *grid_size).abs() > 0.005 {
            d.grid_size = *grid_size;
            changed = true;
        }
        if d.recent_colors != *recent_colors {
            d.recent_colors = recent_colors.clone();
            changed = true;
        }
        if d.auto_shape_enabled != *auto_shape_enabled {
            d.auto_shape_enabled = *auto_shape_enabled;
            changed = true;
        }
        if d.auto_shape_hold_ms != *auto_shape_hold_ms {
            d.auto_shape_hold_ms = *auto_shape_hold_ms;
            changed = true;
        }
        if d.shape_power != *shape_power {
            d.shape_power = *shape_power;
            changed = true;
        }
        if d.shape_algo != *shape_algo {
            d.shape_algo = *shape_algo;
            changed = true;
        }
        if d.shape_base != *shape_base {
            d.shape_base = *shape_base;
            changed = true;
        }
        if d.pen_pressure_enabled != *pen_pressure_enabled {
            d.pen_pressure_enabled = *pen_pressure_enabled;
            changed = true;
        }
        if (d.pen_pressure_curve - *pen_pressure_curve).abs() > 0.002 {
            d.pen_pressure_curve = *pen_pressure_curve;
            changed = true;
        }
        if d.snap_to_grid != *snap_to_grid {
            d.snap_to_grid = *snap_to_grid;
            changed = true;
        }
        if d.pen_eraser_tip != *pen_eraser_tip {
            d.pen_eraser_tip = *pen_eraser_tip;
            changed = true;
        }
        if d.pen_barrel_pan != *pen_barrel_pan {
            d.pen_barrel_pan = *pen_barrel_pan;
            changed = true;
        }
        if d.pen_tilt_enabled != *pen_tilt_enabled {
            d.pen_tilt_enabled = *pen_tilt_enabled;
            changed = true;
        }
        if d.pen_palm_rejection != *pen_palm_rejection {
            d.pen_palm_rejection = *pen_palm_rejection;
            changed = true;
        }

        let m = &mut s.mouse;
        if m.tap_guard_enabled != *tap_guard_enabled {
            m.tap_guard_enabled = *tap_guard_enabled;
            changed = true;
        }
        if (m.tap_guard_distance - *tap_guard_distance).abs() > 0.002 {
            m.tap_guard_distance = *tap_guard_distance;
            changed = true;
        }
        if m.tap_guard_time_ms != *tap_guard_time_ms {
            m.tap_guard_time_ms = *tap_guard_time_ms;
            changed = true;
        }
        if (m.min_point_distance - *min_point_distance).abs() > 0.002 {
            m.min_point_distance = *min_point_distance;
            changed = true;
        }
        if m.wheel_mode != *wheel_mode {
            m.wheel_mode = *wheel_mode;
            changed = true;
        }
        if m.ctrl_wheel_zoom != *ctrl_wheel_zoom {
            m.ctrl_wheel_zoom = *ctrl_wheel_zoom;
            changed = true;
        }
        if (m.zoom_sensitivity - *zoom_sensitivity).abs() > 0.002 {
            m.zoom_sensitivity = *zoom_sensitivity;
            changed = true;
        }
        if (m.min_zoom - *min_zoom).abs() > 1e-4 {
            m.min_zoom = *min_zoom;
            changed = true;
        }
        if (m.max_zoom - *max_zoom).abs() > 1e-4 {
            m.max_zoom = *max_zoom;
            changed = true;
        }
        if m.middle_button_pan != *middle_button_pan {
            m.middle_button_pan = *middle_button_pan;
            changed = true;
        }

        let p = &mut s.performance;
        if p.max_undo_steps != *max_undo_steps {
            p.max_undo_steps = *max_undo_steps;
            changed = true;
        }
        let memory_mb = (*history_memory_bytes / (1024 * 1024)).clamp(1, u32::MAX as usize) as u32;
        if p.history_memory_mb != memory_mb {
            p.history_memory_mb = memory_mb;
            changed = true;
        }
        changed
    }
}

pub struct Canvas {
    pub kind: CanvasKind,
    pub objects: Vec<Object>,
    pub history: History,
    pub next_id: u64,
    pub next_marker: u32,
    pub selected: Vec<u64>,
    pub view: View,
    /// Monotonic committed-scene revision. Bumped on every mutation that can
    /// change committed pixels; the render cache keys on this O(1) counter
    /// instead of re-hashing every object/stroke point each frame.
    pub revision: u64,
}

impl Canvas {
    pub fn new(kind: CanvasKind, history_limit: usize, history_memory_bytes: usize) -> Self {
        Self {
            kind,
            objects: Vec::new(),
            history: History::with_budget(history_limit, history_memory_bytes),
            next_id: 1,
            next_marker: 1,
            selected: Vec::new(),
            view: View::default(),
            revision: 1,
        }
    }

    #[inline]
    pub fn touch_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    fn find(&self, id: u64) -> Option<&Object> {
        self.objects.iter().find(|o| o.id == id)
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        id
    }

    /// True when `extra` more objects can be added without exceeding the
    /// per-canvas object budget or the JS-safe ID range.
    pub fn has_object_capacity(&self, extra: usize) -> bool {
        self.objects.len().saturating_add(extra) <= MAX_CANVAS_OBJECTS
            && self.next_id <= MAX_OBJECT_ID
    }

    /// Record an undo snapshot including the current marker counter (so
    /// "Clear all" → Undo restores numbering without duplicates).
    fn record_before(&mut self, before: Vec<Object>) {
        self.touch_revision();
        let next_marker = self.next_marker;
        self.history
            .record_scene(SceneSnapshot::new(before, next_marker));
    }
}

/// Total stroke + freeform points currently stored on a canvas.
fn canvas_points_used(c: &Canvas) -> usize {
    c.objects
        .iter()
        .map(|o| match &o.geometry {
            ObjectGeometry::Stroke(s) => s.points.len(),
            ObjectGeometry::Shape(ShapeData {
                geometry: ShapeGeometry::Freeform(pts),
                ..
            }) => pts.len(),
            _ => 0,
        })
        .fold(0usize, usize::saturating_add)
}

/// Total UTF-8 text bytes of text and sticky objects on a canvas.
fn canvas_text_used(c: &Canvas) -> usize {
    c.objects
        .iter()
        .map(|o| match &o.geometry {
            ObjectGeometry::Text(t) => t.text.len(),
            ObjectGeometry::Sticky(s) => s.text.len(),
            _ => 0,
        })
        .fold(0usize, usize::saturating_add)
}

/// Total embedded image payload bytes currently stored on one canvas.
fn canvas_image_bytes_used(c: &Canvas) -> usize {
    c.objects
        .iter()
        .map(|o| match &o.geometry {
            ObjectGeometry::Image(img) => img.payload_len(),
            _ => 0,
        })
        .fold(0usize, usize::saturating_add)
}

fn full_canvas_toast() -> EngineEvent {
    EngineEvent::Toast(format!(
        "Canvas is full ({MAX_CANVAS_OBJECTS} objects): delete something before adding more"
    ))
}

// ---------------------------------------------------------------------------
// Gesture state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct FreehandMeta {
    canvas: CanvasKind,
    kind: FreehandKind,
    color: [u8; 3],
    opacity: f32,
    width: f32,
    tip: TipShape,
    speed_sensitive: bool,
    seed: u32,
    power: ShapePower,
    algo: ShapeAlgorithm,
    base: ShapeBaseId,
}

/// Duration of the morph animation that turns the freehand stroke into the
/// recognised clean shape (milliseconds).
const SHAPE_MORPH_MS: f64 = 220.0;

struct FreehandG {
    meta: FreehandMeta,
    smoother: StrokeSmoother,
    last_significant_move_ms: f64,
    last_significant_pos: Point,
    recognized_preview: Option<Object>,
    /// Full recognition outcome (candidates, ambiguity) for the preview.
    recognized_outcome: Option<RecognitionOutcome>,
    /// Active stroke → shape morph animation; `None` before recognition and
    /// after the animation has finished (when `recognized_preview` is shown).
    morph: Option<ShapeMorph>,
    /// True once recognition ran for the current still-stroke position and
    /// found no clean shape. Prevents re-running recognition on every frame
    /// tick while the user keeps holding an unrecognisable scribble; reset as
    /// soon as the pointer moves significantly again.
    recognition_checked: bool,
}

/// Point-by-point morph from the drawn freehand stroke to the target shape's
/// outline. Advancing `sample(now)` moves every resampled stroke point along a
/// straight line toward its corresponding target point with ease-out easing.
struct ShapeMorph {
    from_points: Vec<StrokePoint>,
    to_points: Vec<Point>,
    meta: FreehandMeta,
    start_ms: f64,
}

impl ShapeMorph {
    fn new(from: &Object, to: &Object, meta: FreehandMeta, start_ms: f64) -> Option<Self> {
        let ObjectGeometry::Stroke(stroke) = &from.geometry else {
            return None;
        };
        let (dense, closed) = shape_outline_polyline(to)?;
        if dense.len() < 2 {
            return None;
        }
        let n = stroke.points.len().clamp(48, 128);
        let from_points = resample_stroke_open(&stroke.points, n);
        let to_points = if closed {
            align_closed_target(&from_points, &dense, n)
        } else {
            align_open_target(&from_points, &dense, n)
        };
        Some(Self {
            from_points,
            to_points,
            meta,
            start_ms,
        })
    }

    fn sample(&self, now_ms: f64) -> Object {
        let raw = ((now_ms - self.start_ms) / SHAPE_MORPH_MS).clamp(0.0, 1.0) as f32;
        let t = 1.0 - (1.0 - raw).powi(3);
        let mut points = Vec::with_capacity(self.from_points.len());
        for (a, b) in self.from_points.iter().zip(self.to_points.iter()) {
            points.push(StrokePoint::new(
                a.x + (b.x - a.x) * t,
                a.y + (b.y - a.y) * t,
                a.pressure + (1.0 - a.pressure) * t,
            ));
        }
        make_stroke_object(
            0,
            self.meta.kind,
            points,
            self.meta.color,
            self.meta.opacity,
            self.meta.width,
            self.meta.tip,
            self.meta.speed_sensitive,
            self.meta.seed,
        )
    }
}

#[derive(Clone)]
struct ShapeStyle {
    kind: ShapeKind,
    color: [u8; 3],
    opacity: f32,
    width: f32,
    fill: Option<[u8; 3]>,
    corner_radius: f32,
}

struct ShapeG {
    canvas: CanvasKind,
    style: ShapeStyle,
    start: Point,
    current: Point,
    polygon_sides: u32,
    /// Latest modifier state while dragging (Shift = constrain, Alt = from centre).
    mods: Mods,
}

struct MoveG {
    canvas: CanvasKind,
    start: Point,
    originals: Vec<Object>,
    /// `id → index in canvas.objects` for the moving selection (the scene
    /// order does not change during a drag, so indices stay valid).
    index: HashMap<u64, usize>,
    /// Last applied translation from the start point (used for in-place deltas).
    last: Point,
    before: Option<Vec<Object>>,
    dirty: bool,
    /// True when the moved objects are rendered as a dynamic overlay while the
    /// committed scene layer stays cached (no full-scene rebuild per frame).
    overlay_only: bool,
}

struct ResizeG {
    canvas: CanvasKind,
    handle: Handle,
    /// Index of the resized object in `canvas.objects`.
    index: usize,
    obj_start: Object,
    anchor_local: Point,
    anchor_world: Point,
    pivot_start: Point,
    rotation: f32,
    before: Option<Vec<Object>>,
    overlay_only: bool,
}

struct RotateG {
    canvas: CanvasKind,
    /// Index of the rotated object in `canvas.objects`.
    index: usize,
    obj_start: Object,
    pivot: Point,
    start_angle: f32,
    before: Option<Vec<Object>>,
    overlay_only: bool,
}

/// Objects being moved/resized/rotated: excluded from the cached committed
/// object layer and rendered in the dynamic overlay pass until the gesture
/// commits. This keeps interactive dragging smooth on complex scenes because
/// each frame only restores/repaints the moved objects' dirty rectangle.
struct TransformLayer {
    canvas: CanvasKind,
    /// Sorted object ids (binary-searchable) excluded from the committed layer.
    ids: Vec<u64>,
}

struct MarqueeG {
    canvas: CanvasKind,
    start: Point,
    current: Point,
    additive: bool,
    previous: Vec<u64>,
}

struct PanG {
    canvas: CanvasKind,
    start_screen: Point,
    start_offset: Point,
}

struct EraseG {
    canvas: CanvasKind,
    before: Option<Vec<Object>>,
    removed_any: bool,
}

struct StickyG {
    canvas: CanvasKind,
    start: Point,
    current: Point,
    color: [u8; 3],
    opacity: f32,
    text_size: f32,
}

struct SpotlightG {
    canvas: CanvasKind,
    start: Point,
    current: Point,
    opacity: f32,
    default_radius: f32,
}

struct RulerG {
    canvas: CanvasKind,
    start: Point,
    current: Point,
    color: [u8; 3],
    opacity: f32,
}

/// Screen-pixel movement before a press on the Freeform tool switches from
/// click-a-corner mode to drag-to-sketch (lasso) mode.
const FREEFORM_DRAG_THRESHOLD_PX: f32 = 5.0;
/// Screen-pixel snap radius around the first corner that closes the outline.
const FREEFORM_CLOSE_SNAP_PX: f32 = 11.0;
/// Screen-pixel grab radius of a selected freeform shape's corner handles.
const FREEFORM_VERTEX_HIT_PX: f32 = 9.0;
/// Upper bound on raw pointer samples kept while drag-sketching one shape
/// (the finished outline is simplified well below this).
const FREEFORM_MAX_DRAG_SAMPLES: usize = 2048;
/// Maximum corner count produced by simplifying a drag-sketched outline.
const FREEFORM_DRAG_MAX_VERTICES: usize = 96;

struct FreeformG {
    canvas: CanvasKind,
    /// Current outline points: clicked corners, or click corners plus the
    /// smoothed drag samples while `dragging` is active.
    points: Vec<Point>,
    hover: Point,
    style: ShapeStyle,
    /// Left button is currently held for this gesture.
    pressed: bool,
    /// Canvas position where the current press started.
    press_pos: Point,
    /// The gesture started with the current press (no earlier clicks).
    fresh: bool,
    /// A press turned into a drag-sketch stroke.
    dragging: bool,
    /// The finished outline came from a drag and should be simplified.
    dragged: bool,
    /// Corners placed before the current drag stroke started. Empty for a
    /// drag that started a brand-new shape.
    drag_base: Vec<Point>,
    smoother: Option<StrokeSmoother>,
    smoothing: f32,
    min_sample_dist: f32,
}

/// Drag of one corner handle of a selected freeform shape.
struct VertexG {
    canvas: CanvasKind,
    obj_id: u64,
    /// Index of the object in `canvas.objects`.
    index: usize,
    /// Starting object with any rotation baked into its vertices, so local
    /// coordinates equal world coordinates during the drag.
    obj_start: Object,
    vertex: usize,
    before: Option<Vec<Object>>,
    overlay_only: bool,
}

struct ScreenshotG {
    start: Point,
    current: Point,
}

enum Gesture {
    Freehand(FreehandG),
    Shape(ShapeG),
    Move(MoveG),
    Resize(ResizeG),
    Rotate(RotateG),
    Marquee(MarqueeG),
    Pan(PanG),
    Erase(EraseG),
    Sticky(StickyG),
    Spotlight(SpotlightG),
    Ruler(RulerG),
    Freeform(FreeformG),
    Vertex(VertexG),
    Screenshot(ScreenshotG),
}

enum EditTarget {
    Text { id: u64 },
    Sticky { id: u64 },
}

struct TextEdit {
    canvas: CanvasKind,
    target: EditTarget,
    is_new: bool,
    before_scene: Vec<Object>,
    original: Option<Object>,
    caret: usize,
}

/// Cursor shapes the runtime maps to Win32 system cursors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorHint {
    Arrow,
    Crosshair,
    IBeam,
    Move,
    ResizeNS,
    ResizeEW,
    ResizeNWSE,
    ResizeNESW,
    Hand,
    SizeAll,
}

fn resize_cursor(handle: Handle) -> CursorHint {
    match handle {
        Handle::TopLeft | Handle::BottomRight => CursorHint::ResizeNWSE,
        Handle::TopRight | Handle::BottomLeft => CursorHint::ResizeNESW,
        Handle::Top | Handle::Bottom => CursorHint::ResizeNS,
        Handle::Left | Handle::Right => CursorHint::ResizeEW,
        Handle::Rotate => CursorHint::Hand,
    }
}

/// Extra rendering switches supplied by the overlay runtime.
#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    pub now_ms: f64,
    pub show_interaction_ui: bool,
    pub allow_grid: bool,
    pub grid_light: bool,
    pub caret_visible: bool,
    pub accent: [u8; 3],
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            now_ms: 0.0,
            show_interaction_ui: true,
            allow_grid: true,
            grid_light: true,
            caret_visible: true,
            accent: [10, 132, 255],
        }
    }
}

pub struct Engine {
    pub params: ToolParams,
    pub desktop: Canvas,
    pub panel: Canvas,
    pub active: CanvasKind,
    /// Floating panel rectangle in screen-global physical pixels.
    pub panel_rect: Rect,
    fonts: Arc<FontStore>,
    clipboard: Vec<Object>,
    clipboard_source: Option<CanvasKind>,
    gesture: Option<Gesture>,
    preview: Option<Object>,
    laser: Vec<LaserPoint>,
    hover_canvas: Option<Point>,
    hover_screen: Option<Point>,
    text_edit: Option<TextEdit>,
    force_select: bool,
    tool_before_utility: Option<ToolKind>,
    last_down: Option<(PointerButton, Point, f64)>,
    seed_counter: u32,
    dirty: bool,
    /// Live stylus pressure from Windows pointer input (0.0..=1.0), if any.
    pen_pressure: Option<f32>,
    /// Live stylus tilt magnitude from Windows pointer input (0.0..=1.0).
    pen_tilt: Option<f32>,
    /// Adaptive quality: reduce cosmetic effects/preview resolution.
    reduce_effects: bool,
    /// Active performance profile (laser sampling, effect quality, caches).
    performance_mode: PerformanceMode,
    /// Objects rendered as a dynamic overlay during move/resize/rotate.
    transform_layer: Option<TransformLayer>,
    /// Cached committed scene layers for the last rendered surface.
    scene_cache: Option<SceneCache>,
    /// Opaque stamp of the runtime-painted backdrop; part of the cache key.
    backdrop_stamp: u64,
    /// Surface-local pixels of the dynamic overlays (preview/laser/selection)
    /// drawn on the previous frame. Only this rectangle is restored from the
    /// committed composite layer before the next overlay pass.
    prev_dynamic: IntRect,
    /// Stage timings and cache/dirty information of the most recent frame.
    render_stats: RenderStats,
    /// Lazily rebuilt spatial index (cached AABBs + uniform grid) keyed by the
    /// canvas revision; accelerates hit-testing, selection queries and culling.
    spatial: RefCell<Option<SpatialIndex>>,
    /// Recent recognised shape ids (newest last) for `multi_candidate` history.
    recent_shape_ids: Vec<String>,
    /// Ambiguous recognition popover: the committed object can be switched
    /// between the offered candidate shapes with one click.
    shape_choice: Option<ShapeChoiceState>,
}

/// State of the compact ambiguity popover shown after an ambiguous hold
/// recognition. Layout is computed in screen pixels around the anchor point.
#[derive(Clone, Debug)]
struct ShapeChoiceState {
    canvas: CanvasKind,
    object_id: u64,
    /// Anchor in canvas coordinates (bottom-left of the recognised shape).
    anchor: Point,
    candidates: Vec<ShapeCandidate>,
    selected: usize,
}

/// Per-frame diagnostics for the staged frame profiler: which cache layers
/// were rebuilt, how long each stage took, and the dirty rectangle presented.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RenderStats {
    pub cache_hit: bool,
    pub base_rebuilt: bool,
    pub objects_rebuilt: bool,
    pub composite_rebuilt: bool,
    pub spotlight_preview: bool,
    pub fingerprint_us: f32,
    pub raster_us: f32,
    pub copy_us: f32,
    pub overlay_us: f32,
    pub dirty_rect: IntRect,
    pub full_redraw: bool,
}

/// Layered committed-scene cache:
/// * `base` — runtime-painted backdrop + grid;
/// * `objects_layer` — transparent raster of committed non-spotlight objects;
/// * `pixmap` — composite (`base` + spotlights + `objects_layer`) used for
///   fast dirty-rect restores while a live preview/laser/selection is active.
///
/// Each layer has its own cache key so a backdrop/grid change does not
/// re-rasterise objects and a scene edit does not repaint the backdrop.
struct SceneCache {
    /// Composite key; kept for diagnostics/tests (`fingerprint`).
    fingerprint: u64,
    base_key: u64,
    objects_key: u64,
    composite_valid: bool,
    width: u32,
    height: u32,
    target_ptr: usize,
    pixmap: tiny_skia::Pixmap,
    base: tiny_skia::Pixmap,
    objects_layer: tiny_skia::Pixmap,
}

impl SceneCache {
    fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let pixmap = tiny_skia::Pixmap::new(width, height)?;
        let base = tiny_skia::Pixmap::new(width, height)?;
        let objects_layer = tiny_skia::Pixmap::new(width, height)?;
        Some(Self {
            fingerprint: 0,
            base_key: 0,
            objects_key: 0,
            composite_valid: false,
            width,
            height,
            target_ptr: 0,
            pixmap,
            base,
            objects_layer,
        })
    }
}

impl Engine {
    pub fn new(settings: &AppSettings, fonts: Arc<FontStore>) -> Self {
        let params = ToolParams::from_settings(settings);
        let limit = params.max_undo_steps;
        let budget = params.history_memory_bytes;
        set_path_cache_scale(settings.performance.mode.path_cache_scale());
        Self {
            params,
            desktop: Canvas::new(CanvasKind::Desktop, limit, budget),
            panel: Canvas::new(CanvasKind::Panel, limit, budget),
            active: CanvasKind::Desktop,
            panel_rect: Rect::from_xywh(200.0, 150.0, 960.0, 600.0),
            fonts,
            clipboard: Vec::new(),
            clipboard_source: None,
            gesture: None,
            preview: None,
            laser: Vec::new(),
            hover_canvas: None,
            hover_screen: None,
            text_edit: None,
            force_select: false,
            tool_before_utility: None,
            last_down: None,
            seed_counter: 0x51A7_0001,
            dirty: true,
            pen_pressure: None,
            pen_tilt: None,
            reduce_effects: false,
            performance_mode: settings.performance.mode,
            transform_layer: None,
            scene_cache: None,
            backdrop_stamp: 0,
            prev_dynamic: IntRect::EMPTY,
            render_stats: RenderStats::default(),
            spatial: RefCell::new(None),
            recent_shape_ids: Vec::new(),
            shape_choice: None,
        }
    }

    /// Opaque stamp describing the backdrop the runtime painted before calling
    /// `render_active`; any change invalidates the committed-scene cache.
    pub fn set_backdrop_stamp(&mut self, stamp: u64) {
        self.backdrop_stamp = stamp;
    }

    /// Release the cached committed-scene layers (called when the overlay is
    /// dismissed or under memory pressure so full-surface buffers do not
    /// linger while idle).
    pub fn drop_scene_cache(&mut self) {
        self.scene_cache = None;
        self.prev_dynamic = IntRect::EMPTY;
    }

    /// Stage diagnostics of the last `render_active*` call.
    pub fn last_render_stats(&self) -> RenderStats {
        self.render_stats
    }

    /// Per-kind path cache stats (current thread) for diagnostics/profiling.
    pub fn path_cache_stats(&self) -> PathCacheStats {
        path_cache_stats()
    }

    /// Drop all derived caches (path/text/spatial/cached scene layers) in
    /// response to OS memory pressure. Geometry and history are untouched.
    pub fn trim_caches(&mut self) {
        trim_path_caches();
        super::icons::clear_icon_cache();
        self.fonts.trim_caches();
        self.scene_cache = None;
        self.prev_dynamic = IntRect::EMPTY;
        self.spatial.borrow_mut().take();
    }

    /// Live laser point count (diagnostics/tests for mode-dependent sampling).
    pub fn laser_point_count(&self) -> usize {
        self.laser.len()
    }

    /// Borrowed spatial index maintained for the given canvas revision.
    fn spatial_query_rect(&self, canvas_kind: CanvasKind, rect: Rect) -> Vec<usize> {
        let canvas = self.canvas(canvas_kind);
        let key = SpatialBuildKey {
            canvas: match canvas_kind {
                CanvasKind::Desktop => 0,
                CanvasKind::Panel => 1,
            },
            revision: canvas.revision,
        };
        let mut cell = self.spatial.borrow_mut();
        if cell.as_ref().map(|i| i.key()) != Some(key) {
            *cell = Some(SpatialIndex::build(key, &canvas.objects));
        }
        cell.as_mut()
            .map(|i| i.query_rect(rect))
            .unwrap_or_default()
    }

    fn spatial_query_point(
        &self,
        canvas_kind: CanvasKind,
        point: Point,
        margin: f32,
    ) -> Vec<usize> {
        let canvas = self.canvas(canvas_kind);
        let key = SpatialBuildKey {
            canvas: match canvas_kind {
                CanvasKind::Desktop => 0,
                CanvasKind::Panel => 1,
            },
            revision: canvas.revision,
        };
        let mut cell = self.spatial.borrow_mut();
        if cell.as_ref().map(|i| i.key()) != Some(key) {
            *cell = Some(SpatialIndex::build(key, &canvas.objects));
        }
        cell.as_mut()
            .map(|i| i.query_point(point, margin))
            .unwrap_or_default()
    }

    /// Set the current stylus pressure (`None` for mouse/touch or on release).
    /// Freehand points are modulated by it so pen strokes react to pressure.
    pub fn set_pen_pressure(&mut self, pressure: Option<f32>) {
        self.pen_pressure = pressure
            .filter(|p| p.is_finite())
            .map(|p| p.clamp(0.05, 1.0));
    }

    pub fn pen_pressure(&self) -> Option<f32> {
        self.pen_pressure
    }

    /// Live stylus tilt magnitude (0 = upright, 1 = fully tilted), if any.
    pub fn set_pen_tilt(&mut self, tilt: Option<f32>) {
        self.pen_tilt = tilt.filter(|t| t.is_finite()).map(|t| t.clamp(0.0, 1.0));
    }

    pub fn pen_tilt(&self) -> Option<f32> {
        self.pen_tilt
    }

    /// Adaptive quality switch driven by the overlay runtime's frame-time
    /// governor: reduces cosmetic overdraw and text/sticky supersampling.
    pub fn set_reduce_effects(&mut self, reduced: bool) {
        self.reduce_effects = reduced;
    }

    /// Switch the active performance profile at runtime (no restart). Energy
    /// saver shrinks the derived path caches; maximum performance grows them
    /// slightly; balanced restores the standard budgets.
    pub fn set_performance_mode(&mut self, mode: PerformanceMode) {
        if self.performance_mode == mode {
            return;
        }
        self.performance_mode = mode;
        set_path_cache_scale(mode.path_cache_scale());
    }

    pub fn performance_mode(&self) -> PerformanceMode {
        self.performance_mode
    }

    /// Effective render quality for this frame: the adaptive switch or the
    /// energy profile reduces cosmetic effects, and the performance mode
    /// selects laser fade batching / glow layers.
    fn current_render_quality(&self) -> RenderQuality {
        let reduced = self.reduce_effects || self.performance_mode.reduces_effects();
        let buckets = if reduced {
            match self.performance_mode {
                PerformanceMode::EnergySaver => 5,
                PerformanceMode::Balanced => 6,
                PerformanceMode::MaxPerformance => 8,
            }
        } else {
            self.performance_mode.laser_fade_buckets()
        };
        RenderQuality {
            reduced_effects: reduced,
            laser_fade_buckets: buckets,
            laser_glow_layers: if reduced { 0 } else { 2 },
        }
    }

    /// Append a laser sample with mode-specific distance coalescing and cap.
    /// Raw pointer input can arrive at 1000 Hz; sampling every pixel would make
    /// the trail path needlessly dense without a visible difference. Samples
    /// closer than the mode's step are folded into the trail head (its position
    /// follows the cursor immediately) and a fresh trail vertex is committed at
    /// most every 16 ms so slow movement still leaves a continuous trail.
    fn push_laser_point(&mut self, x: f32, y: f32, now_ms: f64) {
        let mode = self.performance_mode;
        let min_step = mode.laser_min_step_px() / self.zoom().max(0.01);
        if let Some(last) = self.laser.last_mut() {
            let dx = x - last.x;
            let dy = y - last.y;
            if dx * dx + dy * dy < min_step * min_step && now_ms - last.time_ms < 16.0 {
                last.x = x;
                last.y = y;
                return;
            }
        }
        self.laser.push(LaserPoint {
            x,
            y,
            time_ms: now_ms,
        });
        self.trim_laser(now_ms);
    }

    /// Begin excluding moving/resized objects from the committed scene layer.
    /// Spotlight objects are not excluded because their dim/hole pass must be
    /// composited under all annotations; they keep the regular full-redraw path.
    fn begin_transform_layer(&mut self, canvas: CanvasKind, ids: &[u64]) -> bool {
        let has_spotlight = self
            .canvas(canvas)
            .objects
            .iter()
            .any(|o| ids.contains(&o.id) && matches!(o.geometry, ObjectGeometry::Spotlight(_)));
        if has_spotlight || ids.is_empty() {
            self.transform_layer = None;
            return false;
        }
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        self.transform_layer = Some(TransformLayer {
            canvas,
            ids: sorted,
        });
        self.dirty = true;
        true
    }

    /// Finish the transform overlay: the moved objects become part of the
    /// committed scene again, so bump the revision and rebuild the cache once.
    fn end_transform_layer(&mut self, canvas: CanvasKind) {
        if self
            .transform_layer
            .as_ref()
            .is_some_and(|t| t.canvas == canvas)
        {
            self.transform_layer = None;
            self.canvas_mut(canvas).touch_revision();
            self.dirty = true;
        }
    }

    /// Combined width multiplier for the current stylus sample: pressure curve
    /// (0.45 light … 1.3 firm) plus tilt widening (up to +35 % when fully
    /// tilted). Returns 1.0 for mouse/touch or disabled tablet features.
    /// Applied per sample by the stroke smoother so every point keeps the
    /// pressure/tilt it was drawn with. The formula lives in `crate::tablet`.
    fn pen_width_factor(&self) -> f32 {
        crate::tablet::width_factor(
            self.params.pen_pressure_enabled,
            self.pen_pressure,
            self.params.pen_pressure_curve,
            self.params.pen_tilt_enabled,
            self.pen_tilt,
        )
    }

    pub fn fonts(&self) -> &Arc<FontStore> {
        &self.fonts
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn mark_dirty(&mut self) {
        self.desktop.touch_revision();
        self.panel.touch_revision();
        self.dirty = true;
    }

    /// True while a live preview (in-progress stroke / shape / freeform) exists.
    pub fn has_preview(&self) -> bool {
        self.preview.is_some()
    }

    pub fn canvas(&self, kind: CanvasKind) -> &Canvas {
        match kind {
            CanvasKind::Desktop => &self.desktop,
            CanvasKind::Panel => &self.panel,
        }
    }

    pub fn canvas_mut(&mut self, kind: CanvasKind) -> &mut Canvas {
        match kind {
            CanvasKind::Desktop => &mut self.desktop,
            CanvasKind::Panel => &mut self.panel,
        }
    }

    pub fn active_canvas(&self) -> &Canvas {
        self.canvas(self.active)
    }

    fn active_canvas_mut(&mut self) -> &mut Canvas {
        let k = self.active;
        self.canvas_mut(k)
    }

    /// Screen-global position of the active canvas origin (canvas coordinate 0,0).
    pub fn active_origin(&self) -> Point {
        match self.active {
            CanvasKind::Desktop => Point::new(0.0, 0.0),
            CanvasKind::Panel => Point::new(self.panel_rect.x, self.panel_rect.y),
        }
    }

    pub fn screen_to_canvas(&self, screen: Point) -> Point {
        let view = self.active_canvas().view;
        let origin = self.active_origin();
        Point::new(
            (screen.x - origin.x - view.offset.x) / view.zoom,
            (screen.y - origin.y - view.offset.y) / view.zoom,
        )
    }

    pub fn canvas_to_screen(&self, canvas: Point) -> Point {
        let view = self.active_canvas().view;
        let origin = self.active_origin();
        Point::new(
            origin.x + view.offset.x + canvas.x * view.zoom,
            origin.y + view.offset.y + canvas.y * view.zoom,
        )
    }

    /// Visible canvas region for a surface covering `surface_rect` in screen pixels.
    pub fn visible_canvas_for(&self, surface_rect: Rect) -> Rect {
        let a = self.screen_to_canvas(Point::new(surface_rect.x, surface_rect.y));
        let b = self.screen_to_canvas(Point::new(surface_rect.right(), surface_rect.bottom()));
        Rect::from_points(a, b)
    }

    pub fn effective_tool(&self) -> ToolKind {
        if self.force_select {
            ToolKind::Select
        } else {
            self.params.tool
        }
    }

    pub fn set_force_select(&mut self, force: bool) -> Vec<EngineEvent> {
        if self.force_select == force {
            return Vec::new();
        }
        let mut events = Vec::new();
        if force {
            // Leaving a drawing gesture mid-flight: commit what is valid.
            events.extend(self.finish_gesture_gracefully(&NoScreen));
            events.extend(self.finish_text_edit(true));
        }
        self.force_select = force;
        events
    }

    pub fn is_text_editing(&self) -> bool {
        self.text_edit.is_some()
    }

    pub fn set_active_canvas(&mut self, kind: CanvasKind) -> Vec<EngineEvent> {
        if self.active == kind {
            return Vec::new();
        }
        self.shape_choice = None;
        let mut events = self.finish_text_edit(true);
        self.cancel_gesture();
        self.active = kind;
        self.hover_canvas = None;
        self.hover_screen = None;
        self.dirty = true;
        events.push(EngineEvent::DocumentChanged { canvas: kind });
        events
    }

    pub fn set_panel_rect(&mut self, rect: Rect) {
        self.panel_rect = rect;
        self.dirty = true;
    }

    pub fn has_animation(&self, now_ms: f64) -> bool {
        if matches!(&self.gesture, Some(Gesture::Freehand(g)) if g.morph.is_some()) {
            return true;
        }
        // Laser points are appended in chronological order and trimmed from
        // the front, so only the newest sample needs to be checked.
        self.laser
            .last()
            .is_some_and(|p| now_ms - p.time_ms < LASER_LIFETIME_MS)
    }

    pub fn is_text_blink_needed(&self) -> bool {
        self.text_edit.is_some()
    }

    /// Commit any in-flight text edit and discard transient previews (laser,
    /// hover, marquee). Called when the overlay is dismissed.
    pub fn on_deactivate(&mut self) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        events.extend(self.finish_text_edit(true));
        events.extend(self.finish_gesture_gracefully(&NoScreen));
        self.laser.clear();
        self.hover_canvas = None;
        self.hover_screen = None;
        self.preview = None;
        self.dirty = true;
        events
    }

    fn next_seed(&mut self) -> u32 {
        self.seed_counter = self
            .seed_counter
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        self.seed_counter
    }

    fn remember_color(&mut self, rgb: [u8; 3]) {
        let hex = rgb_to_hex(rgb);
        self.params
            .recent_colors
            .retain(|c| !c.eq_ignore_ascii_case(&hex));
        self.params.recent_colors.insert(0, hex);
        self.params
            .recent_colors
            .truncate(crate::config::settings::RECENT_COLORS_LIMIT);
    }

    // -----------------------------------------------------------------------
    // Parameters and tools
    // -----------------------------------------------------------------------

    pub fn update_params(&mut self, new_params: ToolParams) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        let tool_changed = new_params.tool != self.params.tool;
        if tool_changed {
            events.extend(self.on_tool_changed(new_params.tool));
        }
        let limit_changed = new_params.max_undo_steps != self.params.max_undo_steps;
        let budget_changed = new_params.history_memory_bytes != self.params.history_memory_bytes;
        self.params = new_params;
        if limit_changed {
            self.desktop.history.set_limit(self.params.max_undo_steps);
            self.panel.history.set_limit(self.params.max_undo_steps);
        }
        if budget_changed {
            self.desktop
                .history
                .set_memory_budget(self.params.history_memory_bytes);
            self.panel
                .history
                .set_memory_budget(self.params.history_memory_bytes);
        }
        self.dirty = true;
        events
    }

    fn on_tool_changed(&mut self, new_tool: ToolKind) -> Vec<EngineEvent> {
        self.shape_choice = None;
        let mut events = Vec::new();
        let old = self.params.tool;
        // Finish interactions that belong to the previous tool. A valid
        // in-progress freeform outline is committed here just like other
        // shapes, so picking another tool never discards it.
        events.extend(self.finish_gesture_gracefully(&NoScreen));
        events.extend(self.finish_text_edit(true));
        // Switching away from the laser pointer ends its translucent trail
        // immediately instead of leaving a fading ghost over the next tool.
        if new_tool != ToolKind::Laser && !self.laser.is_empty() {
            self.laser.clear();
            self.dirty = true;
        }
        if (new_tool == ToolKind::ColorPicker || new_tool == ToolKind::Screenshot)
            && !matches!(old, ToolKind::ColorPicker | ToolKind::Screenshot)
        {
            self.tool_before_utility = Some(old);
        }
        if !matches!(new_tool, ToolKind::Select) && self.effective_tool() != ToolKind::Select {
            self.active_canvas_mut().selected.clear();
        }
        events
    }

    pub fn set_tool(&mut self, tool: ToolKind) -> Vec<EngineEvent> {
        if self.params.tool == tool {
            return Vec::new();
        }
        let mut events = self.on_tool_changed(tool);
        self.params.tool = tool;
        self.remember_color(self.params.color);
        self.dirty = true;
        events.push(EngineEvent::ParamsChanged(Box::new(self.params.clone())));
        events
    }

    pub fn set_color(&mut self, rgb: [u8; 3]) -> Vec<EngineEvent> {
        if self.params.color == rgb {
            return Vec::new();
        }
        self.params.color = rgb;
        self.remember_color(rgb);
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    pub fn set_size(&mut self, size: f32) -> Vec<EngineEvent> {
        let size = size.clamp(0.5, 240.0);
        if (self.params.size - size).abs() < 1e-4 {
            return Vec::new();
        }
        self.params.size = size;
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    pub fn set_opacity(&mut self, opacity: f32) -> Vec<EngineEvent> {
        let opacity = opacity.clamp(0.05, 1.0);
        if (self.params.opacity - opacity).abs() < 1e-4 {
            return Vec::new();
        }
        self.params.opacity = opacity;
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    pub fn set_fill_enabled(&mut self, enabled: bool) -> Vec<EngineEvent> {
        if self.params.fill_enabled == enabled {
            return Vec::new();
        }
        self.params.fill_enabled = enabled;
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    /// Apply a saved tool preset atomically: tool (finishing any text edit via
    /// the normal tool-change path), colour, size, opacity and smoothing,
    /// followed by a single `ParamsChanged` event.
    pub fn apply_tool_preset(
        &mut self,
        tool: ToolKind,
        color: [u8; 3],
        size: f32,
        opacity: f32,
        smoothing: f32,
    ) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        if self.params.tool != tool {
            events.extend(self.on_tool_changed(tool));
            self.params.tool = tool;
        }
        self.params.color = color;
        self.params.size = size.clamp(0.5, 240.0);
        self.params.opacity = opacity.clamp(0.05, 1.0);
        self.params.smoothing = smoothing.clamp(0.0, 1.0);
        self.remember_color(color);
        self.dirty = true;
        events.push(EngineEvent::ParamsChanged(Box::new(self.params.clone())));
        events
    }

    pub fn toggle_grid(&mut self) -> Vec<EngineEvent> {
        self.params.grid_enabled = !self.params.grid_enabled;
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    pub fn toggle_pen_pressure(&mut self) -> Vec<EngineEvent> {
        self.params.pen_pressure_enabled = !self.params.pen_pressure_enabled;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    pub fn toggle_auto_shape(&mut self) -> Vec<EngineEvent> {
        self.params.auto_shape_enabled = !self.params.auto_shape_enabled;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    /// Set the text size (physical px, 8–300) for new text/sticky objects.
    /// While a text object or sticky note is being edited its size follows
    /// immediately, so the user can type and resize in the same gesture.
    pub fn set_font_size(&mut self, size: f32) -> Vec<EngineEvent> {
        if !size.is_finite() {
            return Vec::new();
        }
        let size = size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
        if (self.params.font_size - size).abs() < 1e-4 {
            return Vec::new();
        }
        self.params.font_size = size;
        let mut object_changed = false;
        if let Some(edit) = self.text_edit.as_ref() {
            let canvas = edit.canvas;
            let id = match edit.target {
                EditTarget::Text { id } | EditTarget::Sticky { id } => id,
            };
            if let Some(obj) = self
                .canvas_mut(canvas)
                .objects
                .iter_mut()
                .find(|o| o.id == id)
            {
                match &mut obj.geometry {
                    ObjectGeometry::Text(t) if (t.size - size).abs() > 1e-4 => {
                        t.size = size;
                        object_changed = true;
                    }
                    ObjectGeometry::Sticky(s) if (s.text_size - size).abs() > 1e-4 => {
                        s.text_size = size;
                        object_changed = true;
                    }
                    _ => {}
                }
            }
        }
        if object_changed {
            self.refresh_edit_object();
        }
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    /// Step the font size by `delta` px (clamped to the shared bounds).
    pub fn adjust_font_size(&mut self, delta: f32) -> Vec<EngineEvent> {
        self.set_font_size(self.params.font_size + delta)
    }

    pub fn set_font_bold(&mut self, bold: bool) -> Vec<EngineEvent> {
        if self.params.font_bold == bold {
            return Vec::new();
        }
        self.params.font_bold = bold;
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    pub fn toggle_font_bold(&mut self) -> Vec<EngineEvent> {
        self.set_font_bold(!self.params.font_bold)
    }

    pub fn set_text_align(&mut self, align: TextAlign) -> Vec<EngineEvent> {
        if self.params.text_align == align {
            return Vec::new();
        }
        self.params.text_align = align;
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    pub fn toggle_snap_to_grid(&mut self) -> Vec<EngineEvent> {
        self.params.snap_to_grid = !self.params.snap_to_grid;
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    /// Adjust input smoothing / stabiliser strength (0.0–1.0).
    pub fn adjust_smoothing(&mut self, delta: f32) -> Vec<EngineEvent> {
        if !delta.is_finite() {
            return Vec::new();
        }
        let next = (self.params.smoothing + delta).clamp(0.0, 1.0);
        if (self.params.smoothing - next).abs() < 1e-4 {
            return Vec::new();
        }
        self.params.smoothing = next;
        self.dirty = true;
        vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
    }

    /// True while the frame timer should keep calling `auto_shape_tick`:
    /// during a still-hold wait on a freehand stroke and while the stroke →
    /// shape morph animation is running. Once the shape preview is final (or
    /// the current still stroke was already checked and is not recognisable)
    /// no further timer ticks are needed until the pointer moves.
    pub fn wants_auto_shape_tick(&self) -> bool {
        matches!(
            &self.gesture,
            Some(Gesture::Freehand(g))
                if g.morph.is_some()
                    || (g.recognized_preview.is_none() && !g.recognition_checked)
        )
    }

    /// Timer-driven smart-shape check (called from the frame timer). While the
    /// user holds the pointer still at the end of a stroke the in-progress
    /// stroke is recognised without waiting for the next mouse move or for the
    /// button release; the original stroke then smoothly morphs into the
    /// clean shape preview. Releasing the button commits the final shape,
    /// moving on cancels the preview and continues freehand drawing.
    ///
    /// Returns the canvas whose preview changed, if any.
    pub fn auto_shape_tick(&mut self, now_ms: f64) -> Option<CanvasKind> {
        if !self.params.auto_shape_enabled {
            return None;
        }
        let hold_ms = self.params.auto_shape_hold_ms as f64;
        if hold_ms <= 0.0 {
            return None;
        }
        let history = self.recent_shape_ids.clone();
        let (canvas, frame, finished) = {
            let Gesture::Freehand(g) = self.gesture.as_mut()? else {
                return None;
            };
            let canvas = g.meta.canvas;
            if let Some(morph) = g.morph.as_ref() {
                let progress = ((now_ms - morph.start_ms) / SHAPE_MORPH_MS).clamp(0.0, 1.0);
                if progress >= 1.0 {
                    (canvas, g.recognized_preview.clone(), true)
                } else {
                    (canvas, Some(morph.sample(now_ms)), false)
                }
            } else {
                if g.recognized_preview.is_some()
                    || g.recognition_checked
                    || now_ms - g.last_significant_move_ms < hold_ms
                {
                    return None;
                }
                let pts = g.smoother.points().to_vec();
                let Some((obj, outcome)) = recognize_freehand(&pts, &g.meta, &history) else {
                    g.recognition_checked = true;
                    return None;
                };
                let from_obj = make_stroke_object(
                    0,
                    g.meta.kind,
                    pts,
                    g.meta.color,
                    g.meta.opacity,
                    g.meta.width,
                    g.meta.tip,
                    g.meta.speed_sensitive,
                    g.meta.seed,
                );
                let morph = ShapeMorph::new(&from_obj, &obj, g.meta, now_ms);
                let frame = morph
                    .as_ref()
                    .map(|m| m.sample(now_ms))
                    .unwrap_or_else(|| obj.clone());
                let finished = morph.is_none();
                g.recognized_preview = Some(obj);
                g.recognized_outcome = Some(outcome);
                g.morph = morph;
                (canvas, Some(frame), finished)
            }
        };
        if finished {
            if let Some(Gesture::Freehand(g)) = self.gesture.as_mut() {
                g.morph = None;
            }
        }
        if let Some(obj) = frame {
            self.preview = Some(obj);
            self.dirty = true;
            Some(canvas)
        } else {
            None
        }
    }

    /// Cycle through the recent colours (`step` +1 / -1), starting from the
    /// currently selected colour. Returns no events when the palette is empty.
    pub fn cycle_color(&mut self, step: i32) -> Vec<EngineEvent> {
        if self.params.recent_colors.is_empty() {
            return Vec::new();
        }
        let current = format!(
            "#{:02X}{:02X}{:02X}",
            self.params.color[0], self.params.color[1], self.params.color[2]
        );
        let len = self.params.recent_colors.len() as i32;
        let idx = self
            .params
            .recent_colors
            .iter()
            .position(|c| c.eq_ignore_ascii_case(&current))
            .map(|i| i as i32)
            .unwrap_or(-1);
        let next = (idx + step).rem_euclid(len) as usize;
        match parse_hex_color(&self.params.recent_colors[next]) {
            Some(rgb) => {
                // Do not reorder the palette here: cycling forward and back must
                // return to the same colour.
                self.params.color = rgb;
                self.dirty = true;
                vec![EngineEvent::ParamsChanged(Box::new(self.params.clone()))]
            }
            None => Vec::new(),
        }
    }

    /// Insert a shape of `kind` centred at `center` (canvas coordinates).
    pub fn insert_shape(&mut self, kind: ShapeKind, center: Point, size: f32) -> Vec<EngineEvent> {
        let size = size.clamp(24.0, 2000.0);
        let rect = Rect::from_xywh(center.x - size / 2.0, center.y - size / 2.0, size, size);
        let geom = gallery_geometry(kind, rect, self.params.polygon_sides);
        let (color, opacity, width, fill, corner, canvas) = (
            self.params.color,
            self.params.opacity,
            self.params.size,
            if self.params.fill_enabled && kind.is_closed() {
                Some(self.params.fill_color)
            } else {
                None
            },
            self.params.corner_radius,
            self.active,
        );
        let c = self.canvas_mut(canvas);
        if !c.has_object_capacity(1) {
            return vec![full_canvas_toast()];
        }
        let id = c.alloc_id();
        let obj = Object::new(
            id,
            ObjectGeometry::Shape(ShapeData {
                kind,
                geometry: geom,
                width,
                fill,
                corner_radius: corner,
            }),
            color,
            opacity,
        );
        let before = c.objects.clone();
        c.objects.push(obj);
        c.record_before(before);
        c.selected.clear();
        c.selected.push(id);
        self.dirty = true;
        vec![EngineEvent::DocumentChanged { canvas }]
    }

    /// Insert a validated base64 image payload centred on `center`. The image
    /// keeps its aspect ratio and is scaled down to fit within `max_extent`
    /// canvas pixels (never upscaled). Selection moves to the new image and
    /// the insertion is one undo step.
    pub fn insert_image(
        &mut self,
        data: String,
        width: u32,
        height: u32,
        center: Point,
        max_extent: f32,
    ) -> Vec<EngineEvent> {
        if let Err(e) = crate::drawing::images::validate_payload(&data, width, height) {
            return vec![EngineEvent::Toast(format!("Image not inserted: {e}"))];
        }
        let canvas = self.active;
        let fallback_color = self.params.color;
        let c = self.canvas_mut(canvas);
        if !c.has_object_capacity(1) {
            return vec![full_canvas_toast()];
        }
        if canvas_image_bytes_used(c).saturating_add(data.len()) > MAX_CANVAS_IMAGE_BYTES {
            return vec![EngineEvent::Toast(
                "Canvas image budget exceeded: delete an existing image first".into(),
            )];
        }
        let max_extent = if max_extent.is_finite() && max_extent > 32.0 {
            max_extent
        } else {
            640.0
        };
        let w0 = width as f32;
        let h0 = height as f32;
        let fit = (max_extent / w0.max(h0).max(1.0)).min(1.0);
        let w = (w0 * fit).max(8.0);
        let h = (h0 * fit).max(8.0);
        let rect = Rect::from_xywh(center.x - w / 2.0, center.y - h / 2.0, w, h);
        let id = c.alloc_id();
        let obj = Object::new(
            id,
            ObjectGeometry::Image(ImageData {
                rect,
                width,
                height,
                data,
            }),
            fallback_color,
            1.0,
        );
        let before = c.objects.clone();
        c.objects.push(obj);
        c.record_before(before);
        c.selected.clear();
        c.selected.push(id);
        self.dirty = true;
        vec![EngineEvent::DocumentChanged { canvas }]
    }

    /// Quick actions on the selection (all objects when nothing is selected).
    pub fn apply_selection_action(&mut self, action: SelectionAction) -> Vec<EngineEvent> {
        let canvas = self.active;
        let (corner_radius, polygon_sides) = (self.params.corner_radius, self.params.polygon_sides);
        let c = self.canvas_mut(canvas);
        if c.objects.is_empty() {
            return Vec::new();
        }
        let selected: std::collections::HashSet<u64> = if c.selected.is_empty() {
            c.objects.iter().map(|o| o.id).collect()
        } else {
            c.selected.iter().copied().collect()
        };
        let before = c.objects.clone();
        let mut changed = 0usize;
        match action {
            SelectionAction::BringToFront | SelectionAction::SendToBack => {
                let mut picked = Vec::new();
                let mut rest = Vec::new();
                for o in c.objects.drain(..) {
                    if selected.contains(&o.id) {
                        picked.push(o)
                    } else {
                        rest.push(o)
                    }
                }
                changed = picked.len();
                if action == SelectionAction::BringToFront {
                    rest.extend(picked);
                    c.objects = rest;
                } else {
                    picked.extend(rest);
                    c.objects = picked;
                }
            }
            SelectionAction::AlignLeft
            | SelectionAction::AlignCenter
            | SelectionAction::AlignRight
            | SelectionAction::AlignTop
            | SelectionAction::AlignMiddle
            | SelectionAction::AlignBottom
            | SelectionAction::DistributeHorizontal
            | SelectionAction::DistributeVertical => {
                changed = align_or_distribute(c, &selected, action);
            }
            SelectionAction::BringForward | SelectionAction::SendBackward => {
                // One z-order step per call, preserving the relative order of
                // multi-selected objects (bubble-sort style, into the selection).
                let n = c.objects.len();
                if action == SelectionAction::BringForward {
                    for i in (0..n.saturating_sub(1)).rev() {
                        if selected.contains(&c.objects[i].id)
                            && !selected.contains(&c.objects[i + 1].id)
                        {
                            c.objects.swap(i, i + 1);
                            changed += 1;
                        }
                    }
                } else {
                    for i in 1..n {
                        if selected.contains(&c.objects[i].id)
                            && !selected.contains(&c.objects[i - 1].id)
                        {
                            c.objects.swap(i - 1, i);
                            changed += 1;
                        }
                    }
                }
            }
            _ => {
                let mut points_used = canvas_points_used(c);
                for o in c.objects.iter_mut().filter(|o| selected.contains(&o.id)) {
                    let old_points = match &o.geometry {
                        ObjectGeometry::Stroke(s) => s.points.len(),
                        _ => 0,
                    };
                    // Budget for this object: per-stroke cap, the remaining
                    // canvas point budget plus the points this object already holds.
                    let allowance = MAX_CANVAS_POINTS
                        .saturating_sub(points_used)
                        .saturating_add(old_points)
                        .min(MAX_STROKE_POINTS);
                    if let Some((new_geom, rotation)) =
                        transformed_geometry(o, action, corner_radius, polygon_sides, allowance)
                    {
                        if let ObjectGeometry::Stroke(s) = &new_geom {
                            points_used = points_used
                                .saturating_sub(old_points)
                                .saturating_add(s.points.len());
                        }
                        o.geometry = new_geom;
                        if let Some(rot) = rotation {
                            o.rotation = rot;
                        }
                        changed += 1;
                    }
                }
            }
        }
        if changed == 0 {
            return Vec::new();
        }
        c.record_before(before);
        self.dirty = true;
        vec![EngineEvent::DocumentChanged { canvas }]
    }

    /// Snap a point to the alignment grid when snapping is on (used while
    /// drawing shapes so they line up exactly with grid lines).
    fn snap_to_grid(&self, p: Point) -> Point {
        if self.params.snap_to_grid && self.params.grid_enabled && self.params.grid_size > 0.5 {
            let g = self.params.grid_size;
            Point::new((p.x / g).round() * g, (p.y / g).round() * g)
        } else {
            p
        }
    }

    // -----------------------------------------------------------------------
    // View transform
    // -----------------------------------------------------------------------

    pub fn reset_view(&mut self) -> Vec<EngineEvent> {
        let canvas = self.active_canvas_mut();
        canvas.view = View::default();
        self.dirty = true;
        vec![EngineEvent::ViewChanged {
            canvas: self.active,
        }]
    }

    pub fn zoom_at(&mut self, screen_pt: Point, factor: f32) -> Vec<EngineEvent> {
        if !factor.is_finite() || factor <= 0.0 {
            return Vec::new();
        }
        let active = self.active;
        let origin = self.active_origin();
        let view = self.active_canvas().view;
        let new_zoom = (view.zoom * factor).clamp(self.params.min_zoom, self.params.max_zoom);
        if (new_zoom - view.zoom).abs() < 1e-5 {
            return Vec::new();
        }
        let canvas_pt = Point::new(
            (screen_pt.x - origin.x - view.offset.x) / view.zoom,
            (screen_pt.y - origin.y - view.offset.y) / view.zoom,
        );
        let offset = Point::new(
            screen_pt.x - origin.x - canvas_pt.x * new_zoom,
            screen_pt.y - origin.y - canvas_pt.y * new_zoom,
        );
        let c = self.canvas_mut(active);
        c.view = View {
            zoom: new_zoom,
            offset,
        };
        self.dirty = true;
        vec![EngineEvent::ViewChanged { canvas: active }]
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) -> Vec<EngineEvent> {
        if dx == 0.0 && dy == 0.0 {
            return Vec::new();
        }
        let active = self.active;
        let c = self.canvas_mut(active);
        c.view.offset = c.view.offset.add(dx, dy);
        self.dirty = true;
        vec![EngineEvent::ViewChanged { canvas: active }]
    }

    // -----------------------------------------------------------------------
    // History & editing commands
    // -----------------------------------------------------------------------

    pub fn undo(&mut self) -> Vec<EngineEvent> {
        self.shape_choice = None;
        let mut events = self.finish_text_edit(true);
        events.extend(self.finish_gesture_gracefully(&NoScreen));
        self.cancel_gesture();
        let active = self.active;
        let changed = {
            let c = self.canvas_mut(active);
            let live_marker = c.next_marker;
            let mut scene = SceneSnapshot::new(std::mem::take(&mut c.objects), live_marker);
            let changed = c.history.undo_scene(&mut scene);
            c.objects = scene.objects;
            if changed {
                // Marker numbers stay monotonic across undo (never re-issued),
                // and a restored counter (e.g. after undoing Clear all) wins.
                c.next_marker = live_marker.max(scene.next_marker).max(1);
                c.selected.clear();
                c.touch_revision();
            }
            changed
        };
        if changed {
            self.dirty = true;
            events.push(EngineEvent::DocumentChanged { canvas: active });
        }
        events
    }

    pub fn redo(&mut self) -> Vec<EngineEvent> {
        self.shape_choice = None;
        let mut events = self.finish_text_edit(true);
        events.extend(self.finish_gesture_gracefully(&NoScreen));
        self.cancel_gesture();
        let active = self.active;
        let changed = {
            let c = self.canvas_mut(active);
            let mut scene = SceneSnapshot::new(std::mem::take(&mut c.objects), c.next_marker);
            let changed = c.history.redo_scene(&mut scene);
            c.objects = scene.objects;
            if changed {
                c.next_marker = scene.next_marker.max(1);
                c.selected.clear();
                c.touch_revision();
            }
            changed
        };
        if changed {
            self.dirty = true;
            events.push(EngineEvent::DocumentChanged { canvas: active });
        }
        events
    }

    /// Move the active canvas history to the state with `target_undo_depth`
    /// undo steps available (0 = the oldest retained state). Undoes or redoes
    /// as many steps as needed and records a single DocumentChanged event when
    /// anything changed; out-of-range targets are clamped.
    pub fn history_jump(&mut self, target_undo_depth: usize) -> Vec<EngineEvent> {
        self.shape_choice = None;
        let mut events = self.finish_text_edit(true);
        events.extend(self.finish_gesture_gracefully(&NoScreen));
        self.cancel_gesture();
        let active = self.active;
        let changed = {
            let c = self.canvas_mut(active);
            // Clamp to the reachable range [0, undo + redo].
            let target = target_undo_depth.min(c.history.undo_depth() + c.history.redo_depth());
            let mut any = false;
            let mut guard = 0usize;
            while c.history.undo_depth() > target && guard < MAX_CANVAS_OBJECTS.max(1) {
                let live_marker = c.next_marker;
                let mut scene = SceneSnapshot::new(std::mem::take(&mut c.objects), live_marker);
                if !c.history.undo_scene(&mut scene) {
                    break;
                }
                c.objects = scene.objects;
                c.next_marker = live_marker.max(scene.next_marker).max(1);
                any = true;
                guard += 1;
            }
            while c.history.undo_depth() < target && guard < MAX_CANVAS_OBJECTS.max(1) {
                let mut scene = SceneSnapshot::new(std::mem::take(&mut c.objects), c.next_marker);
                if !c.history.redo_scene(&mut scene) {
                    break;
                }
                c.objects = scene.objects;
                c.next_marker = scene.next_marker.max(1);
                any = true;
                guard += 1;
            }
            if any {
                c.selected.clear();
                c.touch_revision();
            }
            any
        };
        if changed {
            self.dirty = true;
            events.push(EngineEvent::DocumentChanged { canvas: active });
        }
        events
    }

    pub fn clear_all(&mut self) -> Vec<EngineEvent> {
        self.shape_choice = None;
        let mut events = self.finish_text_edit(true);
        self.cancel_gesture();
        let active = self.active;
        let c = self.canvas_mut(active);
        if c.objects.is_empty() {
            return events;
        }
        let before = c.objects.clone();
        c.record_before(before);
        c.objects.clear();
        c.selected.clear();
        c.next_marker = 1;
        self.preview = None;
        self.dirty = true;
        events.push(EngineEvent::DocumentChanged { canvas: active });
        events
    }

    /// Add shapes described by the text DSL (see `drawing::dsl`) to the active
    /// canvas. Returns how many shapes were created. On a parse error nothing
    /// is changed.
    pub fn apply_dsl(&mut self, text: &str) -> Result<usize, String> {
        use crate::drawing::dsl::{parse_shapes, DslGeometry};
        let shapes = parse_shapes(text).map_err(|e| e.to_string())?;
        if shapes.is_empty() {
            return Err("Nothing to create: add at least one shape command".into());
        }
        self.cancel_gesture();
        let active = self.active;
        let default_color = self.params.color;
        let fill_color = self.params.fill_color;
        let default_fill = self.params.fill_enabled;
        let base_width = self.params.size;
        let opacity = self.params.opacity;
        let c = self.canvas_mut(active);
        if !c.has_object_capacity(shapes.len()) {
            return Err(format!(
                "Not enough room on the canvas: {} of {MAX_CANVAS_OBJECTS} object slots are free",
                MAX_CANVAS_OBJECTS.saturating_sub(c.objects.len())
            ));
        }
        let before = c.objects.clone();
        let mut created = 0usize;
        for shape in &shapes {
            let id = c.alloc_id();
            let color = shape.color.unwrap_or(default_color);
            let width = shape.width.unwrap_or(base_width).clamp(0.5, 240.0);
            let (kind, geometry, corner_radius, closed) = match &shape.geometry {
                DslGeometry::Line { start, end } => (
                    ShapeKind::Line,
                    ShapeGeometry::Line {
                        start: Point::new(start.0, start.1),
                        end: Point::new(end.0, end.1),
                    },
                    0.0,
                    false,
                ),
                DslGeometry::Arrow { start, end } => (
                    ShapeKind::Arrow,
                    ShapeGeometry::Line {
                        start: Point::new(start.0, start.1),
                        end: Point::new(end.0, end.1),
                    },
                    0.0,
                    false,
                ),
                DslGeometry::Rect { x, y, w, h } => (
                    ShapeKind::Rectangle,
                    ShapeGeometry::Rect(Rect::from_xywh(*x, *y, *w, *h)),
                    0.0,
                    true,
                ),
                DslGeometry::RoundedRect { x, y, w, h, radius } => (
                    ShapeKind::RoundedRectangle,
                    ShapeGeometry::Rect(Rect::from_xywh(*x, *y, *w, *h)),
                    *radius,
                    true,
                ),
                DslGeometry::Circle { cx, cy, r } => (
                    ShapeKind::Circle,
                    ShapeGeometry::Circle {
                        center: Point::new(*cx, *cy),
                        radius: *r,
                    },
                    0.0,
                    true,
                ),
                DslGeometry::Ellipse { cx, cy, rx, ry } => (
                    ShapeKind::Ellipse,
                    ShapeGeometry::Ellipse(Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0)),
                    0.0,
                    true,
                ),
                DslGeometry::Triangle { x, y, w, h } => (
                    ShapeKind::Triangle,
                    ShapeGeometry::Triangle(Rect::from_xywh(*x, *y, *w, *h)),
                    0.0,
                    true,
                ),
                DslGeometry::Polygon { cx, cy, r, sides } => (
                    ShapeKind::Polygon,
                    ShapeGeometry::Polygon {
                        center: Point::new(*cx, *cy),
                        radius: *r,
                        sides: *sides,
                        angle_deg: 0.0,
                    },
                    0.0,
                    true,
                ),
            };
            let fill = if closed && (shape.fill || default_fill) {
                Some(fill_color)
            } else {
                None
            };
            let data = ShapeData {
                kind,
                geometry,
                width,
                fill,
                corner_radius,
            };
            c.objects
                .push(Object::new(id, ObjectGeometry::Shape(data), color, opacity));
            created += 1;
        }
        c.record_before(before);
        c.selected.clear();
        self.preview = None;
        self.dirty = true;
        Ok(created)
    }

    /// Snapshot the whole engine state (both canvases, views, IDs) for saving.
    /// Pure read: does not finish gestures or text edits, so periodic autosave
    /// can never interrupt typing. An in-progress unsaved text edit is simply
    /// not part of the snapshot until it is committed.
    pub fn export_session(&self, name: &str, saved_at_unix_ms: u64) -> crate::session::SessionData {
        let snap = |c: &Canvas| crate::session::SessionCanvas {
            objects: c.objects.clone(),
            next_id: c.next_id,
            next_marker: c.next_marker,
            zoom: c.view.zoom,
            offset_x: c.view.offset.x,
            offset_y: c.view.offset.y,
        };
        let mut s = crate::session::SessionData::new(name, saved_at_unix_ms);
        s.active_canvas = self.active;
        s.desktop = snap(&self.desktop);
        s.panel = snap(&self.panel);
        // Belt and braces: anything out of the loader's ranges (e.g. extreme
        // pan/zoom coordinates) is clamped in the snapshot so a session this
        // engine writes can always be loaded back.
        crate::session::sanitize_session_for_save(&mut s);
        s
    }

    /// Replace both canvases with a saved session. The previous scene is
    /// recorded in each canvas' undo history, so loading can be undone.
    /// Returns the engine events produced while committing any active text edit
    /// so the runtime can close its hidden input window and release hotkeys.
    pub fn import_session(
        &mut self,
        data: &crate::session::SessionData,
    ) -> Result<Vec<EngineEvent>, String> {
        crate::session::validate_session(data)?;
        self.shape_choice = None;
        let mut events = self.finish_text_edit(true);
        self.cancel_gesture();
        self.laser.clear();
        self.preview = None;
        events.retain(|e| matches!(e, EngineEvent::TextEditingChanged(_)));
        fn apply(c: &mut Canvas, s: &crate::session::SessionCanvas) {
            let previous = std::mem::take(&mut c.objects);
            c.record_before(previous);
            c.objects = s.objects.clone();
            let max_id = c.objects.iter().map(|o| o.id).max().unwrap_or(0);
            c.next_id = s
                .next_id
                .max(max_id.saturating_add(1))
                .max(1)
                .min(MAX_OBJECT_ID.saturating_add(1));
            let markers = c
                .objects
                .iter()
                .filter(|o| matches!(o.geometry, ObjectGeometry::Marker(_)))
                .count() as u32;
            c.next_marker = s
                .next_marker
                .max(markers.saturating_add(1))
                .clamp(1, MAX_MARKER_COUNTER);
            // Imported zoom uses the same wide bounds as the validator /
            // zoom_at limits (settings allow 0.01–100), not a narrower range.
            c.view = View {
                zoom: if s.zoom.is_finite() {
                    s.zoom.clamp(MIN_SESSION_ZOOM, MAX_SESSION_ZOOM)
                } else {
                    1.0
                },
                offset: Point::new(
                    if s.offset_x.is_finite() {
                        s.offset_x
                    } else {
                        0.0
                    },
                    if s.offset_y.is_finite() {
                        s.offset_y
                    } else {
                        0.0
                    },
                ),
            };
            c.selected.clear();
        }
        apply(&mut self.desktop, &data.desktop);
        apply(&mut self.panel, &data.panel);
        self.active = data.active_canvas;
        self.dirty = true;
        Ok(events)
    }

    pub fn delete_selection(&mut self) -> Vec<EngineEvent> {
        self.shape_choice = None;
        if self.text_edit.is_some() {
            // While editing, Delete edits text (handled by text input). A global
            // delete command commits the edit first.
            return self.finish_text_edit(true);
        }
        let active = self.active;
        let mut events = Vec::new();
        let selected = self.active_canvas().selected.clone();
        if selected.is_empty() {
            return events;
        }
        let c = self.canvas_mut(active);
        let before = c.objects.clone();
        c.objects.retain(|o| !selected.contains(&o.id));
        c.selected.clear();
        if c.objects.len() != before.len() {
            c.record_before(before);
            self.dirty = true;
            events.push(EngineEvent::DocumentChanged { canvas: active });
        }
        events
    }

    pub fn select_all(&mut self) -> Vec<EngineEvent> {
        let mut events = self.finish_text_edit(true);
        let active = self.active;
        let c = self.canvas_mut(active);
        c.selected = c.objects.iter().map(|o| o.id).collect();
        self.dirty = true;
        events.push(EngineEvent::DocumentChanged { canvas: active });
        events
    }

    fn selected_objects(&self) -> Vec<Object> {
        let c = self.active_canvas();
        c.objects
            .iter()
            .filter(|o| c.selected.contains(&o.id))
            .cloned()
            .collect()
    }

    pub fn copy_selection(&mut self) -> Vec<EngineEvent> {
        let selected = self.selected_objects();
        if selected.is_empty() {
            return Vec::new();
        }
        self.clipboard = selected;
        self.clipboard_source = Some(self.active);
        vec![EngineEvent::Toast(format!(
            "Copied {} object{}",
            self.clipboard.len(),
            if self.clipboard.len() == 1 { "" } else { "s" }
        ))]
    }

    pub fn paste_clipboard(&mut self) -> Vec<EngineEvent> {
        if self.clipboard.is_empty() {
            return Vec::new();
        }
        let mut events = self.finish_text_edit(true);
        self.cancel_gesture();
        let active = self.active;
        if !self
            .canvas(active)
            .has_object_capacity(self.clipboard.len())
        {
            events.push(full_canvas_toast());
            return events;
        }
        // Pasted points must also fit the canvas point budget.
        let pasted_points: usize = self
            .clipboard
            .iter()
            .map(|o| match &o.geometry {
                ObjectGeometry::Stroke(s) => s.points.len(),
                ObjectGeometry::Shape(ShapeData {
                    geometry: ShapeGeometry::Freeform(pts),
                    ..
                }) => pts.len(),
                _ => 0,
            })
            .sum();
        if canvas_points_used(self.canvas(active)).saturating_add(pasted_points) > MAX_CANVAS_POINTS
        {
            events.push(EngineEvent::Toast(format!(
                "Too many stroke points on this canvas (limit {MAX_CANVAS_POINTS})"
            )));
            return events;
        }
        let mut clip = self.clipboard.clone();
        // Offset pasted objects: cascade on the same canvas, or place near the
        // top-left of a different canvas so they are immediately visible.
        let offset = if self.clipboard_source == Some(active) {
            Point::new(24.0, 24.0)
        } else {
            let mut b: Option<Rect> = None;
            for o in &clip {
                let a = o.world_aabb();
                b = Some(match b {
                    Some(prev) => prev.union(&a),
                    None => a,
                });
            }
            match b {
                Some(rect) => Point::new(48.0 - rect.x, 48.0 - rect.y),
                None => Point::new(24.0, 24.0),
            }
        };
        for o in &mut clip {
            o.translate(offset.x, offset.y);
        }
        for o in &mut self.clipboard {
            o.translate(24.0, 24.0);
        }
        let c = self.canvas_mut(active);
        let before = c.objects.clone();
        let mut new_ids = Vec::new();
        for mut o in clip {
            let id = c.alloc_id();
            o.id = id;
            new_ids.push(id);
            c.objects.push(o);
        }
        c.record_before(before);
        c.selected = new_ids;
        self.dirty = true;
        events.push(EngineEvent::DocumentChanged { canvas: active });
        events
    }

    pub fn duplicate_selection(&mut self) -> Vec<EngineEvent> {
        let selected = self.selected_objects();
        if selected.is_empty() {
            return Vec::new();
        }
        let mut events = self.finish_text_edit(true);
        let active = self.active;
        if !self.canvas(active).has_object_capacity(selected.len()) {
            events.push(full_canvas_toast());
            return events;
        }
        let duplicated_points: usize = selected
            .iter()
            .map(|o| match &o.geometry {
                ObjectGeometry::Stroke(s) => s.points.len(),
                ObjectGeometry::Shape(ShapeData {
                    geometry: ShapeGeometry::Freeform(pts),
                    ..
                }) => pts.len(),
                _ => 0,
            })
            .sum();
        if canvas_points_used(self.canvas(active)).saturating_add(duplicated_points)
            > MAX_CANVAS_POINTS
        {
            events.push(EngineEvent::Toast(format!(
                "Too many stroke points on this canvas (limit {MAX_CANVAS_POINTS})"
            )));
            return events;
        }
        let c = self.canvas_mut(active);
        let before = c.objects.clone();
        let mut ids = Vec::new();
        for mut o in selected {
            o.translate(20.0, 20.0);
            let id = c.alloc_id();
            o.id = id;
            ids.push(id);
            c.objects.push(o);
        }
        c.record_before(before);
        c.selected = ids;
        self.dirty = true;
        events.push(EngineEvent::DocumentChanged { canvas: active });
        events
    }

    // -----------------------------------------------------------------------
    // Text editing
    // -----------------------------------------------------------------------

    fn ensure_text_edit_finished(&mut self, events: &mut Vec<EngineEvent>) {
        if self.text_edit.is_some() {
            events.extend(self.finish_text_edit(true));
        }
    }

    fn begin_edit_existing(
        &mut self,
        canvas: CanvasKind,
        id: u64,
        _now_ms: f64,
        events: &mut Vec<EngineEvent>,
    ) {
        self.ensure_text_edit_finished(events);
        let Some(obj) = self.canvas(canvas).find(id).cloned() else {
            return;
        };
        let target = match &obj.geometry {
            ObjectGeometry::Text(_) => EditTarget::Text { id },
            ObjectGeometry::Sticky(_) => EditTarget::Sticky { id },
            _ => return,
        };
        let before_scene = self.canvas(canvas).objects.clone();
        let caret = match &obj.geometry {
            ObjectGeometry::Text(t) => t.text.len(),
            ObjectGeometry::Sticky(s) => s.text.len(),
            _ => 0,
        };
        self.text_edit = Some(TextEdit {
            canvas,
            target,
            is_new: false,
            before_scene,
            original: Some(obj),
            caret,
        });
        self.active = canvas;
        self.dirty = true;
        events.push(EngineEvent::TextEditingChanged(true));
    }

    fn begin_new_text(
        &mut self,
        canvas: CanvasKind,
        canvas_pt: Point,
        _now_ms: f64,
        events: &mut Vec<EngineEvent>,
    ) {
        self.ensure_text_edit_finished(events);
        if !self.canvas(canvas).has_object_capacity(1) {
            events.push(full_canvas_toast());
            return;
        }
        let before_scene = self.canvas(canvas).objects.clone();
        let id = self.canvas_mut(canvas).alloc_id();
        // Normalise the family (length/control chars) so the session always
        // passes validation and the font cache stays bounded.
        let family = super::text::normalize_family(&self.params.font_family);
        let size = self
            .params
            .font_size
            .clamp(crate::session::MIN_TEXT_SIZE, crate::session::MAX_TEXT_SIZE);
        let probe = self.fonts.layout(
            " ",
            &family,
            size,
            self.params.font_bold,
            self.params.text_align,
        );
        let layout_size = [probe.width.max(size * 0.3), probe.height.max(size * 1.1)];
        let obj = Object::new(
            id,
            ObjectGeometry::Text(TextData {
                position: canvas_pt,
                text: String::new(),
                font_family: family,
                size,
                bold: self.params.font_bold,
                align: self.params.text_align,
                stretch_x: 1.0,
                layout_size,
            }),
            self.params.color,
            self.params.opacity,
        );
        self.canvas_mut(canvas).objects.push(obj);
        self.text_edit = Some(TextEdit {
            canvas,
            target: EditTarget::Text { id },
            is_new: true,
            before_scene,
            original: None,
            caret: 0,
        });
        self.active = canvas;
        self.dirty = true;
        events.push(EngineEvent::TextEditingChanged(true));
    }

    fn begin_new_sticky_edit(
        &mut self,
        canvas: CanvasKind,
        id: u64,
        before_scene: Vec<Object>,
        _now_ms: f64,
        events: &mut Vec<EngineEvent>,
    ) {
        self.ensure_text_edit_finished(events);
        self.text_edit = Some(TextEdit {
            canvas,
            target: EditTarget::Sticky { id },
            is_new: true,
            before_scene,
            original: None,
            caret: 0,
        });
        self.active = canvas;
        self.dirty = true;
        events.push(EngineEvent::TextEditingChanged(true));
    }

    /// Refresh cached layout metrics (and sticky note growth) for the edited object.
    fn refresh_edit_object(&mut self) {
        let Some(edit) = &self.text_edit else { return };
        let canvas = edit.canvas;
        let id = match edit.target {
            EditTarget::Text { id } | EditTarget::Sticky { id } => id,
        };
        let fonts = self.fonts.clone();
        let Some(c) = (match canvas {
            CanvasKind::Desktop => Some(&mut self.desktop),
            CanvasKind::Panel => Some(&mut self.panel),
        }) else {
            return;
        };
        c.touch_revision();
        let Some(obj) = c.objects.iter_mut().find(|o| o.id == id) else {
            return;
        };
        match &mut obj.geometry {
            ObjectGeometry::Text(t) => {
                let layout = fonts.layout(&t.text, &t.font_family, t.size, t.bold, t.align);
                t.layout_size = [
                    layout.width.max(t.size * 0.28),
                    layout.height.max(t.size * 1.1),
                ];
            }
            ObjectGeometry::Sticky(s) => {
                // Fill the empty state with a measure call so the caret sits on the first line.
                let lines = super::renderer::wrap_text(
                    &fonts,
                    &s.text,
                    "Segoe UI",
                    s.text_size,
                    false,
                    (s.rect.w - 28.0).max(8.0),
                );
                let line_h = s.text_size * 1.34;
                let needed = 14.0 * 0.85 + lines.len() as f32 * line_h + 14.0;
                if needed > s.rect.h {
                    s.rect.h = needed;
                }
            }
            _ => {}
        }
    }

    pub fn finish_text_edit(&mut self, commit: bool) -> Vec<EngineEvent> {
        let Some(edit) = self.text_edit.take() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let canvas = edit.canvas;
        let id = match edit.target {
            EditTarget::Text { id } | EditTarget::Sticky { id } => id,
        };
        let current_text = self
            .canvas(canvas)
            .find(id)
            .and_then(|o| match &o.geometry {
                ObjectGeometry::Text(t) => Some(t.text.clone()),
                ObjectGeometry::Sticky(s) => Some(s.text.clone()),
                _ => None,
            });

        if !commit {
            // Restore the pre-edit scene.
            let c = self.canvas_mut(canvas);
            c.objects = edit.before_scene;
        } else {
            // Blank sticky notes are still valid objects; empty text objects are discarded.
            let is_sticky = matches!(edit.target, EditTarget::Sticky { .. });
            let is_empty_text = !is_sticky
                && current_text
                    .as_deref()
                    .map(|t| t.trim().is_empty())
                    .unwrap_or(true);
            let current_obj = self.canvas(canvas).find(id).cloned();
            if is_empty_text {
                let c = self.canvas_mut(canvas);
                let existed_before = edit.original.is_some();
                c.objects.retain(|o| o.id != id);
                c.selected.retain(|s| *s != id);
                if existed_before {
                    c.record_before(edit.before_scene);
                }
            } else if edit.is_new {
                let c = self.canvas_mut(canvas);
                c.record_before(edit.before_scene);
                c.selected.retain(|s| *s != id);
            } else if current_obj != edit.original {
                let c = self.canvas_mut(canvas);
                c.record_before(edit.before_scene);
            }
        }
        self.canvas_mut(canvas).touch_revision();
        self.dirty = true;
        events.push(EngineEvent::TextEditingChanged(false));
        events.push(EngineEvent::DocumentChanged { canvas });
        debug!("text editing finished (commit={commit})");
        events
    }

    fn edit_object_text_mut(&mut self) -> Option<&mut String> {
        let edit = self.text_edit.as_ref()?;
        let id = match edit.target {
            EditTarget::Text { id } | EditTarget::Sticky { id } => id,
        };
        let c = match edit.canvas {
            CanvasKind::Desktop => &mut self.desktop,
            CanvasKind::Panel => &mut self.panel,
        };
        let obj = c.objects.iter_mut().find(|o| o.id == id)?;
        match &mut obj.geometry {
            ObjectGeometry::Text(t) => Some(&mut t.text),
            ObjectGeometry::Sticky(s) => Some(&mut s.text),
            _ => None,
        }
    }

    /// True when inserting `add_bytes` at the caret keeps both the object and
    /// the canvas within the text byte budgets.
    fn text_edit_can_insert(&self, add_bytes: usize) -> bool {
        let Some(edit) = self.text_edit.as_ref() else {
            return false;
        };
        let id = match edit.target {
            EditTarget::Text { id } | EditTarget::Sticky { id } => id,
        };
        let c = self.canvas(edit.canvas);
        let Some(obj) = c.find(id) else {
            return false;
        };
        let current_len = match &obj.geometry {
            ObjectGeometry::Text(t) => t.text.len(),
            ObjectGeometry::Sticky(s) => s.text.len(),
            _ => return false,
        };
        if current_len.saturating_add(add_bytes) > MAX_TEXT_BYTES {
            return false;
        }
        canvas_text_used(c).saturating_add(add_bytes) <= MAX_CANVAS_TEXT_BYTES
    }

    /// Byte index of the insertion point for the active edit (clamped to the
    /// text length and snapped down to a char boundary).
    fn edit_caret_index(&self) -> usize {
        if self.text_edit.is_none() {
            return 0;
        }
        let len = edit_object_text_len(self);
        let mut idx = self
            .text_edit
            .as_ref()
            .map(|e| e.caret.min(len))
            .unwrap_or(0);
        while idx > 0 && !self.edit_text_ref().is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    pub fn text_input_char(&mut self, ch: char) -> Vec<EngineEvent> {
        if self.text_edit.is_none() || ch.is_control() {
            return Vec::new();
        }
        if !self.text_edit_can_insert(ch.len_utf8()) {
            return Vec::new();
        }
        let idx = self.edit_caret_index();
        if let Some(text) = self.edit_object_text_mut() {
            text.insert(idx, ch);
        }
        if let Some(edit) = self.text_edit.as_mut() {
            edit.caret = idx + ch.len_utf8();
        }
        self.refresh_edit_object();
        self.dirty = true;
        Vec::new()
    }

    /// Insert a line break at the caret (text objects and sticky notes alike).
    fn insert_edit_newline(&mut self) -> bool {
        if self.text_edit.is_none() || !self.text_edit_can_insert(1) {
            return false;
        }
        let idx = self.edit_caret_index();
        if let Some(text) = self.edit_object_text_mut() {
            text.insert(idx, '\n');
        }
        if let Some(e) = self.text_edit.as_mut() {
            e.caret = idx + 1;
        }
        true
    }

    /// Handle an editing key (virtual-key code). Returns events. Applies to
    /// text objects and sticky notes alike; Backspace/Delete/arrows operate on
    /// grapheme clusters so combining marks and emoji are removed as a unit.
    pub fn text_input_key(&mut self, vk: u32) -> Vec<EngineEvent> {
        if self.text_edit.is_none() {
            return Vec::new();
        }
        match vk {
            0x1B => self.finish_text_edit(true),
            0x0D => {
                if self.insert_edit_newline() {
                    self.refresh_edit_object();
                    self.dirty = true;
                }
                Vec::new()
            }
            0x08 => {
                // Backspace: remove the grapheme cluster before the caret.
                let idx = self.edit_caret_index();
                let mut new_caret = idx;
                if idx > 0 {
                    let prev = prev_grapheme_boundary(self.edit_text_ref(), idx);
                    if let Some(text) = self.edit_object_text_mut() {
                        if prev < idx
                            && text.is_char_boundary(prev)
                            && text.is_char_boundary(idx)
                            && idx <= text.len()
                        {
                            text.replace_range(prev..idx, "");
                            new_caret = prev;
                        }
                    }
                }
                if let Some(e) = self.text_edit.as_mut() {
                    e.caret = new_caret;
                }
                self.refresh_edit_object();
                self.dirty = true;
                Vec::new()
            }
            0x2E => {
                // Delete: remove the grapheme cluster after the caret.
                let len = edit_object_text_len(self);
                let idx = self.edit_caret_index();
                if idx < len {
                    let next = next_grapheme_boundary(self.edit_text_ref(), idx).min(len);
                    if next > idx {
                        if let Some(text) = self.edit_object_text_mut() {
                            if text.is_char_boundary(idx)
                                && text.is_char_boundary(next)
                                && next <= text.len()
                            {
                                text.replace_range(idx..next, "");
                            }
                        }
                    }
                }
                if let Some(e) = self.text_edit.as_mut() {
                    e.caret = idx;
                }
                self.refresh_edit_object();
                self.dirty = true;
                Vec::new()
            }
            0x25 | 0x27 | 0x24 | 0x23 => {
                let text = self.edit_text_ref().to_string();
                let len = text.len();
                let caret = self.edit_caret_index();
                let new_caret = match vk {
                    0x25 => prev_grapheme_boundary(&text, caret),
                    0x27 => next_grapheme_boundary(&text, caret),
                    0x24 => text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0),
                    _ => text[caret..].find('\n').map(|i| caret + i).unwrap_or(len),
                };
                if let Some(e) = self.text_edit.as_mut() {
                    e.caret = new_caret;
                }
                self.dirty = true;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn edit_text_ref(&self) -> &str {
        let Some(edit) = self.text_edit.as_ref() else {
            return "";
        };
        let id = match edit.target {
            EditTarget::Text { id } | EditTarget::Sticky { id } => id,
        };
        self.canvas(edit.canvas)
            .find(id)
            .and_then(|o| match &o.geometry {
                ObjectGeometry::Text(t) => Some(t.text.as_str()),
                ObjectGeometry::Sticky(s) => Some(s.text.as_str()),
                _ => None,
            })
            .unwrap_or("")
    }

    fn caret_visual(&self) -> Option<(Point, f32)> {
        let edit = self.text_edit.as_ref()?;
        let id = match edit.target {
            EditTarget::Text { id } | EditTarget::Sticky { id } => id,
        };
        let obj = self.canvas(edit.canvas).find(id)?;
        match &obj.geometry {
            ObjectGeometry::Text(t) => {
                // Cached layout: no fresh layout allocation per blink/tick.
                let layout =
                    self.fonts
                        .layout_shared(&t.text, &t.font_family, t.size, t.bold, t.align);
                let mut caret = edit.caret.min(t.text.len());
                while caret > 0 && !t.text.is_char_boundary(caret) {
                    caret -= 1;
                }
                let prefix = &t.text[..caret];
                let line_idx = prefix.matches('\n').count();
                let line_prefix = prefix.rsplit('\n').next().unwrap_or("");
                let prefix_w = self
                    .fonts
                    .line_width(line_prefix, &t.font_family, t.size, t.bold);
                let line_full = t.text.split('\n').nth(line_idx).unwrap_or("");
                let line_full_w = self
                    .fonts
                    .line_width(line_full, &t.font_family, t.size, t.bold);
                let x_off = match t.align {
                    TextAlign::Left => 0.0,
                    TextAlign::Center => (layout.width - line_full_w) / 2.0,
                    TextAlign::Right => layout.width - line_full_w,
                };
                let line_h = if layout.line_height > 0.0 {
                    layout.line_height
                } else {
                    t.size * 1.25
                };
                let x = t.position.x + (x_off + prefix_w) * t.stretch_x;
                let y = t.position.y + line_idx as f32 * line_h + layout.ascent * 0.06;
                Some((Point::new(x, y), line_h * 0.92))
            }
            ObjectGeometry::Sticky(s) => {
                // Caret position inside wrapped sticky lines, using the same
                // wrapping as the renderer, so arrows/Home/End/typing in the
                // middle of a note show the caret where the edit happens.
                let (line_idx, prefix_w) = sticky_caret_line(&self.fonts, s, edit.caret);
                let line_h = s.text_size * 1.34;
                let x = s.rect.x + 14.0 + prefix_w;
                let y = s.rect.y + 14.0 * 0.85 + line_idx as f32 * line_h;
                Some((Point::new(x, y), line_h * 0.95))
            }
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // Hit testing & gestures
    // -----------------------------------------------------------------------

    fn zoom(&self) -> f32 {
        self.active_canvas().view.zoom.max(0.01)
    }

    fn eraser_radius_canvas(&self) -> f32 {
        (self.params.size * 1.6).max(10.0) / self.zoom()
    }

    /// Topmost object under `pt`. Objects are rejected by a cached-shape AABB
    /// prefilter (computed from the same allocation-free bounds as hit-testing)
    /// before the more expensive per-point/outline tests run.
    fn object_at_canvas(
        &self,
        canvas: CanvasKind,
        pt: Point,
        tolerance_canvas: f32,
    ) -> Option<usize> {
        let c = self.canvas(canvas);
        let ruler_tolerance = RULER_GRAB_TOLERANCE / self.zoom();
        // Generous margin: covers text's minimum 4px inflate, the widest stroke
        // half-width (pressure 1.3 → 0.65 w < 0.75 w in local_bounds), ruler
        // grab radius and line-cap slack.
        let margin = tolerance_canvas.max(4.0) + ruler_tolerance + 1.0;
        let candidates = self.spatial_query_point(canvas, pt, margin);
        candidates.into_iter().find(|&i| {
            c.objects.get(i).is_some_and(|o| {
                o.world_aabb().inflate(margin).contains(pt)
                    && o.hit_test_scaled(pt, tolerance_canvas, ruler_tolerance)
            })
        })
    }

    fn handle_hit_test(&self, obj: &Object, canvas_pt: Point) -> Option<Handle> {
        let z = self.zoom();
        let rot = rotate_handle_position(obj, z);
        if canvas_pt.distance(rot) <= 11.0 / z {
            return Some(Handle::Rotate);
        }
        for (h, p) in resize_handle_points(obj) {
            if canvas_pt.distance(p) <= 9.5 / z {
                return Some(h);
            }
        }
        None
    }

    /// Index of the freeform corner handle under `canvas_pt`, if any.
    fn freeform_vertex_index_at(&self, obj: &Object, canvas_pt: Point) -> Option<usize> {
        let pts = freeform_vertices(obj)?;
        let radius = FREEFORM_VERTEX_HIT_PX / self.zoom();
        let mut best: Option<(usize, f32)> = None;
        for (i, p) in pts.iter().enumerate() {
            let d = canvas_pt.distance(obj.local_to_world(*p));
            if d <= radius && best.map_or(true, |(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
        best.map(|(i, _)| i)
    }

    /// Corner index under the last known hover position for the selected
    /// single freeform shape (drives the live handle highlight).
    fn selected_freeform_hover_vertex(&self) -> Option<usize> {
        let c = self.active_canvas();
        if c.selected.len() != 1 {
            return None;
        }
        let obj = c.find(c.selected[0])?;
        let hover = self.hover_canvas?;
        self.freeform_vertex_index_at(obj, hover)
    }

    fn click_count(&mut self, button: PointerButton, screen: Point, now_ms: f64) -> u8 {
        let count = match self.last_down {
            Some((b, p, t)) if b == button && now_ms - t <= 480.0 && p.distance(screen) <= 6.0 => 2,
            _ => 1,
        };
        self.last_down = Some((button, screen, now_ms));
        count
    }

    /// Clear the selection without touching history (used when dismissing).
    pub fn clear_selected(&mut self) {
        let c = self.active_canvas_mut();
        if !c.selected.is_empty() {
            c.selected.clear();
            self.dirty = true;
        }
    }

    /// Screen position of the text caret when editing (used to place the hidden input window).
    pub fn caret_screen_point(&self) -> Option<Point> {
        self.caret_visual().map(|(p, _)| self.canvas_to_screen(p))
    }

    /// Cursor hint for the current pointer position and tool/gesture state.
    pub fn cursor_at(&self, screen: Point) -> CursorHint {
        let z = self.zoom();
        let tool = self.effective_tool();
        let cpt = self.screen_to_canvas(screen);
        if tool == ToolKind::Freeform {
            if let Some(Gesture::Freeform(g)) = &self.gesture {
                if !g.dragging && g.points.len() >= 3 {
                    if let Some(first) = g.points.first() {
                        if cpt.distance(*first) <= FREEFORM_CLOSE_SNAP_PX / z {
                            return CursorHint::Hand;
                        }
                    }
                }
            }
        }
        if let Some(g) = &self.gesture {
            match g {
                Gesture::Pan(_) => return CursorHint::SizeAll,
                Gesture::Move(_) => return CursorHint::Move,
                Gesture::Resize(g) => return resize_cursor(g.handle),
                Gesture::Rotate(_) => return CursorHint::Hand,
                Gesture::Vertex(_) => return CursorHint::Move,
                _ => {}
            }
        }
        match tool {
            ToolKind::Select => {
                if self.active_canvas().selected.len() == 1 {
                    let id = self.active_canvas().selected[0];
                    if let Some(obj) = self.active_canvas().find(id) {
                        if self.freeform_vertex_index_at(obj, cpt).is_some() {
                            return CursorHint::Move;
                        }
                        if let Some(h) = self.handle_hit_test(obj, cpt) {
                            return if h == Handle::Rotate {
                                CursorHint::Hand
                            } else {
                                resize_cursor(h)
                            };
                        }
                    }
                }
                if self.object_at_canvas(self.active, cpt, 6.0 / z).is_some() {
                    CursorHint::Move
                } else {
                    CursorHint::Arrow
                }
            }
            ToolKind::Text => CursorHint::IBeam,
            ToolKind::Eraser
            | ToolKind::Laser
            | ToolKind::ColorPicker
            | ToolKind::Spotlight
            | ToolKind::Ruler
            | ToolKind::Screenshot => CursorHint::Crosshair,
            t if t.is_freehand()
                || t.is_shape()
                || t == ToolKind::StickyNote
                || t == ToolKind::NumberedMarker =>
            {
                CursorHint::Crosshair
            }
            _ => CursorHint::Arrow,
        }
    }

    pub fn hover(&mut self, screen: Point, now_ms: f64) {
        self.hover_screen = Some(screen);
        let canvas = self.active;
        let cpt = self.screen_to_canvas(screen);
        self.hover_canvas = Some(cpt);
        let tool = self.effective_tool();
        if tool == ToolKind::Laser {
            self.push_laser_point(cpt.x, cpt.y, now_ms);
            self.dirty = true;
        }
        match &mut self.gesture {
            Some(Gesture::Freeform(g)) => {
                g.hover = cpt;
                self.dirty = true;
            }
            Some(Gesture::Erase(_)) => self.dirty = true,
            _ => {
                if tool == ToolKind::Eraser {
                    self.dirty = true;
                }
            }
        }
        let _ = canvas;
    }

    pub fn pointer_leave(&mut self) {
        self.hover_screen = None;
        self.hover_canvas = None;
        self.dirty = true;
    }

    fn trim_laser(&mut self, now_ms: f64) {
        // Points are chronological: drop the expired prefix without scanning
        // (or reallocating) on every raw pointer sample.
        let expired = self
            .laser
            .partition_point(|p| now_ms - p.time_ms >= LASER_LIFETIME_MS);
        if expired > 0 {
            self.laser.drain(0..expired);
        }
        let max = self.performance_mode.laser_max_points();
        if self.laser.len() > max {
            let drop = self.laser.len() - max;
            self.laser.drain(0..drop);
        }
    }

    pub fn pointer_down(
        &mut self,
        button: PointerButton,
        screen: Point,
        mods: Mods,
        now_ms: f64,
        access: &dyn ScreenAccess,
    ) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        match button {
            PointerButton::Middle => {
                if self.params.middle_button_pan {
                    // Commit any text edit before panning.
                    self.ensure_text_edit_finished(&mut events);
                    let c = self.active_canvas();
                    self.gesture = Some(Gesture::Pan(PanG {
                        canvas: self.active,
                        start_screen: screen,
                        start_offset: c.view.offset,
                    }));
                }
                return events;
            }
            PointerButton::Right => {
                // Right click: cancel in-progress gesture or finish edit / clear selection.
                if self.text_edit.is_some() {
                    events.extend(self.finish_text_edit(true));
                    return events;
                }
                match self.gesture {
                    Some(Gesture::Freeform(_)) => {
                        self.cancel_gesture();
                        return events;
                    }
                    Some(_) => {
                        // Cancel freehand/shape previews; transforms commit lazily.
                        self.cancel_in_progress_drawing();
                        return events;
                    }
                    None => {
                        let active = self.active;
                        let c = self.canvas_mut(active);
                        if !c.selected.is_empty() {
                            c.selected.clear();
                            self.dirty = true;
                            events.push(EngineEvent::DocumentChanged { canvas: active });
                        }
                        return events;
                    }
                }
            }
            PointerButton::Left => {}
        }

        // Left button: the ambiguity popover intercepts clicks on its items.
        if self.shape_choice.is_some() {
            if let Some((panel, rects, indices)) = self.choice_layout_screen() {
                if panel.contains(screen) {
                    if let Some(pos) = rects.iter().position(|r| r.contains(screen)) {
                        return self.apply_shape_choice(indices[pos]);
                    }
                    return events;
                }
                self.shape_choice = None;
                self.dirty = true;
            } else {
                self.shape_choice = None;
                self.dirty = true;
            }
        }
        self.ensure_text_edit_finished(&mut events);
        let clicks = self.click_count(PointerButton::Left, screen, now_ms);
        let canvas = self.active;
        let cpt = self.screen_to_canvas(screen);
        let tool = self.effective_tool();
        let z = self.zoom();

        // A new gesture while one is active is unusual (e.g. second button); cancel stale ones.
        // The multi-click Freeform tool is the exception: each click adds a vertex.
        let continuing_freeform =
            matches!(self.gesture, Some(Gesture::Freeform(_))) && tool == ToolKind::Freeform;
        if self.gesture.is_some() && !continuing_freeform {
            self.cancel_in_progress_drawing();
        }

        match tool {
            ToolKind::Text => {
                // Click inside existing text / sticky edits it; otherwise create new text.
                let hit = self.object_at_canvas(canvas, cpt, 6.0 / z);
                if let Some(idx) = hit {
                    if let ObjectGeometry::Text(_) | ObjectGeometry::Sticky(_) =
                        self.canvas(canvas).objects[idx].geometry
                    {
                        let id = self.canvas(canvas).objects[idx].id;
                        self.begin_edit_existing(canvas, id, now_ms, &mut events);
                        return events;
                    }
                }
                self.begin_new_text(canvas, cpt, now_ms, &mut events);
                return events;
            }
            ToolKind::Select => {
                // Handles of current single selection first.
                if self.active_canvas().selected.len() == 1 {
                    let sel_id = self.active_canvas().selected[0];
                    if let Some(obj) = self.active_canvas().find(sel_id).cloned() {
                        let editing_this = matches!(&self.text_edit, Some(e) if matches!(e.target, EditTarget::Text{id}|EditTarget::Sticky{id} if id == sel_id));
                        if !editing_this {
                            // Freeform corners win over the bounding-box handles
                            // (they are drawn above them): Alt+click removes a
                            // corner, a plain press starts reshaping it.
                            if let Some(vertex) = self.freeform_vertex_index_at(&obj, cpt) {
                                let sel_idx = self
                                    .canvas(canvas)
                                    .objects
                                    .iter()
                                    .position(|o| o.id == sel_id)
                                    .unwrap_or(0);
                                if mods.alt {
                                    if let Some(new_obj) = delete_freeform_vertex(&obj, vertex) {
                                        let before = self.canvas(canvas).objects.clone();
                                        let c = self.canvas_mut(canvas);
                                        if let Some(slot) = c.objects.get_mut(sel_idx) {
                                            *slot = new_obj;
                                        }
                                        c.record_before(before);
                                        self.dirty = true;
                                        events.push(EngineEvent::DocumentChanged { canvas });
                                    }
                                    return events;
                                }
                                let before = self.canvas(canvas).objects.clone();
                                let obj_start = bake_freeform_rotation(&obj);
                                let overlay_only = self.begin_transform_layer(canvas, &[obj.id]);
                                self.gesture = Some(Gesture::Vertex(VertexG {
                                    canvas,
                                    obj_id: obj.id,
                                    index: sel_idx,
                                    obj_start,
                                    vertex,
                                    before: Some(before),
                                    overlay_only,
                                }));
                                self.dirty = true;
                                return events;
                            }
                            if let Some(handle) = self.handle_hit_test(&obj, cpt) {
                                let before = self.canvas(canvas).objects.clone();
                                let sel_idx = self
                                    .canvas(canvas)
                                    .objects
                                    .iter()
                                    .position(|o| o.id == sel_id)
                                    .unwrap_or(0);
                                if handle == Handle::Rotate {
                                    let pivot = obj.pivot();
                                    let start_angle =
                                        (cpt.y - pivot.y).atan2(cpt.x - pivot.x).to_degrees();
                                    let overlay_only =
                                        self.begin_transform_layer(canvas, &[obj.id]);
                                    self.gesture = Some(Gesture::Rotate(RotateG {
                                        canvas,
                                        index: sel_idx,
                                        obj_start: obj,
                                        pivot,
                                        start_angle,
                                        before: Some(before),
                                        overlay_only,
                                    }));
                                } else {
                                    let b = obj.local_bounds();
                                    let anchor_local = resize_anchor_local(b, handle);
                                    let anchor_world = obj.local_to_world(anchor_local);
                                    let pivot_start = b.center();
                                    let rotation = obj.rotation;
                                    let overlay_only =
                                        self.begin_transform_layer(canvas, &[obj.id]);
                                    self.gesture = Some(Gesture::Resize(ResizeG {
                                        canvas,
                                        handle,
                                        index: sel_idx,
                                        obj_start: obj,
                                        anchor_local,
                                        anchor_world,
                                        pivot_start,
                                        rotation,
                                        before: Some(before),
                                        overlay_only,
                                    }));
                                }
                                return events;
                            }
                        }
                    }
                }

                // Double-click on a selected freeform edge inserts a new corner.
                if clicks == 2 && self.active_canvas().selected.len() == 1 {
                    let sel_id = self.active_canvas().selected[0];
                    if let Some(obj) = self.active_canvas().find(sel_id).cloned() {
                        if freeform_vertices(&obj)
                            .is_some_and(|pts| pts.len() < MAX_FREEFORM_POINTS)
                        {
                            if let Some(new_obj) = insert_freeform_vertex_on_edge(
                                &obj,
                                cpt,
                                8.0 / z,
                                FREEFORM_VERTEX_HIT_PX / z,
                            ) {
                                let sel_idx = self
                                    .canvas(canvas)
                                    .objects
                                    .iter()
                                    .position(|o| o.id == sel_id)
                                    .unwrap_or(0);
                                let before = self.canvas(canvas).objects.clone();
                                let c = self.canvas_mut(canvas);
                                if let Some(slot) = c.objects.get_mut(sel_idx) {
                                    *slot = new_obj;
                                }
                                c.record_before(before);
                                self.dirty = true;
                                events.push(EngineEvent::DocumentChanged { canvas });
                                return events;
                            }
                        }
                    }
                }

                // Object under cursor.
                let hit_idx = self.object_at_canvas(canvas, cpt, 6.0 / z);
                if let Some(idx) = hit_idx {
                    let obj = self.canvas(canvas).objects[idx].clone();
                    if clicks == 2
                        && matches!(
                            obj.geometry,
                            ObjectGeometry::Text(_) | ObjectGeometry::Sticky(_)
                        )
                    {
                        self.begin_edit_existing(canvas, obj.id, now_ms, &mut events);
                        return events;
                    }
                    if mods.shift {
                        let c = self.canvas_mut(canvas);
                        if c.selected.contains(&obj.id) {
                            c.selected.retain(|id| *id != obj.id);
                        } else {
                            c.selected.push(obj.id);
                        }
                    } else {
                        let c = self.canvas_mut(canvas);
                        if !c.selected.contains(&obj.id) {
                            c.selected = vec![obj.id];
                        }
                    }
                    // Start moving the whole selection.
                    let originals = self.selected_objects();
                    let moving_ids: std::collections::HashSet<u64> =
                        originals.iter().map(|o| o.id).collect();
                    let index: HashMap<u64, usize> = self
                        .canvas(canvas)
                        .objects
                        .iter()
                        .enumerate()
                        .filter(|(_, o)| moving_ids.contains(&o.id))
                        .map(|(i, o)| (o.id, i))
                        .collect();
                    let moving_list: Vec<u64> = originals.iter().map(|o| o.id).collect();
                    let overlay_only = self.begin_transform_layer(canvas, &moving_list);
                    let before = self.canvas(canvas).objects.clone();
                    self.gesture = Some(Gesture::Move(MoveG {
                        canvas,
                        start: cpt,
                        originals,
                        index,
                        last: Point::new(0.0, 0.0),
                        before: Some(before),
                        dirty: false,
                        overlay_only,
                    }));
                    self.dirty = true;
                    events.push(EngineEvent::DocumentChanged { canvas });
                    return events;
                }

                // Empty space: marquee selection (clears selection unless Shift is held).
                let previous = self.active_canvas().selected.clone();
                if !mods.shift {
                    self.canvas_mut(canvas).selected.clear();
                }
                self.gesture = Some(Gesture::Marquee(MarqueeG {
                    canvas,
                    start: cpt,
                    current: cpt,
                    additive: mods.shift,
                    previous,
                }));
                self.dirty = true;
                events.push(EngineEvent::DocumentChanged { canvas });
                return events;
            }
            ToolKind::ColorPicker => {
                let rgb_opt = access.pick_color(screen);
                if let Some(rgb) = rgb_opt {
                    self.params.color = rgb;
                    self.remember_color(rgb);
                    events.push(EngineEvent::Toast(format!("Picked {}", rgb_to_hex(rgb))));
                } else {
                    events.push(EngineEvent::Toast(
                        "Could not read the screen colour here".into(),
                    ));
                }
                // Return to the tool used before the picker.
                let back = self.tool_before_utility.take().unwrap_or(ToolKind::Pen);
                if back != self.params.tool {
                    events.extend(self.on_tool_changed(back));
                    self.params.tool = back;
                }
                self.dirty = true;
                events.push(EngineEvent::ParamsChanged(Box::new(self.params.clone())));
                return events;
            }
            _ => {}
        }

        if self.params.tool == ToolKind::Laser {
            // Laser emits points on hover; clicking just places a fresh point.
            self.push_laser_point(cpt.x, cpt.y, now_ms);
            self.dirty = true;
            return events;
        }

        // Tool-specific gesture start.
        if let Some(fh) = self.params.tool.freehand() {
            let speed_sensitive = fh == FreehandKind::Brush && self.params.speed_sensitive;
            let mut smoother = StrokeSmoother::new(
                self.params.smoothing,
                speed_sensitive,
                // `min_point_distance` is expressed in physical screen pixels;
                // canvas coordinates are zoom times smaller/larger.
                self.params.min_point_distance / z,
                self.params.size,
            );
            smoother.set_pressure_factor(self.pen_width_factor());
            smoother.add_sample(cpt.x, cpt.y, now_ms);
            let tip = self.params.tip.resolve(fh);
            let seed = self.next_seed();
            let meta = FreehandMeta {
                canvas,
                kind: fh,
                color: self.params.color,
                opacity: self.params.opacity,
                width: self.params.size,
                tip,
                speed_sensitive,
                seed,
                power: self.params.shape_power,
                algo: self.params.shape_algo,
                base: self.params.shape_base,
            };
            self.preview = Some(make_stroke_object(
                0,
                meta.kind,
                smoother.points().to_vec(),
                meta.color,
                meta.opacity,
                meta.width,
                meta.tip,
                meta.speed_sensitive,
                meta.seed,
            ));
            self.gesture = Some(Gesture::Freehand(FreehandG {
                meta,
                smoother,
                last_significant_move_ms: now_ms,
                last_significant_pos: Point::new(cpt.x, cpt.y),
                recognized_preview: None,
                recognized_outcome: None,
                morph: None,
                recognition_checked: false,
            }));
            self.dirty = true;
            return events;
        }

        if self.params.tool == ToolKind::Eraser {
            let before = self.canvas(canvas).objects.clone();
            let mut g = EraseG {
                canvas,
                before: Some(before),
                removed_any: false,
            };
            self.erase_at(cpt, &mut g);
            let removed = g.removed_any;
            self.gesture = Some(Gesture::Erase(g));
            self.dirty = true;
            if removed {
                events.push(EngineEvent::DocumentChanged { canvas });
            }
            return events;
        }

        if let Some(kind) = self.params.tool.shape_kind() {
            if kind == ShapeKind::Freeform {
                let fill = if self.params.fill_enabled {
                    Some(self.params.fill_color)
                } else {
                    None
                };
                let style = ShapeStyle {
                    kind,
                    color: self.params.color,
                    opacity: self.params.opacity,
                    width: self.params.size,
                    fill,
                    corner_radius: 0.0,
                };
                // Universal freeform: click to place corners (click the first
                // corner / double-click to finish), or press and drag to sketch
                // a smooth closed outline in one stroke.
                if matches!(self.gesture, Some(Gesture::Freeform(_))) {
                    let Some(Gesture::Freeform(mut g)) = self.gesture.take() else {
                        unreachable!()
                    };
                    if clicks == 2 {
                        g.hover = cpt;
                        g.pressed = false;
                        self.gesture = Some(Gesture::Freeform(g));
                        return self.finish_freeform();
                    }
                    // Clicking the first corner closes the outline.
                    if g.points.len() >= 3
                        && cpt.distance(g.points[0]) <= FREEFORM_CLOSE_SNAP_PX / z
                    {
                        g.hover = g.points[0];
                        g.pressed = false;
                        self.gesture = Some(Gesture::Freeform(g));
                        return self.finish_freeform();
                    }
                    if g.points
                        .last()
                        .map(|p| p.distance(cpt) > 3.0 / z)
                        .unwrap_or(true)
                        && g.points.len() < MAX_FREEFORM_POINTS
                    {
                        g.points.push(cpt);
                    }
                    g.hover = cpt;
                    g.pressed = true;
                    g.press_pos = cpt;
                    g.fresh = false;
                    g.dragging = false;
                    g.dragged = false;
                    g.drag_base.clear();
                    g.smoother = None;
                    self.gesture = Some(Gesture::Freeform(g));
                    self.update_freeform_preview();
                    self.dirty = true;
                    return events;
                }
                self.gesture = Some(Gesture::Freeform(FreeformG {
                    canvas,
                    points: vec![cpt],
                    hover: cpt,
                    style,
                    pressed: true,
                    press_pos: cpt,
                    fresh: true,
                    dragging: false,
                    dragged: false,
                    drag_base: Vec::new(),
                    smoother: None,
                    smoothing: self.params.smoothing,
                    min_sample_dist: (self.params.min_point_distance / z).max(0.25 / z),
                }));
                self.update_freeform_preview();
                self.dirty = true;
                return events;
            }
            let fill = if kind.is_closed() && self.params.fill_enabled {
                Some(self.params.fill_color)
            } else {
                None
            };
            let style = ShapeStyle {
                kind,
                color: self.params.color,
                opacity: self.params.opacity,
                width: self.params.size,
                fill,
                corner_radius: self.params.corner_radius,
            };
            let sides = self.params.polygon_sides;
            self.gesture = Some(Gesture::Shape(ShapeG {
                canvas,
                style,
                start: cpt,
                current: cpt,
                polygon_sides: sides,
                mods,
            }));
            self.preview = None;
            self.dirty = true;
            return events;
        }

        match self.params.tool {
            ToolKind::StickyNote => {
                // Clicking an existing note edits it; dragging creates a new note.
                let hit_idx = self.object_at_canvas(canvas, cpt, 4.0 / z);
                if let Some(idx) = hit_idx {
                    let obj = self.canvas(canvas).objects[idx].clone();
                    if let ObjectGeometry::Sticky(s) = &obj.geometry {
                        if s.rect.contains(cpt) {
                            self.begin_edit_existing(canvas, obj.id, now_ms, &mut events);
                            return events;
                        }
                    }
                }
                self.gesture = Some(Gesture::Sticky(StickyG {
                    canvas,
                    start: cpt,
                    current: cpt,
                    color: self.params.color,
                    opacity: self.params.opacity,
                    text_size: 16.0,
                }));
                self.dirty = true;
            }
            ToolKind::NumberedMarker => {
                let radius = (self.params.size * 2.4 + 6.0).clamp(14.0, 72.0);
                let opacity = self.params.opacity;
                let color = self.params.color;
                let c = self.canvas_mut(canvas);
                if !c.has_object_capacity(1) {
                    events.push(full_canvas_toast());
                    return events;
                }
                if c.next_marker >= MAX_MARKER_COUNTER {
                    events.push(EngineEvent::Toast(
                        "Marker number limit reached on this canvas".into(),
                    ));
                    return events;
                }
                let label = c.next_marker.max(1).to_string();
                c.next_marker = c.next_marker.max(1).saturating_add(1);
                let id = c.alloc_id();
                let obj = Object::new(
                    id,
                    ObjectGeometry::Marker(MarkerData {
                        center: cpt,
                        radius,
                        label,
                    }),
                    color,
                    opacity,
                );
                let before = c.objects.clone();
                c.objects.push(obj);
                c.record_before(before);
                c.selected.clear();
                self.dirty = true;
                events.push(EngineEvent::DocumentChanged { canvas });
                self.remember_color(color);
            }
            ToolKind::Spotlight => {
                self.gesture = Some(Gesture::Spotlight(SpotlightG {
                    canvas,
                    start: cpt,
                    current: cpt,
                    opacity: self.params.opacity,
                    default_radius: (self.params.size * 12.0).clamp(60.0, 220.0),
                }));
                self.dirty = true;
            }
            ToolKind::Ruler => {
                self.gesture = Some(Gesture::Ruler(RulerG {
                    canvas,
                    start: cpt,
                    current: cpt,
                    color: self.params.color,
                    opacity: self.params.opacity,
                }));
                self.dirty = true;
            }
            ToolKind::Screenshot => {
                self.gesture = Some(Gesture::Screenshot(ScreenshotG {
                    start: cpt,
                    current: cpt,
                }));
                self.dirty = true;
            }
            _ => {}
        }
        events
    }

    fn erase_at(&mut self, cpt: Point, g: &mut EraseG) {
        let canvas = g.canvas;
        let radius = self.eraser_radius_canvas();
        let ruler_tolerance = RULER_GRAB_TOLERANCE / self.zoom();
        let hits: Vec<u64> = {
            let c = self.canvas(canvas);
            c.objects
                .iter()
                .rev()
                .filter(|o| o.hit_test_scaled(cpt, radius, ruler_tolerance))
                .map(|o| o.id)
                .collect()
        };
        if hits.is_empty() {
            return;
        }
        if let Some(before) = g.before.take() {
            self.canvas_mut(canvas).record_before(before);
        }
        g.removed_any = true;
        let c = self.canvas_mut(canvas);
        c.objects.retain(|o| !hits.contains(&o.id));
        c.selected.retain(|id| !hits.contains(id));
        c.touch_revision();
        self.dirty = true;
    }

    fn update_freeform_preview(&mut self) {
        let Some(Gesture::Freeform(g)) = &self.gesture else {
            return;
        };
        self.preview = freeform_preview_object(g, self.zoom());
    }

    fn cancel_in_progress_drawing(&mut self) {
        match self.gesture.take() {
            Some(Gesture::Freehand(_))
            | Some(Gesture::Shape(_))
            | Some(Gesture::Sticky(_))
            | Some(Gesture::Spotlight(_))
            | Some(Gesture::Ruler(_))
            | Some(Gesture::Screenshot(_)) => {
                self.preview = None;
                self.dirty = true;
            }
            Some(Gesture::Marquee(_)) | Some(Gesture::Freeform(_)) | Some(Gesture::Erase(_)) => {
                self.cancel_gesture();
            }
            Some(Gesture::Move(g)) => {
                // Transforms keep their applied state (history was recorded lazily).
                self.end_transform_layer(g.canvas);
                self.preview = None;
                self.dirty = true;
            }
            Some(Gesture::Resize(g)) => {
                self.end_transform_layer(g.canvas);
                self.preview = None;
                self.dirty = true;
            }
            Some(Gesture::Rotate(g)) => {
                self.end_transform_layer(g.canvas);
                self.preview = None;
                self.dirty = true;
            }
            Some(Gesture::Vertex(g)) => {
                self.end_transform_layer(g.canvas);
                self.preview = None;
                self.dirty = true;
            }
            Some(Gesture::Pan(_)) | None => {
                self.preview = None;
                self.dirty = true;
            }
        }
    }

    fn cancel_gesture(&mut self) {
        if let Some(t) = self.transform_layer.take() {
            self.canvas_mut(t.canvas).touch_revision();
        }
        self.gesture = None;
        self.preview = None;
        self.dirty = true;
    }

    /// Gracefully finish whatever gesture is in flight when the overlay is
    /// dismissed or the tool changes (valid drawings are kept).
    fn finish_gesture_gracefully(&mut self, access: &dyn ScreenAccess) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        let Some(g) = self.gesture.take() else {
            self.preview = None;
            return events;
        };
        match g {
            Gesture::Freehand(fh) => {
                let meta = fh.meta;
                let points = fh.smoother.finish();
                if let Some(obj) = fh.recognized_preview {
                    let raw_fallback = make_stroke_object(
                        0,
                        meta.kind,
                        points,
                        meta.color,
                        meta.opacity,
                        meta.width,
                        meta.tip,
                        meta.speed_sensitive,
                        meta.seed,
                    );
                    self.preview = None;
                    events.extend(self.commit_recognized_shape(
                        meta.canvas,
                        obj,
                        Some(raw_fallback),
                        fh.recognized_outcome,
                        false,
                    ));
                } else {
                    events.extend(self.commit_freehand_points(meta, points));
                }
            }
            Gesture::Shape(sg) => {
                events.extend(self.commit_shape(&sg));
            }
            Gesture::Sticky(sg) => {
                events.extend(self.commit_sticky(sg, None));
            }
            Gesture::Spotlight(sg) => {
                events.extend(self.commit_spotlight(&sg));
            }
            Gesture::Ruler(rg) => {
                events.extend(self.commit_ruler(&rg));
            }
            Gesture::Freeform(fg) => {
                // Keep a valid outline when the tool changes, the overlay is
                // dismissed, or undo/redo interrupts the drawing.
                let fg = flush_freeform_drag(fg);
                events.extend(self.commit_freeform(fg));
            }
            Gesture::Screenshot(_) | Gesture::Marquee(_) | Gesture::Erase(_) | Gesture::Pan(_) => {
                let _ = access;
            }
            Gesture::Move(m) => {
                self.end_transform_layer(m.canvas);
                if m.dirty {
                    events.push(EngineEvent::DocumentChanged { canvas: m.canvas });
                }
            }
            Gesture::Resize(r) => {
                self.end_transform_layer(r.canvas);
                if r.before.is_none() {
                    events.push(EngineEvent::DocumentChanged { canvas: r.canvas });
                }
            }
            Gesture::Rotate(r) => {
                self.end_transform_layer(r.canvas);
                if r.before.is_none() {
                    events.push(EngineEvent::DocumentChanged { canvas: r.canvas });
                }
            }
            Gesture::Vertex(v) => {
                self.end_transform_layer(v.canvas);
                if v.before.is_none() {
                    events.push(EngineEvent::DocumentChanged { canvas: v.canvas });
                }
            }
        }
        self.preview = None;
        self.dirty = true;
        events
    }

    fn commit_freehand_points(
        &mut self,
        meta: FreehandMeta,
        points: Vec<StrokePoint>,
    ) -> Vec<EngineEvent> {
        self.preview = None;
        if points.is_empty() {
            return Vec::new();
        }
        let canvas = meta.canvas;
        if !self.canvas(canvas).has_object_capacity(1) {
            return vec![full_canvas_toast()];
        }
        if canvas_points_used(self.canvas(canvas)).saturating_add(points.len()) > MAX_CANVAS_POINTS
        {
            return vec![EngineEvent::Toast(format!(
                "Too many stroke points on this canvas (limit {MAX_CANVAS_POINTS}): erase or clear something first"
            ))];
        }
        let mut obj = make_stroke_object(
            0,
            meta.kind,
            points,
            meta.color,
            meta.opacity,
            meta.width,
            meta.tip,
            meta.speed_sensitive,
            meta.seed,
        );
        let c = self.canvas_mut(canvas);
        obj.id = c.alloc_id();
        let before = c.objects.clone();
        c.objects.push(obj);
        c.record_before(before);
        c.selected.clear();
        self.dirty = true;
        vec![EngineEvent::DocumentChanged {
            canvas: meta.canvas,
        }]
    }

    /// Commit a recognised clean shape. History records two snapshots so one
    /// Undo returns to the raw freehand contour and a second Undo removes the
    /// stroke entirely (Redo replays stroke → shape).
    fn commit_recognized_shape(
        &mut self,
        canvas: CanvasKind,
        mut obj: Object,
        raw_fallback: Option<Object>,
        outcome: Option<RecognitionOutcome>,
        announce: bool,
    ) -> Vec<EngineEvent> {
        self.preview = None;
        let c = self.canvas_mut(canvas);
        if !c.has_object_capacity(1) {
            return vec![full_canvas_toast()];
        }
        let id = c.alloc_id();
        obj.id = id;
        let original_scene = c.objects.clone();
        let raw_scene = if let Some(mut raw) = raw_fallback {
            raw.id = id;
            let mut v = original_scene.clone();
            v.push(raw);
            v
        } else {
            original_scene.clone()
        };
        let marker = c.next_marker;
        c.touch_revision();
        c.history
            .record_scene(SceneSnapshot::new(original_scene, marker));
        c.history
            .record_scene(SceneSnapshot::new(raw_scene, marker));
        let world_before = obj.world_aabb();
        c.objects.push(obj);
        c.selected.clear();
        c.selected.push(id);
        let shape_id = outcome
            .as_ref()
            .and_then(|o| o.primary().map(|c| c.shape_id.clone()));
        let ambiguous_choice = if announce {
            outcome.as_ref().and_then(|o| {
                if o.ambiguous && o.candidates.len() >= 2 {
                    Some(o.candidates.clone())
                } else {
                    None
                }
            })
        } else {
            None
        };
        let mut events = vec![EngineEvent::DocumentChanged { canvas }];
        if announce {
            events.push(EngineEvent::Toast("Shape aligned automatically".into()));
        }
        self.dirty = true;
        if let Some(sid) = shape_id {
            self.recent_shape_ids.push(sid);
            if self.recent_shape_ids.len() > 8 {
                let drop = self.recent_shape_ids.len() - 8;
                self.recent_shape_ids.drain(0..drop);
            }
        }
        if let Some(candidates) = ambiguous_choice {
            let z = self.zoom();
            self.shape_choice = Some(ShapeChoiceState {
                canvas,
                object_id: id,
                anchor: Point::new(world_before.x, world_before.bottom() + 12.0 / z.max(0.05)),
                candidates,
                selected: 0,
            });
        } else if announce {
            self.shape_choice = None;
        }
        events
    }

    fn commit_shape(&mut self, g: &ShapeG) -> Vec<EngineEvent> {
        let zoom = self.zoom();
        let (geom, min_len_ok) = build_shape_geometry(
            &g.style.kind,
            self.snap_to_grid(g.start),
            self.snap_to_grid(g.current),
            g.mods,
            g.polygon_sides,
            zoom,
        );
        if !min_len_ok {
            self.preview = None;
            return Vec::new();
        }
        let c = self.canvas_mut(g.canvas);
        if !c.has_object_capacity(1) {
            self.preview = None;
            return vec![full_canvas_toast()];
        }
        let id = c.alloc_id();
        let obj = Object::new(
            id,
            ObjectGeometry::Shape(ShapeData {
                kind: g.style.kind,
                geometry: geom,
                width: g.style.width,
                fill: g.style.fill,
                corner_radius: g.style.corner_radius,
            }),
            g.style.color,
            g.style.opacity,
        );
        let before = c.objects.clone();
        c.objects.push(obj);
        c.record_before(before);
        c.selected.clear();
        self.preview = None;
        self.dirty = true;
        vec![EngineEvent::DocumentChanged { canvas: g.canvas }]
    }

    fn commit_sticky(&mut self, g: StickyG, now_ms: Option<f64>) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        let z = self.zoom();
        // Minimum drag sizes are screen intentions (30×24 px on screen).
        let rect_pts = Rect::from_points(g.start, g.current);
        let rect = if rect_pts.w < 30.0 / z || rect_pts.h < 24.0 / z {
            Rect::from_xywh(g.start.x, g.start.y, 232.0, 148.0)
        } else {
            Rect {
                x: rect_pts.x,
                y: rect_pts.y,
                w: rect_pts.w.max(120.0),
                h: rect_pts.h.max(80.0),
            }
        };
        let c = self.canvas_mut(g.canvas);
        if !c.has_object_capacity(1) {
            self.preview = None;
            return vec![full_canvas_toast()];
        }
        let id = c.alloc_id();
        let before = c.objects.clone();
        let sd = StickyData {
            rect,
            text: String::new(),
            text_size: g.text_size,
        };
        // Ensure minimum height for the padded first line.
        let mut sd = sd;
        let min_h = 14.0 * 0.85 + 16.0 * 1.34 + 14.0;
        if sd.rect.h < min_h {
            sd.rect.h = min_h;
        }
        let obj = Object::new(id, ObjectGeometry::Sticky(sd), g.color, g.opacity);
        c.objects.push(obj);
        c.selected.clear();
        self.preview = None;
        if let Some(now) = now_ms {
            self.begin_new_sticky_edit(g.canvas, id, before, now, &mut events);
        } else {
            self.canvas_mut(g.canvas).record_before(before);
            events.push(EngineEvent::DocumentChanged { canvas: g.canvas });
        }
        self.dirty = true;
        events
    }

    fn commit_spotlight(&mut self, g: &SpotlightG) -> Vec<EngineEvent> {
        let z = self.zoom();
        let pts = Rect::from_points(g.start, g.current);
        let hole = if pts.w < 8.0 / z || pts.h < 8.0 / z {
            let r = g.default_radius;
            Rect::from_xywh(g.start.x - r, g.start.y - r, r * 2.0, r * 2.0)
        } else {
            pts
        };
        let c = self.canvas_mut(g.canvas);
        if !c.has_object_capacity(1) {
            self.preview = None;
            return vec![full_canvas_toast()];
        }
        let id = c.alloc_id();
        let obj = Object::new(
            id,
            ObjectGeometry::Spotlight(SpotlightData { hole }),
            [0, 0, 0],
            g.opacity.max(0.35),
        );
        let before = c.objects.clone();
        c.objects.push(obj);
        c.record_before(before);
        c.selected.clear();
        self.preview = None;
        self.dirty = true;
        vec![EngineEvent::DocumentChanged { canvas: g.canvas }]
    }

    fn commit_ruler(&mut self, g: &RulerG) -> Vec<EngineEvent> {
        if g.start.distance(g.current) < 4.0 / self.zoom() {
            self.preview = None;
            return Vec::new();
        }
        let c = self.canvas_mut(g.canvas);
        if !c.has_object_capacity(1) {
            self.preview = None;
            return vec![full_canvas_toast()];
        }
        let id = c.alloc_id();
        let obj = Object::new(
            id,
            ObjectGeometry::Ruler(RulerData {
                start: g.start,
                end: g.current,
            }),
            g.color,
            g.opacity,
        );
        let before = c.objects.clone();
        c.objects.push(obj);
        c.record_before(before);
        c.selected.clear();
        self.preview = None;
        self.dirty = true;
        vec![EngineEvent::DocumentChanged { canvas: g.canvas }]
    }

    fn finish_freeform(&mut self) -> Vec<EngineEvent> {
        if !matches!(self.gesture, Some(Gesture::Freeform(_))) {
            return Vec::new();
        }
        let Some(Gesture::Freeform(g)) = self.gesture.take() else {
            return Vec::new();
        };
        let g = flush_freeform_drag(g);
        self.commit_freeform(g)
    }

    fn commit_freeform(&mut self, g: FreeformG) -> Vec<EngineEvent> {
        let FreeformG {
            canvas,
            points,
            style,
            dragged,
            ..
        } = g;
        self.preview = None;
        self.dirty = true;
        let zoom = self.canvas(canvas).view.zoom.max(0.01);
        let points = if dragged {
            simplify_freeform_outline(&points, zoom)
        } else {
            points
        };
        if points.len() < 3 {
            return Vec::new();
        }
        let c = self.canvas_mut(canvas);
        if !c.has_object_capacity(1) {
            return vec![full_canvas_toast()];
        }
        if canvas_points_used(c).saturating_add(points.len()) > MAX_CANVAS_POINTS {
            return vec![EngineEvent::Toast(format!(
                "Too many stroke points on this canvas (limit {MAX_CANVAS_POINTS})"
            ))];
        }
        let id = c.alloc_id();
        let obj = Object::new(
            id,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Freeform,
                geometry: ShapeGeometry::Freeform(points),
                width: style.width,
                fill: style.fill,
                corner_radius: 0.0,
            }),
            style.color,
            style.opacity,
        );
        let before = c.objects.clone();
        c.objects.push(obj);
        c.record_before(before);
        c.selected.clear();
        vec![EngineEvent::DocumentChanged { canvas }]
    }

    pub fn pointer_move(&mut self, screen: Point, mods: Mods, now_ms: f64) -> Vec<EngineEvent> {
        // Always update hover info for eraser ring / laser / corner highlight.
        let prev_vertex_hover = self.selected_freeform_hover_vertex();
        self.hover_screen = Some(screen);
        let cpt = self.screen_to_canvas(screen);
        self.hover_canvas = Some(cpt);
        if self.selected_freeform_hover_vertex() != prev_vertex_hover {
            self.dirty = true;
        }
        let tool = self.effective_tool();
        if tool == ToolKind::Laser && self.text_edit.is_none() {
            self.push_laser_point(cpt.x, cpt.y, now_ms);
            self.dirty = true;
            return Vec::new();
        }
        if tool == ToolKind::Eraser {
            self.dirty = true;
        }

        let Some(mut gesture) = self.gesture.take() else {
            return Vec::new();
        };
        match &mut gesture {
            Gesture::Freehand(g) => {
                g.smoother.set_pressure_factor(self.pen_width_factor());
                let moved = g.smoother.add_sample(cpt.x, cpt.y, now_ms);
                let hold_ms = self.params.auto_shape_hold_ms as f64;
                let hold_enabled = self.params.auto_shape_enabled && hold_ms > 0.0;
                let dist_from_last = {
                    let dx = cpt.x - g.last_significant_pos.x;
                    let dy = cpt.y - g.last_significant_pos.y;
                    (dx * dx + dy * dy).sqrt()
                };
                let mut cancelled_recognition = false;
                if dist_from_last > 3.5 / self.zoom() {
                    g.last_significant_move_ms = now_ms;
                    g.last_significant_pos = Point::new(cpt.x, cpt.y);
                    g.recognition_checked = false;
                    // User moved again: cancel the recognised preview / morph
                    // and continue the freehand stroke from the full point list.
                    if g.recognized_preview.is_some() || g.morph.is_some() {
                        g.recognized_preview = None;
                        g.recognized_outcome = None;
                        g.morph = None;
                        cancelled_recognition = true;
                    }
                }
                let held_long_enough =
                    hold_enabled && (now_ms - g.last_significant_move_ms) >= hold_ms;
                let mut began_recognition = false;
                if g.recognized_preview.is_none() && held_long_enough && !g.recognition_checked {
                    let pts = g.smoother.points().to_vec();
                    let history = self.recent_shape_ids.clone();
                    if let Some((obj, outcome)) = recognize_freehand(&pts, &g.meta, &history) {
                        let from_obj = make_stroke_object(
                            0,
                            g.meta.kind,
                            pts,
                            g.meta.color,
                            g.meta.opacity,
                            g.meta.width,
                            g.meta.tip,
                            g.meta.speed_sensitive,
                            g.meta.seed,
                        );
                        let morph = ShapeMorph::new(&from_obj, &obj, g.meta, now_ms);
                        let frame = morph
                            .as_ref()
                            .map(|m| m.sample(now_ms))
                            .unwrap_or_else(|| obj.clone());
                        g.recognized_preview = Some(obj);
                        g.recognized_outcome = Some(outcome);
                        g.morph = morph;
                        self.preview = Some(frame);
                        self.dirty = true;
                        began_recognition = true;
                    } else {
                        g.recognition_checked = true;
                    }
                }
                if cancelled_recognition {
                    // Drop the shape/morph preview so the stroke preview is
                    // rebuilt from scratch below (never extended from morph
                    // points, which are not a prefix of the smoother points).
                    self.preview = None;
                }
                if !began_recognition
                    && g.recognized_preview.is_none()
                    && (moved || cancelled_recognition)
                {
                    let pts = g.smoother.points();
                    let m = g.meta;
                    let want_opacity = m.opacity.clamp(0.02, 1.0);
                    // Extend the existing preview stroke in place instead of
                    // cloning the whole in-progress point list on every mouse
                    // sample (O(n^2) allocation over a long stroke).
                    let mut extended = false;
                    if let Some(prev) = self.preview.as_mut() {
                        if prev.id == 0
                            && prev.color == m.color
                            && prev.opacity == want_opacity
                            && prev.rotation == 0.0
                        {
                            if let ObjectGeometry::Stroke(sd) = &mut prev.geometry {
                                if sd.kind == m.kind
                                    && sd.width == m.width
                                    && sd.tip == m.tip
                                    && sd.speed_sensitive == m.speed_sensitive
                                    && sd.seed == m.seed
                                    && sd.points.len() <= pts.len()
                                {
                                    if sd.points.len() < pts.len() {
                                        sd.points.extend_from_slice(&pts[sd.points.len()..]);
                                    }
                                    extended = true;
                                }
                            }
                        }
                    }
                    if !extended {
                        self.preview = Some(make_stroke_object(
                            0,
                            m.kind,
                            pts.to_vec(),
                            m.color,
                            m.opacity,
                            m.width,
                            m.tip,
                            m.speed_sensitive,
                            m.seed,
                        ));
                    }
                    self.dirty = true;
                }
                // While `recognized_preview` is set the shape (or running
                // morph animation advanced by `auto_shape_tick`) stays visible;
                // sub-threshold jitter does not interrupt it.
            }
            Gesture::Shape(g) => {
                g.current = cpt;
                g.mods = mods;
                let (geom, _) = build_shape_geometry(
                    &g.style.kind,
                    self.snap_to_grid(g.start),
                    self.snap_to_grid(cpt),
                    mods,
                    g.polygon_sides,
                    self.zoom(),
                );
                self.preview = Some(Object::new(
                    0,
                    ObjectGeometry::Shape(ShapeData {
                        kind: g.style.kind,
                        geometry: geom,
                        width: g.style.width,
                        fill: g.style.fill,
                        corner_radius: g.style.corner_radius,
                    }),
                    g.style.color,
                    g.style.opacity,
                ));
                self.dirty = true;
            }
            Gesture::Move(g) => {
                let mut dx = cpt.x - g.start.x;
                let mut dy = cpt.y - g.start.y;
                if mods.shift {
                    if dx.abs() >= dy.abs() {
                        dy = 0.0;
                    } else {
                        dx = 0.0;
                    }
                }
                let ddx = dx - g.last.x;
                let ddy = dy - g.last.y;
                if ddx != 0.0 || ddy != 0.0 {
                    if !g.dirty {
                        if let Some(before) = g.before.take() {
                            self.canvas_mut(g.canvas).record_before(before);
                        }
                        g.dirty = true;
                    }
                    g.last = Point::new(dx, dy);
                    // Translate the selected slots in place: no per-move object
                    // clones and no linear id search through the scene. When the
                    // moved objects render as a dynamic overlay, keep the
                    // committed scene revision stable so the cached object layer
                    // is reused frame to frame.
                    let c = self.canvas_mut(g.canvas);
                    for o in &g.originals {
                        if let Some(&idx) = g.index.get(&o.id) {
                            if let Some(slot) = c.objects.get_mut(idx) {
                                if slot.id == o.id {
                                    slot.translate(ddx, ddy);
                                }
                            }
                        }
                    }
                    if !g.overlay_only {
                        c.touch_revision();
                    }
                    self.dirty = true;
                }
            }
            Gesture::Resize(g) => {
                let zoom = self.active_canvas().view.zoom.max(0.01);
                if let Some((obj, changed)) = compute_resize(g, cpt, mods, zoom, &self.fonts) {
                    if changed {
                        if let Some(before) = g.before.take() {
                            self.canvas_mut(g.canvas).record_before(before);
                        }
                        let c = self.canvas_mut(g.canvas);
                        if let Some(slot) = c.objects.get_mut(g.index) {
                            if slot.id == obj.id {
                                *slot = obj;
                            }
                        }
                        if !g.overlay_only {
                            c.touch_revision();
                        }
                        self.dirty = true;
                    }
                }
            }
            Gesture::Rotate(g) => {
                let angle = (cpt.y - g.pivot.y).atan2(cpt.x - g.pivot.x).to_degrees();
                let mut new_rot = normalize_angle(g.obj_start.rotation + (angle - g.start_angle));
                if mods.shift {
                    new_rot = normalize_angle((new_rot / 15.0).round() * 15.0);
                }
                if (new_rot - g.obj_start.rotation).abs() > 1e-4 {
                    if let Some(before) = g.before.take() {
                        self.canvas_mut(g.canvas).record_before(before);
                    }
                    let c = self.canvas_mut(g.canvas);
                    if let Some(slot) = c.objects.get_mut(g.index) {
                        if slot.id == g.obj_start.id {
                            slot.rotation = new_rot;
                        }
                    }
                    if !g.overlay_only {
                        c.touch_revision();
                    }
                    self.dirty = true;
                }
            }
            Gesture::Vertex(g) => {
                if let Some(obj) = move_freeform_vertex(&g.obj_start, g.vertex, cpt) {
                    if let Some(before) = g.before.take() {
                        self.canvas_mut(g.canvas).record_before(before);
                    }
                    let c = self.canvas_mut(g.canvas);
                    if let Some(slot) = c.objects.get_mut(g.index) {
                        if slot.id == g.obj_id {
                            *slot = obj;
                        }
                    }
                    if !g.overlay_only {
                        c.touch_revision();
                    }
                    self.dirty = true;
                }
            }
            Gesture::Marquee(g) => {
                g.current = cpt;
                self.dirty = true;
            }
            Gesture::Pan(g) => {
                let dx = screen.x - g.start_screen.x;
                let dy = screen.y - g.start_screen.y;
                let offset = g.start_offset.add(dx, dy);
                let canvas = g.canvas;
                self.canvas_mut(canvas).view.offset = offset;
                self.dirty = true;
            }
            Gesture::Erase(g) => {
                let mut g2 = EraseG {
                    canvas: g.canvas,
                    before: g.before.take(),
                    removed_any: g.removed_any,
                };
                self.erase_at(cpt, &mut g2);
                *g = g2;
            }
            Gesture::Sticky(g) => {
                g.current = cpt;
                let r = Rect::from_points(g.start, cpt);
                let z = self.zoom();
                if r.w >= 10.0 / z && r.h >= 10.0 / z {
                    self.preview = Some(Object::new(
                        0,
                        ObjectGeometry::Sticky(StickyData {
                            rect: r,
                            text: String::new(),
                            text_size: g.text_size,
                        }),
                        g.color,
                        g.opacity,
                    ));
                } else {
                    self.preview = None;
                }
                self.dirty = true;
            }
            Gesture::Spotlight(g) => {
                g.current = cpt;
                let r = Rect::from_points(g.start, cpt);
                let z = self.zoom();
                let hole = if r.w < 4.0 / z || r.h < 4.0 / z {
                    let rad = g.default_radius;
                    Rect::from_xywh(g.start.x - rad, g.start.y - rad, rad * 2.0, rad * 2.0)
                } else {
                    r
                };
                self.preview = Some(Object::new(
                    0,
                    ObjectGeometry::Spotlight(SpotlightData { hole }),
                    [0, 0, 0],
                    g.opacity.max(0.35),
                ));
                self.dirty = true;
            }
            Gesture::Ruler(g) => {
                g.current = cpt;
                self.preview = Some(Object::new(
                    0,
                    ObjectGeometry::Ruler(RulerData {
                        start: g.start,
                        end: cpt,
                    }),
                    g.color,
                    g.opacity,
                ));
                self.dirty = true;
            }
            Gesture::Freeform(g) => {
                g.hover = cpt;
                let z = self.zoom();
                if g.pressed {
                    if !g.dragging {
                        // Holding and moving turns the press into a freehand
                        // lasso stroke instead of a clicked corner.
                        if g.press_pos.distance(cpt) > FREEFORM_DRAG_THRESHOLD_PX / z {
                            g.dragging = true;
                            g.dragged = true;
                            g.drag_base = if g.fresh {
                                Vec::new()
                            } else {
                                g.points.clone()
                            };
                            let mut sm = StrokeSmoother::new(
                                g.smoothing,
                                false,
                                g.min_sample_dist,
                                g.style.width,
                            );
                            sm.add_sample(g.press_pos.x, g.press_pos.y, now_ms);
                            g.smoother = Some(sm);
                            append_freeform_drag_sample(g, cpt, now_ms);
                        }
                    } else {
                        append_freeform_drag_sample(g, cpt, now_ms);
                    }
                }
                self.preview = freeform_preview_object(g, z);
                self.dirty = true;
            }
            Gesture::Screenshot(g) => {
                g.current = cpt;
                self.dirty = true;
            }
        }
        self.gesture = Some(gesture);
        Vec::new()
    }

    pub fn pointer_up(
        &mut self,
        button: PointerButton,
        screen: Point,
        mods: Mods,
        now_ms: f64,
        access: &dyn ScreenAccess,
    ) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        if button == PointerButton::Middle {
            if matches!(self.gesture, Some(Gesture::Pan(_))) {
                self.gesture = None;
            }
            return events;
        }
        if button != PointerButton::Left {
            return events;
        }
        let cpt = self.screen_to_canvas(screen);
        let Some(gesture) = self.gesture.take() else {
            return events;
        };
        match gesture {
            Gesture::Freehand(g) => {
                let mut g = g;
                g.smoother.set_pressure_factor(self.pen_width_factor());
                g.smoother.add_sample(cpt.x, cpt.y, now_ms);
                let hold_ms = self.params.auto_shape_hold_ms as f64;
                let hold_enabled = self.params.auto_shape_enabled && hold_ms > 0.0;
                let z = self.zoom();
                let dist_from_last = {
                    let dx = cpt.x - g.last_significant_pos.x;
                    let dy = cpt.y - g.last_significant_pos.y;
                    (dx * dx + dy * dy).sqrt()
                };
                let release_near_end = dist_from_last <= 6.0 / z;
                let held_long_enough = hold_enabled
                    && release_near_end
                    && (g.recognized_preview.is_some()
                        || (now_ms - g.last_significant_move_ms) >= hold_ms);

                let tap_guard = self.params.tap_guard_enabled
                    && g.smoother.is_accidental_tap(
                        now_ms,
                        self.params.tap_guard_distance / z,
                        self.params.tap_guard_time_ms,
                    );
                if tap_guard {
                    self.preview = None;
                    self.dirty = true;
                    return events;
                }
                let meta = g.meta;
                let raw_points = g.smoother.finish();
                let points = raw_points.clone();
                self.preview = None;
                self.dirty = true;

                // Smart shape: a quick release (< hold time) keeps the
                // original freehand stroke untouched. Holding at the end
                // commits the recognised shape (or finishes it immediately if
                // released while the morph animation is still running).
                if held_long_enough {
                    let recognized = g
                        .recognized_preview
                        .map(|obj| (obj, g.recognized_outcome.clone()))
                        .or_else(|| {
                            recognize_freehand(&raw_points, &meta, &self.recent_shape_ids)
                                .map(|(obj, o)| (obj, Some(o)))
                        });
                    if let Some((obj, outcome)) = recognized {
                        let raw_fallback = make_stroke_object(
                            0,
                            meta.kind,
                            raw_points.clone(),
                            meta.color,
                            meta.opacity,
                            meta.width,
                            meta.tip,
                            meta.speed_sensitive,
                            meta.seed,
                        );
                        return self.commit_recognized_shape(
                            meta.canvas,
                            obj,
                            Some(raw_fallback),
                            outcome,
                            true,
                        );
                    }
                }
                events.extend(self.commit_freehand_points(meta, points));
            }
            Gesture::Shape(g) => {
                let mut g = g;
                g.current = cpt;
                events.extend(self.commit_shape(&g));
            }
            Gesture::Move(g) => {
                self.end_transform_layer(g.canvas);
                if g.dirty {
                    events.push(EngineEvent::DocumentChanged { canvas: g.canvas });
                }
            }
            Gesture::Resize(g) => {
                self.end_transform_layer(g.canvas);
                if g.before.is_none() {
                    events.push(EngineEvent::DocumentChanged { canvas: g.canvas });
                }
            }
            Gesture::Rotate(g) => {
                self.end_transform_layer(g.canvas);
                if g.before.is_none() {
                    events.push(EngineEvent::DocumentChanged { canvas: g.canvas });
                }
            }
            Gesture::Vertex(g) => {
                self.end_transform_layer(g.canvas);
                if g.before.is_none() {
                    events.push(EngineEvent::DocumentChanged { canvas: g.canvas });
                }
            }
            Gesture::Pan(_) => {
                // Panning does not change the scene.
            }
            Gesture::Marquee(g) => {
                let rect = Rect::from_points(g.start, cpt);
                let z = self.zoom();
                let c = self.canvas_mut(g.canvas);
                if rect.w >= 3.0 / z && rect.h >= 3.0 / z {
                    let selected_in: Vec<u64> = c
                        .objects
                        .iter()
                        .filter(|o| o.world_aabb().intersects(&rect))
                        .map(|o| o.id)
                        .collect();
                    let mut sel = if g.additive {
                        g.previous.clone()
                    } else {
                        Vec::new()
                    };
                    for id in selected_in {
                        if !sel.contains(&id) {
                            sel.push(id);
                        }
                    }
                    c.selected = sel;
                }
                self.dirty = true;
                events.push(EngineEvent::DocumentChanged { canvas: g.canvas });
            }
            Gesture::Erase(g) => {
                self.hover_screen = Some(screen);
                self.hover_canvas = Some(cpt);
                self.dirty = true;
                if g.removed_any {
                    events.push(EngineEvent::DocumentChanged { canvas: g.canvas });
                }
            }
            Gesture::Sticky(g) => {
                let mut g = g;
                g.current = cpt;
                events.extend(self.commit_sticky(g, Some(now_ms)));
            }
            Gesture::Spotlight(g) => {
                let mut g = g;
                g.current = cpt;
                events.extend(self.commit_spotlight(&g));
            }
            Gesture::Ruler(g) => {
                let mut g = g;
                g.current = cpt;
                events.extend(self.commit_ruler(&g));
            }
            Gesture::Freeform(mut g) => {
                g.hover = cpt;
                if g.dragging || g.smoother.is_some() {
                    // Release ends a drag-sketched outline immediately.
                    append_freeform_drag_sample(&mut g, cpt, now_ms);
                    let g = flush_freeform_drag(g);
                    events.extend(self.commit_freeform(g));
                } else {
                    // A plain click just placed a corner; keep collecting.
                    g.pressed = false;
                    g.fresh = false;
                    self.gesture = Some(Gesture::Freeform(g));
                    self.dirty = true;
                }
            }
            Gesture::Screenshot(g) => {
                let rect = Rect::from_points(g.start, cpt);
                let z = self.zoom();
                if rect.w < 4.0 / z || rect.h < 4.0 / z {
                    return events;
                }
                self.preview = None;
                let screen_a = self.canvas_to_screen(Point::new(rect.x, rect.y));
                let screen_b = self.canvas_to_screen(Point::new(rect.right(), rect.bottom()));
                let screen_rect = Rect::from_points(screen_a, screen_b);
                if let Some(capture) = access.capture_region(screen_rect) {
                    events.push(EngineEvent::ScreenshotCaptured(Box::new(
                        ScreenshotResult {
                            region_canvas: rect,
                            region_screen: screen_rect,
                            capture,
                        },
                    )));
                } else {
                    events.push(EngineEvent::Toast(
                        "Screenshot failed: the screen region could not be captured".into(),
                    ));
                }
                // Return to previous tool.
                let back = self.tool_before_utility.take().unwrap_or(ToolKind::Pen);
                if back != self.params.tool {
                    let mut ev2 = self.on_tool_changed(back);
                    self.params.tool = back;
                    ev2.push(EngineEvent::ParamsChanged(Box::new(self.params.clone())));
                    events.extend(ev2);
                }
                self.dirty = true;
            }
        }
        let _ = mods;
        events
    }

    pub fn pointer_wheel(
        &mut self,
        screen: Point,
        delta_y: f32,
        delta_x: f32,
        mods: Mods,
    ) -> Vec<EngineEvent> {
        if self.params.ctrl_wheel_zoom && mods.ctrl {
            let steps = delta_y / 120.0;
            let factor =
                (1.0 + 0.12 * self.params.zoom_sensitivity.max(0.1) * steps).clamp(0.25, 4.0);
            return self.zoom_at(screen, factor);
        }
        match self.params.wheel_mode {
            WheelMode::PanZoom => {
                let step = 0.65f32;
                let (dx, dy) = if mods.shift && delta_x == 0.0 {
                    (-delta_y * step, 0.0)
                } else {
                    (-delta_x * step, delta_y * step)
                };
                self.pan_by(dx, dy)
            }
            WheelMode::AdjustSize => {
                let steps = delta_y / 120.0;
                let factor = 1.0 + steps * 0.15;
                let new_size = (self.params.size * factor.max(0.2)).clamp(0.5, 240.0);
                self.set_size(new_size)
            }
            WheelMode::Ignore => Vec::new(),
        }
    }

    pub fn pointer_cancel(&mut self) -> Vec<EngineEvent> {
        // Capture lost (alt-tab, UAC prompt...). Commit valid drawings.
        self.finish_gesture_gracefully(&NoScreen)
    }

    /// Handle Enter / Esc / Backspace for multi-click tools (freeform).
    /// Enter finishes and commits; Esc discards the in-progress outline;
    /// Backspace removes the last placed corner.
    pub fn key_command(&mut self, vk: u32) -> Vec<EngineEvent> {
        if self.text_edit.is_some() {
            return self.text_input_key(vk);
        }
        if let Some(Gesture::Freeform(_)) = self.gesture {
            if vk == 0x0D {
                return self.finish_freeform();
            }
            if vk == 0x1B {
                self.cancel_gesture();
                return Vec::new();
            }
            if vk == 0x08 {
                let z = self.zoom();
                if let Some(Gesture::Freeform(g)) = &mut self.gesture {
                    if !g.dragging && g.points.len() > 1 {
                        g.points.pop();
                        self.preview = freeform_preview_object(g, z);
                        self.dirty = true;
                    }
                }
            }
        }
        Vec::new()
    }

    // -----------------------------------------------------------------------
    // Rendering
    // -----------------------------------------------------------------------

    /// Render the active canvas into `pixmap`, which represents the screen
    /// rectangle starting at `surface_origin_screen`. Returns `true` while an
    /// animation (laser fade) needs further frames.
    pub fn render_active(
        &mut self,
        pixmap: &mut tiny_skia::Pixmap,
        surface_origin_screen: Point,
        surface_size: (u32, u32),
        opts: &RenderOptions,
    ) -> bool {
        // Legacy direct-caller contract: the caller may have pre-painted the
        // backdrop into `pixmap`; preserve it as the base layer on base miss.
        self.render_active_impl(
            pixmap,
            surface_origin_screen,
            surface_size,
            opts,
            |_| {},
            true,
        )
        .0
    }

    /// Like [`Self::render_active`], but invokes `on_cache_miss` only when the
    /// cached backdrop+grid base layer actually needs repainting. Cache-hit
    /// frames restore only the previous dynamic overlay rectangle from the
    /// committed composite layer instead of copying the whole surface.
    #[allow(clippy::too_many_arguments)]
    pub fn render_active_with_miss_hook<F: FnOnce(&mut tiny_skia::Pixmap)>(
        &mut self,
        pixmap: &mut tiny_skia::Pixmap,
        surface_origin_screen: Point,
        surface_size: (u32, u32),
        opts: &RenderOptions,
        on_cache_miss: F,
    ) -> bool {
        self.render_active_impl(
            pixmap,
            surface_origin_screen,
            surface_size,
            opts,
            on_cache_miss,
            false,
        )
        .0
    }

    /// Full render entry used by the runtime: returns whether laser animation
    /// still needs frames and the exact dirty rectangle presented this frame.
    /// Backdrop/grid, committed objects and the dynamic overlay pass are kept
    /// as separate cached layers keyed by a monotonic canvas revision.
    #[allow(clippy::too_many_arguments)]
    pub fn render_active_tracked<F: FnOnce(&mut tiny_skia::Pixmap)>(
        &mut self,
        pixmap: &mut tiny_skia::Pixmap,
        surface_origin_screen: Point,
        surface_size: (u32, u32),
        opts: &RenderOptions,
        on_cache_miss: F,
    ) -> (bool, IntRect) {
        self.render_active_impl(
            pixmap,
            surface_origin_screen,
            surface_size,
            opts,
            on_cache_miss,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_active_impl<F: FnOnce(&mut tiny_skia::Pixmap)>(
        &mut self,
        pixmap: &mut tiny_skia::Pixmap,
        surface_origin_screen: Point,
        surface_size: (u32, u32),
        opts: &RenderOptions,
        on_cache_miss: F,
        legacy_base: bool,
    ) -> (bool, IntRect) {
        let mut stats = RenderStats::default();
        set_render_quality(self.current_render_quality());
        let mut on_cache_miss = Some(on_cache_miss);
        self.trim_laser(opts.now_ms);
        let preview = self.preview.take();
        if preview
            .as_ref()
            .map_or(true, |p| !matches!(p.geometry, ObjectGeometry::Stroke(_)))
        {
            reset_preview_path_cache();
        }
        let mut cache = self.scene_cache.take();
        let active = self.active;
        // Objects being dragged/resized/rotated are rendered as a dynamic
        // overlay and excluded from the cached committed object layer.
        let excluded_ids: Vec<u64> = self
            .transform_layer
            .as_ref()
            .filter(|t| t.canvas == active)
            .map(|t| t.ids.clone())
            .unwrap_or_default();
        let (view, origin, canvas_revision, canvas_kind_code) = {
            let c = self.canvas(active);
            (
                c.view,
                match active {
                    CanvasKind::Desktop => Point::new(0.0, 0.0),
                    CanvasKind::Panel => Point::new(self.panel_rect.x, self.panel_rect.y),
                },
                c.revision,
                match active {
                    CanvasKind::Desktop => 0u32,
                    CanvasKind::Panel => 1u32,
                },
            )
        };
        let tx = origin.x + view.offset.x - surface_origin_screen.x;
        let ty = origin.y + view.offset.y - surface_origin_screen.y;
        let transform =
            tiny_skia::Transform::from_scale(view.zoom, view.zoom).post_translate(tx, ty);
        let surface_rect = Rect::from_xywh(
            surface_origin_screen.x,
            surface_origin_screen.y,
            surface_size.0 as f32,
            surface_size.1 as f32,
        );
        let visible_canvas = Rect::from_points(
            Point::new(
                (surface_origin_screen.x - origin.x - view.offset.x) / view.zoom,
                (surface_origin_screen.y - origin.y - view.offset.y) / view.zoom,
            ),
            Point::new(
                (surface_rect.right() - origin.x - view.offset.x) / view.zoom,
                (surface_rect.bottom() - origin.y - view.offset.y) / view.zoom,
            ),
        );
        let ctx = RenderCtx {
            fonts: &self.fonts,
            transform,
            scale: view.zoom,
            visible_canvas,
        };
        let grid = self.params.grid_enabled && opts.allow_grid;
        let preview_is_spotlight = preview
            .as_ref()
            .is_some_and(|p| matches!(p.geometry, ObjectGeometry::Spotlight(_)));
        let ui = if opts.show_interaction_ui {
            Some(self.build_selection_visual())
        } else {
            None
        };

        let w = surface_size.0;
        let h = surface_size.1;
        let target_len = pixmap.data().len();
        let expected_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        let valid_dims = w > 0 && h > 0 && target_len == expected_len;
        let full_rect = IntRect::from_size(w, h);
        let mut new_prev_dynamic = IntRect::EMPTY;

        // Spatial-index culling: only objects intersecting the visible canvas
        // are rasterised into the object layer.
        let visible_indices = if valid_dims {
            self.spatial_query_rect(active, visible_canvas.inflate(8.0 / view.zoom.max(0.01)))
        } else {
            Vec::new()
        };

        let mut dirty = full_rect;

        if !valid_dims {
            cache = None;
            if !legacy_base {
                if let Some(hook) = on_cache_miss.take() {
                    hook(pixmap);
                }
            }
            if grid {
                render_grid(pixmap, &ctx, self.params.grid_size, opts.grid_light, 0.22);
            }
            let canvas = match active {
                CanvasKind::Desktop => &self.desktop,
                CanvasKind::Panel => &self.panel,
            };
            let raster_start = Instant::now();
            render_scene_filtered(pixmap, &canvas.objects, None, preview.as_ref(), &ctx);
            stats.raster_us = raster_start.elapsed().as_secs_f32() * 1_000_000.0;
            let overlay_start = Instant::now();
            new_prev_dynamic = draw_dynamic_overlays(
                pixmap,
                &self.laser,
                preview.as_ref(),
                // The direct full-scene render above already paints every
                // object (including moving ones); only draw dynamic overlays.
                None,
                ui.as_ref(),
                &ctx,
                opts,
            );
            stats.overlay_us = overlay_start.elapsed().as_secs_f32() * 1_000_000.0;
            stats.full_redraw = true;
            stats.dirty_rect = dirty;
        } else {
            let fp_start = Instant::now();
            let base_key = scene_base_key(
                &view,
                origin,
                surface_origin_screen,
                surface_size,
                grid,
                self.params.grid_size,
                opts.grid_light,
                self.backdrop_stamp,
            );
            let objects_key = scene_objects_key(
                canvas_kind_code,
                canvas_revision,
                &excluded_ids,
                &view,
                origin,
                surface_origin_screen,
                surface_size,
            );
            let composite_key = {
                let mut h = SceneHasher::new(0x434f_4d50);
                h.u64(base_key);
                h.u64(objects_key);
                h.0
            };
            stats.fingerprint_us = fp_start.elapsed().as_secs_f32() * 1_000_000.0;

            if !cache
                .as_ref()
                .is_some_and(|c| c.width == w && c.height == h)
            {
                cache = SceneCache::new(w, h);
                new_prev_dynamic = IntRect::EMPTY;
            }

            let canvas = match active {
                CanvasKind::Desktop => &self.desktop,
                CanvasKind::Panel => &self.panel,
            };

            if let Some(cache) = cache.as_mut() {
                if preview_is_spotlight {
                    // Spotlight preview: reuse the base and object layers and
                    // only recompose the dim/hole mask + object layer, instead
                    // of rasterising every committed object on every move.
                    if cache.base_key != base_key {
                        let start = Instant::now();
                        if legacy_base {
                            if cache.base.data().len() == pixmap.data().len() {
                                cache.base.data_mut().copy_from_slice(pixmap.data());
                            }
                        } else if let Some(hook) = on_cache_miss.take() {
                            hook(&mut cache.base);
                        }
                        if grid {
                            render_grid(
                                &mut cache.base,
                                &ctx,
                                self.params.grid_size,
                                opts.grid_light,
                                0.22,
                            );
                        }
                        cache.base_key = base_key;
                        cache.composite_valid = false;
                        stats.base_rebuilt = true;
                        stats.raster_us += start.elapsed().as_secs_f32() * 1_000_000.0;
                    }
                    if cache.objects_key != objects_key {
                        let start = Instant::now();
                        cache.objects_layer.data_mut().fill(0);
                        render_objects_layer_excluding(
                            &mut cache.objects_layer,
                            &canvas.objects,
                            Some(&visible_indices),
                            &excluded_ids,
                            &ctx,
                        );
                        cache.objects_key = objects_key;
                        cache.composite_valid = false;
                        stats.objects_rebuilt = true;
                        stats.raster_us += start.elapsed().as_secs_f32() * 1_000_000.0;
                    }
                    let start = Instant::now();
                    pixmap.data_mut().copy_from_slice(cache.base.data());
                    render_scene_spotlights(pixmap, &canvas.objects, preview.as_ref(), &ctx);
                    pixmap.draw_pixmap(
                        0,
                        0,
                        cache.objects_layer.as_ref(),
                        &tiny_skia::PixmapPaint::default(),
                        tiny_skia::Transform::identity(),
                        None,
                    );
                    cache.composite_valid = false;
                    cache.target_ptr = pixmap.data().as_ptr() as usize;
                    stats.spotlight_preview = true;
                    stats.full_redraw = true;
                    stats.raster_us += start.elapsed().as_secs_f32() * 1_000_000.0;
                } else {
                    let mut rebuilt = false;
                    if cache.base_key != base_key {
                        let start = Instant::now();
                        if legacy_base {
                            if cache.base.data().len() == pixmap.data().len() {
                                cache.base.data_mut().copy_from_slice(pixmap.data());
                            }
                        } else if let Some(hook) = on_cache_miss.take() {
                            hook(&mut cache.base);
                        }
                        if grid {
                            render_grid(
                                &mut cache.base,
                                &ctx,
                                self.params.grid_size,
                                opts.grid_light,
                                0.22,
                            );
                        }
                        cache.base_key = base_key;
                        cache.composite_valid = false;
                        stats.base_rebuilt = true;
                        stats.raster_us += start.elapsed().as_secs_f32() * 1_000_000.0;
                        rebuilt = true;
                    }
                    if cache.objects_key != objects_key {
                        let start = Instant::now();
                        cache.objects_layer.data_mut().fill(0);
                        render_objects_layer_excluding(
                            &mut cache.objects_layer,
                            &canvas.objects,
                            Some(&visible_indices),
                            &excluded_ids,
                            &ctx,
                        );
                        cache.objects_key = objects_key;
                        cache.composite_valid = false;
                        stats.objects_rebuilt = true;
                        stats.raster_us += start.elapsed().as_secs_f32() * 1_000_000.0;
                        rebuilt = true;
                    }
                    if !cache.composite_valid || cache.fingerprint != composite_key {
                        let start = Instant::now();
                        cache.pixmap.data_mut().copy_from_slice(cache.base.data());
                        render_scene_spotlights(&mut cache.pixmap, &canvas.objects, None, &ctx);
                        cache.pixmap.draw_pixmap(
                            0,
                            0,
                            cache.objects_layer.as_ref(),
                            &tiny_skia::PixmapPaint::default(),
                            tiny_skia::Transform::identity(),
                            None,
                        );
                        cache.composite_valid = true;
                        cache.fingerprint = composite_key;
                        stats.composite_rebuilt = true;
                        stats.raster_us += start.elapsed().as_secs_f32() * 1_000_000.0;
                        rebuilt = true;
                    }
                    stats.cache_hit = !rebuilt;
                    let target_ptr = pixmap.data().as_ptr() as usize;
                    let same_target = !legacy_base && !rebuilt && cache.target_ptr == target_ptr;
                    let copy_start = Instant::now();
                    let full_redraw = if rebuilt || !same_target {
                        pixmap.data_mut().copy_from_slice(cache.pixmap.data());
                        true
                    } else if !self.prev_dynamic.is_empty() {
                        copy_rect(
                            cache.pixmap.data(),
                            pixmap.data_mut(),
                            w,
                            h,
                            self.prev_dynamic,
                        );
                        false
                    } else {
                        false
                    };
                    cache.target_ptr = target_ptr;
                    stats.copy_us = copy_start.elapsed().as_secs_f32() * 1_000_000.0;

                    let overlay_start = Instant::now();
                    let cur = draw_dynamic_overlays(
                        pixmap,
                        &self.laser,
                        preview.as_ref(),
                        (!excluded_ids.is_empty())
                            .then_some((&canvas.objects[..], &excluded_ids[..])),
                        ui.as_ref(),
                        &ctx,
                        opts,
                    );
                    stats.overlay_us = overlay_start.elapsed().as_secs_f32() * 1_000_000.0;
                    new_prev_dynamic = cur;
                    dirty = if full_redraw {
                        full_rect
                    } else {
                        self.prev_dynamic.union(&cur).clamp_to(w, h)
                    };
                    stats.full_redraw = full_redraw;
                }

                if preview_is_spotlight {
                    let overlay_start = Instant::now();
                    let cur = draw_dynamic_overlays(
                        pixmap,
                        &self.laser,
                        preview.as_ref(),
                        (!excluded_ids.is_empty())
                            .then_some((&canvas.objects[..], &excluded_ids[..])),
                        ui.as_ref(),
                        &ctx,
                        opts,
                    );
                    stats.overlay_us += overlay_start.elapsed().as_secs_f32() * 1_000_000.0;
                    new_prev_dynamic = cur;
                    dirty = full_rect;
                    stats.full_redraw = true;
                }
                stats.dirty_rect = dirty;
                if !grid && stats.base_rebuilt {
                    // base layer was rebuilt with no grid: hook already painted
                    // the complete base.
                }
            } else {
                // Allocation failure for the 3-layer cache: direct full render.
                if !legacy_base {
                    if let Some(hook) = on_cache_miss.take() {
                        hook(pixmap);
                    }
                }
                if grid {
                    render_grid(pixmap, &ctx, self.params.grid_size, opts.grid_light, 0.22);
                }
                let raster_start = Instant::now();
                render_scene_filtered(
                    pixmap,
                    &canvas.objects,
                    Some(&visible_indices),
                    preview.as_ref(),
                    &ctx,
                );
                stats.raster_us = raster_start.elapsed().as_secs_f32() * 1_000_000.0;
                let overlay_start = Instant::now();
                new_prev_dynamic = draw_dynamic_overlays(
                    pixmap,
                    &self.laser,
                    preview.as_ref(),
                    None,
                    ui.as_ref(),
                    &ctx,
                    opts,
                );
                stats.overlay_us = overlay_start.elapsed().as_secs_f32() * 1_000_000.0;
                stats.full_redraw = true;
                stats.dirty_rect = full_rect;
                dirty = full_rect;
            }
        }
        self.scene_cache = cache;
        self.preview = preview;
        self.prev_dynamic = new_prev_dynamic;
        self.render_stats = stats;
        self.dirty = false;
        (!self.laser.is_empty(), dirty)
    }

    fn build_selection_visual(&self) -> SelectionVisual {
        let mut ui = SelectionVisual::default();
        let canvas = self.active_canvas();
        let z = self.zoom();
        let editing_id = self.text_edit.as_ref().map(|e| match e.target {
            EditTarget::Text { id } | EditTarget::Sticky { id } => id,
        });
        match canvas.selected.len() {
            1 => {
                let id = canvas.selected[0];
                if let Some(obj) = canvas.find(id) {
                    if editing_id != Some(id) {
                        ui.outline = Some(obj.oriented_corners());
                        ui.handles = resize_handle_points(obj);
                        ui.rotate_anchor = Some(obj.local_to_world(Point::new(
                            obj.local_bounds().x + obj.local_bounds().w / 2.0,
                            obj.local_bounds().y,
                        )));
                        ui.rotate_handle = Some(rotate_handle_position(obj, z));
                        if let Some(pts) = freeform_vertices(obj) {
                            let hover_vertex = self
                                .hover_canvas
                                .and_then(|h| self.freeform_vertex_index_at(obj, h));
                            let active_vertex = match &self.gesture {
                                Some(Gesture::Vertex(g))
                                    if g.canvas == self.active && g.obj_id == id =>
                                {
                                    Some(g.vertex)
                                }
                                _ => hover_vertex,
                            };
                            for (i, p) in pts.iter().enumerate() {
                                ui.vertices.push(VertexVisual {
                                    position: obj.local_to_world(*p),
                                    active: active_vertex == Some(i),
                                });
                            }
                        }
                    }
                }
            }
            n if n > 1 => {
                let mut bbox: Option<Rect> = None;
                for o in canvas
                    .objects
                    .iter()
                    .filter(|o| canvas.selected.contains(&o.id))
                {
                    let a = o.world_aabb();
                    bbox = Some(match bbox {
                        Some(b) => b.union(&a),
                        None => a,
                    });
                }
                if let Some(b) = bbox {
                    let b2 = b.inflate(3.0 / z);
                    ui.multi_outline = Some([
                        Point::new(b2.x, b2.y),
                        Point::new(b2.right(), b2.y),
                        Point::new(b2.right(), b2.bottom()),
                        Point::new(b2.x, b2.bottom()),
                    ]);
                }
            }
            _ => {}
        }

        match &self.gesture {
            Some(Gesture::Marquee(g)) => {
                let r = Rect::from_points(g.start, g.current);
                if r.w >= 2.0 || r.h >= 2.0 {
                    ui.marquee = Some(r);
                }
            }
            Some(Gesture::Screenshot(g)) => {
                let r = Rect::from_points(g.start, g.current);
                if r.w >= 2.0 || r.h >= 2.0 {
                    ui.marquee = Some(r);
                }
            }
            _ => {}
        }

        // In-progress freeform corners: small dots show where each click
        // landed; the first corner lights up when the cursor can close there.
        if let Some(Gesture::Freeform(g)) = &self.gesture {
            if g.canvas == self.active {
                if g.dragging {
                    if let Some(first) = g.points.first() {
                        ui.vertices.push(VertexVisual {
                            position: *first,
                            active: false,
                        });
                    }
                } else {
                    let snap_close = g.points.len() >= 3
                        && g.points.first().is_some_and(|first| {
                            g.hover.distance(*first) <= FREEFORM_CLOSE_SNAP_PX / z
                        });
                    for (i, p) in g.points.iter().enumerate() {
                        ui.vertices.push(VertexVisual {
                            position: *p,
                            active: snap_close && i == 0,
                        });
                    }
                }
            }
        }

        if self.effective_tool() == ToolKind::Eraser && self.gesture.is_none() {
            if let Some(h) = self.hover_canvas {
                ui.eraser_ring = Some((h, self.eraser_radius_canvas()));
            }
        }
        if self.text_edit.is_some() {
            if let Some((p, h)) = self.caret_visual() {
                ui.caret = Some((p, h));
            }
        }
        if let Some(choice) = &self.shape_choice {
            if choice.canvas == self.active {
                let shown = self.choice_candidates_shown();
                if !shown.is_empty() {
                    if let Some((panel, _, _)) = self.choice_layout_screen() {
                        let a = self.screen_to_canvas(Point::new(panel.x, panel.y));
                        let b = self.screen_to_canvas(Point::new(panel.right(), panel.bottom()));
                        ui.choice_bounds = Some(Rect::from_points(a, b));
                    }
                    ui.choice = Some(ChoiceVisual {
                        anchor: choice.anchor,
                        items: shown.iter().map(|c| c.name_en.clone()).collect(),
                        selected: choice.selected.min(shown.len().saturating_sub(1)),
                    });
                }
            }
        }
        ui
    }

    /// Candidates displayed in the ambiguity popover (compact: top 4).
    fn choice_candidates_shown(&self) -> Vec<ShapeCandidate> {
        self.shape_choice
            .as_ref()
            .map(|c| c.candidates.iter().take(4).cloned().collect())
            .unwrap_or_default()
    }

    /// Screen-space layout of the ambiguity popover: panel rect and clickable
    /// item rects (with candidate indices).
    #[allow(clippy::type_complexity)]
    fn choice_layout_screen(&self) -> Option<(Rect, Vec<Rect>, Vec<usize>)> {
        let choice = self.shape_choice.as_ref()?;
        if choice.canvas != self.active {
            return None;
        }
        let shown: Vec<&ShapeCandidate> = choice.candidates.iter().take(4).collect();
        if shown.is_empty() {
            return None;
        }
        let anchor = self.canvas_to_screen(choice.anchor);
        let widths: Vec<f32> = shown
            .iter()
            .map(|c| {
                (self
                    .fonts
                    .line_width(&c.name_en, "Segoe UI", CHOICE_FONT_PX, true)
                    + CHOICE_TEXT_PAD)
                    .max(CHOICE_MIN_W)
                    .ceil()
            })
            .collect();
        let total_w: f32 =
            widths.iter().sum::<f32>() + CHOICE_GAP * widths.len().saturating_sub(1) as f32;
        let panel_w = total_w + CHOICE_PAD * 2.0;
        let panel_h = CHOICE_ITEM_H + CHOICE_PAD * 2.0;
        let px = anchor.x.round();
        let py = anchor.y.round();
        let panel = Rect::from_xywh(px, py, panel_w, panel_h);
        let mut rects = Vec::with_capacity(shown.len());
        let mut indices = Vec::with_capacity(shown.len());
        let mut cx = px + CHOICE_PAD;
        for (i, w) in widths.iter().enumerate() {
            rects.push(Rect::from_xywh(cx, py + CHOICE_PAD, *w, CHOICE_ITEM_H));
            indices.push(i);
            cx += *w + CHOICE_GAP;
        }
        Some((panel, rects, indices))
    }

    /// Apply an ambiguity-popover choice: replace the committed shape with the
    /// selected candidate while keeping the object id, colour and stroke width.
    pub fn apply_shape_choice(&mut self, idx: usize) -> Vec<EngineEvent> {
        let Some(choice) = self.shape_choice.clone() else {
            return Vec::new();
        };
        let Some(cand) = choice.candidates.get(idx).cloned() else {
            return Vec::new();
        };
        let canvas = choice.canvas;
        let id = choice.object_id;
        let c = self.canvas_mut(canvas);
        let Some(obj) = c.objects.iter_mut().find(|o| o.id == id) else {
            self.shape_choice = None;
            return Vec::new();
        };
        let ObjectGeometry::Shape(sd) = &mut obj.geometry else {
            self.shape_choice = None;
            return Vec::new();
        };
        sd.kind = cand.kind;
        sd.geometry = cand.geometry.clone();
        sd.corner_radius = cand.corner_radius;
        obj.rotation = cand.rotation;
        c.history.clear_redo();
        c.touch_revision();
        self.dirty = true;
        if let Some(ch) = self.shape_choice.as_mut() {
            ch.selected = idx;
        }
        self.recent_shape_ids.push(cand.shape_id.clone());
        if self.recent_shape_ids.len() > 8 {
            let drop = self.recent_shape_ids.len() - 8;
            self.recent_shape_ids.drain(0..drop);
        }
        vec![EngineEvent::DocumentChanged { canvas }]
    }

    /// Currently available ambiguity candidates (for runtime/tests).
    pub fn shape_choice_candidates(&self) -> Vec<String> {
        self.choice_candidates_shown()
            .into_iter()
            .map(|c| c.shape_id)
            .collect()
    }

    pub fn shape_choice_anchor(&self) -> Option<Point> {
        self.shape_choice.as_ref().map(|c| c.anchor)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn edit_object_text_len(engine: &Engine) -> usize {
    engine.edit_text_ref().len()
}

/// Map a caret byte offset in a sticky note to `(wrapped_line_index, x offset
/// within the note's text area in canvas pixels)`, following the renderer's
/// wrapping (including dropped spaces at wrap boundaries).
fn sticky_caret_line(fonts: &FontStore, s: &StickyData, caret: usize) -> (usize, f32) {
    let text = s.text.as_str();
    let max_w = (s.rect.w - 28.0).max(8.0);
    let lines = wrap_text(fonts, text, "Segoe UI", s.text_size, false, max_w);
    if lines.is_empty() {
        return (0, 0.0);
    }
    let caret = caret.min(text.len());
    let mut pos = 0usize;
    for (li, line) in lines.iter().enumerate() {
        // Move past the paragraph break that ended the previous wrapped line.
        if pos < text.len() && text.as_bytes()[pos] == b'\n' {
            pos += 1;
        }
        // Spaces dropped at a wrap boundary are skipped before matching the line.
        while pos < text.len() && text.as_bytes()[pos] == b' ' {
            pos += 1;
        }
        let line_start = pos;
        for ch in line.chars() {
            if text[pos..].starts_with(ch) {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        let line_end = pos;
        if caret <= line_end || li + 1 == lines.len() {
            let mut c = caret.clamp(line_start, line_end);
            while c > line_start && !text.is_char_boundary(c) {
                c -= 1;
            }
            let prefix_w = fonts.line_width(&text[line_start..c], "Segoe UI", s.text_size, false);
            return (li, prefix_w);
        }
    }
    (lines.len().saturating_sub(1), 0.0)
}

pub fn rgb_to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

#[allow(clippy::too_many_arguments)]
fn recognize_freehand(
    points: &[StrokePoint],
    meta: &FreehandMeta,
    history: &[String],
) -> Option<(Object, RecognitionOutcome)> {
    let pts: Vec<Point> = points.iter().map(|p| Point::new(p.x, p.y)).collect();
    let opts = RecognizeOptions {
        power: meta.power,
        algo: meta.algo,
        base: meta.base,
        history: history.to_vec(),
    };
    let outcome = recognize_detailed(&pts, &opts);
    let cand = outcome.primary()?.clone();
    let mut obj = Object::new(
        0,
        ObjectGeometry::Shape(ShapeData {
            kind: cand.kind,
            geometry: cand.geometry.clone(),
            width: meta.width.max(1.0),
            fill: None,
            corner_radius: cand.corner_radius,
        }),
        meta.color,
        meta.opacity,
    );
    obj.rotation = cand.rotation;
    Some((obj, outcome))
}

// ---------------------------------------------------------------------------
// Stroke → shape morph helpers
// ---------------------------------------------------------------------------

/// Dense outline polyline of a recognised shape in world coordinates, plus
/// whether the outline is a closed loop.
fn shape_outline_polyline(obj: &Object) -> Option<(Vec<Point>, bool)> {
    let ObjectGeometry::Shape(data) = &obj.geometry else {
        return None;
    };
    let (local, closed): (Vec<Point>, bool) = match &data.geometry {
        ShapeGeometry::Line { start, end } => {
            let mut pts = vec![*start];
            if data.kind == ShapeKind::Arrow {
                let dx = end.x - start.x;
                let dy = end.y - start.y;
                let len = (dx * dx + dy * dy).sqrt();
                if len > 0.01 {
                    let (ux, uy) = (dx / len, dy / len);
                    let (nx, ny) = (-uy, ux);
                    let head_len = (data.width * 3.8).max(14.0).min(len * 0.55);
                    let head_half = head_len * 0.42;
                    let bx = end.x - ux * head_len;
                    let by = end.y - uy * head_len;
                    pts.push(*end);
                    pts.push(Point::new(bx + nx * head_half, by + ny * head_half));
                    pts.push(Point::new(bx - nx * head_half, by - ny * head_half));
                } else {
                    pts.push(*end);
                }
            } else {
                pts.push(*end);
            }
            (pts, false)
        }
        ShapeGeometry::Rect(r) => match data.kind {
            ShapeKind::Circle | ShapeKind::Ellipse => (ellipse_polyline(*r, 64), true),
            ShapeKind::RoundedRectangle => (rounded_rect_polyline(*r, data.corner_radius), true),
            ShapeKind::Rectangle if data.corner_radius > 0.5 => {
                (rounded_rect_polyline(*r, data.corner_radius), true)
            }
            _ => (
                vec![
                    Point::new(r.x, r.y),
                    Point::new(r.right(), r.y),
                    Point::new(r.right(), r.bottom()),
                    Point::new(r.x, r.bottom()),
                ],
                true,
            ),
        },
        ShapeGeometry::Ellipse(r) => (ellipse_polyline(*r, 64), true),
        ShapeGeometry::Circle { center, radius } => {
            let r = Rect::from_xywh(
                center.x - radius,
                center.y - radius,
                radius * 2.0,
                radius * 2.0,
            );
            (ellipse_polyline(r, 64), true)
        }
        ShapeGeometry::Triangle(r) => (triangle_vertices(*r).to_vec(), true),
        ShapeGeometry::Polygon {
            center,
            radius,
            sides,
            angle_deg,
        } => (polygon_vertices(*center, *radius, *sides, *angle_deg), true),
        ShapeGeometry::Freeform(pts) => (pts.clone(), data.kind.is_closed()),
    };
    if local.len() < 2 {
        return None;
    }
    let world: Vec<Point> = local.into_iter().map(|p| obj.local_to_world(p)).collect();
    Some((world, closed))
}

fn ellipse_polyline(r: Rect, n: usize) -> Vec<Point> {
    let c = r.center();
    let rx = (r.w * 0.5).max(0.5);
    let ry = (r.h * 0.5).max(0.5);
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            Point::new(c.x + rx * a.cos(), c.y + ry * a.sin())
        })
        .collect()
}

fn rounded_rect_polyline(r: Rect, radius: f32) -> Vec<Point> {
    let rad = radius.clamp(0.0, r.w.min(r.h) * 0.5);
    if rad < 0.5 {
        return vec![
            Point::new(r.x, r.y),
            Point::new(r.right(), r.y),
            Point::new(r.right(), r.bottom()),
            Point::new(r.x, r.bottom()),
        ];
    }
    let mut pts = Vec::new();
    let steps = 4usize;
    let arcs = [
        (r.x + rad, r.y + rad, PI, FRAC_PI_2 * 1.5),
        (r.right() - rad, r.y + rad, FRAC_PI_2 * 1.5, TAU),
        (r.right() - rad, r.bottom() - rad, 0.0, FRAC_PI_2),
        (r.x + rad, r.bottom() - rad, FRAC_PI_2, PI),
    ];
    for (cx, cy, a0, a1) in arcs {
        for i in 0..=steps {
            let a = a0 + (a1 - a0) * (i as f32 / steps as f32);
            pts.push(Point::new(cx + rad * a.cos(), cy + rad * a.sin()));
        }
    }
    pts
}

fn resample_stroke_open(points: &[StrokePoint], n: usize) -> Vec<StrokePoint> {
    if points.is_empty() {
        return vec![StrokePoint::new(0.0, 0.0, 1.0); n];
    }
    if points.len() == 1 {
        return vec![points[0]; n];
    }
    let mut cum = Vec::with_capacity(points.len());
    cum.push(0.0f64);
    for w in points.windows(2) {
        let d = w[0].point().distance(w[1].point()) as f64;
        cum.push(cum.last().copied().unwrap_or(0.0) + d);
    }
    let total = *cum.last().unwrap_or(&0.0);
    if total < 1e-6 || n < 2 {
        return vec![points[0]; n];
    }
    let mut out = Vec::with_capacity(n);
    let mut seg = 0usize;
    for i in 0..n {
        let target = total * (i as f64 / (n - 1) as f64);
        while seg + 2 < points.len() && cum[seg + 1] < target {
            seg += 1;
        }
        let span = (cum[seg + 1] - cum[seg]).max(1e-9);
        let t = ((target - cum[seg]) / span).clamp(0.0, 1.0) as f32;
        let a = points[seg];
        let b = points[seg + 1];
        out.push(StrokePoint::new(
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            a.pressure + (b.pressure - a.pressure) * t,
        ));
    }
    out
}

fn open_cumulative(points: &[Point]) -> (Vec<f32>, f32) {
    let mut cum = Vec::with_capacity(points.len());
    cum.push(0.0f32);
    for w in points.windows(2) {
        cum.push(cum.last().copied().unwrap_or(0.0) + w[0].distance(w[1]));
    }
    let total = *cum.last().unwrap_or(&0.0);
    (cum, total)
}

fn closed_cumulative(points: &[Point]) -> (Vec<f32>, f32) {
    let m = points.len();
    if m == 0 {
        return (Vec::new(), 0.0);
    }
    let mut cum = Vec::with_capacity(m + 1);
    cum.push(0.0f32);
    for i in 0..m {
        let a = points[i];
        let b = points[(i + 1) % m];
        cum.push(cum.last().copied().unwrap_or(0.0) + a.distance(b));
    }
    let total = *cum.last().unwrap_or(&0.0);
    (cum, total)
}

fn sample_open_polyline(points: &[Point], cum: &[f32], total: f32, s: f32) -> Point {
    let s = s.clamp(0.0, total);
    let mut seg = 0usize;
    while seg + 2 < points.len() && cum[seg + 1] < s {
        seg += 1;
    }
    let span = (cum[seg + 1] - cum[seg]).max(1e-9);
    let t = ((s - cum[seg]) / span).clamp(0.0, 1.0);
    points[seg].lerp(points[seg + 1], t)
}

fn sample_closed_loop(points: &[Point], cum: &[f32], total: f32, s: f32) -> Point {
    let m = points.len();
    let s = s.rem_euclid(total.max(1e-9));
    let mut seg = 0usize;
    while seg + 1 < m && cum[seg + 1] <= s {
        seg += 1;
    }
    seg = seg.min(m - 1);
    let span = (cum[seg + 1] - cum[seg]).max(1e-9);
    let t = ((s - cum[seg]) / span).clamp(0.0, 1.0);
    points[seg].lerp(points[(seg + 1) % m], t)
}

fn resample_open_points(points: &[Point], n: usize) -> Vec<Point> {
    if points.is_empty() {
        return vec![Point::new(0.0, 0.0); n];
    }
    if points.len() == 1 || n < 2 {
        return vec![points[0]; n];
    }
    let (cum, total) = open_cumulative(points);
    if total < 1e-6 {
        return vec![points[0]; n];
    }
    (0..n)
        .map(|i| sample_open_polyline(points, &cum, total, total * i as f32 / (n - 1) as f32))
        .collect()
}

fn align_open_target(from: &[StrokePoint], dense: &[Point], n: usize) -> Vec<Point> {
    let mut pts = dense.to_vec();
    if pts.len() >= 2 {
        let f0 = from[0].point();
        let fl = from[from.len() - 1].point();
        let direct = pts[0].distance(f0) + pts[pts.len() - 1].distance(fl);
        let rev = pts[pts.len() - 1].distance(f0) + pts[0].distance(fl);
        if rev < direct {
            pts.reverse();
        }
    }
    resample_open_points(&pts, n)
}

fn align_closed_target(from: &[StrokePoint], dense: &[Point], n: usize) -> Vec<Point> {
    if dense.len() < 2 || n < 2 {
        return resample_open_points(dense, n);
    }
    let mut best: Option<(f32, Vec<Point>)> = None;
    for reversed in [false, true] {
        let loop_pts: Vec<Point> = if reversed {
            dense.iter().rev().copied().collect()
        } else {
            dense.to_vec()
        };
        let (cum, total) = closed_cumulative(&loop_pts);
        if total < 1e-6 {
            continue;
        }
        let p0 = from[0].point();
        // Closest point on the loop perimeter (not just a vertex) gives the
        // best morph starting phase even when the drawn stroke started mid-edge.
        let mut start_s = 0.0f32;
        let mut best_d = f32::INFINITY;
        let m = loop_pts.len();
        for i in 0..m {
            let a = loop_pts[i];
            let b = loop_pts[(i + 1) % m];
            let ab = b.sub(a);
            let len2 = ab.x * ab.x + ab.y * ab.y;
            let t = if len2 > 1e-8 {
                (((p0.x - a.x) * ab.x + (p0.y - a.y) * ab.y) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let proj = a.add(ab.x * t, ab.y * t);
            let d = proj.distance(p0);
            if d < best_d {
                best_d = d;
                start_s = cum[i] + (cum[i + 1] - cum[i]) * t;
            }
        }
        let samples: Vec<Point> = (0..n)
            .map(|i| {
                sample_closed_loop(
                    &loop_pts,
                    &cum,
                    total,
                    start_s + total * i as f32 / n as f32,
                )
            })
            .collect();
        let checkpoints = 8usize;
        let mut cost = 0.0f32;
        for k in 0..checkpoints {
            let idx = k * (n - 1) / (checkpoints - 1);
            cost += from[idx].point().distance(samples[idx]);
        }
        // Prefer the orientation matching the drawn loop direction when the
        // cost is close (keeps the morph from twisting on symmetric shapes).
        let stroke_area = {
            let mut sum = 0.0f32;
            for i in 0..from.len() {
                let a = from[i].point();
                let b = from[(i + 1) % from.len()].point();
                sum += a.x * b.y - b.x * a.y;
            }
            sum
        };
        let shape_area = {
            let mut sum = 0.0f32;
            for i in 0..loop_pts.len() {
                let a = loop_pts[i];
                let b = loop_pts[(i + 1) % loop_pts.len()];
                sum += a.x * b.y - b.x * a.y;
            }
            sum
        };
        let orientation_penalty = if stroke_area * shape_area < 0.0 {
            12.0
        } else {
            0.0
        };
        let score = cost + orientation_penalty;
        if best.as_ref().map_or(true, |(c, _)| score < *c) {
            best = Some((score, samples));
        }
    }
    best.map(|(_, s)| s)
        .unwrap_or_else(|| resample_open_points(dense, n))
}

#[allow(clippy::too_many_arguments)]
fn make_stroke_object(
    id: u64,
    kind: FreehandKind,
    points: Vec<StrokePoint>,
    color: [u8; 3],
    opacity: f32,
    width: f32,
    tip: TipShape,
    speed_sensitive: bool,
    seed: u32,
) -> Object {
    Object::new(
        id,
        ObjectGeometry::Stroke(StrokeData {
            kind,
            points,
            width,
            tip,
            speed_sensitive,
            seed,
        }),
        color,
        opacity,
    )
}

/// Corners of a user-drawn freeform shape (not catalogue shapes that also
/// happen to store a `Freeform` point list).
fn freeform_vertices(obj: &Object) -> Option<&[Point]> {
    match &obj.geometry {
        ObjectGeometry::Shape(sd) if sd.kind == ShapeKind::Freeform => match &sd.geometry {
            ShapeGeometry::Freeform(pts) => Some(pts),
            _ => None,
        },
        _ => None,
    }
}

/// Freeform shapes expose individual corner handles, so their overlapping
/// bounding-box corner handles are omitted; edge-mid handles and rotate stay.
fn resize_handle_points(obj: &Object) -> Vec<(Handle, Point)> {
    let b = obj.local_bounds();
    let c = b.center();
    let is_freeform = freeform_vertices(obj).is_some();
    let local = [
        (Handle::TopLeft, Point::new(b.x, b.y)),
        (Handle::Top, Point::new(c.x, b.y)),
        (Handle::TopRight, Point::new(b.right(), b.y)),
        (Handle::Right, Point::new(b.right(), c.y)),
        (Handle::BottomRight, Point::new(b.right(), b.bottom())),
        (Handle::Bottom, Point::new(c.x, b.bottom())),
        (Handle::BottomLeft, Point::new(b.x, b.bottom())),
        (Handle::Left, Point::new(b.x, c.y)),
    ];
    local
        .iter()
        .filter(|(h, _)| {
            !is_freeform
                || !matches!(
                    h,
                    Handle::TopLeft | Handle::TopRight | Handle::BottomLeft | Handle::BottomRight
                )
        })
        .map(|(h, p)| (*h, obj.local_to_world(*p)))
        .collect()
}

/// Move any object rotation into the freeform vertices so corner dragging can
/// work directly in canvas coordinates without shifting the rest of the shape.
fn bake_freeform_rotation(obj: &Object) -> Object {
    let mut out = obj.clone();
    if out.rotation != 0.0 {
        let pivot = out.local_bounds().center();
        let rotation = out.rotation;
        if let ObjectGeometry::Shape(sd) = &mut out.geometry {
            if let ShapeGeometry::Freeform(pts) = &mut sd.geometry {
                for p in pts.iter_mut() {
                    *p = rotate_point(*p, pivot, rotation);
                }
            }
        }
        out.rotation = 0.0;
    }
    out
}

fn move_freeform_vertex(obj_start: &Object, vertex: usize, target: Point) -> Option<Object> {
    let mut out = obj_start.clone();
    if let ObjectGeometry::Shape(sd) = &mut out.geometry {
        if let ShapeGeometry::Freeform(pts) = &mut sd.geometry {
            let slot = pts.get_mut(vertex)?;
            if slot.distance(target) <= f32::EPSILON {
                return None;
            }
            *slot = target;
            return Some(out);
        }
    }
    None
}

fn delete_freeform_vertex(obj: &Object, vertex: usize) -> Option<Object> {
    let pts = freeform_vertices(obj)?;
    if pts.len() <= 3 || vertex >= pts.len() {
        return None;
    }
    let mut out = obj.clone();
    if let ObjectGeometry::Shape(sd) = &mut out.geometry {
        if let ShapeGeometry::Freeform(pts) = &mut sd.geometry {
            pts.remove(vertex);
        }
    }
    Some(out)
}

/// Insert a corner on the closest freeform edge under `canvas_pt`.
/// Returns `None` when the click is not near an edge or is on an existing
/// corner / handle.
fn insert_freeform_vertex_on_edge(
    obj: &Object,
    canvas_pt: Point,
    max_edge_dist: f32,
    min_vertex_dist: f32,
) -> Option<Object> {
    let pts = freeform_vertices(obj)?;
    let n = pts.len();
    if n < 3 {
        return None;
    }
    let local = obj.world_to_local(canvas_pt);
    if pts.iter().any(|p| p.distance(local) <= min_vertex_dist) {
        return None;
    }
    let mut best: Option<(usize, Point, f32)> = None;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let ab = b.sub(a);
        let len2 = ab.x * ab.x + ab.y * ab.y;
        let t = if len2 <= f32::EPSILON {
            0.0
        } else {
            (((local.x - a.x) * ab.x + (local.y - a.y) * ab.y) / len2).clamp(0.0, 1.0)
        };
        let proj = Point::new(a.x + ab.x * t, a.y + ab.y * t);
        let d = local.distance(proj);
        if d <= max_edge_dist && best.map_or(true, |(_, _, bd)| d < bd) {
            best = Some((i, proj, d));
        }
    }
    let (segment, proj, _) = best?;
    let mut out = obj.clone();
    if let ObjectGeometry::Shape(sd) = &mut out.geometry {
        if let ShapeGeometry::Freeform(pts) = &mut sd.geometry {
            pts.insert(segment + 1, proj);
        }
    }
    Some(out)
}

/// Build the live preview object for an in-progress freeform gesture.
fn freeform_preview_object(g: &FreeformG, zoom: f32) -> Option<Object> {
    if g.points.is_empty() {
        return None;
    }
    let z = zoom.max(0.01);
    let mut pts = g.points.clone();
    if g.dragging {
        // Drag sketch: follow the cursor immediately (the smoother lags a
        // little behind fast movement).
        if pts
            .last()
            .map(|p| p.distance(g.hover) > 0.75 / z)
            .unwrap_or(false)
        {
            pts.push(g.hover);
        }
    } else {
        // Click mode: rubber-band to the hover point, snapping onto the first
        // corner when the cursor is close enough to close the shape.
        let close_target = g.points.len() >= 3
            && g.points
                .first()
                .is_some_and(|first| g.hover.distance(*first) <= FREEFORM_CLOSE_SNAP_PX / z);
        if close_target {
            let first = g.points[0];
            if pts.last().map_or(true, |p| p.distance(first) > 0.01) {
                pts.push(first);
            }
        } else if pts
            .last()
            .map(|p| p.distance(g.hover) > 1.0 / z)
            .unwrap_or(true)
        {
            pts.push(g.hover);
        }
    }
    Some(Object::new(
        0,
        ObjectGeometry::Shape(ShapeData {
            kind: ShapeKind::Freeform,
            geometry: ShapeGeometry::Freeform(pts),
            width: g.style.width,
            fill: g.style.fill,
            corner_radius: 0.0,
        }),
        g.style.color,
        g.style.opacity,
    ))
}

/// Feed one drag sample into the smoother and rebuild the live outline from
/// the pre-drag corners plus the smoothed stroke points.
fn append_freeform_drag_sample(g: &mut FreeformG, cpt: Point, now_ms: f64) {
    let Some(mut sm) = g.smoother.take() else {
        return;
    };
    if sm.points().len() < FREEFORM_MAX_DRAG_SAMPLES {
        sm.add_sample(cpt.x, cpt.y, now_ms);
    }
    let skip = if g.drag_base.is_empty() { 0 } else { 1 };
    g.points.clear();
    g.points.extend_from_slice(&g.drag_base);
    for sp in sm.points().iter().skip(skip) {
        let p = sp.point();
        if g.points.last().map_or(true, |l| l.distance(p) > 0.01) {
            g.points.push(p);
        }
    }
    g.smoother = Some(sm);
}

/// Finish any active drag smoother and fold its final points into `g.points`.
fn flush_freeform_drag(mut g: FreeformG) -> FreeformG {
    if let Some(sm) = g.smoother.take() {
        let finished = sm.finish();
        let skip = if g.drag_base.is_empty() { 0 } else { 1 };
        g.points.clear();
        g.points.extend_from_slice(&g.drag_base);
        for sp in finished.iter().skip(skip) {
            let p = sp.point();
            if g.points.last().map_or(true, |l| l.distance(p) > 0.01) {
                g.points.push(p);
            }
        }
        g.dragged = true;
    }
    g.dragging = false;
    g.pressed = false;
    g
}

/// Ramer–Douglas–Peucker simplification for a drag-sketched outline. Keeps the
/// vertex list compact enough for comfortable corner editing.
fn simplify_freeform_outline(points: &[Point], zoom: f32) -> Vec<Point> {
    let z = zoom.max(0.01);
    let mut pts: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if !p.x.is_finite() || !p.y.is_finite() {
            continue;
        }
        if pts.last().map_or(true, |last| last.distance(p) > 0.01) {
            pts.push(p);
        }
    }
    if pts.len() <= 3 {
        return pts;
    }
    if pts[0].distance(*pts.last().unwrap()) <= 0.5 / z {
        pts.pop();
    }
    if pts.len() <= 3 {
        return pts;
    }
    let mut eps = 1.4 / z;
    let mut best = pts.clone();
    for _ in 0..8 {
        let indices = rdp_keep_indices(&pts, eps);
        let kept: Vec<Point> = indices.into_iter().map(|i| pts[i]).collect();
        best = kept;
        if best.len() <= FREEFORM_DRAG_MAX_VERTICES {
            break;
        }
        eps *= 1.6;
    }
    if best.len() < 3 {
        // Degenerate (almost straight) drag: keep a minimal valid outline so
        // the user's stroke is not thrown away.
        let mut fallback = Vec::with_capacity(3);
        fallback.push(pts[0]);
        if pts.len() >= 3 {
            fallback.push(pts[pts.len() / 2]);
        }
        let last = *pts.last().unwrap();
        if fallback.last().map_or(true, |p| p.distance(last) > 0.01) {
            fallback.push(last);
        }
        best = fallback;
    }
    best
}

fn rdp_keep_indices(points: &[Point], epsilon: f32) -> Vec<usize> {
    let n = points.len();
    if n <= 2 {
        return (0..n).collect();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack: Vec<(usize, usize)> = vec![(0, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let mut best_d = -1.0f32;
        let mut best_i = a;
        for i in (a + 1)..b {
            let d = distance_point_segment(points[i], points[a], points[b]);
            if d > best_d {
                best_d = d;
                best_i = i;
            }
        }
        if best_d > epsilon {
            keep[best_i] = true;
            stack.push((a, best_i));
            stack.push((best_i, b));
        }
    }
    (0..n).filter(|&i| keep[i]).collect()
}

fn rotate_handle_position(obj: &Object, zoom: f32) -> Point {
    let b = obj.local_bounds();
    obj.local_to_world(Point::new(b.x + b.w / 2.0, b.y - 28.0 / zoom.max(0.01)))
}

fn resize_anchor_local(b: Rect, handle: Handle) -> Point {
    let c = b.center();
    match handle {
        Handle::TopLeft => Point::new(b.right(), b.bottom()),
        Handle::Top => Point::new(c.x, b.bottom()),
        Handle::TopRight => Point::new(b.x, b.bottom()),
        Handle::Right => Point::new(b.x, c.y),
        Handle::BottomRight => Point::new(b.x, b.y),
        Handle::Bottom => Point::new(c.x, b.y),
        Handle::BottomLeft => Point::new(b.right(), b.y),
        Handle::Left => Point::new(b.right(), c.y),
        Handle::Rotate => c,
    }
}

fn compute_resize(
    g: &ResizeG,
    canvas_pt: Point,
    mods: Mods,
    zoom: f32,
    fonts: &FontStore,
) -> Option<(Object, bool)> {
    let (affects_x, affects_y) = match g.handle {
        Handle::Left | Handle::Right => (true, false),
        Handle::Top | Handle::Bottom => (false, true),
        Handle::Rotate => (false, false),
        _ => (true, true),
    };
    let b0 = g.obj_start.local_bounds();
    let rel = rotate_point(canvas_pt, g.pivot_start, -g.rotation);
    let mut sx = 1.0f32;
    let mut sy = 1.0f32;
    if affects_x {
        let den = match g.handle {
            Handle::Left | Handle::TopLeft | Handle::BottomLeft => b0.x - g.anchor_local.x,
            _ => b0.right() - g.anchor_local.x,
        };
        if den.abs() > 0.01 {
            let min_scale = ((4.0 / zoom).max(0.5) / den.abs()).min(1.0);
            sx = ((rel.x - g.anchor_local.x) / den).clamp(min_scale, 60.0);
        }
    }
    if affects_y {
        let den = match g.handle {
            Handle::Top | Handle::TopLeft | Handle::TopRight => b0.y - g.anchor_local.y,
            _ => b0.bottom() - g.anchor_local.y,
        };
        if den.abs() > 0.01 {
            let min_scale = ((4.0 / zoom).max(0.5) / den.abs()).min(1.0);
            sy = ((rel.y - g.anchor_local.y) / den).clamp(min_scale, 60.0);
        }
    }
    if mods.shift && affects_x && affects_y {
        let s = sx.max(sy);
        sx = s;
        sy = s;
    }
    let changed = (sx - 1.0).abs() > 1e-4 || (sy - 1.0).abs() > 1e-4;
    if !changed {
        return Some((g.obj_start.clone(), false));
    }
    let mut obj = g.obj_start.clone();
    obj.geometry
        .apply_scale(g.anchor_local.x, g.anchor_local.y, sx, sy);
    // Keep cached text metrics accurate after scaling.
    if let ObjectGeometry::Text(t) = &mut obj.geometry {
        let measured = fonts.measure(&t.text, &t.font_family, t.size, t.bold, t.align);
        t.layout_size = [
            measured[0].max(t.size * 0.28),
            measured[1].max(t.size * 1.05),
        ];
    }
    // Keep the opposite anchor fixed in world space, compensating for rotation.
    let anchor_after = obj.local_to_world(g.anchor_local);
    let dx = g.anchor_world.x - anchor_after.x;
    let dy = g.anchor_world.y - anchor_after.y;
    if dx.is_finite() && dy.is_finite() {
        obj.translate(dx, dy);
    }
    Some((obj, true))
}

/// Build geometry for a drag-created shape with Shift/Alt constraints.
/// `zoom` converts the minimum drag sizes (defined in screen pixels) into
/// canvas units, so a small drag on a zoomed-in canvas still creates a shape.
/// Returns `(geometry, is_valid_size)`.
pub fn build_shape_geometry(
    kind: &ShapeKind,
    start: Point,
    end: Point,
    mods: Mods,
    polygon_sides: u32,
    zoom: f32,
) -> (ShapeGeometry, bool) {
    let z = if zoom.is_finite() {
        zoom.max(0.01)
    } else {
        1.0
    };
    let mut end = end;
    match kind {
        ShapeKind::Line | ShapeKind::Arrow | ShapeKind::DoubleArrow => {
            if mods.shift {
                let dx = end.x - start.x;
                let dy = end.y - start.y;
                let len = (dx * dx + dy * dy).sqrt();
                let angle = dy.atan2(dx);
                let snapped =
                    (angle / (std::f32::consts::PI / 12.0)).round() * (std::f32::consts::PI / 12.0);
                end = Point::new(start.x + snapped.cos() * len, start.y + snapped.sin() * len);
            }
            let valid = start.distance(end) >= 3.0 / z;
            (ShapeGeometry::Line { start, end }, valid)
        }
        ShapeKind::Circle => {
            let radius = start.distance(end);
            let valid = radius >= 2.0 / z;
            (
                ShapeGeometry::Circle {
                    center: start,
                    radius: radius.max(0.05),
                },
                valid,
            )
        }
        ShapeKind::Polygon => {
            let radius = start.distance(end);
            let angle = (end.y - start.y).atan2(end.x - start.x).to_degrees();
            let sides = polygon_sides.clamp(3, 12);
            let valid = radius >= 4.0 / z;
            (
                ShapeGeometry::Polygon {
                    center: start,
                    radius: radius.max(0.05),
                    sides,
                    angle_deg: angle,
                },
                valid,
            )
        }
        ShapeKind::Freeform => (ShapeGeometry::Freeform(vec![start]), false),
        _ => {
            // Rectangles, ellipses & triangles drag out a bounding box.
            let rect = if mods.alt {
                // Alt: draw from the centre outwards.
                let w = (end.x - start.x).abs() * 2.0;
                let h = (end.y - start.y).abs() * 2.0;
                let (mut w, mut h) = (w, h);
                if mods.shift {
                    let side = w.max(h);
                    w = side;
                    h = side;
                }
                Rect::from_center(start.x, start.y, w, h)
            } else if mods.shift {
                let side = (end.x - start.x).abs().max((end.y - start.y).abs());
                let x = if end.x >= start.x {
                    start.x
                } else {
                    start.x - side
                };
                let y = if end.y >= start.y {
                    start.y
                } else {
                    start.y - side
                };
                Rect::from_xywh(x, y, side, side)
            } else {
                Rect::from_points(start, end)
            };
            let valid = rect.w >= 3.0 / z && rect.h >= 3.0 / z;
            let geom = match kind {
                ShapeKind::Ellipse => ShapeGeometry::Ellipse(rect),
                ShapeKind::Triangle => ShapeGeometry::Triangle(rect),
                _ => ShapeGeometry::Rect(rect),
            };
            (geom, valid)
        }
    }
}

// ---------------------------------------------------------------------------
// Extended shape set and selection quick actions
// ---------------------------------------------------------------------------

/// Quick actions for the current selection (or every object on the canvas
/// when nothing is selected).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionAction {
    Straighten,
    CloseShape,
    Smooth,
    Regularize,
    RoundCorners,
    BringToFront,
    SendToBack,
    /// Align two or more selected objects to their combined left edge.
    AlignLeft,
    /// Align selected objects to the horizontal centre of their combined bounds.
    AlignCenter,
    /// Align selected objects to their combined right edge.
    AlignRight,
    /// Align selected objects to their combined top edge.
    AlignTop,
    /// Align selected objects to the vertical centre of their combined bounds.
    AlignMiddle,
    /// Align selected objects to their combined bottom edge.
    AlignBottom,
    /// Spread three or more selected objects evenly between the outermost edges.
    DistributeHorizontal,
    /// Spread three or more selected objects evenly between the topmost and bottommost edges.
    DistributeVertical,
    /// Move each selected object one step forward in z-order.
    BringForward,
    /// Move each selected object one step backward in z-order.
    SendBackward,
}

fn regular_polygon_vertices(
    center: Point,
    rx: f32,
    ry: f32,
    sides: usize,
    rotation_deg: f32,
) -> Vec<Point> {
    let rot = rotation_deg.to_radians();
    (0..sides.max(3))
        .map(|i| {
            let a = rot + std::f32::consts::TAU * i as f32 / sides.max(3) as f32;
            Point::new(center.x + rx * a.cos(), center.y + ry * a.sin())
        })
        .collect()
}

/// Vertices (in order) for the extended shape set. Shapes that already have a
/// dedicated geometry type return an empty list.
pub fn extended_shape_vertices(kind: ShapeKind, r: Rect) -> Vec<Point> {
    let cx = r.x + r.w / 2.0;
    let cy = r.y + r.h / 2.0;
    let (rx, ry) = (r.w / 2.0, r.h / 2.0);
    match kind {
        ShapeKind::RightTriangle => vec![
            Point::new(r.x, r.y),
            Point::new(r.x, r.bottom()),
            Point::new(r.right(), r.bottom()),
        ],
        ShapeKind::Diamond => vec![
            Point::new(cx, r.y),
            Point::new(r.right(), cy),
            Point::new(cx, r.bottom()),
            Point::new(r.x, cy),
        ],
        ShapeKind::Parallelogram => {
            let skew = r.w * 0.22;
            vec![
                Point::new(r.x + skew, r.y),
                Point::new(r.right(), r.y),
                Point::new(r.right() - skew, r.bottom()),
                Point::new(r.x, r.bottom()),
            ]
        }
        ShapeKind::Trapezoid => {
            let inset = r.w * 0.22;
            vec![
                Point::new(r.x + inset, r.y),
                Point::new(r.right() - inset, r.y),
                Point::new(r.right(), r.bottom()),
                Point::new(r.x, r.bottom()),
            ]
        }
        ShapeKind::Pentagon => regular_polygon_vertices(Point::new(cx, cy), rx, ry, 5, -90.0),
        ShapeKind::Hexagon => regular_polygon_vertices(Point::new(cx, cy), rx, ry, 6, -90.0),
        ShapeKind::Octagon => regular_polygon_vertices(Point::new(cx, cy), rx, ry, 8, -22.5),
        ShapeKind::Star => {
            let mut pts = Vec::with_capacity(10);
            for i in 0..10 {
                let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 5.0;
                let f = if i % 2 == 0 { 1.0 } else { 0.45 };
                pts.push(Point::new(cx + rx * f * a.cos(), cy + ry * f * a.sin()));
            }
            pts
        }
        ShapeKind::Heart => (0..28)
            .map(|i| {
                let t = i as f32 / 28.0 * std::f32::consts::TAU;
                let x = 16.0 * t.sin().powi(3);
                let y = 13.0 * t.cos()
                    - 5.0 * (2.0 * t).cos()
                    - 2.0 * (3.0 * t).cos()
                    - (4.0 * t).cos();
                Point::new(cx + x / 16.0 * rx, cy - y / 16.0 * ry)
            })
            .collect(),
        ShapeKind::Cross => {
            let ax = r.w * 0.36;
            let ay = r.h * 0.36;
            vec![
                Point::new(r.x + ax, r.y),
                Point::new(r.right() - ax, r.y),
                Point::new(r.right() - ax, r.y + ay),
                Point::new(r.right(), r.y + ay),
                Point::new(r.right(), r.bottom() - ay),
                Point::new(r.right() - ax, r.bottom() - ay),
                Point::new(r.right() - ax, r.bottom()),
                Point::new(r.x + ax, r.bottom()),
                Point::new(r.x + ax, r.bottom() - ay),
                Point::new(r.x, r.bottom() - ay),
                Point::new(r.x, r.y + ay),
                Point::new(r.x + ax, r.y + ay),
            ]
        }
        _ => Vec::new(),
    }
}

/// Geometry used by the shape gallery and by the "straighten" action.
pub fn gallery_geometry(kind: ShapeKind, r: Rect, sides: u32) -> ShapeGeometry {
    let center = Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0);
    match kind {
        ShapeKind::Line | ShapeKind::Arrow | ShapeKind::DoubleArrow => ShapeGeometry::Line {
            start: Point::new(r.x, center.y),
            end: Point::new(r.right(), center.y),
        },
        ShapeKind::Rectangle | ShapeKind::RoundedRectangle => ShapeGeometry::Rect(r),
        ShapeKind::Ellipse => ShapeGeometry::Ellipse(r),
        ShapeKind::Circle => ShapeGeometry::Circle {
            center,
            radius: r.w.min(r.h) / 2.0,
        },
        ShapeKind::Triangle => ShapeGeometry::Triangle(r),
        ShapeKind::Polygon => ShapeGeometry::Polygon {
            center,
            radius: r.w.min(r.h) / 2.0,
            sides: sides.clamp(3, 12),
            angle_deg: -90.0,
        },
        ShapeKind::Freeform => ShapeGeometry::Freeform(vec![
            Point::new(r.x, r.y),
            Point::new(r.right(), r.y),
            Point::new(r.right(), r.bottom()),
            Point::new(r.x, r.bottom()),
        ]),
        other => {
            let hand = extended_shape_vertices(other, r);
            if !hand.is_empty() {
                ShapeGeometry::Freeform(hand)
            } else if let Some(pts) = catalog_outline_vertices(other, r) {
                ShapeGeometry::Freeform(pts)
            } else {
                ShapeGeometry::Freeform(vec![
                    Point::new(r.x, r.y),
                    Point::new(r.right(), r.y),
                    Point::new(r.right(), r.bottom()),
                    Point::new(r.x, r.bottom()),
                ])
            }
        }
    }
}

/// Canonical outline from the embedded shape catalogue mapped into `r`,
/// preserving each shape's proportions inside the square gallery box.
fn catalog_outline_vertices(kind: ShapeKind, r: Rect) -> Option<Vec<Point>> {
    let catalog = super::shape_catalog::ShapeCatalog::global();
    let entry = catalog.get(kind.catalog_id()?)?;
    if entry.outline.len() < 2 {
        return None;
    }
    let cx = r.x + r.w / 2.0;
    let cy = r.y + r.h / 2.0;
    let rx = r.w / 2.0;
    let ry = r.h / 2.0;
    Some(
        entry
            .outline
            .iter()
            .map(|p| Point::new(cx + p.x * rx, cy + p.y * ry))
            .collect(),
    )
}

fn chaikin(points: &[StrokePoint]) -> Vec<StrokePoint> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut out = Vec::with_capacity(points.len() * 2);
    out.push(points[0]);
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let p = (a.pressure + b.pressure) / 2.0;
        out.push(StrokePoint::new(
            a.x * 0.75 + b.x * 0.25,
            a.y * 0.75 + b.y * 0.25,
            p,
        ));
        out.push(StrokePoint::new(
            a.x * 0.25 + b.x * 0.75,
            a.y * 0.25 + b.y * 0.75,
            p,
        ));
    }
    if let Some(last) = points.last() {
        out.push(*last);
    }
    out
}

fn straightened(obj: &Object) -> Option<(ShapeData, Option<f32>)> {
    match &obj.geometry {
        ObjectGeometry::Stroke(s) => {
            let pts: Vec<Point> = s.points.iter().map(|p| Point::new(p.x, p.y)).collect();
            let rec = super::recognize::recognize(&pts)?;
            Some((
                ShapeData {
                    kind: rec.kind,
                    geometry: rec.geometry,
                    width: s.width,
                    fill: None,
                    corner_radius: rec.corner_radius,
                },
                Some(rec.rotation),
            ))
        }
        ObjectGeometry::Shape(sd) => {
            let b = sd.geometry.bounds();
            let geom = match sd.kind {
                ShapeKind::Line | ShapeKind::Arrow | ShapeKind::DoubleArrow => match &sd.geometry {
                    ShapeGeometry::Line { start, end } => ShapeGeometry::Line {
                        start: *start,
                        end: *end,
                    },
                    _ => ShapeGeometry::Line {
                        start: Point::new(b.x, b.y + b.h / 2.0),
                        end: Point::new(b.right(), b.y + b.h / 2.0),
                    },
                },
                kind => gallery_geometry(kind, b, 5),
            };
            Some((
                ShapeData {
                    geometry: geom,
                    ..sd.clone()
                },
                None,
            ))
        }
        _ => None,
    }
}

type GeometryTransform = (ObjectGeometry, Option<f32>);

fn transformed_geometry(
    obj: &Object,
    action: SelectionAction,
    corner_radius: f32,
    polygon_sides: u32,
    max_stroke_points: usize,
) -> Option<GeometryTransform> {
    let plain = |geom: ObjectGeometry| Some((geom, None));
    match action {
        SelectionAction::Straighten => {
            let (data, rotation) = straightened(obj)?;
            Some((ObjectGeometry::Shape(data), rotation))
        }
        SelectionAction::CloseShape => match &obj.geometry {
            ObjectGeometry::Shape(sd) => match &sd.geometry {
                ShapeGeometry::Freeform(pts) if pts.len() >= 3 => {
                    let mut pts = pts.clone();
                    if pts.first() != pts.last() {
                        pts.push(pts[0]);
                    }
                    plain(ObjectGeometry::Shape(ShapeData {
                        geometry: ShapeGeometry::Freeform(pts),
                        ..sd.clone()
                    }))
                }
                _ => None,
            },
            _ => None,
        },
        SelectionAction::Smooth => match &obj.geometry {
            ObjectGeometry::Stroke(sd) if sd.points.len() >= 3 => {
                // Chaikin doubles the point count: refuse growth that would
                // exceed the per-stroke or remaining per-canvas point budget.
                let new_len = sd.points.len().saturating_mul(2).saturating_sub(1);
                if new_len > max_stroke_points {
                    return None;
                }
                let mut sd = sd.clone();
                sd.points = chaikin(&sd.points);
                plain(ObjectGeometry::Stroke(sd))
            }
            _ => None,
        },
        SelectionAction::Regularize => match &obj.geometry {
            ObjectGeometry::Shape(sd) => {
                let b = sd.geometry.bounds();
                let side = b.w.max(b.h).max(4.0);
                let rect = Rect::from_xywh(
                    b.x + b.w / 2.0 - side / 2.0,
                    b.y + b.h / 2.0 - side / 2.0,
                    side,
                    side,
                );
                let kind = if sd.kind == ShapeKind::Ellipse {
                    ShapeKind::Circle
                } else {
                    sd.kind
                };
                let geom = match kind {
                    ShapeKind::Polygon => ShapeGeometry::Polygon {
                        center: Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
                        radius: side / 2.0,
                        sides: polygon_sides.clamp(3, 12),
                        angle_deg: -90.0,
                    },
                    _ => gallery_geometry(kind, rect, polygon_sides),
                };
                plain(ObjectGeometry::Shape(ShapeData {
                    kind,
                    geometry: geom,
                    ..sd.clone()
                }))
            }
            _ => None,
        },
        SelectionAction::RoundCorners => match &obj.geometry {
            ObjectGeometry::Shape(sd) if sd.kind == ShapeKind::Rectangle => {
                plain(ObjectGeometry::Shape(ShapeData {
                    kind: ShapeKind::RoundedRectangle,
                    corner_radius: corner_radius.max(6.0),
                    ..sd.clone()
                }))
            }
            _ => None,
        },
        SelectionAction::BringToFront
        | SelectionAction::SendToBack
        | SelectionAction::BringForward
        | SelectionAction::SendBackward
        | SelectionAction::AlignLeft
        | SelectionAction::AlignCenter
        | SelectionAction::AlignRight
        | SelectionAction::AlignTop
        | SelectionAction::AlignMiddle
        | SelectionAction::AlignBottom
        | SelectionAction::DistributeHorizontal
        | SelectionAction::DistributeVertical => None,
    }
}

/// Align or distribute selected objects by translating them in place. Returns
/// how many objects actually moved (0 means the selection was already aligned
/// or too small, so no undo step is recorded). Align needs 2+ objects,
/// distribute needs 3+ objects; both use the combined world bounds.
fn align_or_distribute(
    c: &mut Canvas,
    selected: &std::collections::HashSet<u64>,
    action: SelectionAction,
) -> usize {
    let picked: Vec<usize> = c
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| selected.contains(&o.id))
        .map(|(i, _)| i)
        .collect();
    let needed = match action {
        SelectionAction::DistributeHorizontal | SelectionAction::DistributeVertical => 3,
        _ => 2,
    };
    if picked.len() < needed {
        return 0;
    }
    let bounds: Vec<Rect> = picked.iter().map(|&i| c.objects[i].world_aabb()).collect();
    let union = bounds.iter().skip(1).fold(bounds[0], |acc, b| acc.union(b));
    let mut deltas = vec![(0.0f32, 0.0f32); picked.len()];
    let ucx = union.x + union.w / 2.0;
    let ucy = union.y + union.h / 2.0;
    match action {
        SelectionAction::AlignLeft => {
            for (d, b) in deltas.iter_mut().zip(&bounds) {
                d.0 = union.x - b.x;
            }
        }
        SelectionAction::AlignCenter => {
            for (d, b) in deltas.iter_mut().zip(&bounds) {
                d.0 = ucx - (b.x + b.w / 2.0);
            }
        }
        SelectionAction::AlignRight => {
            for (d, b) in deltas.iter_mut().zip(&bounds) {
                d.0 = (union.x + union.w) - (b.x + b.w);
            }
        }
        SelectionAction::AlignTop => {
            for (d, b) in deltas.iter_mut().zip(&bounds) {
                d.1 = union.y - b.y;
            }
        }
        SelectionAction::AlignMiddle => {
            for (d, b) in deltas.iter_mut().zip(&bounds) {
                d.1 = ucy - (b.y + b.h / 2.0);
            }
        }
        SelectionAction::AlignBottom => {
            for (d, b) in deltas.iter_mut().zip(&bounds) {
                d.1 = (union.y + union.h) - (b.y + b.h);
            }
        }
        SelectionAction::DistributeHorizontal => {
            let mut order: Vec<usize> = (0..bounds.len()).collect();
            order.sort_by(|&a, &b| {
                (bounds[a].x + bounds[a].w / 2.0)
                    .partial_cmp(&(bounds[b].x + bounds[b].w / 2.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let total_w: f32 = order.iter().map(|&i| bounds[i].w).sum();
            let gap = (union.w - total_w) / (order.len() - 1) as f32;
            let mut cursor = union.x;
            for &idx in &order {
                deltas[idx].0 = cursor - bounds[idx].x;
                cursor += bounds[idx].w + gap;
            }
        }
        SelectionAction::DistributeVertical => {
            let mut order: Vec<usize> = (0..bounds.len()).collect();
            order.sort_by(|&a, &b| {
                (bounds[a].y + bounds[a].h / 2.0)
                    .partial_cmp(&(bounds[b].y + bounds[b].h / 2.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let total_h: f32 = order.iter().map(|&i| bounds[i].h).sum();
            let gap = (union.h - total_h) / (order.len() - 1) as f32;
            let mut cursor = union.y;
            for &idx in &order {
                deltas[idx].1 = cursor - bounds[idx].y;
                cursor += bounds[idx].h + gap;
            }
        }
        _ => return 0,
    }
    let mut moved = 0usize;
    for (&idx, &(dx, dy)) in picked.iter().zip(&deltas) {
        if dx.abs() > 1e-4 || dy.abs() > 1e-4 {
            c.objects[idx].translate(dx, dy);
            moved += 1;
        }
    }
    moved
}

// ---------------------------------------------------------------------------
// Dynamic overlay dirty boxes (dirty-rect presentation)
// ---------------------------------------------------------------------------

fn map_rect_to_pixels(rect: Rect, ctx: &RenderCtx) -> Rect {
    let corners = [
        Point::new(rect.x, rect.y),
        Point::new(rect.x + rect.w, rect.y),
        Point::new(rect.x + rect.w, rect.y + rect.h),
        Point::new(rect.x, rect.y + rect.h),
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in corners {
        let mut sp = tiny_skia::Point::from_xy(p.x, p.y);
        ctx.transform.map_point(&mut sp);
        min_x = min_x.min(sp.x);
        min_y = min_y.min(sp.y);
        max_x = max_x.max(sp.x);
        max_y = max_y.max(sp.y);
    }
    Rect::from_xywh(
        min_x,
        min_y,
        (max_x - min_x).max(0.0),
        (max_y - min_y).max(0.0),
    )
}

fn object_pixel_dirty(obj: &Object, ctx: &RenderCtx, w: u32, h: u32) -> IntRect {
    if matches!(obj.geometry, ObjectGeometry::Spotlight(_)) {
        return IntRect::from_size(w, h);
    }
    let b = obj.world_aabb();
    if !b.x.is_finite() || !b.y.is_finite() || !b.w.is_finite() || !b.h.is_finite() {
        return IntRect::from_size(w, h);
    }
    // Sticky notes cast a soft shadow, ruler ticks and rotated markers can
    // extend beyond the tight local bounds: inflate by a safe screen margin.
    IntRect::from_rect_f32(map_rect_to_pixels(b, ctx), 12.0).clamp_to(w, h)
}

fn laser_pixel_dirty(
    points: &[LaserPoint],
    now_ms: f64,
    ctx: &RenderCtx,
    w: u32,
    h: u32,
) -> IntRect {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for p in points {
        let age = now_ms - p.time_ms;
        if !age.is_finite() || age >= LASER_LIFETIME_MS {
            continue;
        }
        let mut sp = tiny_skia::Point::from_xy(p.x, p.y);
        ctx.transform.map_point(&mut sp);
        if !sp.x.is_finite() || !sp.y.is_finite() {
            return IntRect::from_size(w, h);
        }
        min_x = min_x.min(sp.x);
        min_y = min_y.min(sp.y);
        max_x = max_x.max(sp.x);
        max_y = max_y.max(sp.y);
        any = true;
    }
    if !any {
        return IntRect::EMPTY;
    }
    // Glow radius is 19px + anti-alias slack.
    IntRect::from_rect_f32(
        Rect::from_xywh(min_x, min_y, max_x - min_x, max_y - min_y),
        28.0,
    )
    .clamp_to(w, h)
}

fn selection_pixel_dirty(ui: &SelectionVisual, ctx: &RenderCtx, w: u32, h: u32) -> IntRect {
    let mut out = IntRect::EMPTY;
    let mut add_point = |p: Point, margin: f32| {
        let mut sp = tiny_skia::Point::from_xy(p.x, p.y);
        ctx.transform.map_point(&mut sp);
        if sp.x.is_finite() && sp.y.is_finite() {
            out = out.union(
                &IntRect::from_rect_f32(Rect::from_xywh(sp.x, sp.y, 0.0, 0.0), margin)
                    .clamp_to(w, h),
            );
        } else {
            out = IntRect::from_size(w, h);
        }
    };
    for corners in [ui.outline.as_ref(), ui.multi_outline.as_ref()]
        .into_iter()
        .flatten()
    {
        for p in corners {
            add_point(*p, 8.0);
        }
    }
    for (_, p) in &ui.handles {
        add_point(*p, 16.0);
    }
    for v in &ui.vertices {
        add_point(v.position, 16.0);
    }
    if let Some(p) = ui.rotate_handle {
        add_point(p, 18.0);
    }
    if let Some(p) = ui.rotate_anchor {
        add_point(p, 10.0);
    }
    if let Some(rect) = ui.marquee {
        out = out.union(&IntRect::from_rect_f32(map_rect_to_pixels(rect, ctx), 4.0).clamp_to(w, h));
    }
    if let Some((center, radius)) = ui.eraser_ring {
        let r_px = (radius * ctx.scale).abs().max(0.0) + 8.0;
        let mut sp = tiny_skia::Point::from_xy(center.x, center.y);
        ctx.transform.map_point(&mut sp);
        out = out.union(
            &IntRect::from_rect_f32(Rect::from_xywh(sp.x, sp.y, 0.0, 0.0), r_px).clamp_to(w, h),
        );
    }
    if let Some((origin, height)) = ui.caret {
        let mut sp = tiny_skia::Point::from_xy(origin.x, origin.y);
        ctx.transform.map_point(&mut sp);
        let h_px = (height * ctx.scale).abs().max(0.0);
        out = out.union(
            &IntRect::from_rect_f32(Rect::from_xywh(sp.x, sp.y, 0.0, h_px), 6.0).clamp_to(w, h),
        );
    }
    if let Some(rect) = ui.choice_bounds {
        out = out.union(&IntRect::from_rect_f32(map_rect_to_pixels(rect, ctx), 6.0).clamp_to(w, h));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_dynamic_overlays(
    pixmap: &mut tiny_skia::Pixmap,
    laser: &[LaserPoint],
    preview: Option<&Object>,
    moving: Option<(&[Object], &[u64])>,
    ui: Option<&SelectionVisual>,
    ctx: &RenderCtx,
    opts: &RenderOptions,
) -> IntRect {
    let w = pixmap.width();
    let h = pixmap.height();
    let mut cur = IntRect::EMPTY;
    // Objects being dragged/resized/rotated are excluded from the committed
    // object layer and rasterised here (no persistent path-cache churn).
    if let Some((objects, ids)) = moving {
        for obj in objects {
            if ids.binary_search(&obj.id).is_ok() {
                cur = cur.union(&object_pixel_dirty(obj, ctx, w, h));
                render_preview_object(pixmap, obj, ctx);
            }
        }
    }
    if let Some(preview) = preview {
        if !matches!(preview.geometry, ObjectGeometry::Spotlight(_)) {
            cur = cur.union(&object_pixel_dirty(preview, ctx, w, h));
            render_preview_object(pixmap, preview, ctx);
        }
    }
    if !laser.is_empty() {
        let b = laser_pixel_dirty(laser, opts.now_ms, ctx, w, h);
        cur = cur.union(&b);
        render_laser(pixmap, laser, ctx, opts.now_ms);
    }
    if let Some(ui) = ui {
        let b = selection_pixel_dirty(ui, ctx, w, h);
        cur = cur.union(&b);
        render_selection_ui(pixmap, ctx, ui, opts.accent);
    }
    cur.clamp_to(w, h)
}

// ---------------------------------------------------------------------------
// Committed-scene fingerprint (DR-12 cache key)
// ---------------------------------------------------------------------------

/// Small FNV-1a style mixer used only for cache keys. Covers every field that
/// can change committed-scene pixels, so a cache hit is always visually exact.
struct SceneHasher(u64);

impl SceneHasher {
    fn new(tag: u64) -> Self {
        SceneHasher(0xcbf2_9ce4_8422_2325 ^ tag)
    }
    #[inline]
    fn u32(&mut self, v: u32) {
        self.0 ^= v as u64;
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }
    #[inline]
    fn u64(&mut self, v: u64) {
        self.u32(v as u32);
        self.u32((v >> 32) as u32);
    }
    #[inline]
    fn bool(&mut self, v: bool) {
        self.u32(v as u32);
    }
    #[inline]
    fn f32(&mut self, v: f32) {
        // Normalise -0.0 so it hashes like +0.0.
        let bits = if v == 0.0 {
            0.0f32.to_bits()
        } else {
            v.to_bits()
        };
        self.u32(bits);
    }
    fn point(&mut self, p: Point) {
        self.f32(p.x);
        self.f32(p.y);
    }
}

#[allow(clippy::too_many_arguments)]
fn scene_base_key(
    view: &View,
    origin: Point,
    surface_origin: Point,
    surface_size: (u32, u32),
    grid: bool,
    grid_size: f32,
    grid_light: bool,
    backdrop_stamp: u64,
) -> u64 {
    let mut h = SceneHasher::new(0x4241_5345);
    h.f32(view.zoom);
    h.point(view.offset);
    h.point(origin);
    h.point(surface_origin);
    h.u32(surface_size.0);
    h.u32(surface_size.1);
    h.bool(grid);
    h.f32(grid_size);
    h.bool(grid_light);
    h.u64(backdrop_stamp);
    h.0 | 1
}

#[allow(clippy::too_many_arguments)]
fn scene_objects_key(
    canvas_kind: u32,
    revision: u64,
    excluded_ids: &[u64],
    view: &View,
    origin: Point,
    surface_origin: Point,
    surface_size: (u32, u32),
) -> u64 {
    let mut h = SceneHasher::new(0x4f42_4a53);
    h.u32(canvas_kind);
    h.u64(revision);
    h.u32(excluded_ids.len() as u32);
    for id in excluded_ids {
        h.u64(*id);
    }
    h.f32(view.zoom);
    h.point(view.offset);
    h.point(origin);
    h.point(surface_origin);
    h.u32(surface_size.0);
    h.u32(surface_size.1);
    h.0 | 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::AppSettings;
    use crate::drawing::recognize::recognize;

    fn test_fonts() -> Arc<FontStore> {
        static FONTS: std::sync::OnceLock<Arc<FontStore>> = std::sync::OnceLock::new();
        FONTS.get_or_init(|| Arc::new(FontStore::new())).clone()
    }

    fn engine(tool: ToolKind) -> Engine {
        let mut s = AppSettings::default();
        s.drawing.tool = tool;
        s.mouse.tap_guard_enabled = false;
        s.mouse.min_point_distance = 0.0;
        Engine::new(&s, test_fonts())
    }

    #[test]
    fn quick_text_controls_update_params_and_settings() {
        let mut e = engine(ToolKind::Pen);
        let mut s = AppSettings::default();
        let ev = e.set_font_size(48.0);
        assert!(matches!(ev.last(), Some(EngineEvent::ParamsChanged(_))));
        assert_eq!(e.params.font_size, 48.0);
        e.adjust_font_size(4.0);
        assert_eq!(e.params.font_size, 52.0);
        e.set_font_size(1000.0);
        assert_eq!(e.params.font_size, FONT_SIZE_MAX);
        e.set_font_size(-5.0);
        assert_eq!(e.params.font_size, FONT_SIZE_MIN);
        e.set_font_size(64.0);
        assert!(
            e.set_font_size(64.0).is_empty(),
            "unchanged size is a no-op"
        );
        e.toggle_font_bold();
        assert!(e.params.font_bold);
        e.set_text_align(TextAlign::Center);
        assert_eq!(e.params.text_align, TextAlign::Center);
        e.toggle_snap_to_grid();
        assert!(e.params.snap_to_grid);
        e.adjust_smoothing(0.6);
        assert!((e.params.smoothing - 1.0).abs() < 1e-4);
        e.adjust_smoothing(-5.0);
        assert!(e.params.smoothing.abs() < 1e-4);
        assert!(e.params.apply_to_settings(&mut s));
        assert_eq!(s.drawing.font_size, 64.0);
        assert!(s.drawing.font_bold);
        assert_eq!(s.drawing.text_align, TextAlign::Center);
        assert!(s.drawing.snap_to_grid);
        assert!((s.drawing.smoothing - 0.0).abs() < 1e-4);
    }

    #[test]
    fn editing_text_follows_live_font_size_changes() {
        let mut e = engine(ToolKind::Text);
        e.pointer_down(
            PointerButton::Left,
            Point::new(60.0, 60.0),
            Mods::default(),
            100.0,
            &NoScreen,
        );
        e.pointer_up(
            PointerButton::Left,
            Point::new(60.0, 60.0),
            Mods::default(),
            120.0,
            &NoScreen,
        );
        assert!(
            e.is_text_editing(),
            "click with the text tool starts editing"
        );
        for ch in "Hi".chars() {
            e.text_input_char(ch);
        }
        e.set_font_size(72.0);
        let size = e
            .active_canvas()
            .objects
            .iter()
            .find_map(|o| match &o.geometry {
                ObjectGeometry::Text(t) => Some(t.size),
                _ => None,
            })
            .expect("text object exists while editing");
        assert!((size - 72.0).abs() < 1e-4, "edited text follows font size");
        e.finish_text_edit(true);
        assert_eq!(e.params.font_size, 72.0);
    }

    #[test]
    fn committed_scene_cache_matches_fresh_render_and_invalidates() {
        let mut e = engine(ToolKind::Rectangle);
        left_drag(
            &mut e,
            Point::new(30.0, 30.0),
            Point::new(120.0, 90.0),
            4,
            100.0,
            10.0,
        );
        let opts = RenderOptions {
            now_ms: 1000.0,
            ..Default::default()
        };
        let mut a = tiny_skia::Pixmap::new(200, 160).unwrap();
        e.render_active(&mut a, Point::new(0.0, 0.0), (200, 160), &opts);
        // Second render is served from the committed-scene cache.
        let mut b = tiny_skia::Pixmap::new(200, 160).unwrap();
        e.render_active(&mut b, Point::new(0.0, 0.0), (200, 160), &opts);
        assert_eq!(a.data(), b.data(), "cache hit must equal the first render");
        assert!(e.scene_cache.is_some(), "committed scene layer is cached");
        // A cold engine renders the same pixels.
        let mut fresh = engine(ToolKind::Rectangle);
        left_drag(
            &mut fresh,
            Point::new(30.0, 30.0),
            Point::new(120.0, 90.0),
            4,
            100.0,
            10.0,
        );
        let mut c = tiny_skia::Pixmap::new(200, 160).unwrap();
        fresh.render_active(&mut c, Point::new(0.0, 0.0), (200, 160), &opts);
        assert_eq!(a.data(), c.data());
        // Undo changes the scene: the cache invalidates and matches a cold render.
        e.undo();
        let mut d = tiny_skia::Pixmap::new(200, 160).unwrap();
        e.render_active(&mut d, Point::new(0.0, 0.0), (200, 160), &opts);
        assert_ne!(a.data(), d.data(), "cache must invalidate after undo");
        fresh.undo();
        let mut f = tiny_skia::Pixmap::new(200, 160).unwrap();
        fresh.render_active(&mut f, Point::new(0.0, 0.0), (200, 160), &opts);
        assert_eq!(d.data(), f.data());
        // Switching the backdrop stamp invalidates the cache key (the runtime
        // painted a different backdrop); committed pixels are unchanged but
        // the layer is rebuilt for the new stamp.
        let before_fp = e.scene_cache.as_ref().unwrap().fingerprint;
        e.set_backdrop_stamp(42);
        let mut g = tiny_skia::Pixmap::new(200, 160).unwrap();
        e.render_active(&mut g, Point::new(0.0, 0.0), (200, 160), &opts);
        assert_ne!(e.scene_cache.as_ref().unwrap().fingerprint, before_fp);
        assert_eq!(g.data(), f.data());
        e.drop_scene_cache();
        assert!(e.scene_cache.is_none());
    }

    #[test]
    fn cache_miss_hook_runs_on_miss_only_and_is_not_needed_for_cache_hits() {
        let mut e = engine(ToolKind::Rectangle);
        left_drag(
            &mut e,
            Point::new(30.0, 30.0),
            Point::new(120.0, 90.0),
            4,
            100.0,
            10.0,
        );
        let opts = RenderOptions {
            now_ms: 1000.0,
            ..Default::default()
        };
        let mut misses = 0u32;
        let mut a = tiny_skia::Pixmap::new(200, 160).unwrap();
        {
            let mut hook = |pm: &mut tiny_skia::Pixmap| {
                misses += 1;
                pm.data_mut().fill(0);
            };
            e.render_active_with_miss_hook(
                &mut a,
                Point::new(0.0, 0.0),
                (200, 160),
                &opts,
                &mut hook,
            );
        }
        assert_eq!(misses, 1, "cold render must invoke the miss hook");
        let mut hook = |_pm: &mut tiny_skia::Pixmap| misses += 1;
        let mut b = tiny_skia::Pixmap::new(200, 160).unwrap();
        e.render_active_with_miss_hook(&mut b, Point::new(0.0, 0.0), (200, 160), &opts, &mut hook);
        assert_eq!(misses, 1, "cache hit must not invoke the miss hook");
        assert_eq!(a.data(), b.data(), "cache hit copies the complete layer");
        // Changing the backdrop stamp forces a miss and runs the hook again.
        e.set_backdrop_stamp(7);
        let mut hook = |pm: &mut tiny_skia::Pixmap| {
            misses += 1;
            pm.data_mut().fill(0);
        };
        let mut c = tiny_skia::Pixmap::new(200, 160).unwrap();
        e.render_active_with_miss_hook(&mut c, Point::new(0.0, 0.0), (200, 160), &opts, &mut hook);
        assert_eq!(misses, 2);
    }

    #[test]
    fn long_freehand_preview_extends_points_in_place() {
        let mut e = engine(ToolKind::Pen);
        e.params.auto_shape_enabled = false;
        e.pointer_down(
            PointerButton::Left,
            Point::new(10.0, 10.0),
            Mods::default(),
            0.0,
            &NoScreen,
        );
        for i in 1..=40 {
            e.pointer_move(
                Point::new(10.0 + i as f32 * 3.0, 10.0 + (i % 5) as f32),
                Mods::default(),
                i as f64 * 8.0,
            );
        }
        let ObjectGeometry::Stroke(sd) = &e.preview.as_ref().expect("preview").geometry else {
            panic!("expected stroke preview");
        };
        let smoother_points = e
            .gesture
            .as_ref()
            .and_then(|g| match g {
                Gesture::Freehand(f) => Some(f.smoother.points()),
                _ => None,
            })
            .expect("freehand gesture");
        assert_eq!(sd.points.len(), smoother_points.len());
        assert_eq!(sd.points.len(), 41);
        assert_eq!(sd.points.as_slice(), smoother_points);
    }

    #[test]
    fn pen_pressure_and_tilt_are_recorded_per_sample() {
        let mut e = engine(ToolKind::Pen);
        // Light touch at the start of the stroke.
        e.set_pen_pressure(Some(0.05));
        e.set_pen_tilt(Some(0.0));
        e.pointer_down(
            PointerButton::Left,
            Point::new(20.0, 40.0),
            Mods::default(),
            0.0,
            &NoScreen,
        );
        e.pointer_move(Point::new(40.0, 40.0), Mods::default(), 10.0);
        // Firm press + full tilt later in the same stroke.
        e.set_pen_pressure(Some(1.0));
        e.set_pen_tilt(Some(1.0));
        e.pointer_move(Point::new(80.0, 40.0), Mods::default(), 20.0);
        e.pointer_move(Point::new(120.0, 40.0), Mods::default(), 30.0);
        e.pointer_up(
            PointerButton::Left,
            Point::new(120.0, 40.0),
            Mods::default(),
            40.0,
            &NoScreen,
        );
        let obj = e
            .desktop
            .objects
            .iter()
            .find(|o| matches!(o.geometry, ObjectGeometry::Stroke(_)))
            .expect("stroke committed");
        let ObjectGeometry::Stroke(s) = &obj.geometry else {
            unreachable!()
        };
        let min = s
            .points
            .iter()
            .map(|p| p.pressure)
            .fold(f32::INFINITY, f32::min);
        let max = s.points.iter().map(|p| p.pressure).fold(0.0f32, f32::max);
        assert!(min < 0.6, "light pressure point stays thin, min={min}");
        assert!(max > 1.05, "firm tilted point gets bold, max={max}");
        // Tilt off: the same firm press is thinner without tilt widening.
        let mut plain = engine(ToolKind::Pen);
        plain.params.pen_tilt_enabled = false;
        plain.set_pen_pressure(Some(1.0));
        plain.set_pen_tilt(Some(1.0));
        let tilted = e.pen_width_factor();
        let untilted = plain.pen_width_factor();
        assert!(tilted > untilted + 0.1, "{tilted} vs {untilted}");
        // Tablet switches round-trip through settings.
        let mut settings = AppSettings::default();
        e.params.pen_eraser_tip = false;
        e.params.pen_barrel_pan = false;
        e.params.pen_tilt_enabled = false;
        e.params.pen_palm_rejection = false;
        assert!(e.params.apply_to_settings(&mut settings));
        assert!(!settings.drawing.pen_eraser_tip);
        assert!(!settings.drawing.pen_barrel_pan);
        assert!(!settings.drawing.pen_tilt_enabled);
        assert!(!settings.drawing.pen_palm_rejection);
    }

    fn left_drag(
        e: &mut Engine,
        from: Point,
        to: Point,
        steps: u32,
        t0: f64,
        dt: f64,
    ) -> Vec<EngineEvent> {
        let mut ev = e.pointer_down(PointerButton::Left, from, Mods::default(), t0, &NoScreen);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            ev.extend(e.pointer_move(from.lerp(to, t), Mods::default(), t0 + i as f64 * dt));
        }
        ev.extend(e.pointer_up(
            PointerButton::Left,
            to,
            Mods::default(),
            t0 + steps as f64 * dt + 5.0,
            &NoScreen,
        ));
        ev
    }

    fn click_at(e: &mut Engine, p: Point, t: f64) {
        e.pointer_down(PointerButton::Left, p, Mods::default(), t, &NoScreen);
        e.pointer_up(PointerButton::Left, p, Mods::default(), t + 30.0, &NoScreen);
    }

    fn edit_text(e: &Engine) -> String {
        e.edit_text_ref().to_string()
    }

    fn object_text(o: &Object) -> &str {
        match &o.geometry {
            ObjectGeometry::Text(t) => &t.text,
            ObjectGeometry::Sticky(s) => &s.text,
            other => panic!("expected text-bearing object, got {other:?}"),
        }
    }

    #[test]
    fn tap_guard_threshold_scales_with_zoom() {
        let mut s = AppSettings::default();
        s.drawing.tool = ToolKind::Pen;
        s.mouse.tap_guard_enabled = true;
        s.mouse.tap_guard_distance = 3.0;
        s.mouse.tap_guard_time_ms = 220;
        s.mouse.min_point_distance = 0.0;
        let mut e = Engine::new(&s, test_fonts());
        e.zoom_at(Point::new(0.0, 0.0), 32.0);
        assert!((e.desktop.view.zoom - 32.0).abs() < 0.01);
        // 80 screen px at 32× = 2.5 canvas px: below the old 3-canvas-unit tap
        // guard (which would discard it), well above the 3 screen-px guard now used.
        left_drag(
            &mut e,
            Point::new(400.0, 400.0),
            Point::new(480.0, 400.0),
            4,
            1000.0,
            10.0,
        );
        assert_eq!(
            e.desktop.objects.len(),
            1,
            "80 screen px at 32× zoom is an intentional stroke, not a tap"
        );
        // At zoom 1 a 2 px twitch is still discarded as an accidental tap.
        let mut e1 = Engine::new(&s, test_fonts());
        left_drag(
            &mut e1,
            Point::new(400.0, 400.0),
            Point::new(402.0, 400.0),
            2,
            1000.0,
            10.0,
        );
        assert!(
            e1.desktop.objects.is_empty(),
            "a 2 px tap at zoom 1 is discarded"
        );
    }

    #[test]
    fn shape_minimum_sizes_are_screen_relative() {
        // 20 screen px at 32× = 0.625 canvas px: previously discarded (< 3 units).
        let mut e = engine(ToolKind::Rectangle);
        e.zoom_at(Point::new(100.0, 100.0), 32.0);
        left_drag(
            &mut e,
            Point::new(400.0, 400.0),
            Point::new(420.0, 420.0),
            3,
            1000.0,
            10.0,
        );
        assert_eq!(
            e.desktop.objects.len(),
            1,
            "a 20 px drag at 32× must create a rectangle"
        );
        match &e.desktop.objects[0].geometry {
            ObjectGeometry::Shape(s) => match &s.geometry {
                ShapeGeometry::Rect(r) => {
                    assert!((r.w - 20.0 / 32.0).abs() < 0.02, "rect width {r:?}");
                    assert!((r.h - 20.0 / 32.0).abs() < 0.02, "rect height {r:?}");
                }
                other => panic!("unexpected geometry {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        }

        // Circle: 16 screen px radius → 0.5 canvas px at 32× (old minimum 2).
        let mut c = engine(ToolKind::Circle);
        c.zoom_at(Point::new(100.0, 100.0), 32.0);
        left_drag(
            &mut c,
            Point::new(400.0, 400.0),
            Point::new(416.0, 400.0),
            3,
            1000.0,
            10.0,
        );
        assert_eq!(
            c.desktop.objects.len(),
            1,
            "a 16 px radius drag at 32× must create a circle"
        );
        match &c.desktop.objects[0].geometry {
            ObjectGeometry::Shape(s) => match &s.geometry {
                ShapeGeometry::Circle { radius, .. } => {
                    assert!((*radius - 0.5).abs() < 0.05, "radius {radius}")
                }
                other => panic!("unexpected geometry {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        }

        // A 1-screen-px drag is still rejected as a tap at any zoom.
        let mut tiny = engine(ToolKind::Rectangle);
        tiny.zoom_at(Point::new(100.0, 100.0), 32.0);
        left_drag(
            &mut tiny,
            Point::new(400.0, 400.0),
            Point::new(401.0, 401.0),
            2,
            1000.0,
            10.0,
        );
        assert!(tiny.desktop.objects.is_empty(), "a 1 px drag stays a tap");
    }

    #[test]
    fn sticky_ruler_and_smoother_thresholds_follow_zoom() {
        // Sticky: a 60×40 screen px drag at 4× zoom (15×10 canvas px) is a real
        // drag now, not silently replaced by the 232×148 default note.
        let mut e = engine(ToolKind::StickyNote);
        e.zoom_at(Point::new(0.0, 0.0), 4.0);
        let ev = left_drag(
            &mut e,
            Point::new(400.0, 400.0),
            Point::new(460.0, 440.0),
            4,
            1000.0,
            10.0,
        );
        assert!(
            ev.iter()
                .any(|x| matches!(x, EngineEvent::TextEditingChanged(true))),
            "placing a sticky note starts editing"
        );
        e.finish_text_edit(true);
        match &e.desktop.objects[0].geometry {
            ObjectGeometry::Sticky(s) => {
                assert!(
                    (s.rect.w - 120.0).abs() < 0.01 && (s.rect.h - 80.0).abs() < 0.01,
                    "dragged sticky size must be used, not the 232×148 default: {:?}",
                    s.rect
                );
            }
            other => panic!("expected sticky, got {other:?}"),
        }

        // Ruler: 20 screen px at 32× = 0.625 canvas px is kept (old minimum 4 canvas px).
        let mut r = engine(ToolKind::Ruler);
        r.zoom_at(Point::new(0.0, 0.0), 32.0);
        left_drag(
            &mut r,
            Point::new(500.0, 500.0),
            Point::new(520.0, 500.0),
            3,
            1000.0,
            10.0,
        );
        assert_eq!(
            r.desktop.objects.len(),
            1,
            "short on-screen ruler drag must be kept at high zoom"
        );
        assert!(matches!(
            r.desktop.objects[0].geometry,
            ObjectGeometry::Ruler(_)
        ));

        // Smoother min_point_distance is a screen distance: 8 px at 16× zoom is
        // 0.5 canvas px, so samples 8 screen px apart are captured (the old
        // canvas-unit reading required 128 screen px between samples).
        let mut s = AppSettings::default();
        s.drawing.tool = ToolKind::Pen;
        s.mouse.tap_guard_enabled = false;
        s.mouse.min_point_distance = 8.0;
        let mut p = Engine::new(&s, test_fonts());
        p.zoom_at(Point::new(0.0, 0.0), 16.0);
        let mut ev = p.pointer_down(
            PointerButton::Left,
            Point::new(100.0, 100.0),
            Mods::default(),
            1000.0,
            &NoScreen,
        );
        for i in 1..=10 {
            ev.extend(p.pointer_move(
                Point::new(100.0 + i as f32 * 8.0, 100.0),
                Mods::default(),
                1000.0 + i as f64 * 10.0,
            ));
        }
        ev.extend(p.pointer_up(
            PointerButton::Left,
            Point::new(180.0, 100.0),
            Mods::default(),
            1200.0,
            &NoScreen,
        ));
        assert_eq!(p.desktop.objects.len(), 1);
        let count = match &p.desktop.objects[0].geometry {
            ObjectGeometry::Stroke(s) => s.points.len(),
            other => panic!("expected stroke, got {other:?}"),
        };
        assert!(
            count >= 8,
            "8-screen-px samples at 16× zoom should be captured, got {count} points"
        );
    }

    #[test]
    fn ruler_hit_tolerance_stays_constant_on_screen() {
        let mut e = engine(ToolKind::Ruler);
        left_drag(
            &mut e,
            Point::new(100.0, 200.0),
            Point::new(400.0, 200.0),
            6,
            1000.0,
            10.0,
        );
        assert_eq!(e.desktop.objects.len(), 1);
        e.set_tool(ToolKind::Select);
        e.zoom_at(Point::new(0.0, 0.0), 32.0);
        // 0.4 canvas px below the ruler at 32× = 12.8 screen px → inside the grab zone.
        let near = e.canvas_to_screen(Point::new(250.0, 200.4));
        assert_eq!(
            e.cursor_at(near),
            CursorHint::Move,
            "within the screen-space ruler grab radius"
        );
        // 1.0 canvas px below at 32× = 32 screen px → outside (the old code used a
        // fixed 14 canvas-unit radius, i.e. 448 screen px here).
        let far = e.canvas_to_screen(Point::new(250.0, 201.0));
        assert_eq!(
            e.cursor_at(far),
            CursorHint::Arrow,
            "well outside the ruler grab radius on screen"
        );
    }

    #[test]
    fn auto_recognized_shapes_are_selectable_on_their_real_outline() {
        let pts: Vec<Point> = (0..=120)
            .map(|i| {
                let a = i as f32 / 120.0 * std::f32::consts::TAU;
                Point::new(300.0 + 100.0 * a.cos(), 300.0 + 100.0 * a.sin())
            })
            .collect();
        let rec = recognize(&pts).expect("circle recognized");
        let obj = Object::new(
            7,
            ObjectGeometry::Shape(ShapeData {
                kind: rec.kind,
                geometry: rec.geometry,
                width: 4.0,
                fill: None,
                corner_radius: rec.corner_radius,
            }),
            [255, 255, 255],
            1.0,
        );
        let mut e = engine(ToolKind::Select);
        e.desktop.objects.push(obj);
        // Clicking the right edge of the circle selects it.
        click_at(&mut e, Point::new(399.0, 300.0), 1000.0);
        assert_eq!(
            e.desktop.selected,
            vec![7],
            "clicking the circle outline must select it"
        );
        // A bounding-box corner outside the circle must not hit.
        click_at(&mut e, Point::new(222.0, 222.0), 2000.0);
        assert!(
            e.desktop.selected.is_empty(),
            "bbox corner outside the circle must not select it"
        );
    }

    #[test]
    fn tool_params_round_trip_and_overlay_toggles_sync_back_to_settings() {
        let mut settings = AppSettings::default();
        let mut engine_inst = Engine::new(&settings, test_fonts());
        assert!(
            !engine_inst.params.apply_to_settings(&mut settings),
            "fresh params must not report changes"
        );
        let payload_of = |ev: &[EngineEvent]| -> ToolParams {
            ev.iter()
                .find_map(|e| match e {
                    EngineEvent::ParamsChanged(p) => Some((**p).clone()),
                    _ => None,
                })
                .expect("ParamsChanged event with full ToolParams snapshot")
        };

        // Pen pressure toggle: the event payload carries it and mapping writes it.
        let pressure = engine_inst.params.pen_pressure_enabled;
        let ev = engine_inst.toggle_pen_pressure();
        let payload = payload_of(&ev);
        assert_ne!(payload.pen_pressure_enabled, pressure);
        assert_eq!(
            payload.pen_pressure_enabled,
            engine_inst.params.pen_pressure_enabled
        );
        assert!(payload.apply_to_settings(&mut settings));
        assert_eq!(
            settings.drawing.pen_pressure_enabled,
            engine_inst.params.pen_pressure_enabled
        );
        assert!(!engine_inst.params.apply_to_settings(&mut settings));

        // Auto-shape and grid toggles likewise.
        let auto = engine_inst.params.auto_shape_enabled;
        let ev = engine_inst.toggle_auto_shape();
        let payload = payload_of(&ev);
        assert_ne!(payload.auto_shape_enabled, auto);
        assert!(payload.apply_to_settings(&mut settings));
        assert_eq!(
            settings.drawing.auto_shape_enabled,
            engine_inst.params.auto_shape_enabled
        );
        let grid = engine_inst.params.grid_enabled;
        let ev = engine_inst.toggle_grid();
        let payload = payload_of(&ev);
        assert_ne!(payload.grid_enabled, grid);
        assert!(payload.apply_to_settings(&mut settings));
        assert_eq!(
            settings.drawing.grid_enabled,
            engine_inst.params.grid_enabled
        );

        // Tool / colour / size changes from the overlay map back as well.
        engine_inst.set_color([1, 2, 3]);
        engine_inst.set_size(33.0);
        assert!(engine_inst.params.apply_to_settings(&mut settings));
        assert_eq!(settings.drawing.color, "#010203");
        assert_eq!(settings.drawing.size, 33.0);

        // Smart-shape base / power / algorithm selectors round-trip too.
        engine_inst.params.shape_power = ShapePower::Ultra;
        engine_inst.params.shape_algo = ShapeAlgorithm::MultiCandidate;
        engine_inst.params.shape_base = ShapeBaseId::BaseProInvariant;
        assert!(engine_inst.params.apply_to_settings(&mut settings));
        assert_eq!(settings.drawing.shape_power, ShapePower::Ultra);
        assert_eq!(settings.drawing.shape_algo, ShapeAlgorithm::MultiCandidate);
        assert_eq!(settings.drawing.shape_base, ShapeBaseId::BaseProInvariant);
        let synced = ToolParams::from_settings(&settings);
        assert_eq!(synced.shape_power, ShapePower::Ultra);
        assert_eq!(synced.shape_algo, ShapeAlgorithm::MultiCandidate);
        assert_eq!(synced.shape_base, ShapeBaseId::BaseProInvariant);
    }

    #[test]
    fn undo_after_clear_all_restores_marker_numbering() {
        let mut e = engine(ToolKind::NumberedMarker);
        for i in 0..3 {
            click_at(
                &mut e,
                Point::new(100.0 + i as f32 * 80.0, 100.0),
                i as f64 * 500.0,
            );
        }
        assert_eq!(e.desktop.next_marker, 4);
        e.clear_all();
        assert_eq!(e.desktop.next_marker, 1);
        e.undo();
        assert_eq!(e.desktop.objects.len(), 3);
        assert_eq!(
            e.desktop.next_marker, 4,
            "undoing Clear all restores the marker counter"
        );
        click_at(&mut e, Point::new(400.0, 100.0), 3000.0);
        let last = match &e.desktop.objects[3].geometry {
            ObjectGeometry::Marker(m) => m.label.clone(),
            other => panic!("expected marker, got {other:?}"),
        };
        assert_eq!(last, "4", "markers restored by undo keep unique numbers");
    }

    #[test]
    fn imported_sessions_keep_the_wide_zoom_range_and_reject_out_of_range() {
        let mut e = engine(ToolKind::Pen);
        let mut data = e.export_session("zoom", 1);
        data.desktop.zoom = 40.0;
        data.desktop.offset_x = 123.0;
        data.desktop.offset_y = -45.0;
        e.import_session(&data).unwrap();
        assert!(
            (e.desktop.view.zoom - 40.0).abs() < 1e-4,
            "zoom must not be clamped to 8.0: {}",
            e.desktop.view.zoom
        );
        assert!((e.desktop.view.offset.x - 123.0).abs() < 1e-4);

        let mut far = e.export_session("far", 2);
        far.desktop.zoom = 0.02;
        e.import_session(&far).unwrap();
        assert!(
            (e.desktop.view.zoom - 0.02).abs() < 1e-6,
            "zoom below the old 0.25 floor is preserved"
        );

        let mut invalid = e.export_session("bad", 3);
        invalid.panel.zoom = 101.0;
        let err = e.import_session(&invalid).unwrap_err();
        assert!(err.contains("zoom"), "{err}");
    }

    #[test]
    fn exported_sessions_are_always_valid_and_round_trip() {
        let mut e = engine(ToolKind::Pen);
        e.apply_dsl("rect 10,10 100x60\ncircle 200,200 r=40\nellipse 300,200 rx=50 ry=20\n")
            .unwrap();
        e.zoom_at(Point::new(10.0, 10.0), 3.0);
        e.pan_by(12.0, -7.0);
        let out = e.export_session("roundtrip", 42);
        assert!(
            crate::session::validate_session(&out).is_ok(),
            "{:?}",
            crate::session::validate_session(&out)
        );
        let dir = tempfile::tempdir().unwrap();
        let store = crate::session::SessionStore::new(dir.path());
        let meta = store.save_named(&out).unwrap();
        let loaded = store.load(&meta.path).unwrap();
        assert_eq!(loaded, out);
        e.import_session(&loaded).unwrap();
        assert_eq!(e.desktop.objects.len(), 3);
    }

    #[test]
    fn engine_enforces_object_point_and_text_budgets() {
        // --- Object budget -------------------------------------------------
        let mut e = engine(ToolKind::Pen);
        e.desktop.objects = (1..=MAX_CANVAS_OBJECTS as u64)
            .map(|id| {
                Object::new(
                    id,
                    ObjectGeometry::Ruler(RulerData {
                        start: Point::new(0.0, 0.0),
                        end: Point::new(1.0, 0.0),
                    }),
                    [255, 255, 255],
                    1.0,
                )
            })
            .collect();
        e.desktop.next_id = MAX_CANVAS_OBJECTS as u64 + 1;
        let ev = left_drag(
            &mut e,
            Point::new(50.0, 50.0),
            Point::new(150.0, 50.0),
            3,
            1000.0,
            10.0,
        );
        assert_eq!(
            e.desktop.objects.len(),
            MAX_CANVAS_OBJECTS,
            "no object may be added beyond the budget"
        );
        assert!(
            ev.iter()
                .any(|x| matches!(x, EngineEvent::Toast(m) if m.contains("Canvas is full"))),
            "the user gets an explicit toast instead of silent loss"
        );
        let err = e.apply_dsl("rect 0,0 5x5").unwrap_err();
        assert!(err.contains("Not enough room"), "{err}");
        let ev = e.insert_shape(ShapeKind::Star, Point::new(100.0, 100.0), 80.0);
        assert!(ev
            .iter()
            .any(|x| matches!(x, EngineEvent::Toast(m) if m.contains("Canvas is full"))));
        assert_eq!(e.desktop.objects.len(), MAX_CANVAS_OBJECTS);

        // --- Point budget --------------------------------------------------
        let mut p = engine(ToolKind::Pen);
        let full = vec![StrokePoint::new(0.0, 0.0, 1.0); MAX_STROKE_POINTS];
        let strokes = MAX_CANVAS_POINTS / MAX_STROKE_POINTS;
        p.desktop.objects = (0..strokes as u64)
            .map(|i| {
                Object::new(
                    i + 1,
                    ObjectGeometry::Stroke(StrokeData {
                        kind: FreehandKind::Pen,
                        points: full.clone(),
                        width: 4.0,
                        tip: TipShape::Round,
                        speed_sensitive: false,
                        seed: 1,
                    }),
                    [255, 255, 255],
                    1.0,
                )
            })
            .collect();
        p.desktop.next_id = strokes as u64 + 1;
        let ev = left_drag(
            &mut p,
            Point::new(50.0, 50.0),
            Point::new(150.0, 50.0),
            3,
            1000.0,
            10.0,
        );
        assert_eq!(
            p.desktop.objects.len(),
            strokes,
            "a stroke is refused once the canvas point budget is exhausted"
        );
        assert!(
            ev.iter().any(
                |x| matches!(x, EngineEvent::Toast(m) if m.contains("Too many stroke points"))
            ),
            "explicit toast for the point budget"
        );

        // Smooth growth is capped: a stroke near the per-stroke cap is left alone.
        let mut sm = engine(ToolKind::Pen);
        let many = vec![StrokePoint::new(0.0, 0.0, 1.0); MAX_STROKE_POINTS / 2 + 10];
        sm.desktop.objects = vec![Object::new(
            1,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Pen,
                points: many.clone(),
                width: 4.0,
                tip: TipShape::Round,
                speed_sensitive: false,
                seed: 1,
            }),
            [255, 255, 255],
            1.0,
        )];
        sm.desktop.selected = vec![1];
        sm.apply_selection_action(SelectionAction::Smooth);
        match &sm.desktop.objects[0].geometry {
            ObjectGeometry::Stroke(s) => assert_eq!(
                s.points.len(),
                many.len(),
                "Smooth must not exceed the per-stroke point cap"
            ),
            other => panic!("expected stroke, got {other:?}"),
        }
        // A small stroke is still smoothed.
        let small = vec![StrokePoint::new(0.0, 0.0, 1.0); 20];
        sm.desktop.objects[0] = Object::new(
            1,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Pen,
                points: small,
                width: 4.0,
                tip: TipShape::Round,
                speed_sensitive: false,
                seed: 1,
            }),
            [255, 255, 255],
            1.0,
        );
        sm.apply_selection_action(SelectionAction::Smooth);
        match &sm.desktop.objects[0].geometry {
            ObjectGeometry::Stroke(s) => assert_eq!(s.points.len(), 40),
            other => panic!("expected stroke, got {other:?}"),
        }

        // --- Text budget: per object --------------------------------------
        let mut t = engine(ToolKind::Text);
        click_at(&mut t, Point::new(100.0, 100.0), 1000.0);
        assert!(t.is_text_editing());
        if let Some(text) = t.edit_object_text_mut() {
            text.push_str(&"a".repeat(MAX_TEXT_BYTES));
        }
        t.text_input_char('b');
        assert_eq!(
            edit_text(&t).len(),
            MAX_TEXT_BYTES,
            "typing stops at the per-object text limit"
        );
        t.text_input_key(0x0D);
        assert_eq!(
            edit_text(&t).len(),
            MAX_TEXT_BYTES,
            "line breaks also count toward the text budget"
        );
        t.finish_text_edit(true);

        // --- Text budget: per canvas --------------------------------------
        let mut tc = engine(ToolKind::Text);
        tc.desktop.objects = (1..=5)
            .map(|id| {
                Object::new(
                    id,
                    ObjectGeometry::Text(TextData {
                        position: Point::new(0.0, 0.0),
                        text: "x".repeat(MAX_TEXT_BYTES),
                        font_family: "Segoe UI".into(),
                        size: 20.0,
                        bold: false,
                        align: TextAlign::Left,
                        stretch_x: 1.0,
                        layout_size: [10.0, 20.0],
                    }),
                    [255, 255, 255],
                    1.0,
                )
            })
            .collect();
        tc.desktop.next_id = 6;
        click_at(&mut tc, Point::new(1000.0, 1000.0), 1000.0);
        assert!(tc.is_text_editing());
        tc.text_input_char('a');
        tc.text_input_char('b');
        assert_eq!(
            edit_text(&tc),
            "",
            "the canvas text budget blocks input in a new object"
        );
        tc.finish_text_edit(true);
        assert_eq!(tc.desktop.objects.len(), 5, "empty new text is discarded");
    }

    #[test]
    fn text_and_sticky_editing_are_grapheme_aware_and_navigable() {
        // Text object: Backspace removes whole grapheme clusters.
        let mut e = engine(ToolKind::Text);
        click_at(&mut e, Point::new(100.0, 100.0), 1000.0);
        for ch in "e\u{0301}x".chars() {
            e.text_input_char(ch);
        }
        assert_eq!(edit_text(&e), "e\u{0301}x");
        e.text_input_key(0x08);
        assert_eq!(edit_text(&e), "e\u{0301}");
        e.text_input_key(0x08);
        assert_eq!(
            edit_text(&e),
            "",
            "base character and combining mark are removed together"
        );
        let family = "a👨\u{200D}👩\u{200D}👧";
        for ch in family.chars() {
            e.text_input_char(ch);
        }
        assert_eq!(edit_text(&e), family);
        e.text_input_key(0x25); // left moves over the whole ZWJ cluster
        e.text_input_key(0x08); // removes 'a' only
        assert_eq!(edit_text(&e), "👨\u{200D}👩\u{200D}👧");
        e.finish_text_edit(true);

        // Sticky note: typing, arrows, Home/End, Delete and Backspace work at the caret.
        let mut s = engine(ToolKind::StickyNote);
        let ev = left_drag(
            &mut s,
            Point::new(100.0, 100.0),
            Point::new(300.0, 220.0),
            4,
            1000.0,
            10.0,
        );
        assert!(ev
            .iter()
            .any(|x| matches!(x, EngineEvent::TextEditingChanged(true))));
        for ch in "abc".chars() {
            s.text_input_char(ch);
        }
        s.text_input_key(0x25); // left → before 'c'
        s.text_input_char('X');
        assert_eq!(edit_text(&s), "abXc");
        s.text_input_key(0x24); // Home
        s.text_input_char('>');
        assert_eq!(edit_text(&s), ">abXc");
        s.text_input_key(0x23); // End
        s.text_input_key(0x08); // backspace removes 'c'
        assert_eq!(edit_text(&s), ">abX");
        s.text_input_key(0x24); // Home
        s.text_input_key(0x2E); // Delete removes '>'
        assert_eq!(edit_text(&s), "abX");
        s.text_input_key(0x27); // right → after 'a'
        let (caret, _) = s.caret_visual().expect("caret visible in sticky");
        let rect = match &s.desktop.objects[0].geometry {
            ObjectGeometry::Sticky(sd) => sd.rect,
            other => panic!("expected sticky, got {other:?}"),
        };
        let a_w = s.fonts().line_width("a", "Segoe UI", 16.0, false);
        assert!(
            (caret.x - (rect.x + 14.0 + a_w)).abs() < 1.2,
            "sticky caret x after 'a': {caret:?}"
        );
        assert!(
            (caret.y - (rect.y + 14.0 * 0.85)).abs() < 0.5,
            "sticky caret sits on the first line: {caret:?}"
        );
        s.finish_text_edit(true);
        assert_eq!(object_text(&s.desktop.objects[0]), "abX");

        // Caret on a second logical line of a sticky note.
        let mut m = engine(ToolKind::StickyNote);
        left_drag(
            &mut m,
            Point::new(100.0, 100.0),
            Point::new(300.0, 220.0),
            4,
            1000.0,
            10.0,
        );
        for ch in "ab\ncd".chars() {
            if ch == '\n' {
                m.text_input_key(0x0D);
            } else {
                m.text_input_char(ch);
            }
        }
        assert_eq!(edit_text(&m), "ab\ncd");
        let (caret2, height2) = m.caret_visual().expect("caret visible on line 2");
        let m_rect = match &m.desktop.objects[0].geometry {
            ObjectGeometry::Sticky(sd) => sd.rect,
            other => panic!("expected sticky, got {other:?}"),
        };
        let line_h = 16.0 * 1.34;
        let cd_w = m.fonts().line_width("cd", "Segoe UI", 16.0, false);
        assert!(
            (caret2.y - (m_rect.y + 14.0 * 0.85 + line_h)).abs() < 0.5,
            "caret y on the second line: {caret2:?}"
        );
        assert!(
            (caret2.x - (m_rect.x + 14.0 + cd_w)).abs() < 1.2,
            "caret x at the end of line 2: {caret2:?}"
        );
        assert!(height2 > 10.0);
        // Up-arrow-free navigation: Backspace at the end of line 2, then Home moves to line 2 start.
        m.text_input_key(0x08);
        assert_eq!(edit_text(&m), "ab\nc");
        m.text_input_key(0x24);
        m.text_input_char('>');
        assert_eq!(edit_text(&m), "ab\n>c");
        m.finish_text_edit(true);
        assert_eq!(object_text(&m.desktop.objects[0]), "ab\n>c");
    }

    #[test]
    fn preview_spotlight_renders_under_annotations_in_render_active() {
        let mut e = engine(ToolKind::Rectangle);
        e.desktop.objects.push(Object::new(
            1,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Rectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(100.0, 100.0, 100.0, 100.0)),
                width: 0.0,
                fill: Some([255, 0, 0]),
                corner_radius: 0.0,
            }),
            [255, 0, 0],
            1.0,
        ));
        e.set_tool(ToolKind::Spotlight);
        e.pointer_down(
            PointerButton::Left,
            Point::new(80.0, 80.0),
            Mods::default(),
            1000.0,
            &NoScreen,
        );
        e.pointer_move(Point::new(240.0, 240.0), Mods::default(), 1010.0);
        assert!(matches!(
            e.preview.as_ref().map(|p| &p.geometry),
            Some(ObjectGeometry::Spotlight(_))
        ));
        let mut pm = tiny_skia::Pixmap::new(320, 320).unwrap();
        let opts = RenderOptions {
            now_ms: 1020.0,
            show_interaction_ui: false,
            allow_grid: false,
            grid_light: true,
            caret_visible: false,
            accent: [10, 132, 255],
        };
        e.render_active(&mut pm, Point::new(0.0, 0.0), (320, 320), &opts);
        let px = |x: u32, y: u32| {
            let i = ((y * 320 + x) * 4) as usize;
            [
                pm.data()[i],
                pm.data()[i + 1],
                pm.data()[i + 2],
                pm.data()[i + 3],
            ]
        };
        let inside = px(150, 150);
        assert!(
            inside[0] > 240 && inside[3] == 255,
            "annotation inside the live spotlight hole must stay visible: {inside:?}"
        );
        assert_eq!(
            px(90, 150)[3],
            0,
            "background inside the preview hole is clear"
        );
        assert!(px(10, 10)[3] > 100, "outside the preview hole is dimmed");
        assert!(
            e.preview.is_some(),
            "rendering must not consume the live preview"
        );
        e.pointer_up(
            PointerButton::Left,
            Point::new(240.0, 240.0),
            Mods::default(),
            1030.0,
            &NoScreen,
        );
        assert_eq!(e.desktop.objects.len(), 2, "spotlight committed");
    }
}

#[cfg(test)]
mod dirty_protocol_tests {
    use super::*;

    struct NoScreen;
    impl ScreenAccess for NoScreen {}

    fn engine() -> Engine {
        let mut settings = AppSettings::default();
        settings.drawing.tool = ToolKind::Pen;
        settings.drawing.auto_shape_enabled = false;
        let fonts = Arc::new(FontStore::new());
        fonts.preload();
        let mut e = Engine::new(&settings, fonts);
        e.params.auto_shape_enabled = false;
        e.params.tap_guard_enabled = false;
        e
    }

    fn fill_white(pm: &mut tiny_skia::Pixmap) {
        for px in pm.data_mut().chunks_exact_mut(4) {
            px.copy_from_slice(&[246, 247, 249, 255]);
        }
    }

    #[test]
    fn dirty_rect_cache_hit_matches_full_render_and_stays_partial() {
        let opts = RenderOptions {
            now_ms: 1000.0,
            show_interaction_ui: false,
            allow_grid: true,
            grid_light: true,
            caret_visible: false,
            accent: [10, 132, 255],
        };
        let mut e = engine();
        let mut a = tiny_skia::Pixmap::new(400, 300).unwrap();
        e.render_active_tracked(&mut a, Point::new(0.0, 0.0), (400, 300), &opts, fill_white);
        e.pointer_down(
            PointerButton::Left,
            Point::new(60.0, 80.0),
            Mods::default(),
            1000.0,
            &NoScreen,
        );
        for i in 1..=30 {
            e.pointer_move(
                Point::new(60.0 + i as f32 * 6.0, 80.0 + (i as f32 * 0.4).sin() * 35.0),
                Mods::default(),
                1000.0 + i as f64 * 8.0,
            );
        }
        let (_, first) =
            e.render_active_tracked(&mut a, Point::new(0.0, 0.0), (400, 300), &opts, fill_white);
        assert!(!first.is_empty());
        let first_stats = e.last_render_stats();
        assert!(
            first_stats.cache_hit && !first_stats.full_redraw,
            "preview overlay draws over the warm committed cache without a full copy: {first_stats:?}"
        );
        assert!(first_stats.copy_us >= 0.0 && first_stats.overlay_us >= 0.0);

        for i in 31..=60 {
            e.pointer_move(
                Point::new(60.0 + i as f32 * 4.2, 80.0 + (i as f32 * 0.4).sin() * 35.0),
                Mods::default(),
                1000.0 + i as f64 * 8.0,
            );
        }
        let (_, second) =
            e.render_active_tracked(&mut a, Point::new(0.0, 0.0), (400, 300), &opts, fill_white);
        let stats = e.last_render_stats();
        assert!(
            stats.cache_hit,
            "second preview frame should hit the committed cache"
        );
        assert!(
            !stats.full_redraw,
            "preview-only change must not redraw the whole surface"
        );
        let full = IntRect::from_size(400, 300);
        assert!(
            !second.is_empty(),
            "moved preview produces a dirty rectangle"
        );
        assert!(
            second.pixel_count() < full.pixel_count() / 2,
            "dirty box stays partial: {second:?}"
        );
        assert!(second == first.union(&second) || second.pixel_count() <= first.pixel_count() * 3);

        // Replaying the same pointer sequence into a cold engine + single full
        // render must produce pixel-identical output to the dirty-updated target.
        let mut f = engine();
        f.pointer_down(
            PointerButton::Left,
            Point::new(60.0, 80.0),
            Mods::default(),
            1000.0,
            &NoScreen,
        );
        for i in 1..=30 {
            f.pointer_move(
                Point::new(60.0 + i as f32 * 6.0, 80.0 + (i as f32 * 0.4).sin() * 35.0),
                Mods::default(),
                1000.0 + i as f64 * 8.0,
            );
        }
        for i in 31..=60 {
            f.pointer_move(
                Point::new(60.0 + i as f32 * 4.2, 80.0 + (i as f32 * 0.4).sin() * 35.0),
                Mods::default(),
                1000.0 + i as f64 * 8.0,
            );
        }
        let mut b = tiny_skia::Pixmap::new(400, 300).unwrap();
        f.render_active_tracked(&mut b, Point::new(0.0, 0.0), (400, 300), &opts, fill_white);
        assert_eq!(
            a.data(),
            b.data(),
            "dirty-rect frame must equal a fresh full render"
        );
    }

    #[test]
    fn laser_sampling_is_coalesced_and_mode_dependent() {
        use crate::config::settings::PerformanceMode;
        let mut counts = Vec::new();
        for mode in [
            PerformanceMode::EnergySaver,
            PerformanceMode::Balanced,
            PerformanceMode::MaxPerformance,
        ] {
            let mut e = engine();
            e.set_tool(ToolKind::Laser);
            e.set_performance_mode(mode);
            // High-rate pointer: 600 samples 1 ms apart, 2 px apart each.
            let mut t = 1000.0;
            for i in 0..600 {
                e.pointer_move(
                    Point::new(100.0 + i as f32 * 2.0, 100.0),
                    Mods::default(),
                    t,
                );
                t += 1.0;
            }
            let n = e.laser_point_count();
            assert!(n > 0 && n <= mode.laser_max_points(), "{mode:?} kept {n}");
            counts.push(n);
        }
        assert!(
            counts[0] < counts[1] && counts[1] < counts[2],
            "modes must sample the trail differently: {counts:?}"
        );
    }

    #[test]
    fn laser_render_quality_changes_with_mode_without_restart() {
        use crate::config::settings::PerformanceMode;
        let opts = RenderOptions {
            now_ms: 1100.0,
            show_interaction_ui: false,
            allow_grid: false,
            grid_light: true,
            caret_visible: false,
            accent: [10, 132, 255],
        };
        let lit_for = |mode: PerformanceMode| -> usize {
            let mut e = engine();
            e.set_tool(ToolKind::Laser);
            e.set_performance_mode(mode);
            for i in 0..20 {
                e.pointer_move(
                    Point::new(
                        40.0 + i as f32 * 12.0,
                        100.0 + (i as f32 * 0.3).sin() * 20.0,
                    ),
                    Mods::default(),
                    1000.0 + i as f64 * 8.0,
                );
            }
            let mut pm = tiny_skia::Pixmap::new(400, 300).unwrap();
            let animating = e.render_active(&mut pm, Point::new(0.0, 0.0), (400, 300), &opts);
            assert!(animating, "laser animation still needs frames in {mode:?}");
            pm.data().chunks(4).filter(|p| p[3] > 8).count()
        };
        let energy = lit_for(PerformanceMode::EnergySaver);
        let balanced = lit_for(PerformanceMode::Balanced);
        let max = lit_for(PerformanceMode::MaxPerformance);
        assert!(energy > 100, "energy saver still draws the trail: {energy}");
        assert!(
            max >= balanced && balanced > energy,
            "full glow modes draw more pixels than reduced energy mode: \
             energy={energy} balanced={balanced} max={max}"
        );
        // Switching mode on a live engine re-renders immediately.
        let mut e = engine();
        e.set_tool(ToolKind::Laser);
        for i in 0..20 {
            e.pointer_move(
                Point::new(40.0 + i as f32 * 12.0, 100.0),
                Mods::default(),
                1000.0 + i as f64 * 8.0,
            );
        }
        let mut pm = tiny_skia::Pixmap::new(400, 300).unwrap();
        e.set_performance_mode(PerformanceMode::MaxPerformance);
        e.render_active(&mut pm, Point::new(0.0, 0.0), (400, 300), &opts);
        let max_now = pm.data().chunks(4).filter(|p| p[3] > 8).count();
        e.set_performance_mode(PerformanceMode::EnergySaver);
        e.render_active(&mut pm, Point::new(0.0, 0.0), (400, 300), &opts);
        let energy_now = pm.data().chunks(4).filter(|p| p[3] > 8).count();
        assert!(energy_now < max_now, "mode switch changes rendered trail");
    }

    #[test]
    fn dragging_object_keeps_scene_cache_and_matches_full_render() {
        use crate::config::settings::PerformanceMode;
        let make_obj = |id: u64, x: f32, y: f32, w: f32, h: f32, fill: Option<[u8; 3]>| {
            Object::new(
                id,
                ObjectGeometry::Shape(ShapeData {
                    kind: ShapeKind::Rectangle,
                    geometry: ShapeGeometry::Rect(Rect::from_xywh(x, y, w, h)),
                    width: 3.0,
                    fill,
                    corner_radius: 0.0,
                }),
                [10, 132, 255],
                1.0,
            )
        };
        let objects = vec![
            make_obj(1, 30.0, 30.0, 50.0, 40.0, Some([200, 200, 200])),
            make_obj(2, 100.0, 100.0, 80.0, 60.0, Some([10, 132, 255])),
        ];
        let opts = RenderOptions {
            now_ms: 1000.0,
            show_interaction_ui: false,
            allow_grid: false,
            grid_light: true,
            caret_visible: false,
            accent: [10, 132, 255],
        };
        let mut e = engine();
        e.set_tool(ToolKind::Select);
        e.desktop.objects = objects.clone();
        e.desktop.touch_revision();
        e.render_active(
            &mut tiny_skia::Pixmap::new(400, 300).unwrap(),
            Point::new(0.0, 0.0),
            (400, 300),
            &opts,
        );
        // Grab the filled object at its centre and drag it.
        e.pointer_down(
            PointerButton::Left,
            Point::new(140.0, 130.0),
            Mods::default(),
            1000.0,
            &NoScreen,
        );
        e.pointer_move(Point::new(180.0, 160.0), Mods::default(), 1016.0);
        let rev_after_first = e.desktop.revision;
        let mut pm = tiny_skia::Pixmap::new(400, 300).unwrap();
        let (_, dirty_first) =
            e.render_active_tracked(&mut pm, Point::new(0.0, 0.0), (400, 300), &opts, |p| {
                p.data_mut().fill(0)
            });
        assert!(
            e.last_render_stats().objects_rebuilt,
            "first move rebuilds once with the dragged object excluded"
        );
        // Subsequent moves keep the committed scene revision and object layer.
        for i in 2..=5 {
            e.pointer_move(
                Point::new(140.0 + i as f32 * 18.0, 130.0 + i as f32 * 12.0),
                Mods::default(),
                1000.0 + i as f64 * 16.0,
            );
            let (_, dirty) =
                e.render_active_tracked(&mut pm, Point::new(0.0, 0.0), (400, 300), &opts, |p| {
                    p.data_mut().fill(0)
                });
            let st = e.last_render_stats();
            assert!(
                st.cache_hit,
                "moving frame {i} must hit the committed cache"
            );
            assert!(!st.objects_rebuilt && !st.full_redraw);
            assert!(
                dirty.pixel_count() < (400 * 300) / 3,
                "partial dirty rect: {dirty:?}"
            );
        }
        assert_eq!(
            e.desktop.revision, rev_after_first,
            "dragging keeps the committed scene revision stable"
        );
        // Pixel-identical to a fresh full render of the moved scene.
        let mut fresh = engine();
        fresh.set_tool(ToolKind::Select);
        fresh.desktop.objects = e.desktop.objects.clone();
        fresh.desktop.touch_revision();
        let mut expected = tiny_skia::Pixmap::new(400, 300).unwrap();
        fresh.render_active(&mut expected, Point::new(0.0, 0.0), (400, 300), &opts);
        assert_eq!(
            pm.data(),
            expected.data(),
            "transform overlay must be exact"
        );
        // Releasing commits the object into the scene and invalidates the cache once.
        e.pointer_up(
            PointerButton::Left,
            Point::new(230.0, 190.0),
            Mods::default(),
            1100.0,
            &NoScreen,
        );
        assert!(e.desktop.revision > rev_after_first);
        let _ = dirty_first;
        // Switching performance mode at runtime also works on the live engine.
        e.set_performance_mode(PerformanceMode::EnergySaver);
        assert_eq!(e.performance_mode(), PerformanceMode::EnergySaver);
    }

    #[test]
    fn revisions_advance_for_live_and_committed_scene_edits() {
        let mut e = engine();
        let rev0 = e.desktop.revision;
        e.pointer_down(
            PointerButton::Left,
            Point::new(40.0, 40.0),
            Mods::default(),
            0.0,
            &NoScreen,
        );
        e.pointer_move(Point::new(160.0, 90.0), Mods::default(), 16.0);
        e.pointer_up(
            PointerButton::Left,
            Point::new(160.0, 90.0),
            Mods::default(),
            32.0,
            &NoScreen,
        );
        let rev1 = e.desktop.revision;
        assert!(rev1 > rev0, "committed stroke bumps the canvas revision");
        // Preview movement must not bump the committed revision (cache stays warm).
        e.pointer_down(
            PointerButton::Left,
            Point::new(80.0, 140.0),
            Mods::default(),
            100.0,
            &NoScreen,
        );
        e.pointer_move(Point::new(200.0, 170.0), Mods::default(), 116.0);
        assert_eq!(
            e.desktop.revision, rev1,
            "live preview alone keeps revision stable"
        );
        e.pointer_cancel();
        assert!(!e.undo().is_empty());
        assert!(e.desktop.revision > rev1, "undo bumps revision");
        // trim_caches drops derived caches but keeps scene geometry/history.
        e.trim_caches();
        assert!(e.scene_cache.is_none());
        assert!(e.spatial.borrow().is_none());
    }

    fn smart_shape_test_engine() -> Engine {
        let mut s = AppSettings::default();
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 600;
        s.drawing.smoothing = 0.0;
        s.mouse.tap_guard_enabled = false;
        s.mouse.min_point_distance = 0.0;
        Engine::new(&s, Arc::new(FontStore::new()))
    }

    #[test]
    fn smart_shape_hold_morphs_smoothly_between_stroke_and_shape() {
        let mut e = smart_shape_test_engine();
        // Wobbly near-horizontal line.
        let pts: Vec<Point> = (0..=30)
            .map(|i| {
                let t = i as f32 / 30.0;
                Point::new(
                    80.0 + 320.0 * t,
                    200.0 + 6.0 * (t * std::f32::consts::TAU * 1.5).sin(),
                )
            })
            .collect();
        let t0 = 1000.0;
        e.pointer_down(PointerButton::Left, pts[0], Mods::default(), t0, &NoScreen);
        let mut t = t0;
        for p in pts.iter().skip(1) {
            t += 10.0;
            e.pointer_move(*p, Mods::default(), t);
        }
        let last = *pts.last().unwrap();

        // A brief pause below the hold time must not recognise anything.
        assert_eq!(e.auto_shape_tick(t + 500.0), None);
        assert!(!e.has_animation(t + 500.0));
        match &e.preview.as_ref().expect("stroke preview").geometry {
            ObjectGeometry::Stroke(s) => assert!(s.points.len() >= 30),
            other => panic!("expected raw stroke preview, got {other:?}"),
        }

        // Hold time reached: recognition starts with a stroke → shape morph.
        let trigger = t + 610.0;
        assert_eq!(e.auto_shape_tick(trigger), Some(CanvasKind::Desktop));
        assert!(e.has_animation(trigger));
        let frame0 = match &e.preview.as_ref().expect("morph preview").geometry {
            ObjectGeometry::Stroke(s) => s.points.clone(),
            other => panic!("first morph frame must still be a stroke, got {other:?}"),
        };
        assert!(frame0.len() >= 48, "morph resamples to a dense stroke");
        let y_deviation = |pts: &[StrokePoint]| -> f32 {
            let mean = pts.iter().map(|p| p.y).sum::<f32>() / pts.len() as f32;
            pts.iter()
                .map(|p| (p.y - mean).abs())
                .fold(0.0f32, f32::max)
        };
        let dev0 = y_deviation(&frame0);
        assert!(dev0 > 2.0, "original stroke is visibly wobbly ({dev0})");

        // Part-way through the animation the preview is still a stroke but
        // has moved noticeably toward the straight line.
        let mid_t = trigger + 60.0;
        assert_eq!(e.auto_shape_tick(mid_t), Some(CanvasKind::Desktop));
        let mid = match &e.preview.as_ref().expect("morph preview").geometry {
            ObjectGeometry::Stroke(s) => s.points.clone(),
            other => panic!("mid morph frame must be a stroke, got {other:?}"),
        };
        assert_eq!(mid.len(), frame0.len());
        let dev_mid = y_deviation(&mid);
        assert!(
            dev_mid < dev0 * 0.8 && dev_mid > 0.5,
            "mid animation should be between stroke and line: {dev0} -> {dev_mid}"
        );

        // Once the morph finishes the preview is the real clean shape.
        let done_t = trigger + SHAPE_MORPH_MS + 5.0;
        assert_eq!(e.auto_shape_tick(done_t), Some(CanvasKind::Desktop));
        assert!(!e.has_animation(done_t));
        match &e.preview.as_ref().expect("shape preview").geometry {
            ObjectGeometry::Shape(sd) => {
                assert_eq!(sd.kind, ShapeKind::Line);
                match &sd.geometry {
                    ShapeGeometry::Line { start, end } => {
                        assert_eq!(start.y, end.y, "recognised line is perfectly horizontal");
                        assert!((start.x - 80.0).abs() < 4.0);
                        assert!((end.x - 400.0).abs() < 4.0);
                    }
                    other => panic!("expected line geometry, got {other:?}"),
                }
            }
            other => panic!("expected clean shape preview, got {other:?}"),
        }
        assert_eq!(e.auto_shape_tick(done_t + 100.0), None, "idle after morph");

        // Releasing commits the final clean shape as one undo step.
        let ev = e.pointer_up(
            PointerButton::Left,
            last,
            Mods::default(),
            done_t + 120.0,
            &NoScreen,
        );
        assert!(ev
            .iter()
            .any(|x| matches!(x, EngineEvent::Toast(m) if m.contains("aligned"))));
        assert_eq!(e.desktop.objects.len(), 1);
        assert!(matches!(
            e.desktop.objects[0].geometry,
            ObjectGeometry::Shape(_)
        ));
        // One Undo restores the raw freehand contour; the second removes it.
        e.undo();
        assert_eq!(
            e.desktop.objects.len(),
            1,
            "first undo restores the raw contour instead of deleting everything"
        );
        assert!(
            matches!(e.desktop.objects[0].geometry, ObjectGeometry::Stroke(_)),
            "first undo returns to the raw freehand stroke"
        );
        e.undo();
        assert!(
            e.desktop.objects.is_empty(),
            "second undo removes the stroke entirely"
        );
        e.redo();
        assert!(matches!(
            e.desktop.objects.first().map(|o| &o.geometry),
            Some(ObjectGeometry::Stroke(_))
        ));
        e.redo();
        assert_eq!(e.desktop.objects.len(), 1);
        assert!(matches!(
            e.desktop.objects[0].geometry,
            ObjectGeometry::Shape(_)
        ));
    }

    #[test]
    fn smart_shape_paused_mid_stroke_cancels_when_drawing_resumes() {
        let mut e = smart_shape_test_engine();
        let corners = [
            Point::new(100.0, 100.0),
            Point::new(360.0, 102.0),
            Point::new(358.0, 260.0),
            Point::new(102.0, 262.0),
            Point::new(100.0, 100.0),
        ];
        let mut pts = Vec::new();
        for pair in corners.windows(2) {
            for k in 0..12 {
                pts.push(pair[0].lerp(pair[1], k as f32 / 12.0));
            }
        }
        pts.push(*corners.last().unwrap());
        let t0 = 1000.0;
        e.pointer_down(PointerButton::Left, pts[0], Mods::default(), t0, &NoScreen);
        let mut t = t0;
        for p in pts.iter().skip(1) {
            t += 10.0;
            e.pointer_move(*p, Mods::default(), t);
        }
        let pause_pos = *pts.last().unwrap();
        // Pause long enough to trigger recognition (temporary stop).
        assert_eq!(e.auto_shape_tick(t + 620.0), Some(CanvasKind::Desktop));
        assert!(e.preview.is_some(), "recognised preview is shown on hold");
        // Resume drawing: the preview must revert to the freehand stroke.
        let resume_t = t + 650.0;
        let next = Point::new(pause_pos.x + 80.0, pause_pos.y - 40.0);
        e.pointer_move(next, Mods::default(), resume_t);
        match &e
            .preview
            .as_ref()
            .expect("stroke preview after resume")
            .geometry
        {
            ObjectGeometry::Stroke(s) => {
                assert!(
                    s.points.last().unwrap().point().distance(next) < 6.0,
                    "resumed stroke continues from the new pointer position"
                );
            }
            other => panic!("resuming must cancel recognition, got {other:?}"),
        }
        // Quick release after resuming commits the raw stroke, not a shape.
        e.pointer_up(
            PointerButton::Left,
            next,
            Mods::default(),
            resume_t + 80.0,
            &NoScreen,
        );
        assert_eq!(e.desktop.objects.len(), 1);
        assert!(
            matches!(e.desktop.objects[0].geometry, ObjectGeometry::Stroke(_)),
            "resumed freehand stroke is kept untouched"
        );
    }

    fn catalog_shape_points(id: &str, noise: f32, seed: u32) -> Vec<Point> {
        use crate::drawing::shape_catalog::ShapeCatalog;
        let entry = ShapeCatalog::global().get(id).expect("catalog shape");
        let mut s = seed;
        let mut pts: Vec<Point> = entry
            .outline
            .iter()
            .map(|p| {
                let scaled = Point::new(p.x * 140.0, p.y * 140.0);
                rotate_point(scaled, Point::new(0.0, 0.0), 15.0).add(320.0, 260.0)
            })
            .collect();
        if entry.closed {
            let first = pts[0];
            pts.push(first);
        }
        let mutable_end = if entry.closed {
            pts.len().saturating_sub(1)
        } else {
            pts.len()
        };
        for (i, p) in pts.iter_mut().enumerate().skip(1) {
            if noise > 0.0 && i < mutable_end {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let fx = ((s >> 16) as f32 / 65535.0 - 0.5) * 2.0;
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let fy = ((s >> 16) as f32 / 65535.0 - 0.5) * 2.0;
                p.x += fx * noise;
                p.y += fy * noise;
            }
        }
        if entry.closed {
            let first = pts[0];
            if let Some(last) = pts.last_mut() {
                *last = first;
            }
        }
        pts
    }

    fn draw_catalog_hold(e: &mut Engine, pts: &[Point], t0: f64) -> Vec<EngineEvent> {
        let mut ev = Vec::new();
        e.pointer_down(PointerButton::Left, pts[0], Mods::default(), t0, &NoScreen);
        let mut t = t0;
        for p in pts.iter().skip(1) {
            t += 6.0;
            e.pointer_move(*p, Mods::default(), t);
        }
        let _ = e.auto_shape_tick(t + 620.0);
        ev.extend(e.pointer_up(
            PointerButton::Left,
            *pts.last().unwrap(),
            Mods::default(),
            t + 660.0,
            &NoScreen,
        ));
        ev
    }

    #[test]
    fn smart_shape_catalog_shapes_and_power_modes_work_through_the_engine() {
        let mut e = smart_shape_test_engine();
        // Clean heart (catalog shape) → recognised as Heart.
        let heart = catalog_shape_points("heart", 0.0, 1);
        draw_catalog_hold(&mut e, &heart, 1000.0);
        assert_eq!(e.desktop.objects.len(), 1);
        assert!(
            matches!(
                &e.desktop.objects[0].geometry,
                ObjectGeometry::Shape(sd) if sd.kind == ShapeKind::Heart
            ),
            "heart should be recognised, got {:?}",
            e.desktop.objects[0].geometry
        );
        // Rough spiral in Ultra mode is recognised; the same stroke in Light
        // mode is left as the raw freehand stroke.
        let rough = catalog_shape_points("spiral", 6.0, 77);
        let mut light = smart_shape_test_engine();
        light.params.shape_power = ShapePower::Light;
        draw_catalog_hold(&mut light, &rough, 1000.0);
        assert!(
            matches!(light.desktop.objects[0].geometry, ObjectGeometry::Stroke(_)),
            "light mode must not alter a rough sketch"
        );
        let mut ultra = smart_shape_test_engine();
        ultra.params.shape_power = ShapePower::Ultra;
        ultra.params.shape_algo = ShapeAlgorithm::MultiCandidate;
        ultra.params.shape_base = ShapeBaseId::BaseProInvariant;
        draw_catalog_hold(&mut ultra, &rough, 1000.0);
        assert!(
            matches!(ultra.desktop.objects[0].geometry, ObjectGeometry::Shape(_)),
            "ultra mode should recover a rough spiral"
        );
    }

    #[test]
    fn ambiguity_popover_switches_candidates_and_keeps_undo_to_raw() {
        use crate::drawing::shape_catalog::{CatalogEntry, ShapeCatalog};
        let mut e = smart_shape_test_engine();
        e.params.shape_power = ShapePower::Ultra;
        e.params.shape_algo = ShapeAlgorithm::MultiCandidate;
        e.params.shape_base = ShapeBaseId::BaseProInvariant;
        // Find a noisy stroke that produces an ambiguous two-candidate result.
        let mut chosen: Option<Vec<Point>> = None;
        'outer: for id in [
            "superellipse",
            "rounded_rectangle",
            "heart",
            "drop",
            "star5",
            "star6",
            "kite",
            "trapezoid",
        ] {
            for seed in 1..=12u32 {
                let pts = catalog_shape_points(id, 140.0 * 0.06, seed);
                let opts = RecognizeOptions {
                    power: e.params.shape_power,
                    algo: e.params.shape_algo,
                    base: e.params.shape_base,
                    history: Vec::new(),
                };
                let out = recognize_detailed(&pts, &opts);
                if out.ambiguous && out.candidates.len() >= 2 {
                    chosen = Some(pts);
                    break 'outer;
                }
            }
        }
        let pts = chosen.expect("some noisy catalogue shape must be ambiguous");
        draw_catalog_hold(&mut e, &pts, 1000.0);
        assert_eq!(e.desktop.objects.len(), 1);
        let before = e.desktop.objects[0].clone();
        let choice = e.shape_choice_candidates();
        if choice.len() < 2 {
            // Engine smoothing can nudge a borderline case out of ambiguity;
            // inject a deterministic two-candidate popover for the mechanics.
            let id = e.desktop.objects[0].id;
            let catalog = ShapeCatalog::global();
            let mk = |entry: &CatalogEntry| ShapeCandidate {
                shape_id: entry.id.clone(),
                name_en: entry.name_en.clone(),
                name_ru: entry.name_ru.clone(),
                category: entry.category.clone(),
                kind: entry.kind,
                geometry: ShapeGeometry::Freeform(entry.outline.clone()),
                corner_radius: 0.0,
                rotation: 0.0,
                confidence: 0.8,
            };
            e.shape_choice = Some(ShapeChoiceState {
                canvas: CanvasKind::Desktop,
                object_id: id,
                anchor: Point::new(260.0, 430.0),
                candidates: vec![
                    mk(catalog.get("heart").unwrap()),
                    mk(catalog.get("drop").unwrap()),
                ],
                selected: 0,
            });
        }
        let shown = e.shape_choice_candidates();
        assert!(shown.len() >= 2);
        let (_, rects, indices) = e.choice_layout_screen().expect("popover layout");
        assert!(!rects.is_empty());
        // Render once with the popover visible (also checks dirty-rect path).
        let opts = RenderOptions {
            now_ms: 2000.0,
            ..Default::default()
        };
        let mut pm = tiny_skia::Pixmap::new(640, 520).unwrap();
        e.render_active(&mut pm, Point::new(0.0, 0.0), (640, 520), &opts);
        // Click the second popover item: replaced in place, not duplicated.
        let second = indices[1];
        let expected_id = shown[second].clone();
        let click = Point::new(rects[1].x + rects[1].w * 0.5, rects[1].y + rects[1].h * 0.5);
        let ev = e.pointer_down(
            PointerButton::Left,
            click,
            Mods::default(),
            2100.0,
            &NoScreen,
        );
        assert!(ev
            .iter()
            .any(|x| matches!(x, EngineEvent::DocumentChanged { .. })));
        assert_eq!(e.desktop.objects.len(), 1, "choosing must not duplicate");
        assert_eq!(e.desktop.selected, vec![e.desktop.objects[0].id]);
        assert_eq!(
            e.recent_shape_ids.last().map(String::as_str),
            Some(expected_id.as_str())
        );
        let _ = before;
        // Undo still returns to the raw freehand contour.
        e.undo();
        assert_eq!(e.desktop.objects.len(), 1);
        assert!(matches!(
            e.desktop.objects[0].geometry,
            ObjectGeometry::Stroke(_)
        ));
    }

    #[test]
    fn every_catalog_shape_builds_visible_gallery_geometry() {
        use crate::drawing::shape_catalog::ShapeCatalog;
        let cat = ShapeCatalog::global();
        let rect = Rect::from_xywh(100.0, 100.0, 160.0, 160.0);
        let mut empty = Vec::new();
        for entry in &cat.entries {
            if entry.alias_of.is_some() {
                continue;
            }
            let geom = gallery_geometry(entry.kind, rect, 5);
            let b = geom.bounds();
            let pts_ok = match &geom {
                ShapeGeometry::Freeform(pts) => {
                    pts.len() >= 2 && pts.iter().all(|p| p.x.is_finite() && p.y.is_finite())
                }
                _ => true,
            };
            let size_ok = match &geom {
                ShapeGeometry::Line { start, end } => start.distance(*end) > 10.0,
                _ => b.w > 10.0 && b.h > 10.0,
            };
            if !pts_ok || !size_ok {
                empty.push(format!("{} ({:?})", entry.id, geom));
            }
            // Hit-testing the gallery object must work (same shape data path).
            let sd = ShapeData {
                kind: entry.kind,
                geometry: geom,
                width: 4.0,
                fill: None,
                corner_radius: 0.0,
            };
            let _ = sd.outline_points();
        }
        assert!(
            empty.is_empty(),
            "gallery geometry missing/tiny for {} shapes: {}",
            empty.len(),
            empty.join(", ")
        );
    }
}
