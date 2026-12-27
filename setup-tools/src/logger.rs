//! Reporting, durable operation logs and local-time helpers.

use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Events emitted by every operation; consumed by the GUI worker channel or
/// printed by silent mode.
#[derive(Clone, Debug)]
pub enum OpEvent {
    Progress {
        percent: f32,
        title: String,
        detail: String,
    },
    Log(String),
}

pub type EventSink<'a> = dyn FnMut(OpEvent) + 'a;

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Local timestamp `YYYY-MM-DD HH:MM:SS` (Windows local time).
pub fn local_timestamp() -> String {
    let (y, mo, d, h, mi, s) = local_parts();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

pub fn local_compact_stamp() -> String {
    let (y, mo, d, h, mi, s) = local_parts();
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

pub fn local_compact_date() -> String {
    let (y, mo, d, _, _, _) = local_parts();
    format!("{y:04}{mo:02}{d:02}")
}

#[cfg(windows)]
fn local_parts() -> (u32, u32, u32, u32, u32, u32) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    (
        st.wYear as u32,
        st.wMonth as u32,
        st.wDay as u32,
        st.wHour as u32,
        st.wMinute as u32,
        st.wSecond as u32,
    )
}

#[cfg(not(windows))]
fn local_parts() -> (u32, u32, u32, u32, u32, u32) {
    let secs = (now_unix_ms() / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y } as u32;
    (
        y,
        m,
        d,
        (sod / 3600) as u32,
        ((sod % 3600) / 60) as u32,
        (sod % 60) as u32,
    )
}

/// Writes timestamped operation logs to disk and forwards events to a sink.
pub struct Reporter<'a, 'b> {
    sink: &'a mut (dyn FnMut(OpEvent) + 'b),
    file: Option<File>,
    log_path: PathBuf,
    pub last_percent: f32,
}

impl<'a, 'b> Reporter<'a, 'b> {
    /// Try `preferred_log`, falling back to `fallback_log` if it cannot be
    /// opened (e.g. read-only target directory).
    pub fn open(
        sink: &'a mut (dyn FnMut(OpEvent) + 'b),
        preferred_log: PathBuf,
        fallback_log: PathBuf,
    ) -> Self {
        let mut path = preferred_log;
        let mut file = open_log(&path);
        if file.is_none() {
            path = fallback_log;
            file = open_log(&path);
        }
        Self {
            sink,
            file,
            log_path: path,
            last_percent: 0.0,
        }
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    pub fn log(&mut self, message: impl AsRef<str>) {
        let mut text = message.as_ref().replace(['\r', '\n'], " ");
        // Bound log line length on a UTF-8 character boundary so huge server
        // URLs or paths cannot bloat logs or stall the GUI.
        if text.chars().count() > 1200 {
            text = crate::common::truncate_chars(&text, 1200);
        }
        let line = format!("[{}] {}", local_timestamp(), text);
        if let Some(f) = self.file.as_mut() {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
        (self.sink)(OpEvent::Log(line));
    }

    pub fn progress(&mut self, percent: f32, title: &str, detail: &str) {
        let percent = if percent.is_finite() {
            percent.clamp(0.0, 100.0)
        } else {
            0.0
        };
        self.last_percent = percent;
        (self.sink)(OpEvent::Progress {
            percent,
            title: title.to_string(),
            detail: detail.to_string(),
        });
    }

    pub fn progress_log(&mut self, percent: f32, title: &str, detail: &str, log_line: &str) {
        self.progress(percent, title, detail);
        self.log(log_line);
    }

    pub fn emit_log(&mut self, message: impl Into<String>) {
        (self.sink)(OpEvent::Log(message.into()));
    }
}

fn open_log(path: &Path) -> Option<File> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    OpenOptions::new().create(true).append(true).open(path).ok()
}

#[derive(Clone, Debug, Serialize)]
pub struct OpError {
    pub message: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub log_file: Option<PathBuf>,
    #[serde(default)]
    pub rolled_back: bool,
    #[serde(default)]
    pub cancelled: bool,
}

impl OpError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            detail: String::new(),
            log_file: None,
            rolled_back: false,
            cancelled: false,
        }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn with_log(mut self, log: Option<PathBuf>) -> Self {
        self.log_file = log;
        self
    }

    pub fn cancelled() -> Self {
        Self {
            message: "Операция отменена пользователем".into(),
            detail: "Изменения отменены, система возвращена в исходное состояние.".into(),
            log_file: None,
            rolled_back: false,
            cancelled: true,
        }
    }
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)?;
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for OpError {}

impl From<io::Error> for OpError {
    fn from(e: io::Error) -> Self {
        OpError::new("Ошибка файловой системы").detail(e.to_string())
    }
}

pub fn check_cancel(cancel: &std::sync::atomic::AtomicBool) -> Result<(), OpError> {
    use std::sync::atomic::Ordering;
    if cancel.load(Ordering::Relaxed) {
        Err(OpError::cancelled())
    } else {
        Ok(())
    }
}

/// Human-readable byte size (Russian short units).
pub fn format_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} Б")
    } else if n < 1024 * 1024 {
        format!("{:.1} КБ", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} МБ", n as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} ГБ", n as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}
