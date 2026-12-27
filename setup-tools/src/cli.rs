//! Small shared CLI helpers for silent/automation modes of the setup tools.

use serde::Serialize;
use std::fs;
use std::path::Path;

/// Split `--flag=value` into `("--flag", Some("value"))`; plain tokens return
/// `(token, None)`.
pub fn split_flag(tok: &str) -> (&str, Option<&str>) {
    if tok.starts_with("--") {
        if let Some((k, v)) = tok.split_once('=') {
            return (k, Some(v));
        }
    }
    (tok, None)
}

/// Consume the value for a `--flag value` / `--flag=value` option.
pub fn value_for(
    raw: &[String],
    i: &mut usize,
    inline: Option<&str>,
    flag: &str,
) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v.to_string());
    }
    let Some(next) = raw.get(*i + 1) else {
        return Err(format!("Для параметра {flag} требуется значение"));
    };
    *i += 1;
    Ok(next.clone())
}

/// Emit a machine-readable JSON result to stdout and (optionally) to a file.
/// Works for GUI-subsystem binaries when stdout is redirected to a pipe/file.
pub fn emit_json<T: Serialize>(value: &T, result_path: Option<&Path>) {
    let pretty =
        serde_json::to_string_pretty(value).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
    if let Some(path) = result_path {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let _ = fs::write(path, pretty.as_bytes());
    }
    println!("{pretty}");
}

pub fn result_path_opt(value: Option<String>) -> Option<std::path::PathBuf> {
    value
        .filter(|v| !v.trim().is_empty())
        .map(std::path::PathBuf::from)
}
