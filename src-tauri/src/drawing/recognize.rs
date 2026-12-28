//! Smart shape recognition & auto-correction of freehand strokes.
//!
//! The recognizer turns a raw pointer trajectory into a clean geometric
//! primitive, preserving the drawn position, size and orientation:
//!
//! * straight lines (near horizontal/vertical strokes snap to an exact axis),
//! * arrows (shaft fitted, head direction kept and rendered symmetric),
//! * rectangles and squares (rotated rectangles keep their angle, near-axis
//!   strokes snap to 0°/90°, near-squares become exact squares),
//! * circles and ellipses (least-squares circle / axis-aligned ellipse fit),
//! * triangles (symmetric triangles are regularised, right triangles keep a
//!   clean 90° corner),
//! * diamonds, parallelograms, trapezoids, regular polygons (pentagon,
//!   hexagon, octagon, generic n-gon) and five-point stars,
//! * rounded rectangles (corner radius estimated from the corner gap).
//!
//! The implementation is dependency-free: trajectory cleanup, Ramer–Douglas–
//! Peucker simplification, corner refinement by principal-axis line fitting,
//! least-squares circle/ellipse fitting and primitive validation all live in
//! this module. Ambiguous open strokes (curves, handwriting, checkmarks, ...)
//! return `None` so the original freehand stroke is kept untouched.

use super::geometry::{
    distance_point_polyline_closed, distance_point_polyline_open, rotate_point, Point, Rect,
};
use super::objects::{polygon_vertices, triangle_vertices, ShapeGeometry, ShapeKind};
use super::shape_catalog::{
    FeatureWeights, ShapeAlgorithm, ShapeBaseId, ShapeCatalog, ShapePower, TopologyType,
};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Angle tolerance (degrees) for snapping a near-axis line/shape to an exact
/// horizontal or vertical axis.
const AXIS_SNAP_DEG: f32 = 8.0;

#[derive(Clone, Debug)]
pub struct RecognizedShape {
    pub kind: ShapeKind,
    pub geometry: ShapeGeometry,
    /// Corner radius for rounded rectangles (0 for sharp corners).
    pub corner_radius: f32,
    /// Clockwise rotation in degrees around the geometry's bounds centre.
    /// Lines, circles, ellipses and polygons folded into `Polygon` keep 0.
    pub rotation: f32,
}

/// Runtime recognition settings: two axes (`power × algo`) plus the selected
/// shape base and recent stroke-shape history (used by `multi_candidate`).
#[derive(Clone, Debug, PartialEq)]
pub struct RecognizeOptions {
    pub power: ShapePower,
    pub algo: ShapeAlgorithm,
    pub base: ShapeBaseId,
    /// Recent committed shape ids, newest last (history window ~8).
    pub history: Vec<String>,
}

impl Default for RecognizeOptions {
    fn default() -> Self {
        Self {
            power: ShapePower::Medium,
            algo: ShapeAlgorithm::VectorInvariant,
            base: ShapeBaseId::BaseUserGeometry,
            history: Vec::new(),
        }
    }
}

/// One recognised shape hypothesis, ready to be committed or offered in the
/// ambiguity popover.
#[derive(Clone, Debug)]
pub struct ShapeCandidate {
    pub shape_id: String,
    pub name_en: String,
    pub name_ru: String,
    pub category: String,
    pub kind: ShapeKind,
    pub geometry: ShapeGeometry,
    pub corner_radius: f32,
    pub rotation: f32,
    /// Final ranked confidence in 0..1.
    pub confidence: f32,
}

impl ShapeCandidate {
    pub fn to_recognized(&self) -> RecognizedShape {
        RecognizedShape {
            kind: self.kind,
            geometry: self.geometry.clone(),
            corner_radius: self.corner_radius,
            rotation: self.rotation,
        }
    }
}

/// Full result of one recognition pass.
#[derive(Clone, Debug, Default)]
pub struct RecognitionOutcome {
    /// Ranked candidates, best first. Empty when nothing passed the thresholds.
    pub candidates: Vec<ShapeCandidate>,
    /// True when the top two candidates are closer than the ambiguity delta.
    pub ambiguous: bool,
    /// Heuristic: stroke looks like handwriting/signature/scribble.
    pub text_like: bool,
    /// True when the best candidate is accepted only thanks to ultra mode.
    pub low_confidence: bool,
    /// Effective thresholds used for this pass (for diagnostics/tests).
    pub threshold: f32,
    pub ambiguity_delta: f32,
}

impl RecognitionOutcome {
    pub fn primary(&self) -> Option<&ShapeCandidate> {
        self.candidates.first()
    }

    pub fn to_recognized(&self) -> Option<RecognizedShape> {
        self.primary().map(|c| c.to_recognized())
    }
}

/// Backwards-compatible entry point: default options (medium power,
/// vector-invariant algorithm, user/geometric base).
pub fn recognize(points: &[Point]) -> Option<RecognizedShape> {
    recognize_detailed(points, &RecognizeOptions::default()).to_recognized()
}

/// Full smart recognition pipeline (preprocessing → specialised geometric
/// core + catalogue template hypotheses → descriptor scoring → ranking).
pub fn recognize_detailed(points: &[Point], opts: &RecognizeOptions) -> RecognitionOutcome {
    let catalog = ShapeCatalog::global();
    let threshold = catalog.min_confidence(opts.base, opts.power, opts.algo);
    let ambiguity_delta = catalog.ambiguity_delta(opts.base, opts.power, opts.algo);
    let Some(prep) = prepare_input(points, opts.power) else {
        return RecognitionOutcome {
            threshold,
            ambiguity_delta,
            ..Default::default()
        };
    };
    let text_like = looks_like_text(&prep);
    let sigma = catalog.rms_sigma(opts.base, opts.power, opts.algo);

    // ---- 1. Catalogue template hypotheses --------------------------------
    let mut matches: Vec<TemplateMatch> = Vec::new();
    for (idx, entry) in catalog.entries.iter().enumerate() {
        if entry.alias_of.is_some() {
            continue;
        }
        if entry.closed != prep.closed {
            continue;
        }
        if let Some(m) = match_entry(idx, entry, &prep, opts, sigma, None) {
            matches.push(m);
        }
    }
    matches.sort_by(|a, b| b.score.total_cmp(&a.score));
    let turn_corr_by_id: std::collections::HashMap<String, f32> = matches
        .iter()
        .map(|m| (m.shape_id.clone(), m.turn_corr))
        .collect();

    // ---- 2. Specialised geometric core (precise standard primitives) -----
    let core = recognize_core(&prep.raw);
    let mut core_candidate: Option<ShapeCandidate> = None;
    if let Some(rec) = core {
        let closed_shape = rec.kind.is_closed();
        let topology_ok = if closed_shape {
            prep.closed
        } else {
            !prep.closed || matches!(rec.kind, ShapeKind::Line | ShapeKind::Arrow)
        };
        if topology_ok {
            let mut id = core_catalog_id(&rec).map(str::to_string);
            let mut kind = rec.kind;
            // Triangle sub-type: let the catalogue templates decide between
            // equilateral and isosceles (hand strokes are rarely canonical).
            if rec.kind == ShapeKind::Triangle {
                let eq = matches
                    .iter()
                    .find(|m| m.shape_id == "equilateral_triangle")
                    .map(|m| m.score)
                    .unwrap_or(0.0);
                let iso = matches
                    .iter()
                    .find(|m| m.shape_id == "isosceles_triangle")
                    .map(|m| m.score)
                    .unwrap_or(0.0);
                // Prefer equilateral when the two hypotheses are close:
                // anisotropic hand distortion stretches an equilateral
                // triangle into an almost-isosceles shape, while a genuine
                // isosceles triangle keeps a large iso advantage.
                if eq + 0.07 >= iso && eq > 0.0 {
                    id = Some("equilateral_triangle".into());
                } else if iso > 0.0 {
                    id = Some("isosceles_triangle".into());
                }
            }
            let corner_radius = rec.corner_radius;
            // A rhombus whose diagonals are equal is a square rotated by 45°:
            // keep its geometry but name it Square/Rectangle instead of Rhombus.
            if rec.kind == ShapeKind::Diamond {
                if let ShapeGeometry::Freeform(v) = &rec.geometry {
                    if v.len() == 4 {
                        let d1 = dist(v[0], v[2]);
                        let d2 = dist(v[1], v[3]);
                        let ratio = d1.max(d2) / d1.min(d2).max(1e-3);
                        if ratio <= 1.12 {
                            id = Some("square".into());
                            kind = ShapeKind::Rectangle;
                        }
                    }
                }
            }
            if let Some(id) = id {
                if let Some(entry) = catalog.get(&id) {
                    let fit_conf = core_fit_confidence(&rec, &prep.raw, entry.closed);
                    let tmpl = matches
                        .iter()
                        .find(|m| m.shape_id == id)
                        .map(|m| m.score)
                        .unwrap_or(0.0);
                    // Circles/ellipses and rounded rectangles are frequent
                    // approximations of other shapes (polygons, superellipse),
                    // so blend them with template evidence. Other specialised
                    // primitives (triangle, regular polygon, sharp rectangle,
                    // line/arrow, …) are reliable and keep their precise
                    // geometry.
                    let circle_like = matches!(rec.kind, ShapeKind::Circle | ShapeKind::Ellipse);
                    let mut conf = if circle_like {
                        // Circle-ish primitives approximate high-N polygons
                        // (octagon…dodecagon, Reuleaux, superellipse). Keep the
                        // precise core geometry, but cap its confidence by the
                        // discriminating template score so an exact n-gon
                        // template can win.
                        let capped = tmpl.min(fit_conf);
                        0.25 * fit_conf + 0.75 * capped
                    } else if id == "rounded_rectangle" {
                        // Corner rounding is measured directly by the core
                        // from the corner gap; trust it over the template
                        // aspect mismatch of the canonical rounded template.
                        fit_conf.max(tmpl.min(fit_conf))
                    } else {
                        fit_conf.max(tmpl)
                    };
                    if matches!(rec.kind, ShapeKind::Arrow | ShapeKind::DoubleArrow) {
                        // Core arrow validation already checked straight shaft
                        // + two-sided head; template may not match retraced heads.
                        conf = conf.max(0.92);
                    }
                    core_candidate = Some(ShapeCandidate {
                        shape_id: entry.id.clone(),
                        name_en: entry.name_en.clone(),
                        name_ru: entry.name_ru.clone(),
                        category: entry.category.clone(),
                        kind,
                        geometry: rec.geometry.clone(),
                        corner_radius,
                        rotation: rec.rotation,
                        confidence: conf.min(1.0),
                    });
                }
            }
        }
    }

    // Merge core into the candidate list. If the catalogue template of the
    // same id matches the raw stroke better than the specialised primitive
    // (e.g. a rotated ellipse approximated axis-aligned by the core), drop the
    // core result and keep the template geometry instead.
    if let Some(core) = core_candidate.as_ref() {
        if let Some(m) = matches.iter().find(|m| m.shape_id == core.shape_id) {
            if m.score > core.confidence + 0.005 {
                core_candidate = None;
            }
        }
    }
    let core_rounded = core_candidate
        .as_ref()
        .is_some_and(|c| c.shape_id == "rounded_rectangle" && c.corner_radius > 0.5);
    let core_trapezoid = core_candidate
        .as_ref()
        .is_some_and(|c| c.kind == ShapeKind::Trapezoid);
    let mut candidates: Vec<ShapeCandidate> = Vec::new();
    for m in matches.into_iter() {
        let entry = &catalog.entries[m.entry_idx];
        let is_core = core_candidate
            .as_ref()
            .is_some_and(|c| c.shape_id == m.shape_id);
        if is_core
            || (core_rounded
                && matches!(
                    m.shape_id.as_str(),
                    "rectangle" | "square" | "chamfered_rectangle"
                ))
            || (core_trapezoid
                && matches!(
                    m.shape_id.as_str(),
                    "trapezoid" | "isosceles_trapezoid" | "right_trapezoid"
                ))
        {
            continue;
        }
        candidates.push(ShapeCandidate {
            shape_id: m.shape_id,
            name_en: entry.name_en.clone(),
            name_ru: entry.name_ru.clone(),
            category: entry.category.clone(),
            kind: entry.kind,
            geometry: m.geometry,
            corner_radius: 0.0,
            rotation: 0.0,
            confidence: m.score,
        });
    }
    if let Some(core_c) = core_candidate {
        candidates.push(core_c);
    }
    // Unique ids, best confidence first.
    candidates.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|c| seen.insert(c.shape_id.clone()));

    // Corner-count evidence (n-gon vs circle vs rounded rectangle) and then
    // base/algo specific confusion penalties + stroke history.
    apply_corner_evidence(&mut candidates, catalog, &prep, opts.power);
    apply_confusion_and_history(&mut candidates, catalog, opts);
    prefer_curve_over_noisy_polygon(&mut candidates, &turn_corr_by_id);

    // ---- 3. Thresholding, ambiguity & top-K ---------------------------------
    candidates.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let _ = TopologyType::SimpleClosed; // keep import used in debug builds
    let effective_threshold = if text_like {
        threshold.max(0.82)
    } else {
        threshold
    };
    let mut accepted: Vec<ShapeCandidate> = candidates
        .into_iter()
        .filter(|c| c.confidence >= effective_threshold)
        .collect();
    let mut low_confidence = false;
    if accepted.is_empty() && opts.power == ShapePower::Ultra && !text_like {
        // Ultra mode: return the best available hypotheses with a flag.
        if let Some(best) = {
            // Re-run cheaply to get candidates again if all were filtered.
            let mut m2: Vec<ShapeCandidate> = Vec::new();
            for (idx, entry) in catalog.entries.iter().enumerate() {
                if entry.alias_of.is_some() || entry.closed != prep.closed {
                    continue;
                }
                if let Some(m) = match_entry(idx, entry, &prep, opts, sigma, None) {
                    m2.push(ShapeCandidate {
                        shape_id: m.shape_id,
                        name_en: entry.name_en.clone(),
                        name_ru: entry.name_ru.clone(),
                        category: entry.category.clone(),
                        kind: entry.kind,
                        geometry: m.geometry,
                        corner_radius: 0.0,
                        rotation: 0.0,
                        confidence: m.score,
                    });
                }
            }
            m2.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
            m2.into_iter().next()
        } {
            accepted.push(best);
            low_confidence = true;
        }
    }
    let top_k = catalog.top_k(opts.power, opts.algo);
    accepted.truncate(top_k);
    let mut ambiguous = accepted.len() >= 2
        && (accepted[0].confidence - accepted[1].confidence) < ambiguity_delta
        && accepted[1].confidence >= effective_threshold * 0.90;
    // Confusable shape families (square/rhombus/parallelogram, circle/n-gon,
    // triangle/cone, …) deserve the one-click alternatives popover even when
    // the numeric margin is slightly wider than the global ambiguity delta.
    if !ambiguous && accepted.len() >= 2 {
        let top = &accepted[0];
        let second = &accepted[1];
        let family_delta = (ambiguity_delta * 1.9).clamp(0.11, 0.20);
        let gap = top.confidence - second.confidence;
        if ambiguity_family(&top.shape_id) == ambiguity_family(&second.shape_id)
            && gap < family_delta
            && second.confidence >= effective_threshold * 0.85
            && top.confidence < 0.985
        {
            ambiguous = true;
        }
    }
    RecognitionOutcome {
        candidates: accepted,
        ambiguous,
        text_like,
        low_confidence,
        threshold: effective_threshold,
        ambiguity_delta,
    }
}

/// Broad visual-confusability family used to decide when to offer the
/// ambiguity popover (the user can always switch with one click).
fn ambiguity_family(id: &str) -> u8 {
    match id {
        // Quadrilaterals & squircle cousins.
        "square"
        | "rectangle"
        | "rhombus"
        | "parallelogram"
        | "kite"
        | "trapezoid"
        | "isosceles_trapezoid"
        | "right_trapezoid"
        | "rounded_rectangle"
        | "superellipse" => 1,
        // Smooth / round curves including near-round regular polygons.
        "circle" | "ellipse" | "dodecagon" | "decagon" | "nonagon" | "octagon" | "heptagon"
        | "reuleaux_polygon" | "cardioid" | "cloud" | "drop" | "heart" | "ring" | "torus"
        | "oval_ellipse" => 2,
        // Triangles and triangular projections.
        "equilateral_triangle"
        | "isosceles_triangle"
        | "right_triangle"
        | "cone"
        | "reuleaux_triangle"
        | "truncated_triangle"
        | "pyramid" => 3,
        // Stars, crosses and jagged symbols.
        "star" | "star4" | "star5" | "star6" | "star8" | "pentagram" | "hexagram"
        | "cross_plus" | "cross_x" | "lightning" => 4,
        // Open strokes: lines, arrows, chevrons, brackets.
        "line" | "segment" | "ray" | "arrow_straight" | "arrow_double" | "arrow_block"
        | "arrow_curved" | "chevron" | "flag" | "sine_segment" | "bracket_square"
        | "bracket_curly" | "spiral" => 5,
        _ => 6,
    }
}

// ---------------------------------------------------------------------------
// Preprocessing pipeline: Savitzky-Golay tremor filter + resampling
// ---------------------------------------------------------------------------

/// Savitzky-Golay smoothing coefficients (quadratic fit) for odd windows.
fn savgol_coeffs(window: usize) -> &'static [f32] {
    match window {
        5 => &[
            -3.0 / 35.0,
            12.0 / 35.0,
            17.0 / 35.0,
            12.0 / 35.0,
            -3.0 / 35.0,
        ],
        7 => &[
            -2.0 / 21.0,
            3.0 / 21.0,
            6.0 / 21.0,
            7.0 / 21.0,
            6.0 / 21.0,
            3.0 / 21.0,
            -2.0 / 21.0,
        ],
        _ => &[
            -21.0 / 231.0,
            14.0 / 231.0,
            39.0 / 231.0,
            54.0 / 231.0,
            59.0 / 231.0,
            54.0 / 231.0,
            39.0 / 231.0,
            14.0 / 231.0,
            -21.0 / 231.0,
        ],
    }
}

/// Timed pointer sample used by the stroke segmentation pre-stage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedSample {
    pub point: Point,
    pub time_ms: f64,
}

/// Split raw pointer samples into strokes using a glue timeout: a pause longer
/// than `timeout_ms` between two samples starts a new stroke. This is the
/// multi-stroke pre-stage for callers that aggregate several gestures/composite
/// figures before recognition; the engine's single freehand gesture already is
/// one stroke.
pub fn segment_strokes_by_timeout(samples: &[TimedSample], timeout_ms: f64) -> Vec<Vec<Point>> {
    let timeout = timeout_ms.max(0.0);
    let mut strokes: Vec<Vec<Point>> = Vec::new();
    let mut last_time: Option<f64> = None;
    for s in samples {
        if !s.point.x.is_finite() || !s.point.y.is_finite() || !s.time_ms.is_finite() {
            continue;
        }
        let new_stroke = match last_time {
            None => true,
            Some(t) => {
                let gap = s.time_ms - t;
                gap < 0.0 || gap > timeout
            }
        };
        if new_stroke || strokes.is_empty() {
            strokes.push(Vec::new());
        }
        if let Some(cur) = strokes.last_mut() {
            if cur
                .last()
                .map(|p| p.distance(s.point) > 0.01)
                .unwrap_or(true)
            {
                cur.push(s.point);
            }
        }
        last_time = Some(s.time_ms);
    }
    strokes
}

/// Savitzky-Golay trajectory filter removing hand tremor while keeping the
/// endpoints fixed. Window grows with power mode (5/7/9 samples).
pub fn savgol_smooth(points: &[Point], power: ShapePower) -> Vec<Point> {
    savgol_filter(points, power, true)
}

/// Corner-protection-free Savitzky-Golay pass used as an alternative contour
/// for smooth shapes: tremor spikes on circles can otherwise masquerade as
/// corners and block the filter.
fn savgol_smooth_plain(points: &[Point], power: ShapePower) -> Vec<Point> {
    savgol_filter(points, power, false)
}

fn savgol_filter(points: &[Point], power: ShapePower, protect_corners: bool) -> Vec<Point> {
    let window = match power {
        ShapePower::Light => 5,
        ShapePower::Medium => 7,
        ShapePower::Ultra => 9,
    };
    let n = points.len();
    if n < window {
        return points.to_vec();
    }
    let coeffs = savgol_coeffs(window);
    let half = window / 2;
    // Corner protection: a point near a sharp corner (a local turning spike
    // compared with its neighbours) is left untouched so crisp polygons keep
    // their vertices while smooth curves and noisy edges get denoised.
    let mut corner = vec![false; n];
    if protect_corners {
        let mut turns = vec![0.0f32; n];
        for i in 1..n - 1 {
            turns[i] = turn_angle(points[i - 1], points[i], points[i + 1]);
        }
        for i in 1..n - 1 {
            let neighbor_avg = (turns[i - 1] + turns[i + 1]) * 0.5;
            if turns[i] > 18.0f32.to_radians()
                && turns[i] > neighbor_avg * 2.2 + 4.0f32.to_radians()
            {
                corner[i] = true;
            }
        }
    }
    let mut out = points.to_vec();
    for i in half..n - half {
        let near_corner = (i.saturating_sub(half)..=(i + half).min(n - 1)).any(|j| corner[j]);
        if near_corner {
            continue;
        }
        let (mut sx, mut sy) = (0.0f32, 0.0f32);
        for (k, c) in coeffs.iter().enumerate() {
            let p = points[i + k - half];
            sx += p.x * c;
            sy += p.y * c;
        }
        out[i] = Point::new(sx, sy);
    }
    out
}

#[derive(Clone, Debug)]
struct ContourData {
    contour: Vec<Point>,
    fourier: Vec<f32>,
    radial: Vec<f32>,
    turning: Vec<f32>,
}

#[derive(Clone, Debug)]
struct PreparedInput {
    raw: Vec<Point>,
    /// Raw contour (preserves crisp polygon corners).
    primary: ContourData,
    /// Savitzky-Golay denoised contour, evaluated as an alternative hypothesis
    /// in medium/ultra modes (helps rough curves without rounding crisp shapes).
    alt: Option<ContourData>,
    closed: bool,
    diag: f32,
    sharp_turns: usize,
    solidity: f32,
    path_len: f32,
}

fn make_contour_data(points: &[Point], closed: bool) -> Option<ContourData> {
    let contour = if closed {
        let mut loop_pts = points.to_vec();
        if loop_pts.len() > 4 {
            loop_pts.pop();
        }
        if loop_pts.len() < 4 {
            return None;
        }
        resample_polyline(&loop_pts, 64, true)
    } else {
        resample_polyline(points, 48, false)
    };
    if contour.len() < 4 {
        return None;
    }
    let fourier = dft_magnitudes(&contour, 12);
    let radial = radial_profile_of(&contour, 24);
    let turning = turning_histogram_of(&contour, closed, 12);
    Some(ContourData {
        contour,
        fourier,
        radial,
        turning,
    })
}

