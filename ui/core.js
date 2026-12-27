/* Luma Overlay — pure, testable frontend helpers (no DOM / Tauri access). */
(function (root, factory) {
  const api = factory();
  root.LumaCore = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof window !== "undefined" ? window : globalThis, function () {
  "use strict";

  function normHex(v) {
    let s = String(v || "").trim();
    if (!s.startsWith("#")) s = "#" + s;
    if (s.length === 4) s = "#" + s[1] + s[1] + s[2] + s[2] + s[3] + s[3];
    if (!/^#[0-9a-fA-F]{6}/.test(s)) return "#000000";
    return s.slice(0, 7).toUpperCase();
  }
  function hexToRgb(hex) {
    const h = normHex(hex).slice(1);
    return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16)];
  }
  function rgbToHex(rgb) {
    return "#" + rgb.map((v) => Math.max(0, Math.min(255, Math.round(v))).toString(16).padStart(2, "0")).join("").toUpperCase();
  }
  function hexA(hex, a) {
    const [r, g, b] = hexToRgb(hex);
    return `rgba(${r}, ${g}, ${b}, ${a})`;
  }
  function mix(h1, h2, t) {
    const a = hexToRgb(h1), b = hexToRgb(h2);
    return rgbToHex([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]);
  }
  function luminance(hex) {
    const [r, g, b] = hexToRgb(hex).map((v) => {
      const s = v / 255;
      return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  }
  // WCAG contrast ratio between two colours (1..21).
  function contrastRatio(a, b) {
    const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
    return (hi + 0.05) / (lo + 0.05);
  }
  // Pick the dark or light ink that reads best on a background.
  function bestTextColor(bg, dark = "#1C1C1E", light = "#F5F5F7") {
    return contrastRatio(dark, bg) >= contrastRatio(light, bg) ? dark : light;
  }
  // Blend `fg` toward `bg` as little as possible while keeping `minRatio`
  // (WCAG AA by default). Returns `fg` when even the pure colour is below it.
  function readableMix(fg, bg, start = 0.62, minRatio = 4.5) {
    for (let f = start; f > 0; f = Math.max(0, +(f - 0.02).toFixed(2))) {
      const candidate = mix(fg, bg, f);
      if (contrastRatio(candidate, bg) >= minRatio) return candidate;
    }
    return fg;
  }
  // Keep `color` as-is when it already passes, otherwise push it toward black
  // or white until it reaches `minRatio` against `bg`.
  function ensureContrast(color, bg, minRatio = 4.5) {
    const base = normHex(color);
    const background = normHex(bg);
    if (contrastRatio(base, background) >= minRatio) return base;
    const target = luminance(background) > 0.5 ? "#000000" : "#FFFFFF";
    for (let f = 0.05; f < 1; f = +(f + 0.05).toFixed(2)) {
      const candidate = mix(base, target, f);
      if (contrastRatio(candidate, background) >= minRatio) return candidate;
    }
    return target;
  }
  // Text tokens for the custom theme: the best base ink plus secondary and
  // tertiary tones that stay readable on the worst of the theme surfaces.
  function customTextTokens(bg, surf) {
    const background = normHex(bg);
    const surface = normHex(surf);
    const text = bestTextColor(surface);
    const backgrounds = [surface, background, mix(background, surface, 0.3), mix(surface, background, 0.5)];
    const worst = backgrounds.reduce(
      (acc, b) => (contrastRatio(text, b) < contrastRatio(text, acc) ? b : acc),
      backgrounds[0]
    );
    const muted = readableMix(text, worst, 0.4);
    const faint = readableMix(text, worst, 0.62);
    const minRatio = Math.min(contrastRatio(muted, worst), contrastRatio(faint, worst));
    return { text, muted, faint, minRatio };
  }
  function formatRange(raw, mul, suffix, dec) {
    return `${(Number(raw) * mul).toFixed(dec)}${suffix}`;
  }
  function formatBytes(n) {
    if (n == null) return "—";
    if (n < 1024) return `${Math.round(n)} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / 1024 / 1024).toFixed(2)} MB`;
  }
  function codeToKey(code, mapOverride) {
    if (!code) return null;
    if (/^Key[A-Z]$/.test(code)) return code.slice(3);
    if (/^Digit[0-9]$/.test(code)) return code.slice(5);
    if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code;
    if (/^Numpad[0-9]$/.test(code)) return "Num" + code.slice(6);
    const map = mapOverride || {
      NumpadAdd: "Num+", NumpadSubtract: "Num-", NumpadMultiply: "Num*", NumpadDivide: "Num/", NumpadDecimal: "Num.",
      Space: "Space", CapsLock: "CapsLock", Tab: "Tab", Enter: "Enter", NumpadEnter: "Enter", Backspace: "Backspace", Escape: "Esc",
      Delete: "Delete", Insert: "Insert", Home: "Home", End: "End", PageUp: "PageUp", PageDown: "PageDown",
      ArrowUp: "Up", ArrowDown: "Down", ArrowLeft: "Left", ArrowRight: "Right",
      PrintScreen: "PrintScreen", ScrollLock: "ScrollLock", Pause: "Pause",
      Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]", Backslash: "\\", Semicolon: ";", Quote: "'",
      Comma: ",", Period: ".", Slash: "/", Backquote: "`",
    };
    return map[code] || null;
  }
  // Case-insensitive AND matching of every whitespace-separated query token.
  // Used by the settings search: "zoom range" finds a row containing both words
  // in any order, while an empty query matches everything.
  function matchesQuery(text, query) {
    const q = String(query || "").trim().toLowerCase();
    if (!q) return true;
    const hay = String(text || "").toLowerCase();
    return q.split(/\s+/).every((token) => hay.includes(token));
  }
  function fuzzyScore(query, text) {
    const q = String(query || "").trim().toLowerCase();
    const s = String(text || "").toLowerCase();
    if (!q) return 0;
    let qi = 0, score = 0, streak = 0, last = -2;
    for (let i = 0; i < s.length && qi < q.length; i++) {
      if (s[i] === q[qi]) {
        streak = i === last + 1 ? streak + 1 : 0;
        last = i;
        score += 10 + streak * 6 + (i === 0 || s[i - 1] === " " || s[i - 1] === ":" ? 8 : 0);
        qi++;
      }
    }
    if (qi < q.length) return -1;
    return score - Math.min(12, s.length - q.length) * 0.25;
  }
  function rankCommands(commands, query, history) {
    const q = String(query || "").trim();
    const hist = Array.isArray(history) ? history : [];
    const scored = [];
    commands.forEach((c, idx) => {
      const sc = q ? fuzzyScore(q, c.label + " " + c.group + " " + (c.hint || "")) : 0;
      if (q && sc < 0) return;
      const hIdx = hist.indexOf(c.id);
      scored.push({ c, sc: sc + (hIdx >= 0 ? 30 - hIdx * 3 : 0), h: hIdx < 0 ? 99 : hIdx, idx });
    });
    scored.sort((a, b) => b.sc - a.sc || a.h - b.h || a.idx - b.idx);
    return scored.map((x) => x.c);
  }

  // Bounded back/forward history for section navigation.
  function createNavHistory(limit = 50) {
    let stack = [];
    let index = -1;
    return {
      push(view) {
        if (index >= 0 && stack[index] === view) return;
        stack = stack.slice(0, index + 1);
        stack.push(view);
        if (stack.length > limit) stack.shift();
        index = stack.length - 1;
      },
      back() {
        if (index <= 0) return null;
        index -= 1;
        return stack[index];
      },
      forward() {
        if (index >= stack.length - 1) return null;
        index += 1;
        return stack[index];
      },
      current() {
        return index >= 0 ? stack[index] : null;
      },
    };
  }

  // -------------------------------------------------------------------------
  // Settings payload helpers (UI-01 / UI-03 / UI-04 / UI-05)
  // -------------------------------------------------------------------------
  // Encode a segmented-control value so the DOM round-trips its JS type.
  // Numbers must stay numbers: the Rust settings structs reject strings.
  function encodeSettingValue(val) {
    if (val !== null && typeof val === "object") return { type: "json", value: JSON.stringify(val) };
    if (typeof val === "number") return { type: "number", value: String(val) };
    if (typeof val === "boolean") return { type: "boolean", value: val ? "true" : "false" };
    return { type: "raw", value: String(val) };
  }
  function decodeSettingValue(type, raw) {
    if (type === "json") return JSON.parse(raw);
    if (type === "number") {
      const n = Number(raw);
      return Number.isFinite(n) ? n : raw;
    }
    if (type === "boolean") return raw === "true";
    return raw;
  }
  // Monitor selector option values must match Rust's MonitorSelection serde
  // shape: {kind:"all"} | {kind:"primary"} | {index:N} (no extra `kind`).
  function monitorValueForOption(id) {
    return { index: Number(id) || 0 };
  }
  function parseMonitorValue(raw) {
    if (raw === "all") return { kind: "all" };
    if (raw === "primary") return { kind: "primary" };
    let obj = raw;
    if (typeof raw === "string") {
      try { obj = JSON.parse(raw); } catch (e) { return { kind: "all" }; }
    }
    if (obj && typeof obj === "object" && Number.isFinite(Number(obj.index))) {
      return { index: Number(obj.index) || 0 };
    }
    if (obj && typeof obj === "object" && (obj.kind === "primary" || obj.kind === "all")) return { kind: obj.kind };
    return { kind: "all" };
  }

  // Comparable key for <option value> / selected matching: "all" | "primary" | {"index":N}.
  function monitorOptionKey(sel) {
    const p = parseMonitorValue(sel);
    return p.index !== undefined ? JSON.stringify({ index: p.index }) : p.kind || "all";
  }

  // Deep structural equality for JSON-like settings values.
  function deepEqual(a, b) {
    if (a === b) return true;
    if (a == null || b == null || typeof a !== typeof b) return false;
    if (typeof a !== "object") return false;
    const aArr = Array.isArray(a), bArr = Array.isArray(b);
    if (aArr !== bArr) return false;
    if (aArr) {
      if (a.length !== b.length) return false;
      for (let i = 0; i < a.length; i++) if (!deepEqual(a[i], b[i])) return false;
      return true;
    }
    const ka = Object.keys(a), kb = Object.keys(b);
    if (ka.length !== kb.length) return false;
    for (const k of ka) {
      if (!Object.prototype.hasOwnProperty.call(b, k) || !deepEqual(a[k], b[k])) return false;
    }
    return true;
  }
  const UNSAFE_PATH_KEYS = new Set(["__proto__", "constructor", "prototype"]);
  function isSafePath(path) {
    if (typeof path !== "string" || !path) return false;
    return path.split(".").every((k) => k.length > 0 && !UNSAFE_PATH_KEYS.has(k));
  }
  function getPath(obj, path) {
    if (!isSafePath(path) || obj == null) return undefined;
    let acc = obj;
    for (const k of path.split(".")) {
      if (acc == null || typeof acc !== "object" || !Object.prototype.hasOwnProperty.call(acc, k)) return undefined;
      acc = acc[k];
    }
    return acc;
  }
  function setPath(obj, path, value) {
    if (!isSafePath(path) || obj == null || typeof obj !== "object") return false;
    const keys = path.split(".");
    const inherited = (o, k) => !Object.prototype.hasOwnProperty.call(o, k) && k in o;
    let cur = obj;
    for (let i = 0; i < keys.length - 1; i++) {
      const k = keys[i];
      if (inherited(cur, k)) return false;
      if (!Object.prototype.hasOwnProperty.call(cur, k) || cur[k] == null) {
        cur[k] = {};
      } else if (typeof cur[k] !== "object") {
        return false;
      }
      cur = cur[k];
    }
    const last = keys[keys.length - 1];
    if (inherited(cur, last)) return false;
    cur[last] = value;
    return true;
  }

  // Three-way reconciliation of a save response: `base` is what was sent,
  // `canonical` is what the backend accepted/clamped and returned, `local` is
  // the current state which may already contain newer edits. Backend changes
  // are adopted unless the user changed that value after the request started.
  function mergeCanonical(base, canonical, local) {
    const clone = (v) => (v === undefined ? undefined : JSON.parse(JSON.stringify(v)));
    const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
    const b = base === undefined ? {} : base;
    const c = canonical === undefined ? {} : canonical;
    const l = local === undefined ? {} : local;
    if (!isObj(b) || !isObj(c) || !isObj(l)) {
      return deepEqual(l, b) ? clone(c) : clone(l);
    }
    const out = {};
    const keys = new Set([...Object.keys(b), ...Object.keys(c), ...Object.keys(l)]);
    for (const k of keys) {
      if (UNSAFE_PATH_KEYS.has(k)) continue;
      const hasB = Object.prototype.hasOwnProperty.call(b, k);
      const hasC = Object.prototype.hasOwnProperty.call(c, k);
      const hasL = Object.prototype.hasOwnProperty.call(l, k);
      if (!hasC) {
        if (hasL && (!hasB || !deepEqual(l[k], b[k]))) out[k] = clone(l[k]);
        continue;
      }
      if (!hasL) {
        if (!hasB) out[k] = clone(c[k]);
        continue;
      }
      out[k] = mergeCanonical(hasB ? b[k] : undefined, c[k], l[k]);
    }
    return out;
  }

  // Keep changes that originated elsewhere (overlay, tray, second window) while
  // local edits are still being saved.
  function mergeExternalFields(inc, sent, local) {
    if (!inc || !sent || !local) return local;
    const eq = (x, y) => JSON.stringify(x) === JSON.stringify(y);
    const copyIfChanged = (src, keys) => {
      for (const k of keys) {
        const path = src + "." + k;
        if (!eq(getPath(inc, path), getPath(sent, path))) {
          const v = getPath(inc, path);
          if (v !== undefined) setPath(local, path, JSON.parse(JSON.stringify(v)));
        }
      }
    };
    copyIfChanged("overlay.panel", ["x", "y", "width", "height", "pinned"]);
    if (!eq(getPath(inc, "appearance.toolbar_position"), getPath(sent, "appearance.toolbar_position"))) {
      const v = getPath(inc, "appearance.toolbar_position");
      if (v !== undefined) setPath(local, "appearance.toolbar_position", JSON.parse(JSON.stringify(v)));
    }
    copyIfChanged("drawing", ["tool", "color", "size", "opacity", "fill_enabled", "fill_color", "grid_enabled", "recent_colors"]);
    if (!eq(getPath(inc, "export.region"), getPath(sent, "export.region"))) {
      const region = getPath(inc, "export.region");
      if (region !== undefined) {
        setPath(local, "export.region", JSON.parse(JSON.stringify(region)));
        const incScope = getPath(inc, "export.scope");
        if (getPath(sent, "export.scope") !== "selected_region" && incScope === "selected_region") setPath(local, "export.scope", "selected_region");
      }
    }
    return local;
  }

  // Validate tool presets read back from localStorage before they are applied.
  function sanitizePreset(p, allowedTools) {
    if (!p || typeof p !== "object" || Array.isArray(p)) return null;
    const name = typeof p.name === "string" ? p.name.trim().slice(0, 60) : "";
    if (!name) return null;
    let tool = typeof p.tool === "string" && /^[a-z0-9_]{1,40}$/.test(p.tool) ? p.tool : "pen";
    if (Array.isArray(allowedTools) && !allowedTools.includes(tool)) tool = "pen";
    const clamp = (v, lo, hi, def) => {
      const n = Number(v);
      return Number.isFinite(n) ? Math.min(hi, Math.max(lo, n)) : def;
    };
    return {
      name,
      tool,
      color: normHex(p.color),
      size: clamp(p.size, 0.5, 64, 3),
      opacity: clamp(p.opacity, 0.05, 1, 1),
      smoothing: clamp(p.smoothing, 0, 1, 0),
    };
  }
  function sanitizePresets(list, allowedTools) {
    if (!Array.isArray(list)) return [];
    return list.map((p) => sanitizePreset(p, allowedTools)).filter(Boolean).slice(0, 12);
  }

  // Export previews must be inline base64 raster images — never arbitrary URLs.
  function isSafePreviewDataUrl(url) {
    return typeof url === "string" && /^data:image\/(png|jpeg);base64,[A-Za-z0-9+/=]+$/.test(url);
  }

  // -------------------------------------------------------------------------
  // Rich text: translations may contain <b>…</b> only. Everything else is
  // escaped, so catalogue strings can never inject markup (UI-16).
  // -------------------------------------------------------------------------
  function escapeHtml(s) {
    return String(s == null ? "" : s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  }
  function richTextSegments(raw) {
    const s = String(raw == null ? "" : raw);
    const out = [];
    const re = /<b>([\s\S]*?)<\/b>/g;
    let last = 0, m;
    while ((m = re.exec(s))) {
      if (m.index > last) out.push({ text: s.slice(last, m.index), bold: false });
      out.push({ text: m[1], bold: true });
      last = re.lastIndex;
    }
    if (last < s.length) out.push({ text: s.slice(last), bold: false });
    return out;
  }
  function richTextToHtml(raw) {
    return richTextSegments(raw)
      .map((seg) => (seg.bold ? `<b>${escapeHtml(seg.text)}</b>` : escapeHtml(seg.text)))
      .join("");
  }
  // Templates may keep trusted HTML only for explicitly listed htmlVars
  // (e.g. keycaps built by the UI); every other character is escaped.
  function renderRichTemplate(tpl, textVars, htmlVars) {
    const tokens = [];
    let s = String(tpl == null ? "" : tpl);
    const hv = htmlVars || {};
    for (const name of Object.keys(hv)) {
      const token = `\uE000${tokens.length}\uE001`;
      tokens.push(hv[name] == null ? "" : String(hv[name]));
      s = s.split(`{${name}}`).join(token);
    }
    const tv = textVars || {};
    s = s.replace(/\{(\w+)\}/g, (all, k) => (tv[k] != null ? String(tv[k]) : all));
    let html = richTextToHtml(s);
    for (let i = 0; i < tokens.length; i++) html = html.split(`\uE000${i}\uE001`).join(tokens[i]);
    return html;
  }

  // -------------------------------------------------------------------------
  // Focus preservation key (UI-02): identify a control across a re-render.
  // -------------------------------------------------------------------------
  const FOCUS_ATTRS = ["data-set", "data-click", "data-view", "data-path", "data-action", "data-tool", "data-mode", "data-cmd", "data-id", "data-lang", "data-format", "data-kind", "data-shape", "data-value", "data-index", "data-toast-reveal"];
  function pickFocusAttrs(attrs) {
    const out = {};
    for (const k of FOCUS_ATTRS) {
      if (attrs && attrs[k] != null && attrs[k] !== "") out[k] = String(attrs[k]);
    }
    return out;
  }
  function focusSignature(id, attrs) {
    const picked = pickFocusAttrs(attrs);
    return JSON.stringify([id || "", FOCUS_ATTRS.filter((k) => k in picked).map((k) => [k, picked[k]])]);
  }
  function sameFocus(idA, attrsA, idB, attrsB) {
    return focusSignature(idA, attrsA) === focusSignature(idB, attrsB);
  }

  return {
    normHex, hexToRgb, rgbToHex, hexA, mix, luminance, contrastRatio, bestTextColor, readableMix, ensureContrast, customTextTokens,
    createNavHistory, formatRange, formatBytes, codeToKey, matchesQuery, fuzzyScore, rankCommands,
    encodeSettingValue, decodeSettingValue, monitorValueForOption, parseMonitorValue, monitorOptionKey, deepEqual, isSafePath, getPath, setPath,
    mergeCanonical, mergeExternalFields, sanitizePreset, sanitizePresets, isSafePreviewDataUrl,
    escapeHtml, richTextSegments, richTextToHtml, renderRichTemplate, FOCUS_ATTRS, pickFocusAttrs, focusSignature, sameFocus,
  };
});
