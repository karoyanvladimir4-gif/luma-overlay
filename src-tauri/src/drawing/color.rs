//! Colour conversions shared by the UI (copy HEX / RGB / HSL), presets and tests.

use crate::config::settings::parse_hex_color;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ColorFormats {
    pub hex: String,
    pub rgb: String,
    pub hsl: String,
}

/// `#RRGGBB` (uppercase).
pub fn to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// CSS-style `rgb(r, g, b)`.
pub fn to_rgb_string(rgb: [u8; 3]) -> String {
    format!("rgb({}, {}, {})", rgb[0], rgb[1], rgb[2])
}

/// Hue in degrees `[0, 360)`, saturation and lightness in `[0, 1]`.
pub fn rgb_to_hsl(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < 1e-6 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, l)
}

/// CSS-style `hsl(H, S%, L%)` with integer components.
pub fn to_hsl_string(rgb: [u8; 3]) -> String {
    let (h, s, l) = rgb_to_hsl(rgb);
    format!(
        "hsl({:.0}, {:.0}%, {:.0}%)",
        h.round() % 360.0,
        s * 100.0,
        l * 100.0
    )
}

/// All three textual representations of a colour.
pub fn formats(rgb: [u8; 3]) -> ColorFormats {
    ColorFormats {
        hex: to_hex(rgb),
        rgb: to_rgb_string(rgb),
        hsl: to_hsl_string(rgb),
    }
}

/// Parse any colour string accepted by settings (`#RGB`, `#RRGGBB`, with or
/// without `#`) and return all formats. `None` for invalid input.
pub fn parse_formats(input: &str) -> Option<ColorFormats> {
    parse_hex_color(input).map(formats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn hex_and_rgb_formatting() {
        assert_eq!(to_hex([255, 59, 48]), "#FF3B30");
        assert_eq!(to_hex([0, 0, 0]), "#000000");
        assert_eq!(to_rgb_string([10, 132, 255]), "rgb(10, 132, 255)");
    }

    #[test]
    fn hsl_of_primaries_and_greys() {
        assert_eq!(rgb_to_hsl([255, 0, 0]), (0.0, 1.0, 0.5));
        let (h, s, l) = rgb_to_hsl([0, 255, 0]);
        assert!(approx(h, 120.0, 0.01) && approx(s, 1.0, 0.001) && approx(l, 0.5, 0.001));
        let (h, s, l) = rgb_to_hsl([0, 0, 255]);
        assert!(approx(h, 240.0, 0.01) && approx(s, 1.0, 0.001) && approx(l, 0.5, 0.001));
        assert_eq!(rgb_to_hsl([128, 128, 128]), (0.0, 0.0, 128.0 / 255.0));
        assert_eq!(rgb_to_hsl([0, 0, 0]), (0.0, 0.0, 0.0));
        assert_eq!(rgb_to_hsl([255, 255, 255]), (0.0, 0.0, 1.0));
    }

    #[test]
    fn hsl_of_mixed_colours_matches_known_values() {
        // #FF3B30 (Luma's default red) ≈ hsl(3, 100%, 59%)
        let (h, s, l) = rgb_to_hsl([255, 59, 48]);
        assert!(approx(h, 3.17, 0.05), "hue {h}");
        assert!(approx(s, 1.0, 0.001));
        assert!(approx(l, 0.594, 0.005));
        assert_eq!(to_hsl_string([255, 59, 48]), "hsl(3, 100%, 59%)");
        // #0A84FF ≈ hsl(210, 100%, 52%)
        assert_eq!(to_hsl_string([10, 132, 255]), "hsl(210, 100%, 52%)");
        // Magenta-ish wrap-around: hue must stay in [0, 360).
        let (h2, _, _) = rgb_to_hsl([255, 0, 255]);
        assert!(approx(h2, 300.0, 0.01));
        let (h3, _, _) = rgb_to_hsl([200, 50, 100]);
        assert!((0.0..360.0).contains(&h3));
    }

    #[test]
    fn formats_and_parse_round_trip() {
        let f = formats([255, 59, 48]);
        assert_eq!(f.hex, "#FF3B30");
        assert_eq!(f.rgb, "rgb(255, 59, 48)");
        assert_eq!(f.hsl, "hsl(3, 100%, 59%)");
        assert_eq!(parse_formats("#ff3b30"), Some(f.clone()));
        assert_eq!(parse_formats("f00"), parse_formats("#FF0000"));
        assert_eq!(parse_formats("nope"), None);
        assert_eq!(parse_formats(""), None);
    }
}
