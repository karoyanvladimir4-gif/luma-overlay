//! Floating drawing toolbar: pure layout / hit-testing plus tiny-skia rendering.
//! The window itself lives in the overlay runtime; this module knows nothing
//! about Win32, which keeps the geometry fully unit-testable.

use crate::config::settings::{parse_hex_color, TextAlign, ToolbarOrientation};
use crate::drawing::geometry::{Point, Rect};
use crate::drawing::icons::{draw_icon_cached, tool_icon, Icon};
use crate::drawing::objects::{FreehandKind, ShapeKind, ToolKind};
use crate::drawing::renderer::{fill_round_rect_px, solid_paint, stroke_round_rect_px};
use crate::drawing::text::FontStore;
use tiny_skia::{Pixmap, Transform};

pub const MARGIN: f32 = 26.0;

/// Lifetime of the toolbar button press-flash ring in milliseconds. Shared by
/// the renderer and the runtime timer that expires the flash and schedules its
/// redraw.
pub const PRESS_FLASH_MS: f64 = 180.0;

/// Place a tooltip pill relative to its anchor. The pill is drawn below the
/// anchor and only flips above it when it would actually leave the toolbar
/// window (the window already reserves a `2 * MARGIN` band for it). Pure so
/// the fit can be unit-tested against the item rectangles.
pub fn tooltip_rect(anchor: Point, pw: f32, ph: f32, s: f32, window_size: (u32, u32)) -> Rect {
    let ww = window_size.0 as f32;
    let wh = window_size.1 as f32;
    let mut x = anchor.x - pw * 0.5;
    if x < 2.0 * s {
        x = 2.0 * s;
    }
    if x + pw > ww - 2.0 * s {
        x = ww - pw - 2.0 * s;
    }
    let mut y = anchor.y + 5.0 * s;
    if y + ph > wh {
        y = anchor.y - ph - 6.0 * s;
    }
    let y = y.max(2.0 * s);
    Rect::from_xywh(x, y, pw, ph)
}
pub const SHADOW_PAD: f32 = 10.0;

/// Curated palette (12 colours) shown in the toolbar colour flyout.
pub const PALETTE: [&str; 12] = [
    "#FFFFFF", "#1C1C1E", "#8E8E93", "#FF3B30", "#FF9500", "#FFD60A", "#34C759", "#00C7BE",
    "#0A84FF", "#5E5CE6", "#FF375F", "#A2845E",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FlyoutKind {
    Draw,
    Shapes,
    Extra,
    Palette,
    /// 1.2.0: quick-action panel (text style, fonts, helpers, selection, view).
    Actions,
}

impl FlyoutKind {
    pub fn logical_size(self) -> (f32, f32) {
        match self {
            FlyoutKind::Draw => (224.0, 56.0),
            FlyoutKind::Shapes => (224.0, 98.0),
            FlyoutKind::Extra => (182.0, 56.0),
            FlyoutKind::Palette => (204.0, 108.0),
            FlyoutKind::Actions => (326.0, 260.0),
        }
    }
}

/// 1.2.0 quick actions shown in the Actions flyout and (for font size) directly
/// on the toolbar. All are persisted through `ParamsChanged` -> settings or
/// through dedicated `OverlayEvent`s handled by the app controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuickAction {
    FontDown,
    FontUp,
    FontDefault,
    Bold,
    AlignLeft,
    AlignCenter,
    AlignRight,
    PenPressure,
    AutoShape,
    SnapGrid,
    SmoothLess,
    SmoothMore,
    SelectAll,
    Duplicate,
    Delete,
    BringToFront,
    SendToBack,
    Copy,
    Paste,
    ZoomIn,
    ZoomOut,
    ResetView,
    ToggleOrientation,
    CycleBackdrop,
    SaveSession,
    CopyCanvas,
}

