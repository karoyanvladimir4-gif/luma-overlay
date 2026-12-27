#!/usr/bin/env node
/*
 * UI audit/screenshot driver for the Luma Overlay settings UI + runtime.
 * Launches the real portable EXE in an isolated temp profile, drives the real
 * WebView2 UI over CDP, captures screenshots and writes machine-readable
 * evidence into reports/audit-ui (gitignored).
 *
 * Usage: node scripts/audit-ui.cjs [path\to\luma-overlay.exe]
 * Optional: LUMA_AUDIT_THEME=light|dark|system overrides appearance.theme
 * for the captured screenshots (default comes from the OS theme).
 */
'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { spawn, execFileSync } = require('node:child_process');

const root = path.resolve(__dirname, '..');
const exeSrc = path.resolve(process.argv[2] || path.join(root, 'target', 'release', 'luma-overlay.exe'));
const outDir = path.join(root, 'reports', 'audit-ui');
const shotDir = path.join(outDir, 'screens');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const evidence = {
  generated_at: new Date().toISOString(),
  exe: exeSrc,
  exe_sha256: null,
  boot_ms: null,
  pages: [],
  english_leaks_ru: [],
  english_leaks_hy: [],
  languages: [],
  hotkeys: {},
  selfcheck: null,
  sessions: {},
  export: null,
  dsl: {},
  palette: {},
  narrow_viewport: [],
  stress: {},
  network_requests: [],
  reset_all: null,
  memory: null,
  console_errors: [],
  findings: [],
};

function sha256File(p) {
  return require('node:crypto').createHash('sha256').update(fs.readFileSync(p)).digest('hex');
}

function finding(severity, area, title, detail, fix) {
  evidence.findings.push({ severity, area, title, detail, fix });
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const port = srv.address().port;
      srv.close(() => resolve(port));
    });
  });
}

