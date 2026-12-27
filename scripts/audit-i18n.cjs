#!/usr/bin/env node
// Full i18n audit: key parity of all 13 catalogues, untranslated values left
// identical to English, and literal UI strings passed to the translation
// helpers in ui/app.js without a catalogue entry.
//
// Run:  node scripts/audit-i18n.cjs
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const localesDir = path.join(root, 'locales');
const CODES = ['en', 'ru', 'hy', 'de', 'fr', 'es', 'it', 'pt', 'pl', 'tr', 'ja', 'ko', 'zh-CN'];
const LOCALE_NAMES = {
  en: 'English', ru: 'Russian', hy: 'Armenian', de: 'German', fr: 'French', es: 'Spanish',
  it: 'Italian', pt: 'Portuguese', pl: 'Polish', tr: 'Turkish', ja: 'Japanese', ko: 'Korean', 'zh-CN': 'Chinese (Simplified)',
};

// Values that may legitimately stay identical to English: numbers/units,
// brand/product names, technical terms and valid cognates in the target
// language. Anything else identical to English is reported as untranslated.
const ALLOWED_IDENTICAL = new Set([
  'FPS {fps}', '{value} fps', '{w} × {h} px', 'PNG · transparent', 'activation {ms} ms',
  'Version {version} · {os}', 'nav.export', 'nav.overlay', 'nav.general', 'palette.group_actions',
  'Auto', 'Autostart', 'Desktop', 'Debug', 'Ellipse', 'Export', 'Format', 'Global', 'Horizontal', 'Info',
  'Marker', 'Offline', 'Panel', 'Polygon', 'Portable', 'Position', 'Rectangle', 'Region', 'Rendering',
  'Session', 'System', 'Text', 'Timing', 'Touchpad', 'Transparent', 'Triangle', 'Activation', 'Action',
  'Animations', 'Centre', 'Interface', 'Min', 'Max', 'Orientation', 'Performance', 'Zoom', 'General',
  'Error', 'Vertical', 'Surface', 'Version', 'Mouse', 'Sessions…', 'Sessions',
]);
const isAllowedIdentical = (key, value) =>
  /^\d+ fps$/.test(value) || ALLOWED_IDENTICAL.has(value) || ALLOWED_IDENTICAL.has(key);

const readJson = (file) => JSON.parse(fs.readFileSync(file, 'utf8'));
const en = readJson(path.join(localesDir, 'en.json'));
const enKeys = Object.keys(en);

const rows = [];
let problems = 0;

for (const code of CODES) {
  const loc = readJson(path.join(localesDir, code + '.json'));
  const keys = Object.keys(loc);
  const missing = enKeys.filter((k) => !(k in loc));
  const extra = keys.filter((k) => !(k in en));
  const empty = keys.filter((k) => typeof loc[k] !== 'string' || loc[k].trim() === '');
  const same = code === 'en' ? [] : keys.filter((k) => loc[k] === en[k]);
  const notAllowed = same.filter((k) => !isAllowedIdentical(k, en[k]));
  const placeholderMismatch = code === 'en' ? [] : enKeys.filter((k) => {
    if (typeof loc[k] !== 'string' || typeof en[k] !== 'string') return true;
    const ph = (s) => (s.match(/\{[a-z_]+\}/g) || []).sort().join(',');
    return ph(loc[k]) !== ph(en[k]);
  });
  const markupMismatch = code === 'en' ? [] : enKeys.filter((k) => {
    if (typeof loc[k] !== 'string' || typeof en[k] !== 'string') return true;
    const tags = (s) => (s.match(/<\/?[a-z][^>]*>/gi) || []).map((t) => t.replace(/\s+/g, ' ').toLowerCase()).sort().join('|');
    return tags(loc[k]) !== tags(en[k]);
  });
  const whitespaceMismatch = code === 'en' ? [] : enKeys.filter((k) => {
    if (typeof loc[k] !== 'string' || typeof en[k] !== 'string') return true;
    const edge = (s) => (/^\s/.test(s) ? 'L' : '') + (/\s$/.test(s) ? 'R' : '');
    return edge(loc[k]) !== edge(en[k]);
  });
  const broken = keys.filter((k) => typeof loc[k] === 'string' && (loc[k].includes('\uFFFD') || /[\u0000-\u0008\u000B\u000C\u000E-\u001F]/.test(loc[k])));
  rows.push({ code, total: keys.length, missing: missing.length, extra: extra.length, empty: empty.length, same: same.length, notAllowed, placeholderMismatch, markupMismatch, whitespaceMismatch, broken });
  problems += missing.length + extra.length + empty.length + notAllowed.length + placeholderMismatch.length + markupMismatch.length + whitespaceMismatch.length + broken.length;
}

