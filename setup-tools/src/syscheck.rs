//! Compatibility/dependency checks shown before installation and logged.

use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize)]
pub struct SystemCheck {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub ok: bool,
    pub required: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct OsInfo {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    pub description: String,
}

pub fn os_info() -> OsInfo {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct RtlOsVersionInfoW {
            size: u32,
            major: u32,
            minor: u32,
            build: u32,
            platform_id: u32,
        }
        #[link(name = "ntdll")]
        extern "system" {
            fn RtlGetVersion(info: *mut RtlOsVersionInfoW) -> i32;
        }
        let mut info = RtlOsVersionInfoW {
            size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform_id: 0,
        };
        let status = unsafe { RtlGetVersion(&mut info) };
        if status == 0 {
            let name = match (info.major, info.build) {
                (10, b) if b >= 22000 => "Windows 11",
                (10, _) => "Windows 10",
                _ => "Windows",
            };
            let desc = format!("{name} (сборка {})", info.build);
            return OsInfo {
                major: info.major,
                minor: info.minor,
                build: info.build,
                description: desc,
            };
        }
    }
    OsInfo {
        major: 0,
        minor: 0,
        build: 0,
        description: "Windows (версия не определена)".into(),
    }
}

/// Installed WebView2 Evergreen runtime version, if present.
pub fn webview2_version() -> Option<String> {
    #[cfg(windows)]
    {
        use windows::core::{w, PCWSTR};
        use windows::Win32::System::Registry::{
            RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS,
        };
        let locations: [(HKEY, PCWSTR); 3] = [
            (
                HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"),
            ),
            (
                HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"),
            ),
            (
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"),
            ),
        ];
        unsafe {
            for (root, subkey) in locations {
                let mut buf = [0u16; 128];
                let mut size = (buf.len() * 2) as u32;
                let status = RegGetValueW(
                    root,
                    subkey,
                    w!("pv"),
                    REG_ROUTINE_FLAGS(0x0000_0002),
                    None,
                    Some(buf.as_mut_ptr() as *mut _),
                    Some(&mut size),
                );
                if status.0 == 0 {
                    let len = (size as usize / 2).saturating_sub(1).min(buf.len());
                    let v = String::from_utf16_lossy(&buf[..len]).trim().to_string();
                    if !v.is_empty() && v != "0.0.0.0" {
                        return Some(v);
                    }
                }
            }
        }
        for env in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Ok(base) = std::env::var(env) {
                let dir = Path::new(&base)
                    .join("Microsoft")
                    .join("EdgeWebView")
                    .join("Application");
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    for e in entries.flatten() {
                        if e.path().join("msedgewebview2.exe").exists() {
                            return Some(format!("{} (папка)", e.file_name().to_string_lossy()));
                        }
                    }
                }
            }
        }
    }
    None
}

fn existing_ancestor(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    loop {
        if cur.exists() {
            return cur;
        }
        if !cur.pop() {
            return std::env::temp_dir();
        }
    }
}

#[cfg(windows)]
fn free_space_bytes(path: &Path) -> Option<u64> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0u64;
    let ok =
        unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut available), None, None) };
    if ok.is_ok() {
        Some(available)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn free_space_bytes(_path: &Path) -> Option<u64> {
    None
}

/// Run all installation compatibility checks. `target_install_dir` is the
/// directory the installer intends to write to.
pub fn run_checks(target_install_dir: &Path) -> Vec<SystemCheck> {
    let mut checks = Vec::new();
    let os = os_info();
    let os_ok = cfg!(windows) && os.major >= 10 && os.build >= 17763;
    checks.push(SystemCheck {
        id: "os".into(),
        label: "Операционная система".into(),
        detail: if os_ok {
            format!("{} — поддерживается", os.description)
        } else {
            format!(
                "{} — требуется Windows 10 (1809+) или Windows 11",
                os.description
            )
        },
        ok: os_ok,
        required: true,
    });

    let arch_ok = cfg!(target_arch = "x86_64");
    checks.push(SystemCheck {
        id: "arch".into(),
        label: "Архитектура процессора".into(),
        detail: if arch_ok {
            "64-разрядная система (x86_64)".into()
        } else {
            format!("{} — требуется x64", std::env::consts::ARCH)
        },
        ok: arch_ok,
        required: true,
    });

    let wv = webview2_version();
    checks.push(SystemCheck {
        id: "webview2".into(),
        label: "Среда WebView2".into(),
        detail: match &wv {
            Some(v) => format!("Microsoft Edge WebView2 Runtime {v}"),
            None => {
                "Не найден Microsoft Edge WebView2 Runtime (нужен для окна настроек Luma)".into()
            }
        },
        ok: wv.is_some(),
        required: true,
    });

    // Write permission probe in the nearest existing parent (no lasting files).
    let parent = existing_ancestor(target_install_dir);
    let probe = parent.join(format!(".luma-write-test-{}.tmp", std::process::id()));
    let write_ok = std::fs::write(&probe, b"ok").is_ok_and(|_| {
        let _ = std::fs::remove_file(&probe);
        true
    });
    checks.push(SystemCheck {
        id: "write".into(),
        label: "Права на запись".into(),
        detail: if write_ok {
            format!("Папка доступна для записи: {}", parent.display())
        } else {
            format!("Нет прав на запись в {}", parent.display())
        },
        ok: write_ok,
        required: true,
    });

    let free = free_space_bytes(&parent);
    let needed = 120u64 * 1024 * 1024;
    let space_ok = free.map(|f| f >= needed).unwrap_or(true);
    checks.push(SystemCheck {
        id: "space".into(),
        label: "Свободное место".into(),
        detail: match free {
            Some(f) if space_ok => format!(
                "Достаточно места: свободно {}",
                crate::logger::format_bytes(f)
            ),
            Some(f) => format!(
                "Недостаточно места: свободно {}, требуется не менее 120 МБ",
                crate::logger::format_bytes(f)
            ),
            None => "Свободное место не проверено (недоступен диск)".into(),
        },
        ok: space_ok,
        required: true,
    });

    checks
}

pub fn all_required_ok(checks: &[SystemCheck]) -> bool {
    checks.iter().all(|c| c.ok || !c.required)
}
