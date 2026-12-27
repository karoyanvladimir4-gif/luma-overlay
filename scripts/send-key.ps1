param(
    [Parameter(Mandatory = $true)][int]$Vk,
    [int]$Count = 1,
    [int]$HoldMs = 60,
    [int]$GapMs = 180,
    [int]$Scan = 0,
    [switch]$DownOnly,
    [switch]$UpOnly
)
$src = @"
using System;
using System.Runtime.InteropServices;
public static class LumaKeys {
    [DllImport("user32.dll")]
    public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
    [DllImport("user32.dll")]
    public static extern uint MapVirtualKey(uint uCode, uint uMapType);
    public static void Down(int vk, int scan) { keybd_event((byte)vk, (byte)scan, 0, UIntPtr.Zero); }
    public static void Up(int vk, int scan) { keybd_event((byte)vk, (byte)scan, 2, UIntPtr.Zero); }
}
"@
Add-Type -TypeDefinition $src
# A real scan code makes the event look like a physical key to Chromium/WebView2
# (DOM KeyboardEvent.code); VK-only injection leaves `code` empty.
if ($Scan -eq 0) { $Scan = [int][LumaKeys]::MapVirtualKey([uint32]$Vk, 0) }
if ($UpOnly) { [LumaKeys]::Up($Vk, $Scan); exit 0 }
if ($DownOnly) { [LumaKeys]::Down($Vk, $Scan); exit 0 }
for ($i = 0; $i -lt $Count; $i++) {
    [LumaKeys]::Down($Vk, $Scan)
    Start-Sleep -Milliseconds $HoldMs
    [LumaKeys]::Up($Vk, $Scan)
    if ($i -lt $Count - 1) { Start-Sleep -Milliseconds $GapMs }
}
