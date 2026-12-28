#!/usr/bin/env node
/*
 * Generates the two ready-to-use shape bases:
 *   shape_bases/base_user_geometry.json  — human-readable / geometric base
 *   shape_bases/base_pro_invariant.json  — invariant / descriptor base
 *
 * Both bases contain the same 112 shapes (ids are shared) but different data:
 * the user base stores simple geometry + tolerance rules per power level; the
 * pro base stores normalised descriptors, feature weights per algorithm,
 * confusion pairs and multi-candidate metadata.
 *
 * Run: node scripts/generate-shape-bases.cjs
 */
'use strict';

const fs = require('fs');
const path = require('path');

const TAU = Math.PI * 2;
const round = (v, d = 4) => {
  const k = 10 ** d;
  return Math.round(v * k) / k;
};

// ---------------------------------------------------------------------------
// Geometry helpers (coordinates are screen-like: x right, y down)
// ---------------------------------------------------------------------------

function line(a, b, n) {
  const out = [];
  for (let i = 0; i <= n; i++) out.push([a[0] + (b[0] - a[0]) * i / n, a[1] + (b[1] - a[1]) * i / n]);
  return out;
}

function polygon(verts, samplesPerEdge = 8) {
  const out = [];
  for (let i = 0; i < verts.length; i++) {
    const a = verts[i];
    const b = verts[(i + 1) % verts.length];
    const seg = line(a, b, samplesPerEdge);
    out.push(...(i === 0 ? seg : seg.slice(1)));
  }
  return out;
}

function openPolyline(verts, samplesPerEdge = 8) {
  const out = [];
  for (let i = 0; i < verts.length - 1; i++) {
    const seg = line(verts[i], verts[i + 1], samplesPerEdge);
    out.push(...(i === 0 ? seg : seg.slice(1)));
  }
  return out;
}

function ellipse(cx, cy, rx, ry, n = 72, start = 0) {
  const out = [];
  for (let i = 0; i < n; i++) {
    const a = start + i / n * TAU;
    out.push([cx + rx * Math.cos(a), cy + ry * Math.sin(a)]);
  }
  return out;
}

function regular(n, r = 1, startDeg = -90) {
  const verts = [];
  for (let i = 0; i < n; i++) {
    const a = (startDeg + i * 360 / n) * Math.PI / 180;
    verts.push([r * Math.cos(a), r * Math.sin(a)]);
  }
  return verts;
}

function starVerts(points, outer = 1, inner = 0.45, startDeg = -90) {
  const verts = [];
  for (let i = 0; i < points * 2; i++) {
    const a = (startDeg + i * 180 / points) * Math.PI / 180;
    const r = i % 2 === 0 ? outer : inner;
    verts.push([r * Math.cos(a), r * Math.sin(a)]);
  }
  return verts;
}

function cubic(p0, p1, p2, p3, n) {
  const out = [];
  for (let i = 0; i <= n; i++) {
    const t = i / n;
    const u = 1 - t;
    out.push([
      u * u * u * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t * t * t * p3[0],
      u * u * u * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t * t * t * p3[1],
    ]);
  }
  return out;
}

function arc(cx, cy, rx, ry, a0, a1, n) {
  const out = [];
  for (let i = 0; i <= n; i++) {
    const a = a0 + (a1 - a0) * i / n;
    out.push([cx + rx * Math.cos(a), cy + ry * Math.sin(a)]);
  }
  return out;
}

function join(...parts) {
  const out = [];
  for (const part of parts) {
    for (let i = 0; i < part.length; i++) {
      if (out.length && i === 0) {
        const last = out[out.length - 1];
        if (Math.hypot(last[0] - part[0][0], last[1] - part[0][1]) < 1e-4) continue;
      }
      out.push(part[i]);
    }
  }
  return out;
}

function normalize(points) {
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  for (const [x, y] of points) {
    minX = Math.min(minX, x); maxX = Math.max(maxX, x);
    minY = Math.min(minY, y); maxY = Math.max(maxY, y);
  }
  const cx = (minX + maxX) / 2, cy = (minY + maxY) / 2;
  const span = Math.max(maxX - minX, maxY - minY) / 2 || 1;
  return points.map(([x, y]) => [round((x - cx) / span, 4), round((y - cy) / span, 4)]);
}

function roundedRect(w, h, r, seg = 6) {
  const x = -w / 2, y = -h / 2;
  const a = arc(x + w - r, y + r, r, r, -Math.PI / 2, 0, seg);
  const b = arc(x + w - r, y + h - r, r, r, 0, Math.PI / 2, seg);
  const c = arc(x + r, y + h - r, r, r, Math.PI / 2, Math.PI, seg);
  const d = arc(x + r, y + r, r, r, Math.PI, Math.PI * 1.5, seg);
  return join(a, b, c, d);
}

function resample(points, n, closed) {
  const pts = points.map((p) => [Number(p[0]), Number(p[1])]);
  if (pts.length < 2) return pts;
  const ext = closed ? [...pts, pts[0]] : pts;
  const cum = [0];
  for (let i = 1; i < ext.length; i++) {
    cum.push(cum[i - 1] + Math.hypot(ext[i][0] - ext[i - 1][0], ext[i][1] - ext[i - 1][1]));
  }
  const total = cum[cum.length - 1];
  if (total <= 1e-9) return new Array(n).fill(pts[0]);
  const out = [];
  const count = closed ? n : n;
  const denom = closed ? n : n - 1;
  let seg = 0;
  for (let i = 0; i < count; i++) {
    const target = total * i / denom;
    while (seg + 2 < ext.length && cum[seg + 1] < target) seg++;
    const span = Math.max(cum[seg + 1] - cum[seg], 1e-9);
    const t = Math.min(1, Math.max(0, (target - cum[seg]) / span));
    out.push([
      ext[seg][0] + (ext[seg + 1][0] - ext[seg][0]) * t,
      ext[seg][1] + (ext[seg + 1][1] - ext[seg][1]) * t,
    ]);
  }
  return out;
}

// ---------------------------------------------------------------------------
// Descriptors for the invariant / pro base
// ---------------------------------------------------------------------------

function centroid(pts) {
  let sx = 0, sy = 0;
  for (const p of pts) { sx += p[0]; sy += p[1]; }
  return [sx / pts.length, sy / pts.length];
}

function dftMagnitudes(pts, k = 12) {
  const [cx, cy] = centroid(pts);
  const centered = pts.map(([x, y]) => [x - cx, y - cy]);
  let energy = 0;
  for (const [x, y] of centered) energy += x * x + y * y;
  const rms = Math.sqrt(energy / centered.length) || 1;
  const norm = centered.map(([x, y]) => [x / rms, y / rms]);
  const mags = [];
  const n = norm.length;
  for (let f = 1; f <= k; f++) {
    let re = 0, im = 0;
    for (let i = 0; i < n; i++) {
      const a = -TAU * f * i / n;
      re += norm[i][0] * Math.cos(a) - norm[i][1] * Math.sin(a);
      im += norm[i][0] * Math.sin(a) + norm[i][1] * Math.cos(a);
    }
    mags.push(Math.hypot(re, im) / n);
  }
  return mags.map((v) => round(v, 5));
}

// Infer true rotational symmetry order from the radial profile (same
// descriptor the recognizer compares). `sym` in the catalogue only records
// reflection axes, so parallelograms/arrows were previously mislabelled as
// "circle-like" (order 0). Returns 0 only for circularly symmetric outlines.
function inferRotationalOrder(pts, closed) {
  if (!closed) return 1;
  const bins = 24;
  const radial = radialProfile(pts, bins);
  const mean = radial.reduce((a, b) => a + b, 0) / bins;
  if (Math.abs(mean) < 1e-6) return 1;
  const variance = radial.reduce((a, r) => a + (r - mean) ** 2, 0) / bins;
  const cv = Math.sqrt(variance) / Math.abs(mean);
  if (cv < 0.03) return 0; // circle / ring: radial profile constant
  let best = 1;
  for (let k = 2; k <= 12; k++) {
    const lag = bins / k;
    const sample = (idx) => {
      const base = Math.floor(idx);
      const frac = idx - base;
      const i0 = ((base % bins) + bins) % bins;
      const i1 = (i0 + 1) % bins;
      return radial[i0] * (1 - frac) + radial[i1] * frac;
    };
    let num = 0, den = 0;
    for (let i = 0; i < bins; i++) {
      const a = radial[i] - mean;
      const b = sample(i + lag) - mean;
      num += a * b;
      den += a * a;
    }
    const corr = den > 1e-9 ? num / den : 0;
    if (corr > 0.84) best = k;
  }
  return best;
}

// Covariance whitening: removes affine stretch/shear so descriptors depend on
// shape identity rather than the hand's anisotropic scaling. Matches the
// recognizer's whiten_contour().
function whiten(pts) {
  const n = pts.length;
  if (n < 4) return pts.map((p) => [p[0], p[1]]);
  const [cx, cy] = centroid(pts);
  let a = 0, b = 0, d = 0;
  for (const [x, y] of pts) {
    const dx = x - cx, dy = y - cy;
    a += dx * dx; b += dx * dy; d += dy * dy;
  }
  a /= n; b /= n; d /= n;
  const tr = a + d;
  const disc = Math.sqrt((a - d) * (a - d) + 4 * b * b);
  const l1 = 0.5 * (tr + disc);
  const l2 = 0.5 * (tr - disc);
  if (!(l1 > 0) || !(l2 > 0) || l2 < l1 * 0.015) return pts.map((p) => [p[0], p[1]]);
  const phi = 0.5 * Math.atan2(2 * b, a - d);
  const cp = Math.cos(phi), sp = Math.sin(phi);
  const s1 = 1 / Math.sqrt(l1), s2 = 1 / Math.sqrt(l2);
  return pts.map(([x, y]) => {
    const dx = x - cx, dy = y - cy;
    const u = dx * cp + dy * sp;
    const v = -dx * sp + dy * cp;
    const nu = u * s1, nv = v * s2;
    return [nu * cp - nv * sp, nu * sp + nv * cp];
  });
}

function radialProfile(pts, bins = 24) {
  const [cx, cy] = centroid(pts);
  let rms = 0;
  for (const [x, y] of pts) rms += (x - cx) ** 2 + (y - cy) ** 2;
  rms = Math.sqrt(rms / pts.length) || 1;
  const sums = new Array(bins).fill(0);
  const counts = new Array(bins).fill(0);
  for (const [x, y] of pts) {
    const a = Math.atan2(y - cy, x - cx);
    const idx = Math.min(bins - 1, Math.max(0, Math.floor((a + Math.PI) / TAU * bins)));
    const r = Math.hypot(x - cx, y - cy) / rms;
    sums[idx] += r;
    counts[idx] += 1;
  }
  return sums.map((s, i) => round(counts[i] ? s / counts[i] : 0, 4));
}

function turningHistogram(pts, closed, bins = 12) {
  // Multi-sample turn window: robust to rounded hand-drawn corners (a corner
  // turn spread over a few samples still lands in the expected angle bin).
  const hist = new Array(bins).fill(0);
  const n = pts.length;
  const span = closed ? 3 : 2;
  if (n < 2 * span + 1) return hist;
  const addTurn = (a, b, c) => {
    const ax = b[0] - a[0], ay = b[1] - a[1];
    const bx = c[0] - b[0], by = c[1] - b[1];
    const la = Math.hypot(ax, ay), lb = Math.hypot(bx, by);
    if (la < 1e-9 || lb < 1e-9) return;
    const dot = Math.max(-1, Math.min(1, (ax * bx + ay * by) / (la * lb)));
    const turn = Math.acos(dot);
    const idx = Math.min(bins - 1, Math.floor(turn / Math.PI * bins));
    hist[idx] += turn;
  };
  if (closed) {
    for (let i = 0; i < n; i++) {
      addTurn(pts[(i + n - span) % n], pts[i], pts[(i + span) % n]);
    }
  } else {
    for (let i = span; i < n - span; i++) {
      addTurn(pts[i - span], pts[i], pts[i + span]);
    }
  }
  const total = hist.reduce((a, b) => a + b, 0) || 1;
  return hist.map((v) => round(v / total, 4));
}

function curvatureStats(pts, closed) {
  const ext = closed ? [...pts, pts[0], pts[1]] : pts;
  let maxTurn = 0, sum = 0, count = 0, reversals = 0, lastSign = 0;
  for (let i = 1; i + 1 < ext.length; i++) {
    const ax = ext[i][0] - ext[i - 1][0], ay = ext[i][1] - ext[i - 1][1];
    const bx = ext[i + 1][0] - ext[i][0], by = ext[i + 1][1] - ext[i][1];
    const la = Math.hypot(ax, ay), lb = Math.hypot(bx, by);
    if (la < 1e-9 || lb < 1e-9) continue;
    const cross = ax * by - ay * bx;
    const dot = ax * bx + ay * by;
    const ang = Math.atan2(cross, dot);
    maxTurn = Math.max(maxTurn, Math.abs(ang));
    sum += Math.abs(ang);
    count++;
    const sign = Math.sign(ang);
    if (sign !== 0) {
      if (lastSign !== 0 && sign !== lastSign) reversals++;
      lastSign = sign;
    }
  }
  return {
    mean_turn: round(count ? sum / count : 0, 4),
    max_turn: round(maxTurn, 4),
    total_turn: round(sum, 4),
    inflection_count: reversals,
  };
}

