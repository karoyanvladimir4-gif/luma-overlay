//! Win32 layered-window plumbing: class registration, per-pixel alpha
//! presentation through `UpdateLayeredWindow`, click-through toggling and
//! cursor helpers. All functions must be called on the overlay UI thread.

use crate::drawing::dirty::IntRect;
use parking_lot::Mutex;
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tiny_skia::Pixmap;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, RGBQUAD,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Register the single window class used by every Luma overlay window.
pub fn register_overlay_class(
    class_name: PCWSTR,
    wndproc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    hinstance: HINSTANCE,
) -> Result<(), String> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let atom = RegisterClassExW(&wc);
        if atom == 0 {
            // Class might already exist (e.g. hot reload); verify by creating windows later.
            let err = windows::core::Error::from_thread();
            if err.code().0 as u32 & 0xFFFF != 1410 {
                return Err(format!("RegisterClassExW failed: {err}"));
            }
        }
        Ok(())
    }
}

pub const OVERLAY_EX_STYLE: u32 =
    WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOPMOST.0;

/// Create a layered popup window (hidden until the first `present`).
#[allow(clippy::too_many_arguments)]
pub fn create_layered_window(
    class_name: PCWSTR,
    title: PCWSTR,
    extra_ex: u32,
    hinstance: HINSTANCE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Result<HWND, String> {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(OVERLAY_EX_STYLE | extra_ex),
            class_name,
            title,
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinstance),
            None,
        )
        .map_err(|e| format!("CreateWindowExW({title:?}) failed: {e}"))
    }
}

/// Owns the GDI memory DC + DIB section used as the presentation target.
/// Constructed transactionally: on any failure every resource allocated so
/// far is released before returning the error, and `Drop` frees them in the
/// correct order (old bitmap restored → DIB deleted → DC deleted).
struct DibSection {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut c_void,
    width: u32,
    height: u32,
}

unsafe impl Send for DibSection {}

impl DibSection {
    fn new(w: u32, h: u32) -> Result<Self, String> {
        if w == 0 || h == 0 || w > i32::MAX as u32 || h > i32::MAX as u32 {
            return Err(format!("Invalid overlay surface size {w}×{h}"));
        }
        unsafe {
            let screen = GetDC(None);
            if screen.0.is_null() {
                return Err("GetDC failed".into());
            }
            let mem = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if mem.0.is_null() {
                return Err("CreateCompatibleDC failed".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                bmiColors: [RGBQUAD::default(); 1],
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(bitmap) => bitmap,
                Err(e) => {
                    let _ = DeleteDC(mem);
                    return Err(format!("CreateDIBSection failed: {e}"));
                }
            };
            if bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(mem);
                return Err("CreateDIBSection returned no pixel memory".into());
            }
            let old = SelectObject(mem, HGDIOBJ(bitmap.0));
            if old.0.is_null() || old.0 as isize == -1 {
                // HGDI_ERROR: selecting the bitmap failed; release both objects.
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(mem);
                return Err("SelectObject failed for overlay DIB".into());
            }
            Ok(Self {
                mem_dc: mem,
                bitmap,
                old_bitmap: old,
                bits,
                width: w,
                height: h,
            })
        }
    }
}

