//! Full uninstall flow with component detection, optional user-data backup,
//! strict safety validation, removal of files/registry/shortcuts/cache and
//! post-removal verification. Also supports relocating a running copy of
//! `UNINSTALL.exe` out of the installation directory so it can be deleted.

use crate::common::{
    acquire_instance_lock, copy_tree, current_exe_path, detect_installation, dir_stats,
    is_dangerous_root, looks_like_install_dir, read_manifest, remove_tree_safe, unique_dir,
    unquote,
};
use crate::logger::{check_cancel, now_unix_ms, OpError, OpEvent, Reporter};
use crate::paths::{
    lexical_absolute, norm_key, parse_executable_from_command, path_within, same_path,
    validate_safe_dir_name, Env, APP_EXE, BACKUP_DIR_NAME, LEGACY_OLD_EXE, LEGACY_UNINSTALL_EXE,
    MANIFEST_FILE, PRODUCT, UNINSTALL_EXE, UPDATE_EXE,
};
use crate::registry::RegistryStore;
use crate::shortcuts::{candidate_shortcut_paths, read_shortcut_target, remove_owned_shortcut};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct UninstallOptions {
    pub env: Env,
    pub registry: RegistryStore,
    /// Backup user data (settings/sessions/logs) before deleting it.
    pub backup_user_data: bool,
    /// Optional explicit installation directory. Unlike detected directories it
    /// must still pass the strict installation validation (`looks_like_install_dir`)
    /// and safe directory name checks.
    pub install_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UninstallOutcome {
    pub was_installed: bool,
    pub version: Option<String>,
    pub install_dir: Option<String>,
    pub removed_files: u64,
    pub freed_bytes: u64,
    pub backup_dir: Option<String>,
    pub removed_registry: Vec<String>,
    pub removed_shortcuts: Vec<String>,
    pub removed_data_dirs: Vec<String>,
    /// Files that were locked and scheduled for deletion on the next reboot.
    pub pending_reboot: Vec<String>,
    pub verified_clean: bool,
    pub log_file: String,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
struct DetectedComponents {
    install_dirs: Vec<PathBuf>,
    registry_keys: Vec<String>,
    shortcuts: Vec<PathBuf>,
    data_dirs: Vec<PathBuf>,
    temp_dirs: Vec<PathBuf>,
}

/// Test whether a directory is one of the app's own data directories. Used
/// before deletion; only exact expected names under validated parents pass.
fn safe_data_dir(dir: &Path, expected_parent: &Path, expected_name: &str) -> bool {
    let Some(abs) = lexical_absolute(dir) else {
        return false;
    };
    let Some(parent) = lexical_absolute(expected_parent) else {
        return false;
    };
    let name_ok = abs
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case(expected_name))
        .unwrap_or(false);
    let parent_ok = abs
        .parent()
        .map(|p| norm_key(p) == norm_key(&parent))
        .unwrap_or(false);
    name_ok && parent_ok && !is_dangerous_root(&abs)
}

/// An installation directory is only ever accepted when it is a verified Luma
/// Overlay installation with the product's own folder name.
fn is_valid_install_dir(dir: &Path) -> bool {
    validate_safe_dir_name(dir).is_ok() && looks_like_install_dir(dir) && !is_dangerous_root(dir)
}

fn push_install_dir(list: &mut Vec<PathBuf>, dir: &Path) {
    if let Some(abs) = lexical_absolute(dir) {
        if !is_dangerous_root(&abs) && !list.iter().any(|d| same_path(d, &abs)) {
            list.push(abs);
        }
    }
}

/// Collect all components belonging to Luma Overlay using registry, known
/// shortcuts and fixed data locations. Read-only.
fn detect_components(
    env: &Env,
    registry: &RegistryStore,
    explicit_dir: Option<&Path>,
) -> DetectedComponents {
    let mut c = DetectedComponents::default();
    if let Some(dir) = explicit_dir {
        push_install_dir(&mut c.install_dirs, dir);
    }
    if let Some(inst) = detect_installation(env, registry) {
        push_install_dir(&mut c.install_dirs, &inst.install_dir);
    }
    if let Some(entry) = registry.read_uninstall() {
        let raw = unquote(&entry.install_location);
        if !raw.is_empty() {
            push_install_dir(&mut c.install_dirs, Path::new(&raw));
        }
    }
    for (key, entry) in registry.find_uninstall_entries() {
        let raw = unquote(&entry.install_location);
        if !raw.is_empty() {
            let p = PathBuf::from(raw);
            if is_valid_install_dir(&p) || entry.display_name.eq_ignore_ascii_case(PRODUCT) {
                push_install_dir(&mut c.install_dirs, &p);
            }
        }
        if !c.registry_keys.contains(&key) {
            c.registry_keys.push(key);
        }
    }
    if c.install_dirs.is_empty() && looks_like_install_dir(&env.default_install_dir) {
        push_install_dir(&mut c.install_dirs, &env.default_install_dir);
    }

    // Keep only directories that genuinely are our installation: valid
    // manifest/legacy layout, safe folder name, not a dangerous root. This is
    // the central protection against deleting unrelated folders.
    let valid_install_dirs: Vec<PathBuf> = c
        .install_dirs
        .iter()
        .filter(|d| is_valid_install_dir(d))
        .cloned()
        .collect();
    c.install_dirs = valid_install_dirs;

    // Shortcuts: our known paths plus any .lnk targeting a detected install dir.
    let mut shortcut_paths: Vec<PathBuf> = candidate_shortcut_paths(env)
        .into_iter()
        .filter(|p| p.is_file())
        .collect();
    for dir in &c.install_dirs {
        for s in crate::shortcuts::detect_shortcuts(env, dir) {
            if !shortcut_paths.contains(&s.path) {
                shortcut_paths.push(s.path);
            }
        }
    }
    c.shortcuts = shortcut_paths;

    // Known user data / cache directories.
    let roaming_app = env.app_roaming_dir();
    let local_app = env.app_local_dir();
    let webview_parent = env.webview_data_parent();
    if safe_data_dir(&roaming_app, &env.app_roaming_parent(), PRODUCT) && roaming_app.exists() {
        c.data_dirs.push(roaming_app);
    }
    if safe_data_dir(&local_app, &env.app_local_parent(), PRODUCT) && local_app.exists() {
        c.data_dirs.push(local_app);
    }
    if safe_data_dir(&webview_parent, &env.local_root, "com.luma.overlay")
        && webview_parent.exists()
    {
        c.data_dirs.push(webview_parent);
    }
    let temp_logs = env.temp_dir.join("LumaOverlay-logs");
    if safe_data_dir(&temp_logs, &env.temp_dir, "LumaOverlay-logs") && temp_logs.exists() {
        c.temp_dirs.push(temp_logs);
    }
    c
}

/// Copy user data directories into a timestamped backup folder under
/// Documents\Luma Overlay Backups. Returns the backup directory.
fn backup_user_data(
    env: &Env,
    install_dirs: &[PathBuf],
    data_dirs: &[PathBuf],
    cancel: &AtomicBool,
    rep: &mut Reporter<'_, '_>,
) -> Result<Option<PathBuf>, String> {
    let has_roaming = data_dirs
        .iter()
        .any(|d| same_path(d, &env.app_roaming_dir()));
    let has_local = data_dirs.iter().any(|d| same_path(d, &env.app_local_dir()));
    if !has_roaming && !has_local {
        rep.log("Резервная копия данных: пользовательские данные не найдены, копировать нечего");
        return Ok(None);
    }
    let dest = unique_dir(&env.backup_root, "uninstall")?;
    let mut copied_any = false;
    let mut manifest = serde_json::json!({
        "product": PRODUCT,
        "created_at_unix_ms": now_unix_ms(),
        "source_roaming": env.app_roaming_dir().display().to_string(),
        "source_local": env.app_local_dir().display().to_string(),
    });
    if has_roaming {
        let src = env.app_roaming_dir();
        let dst = dest.join("Roaming").join("Luma Overlay");
        let stats = {
            let mut progress = |done: u64, total: u64| {
                let pct = 8.0 + 17.0 * (done as f32 / total.max(1) as f32);
                rep.progress(
                    pct,
                    "Резервная копия данных",
                    "Сохранение настроек и пользовательских файлов…",
                );
            };
            copy_tree(&src, &dst, cancel, &mut progress)
                .map_err(|e| format!("Не удалось сохранить настройки из {}: {e}", src.display()))?
        };
        rep.log(format!(
            "Сохранено настроек: {} файлов ({}) → {}",
            stats.files,
            crate::logger::format_bytes(stats.bytes),
            dst.display()
        ));
        manifest["roaming_files"] = serde_json::json!(stats.files);
        copied_any |= stats.files > 0;
    }
    if has_local {
        let src = env.app_local_dir();
        let dst = dest.join("Local").join("Luma Overlay");
        let stats = {
            let mut progress = |done: u64, total: u64| {
                let pct = 8.0 + 17.0 * (done as f32 / total.max(1) as f32);
                rep.progress(
                    pct,
                    "Резервная копия данных",
                    "Сохранение локальных данных приложения…",
                );
            };
            copy_tree(&src, &dst, cancel, &mut progress)
                .map_err(|e| format!("Не удалось сохранить данные из {}: {e}", src.display()))?
        };
        rep.log(format!(
            "Сохранено локальных данных: {} файлов ({}) → {}",
            stats.files,
            crate::logger::format_bytes(stats.bytes),
            dst.display()
        ));
        manifest["local_files"] = serde_json::json!(stats.files);
        copied_any |= stats.files > 0;
    }
    manifest["copied_any_data"] = serde_json::json!(copied_any);
    let manifest_path = dest.join("backup-manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest)
            .unwrap_or_default()
            .as_bytes(),
    )
    .map_err(|e| format!("Не удалось записать описание резервной копии: {e}"))?;
    // If neither data directory contained any files, keep the manifest-only
    // directory anyway (clearly labelled) so the user sees where backups go.
    let _ = install_dirs;
    rep.log(format!(
        "Резервная копия пользовательских данных: {}",
        dest.display()
    ));
    Ok(Some(dest))
}

/// Delete `path` or, when it is locked, schedule the deletion for the next
/// reboot. Returns true when the file is gone or successfully scheduled.
#[allow(clippy::permissions_set_readonly_false)]
fn delete_or_schedule(path: &Path) -> bool {
    match fs::remove_file(path) {
        Ok(()) => return true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => {}
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.permissions().readonly() {
            let mut perms = meta.permissions();
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
            if fs::remove_file(path).is_ok() {
                return true;
            }
        }
    }
    schedule_move_delay_until_reboot(path)
}

fn schedule_move_delay_until_reboot(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            MoveFileExW(
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                MOVEFILE_DELAY_UNTIL_REBOOT,
            )
            .is_ok()
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Recursively schedule everything under `path` for deletion on reboot.
/// Returns true when no unscheduled regular file remains.
fn schedule_tree_on_reboot(path: &Path, pending: &mut Vec<PathBuf>) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return true;
    };
    if meta.file_type().is_symlink() {
        let _ = fs::remove_file(path).or_else(|_| fs::remove_dir(path));
        return !path.exists();
    }
    if meta.is_dir() {
        let mut all_ok = true;
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                if !schedule_tree_on_reboot(&entry.path(), pending) {
                    all_ok = false;
                }
            }
        }
        let _ = fs::remove_dir(path);
        all_ok
    } else if delete_or_schedule(path) {
        if path.exists() {
            pending.push(path.to_path_buf());
        }
        true
    } else {
        false
    }
}

