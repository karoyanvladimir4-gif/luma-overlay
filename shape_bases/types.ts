/**
 * TypeScript types and runtime-switching example for the two Luma shape bases.
 *
 *   base_user_geometry.json  — User / Geometric (human-readable + tolerance rules)
 *   base_pro_invariant.json  — Engineering / Invariant (descriptors + weights)
 *
 * Both files contain 112 shapes with shared ids in five categories:
 * basic (18), polygons (22), stars_arrows (20), symbols (23), math_exotic (29).
 */

export type ShapePower = "light" | "medium" | "ultra";
export type ShapeAlgorithm = "geometric" | "vector_invariant" | "multi_candidate";
export type ShapeBaseId = "base_user_geometry" | "base_pro_invariant";

export interface LocalizedText {
  ru: string;
  en: string;
}

export type ShapeCategory =
  | "basic"
  | "polygons"
  | "stars_arrows"
  | "symbols"
  | "math_exotic";

export interface ToleranceRule {
  min_confidence: number;
  max_noise: number;
  angle_tolerance_deg: number;
  closure_tolerance: number;
  aspect_tolerance: number;
  rotation_allowed_deg: number;
  allow_self_intersection: boolean;
}

export interface UserShapeEntry {
  id: string;
  index: number;
  name: LocalizedText;
  category: ShapeCategory;
  kind: string;
  closed: boolean;
  alias_of: string | null;
  vertices: number;
  segments: number;
  proportions: {
    aspect_ratio: number;
    normalized_bbox: [number, number];
    symmetry_order: number;
    corner_radius: number;
  };
  tolerances: Record<ShapePower, ToleranceRule>;
  match_priority: number;
  template: {
    closed: boolean;
    outline: [number, number][];
    key_vertices: [number, number][];
  };
  notes: string;
}

export interface FeatureWeights {
  contour: number;
  radial: number;
  turning: number;
  symmetry: number;
  topology: number;
  edge: number;
  prior?: number;
}

export interface ProShapeEntry {
  id: string;
  index: number;
  name: LocalizedText;
  category: ShapeCategory;
  kind: string;
  closed: boolean;
  topology: {
    type: "simple_closed" | "self_intersecting_closed" | "open";
    euler_characteristic: number;
    self_intersections: number;
    holes: number;
  };
  descriptors: {
    fourier_magnitudes: number[];
    radial_profile: number[];
    turning_histogram: number[];
    curvature: {
      mean_turn: number;
      max_turn: number;
      total_turn: number;
      inflection_count: number;
    };
    edge_length_ratios: number[];
    symmetry: {
      rotational_order: number;
      reflection_axes: number;
      is_axis_aligned_canonical: boolean;
    };
    keypoints: [number, number][];
    bbox_aspect: number;
  };
  feature_weights: Record<ShapeAlgorithm, FeatureWeights>;
  confusion_pairs: Array<{ id: string; penalty: number }>;
  multi_candidate: {
    prior: number;
    allow_partial_match: boolean;
    allow_composite: boolean;
    history_window: number;
    history_bonus: number;
    ambiguity_delta: Record<ShapePower, number>;
  };
  outline: [number, number][];
}

export interface UserGeometryBase {
  schema: "luma.shape_base/v1";
  id: "base_user_geometry";
  title: LocalizedText;
  description: LocalizedText;
  generated_at: string;
  shape_count: number;
  categories: Record<ShapeCategory, LocalizedText>;
  defaults: { power: ShapePower; algo: ShapeAlgorithm };
  tolerance_matrix: Record<
    ShapePower,
    {
      contingency: string;
      min_confidence: number;
      max_noise: number;
      angle_deg: number;
      closure: number;
    }
  >;
  shapes: UserShapeEntry[];
}

export interface ProInvariantBase {
  schema: "luma.shape_base/v1";
  id: "base_pro_invariant";
  title: LocalizedText;
  description: LocalizedText;
  generated_at: string;
  shape_count: number;
  categories: Record<ShapeCategory, LocalizedText>;
  thresholds: Record<
    ShapePower,
    {
      min_confidence: number;
      ambiguity_delta: number;
      rms_sigma: number;
      rotation_search: boolean;
      allow_partial: boolean;
      return_top_k?: number;
    }
  >;
  shapes: ProShapeEntry[];
}

export type ShapeBase = UserGeometryBase | ProInvariantBase;

export interface RecognitionConfig {
  base: ShapeBaseId;
  power: ShapePower;
  algo: ShapeAlgorithm;
}

/** Defaults mirror the Rust `ToolParams` / `settings.json` `drawing` section. */
export const DEFAULT_RECOGNITION_CONFIG: RecognitionConfig = {
  base: "base_user_geometry",
  power: "medium",
  algo: "vector_invariant",
};

/** Runtime switch (e.g. from a settings panel or hotkey handler). */
export function toDrawingSettingsPatch(config: RecognitionConfig) {
  // Persisted JSON keys (serde snake_case in Rust):
  //   drawing.shape_base | drawing.shape_power | drawing.shape_algo
  return {
    "drawing.shape_base": config.base,
    "drawing.shape_power": config.power,
    "drawing.shape_algo": config.algo,
  };
}

/** Example: switch base, power and algorithm at runtime without restart. */
export async function switchRecognition(
  loadJson: (url: string) => Promise<ShapeBase>,
  applySetting: (path: string, value: string) => Promise<void>,
  config: RecognitionConfig,
): Promise<{ base: ShapeBase; config: RecognitionConfig }> {
  const url =
    config.base === "base_pro_invariant"
      ? "shape_bases/base_pro_invariant.json"
      : "shape_bases/base_user_geometry.json";
  const base = await loadJson(url);
  for (const [path, value] of Object.entries(toDrawingSettingsPatch(config))) {
    await applySetting(path, value);
  }
  return { base, config };
}

// Usage example:
//
//   await switchRecognition(loadJson, applySetting, {
//     base: "base_pro_invariant",
//     power: "ultra",
//     algo: "multi_candidate",
//   });
//
// Rust equivalent (overlay/in-process):
//
//   let mut params = ToolParams::from_settings(&settings);
//   params.shape_base  = ShapeBaseId::BaseProInvariant;
//   params.shape_power = ShapePower::Ultra;
//   params.shape_algo  = ShapeAlgorithm::MultiCandidate;
//   engine.update_params(params);
//
// Or through persisted settings (runtime syncs ToolParams automatically):
//
//   settings.drawing.shape_base  = ShapeBaseId::BaseProInvariant;
//   settings.drawing.shape_power = ShapePower::Ultra;
//   settings.drawing.shape_algo  = ShapeAlgorithm::MultiCandidate;
//   engine.update_params(ToolParams::from_settings(&settings));
