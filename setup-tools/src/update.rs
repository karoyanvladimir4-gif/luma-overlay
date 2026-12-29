//! Update flow: installed-version detection, latest-version resolution
//! (embedded / signed local manifest / signed remote manifest), download with
//! progress, backup, verified replacement, launch check, persistent log and
//! automatic rollback on any error.
//!
//! Trust model:
//! * The embedded offline package is part of the signed setup binary itself.
//! * Every external manifest MUST carry a valid Ed25519 signature made with
//!   the release key whose public key is embedded in this binary
//!   (`LUMA_UPDATE_PUBLIC_KEY_HEX`). `sha256` and `size` are mandatory.
//! * Sources are only taken from the explicit `--source` argument. There are
//!   no environment or sidecar (`UPDATE.source` / `luma-update.json`) overrides.
//! * Downloaded/installed executables are checked with Authenticode
//!   (`WinVerifyTrust` + pinned signer thumbprint) before they are launched.

use crate::common::{
    acquire_instance_lock, backup_install_dir, current_exe_path, detect_installation,
    probe_version, prune_backups, uninstall_entry_for, verify_manifest_files, write_file_atomic,
    write_manifest, InstallManifest,
};
use crate::crypto;
use crate::hash::sha256_file_cancellable;
use crate::http::{http_get, resolve_url, FetchError, HttpOptions};
use crate::logger::{check_cancel, OpError, OpEvent, Reporter};
use crate::package::{
    compare_versions, parse_package, peek_package_manifest, validate_version, MAX_PACKAGE_BYTES,
};
use crate::paths::{
    is_safe_local_source_path, is_unc_or_device_path, same_path, Env, APP_EXE, LEGACY_OLD_EXE,
    LEGACY_UNINSTALL_EXE, MANIFEST_FILE, UNINSTALL_EXE, UPDATE_EXE,
};
use crate::registry::{RegistryStore, UninstallEntry};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

/// Maximum size of a manifest JSON document.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
/// Overall deadline for fetching a manifest.
const MANIFEST_DEADLINE: Duration = Duration::from_secs(60);
/// Overall deadline for downloading an update package.
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(600);
/// Domain separator for the canonical manifest signing input.
pub const MANIFEST_SIGNING_PREFIX: &str = "luma-update-v1";

/// Default (development/test) verification key. Its private half is only used
/// by the local test suite (`scripts/test-update-signing-key.json`) and by
/// `scripts/build-distribution.ps1` in non-release mode. Release builds pass
/// the real public key via `LUMA_UPDATE_PUBLIC_KEY_HEX` (the release workflow
/// fails if it is missing).
pub const DEV_PUBLIC_KEY_HEX: &str =
    "79321d41525bacb7390ae4b943d9999612870a12c3033a47e85f56bd118af511";