/// Remove a directory tree with a few retries (locked files often unlock
/// shortly after a process exits) and a delayed-delete fallback on reboot.
/// Returns `(freed_bytes, pending_reboot_files)`.
fn remove_tree_with_retry(path: &Path, cancel: &AtomicBool) -> Result<(u64, Vec<PathBuf>), String> {
    let mut last_err = String::new();
    for attempt in 0..4u64 {
        match remove_tree_safe(path, cancel) {
            Ok(bytes) => return Ok((bytes, Vec::new())),
            Err(e) => {
                last_err = e;
                std::thread::sleep(Duration::from_millis(150 * (attempt + 1)));
            }
        }
    }
    let mut pending = Vec::new();
    if schedule_tree_on_reboot(path, &mut pending) {
        // Pending files still occupy disk until reboot; report them.
        Ok((0, pending))
    } else {
        Err(last_err)
    }
}

/// Does `dir` still contain files that are neither gone nor scheduled for
/// deletion on reboot?
fn has_unmanaged_leftovers(dir: &Path, pending: &[PathBuf]) -> bool {
    fn walk(dir: &Path, pending_norm: &[String]) -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return dir.exists();
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                return true;
            }
            if meta.is_dir() {
                if walk(&p, pending_norm) {
                    return true;
                }
            } else if !pending_norm.contains(&norm_key(&p)) {
                return true;
            }
        }
        false
    }
    if !dir.exists() {
        return false;
    }
    let pending_norm: Vec<String> = pending.iter().map(|p| norm_key(p)).collect();
    walk(dir, &pending_norm)
}

