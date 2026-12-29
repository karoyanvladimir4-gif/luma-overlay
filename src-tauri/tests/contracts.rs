//! Repository-level contract tests for security configuration, supply-chain
//! files, pinned tooling and the embedded localization catalogue.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri sits inside the repository")
        .to_path_buf()
}

fn read_json(rel: &str) -> serde_json::Value {
    let path = repo_root().join(rel);
    let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

#[test]
fn security_configuration_contract() {
    let conf = read_json("src-tauri/tauri.conf.json");
    assert_eq!(conf["version"], "1.2.3", "version must stay 1.2.3");
    let csp = conf["app"]["security"]["csp"]
        .as_str()
        .expect("CSP must be enabled (not null)");
    for directive in [
        "default-src 'self'",
        "script-src 'self'",
        "object-src 'none'",
        "base-uri 'self'",
        "frame-ancestors 'none'",
        "connect-src ipc: http://ipc.localhost",
    ] {
        assert!(csp.contains(directive), "CSP missing `{directive}`: {csp}");
    }
    assert!(
        conf["app"]["windows"]
            .as_array()
            .expect("windows array")
            .is_empty(),
        "main window must be created lazily in Rust, not eagerly by tauri.conf"
    );
    let caps = read_json("src-tauri/capabilities/default.json");
    assert_eq!(caps["windows"], serde_json::json!(["main"]));
    let perms: Vec<&str> = caps["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    // Minimal core surface: no blanket `core:default`; events + explicit
    // window permissions only.
    assert!(!perms.contains(&"core:default"));
    assert!(perms.contains(&"core:event:allow-listen"));
    assert!(!perms
        .iter()
        .any(|p| p.contains("shell") || p.contains("fs:")));
    // Every application command is individually allowed (CORE-01 ACL);
    // nothing is callable just because it is registered in invoke_handler.
    let commands = [
        "bootstrap",
        "get_state",
        "get_diagnostics",
        "update_settings",
        "reset_all_settings",
        "reset_settings_section",
        "export_settings_profile",
        "import_settings_profile",
        "pick_file",
        "copy_region_to_clipboard",
        "reset_hotkeys_to_defaults",
        "validate_hotkey",
        "hotkey_reports",
        "set_hotkey_recording",
        "ui_hotkey_fallback",
        "insert_shape",
        "insert_image_file",
        "insert_clipboard_image",
        "history_jump",
        "selection_action",
        "set_active",
        "toggle_active",
        "overlay_action",
        "set_mouse_mode",
        "list_windows",
        "pick_folder",
        "export_preview",
        "export_now",
        "copy_canvas_image",
        "reveal_path",
        "open_app_folder",
        "begin_region_selection",
        "cancel_region_selection",
        "hide_main_window",
        "get_i18n",
        "run_self_check",
        "list_fonts",
        "copy_clipboard",
        "color_formats",
        "create_dsl_shapes",
        "save_session",
        "list_sessions",
        "load_session",
        "delete_session",
        "restore_recovery",
        "discard_recovery",
        "collect_diagnostics_report",
        "open_log_file",
    ];
    for cmd in commands {
        let perm = format!("allow-{}", cmd.replace('_', "-"));
        assert!(
            perms.contains(&perm.as_str()),
            "capability is missing {perm}"
        );
    }
    let build_rs = fs::read_to_string(repo_root().join("src-tauri/build.rs")).unwrap();
    assert!(
        build_rs.contains("AppManifest") && build_rs.contains("commands(COMMANDS)"),
        "build.rs must declare the application command manifest"
    );

    // Notices/License are bundled next to the app.
    let resources = &conf["bundle"]["resources"];
    assert_eq!(resources["../LICENSE"], "LICENSE");
    assert_eq!(
        resources["../THIRD_PARTY_NOTICES.md"],
        "THIRD_PARTY_NOTICES.md"
    );
}

#[test]
fn supply_chain_and_tooling_files_exist() {
    let root = repo_root();
    let license = fs::read_to_string(root.join("LICENSE")).expect("LICENSE");
    assert!(license.contains("MIT License"));
    let notices = fs::read_to_string(root.join("THIRD_PARTY_NOTICES.md")).expect("notices");
    for mpl in [
        "cssparser",
        "cssparser-macros",
        "dtoa-short",
        "option-ext",
        "selectors",
    ] {
        assert!(notices.contains(mpl), "notices missing MPL package {mpl}");
    }
    assert!(notices.contains("Mozilla Public License"));
    let mpl_text = fs::read_to_string(root.join("licenses/MPL-2.0.txt")).expect("MPL text");
    assert!(mpl_text.len() > 10_000);

    let cargo = fs::read_to_string(root.join("src-tauri/Cargo.toml")).expect("Cargo.toml");
    assert!(cargo.contains("license = \"MIT\""));
    assert!(cargo.contains("version = \"1.2.3\""));
    assert!(!cargo.contains("version = \"2.0.0\""));
    assert!(cargo.contains("name = \"core_bench\""));

    let deny = fs::read_to_string(root.join("deny.toml")).expect("deny.toml");
    assert!(deny.contains("\"MPL-2.0\""));
    assert!(deny.contains("yanked = \"deny\""));

    let toolchain = fs::read_to_string(root.join("rust-toolchain.toml")).expect("toolchain");
    assert!(toolchain.contains("1.100.1"));
    assert!(root.join(".github/workflows/ci.yml").exists());
    assert!(root.join(".github/workflows/release.yml").exists());
    assert!(root.join("scripts/build.ps1").exists());
    assert!(root.join("scripts/e2e-smoke.cjs").exists());
    assert!(root
        .join("scripts/generate-third-party-notices.cjs")
        .exists());
    assert!(root.join("scripts/generate-sbom.cjs").exists());
    // Pinned Tauri CLI in both workflows.
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
    assert!(ci.contains("@tauri-apps/cli@2.13.1"));
    assert!(!ci.contains("@tauri-apps/cli@2 "));
}

#[test]
fn localization_catalog_is_complete_and_nonempty() {
    let root = repo_root();
    let locales_dir = root.join("locales");
    let en: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&fs::read_to_string(locales_dir.join("en.json")).unwrap()).unwrap();
    assert!(
        en.len() >= 600,
        "expected the full phrase-key UI catalogue, got {} keys",
        en.len()
    );
    let en_keys: BTreeSet<&String> = en.keys().collect();
    let mut files = Vec::new();
    for entry in fs::read_dir(&locales_dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".json") {
            files.push(name);
        }
    }
    assert_eq!(files.len(), 13, "13 locale files expected, got {files:?}");
    for file in &files {
        let map: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&fs::read_to_string(locales_dir.join(file)).unwrap()).unwrap();
        let keys: BTreeSet<&String> = map.keys().collect();
        assert_eq!(&keys, &en_keys, "{file} key set differs from en.json");
        for (k, v) in &map {
            let s = v
                .as_str()
                .unwrap_or_else(|| panic!("{file}.{k} is not a string"));
            assert!(!s.trim().is_empty(), "{file}.{k} is empty");
            assert!(!s.contains('\u{FFFD}'), "{file}.{k} has U+FFFD");
            let expected = en[k].as_str().unwrap();
            if expected.contains('{') {
                assert_eq!(
                    s.matches('{').count(),
                    expected.matches('{').count(),
                    "{file}.{k} placeholder count differs from English"
                );
            }
        }
        // The Language page's explanatory note must not still carry the old
        // "older pages remain English" disclaimer in any language.
        let note = map["language.note"].as_str().unwrap();
        assert!(
            !note.contains("1.0.1") && !note.contains("1.0.0"),
            "{file} language.note is stale: {note}"
        );
    }
    // The Russian and Armenian catalogues must genuinely translate every key.
    for lang in ["ru", "hy"] {
        let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
            &fs::read_to_string(locales_dir.join(format!("{lang}.json"))).unwrap(),
        )
        .unwrap();
        let same = map
            .iter()
            .filter(|(k, v)| v.as_str() == en[*k].as_str())
            .count();
        assert_eq!(
            same, 0,
            "{lang}.json still has {same} untranslated English values"
        );
    }
}