/// Public key compiled into this binary (release key when provided at build
/// time, otherwise the development key above).
pub fn embedded_update_public_key() -> Result<[u8; 32], String> {
    let hex = option_env!("LUMA_UPDATE_PUBLIC_KEY_HEX").unwrap_or(DEV_PUBLIC_KEY_HEX);
    let bytes = crypto::hex_decode(hex)
        .ok_or_else(|| "Встроенный ключ проверки обновлений повреждён".to_string())?;
    if bytes.len() != 32 {
        return Err("Встроенный ключ проверки обновлений имеет неверную длину".into());
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

/// Is the binary using the built-in development key instead of a release key?
pub fn using_dev_update_key() -> bool {
    option_env!("LUMA_UPDATE_PUBLIC_KEY_HEX").is_none()
}

#[derive(Clone, Debug)]
pub enum SourceSpec {
    Embedded,
    /// Path to a signed manifest `.json` on disk.
    Local(String),
    /// HTTPS URL of a signed manifest JSON.
    Url(String),
}

impl SourceSpec {
    pub fn describe(&self) -> String {
        match self {
            SourceSpec::Embedded => "встроенный пакет (offline)".into(),
            SourceSpec::Local(p) => format!("локальный источник: {p}"),
            SourceSpec::Url(u) => format!("сервер обновлений: {u}"),
        }
    }
}

/// Signed update manifest. All fields are mandatory except `notes` and the
/// optional `not_after_unix_ms` expiry (covered by the signature when present).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteManifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub notes: String,
    /// Optional signed expiry timestamp (Unix ms). Manifests past this instant
    /// are rejected even with a valid signature (anti-replay/rollback bound).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after_unix_ms: Option<u64>,
    pub signature: String,
}

impl RemoteManifest {
    /// Canonical byte string covered by the Ed25519 signature. The expiry is
    /// appended only when present so previously issued manifests keep their
    /// exact canonical form and existing signatures remain valid.
    pub fn canonical_signing_bytes(&self) -> Vec<u8> {
        let mut s = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            MANIFEST_SIGNING_PREFIX,
            self.version,
            self.url,
            self.sha256.to_ascii_lowercase(),
            self.size,
            self.notes
        );
        if let Some(expiry) = self.not_after_unix_ms {
            s.push_str(&format!("\nnot_after={expiry}"));
        }
        s.into_bytes()
    }

    /// Validate field formats (bounded lengths, no control characters, signed
    /// expiry not in the past).
    pub fn validate_fields(&self) -> Result<(), String> {
        validate_version(&self.version)?;
        if self.url.is_empty()
            || self.url.len() > 2048
            || self.url.chars().any(|c| (c as u32) <= 0x20 || c == '\\')
        {
            return Err("Некорректный адрес пакета в манифесте обновления".into());
        }
        if self.sha256.len() != 64 || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Некорректная контрольная сумма SHA-256 в манифесте обновления".into());
        }
        if self.size == 0 || self.size > MAX_PACKAGE_BYTES as u64 {
            return Err("Некорректный размер пакета в манифесте обновления".into());
        }
        if self.notes.chars().count() > 1000 || self.notes.contains(['\r', '\n']) {
            return Err("Некорректное описание в манифесте обновления".into());
        }
        if let Some(not_after) = self.not_after_unix_ms {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            if not_after == 0 || not_after <= now_ms {
                return Err("Срок действия манифеста обновления истёк".into());
            }
        }
        Ok(())
    }

    /// Verify the Ed25519 signature against the embedded public key.
    pub fn verify_signature(&self) -> Result<(), String> {
        self.validate_fields()?;
        let key = embedded_update_public_key()?;
        let sig_bytes = crypto::hex_decode(&self.signature)
            .ok_or_else(|| "Некорректная подпись манифеста обновления".to_string())?;
        if sig_bytes.len() != 64 {
            return Err("Некорректная длина подписи манифеста обновления".into());
        }
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&sig_bytes);
        if crypto::ed25519_verify(&key, &self.canonical_signing_bytes(), &sig) {
            Ok(())
        } else {
            Err("Подпись манифеста обновления недействительна (манифест отклонён)".into())
        }
    }

    /// Sign this manifest with an Ed25519 seed (offline tooling only).
    pub fn sign_with_seed(&mut self, seed: &[u8; 32]) -> Result<(), String> {
        self.validate_fields()?;
        self.sha256 = self.sha256.to_ascii_lowercase();
        let sig = crypto::ed25519_sign(seed, &self.canonical_signing_bytes());
        self.signature = crypto::hex_encode(&sig);
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateOrigin {
    Embedded,
    LocalPackage {
        path: String,
        expected_sha256: String,
    },
    Remote {
        manifest_url: String,
        package_url: String,
        sha256: String,
        size: u64,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateCheck {
    pub installed: bool,
    pub install_dir: Option<String>,
    pub installed_version: Option<String>,
    pub latest_version: String,
    pub source_label: String,
    pub notes: String,
    /// True when `latest_version` is strictly newer than the installed version
    /// (or the installed version could not be determined and repair is allowed).
    pub available: bool,
    pub up_to_date: bool,
    pub newer_installed: bool,
    pub origin: UpdateOrigin,
}

#[derive(Clone, Debug)]
pub struct UpdateOptions {
    pub env: Env,
    pub registry: RegistryStore,
    pub source: SourceSpec,
    pub launch_after: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateOutcome {
    pub updated: bool,
    pub from_version: String,
    pub to_version: String,
    pub install_dir: String,
    pub log_file: String,
    pub files_updated: usize,
    pub bytes_written: u64,
    pub downloaded: bool,
    pub bytes_downloaded: u64,
    pub source_label: String,
    pub package_sha256: String,
    pub backup_dir: Option<String>,
    pub launch_check: String,
    pub launched: bool,
    pub message: String,
}

fn loopback_allowed(env: &Env) -> bool {
    env.is_sandbox() && cfg!(feature = "test-hooks")
}

fn parse_signed_manifest(bytes: &[u8], origin_label: &str) -> Result<RemoteManifest, OpError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| OpError::new(format!("{origin_label} не является UTF-8 текстом")))?;
    let manifest: RemoteManifest = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| {
            let detail = e.to_string();
            if detail.contains("missing field `signature`") {
                OpError::new(format!("{origin_label} без подписи"))
                    .detail("Манифест обновления не содержит Ed25519-подписи")
            } else {
                OpError::new(format!("Некорректный {origin_label}")).detail(detail)
            }
        })?;
    manifest
        .verify_signature()
        .map_err(|e| OpError::new("Манифест обновления не прошёл проверку подписи").detail(e))?;
    Ok(manifest)
}

fn fetch_remote_manifest(
    url: &str,
    allow_loopback: bool,
    cancel: &AtomicBool,
) -> Result<(RemoteManifest, String), OpError> {
    let mut noop = |_: u64, _: Option<u64>| {};
    let opts = HttpOptions {
        allow_loopback_http: allow_loopback,
        deadline: Some(Instant::now() + MANIFEST_DEADLINE),
    };
    let bytes =
        http_get(url, MAX_MANIFEST_BYTES, &opts, &mut noop, cancel).map_err(|e| match e {
            FetchError::Cancelled => OpError::cancelled(),
            FetchError::Message(m) => OpError::new("Не удалось проверить обновления").detail(m),
        })?;
    let manifest = parse_signed_manifest(&bytes, "манифест обновления")?;
    let resolved = resolve_url(url, &manifest.url);
    validate_package_url(&resolved, allow_loopback)
        .map_err(|e| OpError::new("Некорректный адрес пакета в манифесте").detail(e))?;
    Ok((manifest, resolved))
}

fn validate_package_url(url: &str, allow_loopback: bool) -> Result<(), String> {
    if url.starts_with("https://") {
        return Ok(());
    }
    if url.starts_with("http://") {
        if allow_loopback && crate::http::is_secure_url(url) {
            return Ok(());
        }
        return Err("Пакет обновления должен загружаться только по HTTPS".into());
    }
    Err("Манифест должен ссылаться на HTTPS-адрес пакета".into())
}

/// Load and verify a local signed manifest. Package references must be plain
/// file names next to the manifest (no traversal, no UNC/device paths).
fn load_local_manifest(
    path: &Path,
    allow_loopback: bool,
    cancel: &AtomicBool,
) -> Result<(RemoteManifest, UpdateOrigin, String), OpError> {
    let _ = cancel;
    let meta = fs::metadata(path).map_err(|e| {
        OpError::new("Не удалось прочитать манифест обновления")
            .detail(format!("{}: {e}", path.display()))
    })?;
    if meta.len() > MAX_MANIFEST_BYTES as u64 {
        return Err(OpError::new(
            "Локальный манифест обновления слишком большой",
        ));
    }
    let raw = fs::read(path).map_err(|e| {
        OpError::new("Не удалось прочитать манифест обновления")
            .detail(format!("{}: {e}", path.display()))
    })?;
    let manifest = parse_signed_manifest(&raw, "локальный манифест обновления")?;
    if manifest.url.starts_with("http://") || manifest.url.starts_with("https://") {
        let pkg_url = resolve_url(&manifest.url, &manifest.url);
        validate_package_url(&pkg_url, allow_loopback)
            .map_err(|e| OpError::new("Некорректный адрес пакета в манифесте").detail(e))?;
        let origin = UpdateOrigin::Remote {
            manifest_url: path.display().to_string(),
            package_url: pkg_url.clone(),
            sha256: manifest.sha256.to_ascii_lowercase(),
            size: manifest.size,
        };
        return Ok((manifest, origin, format!("Локальный манифест → {pkg_url}")));
    }
    // Relative reference: must be a bare file name in the manifest directory.
    let name = &manifest.url;
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', ':'])
        || is_unc_or_device_path(Path::new(name))
    {
        return Err(
            OpError::new("Недопустимый путь к пакету в локальном манифесте")
                .detail("разрешено только имя файла рядом с манифестом"),
        );
    }
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let pkg_path = base_dir.join(name);
    let pkg_meta = fs::metadata(&pkg_path).map_err(|e| {
        OpError::new("Локальный пакет обновления не найден")
            .detail(format!("{}: {e}", pkg_path.display()))
    })?;
    if !pkg_meta.is_file() {
        return Err(OpError::new(
            "Локальный пакет обновления не является файлом",
        ));
    }
    if pkg_meta.len() != manifest.size {
        return Err(
            OpError::new("Размер локального пакета не совпадает с манифестом").detail(format!(
                "ожидалось {}, фактически {}",
                manifest.size,
                pkg_meta.len()
            )),
        );
    }
    let label = format!("Локальный пакет: {}", pkg_path.display());
    let origin = UpdateOrigin::LocalPackage {
        path: pkg_path.display().to_string(),
        expected_sha256: manifest.sha256.to_ascii_lowercase(),
    };
    Ok((manifest, origin, label))
}

/// Check installed vs latest available version for a source. Does not modify
/// the system.
pub fn check_update(
    env: &Env,
    registry: &RegistryStore,
    source: &SourceSpec,
    embedded_package: &[u8],
    cancel: &AtomicBool,
) -> Result<UpdateCheck, OpError> {
    if cancel.load(AtomicOrdering::Relaxed) {
        return Err(OpError::cancelled());
    }
    let allow_loopback = loopback_allowed(env);
    // Source resolution.
    let (latest_version, notes, origin, source_label) = match source {
        SourceSpec::Embedded => {
            let manifest = peek_package_manifest(embedded_package)
                .map_err(|e| OpError::new("Встроенный пакет обновления повреждён").detail(e))?;
            (
                manifest.version.clone(),
                manifest.notes.clone(),
                UpdateOrigin::Embedded,
                "Встроенный пакет (offline)".to_string(),
            )
        }
        SourceSpec::Local(raw) => {
            let path = PathBuf::from(raw);
            if is_unc_or_device_path(&path) || !is_safe_local_source_path(&path) {
                return Err(
                    OpError::new("Недопустимый путь к локальному источнику обновления")
                        .detail("сетевые (UNC) и служебные пути запрещены"),
                );
            }
            if !path.is_file() {
                return Err(OpError::new("Локальный источник обновления не найден")
                    .detail(path.display().to_string()));
            }
            let is_json = path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("json"))
                .unwrap_or(false);
            if !is_json {
                return Err(OpError::new(
                    "Локальный пакет без подписанного манифеста не принимается",
                )
                .detail("укажите --source на подписанный latest.json, ссылающийся на пакет"));
            }
            let (manifest, origin, label) = load_local_manifest(&path, allow_loopback, cancel)?;
            (
                manifest.version.clone(),
                manifest.notes.clone(),
                origin,
                label,
            )
        }
        SourceSpec::Url(url) => {
            if is_unc_or_device_path(Path::new(url)) {
                return Err(OpError::new("Недопустимый адрес источника обновления"));
            }
            let (manifest, pkg_url) = fetch_remote_manifest(url, allow_loopback, cancel)?;
            (
                manifest.version.clone(),
                manifest.notes.clone(),
                UpdateOrigin::Remote {
                    manifest_url: url.clone(),
                    package_url: pkg_url,
                    sha256: manifest.sha256.to_ascii_lowercase(),
                    size: manifest.size,
                },
                format!("Сервер обновлений: {url}"),
            )
        }
    };

    let install = detect_installation(env, registry);
    let (installed, install_dir, installed_version) = match install {
        Some(inst) => {
            // If version probing failed, `None` allows a repair-like update.
            let ver = inst.version;
            (true, Some(inst.install_dir.display().to_string()), ver)
        }
        None => (false, None, None),
    };
    let cmp = installed_version
        .as_deref()
        .map(|v| compare_versions(&latest_version, v));
    let available = installed && (matches!(cmp, Some(Ordering::Greater)) || cmp.is_none());
    let up_to_date = installed && matches!(cmp, Some(Ordering::Equal));
    let newer_installed = installed && matches!(cmp, Some(Ordering::Less));
    Ok(UpdateCheck {
        installed,
        install_dir,
        installed_version,
        latest_version,
        source_label,
        notes,
        available,
        up_to_date,
        newer_installed,
        origin,
    })
}

