#!/usr/bin/env node
/*
 * Real OS-level integration test for the global overlay drawing mode.
 *
 * It launches the real release EXE in an isolated portable profile, hides the
 * settings window, and then injects REAL keyboard input with keybd_event
 * (through the same low-level hook path a physical keyboard uses):
 *   - toggle the overlay on/off with the assigned hotkey (rebound to F13 so a
 *     leaked key cannot disturb normal F1 usage),
 *   - Escape while active,
 *   - re-activation after Escape,
 *   - a burst of 42 toggles (parity checked),
 *   - Hold mode: active while the key is held, off on release.
 *
 * Usage: node scripts/test-overlay-hotkeys.cjs [path\to\luma-overlay.exe]
 */
'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { spawn, execFileSync } = require('node:child_process');

const root = path.resolve(__dirname, '..');
const exeSrc = path.resolve(process.argv[2] || path.join(root, 'target', 'release', 'luma-overlay.exe'));
const sendKey = path.join(root, 'scripts', 'send-key.ps1');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const VK_F13 = 0x7C;
const VK_ESCAPE = 0x1B;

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

function press(vk, count = 1, extra = []) {
  execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', sendKey, '-Vk', String(vk), '-Count', String(count), ...extra], { timeout: 120000 });
}

const results = [];
function record(name, ok, detail) {
  results.push({ name, ok, detail });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? ' - ' + detail : ''}`);
}

(async () => {
  if (!fs.existsSync(exeSrc)) throw new Error(`Executable not found: ${exeSrc}`);
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'luma-hotkey-os-'));
  const exe = path.join(work, 'luma-overlay.exe');
  fs.copyFileSync(exeSrc, exe);
  fs.writeFileSync(
    path.join(work, 'settings.json'),
    JSON.stringify({
      version: 2,
      general: { launch_at_startup: false, close_to_tray: true, start_minimized: false, ui_language: 'en', first_run_done: true },
      hotkeys: { enabled: true },
    }, null, 2),
    'utf8',
  );
  const port = await freePort();
  const child = spawn(exe, ['--portable'], {
    cwd: work,
    env: {
      ...process.env,
      LUMA_E2E_ALLOW_MULTI: '1',
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      WEBVIEW2_USER_DATA_FOLDER: path.join(work, 'wv2'),
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let ws;
  let failures = 0;
  try {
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
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.id && pending.has(m.id)) {
        const p = pending.get(m.id);
        pending.delete(m.id);
        if (m.error) p.reject(new Error(JSON.stringify(m.error)));
        else p.resolve(m.result);
      }
    };
    const send = (method, params = {}) => new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
    const evaluate = async (expression) => {
      const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error('page exception: ' + JSON.stringify(r.exceptionDetails));
      return r.result.value;
    };
    await send('Runtime.enable');
    for (let i = 0; i < 120; i++) {
      try {
        if (await evaluate(`document.querySelectorAll('.nav-item').length === 11`)) break;
      } catch (e) { /* loading */ }
      await sleep(150);
    }
    const state = () => evaluate(`window.__TAURI__.core.invoke('get_state')`);
    const waitActive = async (want, timeoutMs = 4000) => {
      const deadline = Date.now() + timeoutMs;
      let last = null;
      while (Date.now() < deadline) {
        last = await state();
        if (last.active === want) return last;
        await sleep(100);
      }
      return last;
    };

    // Rebind activation to F13 (both modes) and keep Toggle for the first part.
    const boot = await evaluate(`window.__TAURI__.core.invoke('bootstrap')`);
    const settings = boot.settings;
    settings.overlay.activation_mode = 'toggle';
    settings.hotkeys.bindings.hold_activate = 'F13';
    settings.hotkeys.bindings.toggle_activate = 'F13';
    await evaluate(`window.__TAURI__.core.invoke('update_settings', { settings: ${JSON.stringify(settings)} })`);
    await sleep(400);
    // Hide the settings window so the hotkey is truly global (foreground = other app).
    // LUMA_TEST_KEEP_WINDOW=1 keeps it open to reproduce "hotkeys while the UI is open".
    if (!process.env.LUMA_TEST_KEEP_WINDOW) {
      await evaluate(`window.__TAURI__.window.getCurrentWindow().hide()`);
      await sleep(400);
    }

    let st = await waitActive(false);
    record('starts inactive', st && st.active === false, `active=${st && st.active}`);

    press(VK_F13);
    st = await waitActive(true);
    record('hotkey activates the overlay', st && st.active === true, `active=${st && st.active}`);

    press(VK_F13);
    st = await waitActive(false);
    record('same hotkey deactivates the overlay', st && st.active === false, `active=${st && st.active}`);

    press(VK_F13);
    st = await waitActive(true);
    record('reactivates after a full cycle', st && st.active === true, `active=${st && st.active}`);

    press(VK_ESCAPE);
    st = await waitActive(false);
    record('Escape deactivates the overlay', st && st.active === false, `active=${st && st.active}`);

    press(VK_F13);
    st = await waitActive(true);
    record('reactivates after Escape', st && st.active === true, `active=${st && st.active}`);

    // 42 real toggles: parity is checked against the state *before* the burst.
    const beforeBurst = (await state()).active;
    press(VK_F13, 21, ['-GapMs', '150']);
    st = await waitActive(!beforeBurst, 8000);
    record('21 toggles flip parity (odd count)', st && st.active === !beforeBurst, `before=${beforeBurst} active=${st && st.active}`);
    press(VK_F13, 21, ['-GapMs', '150']);
    st = await waitActive(beforeBurst, 8000);
    record('42 toggles return to the initial state', st && st.active === beforeBurst, `expected=${beforeBurst} active=${st && st.active}`);

    // Hold mode: down activates, up deactivates.
    const boot2 = await evaluate(`window.__TAURI__.core.invoke('bootstrap')`);
    const settings2 = boot2.settings;
    settings2.overlay.activation_mode = 'hold';
    await evaluate(`window.__TAURI__.core.invoke('update_settings', { settings: ${JSON.stringify(settings2)} })`);
    await sleep(400);
    press(VK_F13, 1, ['-DownOnly']);
    st = await waitActive(true);
    record('Hold mode activates while the key is down', st && st.active === true, `active=${st && st.active}`);
    press(VK_F13, 1, ['-UpOnly']);
    st = await waitActive(false);
    record('Hold mode deactivates on key release', st && st.active === false, `active=${st && st.active}`);

    // Exactly one instance of the application process.
    const count = execFileSync('powershell', ['-NoProfile', '-Command', `@(Get-Process -Name 'luma-overlay' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq '${exe.replace(/'/g, "''")}' }).Count`], { encoding: 'utf8' }).trim();
    record('single application instance', count === '1', `instances=${count}`);
  } catch (e) {
    record('test run', false, e.message);
    failures++;
  } finally {
    for (const r of results) if (!r.ok) failures++;
    // Make sure nothing is left down.
    try { press(VK_F13, 1, ['-UpOnly']); } catch (e) { /* ignore */ }
    try { press(VK_ESCAPE, 1); } catch (e) { /* ignore */ }
    try { ws && ws.close(); } catch (e) { /* ignore */ }
    try { execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' }); } catch (e) { /* ignore */ }
    await sleep(400);
    try { fs.rmSync(work, { recursive: true, force: true }); } catch (e) { /* ignore */ }
    fs.mkdirSync(path.join(root, 'reports', 'overlay'), { recursive: true });
    fs.writeFileSync(
      path.join(root, 'reports', 'overlay', 'os-hotkey-results.json'),
      JSON.stringify({ generated_at: new Date().toISOString(), exe: exeSrc, results }, null, 2),
      'utf8',
    );
    console.log(`\n${results.length - failures}/${results.length} OS-level checks passed`);
    process.exit(failures ? 1 : 0);
  }
})().catch((e) => { console.error(e); process.exit(2); });
