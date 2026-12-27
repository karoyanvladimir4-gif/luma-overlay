//! Best-effort recognition of freehand strokes into clean geometric shapes.
//! Used by the auto-shape hold feature (user holds the pointer still).

use super::geometry::{Point, Rect};
use super::objects::{ShapeGeometry, ShapeKind};

#[derive(Clone, Debug)]
pub struct RecognizedShape {
    pub kind: ShapeKind,
    pub geometry: ShapeGeometry,
    pub corner_radius: f32,
}

pub fn recognize(points: &[Point]) -> Option<RecognizedShape> {
    if points.len() < 6 {
        return None;
    }
    let bbox = bbox(points)?;
    let diag = (bbox.w * bbox.w + bbox.h * bbox.h).sqrt();
    if diag < 8.0 {
        return None;
    }
    let start = *points.first()?;
    let end = *points.last()?;
    let end_dist = dist(start, end);
    let closed = end_dist <= (diag * 0.18).max(10.0);

    let line_err = max_line_deviation(points, start, end);
    let line_len = dist(start, end);
    if !closed && line_len > 18.0 && line_err <= (diag * 0.06).max(4.0) {
        // Straight line: snap nearly axis-aligned strokes to an exact axis.
        let (start, end) = snap_line(start, end);
        return Some(RecognizedShape {
            kind: ShapeKind::Line,
            geometry: ShapeGeometry::Line { start, end },
            corner_radius: 0.0,
        });
    }

    if !closed {
        // Try an open arrow-like or polyline? Keep conservative: only lines for open strokes.
        return None;
    }

    // Closed shapes.
    let corners = count_corners(points, diag);
    let aspect = if bbox.h.abs() < 0.001 {
        1.0
    } else {
        bbox.w / bbox.h
    };
    let circle_score = circle_score(points, bbox);
    let area_ratio = polygon_area(points) / (bbox.w * bbox.h).max(1.0);
    let edge_coverage = bbox_edge_coverage(points, bbox, (diag * 0.05).max(4.0));

    // Rectangle / square: the stroke follows the bounding-box border closely.
    if edge_coverage >= 0.85 {
        let is_square = (aspect - 1.0).abs() < 0.18;
        let rect = if is_square {
            let side = (bbox.w + bbox.h) / 2.0;
            let cx = bbox.x + bbox.w / 2.0;
            let cy = bbox.y + bbox.h / 2.0;
            Rect::from_xywh(cx - side / 2.0, cy - side / 2.0, side, side)
        } else {
            bbox
        };
        // A rounded rectangle has gently curved corners, so the corner detector
        // stays quiet; a sharp one produces four corners.
        let corner_radius = if corners <= 1 {
            rounded_corner_radius(points, bbox)
        } else {
            0.0
        };
        return Some(RecognizedShape {
            kind: ShapeKind::Rectangle,
            geometry: ShapeGeometry::Rect(rect),
            corner_radius,
        });
    }

    // Circle / ellipse: the stroke matches the inscribed ellipse nearly exactly.
    if circle_score <= 0.20 {
        let rx = bbox.w / 2.0;
        let ry = bbox.h / 2.0;
        let cx = bbox.x + rx;
        let cy = bbox.y + ry;
        if (aspect - 1.0).abs() < 0.18 {
            let r = (rx + ry) / 2.0;
            return Some(RecognizedShape {
                kind: ShapeKind::Circle,
                // Emit the dedicated Circle geometry so hit-testing, bounds and
                // handles describe the same oval the renderer draws.
                geometry: ShapeGeometry::Circle {
                    center: Point::new(cx, cy),
                    radius: r.max(0.5),
                },
                corner_radius: 0.0,
            });
        }
        return Some(RecognizedShape {
            kind: ShapeKind::Ellipse,
            geometry: ShapeGeometry::Ellipse(Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0)),
            corner_radius: 0.0,
        });
    }

    // Triangle: a closed polygon filling roughly half of its bounding box with
    // three corners. Anything more ambiguous is left as a freehand stroke so
    // the feature never mangles ordinary drawings.
    if (2..=4).contains(&corners) && (0.30..=0.64).contains(&area_ratio) {
        return Some(RecognizedShape {
            kind: ShapeKind::Triangle,
            geometry: ShapeGeometry::Triangle(bbox),
            corner_radius: 0.0,
        });
    }

    None
}

/// Snap nearly axis-aligned lines to an exact horizontal/vertical axis so the
/// corrected shape does not keep the hand's jitter.
fn snap_line(a: Point, b: Point) -> (Point, Point) {
    let dx = (b.x - a.x).abs();
    let dy = (b.y - a.y).abs();
    let len = (dx * dx + dy * dy).sqrt().max(0.001);
    if dy / len <= 0.1 {
        let y = (a.y + b.y) * 0.5;
        (Point::new(a.x, y), Point::new(b.x, y))
    } else if dx / len <= 0.1 {
        let x = (a.x + b.x) * 0.5;
        (Point::new(x, a.y), Point::new(x, b.y))
    } else {
        (a, b)
    }
}

