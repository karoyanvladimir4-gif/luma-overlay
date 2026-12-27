//! Small, dependency-free geometry helpers shared by the drawing engine,
//! overlay interaction, toolbar layout and export pipeline.

#[derive(Clone, Copy, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    pub fn distance(self, other: Point) -> f32 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
    pub fn add(self, dx: f32, dy: f32) -> Point {
        Point::new(self.x + dx, self.y + dy)
    }
    #[allow(clippy::should_implement_trait)]
    pub fn sub(self, other: Point) -> Point {
        Point::new(self.x - other.x, self.y - other.y)
    }
    pub fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
    pub fn lerp(self, other: Point, t: f32) -> Point {
        Point::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }
}

/// Axis-aligned rectangle with a top-left origin. `w`/`h` are non-negative
/// for normalised rectangles; constructors guarantee this.
#[derive(Clone, Copy, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_points(a: Point, b: Point) -> Self {
        let x = a.x.min(b.x);
        let y = a.y.min(b.y);
        Self {
            x,
            y,
            w: (a.x - b.x).abs(),
            h: (a.y - b.y).abs(),
        }
    }

    pub fn from_center(cx: f32, cy: f32, w: f32, h: f32) -> Self {
        Self {
            x: cx - w / 2.0,
            y: cy - h / 2.0,
            w,
            h,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }
    pub fn inflate(&self, d: f32) -> Rect {
        Rect {
            x: self.x - d,
            y: self.y - d,
            w: self.w + d * 2.0,
            h: self.h + d * 2.0,
        }
    }
    pub fn translate(&self, dx: f32, dy: f32) -> Rect {
        Rect {
            x: self.x + dx,
            y: self.y + dy,
            ..*self
        }
    }
    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let r = self.right().max(other.right());
        let b = self.bottom().max(other.bottom());
        Rect {
            x,
            y,
            w: r - x,
            h: b - y,
        }
    }
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        if r > x && b > y {
            Some(Rect {
                x,
                y,
                w: r - x,
                h: b - y,
            })
        } else {
            None
        }
    }
    pub fn intersects(&self, other: &Rect) -> bool {
        self.intersect(other).is_some()
    }
    /// AABB of this rectangle rotated around `center` by `deg` degrees.
    pub fn rotated_aabb(&self, center: Point, deg: f32) -> Rect {
        let corners = [
            Point::new(self.x, self.y),
            Point::new(self.right(), self.y),
            Point::new(self.right(), self.bottom()),
            Point::new(self.x, self.bottom()),
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for c in corners {
            let p = rotate_point(c, center, deg);
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        Rect {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        }
    }

    pub fn to_skia(&self) -> Option<tiny_skia::Rect> {
        if self.w <= 0.0 || self.h <= 0.0 || !self.x.is_finite() || !self.y.is_finite() {
            return None;
        }
        tiny_skia::Rect::from_xywh(self.x, self.y, self.w, self.h)
    }
}

/// Rotate `p` around `center` by `deg` degrees clockwise (screen coordinates:
/// x right, y down).
pub fn rotate_point(p: Point, center: Point, deg: f32) -> Point {
    if deg == 0.0 {
        return p;
    }
    let (s, c) = deg.to_radians().sin_cos();
    let dx = p.x - center.x;
    let dy = p.y - center.y;
    Point::new(center.x + dx * c - dy * s, center.y + dx * s + dy * c)
}

/// Shortest distance from `p` to the segment `a`–`b`.
pub fn distance_point_segment(p: Point, a: Point, b: Point) -> f32 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len2 = abx * abx + aby * aby;
    if len2 <= f32::EPSILON {
        return p.distance(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    let proj = Point::new(a.x + abx * t, a.y + aby * t);
    p.distance(proj)
}

/// Even-odd point-in-polygon test (polygon is implicitly closed).
pub fn point_in_polygon(p: Point, pts: &[Point]) -> bool {
    if pts.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[j];
        if ((a.y > p.y) != (b.y > p.y)) && (p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Distance from a point to a closed polygon outline.
pub fn distance_point_polyline_closed(p: Point, pts: &[Point]) -> f32 {
    if pts.is_empty() {
        return f32::INFINITY;
    }
    if pts.len() == 1 {
        return p.distance(pts[0]);
    }
    let mut best = f32::INFINITY;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        best = best.min(distance_point_segment(p, a, b));
    }
    best
}

pub fn distance_point_polyline_open(p: Point, pts: &[Point]) -> f32 {
    if pts.is_empty() {
        return f32::INFINITY;
    }
    if pts.len() == 1 {
        return p.distance(pts[0]);
    }
    let mut best = f32::INFINITY;
    for w in pts.windows(2) {
        best = best.min(distance_point_segment(p, w[0], w[1]));
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_basics() {
        let r = Rect::from_points(Point::new(100.0, 50.0), Point::new(20.0, 80.0));
        assert_eq!(r, Rect::from_xywh(20.0, 50.0, 80.0, 30.0));
        assert!((r.center().x - 60.0).abs() < 1e-5 && (r.center().y - 65.0).abs() < 1e-5);
        assert!(r.contains(Point::new(20.0, 50.0)));
        assert!(!r.contains(Point::new(19.9, 50.0)));
        let inter = r.intersect(&Rect::from_xywh(0.0, 0.0, 50.0, 60.0)).unwrap();
        assert_eq!(inter, Rect::from_xywh(20.0, 50.0, 30.0, 10.0));
        assert!(r
            .intersect(&Rect::from_xywh(200.0, 200.0, 10.0, 10.0))
            .is_none());
    }

    #[test]
    fn rotation_is_clockwise_in_screen_space() {
        let c = Point::new(0.0, 0.0);
        let p = rotate_point(Point::new(10.0, 0.0), c, 90.0);
        assert!(p.x.abs() < 1e-4 && (p.y - 10.0).abs() < 1e-4, "{p:?}");
        // Inverse rotation restores the point.
        let back = rotate_point(p, c, -90.0);
        assert!((back.x - 10.0).abs() < 1e-4 && back.y.abs() < 1e-4);
    }

    #[test]
    fn rotated_aabb_expands_correctly() {
        let r = Rect::from_xywh(-10.0, -5.0, 20.0, 10.0);
        let aabb = r.rotated_aabb(Point::new(0.0, 0.0), 90.0);
        assert!(
            (aabb.w - 10.0).abs() < 1e-3 && (aabb.h - 20.0).abs() < 1e-3,
            "{aabb:?}"
        );
    }

    #[test]
    fn rect_intersection_properties_hold_for_random_and_extreme_values() {
        // Deterministic LCG: no new dependency, reproducible failures.
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as f32 / (u32::MAX >> 1) as f32) * 2000.0 - 1000.0
        };
        for _ in 0..500 {
            let a = Rect::from_xywh(next(), next(), next().abs(), next().abs());
            let b = Rect::from_xywh(next(), next(), next().abs(), next().abs());
            let p = Rect::from_points(Point::new(a.x, a.y), Point::new(a.right(), a.bottom()));
            let close = |r: Rect| {
                (r.x - a.x).abs() < 1e-3
                    && (r.y - a.y).abs() < 1e-3
                    && (r.w - a.w).abs() < 1e-3
                    && (r.h - a.h).abs() < 1e-3
            };
            assert!(
                close(p),
                "from_points must rebuild the same rect: {p:?} vs {a:?}"
            );
            assert_eq!(
                Rect::from_points(Point::new(a.x, a.y), Point::new(b.x, b.y)),
                Rect::from_points(Point::new(b.x, b.y), Point::new(a.x, a.y)),
                "from_points must be symmetric"
            );
            assert_eq!(
                a.intersect(&b),
                b.intersect(&a),
                "intersect must be commutative"
            );
            if let Some(r) = a.intersect(&b) {
                assert!(
                    r.w > 0.0 && r.h > 0.0 && !r.w.is_nan() && !r.h.is_nan(),
                    "{r:?}"
                );
            }
            let self_hit = a
                .intersect(&a)
                .expect("self intersection of a non-empty rect");
            assert!(
                close(self_hit),
                "self intersection differs: {self_hit:?} vs {a:?}"
            );
        }
        // Special values must never panic or produce a non-positive/NaN result.
        let special = [
            f32::MIN,
            -1e30,
            -1.0,
            -0.0,
            0.0,
            1.0,
            1e30,
            f32::MAX,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ];
        for &x in &special {
            for &y in &special {
                for &w in &special {
                    for &h in &special {
                        let a = Rect::from_xywh(x, y, w, h);
                        let b = Rect::from_xywh(y, x, h, w);
                        if let Some(r) = a.intersect(&b) {
                            assert!(
                                r.w > 0.0 && r.h > 0.0 && !r.w.is_nan() && !r.h.is_nan(),
                                "bad intersection {r:?} of {a:?} and {b:?}"
                            );
                        }
                        let _ = a.union(&b);
                        let _ = Rect::from_points(Point::new(x, y), Point::new(w, h));
                    }
                }
            }
        }
    }

    #[test]
    fn point_segment_distance() {
        let a = Point::new(0.0, 0.0);
        let b = Point::new(10.0, 0.0);
        assert!((distance_point_segment(Point::new(5.0, 3.0), a, b) - 3.0).abs() < 1e-5);
        assert!((distance_point_segment(Point::new(-4.0, 0.0), a, b) - 4.0).abs() < 1e-5);
        assert!((distance_point_segment(Point::new(14.0, 3.0), a, b) - 5.0).abs() < 1e-5);
        // Degenerate segment
        assert!((distance_point_segment(Point::new(3.0, 4.0), a, a) - 5.0).abs() < 1e-5);
    }

    #[test]
    fn polygon_containment_and_outline_distance() {
        let square = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(0.0, 10.0),
        ];
        assert!(point_in_polygon(Point::new(5.0, 5.0), &square));
        assert!(!point_in_polygon(Point::new(15.0, 5.0), &square));
        assert!((distance_point_polyline_closed(Point::new(5.0, 3.0), &square) - 3.0).abs() < 1e-5);
        assert!(
            (distance_point_polyline_closed(Point::new(-2.0, 5.0), &square) - 2.0).abs() < 1e-5
        );
    }
}
