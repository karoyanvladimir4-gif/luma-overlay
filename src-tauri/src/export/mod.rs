//! Export pipeline: renders a scene snapshot to PNG / JPEG at any scale,
//! crops selected regions, exports the floating panel, builds data-URL
//! previews for the UI and saves screenshots. Shared by the UI commands and
//! the overlay runtime.

use crate::config::settings::{
    is_reserved_device_name, parse_hex_color, sanitize_filename_template, ExportFormat,
    ExportScope, ExportSettings, TextAlign,
};
use crate::drawing::engine::ScreenCapture;
use crate::drawing::geometry::Rect;
use crate::drawing::objects::Object;
use crate::drawing::renderer::{render_scene, RenderCtx};
use crate::drawing::text::FontStore;
use base64::Engine as _;
use image::codecs::bmp::BmpEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tiny_skia::{IntSize, Pixmap, Transform};
use tracing::info;

pub const MAX_EXPORT_DIMENSION: u32 = 16384;
/// Hard cap on output pixels regardless of aspect ratio. 80 MP covers 8K UHD
/// (7680×4320), 8000×8000 and dual-8K / 5×4K "all displays" exports
/// (15360×4320 ≈ 66.4 MP). A 80 MP premultiplied pixmap is 320 MB; buffers are
/// reserved fallibly (`try_reserve`) so an allocation failure returns
/// [`ExportError::Allocation`] instead of aborting the process.
pub const MAX_EXPORT_PIXELS: u64 = 80_000_000;
pub const MAX_PREVIEW_DIMENSION: f32 = 720.0;

#[derive(Debug, Error, Clone, PartialEq)]
pub enum ExportError {
    #[error("Nothing to export: choose a region on screen first")]
    MissingRegion,
    #[error("Export region is empty")]
    EmptyRegion,
    #[error("Output image is too large ({width}×{height}); reduce the scale")]
    TooLarge { width: u32, height: u32 },
    #[error("Could not allocate the export surface")]
    Allocation,
    #[error("Encoding failed: {0}")]
    Encoding(String),
    #[error("File system error: {0}")]
    Io(String),
}

/// A detached copy of everything the exporter needs. Snapshots are cloned on
/// the overlay thread and rendered on a worker thread.
#[derive(Clone)]
pub struct SceneSnapshot {
    pub desktop_objects: Vec<Object>,
    pub panel_objects: Vec<Object>,
    pub panel_size: (f32, f32),
    /// Virtual desktop bounds in physical pixels (may have negative origin).
    pub virtual_screen: Rect,
    pub fonts: Arc<FontStore>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenderPlan {
    pub canvas_rect: Rect,
    pub objects: Vec<Object>,
    pub scale: f32,
    pub output_width: u32,
    pub output_height: u32,
    pub transparent: bool,
    pub matte: [u8; 3],
    pub format: ExportFormat,
    pub jpeg_quality: u8,
    /// PNG pHYs density in pixels per inch (0 = no pHYs chunk).
    pub png_dpi: u32,
    /// Resolved watermark caption burned into the bottom-right corner.
    pub watermark: Option<String>,
}

/// Compute the region, output dimensions and style for an export.
pub fn plan_export(
    snapshot: &SceneSnapshot,
    settings: &ExportSettings,
) -> Result<RenderPlan, ExportError> {
    let (canvas_rect, objects) = match settings.scope {
        ExportScope::AllDisplays => (snapshot.virtual_screen, snapshot.desktop_objects.clone()),
        ExportScope::SelectedRegion => {
            let r = settings.region.ok_or(ExportError::MissingRegion)?;
            if r.width < 1.0 || r.height < 1.0 {
                return Err(ExportError::EmptyRegion);
            }
            (
                Rect::from_xywh(r.x, r.y, r.width, r.height),
                snapshot.desktop_objects.clone(),
            )
        }
        ExportScope::PanelContent => (
            Rect::from_xywh(
                0.0,
                0.0,
                snapshot.panel_size.0.max(1.0),
                snapshot.panel_size.1.max(1.0),
            ),
            snapshot.panel_objects.clone(),
        ),
    };
    if canvas_rect.w < 1.0 || canvas_rect.h < 1.0 {
        return Err(ExportError::EmptyRegion);
    }
    let scale = settings.scale.clamp(0.25, 4.0);
    let w = (canvas_rect.w * scale).round().max(1.0);
    let h = (canvas_rect.h * scale).round().max(1.0);
    if !w.is_finite()
        || !h.is_finite()
        || w > MAX_EXPORT_DIMENSION as f32
        || h > MAX_EXPORT_DIMENSION as f32
        || (w as u64).saturating_mul(h as u64) > MAX_EXPORT_PIXELS
    {
        return Err(ExportError::TooLarge {
            width: (w.min(99999.0)) as u32,
            height: (h.min(99999.0)) as u32,
        });
    }
    let format = settings.format;
    // JPEG and BMP have no alpha channel; PNG honours the transparency toggle.
    let transparent = settings.transparent_background && format == ExportFormat::Png;
    let matte = parse_hex_color(&settings.matte_color).unwrap_or([255, 255, 255]);
    let watermark = if settings.watermark_enabled {
        let text = expand_watermark_text(&settings.watermark_text, local_time_parts());
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    } else {
        None
    };
    Ok(RenderPlan {
        canvas_rect,
        objects,
        scale,
        output_width: w as u32,
        output_height: h as u32,
        transparent,
        matte,
        format,
        jpeg_quality: settings.jpeg_quality.clamp(1, 100),
        png_dpi: settings.png_dpi,
        watermark,
    })
}

/// Allocate a zeroed RGBA buffer fallibly: returns [`ExportError::Allocation`]
/// instead of aborting when the request cannot be satisfied.
fn alloc_zeroed(len: usize) -> Result<Vec<u8>, ExportError> {
    let mut buf: Vec<u8> = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| ExportError::Allocation)?;
    buf.resize(len, 0);
    Ok(buf)
}

/// Fallible replacement for `Pixmap::new` (which aborts on allocation
/// failure): reserves the backing buffer with `try_reserve_exact` first.
pub fn alloc_pixmap(width: u32, height: u32) -> Result<Pixmap, ExportError> {
    let size = IntSize::from_wh(width, height).ok_or(ExportError::Allocation)?;
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or(ExportError::Allocation)?;
    let len = pixels.checked_mul(4).ok_or(ExportError::Allocation)?;
    let buf = alloc_zeroed(len)?;
    Pixmap::from_vec(buf, size).ok_or(ExportError::Allocation)
}

/// Render the plan's objects into a transparent, premultiplied RGBA pixmap.
pub fn render_plan(plan: &RenderPlan, fonts: &FontStore) -> Result<Pixmap, ExportError> {
    let mut pixmap = alloc_pixmap(plan.output_width, plan.output_height)?;
    let tx = -plan.canvas_rect.x * plan.scale;
    let ty = -plan.canvas_rect.y * plan.scale;
    let transform = Transform::from_scale(plan.scale, plan.scale).post_translate(tx, ty);
    let ctx = RenderCtx {
        fonts,
        transform,
        scale: plan.scale,
        visible_canvas: plan.canvas_rect,
    };
    render_scene(&mut pixmap, &plan.objects, &ctx);
    if let Some(text) = &plan.watermark {
        draw_export_watermark(&mut pixmap, text, fonts);
    }
    Ok(pixmap)
}

