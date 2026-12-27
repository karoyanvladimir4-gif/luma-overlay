//! Windows shortcut (.lnk) creation and safe target resolution through the
//! Shell COM API. Deletion only happens when the shortcut's target is inside
//! the detected installation directory.

use crate::paths::{path_within, Env, APP_EXE, PRODUCT, UNINSTALL_EXE, UPDATE_EXE};
use std::path::{Path, PathBuf};

pub const APP_SHORTCUT: &str = "Luma Overlay.lnk";
pub const UPDATE_SHORTCUT: &str = "Update Luma Overlay.lnk";
pub const UNINSTALL_SHORTCUT: &str = "Uninstall Luma Overlay.lnk";

#[derive(Clone, Debug)]
pub struct ShortcutInfo {
    pub path: PathBuf,
    pub target: Option<PathBuf>,
    pub owned: bool,
    pub label: String,
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn com_init() {
    use windows::Win32::System::Com::{
        CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
}

/// Create (or overwrite) a `.lnk` shortcut pointing to `target`.
pub fn create_shortcut(
    lnk_path: &Path,
    target: &Path,
    args: &str,
    description: &str,
    working_dir: &Path,
    icon: Option<&Path>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::core::{Interface, PCWSTR};
        use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        com_init();
        if let Some(parent) = lnk_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!("Не удалось создать папку ярлыка {}: {e}", parent.display())
            })?;
        }
        use crate::paths::strip_verbatim;
        let target_clean = strip_verbatim(target);
        let working_clean = strip_verbatim(working_dir);
        let icon_clean = strip_verbatim(icon.unwrap_or(target));
        let lnk_clean = strip_verbatim(lnk_path);
        let target_w = wide(&target_clean.to_string_lossy());
        let args_w = wide(args);
        let desc_w = wide(description);
        let dir_w = wide(&working_clean.to_string_lossy());
        let icon_w = wide(&icon_clean.to_string_lossy());
        let lnk_w = wide(&lnk_clean.to_string_lossy());
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("Не удалось создать объект ярлыка: {e}"))?;
            link.SetPath(PCWSTR(target_w.as_ptr()))
                .map_err(|e| format!("SetPath ярлыка: {e}"))?;
            if !args.is_empty() {
                link.SetArguments(PCWSTR(args_w.as_ptr()))
                    .map_err(|e| format!("SetArguments ярлыка: {e}"))?;
            }
            link.SetDescription(PCWSTR(desc_w.as_ptr()))
                .map_err(|e| format!("SetDescription ярлыка: {e}"))?;
            link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))
                .map_err(|e| format!("SetWorkingDirectory ярлыка: {e}"))?;
            link.SetIconLocation(PCWSTR(icon_w.as_ptr()), 0)
                .map_err(|e| format!("SetIconLocation ярлыка: {e}"))?;
            let file: IPersistFile = link
                .cast()
                .map_err(|e| format!("IPersistFile недоступен: {e}"))?;
            file.Save(PCWSTR(lnk_w.as_ptr()), true)
                .map_err(|e| format!("Не удалось сохранить ярлык {}: {e}", lnk_path.display()))?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (lnk_path, target, args, description, working_dir, icon);
        Err("Ярлыки Windows недоступны на этой платформе".into())
    }
}

/// Resolve the target executable stored inside a `.lnk` file.
pub fn read_shortcut_target(lnk_path: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use windows::core::{Interface, PCWSTR};
        use windows::Win32::System::Com::{
            CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        if !lnk_path.is_file() {
            return None;
        }
        com_init();
        let lnk_w = wide(&lnk_path.to_string_lossy());
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let file: IPersistFile = link.cast().ok()?;
            file.Load(PCWSTR(lnk_w.as_ptr()), STGM_READ).ok()?;
            let mut buf = [0u16; 32768];
            link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if len == 0 {
                return None;
            }
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = lnk_path;
        None
    }
}

pub fn shortcut_label(path: &Path) -> String {
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if name.eq_ignore_ascii_case("Luma Overlay") {
        "Luma Overlay".into()
    } else if name.to_ascii_lowercase().contains("uninstall") {
        "Ярлык удаления".into()
    } else if name.to_ascii_lowercase().contains("update") {
        "Ярлык обновления".into()
    } else {
        name
    }
}

/// Known shortcut locations created by the installer (current and legacy NSIS).
pub fn candidate_shortcut_paths(env: &Env) -> Vec<PathBuf> {
    vec![
        env.desktop_dir.join(APP_SHORTCUT),
        env.start_menu_dir.join(APP_SHORTCUT),
        env.start_menu_dir.join(UPDATE_SHORTCUT),
        env.start_menu_dir.join(UNINSTALL_SHORTCUT),
    ]
}

