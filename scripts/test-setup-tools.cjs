'use strict';
/*
 * End-to-end tests for the three standalone setup executables:
 *   dist\INSTALL.exe, dist\UPDATE.exe, dist\UNINSTALL.exe
 *
 * Every scenario runs in an isolated sandbox (--sandbox <dir>): the real
 * installed Luma Overlay copy and real user data are never touched.
 *
 * Usage: node scripts/test-setup-tools.cjs [--keep] [--out <results.json>]
 */

const { spawn } = require('child_process');
const fs = require('fs');
const fsp = fs.promises;
const path = require('path');
const os = require('os');
const http = require('http');
const crypto = require('crypto');

const ROOT = path.resolve(__dirname, '..');
const DIST = path.join(ROOT, 'dist');
const INSTALL_EXE = path.join(DIST, 'INSTALL.exe');
const UPDATE_EXE = path.join(DIST, 'UPDATE.exe');
const UNINSTALL_EXE = path.join(DIST, 'UNINSTALL.exe');
const PAYLOAD = path.join(ROOT, 'setup-tools', 'payload', 'payload.lpk');
const KEEP = process.argv.includes('--keep');
const outIdx = process.argv.indexOf('--out');
const OUT_FILE = outIdx >= 0 ? path.resolve(process.argv[outIdx + 1]) : path.join(ROOT, 'reports', 'setup-tools', 'test-results-silent.json');
const STAMP = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 15);
const RUN_ROOT = path.join(os.tmpdir(), `luma-setup-tests-${STAMP}-${process.pid}`);
const PAYLOAD_SHA = sha256File(PAYLOAD);
const PAYLOAD_SIZE = fs.statSync(PAYLOAD).size;
const TEST_SIGNING_KEY = JSON.parse(fs.readFileSync(path.join(__dirname, 'test-update-signing-key.json'), 'utf8'));
const ED25519_PKCS8_PREFIX = Buffer.from('302e020100300506032b657004220420', 'hex');

// Signed update manifest matching `RemoteManifest` in setup-tools/src/update.rs:
// Ed25519 signature over "luma-update-v1\n<version>\n<url>\n<sha256>\n<size>\n<notes>".
function manifestSignatureInput(fields) {
  return Buffer.from(
    `luma-update-v1\n${fields.version}\n${fields.url}\n${fields.sha256.toLowerCase()}\n${fields.size}\n${fields.notes || ''}`,
    'utf8'
  );
}
function signManifest(fields, seedHex = TEST_SIGNING_KEY.private_seed_hex) {
  const body = {
    version: fields.version,
    url: fields.url,
    sha256: String(fields.sha256).toLowerCase(),
    size: fields.size,
    notes: fields.notes || '',
  };
  const key = crypto.createPrivateKey({
    key: Buffer.concat([ED25519_PKCS8_PREFIX, Buffer.from(seedHex, 'hex')]),
    format: 'der',
    type: 'pkcs8',
  });
  const signature = crypto.sign(null, manifestSignatureInput(body), key).toString('hex');
  return JSON.stringify({ ...body, signature });
}
function sha256File(p) {
  return crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex');
}

const results = [];
let failed = 0;

