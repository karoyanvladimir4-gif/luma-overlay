//! `UNINSTALL.exe` — standalone uninstaller GUI and silent mode.

#![windows_subsystem = "windows"]

#[cfg(feature = "test-hooks")]
use luma_setup_tools::cli::result_path_opt;
use luma_setup_tools::cli::{emit_json, split_flag, value_for};
use luma_setup_tools::common::detect_installation;
use luma_setup_tools::gui::{FlowSuccess, GuiConfig, InfoRow, RowTone};
use luma_setup_tools::logger::{format_bytes, OpError, OpEvent};
use luma_setup_tools::paths::{lexical_absolute, Env};
use luma_setup_tools::registry::RegistryStore;
use luma_setup_tools::uninstall::{
    is_relocated_copy, relocate_if_running_from_install_dir, run_uninstall, schedule_self_delete,
    wait_for_pid, UninstallOptions, UninstallOutcome,
};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn usage() -> String {
    let mut s = String::from(
        "UNINSTALL.exe — полное удаление Luma Overlay\n\
\n\
Параметры:\n\
  --silent             тихий режим без окна (итог в JSON на stdout, код выхода 0/1/2)\n\
  --dir <папка>        явно указать папку установки (проверяется, что это установка Luma)\n\
  --no-backup          не сохранять резервную копию пользовательских данных\n\
  --verbose            печатать журнал в stderr в тихом режиме\n",
    );
    if cfg!(feature = "test-hooks") {
        s.push_str(
            "  --sandbox <папка>    изолированный режим для тестов (все пути и реестр внутри папки)\n\
  --result <файл>      сохранить итоговый JSON в файл (тестовый режим)\n",
        );
    }
    s.push_str(
        "  --version            вывести версию программы удаления\n\
  --help               показать эту справку\n",
    );
    s
}

fn main() {
    std::process::exit(real_main());
}

fn data_dirs_present(env: &Env) -> Vec<PathBuf> {
    [
        env.app_roaming_dir(),
        env.app_local_dir(),
        env.webview_data_parent(),
    ]
    .into_iter()
    .filter(|p| p.exists())
    .collect()
}

fn main_silent(
    env: &Env,
    registry: &RegistryStore,
    explicit_dir: Option<PathBuf>,
    backup_user_data: bool,
    verbose: bool,
    result_path: Option<&std::path::Path>,
) -> i32 {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut sink = |ev: OpEvent| match ev {
        OpEvent::Log(line) => {
            if verbose {
                eprintln!("{line}");
            }
        }
        OpEvent::Progress { percent, title, .. } => {
            if verbose {
                eprintln!("[{percent:5.1}%] {title}");
            }
        }
    };
    let opts = UninstallOptions {
        env: env.clone(),
        registry: registry.clone(),
        backup_user_data,
        install_dir: explicit_dir,
    };
    let res: Result<UninstallOutcome, OpError> = run_uninstall(&opts, &cancel, &mut sink);
    match res {
        Ok(out) => {
            emit_json(&out, result_path);
            0
        }
        Err(err) => {
            if verbose {
                eprintln!("ОШИБКА: {err}");
            }
            emit_json(&err, result_path);
            1
        }
    }
}

