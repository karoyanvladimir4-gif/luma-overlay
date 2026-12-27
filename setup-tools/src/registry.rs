//! Registry access (real HKCU for normal mode, a JSON file in sandbox tests).
//! Only the app's own uninstall key and `HKCU\...\Run\LumaOverlay` value are
//! ever written or deleted.

use crate::paths::{
    Env, PRODUCT, REG_RUN_SUBKEY, REG_RUN_VALUE, REG_UNINSTALL_PARENT, REG_UNINSTALL_SUBKEY,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct UninstallEntry {
    pub display_name: String,
    pub display_version: String,
    pub publisher: String,
    pub install_location: String,
    pub uninstall_string: String,
    pub display_icon: String,
    pub quiet_uninstall_string: String,
    pub main_binary_name: String,
    pub estimated_size_kb: u32,
    pub install_date: String,
}

impl UninstallEntry {
    pub fn new(
        version: &str,
        install_dir: &Path,
        estimated_size_kb: u32,
        install_date: &str,
    ) -> Self {
        let dir = install_dir.display().to_string();
        let app = install_dir
            .join(crate::paths::APP_EXE)
            .display()
            .to_string();
        let uninst = install_dir
            .join(crate::paths::UNINSTALL_EXE)
            .display()
            .to_string();
        Self {
            display_name: PRODUCT.into(),
            display_version: version.into(),
            publisher: "Luma".into(),
            install_location: dir,
            uninstall_string: format!("\"{uninst}\""),
            display_icon: format!("\"{app}\",0"),
            quiet_uninstall_string: format!("\"{uninst}\" --silent"),
            main_binary_name: crate::paths::APP_EXE.into(),
            estimated_size_kb,
            install_date: install_date.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct SandboxRegistry {
    #[serde(default)]
    uninstall: Option<UninstallEntry>,
    #[serde(default)]
    run: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RegistryStore {
    sandbox_file: Option<PathBuf>,
}

impl RegistryStore {
    pub fn from_env(env: &Env) -> Self {
        Self {
            sandbox_file: env.sandbox_registry_file.clone(),
        }
    }

    pub fn is_sandbox(&self) -> bool {
        self.sandbox_file.is_some()
    }

    fn load_sandbox(&self) -> SandboxRegistry {
        let Some(path) = &self.sandbox_file else {
            return SandboxRegistry::default();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save_sandbox(&self, data: &SandboxRegistry) -> Result<(), String> {
        let Some(path) = &self.sandbox_file else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Не удалось создать папку реестра песочницы: {e}"))?;
        }
        let json = serde_json::to_string_pretty(data)
            .map_err(|e| format!("Не удалось сериализовать реестр песочницы: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json.as_bytes())
            .map_err(|e| format!("Не удалось записать реестр песочницы: {e}"))?;
        std::fs::rename(&tmp, path)
            .map_err(|e| format!("Не удалось сохранить реестр песочницы: {e}"))?;
        Ok(())
    }

    pub fn read_uninstall(&self) -> Option<UninstallEntry> {
        if self.sandbox_file.is_some() {
            return self.load_sandbox().uninstall;
        }
        #[cfg(windows)]
        {
            read_uninstall_entry(REG_UNINSTALL_SUBKEY)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub fn write_uninstall(&self, entry: &UninstallEntry) -> Result<(), String> {
        if self.sandbox_file.is_some() {
            let mut data = self.load_sandbox();
            data.uninstall = Some(entry.clone());
            return self.save_sandbox(&data);
        }
        #[cfg(windows)]
        {
            write_uninstall_entry(REG_UNINSTALL_SUBKEY, entry)
        }
        #[cfg(not(windows))]
        {
            Err("Реестр Windows недоступен".into())
        }
    }

    pub fn remove_uninstall(&self) -> Result<(), String> {
        if self.sandbox_file.is_some() {
            let mut data = self.load_sandbox();
            data.uninstall = None;
            return self.save_sandbox(&data);
        }
        #[cfg(windows)]
        {
            delete_reg_tree(REG_UNINSTALL_SUBKEY)
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }

    /// All uninstall keys whose `DisplayName` is exactly "Luma Overlay".
    /// Returns `(key_name, entry)`. In sandbox mode the single slot uses the
    /// key name "Luma Overlay".
    pub fn find_uninstall_entries(&self) -> Vec<(String, UninstallEntry)> {
        if self.sandbox_file.is_some() {
            return self
                .load_sandbox()
                .uninstall
                .map(|e| vec![(PRODUCT.to_string(), e)])
                .unwrap_or_default();
        }
        #[cfg(windows)]
        {
            let mut out = Vec::new();
            for sub in enumerate_subkeys(REG_UNINSTALL_PARENT) {
                let full = format!("{REG_UNINSTALL_PARENT}\\{sub}");
                if let Some(e) = read_uninstall_entry(&full) {
                    if e.display_name.trim().eq_ignore_ascii_case(PRODUCT) {
                        out.push((sub, e));
                    }
                }
            }
            out
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    pub fn remove_uninstall_subkey(&self, key_name: &str) -> Result<(), String> {
        if self.sandbox_file.is_some() {
            return self.remove_uninstall();
        }
        #[cfg(windows)]
        {
            // Safety: only delete a subkey that still resolves to our product.
            let full = format!("{REG_UNINSTALL_PARENT}\\{key_name}");
            if let Some(e) = read_uninstall_entry(&full) {
                if e.display_name.trim().eq_ignore_ascii_case(PRODUCT) {
                    return delete_reg_tree(&full);
                }
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }

    pub fn read_run(&self) -> Option<String> {
        if self.sandbox_file.is_some() {
            return self.load_sandbox().run;
        }
        #[cfg(windows)]
        {
            read_reg_sz(REG_RUN_SUBKEY, REG_RUN_VALUE)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub fn write_run(&self, command: &str) -> Result<(), String> {
        if self.sandbox_file.is_some() {
            let mut data = self.load_sandbox();
            data.run = Some(command.to_string());
            return self.save_sandbox(&data);
        }
        #[cfg(windows)]
        {
            write_reg_sz(REG_RUN_SUBKEY, REG_RUN_VALUE, command)
        }
        #[cfg(not(windows))]
        {
            Err("Реестр Windows недоступен".into())
        }
    }

    pub fn remove_run(&self) -> Result<(), String> {
        if self.sandbox_file.is_some() {
            let mut data = self.load_sandbox();
            data.run = None;
            return self.save_sandbox(&data);
        }
        #[cfg(windows)]
        {
            delete_reg_value(REG_RUN_SUBKEY, REG_RUN_VALUE)
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn read_reg_sz(subkey: &str, value: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, REG_ROUTINE_FLAGS};
    let sub = wide(subkey);
    let val = wide(value);
    unsafe {
        let mut buf = [0u16; 4096];
        let mut size = (buf.len() * 2) as u32;
        let status: WIN32_ERROR = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            REG_ROUTINE_FLAGS(0x0000_0002), // RRF_RT_REG_SZ
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        );
        if status.0 != 0 {
            return None;
        }
        let len = (size as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

#[cfg(windows)]
fn write_reg_value_bytes(
    subkey: &str,
    value: &str,
    kind: windows::Win32::System::Registry::REG_VALUE_TYPE,
    bytes: &[u8],
) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
        REG_OPEN_CREATE_OPTIONS,
    };
    let sub = wide(subkey);
    let val = wide(value);
    unsafe {
        let mut hkey = HKEY::default();
        let status: WIN32_ERROR = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPEN_CREATE_OPTIONS(0),
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if status.0 != 0 {
            return Err(format!(
                "Не удалось открыть раздел реестра {subkey} (код {})",
                status.0
            ));
        }
        let res: WIN32_ERROR = RegSetValueExW(hkey, PCWSTR(val.as_ptr()), None, kind, Some(bytes));
        let _ = RegCloseKey(hkey);
        if res.0 != 0 {
            return Err(format!(
                "Не удалось записать значение реестра {value} (код {})",
                res.0
            ));
        }
        Ok(())
    }
}

#[cfg(windows)]
fn write_reg_sz(subkey: &str, value: &str, data: &str) -> Result<(), String> {
    let mut bytes = Vec::with_capacity((data.len() + 1) * 2);
    for u in data.encode_utf16().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    write_reg_value_bytes(
        subkey,
        value,
        windows::Win32::System::Registry::REG_SZ,
        &bytes,
    )
}

#[cfg(windows)]
fn write_reg_dword(subkey: &str, value: &str, data: u32) -> Result<(), String> {
    write_reg_value_bytes(
        subkey,
        value,
        windows::Win32::System::Registry::REG_DWORD,
        &data.to_le_bytes(),
    )
}

#[cfg(windows)]
fn delete_reg_value(subkey: &str, value: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
    };
    let sub = wide(subkey);
    let val = wide(value);
    unsafe {
        let mut hkey = HKEY::default();
        let status: WIN32_ERROR = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            Some(0),
            KEY_WRITE,
            &mut hkey,
        );
        if status.0 != 0 {
            // Key missing means the value is absent already.
            return if status.0 == 2 {
                Ok(())
            } else {
                Err(format!(
                    "Не удалось открыть раздел {subkey} (код {})",
                    status.0
                ))
            };
        }
        let res: WIN32_ERROR = RegDeleteValueW(hkey, PCWSTR(val.as_ptr()));
        let _ = RegCloseKey(hkey);
        // 2 = ERROR_FILE_NOT_FOUND (already absent).
        if res.0 == 0 || res.0 == 2 {
            Ok(())
        } else {
            Err(format!(
                "Не удалось удалить значение реестра {value} (код {})",
                res.0
            ))
        }
    }
}

#[cfg(windows)]
fn delete_reg_tree(subkey: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    let sub = wide(subkey);
    let res: WIN32_ERROR = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr())) };
    if res.0 == 0 || res.0 == 2 {
        Ok(())
    } else {
        Err(format!(
            "Не удалось удалить раздел реестра {subkey} (код {})",
            res.0
        ))
    }
}

#[cfg(windows)]
fn read_uninstall_entry(subkey: &str) -> Option<UninstallEntry> {
    let display_name = read_reg_sz(subkey, "DisplayName")?;
    let strv = |name: &str| read_reg_sz(subkey, name).unwrap_or_default();
    let estimated = read_reg_dword(subkey, "EstimatedSize").unwrap_or(0);
    Some(UninstallEntry {
        display_name,
        display_version: strv("DisplayVersion"),
        publisher: strv("Publisher"),
        install_location: strv("InstallLocation"),
        uninstall_string: strv("UninstallString"),
        display_icon: strv("DisplayIcon"),
        quiet_uninstall_string: strv("QuietUninstallString"),
        main_binary_name: strv("MainBinaryName"),
        estimated_size_kb: estimated,
        install_date: strv("InstallDate"),
    })
}

#[cfg(windows)]
fn read_reg_dword(subkey: &str, value: &str) -> Option<u32> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, REG_ROUTINE_FLAGS};
    let sub = wide(subkey);
    let val = wide(value);
    unsafe {
        let mut data = 0u32;
        let mut size = 4u32;
        let status: WIN32_ERROR = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            REG_ROUTINE_FLAGS(0x0000_0010), // RRF_RT_REG_DWORD
            None,
            Some(&mut data as *mut _ as *mut _),
            Some(&mut size),
        );
        if status.0 == 0 {
            Some(data)
        } else {
            None
        }
    }
}

#[cfg(windows)]
fn write_uninstall_entry(subkey: &str, e: &UninstallEntry) -> Result<(), String> {
    write_reg_sz(subkey, "DisplayName", &e.display_name)?;
    write_reg_sz(subkey, "DisplayVersion", &e.display_version)?;
    write_reg_sz(subkey, "Publisher", &e.publisher)?;
    write_reg_sz(subkey, "InstallLocation", &e.install_location)?;
    write_reg_sz(subkey, "UninstallString", &e.uninstall_string)?;
    write_reg_sz(subkey, "QuietUninstallString", &e.quiet_uninstall_string)?;
    write_reg_sz(subkey, "DisplayIcon", &e.display_icon)?;
    write_reg_sz(subkey, "MainBinaryName", &e.main_binary_name)?;
    write_reg_sz(subkey, "InstallDate", &e.install_date)?;
    write_reg_dword(subkey, "EstimatedSize", e.estimated_size_kb)?;
    write_reg_dword(subkey, "NoModify", 1)?;
    write_reg_dword(subkey, "NoRepair", 1)?;
    Ok(())
}

#[cfg(windows)]
fn enumerate_subkeys(parent: &str) -> Vec<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::WIN32_ERROR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    let par = wide(parent);
    let mut out = Vec::new();
    unsafe {
        let mut hkey = HKEY::default();
        let status: WIN32_ERROR = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(par.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        );
        if status.0 != 0 {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let res: WIN32_ERROR = RegEnumKeyExW(
                hkey,
                index,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            );
            if res.0 != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
            index += 1;
        }
        let _ = RegCloseKey(hkey);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_registry_roundtrip_and_safety_scan() {
        let dir = tempfile_dir();
        let env = Env::new(Some(dir.clone())).unwrap();
        let reg = RegistryStore::from_env(&env);
        assert!(reg.read_uninstall().is_none());
        assert!(reg
            .write_run("\"C:\\x\\luma-overlay.exe\" --autostart")
            .is_ok());
        assert_eq!(
            reg.read_run().as_deref(),
            Some("\"C:\\x\\luma-overlay.exe\" --autostart")
        );
        let entry = UninstallEntry::new("1.0.1", &dir.join("install"), 1234, "20261219");
        reg.write_uninstall(&entry).unwrap();
        assert_eq!(reg.read_uninstall().unwrap().display_name, "Luma Overlay");
        let found = reg.find_uninstall_entries();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "Luma Overlay");
        reg.remove_uninstall_subkey("Luma Overlay").unwrap();
        assert!(reg.find_uninstall_entries().is_empty());
        reg.remove_run().unwrap();
        assert!(reg.read_run().is_none());
    }

    fn tempfile_dir() -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "luma-setup-regtest-{}-{}",
            std::process::id(),
            crate::logger::now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}
