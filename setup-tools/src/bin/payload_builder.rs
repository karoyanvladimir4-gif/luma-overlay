//! Builds a verified `.lpk` package from the built application binary and
//! supporting files, and provides offline release tooling:
//!
//!   payload_builder --app ... --uninstall ... --output payload.lpk ...
//!   payload_builder keygen [--output key.json]
//!   payload_builder sign-manifest --version V --url U --sha256 H --size N
//!                    [--notes S] (--key-hex HEX | --key-file PATH) --output latest.json
//!   payload_builder sign-file --file PATH [--output PATH.sig]
//!                    (--key-hex HEX | --key-file PATH)
//!
//! Used by `scripts/build-distribution.ps1` and the release workflow.

use luma_setup_tools::crypto::{ed25519_public_key, ed25519_sign, hex_decode, hex_encode};
use luma_setup_tools::hash::sha256_hex;
use luma_setup_tools::logger::now_unix_ms;
use luma_setup_tools::package::{build_package, parse_package};
use luma_setup_tools::update::{build_signed_manifest, RemoteManifest};
use std::fs;
use std::path::PathBuf;

fn main() {
    if let Err(e) = run() {
        eprintln!("payload_builder error: {e}");
        std::process::exit(1);
    }
}

fn read_seed(key_hex: Option<String>, key_file: Option<PathBuf>) -> Result<[u8; 32], String> {
    let raw = if let Some(h) = key_hex {
        h
    } else if let Some(p) = key_file {
        fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?
    } else {
        return Err("--key-hex or --key-file is required".into());
    };
    let raw = raw.trim();
    let hex = if raw.starts_with('{') {
        let v: serde_json::Value =
            serde_json::from_str(raw).map_err(|e| format!("parse key json: {e}"))?;
        v.get("private_seed_hex")
            .and_then(|s| s.as_str())
            .ok_or("key json has no private_seed_hex")?
            .to_string()
    } else {
        raw.to_string()
    };
    let bytes = hex_decode(&hex).ok_or("key is not valid hex")?;
    if bytes.len() != 32 {
        return Err("Ed25519 seed must be 32 bytes (64 hex chars)".into());
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&bytes);
    Ok(seed)
}

fn write_json_file(path: &PathBuf, value: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
    }
    fs::write(
        path,
        serde_json::to_string_pretty(value).unwrap_or_default() + "\n",
    )
    .map_err(|e| format!("write {}: {e}", path.display()))
}

