//! Thin, well-contained Win32 helpers. Everything Windows-specific that is
//! not window message handling lives here so the rest of the code stays
//! portable and testable.

use crate::drawing::geometry::Rect;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use tracing::{debug, warn};

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, RECT,
    WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY_CURRENT_USER, KEY_WRITE,
    REG_SZ,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, CreateMutexW, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
    QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState, SetFocus};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Opt the process into Per-Monitor-V2 DPI awareness. Must be called before
/// any window is created. If Tauri already set it, the call harmlessly fails.
pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn hwnd_from_i64(value: i64) -> HWND {
    HWND(value as *mut c_void)
}

pub fn hwnd_to_i64(hwnd: HWND) -> i64 {
    hwnd.0 as isize as i64
}

// ---------------------------------------------------------------------------
// Launch at startup (HKCU Run key, no admin rights required)
// ---------------------------------------------------------------------------

pub const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
pub const RUN_VALUE_NAME: &str = "LumaOverlay";
const RUN_VALUE: PCWSTR = w!("LumaOverlay");
/// Argument appended to the HKCU Run command so the app starts hidden in the tray.
pub const AUTOSTART_ARG: &str = "--autostart";

/// Full command line that should be registered for autostart.
pub fn autostart_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(format!("\"{}\" {AUTOSTART_ARG}", exe.display()))
}

/// Raw value of the HKCU Run entry, if present.
pub fn autostart_entry() -> Option<String> {
    use windows::Win32::System::Registry::{RegGetValueW, REG_ROUTINE_FLAGS};
    unsafe {
        let mut buf = [0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            REG_ROUTINE_FLAGS(0x0000_0002), // RRF_RT_REG_SZ
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        );
        if status.0 != 0 {
            return None;
        }
        let len = (size as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// True when the Run entry exists and points at this executable with `--autostart`.
pub fn autostart_matches_current() -> bool {
    match (autostart_command(), autostart_entry()) {
        (Ok(expected), Some(actual)) => actual.trim().eq_ignore_ascii_case(expected.trim()),
        _ => false,
    }
}

/// Make the Run entry match the current executable. Returns `Ok(true)` when a
/// missing or stale entry was repaired, `Ok(false)` when it was already valid.
pub fn ensure_autostart_entry(enabled: bool) -> Result<bool, String> {
    if !enabled {
        return Ok(false);
    }
    if autostart_matches_current() {
        return Ok(false);
    }
    let broken = autostart_entry().is_some();
    set_launch_at_startup(true)?;
    Ok(broken)
}

pub fn set_launch_at_startup(enabled: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        let status: WIN32_ERROR = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            None,
            PCWSTR::null(),
            windows::Win32::System::Registry::REG_OPEN_CREATE_OPTIONS(0),
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if status.0 != 0 {
            return Err(format!(
                "Could not open the startup registry key (error {})",
                status.0
            ));
        }
        let result = if enabled {
            autostart_command().and_then(|value| {
                let mut bytes: Vec<u8> = Vec::with_capacity((value.len() + 1) * 2);
                for unit in value.encode_utf16().chain(std::iter::once(0)) {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                let s: WIN32_ERROR = RegSetValueExW(hkey, RUN_VALUE, None, REG_SZ, Some(&bytes));
                if s.0 != 0 {
                    Err(format!("Could not write the startup entry (error {})", s.0))
                } else {
                    Ok(())
                }
            })
        } else {
            let s: WIN32_ERROR = RegDeleteValueW(hkey, RUN_VALUE);
            // 2 = ERROR_FILE_NOT_FOUND, which means it's already disabled.
            if s.0 == 0 || s.0 == 2 {
                Ok(())
            } else {
                Err(format!(
                    "Could not remove the startup entry (error {})",
                    s.0
                ))
            }
        };
        let _ = RegCloseKey(hkey);
        result
    }
}

// ---------------------------------------------------------------------------
// Clipboard (plain text) and WebView2 runtime detection
// ---------------------------------------------------------------------------

#[link(name = "kernel32")]
extern "system" {
    fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
}

/// Open the clipboard, retrying briefly while another process holds it.
fn open_clipboard_with_retry() -> Result<(), String> {
    use windows::Win32::System::DataExchange::OpenClipboard;
    let mut last = String::new();
    for attempt in 0..5 {
        match unsafe { OpenClipboard(None) } {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = format!("Could not open the clipboard: {e}");
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(10 + 10 * attempt as u64));
                }
            }
        }
    }
    Err(last)
}

/// Allocate a moveable global block and copy `data` into it. Ownership passes
/// to the caller (the clipboard, once `SetClipboardData` succeeds).
unsafe fn clipboard_block(data: &[u8]) -> Result<HANDLE, String> {
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let hglobal =
        GlobalAlloc(GMEM_MOVEABLE, data.len()).map_err(|e| format!("GlobalAlloc failed: {e}"))?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        let _ = GlobalFree(hglobal.0);
        return Err("GlobalLock failed".into());
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
    let _ = GlobalUnlock(hglobal);
    Ok(HANDLE(hglobal.0))
}