impl Drop for DibSection {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.0.is_null() {
                if !self.old_bitmap.0.is_null() {
                    SelectObject(self.mem_dc, self.old_bitmap);
                }
                if !self.bitmap.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                }
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

/// Pre-allocated full-size surfaces produced by the background prewarm worker
/// so the first hotkey activation does not wait for Pixmap + GDI DIB creation.
/// Bounded in count and total pixels; cleared on idle release, pressure or
/// shutdown so unused prefetch memory never lingers.
static PREWARM_POOL: Mutex<Vec<(u32, u32, Pixmap, DibSection)>> = Mutex::new(Vec::new());
static PREWARM_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
const PREWARM_MAX_SURFACES: usize = 3;
const PREWARM_MAX_TOTAL_PIXELS: u64 = 12_000_000;

fn prewarm_pixels() -> u64 {
    PREWARM_POOL
        .lock()
        .iter()
        .map(|(w, h, _, _)| u64::from(*w).saturating_mul(u64::from(*h)))
        .sum()
}

/// Allocate pixel + DIB buffers for the given monitor sizes on a background
/// thread. Safe to call repeatedly; only one prewarm worker runs at a time.
pub fn spawn_prewarm(sizes: Vec<(u32, u32)>) {
    if sizes.is_empty() {
        return;
    }
    if PREWARM_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("luma-prewarm".into())
        .spawn(move || {
            for (w, h) in sizes {
                if w == 0 || h == 0 {
                    continue;
                }
                let pixels = u64::from(w).saturating_mul(u64::from(h));
                let already = prewarm_pixels();
                if PREWARM_POOL.lock().len() >= PREWARM_MAX_SURFACES
                    || already.saturating_add(pixels) > PREWARM_MAX_TOTAL_PIXELS
                {
                    continue;
                }
                let Some(pm) = Pixmap::new(w, h) else {
                    continue;
                };
                let Ok(dib) = DibSection::new(w, h) else {
                    continue;
                };
                PREWARM_POOL.lock().push((w, h, pm, dib));
            }
            PREWARM_IN_FLIGHT.store(false, Ordering::Release);
        });
}

fn take_prewarmed(w: u32, h: u32) -> Option<(Pixmap, DibSection)> {
    let mut pool = PREWARM_POOL.lock();
    let idx = pool
        .iter()
        .position(|(pw, ph, _, _)| *pw == w && *ph == h)?;
    let (_, _, pm, dib) = pool.swap_remove(idx);
    Some((pm, dib))
}

/// Drop any unused prewarmed surfaces (memory pressure / idle / shutdown).
pub fn clear_prewarmed() {
    PREWARM_POOL.lock().clear();
}

/// Number of queued prewarmed surfaces (tests/diagnostics).
pub fn prewarmed_count() -> usize {
    PREWARM_POOL.lock().len()
}

/// Swap one little-endian RGBA pixel word to premultiplied BGRA. When
/// `hit_veil` is set, fully transparent pixels get alpha 1 so the layered
/// window still receives hit-testing input (same pixels as `apply_hit_veil`).
#[inline]
fn swizzle_pixel(px: u32, hit_veil: bool) -> u32 {
    let px = if hit_veil && (px & 0xFF00_0000) == 0 {
        px | 0x0100_0000
    } else {
        px
    };
    (px & 0xFF00_FF00) | ((px & 0x00FF_0000) >> 16) | ((px & 0x0000_00FF) << 16)
}

#[cfg(target_arch = "x86_64")]
#[allow(clippy::cast_ptr_alignment)]
unsafe fn swizzle_sse2_prefix(src: &[u8], dst: &mut [u8], hit_veil: bool) -> usize {
    use std::arch::x86_64::*;
    let blocks = src.len() / 16;
    if blocks == 0 {
        return 0;
    }
    let mask_rb = _mm_set1_epi32(0x00FF_00FFu32 as i32);
    let mask_ag = _mm_set1_epi32(0xFF00_FF00u32 as i32);
    let alpha_mask = _mm_set1_epi32(0xFF00_0000u32 as i32);
    let veil_bit = _mm_set1_epi32(0x0100_0000u32 as i32);
    let zero = _mm_setzero_si128();
    let mut s = src.as_ptr();
    let mut d = dst.as_mut_ptr();
    for _ in 0..blocks {
        let mut v = _mm_loadu_si128(s as *const __m128i);
        if hit_veil {
            let zero_alpha = _mm_cmpeq_epi32(_mm_and_si128(v, alpha_mask), zero);
            v = _mm_or_si128(v, _mm_and_si128(zero_alpha, veil_bit));
        }
        let rb = _mm_and_si128(v, mask_rb);
        let ag = _mm_and_si128(v, mask_ag);
        let swapped = _mm_or_si128(_mm_slli_epi32(rb, 16), _mm_srli_epi32(rb, 16));
        _mm_storeu_si128(d as *mut __m128i, _mm_or_si128(ag, swapped));
        s = s.add(16);
        d = d.add(16);
    }
    blocks * 16
}

fn swizzle_scalar_from(src: &[u8], dst: &mut [u8], mut i: usize, hit_veil: bool) {
    let len = src.len();
    while i + 4 <= len {
        let px = u32::from_ne_bytes([src[i], src[i + 1], src[i + 2], src[i + 3]]);
        let out = swizzle_pixel(px, hit_veil).to_ne_bytes();
        dst[i..i + 4].copy_from_slice(&out);
        i += 4;
    }
    if i < len {
        dst[i..].copy_from_slice(&src[i..]);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(clippy::cast_ptr_alignment)]
unsafe fn swizzle_avx2_blocks(
    src: &[u8],
    dst: &mut [u8],
    hit_veil: bool,
    streaming: bool,
) -> usize {
    use std::arch::x86_64::*;
    let blocks = src.len() / 32;
    if blocks == 0 {
        return 0;
    }
    let mask_rb = _mm256_set1_epi32(0x00FF_00FFu32 as i32);
    let mask_ag = _mm256_set1_epi32(0xFF00_FF00u32 as i32);
    let alpha_mask = _mm256_set1_epi32(0xFF00_0000u32 as i32);
    let veil_bit = _mm256_set1_epi32(0x0100_0000u32 as i32);
    let zero = _mm256_setzero_si256();
    let mut s = src.as_ptr();
    let mut d = dst.as_mut_ptr();
    for _ in 0..blocks {
        let mut v = _mm256_loadu_si256(s as *const __m256i);
        if hit_veil {
            let zero_alpha = _mm256_cmpeq_epi32(_mm256_and_si256(v, alpha_mask), zero);
            v = _mm256_or_si256(v, _mm256_and_si256(zero_alpha, veil_bit));
        }
        let rb = _mm256_and_si256(v, mask_rb);
        let ag = _mm256_and_si256(v, mask_ag);
        let swapped = _mm256_or_si256(_mm256_slli_epi32(rb, 16), _mm256_srli_epi32(rb, 16));
        let out = _mm256_or_si256(ag, swapped);
        if streaming {
            _mm256_stream_si256(d as *mut __m256i, out);
        } else {
            _mm256_storeu_si256(d as *mut __m256i, out);
        }
        s = s.add(32);
        d = d.add(32);
    }
    if streaming {
        _mm_sfence();
    }
    blocks * 32
}

/// Dispatch the swizzle to AVX2 when the CPU supports it, keeping the SSE2
/// path as the baseline fallback (x86_64 always has SSE2). Surfaces of at
/// least 512 KiB whose destination is 32-byte aligned use non-temporal stores
/// to avoid polluting the cache before `UpdateLayeredWindowIndirect` reads
/// the DIB from memory (the source is loaded with unaligned loads).
fn swizzle_dispatch(src: &[u8], dst: &mut [u8], hit_veil: bool) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && src.len() >= 32 {
            let streaming = src.len() >= 512 * 1024 && (dst.as_mut_ptr() as usize) % 32 == 0;
            // SAFETY: AVX2 was detected at runtime and both slices are equal
            // length; the function is `unsafe fn` only for the feature gate.
            return unsafe { swizzle_avx2_blocks(src, dst, hit_veil, streaming) };
        }
        // SAFETY: SSE2 is part of the x86_64 baseline and slices are equal.
        unsafe { swizzle_sse2_prefix(src, dst, hit_veil) }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (src, dst, hit_veil);
        0
    }
}