/// Run an update from a previously computed check. Errors never leave a
/// partially updated installation: previous files are restored from backup.
pub fn run_update<'b>(
    embedded_package: &[u8],
    opts: &UpdateOptions,
    prechecked: Option<&UpdateCheck>,
    cancel: &AtomicBool,
    sink: &mut (dyn FnMut(OpEvent) + 'b),
) -> Result<UpdateOutcome, OpError> {
    let log_tmp = opts.env.log_fallback("update");
    let mut rep = Reporter::open(sink, log_tmp.clone(), log_tmp.clone());
    let result = run_update_inner(embedded_package, opts, prechecked, cancel, &mut rep);
    if let Err(mut err) = result {
        if err.log_file.is_none() {
            err.log_file = Some(rep.log_path().to_path_buf());
        }
        return Err(err);
    }
    result
}

/// Replace `UPDATE.exe` even when the currently running updater lives in the
/// installation directory: the running image is renamed to `UPDATE.exe.old`,
/// the new binary is moved into place, and the old file is removed on reboot
/// (or immediately when possible).
fn write_update_exe(target_dir: &Path, data: &[u8], cancel: &AtomicBool) -> Result<(), String> {
    let dest = target_dir.join(UPDATE_EXE);
    let running_from_dest = current_exe_path()
        .map(|cur| same_path(&cur, &dest))
        .unwrap_or(false);
    if !running_from_dest || !dest.exists() {
        return write_file_atomic(&dest, data, cancel);
    }
    let new_path = target_dir.join(format!("{UPDATE_EXE}.new"));
    let old_path = target_dir.join(format!("{UPDATE_EXE}.old"));
    write_file_atomic(&new_path, data, cancel)?;
    let _ = fs::remove_file(&old_path);
    // Renaming a running executable inside the same directory is allowed on
    // Windows; deleting it is not.
    if let Err(e) = fs::rename(&dest, &old_path) {
        let _ = fs::remove_file(&new_path);
        return Err(format!(
            "Не удалось переименовать работающий {UPDATE_EXE}: {e}"
        ));
    }
    if let Err(e) = fs::rename(&new_path, &dest) {
        // Try to restore the original name so the installation stays usable.
        let _ = fs::rename(&old_path, &dest);
        let _ = fs::remove_file(&new_path);
        return Err(format!("Не удалось установить новый {UPDATE_EXE}: {e}"));
    }
    schedule_delete_on_reboot(&old_path);
    Ok(())
}

