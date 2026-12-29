//! Inserted raster images: validation, PNG/base64 transcoding and a bounded
//! decoded-pixmap cache used by the renderer.
//!
//! Images are stored inside the scene as self-contained base64 payloads so
//! `.luma` sessions, undo snapshots and copy/paste all work without external
//! files. Everything here is deterministic, allocation-capped and free of
//! Win32 dependencies so it can be unit-tested off-screen.

use super::cache::WeightedLru;
use super::limits::{MAX_IMAGE_BASE64_BYTES, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS};
use base64::Engine as _;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use std::cell::RefCell;
use std::sync::Arc;
use tiny_skia::{IntSize, Pixmap};

/// Hard cap on the decoded-image cache (bytes of premultiplied RGBA pixels).
const IMAGE_CACHE_BYTES: usize = 48 * 1024 * 1024;
const IMAGE_CACHE_ENTRIES: usize = 24;

type ImageKey = (u64, u32, u32);

thread_local! {
    static IMAGE_CACHE: RefCell<WeightedLru<ImageKey, Arc<Pixmap>>> =
        RefCell::new(WeightedLru::new(IMAGE_CACHE_BYTES, IMAGE_CACHE_ENTRIES));
}

/// Fast non-cryptographic hash over the base64 payload. Used only as a cache
/// key together with the declared dimensions; never for security decisions.
pub fn fast_hash(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        let v = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        h ^= h >> 29;
    }
    for &b in chunks.remainder() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^ (bytes.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// True when the declared dimensions and base64 payload length are within the
/// image limits. Does not decode the payload.
pub fn payload_within_limits(data: &str, width: u32, height: u32) -> bool {
    if width == 0
        || height == 0
        || width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || (width as u64).saturating_mul(height as u64) > MAX_IMAGE_PIXELS
    {
        return false;
    }
    !data.is_empty() && data.len() <= MAX_IMAGE_BASE64_BYTES
}

/// Validate the metadata of a serialized image object without decoding it:
/// limits, base64 syntax and a plausible image signature. Used by session
/// validation/sanitisation so malformed payloads are rejected cheaply.
pub fn validate_payload(data: &str, width: u32, height: u32) -> Result<(), String> {
    if !payload_within_limits(data, width, height) {
        return Err("Image exceeds the size limits".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|_| "Image payload is not valid base64".to_string())?;
    if bytes.len() < 8 {
        return Err("Image payload is too short".into());
    }
    // PNG, JPEG or BMP signature.
    let png = bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let jpeg = bytes.starts_with(&[0xFF, 0xD8, 0xFF]);
    let bmp = bytes.starts_with(b"BM");
    if !(png || jpeg || bmp) {
        return Err("Image payload is not a PNG, JPEG or BMP file".into());
    }
    Ok(())
}

fn check_dimensions(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 {
        return Err("The image is empty".into());
    }
    if w > MAX_IMAGE_DIMENSION
        || h > MAX_IMAGE_DIMENSION
        || (w as u64).saturating_mul(h as u64) > MAX_IMAGE_PIXELS
    {
        return Err(format!(
            "The image is too large ({w}×{h}); the limit is {MAX_IMAGE_DIMENSION}×{MAX_IMAGE_DIMENSION}"
        ));
    }
    Ok(())
}

/// Decode straight RGBA pixels into a premultiplied tiny-skia pixmap.
fn rgba_to_pixmap(img: &image::RgbaImage) -> Result<Arc<Pixmap>, String> {
    let (w, h) = img.dimensions();
    let mut premul = vec![0u8; (w as usize) * (h as usize) * 4];
    for (src, dst) in img.as_raw().chunks_exact(4).zip(premul.chunks_exact_mut(4)) {
        let a = src[3] as u32;
        dst[0] = ((src[0] as u32 * a + 127) / 255) as u8;
        dst[1] = ((src[1] as u32 * a + 127) / 255) as u8;
        dst[2] = ((src[2] as u32 * a + 127) / 255) as u8;
        dst[3] = src[3];
    }
    let size = IntSize::from_wh(w, h).ok_or_else(|| "The image is too large".to_string())?;
    Pixmap::from_vec(premul, size)
        .map(Arc::new)
        .ok_or_else(|| "Could not allocate the image surface".to_string())
}

/// Decode PNG/JPEG/BMP bytes into a premultiplied tiny-skia pixmap, enforcing
/// the dimension and pixel limits after decoding.
pub fn decode_bytes_to_pixmap(bytes: &[u8]) -> Result<Arc<Pixmap>, String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("Could not decode the image: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    check_dimensions(w, h)?;
    rgba_to_pixmap(&img)
}

/// Decode PNG/JPEG/BMP bytes into straight RGBA pixels, enforcing the image
/// dimension limits.
pub fn decode_bytes_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("Could not decode the image: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    check_dimensions(w, h)?;
    Ok((w, h, img.into_raw()))
}

/// Normalize arbitrary PNG/JPEG/BMP bytes into a validated base64 PNG payload
/// and its natural dimensions. Returns a user-facing error on unsupported or
/// oversized images.
pub fn normalize_image_bytes(bytes: &[u8]) -> Result<(String, u32, u32), String> {
    if bytes.is_empty() {
        return Err("The image file is empty".into());
    }
    // Bound the raw input before decoding (decoded limits are checked after).
    if bytes.len() > MAX_IMAGE_BASE64_BYTES {
        return Err("The image file is too large".into());
    }
    let (w, h, rgba) = decode_bytes_rgba(bytes)?;
    let img = image::RgbaImage::from_raw(w, h, rgba)
        .ok_or_else(|| "Could not decode the image".to_string())?;
    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Default, FilterType::Adaptive);
    encoder
        .write_image(img.as_raw(), w, h, ExtendedColorType::Rgba8)
        .map_err(|e| format!("Could not encode the image: {e}"))?;
    let data = base64::engine::general_purpose::STANDARD.encode(&out);
    if data.len() > MAX_IMAGE_BASE64_BYTES {
        return Err("The image is too large to embed".into());
    }
    Ok((data, w, h))
}

/// Convert opaque straight RGBA (for example a clipboard bitmap) into a
/// validated base64 PNG payload.
pub fn rgba_to_png_base64(width: u32, height: u32, rgba: &[u8]) -> Result<String, String> {
    check_dimensions(width, height)?;
    if rgba.len() != (width as usize) * (height as usize) * 4 {
        return Err("Invalid image buffer".into());
    }
    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
    encoder
        .write_image(rgba, width, height, ExtendedColorType::Rgba8)
        .map_err(|e| format!("Could not encode the image: {e}"))?;
    let data = base64::engine::general_purpose::STANDARD.encode(&out);
    if data.len() > MAX_IMAGE_BASE64_BYTES {
        return Err("The image is too large to embed".into());
    }
    Ok(data)
}

/// Decode a stored image payload into a premultiplied pixmap, cached by content
/// hash and dimensions so repeated frames never re-decode the same image.
pub fn cached_pixmap(data: &str, width: u32, height: u32) -> Option<Arc<Pixmap>> {
    if !payload_within_limits(data, width, height) {
        return None;
    }
    let key: ImageKey = (fast_hash(data.as_bytes()), width, height);
    if let Some(hit) = IMAGE_CACHE.with(|c| c.borrow_mut().get(&key)) {
        return Some(hit);
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .ok()?;
    let pixmap = decode_bytes_to_pixmap(&bytes).ok()?;
    if pixmap.width() != width || pixmap.height() != height {
        // A payload whose real dimensions disagree with the stored metadata is
        // still rendered using its real pixel size via the returning caller.
        return Some(pixmap);
    }
    let weight = pixmap.data().len();
    IMAGE_CACHE.with(|c| c.borrow_mut().insert(key, pixmap.clone(), weight));
    Some(pixmap)
}

/// Trim the decoded-image cache to its configured budget (called with the
/// other render caches on memory pressure / settings changes).
pub fn trim_image_cache() {
    IMAGE_CACHE.with(|c| {
        c.borrow_mut()
            .set_budget(IMAGE_CACHE_BYTES, IMAGE_CACHE_ENTRIES)
    });
}

/// Test helper: clear every cached decoded image.
pub fn clear_image_cache() {
    IMAGE_CACHE.with(|c| c.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                out.extend_from_slice(&[
                    (x * 40) as u8,
                    (y * 80) as u8,
                    128,
                    if x == 0 && y == 0 { 64 } else { 255 },
                ]);
            }
        }
        out
    }

    #[test]
    fn rgba_roundtrips_through_base64_png_and_cache() {
        clear_image_cache();
        let rgba = sample_rgba(4, 3);
        let data = rgba_to_png_base64(4, 3, &rgba).unwrap();
        assert!(data.starts_with("iVBORw0KGgo"));
        validate_payload(&data, 4, 3).unwrap();
        let pm = cached_pixmap(&data, 4, 3).unwrap();
        assert_eq!(pm.width(), 4);
        assert_eq!(pm.height(), 3);
        // Cache hit returns the same allocation.
        let again = cached_pixmap(&data, 4, 3).unwrap();
        assert!(Arc::ptr_eq(&pm, &again));
        // Premultiplied pixel at (0,0): channels * 64/255.
        let px = &pm.data()[..4];
        assert_eq!(px[3], 64);
        assert_eq!(px[2], (128u32 * 64 / 255) as u8);
        // Fully opaque pixel at (x=1, y=1) keeps its colour (row 1, pixel 1 of 4).
        let idx: usize = (4 + 1) * 4;
        let px = &pm.data()[idx..idx + 4];
        assert_eq!(px[0], 40);
        assert_eq!(px[1], 80);
        assert_eq!(px[3], 255);
    }

    #[test]
    fn invalid_and_oversized_payloads_are_rejected() {
        assert!(validate_payload("not base64!!", 10, 10).is_err());
        assert!(validate_payload("AAAA", 10, 10).is_err());
        let huge = rgba_to_png_base64(1, 1, &[1, 2, 3, 255]).unwrap();
        assert!(validate_payload(&huge, 0, 1).is_err());
        assert!(validate_payload(&huge, 5000, 1).is_err());
        assert!(payload_within_limits(&huge, 4096, 4096));
        assert!(!payload_within_limits(&huge, 4097, 1));
        let data = "A".repeat(MAX_IMAGE_BASE64_BYTES + 1);
        assert!(!payload_within_limits(&data, 10, 10));
    }

    #[test]
    fn normalize_reencodes_jpeg_and_rejects_garbage() {
        // Encode a tiny image as JPEG via the image crate, then normalize it.
        let img = image::RgbImage::from_pixel(3, 2, image::Rgb([200, 50, 20]));
        let mut jpeg = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90);
        enc.encode(img.as_raw(), 3, 2, ExtendedColorType::Rgb8)
            .unwrap();
        let (data, w, h) = normalize_image_bytes(&jpeg).unwrap();
        assert_eq!((w, h), (3, 2));
        assert!(data.starts_with("iVBORw0KGgo"));
        validate_payload(&data, w, h).unwrap();
        assert!(normalize_image_bytes(b"not an image at all").is_err());
        assert!(normalize_image_bytes(&[]).is_err());
    }

    #[test]
    fn fast_hash_distinguishes_small_changes() {
        assert_ne!(fast_hash(b"hello world"), fast_hash(b"hello worle"));
        assert_eq!(fast_hash(b"abc"), fast_hash(b"abc"));
    }
}