fn real_main() -> i32 {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut silent = false;
    let mut verbose = false;
    let mut no_backup = false;
    let mut no_relocate = false;
    #[cfg(feature = "test-hooks")]
    let mut sandbox: Option<PathBuf> = None;
    #[cfg(not(feature = "test-hooks"))]
    let sandbox: Option<PathBuf> = None;
    let mut dir: Option<PathBuf> = None;
    #[cfg(feature = "test-hooks")]
    let mut result_path: Option<PathBuf> = None;
    #[cfg(not(feature = "test-hooks"))]
    let result_path: Option<PathBuf> = None;
    let mut wait_pid: Option<u32> = None;
    let mut help = false;
    let mut version = false;

    let mut i = 0;
    while i < raw.len() {
        let (key, inline) = split_flag(&raw[i]);
        let mut take = |flag: &str| value_for(&raw, &mut i, inline, flag);
        match key {
            "--silent" => silent = true,
            "--verbose" => verbose = true,
            "--no-backup" => no_backup = true,
            "--no-relocate" => no_relocate = true,
            "--relocated-from" | "--auto-relocated" => {
                // Internal relocation markers: consume optional/required values gracefully.
                if key == "--relocated-from" {
                    let _ = take("--relocated-from");
                }
            }
            "--wait-pid" => match take("--wait-pid") {
                Ok(v) => wait_pid = v.parse::<u32>().ok(),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            #[cfg(feature = "test-hooks")]
            "--sandbox" => match take("--sandbox") {
                Ok(v) => sandbox = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--dir" => match take("--dir") {
                Ok(v) => dir = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            #[cfg(feature = "test-hooks")]
            "--result" => match take("--result") {
                Ok(v) => result_path = result_path_opt(Some(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--help" | "-h" => help = true,
            "--version" => version = true,
            other => {
                eprintln!("Неизвестный параметр: {other}\n\n{}", usage());
                return 2;
            }
        }
        i += 1;
    }
    if help {
        println!("{}", usage());
        return 0;
    }
    if version {
        println!("Luma Overlay Uninstaller {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    let relocated = is_relocated_copy();
    // The relocated copy waits for the original UNINSTALL.exe (inside the
    // installation directory) to exit so its files can be deleted.
    if let Some(pid) = wait_pid {
        wait_for_pid(pid);
    }

    let env = match Env::new(sandbox) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };

    // If launched from inside the installation directory, copy ourselves to
    // the temp folder and continue there so the installation folder (including
    // UNINSTALL.exe itself) can be removed completely.
    if !relocated && !no_relocate {
        match relocate_if_running_from_install_dir(&env) {
            Ok(true) => return 0,
            Ok(false) => {}
            Err(e) => {
                eprintln!("Не удалось подготовить удаление: {e}");
                if silent {
                    let err = OpError::new("Не удалось подготовить удаление").detail(e);
                    emit_json(&err, result_path.as_deref());
                    return 1;
                }
                return 1;
            }
        }
    }

    let registry = RegistryStore::from_env(&env);
    let explicit_dir = match dir {
        Some(d) => match lexical_absolute(&d) {
            Some(a) => Some(a),
            None => {
                eprintln!("Некорректный путь установки: {}", d.display());
                return 2;
            }
        },
        None => None,
    };

    let code = if silent {
        main_silent(
            &env,
            &registry,
            explicit_dir.clone(),
            !no_backup,
            verbose,
            result_path.as_deref(),
        )
    } else {
        run_gui_mode(&env, &registry, explicit_dir, !no_backup)
    };

    if relocated {
        schedule_self_delete();
    }
    code
}

fn run_gui_mode(
    env: &Env,
    registry: &RegistryStore,
    explicit_dir: Option<PathBuf>,
    backup_default: bool,
) -> i32 {
    let detected = detect_installation(env, registry);
    let data_dirs = data_dirs_present(env);
    let installed_dir = explicit_dir
        .clone()
        .or_else(|| detected.as_ref().map(|i| i.install_dir.clone()));
    let version = detected.as_ref().and_then(|i| i.version.clone());
    let has_something = detected.is_some() || !data_dirs.is_empty();
    let data_desc = if data_dirs.is_empty() {
        "не найдены".to_string()
    } else {
        format!("найдено папок: {}", data_dirs.len())
    };
    let rows = vec![
        InfoRow {
            label: "Установка".into(),
            value: if detected.is_some() {
                "обнаружена".into()
            } else if explicit_dir.is_some() {
                "папка указана явно".into()
            } else {
                "не обнаружена".into()
            },
            tone: if detected.is_some() || explicit_dir.is_some() {
                RowTone::Good
            } else {
                RowTone::Bad
            },
        },
        InfoRow {
            label: "Версия".into(),
            value: version.clone().unwrap_or_else(|| "—".into()),
            tone: if version.is_some() {
                RowTone::Good
            } else {
                RowTone::Neutral
            },
        },
        InfoRow::new(
            "Папка установки",
            installed_dir
                .as_ref()
                .map(|d| d.display().to_string())
                .unwrap_or_else(|| "—".into()),
        ),
        InfoRow::new("Данные и кэш", data_desc),
    ];
    let (initial_title, initial_detail) = if has_something || explicit_dir.is_some() {
        (
            "Удаление Luma Overlay".to_string(),
            "Будут удалены файлы, ярлыки, записи реестра, настройки, кэш и временные файлы."
                .to_string(),
        )
    } else {
        (
            "Luma Overlay не обнаружена".to_string(),
            "Компоненты приложения не найдены — удаление не требуется.".to_string(),
        )
    };
    let badge = match &version {
        Some(v) => format!("v{v}"),
        None => format!("v{}", env!("CARGO_PKG_VERSION")),
    };
    let env_for_action = env.clone();
    let reg_for_action = registry.clone();
    let dir_for_action = explicit_dir;

    let cfg = GuiConfig {
        window_title: "Luma Overlay — Удаление".into(),
        subtitle: "Полное удаление приложения, настроек и следов в системе".into(),
        badge,
        info_title: "Компоненты Luma Overlay".into(),
        rows,
        options: vec![(
            "Сохранить резервную копию данных в «Документы»".into(),
            backup_default,
        )],
        primary_label: "Удалить".into(),
        working_label: "Удаление…".into(),
        hint: "Enter — начать удаление".into(),
        initial_title,
        initial_detail,
        logical_width: 820.0,
        logical_height: 710.0,
        action: Some(Arc::new(
            move |states: &[bool],
                  cancel: &AtomicBool,
                  sink: &mut dyn FnMut(OpEvent)|
                  -> Result<FlowSuccess, OpError> {
                let opts = UninstallOptions {
                    env: env_for_action.clone(),
                    registry: reg_for_action.clone(),
                    backup_user_data: *states.first().unwrap_or(&true),
                    install_dir: dir_for_action.clone(),
                };
                let out = run_uninstall(&opts, cancel, sink)?;
                let rows = vec![
                    InfoRow::good(
                        "Статус",
                        if out.verified_clean {
                            "Полное удаление подтверждено"
                        } else {
                            "Требуется проверка"
                        },
                    ),
                    InfoRow::new("Удалено файлов", out.removed_files.to_string()),
                    InfoRow::new("Освобождено места", format_bytes(out.freed_bytes)),
                    InfoRow::new(
                        "Резервная копия",
                        out.backup_dir
                            .clone()
                            .unwrap_or_else(|| "не создавалась".into()),
                    ),
                ];
                let mut lines = vec![
                    out.message.clone(),
                    format!("Журнал: {}", out.log_file),
                    format!(
                        "Ярлыков удалено: {}, записей реестра: {}",
                        out.removed_shortcuts.len(),
                        out.removed_registry.len()
                    ),
                ];
                if let Some(b) = &out.backup_dir {
                    lines.push(format!("Пользовательские данные сохранены: {b}"));
                }
                if let Some(v) = &out.version {
                    lines.push(format!("Версия удалённой установки: {v}"));
                }
                let (headline, detail) = if out.was_installed {
                    (
                        "Luma Overlay удалена".to_string(),
                        "Файлы, ярлыки, записи реестра и данные приложения удалены и проверены."
                            .to_string(),
                    )
                } else {
                    ("Удаление не требуется".to_string(), out.message.clone())
                };
                Ok(FlowSuccess::new(headline, detail)
                    .summary_title("Результат удаления")
                    .rows(rows)
                    .lines(lines))
            },
        )),
        initial_autostart: false,
        retry_on_error: false,
    };
    match luma_setup_tools::gui::run_gui(cfg) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Ошибка графического интерфейса: {e}");
            1
        }
    }
}
