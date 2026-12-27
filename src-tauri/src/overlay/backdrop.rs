//! Backdrop (Dim / Paper / Custom / Transparent) colour resolution, fast
//! full-surface fill and the opaque cache stamp used by the engine's
//! committed-scene cache.
//!
//! The opacity range is the full 0..=1 (no 0.95 cap, no 0.9 scaling):
//!
//! * `0.0` — fully transparent (nothing is painted; the desktop shows through).
//! * `1.0` — fully opaque (Paper is pure white `#FFFFFF`; Custom is the chosen
//!   colour at 100 % alpha; Dim is solid black).
//!
//! Any value in between is painted with that exact alpha, so the toolbar and
//! settings sliders give continuous control over background transparency.

use crate::config::settings::{parse_hex_color, BackdropMode};
use tiny_skia::Pixmap;

/// Resolve a backdrop mode into a fill colour and alpha (`None` = nothing to
/// paint, i.e. fully transparent). Pure so it can be unit-tested.
pub fn backdrop_fill(
    mode: BackdropMode,
    color_hex: &str,
    intensity: f32,
) -> Option<([u8; 3], f32)> {
    let i = if intensity.is_finite() {
        intensity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    match mode {
        BackdropMode::Transparent => None,
        BackdropMode::Dim => Some(([0, 0, 0], i)),
        // Paper is pure white so 100 % gives a completely white background.
        BackdropMode::Paper => Some(([255, 255, 255], i)),
        BackdropMode::Custom => Some((parse_hex_color(color_hex).unwrap_or([255, 255, 255]), i)),
    }
}

/// Fast full-pixmap premultiplied colour fill. Valid where the pixmap was just
/// cleared (or the colour is meant to replace the content): source-over onto
/// transparent equals writing the premultiplied colour word directly.
pub fn fill_pixmap_solid(pixmap: &mut Pixmap, rgb: [u8; 3], alpha: f32) {
    let a = if alpha.is_finite() {
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        0
    };
    if a == 0 {
        return;
    }
    let premul = |c: u8| -> u8 {
        let prod = u32::from(c) * u32::from(a) + 128;
        ((prod + (prod >> 8)) >> 8) as u8
    };
    let px = [premul(rgb[0]), premul(rgb[1]), premul(rgb[2]), a];
    let word = u32::from_ne_bytes(px);
    let data = pixmap.data_mut();
    fill_bytes_u32(data, word);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn fill_avx2_prefix(data: &mut [u8], word: u32) -> usize {
    use std::arch::x86_64::*;
    let blocks = data.len() / 32;
    if blocks == 0 {
        return 0;
    }
    let v = _mm256_set1_epi32(word as i32);
    let mut p = data.as_mut_ptr();
    for _ in 0..blocks {
        _mm256_storeu_si256(p as *mut __m256i, v);
        p = p.add(32);
    }
    blocks * 32
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn fill_sse2_prefix(data: &mut [u8], word: u32) -> usize {
    use std::arch::x86_64::*;
    let blocks = data.len() / 16;
    if blocks == 0 {
        return 0;
    }
    let v = _mm_set1_epi32(word as i32);
    let mut p = data.as_mut_ptr();
    for _ in 0..blocks {
        _mm_storeu_si128(p as *mut __m128i, v);
        p = p.add(16);
    }
    blocks * 16
}

/// SIMD-accelerated 32-bit word fill with runtime AVX2 dispatch and SSE2 /
/// scalar fallbacks. Uses unaligned stores because pixmap buffers are only
/// guaranteed to be 4-byte aligned.
fn fill_bytes_u32(data: &mut [u8], word: u32) {
    #[cfg(target_arch = "x86_64")]
    let offset = {
        if data.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 was detected at runtime.
            unsafe { fill_avx2_prefix(data, word) }
        } else {
            // SAFETY: SSE2 is baseline on x86_64.
            unsafe { fill_sse2_prefix(data, word) }
        }
    };
    #[cfg(not(target_arch = "x86_64"))]
    let offset = 0usize;
    let bytes = word.to_ne_bytes();
    for chunk in data[offset..].chunks_exact_mut(4) {
        chunk.copy_from_slice(&bytes);
    }
}

/// Paint the backdrop over the whole pixmap. The caller must have cleared the
/// pixmap first (the overlay runtime always does). Intensity 0 or the
/// `Transparent` mode leaves the pixmap fully clear.
pub fn paint_backdrop(pixmap: &mut Pixmap, mode: BackdropMode, color_hex: &str, intensity: f32) {
    let Some((rgb, alpha)) = backdrop_fill(mode, color_hex, intensity) else {
        return;
    };
    fill_pixmap_solid(pixmap, rgb, alpha);
}

/// Opaque stamp of everything that affects the painted backdrop. The engine
/// folds it into its committed-scene cache key, so changing the mode, colour
/// or opacity (or enabling/disabling backdrops for the mouse policy) always
/// invalidates the cached layer.
pub fn backdrop_stamp(
    mode: BackdropMode,
    color_hex: &str,
    intensity: f32,
    allow_backdrop: bool,
) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(match mode {
        BackdropMode::Transparent => 1,
        BackdropMode::Dim => 2,
        BackdropMode::Paper => 3,
        BackdropMode::Custom => 4,
    });
    let i = if intensity.is_finite() {
        intensity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    mix(i.to_bits() as u64);
    for b in color_hex.as_bytes() {
        mix(*b as u64);
    }
    mix(allow_backdrop as u64);
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(pm: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * pm.width() + x) * 4) as usize;
        let d = pm.data();
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    #[test]
    fn backdrop_fill_covers_every_mode_over_the_full_range() {
        assert_eq!(
            backdrop_fill(BackdropMode::Transparent, "#FFFFFF", 0.5),
            None
        );
        // Paper: 0 % transparent … 100 % pure opaque white.
        assert_eq!(
            backdrop_fill(BackdropMode::Paper, "#FFFFFF", 0.0),
            Some(([255, 255, 255], 0.0))
        );
        assert_eq!(
            backdrop_fill(BackdropMode::Paper, "#FFFFFF", 1.0),
            Some(([255, 255, 255], 1.0))
        );
        assert_eq!(
            backdrop_fill(BackdropMode::Paper, "#FFFFFF", 0.5),
            Some(([255, 255, 255], 0.5))
        );
        // Dim: full range black.
        assert_eq!(
            backdrop_fill(BackdropMode::Dim, "#FFFFFF", 1.0),
            Some(([0, 0, 0], 1.0))
        );
        // Custom colour at full opacity.
        assert_eq!(
            backdrop_fill(BackdropMode::Custom, "#336699", 1.0),
            Some(([0x33, 0x66, 0x99], 1.0))
        );
        // Invalid colour falls back to white instead of panicking.
        assert_eq!(
            backdrop_fill(BackdropMode::Custom, "not-a-colour", 0.5),
            Some(([255, 255, 255], 0.5))
        );
        // Out-of-range and non-finite intensities are clamped safely.
        assert_eq!(
            backdrop_fill(BackdropMode::Paper, "#FFFFFF", 7.0),
            Some(([255, 255, 255], 1.0))
        );
        assert_eq!(
            backdrop_fill(BackdropMode::Paper, "#FFFFFF", -3.0),
            Some(([255, 255, 255], 0.0))
        );
        assert_eq!(
            backdrop_fill(BackdropMode::Paper, "#FFFFFF", f32::NAN),
            Some(([255, 255, 255], 0.0))
        );
    }

    #[test]
    fn painting_paper_can_produce_pure_white_and_full_transparency() {
        let mut pm = Pixmap::new(8, 8).unwrap();
        pm.data_mut().fill(0);
        paint_backdrop(&mut pm, BackdropMode::Paper, "#FFFFFF", 1.0);
        assert_eq!(pixel(&pm, 0, 0), [255, 255, 255, 255]);
        assert_eq!(pixel(&pm, 7, 7), [255, 255, 255, 255]);

        let mut pm = Pixmap::new(8, 8).unwrap();
        pm.data_mut().fill(0);
        paint_backdrop(&mut pm, BackdropMode::Paper, "#FFFFFF", 0.5);
        assert_eq!(pixel(&pm, 3, 3), [128, 128, 128, 128]);

        let mut pm = Pixmap::new(8, 8).unwrap();
        pm.data_mut().fill(0);
        paint_backdrop(&mut pm, BackdropMode::Paper, "#FFFFFF", 0.0);
        assert_eq!(pixel(&pm, 3, 3), [0, 0, 0, 0]);
        paint_backdrop(&mut pm, BackdropMode::Transparent, "#FFFFFF", 1.0);
        assert_eq!(pixel(&pm, 3, 3), [0, 0, 0, 0]);

        let mut pm = Pixmap::new(8, 8).unwrap();
        pm.data_mut().fill(0);
        paint_backdrop(&mut pm, BackdropMode::Dim, "#FFFFFF", 1.0);
        assert_eq!(pixel(&pm, 3, 3), [0, 0, 0, 255]);
        let mut pm = Pixmap::new(8, 8).unwrap();
        pm.data_mut().fill(0);
        paint_backdrop(&mut pm, BackdropMode::Custom, "#336699", 1.0);
        assert_eq!(pixel(&pm, 3, 3), [0x33, 0x66, 0x99, 255]);
    }

    #[test]
    fn simd_fill_covers_all_tail_lengths_and_matches_scalar() {
        for pixels in [1usize, 3, 4, 7, 8, 9, 15, 16, 17, 63, 64, 65, 1001] {
            let mut pm = Pixmap::new(pixels as u32, 1).unwrap();
            pm.data_mut().fill(0xAA);
            fill_pixmap_solid(&mut pm, [0x33, 0x66, 0x99], 0.5);
            let expected = {
                let mut s = Pixmap::new(pixels as u32, 1).unwrap();
                // Scalar reference: premultiplied [0x1a, 0x33, 0x4d, 0x80] (rounded).
                let a = 128u32;
                let premul = |c: u32| -> u8 { ((c * a + 128 + ((c * a + 128) >> 8)) >> 8) as u8 };
                let px = [premul(0x33), premul(0x66), premul(0x99), a as u8];
                for c in s.data_mut().chunks_exact_mut(4) {
                    c.copy_from_slice(&px);
                }
                s
            };
            assert_eq!(pm.data(), expected.data(), "pixels={pixels}");
        }
    }

    #[test]
    fn stamp_changes_with_mode_colour_intensity_and_policy() {
        let base = backdrop_stamp(BackdropMode::Paper, "#FFFFFF", 0.5, true);
        assert_eq!(
            base,
            backdrop_stamp(BackdropMode::Paper, "#FFFFFF", 0.5, true)
        );
        assert_ne!(
            base,
            backdrop_stamp(BackdropMode::Dim, "#FFFFFF", 0.5, true)
        );
        assert_ne!(
            base,
            backdrop_stamp(BackdropMode::Paper, "#FFFFFF", 0.6, true)
        );
        assert_ne!(
            base,
            backdrop_stamp(BackdropMode::Paper, "#FFFFFF", 0.5, false)
        );
        assert_ne!(
            base,
            backdrop_stamp(BackdropMode::Custom, "#FFFFFF", 0.5, true)
        );
    }
}