/// Left-to-right, top-to-bottom order of the Actions flyout grid (6 x 4).
/// FontDown/FontUp live in the flyout's top row next to the font-size slider
/// (and directly on the horizontal toolbar), so they are not in this grid.
pub const QUICK_ACTION_GRID: [(QuickAction, Icon, &str); 24] = [
    (QuickAction::FontDefault, Icon::FontUp, "Default font size"),
    (QuickAction::Bold, Icon::Bold, "Bold text"),
    (QuickAction::AlignLeft, Icon::AlignLeft, "Align left"),
    (QuickAction::AlignCenter, Icon::AlignCenter, "Align centre"),
    (QuickAction::AlignRight, Icon::AlignRight, "Align right"),
    (QuickAction::PenPressure, Icon::Pressure, "Pen pressure"),
    (QuickAction::AutoShape, Icon::AutoShape, "Auto-shape"),
    (QuickAction::SnapGrid, Icon::SnapGrid, "Snap to grid"),
    (QuickAction::SmoothLess, Icon::SmoothLess, "Less smoothing"),
    (QuickAction::SmoothMore, Icon::SmoothMore, "More smoothing"),
    (QuickAction::SelectAll, Icon::SelectAll, "Select all"),
    (
        QuickAction::Duplicate,
        Icon::Duplicate,
        "Duplicate selection",
    ),
    (QuickAction::Delete, Icon::Trash, "Delete selection"),
    (
        QuickAction::BringToFront,
        Icon::BringToFront,
        "Bring to front",
    ),
    (QuickAction::SendToBack, Icon::SendToBack, "Send to back"),
    (QuickAction::Copy, Icon::Copy, "Copy selection"),
    (QuickAction::Paste, Icon::Paste, "Paste"),
    (QuickAction::ZoomIn, Icon::ZoomIn, "Zoom in"),
    (QuickAction::ZoomOut, Icon::ZoomOut, "Zoom out"),
    (QuickAction::ResetView, Icon::ResetView, "Reset view"),
    (
        QuickAction::ToggleOrientation,
        Icon::Orientation,
        "Horizontal / vertical toolbar",
    ),
    (QuickAction::CycleBackdrop, Icon::Backdrop, "Cycle backdrop"),
    (QuickAction::SaveSession, Icon::SaveSession, "Save session"),
    (
        QuickAction::CopyCanvas,
        Icon::CopyCanvas,
        "Copy drawing to clipboard",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlyoutPlacement {
    Below,
    Above,
    Right,
    Left,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ToolbarHit {
    Select,
    DrawGroup,
    ShapesGroup,
    Eraser,
    Text,
    Sticky,
    Marker,
    Laser,
    ExtraGroup,
    Grid,
    Undo,
    Redo,
    Clear,
    Export,
    Hide,
    Fill,
    ColorSwatch,
    RecentColor(usize),
    SizeSlider,
    BackdropSlider,
    Grip,
    PanelBackground,
    FlyoutTool(ToolKind),
    PaletteColor(String),
    /// 1.2.0: opens the quick-actions flyout.
    ActionsGroup,
    /// 1.2.0: one of the quick actions (text style, helpers, selection, view).
    Quick(QuickAction),
    /// 1.2.0: font size slider inside the Actions flyout (8–300 px).
    FontSizeSlider,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemVisual {
    /// Standard icon button.
    Button,
    /// Colour swatch circle.
    Dot,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolbarItem {
    pub hit: ToolbarHit,
    pub rect: Rect,
    pub icon: Option<Icon>,
    pub color: Option<[u8; 3]>,
    pub label: String,
    pub active: bool,
    pub enabled: bool,
    pub visual: ItemVisual,
    /// Group buttons show a tiny chevron marking that they open a flyout.
    pub has_chevron: bool,
    pub dot_radius: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SliderGeom {
    pub track: Rect,
    pub thumb: Point,
    pub value_text_pos: Point,
    pub min: f32,
    pub max: f32,
}

#[derive(Clone, Debug)]
pub struct ToolbarLayout {
    pub scale: f32,
    pub window_size: (u32, u32),
    pub panel: Rect,
    pub flyout: Option<(FlyoutKind, Rect)>,
    pub items: Vec<ToolbarItem>,
    pub slider: Option<SliderGeom>,
    pub backdrop_slider: Option<SliderGeom>,
    /// 1.2.0: font size slider shown inside the Actions flyout.
    pub font_slider: Option<SliderGeom>,
    /// Offset of the panel's top-left inside the toolbar window (pixels).
    pub panel_offset: Point,
    pub inner_radius: f32,
    pub icon_size: f32,
}

pub struct LayoutInput<'a> {
    pub orientation: ToolbarOrientation,
    /// Effective pixel scale for toolbar UI: monitor scale × appearance.ui_scale.
    pub scale: f32,
    pub icon_scale: f32,
    pub radius: f32,
    pub tool: ToolKind,
    pub color: [u8; 3],
    pub size: f32,
    /// Backdrop strength 0..1, controlled by the second toolbar slider.
    pub backdrop_intensity: f32,
    pub fill_enabled: bool,
    pub grid_enabled: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub recent_colors: &'a [String],
    pub last_draw: FreehandKind,
    pub last_shape: ShapeKind,
    pub last_extra: ToolKind,
    pub flyout: Option<FlyoutKind>,
    pub placement: FlyoutPlacement,
    // ---- 1.2.0 quick-actions state ----
    pub font_size: f32,
    pub font_bold: bool,
    pub text_align: TextAlign,
    pub pen_pressure: bool,
    pub auto_shape: bool,
    pub snap_to_grid: bool,
    /// Show the Quick actions button (Appearance setting).
    pub show_actions: bool,
    /// Show A− / A+ font controls directly on the horizontal toolbar.
    pub show_font_controls: bool,
}

const SLIDER_MIN: f32 = 0.5;
const SLIDER_MAX: f32 = 64.0;
pub const FONT_MIN: f32 = 8.0;
pub const FONT_MAX: f32 = 300.0;

pub fn slider_to_size(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    SLIDER_MIN + t * t * (SLIDER_MAX - SLIDER_MIN)
}

pub fn size_to_slider(size: f32) -> f32 {
    (((size.clamp(SLIDER_MIN, SLIDER_MAX) - SLIDER_MIN) / (SLIDER_MAX - SLIDER_MIN)).max(0.0))
        .sqrt()
}

/// Font slider uses a quadratic curve so small text sizes get the fine control
/// while large display sizes are still reachable.
pub fn slider_to_font(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    (FONT_MIN + t * t * (FONT_MAX - FONT_MIN)).round()
}

pub fn font_to_slider(size: f32) -> f32 {
    (((size.clamp(FONT_MIN, FONT_MAX) - FONT_MIN) / (FONT_MAX - FONT_MIN)).max(0.0)).sqrt()
}

/// Decide where a flyout fits relative to the panel inside the work area.
pub fn preferred_placement(
    orientation: ToolbarOrientation,
    panel_origin: Point,
    panel_size: (f32, f32),
    flyout_logical: (f32, f32),
    scale: f32,
    work: Rect,
) -> FlyoutPlacement {
    let gap = 6.0 * scale;
    let fw = flyout_logical.0 * scale;
    let fh = flyout_logical.1 * scale;
    match orientation {
        ToolbarOrientation::Horizontal => {
            let below = work.bottom() - (panel_origin.y + panel_size.1 + gap);
            let above = panel_origin.y - gap - work.y;
            if below >= fh {
                FlyoutPlacement::Below
            } else if above >= fh {
                FlyoutPlacement::Above
            } else if below >= above {
                FlyoutPlacement::Below
            } else {
                FlyoutPlacement::Above
            }
        }
        ToolbarOrientation::Vertical => {
            let right = work.right() - (panel_origin.x + panel_size.0 + gap);
            let left = panel_origin.x - gap - work.x;
            if right >= fw {
                FlyoutPlacement::Right
            } else if left >= fw {
                FlyoutPlacement::Left
            } else if right >= left {
                FlyoutPlacement::Right
            } else {
                FlyoutPlacement::Left
            }
        }
    }
}

fn group_icon_draw(kind: FreehandKind) -> ToolKind {
    ToolKind::from_freehand(kind)
}

fn shape_tool(kind: ShapeKind) -> ToolKind {
    match kind {
        ShapeKind::Line => ToolKind::Line,
        ShapeKind::Arrow => ToolKind::Arrow,
        ShapeKind::DoubleArrow => ToolKind::DoubleArrow,
        ShapeKind::Rectangle => ToolKind::Rectangle,
        ShapeKind::RoundedRectangle => ToolKind::RoundedRectangle,
        ShapeKind::Circle => ToolKind::Circle,
        ShapeKind::Ellipse => ToolKind::Ellipse,
        ShapeKind::Triangle => ToolKind::Triangle,
        ShapeKind::Polygon => ToolKind::Polygon,
        ShapeKind::Freeform => ToolKind::Freeform,
        // The extended shape set is inserted from the shape gallery; for
        // toolbar purposes it reuses the polygon glyph.
        _ => ToolKind::Polygon,
    }
}

fn tool_hit(tool: ToolKind) -> ToolbarHit {
    ToolbarHit::FlyoutTool(tool)
}

/// Build the complete geometry for the toolbar window.
pub fn layout(input: &LayoutInput) -> ToolbarLayout {
    let s = input.scale.clamp(0.6, 2.2);
    let _m = MARGIN * s;
    let (panel_lw, panel_lh) = match input.orientation {
        ToolbarOrientation::Horizontal => (660.0, 94.0),
        ToolbarOrientation::Vertical => (92.0, 478.0),
    };
    let flyout_size_logical = input.flyout.map(|f| f.logical_size());
    let gap = 6.0;
    let (panel_org, flyout_org) = match (&flyout_size_logical, input.placement) {
        (None, _) => ((0.0, 0.0), None),
        (Some((_fw, _fh)), FlyoutPlacement::Below) => ((0.0, 0.0), Some((4.0, panel_lh + gap))),
        (Some((_fw, fh)), FlyoutPlacement::Above) => ((0.0, fh + gap), Some((4.0, 0.0))),
        (Some((_fw, _fh)), FlyoutPlacement::Right) => ((0.0, 0.0), Some((panel_lw + gap, 0.0))),
        (Some((fw, _)), FlyoutPlacement::Left) => ((fw + gap, 0.0), Some((0.0, 0.0))),
    };
    let mut content_w = panel_lw;
    let mut content_h = panel_lh;
    if let (Some((fw, fh)), Some((fx, fy))) = (flyout_size_logical, flyout_org) {
        content_w = content_w.max(fx + fw);
        content_h = content_h.max(fy + fh);
    }
    let logical_w = content_w + MARGIN * 2.0;
    let logical_h = content_h + MARGIN * 2.0;
    let window_size = (
        ((logical_w * s).ceil()) as u32,
        ((logical_h * s).ceil()) as u32,
    );

    // Convert logical (content space, before margin/scale) to window pixels.
    let to_px = |x: f32, y: f32, w: f32, h: f32| -> Rect {
        Rect::from_xywh((x + MARGIN) * s, (y + MARGIN) * s, w * s, h * s)
    };
    let panel = to_px(panel_org.0, panel_org.1, panel_lw, panel_lh);
    let mut items: Vec<ToolbarItem> = Vec::new();
    let slider: Option<SliderGeom>;
    let backdrop_slider: Option<SliderGeom>;
    let mut font_slider: Option<SliderGeom> = None;
    let icon_size = 21.0 * input.icon_scale * s;
    let radius = input.radius.clamp(0.0, 24.0) * s;

    let push_button = |items: &mut Vec<ToolbarItem>,
                       cx_org: (f32, f32),
                       x: f32,
                       y: f32,
                       w: f32,
                       h: f32,
                       hit: ToolbarHit,
                       icon: Icon,
                       label: &str,
                       active: bool,
                       enabled: bool,
                       chevron: bool| {
        items.push(ToolbarItem {
            hit,
            rect: to_px(cx_org.0 + x, cx_org.1 + y, w, h),
            icon: Some(icon),
            color: None,
            label: label.to_string(),
            active,
            enabled,
            visual: ItemVisual::Button,
            has_chevron: chevron,
            dot_radius: 0.0,
        });
    };

    let draw_group_tool = group_icon_draw(input.last_draw);
    let shapes_group_tool = shape_tool(input.last_shape);
    let draw_group_icon = tool_icon(draw_group_tool);
    let shapes_group_icon = tool_icon(shapes_group_tool);
    let extra_group_icon = tool_icon(input.last_extra);

    match input.orientation {
        ToolbarOrientation::Horizontal => {
            let (px, py) = panel_org;
            let pad = 8.0;
            // Row 1: tools.
            let row1_y = py + pad;
            let mut x = px + pad;
            // Grip
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                row1_y,
                18.0,
                36.0,
                ToolbarHit::Grip,
                Icon::Grip,
                "Drag to move",
                false,
                true,
                false,
            );
            x += 18.0 + 6.0;
            let tool_y = row1_y + 2.0;
            let bsize = 36.0;
            // Select (single)
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::Select,
                Icon::Select,
                "Select",
                input.tool == ToolKind::Select,
                true,
                false,
            );
            x += bsize + 2.0;
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::DrawGroup,
                draw_group_icon,
                "Freehand tools",
                input.tool.is_freehand(),
                true,
                true,
            );
            x += bsize + 2.0;
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::ShapesGroup,
                shapes_group_icon,
                "Shapes",
                input.tool.is_shape(),
                true,
                true,
            );
            x += bsize + 2.0;
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::Eraser,
                Icon::Eraser,
                "Eraser",
                input.tool == ToolKind::Eraser,
                true,
                false,
            );
            x += bsize + 8.0;
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::Text,
                Icon::Text,
                "Text",
                input.tool == ToolKind::Text,
                true,
                false,
            );
            x += bsize + 2.0;
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::Sticky,
                Icon::StickyNote,
                "Sticky note",
                input.tool == ToolKind::StickyNote,
                true,
                false,
            );
            x += bsize + 2.0;
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::Marker,
                Icon::NumberedMarker,
                "Numbered marker",
                input.tool == ToolKind::NumberedMarker,
                true,
                false,
            );
            x += bsize + 2.0;
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::Laser,
                Icon::Laser,
                "Laser pointer",
                input.tool == ToolKind::Laser,
                true,
                false,
            );
            x += bsize + 2.0;
            let extra_active = matches!(
                input.tool,
                ToolKind::Spotlight
                    | ToolKind::Ruler
                    | ToolKind::ColorPicker
                    | ToolKind::Screenshot
            );
            push_button(
                &mut items,
                (0.0, 0.0),
                x,
                tool_y,
                bsize,
                bsize,
                ToolbarHit::ExtraGroup,
                extra_group_icon,
                "More tools",
                extra_active,
                true,
                true,
            );
            // 1.2.0: Quick actions flyout button (configurable in Appearance).
            let mut left_end = x + bsize;
            if input.show_actions {
                let ax = left_end + 2.0;
                push_button(
                    &mut items,
                    (0.0, 0.0),
                    ax,
                    tool_y,
                    bsize,
                    bsize,
                    ToolbarHit::ActionsGroup,
                    Icon::QuickActions,
                    "Quick actions",
                    input.flyout == Some(FlyoutKind::Actions),
                    true,
                    true,
                );
                left_end = ax + bsize;
            }

            // Row 1 right utilities (right-aligned inside the panel).
            let usize_ = 32.0;
            let right_start = px + panel_lw - pad - (6.0 * usize_ + 5.0 * 2.0);
            let uy = row1_y + 4.0;
            let mut ux = right_start;
            debug_assert!(ux >= left_end + 8.0);
            let util = [
                (
                    ToolbarHit::Grid,
                    Icon::Grid,
                    "Toggle grid",
                    input.grid_enabled,
                    true,
                ),
                (ToolbarHit::Undo, Icon::Undo, "Undo", false, input.can_undo),
                (ToolbarHit::Redo, Icon::Redo, "Redo", false, input.can_redo),
                (ToolbarHit::Clear, Icon::Trash, "Clear canvas", false, true),
                (
                    ToolbarHit::Export,
                    Icon::Export,
                    "Quick export",
                    false,
                    true,
                ),
                (ToolbarHit::Hide, Icon::Hide, "Hide toolbar", false, true),
            ];
            for (hit, icon, label, active, enabled) in util {
                push_button(
                    &mut items,
                    (0.0, 0.0),
                    ux,
                    uy,
                    usize_,
                    usize_,
                    hit,
                    icon,
                    label,
                    active,
                    enabled,
                    false,
                );
                ux += usize_ + 2.0;
            }

            // Row 2: colour, recents, thickness slider, fill.
            let row2_y = py + pad + 42.0;
            let row2_h = 30.0;
            let mut x2 = px + pad;
            let swatch_w = 34.0;
            items.push(ToolbarItem {
                hit: ToolbarHit::ColorSwatch,
                rect: to_px(x2, row2_y, swatch_w, row2_h),
                icon: None,
                color: Some(input.color),
                label: "Colour palette".into(),
                active: input.flyout == Some(FlyoutKind::Palette),
                enabled: true,
                visual: ItemVisual::Button,
                has_chevron: true,
                dot_radius: 9.0,
            });
            x2 += swatch_w + 4.0;
            let recent_count = input.recent_colors.len().min(4);
            for (i, raw_color) in input.recent_colors.iter().take(recent_count).enumerate() {
                if let Some(rgb) = parse_hex_color(raw_color) {
                    items.push(ToolbarItem {
                        hit: ToolbarHit::RecentColor(i),
                        rect: to_px(x2, row2_y + 3.0, 24.0, 24.0),
                        icon: None,
                        color: Some(rgb),
                        label: format!("Recent colour {}", input.recent_colors[i]),
                        active: false,
                        enabled: true,
                        visual: ItemVisual::Dot,
                        has_chevron: false,
                        dot_radius: 7.5,
                    });
                }
                x2 += 24.0;
            }
            x2 += 8.0;
            let track_w = 132.0;
            let track_x = x2 + 2.0;
            let track_y = row2_y + row2_h * 0.5 - 2.5;
            let t = size_to_slider(input.size);
            let track_rect = to_px(track_x, track_y, track_w, 5.0);
            let thumb = Point::new(
                (track_x + t * track_w + MARGIN) * s,
                (row2_y + row2_h * 0.5 + MARGIN) * s,
            );
            let value_pos = Point::new(
                (track_x + track_w + 10.0 + MARGIN) * s,
                (row2_y + 8.5 + MARGIN) * s,
            );
            slider = Some(SliderGeom {
                track: track_rect,
                thumb,
                value_text_pos: value_pos,
                min: SLIDER_MIN,
                max: SLIDER_MAX,
            });
            // A generous invisible hit zone around the slider.
            items.push(ToolbarItem {
                hit: ToolbarHit::SizeSlider,
                rect: to_px(x2, row2_y + 1.0, 190.0, row2_h - 2.0),
                icon: None,
                color: None,
                label: "Thickness — drag to change".into(),
                active: false,
                enabled: true,
                visual: ItemVisual::Button,
                has_chevron: false,
                dot_radius: 0.0,
            });
            x2 += 190.0 + 6.0;
            push_button(
                &mut items,
                (0.0, 0.0),
                x2,
                row2_y + 1.0,
                34.0,
                28.0,
                ToolbarHit::Fill,
                Icon::Fill,
                "Fill shapes",
                input.fill_enabled,
                true,
                false,
            );
            // Backdrop strength/whiteness slider (live).
            x2 += 34.0 + 10.0;
            let b = input.backdrop_intensity.clamp(0.0, 1.0);
            let btrack_w = 96.0;
            let btrack_x = x2 + 2.0;
            let btrack_y = row2_y + row2_h * 0.5 - 2.5;
            let btrack_rect = to_px(btrack_x, btrack_y, btrack_w, 5.0);
            let bthumb = Point::new(
                (btrack_x + b * btrack_w + MARGIN) * s,
                (row2_y + row2_h * 0.5 + MARGIN) * s,
            );
            let bvalue_pos = Point::new(
                (btrack_x + btrack_w + 10.0 + MARGIN) * s,
                (row2_y + 8.5 + MARGIN) * s,
            );
            backdrop_slider = Some(SliderGeom {
                track: btrack_rect,
                thumb: bthumb,
                value_text_pos: bvalue_pos,
                min: 0.0,
                max: 1.0,
            });
            items.push(ToolbarItem {
                hit: ToolbarHit::BackdropSlider,
                rect: to_px(x2, row2_y + 1.0, 150.0, row2_h - 2.0),
                icon: None,
                color: None,
                label: "Backdrop strength".into(),
                active: false,
                enabled: true,
                visual: ItemVisual::Button,
                has_chevron: false,
                dot_radius: 0.0,
            });
            // 1.2.0: A− / A+ text-size controls directly on the toolbar.
            if input.show_font_controls {
                let fw = 28.0;
                let fy = row2_y + 1.0;
                let start = px + panel_lw - pad - (fw * 2.0 + 2.0);
                push_button(
                    &mut items,
                    (0.0, 0.0),
                    start,
                    fy,
                    fw,
                    fw,
                    ToolbarHit::Quick(QuickAction::FontDown),
                    Icon::FontDown,
                    "Smaller text",
                    false,
                    true,
                    false,
                );
                push_button(
                    &mut items,
                    (0.0, 0.0),
                    start + fw + 2.0,
                    fy,
                    fw,
                    fw,
                    ToolbarHit::Quick(QuickAction::FontUp),
                    Icon::FontUp,
                    "Larger text",
                    false,
                    true,
                    false,
                );
            }
        }
        ToolbarOrientation::Vertical => {
            let (px, py) = panel_org;
            let pad = 6.0;
            let bsize = 36.0;
            let gap = 4.0;
            let col_w = bsize * 2.0 + gap;
            let x0 = px + (panel_lw - col_w) * 0.5;
            let x1 = x0 + bsize + gap;
            let grip_y = py + pad;
            // Grip strip across the top.
            push_button(
                &mut items,
                (0.0, 0.0),
                x0,
                grip_y,
                col_w,
                14.0,
                ToolbarHit::Grip,
                Icon::Grip,
                "Drag to move",
                false,
                true,
                false,
            );
            let extra_active = matches!(
                input.tool,
                ToolKind::Spotlight
                    | ToolKind::Ruler
                    | ToolKind::ColorPicker
                    | ToolKind::Screenshot
            );
            let mut cells: Vec<(f32, ToolbarHit, Icon, &str, bool, bool, bool)> = vec![
                (
                    x0,
                    ToolbarHit::Select,
                    Icon::Select,
                    "Select",
                    input.tool == ToolKind::Select,
                    true,
                    false,
                ),
                (
                    x1,
                    ToolbarHit::DrawGroup,
                    draw_group_icon,
                    "Freehand tools",
                    input.tool.is_freehand(),
                    true,
                    true,
                ),
                (
                    x0,
                    ToolbarHit::ShapesGroup,
                    shapes_group_icon,
                    "Shapes",
                    input.tool.is_shape(),
                    true,
                    true,
                ),
                (
                    x1,
                    ToolbarHit::Eraser,
                    Icon::Eraser,
                    "Eraser",
                    input.tool == ToolKind::Eraser,
                    true,
                    false,
                ),
                (
                    x0,
                    ToolbarHit::Text,
                    Icon::Text,
                    "Text",
                    input.tool == ToolKind::Text,
                    true,
                    false,
                ),
                (
                    x1,
                    ToolbarHit::Sticky,
                    Icon::StickyNote,
                    "Sticky note",
                    input.tool == ToolKind::StickyNote,
                    true,
                    false,
                ),
                (
                    x0,
                    ToolbarHit::Marker,
                    Icon::NumberedMarker,
                    "Numbered marker",
                    input.tool == ToolKind::NumberedMarker,
                    true,
                    false,
                ),
                (
                    x1,
                    ToolbarHit::Laser,
                    Icon::Laser,
                    "Laser pointer",
                    input.tool == ToolKind::Laser,
                    true,
                    false,
                ),
                (
                    x0,
                    ToolbarHit::ExtraGroup,
                    extra_group_icon,
                    "More tools",
                    extra_active,
                    true,
                    true,
                ),
                (
                    x1,
                    ToolbarHit::Grid,
                    Icon::Grid,
                    "Toggle grid",
                    input.grid_enabled,
                    true,
                    false,
                ),
                (
                    x0,
                    ToolbarHit::Undo,
                    Icon::Undo,
                    "Undo",
                    false,
                    input.can_undo,
                    false,
                ),
                (
                    x1,
                    ToolbarHit::Redo,
                    Icon::Redo,
                    "Redo",
                    false,
                    input.can_redo,
                    false,
                ),
                (
                    x0,
                    ToolbarHit::Clear,
                    Icon::Trash,
                    "Clear canvas",
                    false,
                    true,
                    false,
                ),
                (
                    x1,
                    ToolbarHit::Export,
                    Icon::Export,
                    "Quick export",
                    false,
                    true,
                    false,
                ),
                (
                    x0,
                    ToolbarHit::Fill,
                    Icon::Fill,
                    "Fill shapes",
                    input.fill_enabled,
                    true,
                    false,
                ),
                (
                    x1,
                    ToolbarHit::Hide,
                    Icon::Hide,
                    "Hide toolbar",
                    false,
                    true,
                    false,
                ),
            ];
            if input.show_actions {
                cells.push((
                    x0,
                    ToolbarHit::ActionsGroup,
                    Icon::QuickActions,
                    "Quick actions",
                    input.flyout == Some(FlyoutKind::Actions),
                    true,
                    true,
                ));
            }
            let mut row = 0usize;
            for chunk in cells.chunks(2) {
                let row_y = py + pad + 14.0 + 4.0 + row as f32 * (bsize + gap);
                for (cx, hit, icon, label, active, enabled, chevron) in chunk {
                    push_button(
                        &mut items,
                        (0.0, 0.0),
                        *cx,
                        row_y,
                        bsize,
                        bsize,
                        hit.clone(),
                        *icon,
                        label,
                        *active,
                        *enabled,
                        *chevron,
                    );
                }
                row += 1;
            }
            let mut y = py + pad + 14.0 + 4.0 + row as f32 * (bsize + gap) - gap + 6.0;
            // Colour swatch (full width).
            let sw_w = col_w;
            items.push(ToolbarItem {
                hit: ToolbarHit::ColorSwatch,
                rect: to_px(x0, y, sw_w, 30.0),
                icon: None,
                color: Some(input.color),
                label: "Colour palette".into(),
                active: input.flyout == Some(FlyoutKind::Palette),
                enabled: true,
                visual: ItemVisual::Button,
                has_chevron: true,
                dot_radius: 9.0,
            });
            y += 30.0 + 8.0;
            // Thickness slider (full width, track + value side by side).
            let track_w = 46.0;
            let track_x = x0 + 1.0;
            let track_y = y + 7.0;
            let t = size_to_slider(input.size);
            let track_rect = to_px(track_x, track_y, track_w, 5.0);
            let thumb = Point::new(
                (track_x + t * track_w + MARGIN) * s,
                (track_y + 2.5 + MARGIN) * s,
            );
            let value_pos = Point::new(
                (track_x + track_w + 6.0 + MARGIN) * s,
                (y + 0.5 + MARGIN) * s,
            );
            slider = Some(SliderGeom {
                track: track_rect,
                thumb,
                value_text_pos: value_pos,
                min: SLIDER_MIN,
                max: SLIDER_MAX,
            });
            items.push(ToolbarItem {
                hit: ToolbarHit::SizeSlider,
                rect: to_px(x0, y - 2.0, col_w - 8.0, 20.0),
                icon: None,
                color: None,
                label: "Thickness — drag to change".into(),
                active: false,
                enabled: true,
                visual: ItemVisual::Button,
                has_chevron: false,
                dot_radius: 0.0,
            });
            // Backdrop strength/whiteness slider (live).
            y += 30.0;
            let btrack_w = 46.0;
            let btrack_x = x0 + 1.0;
            let btrack_y = y + 7.0;
            let b = input.backdrop_intensity.clamp(0.0, 1.0);
            let btrack_rect = to_px(btrack_x, btrack_y, btrack_w, 5.0);
            let bthumb = Point::new(
                (btrack_x + b * btrack_w + MARGIN) * s,
                (btrack_y + 2.5 + MARGIN) * s,
            );
            let bvalue_pos = Point::new(
                (btrack_x + btrack_w + 6.0 + MARGIN) * s,
                (y + 0.5 + MARGIN) * s,
            );
            backdrop_slider = Some(SliderGeom {
                track: btrack_rect,
                thumb: bthumb,
                value_text_pos: bvalue_pos,
                min: 0.0,
                max: 1.0,
            });
            items.push(ToolbarItem {
                hit: ToolbarHit::BackdropSlider,
                rect: to_px(x0, y - 2.0, col_w - 8.0, 20.0),
                icon: None,
                color: None,
                label: "Backdrop strength".into(),
                active: false,
                enabled: true,
                visual: ItemVisual::Button,
                has_chevron: false,
                dot_radius: 0.0,
            });
        }
    }

    // Flyout contents.
    let flyout = match (input.flyout, flyout_org) {
        (Some(kind), Some((fx, fy))) => {
            let (fw, fh) = flyout_size_logical.unwrap_or((200.0, 60.0));
            let panel_rect = to_px(fx, fy, fw, fh);
            match kind {
                FlyoutKind::Draw => {
                    let tools: [(ToolKind, &str); 5] = [
                        (ToolKind::Pen, "Pen"),
                        (ToolKind::Pencil, "Pencil"),
                        (ToolKind::Brush, "Brush"),
                        (ToolKind::Highlighter, "Highlighter"),
                        (ToolKind::Marker, "Marker"),
                    ];
                    for (i, (tool, label)) in tools.iter().enumerate() {
                        let x = fx + 8.0 + i as f32 * 42.0;
                        let y = fy + 8.0;
                        push_button(
                            &mut items,
                            (0.0, 0.0),
                            x,
                            y,
                            40.0,
                            40.0,
                            tool_hit(*tool),
                            tool_icon(*tool),
                            label,
                            input.tool == *tool,
                            true,
                            false,
                        );
                    }
                }
                FlyoutKind::Shapes => {
                    let tools: [(ToolKind, &str); 10] = [
                        (ToolKind::Line, "Line"),
                        (ToolKind::Arrow, "Arrow"),
                        (ToolKind::DoubleArrow, "Double arrow"),
                        (ToolKind::Rectangle, "Rectangle"),
                        (ToolKind::RoundedRectangle, "Rounded rectangle"),
                        (ToolKind::Circle, "Circle"),
                        (ToolKind::Ellipse, "Ellipse"),
                        (ToolKind::Triangle, "Triangle"),
                        (ToolKind::Polygon, "Polygon"),
                        (ToolKind::Freeform, "Freeform shape"),
                    ];
                    for (i, (tool, label)) in tools.iter().enumerate() {
                        let col = i % 5;
                        let row = i / 5;
                        let x = fx + 8.0 + col as f32 * 42.0;
                        let y = fy + 8.0 + row as f32 * 42.0;
                        push_button(
                            &mut items,
                            (0.0, 0.0),
                            x,
                            y,
                            40.0,
                            40.0,
                            tool_hit(*tool),
                            tool_icon(*tool),
                            label,
                            input.tool == *tool,
                            true,
                            false,
                        );
                    }
                }
                FlyoutKind::Extra => {
                    let tools: [(ToolKind, &str); 4] = [
                        (ToolKind::Spotlight, "Spotlight"),
                        (ToolKind::Ruler, "Ruler & measure"),
                        (ToolKind::ColorPicker, "Colour picker"),
                        (ToolKind::Screenshot, "Screenshot region"),
                    ];
                    for (i, (tool, label)) in tools.iter().enumerate() {
                        let x = fx + 8.0 + i as f32 * 42.0;
                        let y = fy + 8.0;
                        push_button(
                            &mut items,
                            (0.0, 0.0),
                            x,
                            y,
                            40.0,
                            40.0,
                            tool_hit(*tool),
                            tool_icon(*tool),
                            label,
                            input.tool == *tool,
                            true,
                            false,
                        );
                    }
                }
                FlyoutKind::Palette => {
                    // Recent row (up to 6) then two curated rows of 6.
                    let recents: Vec<&String> = input.recent_colors.iter().take(6).collect();
                    for (i, hex) in recents.iter().enumerate() {
                        if let Some(rgb) = parse_hex_color(hex) {
                            let cx = fx + 10.0 + 13.0 + i as f32 * 30.0;
                            let cy = fy + 10.0 + 11.0;
                            items.push(ToolbarItem {
                                hit: ToolbarHit::PaletteColor((*hex).clone()),
                                rect: rect_centered((cx + MARGIN) * s, (cy + MARGIN) * s, 13.0 * s),
                                icon: None,
                                color: Some(rgb),
                                label: format!("Recent {}", hex.to_uppercase()),
                                active: input.color == rgb,
                                enabled: true,
                                visual: ItemVisual::Dot,
                                has_chevron: false,
                                dot_radius: 10.0,
                            });
                        }
                    }
                    for (i, hex) in PALETTE.iter().enumerate() {
                        let col = i % 6;
                        let row = i / 6;
                        let cx = fx + 10.0 + 13.0 + col as f32 * 30.0;
                        let cy = fy + 10.0 + 26.0 + 8.0 + row as f32 * 30.0 + 11.0;
                        let rgb = parse_hex_color(hex).unwrap_or([0, 0, 0]);
                        items.push(ToolbarItem {
                            hit: ToolbarHit::PaletteColor((*hex).to_string()),
                            rect: rect_centered((cx + MARGIN) * s, (cy + MARGIN) * s, 13.0 * s),
                            icon: None,
                            color: Some(rgb),
                            label: format!("Colour {}", hex.to_uppercase()),
                            active: input.color == rgb,
                            enabled: true,
                            visual: ItemVisual::Dot,
                            has_chevron: false,
                            dot_radius: 11.0,
                        });
                    }
                }
                FlyoutKind::Actions => {
                    // 1.2.0 quick actions: font-size slider + A−/A+ (handled by
                    // the FontSizeSlider geometry below and two buttons) and a
                    // 6×4 grid of one-click text, helper, selection and view actions.
                    let track_w = 132.0;
                    let track_x = fx + 14.0;
                    let track_y = fy + 22.0;
                    let t = font_to_slider(input.font_size);
                    let track_rect = to_px(track_x, track_y, track_w, 5.0);
                    let thumb = Point::new(
                        (track_x + t * track_w + MARGIN) * s,
                        (track_y + 2.5 + MARGIN) * s,
                    );
                    let value_pos = Point::new(
                        (track_x + track_w + 8.0 + MARGIN) * s,
                        (fy + 20.0 + MARGIN) * s,
                    );
                    font_slider = Some(SliderGeom {
                        track: track_rect,
                        thumb,
                        value_text_pos: value_pos,
                        min: FONT_MIN,
                        max: FONT_MAX,
                    });
                    items.push(ToolbarItem {
                        hit: ToolbarHit::FontSizeSlider,
                        rect: to_px(fx + 10.0, fy + 7.0, 190.0, 36.0),
                        icon: None,
                        color: None,
                        label: "Font size — drag to change".into(),
                        active: false,
                        enabled: true,
                        visual: ItemVisual::Button,
                        has_chevron: false,
                        dot_radius: 0.0,
                    });
                    push_button(
                        &mut items,
                        (0.0, 0.0),
                        fx + 222.0,
                        fy + 8.0,
                        34.0,
                        32.0,
                        ToolbarHit::Quick(QuickAction::FontDown),
                        Icon::FontDown,
                        "Smaller text",
                        false,
                        true,
                        false,
                    );
                    push_button(
                        &mut items,
                        (0.0, 0.0),
                        fx + 260.0,
                        fy + 8.0,
                        34.0,
                        32.0,
                        ToolbarHit::Quick(QuickAction::FontUp),
                        Icon::FontUp,
                        "Larger text",
                        false,
                        true,
                        false,
                    );
                    for (i, (action, icon, label)) in QUICK_ACTION_GRID.iter().enumerate() {
                        let col = i % 6;
                        let row = i / 6;
                        let x = fx + 22.0 + col as f32 * 48.0;
                        let y = fy + 52.0 + row as f32 * 48.0;
                        let active = match action {
                            QuickAction::Bold => input.font_bold,
                            QuickAction::AlignLeft => input.text_align == TextAlign::Left,
                            QuickAction::AlignCenter => input.text_align == TextAlign::Center,
                            QuickAction::AlignRight => input.text_align == TextAlign::Right,
                            QuickAction::PenPressure => input.pen_pressure,
                            QuickAction::AutoShape => input.auto_shape,
                            QuickAction::SnapGrid => input.snap_to_grid,
                            _ => false,
                        };
                        push_button(
                            &mut items,
                            (0.0, 0.0),
                            x,
                            y,
                            42.0,
                            42.0,
                            ToolbarHit::Quick(*action),
                            *icon,
                            label,
                            active,
                            true,
                            false,
                        );
                    }
                }
            }
            Some((kind, panel_rect))
        }
        _ => None,
    };

    ToolbarLayout {
        scale: s,
        window_size,
        panel,
        flyout,
        items,
        slider,
        backdrop_slider,
        font_slider,
        panel_offset: Point::new(panel.x, panel.y),
        inner_radius: radius,
        icon_size,
    }
}