/// Put plain Unicode text on the clipboard (CF_UNICODETEXT). The global block
/// is prepared before the clipboard is emptied, so an allocation failure never
/// destroys the previous clipboard contents.
pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, SetClipboardData};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    let raw: &[u8] = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, bytes) };
    let hglobal = unsafe { clipboard_block(raw)? };
    if let Err(e) = open_clipboard_with_retry() {
        let _ = unsafe { GlobalFree(hglobal.0) };
        return Err(e);
    }
    let result = (|| -> Result<(), String> {
        unsafe { EmptyClipboard() }.map_err(|e| format!("Could not clear the clipboard: {e}"))?;
        // The clipboard takes ownership of the memory on success.
        match unsafe { SetClipboardData(CF_UNICODETEXT.0 as u32, Some(hglobal)) } {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = unsafe { GlobalFree(hglobal.0) };
                Err(format!("SetClipboardData failed: {e}"))
            }
        }
    })();
    let _ = unsafe { CloseClipboard() };
    result
}

/// Read plain Unicode text (CF_UNICODETEXT) from the clipboard, if present.
/// Used by the overlay's hidden text-input window for Ctrl+V / WM_PASTE.
pub fn get_clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    open_clipboard_with_retry().ok()?;
    let result = (|| -> Option<String> {
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }.ok()?;
        if handle.0.is_null() {
            return None;
        }
        let hglobal = HGLOBAL(handle.0);
        let size = unsafe { GlobalSize(hglobal) };
        if size == 0 {
            return None;
        }
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return None;
        }
        let units = size / std::mem::size_of::<u16>();
        let slice = unsafe { std::slice::from_raw_parts(ptr as *const u16, units) };
        let end = slice.iter().position(|&u| u == 0).unwrap_or(slice.len());
        let text = String::from_utf16_lossy(&slice[..end]);
        let _ = unsafe { GlobalUnlock(hglobal) };
        Some(text)
    })();
    let _ = unsafe { CloseClipboard() };
    result
}

/// Straight RGBA bitmap read from the Windows clipboard.
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Read an image from the clipboard: prefers the registered `PNG` format (used
/// by browsers and Luma itself), then falls back to `CF_DIBV5` / `CF_DIB`
/// (24- and 32-bit uncompressed and bitfield bitmaps).
pub fn get_clipboard_image() -> Option<ClipboardImage> {
    use windows::core::w;
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5};
    open_clipboard_with_retry().ok()?;
    let result = (|| -> Option<ClipboardImage> {
        let read_block = |fmt: u32| -> Option<Vec<u8>> {
            let handle = unsafe { GetClipboardData(fmt) }.ok()?;
            if handle.0.is_null() {
                return None;
            }
            let hglobal = HGLOBAL(handle.0);
            let size = unsafe { GlobalSize(hglobal) };
            if size == 0 || size > 96 * 1024 * 1024 {
                return None;
            }
            let ptr = unsafe { GlobalLock(hglobal) };
            if ptr.is_null() {
                return None;
            }
            let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, size) }.to_vec();
            let _ = unsafe { GlobalUnlock(hglobal) };
            Some(bytes)
        };
        // 1. PNG payload (exact bytes, alpha preserved).
        let png_fmt = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        if png_fmt != 0 {
            if let Some(bytes) = read_block(png_fmt) {
                if let Ok((width, height, rgba)) = crate::drawing::images::decode_bytes_rgba(&bytes)
                {
                    return Some(ClipboardImage {
                        width,
                        height,
                        rgba,
                    });
                }
            }
        }
        // 2. DIBV5, then DIB.
        for fmt in [CF_DIBV5.0 as u32, CF_DIB.0 as u32] {
            if let Some(bytes) = read_block(fmt) {
                if let Some(img) = parse_dib_to_rgba(&bytes) {
                    return Some(img);
                }
            }
        }
        None
    })();
    let _ = unsafe { CloseClipboard() };
    result
}