function selfIntersections(pts, closed) {
  const n = pts.length;
  const edges = closed ? n : n - 1;
  let count = 0;
  const segInt = (a, b, c, d) => {
    const orient = (p, q, r) => (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    const o1 = orient(a, b, c), o2 = orient(a, b, d), o3 = orient(c, d, a), o4 = orient(c, d, b);
    return (o1 > 0) !== (o2 > 0) && (o3 > 0) !== (o4 > 0);
  };
  for (let i = 0; i < edges; i++) {
    const a = pts[i], b = pts[(i + 1) % n];
    for (let j = i + 2; j < edges; j++) {
      if (closed && i === 0 && j === edges - 1) continue;
      const c = pts[j], d = pts[(j + 1) % n];
      if (segInt(a, b, c, d)) count++;
    }
  }
  return count;
}

function keypoints(pts, closed, count = 8) {
  const r = resample(pts, count, closed);
  const [cx, cy] = centroid(pts);
  let rms = 0;
  for (const [x, y] of pts) rms += (x - cx) ** 2 + (y - cy) ** 2;
  rms = Math.sqrt(rms / pts.length) || 1;
  return r.map(([x, y]) => [round((x - cx) / rms, 3), round((y - cy) / rms, 3)]);
}

function edgeRatios(verts) {
  if (!verts || verts.length < 2) return [];
  const lens = [];
  for (let i = 0; i < verts.length; i++) {
    const a = verts[i], b = verts[(i + 1) % verts.length];
    lens.push(Math.hypot(b[0] - a[0], b[1] - a[1]));
  }
  const max = Math.max(...lens) || 1;
  return lens.map((l) => round(l / max, 3));
}

// ---------------------------------------------------------------------------
// Shape catalogue (112 shapes)
// ---------------------------------------------------------------------------

const shapes = [];

function add(def) {
  const raw = def.template;
  const pts = normalize(raw);
  const outline = resample(pts, def.closed ? 64 : 48, def.closed);
  const vertsNorm = (def.verts || (def.closed && def.verts !== null ? null : null));
  const keyVerts = def.keyVerts || null;
  shapes.push({
    ...def,
    template: pts,
    outline: outline.map(([x, y]) => [round(x, 4), round(y, 4)]),
    keyVerts,
  });
}

// ---- Basic (13) ----
add({
  id: 'line', ru: 'Линия', en: 'Line', category: 'basic', kind: 'Line', closed: false,
  vertices: 2, segments: 1, aspect: 8.0, sym: 2, template: line([-1, 0], [1, 0], 24),
  keyVerts: [[-1, 0], [1, 0]], notes: 'straight open stroke; snaps horizontal/vertical',
});
add({
  id: 'segment', ru: 'Отрезок', en: 'Segment', category: 'basic', kind: 'Segment', closed: false,
  vertices: 2, segments: 1, aspect: 8.0, sym: 2, template: line([-0.8, 0], [0.8, 0], 20),
  keyVerts: [[-0.8, 0], [0.8, 0]], aliasOf: 'line', priorScale: 0.55,
  notes: 'bounded straight stroke (same geometry as line, distinct catalogue entry)',
});
add({
  id: 'ray', ru: 'Луч', en: 'Ray', category: 'basic', kind: 'Ray', closed: false,
  vertices: 5, segments: 4, aspect: 4.0, sym: 1,
  template: openPolyline([[-1, 0], [0.88, 0], [0.45, -0.38], [0.45, 0.38]], 10),
  keyVerts: [[-1, 0], [0.88, 0], [0.45, -0.38], [0.45, 0.38]], priorScale: 0.75,
  aliasOf: 'arrow_straight',
  notes: 'half-line: straight shaft with a one-sided arrow head (catalogue alias of straight arrow)',
});
add({
  id: 'circle', ru: 'Круг', en: 'Circle', category: 'basic', kind: 'Circle', closed: true,
  vertices: 0, segments: 1, aspect: 1.0, sym: 0, template: ellipse(0, 0, 1, 1, 72),
  keyVerts: null, notes: 'round closed loop',
});
add({
  id: 'ellipse', ru: 'Овал / эллипс', en: 'Ellipse', category: 'basic', kind: 'Ellipse', closed: true,
  vertices: 0, segments: 1, aspect: 1.62, sym: 2, template: ellipse(0, 0, 1, 0.62, 72),
  keyVerts: [[-1, 0], [1, 0], [0, -0.62], [0, 0.62]], notes: 'stretched circle',
});
add({
  id: 'equilateral_triangle', ru: 'Равносторонний треугольник', en: 'Equilateral triangle', category: 'basic',
  kind: 'Triangle', closed: true, vertices: 3, segments: 3, aspect: 1.155, sym: 3,
  template: polygon(regular(3, 1, -90), 14), keyVerts: regular(3, 1, -90),
});
add({
  id: 'isosceles_triangle', ru: 'Равнобедренный треугольник', en: 'Isosceles triangle', category: 'basic',
  kind: 'Triangle', closed: true, vertices: 3, segments: 3, aspect: 0.9, sym: 1,
  template: polygon([[0, -1], [0.68, 0.72], [-0.68, 0.72]], 14),
  keyVerts: [[0, -1], [0.68, 0.72], [-0.68, 0.72]],
});
add({
  id: 'right_triangle', ru: 'Прямоугольный треугольник', en: 'Right triangle', category: 'basic',
  kind: 'RightTriangle', closed: true, vertices: 3, segments: 3, aspect: 1.0, sym: 1,
  template: polygon([[-0.85, -0.85], [-0.85, 0.85], [0.85, 0.85]], 14),
  keyVerts: [[-0.85, -0.85], [-0.85, 0.85], [0.85, 0.85]],
});
add({
  id: 'square', ru: 'Квадрат', en: 'Square', category: 'basic', kind: 'Rectangle', closed: true,
  vertices: 4, segments: 4, aspect: 1.0, sym: 4,
  template: polygon([[-0.9, -0.9], [0.9, -0.9], [0.9, 0.9], [-0.9, 0.9]], 14),
  keyVerts: [[-0.9, -0.9], [0.9, -0.9], [0.9, 0.9], [-0.9, 0.9]],
});
add({
  id: 'rectangle', ru: 'Прямоугольник', en: 'Rectangle', category: 'basic', kind: 'Rectangle', closed: true,
  vertices: 4, segments: 4, aspect: 1.7, sym: 2,
  template: polygon([[-1, -0.6], [1, -0.6], [1, 0.6], [-1, 0.6]], 14),
  keyVerts: [[-1, -0.6], [1, -0.6], [1, 0.6], [-1, 0.6]],
});
add({
  id: 'rhombus', ru: 'Ромб', en: 'Rhombus', category: 'basic', kind: 'Diamond', closed: true,
  vertices: 4, segments: 4, aspect: 0.66, sym: 2,
  template: polygon([[0, -1], [0.66, 0], [0, 1], [-0.66, 0]], 14),
  keyVerts: [[0, -1], [0.66, 0], [0, 1], [-0.66, 0]],
});
add({
  id: 'parallelogram', ru: 'Параллелограмм', en: 'Parallelogram', category: 'basic', kind: 'Parallelogram', closed: true,
  vertices: 4, segments: 4, aspect: 1.25, sym: 0,
  template: polygon([[-0.55, -0.62], [0.95, -0.62], [0.55, 0.62], [-0.95, 0.62]], 14),
  keyVerts: [[-0.55, -0.62], [0.95, -0.62], [0.55, 0.62], [-0.95, 0.62]],
});
add({
  id: 'rounded_rectangle', ru: 'Скруглённый прямоугольник', en: 'Rounded rectangle', category: 'basic',
  kind: 'RoundedRectangle', closed: true, vertices: 8, segments: 8, aspect: 1.5, sym: 2,
  template: roundedRect(2, 1.33, 0.32, 8),
  keyVerts: [[-1, -0.35], [1, -0.35], [1, 0.35], [-1, 0.35]], cornerRadius: 0.32,
});

// ---- Polygons (12) ----
add({
  id: 'trapezoid', ru: 'Трапеция', en: 'Trapezoid', category: 'polygons', kind: 'Trapezoid', closed: true,
  vertices: 4, segments: 4, aspect: 1.45, sym: 0,
  template: polygon([[-0.45, -0.62], [0.75, -0.62], [0.98, 0.62], [-0.98, 0.62]], 14),
  keyVerts: [[-0.45, -0.62], [0.75, -0.62], [0.98, 0.62], [-0.98, 0.62]],
});
add({
  id: 'isosceles_trapezoid', ru: 'Равнобедренная трапеция', en: 'Isosceles trapezoid', category: 'polygons',
  kind: 'Trapezoid', closed: true, vertices: 4, segments: 4, aspect: 1.5, sym: 1,
  template: polygon([[-0.55, -0.62], [0.55, -0.62], [0.98, 0.62], [-0.98, 0.62]], 14),
  keyVerts: [[-0.55, -0.62], [0.55, -0.62], [0.98, 0.62], [-0.98, 0.62]], priorScale: 0.8,
});
add({
  id: 'right_trapezoid', ru: 'Прямоугольная трапеция', en: 'Right trapezoid', category: 'polygons',
  kind: 'RightTrapezoid', closed: true, vertices: 4, segments: 4, aspect: 1.2, sym: 0,
  template: polygon([[-0.62, -0.72], [0.12, -0.72], [0.95, 0.72], [-0.62, 0.72]], 14),
  keyVerts: [[-0.62, -0.72], [0.12, -0.72], [0.95, 0.72], [-0.62, 0.72]],
});
add({
  id: 'regular_pentagon', ru: 'Правильный пятиугольник', en: 'Regular pentagon', category: 'polygons',
  kind: 'Pentagon', closed: true, vertices: 5, segments: 5, aspect: 1.05, sym: 5,
  template: polygon(regular(5, 1, -90), 10), keyVerts: regular(5, 1, -90),
});
add({
  id: 'irregular_pentagon', ru: 'Неправильный пятиугольник', en: 'Irregular pentagon', category: 'polygons',
  kind: 'IrregularPentagon', closed: true, vertices: 5, segments: 5, aspect: 1.1, sym: 0,
  template: polygon([[0, -0.95], [0.95, -0.15], [0.55, 0.85], [-0.45, 0.9], [-0.95, 0.05]], 10),
  keyVerts: [[0, -0.95], [0.95, -0.15], [0.55, 0.85], [-0.45, 0.9], [-0.95, 0.05]], priorScale: 0.85,
});
add({
  id: 'hexagon', ru: 'Шестиугольник', en: 'Hexagon', category: 'polygons', kind: 'Hexagon', closed: true,
  vertices: 6, segments: 6, aspect: 0.88, sym: 6, template: polygon(regular(6, 1, -90), 10),
  keyVerts: regular(6, 1, -90),
});
add({
  id: 'heptagon', ru: 'Семиугольник', en: 'Heptagon', category: 'polygons', kind: 'Heptagon', closed: true,
  vertices: 7, segments: 7, aspect: 0.95, sym: 7, template: polygon(regular(7, 1, -90), 9),
  keyVerts: regular(7, 1, -90),
});
add({
  id: 'octagon', ru: 'Восьмиугольник', en: 'Octagon', category: 'polygons', kind: 'Octagon', closed: true,
  vertices: 8, segments: 8, aspect: 1.0, sym: 8, template: polygon(regular(8, 1, -90), 8),
  keyVerts: regular(8, 1, -90),
});
add({
  id: 'nonagon', ru: 'Девятиугольник', en: 'Nonagon', category: 'polygons', kind: 'Nonagon', closed: true,
  vertices: 9, segments: 9, aspect: 0.98, sym: 9, template: polygon(regular(9, 1, -90), 8),
  keyVerts: regular(9, 1, -90),
});
add({
  id: 'decagon', ru: 'Десятиугольник', en: 'Decagon', category: 'polygons', kind: 'Decagon', closed: true,
  vertices: 10, segments: 10, aspect: 1.0, sym: 10, template: polygon(regular(10, 1, -90), 8),
  keyVerts: regular(10, 1, -90),
});
add({
  id: 'dodecagon', ru: 'Двенадцатиугольник', en: 'Dodecagon', category: 'polygons', kind: 'Dodecagon', closed: true,
  vertices: 12, segments: 12, aspect: 1.0, sym: 12, template: polygon(regular(12, 1, -90), 7),
  keyVerts: regular(12, 1, -90),
});
add({
  id: 'kite', ru: 'Дельтоид (змейка)', en: 'Kite', category: 'polygons', kind: 'Kite', closed: true,
  vertices: 4, segments: 4, aspect: 0.68, sym: 1,
  template: polygon([[0, -1], [0.68, -0.2], [0, 1], [-0.68, -0.2]], 14),
  keyVerts: [[0, -1], [0.68, -0.2], [0, 1], [-0.68, -0.2]],
});

// ---- Stars, arrows & pointers (10) ----
add({
  id: 'star4', ru: '4-конечная звезда', en: '4-point star', category: 'stars_arrows', kind: 'Star4', closed: true,
  vertices: 8, segments: 8, aspect: 1.0, sym: 4, template: polygon(starVerts(4, 1, 0.36), 10),
  keyVerts: starVerts(4, 1, 0.36),
});
add({
  id: 'star5', ru: '5-конечная звезда', en: '5-point star', category: 'stars_arrows', kind: 'Star', closed: true,
  vertices: 10, segments: 10, aspect: 1.05, sym: 5, template: polygon(starVerts(5, 1, 0.42), 8),
  keyVerts: starVerts(5, 1, 0.42),
});
add({
  id: 'star6', ru: '6-конечная звезда', en: '6-point star', category: 'stars_arrows', kind: 'Star6', closed: true,
  vertices: 12, segments: 12, aspect: 0.9, sym: 6, template: polygon(starVerts(6, 1, 0.5), 8),
  keyVerts: starVerts(6, 1, 0.5),
});
add({
  id: 'star8', ru: '8-конечная звезда', en: '8-point star', category: 'stars_arrows', kind: 'Star8', closed: true,
  vertices: 16, segments: 16, aspect: 1.0, sym: 8, template: polygon(starVerts(8, 1, 0.55), 7),
  keyVerts: starVerts(8, 1, 0.55),
});
add({
  id: 'arrow_straight', ru: 'Стрелка прямая', en: 'Straight arrow', category: 'stars_arrows', kind: 'Arrow', closed: false,
  vertices: 4, segments: 3, aspect: 4.0, sym: 0,
  template: openPolyline([[-1, 0], [0.88, 0], [0.45, -0.38], [0.45, 0.38]], 12),
  keyVerts: [[-1, 0], [0.88, 0], [0.45, -0.38], [0.45, 0.38]],
  notes: 'shaft + symmetric V head',
});
add({
  id: 'arrow_curved', ru: 'Стрелка изогнутая', en: 'Curved arrow', category: 'stars_arrows', kind: 'CurvedArrow', closed: false,
  vertices: 8, segments: 6, aspect: 1.6, sym: 0,
  template: join(
    cubic([-1, 0.6], [-0.45, -0.65], [0.1, 0.35], [0.72, -0.45], 20),
    line([0.72, -0.45], [0.25, -0.38], 5).slice(1),
    line([0.25, -0.38], [0.52, -0.78], 5).slice(1),
  ),
  keyVerts: [[-1, 0.6], [0.72, -0.45], [0.25, -0.38], [0.52, -0.78]],
});
add({
  id: 'arrow_double', ru: 'Двусторонняя стрелка', en: 'Double arrow', category: 'stars_arrows', kind: 'DoubleArrow', closed: false,
  vertices: 6, segments: 5, aspect: 2.8, sym: 2,
  template: openPolyline([[-0.55, -0.36], [-0.92, 0], [-0.55, 0.36], [0.55, 0.36], [0.92, 0], [0.55, -0.36]], 8),
  keyVerts: [[-0.55, -0.36], [-0.92, 0], [-0.55, 0.36], [0.55, 0.36], [0.92, 0], [0.55, -0.36]],
});
add({
  id: 'arrow_block', ru: 'Блок-стрелка', en: 'Block arrow', category: 'stars_arrows', kind: 'BlockArrow', closed: true,
  vertices: 7, segments: 7, aspect: 1.7, sym: 1,
  template: polygon([[-1, -0.24], [-0.18, -0.24], [-0.18, -0.62], [1, 0], [-0.18, 0.62], [-0.18, 0.24], [-1, 0.24]], 10),
  keyVerts: [[-1, -0.24], [-0.18, -0.24], [-0.18, -0.62], [1, 0], [-0.18, 0.62], [-0.18, 0.24], [-1, 0.24]],
});
add({
  id: 'chevron', ru: 'Шеврон', en: 'Chevron', category: 'stars_arrows', kind: 'Chevron', closed: false,
  vertices: 3, segments: 2, aspect: 1.25, sym: 1,
  template: openPolyline([[-0.85, 0.55], [0, -0.65], [0.85, 0.55]], 18),
  keyVerts: [[-0.85, 0.55], [0, -0.65], [0.85, 0.55]],
});
add({
  id: 'flag', ru: 'Флажок / вымпел', en: 'Flag / pennant', category: 'stars_arrows', kind: 'Flag', closed: false,
  vertices: 6, segments: 5, aspect: 0.9, sym: 0,
  template: openPolyline([[-0.45, 0.95], [-0.45, -0.95], [0.9, -0.72], [0.38, -0.38], [0.9, -0.05], [-0.45, 0.12]], 10),
  keyVerts: [[-0.45, 0.95], [-0.45, -0.95], [0.9, -0.72], [0.38, -0.38], [0.9, -0.05], [-0.45, 0.12]],
});

// ---- Symbols & everyday (11) ----
{
  const heart = [];
  for (let i = 0; i < 72; i++) {
    const t = i / 72 * TAU;
    const x = 16 * Math.sin(t) ** 3;
    const y = -(13 * Math.cos(t) - 5 * Math.cos(2 * t) - 2 * Math.cos(3 * t) - Math.cos(4 * t));
    heart.push([x / 17, y / 17]);
  }
  add({
    id: 'heart', ru: 'Сердце', en: 'Heart', category: 'symbols', kind: 'Heart', closed: true,
    vertices: 0, segments: 2, aspect: 1.0, sym: 1, template: heart, keyVerts: [[0, 0.85], [0, -0.35], [-0.72, -0.55], [0.72, -0.55]],
  });
}
{
  // Crescent: outer circle minus inner circle (mouth to the right).
  const r1 = 1, r2 = 0.82, d = 0.36;
  const ix = (d * d + r1 * r1 - r2 * r2) / (2 * d);
  const iy = Math.sqrt(Math.max(0, r1 * r1 - ix * ix));
  const aOuter = Math.atan2(iy, ix);
  const aInner = Math.atan2(iy, ix - d);
  // Outer left arc from +aOuter CCW to TAU-aOuter? choose arc through PI.
  const outer = arc(0, 0, r1, r1, aOuter, TAU - aOuter, 42);
  const inner = arc(d, 0, r2, r2, TAU - aInner, aInner, 36).reverse();
  add({
    id: 'crescent', ru: 'Полумесяц', en: 'Crescent', category: 'symbols', kind: 'Crescent', closed: true,
    vertices: 2, segments: 2, aspect: 1.0, sym: 1, template: join(outer, inner),
    keyVerts: [[-1, 0], [ix, -iy], [ix, iy]],
  });
}
{
  // Teardrop: top point + round bottom.
  const top = [0, -1];
  const r = 0.62, cy = 0.28;
  const right = cubic(top, [0.12, -0.55], [r, -0.2], [r, cy], 12);
  const bottom = arc(0, cy, r, r, 0, Math.PI, 30);
  const left = cubic([-r, cy], [-r, -0.2], [-0.12, -0.55], top, 12);
  add({
    id: 'drop', ru: 'Капля', en: 'Drop', category: 'symbols', kind: 'Drop', closed: true,
    vertices: 1, segments: 2, aspect: 0.78, sym: 1, template: join(right, bottom, left),
    keyVerts: [[0, -1], [r, cy], [0, cy + r], [-r, cy]],
  });
}
{
  // Cloud: polar envelope of overlapping puffs.
  const puffs = [
    [-0.55, 0.12, 0.42], [-0.18, -0.2, 0.48], [0.28, -0.22, 0.46],
    [0.62, 0.1, 0.4], [0.05, 0.28, 0.52], [-0.3, 0.32, 0.38],
  ];
  const cloud = [];
  for (let i = 0; i < 72; i++) {
    const a = i / 72 * TAU;
    const ux = Math.cos(a), uy = Math.sin(a);
    let best = 0.15;
    for (const [cx, cy, r] of puffs) {
      const proj = cx * ux + cy * uy;
      const perp2 = (cx * cx + cy * cy) - proj * proj;
      const disc = r * r - perp2;
      if (disc > 0) best = Math.max(best, proj + Math.sqrt(disc));
    }
    cloud.push([ux * best, uy * best]);
  }
  add({
    id: 'cloud', ru: 'Облако', en: 'Cloud', category: 'symbols', kind: 'Cloud', closed: true,
    vertices: 0, segments: 6, aspect: 1.45, sym: 0, template: cloud,
    keyVerts: [[-0.6, 0.1], [-0.15, -0.55], [0.35, -0.55], [0.85, 0.15], [0.1, 0.7]],
  });
}
{
  const spiral = [];
  for (let i = 0; i <= 96; i++) {
    const t = i / 96;
    const a = t * TAU * 2.25;
    const r = 0.08 + 0.92 * t;
    spiral.push([r * Math.cos(a), r * Math.sin(a)]);
  }
  add({
    id: 'spiral', ru: 'Спираль (архимедова)', en: 'Spiral (Archimedean)', category: 'symbols', kind: 'Spiral', closed: false,
    vertices: 0, segments: 1, aspect: 1.0, sym: 0, template: spiral,
    keyVerts: [[0, 0], [1, 0], [0, 1], [-1, 0]],
  });
}
{
  const a = 0.32;
  const plus = [
    [-a, -1], [a, -1], [a, -a], [1, -a], [1, a], [a, a],
    [a, 1], [-a, 1], [-a, a], [-1, a], [-1, -a], [-a, -a],
  ];
  add({
    id: 'cross_plus', ru: 'Крест / плюс', en: 'Cross / plus', category: 'symbols', kind: 'Cross', closed: true,
    vertices: 12, segments: 12, aspect: 1.0, sym: 4, template: polygon(plus, 7), keyVerts: plus,
  });
  const rot = plus.map(([x, y]) => [(x - y) / Math.SQRT2, (x + y) / Math.SQRT2]);
  add({
    id: 'cross_x', ru: 'Косой крест (X)', en: 'X cross', category: 'symbols', kind: 'CrossX', closed: true,
    vertices: 12, segments: 12, aspect: 1.0, sym: 4, template: polygon(rot, 7), keyVerts: rot, priorScale: 0.9,
  });
}
add({
  id: 'lightning', ru: 'Молния', en: 'Lightning bolt', category: 'symbols', kind: 'Lightning', closed: true,
  vertices: 6, segments: 6, aspect: 0.55, sym: 0,
  template: polygon([[0.18, -1], [-0.55, 0.06], [-0.08, 0.06], [-0.25, 1], [0.58, -0.14], [0.1, -0.14]], 10),
  keyVerts: [[0.18, -1], [-0.55, 0.06], [-0.08, 0.06], [-0.25, 1], [0.58, -0.14], [0.1, -0.14]],
});
{
  const outer = ellipse(0, 0, 1, 1, 44);
  const inner = ellipse(0, 0, 0.52, 0.52, 28).reverse();
  add({
    id: 'ring', ru: 'Кольцо / бублик', en: 'Ring / donut', category: 'symbols', kind: 'Ring', closed: true,
    vertices: 0, segments: 2, aspect: 1.0, sym: 0, template: [...outer, ...inner],
    keyVerts: [[1, 0], [0, 1], [-1, 0], [0.52, 0], [-0.52, 0]], notes: 'two concentric loops (single-stroke sketch)',
  });
}
add({
  id: 'bracket_square', ru: 'Квадратная скобка', en: 'Square bracket', category: 'symbols', kind: 'SquareBracket', closed: false,
  vertices: 4, segments: 3, aspect: 0.5, sym: 0,
  template: openPolyline([[0.42, -0.95], [-0.3, -0.95], [-0.3, 0.95], [0.42, 0.95]], 14),
  keyVerts: [[0.42, -0.95], [-0.3, -0.95], [-0.3, 0.95], [0.42, 0.95]],
});
{
  const top = cubic([0.42, -1], [-0.05, -0.96], [-0.28, -0.78], [-0.28, -0.55], 10);
  const topSpike = cubic([-0.28, -0.55], [-0.28, -0.26], [-0.05, -0.1], [-0.55, 0], 10);
  const bottomSpike = cubic([-0.55, 0], [-0.05, 0.1], [-0.28, 0.26], [-0.28, 0.55], 10);
  const bottom = cubic([-0.28, 0.55], [-0.28, 0.78], [-0.05, 0.96], [0.42, 1], 10);
  add({
    id: 'bracket_curly', ru: 'Фигурная скобка', en: 'Curly bracket', category: 'symbols', kind: 'CurlyBracket', closed: false,
    vertices: 4, segments: 4, aspect: 0.45, sym: 1, template: join(top, topSpike, bottomSpike, bottom),
    keyVerts: [[0.42, -1], [-0.28, -0.55], [-0.55, 0], [-0.28, 0.55], [0.42, 1]],
  });
}

// ---- Rare & mathematical (16) ----
{
  // Reuleaux triangle: three circular arcs.
  const s = 1.0;
  const R = s / Math.sqrt(3);
  const t = regular(3, R, -90);
  const arcBetween = (center, a, b, n = 22) => {
    const a0 = Math.atan2(a[1] - center[1], a[0] - center[0]);
    const a1 = Math.atan2(b[1] - center[1], b[0] - center[0]);
    let da = a1 - a0;
    while (da > Math.PI) da -= TAU;
    while (da < -Math.PI) da += TAU;
    const out = [];
    for (let i = 0; i <= n; i++) {
      const ang = a0 + da * i / n;
      out.push([center[0] + s * Math.cos(ang), center[1] + s * Math.sin(ang)]);
    }
    return out;
  };
  const reu = join(
    arcBetween(t[0], t[1], t[2]),
    arcBetween(t[1], t[2], t[0]),
    arcBetween(t[2], t[0], t[1]),
  );
  add({
    id: 'reuleaux_triangle', ru: 'Рело-треугольник', en: 'Reuleaux triangle', category: 'math_exotic',
    kind: 'ReuleauxTriangle', closed: true, vertices: 3, segments: 3, aspect: 1.0, sym: 3, template: reu,
    keyVerts: t,
  });
}
{
  // Reuleaux pentagon: arcs of a regular pentagon with radius equal to its diagonal.
  const n = 5;
  const R = 0.62;
  const vs = regular(n, R, -90);
  const diag = 2 * R * Math.sin(Math.PI * n / n / 2 * (n - 1) / n * 2); // approximate
  const radius = Math.hypot(vs[0][0] - vs[2][0], vs[0][1] - vs[2][1]);
  const arcBetween = (center, a, b, rad, steps = 10) => {
    const a0 = Math.atan2(a[1] - center[1], a[0] - center[0]);
    const a1 = Math.atan2(b[1] - center[1], b[0] - center[0]);
    let da = a1 - a0;
    while (da > Math.PI) da -= TAU;
    while (da < -Math.PI) da += TAU;
    const out = [];
    for (let i = 0; i <= steps; i++) {
      const ang = a0 + da * i / steps;
      out.push([center[0] + rad * Math.cos(ang), center[1] + rad * Math.sin(ang)]);
    }
    return out;
  };
  const rolls = [];
  for (let i = 0; i < n; i++) {
    const a = vs[(i + 2) % n], b = vs[(i + 3) % n];
    rolls.push(arcBetween(vs[i], a, b, radius, 10));
  }
  add({
    id: 'reuleaux_polygon', ru: 'Рело-многоугольник', en: 'Reuleaux polygon', category: 'math_exotic',
    kind: 'ReuleauxPolygon', closed: true, vertices: 5, segments: 5, aspect: 1.0, sym: 5,
    template: join(...rolls), keyVerts: vs,
  });
}
{
  const pts = [];
  for (let i = 0; i < 96; i++) {
    const t = i / 96 * TAU;
    const d = 1 + Math.sin(t) ** 2;
    pts.push([1.7 * Math.cos(t) / d, 1.7 * Math.sin(t) * Math.cos(t) / d]);
  }
  add({
    id: 'lemniscate', ru: 'Лемниската Бернулли', en: 'Lemniscate of Bernoulli', category: 'math_exotic',
    kind: 'Lemniscate', closed: true, vertices: 0, segments: 1, aspect: 1.7, sym: 2, template: pts,
    keyVerts: [[0, 0], [0.85, 0.42], [-0.85, 0.42], [0.85, -0.42], [-0.85, -0.42]],
  });
}
{
  const pts = [];
  for (let i = 0; i < 80; i++) {
    const t = i / 80 * TAU;
    pts.push([0.62 * (2 * Math.cos(t) - Math.cos(2 * t)), 0.62 * (2 * Math.sin(t) - Math.sin(2 * t))]);
  }
  add({
    id: 'cardioid', ru: 'Кардиоида', en: 'Cardioid', category: 'math_exotic', kind: 'Cardioid', closed: true,
    vertices: 0, segments: 1, aspect: 0.85, sym: 1, template: pts,
    keyVerts: [[0.62, 0], [-0.62, 0], [0, 0.62]],
  });
}
{
  const pts = [];
  const n = 4.0;
  for (let i = 0; i < 72; i++) {
    const t = i / 72 * TAU;
    const c = Math.cos(t), s = Math.sin(t);
    pts.push([
      Math.sign(c) * Math.abs(c) ** (2 / n),
      Math.sign(s) * Math.abs(s) ** (2 / n),
    ]);
  }
  add({
    id: 'superellipse', ru: 'Суперэллипс (сквиркл)', en: 'Superellipse (squircle)', category: 'math_exotic',
    kind: 'Superellipse', closed: true, vertices: 0, segments: 1, aspect: 1.0, sym: 4, template: pts,
    keyVerts: [[1, 0], [0, 1], [-1, 0], [0, -1], [0.82, 0.82], [-0.82, 0.82]],
  });
}
{
  // Arbelos: big semicircle + two inner semicircles on a shared base.
  const big = arc(0, 0, 1, 0.72, Math.PI, 0, 36); // upper half (y down: PI -> 0 goes over negative y)
  const smallR = arc(0.5, 0, 0.5, 0.36, 0, Math.PI, 20);
  const smallL = arc(-0.5, 0, 0.5, 0.36, 0, Math.PI, 20);
  add({
    id: 'arbelos', ru: 'Арбелос', en: 'Arbelos', category: 'math_exotic', kind: 'Arbelos', closed: true,
    vertices: 0, segments: 3, aspect: 1.4, sym: 1, template: [...big, ...smallR, ...smallL],
    keyVerts: [[-1, 0], [1, 0], [0, 0], [0, -0.72]],
  });
}
{
  const vs = regular(5, 1, -90);
  const order = [0, 2, 4, 1, 3];
  const pentagram = polygon(order.map((i) => vs[i]), 16);
  add({
    id: 'pentagram', ru: 'Пентаграмма', en: 'Pentagram', category: 'math_exotic', kind: 'Pentagram', closed: true,
    vertices: 5, segments: 5, aspect: 1.05, sym: 5, template: pentagram,
    keyVerts: order.map((i) => vs[i]), selfIntersecting: true,
  });
}
{
  const vs = regular(6, 1, -90);
  const order = [0, 2, 4, 1, 3, 5];
  const hexagram = polygon(order.map((i) => vs[i]), 14);
  add({
    id: 'hexagram', ru: 'Гексаграмма', en: 'Hexagram', category: 'math_exotic', kind: 'Hexagram', closed: true,
    vertices: 6, segments: 6, aspect: 1.0, sym: 6, template: hexagram,
    keyVerts: order.map((i) => vs[i]), selfIntersecting: true,
  });
}
add({
  id: 'truncated_triangle', ru: 'Усечённый треугольник', en: 'Truncated triangle', category: 'math_exotic',
  kind: 'TruncatedTriangle', closed: true, vertices: 6, segments: 6, aspect: 1.05, sym: 1,
  template: polygon([[-0.3, -1], [0.3, -1], [0.96, 0.16], [0.68, 0.82], [-0.68, 0.82], [-0.96, 0.16]], 10),
  keyVerts: [[-0.3, -1], [0.3, -1], [0.96, 0.16], [0.68, 0.82], [-0.68, 0.82], [-0.96, 0.16]],
});
add({
  id: 'cube', ru: 'Параллелепипед-проекция (куб)', en: 'Cube projection', category: 'math_exotic',
  kind: 'Cube', closed: false, vertices: 8, segments: 7, aspect: 1.05, sym: 0,
  template: openPolyline([
    [-0.75, -0.1], [0.15, -0.1], [0.15, 0.8], [-0.75, 0.8], [-0.75, -0.1],
    [-0.25, -0.65], [0.65, -0.65], [0.65, 0.25], [-0.25, 0.25], [0.15, -0.1],
  ], 8),
  keyVerts: [[-0.75, -0.1], [0.15, -0.1], [0.15, 0.8], [-0.75, 0.8], [-0.25, -0.65], [0.65, -0.65], [0.65, 0.25], [-0.25, 0.25]],
  notes: 'wireframe cube drawn in one stroke',
});
{
  const top = ellipse(0, -0.62, 0.62, 0.26, 30);
  const rightSide = line([0.62, -0.62], [0.62, 0.5], 8);
  const bottomArc = arc(0, 0.5, 0.62, 0.28, 0, Math.PI, 20);
  const leftSide = line([-0.62, 0.5], [-0.62, -0.62], 8);
  add({
    id: 'cylinder', ru: 'Цилиндр-проекция', en: 'Cylinder projection', category: 'math_exotic',
    kind: 'Cylinder', closed: true, vertices: 0, segments: 4, aspect: 0.8, sym: 1,
    template: join(top, rightSide, bottomArc, leftSide), keyVerts: [[-0.62, -0.62], [0.62, -0.62], [0.62, 0.5], [-0.62, 0.5]],
  });
}
{
  const apex = [0, -0.95];
  const left = [-0.68, 0.45], right = [0.68, 0.45];
  const base = arc(0, 0.45, 0.68, 0.3, 0, Math.PI, 26);
  add({
    id: 'cone', ru: 'Конус-проекция', en: 'Cone projection', category: 'math_exotic', kind: 'Cone', closed: true,
    vertices: 3, segments: 3, aspect: 0.72, sym: 1,
    template: join([apex, right], base, [left, apex]),
    keyVerts: [apex, right, [0, 0.75], left],
  });
}
{
  const apex = [0, -1], right = [0.82, 0.42], front = [0, 0.9], left = [-0.82, 0.42];
  add({
    id: 'pyramid', ru: 'Пирамида-проекция', en: 'Pyramid projection', category: 'math_exotic', kind: 'Pyramid', closed: false,
    vertices: 5, segments: 6, aspect: 0.82, sym: 1,
    template: openPolyline([apex, right, front, left, apex, front], 12),
    keyVerts: [apex, right, front, left],
  });
}
{
  const outer = ellipse(0, 0, 1, 0.66, 48);
  const inner = ellipse(0, 0, 0.42, 0.24, 26).reverse();
  add({
    id: 'torus', ru: 'Тор-схема', en: 'Torus schematic', category: 'math_exotic', kind: 'Torus', closed: true,
    vertices: 0, segments: 2, aspect: 1.5, sym: 2, template: [...outer, ...inner],
    keyVerts: [[1, 0], [0, 0.66], [-1, 0], [0.42, 0], [-0.42, 0]],
  });
}
{
  const pts = [];
  for (let i = 0; i <= 64; i++) {
    const t = i / 64;
    pts.push([-1 + 2 * t, -0.45 * Math.sin(t * TAU)]);
  }
  add({
    id: 'sine_segment', ru: 'Синусоидальный сегмент', en: 'Sine segment', category: 'math_exotic',
    kind: 'SineSegment', closed: false, vertices: 0, segments: 1, aspect: 2.2, sym: 2, template: pts,
    keyVerts: [[-1, 0], [-0.75, -0.45], [-0.25, 0.45], [0.25, -0.45], [0.75, 0.45], [1, 0]],
  });
}
{
  const pts = [];
  for (let i = 0; i < 96; i++) {
    const t = i / 96 * TAU;
    pts.push([Math.sin(3 * t), Math.sin(2 * t)]);
  }
  add({
    id: 'lissajous', ru: 'Фигура Лиссажу (простая)', en: 'Lissajous figure', category: 'math_exotic',
    kind: 'Lissajous', closed: true, vertices: 0, segments: 1, aspect: 1.0, sym: 2, template: pts,
    keyVerts: [[0, 0], [1, 1], [-1, 1], [1, -1], [-1, -1]], selfIntersecting: true,
  });
}


// ---------------------------------------------------------------------------
// Expansion pack: 50 additional shapes (indices 63-112)
// ---------------------------------------------------------------------------

// ---- Basic silhouettes (5) ----
{
  const r = 0.5, hw = 1.45;
  const capsule = join(
    line([-hw + r, -r], [hw - r, -r], 8),
    arc(hw - r, 0, r, r, -Math.PI / 2, Math.PI / 2, 20),
    line([hw - r, r], [-hw + r, r], 8),
    arc(-hw + r, 0, r, r, Math.PI / 2, Math.PI * 1.5, 20),
  );
  add({
    id: 'capsule', ru: 'Капсула', en: 'Capsule', category: 'basic', kind: 'Capsule', closed: true,
    vertices: 4, segments: 4, aspect: 2.9, sym: 2, template: capsule,
    keyVerts: [[-hw, -r], [-hw + r, -r], [hw - r, -r], [hw, -r], [hw, r], [-hw, r]],
  });
}
{
  const semi = join(
    arc(0, 0, 1, 1, Math.PI, TAU, 48),
    line([1, 0], [-1, 0], 16),
  );
  add({
    id: 'semicircle', ru: 'Полукруг', en: 'Semicircle', category: 'basic', kind: 'Semicircle', closed: true,
    vertices: 2, segments: 2, aspect: 2.0, sym: 1, template: semi,
    keyVerts: [[-1, 0], [0, -1], [1, 0]],
  });
}
{
  const quarter = join(
    line([0, 0], [1, 0], 8),
    arc(0, 0, 1, 1, 0, Math.PI / 2, 30),
    line([0, 1], [0, 0], 8),
  );
  add({
    id: 'quarter_circle', ru: 'Четверть круга', en: 'Quarter circle', category: 'basic', kind: 'QuarterCircle', closed: true,
    vertices: 3, segments: 3, aspect: 1.0, sym: 1, template: quarter,
    keyVerts: [[0, 0], [1, 0], [0, 1]], priorScale: 0.85,
  });
}
{
  const cUp = [0, 0.75], rLens = 1.25;
  const up = arc(cUp[0], cUp[1], rLens, rLens, Math.atan2(-0.75, -1), Math.atan2(-0.75, 1), 36);
  const down = arc(0, -0.75, rLens, rLens, Math.atan2(0.75, 1), Math.atan2(0.75, -1), 36);
  add({
    id: 'lens', ru: 'Линза', en: 'Lens', category: 'basic', kind: 'Lens', closed: true,
    vertices: 2, segments: 2, aspect: 2.0, sym: 2, template: join(up, down),
    keyVerts: [[-1, 0], [0, -0.5], [1, 0], [0, 0.5]],
  });
}
{
  const arch = join(
    line([-0.7, 0.8], [-0.7, -0.2], 10),
    arc(0, -0.2, 0.7, 0.7, Math.PI, TAU, 28),
    line([0.7, -0.2], [0.7, 0.8], 10),
    line([0.7, 0.8], [-0.7, 0.8], 10),
  );
  add({
    id: 'arch', ru: 'Арка', en: 'Arch', category: 'basic', kind: 'Arch', closed: true,
    vertices: 4, segments: 4, aspect: 0.78, sym: 1, template: arch,
    keyVerts: [[-0.7, 0.8], [-0.7, -0.2], [0, -0.9], [0.7, -0.2], [0.7, 0.8]],
  });
}

// ---- Polygons & silhouettes (10) ----
add({
  id: 'hendecagon', ru: 'Одиннадцатиугольник', en: 'Hendecagon', category: 'polygons', kind: 'Hendecagon', closed: true,
  vertices: 11, segments: 11, aspect: 1.0, sym: 11, template: polygon(regular(11, 1, -90), 8),
  keyVerts: regular(11, 1, -90),
});
add({
  id: 'l_shape', ru: 'Г-образная фигура', en: 'L-shape', category: 'polygons', kind: 'LShape', closed: true,
  vertices: 6, segments: 6, aspect: 1.0, sym: 0,
  template: polygon([[-0.8, -0.8], [-0.2, -0.8], [-0.2, 0.2], [0.8, 0.2], [0.8, 0.8], [-0.8, 0.8]], 12),
  keyVerts: [[-0.8, -0.8], [-0.2, -0.8], [-0.2, 0.2], [0.8, 0.2], [0.8, 0.8], [-0.8, 0.8]],
});
add({
  id: 't_shape', ru: 'Т-образная фигура', en: 'T-shape', category: 'polygons', kind: 'TShape', closed: true,
  vertices: 8, segments: 8, aspect: 1.0, sym: 1,
  template: polygon([[-0.8, -0.8], [0.8, -0.8], [0.8, -0.2], [0.3, -0.2], [0.3, 0.8], [-0.3, 0.8], [-0.3, -0.2], [-0.8, -0.2]], 10),
  keyVerts: [[-0.8, -0.8], [0.8, -0.8], [0.8, -0.2], [0.3, -0.2], [0.3, 0.8], [-0.3, 0.8], [-0.3, -0.2], [-0.8, -0.2]],
});
add({
  id: 'u_shape', ru: 'П-образная фигура', en: 'U-shape', category: 'polygons', kind: 'UShape', closed: true,
  vertices: 8, segments: 8, aspect: 1.0, sym: 1,
  template: polygon([[-0.75, -0.8], [-0.75, 0.8], [0.75, 0.8], [0.75, -0.8], [0.2, -0.8], [0.2, 0.2], [-0.2, 0.2], [-0.2, -0.8]], 10),
  keyVerts: [[-0.75, -0.8], [-0.75, 0.8], [0.75, 0.8], [0.75, -0.8], [0.2, -0.8], [0.2, 0.2], [-0.2, 0.2], [-0.2, -0.8]],
});
add({
  id: 'h_shape', ru: 'Н-образная фигура', en: 'H-shape', category: 'polygons', kind: 'HShape', closed: true,
  vertices: 12, segments: 12, aspect: 0.94, sym: 1,
  template: polygon([[-0.75, -0.8], [-0.2, -0.8], [-0.2, -0.2], [0.2, -0.2], [0.2, -0.8], [0.75, -0.8], [0.75, 0.8], [0.2, 0.8], [0.2, 0.2], [-0.2, 0.2], [-0.2, 0.8], [-0.75, 0.8]], 8),
  keyVerts: [[-0.75, -0.8], [-0.2, -0.8], [-0.2, -0.2], [0.2, -0.2], [0.2, -0.8], [0.75, -0.8], [0.75, 0.8], [0.2, 0.8], [0.2, 0.2], [-0.2, 0.2], [-0.2, 0.8], [-0.75, 0.8]],
});
add({
  id: 'house', ru: 'Домик', en: 'House', category: 'polygons', kind: 'House', closed: true,
  vertices: 5, segments: 5, aspect: 0.9, sym: 1,
  template: polygon([[0, -0.85], [0.7, -0.1], [0.7, 0.8], [-0.7, 0.8], [-0.7, -0.1]], 12),
  keyVerts: [[0, -0.85], [0.7, -0.1], [0.7, 0.8], [-0.7, 0.8], [-0.7, -0.1]],
});
{
  const right = cubic([0.65, -0.8], [0.75, -0.2], [0.48, 0.42], [0, 0.9], 22);
  const left = cubic([0, 0.9], [-0.48, 0.42], [-0.75, -0.2], [-0.65, -0.8], 22);
  const top = line([-0.65, -0.8], [0.65, -0.8], 10);
  add({
    id: 'shield', ru: 'Щит', en: 'Shield', category: 'polygons', kind: 'Shield', closed: true,
    vertices: 4, segments: 3, aspect: 0.8, sym: 1, template: join(top, right, left),
    keyVerts: [[-0.65, -0.8], [0.65, -0.8], [0.55, 0.2], [0, 0.9], [-0.55, 0.2]],
  });
}
add({
  id: 'bowtie', ru: 'Бабочка (песочные часы)', en: 'Bowtie', category: 'polygons', kind: 'Bowtie', closed: true,
  vertices: 6, segments: 6, aspect: 1.0, sym: 2,
  template: polygon([[-0.8, -0.75], [0.8, -0.75], [0.15, 0], [0.8, 0.75], [-0.8, 0.75], [-0.15, 0]], 10),
  keyVerts: [[-0.8, -0.75], [0.8, -0.75], [0.15, 0], [0.8, 0.75], [-0.8, 0.75], [-0.15, 0]],
});
{
  const h = 0.55, n = 0.26;
  const ticket = join(
    line([-1, -h], [1, -h], 10),
    line([1, -h], [1, -n], 4),
    arc(1, 0, n, n, -Math.PI / 2, -Math.PI * 1.5, 18),
    line([1, n], [1, h], 4),
    line([1, h], [-1, h], 10),
    line([-1, h], [-1, n], 4),
    arc(-1, 0, n, n, Math.PI / 2, -Math.PI / 2, 18),
    line([-1, -n], [-1, -h], 4),
  );
  add({
    id: 'ticket', ru: 'Билет', en: 'Ticket', category: 'polygons', kind: 'Ticket', closed: true,
    vertices: 8, segments: 8, aspect: 1.92, sym: 2, template: ticket,
    keyVerts: [[-1, -h], [1, -h], [1, -n], [1 - n, 0], [1, n], [1, h], [-1, h], [-1, n], [-1 + n, 0], [-1, -n]],
  });
}
add({
  id: 'chamfered_rectangle', ru: 'Прямоугольник со срезанными углами', en: 'Chamfered rectangle', category: 'polygons', kind: 'ChamferedRectangle', closed: true,
  vertices: 8, segments: 8, aspect: 1.67, sym: 2,
  template: polygon([[-0.68, -0.55], [0.68, -0.55], [1, -0.23], [1, 0.23], [0.68, 0.55], [-0.68, 0.55], [-1, 0.23], [-1, -0.23]], 10),
  keyVerts: [[-0.68, -0.55], [0.68, -0.55], [1, -0.23], [1, 0.23], [0.68, 0.55], [-0.68, 0.55], [-1, 0.23], [-1, -0.23]],
  priorScale: 0.85,
});

// ---- Stars, arrows & pointers (10) ----
for (const [id, ru, en, n, inner] of [
  ['star3', '3-конечная звезда', '3-point star', 3, 0.18],
  ['star7', '7-конечная звезда', '7-point star', 7, 0.5],
  ['star9', '9-конечная звезда', '9-point star', 9, 0.52],
  ['star10', '10-конечная звезда', '10-point star', 10, 0.54],
  ['star12', '12-конечная звезда', '12-point star', 12, 0.58],
]) {
  const kind = 'Star' + n;
  const verts = starVerts(n, 1, inner);
  add({
    id, ru, en, category: 'stars_arrows', kind, closed: true,
    vertices: n * 2, segments: n * 2, aspect: 1.0, sym: n,
    template: polygon(verts, n <= 7 ? 10 : 6), keyVerts: verts,
    priorScale: id === 'star3' ? 0.85 : undefined,
  });
}
add({
  id: 'arrow_bent', ru: 'Изогнутая стрелка под углом', en: 'Bent arrow', category: 'stars_arrows', kind: 'ArrowBent', closed: false,
  vertices: 6, segments: 5, aspect: 1.4, sym: 0,
  template: openPolyline([[-0.85, 0.8], [-0.85, -0.25], [0.62, -0.25], [0.22, -0.58], [0.22, 0.08], [0.62, -0.25]], 10),
  keyVerts: [[-0.85, 0.8], [-0.85, -0.25], [0.62, -0.25], [0.22, -0.58], [0.22, 0.08]],
});
{
  const shaft = join(
    line([-0.5, 0.9], [-0.5, -0.1], 10),
    arc(0, -0.1, 0.5, 0.5, Math.PI, TAU, 36),
    line([0.5, -0.1], [0.5, 0.62], 10),
  );
  const head = openPolyline([[0.5, 0.62], [0.18, 0.22], [0.82, 0.22], [0.5, 0.62]], 6);
  add({
    id: 'arrow_uturn', ru: 'Разворотная стрелка (U-turn)', en: 'U-turn arrow', category: 'stars_arrows', kind: 'ArrowUturn', closed: false,
    vertices: 6, segments: 6, aspect: 0.8, sym: 0, template: join(shaft, head),
    keyVerts: [[-0.5, 0.9], [-0.5, -0.1], [0, -0.6], [0.5, -0.1], [0.5, 0.62], [0.18, 0.22], [0.82, 0.22]],
  });
}
add({
  id: 'arrow_double_block', ru: 'Двусторонняя блочная стрелка', en: 'Double block arrow', category: 'stars_arrows', kind: 'ArrowDoubleBlock', closed: true,
  vertices: 10, segments: 10, aspect: 2.0, sym: 2,
  template: polygon([[-1, 0], [-0.55, -0.5], [-0.55, -0.25], [0.55, -0.25], [0.55, -0.5], [1, 0], [0.55, 0.5], [0.55, 0.25], [-0.55, 0.25], [-0.55, 0.5]], 8),
  keyVerts: [[-1, 0], [-0.55, -0.5], [-0.55, -0.25], [0.55, -0.25], [0.55, -0.5], [1, 0], [0.55, 0.5], [0.55, 0.25], [-0.55, 0.25], [-0.55, 0.5]],
});
add({
  id: 'pennant', ru: 'Треугольный флажок', en: 'Pennant', category: 'stars_arrows', kind: 'Pennant', closed: false,
  vertices: 4, segments: 3, aspect: 0.9, sym: 0,
  template: openPolyline([[-0.45, 0.95], [-0.45, -0.95], [0.95, -0.3], [-0.45, 0.05]], 12),
  keyVerts: [[-0.45, 0.95], [-0.45, -0.95], [0.95, -0.3], [-0.45, 0.05]],
});
add({
  id: 'cursor_pointer', ru: 'Курсор-указатель', en: 'Pointer cursor', category: 'stars_arrows', kind: 'CursorPointer', closed: true,
  vertices: 7, segments: 7, aspect: 0.75, sym: 0,
  template: polygon([[-0.55, -0.85], [-0.55, 0.55], [-0.23, 0.25], [0.02, 0.88], [0.28, 0.76], [0.04, 0.15], [0.45, 0.15]], 8),
  keyVerts: [[-0.55, -0.85], [-0.55, 0.55], [-0.23, 0.25], [0.02, 0.88], [0.28, 0.76], [0.04, 0.15], [0.45, 0.15]],
});

// ---- Symbols & everyday (12) ----
add({
  id: 'diamond_gem', ru: 'Кристалл / самоцвет', en: 'Gem / crystal', category: 'symbols', kind: 'DiamondGem', closed: true,
  vertices: 5, segments: 5, aspect: 1.35, sym: 1,
  template: polygon([[-0.5, -0.55], [0.5, -0.55], [0.95, -0.02], [0, 0.85], [-0.95, -0.02]], 12),
  keyVerts: [[-0.5, -0.55], [0.5, -0.55], [0.95, -0.02], [0, 0.85], [-0.95, -0.02]],
});
add({
  id: 'crown', ru: 'Корона', en: 'Crown', category: 'symbols', kind: 'Crown', closed: true,
  vertices: 7, segments: 7, aspect: 1.15, sym: 1,
  template: polygon([[-0.75, 0.5], [-0.88, -0.42], [-0.42, -0.05], [0, -0.68], [0.42, -0.05], [0.88, -0.42], [0.75, 0.5]], 12),
  keyVerts: [[-0.75, 0.5], [-0.88, -0.42], [-0.42, -0.05], [0, -0.68], [0.42, -0.05], [0.88, -0.42], [0.75, 0.5]],
});
{
  const bell = join(
    cubic([-0.72, 0.72], [-0.46, 0.42], [-0.46, -0.15], [-0.28, -0.6], 16),
    arc(0, -0.6, 0.28, 0.28, Math.PI, TAU, 18),
    cubic([0.28, -0.6], [0.46, -0.15], [0.46, 0.42], [0.72, 0.72], 16),
    cubic([0.72, 0.72], [0.28, 1.0], [-0.28, 1.0], [-0.72, 0.72], 18),
  );
  add({
    id: 'bell', ru: 'Колокольчик', en: 'Bell', category: 'symbols', kind: 'Bell', closed: true,
    vertices: 4, segments: 4, aspect: 0.85, sym: 1, template: bell,
    keyVerts: [[0, -0.88], [0.4, -0.3], [0.72, 0.72], [0, 0.95], [-0.72, 0.72], [-0.4, -0.3]], priorScale: 0.85,
  });
}
{
  const right = cubic([0, -0.95], [0.66, -0.5], [0.72, 0.24], [0, 0.68], 22);
  const stemR = line([0, 0.68], [0.16, 0.98], 4);
  const stemL = line([0.16, 0.98], [-0.12, 0.92], 4);
  const stemBack = line([-0.12, 0.92], [0, 0.68], 4);
  const left = cubic([0, 0.68], [-0.65, 0.35], [-0.72, -0.45], [0, -0.95], 22);
  add({
    id: 'leaf', ru: 'Лист', en: 'Leaf', category: 'symbols', kind: 'Leaf', closed: true,
    vertices: 4, segments: 4, aspect: 0.74, sym: 0, template: join(right, stemR, stemL, stemBack, left),
    keyVerts: [[0, -0.95], [0.62, -0.1], [0.4, 0.55], [0, 0.68], [0.16, 0.98], [-0.5, 0.4], [-0.62, -0.2]],
  });
}
add({
  id: 'bone', ru: 'Кость', en: 'Bone', category: 'symbols', kind: 'Bone', closed: true,
  vertices: 18, segments: 18, aspect: 2.0, sym: 2,
  template: polygon([
    [-0.75, -0.5], [-0.42, -0.48], [-0.34, -0.2], [0.34, -0.2], [0.42, -0.48],
    [0.75, -0.5], [0.95, -0.25], [0.72, 0], [0.95, 0.25], [0.75, 0.5],
    [0.42, 0.48], [0.34, 0.2], [-0.34, 0.2], [-0.42, 0.48], [-0.75, 0.5],
    [-0.95, 0.25], [-0.72, 0], [-0.95, -0.25],
  ], 6),
  keyVerts: [[-0.95, -0.25], [-0.75, -0.5], [-0.34, -0.2], [0.34, -0.2], [0.75, -0.5], [0.95, -0.25], [0.72, 0], [0.95, 0.25], [0.75, 0.5], [0.34, 0.2], [-0.34, 0.2], [-0.75, 0.5], [-0.95, 0.25], [-0.72, 0]],
});
{
  const cap = arc(0, 0.05, 0.9, 0.72, Math.PI, TAU, 36);
  const mushroom = join(
    cap,
    line([0.9, 0.05], [0.35, 0.05], 8),
    line([0.35, 0.05], [0.28, 0.86], 8),
    line([0.28, 0.86], [-0.28, 0.86], 8),
    line([-0.28, 0.86], [-0.35, 0.05], 8),
    line([-0.35, 0.05], [-0.9, 0.05], 8),
  );
  add({
    id: 'mushroom', ru: 'Гриб', en: 'Mushroom', category: 'symbols', kind: 'Mushroom', closed: true,
    vertices: 4, segments: 4, aspect: 1.25, sym: 1, template: mushroom,
    keyVerts: [[-0.9, 0.05], [-0.75, -0.35], [0, -0.67], [0.75, -0.35], [0.9, 0.05], [0.35, 0.05], [0.28, 0.86], [-0.28, 0.86], [-0.35, 0.05]],
  });
}
{
  const flower = [];
  for (let i = 0; i < 96; i++) {
    const t = i / 96 * TAU;
    const r = 0.82 + 0.18 * Math.cos(6 * t);
    flower.push([r * Math.cos(t), r * Math.sin(t)]);
  }
  add({
    id: 'flower', ru: 'Цветок', en: 'Flower', category: 'symbols', kind: 'Flower', closed: true,
    vertices: 0, segments: 6, aspect: 1.0, sym: 6, template: flower,
    keyVerts: [[1, 0], [0.5, 0.5], [0, 0.44], [-0.5, 0.5], [-1, 0], [-0.5, -0.5], [0, -0.44], [0.5, -0.5]],
  });
}
{
  const gear = [];
  const teeth = 8;
  for (let i = 0; i < teeth; i++) {
    const a = i / teeth * TAU;
    gear.push([0.72 * Math.cos(a - 0.32), 0.72 * Math.sin(a - 0.32)]);
    gear.push([1.0 * Math.cos(a - 0.17), 1.0 * Math.sin(a - 0.17)]);
    gear.push([1.0 * Math.cos(a + 0.17), 1.0 * Math.sin(a + 0.17)]);
    gear.push([0.72 * Math.cos(a + 0.32), 0.72 * Math.sin(a + 0.32)]);
  }
  add({
    id: 'gear', ru: 'Шестерёнка', en: 'Gear', category: 'symbols', kind: 'Gear', closed: true,
    vertices: 32, segments: 32, aspect: 1.0, sym: 8, template: polygon(gear, 3),
    keyVerts: gear.filter((_, i) => i % 4 === 0 || i % 4 === 1).slice(0, 16),
  });
}
{
  const cx = -0.65, rb = 0.38;
  const att = Math.asin(0.1 / rb);
  const bowTop = arc(cx, 0, rb, rb, -Math.PI / 2, -att, 20);
  const bowBottom = arc(cx, 0, rb, rb, att, Math.PI * 1.5, 28);
  const key = join(
    bowTop,
    line([cx + rb * Math.cos(att), -0.1], [0.86, -0.1], 8),
    line([0.86, -0.1], [0.86, 0.1], 4),
    line([0.86, 0.1], [0.78, 0.1], 4),
    line([0.78, 0.1], [0.78, 0.34], 4),
    line([0.78, 0.34], [0.64, 0.34], 4),
    line([0.64, 0.34], [0.64, 0.1], 4),
    line([0.64, 0.1], [0.5, 0.1], 4),
    line([0.5, 0.1], [0.5, 0.28], 4),
    line([0.5, 0.28], [0.36, 0.28], 4),
    line([0.36, 0.28], [0.36, 0.1], 4),
    line([0.36, 0.1], [cx + rb * Math.cos(att), 0.1], 8),
    bowBottom,
  );
  add({
    id: 'key', ru: 'Ключ', en: 'Key', category: 'symbols', kind: 'Key', closed: true,
    vertices: 8, segments: 8, aspect: 1.9, sym: 0, template: key,
    keyVerts: [[-0.65, -0.38], [-0.27, 0], [-0.65, 0.38], [-1.03, 0], [0.86, -0.1], [0.86, 0.1], [0.78, 0.34], [0.36, 0.28]],
  });
}
{
  const outer = join(
    line([-0.62, 0.05], [-0.46, 0.05], 4),
    arc(0, 0.05, 0.46, 0.58, Math.PI, TAU, 28),
    line([0.46, 0.05], [0.62, 0.05], 4),
    line([0.62, 0.05], [0.62, 0.95], 8),
    line([0.62, 0.95], [-0.62, 0.95], 8),
    line([-0.62, 0.95], [-0.62, 0.05], 8),
  );
  const inner = join(
    arc(0, 0.05, 0.28, 0.38, 0, -Math.PI, 24),
    line([-0.28, 0.05], [0.28, 0.05], 6),
  );
  add({
    id: 'lock', ru: 'Замок', en: 'Padlock', category: 'symbols', kind: 'Lock', closed: true,
    vertices: 6, segments: 6, aspect: 0.82, sym: 1, template: [...outer, ...inner],
    keyVerts: [[-0.46, 0.05], [0, -0.53], [0.46, 0.05], [0.62, 0.5], [0, 0.95], [-0.62, 0.5]],
  });
}
{
  const r = 0.25;
  const bubble = join(
    arc(0.75, -0.5, r, r, -Math.PI / 2, 0, 6),
    line([1, -0.5], [1, 0.2], 8),
    arc(0.75, 0.2, r, r, 0, Math.PI / 2, 6),
    line([0.75, 0.45], [-0.15, 0.45], 8),
    line([-0.15, 0.45], [-0.45, 0.95], 5),
    line([-0.45, 0.95], [-0.52, 0.45], 5),
    line([-0.52, 0.45], [-0.75, 0.45], 4),
    arc(-0.75, 0.2, r, r, Math.PI / 2, Math.PI, 6),
    line([-1, 0.2], [-1, -0.5], 8),
    arc(-0.75, -0.5, r, r, Math.PI, Math.PI * 1.5, 6),
    line([-0.75, -0.75], [0.75, -0.75], 10),
  );
  add({
    id: 'speech_bubble', ru: 'Облачко сообщения', en: 'Speech bubble', category: 'symbols', kind: 'SpeechBubble', closed: true,
    vertices: 4, segments: 4, aspect: 1.45, sym: 0, template: bubble,
    keyVerts: [[-1, -0.75], [1, -0.75], [1, 0.45], [-0.15, 0.45], [-0.45, 0.95], [-0.52, 0.45], [-1, 0.45]],
  });
}
add({
  id: 'bookmark', ru: 'Закладка', en: 'Bookmark', category: 'symbols', kind: 'Bookmark', closed: true,
  vertices: 5, segments: 5, aspect: 0.52, sym: 1,
  template: polygon([[-0.45, -0.9], [0.45, -0.9], [0.45, 0.9], [0, 0.48], [-0.45, 0.9]], 12),
  keyVerts: [[-0.45, -0.9], [0.45, -0.9], [0.45, 0.9], [0, 0.48], [-0.45, 0.9]],
});

// ---- Curves & mathematical (8) ----
{
  const astroid = [];
  for (let i = 0; i < 96; i++) {
    const t = i / 96 * TAU;
    astroid.push([Math.cos(t) ** 3, Math.sin(t) ** 3]);
  }
  add({
    id: 'astroid', ru: 'Астроида', en: 'Astroid', category: 'math_exotic', kind: 'Astroid', closed: true,
    vertices: 4, segments: 4, aspect: 1.0, sym: 4, template: astroid,
    keyVerts: [[1, 0], [0, 1], [-1, 0], [0, -1], [0.35, 0.35], [-0.35, 0.35], [-0.35, -0.35], [0.35, -0.35]],
  });
}
{
  const deltoid = [];
  for (let i = 0; i < 96; i++) {
    const t = i / 96 * TAU;
    deltoid.push([
      (2 * Math.cos(t) + Math.cos(2 * t)) / 3,
      (2 * Math.sin(t) - Math.sin(2 * t)) / 3,
    ]);
  }
  add({
    id: 'deltoid', ru: 'Дельтоид (гипоциклоида)', en: 'Deltoid', category: 'math_exotic', kind: 'Deltoid', closed: true,
    vertices: 3, segments: 3, aspect: 1.0, sym: 3, template: deltoid,
    keyVerts: [[1, 0], [-0.5, 0.866], [-0.5, -0.866]],
  });
}
{
  const corners = [];
  let x = 0, y = 0, len = 0.28;
  const dirs = [[1, 0], [0, 1], [-1, 0], [0, -1]];
  corners.push([0, 0]);
  for (let i = 0; i < 12; i++) {
    const d = dirs[i % 4];
    x += d[0] * len;
    y += d[1] * len;
    corners.push([x, y]);
    if (i % 2 === 1) len *= 1.18;
    else len *= 1.28;
  }
  add({
    id: 'spiral_square', ru: 'Квадратная спираль', en: 'Square spiral', category: 'math_exotic', kind: 'SpiralSquare', closed: false,
    vertices: 0, segments: 12, aspect: 1.0, sym: 1,
    template: openPolyline(corners, 6),
    keyVerts: corners.slice(0, 12),
  });
}
{
  const pts = [];
  for (let i = 0; i <= 60; i++) {
    const x = -1 + 2 * i / 60;
    pts.push([x, 0.82 * x * x - 0.42]);
  }
  add({
    id: 'parabola', ru: 'Парабола', en: 'Parabola', category: 'math_exotic', kind: 'Parabola', closed: false,
    vertices: 0, segments: 1, aspect: 2.38, sym: 1, template: pts,
    keyVerts: [[-1, 0.4], [-0.5, -0.215], [0, -0.42], [0.5, -0.215], [1, 0.4]],
  });
}
{
  const corners = [
    [-1, 0.4], [-0.75, 0.4], [-0.75, -0.4], [-0.25, -0.4], [-0.25, 0.4],
    [0.25, 0.4], [0.25, -0.4], [0.75, -0.4], [0.75, 0.4], [1, 0.4],
  ];
  add({
    id: 'square_wave', ru: 'Прямоугольная волна', en: 'Square wave', category: 'math_exotic', kind: 'SquareWave', closed: false,
    vertices: 0, segments: 9, aspect: 2.5, sym: 0,
    template: openPolyline(corners, 7),
    keyVerts: corners,
  });
}
{
  const trefoil = [];
  for (let i = 0; i < 120; i++) {
    const t = i / 120 * TAU;
    trefoil.push([Math.sin(t) + 2 * Math.sin(2 * t), Math.cos(t) - 2 * Math.cos(2 * t)]);
  }
  add({
    id: 'trefoil', ru: 'Трилистник (узел)', en: 'Trefoil knot', category: 'math_exotic', kind: 'Trefoil', closed: true,
    vertices: 0, segments: 3, aspect: 1.25, sym: 0, template: trefoil,
    keyVerts: [[0, -1], [1.3, 0.5], [-1.3, 0.5], [0, 0]], selfIntersecting: true,
  });
}
{
  const peanut = [];
  const d = 0.52, R = 0.62;
  for (let i = 0; i < 96; i++) {
    const t = i / 96 * TAU;
    const ux = Math.cos(t), uy = Math.sin(t);
    let best = 0.2;
    for (const cx of [-d, d]) {
      const proj = cx * ux;
      const perp2 = cx * cx - proj * proj;
      const disc = R * R - perp2;
      if (disc > 0) best = Math.max(best, proj + Math.sqrt(disc));
    }
    peanut.push([ux * best, uy * best]);
  }
  add({
    id: 'peanut', ru: 'Арахис', en: 'Peanut', category: 'math_exotic', kind: 'Peanut', closed: true,
    vertices: 0, segments: 2, aspect: 1.85, sym: 2, template: peanut,
    keyVerts: [[-1.14, 0], [-0.5, -0.6], [0.5, -0.6], [1.14, 0], [0.5, 0.6], [-0.5, 0.6]],
  });
}
{
  const kidney = join(
    cubic([0.15, -0.85], [0.85, -0.8], [0.95, 0.45], [0.15, 0.85], 24),
    cubic([0.15, 0.85], [-0.45, 0.95], [-0.9, 0.45], [-0.85, -0.1], 24),
    cubic([-0.85, -0.1], [-0.82, -0.45], [-0.35, -0.28], [-0.3, -0.55], 16),
    cubic([-0.3, -0.55], [-0.25, -0.8], [-0.15, -0.85], [0.15, -0.85], 14),
  );
  add({
    id: 'kidney', ru: 'Боб (почка)', en: 'Bean / kidney', category: 'math_exotic', kind: 'Kidney', closed: true,
    vertices: 4, segments: 4, aspect: 1.1, sym: 0, template: kidney,
    keyVerts: [[0.15, -0.85], [0.85, -0.4], [0.75, 0.55], [0.15, 0.85], [-0.75, 0.5], [-0.85, -0.1], [-0.3, -0.55]],
  });
}

// ---- 3D projections (5) ----
add({
  id: 'triangular_prism', ru: 'Треугольная призма (проекция)', en: 'Triangular prism', category: 'math_exotic', kind: 'TriangularPrism', closed: false,
  vertices: 6, segments: 7, aspect: 1.0, sym: 0,
  template: openPolyline([
    [-0.7, 0.5], [0.25, 0.5], [-0.22, -0.2], [-0.7, 0.5],
    [-0.25, 0.0], [0.7, 0.0], [0.23, -0.7], [-0.25, 0.0],
  ], 10),
  keyVerts: [[-0.7, 0.5], [0.25, 0.5], [-0.22, -0.2], [-0.25, 0.0], [0.7, 0.0], [0.23, -0.7]],
});
{
  const outer = ellipse(0, 0, 1, 1, 60);
  const equator = ellipse(0, 0, 0.95, 0.34, 48);
  add({
    id: 'sphere_wireframe', ru: 'Сфера (каркас)', en: 'Sphere wireframe', category: 'math_exotic', kind: 'SphereWireframe', closed: true,
    vertices: 0, segments: 2, aspect: 1.0, sym: 0, template: [...outer, ...equator],
    keyVerts: [[1, 0], [0, 1], [-1, 0], [0, -1], [0.95, 0], [0, 0.34], [-0.95, 0], [0, -0.34]],
  });
}
{
  const top = ellipse(0, -0.58, 0.36, 0.16, 30);
  const right = line([0.36, -0.58], [0.76, 0.42], 10);
  const bottom = arc(0, 0.42, 0.76, 0.3, 0, Math.PI, 24);
  const left = line([-0.76, 0.42], [-0.36, -0.58], 10);
  add({
    id: 'frustum', ru: 'Усечённый конус', en: 'Frustum', category: 'math_exotic', kind: 'Frustum', closed: true,
    vertices: 4, segments: 4, aspect: 1.0, sym: 1, template: join(top, right, bottom, left),
    keyVerts: [[-0.36, -0.58], [0.36, -0.58], [0.76, 0.42], [0, 0.72], [-0.76, 0.42]],
  });
}
add({
  id: 'octahedron', ru: 'Октаэдр (проекция)', en: 'Octahedron', category: 'math_exotic', kind: 'Octahedron', closed: false,
  vertices: 4, segments: 5, aspect: 0.92, sym: 1,
  template: openPolyline([
    [-0.8, 0.0], [0, -0.85], [0.8, 0.0], [0, 0.85], [-0.8, 0.0], [0.8, 0.0],
  ], 12),
  keyVerts: [[-0.8, 0.0], [0, -0.85], [0.8, 0.0], [0, 0.85]],
});
add({
  id: 'cuboid', ru: 'Параллелепипед (проекция)', en: 'Cuboid', category: 'math_exotic', kind: 'Cuboid', closed: false,
  vertices: 8, segments: 7, aspect: 1.4, sym: 0,
  template: openPolyline([
    [-0.9, 0.05], [0.45, 0.05], [0.45, 0.8], [-0.9, 0.8], [-0.9, 0.05],
    [-0.45, -0.55], [0.9, -0.55], [0.9, 0.2], [-0.45, 0.2], [0.45, 0.05],
  ], 9),
  keyVerts: [[-0.9, 0.05], [0.45, 0.05], [0.45, 0.8], [-0.9, 0.8], [-0.45, -0.55], [0.9, -0.55], [0.9, 0.2], [-0.45, 0.2]],
});

// ---------------------------------------------------------------------------
// Derived metadata: tolerances, confusion pairs, feature weights, thresholds
// ---------------------------------------------------------------------------

const categoryComplexity = {
  basic: 0.0,
  polygons: 0.02,
  stars_arrows: 0.03,
  symbols: 0.05,
  math_exotic: 0.06,
};

const confusionMap = {
  line: [['segment', 0.35], ['ray', 0.05]],
  segment: [['line', 0.35]],
  ray: [['arrow_straight', 0.25]],
  circle: [['ellipse', 0.25], ['ring', 0.2], ['superellipse', 0.15], ['dodecagon', 0.05]],
  ellipse: [['circle', 0.25], ['oval_ellipse', 0.1]],
  equilateral_triangle: [['isosceles_triangle', 0.2], ['reuleaux_triangle', 0.1]],
  isosceles_triangle: [['equilateral_triangle', 0.2], ['right_triangle', 0.08]],
  right_triangle: [['isosceles_triangle', 0.08], ['right_trapezoid', 0.05]],
  square: [['rectangle', 0.25], ['rhombus', 0.15], ['superellipse', 0.2], ['rounded_rectangle', 0.2], ['dodecagon', 0.05]],
  rectangle: [['square', 0.25], ['parallelogram', 0.15], ['rounded_rectangle', 0.2], ['trapezoid', 0.08]],
  rounded_rectangle: [['rectangle', 0.2], ['square', 0.2], ['superellipse', 0.2]],
  superellipse: [['square', 0.2], ['rounded_rectangle', 0.2], ['circle', 0.15]],
  rhombus: [['square', 0.15], ['kite', 0.15], ['parallelogram', 0.1]],
  parallelogram: [['rectangle', 0.15], ['rhombus', 0.1], ['trapezoid', 0.1]],
  trapezoid: [['isosceles_trapezoid', 0.25], ['right_trapezoid', 0.2], ['parallelogram', 0.1]],
  isosceles_trapezoid: [['trapezoid', 0.25], ['right_trapezoid', 0.2], ['rectangle', 0.08]],
  right_trapezoid: [['trapezoid', 0.2], ['isosceles_trapezoid', 0.2], ['right_triangle', 0.06]],
  regular_pentagon: [['irregular_pentagon', 0.2], ['pentagram', 0.1], ['reuleaux_polygon', 0.08]],
  irregular_pentagon: [['regular_pentagon', 0.2], ['kite', 0.05]],
  hexagon: [['star6', 0.15], ['hexagram', 0.12], ['octagon', 0.06]],
  heptagon: [['octagon', 0.06], ['nonagon', 0.06]],
  octagon: [['circle', 0.08], ['decagon', 0.1], ['nonagon', 0.08]],
  nonagon: [['octagon', 0.08], ['decagon', 0.1], ['circle', 0.06]],
  decagon: [['nonagon', 0.1], ['octagon', 0.1], ['dodecagon', 0.1], ['circle', 0.08]],
  dodecagon: [['circle', 0.12], ['decagon', 0.1], ['superellipse', 0.08]],
  kite: [['rhombus', 0.15], ['arrow_block', 0.05]],
  star4: [['cross_x', 0.15], ['star8', 0.1]],
  star5: [['pentagram', 0.2], ['star6', 0.1]],
  star6: [['hexagram', 0.2], ['star5', 0.1], ['hexagon', 0.1]],
  star8: [['star4', 0.1], ['octagon', 0.08]],
  arrow_straight: [['ray', 0.25], ['arrow_block', 0.12], ['arrow_double', 0.12]],
  arrow_curved: [['arrow_straight', 0.1], ['sine_segment', 0.05]],
  arrow_double: [['arrow_straight', 0.12], ['arrow_block', 0.12]],
  arrow_block: [['arrow_straight', 0.12], ['arrow_double', 0.12], ['pentagon', 0.05]],
  chevron: [['ray', 0.06], ['isosceles_triangle', 0.06]],
  flag: [['pennant', 0.1], ['triangle_flag', 0.1]],
  heart: [['drop', 0.12], ['kite', 0.08]],
  crescent: [['drop', 0.08], ['circle', 0.05]],
  drop: [['heart', 0.12], ['crescent', 0.08]],
  cloud: [['heart', 0.05]],
  spiral: [['ring', 0.05]],
  cross_plus: [['cross_x', 0.2]],
  cross_x: [['cross_plus', 0.2], ['star4', 0.15]],
  lightning: [['spiral', 0.03]],
  ring: [['torus', 0.2], ['circle', 0.2], ['spiral', 0.05]],
  bracket_square: [['curly_bracket', 0.08]],
  bracket_curly: [['bracket_square', 0.08]],
  reuleaux_triangle: [['equilateral_triangle', 0.1], ['circle', 0.08]],
  reuleaux_polygon: [['regular_pentagon', 0.08], ['circle', 0.06]],
  lemniscate: [['lissajous', 0.15], ['cardioid', 0.06]],
  cardioid: [['heart', 0.12], ['drop', 0.08]],
  arbelos: [['cloud', 0.06]],
  pentagram: [['star5', 0.2], ['hexagram', 0.08]],
  hexagram: [['star6', 0.2], ['pentagram', 0.08]],
  truncated_triangle: [['hexagon', 0.1], ['regular_pentagon', 0.08]],
  cube: [['pyramid', 0.1], ['cylinder', 0.08]],
  cylinder: [['torus', 0.1], ['cone', 0.08], ['cube', 0.08]],
  cone: [['cylinder', 0.08], ['pyramid', 0.08]],
  pyramid: [['cone', 0.08], ['kite', 0.06]],
  torus: [['ring', 0.2], ['cylinder', 0.1]],
  sine_segment: [['chevron', 0.06], ['spiral', 0.04]],
  lissajous: [['lemniscate', 0.15], ['star6', 0.05]],
  // Expansion pack (50 shapes)
  capsule: [['rounded_rectangle', 0.2], ['ellipse', 0.1], ['semicircle', 0.08]],
  semicircle: [['arch', 0.18], ['lens', 0.12], ['capsule', 0.1]],
  quarter_circle: [['semicircle', 0.12], ['arch', 0.1], ['drop', 0.08]],
  lens: [['leaf', 0.18], ['ellipse', 0.12], ['peanut', 0.06]],
  arch: [['semicircle', 0.18], ['rounded_rectangle', 0.12], ['drop', 0.08]],
  hendecagon: [['decagon', 0.1], ['dodecagon', 0.1], ['circle', 0.06]],
  l_shape: [['flag', 0.08], ['t_shape', 0.05]],
  t_shape: [['u_shape', 0.06], ['h_shape', 0.06], ['l_shape', 0.05]],
  u_shape: [['h_shape', 0.06], ['t_shape', 0.06], ['arch', 0.06]],
  h_shape: [['u_shape', 0.06], ['t_shape', 0.06]],
  house: [['pentagon', 0.1], ['shield', 0.1], ['diamond_gem', 0.06]],
  shield: [['house', 0.1], ['drop', 0.08], ['bell', 0.06]],
  bowtie: [['peanut', 0.12], ['hourglass', 0.08], ['star4', 0.05]],
  ticket: [['rounded_rectangle', 0.12], ['capsule', 0.08]],
  chamfered_rectangle: [['octagon', 0.14], ['rounded_rectangle', 0.1], ['rectangle', 0.08]],
  star3: [['reuleaux_triangle', 0.08], ['star5', 0.06]],
  star7: [['star8', 0.08], ['star6', 0.06], ['star9', 0.06]],
  star9: [['star10', 0.08], ['star8', 0.08], ['star7', 0.06]],
  star10: [['star9', 0.08], ['star12', 0.08]],
  star12: [['star10', 0.08], ['dodecagon', 0.06]],
  arrow_bent: [['arrow_straight', 0.12], ['chevron', 0.08], ['flag', 0.05]],
  arrow_uturn: [['arrow_curved', 0.12], ['arrow_bent', 0.08], ['spiral', 0.05]],
  arrow_double_block: [['arrow_block', 0.16], ['arrow_double', 0.12]],
  pennant: [['flag', 0.16], ['triangle_flag', 0.1], ['bookmark', 0.06]],
  cursor_pointer: [['arrow_block', 0.08], ['flag', 0.05]],
  diamond_gem: [['diamond', 0.12], ['house', 0.08], ['star4', 0.06]],
  crown: [['t_shape', 0.05], ['gear', 0.05]],
  bell: [['mushroom', 0.12], ['drop', 0.08], ['shield', 0.06]],
  leaf: [['lens', 0.18], ['drop', 0.12], ['heart', 0.06]],
  bone: [['peanut', 0.1], ['bowtie', 0.08]],
  mushroom: [['bell', 0.12], ['arch', 0.06]],
  flower: [['gear', 0.16], ['star8', 0.1], ['cloud', 0.08]],
  gear: [['flower', 0.16], ['star8', 0.08]],
  key: [['lightning', 0.05], ['arrow_bent', 0.05]],
  lock: [['house', 0.05], ['bookmark', 0.05]],
  speech_bubble: [['rounded_rectangle', 0.12], ['capsule', 0.08]],
  bookmark: [['flag', 0.08], ['pennant', 0.08], ['shield', 0.06]],
  astroid: [['superellipse', 0.12], ['star4', 0.1], ['deltoid', 0.1]],
  deltoid: [['reuleaux_triangle', 0.12], ['astroid', 0.1], ['heart', 0.06]],
  spiral_square: [['lightning', 0.1], ['spiral', 0.1]],
  parabola: [['semicircle', 0.08], ['arch', 0.08], ['sine_segment', 0.06]],
  square_wave: [['sine_segment', 0.12], ['lightning', 0.08]],
  trefoil: [['lissajous', 0.16], ['lemniscate', 0.12], ['peanut', 0.06]],
  peanut: [['bowtie', 0.12], ['lemniscate', 0.1], ['kidney', 0.08]],
  kidney: [['crescent', 0.1], ['drop', 0.08], ['peanut', 0.08]],
  triangular_prism: [['cube', 0.12], ['pyramid', 0.1], ['cuboid', 0.08]],
  sphere_wireframe: [['circle', 0.12], ['ring', 0.1], ['torus', 0.1]],
  frustum: [['cylinder', 0.14], ['cone', 0.1]],
  octahedron: [['diamond', 0.12], ['pyramid', 0.1], ['cuboid', 0.06]],
  cuboid: [['cube', 0.16], ['triangular_prism', 0.08]],
};

function tolerancesFor(shape) {
  const c = categoryComplexity[shape.category] || 0.03;
  const aliasPenalty = shape.aliasOf ? 0.08 : 0;
  return {
    light: {
      min_confidence: round(0.92 - c * 0.3 + aliasPenalty - (shape.priorScale ? 0.02 : 0), 3),
      max_noise: 0.035,
      angle_tolerance_deg: 6,
      closure_tolerance: 0.07,
      aspect_tolerance: 0.08,
      rotation_allowed_deg: 180,
      allow_self_intersection: false,
    },
    medium: {
      min_confidence: round(0.64 - c * 0.4 - (shape.priorScale ? 0.02 : 0), 3),
      max_noise: 0.075,
      angle_tolerance_deg: 13,
      closure_tolerance: 0.18,
      aspect_tolerance: 0.18,
      rotation_allowed_deg: 180,
      allow_self_intersection: true,
    },
    ultra: {
      min_confidence: round(0.38 - c * 0.4 - (shape.priorScale ? 0.03 : 0), 3),
      max_noise: 0.16,
      angle_tolerance_deg: 28,
      closure_tolerance: 0.32,
      aspect_tolerance: 0.35,
      rotation_allowed_deg: 180,
      allow_self_intersection: true,
    },
  };
}

function weightsFor(shape, algo) {
  const curved = ['symbols', 'math_exotic'].includes(shape.category) || ['Circle', 'Ellipse'].includes(shape.kind);
  const base = {
    geometric: { contour: 0.62, radial: 0.08, turning: 0.16, symmetry: 0.04, topology: 0.07, edge: 0.03 },
    vector_invariant: { contour: 0.36, radial: 0.2, turning: 0.2, symmetry: 0.1, topology: 0.04, edge: 0.1 },
    multi_candidate: { contour: 0.4, radial: 0.18, turning: 0.17, symmetry: 0.07, topology: 0.05, edge: 0.08, prior: 0.05 },
  }[algo];
  const w = { ...base };
  if (curved) {
    w.contour += 0.04;
    w.edge *= 0.5;
    w.radial += 0.03;
  }
  if (algo === 'geometric') {
    w.edge = shape.vertices >= 3 ? 0.08 : 0.02;
    w.contour = 0.62 - (w.edge - 0.03);
  }
  const sum = Object.values(w).reduce((a, b) => a + b, 0);
  for (const k of Object.keys(w)) w[k] = round(w[k] / sum, 4);
  return w;
}

const categoryStats = {};
for (const s of shapes) {
  const outline = s.outline;
  const closed = s.closed;
  const verts = s.keyVerts || (s.closed ? regular(3, 1) : [[-1, 0], [1, 0]]);
  const intersections = selfIntersections(outline, closed);
  const topo = closed ? (intersections > 0 || s.selfIntersecting ? 'self_intersecting_closed' : 'simple_closed') : 'open';
  const euler = closed ? (topo === 'self_intersecting_closed' ? -intersections : 0) : -1;
  const bboxW = Math.max(...outline.map((p) => p[0])) - Math.min(...outline.map((p) => p[0]));
  const bboxH = Math.max(...outline.map((p) => p[1])) - Math.min(...outline.map((p) => p[1]));

  const userEntry = {
    id: s.id,
    index: shapes.indexOf(s) + 1,
    name: { ru: s.ru, en: s.en },
    category: s.category,
    kind: s.kind,
    closed,
    alias_of: s.aliasOf || null,
    vertices: s.vertices,
    segments: s.segments,
    proportions: {
      aspect_ratio: round(bboxW / Math.max(bboxH, 1e-6), 3),
      normalized_bbox: [round(bboxW, 3), round(bboxH, 3)],
      symmetry_order: s.sym,
      corner_radius: s.cornerRadius || 0,
    },
    tolerances: tolerancesFor(s),
    match_priority: s.priorScale || 1.0,
    template: {
      closed,
      outline: outline.map(([x, y]) => [round(x, 3), round(y, 3)]),
      key_vertices: verts.map(([x, y]) => [round(x, 3), round(y, 3)]),
    },
    notes: s.notes || '',
  };

  const proEntry = {
    id: s.id,
    index: shapes.indexOf(s) + 1,
    name: { ru: s.ru, en: s.en },
    category: s.category,
    kind: s.kind,
    closed,
    topology: {
      type: topo,
      euler_characteristic: euler,
      self_intersections: intersections,
      holes: ['ring', 'torus'].includes(s.id) ? 1 : 0,
    },
    descriptors: {
      fourier_magnitudes: dftMagnitudes(resample(outline, closed ? 64 : 48, closed), 12),
      radial_profile: radialProfile(resample(outline, closed ? 64 : 48, closed), 24),
      turning_histogram: turningHistogram(resample(outline, closed ? 64 : 48, closed), closed, 12),
      curvature: curvatureStats(resample(outline, closed ? 64 : 48, closed), closed),
      edge_length_ratios: edgeRatios(verts),
      symmetry: {
        rotational_order: s.id === 'circle'
          ? 0
          : s.sym > 0
            ? s.sym
            : inferRotationalOrder(resample(outline, closed ? 64 : 48, closed), closed),
        reflection_axes: s.sym >= 2 ? s.sym : (['heart', 'drop', 'kite', 'isosceles_triangle', 'isosceles_trapezoid', 'crescent'].includes(s.id) ? 1 : 0),
        is_axis_aligned_canonical: true,
      },
      keypoints: keypoints(outline, closed, 8),
      bbox_aspect: round(bboxW / Math.max(bboxH, 1e-6), 3),
    },
    feature_weights: {
      geometric: weightsFor(s, 'geometric'),
      vector_invariant: weightsFor(s, 'vector_invariant'),
      multi_candidate: weightsFor(s, 'multi_candidate'),
    },
    confusion_pairs: (confusionMap[s.id] || [])
      .filter(([other]) => shapes.some((x) => x.id === other))
      .map(([other, penalty]) => ({ id: other, penalty })),
    multi_candidate: {
      prior: round((s.priorScale || 1.0), 3),
      allow_partial_match: true,
      allow_composite: ['cross_plus', 'cross_x', 'cube', 'cylinder', 'pyramid', 'torus', 'arbelos', 'ring', 'lock', 'sphere_wireframe', 'trefoil'].includes(s.id),
      history_window: 8,
      history_bonus: 0.04,
      ambiguity_delta: { light: 0.035, medium: 0.06, ultra: 0.09 },
    },
    outline: outline.map(([x, y]) => [round(x, 3), round(y, 3)]),
  };

  s.userEntry = userEntry;
  s.proEntry = proEntry;
  categoryStats[s.category] = (categoryStats[s.category] || 0) + 1;
}

const now = '2026-12-28T00:00:00Z';

const baseUser = {
  schema: 'luma.shape_base/v1',
  id: 'base_user_geometry',
  title: { ru: 'Пользовательская / Геометрическая', en: 'User / Geometric' },
  description: {
    ru: 'Понятная и быстрая база: ID, названия RU/EN, категория, вершины/сегменты, пропорции, шаблон контура и простые правила допусков под light / medium / ultra. Удобна для ручного редактирования и лёгких редакторов.',
    en: 'Human-readable, fast base: IDs, RU/EN names, category, vertices/segments, proportions, contour template and simple tolerance rules for light / medium / ultra. Easy to edit by hand.',
  },
  generated_at: now,
  shape_count: shapes.length,
  categories: {
    basic: { ru: 'Базовые', en: 'Basic' },
    polygons: { ru: 'Многоугольники', en: 'Polygons' },
    stars_arrows: { ru: 'Звёзды, стрелки и указатели', en: 'Stars, arrows & pointers' },
    symbols: { ru: 'Символы и бытовые формы', en: 'Symbols & everyday' },
    math_exotic: { ru: 'Редкие и математические фигуры', en: 'Rare & mathematical' },
  },
  defaults: { power: 'medium', algo: 'vector_invariant' },
  tolerance_matrix: {
    light: { contingency: 'high match only', min_confidence: 0.96, max_noise: 0.035, angle_deg: 6, closure: 0.07 },
    medium: { contingency: 'balanced', min_confidence: 0.62, max_noise: 0.075, angle_deg: 13, closure: 0.18 },
    ultra: { contingency: 'aggressive', min_confidence: 0.36, max_noise: 0.16, angle_deg: 28, closure: 0.32 },
  },
  shapes: shapes.map((s) => s.userEntry),
};

const basePro = {
  schema: 'luma.shape_base/v1',
  id: 'base_pro_invariant',
  title: { ru: 'Инженерная / Инвариантная', en: 'Engineering / Invariant' },
  description: {
    ru: 'Глубокая база для точного распознавания: нормализованные дескрипторы (Фурье, радиальный профиль, гистограмма поворотов, кривизна, ключевые точки, симметрии, эйлерова характеристика), веса признаков под каждый algo, штрафы confusion pairs и метаданные multi_candidate.',
    en: 'Deep recognition base: normalised descriptors (Fourier, radial profile, turning histogram, curvature, keypoints, symmetries, Euler characteristic), feature weights per algo, confusion penalties and multi_candidate metadata.',
  },
  generated_at: now,
  shape_count: shapes.length,
  categories: baseUser.categories,
  thresholds: {
    light: { min_confidence: 0.90, ambiguity_delta: 0.035, rms_sigma: 0.085, rotation_search: false, allow_partial: false },
    medium: { min_confidence: 0.62, ambiguity_delta: 0.06, rms_sigma: 0.125, rotation_search: true, allow_partial: true },
    ultra: { min_confidence: 0.36, ambiguity_delta: 0.09, rms_sigma: 0.19, rotation_search: true, allow_partial: true, return_top_k: 5 },
  },
  shapes: shapes.map((s) => s.proEntry),
};

const outDir = path.join(__dirname, '..', 'shape_bases');
fs.mkdirSync(outDir, { recursive: true });
fs.writeFileSync(path.join(outDir, 'base_user_geometry.json'), JSON.stringify(baseUser, null, 2) + '\n', 'utf8');
fs.writeFileSync(path.join(outDir, 'base_pro_invariant.json'), JSON.stringify(basePro, null, 2) + '\n', 'utf8');
console.log(`Generated ${shapes.length} shapes -> shape_bases/base_user_geometry.json`);
console.log(`Generated ${shapes.length} shapes -> shape_bases/base_pro_invariant.json`);
console.log('Categories:', categoryStats);
