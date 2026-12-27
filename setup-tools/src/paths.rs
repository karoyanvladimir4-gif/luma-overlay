//! Filesystem layout for installed (real HKCU/profile) mode and the isolated
//! sandbox used by automated tests. All destructive operations validate paths
//! through the helpers here before touching the filesystem.

use directories::{BaseDirs, UserDirs};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const PRODUCT: &str = "Luma Overlay";
pub const PACKAGE_NAME: &str = "Luma Overlay";
pub const APP_EXE: &str = "luma-overlay.exe";
pub const UNINSTALL_EXE: &str = "UNINSTALL.exe";
pub const UPDATE_EXE: &str = "UPDATE.exe";
pub const LEGACY_UNINSTALL_EXE: &str = "uninstall.exe";
pub const LEGACY_OLD_EXE: &str = "luma-overlay.exe.old";
pub const MANIFEST_FILE: &str = "install-manifest.json";
pub const BACKUP_DIR_NAME: &str = "backups";
pub const REG_UNINSTALL_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Luma Overlay";
pub const REG_UNINSTALL_PARENT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
pub const REG_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const REG_RUN_VALUE: &str = "LumaOverlay";

#[derive(Clone, Debug)]
pub struct Env {
    pub sandbox: Option<PathBuf>,
    pub default_install_dir: PathBuf,
    /// Directory that contains `Luma\Luma Overlay\config` (real: `%APPDATA%`).
    pub roaming_root: PathBuf,
    /// Directory that contains `Luma\Luma Overlay\data` and `com.luma.overlay` (real: `%LOCALAPPDATA%`).
    pub local_root: PathBuf,
    pub temp_dir: PathBuf,
    pub desktop_dir: PathBuf,
    pub start_menu_dir: PathBuf,
    pub documents_dir: PathBuf,
    pub backup_root: PathBuf,
    /// Present only in sandbox mode: JSON file emulating HKCU for tests.
    pub sandbox_registry_file: Option<PathBuf>,
}

/// Strip a Windows verbatim prefix (`\\?\C:\...` → `C:\...`, `\\?\UNC\...` →
/// `\\...`). Shell APIs such as `IShellLinkW::SetPath` reject verbatim paths.
pub fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

impl Env {
    pub fn new(sandbox: Option<PathBuf>) -> Result<Self, String> {
        if let Some(root) = sandbox {
            let root = lexical_absolute(&root).unwrap_or(root);
            fs::create_dir_all(&root).map_err(|e| format!("Не удалось создать песочницу: {e}"))?;
            let root = strip_verbatim(&fs::canonicalize(&root).unwrap_or(root));
            let roaming_root = root.join("AppData").join("Roaming");
            let local_root = root.join("AppData").join("Local");
            let temp_dir = root.join("Temp");
            let documents_dir = root.join("Documents");
            Ok(Self {
                default_install_dir: root.join("install"),
                sandbox_registry_file: Some(root.join("registry.json")),
                roaming_root,
                local_root,
                temp_dir,
                desktop_dir: root.join("Desktop"),
                start_menu_dir: root.join("StartMenu"),
                backup_root: documents_dir.join("Luma Overlay Backups"),
                documents_dir,
                sandbox: Some(root),
            })
        } else {
            let base = BaseDirs::new()
                .ok_or_else(|| "Не удалось определить системные папки пользователя".to_string())?;
            let user = UserDirs::new();
            // Production paths come from Known Folders (SHGetKnownFolderPath via
            // `directories`), never from spoofable APPDATA/LOCALAPPDATA variables.
            let roaming_root = base.data_dir().to_path_buf();
            let local_root = base.data_local_dir().to_path_buf();
            let home = base.home_dir();
            let desktop_dir = user
                .as_ref()
                .and_then(|u| u.desktop_dir().map(Path::to_path_buf))
                .unwrap_or_else(|| home.join("Desktop"));
            let documents_dir = user
                .as_ref()
                .and_then(|u| u.document_dir().map(Path::to_path_buf))
                .unwrap_or_else(|| home.join("Documents"));
            let default_install_dir = local_root.join(PRODUCT);
            let start_menu_dir = roaming_root
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs");
            let backup_root = documents_dir.join("Luma Overlay Backups");
            Ok(Self {
                sandbox: None,
                default_install_dir,
                roaming_root,
                local_root,
                temp_dir: std::env::temp_dir(),
                desktop_dir,
                start_menu_dir,
                documents_dir,
                backup_root,
                sandbox_registry_file: None,
            })
        }
    }

