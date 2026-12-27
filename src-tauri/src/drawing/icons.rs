//! Crisp vector icons drawn with tiny-skia for the overlay toolbar, flyouts
//! and panel chrome. Icons live on a 24×24 grid and scale cleanly at any size.

use super::cache::WeightedLru;
use super::renderer::solid_paint;
use crate::drawing::objects::ToolKind;
use std::cell::RefCell;
use std::sync::Arc;
use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Select,
    Pen,
    Pencil,
    Brush,
    Highlighter,
    Marker,
    Eraser,
    Line,
    Arrow,
    DoubleArrow,
    Rectangle,
    RoundedRectangle,
    Circle,
    Ellipse,
    Triangle,
    Polygon,
    Freeform,
    Text,
    StickyNote,
    NumberedMarker,
    Laser,
    Spotlight,
    Ruler,
    ColorPicker,
    Screenshot,
    Grid,
    Undo,
    Redo,
    Trash,
    Export,
    Hide,
    Fill,
    Grip,
    Pin,
    ChevronDown,
    Check,
    Close,
    // 1.2.0 quick-action toolbar icons
    QuickActions,
    FontDown,
    FontUp,
    Bold,
    AlignLeft,
    AlignCenter,
    AlignRight,
    Pressure,
    AutoShape,
    SnapGrid,
    SmoothLess,
    SmoothMore,
    BringToFront,
    SendToBack,
    ZoomIn,
    ZoomOut,
    ResetView,
    Orientation,
    Backdrop,
    SaveSession,
    CopyCanvas,
    SelectAll,
    Duplicate,
    Copy,
    Paste,
}

pub fn tool_icon(tool: ToolKind) -> Icon {
    match tool {
        ToolKind::Select => Icon::Select,
        ToolKind::Pen => Icon::Pen,
        ToolKind::Pencil => Icon::Pencil,
        ToolKind::Brush => Icon::Brush,
        ToolKind::Highlighter => Icon::Highlighter,
        ToolKind::Marker => Icon::Marker,
        ToolKind::Eraser => Icon::Eraser,
        ToolKind::Line => Icon::Line,
        ToolKind::Arrow => Icon::Arrow,
        ToolKind::DoubleArrow => Icon::DoubleArrow,
        ToolKind::Rectangle => Icon::Rectangle,
        ToolKind::RoundedRectangle => Icon::RoundedRectangle,
        ToolKind::Circle => Icon::Circle,
        ToolKind::Ellipse => Icon::Ellipse,
        ToolKind::Triangle => Icon::Triangle,
        ToolKind::Polygon => Icon::Polygon,
        ToolKind::Freeform => Icon::Freeform,
        ToolKind::Text => Icon::Text,
        ToolKind::StickyNote => Icon::StickyNote,
        ToolKind::NumberedMarker => Icon::NumberedMarker,
        ToolKind::Laser => Icon::Laser,
        ToolKind::Spotlight => Icon::Spotlight,
        ToolKind::Ruler => Icon::Ruler,
        ToolKind::ColorPicker => Icon::ColorPicker,
        ToolKind::Screenshot => Icon::Screenshot,
    }
}