/// Parse a packed DIB (`BITMAPINFOHEADER`-family) into straight RGBA.
fn parse_dib_to_rgba(bytes: &[u8]) -> Option<ClipboardImage> {
    if bytes.len() < 40 {
        return None;
    }
    let rd_u32 =
        |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    let rd_i32 =
        |o: usize| i32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    let header_size = rd_u32(0) as usize;
    if header_size < 40 || header_size > bytes.len() {
        return None;
    }
    let w = rd_i32(4);
    let h = rd_i32(8);
    let planes = u16::from_le_bytes([bytes[12], bytes[13]]);
    let bpp = u16::from_le_bytes([bytes[14], bytes[15]]);
    let compression = rd_u32(16);
    if planes != 1 || w <= 0 || h == 0 || w > 16_384 || h.unsigned_abs() > 16_384 {
        return None;
    }
    let width = w as u32;
    let height = h.unsigned_abs();
    let top_down = h < 0;
    // Channel masks for BI_BITFIELDS (3) / BI_ALPHABITFIELDS (6), else defaults.
    let (mut rm, mut gm, mut bm, mut am) = (0u32, 0u32, 0u32, 0u32);
    let mut pixel_offset = header_size;
    match (bpp, compression) {
        (24, 0) => {}
        (32, 0) => {
            // BI_RGB 32-bit: bytes are B,G,R,X. Many apps treat the 4th byte as
            // alpha only if any pixel actually sets it.
            bm = 0x0000_00FF;
            gm = 0x0000_FF00;
            rm = 0x00FF_0000;
        }
        (32, 3) | (32, 6) => {
            if header_size >= 56 {
                rm = rd_u32(40);
                gm = rd_u32(44);
                bm = rd_u32(48);
                am = rd_u32(52);
                if compression == 6 && am == 0 {
                    am = rd_u32(52);
                }
            } else {
                // Masks follow a 40-byte BITMAPINFOHEADER.
                let mask_bytes = if compression == 6 { 16 } else { 12 };
                if bytes.len() < header_size + mask_bytes {
                    return None;
                }
                rm = rd_u32(header_size);
                gm = rd_u32(header_size + 4);
                bm = rd_u32(header_size + 8);
                am = if compression == 6 {
                    rd_u32(header_size + 12)
                } else {
                    0
                };
                pixel_offset = header_size + mask_bytes;
            }
        }
        _ => return None,
    }
    let bytes_per_px = (bpp / 8) as usize;
    let stride = (width as usize * bytes_per_px + 3) & !3;
    if pixel_offset + stride * height as usize > bytes.len() {
        return None;
    }
    let extract = |px: u32, mask: u32| -> u8 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let bits = (mask >> shift).count_ones();
        let raw = (px & mask) >> shift;
        let max = if bits >= 32 {
            u32::MAX
        } else {
            (1u32 << bits) - 1
        };
        ((raw as u64 * 255 + (max as u64) / 2) / max as u64) as u8
    };
    // For BI_RGB 32-bit decide once whether the X byte carries alpha.
    let mut rgb32_alpha = false;
    if bpp == 32 && compression == 0 && am == 0 {
        'scan: for y in 0..height as usize {
            let row = &bytes[pixel_offset + y * stride..pixel_offset + (y + 1) * stride];
            for x in 0..width as usize {
                if row[x * 4 + 3] != 0 {
                    rgb32_alpha = true;
                    break 'scan;
                }
            }
        }
    }
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height as usize {
        let src_row = if top_down { y } else { height as usize - 1 - y };
        let row = &bytes[pixel_offset + src_row * stride..pixel_offset + (src_row + 1) * stride];
        let dst = &mut rgba[y * width as usize * 4..(y + 1) * width as usize * 4];
        for x in 0..width as usize {
            let d = x * 4;
            match bpp {
                24 => {
                    dst[d] = row[x * 3 + 2];
                    dst[d + 1] = row[x * 3 + 1];
                    dst[d + 2] = row[x * 3];
                    dst[d + 3] = 255;
                }
                _ => {
                    let px = u32::from_le_bytes([
                        row[x * 4],
                        row[x * 4 + 1],
                        row[x * 4 + 2],
                        row[x * 4 + 3],
                    ]);
                    dst[d] = extract(px, rm);
                    dst[d + 1] = extract(px, gm);
                    dst[d + 2] = extract(px, bm);
                    dst[d + 3] = if am != 0 {
                        extract(px, am)
                    } else if rgb32_alpha {
                        row[x * 4 + 3]
                    } else {
                        255
                    };
                }
            }
        }
    }
    Some(ClipboardImage {
        width,
        height,
        rgba,
    })
}

