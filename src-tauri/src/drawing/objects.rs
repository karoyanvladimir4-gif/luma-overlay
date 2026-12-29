//! Scene objects: the persistent vector model rendered by the overlay and the
//! exporter. Everything is stored in canvas-space pixels.

use super::geometry::{
    distance_point_polyline_closed, distance_point_segment, point_in_polygon, rotate_point, Point,
    Rect,
};
use crate::config::settings::TextAlign;
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TipShape {
    /// Pick the natural tip for the active tool (round pen, flat highlighter).
    #[default]
    Auto,
    Round,
    Flat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FreehandKind {
    #[default]
    Pen,
    Pencil,
    Brush,
    Highlighter,
    Marker,
}

impl TipShape {
    /// Resolve `Auto` to the tool's natural tip. The result is always `Round` or `Flat`.
    pub fn resolve(self, kind: FreehandKind) -> TipShape {
        match self {
            TipShape::Auto => kind.default_tip(),
            other => other,
        }
    }
}

impl FreehandKind {
    pub fn label(self) -> &'static str {
        match self {
            FreehandKind::Pen => "Pen",
            FreehandKind::Pencil => "Pencil",
            FreehandKind::Brush => "Brush",
            FreehandKind::Highlighter => "Highlighter",
            FreehandKind::Marker => "Marker",
        }
    }

    /// Tool-specific opacity multiplier applied on top of the user's opacity setting.
    pub fn opacity_multiplier(self) -> f32 {
        match self {
            FreehandKind::Highlighter => 0.42,
            FreehandKind::Pencil => 0.88,
            _ => 1.0,
        }
    }

    pub fn default_tip(self) -> TipShape {
        match self {
            FreehandKind::Highlighter | FreehandKind::Marker => TipShape::Flat,
            _ => TipShape::Round,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    #[default]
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
    RightTriangle,
    Diamond,
    Parallelogram,
    Trapezoid,
    Pentagon,
    Hexagon,
    Octagon,
    Star,
    Heart,
    Cross,
    // Extended smart-shape catalogue (see `shape_bases/`).
    Segment,
    Ray,
    IsoscelesTrapezoid,
    RightTrapezoid,
    IrregularPentagon,
    Heptagon,
    Nonagon,
    Decagon,
    Dodecagon,
    Kite,
    Star4,
    Star6,
    Star8,
    CurvedArrow,
    BlockArrow,
    Chevron,
    Flag,
    Crescent,
    Drop,
    Cloud,
    Spiral,
    CrossX,
    Lightning,
    Ring,
    SquareBracket,
    CurlyBracket,
    ReuleauxTriangle,
    ReuleauxPolygon,
    Lemniscate,
    Cardioid,
    Superellipse,
    Arbelos,
    Pentagram,
    Hexagram,
    TruncatedTriangle,
    Cube,
    Cylinder,
    Cone,
    Pyramid,
    Torus,
    SineSegment,
    Lissajous,
    // Expansion pack: 50 additional catalogue shapes.
    Capsule,
    Semicircle,
    QuarterCircle,
    Lens,
    Arch,
    Hendecagon,
    LShape,
    TShape,
    UShape,
    HShape,
    House,
    Shield,
    Bowtie,
    Ticket,
    ChamferedRectangle,
    Star3,
    Star7,
    Star9,
    Star10,
    Star12,
    ArrowBent,
    ArrowUturn,
    ArrowDoubleBlock,
    Pennant,
    CursorPointer,
    DiamondGem,
    Crown,
    Bell,
    Leaf,
    Bone,
    Mushroom,
    Flower,
    Gear,
    Key,
    Lock,
    SpeechBubble,
    Bookmark,
    Astroid,
    Deltoid,
    SpiralSquare,
    Parabola,
    SquareWave,
    Trefoil,
    Peanut,
    Kidney,
    TriangularPrism,
    SphereWireframe,
    Frustum,
    Octahedron,
    Cuboid,
}

impl ShapeKind {
    pub fn label(self) -> &'static str {
        match self {
            ShapeKind::Line => "Line",
            ShapeKind::Arrow => "Arrow",
            ShapeKind::DoubleArrow => "Double arrow",
            ShapeKind::Rectangle => "Rectangle",
            ShapeKind::RoundedRectangle => "Rounded rectangle",
            ShapeKind::Circle => "Circle",
            ShapeKind::Ellipse => "Ellipse",
            ShapeKind::Triangle => "Triangle",
            ShapeKind::Polygon => "Polygon",
            ShapeKind::Freeform => "Freeform shape",
            ShapeKind::RightTriangle => "Right triangle",
            ShapeKind::Diamond => "Diamond",
            ShapeKind::Parallelogram => "Parallelogram",
            ShapeKind::Trapezoid => "Trapezoid",
            ShapeKind::Pentagon => "Pentagon",
            ShapeKind::Hexagon => "Hexagon",
            ShapeKind::Octagon => "Octagon",
            ShapeKind::Star => "Star",
            ShapeKind::Heart => "Heart",
            ShapeKind::Cross => "Cross",
            ShapeKind::Segment => "Segment",
            ShapeKind::Ray => "Ray",
            ShapeKind::IsoscelesTrapezoid => "Isosceles trapezoid",
            ShapeKind::RightTrapezoid => "Right trapezoid",
            ShapeKind::IrregularPentagon => "Irregular pentagon",
            ShapeKind::Heptagon => "Heptagon",
            ShapeKind::Nonagon => "Nonagon",
            ShapeKind::Decagon => "Decagon",
            ShapeKind::Dodecagon => "Dodecagon",
            ShapeKind::Kite => "Kite",
            ShapeKind::Star4 => "4-point star",
            ShapeKind::Star6 => "6-point star",
            ShapeKind::Star8 => "8-point star",
            ShapeKind::CurvedArrow => "Curved arrow",
            ShapeKind::BlockArrow => "Block arrow",
            ShapeKind::Chevron => "Chevron",
            ShapeKind::Flag => "Flag",
            ShapeKind::Crescent => "Crescent",
            ShapeKind::Drop => "Drop",
            ShapeKind::Cloud => "Cloud",
            ShapeKind::Spiral => "Spiral",
            ShapeKind::CrossX => "X cross",
            ShapeKind::Lightning => "Lightning bolt",
            ShapeKind::Ring => "Ring",
            ShapeKind::SquareBracket => "Square bracket",
            ShapeKind::CurlyBracket => "Curly bracket",
            ShapeKind::ReuleauxTriangle => "Reuleaux triangle",
            ShapeKind::ReuleauxPolygon => "Reuleaux polygon",
            ShapeKind::Lemniscate => "Lemniscate",
            ShapeKind::Cardioid => "Cardioid",
            ShapeKind::Superellipse => "Superellipse",
            ShapeKind::Arbelos => "Arbelos",
            ShapeKind::Pentagram => "Pentagram",
            ShapeKind::Hexagram => "Hexagram",
            ShapeKind::TruncatedTriangle => "Truncated triangle",
            ShapeKind::Cube => "Cube",
            ShapeKind::Cylinder => "Cylinder",
            ShapeKind::Cone => "Cone",
            ShapeKind::Pyramid => "Pyramid",
            ShapeKind::Torus => "Torus",
            ShapeKind::SineSegment => "Sine segment",
            ShapeKind::Lissajous => "Lissajous figure",
            ShapeKind::Capsule => "Capsule",
            ShapeKind::Semicircle => "Semicircle",
            ShapeKind::QuarterCircle => "Quarter circle",
            ShapeKind::Lens => "Lens",
            ShapeKind::Arch => "Arch",
            ShapeKind::Hendecagon => "Hendecagon",
            ShapeKind::LShape => "L-shape",
            ShapeKind::TShape => "T-shape",
            ShapeKind::UShape => "U-shape",
            ShapeKind::HShape => "H-shape",
            ShapeKind::House => "House",
            ShapeKind::Shield => "Shield",
            ShapeKind::Bowtie => "Bowtie",
            ShapeKind::Ticket => "Ticket",
            ShapeKind::ChamferedRectangle => "Chamfered rectangle",
            ShapeKind::Star3 => "3-point star",
            ShapeKind::Star7 => "7-point star",
            ShapeKind::Star9 => "9-point star",
            ShapeKind::Star10 => "10-point star",
            ShapeKind::Star12 => "12-point star",
            ShapeKind::ArrowBent => "Bent arrow",
            ShapeKind::ArrowUturn => "U-turn arrow",
            ShapeKind::ArrowDoubleBlock => "Double block arrow",
            ShapeKind::Pennant => "Pennant",
            ShapeKind::CursorPointer => "Pointer cursor",
            ShapeKind::DiamondGem => "Gem / crystal",
            ShapeKind::Crown => "Crown",
            ShapeKind::Bell => "Bell",
            ShapeKind::Leaf => "Leaf",
            ShapeKind::Bone => "Bone",
            ShapeKind::Mushroom => "Mushroom",
            ShapeKind::Flower => "Flower",
            ShapeKind::Gear => "Gear",
            ShapeKind::Key => "Key",
            ShapeKind::Lock => "Padlock",
            ShapeKind::SpeechBubble => "Speech bubble",
            ShapeKind::Bookmark => "Bookmark",
            ShapeKind::Astroid => "Astroid",
            ShapeKind::Deltoid => "Deltoid",
            ShapeKind::SpiralSquare => "Square spiral",
            ShapeKind::Parabola => "Parabola",
            ShapeKind::SquareWave => "Square wave",
            ShapeKind::Trefoil => "Trefoil knot",
            ShapeKind::Peanut => "Peanut",
            ShapeKind::Kidney => "Bean / kidney",
            ShapeKind::TriangularPrism => "Triangular prism",
            ShapeKind::SphereWireframe => "Sphere wireframe",
            ShapeKind::Frustum => "Frustum",
            ShapeKind::Octahedron => "Octahedron",
            ShapeKind::Cuboid => "Cuboid",
        }
    }

    pub fn is_line_like(self) -> bool {
        matches!(
            self,
            ShapeKind::Line | ShapeKind::Arrow | ShapeKind::DoubleArrow
        )
    }

    /// Shapes whose outline is naturally an open polyline (no closing edge,
    /// no fill).
    pub fn is_open_stroke(self) -> bool {
        matches!(
            self,
            ShapeKind::Line
                | ShapeKind::Arrow
                | ShapeKind::DoubleArrow
                | ShapeKind::Segment
                | ShapeKind::Ray
                | ShapeKind::CurvedArrow
                | ShapeKind::Chevron
                | ShapeKind::Flag
                | ShapeKind::Spiral
                | ShapeKind::SquareBracket
                | ShapeKind::CurlyBracket
                | ShapeKind::Cube
                | ShapeKind::Pyramid
                | ShapeKind::SineSegment
                | ShapeKind::ArrowBent
                | ShapeKind::ArrowUturn
                | ShapeKind::Pennant
                | ShapeKind::SpiralSquare
                | ShapeKind::Parabola
                | ShapeKind::SquareWave
                | ShapeKind::TriangularPrism
                | ShapeKind::Octahedron
                | ShapeKind::Cuboid
        )
    }

    pub fn is_closed(self) -> bool {
        !self.is_open_stroke()
    }

    /// Catalogue id for extended/gallery shapes whose `ShapeKind` maps to a
    /// single entry in `shape_bases/*.json` (used to build ready-made gallery
    /// geometry from the same canonical outline the recognizer matches).
    pub fn catalog_id(self) -> Option<&'static str> {
        Some(match self {
            ShapeKind::Segment => "segment",
            ShapeKind::Ray => "ray",
            ShapeKind::RightTriangle => "right_triangle",
            ShapeKind::Diamond => "rhombus",
            ShapeKind::Parallelogram => "parallelogram",
            ShapeKind::Trapezoid => "trapezoid",
            ShapeKind::Pentagon => "regular_pentagon",
            ShapeKind::Hexagon => "hexagon",
            ShapeKind::Octagon => "octagon",
            ShapeKind::Star => "star5",
            ShapeKind::Heart => "heart",
            ShapeKind::Cross => "cross_plus",
            ShapeKind::IsoscelesTrapezoid => "isosceles_trapezoid",
            ShapeKind::RightTrapezoid => "right_trapezoid",
            ShapeKind::IrregularPentagon => "irregular_pentagon",
            ShapeKind::Heptagon => "heptagon",
            ShapeKind::Nonagon => "nonagon",
            ShapeKind::Decagon => "decagon",
            ShapeKind::Dodecagon => "dodecagon",
            ShapeKind::Kite => "kite",
            ShapeKind::Star4 => "star4",
            ShapeKind::Star6 => "star6",
            ShapeKind::Star8 => "star8",
            ShapeKind::CurvedArrow => "arrow_curved",
            ShapeKind::BlockArrow => "arrow_block",
            ShapeKind::Chevron => "chevron",
            ShapeKind::Flag => "flag",
            ShapeKind::Crescent => "crescent",
            ShapeKind::Drop => "drop",
            ShapeKind::Cloud => "cloud",
            ShapeKind::Spiral => "spiral",
            ShapeKind::CrossX => "cross_x",
            ShapeKind::Lightning => "lightning",
            ShapeKind::Ring => "ring",
            ShapeKind::SquareBracket => "bracket_square",
            ShapeKind::CurlyBracket => "bracket_curly",
            ShapeKind::ReuleauxTriangle => "reuleaux_triangle",
            ShapeKind::ReuleauxPolygon => "reuleaux_polygon",
            ShapeKind::Lemniscate => "lemniscate",
            ShapeKind::Cardioid => "cardioid",
            ShapeKind::Superellipse => "superellipse",
            ShapeKind::Arbelos => "arbelos",
            ShapeKind::Pentagram => "pentagram",
            ShapeKind::Hexagram => "hexagram",
            ShapeKind::TruncatedTriangle => "truncated_triangle",
            ShapeKind::Cube => "cube",
            ShapeKind::Cylinder => "cylinder",
            ShapeKind::Cone => "cone",
            ShapeKind::Pyramid => "pyramid",
            ShapeKind::Torus => "torus",
            ShapeKind::SineSegment => "sine_segment",
            ShapeKind::Lissajous => "lissajous",
            ShapeKind::Capsule => "capsule",
            ShapeKind::Semicircle => "semicircle",
            ShapeKind::QuarterCircle => "quarter_circle",
            ShapeKind::Lens => "lens",
            ShapeKind::Arch => "arch",
            ShapeKind::Hendecagon => "hendecagon",
            ShapeKind::LShape => "l_shape",
            ShapeKind::TShape => "t_shape",
            ShapeKind::UShape => "u_shape",
            ShapeKind::HShape => "h_shape",
            ShapeKind::House => "house",
            ShapeKind::Shield => "shield",
            ShapeKind::Bowtie => "bowtie",
            ShapeKind::Ticket => "ticket",
            ShapeKind::ChamferedRectangle => "chamfered_rectangle",
            ShapeKind::Star3 => "star3",
            ShapeKind::Star7 => "star7",
            ShapeKind::Star9 => "star9",
            ShapeKind::Star10 => "star10",
            ShapeKind::Star12 => "star12",
            ShapeKind::ArrowBent => "arrow_bent",
            ShapeKind::ArrowUturn => "arrow_uturn",
            ShapeKind::ArrowDoubleBlock => "arrow_double_block",
            ShapeKind::Pennant => "pennant",
            ShapeKind::CursorPointer => "cursor_pointer",
            ShapeKind::DiamondGem => "diamond_gem",
            ShapeKind::Crown => "crown",
            ShapeKind::Bell => "bell",
            ShapeKind::Leaf => "leaf",
            ShapeKind::Bone => "bone",
            ShapeKind::Mushroom => "mushroom",
            ShapeKind::Flower => "flower",
            ShapeKind::Gear => "gear",
            ShapeKind::Key => "key",
            ShapeKind::Lock => "lock",
            ShapeKind::SpeechBubble => "speech_bubble",
            ShapeKind::Bookmark => "bookmark",
            ShapeKind::Astroid => "astroid",
            ShapeKind::Deltoid => "deltoid",
            ShapeKind::SpiralSquare => "spiral_square",
            ShapeKind::Parabola => "parabola",
            ShapeKind::SquareWave => "square_wave",
            ShapeKind::Trefoil => "trefoil",
            ShapeKind::Peanut => "peanut",
            ShapeKind::Kidney => "kidney",
            ShapeKind::TriangularPrism => "triangular_prism",
            ShapeKind::SphereWireframe => "sphere_wireframe",
            ShapeKind::Frustum => "frustum",
            ShapeKind::Octahedron => "octahedron",
            ShapeKind::Cuboid => "cuboid",
            _ => return None,
        })
    }
}