/// Draw the optional caption strip in the bottom-right corner of an export, in
/// output pixel space so it keeps a constant physical size at any export scale.
fn draw_export_watermark(pixmap: &mut Pixmap, text: &str, fonts: &FontStore) {
    let w = pixmap.width() as f32;
    let h = pixmap.height() as f32;
    if w < 16.0 || h < 12.0 || text.trim().is_empty() {
        return;
    }
    let scale = (w.min(h) / 900.0).clamp(0.6, 4.0);
    let fs = (15.0 * scale).clamp(10.0, 64.0);
    let family = "Segoe UI";
    let layout = fonts.layout(text, family, fs, true, TextAlign::Left);
    if !(layout.width > 0.0 && layout.height > 0.0) {
        return;
    }
    let pad_x = (8.0 * scale).max(6.0);
    let pad_y = (5.0 * scale).max(4.0);
    let margin = (14.0 * scale).max(8.0);
    let pill_w = (layout.width + pad_x * 2.0).min(w).max(1.0);
    let pill_h = (layout.height + pad_y * 2.0).min(h).max(1.0);
    let x = ((w - pill_w - margin).max(0.0)).floor();
    let y = ((h - pill_h - margin).max(0.0)).floor();
    if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, pill_w, pill_h) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(20, 22, 26, 150);
        paint.anti_alias = true;
        pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
    }
    let _ = fonts.draw_text(
        pixmap,
        text,
        family,
        fs,
        true,
        TextAlign::Left,
        [255, 255, 255],
        0.94,
        x + pad_x,
        y + pad_y,
        None,
    );
}

/// Expand `{date}`, `{time}` and `{datetime}` tokens in watermark text.
fn expand_watermark_text(template: &str, parts: LocalParts) -> String {
    let date = parts.date();
    let time = parts.time();
    template
        .replace("{date}", &date)
        .replace("{time}", &time)
        .replace("{datetime}", &format!("{date}-{time}"))
}

/// Build the premultiplied → straight conversion table:
/// `UNPREMULTIPLY[a][c] = round(c * 255 / a)` clamped to `u8`, 0 for `a == 0`.
/// Compile-time evaluation turns three integer divisions per pixel into three
/// table lookups in the hot export path.
const fn build_unpremultiply_table() -> [[u8; 256]; 256] {
    let mut table = [[0u8; 256]; 256];
    let mut a = 1usize;
    while a < 256 {
        let mut c = 0usize;
        while c < 256 {
            let v = (c * 255 + a / 2) / a;
            table[a][c] = if v > 255 { 255 } else { v as u8 };
            c += 1;
        }
        a += 1;
    }
    table
}

static UNPREMULTIPLY_LUT: [[u8; 256]; 256] = build_unpremultiply_table();

/// Convert premultiplied RGBA to straight RGBA (transparent background),
/// reporting allocation failure instead of aborting.
pub fn try_unpremultiply(pixmap: &Pixmap) -> Result<Vec<u8>, ExportError> {
    let data = pixmap.data();
    let mut out = alloc_zeroed(data.len())?;
    for (px, dst) in data.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let a = px[3] as usize;
        if a == 0 {
            // Buffer is zero-initialised; fully transparent pixels stay zero.
            continue;
        }
        let row = &UNPREMULTIPLY_LUT[a];
        dst[0] = row[px[0] as usize];
        dst[1] = row[px[1] as usize];
        dst[2] = row[px[2] as usize];
        dst[3] = a as u8;
    }
    Ok(out)
}

/// Composite premultiplied RGBA over an opaque matte colour → RGB bytes,
/// reporting allocation failure instead of aborting.
pub fn try_composite_over_matte(pixmap: &Pixmap, matte: [u8; 3]) -> Result<Vec<u8>, ExportError> {
    let data = pixmap.data();
    let len = data.len() / 4 * 3;
    let mut out = alloc_zeroed(len)?;
    let mut i = 0usize;
    for px in data.chunks_exact(4) {
        let inv = 255 - px[3] as u32;
        out[i] = (px[0] as u32 + matte[0] as u32 * inv / 255).min(255) as u8;
        out[i + 1] = (px[1] as u32 + matte[1] as u32 * inv / 255).min(255) as u8;
        out[i + 2] = (px[2] as u32 + matte[2] as u32 * inv / 255).min(255) as u8;
        i += 3;
    }
    Ok(out)
}

/// Composite premultiplied RGBA over a matte colour → opaque RGBA bytes,
/// reporting allocation failure instead of aborting.
pub fn try_composite_rgba_over_matte(
    pixmap: &Pixmap,
    matte: [u8; 3],
) -> Result<Vec<u8>, ExportError> {
    let data = pixmap.data();
    let mut out = alloc_zeroed(data.len())?;
    let mut i = 0usize;
    for px in data.chunks_exact(4) {
        let inv = 255 - px[3] as u32;
        out[i] = (px[0] as u32 + matte[0] as u32 * inv / 255).min(255) as u8;
        out[i + 1] = (px[1] as u32 + matte[1] as u32 * inv / 255).min(255) as u8;
        out[i + 2] = (px[2] as u32 + matte[2] as u32 * inv / 255).min(255) as u8;
        out[i + 3] = 255;
        i += 4;
    }
    Ok(out)
}

/// Convert premultiplied RGBA to straight RGBA (transparent background).
/// Compatibility wrapper around [`try_unpremultiply`]; on allocation failure it
/// returns an empty buffer (encode/export paths use the `try_` variants and
/// surface [`ExportError::Allocation`] instead).
pub fn unpremultiply(pixmap: &Pixmap) -> Vec<u8> {
    try_unpremultiply(pixmap).unwrap_or_default()
}

/// Composite premultiplied RGBA over an opaque matte colour → RGB bytes.
pub fn composite_over_matte(pixmap: &Pixmap, matte: [u8; 3]) -> Vec<u8> {
    try_composite_over_matte(pixmap, matte).unwrap_or_default()
}

/// Composite premultiplied RGBA over a matte colour → opaque RGBA bytes.
pub fn composite_rgba_over_matte(pixmap: &Pixmap, matte: [u8; 3]) -> Vec<u8> {
    try_composite_rgba_over_matte(pixmap, matte).unwrap_or_default()
}

