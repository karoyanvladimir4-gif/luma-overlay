//! Shape catalog: loads the two ready-to-use shape bases (`shape_bases/`):
//!
//! * `base_user_geometry` — understandable geometric base with tolerance rules
//!   per power mode (`light` / `medium` / `ultra`);
//! * `base_pro_invariant` — invariant descriptor base with Fourier/radial/
//!   turning/curvature descriptors, feature weights per algorithm, confusion
//!   penalties and multi-candidate metadata.
//!
//! Both files are embedded at compile time so the executable is self-contained.
//! The two bases share the same shape ids (112 shapes grouped into five
//! categories); the user selects which base + power + algorithm to use.

use super::geometry::Point;
use super::objects::ShapeKind;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;

/// Strength of auto-correction and tolerance for imperfect strokes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShapePower {
    /// Only obvious hand jitter / tiny gaps; strict match required.
    Light,
    /// Balanced: straightens angles, sides, proportions, closes contours.
    #[default]
    Medium,
    /// Aggressive recovery of very rough sketches with top candidates.
    Ultra,
}

impl ShapePower {
    pub fn label(self) -> &'static str {
        match self {
            ShapePower::Light => "Light",
            ShapePower::Medium => "Medium",
            ShapePower::Ultra => "Ultra",
        }
    }
    pub fn index(self) -> usize {
        match self {
            ShapePower::Light => 0,
            ShapePower::Medium => 1,
            ShapePower::Ultra => 2,
        }
    }
    pub const ALL: [ShapePower; 3] = [ShapePower::Light, ShapePower::Medium, ShapePower::Ultra];
}

/// Analysis depth / algorithm family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShapeAlgorithm {
    /// Fast geometric analysis: polygon approximation, corners, bbox/aspect, closure.
    Geometric,
    /// Structural-vector invariants: normalised scale/rotation/centre, curvature,
    /// radial signature, symmetry and relative edge lengths.
    #[default]
    VectorInvariant,
    /// Multi-hypothesis deep ranking with partial/composite hypotheses,
    /// confusion penalties, stroke history and alternative candidates.
    MultiCandidate,
}

impl ShapeAlgorithm {
    pub fn label(self) -> &'static str {
        match self {
            ShapeAlgorithm::Geometric => "Geometric",
            ShapeAlgorithm::VectorInvariant => "Vector invariant",
            ShapeAlgorithm::MultiCandidate => "Multi candidate",
        }
    }
    pub fn index(self) -> usize {
        match self {
            ShapeAlgorithm::Geometric => 0,
            ShapeAlgorithm::VectorInvariant => 1,
            ShapeAlgorithm::MultiCandidate => 2,
        }
    }
    pub const ALL: [ShapeAlgorithm; 3] = [
        ShapeAlgorithm::Geometric,
        ShapeAlgorithm::VectorInvariant,
        ShapeAlgorithm::MultiCandidate,
    ];
}

/// Which of the two ready-made shape bases drives matching.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShapeBaseId {
    /// `base_user_geometry`: simple geometry + tolerance rules.
    #[default]
    BaseUserGeometry,
    /// `base_pro_invariant`: rich descriptors + weights + confusion penalties.
    BaseProInvariant,
}

