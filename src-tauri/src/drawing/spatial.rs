//! Uniform-grid spatial index for hit-testing, selection and view-frustum
//! culling. Built lazily from cached per-object AABBs once per scene revision;
//! queries return object indices in drawing order.

use super::geometry::{Point, Rect};
use super::objects::Object;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpatialBuildKey {
    pub canvas: u8,
    pub revision: u64,
}

#[derive(Clone, Debug)]
pub struct SpatialIndex {
    key: SpatialBuildKey,
    bounds: Vec<Rect>,
    origin: Point,
    extent_w: f32,
    extent_h: f32,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
    /// Reused visit marks to avoid duplicate candidates from adjacent cells.
    marks: Vec<u32>,
    mark_epoch: u32,
}

const MAX_CELLS: usize = 16_384;

impl SpatialIndex {
    pub fn build(key: SpatialBuildKey, objects: &[Object]) -> Self {
        let bounds: Vec<Rect> = objects.iter().map(|o| o.world_aabb()).collect();
        let mut x0 = f32::INFINITY;
        let mut y0 = f32::INFINITY;
        let mut x1 = f32::NEG_INFINITY;
        let mut y1 = f32::NEG_INFINITY;
        for b in &bounds {
            if !b.x.is_finite() || !b.y.is_finite() || !b.w.is_finite() || !b.h.is_finite() {
                continue;
            }
            x0 = x0.min(b.x);
            y0 = y0.min(b.y);
            x1 = x1.max(b.x + b.w);
            y1 = y1.max(b.y + b.h);
        }
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            x0 = 0.0;
            y0 = 0.0;
            x1 = 1.0;
            y1 = 1.0;
        }
        let w = (x1 - x0).max(1.0);
        let h = (y1 - y0).max(1.0);
        // Aim for ~4 objects per cell, clamped so degenerate scenes stay cheap.
        let target_cells = (objects.len().max(1) as f32 / 4.0).ceil().max(1.0);
        let aspect = (w / h).sqrt().max(0.05);
        let mut cols = (target_cells.sqrt() * aspect).ceil().max(1.0) as usize;
        let mut rows = (target_cells / cols as f32).ceil().max(1.0) as usize;
        while cols.saturating_mul(rows) > MAX_CELLS {
            if cols >= rows && cols > 1 {
                cols /= 2;
            } else if rows > 1 {
                rows /= 2;
            } else {
                break;
            }
        }
        cols = cols.clamp(1, 512);
        rows = rows.clamp(1, 512);
        let cell_w = (w / cols as f32).max(1e-3);
        let cell_h = (h / rows as f32).max(1e-3);
        let mut cells = vec![Vec::new(); cols.saturating_mul(rows)];
        for (idx, b) in bounds.iter().enumerate() {
            if !b.x.is_finite() || !b.y.is_finite() || !b.w.is_finite() || !b.h.is_finite() {
                // Still index malformed geometry in every cell via the corner
                // cell clamp below (clamped into the grid).
                let ci = 0usize;
                cells[ci].push(idx as u32);
                continue;
            }
            let cx0 = (((b.x - x0) / cell_w).floor() as isize).clamp(0, cols as isize - 1) as usize;
            let cy0 = (((b.y - y0) / cell_h).floor() as isize).clamp(0, rows as isize - 1) as usize;
            let cx1 = (((b.x + b.w - x0) / cell_w).floor() as isize)
                .clamp(cx0 as isize, cols as isize - 1) as usize;
            let cy1 = (((b.y + b.h - y0) / cell_h).floor() as isize)
                .clamp(cy0 as isize, rows as isize - 1) as usize;
            for cy in cy0..=cy1 {
                for cx in cx0..=cx1 {
                    cells[cy * cols + cx].push(idx as u32);
                }
            }
        }
        Self {
            key,
            bounds,
            origin: Point::new(x0, y0),
            extent_w: w,
            extent_h: h,
            cols,
            rows,
            cells,
            marks: vec![0; objects.len()],
            mark_epoch: 0,
        }
    }

    pub fn key(&self) -> SpatialBuildKey {
        self.key
    }

    pub fn bounds(&self) -> &[Rect] {
        &self.bounds
    }

    /// Object indices whose cached AABB may contain `point` after expansion by
    /// `margin`. Ordered topmost-first (reverse drawing order), matching the
    /// engine's hit-test precedence.
    pub fn query_point(&mut self, point: Point, margin: f32) -> Vec<usize> {
        // Query the cells overlapped by the margin box around the point.
        let box_rect = Rect::from_xywh(
            point.x - margin,
            point.y - margin,
            margin * 2.0,
            margin * 2.0,
        );
        let mut hits = self.query_rect(box_rect);
        hits.retain(|&idx| {
            self.bounds
                .get(idx)
                .is_some_and(|b| b.inflate(margin).contains(point))
        });
        hits.reverse();
        hits
    }

    /// Object indices whose cached AABB intersects `rect`, in ascending draw
    /// order (so callers can paint in z-order).
    pub fn query_rect(&mut self, rect: Rect) -> Vec<usize> {
        let mut out = Vec::new();
        if self.cols == 0 || self.rows == 0 || !rect.x.is_finite() || !rect.y.is_finite() {
            return out;
        }
        if !rect.w.is_finite() || !rect.h.is_finite() {
            return (0..self.bounds.len()).collect();
        }
        let fx0 = ((rect.x - self.origin.x) / self.extent_w * self.cols as f32).floor();
        let fy0 = ((rect.y - self.origin.y) / self.extent_h * self.rows as f32).floor();
        let fx1 = (((rect.x + rect.w) - self.origin.x) / self.extent_w * self.cols as f32).floor();
        let fy1 = (((rect.y + rect.h) - self.origin.y) / self.extent_h * self.rows as f32).floor();
        if !fx0.is_finite() || !fy0.is_finite() || !fx1.is_finite() || !fy1.is_finite() {
            return (0..self.bounds.len()).collect();
        }
        if fx1 < 0.0 || fy1 < 0.0 || fx0 >= self.cols as f32 || fy0 >= self.rows as f32 {
            return out;
        }
        let cx0 = (fx0.max(0.0) as usize).min(self.cols - 1);
        let cy0 = (fy0.max(0.0) as usize).min(self.rows - 1);
        let cx1 = (fx1 as isize).clamp(0, self.cols as isize - 1) as usize;
        let cy1 = (fy1 as isize).clamp(0, self.rows as isize - 1) as usize;
        self.mark_epoch = self.mark_epoch.wrapping_add(1);
        if self.mark_epoch == 0 {
            self.marks.fill(0);
            self.mark_epoch = 1;
        }
        let epoch = self.mark_epoch;
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                let cell = &self.cells[cy * self.cols + cx];
                for &idx in cell {
                    let i = idx as usize;
                    if i < self.marks.len() && self.marks[i] != epoch {
                        self.marks[i] = epoch;
                        if self.bounds.get(i).is_some_and(|b| {
                            b.x <= rect.x + rect.w
                                && b.x + b.w >= rect.x
                                && b.y <= rect.y + rect.h
                                && b.y + b.h >= rect.y
                        }) {
                            out.push(i);
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::geometry::{Point, Rect};
    use crate::drawing::objects::{Object, ObjectGeometry, ShapeData, ShapeGeometry, ShapeKind};

    fn rect_obj(id: u64, x: f32, y: f32, w: f32, h: f32) -> Object {
        Object::new(
            id,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Rectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(x, y, w, h)),
                width: 0.0,
                fill: Some([255, 0, 0]),
                corner_radius: 0.0,
            }),
            [255, 0, 0],
            1.0,
        )
    }

    #[test]
    fn spatial_index_matches_brute_force_queries() {
        let objects: Vec<Object> = (0..60)
            .map(|i| {
                let x = ((i * 37) % 500) as f32;
                let y = ((i * 53) % 400) as f32;
                rect_obj(
                    i as u64 + 1,
                    x,
                    y,
                    30.0 + (i % 5) as f32 * 10.0,
                    20.0 + (i % 3) as f32 * 10.0,
                )
            })
            .collect();
        let mut index = SpatialIndex::build(
            SpatialBuildKey {
                canvas: 0,
                revision: 1,
            },
            &objects,
        );
        for &(px, py) in &[(10.0, 10.0), (250.0, 200.0), (480.0, 390.0), (-50.0, 0.0)] {
            let p = Point::new(px, py);
            let mut expected: Vec<usize> = objects
                .iter()
                .enumerate()
                .filter(|(_, o)| o.world_aabb().inflate(4.0).contains(p))
                .map(|(i, _)| i)
                .collect();
            expected.reverse();
            assert_eq!(index.query_point(p, 4.0), expected, "point {p:?}");
        }
        let q = Rect::from_xywh(100.0, 80.0, 180.0, 140.0);
        let expected: Vec<usize> = objects
            .iter()
            .enumerate()
            .filter(|(_, o)| {
                let b = o.world_aabb();
                b.x <= q.x + q.w && b.x + b.w >= q.x && b.y <= q.y + q.h && b.y + b.h >= q.y
            })
            .map(|(i, _)| i)
            .collect();
        assert_eq!(index.query_rect(q), expected);
    }
}
