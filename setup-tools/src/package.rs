//! Self-contained package format used by the embedded payload and by remote
//! updates:
//!
//! ```text
//! magic "LUMAKPK1" (8 bytes)
//! header_len    u32 LE
//! header        UTF-8 JSON (`PackageManifest`)
//! payloads      concatenated file bytes in `manifest.files` order
//! ```
//!
//! Every file is bounded to a safe single filename (no directories/traversal)
//! and verified against its SHA-256 before the package is accepted.

use crate::hash::sha256_hex;
use serde::{Deserialize, Serialize};

pub const PACKAGE_MAGIC: &[u8; 8] = b"LUMAKPK1";
pub const PACKAGE_FORMAT: &str = "luma-package";
pub const PACKAGE_FORMAT_VERSION: u32 = 1;
pub const MAX_HEADER_BYTES: usize = 1024 * 1024;
pub const MAX_PACKAGE_BYTES: usize = 256 * 1024 * 1024;
/// A package only ever ships a handful of files; a huge list is a red flag.
pub const MAX_PACKAGE_FILES: usize = 64;

/// Only these files may be distributed/installed by a package.
pub const ALLOWED_FILES: &[&str] = &[
    "luma-overlay.exe",
    "UNINSTALL.exe",
    "UPDATE.exe",
    "LICENSE",
    "THIRD_PARTY_NOTICES.md",
    "README.md",
];

/// Longest accepted version string (e.g. `12.345.67890-rc.1+build.7`).
pub const MAX_VERSION_LEN: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PackageFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PackageManifest {
    pub format: String,
    pub format_version: u32,
    pub product: String,
    pub version: String,
    pub created_unix_ms: u64,
    #[serde(default)]
    pub notes: String,
    pub files: Vec<PackageFile>,
}

impl PackageManifest {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

#[derive(Debug)]
pub struct LoadedPackage<'a> {
    pub manifest: PackageManifest,
    /// File name + verified bytes, in manifest order.
    pub files: Vec<(String, &'a [u8])>,
    pub package_sha256: String,
}

pub fn file_allowed(name: &str) -> bool {
    ALLOWED_FILES.iter().any(|a| a.eq_ignore_ascii_case(name))
}

/// Parse and validate only the package header (no file hashing). Used for
/// cheap version previews before the full verified `parse_package`.
pub fn peek_package_manifest(bytes: &[u8]) -> Result<PackageManifest, String> {
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err(format!(
            "Пакет слишком большой ({} байт; лимит {})",
            bytes.len(),
            MAX_PACKAGE_BYTES
        ));
    }
    if bytes.len() < 12 || &bytes[..8] != PACKAGE_MAGIC {
        return Err("Файл не является пакетом Luma Overlay (неверная сигнатура)".into());
    }
    let header_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if header_len == 0 || header_len > MAX_HEADER_BYTES || 12 + header_len > bytes.len() {
        return Err("Повреждён заголовок пакета".into());
    }
    let header_bytes = &bytes[12..12 + header_len];
    let manifest: PackageManifest = serde_json::from_slice(header_bytes)
        .map_err(|e| format!("Не удалось разобрать манифест пакета: {e}"))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// Validate a package and verify every file hash. `expected_sha256` is the
/// hash from the signed manifest (or `None` only for the payload compiled into
/// the executable itself, whose integrity is guaranteed by the binary).
pub fn parse_package<'a>(
    bytes: &'a [u8],
    expected_sha256: Option<&str>,
) -> Result<LoadedPackage<'a>, String> {
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err(format!(
            "Пакет слишком большой ({} байт; лимит {})",
            bytes.len(),
            MAX_PACKAGE_BYTES
        ));
    }
    if bytes.len() < 12 || &bytes[..8] != PACKAGE_MAGIC {
        return Err("Файл не является пакетом Luma Overlay (неверная сигнатура)".into());
    }
    let header_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if header_len == 0 || header_len > MAX_HEADER_BYTES || 12 + header_len > bytes.len() {
        return Err("Повреждён заголовок пакета".into());
    }
    let header_bytes = &bytes[12..12 + header_len];
    let manifest: PackageManifest = serde_json::from_slice(header_bytes)
        .map_err(|e| format!("Не удалось разобрать манифест пакета: {e}"))?;
    validate_manifest(&manifest)?;
    let package_sha256 = sha256_hex(bytes);
    if let Some(expected) = expected_sha256 {
        if expected.trim().len() != 64
            || !expected.trim().bytes().all(|b| b.is_ascii_hexdigit())
            || !package_sha256.eq_ignore_ascii_case(expected.trim())
        {
            return Err(format!(
                "Контрольная сумма пакета не совпадает (ожидалось {}, получено {})",
                expected.trim(),
                package_sha256
            ));
        }
    }
    let mut offset = 12 + header_len;
    let mut files: Vec<(String, &'a [u8])> = Vec::with_capacity(manifest.files.len());
    for entry in &manifest.files {
        let end = offset
            .checked_add(entry.size as usize)
            .ok_or_else(|| "Размер файла в пакете переполнен".to_string())?;
        if end > bytes.len() {
            return Err(format!(
                "Пакет обрезан: не хватает данных для {}",
                entry.path
            ));
        }
        let data: &'a [u8] = &bytes[offset..end];
        offset = end;
        let actual = sha256_hex(data);
        if !actual.eq_ignore_ascii_case(&entry.sha256) {
            return Err(format!(
                "Проверка целостности не пройдена для {}: SHA-256 не совпадает",
                entry.path
            ));
        }
        files.push((entry.path.clone(), data));
    }
    if offset != bytes.len() {
        return Err("Пакет содержит лишние данные после перечисленных файлов".into());
    }
    Ok(LoadedPackage {
        manifest,
        files,
        package_sha256,
    })
}