fn prepare_input(points: &[Point], power: ShapePower) -> Option<PreparedInput> {
    let raw = clean_points(points);
    if raw.len() < 4 {
        return None;
    }
    let bb = bounds(&raw)?;
    let diag = (bb.w * bb.w + bb.h * bb.h).sqrt();
    if diag < 8.0 {
        return None;
    }
    let path_len = polyline_length(&raw);
    if path_len < 12.0 {
        return None;
    }
    // Savitzky-Golay tremor filter. It is evaluated as an alternative contour
    // rather than replacing the raw contour, so crisp polygons keep sharp
    // corners while noisy sketches benefit from denoising.
    let smoothed = savgol_smooth_plain(&raw, power);
    let start = raw[0];
    let end = *raw.last()?;
    let end_dist = dist(start, end);
    let close_ratio = match power {
        ShapePower::Light => 0.10,
        ShapePower::Medium => 0.18,
        ShapePower::Ultra => 0.30,
    };
    let close_tol = (diag * close_ratio).max(match power {
        ShapePower::Light => 6.0,
        _ => 10.0,
    });
    let closed = raw.len() >= 6 && end_dist <= close_tol && path_len > diag * 1.05;
    let primary = make_contour_data(&raw, closed)?;
    let alt = if power != ShapePower::Light {
        make_contour_data(&smoothed, closed)
    } else {
        None
    };
    // Count sharp turns on the denoised contour when available: dense tremor
    // on a legitimate open shape must not make it look like handwriting.
    let sharp_source = alt.as_ref().unwrap_or(&primary);
    let (sharp_turns, _) = count_sharp_turns(&sharp_source.contour, closed);
    let solidity = if closed {
        polyline_solidity(&primary.contour)
    } else {
        0.0
    };
    Some(PreparedInput {
        raw,
        primary,
        alt,
        closed,
        diag,
        sharp_turns,
        solidity,
        path_len,
    })
}

fn resample_polyline(points: &[Point], n: usize, closed: bool) -> Vec<Point> {
    if points.is_empty() {
        return Vec::new();
    }
    if points.len() == 1 || n == 0 {
        return vec![points[0]; n];
    }
    let mut ext: Vec<Point> = points.to_vec();
    if closed {
        ext.push(points[0]);
    }
    let mut cum = Vec::with_capacity(ext.len());
    cum.push(0.0f64);
    for w in ext.windows(2) {
        let d = w[0].distance(w[1]) as f64;
        cum.push(cum.last().copied().unwrap_or(0.0) + d);
    }
    let total = *cum.last().unwrap_or(&0.0);
    if total < 1e-6 {
        return vec![points[0]; n];
    }
    let mut out = Vec::with_capacity(n);
    let denom = if closed {
        n
    } else {
        n.saturating_sub(1).max(1)
    };
    let mut seg = 0usize;
    for i in 0..n {
        let target = total * i as f64 / denom as f64;
        while seg + 2 < ext.len() && cum[seg + 1] < target {
            seg += 1;
        }
        let span = (cum[seg + 1] - cum[seg]).max(1e-9);
        let t = ((target - cum[seg]) / span).clamp(0.0, 1.0) as f32;
        out.push(ext[seg].lerp(ext[seg + 1], t));
    }
    out
}

fn contour_centroid(points: &[Point]) -> Point {
    let (mut sx, mut sy) = (0f64, 0f64);
    for p in points {
        sx += p.x as f64;
        sy += p.y as f64;
    }
    let n = points.len().max(1) as f64;
    Point::new((sx / n) as f32, (sy / n) as f32)
}

fn contour_rms(points: &[Point], center: Point) -> f32 {
    if points.is_empty() {
        return 0.0;
    }
    let sum: f64 = points
        .iter()
        .map(|p| {
            let dx = (p.x - center.x) as f64;
            let dy = (p.y - center.y) as f64;
            dx * dx + dy * dy
        })
        .sum();
    (sum / points.len() as f64).sqrt() as f32
}

fn dft_magnitudes(points: &[Point], k: usize) -> Vec<f32> {
    let c = contour_centroid(points);
    let rms = contour_rms(points, c).max(1e-4);
    let norm: Vec<Point> = points
        .iter()
        .map(|p| Point::new((p.x - c.x) / rms, (p.y - c.y) / rms))
        .collect();
    let n = norm.len().max(1) as f32;
    let mut out = Vec::with_capacity(k);
    for f in 1..=k {
        let (mut re, mut im) = (0f64, 0f64);
        for (i, p) in norm.iter().enumerate() {
            let a = -TAU as f64 * f as f64 * i as f64 / n as f64;
            let (sin, cos) = a.sin_cos();
            re += p.x as f64 * cos - p.y as f64 * sin;
            im += p.x as f64 * sin + p.y as f64 * cos;
        }
        out.push(((re * re + im * im).sqrt() / n as f64) as f32);
    }
    out
}

fn radial_profile_of(points: &[Point], bins: usize) -> Vec<f32> {
    let c = contour_centroid(points);
    let rms = contour_rms(points, c).max(1e-4);
    let mut sums = vec![0.0f32; bins];
    let mut counts = vec![0u32; bins];
    for p in points {
        let dx = p.x - c.x;
        let dy = p.y - c.y;
        let a = dy.atan2(dx);
        let idx = (((a + PI) / TAU) * bins as f32).floor() as i32;
        let idx = idx.clamp(0, bins as i32 - 1) as usize;
        let r = (dx * dx + dy * dy).sqrt() / rms;
        sums[idx] += r;
        counts[idx] += 1;
    }
    sums.iter()
        .zip(counts.iter())
        .map(|(s, n)| if *n > 0 { s / *n as f32 } else { 0.0 })
        .collect()
}

fn turning_histogram_of(points: &[Point], closed: bool, bins: usize) -> Vec<f32> {
    let mut hist = vec![0.0f32; bins];
    let n = points.len();
    let span = if closed { 3usize } else { 2usize };
    if n < 2 * span + 1 {
        return hist;
    }
    let mut add_turn = |a: Point, b: Point, c: Point| {
        let v1 = b.sub(a);
        let v2 = c.sub(b);
        let l1 = v1.length();
        let l2 = v2.length();
        if l1 < 1e-6 || l2 < 1e-6 {
            return;
        }
        let dot = ((v1.x * v2.x + v1.y * v2.y) / (l1 * l2)).clamp(-1.0, 1.0);
        let turn = dot.acos();
        let idx = ((turn / PI) * bins as f32).floor() as usize;
        hist[idx.min(bins - 1)] += turn;
    };
    if closed {
        for i in 0..n {
            add_turn(
                points[(i + n - span) % n],
                points[i],
                points[(i + span) % n],
            );
        }
    } else {
        for i in span..n - span {
            add_turn(points[i - span], points[i], points[i + span]);
        }
    }
    let total: f32 = hist.iter().sum();
    if total > 1e-6 {
        for v in &mut hist {
            *v /= total;
        }
    }
    hist
}

fn count_sharp_turns(points: &[Point], closed: bool) -> (usize, f32) {
    let n = points.len();
    if n < 3 {
        return (0, 0.0);
    }
    let count = if closed { n } else { n - 2 };
    let mut sharp = 0usize;
    let mut max_turn = 0.0f32;
    for i in 0..count {
        let (a, b, c) = if closed {
            (points[(i + n - 1) % n], points[i], points[(i + 1) % n])
        } else {
            (points[i], points[i + 1], points[i + 2])
        };
        let turn = turn_angle(a, b, c);
        max_turn = max_turn.max(turn);
        if turn >= 42.0f32.to_radians() {
            sharp += 1;
        }
    }
    (sharp, max_turn)
}

/// Area / convex-hull-area ratio: 1 for convex shapes, lower for shapes with
/// concavities (cloud, heart, crescent, stars, …).
fn polyline_solidity(points: &[Point]) -> f32 {
    if points.len() < 4 {
        return 1.0;
    }
    let area = polygon_area(points);
    let hull = convex_hull(points);
    let hull_area = polygon_area(&hull);
    if hull_area < 1e-4 {
        return 1.0;
    }
    (area / hull_area).clamp(0.0, 1.0)
}

fn apply_corner_evidence(
    candidates: &mut [ShapeCandidate],
    catalog: &ShapeCatalog,
    prep: &PreparedInput,
    power: ShapePower,
) {
    if !prep.closed {
        return;
    }
    let solidity_weight = match power {
        ShapePower::Light => 0.12,
        ShapePower::Medium => 0.16,
        ShapePower::Ultra => 0.16,
    };
    for c in candidates.iter_mut() {
        let Some(entry) = catalog.get(&c.shape_id) else {
            continue;
        };
        if !entry.closed {
            continue;
        }
        let tpl = resample_polyline(&entry.outline, 64, true);
        let tpl_sol = polyline_solidity(&tpl);
        let sol_sim = (-((prep.solidity - tpl_sol) / 0.10).powi(2)).exp();
        let sol_factor = (1.0 - solidity_weight) + solidity_weight * sol_sim;
        c.confidence = (c.confidence * sol_factor).clamp(0.0, 1.0);
    }
}

/// Signature / handwriting protection heuristic: open strokes with many sharp
/// direction changes relative to their size are treated as text-like. Known
/// shape templates can still override this when their confidence is high.
fn looks_like_text(prep: &PreparedInput) -> bool {
    if prep.closed {
        return false;
    }
    let complexity = prep.path_len / prep.diag.max(1e-3);
    prep.sharp_turns >= 6 && complexity > 2.2
}

// ---------------------------------------------------------------------------
// Template matching: rotation/scale/translation-invariant complex Procrustes
// ---------------------------------------------------------------------------

struct TemplateMatch {
    entry_idx: usize,
    shape_id: String,
    score: f32,
    turn_corr: f32,
    geometry: ShapeGeometry,
}

/// A smooth circle/ellipse that merely carries tremor noise can produce weak
/// random corner correlations for high-order regular polygons. When a smooth
/// curve hypothesis is competitive, require real corner evidence before
/// letting a heptagon…dodecagon/Reuleaux hypothesis outrank it.
fn prefer_curve_over_noisy_polygon(
    candidates: &mut [ShapeCandidate],
    turn_corr: &std::collections::HashMap<String, f32>,
) {
    let smooth_best = candidates
        .iter()
        .filter(|c| matches!(c.shape_id.as_str(), "circle" | "ellipse"))
        .map(|c| c.confidence)
        .fold(0.0f32, f32::max);
    if smooth_best <= 0.0 {
        return;
    }
    for c in candidates.iter_mut() {
        if !matches!(
            c.shape_id.as_str(),
            "heptagon"
                | "octagon"
                | "nonagon"
                | "decagon"
                | "hendecagon"
                | "dodecagon"
                | "reuleaux_polygon"
                | "chamfered_rectangle"
        ) {
            continue;
        }
        if smooth_best < c.confidence - 0.05 {
            continue;
        }
        let tc = turn_corr.get(&c.shape_id).copied().unwrap_or(0.0);
        if tc < 0.58 {
            let evidence = ((tc - 0.20) / 0.80).clamp(0.0, 1.0);
            c.confidence *= 0.85 + 0.15 * evidence;
        }
    }
}

fn cosine_sim(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 1.0;
    }
    let (mut dot, mut na, mut nb) = (0f64, 0f64, 0f64);
    for i in 0..n {
        dot += a[i] as f64 * b[i] as f64;
        na += a[i] as f64 * a[i] as f64;
        nb += b[i] as f64 * b[i] as f64;
    }
    if na < 1e-12 && nb < 1e-12 {
        return 1.0;
    }
    if na < 1e-12 || nb < 1e-12 {
        return 0.0;
    }
    (dot / (na.sqrt() * nb.sqrt())).clamp(0.0, 1.0) as f32
}

fn turning_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    // Blur both histograms across adjacent bins: hand wobble spreads a
    // circle's curvature across neighbouring angle bins, while a polygon's
    // multi-bin corner signature stays clearly different.
    let n = a.len();
    let blur = |v: &[f32]| -> Vec<f32> {
        (0..n)
            .map(|i| {
                let prev = v[(i + n - 1) % n];
                let next = v[(i + 1) % n];
                prev * 0.25 + v[i] * 0.5 + next * 0.25
            })
            .collect()
    };
    let (ba, bb) = (blur(a), blur(b));
    let diff: f32 = ba.iter().zip(bb.iter()).map(|(x, y)| (x - y).abs()).sum();
    (1.0 - 0.5 * diff).clamp(0.0, 1.0)
}

fn symmetry_similarity(radial: &[f32], entry: &super::shape_catalog::CatalogEntry) -> f32 {
    let order = entry.descriptors.rotational_order as usize;
    let bins = radial.len();
    if bins == 0 {
        return 0.5;
    }
    let mean = radial.iter().sum::<f32>() / bins as f32;
    if mean < 1e-4 {
        return 0.0;
    }
    let var = radial
        .iter()
        .map(|r| {
            let d = *r - mean;
            d * d
        })
        .sum::<f32>()
        / bins as f32;
    let cv = var.sqrt() / mean;
    if cv < 0.02 {
        // After whitening, a circle/ellipse has a constant radial profile:
        // it satisfies any rotational symmetry order.
        return 1.0;
    }
    if order == 0 {
        // Circle-like: radial profile should be nearly constant.
        return (1.0 - cv * 1.8).clamp(0.0, 1.0);
    }
    if order < 2 {
        return 0.65;
    }
    // Circular autocorrelation of the radial profile at the symmetry step
    // (fractional lag for orders that do not divide the bin count evenly).
    let lag = bins as f32 / order as f32;
    let mean = radial.iter().sum::<f32>() / bins as f32;
    let sample = |idx: f32| -> f32 {
        let base = idx.floor();
        let frac = idx - base;
        let i0 = (base as i32).rem_euclid(bins as i32) as usize;
        let i1 = (i0 + 1) % bins;
        radial[i0] * (1.0 - frac) + radial[i1] * frac
    };
    let (mut num, mut den) = (0f64, 0f64);
    for (i, r) in radial.iter().enumerate().take(bins) {
        let a = *r - mean;
        let b = sample(i as f32 + lag) - mean;
        num += (a * b) as f64;
        den += (a * a) as f64;
    }
    let corr = if den > 1e-9 { (num / den) as f32 } else { 0.0 };
    ((corr - 0.15) / 0.75).clamp(0.0, 1.0)
}

/// Radial-profile cosine similarity maximised over circular bin shifts, so the
/// radial descriptor comparison is rotation invariant (the profile is binned
/// in the stroke's own orientation).
fn radial_similarity_rot_invariant(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 1.0;
    }
    let mut best = 0.0f32;
    for shift in 0..n {
        let shifted: Vec<f32> = (0..n).map(|i| a[(i + shift) % n]).collect();
        best = best.max(cosine_sim(&shifted, b));
    }
    best
}

fn user_weights(algo: ShapeAlgorithm) -> FeatureWeights {
    match algo {
        ShapeAlgorithm::Geometric => FeatureWeights {
            contour: 0.60,
            radial: 0.06,
            turning: 0.16,
            symmetry: 0.04,
            topology: 0.06,
            edge: 0.06,
            prior: 0.02,
        },
        ShapeAlgorithm::VectorInvariant => FeatureWeights {
            contour: 0.36,
            radial: 0.20,
            turning: 0.18,
            symmetry: 0.09,
            topology: 0.05,
            edge: 0.09,
            prior: 0.03,
        },
        ShapeAlgorithm::MultiCandidate => FeatureWeights {
            contour: 0.38,
            radial: 0.18,
            turning: 0.17,
            symmetry: 0.07,
            topology: 0.05,
            edge: 0.08,
            prior: 0.07,
        },
    }
}

struct ProcrustesFit {
    rms_rel: f32,
    chamfer_rel: f32,
    aspect_penalty: f32,
    /// Pearson correlation of the aligned windowed curvature profiles
    /// (input vs template). High for an n-gon whose corners coincide with the
    /// template vertices; ~0 for a smooth template or mismatched corner count.
    turn_corr: f32,
    angle: f32,
    geometry_pts: Vec<Point>,
}

/// Windowed turning-angle profile used for corner-structure correlation.
fn curvature_profile(points: &[Point], closed: bool) -> Vec<f32> {
    let n = points.len();
    if n < 5 {
        return vec![0.0; n];
    }
    let mut denoised = points.to_vec();
    {
        let src = points;
        if closed {
            for i in 0..n {
                let prev = src[(i + n - 1) % n];
                let next = src[(i + 1) % n];
                denoised[i] = Point::new(
                    (prev.x + 2.0 * src[i].x + next.x) * 0.25,
                    (prev.y + 2.0 * src[i].y + next.y) * 0.25,
                );
            }
        } else {
            for i in 1..n - 1 {
                let prev = src[i - 1];
                let next = src[i + 1];
                denoised[i] = Point::new(
                    (prev.x + 2.0 * src[i].x + next.x) * 0.25,
                    (prev.y + 2.0 * src[i].y + next.y) * 0.25,
                );
            }
        }
    }
    let span = if n >= 16 { 2 } else { 1 };
    let mut turns = vec![0.0f32; n];
    if closed {
        for i in 0..n {
            turns[i] = turn_angle(
                denoised[(i + n - span) % n],
                denoised[i],
                denoised[(i + span) % n],
            );
        }
    } else {
        for i in span..n - span {
            turns[i] = turn_angle(denoised[i - span], denoised[i], denoised[i + span]);
        }
    }
    turns
}

fn pearson_corr(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n < 4 {
        return 0.0;
    }
    let ma = a.iter().take(n).sum::<f32>() / n as f32;
    let mb = b.iter().take(n).sum::<f32>() / n as f32;
    let (mut num, mut da, mut db) = (0f32, 0f32, 0f32);
    for i in 0..n {
        let x = a[i] - ma;
        let y = b[i] - mb;
        num += x * y;
        da += x * x;
        db += y * y;
    }
    if da < 1e-9 || db < 1e-9 {
        return 0.0;
    }
    (num / (da * db).sqrt()).clamp(-1.0, 1.0)
}

fn profile_cv(p: &[f32]) -> f32 {
    if p.is_empty() {
        return 0.0;
    }
    let mean = p.iter().sum::<f32>() / p.len() as f32;
    if mean.abs() < 1e-6 {
        return 0.0;
    }
    let var = p.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / p.len() as f32;
    var.sqrt() / mean.abs()
}

/// Symmetric chamfer distance (average nearest-point distance in both
/// directions) between the aligned geometry and the input contour, normalized
/// by the input RMS radius. Unlike point-order residuals it tolerates a
/// different drawing order, start point, stroke overlap or slightly different
/// traversal of composite shapes (ring, cube, torus, …).
fn polyline_chamfer_rel(geom: &[Point], input: &[Point], closed: bool, rms_input: f32) -> f32 {
    if geom.is_empty() || input.is_empty() || rms_input < 1e-4 {
        return 1.0;
    }
    let mut sum_g = 0.0f64;
    for p in geom {
        let d = if closed {
            distance_point_polyline_closed(*p, input)
        } else {
            distance_point_polyline_open(*p, input)
        };
        sum_g += d as f64;
    }
    let mut sum_i = 0.0f64;
    for p in input {
        let d = if closed {
            distance_point_polyline_closed(*p, geom)
        } else {
            distance_point_polyline_open(*p, geom)
        };
        sum_i += d as f64;
    }
    let mean = 0.5 * (sum_g / geom.len() as f64 + sum_i / input.len() as f64);
    (mean / rms_input as f64) as f32
}

