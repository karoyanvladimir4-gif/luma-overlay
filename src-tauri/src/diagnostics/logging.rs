//! Logging setup: console + optional daily rotating log file, both with
//! runtime-adjustable verbosity, plus a panic hook that records crashes.

use crate::config::settings::LogLevel;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{reload, EnvFilter, Layer};

/// Daily log files older than this are deleted at startup.
pub const LOG_RETENTION_DAYS: u64 = 14;
/// Total size budget for log files in the log directory.
pub const MAX_LOG_DIR_BYTES: u64 = 20 * 1024 * 1024;
/// `panic.log` is trimmed to its tail once it grows past this size.
pub const MAX_PANIC_LOG_BYTES: u64 = 1024 * 1024;

pub struct LogHandle {
    pub log_dir: PathBuf,
    /// Crash-only log written by the panic hook (kept separate from daily logs).
    pub panic_log: PathBuf,
    set_levels: Box<dyn Fn(LogLevel, bool) + Send + Sync>,
    _file_guard: Option<tracing_appender::non_blocking::WorkerGuard>,
}

impl LogHandle {
    /// Change verbosity at runtime; `file` toggles file logging on/off.
    pub fn apply(&self, level: LogLevel, file: bool) {
        (self.set_levels)(level, file);
    }

    /// Path of the newest existing daily log (`luma.log.YYYY-MM-DD`, UTC), or
    /// today's expected path when no log file has been written yet.
    pub fn current_log_file(&self) -> PathBuf {
        newest_daily_log(&self.log_dir)
            .unwrap_or_else(|| expected_daily_log(&self.log_dir, now_unix_ms()))
    }
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `tracing_appender::rolling::daily` names files `<prefix>.YYYY-MM-DD` in UTC.
fn expected_daily_log(dir: &std::path::Path, unix_ms: u64) -> PathBuf {
    let stamp = crate::session::format_timestamp(unix_ms);
    let date = format!("{}-{}-{}", &stamp[0..4], &stamp[4..6], &stamp[6..8]);
    dir.join(format!("luma.log.{date}"))
}

fn newest_daily_log(dir: &std::path::Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("luma.log.") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().ok()?;
            Some((modified, name, entry.path()))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, _, path)| path)
}

pub fn log_directory() -> PathBuf {
    directories::ProjectDirs::from("com", "Luma", "Luma Overlay")
        .map(|p| p.data_local_dir().join("logs"))
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|d| {
                PathBuf::from(d)
                    .join("Luma")
                    .join("Luma Overlay")
                    .join("logs")
            })
        })
        .unwrap_or_else(|| std::env::temp_dir().join("Luma Overlay").join("logs"))
}

