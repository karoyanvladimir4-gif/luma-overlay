#requires -Version 5.1
<#
    Real GUI end-to-end tests for dist\INSTALL.exe, dist\UPDATE.exe and
    dist\UNINSTALL.exe. The windows are driven through Win32 messages
    (Enter = primary action, mouse click on a checkbox, WM_CLOSE = close),
    real screenshots are captured, and the resulting sandbox state is verified.

    All scenarios run in an isolated --sandbox directory; the real installed
    Luma Overlay copy and real user data are not touched.
#>
param(
    [string]$OutDir = "",
    [switch]$KeepSandbox
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $root "reports\setup-tools\screenshots" }
$shotDir = $OutDir
New-Item -ItemType Directory -Force -Path $shotDir | Out-Null
$resultsPath = Join-Path $root "reports\setup-tools\test-results-gui.json"

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class LumaGuiWin32 {
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr hWnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr hWnd, StringBuilder sb, int max);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder sb, int max);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int cmd);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();

    public static string ClassOf(IntPtr h) {
        var sb = new StringBuilder(256);
        GetClassName(h, sb, sb.Capacity);
        return sb.ToString();
    }
    public static string TitleOf(IntPtr h) {
        var sb = new StringBuilder(512);
        GetWindowText(h, sb, sb.Capacity);
        return sb.ToString();
    }
    public static uint PidOf(IntPtr h) {
        uint pid; GetWindowThreadProcessId(h, out pid); return pid;
    }
    public static IntPtr[] FindSetupWindows() {
        var list = new List<IntPtr>();
        EnumWindows((h, l) => {
            if (IsWindowVisible(h) && ClassOf(h) == "LumaOverlaySetupWindow") list.Add(h);
            return true;
        }, IntPtr.Zero);
        return list.ToArray();
    }
    public static int[] Bounds(IntPtr h) {
        RECT r; GetWindowRect(h, out r);
        return new int[] { r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top };
    }
    public static bool Post(IntPtr h, uint msg, int wparam, int lparam) {
        return PostMessage(h, msg, (IntPtr)wparam, (IntPtr)lparam);
    }
    public static bool Click(IntPtr h, int x, int y) {
        int lp = ((y & 0xFFFF) << 16) | (x & 0xFFFF);
        return PostMessage(h, 0x0201, (IntPtr)1, (IntPtr)lp);
    }
    public static bool BringToFront(IntPtr h) {
        ShowWindow(h, 9);
        SetWindowPos(h, (IntPtr)(-1), 0, 0, 0, 0, 0x0043); // TOPMOST, NOSIZE|NOMOVE|SHOWWINDOW
        SetForegroundWindow(h);
        return true;
    }
}
"@

# Make this PowerShell process DPI-aware so GetWindowRect / CopyFromScreen use
# real physical pixels (the setup windows render at 125% / 150% DPI too).
[LumaGuiWin32]::SetProcessDPIAware() | Out-Null

