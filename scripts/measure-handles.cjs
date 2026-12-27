#!/usr/bin/env node
/*
 * Resource check for the portable build: counts handles, threads and
 * GDI/USER objects for the app process tree during UI churn and after the
 * settings window is closed to the tray (WebView2 must be released).
 *
 * Usage: node scripts/measure-handles.cjs [exe]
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

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => { const p = srv.address().port; srv.close(() => resolve(p)); });
  });
}

// Sum handles/threads/GDI/USER objects over the process and all descendants.
function snapshot(rootPid) {
  const ps = `
$rootPid = ${Number(rootPid)}
Add-Type -Name GuiRes -Namespace Win32 -MemberDefinition '[DllImport("user32.dll")] public static extern uint GetGuiResources(IntPtr hProcess, uint uiFlags);'
$all = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId
$ids = New-Object System.Collections.Generic.List[int]
$queue = New-Object System.Collections.Generic.Queue[int]
$queue.Enqueue($rootPid)
while ($queue.Count -gt 0) {
  $cur = $queue.Dequeue()
  if ($ids.Contains($cur)) { continue }
  $ids.Add($cur) | Out-Null
  foreach ($c in $all | Where-Object { $_.ParentProcessId -eq $cur }) { $queue.Enqueue([int]$c.ProcessId) }
}
$rows = foreach ($procId in $ids) {
  $p = Get-Process -Id $procId -ErrorAction SilentlyContinue
  if ($p) { [pscustomobject]@{ name = $p.ProcessName; handles = $p.HandleCount; threads = $p.Threads.Count; gdi = [Win32.GuiRes]::GetGuiResources($p.Handle, 0); user = [Win32.GuiRes]::GetGuiResources($p.Handle, 1) } }
}
$rows | ConvertTo-Json -Compress`;
  const raw = execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 });
  const rows = raw.trim() ? [].concat(JSON.parse(raw)) : [];
  const sum = (k) => rows.reduce((a, r) => a + Number(r[k] || 0), 0);
  return { processes: rows.length, handles: sum("handles"), threads: sum("threads"), gdi: sum("gdi"), user: sum("user") };
}

const delta = (a, b) => ({ handles: b.handles - a.handles, threads: b.threads - a.threads, gdi: b.gdi - a.gdi, user: b.user - a.user });

async function main() {
  if (!fs.existsSync(exeSrc)) throw new Error("Executable not found: " + exeSrc);
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "luma-res-"));
  const exe = path.join(work, "luma-overlay.exe");
  fs.copyFileSync(exeSrc, exe);
  fs.writeFileSync(path.join(work, "settings.json"), JSON.stringify({
    version: 2,
    general: { launch_at_startup: false, close_to_tray: true, start_minimized: false, ui_language: "en", first_run_done: true },
  }), "utf8");
  const port = await freePort();
  const child = spawn(exe, ["--portable"], {
    cwd: work,
    env: {
      ...process.env,
      LUMA_E2E_ALLOW_MULTI: "1",
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      WEBVIEW2_USER_DATA_FOLDER: path.join(work, "wv2"),
    },
    stdio: "ignore",
  });
  let ws;
  try {
    let page = null;
    for (let i = 0; i < 120 && !page; i++) {
      try {
        const list = await fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json());
        page = list.find((t) => t.type === "page");
      } catch (e) { /* not listening yet */ }
      if (!page) await sleep(200);
    }
    if (!page) throw new Error("WebView2 page target not found");
    ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((res, rej) => { ws.onopen = res; ws.onerror = () => rej(new Error("CDP websocket failed")); });
    let seq = 0;
    const pending = new Map();
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(JSON.stringify(m.error))) : p.resolve(m.result); }
    };
    const send = (method, params = {}) => new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
    const evaluate = async (expression) => {
      const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error("page exception: " + (r.exceptionDetails.exception?.description || r.exceptionDetails.text));
      return r.result.value;
    };
    await send("Runtime.enable");
    await sleep(6000);

    const baseline = snapshot(child.pid);
    console.log(JSON.stringify({ phase: "window_open", ...baseline }));

    const cycles = Number(process.env.LUMA_CHURN_CYCLES || 5);
    const delay = Number(process.env.LUMA_CHURN_DELAY_MS || 0);
    const churn = await evaluate(`(async () => {
      const views = ['home','general','language','overlay','drawing','hotkeys','appearance','performance','export','advanced'];
      const waitDom = async (fn, ms = 2500) => { const t0 = Date.now(); while (Date.now() - t0 < ms) { if (fn()) return true; await new Promise((r) => setTimeout(r, 50)); } return false; };
      for (let i = 0; i < ${cycles}; i++) {
        for (const v of views) {
          const btn = document.querySelector('[data-click="nav"][data-view="' + v + '"]');
          if (btn) btn.click();
          await new Promise((r) => setTimeout(r, 25));
        }
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true }));
        await waitDom(() => !!document.querySelector('.palette'));
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true }));
        await waitDom(() => !document.querySelector('.palette'));
        await new Promise((r) => setTimeout(r, ${delay}));
      }
      return true;
    })()`);
    await sleep(800);
    const afterChurn = snapshot(child.pid);
    const churnDelta = delta(baseline, afterChurn);
    console.log(JSON.stringify({ phase: `after_${cycles}_cycles`, ...afterChurn, delta: churnDelta }));
    if (churnDelta.handles > 400 || churnDelta.gdi > 5 || churnDelta.user > 5) {
      throw new Error("UI churn leaked resources: " + JSON.stringify(churnDelta));
    }

    await evaluate(`document.querySelector('#win-close').click()`);
    await sleep(2500);
    const afterClose = snapshot(child.pid);
    console.log(JSON.stringify({ phase: "closed_to_tray", ...afterClose, delta: delta(baseline, afterClose) }));
    if (afterClose.processes !== 1) throw new Error("WebView2 processes survived the window close: " + afterClose.processes);
    if (afterClose.handles > 1000 || afterClose.gdi > 40 || afterClose.user > 50) {
      throw new Error("Resources were not released after closing the window: " + JSON.stringify(afterClose));
    }
    console.log("RESOURCE CHECK OK");
  } finally {
    try { ws && ws.close(); } catch (e) { /* ignore */ }
    try { execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" }); } catch (e) { /* ignore */ }
    await sleep(300);
    try { fs.rmSync(work, { recursive: true, force: true }); } catch (e) { /* ignore */ }
  }
}
main().catch((e) => { console.error(e); process.exit(1); });