fn run_tool(args: &[String]) -> Result<(), String> {
    let mut key_hex: Option<String> = None;
    let mut key_file: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut version: Option<String> = None;
    let mut url: Option<String> = None;
    let mut sha256: Option<String> = None;
    let mut size: Option<u64> = None;
    let mut notes = String::new();
    let mut file: Option<PathBuf> = None;
    // Skip the subcommand name itself (args[0]).
    let mut i = 1;
    while i < args.len() {
        let (key, inline) = luma_setup_tools::cli::split_flag(&args[i]);
        let mut take = |flag: &str| -> Result<String, String> {
            luma_setup_tools::cli::value_for(args, &mut i, inline, flag)
        };
        match key {
            "--key-hex" => key_hex = Some(take("--key-hex")?),
            "--key-file" => key_file = Some(PathBuf::from(take("--key-file")?)),
            "--output" => output = Some(PathBuf::from(take("--output")?)),
            "--version" => version = Some(take("--version")?),
            "--url" => url = Some(take("--url")?),
            "--sha256" => sha256 = Some(take("--sha256")?),
            "--size" => {
                size = Some(
                    take("--size")?
                        .parse::<u64>()
                        .map_err(|_| "bad --size".to_string())?,
                )
            }
            "--notes" => notes = take("--notes")?,
            "--file" => file = Some(PathBuf::from(take("--file")?)),
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    match args.first().map(String::as_str) {
        Some("keygen") => {
            let mut seed = [0u8; 32];
            luma_setup_tools::crypto::random_bytes(&mut seed);
            let public = ed25519_public_key(&seed);
            let value = serde_json::json!({
                "algorithm": "ed25519",
                "public_key_hex": hex_encode(&public),
                "private_seed_hex": hex_encode(&seed),
                "warning": "KEEP PRIVATE. Never commit a production signing key.",
            });
            if let Some(out) = output {
                write_json_file(&out, &value)?;
                println!("{{ \"ok\": true, \"output\": \"{}\" }}", out.display());
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            }
            Ok(())
        }
        Some("sign-manifest") => {
            let seed = read_seed(key_hex, key_file)?;
            let manifest: RemoteManifest = build_signed_manifest(
                &version.ok_or("--version is required")?,
                &url.ok_or("--url is required")?,
                &sha256.ok_or("--sha256 is required")?,
                size.ok_or("--size is required")?,
                &notes,
                &seed,
            )?;
            // Self-verify against the public key derived from the seed.
            let public = ed25519_public_key(&seed);
            let sig = hex_decode(&manifest.signature).ok_or("bad signature")?;
            let mut sig_arr = [0u8; 64];
            sig_arr.copy_from_slice(&sig);
            if !luma_setup_tools::crypto::ed25519_verify(
                &public,
                &manifest.canonical_signing_bytes(),
                &sig_arr,
            ) {
                return Err("internal signature self-check failed".into());
            }
            let value = serde_json::to_value(&manifest).map_err(|e| e.to_string())?;
            match output {
                Some(out) => {
                    write_json_file(&out, &value)?;
                    println!(
                        "{{ \"ok\": true, \"output\": \"{}\", \"public_key_hex\": \"{}\" }}",
                        out.display(),
                        hex_encode(&public)
                    );
                }
                None => println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                ),
            }
            Ok(())
        }
        Some("sign-file") => {
            let seed = read_seed(key_hex, key_file)?;
            let file = file.ok_or("--file is required")?;
            let bytes = fs::read(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
            let sig = ed25519_sign(&seed, &bytes);
            let out = output.unwrap_or_else(|| {
                let mut os = file.as_os_str().to_os_string();
                os.push(".sig");
                PathBuf::from(os)
            });
            fs::write(&out, format!("{}\n", hex_encode(&sig)))
                .map_err(|e| format!("write {}: {e}", out.display()))?;
            println!(
                "{{ \"ok\": true, \"output\": \"{}\", \"public_key_hex\": \"{}\", \"sha256\": \"{}\" }}",
                out.display(),
                hex_encode(&ed25519_public_key(&seed)),
                sha256_hex(&bytes)
            );
            Ok(())
        }
        _ => Err("unknown command".into()),
    }
}

fn run() -> Result<(), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if matches!(
        raw.first().map(String::as_str),
        Some("keygen") | Some("sign-manifest") | Some("sign-file")
    ) {
        return run_tool(&raw);
    }
    let mut app: Option<PathBuf> = None;
    let mut uninstall: Option<PathBuf> = None;
    let mut license: Option<PathBuf> = None;
    let mut notices: Option<PathBuf> = None;
    let mut readme: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut version = env!("CARGO_PKG_VERSION").to_string();
    let mut notes = String::new();
    let mut created_ms: Option<u64> = None;
    let mut info_out: Option<PathBuf> = None;
    let mut i = 0;
    while i < raw.len() {
        let (key, inline) = luma_setup_tools::cli::split_flag(&raw[i]);
        let mut take = |flag: &str| -> Result<String, String> {
            luma_setup_tools::cli::value_for(&raw, &mut i, inline, flag)
        };
        match key {
            "--app" => app = Some(PathBuf::from(take("--app")?)),
            "--uninstall" => uninstall = Some(PathBuf::from(take("--uninstall")?)),
            "--license" => license = Some(PathBuf::from(take("--license")?)),
            "--notices" => notices = Some(PathBuf::from(take("--notices")?)),
            "--readme" => readme = Some(PathBuf::from(take("--readme")?)),
            "--output" => output = Some(PathBuf::from(take("--output")?)),
            "--version" => version = take("--version")?,
            "--notes" => notes = take("--notes")?,
            "--created-ms" => {
                created_ms = Some(
                    take("--created-ms")?
                        .parse::<u64>()
                        .map_err(|_| "bad --created-ms")?,
                )
            }
            "--info-out" => info_out = Some(PathBuf::from(take("--info-out")?)),
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    let app = app.ok_or("--app is required")?;
    let uninstall = uninstall.ok_or("--uninstall is required")?;
    let license = license.ok_or("--license is required")?;
    let notices = notices.ok_or("--notices is required")?;
    let output = output.ok_or("--output is required")?;

    let app_bytes = fs::read(&app).map_err(|e| format!("read {}: {e}", app.display()))?;
    let uninst_bytes =
        fs::read(&uninstall).map_err(|e| format!("read {}: {e}", uninstall.display()))?;
    if !app_bytes.starts_with(b"MZ") {
        return Err("application binary is not a PE executable".into());
    }
    if !uninst_bytes.starts_with(b"MZ") {
        return Err("uninstaller binary is not a PE executable".into());
    }
    let lic_bytes = fs::read(&license).map_err(|e| format!("read {}: {e}", license.display()))?;
    let notices_bytes =
        fs::read(&notices).map_err(|e| format!("read {}: {e}", notices.display()))?;
    let mut files: Vec<(&str, &[u8])> = vec![
        ("luma-overlay.exe", app_bytes.as_slice()),
        ("UNINSTALL.exe", uninst_bytes.as_slice()),
        ("LICENSE", lic_bytes.as_slice()),
        ("THIRD_PARTY_NOTICES.md", notices_bytes.as_slice()),
    ];
    let readme_bytes = if let Some(p) = &readme {
        if p.is_file() {
            Some(fs::read(p).map_err(|e| format!("read {}: {e}", p.display()))?)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(b) = &readme_bytes {
        files.push(("README.md", b.as_slice()));
    }
    let pkg = build_package(
        &version,
        created_ms.unwrap_or_else(now_unix_ms),
        &notes,
        &files,
    )?;
    // Self-verify the built package before writing it.
    let loaded = parse_package(&pkg, None)?;
    let pkg_sha = sha256_hex(&pkg);
    if loaded.package_sha256 != pkg_sha {
        return Err("internal package verification mismatch".into());
    }
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let tmp = output.with_extension("lpk.tmp");
    fs::write(&tmp, &pkg).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, &output).map_err(|e| format!("rename payload: {e}"))?;
    let mut result = serde_json::json!({
        "output": output.display().to_string(),
        "version": version,
        "size": pkg.len(),
        "sha256": pkg_sha,
        "files": loaded.manifest.files,
    });
    if let Some(info_path) = info_out {
        let _ = write_json_file(&info_path, &result);
    }
    result["ok"] = serde_json::json!(true);
    println!(
        "{}",
        serde_json::to_string_pretty(&result).unwrap_or_default()
    );
    Ok(())
}
