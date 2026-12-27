#!/usr/bin/env node
// Standalone backdrop checker: verifies that the background feature works
// (transparent / dim / paper / custom, the 0–100 % opacity slider, pure white
// and full transparency, cache safety and settings persistence).
//
// Run:  node scripts/check-backdrop.cjs
// It executes the dedicated Rust integration test file src-tauri/tests/backdrop.rs.
const { spawnSync } = require('node:child_process');
const path = require('node:path');

const root = path.join(__dirname, '..');
const args = ['test', '--manifest-path', path.join(root, 'src-tauri', 'Cargo.toml'), '--test', 'backdrop', '--offline'];

console.log('== Luma Overlay: backdrop check ==');
console.log('Running: cargo ' + args.join(' '));
const res = spawnSync('cargo', args, { stdio: 'inherit', cwd: root, env: process.env });

if (res.error) {
  console.error('Could not start cargo:', res.error.message);
  process.exit(1);
}
if (res.status === 0) {
  console.log('\nRESULT: PASS - the background feature works (all backdrop checks passed).');
} else {
  console.error('\nRESULT: FAIL - the background feature has problems (see the test output above).');
}
process.exit(res.status ?? 1);
