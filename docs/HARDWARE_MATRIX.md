# Hardware / OS verification matrix

This matrix is the supported and measured environment checklist for Luma
Overlay 1.2.1. Items marked **measured** were exercised on the build machine
(Windows 11, 1920×1080, mixed 125 % DPI); items marked **automated** have
deterministic unit/integration coverage; items marked **manual** require real
hardware or a clean VM and must be signed off before a public release.

| Area | Target | Coverage | Status / evidence |
|---|---|---|---|
| OS | Windows 10 1809+ x64 | DPI/API fallbacks, CI | manual VM sign-off required |
| OS | Windows 11 x64 23H2+ | measured + E2E smoke | measured on build host (22631) |
| CPU | x86_64 baseline (SSE2 only, no AVX2) | AVX2 runtime dispatch, SSE2 fallback | automated (`swizzle_handles_simd_block_tails_and_veil`, scalar reference, SIMD equivalence) |
| CPU | AVX2-capable | runtime `is_x86_feature_detected!("avx2")` | automated equivalence vs scalar; measured on build host |
| RAM | 4 GB | cache byte budgets, memory-pressure trimming, idle warm release | automated policy + `memory` tests; manual low-RAM VM sign-off |
| Storage | HDD / low free space | atomic tmp+fsync+MoveFileExW write-through; bounded caches | automated storage fault tests; manual HDD sign-off |
| GPU | integrated graphics | layered windows + tiny-skia CPU raster | manual sign-off |
| Refresh | 60 / 120 / 144 / 240 Hz; 300 FPS cap | deadline-driven `MsgWaitForMultipleObjectsEx` pacing | automated scheduler/deadline tests + E2E perf snapshot; manual high-refresh sign-off |
| Displays | mixed DPI, negative coords, hot-plug, RDP | monitor enumeration + DPI transform helpers | automated monitor tests; manual multi-monitor/RDP sign-off |
| Target tracking | Above-app follow, minimize, close | `SetWinEventHook` + slow fallback poll | automated pure helpers + E2E boot; manual drag/minimize sign-off |
| Tablets | pen pressure, tilt, eraser tip, palm rejection | WM_POINTER + engine pressure/tilt | automated tablet/flow tests; physical tablet manual sign-off |
| Diagnostics/stress | repeated activation, idle release, memory pressure | runtime cache/idle/memory unit tests + E2E soak | automated |
| Sleep / resume / display change | power broadcast, WM_DISPLAYCHANGE | `WM_POWERBROADCAST`, DPICHANGED handling | automated pure helpers; manual suspend/resume sign-off |
| Installer / update | fresh install, repair, upgrade, rollback, uninstall, Unicode paths, busy files | setup-tools sandbox suite (26 silent + 4 GUI scenarios) | automated (`scripts/test-setup-tools.cjs`, `scripts/test-setup-gui.ps1`) |
| Supply chain | pinned toolchain/deps, `cargo deny`, `cargo audit`, SBOM, signed update manifest (Ed25519 + optional expiry) | CI + tests | automated; code signing certificate still external |

## Release-blocking manual checks (per release)

1. Draw with pen/brush/highlighter/eraser/shapes/text/sticky/marker/laser/
   spotlight/ruler on 1080p and 4K, 60 Hz and ≥144 Hz, at 100 % and 150 % DPI.
2. Hold/Toggle activation latency and 300 FPS option on the oldest supported
   test laptop; verify no idle CPU wake beyond ~1 Hz health checks.
3. Multi-monitor with mixed DPI and negative virtual-screen coordinates; plug/unplug
   a monitor while hidden and while active; RDP connect/disconnect.
4. Above-app tracking: move/resize/minimize/restore/close target window.
5. Physical tablet: pressure curve, tilt, eraser tip, palm rejection.
6. Install/repair/update/rollback/uninstall over a previous version, including a
   profile path containing non-ASCII characters and a locked executable.
7. Measure working set (tray, active overlay, settings window), GDI/USER handles
   with `scripts/measure-handles.cjs`, and confirm the project tree stays < 5 GB.
