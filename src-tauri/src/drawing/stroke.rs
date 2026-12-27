//! Stroke processing: adaptive input smoothing, speed-based pressure, and
//! path construction (smooth centre lines and variable-width ribbons).

use super::geometry::Point;
use super::limits::MAX_STROKE_POINTS;
use super::objects::StrokePoint;
use tiny_skia::PathBuilder;

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// Real-time stabiliser that turns noisy pointer samples into smooth points.
///
/// - Slow, precise movements get more smoothing (less jitter).
/// - Fast movements get less smoothing (less lag).
/// - Speed-sensitive tools thin the stroke as speed increases.
#[derive(Clone, Debug)]
pub struct StrokeSmoother {
    smoothing: f32,
    speed_sensitive: bool,
    min_distance: f32,
    last_raw: Option<Point>,
    last_time_ms: f64,
    smoothed: Option<Point>,
    pressure: f32,
    /// Per-sample stylus width multiplier (pressure/tilt) applied to every
    /// stored point so the whole stroke keeps the pressure it was drawn with.
    input_pressure: f32,
    emitted: Vec<StrokePoint>,
    total_length: f32,
    start_time_ms: f64,
}

impl StrokeSmoother {
    pub fn new(smoothing: f32, speed_sensitive: bool, min_distance: f32, _base_width: f32) -> Self {
        Self {
            smoothing: clamp01(smoothing),
            speed_sensitive,
            min_distance,
            last_raw: None,
            last_time_ms: 0.0,
            smoothed: None,
            pressure: 1.0,
            input_pressure: 1.0,
            emitted: Vec::new(),
            total_length: 0.0,
            start_time_ms: 0.0,
        }
    }

    /// Set the current stylus width multiplier (pressure curve × tilt) applied
    /// to samples emitted from now on. Values are clamped to a safe range.
    pub fn set_pressure_factor(&mut self, factor: f32) {
        self.input_pressure = if factor.is_finite() {
            factor.clamp(0.15, 1.6)
        } else {
            1.0
        };
    }

    fn effective_pressure(&self) -> f32 {
        (self.pressure * self.input_pressure).clamp(0.15, 1.6)
    }

    pub fn total_length(&self) -> f32 {
        self.total_length
    }

    pub fn elapsed_ms(&self, now_ms: f64) -> f64 {
        (now_ms - self.start_time_ms).max(0.0)
    }

    pub fn points(&self) -> &[StrokePoint] {
        &self.emitted
    }

    pub fn take_points(self) -> Vec<StrokePoint> {
        self.emitted
    }

    /// Feed a raw pointer sample. Returns `true` if a new point was emitted.
    pub fn add_sample(&mut self, x: f32, y: f32, time_ms: f64) -> bool {
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        let raw = Point::new(x, y);
        let Some(prev_raw) = self.last_raw else {
            self.last_raw = Some(raw);
            self.last_time_ms = time_ms;
            self.start_time_ms = time_ms;
            self.smoothed = Some(raw);
            // Start brush strokes a little thinner so they taper in naturally.
            self.pressure = if self.speed_sensitive { 0.68 } else { 1.0 };
            let p = self.effective_pressure();
            self.emitted.push(StrokePoint::new(x, y, p));
            return true;
        };

        let dist = raw.distance(prev_raw);
        if dist < self.min_distance.max(0.01) {
            return false;
        }
        let dt = ((time_ms - self.last_time_ms).max(1.0)) as f32;
        let speed = dist / dt; // px per ms (≈ 0.5 = 500 px/s)
        self.last_raw = Some(raw);
        self.last_time_ms = time_ms;

        // Adaptive factor: heavy smoothing for slow strokes, responsive when fast.
        let base_alpha = 1.0 - self.smoothing * 0.86;
        let speed_boost = clamp01(speed / 2.2) * 0.55;
        let alpha = clamp01(base_alpha + (1.0 - base_alpha) * speed_boost);
        let prev = self.smoothed.unwrap_or(raw);
        let next = Point::new(
            prev.x + (raw.x - prev.x) * alpha,
            prev.y + (raw.y - prev.y) * alpha,
        );
        self.smoothed = Some(next);

        // Bound the per-stroke point count: further samples keep updating the
        // smoothed position (so `finish` ends at the cursor) but are not stored.
        if self.emitted.len() >= MAX_STROKE_POINTS {
            return false;
        }

        let target_pressure = if self.speed_sensitive {
            (1.08 - speed * 0.16).clamp(0.38, 1.05)
        } else {
            1.0
        };
        self.pressure += (target_pressure - self.pressure) * 0.32;

        let last = self
            .emitted
            .last()
            .copied()
            .unwrap_or(StrokePoint::new(x, y, 1.0));
        self.total_length += (next.x - last.x).hypot(next.y - last.y);
        let stored = self.effective_pressure();
        self.emitted.push(StrokePoint::new(next.x, next.y, stored));
        true
    }

