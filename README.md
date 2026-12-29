<div align="center">

# Luma Overlay

**Hold one key. Draw on anything.**

A native Windows drawing overlay written in Rust. Press a hotkey, annotate any app with ink, shapes, text, spotlight and laser, then hide the layer and get straight back to what you were doing — no account, no cloud canvas, no browser tab in the way.

[**Русский**](README.ru.md) · [Design notes](DESIGN.md) · [Architecture](docs/ARCHITECTURE.md) · [Testing](docs/TESTING.md) · [Changelog](docs/CHANGELOG.md) · [Roadmap](ROADMAP.md)

![Platform: Windows 10/11 x64](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square)
![Rust 1.100.1](https://img.shields.io/badge/Rust-1.100.1%20pinned-f74c00?style=flat-square&logo=rust&logoColor=white)
![UI: Tauri 2 / WebView2](https://img.shields.io/badge/UI-Tauri%202%20%2F%20WebView2-24C8DB?style=flat-square)
![License: MIT](https://img.shields.io/badge/license-MIT-2ea44f?style=flat-square)
![Tests: 509 passing](https://img.shields.io/badge/tests-509%20passing-2ea44f?style=flat-square)

<img src="docs/screenshots/overview-light.png" alt="Luma Overlay settings window — Draft Light theme" width="920">

</div>

## What is Luma Overlay?

Luma Overlay puts a transparent sheet of ink over every window on your desktop. Hold a key, draw on whatever is behind it, release — the sheet vanishes and the app underneath never loses a beat.

It was born from a very practical annoyance: trying to explain something on screen during a call, a lesson, a design review or a debugging session, when the options are a screenshot editor, a shared whiteboard in another tab, or waving the mouse cursor around. Luma is the thing you want in that moment.

- **You are explaining something** — circle the button, arrow the diff, highlight the number that looks wrong.
- **You are teaching or presenting** — turn any app into a live whiteboard; dim or paper the background when you need contrast.
- **You are reviewing with someone** — draw, type, move things around, then hide it all without switching windows.
- **You care where your data lives** — drawings stay on your machine. Luma makes no network requests and collects no telemetry.

The overlay itself is pure native Win32 and Rust. The settings window is a lightweight Tauri 2 / WebView2 shell that only renders state and sends commands.

## What's new in 1.2.2

- **Images as objects** — insert PNG/JPEG/BMP files or paste a bitmap straight from the clipboard (Overview or Command Palette). Images move, resize with handles, rotate, reorder, copy/paste and undo like any other object; payloads are embedded in `.luma` sessions (capped at 4096 px / 16 MP / 24 MB per canvas) and decoded through a bounded cache.
- **History jump** — `Overview → History…` lists every step of the active canvas (undo + redo) and jumps to any state in one call.
- **Export v2** — lossless BMP, PNG print resolution (`pHYs`: Off/72/96/150/300/600 DPI), file name templates (`{date}`, `{time}`, `{datetime}`, `{format}`, `{width}`, `{height}`, `{scale}`), `YEAR/YEAR-MM-DD` date subfolders, a bottom-right watermark with `{date}`/`{time}`/`{datetime}` tokens, and clipboard copies of screenshots.
- **Tool presets 1–9** — stored in settings, applied with one click or the global `Ctrl+1 … Ctrl+9` shortcuts while the overlay is visible; presets saved by older builds are migrated automatically.
- **Layering & alignment** — step-by-step Bring forward / Send backward on top of the 6 align modes and horizontal/vertical distribute.
- **Settings profiles, page reset and a printable shortcut cheat sheet**; a “What’s new” dialog appears once after an update (`Advanced → What's new` reopens it).
- **Faster export** — compile-time LUT for premultiplied → straight RGBA (12.1 ms → 2.2 ms at 1080p) and a faster BGRA conversion for screenshots, covered by the new `export.unpremultiply 1080p` benchmark.
- **Localization** — 13 languages with 968 keys each and 92 Command Palette commands.

## A closer look

| Overview — light | Overview — dark |
|---|---|
| ![Overview light](docs/screenshots/overview-light.png) | ![Overview dark](docs/screenshots/overview-dark.png) |

| Drawing | Export |
|---|---|
| ![Drawing](docs/screenshots/drawing-light.png) | ![Export](docs/screenshots/export-light.png) |

| Interface in Armenian (`hy`) | Hotkeys |
|---|---|
| ![Armenian overview](docs/screenshots/overview-hy.png) | ![Hotkeys](docs/screenshots/hotkeys-light.png) |

## What's inside

### A drawing layer that gets out of the way

- **Hold or Toggle** activation — a global shortcut shows the layer, releasing (or pressing again) hides it. A lost key-up is recovered by an adaptive watchdog.
- **Display modes** — fullscreen across all monitors, primary monitor, a specific monitor, **Above app** (follows a target window and steps aside when it minimises or closes), or a **Floating panel** with its own canvas.
- **Backdrop** — Transparent, Dim, Paper or Custom colour with exact 0–100 % opacity.
- **Five mouse modes** — Draw, Selective (clicks on empty space fall through to the app below), Click-through, Interactive and Locked. The toolbar stays clickable.
- **Caps Lock as a shortcut** — Intercept (Windows state untouched) or Pass through.

### Tools for explaining, not just drawing

- Pen, Pencil, speed-sensitive Brush, Highlighter, Marker, Eraser, Laser pointer and Spotlight.
- Line, Arrow, Double arrow, Rectangle, Rounded rectangle, Circle, Ellipse, Triangle, Polygon, Freeform.
- Multi-line Text with font/size/bold/alignment, Sticky notes, Numbered markers, Ruler & measure, GDI Colour picker and Screenshot region.
- **Graphics tablets (Windows Ink / `WM_POINTER`)** — per-point pressure and tilt, eraser tip, barrel-button pan, palm rejection.
- **Smart Shape Recognition & Auto-Correction** — draw freehand with the mouse, pen or finger, then hold still at the last point for ~600 ms (500–700 ms feel, configurable). All 112 shapes are also available as ready-made shapes in the **Insert shape** gallery. The stroke smoothly morphs into a clean shape from a **112-shape catalogue** (lines, arrows, polygons 3–12 sides, stars 4/5/6/8, heart, crescent, drop, cloud, spiral, ring, brackets, lightning, Reuleaux shapes, lemniscate, cardioid, superellipse, arbelos, pentagram/hexagram, cube/cylinder/cone/pyramid/torus projections, sine segment, Lissajous figure), preserving position, size and orientation. Two selectable shape bases (`shape_bases/base_user_geometry.json` and `shape_bases/base_pro_invariant.json`), three power modes (`light` / `medium` / `ultra`) and three algorithms (`geometric` / `vector_invariant` / `multi_candidate`) are switchable at runtime in **Drawing → Stroke feel**. The pipeline uses Savitzky-Golay tremor filtering, corner-preserving resampling, RDP corner fits, rotation/scale-invariant complex Procrustes template alignment, Fourier/radial/turning descriptors, confusion penalties and stroke history; a compact popover resolves ambiguous candidates, signature-like scribbles are protected from false recognition, and one Undo restores the raw contour. Releasing immediately keeps the freehand stroke; resuming movement during a pause continues freehand drawing; everything works at any zoom, on both canvases and with normal Undo/Redo.
- Select / move / resize / rotate, marquee selection, copy & paste between canvases, duplicate, undo/redo with a memory budget, zoom 50–400 % and panning. **Align & distribute** repositions two or more selected objects (left/centre/right/top/middle/bottom; horizontal/vertical distribution) in one undoable step.
- **Quick actions flyout** — font size slider (8–300 px) and 24 one-click actions: bold, alignment, pressure, auto-shapes, snap to grid, smoothing, ordering, clipboard, zoom, toolbar orientation, backdrop cycle, save session and copy drawing to clipboard.
- **Export** — PNG with transparency (with optional print resolution metadata: 72/96/150/300/600 DPI), JPEG (quality 40–100) or lossless BMP, whole desktop / selected region / panel content, 0.25×–4× scale, live preview, atomic writes and “Reveal in Explorer”. File names follow an editable template (`{date}`, `{time}`, `{datetime}`, `{format}`, `{width}`, `{height}`, `{scale}`) with optional `YEAR/YEAR-MM-DD` date subfolders.
- **Copy region to clipboard** — pick any rectangle on screen and copy its pixels (without the annotation layer) straight to the Windows clipboard.
- **Settings profile & page reset** — export every preference to a portable JSON profile, import it on another PC, or reset a single settings page to defaults without touching the others.
- **Sessions `.luma`** — save both canvases, list and load sessions (undoable), autosave for crash recovery.
- **Text-to-Shape DSL** — turn lines like `rect 40,40 200x120 fill` or `arrow 0,0 300,200` into editable shapes in one undo step.

### A settings window that feels crafted

The interface is built around a **Draft Light** idea: mineral paper, porcelain cards, deep-pine workbench and a single highlighter-lime registration mark. Fonts are self-hosted **Unbounded** and **Golos Text** (SIL OFL 1.1).

- Light, dark, system and fully custom themes with WCAG-checked accent contrast.
- 11 pages: Overview, General, Language, Overlay, Drawing, Mouse & Touchpad, Hotkeys, Appearance, Performance, Export and Advanced.
- **13 languages** — English, Հայերեն, Русский, Deutsch, Français, Español, Italiano, Português, Polski, Türkçe, 简体中文, 日本語, 한국어 — with 968 keys per locale and instant switching.
- **Command Palette** (`Ctrl+K`): 92 commands with fuzzy search and history.
- **Printable shortcut cheat sheet** — every assigned shortcut grouped by action, with a print layout.
- Four-step first-run wizard (language, activation key, autostart, cheat sheet), live diagnostics, 7-point self-check and tray controls.

### Native where it matters

- **Three live performance profiles** — Energy saver (30 fps animation cap, lightest laser/effects, trimmed caches, faster idle memory release), Balanced (target FPS with adaptive quality) and Maximum performance (display refresh rate up to 300 fps, full effects, denser laser trail); switching and persistence need no restart.
- **Win32 layered windows** — `UpdateLayeredWindowIndirect` with dirty rectangles; WebView2 is used only for the settings window and is released when closed to tray.
- **Layered `SceneCache`** — a long-lived base layer plus objects layer, revision-based invalidation, LRU caches bounded by bytes, incremental live-stroke building.
- **AVX2 / SSE2 pixel paths** with a scalar fallback for swizzle and backdrop fill, tested for equivalence.
- **Event-driven overlay loop** on `MsgWaitForMultipleObjectsEx` with absolute deadlines instead of timer churn; pause-free idle behaviour.
- **Memory-aware** — trims warm buffers under memory pressure and after 10 minutes idle; prewarms pixmaps, DIBs and hot text layouts on demand.
- **Local-first** — settings are written atomically with rotating backups; no network calls and no telemetry.

## Quick start

### Prebuilt binaries

Signed installers and portable builds (`Luma-Overlay-1.2.2-Setup-x64.exe`, `Luma-Overlay-1.2.2.exe`, `INSTALL.exe`, `UPDATE.exe`, `UNINSTALL.exe`, offline `.lpk` and `latest.json`) are produced by the release workflow with Authenticode and Ed25519 signing. Check the [Releases page](https://github.com/karoyanvladimir4-gif/luma-overlay/releases); if there is no binary release yet, build from source below.

The release pipeline is intentionally **fail-closed**: it needs repository secrets `WINDOWS_CERTIFICATE_BASE64`, `WINDOWS_CERTIFICATE_PASSWORD`, `LUMA_UPDATE_PUBLIC_KEY_HEX` and `LUMA_UPDATE_SIGNING_KEY`. Unsigned builds are never published from it.

### Build from source

Requirements: Windows 10/11 x64, Rust **1.100.1** (pinned in `rust-toolchain.toml`; MSRV 1.77), MSVC Build Tools + Windows SDK, WebView2 Runtime, and Node.js 24+ for JS tests, E2E and the pinned Tauri CLI.

```powershell
git clone https://github.com/karoyanvladimir4-gif/luma-overlay.git
cd luma-overlay

# Portable app and NSIS installer (pinned CLI)
npx --yes @tauri-apps/cli@2.13.1 build --ci
# -> target\release\luma-overlay.exe
# -> target\release\bundle\nsis\Luma Overlay_1.2.2_x64-setup.exe

# Native setup / update / uninstall tools in dist\ (static CRT)
powershell -ExecutionPolicy Bypass -File scripts\build-distribution.ps1 -SkipAppBuild

# Full local quality gate: fmt, check, clippy, tests, JS tests, cargo-deny, build
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

`dist/` and `reports/` are generated outputs and are never committed. `setup-tools/payload/` holds compile-time inputs for `include_bytes!` and is regenerated on every `build-distribution.ps1` run.

### First run

1. Start `luma-overlay.exe` (or the installed shortcut). The setup wizard asks for language, Hold/Toggle activation, a shortcut and autostart.
2. Press `F1` to show the overlay, draw, press `F1` again or `Esc` to hide it.
3. Open the settings window from the tray icon whenever you want to tune tools, appearance or export.

The portable build keeps `settings.json`, `logs\` and `sessions\` next to the executable (`--portable`). In the installed build they live in `%APPDATA%\Luma\Luma Overlay` and `%LOCALAPPDATA%\Luma\Luma Overlay`.

## Default keyboard shortcuts

Every binding can be changed in **Hotkeys**. “Global” actions work at any time; the rest work while the overlay is active. While you are typing text, active shortcuts pause.

| Action | Keys | Scope |
|---|---|---|
| Hold to draw / Toggle drawing | `F1` | Global |
| Toggle click-through | `F3` | Active overlay |
| Cycle mouse mode (Draw → Selective → Click-through → Interactive → Locked) | `F4` | Active overlay |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` | Active overlay |
| Select all / Copy / Paste / Duplicate / Delete | `Ctrl+A` / `Ctrl+C` / `Ctrl+V` / `Ctrl+D` / `Delete` | Active overlay |
| Quick export / Copy drawing to clipboard | `Ctrl+E` / `Ctrl+Shift+C` | Active overlay |
| Save session | `Ctrl+S` | Global |
| Zoom in / out, thicker / thinner stroke | `Ctrl+=` / `Ctrl+-` / `Ctrl+Shift+=` / `Ctrl+Shift+-` | Active overlay |
| Tools: Select, Pen, Brush, Highlighter, Eraser, Line, Arrow, Rectangle, Ellipse, Text, Sticky note | `V`, `P`, `B`, `H`, `E`, `L`, `A`, `R`, `O`, `T`, `N` | Active overlay |
| Command Palette | `Ctrl+K` | Settings window |
| Hide overlay / leave Locked mode | `Esc` | Active overlay or region selection |
| Close wizard / palette / dialog | `Esc` | Settings window |

`F1` is deliberately bound to both Hold and Toggle: only one of them is active in the current mode. While editing text, the first `Esc` finishes the edit and the second hides the overlay. During region selection, `Esc` cancels the selection.

## Command line

```
luma-overlay.exe [options]
  --autostart     Silent start in the tray (used by the Windows Run entry)
  --minimized     Start hidden in the tray
  --no-ui         Start without the main window; tray and hotkeys only
  --selfcheck     Run read-only checks, write the report and exit (0/1/2/3)
  --portable      Keep settings, logs and sessions next to the executable
  --wizard        Show the first-run setup wizard again
  --version       Print the version
  --help          Print help
```

The setup tools also support silent and sandboxed modes:

```
INSTALL.exe   --silent [--dir <folder>] [--no-autostart] [--no-desktop] [--no-launch] [--result out.json]
UPDATE.exe    --silent [--check] [--source embedded|<file.lpk|file.json>|http(s)://…] [--launch] [--result out.json]
UNINSTALL.exe --silent [--no-backup] [--dir <folder>] [--result out.json]
```

Exit codes: `0` success, `1` operation failed, `2` invalid arguments. All three tools accept `--sandbox <folder>` and `--verbose` in development/test-hook builds.

## Where your data lives

| What | Installed build | Portable build (`--portable`) |
|---|---|---|
| Settings | `%APPDATA%\Luma\Luma Overlay\config\settings.json` | `<exe folder>\settings.json` |
| Corrupt-settings backup | `…\config\settings.corrupt-<timestamp>.json` | `<exe folder>\settings.corrupt-<timestamp>.json` |
| Sessions and autosave | `…\config\sessions\*.luma` | `<exe folder>\sessions\*.luma` |
| Logs (daily rotation) | `%LOCALAPPDATA%\Luma\Luma Overlay\data\logs\luma.log.YYYY-MM-DD` | `<exe folder>\logs\luma.log.YYYY-MM-DD` |
| Self-check / diagnostics report | `…\data\logs\selfcheck-report.txt`, `diagnostics-report.txt` | `<exe folder>\logs\…` |
| Panic log | `…\data\logs\panic.log` | `<exe folder>\logs\panic.log` |
| Default export folder | `%USERPROFILE%\Pictures\Luma Overlay` | same |
| Autostart entry (optional) | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LumaOverlay` | same |

Settings changes are written atomically (`write_atomic`: unique temp file, `sync_all`, `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` with retries) and rotated across three backups. Luma Overlay makes **no network requests** and collects **no telemetry**.

## Engineering notes

Luma is a small product with a deliberately serious engineering backbone:

- **509 Rust tests passing** (424 unit + 6 backdrop + 4 contracts + 56 flows + 1 golden + 7 property + 1 short soak + 10 tablet; one long soak is `ignored` by default), plus **24 + 24 setup-tools tests**, **52 Node UI tests**, and an i18n audit over 968 keys × 13 locales.
- **Golden-image, property/fuzz, soak and fault tests**, plus a real-WebView2 E2E smoke and a GDI/USER handle leak check.
- **Performance gate:** `benchmarks/baseline.json` + `scripts/bench-check.cjs` fail CI on a median regression above 20 %. On the reference machine a dirty swizzle is ≈ 16.7 µs vs 810.9 µs full-frame, and a cached frame with 240 objects is ≈ 112.8 µs vs 11.45 ms for a full scene render.
- **CI** runs formatting, `clippy -D warnings`, Rust tests, benchmark gate, soak, JS tests, i18n audit, `cargo-deny`, `cargo-audit`, Tauri build, setup-tools E2E/GUI tests, portable `--selfcheck`, SBOM and artifact checks.
- **Design and docs** — [DESIGN.md](DESIGN.md) describes the Draft Light system; deep-dive docs live in [`docs/`](docs) (currently in Russian, English translations are welcome).

## Honest limitations

I would rather be clear about what Luma does not do than pretend it does everything:

- **Not implemented yet:** Magnifier, layers, Drawing Presets, session recording/video, custom brushes/textures, Floating Panel presets, Presentation Mode, drawing templates, profiles, auto-update, smart snapping, 3–4 finger touchpad gestures and IME composition for text.
- **Smart Shape Recognition** recognises single-stroke shapes from the 112-shape catalogue; multi-stroke drawings, arbitrary freehand curves, handwriting, signatures and check marks stay freehand by design (the `multi_candidate` mode can flag partial look-alikes, and a signature-density heuristic protects text-like scribbles). Heavy `ultra` recognition of very distorted sketches is best-effort and may offer two or three alternatives in the ambiguity popover.
- **Code signing:** release artifacts require certificate and update-signing secrets in CI; the pipeline fails closed without them. Local builds are unsigned, so SmartScreen may warn until a certificate is configured.
- **Partial optimisation:** a full-frame swizzle can still run on large dirty regions (the tiny-skia pixmap is kept); the objects layer is rebuilt as a whole when dynamic content changes; multi-monitor rendering is not parallelised yet; history uses lazy snapshots without per-object COW.
- **Hardware to verify before a public binary release:** Windows 10 VM, a CPU without AVX2, 4 GB RAM, HDD, integrated graphics, 120–240 Hz displays, mixed-DPI multi-monitor, hot-plug, RDP, sleep/resume and a physical graphics tablet. See [docs/HARDWARE_MATRIX.md](docs/HARDWARE_MATRIX.md).
- **Windows boundaries:** protected content (UAC secure desktop, DRM, exclusive fullscreen) cannot be overlaid; input over elevated windows may be blocked by UIPI.
- **Selective mode** relies on the layer's alpha channel, so Dim/Paper backdrop and grid are disabled there; opaque-filled objects capture their whole area.
- **Localization:** 10 of the 13 languages were translated with automated checks for key parity, placeholders and HTML tags; a native-speaker polish pass is still welcome.
- Drawings that were not saved to a `.luma` session or exported do not survive closing the app (crash autosave covers recent changes while objects exist).

## Contributing

Luma Overlay is a personal project that grew into something I genuinely use. If it saves you a minute in a meeting, a lesson or a code review, **a star** helps someone else find it — and tells me it is worth keeping polished.

Bug reports, ideas and pull requests are welcome. Especially valuable: native-speaker translation fixes, hardware reports from the matrix above, and focused issues with a reproduction. The deep-dive docs are in Russian today; translating them or adding an English page is a great first contribution.

## License

[MIT](LICENSE) © 2026 Luma.

Bundled fonts Unbounded and Golos Text are licensed under the SIL Open Font License 1.1 (`ui/fonts/OFL-*.txt`). Full third-party license texts are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [licenses/MPL-2.0.txt](licenses/MPL-2.0.txt).