/// Best-effort immediate delete, falling back to
/// `MoveFileExW(..., MOVEFILE_DELAY_UNTIL_REBOOT)`.
pub fn schedule_delete_on_reboot(path: &Path) {
    if fs::remove_file(path).is_ok() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let _ = MoveFileExW(
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                MOVEFILE_DELAY_UNTIL_REBOOT,
            );
        }
    }
}

fn run_update_inner(
    embedded_package: &[u8],
    opts: &UpdateOptions,
    prechecked: Option<&UpdateCheck>,
    cancel: &AtomicBool,
    rep: &mut Reporter<'_, '_>,
) -> Result<UpdateOutcome, OpError> {
    let env = &opts.env;
    let registry = &opts.registry;
    let _lock = acquire_instance_lock(env.sandbox.as_deref())
        .map_err(|e| OpError::new("Операция уже выполняется").detail(e))?;
    rep.log("Начало обновления Luma Overlay");
    rep.log(format!("Источник: {}", opts.source.describe()));
    rep.progress(
        1.0,
        "Проверка обновлений",
        "Определение установленной и последней версии…",
    );
    let check = match prechecked {
        Some(c) => c.clone(),
        None => check_update(env, registry, &opts.source, embedded_package, cancel)?,
    };
    let target = check
        .install_dir
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| {
            OpError::new("Luma Overlay не обнаружена")
                .detail("Установите приложение с помощью INSTALL.exe")
        })?;
    let installed_version = check
        .installed_version
        .clone()
        .unwrap_or_else(|| "0.0.0".into());
    rep.log(format!(
        "Установленная версия: {}",
        check
            .installed_version
            .as_deref()
            .unwrap_or("не определена")
    ));
    rep.log(format!("Доступная версия: {}", check.latest_version));
    rep.log(format!("Источник: {}", check.source_label));
    if check.newer_installed {
        return Err(
            OpError::new("Установлена более новая версия, чем доступна в источнике").detail(
                format!(
                    "установлена {}, доступна {}",
                    installed_version, check.latest_version
                ),
            ),
        );
    }
    if !check.available {
        // Already up to date: idempotent success without changes.
        let message = format!(
            "Установлена последняя версия {} — обновление не требуется",
            check.latest_version
        );
        rep.log(&message);
        rep.progress(100.0, "Обновление не требуется", &message);
        return Ok(UpdateOutcome {
            updated: false,
            from_version: installed_version,
            to_version: check.latest_version.clone(),
            install_dir: target.display().to_string(),
            log_file: rep.log_path().display().to_string(),
            files_updated: 0,
            bytes_written: 0,
            downloaded: false,
            bytes_downloaded: 0,
            source_label: check.source_label.clone(),
            package_sha256: String::new(),
            backup_dir: None,
            launch_check: String::new(),
            launched: false,
            message,
        });
    }
    check_cancel(cancel)?;
    let old_uninstall_entry = registry.read_uninstall();
    let old_version = installed_version.clone();
    let target_dir = target.clone();
    let allow_loopback = loopback_allowed(env);

    // Obtain package bytes (download / local / embedded).
    let (package_storage, downloaded, bytes_downloaded): (Vec<u8>, bool, u64) = match &check.origin
    {
        UpdateOrigin::Embedded => {
            rep.progress(
                8.0,
                "Подготовка обновления",
                "Используется встроенный пакет обновления",
            );
            (embedded_package.to_vec(), false, 0)
        }
        UpdateOrigin::LocalPackage { path, .. } => {
            rep.progress(8.0, "Подготовка обновления", "Чтение локального пакета…");
            rep.log(format!("Чтение локального пакета: {path}"));
            let bytes =
                crate::common::read_file_limited(Path::new(path), MAX_PACKAGE_BYTES as u64, cancel)
                    .map_err(|e| OpError::new("Не удалось прочитать локальный пакет").detail(e))?;
            (bytes, false, 0)
        }
        UpdateOrigin::Remote {
            manifest_url,
            package_url,
            sha256,
            size,
        } => {
            rep.progress(
                6.0,
                "Загрузка обновления",
                "Подключение к серверу обновлений…",
            );
            rep.log(format!(
                "Загрузка пакета: {} (манифест {})",
                crate::common::truncate_chars(package_url, 300),
                crate::common::truncate_chars(manifest_url, 200)
            ));
            let mut last_pct = 6.0f32;
            let mut download_progress = |done: u64, total: Option<u64>| {
                let pct = match total {
                    Some(t) if t > 0 => 6.0 + 36.0 * (done as f32 / t as f32),
                    _ => (last_pct + 0.2).min(40.0),
                };
                last_pct = pct;
                rep.progress(
                    pct,
                    "Загрузка обновления",
                    &format!(
                        "Загружено {} из {}",
                        crate::logger::format_bytes(done),
                        total
                            .map(crate::logger::format_bytes)
                            .unwrap_or_else(|| "?".into())
                    ),
                );
            };
            let http_opts = HttpOptions {
                allow_loopback_http: allow_loopback,
                deadline: Some(Instant::now() + DOWNLOAD_DEADLINE),
            };
            let bytes = http_get(
                package_url,
                MAX_PACKAGE_BYTES,
                &http_opts,
                &mut download_progress,
                cancel,
            )
            .map_err(|e| match e {
                FetchError::Cancelled => OpError::cancelled(),
                FetchError::Message(m) => OpError::new("Не удалось загрузить обновление").detail(m),
            })?;
            if bytes.len() as u64 != *size {
                return Err(
                    OpError::new("Размер загруженного пакета не совпадает с манифестом")
                        .detail(format!("ожидалось {size}, получено {}", bytes.len())),
                );
            }
            // The package SHA-256 is verified once inside `parse_package`
            // below; the value comes from the signed manifest.
            let _ = sha256;
            let n = bytes.len() as u64;
            (bytes, true, n)
        }
    };

    // Verify package and expected hashes (single hash of the package bytes).
    rep.progress(44.0, "Проверка пакета", "Проверка SHA-256 файлов пакета…");
    let expected_pkg_sha: Option<&str> = match &check.origin {
        UpdateOrigin::LocalPackage {
            expected_sha256, ..
        } => Some(expected_sha256.as_str()),
        UpdateOrigin::Remote { sha256, .. } => Some(sha256.as_str()),
        UpdateOrigin::Embedded => None,
    };
    let pkg = parse_package(&package_storage, expected_pkg_sha)
        .map_err(|e| OpError::new("Проверка пакета обновления не пройдена").detail(e))?;
    if pkg.manifest.version != check.latest_version {
        return Err(
            OpError::new("Версия пакета не совпадает с проверенной версией").detail(format!(
                "ожидалось {}, в пакете {}",
                check.latest_version, pkg.manifest.version
            )),
        );
    }
    rep.log(format!(
        "Пакет проверен: версия {}, файлов {}, SHA-256 {}",
        pkg.manifest.version,
        pkg.files.len(),
        pkg.package_sha256
    ));
    check_cancel(cancel)?;

    let mut backup_dir: Option<PathBuf> = None;
    let mut written: Vec<PathBuf> = Vec::new();
    let mut new_uninstall_written = false;
    let mut new_updater_written = false;
    let mut launch_ok = String::new();
    let mut committed_manifest = false;
    let mut log_dest: Option<PathBuf> = None;

    let outcome = (|| -> Result<UpdateOutcome, OpError> {
        // Backup existing installation.
        rep.progress(
            46.0,
            "Резервная копия",
            "Сохранение текущей версии перед обновлением…",
        );
        let old_stats = crate::common::dir_stats(&target_dir);
        rep.log(format!(
            "Текущая установка: {} ({}), файлов {}, создаётся резервная копия…",
            old_version,
            target_dir.display(),
            old_stats.0
        ));
        let mut backup_progress = |done: u64, total: u64| {
            let pct = 46.0 + 12.0 * (done as f32 / total.max(1) as f32);
            rep.progress(pct, "Резервная копия", "Копирование файлов текущей версии…");
        };
        let bdir = backup_install_dir(&target_dir, "update", cancel, &mut backup_progress)
            .map_err(|e| {
                OpError::new("Не удалось создать резервную копию перед обновлением").detail(e)
            })?;
        rep.log(format!("Резервная копия: {}", bdir.display()));
        backup_dir = Some(bdir);
        check_cancel(cancel)?;

        // Stop processes from the installation directory (graceful first).
        rep.progress(
            60.0,
            "Подготовка",
            "Остановка запущенных процессов Luma Overlay…",
        );
        let killed = crate::processes::terminate_processes_in_dir(env, &target_dir)
            .map_err(|e| OpError::new("Не удалось остановить приложение").detail(e))?;
        if killed > 0 {
            rep.log(format!("Остановлено процессов: {killed}"));
        }
        check_cancel(cancel)?;

        // Replace files transactionally.
        let total_bytes = pkg.manifest.total_bytes().max(1);
        let mut written_bytes = 0u64;
        for (name, data) in &pkg.files {
            check_cancel(cancel)?;
            let dest = target_dir.join(name);
            rep.progress(
                62.0 + 21.0 * (written_bytes as f32 / total_bytes as f32),
                "Установка обновления",
                &format!(
                    "Замена {name} ({})…",
                    crate::logger::format_bytes(data.len() as u64)
                ),
            );
            rep.log(format!("Запись {}", dest.display()));
            if name.eq_ignore_ascii_case(UPDATE_EXE) {
                write_update_exe(&target_dir, data, cancel).map_err(|e| {
                    OpError::new("Ошибка замены файла").detail(format!("{}: {e}", dest.display()))
                })?;
                new_updater_written = true;
            } else {
                write_file_atomic(&dest, data, cancel).map_err(|e| {
                    OpError::new("Ошибка замены файла").detail(format!("{}: {e}", dest.display()))
                })?;
            }
            written.push(dest);
            written_bytes = written_bytes.saturating_add(data.len() as u64);
            if name.eq_ignore_ascii_case(UNINSTALL_EXE) {
                new_uninstall_written = true;
            }
        }

        // Install UPDATE.exe if the target is a legacy install without it and
        // the package did not ship a new updater.
        let updater_path = target_dir.join(UPDATE_EXE);
        if !new_updater_written && !updater_path.is_file() {
            if let Ok(cur) = current_exe_path() {
                if let Ok(bytes) = crate::common::read_file_limited(&cur, 64 * 1024 * 1024, cancel)
                {
                    write_file_atomic(&updater_path, &bytes, cancel)
                        .map_err(|e| OpError::new("Не удалось установить UPDATE.exe").detail(e))?;
                    written.push(updater_path);
                    rep.log(format!(
                        "Установлен {}",
                        target_dir.join(UPDATE_EXE).display()
                    ));
                }
            }
        }
        check_cancel(cancel)?;

        // Write new manifest.
        let manifest = InstallManifest::new(
            &pkg.manifest.version,
            &pkg.package_sha256,
            package_storage.len() as u64,
            pkg.manifest.files.clone(),
        );
        rep.progress(85.0, "Установка обновления", "Запись манифеста установки…");
        write_manifest(&target_dir, &manifest)
            .map_err(|e| OpError::new("Не удалось записать манифест обновления").detail(e))?;
        written.push(target_dir.join(MANIFEST_FILE));
        committed_manifest = true;

        // Remove legacy files not present in new package.
        for legacy in [LEGACY_UNINSTALL_EXE, LEGACY_OLD_EXE] {
            let p = target_dir.join(legacy);
            let in_pkg = pkg
                .files
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case(legacy));
            if !in_pkg && p.is_file() && fs::remove_file(&p).is_ok() {
                rep.log(format!("Удалён устаревший файл {}", p.display()));
            }
        }

        // Integrity + signature + launch verification.
        rep.progress(
            88.0,
            "Проверка целостности",
            "Сверка SHA-256 обновлённых файлов…",
        );
        verify_manifest_files(&target_dir, &manifest, cancel).map_err(|e| {
            OpError::new("Проверка целостности обновлённых компонентов не пройдена").detail(e)
        })?;
        rep.log("Целостность обновлённых компонентов подтверждена");

        verify_installed_signatures(&target_dir, &pkg, rep)?;
        check_cancel(cancel)?;

        rep.progress(
            92.0,
            "Проверка запуска",
            "Запуск luma-overlay.exe --version…",
        );
        let ver = probe_version(&target_dir.join(APP_EXE)).map_err(|e| {
            OpError::new("Проверка запуска обновлённого приложения не пройдена").detail(e)
        })?;
        if ver != pkg.manifest.version {
            return Err(
                OpError::new("Обновлённое приложение сообщило неверную версию").detail(format!(
                    "ожидалось {}, получено {ver}",
                    pkg.manifest.version
                )),
            );
        }
        launch_ok = format!("Luma Overlay {ver} — запуск подтверждён");
        rep.log(&launch_ok);
        check_cancel(cancel)?;

        // Update uninstall registry entry version/size.
        rep.progress(95.0, "Регистрация", "Обновление записи в реестре…");
        let entry: UninstallEntry =
            uninstall_entry_for(&target_dir, &pkg.manifest.version, Some(&manifest));
        registry
            .write_uninstall(&entry)
            .map_err(|e| OpError::new("Не удалось обновить запись удаления в реестре").detail(e))?;
        rep.log(format!(
            "Запись удаления обновлена: версия {}",
            pkg.manifest.version
        ));

        let launched = if opts.launch_after {
            match crate::common::launch_detached(&target_dir.join(APP_EXE), &[]) {
                Ok(()) => {
                    rep.log("Luma Overlay запущена");
                    true
                }
                Err(e) => {
                    rep.log(format!(
                        "Предупреждение: не удалось запустить приложение: {e}"
                    ));
                    false
                }
            }
        } else {
            false
        };

        // Keep only the newest backups.
        prune_backups(&target_dir, 3);

        rep.progress(100.0, "Готово", "Обновление успешно завершено");
        rep.log(format!(
            "Обновление завершено: {} → {}",
            old_version, pkg.manifest.version
        ));
        if !new_uninstall_written {
            rep.log("Примечание: пакет не содержал UNINSTALL.exe");
        }
        let update_log = target_dir.join("logs").join("update.log");
        if fs::create_dir_all(update_log.parent().unwrap_or(&target_dir)).is_ok()
            && fs::copy(rep.log_path(), &update_log).is_ok()
        {
            log_dest = Some(update_log);
        }
        let log_file = log_dest
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| rep.log_path().display().to_string());
        Ok(UpdateOutcome {
            updated: true,
            from_version: old_version.clone(),
            to_version: pkg.manifest.version.clone(),
            install_dir: target_dir.display().to_string(),
            log_file,
            files_updated: pkg.files.len(),
            bytes_written: written_bytes,
            downloaded,
            bytes_downloaded,
            source_label: check.source_label.clone(),
            package_sha256: pkg.package_sha256.clone(),
            backup_dir: backup_dir.as_ref().map(|p| p.display().to_string()),
            launch_check: launch_ok.clone(),
            launched,
            message: format!(
                "Обновление {} → {} завершено",
                old_version, pkg.manifest.version
            ),
        })
    })();

    match outcome {
        Ok(out) => Ok(out),
        Err(mut err) => {
            // Roll back if we modified anything after the backup.
            let touched = committed_manifest || !written.is_empty() || backup_dir.is_some();
            if touched {
                rep.log(format!("Ошибка: {} — выполняется откат обновления…", err));
                let rb_cancel = AtomicBool::new(false);
                match rollback_update(
                    registry,
                    &target_dir,
                    backup_dir.as_deref(),
                    &old_uninstall_entry,
                    &written,
                    &rb_cancel,
                    rep,
                ) {
                    Ok(()) => {
                        err.rolled_back = true;
                        let mut d = err.detail;
                        if !d.is_empty() {
                            d.push(' ');
                        }
                        d.push_str(&format!(
                            "Обновление отменено, предыдущая версия {} восстановлена.",
                            old_version
                        ));
                        err.detail = d;
                    }
                    Err(rb_err) => {
                        rep.log(format!("КРИТИЧЕСКАЯ ОШИБКА отката: {rb_err}"));
                        err.detail = format!(
                            "{} Не удалось полностью откатить обновление: {rb_err}. Резервная копия: {}",
                            err.detail,
                            backup_dir
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| "нет".into())
                        );
                    }
                }
            }
            Err(err)
        }
    }
}