/// Delete daily log files by age and then by total size, always keeping the
/// newest daily log. Returns the number of removed files.
pub fn prune_logs_at(
    dir: &Path,
    now: SystemTime,
    max_age_days: u64,
    max_total_bytes: u64,
) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut logs: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("luma.log.") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                meta.len(),
                entry.path(),
            ))
        })
        .collect();
    logs.sort_by_key(|l| l.0);
    let mut removed = 0usize;
    let cutoff = now.checked_sub(Duration::from_secs(max_age_days.saturating_mul(86_400)));
    if let Some(cutoff) = cutoff {
        let mut kept = Vec::with_capacity(logs.len());
        for log in logs {
            if log.0 < cutoff && std::fs::remove_file(&log.2).is_ok() {
                removed += 1;
            } else {
                kept.push(log);
            }
        }
        logs = kept;
    }
    // Size budget: drop the oldest files (never the newest one) until the
    // directory fits.
    let mut total: u64 = logs.iter().map(|l| l.1).sum();
    while total > max_total_bytes && logs.len() > 1 {
        let oldest = logs.remove(0);
        total = total.saturating_sub(oldest.1);
        if std::fs::remove_file(&oldest.2).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn prune_logs(dir: &Path) -> usize {
    prune_logs_at(
        dir,
        SystemTime::now(),
        LOG_RETENTION_DAYS,
        MAX_LOG_DIR_BYTES,
    )
}

/// Trim `panic.log` to its most recent lines when it exceeds `max_bytes`.
pub fn cap_panic_log(path: &Path, max_bytes: u64) -> std::io::Result<()> {
    let len = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if len <= max_bytes {
        return Ok(());
    }
    let keep = (max_bytes / 2).max(1) as usize;
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(len - keep as u64))?;
    let mut tail = Vec::with_capacity(keep);
    file.read_to_end(&mut tail)?;
    // Start at a line boundary so the first retained panic entry is intact.
    let start = tail
        .iter()
        .position(|b| *b == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let tail = &tail[start.min(tail.len())..];
    let mut out = OpenOptions::new().write(true).truncate(true).open(path)?;
    out.write_all(tail)?;
    out.sync_all()?;
    Ok(())
}

fn parse_filter(level: LogLevel) -> EnvFilter {
    // Keep noisy dependencies quieter unless the user asks for trace logging.
    let base = level.as_filter();
    let filter = match level {
        LogLevel::Trace => "trace".to_string(),
        LogLevel::Debug => "debug".to_string(),
        _ => format!("{base},tao=warn,wry=warn,tauri=warn,hyper=warn,reqwest=warn"),
    };
    EnvFilter::try_new(&filter).unwrap_or_else(|_| EnvFilter::new(base))
}

/// Initialise tracing + panic hook. Safe to call once at process start.
pub fn init(level: LogLevel, log_to_file: bool) -> LogHandle {
    init_in(log_directory(), level, log_to_file)
}

/// Like [`init`], but with an explicit log directory (used by portable mode).
pub fn init_in(mut log_dir: PathBuf, level: LogLevel, log_to_file: bool) -> LogHandle {
    if std::fs::create_dir_all(&log_dir).is_err() {
        // Never lose logs silently: fall back to a per-user temp directory and
        // report the real directory through `LogHandle::log_dir`.
        let fallback = std::env::temp_dir().join("Luma Overlay").join("logs");
        let _ = std::fs::create_dir_all(&fallback);
        eprintln!(
            "Luma Overlay: log directory {} is not writable; using {}",
            log_dir.display(),
            fallback.display()
        );
        log_dir = fallback;
    }
    let _ = prune_logs(&log_dir);
    let appender = tracing_appender::rolling::daily(&log_dir, "luma.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(appender);

    let console_filtered = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_target(false)
        .with_filter(parse_filter(level));
    let (console_layer, console_handle) = reload::Layer::new(console_filtered);

    let file_filtered = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_target(true)
        .with_writer(non_blocking)
        .with_filter(if log_to_file {
            parse_filter(level)
        } else {
            EnvFilter::new("off")
        });
    let (file_layer, file_handle) = reload::Layer::new(file_filtered);

    let _ = tracing_subscriber::registry()
        .with(console_layer)
        .with(file_layer)
        .try_init();

    let set_levels = Box::new(move |lvl: LogLevel, file: bool| {
        let _ = console_handle.modify(|layer| {
            *layer.filter_mut() = parse_filter(lvl);
        });
        let _ = file_handle.modify(|layer| {
            *layer.filter_mut() = if file {
                parse_filter(lvl)
            } else {
                EnvFilter::new("off")
            };
        });
    });

    // Panic hook: record to the log file and stderr before the default hook.
    let panic_log = log_dir.join("panic.log");
    let _ = cap_panic_log(&panic_log, MAX_PANIC_LOG_BYTES);
    let hook_panic_log = panic_log.clone();
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_default();
        let message = format!("PANIC in thread '{name}' at {location}: {info}\n");
        tracing::error!("{}", message.trim_end());
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&hook_panic_log)
        {
            let _ = writeln!(f, "{}", message.trim_end());
        }
        default_hook(info);
    }));

    LogHandle {
        log_dir,
        panic_log,
        set_levels,
        _file_guard: Some(guard),
    }
}

/// Bound and sanitise an untrusted string (control characters removed, length
/// capped) before it is written to a log record.
pub fn bounded_log_field(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect();
    if raw.chars().count() > max_chars {
        format!("{cleaned}…")
    } else {
        cleaned
    }
}