fn collect_lnk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 3 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_lnk_files(&path, depth + 1, out);
        } else if path
            .extension()
            .map(|e| e.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
}

/// Detect shortcuts that belong to the installation at `install_dir`:
/// every candidate location plus any `.lnk` in Desktop/Start Menu whose
/// resolved target lies inside the install directory.
pub fn detect_shortcuts(env: &Env, install_dir: &Path) -> Vec<ShortcutInfo> {
    let mut files: Vec<PathBuf> = Vec::new();
    for p in candidate_shortcut_paths(env) {
        if p.is_file() && !files.contains(&p) {
            files.push(p);
        }
    }
    let mut scanned = Vec::new();
    collect_lnk_files(&env.desktop_dir, 0, &mut scanned);
    collect_lnk_files(&env.start_menu_dir, 0, &mut scanned);
    for p in scanned {
        if !files.contains(&p) {
            files.push(p);
        }
    }
    let mut out = Vec::new();
    for path in files {
        let target = read_shortcut_target(&path);
        let owned = target
            .as_ref()
            .map(|t| path_within(t, install_dir))
            .unwrap_or(false);
        let is_candidate = candidate_shortcut_paths(env).contains(&path);
        if owned || (is_candidate && path.exists()) {
            let label = shortcut_label(&path);
            out.push(ShortcutInfo {
                path,
                target,
                owned,
                label,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Remove a shortcut only if its resolved target is inside `install_dir`.
pub fn remove_owned_shortcut(path: &Path, install_dir: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let Some(target) = read_shortcut_target(path) else {
        return Err(format!(
            "Не удалось проверить цель ярлыка {}; файл не удалён",
            path.display()
        ));
    };
    if !path_within(&target, install_dir) {
        return Ok(false);
    }
    std::fs::remove_file(path)
        .map_err(|e| format!("Не удалось удалить ярлык {}: {e}", path.display()))?;
    Ok(true)
}

/// Create all installer shortcuts.
pub fn create_install_shortcuts(
    env: &Env,
    install_dir: &Path,
    desktop: bool,
) -> Result<Vec<PathBuf>, String> {
    let app = install_dir.join(APP_EXE);
    let uninstall = install_dir.join(UNINSTALL_EXE);
    let update = install_dir.join(UPDATE_EXE);
    let mut created = Vec::new();
    let start_main = env.start_menu_dir.join(APP_SHORTCUT);
    create_shortcut(
        &start_main,
        &app,
        "",
        &format!("{PRODUCT} — рисование поверх окон"),
        install_dir,
        Some(&app),
    )?;
    created.push(start_main);

    let start_uninstall = env.start_menu_dir.join(UNINSTALL_SHORTCUT);
    create_shortcut(
        &start_uninstall,
        &uninstall,
        "",
        &format!("Удалить {PRODUCT}"),
        install_dir,
        Some(&uninstall),
    )?;
    created.push(start_uninstall);

    if update.is_file() {
        let start_update = env.start_menu_dir.join(UPDATE_SHORTCUT);
        create_shortcut(
            &start_update,
            &update,
            "",
            &format!("Обновить {PRODUCT}"),
            install_dir,
            Some(&update),
        )?;
        created.push(start_update);
    }

    if desktop {
        let desk = env.desktop_dir.join(APP_SHORTCUT);
        create_shortcut(
            &desk,
            &app,
            "",
            &format!("{PRODUCT} — рисование поверх окон"),
            install_dir,
            Some(&app),
        )?;
        created.push(desk);
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn shortcut_roundtrip_in_sandbox() {
        let root = std::env::temp_dir().join(format!(
            "luma-setup-lnk-{}-{}",
            std::process::id(),
            crate::logger::now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let env = Env::new(Some(root.clone())).unwrap();
        let install_dir = env.default_install_dir.clone();
        std::fs::create_dir_all(&install_dir).unwrap();
        let app = install_dir.join(APP_EXE);
        std::fs::write(&app, b"MZ").unwrap();
        let lnk = env.desktop_dir.join(APP_SHORTCUT);
        create_shortcut(&lnk, &app, "", "test", &install_dir, None).unwrap();
        let target = read_shortcut_target(&lnk).expect("target");
        assert!(path_within(&target, &install_dir), "{target:?}");
        let found = detect_shortcuts(&env, &install_dir);
        assert!(found.iter().any(|s| s.path == lnk && s.owned));
        assert!(remove_owned_shortcut(&lnk, &install_dir).unwrap());
        assert!(!lnk.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