/// Copy premultiplied RGBA into a premultiplied BGRA destination in place.
/// Kept separate so the pixel swizzle can be unit-tested and benchmarked
/// without GDI.
pub fn swizzle_rgba_to_bgra(src: &[u8], dst: &mut [u8]) {
    swizzle_rgba_to_bgra_veiled(src, dst, false);
}

/// Swizzle RGBA -> BGRA and optionally apply the alpha-1 hit veil in the same
/// pass. Combining both eliminates a separate full-frame pixel scan on every
/// presented overlay frame; AVX2 (runtime-selected) processes eight pixels per
/// iteration with SSE2 as the baseline fallback.
pub fn swizzle_rgba_to_bgra_veiled(src: &[u8], dst: &mut [u8], hit_veil: bool) {
    assert_eq!(src.len(), dst.len());
    let offset = swizzle_dispatch(src, dst, hit_veil);
    swizzle_scalar_from(src, dst, offset, hit_veil);
}

/// Swizzle only one dirty pixel rectangle (pixmap coordinates) into a full-size
/// BGRA destination. This is the fast path used by partial layered-window
/// updates: rows outside the dirty box are never touched.
pub fn swizzle_rgba_to_bgra_rect(
    src: &[u8],
    dst: &mut [u8],
    width: u32,
    height: u32,
    rect: IntRect,
    hit_veil: bool,
) -> u64 {
    let rect = rect.clamp_to(width, height);
    if rect.is_empty() {
        return 0;
    }
    let stride = width as usize * 4;
    if src.len() < stride * height as usize || dst.len() < stride * height as usize {
        return 0;
    }
    let x0 = rect.x0 as usize * 4;
    let x1 = rect.x1 as usize * 4;
    if x0 == 0 && x1 == stride {
        // Full-width dirty rows are contiguous in memory: swizzle them in one
        // call so large updates can take the AVX2 streaming-store path instead
        // of one short SIMD loop per row.
        let start = rect.y0 as usize * stride;
        let end = rect.y1 as usize * stride;
        swizzle_rgba_to_bgra_veiled(&src[start..end], &mut dst[start..end], hit_veil);
    } else {
        for y in rect.y0 as usize..rect.y1 as usize {
            let off = y * stride;
            swizzle_rgba_to_bgra_veiled(
                &src[off + x0..off + x1],
                &mut dst[off + x0..off + x1],
                hit_veil,
            );
        }
    }
    rect.pixel_count()
}

