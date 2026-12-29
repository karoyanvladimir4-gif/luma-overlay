//! Session persistence: named `.luma` files, crash-recovery autosave and the
//! pure data model shared with the drawing engine.
//!
//! A session is a self-contained JSON document with both canvases (desktop and
//! floating panel), their objects, view transforms and ID counters. It is
//! human-readable, versioned and independent from `settings.json`.

use crate::config::storage::write_atomic;
use crate::drawing::engine::CanvasKind;
use crate::drawing::limits::{
    MAX_CANVAS_IMAGE_BYTES, MAX_CANVAS_OBJECTS, MAX_CANVAS_POINTS, MAX_CANVAS_TEXT_BYTES,
    MAX_FONT_FAMILY_LEN, MAX_MARKER_COUNTER, MAX_OBJECT_ID, MAX_SESSION_ZOOM, MAX_STROKE_POINTS,
    MAX_TEXT_BYTES as MAX_TEXT_OBJECT_BYTES, MIN_SESSION_ZOOM,
};
use crate::drawing::objects::Object;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

pub const SESSION_FORMAT: &str = "luma-session";
pub const SESSION_FORMAT_VERSION: u32 = 1;
pub const SESSION_EXTENSION: &str = "luma";
pub const AUTOSAVE_FILE: &str = "autosave.luma";
/// Maximum accepted size of a single `.luma` file (local files only, guards against
/// accidental or malicious memory exhaustion when listing/loading sessions).
/// Saving enforces the same limit before anything is written.
pub const MAX_SESSION_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum number of objects per canvas accepted from a session file. Matches
/// the interactive budget enforced by the drawing engine.
pub const MAX_SESSION_OBJECTS: usize = MAX_CANVAS_OBJECTS;
/// Maximum UTF-8 byte length of a single text/sticky label.
pub const MAX_TEXT_BYTES: usize = MAX_TEXT_OBJECT_BYTES;
/// Sanity bound for finite coordinates/radii loaded from a session file.
pub const MAX_COORD_ABS: f32 = 10_000_000.0;
/// Range for text/sticky font sizes in canvas pixels.
pub const MIN_TEXT_SIZE: f32 = 1.0;
pub const MAX_TEXT_SIZE: f32 = 2000.0;
/// Range for the horizontal text stretch factor.
pub const MIN_TEXT_STRETCH: f32 = 0.1;
pub const MAX_TEXT_STRETCH: f32 = 8.0;
/// Upper bound for rounded-corner radii and stroke widths stored in sessions.
pub const MAX_SHAPE_CORNER_RADIUS: f32 = 4000.0;
pub const MAX_SHAPE_WIDTH: f32 = 400.0;
pub const MIN_STROKE_WIDTH: f32 = 0.1;
pub const MAX_MARKER_RADIUS: f32 = 1000.0;
pub const MAX_MARKER_LABEL_BYTES: usize = 64;
/// Distinct font families allowed in one session (guards the font cache).
pub const MAX_SESSION_FONT_FAMILIES: usize = 64;
/// Autosave files are only written when the scene changed.
const MAX_LISTED: usize = 40;

fn one() -> f32 {
    1.0
}

