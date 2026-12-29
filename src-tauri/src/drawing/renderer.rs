//! Scene renderer: draws objects, laser trails, grid and selection UI onto a
//! premultiplied RGBA `tiny_skia::Pixmap`.
//!
//! The same renderer is used for the live overlay (at view zoom) and for
//! exports (at export scale), guaranteeing that exported images match what
//! you see on screen.

use super::cache::WeightedLru;
use super::geometry::{Point, Rect};
use super::objects::*;
use super::stroke::{build_ribbon_path, build_smooth_path, pencil_grain};
use super::text::{grapheme_clusters, FontStore, TextLayer, MAX_GLYPH_PX};
use crate::config::settings::TextAlign;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tiny_skia::{
    BlendMode, FilterQuality, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapPaint,
    Stroke, Transform,
};

#[derive(Clone, Copy)]
pub struct RenderCtx<'a> {
    pub fonts: &'a FontStore,
    /// Canvas → output pixel transform (uniform scale + translation).
    pub transform: Transform,
    /// Uniform scale factor (pixels per canvas unit).
    pub scale: f32,
    /// Visible portion of canvas space (for backdrops / spotlights / grid).
    pub visible_canvas: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    Rotate,
}

#[derive(Clone, Debug, Default)]
pub struct SelectionVisual {
    /// Oriented outline corners (canvas coords) for a single selected object.
    pub outline: Option<[Point; 4]>,
    /// Axis-aligned corners for a multi-selection.
    pub multi_outline: Option<[Point; 4]>,
    pub handles: Vec<(Handle, Point)>,
    pub rotate_handle: Option<Point>,
    pub rotate_anchor: Option<Point>,
    /// Marquee rectangle in canvas coords.
    pub marquee: Option<Rect>,
    /// Eraser cursor ring: centre + radius in canvas coords.
    pub eraser_ring: Option<(Point, f32)>,
    /// Text caret: top-left + height in canvas coords.
    pub caret: Option<(Point, f32)>,
    /// Ambiguity popover shown after a hold recognition (canvas anchor).
    pub choice: Option<ChoiceVisual>,
    /// Canvas-space bounds of the popover (for dirty-rect calculation).
    pub choice_bounds: Option<Rect>,
    /// Editable corner handles of a selected freeform shape or the vertices
    /// of a freeform outline being drawn.
    pub vertices: Vec<VertexVisual>,
}

/// One draggable vertex handle drawn in output-pixel space.
#[derive(Clone, Copy, Debug)]
pub struct VertexVisual {
    pub position: Point,
    /// Hovered, dragged, or highlighted as the click-to-close target.
    pub active: bool,
}

/// Compact ambiguity chooser drawn in screen pixels at `anchor`.
#[derive(Clone, Debug, Default)]
pub struct ChoiceVisual {
    pub anchor: Point,
    pub items: Vec<String>,
    pub selected: usize,
}

pub const CHOICE_ITEM_H: f32 = 28.0;
pub const CHOICE_PAD: f32 = 6.0;
pub const CHOICE_GAP: f32 = 5.0;
pub const CHOICE_FONT_PX: f32 = 12.5;
pub const CHOICE_TEXT_PAD: f32 = 24.0;
pub const CHOICE_MIN_W: f32 = 58.0;

pub fn solid_paint(rgb: [u8; 3], alpha: f32) -> Paint<'static> {
    let mut p = Paint::default();
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    p.set_color_rgba8(rgb[0], rgb[1], rgb[2], a);
    p.anti_alias = true;
    p
}

fn black_paint(alpha: f32) -> Paint<'static> {
    solid_paint([0, 0, 0], alpha)
}

fn blend_paint(rgb: [u8; 3], alpha: f32, blend: BlendMode) -> Paint<'static> {
    Paint {
        blend_mode: blend,
        ..solid_paint(rgb, alpha)
    }
}

fn clear_paint() -> Paint<'static> {
    Paint {
        blend_mode: BlendMode::Clear,
        anti_alias: true,
        ..Paint::default()
    }
}

/// Perceived luminance of an sRGB colour, 0..1.
pub fn luminance(rgb: [u8; 3]) -> f32 {
    (0.2126 * rgb[0] as f32 + 0.7152 * rgb[1] as f32 + 0.0722 * rgb[2] as f32) / 255.0
}

/// Choose a readable foreground colour (near-black or white) for a fill.
pub fn readable_on(rgb: [u8; 3]) -> [u8; 3] {
    if luminance(rgb) > 0.58 {
        [24, 24, 28]
    } else {
        [255, 255, 255]
    }
}