/// Remove only the files/directories managed by Luma Overlay from an
/// installation folder. User files that happen to live in the same folder are
/// preserved; the folder itself is removed only when it becomes empty.
fn remove_install_dir_contents(
    dir: &Path,
    cancel: &AtomicBool,
    pending: &mut Vec<PathBuf>,
) -> Result<u64, String> {
    let manifest = read_manifest(dir);
    let mut managed: Vec<String> = Vec::new();
    if let Some(m) = &manifest {
        for f in &m.files {
            if crate::package::file_allowed(&f.path) {
                managed.push(f.path.clone());
            }
        }
    }
    for name in [
        APP_EXE,
        UNINSTALL_EXE,
        UPDATE_EXE,
        LEGACY_UNINSTALL_EXE,
        LEGACY_OLD_EXE,
        "LICENSE",
        "THIRD_PARTY_NOTICES.md",
        "README.md",
        MANIFEST_FILE,
    ] {
        if !managed.iter().any(|m| m.eq_ignore_ascii_case(name)) {
            managed.push(name.to_string());
        }
    }
    let mut freed = 0u64;
    for name in &managed {
        let p = dir.join(name);
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.is_dir() {
            continue;
        }
        let len = meta.len();
        if !delete_or_schedule(&p) {
            return Err(format!("Не удалось удалить файл {}", p.display()));
        }
        if fs::symlink_metadata(&p).is_ok() {
            pending.push(p);
        } else {
            freed = freed.saturating_add(len);
        }
    }
    // Own subdirectories created by the installer/updater.
    for sub in ["logs", BACKUP_DIR_NAME] {
        let p = dir.join(sub);
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                match remove_tree_with_retry(&p, cancel) {
                    Ok((bytes, mut more)) => {
                        freed = freed.saturating_add(bytes);
                        pending.append(&mut more);
                    }
                    Err(e) => return Err(e),
                }
            }
        }
    }
    // Remove the folder only if nothing (no user files) remains in it.
    if !has_unmanaged_leftovers(dir, pending) {
        let _ = fs::remove_dir(dir);
    }
    Ok(freed)
}