    pub fn is_sandbox(&self) -> bool {
        self.sandbox.is_some()
    }

    /// `%APPDATA%\Luma` (parent of the app's config folder).
    pub fn app_roaming_parent(&self) -> PathBuf {
        self.roaming_root.join("Luma")
    }

    /// `%APPDATA%\Luma\Luma Overlay` (config, sessions, settings).
    pub fn app_roaming_dir(&self) -> PathBuf {
        self.app_roaming_parent().join(PRODUCT)
    }

    /// `%LOCALAPPDATA%\Luma` (logs).
    pub fn app_local_parent(&self) -> PathBuf {
        self.local_root.join("Luma")
    }

    /// `%LOCALAPPDATA%\Luma\Luma Overlay` (data\logs).
    pub fn app_local_dir(&self) -> PathBuf {
        self.app_local_parent().join(PRODUCT)
    }

    /// Tauri/WebView2 user data (`%LOCALAPPDATA%\com.luma.overlay\EBWebView`).
    pub fn webview_data_parent(&self) -> PathBuf {
        self.local_root.join("com.luma.overlay")
    }

    pub fn log_fallback(&self, name: &str) -> PathBuf {
        self.temp_dir.join("LumaOverlay-logs").join(format!(
            "{name}-{}.log",
            crate::logger::local_compact_stamp()
        ))
    }

    pub fn install_log(&self, install_dir: &Path) -> PathBuf {
        install_dir.join("logs").join("install.log")
    }

    pub fn update_log(&self, install_dir: &Path) -> PathBuf {
        install_dir.join("logs").join("update.log")
    }

    pub fn uninstall_log(&self) -> PathBuf {
        self.temp_dir.join(format!(
            "LumaOverlay-uninstall-{}.log",
            crate::logger::local_compact_stamp()
        ))
    }
}

/// Absolute, lexically-normalised path (resolves `.` and `..`) without
/// requiring the path to exist.
pub fn lexical_absolute(p: &Path) -> Option<PathBuf> {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(p)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    Some(out)
}

pub fn norm_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let mut s = s.trim_end_matches('\\').to_ascii_lowercase();
    if s.is_empty() {
        s.push('\\');
    }
    s
}

/// True when `child` is equal to or inside `base` (case-insensitive on Windows).
/// Uses canonical paths when both exist, lexical normalization otherwise.
pub fn path_within(child: &Path, base: &Path) -> bool {
    let c = fs::canonicalize(child)
        .ok()
        .or_else(|| lexical_absolute(child));
    let b = fs::canonicalize(base)
        .ok()
        .or_else(|| lexical_absolute(base));
    match (c, b) {
        (Some(c), Some(b)) => {
            let ck = norm_key(&c);
            let bk = norm_key(&b);
            ck == bk || ck.starts_with(&(bk + "\\"))
        }
        _ => false,
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).ok().or_else(|| lexical_absolute(a));
    let cb = fs::canonicalize(b).ok().or_else(|| lexical_absolute(b));
    match (ca, cb) {
        (Some(x), Some(y)) => norm_key(&x) == norm_key(&y),
        _ => false,
    }
}

/// Parse a command line / registry command into its executable path.
/// Handles `"C:\path with spaces\app.exe" --args` and unquoted variants.
pub fn parse_executable_from_command(cmd: &str) -> Option<PathBuf> {
    let s = cmd.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        let p = &rest[..end];
        if p.is_empty() {
            None
        } else {
            Some(PathBuf::from(p))
        }
    } else {
        // Try progressively shorter prefixes for unquoted paths with spaces.
        let mut candidates = Vec::new();
        let mut idx = 0usize;
        while let Some(pos) = s[idx..].find(' ') {
            idx += pos;
            candidates.push(s[..idx].trim());
            idx += 1;
        }
        candidates.push(s);
        for c in candidates.into_iter().rev() {
            let p = PathBuf::from(c);
            if p.is_file() {
                return Some(p);
            }
        }
        s.split_whitespace().next().map(PathBuf::from)
    }
}