/// Verify Authenticode signatures of the executables installed from a package
/// before any of them is executed (`--version` probe) or left in place.
fn verify_installed_signatures(
    target_dir: &Path,
    pkg: &crate::package::LoadedPackage<'_>,
    rep: &mut Reporter<'_, '_>,
) -> Result<(), OpError> {
    if !crate::winverify::enforcement_enabled() {
        rep.log("Примечание: проверка подписи Authenticode отключена в тестовой сборке без закреплённого сертификата");
        return Ok(());
    }
    for (name, _) in &pkg.files {
        if name.eq_ignore_ascii_case(APP_EXE)
            || name.eq_ignore_ascii_case(UNINSTALL_EXE)
            || name.eq_ignore_ascii_case(UPDATE_EXE)
        {
            let path = target_dir.join(name);
            crate::winverify::verify_authenticode(&path).map_err(|e| {
                OpError::new("Проверка цифровой подписи установленного компонента не пройдена")
                    .detail(e)
            })?;
            rep.log(format!("Подпись Authenticode подтверждена: {name}"));
        }
    }
    Ok(())
}

fn rollback_update(
    registry: &RegistryStore,
    target: &Path,
    backup: Option<&Path>,
    old_uninstall_entry: &Option<UninstallEntry>,
    written: &[PathBuf],
    cancel: &AtomicBool,
    rep: &mut Reporter<'_, '_>,
) -> Result<(), String> {
    rep.log("Откат обновления: восстановление файлов предыдущей версии…");
    // If the updater replaced itself while running, put the old binary back
    // before the generic tree restore (a running image cannot be overwritten).
    let old_updater = target.join(format!("{UPDATE_EXE}.old"));
    let cur_updater = target.join(UPDATE_EXE);
    if old_updater.is_file() {
        let failed = target.join(format!("{UPDATE_EXE}.failed"));
        let _ = fs::remove_file(&failed);
        if fs::rename(&cur_updater, &failed).is_ok()
            && fs::rename(&old_updater, &cur_updater).is_err()
        {
            let _ = fs::rename(&failed, &cur_updater);
        }
        let _ = fs::remove_file(&failed);
    }
    let _ = fs::remove_file(target.join(format!("{UPDATE_EXE}.new")));
    if let Some(bdir) = backup {
        crate::common::restore_tree_from_backup(bdir, target, cancel)?;
        rep.log(format!("Файлы восстановлены из {}", bdir.display()));
    } else {
        for p in written {
            let _ = fs::remove_file(p);
        }
    }
    // Restore registry uninstall entry to its previous state.
    match old_uninstall_entry {
        Some(entry) => {
            registry.write_uninstall(entry)?;
            rep.log("Запись удаления в реестре восстановлена");
        }
        None => {
            let _ = registry.remove_uninstall();
        }
    }
    Ok(())
}