/// Draw an icon centred at `(cx, cy)` occupying a `size × size` box.
pub fn draw_icon(
    pixmap: &mut Pixmap,
    icon: Icon,
    cx: f32,
    cy: f32,
    size: f32,
    color: [u8; 3],
    alpha: f32,
) {
    if size <= 2.0 || alpha <= 0.0 {
        return;
    }
    let s = size / 24.0;
    let tf = Transform::from_scale(s, s).post_translate(cx - 12.0 * s, cy - 12.0 * s);
    let paint = solid_paint(color, alpha);
    let w = 1.75f32;
    match icon {
        Icon::Select => {
            let pts = [
                (5.0, 3.2),
                (5.0, 19.2),
                (9.3, 15.2),
                (12.3, 21.0),
                (14.9, 19.7),
                (11.9, 14.1),
                (17.3, 13.8),
            ];
            fill_poly(pixmap, tf, &pts, &paint);
            stroke_pts(pixmap, tf, &pts, true, &paint, 1.5);
        }
        Icon::Pen => {
            let pts = [
                (4.2, 19.8),
                (5.8, 14.6),
                (15.6, 4.8),
                (19.2, 8.4),
                (9.4, 18.2),
            ];
            stroke_pts(pixmap, tf, &pts, true, &paint, w);
            stroke_line(pixmap, tf, 5.8, 14.6, 9.4, 18.2, &paint, w);
            fill_circle(pixmap, tf, 4.6, 19.4, 1.15, &paint);
        }
        Icon::Pencil => {
            let pts = [
                (3.8, 20.2),
                (4.9, 16.0),
                (16.0, 4.8),
                (19.2, 8.0),
                (8.1, 19.1),
            ];
            stroke_pts(pixmap, tf, &pts, true, &paint, w);
            stroke_line(pixmap, tf, 14.2, 6.6, 17.4, 9.8, &paint, w);
            stroke_line(pixmap, tf, 4.9, 16.0, 8.1, 19.1, &paint, w);
        }
        Icon::Brush => {
            let mut pb = PathBuilder::new();
            pb.move_to(11.4, 12.9);
            pb.cubic_to(7.2, 12.6, 4.0, 16.0, 4.0, 20.2);
            pb.cubic_to(8.4, 20.2, 11.8, 17.0, 11.4, 12.9);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.fill_path(&path, &paint, tiny_skia::FillRule::Winding, tf, None);
            }
            stroke_line(pixmap, tf, 12.6, 11.7, 19.6, 4.6, &paint, 2.1);
            stroke_line(
                pixmap,
                tf,
                11.2,
                12.9,
                12.5,
                14.2,
                &solid_paint([0, 0, 0], 0.0),
                1.0,
            );
            let band = solid_paint([0, 0, 0], 0.0);
            let _ = band;
            stroke_line(pixmap, tf, 10.8, 12.2, 13.0, 14.4, &paint, 1.6);
        }
        Icon::Highlighter => {
            // Flat chisel nib (filled) + slanted barrel.
            let nib = [(3.4, 20.6), (5.0, 15.2), (9.6, 19.6), (4.9, 20.8)];
            fill_poly(pixmap, tf, &nib, &paint);
            let body = [(9.2, 14.8), (16.2, 7.8), (19.2, 10.8), (12.2, 17.8)];
            stroke_pts(pixmap, tf, &body, true, &paint, w);
            stroke_line(pixmap, tf, 7.2, 13.0, 11.4, 17.2, &paint, w);
        }
        Icon::Marker => {
            let body = [(9.6, 15.4), (16.4, 8.6), (19.4, 11.6), (12.6, 18.4)];
            stroke_pts(pixmap, tf, &body, true, &paint, w);
            stroke_line(pixmap, tf, 6.0, 19.0, 8.2, 16.8, &paint, 3.4);
            stroke_line(pixmap, tf, 7.6, 13.4, 11.0, 16.8, &paint, w);
        }
        Icon::Eraser => {
            let pts = [
                (3.6, 15.2),
                (13.0, 5.8),
                (20.2, 13.0),
                (12.6, 20.6),
                (6.8, 20.6),
            ];
            stroke_pts(pixmap, tf, &pts, true, &paint, w);
            stroke_line(pixmap, tf, 9.3, 9.5, 16.5, 16.7, &paint, w);
            stroke_line(pixmap, tf, 12.6, 20.6, 20.0, 20.6, &paint, w);
        }
        Icon::Line => {
            stroke_line(pixmap, tf, 5.5, 18.5, 18.5, 5.5, &paint, 2.0);
            fill_circle(pixmap, tf, 5.5, 18.5, 1.5, &paint);
            fill_circle(pixmap, tf, 18.5, 5.5, 1.5, &paint);
        }
        Icon::Arrow => {
            stroke_line(pixmap, tf, 5.5, 18.5, 18.0, 6.0, &paint, 2.0);
            stroke_pts(
                pixmap,
                tf,
                &[(11.2, 5.2), (18.8, 5.2), (18.8, 12.8)],
                false,
                &paint,
                2.0,
            );
        }
        Icon::DoubleArrow => {
            stroke_line(pixmap, tf, 7.2, 16.8, 16.8, 7.2, &paint, 2.0);
            stroke_pts(
                pixmap,
                tf,
                &[(10.8, 5.6), (18.4, 5.6), (18.4, 13.2)],
                false,
                &paint,
                2.0,
            );
            stroke_pts(
                pixmap,
                tf,
                &[(13.2, 18.4), (5.6, 18.4), (5.6, 10.8)],
                false,
                &paint,
                2.0,
            );
        }
        Icon::Rectangle => {
            stroke_round_rect(pixmap, tf, 4.0, 5.2, 16.0, 13.6, 1.6, &paint, w);
        }
        Icon::RoundedRectangle => {
            stroke_round_rect(pixmap, tf, 4.0, 5.2, 16.0, 13.6, 4.6, &paint, w);
        }
        Icon::Circle => stroke_circle(pixmap, tf, 12.0, 12.0, 8.2, &paint, w),
        Icon::Ellipse => stroke_oval(pixmap, tf, 12.0, 12.0, 8.8, 6.3, &paint, w),
        Icon::Triangle => {
            stroke_pts(
                pixmap,
                tf,
                &[(12.0, 4.4), (20.4, 19.4), (3.6, 19.4)],
                true,
                &paint,
                w,
            );
        }
        Icon::Polygon => {
            let pts: Vec<(f32, f32)> = (0..6)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 3.0;
                    (12.0 + 8.6 * a.cos(), 12.0 + 8.6 * a.sin())
                })
                .collect();
            stroke_pts(pixmap, tf, &pts, true, &paint, w);
        }
        Icon::Freeform => {
            let pts = [
                (4.0, 13.8),
                (6.8, 7.0),
                (11.8, 10.8),
                (16.4, 5.0),
                (20.0, 11.0),
                (16.2, 19.2),
                (8.8, 17.6),
            ];
            stroke_pts(pixmap, tf, &pts, true, &paint, w);
        }
        Icon::Text => {
            stroke_line(pixmap, tf, 5.0, 5.6, 19.0, 5.6, &paint, 2.1);
            stroke_line(pixmap, tf, 12.0, 5.6, 12.0, 19.2, &paint, 2.1);
            stroke_line(pixmap, tf, 8.6, 19.2, 15.4, 19.2, &paint, 2.1);
        }
        Icon::StickyNote => {
            stroke_round_rect(pixmap, tf, 4.0, 4.0, 16.0, 16.0, 3.2, &paint, w);
            stroke_pts(
                pixmap,
                tf,
                &[(14.2, 4.2), (14.2, 9.8), (19.8, 9.8)],
                false,
                &paint,
                w,
            );
            stroke_line(pixmap, tf, 7.6, 13.4, 13.4, 13.4, &paint, 1.6);
            stroke_line(pixmap, tf, 7.6, 16.6, 11.0, 16.6, &paint, 1.6);
        }
        Icon::NumberedMarker => {
            stroke_circle(pixmap, tf, 12.0, 12.0, 8.6, &paint, w);
            stroke_pts(
                pixmap,
                tf,
                &[(9.8, 10.2), (12.2, 8.0), (12.2, 16.2)],
                false,
                &paint,
                1.9,
            );
            stroke_line(pixmap, tf, 9.6, 16.2, 14.8, 16.2, &paint, 1.9);
        }
        Icon::Laser => {
            fill_circle(pixmap, tf, 15.6, 8.4, 2.7, &paint);
            stroke_line(pixmap, tf, 4.2, 19.8, 11.4, 12.6, &paint, 1.9);
            stroke_line(pixmap, tf, 19.8, 4.2, 19.8, 6.4, &paint, 1.6);
            stroke_line(pixmap, tf, 20.2, 12.6, 18.0, 12.2, &paint, 1.6);
            stroke_line(pixmap, tf, 11.4, 3.8, 12.0, 6.0, &paint, 1.6);
        }
        Icon::Spotlight => {
            stroke_circle(pixmap, tf, 12.0, 12.0, 4.4, &paint, w);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let (s, c) = a.sin_cos();
                stroke_line(
                    pixmap,
                    tf,
                    12.0 + c * 6.8,
                    12.0 + s * 6.8,
                    12.0 + c * 9.4,
                    12.0 + s * 9.4,
                    &paint,
                    1.7,
                );
            }
        }
        Icon::Ruler => {
            let pts = [(3.6, 15.4), (15.4, 3.6), (20.4, 8.6), (8.6, 20.4)];
            stroke_pts(pixmap, tf, &pts, true, &paint, w);
            stroke_line(pixmap, tf, 6.4, 16.6, 8.4, 18.6, &paint, 1.5);
            stroke_line(pixmap, tf, 9.4, 13.6, 11.4, 15.6, &paint, 1.5);
            stroke_line(pixmap, tf, 12.4, 10.6, 14.4, 12.6, &paint, 1.5);
        }
        Icon::ColorPicker => {
            let pts = [
                (3.6, 20.4),
                (4.6, 16.4),
                (13.6, 7.4),
                (16.6, 10.4),
                (7.6, 19.4),
            ];
            stroke_pts(pixmap, tf, &pts, true, &paint, w);
            fill_circle(pixmap, tf, 17.0, 7.0, 2.9, &paint);
            stroke_line(pixmap, tf, 12.2, 6.8, 17.2, 11.8, &paint, 1.5);
        }
        Icon::Screenshot => {
            let corners: [[(f32, f32); 3]; 4] = [
                [(8.4, 4.2), (4.2, 4.2), (4.2, 8.4)],
                [(15.6, 4.2), (19.8, 4.2), (19.8, 8.4)],
                [(19.8, 15.6), (19.8, 19.8), (15.6, 19.8)],
                [(8.4, 19.8), (4.2, 19.8), (4.2, 15.6)],
            ];
            for c in corners {
                stroke_pts(pixmap, tf, &c, false, &paint, 2.0);
            }
            stroke_line(pixmap, tf, 12.0, 8.8, 12.0, 15.2, &paint, 1.5);
            stroke_line(pixmap, tf, 8.8, 12.0, 15.2, 12.0, &paint, 1.5);
        }
        Icon::Grid => {
            for (x, y) in [(4.2, 4.2), (13.2, 4.2), (4.2, 13.2), (13.2, 13.2)] {
                stroke_round_rect(pixmap, tf, x, y, 6.6, 6.6, 1.5, &paint, 1.65);
            }
        }
        Icon::Undo => draw_undo(pixmap, tf, &paint),
        Icon::Redo => {
            let mirrored = tf
                .pre_concat(Transform::from_translate(24.0, 0.0))
                .pre_concat(Transform::from_scale(-1.0, 1.0));
            draw_undo(pixmap, mirrored, &paint);
        }
        Icon::Trash => {
            stroke_line(pixmap, tf, 4.4, 7.0, 19.6, 7.0, &paint, 1.9);
            stroke_pts(
                pixmap,
                tf,
                &[(9.4, 7.0), (9.4, 4.4), (14.6, 4.4), (14.6, 7.0)],
                false,
                &paint,
                1.8,
            );
            stroke_pts(
                pixmap,
                tf,
                &[(6.4, 7.0), (7.4, 20.0), (16.6, 20.0), (17.6, 7.0)],
                false,
                &paint,
                1.8,
            );
            stroke_line(pixmap, tf, 10.2, 10.6, 10.6, 16.8, &paint, 1.6);
            stroke_line(pixmap, tf, 13.8, 10.6, 13.4, 16.8, &paint, 1.6);
        }
        Icon::Export => {
            stroke_line(pixmap, tf, 12.0, 3.4, 12.0, 14.4, &paint, 2.0);
            stroke_pts(
                pixmap,
                tf,
                &[(7.4, 10.2), (12.0, 14.8), (16.6, 10.2)],
                false,
                &paint,
                2.0,
            );
            stroke_pts(
                pixmap,
                tf,
                &[(4.4, 15.2), (4.4, 19.6), (19.6, 19.6), (19.6, 15.2)],
                false,
                &paint,
                2.0,
            );
        }
        Icon::Hide => {
            // Eye with slash = hide overlay toolbar / panel.
            let mut pb = PathBuilder::new();
            pb.move_to(3.0, 12.0);
            pb.cubic_to(6.5, 6.4, 17.5, 6.4, 21.0, 12.0);
            pb.cubic_to(17.5, 17.6, 6.5, 17.6, 3.0, 12.0);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &icon_stroke(1.75), tf, None);
            }
            stroke_circle(pixmap, tf, 12.0, 12.0, 2.4, &paint, 1.6);
            stroke_line(pixmap, tf, 4.6, 4.6, 19.4, 19.4, &paint, 1.9);
        }
        Icon::Fill => {
            let mut pb = PathBuilder::new();
            pb.move_to(12.0, 3.4);
            pb.cubic_to(12.0, 3.4, 5.6, 10.6, 5.6, 15.0);
            pb.cubic_to(5.6, 18.7, 8.4, 21.0, 12.0, 21.0);
            pb.cubic_to(15.6, 21.0, 18.4, 18.7, 18.4, 15.0);
            pb.cubic_to(18.4, 10.6, 12.0, 3.4, 12.0, 3.4);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.fill_path(
                    &path,
                    &solid_paint([0, 0, 0], 0.0),
                    tiny_skia::FillRule::Winding,
                    tf,
                    None,
                );
                pixmap.stroke_path(&path, &paint, &icon_stroke(1.85), tf, None);
            }
            fill_circle(pixmap, tf, 12.0, 15.8, 2.5, &paint);
        }
        Icon::Grip => {
            for y in [7.0, 12.0, 17.0] {
                fill_circle(pixmap, tf, 8.6, y, 1.35, &paint);
                fill_circle(pixmap, tf, 15.4, y, 1.35, &paint);
            }
        }
        Icon::Pin => {
            stroke_line(pixmap, tf, 9.0, 4.2, 15.0, 4.2, &paint, 1.9);
            stroke_pts(
                pixmap,
                tf,
                &[
                    (10.0, 4.2),
                    (10.0, 9.2),
                    (7.4, 12.8),
                    (16.6, 12.8),
                    (14.0, 9.2),
                    (14.0, 4.2),
                ],
                false,
                &paint,
                1.75,
            );
            stroke_line(pixmap, tf, 12.0, 12.8, 12.0, 20.2, &paint, 1.9);
        }
        Icon::ChevronDown => {
            stroke_pts(
                pixmap,
                tf,
                &[(6.4, 9.4), (12.0, 15.0), (17.6, 9.4)],
                false,
                &paint,
                2.0,
            );
        }
        Icon::Check => {
            stroke_pts(
                pixmap,
                tf,
                &[(5.2, 12.4), (10.0, 17.2), (18.8, 7.2)],
                false,
                &paint,
                2.2,
            );
        }
        Icon::Close => {
            stroke_line(pixmap, tf, 6.6, 6.6, 17.4, 17.4, &paint, 2.0);
            stroke_line(pixmap, tf, 17.4, 6.6, 6.6, 17.4, &paint, 2.0);
        }
        Icon::QuickActions => {
            // Three sliders with knobs: opens the quick actions flyout.
            for (y, kx) in [(6.5f32, 15.0f32), (12.0, 8.5), (17.5, 13.0)] {
                stroke_line(pixmap, tf, 4.0, y, 20.0, y, &paint, w);
                fill_circle(pixmap, tf, kx, y, 2.35, &paint);
            }
        }
        Icon::FontDown => {
            stroke_pts(
                pixmap,
                tf,
                &[(4.2, 19.0), (8.6, 5.5), (13.0, 19.0)],
                false,
                &paint,
                w,
            );
            stroke_line(pixmap, tf, 6.0, 14.0, 10.8, 14.0, &paint, w);
            stroke_line(pixmap, tf, 16.2, 6.5, 21.0, 6.5, &paint, 2.0);
        }
        Icon::FontUp => {
            stroke_pts(
                pixmap,
                tf,
                &[(4.2, 19.0), (8.6, 5.5), (13.0, 19.0)],
                false,
                &paint,
                w,
            );
            stroke_line(pixmap, tf, 6.0, 14.0, 10.8, 14.0, &paint, w);
            stroke_line(pixmap, tf, 16.2, 6.5, 21.0, 6.5, &paint, 2.0);
            stroke_line(pixmap, tf, 18.6, 4.1, 18.6, 8.9, &paint, 2.0);
        }
        Icon::Bold => {
            stroke_pts(
                pixmap,
                tf,
                &[
                    (7.0, 5.0),
                    (12.4, 5.0),
                    (15.4, 5.8),
                    (16.2, 8.0),
                    (15.2, 10.2),
                    (12.4, 11.2),
                    (7.0, 11.2),
                ],
                false,
                &paint,
                1.9,
            );
            stroke_pts(
                pixmap,
                tf,
                &[
                    (12.4, 11.2),
                    (16.4, 12.2),
                    (17.4, 15.2),
                    (16.2, 18.0),
                    (13.0, 19.0),
                    (7.0, 19.0),
                ],
                false,
                &paint,
                1.9,
            );
            stroke_line(pixmap, tf, 7.0, 5.0, 7.0, 19.0, &paint, 1.9);
        }
        Icon::AlignLeft => {
            for (y, x1) in [(6.0, 20.0), (10.0, 14.0), (14.0, 20.0), (18.0, 11.0)] {
                stroke_line(pixmap, tf, 4.0, y, x1, y, &paint, 1.8);
            }
        }
        Icon::AlignCenter => {
            for (y, x1, x2) in [
                (6.0, 4.0, 20.0),
                (10.0, 7.0, 17.0),
                (14.0, 4.0, 20.0),
                (18.0, 8.5, 15.5),
            ] {
                stroke_line(pixmap, tf, x1, y, x2, y, &paint, 1.8);
            }
        }
        Icon::AlignRight => {
            for (y, x1) in [(6.0, 4.0), (10.0, 10.0), (14.0, 4.0), (18.0, 13.0)] {
                stroke_line(pixmap, tf, x1, y, 20.0, y, &paint, 1.8);
            }
        }
        Icon::Pressure => {
            stroke_line(pixmap, tf, 12.0, 4.0, 12.0, 14.0, &paint, w);
            stroke_pts(
                pixmap,
                tf,
                &[(8.4, 10.6), (12.0, 14.2), (15.6, 10.6)],
                false,
                &paint,
                w,
            );
            stroke_line(pixmap, tf, 5.0, 19.0, 19.0, 19.0, &paint, w);
        }
        Icon::AutoShape => {
            stroke_line(pixmap, tf, 4.4, 19.2, 14.2, 9.4, &paint, w);
            stroke_line(pixmap, tf, 6.0, 21.0, 15.4, 11.6, &paint, 1.0);
            stroke_line(pixmap, tf, 17.2, 3.2, 17.2, 7.4, &paint, 1.6);
            stroke_line(pixmap, tf, 15.1, 5.3, 19.3, 5.3, &paint, 1.6);
            stroke_line(pixmap, tf, 19.6, 10.0, 21.4, 10.0, &paint, 1.4);
            stroke_line(pixmap, tf, 20.5, 9.1, 20.5, 10.9, &paint, 1.4);
        }
        Icon::SnapGrid => {
            for x in [6.0, 12.0, 18.0] {
                stroke_line(pixmap, tf, x, 4.0, x, 20.0, &paint, 1.6);
            }
            for y in [6.0, 12.0, 18.0] {
                stroke_line(pixmap, tf, 4.0, y, 20.0, y, &paint, 1.6);
            }
            fill_circle(pixmap, tf, 12.0, 12.0, 2.1, &paint);
        }
        Icon::SmoothLess => {
            stroke_pts(
                pixmap,
                tf,
                &[
                    (4.0, 9.0),
                    (6.7, 6.4),
                    (9.4, 9.0),
                    (12.0, 11.6),
                    (14.7, 9.0),
                    (17.3, 6.4),
                    (20.0, 9.0),
                ],
                false,
                &paint,
                1.8,
            );
            stroke_line(pixmap, tf, 10.5, 17.0, 18.5, 17.0, &paint, 2.0);
        }
        Icon::SmoothMore => {
            stroke_pts(
                pixmap,
                tf,
                &[
                    (4.0, 9.0),
                    (6.7, 6.4),
                    (9.4, 9.0),
                    (12.0, 11.6),
                    (14.7, 9.0),
                    (17.3, 6.4),
                    (20.0, 9.0),
                ],
                false,
                &paint,
                1.8,
            );
            stroke_line(pixmap, tf, 10.5, 17.0, 18.5, 17.0, &paint, 2.0);
            stroke_line(pixmap, tf, 14.5, 15.0, 14.5, 19.0, &paint, 2.0);
        }
        Icon::BringToFront => {
            stroke_round_rect(pixmap, tf, 4.0, 4.0, 10.0, 11.0, 2.0, &paint, w);
            fill_poly(
                pixmap,
                tf,
                &[(11.0, 11.0), (20.0, 11.0), (20.0, 20.0), (11.0, 20.0)],
                &paint,
            );
            stroke_round_rect(pixmap, tf, 11.0, 11.0, 9.0, 9.0, 2.0, &paint, 1.2);
        }
        Icon::SendToBack => {
            fill_poly(
                pixmap,
                tf,
                &[(4.0, 4.0), (13.0, 4.0), (13.0, 13.0), (4.0, 13.0)],
                &paint,
            );
            stroke_round_rect(pixmap, tf, 11.0, 11.0, 9.0, 9.0, 2.0, &paint, w);
        }
        Icon::ZoomIn => {
            stroke_circle(pixmap, tf, 10.4, 10.4, 5.6, &paint, w);
            stroke_line(pixmap, tf, 14.6, 14.6, 19.6, 19.6, &paint, 2.2);
            stroke_line(pixmap, tf, 7.7, 10.4, 13.1, 10.4, &paint, 1.9);
            stroke_line(pixmap, tf, 10.4, 7.7, 10.4, 13.1, &paint, 1.9);
        }
        Icon::ZoomOut => {
            stroke_circle(pixmap, tf, 10.4, 10.4, 5.6, &paint, w);
            stroke_line(pixmap, tf, 14.6, 14.6, 19.6, 19.6, &paint, 2.2);
            stroke_line(pixmap, tf, 7.7, 10.4, 13.1, 10.4, &paint, 1.9);
        }
        Icon::ResetView => {
            stroke_pts(
                pixmap,
                tf,
                &[(4.0, 8.0), (4.0, 4.0), (8.0, 4.0)],
                false,
                &paint,
                w,
            );
            stroke_pts(
                pixmap,
                tf,
                &[(16.0, 4.0), (20.0, 4.0), (20.0, 8.0)],
                false,
                &paint,
                w,
            );
            stroke_pts(
                pixmap,
                tf,
                &[(4.0, 16.0), (4.0, 20.0), (8.0, 20.0)],
                false,
                &paint,
                w,
            );
            stroke_pts(
                pixmap,
                tf,
                &[(16.0, 20.0), (20.0, 20.0), (20.0, 16.0)],
                false,
                &paint,
                w,
            );
            stroke_round_rect(pixmap, tf, 8.5, 8.5, 7.0, 7.0, 1.5, &paint, 1.6);
        }
        Icon::Orientation => {
            stroke_line(pixmap, tf, 5.0, 8.4, 19.0, 8.4, &paint, w);
            stroke_pts(
                pixmap,
                tf,
                &[(15.8, 5.2), (19.0, 8.4), (15.8, 11.6)],
                false,
                &paint,
                w,
            );
            stroke_line(pixmap, tf, 19.0, 15.6, 5.0, 15.6, &paint, w);
            stroke_pts(
                pixmap,
                tf,
                &[(8.2, 12.4), (5.0, 15.6), (8.2, 18.8)],
                false,
                &paint,
                w,
            );
        }
        Icon::Backdrop => {
            stroke_circle(pixmap, tf, 12.0, 12.0, 7.2, &paint, w);
            fill_circle(pixmap, tf, 12.0, 12.0, 4.4, &paint);
        }
        Icon::SaveSession => {
            stroke_round_rect(pixmap, tf, 5.0, 5.0, 14.0, 14.0, 2.6, &paint, w);
            stroke_pts(
                pixmap,
                tf,
                &[(8.6, 5.0), (8.6, 8.6), (15.4, 8.6), (15.4, 5.0)],
                false,
                &paint,
                1.5,
            );
            stroke_round_rect(pixmap, tf, 8.0, 12.6, 8.0, 6.4, 1.2, &paint, 1.5);
        }
        Icon::CopyCanvas => {
            stroke_round_rect(pixmap, tf, 4.0, 5.0, 16.0, 13.5, 2.6, &paint, w);
            fill_circle(pixmap, tf, 8.6, 9.6, 1.6, &paint);
            stroke_pts(
                pixmap,
                tf,
                &[
                    (5.4, 16.4),
                    (10.0, 11.8),
                    (13.0, 14.8),
                    (15.6, 12.4),
                    (18.6, 15.4),
                ],
                false,
                &paint,
                1.6,
            );
        }
        Icon::SelectAll => {
            stroke_round_rect(pixmap, tf, 4.6, 4.6, 14.8, 14.8, 2.2, &paint, w);
            for (x, y) in [(8.0f32, 8.0f32), (13.4, 8.0), (8.0, 13.4), (13.4, 13.4)] {
                fill_poly(
                    pixmap,
                    tf,
                    &[(x, y), (x + 2.6, y), (x + 2.6, y + 2.6), (x, y + 2.6)],
                    &paint,
                );
            }
        }
        Icon::Duplicate => {
            stroke_round_rect(pixmap, tf, 4.0, 4.0, 11.5, 11.5, 2.4, &paint, w);
            stroke_round_rect(pixmap, tf, 8.5, 8.5, 11.5, 11.5, 2.4, &paint, w);
        }
        Icon::Copy => {
            stroke_round_rect(pixmap, tf, 8.0, 4.0, 11.0, 14.0, 2.2, &paint, w);
            stroke_line(pixmap, tf, 11.0, 8.6, 16.0, 8.6, &paint, 1.6);
            stroke_line(pixmap, tf, 11.0, 12.2, 16.0, 12.2, &paint, 1.6);
            stroke_pts(
                pixmap,
                tf,
                &[(4.0, 8.0), (4.0, 19.0), (5.0, 20.0), (15.0, 20.0)],
                false,
                &paint,
                w,
            );
        }
        Icon::Paste => {
            stroke_round_rect(pixmap, tf, 5.0, 5.4, 14.0, 14.8, 2.4, &paint, w);
            stroke_round_rect(pixmap, tf, 9.0, 3.4, 6.0, 3.8, 1.3, &paint, 1.5);
            stroke_line(pixmap, tf, 8.6, 11.4, 15.4, 11.4, &paint, 1.6);
            stroke_line(pixmap, tf, 8.6, 15.0, 15.4, 15.0, &paint, 1.6);
        }
    }
}

