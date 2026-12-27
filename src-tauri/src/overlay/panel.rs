//! Floating Drawing Panel geometry: header chrome hit zones, edge/corner
//! resize zones and resize math. Pure functions, unit-tested.

use crate::drawing::geometry::{Point, Rect};

pub const HEADER_LOGICAL_H: f32 = 38.0;
pub const MIN_PANEL_W: f32 = 280.0;
pub const MIN_PANEL_H: f32 = 200.0;
pub const EDGE_GRAB_LOGICAL: f32 = 7.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelZone {
    /// Transparent corner outside the rounded rectangle, or nothing.
    None,
    Header,
    HeaderPin,
    HeaderHide,
    Body,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl PanelZone {
    pub fn is_resize(self) -> bool {
        matches!(
            self,
            PanelZone::Left
                | PanelZone::Right
                | PanelZone::Top
                | PanelZone::Bottom
                | PanelZone::TopLeft
                | PanelZone::TopRight
                | PanelZone::BottomLeft
                | PanelZone::BottomRight
        )
    }

    pub fn is_corner(self) -> bool {
        matches!(
            self,
            PanelZone::TopLeft
                | PanelZone::TopRight
                | PanelZone::BottomLeft
                | PanelZone::BottomRight
        )
    }
}

pub fn header_height(scale: f32) -> f32 {
    HEADER_LOGICAL_H * scale
}

/// Header button centres (local panel coordinates): (pin, hide).
pub fn header_button_centers(size: (f32, f32), scale: f32) -> (Point, Point) {
    let h = header_height(scale);
    let hide = Point::new(size.0 - 24.0 * scale, h * 0.5);
    let pin = Point::new(size.0 - 58.0 * scale, h * 0.5);
    (pin, hide)
}

/// Classify a pointer position in panel-local *physical* pixels.
pub fn hit_zone(
    local: Point,
    size: (f32, f32),
    scale: f32,
    has_chrome: bool,
    interactive: bool,
) -> PanelZone {
    let (w, h) = size;
    if !interactive {
        return PanelZone::None;
    }
    if local.x < 0.0 || local.y < 0.0 || local.x > w || local.y > h {
        return PanelZone::None;
    }
    let edge = EDGE_GRAB_LOGICAL * scale;
    let corner = edge * 2.0;
    // Corners take priority over edges.
    let near_left = local.x <= edge;
    let near_right = local.x >= w - edge;
    let near_top = local.y <= edge;
    let near_bottom = local.y >= h - edge;
    if local.x <= corner && local.y <= corner {
        return PanelZone::TopLeft;
    }
    if local.x >= w - corner && local.y <= corner {
        return PanelZone::TopRight;
    }
    if local.x <= corner && local.y >= h - corner {
        return PanelZone::BottomLeft;
    }
    if local.x >= w - corner && local.y >= h - corner {
        return PanelZone::BottomRight;
    }
    if near_left {
        return PanelZone::Left;
    }
    if near_right {
        return PanelZone::Right;
    }
    if near_top {
        return PanelZone::Top;
    }
    if near_bottom {
        return PanelZone::Bottom;
    }
    if has_chrome && local.y <= header_height(scale) {
        let (pin, hide) = header_button_centers(size, scale);
        let r = 15.0 * scale;
        if local.distance(hide) <= r {
            return PanelZone::HeaderHide;
        }
        if local.distance(pin) <= r {
            return PanelZone::HeaderPin;
        }
        return PanelZone::Header;
    }
    PanelZone::Body
}

/// Edge-grip width for the borderless resize handles.
pub fn resize_edge_width(scale: f32) -> f32 {
    EDGE_GRAB_LOGICAL * scale
}

/// New rectangle after dragging a resize zone by (dx, dy) in physical pixels.
pub fn resize_rect(start: Rect, zone: PanelZone, dx: f32, dy: f32, scale: f32) -> Rect {
    let min_w = MIN_PANEL_W * scale;
    let min_h = MIN_PANEL_H * scale;
    let mut r = start;
    if matches!(
        zone,
        PanelZone::Left | PanelZone::TopLeft | PanelZone::BottomLeft
    ) {
        let new_x = (start.x + dx).min(start.right() - min_w);
        r.w = start.right() - new_x;
        r.x = new_x;
    }
    if matches!(
        zone,
        PanelZone::Right | PanelZone::TopRight | PanelZone::BottomRight
    ) {
        r.w = (start.w + dx).max(min_w);
    }
    if matches!(
        zone,
        PanelZone::Top | PanelZone::TopLeft | PanelZone::TopRight
    ) {
        let new_y = (start.y + dy).min(start.bottom() - min_h);
        r.h = start.bottom() - new_y;
        r.y = new_y;
    }
    if matches!(
        zone,
        PanelZone::Bottom | PanelZone::BottomLeft | PanelZone::BottomRight
    ) {
        r.h = (start.h + dy).max(min_h);
    }
    r
}

/// New rectangle for a header drag. The whole panel stays inside `bounds`
/// whenever it fits; oversized panels align to the top-left of the bounds.
pub fn drag_panel_rect(start: Rect, dx: f32, dy: f32, bounds: Rect) -> Rect {
    let x = if start.w <= bounds.w {
        (start.x + dx).clamp(bounds.x, bounds.right() - start.w)
    } else {
        bounds.x
    };
    let y = if start.h <= bounds.h {
        (start.y + dy).clamp(bounds.y, bounds.bottom() - start.h)
    } else {
        bounds.y
    };
    Rect { x, y, ..start }
}

/// Keep a resized rectangle inside `bounds` (shrinking the dragged side at the edge).
pub fn constrain_resized_rect(rect: Rect, zone: PanelZone, bounds: Rect, scale: f32) -> Rect {
    let min_w = MIN_PANEL_W * scale;
    let min_h = MIN_PANEL_H * scale;
    let mut r = rect;
    let drag_left = matches!(
        zone,
        PanelZone::Left | PanelZone::TopLeft | PanelZone::BottomLeft
    );
    let drag_top = matches!(
        zone,
        PanelZone::Top | PanelZone::TopLeft | PanelZone::TopRight
    );
    let drag_right = matches!(
        zone,
        PanelZone::Right | PanelZone::TopRight | PanelZone::BottomRight
    );
    let drag_bottom = matches!(
        zone,
        PanelZone::Bottom | PanelZone::BottomLeft | PanelZone::BottomRight
    );
    if r.x < bounds.x {
        if drag_left {
            r.w = (r.right() - bounds.x).max(min_w);
            r.x = (r.right() - r.w).max(bounds.x);
        } else {
            r.x = bounds.x;
        }
    }
    if r.y < bounds.y {
        if drag_top {
            r.h = (r.bottom() - bounds.y).max(min_h);
            r.y = (r.bottom() - r.h).max(bounds.y);
        } else {
            r.y = bounds.y;
        }
    }
    if r.right() > bounds.right() {
        if drag_right {
            r.w = (bounds.right() - r.x).max(min_w);
        } else {
            r.x = (bounds.right() - r.w).max(bounds.x);
        }
    }
    if r.bottom() > bounds.bottom() {
        if drag_bottom {
            r.h = (bounds.bottom() - r.y).max(min_h);
        } else {
            r.y = (bounds.bottom() - r.h).max(bounds.y);
        }
    }
    r.w = r.w.min(bounds.w).max(min_w.min(bounds.w));
    r.h = r.h.min(bounds.h).max(min_h.min(bounds.h));
    if r.right() > bounds.right() {
        r.x = bounds.right() - r.w;
    }
    if r.bottom() > bounds.bottom() {
        r.y = bounds.bottom() - r.h;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (f32, f32) = (800.0, 500.0);

    #[test]
    fn corners_edges_header_and_body_are_classified() {
        let s = 1.0;
        assert_eq!(
            hit_zone(Point::new(5.0, 5.0), SIZE, s, true, true),
            PanelZone::TopLeft
        );
        assert_eq!(
            hit_zone(Point::new(795.0, 5.0), SIZE, s, true, true),
            PanelZone::TopRight
        );
        assert_eq!(
            hit_zone(Point::new(5.0, 495.0), SIZE, s, true, true),
            PanelZone::BottomLeft
        );
        assert_eq!(
            hit_zone(Point::new(795.0, 495.0), SIZE, s, true, true),
            PanelZone::BottomRight
        );
        assert_eq!(
            hit_zone(Point::new(400.0, 3.0), SIZE, s, true, true),
            PanelZone::Top
        );
        assert_eq!(
            hit_zone(Point::new(400.0, 497.0), SIZE, s, true, true),
            PanelZone::Bottom
        );
        assert_eq!(
            hit_zone(Point::new(2.0, 250.0), SIZE, s, true, true),
            PanelZone::Left
        );
        assert_eq!(
            hit_zone(Point::new(798.0, 250.0), SIZE, s, true, true),
            PanelZone::Right
        );
        assert_eq!(
            hit_zone(Point::new(400.0, 20.0), SIZE, s, true, true),
            PanelZone::Header
        );
        assert_eq!(
            hit_zone(Point::new(400.0, 250.0), SIZE, s, true, true),
            PanelZone::Body
        );
        assert_eq!(
            hit_zone(Point::new(-5.0, 250.0), SIZE, s, true, true),
            PanelZone::None
        );
    }

    #[test]
    fn header_buttons_hit_zones() {
        let (pin, hide) = header_button_centers(SIZE, 1.0);
        assert_eq!(hit_zone(hide, SIZE, 1.0, true, true), PanelZone::HeaderHide);
        assert_eq!(hit_zone(pin, SIZE, 1.0, true, true), PanelZone::HeaderPin);
        // Without chrome the same spot is just body / edge.
        assert_eq!(
            hit_zone(Point::new(hide.x, hide.y + 5.0), SIZE, 1.0, false, true),
            PanelZone::Body
        );
    }

    #[test]
    fn inactive_or_pinned_panel_ignores_all_zones() {
        assert_eq!(
            hit_zone(Point::new(5.0, 5.0), SIZE, 1.0, true, false),
            PanelZone::None
        );
        assert_eq!(
            hit_zone(Point::new(400.0, 20.0), SIZE, 1.0, true, false),
            PanelZone::None
        );
    }

    #[test]
    fn scaled_header_layout_scales_proportionally() {
        let (pin, hide) = header_button_centers(SIZE, 1.5);
        assert!(hide.x < SIZE.0);
        assert!(pin.x < hide.x);
        assert_eq!(hit_zone(hide, SIZE, 1.5, true, true), PanelZone::HeaderHide);
        assert_eq!(
            hit_zone(Point::new(400.0, 50.0), SIZE, 1.5, true, true),
            PanelZone::Header
        );
    }

    #[test]
    fn resize_respects_min_size_and_keeps_opposite_edges_fixed() {
        let start = Rect::from_xywh(100.0, 100.0, 800.0, 500.0);
        // Right edge grows.
        let r = resize_rect(start, PanelZone::Right, 100.0, 0.0, 1.0);
        assert_eq!((r.x, r.y, r.w, r.h), (100.0, 100.0, 900.0, 500.0));
        // Left edge moves right: right edge stays at 900.
        let r = resize_rect(start, PanelZone::Left, 60.0, 0.0, 1.0);
        assert_eq!((r.x, r.w), (160.0, 740.0));
        assert_eq!(r.right(), 900.0);
        // Left edge dragged far past the right edge clamps at minimum width.
        let r = resize_rect(start, PanelZone::Left, 5000.0, 0.0, 1.0);
        assert_eq!(r.w, MIN_PANEL_W);
        assert_eq!(r.right(), 900.0);
        // Top-left corner moves both.
        let r = resize_rect(start, PanelZone::TopLeft, -20.0, -30.0, 1.0);
        assert_eq!((r.x, r.y, r.w, r.h), (80.0, 70.0, 820.0, 530.0));
        // Bottom edge clamps to minimum height.
        let r = resize_rect(start, PanelZone::Bottom, 0.0, -4999.0, 1.0);
        assert_eq!(r.h, MIN_PANEL_H);
        assert_eq!(r.y, 100.0);
        // Scale affects minimums.
        let r = resize_rect(start, PanelZone::Right, -5000.0, 0.0, 1.5);
        assert_eq!(r.w, MIN_PANEL_W * 1.5);
        // Non-resize zones leave the rect untouched.
        assert_eq!(
            resize_rect(start, PanelZone::Header, 50.0, 50.0, 1.0),
            start
        );
    }

    #[test]
    fn header_drag_keeps_grab_area_on_screen() {
        let bounds = Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0);
        let start = Rect::from_xywh(200.0, 150.0, 800.0, 500.0);
        let r = drag_panel_rect(start, 100.0, -50.0, bounds);
        assert_eq!((r.x, r.y, r.w, r.h), (300.0, 100.0, 800.0, 500.0));
        // Can't move the header completely off the top or bottom.
        let r = drag_panel_rect(start, 0.0, -900.0, bounds);
        assert_eq!(r.y, 0.0);
        let r = drag_panel_rect(start, 0.0, 5000.0, bounds);
        assert!(r.y + 54.0 <= bounds.bottom());
        // Push it off the right/top edges: snapped back inside the bounds.
        let r = drag_panel_rect(start, 5000.0, 0.0, bounds);
        assert_eq!(r.right(), bounds.right());
        let r = drag_panel_rect(start, -5000.0, 0.0, bounds);
        assert_eq!(r.x, bounds.x);
        let r = drag_panel_rect(start, 0.0, 5000.0, bounds);
        assert_eq!(r.bottom(), bounds.bottom());
        // A panel larger than the bounds aligns to its top-left corner.
        let huge = Rect::from_xywh(100.0, 100.0, 4000.0, 5000.0);
        let r = drag_panel_rect(huge, 50.0, 50.0, bounds);
        assert_eq!((r.x, r.y), (bounds.x, bounds.y));
    }

    #[test]
    fn constrain_resized_rect_keeps_panel_on_screen() {
        let bounds = Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0);
        let start = Rect::from_xywh(200.0, 150.0, 800.0, 500.0);
        // Dragging the right edge past the screen edge clamps it at the edge.
        let r = resize_rect(start, PanelZone::Right, 5000.0, 0.0, 1.0);
        let r = constrain_resized_rect(r, PanelZone::Right, bounds, 1.0);
        assert_eq!(r.right(), 1920.0);
        assert_eq!(r.x, 200.0);
        // Dragging left edge past the screen edge keeps the right edge at 1000.
        let r = resize_rect(start, PanelZone::Left, -5000.0, 0.0, 1.0);
        let r = constrain_resized_rect(r, PanelZone::Left, bounds, 1.0);
        assert_eq!(r.x, 0.0);
        assert_eq!(r.right(), 1000.0);
        // Panel already fully inside is unchanged.
        let inside = Rect::from_xywh(300.0, 200.0, 500.0, 300.0);
        assert_eq!(
            constrain_resized_rect(inside, PanelZone::Right, bounds, 1.0),
            inside
        );
    }
}