// Literal strings used with the catalogue helpers in ui/app.js.
const appJs = fs.readFileSync(path.join(root, 'ui', 'app.js'), 'utf8');
const litValue = (raw) => { try { return new Function('return (' + raw + ')')(); } catch { return null; } };
const literalRe = String.raw`(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|` + '`' + String.raw`(?:\\.|[^` + '`' + String.raw`\\$]|\$(?!\{))*` + '`' + ')';
const missingLiterals = new Map();
const checkLiteral = (raw, where) => {
  const v = litValue(raw);
  if (typeof v !== 'string' || v === '') return;
  if (v.endsWith('.')) return; // dynamic prefix such as t("nav." + id)
  if (!(v in en)) {
    const line = appJs.slice(0, where).split('\n').length;
    if (!missingLiterals.has(v)) missingLiterals.set(v, line);
  }
};
for (const helper of ['t', 'tf', 'tRich', 'noteHtml']) {
  const re = new RegExp('\\b' + helper + '\\(\\s*(' + literalRe + ')', 'g');
  let m;
  while ((m = re.exec(appJs))) checkLiteral(m[1], m.index);
}
const reRow = new RegExp('\\browHtml\\(\\s*(' + literalRe + ')\\s*,\\s*(' + literalRe + ')', 'g');
let m;
while ((m = reRow.exec(appJs))) { checkLiteral(m[1], m.index); checkLiteral(m[2], m.index); }
const rePage = new RegExp('\\bpageHead\\(\\s*(' + literalRe + ')\\s*,\\s*(' + literalRe + ')', 'g');
while ((m = rePage.exec(appJs))) { checkLiteral(m[1], m.index); checkLiteral(m[2], m.index); }

console.log('| Language | Keys | Missing | English left | Untranslated (non-technical) |');
console.log('|---|---:|---:|---:|---:|');
for (const r of rows) {
  console.log(`| ${LOCALE_NAMES[r.code]} (${r.code}) | ${r.total} | ${r.missing} | ${r.same} | ${r.notAllowed.length} |`);
}
for (const r of rows) {
  if (r.extra || r.empty || r.placeholderMismatch.length) {
    console.log(`\n[${r.code}] extra=${r.extra} empty=${r.empty} placeholderMismatch=${r.placeholderMismatch.length}`);
  }
  if (r.markupMismatch.length) console.log(`[${r.code}] markupMismatch=${r.markupMismatch.length}: ${r.markupMismatch.slice(0, 8).map((k) => JSON.stringify(k)).join(', ')}`);
  if (r.whitespaceMismatch.length) console.log(`[${r.code}] whitespaceMismatch=${r.whitespaceMismatch.length}: ${r.whitespaceMismatch.slice(0, 8).map((k) => JSON.stringify(k)).join(', ')}`);
  if (r.broken.length) console.log(`[${r.code}] brokenCharacters=${r.broken.length}: ${r.broken.slice(0, 8).map((k) => JSON.stringify(k)).join(', ')}`);
  if (r.notAllowed.length) console.log(`[${r.code}] untranslated candidate keys: ${r.notAllowed.map((k) => JSON.stringify(k)).join(', ')}`);
}
if (missingLiterals.size) {
  console.log('\nLiteral UI strings missing from en.json:');
  for (const [k, line] of missingLiterals) console.log(`  app.js:${line} ${JSON.stringify(k)}`);
} else {
  console.log('\nLiteral UI strings missing from en.json: 0');
}

// Static attributes in index.html.
const indexHtml = fs.readFileSync(path.join(root, 'ui', 'index.html'), 'utf8');
const missingHtml = [];
for (const m of indexHtml.matchAll(/(?:^|\s)(title|aria-label|placeholder|alt)="([^"]+)"/g)) {
  if (!(m[2] in en)) missingHtml.push(m[2]);
}
console.log(`Static index.html attributes missing from en.json: ${missingHtml.length}`);
if (missingHtml.length) console.log('  ' + missingHtml.map((s) => JSON.stringify(s)).join(', '));

const totalProblems = problems + missingLiterals.size + missingHtml.length;
console.log(`\nRESULT: ${totalProblems === 0 ? 'PASS' : 'FAIL'} (problems: ${totalProblems})`);
process.exit(totalProblems === 0 ? 0 : 1);
