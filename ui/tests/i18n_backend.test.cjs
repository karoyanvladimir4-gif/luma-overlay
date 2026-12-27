// Regression guard for backend-generated (Rust) toast messages: every
// user-facing template must be covered either by an exact catalogue key or by
// a BACKEND_PATTERNS regex that maps to an existing key in all locales.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.join(__dirname, "..", "..");
const app = fs.readFileSync(path.join(ROOT, "ui", "app.js"), "utf8");
const en = JSON.parse(fs.readFileSync(path.join(ROOT, "locales", "en.json"), "utf8"));
const CODES = ["en", "ru", "hy", "de", "fr", "es", "it", "pt", "pl", "tr", "ja", "ko", "zh-CN"];

// Sample runtime messages (what Rust formats into toasts / errors) and the
// English catalogue key they must resolve to.
const CASES = [
  ["Copied 1920 × 1080 image to clipboard", "Copied {width} × {height} image to clipboard"],
  ["Copy failed: access denied", "Copy failed: {error}"],
  ["Canvas is full (20000 objects): delete something before adding more", "Canvas is full ({limit} objects): delete something before adding more"],
  ["Too many stroke points on this canvas (limit 200000)", "Too many stroke points on this canvas (limit {limit})"],
  ["Too many stroke points on this canvas (limit 200000): erase or clear something first", "Too many stroke points on this canvas (limit {limit}): erase or clear something first"],
  ["Marker number limit reached on this canvas", "Marker number limit reached on this canvas"],
  ["Could not focus the text input window; text edit cancelled", "Could not focus the text input window; text edit cancelled"],
  ["Could not save the pending autosave: disk full", "Could not save the pending autosave: {error}"],
  ["Could not save settings: permission denied", "Could not save settings: {error}"],
  ["The application is shutting down", "The application is shutting down"],
  ["Screenshot saved · shot.png", "Screenshot saved · {name}"],
  ["Session saved: s.luma", "Session saved: {name}"],
  // Command validation, hotkey, session and export errors.
  ["Shortcut is too long (max 128 characters)", "Shortcut is too long (max {max} characters)"],
  ["Text is too large to copy (max 1048576 bytes)", "Text is too large to copy (max {max} bytes)"],
  ["Session path must be between 1 and 1024 bytes", "Session path must be between 1 and {max} bytes"],
  ["Shape description is too large (max 262144 bytes)", "Shape description is too large (max {max} bytes)"],
  ["Could not create the logs folder: denied", "Could not create the logs folder: {error}"],
  ["Could not write the report: denied", "Could not write the report: {error}"],
  ["Could not locate the executable: denied", "Could not locate the executable: {error}"],
  ["Unknown key or modifier \"Foo\"", "Unknown key or modifier \"{token}\""],
  ["Windows rejected this shortcut (5)", "Windows rejected this shortcut ({error})"],
  ["Also assigned to Eraser, Pen. Only the first matching action will run — pick a unique shortcut.", "Also assigned to {names}. Only the first matching action will run — pick a unique shortcut."],
  ["Could not save the session: disk full", "Could not save the session: {error}"],
  ["Could not serialise the session: bad", "Could not serialise the session: {error}"],
  ["Could not create the sessions folder: denied", "Could not create the sessions folder: {error}"],
  ["Could not read the session: denied", "Could not read the session: {error}"],
  ["This session file is damaged: EOF", "This session file is damaged: {error}"],
  ["Could not delete the session: denied", "Could not delete the session: {error}"],
  ["Not a Luma session (format \"x\")", "Not a Luma session (format \"{format}\")"],
  ["This session was saved by a newer Luma version (format 9; supported 1)", "This session was saved by a newer Luma version (format {format}; supported {supported})"],
  ["Session uses too many distinct font families (65; limit 64)", "Session uses too many distinct font families ({count}; limit {limit})"],
  ["Output image is too large (9000×9000); reduce the scale", "Output image is too large ({width}×{height}); reduce the scale"],
  ["Encoding failed: boom", "Encoding failed: {error}"],
  ["File system error: boom", "File system error: {error}"],
  ["Invalid export folder: the path is empty", "Invalid export folder: {error}"],
  ["Load task failed: denied", "Operation failed: {error}"],
  ["Self-check task failed: denied", "Operation failed: {error}"],
  ["Settings were written by a newer version of Luma Overlay (version 9); the file is kept untouched and changes cannot be saved in this session", "Settings were written by a newer version of Luma Overlay (version {found}); the file is kept untouched and changes cannot be saved in this session"],
  ["The settings file could not be read (denied); it is kept untouched and changes cannot be saved in this session", "The settings file could not be read ({error}); it is kept untouched and changes cannot be saved in this session"],
  ["The desktop canvas contains too many objects (20001; limit 20000)", "The desktop canvas contains too many objects ({count}; limit {limit})"],
  ["The desktop canvas contains too many stroke points (200001; limit 200000)", "The desktop canvas contains too many stroke points ({count}; limit {limit})"],
  ["The desktop canvas contains too many text bytes (500001; limit 500000)", "The desktop canvas contains too many text bytes ({count}; limit {limit})"],
  ["The panel canvas contains too many objects (20001; limit 20000)", "The panel canvas contains too many objects ({count}; limit {limit})"],
  ["The panel canvas contains too many stroke points (200001; limit 200000)", "The panel canvas contains too many stroke points ({count}; limit {limit})"],
  ["The panel canvas contains too many text bytes (500001; limit 500000)", "The panel canvas contains too many text bytes ({count}; limit {limit})"],
  ["The desktop canvas has an invalid view offset (must be finite and within ±100000)", "The desktop canvas has an invalid view offset (must be finite and within ±{limit})"],
  ["The panel canvas has an invalid view offset (must be finite and within ±100000)", "The panel canvas has an invalid view offset (must be finite and within ±{limit})"],
  ["The desktop canvas has an invalid next object id (0)", "The desktop canvas has an invalid next object id ({value})"],
  ["The panel canvas has an invalid next object id (0)", "The panel canvas has an invalid next object id ({value})"],
  ["The desktop canvas has an invalid marker counter (0)", "The desktop canvas has an invalid marker counter ({value})"],
  ["The panel canvas has an invalid marker counter (0)", "The panel canvas has an invalid marker counter ({value})"],
  ["Session contains an invalid object (#3) in the desktop canvas", "Session contains an invalid object (#{id}) in the desktop canvas"],
  ["Session contains an invalid object (#3) in the panel canvas", "Session contains an invalid object (#{id}) in the panel canvas"],
];

