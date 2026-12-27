//! Installation self-check: verifies that the moving parts Luma depends on
//! actually work on this machine. Used by the `Advanced → Self-check` panel,
//! the `--selfcheck` command line flag and the tray menu.

use super::state::AppController;
use crate::hotkeys::actions::{self, BindingAvailability, BindingReport};
use crate::platform::windows as win;
use crate::session::now_unix_ms;
use serde::Serialize;

pub const CHECK_IDS: &[&str] = &[
    "hook",
    "webview",
    "autostart",
    "config",
    "hotkeys",
    "fonts",
    "dpi",
];

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SelfCheckItem {
    /// Stable id: one of [`CHECK_IDS`]; the UI localizes it with `check.<id>`.
    pub id: String,
    /// `"ok"`, `"warn"` or `"fail"`.
    pub status: String,
    /// Human-readable detail (English; shown verbatim in every language).
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SelfCheckReport {
    pub ok: bool,
    pub warnings: usize,
    pub failures: usize,
    /// `"ok"`, `"warn"` or `"fail"` – mapped to `selfcheck.*` in the UI.
    pub summary: String,
    pub items: Vec<SelfCheckItem>,
    pub generated_at_unix_ms: u64,
    /// Plain-text rendering for logs and `--selfcheck`.
    pub text: String,
}

fn item(id: &str, status: &str, detail: impl Into<String>) -> SelfCheckItem {
    SelfCheckItem {
        id: id.to_string(),
        status: status.to_string(),
        detail: detail.into(),
    }
}

/// Decide the autostart check from its inputs. Pure so it can be unit-tested.
pub fn evaluate_autostart(
    enabled: bool,
    entry: Option<&str>,
    expected: &str,
) -> (&'static str, String) {
    match (enabled, entry) {
        (true, Some(actual)) if actual.trim().eq_ignore_ascii_case(expected.trim()) => {
            ("ok", format!("Enabled: {}", expected.trim()))
        }
        (true, Some(actual)) => (
            "fail",
            format!("Registry entry points elsewhere: {actual} (expected {expected})"),
        ),
        (true, None) => (
            "fail",
            "Enabled in settings but the HKCU Run entry is missing".into(),
        ),
        (false, None) => ("ok", "Disabled (no registry entry)".into()),
        (false, Some(actual)) => (
            "warn",
            format!("Disabled in settings but a stale registry entry exists: {actual}"),
        ),
    }
}

/// Decide the hotkey check from the binding report. Pure.
pub fn evaluate_hotkeys(reports: &[BindingReport]) -> (&'static str, String) {
    let unusable: Vec<String> = reports
        .iter()
        .filter_map(|r| match (&r.availability, r.chord.as_ref()) {
            (BindingAvailability::Unavailable(msg), _) => {
                Some(format!("{}: {msg}", actions::meta(r.action).label))
            }
            _ => None,
        })
        .collect();
    let with_conflicts: Vec<String> = reports
        .iter()
        .filter(|r| {
            !r.conflicts.is_empty() && matches!(r.availability, BindingAvailability::Warning(_))
        })
        .map(|r| actions::meta(r.action).label.to_string())
        .collect();
    let bound = reports.iter().filter(|r| r.chord.is_some()).count();
    if !with_conflicts.is_empty() {
        return (
            "warn",
            format!(
                "Shared shortcuts (only the first matching action runs): {}",
                with_conflicts.join(", ")
            ),
        );
    }
    if !unusable.is_empty() {
        return (
            "warn",
            format!("Unusable bindings are ignored: {}", unusable.join("; ")),
        );
    }
    ("ok", format!("{bound} binding(s) valid, no conflicts"))
}

/// Summarize items into (ok, warnings, failures, summary code).
pub fn summarize(items: &[SelfCheckItem]) -> (bool, usize, usize, String) {
    let warnings = items.iter().filter(|i| i.status == "warn").count();
    let failures = items.iter().filter(|i| i.status == "fail").count();
    let summary = if failures > 0 {
        "fail"
    } else if warnings > 0 {
        "warn"
    } else {
        "ok"
    };
    (failures == 0, warnings, failures, summary.to_string())
}

/// Render a report as plain text for logs / `--selfcheck`.
pub fn report_text(items: &[SelfCheckItem]) -> String {
    let (ok, warnings, failures, _) = summarize(items);
    let mut out = String::new();
    out.push_str(&format!(
        "Luma Overlay {} self-check\n",
        env!("CARGO_PKG_VERSION")
    ));
    out.push_str(&format!(
        "Result: {} ({} failed, {} warning(s))\n",
        if ok { "PASS" } else { "FAIL" },
        failures,
        warnings
    ));
    for i in items {
        let tag = match i.status.as_str() {
            "ok" => "OK  ",
            "warn" => "WARN",
            _ => "FAIL",
        };
        out.push_str(&format!("[{tag}] {:<10} {}\n", i.id, i.detail));
    }
    out
}

fn finish(mut items: Vec<SelfCheckItem>) -> SelfCheckReport {
    let (ok, warnings, failures, summary) = summarize(&items);
    // Keep the output order stable and readable (hook, webview, autostart, config, hotkeys, fonts, dpi).
    let order = |id: &str| {
        CHECK_IDS
            .iter()
            .position(|x| *x == id)
            .unwrap_or(usize::MAX)
    };
    items.sort_by_key(|i| order(&i.id));
    let text = report_text(&items);
    SelfCheckReport {
        ok,
        warnings,
        failures,
        summary,
        items,
        generated_at_unix_ms: now_unix_ms(),
        text,
    }
}

/// Run every check against the live controller. Does not mutate settings.
pub fn run(controller: &AppController) -> SelfCheckReport {
    let settings = controller.settings.read().clone();
    let mut items = Vec::new();

    // 1. Keyboard hook (real round-trip liveness probe, not just a flag).
    match &controller.hotkeys {
        Some(hk) if settings.hotkeys.enabled => {
            if hk.probe() {
                items.push(item(
                    "hook",
                    "ok",
                    format!(
                        "Low-level keyboard hook answered a live probe (thread {})",
                        hk.thread_id()
                    ),
                ));
            } else {
                items.push(item(
                    "hook",
                    "fail",
                    "The low-level keyboard hook did not respond to a liveness probe",
                ));
            }
        }
        Some(hk) => items.push(item("hook", "ok", format!("Hook installed (thread {}) but global hotkeys are disabled in settings", hk.thread_id()))),
        None if controller.is_readonly_bootstrap() => {
            // Read-only `--selfcheck` starts no background threads; probe the
            // hook with a short-lived listener and shut it down again.
            match crate::hotkeys::manager::HotkeyManager::start() {
                Ok(m) => {
                    let alive = m.probe();
                    let tid = m.thread_id();
                    m.shutdown();
                    if alive {
                        items.push(item(
                            "hook",
                            "ok",
                            format!("Low-level keyboard hook answered a live probe (thread {tid})"),
                        ));
                    } else {
                        items.push(item(
                            "hook",
                            "fail",
                            "The low-level keyboard hook did not respond to a liveness probe",
                        ));
                    }
                }
                Err(e) => items.push(item(
                    "hook",
                    "fail",
                    format!("The keyboard hook could not be started in this session: {e}"),
                )),
            }
        }
        None => items.push(item("hook", "fail", "The keyboard hook could not be started in this session; global shortcuts are unavailable")),
    }

    // 2. WebView2 runtime (needed only for the settings window).
    match win::webview2_version() {
        Some(v) => items.push(item("webview", "ok", format!("WebView2 runtime {v}"))),
        None => items.push(item("webview", "warn", "WebView2 runtime was not detected; the settings window may not open (the overlay itself is native)")),
    }

    // 3. Autostart registry entry.
    let expected = win::autostart_command().unwrap_or_default();
    let entry = win::autostart_entry();
    let (st, detail) = evaluate_autostart(
        settings.general.launch_at_startup,
        entry.as_deref(),
        &expected,
    );
    items.push(item("autostart", st, detail));

    // 4. Config folder writability.
    let dir = controller.store.directory();
    let probe = dir.join(format!(".luma-selfcheck-{}.tmp", std::process::id()));
    let write_res = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&probe, b"ok"))
        .and_then(|_| std::fs::remove_file(&probe));
    match write_res {
        Ok(()) => items.push(item("config", "ok", format!("Writable: {}", dir.display()))),
        Err(e) => items.push(item(
            "config",
            "fail",
            format!("Cannot write to {}: {e}", dir.display()),
        )),
    }

    // 5. Hotkey conflicts from the saved configuration.
    let reports = actions::validate_bindings(&settings.hotkeys.bindings);
    let (st, detail) = evaluate_hotkeys(&reports);
    items.push(item("hotkeys", st, detail));

    // 6. Fonts.
    let families = controller.fonts.families().len();
    if families > 0 {
        items.push(item(
            "fonts",
            "ok",
            format!("{families} system font families loaded"),
        ));
    } else {
        items.push(item(
            "fonts",
            "fail",
            "No system fonts were loaded; text rendering will be empty",
        ));
    }

    // 7. DPI awareness.
    let dpi = win::dpi_awareness_name();
    if dpi.starts_with("Per-Monitor") {
        items.push(item("dpi", "ok", format!("Process DPI awareness: {dpi}")));
    } else {
        items.push(item(
            "dpi",
            "warn",
            format!("Process DPI awareness is {dpi}, expected Per-Monitor V2"),
        ));
    }

    let report = finish(items);
    if report.ok {
        tracing::info!(warnings = report.warnings, "Self-check passed");
    } else {
        tracing::warn!(
            failures = report.failures,
            warnings = report.warnings,
            "Self-check reported problems"
        );
    }
    for line in report.text.lines().skip(1) {
        tracing::info!(target: "luma_overlay_lib::selfcheck", "{line}");
    }
    report
}