/// Radius of intentionally rounded corners, 0 for sharp ones. On a quarter
/// circle the closest stroke point to the bbox corner is `r·(√2−1)` away.
fn rounded_corner_radius(points: &[Point], bbox: Rect) -> f32 {
    let corners = [
        Point::new(bbox.x, bbox.y),
        Point::new(bbox.right(), bbox.y),
        Point::new(bbox.right(), bbox.bottom()),
        Point::new(bbox.x, bbox.bottom()),
    ];
    let mut gap = f32::INFINITY;
    for c in corners {
        let d = points
            .iter()
            .map(|p| dist(*p, c))
            .fold(f32::INFINITY, f32::min);
        gap = gap.min(d);
    }
    if gap < 3.0 {
        return 0.0;
    }
    (gap / (std::f32::consts::SQRT_2 - 1.0)).clamp(2.0, bbox.w.min(bbox.h) * 0.45)
}

/// Fraction of points lying within `tol` of the bounding-box border.
fn bbox_edge_coverage(points: &[Point], bbox: Rect, tol: f32) -> f32 {
    let mut near = 0usize;
    for p in points {
        let dx = (p.x - bbox.x).abs().min((p.x - bbox.right()).abs());
        let dy = (p.y - bbox.y).abs().min((p.y - bbox.bottom()).abs());
        let inside_x = p.x >= bbox.x - tol && p.x <= bbox.right() + tol;
        let inside_y = p.y >= bbox.y - tol && p.y <= bbox.bottom() + tol;
        if (dx <= tol && inside_y) || (dy <= tol && inside_x) {
            near += 1;
        }
    }
    near as f32 / points.len().max(1) as f32
}

/// Shoelace area of the (implicitly closed) point path.
fn polygon_area(points: &[Point]) -> f32 {
    if points.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0f32;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    (sum / 2.0).abs()
}

fn bbox(points: &[Point]) -> Option<Rect> {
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
    // A perfectly horizontal or vertical stroke legitimately has a zero
    // height/width, so only reject when nothing finite was collected or the
    // stroke collapses to a single point.
    if !min_x.is_finite()
        || !min_y.is_finite()
        || max_x < min_x
        || max_y < min_y
        || (max_x == min_x && max_y == min_y)
    {
        return None;
    }
    Some(Rect::from_xywh(min_x, min_y, max_x - min_x, max_y - min_y))
}

fn dist(a: Point, b: Point) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

fn max_line_deviation(points: &[Point], a: Point, b: Point) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 0.001 {
        return points.iter().map(|p| dist(*p, a)).fold(0.0f32, f32::max);
    }
    points
        .iter()
        .map(|p| ((p.x - a.x) * dy - (p.y - a.y) * dx).abs() / len)
        .fold(0.0f32, f32::max)
}

fn circle_score(points: &[Point], bbox: Rect) -> f32 {
    let cx = bbox.x + bbox.w / 2.0;
    let cy = bbox.y + bbox.h / 2.0;
    let rx = (bbox.w / 2.0).max(1.0);
    let ry = (bbox.h / 2.0).max(1.0);
    let mut sum = 0.0f32;
    let mut n = 0usize;
    for p in points.iter().step_by((points.len() / 48).max(1)) {
        let nx = (p.x - cx) / rx;
        let ny = (p.y - cy) / ry;
        let d = (nx * nx + ny * ny).sqrt();
        sum += (d - 1.0).abs();
        n += 1;
    }
    if n == 0 {
        1.0
    } else {
        sum / n as f32
    }
}

fn count_corners(points: &[Point], diag: f32) -> usize {
    if points.len() < 12 {
        return 0;
    }
    let step = (points.len() / 40).max(2);
    let mut simplified: Vec<Point> = points.iter().copied().step_by(step).collect();
    if let Some(last) = points.last() {
        if simplified.last().map(|p| dist(*p, *last)).unwrap_or(0.0) > 1.0 {
            simplified.push(*last);
        }
    }
    if simplified.len() < 5 {
        return 0;
    }
    let mut corners = 0usize;
    let angle_thresh = 55.0f32.to_radians();
    let min_seg = (diag * 0.12).max(8.0);
    let mut last_corner: Option<Point> = None;
    for i in 1..(simplified.len() - 1) {
        let a = simplified[i - 1];
        let b = simplified[i];
        let c = simplified[i + 1];
        let v1x = b.x - a.x;
        let v1y = b.y - a.y;
        let v2x = c.x - b.x;
        let v2y = c.y - b.y;
        let l1 = (v1x * v1x + v1y * v1y).sqrt();
        let l2 = (v2x * v2x + v2y * v2y).sqrt();
        if l1 < 2.0 || l2 < 2.0 {
            continue;
        }
        let dot = ((v1x * v2x + v1y * v2y) / (l1 * l2)).clamp(-1.0, 1.0);
        let ang = dot.acos();
        let far_enough = match last_corner {
            Some(p) => dist(p, b) >= min_seg,
            None => true,
        };
        if ang >= angle_thresh && far_enough {
            corners += 1;
            last_corner = Some(b);
        }
    }
    corners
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
    fn recognizes_rectangle_square_circle_ellipse_triangle() {
        let rect = Rect::from_xywh(40.0, 60.0, 320.0, 180.0);
        let r = recognize(&rect_pts(rect, 160)).unwrap();
        assert_eq!(r.kind, ShapeKind::Rectangle, "got {:?}", r.kind);

        let square = Rect::from_xywh(50.0, 50.0, 200.0, 200.0);
        let s = recognize(&rect_pts(square, 160)).unwrap();
        assert_eq!(s.kind, ShapeKind::Rectangle, "square is a rectangle");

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
}
