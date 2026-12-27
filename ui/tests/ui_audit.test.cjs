"use strict";
// Regression tests for the 2026-12-23 UI audit findings (UI-01 … UI-27).
// Pure Node: core.js helpers, static source contracts and locale catalogues.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const core = require("../core.js");

const UI_DIR = path.join(__dirname, "..");
const ROOT = path.join(UI_DIR, "..");
const LOCALES_DIR = path.join(ROOT, "locales");
const APP_JS = fs.readFileSync(path.join(UI_DIR, "app.js"), "utf8");
const INDEX_HTML = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
const STYLES_CSS = fs.readFileSync(path.join(UI_DIR, "styles.css"), "utf8");
const LOCALE_CODES = ["en", "ru", "hy", "de", "fr", "es", "it", "pt", "pl", "tr", "zh-CN", "ja", "ko"];

const contains = (source, re, label) => assert.ok(re.test(source), `${label || "source"}: expected to match ${re}`);
const readRaw = (code) => fs.readFileSync(path.join(LOCALES_DIR, code + ".json"));
const loadLocale = (code) => JSON.parse(readRaw(code).toString("utf8"));
const en = loadLocale("en");
const locales = Object.fromEntries(LOCALE_CODES.map((c) => [c, loadLocale(c)]));

// ---------------------------------------------------------------------------
// UI-01: segmented option typing
// ---------------------------------------------------------------------------
test("UI-01: encoded segmented values decode back with their JS type", () => {
  for (const n of [30, 60, 120, 0.5, 1, 2, 4, 0.25]) {
    const enc = core.encodeSettingValue(n);
    assert.equal(enc.type, "number");
    const dec = core.decodeSettingValue(enc.type, enc.value);
    assert.equal(typeof dec, "number", `value ${n} must stay numeric`);
    assert.equal(dec, n);
  }
  const obj = { index: 2 };
  assert.deepEqual(core.encodeSettingValue(obj), { type: "json", value: '{"index":2}' });
  assert.deepEqual(core.decodeSettingValue("json", '{"index":2}'), obj);
  assert.deepEqual(core.encodeSettingValue("hold"), { type: "raw", value: "hold" });
  assert.equal(core.decodeSettingValue("raw", "hold"), "hold");
  assert.equal(core.decodeSettingValue("boolean", "true"), true);
  assert.equal(core.decodeSettingValue("boolean", "false"), false);
});

test("UI-01: segHtml and the set-setting click handler use the typed helpers", () => {
  const seg = APP_JS.slice(APP_JS.indexOf("function segHtml("), APP_JS.indexOf("function rangeHtml("));
  contains(seg, /Core\.encodeSettingValue\(val\)/);
  contains(seg, /data-type="\$\{enc\.type\}"/);
  const click = APP_JS.slice(APP_JS.indexOf('case "set-setting":'), APP_JS.indexOf('case "set-mode":'));
  contains(click, /Core\.decodeSettingValue\(type, el\.dataset\.value\)/);
});

// ---------------------------------------------------------------------------
// UI-03: monitor selector shape
// ---------------------------------------------------------------------------
test("UI-03: monitor option values match Rust MonitorSelection serde shape", () => {
  const opt = JSON.stringify(core.monitorValueForOption(2));
  assert.equal(opt, JSON.stringify({ index: 2 }));
  assert.equal(core.monitorOptionKey({ index: 2 }), opt);
  assert.equal(core.monitorOptionKey(JSON.parse(opt)), opt);
  assert.equal(core.monitorOptionKey({ kind: "index", index: 2 }), opt, "legacy {kind:'index'} still selects the option");
  assert.equal(core.monitorOptionKey({ kind: "all" }), "all");
  assert.equal(core.monitorOptionKey({ kind: "primary" }), "primary");
  assert.deepEqual(core.parseMonitorValue(opt), { index: 2 });
  assert.deepEqual(core.parseMonitorValue("all"), { kind: "all" });
  assert.deepEqual(core.parseMonitorValue("primary"), { kind: "primary" });
  assert.ok(!/kind:\s*"index"/.test(APP_JS), "the fake kind:'index' monitor value must not come back");
});

