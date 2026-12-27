//! Minimal HTTPS/HTTP GET client built on the Windows WinHTTP library
//! (present in every supported Windows). Used to fetch update manifests and
//! update packages without extra crates.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone)]
pub enum FetchError {
    Cancelled,
    Message(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Cancelled => write!(f, "Загрузка отменена"),
            FetchError::Message(m) => write!(f, "{m}"),
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path: String,
}

/// Strict loopback check: only exact `localhost` or an IP address that parses
/// as `IpAddr::is_loopback()` (e.g. `127.0.0.1`, `::1`). Hostnames such as
/// `127.attacker.example`, `127.0.0.1.example.com` or `foo.localhost` are NOT
/// loopback.
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    h.parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Remote update traffic must be encrypted. Plain HTTP is only accepted for
/// loopback addresses in explicit test/sandbox mode (never for real hosts), so
/// an update cannot be silently tampered with in transit or downgraded by a
/// redirect. Loopback is also rejected in normal (non-sandbox) operation.
pub fn is_secure_url(url: &str) -> bool {
    match parse_url(url) {
        Ok(p) => p.https || is_loopback_host(&p.host),
        Err(_) => false,
    }
}

#[derive(Clone, Debug)]
pub struct HttpOptions {
    /// Allow plain HTTP to exact loopback addresses (sandbox tests only).
    pub allow_loopback_http: bool,
    /// Overall deadline for the whole request including redirects and body.
    pub deadline: Option<std::time::Instant>,
}

fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    let url = url.trim();
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("Поддерживаются только HTTP/HTTPS ссылки: {url}"));
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(format!("Некорректный адрес: {url}"));
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // IPv6 literal: [::1]:port
        let end = stripped
            .find(']')
            .ok_or_else(|| format!("Некорректный IPv6-адрес: {url}"))?;
        let host = &stripped[..end];
        let after = &stripped[end + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>()
                .map_err(|_| format!("Некорректный порт: {url}"))?
        } else if after.is_empty() {
            if https {
                443
            } else {
                80
            }
        } else {
            return Err(format!("Некорректный адрес: {url}"));
        };
        (host.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p
            .parse::<u16>()
            .map_err(|_| format!("Некорректный порт: {url}"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), if https { 443 } else { 80 })
    };
    if host.is_empty() {
        return Err(format!("Некорректный адрес: {url}"));
    }
    Ok(ParsedUrl {
        https,
        host,
        port,
        path,
    })
}

/// Resolve an absolute or relative URL against a base manifest URL.
pub fn resolve_url(base: &str, reference: &str) -> String {
    let reference = reference.trim();
    if reference.starts_with("http://") || reference.starts_with("https://") {
        return reference.to_string();
    }
    if let Some(rest) = reference.strip_prefix("//") {
        if let Some(pos) = base.find("://") {
            return format!("{}://{}", &base[..pos], rest);
        }
    }
    if reference.starts_with('/') {
        if let Some(pos) = base.find("://") {
            let scheme_end = pos + 3;
            let authority_end = base[scheme_end..]
                .find('/')
                .map(|i| scheme_end + i)
                .unwrap_or(base.len());
            return format!("{}{}", &base[..authority_end], reference);
        }
    }
    match base.rfind('/') {
        Some(pos) if pos > base.find("://").map(|p| p + 2).unwrap_or(0) => {
            format!("{}/{}", &base[..pos], reference.trim_start_matches("./"))
        }
        _ => format!("{base}/{reference}"),
    }
}

#[cfg(windows)]
struct WinHandle(*mut c_void);

#[cfg(windows)]
impl WinHandle {
    fn new(ptr: *mut c_void, what: &str) -> Result<Self, String> {
        if ptr.is_null() {
            Err(format!("WinHTTP: не удалось выполнить {what}"))
        } else {
            Ok(Self(ptr))
        }
    }
}