/// Verify the SHA-256 of a file (helper used by tooling/tests).
pub fn file_sha256(path: &Path) -> Result<String, String> {
    sha256_file_cancellable(path, &AtomicBool::new(false)).map_err(|e| e.to_string())
}

/// Build a signed manifest for a package (offline signing tool).
pub fn build_signed_manifest(
    version: &str,
    url: &str,
    sha256: &str,
    size: u64,
    notes: &str,
    seed: &[u8; 32],
) -> Result<RemoteManifest, String> {
    let mut manifest = RemoteManifest {
        version: version.to_string(),
        url: url.to_string(),
        sha256: sha256.to_ascii_lowercase(),
        size,
        notes: notes.to_string(),
        not_after_unix_ms: None,
        signature: String::new(),
    };
    manifest.validate_fields()?;
    manifest.sign_with_seed(seed)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SEED: [u8; 32] = [
        0x9c, 0x6d, 0x40, 0x13, 0x81, 0xd7, 0xb0, 0xd6, 0xa7, 0x88, 0x24, 0x30, 0x5d, 0x8c, 0xb7,
        0xf1, 0xda, 0xdb, 0x04, 0xd0, 0x0b, 0x62, 0x02, 0xce, 0x9f, 0xd5, 0x01, 0x9d, 0x18, 0x86,
        0x67, 0x60,
    ];

    #[test]
    fn dev_key_matches_test_seed() {
        let public = crypto::ed25519_public_key(&TEST_SEED);
        assert_eq!(crypto::hex_encode(&public), DEV_PUBLIC_KEY_HEX);
    }

    #[test]
    fn signed_manifest_expiry_is_covered_by_signature_and_enforced() {
        let sha = "b".repeat(64);
        let mut m = build_signed_manifest(
            "1.3.0",
            "https://example.invalid/payload.lpk",
            &sha,
            2048,
            "release notes",
            &TEST_SEED,
        )
        .unwrap();
        // Legacy manifest without expiry keeps the legacy canonical bytes.
        let legacy_len = m.canonical_signing_bytes().len();
        // Far-future signed expiry verifies and survives JSON round-trip.
        m.not_after_unix_ms = Some(u64::MAX / 2);
        m.sign_with_seed(&TEST_SEED).unwrap();
        let json = serde_json::to_string(&m).unwrap();
        let parsed: RemoteManifest = serde_json::from_str(&json).unwrap();
        assert!(parsed.verify_signature().is_ok());
        assert!(parsed.canonical_signing_bytes().len() > legacy_len);
        // Mutating the signed expiry after signing breaks the signature.
        let mut tampered = parsed.clone();
        tampered.not_after_unix_ms = Some(u64::MAX / 3);
        assert!(tampered.verify_signature().is_err());
        // An expired manifest is rejected even with a valid signature.
        let mut expired = build_signed_manifest(
            "1.3.0",
            "https://example.invalid/payload.lpk",
            &sha,
            2048,
            "release notes",
            &TEST_SEED,
        )
        .unwrap();
        expired.not_after_unix_ms = Some(1);
        assert!(expired.validate_fields().is_err());
    }

    #[test]
    fn signed_manifest_roundtrip_and_tamper_rejection() {
        let sha = "a".repeat(64);
        let mut m = build_signed_manifest(
            "1.2.0",
            "payload.lpk",
            &sha,
            1234,
            "release notes",
            &TEST_SEED,
        )
        .unwrap();
        m.signature = m.signature.to_lowercase();
        assert!(m.verify_signature().is_ok());

        let mut bad_sig = m.clone();
        bad_sig.signature = format!("00{}", &m.signature[2..]);
        assert!(bad_sig.verify_signature().is_err());

        let mut tampered_version = m.clone();
        tampered_version.version = "1.2.3".into();
        assert!(tampered_version.verify_signature().is_err());

        let mut tampered_url = m.clone();
        tampered_url.url = "https://evil.example/payload.lpk".into();
        assert!(tampered_url.verify_signature().is_err());

        let mut tampered_size = m.clone();
        tampered_size.size = 1235;
        assert!(tampered_size.verify_signature().is_err());

        let mut tampered_notes = m.clone();
        tampered_notes.notes = "other".into();
        assert!(tampered_notes.verify_signature().is_err());

        // Missing mandatory fields / malformed fields are rejected.
        let mut no_sha = m.clone();
        no_sha.sha256 = String::new();
        assert!(no_sha.verify_signature().is_err());
        let mut zero_size = m.clone();
        zero_size.size = 0;
        assert!(zero_size.verify_signature().is_err());
        let mut huge = m.clone();
        huge.size = MAX_PACKAGE_BYTES as u64 + 1;
        assert!(huge.verify_signature().is_err());
        let mut long_ver = m.clone();
        long_ver.version = "1.0.0".repeat(20);
        assert!(long_ver.verify_signature().is_err());

        // Unsigned legacy manifest JSON (sha256/size optional, no signature)
        // must not deserialize at all.
        let legacy = r#"{"version":"1.0.1","url":"https://example.com/p.lpk"}"#;
        assert!(serde_json::from_str::<RemoteManifest>(legacy).is_err());
    }

    #[test]
    fn package_urls_must_be_https() {
        assert!(validate_package_url("https://example.com/p.lpk", false).is_ok());
        assert!(validate_package_url("http://example.com/p.lpk", false).is_err());
        assert!(validate_package_url("http://127.0.0.1:8080/p.lpk", false).is_err());
        assert!(validate_package_url("http://127.0.0.1:8080/p.lpk", true).is_ok());
        assert!(validate_package_url("http://127.attacker.example/p.lpk", true).is_err());
        assert!(validate_package_url("file:///C:/evil.lpk", false).is_err());
        assert!(validate_package_url(r"\\attacker\share\evil.lpk", true).is_err());
    }
}
