//! Small integer dirty rectangle helpers shared by the drawing engine, the
//! layered-window presenter and tests.
//!
//! Coordinates are surface pixels with an exclusive right/bottom edge:
//! `x0 <= x < x1`, `y0 <= y < y1`. An empty rectangle has `x1 <= x0` or
//! `y1 <= y0`; `EMPTY` is canonical.

use super::geometry::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Default for IntRect {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl IntRect {
    pub const EMPTY: Self = Self {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };

    pub const fn from_xyxy(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub fn from_size(width: u32, height: u32) -> Self {
        Self::from_xyxy(
            0,
            0,
            width.min(i32::MAX as u32) as i32,
            height.min(i32::MAX as u32) as i32,
        )
    }

    /// Smallest integer rectangle covering a float rectangle, expanded by
    /// `inflate` pixels on every side. Non-finite coordinates produce `EMPTY`.
    pub fn from_rect_f32(rect: Rect, inflate: f32) -> Self {
        let values = [rect.x, rect.y, rect.x + rect.w, rect.y + rect.h];
        if values.iter().any(|v| !v.is_finite()) {
            return Self::EMPTY;
        }
        let extra = if inflate.is_finite() {
            inflate.max(0.0)
        } else {
            0.0
        };
        let x0 = (rect.x.min(rect.x + rect.w) - extra).floor();
        let y0 = (rect.y.min(rect.y + rect.h) - extra).floor();
        let x1 = (rect.x.max(rect.x + rect.w) + extra).ceil();
        let y1 = (rect.y.max(rect.y + rect.h) + extra).ceil();
        if x1 < i32::MIN as f32
            || y1 < i32::MIN as f32
            || x0 > i32::MAX as f32
            || y0 > i32::MAX as f32
        {
            return Self::EMPTY;
        }
        Self::from_xyxy(
            x0.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
            y0.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
            x1.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
            y1.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
        )
        .normalized()
    }

    fn normalized(self) -> Self {
        if self.x1 < self.x0 || self.y1 < self.y0 {
            Self::EMPTY
        } else {
            self
        }
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub fn width(&self) -> i32 {
        (self.x1 - self.x0).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.y1 - self.y0).max(0)
    }

    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width().max(0) as u32) * u64::from(self.height().max(0) as u32)
    }

    pub fn union(&self, other: &Self) -> Self {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        Self::from_xyxy(
            self.x0.min(other.x0),
            self.y0.min(other.y0),
            self.x1.max(other.x1),
            self.y1.max(other.y1),
        )
    }

    pub fn intersect(&self, other: &Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        let r = Self::from_xyxy(
            self.x0.max(other.x0),
            self.y0.max(other.y0),
            self.x1.min(other.x1),
            self.y1.min(other.y1),
        );
        if r.is_empty() {
            Self::EMPTY
        } else {
            r
        }
    }

    pub fn inflate(&self, d: i32) -> Self {
        if self.is_empty() {
            return Self::EMPTY;
        }
        let d = d.max(0);
        Self::from_xyxy(
            self.x0.saturating_sub(d),
            self.y0.saturating_sub(d),
            self.x1.saturating_add(d),
            self.y1.saturating_add(d),
        )
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }

    pub fn clamp_to(&self, width: u32, height: u32) -> Self {
        if self.is_empty() || width == 0 || height == 0 {
            return Self::EMPTY;
        }
        let w = width.min(i32::MAX as u32) as i32;
        let h = height.min(i32::MAX as u32) as i32;
        let r = Self::from_xyxy(
            self.x0.max(0),
            self.y0.max(0),
            self.x1.min(w),
            self.y1.min(h),
        );
        if r.is_empty() {
            Self::EMPTY
        } else {
            r
        }
    }
}

/// Copy every pixel of `rect` from one tightly-packed RGBA/BGRA surface to
/// another of the same dimensions. Out-of-bounds rectangles are clamped.
pub fn copy_rect(src: &[u8], dst: &mut [u8], width: u32, height: u32, rect: IntRect) -> usize {
    let rect = rect.clamp_to(width, height);
    if rect.is_empty() {
        return 0;
    }
    let stride = width as usize * 4;
    if src.len() < stride * height as usize || dst.len() < stride * height as usize {
        return 0;
    }
    let x0 = rect.x0 as usize * 4;
    let x1 = rect.x1 as usize * 4;
    let mut bytes = 0usize;
    for y in rect.y0 as usize..rect.y1 as usize {
        let off = y * stride;
        dst[off + x0..off + x1].copy_from_slice(&src[off + x0..off + x1]);
        bytes += x1 - x0;
    }
    bytes
}