pub fn validate_safe_dir_name(dir: &Path) -> Result<(), String> {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name == "luma overlay" || name == "install" {
        Ok(())
    } else {
        Err(format!(
            "Небезопасный путь установки (ожидается папка Luma Overlay): {}",
            dir.display()
        ))
    }
}

/// True for `\\server\share\...` or `\\?\...` device paths. Update sources
/// and install targets must never be UNC/device paths (SMB auth leak, device
/// namespace tricks).
pub fn is_unc_or_device_path(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let t = s.trim_start();
    t.starts_with(r"\\") || t.starts_with("//")
}

/// True when `p` can be used as an update source file path: no UNC/device
/// prefix, no `..` traversal after lexical normalization.
pub fn is_safe_local_source_path(p: &Path) -> bool {
    if is_unc_or_device_path(p) {
        return false;
    }
    let Some(abs) = lexical_absolute(p) else {
        return false;
    };
    !is_unc_or_device_path(&abs) && abs.file_name().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_within_and_parse_command() {
        let base = PathBuf::from(r"C:\Users\Test\AppData\Local\Luma Overlay");
        assert!(path_within(&base.join("luma-overlay.exe"), &base));
        assert!(!path_within(
            &PathBuf::from(r"C:\Users\Test\AppData\Local\Luma Overlay Evил\a.exe"),
            &base
        ));
        assert_eq!(
            parse_executable_from_command(r#""C:\Apps\Luma Overlay\luma-overlay.exe" --autostart"#),
            Some(PathBuf::from(r"C:\Apps\Luma Overlay\luma-overlay.exe"))
        );
        assert_eq!(
            parse_executable_from_command("C:\\Apps\\luma.exe --x"),
            Some(PathBuf::from("C:\\Apps\\luma.exe"))
        );
        assert!(is_unc_or_device_path(Path::new(
            r"\\attacker\share\evil.lpk"
        )));
        assert!(is_unc_or_device_path(Path::new(r"\\?\C:\evil.lpk")));
        assert!(!is_unc_or_device_path(Path::new(r"C:\Temp\evil.lpk")));
        assert!(validate_safe_dir_name(Path::new(r"C:\X\Luma Overlay")).is_ok());
        assert!(validate_safe_dir_name(Path::new(r"C:\X\install")).is_ok());
        assert!(validate_safe_dir_name(Path::new(r"C:\X\Projects")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn dangerous_roots_detected() {
        use crate::common::is_dangerous_root;
        assert!(is_dangerous_root(Path::new(r"C:\")));
        assert!(is_dangerous_root(Path::new(r"C:\Users")));
        assert!(is_dangerous_root(Path::new(r"C:\Windows")));
        assert!(is_dangerous_root(Path::new(r"C:\Program Files")));
        if let Ok(profile) = std::env::var("USERPROFILE") {
            assert!(is_dangerous_root(Path::new(&profile)));
            assert!(is_dangerous_root(&Path::new(&profile).join("AppData")));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            assert!(is_dangerous_root(Path::new(&local)));
            assert!(is_dangerous_root(&Path::new(&local).join("..")));
            assert!(!is_dangerous_root(&Path::new(&local).join("Luma Overlay")));
        }
        assert!(is_dangerous_root(Path::new(r"\\server\share")));
        assert!(is_dangerous_root(Path::new(r"\\server\share\")));
    }

    #[test]
    fn truncate_chars_is_utf8_safe() {
        let s = "Привет мир — длинная строка … ещё текст";
        let t = crate::common::truncate_chars(s, 10);
        assert_eq!(t.chars().count(), 11); // 10 chars + ellipsis
        assert!(t.starts_with("Привет мир"));
        let exact = crate::common::truncate_chars("abc", 3);
        assert_eq!(exact, "abc");
    }
}
