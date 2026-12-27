; Luma Overlay — NSIS installer hooks (wired via bundle.windows.nsis.installerHooks).
;
; Behaviour:
;   * Registers autostart in HKCU\...\Run with the "--autostart" flag after install,
;     unless the installer was started with /NOAUTOSTART.
;   * Launches the installed app after install, unless /NORUN was passed.
;   * Removes the autostart entry on uninstall; /PURGEDATA additionally removes
;     only the product's own per-user data folders:
;       %APPDATA%\Luma\Luma Overlay
;       %LOCALAPPDATA%\Luma\Luma Overlay
;       %LOCALAPPDATA%\com.luma.overlay  (WebView2 profile/cache)
;     Shared vendor parents (%APPDATA%\Luma, %LOCALAPPDATA%\Luma) are removed
;     only when they are empty, never recursively.
;
; Works in both the interactive wizard and silent mode (/S).

!include "FileFunc.nsh"

!macro NSIS_HOOK_POSTINSTALL
  ; Autostart registration (per-user, no administrator rights required).
  ${GetOptions} $CMDLINE "/NOAUTOSTART" $0
  ${If} ${Errors}
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "LumaOverlay" '"$INSTDIR\luma-overlay.exe" --autostart'
  ${EndIf}

  ; Launch the app after installation (the first-run wizard takes over from there).
  ${GetOptions} $CMDLINE "/NORUN" $0
  ${If} ${Errors}
    Exec '"$INSTDIR\luma-overlay.exe"'
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Stop only the copy installed in $INSTDIR. Portable or other copies must
  ; keep running; the process path is matched via an environment variable so
  ; spaces and special characters in $INSTDIR survive intact. Tools are
  ; resolved to absolute Windows/System32 paths. No -ExecutionPolicy Bypass:
  ; the inline -Command does not run script files and does not need it.
  System::Call 'Kernel32::SetEnvironmentVariableW(t "LUMA_UNINSTALL_EXE", w "$INSTDIR\luma-overlay.exe")'
  nsExec::ExecToStack '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process | Where-Object { $$_.ExecutablePath -ieq $$env:LUMA_UNINSTALL_EXE } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 250 }"'
  Pop $0
  Pop $1
  System::Call 'Kernel32::SetEnvironmentVariableW(t "LUMA_UNINSTALL_EXE", w "")'

  ; Remove the autostart entry; never leave a dangling Run value behind.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "LumaOverlay"

  ; Optional: /PURGEDATA removes only this product's own settings, logs,
  ; sessions and WebView2 data. Other apps under %APPDATA%\Luma or
  ; %LOCALAPPDATA%\Luma and other Luma Overlay folders are left untouched.
  ${GetOptions} $CMDLINE "/PURGEDATA" $0
  ${IfNot} ${Errors}
    RMDir /r "$APPDATA\Luma\Luma Overlay"
    RMDir /r "$LOCALAPPDATA\Luma\Luma Overlay"
    RMDir /r "$LOCALAPPDATA\com.luma.overlay"
    ; Remove the shared parent folders only when they are now empty.
    RMDir "$APPDATA\Luma"
    RMDir "$LOCALAPPDATA\Luma"
  ${EndIf}
!macroend