/// Owns an HWND backed by a DIB section and a reusable tiny-skia pixmap.
/// `present()` swizzles premultiplied RGBA straight into the DIB (BGRA) and
/// updates the layered window atomically — only two buffers per surface.
pub struct LayeredSurface {
    hwnd: HWND,
    pub pixmap: Pixmap,
    dib: Option<DibSection>,
    pub click_through: bool,
    shown: bool,
    /// Backing buffers were released while the surface was inactive. The
    /// pixmap is a 1×1 placeholder and `dib` is `None` until `resize` restores
    /// the full-size buffers.
    released: bool,
    /// Veil flag of the last full/partial presentation; toggling it requires a
    /// full update because every transparent pixel's alpha changes.
    last_veil: Option<bool>,
    /// Stage timings and dirty-area statistics of the most recent present for
    /// the staged frame profiler (microseconds, pixels swizzled).
    pub last_swizzle_us: f32,
    pub last_present_us: f32,
    pub last_dirty_pixels: u64,
    pub last_full_present: bool,
}

unsafe impl Send for LayeredSurface {}

impl LayeredSurface {
    pub fn create(
        class_name: PCWSTR,
        title: PCWSTR,
        extra_ex: u32,
        hinstance: HINSTANCE,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        // Allocate all fallible resources before creating the HWND, so an
        // allocation failure can never leak a window handle. Use a matching
        // background-prewarmed (Pixmap, DIB) pair when available.
        let (pixmap, dib) = match take_prewarmed(w, h) {
            Some(pair) => pair,
            None => {
                let pixmap = Pixmap::new(w, h)
                    .ok_or_else(|| "Could not allocate an overlay pixmap".to_string())?;
                let dib = DibSection::new(w, h)?;
                (pixmap, dib)
            }
        };
        let hwnd = create_layered_window(
            class_name, title, extra_ex, hinstance, 0, 0, w as i32, h as i32,
        )?;
        Ok(Self {
            hwnd,
            pixmap,
            dib: Some(dib),
            click_through: false,
            shown: false,
            released: false,
            last_veil: None,
            last_swizzle_us: 0.0,
            last_present_us: 0.0,
            last_dirty_pixels: 0,
            last_full_present: false,
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn size(&self) -> (u32, u32) {
        (self.pixmap.width(), self.pixmap.height())
    }

    /// True while the full-size pixmap/DIB backing has been released.
    pub fn is_released(&self) -> bool {
        self.released
    }

    /// Release the full-size backing buffers while keeping the HWND (and its
    /// class/style) alive for fast reactivation. The window is hidden first.
    /// A 1×1 placeholder pixmap keeps `size()`/`clear()` safe; rendering must
    /// call `resize(width, height)` to restore the real buffers.
    pub fn release_backing(&mut self) {
        self.shown = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.dib = None;
        if let Some(pm) = Pixmap::new(1, 1) {
            self.pixmap = pm;
        }
        self.released = true;
        self.last_veil = None;
    }

    /// Resize the backing pixmap and DIB transactionally. On failure the old
    /// pixmap/DIB stay fully usable and `false` is returned; `Err` carries the
    /// reason so callers can log it.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<bool, String> {
        let w = width.max(1);
        let h = height.max(1);
        if !self.released && w == self.pixmap.width() && h == self.pixmap.height() {
            return Ok(false);
        }
        let (pm, dib) = match take_prewarmed(w, h) {
            Some(pair) => pair,
            None => {
                let pm = Pixmap::new(w, h)
                    .ok_or_else(|| format!("Could not allocate a {w}×{h} overlay pixmap"))?;
                let dib = DibSection::new(w, h)?;
                (pm, dib)
            }
        };
        // Commit only after every allocation succeeded; old DIB drops cleanly.
        self.pixmap = pm;
        self.dib = Some(dib);
        self.released = false;
        self.last_veil = None;
        Ok(true)
    }

    pub fn clear(&mut self) {
        self.pixmap.data_mut().fill(0);
    }

    /// Push the current pixmap to the layered window at screen position (x, y).
    /// UpdateLayeredWindow also resizes/shows the window as needed.
    pub fn present(&mut self, x: i32, y: i32) -> bool {
        self.present_with_veil(x, y, false)
    }

    /// Present the surface and optionally apply the alpha-1 hit veil during
    /// the RGBA->BGRA swizzle (no separate full-frame pixel pass).
    pub fn present_with_veil(&mut self, x: i32, y: i32, hit_veil: bool) -> bool {
        self.present_with_veil_dirty(x, y, hit_veil, None)
    }

    /// Present only `dirty` (pixmap-local pixels) when possible: swizzle just
    /// that rectangle into the persistent BGRA DIB and pass `prcDirty` to
    /// `UpdateLayeredWindowIndirect`. `None` or any reason a partial update is
    /// unsafe (first frame, veil toggle, resize) falls back to a full update.
    /// Returns `false` when nothing was presented.
    pub fn present_with_veil_dirty(
        &mut self,
        x: i32,
        y: i32,
        hit_veil: bool,
        dirty: Option<IntRect>,
    ) -> bool {
        if self.released {
            return false;
        }
        let w = self.pixmap.width();
        let h = self.pixmap.height();
        let Some(dib) = self.dib.as_ref() else {
            return false;
        };
        if dib.width != w || dib.height != h || dib.bits.is_null() {
            return false;
        }
        let full = IntRect::from_size(w, h);
        let force_full = !self.shown || self.last_veil != Some(hit_veil);
        let rect = if force_full {
            full
        } else {
            dirty.unwrap_or(full).clamp_to(w, h)
        };
        if rect.is_empty() {
            self.last_dirty_pixels = 0;
            self.last_full_present = false;
            return false;
        }
        let src = self.pixmap.data();
        // SAFETY: the DIB section owns `w * h * 4` writable bytes until it is
        // replaced/dropped, and dimensions were checked above.
        let dst = unsafe {
            std::slice::from_raw_parts_mut(dib.bits as *mut u8, (w as usize) * (h as usize) * 4)
        };
        let swizzle_start = Instant::now();
        let pixels = swizzle_rgba_to_bgra_rect(src, dst, w, h, rect, hit_veil);
        self.last_swizzle_us = swizzle_start.elapsed().as_secs_f32() * 1_000_000.0;
        let is_full = rect == full;
        let dst_pt = POINT { x, y };
        let size = SIZE {
            cx: w as i32,
            cy: h as i32,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let rect_win = RECT {
            left: rect.x0,
            top: rect.y0,
            right: rect.x1,
            bottom: rect.y1,
        };
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &dst_pt,
            psize: &size,
            hdcSrc: dib.mem_dc,
            pptSrc: &src_pt,
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: if is_full { std::ptr::null() } else { &rect_win },
        };
        let present_start = Instant::now();
        let ok = unsafe { UpdateLayeredWindowIndirect(self.hwnd, &info) }.as_bool();
        self.last_present_us = present_start.elapsed().as_secs_f32() * 1_000_000.0;
        self.last_dirty_pixels = pixels;
        self.last_full_present = is_full;
        if ok {
            self.last_veil = Some(hit_veil);
        }
        ok
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Show the window in the topmost band (or re-assert topmost). Call only
    /// on visibility transitions — calling it on every present would reorder
    /// topmost windows and push full-screen surfaces above the toolbar.
    pub fn show_topmost(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.shown = true;
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    /// Re-assert topmost z-order without changing position/size or visibility.
    pub fn bring_to_top(&self) {
        if !self.shown {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn hide(&mut self) {
        if !self.shown {
            return;
        }
        self.shown = false;
        // A hidden layered window may discard its surface; force a full update
        // on the next activation rather than relying on stale dirty pixels.
        self.last_veil = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Toggle WS_EX_TRANSPARENT (whole window passes mouse input through).
    pub fn set_click_through(&mut self, transparent: bool) {
        self.click_through = transparent;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let want = if transparent {
                ex | WS_EX_TRANSPARENT.0
            } else {
                ex & !WS_EX_TRANSPARENT.0
            };
            if want != ex {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, want as isize);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    pub fn destroy(mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        // Drop runs next and releases the DIB; IsWindow is false by then.
        self.dib = None;
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        self.dib = None;
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Move/resize a non-layered helper window (e.g. the text input window) and
/// keep it topmost without activating it.
pub fn place_topmost(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// Set a standard system cursor. `idc` is one of the `IDC_*` constants.
/// Handles are cached per thread, so cursor changes no longer call
/// `LoadCursorW` on every mouse move; `SetCursor` still runs because Windows
/// resets the window cursor before each `WM_SETCURSOR`.
pub fn apply_cursor(idc: PCWSTR) {
    thread_local! {
        static CURSOR_CACHE: RefCell<Vec<(usize, isize)>> = const { RefCell::new(Vec::new()) };
    }
    let key = idc.0 as usize;
    let cached = CURSOR_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((_, handle)) = cache.iter().find(|(k, _)| *k == key) {
            return Some(*handle);
        }
        match unsafe { LoadCursorW(None, idc) } {
            Ok(cursor) => {
                if cache.len() < 48 {
                    cache.push((key, cursor.0 as isize));
                }
                Some(cursor.0 as isize)
            }
            Err(_) => None,
        }
    });
    if let Some(handle) = cached {
        unsafe {
            SetCursor(Some(windows::Win32::UI::WindowsAndMessaging::HCURSOR(
                handle as *mut c_void,
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_bgra_swizzle_preserves_alpha_and_channels() {
        let src = [10, 20, 30, 255, 1, 2, 3, 4, 0, 0, 0, 0, 200, 100, 50, 128];
        let mut dst = [0u8; 16];
        swizzle_rgba_to_bgra(&src, &mut dst);
        assert_eq!(
            dst,
            [30, 20, 10, 255, 3, 2, 1, 4, 0, 0, 0, 0, 50, 100, 200, 128]
        );
    }

    #[test]
    fn swizzle_simd_path_matches_scalar_for_unaligned_tails_and_veil() {
        // 4px SIMD blocks + 3px scalar tail (covers both paths in one frame).
        let src: Vec<u8> = (0..7 * 4).map(|i| (i * 37 + 11) as u8).collect();
        let mut expected = vec![0u8; src.len()];
        for (s, d) in src.chunks_exact(4).zip(expected.chunks_exact_mut(4)) {
            let px = u32::from_ne_bytes([s[0], s[1], s[2], s[3]]);
            d.copy_from_slice(&swizzle_pixel(px, false).to_ne_bytes());
        }
        let mut got = vec![0u8; src.len()];
        swizzle_rgba_to_bgra(&src, &mut got);
        assert_eq!(got, expected);

        // Veil lifts alpha 0 -> 1 and leaves every other byte untouched.
        let src_zero_alpha: Vec<u8> = (0..7 * 4)
            .map(|i| {
                if i % 4 == 3 && i % 8 == 3 {
                    0
                } else {
                    (i * 53 + 7) as u8
                }
            })
            .collect();
        let mut expected_zero = vec![0u8; src_zero_alpha.len()];
        for (s, d) in src_zero_alpha
            .chunks_exact(4)
            .zip(expected_zero.chunks_exact_mut(4))
        {
            let mut px = u32::from_ne_bytes([s[0], s[1], s[2], s[3]]);
            if (px & 0xFF00_0000) == 0 {
                px |= 0x0100_0000;
            }
            d.copy_from_slice(&swizzle_pixel(px, false).to_ne_bytes());
        }
        let mut got_zero = vec![0u8; src_zero_alpha.len()];
        swizzle_rgba_to_bgra_veiled(&src_zero_alpha, &mut got_zero, true);
        assert_eq!(got_zero, expected_zero);
    }

    #[test]
    fn dirty_rect_swizzle_matches_full_swizzle_only_inside_rect() {
        let (w, h) = (37u32, 19u32);
        let src: Vec<u8> = (0..(w * h * 4)).map(|i| (i * 29 + 3) as u8).collect();
        let mut full = vec![0u8; src.len()];
        swizzle_rgba_to_bgra(&src, &mut full);
        let mut partial = vec![0x5Au8; src.len()];
        let rect = IntRect::from_xyxy(5, 3, 29, 14);
        let pixels = swizzle_rgba_to_bgra_rect(&src, &mut partial, w, h, rect, false);
        assert_eq!(pixels, rect.pixel_count());
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let off = ((y as u32 * w + x as u32) * 4) as usize;
                let expected = if rect.contains(x, y) {
                    &full[off..off + 4]
                } else {
                    &[0x5A; 4]
                };
                assert_eq!(&partial[off..off + 4], expected, "pixel {x},{y}");
            }
        }
        // An empty rectangle performs no work.
        assert_eq!(
            swizzle_rgba_to_bgra_rect(&src, &mut partial, w, h, IntRect::EMPTY, true),
            0
        );
    }

    #[test]
    fn swizzle_handles_simd_block_tails_and_veil() {
        for len in [1usize, 3, 7, 8, 15, 16, 31, 32, 33, 63, 64, 65, 257] {
            let src: Vec<u8> = (0..len * 4).map(|i| (i * 41 + 9) as u8).collect();
            let mut scalar = vec![0u8; src.len()];
            for (s, d) in src.chunks_exact(4).zip(scalar.chunks_exact_mut(4)) {
                let px = u32::from_ne_bytes([s[0], s[1], s[2], s[3]]);
                d.copy_from_slice(&swizzle_pixel(px, false).to_ne_bytes());
            }
            let mut simd = vec![0u8; src.len()];
            swizzle_rgba_to_bgra_veiled(&src, &mut simd, false);
            assert_eq!(simd, scalar, "len {len}");
        }
    }

    #[test]
    fn layered_surface_and_buffers_are_send_across_threads() {
        fn assert_send<T: Send>() {}
        assert_send::<LayeredSurface>();
        assert_send::<DibSection>();
        assert_send::<Pixmap>();
    }

    #[test]
    fn dib_section_rejects_invalid_dimensions_without_leaking() {
        assert!(DibSection::new(0, 10).is_err());
        assert!(DibSection::new(10, 0).is_err());
        assert!(DibSection::new(i32::MAX as u32 + 1, 1).is_err());
        // A valid small DIB can be created and dropped repeatedly.
        for _ in 0..16 {
            let dib = DibSection::new(8, 8).expect("8x8 DIB");
            assert_eq!((dib.width, dib.height), (8, 8));
            assert!(!dib.bits.is_null());
            assert_eq!(
                std::mem::size_of_val(unsafe {
                    std::slice::from_raw_parts(dib.bits as *const u8, 8 * 8 * 4)
                }),
                8 * 8 * 4
            );
        }
    }

    #[test]
    fn failed_surface_creation_happens_before_any_window_exists() {
        // Huge dimensions fail during Pixel/DIB allocation, before the window
        // class is even looked up — no HWND can be leaked.
        let err = LayeredSurface::create(
            windows::core::w!("NonExistentLumaTestClass"),
            windows::core::w!("never-created"),
            0,
            HINSTANCE::default(),
            u32::MAX,
            u32::MAX,
        )
        .err()
        .expect("huge surface must fail");
        assert!(err.contains("pixmap"), "{err}");
    }
}