fn rect_centered(cx: f32, cy: f32, half: f32) -> Rect {
    Rect::from_xywh(cx - half, cy - half, half * 2.0, half * 2.0)
}

/// Hit-test a toolbar-window-local point. Flyout items and buttons are stored
/// after the flyout background, so the background only matches padding.
pub fn hit_test(layout: &ToolbarLayout, p: Point) -> Option<ToolbarHit> {
    // Sliders get priority so their thumbs can be grabbed reliably.
    if let Some(s) = &layout.slider {
        if p.distance(s.thumb) <= 11.0 * layout.scale
            || s.track.inflate(7.0 * layout.scale).contains(p)
        {
            return Some(ToolbarHit::SizeSlider);
        }
    }
    if let Some(s) = &layout.backdrop_slider {
        if p.distance(s.thumb) <= 11.0 * layout.scale
            || s.track.inflate(7.0 * layout.scale).contains(p)
        {
            return Some(ToolbarHit::BackdropSlider);
        }
    }
    for item in layout.items.iter().rev() {
        if item.rect.contains(p) {
            return Some(item.hit.clone());
        }
    }
    // Empty panel / flyout padding counts as dragging background so clicks in
    // the padding are swallowed by the toolbar window instead of leaking.
    if let Some((_, rect)) = &layout.flyout {
        if rect.contains(p) {
            return Some(ToolbarHit::PanelBackground);
        }
    }
    if layout.panel.contains(p) {
        return Some(ToolbarHit::PanelBackground);
    }
    None
}