/// Put an RGBA image on the clipboard as `CF_DIBV5` (32-bit BGRA with alpha,
/// bottom-up) and, additionally, as a registered `PNG` format so applications
/// that prefer PNG (browsers, chat apps) receive the exact encoded bytes.
///
/// Every global block is allocated before the clipboard is emptied. The PNG
/// payload is optional: if it cannot be allocated or set, the DIB is still
/// delivered and the call succeeds.
pub fn set_clipboard_image(width: u32, height: u32, rgba: &[u8], png: &[u8]) -> Result<(), String> {
    use windows::core::w;
    use windows::Win32::Graphics::Gdi::{BITMAPV5HEADER, BI_BITFIELDS};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    const CF_DIBV5: u32 = 17;
    const LCS_SRGB: u32 = 0x7352_4742; // 'sRGB'
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "Image is too large".to_string())?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err(format!(
            "Invalid image buffer: {width}x{height}, {} bytes (expected {expected})",
            rgba.len()
        ));
    }
    let header_size = std::mem::size_of::<BITMAPV5HEADER>();
    let mut dib = vec![0u8; header_size + rgba.len()];
    let header = BITMAPV5HEADER {
        bV5Size: header_size as u32,
        bV5Width: width as i32,
        bV5Height: height as i32,
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: rgba.len() as u32,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: LCS_SRGB,
        ..Default::default()
    };
    unsafe {
        std::ptr::write(dib.as_mut_ptr() as *mut BITMAPV5HEADER, header);
    }
    // DIB rows are stored bottom-up and in BGRA order.
    let stride = width as usize * 4;
    for y in 0..height as usize {
        let src = &rgba[y * stride..(y + 1) * stride];
        let dst_row = height as usize - 1 - y;
        let dst = &mut dib[header_size + dst_row * stride..header_size + (dst_row + 1) * stride];
        for x in 0..width as usize {
            dst[x * 4] = src[x * 4 + 2];
            dst[x * 4 + 1] = src[x * 4 + 1];
            dst[x * 4 + 2] = src[x * 4];
            dst[x * 4 + 3] = src[x * 4 + 3];
        }
    }
    // Prepare all clipboard memory before touching the clipboard.
    let dib_handle = unsafe { clipboard_block(&dib)? };
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let png_handle = if png_format != 0 && !png.is_empty() {
        match unsafe { clipboard_block(png) } {
            Ok(handle) => Some(handle),
            Err(e) => {
                warn!(error = %e, "Could not allocate the PNG clipboard block; copying the bitmap only");
                None
            }
        }
    } else {
        None
    };
    let free_blocks = |png: Option<HANDLE>| unsafe {
        let _ = GlobalFree(dib_handle.0);
        if let Some(p) = png {
            let _ = GlobalFree(p.0);
        }
    };
    if let Err(e) = open_clipboard_with_retry() {
        free_blocks(png_handle);
        return Err(e);
    }
    let result = (|| -> Result<(), String> {
        unsafe { EmptyClipboard() }.map_err(|e| format!("Could not clear the clipboard: {e}"))?;
        if let Err(e) = unsafe { SetClipboardData(CF_DIBV5, Some(dib_handle)) } {
            free_blocks(png_handle);
            return Err(format!("SetClipboardData(CF_DIBV5) failed: {e}"));
        }
        // DIB is on the clipboard now. PNG is a best-effort addition.
        if let Some(handle) = png_handle {
            if let Err(e) = unsafe { SetClipboardData(png_format, Some(handle)) } {
                let _ = unsafe { GlobalFree(handle.0) };
                warn!(error = %e, "SetClipboardData(PNG) failed; the bitmap is still on the clipboard");
            }
        }
        Ok(())
    })();
    let _ = unsafe { CloseClipboard() };
    result
}