fn rounded_rect_path(rect: Rect, radius: f32) -> Option<Path> {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let r = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
    if r <= 0.05 {
        return rect.to_skia().map(PathBuilder::from_rect);
    }
    let (x, y, w, h) = (rect.x, rect.y, rect.w, rect.h);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Fill a rounded rectangle given in output-pixel coordinates.
pub fn fill_round_rect_px(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    paint: &Paint,
) {
    if let Some(path) = rounded_rect_path(Rect::from_xywh(x, y, w, h), r) {
        pixmap.fill_path(
            &path,
            paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// Stroke a rounded rectangle given in output-pixel coordinates.
#[allow(clippy::too_many_arguments)]
pub fn stroke_round_rect_px(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    width: f32,
    paint: &Paint,
) {
    if let Some(path) = rounded_rect_path(Rect::from_xywh(x, y, w, h), r) {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            miter_limit: 4.0,
            dash: None,
        };
        pixmap.stroke_path(&path, paint, &stroke, Transform::identity(), None);
    }
}

fn circle_path_px(cx: f32, cy: f32, r: f32) -> Option<Path> {
    if r <= 0.0 || !cx.is_finite() || !cy.is_finite() {
        return None;
    }
    PathBuilder::from_circle(cx, cy, r)
}

fn object_transform(ctx: &RenderCtx, obj: &Object) -> Transform {
    let base = ctx
        .transform
        .pre_concat(Transform::from_rotate_at(obj.rotation, 0.0, 0.0));
    // `from_rotate_at(angle, tx, ty)` rotates around (tx, ty); pivot is in canvas space.
    let _ = base;
    ctx.transform.pre_concat(Transform::from_rotate_at(
        obj.rotation,
        obj.pivot().x,
        obj.pivot().y,
    ))
}

fn map_to_px(ctx: &RenderCtx, p: Point) -> Point {
    let mut sp = tiny_skia::Point::from_xy(p.x, p.y);
    ctx.transform.map_point(&mut sp);
    Point::new(sp.x, sp.y)
}

fn layer_transform(
    ctx: &RenderCtx,
    origin_canvas: Point,
    pad_px: f32,
    rotation: Option<(Point, f32)>,
    layer_scale: f32,
) -> Transform {
    let mut t = ctx.transform;
    if let Some((pivot, deg)) = rotation {
        if deg != 0.0 {
            t = t.pre_concat(Transform::from_rotate_at(deg, pivot.x, pivot.y));
        }
    }
    t = t.pre_concat(Transform::from_translate(origin_canvas.x, origin_canvas.y));
    // `layer_scale` = layer pixels per output pixel (1.0 = full resolution).
    let inv_scale = 1.0 / (ctx.scale.max(0.0001) * layer_scale.max(0.0001));
    t = t.pre_concat(Transform::from_scale(inv_scale, inv_scale));
    t.pre_concat(Transform::from_translate(-pad_px, -pad_px))
}

fn blit_layer(dst: &mut Pixmap, layer: &Pixmap, transform: Transform) {
    let paint = PixmapPaint {
        opacity: 1.0,
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    };
    dst.draw_pixmap(0, 0, layer.as_ref(), &paint, transform, None);
}

// ---------------------------------------------------------------------------
// Large rasterised layers (text, sticky notes): tiling + resolution scaling
// ---------------------------------------------------------------------------

/// Largest side of one rasterised layer tile, in layer pixels.
const LAYER_TILE: u32 = 2048;
/// Hard cap on tiles per text/sticky layer. Beyond it the layer's internal
/// resolution is lowered further so memory and time stay bounded; the whole
/// content is still drawn (never silently dropped).
const MAX_LAYER_TILES: u32 = 48;

#[derive(Clone, Copy, Debug)]
struct LayerTile {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

fn tile_count(w_px: f32, h_px: f32) -> u32 {
    if !w_px.is_finite() || !h_px.is_finite() || w_px <= 0.0 || h_px <= 0.0 {
        return u32::MAX;
    }
    let nx = (w_px / LAYER_TILE as f32).ceil().max(1.0);
    let ny = (h_px / LAYER_TILE as f32).ceil().max(1.0);
    let n = nx * ny;
    if !n.is_finite() || n > 1.0e9 {
        u32::MAX
    } else {
        n as u32
    }
}

/// Per-frame render quality resolved from the performance mode and the
/// adaptive frame-time governor. Drives cosmetic overdraw (laser glow layers,
/// oversized text/sticky supersampling) and laser fade batching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderQuality {
    pub reduced_effects: bool,
    /// Number of alpha buckets used to batch laser trail segments.
    pub laser_fade_buckets: usize,
    /// Glow stroke layers drawn around the laser core (0, 1 or 2).
    pub laser_glow_layers: u8,
}

impl Default for RenderQuality {
    fn default() -> Self {
        Self {
            reduced_effects: false,
            laser_fade_buckets: 12,
            laser_glow_layers: 2,
        }
    }
}

thread_local! {
    /// Adaptive-quality / performance-mode switch: when frame times exceed
    /// budget, or the energy-saving profile is selected, cosmetic overdraw
    /// (laser glow layers, oversized text/sticky supersampling) is reduced.
    static RENDER_QUALITY: Cell<RenderQuality> = const { Cell::new(RenderQuality {
        reduced_effects: false,
        laser_fade_buckets: 12,
        laser_glow_layers: 2,
    }) };
}

/// Set the complete render quality profile for the current thread/frame.
pub fn set_render_quality(quality: RenderQuality) {
    RENDER_QUALITY.with(|cell| cell.set(quality));
}

/// Current render quality profile.
pub fn render_quality() -> RenderQuality {
    RENDER_QUALITY.with(|cell| cell.get())
}

/// Enable/disable the cosmetic-effect reduction used by adaptive quality.
pub fn set_reduced_effects(reduced: bool) {
    RENDER_QUALITY.with(|cell| {
        let mut q = cell.get();
        q.reduced_effects = reduced;
        q.laser_glow_layers = if reduced { 0 } else { 2 };
        cell.set(q);
    });
}

fn reduced_effects() -> bool {
    RENDER_QUALITY.with(|cell| cell.get().reduced_effects)
}

/// Pick the internal layer scale `k` (layer pixels per output pixel, 0 < k ≤ 1):
/// glyph size `font_px_out * k` never exceeds [`MAX_GLYPH_PX`] and the layer
/// needs at most [`MAX_LAYER_TILES`] tiles. Output-space dimensions are
/// `w_out × h_out` at k = 1.
fn choose_layer_scale(font_px_out: f32, w_out: f32, h_out: f32) -> f32 {
    if !font_px_out.is_finite()
        || !w_out.is_finite()
        || !h_out.is_finite()
        || font_px_out <= 0.0
        || w_out <= 0.0
        || h_out <= 0.0
    {
        return 0.0;
    }
    let quality = if reduced_effects() { 0.75 } else { 1.0 };
    let mut k = (MAX_GLYPH_PX / font_px_out).min(1.0) * quality;
    for _ in 0..256 {
        if tile_count(w_out * k, h_out * k) <= MAX_LAYER_TILES {
            return k;
        }
        k *= 0.7;
        if k < 1.0e-6 {
            break;
        }
    }
    0.0
}

fn tiles_for(layer_w: f32, layer_h: f32) -> Vec<LayerTile> {
    let lw = layer_w.ceil().max(1.0) as u32;
    let lh = layer_h.ceil().max(1.0) as u32;
    let mut out = Vec::new();
    let mut y = 0u32;
    while y < lh {
        let th = (lh - y).min(LAYER_TILE);
        let mut x = 0u32;
        while x < lw {
            let tw = (lw - x).min(LAYER_TILE);
            out.push(LayerTile { x, y, w: tw, h: th });
            x += tw;
        }
        y += th;
    }
    out
}

/// Render the persistent scene. Spotlights are composited underneath all other
/// annotations so dimming never darkens ink.
pub fn render_scene(pixmap: &mut Pixmap, objects: &[Object], ctx: &RenderCtx) {
    render_scene_with_preview(pixmap, objects, None, ctx);
}

/// Render committed objects plus an optional live preview object.
///
/// All spotlights (committed and preview) are composited together in one
/// bottom pass: the visible canvas is dimmed once and every hole is cleared
/// out of that single dim layer, so multiple spotlights never cover each
/// other's openings. Annotations are drawn afterwards, keeping ink inside
/// every hole (including the preview hole) visible while dragging.
pub fn render_scene_with_preview(
    pixmap: &mut Pixmap,
    objects: &[Object],
    preview: Option<&Object>,
    ctx: &RenderCtx,
) {
    render_scene_filtered(pixmap, objects, None, preview, ctx);
}

/// Allocation-free spotlight pass shared by the composite renderer and the
/// layered object cache. Committed spotlights always participate in the dim
/// pass; `objects` to draw are limited to `include` when provided.
pub fn render_scene_spotlights(
    pixmap: &mut Pixmap,
    objects: &[Object],
    preview: Option<&Object>,
    ctx: &RenderCtx,
) {
    let preview_spot = preview.and_then(|p| match &p.geometry {
        ObjectGeometry::Spotlight(s) => Some((p, s)),
        _ => None,
    });
    let mut dim_alpha = 0.0f32;
    for obj in objects {
        if let ObjectGeometry::Spotlight(_) = &obj.geometry {
            dim_alpha = dim_alpha.max(0.62 * obj.opacity);
        }
    }
    if let Some((o, _)) = preview_spot {
        dim_alpha = dim_alpha.max(0.62 * o.opacity);
    }
    let Some(vis) = ctx.visible_canvas.to_skia() else {
        return;
    };
    if dim_alpha <= 0.0 {
        return;
    }
    pixmap.fill_rect(vis, &black_paint(dim_alpha.min(1.0)), ctx.transform, None);
    let clear_hole = |pixmap: &mut Pixmap, obj: &Object, s: &SpotlightData| {
        if let Some(hole) = spotlight_hole_path(obj, s) {
            pixmap.fill_path(
                &hole,
                &clear_paint(),
                tiny_skia::FillRule::Winding,
                ctx.transform,
                None,
            );
        }
    };
    for obj in objects {
        if let ObjectGeometry::Spotlight(s) = &obj.geometry {
            clear_hole(pixmap, obj, s);
        }
    }
    if let Some((obj, s)) = preview_spot {
        clear_hole(pixmap, obj, s);
    }
}

/// Render only the non-spotlight committed objects (no spotlights, no grid,
/// no preview) into a transparent per-object layer; `include` optionally
/// restricts drawing to the indices returned by the spatial index.
pub fn render_objects_layer(
    pixmap: &mut Pixmap,
    objects: &[Object],
    include: Option<&[usize]>,
    ctx: &RenderCtx,
) {
    render_objects_layer_excluding(pixmap, objects, include, &[], ctx);
}

/// Like [`render_objects_layer`], but `exclude` (sorted object ids) skips
/// objects rendered separately as a transform overlay during an active
/// drag/resize/rotate gesture.
pub fn render_objects_layer_excluding(
    pixmap: &mut Pixmap,
    objects: &[Object],
    include: Option<&[usize]>,
    exclude: &[u64],
    ctx: &RenderCtx,
) {
    let excluded =
        |obj: &Object| -> bool { !exclude.is_empty() && exclude.binary_search(&obj.id).is_ok() };
    match include {
        Some(indices) => {
            for &idx in indices {
                if let Some(obj) = objects.get(idx) {
                    if !matches!(obj.geometry, ObjectGeometry::Spotlight(_)) && !excluded(obj) {
                        render_object(pixmap, obj, ctx);
                    }
                }
            }
        }
        None => {
            for obj in objects {
                if !matches!(obj.geometry, ObjectGeometry::Spotlight(_)) && !excluded(obj) {
                    render_object(pixmap, obj, ctx);
                }
            }
        }
    }
}

/// Render the scene with optional view-frustum culling (`include` = object
/// indices visible on this surface), an optional live preview object and the
/// bottom spotlight pass. No temporary vectors are allocated.
pub fn render_scene_filtered(
    pixmap: &mut Pixmap,
    objects: &[Object],
    include: Option<&[usize]>,
    preview: Option<&Object>,
    ctx: &RenderCtx,
) {
    render_scene_spotlights(pixmap, objects, preview, ctx);
    match include {
        Some(indices) => {
            for &idx in indices {
                if let Some(obj) = objects.get(idx) {
                    if !matches!(obj.geometry, ObjectGeometry::Spotlight(_)) {
                        render_object(pixmap, obj, ctx);
                    }
                }
            }
        }
        None => {
            for obj in objects {
                if !matches!(obj.geometry, ObjectGeometry::Spotlight(_)) {
                    render_object(pixmap, obj, ctx);
                }
            }
        }
    }
    if let Some(preview) = preview {
        if !matches!(preview.geometry, ObjectGeometry::Spotlight(_)) {
            // The in-progress preview geometry changes every pointer move, so
            // caching its path would only churn the committed-scene path cache.
            render_preview_object(pixmap, preview, ctx);
        }
    }
}

/// Render an object in isolation (does nothing for spotlights, which are
/// composited by [`render_spotlights`]).
pub fn render_object(pixmap: &mut Pixmap, obj: &Object, ctx: &RenderCtx) {
    render_object_impl(pixmap, obj, ctx, true);
}

/// Render a live preview object without inserting its transient geometry into
/// the persistent thread-local path cache. This keeps committed stroke/shape
/// paths warm during long in-progress gestures.
pub fn render_preview_object(pixmap: &mut Pixmap, obj: &Object, ctx: &RenderCtx) {
    render_object_impl(pixmap, obj, ctx, false);
}

fn render_object_impl(pixmap: &mut Pixmap, obj: &Object, ctx: &RenderCtx, cache_paths: bool) {
    match &obj.geometry {
        ObjectGeometry::Stroke(s) => render_stroke(pixmap, obj, s, ctx, cache_paths),
        ObjectGeometry::Shape(s) => render_shape(pixmap, obj, s, ctx, cache_paths),
        ObjectGeometry::Text(t) => render_text(pixmap, obj, t, ctx),
        ObjectGeometry::Marker(m) => render_marker(pixmap, obj, m, ctx),
        ObjectGeometry::Sticky(s) => render_sticky(pixmap, obj, s, ctx),
        ObjectGeometry::Spotlight(_) => {}
        ObjectGeometry::Ruler(r) => render_ruler(pixmap, obj, r, ctx),
        ObjectGeometry::Image(i) => render_image(pixmap, obj, i, ctx),
    }
}

/// Draw a placed raster image. The decoded pixmap comes from the bounded
/// content-addressed cache in `drawing::images`, so dragging or zooming never
/// re-decodes the payload; the rectangle maps the natural image bounds into
/// canvas space with the object's rotation and opacity applied.
fn render_image(pixmap: &mut Pixmap, obj: &Object, img: &ImageData, ctx: &RenderCtx) {
    let r = img.rect;
    if !(r.w > 0.0
        && r.h > 0.0
        && r.x.is_finite()
        && r.y.is_finite()
        && r.w.is_finite()
        && r.h.is_finite())
        || obj.opacity <= 0.0
    {
        return;
    }
    let Some(src) = super::images::cached_pixmap(&img.data, img.width, img.height) else {
        return;
    };
    let sw = src.width() as f32;
    let sh = src.height() as f32;
    if !(sw > 0.0 && sh > 0.0) {
        return;
    }
    let mut t = ctx.transform;
    if obj.rotation != 0.0 {
        let pivot = obj.pivot();
        t = t.pre_concat(Transform::from_rotate_at(obj.rotation, pivot.x, pivot.y));
    }
    t = t.pre_concat(Transform::from_translate(r.x, r.y));
    t = t.pre_concat(Transform::from_scale(r.w / sw, r.h / sh));
    let paint = PixmapPaint {
        opacity: obj.opacity.clamp(0.0, 1.0),
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    };
    let src_pm: &Pixmap = src.as_ref();
    pixmap.draw_pixmap(0, 0, src_pm.as_ref(), &paint, t, None);
}

fn spotlight_hole_path(obj: &Object, s: &SpotlightData) -> Option<Path> {
    let hole_rect = s.hole.to_skia()?;
    let hole = PathBuilder::from_oval(hole_rect)?;
    if obj.rotation != 0.0 {
        let tf = Transform::from_rotate_at(obj.rotation, obj.pivot().x, obj.pivot().y);
        return hole.transform(tf);
    }
    Some(hole)
}

/// Composite any number of spotlights in a single pass: one dim fill over the
/// visible canvas (alpha from the most opaque spotlight) with every hole
/// cleared out of it. Overlapping holes stay transparent, non-overlapping
/// holes all stay bright, and the area outside is never dimmed twice.
pub fn render_spotlights(
    pixmap: &mut Pixmap,
    spotlights: &[(&Object, &SpotlightData)],
    ctx: &RenderCtx,
) {
    let Some(vis) = ctx.visible_canvas.to_skia() else {
        return;
    };
    let dim_alpha = spotlights
        .iter()
        .map(|(o, _)| 0.62 * o.opacity)
        .fold(0.0f32, f32::max);
    if dim_alpha <= 0.0 {
        return;
    }
    pixmap.fill_rect(vis, &black_paint(dim_alpha.min(1.0)), ctx.transform, None);
    for (obj, s) in spotlights {
        let Some(hole) = spotlight_hole_path(obj, s) else {
            continue;
        };
        pixmap.fill_path(
            &hole,
            &clear_paint(),
            tiny_skia::FillRule::Winding,
            ctx.transform,
            None,
        );
    }
}

/// Render a single spotlight (dim + its hole). Kept for callers that only deal
/// with one spotlight; scenes use the batched [`render_spotlights`].
pub fn render_spotlight(pixmap: &mut Pixmap, obj: &Object, s: &SpotlightData, ctx: &RenderCtx) {
    render_spotlights(pixmap, &[(obj, s)], ctx);
}

// ---------------------------------------------------------------------------
// Render caches (1.2.0 optimisation, DR-15): built stroke/shape paths and
// pencil grain lists are reused across frames while the geometry fingerprint
// is unchanged. Rendering happens on one overlay thread; exports may run on a
// worker thread, which simply gets its own thread-local cache.
// ---------------------------------------------------------------------------

type GrainList = Vec<(f32, f32, f32, f32)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SmoothPrefixKey {
    p0: (u32, u32),
    p1: (u32, u32),
    p2: (u32, u32),
}

struct SmoothPrefix {
    key: SmoothPrefixKey,
    /// Number of leading segments already committed to `builder` (each uses
    /// real, non-clamped lookahead points; the final segment is always rebuilt).
    stable: usize,
    /// Path endpoint after the last committed segment (point index `stable`).
    endpoint: (u32, u32),
    builder: PathBuilder,
}

impl SmoothPrefix {
    fn matches(&self, key: SmoothPrefixKey, pts: &[StrokePoint], stable_target: usize) -> bool {
        if self.key != key || self.stable > stable_target {
            return false;
        }
        if self.stable == 0 {
            return true;
        }
        let p = &pts[self.stable];
        self.endpoint == (p.x.to_bits(), p.y.to_bits())
    }
}

fn smooth_prefix_key(pts: &[StrokePoint]) -> SmoothPrefixKey {
    let p = |i: usize| -> (u32, u32) {
        let q = &pts[i.min(pts.len().saturating_sub(1))];
        (q.x.to_bits(), q.y.to_bits())
    };
    SmoothPrefixKey {
        p0: p(0),
        p1: p(1),
        p2: p(2),
    }
}

#[inline]
fn append_smooth_segment(pb: &mut PathBuilder, pts: &[StrokePoint], i: usize, n: usize) {
    let p0 = pts[i.saturating_sub(1)];
    let p1 = pts[i];
    let p2 = pts[i + 1];
    let p3 = pts[(i + 2).min(n - 1)];
    let c1x = p1.x + (p2.x - p0.x) / 6.0;
    let c1y = p1.y + (p2.y - p0.y) / 6.0;
    let c2x = p2.x - (p3.x - p1.x) / 6.0;
    let c2y = p2.y - (p3.y - p1.y) / 6.0;
    pb.cubic_to(c1x, c1y, c2x, c2y, p2.x, p2.y);
}

thread_local! {
    static SMOOTH_PREFIX: RefCell<Option<SmoothPrefix>> = const { RefCell::new(None) };
}

/// Drop the incremental smart-path prefix between gestures (called by the
/// engine whenever the live preview is absent or not a smooth stroke).
pub fn reset_preview_path_cache() {
    SMOOTH_PREFIX.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// Incremental smooth-path builder for a growing live stroke. Stable cubic
/// segments are appended once to a cached `PathBuilder`; each frame only the
/// newly finished segments and the final lookahead-clamped segment are built,
/// so a long in-progress stroke no longer recomputes its whole prefix.
fn preview_smooth_path(pts: &[StrokePoint]) -> Option<Rc<Path>> {
    let n = pts.len();
    if n < 3 {
        return build_smooth_path(pts).map(Rc::new);
    }
    let key = smooth_prefix_key(pts);
    let stable_target = n - 2;
    SMOOTH_PREFIX.with(|cell| {
        let mut slot = cell.borrow_mut();
        let rebuild = !slot
            .as_ref()
            .is_some_and(|prefix| prefix.matches(key, pts, stable_target));
        if rebuild {
            let mut builder = PathBuilder::new();
            builder.move_to(pts[0].x, pts[0].y);
            *slot = Some(SmoothPrefix {
                key,
                stable: 0,
                endpoint: (pts[0].x.to_bits(), pts[0].y.to_bits()),
                builder,
            });
        }
        let prefix = slot.as_mut()?;
        while prefix.stable < stable_target {
            let i = prefix.stable;
            append_smooth_segment(&mut prefix.builder, pts, i, n);
            prefix.stable += 1;
            let end = pts[prefix.stable];
            prefix.endpoint = (end.x.to_bits(), end.y.to_bits());
        }
        let mut tail = prefix.builder.clone();
        append_smooth_segment(&mut tail, pts, n - 2, n);
        tail.finish().map(Rc::new)
    })
}

struct PathCaches {
    smooth: WeightedLru<u64, Rc<Path>>,
    ribbon: WeightedLru<u64, Rc<Path>>,
    shape: WeightedLru<u64, Rc<Path>>,
    grain: WeightedLru<u64, Rc<GrainList>>,
}

impl PathCaches {
    fn new() -> Self {
        Self {
            smooth: WeightedLru::new(4 * 1024 * 1024, 256),
            ribbon: WeightedLru::new(6 * 1024 * 1024, 256),
            shape: WeightedLru::new(2 * 1024 * 1024, 256),
            grain: WeightedLru::new(2 * 1024 * 1024, 256),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathCacheStats {
    pub smooth: crate::drawing::cache::CacheStats,
    pub ribbon: crate::drawing::cache::CacheStats,
    pub shape: crate::drawing::cache::CacheStats,
    pub grain: crate::drawing::cache::CacheStats,
}

impl PathCacheStats {
    pub fn total_bytes(&self) -> usize {
        self.smooth.bytes + self.ribbon.bytes + self.shape.bytes + self.grain.bytes
    }
}

fn path_weight(path: &Path) -> usize {
    96 + path.verbs().len().saturating_mul(24) + path.points().len().saturating_mul(16)
}

fn grain_weight(list: &GrainList) -> usize {
    32 + list
        .len()
        .saturating_mul(std::mem::size_of::<(f32, f32, f32, f32)>())
}

thread_local! {
    static PATH_CACHE: RefCell<PathCaches> = RefCell::new(PathCaches::new());
}

/// Snapshot of the per-kind path cache budgets/hits for diagnostics/tests.
pub fn path_cache_stats() -> PathCacheStats {
    PATH_CACHE.with(|c| {
        let c = c.borrow();
        PathCacheStats {
            smooth: c.smooth.stats(),
            ribbon: c.ribbon.stats(),
            shape: c.shape.stats(),
            grain: c.grain.stats(),
        }
    })
}

/// Release cached built paths/grains (called under OS memory pressure).
pub fn trim_path_caches() {
    PATH_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.smooth.clear();
        c.ribbon.clear();
        c.shape.clear();
        c.grain.clear();
    });
    super::images::trim_image_cache();
}

#[cfg(test)]
pub fn set_path_cache_budgets(smooth: usize, ribbon: usize, shape: usize, grain: usize) {
    PATH_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.smooth.set_budget(smooth, 256);
        c.ribbon.set_budget(ribbon, 256);
        c.shape.set_budget(shape, 256);
        c.grain.set_budget(grain, 256);
    });
}

/// Scale the thread-local derived-path cache budgets with the active
/// performance profile. Energy saver shrinks them (less RAM, eager eviction);
/// maximum performance keeps a slightly larger warm set for complex scenes.
/// Existing entries are evicted immediately when the budget shrinks.
pub fn set_path_cache_scale(scale: f32) {
    let s = if scale.is_finite() {
        scale.clamp(0.25, 2.0)
    } else {
        1.0
    };
    let bytes = |base: usize| -> usize { ((base as f32 * s) as usize).max(64 * 1024) };
    PATH_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.smooth.set_budget(bytes(4 * 1024 * 1024), 256);
        c.ribbon.set_budget(bytes(6 * 1024 * 1024), 256);
        c.shape.set_budget(bytes(2 * 1024 * 1024), 256);
        c.grain.set_budget(bytes(2 * 1024 * 1024), 256);
    });
}

#[inline]
fn hash_mix(h: &mut u64, v: u32) {
    *h ^= v as u64;
    *h = h.wrapping_mul(0x0000_0100_0000_01b3);
}

fn hash_stroke_points(h: &mut u64, pts: &[StrokePoint]) {
    hash_mix(h, pts.len() as u32);
    for p in pts {
        hash_mix(h, p.x.to_bits());
        hash_mix(h, p.y.to_bits());
        hash_mix(h, p.pressure.to_bits());
    }
}

fn cached_smooth_path(pts: &[StrokePoint]) -> Option<Rc<Path>> {
    let mut key = 0xcbf2_9ce4_8422_2325u64 ^ 0x534D;
    hash_stroke_points(&mut key, pts);
    if let Some(hit) = PATH_CACHE.with(|c| c.borrow_mut().smooth.get(&key)) {
        return Some(hit);
    }
    let built = Rc::new(build_smooth_path(pts)?);
    let weight = path_weight(&built);
    PATH_CACHE.with(|c| c.borrow_mut().smooth.insert(key, built.clone(), weight));
    Some(built)
}

fn cached_ribbon_path(pts: &[StrokePoint], width: f32, taper: bool) -> Option<Rc<Path>> {
    let mut key = 0xcbf2_9ce4_8422_2325u64 ^ 0x5249;
    hash_stroke_points(&mut key, pts);
    hash_mix(&mut key, width.to_bits());
    hash_mix(&mut key, taper as u32);
    if let Some(hit) = PATH_CACHE.with(|c| c.borrow_mut().ribbon.get(&key)) {
        return Some(hit);
    }
    let built = Rc::new(build_ribbon_path(pts, width, taper)?);
    let weight = path_weight(&built);
    PATH_CACHE.with(|c| c.borrow_mut().ribbon.insert(key, built.clone(), weight));
    Some(built)
}

fn cached_pencil_grain(pts: &[StrokePoint], width: f32, seed: u32, spacing: f32) -> Rc<GrainList> {
    let mut key = 0xcbf2_9ce4_8422_2325u64 ^ 0x4752;
    hash_stroke_points(&mut key, pts);
    hash_mix(&mut key, width.to_bits());
    hash_mix(&mut key, seed);
    hash_mix(&mut key, spacing.to_bits());
    if let Some(hit) = PATH_CACHE.with(|c| c.borrow_mut().grain.get(&key)) {
        return hit;
    }
    let built = Rc::new(pencil_grain(pts, width, seed, spacing));
    let weight = grain_weight(&built);
    PATH_CACHE.with(|c| c.borrow_mut().grain.insert(key, built.clone(), weight));
    built
}

fn hash_point(h: &mut u64, p: Point) {
    hash_mix(h, p.x.to_bits());
    hash_mix(h, p.y.to_bits());
}

fn hash_rect(h: &mut u64, r: Rect) {
    hash_mix(h, r.x.to_bits());
    hash_mix(h, r.y.to_bits());
    hash_mix(h, r.w.to_bits());
    hash_mix(h, r.h.to_bits());
}

fn hash_shape_geometry(h: &mut u64, data: &ShapeData) {
    hash_mix(h, data.kind as u32);
    hash_mix(h, data.corner_radius.to_bits());
    match &data.geometry {
        ShapeGeometry::Line { start, end } => {
            hash_mix(h, 1);
            hash_point(h, *start);
            hash_point(h, *end);
        }
        ShapeGeometry::Rect(r) => {
            hash_mix(h, 2);
            hash_rect(h, *r);
        }
        ShapeGeometry::Ellipse(r) => {
            hash_mix(h, 3);
            hash_rect(h, *r);
        }
        ShapeGeometry::Triangle(r) => {
            hash_mix(h, 4);
            hash_rect(h, *r);
        }
        ShapeGeometry::Circle { center, radius } => {
            hash_mix(h, 5);
            hash_point(h, *center);
            hash_mix(h, radius.to_bits());
        }
        ShapeGeometry::Polygon {
            center,
            radius,
            sides,
            angle_deg,
        } => {
            hash_mix(h, 6);
            hash_point(h, *center);
            hash_mix(h, radius.to_bits());
            hash_mix(h, *sides);
            hash_mix(h, angle_deg.to_bits());
        }
        ShapeGeometry::Freeform(pts) => {
            hash_mix(h, 7);
            hash_mix(h, pts.len() as u32);
            for p in pts {
                hash_point(h, *p);
            }
        }
    }
}

fn cached_shape_path(data: &ShapeData) -> Option<Rc<Path>> {
    let mut key = 0xcbf2_9ce4_8422_2325u64 ^ 0x5348;
    hash_shape_geometry(&mut key, data);
    if let Some(hit) = PATH_CACHE.with(|c| c.borrow_mut().shape.get(&key)) {
        return Some(hit);
    }
    let built = Rc::new(shape_outline_path(data)?);
    let weight = path_weight(&built);
    PATH_CACHE.with(|c| c.borrow_mut().shape.insert(key, built.clone(), weight));
    Some(built)
}

fn render_stroke(
    pixmap: &mut Pixmap,
    obj: &Object,
    data: &StrokeData,
    ctx: &RenderCtx,
    cache_paths: bool,
) {
    let alpha = obj.opacity * data.kind.opacity_multiplier();
    let tf = object_transform(ctx, obj);
    let pts = &data.points;
    if pts.is_empty() {
        return;
    }

    // Brush with speed-sensitive width: closed variable-width ribbon.
    if data.kind == FreehandKind::Brush && data.speed_sensitive {
        let path = if cache_paths {
            cached_ribbon_path(pts, data.width, true)
        } else {
            build_ribbon_path(pts, data.width, true).map(Rc::new)
        };
        if let Some(path) = path {
            pixmap.fill_path(
                &path,
                &solid_paint(obj.color, alpha),
                tiny_skia::FillRule::Winding,
                tf,
                None,
            );
        }
        return;
    }

    if pts.len() == 1 {
        let r = (data.width * 0.5 * pts[0].pressure.max(0.3)).max(0.35);
        if let Some(p) = circle_path_px(pts[0].x, pts[0].y, r) {
            pixmap.fill_path(
                &p,
                &solid_paint(obj.color, alpha),
                tiny_skia::FillRule::Winding,
                tf,
                None,
            );
        }
        return;
    }

    // Graphics-tablet strokes carry per-point pressure/tilt (and possibly speed)
    // in `pressure`: render them as a variable-width ribbon so light touches
    // are thin and firm presses bold for every freehand tool. Mouse strokes
    // (uniform pressure 1.0) keep the smooth constant-width centre line.
    let pressure_variable = pts.iter().any(|p| (p.pressure - 1.0).abs() > 0.02);
    let mut drew_ribbon = false;
    if pressure_variable {
        let taper = matches!(data.kind, FreehandKind::Pen | FreehandKind::Pencil);
        let path = if cache_paths {
            cached_ribbon_path(pts, data.width, taper)
        } else {
            build_ribbon_path(pts, data.width, taper).map(Rc::new)
        };
        if let Some(path) = path {
            pixmap.fill_path(
                &path,
                &solid_paint(obj.color, alpha),
                tiny_skia::FillRule::Winding,
                tf,
                None,
            );
            drew_ribbon = true;
        }
    }
    if !drew_ribbon {
        let path = if cache_paths {
            cached_smooth_path(pts)
        } else {
            preview_smooth_path(pts)
        };
        let Some(path) = path else {
            return;
        };
        let (cap, join) = match data.kind {
            FreehandKind::Highlighter => (LineCap::Butt, LineJoin::Round),
            FreehandKind::Marker => (LineCap::Square, LineJoin::Round),
            _ => match data.tip {
                TipShape::Flat => (LineCap::Square, LineJoin::Round),
                _ => (LineCap::Round, LineJoin::Round),
            },
        };
        let stroke = Stroke {
            width: data.width.max(0.4),
            line_cap: cap,
            line_join: join,
            miter_limit: 4.0,
            dash: None,
        };
        pixmap.stroke_path(&path, &solid_paint(obj.color, alpha), &stroke, tf, None);
    }

    // Graphite grain for the pencil.
    if data.kind == FreehandKind::Pencil {
        let spacing = (data.width * 0.16).clamp(0.9, 3.2);
        let grains: Rc<GrainList> = if cache_paths {
            cached_pencil_grain(pts, data.width, data.seed, spacing)
        } else {
            Rc::new(pencil_grain(pts, data.width, data.seed, spacing))
        };
        for &(gx, gy, gr, ga) in grains.iter() {
            let r = gr.max(0.35);
            if let Some(rect) = tiny_skia::Rect::from_xywh(gx - r, gy - r, r * 2.0, r * 2.0) {
                let paint = solid_paint(obj.color, obj.opacity * 0.50 * ga);
                pixmap.fill_rect(rect, &paint, tf, None);
            }
        }
    }
}

fn shape_outline_path(data: &ShapeData) -> Option<Path> {
    match &data.geometry {
        ShapeGeometry::Rect(r) | ShapeGeometry::Ellipse(r) | ShapeGeometry::Triangle(r) => {
            match &data.kind {
                ShapeKind::RoundedRectangle => rounded_rect_path(*r, data.corner_radius),
                ShapeKind::Rectangle if data.corner_radius > 0.0 => {
                    rounded_rect_path(*r, data.corner_radius)
                }
                ShapeKind::Ellipse | ShapeKind::Circle => PathBuilder::from_oval(r.to_skia()?),
                ShapeKind::Triangle => polygon_path(&triangle_vertices(*r), true),
                _ => r.to_skia().map(PathBuilder::from_rect),
            }
        }
        ShapeGeometry::Circle { center, radius } => {
            PathBuilder::from_circle(center.x, center.y, *radius)
        }
        ShapeGeometry::Polygon {
            center,
            radius,
            sides,
            angle_deg,
        } => polygon_path(
            &polygon_vertices(*center, *radius, *sides, *angle_deg),
            true,
        ),
        ShapeGeometry::Freeform(pts) => polygon_path(pts, pts.len() >= 3 && data.kind.is_closed()),
        ShapeGeometry::Line { .. } => None,
    }
}

fn polygon_path(points: &[Point], close: bool) -> Option<Path> {
    if points.len() < 2 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(points[0].x, points[0].y);
    for p in &points[1..] {
        pb.line_to(p.x, p.y);
    }
    if close {
        pb.close();
    }
    pb.finish()
}

fn render_shape(
    pixmap: &mut Pixmap,
    obj: &Object,
    data: &ShapeData,
    ctx: &RenderCtx,
    cache_paths: bool,
) {
    let tf = object_transform(ctx, obj);
    if let ShapeGeometry::Line { start, end } = &data.geometry {
        if data.kind.is_line_like() {
            render_line_like(pixmap, obj, data, *start, *end, &tf, ctx);
            return;
        }
    }
    let path = if cache_paths {
        cached_shape_path(data)
    } else {
        shape_outline_path(data).map(Rc::new)
    };
    let Some(path) = path else {
        return;
    };
    let fr = tiny_skia::FillRule::Winding;

    if let Some(fill) = data.fill {
        pixmap.fill_path(&path, &solid_paint(fill, obj.opacity), fr, tf, None);
    }
    if data.width > 0.0 {
        let stroke = Stroke {
            width: data.width.max(0.4),
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            miter_limit: 6.0,
            dash: None,
        };
        pixmap.stroke_path(
            &path,
            &solid_paint(obj.color, obj.opacity),
            &stroke,
            tf,
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_line_like(
    pixmap: &mut Pixmap,
    obj: &Object,
    data: &ShapeData,
    start: Point,
    end: Point,
    tf: &Transform,
    _ctx: &RenderCtx,
) {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt();
    let paint = solid_paint(obj.color, obj.opacity);
    if len < 0.01 {
        if let Some(p) = circle_path_px(start.x, start.y, (data.width * 0.5).max(0.5)) {
            pixmap.fill_path(&p, &paint, tiny_skia::FillRule::Winding, *tf, None);
        }
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let (nx, ny) = (-uy, ux);

    let shape_scale = match &data.geometry {
        ShapeGeometry::Line { .. } => 1.0,
        _ => 1.0,
    };
    let head_len = (data.width * 3.8).max(14.0 * shape_scale).min(len * 0.55);
    let head_half = head_len * 0.42;

    // Shaft: shorten slightly at arrowed ends so the round cap hides inside the head.
    let trim_start = if data.kind == ShapeKind::DoubleArrow {
        head_len * 0.72
    } else {
        0.0
    };
    let trim_end = if matches!(data.kind, ShapeKind::Arrow | ShapeKind::DoubleArrow) {
        head_len * 0.72
    } else {
        0.0
    };
    let s = Point::new(start.x + ux * trim_start, start.y + uy * trim_start);
    let e = Point::new(end.x - ux * trim_end, end.y - uy * trim_end);
    if let Some(mut pb) = Some(PathBuilder::new()) {
        pb.move_to(s.x, s.y);
        pb.line_to(e.x, e.y);
        if let Some(path) = pb.finish() {
            let stroke = Stroke {
                width: data.width.max(0.4),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(&path, &paint, &stroke, *tf, None);
        }
    }

    // Arrow heads (filled triangles).
    let mut head_pb = PathBuilder::new();
    let mut any_head = false;
    if matches!(data.kind, ShapeKind::Arrow | ShapeKind::DoubleArrow) {
        let tip = end;
        let base_x = tip.x - ux * head_len;
        let base_y = tip.y - uy * head_len;
        head_pb.move_to(tip.x, tip.y);
        head_pb.line_to(base_x + nx * head_half, base_y + ny * head_half);
        head_pb.line_to(base_x - nx * head_half, base_y - ny * head_half);
        head_pb.close();
        any_head = true;
    }
    if data.kind == ShapeKind::DoubleArrow {
        let tip = start;
        let base_x = tip.x + ux * head_len;
        let base_y = tip.y + uy * head_len;
        head_pb.move_to(tip.x, tip.y);
        head_pb.line_to(base_x + nx * head_half, base_y + ny * head_half);
        head_pb.line_to(base_x - nx * head_half, base_y - ny * head_half);
        head_pb.close();
        any_head = true;
    }
    if any_head {
        if let Some(heads) = head_pb.finish() {
            pixmap.fill_path(&heads, &paint, tiny_skia::FillRule::Winding, *tf, None);
        }
    }
}

/// Blit all tiles of a prepared text layer. `k` is the internal layer scale
/// (layer px per output px) used to choose it; `pad_layer` is the layer
/// padding in layer pixels.
#[allow(clippy::too_many_arguments)]
fn blit_text_layer_tiles(
    pixmap: &mut Pixmap,
    layer: &TextLayer,
    ctx: &RenderCtx,
    origin: Point,
    pad_layer: f32,
    rotation: Option<(Point, f32)>,
    k: f32,
) {
    let base = layer_transform(ctx, origin, pad_layer, rotation, k);
    for tile in tiles_for(layer.width(), layer.height()) {
        let Some(mut buf) = Pixmap::new(tile.w, tile.h) else {
            continue;
        };
        if ctx
            .fonts
            .draw_text_layer_tile(&mut buf, layer, tile.x as f32, tile.y as f32)
        {
            let tf = base.pre_concat(Transform::from_translate(tile.x as f32, tile.y as f32));
            blit_layer(pixmap, &buf, tf);
        }
    }
}

fn render_text(pixmap: &mut Pixmap, obj: &Object, t: &TextData, ctx: &RenderCtx) {
    let scale = ctx.scale.max(0.0001);
    let px_out = t.size * scale;
    if !px_out.is_finite() || px_out < 0.5 || t.text.is_empty() || obj.opacity <= 0.0 {
        return;
    }
    // Size the layer at output resolution, then pick an internal scale `k`
    // (layer px per output px) that keeps glyphs within MAX_GLYPH_PX and the
    // layer within the tile budget. Geometry/caret stay at t.size in canvas
    // units; the blit transform below compensates for `k` exactly.
    let probe = ctx
        .fonts
        .layout(&t.text, &t.font_family, px_out, t.bold, t.align);
    let stretch = if t.stretch_x.is_finite() {
        t.stretch_x.clamp(0.1, 8.0)
    } else {
        1.0
    };
    let pad_out = 2.0f32;
    let w_out = (probe.width * stretch).ceil().max(1.0) + pad_out * 2.0;
    let h_out = probe.height.ceil().max(1.0) + pad_out * 2.0;
    let k = choose_layer_scale(px_out, w_out, h_out);
    if k <= 0.0 {
        return;
    }
    let px_layer = px_out * k;
    let pad_layer = pad_out * k;
    let origin = t.position;
    let rotation = Some((obj.pivot(), obj.rotation));

    // Fast path: single-tile layers come from the bounded pixmap cache, so
    // unchanged text is not re-rasterised on every frame.
    if let Some(pm) = ctx.fonts.cached_text_pixmap(
        &t.text,
        &t.font_family,
        px_layer,
        t.bold,
        t.align,
        obj.color,
        obj.opacity,
        t.stretch_x,
    ) {
        let tf = layer_transform(ctx, origin, pad_layer, rotation, k);
        blit_layer(pixmap, pm.as_ref(), tf);
        return;
    }
    // Large layers: render in tiles at the compensated resolution. Text is
    // never dropped because of width/height limits.
    let Some(layer) = ctx.fonts.prepare_text_layer(
        &t.text,
        &t.font_family,
        px_layer,
        t.bold,
        t.align,
        obj.color,
        obj.opacity,
        t.stretch_x,
    ) else {
        return;
    };
    blit_text_layer_tiles(pixmap, &layer, ctx, origin, pad_layer, rotation, k);
}

fn render_marker(pixmap: &mut Pixmap, obj: &Object, m: &MarkerData, ctx: &RenderCtx) {
    let tf = object_transform(ctx, obj);
    // Soft drop shadow for legibility on light and dark backgrounds.
    if let Some(shadow) = circle_path_px(m.center.x, m.center.y + 1.6 / ctx.scale, m.radius * 1.02)
    {
        pixmap.fill_path(
            &shadow,
            &black_paint(0.22 * obj.opacity),
            tiny_skia::FillRule::Winding,
            tf,
            None,
        );
    }
    let Some(circle) = circle_path_px(m.center.x, m.center.y, m.radius) else {
        return;
    };
    pixmap.fill_path(
        &circle,
        &solid_paint(obj.color, obj.opacity),
        tiny_skia::FillRule::Winding,
        tf,
        None,
    );
    let ring = Stroke {
        width: (m.radius * 0.09).clamp(1.2, 4.0),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        miter_limit: 4.0,
        dash: None,
    };
    pixmap.stroke_path(
        &circle,
        &solid_paint([255, 255, 255], 0.85 * obj.opacity),
        &ring,
        tf,
        None,
    );

    // Label: size follows the marker radius in canvas units and is rendered
    // through a resolution-compensated layer, so zooming or exporting never
    // shrinks the glyphs relative to the circle (no hidden 400 px cap).
    let factor = if m.label.chars().count() > 1 {
        0.95
    } else {
        1.18
    };
    if m.label.is_empty() || !m.radius.is_finite() || m.radius <= 0.0 {
        return;
    }
    let label_canvas_px = (m.radius * factor).max(4.0);
    let px_out = label_canvas_px * ctx.scale;
    if !px_out.is_finite() || px_out < 0.5 {
        return;
    }
    let probe = ctx
        .fonts
        .layout(&m.label, "Segoe UI", px_out, true, TextAlign::Left);
    let k = choose_layer_scale(px_out, probe.width + 4.0, probe.height + 4.0);
    if k <= 0.0 {
        return;
    }
    let px_layer = px_out * k;
    let pad_layer = 2.0 * k;
    let text_color = readable_on(obj.color);
    let measured = ctx
        .fonts
        .measure(&m.label, "Segoe UI", px_layer, true, TextAlign::Left);
    // Canvas units per layer pixel.
    let to_canvas = 1.0 / (ctx.scale.max(0.0001) * k);
    let content_canvas = (measured[0] * to_canvas, measured[1] * to_canvas);
    // The glyph box includes descender space; shift down slightly for optical centring.
    let origin = Point::new(
        m.center.x - content_canvas.0 * 0.5,
        m.center.y - content_canvas.1 * 0.5 + content_canvas.1 * 0.045,
    );
    let rotation = Some((obj.pivot(), obj.rotation));
    if let Some(pm) = ctx.fonts.cached_text_pixmap(
        &m.label,
        "Segoe UI",
        px_layer,
        true,
        TextAlign::Left,
        text_color,
        obj.opacity,
        1.0,
    ) {
        let label_tf = layer_transform(ctx, origin, pad_layer, rotation, k);
        blit_layer(pixmap, pm.as_ref(), label_tf);
        return;
    }
    let Some(layer) = ctx.fonts.prepare_text_layer(
        &m.label,
        "Segoe UI",
        px_layer,
        true,
        TextAlign::Left,
        text_color,
        obj.opacity,
        1.0,
    ) else {
        return;
    };
    blit_text_layer_tiles(pixmap, &layer, ctx, origin, pad_layer, rotation, k);
}

fn is_cjk_cluster(cluster: &str) -> bool {
    cluster.chars().next().is_some_and(|c| {
        matches!(
            c as u32,
            0x1100..=0x11FF
                | 0x2E80..=0x9FFF
                | 0xA960..=0xA97F
                | 0xAC00..=0xD7FF
                | 0xF900..=0xFAFF
                | 0xFE30..=0xFE4F
                | 0xFF00..=0xFFEF
                | 0x20000..=0x3FFFF
        )
    })
}

/// Closing punctuation that must not start a wrapped line (basic kinsoku).
fn is_no_line_start(cluster: &str) -> bool {
    matches!(
        cluster.chars().next(),
        Some(
            '、' | '。'
                | '，'
                | '．'
                | '：'
                | '；'
                | '？'
                | '！'
                | '）'
                | '］'
                | '｝'
                | '」'
                | '』'
                | '】'
                | '〉'
                | '》'
                | '〕'
                | '〗'
                | '〙'
                | '〛'
                | 'ー'
                | '々'
                | '…'
                | ','
                | '.'
                | ':'
                | ';'
                | '!'
                | '?'
                | ')'
                | ']'
                | '}'
        )
    )
}

/// Opening punctuation that must not end a wrapped line (basic kinsoku).
fn is_no_line_end(cluster: &str) -> bool {
    matches!(
        cluster.chars().next_back(),
        Some(
            '（' | '［'
                | '｛'
                | '「'
                | '『'
                | '【'
                | '〈'
                | '《'
                | '〔'
                | '〖'
                | '〘'
                | '〚'
                | '('
                | '['
                | '{'
        )
    )
}

fn cluster_advance(fonts: &FontStore, cluster: &str, family: &str, px: f32, bold: bool) -> f32 {
    if cluster == "\t" {
        return fonts.advance(' ', family, px, bold);
    }
    cluster
        .chars()
        .map(|ch| fonts.advance(ch, family, px, bold))
        .sum::<f32>()
        .max(0.0)
}

/// Word-wrap `text` to `max_width` pixels (at the given pixel size). Explicit
/// newlines are preserved. Lines break at spaces, between CJK characters and
/// around CJK punctuation (basic kinsoku), and emergency-break words or URLs
/// that are wider than a whole line character by character — nothing is
/// clipped, so CJK text without spaces and long unbroken words stay readable.
pub fn wrap_text(
    fonts: &FontStore,
    text: &str,
    family: &str,
    px: f32,
    bold: bool,
    max_width: f32,
) -> Vec<String> {
    let limit = if max_width.is_finite() {
        max_width.max(px.max(1.0) * 0.5)
    } else {
        f32::MAX
    };
    let mut out: Vec<String> = Vec::new();
    for para in text.split('\n') {
        if para.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        let clusters = grapheme_clusters(para);
        let widths: Vec<f32> = clusters
            .iter()
            .map(|c| cluster_advance(fonts, c, family, px, bold))
            .collect();
        let mut line = String::new();
        let mut line_w = 0.0f32;
        let push_line = |out: &mut Vec<String>, line: &mut String, line_w: &mut f32| {
            while line.ends_with(' ') || line.ends_with('\t') {
                line.pop();
            }
            out.push(std::mem::take(line));
            *line_w = 0.0;
        };
        let mut i = 0usize;
        while i < clusters.len() {
            let cl = clusters[i];
            if cl == " " || cl == "\t" {
                // Drop leading spaces; keep inner spaces as break opportunities.
                if !line.is_empty() {
                    line.push(' ');
                    line_w += widths[i];
                }
                i += 1;
                continue;
            }
            // Gather one unbreakable atom: a CJK cluster, or a run of clusters
            // with no break opportunity between them (e.g. a Latin word with
            // its trailing punctuation).
            let start = i;
            let mut atom_w = widths[i];
            let first_cjk = is_cjk_cluster(clusters[i]);
            i += 1;
            if !first_cjk {
                while i < clusters.len() {
                    let prev = clusters[i - 1];
                    let next = clusters[i];
                    if next == " " || next == "\t" {
                        break;
                    }
                    let break_ok = (is_cjk_cluster(prev) || is_cjk_cluster(next))
                        && !is_no_line_start(next)
                        && !is_no_line_end(prev);
                    if break_ok {
                        break;
                    }
                    atom_w += widths[i];
                    i += 1;
                }
            }
            let atom = &clusters[start..i];
            let first = atom[0];
            let prev_is_opening = start > 0
                && !clusters[start - 1].trim().is_empty()
                && is_no_line_end(clusters[start - 1]);
            let allow_break_before = !is_no_line_start(first) && !prev_is_opening;
            let overflows = !line.is_empty() && line_w + atom_w > limit + 0.01;
            if overflows && (allow_break_before || line.ends_with(' ')) {
                push_line(&mut out, &mut line, &mut line_w);
            }
            // Otherwise this was closing punctuation: let it hang on the
            // current line instead of starting a line with it.
            if atom_w > limit + 0.01 && line.is_empty() {
                // The atom alone is wider than a full line: emergency-break it
                // between grapheme clusters.
                for (cluster, &cw) in clusters[start..i].iter().zip(&widths[start..i]) {
                    if !line.is_empty() && line_w + cw > limit + 0.01 {
                        push_line(&mut out, &mut line, &mut line_w);
                    }
                    line.push_str(cluster);
                    line_w += cw;
                }
                continue;
            }
            for cluster in atom {
                line.push_str(cluster);
            }
            line_w += atom_w;
        }
        while line.ends_with(' ') || line.ends_with('\t') {
            line.pop();
        }
        if !line.is_empty() {
            out.push(line);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Layer-space geometry for drawing one sticky note (possibly split in tiles).
struct StickyLayerGeometry {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    fs: f32,
    pad_txt: f32,
    strip_h: f32,
    /// Layer pixels per output pixel.
    unit: f32,
    /// Layer pixels per canvas unit.
    sl: f32,
}

/// Draw the sticky note into `dst`, whose top-left is layer pixel `(ox, oy)`.
fn draw_sticky_tile(
    dst: &mut Pixmap,
    fonts: &FontStore,
    obj: &Object,
    g: &StickyLayerGeometry,
    lines: &[String],
    ox: f32,
    oy: f32,
) {
    let x = g.x - ox;
    let y = g.y - oy;
    let w = g.w;
    let h = g.h;
    let u = g.unit;

    // Soft shadow (offset downward).
    fill_round_rect_px(
        dst,
        x - 1.0 * u,
        y + 2.0 * g.sl,
        w + 2.0 * u,
        h + 2.0 * u,
        g.radius + u,
        &black_paint(0.20 * obj.opacity),
    );
    // Note body.
    fill_round_rect_px(
        dst,
        x,
        y,
        w,
        h,
        g.radius,
        &solid_paint(obj.color, obj.opacity * 0.97),
    );
    // Delicate top highlight and bottom edge shade for a paper feel.
    stroke_round_rect_px(
        dst,
        x + 0.75 * u,
        y + 0.75 * u,
        w - 1.5 * u,
        h - 1.5 * u,
        (g.radius - 0.75 * u).max(0.0),
        1.5 * u,
        &solid_paint([255, 255, 255], 0.30 * obj.opacity),
    );
    // Faint separator line near the bottom.
    if let Some(rect) = tiny_skia::Rect::from_xywh(
        x + 12.0 * g.sl,
        y + h - g.strip_h,
        (w - 24.0 * g.sl).max(0.0),
        1.0 * u,
    ) {
        dst.fill_rect(
            rect,
            &solid_paint([0, 0, 0], 0.07 * obj.opacity),
            Transform::identity(),
            None,
        );
    }

    // Wrapped text.
    let text_color = readable_on(obj.color);
    let line_h = g.fs * 1.34;
    let mut ty = y + g.pad_txt * 0.85;
    for line in lines {
        if ty + g.fs > y + h - 4.0 * u {
            break;
        }
        if !line.is_empty() {
            fonts.draw_text(
                dst,
                line,
                "Segoe UI",
                g.fs,
                false,
                TextAlign::Left,
                text_color,
                obj.opacity,
                x + g.pad_txt,
                ty,
                None,
            );
        }
        ty += line_h;
    }
}

fn render_sticky(pixmap: &mut Pixmap, obj: &Object, s: &StickyData, ctx: &RenderCtx) {
    let scale = ctx.scale.max(0.0001);
    let lb = s.rect;
    if !(lb.w > 0.0
        && lb.h > 0.0
        && lb.x.is_finite()
        && lb.y.is_finite()
        && lb.w.is_finite()
        && lb.h.is_finite())
        || !s.text_size.is_finite()
        || s.text_size <= 0.0
        || obj.opacity <= 0.0
    {
        return;
    }
    // Output-space sizes, then an internal layer scale `k` that keeps glyphs
    // within MAX_GLYPH_PX and the layer within the tile budget. The note is
    // rendered in tiles, so large notes no longer vanish past 6000 px.
    let fs_out = s.text_size * scale;
    let k = choose_layer_scale(fs_out, lb.w * scale + 4.0, lb.h * scale + 4.0);
    if k <= 0.0 {
        return;
    }
    let sl = scale * k; // layer pixels per canvas unit
    let pad = 2.0 * k; // layer padding around the note
    let x = pad;
    let y = pad;
    let w = lb.w * sl;
    let h = lb.h * sl;
    // 9 px corner radius (screen-space), clamped so it stays sane at any zoom.
    let radius_canvas = 9.0f32.clamp(2.0 / scale, 28.0 / scale);
    let radius = radius_canvas * sl;
    let fs = s.text_size * sl; // == fs_out * k <= MAX_GLYPH_PX
    let pad_txt = 14.0 * sl;
    // Wrapping uses the same canvas-space formula as the engine's sticky
    // growth/caret code: (rect.w - 28).max(8), scaled into layer pixels.
    let wrap_width = (lb.w - 28.0).max(8.0) * sl;
    let lines = wrap_text(ctx.fonts, &s.text, "Segoe UI", fs, false, wrap_width);
    let geom = StickyLayerGeometry {
        x,
        y,
        w,
        h,
        radius,
        fs,
        pad_txt,
        strip_h: (26.0 * sl).min(h * 0.35),
        unit: k,
        sl,
    };
    let layer_w = w + pad * 2.0;
    let layer_h = h + pad * 2.0;
    let base = layer_transform(
        ctx,
        Point::new(lb.x, lb.y),
        pad,
        Some((obj.pivot(), obj.rotation)),
        k,
    );
    for tile in tiles_for(layer_w, layer_h) {
        let Some(mut buf) = Pixmap::new(tile.w, tile.h) else {
            continue;
        };
        draw_sticky_tile(
            &mut buf,
            ctx.fonts,
            obj,
            &geom,
            &lines,
            tile.x as f32,
            tile.y as f32,
        );
        let tf = base.pre_concat(Transform::from_translate(tile.x as f32, tile.y as f32));
        blit_layer(pixmap, &buf, tf);
    }
}

fn render_ruler(pixmap: &mut Pixmap, obj: &Object, r: &RulerData, ctx: &RenderCtx) {
    let a = obj.local_to_world(r.start);
    let b = obj.local_to_world(r.end);
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = (dx * dx + dy * dy).sqrt();
    let scale = ctx.scale.max(0.01);
    let inv = 1.0 / scale;
    let alpha = obj.opacity;

    let mut pb = PathBuilder::new();
    pb.move_to(a.x, a.y);
    pb.line_to(b.x, b.y);
    if len > 1.0 {
        let (ux, uy) = (dx / len, dy / len);
        let (nx, ny) = (-uy, ux);
        let mut d = 0.0f32;
        let mut count = 0;
        while d <= len && count < 600 {
            let p = Point::new(a.x + ux * d, a.y + uy * d);
            let major = ((d.round() as i64) % 50) == 0;
            let tick = if major { 7.0 * inv } else { 3.5 * inv };
            pb.move_to(p.x - nx * tick, p.y - ny * tick);
            pb.line_to(p.x + nx * tick, p.y + ny * tick);
            d += 10.0;
            count += 1;
        }
    }
    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: 1.6 * inv,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            miter_limit: 4.0,
            dash: None,
        };
        pixmap.stroke_path(
            &path,
            &solid_paint(obj.color, alpha),
            &stroke,
            ctx.transform,
            None,
        );
    }
    for end in [a, b] {
        if let Some(c) = circle_path_px(end.x, end.y, 3.6 * inv) {
            pixmap.fill_path(
                &c,
                &solid_paint(obj.color, alpha),
                tiny_skia::FillRule::Winding,
                ctx.transform,
                None,
            );
            let ring = Stroke {
                width: 1.4 * inv,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &c,
                &solid_paint([255, 255, 255], 0.9 * alpha),
                &ring,
                ctx.transform,
                None,
            );
        }
    }

    // Label pill (constant screen size, upright).
    let angle = (dy.atan2(dx).to_degrees() + 360.0) % 360.0;
    let angle = if angle > 180.0 { angle - 360.0 } else { angle };
    let label = format!("{} px  ·  {:.0}°", len.round() as i64, angle);
    let px = 12.5f32;
    let tw = ctx.fonts.line_width(&label, "Segoe UI", px, true);
    let lw = (tw + 18.0).ceil() as u32;
    let lh = 24u32;
    if lw > 4 && lw < 600 {
        if let Some(mut pill) = Pixmap::new(lw, lh) {
            fill_round_rect_px(
                &mut pill,
                0.0,
                0.0,
                lw as f32,
                lh as f32,
                lh as f32 / 2.0,
                &solid_paint([24, 24, 28], 0.86 * alpha),
            );
            ctx.fonts.draw_text(
                &mut pill,
                &label,
                "Segoe UI",
                px,
                true,
                TextAlign::Center,
                [255, 255, 255],
                alpha,
                9.0,
                3.0,
                None,
            );
            let mid = Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
            let mut offset = Point::new(0.0, 0.0);
            if len > 1.0 {
                let (nx, ny) = (-dy / len, dx / len);
                // Keep the pill above the line regardless of direction.
                let (nx, ny) = if ny > 0.0 { (-nx, -ny) } else { (nx, ny) };
                offset = Point::new(nx * 26.0 * inv, ny * 26.0 * inv);
            }
            let mp = map_to_px(ctx, Point::new(mid.x + offset.x, mid.y + offset.y));
            let px_x = (mp.x - lw as f32 * 0.5).round() as i32;
            let px_y = (mp.y - lh as f32 * 0.5).round() as i32;
            draw_layer_px(pixmap, &pill, px_x, px_y, 1.0);
        }
    }
}

fn draw_layer_px(dst: &mut Pixmap, layer: &Pixmap, x: i32, y: i32, opacity: f32) {
    let paint = PixmapPaint {
        opacity,
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    };
    dst.draw_pixmap(x, y, layer.as_ref(), &paint, Transform::identity(), None);
}

// ---------------------------------------------------------------------------
// Grid, laser, selection
// ---------------------------------------------------------------------------

pub fn render_grid(pixmap: &mut Pixmap, ctx: &RenderCtx, spacing: f32, light: bool, alpha: f32) {
    let spacing = spacing.max(8.0);
    let vis = ctx.visible_canvas;
    if vis.w <= 0.0 || vis.h <= 0.0 || vis.w / spacing > 400.0 || vis.h / spacing > 400.0 {
        return;
    }
    let start_x = (vis.x / spacing).floor() * spacing;
    let start_y = (vis.y / spacing).floor() * spacing;
    let mut pb = PathBuilder::new();
    let mut x = start_x;
    while x <= vis.right() + 0.01 {
        pb.move_to(x, vis.y);
        pb.line_to(x, vis.bottom());
        x += spacing;
    }
    let mut y = start_y;
    while y <= vis.bottom() + 0.01 {
        pb.move_to(vis.x, y);
        pb.line_to(vis.right(), y);
        y += spacing;
    }
    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: 1.0 / ctx.scale.max(0.01),
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 4.0,
            dash: None,
        };
        let rgb = if light { [0, 0, 0] } else { [255, 255, 255] };
        pixmap.stroke_path(
            &path,
            &solid_paint(rgb, alpha),
            &stroke,
            ctx.transform,
            None,
        );
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LaserPoint {
    pub x: f32,
    pub y: f32,
    pub time_ms: f64,
}

pub const LASER_LIFETIME_MS: f64 = 650.0;

/// Draw the transient laser pointer (glow + bright core), fading over 650 ms.
///
/// Segments are grouped into a small number of fade buckets and stroked as
/// long polylines instead of one path per segment (which previously issued
/// up to 512 × 3 stroke calls per frame and dropped active-mode animation to
/// ~15–20 fps). The glow + core look is preserved; only the alpha gradient
/// between neighbouring segments is quantised to `quality.laser_fade_buckets`.
pub fn render_laser(pixmap: &mut Pixmap, points: &[LaserPoint], ctx: &RenderCtx, now_ms: f64) {
    let quality = render_quality();
    let buckets = quality.laser_fade_buckets.clamp(1, 64);
    let glow_layers = if quality.reduced_effects {
        0
    } else {
        quality.laser_glow_layers.min(2)
    };
    let to_px = |p: &LaserPoint| -> Point {
        let q = map_to_px(ctx, Point::new(p.x, p.y));
        Point::new(q.x, q.y)
    };
    let fade = |p: &LaserPoint| -> f32 {
        let age = ((now_ms - p.time_ms).max(0.0) / LASER_LIFETIME_MS) as f32;
        (1.0 - age).clamp(0.0, 1.0).powf(1.4)
    };
    let mut builders: Vec<Option<PathBuilder>> = (0..buckets).map(|_| None).collect();
    let mut ends: Vec<Option<(f32, f32)>> = vec![None; buckets];
    let mut prev: Option<(Point, f32)> = None;
    let mut last_alive: Option<(Point, f32)> = None;
    for &p in points {
        let age = now_ms - p.time_ms;
        if !age.is_finite() || age >= LASER_LIFETIME_MS {
            continue;
        }
        let px = to_px(&p);
        let f = fade(&p);
        last_alive = Some((px, f));
        if let Some((a, fa)) = prev {
            if a.distance(px) >= 0.2 {
                let seg_fade = f.min(fa).max(f * 0.85);
                if seg_fade > 0.01 {
                    // Bright segments fall into low bucket indices; each bucket
                    // holds a contiguous run of the trail, so consecutive
                    // segments connect into one subpath.
                    let idx = (((1.0 - seg_fade.clamp(0.0, 1.0)) * buckets as f32).floor()
                        as usize)
                        .min(buckets - 1);
                    let pb = builders[idx].get_or_insert_with(PathBuilder::new);
                    let continuous = ends[idx].is_some_and(|(ex, ey)| {
                        (ex - a.x).abs() <= 0.05 && (ey - a.y).abs() <= 0.05
                    });
                    if continuous {
                        pb.line_to(px.x, px.y);
                    } else {
                        pb.move_to(a.x, a.y);
                        pb.line_to(px.x, px.y);
                    }
                    ends[idx] = Some((px.x, px.y));
                }
            }
        }
        prev = Some((px, f));
    }
    for (idx, builder) in builders.into_iter().enumerate() {
        let Some(pb) = builder else { continue };
        let Some(path) = pb.finish() else { continue };
        // Representative fade of the bucket (midpoint), clamped to 0..1.
        let f = (1.0 - (idx as f32 + 0.5) / buckets as f32).clamp(0.0, 1.0);
        if glow_layers >= 2 {
            let glow = Stroke {
                width: 18.0,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &blend_paint([255, 59, 48], 0.16 * f, BlendMode::Plus),
                &glow,
                Transform::identity(),
                None,
            );
        }
        if glow_layers >= 1 {
            let mid = Stroke {
                width: 9.0,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &blend_paint([255, 90, 74], 0.36 * f, BlendMode::Plus),
                &mid,
                Transform::identity(),
                None,
            );
        }
        let core = Stroke {
            width: 4.0,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            miter_limit: 4.0,
            dash: None,
        };
        pixmap.stroke_path(
            &path,
            &solid_paint([255, 236, 228], 0.92 * f),
            &core,
            Transform::identity(),
            None,
        );
    }

    // Bright pointer head (last alive point), no allocation for the trail.
    if let Some((p, head_fade)) = last_alive {
        let f = head_fade.max(0.35);
        if let Some(glow) = circle_path_px(p.x, p.y, 19.0) {
            pixmap.fill_path(
                &glow,
                &blend_paint([255, 59, 48], 0.28 * f, BlendMode::Plus),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(halo) = circle_path_px(p.x, p.y, 10.0) {
            pixmap.fill_path(
                &halo,
                &blend_paint([255, 96, 80], 0.55 * f, BlendMode::Plus),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(dot) = circle_path_px(p.x, p.y, 5.0) {
            pixmap.fill_path(
                &dot,
                &solid_paint([255, 244, 238], 0.98 * f),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// Draw selection outlines, transform handles, rotate handle, marquee, eraser
/// ring and text caret in output-pixel space so they stay crisp at any zoom.
pub fn render_selection_ui(
    pixmap: &mut Pixmap,
    ctx: &RenderCtx,
    ui: &SelectionVisual,
    accent: [u8; 3],
) {
    // Outlines (white halo + accent line for contrast on any background).
    for outline in [ui.outline.as_ref(), ui.multi_outline.as_ref()]
        .into_iter()
        .flatten()
    {
        let pts: Vec<Point> = outline.iter().map(|p| map_to_px(ctx, *p)).collect();
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].x, pts[0].y);
        for p in &pts[1..] {
            pb.line_to(p.x, p.y);
        }
        pb.close();
        if let Some(path) = pb.finish() {
            let halo = Stroke {
                width: 3.4,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &solid_paint([255, 255, 255], 0.82),
                &halo,
                Transform::identity(),
                None,
            );
            let line = Stroke {
                width: 1.5,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &solid_paint(accent, 1.0),
                &line,
                Transform::identity(),
                None,
            );
        }
    }

    // Rotation handle stem.
    if let (Some(anchor), Some(handle)) = (ui.rotate_anchor, ui.rotate_handle) {
        let a = map_to_px(ctx, anchor);
        let h = map_to_px(ctx, handle);
        let mut pb = PathBuilder::new();
        pb.move_to(a.x, a.y);
        pb.line_to(h.x, h.y);
        if let Some(path) = pb.finish() {
            let halo = Stroke {
                width: 3.2,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &solid_paint([255, 255, 255], 0.8),
                &halo,
                Transform::identity(),
                None,
            );
            let line = Stroke {
                width: 1.4,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &solid_paint(accent, 1.0),
                &line,
                Transform::identity(),
                None,
            );
        }
        if let Some(c) = circle_path_px(h.x, h.y, 5.6) {
            pixmap.fill_path(
                &c,
                &solid_paint([255, 255, 255], 0.98),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
            let ring = Stroke {
                width: 1.8,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &c,
                &solid_paint(accent, 1.0),
                &ring,
                Transform::identity(),
                None,
            );
        }
    }

    // Resize handles: 8px rounded squares.
    for (_, p) in &ui.handles {
        let q = map_to_px(ctx, *p);
        let s = 8.0f32;
        fill_round_rect_px(
            pixmap,
            q.x - s / 2.0,
            q.y - s / 2.0,
            s,
            s,
            2.2,
            &solid_paint([255, 255, 255], 0.98),
        );
        stroke_round_rect_px(
            pixmap,
            q.x - s / 2.0,
            q.y - s / 2.0,
            s,
            s,
            2.2,
            1.6,
            &solid_paint(accent, 1.0),
        );
    }

    // Freeform vertex handles: round dots drawn above the resize squares so
    // their hit priority (vertices win over box handles) is visible.
    for v in &ui.vertices {
        let q = map_to_px(ctx, v.position);
        let r = if v.active { 5.2 } else { 3.6 };
        if v.active {
            if let Some(halo) = circle_path_px(q.x, q.y, r + 5.0) {
                pixmap.fill_path(
                    &halo,
                    &solid_paint(accent, 0.22),
                    tiny_skia::FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        if let Some(halo) = circle_path_px(q.x, q.y, r + 1.35) {
            pixmap.fill_path(
                &halo,
                &solid_paint([0, 0, 0], 0.30),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(dot) = circle_path_px(q.x, q.y, r) {
            pixmap.fill_path(
                &dot,
                &solid_paint([255, 255, 255], 0.98),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
            let ring = Stroke {
                width: if v.active { 2.1 } else { 1.5 },
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &dot,
                &solid_paint(accent, 1.0),
                &ring,
                Transform::identity(),
                None,
            );
        }
    }

    // Marquee rectangle.
    if let Some(m) = ui.marquee {
        let p0 = map_to_px(ctx, Point::new(m.x, m.y));
        let p1 = map_to_px(ctx, Point::new(m.right(), m.bottom()));
        let (x, y) = (p0.x.min(p1.x), p0.y.min(p1.y));
        let (w, h) = ((p1.x - p0.x).abs(), (p1.y - p0.y).abs());
        fill_round_rect_px(pixmap, x, y, w, h, 1.0, &solid_paint(accent, 0.12));
        if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w.max(0.1), h.max(0.1)) {
            let halo = Stroke {
                width: 3.0,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &PathBuilder::from_rect(rect),
                &solid_paint([255, 255, 255], 0.75),
                &halo,
                Transform::identity(),
                None,
            );
            let line = Stroke {
                width: 1.4,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &PathBuilder::from_rect(rect),
                &solid_paint(accent, 1.0),
                &line,
                Transform::identity(),
                None,
            );
        }
    }

    // Eraser ring.
    if let Some((center, radius_canvas)) = ui.eraser_ring {
        let c = map_to_px(ctx, center);
        let r = (radius_canvas * ctx.scale).clamp(3.0, 400.0);
        if let Some(path) = circle_path_px(c.x, c.y, r) {
            pixmap.fill_path(
                &path,
                &solid_paint([255, 255, 255], 0.10),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
            let halo = Stroke {
                width: 3.6,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &solid_paint([255, 255, 255], 0.9),
                &halo,
                Transform::identity(),
                None,
            );
            let line = Stroke {
                width: 1.6,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &solid_paint(accent, 1.0),
                &line,
                Transform::identity(),
                None,
            );
        }
    }

    // Text caret.
    if let Some((pos, height_canvas)) = ui.caret {
        let p = map_to_px(ctx, pos);
        let h = (height_canvas * ctx.scale).max(6.0);
        if let Some(rect) = tiny_skia::Rect::from_xywh(p.x - 1.0, p.y, 2.2, h) {
            pixmap.fill_rect(rect, &solid_paint(accent, 1.0), Transform::identity(), None);
        }
    }

    // Ambiguity popover: compact row of candidate pills under the shape.
    if let Some(choice) = &ui.choice {
        let anchor = map_to_px(ctx, choice.anchor);
        let widths: Vec<f32> = choice
            .items
            .iter()
            .map(|label| {
                (ctx.fonts
                    .line_width(label, "Segoe UI", CHOICE_FONT_PX, true)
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
        fill_round_rect_px(
            pixmap,
            px,
            py,
            panel_w,
            panel_h,
            10.0,
            &solid_paint([24, 24, 28], 0.94),
        );
        stroke_round_rect_px(
            pixmap,
            px + 0.5,
            py + 0.5,
            panel_w - 1.0,
            panel_h - 1.0,
            9.5,
            1.0,
            &solid_paint([255, 255, 255], 0.18),
        );
        let mut cursor_x = px + CHOICE_PAD;
        for (i, label) in choice.items.iter().enumerate() {
            let w = widths[i];
            let selected = i == choice.selected;
            let rx = cursor_x;
            let ry = py + CHOICE_PAD;
            if selected {
                fill_round_rect_px(
                    pixmap,
                    rx,
                    ry,
                    w,
                    CHOICE_ITEM_H,
                    7.0,
                    &solid_paint(accent, 1.0),
                );
            } else {
                fill_round_rect_px(
                    pixmap,
                    rx,
                    ry,
                    w,
                    CHOICE_ITEM_H,
                    7.0,
                    &solid_paint([255, 255, 255], 0.08),
                );
            }
            let lw = w.ceil() as u32;
            let lh = CHOICE_ITEM_H.ceil() as u32;
            if lw > 4 && lw < 600 {
                if let Some(mut pill) = Pixmap::new(lw, lh) {
                    let ink = if selected {
                        [24, 24, 28]
                    } else {
                        [245, 247, 250]
                    };
                    ctx.fonts.draw_text(
                        &mut pill,
                        label,
                        "Segoe UI",
                        CHOICE_FONT_PX,
                        true,
                        TextAlign::Center,
                        ink,
                        1.0,
                        CHOICE_TEXT_PAD * 0.5,
                        4.0,
                        None,
                    );
                    draw_layer_px(pixmap, &pill, rx.round() as i32, ry.round() as i32, 1.0);
                }
            }
            cursor_x += w + CHOICE_GAP;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luminance_and_readable_colors() {
        assert!(luminance([255, 255, 255]) > 0.9);
        assert!(luminance([0, 0, 0]) < 0.05);
        assert_eq!(readable_on([255, 255, 255]), [24, 24, 28]);
        assert_eq!(readable_on([20, 20, 30]), [255, 255, 255]);
        assert_eq!(readable_on([255, 214, 10]), [24, 24, 28]);
    }

    #[test]
    fn rounded_rect_path_respects_bounds() {
        let p = rounded_rect_path(Rect::from_xywh(10.0, 20.0, 100.0, 60.0), 12.0).unwrap();
        let b = p.bounds();
        assert!((b.left() - 10.0).abs() < 0.01 && (b.top() - 20.0).abs() < 0.01);
        assert!((b.right() - 110.0).abs() < 0.01 && (b.bottom() - 80.0).abs() < 0.01);
        assert!(rounded_rect_path(Rect::from_xywh(0.0, 0.0, 0.0, 10.0), 5.0).is_none());
    }

    #[test]
    fn wrap_text_splits_on_spaces_and_newlines() {
        let fonts = FontStore::new();
        let lines = wrap_text(
            &fonts,
            "one two three four five six seven",
            "Segoe UI",
            20.0,
            false,
            90.0,
        );
        assert!(
            lines.len() > 2,
            "expected multiple wrapped lines, got {lines:?}"
        );
        for l in &lines {
            assert!(!l.is_empty());
        }
        let multi = wrap_text(&fonts, "a\n\nb", "Segoe UI", 20.0, false, 200.0);
        assert_eq!(
            multi,
            vec!["a".to_string(), "".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn scene_rendering_draws_pixels_in_expected_locations() {
        let fonts = FontStore::new();
        let mut pm = Pixmap::new(400, 300).unwrap();
        let tf = Transform::identity();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: tf,
            scale: 1.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 400.0, 300.0),
        };

        // A red rectangle with dark outline at (50,50)-(150,120).
        let rect = Object::new(
            1,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Rectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(50.0, 50.0, 100.0, 70.0)),
                width: 4.0,
                fill: Some([255, 0, 0]),
                corner_radius: 0.0,
            }),
            [0, 0, 0],
            1.0,
        );
        // A blue horizontal stroke across y=200.
        let stroke = Object::new(
            2,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Pen,
                points: (0..=20)
                    .map(|i| StrokePoint::new(30.0 + i as f32 * 10.0, 200.0, 1.0))
                    .collect(),
                width: 10.0,
                tip: TipShape::Round,
                speed_sensitive: false,
                seed: 7,
            }),
            [0, 0, 255],
            1.0,
        );
        render_scene(&mut pm, &[rect, stroke], &ctx);
        let px = |x: u32, y: u32| {
            let d = pm.data();
            let i = ((y * 400 + x) * 4) as usize;
            [d[i], d[i + 1], d[i + 2], d[i + 3]]
        };
        let inside = px(100, 85);
        assert!(
            inside[0] > 200 && inside[3] > 200,
            "rect fill should be red: {inside:?}"
        );
        let on_stroke = px(150, 200);
        assert!(
            on_stroke[2] > 200 && on_stroke[3] > 200,
            "stroke should be blue: {on_stroke:?}"
        );
        let empty = px(350, 30);
        assert_eq!(empty, [0, 0, 0, 0], "transparent elsewhere");
    }

    #[test]
    fn spotlights_dim_background_and_clear_hole() {
        let fonts = FontStore::new();
        let mut pm = Pixmap::new(300, 200).unwrap();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::identity(),
            scale: 1.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 300.0, 200.0),
        };
        let spot = Object::new(
            1,
            ObjectGeometry::Spotlight(SpotlightData {
                hole: Rect::from_xywh(100.0, 50.0, 100.0, 100.0),
            }),
            [0, 0, 0],
            1.0,
        );
        render_scene(&mut pm, &[spot], &ctx);
        let d = pm.data();
        let outside = ((10 * 300 + 10) * 4) as usize;
        let inside = ((100 * 300 + 150) * 4) as usize;
        assert!(
            d[outside + 3] > 100,
            "dimmed area must have alpha: {}",
            d[outside + 3]
        );
        assert_eq!(d[inside + 3], 0, "spotlight hole must be cleared");
    }

    #[test]
    fn rotated_objects_render_and_transform_scale_works() {
        let fonts = FontStore::new();
        let mut pm = Pixmap::new(400, 400).unwrap();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::identity(),
            scale: 1.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 400.0, 400.0),
        };
        let mut o = Object::new(
            1,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Pen,
                points: vec![
                    StrokePoint::new(100.0, 200.0, 1.0),
                    StrokePoint::new(300.0, 200.0, 1.0),
                ],
                width: 12.0,
                tip: TipShape::Round,
                speed_sensitive: false,
                seed: 1,
            }),
            [0, 255, 0],
            1.0,
        );
        o.rotation = 90.0;
        render_scene(&mut pm, &[o.clone()], &ctx);
        let alpha_at = |x: u32, y: u32| pm.data()[((y * 400 + x) * 4 + 3) as usize];
        assert!(
            alpha_at(200, 130) > 180,
            "rotated stroke should pass above pivot"
        );
        assert_eq!(
            alpha_at(130, 200),
            0,
            "horizontal original position should be empty"
        );

        // Scale transform: draw at 2x, 1px inside becomes several pixels.
        let mut pm2 = Pixmap::new(800, 800).unwrap();
        let ctx2 = RenderCtx {
            fonts: &fonts,
            transform: Transform::from_scale(2.0, 2.0),
            scale: 2.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 400.0, 400.0),
        };
        o.rotation = 0.0;
        render_scene(&mut pm2, &[o], &ctx2);
        let alpha2 = |x: u32, y: u32| pm2.data()[((y * 800 + x) * 4 + 3) as usize];
        assert!(alpha2(400, 400) > 200);
        assert!(
            alpha2(400, 410) > 150,
            "stroke width must scale with transform"
        );
        assert_eq!(alpha2(400, 424), 0);
    }

    #[test]
    fn laser_fades_over_time() {
        let fonts = FontStore::new();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::identity(),
            scale: 1.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 200.0, 200.0),
        };
        let pts = [
            LaserPoint {
                x: 50.0,
                y: 50.0,
                time_ms: 1000.0,
            },
            LaserPoint {
                x: 120.0,
                y: 60.0,
                time_ms: 1010.0,
            },
        ];
        let mut pm = Pixmap::new(200, 200).unwrap();
        render_laser(&mut pm, &pts, &ctx, 1020.0);
        let bright = pm
            .data()
            .iter()
            .skip(3)
            .step_by(4)
            .filter(|a| **a > 50)
            .count();
        assert!(bright > 20, "laser should draw pixels");
        let mut pm2 = Pixmap::new(200, 200).unwrap();
        render_laser(&mut pm2, &pts, &ctx, 1000.0 + LASER_LIFETIME_MS + 50.0);
        assert!(
            pm2.data().iter().all(|b| *b == 0),
            "expired trail must vanish"
        );
    }

    #[test]
    fn multiple_spotlights_share_one_dim_pass_and_keep_every_hole_open() {
        let fonts = FontStore::new();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::identity(),
            scale: 1.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 400.0, 200.0),
        };
        let spot = |id, x: f32| {
            Object::new(
                id,
                ObjectGeometry::Spotlight(SpotlightData {
                    hole: Rect::from_xywh(x, 50.0, 80.0, 100.0),
                }),
                [0, 0, 0],
                1.0,
            )
        };
        let alpha = |pm: &Pixmap, x: u32, y: u32| pm.data()[((y * 400 + x) * 4 + 3) as usize];

        // Reference: one spotlight dims the outside once.
        let mut single_pm = Pixmap::new(400, 200).unwrap();
        render_scene(&mut single_pm, &[spot(1, 40.0)], &ctx);
        let dim = alpha(&single_pm, 380, 20);
        assert!(dim > 100, "dim alpha {dim}");

        // Two non-overlapping spotlights: both holes stay open and the area
        // outside is dimmed once (not stacked twice).
        let mut pm = Pixmap::new(400, 200).unwrap();
        render_scene(&mut pm, &[spot(1, 40.0), spot(2, 240.0)], &ctx);
        assert_eq!(alpha(&pm, 80, 100), 0, "first spotlight hole stays open");
        assert_eq!(alpha(&pm, 280, 100), 0, "second spotlight hole stays open");
        assert_eq!(alpha(&pm, 180, 20), dim, "gap is dimmed exactly once");
        assert_eq!(alpha(&pm, 380, 20), dim, "outside is dimmed exactly once");

        // Two overlapping spotlights: the union of the holes is open and the
        // surrounding area is still dimmed once.
        let mut pm2 = Pixmap::new(400, 200).unwrap();
        render_scene(&mut pm2, &[spot(1, 100.0), spot(2, 140.0)], &ctx);
        assert_eq!(alpha(&pm2, 120, 100), 0, "hole 1 only");
        assert_eq!(alpha(&pm2, 160, 100), 0, "overlap of both holes");
        assert_eq!(alpha(&pm2, 200, 100), 0, "hole 2 only");
        assert_eq!(
            alpha(&pm2, 20, 100),
            dim,
            "outside overlapping holes dimmed once"
        );
        assert_eq!(alpha(&pm2, 380, 100), dim);
    }

    #[test]
    fn preview_spotlight_is_composited_below_annotations() {
        let fonts = FontStore::new();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::identity(),
            scale: 1.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 300.0, 200.0),
        };
        let rect = Object::new(
            1,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Rectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(100.0, 50.0, 100.0, 100.0)),
                width: 0.0,
                fill: Some([255, 0, 0]),
                corner_radius: 0.0,
            }),
            [255, 0, 0],
            1.0,
        );
        let preview_spot = Object::new(
            0,
            ObjectGeometry::Spotlight(SpotlightData {
                hole: Rect::from_xywh(80.0, 40.0, 140.0, 120.0),
            }),
            [0, 0, 0],
            1.0,
        );
        let committed_spot = Object::new(
            2,
            ObjectGeometry::Spotlight(SpotlightData {
                hole: Rect::from_xywh(10.0, 10.0, 40.0, 40.0),
            }),
            [0, 0, 0],
            1.0,
        );
        let px = |pm: &Pixmap, x: u32, y: u32| {
            let i = ((y * 300 + x) * 4) as usize;
            [
                pm.data()[i],
                pm.data()[i + 1],
                pm.data()[i + 2],
                pm.data()[i + 3],
            ]
        };

        let mut pm = Pixmap::new(300, 200).unwrap();
        render_scene_with_preview(
            &mut pm,
            std::slice::from_ref(&rect),
            Some(&preview_spot),
            &ctx,
        );
        let ink = px(&pm, 150, 100);
        assert!(
            ink[0] > 240 && ink[3] > 240,
            "annotation inside the preview spotlight hole must keep full ink: {ink:?}"
        );
        assert_eq!(
            px(&pm, 90, 100)[3],
            0,
            "empty background inside the preview hole stays clear"
        );
        assert!(
            px(&pm, 10, 10)[3] > 100,
            "outside the preview hole is dimmed"
        );

        // With a committed spotlight present, both holes stay open while the
        // preview is dragged.
        let mut pm2 = Pixmap::new(300, 200).unwrap();
        render_scene_with_preview(&mut pm2, &[committed_spot, rect], Some(&preview_spot), &ctx);
        assert_eq!(px(&pm2, 30, 30)[3], 0, "committed hole stays open");
        assert_eq!(px(&pm2, 90, 100)[3], 0, "preview hole stays open");
        assert!(px(&pm2, 150, 100)[0] > 240, "annotation remains visible");
        assert!(px(&pm2, 260, 180)[3] > 100, "unlit background dimmed once");
    }

    #[test]
    fn wrap_text_breaks_cjk_and_long_words_without_clipping() {
        let fonts = FontStore::new();
        let cjk = "日本語のテキストはスペースなしで長く続いています";
        let lines = wrap_text(&fonts, cjk, "Segoe UI", 20.0, false, 120.0);
        assert!(
            lines.len() > 2,
            "CJK text must wrap between characters: {lines:?}"
        );
        for l in &lines {
            let w = fonts.line_width(l, "Segoe UI", 20.0, false);
            assert!(w <= 120.0 + 20.5, "line wider than limit: {w} `{l}`");
        }
        assert_eq!(lines.concat(), cjk, "no characters are dropped");

        let long_word = "https://example.com/".to_string() + &"a".repeat(120);
        let wrapped = wrap_text(&fonts, &long_word, "Segoe UI", 18.0, false, 140.0);
        assert!(wrapped.len() > 2, "long word must break: {wrapped:?}");
        assert_eq!(
            wrapped.concat(),
            long_word,
            "emergency breaks must not drop characters"
        );
        for l in &wrapped {
            let w = fonts.line_width(l, "Segoe UI", 18.0, false);
            assert!(w <= 140.0 + 18.5, "long-word line too wide: {w}");
        }

        let words = wrap_text(
            &fonts,
            "alpha beta gamma delta",
            "Segoe UI",
            20.0,
            false,
            120.0,
        );
        assert!(words.len() >= 2);
        assert!(words
            .iter()
            .all(|l| !l.starts_with(' ') && !l.ends_with(' ')));
        assert_eq!(words.join(" "), "alpha beta gamma delta");

        // Closing punctuation never starts a line; opening punctuation never ends one.
        let punct = "これは「テスト」です。次の文も続きます。";
        let plines = wrap_text(&fonts, punct, "Segoe UI", 20.0, false, 100.0);
        assert_eq!(plines.concat(), punct);
        for l in &plines {
            assert!(
                !l.starts_with('。') && !l.starts_with('」') && !l.starts_with('、'),
                "line starts with closing punctuation: {l}"
            );
            assert!(
                !l.ends_with('「') && !l.ends_with('（'),
                "line ends with opening punctuation: {l}"
            );
        }
    }

    #[test]
    fn text_above_the_old_600px_glyph_cap_matches_its_geometry() {
        // Size 40 canvas px at 24× → 960 px font (> the old 600 px glyph clamp).
        // The layer is rendered at a compensated internal resolution, so the
        // glyphs must fill the same box the canvas-space layout/bounds describe.
        let fonts = FontStore::new();
        // Height covers the full Segoe UI line box (≈ 1.33 em = 1280 px at 960 px).
        let (pw, ph) = (900u32, 1420u32);
        let mut pm = Pixmap::new(pw, ph).unwrap();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::from_scale(24.0, 24.0),
            scale: 24.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, pw as f32 / 24.0, ph as f32 / 24.0),
        };
        let obj = Object::new(
            1,
            ObjectGeometry::Text(TextData {
                position: Point::new(5.0, 5.0),
                text: "H".into(),
                font_family: "Segoe UI".into(),
                size: 40.0,
                bold: false,
                align: TextAlign::Left,
                stretch_x: 1.0,
                layout_size: [30.0, 50.0],
            }),
            [255, 255, 255],
            1.0,
        );
        render_scene(&mut pm, &[obj], &ctx);
        let mut min_y = ph;
        let mut max_y = 0u32;
        let mut min_x = pw;
        let mut max_x = 0u32;
        for y in 0..ph {
            for x in 0..pw {
                if pm.data()[((y * pw + x) * 4 + 3) as usize] > 40 {
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        assert!(max_y > min_y, "text must render visible pixels");
        let ink_h = max_y - min_y + 1;
        let ink_w = max_x - min_x + 1;
        // Cap height of a 960 px Segoe UI "H" is ≈ 0.70 em ≈ 670 px. The old
        // 600 px glyph clamp produced only ≈ 420 px and shrank with zoom.
        assert!(
            ink_h > 600 && ink_h < 820,
            "glyph height must follow the 960 px output size: {ink_h}"
        );
        assert!(
            ink_w > 450 && ink_w < 800,
            "glyph width must follow the 960 px output size: {ink_w}"
        );
        // Left edge matches position (5,5) × 24 = (120,120) up to side bearing.
        assert!(
            (118..220).contains(&min_x),
            "glyph left edge near position: {min_x}"
        );
        // The baseline sits at (position.y + ascent) × 24; the cap top is one
        // cap height above it (layout ascent at 40 px is ≈ 43 px → baseline ≈ 1152).
        let layout = fonts.layout("H", "Segoe UI", 40.0, false, TextAlign::Left);
        let baseline_out = (5.0 + layout.ascent) * 24.0;
        assert!(
            min_y >= 400 && (min_y as f32) < baseline_out - 600.0,
            "glyph cap top near the layout baseline {baseline_out}: {min_y}"
        );
        assert!(
            (max_y as f32) > baseline_out && (max_y as f32) < baseline_out + 30.0,
            "glyph baseline near the layout baseline {baseline_out}: {max_y}"
        );
    }

    #[test]
    fn long_text_lines_are_tiled_beyond_the_old_8192_px_limit() {
        let fonts = FontStore::new();
        let text = "W".repeat(240);
        let obj = Object::new(
            1,
            ObjectGeometry::Text(TextData {
                position: Point::new(10.0, 10.0),
                text,
                font_family: "Segoe UI".into(),
                size: 28.0,
                bold: false,
                align: TextAlign::Left,
                stretch_x: 1.0,
                layout_size: [3000.0, 40.0],
            }),
            [255, 255, 255],
            1.0,
        );
        let (pw, ph) = (11000u32, 200u32);
        let mut pm = Pixmap::new(pw, ph).unwrap();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::from_scale(4.0, 4.0),
            scale: 4.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 2750.0, 50.0),
        };
        render_scene(&mut pm, &[obj], &ctx);
        let lit_tail = pm
            .data()
            .chunks_exact(4)
            .enumerate()
            .filter(|(i, p)| (*i as u32 % pw) >= 8500 && p[3] > 40)
            .count();
        assert!(
            lit_tail > 100,
            "a 4× export of a long line must still paint past 8192 px: {lit_tail}"
        );
    }

    #[test]
    fn sticky_notes_larger_than_the_old_6000_px_limit_still_render() {
        let fonts = FontStore::new();
        let sticky = Object::new(
            1,
            ObjectGeometry::Sticky(StickyData {
                rect: Rect::from_xywh(10.0, 10.0, 1900.0, 60.0),
                text: "Sticky note text".into(),
                text_size: 16.0,
            }),
            [255, 214, 10],
            1.0,
        );
        let (pw, ph) = (8000u32, 300u32);
        let mut pm = Pixmap::new(pw, ph).unwrap();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::from_scale(4.0, 4.0),
            scale: 4.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 2000.0, 75.0),
        };
        render_scene(&mut pm, &[sticky], &ctx);
        let alpha = |x: u32, y: u32| pm.data()[((y * pw + x) * 4 + 3) as usize];
        assert!(alpha(100, 200) > 200, "note body near the left edge");
        assert!(
            alpha(7300, 200) > 200,
            "note body past the old 6000 px layer cap must still render"
        );
        assert_eq!(alpha(7950, 290), 0, "outside the note stays clear");
    }

    #[test]
    fn selection_ui_draws_handles_and_marquee() {
        let fonts = FontStore::new();
        let ctx = RenderCtx {
            fonts: &fonts,
            transform: Transform::identity(),
            scale: 1.0,
            visible_canvas: Rect::from_xywh(0.0, 0.0, 200.0, 200.0),
        };
        let ui = SelectionVisual {
            outline: Some([
                Point::new(40.0, 40.0),
                Point::new(120.0, 40.0),
                Point::new(120.0, 100.0),
                Point::new(40.0, 100.0),
            ]),
            handles: vec![
                (Handle::TopLeft, Point::new(40.0, 40.0)),
                (Handle::BottomRight, Point::new(120.0, 100.0)),
            ],
            rotate_anchor: Some(Point::new(80.0, 40.0)),
            rotate_handle: Some(Point::new(80.0, 14.0)),
            marquee: Some(Rect::from_xywh(150.0, 120.0, 30.0, 40.0)),
            vertices: vec![VertexVisual {
                position: Point::new(80.0, 70.0),
                active: false,
            }],
            ..Default::default()
        };
        let mut pm = Pixmap::new(200, 200).unwrap();
        render_selection_ui(&mut pm, &ctx, &ui, [10, 132, 255]);
        let data = pm.data();
        let nonzero = data.chunks(4).filter(|p| p[3] > 0).count();
        assert!(
            nonzero > 40,
            "selection UI should paint outline/handles ({nonzero})"
        );
        // Handle centre should be opaque white-ish.
        let idx = ((40 * 200 + 40) * 4) as usize;
        assert!(data[idx + 3] > 200);
        // Freeform vertex handle centre is painted too.
        let vidx = ((70 * 200 + 80) * 4) as usize;
        assert!(data[vidx + 3] > 200);
    }
}

#[cfg(test)]
mod perf_cache_tests {
    use super::*;
    use crate::drawing::objects::StrokePoint;

    #[test]
    fn incremental_preview_smooth_path_matches_full_build_every_step() {
        reset_preview_path_cache();
        let pts: Vec<StrokePoint> = (0..220)
            .map(|i| {
                let t = i as f32 / 219.0;
                StrokePoint::new(
                    t * 600.0,
                    150.0 + (t * 18.0).sin() * 90.0 + if i % 2 == 0 { 0.4 } else { -0.3 },
                    0.5 + 0.5 * t,
                )
            })
            .collect();
        for len in 3..=pts.len() {
            let step = &pts[..len];
            let incremental = preview_smooth_path(step).expect("incremental path");
            let full = build_smooth_path(step).expect("full path");
            assert_eq!(incremental.verbs(), full.verbs(), "verbs at len {len}");
            assert_eq!(incremental.points(), full.points(), "points at len {len}");
        }
        reset_preview_path_cache();
    }

    #[test]
    fn path_cache_is_weighted_lru_and_trim_releases_everything() {
        trim_path_caches();
        set_path_cache_budgets(4_000, 4_000, 4_000, 4_000);
        for i in 0..40 {
            let pts: Vec<StrokePoint> = (0..40)
                .map(|k| {
                    StrokePoint::new(
                        i as f32 * 3.0 + k as f32,
                        (k as f32 * 0.4).sin() * 20.0,
                        0.7,
                    )
                })
                .collect();
            let _ = cached_smooth_path(&pts);
            let _ = cached_ribbon_path(&pts, 6.0 + i as f32 * 0.1, i % 2 == 0);
            let _ = cached_pencil_grain(&pts, 2.0, i as u32, 3.0);
            let shape = ShapeData {
                kind: ShapeKind::Polygon,
                geometry: ShapeGeometry::Polygon {
                    center: Point::new(100.0 + i as f32, 100.0),
                    radius: 40.0 + i as f32,
                    sides: 5 + (i % 4) as u32,
                    angle_deg: i as f32 * 2.0,
                },
                width: 2.0,
                fill: None,
                corner_radius: 0.0,
            };
            let _ = cached_shape_path(&shape);
        }
        let stats = path_cache_stats();
        for (label, s) in [
            ("smooth", stats.smooth),
            ("ribbon", stats.ribbon),
            ("shape", stats.shape),
            ("grain", stats.grain),
        ] {
            assert!(s.entries > 0, "{label} cache should retain hot entries");
            assert!(s.entries < 40, "{label} cache must evict entries: {s:?}");
            assert!(s.bytes <= 4_000, "{label} cache exceeded budget: {s:?}");
        }
        // Separate budgets: clearing/trimming drops all kinds.
        trim_path_caches();
        assert_eq!(path_cache_stats().total_bytes(), 0);
    }
}