/// Write the latest self-check report next to the logs so `--selfcheck` has a
/// durable result even when the release binary has no console attached.
pub fn write_report_file(
    log_dir: &std::path::Path,
    report: &SelfCheckReport,
) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(log_dir)
        .map_err(|e| format!("Could not create {}: {e}", log_dir.display()))?;
    let path = log_dir.join("selfcheck-report.txt");
    match std::fs::write(&path, &report.text) {
        Ok(()) => Ok(path),
        Err(e) => {
            tracing::warn!(error = %e, "Could not write the self-check report file");
            Err(format!(
                "Could not write the self-check report {}: {e}",
                path.display()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkeys::actions::HotkeyAction;
    use crate::hotkeys::chord::Chord;
    use std::collections::BTreeMap;
    use std::str::FromStr;

    fn report(action: &str, chord: &str) -> BindingReport {
        let mut map = BTreeMap::new();
        map.insert(HotkeyAction::Undo, chord.to_string());
        let _ = action;
        actions::validate_bindings(&map)
            .into_iter()
            .find(|r| r.action == HotkeyAction::Undo)
            .unwrap()
    }

    #[test]
    fn autostart_evaluation_covers_all_states() {
        let expected = "\"C:\\Apps\\Luma\\luma-overlay.exe\" --autostart";
        assert_eq!(evaluate_autostart(true, Some(expected), expected).0, "ok");
        // case-insensitive comparison and trimmed whitespace
        assert_eq!(
            evaluate_autostart(
                true,
                Some(&format!("  {} ", expected.to_uppercase())),
                expected
            )
            .0,
            "ok"
        );
        let stale = evaluate_autostart(true, Some("\"D:\\Old\\luma.exe\""), expected);
        assert_eq!(stale.0, "fail");
        assert!(stale.1.contains("points elsewhere"));
        assert_eq!(evaluate_autostart(true, None, expected).0, "fail");
        assert_eq!(evaluate_autostart(false, None, expected).0, "ok");
        let leftover = evaluate_autostart(false, Some(expected), expected);
        assert_eq!(leftover.0, "warn");
        assert!(leftover.1.contains("stale"));
    }

    #[test]
    fn hotkey_evaluation_reports_clean_shared_and_unusable_bindings() {
        let mut clean = BTreeMap::new();
        clean.insert(HotkeyAction::Undo, "Ctrl+Z".to_string());
        clean.insert(HotkeyAction::Redo, "Ctrl+Y".to_string());
        let (st, detail) = evaluate_hotkeys(&actions::validate_bindings(&clean));
        assert_eq!(st, "ok");
        assert!(detail.contains("2 binding(s) valid"), "{detail}");

        // Same chord on two actions → conflict warning.
        let mut shared = clean.clone();
        shared.insert(HotkeyAction::Redo, "Ctrl+Z".to_string());
        let (st2, detail2) = evaluate_hotkeys(&actions::validate_bindings(&shared));
        assert_eq!(st2, "warn");
        assert!(detail2.contains("Shared shortcuts"), "{detail2}");

        // OS-reserved Win+ key → unusable binding warning (not a failure).
        let mut reserved = BTreeMap::new();
        reserved.insert(HotkeyAction::Undo, "Win+Z".to_string());
        let (st3, detail3) = evaluate_hotkeys(&actions::validate_bindings(&reserved));
        assert_eq!(st3, "warn");
        assert!(detail3.contains("Unusable"), "{detail3}");

        // Hold/Toggle sharing F1 intentionally is not a conflict.
        let mut pair = BTreeMap::new();
        pair.insert(HotkeyAction::HoldActivate, "F1".to_string());
        pair.insert(HotkeyAction::ToggleActivate, "F1".to_string());
        let (st4, _) = evaluate_hotkeys(&actions::validate_bindings(&pair));
        assert_eq!(st4, "ok");
        // sanity: chord parsing used by the helper
        assert!(Chord::from_str("Ctrl+Z").is_ok());
        let r = report("undo", "Ctrl+Z");
        assert!(r.chord.is_some());
    }

    #[test]
    fn summarize_orders_results_correctly() {
        let items = vec![
            item("hook", "ok", "fine"),
            item("webview", "warn", "old"),
            item("config", "ok", "writable"),
        ];
        let (ok, warnings, failures, summary) = summarize(&items);
        assert!(ok);
        assert_eq!((warnings, failures), (1, 0));
        assert_eq!(summary, "warn");

        let with_fail = vec![item("hook", "fail", "gone"), item("webview", "warn", "old")];
        let (ok2, w2, f2, s2) = summarize(&with_fail);
        assert!(!ok2);
        assert_eq!((w2, f2), (1, 1));
        assert_eq!(s2, "fail");

        let all_ok = vec![item("hook", "ok", "a"), item("dpi", "ok", "b")];
        assert_eq!(summarize(&all_ok), (true, 0, 0, "ok".to_string()));
    }

    #[test]
    fn finish_sorts_items_stably_and_renders_text_report() {
        let report = finish(vec![
            item("fonts", "ok", "193 families"),
            item("hook", "ok", "listening"),
            item("webview", "fail", "missing"),
        ]);
        let ids: Vec<&str> = report.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["hook", "webview", "fonts"]);
        assert!(!report.ok);
        assert_eq!(report.summary, "fail");
        assert!(!report.text.contains("PASS"));
        assert!(report.text.contains("[OK  ] hook"));
        assert!(report.text.contains("[FAIL] webview"));
        assert!(report.text.contains(env!("CARGO_PKG_VERSION")));
        assert!(report.text.contains("1 failed, 0 warning(s)"));
        assert!(report.generated_at_unix_ms > 0);
    }

    #[test]
    fn report_file_is_written_atomically_enough_for_diagnostics() {
        let dir = std::env::temp_dir().join(format!("luma-selfcheck-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let report = finish(vec![item("hook", "ok", "listening")]);
        let path = write_report_file(&dir, &report).expect("report written");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("PASS"));
        assert!(text.contains("hook"));
        // A path that cannot be created as a directory must report an error,
        // never a silent success.
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"file").unwrap();
        assert!(write_report_file(&blocker.join("logs"), &report).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_ids_are_unique_and_known() {
        let mut ids = std::collections::BTreeSet::new();
        for id in CHECK_IDS {
            assert!(ids.insert(*id), "duplicate check id {id}");
        }
        assert_eq!(ids.len(), 7);
        for id in [
            "hook",
            "webview",
            "autostart",
            "config",
            "hotkeys",
            "fonts",
            "dpi",
        ] {
            assert!(ids.contains(id));
        }
    }
}