    /// Finish the stroke. Appends the last raw position when the smoothed
    /// cursor was lagging, avoiding the "short stroke" artefact where the ink
    /// stops several pixels behind the pointer.
    pub fn finish(mut self) -> Vec<StrokePoint> {
        if let (Some(raw), Some(smoothed)) = (self.last_raw, self.smoothed) {
            let lag = raw.distance(smoothed);
            if lag > 0.75 && self.emitted.len() < MAX_STROKE_POINTS {
                let last = self.emitted.last().copied();
                if last.map(|l| raw.distance(l.point()) > 0.4).unwrap_or(true) {
                    self.total_length += lag;
                    let stored = self.effective_pressure();
                    self.emitted.push(StrokePoint::new(raw.x, raw.y, stored));
                }
            }
        }
        self.emitted
    }

    /// True when the gesture looks like an accidental tap that should be
    /// discarded (small movement completed quickly).
    pub fn is_accidental_tap(&self, now_ms: f64, distance_limit: f32, time_limit_ms: u32) -> bool {
        self.total_length < distance_limit.max(0.0)
            && self.elapsed_ms(now_ms) <= time_limit_ms as f64
    }
}

/// Tiny deterministic PRNG hash used for pencil grain.
pub fn hash_u32(seed: u32, index: u32) -> u32 {
    let mut x = seed.wrapping_add(index.wrapping_mul(0x9E37_79B9));
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    x
}

/// Deterministic value in `0.0..1.0`.
pub fn hash_unit(seed: u32, index: u32) -> f32 {
    (hash_u32(seed, index) as f32) / (u32::MAX as f32)
}