pub fn run_uninstall<'b>(
    opts: &UninstallOptions,
    cancel: &AtomicBool,
    sink: &mut (dyn FnMut(OpEvent) + 'b),
) -> Result<UninstallOutcome, OpError> {
    let log_tmp = opts.env.uninstall_log();
    let mut rep = Reporter::open(sink, log_tmp.clone(), log_tmp.clone());
    let result = run_uninstall_inner(opts, cancel, &mut rep);
    if let Err(mut err) = result {
        if err.log_file.is_none() {
            err.log_file = Some(rep.log_path().to_path_buf());
        }
        return Err(err);
    }
    result
}

fn run_uninstall_inner(
    opts: &UninstallOptions,
    cancel: &AtomicBool,
    rep: &mut Reporter<'_, '_>,
) -> Result<UninstallOutcome, OpError> {
    let env = &opts.env;
    let registry = &opts.registry;
    let _lock = acquire_instance_lock(env.sandbox.as_deref())
        .map_err(|e| OpError::new("Операция уже выполняется").detail(e))?;
    rep.log(format!(
        "Начало удаления Luma Overlay; режим: {}",
        if env.is_sandbox() {
            "песочница"
        } else {
            "система"
        }
    ));
    rep.log(format!("Журнал: {}", rep.log_path().display()));
    rep.progress(
        1.0,
        "Обнаружение компонентов",
        "Поиск файлов, ярлыков, записей реестра и данных…",
    );

    let comps = detect_components(env, registry, opts.install_dir.as_deref());
    let was_installed = !comps.install_dirs.is_empty();
    for d in &comps.install_dirs {
        let (files, bytes) = dir_stats(d);
        rep.log(format!(
            "Найдена установка: {} (файлов {files}, {})",
            d.display(),
            crate::logger::format_bytes(bytes)
        ));
    }
    for k in &comps.registry_keys {
        rep.log(format!("Найдена запись реестра: {}", k));
    }
    if let Some(run) = registry.read_run() {
        let points_to_install = parse_executable_from_command(&run)
            .map(|p| comps.install_dirs.iter().any(|d| path_within(&p, d)))
            .unwrap_or(false);
        rep.log(format!(
            "Автозапуск: {run} ({})",
            if points_to_install {
                "относится к установке"
            } else {
                "не относится к установке — не будет изменён"
            }
        ));
    }
    for s in &comps.shortcuts {
        let target = read_shortcut_target(s);
        let owned = target
            .as_ref()
            .map(|t| comps.install_dirs.iter().any(|d| path_within(t, d)))
            .unwrap_or(false);
        rep.log(format!(
            "Ярлык: {} → {} ({})",
            s.display(),
            target
                .as_ref()
                .map(|t| t.display().to_string())
                .unwrap_or_else(|| "цель не определена".into()),
            if owned {
                "будет удалён"
            } else {
                "не относится к установке — останется"
            }
        ));
    }
    for d in comps.data_dirs.iter().chain(comps.temp_dirs.iter()) {
        let (files, bytes) = dir_stats(d);
        rep.log(format!(
            "Данные/кэш: {} (файлов {files}, {})",
            d.display(),
            crate::logger::format_bytes(bytes)
        ));
    }
    let explicit_missing = opts
        .install_dir
        .as_ref()
        .map(|d| !comps.install_dirs.iter().any(|x| same_path(x, d)))
        .unwrap_or(false);
    if explicit_missing {
        return Err(OpError::new("Указанная папка не является установкой Luma Overlay")
            .detail(
                "Удаление отменено в целях безопасности: в папке нет действительной установки Luma Overlay (install-manifest.json с совпадающими хэшами или точный legacy-layout)."
                    .to_string(),
            ));
    }
    if !was_installed
        && comps.registry_keys.is_empty()
        && comps.shortcuts.is_empty()
        && comps.data_dirs.is_empty()
        && comps.temp_dirs.is_empty()
    {
        // Nothing to remove and no explicit install dir: clean idempotent result.
        let message = "Luma Overlay не обнаружена — удаление не требуется".to_string();
        rep.log(&message);
        rep.progress(100.0, "Удаление не требуется", &message);
        return Ok(UninstallOutcome {
            was_installed: false,
            version: None,
            install_dir: None,
            removed_files: 0,
            freed_bytes: 0,
            backup_dir: None,
            removed_registry: Vec::new(),
            removed_shortcuts: Vec::new(),
            removed_data_dirs: Vec::new(),
            pending_reboot: Vec::new(),
            verified_clean: true,
            log_file: rep.log_path().display().to_string(),
            message,
        });
    }
    check_cancel(cancel)?;

    let detected = detect_installation(env, registry);
    let version = detected.as_ref().and_then(|i| i.version.clone());
    let primary_install_dir = comps
        .install_dirs
        .first()
        .cloned()
        .or_else(|| detected.as_ref().map(|i| i.install_dir.clone()));

    // Extra guard for every install dir: must be an actual Luma installation
    // with a safe folder name.
    for d in &comps.install_dirs {
        if !looks_like_install_dir(d) {
            return Err(OpError::new(
                "Обнаружена подозрительная папка установки — удаление отменено",
            )
            .detail(d.display().to_string()));
        }
        validate_safe_dir_name(d).map_err(|e| {
            OpError::new("Небезопасное имя папки установки — удаление отменено").detail(e)
        })?;
        if is_dangerous_root(d) {
            return Err(
                OpError::new("Небезопасный путь установки — удаление отменено")
                    .detail(d.display().to_string()),
            );
        }
    }

    let mut backup_dir: Option<PathBuf> = None;
    if opts.backup_user_data {
        rep.progress(
            7.0,
            "Резервная копия данных",
            "Сохранение пользовательских данных перед удалением…",
        );
        backup_dir = backup_user_data(env, &comps.install_dirs, &comps.data_dirs, cancel, rep)
            .map_err(|e| {
                OpError::new("Не удалось создать резервную копию пользовательских данных").detail(e)
            })?;
    } else {
        rep.log("Резервное копирование пользовательских данных отключено параметром");
    }
    check_cancel(cancel)?;

    // Stop processes running from the installation directories (including
    // WebView2 child processes). Graceful close first, then force.
    rep.progress(
        27.0,
        "Подготовка",
        "Остановка запущенных процессов Luma Overlay…",
    );
    let mut total_killed = 0usize;
    for d in &comps.install_dirs {
        let killed = crate::processes::terminate_processes_in_dir(env, d)
            .map_err(|e| OpError::new("Не удалось остановить приложение").detail(e))?;
        total_killed += killed;
    }
    // Also make sure no WebView2 helper is still holding the app's data dir.
    let webview_dir = env.webview_data_parent();
    if webview_dir.exists() {
        if let Some(probe) = comps.install_dirs.first() {
            let _ = crate::processes::terminate_processes_in_dir(env, probe);
        }
    }
    if total_killed > 0 {
        rep.log(format!("Остановлено процессов: {total_killed}"));
    }
    check_cancel(cancel)?;

    let mut removed_shortcuts: Vec<String> = Vec::new();
    let mut removed_registry: Vec<String> = Vec::new();
    let mut removed_files = 0u64;
    let mut freed_bytes = 0u64;
    let mut removed_data_dirs: Vec<String> = Vec::new();
    let mut pending: Vec<PathBuf> = Vec::new();

    // 1. Data, cache and WebView2 directories FIRST: they are the ones that
    // may still be locked by WebView2 and must not break the uninstall after
    // files/registry are already gone.
    rep.progress(
        32.0,
        "Очистка данных и кэша",
        "Удаление настроек, кэша и временных файлов…",
    );
    for d in &comps.data_dirs {
        check_cancel(cancel)?;
        let (files, bytes) = dir_stats(d);
        rep.log(format!(
            "Удаление данных: {} (файлов {files}, {})",
            d.display(),
            crate::logger::format_bytes(bytes)
        ));
        match remove_tree_with_retry(d, cancel) {
            Ok((removed_bytes, mut more)) => {
                if more.is_empty() {
                    removed_files += files;
                    freed_bytes += removed_bytes.max(bytes.min(removed_bytes));
                } else {
                    rep.log(format!(
                        "Часть заблокированных файлов в {} запланирована к удалению при следующей перезагрузке",
                        d.display()
                    ));
                }
                pending.append(&mut more);
                removed_data_dirs.push(d.display().to_string());
                rep.log(format!("Удалено: {}", d.display()));
            }
            Err(e) => {
                return Err(
                    OpError::new("Не удалось удалить данные приложения").detail(format!(
                    "{}: {e}. Возможно, Luma Overlay всё ещё запущена — закройте её и повторите.",
                    d.display()
                )),
                );
            }
        }
        // Remove now-empty parent container only for our own `Luma` /
        // `com.luma.overlay` roots, and only when it is empty.
        if let Some(parent) = d.parent() {
            let parent_name = parent
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let allowed_parent = parent_name.eq_ignore_ascii_case("Luma")
                || parent_name.eq_ignore_ascii_case("com.luma.overlay");
            if allowed_parent && parent.is_dir() {
                let empty = fs::read_dir(parent)
                    .map(|mut it| it.next().is_none())
                    .unwrap_or(false);
                if empty && fs::remove_dir(parent).is_ok() {
                    rep.log(format!("Удалена пустая папка {}", parent.display()));
                } else if !empty {
                    rep.log(format!(
                        "Папка {} содержит другие файлы и оставлена без изменений",
                        parent.display()
                    ));
                }
            }
        }
    }
    for d in &comps.temp_dirs {
        check_cancel(cancel)?;
        let (files, bytes) = dir_stats(d);
        match remove_tree_with_retry(d, cancel) {
            Ok((_, mut more)) => {
                removed_files += files;
                freed_bytes += bytes;
                pending.append(&mut more);
                removed_data_dirs.push(d.display().to_string());
                rep.log(format!("Удалены временные файлы: {}", d.display()));
            }
            Err(e) => rep.log(format!(
                "Предупреждение: временные файлы не удалены ({}): {e}",
                d.display()
            )),
        }
    }
    check_cancel(cancel)?;

    // 2. Shortcuts (only when their target resolves inside a detected install dir).
    rep.progress(
        48.0,
        "Удаление ярлыков",
        "Проверка и удаление ярлыков Luma Overlay…",
    );
    let shortcut_count = comps.shortcuts.len().max(1) as f32;
    for (idx, s) in comps.shortcuts.iter().enumerate() {
        check_cancel(cancel)?;
        let target = read_shortcut_target(s);
        let owned_dir = target
            .as_ref()
            .and_then(|t| comps.install_dirs.iter().find(|d| path_within(t, d)));
        match owned_dir {
            Some(dir) => {
                let removed = remove_owned_shortcut(s, dir)
                    .map_err(|e| OpError::new("Не удалось удалить ярлык").detail(e))?;
                if removed {
                    removed_shortcuts.push(s.display().to_string());
                    rep.log(format!("Ярлык удалён: {}", s.display()));
                }
            }
            None => {
                // Known candidate path whose target is not inside our install
                // dir (or unreadable) is deliberately preserved for safety.
                if s.exists() {
                    rep.log(format!(
                        "Ярлык оставлен (цель вне папки установки или не читается): {}",
                        s.display()
                    ));
                }
            }
        }
        rep.progress(
            48.0 + 8.0 * (idx as f32 + 1.0) / shortcut_count,
            "Удаление ярлыков",
            "Удаление ярлыков Luma Overlay…",
        );
    }

    // 3. Registry entries.
    rep.progress(
        57.0,
        "Очистка реестра",
        "Удаление записей удаления и автозапуска…",
    );
    if let Some(run) = registry.read_run() {
        let points_to_install = parse_executable_from_command(&run)
            .map(|p| comps.install_dirs.iter().any(|d| path_within(&p, d)))
            .unwrap_or(false);
        if points_to_install {
            registry
                .remove_run()
                .map_err(|e| OpError::new("Не удалось удалить запись автозапуска").detail(e))?;
            removed_registry.push(format!(r"HKCU\...\Run\LumaOverlay ({run})"));
            rep.log("Удалена запись автозапуска LumaOverlay");
        } else {
            rep.log("Запись автозапуска не изменена: она указывает вне папки установки");
        }
    }
    for key in &comps.registry_keys {
        registry
            .remove_uninstall_subkey(key)
            .map_err(|e| OpError::new("Не удалось удалить запись реестра").detail(e))?;
        removed_registry.push(format!(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{key}"
        ));
        rep.log(format!("Удалена запись реестра: {key}"));
    }
    // Fixed uninstall key even if find_uninstall_entries returned a renamed one.
    let main_key_seen = comps
        .registry_keys
        .iter()
        .any(|k| k.eq_ignore_ascii_case(PRODUCT));
    if !main_key_seen && registry.read_uninstall().is_some() {
        registry
            .remove_uninstall()
            .map_err(|e| OpError::new("Не удалось удалить основную запись реестра").detail(e))?;
        removed_registry.push(format!(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{PRODUCT}"
        ));
        rep.log("Удалена основная запись удаления в реестре");
    }
    check_cancel(cancel)?;

    // 4. Installation directories: only managed files are removed, foreign
    // user files inside the folder are preserved.
    rep.progress(68.0, "Удаление файлов", "Удаление файлов приложения…");
    let install_count = comps.install_dirs.len().max(1) as f32;
    for (idx, d) in comps.install_dirs.iter().enumerate() {
        check_cancel(cancel)?;
        let (files, bytes) = dir_stats(d);
        rep.log(format!(
            "Удаление папки установки: {} (файлов {files}, {})",
            d.display(),
            crate::logger::format_bytes(bytes)
        ));
        // Self-running exe inside the directory cannot be removed on Windows
        // while mapped. Caller should have relocated; we report clearly if not.
        if crate::common::running_from_install_dir(d) {
            return Err(OpError::new("UNINSTALL.exe запущен из удаляемой папки")
                .detail("Перезапустите удаление из временной копии (программа делает это автоматически)."));
        }
        match remove_install_dir_contents(d, cancel, &mut pending) {
            Ok(removed) => {
                if d.exists() {
                    rep.log(format!(
                        "Папка {} сохранена: в ней остались файлы, не принадлежащие Luma Overlay",
                        d.display()
                    ));
                } else {
                    removed_files += files;
                }
                freed_bytes = freed_bytes.saturating_add(removed);
                rep.log(format!("Файлы установки удалены: {}", d.display()));
            }
            Err(e) => {
                return Err(
                    OpError::new("Не удалось полностью удалить файлы приложения").detail(format!(
                    "{}: {e}. Закройте приложение и повторите удаление или перезагрузите систему.",
                    d.display()
                )),
                );
            }
        }
        rep.progress(
            68.0 + 18.0 * (idx as f32 + 1.0) / install_count,
            "Удаление файлов",
            "Удаление файлов приложения…",
        );
    }

    // 5. Verify full removal.
    rep.progress(
        93.0,
        "Проверка удаления",
        "Проверка отсутствия файлов, ярлыков и записей реестра…",
    );
    check_cancel(cancel)?;
    let pending_norm: Vec<String> = pending.iter().map(|p| norm_key(p)).collect();
    let mut leftovers: Vec<String> = Vec::new();
    for d in &comps.install_dirs {
        if d.exists() && has_unmanaged_leftovers(d, &pending) {
            leftovers.push(format!("папка установки осталась: {}", d.display()));
        }
    }
    for d in &comps.data_dirs {
        if d.exists() && has_unmanaged_leftovers(d, &pending) {
            leftovers.push(format!("папка данных осталась: {}", d.display()));
        }
    }
    let mut file_pending = |p: &Path| pending_norm.contains(&norm_key(p));
    let _ = &mut file_pending;
    for s in &comps.shortcuts {
        // Only owned shortcuts are expected to be gone.
        if s.exists() {
            let target = read_shortcut_target(s);
            let was_owned = target
                .as_ref()
                .map(|t| comps.install_dirs.iter().any(|d| path_within(t, d)))
                .unwrap_or(false);
            if was_owned {
                leftovers.push(format!("ярлык остался: {}", s.display()));
            }
        }
    }
    if registry.read_uninstall().is_some()
        && registry
            .read_uninstall()
            .map(|e| e.display_name.eq_ignore_ascii_case(PRODUCT))
            .unwrap_or(false)
    {
        leftovers.push("запись удаления в реестре осталась".into());
    }
    if let Some(run) = registry.read_run() {
        let still_ours = parse_executable_from_command(&run)
            .map(|p| comps.install_dirs.iter().any(|d| path_within(&p, d)))
            .unwrap_or(false);
        if still_ours {
            leftovers.push("запись автозапуска осталась".into());
        }
    }
    if !registry.find_uninstall_entries().is_empty()
        && comps
            .install_dirs
            .iter()
            .any(|d| d.exists() && has_unmanaged_leftovers(d, &pending))
    {
        leftovers.push("обнаружены записи удаления Luma Overlay".into());
    }
    if !leftovers.is_empty() {
        return Err(
            OpError::new("Полное удаление не подтверждено").detail(format!(
                "Остались компоненты: {}. Проверьте журнал: {}",
                leftovers.join("; "),
                rep.log_path().display()
            )),
        );
    }
    let pending_reboot: Vec<String> = pending
        .iter()
        .filter(|p| p.exists())
        .map(|p| p.display().to_string())
        .collect();
    if !pending_reboot.is_empty() {
        rep.log(format!(
            "Файлов, запланированных к удалению при перезагрузке: {}",
            pending_reboot.len()
        ));
    }
    let verified_clean = true;
    rep.progress(100.0, "Готово", "Luma Overlay полностью удалена");
    rep.log(format!(
        "Удаление завершено: файлов {}, освобождено {}, ярлыков {}, записей реестра {}",
        removed_files,
        crate::logger::format_bytes(freed_bytes),
        removed_shortcuts.len(),
        removed_registry.len()
    ));
    let message = format!(
        "Luma Overlay удалена. Удалено файлов: {}, освобождено {}.",
        removed_files,
        crate::logger::format_bytes(freed_bytes)
    );
    Ok(UninstallOutcome {
        was_installed,
        version,
        install_dir: primary_install_dir.map(|p| p.display().to_string()),
        removed_files,
        freed_bytes,
        backup_dir: backup_dir.map(|p| p.display().to_string()),
        removed_registry,
        removed_shortcuts,
        removed_data_dirs,
        pending_reboot,
        verified_clean,
        log_file: rep.log_path().display().to_string(),
        message,
    })
}