/// Version string of the installed WebView2 Evergreen runtime, if found.
pub fn webview2_version() -> Option<String> {
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS,
    };
    let locations: [(HKEY, PCWSTR); 3] = [
        (HKEY_LOCAL_MACHINE, w!("SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}")),
        (HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}")),
        (HKEY_CURRENT_USER, w!("Software\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}")),
    ];
    unsafe {
        for (root, subkey) in locations {
            let mut buf = [0u16; 128];
            let mut size = (buf.len() * 2) as u32;
            let status = RegGetValueW(
                root,
                subkey,
                w!("pv"),
                REG_ROUTINE_FLAGS(0x0000_0002),
                None,
                Some(buf.as_mut_ptr() as *mut c_void),
                Some(&mut size),
            );
            if status.0 == 0 {
                let len = (size as usize / 2).saturating_sub(1).min(buf.len());
                let v = String::from_utf16_lossy(&buf[..len]);
                let v = v.trim().to_string();
                if !v.is_empty() && v != "0.0.0.0" {
                    return Some(v);
                }
            }
        }
    }
    // Fallback: check for the runtime folder next to Program Files.
    for env in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(base) = std::env::var(env) {
            let dir = Path::new(&base)
                .join("Microsoft")
                .join("EdgeWebView")
                .join("Application");
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for e in entries.flatten() {
                    if e.path().join("msedgewebview2.exe").exists() {
                        return Some(format!("{} (folder)", e.file_name().to_string_lossy()));
                    }
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Explorer integration
// ---------------------------------------------------------------------------

/// `%SystemRoot%` queried from Windows itself (never the current directory).
fn windows_directory() -> PathBuf {
    let mut buf = [0u16; 260];
    let len =
        unsafe { windows::Win32::System::SystemInformation::GetWindowsDirectoryW(Some(&mut buf)) }
            as usize;
    if len > 0 && len < buf.len() {
        PathBuf::from(String::from_utf16_lossy(&buf[..len]))
    } else {
        std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
    }
}

/// Absolute path to the in-box Explorer executable. Using the full path
/// prevents a planted `explorer.exe` in the working directory or PATH from
/// being launched instead.
fn explorer_executable() -> PathBuf {
    windows_directory().join("explorer.exe")
}

/// Validate a path before handing it to Explorer. Refuses relative paths,
/// UNC shares, device namespaces, quotes, control characters and reserved
/// device components. Returns the canonical local path on success.
pub fn explorer_safe_path(path: &Path) -> Option<PathBuf> {
    let raw = path.to_str()?;
    if raw.is_empty() || raw.chars().any(|c| c.is_control() || c == '"') {
        return None;
    }
    if !path.is_absolute() {
        return None;
    }
    let text = raw.replace('/', "\\");
    if text.starts_with("\\\\") || text.starts_with("\\/") {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return None;
    }
    if text[2..].split('\\').any(|c| c == "..") {
        return None;
    }
    if text[2..]
        .split('\\')
        .any(|c| !c.is_empty() && crate::config::settings::is_reserved_device_name(c))
    {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    let text = canonical.to_string_lossy();
    // canonicalize() returns a verbatim path (\\?\C:\...): strip that prefix
    // for Explorer, and re-check that nothing UNC/device-like remains.
    let stripped = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if stripped.starts_with("\\\\") || stripped.chars().any(|c| c.is_control() || c == '"') {
        return None;
    }
    let bytes = stripped.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return None;
    }
    Some(PathBuf::from(stripped.to_string()))
}

pub fn open_folder(path: &Path) {
    let Some(safe) = explorer_safe_path(path) else {
        warn!(path = %path.display(), "Refusing to open an unsafe folder path in Explorer");
        return;
    };
    match Command::new(explorer_executable()).arg(&safe).spawn() {
        Ok(_) => {}
        Err(e) => warn!(error = %e, path = %safe.display(), "Could not open folder"),
    }
}

pub fn reveal_in_explorer(path: &Path) {
    use std::os::windows::process::CommandExt;
    let Some(safe) = explorer_safe_path(path) else {
        warn!(path = %path.display(), "Refusing to reveal an unsafe path in Explorer");
        return;
    };
    if safe.is_dir() {
        open_folder(&safe);
        return;
    }
    let mut cmd = Command::new(explorer_executable());
    // raw_arg keeps the /select,"path" syntax intact even when the path has spaces.
    // `safe` contains no quotes or control characters (checked above).
    cmd.raw_arg(format!("/select,\"{}\"", safe.display()));
    if let Err(e) = cmd.spawn() {
        warn!(error = %e, "Could not reveal file in Explorer");
        if let Some(parent) = safe.parent() {
            open_folder(parent);
        }
    }
}

#[cfg(test)]
mod explorer_tests {
    use super::*;

    #[test]
    fn explorer_and_system_paths_are_absolute_and_trusted() {
        let explorer = explorer_executable();
        assert!(explorer.is_absolute(), "{}", explorer.display());
        assert_eq!(
            explorer.file_name().and_then(|n| n.to_str()),
            Some("explorer.exe")
        );
        assert!(
            explorer.exists(),
            "in-box Explorer must exist at {}",
            explorer.display()
        );
        // Never relative: a relative path would be resolved against cwd/PATH.
        assert_ne!(explorer, PathBuf::from("explorer.exe"));
    }
}

// ---------------------------------------------------------------------------
// Native folder picker (IFileOpenDialog, no extra crates)
// ---------------------------------------------------------------------------

pub fn pick_folder(owner: Option<isize>) -> Option<PathBuf> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let com_initialized = hr.is_ok();
        let result = (|| -> windows::core::Result<PathBuf> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
            let options = dialog.GetOptions()?;
            dialog
                .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            let owner_hwnd = owner.filter(|h| *h != 0).map(|h| hwnd_from_i64(h as i64));
            dialog.Show(owner_hwnd)?;
            let item = dialog.GetResult()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = name.to_string().unwrap_or_default();
            CoTaskMemFree(Some(name.0 as *const c_void));
            Ok(PathBuf::from(text))
        })();
        if com_initialized {
            CoUninitialize();
        }
        match result {
            Ok(path) if !path.as_os_str().is_empty() => Some(path),
            Ok(_) => None,
            Err(_) => None, // cancelled or unavailable
        }
    }
}

/// Show the system Open dialog and return the file the user picked. Used for
/// importing a settings profile; the caller validates the chosen file.
pub fn pick_file(owner: Option<isize>) -> Option<PathBuf> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let com_initialized = hr.is_ok();
        let result = (|| -> windows::core::Result<PathBuf> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
            let options = dialog.GetOptions()?;
            dialog.SetOptions(
                options | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST,
            )?;
            let owner_hwnd = owner.filter(|h| *h != 0).map(|h| hwnd_from_i64(h as i64));
            dialog.Show(owner_hwnd)?;
            let item = dialog.GetResult()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = name.to_string().unwrap_or_default();
            CoTaskMemFree(Some(name.0 as *const c_void));
            Ok(PathBuf::from(text))
        })();
        if com_initialized {
            CoUninitialize();
        }
        match result {
            Ok(path) if !path.as_os_str().is_empty() => Some(path),
            Ok(_) => None,
            Err(_) => None, // cancelled or unavailable
        }
    }
}

// ---------------------------------------------------------------------------
// Process / window inspection
// ---------------------------------------------------------------------------

pub fn process_name_for_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or(full)
    }
}

pub fn process_name_for_window(hwnd: HWND) -> String {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        process_name_for_pid(pid)
    }
}

/// Visible, titled, non-cloaked top-level windows of other processes.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WindowListEntry {
    pub hwnd: i64,
    pub title: String,
    pub process: String,
    pub class_name: String,
    pub width: i32,
    pub height: i32,
}

