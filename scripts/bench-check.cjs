#!/usr/bin/env node
'use strict';
/**
 * Benchmark regression gate for benches/core_bench.rs.
 *
 * Usage:
 *   cargo bench --manifest-path src-tauri/Cargo.toml --bench core_bench --locked > bench.log
 *   node scripts/bench-check.cjs bench.log [--baseline benchmarks/baseline.json] [--tolerance 0.20]
 *   node scripts/bench-check.cjs bench.log --update   # refresh baseline after an intentional improvement
 *
 * The benchmark prints `BENCH_JSON {...}` lines when BENCH_JSON=1; non-JSON
 * cargo output is ignored. A benchmark fails the gate when its median exceeds
 * the baseline by more than the allowed percentage or its optional max_us
 * ceiling. Missing benchmarks in the log are reported as failures so a renamed
 * benchmark cannot silently bypass the gate.
 */
const fs = require('fs');
const path = require('path');

const args = process.argv.slice(2);
const flags = new Set(args.filter((a) => a.startsWith('--')));
const positional = args.filter((a) => !a.startsWith('--'));
const option = (name, fallback) => {
  const i = args.indexOf(name);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
};
const root = path.resolve(__dirname, '..');
const input = positional[0] ? path.resolve(positional[0]) : null;
const baselinePath = path.resolve(root, option('--baseline', 'benchmarks/baseline.json'));
const tolerance = Number(option('--tolerance', '0.20'));
if (!Number.isFinite(tolerance) || tolerance < 0) {
  console.error('bench-check: invalid --tolerance');
  process.exit(2);
}
if (!input || !fs.existsSync(input)) {
  console.error('bench-check: pass a benchmark log file (see header comment)');
  process.exit(2);
}

const results = new Map();
for (const line of fs.readFileSync(input, 'utf8').split(/\r?\n/)) {
  const idx = line.indexOf('BENCH_JSON ');
  if (idx < 0) continue;
  try {
    const row = JSON.parse(line.slice(idx + 'BENCH_JSON '.length));
    if (row && typeof row.name === 'string' && Number.isFinite(row.median_us)) {
      results.set(row.name, row);
    }
  } catch (e) {
    console.warn('bench-check: ignoring malformed BENCH_JSON line:', e.message);
  }
}
if (results.size === 0) {
  console.error('bench-check: no BENCH_JSON results found. Run with BENCH_JSON=1 (cargo bench inherits the env).');
  process.exit(2);
}

if (flags.has('--update')) {
  const baseline = {};
  for (const [name, row] of results) {
    baseline[name] = { median_us: Number(row.median_us.toFixed(1)) };
  }
  fs.mkdirSync(path.dirname(baselinePath), { recursive: true });
  fs.writeFileSync(baselinePath, JSON.stringify(baseline, null, 2) + '\n', 'utf8');
  console.log(`bench-check: wrote ${baseline.size || results.size} baselines to ${path.relative(root, baselinePath)}`);
  process.exit(0);
}

let baseline = {};
if (fs.existsSync(baselinePath)) {
  baseline = JSON.parse(fs.readFileSync(baselinePath, 'utf8'));
} else {
  console.error(`bench-check: baseline missing at ${baselinePath}`);
  process.exit(2);
}
let failed = 0;
for (const [name, base] of Object.entries(baseline)) {
  const row = results.get(name);
  if (!row) {
    console.error(`FAIL  ${name}: benchmark result missing from log`);
    failed++;
    continue;
  }
  const median = Number(row.median_us);
  const limit = Number(base.median_us) * (1 + tolerance);
  const absolute = Number.isFinite(base.max_us) ? base.max_us : Infinity;
  const ok = median <= limit && median <= absolute;
  const pct = base.median_us > 0 ? ((median / base.median_us - 1) * 100).toFixed(1) : '0.0';
  const line = `${ok ? 'PASS' : 'FAIL'}  ${name}: median=${median.toFixed(1)}µs baseline=${base.median_us.toFixed(1)}µs (${pct >= 0 ? '+' : ''}${pct}%, limit +${(tolerance * 100).toFixed(0)}%${Number.isFinite(absolute) ? `, abs ${absolute}µs` : ''})`;
  if (ok) console.log(line); else console.error(line);
  if (!ok) failed++;
}
const extra = [...results.keys()].filter((n) => !(n in baseline));
if (extra.length) console.log(`bench-check: ${extra.length} new/unbaselined benchmark(s): ${extra.join(', ')}`);
console.log(`bench-check: ${Object.keys(baseline).length - failed}/${Object.keys(baseline).length} within thresholds (tolerance ${(tolerance * 100).toFixed(0)}%)`);
process.exit(failed ? 1 : 0);