pub fn item_label(layout: &ToolbarLayout, hit: &ToolbarHit) -> Option<String> {
    if matches!(hit, ToolbarHit::SizeSlider | ToolbarHit::PanelBackground) {
        return None;
    }
    layout
        .items
        .iter()
        .find(|i| &i.hit == hit && !i.label.is_empty())
        .map(|i| i.label.clone())
}

/// Tooltip text for a hovered target (sliders format the current thickness).
pub fn tooltip_for(layout: &ToolbarLayout, hit: &ToolbarHit, current_size: f32) -> Option<String> {
    match hit {
        ToolbarHit::SizeSlider => Some(format!("Thickness · {:.1} px", current_size)),
        ToolbarHit::PanelBackground => None,
        other => item_label(layout, other),
    }
}

/// Convert a window-local point on the slider hit zone into a size value.
pub fn slider_value_at(layout: &ToolbarLayout, p: Point) -> Option<f32> {
    let s = layout.slider.as_ref()?;
    let track = s.track;
    let t = ((p.x - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
    Some(slider_to_size(t))
}

/// Convert a window-local point on the backdrop slider into a 0..1 value.
pub fn backdrop_value_at(layout: &ToolbarLayout, p: Point) -> Option<f32> {
    let s = layout.backdrop_slider.as_ref()?;
    let track = s.track;
    Some(((p.x - track.x) / track.w.max(1.0)).clamp(0.0, 1.0))
}

/// Convert a window-local point on the font-size slider into a size (8–300 px).
pub fn font_slider_value_at(layout: &ToolbarLayout, p: Point) -> Option<f32> {
    let s = layout.font_slider.as_ref()?;
    let track = s.track;
    let t = ((p.x - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
    Some(slider_to_font(t))
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

pub struct ToolbarStyle {
    pub dark: bool,
    pub accent: [u8; 3],
    pub opacity: f32,
    pub radius: f32,
    pub hovered: Option<ToolbarHit>,
    pub pressed: Option<ToolbarHit>,
    pub tooltip: Option<String>,
    pub tooltip_anchor: Option<Point>,
    pub now_ms: f64,
    pub pressed_flash: Option<(ToolbarHit, f64)>,
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t) as u8,
    ]
}

pub fn render_toolbar(
    pixmap: &mut Pixmap,
    layout: &ToolbarLayout,
    fonts: &FontStore,
    current_size: f32,
    current_font_size: f32,
    style: &ToolbarStyle,
) {
    if pixmap.width() != layout.window_size.0 || pixmap.height() != layout.window_size.1 {
        return;
    }
    pixmap.data_mut().fill(0);
    let s = layout.scale;
    let dark = style.dark;
    let opacity = style.opacity.clamp(0.55, 1.0);
    let (
        panel_rgb,
        panel_alpha,
        border_rgb,
        border_alpha,
        text_rgb,
        hover_rgb,
        flyout_rgb,
        flyout_alpha,
    ) = if dark {
        (
            [29, 29, 33],
            0.92 * opacity,
            [255, 255, 255],
            0.10,
            [245, 245, 247],
            [255, 255, 255],
            [38, 38, 43],
            0.97 * opacity,
        )
    } else {
        (
            [250, 250, 252],
            0.95 * opacity,
            [0, 0, 0],
            0.09,
            [28, 28, 30],
            [0, 0, 0],
            [255, 255, 255],
            0.98 * opacity,
        )
    };
    let accent = if dark {
        mix(style.accent, [255, 255, 255], 0.18)
    } else {
        style.accent
    };
    let radius = layout.inner_radius.clamp(8.0 * s, 24.0 * s);

    // Soft layered shadow beneath the panel.
    let shadow_base = [0, 0, 0];
    for (inflate, dy, alpha) in [(2.0, 3.0, 0.10), (6.0, 7.0, 0.06), (11.0, 12.0, 0.03)] {
        let r = layout.panel.inflate(inflate * s).translate(0.0, dy * s);
        fill_round_rect_px(
            pixmap,
            r.x,
            r.y,
            r.w,
            r.h,
            radius + inflate * s,
            &solid_paint(shadow_base, alpha * opacity),
        );
    }
    // Panel body.
    fill_round_rect_px(
        pixmap,
        layout.panel.x,
        layout.panel.y,
        layout.panel.w,
        layout.panel.h,
        radius,
        &solid_paint(panel_rgb, panel_alpha),
    );
    stroke_round_rect_px(
        pixmap,
        layout.panel.x + 0.5,
        layout.panel.y + 0.5,
        layout.panel.w - 1.0,
        layout.panel.h - 1.0,
        (radius - 0.5).max(0.0),
        1.0,
        &solid_paint(border_rgb, border_alpha),
    );

    // Flyout panel (behind flyout items).
    if let Some((_, rect)) = &layout.flyout {
        for (inflate, dy, alpha) in [(2.0, 3.0, 0.12), (6.0, 8.0, 0.06)].iter() {
            let r = rect.inflate(inflate * s).translate(0.0, dy * s);
            fill_round_rect_px(
                pixmap,
                r.x,
                r.y,
                r.w,
                r.h,
                radius * 0.85 + inflate * s,
                &solid_paint([0, 0, 0], alpha * opacity),
            );
        }
        let fr = (radius * 0.85).max(8.0 * s);
        fill_round_rect_px(
            pixmap,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            fr,
            &solid_paint(flyout_rgb, flyout_alpha),
        );
        stroke_round_rect_px(
            pixmap,
            rect.x + 0.5,
            rect.y + 0.5,
            rect.w - 1.0,
            rect.h - 1.0,
            (fr - 0.5).max(0.0),
            1.0,
            &solid_paint(border_rgb, border_alpha),
        );
    }

    // Items (skip the generic background pills for dots & slider hit zones).
    for item in &layout.items {
        if item.visual == ItemVisual::Dot
            || item.hit == ToolbarHit::SizeSlider
            || item.hit == ToolbarHit::FontSizeSlider
            || item.hit == ToolbarHit::PanelBackground
        {
            continue;
        }
        let hovered = style.hovered.as_ref() == Some(&item.hit);
        let pressed = style.pressed.as_ref() == Some(&item.hit);
        let r = item.rect;
        let item_radius = (7.0 * s).min(r.h * 0.32);
        let is_swatch_button = item.hit == ToolbarHit::ColorSwatch;
        if item.active {
            fill_round_rect_px(
                pixmap,
                r.x,
                r.y,
                r.w,
                r.h,
                item_radius,
                &solid_paint(accent, if dark { 0.24 } else { 0.16 }),
            );
            stroke_round_rect_px(
                pixmap,
                r.x + 0.5,
                r.y + 0.5,
                r.w - 1.0,
                r.h - 1.0,
                (item_radius - 0.5).max(0.0),
                1.0,
                &solid_paint(accent, 0.38),
            );
        } else if pressed && item.enabled {
            fill_round_rect_px(
                pixmap,
                r.x,
                r.y,
                r.w,
                r.h,
                item_radius,
                &solid_paint(accent, 0.22),
            );
        } else if hovered && item.enabled {
            fill_round_rect_px(
                pixmap,
                r.x,
                r.y,
                r.w,
                r.h,
                item_radius,
                &solid_paint(hover_rgb, if dark { 0.09 } else { 0.07 }),
            );
        }
        if is_swatch_button {
            if let Some(rgb) = item.color {
                let c = r.center();
                let rad = item.dot_radius * s;
                let cx = if r.w > 40.0 * s {
                    r.x + 12.0 * s + rad
                } else {
                    c.x - 4.0 * s
                };
                if let Some(p) = tiny_skia::PathBuilder::from_circle(cx, c.y, rad) {
                    pixmap.fill_path(
                        &p,
                        &solid_paint(rgb, 1.0),
                        tiny_skia::FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                    stroke_round_rect_px(
                        pixmap,
                        cx - rad,
                        c.y - rad,
                        rad * 2.0,
                        rad * 2.0,
                        rad,
                        1.3 * s.max(0.8),
                        &solid_paint(border_rgb, 0.28),
                    );
                    if let Some(circle) = tiny_skia::PathBuilder::from_circle(cx, c.y, rad) {
                        let st = tiny_skia::Stroke {
                            width: 1.3 * s.max(0.8),
                            line_cap: tiny_skia::LineCap::Round,
                            line_join: tiny_skia::LineJoin::Round,
                            miter_limit: 4.0,
                            dash: None,
                        };
                        pixmap.stroke_path(
                            &circle,
                            &solid_paint(border_rgb, 0.28),
                            &st,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                let chev = layout.icon_size * 0.52;
                draw_icon_cached(
                    pixmap,
                    Icon::ChevronDown,
                    cx + rad + 9.0 * s,
                    c.y,
                    chev,
                    text_rgb,
                    0.45,
                );
            }
            continue;
        }
        if let Some(icon) = item.icon {
            if item.hit == ToolbarHit::Grip {
                draw_icon_cached(
                    pixmap,
                    icon,
                    r.center().x,
                    r.center().y,
                    layout.icon_size * 0.78,
                    text_rgb,
                    0.35,
                );
                continue;
            }
            let active_color = if item.active { accent } else { text_rgb };
            let alpha = if !item.enabled {
                0.28
            } else if item.active {
                1.0
            } else {
                0.84
            };
            let is_util = r.w <= 34.0 * s + 0.5
                && layout.panel.h < 110.0 * s
                && r.y < layout.panel.y + 50.0 * s;
            let size = if is_util {
                layout.icon_size * 0.86
            } else {
                layout.icon_size
            };
            let mut center = r.center();
            if pressed && item.enabled {
                center.y += 0.6 * s;
            }
            draw_icon_cached(pixmap, icon, center.x, center.y, size, active_color, alpha);
            if item.has_chevron && item.hit != ToolbarHit::ColorSwatch {
                draw_icon_cached(
                    pixmap,
                    Icon::ChevronDown,
                    r.right() - 7.0 * s,
                    r.bottom() - 7.0 * s,
                    8.5 * s,
                    active_color,
                    if item.active { 0.85 } else { 0.45 },
                );
            }
        }
    }

    // Dots (recent colours, palette colours).
    for item in &layout.items {
        if item.visual != ItemVisual::Dot {
            continue;
        }
        let Some(rgb) = item.color else { continue };
        let c = item.rect.center();
        let rad = item.dot_radius * s;
        let hovered = style.hovered.as_ref() == Some(&item.hit);
        let pressed = style.pressed.as_ref() == Some(&item.hit);
        if hovered {
            if let Some(p) = tiny_skia::PathBuilder::from_circle(c.x, c.y, rad + 3.0 * s) {
                pixmap.fill_path(
                    &p,
                    &solid_paint(text_rgb, 0.13),
                    tiny_skia::FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        if let Some(p) = tiny_skia::PathBuilder::from_circle(c.x, c.y, rad) {
            pixmap.fill_path(
                &p,
                &solid_paint(rgb, if pressed { 0.85 } else { 1.0 }),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
            let ring_color = if border_alpha < 0.2 {
                [0, 0, 0]
            } else {
                border_rgb
            };
            let st = tiny_skia::Stroke {
                width: 1.2 * s.max(0.8),
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &p,
                &solid_paint(ring_color, 0.30),
                &st,
                Transform::identity(),
                None,
            );
        }
        // Active ring for currently selected palette colour.
        if item.active && matches!(item.hit, ToolbarHit::PaletteColor(_)) {
            if let Some(p) = tiny_skia::PathBuilder::from_circle(c.x, c.y, rad + 3.2 * s) {
                let st = tiny_skia::Stroke {
                    width: 2.0 * s.max(1.2),
                    line_cap: tiny_skia::LineCap::Round,
                    line_join: tiny_skia::LineJoin::Round,
                    miter_limit: 4.0,
                    dash: None,
                };
                pixmap.stroke_path(
                    &p,
                    &solid_paint(accent, 1.0),
                    &st,
                    Transform::identity(),
                    None,
                );
            }
        }
    }

    // Thickness, backdrop and font-size sliders.
    for (sl, hit) in [
        (layout.slider.as_ref(), ToolbarHit::SizeSlider),
        (layout.backdrop_slider.as_ref(), ToolbarHit::BackdropSlider),
        (layout.font_slider.as_ref(), ToolbarHit::FontSizeSlider),
    ] {
        let Some(sl) = sl else { continue };
        let track = sl.track;
        let th = track.h.max(4.0 * s);
        let hovered = style.hovered.as_ref() == Some(&hit);
        let dragging = style.pressed.as_ref() == Some(&hit);
        let y = sl.thumb.y - th * 0.5;
        fill_round_rect_px(
            pixmap,
            track.x,
            y,
            track.w,
            th,
            th * 0.5,
            &solid_paint(text_rgb, 0.16),
        );
        let t = ((sl.thumb.x - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
        fill_round_rect_px(
            pixmap,
            track.x,
            y,
            (track.w * t).max(th * 0.5),
            th,
            th * 0.5,
            &solid_paint(accent, 0.95),
        );
        let tr = if dragging || hovered {
            8.6 * s
        } else {
            7.6 * s
        };
        if let Some(p) =
            tiny_skia::PathBuilder::from_circle(sl.thumb.x, sl.thumb.y + 0.8 * s, tr + 1.0 * s)
        {
            pixmap.fill_path(
                &p,
                &solid_paint([0, 0, 0], 0.18),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(p) = tiny_skia::PathBuilder::from_circle(sl.thumb.x, sl.thumb.y, tr) {
            pixmap.fill_path(
                &p,
                &solid_paint([255, 255, 255], 1.0),
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
            let st = tiny_skia::Stroke {
                width: 2.0 * s.max(1.0),
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                miter_limit: 4.0,
                dash: None,
            };
            pixmap.stroke_path(
                &p,
                &solid_paint(accent, 1.0),
                &st,
                Transform::identity(),
                None,
            );
        }
        let value = if hit == ToolbarHit::SizeSlider {
            if current_size < 10.0 {
                format!("{:.1}", current_size)
            } else {
                format!("{:.0}", current_size)
            }
        } else if hit == ToolbarHit::FontSizeSlider {
            format!("{:.0}", current_font_size)
        } else {
            format!("{:.0}%", t * 100.0)
        };
        let px = 11.5 * s;
        fonts.draw_text(
            pixmap,
            &value,
            "Segoe UI",
            px,
            true,
            crate::config::settings::TextAlign::Left,
            text_rgb,
            0.72,
            sl.value_text_pos.x,
            sl.value_text_pos.y,
            None,
        );
    }

    // Tooltip pill.
    if let (Some(text), Some(anchor)) = (&style.tooltip, style.tooltip_anchor) {
        if !text.is_empty() {
            let px = 11.5 * s;
            let tw = fonts.line_width(text, "Segoe UI", px, false);
            let pad_x = 9.0 * s;
            let ph = 23.0 * s;
            let pw = tw + pad_x * 2.0;
            let tip = tooltip_rect(anchor, pw, ph, s, layout.window_size);
            let x = tip.x;
            let y = tip.y;
            let (bg, fg) = if dark {
                ([236, 236, 240], [22, 22, 24])
            } else {
                ([28, 28, 32], [250, 250, 252])
            };
            fill_round_rect_px(pixmap, x, y, pw, ph, ph * 0.5, &solid_paint(bg, 0.96));
            fonts.draw_text(
                pixmap,
                text,
                "Segoe UI",
                px,
                false,
                crate::config::settings::TextAlign::Left,
                fg,
                0.95,
                x + pad_x,
                y + 4.0 * s,
                None,
            );
        }
    }

    // Press feedback ring pulse (subtle, cheap).
    if let Some((hit, started)) = &style.pressed_flash {
        let age = (style.now_ms - *started) as f32;
        let life = PRESS_FLASH_MS as f32;
        if age >= 0.0 && age < life {
            if let Some(item) = layout.items.iter().find(|i| &i.hit == hit) {
                let k = age / life;
                let inflate = 2.0 * s + 5.0 * s * k;
                let r = item.rect.inflate(inflate);
                stroke_round_rect_px(
                    pixmap,
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    (10.0 * s).max(4.0),
                    1.6 * s,
                    &solid_paint(accent, 0.45 * (1.0 - k)),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::{AppSettings, TextAlign};
    use crate::drawing::engine::ToolParams;

    fn base_input(
        orientation: ToolbarOrientation,
        flyout: Option<FlyoutKind>,
        placement: FlyoutPlacement,
    ) -> LayoutInput<'static> {
        // Leak-free static data for tests via const-like owned statics.
        use std::sync::OnceLock;
        static RECENTS: OnceLock<Vec<String>> = OnceLock::new();
        let recents = RECENTS.get_or_init(|| {
            vec![
                "#FF3B30".into(),
                "#34C759".into(),
                "#0A84FF".into(),
                "#FFD60A".into(),
            ]
        });
        LayoutInput {
            orientation,
            scale: 1.0,
            icon_scale: 1.0,
            radius: 14.0,
            tool: ToolKind::Pen,
            color: [255, 59, 48],
            size: 4.0,
            backdrop_intensity: 0.32,
            fill_enabled: false,
            grid_enabled: false,
            can_undo: true,
            can_redo: false,
            recent_colors: recents,
            last_draw: FreehandKind::Pen,
            last_shape: ShapeKind::Rectangle,
            last_extra: ToolKind::Spotlight,
            flyout,
            placement,
            font_size: 28.0,
            font_bold: false,
            text_align: TextAlign::Left,
            pen_pressure: true,
            auto_shape: true,
            snap_to_grid: false,
            show_actions: true,
            show_font_controls: true,
        }
    }

    #[test]
    fn quick_actions_flyout_layouts_and_hits_all_actions() {
        let mut input = base_input(
            ToolbarOrientation::Horizontal,
            Some(FlyoutKind::Actions),
            FlyoutPlacement::Below,
        );
        input.font_size = 64.0;
        input.font_bold = true;
        input.text_align = TextAlign::Center;
        let l = layout(&input);
        assert!(
            l.font_slider.is_some(),
            "Actions flyout has a font-size slider"
        );
        assert!(matches!(l.flyout, Some((FlyoutKind::Actions, _))));
        let quick_count = l
            .items
            .iter()
            .filter(|i| matches!(i.hit, ToolbarHit::Quick(_)))
            .count();
        // 24 grid actions + 2 in the flyout top row + 2 on the horizontal toolbar (A−/A+).
        assert_eq!(quick_count, 28, "all quick actions present: {quick_count}");
        for (action, _, label) in QUICK_ACTION_GRID.iter() {
            let item = l
                .items
                .iter()
                .find(|i| i.hit == ToolbarHit::Quick(*action))
                .unwrap_or_else(|| panic!("missing quick action {label}"));
            assert_eq!(
                hit_test(&l, item.rect.center()),
                Some(ToolbarHit::Quick(*action)),
                "{label} center hits its button"
            );
        }
        let slider = l.font_slider.as_ref().unwrap();
        assert_eq!(hit_test(&l, slider.thumb), Some(ToolbarHit::FontSizeSlider));
        let val = font_slider_value_at(&l, slider.thumb).unwrap();
        assert!(
            (val - 64.0).abs() <= 2.0,
            "font slider round-trips 64 px, got {val}"
        );
        assert_eq!(
            font_slider_value_at(&l, Point::new(slider.track.x - 40.0, slider.thumb.y)),
            Some(FONT_MIN)
        );
        assert_eq!(
            font_slider_value_at(&l, Point::new(slider.track.right() + 40.0, slider.thumb.y)),
            Some(FONT_MAX)
        );
        let bold = l
            .items
            .iter()
            .find(|i| i.hit == ToolbarHit::Quick(QuickAction::Bold))
            .unwrap();
        assert!(bold.active);
        let centre = l
            .items
            .iter()
            .find(|i| i.hit == ToolbarHit::Quick(QuickAction::AlignCenter))
            .unwrap();
        assert!(centre.active);
        assert!(l
            .items
            .iter()
            .any(|i| i.hit == ToolbarHit::Quick(QuickAction::FontDown)));
        assert!(l
            .items
            .iter()
            .any(|i| i.hit == ToolbarHit::Quick(QuickAction::FontUp)));
    }

    #[test]
    fn toolbar_actions_and_font_controls_follow_settings() {
        let mut input = base_input(ToolbarOrientation::Horizontal, None, FlyoutPlacement::Below);
        input.show_actions = false;
        input.show_font_controls = false;
        let l = layout(&input);
        assert!(!l.items.iter().any(|i| i.hit == ToolbarHit::ActionsGroup));
        assert!(!l.items.iter().any(|i| matches!(
            i.hit,
            ToolbarHit::Quick(QuickAction::FontDown | QuickAction::FontUp)
        )));
        assert!(l.font_slider.is_none());
        input.show_actions = true;
        input.show_font_controls = true;
        let l = layout(&input);
        let actions = l
            .items
            .iter()
            .find(|i| i.hit == ToolbarHit::ActionsGroup)
            .expect("actions button");
        assert_eq!(
            hit_test(&l, actions.rect.center()),
            Some(ToolbarHit::ActionsGroup)
        );
    }

    #[test]
    fn vertical_layout_fits_with_actions_button() {
        for show_actions in [true, false] {
            let mut input = base_input(ToolbarOrientation::Vertical, None, FlyoutPlacement::Right);
            input.show_actions = show_actions;
            let l = layout(&input);
            let (w, h) = l.window_size;
            for item in &l.items {
                assert!(
                    item.rect.x >= 0.0 && item.rect.y >= 0.0,
                    "{:?} outside window",
                    item.hit
                );
                assert!(
                    item.rect.right() <= w as f32 + 0.01,
                    "{:?} exceeds width",
                    item.hit
                );
                assert!(
                    item.rect.bottom() <= h as f32 + 0.01,
                    "{:?} exceeds height",
                    item.hit
                );
            }
            assert_eq!(
                l.items.iter().any(|i| i.hit == ToolbarHit::ActionsGroup),
                show_actions
            );
        }
    }

    #[test]
    fn horizontal_layout_fits_inside_window_and_has_no_overlapping_buttons() {
        let layout = layout(&base_input(
            ToolbarOrientation::Horizontal,
            None,
            FlyoutPlacement::Below,
        ));
        let (w, h) = layout.window_size;
        assert!(w > 0 && h > 0);
        let mut seen: Vec<&ToolbarItem> = Vec::new();
        for item in &layout.items {
            assert!(
                item.rect.x >= 0.0 && item.rect.y >= 0.0,
                "{:?} outside window: {:?}",
                item.hit,
                item.rect
            );
            assert!(
                item.rect.right() <= w as f32 + 0.01,
                "{:?} exceeds width {w}: {:?}",
                item.hit,
                item.rect
            );
            assert!(
                item.rect.bottom() <= h as f32 + 0.01,
                "{:?} exceeds height {h}: {:?}",
                item.hit,
                item.rect
            );
            if item.hit == ToolbarHit::SizeSlider
                || item.hit == ToolbarHit::BackdropSlider
                || item.hit == ToolbarHit::PanelBackground
            {
                continue;
            }
            for other in &seen {
                if other.rect.intersect(&item.rect).is_some()
                    && item.hit != ToolbarHit::SizeSlider
                    && other.hit != ToolbarHit::SizeSlider
                    && item.hit != ToolbarHit::BackdropSlider
                    && other.hit != ToolbarHit::BackdropSlider
                {
                    // Slider hit zone intentionally overlaps the value text area, nothing else should overlap.
                    panic!(
                        "items overlap: {:?} {:?} and {:?} {:?}",
                        other.hit, other.rect, item.hit, item.rect
                    );
                }
            }
            seen.push(item);
        }
        // All expected tools exist.
        for hit in [
            ToolbarHit::Select,
            ToolbarHit::DrawGroup,
            ToolbarHit::ShapesGroup,
            ToolbarHit::Eraser,
            ToolbarHit::Text,
            ToolbarHit::Sticky,
            ToolbarHit::Marker,
            ToolbarHit::Laser,
            ToolbarHit::ExtraGroup,
            ToolbarHit::Grid,
            ToolbarHit::Undo,
            ToolbarHit::Redo,
            ToolbarHit::Clear,
            ToolbarHit::Export,
            ToolbarHit::Hide,
            ToolbarHit::ColorSwatch,
            ToolbarHit::Fill,
            ToolbarHit::SizeSlider,
            ToolbarHit::BackdropSlider,
            ToolbarHit::Grip,
        ] {
            assert!(layout.items.iter().any(|i| i.hit == hit), "missing {hit:?}");
        }
        assert!(
            layout
                .items
                .iter()
                .filter(|i| matches!(i.hit, ToolbarHit::RecentColor(_)))
                .count()
                == 4
        );
    }

    #[test]
    fn hit_testing_resolves_every_button_and_slider() {
        let layout = layout(&base_input(
            ToolbarOrientation::Horizontal,
            None,
            FlyoutPlacement::Below,
        ));
        for item in &layout.items {
            if item.hit == ToolbarHit::PanelBackground {
                continue;
            }
            let c = item.rect.center();
            let hit = hit_test(&layout, c);
            if item.hit == ToolbarHit::SizeSlider {
                assert_eq!(hit, Some(ToolbarHit::SizeSlider));
            } else if item.hit == ToolbarHit::BackdropSlider {
                assert_eq!(hit, Some(ToolbarHit::BackdropSlider));
            } else if item.hit == ToolbarHit::Grip {
                assert_eq!(hit, Some(ToolbarHit::Grip));
            } else {
                assert_eq!(
                    hit,
                    Some(item.hit.clone()),
                    "center of {:?} at {:?} hit {:?}",
                    item.hit,
                    c,
                    hit
                );
            }
        }
        // Transparent shadow corners hit nothing.
        assert_eq!(hit_test(&layout, Point::new(2.0, 2.0)), None);
        // Padding inside panel maps to background (drag).
        assert_eq!(
            hit_test(
                &layout,
                Point::new(layout.panel.x + 4.0, layout.panel.center().y)
            ),
            Some(ToolbarHit::PanelBackground)
        );
    }

    #[test]
    fn slider_mapping_is_monotonic_and_reaches_limits() {
        assert!((slider_to_size(0.0) - 0.5).abs() < 1e-4);
        assert!((slider_to_size(1.0) - 64.0).abs() < 1e-4);
        assert!(slider_to_size(0.3) < slider_to_size(0.6));
        // Small sizes get more slider travel (quadratic mapping).
        assert!(slider_to_size(0.5) < 0.5 + (64.0 - 0.5) * 0.5);
        for size in [0.5, 1.0, 4.0, 12.0, 30.0, 64.0] {
            let back = slider_to_size(size_to_slider(size));
            assert!((back - size).abs() < 0.05, "size {size} -> {back}");
        }
        let layout = layout(&base_input(
            ToolbarOrientation::Horizontal,
            None,
            FlyoutPlacement::Below,
        ));
        let s = layout.slider.as_ref().unwrap();
        let left = slider_value_at(&layout, Point::new(s.track.x - 50.0, s.thumb.y)).unwrap();
        let right =
            slider_value_at(&layout, Point::new(s.track.right() + 50.0, s.thumb.y)).unwrap();
        assert!((left - 0.5).abs() < 1e-4 && (right - 64.0).abs() < 1e-4);
    }

    #[test]
    fn backdrop_slider_maps_to_unit_range() {
        let l = layout(&base_input(
            ToolbarOrientation::Horizontal,
            None,
            FlyoutPlacement::Below,
        ));
        let s = l.backdrop_slider.as_ref().expect("backdrop slider");
        assert_eq!(
            backdrop_value_at(&l, Point::new(s.track.x - 50.0, s.thumb.y)),
            Some(0.0)
        );
        assert_eq!(
            backdrop_value_at(&l, Point::new(s.track.right() + 50.0, s.thumb.y)),
            Some(1.0)
        );
        let mid = backdrop_value_at(&l, Point::new(s.track.center().x, s.thumb.y)).unwrap();
        assert!((mid - 0.5).abs() < 1e-4, "{mid}");
    }

    #[test]
    fn placement_falls_back_to_the_side_with_more_space() {
        // Deterministic LCG, no new dependency.
        let mut seed = 42u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        for _ in 0..1000 {
            let work = Rect::from_xywh(
                next() * 1000.0 - 500.0,
                next() * 1000.0 - 500.0,
                80.0 + next() * 2400.0,
                80.0 + next() * 1600.0,
            );
            let origin = Point::new(work.x + next() * work.w, work.y + next() * work.h);
            let panel = (40.0 + next() * 700.0, 40.0 + next() * 500.0);
            let flyout = (30.0 + next() * 320.0, 24.0 + next() * 320.0);
            let scale = 0.6 + next() * 1.6;
            let gap = 6.0 * scale;

            let below = work.bottom() - (origin.y + panel.1 + gap);
            let above = origin.y - gap - work.y;
            let fh = flyout.1 * scale;
            let p = preferred_placement(
                ToolbarOrientation::Horizontal,
                origin,
                panel,
                flyout,
                scale,
                work,
            );
            if below < fh && above < fh {
                match p {
                    FlyoutPlacement::Below => assert!(below >= above, "{below} vs {above}"),
                    FlyoutPlacement::Above => assert!(above >= below, "{above} vs {below}"),
                    other => panic!("horizontal placement returned {other:?}"),
                }
            }

            let right = work.right() - (origin.x + panel.0 + gap);
            let left = origin.x - gap - work.x;
            let fw = flyout.0 * scale;
            let p = preferred_placement(
                ToolbarOrientation::Vertical,
                origin,
                panel,
                flyout,
                scale,
                work,
            );
            if right < fw && left < fw {
                match p {
                    FlyoutPlacement::Right => assert!(right >= left, "{right} vs {left}"),
                    FlyoutPlacement::Left => assert!(left >= right, "{left} vs {right}"),
                    other => panic!("vertical placement returned {other:?}"),
                }
            }
        }
    }

    #[test]
    fn flyouts_open_in_requested_direction_and_stay_inside_window() {
        for (flyout, placement) in [
            (FlyoutKind::Draw, FlyoutPlacement::Below),
            (FlyoutKind::Shapes, FlyoutPlacement::Above),
            (FlyoutKind::Shapes, FlyoutPlacement::Below),
            (FlyoutKind::Extra, FlyoutPlacement::Below),
            (FlyoutKind::Palette, FlyoutPlacement::Below),
        ] {
            let l = layout(&base_input(
                ToolbarOrientation::Horizontal,
                Some(flyout),
                placement,
            ));
            let (kind, rect) = l.flyout.expect("flyout rect");
            assert_eq!(kind, flyout);
            let (w, h) = l.window_size;
            assert!(
                rect.x >= 0.0
                    && rect.y >= 0.0
                    && rect.right() <= w as f32 + 0.01
                    && rect.bottom() <= h as f32 + 0.01,
                "{flyout:?} {placement:?} rect {rect:?} window {w}x{h}"
            );
            if placement == FlyoutPlacement::Below {
                assert!(rect.y > l.panel.bottom());
            } else {
                assert!(rect.bottom() < l.panel.y);
            }
            // Flyout items sit inside the flyout rect.
            let flyout_items: Vec<_> = l
                .items
                .iter()
                .filter(|i| {
                    matches!(
                        i.hit,
                        ToolbarHit::FlyoutTool(_) | ToolbarHit::PaletteColor(_)
                    )
                })
                .collect();
            assert!(!flyout_items.is_empty());
            for it in flyout_items {
                assert!(
                    rect.contains(it.rect.center()),
                    "{:?} not inside flyout",
                    it.hit
                );
                assert_eq!(hit_test(&l, it.rect.center()), Some(it.hit.clone()));
            }
        }
    }

    #[test]
    fn flyout_contains_every_expected_tool() {
        let draw = layout(&base_input(
            ToolbarOrientation::Horizontal,
            Some(FlyoutKind::Draw),
            FlyoutPlacement::Below,
        ));
        let draw_tools: Vec<ToolKind> = draw
            .items
            .iter()
            .filter_map(|i| {
                if let ToolbarHit::FlyoutTool(t) = i.hit {
                    Some(t)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            draw_tools,
            vec![
                ToolKind::Pen,
                ToolKind::Pencil,
                ToolKind::Brush,
                ToolKind::Highlighter,
                ToolKind::Marker
            ]
        );

        let shapes = layout(&base_input(
            ToolbarOrientation::Horizontal,
            Some(FlyoutKind::Shapes),
            FlyoutPlacement::Below,
        ));
        let shape_tools: Vec<ToolKind> = shapes
            .items
            .iter()
            .filter_map(|i| {
                if let ToolbarHit::FlyoutTool(t) = i.hit {
                    Some(t)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(shape_tools.len(), 10);
        for t in [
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
        ] {
            assert!(shape_tools.contains(&t), "missing shape tool {t:?}");
        }

        let extra = layout(&base_input(
            ToolbarOrientation::Horizontal,
            Some(FlyoutKind::Extra),
            FlyoutPlacement::Below,
        ));
        let extra_tools: Vec<ToolKind> = extra
            .items
            .iter()
            .filter_map(|i| {
                if let ToolbarHit::FlyoutTool(t) = i.hit {
                    Some(t)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            extra_tools,
            vec![
                ToolKind::Spotlight,
                ToolKind::Ruler,
                ToolKind::ColorPicker,
                ToolKind::Screenshot
            ]
        );

        let palette = layout(&base_input(
            ToolbarOrientation::Horizontal,
            Some(FlyoutKind::Palette),
            FlyoutPlacement::Below,
        ));
        let colors: Vec<&str> = palette
            .items
            .iter()
            .filter_map(|i| {
                if let ToolbarHit::PaletteColor(c) = &i.hit {
                    Some(c.as_str())
                } else {
                    None
                }
            })
            .collect();
        for c in PALETTE {
            assert!(colors.contains(&c), "palette missing {c}");
        }
    }

    #[test]
    fn vertical_layout_is_compact_and_usable() {
        let l = layout(&base_input(
            ToolbarOrientation::Vertical,
            None,
            FlyoutPlacement::Right,
        ));
        assert!(
            l.panel.w < 120.0,
            "vertical panel should be narrow: {}",
            l.panel.w
        );
        assert!(l.panel.h > l.panel.w, "vertical panel should be tall");
        assert!(
            l.panel.h < 520.0,
            "vertical panel must fit smaller screens: {}",
            l.panel.h
        );
        for hit in [
            ToolbarHit::Select,
            ToolbarHit::DrawGroup,
            ToolbarHit::Hide,
            ToolbarHit::ColorSwatch,
            ToolbarHit::SizeSlider,
            ToolbarHit::BackdropSlider,
            ToolbarHit::Grip,
        ] {
            assert!(
                l.items.iter().any(|i| i.hit == hit),
                "vertical toolbar missing {hit:?}"
            );
        }
        // No overlapping clickable items.
        let items: Vec<&ToolbarItem> = l
            .items
            .iter()
            .filter(|i| i.hit != ToolbarHit::SizeSlider && i.hit != ToolbarHit::BackdropSlider)
            .collect();
        for (i, a) in items.iter().enumerate() {
            for b in items.iter().skip(i + 1) {
                if a.rect.intersect(&b.rect).is_some() {
                    panic!("vertical items overlap: {:?} and {:?}", a.hit, b.hit);
                }
            }
        }
        // Flyout on the right for vertical orientation.
        let lf = layout(&base_input(
            ToolbarOrientation::Vertical,
            Some(FlyoutKind::Shapes),
            FlyoutPlacement::Right,
        ));
        let (_, fr) = lf.flyout.unwrap();
        assert!(fr.x > lf.panel.right());
    }

    #[test]
    fn placement_prefers_visible_side_within_work_area() {
        let work = Rect::from_xywh(0.0, 0.0, 1920.0, 1040.0);
        let logical = FlyoutKind::Shapes.logical_size();
        // Plenty of room below → Below
        assert_eq!(
            preferred_placement(
                ToolbarOrientation::Horizontal,
                Point::new(500.0, 40.0),
                (660.0, 146.0),
                logical,
                1.0,
                work
            ),
            FlyoutPlacement::Below
        );
        // Near bottom → Above
        assert_eq!(
            preferred_placement(
                ToolbarOrientation::Horizontal,
                Point::new(500.0, 850.0),
                (660.0, 146.0),
                logical,
                1.0,
                work
            ),
            FlyoutPlacement::Above
        );
        // Vertical near right edge → Left
        assert_eq!(
            preferred_placement(
                ToolbarOrientation::Vertical,
                Point::new(1880.0, 200.0),
                (150.0, 440.0),
                logical,
                1.0,
                work
            ),
            FlyoutPlacement::Left
        );
        assert_eq!(
            preferred_placement(
                ToolbarOrientation::Vertical,
                Point::new(40.0, 200.0),
                (150.0, 440.0),
                logical,
                1.0,
                work
            ),
            FlyoutPlacement::Right
        );
    }

    #[test]
    fn scale_changes_pixel_geometry_and_window_size() {
        let mut input = base_input(ToolbarOrientation::Horizontal, None, FlyoutPlacement::Below);
        let l1 = layout(&input);
        input.scale = 1.5;
        let l2 = layout(&input);
        assert!(l2.window_size.0 as f32 > l1.window_size.0 as f32 * 1.4);
        assert!(l2.items[2].rect.w > l1.items[2].rect.w * 1.4);
        assert!(l2.item_label_icon_size() > l1.icon_size);
    }

    impl ToolbarLayout {
        fn item_label_icon_size(&self) -> f32 {
            self.icon_size
        }
    }

    #[test]
    fn tooltips_explain_each_control() {
        let l = layout(&base_input(
            ToolbarOrientation::Horizontal,
            None,
            FlyoutPlacement::Below,
        ));
        assert_eq!(
            tooltip_for(&l, &ToolbarHit::Undo, 4.0).as_deref(),
            Some("Undo")
        );
        assert_eq!(
            tooltip_for(&l, &ToolbarHit::SizeSlider, 12.25).as_deref(),
            Some("Thickness · 12.2 px")
        );
        assert_eq!(
            tooltip_for(&l, &ToolbarHit::Grip, 4.0).as_deref(),
            Some("Drag to move")
        );
        assert_eq!(tooltip_for(&l, &ToolbarHit::PanelBackground, 4.0), None);
        let lf = layout(&base_input(
            ToolbarOrientation::Horizontal,
            Some(FlyoutKind::Shapes),
            FlyoutPlacement::Below,
        ));
        assert_eq!(
            tooltip_for(
                &lf,
                &ToolbarHit::FlyoutTool(ToolKind::RoundedRectangle),
                4.0
            )
            .as_deref(),
            Some("Rounded rectangle")
        );
    }

    #[test]
    fn renderer_draws_panel_icons_and_highlights_active_tool() {
        let fonts = FontStore::new();
        let l = layout(&base_input(
            ToolbarOrientation::Horizontal,
            Some(FlyoutKind::Shapes),
            FlyoutPlacement::Below,
        ));
        let mut pm = Pixmap::new(l.window_size.0, l.window_size.1).unwrap();
        let style = ToolbarStyle {
            dark: true,
            accent: [10, 132, 255],
            opacity: 1.0,
            radius: 14.0,
            hovered: Some(ToolbarHit::Undo),
            pressed: None,
            tooltip: Some("Undo".into()),
            tooltip_anchor: Some(Point::new(l.panel.right() - 120.0, l.panel.bottom())),
            now_ms: 0.0,
            pressed_flash: None,
        };
        render_toolbar(&mut pm, &l, &fonts, 4.0, 28.0, &style);
        let panel_center = l.panel.center();
        let px = |x: u32, y: u32| -> [u8; 4] {
            let d = pm.data();
            let i = ((y * pm.width() + x) * 4) as usize;
            [d[i], d[i + 1], d[i + 2], d[i + 3]]
        };
        let bg = px(panel_center.x as u32, panel_center.y as u32);
        assert!(bg[3] > 180, "panel should be mostly opaque: {bg:?}");
        let opaque_pixels = pm.data().chunks(4).filter(|p| p[3] > 40).count();
        assert!(opaque_pixels > (l.panel.w * l.panel.h * 0.35) as usize);
        // Flyout is rendered below the panel.
        let (_, fr) = l.flyout.unwrap();
        let fly_bg = px(fr.x as u32 + 4, fr.y as u32 + 4);
        assert!(fly_bg[3] > 100, "flyout panel missing: {fly_bg:?}");
        // Rendering respects light style too.
        let mut light = style;
        light.dark = false;
        let mut pm2 = Pixmap::new(l.window_size.0, l.window_size.1).unwrap();
        render_toolbar(&mut pm2, &l, &fonts, 4.0, 28.0, &light);
        let bg2 = {
            let d = pm2.data();
            let i = ((panel_center.y as u32 * pm2.width() + panel_center.x as u32) * 4) as usize;
            [d[i], d[i + 1], d[i + 2], d[i + 3]]
        };
        assert!(
            bg2[0] > 200 && bg2[3] > 180,
            "light panel should be light: {bg2:?}"
        );
    }

    #[test]
    fn ui_scale_and_opacity_are_applied_without_breaking_layout() {
        let mut input = base_input(
            ToolbarOrientation::Horizontal,
            Some(FlyoutKind::Palette),
            FlyoutPlacement::Below,
        );
        input.scale = 1.25;
        let l = layout(&input);
        let fonts = FontStore::new();
        let mut pm = Pixmap::new(l.window_size.0, l.window_size.1).unwrap();
        let style = ToolbarStyle {
            dark: true,
            accent: [10, 132, 255],
            opacity: 0.7,
            radius: 20.0,
            hovered: None,
            pressed: None,
            tooltip: None,
            tooltip_anchor: None,
            now_ms: 0.0,
            pressed_flash: None,
        };
        render_toolbar(&mut pm, &l, &fonts, 30.0, 28.0, &style);
        let c = l.panel.center();
        let d = pm.data();
        let a = d[((c.y as u32 * pm.width() + c.x as u32) * 4 + 3) as usize];
        assert!(a > 40 && a < 220, "opacity should reduce alpha, got {a}");
        assert_eq!(l.panel_offset.x, l.panel.x);
    }

    #[test]
    fn renderer_draws_toolbar_grip_handle_pixels() {
        let fonts = FontStore::new();
        for orientation in [ToolbarOrientation::Horizontal, ToolbarOrientation::Vertical] {
            let l = layout(&base_input(orientation, None, FlyoutPlacement::Below));
            let grip = l
                .items
                .iter()
                .find(|i| i.hit == ToolbarHit::Grip)
                .expect("grip item");
            let mut pm = Pixmap::new(l.window_size.0, l.window_size.1).unwrap();
            let style = ToolbarStyle {
                dark: true,
                accent: [10, 132, 255],
                opacity: 1.0,
                radius: 14.0,
                hovered: Some(ToolbarHit::Grip),
                pressed: None,
                tooltip: None,
                tooltip_anchor: None,
                now_ms: 0.0,
                pressed_flash: None,
            };
            render_toolbar(&mut pm, &l, &fonts, 4.0, 28.0, &style);
            // Count pixels inside the grip rect that differ from the plain
            // panel background (icon + hover pill must be painted there).
            let mut painted = 0usize;
            let mut bg_pixel = None;
            let x0 = grip.rect.x.max(0.0) as u32;
            let y0 = grip.rect.y.max(0.0) as u32;
            let x1 = (grip.rect.right().ceil() as u32).min(pm.width());
            let y1 = (grip.rect.bottom().ceil() as u32).min(pm.height());
            let d = pm.data();
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * pm.width() + x) * 4) as usize;
                    let px = [d[i], d[i + 1], d[i + 2], d[i + 3]];
                    match bg_pixel {
                        None => bg_pixel = Some(px),
                        Some(bg) => {
                            if px != bg && px[3] > 0 {
                                painted += 1;
                            }
                        }
                    }
                }
            }
            assert!(
                painted >= 8,
                "{orientation:?}: grip handle should draw visible pixels, got {painted}"
            );
        }
    }

    #[test]
    fn tooltip_stays_inside_window_and_never_covers_items() {
        for orientation in [ToolbarOrientation::Horizontal, ToolbarOrientation::Vertical] {
            for flyout in [None, Some(FlyoutKind::Shapes), Some(FlyoutKind::Palette)] {
                let l = layout(&base_input(orientation, flyout, FlyoutPlacement::Below));
                let s = 1.0f32;
                let bottom = l
                    .flyout
                    .as_ref()
                    .map(|(_, fr)| fr.bottom())
                    .unwrap_or(l.panel.bottom());
                let anchor = Point::new(l.panel.center().x, bottom - 2.0 * s);
                let pw = 84.0f32;
                let ph = 23.0 * s;
                let tip = tooltip_rect(anchor, pw, ph, s, l.window_size);
                assert!(
                    tip.x >= 2.0 * s - 0.01
                        && tip.right() <= l.window_size.0 as f32 - 2.0 * s + 0.01,
                    "{orientation:?}/{flyout:?}: tooltip x out of window: {tip:?}"
                );
                assert!(
                    tip.y >= 2.0 * s - 0.01 && tip.bottom() <= l.window_size.1 as f32 + 0.01,
                    "{orientation:?}/{flyout:?}: tooltip y out of window: {tip:?}"
                );
                for item in &l.items {
                    let overlap = tip.x < item.rect.right()
                        && tip.right() > item.rect.x
                        && tip.y < item.rect.bottom()
                        && tip.bottom() > item.rect.y;
                    // The anchor is intentionally at the panel bottom edge; only
                    // the 2px overlap tolerance band is allowed.
                    let deep_overlap = tip.x < item.rect.right() - 1.0
                        && tip.right() > item.rect.x + 1.0
                        && tip.y < item.rect.bottom() - 2.5
                        && tip.bottom() > item.rect.y + 2.5;
                    assert!(
                        !deep_overlap,
                        "{orientation:?}/{flyout:?}: tooltip {tip:?} covers {:?} {:?} (overlap={overlap})",
                        item.hit, item.rect
                    );
                }
            }
        }
    }

    #[test]
    fn tool_params_reference_compiles_for_toolbar_state() {
        // Ensures toolbar active states can be derived from ToolParams without extra glue.
        let settings = AppSettings::default();
        let params = ToolParams::from_settings(&settings);
        assert_eq!(params.tool, ToolKind::Pen);
        let _ = TextAlign::Left;
    }
}