struct EnumCtx {
    entries: Vec<WindowListEntry>,
    exclude_pid: u32,
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return windows::core::BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.exclude_pid {
            return windows::core::BOOL(1);
        }
        let mut title_buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut title_buf);
        if len <= 0 {
            return windows::core::BOOL(1);
        }
        let title = String::from_utf16_lossy(&title_buf[..len as usize]);
        if title.trim().is_empty() {
            return windows::core::BOOL(1);
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return windows::core::BOOL(1);
        }
        let mut class_buf = [0u16; 256];
        let clen = GetClassNameW(hwnd, &mut class_buf);
        let class_name = String::from_utf16_lossy(&class_buf[..clen.max(0) as usize]);
        if class_name == "Progman" || class_name == "WorkerW" || class_name == "Shell_TrayWnd" {
            return windows::core::BOOL(1);
        }
        let Some(rect) = window_frame_rect(hwnd) else {
            return windows::core::BOOL(1);
        };
        if rect.w < 80.0 || rect.h < 60.0 {
            return windows::core::BOOL(1);
        }
        ctx.entries.push(WindowListEntry {
            hwnd: hwnd_to_i64(hwnd),
            title,
            process: process_name_for_pid(pid),
            class_name,
            width: rect.w as i32,
            height: rect.h as i32,
        });
    }
    windows::core::BOOL(1)
}

pub fn list_windows(exclude_pid: u32) -> Vec<WindowListEntry> {
    let mut ctx = EnumCtx {
        entries: Vec::new(),
        exclude_pid,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_window_proc),
            LPARAM(&mut ctx as *mut EnumCtx as isize),
        );
    }
    ctx.entries.sort_by(|a, b| {
        a.process
            .to_lowercase()
            .cmp(&b.process.to_lowercase())
            .then(a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    ctx.entries
}

/// Visible frame rectangle of a window in physical screen pixels.
pub fn window_frame_rect(hwnd: HWND) -> Option<Rect> {
    unsafe {
        let mut rect = RECT::default();
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok();
        if (!dwm_ok || rect.right <= rect.left || rect.bottom <= rect.top)
            && GetWindowRect(hwnd, &mut rect).is_err()
        {
            return None;
        }
        let w = (rect.right - rect.left) as f32;
        let h = (rect.bottom - rect.top) as f32;
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        Some(Rect::from_xywh(rect.left as f32, rect.top as f32, w, h))
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct TargetWindowState {
    pub valid: bool,
    pub visible: bool,
    pub rect: Option<Rect>,
}

/// Inspect the "Above app" target window: alive? visible? where?
pub fn query_target_window(hwnd_value: i64) -> TargetWindowState {
    if hwnd_value == 0 {
        return TargetWindowState::default();
    }
    let hwnd = hwnd_from_i64(hwnd_value);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return TargetWindowState::default();
        }
        let mut cloaked = 0u32;
        let cloaked_flag = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0;
        let visible = IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && !cloaked_flag;
        let rect = if visible {
            window_frame_rect(hwnd)
        } else {
            None
        };
        TargetWindowState {
            valid: true,
            visible: visible && rect.is_some(),
            rect,
        }
    }
}

/// Visible window title (empty when unavailable).
pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// True when a persisted target window still belongs to the same visible
/// window (matching process name and title) in the current session.
/// Cheap identity check used while tracking an already-selected target window:
/// the process that owns the HWND must still be the one the user picked.
/// (Unlike title matching this tolerates ordinary title changes such as a
/// document gaining an asterisk while it is being annotated.)
pub fn target_process_matches(hwnd_value: i64, expected_process: &str) -> bool {
    if expected_process.trim().is_empty() {
        return true;
    }
    if hwnd_value == 0 || !query_target_window(hwnd_value).valid {
        return false;
    }
    let hwnd = hwnd_from_i64(hwnd_value);
    process_name_for_window(hwnd).eq_ignore_ascii_case(expected_process.trim())
}

pub fn persisted_target_matches(hwnd_value: i64, process: &str, title: &str) -> bool {
    if hwnd_value <= 0 || process.trim().is_empty() {
        return false;
    }
    let hwnd = hwnd_from_i64(hwnd_value);
    let state = query_target_window(hwnd_value);
    if !state.valid || !state.visible {
        return false;
    }
    let live_process = process_name_for_window(hwnd);
    if !live_process.eq_ignore_ascii_case(process.trim()) {
        return false;
    }
    let live_title = window_title(hwnd);
    live_title.trim() == title.trim()
}

/// Bring `hwnd` to the foreground even though our process is a background
/// overlay. Uses the AttachThreadInput technique so text input reaches the
/// hidden input window and typing over other apps works.
pub fn force_foreground(hwnd: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg == hwnd {
            return true;
        }
        let our_tid = GetCurrentThreadId();
        let fg_tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let mut attached = false;
        if fg_tid != 0 && fg_tid != our_tid {
            attached = AttachThreadInput(fg_tid, our_tid, true).as_bool();
        }
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(fg_tid, our_tid, false);
        }
        let ok = GetForegroundWindow() == hwnd;
        if !ok {
            debug!("force_foreground did not take effect");
        }
        ok
    }
}