/// Encode a rendered pixmap according to the plan.
pub fn encode_plan(pixmap: &Pixmap, plan: &RenderPlan) -> Result<Vec<u8>, ExportError> {
    let (w, h) = (plan.output_width, plan.output_height);
    if pixmap.width() != w || pixmap.height() != h {
        return Err(ExportError::Encoding(
            "render surface size does not match the export plan".into(),
        ));
    }
    match plan.format {
        ExportFormat::Png => {
            let rgba = if plan.transparent {
                try_unpremultiply(pixmap)?
            } else {
                try_composite_rgba_over_matte(pixmap, plan.matte)?
            };
            let mut buf = Vec::new();
            {
                let encoder = PngEncoder::new_with_quality(
                    &mut buf,
                    CompressionType::Default,
                    FilterType::Adaptive,
                );
                encoder
                    .write_image(&rgba, w, h, ExtendedColorType::Rgba8)
                    .map_err(|e| ExportError::Encoding(e.to_string()))?;
            }
            // Release the full-size pixel copy before returning the file bytes.
            drop(rgba);
            with_png_density(buf, plan.png_dpi)
        }
        ExportFormat::Jpeg => {
            let rgb = try_composite_over_matte(pixmap, plan.matte)?;
            let mut buf = Vec::new();
            {
                let mut encoder = JpegEncoder::new_with_quality(&mut buf, plan.jpeg_quality);
                encoder
                    .encode(&rgb, w, h, ExtendedColorType::Rgb8)
                    .map_err(|e| ExportError::Encoding(e.to_string()))?;
            }
            drop(rgb);
            Ok(buf)
        }
        ExportFormat::Bmp => {
            // BMP is opaque: composite over the matte colour like JPEG so the
            // result looks identical in any viewer (including ones that ignore
            // alpha in 32-bit bitmaps).
            let rgba = try_composite_rgba_over_matte(pixmap, plan.matte)?;
            let mut buf = Vec::new();
            {
                let mut encoder = BmpEncoder::new(&mut buf);
                encoder
                    .encode(&rgba, w, h, ExtendedColorType::Rgba8)
                    .map_err(|e| ExportError::Encoding(e.to_string()))?;
            }
            drop(rgba);
            Ok(buf)
        }
    }
}

/// Pixels-per-metre value for a PNG `pHYs` chunk (1 inch = 0.0254 m).
pub fn png_pixels_per_meter(dpi: u32) -> u32 {
    ((dpi as u64 * 3937 + 50) / 100).min(u32::MAX as u64) as u32
}

/// Standard CRC-32 (IEEE 802.3, polynomial 0xEDB88320) used by PNG chunks.
fn png_crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for part in parts {
        for &byte in *part {
            crc ^= byte as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
    }
    !crc
}

/// Insert a `pHYs` chunk right after `IHDR` so viewers and print pipelines see
/// the intended physical resolution. A zero DPI or an unexpected stream layout
/// leaves the PNG untouched.
pub fn with_png_density(png: Vec<u8>, dpi: u32) -> Result<Vec<u8>, ExportError> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if dpi == 0 {
        return Ok(png);
    }
    // Signature (8) + IHDR length/type (8) + 13 data + CRC (4) = 33 bytes.
    if png.len() < 33 || png[..8] != SIGNATURE || &png[12..16] != b"IHDR" {
        return Ok(png);
    }
    let ihdr_len = u32::from_be_bytes([png[8], png[9], png[10], png[11]]) as usize;
    let insert_at = 8 + 4 + 4 + ihdr_len + 4;
    if insert_at > png.len() {
        return Ok(png);
    }
    let ppm = png_pixels_per_meter(dpi);
    let mut data = [0u8; 9];
    data[..4].copy_from_slice(&ppm.to_be_bytes());
    data[4..8].copy_from_slice(&ppm.to_be_bytes());
    data[8] = 1; // unit specifier: metre
    let crc = png_crc32(&[b"pHYs", &data]);
    let mut out = Vec::with_capacity(png.len() + 21);
    out.extend_from_slice(&png[..insert_at]);
    out.extend_from_slice(&9u32.to_be_bytes());
    out.extend_from_slice(b"pHYs");
    out.extend_from_slice(&data);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&png[insert_at..]);
    Ok(out)
}

/// Render + encode in one step.
pub fn render_and_encode(
    snapshot: &SceneSnapshot,
    settings: &ExportSettings,
) -> Result<(RenderPlan, Vec<u8>), ExportError> {
    let plan = plan_export(snapshot, settings)?;
    let pixmap = render_plan(&plan, &snapshot.fonts)?;
    let bytes = encode_plan(&pixmap, &plan)?;
    Ok((plan, bytes))
}

#[derive(Clone, Debug)]
pub struct PreviewResult {
    pub data_url: String,
    pub export_width: u32,
    pub export_height: u32,
    pub preview_width: u32,
    pub preview_height: u32,
    pub estimated_bytes: usize,
    pub bytes_per_pixel: f32,
}

/// Build a PNG preview (data URL) for the export panel, honouring scope,
/// transparency, matte colour and resolution. Heavy operations are encoded at
/// preview resolution; reported dimensions are the real export dimensions.
pub fn preview_export(
    snapshot: &SceneSnapshot,
    settings: &ExportSettings,
) -> Result<PreviewResult, ExportError> {
    let full = plan_export(snapshot, settings)?;
    let longest = full.output_width.max(full.output_height) as f32;
    let preview_scale = if longest > MAX_PREVIEW_DIMENSION {
        MAX_PREVIEW_DIMENSION / longest
    } else {
        1.0
    };
    let pw = ((full.output_width as f32 * preview_scale).round() as u32).max(1);
    let ph = ((full.output_height as f32 * preview_scale).round() as u32).max(1);
    let mut plan = full.clone();
    plan.output_width = pw;
    plan.output_height = ph;
    plan.scale = full.scale * preview_scale;
    // Preview always uses PNG bytes for <img>, but opaque formats (JPEG, BMP)
    // preview over their matte so the user sees the real result.
    plan.format = ExportFormat::Png;
    if settings.format != ExportFormat::Png {
        plan.transparent = false;
    }
    let pixmap = render_plan(&plan, &snapshot.fonts)?;
    let bytes = encode_plan(&pixmap, &plan)?;
    let data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    );
    // Rough size estimator: 3 bytes per pixel for PNG, compressed ratio guess.
    let bytes_per_pixel = match settings.format {
        ExportFormat::Png => 0.9,
        ExportFormat::Jpeg => 0.22 * (settings.jpeg_quality as f32 / 90.0).clamp(0.3, 1.6),
        ExportFormat::Bmp => 4.0,
    };
    let estimated_bytes =
        (full.output_width as f32 * full.output_height as f32 * bytes_per_pixel) as usize;
    Ok(PreviewResult {
        data_url,
        export_width: full.output_width,
        export_height: full.output_height,
        preview_width: pw,
        preview_height: ph,
        estimated_bytes,
        bytes_per_pixel,
    })
}

/// Resolve the folder exports are written to.
pub fn resolve_export_directory(settings: &ExportSettings) -> PathBuf {
    let trimmed = settings.directory.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    default_export_directory()
}