#[cfg(windows)]
impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = windows::Win32::Networking::WinHttp::WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Download `url` into memory with an optional overall deadline. `progress`
/// receives `(bytes_received, total?)`.
pub fn http_get(
    url: &str,
    max_bytes: usize,
    opts: &HttpOptions,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<Vec<u8>, FetchError> {
    http_get_inner(url, max_bytes, opts, progress, cancel, 5)
}

fn http_get_inner(
    url: &str,
    max_bytes: usize,
    opts: &HttpOptions,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
    redirects_left: u8,
) -> Result<Vec<u8>, FetchError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }
    let remaining_ms = || -> Result<u64, FetchError> {
        match opts.deadline {
            Some(dl) => {
                let now = std::time::Instant::now();
                if now >= dl {
                    Err(FetchError::Message(
                        "Превышен общий тайм-аут загрузки обновления".into(),
                    ))
                } else {
                    Ok((dl - now).as_millis().min(600_000) as u64)
                }
            }
            None => Ok(60_000),
        }
    };
    let remaining = remaining_ms()?;
    let parsed = parse_url(url).map_err(FetchError::Message)?;
    if !parsed.https && !(opts.allow_loopback_http && is_loopback_host(&parsed.host)) {
        return Err(FetchError::Message(format!(
            "Небезопасный адрес (нужен HTTPS): {url}. Обычный HTTP запрещён."
        )));
    }
    #[cfg(windows)]
    {
        use windows::core::{w, PCWSTR};
        use windows::Win32::Networking::WinHttp::{
            WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpReadData,
            WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
            INTERNET_DEFAULT_HTTPS_PORT, INTERNET_DEFAULT_HTTP_PORT,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_CONTENT_LENGTH,
            WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_LOCATION,
            WINHTTP_QUERY_STATUS_CODE,
        };
        let host_w = wide(&parsed.host);
        let path_w = wide(&parsed.path);
        let session = WinHandle::new(
            unsafe {
                WinHttpOpen(
                    w!("LumaOverlaySetup/1.0"),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            },
            "WinHttpOpen",
        )
        .map_err(FetchError::Message)?;
        let clamp = |v: u64| -> i32 { v.clamp(1_000, 20_000) as i32 };
        let t_resolve = clamp(remaining).min(12_000);
        let t_connect = clamp(remaining).min(12_000);
        let t_send = clamp(remaining);
        let t_recv = clamp(remaining);
        unsafe {
            let _ = WinHttpSetTimeouts(session.0, t_resolve, t_connect, t_send, t_recv);
        }
        let default_port = if parsed.https {
            INTERNET_DEFAULT_HTTPS_PORT
        } else {
            INTERNET_DEFAULT_HTTP_PORT
        };
        let port = if parsed.port == 0 {
            default_port
        } else {
            parsed.port
        };
        let connect = WinHandle::new(
            unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0) },
            "WinHttpConnect",
        )
        .map_err(FetchError::Message)?;
        let flags = if parsed.https {
            WINHTTP_FLAG_SECURE
        } else {
            windows::Win32::Networking::WinHttp::WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = WinHandle::new(
            unsafe {
                WinHttpOpenRequest(
                    connect.0,
                    w!("GET"),
                    PCWSTR(path_w.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    flags,
                )
            },
            "WinHttpOpenRequest",
        )
        .map_err(FetchError::Message)?;
        unsafe {
            WinHttpSendRequest(request.0, None, None, 0, 0, 0)
                .map_err(|e| FetchError::Message(format!("Ошибка отправки запроса: {e}")))?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut())
                .map_err(|e| FetchError::Message(format!("Сервер не ответил: {e}")))?;
        }
        let status = query_u32(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        )
        .unwrap_or(0);
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if redirects_left == 0 {
                return Err(FetchError::Message("Слишком много перенаправлений".into()));
            }
            let location = query_string(request.0, WINHTTP_QUERY_LOCATION)
                .ok_or_else(|| FetchError::Message("Перенаправление без Location".into()))?;
            drop(request);
            drop(connect);
            drop(session);
            let next = resolve_url(url, &location);
            return http_get_inner(&next, max_bytes, opts, progress, cancel, redirects_left - 1);
        }
        if status != 200 {
            return Err(FetchError::Message(format!(
                "Сервер вернул HTTP {status} для {url}"
            )));
        }
        let total = query_u64(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
        )
        .or_else(|| {
            query_u32(
                request.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            )
            .map(|v| v as u64)
        });
        if let Some(t) = total {
            if t > max_bytes as u64 {
                return Err(FetchError::Message(format!(
                    "Ответ слишком большой ({t} байт; лимит {max_bytes})"
                )));
            }
        }
        // Never pre-allocate the full advertised size: a malicious server could
        // claim 256 MB. Start small and grow as data actually arrives.
        let mut out: Vec<u8> = Vec::with_capacity(
            total
                .unwrap_or(64 * 1024)
                .min(max_bytes as u64)
                .min(256 * 1024) as usize,
        );
        let mut buf = vec![0u8; 64 * 1024];
        progress(0, total);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(FetchError::Cancelled);
            }
            let _ = remaining_ms()?;
            let mut read = 0u32;
            unsafe {
                if let Err(e) = WinHttpReadData(
                    request.0,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                ) {
                    return Err(FetchError::Message(format!("Ошибка чтения данных: {e}")));
                }
            }
            if read == 0 {
                break;
            }
            if out.len().saturating_add(read as usize) > max_bytes {
                return Err(FetchError::Message(format!(
                    "Ответ превысил лимит {max_bytes} байт"
                )));
            }
            out.extend_from_slice(&buf[..read as usize]);
            progress(out.len() as u64, total);
        }
        Ok(out)
    }
    #[cfg(not(windows))]
    {
        let _ = (url, max_bytes, progress, cancel, redirects_left, opts);
        Err(FetchError::Message(
            "WinHTTP доступен только в Windows".into(),
        ))
    }
}

