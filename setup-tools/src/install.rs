//! Real installation flow: package verification, compatibility checks,
//! backup/rollback, atomic file replacement, helper installation, manifest,
//! shortcuts, registry, launch verification and persistent logging.

use crate::common::{
    acquire_instance_lock, backup_install_dir, detect_installation, is_dangerous_root,
    launch_detached, looks_like_install_dir, probe_version, prune_backups, remove_tree_safe,
    uninstall_entry_for, validate_install_target, verify_manifest_files, write_file_atomic,
    write_manifest, InstallManifest,
};
use crate::logger::{check_cancel, local_compact_stamp, now_unix_ms, OpError, OpEvent, Reporter};
use crate::package::{parse_package, PackageFile};
use crate::paths::{
    lexical_absolute, path_within, Env, APP_EXE, LEGACY_OLD_EXE, LEGACY_UNINSTALL_EXE,
    MANIFEST_FILE, UNINSTALL_EXE, UPDATE_EXE,
};
use crate::registry::{RegistryStore, UninstallEntry};
use crate::shortcuts::{candidate_shortcut_paths, create_install_shortcuts, detect_shortcuts};
use crate::syscheck::{all_required_ok, run_checks};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Debug)]
pub struct InstallOptions {
    pub env: Env,
    pub registry: RegistryStore,
    /// Explicit target directory (`--dir`); otherwise existing install or default.
    pub install_dir: Option<PathBuf>,
    pub autostart: bool,
    pub desktop_shortcut: bool,
    pub launch_after: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct InstallOutcome {
    pub version: String,
    pub install_dir: String,
    pub log_file: String,
    pub files_installed: usize,
    pub bytes_installed: u64,
    pub package_sha256: String,
    pub backup_dir: Option<String>,
    pub shortcuts: Vec<String>,
    pub autostart_registered: bool,
    pub launch_check: String,
    pub launched: bool,
    pub previous_version: Option<String>,
}

/// Prior state of a shortcut file, captured before the installer touches it.
struct ShortcutSnapshot {
    path: PathBuf,
    existed: bool,
    bytes: Option<Vec<u8>>,
}

struct RollbackInfo {
    existed_before: bool,
    backup_dir: Option<PathBuf>,
    written: Vec<PathBuf>,
    removed_legacy: Vec<PathBuf>,
    registry_entry_written: bool,
    old_uninstall_entry: Option<UninstallEntry>,
    run_modified: bool,
    old_run: Option<String>,
    shortcuts: Vec<PathBuf>,
    shortcuts_created: bool,
    shortcut_snapshots: Vec<ShortcutSnapshot>,
}

/// Snapshot every shortcut location the installer may create or overwrite.
fn snapshot_shortcuts(env: &Env, install_dir: &Path) -> Vec<ShortcutSnapshot> {
    let mut paths: Vec<PathBuf> = candidate_shortcut_paths(env);
    for s in detect_shortcuts(env, install_dir) {
        if !paths.contains(&s.path) {
            paths.push(s.path);
        }
    }
    paths
        .into_iter()
        .map(|path| {
            let meta = fs::symlink_metadata(&path).ok();
            let existed = meta.as_ref().map(|m| m.is_file()).unwrap_or(false);
            let bytes = if existed { fs::read(&path).ok() } else { None };
            ShortcutSnapshot {
                path,
                existed,
                bytes,
            }
        })
        .collect()
}

fn restore_shortcut_snapshots(snapshots: &[ShortcutSnapshot], created: &[PathBuf]) {
    for s in snapshots {
        if s.existed {
            if let Some(bytes) = &s.bytes {
                if fs::read(&s.path).ok().as_deref() != Some(bytes.as_slice()) {
                    let _ = fs::create_dir_all(s.path.parent().unwrap_or(Path::new(".")));
                    let _ = fs::write(&s.path, bytes);
                }
            }
        } else if s.path.exists() {
            let _ = fs::remove_file(&s.path);
        }
    }
    for p in created {
        if !snapshots.iter().any(|s| &s.path == p) && p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

fn rollback_install(
    env: &Env,
    registry: &RegistryStore,
    target: &Path,
    info: &mut RollbackInfo,
    cancel: &AtomicBool,
    rep: &mut Reporter<'_, '_>,
) -> Result<(), String> {
    rep.log("Откат установки: восстановление предыдущего состояния…");
    // Stop any process launched from target before restoring files.
    let _ = crate::processes::terminate_processes_in_dir(env, target);
    if let Some(backup) = &info.backup_dir {
        crate::common::restore_tree_from_backup(backup, target, cancel)?;
        rep.log(format!(
            "Предыдущая версия восстановлена из {}",
            backup.display()
        ));
    } else if !info.existed_before {
        remove_tree_safe(target, cancel)?;
        rep.log(format!("Удалена созданная папка {}", target.display()));
    } else {
        for p in &info.written {
            let _ = fs::remove_file(p);
        }
        rep.log("Созданные файлы удалены");
    }
    // Registry state: restore exactly what existed before this attempt.
    if info.run_modified {
        match &info.old_run {
            Some(prev) => {
                let _ = registry.write_run(prev);
                rep.log("Прежняя запись автозапуска восстановлена");
            }
            None => {
                let _ = registry.remove_run();
                rep.log("Созданная запись автозапуска удалена");
            }
        }
    }
    if info.registry_entry_written {
        match &info.old_uninstall_entry {
            Some(entry) => {
                let _ = registry.write_uninstall(entry);
                rep.log("Прежняя запись удаления в реестре восстановлена");
            }
            None => {
                let _ = registry.remove_uninstall();
                rep.log("Созданная запись удаления в реестре удалена");
            }
        }
    }
    // Shortcuts: restore overwritten ones byte-for-byte, delete only the ones
    // created by this attempt.
    if info.shortcuts_created {
        restore_shortcut_snapshots(&info.shortcut_snapshots, &info.shortcuts);
        rep.log("Ярлыки восстановлены в предыдущее состояние");
    }
    Ok(())
}

pub fn run_install<'b>(
    package_bytes: &[u8],
    updater_bytes: &[u8],
    opts: &InstallOptions,
    sink: &mut (dyn FnMut(OpEvent) + 'b),
) -> Result<InstallOutcome, OpError> {
    let log_tmp = opts.env.log_fallback("install");
    let mut rep = Reporter::open(sink, log_tmp.clone(), log_tmp.clone());
    let cancel = AtomicBool::new(false);
    let result = run_install_inner(package_bytes, updater_bytes, opts, &mut rep, &cancel);
    if let Err(mut err) = result {
        if err.log_file.is_none() {
            err.log_file = Some(rep.log_path().to_path_buf());
        }
        return Err(err);
    }
    result
}

/// Cancellable GUI entry point.
pub fn run_install_cancellable<'b>(
    package_bytes: &[u8],
    updater_bytes: &[u8],
    opts: &InstallOptions,
    cancel: &AtomicBool,
    sink: &mut (dyn FnMut(OpEvent) + 'b),
) -> Result<InstallOutcome, OpError> {
    let log_tmp = opts.env.log_fallback("install");
    let mut rep = Reporter::open(sink, log_tmp.clone(), log_tmp.clone());
    let result = run_install_inner(package_bytes, updater_bytes, opts, &mut rep, cancel);
    if let Err(mut err) = result {
        if err.log_file.is_none() {
            err.log_file = Some(rep.log_path().to_path_buf());
        }
        return Err(err);
    }
    result
}

fn run_install_inner(
    package_bytes: &[u8],
    updater_bytes: &[u8],
    opts: &InstallOptions,
    rep: &mut Reporter<'_, '_>,
    cancel: &AtomicBool,
) -> Result<InstallOutcome, OpError> {
    let env = &opts.env;
    let registry = &opts.registry;
    let _lock = acquire_instance_lock(env.sandbox.as_deref())
        .map_err(|e| OpError::new("Операция уже выполняется").detail(e))?;
    rep.progress(
        1.0,
        "Проверка пакета",
        "Проверка контрольных сумм встроенного пакета…",
    );
    rep.log(format!(
        "Начало установки Luma Overlay; режим: {}",
        if env.is_sandbox() {
            "песочница"
        } else {
            "система"
        }
    ));
    rep.log(format!("Путь к журналу: {}", rep.log_path().display()));

    let pkg = parse_package(package_bytes, None)
        .map_err(|e| OpError::new("Встроенный пакет повреждён").detail(e))?;
    let version = pkg.manifest.version.clone();
    rep.log(format!(
        "Пакет: версия {version}, файлов {}, объём {}",
        pkg.manifest.files.len(),
        crate::logger::format_bytes(pkg.manifest.total_bytes())
    ));
    let pkg_has_updater = pkg
        .files
        .iter()
        .any(|(n, _)| n.eq_ignore_ascii_case(UPDATE_EXE));
    if !pkg_has_updater && (updater_bytes.is_empty() || !updater_bytes.starts_with(b"MZ")) {
        return Err(OpError::new(
            "Встроенный UPDATE.exe повреждён или отсутствует",
        ));
    }
    check_cancel(cancel)?;

    // Resolve target directory.
    let detected = detect_installation(env, registry);
    let target = if let Some(dir) = &opts.install_dir {
        lexical_absolute(dir).ok_or_else(|| OpError::new("Некорректный путь установки"))?
    } else if let Some(inst) = &detected {
        inst.install_dir.clone()
    } else {
        lexical_absolute(&env.default_install_dir)
            .ok_or_else(|| OpError::new("Некорректный путь установки по умолчанию"))?
    };
    if let Some(inst) = &detected {
        if !crate::paths::same_path(&inst.install_dir, &target) {
            return Err(
                OpError::new("Luma Overlay уже установлена в другой папке").detail(format!(
                    "Обнаружена установка: {}. Используйте UPDATE.exe или укажите ту же папку.",
                    inst.install_dir.display()
                )),
            );
        }
    }
    rep.log(format!("Папка установки: {}", target.display()));
    validate_install_target(&target)
        .map_err(|e| OpError::new("Недопустимая папка установки").detail(e))?;
    if is_dangerous_root(&target) {
        return Err(
            OpError::new("Небезопасный путь установки").detail(target.display().to_string())
        );
    }
    check_cancel(cancel)?;

    // Compatibility and dependency checks.
    rep.progress(
        4.0,
        "Проверка системы",
        "Проверка совместимости и зависимостей…",
    );
    let checks = run_checks(&target);
    for c in &checks {
        rep.log(format!(
            "Проверка «{}»: {} — {}",
            c.label,
            if c.ok { "OK" } else { "ОШИБКА" },
            c.detail
        ));
    }
    if !all_required_ok(&checks) {
        let failed: Vec<String> = checks
            .iter()
            .filter(|c| !c.ok && c.required)
            .map(|c| c.label.clone())
            .collect();
        return Err(
            OpError::new("Система не соответствует требованиям установки")
                .detail(format!("Не пройдены проверки: {}", failed.join(", "))),
        );
    }
    check_cancel(cancel)?;

    let existed_before = target.exists();
    let existing_recognized = existed_before && looks_like_install_dir(&target);
    let previous_version = detected.as_ref().and_then(|i| i.version.clone());
    let shortcut_snapshots = snapshot_shortcuts(env, &target);
    let mut rb = RollbackInfo {
        existed_before,
        backup_dir: None,
        written: Vec::new(),
        removed_legacy: Vec::new(),
        registry_entry_written: false,
        old_uninstall_entry: registry.read_uninstall(),
        run_modified: false,
        old_run: registry.read_run(),
        shortcuts: Vec::new(),
        shortcuts_created: false,
        shortcut_snapshots,
    };

    let outcome = (|| -> Result<InstallOutcome, OpError> {
        // Backup existing installation if present.
        let mut backup_dir = None;
        if existing_recognized {
            rep.progress(6.0, "Резервная копия", "Сохранение предыдущей версии…");
            let existing_stats = crate::common::dir_stats(&target);
            rep.log(format!(
                "Существующая установка: {} ({} файлов, {}); создаётся резервная копия…",
                previous_version
                    .clone()
                    .unwrap_or_else(|| "версия неизвестна".into()),
                existing_stats.0,
                crate::logger::format_bytes(existing_stats.1)
            ));
            let mut backup_progress = |done: u64, total: u64| {
                let pct = 6.0 + 9.0 * (done as f32 / total.max(1) as f32);
                rep.progress(
                    pct,
                    "Резервная копия",
                    "Копирование файлов предыдущей версии…",
                );
            };
            let dir = backup_install_dir(&target, "install", cancel, &mut backup_progress)
                .map_err(|e| OpError::new("Не удалось создать резервную копию").detail(e))?;
            rep.log(format!("Резервная копия: {}", dir.display()));
            rb.backup_dir = Some(dir.clone());
            backup_dir = Some(dir);
        }

        // Stop running processes from this installation directory.
        rep.progress(
            16.0,
            "Подготовка",
            "Остановка запущенных процессов Luma Overlay…",
        );
        if target.exists() {
            let killed = crate::processes::terminate_processes_in_dir(env, &target)
                .map_err(|e| OpError::new("Не удалось остановить приложение").detail(e))?;
            if killed > 0 {
                rep.log(format!(
                    "Остановлено процессов из папки установки: {killed}"
                ));
            }
        }
        check_cancel(cancel)?;

        // Create directories and write package files.
        fs::create_dir_all(&target).map_err(|e| {
            OpError::new("Не удалось создать папку установки")
                .detail(format!("{}: {e}", target.display()))
        })?;
        let total_bytes = pkg.manifest.total_bytes().max(1);
        let mut written_bytes = 0u64;
        for (name, data) in &pkg.files {
            check_cancel(cancel)?;
            let dest = target.join(name);
            rep.progress(
                17.0 + 55.0 * (written_bytes as f32 / total_bytes as f32),
                "Установка файлов",
                &format!(
                    "Запись {name} ({})…",
                    crate::logger::format_bytes(data.len() as u64)
                ),
            );
            rep.log(format!("Запись {}", dest.display()));
            // Record the path before the mutation so a failure mid-write still
            // triggers rollback of everything that was touched.
            rb.written.push(dest.clone());
            write_file_atomic(&dest, data, cancel).map_err(|e| {
                OpError::new("Ошибка записи файла").detail(format!("{}: {e}", dest.display()))
            })?;
            written_bytes = written_bytes.saturating_add(data.len() as u64);
        }
        // Install the standalone uninstaller and updater helpers.
        let uninstall_present = pkg
            .files
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case(UNINSTALL_EXE));
        if !uninstall_present {
            rep.log("Предупреждение: в пакете нет UNINSTALL.exe; удаление будет доступно через UPDATE.exe/дистрибутив");
        }
        if !pkg_has_updater {
            let updater_dest = target.join(UPDATE_EXE);
            rep.progress(74.0, "Установка компонентов", "Установка UPDATE.exe…");
            rb.written.push(updater_dest.clone());
            write_file_atomic(&updater_dest, updater_bytes, cancel)
                .map_err(|e| OpError::new("Не удалось установить UPDATE.exe").detail(e))?;
            written_bytes = written_bytes.saturating_add(updater_bytes.len() as u64);
        }

        // Write install manifest.
        let manifest_files: Vec<PackageFile> = pkg.manifest.files.clone();
        let manifest = InstallManifest::new(
            &version,
            &pkg.package_sha256,
            package_bytes.len() as u64,
            manifest_files,
        );
        rep.progress(78.0, "Установка компонентов", "Запись манифеста установки…");
        rb.written.push(target.join(MANIFEST_FILE));
        write_manifest(&target, &manifest)
            .map_err(|e| OpError::new("Не удалось записать манифест установки").detail(e))?;

        // Integrity verification of installed components.
        rep.progress(
            82.0,
            "Проверка целостности",
            "Сверка SHA-256 установленных файлов…",
        );
        verify_manifest_files(&target, &manifest, cancel).map_err(|e| {
            OpError::new("Проверка целостности установленных файлов не пройдена").detail(e)
        })?;
        rep.log(format!(
            "Целостность подтверждена: {} файлов, SHA-256 совпадает",
            manifest.files.len()
        ));
        check_cancel(cancel)?;

        // Remove legacy NSIS uninstaller/old binaries once new files verified.
        for legacy in [LEGACY_UNINSTALL_EXE, LEGACY_OLD_EXE] {
            let p = target.join(legacy);
            let in_pkg = pkg
                .files
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case(legacy));
            if !in_pkg && p.is_file() && fs::remove_file(&p).is_ok() {
                rep.log(format!("Удалён устаревший файл {}", p.display()));
                rb.removed_legacy.push(p);
            }
        }

        // Authenticode verification BEFORE any installed executable is run.
        if !crate::winverify::enforcement_enabled() {
            rep.log("Примечание: проверка подписи Authenticode отключена в тестовой сборке без закреплённого сертификата");
        } else {
            for exe in [APP_EXE, UNINSTALL_EXE, UPDATE_EXE] {
                let p = target.join(exe);
                if p.is_file() {
                    crate::winverify::verify_authenticode(&p).map_err(|e| {
                        OpError::new(
                            "Проверка цифровой подписи установленного компонента не пройдена",
                        )
                        .detail(e)
                    })?;
                    rep.log(format!("Подпись Authenticode подтверждена: {exe}"));
                }
            }
        }
        check_cancel(cancel)?;

        // Launch verification: start the real app with --version.
        rep.progress(
            88.0,
            "Проверка запуска",
            "Запуск luma-overlay.exe --version…",
        );
        let launched_version = probe_version(&target.join(APP_EXE))
            .map_err(|e| OpError::new("Проверка успешного запуска не пройдена").detail(e))?;
        if launched_version != version {
            return Err(
                OpError::new("Версия установленного приложения не совпадает с пакетом").detail(
                    format!("ожидалось {version}, приложение сообщило {launched_version}"),
                ),
            );
        }
        let launch_check = format!("Luma Overlay {launched_version} — запуск подтверждён");
        rep.log(&launch_check);
        check_cancel(cancel)?;

        // Configure autostart (HKCU Run).
        let run_cmd = format!("\"{}\" --autostart", target.join(APP_EXE).display());
        rep.progress(91.0, "Настройка приложения", "Настройка автозапуска…");
        let autostart_registered = if opts.autostart {
            rb.run_modified = true;
            registry
                .write_run(&run_cmd)
                .map_err(|e| OpError::new("Не удалось настроить автозапуск").detail(e))?;
            rep.log(format!("Автозапуск зарегистрирован: {run_cmd}"));
            true
        } else {
            // Only remove a stale value if it points into this installation.
            if let Some(prev) = registry.read_run() {
                let points_here = crate::paths::parse_executable_from_command(&prev)
                    .map(|p| path_within(&p, &target))
                    .unwrap_or(false);
                if points_here {
                    rb.run_modified = true;
                    registry.remove_run().map_err(|e| {
                        OpError::new("Не удалось удалить устаревшую запись автозапуска").detail(e)
                    })?;
                    rep.log("Удалена устаревшая запись автозапуска LumaOverlay");
                }
            }
            false
        };

        // Shortcuts.
        rep.progress(
            93.0,
            "Создание ярлыков",
            "Создание ярлыков в меню «Пуск» и на рабочем столе…",
        );
        let shortcuts = create_install_shortcuts(env, &target, opts.desktop_shortcut)
            .map_err(|e| OpError::new("Не удалось создать ярлыки").detail(e))?;
        rb.shortcuts_created = true;
        rb.shortcuts = shortcuts.clone();
        for s in &shortcuts {
            rep.log(format!("Ярлык создан: {}", s.display()));
        }

        // Uninstall registry entry.
        rep.progress(
            95.0,
            "Регистрация приложения",
            "Запись данных удаления в реестр…",
        );
        let entry = uninstall_entry_for(&target, &version, Some(&manifest));
        rb.registry_entry_written = true;
        registry.write_uninstall(&entry).map_err(|e| {
            OpError::new("Не удалось зарегистрировать приложение в реестре").detail(e)
        })?;
        rep.log(format!(
            "Запись удаления создана: версия {version}, папка {}",
            target.display()
        ));

        // Final re-verification after configuration.
        rep.progress(
            97.0,
            "Финальная проверка",
            "Повторная проверка целостности…",
        );
        verify_manifest_files(&target, &manifest, cancel)
            .map_err(|e| OpError::new("Финальная проверка целостности не пройдена").detail(e))?;

        let launched = if opts.launch_after {
            match launch_detached(&target.join(APP_EXE), &[]) {
                Ok(()) => {
                    rep.log("Luma Overlay запущена");
                    true
                }
                Err(e) => {
                    rep.log(format!(
                        "Предупреждение: не удалось запустить приложение: {e}"
                    ));
                    false
                }
            }
        } else {
            false
        };

        // Keep only the newest backups.
        prune_backups(&target, 3);

        let files_installed = manifest.files.len() + usize::from(!pkg_has_updater);
        let backup_str = backup_dir.as_ref().map(|p| p.display().to_string());
        rep.log(format!(
            "Установка завершена: версия {version}, файлов {files_installed}, {}",
            crate::logger::format_bytes(written_bytes)
        ));
        rep.progress(100.0, "Готово", "Установка успешно завершена");

        // Persist a copy of the install log inside the installation (if possible).
        let installed_log = target.join("logs").join("install.log");
        let log_file = if fs::create_dir_all(installed_log.parent().unwrap_or(&target)).is_ok()
            && fs::copy(rep.log_path(), &installed_log).is_ok()
        {
            installed_log.display().to_string()
        } else {
            rep.log_path().display().to_string()
        };

        Ok(InstallOutcome {
            version: version.clone(),
            install_dir: target.display().to_string(),
            log_file,
            files_installed,
            bytes_installed: written_bytes,
            package_sha256: pkg.package_sha256.clone(),
            backup_dir: backup_str,
            shortcuts: shortcuts.iter().map(|p| p.display().to_string()).collect(),
            autostart_registered,
            launch_check,
            launched,
            previous_version,
        })
    })();

    match outcome {
        Ok(out) => Ok(out),
        Err(mut err) => {
            // Roll back whenever anything was modified or a backup was made,
            // including failures in the middle of writing package files.
            let touched = rb.backup_dir.is_some()
                || !rb.written.is_empty()
                || rb.registry_entry_written
                || rb.run_modified
                || rb.shortcuts_created;
            if touched {
                let rb_cancel = AtomicBool::new(false);
                rep.log(format!("Ошибка: {} — выполняется откат…", err));
                match rollback_install(env, registry, &target, &mut rb, &rb_cancel, rep) {
                    Ok(()) => {
                        err.rolled_back = true;
                        if rb.backup_dir.is_some() {
                            err.detail = format!(
                                "{} Изменения отменены, предыдущая версия восстановлена.",
                                err.detail
                            );
                        } else {
                            err.detail = format!("{} Установленные файлы удалены.", err.detail);
                        }
                    }
                    Err(rb_err) => {
                        rep.log(format!("КРИТИЧЕСКАЯ ОШИБКА отката: {rb_err}"));
                        err.detail = format!(
                            "{} Не удалось полностью откатить изменения: {rb_err}. Резервная копия: {}",
                            err.detail,
                            rb.backup_dir
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| "нет".into())
                        );
                    }
                }
            }
            Err(err)
        }
    }
}

pub fn install_log_for_silent(env: &Env) -> PathBuf {
    env.log_fallback("install")
}

#[allow(dead_code)]
pub fn sandbox_stamp() -> String {
    local_compact_stamp()
}

#[allow(dead_code)]
pub fn current_ms() -> u64 {
    now_unix_ms()
}