/// Fill a pixel rectangle in a tightly packed premultiplied RGBA surface with
/// one 32-bit word. Used to restore a uniform layer (e.g. the dim veil in the
/// region selector) without a full-frame clear/fill cycle.
pub fn fill_rect_u32(
    dst: &mut [u8],
    width: u32,
    height: u32,
    rect: IntRect,
    premultiplied_rgba: [u8; 4],
) -> usize {
    let rect = rect.clamp_to(width, height);
    if rect.is_empty() {
        return 0;
    }
    let stride = width as usize * 4;
    if dst.len() < stride * height as usize {
        return 0;
    }
    let x0 = rect.x0 as usize * 4;
    let x1 = rect.x1 as usize * 4;
    let mut pixels = 0usize;
    for y in rect.y0 as usize..rect.y1 as usize {
        let start = y * stride + x0;
        let end = y * stride + x1;
        for px in dst[start..end].chunks_exact_mut(4) {
            px.copy_from_slice(&premultiplied_rgba);
        }
        pixels += (x1 - x0) / 4;
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_intersect_and_clamp_behave_like_pixel_rects() {
        let a = IntRect::from_xyxy(10, 20, 30, 40);
        let b = IntRect::from_xyxy(25, 35, 50, 60);
        assert_eq!(a.union(&b), IntRect::from_xyxy(10, 20, 50, 60));
        assert_eq!(a.intersect(&b), IntRect::from_xyxy(25, 35, 30, 40));
        assert!(a.union(&IntRect::EMPTY) == a);
        assert!(a
            .intersect(&IntRect::from_xyxy(100, 100, 110, 110))
            .is_empty());
        assert_eq!(
            IntRect::from_xyxy(-5, -5, 15, 15).clamp_to(10, 10),
            IntRect::from_xyxy(0, 0, 10, 10)
        );
        assert!(IntRect::from_xyxy(50, 50, 60, 60)
            .clamp_to(10, 10)
            .is_empty());
        assert_eq!(a.inflate(3), IntRect::from_xyxy(7, 17, 33, 43));
        assert_eq!(a.pixel_count(), 20 * 20);
    }

    #[test]
    fn copy_rect_only_touches_the_requested_pixels() {
        let (w, h) = (8u32, 6u32);
        let src: Vec<u8> = (0..(w * h * 4)).map(|i| (i % 251) as u8).collect();
        let mut dst = vec![0xAAu8; src.len()];
        let rect = IntRect::from_xyxy(2, 1, 5, 4);
        let copied = copy_rect(&src, &mut dst, w, h, rect);
        assert_eq!(copied, 3 * 3 * 4);
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = (y * w as usize + x) * 4;
                let inside = (2..5).contains(&x) && (1..4).contains(&y);
                let expected = if inside {
                    &src[off..off + 4]
                } else {
                    &[0xAAu8; 4][..]
                };
                assert_eq!(&dst[off..off + 4], expected, "pixel {x},{y}");
            }
        }
        // Clamping does not panic or modify anything when fully out of bounds.
        assert_eq!(
            copy_rect(&src, &mut dst, w, h, IntRect::from_xyxy(100, 0, 120, 3)),
            0
        );
    }

    #[test]
    fn fill_rect_writes_uniform_premultiplied_pixels() {
        let (w, h) = (4u32, 4u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let filled = fill_rect_u32(
            &mut buf,
            w,
            h,
            IntRect::from_xyxy(1, 1, 3, 3),
            [0, 0, 0, 122],
        );
        assert_eq!(filled, 4);
        for y in 0..4 {
            for x in 0..4 {
                let off = ((y * 4 + x) * 4) as usize;
                let inside = (1..3).contains(&x) && (1..3).contains(&y);
                assert_eq!(
                    &buf[off..off + 4],
                    if inside {
                        &[0, 0, 0, 122]
                    } else {
                        &[0, 0, 0, 0]
                    }
                );
            }
        }
    }

    #[test]
    fn from_rect_f32_covers_antialiased_edges_and_rejects_nan() {
        let r = IntRect::from_rect_f32(Rect::from_xywh(1.2, 2.7, 3.1, 4.4), 1.5);
        // [1.2, 4.3] × [2.7, 7.1] inflated by 1.5 → [-0.3, 5.8] × [1.2, 8.6].
        assert_eq!(r, IntRect::from_xyxy(-1, 1, 6, 9));
        assert!(IntRect::from_rect_f32(Rect::from_xywh(f32::NAN, 0.0, 1.0, 1.0), 0.0).is_empty());
        assert_eq!(IntRect::from_size(10, 20), IntRect::from_xyxy(0, 0, 10, 20));
    }
}