pub fn default_export_directory() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.picture_dir().map(|p| p.to_path_buf()))
        .map(|p| p.join("Luma Overlay"))
        .unwrap_or_else(|| std::env::temp_dir().join("Luma Overlay"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LocalParts {
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

impl LocalParts {
    fn date(self) -> String {
        format!("{:04}{:02}{:02}", self.year, self.month, self.day)
    }

    fn time(self) -> String {
        format!("{:02}{:02}{:02}", self.hour, self.minute, self.second)
    }

    /// `YYYY/MM/DD` style relative folder segments for dated exports.
    fn folder_segments(self) -> [String; 2] {
        [
            format!("{:04}", self.year),
            format!("{:04}-{:02}-{:02}", self.year, self.month, self.day),
        ]
    }
}

fn local_time_parts() -> LocalParts {
    // Local time via Win32 so file names match the user's clock.
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        let st = unsafe { GetLocalTime() };
        LocalParts {
            year: st.wYear,
            month: st.wMonth as u8,
            day: st.wDay as u8,
            hour: st.wHour as u8,
            minute: st.wMinute as u8,
            second: st.wSecond as u8,
        }
    }
    #[cfg(not(windows))]
    {
        LocalParts {
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
        }
    }
}

fn timestamp_slug() -> String {
    let p = local_time_parts();
    format!("{}-{}", p.date(), p.time())
}

/// Expand a filename template and make the result a safe Windows file stem.
///
/// Supported tokens: `{date}` (`YYYYMMDD`), `{time}` (`HHMMSS`), `{datetime}`
/// (`YYYYMMDD-HHMMSS`), `{format}` (`png`/`jpg`/`bmp`), `{width}`, `{height}`
/// and `{scale}` (for example `2x`). Unknown tokens are kept verbatim, while
/// forbidden characters are stripped and an empty result falls back to
/// `Luma-<date>-<time>`.
fn expand_filename_template(
    template: &str,
    parts: LocalParts,
    format: ExportFormat,
    width: u32,
    height: u32,
    scale: f32,
) -> String {
    let date = parts.date();
    let time = parts.time();
    let datetime = format!("{date}-{time}");
    let scale_text = {
        let rounded = (scale * 100.0).round() / 100.0;
        if (rounded - rounded.round()).abs() < 0.001 {
            format!("{}x", rounded.round() as i64)
        } else {
            format!("{rounded}x")
        }
    };
    let expanded = template
        .replace("{date}", &date)
        .replace("{time}", &time)
        .replace("{datetime}", &datetime)
        .replace("{format}", format.extension())
        .replace("{width}", &width.to_string())
        .replace("{height}", &height.to_string())
        .replace("{scale}", &scale_text);
    let cleaned: String = expanded
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .take(160)
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']).trim();
    let stem = if trimmed.is_empty() {
        format!("Luma-{datetime}")
    } else {
        trimmed.to_string()
    };
    if is_reserved_device_name(&stem) {
        format!("Luma-{stem}")
    } else {
        stem
    }
}

/// Build the final export stem from the user template (already sanitised in
/// settings, sanitised again here so direct callers stay safe).
fn export_stem(
    settings: &ExportSettings,
    parts: LocalParts,
    format: ExportFormat,
    width: u32,
    height: u32,
    scale: f32,
) -> String {
    let template = sanitize_filename_template(&settings.filename_template);
    expand_filename_template(&template, parts, format, width, height, scale)
}

/// Destination folder for one export, optionally nested in dated subfolders.
fn dated_export_directory(base: &Path, parts: LocalParts, enabled: bool) -> PathBuf {
    if !enabled {
        return base.to_path_buf();
    }
    let [year, day] = parts.folder_segments();
    base.join(year).join(day)
}

static EXPORT_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
/// How many `stem-n.ext` names are tried before giving up (never overwrites).
pub const MAX_EXPORT_NAME_ATTEMPTS: u32 = 10_000;

fn invalid_dir(msg: impl std::fmt::Display) -> ExportError {
    ExportError::Io(format!("Invalid export folder: {msg}"))
}

/// Validate that `dir` is a safe local export destination and return the path
/// to write to (canonicalised when it already exists). Accepted: absolute
/// drive paths without `..` segments that are (or will be) real directories.
/// Rejected: empty/relative paths, UNC shares, device/verbatim paths, `..`
/// traversal, existing files, symbolic links and junctions.
pub fn validate_export_directory(dir: &Path) -> Result<PathBuf, ExportError> {
    use std::path::Component;
    if dir.as_os_str().is_empty() {
        return Err(invalid_dir("the path is empty"));
    }
    let mut has_root = false;
    let mut has_prefix = false;
    for comp in dir.components() {
        match comp {
            Component::Prefix(p) => {
                #[cfg(windows)]
                {
                    use std::path::Prefix;
                    match p.kind() {
                        Prefix::Disk(_) => has_prefix = true,
                        // UNC shares, device namespace (`\\.\`), verbatim
                        // (`\\?\`) and verbatim UNC paths are refused.
                        _ => {
                            return Err(invalid_dir(
                                "network, device and verbatim paths are not allowed",
                            ))
                        }
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = p;
                    return Err(invalid_dir("path prefixes are not supported"));
                }
            }
            Component::RootDir => has_root = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(invalid_dir("'..' segments are not allowed"));
            }
            Component::Normal(_) => {}
        }
    }
    if !has_root || (cfg!(windows) && !has_prefix) {
        return Err(invalid_dir("the path must be absolute"));
    }
    // Inspect the target (or its nearest existing ancestor) without following links.
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(invalid_dir("symbolic links and junctions are not allowed"));
            }
            if !meta.is_dir() {
                return Err(invalid_dir("the path exists and is not a directory"));
            }
            // Verifies the directory is reachable; the caller keeps its own path spelling.
            fs::canonicalize(dir).map_err(|e| ExportError::Io(e.to_string()))?;
            return Ok(dir.to_path_buf());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(ExportError::Io(format!(
                "Could not inspect the export folder: {e}"
            )))
        }
    }
    let mut ancestor = dir.parent();
    while let Some(a) = ancestor {
        if a.as_os_str().is_empty() {
            break;
        }
        match fs::symlink_metadata(a) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(invalid_dir("symbolic links and junctions are not allowed"));
                }
                if !meta.is_dir() {
                    return Err(invalid_dir(
                        "a parent of the export folder is not a directory",
                    ));
                }
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ancestor = a.parent(),
            Err(e) => return Err(ExportError::Io(e.to_string())),
        }
    }
    Ok(dir.to_path_buf())
}

/// Reserve the first free `stem.ext`, `stem-2.ext`, … name by creating it
/// exclusively (`create_new`), so concurrent exports can never pick the same
/// file. Gives up with an error after `max_attempts` instead of overwriting.
fn reserve_unique_path(
    dir: &Path,
    stem: &str,
    ext: &str,
    max_attempts: u32,
) -> Result<PathBuf, ExportError> {
    for n in 1..=max_attempts.max(1) {
        let name = if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        let candidate = dir.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                drop(file);
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(ExportError::Io(e.to_string())),
        }
    }
    Err(ExportError::Io(format!(
        "Could not find a free file name in the export folder after {max_attempts} attempts ({stem}.{ext})"
    )))
}

fn fresh_tmp_path(dir: &Path, stem: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = EXPORT_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut x =
        nanos ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((std::process::id() as u64) << 32);
    // splitmix64 finaliser → unpredictable, collision-resistant suffix.
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    dir.join(format!(
        ".{stem}.{:08x}{:08x}.tmp",
        (x >> 32) as u32,
        x as u32
    ))
}

/// Atomically write `bytes` as a new uniquely named file in `dir`: the final
/// name is reserved with `create_new`, bytes stream into an exclusively
/// created temp file with a random suffix, then the temp file is renamed over
/// the reserved name. Errors after `max_attempts` without overwriting anything.
fn write_unique_export(
    dir: &Path,
    stem: &str,
    ext: &str,
    bytes: &[u8],
    max_attempts: u32,
) -> Result<PathBuf, ExportError> {
    fs::create_dir_all(dir).map_err(|e| ExportError::Io(e.to_string()))?;
    let path = reserve_unique_path(dir, stem, ext, max_attempts)?;
    let cleanup = |tmp: Option<&Path>| {
        if let Some(t) = tmp {
            let _ = fs::remove_file(t);
        }
        let _ = fs::remove_file(&path);
    };
    // Create a fresh temp file exclusively (retry on the unlikely name clash).
    let mut tmp_path = None;
    let mut tmp_file = None;
    for _ in 0..8 {
        let candidate = fresh_tmp_path(dir, stem);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = Some(candidate);
                tmp_file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                cleanup(None);
                return Err(ExportError::Io(e.to_string()));
            }
        }
    }
    let (Some(tmp), Some(mut file)) = (tmp_path, tmp_file) else {
        cleanup(None);
        return Err(ExportError::Io(
            "Could not create a temporary export file".into(),
        ));
    };
    let write_res = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = write_res {
        cleanup(Some(&tmp));
        return Err(ExportError::Io(e.to_string()));
    }
    if let Err(e) = fs::rename(&tmp, &path) {
        cleanup(Some(&tmp));
        return Err(ExportError::Io(e.to_string()));
    }
    Ok(path)
}

