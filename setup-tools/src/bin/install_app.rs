//! `INSTALL.exe` — standalone installer GUI and silent mode.

#![windows_subsystem = "windows"]

#[cfg(feature = "test-hooks")]
use luma_setup_tools::cli::result_path_opt;
use luma_setup_tools::cli::{emit_json, split_flag, value_for};
use luma_setup_tools::common::detect_installation;
use luma_setup_tools::install::{
    run_install, run_install_cancellable, InstallOptions, InstallOutcome,
};
use luma_setup_tools::logger::{OpError, OpEvent};
use luma_setup_tools::package::peek_package_manifest;
use luma_setup_tools::paths::{lexical_absolute, Env};
use luma_setup_tools::registry::RegistryStore;
use luma_setup_tools::syscheck::run_checks;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const PACKAGE: &[u8] = include_bytes!("../../payload/payload.lpk");
const UPDATER: &[u8] = include_bytes!("../../payload/UPDATE.exe");

fn usage() -> String {
    let mut s = String::from(
        "INSTALL.exe — установка Luma Overlay\n\
\n\
Параметры:\n\
  --silent             тихий режим без окна (результат в JSON на stdout, код выхода 0/1/2)\n\
  --dir <папка>        папка установки (по умолчанию %LOCALAPPDATA%\\Luma Overlay)\n\
  --no-autostart       не добавлять автозапуск при входе в Windows\n\
  --no-desktop         не создавать ярлык на рабочем столе\n\
  --no-launch          не запускать приложение после установки\n\
  --launch             запустить приложение после установки (в --silent по умолчанию выкл.)\n\
  --verbose            печатать журнал в stderr в тихом режиме\n",
    );
    if cfg!(feature = "test-hooks") {
        s.push_str(
            "  --sandbox <папка>    изолированный режим для тестов (все пути и реестр внутри папки)\n\
  --result <файл>      сохранить итоговый JSON в файл (тестовый режим)\n",
        );
    }
    s.push_str(
        "  --version            вывести версию установщика\n\
  --help               показать эту справку\n",
    );
    s
}

fn main() {
    std::process::exit(real_main());
}