// Backend messages without placeholders are looked up verbatim in the catalogue.
const EXACT_CASES = [
  "The overlay is not running",
  "The path is too long",
  "Only local paths inside Luma folders can be revealed",
  "The file or folder no longer exists",
  "Only files inside Luma folders can be revealed",
  "Colour string is too long",
  "Invalid colour value",
  "Session path contains invalid characters",
  "There is no saved session to recover",
  "The executable has no parent folder",
  "Another application has already registered this shortcut. It may not reach Luma — consider choosing another.",
  "Shortcut needs a main key, not only modifiers",
  "Not a .luma session file",
  "Too many sessions saved within the same second",
  "The session path is not a regular file",
  "The session file no longer exists",
  "This session has no format version",
  "Session contains an invalid zoom value",
  "Nothing to export: choose a region on screen first",
  "Export region is empty",
  "Could not allocate the export surface",
  "Unknown overlay action",
  "Session path is outside the sessions folder",
  "Session path is empty",
  "Invalid session path",
  "The autosave file cannot be used as a named session",
  "Self-check runs in read-only mode",
];

// Pull the regex/key pairs out of BACKEND_PATTERNS source.
const block = app.slice(app.indexOf("const BACKEND_PATTERNS = ["), app.indexOf("function localizeBackendText"));
const patternRe = /\[\/\^((?:\\.|[^/\\])+)\$\//g;
const patterns = [];
for (const m of block.matchAll(patternRe)) {
  const line = block.slice(m.index, block.indexOf("\n", m.index));
  const keyMatch = /,\s*"((?:\\.|[^"\\])*)"\]/.exec(line);
  patterns.push({ re: new RegExp("^" + m[1].replace(/\\\//g, "/") + "$"), key: keyMatch ? keyMatch[1].replace(/\\"/g, '"').replace(/\\\\/g, "\\") : null });
}

test("i18n backend: runtime messages map to existing translated keys", () => {
  for (const [sample, expectedKey] of CASES) {
    assert.ok(expectedKey in en, `en.json must contain backend key: ${expectedKey}`);
    for (const code of CODES) {
      const loc = JSON.parse(fs.readFileSync(path.join(ROOT, "locales", code + ".json"), "utf8"));
      assert.ok(expectedKey in loc, `${code}.json missing ${expectedKey}`);
      assert.ok(loc[expectedKey].length > 0);
    }
    const exact = sample in en;
    const matched = patterns.some((p) => p.re.test(sample) && p.key === expectedKey);
    assert.ok(exact || matched, `no exact key or BACKEND_PATTERNS mapping for: ${sample}`);
  }
});

test("i18n backend: exact-key messages exist in all locales", () => {
  for (const msg of EXACT_CASES) {
    assert.ok(msg in en, `en.json missing exact backend key: ${msg}`);
    for (const code of CODES) {
      const loc = JSON.parse(fs.readFileSync(path.join(ROOT, "locales", code + ".json"), "utf8"));
      assert.ok(typeof loc[msg] === "string" && loc[msg].length > 0, `${code}.json missing exact backend key: ${msg}`);
    }
  }
});

test("i18n backend: every BACKEND_PATTERNS key exists in all locales", () => {
  assert.ok(patterns.length >= 80, `expected many backend patterns, got ${patterns.length}`);
  for (const code of CODES) {
    const loc = JSON.parse(fs.readFileSync(path.join(ROOT, "locales", code + ".json"), "utf8"));
    for (const p of patterns) {
      assert.ok(p.key, "pattern without key");
      assert.ok(p.key in loc, `BACKEND_PATTERNS key missing in ${code}.json: ${p.key}`);
      const ph = (s) => (s.match(/\{[a-z_]+\}/g) || []).sort().join(",");
      assert.equal(ph(loc[p.key]), ph(p.key), `placeholder mismatch for ${p.key} in ${code}.json`);
    }
  }
});

test("i18n backend: composite messages are localized segment by segment", () => {
  assert.match(app, /const BACKEND_PREFIX = BACKEND_PATTERNS\.map/);
  assert.match(app, /localizeBackendText\(rest, depth \+ 1\)/);
});

test("i18n backend: localizeBackendText translates exact, nested and composite messages", () => {
  const start = app.indexOf("const BACKEND_PATTERNS = [");
  const end = app.indexOf("// Metadata mirrors", start);
  assert.ok(start > 0 && end > start, "backend i18n block must be extractable");
  const block = app.slice(start, end);
  const ru = JSON.parse(fs.readFileSync(path.join(ROOT, "locales", "ru.json"), "utf8"));
  const S = { i18n: ru };
  const lookup = (s) => (s in S.i18n ? S.i18n[s] : s);
  const tr = (k, fb) => (k in S.i18n ? S.i18n[k] : (fb !== undefined ? fb : k));
  const loc = new Function("S", "lookupTranslation", "t", block + "\nreturn localizeBackendText;")(S, lookup, tr);
  assert.equal(loc("The overlay is not running"), "Оверлей не запущен");
  assert.equal(loc("Not a Luma session (format \"x\")"), "Это не сессия Luma (формат «x»)");
  assert.equal(loc("Could not save the session: Could not create the sessions folder: denied"), "Не удалось сохранить сессию: Не удалось создать папку сессий: denied");
  assert.equal(loc("Export failed: Output image is too large (9000×9000); reduce the scale"), "Не удалось экспортировать: Итоговое изображение слишком большое (9000×9000); уменьшите масштаб");
  assert.equal(loc("Shortcut needs a main key, not only modifiers Windows rejected this shortcut (5)"), "Сочетанию нужна основная клавиша, а не только модификаторы Windows отклонила это сочетание (5)");
  assert.equal(loc("Unknown technical detail: xyz"), "Unknown technical detail: xyz");
});

test("i18n backend: localizeBackendText recurses into nested known errors", () => {
  assert.match(app, /function localizeBackendText\(text, depth = 0\)/);
  assert.match(app, /localizeBackendText\(raw, depth \+ 1\)/);
});

test("i18n: session dates are formatted with the app language, not the WebView locale", () => {
  assert.match(app, /new Date\(ms\)\.toLocaleString\(code\)/);
  assert.ok(!/new Date\(ms\)\.toLocaleString\(\)/.test(app), "locale-less toLocaleString must not be used for UI dates");
});