fn is_relocated_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("lumaoverlay-uninstall-") && lower.ends_with(".exe")
}

/// If the current process is running from inside an installation directory,
/// copy the executable to the temp directory and start the copy, returning
/// `true` so the original process can exit. The relocated copy waits briefly
/// for the original process to exit and receives the same command line plus
/// `--relocated-from <orig>` / `--wait-pid <pid>`.
pub fn relocate_if_running_from_install_dir(env: &Env) -> Result<bool, String> {
    let Ok(exe) = current_exe_path() else {
        return Ok(false);
    };
    let registry = RegistryStore::from_env(env);
    let mut inside: Option<PathBuf> = None;
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(entry) = registry.read_uninstall() {
        let raw = unquote(&entry.install_location);
        if !raw.is_empty() {
            candidates.push(PathBuf::from(raw));
        }
    }
    for (_, e) in registry.find_uninstall_entries() {
        let raw = unquote(&e.install_location);
        if !raw.is_empty() {
            candidates.push(PathBuf::from(raw));
        }
    }
    candidates.push(env.default_install_dir.clone());
    for c in candidates {
        if path_within(&exe, &c) && is_valid_install_dir(&c) {
            inside = Some(c);
            break;
        }
    }
    let Some(_install_dir) = inside else {
        return Ok(false);
    };

    fs::create_dir_all(&env.temp_dir)
        .map_err(|e| format!("Не удалось создать временную папку: {e}"))?;
    let source_bytes =
        fs::read(&exe).map_err(|e| format!("Не удалось прочитать UNINSTALL.exe: {e}"))?;
    let source_hash = crate::hash::sha256_hex(&source_bytes);
    // Exclusively create a randomly named copy: a pre-created file, symlink or
    // hard link at a predictable path can never receive our bytes.
    let mut created: Option<PathBuf> = None;
    for _ in 0..16 {
        let candidate = env.temp_dir.join(format!(
            "LumaOverlay-uninstall-{}-{}.exe",
            std::process::id(),
            crate::crypto::random_hex(8)
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut f) => {
                f.write_all(&source_bytes)
                    .and_then(|_| f.sync_all())
                    .map_err(|e| {
                        format!("Не удалось скопировать UNINSTALL.exe во временную папку: {e}")
                    })?;
                drop(f);
                created = Some(candidate);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Не удалось создать временную копию UNINSTALL.exe: {e}"
                ))
            }
        }
    }
    let copy_path = created.ok_or("Не удалось подобрать уникальное имя временной копии")?;
    // Verify the copy is byte-identical before executing it.
    let copy_hash = crate::hash::sha256_file(&copy_path)
        .map_err(|e| format!("Не удалось проверить временную копию: {e}"))?;
    if !copy_hash.eq_ignore_ascii_case(&source_hash) {
        let _ = fs::remove_file(&copy_path);
        return Err("Временная копия UNINSTALL.exe повреждена при копировании".into());
    }
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let mut cmd = std::process::Command::new(&copy_path);
    cmd.args(&args)
        .arg("--relocated-from")
        .arg(&exe)
        .arg("--wait-pid")
        .arg(std::process::id().to_string())
        .arg("--auto-relocated");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS so the copy does not inherit our console/GUI handles.
        cmd.creation_flags(0x0000_0008);
    }
    if let Err(e) = cmd.spawn() {
        let _ = fs::remove_file(&copy_path);
        return Err(format!(
            "Не удалось запустить временную копию UNINSTALL.exe: {e}"
        ));
    }
    Ok(true)
}