fn real_main() -> i32 {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut silent = false;
    let mut verbose = false;
    let mut no_autostart = false;
    let mut no_desktop = false;
    let mut force_launch = false;
    let mut no_launch = false;
    #[cfg(feature = "test-hooks")]
    let mut sandbox: Option<PathBuf> = None;
    #[cfg(not(feature = "test-hooks"))]
    let sandbox: Option<PathBuf> = None;
    let mut dir: Option<PathBuf> = None;
    #[cfg(feature = "test-hooks")]
    let mut result_path: Option<PathBuf> = None;
    #[cfg(not(feature = "test-hooks"))]
    let result_path: Option<PathBuf> = None;
    let mut help = false;
    let mut version = false;

    let mut i = 0;
    while i < raw.len() {
        let (key, inline) = split_flag(&raw[i]);
        let mut take = |flag: &str| value_for(&raw, &mut i, inline, flag);
        match key {
            "--silent" => silent = true,
            "--verbose" => verbose = true,
            "--no-autostart" => no_autostart = true,
            "--no-desktop" => no_desktop = true,
            "--launch" => force_launch = true,
            "--no-launch" => no_launch = true,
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
        println!("Luma Overlay Installer {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    let env = match Env::new(sandbox.clone()) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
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
    // Preview target/version for GUI rows and install heading.
    let preview_target = explicit_dir
        .clone()
        .or_else(|| detect_installation(&env, &registry).map(|i| i.install_dir))
        .unwrap_or_else(|| env.default_install_dir.clone());
    // Header-only peek for the version preview; the full package (including
    // every SHA-256) is verified once inside the install operation itself.
    let pkg_version = peek_package_manifest(PACKAGE)
        .map(|p| p.version)
        .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
    let silent_launch = force_launch && !no_launch;

    if silent {
        let opts = InstallOptions {
            env: env.clone(),
            registry: registry.clone(),
            install_dir: explicit_dir,
            autostart: !no_autostart,
            desktop_shortcut: !no_desktop,
            launch_after: silent_launch,
        };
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
        let res: Result<InstallOutcome, OpError> = run_install(PACKAGE, UPDATER, &opts, &mut sink);
        match res {
            Ok(out) => {
                emit_json(&out, result_path.as_deref());
                return 0;
            }
            Err(err) => {
                if verbose {
                    eprintln!("ОШИБКА: {err}");
                }
                emit_json(&err, result_path.as_deref());
                return 1;
            }
        }
    }

    // GUI mode.
    let checks = run_checks(&preview_target);
    let rows: Vec<luma_setup_tools::gui::InfoRow> = checks
        .iter()
        .map(|c| {
            if c.ok {
                luma_setup_tools::gui::InfoRow::good(c.label.clone(), c.detail.clone())
            } else {
                luma_setup_tools::gui::InfoRow::bad(c.label.clone(), c.detail.clone())
            }
        })
        .collect();
    let desktop_default = !no_desktop;
    let autostart_default = !no_autostart;
    let launch_after = !env.is_sandbox() && !no_launch;
    let env_for_action = env.clone();
    let reg_for_action = registry.clone();
    let dir_for_action = explicit_dir.clone();
    let initial_detail = if let Some(inst) = detect_installation(&env, &registry) {
        format!(
            "Обнаружена установка {}. Файлы будут обновлены с резервной копией.",
            inst.version.unwrap_or_else(|| "неизвестной версии".into())
        )
    } else {
        format!(
            "Папка установки: {}. Все компоненты будут проверены после записи.",
            preview_target.display()
        )
    };
    let cfg = luma_setup_tools::gui::GuiConfig {
        window_title: "Luma Overlay — Установка".into(),
        subtitle: "Установка приложения • рисование поверх окон".into(),
        badge: format!("v{pkg_version}"),
        info_title: "Проверка системы".into(),
        rows,
        options: vec![
            (
                "Запускать Luma Overlay при входе в Windows".into(),
                autostart_default,
            ),
            ("Создать ярлык на рабочем столе".into(), desktop_default),
        ],
        primary_label: "Установить".into(),
        working_label: "Установка…".into(),
        hint: "Enter — начать установку".into(),
        initial_title: format!("Установка Luma Overlay {pkg_version}"),
        initial_detail,
        logical_width: 820.0,
        logical_height: 730.0,
        action: Some(Arc::new(
            move |states: &[bool],
                  cancel: &AtomicBool,
                  sink: &mut dyn FnMut(OpEvent)|
                  -> Result<luma_setup_tools::gui::FlowSuccess, OpError> {
                let opts = InstallOptions {
                    env: env_for_action.clone(),
                    registry: reg_for_action.clone(),
                    install_dir: dir_for_action.clone(),
                    autostart: *states.first().unwrap_or(&true),
                    desktop_shortcut: *states.get(1).unwrap_or(&true),
                    launch_after,
                };
                let out = run_install_cancellable(PACKAGE, UPDATER, &opts, cancel, sink)?;
                let mut lines = vec![
                    format!("Версия: {}", out.version),
                    format!("Папка установки: {}", out.install_dir),
                    format!(
                        "Файлов установлено: {}, объём: {}",
                        out.files_installed,
                        luma_setup_tools::logger::format_bytes(out.bytes_installed)
                    ),
                    format!("Проверка запуска: {}", out.launch_check),
                    format!("Ярлыков создано: {}", out.shortcuts.len()),
                    format!("Журнал: {}", out.log_file),
                ];
                if let Some(prev) = &out.previous_version {
                    lines.push(format!("Предыдущая версия: {prev}"));
                }
                if let Some(backup) = &out.backup_dir {
                    lines.push(format!("Резервная копия: {backup}"));
                }
                let rows = vec![
                    luma_setup_tools::gui::InfoRow::good(
                        "Версия",
                        format!("Luma Overlay {}", out.version),
                    ),
                    luma_setup_tools::gui::InfoRow::good(
                        "Папка установки",
                        out.install_dir.clone(),
                    ),
                    luma_setup_tools::gui::InfoRow::good(
                        "Проверка запуска",
                        out.launch_check.clone(),
                    ),
                    luma_setup_tools::gui::InfoRow::good(
                        "Ярлыки",
                        format!("создано {}", out.shortcuts.len()),
                    ),
                    luma_setup_tools::gui::InfoRow::good(
                        "Автозапуск",
                        if out.autostart_registered {
                            "зарегистрирован"
                        } else {
                            "не включён"
                        },
                    ),
                ];
                Ok(luma_setup_tools::gui::FlowSuccess::new(
                    "Установка завершена",
                    format!("Luma Overlay {} установлена и готова к работе", out.version),
                )
                .summary_title("Результат установки")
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
