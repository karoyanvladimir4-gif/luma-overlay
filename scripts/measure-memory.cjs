#!/usr/bin/env node
/*
 * Reproducible memory check for a portable copy (works for old/new builds).
 * Usage:
 *   node scripts/measure-memory.cjs [exe] [open|tray]
 * - open: starts normally, waits, measures, clicks the window close button
 *   (close-to-tray destroys WebView2 on fixed builds), measures again.
 * - tray: starts with --minimized (tray-only) and measures.
 * Prints RSS/private bytes for the native process and its WebView2 descendants.
 */
"use strict";
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const net = require("node:net");
const { spawn, execFileSync } = require("node:child_process");

const root = path.resolve(__dirname, "..");
const exeSrc = path.resolve(process.argv[2] || path.join(root, "target", "release", "luma-overlay.exe"));
const mode = process.argv[3] || "open";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => { const p = srv.address().port; srv.close(() => resolve(p)); });
  });
}

function snapshotProcessTree(rootPid) {
  const ps = `Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,WorkingSetSize,PrivatePageCount,CommandLine | ConvertTo-Json -Compress`;
  const raw = execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 });
  const list = JSON.parse(raw);
  const byParent = new Map();
  for (const p of list) {
    const k = p.ParentProcessId;
    if (!byParent.has(k)) byParent.set(k, []);
    byParent.get(k).push(p);
  }
  const seen = new Set();
  const queue = list.filter((p) => p.ProcessId === rootPid);
  const rows = [];
  while (queue.length) {
    const p = queue.shift();
    if (!p || seen.has(p.ProcessId)) continue;
    seen.add(p.ProcessId);
    rows.push(p);
    for (const c of byParent.get(p.ProcessId) || []) queue.push(c);
  }
  const native = rows[0] || { WorkingSetSize: 0, PrivatePageCount: 0 };
  const web = rows.filter((p) => /msedgewebview2/i.test(p.Name || ""));
  const sum = (arr, key) => arr.reduce((a, p) => a + Number(p[key] || 0), 0);
  return {
    native_rss_mb: +(Number(native.WorkingSetSize || 0) / 1048576).toFixed(1),
    native_private_mb: +(Number(native.PrivatePageCount || 0) / 1048576).toFixed(1),
    webview_processes: web.length,
    webview_rss_mb: +(sum(web, "WorkingSetSize") / 1048576).toFixed(1),
    total_rss_mb: +((Number(native.WorkingSetSize || 0) + sum(web, "WorkingSetSize")) / 1048576).toFixed(1),
    processes: process.env.LUMA_MEM_DETAIL
      ? rows.map((p) => ({
          name: p.Name,
          rss_mb: +(Number(p.WorkingSetSize || 0) / 1048576).toFixed(1),
          private_mb: +(Number(p.PrivatePageCount || 0) / 1048576).toFixed(1),
          cmd: String(p.CommandLine || "").slice(0, 160),
        }))
      : undefined,
  };
}

async function main() {
  if (!fs.existsSync(exeSrc)) throw new Error("Executable not found: " + exeSrc);
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "luma-mem-"));
  const exe = path.join(work, "luma-overlay.exe");
  fs.copyFileSync(exeSrc, exe);
  fs.writeFileSync(path.join(work, "settings.json"), JSON.stringify({
    version: 2,
    general: { launch_at_startup: false, close_to_tray: true, start_minimized: false, ui_language: "en", first_run_done: true },
  }), "utf8");
  const port = await freePort();
  const env = {
    ...process.env,
    LUMA_E2E_ALLOW_MULTI: "1",
    WEBVIEW2_USER_DATA_FOLDER: path.join(work, "wv2"),
  };
  if (mode === "open") env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = `--remote-debugging-port=${port}`;
  // Optional extra Chromium/WebView2 flags for A/B memory experiments.
  if (process.env.LUMA_WEBVIEW_EXTRA_ARGS) {
    env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = [env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS, process.env.LUMA_WEBVIEW_EXTRA_ARGS].filter(Boolean).join(" ");
  }
  const args = ["--portable"];
  if (mode === "tray") args.push("--minimized");
  const child = spawn(exe, args, { cwd: work, env, stdio: "ignore" });
  let ws;
  try {
    await sleep(mode === "open" ? 6500 : 4500);
    const first = snapshotProcessTree(child.pid);
    console.log(JSON.stringify({ mode, phase: mode === "open" ? "window_open" : "tray_only", ...first }));
    if (mode === "open") {
      // Close the window via the real UI button, then verify WebView2 exits.
      let page = null;
      for (let i = 0; i < 40 && !page; i++) {
        try {
          const list = await fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json());
          page = list.find((t) => t.type === "page");
        } catch (e) { /* wait */ }
        if (!page) await sleep(200);
      }
      if (!page) throw new Error("no CDP page");
      ws = new WebSocket(page.webSocketDebuggerUrl);
      await new Promise((res, rej) => { ws.onopen = res; ws.onerror = () => rej(new Error("ws failed")); });
      let id = 0; const pending = new Map();
      ws.onmessage = (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { pending.get(m.id)(m.result); pending.delete(m.id); } };
      const send = (method, params = {}) => new Promise((resolve) => { const i = ++id; pending.set(i, resolve); ws.send(JSON.stringify({ id: i, method, params })); });
      // Do not await the CDP reply: destroying the window tears down the target
      // before the response arrives. Fire the click and wait a bounded time.
      send("Runtime.evaluate", { expression: "document.querySelector('#win-close').click()" });
      await sleep(2500);
      try { ws.close(); } catch (e) { /* ignore */ }
      ws = null;
      const second = snapshotProcessTree(child.pid);
      console.log(JSON.stringify({ mode, phase: "closed_to_tray", ...second }));
    }
  } finally {
    try { ws && ws.close(); } catch (e) { /* ignore */ }
    try { execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" }); } catch (e) { /* ignore */ }
    await sleep(300);
    try {
      const ps = `Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like '*${path.basename(work).replace(/'/g, "''")}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }`;
      execFileSync("powershell", ["-NoProfile", "-Command", ps], { stdio: "ignore" });
    } catch (e) { /* ignore */ }
    try { fs.rmSync(work, { recursive: true, force: true }); } catch (e) { /* ignore */ }
  }
}
main().catch((e) => { console.error(e); process.exit(1); });
