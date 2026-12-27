//! Embeds Windows VERSIONINFO resource metadata into the setup binaries.
//!
//! Uses the Windows SDK `rc.exe` that ships with the MSVC build tools (no
//! external crates). If `rc.exe` cannot be found the build continues with a
//! warning unless `LUMA_REQUIRE_VERSIONINFO=1` is set (the release pipeline
//! sets it, so release artifacts always carry version metadata).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=LUMA_REQUIRE_VERSIONINFO");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let require = env::var("LUMA_REQUIRE_VERSIONINFO").as_deref() == Ok("1");
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let numeric: Vec<u16> = version
        .split('.')
        .map(|p| {
            p.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u16>()
                .unwrap_or(0)
        })
        .collect();
    let v = |i: usize| numeric.get(i).copied().unwrap_or(0);
    let file_version = format!("{},{},{},{}", v(0), v(1), v(2), v(3));
    let version_str = format!("{}.{}.{}.{}", v(0), v(1), v(2), v(3));

    let Some(rc) = find_rc() else {
        if require {
            panic!("rc.exe (Windows SDK) not found and LUMA_REQUIRE_VERSIONINFO=1");
        }
        println!(
            "cargo:warning=rc.exe not found; setup binaries will have no VERSIONINFO resource"
        );
        return;
    };
    let out_dir = match env::var("OUT_DIR") {
        Ok(d) => PathBuf::from(d),
        Err(_) => return,
    };
    let rc_path = out_dir.join("luma_setup_version.rc");
    let res_path = out_dir.join("luma_setup_version.res");
    // No `#include <winver.h>`: rc.exe is invoked without a vcvars environment
    // and the SDK include directory is not on its INCLUDE path, so the few
    // constants needed are defined directly.
    let rc_text = format!(
        "#define VS_VERSION_INFO 1\n\
         VS_VERSION_INFO VERSIONINFO\n\
         FILEVERSION {file_version}\n\
         PRODUCTVERSION {file_version}\n\
         FILEFLAGSMASK 0x3fL\n\
         FILEFLAGS 0x0L\n\
         FILEOS 0x00040004L\n\
         FILETYPE 0x1L\n\
         FILESUBTYPE 0x0L\n\
         BEGIN\n\
         BLOCK \"StringFileInfo\"\n\
         BEGIN\n\
         BLOCK \"040904b0\"\n\
         BEGIN\n\
         VALUE \"CompanyName\", \"Luma\"\n\
         VALUE \"FileDescription\", \"Luma Overlay setup tool (installer / updater / uninstaller)\"\n\
         VALUE \"FileVersion\", \"{version_str}\"\n\
         VALUE \"InternalName\", \"LumaOverlaySetup\"\n\
         VALUE \"LegalCopyright\", \"Copyright (C) Luma. MIT License\"\n\
         VALUE \"ProductName\", \"Luma Overlay Setup Tools\"\n\
         VALUE \"ProductVersion\", \"{version_str}\"\n\
         END\n\
         END\n\
         BLOCK \"VarFileInfo\"\n\
         BEGIN\n\
         VALUE \"Translation\", 0x409, 1200\n\
         END\n\
         END\n"
    );
    if let Err(e) = fs::write(&rc_path, rc_text) {
        if require {
            panic!("failed to write .rc file: {e}");
        }
        println!("cargo:warning=failed to write .rc file: {e}");
        return;
    }
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();
    match status {
        Ok(s) if s.success() && res_path.is_file() => {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
        other => {
            let msg = format!("rc.exe failed: {other:?}");
            if require {
                panic!("{msg}");
            }
            println!("cargo:warning={msg}");
        }
    }
}

fn find_rc() -> Option<PathBuf> {
    // 1. Windows SDK: %ProgramFiles(x86)%\Windows Kits\10\bin\<version>\x64\rc.exe
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(base) = env::var(var) {
            let kits = Path::new(&base).join("Windows Kits").join("10").join("bin");
            let mut versions: Vec<(Vec<u32>, PathBuf)> = Vec::new();
            if let Ok(entries) = fs::read_dir(&kits) {
                for e in entries.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    let parts: Vec<u32> = name
                        .split('.')
                        .filter_map(|p| p.parse::<u32>().ok())
                        .collect();
                    let rc = e.path().join("x64").join("rc.exe");
                    if !parts.is_empty() && rc.is_file() {
                        versions.push((parts, rc));
                    }
                }
            }
            versions.sort_by(|a, b| a.0.cmp(&b.0));
            if let Some((_, rc)) = versions.pop() {
                return Some(rc);
            }
        }
    }
    // 2. PATH
    if let Ok(path) = env::var("PATH") {
        for dir in env::split_paths(&path) {
            let rc = dir.join("rc.exe");
            if rc.is_file() {
                return Some(rc);
            }
        }
    }
    None
}