/// Convenience for tests/tools: build a level filter string.
pub fn level_filter(level: LogLevel) -> LevelFilter {
    match level {
        LogLevel::Error => LevelFilter::ERROR,
        LogLevel::Warn => LevelFilter::WARN,
        LogLevel::Info => LevelFilter::INFO,
        LogLevel::Debug => LevelFilter::DEBUG,
        LogLevel::Trace => LevelFilter::TRACE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_daily_log_uses_utc_date() {
        let dir = std::path::Path::new("logs");
        assert_eq!(expected_daily_log(dir, 0), dir.join("luma.log.1970-01-01"));
        assert_eq!(
            expected_daily_log(dir, 1_700_000_000_000),
            dir.join("luma.log.2023-11-14")
        );
    }

    #[test]
    fn newest_daily_log_prefers_latest_modified_daily_file() {
        let dir = tempfile::tempdir().unwrap();
        let older = dir.path().join("luma.log.2020-01-01");
        let newer = dir.path().join("luma.log.2020-01-02");
        let unrelated = dir.path().join("panic.log");
        std::fs::write(&older, "old").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&newer, "new").unwrap();
        std::fs::write(&unrelated, "panic").unwrap();
        assert_eq!(newest_daily_log(dir.path()), Some(newer));
        assert_eq!(newest_daily_log(&dir.path().join("missing")), None);
    }

    #[test]
    fn log_handle_points_to_daily_file_not_panic_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = init_in(dir.path().to_path_buf(), LogLevel::Info, true);
        let path = log.current_log_file();
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("luma.log."),
            "unexpected log path {}",
            path.display()
        );
        assert_ne!(path.file_name().unwrap().to_string_lossy(), "panic.log");
        // Creating the daily file (as the rolling appender does) makes the
        // reported path refer to the real current log.
        std::fs::write(&path, "log line\n").unwrap();
        assert_eq!(log.current_log_file(), path);
        assert!(log.panic_log.ends_with("panic.log"));
    }

    #[test]
    fn prune_logs_respects_age_and_total_size_and_keeps_newest() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("luma.log.2020-01-01");
        let b = dir.path().join("luma.log.2020-01-02");
        let c = dir.path().join("luma.log.2020-01-03");
        let other = dir.path().join("panic.log");
        std::fs::write(&a, "a".repeat(60)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(&b, "b".repeat(60)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(&c, "c".repeat(60)).unwrap();
        std::fs::write(&other, "panic").unwrap();
        // Size budget of 100 bytes keeps only the newest daily log (60 bytes).
        let removed = prune_logs_at(dir.path(), SystemTime::now(), 14, 100);
        assert_eq!(removed, 2);
        assert!(!a.exists() && !b.exists());
        assert!(c.exists(), "newest daily log must be kept");
        assert!(other.exists(), "panic.log is managed separately");
        // Age limit: with "now" far in the future every remaining daily log
        // (including the newest) is past the retention window.
        let removed2 = prune_logs_at(
            dir.path(),
            SystemTime::now() + Duration::from_secs(30 * 86_400),
            14,
            u64::MAX,
        );
        assert_eq!(removed2, 1);
        assert!(!c.exists());
        assert!(other.exists(), "panic.log is not a daily log and stays");
    }

    #[test]
    fn panic_log_is_capped_by_trimming_oldest_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("panic.log");
        let mut content = String::new();
        for i in 0..200 {
            content.push_str(&format!("PANIC line {i:03} some context\n"));
        }
        std::fs::write(&path, &content).unwrap();
        cap_panic_log(&path, 512).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.len() <= 512, "capped file was {} bytes", after.len());
        assert!(after.ends_with("PANIC line 199 some context\n"));
        assert!(!after.contains("PANIC line 000"));
        // Below the cap nothing changes.
        cap_panic_log(&path, 10_000).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
    }

    #[test]
    fn log_fields_are_bounded_and_stripped_of_control_characters() {
        assert_eq!(bounded_log_field("undo", 64), "undo");
        let evil = format!("bad\ninjected\r\t{}", "x".repeat(200));
        let safe = bounded_log_field(&evil, 64);
        assert!(!safe.contains('\n') && !safe.contains('\r') && !safe.contains('\t'));
        assert!(safe.chars().count() <= 65);
        assert!(safe.ends_with('…'));
    }
}