/// Optimal alignment between a catalogue template and an arbitrary contour:
/// rotation, translation, cyclic shift / reversal for closed strokes, an
/// optional bounded anisotropic scale (hand drawings rarely keep exact
/// canonical proportions) plus a chamfer check.
fn procrustes_fit(
    entry: &super::shape_catalog::CatalogEntry,
    input_pts: &[Point],
    aspect_flex: f32,
) -> Option<ProcrustesFit> {
    // Re-sample the canonical template uniformly so any sampling density in
    // the stored base matches the uniformly resampled input contour.
    let t_n = if entry.closed { 64 } else { 48 };
    let t_pts = resample_polyline(&entry.outline, t_n, entry.closed);
    let n = t_pts.len().min(input_pts.len());
    if n < 8 {
        return None;
    }
    let t_center = contour_centroid(&t_pts);
    let t_rms = contour_rms(&t_pts, t_center).max(1e-4);
    let template: Vec<Point> = t_pts
        .iter()
        .take(n)
        .map(|p| Point::new((p.x - t_center.x) / t_rms, (p.y - t_center.y) / t_rms))
        .collect();
    let b_center = contour_centroid(input_pts);
    let input: Vec<Point> = input_pts
        .iter()
        .take(n)
        .map(|p| Point::new(p.x - b_center.x, p.y - b_center.y))
        .collect();
    let sb: f64 = input
        .iter()
        .map(|p| p.x as f64 * p.x as f64 + p.y as f64 * p.y as f64)
        .sum();
    if sb < 1e-6 {
        return None;
    }
    let shifts = if entry.closed { n } else { 1 };
    let mut best_c2 = -1.0f64;
    let mut best_shift = 0usize;
    let mut best_rev = false;
    let mut best_c = (0.0f64, 0.0f64);
    for rev in [false, true] {
        for shift in 0..shifts {
            let (mut cre, mut cim) = (0f64, 0f64);
            for (i, b) in input.iter().enumerate().take(n) {
                let ai = if rev {
                    (shift + n - (i % n)) % n
                } else {
                    (shift + i) % n
                };
                let a = template[ai];
                cre += b.x as f64 * a.x as f64 + b.y as f64 * a.y as f64;
                cim += b.y as f64 * a.x as f64 - b.x as f64 * a.y as f64;
            }
            let c2 = cre * cre + cim * cim;
            if c2 > best_c2 {
                best_c2 = c2;
                best_shift = shift;
                best_rev = rev;
                best_c = (cre, cim);
            }
        }
    }
    if !best_c2.is_finite() || best_c2 <= 1e-12 {
        return None;
    }
    let perm = |i: usize| -> usize {
        if best_rev {
            (best_shift + n - (i % n)) % n
        } else {
            (best_shift + i) % n
        }
    };
    let sa = n as f64;
    let uniform_resid = (sb - best_c2 / sa).max(0.0);
    let best_rms = (uniform_resid / sb).sqrt() as f32;
    // Orientation reported for symmetry/prior purposes always comes from the
    // uniform fit: an affine transform of a rotationally symmetric template
    // has a gauge ambiguity (rotation can hide inside the matrix).
    let angle = (best_c.1).atan2(best_c.0) as f32;
    let uniform_scale = best_c2.sqrt() / sa;
    let (sin_u, cos_u) = angle.sin_cos();
    let uniform_w = [
        uniform_scale * cos_u as f64,
        -uniform_scale * sin_u as f64,
        uniform_scale * sin_u as f64,
        uniform_scale * cos_u as f64,
    ];
    let rms_input = (sb / n as f64).sqrt() as f32;
    let rms_input_f64 = rms_input as f64;

    // Bounded affine refinement: W maps canonical template coordinates to
    // centred input coordinates, with the singular-value ratio clamped to
    // `aspect_flex`. Hand drawings are rarely similar copies of the canonical
    // shape — anisotropic scaling and shear are common — so a rigid similarity
    // fit unfairly penalises polygons (a sheared dodecagon looked less like a
    // dodecagon than a circle).
    let flex = aspect_flex.max(1.0001);
    let t00: f64 = template.iter().map(|p| (p.x * p.x) as f64).sum();
    let t01: f64 = template.iter().map(|p| (p.x * p.y) as f64).sum();
    let t11: f64 = template.iter().map(|p| (p.y * p.y) as f64).sum();
    let det_t = t00 * t11 - t01 * t01;
    let mut aspect_ratio_used = 1.0f32;
    let mut w00 = uniform_w[0];
    let mut w01 = uniform_w[1];
    let mut w10 = uniform_w[2];
    let mut w11 = uniform_w[3];
    if flex > 1.001 && det_t > 1e-6 {
        // Initial affine solve from the uniform-fit point correspondence.
        let (mut s00, mut s01, mut s10, mut s11) = (0f64, 0f64, 0f64, 0f64);
        for (i, b) in input.iter().enumerate().take(n) {
            let a = template[perm(i)];
            s00 += b.x as f64 * a.x as f64;
            s01 += b.x as f64 * a.y as f64;
            s10 += b.y as f64 * a.x as f64;
            s11 += b.y as f64 * a.y as f64;
        }
        let m00 = (s00 * t11 - s01 * t01) / det_t;
        let m01 = (s01 * t00 - s00 * t01) / det_t;
        let m10 = (s10 * t11 - s11 * t01) / det_t;
        let m11 = (s11 * t00 - s10 * t01) / det_t;
        if let Some((w, ratio)) =
            clamp_affine_matrix(m00, m01, m10, m11, flex, &template, rms_input_f64)
        {
            w00 = w[0];
            w01 = w[1];
            w10 = w[2];
            w11 = w[3];
            aspect_ratio_used = ratio;
        }
    }

    let aspect_penalty = if flex > 1.0001 && aspect_ratio_used > 1.0001 {
        ((aspect_ratio_used.ln() / flex.ln()).clamp(0.0, 1.0)).powi(2)
    } else {
        0.0
    };

    // ICP refinement against the input polyline: nearest-point correspondences
    // are invariant to nonuniform drawing speed / anisotropic edge stretch,
    // which uniform arc-length sampling cannot represent (open composite
    // shapes such as flags and brackets benefit the most).
    let geom_of = |w: [f64; 4]| -> Vec<Point> {
        template
            .iter()
            .map(|a| {
                Point::new(
                    (w[0] * a.x as f64 + w[1] * a.y as f64) as f32,
                    (w[2] * a.x as f64 + w[3] * a.y as f64) as f32,
                )
            })
            .collect()
    };
    let mut best_w = [w00, w01, w10, w11];
    let mut geom_centered = geom_of(best_w);
    let mut best_nearest = outline_rms_rel(&input, &geom_centered, entry.closed, rms_input_f64);
    // De-stretched re-parameterisation: map the input contour back through the
    // current inverse affine into the canonical template frame, resample it
    // uniformly there (restoring the template's arc-length speed), and return
    // the matching points in the original frame. This aligns corners exactly
    // even when anisotropic scaling changed the sides' relative lengths.
    let canonical_targets = |w: [f64; 4]| -> Option<Vec<Point>> {
        let det = w[0] * w[3] - w[1] * w[2];
        if det.abs() < 1e-9 {
            return None;
        }
        let inv = [w[3] / det, -w[1] / det, -w[2] / det, w[0] / det];
        let transformed: Vec<Point> = input
            .iter()
            .map(|p| {
                Point::new(
                    (inv[0] * p.x as f64 + inv[1] * p.y as f64) as f32,
                    (inv[2] * p.x as f64 + inv[3] * p.y as f64) as f32,
                )
            })
            .collect();
        let m = input.len();
        // Breakpoint arrays in canonical frame (`vc`) and original input
        // frame (`qc`), ordered along the traversal starting at template[0].
        let mut vc: Vec<Point> = Vec::with_capacity(m + 2);
        let mut qc: Vec<Point> = Vec::with_capacity(m + 2);
        if entry.closed {
            if m < 4 {
                return None;
            }
            let start_ref = template[0];
            // Find nearest segment on transformed input.
            let mut best_seg = 0usize;
            let mut best_t = 0.0f32;
            let mut best_d = f32::INFINITY;
            for i in 0..m {
                let a = transformed[i];
                let b = transformed[(i + 1) % m];
                let q = closest_point_on_segment(start_ref, a, b);
                let d = (q.x - start_ref.x).powi(2) + (q.y - start_ref.y).powi(2);
                if d < best_d {
                    best_d = d;
                    best_seg = i;
                    let ab = b.sub(a);
                    let len2 = ab.x * ab.x + ab.y * ab.y;
                    best_t = if len2 > 1e-12 {
                        (((start_ref.x - a.x) * ab.x + (start_ref.y - a.y) * ab.y) / len2)
                            .clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                }
            }
            let ia = best_seg;
            let ib = (best_seg + 1) % m;
            let start_v = transformed[ia].lerp(transformed[ib], best_t);
            let start_q = input[ia].lerp(input[ib], best_t);
            if best_rev {
                // Traverse the input contour backwards when the uniform fit
                // paired the template in reverse order.
                vc.push(start_v);
                qc.push(start_q);
                vc.push(transformed[ia]);
                qc.push(input[ia]);
                for step in 1..m {
                    let idx = (ia + m - step) % m;
                    vc.push(transformed[idx]);
                    qc.push(input[idx]);
                }
                vc.push(start_v);
                qc.push(start_q);
            } else {
                vc.push(start_v);
                qc.push(start_q);
                vc.push(transformed[ib]);
                qc.push(input[ib]);
                for step in 2..m {
                    let idx = (ib + step - 1) % m;
                    vc.push(transformed[idx]);
                    qc.push(input[idx]);
                }
                vc.push(start_v);
                qc.push(start_q);
            }
        } else {
            vc = transformed.clone();
            qc = input.clone();
        }
        // Cumulative arc length in canonical frame.
        let mut cum = Vec::with_capacity(vc.len());
        let mut total = 0.0f64;
        cum.push(0.0f64);
        for i in 0..vc.len().saturating_sub(1) {
            let d = (vc[i + 1].x - vc[i].x) as f64;
            let e = (vc[i + 1].y - vc[i].y) as f64;
            total += (d * d + e * e).sqrt();
            cum.push(total);
        }
        if total < 1e-6 {
            return None;
        }
        let denom = if entry.closed {
            n as f64
        } else {
            (n as f64 - 1.0).max(1.0)
        };
        let mut out = Vec::with_capacity(n);
        let mut seg = 0usize;
        for i in 0..n {
            let target = total * i as f64 / denom;
            while seg + 2 < cum.len() && cum[seg + 1] < target {
                seg += 1;
            }
            let span = (cum[seg + 1] - cum[seg]).max(1e-12);
            let t = ((target - cum[seg]) / span).clamp(0.0, 1.0) as f32;
            out.push(qc[seg].lerp(qc[seg + 1], t));
        }
        Some(out)
    };
    if flex > 1.001 && det_t > 1e-6 {
        for _ in 0..5 {
            let Some(targets) = canonical_targets(best_w) else {
                break;
            };
            let (mut s00, mut s01, mut s10, mut s11) = (0f64, 0f64, 0f64, 0f64);
            for (j, a) in template.iter().enumerate() {
                let p = targets[j];
                s00 += p.x as f64 * a.x as f64;
                s01 += p.x as f64 * a.y as f64;
                s10 += p.y as f64 * a.x as f64;
                s11 += p.y as f64 * a.y as f64;
            }
            let w00n = (s00 * t11 - s01 * t01) / det_t;
            let w01n = (s01 * t00 - s00 * t01) / det_t;
            let w10n = (s10 * t11 - s11 * t01) / det_t;
            let w11n = (s11 * t00 - s10 * t01) / det_t;
            let Some((w, _ratio)) =
                clamp_affine_matrix(w00n, w01n, w10n, w11n, flex, &template, rms_input_f64)
            else {
                break;
            };
            let cand_geom = geom_of(w);
            let cand_rms = outline_rms_rel(&input, &cand_geom, entry.closed, rms_input_f64);
            if cand_rms + 1e-6 < best_nearest {
                best_nearest = cand_rms;
                best_w = w;
                geom_centered = cand_geom;
            } else {
                break;
            }
        }
        let _ = (&mut w00, &mut w01, &mut w10, &mut w11);
    }
    let geometry_pts: Vec<Point> = geom_centered
        .iter()
        .map(|p| Point::new(p.x + b_center.x, p.y + b_center.y))
        .collect();
    let rms_rel = best_nearest.min(best_rms.min(1.5));
    let chamfer_rel = polyline_chamfer_rel(&geom_centered, &input, entry.closed, rms_input);
    // Corner-structure correlation: compare windowed curvature along the
    // aligned correspondence. Smooth templates (circle, ellipse) have a nearly
    // constant profile and are skipped so random noise cannot earn corner credit.
    let tpl_turns = curvature_profile(&t_pts, entry.closed);
    let tpl_cv = profile_cv(&tpl_turns);
    let turn_corr = if tpl_cv >= 0.12 {
        let inp_turns = curvature_profile(input_pts, entry.closed);
        // A perfectly smooth contour has a constant curvature profile: its
        // negligible floating-point variance must never produce a spurious
        // correlation with a polygon template.
        if profile_cv(&inp_turns) < 0.12 {
            0.0
        } else {
            // Refine the cyclic phase within a few samples: arc-length
            // distortion shifts corner positions slightly relative to uniform
            // sampling.
            let max_shift = if entry.closed { 4i32 } else { 0i32 };
            let base_shift = best_shift as i32;
            let mut best_corr = -2.0f32;
            for d in -max_shift..=max_shift {
                let sh = (base_shift + d).rem_euclid(n as i32) as usize;
                let aligned: Vec<f32> = (0..n)
                    .map(|i| {
                        let ai = if best_rev {
                            (sh + n - (i % n)) % n
                        } else {
                            (sh + i) % n
                        };
                        tpl_turns[ai]
                    })
                    .collect();
                best_corr = best_corr.max(pearson_corr(&inp_turns[..n], &aligned));
            }
            best_corr
        }
    } else {
        0.0
    };
    let _ = &best_w;
    Some(ProcrustesFit {
        rms_rel,
        chamfer_rel,
        aspect_penalty,
        turn_corr,
        angle,
        geometry_pts,
    })
}

/// Closest point on one segment (clamped projection).
fn closest_point_on_segment(p: Point, a: Point, b: Point) -> Point {
    let ab = b.sub(a);
    let len2 = ab.x * ab.x + ab.y * ab.y;
    if len2 < 1e-12 {
        return a;
    }
    let t = (((p.x - a.x) * ab.x + (p.y - a.y) * ab.y) / len2).clamp(0.0, 1.0);
    Point::new(a.x + ab.x * t, a.y + ab.y * t)
}

/// Closest point on an open or closed polyline.
fn closest_point_on_polyline(p: Point, pts: &[Point], closed: bool) -> Point {
    if pts.is_empty() {
        return p;
    }
    if pts.len() == 1 {
        return pts[0];
    }
    let mut best = pts[0];
    let mut best_d = f32::INFINITY;
    let segs = if closed { pts.len() } else { pts.len() - 1 };
    for i in 0..segs {
        let a = pts[i];
        let b = if i + 1 == pts.len() {
            pts[0]
        } else {
            pts[i + 1]
        };
        let q = closest_point_on_segment(p, a, b);
        let d = (q.x - p.x).powi(2) + (q.y - p.y).powi(2);
        if d < best_d {
            best_d = d;
            best = q;
        }
    }
    best
}

/// Clamp a 2x2 affine matrix to a maximum singular-value ratio while keeping
/// its geometric mean scale matched to the input RMS radius. Returns
/// `(matrix, used_ratio)` or `None` for reflection/degenerate matrices.
fn clamp_affine_matrix(
    mut w00: f64,
    mut w01: f64,
    mut w10: f64,
    mut w11: f64,
    flex: f32,
    template: &[Point],
    rms_input: f64,
) -> Option<([f64; 4], f32)> {
    let det = w00 * w11 - w01 * w10;
    if !det.is_finite() || det <= 1e-9 {
        return None;
    }
    let qa = w00 * w00 + w10 * w10;
    let qb = w00 * w01 + w10 * w11;
    let qc = w01 * w01 + w11 * w11;
    let tr = qa + qc;
    let disc = ((qa - qc) * (qa - qc) + 4.0 * qb * qb).sqrt();
    let l1 = 0.5 * (tr + disc);
    let l2 = 0.5 * (tr - disc);
    if l1 <= 1e-12 || l2 <= 1e-12 {
        return None;
    }
    let s1 = l1.sqrt();
    let s2 = l2.sqrt();
    let ratio = (s1 / s2) as f32;
    let mut used_ratio = ratio.max(1.0);
    if ratio > flex && flex > 1.0001 {
        // Re-scale along the singular directions (not uniformly!) so the
        // singular-value ratio becomes exactly `flex` while keeping the
        // polar rotation and the geometric-mean scale.
        let g = (s1 * s2).sqrt();
        let new_s1 = g * (flex as f64).sqrt();
        let new_s2 = g / (flex as f64).sqrt();
        let k1 = new_s1 / s1;
        let k2 = new_s2 / s2;
        let phi = 0.5 * (2.0 * qb).atan2(qa - qc);
        let (sin_p, cos_p) = phi.sin_cos();
        let k00 = k1 * cos_p * cos_p + k2 * sin_p * sin_p;
        let k01 = (k1 - k2) * sin_p * cos_p;
        let k11 = k1 * sin_p * sin_p + k2 * cos_p * cos_p;
        let nw00 = w00 * k00 + w01 * k01;
        let nw01 = w00 * k01 + w01 * k11;
        let nw10 = w10 * k00 + w11 * k01;
        let nw11 = w10 * k01 + w11 * k11;
        w00 = nw00;
        w01 = nw01;
        w10 = nw10;
        w11 = nw11;
        used_ratio = flex;
    }
    // Keep overall scale anchored to the actual input radius: prevents the
    // least-squares/ICP iterations from shrinking the outline onto a segment.
    let mut sum = 0.0f64;
    for a in template {
        let x = w00 * a.x as f64 + w01 * a.y as f64;
        let y = w10 * a.x as f64 + w11 * a.y as f64;
        sum += x * x + y * y;
    }
    let mapped_rms = (sum / template.len().max(1) as f64).sqrt();
    if !mapped_rms.is_finite() || mapped_rms <= 1e-6 || rms_input <= 1e-6 {
        return None;
    }
    let factor = (rms_input / mapped_rms).clamp(0.7, 1.4);
    w00 *= factor;
    w01 *= factor;
    w10 *= factor;
    w11 *= factor;
    Some(([w00, w01, w10, w11], used_ratio))
}

/// RMS distance from the input contour to an aligned geometry polyline,
/// normalized by the input RMS radius. Order/speed-invariant counterpart of
/// the point-correspondence residual.
fn outline_rms_rel(input: &[Point], geom: &[Point], closed: bool, rms_input: f64) -> f32 {
    if input.is_empty() || geom.len() < 2 || rms_input <= 1e-6 {
        return 1.0;
    }
    let mut sum = 0.0f64;
    for p in input {
        let q = closest_point_on_polyline(*p, geom, closed);
        let dx = (q.x - p.x) as f64;
        let dy = (q.y - p.y) as f64;
        sum += dx * dx + dy * dy;
    }
    ((sum / input.len() as f64).sqrt() / rms_input) as f32
}

/// Match one catalogue template against the prepared input. If `contour_override`
/// is supplied (partial / substroke hypotheses), it replaces the input contour.
fn match_entry(
    entry_idx: usize,
    entry: &super::shape_catalog::CatalogEntry,
    prep: &PreparedInput,
    opts: &RecognizeOptions,
    sigma: f32,
    contour_override: Option<&[Point]>,
) -> Option<TemplateMatch> {
    let aspect_flex: f32 = 1.0
        + match opts.power {
            ShapePower::Light => 0.07,
            ShapePower::Medium => 0.24,
            ShapePower::Ultra => 0.45,
        } * match opts.algo {
            ShapeAlgorithm::Geometric => 0.90,
            ShapeAlgorithm::VectorInvariant => 1.0,
            ShapeAlgorithm::MultiCandidate => 1.05,
        };
    // Shapes whose identity is tied to proportions get a tighter stretch limit
    // so e.g. a rounded rectangle cannot morph into an ellipse or circle.
    let aspect_flex = match entry.kind {
        ShapeKind::Circle => aspect_flex.min(1.15),
        ShapeKind::RoundedRectangle => aspect_flex.min(1.14),
        ShapeKind::Rectangle => aspect_flex.max(1.0),
        _ => aspect_flex,
    };
    // Quadrilaterals are affine cousins (square ↔ rhombus ↔ parallelogram):
    // keep their stretch budget tight so affine alignment cannot turn one
    // family member into another. Open polylines get a similarly modest cap
    // so a generic L/hook is not stretched into a chevron.
    let aspect_flex = if (entry.vertices == 4 && entry.closed && entry.kind != ShapeKind::Rectangle)
        || !entry.closed
    {
        aspect_flex.min(1.15)
    } else {
        aspect_flex
    };
    // Evaluate raw contour and (medium/ultra) the Savitzky-Golay denoised
    // contour; keep whichever aligns with the template more closely.
    let (fit, data_owned, data_ref): (ProcrustesFit, Option<ContourData>, &ContourData) =
        if let Some(override_pts) = contour_override {
            let fit = procrustes_fit(entry, override_pts, aspect_flex)?;
            let data = make_contour_data(override_pts, entry.closed)?;
            (fit, Some(data), &prep.primary)
        } else {
            let mut best_fit = procrustes_fit(entry, &prep.primary.contour, aspect_flex)?;
            let mut use_alt = false;
            if let Some(alt) = &prep.alt {
                if let Some(fit2) = procrustes_fit(entry, &alt.contour, aspect_flex) {
                    if fit2.rms_rel < best_fit.rms_rel - 0.004 {
                        best_fit = fit2;
                        use_alt = true;
                    }
                }
            }
            if use_alt {
                (best_fit, None, prep.alt.as_ref().unwrap_or(&prep.primary))
            } else {
                (best_fit, None, &prep.primary)
            }
        };
    let data: &ContourData = data_owned.as_ref().unwrap_or(data_ref);
    let angle = fit.angle;
    // Chamfer rescue: a shape drawn in a different order/start or with partial
    // overlap can still be the same figure. It is enabled for composite closed
    // shapes (ring, cube, torus, cylinder, …); open strokes and ordinary closed
    // outlines use the strict residual so a short hook cannot be absorbed by
    // a line or bracket template by proximity alone.
    let chamfer_rescue = entry.multi.allow_composite && entry.closed;
    let rms_rel = if chamfer_rescue {
        let chamfer_weight = match opts.power {
            ShapePower::Light => 1.30,
            ShapePower::Medium => 1.08,
            ShapePower::Ultra => 0.95,
        };
        fit.rms_rel.min(fit.chamfer_rel * chamfer_weight)
    } else {
        fit.rms_rel
    };
    // Straight open templates are handled precisely by the specialised core
    // (line / arrow). In the template fallback, require the stroke to actually
    // be straight: a line with a short perpendicular hook must stay freehand.
    if matches!(
        entry.kind,
        ShapeKind::Line | ShapeKind::Segment | ShapeKind::Ray
    ) && rms_rel > 0.06
    {
        return None;
    }
    let contour_score = (-(rms_rel / sigma.max(0.02)).powi(2)).exp();
    let fourier_sim = cosine_sim(&data.fourier, &entry.descriptors.fourier_magnitudes);
    let radial_sim =
        radial_similarity_rot_invariant(&data.radial, &entry.descriptors.radial_profile);
    let turning_sim = turning_similarity(&data.turning, &entry.descriptors.turning_histogram);
    let symmetry_sim = symmetry_similarity(&data.radial, entry);
    let topology_sim = 1.0f32;
    let edge_sim = (0.5 * fourier_sim + 0.5 * radial_sim).clamp(0.0, 1.0);
    let prior_sim = (entry.match_priority.min(1.0) * entry.multi.prior.min(1.0)).clamp(0.0, 1.0);
    let weights = match opts.base {
        ShapeBaseId::BaseUserGeometry => user_weights(opts.algo),
        ShapeBaseId::BaseProInvariant => entry.weights[opts.algo.index()],
    };
    let mut score = weights.contour * contour_score
        + weights.radial * radial_sim
        + weights.turning * turning_sim
        + weights.symmetry * symmetry_sim
        + weights.topology * topology_sim
        + weights.edge * edge_sim
        + weights.prior * prior_sim;
    // Algorithm-specific sharpening / smoothing.
    match opts.algo {
        ShapeAlgorithm::Geometric => {
            // Fast geometric analysis trusts the aligned contour & corner
            // turning histogram most; descriptors are only a light tie-breaker.
            let geom = 0.74 * contour_score + 0.16 * turning_sim + 0.10 * topology_sim;
            score = 0.55 * score + 0.45 * geom;
        }
        ShapeAlgorithm::VectorInvariant => {
            // Strict structural invariants: disagreements lower confidence.
            if fourier_sim < 0.70 || radial_sim < 0.55 {
                score *= 0.86;
            }
        }
        ShapeAlgorithm::MultiCandidate => {
            // Wider hypotheses; the base weights already include a prior term.
        }
    }
    // User base tolerance rules: a stricter power gate tightens the contour fit.
    if opts.base == ShapeBaseId::BaseUserGeometry {
        let tol = &entry.tolerances[opts.power.index()];
        let noise_gate = (-(rms_rel / (tol.max_noise * 2.2).max(0.04)).powi(2)).exp();
        score = 0.75 * score + 0.25 * (contour_score.min(noise_gate));
    }
    // Corner-structure agreement: reward templates whose corner/curvature
    // pattern aligns with the stroke. This separates regular n-gons from each
    // other and from smooth curves far more sharply than coarse histograms.
    let corner_bonus = match opts.power {
        ShapePower::Light => 0.04,
        ShapePower::Medium => 0.08,
        ShapePower::Ultra => 0.09,
    };
    let corner_evidence = ((fit.turn_corr - 0.20) / 0.80).clamp(0.0, 1.0);
    score += corner_bonus * corner_evidence;
    // Non-canonical proportions carry a progressive penalty (bounded by the
    // power-dependent flex so identity is never lost).
    score *= 1.0 - 0.10 * fit.aspect_penalty;
    // When the aligned contour fits almost perfectly (sub-1% RMS residual),
    // descriptor binning/rounding artifacts must not cap the confidence below
    // 1.0: an exact template match should always beat an approximate look-alike.
    // The gate uses rms_rel directly so noisy polygons do not get this bonus
    // for merely approximating a circle/ellipse.
    let exact_bonus = (-(rms_rel / 0.012).powi(2)).exp();
    let mut score = score + (1.0 - score) * exact_bonus * 0.92;
    // Orientation prior only for rotationally identical pairs (plus vs X):
    // they differ exclusively by a 45° rotation, so absolute orientation is
    // the only discriminating evidence. Other symmetric shapes keep arbitrary
    // rotation support (a tilted square stays a square).
    if matches!(entry.id.as_str(), "cross_plus" | "cross_x") {
        let quarter = FRAC_PI_2;
        let rot_mod = ((angle + quarter * 0.5).rem_euclid(quarter) - quarter * 0.5).abs();
        let mismatch = rot_mod.min(quarter * 0.5) / (quarter * 0.5);
        score *= 1.0 - 0.22 * mismatch * mismatch;
    }
    let score = score.clamp(0.0, 1.0);

    Some(TemplateMatch {
        entry_idx,
        shape_id: entry.id.clone(),
        score,
        turn_corr: fit.turn_corr,
        geometry: ShapeGeometry::Freeform(fit.geometry_pts),
    })
}

fn apply_confusion_and_history(
    candidates: &mut [ShapeCandidate],
    catalog: &ShapeCatalog,
    opts: &RecognizeOptions,
) {
    // Confusion penalties come from the pro base. In the user base they are
    // not used (only the simple match_priority prior applies).
    if opts.base == ShapeBaseId::BaseProInvariant {
        let snapshot: Vec<(String, f32)> = candidates
            .iter()
            .map(|c| (c.shape_id.clone(), c.confidence))
            .collect();
        for c in candidates.iter_mut() {
            let Some(entry) = catalog.get(&c.shape_id) else {
                continue;
            };
            for (other, penalty) in &entry.confusion_pairs {
                if let Some((_, other_score)) = snapshot.iter().find(|(id, _)| id == other) {
                    // Only the weaker of two confusable hypotheses is
                    // penalised: a strong, specific match must not lose to a
                    // generic look-alike just because both appear plausible.
                    if *other_score >= c.confidence {
                        c.confidence = (c.confidence - penalty * 0.10).max(0.0);
                    }
                }
            }
        }
    }
    // Stroke history bonus (multi_candidate only).
    if opts.algo == ShapeAlgorithm::MultiCandidate && !opts.history.is_empty() {
        for c in candidates.iter_mut() {
            let Some(entry) = catalog.get(&c.shape_id) else {
                continue;
            };
            let window = entry.multi.history_window.max(1);
            if opts
                .history
                .iter()
                .rev()
                .take(window)
                .any(|h| h == &c.shape_id)
            {
                c.confidence = (c.confidence + entry.multi.history_bonus * 0.5).min(1.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Specialised geometric core (backwards-compatible precise primitives)
// ---------------------------------------------------------------------------

fn recognize_core(points: &[Point]) -> Option<RecognizedShape> {
    let raw = clean_points(points);
    if raw.len() < 2 {
        return None;
    }
    let bbox = bounds(&raw)?;
    let diag = (bbox.w * bbox.w + bbox.h * bbox.h).sqrt();
    if diag < 8.0 {
        return None;
    }
    let path_len = polyline_length(&raw);
    if path_len < 12.0 {
        return None;
    }
    let start = raw[0];
    let end = *raw.last()?;
    let end_dist = dist(start, end);
    let close_tol = (diag * 0.18).max(10.0);
    let closed = raw.len() >= 6 && end_dist <= close_tol && path_len > diag * 1.05;

    if !closed {
        if let Some(rec) = recognize_arrow(&raw, diag) {
            return Some(rec);
        }
        if let Some(rec) = recognize_line(&raw) {
            return Some(rec);
        }
        return None;
    }

    // Closed loop: drop the duplicated / nearly-closed endpoint; the closing
    // edge is implicit from the last remaining point back to the first.
    let mut loop_pts = raw;
    loop_pts.pop();
    if loop_pts.len() < 4 {
        return None;
    }
    recognize_closed(&loop_pts, diag)
}

/// Map a precise core primitive to its catalogue shape id.
fn core_catalog_id(rec: &RecognizedShape) -> Option<&'static str> {
    Some(match rec.kind {
        ShapeKind::Line => "line",
        ShapeKind::Arrow => "arrow_straight",
        ShapeKind::DoubleArrow => "arrow_double",
        ShapeKind::Circle => "circle",
        ShapeKind::Ellipse => "ellipse",
        ShapeKind::Rectangle => {
            if rec.corner_radius > 0.5 {
                "rounded_rectangle"
            } else {
                match &rec.geometry {
                    ShapeGeometry::Rect(r)
                        if (r.w - r.h).abs() / r.w.max(r.h).max(1e-3) <= 0.02 =>
                    {
                        "square"
                    }
                    _ => "rectangle",
                }
            }
        }
        ShapeKind::RoundedRectangle => "rounded_rectangle",
        ShapeKind::Triangle => {
            // Equilateral vs isosceles by canonical aspect ratio (w/h).
            let aspect = match &rec.geometry {
                ShapeGeometry::Triangle(r) => r.w / r.h.max(1e-3),
                _ => 1.0,
            };
            if (aspect - 2.0 / 3.0f32.sqrt()).abs() < 0.20 {
                "equilateral_triangle"
            } else {
                "isosceles_triangle"
            }
        }
        ShapeKind::RightTriangle => "right_triangle",
        ShapeKind::Diamond => "rhombus",
        ShapeKind::Parallelogram => "parallelogram",
        ShapeKind::Trapezoid => {
            // Classify the trapezoid family from refined vertices:
            // isosceles (equal legs) vs right (one leg perpendicular to the
            // bases) vs generic.
            match &rec.geometry {
                ShapeGeometry::Freeform(v) if v.len() == 4 => {
                    let base = v[1].sub(v[0]);
                    let leg_l = v[3].sub(v[0]);
                    let leg_r = v[2].sub(v[1]);
                    let l1 = leg_l.length();
                    let l2 = leg_r.length();
                    let is_iso = (l1 - l2).abs() / l1.max(l2).max(1e-3) < 0.035;
                    let bl = base.length().max(1e-3);
                    let right_l = (base.x * leg_l.x + base.y * leg_l.y).abs() / (bl * l1.max(1e-3));
                    let right_r = (base.x * leg_r.x + base.y * leg_r.y).abs() / (bl * l2.max(1e-3));
                    if is_iso && right_l > 0.5 {
                        "trapezoid"
                    } else if is_iso {
                        "isosceles_trapezoid"
                    } else if right_l.min(right_r) < 0.10 {
                        "right_trapezoid"
                    } else {
                        "trapezoid"
                    }
                }
                _ => "trapezoid",
            }
        }
        ShapeKind::Pentagon => "regular_pentagon",
        ShapeKind::Hexagon => "hexagon",
        ShapeKind::Heptagon => "heptagon",
        ShapeKind::Octagon => "octagon",
        ShapeKind::Nonagon => "nonagon",
        ShapeKind::Decagon => "decagon",
        ShapeKind::Dodecagon => "dodecagon",
        ShapeKind::Hendecagon => "hendecagon",
        ShapeKind::Star => "star5",
        ShapeKind::Cross => "cross_plus",
        ShapeKind::Polygon => match &rec.geometry {
            ShapeGeometry::Polygon { sides, .. } => match sides {
                5 => "regular_pentagon",
                6 => "hexagon",
                7 => "heptagon",
                8 => "octagon",
                9 => "nonagon",
                10 => "decagon",
                11 => "hendecagon",
                12 => "dodecagon",
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    })
}

/// Outline polyline of a core primitive in world coordinates (closed shapes
/// implicitly closed; arrows only their shaft for fitting).
fn core_outline_world(rec: &RecognizedShape) -> Option<(Vec<Point>, bool)> {
    let (local, closed): (Vec<Point>, bool) = match &rec.geometry {
        ShapeGeometry::Line { start, end } => (vec![*start, *end], false),
        ShapeGeometry::Rect(r) => match rec.kind {
            ShapeKind::Circle | ShapeKind::Ellipse => (ellipse_pts(*r, 64), true),
            ShapeKind::RoundedRectangle => (rounded_rect_pts(*r, rec.corner_radius), true),
            ShapeKind::Rectangle if rec.corner_radius > 0.5 => {
                (rounded_rect_pts(*r, rec.corner_radius), true)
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
        ShapeGeometry::Ellipse(r) => (ellipse_pts(*r, 64), true),
        ShapeGeometry::Circle { center, radius } => {
            let r = Rect::from_xywh(
                center.x - radius,
                center.y - radius,
                radius * 2.0,
                radius * 2.0,
            );
            (ellipse_pts(r, 64), true)
        }
        ShapeGeometry::Triangle(r) => (triangle_vertices(*r).to_vec(), true),
        ShapeGeometry::Polygon {
            center,
            radius,
            sides,
            angle_deg,
        } => (polygon_vertices(*center, *radius, *sides, *angle_deg), true),
        ShapeGeometry::Freeform(pts) => (pts.clone(), rec.kind.is_closed()),
    };
    if local.len() < 2 {
        return None;
    }
    let world = if rec.rotation == 0.0 {
        local
    } else {
        let pivot = super::objects::points_bounds(&local).center();
        local
            .into_iter()
            .map(|p| rotate_point(p, pivot, rec.rotation))
            .collect()
    };
    Some((world, closed))
}

fn ellipse_pts(r: Rect, n: usize) -> Vec<Point> {
    let c = r.center();
    let rx = (r.w * 0.5).max(0.5);
    let ry = (r.h * 0.5).max(0.5);
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * TAU;
            Point::new(c.x + rx * a.cos(), c.y + ry * a.sin())
        })
        .collect()
}

fn rounded_rect_pts(r: Rect, radius: f32) -> Vec<Point> {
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
    let steps = 5usize;
    let arcs = [
        (r.x + rad, r.y + rad, PI, PI + FRAC_PI_2),
        (r.right() - rad, r.y + rad, PI + FRAC_PI_2, TAU),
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

fn core_fit_confidence(rec: &RecognizedShape, raw: &[Point], template_closed: bool) -> f32 {
    let Some((outline, closed)) = core_outline_world(rec) else {
        return 0.0;
    };
    let _ = template_closed;
    let bb = bounds(&outline).unwrap_or_default();
    let diag = (bb.w * bb.w + bb.h * bb.h).sqrt().max(1.0);
    let mut sum = 0.0f64;
    for p in raw {
        let d = if closed {
            distance_point_polyline_closed(*p, &outline)
        } else {
            distance_point_polyline_open(*p, &outline)
        };
        sum += (d * d) as f64;
    }
    let rms = (sum / raw.len().max(1) as f64).sqrt() as f32;
    let rel = rms / diag;
    (-(rel / 0.085).powi(2)).exp().clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Trajectory cleanup & basic helpers
// ---------------------------------------------------------------------------

fn clean_points(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if !p.x.is_finite() || !p.y.is_finite() {
            continue;
        }
        if let Some(last) = out.last() {
            if dist(*last, p) < 0.05 {
                continue;
            }
        }
        out.push(p);
    }
    out
}

fn bounds(points: &[Point]) -> Option<Rect> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in points {
        if !p.x.is_finite() || !p.y.is_finite() {
            continue;
        }
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    if !min_x.is_finite() || !min_y.is_finite() || max_x < min_x || max_y < min_y {
        return None;
    }
    Some(Rect::from_xywh(min_x, min_y, max_x - min_x, max_y - min_y))
}

fn dist(a: Point, b: Point) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    (dx * dx + dy * dy).sqrt()
}

fn dot(a: Point, b: Point) -> f32 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Point, b: Point) -> f32 {
    a.x * b.y - a.y * b.x
}

fn normalize(v: Point) -> Option<Point> {
    let len = v.length();
    if len < 1e-5 || !len.is_finite() {
        None
    } else {
        Some(Point::new(v.x / len, v.y / len))
    }
}

fn polyline_length(points: &[Point]) -> f32 {
    points.windows(2).map(|w| dist(w[0], w[1])).sum()
}

fn centroid(points: &[Point]) -> Point {
    if points.is_empty() {
        return Point::new(0.0, 0.0);
    }
    let (mut sx, mut sy) = (0f64, 0f64);
    for p in points {
        sx += p.x as f64;
        sy += p.y as f64;
    }
    Point::new(
        (sx / points.len() as f64) as f32,
        (sy / points.len() as f64) as f32,
    )
}

/// Principal-axis line fit (total least squares). Returns (point on line,
/// unit direction).
fn fit_line(points: &[Point]) -> Option<(Point, Point)> {
    if points.len() < 2 {
        return None;
    }
    let mean = centroid(points);
    let (mut xx, mut xy, mut yy) = (0f64, 0f64, 0f64);
    for p in points {
        let dx = (p.x - mean.x) as f64;
        let dy = (p.y - mean.y) as f64;
        xx += dx * dx;
        xy += dx * dy;
        yy += dy * dy;
    }
    if xx + yy < 1e-6 {
        return None;
    }
    let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    let dir = Point::new(angle.cos() as f32, angle.sin() as f32);
    if !dir.x.is_finite() || !dir.y.is_finite() {
        None
    } else {
        Some((mean, dir))
    }
}

fn project_on_line(p: Point, origin: Point, dir: Point) -> Point {
    let t = dot(p.sub(origin), dir);
    Point::new(origin.x + dir.x * t, origin.y + dir.y * t)
}

fn line_deviation(p: Point, origin: Point, dir: Point) -> f32 {
    let v = p.sub(origin);
    (v.x * dir.y - v.y * dir.x).abs()
}

/// Shoelace area magnitude of a closed polygon (points listed once).
fn polygon_area(points: &[Point]) -> f32 {
    if points.len() < 3 {
        return 0.0;
    }
    let mut sum = 0f64;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        sum += a.x as f64 * b.y as f64 - b.x as f64 * a.y as f64;
    }
    (sum * 0.5).abs() as f32
}

fn is_convex(points: &[Point]) -> bool {
    let n = points.len();
    if n < 3 {
        return false;
    }
    let mut sign = 0.0f32;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        let c = points[(i + 2) % n];
        let cr = cross(b.sub(a), c.sub(b));
        if cr.abs() < 1e-3 {
            continue;
        }
        if sign == 0.0 {
            sign = cr.signum();
        } else if cr.signum() != sign {
            return false;
        }
    }
    sign != 0.0
}

/// Turn angle at `b` between `a → b` and `b → c` (0 = straight, π = reversal).
fn turn_angle(a: Point, b: Point, c: Point) -> f32 {
    let v1 = b.sub(a);
    let v2 = c.sub(b);
    let l1 = v1.length();
    let l2 = v2.length();
    if l1 < 1e-5 || l2 < 1e-5 {
        return 0.0;
    }
    (dot(v1, v2) / (l1 * l2)).clamp(-1.0, 1.0).acos()
}

/// Interior angle ABC at vertex `b`.
fn vertex_angle(a: Point, b: Point, c: Point) -> f32 {
    let v1 = a.sub(b);
    let v2 = c.sub(b);
    let l1 = v1.length();
    let l2 = v2.length();
    if l1 < 1e-5 || l2 < 1e-5 {
        return 0.0;
    }
    (dot(v1, v2) / (l1 * l2)).clamp(-1.0, 1.0).acos()
}

fn snap_vector_axis(v: Point, max_deg: f32) -> Point {
    let angle = v.y.atan2(v.x);
    let snapped = (angle / FRAC_PI_2).round() * FRAC_PI_2;
    if (angle - snapped).abs() <= max_deg.to_radians() {
        Point::new(snapped.cos() * v.length(), snapped.sin() * v.length())
    } else {
        v
    }
}

// ---------------------------------------------------------------------------
// Open strokes: lines & arrows
// ---------------------------------------------------------------------------

fn recognize_line(points: &[Point]) -> Option<RecognizedShape> {
    let start = *points.first()?;
    let end = *points.last()?;
    let chord = dist(start, end);
    if chord < 18.0 {
        return None;
    }
    let path_len = polyline_length(points);
    if path_len / chord < 0.84 {
        return None;
    }
    let (mean, mut dir) = fit_line(points)?;
    if dot(dir, end.sub(start)) < 0.0 {
        dir = Point::new(-dir.x, -dir.y);
    }
    let a = project_on_line(start, mean, dir);
    let b = project_on_line(end, mean, dir);
    let len = dist(a, b);
    if len < 18.0 {
        return None;
    }
    let mut max_dev = 0.0f32;
    let mut sq = 0.0f64;
    for p in points {
        let d = line_deviation(*p, mean, dir);
        max_dev = max_dev.max(d);
        sq += (d * d) as f64;
    }
    let rms = (sq / points.len() as f64).sqrt() as f32;
    if max_dev > (len * 0.06).max(4.0) {
        return None;
    }
    if rms > (len * 0.032).max(2.0) {
        return None;
    }
    let (start, end) = snap_line_axis(a, b);
    Some(RecognizedShape {
        kind: ShapeKind::Line,
        geometry: ShapeGeometry::Line { start, end },
        corner_radius: 0.0,
        rotation: 0.0,
    })
}

/// Snap nearly horizontal/vertical segments to an exact axis. The other
/// coordinate (along the axis) is already the projection on the fitted line,
/// so only the small perpendicular tilt is removed.
fn snap_line_axis(a: Point, b: Point) -> (Point, Point) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-4 {
        return (a, b);
    }
    let sin_tol = AXIS_SNAP_DEG.to_radians().sin();
    if dy.abs() / len <= sin_tol {
        let y = (a.y + b.y) * 0.5;
        (Point::new(a.x, y), Point::new(b.x, y))
    } else if dx.abs() / len <= sin_tol {
        let x = (a.x + b.x) * 0.5;
        (Point::new(x, a.y), Point::new(x, b.y))
    } else {
        (a, b)
    }
}

fn recognize_arrow(points: &[Point], diag: f32) -> Option<RecognizedShape> {
    let (tail, tip) = if let Some(pair) = arrow_candidate(points, diag) {
        pair
    } else {
        let rev: Vec<Point> = points.iter().rev().copied().collect();
        arrow_candidate(&rev, diag)?
    };
    let (start, end) = snap_line_axis(tail, tip);
    Some(RecognizedShape {
        kind: ShapeKind::Arrow,
        geometry: ShapeGeometry::Line { start, end },
        corner_radius: 0.0,
        rotation: 0.0,
    })
}

/// Detect a single-stroke arrow: a long, straight fitted shaft from the tail
/// to a tip, followed (or preceded, when the stroke was drawn tip-first) by
/// head strokes that reach behind the tip on both sides of the shaft axis.
fn arrow_candidate(points: &[Point], _diag: f32) -> Option<(Point, Point)> {
    let n = points.len();
    if n < 6 {
        return None;
    }
    let tail = points[0];
    let mut tip_idx = 0usize;
    let mut best = 0.0f32;
    for (i, p) in points.iter().enumerate().skip(1) {
        let d = dist(tail, *p);
        if d > best {
            best = d;
            tip_idx = i;
        }
    }
    if tip_idx == 0 || tip_idx + 3 >= n {
        return None;
    }
    let shaft_chord = best;
    if shaft_chord < 20.0 {
        return None;
    }
    let total_path = polyline_length(points);
    if total_path > 0.0 && shaft_chord / total_path < 0.38 {
        return None;
    }
    let prefix = &points[..=tip_idx];
    let prefix_len = polyline_length(prefix);
    if prefix_len < 1e-3 || shaft_chord / prefix_len < 0.82 {
        return None;
    }
    let (mean, mut dir) = fit_line(prefix)?;
    if dot(dir, points[tip_idx].sub(tail)) < 0.0 {
        dir = Point::new(-dir.x, -dir.y);
    }
    let tail_p = project_on_line(tail, mean, dir);
    let tip_p = project_on_line(points[tip_idx], mean, dir);
    let fit_len = dist(tail_p, tip_p);
    if fit_len < 18.0 {
        return None;
    }
    let mut max_dev = 0.0f32;
    for p in prefix {
        max_dev = max_dev.max(line_deviation(*p, mean, dir));
    }
    if max_dev > (fit_len * 0.06).max(4.0) {
        return None;
    }
    let u = Point::new(
        (tip_p.x - tail_p.x) / fit_len,
        (tip_p.y - tail_p.y) / fit_len,
    );
    let suffix = &points[tip_idx..];
    let suffix_len = polyline_length(suffix);
    if suffix_len < (fit_len * 0.10).max(8.0) {
        return None;
    }
    let lat_min = (fit_len * 0.035).max(3.0);
    let mut max_left = 0.0f32;
    let mut max_right = 0.0f32;
    let mut max_along = f32::NEG_INFINITY;
    let mut min_along = f32::INFINITY;
    let mut left_count = 0usize;
    let mut right_count = 0usize;
    for p in suffix.iter().skip(1) {
        let v = p.sub(tip_p);
        let along = dot(u, v);
        let lateral = cross(u, v);
        max_along = max_along.max(along);
        min_along = min_along.min(along);
        if lateral > lat_min * 0.6 {
            left_count += 1;
            max_left = max_left.max(lateral);
        } else if lateral < -lat_min * 0.6 {
            right_count += 1;
            max_right = max_right.max(-lateral);
        }
    }
    if max_left < lat_min || max_right < lat_min {
        return None;
    }
    if left_count < 2 || right_count < 2 {
        return None;
    }
    if max_left > fit_len * 0.80 || max_right > fit_len * 0.80 {
        return None;
    }
    if max_along > (fit_len * 0.12).max(5.0) {
        return None;
    }
    if min_along < -fit_len * 0.90 {
        return None;
    }
    Some((tail_p, tip_p))
}

// ---------------------------------------------------------------------------
// Closed shapes: entry point
// ---------------------------------------------------------------------------

fn recognize_closed(loop_pts: &[Point], diag: f32) -> Option<RecognizedShape> {
    // 1. Rectangles / squares / rounded rectangles. Checked before the oval
    // fit because a rounded rectangle otherwise has a fairly small radial
    // deviation from an ellipse while its area and border coverage stay
    // rectangle-like.
    if let Some(rec) = recognize_rectangle(loop_pts, diag) {
        return Some(rec);
    }
    // 2. Candidate smooth curve (circle / ellipse) with its pixel residual.
    let oval = recognize_oval(loop_pts);
    // 3. Candidate polygon from RDP simplification + line-fit refinement.
    // Try several detection smoothings / tolerances: crisp dense polygons need
    // fine corners while noisy rough strokes need stronger tremor suppression.
    // Pick the candidate that fits the raw outline best with a small per-vertex
    // penalty so one split corner never turns a triangle into a trapezoid.
    let mut poly_best: Option<(f32, RecognizedShape)> = None;
    for (eps_scale, passes) in [(1.0f32, 2usize), (1.0, 4), (1.4, 4), (1.7, 6)] {
        let Some(v) = closed_corners_with(loop_pts, diag, eps_scale, passes) else {
            continue;
        };
        let m = v.len();
        // Reject polygons with a degenerate (near-zero) side: those come from
        // a noise peak splitting one real corner into two close vertices.
        let min_side = (0..m)
            .map(|i| dist(v[i], v[(i + 1) % m]))
            .fold(f32::INFINITY, f32::min);
        if m >= 3 && min_side < diag * 0.045 {
            continue;
        }
        let convex = is_convex(&v);
        let rec = if m == 3 && convex {
            recognize_triangle(&v)
        } else if m == 4 && convex {
            recognize_quadrilateral(&v)
        } else if convex && (5..=12).contains(&m) {
            recognize_regular_polygon(&v)
        } else if !convex && m == 10 {
            recognize_star(&v)
        } else {
            None
        };
        let Some(rec) = rec else { continue };
        let Some(outline) = recognized_outline(&rec) else {
            continue;
        };
        let poly_rms = outline_rms(loop_pts, &outline);
        let complexity_penalty = diag * 0.004 * m as f32;
        let score = poly_rms + complexity_penalty;
        if poly_best
            .as_ref()
            .map_or(true, |(best_score, _)| score < *best_score)
        {
            poly_best = Some((score, rec));
        }
    }
    let poly = poly_best.map(|(score, rec)| {
        let outline = recognized_outline(&rec).unwrap_or_default();
        let poly_rms = outline_rms(loop_pts, &outline);
        let _ = score;
        (rec, poly_rms)
    });
    match (poly, oval) {
        (Some((rec, poly_rms)), Some((oval_rec, oval_rms))) => {
            // A polygon is chosen only when its straight outline explains the
            // raw trajectory clearly better than the fitted curve. A crisp
            // octagon has ~0 polygon residual and a visible ellipse residual;
            // a hand-drawn circle is the opposite (chords cut inside the arc).
            if poly_rms <= oval_rms * 0.60 {
                return Some(rec);
            }
            Some(oval_rec)
        }
        (Some((rec, poly_rms)), None) => {
            if poly_rms <= (diag * 0.09).max(6.0) {
                return Some(rec);
            }
            None
        }
        (None, Some((oval_rec, _))) => Some(oval_rec),
        (None, None) => None,
    }
}

/// Closed outline polyline of a recognised polygon in canvas coordinates
/// (geometry rotated around its bounds centre, matching `Object::rotation`).
fn recognized_outline(rec: &RecognizedShape) -> Option<Vec<Point>> {
    let local: Vec<Point> = match &rec.geometry {
        ShapeGeometry::Rect(r) | ShapeGeometry::Ellipse(r) => vec![
            Point::new(r.x, r.y),
            Point::new(r.right(), r.y),
            Point::new(r.right(), r.bottom()),
            Point::new(r.x, r.bottom()),
        ],
        ShapeGeometry::Circle { center, radius } => {
            let r = radius * 0.5;
            vec![
                Point::new(center.x - r, center.y),
                Point::new(center.x, center.y - r),
                Point::new(center.x + r, center.y),
                Point::new(center.x, center.y + r),
            ]
        }
        ShapeGeometry::Triangle(r) => super::objects::triangle_vertices(*r).to_vec(),
        ShapeGeometry::Polygon {
            center,
            radius,
            sides,
            angle_deg,
        } => super::objects::polygon_vertices(*center, *radius, *sides, *angle_deg),
        ShapeGeometry::Line { .. } => return None,
        ShapeGeometry::Freeform(pts) => pts.clone(),
    };
    if local.len() < 3 {
        return None;
    }
    if rec.rotation == 0.0 {
        return Some(local);
    }
    let pivot = super::objects::points_bounds(&local).center();
    Some(
        local
            .into_iter()
            .map(|p| rotate_point(p, pivot, rec.rotation))
            .collect(),
    )
}

/// RMS distance from raw loop points to a closed polygon outline.
fn outline_rms(points: &[Point], outline: &[Point]) -> f32 {
    if points.is_empty() || outline.len() < 2 {
        return f32::INFINITY;
    }
    let mut sum = 0.0f64;
    for p in points {
        let d = super::geometry::distance_point_polyline_closed(*p, outline);
        sum += (d * d) as f64;
    }
    (sum / points.len() as f64).sqrt() as f32
}

// ---------------------------------------------------------------------------
// Rectangles, squares & rounded rectangles
// ---------------------------------------------------------------------------

fn recognize_rectangle(points: &[Point], diag: f32) -> Option<RecognizedShape> {
    let (center, theta, w, h) = min_area_obb(points)?;
    if w < 3.0 || h < 3.0 || !w.is_finite() || !h.is_finite() {
        return None;
    }
    let area = polygon_area(points);
    let ratio = area / (w * h).max(1e-3);
    if !(0.86..=1.06).contains(&ratio) {
        return None;
    }
    let tol = (diag * 0.035).max(4.0);
    let (s, c) = (-theta).sin_cos();
    let mut near = 0usize;
    let mut gap = f32::INFINITY;
    let (hw, hh) = (w * 0.5, h * 0.5);
    for p in points {
        let dx = p.x - center.x;
        let dy = p.y - center.y;
        let lx = dx * c - dy * s;
        let ly = dx * s + dy * c;
        let ox = (lx.abs() - hw).max(0.0);
        let oy = (ly.abs() - hh).max(0.0);
        let d_border = if ox > 0.0 || oy > 0.0 {
            (ox * ox + oy * oy).sqrt()
        } else {
            (hw - lx.abs()).min(hh - ly.abs())
        };
        if d_border <= tol {
            near += 1;
        }
        let ccx = lx.abs() - hw;
        let ccy = ly.abs() - hh;
        let d_corner = (ccx * ccx + ccy * ccy).sqrt();
        gap = gap.min(d_corner);
    }
    let coverage = near as f32 / points.len().max(1) as f32;
    if coverage < 0.88 {
        return None;
    }
    if !gap.is_finite() {
        return None;
    }

    let square = (w - h).abs() / w.max(h) <= 0.20;
    let (rw, rh) = if square {
        let side = (w + h) * 0.5;
        (side, side)
    } else {
        (w, h)
    };
    // Estimate corner rounding by fitting candidate rounded outlines to the
    // points in the rectangle's local frame. The previous minimum-gap
    // heuristic was inflated by tremor noise and mislabelled sharp hand-drawn
    // rectangles as rounded (and vice versa under heavy distortion).
    let corner_radius = {
        let min_dim = rw.min(rh).max(1e-3);
        let (s, c) = (-theta).sin_cos();
        let local: Vec<Point> = points
            .iter()
            .map(|p| {
                let dx = p.x - center.x;
                let dy = p.y - center.y;
                Point::new(dx * c - dy * s, dx * s + dy * c)
            })
            .collect();
        let rms_for = |rad: f32| -> f32 {
            let outline = rounded_rect_pts(Rect::from_center(0.0, 0.0, rw, rh), rad);
            if outline.len() < 4 {
                return f32::INFINITY;
            }
            let mut sum = 0.0f64;
            for p in &local {
                let d = distance_point_polyline_closed(*p, &outline);
                sum += (d * d) as f64;
            }
            (sum / local.len().max(1) as f64).sqrt() as f32
        };
        let sharp_rms = rms_for(0.0);
        let mut best_r = 0.0f32;
        let mut best_rms = sharp_rms;
        // Coarse grid of radii as fractions of the short side.
        let max_frac = 0.40f32;
        let steps = 20usize;
        for k in 1..=steps {
            let frac = max_frac * k as f32 / steps as f32;
            let r = min_dim * frac;
            let rms = rms_for(r);
            if rms < best_rms {
                best_rms = rms;
                best_r = r;
            }
        }
        // Compare against a straight 45-degree chamfer too: a chamfered
        // rectangle (8 straight edges) must not be rounded off as a rounded
        // rectangle.
        let (rhw, rhh) = (rw * 0.5, rh * 0.5);
        let mut best_chamfer_rms = sharp_rms;
        for k in 1..=20 {
            let cut = min_dim * 0.40 * k as f32 / 20.0;
            if cut <= 0.001 || cut >= min_dim * 0.45 {
                continue;
            }
            let outline = vec![
                Point::new(-rhw + cut, -rhh),
                Point::new(rhw - cut, -rhh),
                Point::new(rhw, -rhh + cut),
                Point::new(rhw, rhh - cut),
                Point::new(rhw - cut, rhh),
                Point::new(-rhw + cut, rhh),
                Point::new(-rhw, rhh - cut),
                Point::new(-rhw, -rhh + cut),
            ];
            let mut sum = 0.0f64;
            for p in &local {
                let d = distance_point_polyline_closed(*p, &outline);
                sum += (d * d) as f64;
            }
            let rms = (sum / local.len().max(1) as f64).sqrt() as f32;
            best_chamfer_rms = best_chamfer_rms.min(rms);
        }
        if best_chamfer_rms < sharp_rms * 0.80 && best_chamfer_rms < best_rms * 0.88 {
            // Straight chamfered corners: let the catalogue template handle it.
            return None;
        }
        // Only accept a rounded hypothesis when it explains the stroke clearly
        // better than the sharp rectangle; hand tremor alone must not round it.
        if best_r >= min_dim * 0.045 && best_rms < sharp_rms * 0.86 {
            best_r.clamp(2.0, min_dim * 0.45)
        } else {
            // Very small rounding (<4.5% of the short side) is treated as
            // hand-drawn sharpness.
            0.0
        }
    };
    let mut theta_deg = theta.to_degrees();
    if theta_deg.abs() <= AXIS_SNAP_DEG {
        theta_deg = 0.0;
    }
    // A square rotated close to 45° is the classic diamond gesture: emit the
    // dedicated diamond primitive (visually identical, easier to edit later).
    if square && theta_deg.abs() >= 45.0 - AXIS_SNAP_DEG {
        let corner = |lx: f32, ly: f32| {
            rotate_point(Point::new(center.x + lx, center.y + ly), center, theta_deg)
        };
        let corners = [
            corner(-rw * 0.5, -rh * 0.5),
            corner(rw * 0.5, -rh * 0.5),
            corner(rw * 0.5, rh * 0.5),
            corner(-rw * 0.5, rh * 0.5),
        ];
        let bb = bounds(&corners)?;
        let c = bb.center();
        let verts = vec![
            Point::new(c.x, bb.y),
            Point::new(bb.right(), c.y),
            Point::new(c.x, bb.bottom()),
            Point::new(bb.x, c.y),
        ];
        return Some(RecognizedShape {
            kind: ShapeKind::Diamond,
            geometry: ShapeGeometry::Freeform(verts),
            corner_radius: 0.0,
            rotation: 0.0,
        });
    }
    if !theta_deg.is_finite() {
        return None;
    }
    Some(RecognizedShape {
        kind: ShapeKind::Rectangle,
        geometry: ShapeGeometry::Rect(Rect::from_center(center.x, center.y, rw, rh)),
        corner_radius,
        rotation: if theta_deg == 0.0 { 0.0 } else { theta_deg },
    })
}

fn convex_hull(points: &[Point]) -> Vec<Point> {
    let mut pts: Vec<Point> = points.to_vec();
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    pts.dedup_by(|a, b| (a.x - b.x).abs() < 1e-4 && (a.y - b.y).abs() < 1e-4);
    if pts.len() <= 2 {
        return pts;
    }
    let cr = |o: Point, a: Point, b: Point| cross(a.sub(o), b.sub(o));
    let mut lower: Vec<Point> = Vec::new();
    for &p in &pts {
        while lower.len() >= 2 && cr(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 1e-5 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<Point> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cr(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 1e-5 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn normalize_rect_angle(mut angle: f32) -> f32 {
    let q = FRAC_PI_2;
    angle = angle.rem_euclid(q);
    if angle > q * 0.5 {
        angle -= q;
    }
    angle
}

/// Minimum-area oriented bounding rectangle (rotating calipers over the
/// convex hull edges), returned as (centre, angle in radians ∈ (-45°, 45°],
/// width, height).
fn min_area_obb(points: &[Point]) -> Option<(Point, f32, f32, f32)> {
    let hull = convex_hull(points);
    if hull.len() < 3 {
        let bb = bounds(points)?;
        if bb.w < 1e-3 && bb.h < 1e-3 {
            return None;
        }
        return Some((bb.center(), 0.0, bb.w, bb.h));
    }
    let mut best_theta = 0.0f32;
    let mut best_area = f32::INFINITY;
    for i in 0..hull.len() {
        let e = hull[(i + 1) % hull.len()].sub(hull[i]);
        let len = e.length();
        if len < 1e-6 {
            continue;
        }
        let theta = normalize_rect_angle(e.y.atan2(e.x));
        let (s, c) = theta.sin_cos();
        let (mut min_u, mut max_u) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut min_v, mut max_v) = (f32::INFINITY, f32::NEG_INFINITY);
        for p in &hull {
            let u = p.x * c + p.y * s;
            let v = -p.x * s + p.y * c;
            min_u = min_u.min(u);
            max_u = max_u.max(u);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        let area = (max_u - min_u) * (max_v - min_v);
        if area < best_area {
            best_area = area;
            best_theta = theta;
        }
    }
    if !best_area.is_finite() {
        return None;
    }
    let (s, c) = best_theta.sin_cos();
    let (mut min_u, mut max_u) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_v, mut max_v) = (f32::INFINITY, f32::NEG_INFINITY);
    for p in points {
        let u = p.x * c + p.y * s;
        let v = -p.x * s + p.y * c;
        min_u = min_u.min(u);
        max_u = max_u.max(u);
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    let cu = (min_u + max_u) * 0.5;
    let cv = (min_v + max_v) * 0.5;
    let center = Point::new(cu * c - cv * s, cu * s + cv * c);
    Some((center, best_theta, max_u - min_u, max_v - min_v))
}

// ---------------------------------------------------------------------------
// Circles & ellipses
// ---------------------------------------------------------------------------

struct CircleFit {
    center: Point,
    radius: f32,
}

struct EllipseFit {
    center: Point,
    rx: f32,
    ry: f32,
}

#[allow(clippy::needless_range_loop)]
fn solve_linear<const N: usize>(mut a: [[f64; N]; N], mut b: [f64; N]) -> Option<[f64; N]> {
    for col in 0..N {
        let mut pivot = col;
        for row in (col + 1)..N {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        if a[pivot][col].abs() < 1e-12 || !a[pivot][col].is_finite() {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let piv = a[col][col];
        for k in col..N {
            a[col][k] /= piv;
        }
        b[col] /= piv;
        for row in 0..N {
            if row == col {
                continue;
            }
            let factor = a[row][col];
            if factor == 0.0 {
                continue;
            }
            for k in col..N {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut out = [0.0f64; N];
    for i in 0..N {
        if !b[i].is_finite() {
            return None;
        }
        out[i] = b[i];
    }
    Some(out)
}

fn fit_circle(points: &[Point]) -> Option<CircleFit> {
    let bb = bounds(points)?;
    let origin = bb.center();
    let scale = (bb.w.max(bb.h) * 0.5).max(1e-3);
    // Kåsa algebraic fit: u² + v² + D u + E v + F = 0.
    let mut m = [[0f64; 3]; 3];
    let mut rhs = [0f64; 3];
    for p in points {
        let u = ((p.x - origin.x) / scale) as f64;
        let v = ((p.y - origin.y) / scale) as f64;
        let row = [u, v, 1.0];
        let target = -(u * u + v * v);
        for i in 0..3 {
            rhs[i] += row[i] * target;
            for j in 0..3 {
                m[i][j] += row[i] * row[j];
            }
        }
    }
    let sol = solve_linear(m, rhs)?;
    let (d, e, f) = (sol[0], sol[1], sol[2]);
    let cu = -d * 0.5;
    let cv = -e * 0.5;
    let r2 = cu * cu + cv * cv - f;
    if !(r2.is_finite()) || r2 <= 1e-8 {
        return None;
    }
    let radius = (r2.sqrt() * scale as f64) as f32;
    if !radius.is_finite() || radius < 2.0 || radius > scale * 20.0 {
        return None;
    }
    let center = Point::new(origin.x + cu as f32 * scale, origin.y + cv as f32 * scale);
    Some(CircleFit { center, radius })
}

fn fit_axis_ellipse(points: &[Point]) -> Option<EllipseFit> {
    let bb = bounds(points)?;
    let origin = bb.center();
    let scale = (bb.w.max(bb.h) * 0.5).max(1e-3);
    // Axis-aligned ellipse: A u² + C v² + D u + E v = 1.
    let mut m = [[0f64; 4]; 4];
    let mut rhs = [0f64; 4];
    for p in points {
        let u = ((p.x - origin.x) / scale) as f64;
        let v = ((p.y - origin.y) / scale) as f64;
        let row = [u * u, v * v, u, v];
        for i in 0..4 {
            rhs[i] += row[i];
            for j in 0..4 {
                m[i][j] += row[i] * row[j];
            }
        }
    }
    let sol = solve_linear(m, rhs)?;
    let (a, c, d, e) = (sol[0], sol[1], sol[2], sol[3]);
    if a <= 1e-9 || c <= 1e-9 || !a.is_finite() || !c.is_finite() {
        return None;
    }
    let cu = -d / (2.0 * a);
    let cv = -e / (2.0 * c);
    let rhs2 = 1.0 + a * cu * cu + c * cv * cv;
    if rhs2 <= 1e-9 || !rhs2.is_finite() {
        return None;
    }
    let rx = (rhs2 / a).sqrt() * scale as f64;
    let ry = (rhs2 / c).sqrt() * scale as f64;
    if !rx.is_finite() || !ry.is_finite() || rx < 2.0 || ry < 2.0 {
        return None;
    }
    let max_r = (bb.w.max(bb.h) * 0.5).max(1.0) as f64;
    if rx > max_r * 12.0 || ry > max_r * 12.0 {
        return None;
    }
    let center = Point::new(origin.x + cu as f32 * scale, origin.y + cv as f32 * scale);
    let extent = bb.w.max(bb.h);
    if dist(center, origin) > extent.max(4.0) {
        return None;
    }
    Some(EllipseFit {
        center,
        rx: rx as f32,
        ry: ry as f32,
    })
}

fn ellipse_deviation(points: &[Point], center: Point, rx: f32, ry: f32) -> (f32, f32) {
    let mut sum = 0.0f64;
    let mut max = 0.0f32;
    let rx = rx.max(0.5);
    let ry = ry.max(0.5);
    for p in points {
        let nx = (p.x - center.x) / rx;
        let ny = (p.y - center.y) / ry;
        let r = (nx * nx + ny * ny).sqrt();
        let dev = (r - 1.0).abs();
        sum += dev as f64;
        max = max.max(dev);
    }
    let mean = if points.is_empty() {
        1.0
    } else {
        (sum / points.len() as f64) as f32
    };
    (mean, max)
}

fn circle_deviation(points: &[Point], center: Point, radius: f32) -> (f32, f32) {
    let r = radius.max(0.5);
    let mut sum = 0.0f64;
    let mut max = 0.0f32;
    for p in points {
        let dev = (dist(*p, center) - r).abs() / r;
        sum += dev as f64;
        max = max.max(dev);
    }
    let mean = if points.is_empty() {
        1.0
    } else {
        (sum / points.len() as f64) as f32
    };
    (mean, max)
}

/// True when the points seen from `center` cover the full revolution with no
/// angular gap larger than `max_gap` radians.
fn angular_coverage_ok(points: &[Point], center: Point, max_gap: f32) -> bool {
    if points.len() < 6 {
        return false;
    }
    let mut angles: Vec<f32> = points
        .iter()
        .map(|p| (p.y - center.y).atan2(p.x - center.x))
        .filter(|a| a.is_finite())
        .collect();
    if angles.len() < 6 {
        return false;
    }
    angles.sort_by(|a, b| a.total_cmp(b));
    let mut gap = 0.0f32;
    for i in 1..angles.len() {
        gap = gap.max(angles[i] - angles[i - 1]);
    }
    gap = gap.max(angles[0] + TAU - angles[angles.len() - 1]);
    gap <= max_gap
}

fn circle_rms_pixels(points: &[Point], center: Point, radius: f32) -> f32 {
    if points.is_empty() {
        return f32::INFINITY;
    }
    let sum: f64 = points
        .iter()
        .map(|p| {
            let d = (dist(*p, center) - radius) as f64;
            d * d
        })
        .sum();
    (sum / points.len() as f64).sqrt() as f32
}

/// First-order geometric distance from each point to an axis-aligned ellipse
/// (|f² - 1| / |∇f²|), returned as RMS in pixels.
fn ellipse_rms_pixels(points: &[Point], center: Point, rx: f32, ry: f32) -> f32 {
    if points.is_empty() {
        return f32::INFINITY;
    }
    let rx = rx.max(0.5) as f64;
    let ry = ry.max(0.5) as f64;
    let mut sum = 0.0f64;
    for p in points {
        let dx = (p.x - center.x) as f64;
        let dy = (p.y - center.y) as f64;
        let f = (dx / rx) * (dx / rx) + (dy / ry) * (dy / ry);
        let gx = 2.0 * dx / (rx * rx);
        let gy = 2.0 * dy / (ry * ry);
        let grad = (gx * gx + gy * gy).sqrt();
        let d = if grad > 1e-9 {
            (f - 1.0).abs() / grad
        } else {
            rx.min(ry)
        };
        sum += d * d;
    }
    (sum / points.len() as f64).sqrt() as f32
}

fn recognize_oval(points: &[Point]) -> Option<(RecognizedShape, f32)> {
    let ef = fit_axis_ellipse(points)?;
    let (mean_dev, max_dev) = ellipse_deviation(points, ef.center, ef.rx, ef.ry);
    if mean_dev > 0.10 || max_dev > 0.30 {
        return None;
    }
    if !angular_coverage_ok(points, ef.center, 1.0) {
        return None;
    }
    let long = ef.rx.max(ef.ry);
    let short = ef.rx.min(ef.ry);
    if long / short > 8.0 {
        return None;
    }
    let aspect = short / long;
    if aspect >= 0.80 {
        // Near-circular: prefer the dedicated circle fit so the radius and
        // centre are optimal for a true circle.
        if let Some(cf) = fit_circle(points) {
            let (cmean, cmax) = circle_deviation(points, cf.center, cf.radius);
            if cmean <= 0.12 && cmax <= 0.30 {
                let rms = circle_rms_pixels(points, cf.center, cf.radius);
                return Some((
                    RecognizedShape {
                        kind: ShapeKind::Circle,
                        geometry: ShapeGeometry::Circle {
                            center: cf.center,
                            radius: cf.radius.max(0.5),
                        },
                        corner_radius: 0.0,
                        rotation: 0.0,
                    },
                    rms,
                ));
            }
        }
        let r = ((ef.rx + ef.ry) * 0.5).max(0.5);
        let rms = circle_rms_pixels(points, ef.center, r);
        return Some((
            RecognizedShape {
                kind: ShapeKind::Circle,
                geometry: ShapeGeometry::Circle {
                    center: ef.center,
                    radius: r,
                },
                corner_radius: 0.0,
                rotation: 0.0,
            },
            rms,
        ));
    }
    let rms = ellipse_rms_pixels(points, ef.center, ef.rx, ef.ry);
    Some((
        RecognizedShape {
            kind: ShapeKind::Ellipse,
            geometry: ShapeGeometry::Ellipse(Rect::from_center(
                ef.center.x,
                ef.center.y,
                ef.rx * 2.0,
                ef.ry * 2.0,
            )),
            corner_radius: 0.0,
            rotation: 0.0,
        },
        rms,
    ))
}

// ---------------------------------------------------------------------------
// Corner extraction (RDP + line-fit refinement)
// ---------------------------------------------------------------------------

fn rdp_indices(points: &[Point], eps: f32) -> Vec<usize> {
    let n = points.len();
    if n < 3 {
        return (0..n).collect();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let pa = points[a];
        let pb = points[b];
        let mut best = -1.0f32;
        let mut idx = a;
        for (i, p) in points.iter().enumerate().take(b).skip(a + 1) {
            let d = line_deviation(*p, pa, pb.sub(pa));
            if d > best {
                best = d;
                idx = i;
            }
        }
        if best > eps {
            keep[idx] = true;
            stack.push((a, idx));
            stack.push((idx, b));
        }
    }
    (0..n).filter(|&i| keep[i]).collect()
}

fn loop_range(points: &[Point], a: usize, b: usize) -> Vec<Point> {
    let n = points.len();
    let mut out = Vec::new();
    let mut i = a;
    out.push(points[i]);
    while i != b {
        i = (i + 1) % n;
        out.push(points[i]);
        if out.len() > n + 1 {
            break;
        }
    }
    out
}

fn cleanup_cyclic(mut idxs: Vec<usize>, points: &[Point], eps: f32, diag: f32) -> Vec<usize> {
    let min_side = (diag * 0.045).max(4.0);
    loop {
        if idxs.len() <= 3 {
            break;
        }
        let m = idxs.len();
        let mut remove: Option<(usize, f32)> = None;
        for i in 0..m {
            let prev = points[idxs[(i + m - 1) % m]];
            let cur = points[idxs[i]];
            let next = points[idxs[(i + 1) % m]];
            let turn = turn_angle(prev, cur, next);
            let dev = super::geometry::distance_point_segment(cur, prev, next);
            let s1 = dist(prev, cur);
            let s2 = dist(cur, next);
            let redundant = turn < 25.0f32.to_radians()
                || ((s1 < min_side || s2 < min_side) && dev < eps * 1.3);
            if redundant {
                let score = turn + dev / (diag + 1e-3);
                if remove.map_or(true, |(_, best)| score < best) {
                    remove = Some((i, score));
                }
            }
        }
        match remove {
            Some((i, _)) => {
                idxs.remove(i);
            }
            None => break,
        }
    }
    idxs
}

fn refine_vertices(idxs: &[usize], points: &[Point], diag: f32) -> Vec<Point> {
    let m = idxs.len();
    let mut lines: Vec<Option<(Point, Point)>> = Vec::with_capacity(m);
    for k in 0..m {
        let range = loop_range(points, idxs[k], idxs[(k + 1) % m]);
        let len = range.len();
        let fit_slice: &[Point] = if len >= 9 {
            let trim = (len / 5).max(1);
            &range[trim..len - trim]
        } else if len >= 5 {
            &range[1..len - 1]
        } else {
            &range[..]
        };
        lines.push(fit_line(fit_slice).or_else(|| fit_line(&range)));
    }
    let mut out = Vec::with_capacity(m);
    for i in 0..m {
        let raw = points[idxs[i]];
        let mut vertex = raw;
        if let (Some((p1, d1)), Some((p2, d2))) = (lines[(i + m - 1) % m], lines[i]) {
            let denom = cross(d1, d2);
            if denom.abs() > 0.05 {
                let t = cross(p2.sub(p1), d2) / denom;
                let cand = Point::new(p1.x + d1.x * t, p1.y + d1.y * t);
                if cand.x.is_finite() && cand.y.is_finite() && dist(cand, raw) <= diag * 0.22 {
                    vertex = cand;
                }
            }
        }
        out.push(vertex);
    }
    out
}

/// Gentle cyclic 3-tap smoothing (dense pointer strokes only; corners stay
/// sharp while per-sample tremor is attenuated) used solely to find polygon
/// corners before line-fitting the original points.
fn smooth_closed_loop(points: &[Point], passes: usize) -> Vec<Point> {
    let n = points.len();
    let mut cur = points.to_vec();
    for _ in 0..passes {
        if n < 3 {
            break;
        }
        let src = cur.clone();
        for i in 0..n {
            let prev = src[(i + n - 1) % n];
            let next = src[(i + 1) % n];
            cur[i] = Point::new(
                prev.x * 0.25 + src[i].x * 0.5 + next.x * 0.25,
                prev.y * 0.25 + src[i].y * 0.5 + next.y * 0.25,
            );
        }
    }
    cur
}

fn closed_corners_with(
    loop_pts: &[Point],
    diag: f32,
    eps_scale: f32,
    passes: usize,
) -> Option<Vec<Point>> {
    let n = loop_pts.len();
    if n < 8 {
        return None;
    }
    let eps = (diag * 0.022 * eps_scale).clamp(2.5, 16.0);
    // Detect corners on a gently denoised copy (dense strokes only, so crisp
    // corners are preserved) and refine the edges against the raw points.
    let detect = smooth_closed_loop(loop_pts, passes);
    let mut far = 0usize;
    let mut best = -1.0f32;
    for (i, p) in detect.iter().enumerate().skip(1) {
        let d = dist(detect[0], *p);
        if d > best {
            best = d;
            far = i;
        }
    }
    if far < 2 || far >= n - 1 {
        return None;
    }
    let mut idxs = rdp_indices(&detect[..=far], eps);
    let mut tail_pts: Vec<Point> = detect[far..].to_vec();
    tail_pts.push(detect[0]);
    let tail_idx = rdp_indices(&tail_pts, eps);
    for &k in tail_idx.iter().skip(1) {
        if k >= tail_pts.len() - 1 {
            continue;
        }
        let mapped = far + k;
        if mapped < n && idxs.last().copied() != Some(mapped) {
            idxs.push(mapped);
        }
    }
    let idxs = cleanup_cyclic(idxs, &detect, eps, diag);
    if idxs.len() < 3 {
        return None;
    }
    Some(refine_vertices(&idxs, loop_pts, diag))
}

// ---------------------------------------------------------------------------
// Triangles
// ---------------------------------------------------------------------------

fn recognize_triangle(v: &[Point]) -> Option<RecognizedShape> {
    if v.len() != 3 {
        return None;
    }
    let area = polygon_area(v);
    if area < 8.0 {
        return None;
    }
    let angles = [
        vertex_angle(v[1], v[0], v[2]),
        vertex_angle(v[2], v[1], v[0]),
        vertex_angle(v[0], v[2], v[1]),
    ];
    // Right triangle: one corner within ~8° of 90°.
    let mut right = 0usize;
    for (i, a) in angles.iter().enumerate() {
        if (*a - FRAC_PI_2).abs() < (angles[right] - FRAC_PI_2).abs() {
            right = i;
        }
    }
    if (angles[right] - FRAC_PI_2).abs() <= 8.0f32.to_radians() {
        let r = v[right];
        let a = v[(right + 1) % 3];
        let b = v[(right + 2) % 3];
        let u = a.sub(r);
        let w = b.sub(r);
        let lu = u.length();
        let lw = w.length();
        if lu < 2.0 || lw < 2.0 {
            return None;
        }
        let du = snap_vector_axis(normalize(u).map(|d| Point::new(d.x * lu, d.y * lu))?, 8.0);
        let du_unit = normalize(du)?;
        let mut perp = Point::new(-du_unit.y, du_unit.x);
        if dot(perp, w) < 0.0 {
            perp = Point::new(-perp.x, -perp.y);
        }
        let a2 = r.add(du.x, du.y);
        let b2 = r.add(perp.x * lw, perp.y * lw);
        return Some(RecognizedShape {
            kind: ShapeKind::RightTriangle,
            geometry: ShapeGeometry::Freeform(vec![r, a2, b2]),
            corner_radius: 0.0,
            rotation: 0.0,
        });
    }
    // Isosceles / near-symmetric triangle: canonical apex + symmetric base.
    let mut best_apex = 0usize;
    let mut best_err = f32::INFINITY;
    for i in 0..3 {
        let apex = v[i];
        let b1 = v[(i + 1) % 3];
        let b2 = v[(i + 2) % 3];
        let l1 = dist(apex, b1);
        let l2 = dist(apex, b2);
        let err = (l1 - l2).abs() / (l1 + l2).max(1e-3);
        if err < best_err {
            best_err = err;
            best_apex = i;
        }
    }
    if best_err <= 0.22 {
        let apex = v[best_apex];
        let b1 = v[(best_apex + 1) % 3];
        let b2 = v[(best_apex + 2) % 3];
        let base_len = dist(b1, b2);
        if base_len < 4.0 {
            return None;
        }
        let mid = Point::new((b1.x + b2.x) * 0.5, (b1.y + b2.y) * 0.5);
        let d_base = normalize(b2.sub(b1))?;
        let perp = Point::new(-d_base.y, d_base.x);
        let h_signed = dot(apex.sub(mid), perp);
        let height = h_signed.abs();
        if height < 2.0 {
            return None;
        }
        let axis = if h_signed >= 0.0 {
            perp
        } else {
            Point::new(-perp.x, -perp.y)
        };
        let apex_p = mid.add(axis.x * height, axis.y * height);
        let center = apex_p.add(-axis.x * height * 0.5, -axis.y * height * 0.5);
        let mut theta = axis.x.atan2(-axis.y).to_degrees();
        let snap = (theta / 90.0).round() * 90.0;
        if (theta - snap).abs() <= AXIS_SNAP_DEG {
            theta = snap;
        }
        if theta == -180.0 {
            theta = 180.0;
        }
        return Some(RecognizedShape {
            kind: ShapeKind::Triangle,
            geometry: ShapeGeometry::Triangle(Rect::from_center(
                center.x, center.y, base_len, height,
            )),
            corner_radius: 0.0,
            rotation: theta,
        });
    }
    // Scalene triangle: keep the refined corners as a clean straight-edged
    // polygon rather than forcing it into the symmetric bounding-box model.
    Some(RecognizedShape {
        kind: ShapeKind::Triangle,
        geometry: ShapeGeometry::Freeform(v.to_vec()),
        corner_radius: 0.0,
        rotation: 0.0,
    })
}

// ---------------------------------------------------------------------------
// Quadrilaterals: diamond, parallelogram, trapezoid
// ---------------------------------------------------------------------------

fn segment_intersection(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let r = b.sub(a);
    let s = d.sub(c);
    let denom = cross(r, s);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = cross(c.sub(a), s) / denom;
    let u = cross(c.sub(a), r) / denom;
    if (-0.05..=1.05).contains(&t) && (-0.05..=1.05).contains(&u) {
        Some(a.add(r.x * t, r.y * t))
    } else {
        None
    }
}

fn recognize_quadrilateral(v: &[Point]) -> Option<RecognizedShape> {
    if v.len() != 4 || polygon_area(v) < 8.0 {
        return None;
    }
    let edges: Vec<Point> = (0..4).map(|i| v[(i + 1) % 4].sub(v[i])).collect();
    let lens: Vec<f32> = edges.iter().map(|e| e.length()).collect();
    let min_l = lens.iter().copied().fold(f32::INFINITY, f32::min);
    let max_l = lens.iter().copied().fold(0.0f32, f32::max);
    if min_l < 1e-3 || !min_l.is_finite() {
        return None;
    }
    let par02 = cross(edges[0], edges[2]).abs() / (lens[0] * lens[2]);
    let par13 = cross(edges[1], edges[3]).abs() / (lens[1] * lens[3]);
    let center = segment_intersection(v[0], v[2], v[1], v[3]).unwrap_or_else(|| centroid(v));

    // Rhombus / diamond: four roughly equal sides forming a parallelogram.
    let all_sides_equal = max_l / min_l <= 1.30;
    if all_sides_equal && par02 <= 0.30 && par13 <= 0.30 {
        let da = v[2].sub(v[0]);
        let db = v[3].sub(v[1]);
        let la = da.length();
        let lb = db.length();
        if la > 3.0 && lb > 3.0 {
            let dir_a_raw = normalize(da)?;
            let dir_b_raw = normalize(db)?;
            let dir_a = snap_vector_axis(Point::new(dir_a_raw.x, dir_a_raw.y), AXIS_SNAP_DEG);
            let dir_a = normalize(dir_a)?;
            let mut dir_b = Point::new(-dir_a.y, dir_a.x);
            if dot(dir_b, dir_b_raw) < 0.0 {
                dir_b = Point::new(-dir_b.x, -dir_b.y);
            }
            let p0 = center.add(-dir_a.x * la * 0.5, -dir_a.y * la * 0.5);
            let p1 = center.add(-dir_b.x * lb * 0.5, -dir_b.y * lb * 0.5);
            let p2 = center.add(dir_a.x * la * 0.5, dir_a.y * la * 0.5);
            let p3 = center.add(dir_b.x * lb * 0.5, dir_b.y * lb * 0.5);
            return Some(RecognizedShape {
                kind: ShapeKind::Diamond,
                geometry: ShapeGeometry::Freeform(vec![p0, p1, p2, p3]),
                corner_radius: 0.0,
                rotation: 0.0,
            });
        }
    }

    // Parallelogram: both pairs of opposite sides parallel AND equal in
    // length (a kite can have near-parallel opposite sides but unequal legs).
    let opp_equal = (lens[0] - lens[2]).abs() / lens[0].max(lens[2]) <= 0.16
        && (lens[1] - lens[3]).abs() / lens[1].max(lens[3]) <= 0.16;
    if par02 <= 0.20 && par13 <= 0.20 && opp_equal {
        // edges[2] = v3 - v2 points opposite to edges[0] = v1 - v0, and
        // edges[3] = v0 - v3 points opposite to edges[1] = v2 - v1.
        let u = Point::new(
            (edges[0].x - edges[2].x) * 0.25,
            (edges[0].y - edges[2].y) * 0.25,
        );
        let w = Point::new(
            (edges[1].x - edges[3].x) * 0.25,
            (edges[1].y - edges[3].y) * 0.25,
        );
        let u = snap_vector_axis(Point::new(u.x, u.y), AXIS_SNAP_DEG);
        let w = snap_vector_axis(Point::new(w.x, w.y), AXIS_SNAP_DEG);
        if u.length() > 2.0 && w.length() > 2.0 && cross(u, w).abs() > 1.0 {
            let p0 = center.sub(u).sub(w);
            let p1 = center.add(u.x, u.y).sub(w);
            let p2 = center.add(u.x + w.x, u.y + w.y);
            let p3 = center.sub(u).add(w.x, w.y);
            return Some(RecognizedShape {
                kind: ShapeKind::Parallelogram,
                geometry: ShapeGeometry::Freeform(vec![p0, p1, p2, p3]),
                corner_radius: 0.0,
                rotation: 0.0,
            });
        }
    }

    // Trapezoid: exactly one pair of opposite sides parallel.
    let (a, b, c, d) = if par02 <= 0.22 && par13 > 0.28 {
        (v[0], v[1], v[2], v[3])
    } else if par13 <= 0.22 && par02 > 0.28 {
        // Rotate the vertex list so the parallel bases become (a,b) and (c,d).
        (v[1], v[2], v[3], v[0])
    } else {
        return None;
    };
    let e0 = b.sub(a);
    let e2 = c.sub(d); // direction d → c is parallel to a → b
    let dir0 = normalize(e0)?;
    let dir2 = normalize(e2)?;
    let dir_raw = normalize(dir0.add(dir2.x, dir2.y))?;
    let dir = normalize(snap_vector_axis(
        Point::new(dir_raw.x, dir_raw.y),
        AXIS_SNAP_DEG,
    ))?;
    let len_a = e0.length();
    let len_b = e2.length();
    if len_a < 2.0 || len_b < 2.0 {
        return None;
    }
    let mid_a = Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
    let mid_b = Point::new((c.x + d.x) * 0.5, (c.y + d.y) * 0.5);
    let p0 = mid_a.add(-dir.x * len_a * 0.5, -dir.y * len_a * 0.5);
    let p1 = mid_a.add(dir.x * len_a * 0.5, dir.y * len_a * 0.5);
    let p2 = mid_b.add(dir.x * len_b * 0.5, dir.y * len_b * 0.5);
    let p3 = mid_b.add(-dir.x * len_b * 0.5, -dir.y * len_b * 0.5);
    Some(RecognizedShape {
        kind: ShapeKind::Trapezoid,
        geometry: ShapeGeometry::Freeform(vec![p0, p1, p2, p3]),
        corner_radius: 0.0,
        rotation: 0.0,
    })
}

// ---------------------------------------------------------------------------
// Regular polygons & stars
// ---------------------------------------------------------------------------

fn recognize_regular_polygon(v: &[Point]) -> Option<RecognizedShape> {
    let n = v.len();
    if !(5..=12).contains(&n) {
        return None;
    }
    let c = centroid(v);
    let mut radii = Vec::with_capacity(n);
    for p in v {
        let r = dist(c, *p);
        if r < 2.0 || !r.is_finite() {
            return None;
        }
        radii.push(r);
    }
    let mean_r = radii.iter().sum::<f32>() / n as f32;
    let var = radii
        .iter()
        .map(|r| {
            let d = *r - mean_r;
            d * d
        })
        .sum::<f32>()
        / n as f32;
    if var.sqrt() / mean_r > 0.13 {
        return None;
    }
    let mut sides = Vec::with_capacity(n);
    for i in 0..n {
        sides.push(dist(v[i], v[(i + 1) % n]));
    }
    let min_s = sides.iter().copied().fold(f32::INFINITY, f32::min);
    let max_s = sides.iter().copied().fold(0.0f32, f32::max);
    if min_s < 1e-3 || max_s / min_s > 1.38 {
        return None;
    }
    let target_turn = TAU / n as f32;
    for i in 0..n {
        let turn = turn_angle(v[(i + n - 1) % n], v[i], v[(i + 1) % n]);
        if (turn - target_turn).abs() > 0.36 {
            return None;
        }
    }
    // Vertex angles modulo the rotational symmetry step.
    let (mut sx, mut sy) = (0f32, 0f32);
    for p in v {
        let a = (p.y - c.y).atan2(p.x - c.x);
        sx += (a * n as f32).sin();
        sy += (a * n as f32).cos();
    }
    if sx.hypot(sy) < 1e-4 {
        return None;
    }
    let base_angle = sx.atan2(sy) / n as f32;
    let step_deg = 360.0 / n as f32;
    let mut angle_deg = base_angle.to_degrees() + 90.0;
    let mut red = angle_deg.rem_euclid(step_deg);
    if red > step_deg * 0.5 {
        red -= step_deg;
    }
    angle_deg = if red.abs() <= 10.0 { 0.0 } else { red };
    let kind = match n {
        5 => ShapeKind::Pentagon,
        6 => ShapeKind::Hexagon,
        8 => ShapeKind::Octagon,
        _ => ShapeKind::Polygon,
    };
    Some(RecognizedShape {
        kind,
        geometry: ShapeGeometry::Polygon {
            center: c,
            radius: mean_r,
            sides: n as u32,
            angle_deg,
        },
        corner_radius: 0.0,
        rotation: 0.0,
    })
}

fn recognize_star(v: &[Point]) -> Option<RecognizedShape> {
    if v.len() != 10 {
        return None;
    }
    let c0 = centroid(v);
    let radii0: Vec<f32> = v.iter().map(|p| dist(c0, *p)).collect();
    let sum_even: f32 = radii0.iter().step_by(2).sum();
    let sum_odd: f32 = radii0.iter().skip(1).step_by(2).sum();
    let parity = if sum_even >= sum_odd { 0usize } else { 1usize };
    let outer_pts: Vec<Point> = (0..5).map(|k| v[(parity + 2 * k) % 10]).collect();
    let c = centroid(&outer_pts);
    let mut outer_r = Vec::with_capacity(5);
    let mut inner_r = Vec::with_capacity(5);
    for k in 0..5 {
        let op = v[(parity + 2 * k) % 10];
        let ip = v[(parity + 2 * k + 1) % 10];
        outer_r.push(dist(c, op));
        inner_r.push(dist(c, ip));
    }
    let mean_o = outer_r.iter().sum::<f32>() / 5.0;
    let mean_i = inner_r.iter().sum::<f32>() / 5.0;
    if mean_o < 4.0 || mean_i < 2.0 {
        return None;
    }
    let ratio = mean_i / mean_o;
    if !(0.20..=0.70).contains(&ratio) {
        return None;
    }
    let rel = |vals: &[f32], mean: f32| -> f32 {
        let var = vals
            .iter()
            .map(|r| {
                let d = *r - mean;
                d * d
            })
            .sum::<f32>()
            / vals.len() as f32;
        var.sqrt() / mean
    };
    if rel(&outer_r, mean_o) > 0.16 || rel(&inner_r, mean_i) > 0.22 {
        return None;
    }
    let step = TAU / 5.0;
    let (mut sx, mut sy) = (0f32, 0f32);
    for p in &outer_pts {
        let a = (p.y - c.y).atan2(p.x - c.x);
        sx += (a * 5.0).sin();
        sy += (a * 5.0).cos();
    }
    if sx.hypot(sy) < 1e-4 {
        return None;
    }
    let phi0 = sx.atan2(sy) / 5.0;
    let ang_dist = |a: f32, b: f32| -> f32 {
        let mut d = (a - b) % TAU;
        if d > PI {
            d -= TAU;
        } else if d < -PI {
            d += TAU;
        }
        d.abs()
    };
    // Outer points must sit on the 5-fold grid, inner points halfway between.
    for p in v {
        let a = (p.y - c.y).atan2(p.x - c.x);
        let is_outer = outer_pts.iter().any(|o| dist(*o, *p) < 1e-4);
        let grid = if is_outer {
            let k = ((a - phi0) / step).round();
            phi0 + k * step
        } else {
            let k = ((a - (phi0 + step * 0.5)) / step).round();
            phi0 + step * 0.5 + k * step
        };
        if ang_dist(a, grid) > 0.36 {
            return None;
        }
    }
    let mut phi = phi0;
    // Snap the star point-up when it is close to the canonical orientation.
    let up = -FRAC_PI_2;
    let mut delta = (phi - up) % step;
    if delta > step * 0.5 {
        delta -= step;
    } else if delta < -step * 0.5 {
        delta += step;
    }
    if delta.abs() <= 10.0f32.to_radians() {
        phi = up;
    }
    let pts: Vec<Point> = (0..5)
        .flat_map(|k| {
            let ao = phi + k as f32 * step;
            let ai = ao + step * 0.5;
            [
                Point::new(c.x + mean_o * ao.cos(), c.y + mean_o * ao.sin()),
                Point::new(c.x + mean_i * ai.cos(), c.y + mean_i * ai.sin()),
            ]
        })
        .collect();
    Some(RecognizedShape {
        kind: ShapeKind::Star,
        geometry: ShapeGeometry::Freeform(pts),
        corner_radius: 0.0,
        rotation: 0.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_pts(a: Point, b: Point, n: usize) -> Vec<Point> {
        (0..=n)
            .map(|i| {
                let t = i as f32 / n as f32;
                Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
            })
            .collect()
    }

    fn rect_pts(r: Rect, n: usize) -> Vec<Point> {
        // Closed clockwise perimeter walk.
        let corners = [
            Point::new(r.x, r.y),
            Point::new(r.right(), r.y),
            Point::new(r.right(), r.bottom()),
            Point::new(r.x, r.bottom()),
            Point::new(r.x, r.y),
        ];
        let mut out = Vec::new();
        let per_side = n / 4;
        for pair in corners.windows(2) {
            out.extend(line_pts(pair[0], pair[1], per_side));
        }
        out
    }

    fn circle_pts(cx: f32, cy: f32, rx: f32, ry: f32, n: usize) -> Vec<Point> {
        (0..=n)
            .map(|i| {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                Point::new(cx + rx * a.cos(), cy + ry * a.sin())
            })
            .collect()
    }

    fn tri_pts(r: Rect, n: usize) -> Vec<Point> {
        let a = Point::new(r.x + r.w / 2.0, r.y);
        let b = Point::new(r.right(), r.bottom());
        let c = Point::new(r.x, r.bottom());
        let mut out = line_pts(a, b, n);
        out.extend(line_pts(b, c, n));
        out.extend(line_pts(c, a, n));
        out
    }

    fn rounded_rect_pts(r: Rect, radius: f32, n: usize) -> Vec<Point> {
        use std::f32::consts::{FRAC_PI_2, PI};
        let mut out = Vec::new();
        let arc = |cx: f32, cy: f32, a0: f32, out: &mut Vec<Point>| {
            let steps = (n / 8).max(2);
            for i in 0..=steps {
                let a = a0 + (i as f32 / steps as f32) * FRAC_PI_2;
                out.push(Point::new(cx + radius * a.cos(), cy + radius * a.sin()));
            }
        };
        let (x, y, w, h) = (r.x, r.y, r.w, r.h);
        let side = n / 4;
        out.extend(line_pts(
            Point::new(x + radius, y),
            Point::new(x + w - radius, y),
            side,
        ));
        arc(x + w - radius, y + radius, -FRAC_PI_2, &mut out);
        out.extend(line_pts(
            Point::new(x + w, y + radius),
            Point::new(x + w, y + h - radius),
            side,
        ));
        arc(x + w - radius, y + h - radius, 0.0, &mut out);
        out.extend(line_pts(
            Point::new(x + w - radius, y + h),
            Point::new(x + radius, y + h),
            side,
        ));
        arc(x + radius, y + h - radius, FRAC_PI_2, &mut out);
        out.extend(line_pts(
            Point::new(x, y + h - radius),
            Point::new(x, y + radius),
            side,
        ));
        arc(x + radius, y + radius, PI, &mut out);
        out
    }

    fn polygon_pts(verts: &[Point], n: usize) -> Vec<Point> {
        let mut out = Vec::new();
        for i in 0..verts.len() {
            out.extend(line_pts(verts[i], verts[(i + 1) % verts.len()], n));
        }
        out
    }

    fn regular_pts(cx: f32, cy: f32, r: f32, sides: usize, start_deg: f32, n: usize) -> Vec<Point> {
        let verts: Vec<Point> = (0..sides)
            .map(|i| {
                let a = (start_deg + i as f32 * 360.0 / sides as f32).to_radians();
                Point::new(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        polygon_pts(&verts, n)
    }

    fn star_pts(cx: f32, cy: f32, outer: f32, inner: f32, start_deg: f32, n: usize) -> Vec<Point> {
        let verts: Vec<Point> = (0..10)
            .map(|i| {
                let a = (start_deg + i as f32 * 36.0).to_radians();
                let r = if i % 2 == 0 { outer } else { inner };
                Point::new(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        polygon_pts(&verts, n)
    }

    fn arrow_pts(
        tail: Point,
        tip: Point,
        head_len: f32,
        head_angle_deg: f32,
        n: usize,
    ) -> Vec<Point> {
        let axis = tip.sub(tail);
        let len = axis.length();
        let u = Point::new(axis.x / len, axis.y / len);
        let perp = Point::new(-u.y, u.x);
        let back = Point::new(
            -u.x * head_len * head_angle_deg.to_radians().cos(),
            -u.y * head_len * head_angle_deg.to_radians().cos(),
        );
        let side = Point::new(
            perp.x * head_len * head_angle_deg.to_radians().sin(),
            perp.y * head_len * head_angle_deg.to_radians().sin(),
        );
        let w1 = tip.add(back.x + side.x, back.y + side.y);
        let w2 = tip.add(back.x - side.x, back.y - side.y);
        let mut out = line_pts(tail, tip, n);
        out.extend(line_pts(tip, w1, n / 2));
        out.extend(line_pts(w1, w2, n));
        out
    }

    #[test]
    fn recognizes_straight_lines_in_all_directions() {
        let h = recognize(&line_pts(
            Point::new(20.0, 100.0),
            Point::new(320.0, 100.0),
            40,
        ))
        .unwrap();
        assert_eq!(h.kind, ShapeKind::Line);
        let v = recognize(&line_pts(
            Point::new(100.0, 20.0),
            Point::new(100.0, 320.0),
            40,
        ))
        .unwrap();
        assert_eq!(v.kind, ShapeKind::Line);
        let d = recognize(&line_pts(
            Point::new(20.0, 20.0),
            Point::new(300.0, 280.0),
            40,
        ))
        .unwrap();
        assert_eq!(d.kind, ShapeKind::Line);
    }

    #[test]
    fn straight_line_is_perfectly_straight_between_its_endpoints() {
        // A wobbly diagonal: all interpolated points must land on the fitted
        // line and keep the original endpoints/direction.
        let mut shaky: Vec<Point> = (0..=40)
            .map(|i| {
                let t = i as f32 / 40.0;
                Point::new(
                    20.0 + 280.0 * t,
                    40.0 + 160.0 * t + 6.0 * (t * PI * 3.0).sin(),
                )
            })
            .collect();
        shaky.push(Point::new(300.0, 200.0));
        let rec = recognize(&shaky).unwrap();
        assert_eq!(rec.kind, ShapeKind::Line);
        match rec.geometry {
            ShapeGeometry::Line { start, end } => {
                let a = Point::new(20.0, 40.0);
                let b = Point::new(300.0, 200.0);
                assert!(start.distance(a) < 4.0, "start {start:?} vs {a:?}");
                assert!(end.distance(b) < 4.0, "end {end:?} vs {b:?}");
                // Direction preserved (not reversed).
                assert!(end.x > start.x && end.y > start.y);
            }
            other => panic!("expected line, got {other:?}"),
        }
    }

    #[test]
    fn recognizes_rectangle_square_circle_ellipse_triangle() {
        let rect = Rect::from_xywh(40.0, 60.0, 320.0, 180.0);
        let r = recognize(&rect_pts(rect, 160)).unwrap();
        assert_eq!(r.kind, ShapeKind::Rectangle, "got {:?}", r.kind);

        let square = Rect::from_xywh(50.0, 50.0, 200.0, 200.0);
        let s = recognize(&rect_pts(square, 160)).unwrap();
        assert_eq!(s.kind, ShapeKind::Rectangle, "square is a rectangle");
        match s.geometry {
            ShapeGeometry::Rect(r) => assert!((r.w - r.h).abs() < 0.01, "square sides equal"),
            other => panic!("expected rect, got {other:?}"),
        }

        let c = recognize(&circle_pts(200.0, 200.0, 100.0, 100.0, 120)).unwrap();
        assert_eq!(c.kind, ShapeKind::Circle, "got {:?}", c.kind);
        assert!(
            matches!(c.geometry, ShapeGeometry::Circle { radius, .. } if (radius - 100.0).abs() < 3.0),
            "recognised circle must carry Circle geometry, got {:?}",
            c.geometry
        );

        let e = recognize(&circle_pts(200.0, 200.0, 160.0, 80.0, 120)).unwrap();
        assert_eq!(e.kind, ShapeKind::Ellipse, "got {:?}", e.kind);
        assert!(
            matches!(e.geometry, ShapeGeometry::Ellipse(_)),
            "recognised ellipse must carry Ellipse geometry, got {:?}",
            e.geometry
        );

        let tr = recognize(&tri_pts(Rect::from_xywh(40.0, 40.0, 240.0, 200.0), 30)).unwrap();
        assert_eq!(tr.kind, ShapeKind::Triangle, "got {:?}", tr.kind);
        assert!(
            matches!(tr.geometry, ShapeGeometry::Triangle(_)),
            "recognised triangle must carry Triangle geometry, got {:?}",
            tr.geometry
        );
    }

    #[test]
    fn recognized_shapes_hit_test_their_outline_not_bbox_corners() {
        use crate::drawing::objects::{Object, ObjectGeometry, ShapeData};
        let make = |rec: RecognizedShape| {
            Object::new(
                1,
                ObjectGeometry::Shape(ShapeData {
                    kind: rec.kind,
                    geometry: rec.geometry,
                    width: 4.0,
                    fill: None,
                    corner_radius: rec.corner_radius,
                }),
                [0, 0, 0],
                1.0,
            )
        };
        // Circle: radius 100 centred at (200, 200).
        let circle = make(recognize(&circle_pts(200.0, 200.0, 100.0, 100.0, 120)).unwrap());
        assert!(circle.hit_test(Point::new(300.0, 200.0), 0.0), "right edge");
        assert!(
            circle.hit_test(Point::new(200.0, 300.0), 0.0),
            "bottom edge"
        );
        assert!(
            circle.hit_test(Point::new(129.0, 129.0), 0.0),
            "diagonal edge"
        );
        assert!(
            !circle.hit_test(Point::new(107.0, 107.0), 0.0),
            "bounding-box corner lies outside the circle"
        );
        // Ellipse: rx 160, ry 80 around (200, 200).
        let ellipse = make(recognize(&circle_pts(200.0, 200.0, 160.0, 80.0, 120)).unwrap());
        assert!(
            ellipse.hit_test(Point::new(360.0, 200.0), 0.0),
            "right vertex"
        );
        assert!(
            ellipse.hit_test(Point::new(313.0, 257.0), 0.0),
            "diagonal edge"
        );
        assert!(
            !ellipse.hit_test(Point::new(330.0, 260.0), 0.0),
            "ellipse bbox corner is outside the outline"
        );
        // Triangle with bbox (40, 40, 240, 200): apex (160, 40), base corners.
        let tri = make(recognize(&tri_pts(Rect::from_xywh(40.0, 40.0, 240.0, 200.0), 30)).unwrap());
        // (160,40) → (40,240), (280,240): midpoints (100,140) and (220,140).
        assert!(
            tri.hit_test(Point::new(100.0, 140.0), 0.0),
            "left slope midpoint"
        );
        assert!(
            tri.hit_test(Point::new(220.0, 140.0), 0.0),
            "right slope midpoint"
        );
        assert!(tri.hit_test(Point::new(160.0, 240.0), 0.0), "base midpoint");
        assert!(
            !tri.hit_test(Point::new(52.0, 52.0), 0.0),
            "top-left bbox corner is outside the triangle"
        );
    }

    #[test]
    fn snaps_nearly_axis_aligned_lines_to_exact_axes() {
        let mut shaky = line_pts(Point::new(20.0, 100.0), Point::new(320.0, 104.0), 40);
        for (i, p) in shaky.iter_mut().enumerate() {
            p.y += ((i % 3) as f32 - 1.0) * 1.5;
        }
        match recognize(&shaky).unwrap().geometry {
            ShapeGeometry::Line { start, end } => {
                assert_eq!(start.y, end.y, "horizontal line must be snapped flat");
                assert!((start.y - 102.0).abs() < 2.0, "keeps the average position");
            }
            other => panic!("expected a line, got {other:?}"),
        }
        match recognize(&line_pts(
            Point::new(100.0, 20.0),
            Point::new(103.0, 320.0),
            40,
        ))
        .unwrap()
        .geometry
        {
            ShapeGeometry::Line { start, end } => {
                assert_eq!(start.x, end.x, "vertical line must be snapped straight")
            }
            other => panic!("expected a line, got {other:?}"),
        }
    }

    #[test]
    fn detects_rounded_rectangle_corner_radius() {
        let r = Rect::from_xywh(40.0, 60.0, 320.0, 180.0);
        let rounded = recognize(&rounded_rect_pts(r, 24.0, 160)).unwrap();
        assert_eq!(rounded.kind, ShapeKind::Rectangle);
        assert!(
            rounded.corner_radius > 10.0 && rounded.corner_radius < 40.0,
            "radius {}",
            rounded.corner_radius
        );
        let sharp = recognize(&rect_pts(r, 160)).unwrap();
        assert_eq!(sharp.corner_radius, 0.0, "sharp rectangles stay sharp");
    }

    #[test]
    fn rejects_tiny_or_ambiguous_input() {
        assert!(recognize(&[]).is_none());
        assert!(recognize(&[Point::new(1.0, 1.0); 10]).is_none());
        // Tiny scribble below the minimum size is rejected.
        let tiny: Vec<Point> = (0..10)
            .map(|i| Point::new(10.0 + i as f32 * 0.1, 10.0))
            .collect();
        assert!(recognize(&tiny).is_none());
        // A checkmark is not a line or an arrow and must stay freehand.
        let mut check = line_pts(Point::new(30.0, 70.0), Point::new(80.0, 130.0), 10);
        check.extend(line_pts(
            Point::new(80.0, 130.0),
            Point::new(190.0, 25.0),
            14,
        ));
        assert!(recognize(&check).is_none(), "checkmark stays freehand");
        // An open "L" shape also stays freehand.
        let mut l_shape = line_pts(Point::new(40.0, 40.0), Point::new(40.0, 180.0), 12);
        l_shape.extend(line_pts(
            Point::new(40.0, 180.0),
            Point::new(160.0, 180.0),
            12,
        ));
        assert!(recognize(&l_shape).is_none(), "open L stays freehand");
    }

    #[test]
    fn recognized_geometry_stays_inside_the_drawn_bounds() {
        let pts = circle_pts(300.0, 200.0, 90.0, 60.0, 100);
        let rec = recognize(&pts).unwrap();
        let b = match rec.geometry {
            ShapeGeometry::Rect(r) | ShapeGeometry::Ellipse(r) | ShapeGeometry::Triangle(r) => r,
            ShapeGeometry::Line { start, end } => Rect::from_points(start, end),
            ShapeGeometry::Circle { center, radius } => Rect::from_xywh(
                center.x - radius,
                center.y - radius,
                radius * 2.0,
                radius * 2.0,
            ),
            ShapeGeometry::Polygon { center, radius, .. } => Rect::from_xywh(
                center.x - radius,
                center.y - radius,
                radius * 2.0,
                radius * 2.0,
            ),
            ShapeGeometry::Freeform(_) => Rect::from_xywh(0.0, 0.0, 0.0, 0.0),
        };
        assert!(
            (b.x - 210.0).abs() < 2.0 && (b.y - 140.0).abs() < 2.0,
            "{b:?}"
        );
        assert!(
            (b.w - 180.0).abs() < 4.0 && (b.h - 120.0).abs() < 4.0,
            "{b:?}"
        );
    }

    #[test]
    fn recognizes_arrows_with_symmetric_head_direction() {
        for (tail, tip) in [
            (Point::new(40.0, 120.0), Point::new(360.0, 120.0)),
            (Point::new(200.0, 40.0), Point::new(200.0, 380.0)),
            (Point::new(50.0, 60.0), Point::new(330.0, 250.0)),
        ] {
            let pts = arrow_pts(tail, tip, 50.0, 35.0, 20);
            let rec = recognize(&pts).expect("arrow recognized");
            assert_eq!(rec.kind, ShapeKind::Arrow, "tail {tail:?} tip {tip:?}");
            match rec.geometry {
                ShapeGeometry::Line { start, end } => {
                    assert!(start.distance(tail) < 8.0, "tail {start:?} vs {tail:?}");
                    assert!(end.distance(tip) < 8.0, "tip {end:?} vs {tip:?}");
                }
                other => panic!("expected line geometry, got {other:?}"),
            }
        }
        // A horizontal arrow snaps perfectly horizontal.
        let pts = arrow_pts(
            Point::new(40.0, 120.0),
            Point::new(360.0, 123.0),
            50.0,
            35.0,
            20,
        );
        match recognize(&pts).unwrap().geometry {
            ShapeGeometry::Line { start, end } => assert_eq!(start.y, end.y),
            other => panic!("expected arrow, got {other:?}"),
        }
        // A line with a one-sided hook is neither a line nor an arrow and
        // must stay freehand.
        let mut hook = line_pts(Point::new(40.0, 200.0), Point::new(360.0, 200.0), 30);
        hook.extend(line_pts(
            Point::new(360.0, 200.0),
            Point::new(320.0, 160.0),
            10,
        ));
        assert!(recognize(&hook).is_none(), "one-sided hook stays freehand");
    }

    #[test]
    fn single_arrow_drawn_tip_first_keeps_head_at_tip() {
        let tail = Point::new(40.0, 200.0);
        let tip = Point::new(360.0, 200.0);
        let mut pts = arrow_pts(tail, tip, 50.0, 35.0, 20);
        pts.reverse();
        let rec = recognize(&pts).expect("reversed arrow recognized");
        assert_eq!(rec.kind, ShapeKind::Arrow);
        match rec.geometry {
            ShapeGeometry::Line { start, end } => {
                assert!(start.distance(tail) < 8.0, "tail {start:?}");
                assert!(end.distance(tip) < 8.0, "tip {end:?}");
            }
            other => panic!("expected arrow, got {other:?}"),
        }
    }

    #[test]
    fn rotated_rectangles_keep_orientation_and_axis_near_rectangles_snap() {
        let r = Rect::from_center(0.0, 0.0, 240.0, 120.0);
        for deg in [20.0f32, -35.0, 60.0] {
            let pts: Vec<Point> = rect_pts(r, 160)
                .into_iter()
                .map(|p| rotate_point(p.add(300.0, 250.0), Point::new(300.0, 250.0), deg))
                .collect();
            let rec = recognize(&pts).expect("rotated rect recognized");
            assert_eq!(rec.kind, ShapeKind::Rectangle, "deg {deg}");
            let expected = {
                let mut d = deg % 90.0;
                if d > 45.0 {
                    d -= 90.0;
                } else if d <= -45.0 {
                    d += 90.0;
                }
                d
            };
            assert!(
                (rec.rotation - expected).abs() < 3.0,
                "deg {deg}: rotation {} vs {expected}",
                rec.rotation
            );
            match rec.geometry {
                ShapeGeometry::Rect(rr) => {
                    let (a, b) = (rr.w.max(rr.h), rr.w.min(rr.h));
                    assert!((a - 240.0).abs() < 6.0, "long side {a}");
                    assert!((b - 120.0).abs() < 6.0, "short side {b}");
                    assert!((rr.center().x - 300.0).abs() < 2.0);
                    assert!((rr.center().y - 250.0).abs() < 2.0);
                }
                other => panic!("expected rect, got {other:?}"),
            }
        }
        // 4° tilt snaps flat on the horizontal axis.
        let pts: Vec<Point> = rect_pts(r, 160)
            .into_iter()
            .map(|p| rotate_point(p.add(300.0, 250.0), Point::new(300.0, 250.0), 4.0))
            .collect();
        let rec = recognize(&pts).unwrap();
        assert_eq!(rec.rotation, 0.0);
    }

    #[test]
    fn near_square_becomes_exact_square() {
        let pts = rect_pts(Rect::from_xywh(100.0, 80.0, 210.0, 194.0), 160);
        let rec = recognize(&pts).unwrap();
        assert_eq!(rec.kind, ShapeKind::Rectangle);
        match rec.geometry {
            ShapeGeometry::Rect(r) => {
                assert!((r.w - r.h).abs() < 1e-3, "exact square: {r:?}");
                assert!((r.center().x - 205.0).abs() < 1.5);
                assert!((r.center().y - 177.0).abs() < 1.5);
            }
            other => panic!("expected rect, got {other:?}"),
        }
    }

    #[test]
    fn recognizes_diamond_parallelogram_trapezoid_and_regular_shapes() {
        // Diamond: vertices at top/right/bottom/left.
        let diamond = vec![
            Point::new(200.0, 60.0),
            Point::new(300.0, 180.0),
            Point::new(200.0, 300.0),
            Point::new(100.0, 180.0),
        ];
        let rec = recognize(&polygon_pts(&diamond, 20)).expect("diamond");
        assert_eq!(rec.kind, ShapeKind::Diamond, "got {:?}", rec.kind);
        match rec.geometry {
            ShapeGeometry::Freeform(pts) => {
                assert_eq!(pts.len(), 4);
                let bb = super::bounds(&pts).unwrap();
                assert!((bb.center().x - 200.0).abs() < 3.0);
                assert!((bb.center().y - 180.0).abs() < 3.0);
            }
            other => panic!("expected freeform diamond, got {other:?}"),
        }

        // Parallelogram.
        let para = vec![
            Point::new(140.0, 80.0),
            Point::new(380.0, 80.0),
            Point::new(300.0, 240.0),
            Point::new(60.0, 240.0),
        ];
        let rec = recognize(&polygon_pts(&para, 20)).expect("parallelogram");
        assert_eq!(rec.kind, ShapeKind::Parallelogram, "got {:?}", rec.kind);

        // Trapezoid.
        let trap = vec![
            Point::new(130.0, 80.0),
            Point::new(310.0, 80.0),
            Point::new(380.0, 240.0),
            Point::new(60.0, 240.0),
        ];
        let rec = recognize(&polygon_pts(&trap, 20)).expect("trapezoid");
        assert_eq!(rec.kind, ShapeKind::Trapezoid, "got {:?}", rec.kind);

        // Right triangle.
        let right = vec![
            Point::new(80.0, 80.0),
            Point::new(80.0, 240.0),
            Point::new(320.0, 240.0),
        ];
        let rec = recognize(&polygon_pts(&right, 20)).expect("right triangle");
        assert_eq!(rec.kind, ShapeKind::RightTriangle, "got {:?}", rec.kind);

        // Regular pentagon, hexagon, octagon (orientation preserved: point-up
        // for pentagon/hexagon, flat-top for octagon).
        for (sides, kind, start, expected_angle) in [
            (5usize, ShapeKind::Pentagon, -90.0f32, 0.0f32),
            (6, ShapeKind::Hexagon, -90.0, 0.0),
            (8, ShapeKind::Octagon, -67.5, 22.5),
        ] {
            let pts = regular_pts(300.0, 250.0, 100.0, sides, start, 16);
            let rec = recognize(&pts).unwrap_or_else(|| panic!("{sides}-gon not recognized"));
            assert_eq!(rec.kind, kind, "{sides}-gon got {:?}", rec.kind);
            match rec.geometry {
                ShapeGeometry::Polygon {
                    center,
                    radius,
                    sides: got_sides,
                    angle_deg,
                } => {
                    assert_eq!(got_sides, sides as u32);
                    assert!((center.x - 300.0).abs() < 3.0 && (center.y - 250.0).abs() < 3.0);
                    assert!((radius - 100.0).abs() < 4.0, "radius {radius}");
                    assert!(
                        (angle_deg - expected_angle).abs() < 1.0,
                        "{sides}-gon orientation: got {angle_deg}, expected {expected_angle}"
                    );
                }
                other => panic!("expected polygon geometry, got {other:?}"),
            }
        }
        // A deliberately rotated hexagon preserves its orientation.
        let rotated = regular_pts(300.0, 250.0, 100.0, 6, -90.0 + 25.0, 16);
        let rec = recognize(&rotated).expect("rotated hexagon");
        assert_eq!(rec.kind, ShapeKind::Hexagon);
        match rec.geometry {
            ShapeGeometry::Polygon { angle_deg, .. } => {
                assert!(
                    (angle_deg - 25.0).abs() < 2.0,
                    "rotated hexagon: {angle_deg}"
                );
            }
            other => panic!("expected polygon geometry, got {other:?}"),
        }

        // Five-point star.
        let pts = star_pts(260.0, 240.0, 120.0, 50.0, -90.0, 8);
        let rec = recognize(&pts).expect("star");
        assert_eq!(rec.kind, ShapeKind::Star, "got {:?}", rec.kind);
        match rec.geometry {
            ShapeGeometry::Freeform(pts) => assert_eq!(pts.len(), 10),
            other => panic!("expected star freeform, got {other:?}"),
        }
    }

    #[test]
    fn rotated_isosceles_triangle_keeps_apex_direction() {
        // Pointing right: base vertical at x=100, apex at (340, 200).
        let tri = vec![
            Point::new(100.0, 80.0),
            Point::new(340.0, 200.0),
            Point::new(100.0, 320.0),
        ];
        let rec = recognize(&polygon_pts(&tri, 25)).expect("triangle");
        assert_eq!(rec.kind, ShapeKind::Triangle);
        assert!(
            (rec.rotation - 90.0).abs() < 1.0,
            "rotation {}",
            rec.rotation
        );
        // The local Triangle geometry rotates the apex to the right.
        match rec.geometry {
            ShapeGeometry::Triangle(r) => {
                let pivot = r.center();
                let local_apex = Point::new(r.x + r.w * 0.5, r.y);
                let apex = rotate_point(local_apex, pivot, rec.rotation);
                assert!(apex.distance(Point::new(340.0, 200.0)) < 5.0, "{apex:?}");
            }
            other => panic!("expected triangle geometry, got {other:?}"),
        }
    }

    #[test]
    fn recognizes_wobbly_arrow_and_rotated_rectangle_with_noise() {
        // Slightly wobbly arrow with an uneven head still snaps to a clean
        // horizontal arrow with a symmetric rendered head.
        let tail = Point::new(60.0, 200.0);
        let tip = Point::new(420.0, 202.0);
        let mut arrow: Vec<Point> = (0..=30)
            .map(|i| {
                let t = i as f32 / 30.0;
                let p = tail.lerp(tip, t);
                Point::new(p.x, p.y + 1.6 * (t * PI * 4.0).sin())
            })
            .collect();
        let w1 = Point::new(370.0, 170.0);
        let w2 = Point::new(362.0, 232.0);
        for i in 1..=8 {
            arrow.push(arrow[30].lerp(w1, i as f32 / 8.0));
        }
        for i in 1..=8 {
            arrow.push(w1.lerp(w2, i as f32 / 8.0));
        }
        let rec = recognize(&arrow).expect("wobbly arrow recognized");
        assert_eq!(rec.kind, ShapeKind::Arrow);
        match rec.geometry {
            ShapeGeometry::Line { start, end } => {
                assert_eq!(start.y, end.y, "arrow snaps perfectly horizontal");
                assert!((start.x - 60.0).abs() < 6.0);
                assert!((end.x - 420.0).abs() < 6.0);
            }
            other => panic!("expected arrow line geometry, got {other:?}"),
        }

        // Rotated rectangle with small hand jitter keeps its 25° direction.
        let mut seed = 0xABCD_EF01u32;
        let mut jitter = || -> f32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 16) as f32 / 65535.0 - 0.5) * 3.0
        };
        let r = Rect::from_center(0.0, 0.0, 220.0, 120.0);
        let center = Point::new(320.0, 260.0);
        let mut rect: Vec<Point> = rect_pts(r, 160)
            .into_iter()
            .map(|p| rotate_point(p.add(320.0, 260.0), center, 25.0))
            .collect();
        let rect_len = rect.len();
        for (i, p) in rect.iter_mut().enumerate() {
            if i == 0 || i == rect_len - 1 {
                continue;
            }
            p.x += jitter();
            p.y += jitter();
        }
        let rec = recognize(&rect).expect("noisy rotated rectangle recognized");
        assert_eq!(rec.kind, ShapeKind::Rectangle);
        assert!(
            (rec.rotation - 25.0).abs() < 3.5,
            "rotation {} vs 25",
            rec.rotation
        );
        match rec.geometry {
            ShapeGeometry::Rect(rr) => {
                let (a, b) = (rr.w.max(rr.h), rr.w.min(rr.h));
                assert!((a - 220.0).abs() < 8.0, "long side {a}");
                assert!((b - 120.0).abs() < 8.0, "short side {b}");
            }
            other => panic!("expected rect geometry, got {other:?}"),
        }
    }

    #[test]
    fn rough_hand_drawn_shapes_survive_jitter() {
        // Deterministic jitter applied to a rectangle, a circle, a triangle.
        let mut seed = 12345u32;
        let mut jitter = || -> f32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 16) as f32 / 65535.0 - 0.5) * 4.0
        };
        let mut rect = rect_pts(Rect::from_xywh(60.0, 80.0, 280.0, 160.0), 24);
        for (i, p) in rect.iter_mut().enumerate() {
            if i == 0 {
                continue;
            }
            p.x += jitter();
            p.y += jitter();
        }
        // Keep the loop closed.
        let first_pt = rect[0];
        if let Some(last) = rect.last_mut() {
            *last = first_pt;
        }
        assert_eq!(recognize(&rect).unwrap().kind, ShapeKind::Rectangle);

        let mut circle = circle_pts(250.0, 220.0, 110.0, 105.0, 120);
        for p in circle.iter_mut().skip(1) {
            p.x += jitter();
            p.y += jitter();
        }
        let last_i = circle.len() - 1;
        circle[last_i] = circle[0];
        assert_eq!(recognize(&circle).unwrap().kind, ShapeKind::Circle);

        let mut tri = tri_pts(Rect::from_xywh(80.0, 60.0, 260.0, 220.0), 30);
        for (i, p) in tri.iter_mut().enumerate() {
            if i == 0 {
                continue;
            }
            p.x += jitter();
            p.y += jitter();
        }
        let last_i = tri.len() - 1;
        tri[last_i] = tri[0];
        assert_eq!(recognize(&tri).unwrap().kind, ShapeKind::Triangle);
    }

    fn catalog_stroke(
        outline: &[Point],
        closed: bool,
        scale: f32,
        rotation_deg: f32,
        center: Point,
        noise: f32,
        seed: &mut u32,
    ) -> Vec<Point> {
        let mut pts: Vec<Point> = outline
            .iter()
            .map(|p| {
                let scaled = Point::new(p.x * scale, p.y * scale);
                rotate_point(scaled, Point::new(0.0, 0.0), rotation_deg).add(center.x, center.y)
            })
            .collect();
        if closed {
            let first = pts[0];
            pts.push(first);
        }
        let last_mutable = if closed {
            pts.len().saturating_sub(1)
        } else {
            pts.len()
        };
        for (i, p) in pts.iter_mut().enumerate().skip(1) {
            if noise > 0.0 && i < last_mutable {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let fx = ((*seed >> 16) as f32 / 65535.0 - 0.5) * 2.0;
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let fy = ((*seed >> 16) as f32 / 65535.0 - 0.5) * 2.0;
                p.x += fx * noise;
                p.y += fy * noise;
            }
        }
        if closed {
            let first = pts[0];
            if let Some(last) = pts.last_mut() {
                *last = first;
            }
        }
        pts
    }

    #[test]
    fn all_catalog_shapes_are_recognised_from_clean_rotated_templates() {
        use crate::drawing::shape_catalog::{
            ShapeAlgorithm, ShapeBaseId, ShapeCatalog, ShapePower,
        };
        let cat = ShapeCatalog::global();
        let mut failures = Vec::new();
        for entry in &cat.entries {
            if entry.alias_of.is_some() {
                continue;
            }
            let mut seed = 7u32;
            let pts = catalog_stroke(
                &entry.outline,
                entry.closed,
                140.0,
                17.0,
                Point::new(360.0, 280.0),
                0.0,
                &mut seed,
            );
            let opts = RecognizeOptions {
                power: ShapePower::Medium,
                algo: ShapeAlgorithm::VectorInvariant,
                base: ShapeBaseId::BaseUserGeometry,
                history: Vec::new(),
            };
            let outcome = recognize_detailed(&pts, &opts);
            let got = outcome
                .primary()
                .map(|c| c.shape_id.clone())
                .unwrap_or_else(|| "<none>".into());
            if got != entry.id {
                failures.push(format!(
                    "{} -> {} (expect {}, conf {:?})",
                    entry.id,
                    got,
                    entry.id,
                    outcome.primary().map(|c| c.confidence).unwrap_or(0.0)
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "catalogue template recognition mismatches:\n{}",
            failures.join("\n")
        );
    }

    #[test]
    fn all_catalog_shapes_are_recognised_in_every_power_algo_base_combination() {
        use crate::drawing::shape_catalog::{
            ShapeAlgorithm, ShapeBaseId, ShapeCatalog, ShapePower,
        };
        let cat = ShapeCatalog::global();
        for power in ShapePower::ALL {
            for algo in ShapeAlgorithm::ALL {
                for base in ShapeBaseId::ALL {
                    let opts = RecognizeOptions {
                        power,
                        algo,
                        base,
                        history: Vec::new(),
                    };
                    let mut failures = Vec::new();
                    for entry in &cat.entries {
                        if entry.alias_of.is_some() {
                            continue;
                        }
                        let mut seed = 7u32;
                        let pts = catalog_stroke(
                            &entry.outline,
                            entry.closed,
                            140.0,
                            17.0,
                            Point::new(360.0, 280.0),
                            0.0,
                            &mut seed,
                        );
                        let out = recognize_detailed(&pts, &opts);
                        let got = out
                            .primary()
                            .map(|c| c.shape_id.as_str())
                            .unwrap_or("<none>");
                        if got != entry.id {
                            failures.push(format!(
                                "{} -> {} ({:.3}, thr {:.3})",
                                entry.id,
                                got,
                                out.primary().map(|c| c.confidence).unwrap_or(0.0),
                                out.threshold
                            ));
                        }
                    }
                    assert!(
                        failures.is_empty(),
                        "{power:?}/{algo:?}/{base:?} mismatches: {}",
                        failures.join(", ")
                    );
                }
            }
        }
    }

    #[test]
    fn rough_rare_shapes_are_accepted_by_ultra_and_rejected_by_light() {
        use crate::drawing::shape_catalog::{
            ShapeAlgorithm, ShapeBaseId, ShapeCatalog, ShapePower,
        };
        let cat = ShapeCatalog::global();
        let rare_ids = [
            "heart",
            "crescent",
            "drop",
            "cloud",
            "spiral",
            "lightning",
            "ring",
            "bracket_curly",
            "reuleaux_triangle",
            "reuleaux_polygon",
            "lemniscate",
            "cardioid",
            "superellipse",
            "arbelos",
            "pentagram",
            "hexagram",
            "cylinder",
            "cone",
            "torus",
            "sine_segment",
            "lissajous",
            "star6",
            "arrow_block",
            "flag",
        ];
        let run = |power: ShapePower, algo: ShapeAlgorithm, base: ShapeBaseId| {
            let mut ok = 0usize;
            let mut wrong = Vec::new();
            let mut none = Vec::new();
            for id in rare_ids {
                let entry = cat.get(id).expect("rare shape in catalogue");
                let mut seed = 99u32;
                // Rough sketch: 5% of the shape size added as tremor, rotated.
                let pts = catalog_stroke(
                    &entry.outline,
                    entry.closed,
                    130.0,
                    22.0,
                    Point::new(350.0, 270.0),
                    130.0 * 0.05,
                    &mut seed,
                );
                let opts = RecognizeOptions {
                    power,
                    algo,
                    base,
                    history: Vec::new(),
                };
                let out = recognize_detailed(&pts, &opts);
                match out.primary() {
                    Some(c) if c.shape_id == id => ok += 1,
                    Some(c) => wrong.push(format!("{id}->{}", c.shape_id)),
                    None => none.push(id.to_string()),
                }
            }
            (ok, wrong, none)
        };
        let (ultra_ok, ultra_wrong, ultra_none) = run(
            ShapePower::Ultra,
            ShapeAlgorithm::MultiCandidate,
            ShapeBaseId::BaseProInvariant,
        );
        let (medium_ok, _, _) = run(
            ShapePower::Medium,
            ShapeAlgorithm::VectorInvariant,
            ShapeBaseId::BaseUserGeometry,
        );
        let (light_ok, _, _) = run(
            ShapePower::Light,
            ShapeAlgorithm::VectorInvariant,
            ShapeBaseId::BaseUserGeometry,
        );
        assert!(
            ultra_ok >= rare_ids.len() - 4,
            "ultra should recover rough rare shapes: ok={ultra_ok}/{} wrong={ultra_wrong:?} none={ultra_none:?}",
            rare_ids.len()
        );
        assert!(
            medium_ok >= 17,
            "medium should recognise most moderately rough rare shapes: ok={medium_ok}"
        );
        assert!(
            light_ok <= 8,
            "light must be conservative on 5%-noise sketches: accepted {light_ok}"
        );
        assert!(
            light_ok < medium_ok && medium_ok <= ultra_ok + 2,
            "power ordering: light={light_ok} medium={medium_ok} ultra={ultra_ok}"
        );
    }

    #[test]
    fn power_algo_base_matrix_changes_thresholds_and_history() {
        use crate::drawing::shape_catalog::{
            ShapeAlgorithm, ShapeBaseId, ShapeCatalog, ShapePower,
        };
        let cat = ShapeCatalog::global();
        for base in ShapeBaseId::ALL {
            for algo in ShapeAlgorithm::ALL {
                let t_light = cat.min_confidence(base, ShapePower::Light, algo);
                let t_medium = cat.min_confidence(base, ShapePower::Medium, algo);
                let t_ultra = cat.min_confidence(base, ShapePower::Ultra, algo);
                assert!(
                    t_light > t_medium && t_medium > t_ultra,
                    "{base:?}/{algo:?}: thresholds light {t_light} medium {t_medium} ultra {t_ultra}"
                );
            }
        }
        assert!(
            cat.top_k(ShapePower::Ultra, ShapeAlgorithm::MultiCandidate)
                > cat.top_k(ShapePower::Medium, ShapeAlgorithm::VectorInvariant)
        );
        // History bonus in multi_candidate mode.
        let entry = cat.get("heart").unwrap();
        let mut seed = 5u32;
        let pts = catalog_stroke(
            &entry.outline,
            true,
            140.0,
            10.0,
            Point::new(300.0, 260.0),
            140.0 * 0.05,
            &mut seed,
        );
        let no_hist = recognize_detailed(
            &pts,
            &RecognizeOptions {
                power: ShapePower::Medium,
                algo: ShapeAlgorithm::MultiCandidate,
                base: ShapeBaseId::BaseProInvariant,
                history: Vec::new(),
            },
        );
        let with_hist = recognize_detailed(
            &pts,
            &RecognizeOptions {
                power: ShapePower::Medium,
                algo: ShapeAlgorithm::MultiCandidate,
                base: ShapeBaseId::BaseProInvariant,
                history: vec!["heart".into()],
            },
        );
        let c0 = no_hist
            .candidates
            .iter()
            .find(|c| c.shape_id == "heart")
            .map(|c| c.confidence)
            .unwrap_or(0.0);
        let c1 = with_hist
            .candidates
            .iter()
            .find(|c| c.shape_id == "heart")
            .map(|c| c.confidence)
            .unwrap_or(0.0);
        assert!(
            c1 >= c0,
            "history bonus should not lower the repeated shape confidence: {c0} -> {c1}"
        );
        // Both bases produce candidates for the same shape (different scoring).
        for base in ShapeBaseId::ALL {
            let out = recognize_detailed(
                &pts,
                &RecognizeOptions {
                    power: ShapePower::Medium,
                    algo: ShapeAlgorithm::VectorInvariant,
                    base,
                    history: Vec::new(),
                },
            );
            assert!(
                out.primary().is_some(),
                "{base:?} should return a candidate"
            );
        }
    }

    #[test]
    fn savgol_filter_reduces_jitter_and_preserves_corners() {
        let mut line: Vec<Point> = (0..=24)
            .map(|i| {
                let t = i as f32 / 24.0;
                let jitter = if i % 2 == 0 { 3.0 } else { -3.0 };
                Point::new(20.0 + 260.0 * t, 100.0 + jitter)
            })
            .collect();
        line[0] = Point::new(20.0, 100.0);
        let last = line.len() - 1;
        line[last] = Point::new(280.0, 100.0);
        let smooth = savgol_smooth(&line, ShapePower::Medium);
        let rms = |pts: &[Point]| -> f32 {
            let sum: f32 = pts.iter().map(|p| (p.y - 100.0).powi(2)).sum();
            (sum / pts.len() as f32).sqrt()
        };
        assert!(
            rms(&smooth) < rms(&line) * 0.75,
            "Savitzky-Golay should damp tremor: {} -> {}",
            rms(&line),
            rms(&smooth)
        );
        // Crisp polygon corners are protected from smoothing.
        let square_raw = polygon_pts(
            &[
                Point::new(0.0, 0.0),
                Point::new(100.0, 0.0),
                Point::new(100.0, 100.0),
                Point::new(0.0, 100.0),
            ],
            10,
        );
        let square = clean_points(&square_raw);
        let smoothed_square = savgol_smooth(&square, ShapePower::Medium);
        assert!(
            smoothed_square
                .iter()
                .any(|p| (p.x - 100.0).abs() < 0.01 && (p.y - 100.0).abs() < 0.01),
            "the polygon corner must stay sharp"
        );
    }

    #[test]
    fn stroke_segmentation_groups_samples_by_glue_timeout() {
        let samples = [
            TimedSample {
                point: Point::new(0.0, 0.0),
                time_ms: 0.0,
            },
            TimedSample {
                point: Point::new(10.0, 0.0),
                time_ms: 12.0,
            },
            // Gap 500 ms (< 600 ms): same stroke.
            TimedSample {
                point: Point::new(20.0, 0.0),
                time_ms: 512.0,
            },
            // Gap 900 ms (> 600 ms): new stroke.
            TimedSample {
                point: Point::new(100.0, 0.0),
                time_ms: 1412.0,
            },
            TimedSample {
                point: Point::new(110.0, 0.0),
                time_ms: 1424.0,
            },
            // Non-finite samples are ignored.
            TimedSample {
                point: Point::new(f32::NAN, 0.0),
                time_ms: 1430.0,
            },
        ];
        let strokes = segment_strokes_by_timeout(&samples, 600.0);
        assert_eq!(strokes.len(), 2);
        assert_eq!(strokes[0].len(), 3);
        assert_eq!(
            strokes[1],
            vec![Point::new(100.0, 0.0), Point::new(110.0, 0.0)]
        );
    }

    fn distort_stroke(
        outline: &[Point],
        closed: bool,
        seed: u32,
        aniso: f32,
        noise_frac: f32,
        shear: f32,
    ) -> Vec<Point> {
        let mut s = seed;
        let mut rnd = || -> f32 {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((s >> 16) as f32 / 65535.0) * 2.0 - 1.0
        };
        let angle = rnd() * 180.0;
        let sx = 130.0 * (1.0 + rnd() * aniso);
        let sy = 130.0 * (1.0 + rnd() * aniso);
        let sh = rnd() * shear;
        let mut pts: Vec<Point> = outline
            .iter()
            .map(|p| {
                let x = p.x * sx + sh * p.y * sy;
                let y = p.y * sy;
                rotate_point(Point::new(x, y), Point::new(0.0, 0.0), angle).add(340.0, 280.0)
            })
            .collect();
        // Real pointer input arrives densely (roughly 100+ samples per
        // stroke), so densify before applying hand smoothness/tremor.
        pts = resample_polyline(&pts, if closed { 128 } else { 96 }, closed);
        // Start point shift for closed strokes.
        if closed && pts.len() > 8 {
            let shift = ((seed as usize * 17) % pts.len()).min(pts.len() - 1);
            pts.rotate_left(shift);
        }
        // Slightly round corners / hand smoothness (open and closed).
        for _ in 0..2 {
            let src = pts.clone();
            let n = pts.len();
            let range = if closed { 0..n } else { 1..n - 1 };
            for i in range {
                let prev = if i == 0 { src[n - 1] } else { src[i - 1] };
                let next = if i + 1 == n { src[0] } else { src[i + 1] };
                pts[i] = Point::new(
                    src[i].x * 0.6 + (prev.x + next.x) * 0.2,
                    src[i].y * 0.6 + (prev.y + next.y) * 0.2,
                );
            }
        }
        // Tremor noise.
        for (i, p) in pts.iter_mut().enumerate() {
            if i == 0 && !closed {
                continue;
            }
            p.x += rnd() * noise_frac * 130.0;
            p.y += rnd() * noise_frac * 130.0;
        }
        if closed {
            let first = pts[0];
            pts.push(first);
        }
        pts
    }

    #[test]
    fn realistic_handdrawn_catalog_recognition_stays_accurate() {
        use crate::drawing::shape_catalog::{
            ShapeAlgorithm, ShapeBaseId, ShapeCatalog, ShapePower,
        };
        let cat = ShapeCatalog::global();
        let configs = [
            (
                "medium-user",
                ShapePower::Medium,
                ShapeAlgorithm::VectorInvariant,
                ShapeBaseId::BaseUserGeometry,
            ),
            (
                "ultra-pro",
                ShapePower::Ultra,
                ShapeAlgorithm::MultiCandidate,
                ShapeBaseId::BaseProInvariant,
            ),
        ];
        let conditions = [
            ("mild", 0.08f32, 0.02f32, 0.03f32),
            ("medium", 0.15f32, 0.04f32, 0.06f32),
        ];
        for (cond_name, aniso, noise, shear) in conditions {
            for (cfg_name, power, algo, base) in configs {
                let mut ok = 0usize;
                let mut total = 0usize;
                let mut failures = Vec::new();
                for (idx, entry) in cat.entries.iter().enumerate() {
                    if entry.alias_of.is_some() {
                        continue;
                    }
                    for rep in 0..2u32 {
                        total += 1;
                        let seed = (idx as u32 + 1) * 7919 + rep * 104729 + 13;
                        let pts =
                            distort_stroke(&entry.outline, entry.closed, seed, aniso, noise, shear);
                        let opts = RecognizeOptions {
                            power,
                            algo,
                            base,
                            history: vec![],
                        };
                        let out = recognize_detailed(&pts, &opts);
                        let got = out.primary().map(|c| c.shape_id.as_str());
                        // A randomly rotated plus is visually an X (and vice
                        // versa); the orientation prior resolves upright
                        // drawings, so treat the pair as equivalent here.
                        let cross_pair = matches!(entry.id.as_str(), "cross_plus" | "cross_x")
                            && matches!(got, Some("cross_plus") | Some("cross_x"));
                        if got == Some(entry.id.as_str()) || cross_pair {
                            ok += 1;
                        } else {
                            let top: Vec<String> = out
                                .candidates
                                .iter()
                                .take(3)
                                .map(|c| format!("{}={:.3}", c.shape_id, c.confidence))
                                .collect();
                            failures.push(format!(
                                "{}->{} [{}]",
                                entry.id,
                                got.unwrap_or("<none>"),
                                top.join(" ")
                            ));
                        }
                    }
                }
                let frac = match (cond_name, cfg_name) {
                    ("mild", "medium-user") => 0.95f32,
                    ("mild", "ultra-pro") => 0.94,
                    ("medium", "medium-user") => 0.92,
                    ("medium", "ultra-pro") => 0.88,
                    _ => 0.80,
                };
                let min_ok = (total as f32 * frac).ceil() as usize;
                assert!(
                    ok >= min_ok,
                    "{cond_name}/{cfg_name}: {ok}/{total} recognized (need {min_ok}); failures: {}",
                    failures.join(", ")
                );
            }
        }
    }

    #[test]
    fn confusable_family_misses_offer_one_click_alternatives() {
        use crate::drawing::shape_catalog::{
            ShapeAlgorithm, ShapeBaseId, ShapeCatalog, ShapePower,
        };
        let cat = ShapeCatalog::global();
        let cases = [
            (
                "parallelogram",
                1u32,
                ShapePower::Medium,
                ShapeAlgorithm::VectorInvariant,
                ShapeBaseId::BaseUserGeometry,
            ),
            (
                "heptagon",
                0u32,
                ShapePower::Ultra,
                ShapeAlgorithm::MultiCandidate,
                ShapeBaseId::BaseProInvariant,
            ),
        ];
        for (id, rep, power, algo, base) in cases {
            let entry = cat.get(id).expect("catalog shape");
            let idx = cat.index_of(id).unwrap() as u32;
            let seed = (idx + 1) * 7919 + rep * 104729 + 13;
            let pts = distort_stroke(&entry.outline, entry.closed, seed, 0.15, 0.04, 0.06);
            let opts = RecognizeOptions {
                power,
                algo,
                base,
                history: Vec::new(),
            };
            let out = recognize_detailed(&pts, &opts);
            assert!(
                out.ambiguous,
                "{id} r{rep}: expected ambiguity popover, got {:?}",
                out.candidates
                    .iter()
                    .map(|c| (c.shape_id.clone(), c.confidence))
                    .collect::<Vec<_>>()
            );
            assert!(
                out.candidates.iter().any(|c| c.shape_id == id),
                "{id} r{rep}: expected shape among alternatives: {:?}",
                out.candidates
                    .iter()
                    .map(|c| c.shape_id.clone())
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn signature_like_scribble_is_protected_from_false_recognition() {
        use crate::drawing::shape_catalog::{ShapeAlgorithm, ShapeBaseId, ShapePower};
        // Zig-zagging signature-like open polyline with many sharp reversals.
        let mut pts = Vec::new();
        for i in 0..14 {
            let x = 40.0 + i as f32 * 16.0;
            let y = if i % 2 == 0 { 120.0 } else { 70.0 };
            if i > 0 {
                let prev = *pts.last().unwrap();
                pts.extend(line_pts(prev, Point::new(x, y), 4).into_iter().skip(1));
            } else {
                pts.push(Point::new(x, y));
            }
        }
        let out = recognize_detailed(
            &pts,
            &RecognizeOptions {
                power: ShapePower::Medium,
                algo: ShapeAlgorithm::VectorInvariant,
                base: ShapeBaseId::BaseUserGeometry,
                history: Vec::new(),
            },
        );
        assert!(out.text_like, "dense zig-zag should be flagged text-like");
        assert!(
            out.primary().is_none(),
            "signature-like scribble must stay freehand"
        );
    }
}
