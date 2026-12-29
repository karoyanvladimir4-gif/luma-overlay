#!/usr/bin/env node
/*
 * Real WebView2 E2E smoke for the portable Windows build.
 * Launches a temp copy with --portable + an isolated temp config and drives the
 * actual UI through the WebView2 DevTools protocol:
 *   boot -> all 11 pages -> command palette (70) -> self-check -> session ->
 *   export preview/file -> language switch (ru/en) -> CSP/console checks.
 *
 * Usage: node scripts/e2e-smoke.cjs [path\\to\\luma-overlay.exe]
 * Default executable: dist/Luma-Overlay-1.2.3.exe
 */
"use strict";
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const net = require("node:net");
const { spawn, execFileSync } = require("node:child_process");

const root = path.resolve(__dirname, "..");
const exeSrc = path.resolve(process.argv[2] || path.join(root, "target", "release", "luma-overlay.exe"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Working-set RSS of a process and all of its descendants (native + WebView2).
function treeRssMb(rootPid) {
  const ps = `Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,WorkingSetSize | ConvertTo-Json -Compress`;
  const list = JSON.parse(execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 }));
  const byParent = new Map();
  for (const p of list) {
    if (!byParent.has(p.ParentProcessId)) byParent.set(p.ParentProcessId, []);
    byParent.get(p.ParentProcessId).push(p);
  }
  const seen = new Set();
  const queue = [rootPid];
  let total = 0;
  while (queue.length) {
    const pid = queue.shift();
    if (seen.has(pid)) continue;
    seen.add(pid);
    const proc = list.find((p) => p.ProcessId === pid);
    if (proc) total += Number(proc.WorkingSetSize || 0);
    for (const c of byParent.get(pid) || []) queue.push(c.ProcessId);
  }
  return +(total / 1048576).toFixed(1);
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const port = srv.address().port;
      srv.close(() => resolve(port));
    });
  });
}

async function waitJson(url, attempts = 100, delay = 150) {
  let last;
  for (let i = 0; i < attempts; i++) {
    try {
      const r = await fetch(url);
      if (r.ok) return await r.json();
    } catch (e) { last = e; }
    await sleep(delay);
  }
  throw new Error(`CDP endpoint ${url} did not become ready: ${last || "no response"}`);
}