async function main() {
  if (!fs.existsSync(exeSrc)) throw new Error(`Executable not found: ${exeSrc}`);
  evidence.exe_sha256 = sha256File(exeSrc);
  fs.mkdirSync(shotDir, { recursive: true });
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'luma-audit-'));
  const wv2 = path.join(work, 'wv2');
  const exportsDir = path.join(work, 'exports');
  fs.mkdirSync(exportsDir, { recursive: true });
  const exe = path.join(work, 'luma-overlay.exe');
  fs.copyFileSync(exeSrc, exe);
  const settingsPath = path.join(work, 'settings.json');
  const seed = {
    version: 2,
    general: { launch_at_startup: false, close_to_tray: true, start_minimized: false, ui_language: 'en', first_run_done: true },
    export: { format: 'png', scope: 'all_displays', scale: 1, transparent_background: true, directory: exportsDir, open_folder_after_export: false },
    hotkeys: { enabled: true },
  };
  const auditTheme = process.env.LUMA_AUDIT_THEME;
  if (auditTheme && ['light', 'dark', 'system'].includes(auditTheme)) {
    seed.appearance = { theme: auditTheme };
  }
  fs.writeFileSync(settingsPath, JSON.stringify(seed, null, 2), 'utf8');

  let child = null;
  let ws = null;
  let send = null;
  let evaluate = null;
  let problems = [];
  let instanceCount = 0;

  const launch = async () => {
    instanceCount++;
    const port = await freePort();
    const env = {
      ...process.env,
      LUMA_E2E_ALLOW_MULTI: '1',
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      WEBVIEW2_USER_DATA_FOLDER: wv2,
    };
    const t0 = Date.now();
    child = spawn(exe, ['--portable'], { cwd: work, env, stdio: ['ignore', 'pipe', 'pipe'] });
    child.stdout.on('data', () => {});
    child.stderr.on('data', () => {});
    let page = null;
    for (let i = 0; i < 150 && !page; i++) {
      try {
        const list = await fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json());
        page = list.find((t) => t.type === 'page' && /tauri\.localhost|index\.html/.test(t.url)) || list.find((t) => t.type === 'page');
      } catch (e) { /* not ready */ }
      if (!page) await sleep(150);
    }
    if (!page) throw new Error('WebView2 page target not found');
    ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((res, rej) => { ws.onopen = res; ws.onerror = () => rej(new Error('CDP websocket failed')); });
    let seq = 0;
    const pending = new Map();
    problems = [];
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.id && pending.has(m.id)) {
        const p = pending.get(m.id);
        pending.delete(m.id);
        if (m.error) p.reject(new Error(JSON.stringify(m.error)));
        else p.resolve(m.result);
      } else if (m.method === 'Runtime.exceptionThrown') {
        problems.push('exception: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
      } else if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') {
        problems.push('console.error: ' + m.params.args.map((a) => a.value || a.description || '').join(' '));
      } else if (m.method === 'Log.entryAdded' && m.params.entry.level === 'error') {
        problems.push('log.error: ' + m.params.entry.text);
      } else if (m.method === 'Network.requestWillBeSent') {
        evidence.network_requests.push(m.params.request.url);
      }
    };
    send = (method, params = {}) => new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
    evaluate = async (expression) => {
      const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error('page exception: ' + JSON.stringify(r.exceptionDetails));
      return r.result.value;
    };
    await send('Runtime.enable');
    await send('Log.enable');
    await send('Page.enable');
    await send('Network.enable');
    const deadline = Date.now() + 15000;
    while (Date.now() < deadline) {
      try {
        if (await evaluate(`document.querySelectorAll('.nav-item').length === 11 && !!document.querySelector('.page-title')`)) break;
      } catch (e) { /* loading */ }
      await sleep(120);
    }
    if (instanceCount === 1) evidence.boot_ms = Date.now() - t0;
  };

  const shot = async (name) => {
    const r = await send('Page.captureScreenshot', { format: 'png' });
    fs.writeFileSync(path.join(shotDir, name), Buffer.from(r.data, 'base64'));
  };

  const nav = async (view) => {
    await evaluate(`document.querySelector('[data-click="nav"][data-view="${view}"]').click()`);
    await sleep(280);
  };

  const waitFor = async (expr, timeoutMs = 8000, label = expr) => {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      try { if (await evaluate(expr)) return true; } catch (e) { /* retry */ }
      await sleep(120);
    }
    throw new Error('Timed out waiting for ' + label);
  };

  const keydown = (init) => evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', ${JSON.stringify(init)}))`);

  const readSettings = () => JSON.parse(fs.readFileSync(settingsPath, 'utf8'));

  const leakScan = () => evaluate(`(() => {
    const ALLOW = /^(Luma Overlay|Luma|FPS|fps|ms|px|MB|KB|GB|DPI|PNG|JPEG|WebP|HDR|4K|GPU|CPU|RSS|API|JSON|URL|ID|HKCU|HKLM|WebView2|Segoe UI|Ctrl|Shift|Alt|Win|Esc|Enter|Tab|Space|Caps Lock|F\\d{1,2}|Num\\d?|SHA-256|MIT|HEX|RGB|HSL|RGBA|tiny-skia|UpdateLayeredWindow|English|Deutsch|Français|Español|Italiano|Português|Polski|Türkçe|Русский|Հայերեն|日本語|한국어|Windows 10|Windows 11|Microsoft Edge WebView2 Runtime|Version [\\d.]+.*|v?\\d+(\\.\\d+)+.*|#[0-9A-Fa-f]{3,8}|[\\d\\s.,:%+\\-×x/()\\[\\]]+)$/;
    const skipTags = new Set(['SCRIPT','STYLE','CODE','PRE','OPTION']);
    const out = new Map();
    const walker = document.createTreeWalker(document.querySelector('#app'), NodeFilter.SHOW_TEXT);
    let n;
    while ((n = walker.nextNode())) {
      const p = n.parentElement;
      if (!p || skipTags.has(p.tagName)) continue;
      if (p.closest('.brand')) continue; // product name "Luma Overlay" split across spans
      if (p.offsetParent === null && p.tagName !== 'BODY') continue;
      const s = (n.textContent || '').trim();
      if (s.length < 3) continue;
      if (!/[A-Za-z]{2}/.test(s)) continue;
      if (/[\\u0400-\\u04FF\\u0531-\\u0587\\u4E00-\\u9FFF\\u3040-\\u30FF\\uAC00-\\uD7AF]/.test(s)) continue;
      if (!/[A-Za-z]{3,}/.test(s)) continue;
      if (ALLOW.test(s)) continue;
      // Absolute paths, file names and command lines are technical values,
      // not translatable UI copy.
      if (/^"?[A-Za-z]:[\\\\/]/.test(s)) continue;
      const key = s.replace(/\\s+/g, ' ');
      out.set(key, (out.get(key) || 0) + 1);
    }
    return [...out.entries()].map(([text, count]) => ({ text, count }));
  })()`);

  try {
    await launch();

    // -------- A. Pages: render, overflow, screenshots -----------------------
    const views = ['home', 'general', 'language', 'overlay', 'drawing', 'mouse', 'hotkeys', 'appearance', 'performance', 'export', 'advanced'];
    for (const view of views) {
      await nav(view);
      const info = await evaluate(`(() => ({
        title: (document.querySelector('.page-title')||{}).textContent || '',
        textLen: (document.querySelector('#view')||{}).innerText.length || 0,
        overflowX: document.documentElement.scrollWidth - window.innerWidth,
        buttons: document.querySelectorAll('#view [data-click]').length,
        inputs: document.querySelectorAll('#view input, #view select, #view textarea').length,
      }))()`);
      evidence.pages.push({ view, ...info });
      if (info.overflowX > 1) finding('medium', 'Layout', `Horizontal overflow on "${view}"`, `Page scrollWidth exceeds viewport by ${info.overflowX}px`, 'Constrain widths / wrap long rows.');
      if (info.textLen < 80) finding('high', 'Rendering', `Page "${view}" rendered almost nothing`, `innerText length ${info.textLen}`, 'Check render function and boot data.');
      await shot(`page-${view}.png`);
    }

    // -------- B. English leftovers while language = ru ---------------------
    await nav('language');
    await evaluate(`document.querySelector('[data-click="set-language"][data-lang="ru"]').click()`);
    await waitFor(`document.documentElement.lang === 'ru'`, 3000, 'ru language');
    for (const view of views) {
      await nav(view);
      const leaks = await leakScan();
      if (leaks.length) evidence.english_leaks_ru.push({ view, leaks });
    }
    const totalRu = evidence.english_leaks_ru.reduce((a, p) => a + p.leaks.length, 0);
    if (totalRu > 0) finding('medium', 'Localization', `Untranslated visible strings in Russian UI (${totalRu} unique on audited pages)`, evidence.english_leaks_ru.map((p) => `${p.view}: ${p.leaks.slice(0, 5).map((l) => l.text).join(' | ')}`).join('\n'), 'Wrap every literal in t() and add ru translations.');
    await nav('home');
    await shot('ru-home.png');

    // -------- C. English leftovers in Armenian ----------------------------
    await nav('language');
    await evaluate(`document.querySelector('[data-click="set-language"][data-lang="hy"]').click()`);
    await waitFor(`document.documentElement.lang === 'hy'`, 3000, 'hy language');
    for (const view of ['home', 'hotkeys', 'drawing']) {
      await nav(view);
      const leaks = await leakScan();
      if (leaks.length) evidence.english_leaks_hy.push({ view, leaks });
    }
    await nav('home');
    await shot('hy-home.png');

    // -------- D. Every language applies live ------------------------------
    await nav('language');
    const codes = await evaluate(`[...document.querySelectorAll('[data-click="set-language"]')].map(b => b.dataset.lang)`);
    for (const code of codes) {
      await evaluate(`document.querySelector('[data-click="set-language"][data-lang="${code}"]').click()`);
      try {
        if (code === 'system') {
          // "system" resolves to a concrete language code, so assert that.
          await waitFor(`document.documentElement.lang !== 'system'`, 2500, 'system language resolved');
          const resolved = await evaluate(`document.documentElement.lang`);
          const t = await evaluate(`(document.querySelector('.page-title')||{}).textContent || ''`);
          evidence.languages.push({ code, applied: true, resolved, title: t });
        } else {
          await waitFor(`document.documentElement.lang === '${code}'`, 2500, `language ${code}`);
          const t = await evaluate(`(document.querySelector('.page-title')||{}).textContent || ''`);
          evidence.languages.push({ code, applied: true, title: t });
        }
      } catch (e) {
        evidence.languages.push({ code, applied: false, error: e.message });
        finding('high', 'Localization', `Language ${code} did not apply`, e.message, 'Check set_language handler and bundle.');
      }
    }
    await evaluate(`document.querySelector('[data-click="set-language"][data-lang="en"]').click()`);
    await waitFor(`document.documentElement.lang === 'en'`, 3000, 'back to en');

    // -------- E. Hotkey recorder ------------------------------------------
    await nav('hotkeys');
    const record = async (action) => {
      await evaluate(`document.querySelector('[data-hk-row="${action}"] [data-click="record-hotkey"]').click()`);
      await waitFor(`!!document.querySelector('.modal')`, 4000, 'record modal');
    };
    await record('undo');
    await shot('hotkey-recorder.png');
    await keydown({ key: 'z', code: 'KeyZ', ctrlKey: true, shiftKey: true, bubbles: true });
    await waitFor(`!document.querySelector('.modal')`, 5000, 'record modal closes after chord');
    await sleep(1200);
    let st = readSettings();
    evidence.hotkeys.recorded_undo = st.hotkeys.bindings.undo;
    if (st.hotkeys.bindings.undo !== 'Ctrl+Shift+Z') {
      finding('high', 'Hotkeys', 'Custom chord was not saved', `expected Ctrl+Shift+Z, settings has ${st.hotkeys.bindings.undo}`, 'Fix recorder save path.');
    }

    // Conflict warning: bind F1 to Toggle Off (already Hold/Toggle activation).
    await record('toggle_off');
    await keydown({ key: 'F1', code: 'F1', bubbles: true });
    await waitFor(`!document.querySelector('.modal')`, 5000, 'conflict record closes');
    await sleep(1500);
    const conflictNote = await evaluate(`(document.querySelector('[data-hk-row="toggle_off"] .hk-note')||{}).innerText || ''`);
    evidence.hotkeys.conflict_note = conflictNote;
    if (!/Same shortcut|Одинаков/i.test(conflictNote)) {
      finding('medium', 'Hotkeys', 'No conflict warning shown for duplicate shortcut', `note text: ${JSON.stringify(conflictNote)}`, 'Ensure validate/report refresh after recording.');
    }

    // Esc cancels recording.
    const redoBefore = readSettings().hotkeys.bindings.redo;
    await record('redo');
    await keydown({ key: 'Escape', code: 'Escape', bubbles: true });
    let escClosed = true;
    try { await waitFor(`!document.querySelector('.modal')`, 4000, 'Esc closes recorder'); } catch (e) { escClosed = false; }
    evidence.hotkeys.esc_cancels = escClosed;
    if (!escClosed) finding('critical', 'Hotkeys', 'Escape does not leave the shortcut recorder', 'Modal stays open; keyboard capture cannot be exited.', 'Handle Escape in capture phase and always reset recording state.');
    await sleep(800);
    if (readSettings().hotkeys.bindings.redo !== redoBefore) {
      finding('high', 'Hotkeys', 'Cancelled recording still changed the binding', `${redoBefore} -> ${readSettings().hotkeys.bindings.redo}`, 'Do not save on cancel.');
    }

    // Restart persistence of Ctrl+Shift+Z for undo.
    await evaluate(`document.querySelector('[data-click="reset-hotkeys"]').click()`);
    await sleep(1200);
    await record('undo');
    await keydown({ key: 'z', code: 'KeyZ', ctrlKey: true, shiftKey: true, bubbles: true });
    await waitFor(`!document.querySelector('.modal')`, 5000, 'undo record again');
    await sleep(1500);
    const savedBeforeRestart = readSettings().hotkeys.bindings.undo;
    try { ws.close(); } catch (e) {}
    try { execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' }); } catch (e) {}
    await sleep(700);
    await launch();
    await nav('hotkeys');
    const undoRowText = await evaluate(`(document.querySelector('[data-hk-row="undo"] .hk-actions')||{}).innerText || ''`);
    evidence.hotkeys.after_restart = { settings_value: readSettings().hotkeys.bindings.undo, row_text: undoRowText, saved_before_restart: savedBeforeRestart };
    if (!undoRowText.includes('Ctrl') || !undoRowText.includes('Shift') || !undoRowText.includes('Z')) {
      finding('high', 'Hotkeys', 'Shortcut binding is not shown after restart', `row: ${JSON.stringify(undoRowText)}`, 'Persist and reload bindings.');
    }

    // -------- F. Self-check ------------------------------------------------
    await nav('advanced');
    await evaluate(`document.querySelector('[data-click="run-selfcheck"]').click()`);
    await waitFor(`document.querySelectorAll('.check-item').length === 7`, 10000, 'selfcheck 7 items');
    evidence.selfcheck = await evaluate(`({ summary: (document.querySelector('.check-summary')||{}).innerText||'', items: [...document.querySelectorAll('.check-item')].map(e => e.innerText.split('\\n')[0]) })`);
    await shot('selfcheck.png');

    // -------- G. Sessions ---------------------------------------------------
    await nav('home');
    await evaluate(`document.querySelector('[data-click="save-session"]').click()`);
    await sleep(1200);
    await evaluate(`document.querySelector('[data-click="open-sessions"]').click()`);
    await waitFor(`document.querySelectorAll('.session-item').length >= 1`, 5000, 'session list');
    evidence.sessions.count_after_save = await evaluate(`document.querySelectorAll('.session-item').length`);
    await evaluate(`document.querySelector('#modal-root [data-click="load-session"]').click()`);
    await sleep(1000);
    evidence.sessions.load_toast = await evaluate(`[...document.querySelectorAll('.toast .t-msg')].map(e => e.textContent).join(' | ')`);
    const hasModal = await evaluate(`!!document.querySelector('#modal-root .modal')`);
    if (hasModal) await evaluate(`document.querySelector('#modal-root [data-click="close-modal"]').click()`);
    await sleep(300);
    await evaluate(`document.querySelector('[data-click="open-sessions"]').click()`);
    await waitFor(`document.querySelectorAll('.session-item').length >= 1`, 5000, 'session list again');
    await evaluate(`document.querySelector('#modal-root [data-click="delete-session"]').click()`);
    await sleep(800);
    evidence.sessions.count_after_delete = await evaluate(`document.querySelectorAll('.session-item').length`);
    const closed = await evaluate(`!!document.querySelector('#modal-root .modal')`);
    if (closed) await evaluate(`document.querySelector('#modal-root [data-click="close-modal"]').click()`);

    // -------- H. Export -----------------------------------------------------
    await nav('export');
    await waitFor(`!!document.querySelector('#pv-stage img')`, 8000, 'export preview');
    await evaluate(`document.querySelector('[data-click="export"]').click()`);
    await waitFor(`!!document.querySelector('.export-success')`, 12000, 'export success');
    const exported = await evaluate(`document.querySelector('.es-path')?.textContent || ''`);
    evidence.export = { path: exported, exists: exported ? fs.existsSync(exported) : false, size: exported && fs.existsSync(exported) ? fs.statSync(exported).size : 0 };
    if (!evidence.export.exists) finding('high', 'Export', 'Exported file missing', exported, 'Check export path handling.');
    await shot('export-success.png');

    // Copy the drawing to the Windows clipboard (CF_DIBV5 + PNG).
    await evaluate(`document.querySelector('[data-click="copy-canvas"]').click()`);
    try {
      await waitFor(`[...document.querySelectorAll('.toast .t-msg')].some((e) => /Copied \\d+ × \\d+ image to clipboard/i.test(e.textContent))`, 12000, 'copy-to-clipboard toast');
      const clip = execFileSync(
        'powershell',
        ['-NoProfile', '-STA', '-Command', 'Add-Type -AssemblyName System.Windows.Forms; $img=[System.Windows.Forms.Clipboard]::GetImage(); if($img){ "$($img.Width)x$($img.Height)" } else { "none" }'],
        { encoding: 'utf8' },
      ).trim();
      evidence.clipboard = { image_size: clip };
      if (!/^\d+x\d+$/.test(clip)) finding('high', 'Clipboard', 'Copy image to clipboard produced no bitmap', clip, 'Check CF_DIBV5/PNG clipboard code.');
    } catch (e) {
      evidence.clipboard = { error: e.message };
      finding('high', 'Clipboard', 'Copy image to clipboard failed', e.message, 'Check clipboard helper and toast.');
    }

    // -------- I. DSL --------------------------------------------------------
    await nav('home');
    await evaluate(`document.querySelector('[data-click="open-dsl"]').click()`);
    await waitFor(`!!document.querySelector('#dsl-input')`, 4000, 'dsl modal');
    await evaluate(`(() => { const t = document.querySelector('#dsl-input'); t.value = 'rect nope'; t.dispatchEvent(new Event('input', {bubbles:true})); })()`);
    await evaluate(`document.querySelector('#dsl-apply').click()`);
    await sleep(700);
    evidence.dsl.invalid_error = await evaluate(`(document.querySelector('#dsl-error')||{}).innerText || ''`);
    if (!evidence.dsl.invalid_error) finding('medium', 'Error handling', 'DSL invalid input shows no error', 'No #dsl-error text after invalid command.', 'Show parse error with line number.');
    await evaluate(`(() => { const t = document.querySelector('#dsl-input'); t.value = 'rect 20,20 120x80 #0A84FF'; t.dispatchEvent(new Event('input', {bubbles:true})); })()`);
    await evaluate(`document.querySelector('#dsl-apply').click()`);
    await sleep(1200);
    evidence.dsl.valid_toast = await evaluate(`[...document.querySelectorAll('.toast .t-msg')].map(e => e.textContent).join(' | ')`);
    if (!/Created|Создан|shape/i.test(evidence.dsl.valid_toast)) finding('medium', 'Functionality', 'DSL valid command gives no feedback', evidence.dsl.valid_toast, 'Toast with created count.');
    const dslStillOpen = await evaluate(`!!document.querySelector('#dsl-input')`);
    if (dslStillOpen) await evaluate(`document.querySelector('#modal-root [data-click="close-modal"]').click()`);

    // -------- J. Palette ----------------------------------------------------
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true }))`);
    await waitFor(`document.querySelectorAll('.palette-item').length > 0`, 4000, 'palette');
    evidence.palette.count = await evaluate(`document.querySelectorAll('.palette-item').length`);
    const themeBefore = await evaluate(`document.documentElement.getAttribute('data-theme') || ''`);
    const wanted = themeBefore.includes('dark') ? 'light' : 'dark';
    await evaluate(`(() => { const i = document.querySelector('#palette-input'); i.value = '${wanted}'; i.dispatchEvent(new Event('input', {bubbles:true})); })()`);
    await sleep(250);
    await evaluate(`document.querySelector('.palette-item').click()`);
    await sleep(900);
    const themeAfter = await evaluate(`document.documentElement.getAttribute('data-theme') || ''`);
    evidence.palette.run = { filter: wanted, theme_before: themeBefore, theme_after: themeAfter };
    if (themeBefore === themeAfter) finding('low', 'Palette', 'Running a palette theme command had no visible effect', JSON.stringify(evidence.palette.run), 'Verify command wiring.');

    // -------- J1. Tool presets -------------------------------------------------
    await nav('drawing');
    const presetsBefore = await evaluate(`document.querySelectorAll('[data-click="apply-preset"]').length`);
    await evaluate(`document.querySelector('[data-click="save-preset"]').click()`);
    await sleep(600);
    const presetsAfter = await evaluate(`document.querySelectorAll('[data-click="apply-preset"]').length`);
    evidence.tool_presets = { before: presetsBefore, after: presetsAfter };
    if (presetsAfter <= presetsBefore) {
      finding('medium', 'Presets', 'Saving a tool preset did not add a preset chip', `${presetsBefore} -> ${presetsAfter}`, 'Check localStorage preset code.');
    }

    // -------- J2. Shape gallery, quick action and background cycle ---------
    await nav('home');
    const objectsBefore = await evaluate(`(document.querySelector('[data-live="stat-objects"]')||{}).textContent || ''`);
    await evaluate(`document.querySelector('[data-click="open-shapes"]').click()`);
    await waitFor(`document.querySelectorAll('.shape-chip').length === 20`, 4000, 'shape gallery');
    evidence.shape_gallery = { chips: await evaluate(`document.querySelectorAll('.shape-chip').length`) };
    await evaluate(`document.querySelector('.shape-chip[data-shape="star"]').click()`);
    await sleep(1000);
    evidence.shape_gallery.insert_toast = await evaluate(`[...document.querySelectorAll('.toast .t-msg')].map((e) => e.textContent).join(' | ')`);
    const objectsAfter = await evaluate(`(document.querySelector('[data-live="stat-objects"]')||{}).textContent || ''`);
    evidence.shape_gallery.objects = { before: objectsBefore, after: objectsAfter };
    if (objectsBefore === objectsAfter) {
      finding('medium', 'Shapes', 'Inserting a shape from the gallery did not change the object count', `${objectsBefore} -> ${objectsAfter}`, 'Verify insert_shape command wiring.');
    }
    const backdropBefore = readSettings().overlay && readSettings().overlay.backdrop;
    await evaluate(`document.querySelector('[data-click="cycle-backdrop"]').click()`);
    await sleep(1000);
    const backdropAfter = readSettings().overlay && readSettings().overlay.backdrop;
    evidence.backdrop_cycle = { before: backdropBefore, after: backdropAfter };
    if (backdropBefore === backdropAfter) {
      finding('medium', 'Background', 'Background mode button did not change the setting', `${backdropBefore} -> ${backdropAfter}`, 'Check applySettingNow path.');
    }

    // -------- K. Narrow viewport -------------------------------------------
    await send('Emulation.setDeviceMetricsOverride', { width: 480, height: 900, deviceScaleFactor: 1, mobile: false });
    for (const view of views) {
      await nav(view);
      const overflow = await evaluate(`document.documentElement.scrollWidth - window.innerWidth`);
      evidence.narrow_viewport.push({ view, overflowX: overflow });
      if (overflow > 1) finding('low', 'Adaptivity', `Horizontal scrolling at 480px width on "${view}"`, `${overflow}px overflow`, 'Responsive layout for narrow windows.');
    }
    await nav('home');
    await shot('narrow-480-home.png');
    await send('Emulation.clearDeviceMetricsOverride');

    // -------- K2. Settings search filter ----------------------------------
    await nav('drawing');
    const rowsTotal = await evaluate(`document.querySelectorAll('#view .row').length`);
    await evaluate(`(() => { const i = document.querySelector('#settings-search'); i.value = 'zoom'; i.dispatchEvent(new Event('input', {bubbles:true})); })()`);
    await sleep(350);
    const searchState = await evaluate(`(() => {
      const rows = [...document.querySelectorAll('#view .row')];
      const vis = rows.filter((r) => r.offsetParent !== null);
      return {
        total: rows.length,
        visible: vis.length,
        allMatch: vis.every((r) => r.textContent.toLowerCase().includes('zoom')),
        hidden: rows.filter((r) => r.offsetParent === null).length,
      };
    })()`);
    await shot('settings-search-zoom.png');
    const searchCount = await evaluate(`(document.querySelector('#settings-search-count')||{}).textContent || ''`);
    await evaluate(`(() => { const i = document.querySelector('#settings-search'); i.value = ''; i.dispatchEvent(new Event('input', {bubbles:true})); })()`);
    await sleep(250);
    const restoredRows = await evaluate(`[...document.querySelectorAll('#view .row')].filter((r) => r.offsetParent !== null).length`);
    // Ctrl+F focuses the search field.
    await evaluate(`document.body.focus()`);
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', code: 'KeyF', ctrlKey: true, bubbles: true }))`);
    await sleep(150);
    const focused = await evaluate(`document.activeElement && document.activeElement.id`);
    evidence.settings_search = { rows_total: rowsTotal, ...searchState, count_text: searchCount, restored: restoredRows, ctrl_f_focus: focused };
    if (!(searchState.visible > 0 && searchState.visible < rowsTotal && searchState.allMatch && restoredRows === rowsTotal)) {
      finding('medium', 'Search', 'Settings search filter misbehaves', JSON.stringify(evidence.settings_search), 'Filter rows by text and restore everything when cleared.');
    }

    // -------- L. Rapid navigation stress ----------------------------------
    const stressStart = problems.length;
    for (let i = 0; i < 5; i++) {
      for (const view of views) {
        await evaluate(`document.querySelector('[data-click="nav"][data-view="${view}"]').click()`).catch(() => {});
      }
    }
    await sleep(800);
    evidence.stress = { cycles: 5, pages_per_cycle: views.length, new_console_errors: problems.length - stressStart };
    if (problems.length - stressStart > 0) finding('high', 'Stability', 'Rapid navigation produced errors', problems.slice(stressStart).join(' | '), 'Guard renders against re-entrancy.');

    // -------- M. Reset all settings ---------------------------------------
    await nav('advanced');
    await evaluate(`document.querySelector('[data-click="open-reset-modal"]').click()`);
    await waitFor(`!!document.querySelector('[data-click="confirm-reset"]')`, 4000, 'reset modal');
    await shot('reset-modal.png');
    await evaluate(`document.querySelector('[data-click="confirm-reset"]').click()`);
    await sleep(1800);
    const afterReset = readSettings();
    evidence.reset_all = {
      undo_binding: afterReset.hotkeys && afterReset.hotkeys.bindings && afterReset.hotkeys.bindings.undo,
      ui_language: afterReset.general && afterReset.general.ui_language,
    };
    if (afterReset.hotkeys?.bindings?.undo !== 'Ctrl+Z') {
      finding('high', 'Settings', 'Reset all settings did not restore hotkey defaults', JSON.stringify(evidence.reset_all), 'Reapply defaults through the same store.');
    }

    // -------- N. Offline/network hygiene ----------------------------------
    const remote = evidence.network_requests.filter(
      (u) => /^https?:/i.test(u) && !/^https?:\/\/(127\.0\.0\.1|localhost|[^/]+\.localhost)(:|\/)/i.test(u),
    );
    if (remote.length) finding('medium', 'Autonomy', 'Remote network requests observed', [...new Set(remote)].slice(0, 10).join('\n'), 'The app should be fully offline.');

    // -------- O. Memory ---------------------------------------------------
    try {
      const ps = `$root=${child.pid}; $all=Get-CimInstance Win32_Process; $ids=@($root); $changed=$true; while($changed){ $changed=$false; foreach($p in $all){ if($ids -contains $p.ParentProcessId -and -not ($ids -contains $p.ProcessId)){ $ids += $p.ProcessId; $changed=$true } } }; $sum=0; foreach($id in $ids){ $pr=Get-Process -Id $id -ErrorAction SilentlyContinue; if($pr){ $sum += $pr.WorkingSet64 } }; [math]::Round($sum/1MB,1)`;
      const out = execFileSync('powershell', ['-NoProfile', '-Command', ps], { encoding: 'utf8' }).trim();
      evidence.memory = { working_set_mb: parseFloat(out), note: 'native process + WebView2 children' };
    } catch (e) { evidence.memory = { error: e.message }; }

    evidence.console_errors = problems.slice();
    if (problems.length) finding('high', 'Stability', 'Console/runtime errors during audit', problems.join(' | '), 'Fix exceptions.');
  } finally {
    try { ws && ws.close(); } catch (e) {}
    try { execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' }); } catch (e) {}
    await sleep(400);
    try {
      const ps = `Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like '*${path.basename(work).replace(/'/g, "''")}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }`;
      execFileSync('powershell', ['-NoProfile', '-Command', ps], { stdio: 'ignore' });
    } catch (e) {}
    try { fs.rmSync(work, { recursive: true, force: true }); } catch (e) {}
    fs.writeFileSync(path.join(outDir, 'audit-evidence.json'), JSON.stringify(evidence, null, 2), 'utf8');
    const sev = (s) => evidence.findings.filter((f) => f.severity === s).length;
    console.log(`\nAudit done: ${evidence.findings.length} findings (critical ${sev('critical')}, high ${sev('high')}, medium ${sev('medium')}, low ${sev('low')})`);
    console.log(`Evidence: ${path.join(outDir, 'audit-evidence.json')}`);
    for (const f of evidence.findings) console.log(`- [${f.severity}] ${f.area}: ${f.title}`);
  }
}

main().catch((e) => { console.error(e); process.exit(1); });