pub fn validate_manifest(manifest: &PackageManifest) -> Result<(), String> {
    if manifest.format != PACKAGE_FORMAT {
        return Err(format!("Неизвестный формат пакета: {}", manifest.format));
    }
    if manifest.format_version != PACKAGE_FORMAT_VERSION {
        return Err(format!(
            "Неподдерживаемая версия формата пакета: {}",
            manifest.format_version
        ));
    }
    if manifest.product != "Luma Overlay" {
        return Err(format!(
            "Пакет предназначен для другого продукта: {}",
            manifest.product
        ));
    }
    crate::package::validate_version(&manifest.version)?;
    if manifest.files.is_empty() {
        return Err("Пакет не содержит файлов".into());
    }
    if manifest.files.len() > MAX_PACKAGE_FILES {
        return Err(format!(
            "Слишком много файлов в пакете ({}; максимум {MAX_PACKAGE_FILES})",
            manifest.files.len()
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut has_app = false;
    for f in &manifest.files {
        if f.path.is_empty()
            || f.path.contains('/')
            || f.path.contains('\\')
            || f.path.contains(':')
            || f.path == "."
            || f.path == ".."
        {
            return Err(format!("Недопустимое имя файла в пакете: {}", f.path));
        }
        if !file_allowed(&f.path) {
            return Err(format!("Файл не разрешён в пакете: {}", f.path));
        }
        if !seen.insert(f.path.to_ascii_lowercase()) {
            return Err(format!("Дублирующийся файл в пакете: {}", f.path));
        }
        if f.sha256.len() != 64 || !f.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("Некорректный SHA-256 для {}", f.path));
        }
        if f.size > MAX_PACKAGE_BYTES as u64 {
            return Err(format!(
                "Файл {} слишком большой ({} байт; лимит {})",
                f.path, f.size, MAX_PACKAGE_BYTES
            ));
        }
        if f.path.eq_ignore_ascii_case("luma-overlay.exe") {
            has_app = true;
        }
    }
    if !has_app {
        return Err("В пакете отсутствует luma-overlay.exe".into());
    }
    Ok(())
}

/// Strict numeric version validation: at most `MAX_VERSION_LEN` characters,
/// 1–4 numeric components each fitting into `u32`, optional `-prerelease` /
/// `+build` suffix made of ASCII alphanumerics, `.`, `-` and `+`.
pub fn validate_version(v: &str) -> Result<(), String> {
    if v.is_empty() || v.len() > MAX_VERSION_LEN || !v.is_ascii() {
        return Err(format!("Некорректная версия: {v}"));
    }
    let core = v.split(['-', '+']).next().unwrap_or("");
    if core.len() != v.len() {
        // Suffix present: it must be non-empty and use a safe character set.
        let suffix = &v[core.len()..];
        if suffix.len() < 2
            || !suffix[1..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        {
            return Err(format!("Некорректная версия: {v}"));
        }
    }
    let parts: Vec<&str> = core.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return Err(format!("Некорректная версия: {v}"));
    }
    for p in parts {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!("Некорректная версия: {v}"));
        }
        if p.parse::<u32>().is_err() {
            return Err(format!(
                "Некорректная версия: {v} (компонент версии вне диапазона)"
            ));
        }
    }
    Ok(())
}