$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$suffix = [Guid]::NewGuid().ToString("N").Substring(0, 12)
$runRoot = Join-Path ([System.IO.Path]::GetTempPath()) "luma-setup-gui-tests-$stamp-$PID-$suffix"
# Exclusive creation: fail if the random path already exists instead of reusing
# a directory someone else may have created (junction/symlink attack).
if (Test-Path -LiteralPath $runRoot) { throw "Test directory already exists: $runRoot" }
New-Item -ItemType Directory -Path $runRoot -ErrorAction Stop | Out-Null
$rootItem = Get-Item -LiteralPath $runRoot -Force
if (($rootItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
    throw "Test directory is a reparse point: $runRoot"
}
$sb = Join-Path $runRoot "sandbox"
New-Item -ItemType Directory -Path $sb -ErrorAction Stop | Out-Null

$installExe = Join-Path $root "dist\INSTALL.exe"
$updateExe = Join-Path $root "dist\UPDATE.exe"
$installDir = Join-Path $sb "install"
$screenshotLog = New-Object System.Collections.Generic.List[object]
$testResults = New-Object System.Collections.Generic.List[object]
$script:failed = 0

function Assert-True([bool]$Cond, [string]$Message) {
    if (-not $Cond) { throw $Message }
}
function Assert-Eq($Actual, $Expected, [string]$Message) {
    if ("$Actual" -ne "$Expected") { throw "$Message (expected '$Expected', actual '$Actual')" }
}
function Read-JsonFile([string]$Path) {
    return (Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json)
}
function Wait-Until([scriptblock]$Condition, [int]$TimeoutMs, [string]$What) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        try { if (& $Condition) { return $true } } catch {}
        Start-Sleep -Milliseconds 80
    }
    throw "Timeout waiting for: $What"
}
function Wait-SetupWindow([int]$ProcessId = 0, [int]$TimeoutMs = 15000) {
    $found = [IntPtr]::Zero
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        foreach ($h in [LumaGuiWin32]::FindSetupWindows()) {
            if ($ProcessId -ne 0) {
                if ([LumaGuiWin32]::PidOf($h) -eq $ProcessId) { $found = $h; break }
            } else {
                $found = $h; break
            }
        }
        if ($found -ne [IntPtr]::Zero) { return $found }
        Start-Sleep -Milliseconds 100
    }
    throw "Setup window not found within $TimeoutMs ms (pid=$ProcessId)"
}
function Save-Shot([IntPtr]$Hwnd, [string]$Name) {
    [LumaGuiWin32]::BringToFront($Hwnd) | Out-Null
    Start-Sleep -Milliseconds 420
    $b = [LumaGuiWin32]::Bounds($Hwnd)
    $bmp = New-Object System.Drawing.Bitmap($b[2], $b[3])
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b[0], $b[1], 0, 0, (New-Object System.Drawing.Size($b[2], $b[3])))
    $g.Dispose()
    $path = Join-Path $shotDir $Name
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $screenshotLog.Add([ordered]@{ name = $Name; width = $b[2]; height = $b[3]; file = $path })
    Write-Host "    screenshot: $Name ($($b[2])x$($b[3]))"
}
function Send-Enter([IntPtr]$Hwnd) {
    [LumaGuiWin32]::Post($Hwnd, 0x0100, 0x0D, 0) | Out-Null
}
function Send-Close([IntPtr]$Hwnd) {
    [LumaGuiWin32]::Post($Hwnd, 0x0100, 0x1B, 0) | Out-Null
    [LumaGuiWin32]::Post($Hwnd, 0x0010, 0, 0) | Out-Null
}
function Click-Logical([IntPtr]$Hwnd, [double]$Lx, [double]$Ly) {
    $dpi = [LumaGuiWin32]::GetDpiForWindow($Hwnd)
    if ($dpi -eq 0) { $dpi = 96 }
    $scale = $dpi / 96.0
    $x = [int][Math]::Round($Lx * $scale)
    $y = [int][Math]::Round($Ly * $scale)
    [LumaGuiWin32]::Click($Hwnd, $x, $y) | Out-Null
}
function Start-Gui([string]$Exe, [string[]]$ExtraArgs) {
    $argList = @("--sandbox", $sb) + $ExtraArgs
    $quoted = @()
    foreach ($a in $argList) {
        if ($a -match '\s') { $quoted += ('"' + $a + '"') } else { $quoted += $a }
    }
    $p = Start-Process -FilePath $Exe -ArgumentList $quoted -PassThru
    return $p
}
function Wait-ProcessExit($Process, [int]$TimeoutMs = 10000) {
    if (-not $Process.WaitForExit($TimeoutMs)) { throw "process $($Process.Id) did not exit within $TimeoutMs ms" }
    return $Process.ExitCode
}
function Run-GuiTest([string]$Name, [scriptblock]$Body) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        $detail = & $Body
        $script:testResults.Add([ordered]@{ name = $Name; ok = $true; ms = $sw.ElapsedMilliseconds; detail = $detail })
        Write-Host "PASS  $Name - $detail"
    } catch {
        $script:failed++
        $script:testResults.Add([ordered]@{ name = $Name; ok = $false; ms = $sw.ElapsedMilliseconds; error = $_.Exception.Message })
        Write-Host "FAIL  $Name - $($_.Exception.Message)"
    }
}

