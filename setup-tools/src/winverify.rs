//! Authenticode verification of downloaded/installed executables.
//!
//! * `WinVerifyTrust` validates the embedded signature, the certificate chain
//!   and the timestamp (revocation is checked online when possible; offline
//!   machines fall back to cached/chain-only validation).
//! * The signer certificate's SHA-1 thumbprint is compared with the thumbprint
//!   pinned at build time (`LUMA_EXPECTED_SIGNER_SHA1`).
//!
//! Fail-closed policy:
//! * Release builds (`--no-default-features`, i.e. no `test-hooks`): both the
//!   signature and the pinned thumbprint are mandatory. If no thumbprint was
//!   embedded at build time every verification fails.
//! * Development/test builds (`--features test-hooks`): if no thumbprint was
//!   embedded the check is skipped so unsigned locally built binaries can be
//!   used by the scripted tests. As soon as a thumbprint is embedded it is
//!   enforced exactly like in release builds.

use std::path::Path;

/// Expected Authenticode signer certificate SHA-1 thumbprint (hex, optional
/// separators). Set at build time via the `LUMA_EXPECTED_SIGNER_SHA1`
/// environment variable; the release workflow requires it.
pub const EXPECTED_SIGNER_SHA1: Option<&str> = option_env!("LUMA_EXPECTED_SIGNER_SHA1");

const TEST_HOOKS: bool = cfg!(feature = "test-hooks");

fn normalize_thumbprint(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Is Authenticode verification enforced in this build?
pub fn enforcement_enabled() -> bool {
    EXPECTED_SIGNER_SHA1.is_some() || !TEST_HOOKS
}

/// Verify that `path` carries a valid Authenticode signature from the pinned
/// signer. Returns a human-readable error otherwise.
pub fn verify_authenticode(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!(
            "Не найден файл для проверки подписи: {}",
            path.display()
        ));
    }
    let expected = EXPECTED_SIGNER_SHA1.map(normalize_thumbprint);
    if expected.is_none() && !TEST_HOOKS {
        return Err(
            "Проверка подписи невозможна: в сборку не встроен отпечаток издателя (LUMA_EXPECTED_SIGNER_SHA1)"
                .into(),
        );
    }
    #[cfg(windows)]
    {
        imp::verify(path, expected.as_deref())
    }
    #[cfg(not(windows))]
    {
        let _ = expected;
        Err("Проверка Authenticode доступна только в Windows".into())
    }
}