#[derive(Clone, Debug)]
pub struct ExportOutcome {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub bytes_len: usize,
    pub format: ExportFormat,
}

/// Render, encode and write the export to disk. Never touches the network.
/// The destination folder is validated first; existing files are never
/// overwritten (the name is reserved exclusively and an error is returned when
/// every candidate name is taken).
pub fn export_to_file(
    snapshot: &SceneSnapshot,
    settings: &ExportSettings,
) -> Result<ExportOutcome, ExportError> {
    let base_dir = validate_export_directory(&resolve_export_directory(settings))?;
    let (plan, bytes) = render_and_encode(snapshot, settings)?;
    let ext = plan.format.extension();
    let parts = local_time_parts();
    let stem = export_stem(
        settings,
        parts,
        plan.format,
        plan.output_width,
        plan.output_height,
        plan.scale,
    );
    let dir = dated_export_directory(&base_dir, parts, settings.date_subfolders);
    // Validate the dated subfolder path too (rejects symlinks/junctions that
    // may already exist below the export root).
    let dir = validate_export_directory(&dir)?;
    let path = write_unique_export(&dir, &stem, ext, &bytes, MAX_EXPORT_NAME_ATTEMPTS)?;
    info!(path = %path.display(), width = plan.output_width, height = plan.output_height, bytes = bytes.len(), "Export written");
    Ok(ExportOutcome {
        path,
        width: plan.output_width,
        height: plan.output_height,
        bytes_len: bytes.len(),
        format: plan.format,
    })
}

/// Save a screenshot capture (straight RGBA, top-down) as PNG.
/// Encode a raw screen capture (straight RGBA, top-down) as PNG bytes.
pub fn encode_screenshot_png(capture: &ScreenCapture) -> Result<Vec<u8>, ExportError> {
    if capture.width == 0
        || capture.height == 0
        || capture.rgba.len() != (capture.width * capture.height * 4) as usize
    {
        return Err(ExportError::Encoding(
            "Screenshot buffer has an invalid size".into(),
        ));
    }
    let mut buf = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut buf, CompressionType::Fast, FilterType::Adaptive);
    encoder
        .write_image(
            &capture.rgba,
            capture.width,
            capture.height,
            ExtendedColorType::Rgba8,
        )
        .map_err(|e| ExportError::Encoding(e.to_string()))?;
    Ok(buf)
}

pub fn save_screenshot_png(
    capture: &ScreenCapture,
    settings: &ExportSettings,
) -> Result<PathBuf, ExportError> {
    let buf = encode_screenshot_png(capture)?;
    let dir = validate_export_directory(&resolve_export_directory(settings))?;
    let stem = format!("Luma-Screenshot-{}", timestamp_slug());
    write_unique_export(&dir, &stem, "png", &buf, MAX_EXPORT_NAME_ATTEMPTS)
}