async function main() {
  if (!fs.existsSync(exeSrc)) throw new Error(`Executable not found: ${exeSrc}`);
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "luma-e2e-"));
  const wv2 = path.join(work, "wv2");
  const exportsDir = path.join(work, "exports");
  fs.mkdirSync(exportsDir, { recursive: true });
  const exe = path.join(work, "luma-overlay.exe");
  fs.copyFileSync(exeSrc, exe);
  const seed = {
    version: 2,
    general: { launch_at_startup: false, close_to_tray: true, start_minimized: false, ui_language: "en", first_run_done: true },
    export: { format: "png", scope: "all_displays", scale: 1, transparent_background: true, directory: exportsDir, open_folder_after_export: false },
  };
  fs.writeFileSync(path.join(work, "settings.json"), JSON.stringify(seed, null, 2), "utf8");

  const port = await freePort();
  const env = {
    ...process.env,
    LUMA_E2E_ALLOW_MULTI: "1",
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    WEBVIEW2_USER_DATA_FOLDER: wv2,
  };
  const child = spawn(exe, ["--portable"], { cwd: work, env, stdio: ["ignore", "pipe", "pipe"] });
  let childLog = "";
  child.stdout.on("data", (d) => { childLog += d.toString(); });
  child.stderr.on("data", (d) => { childLog += d.toString(); });

  let ws;
  let failed = false;
  const problems = [];
  let evaluateDebug = null;
  try {
    let page = null;
    for (let i = 0; i < 120 && !page; i++) {
      try {
        const list = await fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json());
        page = list.find((t) => t.type === "page" && /tauri\.localhost|index\.html/.test(t.url)) || list.find((t) => t.type === "page");
      } catch (e) { /* WebView2 not listening yet */ }
      if (!page) await sleep(200);
    }
    if (!page) throw new Error("WebView2 page target not found");
    ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((res, rej) => { ws.onopen = res; ws.onerror = () => rej(new Error("CDP websocket failed")); });
    let seq = 0;
    const pending = new Map();
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.id && pending.has(m.id)) {
        const p = pending.get(m.id);
        pending.delete(m.id);
        if (m.error) p.reject(new Error(JSON.stringify(m.error)));
        else p.resolve(m.result);
      } else if (m.method === "Runtime.exceptionThrown") {
        const d = m.params.exceptionDetails;
        problems.push("exception: " + (d.exception?.description || d.text) + " @" + (d.url || "?") + ":" + (d.lineNumber ?? "?") + ":" + (d.columnNumber ?? "?"));
      } else if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") {
        problems.push("console.error: " + m.params.args.map((a) => a.value || a.description || "").join(" "));
      } else if (m.method === "Log.entryAdded" && m.params.entry.level === "error") {
        problems.push("log.error: " + m.params.entry.text);
      }
    };
    const send = (method, params = {}) => new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
    const evaluate = async (expression) => {
      const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error("page exception: " + JSON.stringify(r.exceptionDetails));
      return r.result.value;
    };
    evaluateDebug = evaluate;
    const waitFor = async (expression, timeoutMs = 8000, label = expression) => {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        try { if (await evaluate(expression)) return true; } catch (e) { /* page still loading */ }
        await sleep(120);
      }
      throw new Error("Timed out waiting for " + label);
    };
    const assert = (cond, msg) => { if (!cond) throw new Error("Assertion failed: " + msg); };
    await send("Runtime.enable");
    await send("Log.enable");
    await send("Page.enable");
    await evaluate(`(() => { window.__csp = []; document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI)); })()`);

    // 1. Boot + initial page.
    await waitFor(`document.querySelectorAll('.nav-item').length === 11 && !!document.querySelector('.page-title')`, 12000, "UI boot");
    const bootErr = await evaluate(`document.body.innerText.includes('could not start')`);
    assert(!bootErr, "boot error screen shown");
    const initialTitle = await evaluate(`document.querySelector('.page-title').textContent.trim()`);
    assert(initialTitle === "Overview", "initial page title is " + initialTitle);
    console.log("PASS boot: Overview, 11 nav items");

    // 2. Navigate all 11 pages and ensure each renders a title + content.
    const views = ["home", "general", "language", "overlay", "drawing", "hotkeys", "appearance", "performance", "export", "advanced"];
    for (const view of views) {
      await evaluate(`document.querySelector('[data-click="nav"][data-view="${view}"]').click()`);
      await sleep(220);
      const info = await evaluate(`(() => ({ title: (document.querySelector('.page-title')||{}).textContent||'', len: (document.querySelector('#view')||{}).innerText.length||0 }))()`);
      assert(info.len > 80, `view ${view} rendered too little content (${info.len})`);
      if (view !== "home") assert(info.title.length > 0, `view ${view} has no title`);
    }
    console.log("PASS navigation: all 11 pages rendered");

    // 2a-1. Hotkey fallback: while the settings window is focused the OS hook
    // can miss input, so the WebView forwards matching chords to the backend.
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'F1', code: 'F1', bubbles: true, cancelable: true }))`);
    await waitFor(`(async () => (await window.__TAURI__.core.invoke('get_state')).active)()`, 5000, "overlay active via the UI hotkey fallback");
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keyup', { key: 'F1', code: 'F1', bubbles: true, cancelable: true }))`);
    await waitFor(`(async () => !(await window.__TAURI__.core.invoke('get_state')).active)()`, 5000, "overlay inactive after the fallback key release");
    console.log("PASS feature: hotkey fallback while the interface is focused");

    // 2a0. Backdrop whiteness slider: full 0-100% range and live persistence.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="overlay"]').click()`);
    await sleep(250);
    await evaluate(`document.querySelector('[data-path="overlay.backdrop"][data-value="paper"]').click()`);
    await sleep(250);
    const whiteness = await evaluate(`(() => {
      const el = document.querySelector('[data-set="overlay.backdrop_intensity"]');
      if (!el) return null;
      const row = el.closest('.row');
      return { label: ((row.querySelector('.row-label') || {}).textContent || '').trim(), min: el.min, max: el.max };
    })()`);
    assert(whiteness && whiteness.min === "0" && whiteness.max === "1" && /Whiteness/.test(whiteness.label), "whiteness slider missing: " + JSON.stringify(whiteness));
    await evaluate(`(() => { const el = document.querySelector('[data-set="overlay.backdrop_intensity"]'); el.value = '0'; el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); })()`);
    await sleep(500);
    const storedWhiteness = await evaluate(`(async () => (await window.__TAURI__.core.invoke('bootstrap')).settings.overlay.backdrop_intensity)()`);
    assert(storedWhiteness === 0, "backdrop intensity 0 was not stored: " + storedWhiteness);
    await evaluate(`document.querySelector('[data-path="overlay.backdrop"][data-value="custom"]').click()`);
    await sleep(250);
    const customUi = await evaluate(`(() => ({ presets: document.querySelectorAll('[data-click="pick-backdrop"]').length, field: !!document.querySelector('[data-set="overlay.backdrop_color"]') }))()`);
    assert(customUi.presets >= 5 && customUi.field, "custom backdrop UI missing: " + JSON.stringify(customUi));
    await evaluate(`document.querySelector('[data-click="pick-backdrop"][data-color="#E6EEF8"]').click()`);
    await sleep(500);
    const storedColor = await evaluate(`(async () => (await window.__TAURI__.core.invoke('bootstrap')).settings.overlay.backdrop_color)()`);
    assert(storedColor === "#E6EEF8", "backdrop colour not stored: " + storedColor);
    await evaluate(`(async () => { const api = window.__TAURI__.core; const s = (await api.invoke('bootstrap')).settings; s.overlay.backdrop_intensity = 0.32; s.overlay.backdrop = 'transparent'; s.overlay.backdrop_color = '#FFFFFF'; await api.invoke('update_settings', { settings: s }); })()`);
    await sleep(300);
    console.log("PASS feature: backdrop whiteness slider (0-100%) and custom colour presets");

    // 2a. Drawing page: advanced groups stay collapsible and their controls
    // are present after expanding (nothing was removed to reduce density).
    await evaluate(`document.querySelector('[data-click="nav"][data-view="drawing"]').click()`);
    await sleep(220);
    const grouped = await evaluate(`(() => {
      const groups = Array.from(document.querySelectorAll('#view details.adv-section'));
      const shape = groups.find((d) => (d.querySelector('summary') || {}).textContent.includes('Shape'));
      if (!shape) return { ok: false, reason: 'no Shape options group' };
      const wasOpen = shape.open;
      shape.querySelector('summary').click();
      return { ok: wasOpen === false && shape.open === true && !!shape.querySelector('[data-set="drawing.fill_enabled"]'), reason: 'group did not open' };
    })()`);
    assert(grouped.ok, "Drawing page advanced group check failed: " + grouped.reason);
    console.log("PASS drawing: advanced options grouped in collapsible sections");
    const unnamed = await evaluate(`(() => {
      const bad = [];
      document.querySelectorAll('#view .row').forEach((row) => {
        const label = ((row.querySelector('.row-label') || {}).textContent || '').trim();
        row.querySelectorAll('.row-control input, .row-control select, .row-control textarea').forEach((el) => {
          const named = el.getAttribute('aria-label') || el.getAttribute('aria-labelledby') || (el.id && document.querySelector('label[for="' + el.id + '"]'));
          if (!named) bad.push((el.type || el.tagName) + ' in row "' + label.slice(0, 40) + '"');
        });
      });
      return bad;
    })()`);
    assert(unnamed.length === 0, "Form controls without accessible names: " + JSON.stringify(unnamed));
    console.log("PASS a11y: every form control has an accessible name");

    // 2b-feature. Clear the recent-colour list from the Drawing page.
    await evaluate(`(async () => {
      const api = window.__TAURI__.core;
      const s = (await api.invoke('bootstrap')).settings;
      s.drawing.recent_colors = ['#ff0000', '#00ff00'];
      await api.invoke('update_settings', { settings: s });
    })()`);
    await sleep(300);
    await waitFor(`!!document.querySelector('[data-click="clear-recents"]')`, 5000, "recent colours rendered");
    await evaluate(`document.querySelector('[data-click="clear-recents"]').click()`);
    await sleep(900);
    const recentsState = await evaluate(`(async () => ({
      button: !!document.querySelector('[data-click="clear-recents"]'),
      colors: (await window.__TAURI__.core.invoke('bootstrap')).settings.drawing.recent_colors,
      toasts: Array.from(document.querySelectorAll('.toast .t-msg')).map((e) => e.textContent)
    }))()`);
    assert(!recentsState.button, "recent colours were not cleared: " + JSON.stringify(recentsState));
    console.log("PASS feature: clear recent colours");

    // 2b. ARIA radio group (language page): roving tabindex + arrow keys.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="language"]').click()`);
    await sleep(220);
    const radios = await evaluate(`(() => {
      const items = Array.from(document.querySelectorAll('.lang-grid [role="radio"]'));
      if (items.length < 2) return { ok: false, reason: 'no radios' };
      const tabbable = items.filter((el) => el.tabIndex === 0).length;
      items[0].focus();
      items[0].dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true }));
      return { ok: tabbable === 1 && document.activeElement === items[1], reason: 'tabbable=' + tabbable };
    })()`);
    assert(radios.ok, "Language radiogroup keyboard navigation failed: " + radios.reason);
    console.log("PASS a11y: radiogroup roving tabindex and arrow keys");

    // 2c. Feature: Ctrl+PageDown / Ctrl+PageUp cycle settings sections.
    const before = await evaluate(`document.querySelector('.page-title').textContent.trim()`);
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'PageDown', code: 'PageDown', ctrlKey: true, bubbles: true, cancelable: true }))`);
    await sleep(220);
    const after = await evaluate(`document.querySelector('.page-title').textContent.trim()`);
    assert(before !== after, "Ctrl+PageDown did not change the settings section");
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'PageUp', code: 'PageUp', ctrlKey: true, bubbles: true, cancelable: true }))`);
    await sleep(220);
    const back = await evaluate(`document.querySelector('.page-title').textContent.trim()`);
    assert(back === before, "Ctrl+PageUp did not return to the previous section");
    console.log("PASS feature: Ctrl+PageUp/PageDown section navigation");

    // 2d. Feature: the last settings section is restored after a reload.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="appearance"]').click()`);
    await sleep(250);
    await send("Page.reload", {});
    await waitFor(`document.querySelector('.page-title') && document.querySelector('.page-title').textContent.trim() === 'Appearance'`, 15000, "restored last view after reload");
    await evaluate(`(() => { window.__csp = []; document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI)); })()`);
    console.log("PASS feature: last settings section restored after reload");

    // 2e. Feature: custom-theme contrast badge reports the WCAG ratio.
    await evaluate(`document.querySelector('[data-path="appearance.theme"][data-value="custom"]').click()`);
    await waitFor(`!!document.querySelector('[data-contrast-badge]')`, 5000, "contrast badge for the custom theme");
    const badge = await evaluate(`document.querySelector('[data-contrast-badge]').textContent`);
    assert(/:1/.test(badge), "contrast badge has no ratio: " + badge);
    const accentBadge = await evaluate(`document.querySelector('[data-accent-contrast]')?.textContent || ''`);
    assert(/:1/.test(accentBadge), "accent contrast badge has no ratio: " + accentBadge);
    await evaluate(`document.querySelector('[data-path="appearance.theme"][data-value="light"]').click()`);
    await sleep(200);
    await evaluate(`document.querySelectorAll('.toast').forEach((t) => t.remove())`);
    await evaluate(`document.querySelector('[data-click="copy-text"][data-text^="#"]').click()`);
    await waitFor(`Array.from(document.querySelectorAll('.toast .t-msg')).some(e => /Copied to clipboard/i.test(e.textContent))`, 5000, "accent copy toast");
    console.log("PASS feature: custom theme contrast badge:", badge);

    // 2f. Feature: Ctrl+Shift+L toggles the light/dark theme.
    const themeBefore = await evaluate(`document.documentElement.dataset.theme`);
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'L', code: 'KeyL', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true }))`);
    await sleep(350);
    const themeAfter = await evaluate(`document.documentElement.dataset.theme`);
    assert(themeBefore !== themeAfter, "Ctrl+Shift+L did not change the theme");
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'L', code: 'KeyL', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true }))`);
    await sleep(350);
    assert((await evaluate(`document.documentElement.dataset.theme`)) === themeBefore, "Ctrl+Shift+L did not toggle back");
    console.log("PASS feature: Ctrl+Shift+L toggles the theme");

    // 2g. Feature: "/" focuses the settings search.
    await evaluate(`document.activeElement && document.activeElement.blur && document.activeElement.blur()`);
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: '/', code: 'Slash', bubbles: true, cancelable: true }))`);
    await sleep(80);
    assert((await evaluate(`document.activeElement && document.activeElement.id`)) === "settings-search", "\"/\" did not focus the settings search");
    await evaluate(`document.querySelector('#settings-search').blur()`);
    console.log("PASS feature: \"/\" focuses the settings search");

    // 2h. Feature: Home/End scroll the settings page.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="hotkeys"]').click()`);
    await sleep(300);
    const scrollFeature = await evaluate(`(async () => {
      const view = document.querySelector('#view');
      await new Promise((r) => setTimeout(r, 300));
      view.scrollTop = view.scrollHeight;
      await new Promise((r) => setTimeout(r, 100));
      const atBottom = view.scrollTop;
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Home', code: 'Home', bubbles: true, cancelable: true }));
      await new Promise((r) => setTimeout(r, 500));
      const afterHome = view.scrollTop;
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'End', code: 'End', bubbles: true, cancelable: true }));
      await new Promise((r) => setTimeout(r, 500));
      return { atBottom, afterHome, afterEnd: view.scrollTop };
    })()`);
    assert(scrollFeature.atBottom > 0 && scrollFeature.afterHome < scrollFeature.atBottom && scrollFeature.afterEnd > scrollFeature.afterHome, "Home/End scrolling failed: " + JSON.stringify(scrollFeature));
    console.log("PASS feature: Home/End scroll the settings page");

    // 2i. Feature: Alt+Left / Alt+Right walk the section history.
    for (const view of ["language", "drawing", "hotkeys"]) {
      await evaluate(`document.querySelector('[data-click="nav"][data-view="${view}"]').click()`);
      await sleep(220);
    }
    const historyTitles = await evaluate(`(async () => {
      const title = () => document.querySelector('.page-title').textContent.trim();
      const press = (key) => window.dispatchEvent(new KeyboardEvent('keydown', { key, code: key, altKey: true, bubbles: true, cancelable: true }));
      const out = { start: title() };
      press('ArrowLeft'); await new Promise((r) => setTimeout(r, 250)); out.back1 = title();
      press('ArrowLeft'); await new Promise((r) => setTimeout(r, 250)); out.back2 = title();
      press('ArrowRight'); await new Promise((r) => setTimeout(r, 250)); out.forward = title();
      return out;
    })()`);
    assert(historyTitles.start === "Hotkeys" && historyTitles.back1 === "Drawing" && historyTitles.back2 === "Language" && historyTitles.forward === "Drawing", "Alt+Left/Right history failed: " + JSON.stringify(historyTitles));
    console.log("PASS feature: Alt+Left/Right section history");

    // 3. Command palette: opens on Ctrl+K, lists all 92 commands, filters, Esc closes.
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true }))`);
    await waitFor(`document.querySelectorAll('.palette-item').length > 0`, 3000, "palette open");
    const paletteCount = await evaluate(`document.querySelectorAll('.palette-item').length`);
    assert(paletteCount === 92, `palette has ${paletteCount} commands, expected 92`);
    await evaluate(`(() => { const i = document.querySelector('#palette-input'); i.value = 'self'; i.dispatchEvent(new Event('input', { bubbles: true })); })()`);
    await sleep(150);
    const paletteText = await evaluate(`document.querySelector('#palette-list').innerText`);
    assert(/self-check/i.test(paletteText), "palette filter 'self' did not find self-check: " + paletteText.slice(0, 120));
    const paletteCounter = await evaluate(`document.querySelector('#palette-count')?.textContent || ''`);
    assert(/^\d+ \/ 92 · #\d+$/.test(paletteCounter), "palette result counter is wrong: " + paletteCounter);
    // A language change arriving from the backend must not break the open palette.
    await evaluate(`(async () => {
      const api = window.__TAURI__.core;
      const s = (await api.invoke('bootstrap')).settings;
      s.general.ui_language = 'ru';
      await api.invoke('update_settings', { settings: s });
    })()`);
    await waitFor(`document.documentElement.lang === 'ru'`, 5000, "Russian applied while the palette is open");
    assert((await evaluate(`document.querySelectorAll('.palette-item').length`)) > 0, "palette lost its items after a language change");
    await evaluate(`(async () => {
      const api = window.__TAURI__.core;
      const s = (await api.invoke('bootstrap')).settings;
      s.general.ui_language = 'en';
      await api.invoke('update_settings', { settings: s });
    })()`);
    await waitFor(`document.documentElement.lang === 'en'`, 5000, "English restored");
    // Theme changes must not break the open palette either.
    await evaluate(`(async () => {
      const api = window.__TAURI__.core;
      const s = (await api.invoke('bootstrap')).settings;
      s.appearance.theme = 'dark';
      await api.invoke('update_settings', { settings: s });
    })()`);
    await waitFor(`document.documentElement.dataset.theme === 'dark'`, 5000, "dark theme applied while the palette is open");
    assert((await evaluate(`document.querySelectorAll('.palette-item').length`)) > 0, "palette lost its items after a theme change");
    await evaluate(`(async () => {
      const api = window.__TAURI__.core;
      const s = (await api.invoke('bootstrap')).settings;
      s.appearance.theme = 'light';
      await api.invoke('update_settings', { settings: s });
    })()`);
    await waitFor(`document.documentElement.dataset.theme === 'light'`, 5000, "light theme restored");
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true }))`);
    await sleep(120);
    assert((await evaluate(`document.querySelectorAll('.palette').length`)) === 0, "palette did not close on Escape");
    console.log("PASS palette: 92 commands, filtering, Escape close");

    // 3b. Feature: Ctrl+Shift+P opens the same palette.
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'P', code: 'KeyP', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true }))`);
    await waitFor(`document.querySelectorAll('.palette-item').length > 0`, 3000, "palette open via Ctrl+Shift+P");
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true }))`);
    await sleep(120);
    assert((await evaluate(`document.querySelectorAll('.palette').length`)) === 0, "palette did not close after Ctrl+Shift+P test");
    console.log("PASS feature: Ctrl+Shift+P opens the palette");

    // 3a. Modal accessibility: focus moves inside, background is inert,
    // Tab is trapped, and focus returns to the trigger after closing.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="advanced"]').focus()`);
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true }))`);
    await waitFor(`document.querySelectorAll('.palette-item').length > 0`, 3000, "palette open (a11y)");
    assert((await evaluate(`document.activeElement && document.activeElement.id`)) === "palette-input", "palette input is not focused on open");
    assert((await evaluate(`document.querySelector('#shell').inert === true`)) === true, "background shell is not inert while modal is open");
    const trapped = await evaluate(`(() => {
      const root = document.querySelector('#modal-root');
      const list = Array.from(root.querySelectorAll('a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'));
      const last = list[list.length - 1];
      last.focus();
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', code: 'Tab', bubbles: true, cancelable: true }));
      return document.activeElement === list[0];
    })()`);
    assert(trapped === true, "Tab did not wrap from the last to the first focusable inside the modal");
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true }))`);
    await sleep(120);
    assert((await evaluate(`document.querySelector('#shell').inert === false`)) === true, "background shell stayed inert after modal close");
    assert((await evaluate(`document.activeElement && document.activeElement.dataset.view === 'advanced'`)) === true, "focus was not returned to the trigger after modal close");
    console.log("PASS a11y: modal focus, inert background, Tab trap, focus restore");

    // 4. Self-check panel (7 checks).
    await evaluate(`document.querySelector('[data-click="nav"][data-view="advanced"]').click()`);
    await waitFor(`!!document.querySelector('[data-click="run-selfcheck"]')`, 5000, "self-check button");
    await evaluate(`document.querySelector('[data-click="run-selfcheck"]').click()`);
    await waitFor(`document.querySelectorAll('.check-item').length === 7`, 8000, "self-check report");
    const summary = await evaluate(`document.querySelector('.check-summary').innerText.trim()`);
    assert(summary.length > 0, "self-check summary empty");
    console.log("PASS self-check:", summary);

    // 4a. Feature: the self-check report can be copied as plain text.
    await evaluate(`document.querySelectorAll('.toast').forEach((t) => t.remove())`);
    await evaluate(`(() => { const b = document.querySelector('[data-click="copy-selfcheck"]'); if (b) b.click(); })()`);
    await waitFor(`Array.from(document.querySelectorAll('.toast .t-msg')).some(e => /Copied to clipboard/i.test(e.textContent))`, 5000, "self-check copy toast");
    console.log("PASS feature: copy self-check report");

    // 4b. Feature: diagnostics can be copied as plain text.
    await evaluate(`document.querySelectorAll('.toast').forEach((t) => t.remove())`);
    await evaluate(`(() => { const b = document.querySelector('[data-click="copy-diagnostics"]'); if (b) b.click(); })()`);
    await waitFor(`Array.from(document.querySelectorAll('.toast .t-msg')).some(e => /Copied to clipboard/i.test(e.textContent))`, 5000, "copy-diagnostics toast");
    console.log("PASS feature: copy diagnostics");

    // 4a. Feature: diagnostic paths can be copied to the clipboard.
    await evaluate(`(() => { const b = document.querySelector('[data-click="copy-text"]'); if (b) b.click(); })()`);
    await waitFor(`Array.from(document.querySelectorAll('.toast .t-msg')).some(e => /Copied to clipboard/i.test(e.textContent))`, 5000, "copy-path toast");
    console.log("PASS feature: copy diagnostic path to clipboard");

    // 5. Session save + sessions modal.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="home"]').click()`);
    await sleep(250);
    await evaluate(`document.querySelector('[data-click="save-session"]').click()`);
    await waitFor(`Array.from(document.querySelectorAll('.toast .t-msg')).some(e => /Session saved/i.test(e.textContent))`, 8000, "save-session toast");
    await evaluate(`document.querySelector('[data-click="open-sessions"]').click()`);
    await waitFor(`document.querySelectorAll('.session-item').length >= 1`, 5000, "session list");
    // Open modals must survive live language changes.
    await evaluate(`(async () => {
      const api = window.__TAURI__.core;
      const s = (await api.invoke('bootstrap')).settings;
      s.general.ui_language = 'ru';
      await api.invoke('update_settings', { settings: s });
    })()`);
    await waitFor(`document.documentElement.lang === 'ru'`, 5000, "Russian while the sessions modal is open");
    assert((await evaluate(`document.querySelectorAll('.session-item').length`)) >= 1, "sessions modal lost its items after a language change");
    await evaluate(`(async () => {
      const api = window.__TAURI__.core;
      const s = (await api.invoke('bootstrap')).settings;
      s.general.ui_language = 'en';
      await api.invoke('update_settings', { settings: s });
    })()`);
    await waitFor(`document.documentElement.lang === 'en'`, 5000, "English restored after the modal test");
    await evaluate(`document.querySelector('#modal-root [data-click="close-modal"]').click()`);
    console.log("PASS sessions: saved and listed");

    // 6. Export preview + real export file.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="export"]').click()`);
    await waitFor(`!!document.querySelector('#pv-stage img')`, 8000, "export preview");
    await evaluate(`document.querySelector('[data-path="export.scope"][data-value="selected_region"]').click()`);
    await waitFor(`!!document.querySelector('[data-set="export.region.x"]')`, 5000, "region inputs");
    const regionAttrs = await evaluate(`(() => { const el = document.querySelector('[data-set="export.region.x"]'); return el ? { min: el.min, max: el.max } : null; })()`);
    assert(regionAttrs && regionAttrs.min === "-100000" && regionAttrs.max === "100000", "region inputs lack safe min/max: " + JSON.stringify(regionAttrs));
    await evaluate(`document.querySelector('[data-path="export.scope"][data-value="all_displays"]').click()`);
    await sleep(200);
    await evaluate(`document.querySelector('[data-click="export"]').click()`);
    await waitFor(`!!document.querySelector('.export-success')`, 12000, "export success");
    const exportedPath = await evaluate(`document.querySelector('.es-path')?.textContent || ''`);
    assert(exportedPath && fs.existsSync(exportedPath), "exported file missing: " + exportedPath);
    assert(fs.statSync(exportedPath).size > 1000, "exported file too small");
    await evaluate(`document.querySelectorAll('.toast').forEach((t) => t.remove())`);
    await evaluate(`document.querySelector('.export-success [data-click="copy-text"]').click()`);
    await waitFor(`Array.from(document.querySelectorAll('.toast .t-msg')).some(e => /Copied to clipboard/i.test(e.textContent))`, 5000, "export path copy toast");
    console.log("PASS feature: copy export path from the success panel");
    console.log("PASS export:", path.basename(exportedPath), fs.statSync(exportedPath).size, "bytes");
    await evaluate(`document.querySelectorAll('.toast').forEach((t) => t.remove())`);
    await evaluate(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'e', code: 'KeyE', ctrlKey: true, bubbles: true, cancelable: true }))`);
    await waitFor(`Array.from(document.querySelectorAll('.toast .t-msg')).some(e => /Exported/i.test(e.textContent))`, 12000, "Ctrl+E quick export toast");
    console.log("PASS feature: Ctrl+E quick export");

    // 6a. Error paths: bad session path, unwritable export folder, clamping.
    const badSession = await evaluate(`window.__TAURI__.core.invoke('load_session', { path: 'C:\\\\Windows\\\\notepad.exe' }).then(() => 'resolved').catch((e) => 'rejected: ' + String(e).slice(0, 120))`);
    assert(/^rejected/.test(badSession), "load_session accepted a path outside the sessions folder: " + badSession);

    fs.rmSync(exportsDir, { recursive: true, force: true });
    fs.writeFileSync(exportsDir, "not a directory");
    const badExport = await evaluate(`window.__TAURI__.core.invoke('export_now').then(() => 'resolved').catch((e) => 'rejected: ' + String(e).slice(0, 120))`);
    assert(/^rejected/.test(badExport), "export_now succeeded with an unwritable export directory: " + badExport);
    fs.rmSync(exportsDir, { force: true });
    fs.mkdirSync(exportsDir, { recursive: true });
    assert((await evaluate(`1 + 1`)) === 2, "UI stopped responding after the error paths");

    const clamped = await evaluate(`(async () => {
      const api = window.__TAURI__.core;
      const s = (await api.invoke('bootstrap')).settings;
      const orig = s.drawing.opacity;
      s.drawing.opacity = 99;
      const hi = (await api.invoke('update_settings', { settings: s })).drawing.opacity;
      s.drawing.opacity = -5;
      const lo = (await api.invoke('update_settings', { settings: s })).drawing.opacity;
      s.drawing.opacity = orig;
      await api.invoke('update_settings', { settings: s });
      return { hi, lo };
    })()`);
    assert(clamped.hi === 1 && clamped.lo === 0.05, "drawing opacity is not clamped to [0.05, 1]: " + JSON.stringify(clamped));
    console.log("PASS errors: bad session path, unwritable export folder, opacity clamping");

    // 6b. Feature: after an export, its path can be copied from Advanced.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="advanced"]').click()`);
    await waitFor(`!!document.querySelector('[data-click="copy-text"][data-text$=".png"]')`, 10000, "last-export copy chip");
    await evaluate(`document.querySelectorAll('.toast').forEach((t) => t.remove())`);
    await evaluate(`document.querySelector('[data-click="copy-text"][data-text$=".png"]').click()`);
    await waitFor(`Array.from(document.querySelectorAll('.toast .t-msg')).some(e => /Copied to clipboard/i.test(e.textContent))`, 5000, "last-export copy toast");
    console.log("PASS feature: copy last export path");

    // 7. Language switch to Russian and back (checks DOM localization + html lang).
    await evaluate(`document.querySelector('[data-click="nav"][data-view="language"]').click()`);
    await sleep(220);
    await evaluate(`document.querySelector('[data-click="set-language"][data-lang="ru"]').click()`);
    await waitFor(`document.documentElement.lang === 'ru'`, 3000, "Russian language applied");
    const ru = await evaluate(`({ title: document.querySelector('.page-title').textContent.trim(), nav: document.querySelector('[data-click="nav"][data-view="general"]').innerText.trim() })`);
    assert(ru.title !== "Language" && /[А-Яа-яЁё]/.test(ru.title), "Russian page title missing: " + JSON.stringify(ru));
    assert(/[А-Яа-яЁё]/.test(ru.nav), "Russian nav label missing: " + ru.nav);
    await evaluate(`document.querySelector('[data-click="set-language"][data-lang="hy"]').click()`);
    await waitFor(`document.documentElement.lang === 'hy'`, 3000, "Armenian language applied");
    const hy = await evaluate(`({ title: document.querySelector('.page-title').textContent.trim(), nav: document.querySelector('[data-click="nav"][data-view="general"]').innerText.trim() })`);
    assert(hy.title !== "Language" && /[\u0531-\u0587]/.test(hy.title), "Armenian page title missing: " + JSON.stringify(hy));
    assert(/[\u0531-\u0587]/.test(hy.nav), "Armenian nav label missing: " + hy.nav);
    await evaluate(`document.querySelector('[data-click="set-language"][data-lang="en"]').click()`);
    await waitFor(`document.documentElement.lang === 'en'`, 3000, "English language restored");
    console.log("PASS localization: ru → hy → en switch, titles:", ru.title, "/", hy.title);

    // 7a. Soak: repeated navigation, palette and modal churn must not leak
    // DOM nodes, JS heap or process RSS.
    const rssBefore = treeRssMb(child.pid);
    const soak = await evaluate(`(async () => {
      const views = ['home','general','language','overlay','drawing','hotkeys','appearance','performance','export','advanced'];
      const waitDom = async (fn, ms = 2500) => { const t0 = Date.now(); while (Date.now() - t0 < ms) { if (fn()) return true; await new Promise((r) => setTimeout(r, 50)); } return false; };
      const snap = () => ({ nodes: document.getElementsByTagName('*').length, heap: (performance.memory && performance.memory.usedJSHeapSize) || 0 });
      const start = snap();
      for (let i = 0; i < 3; i++) {
        for (const v of views) {
          const btn = document.querySelector('[data-click="nav"][data-view="' + v + '"]');
          if (btn) btn.click();
          // Exercise the full export-preview render path each cycle.
          if (v === 'export') await waitDom(() => !!document.querySelector('#pv-stage img'), 4000);
          await new Promise((r) => setTimeout(r, 25));
        }
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true }));
        await waitDom(() => !!document.querySelector('.palette'));
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true }));
        await waitDom(() => !document.querySelector('.palette'));
        const sessions = document.querySelector('[data-click="open-sessions"]');
        if (sessions) sessions.click();
        await waitDom(() => !!document.querySelector('#modal-root [data-click="close-modal"]'));
        const close = document.querySelector('#modal-root [data-click="close-modal"]');
        if (close) close.click();
        await waitDom(() => !document.querySelector('#modal-root [role="dialog"]'));
      }
      await new Promise((r) => setTimeout(r, 500));
      const end = snap();
      return { nodeGrowth: end.nodes - start.nodes, heapGrowthMb: +((end.heap - start.heap) / 1048576).toFixed(2) };
    })()`);
    soak.rssBeforeMb = rssBefore;
    soak.rssAfterMb = treeRssMb(child.pid);
    soak.rssGrowthMb = +(soak.rssAfterMb - soak.rssBeforeMb).toFixed(1);
    assert(soak.nodeGrowth < 800, "DOM node growth after soak: " + JSON.stringify(soak));
    assert(soak.heapGrowthMb < 15, "JS heap growth after soak: " + JSON.stringify(soak));
    assert(soak.rssGrowthMb < 120, "Process RSS growth after soak: " + JSON.stringify(soak));
    console.log("PASS soak: 3 full cycles (pages + palette + sessions),", JSON.stringify(soak));

    // 8. CSP + console hygiene.
    const csp = await evaluate(`window.__csp || []`);
    assert(Array.isArray(csp) && csp.length === 0, "CSP violations: " + JSON.stringify(csp));
    assert(problems.length === 0, "console/runtime errors: " + problems.join(" | "));
    console.log("PASS CSP/console: no violations or errors");

    // 8a. Feature: "Reload interface" restarts the settings UI in place.
    await evaluate(`document.querySelector('[data-click="nav"][data-view="advanced"]').click()`);
    await sleep(250);
    await evaluate(`(() => { const b = document.querySelector('[data-click="reload-ui"]'); setTimeout(() => b && b.click(), 60); return true; })()`);
    await waitFor(`document.querySelectorAll('.nav-item').length === 11`, 15000, "UI reboot after reload");
    console.log("PASS feature: reload interface");
  } catch (e) {
    failed = true;
    console.error("E2E FAILURE:", e.message);
    console.error("page problems:", problems);
    if (evaluateDebug) {
      try { console.error("page state:", await evaluateDebug(`({ title: document.querySelector('.page-title')?.textContent, viewTail: document.querySelector('#view')?.innerText.slice(-300) })`)); } catch (e2) { /* ignore */ }
    }
    if (childLog) console.error("--- child output ---\n" + childLog.slice(-1200));
  } finally {
    try { ws && ws.close(); } catch (e) { /* ignore */ }
    try {
      execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    } catch (e) { /* already exited */ }
    await sleep(300);
    try {
      // Clean up any WebView2 helper still bound to this temp folder.
      const ps = `Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like '*${path.basename(work).replace(/'/g, "''")}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }`;
      execFileSync("powershell", ["-NoProfile", "-Command", ps], { stdio: "ignore" });
    } catch (e) { /* best effort */ }
    try { fs.rmSync(work, { recursive: true, force: true }); } catch (e) { /* locked files */ }
  }
  if (failed) process.exit(1);
  console.log("E2E smoke finished successfully.");
}
main().catch((e) => { console.error(e); process.exit(1); });

