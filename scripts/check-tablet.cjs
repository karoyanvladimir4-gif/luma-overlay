#!/usr/bin/env node
// Standalone graphics-tablet checker.
//
// Run:  node scripts/check-tablet.cjs
//
// Part 1 (software): runs the dedicated Rust integration tests in
//   src-tauri/tests/tablet.rs — pressure per point, pressure curve, tilt,
//   every freehand tool, variable-width ribbon rendering, tablet settings
//   round-trip and the Windows Ink (WM_POINTER) wiring in the runtime.
// Part 2 (hardware): looks for pen / digitizer devices and drivers in the
//   current Windows session (Get-PnpDevice / Win32_PnPEntity, Wintab32.dll)
//   and reports the tablet switches currently stored in settings.json.
//   If no tablet is connected the script still passes the software checks and
//   tells you what to check on the hardware/driver side.
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');

const root = path.join(__dirname, '..');
const manifest = path.join(root, 'src-tauri', 'Cargo.toml');

console.log('== Luma Overlay: graphics tablet check ==\n');

// ---------------------------------------------------------------------------
// 1. Software checks (dedicated Rust test file)
// ---------------------------------------------------------------------------
console.log('[1/2] Software: running src-tauri/tests/tablet.rs ...');
const cargo = spawnSync(
  'cargo',
  ['test', '--manifest-path', manifest, '--test', 'tablet', '--offline'],
  { cwd: root, stdio: 'inherit', env: process.env }
);
if (cargo.error) {
  console.error('Could not start cargo:', cargo.error.message);
  process.exit(1);
}
const softwareOk = cargo.status === 0;

// ---------------------------------------------------------------------------
// 2. Hardware / driver probe (Windows PowerShell, read-only)
// ---------------------------------------------------------------------------
console.log('\n[2/2] Hardware: probing Windows for pen / tablet devices ...');
const ps = `
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ErrorActionPreference = 'SilentlyContinue'
$found = @()
try {
  $devices = Get-PnpDevice -PresentOnly -ErrorAction Stop
  $found = @($devices | Where-Object {
    $n = [string]$_.FriendlyName
    ($n -match '(?i)pen|pencil|digitizer|stylus|tablet|wacom|huion|xp[- ]?pen|gaomon|veikk') -and
    ($n -notmatch '(?i)pen ?drive|pendrive|open|pending')
  } | ForEach-Object { [pscustomobject]@{ Name = [string]$_.FriendlyName; Status = [string]$_.Status; Class = [string]$_.Class; Id = [string]$_.InstanceId } })
} catch {
  try {
    $found = @(Get-CimInstance Win32_PnPEntity -ErrorAction Stop | Where-Object {
      $n = [string]$_.Name
      ($n -match '(?i)pen|pencil|digitizer|stylus|tablet|wacom|huion|xp[- ]?pen|gaomon|veikk') -and
      ($n -notmatch '(?i)pen ?drive|pendrive|open|pending')
    } | ForEach-Object { [pscustomobject]@{ Name = [string]$_.Name; Status = [string]$_.Status; Class = [string]$_.PNPClass; Id = [string]$_.DeviceID } })
  } catch { $found = @() }
}
$wintab = Test-Path (Join-Path $env:WINDIR 'System32\\Wintab32.dll')
$ink = (Get-Service -Name 'TabletInputService' -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Status)
[pscustomobject]@{ Devices = $found; Wintab32 = [bool]$wintab; TabletInputService = [string]$ink } | ConvertTo-Json -Depth 4 -Compress
`;
const probe = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps], {
  cwd: root,
  encoding: 'utf8',
  env: process.env,
  timeout: 30000,
});
let info = null;
try {
  const raw = (probe.stdout || '').trim();
  if (raw) info = JSON.parse(raw.replace(/^\uFEFF/, ''));
} catch (_) {
  info = null;
}
if (info) {
  const devices = Array.isArray(info.Devices) ? info.Devices : info.Devices ? [info.Devices] : [];
  if (devices.length === 0) {
    console.log('  Устройства пера/планшета не найдены (Get-PnpDevice / Win32_PnPEntity).');
    console.log('  Если планшет подключён: проверьте драйвер и включите «Windows Ink» в настройках драйвера');
    console.log('  (Luma принимает перо через Windows Ink / WM_POINTER). Для WinTab-only драйверов включите Windows Ink.');
  } else {
    console.log(`  Найдено устройств пера/планшета: ${devices.length}`);
    for (const d of devices) {
      console.log(`   - ${d.Name || '?'} [${d.Status || '?'}] (${d.Class || '?'})`);
    }
  }
  console.log(`  Wintab32.dll: ${info.Wintab32 ? 'есть' : 'нет'} · TabletInputService (Windows Ink): ${info.TabletInputService || 'неизвестно'}`);
} else {
  console.log('  Не удалось опросить устройства Windows (пропускаю аппаратную часть).');
}

// Tablet-related values in the user's settings.json (informational).
const candidates = [
  path.join(process.env.APPDATA || '', 'Luma', 'Luma Overlay', 'config', 'settings.json'),
  path.join(process.env.LOCALAPPDATA || '', 'Luma Overlay', 'settings.json'),
  path.join(__dirname, '..', 'settings.json'),
];
for (const file of candidates) {
  try {
    if (!fs.existsSync(file)) continue;
    const s = JSON.parse(fs.readFileSync(file, 'utf8'));
    const d = (s && s.drawing) || {};
    console.log(`  Настройки (${file}):`);
    console.log(
      `    pen_pressure_enabled=${d.pen_pressure_enabled} pen_pressure_curve=${d.pen_pressure_curve} ` +
        `pen_eraser_tip=${d.pen_eraser_tip} pen_barrel_pan=${d.pen_barrel_pan} ` +
        `pen_tilt_enabled=${d.pen_tilt_enabled} pen_palm_rejection=${d.pen_palm_rejection}`
    );
    break;
  } catch (_) {
    /* ignore unreadable settings */
  }
}

console.log('\n== Summary ==');
console.log(`Software tablet support (pressure, tilt, eraser tip, barrel pan, palm rejection, ribbon): ${softwareOk ? 'PASS' : 'FAIL'}`);
if (softwareOk) {
  console.log('RESULT: PASS - the graphics tablet code works (see hardware notes above for your specific device).');
} else {
  console.log('RESULT: FAIL - the graphics tablet checks failed (see cargo output above).');
}
process.exit(softwareOk ? 0 : 1);