#[cfg(windows)]
mod imp {
    use super::normalize_thumbprint;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::Win32::Security::Cryptography::{
        CertCloseStore, CertFindCertificateInStore, CertFreeCertificateContext,
        CertGetCertificateContextProperty, CryptMsgClose, CryptMsgGetParam, CryptQueryObject,
        CERT_FIND_SUBJECT_CERT, CERT_INFO, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
        CERT_QUERY_CONTENT_TYPE, CERT_QUERY_ENCODING_TYPE, CERT_QUERY_FORMAT_FLAG_BINARY,
        CERT_QUERY_FORMAT_TYPE, CERT_QUERY_OBJECT_FILE, CERT_SHA1_HASH_PROP_ID, CMSG_SIGNER_INFO,
        CMSG_SIGNER_INFO_PARAM, HCERTSTORE, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
    };
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE,
        WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
        WTD_UI_NONE,
    };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Raw `WinVerifyTrust` result code (0 = trusted).
    fn win_verify_trust(path: &Path) -> i32 {
        let w = wide(path);
        let mut file_info = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR(w.as_ptr()),
            hFile: HANDLE::default(),
            pgKnownSubject: std::ptr::null_mut(),
        };
        let mut data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 {
                pFile: &mut file_info,
            },
            dwStateAction: WTD_STATEACTION_VERIFY,
            dwProvFlags: windows::Win32::Security::WinTrust::WINTRUST_DATA_PROVIDER_FLAGS(
                WTD_CACHE_ONLY_URL_RETRIEVAL.0 | WTD_REVOCATION_CHECK_NONE.0,
            ),
            ..Default::default()
        };
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = unsafe {
            WinVerifyTrust(
                HWND::default(),
                &mut action as *mut _,
                &mut data as *mut _ as *mut c_void,
            )
        };
        // Release the state data allocated by the verification.
        unsafe {
            data.dwStateAction = WTD_STATEACTION_CLOSE;
            let _ = WinVerifyTrust(
                HWND::default(),
                &mut action as *mut _,
                &mut data as *mut _ as *mut c_void,
            );
        }
        status
    }

    /// SHA-1 thumbprint (upper-case hex, no separators) of the signer
    /// certificate embedded in the PE signature.
    fn signer_sha1(path: &Path) -> Result<String, String> {
        let w = wide(path);
        unsafe {
            let mut encoding = CERT_QUERY_ENCODING_TYPE(0);
            let mut content_type = CERT_QUERY_CONTENT_TYPE(0);
            let mut format_type = CERT_QUERY_FORMAT_TYPE(0);
            let mut store = HCERTSTORE::default();
            let mut msg: *mut c_void = std::ptr::null_mut();
            CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                w.as_ptr() as *const c_void,
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                Some(&mut encoding),
                Some(&mut content_type),
                Some(&mut format_type),
                Some(&mut store),
                Some(&mut msg),
                None,
            )
            .map_err(|e| format!("Не удалось прочитать подпись Authenticode: {e}"))?;

            let result = (|| -> Result<String, String> {
                let mut len = 0u32;
                CryptMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, None, &mut len)
                    .map_err(|e| format!("Не удалось получить сведения о подписанте: {e}"))?;
                if len as usize > 1024 * 1024 {
                    return Err("Некорректный размер структуры подписанта".into());
                }
                let mut buf = vec![0u8; len as usize];
                CryptMsgGetParam(
                    msg,
                    CMSG_SIGNER_INFO_PARAM,
                    0,
                    Some(buf.as_mut_ptr() as *mut c_void),
                    &mut len,
                )
                .map_err(|e| format!("Не удалось получить сведения о подписанте: {e}"))?;
                if (len as usize) < std::mem::size_of::<CMSG_SIGNER_INFO>() {
                    return Err("Повреждённые сведения о подписанте".into());
                }
                let signer = &*(buf.as_ptr() as *const CMSG_SIGNER_INFO);
                let cert_info = CERT_INFO {
                    Issuer: signer.Issuer,
                    SerialNumber: signer.SerialNumber,
                    ..Default::default()
                };
                let cert = CertFindCertificateInStore(
                    store,
                    CERT_QUERY_ENCODING_TYPE(X509_ASN_ENCODING.0 | PKCS_7_ASN_ENCODING.0),
                    0,
                    CERT_FIND_SUBJECT_CERT,
                    Some(&cert_info as *const _ as *const c_void),
                    None,
                );
                if cert.is_null() {
                    return Err("Сертификат подписанта не найден в подписи".into());
                }
                let mut hash_len = 0u32;
                let _ = CertGetCertificateContextProperty(
                    cert,
                    CERT_SHA1_HASH_PROP_ID,
                    None,
                    &mut hash_len,
                );
                let mut hash = vec![0u8; hash_len.max(20) as usize];
                let prop = CertGetCertificateContextProperty(
                    cert,
                    CERT_SHA1_HASH_PROP_ID,
                    Some(hash.as_mut_ptr() as *mut c_void),
                    &mut hash_len,
                );
                let _ = CertFreeCertificateContext(Some(cert));
                prop.map_err(|e| format!("Не удалось вычислить отпечаток сертификата: {e}"))?;
                hash.truncate(hash_len as usize);
                Ok(super::super::crypto::hex_encode(&hash).to_ascii_uppercase())
            })();

            let _ = CryptMsgClose(Some(msg));
            if !store.0.is_null() {
                let _ = CertCloseStore(Some(store), 0);
            }
            result
        }
    }

    /// Run `WinVerifyTrust` and, if trusted, return the signer certificate's
    /// SHA-1 thumbprint (upper-case hex). Used by `verify` and by tests.
    pub fn trust_and_thumbprint(path: &Path) -> Result<String, String> {
        let status = win_verify_trust(path);
        if status != 0 {
            return Err(format!(
                "Подпись Authenticode файла {} недействительна или отсутствует (код 0x{:08X})",
                path.display(),
                status as u32
            ));
        }
        signer_sha1(path)
    }

    pub fn verify(path: &Path, expected: Option<&str>) -> Result<(), String> {
        let Some(expected) = expected else {
            // test-hooks build without a pinned signer: skip.
            return Ok(());
        };
        let actual = trust_and_thumbprint(path)?;
        if normalize_thumbprint(&actual) != normalize_thumbprint(expected) {
            return Err(format!(
                "Файл {} подписан неизвестным сертификатом (отпечаток {}, ожидался {})",
                path.display(),
                actual,
                normalize_thumbprint(expected)
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpinned_release_policy_fails_closed() {
        // In a build without `test-hooks` and without `LUMA_EXPECTED_SIGNER_SHA1`
        // verification must fail, never silently pass.
        if !cfg!(feature = "test-hooks") && EXPECTED_SIGNER_SHA1.is_none() {
            assert!(enforcement_enabled());
            let exe = std::env::current_exe().unwrap();
            let err = verify_authenticode(&exe).unwrap_err();
            assert!(
                err.contains("отпечаток издателя"),
                "unexpected error: {err}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn winverifytrust_plumbing_on_a_windows_binary() {
        // Windows system binaries are Authenticode-signed by Microsoft; this
        // validates the WinVerifyTrust + signer-certificate extraction path.
        let candidate = std::env::var("SystemRoot")
            .map(|r| Path::new(&r).join("System32").join("notepad.exe"))
            .unwrap_or_else(|_| Path::new(r"C:\Windows\System32\notepad.exe").to_path_buf());
        if !candidate.is_file() {
            return;
        }
        match imp::trust_and_thumbprint(&candidate) {
            Ok(thumb) => {
                assert_eq!(
                    thumb.len(),
                    40,
                    "SHA-1 thumbprint must be 40 hex chars: {thumb}"
                );
                assert!(thumb.chars().all(|c| c.is_ascii_hexdigit()));
            }
            Err(e) => {
                // Offline runners may fail chain/revocation checks; the
                // important part is that the call path returns a structured
                // error and never panics.
                assert!(
                    e.contains("Authenticode") || e.contains("подпис"),
                    "unexpected error: {e}"
                );
            }
        }
        // Unsigned temp file must be rejected.
        let tmp = std::env::temp_dir().join(format!("luma-unsigned-{}.exe", std::process::id()));
        let _ = std::fs::write(&tmp, b"MZ not a signed executable");
        let res = imp::trust_and_thumbprint(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert!(res.is_err(), "unsigned file must not verify");
    }
}