/// Every tool exposed by the toolbar, hotkeys and the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Select,
    #[default]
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
}

impl ToolKind {
    pub fn label(self) -> &'static str {
        match self {
            ToolKind::Select => "Select",
            ToolKind::Pen => "Pen",
            ToolKind::Pencil => "Pencil",
            ToolKind::Brush => "Brush",
            ToolKind::Highlighter => "Highlighter",
            ToolKind::Marker => "Marker",
            ToolKind::Eraser => "Eraser",
            ToolKind::Line => "Line",
            ToolKind::Arrow => "Arrow",
            ToolKind::DoubleArrow => "Double arrow",
            ToolKind::Rectangle => "Rectangle",
            ToolKind::RoundedRectangle => "Rounded rectangle",
            ToolKind::Circle => "Circle",
            ToolKind::Ellipse => "Ellipse",
            ToolKind::Triangle => "Triangle",
            ToolKind::Polygon => "Polygon",
            ToolKind::Freeform => "Freeform shape",
            ToolKind::Text => "Text",
            ToolKind::StickyNote => "Sticky note",
            ToolKind::NumberedMarker => "Numbered marker",
            ToolKind::Laser => "Laser pointer",
            ToolKind::Spotlight => "Spotlight",
            ToolKind::Ruler => "Ruler & measure",
            ToolKind::ColorPicker => "Color picker",
            ToolKind::Screenshot => "Screenshot region",
        }
    }

    pub fn freehand(self) -> Option<FreehandKind> {
        match self {
            ToolKind::Pen => Some(FreehandKind::Pen),
            ToolKind::Pencil => Some(FreehandKind::Pencil),
            ToolKind::Brush => Some(FreehandKind::Brush),
            ToolKind::Highlighter => Some(FreehandKind::Highlighter),
            ToolKind::Marker => Some(FreehandKind::Marker),
            _ => None,
        }
    }

    pub fn from_freehand(kind: FreehandKind) -> ToolKind {
        match kind {
            FreehandKind::Pen => ToolKind::Pen,
            FreehandKind::Pencil => ToolKind::Pencil,
            FreehandKind::Brush => ToolKind::Brush,
            FreehandKind::Highlighter => ToolKind::Highlighter,
            FreehandKind::Marker => ToolKind::Marker,
        }
    }

    pub fn shape_kind(self) -> Option<ShapeKind> {
        Some(match self {
            ToolKind::Line => ShapeKind::Line,
            ToolKind::Arrow => ShapeKind::Arrow,
            ToolKind::DoubleArrow => ShapeKind::DoubleArrow,
            ToolKind::Rectangle => ShapeKind::Rectangle,
            ToolKind::RoundedRectangle => ShapeKind::RoundedRectangle,
            ToolKind::Circle => ShapeKind::Circle,
            ToolKind::Ellipse => ShapeKind::Ellipse,
            ToolKind::Triangle => ShapeKind::Triangle,
            ToolKind::Polygon => ShapeKind::Polygon,
            ToolKind::Freeform => ShapeKind::Freeform,
            _ => return None,
        })
    }

    /// Tools that draw a freehand stroke while dragging.
    pub fn is_freehand(self) -> bool {
        self.freehand().is_some()
    }

    pub fn is_shape(self) -> bool {
        self.shape_kind().is_some()
    }

    /// Tools that are only meaningful while the mouse is being captured for drawing.
    pub fn needs_drawing_capture(self) -> bool {
        !matches!(
            self,
            ToolKind::Select | ToolKind::Laser | ToolKind::ColorPicker
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrokePoint {
    pub x: f32,
    pub y: f32,
    /// Width multiplier; 1.0 for uniform tools, 0.25–1.3 for the brush.
    pub pressure: f32,
}

impl StrokePoint {
    pub fn new(x: f32, y: f32, pressure: f32) -> Self {
        Self { x, y, pressure }
    }
    pub fn point(&self) -> Point {
        Point::new(self.x, self.y)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrokeData {
    pub kind: FreehandKind,
    pub points: Vec<StrokePoint>,
    pub width: f32,
    pub tip: TipShape,
    pub speed_sensitive: bool,
    pub seed: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ShapeGeometry {
    Line {
        start: Point,
        end: Point,
    },
    Rect(Rect),
    Ellipse(Rect),
    Circle {
        center: Point,
        radius: f32,
    },
    Triangle(Rect),
    Polygon {
        center: Point,
        radius: f32,
        sides: u32,
        angle_deg: f32,
    },
    Freeform(Vec<Point>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapeData {
    pub kind: ShapeKind,
    pub geometry: ShapeGeometry,
    pub width: f32,
    pub fill: Option<[u8; 3]>,
    pub corner_radius: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextData {
    /// Top-left of the (unstretched) text layout box in canvas coordinates.
    pub position: Point,
    pub text: String,
    pub font_family: String,
    /// Font size in physical pixels.
    pub size: f32,
    pub bold: bool,
    pub align: TextAlign,
    /// Horizontal stretch factor applied when resizing text non-uniformly.
    pub stretch_x: f32,
    /// Cached measured layout size `[width, height]` at `size` (before stretch).
    pub layout_size: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerData {
    pub center: Point,
    pub radius: f32,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StickyData {
    pub rect: Rect,
    pub text: String,
    pub text_size: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpotlightData {
    /// Elliptical hole in canvas coordinates.
    pub hole: Rect,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RulerData {
    pub start: Point,
    pub end: Point,
}

/// Placed raster image. `data` holds the original PNG/JPEG/BMP bytes encoded
/// as standard base64 so a `.luma` session is fully self-contained; `width`
/// and `height` are the natural pixel dimensions and `rect` is the canvas
/// rectangle the image is stretched to (before the object rotation).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageData {
    pub rect: Rect,
    pub width: u32,
    pub height: u32,
    pub data: String,
}

impl ImageData {
    /// Byte footprint of the embedded payload (used by history budgeting).
    pub fn payload_len(&self) -> usize {
        self.data.len()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ObjectGeometry {
    Stroke(StrokeData),
    Shape(ShapeData),
    Text(TextData),
    Marker(MarkerData),
    Sticky(StickyData),
    Spotlight(SpotlightData),
    Ruler(RulerData),
    Image(ImageData),
}

pub fn triangle_vertices(rect: Rect) -> [Point; 3] {
    [
        Point::new(rect.x + rect.w / 2.0, rect.y),
        Point::new(rect.right(), rect.bottom()),
        Point::new(rect.x, rect.bottom()),
    ]
}

pub fn polygon_vertices(center: Point, radius: f32, sides: u32, angle_deg: f32) -> Vec<Point> {
    let n = sides.clamp(3, 24);
    let start = (angle_deg - 90.0).to_radians();
    (0..n)
        .map(|i| {
            let a = start + i as f32 * 2.0 * PI / n as f32;
            Point::new(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect()
}

/// Signed normalised distance helpers for an ellipse.
fn ellipse_metric(rect: Rect, p: Point) -> (f32, f32) {
    let rx = (rect.w / 2.0).max(0.001);
    let ry = (rect.h / 2.0).max(0.001);
    let c = rect.center();
    let dx = p.x - c.x;
    let dy = p.y - c.y;
    let f = (dx / rx).powi(2) + (dy / ry).powi(2);
    let gx = dx / (rx * rx);
    let gy = dy / (ry * ry);
    let grad = 2.0 * (gx * gx + gy * gy).sqrt();
    let approx_distance = if grad > 1e-6 {
        (f - 1.0) / grad
    } else {
        -rx.min(ry)
    };
    (f, approx_distance)
}

fn scale_rect(rect: Rect, ox: f32, oy: f32, sx: f32, sy: f32) -> Rect {
    let a = Point::new(ox + (rect.x - ox) * sx, oy + (rect.y - oy) * sy);
    let b = Point::new(
        ox + (rect.right() - ox) * sx,
        oy + (rect.bottom() - oy) * sy,
    );
    Rect::from_points(a, b)
}

fn scale_point(p: Point, ox: f32, oy: f32, sx: f32, sy: f32) -> Point {
    Point::new(ox + (p.x - ox) * sx, oy + (p.y - oy) * sy)
}

impl ShapeGeometry {
    pub fn bounds(&self) -> Rect {
        match self {
            ShapeGeometry::Line { start, end } => Rect::from_points(*start, *end),
            ShapeGeometry::Rect(r) | ShapeGeometry::Ellipse(r) | ShapeGeometry::Triangle(r) => *r,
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
            ShapeGeometry::Freeform(pts) => points_bounds(pts),
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            ShapeGeometry::Line { start, end } => {
                *start = start.add(dx, dy);
                *end = end.add(dx, dy);
            }
            ShapeGeometry::Rect(r) | ShapeGeometry::Ellipse(r) | ShapeGeometry::Triangle(r) => {
                *r = r.translate(dx, dy);
            }
            ShapeGeometry::Circle { center, .. } => *center = center.add(dx, dy),
            ShapeGeometry::Polygon { center, .. } => *center = center.add(dx, dy),
            ShapeGeometry::Freeform(pts) => {
                for p in pts.iter_mut() {
                    *p = p.add(dx, dy);
                }
            }
        }
    }

    pub fn apply_scale(&mut self, ox: f32, oy: f32, sx: f32, sy: f32) {
        let avg = (sx.abs() + sy.abs()) / 2.0;
        match self {
            ShapeGeometry::Line { start, end } => {
                *start = scale_point(*start, ox, oy, sx, sy);
                *end = scale_point(*end, ox, oy, sx, sy);
            }
            ShapeGeometry::Rect(r) | ShapeGeometry::Ellipse(r) | ShapeGeometry::Triangle(r) => {
                *r = scale_rect(*r, ox, oy, sx, sy);
            }
            ShapeGeometry::Circle { center, radius } => {
                *center = scale_point(*center, ox, oy, sx, sy);
                *radius = (*radius * avg).max(0.5);
            }
            ShapeGeometry::Polygon { center, radius, .. } => {
                *center = scale_point(*center, ox, oy, sx, sy);
                *radius = (*radius * avg).max(0.5);
            }
            ShapeGeometry::Freeform(pts) => {
                for p in pts.iter_mut() {
                    *p = scale_point(*p, ox, oy, sx, sy);
                }
            }
        }
    }
}

pub fn points_bounds(pts: &[Point]) -> Rect {
    if pts.is_empty() {
        return Rect::default();
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in pts {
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

fn hit_triangle(p: Point, r: Rect, half: f32, filled: bool) -> bool {
    let verts = triangle_vertices(r);
    if filled && point_in_polygon(p, &verts) {
        return true;
    }
    distance_point_polyline_closed(p, &verts) <= half
}

fn hit_polygon(
    p: Point,
    center: Point,
    radius: f32,
    sides: u32,
    angle_deg: f32,
    half: f32,
    filled: bool,
) -> bool {
    let n = sides.clamp(3, 24) as usize;
    let start = (angle_deg - 90.0).to_radians();
    let mut verts = [Point::new(0.0, 0.0); 24];
    for (i, slot) in verts.iter_mut().enumerate().take(n) {
        let a = start + i as f32 * 2.0 * PI / n as f32;
        *slot = Point::new(center.x + radius * a.cos(), center.y + radius * a.sin());
    }
    let verts = &verts[..n];
    if filled && point_in_polygon(p, verts) {
        return true;
    }
    distance_point_polyline_closed(p, verts) <= half
}

/// Bounding box of stroke points, computed in a single pass without building
/// an intermediate `Vec<Point>` (called for every stroke on every frame).
pub fn stroke_points_bounds(points: &[StrokePoint]) -> Rect {
    if points.is_empty() {
        return Rect::default();
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in points {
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

impl ShapeData {
    /// Vertices of polygon-like shapes, or `None` for line-like geometry.
    /// Uses the same kind-driven discriminant as the renderer so recognised or
    /// legacy shapes whose kind says Circle/Ellipse/Triangle keep a matching
    /// hit region.
    pub fn outline_points(&self) -> Option<Vec<Point>> {
        match (&self.kind, &self.geometry) {
            (
                ShapeKind::Triangle,
                ShapeGeometry::Rect(r) | ShapeGeometry::Ellipse(r) | ShapeGeometry::Triangle(r),
            ) => Some(triangle_vertices(*r).to_vec()),
            (_, ShapeGeometry::Triangle(r)) => Some(triangle_vertices(*r).to_vec()),
            (
                _,
                ShapeGeometry::Polygon {
                    center,
                    radius,
                    sides,
                    angle_deg,
                },
            ) => Some(polygon_vertices(*center, *radius, *sides, *angle_deg)),
            (_, ShapeGeometry::Freeform(pts)) => Some(pts.clone()),
            _ => None,
        }
    }

    pub fn hit_test(&self, p: Point, tolerance: f32) -> bool {
        let half = self.width * 0.5 + tolerance;
        let filled = self.fill.is_some();
        match (&self.kind, &self.geometry) {
            (
                ShapeKind::Line | ShapeKind::Arrow | ShapeKind::DoubleArrow,
                ShapeGeometry::Line { start, end },
            ) => distance_point_segment(p, *start, *end) <= half.max(tolerance + 3.0),
            // The renderer draws an oval for Circle/Ellipse kinds even when the
            // stored geometry is the bounding rectangle (legacy/recognised).
            (
                ShapeKind::Circle | ShapeKind::Ellipse,
                ShapeGeometry::Rect(r) | ShapeGeometry::Ellipse(r) | ShapeGeometry::Triangle(r),
            )
            | (_, ShapeGeometry::Ellipse(r)) => {
                let (f, dist) = ellipse_metric(*r, p);
                (filled && f <= 1.0) || dist.abs() <= half
            }
            (ShapeKind::Triangle, ShapeGeometry::Rect(r) | ShapeGeometry::Triangle(r)) => {
                hit_triangle(p, *r, half, filled)
            }
            (_, ShapeGeometry::Triangle(r)) => hit_triangle(p, *r, half, filled),
            (_, ShapeGeometry::Circle { center, radius }) => {
                let r = Rect::from_xywh(
                    center.x - radius,
                    center.y - radius,
                    radius * 2.0,
                    radius * 2.0,
                );
                let (f, dist) = ellipse_metric(r, p);
                (filled && f <= 1.0) || dist.abs() <= half
            }
            (
                _,
                ShapeGeometry::Polygon {
                    center,
                    radius,
                    sides,
                    angle_deg,
                },
            ) => hit_polygon(p, *center, *radius, *sides, *angle_deg, half, filled),
            (_, ShapeGeometry::Rect(r)) => {
                if filled && r.contains(p) {
                    return true;
                }
                if !r.inflate(half).contains(p) {
                    return false;
                }
                let corners = [
                    Point::new(r.x, r.y),
                    Point::new(r.right(), r.y),
                    Point::new(r.right(), r.bottom()),
                    Point::new(r.x, r.bottom()),
                ];
                for i in 0..4 {
                    if distance_point_segment(p, corners[i], corners[(i + 1) % 4]) <= half {
                        return true;
                    }
                }
                false
            }
            (_, ShapeGeometry::Freeform(pts)) => {
                if pts.len() < 2 {
                    return false;
                }
                if self.kind.is_closed() {
                    if filled && pts.len() >= 3 && point_in_polygon(p, pts) {
                        return true;
                    }
                    distance_point_polyline_closed(p, pts) <= half
                } else {
                    super::geometry::distance_point_polyline_open(p, pts) <= half
                }
            }
            // A `Line` geometry on a non-line kind is not drawn by the renderer.
            (_, ShapeGeometry::Line { .. }) => false,
        }
    }
}

impl ObjectGeometry {
    pub fn local_bounds(&self) -> Rect {
        match self {
            ObjectGeometry::Stroke(s) => stroke_points_bounds(&s.points).inflate(s.width * 0.75),
            ObjectGeometry::Shape(s) => s.geometry.bounds().inflate(s.width * 0.5),
            ObjectGeometry::Text(t) => Rect::from_xywh(
                t.position.x,
                t.position.y,
                t.layout_size[0].max(4.0) * t.stretch_x,
                t.layout_size[1].max(1.0),
            ),
            ObjectGeometry::Marker(m) => Rect::from_xywh(
                m.center.x - m.radius,
                m.center.y - m.radius,
                m.radius * 2.0,
                m.radius * 2.0,
            ),
            ObjectGeometry::Sticky(s) => s.rect,
            ObjectGeometry::Spotlight(s) => s.hole,
            ObjectGeometry::Ruler(r) => Rect::from_points(r.start, r.end).inflate(18.0),
            ObjectGeometry::Image(i) => i.rect,
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            ObjectGeometry::Stroke(s) => {
                for p in &mut s.points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            ObjectGeometry::Shape(s) => s.geometry.translate(dx, dy),
            ObjectGeometry::Text(t) => t.position = t.position.add(dx, dy),
            ObjectGeometry::Marker(m) => m.center = m.center.add(dx, dy),
            ObjectGeometry::Sticky(s) => s.rect = s.rect.translate(dx, dy),
            ObjectGeometry::Spotlight(s) => s.hole = s.hole.translate(dx, dy),
            ObjectGeometry::Ruler(r) => {
                r.start = r.start.add(dx, dy);
                r.end = r.end.add(dx, dy);
            }
            ObjectGeometry::Image(i) => i.rect = i.rect.translate(dx, dy),
        }
    }

    /// Scale geometry in canvas space around `(ox, oy)`. Scale factors may be
    /// different for x and y; callers clamp them so objects never collapse.
    pub fn apply_scale(&mut self, ox: f32, oy: f32, sx: f32, sy: f32) {
        let avg = ((sx.abs() + sy.abs()) / 2.0).max(0.01);
        match self {
            ObjectGeometry::Stroke(s) => {
                for p in &mut s.points {
                    let np = scale_point(p.point(), ox, oy, sx, sy);
                    p.x = np.x;
                    p.y = np.y;
                }
                s.width = (s.width * avg).clamp(0.5, 400.0);
            }
            ObjectGeometry::Shape(s) => {
                s.geometry.apply_scale(ox, oy, sx, sy);
                s.width = (s.width * avg).clamp(0.5, 400.0);
                s.corner_radius = (s.corner_radius * avg).clamp(0.0, 4000.0);
            }
            ObjectGeometry::Text(t) => {
                t.position = scale_point(t.position, ox, oy, sx, sy);
                t.size = (t.size * sy.abs()).clamp(6.0, 800.0);
                t.stretch_x = (t.stretch_x * sx.abs() / sy.abs().max(0.05)).clamp(0.25, 4.0);
                // Keep layout height coherent; width follows the formula below.
                t.layout_size[1] *= sy.abs();
                t.layout_size[0] *= sy.abs();
            }
            ObjectGeometry::Marker(m) => {
                m.center = scale_point(m.center, ox, oy, sx, sy);
                m.radius = (m.radius * avg).clamp(6.0, 300.0);
            }
            ObjectGeometry::Sticky(s) => {
                s.rect = scale_rect(s.rect, ox, oy, sx, sy);
                s.rect.w = s.rect.w.max(80.0);
                s.rect.h = s.rect.h.max(60.0);
                s.text_size = (s.text_size * avg).clamp(8.0, 200.0);
            }
            ObjectGeometry::Spotlight(s) => {
                s.hole = scale_rect(s.hole, ox, oy, sx, sy);
            }
            ObjectGeometry::Ruler(r) => {
                r.start = scale_point(r.start, ox, oy, sx, sy);
                r.end = scale_point(r.end, ox, oy, sx, sy);
            }
            ObjectGeometry::Image(i) => {
                let mut r = scale_rect(i.rect, ox, oy, sx, sy);
                // Keep the aspect-ratio handles usable; never let an image
                // collapse to zero or invert.
                r.w = r.w.max(16.0);
                r.h = r.h.max(16.0);
                i.rect = r;
            }
        }
    }

    pub fn hit_test(&self, p: Point, tolerance: f32) -> bool {
        self.hit_test_scaled(p, tolerance, RULER_GRAB_TOLERANCE)
    }

    /// Like [`hit_test`](Self::hit_test) but with an explicit ruler grab radius
    /// in local canvas units. The engine passes `14 / zoom` so the ruler stays
    /// equally easy to grab at every zoom level.
    pub fn hit_test_scaled(&self, p: Point, tolerance: f32, ruler_tolerance: f32) -> bool {
        match self {
            ObjectGeometry::Stroke(s) => {
                if s.points.is_empty() {
                    return false;
                }
                if s.points.len() == 1 {
                    let sp = &s.points[0];
                    let radius = s.width * 0.5 * sp.pressure.max(0.3) + tolerance;
                    return p.distance(sp.point()) <= radius;
                }
                for w in s.points.windows(2) {
                    let a = &w[0];
                    let b = &w[1];
                    let width_scale = (a.pressure + b.pressure) * 0.5;
                    let radius = s.width * 0.5 * width_scale.max(0.3) + tolerance;
                    if distance_point_segment(p, a.point(), b.point()) <= radius {
                        return true;
                    }
                }
                false
            }
            ObjectGeometry::Shape(s) => s.hit_test(p, tolerance),
            ObjectGeometry::Text(t) => {
                let r = Rect::from_xywh(
                    t.position.x,
                    t.position.y,
                    t.layout_size[0] * t.stretch_x,
                    t.layout_size[1],
                );
                r.inflate(tolerance.max(4.0)).contains(p)
            }
            ObjectGeometry::Marker(m) => p.distance(m.center) <= m.radius + tolerance,
            ObjectGeometry::Sticky(s) => s.rect.inflate(tolerance * 0.5).contains(p),
            ObjectGeometry::Spotlight(s) => {
                let (f, _) = ellipse_metric(s.hole, p);
                f <= 1.0 || s.hole.inflate(6.0).contains(p)
            }
            ObjectGeometry::Ruler(r) => {
                distance_point_segment(p, r.start, r.end) <= ruler_tolerance.max(0.0) + tolerance
            }
            ObjectGeometry::Image(i) => i.rect.inflate(tolerance * 0.5).contains(p),
        }
    }
}

/// Default extra grab radius around ruler lines, in canvas units at zoom 1.
/// Engine hit-testing divides it by the zoom so it stays constant on screen.
pub const RULER_GRAB_TOLERANCE: f32 = 14.0;

/// A placed object on a canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub id: u64,
    /// Clockwise rotation in degrees around the object's local bounds centre.
    pub rotation: f32,
    /// Overall opacity multiplier, 0.02 – 1.0.
    pub opacity: f32,
    pub color: [u8; 3],
    pub geometry: ObjectGeometry,
}

impl Object {
    pub fn new(id: u64, geometry: ObjectGeometry, color: [u8; 3], opacity: f32) -> Self {
        Self {
            id,
            rotation: 0.0,
            opacity: opacity.clamp(0.02, 1.0),
            color,
            geometry,
        }
    }

    pub fn local_bounds(&self) -> Rect {
        self.geometry.local_bounds()
    }

    pub fn pivot(&self) -> Point {
        self.local_bounds().center()
    }

    /// Axis-aligned bounding box in canvas space including rotation.
    pub fn world_aabb(&self) -> Rect {
        let local = self.local_bounds();
        local.rotated_aabb(local.center(), self.rotation)
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.geometry.translate(dx, dy);
    }

    pub fn rotate_by(&mut self, delta_deg: f32) {
        self.rotation = normalize_angle(self.rotation + delta_deg);
    }

    /// Inverse of `rotate_by`-style rotation for hit testing.
    pub fn world_to_local(&self, p: Point) -> Point {
        rotate_point(p, self.pivot(), -self.rotation)
    }

    pub fn local_to_world(&self, p: Point) -> Point {
        rotate_point(p, self.pivot(), self.rotation)
    }

    pub fn hit_test(&self, world_pt: Point, tolerance: f32) -> bool {
        self.hit_test_scaled(world_pt, tolerance, RULER_GRAB_TOLERANCE)
    }

    /// Hit-test with a zoom-aware ruler grab radius (local canvas units).
    pub fn hit_test_scaled(&self, world_pt: Point, tolerance: f32, ruler_tolerance: f32) -> bool {
        let local = self.world_to_local(world_pt);
        self.geometry
            .hit_test_scaled(local, tolerance, ruler_tolerance)
    }

    /// The four oriented corners of the local bounding box in world space.
    pub fn oriented_corners(&self) -> [Point; 4] {
        let b = self.local_bounds();
        let c = b.center();
        [
            self.local_to_world(Point::new(b.x, b.y)),
            self.local_to_world(Point::new(b.right(), b.y)),
            self.local_to_world(Point::new(b.right(), b.bottom())),
            self.local_to_world(Point::new(b.x, b.bottom())),
        ]
        .map(|p| {
            let _ = c;
            p
        })
    }

    /// Short label for status readouts.
    pub fn kind_label(&self) -> &'static str {
        match &self.geometry {
            ObjectGeometry::Stroke(s) => s.kind.label(),
            ObjectGeometry::Shape(s) => s.kind.label(),
            ObjectGeometry::Text(_) => "Text",
            ObjectGeometry::Marker(_) => "Marker",
            ObjectGeometry::Sticky(_) => "Sticky note",
            ObjectGeometry::Spotlight(_) => "Spotlight",
            ObjectGeometry::Ruler(_) => "Ruler",
            ObjectGeometry::Image(_) => "Image",
        }
    }
}

pub fn normalize_angle(deg: f32) -> f32 {
    let mut d = deg % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d <= -180.0 {
        d += 360.0;
    }
    d
}

/// Convert a transform from local (unrotated) geometry into world movement
/// keeping the anchor point `anchor_local` fixed in world space. Used by the
/// resize handles for rotated objects.
pub fn compensate_rotation_anchor(
    obj: &mut Object,
    anchor_local: Point,
    anchor_world_before: Point,
) {
    let new_pivot = obj.pivot();
    let anchor_world_after = obj.local_to_world(anchor_local);
    let dx = anchor_world_before.x - anchor_world_after.x;
    let dy = anchor_world_before.y - anchor_world_after.y;
    if dx.is_finite() && dy.is_finite() {
        obj.translate(dx, dy);
    }
    let _ = new_pivot;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke_obj() -> Object {
        let s = StrokeData {
            kind: FreehandKind::Pen,
            points: vec![
                StrokePoint::new(10.0, 10.0, 1.0),
                StrokePoint::new(110.0, 10.0, 1.0),
            ],
            width: 8.0,
            tip: TipShape::Round,
            speed_sensitive: false,
            seed: 1,
        };
        Object::new(1, ObjectGeometry::Stroke(s), [255, 0, 0], 1.0)
    }

    #[test]
    fn stroke_hit_test_respects_width_and_tolerance() {
        let o = stroke_obj();
        assert!(o.hit_test(Point::new(60.0, 13.0), 0.0)); // 3px from centre line, half width 4
        assert!(!o.hit_test(Point::new(60.0, 15.0), 0.0)); // 5px away, outside 4px half-width
        assert!(!o.hit_test(Point::new(60.0, 30.0), 0.0));
        assert!(o.hit_test(Point::new(60.0, 30.0), 20.0));
    }

    #[test]
    fn rotating_changes_world_aabb_and_hit_testing() {
        let mut o = stroke_obj();
        let before = o.world_aabb();
        assert!(before.w > before.h);
        o.rotate_by(90.0);
        let after = o.world_aabb();
        assert!(
            after.h > after.w,
            "rotated stroke should be taller than wide: {after:?}"
        );
        // Original horizontal stroke no longer occupies its old point.
        let pivot = o.pivot();
        assert!(!o.hit_test(Point::new(20.0, 10.0), 0.0));
        assert!(
            o.hit_test(Point::new(pivot.x, pivot.y - 40.0), 2.0),
            "vertical stroke should pass above pivot"
        );
    }

    #[test]
    fn rectangle_fill_and_outline_hit_testing() {
        let mut s = ShapeData {
            kind: ShapeKind::Rectangle,
            geometry: ShapeGeometry::Rect(Rect::from_xywh(0.0, 0.0, 100.0, 60.0)),
            width: 4.0,
            fill: None,
            corner_radius: 0.0,
        };
        assert!(
            !s.hit_test(Point::new(50.0, 30.0), 0.0),
            "unfilled rect interior is not hittable"
        );
        assert!(s.hit_test(Point::new(50.0, 2.0), 0.0));
        assert!(s.hit_test(Point::new(50.0, 0.0), 2.0));
        s.fill = Some([255, 0, 0]);
        assert!(s.hit_test(Point::new(50.0, 30.0), 0.0));
        assert!(!s.hit_test(Point::new(150.0, 30.0), 0.0));
    }

    #[test]
    fn circle_hit_testing() {
        let s = ShapeData {
            kind: ShapeKind::Circle,
            geometry: ShapeGeometry::Circle {
                center: Point::new(100.0, 100.0),
                radius: 50.0,
            },
            width: 4.0,
            fill: Some([0, 0, 0]),
            corner_radius: 0.0,
        };
        assert!(s.hit_test(Point::new(100.0, 100.0), 0.0));
        assert!(s.hit_test(Point::new(148.0, 100.0), 0.0));
        assert!(!s.hit_test(Point::new(155.0, 100.0), 0.0));
        assert!(
            !s.hit_test(Point::new(140.0, 140.0), 0.0),
            "corner outside circle"
        );
    }

    #[test]
    fn triangle_and_polygon_hit_testing() {
        let tri = ShapeData {
            kind: ShapeKind::Triangle,
            geometry: ShapeGeometry::Triangle(Rect::from_xywh(0.0, 0.0, 100.0, 100.0)),
            width: 3.0,
            fill: Some([0, 0, 0]),
            corner_radius: 0.0,
        };
        assert!(tri.hit_test(Point::new(50.0, 80.0), 0.0));
        assert!(
            !tri.hit_test(Point::new(10.0, 10.0), 0.0),
            "top-left corner is outside triangle"
        );

        let poly = ShapeData {
            kind: ShapeKind::Polygon,
            geometry: ShapeGeometry::Polygon {
                center: Point::new(0.0, 0.0),
                radius: 50.0,
                sides: 6,
                angle_deg: 0.0,
            },
            width: 2.0,
            fill: Some([0, 0, 0]),
            corner_radius: 0.0,
        };
        assert!(poly.hit_test(Point::new(0.0, 0.0), 0.0));
        assert!(poly.hit_test(Point::new(0.0, -45.0), 0.0));
        assert!(!poly.hit_test(Point::new(45.0, -45.0), 0.0));
        assert_eq!(
            polygon_vertices(Point::new(0.0, 0.0), 10.0, 4, 0.0).len(),
            4
        );
    }

    #[test]
    fn translate_and_scale_geometry() {
        let mut o = stroke_obj();
        o.translate(5.0, -5.0);
        let b = o.local_bounds();
        assert!(
            (b.x - 9.0).abs() < 0.01 && (b.y - -1.0).abs() < 0.01,
            "bounds {b:?}"
        );
        let pivot_old = o.pivot();
        o.geometry.apply_scale(pivot_old.x, pivot_old.y, 2.0, 2.0);
        let b2 = o.local_bounds();
        assert!(
            b2.w > b.w * 1.8,
            "width should roughly double: {} -> {}",
            b.w,
            b2.w
        );
    }

    #[test]
    fn text_and_sticky_bounds() {
        let t = Object::new(
            2,
            ObjectGeometry::Text(TextData {
                position: Point::new(100.0, 200.0),
                text: "Hello".into(),
                font_family: "Segoe UI".into(),
                size: 30.0,
                bold: false,
                align: TextAlign::Left,
                stretch_x: 1.0,
                layout_size: [80.0, 36.0],
            }),
            [255, 255, 255],
            1.0,
        );
        let b = t.local_bounds();
        assert_eq!((b.x, b.y, b.w, b.h), (100.0, 200.0, 80.0, 36.0));
        assert!(t.hit_test(Point::new(140.0, 218.0), 0.0));
        assert!(!t.hit_test(Point::new(50.0, 218.0), 0.0));

        let mut t2 = t.clone();
        t2.geometry.apply_scale(100.0, 200.0, 2.0, 1.5);
        if let ObjectGeometry::Text(td) = &t2.geometry {
            assert!((td.size - 45.0).abs() < 0.01);
            assert!((td.stretch_x - (2.0 / 1.5)).abs() < 0.01);
            assert!((t2.local_bounds().w - 80.0 * 2.0).abs() < 0.5);
        } else {
            panic!();
        }
    }

    #[test]
    fn angle_normalisation() {
        assert_eq!(normalize_angle(370.0), 10.0);
        assert_eq!(normalize_angle(-370.0), -10.0);
        assert_eq!(normalize_angle(180.0), 180.0);
        assert_eq!(normalize_angle(540.0), 180.0);
        assert_eq!(normalize_angle(-180.0), 180.0);
    }

    #[test]
    fn freehand_geometry_kind_order() {
        let mut t = ObjectGeometry::Text(TextData {
            position: Point::new(0.0, 0.0),
            text: "A".into(),
            font_family: "Segoe UI".into(),
            size: 20.0,
            bold: false,
            align: TextAlign::Left,
            stretch_x: 1.0,
            layout_size: [12.0, 24.0],
        });
        t.translate(10.0, 10.0);
        assert_eq!(t.local_bounds().x, 10.0);
        assert!(ToolKind::Highlighter.is_freehand());
        assert_eq!(
            ToolKind::from_freehand(FreehandKind::Brush),
            ToolKind::Brush
        );
        assert_eq!(
            ToolKind::DoubleArrow.shape_kind(),
            Some(ShapeKind::DoubleArrow)
        );
    }
}