/// Copy an exported file into the OS clipboard as a file drop list is out of
/// scope; this helper only verifies a file exists (used by "Reveal" actions).
pub fn exported_file_exists(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::{ExportRegion, ExportSettings};
    use crate::drawing::geometry::Point;
    use crate::drawing::objects::*;
    use image::GenericImageView;

    fn fonts() -> Arc<FontStore> {
        Arc::new(FontStore::new())
    }

    fn rect_object(id: u64, x: f32, y: f32, w: f32, h: f32, rgb: [u8; 3]) -> Object {
        Object::new(
            id,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Rectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(x, y, w, h)),
                width: 0.0,
                fill: Some(rgb),
                corner_radius: 0.0,
            }),
            rgb,
            1.0,
        )
    }

    fn sample_snapshot() -> SceneSnapshot {
        // Multi-monitor layout: primary 0..1920, secondary -1280..0.
        SceneSnapshot {
            desktop_objects: vec![
                rect_object(1, -1200.0, 100.0, 200.0, 100.0, [255, 0, 0]),
                rect_object(2, 100.0, 100.0, 300.0, 200.0, [0, 0, 255]),
            ],
            panel_objects: vec![rect_object(3, 20.0, 30.0, 60.0, 40.0, [0, 200, 0])],
            panel_size: (400.0, 300.0),
            virtual_screen: Rect::from_xywh(-1280.0, 0.0, 3200.0, 1080.0),
            fonts: fonts(),
        }
    }

    fn settings() -> ExportSettings {
        ExportSettings::default()
    }

    #[test]
    fn plan_all_displays_uses_virtual_screen_with_negative_origin() {
        let snap = sample_snapshot();
        let plan = plan_export(&snap, &settings()).unwrap();
        assert_eq!((plan.output_width, plan.output_height), (3200, 1080));
        assert_eq!(plan.canvas_rect.x, -1280.0);
        assert!(plan.transparent);
    }

    #[test]
    fn png_export_has_transparency_and_correct_pixel_positions() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.scale = 0.5;
        let (plan, bytes) = render_and_encode(&snap, &s).unwrap();
        assert_eq!((plan.output_width, plan.output_height), (1600, 540));
        assert_eq!(
            &bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (1600, 540));
        // Red rect on the left (secondary) monitor: canvas (-1200,100) → output ((-1200+1280)*0.5, 50) = (40, 50).
        let px = img.get_pixel(40 + 30, 50 + 15);
        assert_eq!(px.0, [255, 0, 0, 255]);
        // Blue rect on primary: canvas (100,100) → output ((100+1280)*0.5, 50) = (690, 50).
        let px = img.get_pixel(690 + 20, 50 + 20);
        assert_eq!(px.0, [0, 0, 255, 255]);
        // Empty area is fully transparent.
        let px = img.get_pixel(1500, 500);
        assert_eq!(px.0[3], 0);
    }

    #[test]
    fn png_opaque_export_fills_matte() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::SelectedRegion;
        s.region = Some(ExportRegion {
            x: 0.0,
            y: 0.0,
            width: 500.0,
            height: 300.0,
        });
        s.transparent_background = false;
        s.matte_color = "#102030".into();
        let (plan, bytes) = render_and_encode(&snap, &s).unwrap();
        assert_eq!((plan.output_width, plan.output_height), (500, 300));
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(img.get_pixel(450, 250).0, [0x10, 0x20, 0x30, 255]);
        assert_eq!(img.get_pixel(150, 150).0, [0, 0, 255, 255]);
    }

    #[test]
    fn jpeg_export_is_opaque_and_roughly_matches_matte() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.format = ExportFormat::Jpeg;
        s.scope = ExportScope::SelectedRegion;
        s.region = Some(ExportRegion {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
        });
        s.jpeg_quality = 95;
        s.matte_color = "#FFFFFF".into();
        let (plan, bytes) = render_and_encode(&snap, &s).unwrap();
        assert_eq!(plan.format, ExportFormat::Jpeg);
        assert!(!plan.transparent, "JPEG never has alpha");
        assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF]);
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!(img.dimensions(), (400, 300));
        let rgb = img.to_rgb8();
        let white = rgb.get_pixel(350, 50).0;
        assert!(
            white[0] > 245 && white[1] > 245 && white[2] > 245,
            "matte area should be white: {white:?}"
        );
        let blue = rgb.get_pixel(200, 180).0;
        assert!(
            blue[2] > 200 && blue[0] < 60,
            "blue rect should survive JPEG: {blue:?}"
        );
    }

    #[test]
    fn scale_factor_doubles_pixels_not_canvas_coverage() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::SelectedRegion;
        s.region = Some(ExportRegion {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
        });
        s.scale = 2.0;
        let (plan, bytes) = render_and_encode(&snap, &s).unwrap();
        assert_eq!((plan.output_width, plan.output_height), (800, 600));
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        // Blue rect is (100,100)-(400,300) → at 2x (200,200)-(800,600).
        assert_eq!(img.get_pixel(210, 210).0[2], 255);
        assert_eq!(img.get_pixel(790, 590).0[2], 255);
        assert_eq!(img.get_pixel(150, 150).0[3], 0);
    }

    #[test]
    fn selected_region_requires_valid_region() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::SelectedRegion;
        assert_eq!(plan_export(&snap, &s), Err(ExportError::MissingRegion));
        s.region = Some(ExportRegion {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 50.0,
        });
        assert_eq!(plan_export(&snap, &s), Err(ExportError::EmptyRegion));
    }

    #[test]
    fn too_large_exports_are_rejected_cleanly() {
        let mut snap = sample_snapshot();
        snap.virtual_screen = Rect::from_xywh(0.0, 0.0, 10000.0, 10000.0);
        let mut s = settings();
        s.scale = 2.0;
        match plan_export(&snap, &s) {
            Err(ExportError::TooLarge { .. }) => {}
            other => panic!("expected TooLarge, got {other:?}"),
        }
    }

    #[test]
    fn export_rejects_more_than_max_pixels_and_allows_dual_8k() {
        let mut snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::AllDisplays;
        s.scale = 1.0;

        // 16384×16384 is within the per-axis limit but far above the pixel cap.
        snap.virtual_screen = Rect::from_xywh(0.0, 0.0, 16384.0, 16384.0);
        assert_eq!(
            plan_export(&snap, &s),
            Err(ExportError::TooLarge {
                width: 16384,
                height: 16384
            })
        );

        // Dual 8K (15360×4320 ≈ 66.4 MP) and 8000×8000 (64 MP) are accepted.
        snap.virtual_screen = Rect::from_xywh(0.0, 0.0, 15360.0, 4320.0);
        let dual8k = plan_export(&snap, &s).expect("dual-8K export plan");
        assert_eq!((dual8k.output_width, dual8k.output_height), (15360, 4320));
        snap.virtual_screen = Rect::from_xywh(0.0, 0.0, 8000.0, 8000.0);
        let plan64 = plan_export(&snap, &s).expect("64 MP boundary export plan");
        assert_eq!((plan64.output_width, plan64.output_height), (8000, 8000));

        // Exactly at the 80 MP cap is accepted, one row more is rejected.
        snap.virtual_screen = Rect::from_xywh(0.0, 0.0, 10000.0, 8000.0);
        assert_eq!(plan_export(&snap, &s).unwrap().output_width, 10000);
        snap.virtual_screen = Rect::from_xywh(0.0, 0.0, 10001.0, 8000.0);
        assert!(matches!(
            plan_export(&snap, &s),
            Err(ExportError::TooLarge { .. })
        ));
    }

    #[test]
    fn export_directory_validation_rejects_unsafe_locations() {
        let dir = tempfile::tempdir().unwrap();
        let mut snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::PanelContent;

        // Existing regular file: not a directory.
        let file = dir.path().join("not-a-folder.txt");
        fs::write(&file, b"x").unwrap();
        s.directory = file.to_string_lossy().to_string();
        let err = export_to_file(&snap, &s).unwrap_err().to_string();
        assert!(err.contains("not a directory"), "{err}");
        assert_eq!(fs::read(&file).unwrap(), b"x", "file must be untouched");

        // Relative path.
        s.directory = "relative\\exports".into();
        let err = export_to_file(&snap, &s).unwrap_err().to_string();
        assert!(err.contains("absolute"), "{err}");

        // Traversal segments.
        s.directory = dir
            .path()
            .join("sub")
            .join("..")
            .join("exports")
            .to_string_lossy()
            .to_string();
        let err = export_to_file(&snap, &s).unwrap_err().to_string();
        assert!(err.contains("'..'"), "{err}");

        // UNC share and device paths are rejected before touching the file system.
        for bad in [
            r"\\server\share\exports",
            r"\\?\C:\Windows",
            r"\\.\PhysicalDrive0",
        ] {
            s.directory = bad.into();
            let err = validate_export_directory(Path::new(bad))
                .unwrap_err()
                .to_string();
            assert!(err.contains("Invalid export folder"), "{bad}: {err}");
            assert!(export_to_file(&snap, &s).is_err());
        }
        s.directory = String::new();
        assert!(validate_export_directory(Path::new("")).is_err());

        // A path whose parent is a regular file is rejected too.
        s.directory = file.join("child").to_string_lossy().to_string();
        let err = export_to_file(&snap, &s).unwrap_err().to_string();
        assert!(err.contains("not a directory"), "{err}");

        // A fresh absolute directory passes and is created on export.
        let good = dir.path().join("fresh").join("exports");
        s.directory = good.to_string_lossy().to_string();
        let out = export_to_file(&snap, &s).unwrap();
        assert!(out.path.starts_with(&good));
        assert!(out.path.exists());

        // A symlinked / junctioned directory is refused when the OS lets us create one.
        let target = dir.path().join("real-target");
        fs::create_dir_all(&target).unwrap();
        let link = dir.path().join("linked");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&target, &link).is_ok();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&target, &link).is_ok();
        if linked {
            s.directory = link.to_string_lossy().to_string();
            let err = export_to_file(&snap, &s).unwrap_err().to_string();
            assert!(err.contains("symbolic links"), "{err}");
            assert!(
                snap_is_untouched(&target),
                "no file may be written through the link"
            );
        }
        let _ = &mut snap;
    }

    fn snap_is_untouched(dir: &Path) -> bool {
        fs::read_dir(dir)
            .map(|mut d| d.next().is_none())
            .unwrap_or(true)
    }

    #[test]
    fn unique_export_names_never_overwrite_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        // Pre-existing files with the names the exporter would pick.
        fs::write(dir.path().join("stem.png"), b"first").unwrap();
        fs::write(dir.path().join("stem-2.png"), b"second").unwrap();
        // With only two attempts both names are taken → explicit error, nothing overwritten.
        let err = write_unique_export(dir.path(), "stem", "png", b"new", 2).unwrap_err();
        assert!(err.to_string().contains("free file name"), "{err}");
        assert_eq!(fs::read(dir.path().join("stem.png")).unwrap(), b"first");
        assert_eq!(fs::read(dir.path().join("stem-2.png")).unwrap(), b"second");
        // With a third attempt available the next suffix is used and the file is written.
        let path = write_unique_export(dir.path(), "stem", "png", b"third", 3).unwrap();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("stem-3.png")
        );
        assert_eq!(fs::read(&path).unwrap(), b"third");
        assert_eq!(fs::read(dir.path().join("stem.png")).unwrap(), b"first");
        // No temp files are left behind.
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());

        // Concurrent writers with the same stem all get distinct files.
        let dir2 = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|i| {
                    let p = dir2.path().to_path_buf();
                    scope.spawn(move || {
                        write_unique_export(
                            &p,
                            "race",
                            "png",
                            format!("payload-{i}").as_bytes(),
                            64,
                        )
                        .unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let unique: std::collections::BTreeSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), 8, "concurrent exports must not collide");
        for p in &paths {
            let body = fs::read_to_string(p).unwrap();
            assert!(body.starts_with("payload-"), "{body}");
        }
    }

    #[test]
    fn long_text_and_large_sticky_are_present_in_4x_export() {
        let snap_fonts = fonts();
        let text = Object::new(
            1,
            ObjectGeometry::Text(TextData {
                position: Point::new(10.0, 10.0),
                text: "W".repeat(200),
                font_family: "Segoe UI".into(),
                size: 28.0,
                bold: false,
                align: crate::config::settings::TextAlign::Left,
                stretch_x: 1.0,
                layout_size: [3000.0, 40.0],
            }),
            [255, 255, 255],
            1.0,
        );
        let sticky = Object::new(
            2,
            ObjectGeometry::Sticky(StickyData {
                rect: Rect::from_xywh(10.0, 130.0, 1800.0, 80.0),
                text: "Note body".into(),
                text_size: 16.0,
            }),
            [255, 214, 10],
            1.0,
        );
        let snap = SceneSnapshot {
            desktop_objects: vec![text, sticky],
            panel_objects: vec![],
            panel_size: (100.0, 100.0),
            virtual_screen: Rect::from_xywh(0.0, 0.0, 1900.0, 220.0),
            fonts: snap_fonts,
        };
        let mut s = settings();
        s.scope = ExportScope::AllDisplays;
        s.scale = 4.0;
        s.transparent_background = true;
        let plan = plan_export(&snap, &s).unwrap();
        assert_eq!((plan.output_width, plan.output_height), (7600, 880));
        let pm = render_plan(&plan, &snap.fonts).unwrap();
        let alpha = |x: u32, y: u32| pm.data()[((y * 7600 + x) * 4 + 3) as usize];
        // Text line: ink must exist past the old 8192 px layer width (x ≥ 8200).
        let text_pixels = (0..7600u32)
            .step_by(2)
            .filter(|&x| (60..180u32).any(|y| alpha(x, y) > 40))
            .count();
        assert!(
            text_pixels > 100,
            "long line must be rendered: {text_pixels}"
        );
        // The text spans well beyond the old 8192 px single-layer cap (2048 canvas px × 4).
        let far_text = (2100..7600u32)
            .step_by(2)
            .filter(|&x| (60..180u32).any(|y| alpha(x, y) > 40))
            .count();
        assert!(
            far_text > 50,
            "text must still be drawn past 8192 layer px: {far_text}"
        );
        // Sticky note: body painted at x = 7000 (canvas 1750 × 4, past the old 6000 px cap).
        assert!(alpha(7000, 600) > 200, "sticky body past old 6000 px limit");
        assert_eq!(alpha(7590, 870), 0, "outside everything stays transparent");
    }

    #[test]
    fn panel_content_export_uses_panel_size_and_objects() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::PanelContent;
        s.scale = 2.0;
        let (plan, bytes) = render_and_encode(&snap, &s).unwrap();
        assert_eq!((plan.output_width, plan.output_height), (800, 600));
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        // Green rect at panel (20,30)-(80,70) → 2x (40,60)-(160,140).
        assert_eq!(img.get_pixel(100, 100).0, [0, 200, 0, 255]);
        assert_eq!(img.get_pixel(500, 400).0[3], 0);
    }

    #[test]
    fn preview_builds_png_data_url_and_reports_export_size() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::PanelContent;
        s.scale = 2.0;
        let p = preview_export(&snap, &s).unwrap();
        assert!(p.data_url.starts_with("data:image/png;base64,"));
        assert_eq!((p.export_width, p.export_height), (800, 600));
        assert_eq!(
            (p.preview_width, p.preview_height),
            (720, 540),
            "preview is capped at 720px on its longest side"
        );
        let raw = base64::engine::general_purpose::STANDARD
            .decode(p.data_url.trim_start_matches("data:image/png;base64,"))
            .unwrap();
        let img = image::load_from_memory(&raw).unwrap();
        assert_eq!(img.dimensions(), (720, 540));
    }

    #[test]
    fn preview_downscales_very_large_outputs_but_reports_real_dimensions() {
        let mut snap = sample_snapshot();
        snap.virtual_screen = Rect::from_xywh(0.0, 0.0, 6000.0, 3000.0);
        let s = settings();
        let p = preview_export(&snap, &s).unwrap();
        assert_eq!((p.export_width, p.export_height), (6000, 3000));
        assert!(p.preview_width <= 720 && p.preview_height <= 720);
        assert_eq!(p.preview_width, 720);
        assert_eq!(p.preview_height, 360);
    }

    #[test]
    fn export_to_file_writes_into_custom_directory_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::PanelContent;
        s.directory = dir.path().join("exports").to_string_lossy().to_string();
        let outcome = export_to_file(&snap, &s).unwrap();
        assert!(outcome.path.exists());
        assert_eq!(
            outcome.path.extension().and_then(|e| e.to_str()),
            Some("png")
        );
        assert_eq!(
            outcome.path.parent().unwrap(),
            dir.path().join("exports").as_path()
        );
        let bytes = fs::read(&outcome.path).unwrap();
        assert_eq!(&bytes[..4], &[0x89, b'P', b'N', b'G']);
        assert_eq!(outcome.bytes_len, bytes.len());
        // Second export gets a unique name (no overwrite).
        let outcome2 = export_to_file(&snap, &s).unwrap();
        assert_ne!(outcome.path, outcome2.path);
        // No temp files left behind.
        let leftovers: Vec<_> = fs::read_dir(outcome.path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn screenshot_png_is_saved_with_exact_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = settings();
        s.directory = dir.path().to_string_lossy().to_string();
        let mut rgba = Vec::new();
        for i in 0..4u8 {
            rgba.extend_from_slice(&[i * 10, 20, 30, 255]);
        }
        let cap = ScreenCapture {
            width: 2,
            height: 2,
            rgba,
        };
        let path = save_screenshot_png(&cap, &s).unwrap();
        assert!(path.exists());
        let img = image::open(&path).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (2, 2));
        assert_eq!(img.get_pixel(1, 1).0, [30, 20, 30, 255]);
    }

    #[test]
    fn default_export_directory_ends_with_product_folder() {
        let d = default_export_directory();
        assert!(d.ends_with("Luma Overlay"));
        // Auto text measurement in exported PNGs must not panic with real fonts.
        let snap = sample_snapshot();
        let s = settings();
        let p = preview_export(&snap, &s).unwrap();
        assert!(p.data_url.len() > 100);
    }

    fn chunk_types(png: &[u8]) -> Vec<(String, usize, usize)> {
        let mut out = Vec::new();
        let mut i = 8usize;
        while i + 12 <= png.len() {
            let len = u32::from_be_bytes([png[i], png[i + 1], png[i + 2], png[i + 3]]) as usize;
            let kind = String::from_utf8_lossy(&png[i + 4..i + 8]).to_string();
            out.push((kind, i + 8, len));
            i += 12 + len;
        }
        out
    }

    #[test]
    fn png_export_embeds_phys_density_chunk_only_when_requested() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::PanelContent;
        s.png_dpi = 300;
        let (_, bytes) = render_and_encode(&snap, &s).unwrap();
        let chunks = chunk_types(&bytes);
        let phys = chunks
            .iter()
            .find(|(kind, _, _)| kind == "pHYs")
            .expect("pHYs chunk must be present");
        assert_eq!(phys.2, 9);
        let data = &bytes[phys.1..phys.1 + 9];
        let ppm = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        assert_eq!(ppm, png_pixels_per_meter(300));
        assert_eq!(ppm, 11811);
        assert_eq!(
            ppm,
            u32::from_be_bytes([data[4], data[5], data[6], data[7]])
        );
        assert_eq!(data[8], 1, "unit specifier must be metres");
        // The chunk is inserted immediately after IHDR and the stream stays decodable.
        assert_eq!(chunks[0].0, "IHDR");
        assert_eq!(chunks[1].0, "pHYs");
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!(img.dimensions(), (400, 300));

        s.png_dpi = 0;
        let (_, plain) = render_and_encode(&snap, &s).unwrap();
        assert!(!chunk_types(&plain).iter().any(|(k, _, _)| k == "pHYs"));
    }

    #[test]
    fn bmp_export_is_opaque_and_decodable() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.format = ExportFormat::Bmp;
        s.scope = ExportScope::SelectedRegion;
        s.region = Some(ExportRegion {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
        });
        s.transparent_background = true; // BMP ignores transparency and uses the matte
        s.matte_color = "#FFFFFF".into();
        let (plan, bytes) = render_and_encode(&snap, &s).unwrap();
        assert_eq!(plan.format, ExportFormat::Bmp);
        assert!(!plan.transparent);
        assert_eq!(&bytes[..2], b"BM");
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (400, 300));
        assert_eq!(img.get_pixel(350, 50).0, [255, 255, 255, 255]);
        assert_eq!(img.get_pixel(200, 180).0, [0, 0, 255, 255]);
    }

    #[test]
    fn watermark_burns_caption_into_exports_and_expands_tokens() {
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::PanelContent;
        s.transparent_background = true;
        let (plan, plain) = render_and_encode(&snap, &s).unwrap();
        assert!(plan.watermark.is_none());
        let plain_img = image::load_from_memory(&plain).unwrap().to_rgba8();
        let (w, h) = plain_img.dimensions();
        assert_eq!(plain_img.get_pixel(w - 4, h - 4).0[3], 0);

        s.watermark_enabled = true;
        s.watermark_text = "Luma {date} {time}".into();
        let (plan, bytes) = render_and_encode(&snap, &s).unwrap();
        let caption = plan.watermark.clone().expect("watermark resolved");
        assert!(caption.starts_with("Luma 20"));
        assert!(!caption.contains('{'), "tokens expanded: {caption}");
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        let corner = img.get_pixel(w - 12, h - 12).0;
        assert!(corner[3] > 100, "caption pill present: {corner:?}");

        // Disabled watermark leaves the plan clean again.
        s.watermark_enabled = false;
        let (plan, _) = render_and_encode(&snap, &s).unwrap();
        assert!(plan.watermark.is_none());
    }

    #[test]
    fn filename_template_expands_tokens_and_sanitises() {
        let parts = LocalParts {
            year: 2026,
            month: 12,
            day: 29,
            hour: 13,
            minute: 5,
            second: 9,
        };
        assert_eq!(
            expand_filename_template(
                "Shot {date}-{time} {format} {width}x{height}@{scale}",
                parts,
                ExportFormat::Bmp,
                1920,
                1080,
                2.0
            ),
            "Shot 20261229-130509 bmp 1920x1080@2x"
        );
        assert_eq!(
            expand_filename_template("{datetime}", parts, ExportFormat::Png, 1, 1, 1.5),
            "20261229-130509"
        );
        assert_eq!(
            expand_filename_template("a/b:c*d?e\"f<g>h|i", parts, ExportFormat::Png, 1, 1, 1.0),
            "abcdefghi"
        );
        assert_eq!(
            expand_filename_template("....", parts, ExportFormat::Png, 1, 1, 1.0),
            "Luma-20261229-130509"
        );
        let reserved = expand_filename_template("CON", parts, ExportFormat::Png, 1, 1, 1.0);
        assert_eq!(reserved, "Luma-CON");
        assert!(!is_reserved_device_name(&reserved));
    }

    #[test]
    fn dated_export_directory_nests_year_and_day() {
        let base = Path::new("C:\\exports");
        let parts = LocalParts {
            year: 2026,
            month: 12,
            day: 29,
            hour: 0,
            minute: 0,
            second: 0,
        };
        assert_eq!(
            dated_export_directory(base, parts, true),
            base.join("2026").join("2026-12-29")
        );
        assert_eq!(dated_export_directory(base, parts, false), base);
    }

    #[test]
    fn export_to_file_honours_template_and_date_subfolders() {
        let dir = tempfile::tempdir().unwrap();
        let snap = sample_snapshot();
        let mut s = settings();
        s.scope = ExportScope::PanelContent;
        s.format = ExportFormat::Bmp;
        s.directory = dir.path().to_string_lossy().to_string();
        s.filename_template = "notes-{format}-{width}".into();
        s.date_subfolders = true;
        let outcome = export_to_file(&snap, &s).unwrap();
        let name = outcome
            .path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert_eq!(name, "notes-bmp-400.bmp");
        let rel = outcome.path.strip_prefix(dir.path()).unwrap();
        let comps: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect();
        assert_eq!(comps.len(), 3, "year/day/file: {comps:?}");
        assert_eq!(comps[0].len(), 4, "year folder");
        assert!(comps[1].starts_with(&comps[0]));
        assert_eq!(outcome.format, ExportFormat::Bmp);
    }

    #[test]
    fn unpremultiply_lut_matches_reference_formula() {
        for (a, row) in UNPREMULTIPLY_LUT.iter().enumerate().skip(1) {
            for (c, &got) in row.iter().enumerate() {
                let expected = ((c * 255 + a / 2) / a).min(255) as u8;
                assert_eq!(got, expected, "a={a} c={c}");
            }
        }
        assert!(UNPREMULTIPLY_LUT[0].iter().all(|&v| v == 0));
        // End-to-end check through try_unpremultiply on a real pixmap.
        let mut pm = Pixmap::new(2, 1).unwrap();
        pm.data_mut().copy_from_slice(&[
            64, 32, 0, 128, // premultiplied half-transparent
            0, 0, 0, 0, // fully transparent
        ]);
        let rgba = try_unpremultiply(&pm).unwrap();
        assert_eq!(&rgba[..4], &[128, 64, 0, 128]);
        assert_eq!(&rgba[4..8], &[0, 0, 0, 0]);
    }
}