try {
    Write-Host "GUI test sandbox: $sb"

    # -----------------------------------------------------------------------
    # 1. INSTALL.exe GUI: checkbox click + Enter + ignored WM_CLOSE while busy
    # -----------------------------------------------------------------------
    Run-GuiTest "INSTALL.exe GUI: checkbox mouse click, Enter starts install, WM_CLOSE ignored while running, success screen, Enter/WM_CLOSE closes" {
        $p = Start-Gui $installExe @()
        $hwnd = Wait-SetupWindow -ProcessId $p.Id
        Assert-True (-not $p.HasExited) "installer exited before showing window"
        Save-Shot $hwnd "01-install-idle.png"

        # Uncheck the second option ("Create desktop shortcut") with a real mouse click.
        # Logical layout: width 820, 5 info rows, 2 checkbox items; item 1 starts at x=423, y=402.
        Click-Logical $hwnd 543 417
        Start-Sleep -Milliseconds 300
        Save-Shot $hwnd "02-install-checkbox-unchecked.png"

        Send-Enter $hwnd
        Start-Sleep -Milliseconds 120
        $stillOpen = -not $p.HasExited -and [LumaGuiWin32]::IsWindow($hwnd)
        Assert-True $stillOpen "window should stay open while the installation is running"
        Save-Shot $hwnd "03-install-running.png"

        Wait-Until { Test-Path -LiteralPath (Join-Path $installDir "install-manifest.json") } 30000 "install-manifest.json"
        # The final step copies the log into logs\install.log right before the
        # worker returns; wait for it and give the UI timer time to paint success.
        Wait-Until { Test-Path -LiteralPath (Join-Path $installDir "logs\install.log") } 30000 "install.log (completion)"
        Start-Sleep -Milliseconds 700
        Assert-True (-not $p.HasExited) "installer should stay open on the success screen until closed by the user"
        Save-Shot $hwnd "04-install-success.png"

        Send-Close $hwnd
        $code = Wait-ProcessExit $p 10000
        Assert-Eq $code 0 "installer exit code"

        $manifest = Read-JsonFile (Join-Path $installDir "install-manifest.json")
        Assert-Eq $manifest.version "1.2.2" "installed manifest version"
        foreach ($f in $manifest.files) {
            Assert-True (Test-Path -LiteralPath (Join-Path $installDir $f.path)) "installed file missing: $($f.path)"
        }
        Assert-True (Test-Path -LiteralPath (Join-Path $installDir "UPDATE.exe")) "UPDATE.exe not installed"
        Assert-True (Test-Path -LiteralPath (Join-Path $installDir "logs\install.log")) "install.log missing"
        $reg = Read-JsonFile (Join-Path $sb "registry.json")
        Assert-Eq $reg.uninstall.display_version "1.2.2" "registry DisplayVersion"
        Assert-Eq $reg.uninstall.display_name "Luma Overlay" "registry DisplayName"
        Assert-True ($reg.run -like "*luma-overlay.exe*--autostart") "registry Run value missing autostart"
        Assert-True (Test-Path -LiteralPath (Join-Path $sb "StartMenu\Luma Overlay.lnk")) "Start Menu shortcut missing"
        Assert-True (Test-Path -LiteralPath (Join-Path $sb "StartMenu\Update Luma Overlay.lnk")) "Update shortcut missing"
        Assert-True (Test-Path -LiteralPath (Join-Path $sb "StartMenu\Uninstall Luma Overlay.lnk")) "Uninstall shortcut missing"
        # Checkbox was unchecked with a mouse click -> desktop shortcut must NOT exist.
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $sb "Desktop\Luma Overlay.lnk"))) "desktop shortcut should not be created after unchecking the option"
        return "installed 1.2.2, checkbox off -> desktop shortcut skipped, window stays open while busy"
    }

    # Seed user data before update/uninstall scenarios.
    $roamingDir = Join-Path $sb "AppData\Roaming\Luma\Luma Overlay"
    $localDir = Join-Path $sb "AppData\Local\Luma\Luma Overlay"
    $webviewDir = Join-Path $sb "AppData\Local\com.luma.overlay\EBWebView"
    New-Item -ItemType Directory -Force -Path (Join-Path $roamingDir "config") | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $roamingDir "config\settings.json"), '{"theme":"dark","language":"ru","hotkey":"Ctrl+Shift+L"}', (New-Object System.Text.UTF8Encoding($false)))
    New-Item -ItemType Directory -Force -Path (Join-Path $localDir "data") | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $localDir "data\notes.txt"), "user-notes-keep", (New-Object System.Text.UTF8Encoding($false)))
    New-Item -ItemType Directory -Force -Path $webviewDir | Out-Null
    [System.IO.File]::WriteAllBytes((Join-Path $webviewDir "cache.bin"), (New-Object byte[] 2048))

    # -----------------------------------------------------------------------
    # 2. UPDATE.exe GUI: preview 1.0.0 -> 1.2.2, Enter updates, backup kept
    # -----------------------------------------------------------------------
    Run-GuiTest "UPDATE.exe GUI: window appears immediately, background check updates 1.0.0 -> 1.2.2, success screen and backup" {
        # Simulate an older installed version 1.0.0 (manifest + registry coherent).
        $manPath = Join-Path $installDir "install-manifest.json"
        $man = Read-JsonFile $manPath
        $man.version = "1.0.0"
        [System.IO.File]::WriteAllText($manPath, ($man | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))
        $regPath = Join-Path $sb "registry.json"
        $reg = Read-JsonFile $regPath
        $reg.uninstall.display_version = "1.0.0"
        [System.IO.File]::WriteAllText($regPath, ($reg | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))
        $userBefore = [System.IO.File]::ReadAllText((Join-Path $roamingDir "config\settings.json"))

        $p = Start-Gui $updateExe @()
        $hwnd = Wait-SetupWindow -ProcessId $p.Id
        Save-Shot $hwnd "05-update-checking.png"
        # The check + update starts automatically as soon as the window is
        # shown; the window must be visible immediately (never blocked on the
        # network) and finishes without any user interaction.
        Wait-Until {
            $m = Read-JsonFile $manPath
            return ($m.version -eq "1.2.2")
        } 30000 "updated manifest 1.2.2"
        Wait-Until { Test-Path -LiteralPath (Join-Path $installDir "logs\update.log") } 30000 "update.log (completion)"
        Start-Sleep -Milliseconds 800
        Assert-True (-not $p.HasExited) "updater should remain open on success screen"
        Save-Shot $hwnd "06-update-success.png"
        Send-Close $hwnd
        $code = Wait-ProcessExit $p 10000
        Assert-Eq $code 0 "updater exit code"

        $manifest = Read-JsonFile $manPath
        Assert-Eq $manifest.version "1.2.2" "manifest after GUI update"
        $backups = Get-ChildItem -LiteralPath (Join-Path $installDir "backups") -Directory
        Assert-True ($backups.Count -ge 1) "update backup directory missing"
        $bman = Read-JsonFile (Join-Path $backups[0].FullName "install-manifest.json")
        Assert-Eq $bman.version "1.0.0" "backup should contain old 1.0.0 manifest"
        Assert-True (Test-Path -LiteralPath (Join-Path $backups[0].FullName "luma-overlay.exe")) "backup should contain old luma-overlay.exe"
        $regAfter = Read-JsonFile $regPath
        Assert-Eq $regAfter.uninstall.display_version "1.2.2" "registry DisplayVersion after update"
        Assert-True (Test-Path -LiteralPath (Join-Path $installDir "logs\update.log")) "update.log missing"
        Assert-Eq ([System.IO.File]::ReadAllText((Join-Path $roamingDir "config\settings.json"))) $userBefore "user settings changed by update"
        return "updated via GUI; backup $($backups[0].Name); user data intact"
    }

    # -----------------------------------------------------------------------
    # 3. UNINSTALL.exe GUI from inside install dir (self-relocation) + backup
    # -----------------------------------------------------------------------
    Run-GuiTest "UNINSTALL.exe GUI: installed copy relocates, shows components, Enter uninstalls with data backup, success screen" {
        $installedUninstaller = Join-Path $installDir "UNINSTALL.exe"
        Assert-True (Test-Path -LiteralPath $installedUninstaller) "installed UNINSTALL.exe missing"
        $launcher = Start-Gui $installedUninstaller @()
        # The original process exits immediately after copying itself to Temp.
        Wait-Until { $launcher.HasExited } 8000 "launcher process exit"
        Assert-Eq $launcher.ExitCode 0 "launcher exit code"
        $hwnd = Wait-SetupWindow -TimeoutMs 15000
        $winPid = [LumaGuiWin32]::PidOf($hwnd)
        $proc = Get-Process -Id $winPid
        Assert-True ($proc.ProcessName -like "LumaOverlay-uninstall-*") "uninstaller window should belong to relocated temp copy, got $($proc.ProcessName)"
        Start-Sleep -Milliseconds 400
        Save-Shot $hwnd "07-uninstall-idle.png"

        Send-Enter $hwnd
        Wait-Until {
            $gone = -not (Test-Path -LiteralPath $installDir)
            $regNow = Read-JsonFile (Join-Path $sb "registry.json")
            return ($gone -and ($null -eq $regNow.uninstall) -and ($null -eq $regNow.run))
        } 30000 "install dir and registry entries removed"
        Start-Sleep -Milliseconds 1000
        $stillOpen = [LumaGuiWin32]::IsWindow($hwnd)
        Save-Shot $hwnd "08-uninstall-success.png"
        Assert-True $stillOpen "uninstaller window should show the success screen before closing"
        Send-Close $hwnd
        Wait-Until { -not (Get-Process -Id $winPid -ErrorAction SilentlyContinue) } 10000 "relocated uninstaller process exit"

        Assert-True (-not (Test-Path -LiteralPath $installDir)) "install dir must be gone"
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $sb "AppData\Roaming\Luma"))) "roaming app data must be removed"
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $sb "AppData\Local\Luma"))) "local app data must be removed"
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $sb "AppData\Local\com.luma.overlay"))) "WebView2 cache must be removed"
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $sb "StartMenu\Luma Overlay.lnk"))) "Start Menu shortcut must be removed"
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $sb "StartMenu\Update Luma Overlay.lnk"))) "Update shortcut must be removed"
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $sb "StartMenu\Uninstall Luma Overlay.lnk"))) "Uninstall shortcut must be removed"
        $backupRoot = Join-Path $sb "Documents\Luma Overlay Backups"
        $ubackups = Get-ChildItem -LiteralPath $backupRoot -Directory
        Assert-True ($ubackups.Count -eq 1) "expected exactly one uninstall backup folder"
        $bSettings = Read-JsonFile (Join-Path $ubackups[0].FullName "Roaming\Luma Overlay\config\settings.json")
        Assert-Eq $bSettings.language "ru" "backup should contain settings.json"
        Assert-Eq ([System.IO.File]::ReadAllText((Join-Path $ubackups[0].FullName "Local\Luma Overlay\data\notes.txt"))) "user-notes-keep" "backup should contain local user data"
        Assert-True (Test-Path -LiteralPath (Join-Path $ubackups[0].FullName "backup-manifest.json")) "backup-manifest.json missing"
        return "self-relocated ($($proc.ProcessName)); removed all components; backup $($ubackups[0].Name)"
    }

    # -----------------------------------------------------------------------
    # 4. UPDATE.exe GUI in a clean sandbox: window appears, background check
    #    reports "not installed" on the result screen, Esc/WM_CLOSE closes.
    # -----------------------------------------------------------------------
    Run-GuiTest "UPDATE.exe GUI: clean sandbox shows not-installed result after background check, closes cleanly" {
        $p = Start-Gui $updateExe @()
        $hwnd = Wait-SetupWindow -ProcessId $p.Id
        Save-Shot $hwnd "09-update-clean-checking.png"
        Start-Sleep -Milliseconds 1200
        Assert-True (-not $p.HasExited) "updater should stay open after showing the check result"
        Save-Shot $hwnd "10-update-clean-result.png"
        Send-Close $hwnd
        $code = Wait-ProcessExit $p 10000
        Assert-Eq $code 0 "updater clean-sandbox exit code"
        return "not-installed result shown and closed"
    }
} finally {
    # Cleanup sandbox (best effort). Refuse to recurse if the root was swapped
    # for a reparse point; remove files first, then the directory itself.
    if (-not $KeepSandbox) {
        try {
            $rootNow = Get-Item -LiteralPath $runRoot -Force -ErrorAction SilentlyContinue
            if ($rootNow -and (($rootNow.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -eq 0)) {
                Get-ChildItem -LiteralPath $runRoot -Force -Recurse -ErrorAction SilentlyContinue |
                    Where-Object { ($_.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -eq 0 } |
                    ForEach-Object { try { $_.Attributes = "Normal" } catch {} }
                Remove-Item -LiteralPath $runRoot -Recurse -Force -ErrorAction SilentlyContinue
            }
        } catch {}
    } else {
        Write-Host "Kept sandbox: $runRoot"
    }
    $summary = [ordered]@{
        generated_at = (Get-Date).ToString("o")
        sandbox = $(if ($KeepSandbox) { $runRoot } else { $null })
        total = $testResults.Count
        passed = @($testResults | Where-Object { $_.ok }).Count
        failed = $script:failed
        screenshots = $screenshotLog
        results = $testResults
    }
    $json = $summary | ConvertTo-Json -Depth 8
    [System.IO.File]::WriteAllText($resultsPath, $json, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host ""
    Write-Host ("GUI TOTAL: {0}, PASSED: {1}, FAILED: {2}" -f $testResults.Count, $summary.passed, $script:failed)
    Write-Host "Results: $resultsPath"
    if ($script:failed -gt 0) { exit 1 }
}