#[cfg(windows)]
fn query_u32(request: *mut c_void, info: u32) -> Option<u32> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::WinHttpQueryHeaders;
    unsafe {
        let mut value = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let ok = WinHttpQueryHeaders(
            request,
            info,
            PCWSTR::null(),
            Some(&mut value as *mut _ as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        );
        if ok.is_ok() {
            Some(value)
        } else {
            None
        }
    }
}

#[cfg(windows)]
fn query_u64(request: *mut c_void, info: u32) -> Option<u64> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::WinHttpQueryHeaders;
    unsafe {
        let mut value = 0u64;
        let mut len = std::mem::size_of::<u64>() as u32;
        let ok = WinHttpQueryHeaders(
            request,
            info,
            PCWSTR::null(),
            Some(&mut value as *mut _ as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        );
        if ok.is_ok() {
            Some(value)
        } else {
            None
        }
    }
}

#[cfg(windows)]
fn query_string(request: *mut c_void, info: u32) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::WinHttpQueryHeaders;
    unsafe {
        let mut buf = [0u16; 4096];
        let mut len = (buf.len() * 2) as u32;
        let ok = WinHttpQueryHeaders(
            request,
            info,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        );
        if ok.is_ok() {
            let units = (len as usize / 2).min(buf.len());
            let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
            Some(String::from_utf16_lossy(&buf[..end]))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parsing_and_resolution() {
        let p = parse_url("https://example.com/a/b.json?x=1").unwrap();
        assert!(p.https);
        assert_eq!(p.host, "example.com");
        assert_eq!(p.port, 443);
        assert_eq!(p.path, "/a/b.json?x=1");
        let p2 = parse_url("http://127.0.0.1:8080/pkg.lpk").unwrap();
        assert!(!p2.https);
        assert_eq!(p2.host, "127.0.0.1");
        assert_eq!(p2.port, 8080);
        assert!(parse_url("ftp://x/y").is_err());
        // HTTPS-only policy for real hosts; loopback HTTP stays usable for tests.
        assert!(is_secure_url("https://example.com/latest.json"));
        assert!(is_secure_url("http://127.0.0.1:8080/latest.json"));
        assert!(is_secure_url("http://localhost:8080/latest.json"));
        assert!(is_secure_url("http://[::1]:8080/latest.json"));
        assert!(!is_secure_url("http://example.com/latest.json"));
        assert!(!is_secure_url("http://192.168.1.10/latest.json"));
        assert!(!is_secure_url("not a url"));
        // Spoiled loopback look-alikes must NOT be treated as loopback.
        assert!(!is_loopback_host("127.attacker.example"));
        assert!(!is_loopback_host("127.0.0.1.evil.com"));
        assert!(!is_loopback_host("foo.localhost"));
        assert!(!is_loopback_host("127.0.0.1 "));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.0.0.2"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("localhost"));
        assert!(parse_url("https://127.attacker.example/x").is_ok());
        assert!(!is_secure_url("http://127.attacker.example/latest.json"));
        assert_eq!(
            resolve_url("https://host/dir/latest.json", "pkg.lpk"),
            "https://host/dir/pkg.lpk"
        );
        assert_eq!(
            resolve_url("https://host/dir/latest.json", "/files/pkg.lpk"),
            "https://host/files/pkg.lpk"
        );
        assert_eq!(
            resolve_url("https://host/dir/latest.json", "http://other/x"),
            "http://other/x"
        );
    }
}