fn default_canvas() -> CanvasKind {
    CanvasKind::Desktop
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionCanvas {
    #[serde(default)]
    pub objects: Vec<Object>,
    #[serde(default)]
    pub next_id: u64,
    #[serde(default = "default_marker")]
    pub next_marker: u32,
    #[serde(default = "one")]
    pub zoom: f32,
    #[serde(default)]
    pub offset_x: f32,
    #[serde(default)]
    pub offset_y: f32,
}

fn default_marker() -> u32 {
    1
}

impl Default for SessionCanvas {
    fn default() -> Self {
        Self {
            objects: Vec::new(),
            next_id: 1,
            next_marker: 1,
            zoom: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionData {
    pub format: String,
    pub format_version: u32,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub saved_at_unix_ms: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_canvas")]
    pub active_canvas: CanvasKind,
    #[serde(default)]
    pub desktop: SessionCanvas,
    #[serde(default)]
    pub panel: SessionCanvas,
    /// Runtime-only flag: `false` while the autosave belongs to a running or
    /// crashed process, `true` after a clean shutdown.
    #[serde(default)]
    pub clean: bool,
}

impl SessionData {
    pub fn new(name: &str, saved_at_unix_ms: u64) -> Self {
        Self {
            format: SESSION_FORMAT.into(),
            format_version: SESSION_FORMAT_VERSION,
            app_version: env!("CARGO_PKG_VERSION").into(),
            saved_at_unix_ms,
            name: name.into(),
            active_canvas: CanvasKind::Desktop,
            desktop: SessionCanvas::default(),
            panel: SessionCanvas::default(),
            clean: false,
        }
    }

    pub fn object_count(&self) -> usize {
        self.desktop.objects.len() + self.panel.objects.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// Absolute path of the `.luma` file.
    pub path: String,
    pub file_name: String,
    pub name: String,
    pub saved_at_unix_ms: u64,
    pub desktop_objects: usize,
    pub panel_objects: usize,
    pub bytes: u64,
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Format a Unix timestamp (ms) as UTC `YYYYMMDD-HHMMSS` without external crates.
pub fn format_timestamp(unix_ms: u64) -> String {
    let secs = (unix_ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

/// Howard Hinnant's days-from-civil inverse: days since 1970-01-01 → (y, m, d).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn finite_coord(x: f32) -> bool {
    x.is_finite() && x.abs() <= MAX_COORD_ABS
}

fn valid_rect(r: &crate::drawing::geometry::Rect) -> bool {
    finite_coord(r.x)
        && finite_coord(r.y)
        && r.w.is_finite()
        && r.h.is_finite()
        && (0.0..=MAX_COORD_ABS).contains(&r.w)
        && (0.0..=MAX_COORD_ABS).contains(&r.h)
}

fn valid_text_size(size: f32) -> bool {
    (MIN_TEXT_SIZE..=MAX_TEXT_SIZE).contains(&size)
}

fn valid_font_family(family: &str) -> bool {
    family.len() <= MAX_FONT_FAMILY_LEN && !family.chars().any(|c| c.is_control())
}

fn canvas_limits_error(label: &str, what: &str, count: usize, limit: usize) -> String {
    format!("The {label} canvas contains too many {what} ({count}; limit {limit})")
}

fn validate_canvas(
    label: &str,
    canvas: &SessionCanvas,
    families: &mut HashSet<String>,
) -> Result<(), String> {
    use crate::drawing::objects::{ObjectGeometry, ShapeGeometry};
    if canvas.objects.len() > MAX_SESSION_OBJECTS {
        return Err(canvas_limits_error(
            label,
            "objects",
            canvas.objects.len(),
            MAX_SESSION_OBJECTS,
        ));
    }
    if !canvas.zoom.is_finite() || !(MIN_SESSION_ZOOM..=MAX_SESSION_ZOOM).contains(&canvas.zoom) {
        return Err("Session contains an invalid zoom value".into());
    }
    if !finite_coord(canvas.offset_x) || !finite_coord(canvas.offset_y) {
        return Err(format!(
            "The {label} canvas has an invalid view offset (must be finite and within ±{MAX_COORD_ABS})"
        ));
    }
    // `next_id == 0` means "unspecified" in hand-written sessions; the engine
    // recomputes it from the loaded objects on import.
    if canvas.next_id > MAX_OBJECT_ID.saturating_add(1) {
        return Err(format!(
            "The {label} canvas has an invalid next object id ({})",
            canvas.next_id
        ));
    }
    if canvas.next_marker == 0 || canvas.next_marker > MAX_MARKER_COUNTER {
        return Err(format!(
            "The {label} canvas has an invalid marker counter ({})",
            canvas.next_marker
        ));
    }
    let mut ids: HashSet<u64> = HashSet::with_capacity(canvas.objects.len());
    let mut total_points = 0usize;
    let mut total_text = 0usize;
    let mut total_images = 0usize;
    for o in &canvas.objects {
        let invalid = || {
            format!(
                "Session contains an invalid object (#{}) in the {label} canvas",
                o.id
            )
        };
        // IDs: positive, JS-safe range, unique within the canvas.
        if o.id == 0 || o.id > MAX_OBJECT_ID || !ids.insert(o.id) {
            return Err(invalid());
        }
        if !o.rotation.is_finite() || o.rotation.abs() > 3600.0 {
            return Err(invalid());
        }
        if !(0.02..=1.0).contains(&o.opacity) {
            return Err(invalid());
        }
        match &o.geometry {
            ObjectGeometry::Stroke(s) => {
                if s.points.len() > MAX_STROKE_POINTS
                    || !(MIN_STROKE_WIDTH..=MAX_SHAPE_WIDTH).contains(&s.width)
                {
                    return Err(invalid());
                }
                total_points = total_points.saturating_add(s.points.len());
                let ok = s.points.iter().all(|p| {
                    finite_coord(p.x)
                        && finite_coord(p.y)
                        && p.pressure.is_finite()
                        && (0.0..=4.0).contains(&p.pressure)
                });
                if !ok {
                    return Err(invalid());
                }
            }
            ObjectGeometry::Shape(sh) => {
                if !(0.0..=MAX_SHAPE_WIDTH).contains(&sh.width)
                    || !(0.0..=MAX_SHAPE_CORNER_RADIUS).contains(&sh.corner_radius)
                {
                    return Err(invalid());
                }
                let geom_ok = match &sh.geometry {
                    ShapeGeometry::Line { start, end } => {
                        finite_coord(start.x)
                            && finite_coord(start.y)
                            && finite_coord(end.x)
                            && finite_coord(end.y)
                    }
                    ShapeGeometry::Rect(r)
                    | ShapeGeometry::Ellipse(r)
                    | ShapeGeometry::Triangle(r) => valid_rect(r),
                    ShapeGeometry::Circle { center, radius } => {
                        finite_coord(center.x)
                            && finite_coord(center.y)
                            && radius.is_finite()
                            && *radius > 0.0
                            && *radius <= MAX_COORD_ABS
                    }
                    ShapeGeometry::Polygon {
                        center,
                        radius,
                        sides,
                        angle_deg,
                    } => {
                        finite_coord(center.x)
                            && finite_coord(center.y)
                            && radius.is_finite()
                            && *radius > 0.0
                            && *radius <= MAX_COORD_ABS
                            && (3..=24).contains(sides)
                            && angle_deg.is_finite()
                            && angle_deg.abs() <= 36_000.0
                    }
                    ShapeGeometry::Freeform(pts) => {
                        if pts.len() < 3 || pts.len() > MAX_STROKE_POINTS {
                            return Err(invalid());
                        }
                        total_points = total_points.saturating_add(pts.len());
                        pts.iter().all(|p| finite_coord(p.x) && finite_coord(p.y))
                    }
                };
                if !geom_ok {
                    return Err(invalid());
                }
            }
            ObjectGeometry::Text(t) => {
                let ok = finite_coord(t.position.x)
                    && finite_coord(t.position.y)
                    && t.text.len() <= MAX_TEXT_BYTES
                    && valid_font_family(&t.font_family)
                    && valid_text_size(t.size)
                    && t.stretch_x.is_finite()
                    && (MIN_TEXT_STRETCH..=MAX_TEXT_STRETCH).contains(&t.stretch_x)
                    && t.layout_size[0].is_finite()
                    && t.layout_size[1].is_finite()
                    && t.layout_size[0] > 0.0
                    && t.layout_size[1] > 0.0
                    && t.layout_size[0] <= MAX_COORD_ABS
                    && t.layout_size[1] <= MAX_COORD_ABS;
                if !ok {
                    return Err(invalid());
                }
                total_text = total_text.saturating_add(t.text.len());
                if !t.font_family.is_empty() {
                    families.insert(t.font_family.clone());
                }
            }
            ObjectGeometry::Sticky(s) => {
                let ok = valid_rect(&s.rect)
                    && s.text.len() <= MAX_TEXT_BYTES
                    && valid_text_size(s.text_size);
                if !ok {
                    return Err(invalid());
                }
                total_text = total_text.saturating_add(s.text.len());
            }
            ObjectGeometry::Marker(m) => {
                let ok = finite_coord(m.center.x)
                    && finite_coord(m.center.y)
                    && m.radius.is_finite()
                    && (1.0..=MAX_MARKER_RADIUS).contains(&m.radius)
                    && m.label.len() <= MAX_MARKER_LABEL_BYTES
                    && !m.label.chars().any(|c| c.is_control());
                if !ok {
                    return Err(invalid());
                }
            }
            ObjectGeometry::Spotlight(s) => {
                if !valid_rect(&s.hole) {
                    return Err(invalid());
                }
            }
            ObjectGeometry::Ruler(r) => {
                let ok = finite_coord(r.start.x)
                    && finite_coord(r.start.y)
                    && finite_coord(r.end.x)
                    && finite_coord(r.end.y);
                if !ok {
                    return Err(invalid());
                }
            }
            ObjectGeometry::Image(img) => {
                if !valid_rect(&img.rect)
                    || crate::drawing::images::validate_payload(&img.data, img.width, img.height)
                        .is_err()
                {
                    return Err(invalid());
                }
                total_images = total_images.saturating_add(img.data.len());
            }
        }
    }
    if total_images > MAX_CANVAS_IMAGE_BYTES {
        return Err(canvas_limits_error(
            label,
            "image bytes",
            total_images,
            MAX_CANVAS_IMAGE_BYTES,
        ));
    }
    if total_points > MAX_CANVAS_POINTS {
        return Err(canvas_limits_error(
            label,
            "stroke points",
            total_points,
            MAX_CANVAS_POINTS,
        ));
    }
    if total_text > MAX_CANVAS_TEXT_BYTES {
        return Err(canvas_limits_error(
            label,
            "text bytes",
            total_text,
            MAX_CANVAS_TEXT_BYTES,
        ));
    }
    Ok(())
}

/// Validate the complete session schema: header, canvas counters, zoom/offset
/// and every field of every object (finite ranges, unique IDs, per-canvas
/// object/point/text budgets and the number of distinct font families).
pub fn validate_session(data: &SessionData) -> Result<(), String> {
    if data.format != SESSION_FORMAT {
        return Err(format!("Not a Luma session (format \"{}\")", data.format));
    }
    if data.format_version == 0 {
        return Err("This session has no format version".into());
    }
    if data.format_version > SESSION_FORMAT_VERSION {
        return Err(format!(
            "This session was saved by a newer Luma version (format {}; supported {})",
            data.format_version, SESSION_FORMAT_VERSION
        ));
    }
    let mut families: HashSet<String> = HashSet::new();
    for (label, canvas) in [("desktop", &data.desktop), ("panel", &data.panel)] {
        validate_canvas(label, canvas, &mut families)?;
    }
    if families.len() > MAX_SESSION_FONT_FAMILIES {
        return Err(format!(
            "Session uses too many distinct font families ({}; limit {MAX_SESSION_FONT_FAMILIES})",
            families.len()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Save-side sanitising (mirror of the validation rules)
// ---------------------------------------------------------------------------

fn clamp_coord(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-MAX_COORD_ABS, MAX_COORD_ABS)
    } else {
        0.0
    }
}

fn clamp_range(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

fn clamp_rect(r: &mut crate::drawing::geometry::Rect) {
    r.x = clamp_coord(r.x);
    r.y = clamp_coord(r.y);
    r.w = clamp_range(r.w, 0.0, MAX_COORD_ABS, 0.0);
    r.h = clamp_range(r.h, 0.0, MAX_COORD_ABS, 0.0);
}

fn truncate_utf8(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

fn sanitize_canvas_for_save(c: &mut SessionCanvas) {
    use crate::drawing::objects::{ObjectGeometry, ShapeGeometry};
    c.zoom = clamp_range(c.zoom, MIN_SESSION_ZOOM, MAX_SESSION_ZOOM, 1.0);
    c.offset_x = clamp_coord(c.offset_x);
    c.offset_y = clamp_coord(c.offset_y);

    let mut seen: HashSet<u64> = HashSet::with_capacity(c.objects.len());
    let mut points_left = MAX_CANVAS_POINTS;
    let mut text_left = MAX_CANVAS_TEXT_BYTES;
    let mut image_left = MAX_CANVAS_IMAGE_BYTES;
    let mut kept = 0usize;
    c.objects.retain_mut(|o| {
        if kept >= MAX_SESSION_OBJECTS || o.id == 0 || o.id > MAX_OBJECT_ID || !seen.insert(o.id) {
            return false;
        }
        o.rotation = clamp_range(o.rotation, -360.0, 360.0, 0.0);
        o.opacity = clamp_range(o.opacity, 0.02, 1.0, 1.0);
        match &mut o.geometry {
            ObjectGeometry::Stroke(s) => {
                s.width = clamp_range(s.width, MIN_STROKE_WIDTH, MAX_SHAPE_WIDTH, 4.0);
                s.points.truncate(points_left.min(MAX_STROKE_POINTS));
                if s.points.is_empty() {
                    return false;
                }
                for p in &mut s.points {
                    p.x = clamp_coord(p.x);
                    p.y = clamp_coord(p.y);
                    p.pressure = clamp_range(p.pressure, 0.0, 4.0, 1.0);
                }
                points_left -= s.points.len();
            }
            ObjectGeometry::Shape(sh) => {
                sh.width = clamp_range(sh.width, 0.0, MAX_SHAPE_WIDTH, 0.0);
                sh.corner_radius = clamp_range(sh.corner_radius, 0.0, MAX_SHAPE_CORNER_RADIUS, 0.0);
                match &mut sh.geometry {
                    ShapeGeometry::Line { start, end } => {
                        start.x = clamp_coord(start.x);
                        start.y = clamp_coord(start.y);
                        end.x = clamp_coord(end.x);
                        end.y = clamp_coord(end.y);
                    }
                    ShapeGeometry::Rect(r)
                    | ShapeGeometry::Ellipse(r)
                    | ShapeGeometry::Triangle(r) => clamp_rect(r),
                    ShapeGeometry::Circle { center, radius } => {
                        center.x = clamp_coord(center.x);
                        center.y = clamp_coord(center.y);
                        *radius = clamp_range(*radius, 0.5, MAX_COORD_ABS, 1.0);
                    }
                    ShapeGeometry::Polygon {
                        center,
                        radius,
                        sides,
                        angle_deg,
                    } => {
                        center.x = clamp_coord(center.x);
                        center.y = clamp_coord(center.y);
                        *radius = clamp_range(*radius, 0.5, MAX_COORD_ABS, 1.0);
                        *sides = (*sides).clamp(3, 24);
                        *angle_deg = clamp_range(*angle_deg, -36_000.0, 36_000.0, -90.0);
                    }
                    ShapeGeometry::Freeform(pts) => {
                        pts.truncate(points_left.min(MAX_STROKE_POINTS));
                        if pts.len() < 3 {
                            return false;
                        }
                        for p in pts.iter_mut() {
                            p.x = clamp_coord(p.x);
                            p.y = clamp_coord(p.y);
                        }
                        points_left -= pts.len();
                    }
                }
            }
            ObjectGeometry::Text(t) => {
                t.position.x = clamp_coord(t.position.x);
                t.position.y = clamp_coord(t.position.y);
                t.font_family = crate::drawing::text::normalize_family(&t.font_family);
                t.size = clamp_range(t.size, MIN_TEXT_SIZE, MAX_TEXT_SIZE, 28.0);
                t.stretch_x = clamp_range(t.stretch_x, MIN_TEXT_STRETCH, MAX_TEXT_STRETCH, 1.0);
                t.layout_size[0] = clamp_range(t.layout_size[0], 0.1, MAX_COORD_ABS, 1.0);
                t.layout_size[1] = clamp_range(t.layout_size[1], 0.1, MAX_COORD_ABS, 1.0);
                if text_left == 0 {
                    return false;
                }
                truncate_utf8(&mut t.text, MAX_TEXT_BYTES.min(text_left));
                text_left -= t.text.len();
            }
            ObjectGeometry::Sticky(s) => {
                clamp_rect(&mut s.rect);
                s.text_size = clamp_range(s.text_size, MIN_TEXT_SIZE, MAX_TEXT_SIZE, 16.0);
                if text_left == 0 && !s.text.is_empty() {
                    return false;
                }
                truncate_utf8(&mut s.text, MAX_TEXT_BYTES.min(text_left));
                text_left -= s.text.len();
            }
            ObjectGeometry::Marker(m) => {
                m.center.x = clamp_coord(m.center.x);
                m.center.y = clamp_coord(m.center.y);
                m.radius = clamp_range(m.radius, 1.0, MAX_MARKER_RADIUS, 16.0);
                m.label.retain(|c| !c.is_control());
                truncate_utf8(&mut m.label, MAX_MARKER_LABEL_BYTES);
            }
            ObjectGeometry::Spotlight(s) => {
                clamp_rect(&mut s.hole);
            }
            ObjectGeometry::Ruler(r) => {
                r.start.x = clamp_coord(r.start.x);
                r.start.y = clamp_coord(r.start.y);
                r.end.x = clamp_coord(r.end.x);
                r.end.y = clamp_coord(r.end.y);
            }
            ObjectGeometry::Image(img) => {
                // Images cannot be repaired losslessly: drop objects whose
                // payload or metadata are invalid or exceed the canvas budget.
                if crate::drawing::images::validate_payload(&img.data, img.width, img.height)
                    .is_err()
                {
                    return false;
                }
                clamp_rect(&mut img.rect);
                img.rect.w = img.rect.w.max(8.0);
                img.rect.h = img.rect.h.max(8.0);
                if img.data.len() > image_left {
                    return false;
                }
                image_left -= img.data.len();
            }
        }
        kept += 1;
        true
    });

    let max_id = c.objects.iter().map(|o| o.id).max().unwrap_or(0);
    c.next_id = c
        .next_id
        .max(max_id.saturating_add(1))
        .clamp(1, MAX_OBJECT_ID.saturating_add(1));
    c.next_marker = c.next_marker.clamp(1, MAX_MARKER_COUNTER);
}

/// Clamp a session snapshot so it always satisfies [`validate_session`]. The
/// engine calls this from `export_session`, guaranteeing that every session
/// the application writes can be loaded again by its own validator. Normal
/// in-range scenes are left untouched.
pub fn sanitize_session_for_save(data: &mut SessionData) {
    use crate::drawing::objects::ObjectGeometry;
    data.format = SESSION_FORMAT.into();
    data.format_version = data.format_version.clamp(1, SESSION_FORMAT_VERSION);
    sanitize_canvas_for_save(&mut data.desktop);
    sanitize_canvas_for_save(&mut data.panel);

    // Keep the distinct font-family count bounded (matters only for
    // hand-constructed data; the engine uses a single configured family).
    let mut families: Vec<String> = Vec::new();
    for canvas in [&data.desktop, &data.panel] {
        for o in &canvas.objects {
            if let ObjectGeometry::Text(t) = &o.geometry {
                if !families.contains(&t.font_family) {
                    families.push(t.font_family.clone());
                }
            }
        }
    }
    if families.len() > MAX_SESSION_FONT_FAMILIES {
        let allowed: HashSet<String> = families
            .into_iter()
            .take(MAX_SESSION_FONT_FAMILIES)
            .collect();
        for canvas in [&mut data.desktop, &mut data.panel] {
            for o in &mut canvas.objects {
                if let ObjectGeometry::Text(t) = &mut o.geometry {
                    if !allowed.contains(&t.font_family) {
                        t.font_family = "Segoe UI".into();
                    }
                }
            }
        }
    }
}

fn meta_for(path: &Path, data: &SessionData, bytes: u64) -> SessionMeta {
    SessionMeta {
        path: path.to_string_lossy().to_string(),
        file_name: path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        name: if data.name.trim().is_empty() {
            "Session".into()
        } else {
            data.name.clone()
        },
        saved_at_unix_ms: data.saved_at_unix_ms,
        desktop_objects: data.desktop.objects.len(),
        panel_objects: data.panel.objects.len(),
        bytes,
    }
}

/// File-system store rooted at a directory (`%APPDATA%\...\sessions` or
/// `<exe>/sessions` in portable mode).
#[derive(Clone, Debug)]
pub struct SessionStore {
    dir: PathBuf,
}

impl SessionStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn ensure_dir(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)
    }

    /// Resolve a user-supplied path, accepting only direct `.luma` children of
    /// the sessions directory. Rejects traversal, foreign directories that
    /// merely share a name, and symlinks that leave the sessions directory.
    pub fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        self.resolve_direct(path, false)
    }

    fn resolve_autosave(&self, path: &str) -> Result<PathBuf, String> {
        let p = PathBuf::from(path);
        if p.file_name().map(|n| n == AUTOSAVE_FILE) != Some(true) {
            return Err("Session path is outside the sessions folder".into());
        }
        self.resolve_direct(path, true)
    }

    fn resolve_direct(&self, path: &str, allow_autosave: bool) -> Result<PathBuf, String> {
        if path.trim().is_empty() {
            return Err("Session path is empty".into());
        }
        let p = PathBuf::from(path);
        let file_name = p
            .file_name()
            .ok_or_else(|| "Invalid session path".to_string())?;
        let is_autosave = file_name == AUTOSAVE_FILE;
        if is_autosave && !allow_autosave {
            return Err("The autosave file cannot be used as a named session".into());
        }
        if !is_autosave {
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if ext != SESSION_EXTENSION {
                return Err("Not a .luma session file".into());
            }
        }
        let parent = p
            .parent()
            .filter(|par| !par.as_os_str().is_empty())
            .ok_or_else(|| "Session path is outside the sessions folder".to_string())?;

        let outside = || "Session path is outside the sessions folder".to_string();
        let dir_canon = fs::canonicalize(&self.dir).ok();
        let dir_lex = lexical_absolute(&self.dir).ok_or_else(outside)?;
        let normalized = lexical_absolute(&p).ok_or_else(outside)?;

        // If the target exists, canonicalise it as well. This catches symlinks
        // or junction-like aliases that point outside the sessions folder.
        if let Ok(target_canon) = fs::canonicalize(&p) {
            let dc = dir_canon.as_ref().ok_or_else(outside)?;
            if target_canon.parent() != Some(dc.as_path()) {
                return Err(outside());
            }
            return Ok(normalized);
        }

        // Target does not (yet) exist: compare its parent against the sessions
        // directory, preferring canonical paths when both exist.
        let parent_canon = fs::canonicalize(parent).ok();
        let parent_lex = lexical_absolute(parent).ok_or_else(outside)?;
        let direct = match (dir_canon.as_ref(), parent_canon.as_ref()) {
            (Some(dc), Some(pc)) => dc == pc,
            _ => parent_lex == dir_lex,
        };
        if !direct {
            return Err(outside());
        }
        Ok(normalized)
    }

    /// Validate + serialise a session, refusing anything that the loader would
    /// reject (same object/point/text/zoom/coordinate limits and the file-size
    /// cap) before a single byte reaches the disk.
    fn serialize_checked(data: &SessionData) -> Result<Vec<u8>, String> {
        validate_session(data).map_err(|e| format!("Could not save the session: {e}"))?;
        let json = serde_json::to_vec_pretty(data)
            .map_err(|e| format!("Could not serialise the session: {e}"))?;
        if json.len() as u64 > MAX_SESSION_FILE_BYTES {
            return Err(format!(
                "Could not save the session: it is too large ({} bytes; limit {MAX_SESSION_FILE_BYTES})",
                json.len()
            ));
        }
        Ok(json)
    }

    /// Atomically replace `path` with an already validated/serialised session.
    fn replace_atomic(path: &Path, json: &[u8]) -> Result<u64, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create the sessions folder: {e}"))?;
        }
        write_atomic(path, json).map_err(|e| format!("Could not save the session: {e}"))?;
        Ok(json.len() as u64)
    }

    /// Exclusively create `path` and write the session into it. `AlreadyExists`
    /// is returned untouched so callers can reserve the next name; any other
    /// failure removes the partial file.
    fn write_new_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        let result = file.write_all(bytes).and_then(|_| file.sync_all());
        drop(file);
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }

    /// Save a named session. The file name is `session-YYYYMMDD-HHMMSS.luma`
    /// (UTC) with a numeric suffix when two saves land in the same second.
    /// Names are reserved with `create_new`, so concurrent saves never
    /// overwrite each other; when every candidate exists an error is returned.
    pub fn save_named(&self, data: &SessionData) -> Result<SessionMeta, String> {
        let json = Self::serialize_checked(data)?;
        self.ensure_dir()
            .map_err(|e| format!("Could not create the sessions folder: {e}"))?;
        let stamp = format_timestamp(if data.saved_at_unix_ms == 0 {
            now_unix_ms()
        } else {
            data.saved_at_unix_ms
        });
        for n in 1..=999u32 {
            let name = if n == 1 {
                format!("session-{stamp}.{SESSION_EXTENSION}")
            } else {
                format!("session-{stamp}-{n}.{SESSION_EXTENSION}")
            };
            let candidate = self.dir.join(name);
            match Self::write_new_file(&candidate, &json) {
                Ok(()) => {
                    info!(path = %candidate.display(), objects = data.object_count(), "Session saved");
                    return Ok(meta_for(&candidate, data, json.len() as u64));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Could not save the session: {e}")),
            }
        }
        Err("Too many sessions saved within the same second".into())
    }

    pub fn load(&self, path: &str) -> Result<SessionData, String> {
        let p = self
            .resolve(path)
            .or_else(|_| self.resolve_autosave(path))?;
        Self::read_file(&p)
    }

    /// Load a session and build its metadata directly from the loaded document
    /// (avoids re-listing and re-parsing every other session file).
    pub fn load_with_meta(&self, path: &str) -> Result<(SessionMeta, SessionData), String> {
        let p = self
            .resolve(path)
            .or_else(|_| self.resolve_autosave(path))?;
        let bytes = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        let data = Self::read_file(&p)?;
        Ok((meta_for(&p, &data, bytes), data))
    }

    fn read_file(p: &Path) -> Result<SessionData, String> {
        let meta = fs::metadata(p).map_err(|e| format!("Could not read the session: {e}"))?;
        if !meta.is_file() {
            return Err("The session path is not a regular file".into());
        }
        if meta.len() > MAX_SESSION_FILE_BYTES {
            return Err(format!(
                "The session file is too large ({} bytes; limit {MAX_SESSION_FILE_BYTES})",
                meta.len()
            ));
        }
        let raw = fs::read_to_string(p).map_err(|e| format!("Could not read the session: {e}"))?;
        if raw.len() as u64 > MAX_SESSION_FILE_BYTES {
            return Err(format!(
                "The session file is too large ({} bytes; limit {MAX_SESSION_FILE_BYTES})",
                raw.len()
            ));
        }
        let data: SessionData = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("This session file is damaged: {e}"))?;
        validate_session(&data)?;
        Ok(data)
    }

    pub fn list(&self) -> Vec<SessionMeta> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name == AUTOSAVE_FILE || !name.to_ascii_lowercase().ends_with(".luma") {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if meta.len() > MAX_SESSION_FILE_BYTES {
                warn!(
                    file = %path.display(),
                    bytes = meta.len(),
                    limit = MAX_SESSION_FILE_BYTES,
                    "Skipping oversized session file"
                );
                continue;
            }
            match Self::read_file(&path) {
                Ok(data) => out.push(meta_for(&path, &data, meta.len())),
                Err(e) => {
                    warn!(file = %path.display(), error = %e, "Skipping unreadable session file")
                }
            }
        }
        out.sort_by(|a, b| {
            b.saved_at_unix_ms
                .cmp(&a.saved_at_unix_ms)
                .then_with(|| b.file_name.cmp(&a.file_name))
        });
        out.truncate(MAX_LISTED);
        out
    }

    pub fn delete(&self, path: &str) -> Result<(), String> {
        let p = self.resolve(path)?;
        if !p.exists() {
            return Err("The session file no longer exists".into());
        }
        fs::remove_file(&p).map_err(|e| format!("Could not delete the session: {e}"))?;
        info!(path = %p.display(), "Session deleted");
        Ok(())
    }

    // ---- crash recovery ---------------------------------------------------

    pub fn autosave_path(&self) -> PathBuf {
        self.dir.join(AUTOSAVE_FILE)
    }

    /// Write the recovery autosave. `clean = false` marks a live session. The
    /// same schema/size checks as `save_named` run before writing so the
    /// recovery loader can always read back what was written.
    pub fn write_autosave(&self, data: &SessionData, clean: bool) -> Result<(), String> {
        self.ensure_dir()
            .map_err(|e| format!("Could not create the sessions folder: {e}"))?;
        let mut copy = data.clone();
        copy.clean = clean;
        copy.name = "Autosave".into();
        let json = Self::serialize_checked(&copy)?;
        Self::replace_atomic(&self.autosave_path(), &json).map(|_| ())
    }

    pub fn remove_autosave(&self) {
        let _ = fs::remove_file(self.autosave_path());
    }

    /// Returns the autosave if it belongs to an unclean (crashed/killed) run
    /// and actually contains something worth restoring.
    pub fn recovery_candidate(&self) -> Option<(SessionMeta, SessionData)> {
        let path = self.autosave_path();
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_SESSION_FILE_BYTES {
            if meta.len() > MAX_SESSION_FILE_BYTES {
                warn!(
                    bytes = meta.len(),
                    limit = MAX_SESSION_FILE_BYTES,
                    "Ignoring oversized autosave file"
                );
            }
            return None;
        }
        let raw = fs::read_to_string(&path).ok()?;
        if raw.len() as u64 > MAX_SESSION_FILE_BYTES {
            return None;
        }
        let data: SessionData = match serde_json::from_str(raw.trim_start_matches('\u{feff}')) {
            Ok(d) => d,
            Err(e) => {
                warn!(error = %e, "Autosave file is unreadable; ignoring");
                return None;
            }
        };
        if data.clean || data.object_count() == 0 || validate_session(&data).is_err() {
            return None;
        }
        let mut meta = meta_for(&path, &data, meta.len());
        meta.name = "Recovered session".into();
        Some((meta, data))
    }
}

/// Absolute, `.`/`..`-free path without touching the file system. Used when
/// the sessions directory does not exist yet (then no file can be read).
fn lexical_absolute(p: &Path) -> Option<PathBuf> {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(p)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::engine::CanvasKind;
    use crate::drawing::geometry::{Point, Rect};
    use crate::drawing::objects::{
        FreehandKind, ObjectGeometry, ShapeData, ShapeGeometry, ShapeKind, StrokeData, StrokePoint,
        TipShape,
    };
    use tempfile::tempdir;

    fn stroke(id: u64, x: f32) -> Object {
        Object::new(
            id,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Pen,
                points: vec![
                    StrokePoint::new(x, 0.0, 1.0),
                    StrokePoint::new(x + 5.0, 5.0, 1.0),
                ],
                width: 4.0,
                tip: TipShape::Round,
                speed_sensitive: false,
                seed: 7,
            }),
            [255, 59, 48],
            0.95,
        )
    }

    fn rect_shape(id: u64) -> Object {
        Object::new(
            id,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Rectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(10.0, 20.0, 100.0, 50.0)),
                width: 3.0,
                fill: Some([255, 214, 10]),
                corner_radius: 0.0,
            }),
            [10, 132, 255],
            1.0,
        )
    }

    fn sample() -> SessionData {
        let mut d = SessionData::new("Demo", 1_700_000_000_000);
        d.desktop.objects = vec![stroke(1, 5.0), rect_shape(2)];
        d.desktop.next_id = 3;
        d.desktop.next_marker = 4;
        d.desktop.zoom = 1.5;
        d.desktop.offset_x = 12.0;
        d.desktop.offset_y = -8.0;
        d.panel.objects = vec![stroke(1, 40.0)];
        d.panel.next_id = 2;
        d.active_canvas = CanvasKind::Panel;
        d
    }

    #[test]
    fn timestamp_formatting_matches_known_utc_dates() {
        assert_eq!(format_timestamp(0), "19700101-000000");
        assert_eq!(format_timestamp(1_700_000_000_000), "20231114-221320");
        // 2024-02-29 (leap day) 23:59:59 UTC
        assert_eq!(format_timestamp(1_709_251_199_000), "20240229-235959");
        assert_eq!(format_timestamp(946_684_800_000), "20000101-000000");
    }

    #[test]
    fn save_list_load_delete_round_trip() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("sessions"));
        assert!(store.list().is_empty());
        let data = sample();
        let meta = store.save_named(&data).unwrap();
        assert_eq!(meta.desktop_objects, 2);
        assert_eq!(meta.panel_objects, 1);
        assert_eq!(meta.name, "Demo");
        assert!(
            meta.file_name.starts_with("session-20231114-221320")
                && meta.file_name.ends_with(".luma")
        );
        assert!(meta.bytes > 100);

        let listed = store.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, meta.path);
        let loaded = store.load(&meta.path).unwrap();
        assert_eq!(loaded, data);

        store.delete(&meta.path).unwrap();
        assert!(store.list().is_empty());
        assert!(store.load(&meta.path).is_err());
        assert!(store.delete(&meta.path).is_err());
    }

    #[test]
    fn same_second_saves_get_unique_file_names_and_sort_newest_first() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let mut a = sample();
        a.saved_at_unix_ms = 1_700_000_000_000;
        let mut b = a.clone();
        b.name = "Second".into();
        b.saved_at_unix_ms = 1_700_000_001_000;
        let m1 = store.save_named(&a).unwrap();
        let m2 = store.save_named(&a).unwrap();
        let m3 = store.save_named(&b).unwrap();
        assert_ne!(m1.file_name, m2.file_name);
        assert!(m2.file_name.contains("-2.luma"));
        let listed = store.list();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].file_name, m3.file_name, "newest first");
    }

    #[test]
    fn path_resolution_rejects_traversal_and_foreign_files() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("sessions"));
        assert!(store
            .resolve(
                &dir.path()
                    .join("sessions")
                    .join("ok.luma")
                    .to_string_lossy()
            )
            .is_ok());
        assert!(store
            .resolve(
                &dir.path()
                    .join("sessions")
                    .join("..")
                    .join("evil.luma")
                    .to_string_lossy()
            )
            .is_err());
        assert!(store
            .resolve(&dir.path().join("other.luma").to_string_lossy())
            .is_err());
        assert!(store
            .resolve(
                &dir.path()
                    .join("sessions")
                    .join("note.txt")
                    .to_string_lossy()
            )
            .is_err());
        assert!(store
            .resolve(
                &dir.path()
                    .join("sessions")
                    .join(AUTOSAVE_FILE)
                    .to_string_lossy()
            )
            .is_err());
        assert!(store.resolve("relative.luma").is_err());
        assert!(store.resolve("").is_err());
        // delete cannot escape either
        let outside = dir.path().join("outside.luma");
        fs::write(&outside, "x").unwrap();
        assert!(store.delete(&outside.to_string_lossy()).is_err());
        assert!(outside.exists());
    }

    #[test]
    fn resolve_rejects_foreign_sessions_folder_at_same_depth() {
        let dir = tempdir().unwrap();
        let sessions = dir.path().join("profile").join("a").join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let store = SessionStore::new(&sessions);

        let legit = sessions.join("ok.luma");
        assert!(store.resolve(&legit.to_string_lossy()).is_ok());

        // Same folder name, same component count, different parent: must fail.
        let foreign_dir = dir.path().join("profile").join("b").join("sessions");
        fs::create_dir_all(&foreign_dir).unwrap();
        let foreign = foreign_dir.join("evil.luma");
        fs::write(&foreign, "{}").unwrap();
        assert!(store.resolve(&foreign.to_string_lossy()).is_err());
        assert!(store.load(&foreign.to_string_lossy()).is_err());
        assert!(store.delete(&foreign.to_string_lossy()).is_err());
        assert!(foreign.exists(), "foreign file must not be deleted");

        // A sibling with the same basename at equal depth is rejected as well.
        let sibling = dir
            .path()
            .join("profile")
            .join("a")
            .join("other")
            .join("ok.luma");
        assert!(store.resolve(&sibling.to_string_lossy()).is_err());

        // Existing symlink escaping the sessions folder is rejected when the
        // platform allows creating one (Windows may need Developer Mode).
        let link = sessions.join("link.luma");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&foreign, &link).is_ok();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&foreign, &link).is_ok();
        if linked {
            assert!(store.resolve(&link.to_string_lossy()).is_err());
            assert!(store.load(&link.to_string_lossy()).is_err());
            let _ = fs::remove_file(&link);
        }
    }

    #[test]
    fn oversized_sessions_are_rejected_and_skipped() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        store.save_named(&sample()).unwrap();
        let huge = dir.path().join("huge.luma");
        let mut bytes = Vec::new();
        bytes.resize(MAX_SESSION_FILE_BYTES as usize + 1, b' ');
        fs::write(&huge, &bytes).unwrap();
        let err = store.load(&huge.to_string_lossy()).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        // list() skips the oversized file but keeps valid sessions.
        let listed = store.list();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].file_name.starts_with("session-"));
    }

    #[test]
    fn validation_rejects_too_many_objects_and_oversized_text() {
        let mut d = sample();
        d.desktop.objects = (0..=MAX_SESSION_OBJECTS as u64)
            .map(|i| stroke(i + 100, 0.0))
            .collect();
        let err = validate_session(&d).unwrap_err();
        assert!(err.contains("too many objects"), "{err}");

        let mut d2 = sample();
        d2.desktop.objects[0] = Object::new(
            999,
            ObjectGeometry::Sticky(crate::drawing::objects::StickyData {
                rect: Rect::from_xywh(0.0, 0.0, 100.0, 100.0),
                text: "x".repeat(MAX_TEXT_BYTES + 1),
                text_size: 16.0,
            }),
            [255, 214, 10],
            1.0,
        );
        let err2 = validate_session(&d2).unwrap_err();
        assert!(err2.contains("invalid object"), "{err2}");
    }

    #[test]
    fn corrupt_and_newer_format_files_are_rejected() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let bad = dir.path().join("bad.luma");
        fs::write(&bad, "{not json").unwrap();
        assert!(store
            .load(&bad.to_string_lossy())
            .unwrap_err()
            .contains("damaged"));

        let mut newer = sample();
        newer.format_version = SESSION_FORMAT_VERSION + 1;
        let np = dir.path().join("newer.luma");
        fs::write(&np, serde_json::to_string(&newer).unwrap()).unwrap();
        assert!(store
            .load(&np.to_string_lossy())
            .unwrap_err()
            .contains("newer"));

        let mut wrong = sample();
        wrong.format = "something-else".into();
        let wp = dir.path().join("wrong.luma");
        fs::write(&wp, serde_json::to_string(&wrong).unwrap()).unwrap();
        assert!(store
            .load(&wp.to_string_lossy())
            .unwrap_err()
            .contains("Not a Luma session"));

        // list() skips unreadable files instead of failing.
        store.save_named(&sample()).unwrap();
        fs::write(&bad, "{not json").unwrap();
        let names: Vec<String> = store.list().into_iter().map(|m| m.file_name).collect();
        assert_eq!(names.len(), 1);
        assert!(names[0].starts_with("session-"));
    }

    #[test]
    fn validation_rejects_non_finite_geometry() {
        let mut d = sample();
        d.desktop.objects[0] = stroke(1, f32::NAN);
        let e = validate_session(&d).unwrap_err();
        assert!(e.contains("invalid object"), "{e}");
        let mut d2 = sample();
        d2.panel.zoom = f32::INFINITY;
        assert!(validate_session(&d2).unwrap_err().contains("zoom"));
        assert!(validate_session(&sample()).is_ok());
    }

    #[test]
    fn autosave_recovery_only_triggers_after_unclean_exit_with_content() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        // Nothing yet.
        assert!(store.recovery_candidate().is_none());
        // Clean autosave is not offered.
        store.write_autosave(&sample(), true).unwrap();
        assert!(store.recovery_candidate().is_none());
        // Empty unclean autosave is not offered either.
        let empty = SessionData::new("Autosave", 1);
        store.write_autosave(&empty, false).unwrap();
        assert!(store.recovery_candidate().is_none());
        // Unclean autosave with objects is offered.
        store.write_autosave(&sample(), false).unwrap();
        let (meta, data) = store.recovery_candidate().expect("recovery candidate");
        assert_eq!(data.object_count(), 3);
        assert!(!data.clean);
        assert_eq!(meta.name, "Recovered session");
        assert_eq!(meta.desktop_objects, 2);
        // Marking clean afterwards clears the offer; autosave is never listed as a named session.
        store.write_autosave(&sample(), true).unwrap();
        assert!(store.recovery_candidate().is_none());
        store.remove_autosave();
        assert!(!store.autosave_path().exists());
        assert!(store.list().is_empty());
    }

    #[test]
    fn recovery_candidate_ignores_corrupt_autosave() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        store.ensure_dir().unwrap();
        fs::write(store.autosave_path(), "garbage").unwrap();
        assert!(store.recovery_candidate().is_none());
    }

    #[test]
    fn save_enforces_the_same_limits_as_load_before_writing() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("sessions"));

        // Too many objects for the interactive budget.
        let mut many = sample();
        many.desktop.objects = (1..=(MAX_SESSION_OBJECTS as u64 + 1))
            .map(|id| stroke(id, 0.0))
            .collect();
        let err = store.save_named(&many).unwrap_err();
        assert!(err.contains("too many objects"), "{err}");
        let err = store.write_autosave(&many, false).unwrap_err();
        assert!(err.contains("too many objects"), "{err}");
        assert!(!store.autosave_path().exists(), "nothing may be written");
        assert!(store.list().is_empty());

        // Oversized text.
        let mut long_text = sample();
        long_text.desktop.objects[0] = Object::new(
            1,
            ObjectGeometry::Sticky(crate::drawing::objects::StickyData {
                rect: Rect::from_xywh(0.0, 0.0, 200.0, 100.0),
                text: "x".repeat(MAX_TEXT_BYTES + 1),
                text_size: 16.0,
            }),
            [255, 255, 255],
            1.0,
        );
        let err = store.save_named(&long_text).unwrap_err();
        assert!(err.contains("invalid object"), "{err}");

        // Out-of-range zoom and coordinates.
        let mut bad_zoom = sample();
        bad_zoom.desktop.zoom = 500.0;
        let err = store.save_named(&bad_zoom).unwrap_err();
        assert!(err.contains("zoom"), "{err}");
        let mut bad_coord = sample();
        bad_coord.desktop.objects[0] = stroke(1, 50_000_000.0);
        let err = store.save_named(&bad_coord).unwrap_err();
        assert!(err.contains("invalid object"), "{err}");

        // Nothing was written by any of the rejected saves.
        assert!(store.list().is_empty());
        assert!(!store.dir().exists() || fs::read_dir(store.dir()).unwrap().next().is_none());
    }

    #[test]
    fn sanitized_junk_is_always_savable_and_loadable() {
        use crate::drawing::objects::{
            MarkerData, ObjectGeometry, ShapeData, SpotlightData, TextData,
        };
        let mut d = sample();
        d.desktop.zoom = f32::NAN;
        d.desktop.offset_x = f32::INFINITY;
        d.desktop.next_id = 0;
        d.desktop.next_marker = 0;
        d.desktop.objects = vec![
            Object::new(
                1,
                ObjectGeometry::Stroke(StrokeData {
                    kind: FreehandKind::Pen,
                    points: vec![StrokePoint::new(f32::NAN, 1e12, 99.0)],
                    width: -10.0,
                    tip: TipShape::Round,
                    speed_sensitive: false,
                    seed: 1,
                }),
                [255, 255, 255],
                7.0,
            ),
            Object::new(
                2,
                ObjectGeometry::Text(TextData {
                    position: Point::new(0.0, 0.0),
                    text: "y".repeat(MAX_TEXT_BYTES + 500),
                    font_family: "F".repeat(MAX_FONT_FAMILY_LEN * 4),
                    size: 99_999.0,
                    bold: false,
                    align: crate::config::settings::TextAlign::Left,
                    stretch_x: -3.0,
                    layout_size: [f32::NAN, -1.0],
                }),
                [255, 255, 255],
                1.0,
            ),
            Object::new(
                3,
                ObjectGeometry::Marker(MarkerData {
                    center: Point::new(1e12, 0.0),
                    radius: -5.0,
                    label: "bad\u{0007}label".repeat(30),
                }),
                [0, 0, 0],
                1.0,
            ),
            Object::new(
                4,
                ObjectGeometry::Spotlight(SpotlightData {
                    hole: Rect::from_xywh(0.0, 0.0, -10.0, f32::INFINITY),
                }),
                [0, 0, 0],
                1.0,
            ),
            Object::new(
                5,
                ObjectGeometry::Shape(ShapeData {
                    kind: ShapeKind::Rectangle,
                    geometry: ShapeGeometry::Rect(Rect::from_xywh(1e12, -1e12, 1e12, 1e12)),
                    width: 9999.0,
                    fill: None,
                    corner_radius: 1e9,
                }),
                [0, 0, 0],
                1.0,
            ),
        ];
        sanitize_session_for_save(&mut d);
        assert!(
            validate_session(&d).is_ok(),
            "sanitized session must validate: {:?}",
            validate_session(&d)
        );
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let meta = store.save_named(&d).unwrap();
        let loaded = store.load(&meta.path).unwrap();
        assert_eq!(loaded, d);
        // The long text was truncated on a char boundary and stays within the limit.
        let ObjectGeometry::Text(t) = &loaded.desktop.objects[1].geometry else {
            panic!("expected text");
        };
        assert_eq!(t.text.len(), MAX_TEXT_BYTES);
        assert_eq!(t.font_family, "Segoe UI");
    }

    #[test]
    fn sanitized_object_list_is_capped_at_the_interactive_budget() {
        let mut d = sample();
        d.desktop.objects = (0..MAX_SESSION_OBJECTS + 37)
            .map(|i| stroke(i as u64 + 1, 0.0))
            .collect();
        sanitize_session_for_save(&mut d);
        assert_eq!(d.desktop.objects.len(), MAX_SESSION_OBJECTS);
        assert!(validate_session(&d).is_ok());
        assert_eq!(d.desktop.next_id, MAX_SESSION_OBJECTS as u64 + 1);
    }

    #[test]
    fn concurrent_saves_with_the_same_timestamp_never_overwrite_each_other() {
        let dir = tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let data = sample();
        let metas: Vec<SessionMeta> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let store = store.clone();
                    let data = data.clone();
                    scope.spawn(move || store.save_named(&data).unwrap())
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let names: std::collections::BTreeSet<&str> =
            metas.iter().map(|m| m.file_name.as_str()).collect();
        assert_eq!(names.len(), 8, "every concurrent save gets its own file");
        let listed = store.list();
        assert_eq!(listed.len(), 8);
        for m in &metas {
            let loaded = store.load(&m.path).unwrap();
            assert_eq!(loaded, data);
        }
    }

    #[test]
    fn validation_rejects_out_of_range_schema_fields() {
        use crate::drawing::objects::{MarkerData, ShapeData, StickyData, TextData};
        let text_obj = |t: TextData| {
            let mut d = sample();
            d.desktop.objects[1] = Object::new(2, ObjectGeometry::Text(t), [255, 255, 255], 1.0);
            d
        };
        let base_text = TextData {
            position: Point::new(0.0, 0.0),
            text: "ok".into(),
            font_family: "Segoe UI".into(),
            size: 24.0,
            bold: false,
            align: crate::config::settings::TextAlign::Left,
            stretch_x: 1.0,
            layout_size: [20.0, 30.0],
        };
        assert!(validate_session(&text_obj(base_text.clone())).is_ok());

        let mut cases: Vec<SessionData> = Vec::new();
        // Long font family and too many distinct families.
        let mut t = base_text.clone();
        t.font_family = "F".repeat(MAX_FONT_FAMILY_LEN + 1);
        cases.push(text_obj(t));
        let mut many_families = sample();
        many_families.desktop.objects = (1..=(MAX_SESSION_FONT_FAMILIES as u64 + 2))
            .map(|id| {
                let mut td = base_text.clone();
                td.font_family = format!("Font {id}");
                Object::new(id, ObjectGeometry::Text(td), [255, 255, 255], 1.0)
            })
            .collect();
        cases.push(many_families);
        // stretch_x / size / layout_size out of range.
        let mut t = base_text.clone();
        t.stretch_x = 99.0;
        cases.push(text_obj(t));
        let mut t = base_text.clone();
        t.size = -12.0;
        cases.push(text_obj(t));
        let mut t = base_text.clone();
        t.layout_size = [f32::NAN, 10.0];
        cases.push(text_obj(t));
        // Shape width / corner radius / negative rect.
        let shape_case = |sh: ShapeData| {
            let mut d = sample();
            d.desktop.objects[1] = Object::new(2, ObjectGeometry::Shape(sh), [0, 0, 0], 1.0);
            d
        };
        cases.push(shape_case(ShapeData {
            kind: ShapeKind::Rectangle,
            geometry: ShapeGeometry::Rect(Rect::from_xywh(0.0, 0.0, 10.0, 10.0)),
            width: f32::NAN,
            fill: None,
            corner_radius: 0.0,
        }));
        cases.push(shape_case(ShapeData {
            kind: ShapeKind::RoundedRectangle,
            geometry: ShapeGeometry::Rect(Rect::from_xywh(0.0, 0.0, 10.0, 10.0)),
            width: 2.0,
            fill: None,
            corner_radius: -4.0,
        }));
        cases.push(shape_case(ShapeData {
            kind: ShapeKind::Rectangle,
            geometry: ShapeGeometry::Rect(Rect::from_xywh(0.0, 0.0, -10.0, 10.0)),
            width: 2.0,
            fill: None,
            corner_radius: 0.0,
        }));
        cases.push(shape_case(ShapeData {
            kind: ShapeKind::Circle,
            geometry: ShapeGeometry::Circle {
                center: Point::new(0.0, 0.0),
                radius: 0.0,
            },
            width: 2.0,
            fill: None,
            corner_radius: 0.0,
        }));
        cases.push(shape_case(ShapeData {
            kind: ShapeKind::Polygon,
            geometry: ShapeGeometry::Polygon {
                center: Point::new(0.0, 0.0),
                radius: 20.0,
                sides: 2,
                angle_deg: 0.0,
            },
            width: 2.0,
            fill: None,
            corner_radius: 0.0,
        }));
        cases.push(shape_case(ShapeData {
            kind: ShapeKind::Freeform,
            geometry: ShapeGeometry::Freeform(vec![Point::new(0.0, 0.0); 2]),
            width: 2.0,
            fill: None,
            corner_radius: 0.0,
        }));
        // Marker radius / label and spotlight hole.
        let mut d = sample();
        d.desktop.objects[1] = Object::new(
            2,
            ObjectGeometry::Marker(MarkerData {
                center: Point::new(0.0, 0.0),
                radius: 1e9,
                label: "1".into(),
            }),
            [0, 0, 0],
            1.0,
        );
        cases.push(d);
        let mut d = sample();
        d.desktop.objects[1] = Object::new(
            2,
            ObjectGeometry::Marker(MarkerData {
                center: Point::new(0.0, 0.0),
                radius: 12.0,
                label: "x".repeat(MAX_MARKER_LABEL_BYTES + 1),
            }),
            [0, 0, 0],
            1.0,
        );
        cases.push(d);
        let mut d = sample();
        d.desktop.objects[1] = Object::new(
            2,
            ObjectGeometry::Spotlight(crate::drawing::objects::SpotlightData {
                hole: Rect::from_xywh(0.0, 0.0, f32::NAN, 10.0),
            }),
            [0, 0, 0],
            1.0,
        );
        cases.push(d);
        // Sticky text_size and width/height.
        let mut d = sample();
        d.desktop.objects[1] = Object::new(
            2,
            ObjectGeometry::Sticky(StickyData {
                rect: Rect::from_xywh(0.0, 0.0, 100.0, 80.0),
                text: "hi".into(),
                text_size: 0.0,
            }),
            [0, 0, 0],
            1.0,
        );
        cases.push(d);
        // Stroke pressure out of range.
        let mut d = sample();
        if let ObjectGeometry::Stroke(s) = &mut d.desktop.objects[0].geometry {
            s.points[0].pressure = 99.0;
        }
        cases.push(d);
        // Duplicate ids, next_id overflow, bad rotation/opacity, bad counters.
        let mut d = sample();
        d.desktop.objects[1].id = 1;
        cases.push(d);
        let mut d = sample();
        d.desktop.next_id = u64::MAX;
        cases.push(d);
        let mut d = sample();
        d.desktop.objects[0].rotation = f32::NAN;
        cases.push(d);
        let mut d = sample();
        d.desktop.objects[0].opacity = 3.0;
        cases.push(d);
        let mut d = sample();
        d.desktop.next_marker = 0;
        cases.push(d);
        let mut d = sample();
        d.panel.zoom = 0.001;
        cases.push(d);
        let mut d = sample();
        d.desktop.offset_y = f32::INFINITY;
        cases.push(d);

        for (i, d) in cases.iter().enumerate() {
            assert!(
                validate_session(d).is_err(),
                "case {i} must be rejected, but validated fine"
            );
        }

        // Per-canvas total text bytes and total points are capped.
        let mut text_heavy = sample();
        let per_obj = MAX_TEXT_BYTES; // 100 KB each
        let obj_count = (MAX_CANVAS_TEXT_BYTES / per_obj) + 2;
        text_heavy.desktop.objects = (1..=obj_count as u64)
            .map(|id| {
                let mut td = base_text.clone();
                td.text = "z".repeat(per_obj);
                Object::new(id, ObjectGeometry::Text(td), [255, 255, 255], 1.0)
            })
            .collect();
        let e = validate_session(&text_heavy).unwrap_err();
        assert!(e.contains("too many text bytes"), "{e}");

        let mut point_heavy = sample();
        let per_stroke = MAX_STROKE_POINTS;
        let strokes = (MAX_CANVAS_POINTS / per_stroke) + 2;
        point_heavy.desktop.objects = (1..=strokes as u64)
            .map(|id| {
                Object::new(
                    id,
                    ObjectGeometry::Stroke(StrokeData {
                        kind: FreehandKind::Pen,
                        points: vec![StrokePoint::new(0.0, 0.0, 1.0); per_stroke],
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
        let e = validate_session(&point_heavy).unwrap_err();
        assert!(e.contains("too many stroke points"), "{e}");

        // Sanitising these same scenes makes them valid again.
        sanitize_session_for_save(&mut text_heavy);
        sanitize_session_for_save(&mut point_heavy);
        assert!(validate_session(&text_heavy).is_ok());
        assert!(validate_session(&point_heavy).is_ok());
    }

    #[test]
    fn loaded_json_missing_new_fields_still_deserializes() {
        // Minimal hand-written session with only the required header fields.
        let minimal = r#"{"format":"luma-session","format_version":1,"desktop":{"objects":[{"id":1,"rotation":0.0,"opacity":1.0,"color":[1,2,3],"geometry":{"Shape":{"kind":"circle","geometry":{"Circle":{"center":{"x":0.0,"y":0.0},"radius":5.0}},"width":2.0,"fill":null,"corner_radius":0.0}}}]},"panel":{}}"#;
        let d: SessionData = serde_json::from_str(minimal).unwrap();
        assert_eq!(d.name, "");
        assert_eq!(d.active_canvas, CanvasKind::Desktop);
        assert_eq!(d.desktop.objects.len(), 1);
        assert_eq!(d.desktop.zoom, 1.0);
        assert_eq!(d.desktop.next_marker, 1);
        assert!(d.panel.objects.is_empty());
        assert!(validate_session(&d).is_ok());
        let _ = Point::new(0.0, 0.0);
    }

    #[test]
    fn image_objects_round_trip_and_tampered_payloads_are_rejected() {
        use crate::drawing::images::rgba_to_png_base64;
        let data = rgba_to_png_base64(2, 2, &[255, 0, 0, 255].repeat(4)).unwrap();
        let image = Object::new(
            11,
            crate::drawing::objects::ObjectGeometry::Image(crate::drawing::objects::ImageData {
                rect: crate::drawing::geometry::Rect::from_xywh(10.0, 20.0, 64.0, 48.0),
                width: 2,
                height: 2,
                data: data.clone(),
            }),
            [255, 255, 255],
            1.0,
        );
        let mut d = SessionData::new("Image", 1_700_000_000_000);
        d.desktop.objects = vec![image];
        d.desktop.next_id = 12;
        validate_session(&d).unwrap();
        let json = serde_json::to_string(&d).unwrap();
        let back: SessionData = serde_json::from_str(&json).unwrap();
        assert_eq!(back.desktop.objects.len(), 1);
        assert!(matches!(
            &back.desktop.objects[0].geometry,
            crate::drawing::objects::ObjectGeometry::Image(img) if img.data == data
        ));

        // Corrupt base64 payload: validation fails and sanitisation drops it.
        let mut bad = d.clone();
        if let crate::drawing::objects::ObjectGeometry::Image(img) =
            &mut bad.desktop.objects[0].geometry
        {
            img.data = "!!! not base64 !!!".into();
        }
        assert!(validate_session(&bad).is_err());
        let mut lossy = bad;
        crate::session::sanitize_session_for_save(&mut lossy);
        assert!(lossy.desktop.objects.is_empty());

        // Oversized dimensions are rejected too.
        let mut dims = d.clone();
        if let crate::drawing::objects::ObjectGeometry::Image(img) =
            &mut dims.desktop.objects[0].geometry
        {
            img.width = 9000;
        }
        assert!(validate_session(&dims).is_err());
    }
}
