#!/usr/bin/env node
/*
 * Settings-recovery E2E for the portable Windows build.
 * Launches the real app twice in isolated temp profiles:
 *   1. with a corrupt settings.json -> must boot, show the recovery banner,
 *      keep a settings.corrupt*.json backup with the original content and
 *      rewrite usable defaults;
 *   2. with an empty {} settings.json -> must boot with defaults and WITHOUT
 *      the recovery banner.
 *
 * Usage: node scripts/e2e-settings-recovery.cjs [path\to\luma-overlay.exe]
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

async function launch(seedContent, opts = {}) {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "luma-recovery-"));
  const exe = path.join(work, "luma-overlay.exe");
  fs.copyFileSync(exeSrc, exe);
  fs.writeFileSync(path.join(work, "settings.json"), seedContent, "utf8");
  if (opts.readOnly) fs.chmodSync(path.join(work, "settings.json"), 0o444);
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

  let page = null;
  for (let i = 0; i < 120 && !page; i++) {
    try {
      const list = await fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json());
      page = list.find((t) => t.type === "page");
    } catch (e) { /* not listening yet */ }
    if (!page) await sleep(200);
  }
  if (!page) throw new Error("WebView2 page target not found");

  const ws = new WebSocket(page.webSocketDebuggerUrl);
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

  const waitFor = async (expression, timeoutMs, label) => {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      try { if (await evaluate(expression)) return true; } catch (e) { /* page still booting */ }
      await sleep(120);
    }
    throw new Error("Timed out waiting for " + label);
  };

  const close = async () => {
    try { ws.close(); } catch (e) { /* ignore */ }
    try { execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" }); } catch (e) { /* ignore */ }
    await sleep(300);
    try { fs.rmSync(work, { recursive: true, force: true }); } catch (e) { /* ignore */ }
  };

  return { work, evaluate, waitFor, close };
}

const assert = (cond, msg) => { if (!cond) throw new Error("Assertion failed: " + msg); };

(async () => {
  if (!fs.existsSync(exeSrc)) throw new Error("Executable not found: " + exeSrc);

  // 1. Corrupt settings file.
  let ctx = await launch("{ this is not json !!");
  try {
    await ctx.waitFor(`document.querySelectorAll('.nav-item').length === 11`, 15000, "UI boot with corrupt settings");
    const banner = await ctx.evaluate(`(() => { const b = document.querySelector('.settings-recovery-banner'); return b ? b.innerText : ''; })()`);
    assert(/reset|corrupt|backup/i.test(banner), "recovery banner missing, got: " + JSON.stringify(banner));
    const backups = fs.readdirSync(ctx.work).filter((n) => n.startsWith("settings.corrupt"));
    assert(backups.length === 1, `expected one corrupt backup, found ${backups.length}`);
    const archived = fs.readFileSync(path.join(ctx.work, backups[0]), "utf8");
    assert(archived.includes("not json"), "the corrupt backup does not contain the original content");
    const rewritten = JSON.parse(fs.readFileSync(path.join(ctx.work, "settings.json"), "utf8"));
    assert(rewritten && typeof rewritten === "object", "settings.json was not rewritten with usable defaults");
    // The backup path can be copied straight from the banner.
    const toastsBefore = await ctx.evaluate(`document.querySelectorAll('.toast').length`);
    const copied = await ctx.evaluate(`(() => { const b = document.querySelector('.settings-recovery-banner [data-click="copy-text"]'); if (!b) return false; b.click(); return true; })()`);
    assert(copied, "recovery banner has no copy button for the backup path");
    await sleep(400);
    const toastsAfter = await ctx.evaluate(`document.querySelectorAll('.toast').length`);
    assert(toastsAfter > toastsBefore, "copying the backup path showed no toast");
    console.log("PASS corrupt settings: booted, banner shown, backup preserved, defaults rewritten, path copied");
  } finally {
    await ctx.close();
  }

  // 2. Empty but valid settings object.
  ctx = await launch("{}");
  try {
    await ctx.waitFor(`document.querySelectorAll('.nav-item').length === 11`, 15000, "UI boot with empty settings");
    const banners = await ctx.evaluate(`document.querySelectorAll('.settings-recovery-banner').length`);
    assert(banners === 0, "empty settings must not show the recovery banner");
    const backups = fs.readdirSync(ctx.work).filter((n) => n.startsWith("settings.corrupt"));
    assert(backups.length === 0, "empty settings must not create a corrupt backup");
    console.log("PASS empty settings: defaults applied without recovery banner");
  } finally {
    await ctx.close();
  }

  // 3. Corrupt AND read-only settings file: must boot, keep the original file
  // and still make a backup (the rewrite is expected to fail gracefully).
  ctx = await launch("{ read only and broken", { readOnly: true });
  try {
    await ctx.waitFor(`document.querySelectorAll('.nav-item').length === 11`, 15000, "UI boot with read-only settings");
    const banners = await ctx.evaluate(`document.querySelectorAll('.settings-recovery-banner').length`);
    assert(banners === 1, "recovery banner missing for a read-only corrupt file");
    const backups = fs.readdirSync(ctx.work).filter((n) => n.startsWith("settings.corrupt"));
    assert(backups.length === 1, "read-only corrupt file was not backed up");
    const kept = fs.readFileSync(path.join(ctx.work, "settings.json"), "utf8");
    assert(kept.includes("read only"), "read-only settings file was unexpectedly rewritten");
    console.log("PASS read-only settings: booted, original preserved, backup made");
  } finally {
    try { fs.chmodSync(path.join(ctx.work, "settings.json"), 0o666); } catch (e) { /* ignore */ }
    await ctx.close();
  }
})().catch((e) => { console.error("RECOVERY E2E FAILURE:", e.message); process.exit(1); });