// ---------------------------------------------------------------------------
// UI-04 / UI-05: save reconciliation
// ---------------------------------------------------------------------------
test("UI-04: mergeCanonical adopts clamped backend values when local did not change", () => {
  const base = { general: { launch_at_startup: true }, performance: { target_fps: 60 }, drawing: { size: 4, color: "#FF0000" }, export: { scale: 1 } };
  const canonical = JSON.parse(JSON.stringify(base));
  canonical.general.launch_at_startup = false; // registry write failed in Rust
  canonical.performance.target_fps = 30; // clamped by sanitize()
  assert.deepEqual(core.mergeCanonical(base, canonical, base), canonical);
});

test("UI-04: mergeCanonical keeps edits made after the request snapshot", () => {
  const base = { general: { launch_at_startup: true }, drawing: { size: 4, color: "#FF0000", recent_colors: ["#111111"] }, hotkeys: { bindings: { undo: "Ctrl+Z" } } };
  const canonical = { general: { launch_at_startup: false }, drawing: { size: 4, color: "#FF0000", recent_colors: ["#111111"] }, hotkeys: { bindings: {} } };
  const local = { general: { launch_at_startup: true }, drawing: { size: 9, color: "#00FF00", recent_colors: ["#111111", "#222222"] }, hotkeys: { bindings: { undo: "Ctrl+Z", redo: "Ctrl+Y" } } };
  const merged = core.mergeCanonical(base, canonical, local);
  assert.equal(merged.general.launch_at_startup, false, "backend rollback is adopted");
  assert.equal(merged.drawing.size, 9, "newer local edit survives");
  assert.equal(merged.drawing.color, "#00FF00", "newer local edit survives");
  assert.deepEqual(merged.drawing.recent_colors, ["#111111", "#222222"], "newer array edit survives");
  assert.deepEqual(merged.hotkeys.bindings, { redo: "Ctrl+Y" }, "unchanged binding follows the backend removal; a newly added local binding survives");
  // Without newer edits the backend-canonical object wins wholesale.
  assert.deepEqual(core.mergeCanonical(base, canonical, base), canonical);
});

test("UI-04: mergeExternalFields copies overlay-originated changes without clobbering local ones", () => {
  const sent = {
    overlay: { panel: { x: 10, y: 20, width: 400, height: 300, pinned: false } },
    appearance: { toolbar_position: { x: 1, y: 2 } },
    drawing: { tool: "pen", color: "#FF0000", size: 4, opacity: 1, fill_enabled: false, fill_color: "#FFFFFF", grid_enabled: false, recent_colors: ["#FF0000"] },
    export: { region: null, scope: "all_displays" },
  };
  const inc = JSON.parse(JSON.stringify(sent));
  inc.overlay.panel.x = 55;
  inc.appearance.toolbar_position = { x: 9, y: 9 };
  inc.drawing.size = 7;
  inc.drawing.color = "#0000FF";
  inc.export.region = { x: 1, y: 2, width: 30, height: 40 };
  inc.export.scope = "selected_region";
  const local = JSON.parse(JSON.stringify(sent));
  local.drawing.opacity = 0.5; // newer local edit to a field the backend did not change
  core.mergeExternalFields(inc, sent, local);
  assert.equal(local.overlay.panel.x, 55);
  assert.deepEqual(local.appearance.toolbar_position, { x: 9, y: 9 });
  assert.equal(local.drawing.size, 7);
  assert.equal(local.drawing.color, "#0000FF", "external colour change (toolbar picker) is applied");
  assert.equal(local.drawing.opacity, 0.5, "unrelated local edit is preserved");
  assert.deepEqual(local.export.region, { x: 1, y: 2, width: 30, height: 40 });
  assert.equal(local.export.scope, "selected_region");
});