#[test]
fn docs_reference_current_numbers_and_policies() {
    let root = repo_root();
    let readme = fs::read_to_string(root.join("README.md")).unwrap();
    assert!(
        readme.contains("92 commands"),
        "README should document 74 palette commands"
    );
    assert!(
        !readme.contains("70 commands"),
        "README still quotes the old palette count"
    );
    assert!(!readme.contains("69 commands"));
    assert!(
        readme.contains("settings.corrupt-<timestamp>.json")
            || readme.contains("settings.corrupt-")
    );
    let readme_ru = fs::read_to_string(root.join("README.ru.md")).unwrap();
    assert!(
        readme_ru.contains("92 команд"),
        "Russian README should document 74 palette commands"
    );
    assert!(
        !readme_ru.contains("70 команд"),
        "Russian README still quotes the old palette count"
    );
    assert!(!readme_ru.contains("69 команд"));
    assert!(
        !readme_ru.contains("Остаются на английском")
            && !readme_ru.contains("остаются на английском"),
        "Russian README still claims pages remain English"
    );
    assert!(
        readme_ru.contains("settings.corrupt-<timestamp>.json")
            || readme_ru.contains("settings.corrupt-")
    );
    let testing = fs::read_to_string(root.join("docs/TESTING.md")).unwrap();
    assert!(testing.contains("92 команд"));
}
