//! Local, private settings persistence. No network, no telemetry.

use super::settings::{AppSettings, SETTINGS_VERSION};
use directories::ProjectDirs;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tracing::{info, warn};

pub const SETTINGS_FILE_NAME: &str = "settings.json";
/// Prefix of timestamped backups of unreadable/corrupt settings files.
pub const CORRUPT_BACKUP_PREFIX: &str = "settings.corrupt";
/// Largest settings file we are willing to read into memory (2 MiB).
pub const MAX_SETTINGS_BYTES: u64 = 2 * 1024 * 1024;

static ATOMIC_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
fn replace_file_write_through(from: &Path, to: &Path) -> io::Result<()> {
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(
            lp_existing_filename: *const u16,
            lp_new_filename: *const u16,
            dw_flags: u32,
        ) -> i32;
    }
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    let wide = |p: &Path| -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let from_w = wide(from);
    let to_w = wide(to);
    // SAFETY: both buffers are NUL-terminated UTF-16 paths valid for the call.
    let ok = unsafe {
        MoveFileExW(
            from_w.as_ptr(),
            to_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file_write_through(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Durable, collision-free atomic file replacement: write to a unique temp file
/// in the destination directory, flush it to disk, then atomically rename it over
/// `path`. Concurrent writers never share a temp file name.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let nonce = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), nonce));
    let result = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // On Windows MoveFileExW with REPLACE_EXISTING | WRITE_THROUGH
        // atomically replaces the destination and waits for the metadata
        // update; concurrent writers may transiently hit a sharing violation
        // while another thread replaces the same target, so retry briefly.
        let mut last_error = None;
        for attempt in 0..40u32 {
            match replace_file_write_through(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e)
                    if e.kind() == io::ErrorKind::PermissionDenied
                        || e.raw_os_error() == Some(32) =>
                {
                    last_error = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(
                        1 + u64::from(attempt % 8),
                    ));
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_error.unwrap_or_else(|| io::Error::other("atomic replace failed")))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn unique_corrupt_backup(dir: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    for n in 0..1000u32 {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!("-{n}")
        };
        let candidate = dir.join(format!("{CORRUPT_BACKUP_PREFIX}-{stamp}{suffix}.json"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{CORRUPT_BACKUP_PREFIX}-{stamp}-overflow.json"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadOutcome {
    /// File did not exist yet; defaults are in use.
    Fresh,
    Loaded,
    /// An older config version (e.g. 1.0.0) was upgraded; it should be re-saved.
    Migrated {
        from: u32,
    },
    /// File was unreadable or corrupt; it was preserved as a backup and defaults are in use.
    Recovered {
        backup: PathBuf,
    },
    /// File was written by a newer version of Luma Overlay. Defaults are used
    /// in memory and the file must not be overwritten.
    NewerVersion {
        found: u32,
    },
    /// File could not be read (I/O error, too large, not UTF-8). Nothing on
    /// disk was changed; defaults are used in memory and the file must not be
    /// overwritten with defaults.
    Unreadable {
        error: String,
    },
}

impl LoadOutcome {
    /// True when the settings file on disk must be left untouched this session.
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            LoadOutcome::NewerVersion { .. } | LoadOutcome::Unreadable { .. }
        )
    }
}

#[derive(Clone, Debug)]
pub struct SettingsStore {
    path: PathBuf,
}

/// Create `dir` if needed and verify it is writable by creating and removing a
/// small unique probe file. Used for portable-mode directories.
pub fn probe_dir_writable(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let nonce = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(
        ".luma-write-probe-{}-{nonce}.tmp",
        std::process::id()
    ));
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|mut f| f.write_all(b"ok"))
        .and_then(|_| fs::remove_file(&probe));
    match result {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&probe);
            Err(format!("{} is not writable: {e}", dir.display()))
        }
    }
}

