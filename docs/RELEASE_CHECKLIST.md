# Release checklist

Run before tagging/publishing a release. Commands assume the repository root
on Windows x64. CI runs the automated subset (`.github/workflows/ci.yml`).

## 1. Automated gates

- [ ] `cargo fmt --manifest-path src-tauri/Cargo.toml --check`
- [ ] `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets --locked -- -D warnings`
- [ ] `cargo test --manifest-path src-tauri/Cargo.toml --all-targets --locked`
      (includes `tests/golden.rs`, `tests/property.rs`, `tests/soak.rs` short soak)
- [ ] `cargo test --manifest-path src-tauri/Cargo.toml --test soak --release -- --ignored --nocapture`
      (long soak, release candidates only)
- [ ] `cargo fmt -p luma-setup-tools --check` and `cargo test -p luma-setup-tools --locked`
- [ ] `node --check ui/app.js`, `node --test "ui/tests/*.test.cjs"`
- [ ] `node scripts/audit-i18n.cjs` (key parity across 13 locales, literal strings)
- [ ] `cargo deny --manifest-path src-tauri/Cargo.toml check`, `cargo audit --file Cargo.lock`
- [ ] `node scripts/generate-third-party-notices.cjs` (fonts + crate notices)
- [ ] `BENCH_JSON=1 cargo bench --manifest-path src-tauri/Cargo.toml --bench core_bench --locked > bench.log`
      then `node scripts/bench-check.cjs bench.log --baseline benchmarks/baseline.json --tolerance 0.20`
      (fails on >20 % median regression; refresh baseline only for an intentional improvement with `--update`)
- [ ] `node scripts/e2e-smoke.cjs <release-exe>` (real WebView2: 11 pages, palette, wizard,
      export, sessions, hotkeys, i18n, CSP console check, soak)
- [ ] `node scripts/measure-handles.cjs <release-exe>` (GDI/USER handles and RSS after close-to-tray)

## 2. Visual / UI evidence

- [ ] Settings window: light, dark, custom theme; 13 locales; 100 % and 125 % DPI;
      effective widths 1280, 1000, 900, 480 px — no horizontal overflow.
- [ ] Automated UI audit: `node scripts/audit-ui.cjs <release-exe>` — 0 findings;
      all 11 pages, 13 languages, hotkeys, export, sessions, palette, narrow 480 px.
      Screenshots and `audit-evidence.json` are written to ignored `reports/audit-ui/`.
- [ ] Golden images (`src-tauri/tests/golden/*.png`) either unchanged or re-blessed
      with a written justification (`BLESS_GOLDEN=1`).

## 3. Performance / resources

- [ ] Staged frame profile (`PerfSnapshot`: fingerprint/raster/copy/overlay/swizzle/present,
      dirty_pixels, skipped_frames) checked on 1080p and 4K: preview frames stay partial
      (dirty box far smaller than full frame), no full-frame swizzle on cache hits.
- [ ] Working set in tray ≤ ~40 MB; after 10 min idle / memory pressure warm full-screen
      buffers are released; reactivation still < 100 ms on the reference machine.
- [ ] `scripts/measure-handles.cjs`: no GDI/USER handle growth beyond thresholds.
- [ ] Idle CPU: hotkey listener at ~1 Hz health tick, overlay thread blocked on
      `MsgWaitForMultipleObjectsEx` with no timer deadlines.

## 4. Installer / update / supply chain

- [ ] `npx --yes @tauri-apps/cli@2.13.1 build --ci` produces the portable exe + NSIS installer.
- [ ] `node scripts/test-setup-tools.cjs` (26 silent scenarios: install/repair/update/rollback/
      uninstall/sandbox/Unicode/busy files/signature failure).
- [ ] `pwsh -File scripts/test-setup-gui.ps1` (4 GUI scenarios incl. cancellation/closing).
- [ ] Portable smoke in a unique temp dir: `luma-overlay.exe --version`, `--selfcheck`.
- [ ] Update feed manifest is signed with the release Ed25519 key and carries a valid
      `not_after_unix_ms` expiry (expired/tampered manifests are rejected).
- [ ] SBOM (`node scripts/generate-sbom.cjs --dist dist`) and `dist/SHA256SUMS.txt` regenerated.
- [ ] Code signing (Authenticode) applied to exe/installers when certificate is available.

## 5. Hardware matrix

- [ ] Sign off `docs/HARDWARE_MATRIX.md` manual items for this release (Windows 10 VM,
      old CPU without AVX2, 4 GB RAM, HDD, integrated GPU, 60/120/144/240 Hz, multi-monitor,
      tablet, sleep/resume, RDP).

## 6. Repository hygiene

- [ ] No build/temp artifacts in repo (`target/` ignored; project tree < 5 GB).
- [ ] User settings/config untouched by test runs (tests use isolated temp dirs / --portable).
- [ ] `docs/CHANGELOG.md` updated with the release notes.