/// Total polyline length of a point list.
pub fn path_length(points: &[Point]) -> f32 {
    points.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// Build a smooth cubic path through the points using Catmull-Rom tangents.
pub fn build_smooth_path(points: &[StrokePoint]) -> Option<tiny_skia::Path> {
    if points.is_empty() {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(points[0].x, points[0].y);
    if points.len() == 1 {
        return None; // a single point is rendered as a dot, not a path
    }
    if points.len() == 2 {
        pb.line_to(points[1].x, points[1].y);
        return pb.finish();
    }
    let n = points.len();
    for i in 0..n - 1 {
        let p0 = points[i.saturating_sub(1)];
        let p1 = points[i];
        let p2 = points[i + 1];
        let p3 = points[(i + 2).min(n - 1)];
        let c1x = p1.x + (p2.x - p0.x) / 6.0;
        let c1y = p1.y + (p2.y - p0.y) / 6.0;
        let c2x = p2.x - (p3.x - p1.x) / 6.0;
        let c2y = p2.y - (p3.y - p1.y) / 6.0;
        pb.cubic_to(c1x, c1y, c2x, c2y, p2.x, p2.y);
    }
    pb.finish()
}

/// Build a closed ribbon polygon for variable-width strokes (Brush).
pub fn build_ribbon_path(
    points: &[StrokePoint],
    base_width: f32,
    taper: bool,
) -> Option<tiny_skia::Path> {
    if points.is_empty() {
        return None;
    }
    let n = points.len();
    let factor = |i: usize, pressure: f32| -> f32 {
        let p = pressure.clamp(0.2, 1.3);
        if taper && n >= 3 {
            let edge = i.min(n - 1 - i);
            match edge {
                0 => p * 0.58,
                1 => p * 0.86,
                _ => p,
            }
        } else {
            p
        }
    };
    if n == 1 {
        let r = (base_width * factor(0, points[0].pressure) * 0.5).max(0.3);
        return PathBuilder::from_circle(points[0].x, points[0].y, r);
    }

    let mut left: Vec<Point> = Vec::with_capacity(n);
    let mut right: Vec<Point> = Vec::with_capacity(n);
    let mut tangents: Vec<Point> = Vec::with_capacity(n);
    for i in 0..n {
        let prev = points[i.saturating_sub(1)];
        let next = points[(i + 1).min(n - 1)];
        let mut tx = next.x - prev.x;
        let mut ty = next.y - prev.y;
        if i == 0 {
            tx = points[1].x - points[0].x;
            ty = points[1].y - points[0].y;
        } else if i == n - 1 {
            tx = points[n - 1].x - points[n - 2].x;
            ty = points[n - 1].y - points[n - 2].y;
        }
        let len = (tx * tx + ty * ty).sqrt();
        let (tx, ty) = if len > 1e-5 {
            (tx / len, ty / len)
        } else {
            (1.0, 0.0)
        };
        tangents.push(Point::new(tx, ty));
        let p = points[i];
        let half = (base_width * factor(i, p.pressure) * 0.5).max(0.15);
        let nx = -ty;
        let ny = tx;
        left.push(Point::new(p.x + nx * half, p.y + ny * half));
        right.push(Point::new(p.x - nx * half, p.y - ny * half));
    }

    let mut pb = PathBuilder::new();
    pb.move_to(left[0].x, left[0].y);
    for pt in left.iter().skip(1) {
        pb.line_to(pt.x, pt.y);
    }
    // End cap: sweep around the last point from left to right through the forward tangent.
    let end = points[n - 1];
    let t_end = tangents[n - 1];
    let end_radius = (base_width * factor(n - 1, end.pressure) * 0.5).max(0.15);
    let a_end = t_end.y.atan2(t_end.x) + std::f32::consts::FRAC_PI_2;
    let cap_steps = 6;
    for k in 1..=cap_steps {
        let a = a_end - std::f32::consts::PI * (k as f32 / cap_steps as f32);
        pb.line_to(end.x + a.cos() * end_radius, end.y + a.sin() * end_radius);
    }
    // Right side backwards.
    for pt in right.iter().rev().skip(1) {
        pb.line_to(pt.x, pt.y);
    }
    // Start cap: from right[0] back to left[0] through the backward tangent.
    let start = points[0];
    let t_start = tangents[0];
    let start_radius = (base_width * factor(0, start.pressure) * 0.5).max(0.15);
    let a_start = t_start.y.atan2(t_start.x) - std::f32::consts::FRAC_PI_2;
    for k in 1..=cap_steps {
        let a = a_start - std::f32::consts::PI * (k as f32 / cap_steps as f32);
        pb.line_to(
            start.x + a.cos() * start_radius,
            start.y + a.sin() * start_radius,
        );
    }
    pb.close();
    pb.finish()
}

/// Deterministic grain positions inside a stroke, used by the pencil renderer.
/// Each entry is `(canvas_x, canvas_y, radius, alpha_factor)`.
pub fn pencil_grain(
    points: &[StrokePoint],
    width: f32,
    seed: u32,
    spacing: f32,
) -> Vec<(f32, f32, f32, f32)> {
    let mut out = Vec::new();
    if points.is_empty() {
        return out;
    }
    let step = spacing.max(0.8);
    let mut dist = 0.0f32;
    let mut next_sample = 0.0f32;
    let mut counter = 0u32;
    let emit_at = |p: Point,
                   tangent: Point,
                   half: f32,
                   out: &mut Vec<(f32, f32, f32, f32)>,
                   counter: &mut u32| {
        let r1 = hash_unit(seed, *counter);
        let r2 = hash_unit(seed, *counter + 7919);
        let r3 = hash_unit(seed, *counter + 104_729);
        let r4 = hash_unit(seed, *counter + 1_299_709);
        let nx = -tangent.y;
        let ny = tangent.x;
        let lateral = (r1 * 2.0 - 1.0) * half * 0.82;
        let along = (r2 * 2.0 - 1.0) * step * 0.6;
        let radius = (0.35 + r3 * 0.85) * half.max(0.8) * 0.28;
        out.push((
            p.x + nx * lateral + tangent.x * along,
            p.y + ny * lateral + tangent.y * along,
            radius,
            0.35 + r4 * 0.5,
        ));
        *counter += 1;
    };
    if points.len() == 1 {
        let half = width * 0.5 * points[0].pressure.max(0.3);
        emit_at(
            points[0].point(),
            Point::new(1.0, 0.0),
            half,
            &mut out,
            &mut counter,
        );
        return out;
    }
    for w in points.windows(2) {
        let a = w[0];
        let b = w[1];
        let seg_len = (b.x - a.x).hypot(b.y - a.y);
        if seg_len < 1e-4 {
            continue;
        }
        let tangent = Point::new((b.x - a.x) / seg_len, (b.y - a.y) / seg_len);
        while next_sample <= dist + seg_len {
            let t = ((next_sample - dist) / seg_len).clamp(0.0, 1.0);
            let p = a.point().lerp(b.point(), t);
            let half = width * 0.5 * (a.pressure + (b.pressure - a.pressure) * t).max(0.3);
            emit_at(p, tangent, half, &mut out, &mut counter);
            next_sample += step;
            if out.len() > 6000 {
                return out; // keep rendering bounded even for extremely long strokes
            }
        }
        dist += seg_len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoother_emits_first_point_and_finishes_at_cursor() {
        let mut s = StrokeSmoother::new(0.45, false, 0.5, 4.0);
        assert!(s.add_sample(10.0, 10.0, 0.0));
        // Small jitter below min distance is dropped.
        assert!(!s.add_sample(10.1, 10.05, 4.0));
        assert!(s.add_sample(40.0, 10.0, 20.0));
        assert!(
            s.total_length() < 30.0,
            "smoothing should lag behind raw movement"
        );
        let pts = s.finish();
        assert!(pts.len() >= 3);
        let last = pts.last().unwrap();
        assert!(
            (last.x - 40.0).abs() < 1e-3 && (last.y - 10.0).abs() < 1e-3,
            "finish should catch up to raw cursor"
        );
    }

    #[test]
    fn smoothing_zero_tracks_raw_input_closely() {
        let mut s = StrokeSmoother::new(0.0, false, 0.0, 4.0);
        let mut t = 0.0;
        for i in 0..20 {
            s.add_sample(i as f32 * 5.0, 0.0, t);
            t += 8.0;
        }
        let pts = s.finish();
        let some = pts.iter().find(|p| (p.x - 95.0).abs() < 0.01);
        assert!(
            some.is_some(),
            "with no smoothing the point at x=95 should be exact: {:?}",
            pts.iter().map(|p| p.x).collect::<Vec<_>>()
        );
    }

    #[test]
    fn slow_strokes_are_smoothed_more_than_fast_ones() {
        let run = |dt: f64| {
            let mut s = StrokeSmoother::new(0.6, false, 0.0, 4.0);
            s.add_sample(0.0, 0.0, 0.0);
            s.add_sample(10.0, 0.0, dt);
            // second point x directly reflects alpha
            s.points()[1].x
        };
        let slow = run(100.0);
        let fast = run(2.0);
        assert!(
            slow < fast,
            "slow sample should lag more: slow={slow} fast={fast}"
        );
        assert!(slow > 0.0 && fast < 10.0);
    }

    #[test]
    fn brush_pressure_tapers_with_speed() {
        let mut s = StrokeSmoother::new(0.0, true, 0.0, 10.0);
        s.add_sample(0.0, 0.0, 0.0);
        for i in 1..=12 {
            s.add_sample(i as f32 * 25.0, 0.0, i as f64 * 4.0); // fast
        }
        let fast_pressure = s.points().last().unwrap().pressure;
        let pts = s.finish();
        assert!(
            fast_pressure < 0.75,
            "fast stroke should thin: {fast_pressure}"
        );
        assert!(pts[0].pressure > pts.last().unwrap().pressure * 0.8);

        let mut slow = StrokeSmoother::new(0.0, true, 0.0, 10.0);
        slow.add_sample(0.0, 0.0, 0.0);
        for i in 1..=12 {
            slow.add_sample(i as f32 * 2.0, 0.0, i as f64 * 60.0);
        }
        let slow_pressure = slow.points().last().unwrap().pressure;
        assert!(
            slow_pressure > fast_pressure + 0.15,
            "slow={slow_pressure} fast={fast_pressure}"
        );
    }

    #[test]
    fn non_speed_sensitive_keeps_uniform_pressure() {
        let mut s = StrokeSmoother::new(0.3, false, 0.0, 4.0);
        s.add_sample(0.0, 0.0, 0.0);
        s.add_sample(100.0, 0.0, 5.0);
        assert!(s.points().iter().all(|p| (p.pressure - 1.0).abs() < 1e-4));
    }

    #[test]
    fn accidental_tap_detection() {
        let mut s = StrokeSmoother::new(0.2, false, 0.0, 4.0);
        s.add_sample(50.0, 50.0, 1000.0);
        s.add_sample(51.0, 50.0, 1050.0);
        assert!(s.is_accidental_tap(1080.0, 3.0, 220));
        assert!(
            !s.is_accidental_tap(1400.0, 3.0, 220),
            "long press is intentional"
        );
        assert!(!s.is_accidental_tap(1080.0, 0.5, 220));
    }

    #[test]
    fn smooth_path_handles_edge_cases() {
        assert!(build_smooth_path(&[]).is_none());
        let one = [StrokePoint::new(1.0, 2.0, 1.0)];
        assert!(
            build_smooth_path(&one).is_none(),
            "single points render as dots"
        );
        let two = [
            StrokePoint::new(1.0, 2.0, 1.0),
            StrokePoint::new(5.0, 6.0, 1.0),
        ];
        assert!(build_smooth_path(&two).is_some());
        let many: Vec<_> = (0..10)
            .map(|i| StrokePoint::new(i as f32 * 4.0, (i as f32).sin() * 5.0, 1.0))
            .collect();
        let path = build_smooth_path(&many).unwrap();
        let b = path.bounds();
        assert!(b.width() >= 35.0 && b.height() > 3.0);
    }

    #[test]
    fn ribbon_path_covers_stroke_extent() {
        let pts: Vec<_> = (0..10)
            .map(|i| StrokePoint::new(i as f32 * 10.0, 0.0, 1.0))
            .collect();
        let path = build_ribbon_path(&pts, 12.0, true).unwrap();
        let b = path.bounds();
        assert!(b.left() <= 0.0 && b.right() >= 90.0);
        assert!(
            b.top() <= -6.0 && b.bottom() >= 6.0,
            "ribbon must have width: {b:?}"
        );
        let single = build_ribbon_path(&pts[..1], 12.0, true).unwrap();
        assert!(single.bounds().width() > 6.0);
    }

    #[test]
    fn pencil_grain_is_deterministic_and_bounded() {
        let pts: Vec<_> = (0..50)
            .map(|i| StrokePoint::new(i as f32 * 6.0, (i as f32 * 0.3).sin() * 10.0, 1.0))
            .collect();
        let a = pencil_grain(&pts, 8.0, 1234, 2.5);
        let b = pencil_grain(&pts, 8.0, 1234, 2.5);
        assert_eq!(a, b);
        assert!(!a.is_empty() && a.len() < 3000);
        let c = pencil_grain(&pts, 8.0, 9999, 2.5);
        assert_ne!(a, c, "different seeds should produce different grain");
    }

    #[test]
    fn smoother_caps_emitted_points_at_the_scene_limit() {
        let mut s = StrokeSmoother::new(0.0, false, 0.0, 4.0);
        let mut t = 0.0;
        s.add_sample(0.0, 0.0, t);
        for i in 1..(MAX_STROKE_POINTS + 500) {
            t += 1.0;
            let emitted = s.add_sample(i as f32 * 2.0, (i % 13) as f32, t);
            if i < MAX_STROKE_POINTS {
                assert!(emitted, "sample {i} below the cap must be emitted");
            } else {
                assert!(!emitted, "samples at/after the cap are dropped");
            }
        }
        let pts = s.finish();
        assert_eq!(pts.len(), MAX_STROKE_POINTS);
    }

    #[test]
    fn hash_unit_is_stable_and_in_range() {
        for i in 0..1000 {
            let v = hash_unit(42, i);
            assert!((0.0..=1.0).contains(&v));
        }
        assert_eq!(hash_u32(1, 2), hash_u32(1, 2));
    }
}
