//! Shared installation metadata, detection, atomic writes, safe recursive
//! removal, backup copying and launch verification.

use crate::logger::{check_cancel, now_unix_ms, OpError, Reporter};
use crate::package::{validate_version, PackageFile};
use crate::paths::{
    lexical_absolute, norm_key, path_within, Env, APP_EXE, BACKUP_DIR_NAME, LEGACY_OLD_EXE,
    LEGACY_UNINSTALL_EXE, MANIFEST_FILE, PRODUCT,
};
use crate::registry::{RegistryStore, UninstallEntry};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallManifest {
    pub product: String,
    pub version: String,
    pub installed_at_unix_ms: u64,
    pub package_sha256: String,
    pub package_size: u64,
    pub files: Vec<PackageFile>,
}

impl InstallManifest {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
    pub fn new(
        version: &str,
        package_sha256: &str,
        package_size: u64,
        files: Vec<PackageFile>,
    ) -> Self {
        Self {
            product: PRODUCT.into(),
            version: version.into(),
            installed_at_unix_ms: now_unix_ms(),
            package_sha256: package_sha256.into(),
            package_size,
            files,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Installation {
    pub install_dir: PathBuf,
    pub manifest: Option<InstallManifest>,
    pub version: Option<String>,
    pub legacy: bool,
    pub source: String,
}

pub fn read_manifest(install_dir: &Path) -> Option<InstallManifest> {
    let raw = fs::read_to_string(install_dir.join(MANIFEST_FILE)).ok()?;
    let m: InstallManifest = serde_json::from_str(&raw).ok()?;
    if m.product != PRODUCT || validate_version(&m.version).is_err() {
        return None;
    }
    Some(m)
}

pub fn write_manifest(install_dir: &Path, manifest: &InstallManifest) -> Result<(), String> {
    let json = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
    write_file_atomic(
        &install_dir.join(MANIFEST_FILE),
        json.as_bytes(),
        &AtomicBool::new(false),
    )
}

pub fn unquote(value: &str) -> String {
    let t = value.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// Validate that an installation manifest is internally consistent and that
/// every file it lists exists on disk with the recorded size and SHA-256.
/// This is what distinguishes a real Luma Overlay installation from an
/// arbitrary folder that happens to contain a file named `luma-overlay.exe`.
pub fn manifest_is_valid(install_dir: &Path, m: &InstallManifest) -> bool {
    if m.product != PRODUCT || validate_version(&m.version).is_err() {
        return false;
    }
    if m.files.is_empty() || m.files.len() > crate::package::MAX_PACKAGE_FILES {
        return false;
    }
    let mut has_app = false;
    for f in &m.files {
        if f.path.is_empty() || f.path == "." || f.path == ".." || f.path.contains(['/', '\\', ':'])
        {
            return false;
        }
        if !crate::package::file_allowed(&f.path) {
            return false;
        }
        if f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let path = install_dir.join(&f.path);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return false;
        };
        if !meta.is_file() || meta.len() != f.size {
            return false;
        }
        let Ok(actual) = crate::hash::sha256_file(&path) else {
            return false;
        };
        if !actual.eq_ignore_ascii_case(&f.sha256) {
            return false;
        }
        if f.path.eq_ignore_ascii_case(APP_EXE) {
            has_app = true;
        }
    }
    has_app && install_dir.join(APP_EXE).is_file()
}

/// Exact legacy 1.0.1 NSIS layout: `uninstall.exe`, `luma-overlay.exe.old`,
/// `LICENSE` and the application binary. A single `luma-overlay.exe` (for
/// example a portable copy in Downloads) is never enough.
fn is_exact_legacy_layout(dir: &Path) -> bool {
    dir.join(LEGACY_UNINSTALL_EXE).is_file()
        && dir.join(LEGACY_OLD_EXE).is_file()
        && dir.join(APP_EXE).is_file()
        && dir.join("LICENSE").is_file()
}

/// Does this directory look like a Luma Overlay installation? Only a valid
/// `install-manifest.json` (matching product, version, file list, sizes and
/// hashes) or the exact legacy NSIS layout qualifies.
pub fn looks_like_install_dir(dir: &Path) -> bool {
    if !dir.is_dir() || is_dangerous_root(dir) {
        return false;
    }
    if let Some(m) = read_manifest(dir) {
        return manifest_is_valid(dir, &m);
    }
    is_exact_legacy_layout(dir)
}

/// Discover an installed copy via the uninstall registry entry or the default
/// installation folder. Never guesses outside those known locations.
pub fn detect_installation(env: &Env, registry: &RegistryStore) -> Option<Installation> {
    let mut candidates: Vec<(PathBuf, String)> = Vec::new();
    if let Some(entry) = registry.read_uninstall() {
        let raw = unquote(&entry.install_location);
        if !raw.is_empty() {
            candidates.push((PathBuf::from(raw), "реестр".into()));
        }
    }
    for (key, entry) in registry.find_uninstall_entries() {
        let raw = unquote(&entry.install_location);
        if !raw.is_empty() {
            candidates.push((PathBuf::from(raw), format!("реестр:{key}")));
        }
    }
    candidates.push((env.default_install_dir.clone(), "папка по умолчанию".into()));

    let mut chosen: Option<Installation> = None;
    for (dir, source) in candidates {
        let Some(dir) = lexical_absolute(&dir) else {
            continue;
        };
        if !looks_like_install_dir(&dir) {
            continue;
        }
        let manifest = read_manifest(&dir);
        let version = manifest
            .as_ref()
            .map(|m| m.version.clone())
            .or_else(|| probe_version(&dir.join(APP_EXE)).ok());
        let legacy = manifest.is_none();
        let inst = Installation {
            install_dir: dir,
            manifest,
            version,
            legacy,
            source,
        };
        if !inst.legacy {
            return Some(inst);
        }
        if chosen.is_none() {
            chosen = Some(inst);
        }
    }
    chosen
}

/// Run `<exe> --version` and return the version parsed from `Luma Overlay X`.
pub fn probe_version(exe: &Path) -> Result<String, String> {
    if !exe.is_file() {
        return Err(format!("Файл приложения не найден: {}", exe.display()));
    }
    let output = run_command_with_timeout(exe, &["--version"], Duration::from_secs(10))?;
    if !output.status.success() {
        return Err(format!(
            "Приложение завершилось с кодом {:?} при проверке версии",
            output.status.code()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_version_output(&stdout).ok_or_else(|| {
        format!(
            "Не удалось определить версию приложения (вывод: {:?})",
            stdout.trim()
        )
    })
}

pub fn parse_version_output(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Luma Overlay ") {
            let v = rest.trim();
            if validate_version(v).is_ok() {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[cfg(windows)]
pub fn run_command_with_timeout(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    use std::os::windows::process::CommandExt;
    // GUI-subsystem binaries can still be captured through redirected pipes in Rust.
    let mut child = Command::new(exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Не удалось запустить {}: {e}", exe.display()))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => {
                return child
                    .wait_with_output()
                    .map_err(|e| format!("Ошибка ожидания процесса: {e}"));
            }
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "Превышен тайм-аут запуска {} ({} с)",
                        exe.display(),
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => return Err(format!("Ошибка ожидания процесса: {e}")),
        }
    }
}

#[cfg(not(windows))]
pub fn run_command_with_timeout(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut child = Command::new(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Не удалось запустить {}: {e}", exe.display()))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child.wait_with_output().map_err(|e| e.to_string());
            }
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Превышен тайм-аут запуска".into());
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Write a file atomically and durably: unique temp in the same directory,
/// `sync_all`, then rename over the destination.
pub fn write_file_atomic(path: &Path, bytes: &[u8], cancel: &AtomicBool) -> Result<(), String> {
    check_cancel(cancel).map_err(|e| e.message)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("Не удалось создать папку {}: {e}", parent.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{}.{}.tmp", std::process::id(), n));
    let result = (|| -> Result<(), String> {
        let mut f = File::create(&tmp)
            .map_err(|e| format!("Не удалось создать временный файл {}: {e}", tmp.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("Ошибка записи {}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("Ошибка сброса на диск {}: {e}", tmp.display()))?;
        drop(f);
        fs::rename(&tmp, path)
            .map_err(|e| format!("Не удалось заменить файл {}: {e}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn is_dangerous_root(path: &Path) -> bool {
    let Some(p) = lexical_absolute(path) else {
        return true;
    };
    let key = norm_key(&p);
    // A drive root (`C:\`), a UNC share root (`\\server\share`) or any path
    // without a final name component is never a valid install/data folder.
    if p.file_name().is_none()
        || !p
            .components()
            .any(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return true;
    }
    // Never allow deleting Windows, Program Files, ProgramData, a profile or
    // any of their ancestors (e.g. `C:\`, `C:\Users`, `%USERPROFILE%\AppData`).
    let mut protected: Vec<String> = Vec::new();
    for var in [
        "SystemRoot",
        "WINDIR",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        if let Some(v) = std::env::var_os(var) {
            if let Some(n) = lexical_absolute(Path::new(&v)) {
                protected.push(norm_key(&n));
            }
        }
    }
    // Well-known paths independent of the current environment.
    for fixed in [
        r"C:\Windows",
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        r"C:\ProgramData",
        r"C:\Users",
    ] {
        if let Some(n) = lexical_absolute(Path::new(fixed)) {
            protected.push(norm_key(&n));
        }
    }
    let prefix = format!("{key}\\");
    protected
        .iter()
        .any(|pk| pk == &key || pk.starts_with(&prefix))
}

/// Recursively remove `path` without following symlinks/reparse points. The
/// caller must have validated that the path belongs to the app installation or
/// one of its known data directories.
pub fn remove_tree_safe(path: &Path, cancel: &AtomicBool) -> Result<u64, String> {
    check_cancel(cancel).map_err(|e| e.message)?;
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("Нет доступа к {}: {e}", path.display())),
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        // Remove the link itself, never its target. On Windows directory
        // symlinks/junctions require RemoveDirectory.
        let res = fs::remove_file(path).or_else(|_| fs::remove_dir(path));
        return match res {
            Ok(()) => Ok(0),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(format!("Не удалось удалить ссылку {}: {e}", path.display())),
        };
    }
    if ft.is_dir() {
        let mut bytes = 0u64;
        let entries = fs::read_dir(path)
            .map_err(|e| format!("Не удалось прочитать папку {}: {e}", path.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("Ошибка чтения {}: {e}", path.display()))?;
            bytes = bytes.saturating_add(remove_tree_safe(&entry.path(), cancel)?);
        }
        fs::remove_dir(path)
            .map_err(|e| format!("Не удалось удалить папку {}: {e}", path.display()))?;
        Ok(bytes)
    } else {
        let len = meta.len();
        if let Err(first) = fs::remove_file(path) {
            // Clear read-only/hidden attributes and retry once.
            let mut perms = meta.permissions();
            if perms.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = fs::set_permissions(path, perms);
            }
            fs::remove_file(path)
                .map_err(|_| format!("Не удалось удалить файл {}: {first}", path.display()))?;
        }
        Ok(len)
    }
}

/// Restore `target` so it matches `backup` (used by rollback). Files that are
/// already byte-identical are left untouched: this both saves time and allows
/// rollback to succeed even if an unchanged file was locked or read-only and
/// caused the failed replacement. Extra files/dirs created after the backup
/// are removed, except the top-level `backups` directory.
pub fn restore_tree_from_backup(
    backup: &Path,
    target: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    use std::collections::BTreeSet;
    fn walk(base: &Path, dir: &Path, files: &mut BTreeSet<String>, dirs: &mut BTreeSet<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let Ok(rel) = path.strip_prefix(base) else {
                continue;
            };
            let key = norm_key(rel);
            if meta.is_dir() {
                dirs.insert(key);
                walk(base, &path, files, dirs);
            } else if meta.is_file() {
                files.insert(key);
            }
        }
    }
    let mut backup_files = BTreeSet::new();
    let mut backup_dirs = BTreeSet::new();
    walk(backup, backup, &mut backup_files, &mut backup_dirs);

    fs::create_dir_all(target).map_err(|e| {
        format!(
            "Не удалось открыть папку установки {}: {e}",
            target.display()
        )
    })?;

    // 1. Restore/replace files that differ or are missing.
    fn restore_files(
        backup: &Path,
        target: &Path,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        let mut done = 0u64;
        let total = dir_stats(backup).1.max(1);
        fn inner(
            backup: &Path,
            target: &Path,
            dir: &Path,
            cancel: &AtomicBool,
            done: &mut u64,
            total: u64,
            progress: &mut dyn FnMut(u64, u64),
        ) -> Result<(), String> {
            let entries = fs::read_dir(dir).map_err(|e| {
                format!(
                    "Не удалось прочитать резервную копию {}: {e}",
                    dir.display()
                )
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| e.to_string())?;
                check_cancel(cancel).map_err(|e| e.message)?;
                let src = entry.path();
                let meta = fs::symlink_metadata(&src).map_err(|e| e.to_string())?;
                if meta.file_type().is_symlink() {
                    continue;
                }
                let Ok(rel) = src.strip_prefix(backup) else {
                    continue;
                };
                let dst = target.join(rel);
                if meta.is_dir() {
                    fs::create_dir_all(&dst)
                        .map_err(|e| format!("Не удалось создать папку {}: {e}", dst.display()))?;
                    inner(backup, target, &src, cancel, done, total, progress)?;
                } else if meta.is_file() {
                    let mut same = false;
                    if let Ok(dm) = fs::metadata(&dst) {
                        if dm.is_file() && dm.len() == meta.len() {
                            if let (Ok(a), Ok(b)) = (
                                crate::hash::sha256_file(&src),
                                crate::hash::sha256_file(&dst),
                            ) {
                                same = a.eq_ignore_ascii_case(&b);
                            }
                        }
                    }
                    if !same {
                        if let Some(parent) = dst.parent() {
                            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        let bytes = fs::read(&src).map_err(|e| {
                            format!(
                                "Не удалось прочитать файл резервной копии {}: {e}",
                                src.display()
                            )
                        })?;
                        write_file_atomic(&dst, &bytes, cancel).map_err(|e| {
                            format!("Не удалось восстановить {}: {e}", dst.display())
                        })?;
                    }
                    *done = done.saturating_add(meta.len());
                    progress((*done).min(total), total);
                }
            }
            Ok(())
        }
        inner(backup, target, dir, cancel, &mut done, total, progress)
    }
    let mut restore_progress = |_: u64, _: u64| {};
    restore_files(backup, target, backup, cancel, &mut restore_progress)?;

    // 2. Remove files/dirs that did not exist at backup time.
    fn prune(
        target: &Path,
        dir: &Path,
        backup_files: &BTreeSet<String>,
        backup_dirs: &BTreeSet<String>,
        is_root: bool,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        check_cancel(cancel).map_err(|e| e.message)?;
        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return Ok(()),
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if is_root
                && entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(BACKUP_DIR_NAME)
            {
                continue;
            }
            let Ok(rel) = path.strip_prefix(target) else {
                continue;
            };
            let key = norm_key(rel);
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                let _ = remove_tree_safe(&path, cancel);
                continue;
            }
            if meta.is_dir() {
                prune(target, &path, backup_files, backup_dirs, false, cancel)?;
                if !backup_dirs.contains(&key) {
                    // Remove only if now empty; unknown user files are preserved.
                    let _ = fs::remove_dir(&path);
                }
            } else if !backup_files.contains(&key) {
                remove_tree_safe(&path, cancel)?;
            }
        }
        Ok(())
    }
    prune(target, target, &backup_files, &backup_dirs, true, cancel)?;
    Ok(())
}

pub fn dir_stats(path: &Path) -> (u64, u64) {
    fn walk(path: &Path, files: &mut u64, bytes: &mut u64) {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return;
        };
        if meta.file_type().is_symlink() {
            return;
        }
        if meta.is_dir() {
            let Ok(entries) = fs::read_dir(path) else {
                return;
            };
            for e in entries.flatten() {
                walk(&e.path(), files, bytes);
            }
        } else if meta.is_file() {
            *files += 1;
            *bytes = bytes.saturating_add(meta.len());
        }
    }
    let mut files = 0;
    let mut bytes = 0;
    walk(path, &mut files, &mut bytes);
    (files, bytes)
}

#[derive(Clone, Debug, Default)]
pub struct CopyStats {
    pub files: u64,
    pub bytes: u64,
}

/// Copy a directory tree (used for backups). Symlinks/reparse points are
/// skipped so a backup cannot escape or loop.
pub fn copy_tree(
    src: &Path,
    dst: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<CopyStats, String> {
    let (total_files, total_bytes) = dir_stats(src);
    let mut stats = CopyStats::default();
    let _ = total_files;
    fn walk(
        src: &Path,
        dst: &Path,
        cancel: &AtomicBool,
        stats: &mut CopyStats,
        total_bytes: u64,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        check_cancel(cancel).map_err(|e| e.message)?;
        let meta = fs::symlink_metadata(src)
            .map_err(|e| format!("Нет доступа к {}: {e}", src.display()))?;
        if meta.file_type().is_symlink() {
            return Ok(());
        }
        if meta.is_dir() {
            fs::create_dir_all(dst)
                .map_err(|e| format!("Не удалось создать папку {}: {e}", dst.display()))?;
            for entry in fs::read_dir(src)
                .map_err(|e| format!("Не удалось прочитать {}: {e}", src.display()))?
            {
                let entry = entry.map_err(|e| format!("Ошибка чтения {}: {e}", src.display()))?;
                walk(
                    &entry.path(),
                    &dst.join(entry.file_name()),
                    cancel,
                    stats,
                    total_bytes,
                    progress,
                )?;
            }
        } else if meta.is_file() {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Не удалось создать папку {}: {e}", parent.display()))?;
            }
            fs::copy(src, dst)
                .map_err(|e| format!("Не удалось скопировать {}: {e}", src.display()))?;
            stats.files += 1;
            stats.bytes = stats.bytes.saturating_add(meta.len());
            progress(stats.bytes.min(total_bytes), total_bytes.max(1));
        }
        Ok(())
    }
    walk(src, dst, cancel, &mut stats, total_bytes, progress)?;
    Ok(stats)
}

/// Create a uniquely named directory using an atomic `create_dir` plus a
/// random suffix. Never reuses an existing directory (no check-then-create
/// race) so a pre-created folder or junction cannot hijack a backup path.
pub fn unique_dir(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(parent)
        .map_err(|e| format!("Не удалось создать папку {}: {e}", parent.display()))?;
    let stamp = crate::logger::local_compact_stamp();
    for n in 0..100u32 {
        let rand = crate::crypto::random_hex(4);
        let name = if n == 0 {
            format!("{prefix}-{stamp}-{rand}")
        } else {
            format!("{prefix}-{stamp}-{rand}-{n}")
        };
        let candidate = parent.join(name);
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Не удалось создать папку {}: {e}",
                    candidate.display()
                ))
            }
        }
    }
    Err("Не удалось подобрать уникальное имя резервной копии".into())
}

/// Keep only the newest `keep` backup folders under `<install_dir>\backups`.
/// Called after a successful install/update; failures are ignored (cleanup is
/// best-effort and never affects the committed operation).
pub fn prune_backups(install_dir: &Path, keep: usize) {
    let backups = install_dir.join(BACKUP_DIR_NAME);
    let Ok(entries) = fs::read_dir(&backups) else {
        return;
    };
    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| {
            (
                e.file_name().to_string_lossy().to_ascii_lowercase(),
                e.path(),
            )
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    if dirs.len() <= keep {
        return;
    }
    let remove_count = dirs.len() - keep;
    let cancel = AtomicBool::new(false);
    for (_, path) in dirs.into_iter().take(remove_count) {
        let _ = remove_tree_safe(&path, &cancel);
    }
}

/// Truncate a string to at most `max_chars` characters on a UTF-8 char
/// boundary, appending an ellipsis when something was cut.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if out.len() < s.len() {
        out.push('…');
    }
    out
}

/// Cross-process single-instance lock (`Local\LumaOverlaySetup`). Held for the
/// duration of INSTALL / UPDATE / UNINSTALL so two operations never interleave
/// backup, file replacement, registry and shortcut changes.
pub struct InstanceLock {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[allow(unused_variables)]
pub fn acquire_instance_lock(sandbox: Option<&Path>) -> Result<InstanceLock, String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        let name = match sandbox {
            Some(root) => format!(
                "Local\\LumaOverlaySetup-{}",
                &crate::hash::sha256_hex(norm_key(root).as_bytes())[..16]
            ),
            None => "Local\\LumaOverlaySetup".to_string(),
        };
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
            .map_err(|e| format!("Не удалось создать блокировку экземпляра: {e}"))?;
        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(
                "Другая операция Luma Overlay (установка, обновление или удаление) уже выполняется"
                    .into(),
            );
        }
        Ok(InstanceLock { handle })
    }
    #[cfg(not(windows))]
    {
        Ok(InstanceLock {})
    }
}

pub fn validate_install_target(target: &Path) -> Result<(), String> {
    let Some(p) = lexical_absolute(target) else {
        return Err("Некорректный путь установки".into());
    };
    if is_dangerous_root(&p) {
        return Err(format!("Небезопасный путь установки: {}", p.display()));
    }
    if p.file_name().is_none() {
        return Err("Путь установки не указывает на папку".into());
    }
    // Only the product's own folder name (or the sandbox's `install` folder)
    // is accepted; custom `--dir` targets cannot point at arbitrary folders.
    crate::paths::validate_safe_dir_name(&p)?;
    if p.exists() {
        if !p.is_dir() {
            return Err(format!("Путь установки занят файлом: {}", p.display()));
        }
        let non_empty = fs::read_dir(&p)
            .map(|mut it| it.next().is_some())
            .unwrap_or(false);
        if non_empty && !looks_like_install_dir(&p) {
            // Allow an empty custom directory; refuse to overwrite arbitrary data.
            let has_manifest = read_manifest(&p).is_some();
            if !has_manifest {
                return Err(format!(
                    "Папка {} уже существует и не является установкой Luma Overlay; выберите другую папку",
                    p.display()
                ));
            }
        }
    }
    Ok(())
}

/// Backup the entire install directory (excluding `backups/`) and return the
/// backup path. Used before install-over-existing and before update.
pub fn backup_install_dir(
    install_dir: &Path,
    kind: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, String> {
    let backups = install_dir.join(crate::paths::BACKUP_DIR_NAME);
    let dest = unique_dir(&backups, kind)?;
    let total = dir_stats(install_dir).1;
    let mut files = 0u64;
    let mut bytes = 0u64;
    #[allow(clippy::too_many_arguments)]
    fn walk(
        src: &Path,
        dst: &Path,
        skip_backups: bool,
        cancel: &AtomicBool,
        total: u64,
        files: &mut u64,
        bytes: &mut u64,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        check_cancel(cancel).map_err(|e| e.message)?;
        let meta = fs::symlink_metadata(src)
            .map_err(|e| format!("Нет доступа к {}: {e}", src.display()))?;
        if meta.file_type().is_symlink() {
            return Ok(());
        }
        if meta.is_dir() {
            fs::create_dir_all(dst)
                .map_err(|e| format!("Не удалось создать папку резервной копии: {e}"))?;
            for entry in fs::read_dir(src)
                .map_err(|e| format!("Не удалось прочитать {}: {e}", src.display()))?
            {
                let entry = entry.map_err(|e| e.to_string())?;
                if skip_backups
                    && entry
                        .file_name()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(crate::paths::BACKUP_DIR_NAME)
                {
                    continue;
                }
                walk(
                    &entry.path(),
                    &dst.join(entry.file_name()),
                    false,
                    cancel,
                    total,
                    files,
                    bytes,
                    progress,
                )?;
            }
        } else if meta.is_file() {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::copy(src, dst).map_err(|e| format!("Копирование {}: {e}", src.display()))?;
            *files += 1;
            *bytes = bytes.saturating_add(meta.len());
            progress((*bytes).min(total), total.max(1));
        }
        Ok(())
    }
    walk(
        install_dir,
        &dest,
        true,
        cancel,
        total,
        &mut files,
        &mut bytes,
        progress,
    )?;
    Ok(dest)
}

/// Verify installed files against a manifest (presence, size, SHA-256).
pub fn verify_manifest_files(
    install_dir: &Path,
    manifest: &InstallManifest,
    cancel: &AtomicBool,
) -> Result<(), String> {
    for f in &manifest.files {
        check_cancel(cancel).map_err(|e| e.message)?;
        let path = install_dir.join(&f.path);
        let meta = fs::metadata(&path)
            .map_err(|_| format!("Отсутствует установленный файл {}", f.path))?;
        if !meta.is_file() {
            return Err(format!("{} не является файлом", f.path));
        }
        if meta.len() != f.size {
            return Err(format!(
                "Размер {} не совпадает (ожидалось {}, фактически {})",
                f.path,
                f.size,
                meta.len()
            ));
        }
        let actual = crate::hash::sha256_file_cancellable(&path, cancel)
            .map_err(|e| format!("Не удалось проверить {}: {e}", f.path))?;
        if !actual.eq_ignore_ascii_case(&f.sha256) {
            return Err(format!(
                "Контрольная сумма {} не совпадает (повреждение файла)",
                f.path
            ));
        }
    }
    Ok(())
}

pub fn launch_eyebrow(path: &Path) {
    // No-op placeholder kept private; launching uses launch_detached below.
    let _ = path;
}

pub fn launch_detached(exe: &Path, args: &[&str]) -> Result<(), String> {
    Command::new(exe)
        .args(args)
        .current_dir(exe.parent().unwrap_or_else(|| Path::new(".")))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Не удалось запустить {}: {e}", exe.display()))
}

pub fn current_exe_path() -> Result<PathBuf, String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("Не удалось определить путь exe: {e}"))?;
    Ok(crate::paths::strip_verbatim(
        &fs::canonicalize(&exe).unwrap_or(exe),
    ))
}

/// Is the current executable located inside the install directory?
pub fn running_from_install_dir(install_dir: &Path) -> bool {
    current_exe_path()
        .map(|p| path_within(&p, install_dir))
        .unwrap_or(false)
}

pub fn log_environment(rep: &mut Reporter<'_, '_>, env: &Env, registry: &RegistryStore) {
    rep.log(format!(
        "Режим: {}",
        if env.is_sandbox() {
            "песочница (sandbox)"
        } else {
            "установленная система"
        }
    ));
    rep.log(format!(
        "Папка установки по умолчанию: {}",
        env.default_install_dir.display()
    ));
    rep.log(format!(
        "Реестр: {}",
        if registry.is_sandbox() {
            "файл песочницы"
        } else {
            "HKCU"
        }
    ));
    rep.log(format!("Roaming: {}", env.roaming_root.display()));
    rep.log(format!("Local: {}", env.local_root.display()));
    rep.log(format!("Temp: {}", env.temp_dir.display()));
}

pub fn uninstall_entry_for(
    install_dir: &Path,
    version: &str,
    manifest: Option<&InstallManifest>,
) -> UninstallEntry {
    let size_bytes = manifest.map(|m| m.total_bytes()).unwrap_or(0);
    let kb = size_bytes.div_ceil(1024).min(u32::MAX as u64) as u32;
    UninstallEntry::new(
        version,
        install_dir,
        kb,
        &crate::logger::local_compact_date(),
    )
}

pub fn read_file_limited(path: &Path, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Нет доступа к {}: {e}", path.display()))?;
    if meta.len() > limit {
        return Err(format!(
            "Файл {} слишком большой ({} байт; лимит {})",
            path.display(),
            meta.len(),
            limit
        ));
    }
    let mut f =
        File::open(path).map_err(|e| format!("Не удалось открыть {}: {e}", path.display()))?;
    // Modest initial allocation; the size is enforced while reading so a file
    // that grows or is swapped for a reparse target cannot bypass the limit.
    let mut out = Vec::with_capacity(meta.len().min(1024 * 1024) as usize);
    let mut buf = [0u8; 64 * 1024];
    loop {
        check_cancel(cancel).map_err(|e| e.message)?;
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) as u64 > limit {
            return Err(format!(
                "Файл {} превысил лимит {} байт во время чтения",
                path.display(),
                limit
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

pub fn ensure_fresh_error_log_path(env: &Env, preferred: &Path) -> (PathBuf, PathBuf) {
    (preferred.to_path_buf(), env.log_fallback("operation"))
}

pub fn op_error_with_log(mut err: OpError, log: &Path) -> OpError {
    if err.log_file.is_none() {
        err.log_file = Some(log.to_path_buf());
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "luma-common-{tag}-{}-{}",
            std::process::id(),
            crate::logger::now_unix_ms()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn looks_like_install_dir_requires_valid_manifest_or_exact_legacy_layout() {
        // A folder with only luma-overlay.exe is NOT an installation.
        let dir = temp_dir("looks-exe-only");
        fs::write(dir.join(APP_EXE), b"MZ-portable").unwrap();
        assert!(!looks_like_install_dir(&dir));
        // Adding a manifest with a mismatching hash does not help.
        let manifest = InstallManifest::new(
            "1.0.1",
            &"0".repeat(64),
            11,
            vec![PackageFile {
                path: APP_EXE.into(),
                size: 11,
                sha256: "0".repeat(64),
            }],
        );
        fs::write(
            dir.join(MANIFEST_FILE),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
        assert!(!looks_like_install_dir(&dir));
        // Corrupted file bytes invalidate the manifest.
        let manifest = InstallManifest::new(
            "1.0.1",
            &"0".repeat(64),
            11,
            vec![PackageFile {
                path: APP_EXE.into(),
                size: 11,
                sha256: crate::hash::sha256_hex(b"MZ-portable"),
            }],
        );
        fs::write(
            dir.join(MANIFEST_FILE),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
        assert!(looks_like_install_dir(&dir));
        fs::write(dir.join(APP_EXE), b"MZ-tampered").unwrap();
        assert!(!looks_like_install_dir(&dir));

        // Exact legacy NSIS layout requires all four files.
        let legacy = temp_dir("looks-legacy");
        fs::write(legacy.join(APP_EXE), b"MZ").unwrap();
        fs::write(legacy.join(LEGACY_UNINSTALL_EXE), b"un").unwrap();
        fs::write(legacy.join(LEGACY_OLD_EXE), b"old").unwrap();
        assert!(!looks_like_install_dir(&legacy));
        fs::write(legacy.join("LICENSE"), b"MIT").unwrap();
        assert!(looks_like_install_dir(&legacy));

        // Dangerous roots are never install dirs even with a valid manifest.
        #[cfg(windows)]
        assert!(!looks_like_install_dir(Path::new(r"C:\")));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&legacy);
    }

    #[test]
    fn read_file_limited_enforces_limit_while_reading() {
        let dir = temp_dir("limited");
        let f = dir.join("data.bin");
        fs::write(&f, vec![1u8; 4096]).unwrap();
        let cancel = AtomicBool::new(false);
        assert!(read_file_limited(&f, 4096, &cancel).is_ok());
        let err = read_file_limited(&f, 4095, &cancel).unwrap_err();
        assert!(err.contains("слишком большой") || err.contains("превысил"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn utf8_truncation_never_panics() {
        // Byte 800 lands inside a multi-byte Cyrillic character here.
        let s = "Я".repeat(500);
        let t = truncate_chars(&s, 800);
        assert!(t.chars().count() <= 801);
        assert!(t.starts_with("ЯЯ"));
        let mut line = format!("prefix{}", "ж".repeat(300));
        line = truncate_chars(&line, 800);
        assert!(line.chars().count() <= 801);
    }

    #[test]
    fn unique_dir_uses_random_suffixes() {
        let dir = temp_dir("unique");
        let a = unique_dir(&dir, "update").unwrap();
        let b = unique_dir(&dir, "update").unwrap();
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
        let _ = fs::remove_dir_all(&dir);
    }
}