/// Compare numeric versions (`1.0.1` vs `1.0.0`), ignoring build metadata.
/// Overflowing components saturate instead of silently becoming zero.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |v: &str| -> Vec<u64> {
        v.split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(u64::MAX))
            .collect()
    };
    let (pa, pb) = (parse(a), parse(b));
    let n = pa.len().max(pb.len());
    for i in 0..n {
        let x = pa.get(i).copied().unwrap_or(0);
        let y = pb.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

/// Serialize a package (used by tests and by the build script's mirrored
/// logic); entries must already be in the desired order.
pub fn build_package(
    version: &str,
    created_unix_ms: u64,
    notes: &str,
    files: &[(&str, &[u8])],
) -> Result<Vec<u8>, String> {
    let mut manifest = PackageManifest {
        format: PACKAGE_FORMAT.into(),
        format_version: PACKAGE_FORMAT_VERSION,
        product: "Luma Overlay".into(),
        version: version.into(),
        created_unix_ms,
        notes: notes.into(),
        files: Vec::new(),
    };
    for (name, data) in files {
        manifest.files.push(PackageFile {
            path: (*name).to_string(),
            size: data.len() as u64,
            sha256: sha256_hex(data),
        });
    }
    validate_manifest(&manifest)?;
    let header = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    out.extend_from_slice(PACKAGE_MAGIC);
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(&header);
    for (_, data) in files {
        out.extend_from_slice(data);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_correctly() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("1.0.1", "1.0.0"), Greater);
        assert_eq!(compare_versions("1.0.0", "1.0.0"), Equal);
        assert_eq!(compare_versions("1.10.0", "1.2.9"), Greater);
        assert_eq!(compare_versions("1.0.1", "1.0.1-beta"), Equal);
        assert!(validate_version("1.0.1").is_ok());
        assert!(validate_version("").is_err());
        assert!(validate_version("1.x").is_err());
        // Bounds: total length, component range, malformed suffix.
        assert!(validate_version("1.0.1-beta").is_ok());
        assert!(validate_version("1.0.1+build.7").is_ok());
        assert!(validate_version(&"1".repeat(33)).is_err());
        assert!(validate_version("1.0.99999999999").is_err());
        assert!(validate_version("4294967295.0.0").is_ok());
        assert!(validate_version("4294967296.0.0").is_err());
        assert!(validate_version("1.0.1-").is_err());
        assert!(validate_version("1.0.1-бета").is_err());
        assert!(validate_version("1..2").is_err());
        assert!(validate_version("1.2.3.4.5").is_err());
        assert_eq!(compare_versions("1.0.1", "1.0.99999999999999999999"), Less);
        assert_eq!(compare_versions("1.0.2", "1.0.1"), Greater);
    }

    #[test]
    fn package_roundtrip_and_tamper_detection() {
        let files: &[(&str, &[u8])] = &[
            ("luma-overlay.exe", b"MZ-app-bytes"),
            ("UNINSTALL.exe", b"MZ-uninstall"),
            ("LICENSE", b"MIT"),
        ];
        let pkg = build_package("1.0.1", 1, "notes", files).unwrap();
        let loaded = parse_package(&pkg, None).unwrap();
        assert_eq!(loaded.manifest.version, "1.0.1");
        assert_eq!(loaded.files.len(), 3);
        assert_eq!(loaded.files[0].1, b"MZ-app-bytes");
        let hash = loaded.package_sha256.clone();
        assert!(parse_package(&pkg, Some(&hash)).is_ok());
        let mut tampered = pkg.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x55;
        assert!(parse_package(&tampered, None)
            .unwrap_err()
            .contains("целостности"));
        assert!(parse_package(&pkg, Some("00")).is_err());
        // Traversal/unknown files are rejected at build time.
        assert!(build_package("1.0.1", 1, "", &[("../evil.exe", b"x")]).is_err());
        assert!(build_package("1.0.1", 1, "", &[("other.exe", b"x")]).is_err());
        assert!(build_package("1.0.1", 1, "", &[("LICENSE", b"x")]).is_err());
    }

    #[test]
    fn package_limits_reject_absurd_file_lists_and_sizes() {
        // Too many entries: build the manifest directly (the builder would
        // otherwise need 65 real buffers).
        let mut files = Vec::new();
        for i in 0..=MAX_PACKAGE_FILES {
            files.push(PackageFile {
                path: format!("file{i}.exe"),
                size: 1,
                sha256: "a".repeat(64),
            });
        }
        let manifest = PackageManifest {
            format: PACKAGE_FORMAT.into(),
            format_version: PACKAGE_FORMAT_VERSION,
            product: "Luma Overlay".into(),
            version: "1.0.1".into(),
            created_unix_ms: 0,
            notes: String::new(),
            files,
        };
        assert!(validate_manifest(&manifest)
            .unwrap_err()
            .contains("Слишком много файлов"));

        // Oversized entry.
        let mut big = manifest.clone();
        big.files.truncate(1);
        big.files[0].path = "luma-overlay.exe".into();
        big.files[0].size = MAX_PACKAGE_BYTES as u64 + 1;
        assert!(validate_manifest(&big)
            .unwrap_err()
            .contains("слишком большой"));
    }
}
