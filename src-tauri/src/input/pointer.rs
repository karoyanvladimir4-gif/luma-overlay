//! Pointer helpers: GDI screen access for the colour picker and screenshot
//! tool. Touchpad input uses the exact same pointer message pipeline as a
//! mouse (see `docs/ARCHITECTURE.md`), so no separate code path is needed.

use crate::drawing::engine::{ScreenAccess, ScreenCapture};
use crate::drawing::geometry::{Point, Rect};
use tracing::warn;

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::*;

/// Reads pixels underneath the overlay using GDI. Because the overlay windows
/// are layered windows, a plain `BitBlt` from the screen DC (without
/// `CAPTUREBLT`) returns what the user sees beneath Luma.
pub struct GdiScreen;

impl ScreenAccess for GdiScreen {
    fn pick_color(&self, screen_pt: Point) -> Option<[u8; 3]> {
        let x = screen_pt.x.round() as i32;
        let y = screen_pt.y.round() as i32;
        unsafe {
            let dc = GetDC(None);
            if dc.0.is_null() {
                return None;
            }
            let color = GetPixel(dc, x, y);
            ReleaseDC(None, dc);
            if color.0 == u32::MAX {
                return None; // CLR_INVALID
            }
            // COLORREF: 0x00BBGGRR
            Some([
                (color.0 & 0xFF) as u8,
                ((color.0 >> 8) & 0xFF) as u8,
                ((color.0 >> 16) & 0xFF) as u8,
            ])
        }
    }

    fn capture_region(&self, screen_rect: Rect) -> Option<ScreenCapture> {
        let x = screen_rect.x.round() as i32;
        let y = screen_rect.y.round() as i32;
        // Reject absurd rectangles before multiplying (w * h * 4 must fit).
        if !screen_rect.x.is_finite()
            || !screen_rect.y.is_finite()
            || !screen_rect.w.is_finite()
            || !screen_rect.h.is_finite()
        {
            return None;
        }
        let w = screen_rect.w.round().max(1.0) as i32;
        let h = screen_rect.h.round().max(1.0) as i32;
        if w <= 0 || h <= 0 || w > 16000 || h > 16000 {
            return None;
        }
        let bytes = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.0.is_null() {
                return None;
            }
            // A DIB section is used so `BitBlt` writes straight into our own
            // buffer: no `GetDIBits` on a bitmap that is still selected into
            // a DC, and no GDI read-back step that can silently fail.
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                bmiColors: [RGBQUAD::default(); 1],
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dib =
                match CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(b) if !b.0.is_null() && !bits.is_null() => b,
                    _ => {
                        warn!("CreateDIBSection failed while capturing a screenshot region");
                        ReleaseDC(None, screen_dc);
                        return None;
                    }
                };
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(dib.0));
                ReleaseDC(None, screen_dc);
                return None;
            }
            let old = SelectObject(mem_dc, HGDIOBJ(dib.0));
            let select_failed = old.0.is_null() || old.0 as isize == -1;
            if select_failed {
                warn!("SelectObject failed while capturing a screenshot region");
            }
            // SRCCOPY without CAPTUREBLT: layered overlay windows are excluded.
            let blt = if select_failed {
                Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_FAIL,
                ))
            } else {
                BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), x, y, SRCCOPY)
            };
            let capture = match blt {
                Ok(()) => {
                    // Copy while the DIB section is still selected and valid.
                    let src = std::slice::from_raw_parts(bits as *const u8, bytes);
                    Some(bgra_to_rgba_opaque(src))
                }
                Err(e) => {
                    warn!(error = %e, "BitBlt failed while capturing a screenshot region");
                    None
                }
            };
            if !select_failed {
                SelectObject(mem_dc, old);
            }
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            capture.map(|rgba| ScreenCapture {
                width: w as u32,
                height: h as u32,
                rgba,
            })
        }
    }
}

/// Convert a 32-bit BGRA top-down buffer from GDI into opaque straight RGBA.
/// Writes into a pre-sized buffer so the per-pixel loop has no capacity checks
/// or `extend_from_slice` call overhead (screenshots/region copies are large).
pub fn bgra_to_rgba_opaque(bgra: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; bgra.len()];
    for (src, dst) in bgra.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }
    out
}

/// Parse a client-area point from a mouse message LPARAM (signed 16-bit pair).
pub fn client_point_from_lparam(lparam: isize) -> Point {
    let x = (lparam & 0xFFFF) as u16 as i16 as f32;
    let y = ((lparam >> 16) & 0xFFFF) as u16 as i16 as f32;
    Point::new(x, y)
}

/// Parse screen coordinates from a message LPARAM (mouse wheel messages).
pub fn screen_point_from_lparam(lparam: isize) -> Point {
    client_point_from_lparam(lparam)
}

/// Signed high word (wheel delta) from WM_MOUSEWHEEL wparam.
pub fn wheel_delta_from_wparam(wparam: usize) -> f32 {
    ((wparam >> 16) & 0xFFFF) as u16 as i16 as f32
}

#[allow(dead_code)]
fn _hwnd_null_check(h: HWND) -> bool {
    h.0.is_null()
}

#[allow(dead_code)]
fn _point_type_anchor(_p: POINT) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_conversion_swaps_channels_and_sets_opaque_alpha() {
        let bgra = [10, 20, 30, 0, 255, 128, 64, 0];
        let rgba = bgra_to_rgba_opaque(&bgra);
        assert_eq!(rgba, vec![30, 20, 10, 255, 64, 128, 255, 255]);
    }

    #[test]
    fn lparam_coordinates_are_signed() {
        // x = -10 (0xFFF6), y = 25
        let lp = ((25u32 << 16) | 0xFFF6u32) as usize as isize;
        let p = client_point_from_lparam(lp);
        assert_eq!(p, Point::new(-10.0, 25.0));
        let p = screen_point_from_lparam(((1920u32) << 16 | 3840u32) as usize as isize);
        assert_eq!(p, Point::new(3840.0, 1920.0));
    }

    #[test]
    fn wheel_delta_handles_negative_values() {
        let up = (120u32 << 16) as usize;
        let down = ((-120i32 as u32 & 0xFFFF) << 16) as usize;
        assert_eq!(wheel_delta_from_wparam(up), 120.0);
        assert_eq!(wheel_delta_from_wparam(down), -120.0);
    }

    #[test]
    fn gdi_pick_color_reads_the_visible_desktop() {
        // Real GDI call on the interactive desktop; must not panic. Value may
        // legitimately be None in headless/session-0 environments.
        let screen = GdiScreen;
        let _ = screen.pick_color(Point::new(10.0, 10.0));
    }
}