/// Informational helper used by the relocated copy to wait for the original
/// process to exit before deleting the installation directory.
pub fn wait_for_pid(pid: u32) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                let _ = WaitForSingleObject(handle, 5000);
                let _ = CloseHandle(handle);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

/// Schedule deletion of the current temporary executable after the process
/// exits. Uses a native `MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT)` when
/// possible (administrator tokens); otherwise a hidden `cmd.exe` retry loop
/// deletes the randomly named temp copy after the process releases it. Only
/// files matching our relocated-copy naming pattern are ever touched.
pub fn schedule_self_delete() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let path = fs::canonicalize(&exe).unwrap_or(exe);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if !is_relocated_name(&name) {
        return;
    }
    if schedule_move_delay_until_reboot(&path) {
        // Scheduled in PendingFileRenameOperations; also try cmd retry as the
        // scheduled deletion only happens at the next reboot.
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let s = path.to_string_lossy().to_string();
        // cmd.exe would expand %VAR% pairs and cannot escape quotes; skip the
        // fallback for such unusual temp paths (the reboot schedule above or
        // a manual cleanup covers them).
        if s.contains('%') || s.contains('"') {
            return;
        }
        let script = format!(
            "for /L %i in (1,1,40) do @(del /f /q \"{s}\" >nul 2>&1 & if not exist \"{s}\" exit /b 0 & choice /C y /D y /T 1 >nul 2>&1)"
        );
        let _ = std::process::Command::new("cmd.exe")
            .raw_arg(format!("/C {script}"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

pub fn is_relocated_copy() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .map(|n| is_relocated_name(&n))
        .unwrap_or(false)
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
