//! `UPDATE.exe` — standalone updater GUI and silent mode.

#![windows_subsystem = "windows"]

#[cfg(feature = "test-hooks")]
use luma_setup_tools::cli::result_path_opt;
use luma_setup_tools::cli::{emit_json, split_flag, value_for};
use luma_setup_tools::common::detect_installation;
use luma_setup_tools::gui::{FlowAction, FlowSuccess, GuiConfig, InfoRow, RowTone};
use luma_setup_tools::logger::{OpError, OpEvent};
use luma_setup_tools::paths::Env;
use luma_setup_tools::registry::RegistryStore;
use luma_setup_tools::update::{
    check_update, run_update, SourceSpec, UpdateCheck, UpdateOptions, UpdateOutcome,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const EMBEDDED_PACKAGE: &[u8] = include_bytes!("../../payload/payload.lpk");

fn usage() -> String {
    let mut s = String::from(
        "UPDATE.exe — обновление Luma Overlay\n\
\n\
Параметры:\n\
  --silent             тихий режим без окна (итог в JSON на stdout, код выхода 0/1/2)\n\
  --check              только проверить наличие обновления (без изменений)\n\
  --source <источник>  встроенный пакет (embedded), подписанный манифест .json или HTTPS-URL манифеста\n\
  --launch             запустить приложение после обновления\n\
  --verbose            печатать журнал в stderr в тихом режиме\n",
    );
    if cfg!(feature = "test-hooks") {
        s.push_str(
            "  --sandbox <папка>    изолированный режим для тестов (все пути и реестр внутри папки)\n\
  --result <файл>      сохранить итоговый JSON в файл (тестовый режим)\n",
        );
    }
    s.push_str(
        "  --version            вывести версию программы обновления\n\
  --help               показать эту справку\n",
    );
    s
}

fn main() {
    std::process::exit(real_main());
}

fn source_from_spec(spec: &str) -> SourceSpec {
    let t = spec.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("embedded") {
        SourceSpec::Embedded
    } else if t.starts_with("http://") || t.starts_with("https://") {
        SourceSpec::Url(t.to_string())
    } else {
        SourceSpec::Local(t.to_string())
    }
}

/// Resolve the update source. Only the explicit `--source` argument can
/// override the embedded offline package; environment variables and sidecar
/// files next to the executable (`UPDATE.source`, `luma-update.json`) are
/// deliberately NOT consulted because they are attacker-writable.
fn resolve_source(explicit: Option<String>) -> SourceSpec {
    match explicit {
        Some(s) => source_from_spec(&s),
        None => SourceSpec::Embedded,
    }
}

fn check_rows(check: &UpdateCheck) -> Vec<InfoRow> {
    let state = if !check.installed {
        InfoRow::bad(
            "Состояние",
            "Luma Overlay не установлена — сначала запустите INSTALL.exe",
        )
    } else if check.up_to_date {
        InfoRow::good(
            "Состояние",
            "Установлена последняя версия — обновление не требуется",
        )
    } else if check.newer_installed {
        InfoRow::warn(
            "Состояние",
            "Установленная версия новее доступной в источнике",
        )
    } else {
        InfoRow::new(
            "Состояние",
            format!(
                "Доступно обновление {} → {}",
                check.installed_version.as_deref().unwrap_or("?"),
                check.latest_version
            ),
        )
    };
    vec![
        InfoRow {
            label: "Установленная версия".into(),
            value: check
                .installed_version
                .clone()
                .unwrap_or_else(|| "не обнаружена".into()),
            tone: if check.installed {
                RowTone::Good
            } else {
                RowTone::Bad
            },
        },
        InfoRow {
            label: "Доступная версия".into(),
            value: check.latest_version.clone(),
            tone: if check.up_to_date {
                RowTone::Good
            } else {
                RowTone::Neutral
            },
        },
        InfoRow::new("Источник обновления", check.source_label.clone()),
        state,
    ]
}

fn source_label(source: &SourceSpec) -> String {
    match source {
        SourceSpec::Embedded => "Встроенный пакет (offline)".into(),
        SourceSpec::Local(p) => format!("Локальный источник: {p}"),
        SourceSpec::Url(u) => format!("Сервер обновлений: {u}"),
    }
}

fn main_silent(
    env: &Env,
    registry: &RegistryStore,
    source: &SourceSpec,
    check_only: bool,
    launch_after: bool,
    verbose: bool,
    result_path: Option<&std::path::Path>,
) -> i32 {
    let cancel = AtomicBool::new(false);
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
    if check_only {
        match check_update(env, registry, source, EMBEDDED_PACKAGE, &cancel) {
            Ok(chk) => {
                let mut v = serde_json::to_value(&chk).unwrap_or_default();
                v["ok"] = serde_json::json!(true);
                emit_json(&v, result_path);
                return 0;
            }
            Err(err) => {
                if verbose {
                    eprintln!("ОШИБКА: {err}");
                }
                emit_json(&err, result_path);
                return 1;
            }
        }
    }
    let opts = UpdateOptions {
        env: env.clone(),
        registry: registry.clone(),
        source: source.clone(),
        launch_after,
    };
    let res: Result<UpdateOutcome, OpError> =
        run_update(EMBEDDED_PACKAGE, &opts, None, &cancel, &mut sink);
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
    let mut check_only = false;
    let mut launch = false;
    #[cfg(feature = "test-hooks")]
    let mut sandbox: Option<PathBuf> = None;
    #[cfg(not(feature = "test-hooks"))]
    let sandbox: Option<PathBuf> = None;
    let mut source_arg: Option<String> = None;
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
            "--check" => check_only = true,
            "--launch" => launch = true,
            #[cfg(feature = "test-hooks")]
            "--sandbox" => match take("--sandbox") {
                Ok(v) => sandbox = Some(PathBuf::from(v)),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--source" => match take("--source") {
                Ok(v) => source_arg = Some(v),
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
        println!("Luma Overlay Updater {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    let env = match Env::new(sandbox) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let registry = RegistryStore::from_env(&env);
    let source = resolve_source(source_arg);

    if silent {
        return main_silent(
            &env,
            &registry,
            &source,
            check_only,
            launch,
            verbose,
            result_path.as_deref(),
        );
    }

    // GUI mode: show the window immediately; the update check runs in the
    // worker thread (cancellable, with progress) and the same action is
    // re-run by "Повторить проверку" after an error.
    let detected = detect_installation(&env, &registry);
    let installed_version = detected.as_ref().and_then(|i| i.version.clone());
    let badge = match &installed_version {
        Some(v) => format!("v{v}"),
        None => "Luma Overlay".to_string(),
    };
    let rows = vec![
        InfoRow {
            label: "Установленная версия".into(),
            value: installed_version
                .clone()
                .unwrap_or_else(|| "не обнаружена".into()),
            tone: if detected.is_some() {
                RowTone::Good
            } else {
                RowTone::Bad
            },
        },
        InfoRow::new("Доступная версия", "проверка…"),
        InfoRow::new("Источник обновления", source_label(&source)),
        InfoRow::new("Состояние", "Проверка обновлений…"),
    ];
    let action_env = env.clone();
    let action_reg = registry.clone();
    let action_source = source.clone();
    let action: FlowAction = Arc::new(move |_states, cancel, sink| {
        sink(OpEvent::Progress {
            percent: 2.0,
            title: "Проверка обновлений".into(),
            detail: format!("Источник: {}", action_source.describe()),
        });
        let chk = check_update(
            &action_env,
            &action_reg,
            &action_source,
            EMBEDDED_PACKAGE,
            cancel,
        )?;
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::cancelled());
        }
        let label = source_label(&action_source);
        if !chk.installed {
            return Ok(FlowSuccess::new(
                "Luma Overlay не обнаружена",
                "Установите приложение с помощью INSTALL.exe, затем нажмите «Повторить проверку».",
            )
            .summary_title("Проверка обновлений")
            .rows(check_rows(&chk))
            .lines(vec![
                format!("Источник: {label}"),
                "Установка не найдена — обновление невозможно.".to_string(),
            ]));
        }
        if chk.newer_installed {
            return Ok(FlowSuccess::new(
                "Установлена более новая версия",
                format!(
                    "В источнике доступна версия {} — она старше установленной {}.",
                    chk.latest_version,
                    chk.installed_version.as_deref().unwrap_or("?")
                ),
            )
            .summary_title("Проверка обновлений")
            .rows(check_rows(&chk))
            .lines(vec![format!("Источник: {label}")]));
        }
        if !chk.available {
            let msg = format!(
                "Установлена последняя версия {} — обновление не требуется",
                chk.latest_version
            );
            return Ok(FlowSuccess::new(
                format!("Установлена последняя версия {}", chk.latest_version),
                "Обновление не требуется.",
            )
            .summary_title("Проверка обновлений")
            .rows(check_rows(&chk))
            .lines(vec![msg, format!("Источник: {label}")]));
        }
        let opts = UpdateOptions {
            env: action_env.clone(),
            registry: action_reg.clone(),
            source: action_source.clone(),
            launch_after: launch,
        };
        let out = run_update(EMBEDDED_PACKAGE, &opts, Some(&chk), cancel, sink)?;
        if out.updated {
            let rows = vec![
                InfoRow::good("Установленная версия", out.to_version.clone()),
                InfoRow::good("Проверка запуска", out.launch_check.clone()),
                InfoRow::good(
                    "Резервная копия",
                    out.backup_dir
                        .clone()
                        .unwrap_or_else(|| "не создавалась".into()),
                ),
                InfoRow::new("Источник обновления", out.source_label.clone()),
            ];
            let mut lines = vec![
                format!("Обновление: {} → {}", out.from_version, out.to_version),
                format!("Папка установки: {}", out.install_dir),
                format!(
                    "Файлов обновлено: {}, SHA-256 пакета: {}",
                    out.files_updated, out.package_sha256
                ),
                format!("Проверка запуска: {}", out.launch_check),
                format!("Журнал: {}", out.log_file),
            ];
            if let Some(backup) = &out.backup_dir {
                lines.push(format!("Резервная копия: {backup}"));
            }
            if out.downloaded {
                lines.push(format!(
                    "Загружено из сети: {}",
                    luma_setup_tools::logger::format_bytes(out.bytes_downloaded)
                ));
            }
            Ok(FlowSuccess::new(
                "Обновление завершено",
                format!(
                    "Luma Overlay обновлена: {} → {}",
                    out.from_version, out.to_version
                ),
            )
            .summary_title("Результат обновления")
            .rows(rows)
            .lines(lines))
        } else {
            let rows = vec![
                InfoRow::good("Установленная версия", out.to_version.clone()),
                InfoRow::good("Состояние", "Установлена последняя версия"),
                InfoRow::new("Источник обновления", out.source_label.clone()),
                InfoRow::new("Папка установки", out.install_dir.clone()),
            ];
            let lines = vec![out.message.clone(), format!("Журнал: {}", out.log_file)];
            Ok(
                FlowSuccess::new("Обновление не требуется", out.message.clone())
                    .summary_title("Проверка обновлений")
                    .rows(rows)
                    .lines(lines),
            )
        }
    });

    let cfg = GuiConfig {
        window_title: "Luma Overlay — Обновление".into(),
        subtitle: "Проверка и установка обновлений • сохранение данных".into(),
        badge,
        info_title: "Проверка обновлений".into(),
        rows,
        options: Vec::new(),
        primary_label: "Проверить и обновить".into(),
        working_label: "Проверка и обновление…".into(),
        hint: "Enter — проверить и установить обновление".into(),
        initial_title: "Проверка обновлений".into(),
        initial_detail: "Проверка источника обновлений…".into(),
        logical_width: 820.0,
        logical_height: 700.0,
        action: Some(action),
        initial_autostart: true,
        retry_on_error: true,
    };
    match luma_setup_tools::gui::run_gui(cfg) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Ошибка графического интерфейса: {e}");
            1
        }
    }
}