fn draw_undo(pixmap: &mut Pixmap, tf: Transform, paint: &Paint) {
    stroke_pts(
        pixmap,
        tf,
        &[(8.6, 7.4), (4.0, 12.0), (8.6, 16.6)],
        false,
        paint,
        1.9,
    );
    let mut pb = PathBuilder::new();
    pb.move_to(4.2, 12.0);
    pb.cubic_to(8.2, 6.6, 18.0, 7.2, 19.2, 14.4);
    pb.cubic_to(19.7, 17.6, 17.6, 19.6, 14.6, 19.6);
    if let Some(path) = pb.finish() {
        pixmap.stroke_path(&path, paint, &icon_stroke(1.85), tf, None);
    }
}

fn icon_stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        miter_limit: 4.0,
        dash: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_line(
    pixmap: &mut Pixmap,
    tf: Transform,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    paint: &Paint,
    width: f32,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    if let Some(path) = pb.finish() {
        pixmap.stroke_path(&path, paint, &icon_stroke(width), tf, None);
    }
}

fn stroke_pts(
    pixmap: &mut Pixmap,
    tf: Transform,
    pts: &[(f32, f32)],
    close: bool,
    paint: &Paint,
    width: f32,
) {
    if pts.len() < 2 {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    for p in &pts[1..] {
        pb.line_to(p.0, p.1);
    }
    if close {
        pb.close();
    }
    if let Some(path) = pb.finish() {
        pixmap.stroke_path(&path, paint, &icon_stroke(width), tf, None);
    }
}

fn fill_poly(pixmap: &mut Pixmap, tf: Transform, pts: &[(f32, f32)], paint: &Paint) {
    if pts.len() < 3 {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    for p in &pts[1..] {
        pb.line_to(p.0, p.1);
    }
    pb.close();
    if let Some(path) = pb.finish() {
        pixmap.fill_path(&path, paint, tiny_skia::FillRule::Winding, tf, None);
    }
}

fn fill_circle(pixmap: &mut Pixmap, tf: Transform, cx: f32, cy: f32, r: f32, paint: &Paint) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        pixmap.fill_path(&path, paint, tiny_skia::FillRule::Winding, tf, None);
    }
}