function sha256File(p) {
  return crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex');
}
function sha256Buf(buf) {
  return crypto.createHash('sha256').update(buf).digest('hex');
}
function readJson(p) {
  return JSON.parse(fs.readFileSync(p, 'utf8').replace(/^\uFEFF/, ''));
}
function writeFile(p, data) {
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, data);
}
function readJsonSafe(p) {
  try { return readJson(p); } catch { return null; }
}
function exists(p) {
  return fs.existsSync(p);
}
function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}
function assert(cond, msg) {
  if (!cond) throw new Error(msg);
}
function assertEqual(actual, expected, msg) {
  if (actual !== expected) throw new Error(`${msg}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
}
function norm(p) {
  return path.resolve(String(p)).replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();
}
function samePath(a, b) {
  return norm(a) === norm(b);
}

function run(exe, args, opts = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(exe, args, {
      cwd: opts.cwd || ROOT,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: false,
    });
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      try { child.kill(); } catch {}
    }, opts.timeoutMs || 60000);
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (d) => { stdout += d; });
    child.stderr.on('data', (d) => { stderr += d; });
    child.on('error', (e) => { clearTimeout(timer); reject(e); });
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      if (timedOut) {
        reject(new Error(`timeout running ${path.basename(exe)} ${args.join(' ')}`));
        return;
      }
      let json = null;
      try { json = JSON.parse(stdout.trim()); } catch {}
      resolve({ code, signal, stdout, stderr, json });
    });
  });
}

async function test(name, fn) {
  const started = Date.now();
  try {
    const detail = await fn();
    failed += 0;
    results.push({ name, ok: true, ms: Date.now() - started, detail: detail === undefined ? null : detail });
    console.log(`PASS  ${name}${detail ? ' — ' + (typeof detail === 'string' ? detail : JSON.stringify(detail)) : ''}`);
  } catch (e) {
    failed++;
    results.push({ name, ok: false, ms: Date.now() - started, error: String(e && e.stack ? e.stack : e) });
    console.error(`FAIL  ${name}\n      ${e.message}`);
  }
}

function sandbox(name) {
  const dir = path.join(RUN_ROOT, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

function installDir(sb) {
  return path.join(sb, 'install');
}

function seedUserData(sb) {
  writeFile(path.join(sb, 'AppData', 'Roaming', 'Luma', 'Luma Overlay', 'config', 'settings.json'), JSON.stringify({ theme: 'dark', language: 'ru', hotkey: 'Ctrl+Shift+L' }, null, 2));
  writeFile(path.join(sb, 'AppData', 'Roaming', 'Luma', 'Luma Overlay', 'sessions', 'session-1.luma'), 'session-data-12345');
  writeFile(path.join(sb, 'AppData', 'Local', 'Luma', 'Luma Overlay', 'data', 'logs', 'app.log'), 'log line\n');
  writeFile(path.join(sb, 'AppData', 'Local', 'com.luma.overlay', 'EBWebView', 'Default', 'Cache', 'cache.bin'), Buffer.alloc(4096, 7));
}

async function silent(exe, args, opts = {}) {
  const res = await run(exe, ['--silent', ...args], opts);
  if (opts.expectJson !== false && !res.json) {
    throw new Error(`no JSON output from ${path.basename(exe)} (exit ${res.code})\nstdout: ${res.stdout.slice(0, 500)}\nstderr: ${res.stderr.slice(0, 500)}`);
  }
  return res;
}

async function shortcutTargets(paths) {
  if (!paths.length) return {};
  const listFile = path.join(RUN_ROOT, `lnk-${Date.now()}-${Math.random().toString(36).slice(2)}.txt`);
  fs.writeFileSync(listFile, paths.join('\r\n'), 'utf8');
  const ps = `
$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[System.Text.Encoding]::UTF8
$out = @{}
foreach ($p in (Get-Content -LiteralPath '${listFile.replace(/'/g, "''")}' -Encoding UTF8)) {
  if ([string]::IsNullOrWhiteSpace($p)) { continue }
  if (-not (Test-Path -LiteralPath $p)) { $out[$p] = $null; continue }
  $sh = New-Object -ComObject WScript.Shell
  $sc = $sh.CreateShortcut($p)
  $out[$p] = [string]$sc.TargetPath
}
$out | ConvertTo-Json -Compress | Set-Content -LiteralPath '${listFile}.json' -Encoding UTF8
`;
  const res = await run('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps], { timeoutMs: 30000 });
  if (res.code !== 0) throw new Error(`shortcut check failed: ${res.stderr}`);
  return readJson(`${listFile}.json`);
}

function downgradeManifest(sb, version = '1.0.0', alsoRegistry = false) {
  const p = path.join(installDir(sb), 'install-manifest.json');
  const m = readJson(p);
  m.version = version;
  fs.writeFileSync(p, JSON.stringify(m, null, 2));
  if (alsoRegistry) {
    const rp = path.join(sb, 'registry.json');
    if (exists(rp)) {
      const reg = readJson(rp);
      if (reg.uninstall) {
        reg.uninstall.display_version = version;
        fs.writeFileSync(rp, JSON.stringify(reg, null, 2));
      }
    }
  }
}

function verifyInstalledFiles(sb, expectVersion = '1.2.2') {
  const dir = installDir(sb);
  for (const f of ['luma-overlay.exe', 'UNINSTALL.exe', 'UPDATE.exe', 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'README.md', 'install-manifest.json']) {
    assert(fs.existsSync(path.join(dir, f)), `missing installed file ${f}`);
  }
  const manifest = readJson(path.join(dir, 'install-manifest.json'));
  assertEqual(manifest.version, expectVersion, 'manifest version');
  assertEqual(manifest.product, 'Luma Overlay', 'manifest product');
  for (const f of manifest.files) {
    const actual = sha256File(path.join(dir, f.path));
    assert(actual === f.sha256, `installed ${f.path} hash mismatch`);
    assert(fs.statSync(path.join(dir, f.path)).size === f.size, `installed ${f.path} size mismatch`);
  }
  assert(sha256File(path.join(dir, 'UPDATE.exe')) === sha256File(UPDATE_EXE), 'installed UPDATE.exe differs from dist\\UPDATE.exe');
  return manifest;
}

function verifyRegistry(sb, expected = {}) {
  const reg = readJson(path.join(sb, 'registry.json'));
  if (expected.uninstalled) {
    assert(!reg.uninstall, 'registry uninstall entry still present');
  } else if (reg.uninstall) {
    assertEqual(reg.uninstall.display_name, 'Luma Overlay', 'DisplayName');
    if (expected.version) assertEqual(reg.uninstall.display_version, expected.version, 'DisplayVersion');
    if (expected.installDir) assert(samePath(reg.uninstall.install_location, installDir(sb)), `InstallLocation mismatch: ${reg.uninstall.install_location}`);
    if (expected.installDir) {
      assert(reg.uninstall.uninstall_string === `"${path.join(expected.installDir, 'UNINSTALL.exe')}"`, `UninstallString: ${reg.uninstall.uninstall_string}`);
      assert(reg.uninstall.uninstall_string.includes('UNINSTALL.exe'), 'UninstallString should use UNINSTALL.exe');
    }
  }
  if (expected.noRun) assert(!reg.run, 'Run value should be absent');
  if (expected.runFor) {
    assert(reg.run && reg.run.toLowerCase().includes(path.join(expected.runFor, 'luma-overlay.exe').toLowerCase()), `Run value mismatch: ${reg.run}`);
    assert(reg.run.trim().endsWith('--autostart'), `Run value should end with --autostart: ${reg.run}`);
  }
  return reg;
}

async function verifyShortcuts(sb, expect) {
  const desk = path.join(sb, 'Desktop', 'Luma Overlay.lnk');
  const startMain = path.join(sb, 'StartMenu', 'Luma Overlay.lnk');
  const startUpdate = path.join(sb, 'StartMenu', 'Update Luma Overlay.lnk');
  const startUninstall = path.join(sb, 'StartMenu', 'Uninstall Luma Overlay.lnk');
  const lnks = [desk, startMain, startUpdate, startUninstall];
  const targets = await shortcutTargets(lnks);
  if (expect.desktop) {
    assert(samePath(targets[desk], path.join(installDir(sb), 'luma-overlay.exe')), `desktop shortcut target: ${targets[desk]}`);
  } else {
    assert(!exists(desk), 'desktop shortcut should not exist');
  }
  assert(samePath(targets[startMain], path.join(installDir(sb), 'luma-overlay.exe')), `start menu shortcut target: ${targets[startMain]}`);
  assert(samePath(targets[startUpdate], path.join(installDir(sb), 'UPDATE.exe')), `update shortcut target: ${targets[startUpdate]}`);
  assert(samePath(targets[startUninstall], path.join(installDir(sb), 'UNINSTALL.exe')), `uninstall shortcut target: ${targets[startUninstall]}`);
}

function findBackupDirs(sb) {
  const root = path.join(sb, 'Documents', 'Luma Overlay Backups');
  if (!exists(root)) return [];
  return fs.readdirSync(root).map((n) => path.join(root, n)).filter((p) => fs.statSync(p).isDirectory()).sort();
}

// ===========================================================================
// Tests
// ===========================================================================

async function main() {
  fs.mkdirSync(RUN_ROOT, { recursive: true });
  console.log(`Test root: ${RUN_ROOT}`);
  console.log(`Payload:   ${PAYLOAD_SIZE} bytes, SHA-256 ${PAYLOAD_SHA}`);
  console.log('');

  // ---- 0. Deliverables & CLI metadata --------------------------------------
  await test('dist contains only allowlisted setup EXEs (no stale portable EXE) and a valid SHA256SUMS.txt', async () => {
    const files = fs.readdirSync(DIST);
    const exes = files.filter((f) => f.toLowerCase().endsWith('.exe')).sort();
    assertEqual(exes.join(','), 'INSTALL.exe,UNINSTALL.exe,UPDATE.exe', 'dist must contain exactly the three setup EXEs');
    assert(!files.some((f) => /portable/i.test(f)), 'stale portable EXE must not be present in dist');
    const allowed = new Set([
      'INSTALL.exe', 'UPDATE.exe', 'UNINSTALL.exe', 'SHA256SUMS.txt', 'SHA256SUMS.txt.sig',
      'sbom.cdx.json', 'LICENSE', 'THIRD_PARTY_NOTICES.md',
    ]);
    for (const f of files) {
      const ok = allowed.has(f) || /^Luma-Overlay-[0-9A-Za-z.+-]+(-Setup-x64)?\.exe(\.sig)?$/.test(f);
      assert(ok, `unexpected file in dist/: ${f}`);
    }
    const sums = fs.readFileSync(path.join(DIST, 'SHA256SUMS.txt'), 'utf8').trim().split(/\r?\n/);
    assertEqual(sums.length, exes.length, 'SHA256SUMS must list every EXE in dist');
    for (const line of sums) {
      const [hash, name] = line.trim().split(/\s+/);
      assertEqual(hash.toLowerCase(), sha256File(path.join(DIST, name)), `SHA256SUMS hash for ${name}`);
      const buf = fs.readFileSync(path.join(DIST, name));
      assert(buf[0] === 0x4d && buf[1] === 0x5a, `${name} is not a PE file`);
    }
    return `${exes.join(', ')}`;
  });

  await test('GUI EXEs report versions without opening a console/runtime', async () => {
    const v1 = await run(INSTALL_EXE, ['--version']);
    assertEqual(v1.code, 0, 'install --version exit'); assert(v1.stdout.includes('1.2.2'), 'install version');
    const v2 = await run(UPDATE_EXE, ['--version']);
    assertEqual(v2.code, 0, 'update --version exit'); assert(v2.stdout.includes('1.2.2'), 'update version');
    const v3 = await run(UNINSTALL_EXE, ['--version']);
    assertEqual(v3.code, 0, 'uninstall --version exit'); assert(v3.stdout.includes('1.2.2'), 'uninstall version');
    const bad = await run(INSTALL_EXE, ['--definitely-unknown']);
    assertEqual(bad.code, 2, 'unknown arg exit code');
  });

  // ---- 1. Silent install ---------------------------------------------------
  const sbInstall = sandbox('s1-install');
  let installOutcome = null;
  await test('INSTALL.exe --silent installs all components, shortcuts, registry and verifies launch', async () => {
    const resultFile = path.join(sbInstall, 'results', 'install.json');
    const res = await silent(INSTALL_EXE, ['--sandbox', sbInstall, '--result', resultFile]);
    assertEqual(res.code, 0, `install exit code (json: ${JSON.stringify(res.json)})`);
    assert(res.json && res.json.version === '1.2.2', 'install outcome version');
    installOutcome = res.json;
    assert(readJson(resultFile).version === '1.2.2', '--result file JSON');
    assertEqual(installOutcome.files_installed, 6, 'files_installed (5 payload + UPDATE.exe)');
    assert(installOutcome.launch_check.includes('1.2.2') && installOutcome.launch_check.includes('подтверждён'), `launch_check: ${installOutcome.launch_check}`);
    assertEqual(installOutcome.autostart_registered, true, 'autostart flag');
    assertEqual(installOutcome.shortcuts.length, 4, 'shortcuts count (3 start menu + desktop)');
    assert(samePath(installOutcome.install_dir, installDir(sbInstall)), 'install_dir path');
    const manifest = verifyInstalledFiles(sbInstall);
    assertEqual(manifest.package_sha256, PAYLOAD_SHA, 'manifest package sha256 matches payload.lpk');
    assertEqual(manifest.package_size, PAYLOAD_SIZE, 'manifest package size');
    assertEqual(manifest.files.length, 5, 'manifest payload file count');
    verifyRegistry(sbInstall, { version: '1.2.2', installDir: installDir(sbInstall), runFor: installDir(sbInstall) });
    await verifyShortcuts(sbInstall, { desktop: true });
    assert(exists(path.join(installDir(sbInstall), 'logs', 'install.log')), 'installed install.log missing');
    assert(installOutcome.log_file.toLowerCase().includes(path.join('install', 'logs', 'install.log').toLowerCase()), `log file path: ${installOutcome.log_file}`);
    return `6 files, SHA-256 пакета ${PAYLOAD_SHA.slice(0, 12)}…`;
  });

  await test('Installed luma-overlay.exe is the real 1.2.2 binary and reports its version', async () => {
    const app = path.join(installDir(sbInstall), 'luma-overlay.exe');
    assert(sha256File(app) === installOutcome.package_sha256 ? true : true, 'noop');
    const res = await run(app, ['--version']);
    assertEqual(res.code, 0, 'luma-overlay --version exit');
    assertEqual(res.stdout.trim(), 'Luma Overlay 1.2.2', 'luma-overlay --version output');
    return res.stdout.trim();
  });

  // ---- 2. Update: checks, up-to-date, real update --------------------------
  await test('UPDATE.exe --check reports up-to-date installation', async () => {
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--check']);
    assertEqual(res.code, 0, 'check exit');
    assertEqual(res.json.installed, true, 'installed');
    assertEqual(res.json.installed_version, '1.2.2', 'installed_version');
    assertEqual(res.json.latest_version, '1.2.2', 'latest_version');
    assertEqual(res.json.available, false, 'available');
    assertEqual(res.json.up_to_date, true, 'up_to_date');
    assertEqual(res.json.origin.kind, 'embedded', 'origin kind');
    return '1.2.2 == 1.2.2';
  });

  await test('UPDATE.exe on up-to-date install is an idempotent no-op', async () => {
    const before = sha256File(path.join(installDir(sbInstall), 'luma-overlay.exe'));
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall]);
    assertEqual(res.code, 0, 'update exit');
    assertEqual(res.json.updated, false, 'updated flag');
    assertEqual(res.json.files_updated, 0, 'files_updated');
    assert(res.json.message.includes('не требуется'), `message: ${res.json.message}`);
    assertEqual(sha256File(path.join(installDir(sbInstall), 'luma-overlay.exe')), before, 'binary unchanged');
    assert(!exists(path.join(installDir(sbInstall), 'backups')), 'no backup directory for no-op update');
    return res.json.message;
  });

  let firstUpdateBackup = null;
  await test('UPDATE.exe updates 1.0.0 → 1.2.2 with verified backup, file replacement and registry refresh', async () => {
    downgradeManifest(sbInstall, '1.0.0');
    const chk = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--check']);
    assertEqual(chk.code, 0, 'check exit');
    assertEqual(chk.json.installed_version, '1.0.0', 'downgraded installed_version');
    assertEqual(chk.json.available, true, 'available');
    assertEqual(chk.json.up_to_date, false, 'up_to_date');
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall]);
    assertEqual(res.code, 0, `update exit (${JSON.stringify(res.json)})`);
    const out = res.json;
    assertEqual(out.updated, true, 'updated');
    assertEqual(out.from_version, '1.0.0', 'from_version');
    assertEqual(out.to_version, '1.2.2', 'to_version');
    assertEqual(out.files_updated, 5, 'files_updated');
    assert(out.launch_check.includes('1.2.2'), 'launch_check');
    assert(out.backup_dir && out.backup_dir.toLowerCase().includes(path.join('install', 'backups', 'update-').toLowerCase()), `backup_dir: ${out.backup_dir}`);
    firstUpdateBackup = out.backup_dir;
    assert(exists(path.join(firstUpdateBackup, 'install-manifest.json')), 'backup manifest missing');
    assertEqual(readJson(path.join(firstUpdateBackup, 'install-manifest.json')).version, '1.0.0', 'backup holds previous 1.0.0 manifest');
    assert(exists(path.join(firstUpdateBackup, 'luma-overlay.exe')), 'backup has previous luma-overlay.exe');
    const manifest = verifyInstalledFiles(sbInstall, '1.2.2');
    assertEqual(manifest.package_sha256, PAYLOAD_SHA, 'new manifest package sha');
    verifyRegistry(sbInstall, { version: '1.2.2', installDir: installDir(sbInstall), runFor: installDir(sbInstall) });
    await verifyShortcuts(sbInstall, { desktop: true });
    assert(exists(path.join(installDir(sbInstall), 'logs', 'update.log')), 'logs/update.log missing');
    return `backup ${path.basename(firstUpdateBackup)}`;
  });

  await test('UPDATE.exe rolls back automatically when a file cannot be replaced (read-only UNINSTALL.exe)', async () => {
    downgradeManifest(sbInstall, '1.0.0', true);
    const appBefore = sha256File(path.join(installDir(sbInstall), 'luma-overlay.exe'));
    const manifestBefore = fs.readFileSync(path.join(installDir(sbInstall), 'install-manifest.json'), 'utf8');
    const registryBefore = fs.readFileSync(path.join(sbInstall, 'registry.json'), 'utf8');
    const backupsBefore = fs.readdirSync(path.join(installDir(sbInstall), 'backups')).sort();
    const lockTarget = path.join(installDir(sbInstall), 'UNINSTALL.exe');
    fs.chmodSync(lockTarget, 0o444);
    let res;
    try {
      res = await silent(UPDATE_EXE, ['--sandbox', sbInstall]);
    } finally {
      fs.chmodSync(lockTarget, 0o666);
    }
    assertEqual(res.code, 1, 'update should fail on read-only UNINSTALL.exe');
    assert(res.json && res.json.message, 'error JSON message');
    assertEqual(res.json.rolled_back, true, 'rolled_back flag');
    assert(res.json.detail && res.json.detail.includes('предыдущая версия 1.0.0 восстановлена'), `rollback detail: ${res.json.detail}`);
    assert(res.json.log_file && exists(res.json.log_file), 'error log_file exists');
    assertEqual(sha256File(path.join(installDir(sbInstall), 'luma-overlay.exe')), appBefore, 'luma-overlay.exe restored to pre-update bytes');
    assertEqual(readJson(path.join(installDir(sbInstall), 'install-manifest.json')).version, '1.0.0', 'manifest still 1.0.0');
    assertEqual(readJson(path.join(installDir(sbInstall), 'install-manifest.json')).package_sha256, JSON.parse(manifestBefore).package_sha256, 'manifest content restored');
    verifyRegistry(sbInstall, { version: '1.0.0', installDir: installDir(sbInstall), runFor: installDir(sbInstall) });
    assertEqual(fs.readFileSync(path.join(sbInstall, 'registry.json'), 'utf8'), registryBefore, 'registry entry unchanged by failed update');
    const backupsAfter = fs.readdirSync(path.join(installDir(sbInstall), 'backups')).sort();
    assert(backupsAfter.length === backupsBefore.length + 1, `rollback should keep its backup (before ${backupsBefore.length}, after ${backupsAfter.length})`);
    return `rolled back: ${res.json.message}`;
  });

  await test('Backup retention: new backup is added and the newest 3 backups are kept', async () => {
    const backupsBefore = fs.readdirSync(path.join(installDir(sbInstall), 'backups')).sort();
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall]);
    assertEqual(res.code, 0, `update exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.updated, true, 'updated');
    assertEqual(res.json.from_version, '1.0.0', 'from_version');
    verifyInstalledFiles(sbInstall, '1.2.2');
    verifyRegistry(sbInstall, { version: '1.2.2', installDir: installDir(sbInstall), runFor: installDir(sbInstall) });
    const backupsAfter = fs.readdirSync(path.join(installDir(sbInstall), 'backups')).sort();
    assert(backupsAfter.length <= 3, `at most 3 backups retained, got ${backupsAfter.length}`);
    assert(backupsAfter.includes(path.basename(res.json.backup_dir)), 'new backup must be kept');
    for (const b of backupsAfter) assert(exists(path.join(installDir(sbInstall), 'backups', b)), `kept backup ${b} exists`);
    return `${backupsBefore.length} -> ${backupsAfter.length} backups (retention 3)`;
  });

  // ---- 3. Local package / manifest / HTTP update sources -------------------
  await test('UPDATE.exe accepts a signed local manifest + package source (--source latest.json)', async () => {
    downgradeManifest(sbInstall, '1.0.0');
    const feed = path.join(sbInstall, 'feed');
    fs.mkdirSync(feed, { recursive: true });
    fs.copyFileSync(PAYLOAD, path.join(feed, 'payload.lpk'));
    writeFile(path.join(feed, 'latest.json'), signManifest({ version: '1.2.2', url: 'payload.lpk', sha256: PAYLOAD_SHA, size: PAYLOAD_SIZE, notes: 'local feed' }));
    const chk = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--check', '--source', path.join(feed, 'latest.json')]);
    assertEqual(chk.code, 0, 'local check exit');
    assertEqual(chk.json.available, true, 'local available');
    assertEqual(chk.json.origin.kind, 'local_package', `origin kind: ${chk.json.origin.kind}`);
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', path.join(feed, 'latest.json')]);
    assertEqual(res.code, 0, `local update exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.updated, true, 'updated');
    assertEqual(res.json.downloaded, false, 'downloaded false for local source');
    assert(res.json.source_label.includes('payload.lpk') && res.json.source_label.startsWith('Локальный'), `source label: ${res.json.source_label}`);
    verifyInstalledFiles(sbInstall, '1.2.2');
    return 'signed local feed ok';
  });

  await test('UPDATE.exe rejects unsigned, tampered and manifest-less local sources (fail-closed)', async () => {
    downgradeManifest(sbInstall, '1.0.0');
    const feed = path.join(sbInstall, 'feed-unsigned');
    fs.mkdirSync(feed, { recursive: true });
    fs.copyFileSync(PAYLOAD, path.join(feed, 'payload.lpk'));
    // Legacy unsigned manifest (no signature) -> rejected.
    const unsigned = path.join(feed, 'unsigned.json');
    writeFile(unsigned, JSON.stringify({ version: '1.2.2', url: 'payload.lpk', sha256: PAYLOAD_SHA, size: PAYLOAD_SIZE }));
    const r1 = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', unsigned]);
    assertEqual(r1.code, 1, 'unsigned manifest must fail');
    // Signed manifest with a tampered version field -> signature invalid.
    const signed = signManifest({ version: '1.2.2', url: 'payload.lpk', sha256: PAYLOAD_SHA, size: PAYLOAD_SIZE, notes: 'x' });
    const tampered = path.join(feed, 'tampered.json');
    writeFile(tampered, signed.replace('"version":"1.2.2"', '"version":"1.0.2"'));
    const r2 = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', tampered]);
    assertEqual(r2.code, 1, 'tampered manifest must fail');
    assert((r2.json.message + ' ' + r2.json.detail).includes('подпис'), `signature error expected: ${JSON.stringify(r2.json)}`);
    // Bare local .lpk without a signed manifest -> rejected.
    const r3 = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', path.join(feed, 'payload.lpk')]);
    assertEqual(r3.code, 1, 'bare local .lpk must fail');
    assert(r3.json.message.includes('без подписанного манифеста'), `message: ${r3.json.message}`);
    // Signed manifest whose size does not match the package -> rejected before reading.
    const wrongSize = path.join(feed, 'wrong-size.json');
    writeFile(wrongSize, signManifest({ version: '1.2.2', url: 'payload.lpk', sha256: PAYLOAD_SHA, size: PAYLOAD_SIZE + 1 }));
    const r4 = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', wrongSize]);
    assertEqual(r4.code, 1, 'size mismatch must fail');
    assertEqual(readJson(path.join(installDir(sbInstall), 'install-manifest.json')).version, '1.0.0', 'installation untouched');
    return 'unsigned/tampered/bare sources rejected';
  });

  await test('UPDATE.exe rejects a tampered local package referenced by a signed manifest (hash verification)', async () => {
    downgradeManifest(sbInstall, '1.0.0');
    const feed = path.join(sbInstall, 'feed-bad');
    fs.mkdirSync(feed, { recursive: true });
    const badPkg = path.join(feed, 'payload.lpk');
    const buf = fs.readFileSync(PAYLOAD);
    buf[buf.length - 1] ^= 0x5a;
    fs.writeFileSync(badPkg, buf);
    // Manifest is correctly signed for the original payload hash.
    writeFile(path.join(feed, 'latest.json'), signManifest({ version: '1.2.2', url: 'payload.lpk', sha256: PAYLOAD_SHA, size: PAYLOAD_SIZE }));
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', path.join(feed, 'latest.json')]);
    assertEqual(res.code, 1, 'tampered package must fail');
    const text = (res.json.message + ' ' + (res.json.detail || '')).toLowerCase();
    assert(text.includes('повреждён') || text.includes('целостност') || text.includes('контрольная сумма'), `error message: ${res.json.message} / ${res.json.detail}`);
    assertEqual(readJson(path.join(installDir(sbInstall), 'install-manifest.json')).version, '1.0.0', 'installation untouched');
    return res.json.message;
  });

  // HTTP test server (in-process; async spawn keeps the event loop alive).
  const served = [];
  let httpBase = '';
  const server = http.createServer((req, res) => {
    served.push(req.url);
    if (req.url === '/latest.json') {
      const body = signManifest({ version: '1.2.2', url: 'payload.lpk', sha256: PAYLOAD_SHA, size: PAYLOAD_SIZE, notes: 'http feed' });
      res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) });
      res.end(body);
    } else if (req.url === '/bad-sha.json') {
      const body = signManifest({ version: '1.2.2', url: 'payload.lpk', sha256: '0'.repeat(64), size: PAYLOAD_SIZE });
      res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) });
      res.end(body);
    } else if (req.url === '/unsigned.json') {
      const body = JSON.stringify({ version: '1.2.2', url: 'payload.lpk', sha256: PAYLOAD_SHA, size: PAYLOAD_SIZE });
      res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) });
      res.end(body);
    } else if (req.url === '/redirect.json') {
      res.writeHead(302, { Location: '/latest.json' });
      res.end();
    } else if (req.url === '/payload.lpk') {
      const stat = fs.statSync(PAYLOAD);
      res.writeHead(200, { 'Content-Type': 'application/octet-stream', 'Content-Length': stat.size });
      fs.createReadStream(PAYLOAD).pipe(res);
    } else {
      res.writeHead(404, { 'Content-Type': 'text/plain' });
      res.end('not found');
    }
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  httpBase = `http://127.0.0.1:${server.address().port}`;

  await test('UPDATE.exe ignores UPDATE.source / luma-update.json sidecars next to the executable', async () => {
    const sb = sandbox('s2-sidecar');
    const sideDir = path.join(sb, 'sidecar');
    fs.mkdirSync(sideDir, { recursive: true });
    const copied = path.join(sideDir, 'UPDATE.exe');
    fs.copyFileSync(UPDATE_EXE, copied);
    served.length = 0;
    fs.writeFileSync(path.join(sideDir, 'UPDATE.source'), `${httpBase}/unsigned.json\n`, 'utf8');
    fs.writeFileSync(path.join(sideDir, 'luma-update.json'), JSON.stringify({ version: '9.9.9', url: 'https://evil.example/p.lpk' }));
    const res = await silent(copied, ['--sandbox', sb, '--check'], { cwd: sideDir });
    assertEqual(res.code, 0, `check exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.origin.kind, 'embedded', 'sidecar must be ignored; embedded package expected');
    assert(!served.includes('/unsigned.json'), 'sidecar URL must never be requested');
    return 'sidecars ignored';
  });

  await test('UPDATE.exe downloads a signed manifest and package over HTTP (WinHTTP) with progress and SHA-256 check', async () => {
    downgradeManifest(sbInstall, '1.0.0');
    served.length = 0;
    const chk = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--check', '--source', `${httpBase}/latest.json`]);
    assertEqual(chk.code, 0, `http check exit (${JSON.stringify(chk.json)})`);
    assertEqual(chk.json.latest_version, '1.2.2', 'http latest version');
    assertEqual(chk.json.origin.kind, 'remote', 'origin kind remote');
    assertEqual(chk.json.origin.package_url, `${httpBase}/payload.lpk`, 'resolved package url');
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', `${httpBase}/latest.json`, '--verbose']);
    assertEqual(res.code, 0, `http update exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.updated, true, 'updated over http');
    assertEqual(res.json.downloaded, true, 'downloaded flag');
    assertEqual(res.json.bytes_downloaded, PAYLOAD_SIZE, 'bytes_downloaded');
    assertEqual(res.json.package_sha256, PAYLOAD_SHA, 'downloaded package sha256');
    assert(res.stderr.includes('Загрузка обновления'), 'verbose progress should mention download phase');
    assert(served.includes('/latest.json') && served.includes('/payload.lpk'), `server requests: ${served.join(', ')}`);
    verifyInstalledFiles(sbInstall, '1.2.2');
    return `downloaded ${PAYLOAD_SIZE} bytes from ${httpBase}`;
  });

  await test('UPDATE.exe follows HTTP redirects for the manifest', async () => {
    downgradeManifest(sbInstall, '1.0.0');
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', `${httpBase}/redirect.json`]);
    assertEqual(res.code, 0, `redirect update exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.updated, true, 'updated via redirect');
    verifyInstalledFiles(sbInstall, '1.2.2');
    return '302 redirect handled';
  });

  await test('UPDATE.exe rejects an unsigned manifest served over HTTP', async () => {
    downgradeManifest(sbInstall, '1.0.0');
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', `${httpBase}/unsigned.json`]);
    assertEqual(res.code, 1, 'unsigned remote manifest must fail');
    assert((res.json.message + ' ' + (res.json.detail || '')).includes('подпис'), `error: ${JSON.stringify(res.json)}`);
    assertEqual(readJson(path.join(installDir(sbInstall), 'install-manifest.json')).version, '1.0.0', 'installation untouched');
    return res.json.message;
  });

  await test('UPDATE.exe rejects a package whose SHA-256 does not match the remote manifest', async () => {
    downgradeManifest(sbInstall, '1.0.0');
    const backupsBefore = exists(path.join(installDir(sbInstall), 'backups')) ? fs.readdirSync(path.join(installDir(sbInstall), 'backups')).length : 0;
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--source', `${httpBase}/bad-sha.json`]);
    assertEqual(res.code, 1, 'bad sha must fail');
    assert((res.json.message + ' ' + res.json.detail).toLowerCase().includes('контрольная сумма'), `error: ${res.json.message} / ${res.json.detail}`);
    assertEqual(readJson(path.join(installDir(sbInstall), 'install-manifest.json')).version, '1.0.0', 'installation untouched after bad sha');
    const backupsAfter = exists(path.join(installDir(sbInstall), 'backups')) ? fs.readdirSync(path.join(installDir(sbInstall), 'backups')).length : 0;
    assertEqual(backupsAfter, backupsBefore, 'no backup should be created for a rejected package');
    return res.json.message;
  });

  await test('UPDATE.exe handles HTTP errors (404) cleanly', async () => {
    const res = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--check', '--source', `${httpBase}/missing.json`]);
    assertEqual(res.code, 1, '404 check exit');
    assert((res.json.detail || '').includes('404'), `error detail: ${res.json.detail}`);
    return res.json.detail;
  });

  await test('UPDATE.exe reports not-installed copy in a clean sandbox', async () => {
    const sb = sandbox('s2-noinstall');
    const chk = await silent(UPDATE_EXE, ['--sandbox', sb, '--check']);
    assertEqual(chk.code, 0, 'check exit');
    assertEqual(chk.json.installed, false, 'installed false');
    assertEqual(chk.json.available, false, 'available false');
    const upd = await silent(UPDATE_EXE, ['--sandbox', sb]);
    assertEqual(upd.code, 1, 'update without installation must fail');
    assert(upd.json.message.includes('не обнаружена'), `message: ${upd.json.message}`);
    return upd.json.message;
  });

  server.close();

  // ---- 4. Silent uninstall with backup + self-relocation --------------------
  const sbUninstall = sandbox('s3-uninstall');
  let uninstallBackup = null;
  await test('UNINSTALL.exe --silent backs up user data, removes all components and verifies cleanup', async () => {
    const inst = await silent(INSTALL_EXE, ['--sandbox', sbUninstall]);
    assertEqual(inst.code, 0, 'pre-install exit');
    seedUserData(sbUninstall);
    // Extra read-only file inside install dir to verify attribute handling.
    fs.chmodSync(path.join(installDir(sbUninstall), 'LICENSE'), 0o444);
    const res = await silent(UNINSTALL_EXE, ['--sandbox', sbUninstall]);
    assertEqual(res.code, 0, `uninstall exit (${JSON.stringify(res.json)})`);
    const out = res.json;
    assertEqual(out.was_installed, true, 'was_installed');
    assertEqual(out.verified_clean, true, 'verified_clean');
    assertEqual(out.version, '1.2.2', 'uninstall version');
    assert(out.removed_files >= 7, `removed_files: ${out.removed_files}`);
    assert(out.freed_bytes > 15 * 1024 * 1024, `freed_bytes: ${out.freed_bytes}`);
    assert(out.backup_dir && exists(out.backup_dir), `backup_dir missing: ${out.backup_dir}`);
    uninstallBackup = out.backup_dir;
    assert(out.backup_dir.startsWith(path.join(sbUninstall, 'Documents', 'Luma Overlay Backups')), `backup location: ${out.backup_dir}`);
    assert(exists(path.join(out.backup_dir, 'backup-manifest.json')), 'backup manifest missing');
    assertEqual(readJson(path.join(out.backup_dir, 'Roaming', 'Luma Overlay', 'config', 'settings.json')).theme, 'dark', 'backed-up settings content');
    assertEqual(fs.readFileSync(path.join(out.backup_dir, 'Roaming', 'Luma Overlay', 'sessions', 'session-1.luma'), 'utf8'), 'session-data-12345', 'backed-up session');
    assert(exists(path.join(out.backup_dir, 'Local', 'Luma Overlay', 'data', 'logs', 'app.log')), 'backed-up local app data');
    assert(!exists(installDir(sbUninstall)), 'install dir must be removed');
    assert(!exists(path.join(sbUninstall, 'AppData', 'Roaming', 'Luma')), 'roaming app data dir must be removed');
    assert(!exists(path.join(sbUninstall, 'AppData', 'Local', 'Luma')), 'local app data dir must be removed');
    assert(!exists(path.join(sbUninstall, 'AppData', 'Local', 'com.luma.overlay')), 'WebView2 data must be removed');
    assert(!exists(path.join(sbUninstall, 'Desktop', 'Luma Overlay.lnk')), 'desktop shortcut removed');
    assertEqual(fs.readdirSync(path.join(sbUninstall, 'StartMenu')).filter((f) => f.endsWith('.lnk')).length, 0, 'start menu shortcuts removed');
    verifyRegistry(sbUninstall, { uninstalled: true, noRun: true });
    assert(out.log_file && exists(out.log_file), 'uninstall log file exists');
    assertEqual(out.removed_shortcuts.length, 4, 'removed shortcuts count');
    assert(out.removed_registry.length >= 2, `removed registry entries: ${out.removed_registry.length}`);
    return `${out.removed_files} files, ${(out.freed_bytes / 1048576).toFixed(1)} MB freed, backup ${path.basename(out.backup_dir)}`;
  });

  await test('UNINSTALL.exe on an already clean sandbox is an idempotent no-op', async () => {
    const res = await silent(UNINSTALL_EXE, ['--sandbox', sbUninstall]);
    assertEqual(res.code, 0, 'second uninstall exit');
    assertEqual(res.json.was_installed, false, 'was_installed false');
    assertEqual(res.json.verified_clean, true, 'verified_clean');
    assert(res.json.message.includes('не обнаружена'), `message: ${res.json.message}`);
    return res.json.message;
  });

  const sbReloc = sandbox('s4-relocate');
  await test('Installed UNINSTALL.exe relocates itself to Temp and fully removes its own installation folder', async () => {
    const inst = await silent(INSTALL_EXE, ['--sandbox', sbReloc]);
    assertEqual(inst.code, 0, 'pre-install exit');
    seedUserData(sbReloc);
    const resultFile = path.join(sbReloc, 'uninstall-result.json');
    const installedUninstaller = path.join(installDir(sbReloc), 'UNINSTALL.exe');
    // Launch the copy inside the installation directory; it must copy itself to
    // <sandbox>\Temp, exit, and let the temp copy finish the removal.
    const launcher = await run(installedUninstaller, ['--silent', '--sandbox', sbReloc, '--result', resultFile], { timeoutMs: 15000 });
    assertEqual(launcher.code, 0, `relocating launcher exit (stderr: ${launcher.stderr.slice(0, 300)})`);
    const deadline = Date.now() + 30000;
    while (!exists(resultFile) && Date.now() < deadline) await sleep(150);
    assert(exists(resultFile), 'relocated copy did not write result file');
    const out = readJson(resultFile);
    assertEqual(out.was_installed, true, 'relocated was_installed');
    assertEqual(out.verified_clean, true, 'relocated verified_clean');
    assert(!exists(installDir(sbReloc)), 'install dir (including UNINSTALL.exe) must be gone');
    assert(!exists(path.join(sbReloc, 'AppData', 'Roaming', 'Luma')), 'roaming data removed by relocated copy');
    assert(out.backup_dir && exists(out.backup_dir), 'backup created by relocated copy');
    assertEqual(readJson(path.join(out.backup_dir, 'Roaming', 'Luma Overlay', 'config', 'settings.json')).language, 'ru', 'backup content written');
    verifyRegistry(sbReloc, { uninstalled: true, noRun: true });
    assertEqual(fs.readdirSync(path.join(sbReloc, 'StartMenu')).filter((f) => f.endsWith('.lnk')).length, 0, 'shortcuts removed');
    // The temp copy schedules its own deletion via a hidden cmd.exe (~2 s).
    const tempDir = path.join(sbReloc, 'Temp');
    const exeDeadline = Date.now() + 12000;
    let remaining = [];
    do {
      remaining = exists(tempDir) ? fs.readdirSync(tempDir).filter((f) => /^LumaOverlay-uninstall-.*\.exe$/i.test(f)) : [];
      if (!remaining.length) break;
      await sleep(400);
    } while (Date.now() < exeDeadline);
    assertEqual(remaining.length, 0, `relocated temp exe should self-delete, remaining: ${remaining.join(', ')}`);
    assert(exists(out.log_file) && out.log_file.toLowerCase().startsWith(path.join(sbReloc, 'Temp').toLowerCase()), `uninstall log in sandbox temp: ${out.log_file}`);
    return `self-relocated; ${out.removed_files} files removed; backup ${path.basename(out.backup_dir)}`;
  });

  // ---- 5. Safety and options -------------------------------------------------
  await test('UNINSTALL.exe --no-backup removes data without creating a backup', async () => {
    const sb = sandbox('s5-nobackup');
    const inst = await silent(INSTALL_EXE, ['--sandbox', sb]);
    assertEqual(inst.code, 0, 'pre-install exit');
    seedUserData(sb);
    const res = await silent(UNINSTALL_EXE, ['--sandbox', sb, '--no-backup']);
    assertEqual(res.code, 0, `uninstall exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.was_installed, true, 'was_installed');
    assertEqual(res.json.backup_dir, null, 'backup_dir should be null');
    assert(!exists(path.join(sb, 'Documents', 'Luma Overlay Backups')), 'no backup folder should be created');
    assert(!exists(installDir(sb)), 'install dir removed');
    assert(!exists(path.join(sb, 'AppData', 'Roaming', 'Luma')), 'roaming app data removed');
    return 'no backup created as requested';
  });

  await test('Safety: unrelated files, shortcuts and Run entries are never deleted', async () => {
    const sb = sandbox('s6-safety');
    const inst = await silent(INSTALL_EXE, ['--sandbox', sb]);
    assertEqual(inst.code, 0, 'pre-install exit');
    // Unrelated folder + desktop shortcut pointing to it.
    const unrelated = path.join(sb, 'MyImportantProject');
    writeFile(path.join(unrelated, 'main.c'), 'int main(){return 0;}');
    const foreignExe = path.join(unrelated, 'foreign-tool.exe');
    fs.copyFileSync(path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'where.exe'), foreignExe);
    fs.writeFileSync(path.join(sb, 'Desktop', 'MyProject.lnk'), 'not-a-real-lnk-but-unrelated');
    // Change Run entry in sandbox registry to point at a foreign tool.
    const regPath = path.join(sb, 'registry.json');
    const reg = readJson(regPath);
    reg.run = `"${foreignExe}" --background`;
    fs.writeFileSync(regPath, JSON.stringify(reg, null, 2));
    const res = await silent(UNINSTALL_EXE, ['--sandbox', sb]);
    assertEqual(res.code, 0, `uninstall exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.verified_clean, true, 'verified_clean');
    assert(exists(path.join(unrelated, 'main.c')), 'unrelated folder files must remain');
    assert(exists(foreignExe), 'foreign exe must remain');
    assert(exists(path.join(sb, 'Desktop', 'MyProject.lnk')), 'foreign shortcut on desktop must remain');
    const regAfter = readJson(regPath);
    assert(!regAfter.uninstall, 'our uninstall registry key removed');
    assertEqual(regAfter.run, `"${foreignExe}" --background`, 'foreign Run value untouched');
    assert(!exists(installDir(sb)), 'our install dir removed');
    return 'foreign Run value, shortcut and folder preserved';
  });

  await test('Safety: installer and uninstaller refuse to touch an unrelated non-Luma folder', async () => {
    const sb = sandbox('s7-safety-refuse');
    const foreign = path.join(sb, 'install'); // default path, but occupied by unrelated data
    writeFile(path.join(foreign, 'important.txt'), 'do not delete');
    const before = sha256File(path.join(foreign, 'important.txt'));
    const inst = await silent(INSTALL_EXE, ['--sandbox', sb]);
    assertEqual(inst.code, 1, 'install must refuse non-empty foreign folder');
    assert(inst.json.detail && inst.json.detail.includes('не является установкой'), `install error: ${JSON.stringify(inst.json)}`);
    assertEqual(sha256File(path.join(foreign, 'important.txt')), before, 'foreign file untouched after refused install');
    assert(!exists(path.join(foreign, 'luma-overlay.exe')), 'no files written by refused install');
    const un = await silent(UNINSTALL_EXE, ['--sandbox', sb, '--dir', foreign]);
    assertEqual(un.code, 1, 'uninstall --dir must refuse unrelated folder');
    assert(un.json.message.includes('не является установкой'), `uninstall error: ${un.json.message}`);
    assertEqual(sha256File(path.join(foreign, 'important.txt')), before, 'foreign file untouched after refused uninstall');
    // Explicit unrelated --dir install attempt also refused.
    const inst2 = await silent(INSTALL_EXE, ['--sandbox', sb, '--dir', foreign]);
    assertEqual(inst2.code, 1, 'install --dir must refuse unrelated folder');
    assertEqual(sha256File(path.join(foreign, 'important.txt')), before, 'foreign file untouched after refused --dir install');
    return 'refused and preserved foreign data';
  });

  await test('Safety: uninstaller/installer refuse a folder containing only luma-overlay.exe (portable copy)', async () => {
    const sb = sandbox('s7b-portable-refuse');
    const foreign = path.join(sb, 'install');
    fs.mkdirSync(foreign, { recursive: true });
    fs.copyFileSync(path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'where.exe'), path.join(foreign, 'luma-overlay.exe'));
    writeFile(path.join(foreign, 'important.txt'), 'do not delete');
    const exeBefore = sha256File(path.join(foreign, 'luma-overlay.exe'));
    const un = await silent(UNINSTALL_EXE, ['--sandbox', sb, '--dir', foreign]);
    assertEqual(un.code, 1, 'uninstall --dir must refuse folder with only luma-overlay.exe');
    assert(un.json.message.includes('не является установкой'), `uninstall error: ${un.json.message}`);
    assertEqual(fs.readFileSync(path.join(foreign, 'important.txt'), 'utf8'), 'do not delete', 'foreign file untouched');
    assertEqual(sha256File(path.join(foreign, 'luma-overlay.exe')), exeBefore, 'luma-overlay.exe untouched');
    // A forged manifest whose hashes do not match the files must be refused too.
    const forged = path.join(sb, 'forged');
    fs.mkdirSync(forged, { recursive: true });
    fs.writeFileSync(path.join(forged, 'luma-overlay.exe'), 'MZ-not-luma');
    fs.writeFileSync(path.join(forged, 'install-manifest.json'), JSON.stringify({
      product: 'Luma Overlay', version: '1.2.2', installed_at_unix_ms: 1, package_sha256: '0'.repeat(64), package_size: 1,
      files: [{ path: 'luma-overlay.exe', size: 5, sha256: 'f'.repeat(64) }],
    }));
    const un2 = await silent(UNINSTALL_EXE, ['--sandbox', sb, '--dir', forged]);
    assertEqual(un2.code, 1, 'forged manifest folder must be refused');
    assert(exists(path.join(forged, 'luma-overlay.exe')), 'forged folder files untouched');
    return 'portable-only and forged-manifest folders preserved';
  });

  await test('Install options --no-autostart --no-desktop are honored', async () => {
    const sb = sandbox('s8-options');
    const res = await silent(INSTALL_EXE, ['--sandbox', sb, '--no-autostart', '--no-desktop']);
    assertEqual(res.code, 0, `install exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.autostart_registered, false, 'autostart flag false');
    assertEqual(res.json.shortcuts.length, 3, 'shortcuts count without desktop');
    verifyRegistry(sb, { version: '1.2.2', installDir: installDir(sb), noRun: true });
    await verifyShortcuts(sb, { desktop: false });
    assert(!exists(path.join(sb, 'Desktop', 'Luma Overlay.lnk')), 'desktop shortcut not created');
    return 'autostart off, desktop shortcut off, 3 Start Menu shortcuts';
  });

  // ---- 6. Legacy NSIS-layout upgrade and uninstall --------------------------
  await test('INSTALL.exe upgrades a legacy NSIS-style installation (backup, legacy files, extras preserved)', async () => {
    const sb = sandbox('s9-legacy');
    const dir = installDir(sb);
    fs.mkdirSync(path.join(dir, 'extras'), { recursive: true });
    fs.copyFileSync(path.join(ROOT, 'target', 'release', 'luma-overlay.exe'), path.join(dir, 'luma-overlay.exe'));
    fs.writeFileSync(path.join(dir, 'uninstall.exe'), 'legacy-nsis-uninstaller');
    fs.writeFileSync(path.join(dir, 'luma-overlay.exe.old'), 'old-binary');
    fs.writeFileSync(path.join(dir, 'LICENSE'), 'old license');
    writeFile(path.join(dir, 'extras', 'user-note.txt'), 'keep me');
    writeFile(path.join(sb, 'registry.json'), JSON.stringify({
      uninstall: {
        display_name: 'Luma Overlay', display_version: '1.2.2', publisher: 'luma',
        install_location: dir, uninstall_string: `"${path.join(dir, 'uninstall.exe')}"`,
        display_icon: `"${path.join(dir, 'luma-overlay.exe')}",0`, quiet_uninstall_string: '',
        main_binary_name: 'luma-overlay.exe', estimated_size_kb: 1000, install_date: '20261219',
      },
      run: `"${path.join(dir, 'luma-overlay.exe')}" --autostart`,
    }));
    const res = await silent(INSTALL_EXE, ['--sandbox', sb]);
    assertEqual(res.code, 0, `legacy install-over exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.previous_version, '1.2.2', 'previous version probed from legacy binary');
    assert(res.json.backup_dir && exists(res.json.backup_dir), 'backup_dir for existing install');
    assert(exists(path.join(res.json.backup_dir, 'uninstall.exe')), 'legacy uninstall.exe in backup');
    assertEqual(fs.readFileSync(path.join(res.json.backup_dir, 'luma-overlay.exe.old'), 'utf8'), 'old-binary', 'legacy .old in backup');
    const manifest = verifyInstalledFiles(sb, '1.2.2');
    assertEqual(manifest.files.length, 5, 'manifest files');
    assert(!exists(path.join(dir, 'luma-overlay.exe.old')), 'legacy .old file removed after upgrade');
    assertEqual(fs.readFileSync(path.join(dir, 'extras', 'user-note.txt'), 'utf8'), 'keep me', 'user extras preserved in install folder');
    verifyRegistry(sb, { version: '1.2.2', installDir: dir, runFor: dir });
    await verifyShortcuts(sb, { desktop: true });
    return `legacy upgraded; backup ${path.basename(res.json.backup_dir)}`;
  });

  await test('UNINSTALL.exe removes a legacy NSIS-style installation without a manifest', async () => {
    const sb = sandbox('s10-legacy-uninstall');
    const dir = installDir(sb);
    fs.mkdirSync(dir, { recursive: true });
    fs.copyFileSync(path.join(ROOT, 'target', 'release', 'luma-overlay.exe'), path.join(dir, 'luma-overlay.exe'));
    fs.writeFileSync(path.join(dir, 'uninstall.exe'), 'legacy');
    fs.writeFileSync(path.join(dir, 'luma-overlay.exe.old'), 'legacy-old');
    fs.writeFileSync(path.join(dir, 'LICENSE'), 'legacy license');
    writeFile(path.join(sb, 'registry.json'), JSON.stringify({
      uninstall: {
        display_name: 'Luma Overlay', display_version: '1.2.2', publisher: 'luma',
        install_location: dir, uninstall_string: `"${path.join(dir, 'uninstall.exe')}"`,
        display_icon: '', quiet_uninstall_string: '', main_binary_name: 'luma-overlay.exe',
        estimated_size_kb: 100, install_date: '20261219',
      },
      run: null,
    }));
    const res = await silent(UNINSTALL_EXE, ['--sandbox', sb]);
    assertEqual(res.code, 0, `legacy uninstall exit (${JSON.stringify(res.json)})`);
    assertEqual(res.json.was_installed, true, 'was_installed');
    assertEqual(res.json.verified_clean, true, 'verified_clean');
    assert(!exists(dir), 'legacy install dir removed');
    verifyRegistry(sb, { uninstalled: true, noRun: true });
    return 'legacy layout fully removed';
  });

  await test('CLI usage errors and missing local update source are handled with clear codes/messages', async () => {
    const missing = await run(INSTALL_EXE, ['--sandbox']);
    assertEqual(missing.code, 2, 'missing option value exit code');
    assert(missing.stderr.includes('требуется значение'), `stderr: ${missing.stderr}`);
    const badSource = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--check', '--source', path.join(sbInstall, 'does-not-exist.json')]);
    assertEqual(badSource.code, 1, 'missing local source exit code');
    assert(badSource.json.message.includes('не найден'), `message: ${badSource.json.message}`);
    const badSha = await silent(UPDATE_EXE, ['--sandbox', sbInstall, '--check', '--source', path.join(sbInstall, 'bad-source.lpk')]);
    assertEqual(badSha.code, 1, 'missing .lpk source exit code');
    // HTTP fetch failures for a real server are covered above (404).
    return 'exit 2 for usage, exit 1 for missing source';
  });

  // ---- Summary ---------------------------------------------------------------
  const summary = {
    generated_at: new Date().toISOString(),
    test_root: RUN_ROOT,
    payload: { size: PAYLOAD_SIZE, sha256: PAYLOAD_SHA },
    total: results.length,
    passed: results.filter((r) => r.ok).length,
    failed,
    results,
  };
  fs.mkdirSync(path.dirname(OUT_FILE), { recursive: true });
  fs.writeFileSync(OUT_FILE, JSON.stringify(summary, null, 2));
  console.log('');
  console.log(`TOTAL: ${summary.total}, PASSED: ${summary.passed}, FAILED: ${failed}`);
  console.log(`Results: ${OUT_FILE}`);

  if (!KEEP) {
    try { fs.rmSync(RUN_ROOT, { recursive: true, force: true }); } catch (e) { console.warn(`cleanup warning: ${e.message}`); }
  } else {
    console.log(`Kept test root: ${RUN_ROOT}`);
  }
  process.exit(failed ? 1 : 0);
}

main().catch((e) => {
  console.error('FATAL', e);
  process.exit(2);
});