impl SettingsStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `%APPDATA%\Luma\Luma Overlay\config\settings.json`
    ///
    /// Never falls back to a path relative to the current directory: that
    /// would silently scatter settings wherever the process happened to start.
    pub fn default_store() -> Self {
        let dir = ProjectDirs::from("com", "Luma", "Luma Overlay")
            .map(|p| p.config_dir().to_path_buf())
            .or_else(|| {
                std::env::var_os("APPDATA").map(|appdata| {
                    PathBuf::from(appdata)
                        .join("Luma")
                        .join("Luma Overlay")
                        .join("config")
                })
            })
            .unwrap_or_else(|| std::env::temp_dir().join("Luma Overlay").join("config"));
        Self::new(dir.join(SETTINGS_FILE_NAME))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn directory(&self) -> PathBuf {
        self.path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn read_bounded(path: &Path) -> Result<String, String> {
        let meta = fs::metadata(path).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("settings path is not a regular file".into());
        }
        if meta.len() > MAX_SETTINGS_BYTES {
            return Err(format!(
                "settings file is too large ({} bytes, limit {MAX_SETTINGS_BYTES})",
                meta.len()
            ));
        }
        let file = fs::File::open(path).map_err(|e| e.to_string())?;
        let mut raw = String::new();
        file.take(MAX_SETTINGS_BYTES + 1)
            .read_to_string(&mut raw)
            .map_err(|e| e.to_string())?;
        if raw.len() as u64 > MAX_SETTINGS_BYTES {
            return Err("settings file exceeds the size limit".into());
        }
        Ok(raw)
    }

    pub fn load(&self) -> (AppSettings, LoadOutcome) {
        let raw = match fs::metadata(&self.path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return (AppSettings::default(), LoadOutcome::Fresh);
            }
            Err(err) => {
                warn!(error = %err, path = %self.path.display(), "Could not access settings file; leaving it untouched");
                return (
                    AppSettings::default(),
                    LoadOutcome::Unreadable {
                        error: err.to_string(),
                    },
                );
            }
            Ok(_) => match Self::read_bounded(&self.path) {
                Ok(raw) => raw,
                Err(error) => {
                    warn!(error = %error, path = %self.path.display(), "Could not read settings file; leaving it untouched and using defaults");
                    return (AppSettings::default(), LoadOutcome::Unreadable { error });
                }
            },
        };

        let raw = raw.trim_start_matches('\u{feff}'); // tolerate files saved with a UTF-8 BOM
        let value: serde_json::Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(err) => {
                warn!(error = %err, path = %self.path.display(), "Settings file is not valid JSON; backing it up and restoring defaults");
                let backup = self.backup_corrupt_file();
                if let Err(e) = self.save(&AppSettings::default()) {
                    warn!(error = %e, "Could not rewrite default settings");
                }
                return (AppSettings::default(), LoadOutcome::Recovered { backup });
            }
        };
        let found = value
            .get("version")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .min(u32::MAX as u64) as u32;
        if found > SETTINGS_VERSION {
            warn!(
                found,
                supported = SETTINGS_VERSION,
                path = %self.path.display(),
                "Settings were written by a newer version of Luma Overlay; using defaults in memory and keeping the file untouched"
            );
            return (AppSettings::default(), LoadOutcome::NewerVersion { found });
        }
        match AppSettings::from_json_value_lossy(value) {
            Ok(parsed) => {
                if !parsed.warnings.is_empty() {
                    for warning in &parsed.warnings {
                        warn!(warning = %warning, path = %self.path.display(), "A settings section was invalid and reset to defaults");
                    }
                    let backup = self.backup_corrupt_file();
                    // Persist the repaired document: valid sections keep the
                    // user's values, only the broken section falls back.
                    if let Err(err) = self.save(&parsed.settings) {
                        warn!(error = %err, "Could not persist repaired settings");
                    }
                    return (parsed.settings, LoadOutcome::Recovered { backup });
                }
                if parsed.migrated {
                    info!(path = %self.path.display(), from = parsed.from_version, to = SETTINGS_VERSION, "Settings migrated");
                    (
                        parsed.settings,
                        LoadOutcome::Migrated {
                            from: parsed.from_version,
                        },
                    )
                } else {
                    info!(path = %self.path.display(), "Settings loaded");
                    (parsed.settings, LoadOutcome::Loaded)
                }
            }
            Err(err) => {
                warn!(error = %err, path = %self.path.display(), "Settings file is invalid; backing it up and restoring defaults");
                let backup = self.backup_corrupt_file();
                if let Err(e) = self.save(&AppSettings::default()) {
                    warn!(error = %e, "Could not rewrite default settings");
                }
                (AppSettings::default(), LoadOutcome::Recovered { backup })
            }
        }
    }

    /// Copy the current settings file to a unique timestamped backup. Does not
    /// modify `settings.json`; the caller decides what valid content to write.
    fn backup_corrupt_file(&self) -> PathBuf {
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        // Every corruption gets its own timestamped copy. Never overwrite or
        // discard an earlier corrupt file: it may be the only copy of a
        // user's settings that can still be repaired by hand.
        let backup = unique_corrupt_backup(dir);
        match fs::copy(&self.path, &backup) {
            Ok(_) => {
                info!(path = %backup.display(), "Backed up corrupt settings file");
                backup
            }
            Err(err) => {
                warn!(error = %err, "Could not back up corrupt settings file");
                PathBuf::new()
            }
        }
    }

    /// Write settings atomically and durably: unique temp file → flush → fsync → rename.
    ///
    /// Writes unconditionally. Callers that honor read-only sessions (newer
    /// version / unreadable file) must check [`LoadOutcome::is_read_only`]
    /// before calling this.
    /// Rotate up to three copies of the last known-good settings document so
    /// a corrupt/partially written save can always be rolled back by hand.
    fn rotate_backups(&self, dir: &Path) {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "settings.json".into());
        for gen in (1..=3).rev() {
            let src = if gen == 1 {
                self.path.clone()
            } else {
                dir.join(format!("{name}.bak.{}", gen - 1))
            };
            let dst = dir.join(format!("{name}.bak.{gen}"));
            if src.exists() {
                let _ = fs::copy(&src, &dst);
            }
        }
    }

    pub fn save(&self, settings: &AppSettings) -> io::Result<()> {
        let dir = self.directory();
        fs::create_dir_all(&dir)?;
        let json = serde_json::to_string_pretty(settings).map_err(io::Error::other)?;
        self.rotate_backups(&dir);
        write_atomic(&self.path, json.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::{ActivationMode, DisplayMode, ExportRegion, ExportScope};
    use tempfile::tempdir;

    #[test]
    fn missing_file_returns_defaults() {
        let dir = tempdir().unwrap();
        let store = SettingsStore::new(dir.path().join("settings.json"));
        let (settings, outcome) = store.load();
        assert_eq!(outcome, LoadOutcome::Fresh);
        assert_eq!(settings, AppSettings::default());
    }

    #[test]
    fn save_then_load_round_trips_every_section() {
        let dir = tempdir().unwrap();
        let store = SettingsStore::new(dir.path().join("nested").join("settings.json"));
        let mut s = AppSettings::default();
        s.overlay.activation_mode = ActivationMode::Toggle;
        s.overlay.display_mode = DisplayMode::FloatingPanel;
        s.drawing.color = "#34C759".into();
        s.drawing.size = 12.5;
        s.appearance.accent = "#FF9F0A".into();
        s.export.scope = ExportScope::SelectedRegion;
        s.export.region = Some(ExportRegion {
            x: 1.0,
            y: 2.0,
            width: 300.0,
            height: 200.0,
        });
        s.export.jpeg_quality = 77;
        s.general.close_to_tray = false;
        store.save(&s).unwrap();

        let (loaded, outcome) = store.load();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(loaded, s);
    }

    #[test]
    fn corrupt_file_is_backed_up_and_defaults_restored() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{ this is not valid json !!").unwrap();
        let store = SettingsStore::new(&path);
        let (loaded, outcome) = store.load();
        assert_eq!(loaded, AppSettings::default());
        match outcome {
            LoadOutcome::Recovered { backup } => {
                assert!(backup.exists());
                assert_eq!(
                    fs::read_to_string(&backup).unwrap(),
                    "{ this is not valid json !!"
                );
            }
            other => panic!("expected recovery, got {other:?}"),
        }
        // File was rewritten with valid defaults, so a second load succeeds.
        let (_, outcome2) = store.load();
        assert_eq!(outcome2, LoadOutcome::Loaded);
    }

    #[test]
    fn out_of_range_values_are_clamped_on_load() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = AppSettings::default();
        s.drawing.size = 9999.0;
        s.drawing.color = "bogus".into();
        s.export.jpeg_quality = 0;
        s.hotkeys.bindings.insert(
            crate::hotkeys::actions::HotkeyAction::Undo,
            "Ctrl+Nope".into(),
        );
        fs::write(&path, serde_json::to_string(&s).unwrap()).unwrap();
        let store = SettingsStore::new(&path);
        let (loaded, outcome) = store.load();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(loaded.drawing.size, 240.0);
        assert_eq!(loaded.drawing.color, "#FF3B30");
        assert_eq!(loaded.export.jpeg_quality, 1);
        assert!(!loaded
            .hotkeys
            .bindings
            .contains_key(&crate::hotkeys::actions::HotkeyAction::Undo));
    }

    #[test]
    fn legacy_v1_file_is_migrated_preserving_values_and_skipping_wizard() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let legacy = r##"{
            "version": 1,
            "general": { "launch_at_startup": false, "close_to_tray": false, "start_minimized": false },
            "drawing": { "color": "#0A84FF", "size": 18.0, "tool": "brush" },
            "performance": { "target_fps": 120, "max_undo_steps": 42 },
            "hotkeys": { "enabled": true, "bindings": { "hold_activate": "F9" } }
        }"##;
        fs::write(&path, legacy).unwrap();
        let store = SettingsStore::new(&path);
        let (s, outcome) = store.load();
        assert_eq!(outcome, LoadOutcome::Migrated { from: 1 });
        assert_eq!(s.version, 2);
        assert_eq!(s.drawing.color, "#0A84FF");
        assert_eq!(s.drawing.size, 18.0);
        assert_eq!(s.drawing.tool, crate::drawing::objects::ToolKind::Brush);
        assert_eq!(s.performance.target_fps, 120);
        assert_eq!(s.performance.max_undo_steps, 42);
        assert_eq!(
            s.hotkeys
                .bindings
                .get(&crate::hotkeys::actions::HotkeyAction::HoldActivate)
                .map(String::as_str),
            Some("F9")
        );
        assert!(
            s.general.first_run_done,
            "1.0.0 users must not be shown the wizard again"
        );
        assert_eq!(s.general.ui_language, "system");
        // Saving the migrated config and loading it again is stable.
        store.save(&s).unwrap();
        let (again, outcome2) = store.load();
        assert_eq!(outcome2, LoadOutcome::Loaded);
        assert_eq!(again, s);
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk["version"], 2);
        assert_eq!(on_disk["general"]["first_run_done"], true);
        assert_eq!(on_disk["performance"]["history_memory_mb"], 64);
    }

    #[test]
    fn fresh_writes_of_defaults_are_not_treated_as_migrations() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = SettingsStore::new(&path);
        store.save(&AppSettings::default()).unwrap();
        let (s, outcome) = store.load();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert!(
            !s.general.first_run_done,
            "a brand new install should get the wizard"
        );
    }

    #[test]
    fn repeated_corruption_preserves_every_backup() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = SettingsStore::new(&path);

        fs::write(&path, "first corrupt").unwrap();
        let (_, out1) = store.load();
        let b1 = match out1 {
            LoadOutcome::Recovered { backup } => backup,
            other => panic!("expected recovery, got {other:?}"),
        };
        assert!(b1.exists());

        fs::write(&path, "second corrupt").unwrap();
        let (_, out2) = store.load();
        let b2 = match out2 {
            LoadOutcome::Recovered { backup } => backup,
            other => panic!("expected recovery, got {other:?}"),
        };
        assert!(b2.exists());
        assert_eq!(fs::read_to_string(&b2).unwrap(), "second corrupt");
        assert_ne!(
            b1, b2,
            "second corruption must not overwrite the first backup"
        );

        let archived = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("settings.corrupt") && n.ends_with(".json")
            })
            .map(|e| fs::read_to_string(e.path()).unwrap())
            .collect::<Vec<_>>();
        assert!(archived.iter().any(|s| s == "first corrupt"));
        assert!(archived.iter().any(|s| s == "second corrupt"));
    }

    #[test]
    fn write_atomic_replaces_existing_and_leaves_no_temp_files() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("data.bin");
        write_atomic(&target, b"first").unwrap();
        write_atomic(&target, b"second").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second");
        let leftovers = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        // Concurrent writers never share a temp file; final content is one of
        // the complete documents (never a torn mix) and no temp files remain.
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let target = target.clone();
                let payload = format!("writer-{i}-{}", "x".repeat(256 + i * 7));
                std::thread::spawn(move || {
                    write_atomic(&target, payload.as_bytes()).unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let final_bytes = fs::read(&target).unwrap();
        assert!(final_bytes.starts_with(b"writer-"));
        let leftovers = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn failed_replace_keeps_the_original_file_intact() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("data.bin");
        write_atomic(&target, b"original").unwrap();
        let mut perms = fs::metadata(&target).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&target, perms).unwrap();
        let result = write_atomic(&target, b"replacement");
        let mut perms = fs::metadata(&target).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&target, perms).unwrap();
        assert!(result.is_err(), "read-only target must reject replacement");
        assert_eq!(fs::read(&target).unwrap(), b"original");
        let leftovers = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn settings_saves_rotate_last_three_good_backups() {
        let dir = tempdir().unwrap();
        let store = SettingsStore::new(dir.path().join("settings.json"));
        for size in [3.0f32, 5.0, 7.0, 9.0] {
            let mut s = AppSettings::default();
            s.drawing.size = size;
            store.save(&s).unwrap();
        }
        for gen in 1..=3 {
            let backup = dir.path().join(format!("settings.json.bak.{gen}"));
            assert!(backup.exists(), "backup {gen} missing");
            let (loaded, _) = SettingsStore::new(backup).load();
            assert!(loaded.drawing.size >= 3.0);
        }
        let (current, _) = store.load();
        assert_eq!(current.drawing.size, 9.0);
    }

    #[test]
    fn unknown_top_level_fields_are_ignored_for_forward_compatibility() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            r#"{"version":2,"future_section":{"x":1},"drawing":{"size":9.0}}"#,
        )
        .unwrap();
        let (s, outcome) = SettingsStore::new(&path).load();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(s.drawing.size, 9.0);
        // Legacy docs with unknown sections still migrate.
        fs::write(
            &path,
            r#"{"version":1,"future_section":{"x":1},"drawing":{"size":9.0}}"#,
        )
        .unwrap();
        let (s1, outcome1) = SettingsStore::new(&path).load();
        assert_eq!(outcome1, LoadOutcome::Migrated { from: 1 });
        assert_eq!(s1.drawing.size, 9.0);
        assert!(s1.general.first_run_done);
    }

    #[test]
    fn newer_settings_version_is_not_overwritten() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = r#"{"version":99,"drawing":{"size":33.0},"future":{"nested":true}}"#;
        fs::write(&path, original).unwrap();
        let (s, outcome) = SettingsStore::new(&path).load();
        assert_eq!(outcome, LoadOutcome::NewerVersion { found: 99 });
        assert!(outcome.is_read_only());
        assert_eq!(s, AppSettings::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let backups = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(CORRUPT_BACKUP_PREFIX)
            })
            .count();
        assert_eq!(
            backups, 0,
            "a newer settings file must not be treated as corrupt"
        );
    }

    #[test]
    fn one_invalid_section_does_not_discard_the_others() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = r##"{
            "version": 2,
            "general": { "close_to_tray": false, "ui_language": "de" },
            "drawing": { "size": "not-a-number" },
            "overlay": { "activation_mode": "toggle" },
            "export": { "directory": "\\\\attacker\\share" }
        }"##;
        fs::write(&path, original).unwrap();
        let store = SettingsStore::new(&path);
        let (s, outcome) = store.load();
        // The broken `drawing` section is reset, everything else survives.
        assert_eq!(s.drawing.size, AppSettings::default().drawing.size);
        assert!(!s.general.close_to_tray);
        assert_eq!(s.general.ui_language, "de");
        assert_eq!(s.overlay.activation_mode, ActivationMode::Toggle);
        assert_eq!(s.export.directory, "", "UNC export directory is dropped");
        match outcome {
            LoadOutcome::Recovered { backup } => {
                assert!(backup.exists(), "original file must be backed up");
                assert_eq!(fs::read_to_string(&backup).unwrap(), original);
            }
            other => panic!("expected recovery, got {other:?}"),
        }
        // Repaired file keeps the valid sections and loads cleanly next time.
        let (again, outcome2) = SettingsStore::new(&path).load();
        assert_eq!(outcome2, LoadOutcome::Loaded);
        assert_eq!(again.general.ui_language, "de");
        assert_eq!(again.overlay.activation_mode, ActivationMode::Toggle);
    }

    #[test]
    fn oversized_settings_file_is_left_untouched() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let huge = vec![b' '; (MAX_SETTINGS_BYTES + 1024) as usize];
        fs::write(&path, &huge).unwrap();
        let (s, outcome) = SettingsStore::new(&path).load();
        assert_eq!(s, AppSettings::default());
        match &outcome {
            LoadOutcome::Unreadable { error } => assert!(error.contains("too large"), "{error}"),
            other => panic!("expected unreadable, got {other:?}"),
        }
        assert!(outcome.is_read_only());
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            huge.len() as u64,
            "oversized file must not be rewritten while read-only"
        );
    }

    #[test]
    fn directory_with_traversal_or_device_names_is_rejected() {
        use crate::config::settings::{is_safe_local_absolute_path, sanitize_export_directory};
        assert!(is_safe_local_absolute_path(r"C:\Users\me\Pictures", 1024));
        assert!(!is_safe_local_absolute_path(r"\\server\share", 1024));
        assert!(!is_safe_local_absolute_path(r"\\?\C:\Windows", 1024));
        assert!(!is_safe_local_absolute_path(r"\\.\PhysicalDrive0", 1024));
        assert!(!is_safe_local_absolute_path(
            r"C:\Users\..\..\Windows",
            1024
        ));
        assert!(!is_safe_local_absolute_path("C:\\bad\"quote", 1024));
        assert!(!is_safe_local_absolute_path("C:\\bad\nnewline", 1024));
        assert!(!is_safe_local_absolute_path(r"C:\NUL", 1024));
        assert!(!is_safe_local_absolute_path(r"relative\folder", 1024));
        assert!(!is_safe_local_absolute_path(r"\\?\C:\x", 1024));
        let long = format!(r"C:\{}", "a".repeat(2000));
        assert!(!is_safe_local_absolute_path(&long, 1024));
        assert_eq!(
            sanitize_export_directory(r"C:\definitely-missing-luma-dir\x"),
            ""
        );
    }

    #[test]
    fn writable_directory_probe_creates_and_removes_its_file() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("portable");
        probe_dir_writable(&sub).unwrap();
        assert!(sub.is_dir());
        let leftovers = fs::read_dir(&sub).unwrap().flatten().count();
        assert_eq!(leftovers, 0, "probe file must be removed");
        let file = dir.path().join("not-a-dir");
        fs::write(&file, b"x").unwrap();
        assert!(probe_dir_writable(&file).is_err());
    }
}