/// Read modifier key state globally (used to build mouse/key modifier flags
/// when messages don't carry them reliably).
pub fn modifier_keys_down() -> (bool, bool, bool) {
    unsafe {
        let down = |vk: i32| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
        (down(0x11), down(0x10), down(0x12))
    }
}

/// Read the Windows "app mode" preference (HKCU …\Themes\Personalize).
pub fn system_uses_dark_theme() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, REG_ROUTINE_FLAGS};
    unsafe {
        let mut value: u32 = 1;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            REG_ROUTINE_FLAGS(0x0000_0010), // RRF_RT_REG_DWORD
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        );
        status.0 == 0 && value == 0
    }
}

/// Friendly Windows version string from the registry (ProductName + build).
pub fn windows_version_string() -> String {
    use windows::Win32::System::Registry::{RegGetValueW, REG_ROUTINE_FLAGS};
    unsafe {
        let read_sz = |name: windows::core::PCWSTR| -> Option<String> {
            let mut buf = [0u16; 256];
            let mut size = (buf.len() * 2) as u32;
            let status = RegGetValueW(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
                name,
                REG_ROUTINE_FLAGS(0x0000_0002), // RRF_RT_REG_SZ
                None,
                Some(buf.as_mut_ptr() as *mut c_void),
                Some(&mut size),
            );
            if status.0 != 0 {
                return None;
            }
            let len = (size as usize / 2).saturating_sub(1).min(buf.len());
            Some(String::from_utf16_lossy(&buf[..len]))
        };
        let mut product = read_sz(w!("ProductName")).unwrap_or_else(|| "Windows".into());
        let build = read_sz(w!("CurrentBuild")).unwrap_or_default();
        let display = read_sz(w!("DisplayVersion")).unwrap_or_default();
        // The registry still reports "Windows 10" on Windows 11; correct it by build number.
        if let Ok(build_num) = build.trim().parse::<u32>() {
            if build_num >= 22000 {
                product = product.replace("Windows 10", "Windows 11");
            }
        }
        if build.is_empty() {
            product
        } else if display.is_empty() {
            format!("{product} (build {build})")
        } else {
            format!("{product} {display} (build {build})")
        }
    }
}

/// High bit of the toggled state (Caps Lock LED).
pub fn caps_lock_on() -> bool {
    unsafe { (GetKeyState(0x14) & 1) != 0 }
}

// ---------------------------------------------------------------------------
// Single instance + bringing an existing window forward
// ---------------------------------------------------------------------------

/// Held for the lifetime of the primary instance. Dropping it releases the lock.
pub struct SingleInstanceLock {
    handle: HANDLE,
}

impl SingleInstanceLock {
    /// Acquire the per-session named mutex. Returns `None` when another Luma
    /// instance already owns it.
    pub fn acquire() -> Option<Self> {
        let name = wide_string("Local\\LumaOverlay.SingleInstance.v1");
        unsafe {
            match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
                Ok(handle) => {
                    if GetLastError() == ERROR_ALREADY_EXISTS {
                        let _ = CloseHandle(handle);
                        None
                    } else {
                        Some(Self { handle })
                    }
                }
                Err(e) => {
                    // Fail open: a broken mutex must not prevent the app from
                    // starting at all.
                    warn!(error = %e, "Could not create the single-instance mutex");
                    Some(Self {
                        handle: HANDLE(std::ptr::null_mut()),
                    })
                }
            }
        }
    }
}

impl Drop for SingleInstanceLock {
    fn drop(&mut self) {
        if !self.handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

fn wide_string(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct FocusCtx {
    exe: String,
    own_pid: u32,
}

unsafe extern "system" fn focus_enum_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut FocusCtx) };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return windows::core::BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.own_pid {
            return windows::core::BOOL(1);
        }
        if process_name_for_pid(pid).eq_ignore_ascii_case(&ctx.exe) {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
            return windows::core::BOOL(0);
        }
    }
    windows::core::BOOL(1)
}

/// Best-effort: bring a visible window of another running copy of this
/// executable to the foreground when a second instance is launched.
pub fn focus_existing_instance_window() {
    let exe = match std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
    {
        Some(name) => name,
        None => return,
    };
    let mut ctx = FocusCtx {
        exe,
        own_pid: unsafe { GetCurrentProcessId() },
    };
    unsafe {
        let _ = EnumWindows(
            Some(focus_enum_proc),
            LPARAM(&mut ctx as *mut FocusCtx as isize),
        );
    }
}

// ---------------------------------------------------------------------------
// Windows session-end (logoff / shutdown) notifications
// ---------------------------------------------------------------------------

thread_local! {
    static SESSION_END_CALLBACK: std::cell::RefCell<Option<Box<dyn FnOnce() + Send>>> =
        const { std::cell::RefCell::new(None) };
}

/// Handle to the hidden top-level window that receives `WM_QUERYENDSESSION`
/// and `WM_ENDSESSION`. Dropping it (or calling `stop`) closes that window.
pub struct SessionEndWatcher {
    hwnd: isize,
}

