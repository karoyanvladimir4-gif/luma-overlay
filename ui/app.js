/* Luma Overlay — frontend controller (vanilla JS, no build step) */
(function () {
  "use strict";

  const T = window.__TAURI__;
  const Core = window.LumaCore;
  const { normHex, hexToRgb, rgbToHex, hexA, mix, luminance, contrastRatio, bestTextColor, ensureContrast, customTextTokens, formatRange, formatBytes, codeToKey, fuzzyScore } = Core;
  const invoke = (cmd, args) => T.core.invoke(cmd, args);
  const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  const clone = (o) => JSON.parse(JSON.stringify(o));
  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
  const reducedMotion = () => !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
  const scrollBehavior = () => (reducedMotion() ? "auto" : "smooth");

  // -------------------------------------------------------------------------
  // State
  // -------------------------------------------------------------------------
  const S = {
    settings: null,
    runtime: null,
    boot: null,
    view: "home",
    reports: new Map(),
    validations: new Map(),
    recording: null,
    recBusy: false,
    windows: null,
    windowsLoading: false,
    windowQuery: "",
    settingsQuery: "",
    preview: null,
    previewLoading: false,
    previewError: null,
    previewTimer: null,
    exporting: false,
    exportError: null,
    lastExport: null,
    lastScreenshotPath: null,
    modal: null,
    modalReturnFocus: null,
    draggingRange: false,
    pendingSave: false,
    settingsTimer: null,
    inflightSaves: 0,
    saveChain: Promise.resolve(),
    saveRev: 0,
    saveRunning: false,
    saveQueue: null,
    lastSent: null,
    lastFromBackend: null,
    lastGoodSettings: null,
    listenersReady: false,
    // 1.0.1: localization, onboarding, palette, diagnostics, sessions
    i18n: {},
    lang: "en",
    langSetting: "system",
    languages: [],
    firstRun: false,
    recovery: null,
    settingsRecovered: null,
    hotkeyWarning: null,
    wizard: null,
    palette: null,
    paletteHistory: [],
    selfcheck: null,
    selfChecking: false,
    dslBusy: false,
    openSections: new Set(),
    previewSeq: 0,
    previewInFlight: false,
    previewDirty: false,
    pendingConfirm: null,
    runtimeRenderKey: null,
    runtimeRenderTimer: null,
    runtimePendingRender: false,
  };

  // -------------------------------------------------------------------------
  // Localization (message table delivered by Rust; English fallback built in)
  // -------------------------------------------------------------------------
  function t(key, fallback) {
    const v = S.i18n && S.i18n[key];
    return v != null && v !== "" ? v : (fallback != null ? fallback : key);
  }
  function tf(key, vars, fallback) {
    let s = t(key, fallback != null ? fallback : key);
    if (vars) {
      s = s.replace(/\{(\w+)\}/g, (m, k) => (vars[k] != null ? String(vars[k]) : m));
    }
    return s;
  }
  function viewLabel(id) {
    return t("nav." + (id === "home" ? "overview" : id), PAGE_TITLES[id] || id);
  }

  // -------------------------------------------------------------------------
  // Catalogue-driven DOM localization. Static English wording in templates
  // doubles as the message key; translations live in locales/<lang>.json.
  // Dynamic strings use t()/tf() explicitly. A MutationObserver catches every
  // re-render, toast, modal and partial DOM update automatically.
  // -------------------------------------------------------------------------
  const I18N_ATTRS = ["title", "aria-label", "placeholder", "alt"];
  const I18N_SKIP_TAGS = new Set(["SCRIPT", "STYLE", "TEXTAREA", "CODE", "PRE", "NOSCRIPT"]);
  const I18N_OBSERVER_OPTS = { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: I18N_ATTRS };
  // Elements marked data-no-i18n carry user/backend text (window titles, session
  // names, toasts) that must never be rewritten by the catalogue lookup.
  const NO_I18N_SEL = "[data-no-i18n]";
  let i18nObserver = null;
  let i18nBusy = false;

  function lookupTranslation(raw) {
    if (!S.i18n || typeof raw !== "string") return raw;
    const m = /^(\s*)([\s\S]*?)(\s*)$/.exec(raw);
    if (!m) return raw;
    const core = m[2];
    if (!core) return raw;
    const v = S.i18n[core];
    if (v == null || v === "" || v === core) return raw;
    return m[1] + v + m[3];
  }
  function localizeTextNode(node) {
    if (!node || node.nodeType !== 3) return;
    const p = node.parentElement;
    if (!p || I18N_SKIP_TAGS.has(p.tagName) || p.closest(NO_I18N_SEL)) return;
    const next = lookupTranslation(node.nodeValue);
    if (next !== node.nodeValue) node.nodeValue = next;
  }
  function localizeAttrs(el) {
    if (!el || nodeTypeOf(el) !== 1 || !el.getAttribute) return;
    if (el.closest && el.closest(NO_I18N_SEL)) return;
    for (const a of I18N_ATTRS) {
      if (el.hasAttribute(a)) {
        const val = el.getAttribute(a);
        const next = lookupTranslation(val);
        if (next !== val) el.setAttribute(a, next);
      }
    }
  }
  function nodeTypeOf(n) { return n && n.nodeType; }
  function localizeTree(root) {
    if (!root) return;
    if (root.nodeType === 3) { localizeTextNode(root); return; }
    if (root.nodeType !== 1 && root.nodeType !== 9 && root.nodeType !== 11) return;
    if (root.nodeType === 1) {
      if (root.closest && root.closest(NO_I18N_SEL)) return;
      localizeAttrs(root);
      if (I18N_SKIP_TAGS.has(root.tagName)) return;
    }
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
      acceptNode(n) {
        const p = n.parentElement;
        if (!p) return NodeFilter.FILTER_REJECT;
        if (I18N_SKIP_TAGS.has(p.tagName)) return NodeFilter.FILTER_REJECT;
        if (p.closest(NO_I18N_SEL)) return NodeFilter.FILTER_REJECT;
        return NodeFilter.FILTER_ACCEPT;
      },
    });
    while (walker.nextNode()) localizeTextNode(walker.currentNode);
    if (root.querySelectorAll) root.querySelectorAll("[title],[aria-label],[placeholder],[alt]").forEach(localizeAttrs);
  }
  function installI18nObserver() {
    if (i18nObserver) return;
    const app = $("#app");
    if (!app || typeof MutationObserver === "undefined") return;
    i18nObserver = new MutationObserver((mutations) => {
      if (i18nBusy) return;
      i18nBusy = true;
      try {
        for (const m of mutations) {
          if (m.type === "childList") m.addedNodes.forEach((n) => localizeTree(n));
          else if (m.type === "characterData") localizeTextNode(m.target);
          else if (m.type === "attributes") localizeAttrs(m.target);
        }
      } finally {
        i18nBusy = false;
      }
    });
    i18nObserver.observe(app, I18N_OBSERVER_OPTS);
  }
  // Bulk renders localize synchronously; pausing the observer avoids a second
  // full-tree pass on every mutation we just produced.
  function withI18nPaused(fn) {
    const app = $("#app");
    if (i18nObserver && app) i18nObserver.disconnect();
    try {
      return fn();
    } finally {
      if (i18nObserver && app) {
        i18nObserver.takeRecords();
        i18nObserver.observe(app, I18N_OBSERVER_OPTS);
      }
    }
  }
  function localizeApp() {
    const code = S.lang || S.boot?.i18n?.resolved || "en";
    try { document.documentElement.lang = code; } catch (e) { /* ignore */ }
    localizeTree($("#view"));
    localizeTree($("#titlebar"));
    localizeTree($("#sidebar-foot"));
    localizeAttrs($("#sidebar"));
  }

  // Backend strings (self-check details, hotkey validation, engine toasts) are
  // generated in Rust. Translate the known templates here; unknown technical
  // error strings pass through unchanged.
  const BACKEND_PATTERNS = [
    [/^Low-level keyboard hook is listening \(thread (?<thread>\d+)\)$/, "Low-level keyboard hook is listening (thread {thread})"],
    [/^Hook installed \(thread (?<thread>\d+)\) but global hotkeys are disabled in settings$/, "Hook installed (thread {thread}) but global hotkeys are disabled in settings"],
    [/^WebView2 runtime was not detected; the settings window may not open \(the overlay itself is native\)$/, "WebView2 runtime was not detected; the settings window may not open (the overlay itself is native)"],
    [/^WebView2 runtime (?<version>\d+\S*)$/, "WebView2 runtime {version}"],
    [/^Enabled: (?<cmd>.+)$/, "Enabled: {cmd}"],
    [/^Registry entry points elsewhere: (?<actual>.*) \(expected (?<expected>.*)\)$/, "Registry entry points elsewhere: {actual} (expected {expected})"],
    [/^Disabled in settings but a stale registry entry exists: (?<actual>.*)$/, "Disabled in settings but a stale registry entry exists: {actual}"],
    [/^Writable: (?<path>.+)$/, "Writable: {path}"],
    [/^Cannot write to (?<path>.*): (?<error>.+)$/, "Cannot write to {path}: {error}"],
    [/^Shared shortcuts \(only the first matching action runs\): (?<list>.*)$/, "Shared shortcuts (only the first matching action runs): {list}"],
    [/^Unusable bindings are ignored: (?<list>.*)$/, "Unusable bindings are ignored: {list}"],
    [/^(?<count>\d+) binding\(s\) valid, no conflicts$/, "{count} binding(s) valid, no conflicts"],
    [/^(?<count>\d+) system font families loaded$/, "{count} system font families loaded"],
    [/^Process DPI awareness is (?<dpi>.*), expected Per-Monitor V2$/, "Process DPI awareness is {dpi}, expected Per-Monitor V2"],
    [/^Process DPI awareness: (?<dpi>.*)$/, "Process DPI awareness: {dpi}"],
    [/^"(?<name>[^"]+)" is a typing key\. Add Ctrl, Alt or Shift, or use F1–F24 \/ Caps Lock as the main key\.$/, "\"{name}\" is a typing key. Add Ctrl, Alt or Shift, or use F1–F24 / Caps Lock as the main key."],
    [/^Same shortcut as (?<names>.*)\. Only the first matching action will run\.$/, "Same shortcut as {names}. Only the first matching action will run."],
    [/^Copied (?<n>\d+) object(?:s)?$/, "Copied {n} object(s)"],
    [/^Picked (?<color>#[0-9A-Fa-f]{6})$/, "Picked {color}"],
    [/^Screenshot saved · (?<name>.*)$/, "Screenshot saved · {name}"],
    [/^Screenshot failed: (?<error>.*)$/, "Screenshot failed: {error}"],
    [/^Region selected · (?<w>\d+) × (?<h>\d+) px$/, "Region selected · {w} × {h} px"],
    [/^Exported (?<name>.*) · (?<w>\d+) × (?<h>\d+)$/, "Exported {name} · {w} × {h}"],
    [/^Export failed: (?<error>.*)$/, "Export failed: {error}"],
    [/^Unlocked · (?<mode>.*) mode$/, "Unlocked · {mode} mode"],
    [/^Overlay window error: (?<error>.*)$/, "Overlay window error: {error}"],
    [/^(?<title>.*) was closed\. Pick another window in Overlay settings\.$/, "{title} was closed. Pick another window in Overlay settings."],
    [/^Zoom (?<percent>\d+)%$/, "Zoom {percent}%"],
    [/^Session saved: (?<name>.*)$/, "Session saved: {name}"],
    [/^Session save failed: (?<error>.*)$/, "Session save failed: {error}"],
    [/^Startup setting not changed: (?<error>.+)$/, "Startup setting not changed: {error}"],
    [/^The overlay did not respond in time$/, "The overlay did not respond in time"],
    [/^Copied (?<width>\d+) × (?<height>\d+) image to clipboard$/, "Copied {width} × {height} image to clipboard"],
    [/^Copy failed: (?<error>.+)$/, "Copy failed: {error}"],
    [/^Canvas is full \((?<limit>\d+) objects\): delete something before adding more$/, "Canvas is full ({limit} objects): delete something before adding more"],
    [/^Too many stroke points on this canvas \(limit (?<limit>\d+)\): erase or clear something first$/, "Too many stroke points on this canvas (limit {limit}): erase or clear something first"],
    [/^Too many stroke points on this canvas \(limit (?<limit>\d+)\)$/, "Too many stroke points on this canvas (limit {limit})"],
    [/^Marker number limit reached on this canvas$/, "Marker number limit reached on this canvas"],
    [/^Could not focus the text input window; text edit cancelled$/, "Could not focus the text input window; text edit cancelled"],
    [/^Could not save the pending autosave: (?<error>.+)$/, "Could not save the pending autosave: {error}"],
    [/^Could not save settings: (?<error>.+)$/, "Could not save settings: {error}"],
    // Command validation, hotkey, session and export errors (Rust IPC/engine).
    [/^[A-Z][A-Za-z -]* task failed: (?<error>.+)$/, "Operation failed: {error}"],
    [/^Shortcut is too long \(max (?<max>\d+) characters\)$/, "Shortcut is too long (max {max} characters)"],
    [/^Text is too large to copy \(max (?<max>\d+) bytes\)$/, "Text is too large to copy (max {max} bytes)"],
    [/^Session path must be between 1 and (?<max>\d+) bytes$/, "Session path must be between 1 and {max} bytes"],
    [/^Shape description is too large \(max (?<max>\d+) bytes\)$/, "Shape description is too large (max {max} bytes)"],
    [/^Could not create the logs folder: (?<error>.+)$/, "Could not create the logs folder: {error}"],
    [/^Could not write the report: (?<error>.+)$/, "Could not write the report: {error}"],
    [/^Could not locate the executable: (?<error>.+)$/, "Could not locate the executable: {error}"],
    [/^Unknown key or modifier "(?<token>[^"]*)"$/, "Unknown key or modifier \"{token}\""],
    [/^Windows rejected this shortcut \((?<error>.+)\)$/, "Windows rejected this shortcut ({error})"],
    [/^Also assigned to (?<names>.*)\. Only the first matching action will run — pick a unique shortcut\.$/, "Also assigned to {names}. Only the first matching action will run — pick a unique shortcut."],
    [/^Could not save the session: (?<error>.+)$/, "Could not save the session: {error}"],
    [/^Could not serialise the session: (?<error>.+)$/, "Could not serialise the session: {error}"],
    [/^Could not create the sessions folder: (?<error>.+)$/, "Could not create the sessions folder: {error}"],
    [/^Could not read the session: (?<error>.+)$/, "Could not read the session: {error}"],
    [/^This session file is damaged: (?<error>.+)$/, "This session file is damaged: {error}"],
    [/^Could not delete the session: (?<error>.+)$/, "Could not delete the session: {error}"],
    [/^Not a Luma session \(format "(?<format>[^"]*)"\)$/, "Not a Luma session (format \"{format}\")"],
    [/^This session was saved by a newer Luma version \(format (?<format>\d+); supported (?<supported>\d+)\)$/, "This session was saved by a newer Luma version (format {format}; supported {supported})"],
    [/^Session uses too many distinct font families \((?<count>\d+); limit (?<limit>\d+)\)$/, "Session uses too many distinct font families ({count}; limit {limit})"],
    [/^Output image is too large \((?<width>\d+)×(?<height>\d+)\); reduce the scale$/, "Output image is too large ({width}×{height}); reduce the scale"],
    [/^Encoding failed: (?<error>.+)$/, "Encoding failed: {error}"],
    [/^File system error: (?<error>.+)$/, "File system error: {error}"],
    [/^Invalid export folder: (?<error>.+)$/, "Invalid export folder: {error}"],
    // Read-only settings reasons and session-validation details.
    [/^Settings were written by a newer version of Luma Overlay \(version (?<found>\d+)\); the file is kept untouched and changes cannot be saved in this session$/, "Settings were written by a newer version of Luma Overlay (version {found}); the file is kept untouched and changes cannot be saved in this session"],
    [/^The settings file could not be read \((?<error>.+)\); it is kept untouched and changes cannot be saved in this session$/, "The settings file could not be read ({error}); it is kept untouched and changes cannot be saved in this session"],
    [/^The desktop canvas contains too many objects \((?<count>\d+); limit (?<limit>\d+)\)$/, "The desktop canvas contains too many objects ({count}; limit {limit})"],
    [/^The desktop canvas contains too many stroke points \((?<count>\d+); limit (?<limit>\d+)\)$/, "The desktop canvas contains too many stroke points ({count}; limit {limit})"],
    [/^The desktop canvas contains too many text bytes \((?<count>\d+); limit (?<limit>\d+)\)$/, "The desktop canvas contains too many text bytes ({count}; limit {limit})"],
    [/^The panel canvas contains too many objects \((?<count>\d+); limit (?<limit>\d+)\)$/, "The panel canvas contains too many objects ({count}; limit {limit})"],
    [/^The panel canvas contains too many stroke points \((?<count>\d+); limit (?<limit>\d+)\)$/, "The panel canvas contains too many stroke points ({count}; limit {limit})"],
    [/^The panel canvas contains too many text bytes \((?<count>\d+); limit (?<limit>\d+)\)$/, "The panel canvas contains too many text bytes ({count}; limit {limit})"],
    [/^The desktop canvas has an invalid view offset \(must be finite and within ±(?<limit>\d+)\)$/, "The desktop canvas has an invalid view offset (must be finite and within ±{limit})"],
    [/^The panel canvas has an invalid view offset \(must be finite and within ±(?<limit>\d+)\)$/, "The panel canvas has an invalid view offset (must be finite and within ±{limit})"],
    [/^The desktop canvas has an invalid next object id \((?<value>\d+)\)$/, "The desktop canvas has an invalid next object id ({value})"],
    [/^The panel canvas has an invalid next object id \((?<value>\d+)\)$/, "The panel canvas has an invalid next object id ({value})"],
    [/^The desktop canvas has an invalid marker counter \((?<value>\d+)\)$/, "The desktop canvas has an invalid marker counter ({value})"],
    [/^The panel canvas has an invalid marker counter \((?<value>\d+)\)$/, "The panel canvas has an invalid marker counter ({value})"],
    [/^Session contains an invalid object \(#(?<id>\d+)\) in the desktop canvas$/, "Session contains an invalid object (#{id}) in the desktop canvas"],
    [/^Session contains an invalid object \(#(?<id>\d+)\) in the panel canvas$/, "Session contains an invalid object (#{id}) in the panel canvas"],
  ];
  // Same patterns without the end anchor: used only as a fallback for composite
  // messages that Rust builds by joining two validation notes with a space
  // (for example a conflict warning followed by a probe warning).
  const BACKEND_PREFIX = BACKEND_PATTERNS.map(([re, key]) => [
    new RegExp(re.source.endsWith("$") ? re.source.slice(0, -1) : re.source),
    key,
  ]);

  function applyBackendPattern(m, key, depth) {
    const tpl = t(key, key);
    if (!tpl || tpl === key) return null;
    return tpl.replace(/\{(\w+)\}/g, (all, name) => {
      if (!(m.groups && m.groups[name] != null)) return all;
      const raw = String(m.groups[name]);
      // Nested known messages (e.g. "…: The application is shutting down")
      // are localized one level deeper; unknown details pass through.
      return depth < 2 ? localizeBackendText(raw, depth + 1) : raw;
    });
  }

  function localizeBackendText(text, depth = 0) {
    const s = String(text == null ? "" : text);
    if (!s || !S.i18n) return s;
    const exact = lookupTranslation(s);
    if (exact !== s) return exact;
    for (const [re, key] of BACKEND_PATTERNS) {
      const m = re.exec(s);
      if (!m) continue;
      const out = applyBackendPattern(m, key, depth);
      if (out != null) return out;
    }
    if (depth < 2) {
      for (const [re, key] of BACKEND_PREFIX) {
        const m = re.exec(s);
        if (!m || !m[0] || m[0].length >= s.length) continue;
        const rest = s.slice(m[0].length).trim();
        if (!rest) continue;
        const out = applyBackendPattern(m, key, depth);
        if (out == null) continue;
        return `${out} ${localizeBackendText(rest, depth + 1)}`;
      }
      // Rust may also prepend a validation sentence (an exact catalogue key)
      // before another note, e.g. two warnings joined with a space.
      const keys = Object.keys(S.i18n || {}).filter(
        (k) => k.length >= 12 && k.includes(" ") && /^[A-Z]/.test(k) && !/[{}<>]/.test(k) && lookupTranslation(k) !== k,
      );
      keys.sort((a, b) => b.length - a.length);
      for (const key of keys) {
        if (s.length > key.length + 1 && s.startsWith(key + " ")) {
          const rest = s.slice(key.length + 1).trim();
          if (rest) return `${lookupTranslation(key)} ${localizeBackendText(rest, depth + 1)}`;
        }
      }
    }
    return s;
  }

  // -------------------------------------------------------------------------
  // Metadata mirrors (tools, modes, navigation)
  // -------------------------------------------------------------------------
  const NAV = [
    { group: "", items: [{ id: "home", label: "Overview", icon: "home" }] },
    {
      group: "Settings",
      items: [
        { id: "general", label: "General", icon: "sliders" },
        { id: "language", label: "Language", icon: "globe" },
        { id: "overlay", label: "Overlay", icon: "layers" },
        { id: "drawing", label: "Drawing", icon: "pen" },
        { id: "mouse", label: "Mouse & Touchpad", icon: "touchpad" },
        { id: "hotkeys", label: "Hotkeys", icon: "keyboard" },
        { id: "appearance", label: "Appearance", icon: "palette" },
        { id: "performance", label: "Performance", icon: "gauge" },
        { id: "export", label: "Export", icon: "share" },
        { id: "advanced", label: "Advanced", icon: "wrench" },
      ],
    },
  ];
  const PAGE_TITLES = {
    home: "Overview", general: "General", language: "Language", overlay: "Overlay", drawing: "Drawing", mouse: "Mouse & Touchpad",
    hotkeys: "Hotkeys", appearance: "Appearance", performance: "Performance", export: "Export", advanced: "Advanced",
  };
  const TOOLS = [
    { id: "select", label: "Select", icon: "select", group: "edit" },
    { id: "pen", label: "Pen", icon: "pen", group: "draw" },
    { id: "pencil", label: "Pencil", icon: "pencil", group: "draw" },
    { id: "brush", label: "Brush", icon: "brush", group: "draw" },
    { id: "highlighter", label: "Highlighter", icon: "highlighter", group: "draw" },
    { id: "marker", label: "Marker", icon: "marker", group: "draw" },
    { id: "eraser", label: "Eraser", icon: "eraser", group: "draw" },
    { id: "line", label: "Line", icon: "line", group: "shape" },
    { id: "arrow", label: "Arrow", icon: "arrow", group: "shape" },
    { id: "double_arrow", label: "Double arrow", icon: "doubleArrow", group: "shape" },
    { id: "rectangle", label: "Rectangle", icon: "rect", group: "shape" },
    { id: "rounded_rectangle", label: "Rounded rectangle", icon: "roundedRect", group: "shape" },
    { id: "circle", label: "Circle", icon: "circleShape", group: "shape" },
    { id: "ellipse", label: "Ellipse", icon: "ellipse", group: "shape" },
    { id: "triangle", label: "Triangle", icon: "triangle", group: "shape" },
    { id: "polygon", label: "Polygon", icon: "polygon", group: "shape" },
    { id: "freeform", label: "Freeform shape", icon: "freeform", group: "shape" },
    { id: "text", label: "Text", icon: "text", group: "extra" },
    { id: "sticky_note", label: "Sticky note", icon: "sticky", group: "extra" },
    { id: "numbered_marker", label: "Numbered marker", icon: "markerNumber", group: "extra" },
    { id: "laser", label: "Laser pointer", icon: "laser", group: "extra" },
    { id: "spotlight", label: "Spotlight", icon: "spotlight", group: "extra" },
    { id: "ruler", label: "Ruler & measure", icon: "ruler", group: "extra" },
    { id: "color_picker", label: "Colour picker", icon: "eyedropper", group: "extra" },
    { id: "screenshot", label: "Screenshot region", icon: "screenshot", group: "extra" },
  ];
  const TOOL_MAP = Object.fromEntries(TOOLS.map((t) => [t.id, t]));
  const MOUSE_MODES = [
    { id: "drawing", label: "Draw", icon: "mouseDraw", desc: "The overlay captures the pointer everywhere so you can draw freely. Underlying apps do not receive clicks." },
    { id: "selective", label: "Selective", icon: "mouseSelective", desc: "Only existing annotations and the toolbar capture input; clicks on empty areas reach the app underneath." },
    { id: "click_through", label: "Click-through", icon: "mouseClick", desc: "All pointer input passes through the overlay to the apps below. Drawings stay visible." },
    { id: "interactive", label: "Interactive", icon: "mouseInteractive", desc: "Clicks are captured by the overlay but only select and transform existing objects. New strokes are not started." },
    { id: "locked", label: "Locked", icon: "mouseLock", desc: "The overlay captures and blocks pointer input without changing anything. Release with the mode hotkey." },
  ];
  const MOUSE_MODE_MAP = Object.fromEntries(MOUSE_MODES.map((m) => [m.id, m]));
  const ACCENTS = ["#0A84FF", "#5E5CE6", "#AF52DE", "#FF375F", "#FF453A", "#FF9F0A", "#FFD60A", "#30D158", "#40C8E0", "#8E8E93"];
  const MOD_LABELS = { hold: "Hold", toggle: "Toggle" };
  const DISPLAY_LABELS = { fullscreen: "Fullscreen", target_window: "Above app", floating_panel: "Floating panel" };

  // -------------------------------------------------------------------------
  // Color helpers (pure functions live in core.js and are unit-tested)
  // -------------------------------------------------------------------------
  function systemPrefersDark() {
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
  }
  function isDarkTheme(settings = S.settings) {
    const a = settings.appearance;
    if (a.theme === "light") return false;
    if (a.theme === "dark") return true;
    if (a.theme === "custom") return luminance(a.custom_background) < 0.45;
    return systemPrefersDark();
  }
  const CUSTOM_VARS = ["--bg", "--sidebar", "--surface", "--surface-2", "--surface-3", "--border", "--border-strong", "--line", "--text", "--text-2", "--text-3", "--hover", "--checker-a", "--checker-b", "--scroll", "--logo-tile", "--logo-ink", "--toast-bg", "--toast-fg", "--toast-btn", "--toast-btn-hover", "--side-bg", "--side-fg", "--side-muted", "--side-line", "--side-hover", "--side-active", "--side-accent"];

  // Effective-width layout (UI-13): CSS zoom shrinks the usable width, which a
  // viewport media query cannot see. Drive classes from window width / ui-scale.
  function applyResponsiveLayout() {
    if (!S.settings) return;
    const scale = Math.max(0.5, Number(S.settings.appearance && S.settings.appearance.ui_scale) || 1);
    const vw = window.innerWidth || (document.documentElement && document.documentElement.clientWidth) || 0;
    const eff = vw > 0 ? vw / scale : 0;
    const root = document.documentElement;
    root.classList.toggle("eff-narrow", eff > 0 && eff <= 1060);
    root.classList.toggle("eff-compact", eff > 0 && eff <= 820);
  }

  // Push `accent` toward black/white just enough to reach AA on every one of
  // the supplied backgrounds; returns the accent untouched when it already fits.
  function accentInk(accent, backgrounds) {
    let color = normHex(accent);
    for (let pass = 0; pass < 8; pass++) {
      let worst = null;
      let ratio = Infinity;
      for (const bg of backgrounds) {
        const r = contrastRatio(color, bg);
        if (r < ratio) { ratio = r; worst = bg; }
      }
      if (ratio >= 4.5) break;
      const next = ensureContrast(color, worst, 4.55);
      if (next === color) break;
      color = next;
    }
    return color;
  }

  function applyTheme() {
    if (!S.settings) return;
    const a = S.settings.appearance;
    const root = document.documentElement;
    const dark = isDarkTheme();
    root.dataset.theme = dark ? "dark" : "light";
    root.style.setProperty("--radius", `${Math.round(a.radius)}px`);
    root.style.setProperty("--ui-scale", String(a.ui_scale));
    applyResponsiveLayout();
    root.style.setProperty("--anim-mul", String(1 / Math.max(0.5, a.animation_speed || 1)));
    root.classList.toggle("no-anim", !a.animations);
    const accent = normHex(a.accent);
    const accentBg = a.theme === "custom" ? normHex(a.custom_surface) : dark ? "#142020" : "#FBFCF9";
    const pageBg = a.theme === "custom" ? normHex(a.custom_background) : dark ? "#0C1414" : "#E7ECEA";
    const softAlpha = dark ? 0.22 : 0.12;
    root.style.setProperty("--accent", accent);
    // Small accent-coloured text must stay readable on the active surface, the
    // page canvas and the translucent accent tints used by selected controls.
    root.style.setProperty("--accent-text", accentInk(accent, [
      accentBg, pageBg,
      mix(accentBg, accent, softAlpha), mix(pageBg, accent, softAlpha),
    ]));
    root.style.setProperty("--accent-soft", hexA(accent, softAlpha));
    root.style.setProperty("--accent-line", hexA(accent, dark ? 0.58 : 0.42));
    root.style.setProperty("--accent-ink", bestTextColor(accent, "#14211F", "#FFFFFF"));

    if (a.theme === "custom") {
      const bg = normHex(a.custom_background), surf = normHex(a.custom_surface);
      const cdark = luminance(bg) < 0.45;
      const { text, muted, faint } = customTextTokens(bg, surf);
      const rawSide = mix(bg, surf, 0.3);
      // The workbench sidebar stays dark in every custom palette; a pale sidebar
      // would wash out the lime mark and the tactile navigation.
      const sideBg = luminance(rawSide) < 0.45 ? rawSide : "#102024";
      const sideDark = true;
      const sideTones = customTextTokens(sideBg, sideBg);
      root.style.setProperty("--bg", bg);
      root.style.setProperty("--surface", surf);
      root.style.setProperty("--sidebar", sideBg);
      root.style.setProperty("--side-bg", sideBg);
      root.style.setProperty("--side-fg", sideTones.text);
      root.style.setProperty("--side-muted", sideTones.muted);
      root.style.setProperty("--side-line", sideDark ? "rgba(255,255,255,0.11)" : "rgba(0,0,0,0.10)");
      root.style.setProperty("--side-hover", sideDark ? "rgba(255,255,255,0.065)" : "rgba(0,0,0,0.05)");
      root.style.setProperty("--side-active", sideDark ? "rgba(255,255,255,0.11)" : "rgba(0,0,0,0.07)");
      root.style.setProperty("--side-accent", sideDark ? "#DDF25A" : ensureContrast(accent, sideBg));
      root.style.setProperty("--surface-2", mix(surf, bg, 0.5));
      root.style.setProperty("--surface-3", mix(surf, bg, 0.86));
      root.style.setProperty("--border", cdark ? "rgba(255,255,255,0.10)" : "rgba(10,35,32,0.11)");
      root.style.setProperty("--border-strong", cdark ? "rgba(255,255,255,0.19)" : "rgba(10,35,32,0.21)");
      root.style.setProperty("--line", cdark ? "rgba(255,255,255,0.10)" : "rgba(10,35,32,0.11)");
      root.style.setProperty("--text", text);
      root.style.setProperty("--text-2", muted);
      root.style.setProperty("--text-3", faint);
      root.style.setProperty("--hover", cdark ? "rgba(255,255,255,0.06)" : "rgba(10,35,32,0.05)");
      root.style.setProperty("--checker-a", cdark ? "#1F302F" : "#E2E8E5");
      root.style.setProperty("--checker-b", cdark ? "#162221" : "#F8FAF8");
      root.style.setProperty("--scroll", cdark ? "rgba(255,255,255,0.26)" : "rgba(20,33,31,0.28)");
      root.style.setProperty("--logo-tile", "#DDF25A");
      root.style.setProperty("--logo-ink", "#102024");
      root.style.setProperty("--toast-bg", cdark ? "#EAF1EE" : "#102024");
      root.style.setProperty("--toast-fg", cdark ? "#101B1A" : "#F3F8F5");
      root.style.setProperty("--toast-btn", cdark ? "rgba(10,30,26,0.08)" : "rgba(255,255,255,0.13)");
      root.style.setProperty("--toast-btn-hover", cdark ? "rgba(10,30,26,0.15)" : "rgba(255,255,255,0.23)");
    } else {
      CUSTOM_VARS.forEach((v) => root.style.removeProperty(v));
    }
    // Toolbar preview tokens (Appearance page mock).
    const tbDark = a.theme === "custom" ? luminance(a.custom_surface) < 0.5 : dark;
    root.style.setProperty("--tb-bg", tbDark ? `rgba(29,29,33,${(0.92 * a.toolbar_opacity).toFixed(3)})` : `rgba(250,250,252,${(0.95 * a.toolbar_opacity).toFixed(3)})`);
    root.style.setProperty("--tb-border", tbDark ? "rgba(255,255,255,0.10)" : "rgba(0,0,0,0.09)");
    root.style.setProperty("--tb-text", tbDark ? "#F5F5F7" : "#1C1C1E");
    root.style.setProperty("--tb-accent", dark ? mix(accent, "#FFFFFF", 0.18) : accent);
  }

  // -------------------------------------------------------------------------
  // Path helpers & settings mutation
  // -------------------------------------------------------------------------
  // Prototype-safe dotted-path accessors (pure + tested in core.js).
  const getPath = Core.getPath;
  const setPath = Core.setPath;

  // -------------------------------------------------------------------------
  // Settings save pipeline (UI-01/UI-04/UI-05)
  // Every local mutation bumps S.saveRev. Saves are serialised through one
  // worker: each request snapshots S.settings, the backend's canonical reply
  // is merged back (3-way) without clobbering newer edits, and a rejection
  // rolls the whole state back to the last backend-confirmed snapshot.
  // -------------------------------------------------------------------------
  function markSettingsEdited() {
    S.saveRev++;
  }
  function isSaving() {
    return !!(S.pendingSave || S.saveRunning || S.saveQueue || S.inflightSaves > 0);
  }
  function scheduleSettingsSave() {
    markSettingsEdited();
    S.pendingSave = true;
    updateSaveIndicator();
    clearTimeout(S.settingsTimer);
    S.settingsTimer = setTimeout(() => { flushSettings(); }, 55);
  }
  function flushSettings() {
    clearTimeout(S.settingsTimer);
    if (S.pendingSave) {
      S.pendingSave = false;
      S.saveQueue = { payload: clone(S.settings), rev: S.saveRev };
    }
    if (!S.saveRunning && S.saveQueue) S.saveChain = runSaveLoop();
    return S.saveChain;
  }
  // Wait until every queued save has settled (used by reset / hotkey actions).
  async function settleSaves() {
    clearTimeout(S.settingsTimer);
    if (S.pendingSave) {
      S.pendingSave = false;
      S.saveQueue = { payload: clone(S.settings), rev: S.saveRev };
    }
    if (!S.saveRunning && S.saveQueue) S.saveChain = runSaveLoop();
    try { await S.saveChain; } catch (e) { /* failures surface via toast */ }
  }
  async function runSaveLoop() {
    S.saveRunning = true;
    try {
      while (S.saveQueue) {
        const job = S.saveQueue;
        S.saveQueue = null;
        S.inflightSaves++;
        S.lastSent = clone(job.payload);
        updateSaveIndicator();
        try {
          const saved = await invoke("update_settings", { settings: job.payload });
          onSaveSuccess(saved, job);
        } catch (e) {
          onSaveFailure(e);
        } finally {
          S.inflightSaves = Math.max(0, S.inflightSaves - 1);
          updateSaveIndicator();
        }
      }
    } finally {
      S.saveRunning = false;
    }
  }
  function adoptSettings(settings, opts = {}) {
    S.settings = settings;
    if (S.boot) S.boot.settings = settings;
    if (opts.confirmed !== false) S.lastGoodSettings = clone(settings);
    if (opts.clearPending) {
      clearTimeout(S.settingsTimer);
      S.pendingSave = false;
      S.saveQueue = null;
    }
    applyTheme();
  }
  function afterSettingsReconciled(prev, prevLangSetting) {
    if (S.view === "hotkeys") refreshReports(false);
    if (S.view === "export" && JSON.stringify(getPath(prev, "export")) !== JSON.stringify(S.settings.export)) schedulePreview(120);
    const lang = S.settings.general.ui_language || "system";
    if (lang !== (prevLangSetting || "system")) {
      S.navSig = null;
      refreshI18n().then(() => { localizeApp(); renderIfSafe(); });
    }
    applyResponsiveLayout();
    renderIfSafe();
  }
  function onSaveSuccess(saved, job) {
    if (!saved || typeof saved !== "object") return;
    S.lastFromBackend = saved;
    const prev = S.settings;
    const prevLang = prev.general.ui_language || "system";
    // Apply the backend-canonicalised settings, preserving edits made after the
    // request snapshot was taken.
    const next = S.saveRev === job.rev ? clone(saved) : Core.mergeCanonical(job.payload, saved, S.settings);
    const changed = !Core.deepEqual(prev, next);
    S.settings = next;
    if (S.boot) S.boot.settings = next;
    S.lastGoodSettings = clone(saved);
    if (!changed) return;
    applyTheme();
    afterSettingsReconciled(prev, prevLang);
  }
  function onSaveFailure(e) {
    // Drop queued attempts (they were built from the rejected state) and roll
    // back to the last snapshot the backend accepted.
    const prev = S.settings;
    const prevLang = prev.general.ui_language || "system";
    clearTimeout(S.settingsTimer);
    S.pendingSave = false;
    S.saveQueue = null;
    S.saveRev++;
    const fallback = S.lastGoodSettings ? clone(S.lastGoodSettings) : prev;
    S.settings = fallback;
    if (S.boot) S.boot.settings = fallback;
    applyTheme();
    toast(tf("Could not save settings: {error}", { error: String(e).replace(/^Error:\s*/, "") }), null, "warn");
    afterSettingsReconciled(prev, prevLang);
  }

  function updateSaveIndicator() {
    const ind = $("#save-indicator");
    if (!ind) return;
    ind.hidden = !(S.pendingSave || S.inflightSaves > 0);
  }

  function mergeExternalFields(inc, sent, local) {
    return Core.mergeExternalFields(inc, sent, local);
  }

  function applyIncomingSettings(inc) {
    if (!inc) return;
    if (isSaving()) {
      // While local saves are queued, keep only fields that changed elsewhere.
      mergeExternalFields(inc, S.lastSent || S.lastGoodSettings, S.settings);
      // The echo is still the backend's last confirmed state: a safe rollback target.
      S.lastGoodSettings = clone(inc);
      applyTheme();
      renderIfSafe();
      return;
    }
    const prevLang = S.settings ? (S.settings.general.ui_language || "system") : null;
    adoptSettings(clone(inc));
    S.lastFromBackend = inc;
    // Language changed elsewhere (reset, tray, external edit): refresh the message table too.
    if ((inc.general.ui_language || "system") !== (S.langSetting || "system")) {
      S.navSig = null;
      refreshI18n().then(() => { localizeApp(); renderIfSafe(); });
    } else if (prevLang !== null && prevLang !== (inc.general.ui_language || "system")) {
      localizeApp();
    }
    if (S.view === "hotkeys") refreshReports(true);
    if (S.view === "export") schedulePreview(120);
    if (S.view === "overlay") loadWindowsIfNeeded();
    applyResponsiveLayout();
    renderIfSafe();
  }

  // "Ctrl+Shift+Z" from a DOM keyboard event (same order as the hotkey recorder).
  function eventChord(e) {
    const key = codeToKey(e.code);
    if (!key) return null;
    const parts = [];
    if (e.ctrlKey) parts.push("Ctrl");
    if (e.shiftKey) parts.push("Shift");
    if (e.altKey) parts.push("Alt");
    if (e.metaKey) parts.push("Win");
    parts.push(key);
    return parts.join("+");
  }
  function matchingHotkeyActions(chord) {
    const bindings = (S.settings && S.settings.hotkeys && S.settings.hotkeys.bindings) || {};
    return Object.keys(bindings).filter((id) => (bindings[id] || "").toLowerCase() === chord.toLowerCase());
  }
  // Some systems do not deliver input to the OS hook while our own window is
  // focused, so forward matching global chords from the WebView instead. The
  // backend drops a forward when the hook already handled the same press.
  function forwardHotkeyFallback(e, pressed) {
    if (!S.settings || S.recording || modalOpen() || S.wizard || isEditingField() || e.repeat) return;
    // Escape is a built-in overlay control, not a user binding. While our own
    // window is focused the OS hook deliberately leaves Escape alone (dialogs),
    // so forward it here when the overlay is actually active.
    if (pressed && e.code === "Escape" && S.runtime && S.runtime.active) {
      invoke("ui_hotkey_fallback", { action: "toggle_off", pressed: true }).catch(() => {});
      return;
    }
    const chord = eventChord(e);
    if (!chord) return;
    for (const action of matchingHotkeyActions(chord)) {
      invoke("ui_hotkey_fallback", { action, pressed }).catch(() => {});
    }
  }
  function isEditingField() {
    const ae = document.activeElement;
    if (!ae) return false;
    if (ae.tagName === "TEXTAREA") return true;
    if (ae.tagName === "INPUT") return !["checkbox", "range", "color", "button"].includes(ae.type);
    if (ae.tagName === "SELECT") return true;
    return false;
  }
  function renderIfSafe() {
    if (S.draggingRange || S.exporting || S.recording || isEditingField()) {
      updateDynamicChrome();
      return;
    }
    if (!S.modal && !modalOpen()) render(true);
  }

  async function commitSetting(path, value, opts = {}) {
    setPath(S.settings, path, value);
    markSettingsEdited();
    applyTheme();
    applyResponsiveLayout();
    if (path.startsWith("hotkeys.")) await refreshReports(false);
    if (path === "overlay.display_mode") {
      if (value === "target_window") loadWindows();
      if (value === "floating_panel") { /* panel starts showing on activation */ }
    }
    if (path.startsWith("export.")) schedulePreview(160);
    if (opts.rerender !== false) render(true);
    scheduleSettingsSave();
  }

  // -------------------------------------------------------------------------
  // Hotkey reports & validation
  // -------------------------------------------------------------------------
  async function refreshDiagnostics(view) {
    try {
      const d = await invoke("get_diagnostics");
      if (d) {
        S.diagnostics = d;
        S.boot.diagnostics = d;
        if (S.view === view && !isEditingField() && !S.recording && !modalOpen()) render(true);
      }
    } catch (e) { /* ignore */ }
  }

  async function ensureFontsLoaded() {
    if ((S.boot?.fonts || []).length || S.fontsLoading) return;
    S.fontsLoading = true;
    try {
      const list = (await invoke("list_fonts")) || [];
      if (S.boot) {
        S.boot.fonts = list;
        if (S.boot.diagnostics) S.boot.diagnostics.fonts_count = list.length;
      }
    } catch (e) { /* keep fallback list */ }
    S.fontsLoading = false;
    if (S.view === "drawing" && !isEditingField()) render(true);
  }

  async function refreshReports(rerender = false) {
    try {
      const list = await invoke("hotkey_reports");
      S.reports = new Map((list || []).map((r) => [r.action, r]));
      if (rerender && S.view === "hotkeys" && !S.recording) render(true);
      else if (S.view === "hotkeys" && !S.recording && !isEditingField()) updateHotkeyNotes();
    } catch (e) {
      /* ignore */
    }
  }
  function reportClass(r) {
    if (!r) return "";
    return r.level === "unavailable" ? "err" : r.level === "warning" ? "warn" : "";
  }

  // -------------------------------------------------------------------------
  // Components
  // -------------------------------------------------------------------------
  function keysHtml(chord) {
    if (!chord) return `<span class="keys empty"><span class="none">Not set</span></span>`;
    return `<span class="keys">${chord.split("+").map((p, i) => `${i ? '<span class="plus">+</span>' : ""}<span class="kbd">${esc(p)}</span>`).join("")}</span>`;
  }
  function switchHtml(path, checked, attrs = "") {
    return `<label class="switch"><input type="checkbox" data-set="${path}" ${checked ? "checked" : ""} ${attrs}><span></span></label>`;
  }
  function segHtml(path, value, options, ariaLabel = "") {
    return `<div class="seg" role="radiogroup"${ariaLabel ? ` aria-label="${esc(ariaLabel)}"` : ""}>${options.map((o) => {
      const val = o.value !== undefined ? o.value : o.id || o[0];
      const label = o.label !== undefined ? o.label : o[1];
      const on = JSON.stringify(val) === JSON.stringify(value);
      // Numbers stay numbers (UI-01): the backend rejects stringly-typed u32/f32.
      const enc = Core.encodeSettingValue(val);
      const dis = o.disabled ? "disabled" : "";
      return `<button type="button" role="radio" aria-checked="${on}" class="${on ? "on" : ""}" ${dis} tabindex="${on ? "0" : "-1"}" data-click="set-setting" data-path="${path}" data-value="${esc(enc.value)}" data-type="${enc.type}">${o.icon ? window.ic(o.icon, 15) : ""}${esc(label)}</button>`;
    }).join("")}</div>`;
  }
  function rangeHtml(path, o) {
    const raw = Number(getPath(S.settings, path) ?? o.min ?? 0);
    const { min, max, step } = o;
    const p = Math.max(0, Math.min(100, ((raw - min) / (max - min || 1)) * 100));
    const mul = o.mul ?? 1, suffix = o.suffix ?? "", dec = o.dec ?? 0;
    return `<div class="range-wrap"><input type="range" data-set="${path}" min="${min}" max="${max}" step="${step}" value="${raw}" data-mul="${mul}" data-suffix="${esc(suffix)}" data-dec="${dec}"${o.label ? ` data-label="${esc(o.label)}"` : ""} style="--p:${p}%;${o.width ? `--w:${o.width}px;` : ""}" ${o.disabled ? "disabled" : ""}><span class="range-val">${formatRange(raw, mul, suffix, dec)}</span></div>`;
  }
  function rangeDisplayFromEl(el) {
    return formatRange(parseFloat(el.value), parseFloat(el.dataset.mul || "1"), el.dataset.suffix || "", parseInt(el.dataset.dec || "0", 10));
  }
  function syncRangeEl(el) {
    if (!el) return;
    const min = parseFloat(el.min), max = parseFloat(el.max), v = parseFloat(el.value);
    el.style.setProperty("--p", `${Math.max(0, Math.min(100, ((v - min) / (max - min || 1)) * 100))}%`);
    const out = el.closest(".range-wrap")?.querySelector(".range-val");
    if (out) out.textContent = rangeDisplayFromEl(el);
  }
  function colorFieldHtml(path, ariaLabel = "") {
    const hex = normHex(getPath(S.settings, path));
    return `<div class="color-field"><input type="color" data-set="${path}"${ariaLabel ? ` aria-label="${esc(ariaLabel)}"` : ""} value="${hex.toLowerCase()}"><span class="color-hex">${hex.toUpperCase()}</span></div>`;
  }
  function swatchesHtml(path, current, list = ACCENTS) {
    return `<div class="swatches">${list.map((c) => `<button type="button" class="swatch ${normHex(c) === normHex(current) ? "on" : ""}" style="background:${c}" title="${c}" data-click="pick-swatch" data-path="${path}" data-color="${c}"></button>`).join("")}</div>`;
  }
  // Translated rich text: only <b>…</b> from the catalogue is kept as markup;
  // everything else is escaped (UI-16).
  function tRich(key, textVars, htmlVars, fallback) {
    const tpl = t(key, fallback);
    return Core.renderRichTemplate(tpl, textVars, htmlVars);
  }
  function noteHtml(text, kind = "", icon = "info") {
    // Rich notes are full sentences; the catalogue lookup may return a
    // translation that contains <b>…</b>. Build safe HTML from it.
    const localized = lookupTranslation(text);
    return `<div class="note ${kind}">${window.ic(icon, 16)}<div>${Core.richTextToHtml(localized)}</div></div>`;
  }
  function rowHtml(label, desc, control, opts = {}) {
    return `<div class="row ${opts.className || ""}" data-search-item><div class="row-text"><div class="row-label">${label}${opts.badge || ""}</div>${desc ? `<div class="row-desc">${desc}</div>` : ""}</div><div class="row-control">${control}</div></div>`;
  }
  // Settings pages that map 1:1 to a backend settings section and can be reset
  // individually from their header.
  const RESETTABLE_VIEWS = { general: "general", overlay: "overlay", drawing: "drawing", mouse: "mouse", hotkeys: "hotkeys", appearance: "appearance", performance: "performance", export: "export", advanced: "advanced" };
  function pageHead(title, desc, rightHtml = "") {
    const section = RESETTABLE_VIEWS[S.view];
    const resetBtn = section
      ? `<button type="button" class="btn ghost sm" data-click="reset-section" data-section="${section}" title="${esc(t("Reset this page to defaults", "Reset this page to defaults"))}">${window.ic("refresh", 14)} ${esc(t("Reset page", "Reset page"))}</button>`
      : "";
    const actions = `${resetBtn}${rightHtml}`;
    return `<div class="page-head"><div><h1 class="page-title">${title}</h1><div class="page-desc">${desc}</div></div>${actions ? `<div class="page-head-actions">${actions}</div>` : ""}</div>`;
  }
  function statusPillHtml() {
    const st = statusInfo();
    return `<span class="status-pill ${st.cls}" data-live="status-pill"><span class="side-dot ${st.cls === "on" ? "on" : ""}"></span>${esc(st.text)}</span>`;
  }

  // -------------------------------------------------------------------------
  // Runtime derived helpers
  // -------------------------------------------------------------------------
  function statusInfo() {
    const r = S.runtime;
    if (!r) return { cls: "", text: t("status.idle", "Idle") };
    if (r.region_selecting) return { cls: "warn", text: t("status.region", "Selecting a region…") };
    if (r.active) {
      if (r.text_editing) return { cls: "on", text: t("Typing text", "Typing text") };
      const modeLabel = t(MOUSE_MODE_MAP[r.mouse_mode]?.label || r.mouse_mode, MOUSE_MODE_MAP[r.mouse_mode]?.label || r.mouse_mode);
      return { cls: "on", text: tf("Drawing · {mode}", { mode: modeLabel }, `Drawing · ${modeLabel}`) };
    }
    if (r.display_mode === "floating_panel" && r.panel_pinned && r.panel_visible) return { cls: "", text: t("Panel pinned", "Panel pinned") };
    return { cls: "", text: t("status.idle", "Idle") };
  }
  function activeMode() {
    return S.runtime && S.runtime.active ? S.runtime.mouse_mode : S.settings.overlay.interaction_mode;
  }
  function activeHotkeyChord() {
    const mode = S.settings.overlay.activation_mode;
    const action = mode === "hold" ? "hold_activate" : "toggle_activate";
    return S.settings.hotkeys.bindings[action] || "";
  }
  // Returns safe HTML: catalogue text is escaped (only <b> allowed) and only
  // the keycap markup generated by keysHtml() is inserted verbatim.
  function heroHint() {
    const mode = S.settings.overlay.activation_mode;
    if (!S.settings.hotkeys.enabled) return esc(t("Hotkeys are paused. Use the button on the left, or switch them back on in the sidebar.", "Hotkeys are paused. Use the button on the left, or switch them back on in the sidebar."));
    const chord = activeHotkeyChord();
    if (!chord) {
      return tRich("No shortcut is assigned for {mode} mode yet. Record one in <b>Hotkeys</b> settings to control Luma from anywhere.", { mode: t(MOD_LABELS[mode], MOD_LABELS[mode]) });
    }
    const k = keysHtml(chord);
    return mode === "hold"
      ? tRich("Hold {keys} to draw over any app. Release to dismiss the layer — your drawings stay for next time.", null, { keys: k })
      : tRich("Press {keys} to start drawing over any app. Press it again to dismiss the layer — your drawings stay for next time.", null, { keys: k });
  }

  // -------------------------------------------------------------------------
  // Shell rendering
  // -------------------------------------------------------------------------
  const winMin = $("#win-min"), winMax = $("#win-max"), winClose = $("#win-close");
  const WIN_MAX_SVG = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="5" y="5" width="14" height="14" rx="2"/></svg>`;
  const WIN_RESTORE_SVG = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="4" y="8" width="12" height="12" rx="2"/><path d="M8 8V6a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2"/></svg>`;
  function syncMaxButton(maximized) {
    if (!winMax) return;
    winMax.innerHTML = maximized ? WIN_RESTORE_SVG : WIN_MAX_SVG;
    const label = maximized ? "Restore" : "Maximize";
    winMax.title = label;
    winMax.setAttribute("aria-label", label);
  }
  function winCtl() {
    try { return T.window.getCurrentWindow(); } catch (e) { return null; }
  }

  function navHtml() {
    return NAV.map((sec) => {
      const label = sec.group ? `<div class="nav-label">${esc(t("nav.group_settings", sec.group))}</div>` : "";
      const items = sec.items
        .map((it) => {
          const current = S.view === it.id;
          return `<button type="button" class="nav-item ${current ? "active" : ""}"${current ? ' aria-current="page"' : ""} data-click="nav" data-view="${it.id}">${window.ic(it.icon, 17)}<span>${esc(viewLabel(it.id))}</span></button>`;
        })
        .join("");
      return label + items;
    }).join("");
  }
  function sidebarFootHtml() {
    const version = S.boot?.diagnostics?.version || "1.0.1";
    const st = statusInfo();
    return `
      <div class="side-mini"><span class="side-mini-label" aria-hidden="true">${window.ic("keyboard", 15)} ${esc(t("shell.hotkeys", "Hotkeys"))}</span>${switchHtml("hotkeys.enabled", S.settings.hotkeys.enabled, `aria-label="${esc(t("shell.hotkeys", "Hotkeys"))}"`)}</div>
      <div class="side-status"><span class="side-dot ${st.cls === "on" ? "on" : st.cls === "warn" ? "warn" : ""}" data-live="side-dot"></span><span data-live="side-status">${esc(st.text)}</span><span class="side-ver">v${esc(version)}</span></div>`;
  }

  // The shell is rebuilt only when it actually changed. Navigation depends on
  // the active section + language; the sidebar footer is patched in place, so
  // re-renders no longer destroy focus in these persistent controls.
  function renderShell() {
    if (!S.shellReady) {
      $("#brand-mark").innerHTML = window.ic("logo", 27);
      winMin.innerHTML = window.ic("minus", 16);
      winClose.innerHTML = window.ic("x", 15);
      $("#titlebar-left").innerHTML = `<span>Luma Overlay</span><span class="sep">›</span><span data-live="crumb"></span>`;
      S.shellReady = true;
    }
    const navSig = `${S.view}|${S.lang}`;
    if (S.navSig !== navSig) {
      $("#nav").innerHTML = navHtml();
      S.navSig = navSig;
    }
    if (!S.footReady || S.footLang !== S.lang) {
      $("#sidebar-foot").innerHTML = sidebarFootHtml();
      S.footReady = true;
      S.footLang = S.lang;
    }
    const footHk = $('#sidebar-foot input[data-set="hotkeys.enabled"]');
    if (footHk) footHk.checked = !!S.settings.hotkeys.enabled;
    const crumb = $('[data-live="crumb"]');
    if (crumb && crumb.textContent !== viewLabel(S.view)) crumb.textContent = viewLabel(S.view);
    updateDynamicChrome();
  }

  function updateDynamicChrome() {
    const st = statusInfo();
    $$('[data-live="status-pill"]').forEach((el) => {
      el.className = `status-pill ${st.cls}`;
      el.innerHTML = `<span class="side-dot ${st.cls === "on" ? "on" : ""}"></span>${esc(st.text)}`;
    });
    const side = $('[data-live="side-status"]');
    if (side) side.textContent = st.text;
    const dot = $('[data-live="side-dot"]');
    if (dot) dot.className = `side-dot ${st.cls === "on" ? "on" : st.cls === "warn" ? "warn" : ""}`;
  }

  // -------------------------------------------------------------------------
  // View router
  // -------------------------------------------------------------------------
  const VIEWS = {
    home: renderHome, general: renderGeneral, language: renderLanguage, overlay: renderOverlay, drawing: renderDrawing, mouse: renderMouse,
    hotkeys: renderHotkeys, appearance: renderAppearance, performance: renderPerformance, export: renderExport, advanced: renderAdvanced,
  };

  // -------------------------------------------------------------------------
  // Focus preservation across re-renders (UI-02)
  // -------------------------------------------------------------------------
  function captureFocus() {
    const ae = document.activeElement;
    if (!ae || ae === document.body || typeof ae.getAttribute !== "function") return null;
    if (!ae.closest || !ae.closest("#app")) return null;
    if (ae.closest("#modal-root") || ae.closest("#toasts")) return null;
    const attrs = {};
    for (const a of Core.FOCUS_ATTRS) {
      if (ae.hasAttribute(a)) attrs[a] = ae.getAttribute(a);
    }
    const id = ae.id || "";
    if (!id && !Object.keys(attrs).length) return null;
    // Scope disambiguates controls that share data-set (e.g. hotkeys.enabled
    // exists both in the sidebar footer and on the General page).
    const scope = ae.closest("#sidebar-foot") ? "foot" : ae.closest("#view") ? "view" : ae.closest("#titlebar") ? "titlebar" : "";
    return { id, attrs, scope };
  }
  function readFocusAttrs(el) {
    const attrs = {};
    for (const a of Core.FOCUS_ATTRS) if (el.hasAttribute(a)) attrs[a] = el.getAttribute(a);
    return attrs;
  }
  function restoreFocus(desc) {
    if (!desc) return false;
    const root = desc.scope === "foot" ? $("#sidebar-foot") : desc.scope === "view" ? $("#view") : desc.scope === "titlebar" ? $("#titlebar") : document;
    let target = null;
    if (desc.id && root) target = root.querySelector("#" + (window.CSS && CSS.escape ? CSS.escape(desc.id) : desc.id));
    if (target && !Core.sameFocus(desc.id, desc.attrs, target.id || "", readFocusAttrs(target))) target = null;
    const names = Object.keys(desc.attrs || {});
    if (!target && names.length && root) {
      const candidates = $$(`[${names[0]}]`, root);
      target = candidates.find((el) => Core.sameFocus(desc.id, desc.attrs, el.id || "", readFocusAttrs(el))) || null;
    }
    if (target && typeof target.focus === "function") {
      if (document.activeElement !== target) target.focus({ preventScroll: true });
      return true;
    }
    return false;
  }
  function announce(message) {
    const el = $("#sr-announcer");
    if (!el) return;
    el.textContent = "";
    setTimeout(() => { el.textContent = message; }, 40);
  }

  function render(keepScroll = false, opts = {}) {
    if (!S.settings) return;
    const viewEl = $("#view");
    const scroll = keepScroll ? viewEl.scrollTop : 0;
    const focus = opts.moveFocus ? null : captureFocus();
    withI18nPaused(() => {
      renderShell();
      viewEl.innerHTML = `<div class="page">${(VIEWS[S.view] || renderHome)()}</div>`;
      viewEl.scrollTop = keepScroll ? scroll : 0;
      afterRender();
      // Modals that mirror live settings (first-run wizard) re-render with the page.
      if (S.wizard) renderWizard();
      // Localize before filtering so the search also matches translated text.
      localizeApp();
      applySettingsFilter();
    });
    clearTimeout(S.runtimeRenderTimer);
    S.runtimeRenderKey = runtimeViewKey(S.view, S.runtime);
    S.runtimePendingRender = false;
    if (opts.moveFocus) {
      viewEl.focus({ preventScroll: true });
    } else if (focus) {
      const restored = restoreFocus(focus);
      if (!restored && !S.modal && document.activeElement === document.body) viewEl.focus({ preventScroll: true });
    }
  }

  // Live filter over the current page's searchable items (UI-14).
  function applySettingsFilter() {
    const view = $("#view");
    if (!view) return;
    const q = S.settingsQuery || "";
    const searching = !!q.trim();
    // While searching, expand every collapsible group so matches are visible;
    // afterwards restore the user's open/closed state (UI-08).
    view.querySelectorAll("details.adv-section").forEach((d) => {
      d.open = searching || S.openSections.has(d.dataset.section);
    });
    const items = Array.from(view.querySelectorAll("[data-search-item]"));
    let visible = 0;
    items.forEach((item) => {
      // textContent (not innerText) so previously hidden items still match.
      const match = !searching || Core.matchesQuery(item.textContent, q);
      item.classList.toggle("filtered-out", !match);
      item.classList.toggle("search-hit", searching && match);
      if (match) visible++;
    });
    // Hide containers whose items are all filtered out, then their section labels.
    view.querySelectorAll(".card, details.adv-section").forEach((box) => {
      const own = Array.from(box.querySelectorAll("[data-search-item]"));
      if (!own.length) return;
      const any = own.some((it) => !it.classList.contains("filtered-out"));
      box.classList.toggle("filtered-out", searching && !any);
    });
    view.querySelectorAll(".section-label").forEach((label) => {
      if (label.closest(".card")) return;
      let sib = label.nextElementSibling, sawCard = false, allHidden = true;
      while (sib && (sib.classList.contains("card") || sib.matches("details.adv-section"))) {
        sawCard = true;
        if (!sib.classList.contains("filtered-out")) { allHidden = false; break; }
        sib = sib.nextElementSibling;
      }
      label.classList.toggle("filtered-out", searching && sawCard && allHidden);
    });
    const count = $("#settings-search-count");
    if (count) {
      count.hidden = !searching || !items.length;
      count.textContent = searching ? `${visible}/${items.length}` : "";
    }
    const clear = $("#settings-search-clear");
    if (clear) clear.hidden = !searching;
    let empty = $("#settings-empty");
    if (searching && items.length && visible === 0) {
      if (!empty) {
        empty = document.createElement("div");
        empty.id = "settings-empty";
        empty.className = "note";
        view.appendChild(empty);
      }
      empty.textContent = t("No settings match your search.", "No settings match your search.");
    } else if (empty) {
      empty.remove();
    }
  }

  // Keyboard support for ARIA radio groups: roving tabindex + arrow keys.
  function enhanceRadioGroups() {
    $$('[role="radiogroup"]').forEach((group) => {
      const items = $$('[role="radio"]', group);
      const checked = items.findIndex((el) => el.getAttribute("aria-checked") === "true");
      items.forEach((el, i) => { el.tabIndex = i === (checked >= 0 ? checked : 0) ? 0 : -1; });
    });
  }
  function onRadioGroupKeydown(e) {
    const group = e.target && e.target.closest ? e.target.closest('[role="radiogroup"]') : null;
    if (!group) return;
    const items = $$('[role="radio"]', group);
    const idx = items.indexOf(e.target);
    if (items.length < 2 || idx < 0) return;
    let next = null;
    if (e.key === "ArrowDown" || e.key === "ArrowRight") next = (idx + 1) % items.length;
    else if (e.key === "ArrowUp" || e.key === "ArrowLeft") next = (idx - 1 + items.length) % items.length;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = items.length - 1;
    else return;
    e.preventDefault();
    items.forEach((el, i) => { el.tabIndex = i === next ? 0 : -1; });
    items[next].focus();
  }

  // Label text without the trailing status badges (no DOM cloning needed).
  function labelTextWithoutBadges(labelEl) {
    let out = "";
    for (const n of labelEl.childNodes) {
      if (n.nodeType === 3) out += n.nodeValue;
      else if (n.nodeType === 1 && !(n.classList && n.classList.contains("badge"))) out += n.textContent;
    }
    return out.replace(/\s+/g, " ").trim();
  }
  const LABEL_BLOCKS = ".row, .side-mini, .opt-block, .top-switch-card, .hero-field";
  // Give every form control an accessible name from its block label. Covers
  // controls outside .row (sidebar switch, quick options, hotkey card, hero
  // fields) and prefers an explicit data-label for multi-input rows (UI-09).
  function labelFormControls() {
    $$("#view " + LABEL_BLOCKS.split(", ").join(", #view ")).forEach((block) => {
      const labelEl = block.querySelector(".row-label, .side-mini-label, .opt-label, .hero-field-label");
      if (!labelEl) return;
      const name = labelTextWithoutBadges(labelEl);
      if (!name) return;
      block.querySelectorAll('input:not([type="hidden"]), select, textarea, [role="radiogroup"]').forEach((el) => {
        const labelled = el.hasAttribute("aria-label") || el.hasAttribute("aria-labelledby") || !!(el.id && document.querySelector(`label[for="${el.id}"]`));
        if (labelled) return;
        const explicit = el.getAttribute("data-label");
        el.setAttribute("aria-label", explicit || name);
      });
    });
  }

  function afterRender() {
    enhanceRadioGroups();
    labelFormControls();
    if (S.view === "overlay" && S.settings.overlay.display_mode === "target_window") {
      loadWindowsIfNeeded();
    }
    if (S.view === "export") {
      updatePreviewDom();
      if (!S.preview && !S.previewLoading && !S.previewError) schedulePreview(30);
    }
  }

  function hotkeyWarningBannerHtml() {
    if (!S.hotkeyWarning) return "";
    const msg = S.hotkeyWarning === "broken"
      ? t("Escape and global hotkeys are not working right now. Restart Luma or check the logs.", "Escape and global hotkeys are not working right now. Restart Luma or check the logs.")
      : t("Global hotkeys are unavailable in this session. You can still draw from this window or the tray.", "Global hotkeys are unavailable in this session. You can still draw from this window or the tray.");
    return `<div class="recovery-banner" role="alert">${window.ic("warning", 18)}<div class="rb-text"><b>${esc(t("Hotkeys", "Hotkeys"))}</b><span>${esc(msg)}</span></div></div>`;
  }

  // -------------------------------------------------------------------------
  // VIEW: Home
  // -------------------------------------------------------------------------
  function renderHome() {
    const r = S.runtime || {};
    const s = S.settings;
    const mode = s.overlay.activation_mode;
    const disp = s.overlay.display_mode;
    const tool = s.drawing.tool;
    const active = !!r.active;
    const toolInfo = TOOL_MAP[tool] || TOOL_MAP.pen;
    const activeModeId = activeMode();
    const undoOk = !!r.can_undo, redoOk = !!r.can_redo;
    const selCount = r.selection_count || 0, objCount = r.object_count || 0;

    const toolsHtml = TOOLS.map((t, i) => {
      const prev = TOOLS[i - 1];
      const sep = prev && prev.group !== t.group ? `<span class="tool-sep"></span>` : "";
      const on = tool === t.id;
      return `${sep}<button type="button" class="tool-btn ${on ? "on" : ""}" aria-pressed="${on}" data-click="set-tool" data-tool="${t.id}" title="${esc(t.label)}" aria-label="${esc(t.label)}">${window.ic(t.icon, 20)}</button>`;
    }).join("");

    const recents = (s.drawing.recent_colors || []).slice(0, 6).map((c) => `<button type="button" class="swatch" style="background:${esc(c)}" title="${esc(c)}" aria-label="${esc(c)}" data-click="pick-color" data-path="drawing.color" data-color="${esc(c)}"></button>`).join("");

    const modesHtml = MOUSE_MODES.map((m) => `<button type="button" class="choice compact ${activeModeId === m.id ? "on" : ""}" aria-pressed="${activeModeId === m.id}" data-search-item data-click="set-mode" data-mode="${m.id}" title="${esc(m.desc)}"><span class="choice-top">${window.ic(m.icon, 20)}<span>${esc(m.label)}</span></span></button>`).join("");

    return `
      ${pageHead("Overview", "A transparent layer for drawing on top of any application. Summon it with a shortcut, sketch, then dismiss it without breaking your flow.", statusPillHtml())}
      ${recoveryBannerHtml()}
      ${hotkeyWarningBannerHtml()}
      <div class="card hero">
        <svg class="hero-art" viewBox="0 0 340 220" aria-hidden="true">
          <g fill="none" stroke="currentColor" stroke-width="1.4">
            <rect class="ha-window" x="92" y="28" width="156" height="106" rx="12" transform="rotate(-4 170 81)"/>
            <rect class="ha-window" x="118" y="52" width="156" height="106" rx="12" transform="rotate(3 196 105)"/>
            <path class="ha-rule" d="M62 176h214" stroke-dasharray="2 7" stroke-linecap="round"/>
            <circle cx="246" cy="52" r="4" fill="currentColor" stroke="none"/>
          </g>
          <path class="ha-stroke" d="M58 148c22-34 44-38 62-18 15 17 26 18 44-6 20-27 44-32 72-14" fill="none" stroke="currentColor" stroke-width="7" stroke-linecap="round"/>
          <path class="ha-stroke" d="M132 188c22-8 48-9 78-2" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" opacity=".55"/>
        </svg>
        <div class="hero-main">
          <div class="hero-cta-row">
            ${active
              ? `<button type="button" class="btn primary lg hero-cta active" data-click="toggle-active">${window.ic("stop", 19)} Stop drawing</button>`
              : `<button type="button" class="btn primary lg hero-cta" data-click="toggle-active">${window.ic("play", 19)} Start drawing</button>`}
            <div class="hero-hint" data-live="hero-hint">${heroHint()}</div>
          </div>
          <div class="hero-chips">
            <span class="badge ${active ? "ok" : ""}">${active ? t("Overlay on screen", "Overlay on screen") : t("Overlay hidden", "Overlay hidden")}</span>
            <span class="badge">${esc(DISPLAY_LABELS[disp])}</span>
            ${s.overlay.backdrop !== "transparent" ? `<span class="badge">${s.overlay.backdrop === "dim" ? t("Dim backdrop", "Dim backdrop") : t("Paper backdrop", "Paper backdrop")}</span>` : ""}
            ${!s.hotkeys.enabled ? `<span class="badge warn">${t("Hotkeys paused", "Hotkeys paused")}</span>` : ""}
          </div>
        </div>
        <div class="hero-side">
          <div class="hero-field"><span class="hero-field-label">Activation</span>${segHtml("overlay.activation_mode", mode, [{ value: "hold", label: "Hold" }, { value: "toggle", label: "Toggle" }], "Activation")}</div>
          <div class="hero-field"><span class="hero-field-label">Display</span>${segHtml("overlay.display_mode", disp, [{ value: "fullscreen", label: "Fullscreen" }, { value: "target_window", label: "Above app" }, { value: "floating_panel", label: "Panel" }], "Display")}</div>
          <div class="hero-field"><span class="hero-field-label">Shortcut</span><span data-live="hero-keys">${keysHtml(activeHotkeyChord())}</span></div>
        </div>
      </div>

      <div class="two-col">
        <div class="card">
          <div class="card-head"><div class="card-title">Mouse interaction</div><div class="card-sub">Choose how the overlay treats clicks while it is visible. The toolbar always stays clickable.</div></div>
          <div class="choice-grid compact">${modesHtml}</div>
          <div class="grow"></div>
          <div class="note" style="margin: 0 16px 14px"><span>${window.ic("info", 16)}</span><div>${esc(MOUSE_MODE_MAP[activeModeId]?.desc || "")}</div></div>
        </div>
        <div class="card">
          <div class="card-head"><div class="card-title">Canvas session</div><div class="card-sub">Everything is vector based, undoable and kept until you clear it or close Luma.</div></div>
          <div class="stat-row">
            <div><div class="stat-v" data-live="stat-objects">${objCount}</div><div class="stat-k">Objects</div></div>
            <div><div class="stat-v">${r.canvas === "panel" ? t("Panel", "Panel") : t("Desktop", "Desktop")}</div><div class="stat-k">Canvas</div></div>
            <div><div class="stat-v">${Math.round((r.zoom || 1) * 100)}%</div><div class="stat-k">Zoom</div></div>
            <div><div class="stat-v">${selCount}</div><div class="stat-k">Selected</div></div>
          </div>
          <div class="grow"></div>
          <div class="edit-grid">
            <button type="button" class="edit-btn" data-click="overlay-cmd" data-cmd="undo" ${undoOk ? "" : "disabled"}>${window.ic("undo", 16)} Undo</button>
            <button type="button" class="edit-btn" data-click="overlay-cmd" data-cmd="redo" ${redoOk ? "" : "disabled"}>${window.ic("redo", 16)} Redo</button>
            <button type="button" class="edit-btn" data-click="overlay-cmd" data-cmd="select_all" ${objCount ? "" : "disabled"}>${window.ic("selectAll", 16)} Select all</button>
            <button type="button" class="edit-btn" data-click="overlay-cmd" data-cmd="delete_selection" ${selCount ? "" : "disabled"}>${window.ic("trash", 16)} Delete</button>
            <button type="button" class="edit-btn" data-click="overlay-cmd" data-cmd="copy" ${selCount ? "" : "disabled"}>${window.ic("copy", 16)} Copy</button>
            <button type="button" class="edit-btn" data-click="overlay-cmd" data-cmd="paste">${window.ic("paste", 16)} Paste</button>
            <button type="button" class="edit-btn" data-click="overlay-cmd" data-cmd="duplicate" ${selCount ? "" : "disabled"}>${window.ic("duplicate", 16)} Duplicate</button>
            <button type="button" class="edit-btn" data-click="overlay-cmd" data-cmd="clear_all" ${objCount ? "" : "disabled"}>${window.ic("trash", 16)} Clear all</button>
            <button type="button" class="edit-btn" data-click="save-session">${window.ic("download", 16)} Save session</button>
            <button type="button" class="edit-btn" data-click="open-sessions">${window.ic("folder", 16)} Sessions…</button>
          </div>
          <div class="section-label" style="margin:14px 0 8px"><span>${esc(t("Shape & alignment", "Shape & alignment"))}</span></div>
          <div class="edit-grid">
            <button type="button" class="edit-btn" data-click="open-shapes">${window.ic("polygon", 16)} ${esc(t("Insert shape…", "Insert shape…"))}</button>
            <button type="button" class="edit-btn" data-click="insert-image-file">${window.ic("screenshot", 16)} ${esc(t("Image from file…", "Image from file…"))}</button>
            <button type="button" class="edit-btn" data-click="insert-clipboard-image">${window.ic("paste", 16)} ${esc(t("Paste image", "Paste image"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="straighten">${window.ic("pen", 16)} ${esc(t("Straighten", "Straighten"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="close_shape">${esc(t("Close shape", "Close shape"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="smooth">${esc(t("Smooth stroke", "Smooth stroke"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="regularize">${esc(t("Regularize", "Regularize"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="round_corners">${esc(t("Round corners", "Round corners"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="bring_to_front">${esc(t("Bring to front", "Bring to front"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="send_to_back">${esc(t("Send to back", "Send to back"))}</button>
            <button type="button" class="edit-btn" data-click="cycle-backdrop">${window.ic("layers", 16)} ${esc(tf("Background: {mode}", { mode: backdropLabel(s.overlay.backdrop) }))}</button>
          </div>
          <div class="section-label" style="margin:14px 0 8px"><span>${esc(t("Align & distribute", "Align & distribute"))}</span><span class="label-actions">${esc(t("Select two or more objects first", "Select two or more objects first"))}</span></div>
          <div class="edit-grid">
            <button type="button" class="edit-btn" data-click="selection-action" data-action="align_left">${esc(t("Align left", "Align left"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="align_center">${esc(t("Align centre", "Align centre"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="align_right">${esc(t("Align right", "Align right"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="align_top">${esc(t("Align top", "Align top"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="align_middle">${esc(t("Align middle", "Align middle"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="align_bottom">${esc(t("Align bottom", "Align bottom"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="distribute_horizontal">${esc(t("Distribute horizontally", "Distribute horizontally"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="distribute_vertical">${esc(t("Distribute vertically", "Distribute vertically"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="bring_forward">${esc(t("Bring forward", "Bring forward"))}</button>
            <button type="button" class="edit-btn" data-click="selection-action" data-action="send_backward">${esc(t("Send backward", "Send backward"))}</button>
          </div>
          <div class="section-label" style="margin:14px 0 8px"><span>${esc(t("History", "History"))}</span><span class="label-actions">${esc(t("Jump to any step", "Jump to any step"))}</span></div>
          <div class="edit-grid">
            <button type="button" class="edit-btn" data-click="open-history">${window.ic("refresh", 16)} ${esc(t("History…", "History…"))}</button>
          </div>
        </div>
      </div>

      <div class="section-label"><span>Quick tools</span><span class="label-actions"><button type="button" class="link-btn" data-click="open-dsl">Shapes from text…</button><button type="button" class="link-btn" data-click="nav" data-view="drawing">Tool defaults →</button></span></div>
      <div class="card">
        <div class="tool-bar">${toolsHtml}</div>
        <div class="quick-opts">
          <div class="opt-block"><span class="opt-label">Colour</span>${colorFieldHtml("drawing.color")}<div class="swatches">${recents}</div></div>
          <div class="opt-block"><span class="opt-label">Thickness</span>${rangeHtml("drawing.size", { min: 0.5, max: 64, step: 0.5, dec: 1, suffix: " px", width: 140 })}</div>
          <div class="opt-block"><span class="opt-label">Opacity</span>${rangeHtml("drawing.opacity", { min: 0.05, max: 1, step: 0.01, mul: 100, suffix: "%", width: 92 })}</div>
          <div class="opt-block"><span class="opt-label">Fill</span>${switchHtml("drawing.fill_enabled", s.drawing.fill_enabled)}</div>
          <div class="opt-block"><span class="opt-label">Grid</span>${switchHtml("drawing.grid_enabled", s.drawing.grid_enabled)}</div>
          <span class="badge">${window.ic(toolInfo.icon, 13)} ${esc(toolInfo.label)}</span>
        </div>
      </div>`;
  }

  // -------------------------------------------------------------------------
  // VIEW: General
  // -------------------------------------------------------------------------
  function renderGeneral() {
    const g = S.settings.general;
    const d = S.diagnostics || S.boot.diagnostics;
    return `
      ${pageHead("General", "Startup behaviour and where Luma keeps its local files.")}
      ${settingsRecoveryBannerHtml()}
      <div class="section-label">Startup & window</div>
      <div class="card">
        ${rowHtml("Launch at startup", "Start Luma automatically when you sign in to Windows. Stored in your user profile — no administrator rights needed.", switchHtml("general.launch_at_startup", g.launch_at_startup))}
        ${rowHtml("Keep running in the tray", "Closing the main window hides it to the notification area so your hotkeys keep working.", switchHtml("general.close_to_tray", g.close_to_tray))}
        ${rowHtml("Start minimized", "Open Luma without showing the main window. Use the tray icon or a hotkey to draw.", switchHtml("general.start_minimized", g.start_minimized))}
        ${rowHtml("Interface language", tf("Current: {language}. Changes apply immediately, no restart needed.", { language: (S.languages.find((l) => l.code === S.lang) || {}).name || S.lang }), `<button type="button" class="btn" data-click="nav" data-view="language">${window.ic("globe", 15)} ${esc(t("nav.language", "Language"))}</button>`)}
      </div>
      <div class="section-label">Sharing your workspace</div>
      <div class="card">
        ${rowHtml("Global hotkeys", "Listen for shortcuts while Luma is running. Turn this off to pause every hotkey; the overlay can still be toggled from this window.", switchHtml("hotkeys.enabled", S.settings.hotkeys.enabled))}
        ${rowHtml("Local-first by design", "Settings, drawings and exports never leave this computer. Luma makes no network requests and collects no telemetry.", `<span class="badge ok">${window.ic("check", 13)} Offline</span>`)}
      </div>
      <div class="section-label">About</div>
      <div class="card">
        ${rowHtml("Luma Overlay", tf("Version {version} · {os}", { version: d.version, os: d.os_version }), `<button type="button" class="btn" data-click="open-folder" data-kind="config">${window.ic("folder", 15)} Open config folder</button>`)}
        ${rowHtml("Logs", "Plain-text logs help diagnose hotkey or rendering issues. Nothing sensitive is recorded.", `<button type="button" class="btn" data-click="open-folder" data-kind="logs">${window.ic("folder", 15)} Open logs folder</button>`)}
        ${rowHtml("Rendering", "Native Rust drawing engine rasterising to layered Win32 windows — no browser is involved in the overlay.", `<span class="badge">${tf("{fonts} fonts · {displays} display(s)", { fonts: d.fonts_count, displays: (d.monitors || []).length })}</span>`)}
        ${rowHtml("Setup wizard", "Run the first-run setup again to pick language, activation mode and autostart.", `<button type="button" class="btn" data-click="open-wizard">${window.ic("play", 15)} Open setup wizard</button>`)}
      </div>`;
  }

  // -------------------------------------------------------------------------
  // VIEW: Language
  // -------------------------------------------------------------------------
  function renderLanguage() {
    const cur = S.settings.general.ui_language || "system";
    const opts = [{ code: "system", name: t("language.system", "System language") }].concat((S.languages || []).map((l) => ({ code: l.code, name: l.name })));
    return `
      ${pageHead(esc(t("language.title", "Language")), esc(t("language.desc", "Interface language for Luma. Changes apply immediately.")), `<span class="status-pill"><span class="side-dot on"></span>${esc(S.lang.toUpperCase())}</span>`)}
      <div class="section-label">${esc(t("language.title", "Language"))}</div>
      <div class="card pad">
        <div class="lang-grid" role="radiogroup" aria-label="Language">
          ${opts.map((o) => `<button type="button" role="radio" aria-checked="${cur === o.code}" class="lang-card ${cur === o.code ? "on" : ""}" data-search-item data-click="set-language" data-lang="${esc(o.code)}"><span class="lang-name">${esc(o.name)}</span><span class="lang-code">${esc(o.code === "system" ? t("language.system", "System language") : o.code)}</span>${cur === o.code ? `<span class="lang-check">${window.ic("check", 15)}</span>` : ""}</button>`).join("")}
        </div>
      </div>
      <div class="card pad">
        ${noteHtml(t("language.note", "Most of the Luma interface is translated into all supported languages; a few technical messages may still appear in English. Changes apply immediately."))}
      </div>`;
  }

  // -------------------------------------------------------------------------
  // VIEW: Overlay
  // -------------------------------------------------------------------------
  // Option values share the exact serde shape {index:N} stored in settings.
  const MON = (id) => JSON.stringify(Core.monitorValueForOption(id));
  function monitorLabel(m) {
    if (m && m.label && !/^Display \d+$/.test(m.label)) return m.label;
    const rect = (m && m.rect) || {};
    const w = rect.w != null ? rect.w : (m && m.width);
    const h = rect.h != null ? rect.h : (m && m.height);
    const n = ((m && m.id) || 0) + 1;
    if (w == null || h == null) return tf("Display {n}", { n });
    const primary = m.is_primary ? ` ${t("(Primary)", "(Primary)")}` : "";
    return tf("Display {n} · {w}×{h} · {scale}%{primary}", {
      n, w: Math.round(w), h: Math.round(h), scale: Math.round((m.scale || 1) * 100), primary,
    });
  }
  function renderOverlay() {
    const o = S.settings.overlay;
    const mon = S.runtime?.monitors || [];
    const monitorOpts = [
      { v: "all", l: t("All displays", "All displays") },
      { v: "primary", l: t("Primary display only", "Primary display only") },
    ].concat(mon.map((m) => ({ v: MON(m.id), l: monitorLabel(m) })));
    const curMon = Core.monitorOptionKey(o.monitor);
    const target = o.target;
    const targetOk = S.runtime?.target_ok;
    const disp = o.display_mode;
    let html = pageHead(t("nav.overlay", "Overlay"), "Control where the transparent layer appears, how it looks behind your ink, and how the floating panel behaves.");
    html += `<div class="section-label">Display</div><div class="card">`;
    html += rowHtml("Display mode", "Fullscreen covers whole displays, Above app tracks a single window, and Floating panel gives you a movable, resizable board.", segHtml("overlay.display_mode", disp, [{ value: "fullscreen", label: "Fullscreen" }, { value: "target_window", label: "Above app" }, { value: "floating_panel", label: "Floating panel" }]));
    if (disp === "fullscreen") {
      html += rowHtml("Displays to cover", "Per-monitor DPI and physical pixel bounds are respected automatically across mixed-scale setups.", `<select class="select" data-set="overlay.monitor" data-type="monitor">${monitorOpts.map((m) => `<option value="${esc(m.v)}" ${m.v === curMon ? "selected" : ""}>${esc(m.l)}</option>`).join("")}</select>`);
    }
    html += rowHtml("Backdrop", "A backdrop dims or papers the desktop under your annotations to help them stand out. Selective mouse mode ignores backdrops so empty areas stay click-through.", segHtml("overlay.backdrop", o.backdrop, [{ value: "transparent", label: "Transparent" }, { value: "dim", label: "Dim" }, { value: "paper", label: "Paper" }, { value: "custom", label: "Custom" }]));
    if (o.backdrop !== "transparent") {
      if (o.backdrop === "custom") {
        html += rowHtml("Backdrop colour", "Pick any colour for the backdrop, or use a quick preset. The strength slider below applies to it too.", `<div class="row-control" style="gap:10px;flex-wrap:wrap"><div class="swatches">${BACKDROP_PRESETS.map((c) => `<button type="button" class="swatch ${normHex(o.backdrop_color) === c ? "on" : ""}" style="background:${c}" title="${c}" data-click="pick-backdrop" data-color="${c}"></button>`).join("")}</div>${colorFieldHtml("overlay.backdrop_color")}</div>`);
      }
      const strengthLabel = o.backdrop === "paper" ? t("Whiteness", "Whiteness") : t("Backdrop strength", "Backdrop strength");
      html += rowHtml(esc(strengthLabel), "How opaque the backdrop is: 0% is fully transparent, 100% is fully opaque (Paper becomes pure white).", rangeHtml("overlay.backdrop_intensity", { min: 0, max: 1, step: 0.01, mul: 100, suffix: "%", width: 180 }));
    }
    html += `</div>`;

    if (disp === "target_window") {
      html += `<div class="section-label"><span>Above app · target window</span><button type="button" class="link-btn" data-click="refresh-windows">${window.ic("refresh", 13)} Refresh</button></div>`;
      html += `<div class="card">`;
      if (target) {
        const targetStatus = targetOk ? `<span class="badge ok">${t("Available", "Available")}</span>` : `<span class="badge warn">${t("Not open right now", "Not open right now")}</span>`;
        html += `<div class="row"><div class="row-text"><div class="row-label">${window.ic("windowApp", 16)} ${esc(target.title || t("Window", "Window"))} ${targetStatus}</div><div class="row-desc">${esc(target.process || "")} · ${t("Luma keeps its transparent layer aligned to this window's visible frame and dismisses it if the window is closed. Minimised targets pause the overlay until restored.", "Luma keeps its transparent layer aligned to this window's visible frame and dismisses it if the window is closed. Minimised targets pause the overlay until restored.")}</div></div><div class="row-control"><button type="button" class="btn sm" data-click="clear-target">${window.ic("x", 14)} ${t("Clear", "Clear")}</button></div></div>`;
      } else {
        html += `<div class="row"><div class="row-text"><div class="row-label">No target window selected</div><div class="row-desc">Pick an open application below. Luma cannot draw over exclusive-fullscreen games, the secure desktop (UAC) or protected content.</div></div></div>`;
      }
      html += `<div class="row" style="padding-bottom:10px"><div class="row-text"><div class="row-label">Open windows</div></div><div class="row-control"><div class="search-box">${window.ic("search", 15)}<input class="input" id="win-search" placeholder="Filter by app or title…" value="${esc(S.windowQuery)}" autocomplete="off" spellcheck="false"></div></div></div>`;
      html += `<div class="win-list" id="win-list">${renderWindowListInner()}</div></div>`;
      html += noteHtml("Tracking a window uses its visible DWM frame, so drop shadows and resize borders don't shift the ink. If the target is minimised the layer hides; closing it dismisses the overlay and asks you to pick another window.", "", "info");
    }

    if (disp === "floating_panel") {
      const p = o.panel;
      html += `<div class="section-label">Floating panel</div><div class="card">`;
      html += rowHtml("Panel opacity", "Background opacity of the floating board. Ink and notes stay fully opaque.", rangeHtml("overlay.panel.opacity", { min: 0.2, max: 1, step: 0.01, mul: 100, suffix: "%", width: 180 }));
      html += rowHtml("Size", "Physical pixels. You can also drag any edge or corner of the panel directly on screen.", `<div class="input-group"><span aria-hidden="true">W</span> <input class="input num" type="number" aria-label="${esc(t("Panel width", "Panel width"))}" data-label="Panel width" data-set="overlay.panel.width" data-type="float" min="240" max="8000" step="10" value="${Math.round(p.width)}"></div><div class="input-group"><span aria-hidden="true">H</span> <input class="input num" type="number" aria-label="${esc(t("Panel height", "Panel height"))}" data-label="Panel height" data-set="overlay.panel.height" data-type="float" min="180" max="8000" step="10" value="${Math.round(p.height)}"></div>`);
      html += rowHtml("Show drag bar", "The slim header with pin and hide buttons inside the panel.", switchHtml("overlay.panel.show_chrome", p.show_chrome));
      html += rowHtml("Pin panel when inactive", "Keep the panel visible (and click-through) after dismissing the overlay, so annotations stay on screen like a pinned board.", switchHtml("overlay.panel.pinned", p.pinned));
      const posDesc = p.x != null
        ? tf("Saved physical position · X {x}, Y {y}. Drag the panel header on screen to move it.", { x: Math.round(p.x), y: Math.round(p.y) })
        : t("Saved physical position · centred automatically. Drag the panel header on screen to move it.", "Saved physical position · centred automatically. Drag the panel header on screen to move it.");
      html += rowHtml("Position", esc(posDesc), `<button type="button" class="btn" data-click="reset-panel-pos">${window.ic("refresh", 15)} ${esc(t("Reset position", "Reset position"))}</button>`);
      html += `</div>`;
      html += noteHtml("Hold or Toggle activation shows the panel when drawing. With <b>Pin panel</b> enabled it stays on screen afterwards in click-through mode until you draw again.", "", "info");
    }

    html += `<div class="section-label">Canvas & toolbar</div><div class="card">`;
    html += rowHtml("Show drawing toolbar", "The compact floating toolbar with tools, colour and thickness. You can hide it temporarily with its eye button or the Toggle toolbar hotkey.", switchHtml("overlay.show_toolbar", o.show_toolbar));
    html += rowHtml("Clear canvas on dismiss", "Start fresh every time the overlay closes. Undo history is cleared with it; leave this off to keep annotations between sessions.", switchHtml("drawing.clear_on_deactivate", S.settings.drawing.clear_on_deactivate));
    html += `</div>`;
    return html;
  }

  function renderWindowListInner() {
    if (S.windowsLoading && !S.windows) return `<div class="win-empty">${t("Looking for open windows…", "Looking for open windows…")}</div>`;
    if (!S.windows) return `<div class="win-empty">${t("Loading windows…", "Loading windows…")}</div>`;
    const q = S.windowQuery.trim().toLowerCase();
    const list = S.windows.filter((w) => !q || (w.title || "").toLowerCase().includes(q) || (w.process || "").toLowerCase().includes(q));
    if (!list.length) return `<div class="win-empty">${t("No matching windows. Open an app, then press Refresh.", "No matching windows. Open an app, then press Refresh.")}</div>`;
    const sel = S.settings.overlay.target?.hwnd;
    return list.slice(0, 80).map((w) => `<button type="button" class="win-item ${sel === w.hwnd ? "on" : ""}" aria-pressed="${sel === w.hwnd}" data-click="pick-window" data-hwnd="${w.hwnd}" data-title="${esc(w.title)}" data-process="${esc(w.process)}"><span class="win-ico">${window.ic("windowApp", 16)}</span><span class="win-text"><div class="win-title" data-no-i18n>${esc(w.title)}</div><div class="win-meta">${esc(w.process || t("Unknown app", "Unknown app"))} · ${w.width} × ${w.height}</div></span>${sel === w.hwnd ? `<span class="win-check">${window.ic("check", 16)}</span>` : ""}</button>`).join("");
  }

  async function loadWindows(force = false) {
    if (S.windowsLoading) return;
    if (S.windows && !force) return;
    S.windowsLoading = true;
    const el = $("#win-list");
    if (el) el.innerHTML = renderWindowListInner();
    if (el) localizeTree(el);
    try {
      const list = await invoke("list_windows");
      S.windows = list || [];
    } catch (e) {
      S.windows = [];
      toast(tf("Could not list windows: {error}", { error: String(e) }), null, "warn");
    }
    S.windowsLoading = false;
    const el2 = $("#win-list");
    if (el2) { el2.innerHTML = renderWindowListInner(); localizeTree(el2); }
  }
  function loadWindowsIfNeeded() {
    if (S.settings.overlay.display_mode === "target_window" && !S.windows && !S.windowsLoading) loadWindows();
  }

  // -------------------------------------------------------------------------
  // VIEW: Drawing
  // -------------------------------------------------------------------------
  function renderDrawing() {
    const d = S.settings.drawing;
    const fonts = S.boot.fonts || [];
    const fontOptions = fonts.includes(d.font_family) ? fonts : [d.font_family, ...fonts];
    const isFreehandBrush = d.tool === "brush";
    const tipOpts = [{ value: "auto", label: "Auto" }, { value: "round", label: "Round" }, { value: "flat", label: "Flat" }];
    const alignOpts = [{ value: "left", label: "Left" }, { value: "center", label: "Centre" }, { value: "right", label: "Right" }];
    const shapeBaseOpts = [
      { value: "base_user_geometry", label: t("User / Geometric", "User / Geometric") },
      { value: "base_pro_invariant", label: t("Engineering / Invariant", "Engineering / Invariant") },
    ];
    const shapePowerOpts = [
      { value: "light", label: t("Power light", "Light"), disabled: !d.auto_shape_enabled },
      { value: "medium", label: t("Power medium", "Medium"), disabled: !d.auto_shape_enabled },
      { value: "ultra", label: t("Power ultra", "Ultra"), disabled: !d.auto_shape_enabled },
    ];
    const shapeAlgoOpts = [
      { value: "geometric", label: t("Algorithm geometric", "Geometric"), disabled: !d.auto_shape_enabled },
      { value: "vector_invariant", label: t("Algorithm vector invariant", "Vector invariant"), disabled: !d.auto_shape_enabled },
      { value: "multi_candidate", label: t("Algorithm multi candidate", "Multi candidate"), disabled: !d.auto_shape_enabled },
    ];
    const toolOpts = TOOLS.map((t) => `<option value="${t.id}" ${d.tool === t.id ? "selected" : ""}>${esc(t.label)}</option>`).join("");
    return `
      ${pageHead("Drawing", "Defaults for every tool. Each change takes effect immediately on the overlay and on the floating toolbar.")}
      <div class="section-label">Active tool defaults</div>
      <div class="card">
        ${rowHtml("Tool", "The tool selected when Luma starts and when the overlay opens.", `<select class="select" data-set="drawing.tool">${toolOpts}</select>`)}
        ${rowHtml("Colour", "Ink colour for strokes, shapes, markers and notes. Recent colours appear on the toolbar; up to 20 are remembered.", `<div class="row-control color-control"><div class="color-row">${swatchesHtml("drawing.color", d.color)}${colorFieldHtml("drawing.color")}</div><div class="copy-chips"><button type="button" class="chip" data-click="copy-color" data-format="hex" title="Copy HEX to clipboard">HEX</button><button type="button" class="chip" data-click="copy-color" data-format="rgb" title="Copy RGB to clipboard">RGB</button><button type="button" class="chip" data-click="copy-color" data-format="hsl" title="Copy HSL to clipboard">HSL</button></div></div>`)}
        ${rowHtml("Thickness", "Base stroke width in physical pixels. Brush width also follows drawing speed when enabled below.", rangeHtml("drawing.size", { min: 0.5, max: 64, step: 0.5, dec: 1, suffix: " px", width: 200 }))}
        ${rowHtml("Opacity", "Overall tool opacity. Highlighter and pencil apply their own material multiplier on top.", rangeHtml("drawing.opacity", { min: 0.05, max: 1, step: 0.01, mul: 100, suffix: "%", width: 200 }))}
        ${rowHtml("Tip shape", "Auto picks a round tip for pens and pencils and a flat chisel tip for highlighters and markers.", segHtml("drawing.tip", d.tip, tipOpts))}
        ${rowHtml("Speed-sensitive brush", "Fast brush strokes become thinner and slower ones fuller, like a real ink brush. Works with mouse and touchpad.", switchHtml("drawing.speed_sensitive", d.speed_sensitive, isFreehandBrush ? "" : 'title="Used when the Brush tool is active"'))}
      </div>
      <details class="adv-section" data-section="shape-options"${S.openSections.has("shape-options") ? " open" : ""}>
        <summary>${esc(t("Shape options", "Shape options"))}</summary>
        <div class="card">
          ${rowHtml("Fill shapes", "Fill closed shapes (rectangles, ellipses, circles, triangles, polygons and freeform shapes) with the fill colour.", `<div class="row-control">${switchHtml("drawing.fill_enabled", d.fill_enabled, `aria-label="${esc(t("Fill shapes", "Fill shapes"))}"`)}${colorFieldHtml("drawing.fill_color", t("Fill colour", "Fill colour"))}</div>`)}
          ${rowHtml("Corner radius", "Corner rounding for the Rounded rectangle tool, in physical pixels.", rangeHtml("drawing.corner_radius", { min: 0, max: 120, step: 1, suffix: " px", width: 180 }))}
          ${rowHtml("Polygon sides", "Number of sides for the regular Polygon tool.", rangeHtml("drawing.polygon_sides", { min: 3, max: 12, step: 1, width: 160 }))}
        </div>
      </details>
      ${presetsSection()}
      <div class="section-label">Stroke feel</div>
      <div class="card">
        ${rowHtml("Input smoothing", "Stabilises shaky mouse and touchpad input. Slow, precise movements are smoothed more; fast sweeps stay responsive. 0% follows raw pointer samples.", rangeHtml("drawing.smoothing", { min: 0, max: 1, step: 0.01, mul: 100, suffix: "%", width: 200 }))}
        ${rowHtml("Auto-align shapes", "Smart shape recognition over 112 shapes (lines, arrows, polygons, stars, heart, drop, cloud, spiral, ring, Reuleaux shapes, lemniscate, cardioid, superellipse, cube/cylinder/cone projections and more): draw freehand and hold the pointer still at the last point (~600 ms). Luma smoothly morphs the stroke into a clean shape; if two candidates are close, a compact chooser appears. Release immediately to keep the freehand stroke; Undo restores the raw contour.", switchHtml("drawing.auto_shape_enabled", d.auto_shape_enabled))}
        ${rowHtml("Shape recognition base", "Choose the shape database: <b>User / Geometric</b> is a compact, human-readable base with simple tolerance rules; <b>Engineering / Invariant</b> uses Fourier/radial/turning descriptors, per-algorithm weights, confusion penalties and multi-candidate metadata.", segHtml("drawing.shape_base", d.shape_base, shapeBaseOpts))}
        ${rowHtml("Correction power", "<b>Light</b> fixes only obvious tremor and tiny gaps (strict match). <b>Medium</b> straightens angles, sides, proportions and closes contours. <b>Ultra</b> aggressively recovers rough sketches and offers top candidates when unsure.", segHtml("drawing.shape_power", d.shape_power, shapePowerOpts))}
        ${rowHtml("Recognition algorithm", "<b>Geometric</b> is the fastest (polygon approximation, corners, aspect, closure). <b>Vector invariant</b> normalises scale/rotation and compares curvature, radial signatures, symmetry and edge ratios. <b>Multi candidate</b> ranks multiple hypotheses, partial/composite matches, stroke history and alternatives.", segHtml("drawing.shape_algo", d.shape_algo, shapeAlgoOpts))}
        ${rowHtml("Pen pressure", "Use stylus pressure from a graphics tablet to make light touches thinner and firm presses bolder.", switchHtml("drawing.pen_pressure_enabled", d.pen_pressure_enabled))}
        ${rowHtml("Pen eraser tip", "Turn the stylus around while drawing to erase temporarily. Your previous tool returns when the pen lifts.", switchHtml("drawing.pen_eraser_tip", d.pen_eraser_tip))}
        ${rowHtml("Pen barrel button pans", "Hold the side button on the stylus and drag to pan the canvas, like the middle mouse button.", switchHtml("drawing.pen_barrel_pan", d.pen_barrel_pan))}
        ${rowHtml("Pen tilt widens strokes", "Tilting the stylus widens brush, pen and pencil strokes for natural shading.", switchHtml("drawing.pen_tilt_enabled", d.pen_tilt_enabled))}
        ${rowHtml("Palm rejection", "Ignore finger touches while the pen is hovering over the screen, so your palm never draws by accident.", switchHtml("drawing.pen_palm_rejection", d.pen_palm_rejection))}
      </div>
      <details class="adv-section" data-section="fine-tuning"${S.openSections.has("fine-tuning") ? " open" : ""}>
        <summary>${esc(t("Fine-tuning", "Fine-tuning"))}</summary>
        <div class="card">
          ${rowHtml("Hold time for auto-align", "How long to hold still at the end of a stroke before it is recognised (600 ms feels like Apple Notes; start moving again to keep drawing freehand).", rangeHtml("drawing.auto_shape_hold_ms", { min: 250, max: 2000, step: 50, suffix: " ms", width: 200, disabled: !d.auto_shape_enabled }))}
          ${rowHtml("Pressure curve", "Shapes how pressure maps to width. Below 1.0 is softer (thin lines with light pressure), above 1.0 is firmer.", `<div class="row-control" style="gap:12px">${rangeHtml("drawing.pen_pressure_curve", { min: 0.3, max: 3, step: 0.05, dec: 2, width: 200, disabled: !d.pen_pressure_enabled })}${pressureCurveSvg(d.pen_pressure_curve)}</div>`)}
        </div>
      </details>
      <details class="adv-section" data-section="text"${S.openSections.has("text") ? " open" : ""}>
        <summary>${esc(t("Text", "Text"))}</summary>
        <div class="card">
          ${rowHtml("Font", "Installed Windows fonts discovered at startup. The text tool renders through the same font engine on screen and in exports.", `<select class="select" data-set="drawing.font_family">${fontOptions.map((f) => `<option value="${esc(f)}" ${f === d.font_family ? "selected" : ""}>${esc(f)}</option>`).join("")}</select>`)}
          ${rowHtml("Text size", "Font size in physical pixels at 100% zoom.", rangeHtml("drawing.font_size", { min: 8, max: 300, step: 1, suffix: " px", width: 180 }))}
          ${rowHtml("Weight & alignment", "Bold uses the bold face of the chosen family when available. Alignment applies to multi-line text.", `<div class="row-control">${switchHtml("drawing.font_bold", d.font_bold, `aria-label="${esc(t("Bold", "Bold"))}"`)}${segHtml("drawing.text_align", d.text_align, alignOpts, "Alignment")}</div>`)}
        </div>
      </details>
      <details class="adv-section" data-section="guides"${S.openSections.has("guides") ? " open" : ""}>
        <summary>${esc(t("Guides & palette", "Guides & palette"))}</summary>
        <div class="card">
          ${rowHtml("Alignment grid", "Draws a subtle grid over the active overlay while you work. It is never included in exports and is hidden in Selective mode.", switchHtml("drawing.grid_enabled", d.grid_enabled))}
          ${rowHtml("Grid spacing", "Distance between grid lines in physical pixels.", rangeHtml("drawing.grid_size", { min: 16, max: 256, step: 4, suffix: " px", width: 180 }))}
          ${rowHtml("Snap shapes to grid", "While the alignment grid is visible, shape corners snap to grid lines for perfectly aligned diagrams.", switchHtml("drawing.snap_to_grid", d.snap_to_grid, d.grid_enabled ? "" : `title="${esc(t("Enable the alignment grid first", "Enable the alignment grid first"))}"`))}
          ${rowHtml("Recent colours", "The most recently used colours, shared with the toolbar palette.", `<div class="row-control" style="gap:8px;flex-wrap:wrap">${(d.recent_colors || []).length ? `<div class="swatches">${(d.recent_colors || []).map((c) => `<button type="button" class="swatch" style="background:${esc(c)}" title="${esc(c)}" data-click="pick-color" data-path="drawing.color" data-color="${esc(c)}"></button>`).join("")}</div><button type="button" class="chip" data-click="clear-recents">${esc(t("Clear", "Clear"))}</button>` : `<span class="badge">${esc(t("None yet", "None yet"))}</span>`}</div>`)}
        </div>
      </details>`;
  }

  // -------------------------------------------------------------------------
  // Tool presets (stored locally, no backend needed)
  // -------------------------------------------------------------------------
  // Presets are stored in settings (drawing.tool_presets) so the global
  // Ctrl+1 … Ctrl+9 hotkeys and the one-click chips share the same slots.
  const MAX_TOOL_PRESETS = 9;
  function loadPresets() {
    const raw = (S.settings && S.settings.drawing && S.settings.drawing.tool_presets) || [];
    return Core.sanitizePresets(raw, TOOLS.map((t) => t.id)).slice(0, MAX_TOOL_PRESETS);
  }
  async function savePresets(list) {
    const clean = Core.sanitizePresets(list, TOOLS.map((t) => t.id)).slice(0, MAX_TOOL_PRESETS);
    setPath(S.settings, "drawing.tool_presets", clean);
    markSettingsEdited();
    scheduleSettingsSave();
    await flushSettings();
  }
  // One-time import of presets saved in localStorage by versions before 1.2.2.
  async function migrateLegacyPresets() {
    try {
      if (localStorage.getItem("luma.presetsMigrated")) return;
      localStorage.setItem("luma.presetsMigrated", "1");
      const raw = JSON.parse(localStorage.getItem("luma.tool_presets") || "[]");
      const legacy = Core.sanitizePresets(raw, TOOLS.map((t) => t.id));
      if (!legacy.length) return;
      const current = loadPresets();
      const merged = Core.sanitizePresets([...legacy, ...current], TOOLS.map((t) => t.id)).slice(0, MAX_TOOL_PRESETS);
      setPath(S.settings, "drawing.tool_presets", merged);
      markSettingsEdited();
      await flushSettings();
    } catch (e) { /* storage denied or corrupt: keep the defaults */ }
  }
  function presetShortcut(i) {
    return i < MAX_TOOL_PRESETS ? `Ctrl+${i + 1}` : "";
  }
  function presetsSection() {
    const presets = loadPresets();
    const chips = presets
      .map((p, i) => {
        const key = presetShortcut(i);
        return `<span class="preset"><button type="button" class="chip" data-click="apply-preset" data-index="${i}" title="${esc(key ? `${p.name} — ${key}` : p.name)}">${esc(p.name)}${key ? ` <span class="preset-key">${esc(key)}</span>` : ""}</button><button type="button" class="chip x" data-click="delete-preset" data-index="${i}" title="${esc(t("Delete preset", "Delete preset"))}">×</button></span>`;
      })
      .join("");
    return `<div class="section-label">${esc(t("Tool presets", "Tool presets"))}</div>
      <div class="card">
        ${rowHtml("Presets", "Save the current tool, colour, thickness, opacity and smoothing as a one-click preset. Presets are stored in your settings; Ctrl+1 … Ctrl+9 apply the first nine while the overlay is active.", `<div class="row-control" style="flex-wrap:wrap;gap:6px">${chips}<button type="button" class="btn sm" data-click="save-preset">${window.ic("plus", 13)} ${esc(t("Save current", "Save current"))}</button></div>`)}
      </div>`;
  }
  async function saveCurrentPreset() {
    const d = S.settings.drawing;
    const list = loadPresets();
    const name = `${t(d.tool, d.tool)} ${Math.round(d.size)}px`;
    list.unshift({ name, tool: d.tool, color: d.color, size: d.size, opacity: d.opacity, smoothing: d.smoothing });
    await savePresets(list);
    render(true);
    toast(tf("Preset saved: {name}", { name }));
  }
  async function applyPreset(index) {
    const p = loadPresets()[index];
    if (!p) return;
    const fields = [["drawing.tool", p.tool], ["drawing.color", p.color], ["drawing.size", p.size], ["drawing.opacity", p.opacity], ["drawing.smoothing", p.smoothing]];
    for (const [path, value] of fields) setPath(S.settings, path, value);
    // One queued save for the whole preset instead of five racing invokes.
    scheduleSettingsSave();
    await flushSettings();
    render(true);
    toast(tf("Preset applied: {name}", { name: p.name }));
  }

  /// Small graph of the pressure transfer curve (0..1 input -> 0..1 output).
  function pressureCurveSvg(curve) {
    const c = Math.min(3, Math.max(0.3, Number(curve) || 1));
    const pts = [];
    for (let i = 0; i <= 20; i++) {
      const x = i / 20;
      const y = Math.pow(x, c);
      pts.push(`${(4 + x * 72).toFixed(1)},${(36 - y * 32).toFixed(1)}`);
    }
    return `<svg class="curve-preview" width="84" height="42" viewBox="0 0 84 42" aria-hidden="true"><rect x="3" y="3" width="74" height="34" rx="4" fill="none" stroke="currentColor" stroke-opacity="0.18"/><polyline points="${pts.join(" ")}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>`;
  }

  // -------------------------------------------------------------------------
  // VIEW: Mouse & Touchpad
  // -------------------------------------------------------------------------
  function renderMouse() {
    const m = S.settings.mouse;
    const d = S.settings.drawing;
    const mode = activeMode();
    const cards = MOUSE_MODES.map((x) => `<button type="button" class="choice ${mode === x.id ? "on" : ""}" aria-pressed="${mode === x.id}" data-search-item data-click="set-mode" data-mode="${x.id}"><span class="choice-top">${window.ic(x.icon, 17)}<span>${esc(x.label)}</span></span><div class="choice-desc">${esc(x.desc)}</div></button>`).join("");
    return `
      ${pageHead("Mouse & Touchpad", "Decide when clicks reach the overlay or the application underneath — and tune pointer behaviour for laptop touchpads.")}
      <div class="section-label">Mouse interaction while drawing</div>
      <div class="card">
        <div class="choice-grid">${cards}</div>
        ${noteHtml("The drawing toolbar lives in its own always-interactive window, so you can switch modes or tools even in Click-through and Locked. Use <b>F3</b> to toggle click-through and <b>F4</b> to cycle modes while drawing (both rebindable in Hotkeys). While the overlay is active, press <b>Esc</b> to hide it in any mode, including Locked; while typing, the first Esc finishes the text. Esc also closes this window's wizard, palette and dialogs.", "", "info")}
      </div>
      <div class="section-label">Touchpad</div>
      <div class="card">
        ${noteHtml("Luma draws through the standard Windows pointer pipeline used by Precision Touchpads and regular laptop touchpads, so one-finger drawing works on any touchpad without special drivers. Two-finger scroll arrives as wheel input and drives the canvas gestures below; Ctrl + scroll always zooms when enabled.", "", "touchpad")}
        ${rowHtml("Scroll gesture", "What two-finger scrolling on the touchpad (or the mouse wheel) does to the active canvas.", segHtml("mouse.wheel_mode", m.wheel_mode, [{ value: "pan_zoom", label: "Pan & zoom" }, { value: "adjust_size", label: "Adjust thickness" }, { value: "ignore", label: "Ignored" }]))}
        ${rowHtml("Ctrl + scroll zooms", "Hold Ctrl while scrolling to zoom the canvas around the pointer, whatever the scroll gesture above is set to.", switchHtml("mouse.ctrl_wheel_zoom", m.ctrl_wheel_zoom))}
        ${rowHtml("Zoom sensitivity", "How quickly the canvas zooms per wheel notch. Lower it for a calmer trackpad.", rangeHtml("mouse.zoom_sensitivity", { min: 0.25, max: 3, step: 0.05, dec: 2, suffix: "×", width: 170 }))}
        ${rowHtml("Middle-button drag pans", "Hold the middle mouse button and drag to move the zoomed canvas around.", switchHtml("mouse.middle_button_pan", m.middle_button_pan))}
        ${rowHtml("Scroll moves the toolbar", "When the pointer rests on the floating toolbar, wheel or two-finger scrolling nudges the toolbar instead of drawing.", switchHtml("mouse.scroll_moves_toolbar", m.scroll_moves_toolbar))}
      </div>
      <div class="section-label">Precision & accidental input</div>
      <div class="card">
        ${rowHtml("Smoothing", "Shared with Drawing settings. Touchpad users often prefer 45–65%.", rangeHtml("drawing.smoothing", { min: 0, max: 1, step: 0.01, mul: 100, suffix: "%", width: 180 }))}
        ${rowHtml("Tap guard", "Discard tiny, quick marks that are usually accidental touchpad taps rather than deliberate dots.", switchHtml("mouse.tap_guard_enabled", m.tap_guard_enabled))}
        ${rowHtml("Tap guard distance", "A stroke shorter than this is treated as a tap.", rangeHtml("mouse.tap_guard_distance", { min: 0, max: 20, step: 0.5, dec: 1, suffix: " px", width: 170, disabled: !m.tap_guard_enabled }))}
        ${rowHtml("Tap guard time", "Only strokes completed within this time count as taps.", rangeHtml("mouse.tap_guard_time_ms", { min: 40, max: 1000, step: 10, suffix: " ms", width: 170, disabled: !m.tap_guard_enabled }))}
        ${rowHtml("Point spacing", "Minimum pointer movement before a new stroke point is recorded. Lower values keep ultra-slow touchpad curves smooth, higher values reduce jitter.", rangeHtml("mouse.min_point_distance", { min: 0, max: 4, step: 0.1, dec: 1, suffix: " px", width: 170 }))}
        ${rowHtml("Zoom range", "How far the canvas can be zoomed out and in. Use Ctrl+mouse wheel over the canvas to zoom; middle-drag pans.", `<div class="input-group"><span class="muted">Min</span>${rangeHtml("mouse.min_zoom", { min: 0.01, max: 1, step: 0.01, mul: 100, suffix: "%", width: 110, label: "Minimum zoom" })}</div><div class="input-group"><span class="muted">Max</span>${rangeHtml("mouse.max_zoom", { min: 1, max: 100, step: 0.5, dec: 2, suffix: "×", width: 110, label: "Maximum zoom" })}</div>`)}
      </div>`;
  }

  // -------------------------------------------------------------------------
  // VIEW: Hotkeys
  // -------------------------------------------------------------------------
  function hotkeyRowHtml(meta) {
    const bindings = S.settings.hotkeys.bindings;
    const chord = bindings[meta.id] || "";
    const recording = S.recording && S.recording.action === meta.id;
    const report = S.reports.get(meta.id);
    const validation = S.validations.get(meta.id);
    let note = "";
    let noteCls = "";
    if (validation && !recording) {
      noteCls = validation.level === "unavailable" ? "err" : validation.level === "warning" ? "warn" : "";
      if (validation.message) note = `<div class="hk-note ${noteCls}">${window.ic(validation.level === "unavailable" ? "warning" : "info", 13)}<span>${esc(localizeBackendText(validation.message))}</span></div>`;
    } else if (report) {
      if (report.message) {
        noteCls = reportClass(report);
        note = `<div class="hk-note ${noteCls}">${window.ic(noteCls === "err" ? "warning" : "info", 13)}<span>${esc(localizeBackendText(report.message))}</span></div>`;
      }
    }
    let right = "";
    if (recording) {
      const preview = (S.recording && S.recording.preview) ? (S.recording.preview + "+…") : t("Press keys…", "Press keys…");
      right = `<span class="hk-rec"><span class="side-dot"></span><span class="hk-rec-label">${esc(preview)}</span></span><button type="button" class="btn sm" data-click="cancel-record">${esc(t("Cancel", "Cancel"))}</button>`;
    } else {
      right = `${keysHtml(chord)}<button type="button" class="btn sm" data-click="record-hotkey" data-action="${meta.id}">${window.ic("record", 12)} ${esc(t("Record", "Record"))}</button>${chord ? `<button type="button" class="btn icon sm ghost" title="${esc(t("Remove shortcut", "Remove shortcut"))}" aria-label="${esc(t("Remove shortcut", "Remove shortcut"))}" data-click="clear-hotkey" data-action="${meta.id}">${window.ic("x", 14)}</button>` : ""}`;
    }
    const scopeBadge = meta.scope === "global" ? `<span class="badge">${esc(t("Global", "Global"))}</span>` : "";
    const holdBadge = meta.holdable ? `<span class="badge">${esc(t("Hold", "Hold"))}</span>` : "";
    return `<div class="hk-row" data-search-item data-hk-row="${meta.id}">
      <div class="hk-main">
        <div class="hk-label">${esc(t(meta.label, meta.label))} ${scopeBadge}${holdBadge}</div>
        <div class="hk-desc">${esc(t(meta.description, meta.description))}</div>
        <div data-hk-note="${meta.id}">${note}</div>
      </div>
      <div class="hk-actions">${right}</div>
    </div>`;
  }
  function updateHotkeyNotes() {
    // Rebuild only the dynamic note blocks without disturbing focus.
    $$("[data-hk-row]").forEach((row) => {
      const id = row.dataset.hkRow;
      const meta = (S.boot.hotkey_catalog || []).find((m) => m.id === id);
      if (!meta) return;
      const fresh = hotkeyRowHtml(meta);
      const tmp = document.createElement("div");
      tmp.innerHTML = fresh;
      const n = tmp.querySelector(`[data-hk-note="${id}"]`);
      const cur = row.querySelector(`[data-hk-note="${id}"]`);
      if (n && cur) { cur.innerHTML = n.innerHTML; localizeTree(cur); }
    });
  }
  function renderHotkeys() {
    const hk = S.settings.hotkeys;
    const catalog = S.boot.hotkey_catalog || [];
    const available = S.boot.hotkeys_available;
    const groups = [];
    for (const m of catalog) {
      let g = groups.find((x) => x.name === m.group);
      if (!g) { g = { name: m.group, items: [] }; groups.push(g); }
      g.items.push(m);
    }
    const mode = S.settings.overlay.activation_mode;
    const activeNow = mode === "hold" ? "hold_activate" : "toggle_activate";
    return `
      ${pageHead("Hotkeys", "Every action can have its own shortcut. Recording uses the real Windows key names and checks whether the combination is safe and free to use.")}
      ${!available ? noteHtml("<b>The global keyboard hook could not be started in this session.</b> Shortcuts are unavailable, but you can still draw with the Start button, the tray icon or the toolbar. Check the logs for details.", "warn", "warning") : ""}
      <div class="card top-switch-card" data-search-item>
        <div class="row-text"><div class="row-label">Enable global hotkeys</div><div class="row-desc">When off, Luma ignores every shortcut and lets all keys reach the foreground app. Defaults are restored with “Reset to defaults”.</div></div>
        <div class="row-control">${switchHtml("hotkeys.enabled", hk.enabled)}<button type="button" class="btn" data-click="open-cheatsheet">${window.ic("keyboard", 15)} ${esc(t("Shortcut cheat sheet", "Shortcut cheat sheet"))}</button><button type="button" class="btn" data-click="reset-hotkeys">${window.ic("refresh", 15)} ${esc(t("Reset to defaults", "Reset to defaults"))}</button></div>
      </div>
      ${rowHtml("Caps Lock behaviour", "When Caps Lock is used as a shortcut: Intercept swallows the key so the LED and typing state never change. Pass through still toggles Caps Lock normally while triggering the shortcut.", segHtml("hotkeys.capslock_behavior", hk.capslock_behavior, [{ value: "intercept", label: "Intercept" }, { value: "passthrough", label: "Pass through" }]), { badge: `<span class="badge">${esc(tf("{mode} mode active · {chord}", { mode: t(MOD_LABELS[mode], MOD_LABELS[mode]), chord: activeHotkeyChord() || t("no shortcut", "no shortcut") }))}</span>` })}
      ${noteHtml("Shortcuts marked <b>Global</b> work even when Luma is in the background. All other shortcuts only fire while the overlay is visible, and they are suspended while you are typing text in the overlay so nothing interferes with the keyboard.", "", "info")}
      ${groups.map((g) => `
        <div class="section-label">${esc(g.name)}</div>
        <div class="card">${g.items.map((m) => hotkeyRowHtml(m)).join("")}</div>
      `).join("")}`;
  }

  const MOD_CODES = new Set(["ControlLeft", "ControlRight", "ShiftLeft", "ShiftRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight"]);

  // Recording session token: every start/stop/finish bumps it, so a stale
  // continuation from an earlier session can never close or re-render a newer one.
  let recToken = 0;
  async function startRecording(action, opts = {}) {
    if (S.recBusy || S.recording) return;
    S.recBusy = true;
    const token = ++recToken;
    try {
      await invoke("set_hotkey_recording", { recording: true });
      if (token !== recToken) { try { await invoke("set_hotkey_recording", { recording: false }); } catch (_) { /* ignore */ } return; }
      S.recording = { action, wizard: !!opts.wizard, preview: "", token };
      S.validations.delete(action);
      if (opts.wizard && S.wizard) { S.wizard.note = null; renderWizard(); return; }
      render(true);
      openHotkeyRecorderModal(action);
    } catch (e) {
      S.recording = null;
      try { await invoke("set_hotkey_recording", { recording: false }); } catch (_) { /* ignore */ }
      toast(tf("Could not start recording: {error}", { error: String(e) }), null, "warn");
    } finally {
      S.recBusy = false;
    }
  }

  function openHotkeyRecorderModal(action) {
    const meta = (S.boot.hotkey_catalog || []).find((m) => m.id === action);
    const label = meta ? t(meta.label, meta.label) : action;
    const scope = meta && meta.scope === "global"
      ? `<span class="badge ok">${esc(t("Global", "Global"))}</span>`
      : `<span class="badge">${esc(t("Works only while the overlay is visible", "Works only while the overlay is visible"))}</span>`;
    openModal(`<div class="modal" role="dialog" aria-modal="true">
      <h2>${esc(t("Press a shortcut", "Press a shortcut"))}</h2>
      <p>${esc(t("Action", "Action"))}: <b>${esc(label)}</b> ${scope}</p>
      <p>${esc(t("Press the key combination you want to use. Use Ctrl, Shift, Alt or Win together with a key. Press Esc to cancel.", "Press the key combination you want to use. Use Ctrl, Shift, Alt or Win together with a key. Press Esc to cancel."))}</p>
      <div class="hk-rec-modal" style="margin:18px 0;padding:22px;border:1px solid var(--line);border-radius:14px;text-align:center;font-size:20px;font-weight:700;min-height:72px;display:flex;align-items:center;justify-content:center;gap:10px;">
        <span class="side-dot"></span><span class="hk-rec-label">${esc(t("Press keys…", "Press keys…"))}</span>
      </div>
      <div class="muted" style="font-size:12px;margin-top:8px;">${esc(t("Tip: for global actions choose combinations like Ctrl+Shift+F1 or Alt+Q. Esc cancels recording.", "Tip: for global actions choose combinations like Ctrl+Shift+F1 or Alt+Q. Esc cancels recording."))}</div>
      <div class="modal-actions"><button type="button" class="btn" data-click="cancel-record">${esc(t("Cancel", "Cancel"))}</button></div>
    </div>`);
  }

  async function stopRecording(cancelled = true) {
    if (S.recBusy || !S.recording) return;
    const session = S.recording;
    S.recBusy = true;
    S.recording = null;
    recToken++;
    try {
      try { await invoke("set_hotkey_recording", { recording: false }); } catch (e) { /* ignore */ }
      if (cancelled) {
        closeModal();
        if (session.wizard) renderWizard();
        else { render(true); focusRecordButton(session.action); }
      }
    } finally {
      S.recBusy = false;
    }
  }
  // The Record button is replaced by the recording indicator while a session
  // runs, so focus is returned to the freshly rendered button explicitly.
  function focusRecordButton(action) {
    if (!action) return;
    const btn = $(`#view [data-click="record-hotkey"][data-action="${action}"]`);
    if (btn && typeof btn.focus === "function") btn.focus({ preventScroll: true });
  }
  async function finishRecording(chord) {
    if (!S.recording || S.recBusy) return;
    const session = S.recording;
    const { action, wizard } = session;
    S.recBusy = true;
    S.recording = null;
    const token = ++recToken;
    try {
      let result;
      try {
        result = await invoke("validate_hotkey", { action, chord });
      } catch (e) {
        result = { level: "unavailable", message: String(e), canonical: null };
      }
      try { await invoke("set_hotkey_recording", { recording: false }); } catch (e) { /* ignore */ }
      if (token !== recToken) return; // superseded by a newer recording session
      if (result.level !== "unavailable" && result.canonical) {
        setPath(S.settings, "hotkeys.bindings." + action, result.canonical);
        if (wizard) {
          // Keep both activation modes on the same key so switching Hold/Toggle never leaves a stale shortcut.
          const other = action === "hold_activate" ? "toggle_activate" : "hold_activate";
          setPath(S.settings, "hotkeys.bindings." + other, result.canonical);
        }
        // Persist first: conflict reports are computed by the backend from the
        // saved bindings, so refreshing them before the save shows stale notes.
        scheduleSettingsSave();
        await flushSettings();
        if (token !== recToken) return;
        if (getPath(S.settings, "hotkeys.bindings." + action) !== result.canonical) {
          // The save was rejected and rolled back; the save pipeline already showed the error.
          if (wizard && S.wizard) { renderWizard(); return; }
          closeModal();
          render(true);
          focusRecordButton(action);
          return;
        }
        await refreshReports(false);
      }
      if (wizard && S.wizard) {
        S.wizard.note = result.level === "unavailable" ? (localizeBackendText(result.message || "This shortcut cannot be used.")) : (result.message ? localizeBackendText(result.message) : null);
        renderWizard();
        return;
      }
      closeModal();
      render(true);
      focusRecordButton(action);
      if (result.level === "unavailable") {
        toast(localizeBackendText(result.message || "This shortcut cannot be used."), null, "warn");
      } else if (result.message) {
        toast(localizeBackendText(result.message), null, "info");
      } else {
        toast(tf("Shortcut set: {chord}", { chord: result.canonical || chord }));
      }
    } finally {
      S.recBusy = false;
    }
  }

  // -------------------------------------------------------------------------
  // VIEW: Appearance
  // -------------------------------------------------------------------------
  function accentContrastBadgeHtml() {
    const a = S.settings.appearance;
    const dark = isDarkTheme();
    const bg = a.theme === "custom" ? normHex(a.custom_surface) : dark ? "#142020" : "#FBFCF9";
    const ratio = contrastRatio(normHex(a.accent), bg);
    const ok = ratio >= 4.5;
    return `<span class="badge ${ok ? "ok" : "warn"}" data-accent-contrast>${ratio.toFixed(2)}:1 · ${esc(ok ? "AA" : t("Below AA", "Below AA"))}</span>`;
  }
  function contrastBadgeHtml() {
    const a = S.settings.appearance;
    const { minRatio } = customTextTokens(a.custom_background, a.custom_surface);
    const ok = minRatio >= 4.5;
    return `<span class="badge ${ok ? "ok" : "warn"}" data-contrast-badge>${minRatio.toFixed(2)}:1 · ${esc(ok ? "AA" : t("Below AA", "Below AA"))}</span>`;
  }
  function renderAppearance() {
    const a = S.settings.appearance;
    const mockBtns = ["select", "pen", "roundedRect", "highlighter", "eraser", "text", "sticky", "laser"].map((n, i) => `<span class="mbtn ${i === 1 ? "on" : ""}">${window.ic(n, 17)}</span>`).join("");
    const mock = `<div class="tb-mock ${a.toolbar_orientation === "vertical" ? "" : "vertical"}" aria-hidden="true">${mockBtns.slice(0, 120)}</div>`;
    const mockH = `<div class="tb-mock" aria-hidden="true">${["select", "pen", "roundedRect", "highlighter", "eraser", "text"].map((n, i) => `<span class="mbtn ${i === 1 ? "on" : ""}">${window.ic(n, 17)}</span>`).join("")}<span class="msep"></span><span class="mdot"></span></div>`;
    return `
      ${pageHead("Appearance", "The main window, the drawing toolbar and the floating panel share one visual language. Pick a theme or tune the details.")}
      <div class="section-label">Theme</div>
      <div class="card">
        ${rowHtml("Appearance", "System follows your Windows app theme. Custom lets you choose the window background and surface colours.", segHtml("appearance.theme", a.theme, [{ value: "light", label: "Light" }, { value: "dark", label: "Dark" }, { value: "system", label: "System" }, { value: "custom", label: "Custom" }]))}
        ${a.theme === "custom" ? `${rowHtml("Background", "Window background colour for the custom theme.", colorFieldHtml("appearance.custom_background"))}${rowHtml("Surface", "Colour of cards, rows and the toolbar preview surface.", colorFieldHtml("appearance.custom_surface"))}${rowHtml("Text contrast", "WCAG AA requires at least 4.5:1 for normal text. Luma automatically keeps secondary and tertiary labels above it on every theme surface.", contrastBadgeHtml())}` : ""}
        ${rowHtml("Accent colour", "Used for primary buttons, selection highlights, the overlay toolbar and selection handles.", `<div class="row-control" style="gap:12px">${swatchesHtml("appearance.accent", a.accent)}${colorFieldHtml("appearance.accent")}${accentContrastBadgeHtml()}<button type="button" class="chip" data-click="copy-text" data-text="${esc(a.accent)}" title="${esc(t("Copy", "Copy"))}" aria-label="${esc(t("Copy", "Copy"))}">${window.ic("copy", 12)}</button></div>`)}
      </div>
      <div class="section-label">Interface</div>
      <div class="card">
        ${rowHtml("Interface scale", "Scales the whole main window, including text and controls.", rangeHtml("appearance.ui_scale", { min: 0.85, max: 1.5, step: 0.01, mul: 100, suffix: "%", width: 180 }))}
        ${rowHtml("Icon scale", "Size of the glyphs on the overlay drawing toolbar.", rangeHtml("appearance.icon_scale", { min: 0.85, max: 1.3, step: 0.01, mul: 100, suffix: "%", width: 180 }))}
        ${rowHtml("Corner radius", "Roundness of cards, menus and the floating overlay toolbar.", rangeHtml("appearance.radius", { min: 0, max: 24, step: 1, suffix: " px", width: 180 }))}
        ${rowHtml("Animations", "Subtle fades, slides and hover transitions throughout the interface.", switchHtml("appearance.animations", a.animations))}
        ${rowHtml("Animation speed", "Multiplier for interface transitions. Lower is calmer, higher is brisker.", rangeHtml("appearance.animation_speed", { min: 0.5, max: 2, step: 0.05, mul: 100, suffix: "%", width: 180, disabled: !a.animations }))}
      </div>
      <div class="section-label">Overlay toolbar</div>
      <div class="card">
        ${rowHtml("Orientation", "Horizontal is a two-row bar docked near the top of the screen. Vertical is a compact two-column bar that suits side placement.", segHtml("appearance.toolbar_orientation", a.toolbar_orientation, [{ value: "horizontal", label: "Horizontal" }, { value: "vertical", label: "Vertical" }]))}
        ${rowHtml("Toolbar opacity", "Background opacity of the floating drawing toolbar.", rangeHtml("appearance.toolbar_opacity", { min: 0.55, max: 1, step: 0.01, mul: 100, suffix: "%", width: 180 }))}
        ${rowHtml("Quick actions button", "Show the Quick actions button in the toolbar. It opens one-click text style, font size, helper, selection and view actions.", switchHtml("appearance.toolbar_show_actions", a.toolbar_show_actions))}
        ${rowHtml("Font size controls on toolbar", "Show A− and A+ buttons directly on the toolbar to change the text size while you annotate.", switchHtml("appearance.toolbar_show_font_controls", a.toolbar_show_font_controls))}
        ${rowHtml("Toolbar position", "Drag the toolbar on screen to move it. Reset returns it to the top centre of your primary display.", `<button type="button" class="btn" data-click="reset-toolbar-pos">${window.ic("refresh", 15)} Reset position</button>`)}
        <div class="tb-preview">${a.toolbar_orientation === "vertical" ? mock : mockH}</div>
      </div>`;
  }

  // -------------------------------------------------------------------------
  // VIEW: Performance
  // -------------------------------------------------------------------------
  function renderPerformance() {
    const p = S.settings.performance;
    const r = S.runtime || {};
    return `
      ${pageHead("Performance", "Luma renders only when pixels change and sleeps completely while idle.")}
      <div class="section-label">Rendering</div>
      <div class="card">
        ${rowHtml("Performance mode", "Balances animation smoothness against CPU, GPU and battery use while the overlay is active. Changes apply immediately.", segHtml("performance.mode", p.mode || "balanced", [{ value: "energy_saver", label: t("Energy saver", "Energy saver") }, { value: "balanced", label: t("Balanced", "Balanced") }, { value: "max_performance", label: t("Maximum performance", "Maximum performance") }]), { className: "stack" })}
        ${rowHtml("Target frame rate", "Caps how often the overlay redraws while you draw and animates laser trails. Higher rates feel smoother on fast displays and cost more CPU.", segHtml("performance.target_fps", p.target_fps, [{ value: 30, label: t("30 fps", "30 fps") }, { value: 60, label: t("60 fps", "60 fps") }, { value: 120, label: t("120 fps", "120 fps") }, { value: 300, label: t("300 fps", "300 fps") }]))}
        ${rowHtml("Undo history", "How many undo steps each canvas (desktop and panel) keeps in memory. Scene snapshots are small vectors.", rangeHtml("performance.max_undo_steps", { min: 5, max: 2000, step: 5, suffix: t(" steps", " steps"), width: 180 }))}
        ${rowHtml("History memory", "Maximum memory budget for undo history per canvas. Older snapshots are evicted when the limit is reached.", rangeHtml("performance.history_memory_mb", { min: 8, max: 1024, step: 8, suffix: " MB", width: 180 }))}
      </div>
      <div class="section-label">Live diagnostics</div>
      <div class="card">
        <div class="stat-row">
          <div><div class="stat-v">${esc(p.mode === "energy_saver" ? t("Energy saver", "Energy saver") : p.mode === "max_performance" ? t("Maximum performance", "Maximum performance") : t("Balanced", "Balanced"))}</div><div class="stat-k">${esc(t("Performance mode", "Performance mode"))}</div></div>
          <div><div class="stat-v">${tf("{value} fps", { value: p.target_fps })}</div><div class="stat-k">Target frame rate</div></div>
          <div><div class="stat-v" data-live="frame-ms">${r.frame_ms ? r.frame_ms.toFixed(1) : "0.0"} ms</div><div class="stat-k">Last frame raster time</div></div>
          <div><div class="stat-v">${r.object_count || 0}</div><div class="stat-k">Objects on canvas</div></div>
          <div><div class="stat-v">${(r.active_monitors || []).length}</div><div class="stat-k">Active overlay surfaces</div></div>
        </div>
        <div class="stat-row">
          <div><div class="stat-v" data-live="perf-fps">${tf("{value} fps", { value: ((r.perf && r.perf.fps) || 0).toFixed(1) })}</div><div class="stat-k">Measured FPS</div></div>
          <div><div class="stat-v" data-live="perf-p50">${((r.perf && r.perf.frame_p50_ms) || 0).toFixed(2)} ms</div><div class="stat-k">Frame time p50</div></div>
          <div><div class="stat-v" data-live="perf-p95">${((r.perf && r.perf.frame_p95_ms) || 0).toFixed(2)} ms</div><div class="stat-k">Frame time p95</div></div>
          <div><div class="stat-v" data-live="perf-input">${((r.perf && r.perf.stroke_p50_ms) || 0).toFixed(2)} ms</div><div class="stat-k">Input to frame p50</div></div>
        </div>
        ${noteHtml("Idle profile: no timers run while the overlay is hidden. While drawing, only dirty frames are rasterised with <b>tiny-skia</b> (SIMD) and pushed straight to layered windows via <b>UpdateLayeredWindow</b>.", "", "gauge")}
      </div>`;
  }

  function quickExportHelpHtml() {
    const ctrl = `<span class="kbd">Ctrl</span>`;
    const plus = `<span class="keys"><span class="plus">+</span></span>`;
    const e = `<span class="kbd">E</span>`;
    // Keycaps are trusted HTML vars; the translated sentence itself is escaped.
    return tRich("While the overlay is active, {ctrl} {plus} {e} saves immediately with these settings. If “Selected region” is chosen but no region exists yet, it exports all displays.", null, { ctrl, plus, e });
  }

  // -------------------------------------------------------------------------
  // VIEW: Export
  // -------------------------------------------------------------------------
  function exportFormatMeta(e) {
    if (e.format === "jpeg") return tf("JPEG · quality {quality}", { quality: e.jpeg_quality });
    if (e.format === "bmp") return t("BMP · opaque", "BMP · opaque");
    return t(e.transparent_background ? "PNG · transparent" : "PNG · matte", e.transparent_background ? "PNG · transparent" : "PNG · matte");
  }
  function renderExport() {
    const e = S.settings.export;
    const scopeOpts = [{ value: "all_displays", label: "All displays" }, { value: "selected_region", label: "Selected region" }, { value: "panel_content", label: "Panel content" }];
    const fmtOpts = [{ value: "png", label: "PNG" }, { value: "jpeg", label: "JPEG" }, { value: "bmp", label: "BMP" }];
    const scalePresets = [0.5, 1, 2, 4];
    const reg = e.region;
    const selecting = S.runtime?.region_selecting;
    const preview = S.preview;
    const last = S.lastExport || null;
    const isJpeg = e.format === "jpeg";
    const isPng = e.format === "png";
    const opaque = !isPng;
    const formatMeta = exportFormatMeta(e);
    const scaleMeta = tf("{scale}× physical pixels", { scale: e.scale });
    // The preview <img> is created and filled via DOM (updatePreviewDom) so
    // its data URL never passes through HTML string interpolation (UI-25).
    const previewBody = "";
    return `
      ${pageHead("Export", "Save your annotations as a crisp PNG with transparency or a compact JPEG. Exports use physical pixels and respect multi-monitor layouts and DPI scaling.", statusPillHtml())}
      <div class="export-layout">
        <div>
          <div class="card">
            ${rowHtml("Format", "PNG keeps a transparent background, JPEG is compact and BMP is lossless. JPEG and BMP are always opaque and use the matte colour below.", segHtml("export.format", e.format, fmtOpts), { className: "stack" })}
            ${rowHtml("What to export", "All displays exports the full virtual desktop. Selected region crops to a rectangle you pick on screen. Panel content exports the floating panel's canvas.", segHtml("export.scope", e.scope, scopeOpts), { className: "stack" })}
            ${e.scope === "selected_region" ? `<div class="row stack">
              <div class="row-text"><div class="row-label">${esc(t("Region", "Region"))} <span class="badge">${esc(t("Desktop canvas px", "Desktop canvas px"))}</span></div><div class="row-desc">${reg ? `X ${Math.round(reg.x)} · Y ${Math.round(reg.y)} · ${Math.round(reg.width)} × ${Math.round(reg.height)} px` : esc(t("No region chosen yet. Drag a rectangle on screen, or type the coordinates.", "No region chosen yet. Drag a rectangle on screen, or type the coordinates."))}</div></div>
              <div class="row-control wide" style="justify-content:flex-start;gap:10px">
                <div class="input-group"><span aria-hidden="true">X</span> <input class="input num" type="number" aria-label="${esc(t("Region X", "Region X"))}" data-label="Region X" data-set="export.region.x" data-type="float" data-nullable="region" min="-100000" max="100000" value="${reg ? Math.round(reg.x) : 0}" ${reg ? "" : "disabled"}></div>
                <div class="input-group"><span aria-hidden="true">Y</span> <input class="input num" type="number" aria-label="${esc(t("Region Y", "Region Y"))}" data-label="Region Y" data-set="export.region.y" data-type="float" data-nullable="region" min="-100000" max="100000" value="${reg ? Math.round(reg.y) : 0}" ${reg ? "" : "disabled"}></div>
                <div class="input-group"><span aria-hidden="true">W</span> <input class="input num" type="number" aria-label="${esc(t("Region width", "Region width"))}" data-label="Region width" data-set="export.region.width" data-type="float" data-nullable="region" min="1" max="100000" value="${reg ? Math.round(reg.width) : 100}" ${reg ? "" : "disabled"}></div>
                <div class="input-group"><span aria-hidden="true">H</span> <input class="input num" type="number" aria-label="${esc(t("Region height", "Region height"))}" data-label="Region height" data-set="export.region.height" data-type="float" data-nullable="region" min="1" max="100000" value="${reg ? Math.round(reg.height) : 100}" ${reg ? "" : "disabled"}></div>
                ${selecting ? `<button type="button" class="btn danger" data-click="region-cancel">${window.ic("x", 15)} ${esc(t("Cancel selection", "Cancel selection"))}</button>` : `<button type="button" class="btn" data-click="region-begin">${window.ic("screenshot", 15)} ${esc(t(reg ? "Choose again on screen" : "Choose on screen", reg ? "Choose again on screen" : "Choose on screen"))}</button>`}
                ${reg && !selecting ? `<button type="button" class="btn ghost sm" data-click="clear-region">${esc(t("Clear", "Clear"))}</button>` : ""}
              </div>
            </div>` : ""}
            ${rowHtml("Resolution", "Scales the output pixels. 1× matches your physical screen pixels; 2× doubles both dimensions for print and Retina-sharp slides.", `<div class="row-control">${segHtml("export.scale", e.scale, scalePresets.map((v) => ({ value: v, label: v + "×" })))}<div class="input-group"><input class="input num" type="number" data-set="export.scale" data-type="float" min="0.25" max="4" step="0.25" value="${e.scale}">×</div></div>`, { className: "stack" })}
            ${isJpeg ? rowHtml("JPEG quality", "Higher quality keeps edges crisp at the cost of a larger file.", rangeHtml("export.jpeg_quality", { min: 40, max: 100, step: 1, suffix: "%", width: 220 }), { className: "stack" }) : ""}
            ${isPng ? rowHtml("PNG resolution", "Physical print resolution stored in the PNG metadata. It does not change the pixel dimensions.", segHtml("export.png_dpi", e.png_dpi, [{ value: 0, label: t("Off", "Off") }, { value: 72, label: "72" }, { value: 96, label: "96" }, { value: 150, label: "150" }, { value: 300, label: "300" }, { value: 600, label: "600" }]), { className: "stack" }) : ""}
            ${rowHtml("Transparent background", opaque ? "This format has no alpha channel. Every pixel is composited over the matte colour." : "Leave the background clear. Turn off to fill it with the matte colour below.", `<div class="row-control">${switchHtml("export.transparent_background", opaque ? false : e.transparent_background, opaque ? "disabled" : "")}<span class="opt-label">Matte</span>${colorFieldHtml("export.matte_color", t("Matte colour", "Matte colour"))}</div>`, { className: "stack" })}
          </div>
          <div class="card">
            ${rowHtml("File name template", "Tokens: {date}, {time}, {datetime}, {format}, {width}, {height}, {scale}. Leave the extension out — Luma adds it, strips forbidden characters and renames on collision.", `<input class="input" type="text" data-set="export.filename_template" data-type="string" maxlength="96" value="${esc(e.filename_template)}" spellcheck="false" style="width:100%">`, { className: "stack" })}
            ${rowHtml("Date subfolders", "Put exports into a YEAR/YEAR-MM-DD subfolder so long sessions stay organised.", switchHtml("export.date_subfolders", e.date_subfolders))}
            ${rowHtml("Save to folder", "Leave empty to use Pictures\\Luma Overlay. The file name follows the template above and never overwrites an existing file.", `<div class="row-control" style="gap:6px;width:100%"><input class="input" id="export-dir" style="flex:1;min-width:160px" type="text" data-set="export.directory" data-type="string" placeholder="${esc(S.boot.diagnostics.paths.default_export_dir)}" value="${esc(e.directory)}" spellcheck="false"><button type="button" class="btn" data-click="pick-folder">${window.ic("folder", 15)} Browse…</button><button type="button" class="btn ghost sm" data-click="default-folder">Default</button></div>`, { className: "stack" })}
            ${rowHtml("Reveal in Explorer after export", "Open File Explorer with the new image selected as soon as it is written.", switchHtml("export.open_folder_after_export", e.open_folder_after_export))}
            ${rowHtml("Watermark", "Burn a small caption strip into the bottom-right corner of exported images. Tokens: {date}, {time}, {datetime}.", `<div class="row-control" style="flex-wrap:wrap;gap:8px">${switchHtml("export.watermark_enabled", e.watermark_enabled)}<input class="input" type="text" data-set="export.watermark_text" data-type="string" maxlength="120" value="${esc(e.watermark_text)}" spellcheck="false" ${e.watermark_enabled ? "" : "disabled"} style="min-width:170px;max-width:230px" aria-label="${esc(t("Watermark", "Watermark"))}"></div>`, { className: "stack" })}
            ${rowHtml("Screenshot to clipboard", "Also put Screenshot region captures on the clipboard, ready to paste into a chat or document.", switchHtml("export.screenshot_copy_to_clipboard", e.screenshot_copy_to_clipboard))}
            <div class="card-head" style="padding-top:14px"><div class="card-title" style="font-size:13px">${esc(t("Quick export hotkey", "Quick export hotkey"))}</div><div class="card-sub">${quickExportHelpHtml()}</div></div>
          </div>
          <div class="btn-row" style="padding:2px 2px 0" id="export-actions">
            <button type="button" class="btn primary lg" data-click="export" ${S.exporting ? "disabled" : ""}>${S.exporting ? `<span class="spinner"></span> ${esc(t("Exporting…", "Exporting…"))}` : `${window.ic("export", 18)} ${esc(t(e.format === "png" ? "Export PNG" : e.format === "jpeg" ? "Export JPEG" : "Export BMP"))}`}</button>
            <button type="button" class="btn lg" data-click="copy-canvas">${window.ic("copy", 17)} ${esc(t("Copy image to clipboard", "Copy image to clipboard"))}</button>
            <button type="button" class="btn lg" data-click="copy-region">${window.ic("screenshot", 17)} ${esc(t("Copy region to clipboard", "Copy region to clipboard"))}</button>
            ${last ? `<button type="button" class="btn lg" data-click="reveal" data-path="${esc(last.path)}">${window.ic("folder", 17)} ${esc(t("Show in folder", "Show in folder"))}</button>` : ""}
          </div>
          ${S.exportError ? `<div class="note warn" style="margin:12px 0 0">${window.ic("warning", 16)}<div>${esc(S.exportError)}</div></div>` : ""}
          ${last ? `<div class="export-success" style="margin:12px 0 0"><span>${window.ic("check", 18)}</span><div class="es-text"><div class="es-title">${esc(tf("Exported {width} × {height} · {size}", { width: last.width, height: last.height, size: formatBytes(last.bytes_len) }))}</div><div class="es-path">${esc(last.path)}</div></div><button type="button" class="btn sm ghost" data-click="copy-text" data-text="${esc(last.path)}" title="${esc(t("Copy", "Copy"))}" aria-label="${esc(t("Copy", "Copy"))}">${window.ic("copy", 14)}</button><button type="button" class="btn sm" data-click="reveal" data-path="${esc(last.path)}">${esc(t("Reveal", "Reveal"))}</button></div>` : ""}
        </div>
        <div class="card preview-card">
          <div class="card-head" style="display:flex;align-items:center;justify-content:space-between;padding-bottom:0">
            <div><div class="card-title">Preview</div><div class="card-sub">Live render of the current export settings.</div></div>
            <button type="button" class="btn icon sm ghost" id="pv-refresh" title="${esc(t("Refresh preview", "Refresh preview"))}" aria-label="${esc(t("Refresh preview", "Refresh preview"))}" data-click="preview-refresh">${S.previewLoading ? '<span class="spinner"></span>' : window.ic("refresh", 15)}</button>
          </div>
          <div class="preview-stage" id="pv-stage">${previewBody}</div>
          <div class="preview-meta">
            <div><div class="meta-k">${esc(t("Output size", "Output size"))}</div><div class="meta-v" id="pv-dims">${preview ? tf("{w} × {h} px", { w: preview.export_width, h: preview.export_height }) : "—"}</div></div>
            <div><div class="meta-k">${esc(t("Estimated file size", "Estimated file size"))}</div><div class="meta-v" id="pv-size">${preview ? formatBytes(preview.estimated_bytes) : "—"}</div></div>
            <div><div class="meta-k">${esc(t("Format", "Format"))}</div><div class="meta-v" id="pv-format">${formatMeta}</div></div>
            <div><div class="meta-k">${esc(t("Scale", "Scale"))}</div><div class="meta-v" id="pv-scale">${scaleMeta}</div></div>
          </div>
        </div>
      </div>`;
  }

  // Preview requests are sequence-numbered (UI-21): a response that arrives
  // after the export settings changed is discarded, and requests are never
  // overlapped — the latest change wins.
  function schedulePreview(delay = 200) {
    if (S.view !== "export") return;
    S.previewSeq++;
    if (document.hidden || S.previewInFlight) { S.previewDirty = true; return; }
    clearTimeout(S.previewTimer);
    S.previewTimer = setTimeout(loadPreview, delay);
  }
  async function loadPreview() {
    if (S.view !== "export") return;
    if (S.previewInFlight) { S.previewDirty = true; return; }
    S.previewInFlight = true;
    S.previewDirty = false;
    const seq = ++S.previewSeq;
    S.previewLoading = true;
    S.previewError = null;
    updatePreviewDom();
    try {
      const p = await invoke("export_preview", { settings: clone(S.settings.export) });
      if (seq !== S.previewSeq) return; // stale: settings changed while the request was in flight
      S.preview = p;
      S.previewError = null;
    } catch (e) {
      if (seq !== S.previewSeq) return;
      S.previewError = localizeBackendText(String(e).replace(/^Error:\s*/, ""));
    } finally {
      S.previewInFlight = false;
      if (seq === S.previewSeq) {
        S.previewLoading = false;
        if (S.view === "export") updatePreviewDom();
      }
      if (S.view === "export" && S.previewDirty) {
        S.previewDirty = false;
        schedulePreview(120);
      }
    }
  }
  function updatePreviewDom() {
    const stage = $("#pv-stage");
    if (!stage) return;
    const e = S.settings.export;
    const preview = S.preview;
    stage.textContent = "";
    const addEmpty = (text) => {
      const div = document.createElement("div");
      div.className = "preview-empty";
      div.textContent = text;
      stage.appendChild(div);
      return div;
    };
    const spinner = () => {
      const sp = document.createElement("span");
      sp.className = "spinner";
      sp.style.color = "var(--accent)";
      return sp;
    };
    if (preview) {
      if (Core.isSafePreviewDataUrl(preview.data_url)) {
        const img = document.createElement("img");
        img.alt = t("Export preview", "Export preview");
        img.draggable = false;
        // DOM property assignment of a validated data: image URL only.
        img.src = preview.data_url;
        stage.appendChild(img);
      } else {
        addEmpty(t("No preview yet.", "No preview yet."));
      }
      if (S.previewLoading) {
        const loader = document.createElement("div");
        loader.className = "preview-loader";
        loader.appendChild(spinner());
        stage.appendChild(loader);
      }
    } else if (S.previewLoading) {
      const box = addEmpty(t("Preparing preview…", "Preparing preview…"));
      const sp = spinner();
      sp.style.display = "inline-block";
      sp.style.verticalAlign = "middle";
      sp.style.marginRight = "8px";
      box.prepend(sp);
    } else if (S.previewError) {
      addEmpty(S.previewError);
    } else {
      addEmpty(t("No preview yet.", "No preview yet."));
    }
    const d = $("#pv-dims"); if (d) d.textContent = preview ? tf("{w} × {h} px", { w: preview.export_width, h: preview.export_height }) : "—";
    const sz = $("#pv-size"); if (sz) sz.textContent = preview ? formatBytes(preview.estimated_bytes) : "—";
    const fmtMeta = exportFormatMeta(e);
    const f = $("#pv-format"); if (f) f.textContent = fmtMeta;
    const sc = $("#pv-scale"); if (sc) sc.textContent = tf("{scale}× physical pixels", { scale: e.scale });
    const btn = $("#pv-refresh");
    if (btn) {
      // Never disable the focused refresh button: repeated clicks are coalesced
      // by schedulePreview() while a request is in flight.
      btn.innerHTML = S.previewLoading ? '<span class="spinner"></span>' : window.ic("refresh", 15);
    }
  }

  async function doExport() {
    if (S.exporting) return;
    S.exporting = true;
    S.exportError = null;
    render(true);
    try {
      const dto = await invoke("export_now");
      S.lastExport = dto;
    } catch (e) {
      S.exportError = localizeBackendText(String(e).replace(/^Error:\s*/, ""));
    }
    S.exporting = false;
    if (S.view === "export") render(true);
  }

  // -------------------------------------------------------------------------
  // VIEW: Advanced
  // -------------------------------------------------------------------------
  // Plain-text diagnostics for support requests (mirrors the Advanced page).
  function diagnosticsText(d) {
    const p = (d && d.paths) || {};
    return [
      `Luma Overlay ${d.version} · ${d.os_version}`,
      `WebView2: ${d.webview2 || "not detected"}`,
      `DPI awareness: ${d.dpi_awareness || "?"}`,
      `Global hotkeys: ${d.hotkeys_available ? "available" : "unavailable"}`,
      `Autostart: ${d.autostart || "disabled"}${d.autostart_ok ? " (valid)" : ""}`,
      `Language: ${d.language || "system"} -> ${d.language_resolved || "?"}`,
      `Displays: ${(d.monitors || []).map((m) => monitorLabel(m)).join("; ") || "none"}`,
      `Fonts: ${d.fonts_count} families`,
      `Performance: ${perfSummary(d.perf)}`,
      `Config: ${p.config_file}`,
      `Logs: ${p.log_dir}`,
      `Sessions: ${p.sessions_dir}`,
      `Export: ${p.export_dir}`,
    ].join("\n");
  }
  function renderAdvanced() {
    const a = S.settings.advanced;
    const d = S.diagnostics || S.boot.diagnostics;
    const p = d.paths;
    const monitors = d.monitors || [];
    const copyChip = (value) => `<button type="button" class="chip copy-chip" data-click="copy-text" data-text="${esc(value)}" title="${esc(t("Copy", "Copy"))}" aria-label="${esc(t("Copy", "Copy"))}">${window.ic("copy", 12)}</button>`;
    const pathRow = (label, value) => `<dt>${esc(label)}</dt><dd class="mono">${esc(value || "—")}${copyChip(value || "")}</dd>`;
    return `
      ${pageHead("Advanced", "Diagnostics, logging and timing controls for troubleshooting. Defaults are safe for normal use.")}
      <div class="section-label">Logging</div>
      <div class="card">
        ${rowHtml("Log level", "More detailed levels help diagnose hotkey or rendering issues. Applies immediately to new log lines.", segHtml("advanced.log_level", a.log_level, [{ value: "error", label: "Error" }, { value: "warn", label: "Warn" }, { value: "info", label: "Info" }, { value: "debug", label: "Debug" }, { value: "trace", label: "Trace" }]))}
        ${rowHtml("Write log file", "Daily rotating log in the Luma data folder. Turning this off removes the file layer immediately.", switchHtml("advanced.log_to_file", a.log_to_file))}
      </div>
      <div class="section-label">Timing</div>
      <div class="card">
        ${rowHtml("Hotkey watchdog", "How often the keyboard state is reconciled with Windows. This recovers lost key-up events so Hold mode can never stay stuck. 0 disables polling — not recommended.", rangeHtml("advanced.hotkey_watchdog_ms", { min: 0, max: 250, step: 10, suffix: " ms", width: 180 }))}
        ${rowHtml("Window tracking interval", "Polling rate for Above-app mode while the overlay is active. Lower is smoother; 33 ms matches 30 fps target movement.", rangeHtml("advanced.window_tracking_interval_ms", { min: 16, max: 200, step: 1, suffix: " ms", width: 180 }))}
        ${rowHtml("Autosave interval", "How long Luma waits after the last change before writing the crash-recovery autosave. Shorter is safer, longer reduces disk writes.", rangeHtml("advanced.autosave_debounce_ms", { min: 500, max: 15000, step: 500, suffix: " ms", width: 180 }))}
      </div>
      <div class="section-label">Diagnostics</div>
      <div class="card">
        <dl class="kv">
          <dt>Version</dt><dd>${esc(d.version)} · ${esc(d.os_version)}${copyChip(`${d.version} · ${d.os_version}`)}</dd>
          <dt>Global hotkeys</dt><dd>${d.hotkeys_available ? `<span class="badge ok">${esc(t("Hook active", "Hook active"))}</span>` : `<span class="badge err">${esc(t("Unavailable in this session", "Unavailable in this session"))}</span>`}</dd>
          <dt>Autostart</dt><dd>${d.autostart ? `<span class="badge ${d.autostart_ok ? "ok" : "err"}">${d.autostart_ok ? esc(t("Valid", "Valid")) : esc(t("Stale", "Stale"))}</span> <span class="mono">${esc(d.autostart)}</span>` : `<span class="badge">${esc(t("Disabled", "Disabled"))}</span> <span class="mono">${esc(d.autostart_expected || "")}</span>`}</dd>
          <dt>WebView2</dt><dd>${d.webview2 ? esc(d.webview2) + copyChip(d.webview2) : `<span class="badge warn">${esc(t("Not detected", "Not detected"))}</span>`}</dd>
          <dt>DPI awareness</dt><dd>${esc(d.dpi_awareness || "—")}</dd>
          <dt>Storage</dt><dd>${d.portable ? `<span class="badge ok">${esc(t("Portable", "Portable"))}</span> ${esc(t("settings and logs live next to the executable", "settings and logs live next to the executable"))}` : esc(t("Installed profile (%APPDATA%)", "Installed profile (%APPDATA%)"))}</dd>
          <dt>Language</dt><dd>${esc(d.language || "system")} → ${esc(d.language_resolved || "—")}</dd>
          <dt>${esc(t("Displays", "Displays"))}</dt><dd>${monitors.map((m) => esc(monitorLabel(m))).join("<br>") || "—"}</dd>
          <dt>${esc(t("Fonts loaded", "Fonts loaded"))}</dt><dd>${esc(tf("{count} system families", { count: d.fonts_count }))}</dd>
          <dt>${esc(t("Performance", "Performance"))}</dt><dd data-live="perf-line">${esc(perfSummary(d.perf))}</dd>
          ${pathRow("Config file", p.config_file)}
          ${pathRow("Logs", p.log_dir)}
          ${pathRow("Sessions", p.sessions_dir || "")}
          ${pathRow("Export folder", p.export_dir)}
          <dt>Last export</dt><dd>${d.last_export ? `<button type="button" class="link-btn mono" data-click="reveal" data-path="${esc(d.last_export)}">${esc(d.last_export)}</button><button type="button" class="chip copy-chip" data-click="copy-text" data-text="${esc(d.last_export)}" title="${esc(t("Copy path", "Copy path"))}" aria-label="${esc(t("Copy path", "Copy path"))}">${window.ic("copy", 12)}</button>` : "None yet"}</dd>
          <dt>Last screenshot</dt><dd>${S.lastScreenshotPath ? `<button type="button" class="link-btn mono" data-click="reveal" data-path="${esc(S.lastScreenshotPath)}">${esc(S.lastScreenshotPath)}</button><button type="button" class="chip copy-chip" data-click="copy-text" data-text="${esc(S.lastScreenshotPath)}" title="${esc(t("Copy path", "Copy path"))}" aria-label="${esc(t("Copy path", "Copy path"))}">${window.ic("copy", 12)}</button>` : "None yet"}</dd>
        </dl>
        <div class="btn-row">
          <button type="button" class="btn" data-click="open-folder" data-kind="config">${window.ic("folder", 15)} Open config folder</button>
          <button type="button" class="btn" data-click="open-folder" data-kind="logs">${window.ic("folder", 15)} Open logs folder</button>
          <button type="button" class="btn" data-click="open-folder" data-kind="sessions">${window.ic("folder", 15)} Open sessions folder</button>
          <button type="button" class="btn" data-click="open-log-file">${window.ic("external", 15)} Open log file</button>
          <button type="button" class="btn" data-click="collect-report">${window.ic("download", 15)} Collect report</button>
          <button type="button" class="btn" data-click="copy-diagnostics">${window.ic("copy", 15)} ${esc(t("Copy diagnostics", "Copy diagnostics"))}</button>
          <button type="button" class="btn" data-click="reload-ui">${window.ic("refresh", 15)} ${esc(t("Reload interface", "Reload interface"))}</button>
          <button type="button" class="btn" data-click="whats-new">${window.ic("info", 15)} ${esc(t("What's new", "What's new"))}</button>
        </div>
      </div>
      <div class="section-label">${esc(t("selfcheck.title", "Self-check"))}</div>
      <div class="card">
        <div class="row">
          <div class="row-text"><div class="row-label">${esc(t("check.title", "Installation self-check"))}</div><div class="row-desc">Verifies the keyboard hook, WebView2 runtime, autostart entry, writable config folder, hotkey conflicts, fonts and DPI awareness. The report is also written to the log folder.</div></div>
          <div class="row-control"><button type="button" class="btn primary" data-click="run-selfcheck" ${S.selfChecking ? "disabled" : ""}>${S.selfChecking ? '<span class="spinner"></span>' : window.ic("gauge", 15)} ${esc(t("selfcheck.run", "Run self-check"))}</button></div>
        </div>
        ${S.selfcheck ? renderSelfCheckReport(S.selfcheck) : ""}
      </div>
      <div class="section-label">${esc(t("Settings profile", "Settings profile"))}</div>
      <div class="card">
        ${rowHtml("Settings profile", "Save every preference into a JSON profile and load it on another PC, or import a colleague's setup. Drawings and exported files are not included.", `<div class="row-control"><button type="button" class="btn" data-click="export-profile">${window.ic("download", 15)} ${esc(t("Export profile…", "Export profile…"))}</button><button type="button" class="btn" data-click="import-profile">${window.ic("folder", 15)} ${esc(t("Import profile…", "Import profile…"))}</button></div>`, { className: "stack" })}
      </div>
      <div class="section-label">Reset</div>
      <div class="card">
        ${rowHtml("Reset all settings", "Restore every preference to its factory default. Drawings on the canvas are not affected. This cannot be undone.", `<button type="button" class="btn danger" data-click="open-reset-modal">Reset all settings…</button>`)}
      </div>`;
  }

  // -------------------------------------------------------------------------
  // Toasts & modal
  // -------------------------------------------------------------------------
  // Toasts (UI-23): warnings/errors are announced as alerts and stay until
  // dismissed; info toasts pause their timer while hovered or focused and
  // their text can be selected and copied.
  function toast(message, path = null, kind = "info") {
    const stack = $("#toasts");
    if (!stack) return;
    const isAlert = kind === "warn" || kind === "error";
    const el = document.createElement("div");
    el.className = `toast ${isAlert ? "warn" : ""}`.trim();
    if (isAlert) el.setAttribute("role", "alert");
    // Already localized via t()/localizeBackendText; never re-translate.
    el.setAttribute("data-no-i18n", "");
    const localized = localizeBackendText(message);
    el.innerHTML = `<span class="t-ico">${window.ic(isAlert ? "warning" : "check", 16)}</span><span class="t-msg">${esc(localized)}</span>${path ? `<button type="button" class="t-btn" data-toast-reveal="${esc(path)}">${esc(t("Show", "Show"))}</button>` : ""}<button type="button" class="t-x" aria-label="${esc(t("Dismiss", "Dismiss"))}">${window.ic("x", 13)}</button>`;
    stack.appendChild(el);
    let timer = null;
    let remaining = path ? 6500 : 4200;
    let startedAt = 0;
    let closed = false;
    const remove = () => {
      if (closed) return;
      closed = true;
      clearTimeout(timer);
      timer = null;
      el.classList.add("out");
      setTimeout(() => el.remove(), 240);
    };
    const start = () => {
      if (closed || isAlert || timer != null) return;
      startedAt = Date.now();
      timer = setTimeout(remove, remaining);
    };
    const pause = () => {
      if (closed || isAlert || timer == null) return;
      clearTimeout(timer);
      timer = null;
      remaining = Math.max(800, remaining - (Date.now() - startedAt));
    };
    el.querySelector(".t-x")?.addEventListener("click", remove);
    el.querySelector("[data-toast-reveal]")?.addEventListener("click", (e) => {
      try { invoke("reveal_path", { path: e.currentTarget.dataset.toastReveal }); } catch (_) {}
    });
    if (!isAlert) {
      el.addEventListener("mouseenter", pause);
      el.addEventListener("mouseleave", start);
      el.addEventListener("focusin", pause);
      el.addEventListener("focusout", (e) => { if (!el.contains(e.relatedTarget)) start(); });
    }
    while (stack.children.length > 4) stack.firstElementChild.remove();
    start();
  }

  function modalOpen() { return !!S.modal; }
  // ---- Modal focus management (keyboard / screen-reader accessibility) ----
  function modalFocusables(root) {
    const sel = 'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
    return $$(sel, root).filter((el) => el.tabIndex >= 0 && el.getClientRects().length > 0);
  }
  function rememberModalFocus() {
    if (S.modalReturnFocus && document.contains(S.modalReturnFocus)) return;
    const active = document.activeElement;
    S.modalReturnFocus = active && active !== document.body ? active : null;
  }
  function restoreModalFocus() {
    const target = S.modalReturnFocus;
    S.modalReturnFocus = null;
    if (target && document.contains(target) && typeof target.focus === "function") target.focus();
    else { const view = $("#view"); if (view) view.focus(); }
  }
  function setShellInert(on) {
    const shell = $("#shell");
    if (shell) shell.inert = !!on;
  }
  function mountModal(root, html) {
    if (!S.modal) rememberModalFocus();
    S.modal = true;
    root.innerHTML = html;
    localizeTree(root);
    setShellInert(true);
    if (!root.contains(document.activeElement)) {
      const preferred = root.querySelector("[data-autofocus]");
      const target = preferred || modalFocusables(root)[0] || root.querySelector('[role="dialog"]');
      if (target && typeof target.focus === "function") target.focus();
    }
  }
  function unmountModal() {
    S.modal = false;
    const root = $("#modal-root");
    if (root) root.innerHTML = "";
    setShellInert(false);
    restoreModalFocus();
  }
  function openModal(html) {
    const root = $("#modal-root");
    if (!root) return;
    mountModal(root, `<div class="modal-backdrop" data-modal-backdrop>${html}</div>`);
  }
  function closeModal() {
    S.palette = null;
    S.wizard = null;
    S.pendingConfirm = null;
    unmountModal();
    // Apply a runtime-state change that arrived while the modal was open.
    if (S.runtimePendingRender && S.settings && !S.recording && !S.exporting) render(true);
  }
  // Generic confirmation dialog for destructive actions (UI-22). The default
  // focus lands on Cancel so a stray Enter never confirms a deletion.
  function openConfirmModal({ action, payload = {}, title, body, confirmLabel, danger = true }) {
    S.pendingConfirm = { action, payload: clone(payload) };
    openModal(`<div class="modal" role="dialog" aria-modal="true" aria-labelledby="confirm-title">
      <h2 id="confirm-title">${esc(title)}</h2>
      <p>${esc(body)}</p>
      <div class="modal-actions"><button type="button" class="btn" data-autofocus data-click="close-modal">${esc(t("Cancel", "Cancel"))}</button><button type="button" class="btn ${danger ? "danger" : ""}" data-click="confirm-action">${esc(confirmLabel)}</button></div>
    </div>`);
  }
  function openResetModal() {
    openModal(`<div class="modal" role="dialog" aria-modal="true" aria-labelledby="reset-title">
      <h2 id="reset-title">${esc(t("Reset all settings?", "Reset all settings?"))}</h2>
      <p>${esc(t("Every preference — hotkeys, drawing defaults, overlay and export options — returns to its factory value. Your drawings and exported files are left untouched.", "Every preference — hotkeys, drawing defaults, overlay and export options — returns to its factory value. Your drawings and exported files are left untouched."))}</p>
      <p>${esc(t("Saved tool presets are kept.", "Saved tool presets are kept."))}</p>
      <div class="modal-actions"><button type="button" class="btn" data-click="close-modal">${esc(t("Cancel", "Cancel"))}</button><button type="button" class="btn danger" data-click="confirm-reset">${esc(t("Reset everything", "Reset everything"))}</button></div>
    </div>`);
  }

  // -------------------------------------------------------------------------
  // 1.0.1: Localization actions, first-run wizard, command palette,
  // sessions, self-check, colour formats and text-to-shape DSL
  // -------------------------------------------------------------------------
  function activeHotkeyAction() {
    return S.settings && S.settings.overlay.activation_mode === "toggle" ? "toggle_activate" : "hold_activate";
  }

  async function refreshI18n() {
    try {
      const b = await invoke("get_i18n");
      if (b) {
        S.i18n = b.messages || {};
        S.lang = b.resolved || S.lang;
        S.langSetting = b.language || S.langSetting;
        S.languages = b.languages || S.languages;
        if (S.boot) S.boot.i18n = b;
        S.navSig = null; // navigation labels depend on the active language
      }
    } catch (e) { /* keep previous table */ }
  }

  // Both helpers funnel through the serialized save queue (UI-05): they wait
  // for the save to settle (rollback included) before re-reading state.
  async function applyLanguage(code) {
    setPath(S.settings, "general.ui_language", code);
    markSettingsEdited();
    scheduleSettingsSave();
    await flushSettings();
    await refreshI18n();
    applyTheme();
    applyResponsiveLayout();
    render(true);
  }

  async function applySettingNow(path, value) {
    setPath(S.settings, path, value);
    markSettingsEdited();
    applyTheme();
    applyResponsiveLayout();
    scheduleSettingsSave();
    await flushSettings();
    applyTheme();
    return S.settings;
  }

  // ---- First-run wizard ----------------------------------------------------
  function openWizard() {
    if (S.recording) stopRecording(true);
    S.palette = null;
    S.wizard = { step: 0, note: null };
    renderWizard();
  }
  async function closeWizard(markDone) {
    const wasDone = !!S.settings.general.first_run_done;
    S.wizard = null;
    S.pendingConfirm = null;
    unmountModal();
    if (markDone && !wasDone) {
      setPath(S.settings, "general.first_run_done", true);
      markSettingsEdited();
      scheduleSettingsSave();
      await flushSettings();
    }
    render(true);
  }
  function wizardDots(step) {
    let h = `<div class="wizard-dots">`;
    for (let i = 0; i < 4; i++) h += `<span class="wizard-dot ${i === step ? "on" : i < step ? "done" : ""}"></span>`;
    return h + `<span class="wizard-count">${step + 1} / 4</span></div>`;
  }
  function renderWizard() {
    if (!S.wizard) return;
    const w = S.wizard;
    const s = S.settings;
    const root = $("#modal-root");
    if (!root) return;
    const step = w.step;
    let body = "";
    if (step === 0) {
      const cur = s.general.ui_language || "system";
      const opts = [{ code: "system", name: t("language.system", "System language") }].concat((S.languages || []).map((l) => ({ code: l.code, name: l.name })));
      body = `<h2>${esc(t("wizard.language_q", "Choose your language"))}</h2>
        <div class="lang-grid wizard-lang" role="radiogroup" aria-label="${esc(t("wizard.language_q", "Choose your language"))}">${opts.map((o) => `<button type="button" role="radio" aria-checked="${cur === o.code}" class="lang-card ${cur === o.code ? "on" : ""}" data-click="wizard-language" data-lang="${esc(o.code)}"><span class="lang-name">${esc(o.name)}</span><span class="lang-code">${esc(o.code === "system" ? t("language.system", "System language") : o.code)}</span>${cur === o.code ? `<span class="lang-check">${window.ic("check", 15)}</span>` : ""}</button>`).join("")}</div>`;
    } else if (step === 1) {
      const mode = s.overlay.activation_mode;
      const action = activeHotkeyAction();
      const chord = s.hotkeys.bindings[action] || "";
      const rec = S.recording && S.recording.wizard;
      body = `<h2>${esc(t("wizard.activation_q", "How should the overlay open?"))}</h2>
        <div class="wizard-modes">
          <button type="button" class="wizard-mode ${mode === "hold" ? "on" : ""}" aria-pressed="${mode === "hold"}" data-click="wizard-mode" data-mode="hold"><span class="wm-title">${esc(t("wizard.hold", "Hold to draw"))}</span><span class="wm-desc">${esc(t("wizard.hold_desc", ""))}</span></button>
          <button type="button" class="wizard-mode ${mode === "toggle" ? "on" : ""}" aria-pressed="${mode === "toggle"}" data-click="wizard-mode" data-mode="toggle"><span class="wm-title">${esc(t("wizard.toggle", "Press to toggle"))}</span><span class="wm-desc">${esc(t("wizard.toggle_desc", ""))}</span></button>
        </div>
        <div class="wizard-hotkey"><span class="wh-label">${esc(t("wizard.hotkey", "Shortcut"))}</span>${keysHtml(chord)}<button type="button" class="btn sm ${rec ? "danger" : ""}" data-click="wizard-record">${window.ic(rec ? "stop" : "record", 14)} ${esc(rec ? t("wizard.press_keys", "Press keys…") : t("wizard.record", "Record shortcut"))}</button></div>
        ${w.note ? `<div class="note warn" style="margin-top:12px">${window.ic("warning", 15)}<div>${esc(w.note)}</div></div>` : ""}`;
    } else if (step === 2) {
      const on = !!s.general.launch_at_startup;
      body = `<h2>${esc(t("wizard.autostart_q", "Start Luma with Windows?"))}</h2>
        <p class="wizard-desc">${esc(t("wizard.autostart_desc", ""))}</p>
        <div class="wizard-toggle-row">
          <button type="button" class="wizard-choice ${on ? "on" : ""}" aria-pressed="${on}" data-click="wizard-autostart" data-on="1">${window.ic("check", 15)} ${esc(t("wizard.on", "On"))}</button>
          <button type="button" class="wizard-choice ${!on ? "on" : ""}" aria-pressed="${!on}" data-click="wizard-autostart" data-on="0">${esc(t("wizard.off", "Off"))}</button>
        </div>`;
    } else {
      const chord = s.hotkeys.bindings[activeHotkeyAction()] || "F1";
      const rows = [["hold_activate", t("Hold to draw", "Hold to draw")], ["toggle_activate", t("Toggle drawing", "Toggle drawing")], ["toggle_click_through", t("Click-through (F3)", "Click-through (F3)")], ["cycle_mouse_mode", t("Cycle mouse modes", "Cycle mouse modes")], ["undo", t("Undo", "Undo")], ["export_quick", t("Quick export", "Quick export")]]
        .map(([id, label]) => `<div class="cheat-row"><span>${esc(label)}</span>${keysHtml(s.hotkeys.bindings[id] || "")}</div>`).join("");
      const parts = t("wizard.done_desc", "Press {key} over any app to start.").split("{key}");
      body = `<h2>${esc(t("wizard.done_title", "You're ready to draw"))}</h2>
        <p class="wizard-desc">${esc(parts[0] || "")} <span class="keys"><span class="kbd">${esc(chord)}</span></span> ${esc(parts[1] || "")}</p>
        <div class="cheat-sheet">${rows}</div>`;
    }
    const isLast = step === 3;
    mountModal(root, `<div class="modal-backdrop wizard-backdrop"><div class="modal wizard" role="dialog" aria-modal="true" aria-label="${esc(t("wizard.title", "Welcome to Luma Overlay"))}">
      <div class="wizard-head"><div class="wizard-brand"><span class="wizard-logo">${window.ic("logo", 27)}</span><div><div class="wizard-title">${esc(t("wizard.title", "Welcome to Luma Overlay"))}</div><div class="wizard-sub">Luma Overlay · v${esc(S.boot?.diagnostics?.version || "")}</div></div></div>${wizardDots(step)}</div>
      <div class="wizard-body">${body}</div>
      <div class="wizard-foot">
        <button type="button" class="btn ghost" data-click="wizard-skip">${esc(t("wizard.skip", "Skip setup"))}</button>
        <div class="wizard-nav">
          ${step > 0 ? `<button type="button" class="btn" data-click="wizard-back">${esc(t("wizard.back", "Back"))}</button>` : ""}
          ${isLast
            ? `<button type="button" class="btn" data-click="wizard-finish">${esc(t("wizard.finish", "Finish"))}</button><button type="button" class="btn primary" data-autofocus data-click="wizard-start">${window.ic("play", 15)} ${esc(t("wizard.start", "Start drawing"))}</button>`
            : `<button type="button" class="btn primary" data-autofocus data-click="wizard-next">${esc(t("wizard.next", "Continue"))}</button>`}
        </div>
        <div class="wizard-hint">${esc(t("Esc or Back returns one step · Skip setup closes the wizard", "Esc or Back returns one step · Skip setup closes the wizard"))}</div>
      </div>
    </div></div>`);
  }

  // ---- Command palette -----------------------------------------------------
  function loadPaletteHistory() {
    try {
      const raw = localStorage.getItem("luma.palette.history");
      const arr = raw ? JSON.parse(raw) : [];
      S.paletteHistory = Array.isArray(arr) ? arr.filter((x) => typeof x === "string").slice(0, 10) : [];
    } catch (e) { S.paletteHistory = []; }
  }
  function savePaletteHistory() {
    try { localStorage.setItem("luma.palette.history", JSON.stringify(S.paletteHistory.slice(0, 10))); } catch (e) { /* ignore */ }
  }
  function paletteCommands() {
    const cmds = [];
    const add = (id, group, label, hint, run) => cmds.push({ id, group, label, hint: hint || "", run });
    const gNav = t("palette.group_navigate", "Go to");
    const gAct = t("palette.group_actions", "Actions");
    const gTools = t("palette.group_tools", "Tools");
    const gModes = t("palette.group_modes", "Mouse modes");
    const gLang = t("nav.language", "Language");
    NAV.forEach((sec) => sec.items.forEach((it) => add("nav:" + it.id, gNav, viewLabel(it.id), "", () => navigateTo(it.id))));
    add("act:toggle", gAct, t("palette.act_toggle", "Start / stop drawing"), "F1", () => invoke("toggle_active"));
    add("act:export", gAct, t("palette.act_export", "Export now"), "Ctrl+E", () => runQuickExport());
    add("act:copy-canvas", gAct, t("Copy image to clipboard", "Copy image to clipboard"), "Ctrl+Shift+C", () => copyCanvasImage());
    add("act:shapes", gAct, t("Insert shape…", "Insert shape…"), "", () => openShapesModal());
    add("act:straighten", gAct, t("Straighten", "Straighten"), "", () => runSelectionAction("straighten"));
    add("act:copy-region", gAct, t("Copy region to clipboard", "Copy region to clipboard"), "", () => invoke("copy_region_to_clipboard"));
    add("act:insert-image-file", gAct, t("Image from file…", "Image from file…"), "", () => insertImageFromFile());
    add("act:insert-clipboard-image", gAct, t("Paste image", "Paste image"), "Ctrl+V", () => insertClipboardImage());
    add("act:history", gAct, t("History…", "History…"), "", () => openHistoryModal());
    add("act:whats-new", gAct, t("What's new", "What's new"), "", () => openWhatsNew());
    ["align_left", "align_center", "align_right", "align_top", "align_middle", "align_bottom", "distribute_horizontal", "distribute_vertical", "bring_forward", "send_backward"].forEach((action) => {
      const label = SELECTION_ACTION_LABELS[action];
      add("act:" + action, gAct, t(label, label), "", () => runSelectionAction(action));
    });
    add("act:cheatsheet", gAct, t("Shortcut cheat sheet", "Shortcut cheat sheet"), "", () => openCheatsheetModal());
    add("act:export-profile", gAct, t("Export profile…", "Export profile…"), "", () => exportSettingsProfile());
    add("act:import-profile", gAct, t("Import profile…", "Import profile…"), "", () => importSettingsProfile());
    add("act:backdrop", gAct, t("Cycle background mode", "Cycle background mode"), "", () => cycleBackdrop());
    add("act:selfcheck", gAct, t("palette.act_selfcheck", "Run self-check"), "", () => runSelfCheck(true));
    add("act:save-session", gAct, t("palette.act_save_session", "Save session"), "", () => saveSessionNow());
    add("act:sessions", gAct, t("Open saved sessions…", "Open saved sessions…"), "", () => openSessionsModal());
    add("act:dsl", gAct, t("palette.act_dsl", "Create shapes from text…"), "", () => openDslModal());
    add("act:wizard", gAct, t("Open setup wizard", "Open setup wizard"), "", () => openWizard());
    add("act:theme:light", gAct, t("Theme: Light", "Theme: Light"), "", () => applySettingNow("appearance.theme", "light").then(() => render(true)));
    add("act:theme:dark", gAct, t("Theme: Dark", "Theme: Dark"), "", () => applySettingNow("appearance.theme", "dark").then(() => render(true)));
    add("act:theme:system", gAct, t("Theme: System", "Theme: System"), "", () => applySettingNow("appearance.theme", "system").then(() => render(true)));
    add("act:reset-toolbar", gAct, t("Reset toolbar position", "Reset toolbar position"), "", () => applySettingNow("appearance.toolbar_position", null).then(() => render(true)));
    add("act:open-config", gAct, t("Open config folder", "Open config folder"), "", () => invoke("open_app_folder", { kind: "config" }));
    add("act:open-logs", gAct, t("Open logs folder", "Open logs folder"), "", () => invoke("open_app_folder", { kind: "logs" }));
    add("act:open-sessions-dir", gAct, t("Open sessions folder", "Open sessions folder"), "", () => invoke("open_app_folder", { kind: "sessions" }));
    add("act:open-export-dir", gAct, t("Open export folder", "Open export folder"), "", () => invoke("open_app_folder", { kind: "export" }));
    TOOLS.forEach((tool) => add("tool:" + tool.id, gTools, t(tool.label, tool.label), tool.group, () => applySettingNow("drawing.tool", tool.id).then(() => render(true))));
    MOUSE_MODES.forEach((m) => add("mode:" + m.id, gModes, t(m.label, m.label), "", () => applyMouseMode(m.id)));
    add("lang:system", gLang, t("language.system", "System language"), t("nav.language", "Language"), () => applyLanguage("system"));
    (S.languages || []).forEach((l) => add("lang:" + l.code, gLang, l.name, l.code, () => applyLanguage(l.code)));
    return cmds;
  }
  // fuzzyScore comes from core.js (tested by node --test ui/tests).
  function paletteResults(query) {
    return window.LumaCore.rankCommands(paletteCommands(), query, S.paletteHistory);
  }
  function closePalette() {
    S.palette = null;
    unmountModal();
  }
  function openPalette() {
    if (!S.settings || S.wizard) return;
    if (S.recording) stopRecording(true);
    S.palette = { query: "", index: 0 };
    const root = $("#modal-root");
    if (!root) return;
    mountModal(root, `<div class="modal-backdrop palette-backdrop" data-palette-backdrop><div class="palette" role="dialog" aria-modal="true" aria-label="${esc(t("palette.title", "Command palette"))}">
      <div class="palette-input-row">${window.ic("search", 18)}<input id="palette-input" class="palette-input" type="text" spellcheck="false" autocomplete="off" role="combobox" aria-expanded="true" aria-controls="palette-list" aria-autocomplete="list" placeholder="${esc(t("palette.placeholder", "Type a command…"))}"></div>
      <div id="palette-list" class="palette-list" role="listbox"></div>
      <div class="palette-foot"><span>${esc(t("palette.hint", "↑↓ navigate · Enter run · Esc close"))}</span><span id="palette-count" class="palette-count" aria-live="polite"></span></div>
    </div></div>`);
    const input = $("#palette-input");
    if (input) {
      input.focus();
      input.addEventListener("input", () => {
        if (S.palette) { S.palette.query = input.value; S.palette.index = 0; updatePaletteList(); }
      });
    }
    updatePaletteList();
  }
  function paletteRun(id) {
    const cmd = paletteCommands().find((c) => c.id === id);
    closePalette();
    if (!cmd) return;
    S.paletteHistory = [id, ...S.paletteHistory.filter((x) => x !== id)].slice(0, 10);
    savePaletteHistory();
    Promise.resolve().then(() => cmd.run()).catch((e) => toast(String(e?.message || e), null, "warn"));
  }
  function updatePaletteList() {
    const list = $("#palette-list");
    if (!list || !S.palette) return;
    const res = paletteResults(S.palette.query);
    if (S.palette.index >= res.length) S.palette.index = Math.max(0, res.length - 1);
    if (!res.length) {
      list.innerHTML = `<div class="palette-empty">${window.ic("search", 18)}<span>${esc(t("palette.empty", "No matching commands"))}</span></div>`;
      return;
    }
    let html = "";
    res.forEach((c, i) => {
      const on = i === S.palette.index;
      // Roving focus lives on the combobox input (aria-activedescendant); the
      // options themselves are not Tab stops (UI-11).
      html += `<button type="button" role="option" tabindex="-1" id="palette-opt-${i}" aria-selected="${on}" class="palette-item ${on ? "on" : ""}" data-click="palette-run" data-id="${esc(c.id)}"><span class="pi-label">${esc(c.label)}</span><span class="pi-group">${esc(c.group)}${c.hint ? ` · ${esc(c.hint)}` : ""}</span></button>`;
    });
    list.innerHTML = html;
    localizeTree(list);
    const count = $("#palette-count");
    if (count) count.textContent = res.length ? `${res.length} / ${paletteCommands().length} · #${S.palette.index + 1}` : `0 / ${paletteCommands().length}`;
    const input = $("#palette-input");
    if (input) {
      if (res.length) input.setAttribute("aria-activedescendant", `palette-opt-${S.palette.index}`);
      else input.removeAttribute("aria-activedescendant");
    }
    const sel = list.querySelector(".palette-item.on");
    if (sel && sel.scrollIntoView) sel.scrollIntoView({ block: "nearest" });
  }

  // ---- Sessions, recovery & quick export -----------------------------------
  async function runQuickExport() {
    if (S.exporting) return; // one export at a time, shared with the Export button (UI-21)
    S.exporting = true;
    let ok = false;
    try {
      const dto = await invoke("export_now");
      S.lastExport = dto;
      ok = true;
      toast(tf("Exported {width} × {height} · {path}", { width: dto.width, height: dto.height, path: dto.path }));
    } catch (e) {
      toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn");
    } finally {
      S.exporting = false;
    }
    if (ok && S.view === "export") render(true);
  }
  async function copyCanvasImage() {
    try {
      const [w, h] = await invoke("copy_canvas_image");
      toast(tf("Copied {width} × {height} image to clipboard", { width: w, height: h }));
    } catch (e) { toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn"); }
  }
  function objectCountLabel(n) {
    return tf("{n} object(s)", { n: Number(n) || 0 });
  }

  async function saveSessionNow() {
    try {
      const meta = await invoke("save_session");
      toast(tf("Session saved · {objects} · {file}", {
        objects: objectCountLabel(meta.desktop_objects + meta.panel_objects),
        file: meta.file_name,
      }));
    } catch (e) { toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn"); }
  }
  function fmtDateTime(ms) {
    if (!ms) return "—";
    try {
      // Format with the app's resolved UI language, not the WebView system locale.
      const code = S.lang || S.boot?.i18n?.resolved || "en";
      return new Date(ms).toLocaleString(code);
    } catch (e) { return "—"; }
  }
  async function openSessionsModal() {
    let list = [];
    try { list = (await invoke("list_sessions")) || []; } catch (e) { toast(String(e?.message || e), null, "warn"); }
    const rows = list.length
      ? list.map((m) => `<div class="session-item"><div class="si-main"><div class="si-name" data-no-i18n>${esc(m.name || t("Session", "Session"))}</div><div class="si-meta">${esc(m.file_name)} · ${esc(objectCountLabel(m.desktop_objects + m.panel_objects))} · ${esc(fmtDateTime(m.saved_at_unix_ms))} · ${esc(formatBytes(m.bytes))}</div></div><div class="si-actions"><button type="button" class="btn sm primary" data-click="load-session" data-path="${esc(m.path)}">${window.ic("download", 14)} ${esc(t("Load", "Load"))}</button><button type="button" class="btn sm ghost" data-click="delete-session" data-path="${esc(m.path)}" title="${esc(t("Delete session", "Delete session"))}" aria-label="${esc(t("Delete session", "Delete session"))}">${window.ic("trash", 14)}</button></div></div>`).join("")
      : `<div class="session-empty">${esc(t("No saved sessions yet. Use “Save session” to store both canvases as a .luma file.", "No saved sessions yet. Use “Save session” to store both canvases as a .luma file."))}</div>`;
    openModal(`<div class="modal wide" role="dialog" aria-modal="true" aria-labelledby="sessions-title"><h2 id="sessions-title">${esc(t("Saved sessions", "Saved sessions"))}</h2><p>${esc(t("Each .luma file stores both canvases (desktop and floating panel) with shapes, text, sticky notes, views and IDs. Loading can be undone on each canvas.", "Each .luma file stores both canvases (desktop and floating panel) with shapes, text, sticky notes, views and IDs. Loading can be undone on each canvas."))}</p><div class="session-list">${rows}</div><div class="modal-actions"><button type="button" class="btn ghost" data-click="open-folder" data-kind="sessions">${window.ic("folder", 15)} ${esc(t("Sessions folder", "Sessions folder"))}</button><span class="grow"></span><button type="button" class="btn primary" data-click="save-session">${window.ic("download", 15)} ${esc(t("Save current session", "Save current session"))}</button><button type="button" class="btn" data-click="close-modal">${esc(t("Close", "Close"))}</button></div></div>`);
  }
  function settingsRecoveryBannerHtml() {
    if (!S.settingsRecovered) return "";
    const backup = S.settingsRecovered.backup || "";
    const backupLine = backup ? " " + tf("Backup: {path}", { path: backup }) : "";
    return `<div class="recovery-banner settings-recovery-banner" role="status">${window.ic("warning", 18)}<div class="rb-text"><b>${esc(t("Settings were reset after a corrupt file", "Settings were reset after a corrupt file"))}</b><span>${esc(t("Luma backed up the unreadable settings file and restored safe defaults.", "Luma backed up the unreadable settings file and restored safe defaults."))}${esc(backupLine)}</span></div>${backup ? `<button type="button" class="btn sm" data-click="reveal" data-path="${esc(backup)}">${esc(t("Show backup", "Show backup"))}</button><button type="button" class="btn sm ghost" data-click="copy-text" data-text="${esc(backup)}" title="${esc(t("Copy", "Copy"))}" aria-label="${esc(t("Copy", "Copy"))}">${window.ic("copy", 13)}</button>` : ""}<button type="button" class="btn sm ghost" data-click="dismiss-settings-recovery">${esc(t("Dismiss", "Dismiss"))}</button></div>`;
  }

  function recoveryBannerHtml() {
    const r = S.recovery;
    const parts = [];
    if (S.settingsRecovered) parts.push(settingsRecoveryBannerHtml());
    if (r) {
      const n = (r.desktop_objects || 0) + (r.panel_objects || 0);
      const text = tf("Luma closed unexpectedly last time. Restore the autosaved session ({objects})?", { objects: objectCountLabel(n) });
      parts.push(`<div class="recovery-banner" role="status">${window.ic("warning", 18)}<div class="rb-text"><b>${esc(t("Session recovery", "Session recovery"))}</b><span>${esc(text)}</span></div><button type="button" class="btn sm primary" data-click="restore-recovery">${window.ic("download", 14)} ${esc(t("Restore", "Restore"))}</button><button type="button" class="btn sm ghost" data-click="discard-recovery">${esc(t("Discard", "Discard"))}</button></div>`);
    }
    return parts.join("");
  }

  // ---- Text-to-shape DSL modal ---------------------------------------------
  function openDslModal() {
    openModal(`<div class="modal wide" role="dialog" aria-modal="true" aria-labelledby="dsl-title"><h2 id="dsl-title">${esc(t("Create shapes from text", "Create shapes from text"))}</h2><p>${esc(t("One command per line. Coordinates are physical pixels on the active canvas (desktop or floating panel). The whole batch is added in one undo step.", "One command per line. Coordinates are physical pixels on the active canvas (desktop or floating panel). The whole batch is added in one undo step."))}</p>
      <textarea id="dsl-input" class="input dsl-input" spellcheck="false" autocomplete="off" placeholder="rect 100,100 240x140 #FF3B30&#10;circle 520,240 r=60 #0A84FF w=6&#10;arrow 100,380 420,420"></textarea>
      <pre class="dsl-help">line x1,y1 x2,y2 [#RRGGBB] [w=N]     arrow x1,y1 x2,y2
rect x,y WxH [fill]                roundrect x,y WxH [r=N]
circle cx,cy r=N                   ellipse cx,cy rx=N ry=M
triangle x,y WxH                   polygon cx,cy r=N [sides=3..12]
Options: #RGB/#RRGGBB colour, w=width, fill, r=corner radius</pre>
      <div id="dsl-error" class="form-error" role="alert"></div>
      <div class="modal-actions"><button type="button" class="btn" data-click="close-modal">${esc(t("Cancel", "Cancel"))}</button><button type="button" class="btn primary" id="dsl-apply" data-click="dsl-apply">${window.ic("plus", 15)} ${esc(t("Create shapes", "Create shapes"))}</button></div></div>`);
    const ta = $("#dsl-input");
    if (ta) ta.focus();
    const err = $("#dsl-error");
    if (err) err.style.display = "none";
  }
  async function applyDslFromModal() {
    const ta = $("#dsl-input"), err = $("#dsl-error"), btn = $("#dsl-apply");
    if (!ta || S.dslBusy) return;
    S.dslBusy = true;
    if (btn) btn.disabled = true;
    try {
      const n = await invoke("create_dsl_shapes", { text: ta.value });
      S.dslBusy = false;
      closeModal();
      toast(tf("Created {n} shape(s)", { n }));
    } catch (e) {
      S.dslBusy = false;
      if (btn) btn.disabled = false;
      const msg = String(e?.message || e).replace(/^Error:\s*/, "");
      if (err) { err.textContent = msg; err.style.display = "block"; }
    }
  }

  // ---- Self-check, reports & colour copies ----------------------------------
  function renderSelfCheckReport(r) {
    const statusText = (s) => (s === "ok" ? "OK" : s === "warn" ? "WARN" : "FAIL");
    const items = (r.items || []).map((i) => {
      const name = t("check." + i.id, i.id);
      const detail = localizeBackendText(i.detail || "");
      return `<li class="check-item ${esc(i.status)}"><span class="ci-name">${esc(name)}</span><span class="ci-detail">${esc(detail)}</span><span class="ci-status ${esc(i.status)}">${statusText(i.status)}</span></li>`;
    }).join("");
    return `<div class="check-report"><div class="check-summary ${esc(r.summary)}"><span class="check-badge">${window.ic(r.summary === "ok" ? "check" : "warning", 16)}</span><span>${esc(t("selfcheck." + r.summary, r.summary))}</span><span class="grow"></span><button type="button" class="chip" data-click="copy-selfcheck" title="${esc(t("Copy report", "Copy report"))}" aria-label="${esc(t("Copy report", "Copy report"))}">${window.ic("copy", 12)} ${esc(t("Copy", "Copy"))}</button></div><ul class="check-list">${items}</ul></div>`;
  }
  function selfCheckText(r) {
    const statusText = (s) => (s === "ok" ? "OK" : s === "warn" ? "WARN" : "FAIL");
    const lines = [`Luma Overlay self-check: ${String(r.summary || "").toUpperCase()}`];
    (r.items || []).forEach((i) => lines.push(`[${statusText(i.status)}] ${i.id}: ${i.detail || ""}`));
    return lines.join("\n");
  }
  async function runSelfCheck(reveal) {
    if (S.selfChecking) return;
    S.selfChecking = true;
    if (S.view === "advanced") render(true);
    try {
      const report = await invoke("run_self_check");
      S.selfcheck = report;
      toast(t("selfcheck." + report.summary, report.summary));
    } catch (e) { toast(String(e?.message || e), null, "warn"); }
    S.selfChecking = false;
    if (reveal && S.view !== "advanced") await navigateTo("advanced");
    else render(true);
  }
  async function copyColorFormat(kind) {
    try {
      const f = await invoke("color_formats", { color: S.settings.drawing.color });
      const text = f[kind];
      await invoke("copy_clipboard", { text });
      toast(tf("Copied {text}", { text }));
    } catch (e) { toast(String(e?.message || e), null, "warn"); }
  }
  // ---- Section navigation history (Alt+Left / Alt+Right) --------------------
  const navHistory = window.LumaCore.createNavHistory(50);
  async function navigateHistory(step) {
    const view = step > 0 ? navHistory.forward() : navHistory.back();
    if (!view) return false;
    await navigateTo(view, true);
    return true;
  }
  async function navigateTo(view, fromHistory = false) {
    if (!VIEWS[view]) return;
    if (S.recording) await stopRecording(true);
    S.view = view;
    if (!fromHistory) navHistory.push(view);
    try { localStorage.setItem("luma.lastView", view); } catch (e) { /* storage denied */ }
    S.exportError = null;
    if (view === "overlay") loadWindowsIfNeeded();
    if (view === "drawing") ensureFontsLoaded();
    if (view === "general" || view === "advanced") refreshDiagnostics(view);
    if (view === "export") {
      S.previewDirty = true;
      S.previewLoading = true;
      S.previewError = null;
    }
    render(false, { moveFocus: true });
    announce(viewLabel(view));
    if (view === "export") schedulePreview(40);
  }
  async function applyMouseMode(mode) {
    if (S.runtime && S.runtime.active) await invoke("set_mouse_mode", { mode });
    else await applySettingNow("overlay.interaction_mode", mode);
    render(true);
  }

  // -------------------------------------------------------------------------
  // Click handling
  // -------------------------------------------------------------------------
  document.addEventListener("click", async (e) => {
    if (e.target.closest("#save-indicator")) {
      flushSettings();
      return;
    }
    if (e.target && e.target.id === "settings-search-clear") {
      const input = $("#settings-search");
      if (input) {
        input.value = "";
        S.settingsQuery = "";
        applySettingsFilter();
        input.focus();
      }
      return;
    }
    if (e.target.closest("[data-modal-backdrop]") && e.target.matches("[data-modal-backdrop]")) {
      if (S.recording) { await stopRecording(true); return; }
      closeModal();
      return;
    }
    const el = e.target.closest("[data-click]");
    if (!el) return;
    const action = el.dataset.click;
    try {
      switch (action) {
        case "nav": {
          await navigateTo(el.dataset.view);
          break;
        }
        case "set-language": {
          await applyLanguage(el.dataset.lang);
          break;
        }
        case "wizard-language": {
          await applyLanguage(el.dataset.lang);
          if (S.wizard) renderWizard();
          break;
        }
        case "wizard-mode": {
          const mode = el.dataset.mode;
          if (S.settings.overlay.activation_mode !== mode) await applySettingNow("overlay.activation_mode", mode);
          if (S.wizard) { S.wizard.note = null; renderWizard(); }
          break;
        }
        case "wizard-record": {
          if (S.recording) await stopRecording(true);
          else await startRecording(activeHotkeyAction(), { wizard: true });
          break;
        }
        case "wizard-autostart": {
          const on = el.dataset.on === "1";
          await applySettingNow("general.launch_at_startup", on);
          if (S.wizard) renderWizard();
          break;
        }
        case "wizard-next": {
          if (!S.wizard) break;
          if (S.recording) await stopRecording(true);
          S.wizard.step = Math.min(3, S.wizard.step + 1);
          S.wizard.note = null;
          renderWizard();
          break;
        }
        case "wizard-back": {
          if (!S.wizard) break;
          if (S.recording) await stopRecording(true);
          S.wizard.step = Math.max(0, S.wizard.step - 1);
          S.wizard.note = null;
          renderWizard();
          break;
        }
        case "wizard-skip": {
          if (S.recording) await stopRecording(true);
          await closeWizard(true);
          break;
        }
        case "wizard-finish": {
          if (S.recording) await stopRecording(true);
          await closeWizard(true);
          break;
        }
        case "wizard-start": {
          if (S.recording) await stopRecording(true);
          await closeWizard(true);
          await invoke("set_active", { active: true });
          break;
        }
        case "open-wizard": {
          openWizard();
          break;
        }
        case "palette-run": {
          paletteRun(el.dataset.id);
          break;
        }
        case "save-session": {
          await saveSessionNow();
          break;
        }
        case "open-sessions": {
          await openSessionsModal();
          break;
        }
        case "load-session": {
          try {
            const meta = await invoke("load_session", { path: el.dataset.path });
            S.recovery = null;
            closeModal();
            render(true);
            toast(tf("Session loaded · {name} · {objects}", { name: meta.name || t("Session", "Session"), objects: objectCountLabel(meta.desktop_objects + meta.panel_objects) }));
          } catch (e) { toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn"); }
          break;
        }
        case "delete-session": {
          const path = el.dataset.path || "";
          const name = path.split(/[\\/]/).pop() || path;
          openConfirmModal({
            action: "delete-session",
            payload: { path },
            title: t("Delete saved session?", "Delete saved session?"),
            body: tf("Delete “{name}”? The session file is removed permanently. This cannot be undone.", { name }),
            confirmLabel: t("Delete session", "Delete session"),
          });
          break;
        }
        case "confirm-action": {
          const pending = S.pendingConfirm;
          closeModal();
          if (!pending) break;
          if (pending.action === "delete-session") {
            try { await invoke("delete_session", { path: pending.payload.path }); }
            catch (e) { toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn"); }
            await openSessionsModal();
          } else if (pending.action === "discard-recovery") {
            try { await invoke("discard_recovery"); }
            catch (e) { toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn"); }
            S.recovery = null;
            render(true);
          }
          break;
        }
        case "restore-recovery": {
          try {
            const meta = await invoke("restore_recovery");
            S.recovery = null;
            render(true);
            toast(tf("Session restored · {objects}", { objects: objectCountLabel(meta.desktop_objects + meta.panel_objects) }));
          } catch (e) { toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn"); }
          break;
        }
        case "discard-recovery": {
          openConfirmModal({
            action: "discard-recovery",
            payload: {},
            title: t("Discard recovery?", "Discard recovery?"),
            body: t("Discard the autosaved session? This cannot be undone.", "Discard the autosaved session? This cannot be undone."),
            confirmLabel: t("Discard", "Discard"),
          });
          break;
        }
        case "dismiss-settings-recovery": {
          S.settingsRecovered = null;
          render(true);
          break;
        }
        case "open-shapes": {
          openShapesModal();
          break;
        }
        case "save-preset": {
          await saveCurrentPreset();
          break;
        }
        case "apply-preset": {
          await applyPreset(Number(el.dataset.index));
          break;
        }
        case "delete-preset": {
          const list = loadPresets();
          list.splice(Number(el.dataset.index), 1);
          await savePresets(list);
          render(true);
          break;
        }
        case "insert-shape": {
          const shape = el.dataset.shape;
          await invoke("insert_shape", { kind: shape });
          closeModal();
          toast(tf("Inserted: {shape}", { shape: shapeLabel(shape) }));
          break;
        }
        case "selection-action": {
          await runSelectionAction(el.dataset.action);
          break;
        }
        case "copy-region": {
          await invoke("copy_region_to_clipboard");
          break;
        }
        case "reset-section": {
          await resetSettingsSection(el.dataset.section);
          break;
        }
        case "export-profile": {
          await exportSettingsProfile();
          break;
        }
        case "import-profile": {
          await importSettingsProfile();
          break;
        }
        case "open-cheatsheet": {
          openCheatsheetModal();
          break;
        }
        case "print-cheatsheet": {
          window.print();
          break;
        }
        case "insert-image-file": {
          await insertImageFromFile();
          break;
        }
        case "insert-clipboard-image": {
          await insertClipboardImage();
          break;
        }
        case "open-history": {
          openHistoryModal();
          break;
        }
        case "history-jump": {
          const target = Number(el.dataset.target);
          closeModal();
          if (Number.isFinite(target)) {
            try { await invoke("history_jump", { target }); }
            catch (e) { toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn"); }
          }
          break;
        }
        case "whats-new": {
          openWhatsNew();
          break;
        }
        case "cycle-backdrop": {
          await cycleBackdrop();
          break;
        }
        case "open-dsl": {
          openDslModal();
          break;
        }
        case "dsl-apply": {
          await applyDslFromModal();
          break;
        }
        case "run-selfcheck": {
          await runSelfCheck(false);
          break;
        }
        case "collect-report": {
          try {
            const path = await invoke("collect_diagnostics_report");
            toast(t("Diagnostics report saved", "Diagnostics report saved"), path);
          } catch (e) { toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn"); }
          break;
        }
        case "open-log-file": {
          await invoke("open_log_file");
          break;
        }
        case "copy-color": {
          await copyColorFormat(el.dataset.format || "hex");
          break;
        }
        case "toggle-active": {
          await invoke("toggle_active");
          break;
        }
        case "set-setting": {
          const path = el.dataset.path;
          const type = el.dataset.type || "raw";
          let value;
          try { value = Core.decodeSettingValue(type, el.dataset.value); } catch (e) { break; }
          if (el.classList.contains("seg-btn")) break;
          if (Core.deepEqual(getPath(S.settings, path), value)) break;
          await commitSetting(path, value);
          break;
        }
        case "set-mode": {
          const mode = el.dataset.mode;
          if (S.runtime && S.runtime.active) {
            await invoke("set_mouse_mode", { mode });
          } else {
            const cur = S.settings.overlay.interaction_mode;
            if (cur !== mode) await commitSetting("overlay.interaction_mode", mode);
          }
          break;
        }
        case "set-tool": {
          await commitSetting("drawing.tool", el.dataset.tool);
          break;
        }
        case "pick-color": {
          await commitSetting(el.dataset.path || "drawing.color", normHex(el.dataset.color));
          break;
        }
        case "pick-swatch": {
          await commitSetting(el.dataset.path, normHex(el.dataset.color));
          break;
        }
        case "overlay-cmd": {
          await invoke("overlay_action", { action: el.dataset.cmd });
          break;
        }
        case "record-hotkey": {
          await startRecording(el.dataset.action);
          break;
        }
        case "cancel-record": {
          await stopRecording(true);
          break;
        }
        case "clear-hotkey": {
          const action = el.dataset.action;
          delete S.settings.hotkeys.bindings[action];
          S.validations.delete(action);
          // Save first, then refresh conflict reports from the updated backend state (UI-18).
          scheduleSettingsSave();
          await flushSettings();
          await refreshReports(false);
          render(true);
          break;
        }
        case "reset-hotkeys": {
          await settleSaves();
          const saved = await invoke("reset_hotkeys_to_defaults");
          if (saved) {
            adoptSettings(clone(saved), { clearPending: true });
            S.lastFromBackend = saved;
            S.saveRev++;
            S.validations.clear();
            await refreshReports(false);
            render(true);
            toast(t("Hotkeys reset to defaults", "Hotkeys reset to defaults"));
          }
          break;
        }
        case "refresh-windows": {
          await loadWindows(true);
          break;
        }
        case "pick-window": {
          const target = { hwnd: Number(el.dataset.hwnd), title: el.dataset.title || "", process: el.dataset.process || "" };
          await commitSetting("overlay.target", target);
          toast(tf("Above-app target: {title}", { title: target.title || target.process }));
          break;
        }
        case "clear-target": {
          await commitSetting("overlay.target", null);
          break;
        }
        case "reset-panel-pos": {
          await commitSetting("overlay.panel.x", null);
          S.settings.overlay.panel.y = null;
          render(true);
          scheduleSettingsSave();
          break;
        }
        case "reset-toolbar-pos": {
          await commitSetting("appearance.toolbar_position", null);
          break;
        }
        case "open-folder": {
          await invoke("open_app_folder", { kind: el.dataset.kind });
          break;
        }
        case "reveal": {
          await invoke("reveal_path", { path: el.dataset.path });
          break;
        }
        case "copy-text": {
          await invoke("copy_clipboard", { text: el.dataset.text || "" });
          toast(t("Copied to clipboard", "Copied to clipboard"));
          break;
        }
        case "reload-ui": {
          window.location.reload();
          break;
        }
        case "copy-diagnostics": {
          const d = S.diagnostics || S.boot.diagnostics;
          await invoke("copy_clipboard", { text: diagnosticsText(d) });
          toast(t("Copied to clipboard", "Copied to clipboard"));
          break;
        }
        case "copy-selfcheck": {
          if (S.selfcheck) {
            await invoke("copy_clipboard", { text: selfCheckText(S.selfcheck) });
            toast(t("Copied to clipboard", "Copied to clipboard"));
          }
          break;
        }
        case "clear-recents": {
          await applySettingNow("drawing.recent_colors", []);
          render(true);
          toast(t("Recent colours cleared", "Recent colours cleared"));
          break;
        }
        case "pick-backdrop": {
          await applySettingNow("overlay.backdrop_color", el.dataset.color);
          render(true);
          break;
        }
        case "pick-folder": {
          const folder = await invoke("pick_folder");
          if (folder) await commitSetting("export.directory", folder);
          break;
        }
        case "default-folder": {
          await commitSetting("export.directory", "");
          break;
        }
        case "preview-refresh": {
          S.previewLoading = true;
          updatePreviewDom();
          schedulePreview(0);
          break;
        }
        case "region-begin": {
          await invoke("begin_region_selection");
          break;
        }
        case "region-cancel": {
          await invoke("cancel_region_selection");
          break;
        }
        case "clear-region": {
          await commitSetting("export.region", null);
          break;
        }
        case "export": {
          await doExport();
          break;
        }
        case "copy-canvas": {
          await copyCanvasImage();
          break;
        }
        case "open-reset-modal": {
          openResetModal();
          break;
        }
        case "close-modal": {
          if (S.recording) { await stopRecording(true); break; }
          closeModal();
          break;
        }
        case "confirm-reset": {
          closeModal();
          // Wait for any in-flight save so an older payload can never land after the reset.
          await settleSaves();
          const saved = await invoke("reset_all_settings");
          if (saved) {
            adoptSettings(clone(saved), { clearPending: true });
            S.lastFromBackend = saved;
            S.saveRev++;
            S.validations.clear();
            S.lastExport = null;
            S.diagnostics = null;
            // UI-only local state: clear palette history, keep saved tool presets.
            S.paletteHistory = [];
            savePaletteHistory();
            await refreshI18n();
            applyTheme();
            applyResponsiveLayout();
            S.navSig = null;
            await refreshReports(false);
            await refreshDiagnostics(S.view);
            render(false, { moveFocus: true });
            announce(viewLabel(S.view));
            toast(t("All settings were reset", "All settings were reset"));
            schedulePreview(100);
          }
          break;
        }
        default: break;
      }
    } catch (err) {
      toast(String(err?.message || err), null, "warn");
    }
  });

  // -------------------------------------------------------------------------
  // Input & change handling for data-set controls
  // -------------------------------------------------------------------------
  document.addEventListener("pointerdown", (e) => {
    if (e.target.closest('input[type="range"]')) S.draggingRange = true;
  });
  document.addEventListener("pointerup", () => {
    if (S.draggingRange) {
      S.draggingRange = false;
      if (S.view === "home" && !modalOpen()) render(true);
    }
  });

  function applyLiveSettingEffects(el, path) {
    if (path.startsWith("appearance.")) applyTheme();
    if (path.startsWith("export.")) schedulePreview(260);
    if (path === "hotkeys.enabled") {
      // sidebar switch: reflect in open page without waiting for backend echo
      const other = $$('input[data-set="hotkeys.enabled"]');
      other.forEach((x) => { if (x !== el) x.checked = el.checked; });
      updateDynamicChrome();
    }
    if (path === "drawing.color" || path === "drawing.fill_color") {
      // update any color hex labels in sync
      $$(`input[type="color"][data-set="${path}"]`).forEach((inp) => {
        if (inp !== el) inp.value = inp.value; // no-op guard
      });
    }
  }

  document.addEventListener("input", (e) => {
    const el = e.target;
    if (!(el instanceof HTMLInputElement)) return;
    if (!el.dataset.set) return;
    if (el.type === "range") {
      const value = parseFloat(el.value);
      if (!Number.isFinite(value)) return;
      setPath(S.settings, el.dataset.set, value);
      syncRangeEl(el);
      applyLiveSettingEffects(el, el.dataset.set);
      scheduleSettingsSave();
    } else if (el.type === "color") {
      const value = normHex(el.value);
      setPath(S.settings, el.dataset.set, value);
      const hexEl = el.closest(".color-field")?.querySelector(".color-hex");
      if (hexEl) hexEl.textContent = value;
      applyLiveSettingEffects(el, el.dataset.set);
      if (el.dataset.set === "drawing.color") {
        $$('.swatch[data-path="drawing.color"]').forEach((sw) => sw.classList.toggle("on", normHex(sw.dataset.color) === value));
      }
      if (el.dataset.set === "appearance.accent") {
        $$('.swatch[data-path="appearance.accent"]').forEach((sw) => sw.classList.toggle("on", normHex(sw.dataset.color) === value));
      }
      scheduleSettingsSave();
    }
  });

  document.addEventListener("change", async (e) => {
    const el = e.target;
    if (!(el instanceof HTMLInputElement || el instanceof HTMLSelectElement)) return;
    if (!el.dataset.set) return;
    const path = el.dataset.set;
    try {
      if (el.type === "checkbox") {
        if (el.disabled) return;
        await commitSetting(path, el.checked);
      } else if (el.type === "range" || el.type === "color") {
        // final value: for export-affecting settings refresh the preview
        if (path.startsWith("export.")) schedulePreview(60);
        if (path.startsWith("hotkeys.")) await refreshReports(false);
        flushSettings();
      } else if (el.tagName === "SELECT") {
        let value = el.value;
        if (el.dataset.type === "monitor") {
          // "all" | "primary" | {"index":N} — parsed into the Rust serde shape.
          value = Core.parseMonitorValue(el.value);
        }
        await commitSetting(path, value);
      } else {
        // text / number inputs
        let raw = el.value;
        if (el.type === "number") {
          let num = parseFloat(raw);
          if (!Number.isFinite(num)) { render(true); return; }
          const min = el.min !== "" ? parseFloat(el.min) : -Infinity;
          const max = el.max !== "" ? parseFloat(el.max) : Infinity;
          num = Math.max(min, Math.min(max, num));
          setPath(S.settings, path, num);
        } else {
          if (el.dataset.nullable === "region" && raw.trim() === "") raw = "";
          setPath(S.settings, path, raw);
        }
        applyTheme();
        if (path.startsWith("export.")) schedulePreview(120);
        if (path.startsWith("hotkeys.")) await refreshReports(false);
        render(true);
        scheduleSettingsSave();
        flushSettings();
      }
    } catch (err) {
      toast(String(err?.message || err), null, "warn");
    }
  });

  // Settings search filter (title bar)
  document.addEventListener("input", (e) => {
    const el = e.target;
    if (el && el.id === "settings-search") {
      S.settingsQuery = el.value || "";
      applySettingsFilter();
    }
  });

  // Window search filter
  document.addEventListener("input", (e) => {
    const el = e.target;
    if (el && el.id === "win-search") {
      S.windowQuery = el.value;
      const list = $("#win-list");
      if (list) { list.innerHTML = renderWindowListInner(); localizeTree(list); }
    }
  });

  // -------------------------------------------------------------------------
  // Shape gallery, selection quick actions & background mode
  // -------------------------------------------------------------------------
  const SHAPE_LABELS = {
    line: "Line", arrow: "Arrow", double_arrow: "Double arrow", rectangle: "Rectangle",
    rounded_rectangle: "Rounded rectangle", circle: "Circle", ellipse: "Ellipse",
    triangle: "Triangle", polygon: "Polygon", freeform: "Freeform shape",
    right_triangle: "Right triangle", diamond: "Diamond", parallelogram: "Parallelogram",
    trapezoid: "Trapezoid", pentagon: "Pentagon", hexagon: "Hexagon", octagon: "Octagon",
    star: "Star", heart: "Heart", cross: "Cross",
    segment: "Segment", ray: "Ray", isosceles_trapezoid: "Isosceles trapezoid",
    right_trapezoid: "Right trapezoid", irregular_pentagon: "Irregular pentagon",
    heptagon: "Heptagon", nonagon: "Nonagon", decagon: "Decagon", dodecagon: "Dodecagon",
    kite: "Kite", star4: "4-point star", star6: "6-point star", star8: "8-point star",
    curved_arrow: "Curved arrow", block_arrow: "Block arrow", chevron: "Chevron",
    flag: "Flag", crescent: "Crescent", drop: "Drop", cloud: "Cloud", spiral: "Spiral",
    cross_x: "X cross", lightning: "Lightning bolt", ring: "Ring",
    square_bracket: "Square bracket", curly_bracket: "Curly bracket",
    reuleaux_triangle: "Reuleaux triangle", reuleaux_polygon: "Reuleaux polygon",
    lemniscate: "Lemniscate", cardioid: "Cardioid", superellipse: "Superellipse",
    arbelos: "Arbelos", pentagram: "Pentagram", hexagram: "Hexagram",
    truncated_triangle: "Truncated triangle", cube: "Cube", cylinder: "Cylinder",
    cone: "Cone", pyramid: "Pyramid", torus: "Torus", sine_segment: "Sine segment",
    lissajous: "Lissajous figure",
    capsule: "Capsule", semicircle: "Semicircle", quarter_circle: "Quarter circle",
    lens: "Lens", arch: "Arch", hendecagon: "Hendecagon", l_shape: "L-shape",
    t_shape: "T-shape", u_shape: "U-shape", h_shape: "H-shape", house: "House",
    shield: "Shield", bowtie: "Bowtie", ticket: "Ticket",
    chamfered_rectangle: "Chamfered rectangle", star3: "3-point star",
    star7: "7-point star", star9: "9-point star", star10: "10-point star",
    star12: "12-point star", arrow_bent: "Bent arrow", arrow_uturn: "U-turn arrow",
    arrow_double_block: "Double block arrow", pennant: "Pennant",
    cursor_pointer: "Pointer cursor", diamond_gem: "Gem / crystal", crown: "Crown",
    bell: "Bell", leaf: "Leaf", bone: "Bone", mushroom: "Mushroom", flower: "Flower",
    gear: "Gear", key: "Key", lock: "Padlock", speech_bubble: "Speech bubble",
    bookmark: "Bookmark", astroid: "Astroid", deltoid: "Deltoid",
    spiral_square: "Square spiral", parabola: "Parabola", square_wave: "Square wave",
    trefoil: "Trefoil knot", peanut: "Peanut", kidney: "Bean / kidney",
    triangular_prism: "Triangular prism", sphere_wireframe: "Sphere wireframe",
    frustum: "Frustum", octahedron: "Octahedron", cuboid: "Cuboid",
  };
  const SHAPE_LABELS_RU = {
    line: "Линия", arrow: "Стрелка", double_arrow: "Двойная стрелка", rectangle: "Прямоугольник",
    rounded_rectangle: "Скруглённый прямоугольник", circle: "Круг", ellipse: "Эллипс",
    triangle: "Треугольник", polygon: "Многоугольник", freeform: "Произвольная фигура",
    right_triangle: "Прямоугольный треугольник", diamond: "Ромб", parallelogram: "Параллелограмм",
    trapezoid: "Трапеция", pentagon: "Пятиугольник", hexagon: "Шестиугольник",
    octagon: "Восьмиугольник", star: "Звезда", heart: "Сердце", cross: "Крест",
    segment: "Отрезок", ray: "Луч", isosceles_trapezoid: "Равнобедренная трапеция",
    right_trapezoid: "Прямоугольная трапеция", irregular_pentagon: "Неправильный пятиугольник",
    heptagon: "Семиугольник", nonagon: "Девятиугольник", decagon: "Десятиугольник",
    dodecagon: "Двенадцатиугольник", kite: "Дельтоид", star4: "4-конечная звезда",
    star6: "6-конечная звезда", star8: "8-конечная звезда", curved_arrow: "Изогнутая стрелка",
    block_arrow: "Блочная стрелка", chevron: "Шеврон", flag: "Флаг", crescent: "Полумесяц",
    drop: "Капля", cloud: "Облако", spiral: "Спираль", cross_x: "Косой крест (X)",
    lightning: "Молния", ring: "Кольцо", square_bracket: "Квадратная скобка",
    curly_bracket: "Фигурная скобка", reuleaux_triangle: "Треугольник Рёло",
    reuleaux_polygon: "Многоугольник Рёло", lemniscate: "Лемниската", cardioid: "Кардиоида",
    superellipse: "Суперэллипс", arbelos: "Арбелос", pentagram: "Пентаграмма",
    hexagram: "Гексаграмма", truncated_triangle: "Усечённый треугольник", cube: "Куб",
    cylinder: "Цилиндр", cone: "Конус", pyramid: "Пирамида", torus: "Тор",
    sine_segment: "Синусоида", lissajous: "Фигура Лиссажу",
    capsule: "Капсула", semicircle: "Полукруг", quarter_circle: "Четверть круга",
    lens: "Линза", arch: "Арка", hendecagon: "Одиннадцатиугольник", l_shape: "Г-образная фигура",
    t_shape: "Т-образная фигура", u_shape: "П-образная фигура", h_shape: "Н-образная фигура",
    house: "Домик", shield: "Щит", bowtie: "Бабочка", ticket: "Билет",
    chamfered_rectangle: "Прямоугольник со срезанными углами", star3: "3-конечная звезда",
    star7: "7-конечная звезда", star9: "9-конечная звезда", star10: "10-конечная звезда",
    star12: "12-конечная звезда", arrow_bent: "Стрелка с изгибом",
    arrow_uturn: "Разворотная стрелка", arrow_double_block: "Двусторонняя блочная стрелка",
    pennant: "Треугольный флажок", cursor_pointer: "Курсор-указатель",
    diamond_gem: "Кристалл", crown: "Корона", bell: "Колокольчик", leaf: "Лист",
    bone: "Кость", mushroom: "Гриб", flower: "Цветок", gear: "Шестерёнка", key: "Ключ",
    lock: "Замок", speech_bubble: "Облачко сообщения", bookmark: "Закладка",
    astroid: "Астроида", deltoid: "Дельтоид", spiral_square: "Квадратная спираль",
    parabola: "Парабола", square_wave: "Прямоугольная волна", trefoil: "Трилистник",
    peanut: "Арахис", kidney: "Боб", triangular_prism: "Треугольная призма",
    sphere_wireframe: "Каркас сферы", frustum: "Усечённый конус", octahedron: "Октаэдр",
    cuboid: "Параллелепипед",
  };
  function shapeLabel(id) {
    if (S.lang === "ru" && SHAPE_LABELS_RU[id]) return SHAPE_LABELS_RU[id];
    return t(SHAPE_LABELS[id] || id, SHAPE_LABELS[id] || id);
  }
  function openShapesModal() {
    const ids = Object.keys(SHAPE_LABELS);
    openModal(`<div class="modal wide" role="dialog" aria-modal="true">
      <h2>${esc(t("Insert shape", "Insert shape"))}</h2>
      <p>${esc(t("Click a shape to place it at the centre of the active canvas with your current colour and thickness.", "Click a shape to place it at the centre of the active canvas with your current colour and thickness."))}</p>
      <div class="shapes-grid">${ids.map((id) => `<button type="button" class="shape-chip" data-click="insert-shape" data-shape="${id}">${esc(shapeLabel(id))}</button>`).join("")}</div>
      <div class="modal-actions"><button type="button" class="btn" data-click="close-modal">${esc(t("Close", "Close"))}</button></div>
    </div>`);
  }
  const SELECTION_ACTION_LABELS = {
    straighten: "Straighten", close_shape: "Close shape", smooth: "Smooth stroke",
    regularize: "Regularize", round_corners: "Round corners",
    bring_to_front: "Bring to front", send_to_back: "Send to back",
    align_left: "Align left", align_center: "Align centre", align_right: "Align right",
    align_top: "Align top", align_middle: "Align middle", align_bottom: "Align bottom",
    distribute_horizontal: "Distribute horizontally", distribute_vertical: "Distribute vertically",
    bring_forward: "Bring forward", send_backward: "Send backward",
  };
  const ALIGN_ACTIONS = new Set(["align_left", "align_center", "align_right", "align_top", "align_middle", "align_bottom"]);
  const DISTRIBUTE_ACTIONS = new Set(["distribute_horizontal", "distribute_vertical"]);
  async function runSelectionAction(action) {
    const label = t(SELECTION_ACTION_LABELS[action] || action, SELECTION_ACTION_LABELS[action] || action);
    const sel = (S.runtime && S.runtime.selection_count) || 0;
    if (ALIGN_ACTIONS.has(action) && sel === 1) {
      toast(t("Select two or more objects first", "Select two or more objects first"), null, "warn");
      return;
    }
    if (DISTRIBUTE_ACTIONS.has(action) && (sel === 1 || sel === 2)) {
      toast(t("Select three or more objects first", "Select three or more objects first"), null, "warn");
      return;
    }
    try {
      await invoke("selection_action", { action });
      toast(tf("Applied: {action}", { action: label }));
    } catch (e) {
      toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn");
    }
  }
  async function insertImageFromFile() {
    try {
      const res = await invoke("insert_image_file");
      if (res) toast(tf("Image inserted: {w} × {h} px", { w: res[0], h: res[1] }));
    } catch (e) {
      toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn");
    }
  }
  async function insertClipboardImage() {
    try {
      const res = await invoke("insert_clipboard_image");
      if (res) toast(tf("Image inserted: {w} × {h} px", { w: res[0], h: res[1] }));
    } catch (e) {
      toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn");
    }
  }
  function openHistoryModal() {
    const undo = (S.runtime && S.runtime.undo_depth) || 0;
    const redo = (S.runtime && S.runtime.redo_depth) || 0;
    const total = undo + redo;
    let rows = "";
    for (let i = 0; i <= total; i++) {
      const current = i === undo;
      const label = i === 0 ? t("Initial state", "Initial state") : tf("Step {n}", { n: i });
      rows += `<button type="button" class="history-item${current ? " current" : ""}" data-click="history-jump" data-target="${i}" ${current ? 'aria-current="true"' : ""}><span>${esc(label)}</span>${current ? `<span class="badge">${esc(t("Current", "Current"))}</span>` : ""}</button>`;
    }
    openModal(`<div class="modal" role="dialog" aria-modal="true" aria-labelledby="history-title">
      <h2 id="history-title">${esc(t("History", "History"))}</h2>
      <p>${esc(t("Jump to any step in the active canvas history. Undo and redo stay available afterwards.", "Jump to any step in the active canvas history. Undo and redo stay available afterwards."))}</p>
      <div class="history-list" id="history-list">${rows}</div>
      <div class="modal-actions"><span class="grow"></span><button type="button" class="btn primary" data-click="close-modal">${esc(t("Close", "Close"))}</button></div>
    </div>`);
  }
  function whatsNewVersion() {
    return (S.boot && S.boot.diagnostics && S.boot.diagnostics.version) || "";
  }
  const WHATS_NEW_KEYS = [
    "Freeform shape: click corners or hold and drag to sketch a smooth outline; switching tools keeps the draft, and in Select mode you can drag, add or remove corners.",
    "Insert images from a file or from the clipboard; move, resize, rotate and undo them like any other object.",
    "Jump to any point in the canvas history from Overview → History.",
    "Burn an optional watermark with {date}, {time} and {datetime} tokens into exports, and copy screenshots to the clipboard.",
    "Nine tool presets with Ctrl+1 … Ctrl+9 shortcuts, editable on the Drawing page.",
    "Bring forward and send backward z-order steps, plus align and distribute actions.",
    "Export BMP, PNG DPI metadata, file name templates, date subfolders, copy region to clipboard, settings profiles and a printable shortcut cheat sheet.",
  ];
  function openWhatsNew(version) {
    const ver = version || whatsNewVersion();
    const bullets = WHATS_NEW_KEYS.map((k) => `<li>${esc(t(k, k))}</li>`).join("");
    openModal(`<div class="modal wide whats-new" role="dialog" aria-modal="true" aria-labelledby="whatsnew-title">
      <h2 id="whatsnew-title">${esc(ver ? tf("What's new in {version}", { version: ver }) : t("What's new", "What's new"))}</h2>
      <ul class="whats-new-list">${bullets}</ul>
      <div class="modal-actions"><span class="grow"></span><button type="button" class="btn primary" data-click="close-modal">${esc(t("Close", "Close"))}</button></div>
    </div>`);
  }
  async function exportSettingsProfile() {
    try {
      const folder = await invoke("pick_folder");
      if (!folder) return;
      const path = await invoke("export_settings_profile", { folder });
      const name = String(path).split(/[\\/]/).pop();
      toast(tf("Settings profile saved: {name}", { name }));
    } catch (e) {
      toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn");
    }
  }
  async function importSettingsProfile() {
    try {
      const path = await invoke("pick_file");
      if (!path) return;
      await settleSaves();
      const saved = await invoke("import_settings_profile", { path });
      if (!saved) return;
      adoptSettings(clone(saved), { clearPending: true });
      S.lastFromBackend = saved;
      S.saveRev++;
      S.validations.clear();
      S.lastExport = null;
      S.preview = null;
      await refreshI18n();
      applyTheme();
      applyResponsiveLayout();
      S.navSig = null;
      await refreshReports(false);
      render(true);
      schedulePreview(100);
      toast(t("Settings profile imported", "Settings profile imported"));
    } catch (e) {
      toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn");
    }
  }
  async function resetSettingsSection(section) {
    if (!section) return;
    try {
      await settleSaves();
      const saved = await invoke("reset_settings_section", { section });
      if (!saved) return;
      adoptSettings(clone(saved), { clearPending: true });
      S.lastFromBackend = saved;
      S.saveRev++;
      S.validations.clear();
      if (section === "hotkeys") await refreshReports(false);
      if (section === "general") {
        await refreshI18n();
        S.navSig = null;
      }
      if (section === "export") {
        S.preview = null;
        schedulePreview(100);
      }
      applyTheme();
      applyResponsiveLayout();
      render(true);
      toast(tf("Reset: {section}", { section: viewLabel(S.view) }));
    } catch (e) {
      toast(String(e?.message || e).replace(/^Error:\s*/, ""), null, "warn");
    }
  }
  function openCheatsheetModal() {
    const catalog = S.boot.hotkey_catalog || [];
    const bindings = (S.settings && S.settings.hotkeys && S.settings.hotkeys.bindings) || {};
    const groups = [];
    for (const m of catalog) {
      const chord = bindings[m.id] || "";
      if (!chord) continue;
      let g = groups.find((x) => x.name === m.group);
      if (!g) { g = { name: m.group, items: [] }; groups.push(g); }
      g.items.push({ label: t(m.label, m.label), chord, global: m.scope === "global" });
    }
    const body = groups.map((g) => `<div class="cheat-group"><div class="cheat-group-title">${esc(g.name)}</div><div class="cheat-grid">${g.items.map((it) => `<div class="cheat-row"><span class="cheat-label">${esc(it.label)}${it.global ? ` <span class="badge">${esc(t("Global", "Global"))}</span>` : ""}</span><span class="cheat-keys">${keysHtml(it.chord)}</span></div>`).join("")}</div></div>`).join("");
    openModal(`<div class="modal wide cheat-modal" role="dialog" aria-modal="true" aria-labelledby="cheat-title">
      <h2 id="cheat-title">${esc(t("Shortcut cheat sheet", "Shortcut cheat sheet"))}</h2>
      <p>${esc(t("Every shortcut currently assigned, grouped by action. Print it and keep it next to the keyboard.", "Every shortcut currently assigned, grouped by action. Print it and keep it next to the keyboard."))}</p>
      <div class="cheat-sheet" id="cheat-sheet">${body || `<p class="muted">${esc(t("No shortcuts are assigned yet.", "No shortcuts are assigned yet."))}</p>`}</div>
      <div class="modal-actions"><button type="button" class="btn" data-click="print-cheatsheet">${window.ic("download", 15)} ${esc(t("Print", "Print"))}</button><span class="grow"></span><button type="button" class="btn primary" data-click="close-modal">${esc(t("Close", "Close"))}</button></div>
    </div>`);
  }
  const BACKDROP_PRESETS = ["#FFFFFF", "#F7F1E3", "#E7EFE7", "#E6EEF8", "#F0E2CF", "#2A2A2E"];
  const BACKDROP_ORDER = ["transparent", "dim", "paper", "custom"];
  function backdropLabel(mode) {
    const label = mode === "dim" ? "Dim" : mode === "paper" ? "Paper" : mode === "custom" ? "Custom" : "Transparent";
    return t(label, label);
  }
  async function cycleBackdrop() {
    const cur = S.settings.overlay.backdrop;
    const next = BACKDROP_ORDER[(Math.max(0, BACKDROP_ORDER.indexOf(cur)) + 1) % BACKDROP_ORDER.length];
    await applySettingNow("overlay.backdrop", next);
    render(true);
    toast(tf("Background: {mode}", { mode: backdropLabel(next) }));
  }

  // -------------------------------------------------------------------------
  // Global key handling (recording, modal escape)
  // -------------------------------------------------------------------------
  window.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && e.target && e.target.id === "settings-search") {
        e.preventDefault();
        e.target.value = "";
        S.settingsQuery = "";
        applySettingsFilter();
        return;
      }
      if (e.key === "Enter" && e.target && e.target.id === "settings-search") {
        e.preventDefault();
        const first = document.querySelector("#view .row.search-hit");
        if (first) {
          first.scrollIntoView({ block: "center", behavior: scrollBehavior() });
          first.classList.add("search-flash");
          setTimeout(() => first.classList.remove("search-flash"), 900);
        }
        return;
      }
      if (S.recording) {
        e.preventDefault();
        e.stopPropagation();
        if (e.repeat) return;
        if (e.code === "Escape" && !e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey) {
          stopRecording(true);
          return;
        }
        if (MOD_CODES.has(e.code)) {
          const parts = [];
          if (e.ctrlKey) parts.push("Ctrl");
          if (e.shiftKey) parts.push("Shift");
          if (e.altKey) parts.push("Alt");
          if (e.metaKey) parts.push("Win");
          S.recording.preview = parts.join("+");
          const lab = document.querySelector(`[data-hk-row="${S.recording.action}"] .hk-rec-label`);
          if (lab) lab.textContent = (S.recording.preview ? S.recording.preview + "+…" : t("Press keys…", "Press keys…"));
          return;
        } // wait for a real key while modifiers are held
        const key = codeToKey(e.code);
        if (!key) return;
        const parts = [];
        if (e.ctrlKey) parts.push("Ctrl");
        if (e.shiftKey) parts.push("Shift");
        if (e.altKey) parts.push("Alt");
        if (e.metaKey) parts.push("Win");
        parts.push(key);
        finishRecording(parts.join("+"));
        return;
      }
      // Keep Tab / Shift+Tab inside an open modal (focus trap).
      if (e.key === "Tab" && S.modal) {
        const root = $("#modal-root");
        const list = root ? modalFocusables(root) : [];
        if (!list.length) {
          e.preventDefault();
          return;
        }
        const first = list[0];
        const last = list[list.length - 1];
        const active = document.activeElement;
        const inList = list.indexOf(active) >= 0;
        if (!root.contains(active)) {
          e.preventDefault();
          (e.shiftKey ? last : first).focus();
        } else if (e.shiftKey && (active === first || !inList)) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && (active === last || !inList)) {
          e.preventDefault();
          first.focus();
        }
        return;
      }
      // Alt+Left / Alt+Right walk the settings navigation history.
      if (e.altKey && !e.ctrlKey && !e.shiftKey && (e.key === "ArrowLeft" || e.key === "ArrowRight") && !modalOpen() && !S.wizard && !isEditingField()) {
        e.preventDefault();
        navigateHistory(e.key === "ArrowRight" ? 1 : -1);
        return;
      }
      // Ctrl+E triggers a quick export (same as the Export now button).
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && String(e.key || "").toLowerCase() === "e" && !modalOpen() && !S.wizard && !isEditingField()) {
        e.preventDefault();
        runQuickExport();
        return;
      }
      // Ctrl+Shift+L toggles the light/dark theme.
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && String(e.key || "").toLowerCase() === "l" && !modalOpen() && !isEditingField()) {
        e.preventDefault();
        const next = isDarkTheme() ? "light" : "dark";
        applySettingNow("appearance.theme", next).then(() => render(true));
        return;
      }
      // Ctrl+PageDown / Ctrl+PageUp cycle through settings sections.
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && (e.key === "PageDown" || e.key === "PageUp") && !modalOpen() && !S.wizard && !isEditingField()) {
        const order = NAV.flatMap((sec) => sec.items.map((it) => it.id));
        const idx = order.indexOf(S.view);
        if (idx >= 0) {
          e.preventDefault();
          const next = order[(idx + (e.key === "PageDown" ? 1 : order.length - 1)) % order.length];
          navigateTo(next);
          return;
        }
      }
      // Home / End scroll the settings page (unless a field or radio group has focus).
      const focusTag = document.activeElement && document.activeElement.tagName;
      if ((e.key === "Home" || e.key === "End") && !modalOpen() && !S.wizard && !["INPUT", "SELECT", "TEXTAREA"].includes(focusTag) && !(e.target.closest && e.target.closest('[role="radiogroup"]'))) {
        const view = $("#view");
        if (view && view.scrollHeight > view.clientHeight + 4) {
          e.preventDefault();
          view.scrollTo({ top: e.key === "Home" ? 0 : view.scrollHeight, behavior: scrollBehavior() });
          return;
        }
      }
      // "/" focuses the settings search (like GitHub / YouTube).
      if (e.key === "/" && !modalOpen() && !S.wizard && !isEditingField()) {
        const search = $("#settings-search");
        if (search) {
          e.preventDefault();
          search.focus();
          search.select();
          return;
        }
      }
      // Ctrl+F focuses the settings search (not in the wizard or a modal).
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && String(e.key || "").toLowerCase() === "f" && !modalOpen() && !S.wizard) {
        const search = $("#settings-search");
        if (search) {
          e.preventDefault();
          search.focus();
          search.select();
          return;
        }
      }
      // Command palette: Ctrl+K / Cmd+K opens or closes it (not in the wizard).
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && String(e.key || "").toLowerCase() === "k") {
        if (S.wizard) return;
        e.preventDefault();
        if (S.palette) closePalette();
        else openPalette();
        return;
      }
      // Ctrl+Shift+P is the VS Code-style alias for the command palette.
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && String(e.key || "").toLowerCase() === "p") {
        if (S.wizard) return;
        e.preventDefault();
        if (S.palette) closePalette();
        else openPalette();
        return;
      }
      if (S.palette) {
        if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          e.preventDefault();
          const res = paletteResults(S.palette.query);
          if (res.length) {
            S.palette.index = (S.palette.index + (e.key === "ArrowDown" ? 1 : res.length - 1)) % res.length;
            updatePaletteList();
          }
          return;
        }
        if (e.key === "Enter") {
          e.preventDefault();
          const res = paletteResults(S.palette.query);
          const cmd = res[S.palette.index];
          if (cmd) paletteRun(cmd.id);
          return;
        }
        if (e.key === "Escape") {
          e.preventDefault();
          closePalette();
        }
        return;
      }
      if (e.key === "Escape" && modalOpen()) {
        if (S.wizard) {
          e.preventDefault();
          // Escape goes one step back (like the Back button) and never throws
          // the user out of the wizard from the first step. "Skip setup" is
          // always available to leave on purpose.
          if (S.wizard.step > 0) {
            S.wizard.step -= 1;
            S.wizard.note = null;
            renderWizard();
          }
          return;
        }
        closeModal();
        e.preventDefault();
      }
      forwardHotkeyFallback(e, true);
    },
    true
  );
  window.addEventListener("keyup", (e) => {
    if (S.recording) e.preventDefault();
    forwardHotkeyFallback(e, false);
  }, true);
  document.addEventListener("keydown", onRadioGroupKeydown);
  // Remember which collapsible groups the user opened (UI-08). "toggle" does
  // not bubble, so listen in the capture phase.
  document.addEventListener("toggle", (e) => {
    const d = e.target;
    if (!d || !d.matches || !d.matches("details.adv-section[data-section]")) return;
    if (S.settingsQuery && S.settingsQuery.trim()) return; // search forces groups open temporarily
    if (d.open) S.openSections.add(d.dataset.section);
    else S.openSections.delete(d.dataset.section);
  }, true);
  // Resume a deferred export preview (settings changed while the window was hidden).
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && S.view === "export" && S.previewDirty && !S.previewInFlight) {
      S.previewDirty = false;
      schedulePreview(60);
    }
  });

  // -------------------------------------------------------------------------
  // Tauri events
  // -------------------------------------------------------------------------
  async function setupListeners() {
    if (S.listenersReady) return;
    S.listenersReady = true;
    await T.event.listen("luma://state", (ev) => onRuntimeState(ev.payload));
    await T.event.listen("luma://settings", (ev) => applyIncomingSettings(ev.payload));
    await T.event.listen("luma://toast", (ev) => {
      const p = ev.payload || {};
      if (p.path && String(p.message || "").startsWith("Screenshot saved")) S.lastScreenshotPath = p.path;
      toast(p.message || "", p.path || null, p.kind === "warn" ? "warn" : "info");
    });
    await T.event.listen("luma://export", (ev) => {
      S.lastExport = ev.payload;
      if (S.view === "export") {
        S.exporting = false;
        render(true);
      }
    });
    // Emitted by the Rust tray menu ("Self-check") — lifecycle.rs setup_tray.
    await T.event.listen("luma://selfcheck", (ev) => {
      const report = ev.payload;
      if (report) {
        S.selfcheck = report;
        S.selfChecking = false;
        toast(t("selfcheck." + report.summary, report.summary || "Self-check"));
        if (S.view === "advanced") render(true);
      }
    });
    await T.event.listen("luma://fonts-loaded", (ev) => {
      const list = ev.payload || [];
      if (S.boot) {
        S.boot.fonts = list;
        if (S.boot.diagnostics) S.boot.diagnostics.fonts_count = list.length;
      }
      if (S.diagnostics) S.diagnostics.fonts_count = list.length;
      if (S.view === "drawing" && !isEditingField() && !modalOpen()) render(true);
    });
  }

  // Only the runtime fields a view actually renders trigger a re-render;
  // everything else updates the live chrome/counters in place. Bursts of
  // events are coalesced into one re-render (UI-15).
  const RERENDER_VIEW_ALLOWED = new Set(["home", "mouse", "overlay"]);
  function runtimeViewKey(view, st) {
    if (!st) return "";
    const common = `${st.active ? 1 : 0}|${st.mouse_mode || ""}|${st.region_selecting ? 1 : 0}`;
    if (view === "home") {
      return [common, st.tool, st.canvas, st.text_editing ? 1 : 0, st.display_mode, st.panel_pinned ? 1 : 0, st.panel_visible ? 1 : 0,
        st.can_undo ? 1 : 0, st.can_redo ? 1 : 0, st.object_count, st.selection_count, Math.round((st.zoom || 1) * 100)].join("|");
    }
    if (view === "mouse") return common;
    if (view === "overlay") {
      const mons = (st.monitors || []).map((m) => `${m.id}:${m.label || ""}:${m.is_primary ? 1 : 0}`).join(",");
      return [common, st.target_ok ? 1 : 0, st.display_mode, st.panel_pinned ? 1 : 0, st.monitors ? 1 : 0, mons].join("|");
    }
    return "";
  }
  function scheduleRuntimeRender() {
    clearTimeout(S.runtimeRenderTimer);
    S.runtimeRenderTimer = setTimeout(() => {
      if (!S.settings) return;
      if (modalOpen() || S.recording || S.exporting || S.draggingRange || isEditingField()) {
        S.runtimePendingRender = true;
        return;
      }
      if (RERENDER_VIEW_ALLOWED.has(S.view)) render(true);
      else S.runtimePendingRender = false;
    }, 120);
  }
  function onRuntimeState(state) {
    if (!state) return;
    const prev = S.runtime || {};
    const wasRegion = !!prev.region_selecting;
    S.runtime = state;
    if (S.view === "export") {
      if (state.region_selecting !== wasRegion) {
        renderIfSafe();
      }
      if (state.revision !== prev.revision || state.object_count !== prev.object_count || state.panel_object_count !== prev.panel_object_count) {
        schedulePreview(500);
      }
      return;
    }
    updateLiveDynamic(state);
    if (!RERENDER_VIEW_ALLOWED.has(S.view)) return;
    if (state.text_editing && S.view !== "home") return;
    const key = runtimeViewKey(S.view, state);
    if (key === S.runtimeRenderKey) return;
    S.runtimePendingRender = true;
    scheduleRuntimeRender();
  }

  function updateLiveDynamic(state) {
    updateDynamicChrome();
    if (S.view === "home") {
      const hint = $('[data-live="hero-hint"]');
      if (hint) {
        // Safe HTML from heroHint(); only touch the DOM when the text changed.
        const html = heroHint();
        if (hint._html !== html) { hint.innerHTML = html; hint._html = html; }
      }
      const st = $('[data-live="stat-objects"]');
      if (st) st.textContent = String(state.object_count ?? 0);
    }
    if (S.view === "performance") {
      const msEl = $('[data-live="frame-ms"]');
      if (msEl) msEl.textContent = `${(state.frame_ms || 0).toFixed(1)} ms`;
      const perf = state.perf || {};
      const set = (sel, val) => { const el = $(sel); if (el) el.textContent = val; };
      set('[data-live="perf-fps"]', tf("{value} fps", { value: (perf.fps || 0).toFixed(1) }));
      set('[data-live="perf-p50"]', `${(perf.frame_p50_ms || 0).toFixed(2)} ms`);
      set('[data-live="perf-p95"]', `${(perf.frame_p95_ms || 0).toFixed(2)} ms`);
      set('[data-live="perf-input"]', `${(perf.stroke_p50_ms || 0).toFixed(2)} ms`);
    }
    const perfLine = $('[data-live="perf-line"]');
    if (perfLine && state.perf && S.view === "advanced") {
      perfLine.textContent = perfSummary(state.perf);
    }
  }

  function perfSummary(perf) {
    const p = perf || {};
    return [
      tf("FPS {fps}", { fps: (p.fps || 0).toFixed(1) }),
      tf("frame p50 {p50} ms / p95 {p95} ms", { p50: (p.frame_p50_ms || 0).toFixed(2), p95: (p.frame_p95_ms || 0).toFixed(2) }),
      tf("stroke p50 {p50} ms / p95 {p95} ms", { p50: (p.stroke_p50_ms || 0).toFixed(2), p95: (p.stroke_p95_ms || 0).toFixed(2) }),
      tf("activation {ms} ms", { ms: (p.activation_ms || 0).toFixed(0) }),
    ].join(" · ");
  }

  // -------------------------------------------------------------------------
  // Window buttons
  // -------------------------------------------------------------------------
  winMin?.addEventListener("click", () => { const w = winCtl(); if (w) w.minimize().catch(() => {}); });
  winMax?.addEventListener("click", () => {
    const w = winCtl();
    if (!w) return;
    const run = w.isMaximized ? w.isMaximized().then((m) => (m ? w.unmaximize() : w.maximize())) : w.toggleMaximize();
    Promise.resolve(run).then(() => w.isMaximized && w.isMaximized()).then((m) => syncMaxButton(!!m)).catch(() => {});
  });
  winClose?.addEventListener("click", () => { invoke("hide_main_window").catch(() => {}); });
  (function initMaximizedState() {
    const w = winCtl();
    if (!winMax || !w) return;
    syncMaxButton(false);
    const refresh = () => { try { if (w.isMaximized) w.isMaximized().then((m) => syncMaxButton(!!m)).catch(() => {}); } catch (e) { /* ignore */ } };
    try { if (w.onResized) w.onResized(refresh); } catch (e) { /* ignore */ }
    const tb = $("#titlebar");
    if (tb) tb.addEventListener("dblclick", (ev) => {
      if (ev.target && ev.target.closest && ev.target.closest("button,input,select,textarea,a")) return;
      winMax?.click();
    });
  })();
  // Layout reflow follows the effective width (window width / interface scale).
  window.addEventListener("resize", () => { if (S.settings) applyResponsiveLayout(); });
  try {
    if (typeof ResizeObserver !== "undefined") {
      const shell = $("#shell");
      if (shell) new ResizeObserver(() => { if (S.settings) applyResponsiveLayout(); }).observe(shell);
    }
  } catch (e) { /* ignore */ }

  // React to OS theme changes when "System" is active.
  try {
    window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
      if (S.settings && S.settings.appearance.theme === "system") { applyTheme(); }
    });
  } catch (e) { /* ignore */ }

  // -------------------------------------------------------------------------
  // Boot
  // -------------------------------------------------------------------------
  async function boot() {
    try {
      const info = await invoke("bootstrap");
      S.boot = info;
      S.settings = info.settings;
      // Last backend-confirmed settings: rollback target when a save is rejected.
      S.lastGoodSettings = clone(info.settings);
      S.lastFromBackend = info.settings;
      S.saveRev = 0;
      S.runtime = info.state;
      S.reports = new Map((info.hotkey_reports || []).map((r) => [r.action, r]));
      // 1.0.1: localization table, wizard state, portable flag, crash recovery offer.
      const i18n = info.i18n || {};
      S.i18n = i18n.messages || {};
      S.lang = i18n.resolved || "en";
      S.langSetting = i18n.language || "system";
      S.languages = i18n.languages || [];
      S.firstRun = !!info.first_run;
      S.recovery = info.recovery || null;
      S.settingsRecovered = info.settings_recovered ? { backup: info.settings_backup || "" } : null;
      S.hotkeyWarning = info.hotkey_warning || null;
      loadPaletteHistory();
      applyTheme();
      await migrateLegacyPresets();
      await setupListeners();
      installI18nObserver();
      render(false);
      if (S.firstRun) {
        openWizard();
      } else {
        // Reopen on the section the user left last time.
        let lastView = null;
        try { lastView = localStorage.getItem("luma.lastView"); } catch (e) { /* storage denied */ }
        if (lastView && lastView !== "home" && VIEWS[lastView]) await navigateTo(lastView);
        // Show the release highlights once per version after an update.
        try {
          const ver = whatsNewVersion();
          const seen = localStorage.getItem("luma.seenVersion") || "";
          if (ver && !seen) {
            // Existing installs from before the marker existed: record silently
            // and still show the highlights once.
            localStorage.setItem("luma.seenVersion", ver);
            openWhatsNew(ver);
          } else if (ver && seen !== ver) {
            localStorage.setItem("luma.seenVersion", ver);
            openWhatsNew(ver);
          }
        } catch (e) { /* storage denied */ }
      }
      // Refresh the runtime snapshot in case the overlay reported during boot.
      try {
        const st = await invoke("get_state");
        if (st) onRuntimeState(st);
      } catch (e) { /* ignore */ }
      // Pick up initial export preview lazily when navigating to Export.
      if (info.settings.hotkeys && !info.hotkeys_available) {
        toast(t("Global hotkeys are unavailable in this session. You can still draw from this window or the tray.", "Global hotkeys are unavailable in this session. You can still draw from this window or the tray."), null, "warn");
      }
    } catch (e) {
      document.body.innerHTML = `<div style="padding:40px;font-family:Segoe UI,sans-serif"><h2>Luma Overlay could not start</h2><pre style="white-space:pre-wrap;color:#b00">${esc(String(e))}</pre></div>`;
    }
  }

  boot();
})();