impl ShapeBaseId {
    pub fn label(self) -> &'static str {
        match self {
            ShapeBaseId::BaseUserGeometry => "User / Geometric",
            ShapeBaseId::BaseProInvariant => "Engineering / Invariant",
        }
    }
    pub const ALL: [ShapeBaseId; 2] =
        [ShapeBaseId::BaseUserGeometry, ShapeBaseId::BaseProInvariant];
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tolerance {
    pub min_confidence: f32,
    pub max_noise: f32,
    pub angle_tolerance_deg: f32,
    pub closure_tolerance: f32,
    pub aspect_tolerance: f32,
    pub allow_self_intersection: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FeatureWeights {
    pub contour: f32,
    pub radial: f32,
    pub turning: f32,
    pub symmetry: f32,
    pub topology: f32,
    pub edge: f32,
    pub prior: f32,
}

impl FeatureWeights {
    pub fn get(&self, idx: usize) -> f32 {
        match idx {
            0 => self.contour,
            1 => self.radial,
            2 => self.turning,
            3 => self.symmetry,
            4 => self.topology,
            5 => self.edge,
            _ => self.prior,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeDescriptors {
    pub fourier_magnitudes: Vec<f32>,
    pub radial_profile: Vec<f32>,
    pub turning_histogram: Vec<f32>,
    pub mean_turn: f32,
    pub max_turn: f32,
    pub total_turn: f32,
    pub inflection_count: f32,
    pub edge_length_ratios: Vec<f32>,
    pub rotational_order: u32,
    pub reflection_axes: u32,
    pub bbox_aspect: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TopologyType {
    #[default]
    SimpleClosed,
    SelfIntersectingClosed,
    Open,
}

#[derive(Clone, Debug, Default)]
pub struct ShapeTopology {
    pub kind: TopologyType,
    pub euler_characteristic: i32,
    pub self_intersections: i32,
    pub holes: u32,
}

#[derive(Clone, Debug, Default)]
pub struct MultiCandidateMeta {
    pub prior: f32,
    pub allow_partial_match: bool,
    pub allow_composite: bool,
    pub history_window: usize,
    pub history_bonus: f32,
    pub ambiguity_delta: [f32; 3],
}

#[derive(Clone, Debug, Default)]
pub struct ProThresholds {
    pub min_confidence: [f32; 3],
    pub ambiguity_delta: [f32; 3],
    pub rms_sigma: [f32; 3],
    pub rotation_search: [bool; 3],
    pub allow_partial: [bool; 3],
    pub return_top_k: usize,
}

#[derive(Clone, Debug)]
pub struct CatalogEntry {
    pub id: String,
    pub index: usize,
    pub name_ru: String,
    pub name_en: String,
    pub category: String,
    pub kind: ShapeKind,
    pub closed: bool,
    pub alias_of: Option<String>,
    pub vertices: u32,
    pub segments: u32,
    pub match_priority: f32,
    /// Normalized canonical outline (centroid 0, unit RMS radius), sampled.
    pub outline: Vec<Point>,
    pub key_vertices: Vec<Point>,
    pub tolerances: [Tolerance; 3],
    pub topology: ShapeTopology,
    pub descriptors: ShapeDescriptors,
    pub weights: [FeatureWeights; 3],
    pub confusion_pairs: Vec<(String, f32)>,
    pub multi: MultiCandidateMeta,
}

pub struct ShapeCatalog {
    pub entries: Vec<CatalogEntry>,
    pub by_id: HashMap<String, usize>,
    pub pro_thresholds: ProThresholds,
    pub user_tolerance_matrix: [Tolerance; 3],
    pub category_counts: Vec<(String, usize)>,
}

impl ShapeCatalog {
    pub fn global() -> &'static ShapeCatalog {
        static CATALOG: OnceLock<ShapeCatalog> = OnceLock::new();
        CATALOG.get_or_init(|| ShapeCatalog::load().expect("embedded shape bases must parse"))
    }

    pub fn get(&self, id: &str) -> Option<&CatalogEntry> {
        self.by_id.get(id).map(|i| &self.entries[*i])
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Thresholds for the selected base, power and algorithm.
    pub fn min_confidence(
        &self,
        base: ShapeBaseId,
        power: ShapePower,
        algo: ShapeAlgorithm,
    ) -> f32 {
        match base {
            ShapeBaseId::BaseUserGeometry => {
                self.user_tolerance_matrix[power.index()].min_confidence
            }
            ShapeBaseId::BaseProInvariant => {
                // Algorithm 3 (multi_candidate) explores a wider hypothesis set
                // and accepts slightly lower-confidence best candidates; the
                // ambiguity popover then offers alternatives.
                let base_v = self.pro_thresholds.min_confidence[power.index()];
                match algo {
                    ShapeAlgorithm::Geometric => base_v + 0.02,
                    ShapeAlgorithm::VectorInvariant => base_v,
                    ShapeAlgorithm::MultiCandidate => (base_v - 0.03).max(0.20),
                }
            }
        }
    }

    pub fn ambiguity_delta(
        &self,
        base: ShapeBaseId,
        power: ShapePower,
        algo: ShapeAlgorithm,
    ) -> f32 {
        let base_delta = match base {
            ShapeBaseId::BaseUserGeometry => [0.035, 0.06, 0.09][power.index()],
            ShapeBaseId::BaseProInvariant => self.pro_thresholds.ambiguity_delta[power.index()],
        };
        match algo {
            ShapeAlgorithm::Geometric => base_delta * 0.85,
            ShapeAlgorithm::VectorInvariant => base_delta,
            ShapeAlgorithm::MultiCandidate => base_delta * 1.25,
        }
    }

    pub fn rms_sigma(&self, base: ShapeBaseId, power: ShapePower, algo: ShapeAlgorithm) -> f32 {
        let base_sigma = match base {
            ShapeBaseId::BaseUserGeometry => [0.09, 0.13, 0.19][power.index()],
            ShapeBaseId::BaseProInvariant => self.pro_thresholds.rms_sigma[power.index()],
        };
        match algo {
            ShapeAlgorithm::Geometric => base_sigma * 1.1,
            ShapeAlgorithm::VectorInvariant => base_sigma * 0.95,
            ShapeAlgorithm::MultiCandidate => base_sigma * 1.08,
        }
    }

    pub fn top_k(&self, power: ShapePower, algo: ShapeAlgorithm) -> usize {
        match algo {
            ShapeAlgorithm::Geometric => 3,
            ShapeAlgorithm::VectorInvariant => 4,
            ShapeAlgorithm::MultiCandidate => match power {
                ShapePower::Light => 4,
                ShapePower::Medium => 5,
                ShapePower::Ultra => 6,
            },
        }
    }

    fn load() -> Result<Self, String> {
        let user_raw: RawUserBase =
            serde_json::from_str(include_str!("../../../shape_bases/base_user_geometry.json"))
                .map_err(|e| format!("base_user_geometry.json: {e}"))?;
        let pro_raw: RawProBase =
            serde_json::from_str(include_str!("../../../shape_bases/base_pro_invariant.json"))
                .map_err(|e| format!("base_pro_invariant.json: {e}"))?;
        if user_raw.shapes.len() != pro_raw.shapes.len() {
            return Err("shape bases have different lengths".into());
        }
        let mut entries = Vec::with_capacity(user_raw.shapes.len());
        let mut by_id = HashMap::new();
        for (u, p) in user_raw.shapes.iter().zip(pro_raw.shapes.iter()) {
            if u.id != p.id {
                return Err(format!(
                    "shape ids differ between bases: {} vs {}",
                    u.id, p.id
                ));
            }
            let kind = parse_kind(&u.kind)
                .ok_or_else(|| format!("unknown shape kind `{}` for {}", u.kind, u.id))?;
            let outline: Vec<Point> = u
                .template
                .outline
                .iter()
                .map(|p| Point::new(p[0], p[1]))
                .collect();
            let key_vertices: Vec<Point> = u
                .template
                .key_vertices
                .iter()
                .map(|p| Point::new(p[0], p[1]))
                .collect();
            let tolerances = [
                tol_from_raw(&u.tolerances.light),
                tol_from_raw(&u.tolerances.medium),
                tol_from_raw(&u.tolerances.ultra),
            ];
            let weights = [
                weights_from_raw(&p.feature_weights.geometric),
                weights_from_raw(&p.feature_weights.vector_invariant),
                weights_from_raw(&p.feature_weights.multi_candidate),
            ];
            let idx = entries.len();
            by_id.insert(u.id.clone(), idx);
            entries.push(CatalogEntry {
                id: u.id.clone(),
                index: idx,
                name_ru: u.name.ru.clone(),
                name_en: u.name.en.clone(),
                category: u.category.clone(),
                kind,
                closed: u.closed,
                alias_of: u.alias_of.clone(),
                vertices: u.vertices,
                segments: u.segments,
                match_priority: u.match_priority,
                outline,
                key_vertices,
                tolerances,
                topology: ShapeTopology {
                    kind: match p.topology.kind.as_str() {
                        "simple_closed" => TopologyType::SimpleClosed,
                        "self_intersecting_closed" => TopologyType::SelfIntersectingClosed,
                        _ => TopologyType::Open,
                    },
                    euler_characteristic: p.topology.euler_characteristic,
                    self_intersections: p.topology.self_intersections,
                    holes: p.topology.holes,
                },
                descriptors: ShapeDescriptors {
                    fourier_magnitudes: p.descriptors.fourier_magnitudes.clone(),
                    radial_profile: p.descriptors.radial_profile.clone(),
                    turning_histogram: p.descriptors.turning_histogram.clone(),
                    mean_turn: p.descriptors.curvature.mean_turn,
                    max_turn: p.descriptors.curvature.max_turn,
                    total_turn: p.descriptors.curvature.total_turn,
                    inflection_count: p.descriptors.curvature.inflection_count,
                    edge_length_ratios: p.descriptors.edge_length_ratios.clone(),
                    rotational_order: p.descriptors.symmetry.rotational_order,
                    reflection_axes: p.descriptors.symmetry.reflection_axes,
                    bbox_aspect: p.descriptors.bbox_aspect,
                },
                weights,
                confusion_pairs: p
                    .confusion_pairs
                    .iter()
                    .map(|c| (c.id.clone(), c.penalty))
                    .collect(),
                multi: MultiCandidateMeta {
                    prior: p.multi_candidate.prior,
                    allow_partial_match: p.multi_candidate.allow_partial_match,
                    allow_composite: p.multi_candidate.allow_composite,
                    history_window: p.multi_candidate.history_window as usize,
                    history_bonus: p.multi_candidate.history_bonus,
                    ambiguity_delta: [
                        p.multi_candidate.ambiguity_delta.light,
                        p.multi_candidate.ambiguity_delta.medium,
                        p.multi_candidate.ambiguity_delta.ultra,
                    ],
                },
            });
        }
        let pro_thresholds = ProThresholds {
            min_confidence: [
                pro_raw.thresholds.light.min_confidence,
                pro_raw.thresholds.medium.min_confidence,
                pro_raw.thresholds.ultra.min_confidence,
            ],
            ambiguity_delta: [
                pro_raw.thresholds.light.ambiguity_delta,
                pro_raw.thresholds.medium.ambiguity_delta,
                pro_raw.thresholds.ultra.ambiguity_delta,
            ],
            rms_sigma: [
                pro_raw.thresholds.light.rms_sigma,
                pro_raw.thresholds.medium.rms_sigma,
                pro_raw.thresholds.ultra.rms_sigma,
            ],
            rotation_search: [
                pro_raw.thresholds.light.rotation_search,
                pro_raw.thresholds.medium.rotation_search,
                pro_raw.thresholds.ultra.rotation_search,
            ],
            allow_partial: [
                pro_raw.thresholds.light.allow_partial,
                pro_raw.thresholds.medium.allow_partial,
                pro_raw.thresholds.ultra.allow_partial,
            ],
            return_top_k: pro_raw.thresholds.ultra.return_top_k as usize,
        };
        let user_tolerance_matrix = [
            Tolerance {
                min_confidence: user_raw.tolerance_matrix.light.min_confidence,
                max_noise: user_raw.tolerance_matrix.light.max_noise,
                angle_tolerance_deg: user_raw.tolerance_matrix.light.angle_deg,
                closure_tolerance: user_raw.tolerance_matrix.light.closure,
                aspect_tolerance: 0.08,
                allow_self_intersection: false,
            },
            Tolerance {
                min_confidence: user_raw.tolerance_matrix.medium.min_confidence,
                max_noise: user_raw.tolerance_matrix.medium.max_noise,
                angle_tolerance_deg: user_raw.tolerance_matrix.medium.angle_deg,
                closure_tolerance: user_raw.tolerance_matrix.medium.closure,
                aspect_tolerance: 0.18,
                allow_self_intersection: true,
            },
            Tolerance {
                min_confidence: user_raw.tolerance_matrix.ultra.min_confidence,
                max_noise: user_raw.tolerance_matrix.ultra.max_noise,
                angle_tolerance_deg: user_raw.tolerance_matrix.ultra.angle_deg,
                closure_tolerance: user_raw.tolerance_matrix.ultra.closure,
                aspect_tolerance: 0.35,
                allow_self_intersection: true,
            },
        ];
        let mut category_counts: Vec<(String, usize)> = Vec::new();
        for e in &entries {
            match category_counts.iter_mut().find(|(c, _)| *c == e.category) {
                Some((_, n)) => *n += 1,
                None => category_counts.push((e.category.clone(), 1)),
            }
        }
        Ok(Self {
            entries,
            by_id,
            pro_thresholds,
            user_tolerance_matrix,
            category_counts,
        })
    }
}

fn tol_from_raw(r: &RawTol) -> Tolerance {
    Tolerance {
        min_confidence: r.min_confidence,
        max_noise: r.max_noise,
        angle_tolerance_deg: r.angle_tolerance_deg,
        closure_tolerance: r.closure_tolerance,
        aspect_tolerance: r.aspect_tolerance,
        allow_self_intersection: r.allow_self_intersection,
    }
}

fn weights_from_raw(w: &RawWeights) -> FeatureWeights {
    FeatureWeights {
        contour: w.contour,
        radial: w.radial,
        turning: w.turning,
        symmetry: w.symmetry,
        topology: w.topology,
        edge: w.edge,
        prior: w.prior,
    }
}

fn parse_kind(s: &str) -> Option<ShapeKind> {
    Some(match s {
        "Line" => ShapeKind::Line,
        "Segment" => ShapeKind::Segment,
        "Ray" => ShapeKind::Ray,
        "Circle" => ShapeKind::Circle,
        "Ellipse" => ShapeKind::Ellipse,
        "Triangle" => ShapeKind::Triangle,
        "RightTriangle" => ShapeKind::RightTriangle,
        "Rectangle" => ShapeKind::Rectangle,
        "RoundedRectangle" => ShapeKind::RoundedRectangle,
        "Diamond" => ShapeKind::Diamond,
        "Parallelogram" => ShapeKind::Parallelogram,
        "Trapezoid" => ShapeKind::Trapezoid,
        "IsoscelesTrapezoid" => ShapeKind::IsoscelesTrapezoid,
        "RightTrapezoid" => ShapeKind::RightTrapezoid,
        "Pentagon" => ShapeKind::Pentagon,
        "IrregularPentagon" => ShapeKind::IrregularPentagon,
        "Hexagon" => ShapeKind::Hexagon,
        "Heptagon" => ShapeKind::Heptagon,
        "Octagon" => ShapeKind::Octagon,
        "Nonagon" => ShapeKind::Nonagon,
        "Decagon" => ShapeKind::Decagon,
        "Dodecagon" => ShapeKind::Dodecagon,
        "Kite" => ShapeKind::Kite,
        "Star" => ShapeKind::Star,
        "Star4" => ShapeKind::Star4,
        "Star6" => ShapeKind::Star6,
        "Star8" => ShapeKind::Star8,
        "Arrow" => ShapeKind::Arrow,
        "CurvedArrow" => ShapeKind::CurvedArrow,
        "DoubleArrow" => ShapeKind::DoubleArrow,
        "BlockArrow" => ShapeKind::BlockArrow,
        "Chevron" => ShapeKind::Chevron,
        "Flag" => ShapeKind::Flag,
        "Cross" => ShapeKind::Cross,
        "CrossX" => ShapeKind::CrossX,
        "Lightning" => ShapeKind::Lightning,
        "Ring" => ShapeKind::Ring,
        "SquareBracket" => ShapeKind::SquareBracket,
        "CurlyBracket" => ShapeKind::CurlyBracket,
        "Heart" => ShapeKind::Heart,
        "Crescent" => ShapeKind::Crescent,
        "Drop" => ShapeKind::Drop,
        "Cloud" => ShapeKind::Cloud,
        "Spiral" => ShapeKind::Spiral,
        "ReuleauxTriangle" => ShapeKind::ReuleauxTriangle,
        "ReuleauxPolygon" => ShapeKind::ReuleauxPolygon,
        "Lemniscate" => ShapeKind::Lemniscate,
        "Cardioid" => ShapeKind::Cardioid,
        "Superellipse" => ShapeKind::Superellipse,
        "Arbelos" => ShapeKind::Arbelos,
        "Pentagram" => ShapeKind::Pentagram,
        "Hexagram" => ShapeKind::Hexagram,
        "TruncatedTriangle" => ShapeKind::TruncatedTriangle,
        "Cube" => ShapeKind::Cube,
        "Cylinder" => ShapeKind::Cylinder,
        "Cone" => ShapeKind::Cone,
        "Pyramid" => ShapeKind::Pyramid,
        "Torus" => ShapeKind::Torus,
        "SineSegment" => ShapeKind::SineSegment,
        "Lissajous" => ShapeKind::Lissajous,
        "Capsule" => ShapeKind::Capsule,
        "Semicircle" => ShapeKind::Semicircle,
        "QuarterCircle" => ShapeKind::QuarterCircle,
        "Lens" => ShapeKind::Lens,
        "Arch" => ShapeKind::Arch,
        "Hendecagon" => ShapeKind::Hendecagon,
        "LShape" => ShapeKind::LShape,
        "TShape" => ShapeKind::TShape,
        "UShape" => ShapeKind::UShape,
        "HShape" => ShapeKind::HShape,
        "House" => ShapeKind::House,
        "Shield" => ShapeKind::Shield,
        "Bowtie" => ShapeKind::Bowtie,
        "Ticket" => ShapeKind::Ticket,
        "ChamferedRectangle" => ShapeKind::ChamferedRectangle,
        "Star3" => ShapeKind::Star3,
        "Star7" => ShapeKind::Star7,
        "Star9" => ShapeKind::Star9,
        "Star10" => ShapeKind::Star10,
        "Star12" => ShapeKind::Star12,
        "ArrowBent" => ShapeKind::ArrowBent,
        "ArrowUturn" => ShapeKind::ArrowUturn,
        "ArrowDoubleBlock" => ShapeKind::ArrowDoubleBlock,
        "Pennant" => ShapeKind::Pennant,
        "CursorPointer" => ShapeKind::CursorPointer,
        "DiamondGem" => ShapeKind::DiamondGem,
        "Crown" => ShapeKind::Crown,
        "Bell" => ShapeKind::Bell,
        "Leaf" => ShapeKind::Leaf,
        "Bone" => ShapeKind::Bone,
        "Mushroom" => ShapeKind::Mushroom,
        "Flower" => ShapeKind::Flower,
        "Gear" => ShapeKind::Gear,
        "Key" => ShapeKind::Key,
        "Lock" => ShapeKind::Lock,
        "SpeechBubble" => ShapeKind::SpeechBubble,
        "Bookmark" => ShapeKind::Bookmark,
        "Astroid" => ShapeKind::Astroid,
        "Deltoid" => ShapeKind::Deltoid,
        "SpiralSquare" => ShapeKind::SpiralSquare,
        "Parabola" => ShapeKind::Parabola,
        "SquareWave" => ShapeKind::SquareWave,
        "Trefoil" => ShapeKind::Trefoil,
        "Peanut" => ShapeKind::Peanut,
        "Kidney" => ShapeKind::Kidney,
        "TriangularPrism" => ShapeKind::TriangularPrism,
        "SphereWireframe" => ShapeKind::SphereWireframe,
        "Frustum" => ShapeKind::Frustum,
        "Octahedron" => ShapeKind::Octahedron,
        "Cuboid" => ShapeKind::Cuboid,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Raw JSON shapes (only fields the runtime needs)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RawName {
    ru: String,
    en: String,
}
#[derive(Deserialize)]
struct RawUserBase {
    tolerance_matrix: RawToleranceMatrix,
    shapes: Vec<RawUserShape>,
}
#[derive(Deserialize)]
struct RawToleranceMatrix {
    light: RawMatrixRow,
    medium: RawMatrixRow,
    ultra: RawMatrixRow,
}
#[derive(Deserialize)]
struct RawMatrixRow {
    min_confidence: f32,
    max_noise: f32,
    angle_deg: f32,
    closure: f32,
}
#[derive(Deserialize)]
struct RawUserShape {
    id: String,
    name: RawName,
    category: String,
    kind: String,
    closed: bool,
    #[serde(default)]
    alias_of: Option<String>,
    vertices: u32,
    segments: u32,
    tolerances: RawTolerances,
    #[serde(default = "one")]
    match_priority: f32,
    template: RawTemplate,
}
fn one() -> f32 {
    1.0
}
#[derive(Deserialize)]
struct RawTolerances {
    light: RawTol,
    medium: RawTol,
    ultra: RawTol,
}
#[derive(Deserialize)]
struct RawTol {
    min_confidence: f32,
    max_noise: f32,
    angle_tolerance_deg: f32,
    closure_tolerance: f32,
    aspect_tolerance: f32,
    #[serde(default)]
    allow_self_intersection: bool,
}
#[derive(Deserialize)]
struct RawTemplate {
    outline: Vec<[f32; 2]>,
    #[serde(default)]
    key_vertices: Vec<[f32; 2]>,
}
#[derive(Deserialize)]
struct RawProBase {
    thresholds: RawProThresholds,
    shapes: Vec<RawProShape>,
}
#[derive(Deserialize)]
struct RawProThresholds {
    light: RawProRow,
    medium: RawProRow,
    ultra: RawProRow,
}
#[derive(Deserialize)]
struct RawProRow {
    min_confidence: f32,
    ambiguity_delta: f32,
    rms_sigma: f32,
    #[serde(default)]
    rotation_search: bool,
    #[serde(default)]
    allow_partial: bool,
    #[serde(default = "top_k_default")]
    return_top_k: u32,
}
fn top_k_default() -> u32 {
    5
}
#[derive(Deserialize)]
struct RawProShape {
    id: String,
    topology: RawTopology,
    descriptors: RawDescriptors,
    feature_weights: RawFeatureWeights,
    #[serde(default)]
    confusion_pairs: Vec<RawConfusion>,
    multi_candidate: RawMulti,
}
#[derive(Deserialize)]
struct RawTopology {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    euler_characteristic: i32,
    #[serde(default)]
    self_intersections: i32,
    #[serde(default)]
    holes: u32,
}
#[derive(Deserialize)]
struct RawDescriptors {
    fourier_magnitudes: Vec<f32>,
    radial_profile: Vec<f32>,
    turning_histogram: Vec<f32>,
    curvature: RawCurvature,
    #[serde(default)]
    edge_length_ratios: Vec<f32>,
    symmetry: RawSymmetry,
    #[serde(default)]
    bbox_aspect: f32,
}
#[derive(Deserialize)]
struct RawCurvature {
    mean_turn: f32,
    max_turn: f32,
    total_turn: f32,
    inflection_count: f32,
}
#[derive(Deserialize)]
struct RawSymmetry {
    rotational_order: u32,
    reflection_axes: u32,
}
#[derive(Deserialize)]
struct RawFeatureWeights {
    geometric: RawWeights,
    vector_invariant: RawWeights,
    multi_candidate: RawWeights,
}
#[derive(Deserialize)]
struct RawWeights {
    #[serde(default)]
    contour: f32,
    #[serde(default)]
    radial: f32,
    #[serde(default)]
    turning: f32,
    #[serde(default)]
    symmetry: f32,
    #[serde(default)]
    topology: f32,
    #[serde(default)]
    edge: f32,
    #[serde(default)]
    prior: f32,
}
#[derive(Deserialize)]
struct RawConfusion {
    id: String,
    penalty: f32,
}
#[derive(Deserialize)]
struct RawMulti {
    #[serde(default = "one")]
    prior: f32,
    #[serde(default)]
    allow_partial_match: bool,
    #[serde(default)]
    allow_composite: bool,
    #[serde(default = "eight")]
    history_window: u32,
    #[serde(default)]
    history_bonus: f32,
    ambiguity_delta: RawAmbiguityDelta,
}
fn eight() -> u32 {
    8
}
#[derive(Deserialize)]
struct RawAmbiguityDelta {
    light: f32,
    medium: f32,
    ultra: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_bases_parse_and_contain_at_least_50_shapes() {
        let cat = ShapeCatalog::global();
        assert!(cat.len() >= 50, "catalogue has only {} shapes", cat.len());
        assert_eq!(cat.len(), 112);
        // Every category is populated and both bases share the same ids.
        for cat_name in [
            "basic",
            "polygons",
            "stars_arrows",
            "symbols",
            "math_exotic",
        ] {
            let n = cat
                .entries
                .iter()
                .filter(|e| e.category == cat_name)
                .count();
            assert!(n >= 10, "category {cat_name} has only {n} shapes");
        }
        for required in [
            "line",
            "circle",
            "square",
            "rectangle",
            "regular_pentagon",
            "star5",
            "arrow_straight",
            "heart",
            "crescent",
            "ring",
            "reuleaux_triangle",
            "lemniscate",
            "superellipse",
            "cube",
            "lissajous",
            "capsule",
            "house",
            "gear",
            "trefoil",
            "cuboid",
        ] {
            assert!(
                cat.get(required).is_some(),
                "missing catalogue shape {required}"
            );
        }
        // Pro descriptors and per-algorithm weights are present for every shape.
        for e in &cat.entries {
            assert!(e.outline.len() >= 16, "{} has a tiny outline", e.id);
            assert_eq!(
                e.descriptors.fourier_magnitudes.len(),
                12,
                "{} fourier descriptors",
                e.id
            );
            assert_eq!(e.descriptors.radial_profile.len(), 24);
            assert_eq!(e.descriptors.turning_histogram.len(), 12);
            for algo in 0..3 {
                let sum: f32 = (0..7).map(|i| e.weights[algo].get(i)).sum();
                assert!(
                    (sum - 1.0).abs() < 0.02,
                    "{} weights[algo={algo}] sum to {sum}",
                    e.id
                );
            }
        }
    }

    #[test]
    fn modes_round_trip_through_settings_names() {
        assert_eq!(
            serde_json::to_string(&ShapePower::Light).unwrap(),
            "\"light\""
        );
        assert_eq!(
            serde_json::to_string(&ShapeAlgorithm::VectorInvariant).unwrap(),
            "\"vector_invariant\""
        );
        assert_eq!(
            serde_json::to_string(&ShapeAlgorithm::MultiCandidate).unwrap(),
            "\"multi_candidate\""
        );
        assert_eq!(
            serde_json::to_string(&ShapeBaseId::BaseUserGeometry).unwrap(),
            "\"base_user_geometry\""
        );
        assert_eq!(
            serde_json::to_string(&ShapeBaseId::BaseProInvariant).unwrap(),
            "\"base_pro_invariant\""
        );
    }
}
