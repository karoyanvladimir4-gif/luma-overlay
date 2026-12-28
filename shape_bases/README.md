# Shape bases («базы фигур»)

Two ready-to-use, self-contained shape databases ship with Luma Overlay. Both
contain the **same 112 shapes** (shared ids) in five categories:

| Category | Count | Examples |
|---|---:|---|
| `basic` | 18 | line, segment, ray, circle, ellipse, 3 triangles, square, rectangle, rhombus, parallelogram, rounded rectangle |
| `polygons` | 22 | trapezoid, isosceles/right trapezoid, regular & irregular pentagon, hexagon, heptagon, octagon, nonagon, decagon, dodecagon, kite |
| `stars_arrows` | 20 | 4/5/6/8-point stars, straight/curved/double/block arrows, chevron, flag |
| `symbols` | 23 | heart, crescent, drop, cloud, spiral, plus, X-cross, lightning, ring, square & curly brackets |
| `math_exotic` | 29 | Reuleaux triangle & polygon, lemniscate, cardioid, superellipse, arbelos, pentagram, hexagram, truncated triangle, cube/cylinder/cone/pyramid/torus projections, sine segment, Lissajous figure |

The application embeds both files at compile time (`src-tauri/src/drawing/shape_catalog.rs`).

## Comparison

| | `base_user_geometry` | `base_pro_invariant` |
|---|---|---|
| Purpose | Human-readable / fast base, easy to edit by hand | Deep recognition base for rough sketches and rare shapes |
| Size | ~640 KB JSON | ~770 KB JSON |
| Shape data | id, RU/EN name, category, kind, vertices/segments, proportions, 64/48-point template, key vertices | all geometry + normalized descriptors |
| Descriptors | none (geometric/template features computed at runtime) | 12 Fourier magnitudes, 24-bin radial profile, 12-bin turning histogram, curvature stats, edge-length ratios, symmetry order/axes, 8 keypoints, bbox aspect, topology/Euler characteristic |
| Mode rules | per-shape `tolerances.light/medium/ultra` + global tolerance matrix | `thresholds.light/medium/ultra` (confidence, ambiguity delta, RMS sigma, rotation/partial flags) |
| Algorithm weights | fixed runtime defaults per algo | per-shape `feature_weights.geometric / vector_invariant / multi_candidate` |
| Confusion handling | simple `match_priority` / alias only | explicit `confusion_pairs` with penalties + `multi_candidate` metadata (prior, partial/composite flags, history window & bonus, ambiguity delta) |
| Best for | simple editors, predictable tuning, manual catalogue edits | accurate recognition of noisy/curved/rare sketches, alternative ranking, popover disambiguation |

## Regenerating

```powershell
node scripts\generate-shape-bases.cjs
```

The generator produces both JSON files deterministically (ids, templates,
tolerance rules and descriptors stay in sync).

## Runtime switching (TypeScript / UI)

```ts
import {
  switchRecognition,
  type RecognitionConfig,
} from "./types";

const config: RecognitionConfig = {
  base: "base_pro_invariant",   // or "base_user_geometry"
  power: "ultra",               // "light" | "medium" | "ultra"
  algo: "multi_candidate",      // "geometric" | "vector_invariant" | "multi_candidate"
};

// Sends drawing.shape_base / drawing.shape_power / drawing.shape_algo to the
// backend (Tauri `update_settings`); the overlay runtime applies ToolParams
// immediately, no restart required.
await switchRecognition(loadJson, applySetting, config);
```

## Runtime switching (Rust)

```rust
use luma_overlay_lib::drawing::engine::ToolParams;
use luma_overlay_lib::drawing::shape_catalog::{
    ShapeAlgorithm, ShapeBaseId, ShapePower,
};

let mut params = ToolParams::from_settings(&settings);
params.shape_base = ShapeBaseId::BaseProInvariant;
params.shape_power = ShapePower::Ultra;
params.shape_algo = ShapeAlgorithm::MultiCandidate;
engine.update_params(params);

// Persisted equivalent (settings.json, drawing section):
//   "shape_base": "base_pro_invariant",
//   "shape_power": "ultra",
//   "shape_algo": "multi_candidate"
```

In the settings window these are the three controls on **Drawing → Stroke feel**:
*Shape recognition base*, *Correction power* and *Recognition algorithm*.
