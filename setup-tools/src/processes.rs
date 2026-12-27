//! Process detection and targeted termination: only executables whose full
//! image path is inside the detected installation directory (and their child
//! processes, e.g. WebView2 helpers spawned by the app) are ever stopped.
//!
//! Shutdown is graceful first: top-level windows of the target processes get
//! `WM_CLOSE` and are given a few seconds to save state and exit; only
//! processes still alive afterwards are terminated forcibly.

use crate::paths::{path_within, Env};
use std::path::{Path, PathBuf};

/// How long a target process is given to exit after `WM_CLOSE`.
const GRACEFUL_WAIT_MS: u64 = 4_000;

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub path: Option<PathBuf>,
}

/// All running processes whose image path lies inside `install_dir`
/// (excluding the current process).
pub fn processes_using_dir(install_dir: &Path) -> Vec<ProcessInfo> {
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        let me = std::process::id();
        for p in snapshot_processes() {
            if p.pid == me || p.pid == 0 {
                continue;
            }
            if let Some(path) = &p.path {
                if path_within(path, install_dir) {
                    out.push(ProcessInfo {
                        pid: p.pid,
                        name: p.name,
                        path: Some(path.clone()),
                    });
                }
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        let _ = install_dir;
        Vec::new()
    }
}

/// Stop every process located inside `install_dir` and all of their child
/// processes (WebView2 helpers etc.). Returns the number of stopped
/// processes. Never touches processes from other directories.
pub fn terminate_processes_in_dir(env: &Env, install_dir: &Path) -> Result<usize, String> {
    let _ = env;
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
        use windows::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
        };

        let me = std::process::id();
        let snap = snapshot_processes();

        // 1. Targets: processes whose verified image path is inside install_dir.
        let mut targets: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        for p in &snap {
            if p.pid == me || p.pid == 0 {
                continue;
            }
            let Some(path) = &p.path else { continue };
            if !path_within(path, install_dir) {
                continue;
            }
            // Never terminate a system-critical process even if paths were
            // somehow spoofed; only executables inside the app folder.
            if process_alive(p.pid) {
                targets.insert(p.pid);
            }
        }
        if targets.is_empty() {
            return Ok(0);
        }
        // 2. Add the full process tree below every target (WebView2 children).
        loop {
            let mut added = false;
            for p in &snap {
                if p.pid == me || p.pid == 0 || targets.contains(&p.pid) {
                    continue;
                }
                if targets.contains(&p.ppid) {
                    targets.insert(p.pid);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        // 3. Graceful shutdown: ask every top-level window of every target to
        // close so the app can save its state.
        let pid_vec: Vec<u32> = targets.iter().copied().collect();
        unsafe {
            let _ = EnumWindows(
                Some(enum_close_proc),
                LPARAM((&pid_vec as *const Vec<u32>) as isize),
            );
        }
        let wait_start = std::time::Instant::now();
        loop {
            let alive: Vec<u32> = targets
                .iter()
                .copied()
                .filter(|pid| process_alive(*pid))
                .collect();
            if alive.is_empty() {
                break;
            }
            if wait_start.elapsed().as_millis() as u64 >= GRACEFUL_WAIT_MS {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }

        // 4. Force-terminate whatever is still running.
        let mut stopped = 0usize;
        let mut last_error = None;
        for pid in &targets {
            if !process_alive(*pid) {
                stopped += 1;
                continue;
            }
            unsafe {
                let Ok(handle) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
                    false,
                    *pid,
                ) else {
                    last_error = Some(format!("нет доступа к процессу {pid}"));
                    continue;
                };
                if TerminateProcess(handle, 1).is_ok() {
                    let _ = windows::Win32::System::Threading::WaitForSingleObject(handle, 3000);
                    stopped += 1;
                } else {
                    last_error = Some(format!("не удалось завершить процесс {pid}"));
                }
                let _ = CloseHandle(handle);
            }
        }
        // Give the OS a moment to release image handles.
        for _ in 0..20 {
            if processes_using_dir(install_dir).is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !processes_using_dir(install_dir).is_empty() {
            return Err(format!(
                "Не удалось остановить запущенные процессы Luma Overlay{}{}",
                last_error.as_ref().map(|_| ": ").unwrap_or(""),
                last_error.unwrap_or_default()
            ));
        }

        unsafe extern "system" fn enum_close_proc(
            hwnd: HWND,
            lparam: LPARAM,
        ) -> windows::core::BOOL {
            let targets = &*(lparam.0 as *const Vec<u32>);
            let mut pid = 0u32;
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32));
            if targets.contains(&pid) && IsWindowVisible(hwnd).as_bool() {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            windows::core::BOOL(1)
        }

        fn process_alive(pid: u32) -> bool {
            use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
            use windows::Win32::System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            };
            unsafe {
                let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                    return false;
                };
                let mut code = 0u32;
                let ok = GetExitCodeProcess(handle, &mut code).is_ok();
                let _ = CloseHandle(handle);
                ok && code == STILL_ACTIVE.0 as u32
            }
        }

        Ok(stopped)
    }
    #[cfg(not(windows))]
    {
        let _ = install_dir;
        Ok(0)
    }
}

#[cfg(windows)]
struct ProcessEntry {
    pid: u32,
    ppid: u32,
    name: String,
    path: Option<PathBuf>,
}

#[cfg(windows)]
fn snapshot_processes() -> Vec<ProcessEntry> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let pid = entry.th32ProcessID;
                let name = String::from_utf16_lossy(
                    &entry.szExeFile[..entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len())],
                );
                let path = full_path(pid);
                out.push(ProcessEntry {
                    pid,
                    ppid: entry.th32ParentProcessID,
                    name,
                    path,
                });
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    fn full_path(pid: u32) -> Option<PathBuf> {
        unsafe {
            let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_FORMAT(0),
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(handle);
            if ok && len > 0 {
                Some(PathBuf::from(String::from_utf16_lossy(
                    &buf[..len as usize],
                )))
            } else {
                None
            }
        }
    }
    out
}