fn stroke_circle(
    pixmap: &mut Pixmap,
    tf: Transform,
    cx: f32,
    cy: f32,
    r: f32,
    paint: &Paint,
    width: f32,
) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        pixmap.stroke_path(&path, paint, &icon_stroke(width), tf, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_oval(
    pixmap: &mut Pixmap,
    tf: Transform,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    paint: &Paint,
    width: f32,
) {
    if let Some(rect) = tiny_skia::Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0) {
        if let Some(path) = PathBuilder::from_oval(rect) {
            pixmap.stroke_path(&path, paint, &icon_stroke(width), tf, None);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_round_rect(
    pixmap: &mut Pixmap,
    tf: Transform,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    paint: &Paint,
    width: f32,
) {
    let r = r.clamp(0.0, w.min(h) * 0.5);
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
    if let Some(path) = pb.finish() {
        pixmap.stroke_path(&path, paint, &icon_stroke(width), tf, None);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct IconCacheKey {
    icon: Icon,
    size_bits: u32,
    color: [u8; 3],
    alpha_bits: u32,
    side: u32,
}

thread_local! {
    /// Rasterised icon tiles reused across toolbar/panel frames. Toolbar icons
    /// are vector paths; without this cache every hover/press frame re-strokes
    /// every icon. Budgeted by bytes so the cache stays bounded.
    static ICON_CACHE: RefCell<WeightedLru<IconCacheKey, Arc<Pixmap>>> =
        RefCell::new(WeightedLru::new(2 * 1024 * 1024, 256));
}

/// Release cached icon tiles (memory pressure / tests).
pub fn clear_icon_cache() {
    ICON_CACHE.with(|cache| cache.borrow_mut().clear());
}

/// Draw an icon using a cached raster tile quantised to whole pixels. Falls
/// back to direct vector drawing for invalid/zero sizes.
#[allow(clippy::too_many_arguments)]
pub fn draw_icon_cached(
    pixmap: &mut Pixmap,
    icon: Icon,
    cx: f32,
    cy: f32,
    size: f32,
    color: [u8; 3],
    alpha: f32,
) {
    if size <= 2.0 || alpha <= 0.0 || !size.is_finite() || !cx.is_finite() || !cy.is_finite() {
        return;
    }
    let side = (size.ceil() as u32).saturating_add(6).clamp(6, 512);
    let key = IconCacheKey {
        icon,
        size_bits: size.to_bits(),
        color,
        alpha_bits: alpha.to_bits(),
        side,
    };
    let hit = ICON_CACHE.with(|cache| cache.borrow_mut().get(&key));
    let tile = match hit {
        Some(pm) => pm,
        None => {
            let center = side as f32 / 2.0;
            let Some(mut pm) = Pixmap::new(side, side) else {
                draw_icon(pixmap, icon, cx, cy, size, color, alpha);
                return;
            };
            draw_icon(&mut pm, icon, center, center, size, color, alpha);
            let pm = Arc::new(pm);
            let weight = (side as usize)
                .saturating_mul(side as usize)
                .saturating_mul(4)
                .saturating_add(96);
            ICON_CACHE.with(|cache| cache.borrow_mut().insert(key, pm.clone(), weight));
            pm
        }
    };
    let origin_x = (cx - side as f32 / 2.0).round() as i32;
    let origin_y = (cy - side as f32 / 2.0).round() as i32;
    pixmap.draw_pixmap(
        origin_x,
        origin_y,
        tile.as_ref().as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ICONS: &[Icon] = &[
        Icon::Select,
        Icon::Pen,
        Icon::Pencil,
        Icon::Brush,
        Icon::Highlighter,
        Icon::Marker,
        Icon::Eraser,
        Icon::Line,
        Icon::Arrow,
        Icon::DoubleArrow,
        Icon::Rectangle,
        Icon::RoundedRectangle,
        Icon::Circle,
        Icon::Ellipse,
        Icon::Triangle,
        Icon::Polygon,
        Icon::Freeform,
        Icon::Text,
        Icon::StickyNote,
        Icon::NumberedMarker,
        Icon::Laser,
        Icon::Spotlight,
        Icon::Ruler,
        Icon::ColorPicker,
        Icon::Screenshot,
        Icon::Grid,
        Icon::Undo,
        Icon::Redo,
        Icon::Trash,
        Icon::Export,
        Icon::Hide,
        Icon::Fill,
        Icon::Grip,
        Icon::Pin,
        Icon::ChevronDown,
        Icon::Check,
        Icon::Close,
        Icon::QuickActions,
        Icon::FontDown,
        Icon::FontUp,
        Icon::Bold,
        Icon::AlignLeft,
        Icon::AlignCenter,
        Icon::AlignRight,
        Icon::Pressure,
        Icon::AutoShape,
        Icon::SnapGrid,
        Icon::SmoothLess,
        Icon::SmoothMore,
        Icon::BringToFront,
        Icon::SendToBack,
        Icon::ZoomIn,
        Icon::ZoomOut,
        Icon::ResetView,
        Icon::Orientation,
        Icon::Backdrop,
        Icon::SaveSession,
        Icon::CopyCanvas,
        Icon::SelectAll,
        Icon::Duplicate,
        Icon::Copy,
        Icon::Paste,
    ];

    #[test]
    fn every_icon_draws_a_meaningful_amount_of_ink_inside_its_box() {
        for &icon in ALL_ICONS {
            let mut pm = Pixmap::new(48, 48).unwrap();
            draw_icon(&mut pm, icon, 24.0, 24.0, 36.0, [255, 255, 255], 1.0);
            let data = pm.data();
            let mut opaque = 0;
            let mut outside = 0;
            for y in 0..48u32 {
                for x in 0..48u32 {
                    let a = data[((y * 48 + x) * 4 + 3) as usize];
                    if a > 40 {
                        opaque += 1;
                        if !(4..=43).contains(&x) || !(4..=43).contains(&y) {
                            outside += 1;
                        }
                    }
                }
            }
            assert!(opaque > 60, "{icon:?} rendered too few pixels ({opaque})");
            assert!(
                opaque < 1400,
                "{icon:?} rendered suspiciously many pixels ({opaque})"
            );
            assert_eq!(outside, 0, "{icon:?} drew outside its 36px box");
        }
    }

    #[test]
    fn every_tool_has_a_distinct_icon_mapping() {
        let tools = [
            ToolKind::Select,
            ToolKind::Pen,
            ToolKind::Pencil,
            ToolKind::Brush,
            ToolKind::Highlighter,
            ToolKind::Marker,
            ToolKind::Eraser,
            ToolKind::Line,
            ToolKind::Arrow,
            ToolKind::DoubleArrow,
            ToolKind::Rectangle,
            ToolKind::RoundedRectangle,
            ToolKind::Circle,
            ToolKind::Ellipse,
            ToolKind::Triangle,
            ToolKind::Polygon,
            ToolKind::Freeform,
            ToolKind::Text,
            ToolKind::StickyNote,
            ToolKind::NumberedMarker,
            ToolKind::Laser,
            ToolKind::Spotlight,
            ToolKind::Ruler,
            ToolKind::ColorPicker,
            ToolKind::Screenshot,
        ];
        let mut seen = std::collections::HashSet::new();
        for t in tools {
            assert!(seen.insert(tool_icon(t)), "duplicate icon for {t:?}");
        }
    }

    #[test]
    fn icons_scale_and_respect_alpha() {
        let mut small = Pixmap::new(24, 24).unwrap();
        let mut large = Pixmap::new(96, 96).unwrap();
        draw_icon(&mut small, Icon::Pen, 12.0, 12.0, 20.0, [255, 0, 0], 1.0);
        draw_icon(&mut large, Icon::Pen, 48.0, 48.0, 80.0, [255, 0, 0], 1.0);
        let count = |pm: &Pixmap| pm.data().chunks(4).filter(|p| p[3] > 30).count();
        assert!(count(&large) > count(&small) * 8);
        let mut ghost = Pixmap::new(48, 48).unwrap();
        draw_icon(
            &mut ghost,
            Icon::Pen,
            24.0,
            24.0,
            36.0,
            [255, 255, 255],
            0.0,
        );
        assert!(ghost.data().iter().all(|b| *b == 0));
        draw_icon(&mut ghost, Icon::Pen, 24.0, 24.0, 0.0, [255, 255, 255], 1.0);
        assert!(ghost.data().iter().all(|b| *b == 0));
    }
}