test("UI-04/UI-05: every settings write goes through the single save queue", () => {
  const direct = APP_JS.match(/invoke\("update_settings"/g) || [];
  assert.equal(direct.length, 1, "update_settings may only be invoked by runSaveLoop");
  contains(APP_JS, /S\.lastGoodSettings = clone\(info\.settings\)/, APP_JS);
  contains(APP_JS, /function onSaveFailure\(/, APP_JS);
  contains(APP_JS, /S\.settings = fallback/, APP_JS);
  contains(APP_JS, /function settleSaves\(/, APP_JS);
  const applyLang = APP_JS.slice(APP_JS.indexOf("async function applyLanguage("), APP_JS.indexOf("async function applySettingNow("));
  contains(applyLang, /scheduleSettingsSave\(\);\s*await flushSettings\(\);/);
  const applyNow = APP_JS.slice(APP_JS.indexOf("async function applySettingNow("), APP_JS.indexOf("// ---- First-run wizard"));
  contains(applyNow, /scheduleSettingsSave\(\);\s*await flushSettings\(\);/);
});

// ---------------------------------------------------------------------------
// UI-20 / UI-25 / UI-27: validation helpers
// ---------------------------------------------------------------------------
test("UI-20: tool presets from localStorage are validated and clamped", () => {
  assert.equal(core.sanitizePreset(null), null);
  assert.equal(core.sanitizePreset("x"), null);
  assert.equal(core.sanitizePreset({ tool: "pen" }), null, "nameless preset rejected");
  const p = core.sanitizePreset({ name: "  My pen  ", tool: "evil<script>", color: "nope", size: 9999, opacity: -5, smoothing: "abc" }, ["pen", "marker"]);
  assert.deepEqual(p, { name: "My pen", tool: "pen", color: "#000000", size: 64, opacity: 0.05, smoothing: 0 });
  const marker = core.sanitizePreset({ name: "M", tool: "marker", color: "#abc", size: 5, opacity: 0.5, smoothing: 0.25 }, ["pen", "marker"]);
  assert.equal(marker.tool, "marker");
  assert.equal(marker.color, "#AABBCC");
  assert.equal(marker.size, 5);
  const list = core.sanitizePresets([null, 3, { name: "" }, { name: "ok", tool: "pen" }], ["pen"]);
  assert.equal(list.length, 1);
  assert.equal(list[0].name, "ok");
  assert.deepEqual(core.sanitizePresets("not-an-array"), []);
});

test("UI-25: export preview accepts only inline base64 PNG/JPEG data URLs", () => {
  assert.equal(core.isSafePreviewDataUrl("data:image/png;base64,iVBORw0KGgo="), true);
  assert.equal(core.isSafePreviewDataUrl("data:image/jpeg;base64,/9j/4AAQSkZJRg=="), true);
  assert.equal(core.isSafePreviewDataUrl("data:image/png;base64,AAAA\" onerror=\"alert(1)"), false);
  assert.equal(core.isSafePreviewDataUrl("data:image/svg+xml;base64,PHN2Zz4="), false);
  assert.equal(core.isSafePreviewDataUrl("javascript:alert(1)"), false);
  assert.equal(core.isSafePreviewDataUrl("https://example.com/x.png"), false);
  assert.equal(core.isSafePreviewDataUrl(null), false);
  // The preview DOM is built with createElement + img.src, never innerHTML.
  const upd = APP_JS.slice(APP_JS.indexOf("function updatePreviewDom()"), APP_JS.indexOf("async function doExport()"));
  contains(upd, /document\.createElement\("img"\)/);
  contains(upd, /img\.src = preview\.data_url/);
  assert.ok(!/src="\$\{preview\.data_url\}"/.test(APP_JS));
});

test("UI-27: getPath/setPath refuse prototype-polluting path segments", () => {
  for (const bad of ["__proto__.polluted", "constructor.prototype.polluted", "a.prototype.x", "__proto__", "constructor", "prototype", "", "a..b"]) {
    assert.equal(core.isSafePath(bad), false, bad);
    const target = {};
    assert.equal(core.setPath(target, bad, "yes"), false, bad);
    assert.equal(({}).polluted, undefined);
  }
  const obj = { a: { b: 1 } };
  assert.equal(core.getPath(obj, "a.b"), 1);
  assert.equal(core.setPath(obj, "a.c", 2), true);
  assert.equal(obj.a.c, 2);
  assert.equal(core.setPath(obj, "a.b.c", 3), false, "primitive intermediates are not overwritten");
  assert.equal(obj.a.b, 1);
  // Inherited Object.prototype members are never returned as setting values.
  assert.equal(core.getPath(obj, "toString"), undefined);
  assert.equal(core.getPath(obj, "a.constructor"), undefined);
  assert.equal(core.setPath(obj, "toString", 1), false);
  assert.equal(typeof ({}).toString, "function");
});

// ---------------------------------------------------------------------------
// UI-16: rich text safety
// ---------------------------------------------------------------------------
test("UI-16: richTextToHtml keeps only <b> and escapes everything else", () => {
  assert.equal(core.richTextToHtml("Record one in <b>Hotkeys</b> settings"), "Record one in <b>Hotkeys</b> settings");
  assert.equal(core.richTextToHtml('<img src=x onerror="alert(1)"><script>alert(1)</script><b>ok</b>'),
    "&lt;img src=x onerror=&quot;alert(1)&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;<b>ok</b>");
  assert.equal(core.richTextToHtml("<b><i>x</i></b>"), "<b>&lt;i&gt;x&lt;/i&gt;</b>");
  assert.equal(core.richTextToHtml("a & b"), "a &amp; b");
});

test("UI-16: renderRichTemplate escapes catalogue text but keeps trusted html vars", () => {
  const keys = '<span class="keys"><span class="kbd">F1</span></span>';
  const out = core.renderRichTemplate("Hold {keys} to draw <b>{mode}</b> — <img src=x onerror=alert(1)>", { mode: "<script>" }, { keys });
  assert.equal(out, `Hold ${keys} to draw <b>&lt;script&gt;</b> — &lt;img src=x onerror=alert(1)&gt;`);
  const plain = core.renderRichTemplate("Press <b>Esc</b> & <b>F3</b>", {}, {});
  assert.equal(plain, "Press <b>Esc</b> &amp; <b>F3</b>");
  // noteHtml / heroHint no longer concatenate translations into innerHTML raw.
  const note = APP_JS.slice(APP_JS.indexOf("function noteHtml("), APP_JS.indexOf("function rowHtml("));
  contains(note, /Core\.richTextToHtml\(localized\)/);
  const hint = APP_JS.slice(APP_JS.indexOf("function heroHint("), APP_JS.indexOf("// Shell rendering"));
  assert.ok(!/return tf\(/.test(hint), "heroHint must not return raw tf() output");
  contains(hint, /tRich\(/);
});

// ---------------------------------------------------------------------------
// UI-02: focus keys
// ---------------------------------------------------------------------------
test("UI-02: focusSignature is stable across attribute order and distinguishes controls", () => {
  const a = core.focusSignature("", { "data-click": "set-setting", "data-path": "performance.target_fps", "data-value": "60" });
  const b = core.focusSignature("", { "data-value": "60", "data-path": "performance.target_fps", "data-click": "set-setting", "unrelated": "x" });
  assert.equal(a, b);
  const c = core.focusSignature("", { "data-click": "set-setting", "data-path": "performance.target_fps", "data-value": "120" });
  assert.notEqual(a, c);
  assert.equal(core.sameFocus("", { "data-set": "hotkeys.enabled", nope: 1 }, "", { "data-set": "hotkeys.enabled" }), true);
  assert.equal(core.sameFocus("left", {}, "right", {}), false);
  assert.equal(core.focusSignature("", {}), '["",[]]');
  // Smoke check that render() captures and restores focus.
  contains(APP_JS, /const focus = opts\.moveFocus \? null : captureFocus\(\);/, APP_JS);
  contains(APP_JS, /restoreFocus\(focus\)/, APP_JS);
});

// ---------------------------------------------------------------------------
// UI-06 / UI-07: locale integrity and coverage
// ---------------------------------------------------------------------------
const placeholdersOf = (s) => {
  const out = [];
  const re = /\{(\w+)\}/g;
  let m;
  while ((m = re.exec(s))) out.push(m[1]);
  return [...new Set(out)].sort().join(",");
};

test("locales: all 13 files are BOM-less UTF-8 JSON with identical key sets", () => {
  const enKeys = Object.keys(en).sort();
  for (const code of LOCALE_CODES) {
    const raw = readRaw(code);
    assert.notEqual(raw[0], 0xef, `${code}.json has a BOM`);
    const text = raw.toString("utf8");
    assert.ok(!text.includes("\uFFFD"), `${code}.json is not valid UTF-8`);
    assert.ok(!text.includes("\r\n"), `${code}.json has CRLF line endings`);
    assert.ok(text.endsWith("\n"), `${code}.json should end with a newline`);
    const loc = locales[code];
    assert.deepEqual(Object.keys(loc).sort(), enKeys, `${code}.json key parity`);
    for (const k of enKeys) {
      assert.equal(typeof loc[k], "string", `${code}.${k} must be a string`);
      assert.ok(loc[k].trim().length > 0, `${code}.${k} is empty`);
      assert.equal(placeholdersOf(loc[k]), placeholdersOf(en[k]), `${code}.${k} placeholder mismatch`);
      assert.equal((loc[k].match(/<b>/g) || []).length, (en[k].match(/<b>/g) || []).length, `${code}.${k} <b> count`);
      assert.equal((loc[k].match(/<\/b>/g) || []).length, (en[k].match(/<\/b>/g) || []).length, `${code}.${k} </b> count`);
      const stripped = loc[k].replace(/<\/?b>/g, "");
      assert.ok(!/[<>]/.test(stripped), `${code}.${k} contains unexpected markup`);
      assert.ok(!/\son[a-z]+\s*=/i.test(stripped) && !/javascript:/i.test(stripped), `${code}.${k} contains an event handler`);
    }
  }
});

test("UI-06: non-English locales translate sentence-like strings", () => {
  // Small explicit allow-list: identical in the target language on purpose.
  const ALLOW_IDENTICAL = new Set([
    "30 fps", "60 fps", "120 fps", "300 fps", "{value} fps", "FPS {fps}",
    "PNG · transparent", // correct German and French
    "Version {version} · {os}", // correct German and French
    "activation {ms} ms", // correct French
  ]);
  const offenders = [];
  for (const code of LOCALE_CODES) {
    if (code === "en") continue;
    for (const [k, v] of Object.entries(en)) {
      if (v.length > 12 && /\s/.test(v) && locales[code][k] === v && !ALLOW_IDENTICAL.has(v)) offenders.push(`${code}: ${JSON.stringify(v)}`);
    }
  }
  assert.deepEqual(offenders, [], "untranslated sentence-like values equal to English");
});

test("UI-06: Armenian catalogue has no English copies (Rust parity test)", () => {
  const hy = locales["hy"];
  const same = Object.keys(en).filter((k) => hy[k] === en[k]);
  assert.deepEqual(same, []);
});

test("UI-06: the language claim no longer promises every message is translated", () => {
  contains(en["language.note"], /Most of the Luma interface is translated/);
  contains(en["language.note"], /technical messages may still appear in English/);
  assert.ok(!/Every Luma screen, dialog and message is translated/.test(APP_JS));
  for (const code of LOCALE_CODES) {
    if (code === "en") continue;
    assert.notEqual(locales[code]["language.note"], en["language.note"], `${code} keeps the old/matching claim`);
  }
});

test("UI-07: every literal t()/tf()/tRich()/noteHtml() key exists in en.json", () => {
  const keys = new Set();
  for (const m of APP_JS.matchAll(/\b(?:t|tf|tRich|noteHtml)\(\s*"((?:[^"\\]|\\.)*)"/g)) {
    const k = JSON.parse('"' + m[1] + '"');
    if (!k.endsWith(".")) keys.add(k); // dynamic prefixes like "check." + id
  }
  for (const m of APP_JS.matchAll(/\b(?:t|tf|tRich|noteHtml)\(\s*'((?:[^'\\]|\\.)*)'/g)) {
    if (!m[1].endsWith(".")) keys.add(m[1]);
  }
  assert.ok(keys.size > 150, `expected a meaningful key sample, got ${keys.size}`);
  const missing = [...keys].filter((k) => !(k in en)).sort();
  assert.deepEqual(missing, []);
});

test("UI-07: previously missing keys are present in all locales", () => {
  const required = [
    "Works only while the overlay is visible", "Copy path", "selfcheck.title", "check.title", "palette.title",
    "Copy report", "Copied to clipboard", "Recent colours cleared", "Saved sessions", "Sessions folder",
    "Save current session", "Create shapes from text", "Create shapes", "Backdrop strength",
    "Enable the alignment grid first", "Click-through (F3)", "Cycle mouse modes", "Unavailable in this session",
    "Disabled", "Not detected", "Save settings now", "Unsaved changes — click to save now", "Search this page…",
    "Search this page", "Clear search", "Primary navigation",
  ];
  for (const code of LOCALE_CODES) {
    for (const k of required) assert.ok(k in locales[code], `${code}.json missing ${JSON.stringify(k)}`);
  }
});

test("UI-07: static HTML i18n attributes exist in en.json", () => {
  const attrs = /(?:^|\s)(title|aria-label|placeholder|alt)="([^"]+)"/g;
  let count = 0;
  for (const m of INDEX_HTML.matchAll(attrs)) {
    count++;
    assert.ok(m[2] in en, `index.html ${m[1]}="${m[2]}" has no catalogue entry`);
  }
  assert.ok(count >= 8, "expected static i18n attributes in index.html");
});

// Raw-hardcoded-English scan (UI-07 regression guard): every text node inside
// template literals (after dropping ${…} interpolations) must be a catalogue
// key or one of the few intentional technical/boot strings.
test("UI-07: no raw user-visible English text nodes remain in templates", () => {
  const ALLOW = new Set(["Ctrl", "WebView2", "Luma Overlay", "Luma Overlay could not start"]);
  const templates = [];
  let i = 0;
  while (i < APP_JS.length) {
    if (APP_JS[i] === "`") {
      let j = i + 1, depth = 0, out = "";
      while (j < APP_JS.length) {
        const c = APP_JS[j];
        if (c === "\\") { out += APP_JS.slice(j, j + 2); j += 2; continue; }
        if (c === "$" && APP_JS[j + 1] === "{") { depth++; out += "${"; j += 2; continue; }
        if (depth > 0) {
          if (c === "{") depth++;
          else if (c === "}") depth--;
          if (depth === 0) out += "}";
          j++; continue;
        }
        if (c === "`") break;
        out += c; j++;
      }
      templates.push(out);
      i = j + 1;
    } else i++;
  }
  const offenders = new Set();
  for (const tpl of templates) {
    const clean = tpl.replace(/\$\{/g, " ");
    for (const m of clean.matchAll(/>([^<>]+)</g)) {
      const text = m[1].replace(/\s+/g, " ").trim();
      if (!text || !/[A-Za-z]{2,}/.test(text)) continue;
      if (/[;=(){}]/.test(text)) continue;
      if (text in en || ALLOW.has(text)) continue;
      offenders.add(text);
    }
  }
  assert.ok(templates.length > 50);
  assert.deepEqual([...offenders], []);
});

// ---------------------------------------------------------------------------
// Accessibility / motion / layout source contracts (UI-10, UI-11, UI-12, UI-13)
// ---------------------------------------------------------------------------
test("UI-10/UI-11: ARIA state and palette option tabindex are emitted", () => {
  contains(APP_JS, /role="radiogroup"/, APP_JS);
  contains(APP_JS, /role="radio" aria-checked="\$\{on\}"/, APP_JS);
  contains(APP_JS, /aria-current="page"/, APP_JS);
  contains(APP_JS, /aria-pressed="\$\{on\}"/, APP_JS);
  contains(APP_JS, /role="option" tabindex="-1"/, APP_JS);
});

test("UI-12: reduced-motion CSS block exists and JS scrolls respect it", () => {
  contains(STYLES_CSS, /@media \(prefers-reduced-motion: reduce\)/, STYLES_CSS);
  contains(STYLES_CSS, /animation: none !important; transition: none !important; scroll-behavior: auto !important;/, STYLES_CSS);
  contains(APP_JS, /const reducedMotion = \(\) =>/, "reduced-motion helper");
  assert.ok(!/behavior: "smooth"/.test(APP_JS), "smooth scrolling must go through scrollBehavior()");
  contains(APP_JS, /behavior: scrollBehavior\(\)/, APP_JS);
});

test("UI-13: layout follows effective width and scales overlays", () => {
  contains(APP_JS, /function applyResponsiveLayout\(\)/, APP_JS);
  contains(APP_JS, /classList\.toggle\("eff-narrow"/, APP_JS);
  contains(APP_JS, /classList\.toggle\("eff-compact"/, APP_JS);
  contains(STYLES_CSS, /html\.eff-narrow \.two-col/, STYLES_CSS);
  contains(STYLES_CSS, /html\.eff-compact \.row \{ flex-wrap: wrap;/, STYLES_CSS);
  contains(STYLES_CSS, /#toasts \{ zoom: var\(--ui-scale\); \}/, STYLES_CSS);
  contains(STYLES_CSS, /#modal-root \.modal,\s*#modal-root \.palette \{ zoom: var\(--ui-scale\)/, "scaled dialogs");
});