impl SessionEndWatcher {
    /// Stop listening. Safe from any thread, including from inside the
    /// callback itself: it only posts a message and never joins the thread.
    pub fn stop(&self) {
        if self.hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.hwnd as *mut c_void)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

impl Drop for SessionEndWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe extern "system" fn session_end_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                let cb = SESSION_END_CALLBACK.with(|c| c.borrow_mut().take());
                if let Some(cb) = cb {
                    cb();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Spawn a hidden top-level window on its own thread that invokes
/// `on_session_end` when Windows ends the session (logoff/shutdown/restart),
/// giving the controller a chance to flush settings and mark the autosave
/// clean. Returns `None` if the notification window could not be created.
pub fn spawn_session_end_watcher(
    on_session_end: impl FnOnce() + Send + 'static,
) -> Option<SessionEndWatcher> {
    let (tx, rx) = std::sync::mpsc::channel::<Option<isize>>();
    let spawned = std::thread::Builder::new()
        .name("luma-session-end".into())
        .spawn(move || unsafe {
            let Ok(hmodule) = windows::Win32::System::LibraryLoader::GetModuleHandleW(None) else {
                let _ = tx.send(None);
                return;
            };
            let class_name = windows::core::w!("LumaSessionEndWatcher");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(session_end_wnd_proc),
                hInstance: hmodule.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                windows::core::w!("LumaSessionEndWatcher"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hmodule.into()),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    warn!(error = %e, "Could not create the session-end notification window");
                    let _ = tx.send(None);
                    return;
                }
            };
            SESSION_END_CALLBACK.with(|c| *c.borrow_mut() = Some(Box::new(on_session_end)));
            let _ = tx.send(Some(hwnd.0 as isize));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            SESSION_END_CALLBACK.with(|c| {
                let _ = c.borrow_mut().take();
            });
        });
    if spawned.is_err() {
        return None;
    }
    match rx.recv_timeout(std::time::Duration::from_millis(1500)) {
        Ok(Some(hwnd)) => Some(SessionEndWatcher { hwnd }),
        _ => None,
    }
}

/// Human-readable DPI awareness of the calling thread (for diagnostics/self-check).
pub fn dpi_awareness_name() -> &'static str {
    use windows::Win32::UI::HiDpi::{
        GetAwarenessFromDpiAwarenessContext, GetThreadDpiAwarenessContext,
        DPI_AWARENESS_PER_MONITOR_AWARE, DPI_AWARENESS_SYSTEM_AWARE, DPI_AWARENESS_UNAWARE,
    };
    unsafe {
        let awareness = GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext());
        if awareness == DPI_AWARENESS_PER_MONITOR_AWARE {
            "Per-Monitor V2"
        } else if awareness == DPI_AWARENESS_SYSTEM_AWARE {
            "System"
        } else if awareness == DPI_AWARENESS_UNAWARE {
            "Unaware"
        } else {
            "Unknown"
        }
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn explorer_paths_reject_unc_device_and_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("report.png");
        std::fs::write(&file, b"x").unwrap();
        let safe = explorer_safe_path(&file).expect("local temp file is safe");
        assert!(safe.is_absolute());
        assert!(!safe.to_string_lossy().starts_with(r"\\?\"));
        assert!(explorer_safe_path(dir.path()).is_some());

        assert!(explorer_safe_path(Path::new(r"\\server\share\file.png")).is_none());
        assert!(explorer_safe_path(Path::new(r"\\?\C:\Windows\System32")).is_none());
        assert!(explorer_safe_path(Path::new(r"\\.\PhysicalDrive0")).is_none());
        assert!(explorer_safe_path(Path::new("relative\\file.png")).is_none());
        assert!(explorer_safe_path(Path::new("C:\\bad\"quote.png")).is_none());
        assert!(explorer_safe_path(Path::new("C:\\bad\nline.png")).is_none());
        assert!(explorer_safe_path(Path::new("C:\\Windows\\..\\Windows")).is_none());
        // Non-existent paths are refused too (no existence oracle).
        assert!(explorer_safe_path(Path::new(r"C:\definitely-missing-luma\file.png")).is_none());
    }

    #[test]
    fn session_end_watcher_answers_query_and_runs_callback() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let called = Arc::new(AtomicBool::new(false));
        let flag = called.clone();
        let Some(watcher) = spawn_session_end_watcher(move || {
            flag.store(true, Ordering::SeqCst);
        }) else {
            eprintln!("session-end watcher unavailable in this session");
            return;
        };
        let hwnd = HWND(watcher.hwnd as *mut c_void);
        let query =
            unsafe { SendMessageW(hwnd, WM_QUERYENDSESSION, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert_eq!(query.0, 1, "WM_QUERYENDSESSION must be allowed to proceed");
        assert!(!called.load(Ordering::SeqCst));
        unsafe {
            SendMessageW(hwnd, WM_ENDSESSION, Some(WPARAM(1)), Some(LPARAM(0)));
        }
        assert!(
            called.load(Ordering::SeqCst),
            "callback must run on WM_ENDSESSION"
        );
        watcher.stop();
    }
}
