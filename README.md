<div align="center">

# Luma Overlay

**Hold one key. Draw on anything.**

A native Windows desktop drawing overlay written in Rust. Press a hotkey, annotate any app with ink, shapes, text, images, spotlight and laser, then hide the layer and get straight back to what you were doing — no account, no cloud canvas, no browser tab in the way.

[**Русский**](README.ru.md) · [Design notes](DESIGN.md) · [Architecture](docs/ARCHITECTURE.md) · [Testing](docs/TESTING.md) · [Changelog](docs/CHANGELOG.md) · [Roadmap](ROADMAP.md)

![Platform: Windows 10/11 x64](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square)
![Rust 1.100.1](https://img.shields.io/badge/Rust-1.100.1%20pinned-f74c00?style=flat-square&logo=rust&logoColor=white)
![UI: Tauri 2 / WebView2](https://img.shields.io/badge/UI-Tauri%202%20%2F%20WebView2-24C8DB?style=flat-square)
![License: MIT](https://img.shields.io/badge/license-MIT-2ea44f?style=flat-square)
![Tests: 515 passing](https://img.shields.io/badge/tests-515%20passing-2ea44f?style=flat-square)
![Version: 1.2.3](https://img.shields.io/badge/version-1.2.3-blue?style=flat-square)

<img src="docs/screenshots/overview-light.png" alt="Luma Overlay settings window — Draft Light theme" width="920">

</div>

## What is Luma Overlay?

Luma Overlay puts a transparent sheet of ink over every window on your desktop. Hold a key, draw on whatever is behind it, release — the sheet vanishes and the app underneath never loses a beat.

It was born from a very practical annoyance: trying to explain something on screen during a call, a lesson, a design review or a debugging session, when the options are a screenshot editor, a shared whiteboard in another tab, or waving the mouse cursor around. Luma is the thing you want in that moment.

- **You are explaining something** — circle the button, arrow the diff, highlight the number that looks wrong.
- **You are teaching or presenting** — turn any app into a live whiteboard; dim or paper the background when you need contrast.
- **You are reviewing with someone** — draw, type, insert images, move things around, then hide it all without switching windows.
- **You care where your data lives** — drawings stay on your machine. Luma makes no network requests and collects no telemetry.

The overlay itself is pure native Win32 and Rust. The settings window is a lightweight Tauri 2 / WebView2 shell that only renders state and sends commands.

## What's new in 1.2.3

- **Freeform 2.0 — universal freeform shapes.** Draw a freeform shape either by clicking corners (close by clicking the first corner or double-clicking; right-click cancels) or by simply holding and dragging to sketch a smooth closed outline in one stroke. Drag-sketched outlines are simplified with Ramer–Douglas–Peucker so they stay light and editable.
- **Drafts survive tool changes.** Switching to another tool, deactivating the overlay or interrupting a drawing now commits a valid freeform draft (3+ corners) as a normal shape instead of discarding it.
- **Live corner editing.** With the Select tool, a selected freeform shape shows round corner handles: drag any corner to reshape it (other corners stay fixed, even on rotated shapes), double-click an edge to add a corner, Alt+click a corner to remove it, and Undo/Redo covers every edit. Corner and resize handles no longer fight each other.
- **Clearer drawing feedback.** The freeform rubber-band preview follows the cursor live, previews the fill, shows every placed corner, highlights the first corner when it can close the shape, and turns the cursor into a hand over the close target. The “What's new” dialog now highlights the feature in all 13 languages.
- **Laser pointer fixed.** The trail now fades smoothly frame by frame (previously the animation timer re-armed without repainting, leaving the trail frozen until the next input), the final cleanup frame erases expired points, and switching to another tool clears the trail immediately.

Previous release **1.2.2** added image objects, history jump, export v2 (BMP, PNG DPI, watermark, templates), tool presets 1–9, z-order steps, alignment/distribution, settings profiles and the “What's new” dialog — see [docs/CHANGELOG.md](docs/CHANGELOG.md).

## Complete feature overview

### 1. Overlay, activation and display

- **Hold or Toggle activation** — a global shortcut shows the layer; releasing (Hold) or pressing again (Toggle) hides it. A lost key-up is recovered by an adaptive watchdog, with auto-repeat filtering and a separate turn-off key.
- **Caps Lock as a shortcut** — Intercept (Windows Caps Lock state untouched) or Pass through.
- **Display modes** — Fullscreen across all monitors, primary monitor, a specific monitor, **Above app** (follows a target window and steps aside when it minimises or closes), or a **Floating panel** with its own canvas.
- **Floating panel** — movable and resizable window with pin/unpin, hide, opacity, header chrome and its own independent drawing surface and view (zoom/pan).
- **Backdrop** — Transparent, Dim, Paper or Custom colour with exact 0–100 % opacity.
- **Grid** — optional snap-to-grid / grid overlay with configurable size.
- **Zoom and pan** — configurable zoom range (1 %–100×, default 1 %–32×), Ctrl + wheel zoom, wheel pan or size adjust mode, middle-button pan, view reset.
- **Five mouse modes**:
  - **Draw** — the overlay captures the pointer everywhere so you can draw freely.
  - **Selective** — only existing annotations and toolbar capture input; clicks on empty pixels reach the app underneath.
  - **Click-through** — all pointer input passes through to apps below; drawings stay visible.
  - **Interactive** — captures clicks but only selects and transforms existing objects (no new strokes).
  - **Locked** — blocks pointer input without changing anything; leave with the mode hotkey or Esc.
- **Unconditional Esc exit** — cancels region selection or hides the active overlay immediately from any mode.

### 2. Drawing tools

| Tool | What it does |
|---|---|
| **Pen** | Smooth round ink with configurable smoothing and optional pen pressure. |
| **Pencil** | Textured graphite grain with deterministic noise and taper. |
| **Brush** | Speed-sensitive width; wider when slow, thinner when fast. |
| **Highlighter** | Soft translucent flat marker tip. |
| **Marker** | Opaque flat square-tip marker. |
| **Eraser** | Circle/area eraser with configurable radius; removes whole objects and is undoable. |
| **Line, Arrow, Double arrow** | Straight lines and arrows with Shift angle snapping and Alt from-centre drawing. |
| **Rectangle, Rounded rectangle** | Rectangle / rounded rectangle with adjustable corner radius. |
| **Circle, Ellipse** | Circle from centre or drag ellipse. |
| **Triangle, Polygon** | Triangle and regular polygon with 3–12 sides. |
| **Freeform shape** | Click corners or drag-sketch a smooth closed outline; edit individual corners after creation. |
| **Text** | Multi-line text with font family, size 8–300 px, bold, alignment, non-uniform stretch resize and in-place editing. |
| **Sticky note** | Coloured note that auto-grows while typing; edit by clicking with Text or Sticky note tool. |
| **Numbered marker** | Auto-incrementing numbered circles (1, 2, 3 …) with reset/undo-safe numbering. |
| **Laser pointer** | Fading animated trail that follows the cursor; expires automatically. |
| **Spotlight** | Rectangular or elliptical clear hole over a dimmed backdrop; multiple spotlights share one dim pass and keep every hole open. |
| **Ruler & measure** | On-screen ruler with measurement readout, draggable and zoom-aware. |
| **Colour picker** | GDI screen colour picker returns the picked colour and returns to the previous tool. |
| **Screenshot region** | Rectangular screen capture saved as PNG, optionally copied to the clipboard, then returns to the previous tool. |

- **Shape styling** — colour, width (0.5–240 px), opacity (5–100 %), smoothing (0–100 %), tip shape (Auto/Round/Flat), fill toggle with fill colour, corner radius, polygon side count, text font/size/bold/alignment, 20 recent colours.
- **Freeform shape in detail**:
  - **Click mode** — each click places a corner; hover previews the closing edge; click the highlighted first corner or double-click to finish; right-click cancels; Backspace removes the last placed corner and Enter finishes when driven through the engine keyboard command API.
  - **Drag mode** — press and drag to sketch a smooth closed outline; release commits it immediately. The live outline is simplified to at most 96 corners so corner editing stays comfortable.
  - **Draft safety** — switching tools, changing mode, deactivating the overlay or interruption commits a valid draft instead of losing it.
  - **Corner editing (Select tool)** — round corner handles; drag to reshape, double-click an edge to insert a corner, Alt+click a corner to delete it (minimum three corners), Undo/Redo supported; rotation is baked in on edit so other corners never jump.

### 3. Shapes, ready-made gallery and smart recognition

- **112 shapes** are available both through **Smart Shape Recognition** (draw freehand, hold still, morph) and the **Insert shape** gallery (click to place and transform). The full catalogue:

<details>
<summary>All 112 shapes</summary>

Line, Arrow, Double arrow, Rectangle, Rounded rectangle, Circle, Ellipse, Triangle, Polygon, Freeform shape, Right triangle, Diamond, Parallelogram, Trapezoid, Pentagon, Hexagon, Octagon, Star, Heart, Cross, Segment, Ray, Isosceles trapezoid, Right trapezoid, Irregular pentagon, Heptagon, Nonagon, Decagon, Dodecagon, Kite, 4-point star, 6-point star, 8-point star, Curved arrow, Block arrow, Chevron, Flag, Crescent, Drop, Cloud, Spiral, X cross, Lightning bolt, Ring, Square bracket, Curly bracket, Reuleaux triangle, Reuleaux polygon, Lemniscate, Cardioid, Superellipse, Arbelos, Pentagram, Hexagram, Truncated triangle, Cube, Cylinder, Cone, Pyramid, Torus, Sine segment, Lissajous figure, Capsule, Semicircle, Quarter circle, Lens, Arch, Hendecagon, L-shape, T-shape, U-shape, H-shape, House, Shield, Bowtie, Ticket, Chamfered rectangle, 3-point star, 7-point star, 9-point star, 10-point star, 12-point star, Bent arrow, U-turn arrow, Double block arrow, Pennant, Pointer cursor, Gem / crystal, Crown, Bell, Leaf, Bone, Mushroom, Flower, Gear, Key, Padlock, Speech bubble, Bookmark, Astroid, Deltoid, Square spiral, Parabola, Square wave, Trefoil knot, Peanut, Bean / kidney, Triangular prism, Sphere wireframe, Frustum, Octahedron, Cuboid.

</details>

- **Smart Shape Recognition & Auto-Correction (Apple Notes-like)** — draw freehand with mouse, pen or finger, hold still at the last point for ~600 ms (configurable 500–700 ms feel). The stroke smoothly morphs into a clean shape, preserving position, size and orientation.
- **Recognition pipeline** — Savitzky–Golay tremor filtering, corner-preserving resampling, RDP corner fits, rotation/scale-invariant complex Procrustes template alignment, Fourier/radial/turning descriptors, confusion penalties and stroke history.
- **Ambiguity popover** — compact candidate pills resolve look-alikes; clicking a candidate replaces the shape in place.
- **Tunable recognition** — two shape bases (`shape_bases/base_user_geometry.json`, `shape_bases/base_pro_invariant.json`), three power modes (`light`, `medium`, `ultra`) and three algorithms (`geometric`, `vector_invariant`, `multi_candidate`) in **Drawing → Stroke feel**.
- **Protection & undo** — signature-like scribbles are protected from false recognition; quick release keeps the original freehand stroke; moving during a pause continues freehand; one Undo restores the raw freehand contour and a second removes it.

### 4. Selection, editing and arrangement

- **Select, move, resize, rotate** — click or marquee select; 8 resize handles and a rotate handle (Shift constrains rotation to 15° steps; Shift constrains movement to an axis).
- **Freeform corner editing** — drag, add (double-click edge) and remove (Alt+click) corners as described above.
- **Multi-selection** — Shift-click toggle, marquee selection, group move/resize/rotate.
- **Clipboard** — copy/paste within and between the desktop canvas and floating panel, duplicate with cascade offset.
- **Layering** — Bring forward / Send backward steps that preserve relative order in multi-selections.
- **Align & distribute** — left/centre/right/top/middle/bottom alignment plus horizontal and vertical distribution for two or more objects in one undoable step.
- **History** — Undo/Redo with configurable step limit (5–2000, default 200) and memory budget (8–1024 MB, default 64 MB); **Overview → History** lists every step of the active canvas and jumps to any state in one move.
- **Tool presets 1–9** — store tool, colour, size, opacity and smoothing in settings; apply with one click on the Drawing page or global `Ctrl+1 … Ctrl+9` while the overlay is active.
- **Text and sticky editing** — grapheme-aware caret movement, selection, copy/paste, multiline Enter, Tab commit, Esc/outside-click commit; live font-size changes; sticky auto-growth.
- **Eraser** — removes objects under the sweep in one undoable gesture.

### 5. Settings window — 11 pages

| Page | Main controls |
|---|---|
| **Overview** | Status summary, quick tools (Image from file, Paste image, History, Shapes from text, What's new), selection quick actions, About/diagnostics summary. |
| **General** | Interface language, start with Windows, start minimised, launch options, setup wizard, reset all settings. |
| **Language** | 13 interface languages, instant switching, Windows language detection, fallback to English. |
| **Overlay** | Activation mode (Hold/Toggle) and key, display mode (Fullscreen / Above app / Floating panel), monitor selection, target window, backdrop type and opacity, mouse mode, grid, activation key recording, Caps Lock mode. |
| **Drawing** | Default colour, size, opacity, smoothing, tip shape, fill toggle and fill colour, corner radius, polygon sides, text font/size/bold/alignment, 20 recent colours, tool presets 1–9, smart-shape recognition switches, power/algo/base, pen pressure controls. |
| **Mouse & Touchpad** | Wheel mode (pan/zoom/adjust size/ignore), Ctrl+wheel zoom, zoom sensitivity, zoom limits 50–400 %, middle-button pan, tap guard (distance/time), minimum point distance, pressure/tilt switches. |
| **Hotkeys** | Full rebindable action catalogue with scopes (Global / Active overlay / Settings), conflict and reserved-chord validation, holdable actions, recording mode, reset to defaults. |
| **Appearance** | Theme (System / Light / Dark / Custom with custom colours), accent colour, interface scale, UI/overlay opacity, toolbar orientation and auto placement, toolbar visibility, font controls/quick actions toggles, animations/reduced motion. |
| **Performance** | Performance mode (Energy saver / Balanced / Maximum performance), target FPS (30/60/120/240/300), undo steps, history memory budget, cache and quality behaviour. |
| **Export** | Format PNG/JPEG/BMP, transparent vs matte background, matte colour, JPEG quality, scale 0.25×–4×, export scope (all displays / selected region / panel), output folder, file name template, date subfolders, PNG DPI metadata (Off/72/96/150/300/600), watermark toggle/text with `{date}`/`{time}`/`{datetime}`, screenshot-to-clipboard, Reveal in Explorer. |
| **Advanced** | Diagnostics, 7-point self-check, log/report files, config/session folders, What's new dialog, reset individual settings section, settings profile import/export, and more. |

- **Settings UX** — live settings search per page with result count, unsaved-change indicator and automatic save queue, responsive layout down to compact widths and Windows display scaling (100–200 %), ARIA/focus/reduced-motion support.
- **Settings profiles** — export every preference to a portable JSON profile, import it on another PC with validation, or reset a single page without touching others.
- **First-run wizard** — 4 steps: language → activation mode and shortcut → autostart → printable shortcut cheat sheet (`--wizard` or General → Setup wizard to reopen).
- **Command Palette (`Ctrl+K`)** — **92 commands** with fuzzy search, keyboard navigation and recent history: page navigation, tools, actions, align/distribute, mouse modes, languages, sessions, export, wizard, self-check and more.
- **Printable shortcut cheat sheet** — every assigned shortcut grouped by action, ready to print.
- **“What's new” window** — shown once per version after an update and re-openable from Advanced / Overview.

### 6. Languages, themes and accessibility

- **13 interface languages**: English (`en`), Armenian (`hy`), Russian (`ru`), German (`de`), French (`fr`), Spanish (`es`), Italian (`it`), Portuguese (`pt`), Polish (`pl`), Turkish (`tr`), Simplified Chinese (`zh-CN`), Japanese (`ja`), Korean (`ko`). **969 keys** in every language with automated parity, placeholder and HTML-tag checks; 10 languages carry automated translations with native-speaker polish welcome.
- **Themes** — System, Light, Dark and fully Custom (background, surfaces, accent, text); Draft Light design system with self-hosted **Unbounded** and **Golos Text** fonts (SIL OFL 1.1).
- **Accessibility** — WCAG-checked contrast, visible focus rings, semantic roles and live regions, reduced-motion support, keyboard-operable palette/dialogs, compact-width reflow.

### 7. Export, clipboard and images

- **Export formats** — PNG with transparency or matte (optional `pHYs` print resolution metadata 72/96/150/300/600 DPI), JPEG with quality 40–100, lossless BMP.
- **Export scope and scale** — whole virtual desktop (all displays), selected region (choose on screen) or floating panel content; 0.25×–4× scale; large outputs (up to 80 MP with fallible allocation checks).
- **Export automation** — live preview, editable file-name template (`{date}`, `{time}`, `{datetime}`, `{format}`, `{width}`, `{height}`, `{scale}`), optional `YEAR/YEAR-MM-DD` date subfolders, atomic writes, unique non-overwriting names, optional watermark strip in the bottom-right corner, one-click Reveal in Explorer, quick export `Ctrl+E`.
- **Clipboard** — copy the whole drawing as an image to the clipboard (`Ctrl+Shift+C`), copy a picked screen region’s pixels without annotations, paste images from the clipboard, and optionally copy Screenshot region captures to the clipboard.
- **Image objects** — insert PNG/JPEG/BMP files or paste bitmaps from the clipboard (PNG, CF_DIBV5, CF_DIB 24/32-bit, bitfields). Images move, resize, rotate, reorder, copy/paste and undo like any other object; they are normalized to PNG and embedded in `.luma` sessions, decoded through a bounded LRU cache, and capped at 4096 px / 16 MP / 24 MB per canvas.
- **Screenshot region** — capture any rectangular screen area as PNG, optionally copy it to the clipboard, and return automatically to the tool used before.

### 8. Sessions and autosave

- **`.luma` sessions** — save and load both desktop and panel canvases, their objects, views, IDs, marker counters and undoable state as a self-contained JSON file (`format_version: 1`). Loading is undoable, session lists summarize objects, and files are validated/sanitized on load.
- **Autosave and recovery** — periodic autosave (~3.5 s after changes), crash recovery banner with Restore / Discard, and a dedicated pending-autosave slot so a newer recovery file is never overwritten.
- **Save / load / delete UI** — Overview → Canvas session, Command Palette and `Ctrl+S` global save shortcut.

### 9. Text-to-Shape DSL

- **Shapes from text** — turn lines like `rect 40,40 200x120 fill` or `arrow 0,0 300,200` into editable shapes. Supports comments (`# ...`), `rect`, `circle`, `ellipse`, `line`, `arrow`, `triangle`, `polygon`, `roundrect` with colour, width, fill, radius and side options.
- **Errors & undo** — line-numbered validation errors; a successful batch is one undoable step.

### 10. Graphics tablets, touch and input quality

- **Windows Ink / `WM_POINTER`** — per-point pressure and tilt, variable-width ribbon rendering for pen strokes, inverted eraser tip (temporarily switches to eraser and restores the tool), pen barrel button for panning, palm rejection while a pen hovers.
- **Pressure curves** — pressure curve and tilt widening controls in Drawing → Stroke feel, live calibration.
- **Input smoothing** — adaptive one-euro-like stabiliser (slow movements smoothed more, fast movements responsive), configurable minimum point distance, tap guard for accidental touchpad taps.

### 11. Performance and native architecture

- **Three performance profiles** — Energy saver (30 fps animation cap, lightest laser/effects, trimmed caches, faster idle memory release), Balanced (target FPS with adaptive quality) and Maximum performance (display refresh up to 300 fps, full effects, denser laser trail); switch live without restart.
- **Native Win32 overlay** — layered windows with `UpdateLayeredWindowIndirect` and dirty rectangles; WebView2 is used only for the settings window and is released when closed to tray.
- **Layered `SceneCache`** — base + objects + composite layers, revision-based invalidation, spatial index for hit-testing/culling, LRU caches bounded by bytes, incremental live-stroke path building.
- **AVX2 / SSE2 pixel paths** with scalar fallback, verified equivalent by tests; SIMD backdrop fill and dirty-rect swizzle.
- **Event-driven loop** on `MsgWaitForMultipleObjectsEx` with absolute deadlines, no timer churn, idle sleep; memory-pressure trimming and warm-buffer release after 10 minutes idle; prewarmed pixmaps/DIBs on demand.
- **Laser batching** by alpha bins (5/12/24) and sampled trails; moving/resizing/rotating objects renders as a dynamic overlay so the committed scene cache stays intact.

### 12. Privacy, security and local data

- **Local-first** — no network requests, no telemetry, no account. Only the files you choose to export or save are written outside the app’s data folders.
- **Settings durability** — atomic writes (`write_atomic`: unique temp file, `sync_all`, `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` with retries), three rotating backups, corrupt settings preserved as `settings.corrupt-<timestamp>.json`, tolerant section-by-section loading.
- **Tauri hardening** — strict CSP, explicit per-command ACL permissions (no blanket `core:default`, no shell/fs access), explicit `AppManifest` in `build.rs`, input limits on every IPC string, loopback-only update sources, session/export path validation.
- **Signed updates** — update manifests (`latest.json`) are Ed25519-signed with `sha256`, `size` and expiry (`not_after_unix_ms`); `UPDATE.exe` verifies version, SHA-256 and size before touching files; `UPDATE.exe`/`UNINSTALL.exe` are verified through the Windows signature chain (`WinVerifyTrust`) when applicable.
- **Logs** — daily rotation (14 days / 20 MB total), bounded and stripped of control characters; diagnostics and self-check reports written atomically.

### 13. Data locations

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

Installed files live in `%LOCALAPPDATA%\Luma Overlay` with an `install-manifest.json`, uninstall registry entry and Start-menu shortcuts; uninstalling can optionally keep user data.

### 14. Installation, updates and release artifacts

> **Current version:** **1.2.3**. The app, setup tools, manifests, documentation and CI checks are kept in sync at `1.2.3`.

**Portable / installer:** run `Luma-Overlay-1.2.3-Setup-x64.exe` (NSIS, 13 languages, no admin rights) or `INSTALL.exe`. The portable `Luma-Overlay-1.2.3.exe` keeps settings/logs/sessions next to the executable with `--portable`.

**Release assets** produced by the release workflow (`dist/`):

| Artifact | Purpose |
|---|---|
| `Luma-Overlay-1.2.3.exe` | Portable / standalone application executable (`--portable` for side-by-side data). |
| `Luma-Overlay-1.2.3-Setup-x64.exe` | NSIS installer with 13-language selection. |
| `INSTALL.exe` | Standalone installer: copies files, registers uninstall entry, creates shortcuts/autostart, verifies launch, supports silent mode. |
| `UPDATE.exe` | Updater: checks version/hash/size, makes a verified backup, atomic replacement, rollback, offline `.lpk`/`.json` or HTTP feed. |
| `UNINSTALL.exe` | Clean uninstaller with backup/restore and optional data retention. |
| `Luma-Overlay-1.2.3.lpk`, `latest.json` | Offline package and Ed25519-signed update manifest. |
| `SHA256SUMS.txt`, `SHA256SUMS.txt.sig`, `sbom.cdx.json`, `sbom.cdx.json.sig` | Checksums, detached Ed25519 signatures and SBOM. |
| `LICENSE`, `THIRD_PARTY_NOTICES.md` | MIT licence and full third-party notices. |

**Release pipeline is fail-closed** — `.github/workflows/release.yml` requires repository secrets `WINDOWS_CERTIFICATE_BASE64`, `WINDOWS_CERTIFICATE_PASSWORD`, `LUMA_UPDATE_PUBLIC_KEY_HEX`, `LUMA_UPDATE_SIGNING_KEY`; unsigned builds are never published from it. Local development builds are unsigned, so SmartScreen may warn until a certificate is configured. Signed release artifacts are attached to GitHub Releases when a `v1.2.3` tag is pushed.

**Update flow:** `UPDATE.exe` (or the “Update Luma Overlay” shortcut) checks the installed version, verifies the package, backs up the current installation, replaces files atomically, updates shortcuts/registry, and can roll back on failure. Logs are written to `<install dir>\logs\install.log` and `update.log`.

**Silent setup CLI** (all support `--sandbox <folder>` and `--verbose` in test-hook builds):

```
INSTALL.exe   --silent [--dir <folder>] [--no-autostart] [--no-desktop] [--no-launch] [--result out.json]
UPDATE.exe    --silent [--check] [--source embedded|<file.lpk|file.json>|http(s)://…] [--launch] [--result out.json]
UNINSTALL.exe --silent [--no-backup] [--dir <folder>] [--result out.json]
```

Exit codes: `0` success, `1` operation failed, `2` invalid arguments.

### 15. Command line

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

### 16. Default keyboard shortcuts

Every binding can be changed in **Hotkeys**. “Global” actions work at any time; the rest work while the overlay is active. While typing text, active shortcuts pause.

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
| Tool presets 1–9 | `Ctrl+1 … Ctrl+9` | Active overlay |
| Command Palette | `Ctrl+K` | Settings window |
| Hide overlay / leave Locked mode | `Esc` | Active overlay or region selection |
| Close wizard / palette / dialog | `Esc` | Settings window |

`F1` is deliberately bound to both Hold and Toggle: only one of them is active in the current mode. While editing text, the first `Esc` finishes the edit and the second hides the overlay. During region selection, `Esc` cancels the selection.

### 17. Build from source and quality gates

Requirements: Windows 10/11 x64, Rust **1.100.1** (pinned in `rust-toolchain.toml`; MSRV 1.77), MSVC Build Tools + Windows SDK, WebView2 Runtime, and Node.js 24+ for JS tests, E2E and the pinned Tauri CLI.

```powershell
git clone https://github.com/karoyanvladimir4-gif/luma-overlay.git
cd luma-overlay

# Portable app and NSIS installer (pinned CLI)
npx --yes @tauri-apps/cli@2.13.1 build --ci
# -> target\release\luma-overlay.exe
# -> target\release\bundle\nsis\Luma Overlay_1.2.3_x64-setup.exe

# Native setup / update / uninstall tools in dist\ (static CRT)
powershell -ExecutionPolicy Bypass -File scripts\build-distribution.ps1 -SkipAppBuild

# Full local quality gate: fmt, check, clippy, tests, JS tests, cargo-deny, build
powershell -ExecutionPolicy Bypass -File scripts\build.ps1

# Individual checks
cargo test --manifest-path src-tauri\Cargo.toml --all-targets --locked
cargo clippy --manifest-path src-tauri\Cargo.toml --all-targets --locked -- -D warnings
cargo test -p luma-setup-tools --locked
node --check ui/app.js
node --test "ui/tests/*.test.cjs"
node scripts/audit-i18n.cjs
node scripts/test-setup-tools.cjs
powershell -File scripts/test-setup-gui.ps1
node scripts/e2e-smoke.cjs dist\Luma-Overlay-1.2.3.exe
```

`dist/` and `reports/` are generated outputs and are never committed. `ui/`, `locales/` and `THIRD_PARTY_NOTICES.md` are embedded at build time (`build.rs` / Tauri). `setup-tools/payload/payload.lpk` and `UPDATE.exe` are regenerated by `scripts/build-distribution.ps1` on every run.

**Engineering backbone**

- **515 Rust tests passing** (424 unit + 6 backdrop + 4 contracts + 62 flows + 1 golden + 7 property + 1 short soak + 10 tablet; one long soak is `ignored` by default), plus setup-tools unit tests, 26 silent setup-tool scenarios, 4 GUI scenarios, **52 Node UI tests**, and an i18n audit over 969 keys × 13 locales.
- **Golden-image, property/fuzz, soak and fault tests**, a real-WebView2 E2E smoke (11 pages, palette, wizard, export, sessions, hotkeys, i18n, CSP console check, soak) and a GDI/USER handle leak check.
- **Performance gate** — `benchmarks/baseline.json` + `scripts/bench-check.cjs` fail CI on a median regression above 20 % over 10 benchmarks; on the reference machine a dirty swizzle is ≈16.7 µs vs 810.9 µs full-frame, and a cached frame with 240 objects is ≈112.8 µs vs 11.45 ms for a full scene render.
- **CI** (`.github/workflows/ci.yml`) runs formatting, `clippy -D warnings`, Rust tests, benchmark gate, soak, JS tests, i18n audit, `cargo-deny`, `cargo-audit`, Tauri build, setup-tools E2E/GUI tests, portable `--selfcheck`, SBOM and artifact checks.

### 18. Project structure

```
.
├── Cargo.toml                 workspace (src-tauri + setup-tools)
├── Cargo.lock
├── src-tauri/                 Luma Overlay application (Rust + Tauri 2)
│   ├── src/
│   │   ├── app/               state, commands, lifecycle, cli, selfcheck
│   │   ├── config/            settings (schema v1→v2), storage (atomic writes, backups)
│   │   ├── diagnostics/       logging, panic.log
│   │   ├── drawing/           engine, objects, geometry, history, stroke, text, renderer, icons,
│   │   │                      cache (SceneCache/LRU), dirty (dirty-rect), spatial, color, dsl, limits
│   │   ├── export/            PNG/JPEG/BMP, watermark, previews
│   │   ├── hotkeys/           chord, actions, state, manager (LL hook + adaptive watchdog)
│   │   ├── i18n/              embedded 13 locales, LANGID → code, fallback
│   │   ├── input/, overlay/   pointer, window (DIB, ULW Indirect), monitor, interaction, toolbar, panel, runtime
│   │   ├── platform/, session/ Win32 helpers; save/load .luma
│   │   └── lib.rs, main.rs, memory.rs, perf.rs, tablet.rs, concurrency.rs
│   ├── tests/                 flows, contracts, golden (+ PNG), property, backdrop, tablet, soak
│   ├── benches/core_bench.rs  benchmark suite
│   ├── capabilities/, permissions/, icons/, nsis/, gen/
│   └── installer-hooks.nsh, tauri.conf.json
├── setup-tools/               INSTALL.exe / UPDATE.exe / UNINSTALL.exe (Rust, Win32 GUI)
│   ├── src/, src/bin/         install, update, uninstall, package (.lpk), crypto, gui, payload_builder
│   └── payload/               payload.lpk + UPDATE.exe (compile-time inputs for include_bytes!,
│                              regenerated by scripts/build-distribution.ps1)
├── ui/                        settings UI: HTML/CSS/JS without bundler, self-hosted Unbounded + Golos Text (OFL)
├── locales/                   13 JSON message catalogues (969 keys each)
├── scripts/                   build, E2E/tests, i18n, SBOM, notices, benchmarks, audits
├── benchmarks/baseline.json   CI performance baseline (20 % threshold)
├── docs/                      ARCHITECTURE, TESTING, CHANGELOG, MIGRATION, LOCALIZATION,
│                              HARDWARE_MATRIX, RELEASE_CHECKLIST, screenshots/
├── shape_bases/               embedded recognition shape bases
├── .github/workflows/         ci.yml, release.yml
├── licenses/MPL-2.0.txt
├── LICENSE (MIT), THIRD_PARTY_NOTICES.md, deny.toml, rust-toolchain.toml
└── DESIGN.md, PRODUCT.md      design system and product brief
```

### 19. Honest limitations

- **Not implemented yet:** Magnifier, layers, session recording/video, custom brushes/textures, Floating Panel presets, Presentation Mode, drawing templates, auto-update, smart guides/snapping, 3–4 finger touchpad gestures, IME composition for text, OCR, PDF/SVG export, WebP/AVIF/TIFF export, ZIP batch export.
- **Smart Shape Recognition** recognises single-stroke shapes from the 112-shape catalogue; multi-stroke drawings, arbitrary freehand curves, handwriting, signatures and check marks stay freehand by design. Heavy `ultra` recognition of very distorted sketches is best-effort and may offer two or three alternatives in the ambiguity popover.
- **Code signing:** release artifacts require certificate and update-signing secrets in CI; the pipeline fails closed without them. Local builds are unsigned, so SmartScreen may warn until a certificate is configured.
- **Partial optimisation:** a full-frame swizzle can still run on large dirty regions (the tiny-skia pixmap is kept); the objects layer is rebuilt as a whole when dynamic content changes; multi-monitor rendering is not parallelised yet; history uses lazy snapshots without per-object COW.
- **Hardware to verify before a public binary release:** Windows 10 VM, a CPU without AVX2, 4 GB RAM, HDD, integrated graphics, 120–240 Hz displays, mixed-DPI multi-monitor, hot-plug, RDP, sleep/resume and a physical graphics tablet — see [docs/HARDWARE_MATRIX.md](docs/HARDWARE_MATRIX.md).
- **Windows boundaries:** protected content (UAC secure desktop, DRM, exclusive fullscreen) cannot be overlaid; input over elevated windows may be blocked by UIPI; Windows 10/11 x64 only (no ARM64 build yet).
- **Selective mode** relies on the layer’s alpha channel, so Dim/Paper backdrop and grid are disabled there; opaque-filled objects capture their whole area.
- **Localization:** 10 of the 13 languages carry automated translations checked for key parity, placeholders and HTML tags; a native-speaker polish pass is welcome.
- **Unsaved drawings** do not survive closing the app unless saved to a `.luma` session or exported (crash autosave covers recent changes while objects exist).

### 20. Documentation and contributing

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — engine, rendering, input, setup tools and update security (Russian).
- [docs/TESTING.md](docs/TESTING.md) — test inventory, benchmarks, CI and manual checks (Russian).
- [docs/CHANGELOG.md](docs/CHANGELOG.md) — full release history.
- [docs/HARDWARE_MATRIX.md](docs/HARDWARE_MATRIX.md) — hardware and manual test matrix.
- [docs/RELEASE_CHECKLIST.md](docs/RELEASE_CHECKLIST.md) — release checklist.
- [docs/LOCALIZATION.md](docs/LOCALIZATION.md) — localization guide.
- [docs/MIGRATION.md](docs/MIGRATION.md) — settings schema migration.
- [DESIGN.md](DESIGN.md), [PRODUCT.md](PRODUCT.md) — Draft Light design system and product brief.

Luma Overlay is a personal project that grew into something I genuinely use. If it saves you a minute in a meeting, a lesson or a code review, **a star** helps someone else find it — and tells me it is worth keeping polished.

Bug reports, ideas and pull requests are welcome. Especially valuable: native-speaker translation fixes, hardware reports from the matrix above, and focused issues with a reproduction. The deep-dive docs are in Russian today; translating them or adding an English page is a great first contribution.

## License

[MIT](LICENSE) © 2026 Luma.

Bundled fonts Unbounded and Golos Text are licensed under the SIL Open Font License 1.1 (`ui/fonts/OFL-*.txt`). Full third-party license texts are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [licenses/MPL-2.0.txt](licenses/MPL-2.0.txt).
