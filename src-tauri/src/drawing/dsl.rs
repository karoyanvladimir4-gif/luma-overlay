//! Text-to-shape DSL: turns short text commands into vector shapes.
//!
//! Syntax (one command per line, `#` starts a comment, case-insensitive):
//!
//! ```text
//! line x1,y1 x2,y2 [#RRGGBB] [w=N]
//! arrow x1,y1 x2,y2 [#RRGGBB] [w=N]
//! rect x,y WxH [#RRGGBB] [w=N]
//! roundrect x,y WxH [r=N] [#RRGGBB] [w=N]
//! circle cx,cy r=N [#RRGGBB] [w=N]
//! ellipse cx,cy rx=N ry=M [#RRGGBB] [w=N]
//! triangle x,y WxH [#RRGGBB] [w=N]
//! polygon cx,cy r=N [sides=N] [#RRGGBB] [w=N]
//! ```
//!
//! All coordinates are in the active canvas' physical pixels. Invalid lines are
//! rejected with a 1-based line number; nothing is created unless the whole
//! input parses.

use super::limits::MAX_DSL_INPUT_BYTES;
use crate::config::settings::parse_hex_color;
use std::fmt;

pub const MAX_SHAPES_PER_INPUT: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub struct DslShape {
    pub geometry: DslGeometry,
    pub color: Option<[u8; 3]>,
    pub width: Option<f32>,
    pub fill: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DslGeometry {
    Line {
        start: (f32, f32),
        end: (f32, f32),
    },
    Arrow {
        start: (f32, f32),
        end: (f32, f32),
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    RoundedRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
    },
    Ellipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
    },
    Triangle {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Polygon {
        cx: f32,
        cy: f32,
        r: f32,
        sides: u32,
    },
}

impl DslGeometry {
    /// Whether the shape is closed and may be filled with the fill colour.
    pub fn is_closed(&self) -> bool {
        !matches!(self, DslGeometry::Line { .. } | DslGeometry::Arrow { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DslError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for DslError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for DslError {}

fn err(line: usize, message: impl Into<String>) -> DslError {
    DslError {
        line,
        message: message.into(),
    }
}

fn number(line: usize, raw: &str, what: &str) -> Result<f32, DslError> {
    let v: f32 = raw
        .trim()
        .parse()
        .map_err(|_| err(line, format!("{what} must be a number, got \"{raw}\"")))?;
    if !v.is_finite() || v.abs() > 1_000_000.0 {
        return Err(err(line, format!("{what} is out of range")));
    }
    Ok(v)
}

fn positive(line: usize, raw: &str, what: &str) -> Result<f32, DslError> {
    let v = number(line, raw, what)?;
    if v <= 0.0 {
        return Err(err(line, format!("{what} must be greater than zero")));
    }
    Ok(v)
}

fn pair(line: usize, raw: &str, what: &str) -> Result<(f32, f32), DslError> {
    let (a, b) = raw
        .split_once(',')
        .ok_or_else(|| err(line, format!("{what} must look like x,y (got \"{raw}\")")))?;
    Ok((number(line, a, what)?, number(line, b, what)?))
}

fn size(line: usize, raw: &str) -> Result<(f32, f32), DslError> {
    let lower = raw.to_ascii_lowercase();
    let (a, b) = lower
        .split_once('x')
        .ok_or_else(|| err(line, format!("size must look like WxH (got \"{raw}\")")))?;
    Ok((positive(line, a, "width")?, positive(line, b, "height")?))
}

fn tokenize(line_text: &str) -> Vec<&str> {
    // Strip `#` comments, but keep colour literals (#RGB / #RRGGBB).
    let mut out = Vec::new();
    for tok in line_text.split_whitespace() {
        // `#RGB` / `#RRGGBB`-shaped tokens are colour arguments (validated later, so
        // `#ZZZZZZ` is reported as an invalid colour); any other `#...` starts a comment.
        let is_color = tok.starts_with('#')
            && matches!(tok.len(), 4 | 7)
            && tok[1..].chars().all(|c| c.is_ascii_alphanumeric());
        if tok.starts_with('#') && !is_color {
            break; // comment
        }
        let tok = match tok.find('#') {
            Some(0) => tok,
            Some(i) if i > 0 => {
                // e.g. `200x100#FF0000` – split into two tokens.
                out.push(&tok[..i]);
                out.push(&tok[i..]);
                continue;
            }
            _ => tok,
        };
        out.push(tok);
    }
    out
}

struct Style {
    color: Option<[u8; 3]>,
    width: Option<f32>,
    fill: bool,
}

fn parse_style(
    line: usize,
    tokens: &[&str],
    radius: Option<&mut f32>,
    sides: Option<&mut u32>,
) -> Result<Style, DslError> {
    let mut radius = radius;
    let mut sides = sides;
    let mut style = Style {
        color: None,
        width: None,
        fill: false,
    };
    for &tok in tokens {
        let lower = tok.to_ascii_lowercase();
        if tok.starts_with('#') {
            style.color = Some(
                parse_hex_color(tok)
                    .ok_or_else(|| err(line, format!("invalid colour \"{tok}\"")))?,
            );
            continue;
        }
        if lower == "fill" {
            style.fill = true;
            continue;
        }
        let Some((key, val)) = lower.split_once('=') else {
            return Err(err(line, format!("unexpected token \"{tok}\"")));
        };
        match key {
            "w" => {
                let w = positive(line, val, "stroke width w")?;
                style.width = Some(w.min(240.0));
            }
            "c" | "color" | "colour" => {
                style.color = Some(
                    parse_hex_color(val)
                        .ok_or_else(|| err(line, format!("invalid colour \"{val}\"")))?,
                );
            }
            "r" => {
                let v = positive(line, val, "radius r")?;
                match radius.as_deref_mut() {
                    Some(slot) => *slot = v.min(4000.0),
                    None => return Err(err(line, "r is not valid for this shape")),
                }
            }
            "sides" | "n" => {
                let v: f32 = val
                    .parse()
                    .map_err(|_| err(line, format!("sides must be an integer, got \"{val}\"")))?;
                if !v.is_finite() || v.fract() != 0.0 || !(3.0..=12.0).contains(&v) {
                    return Err(err(line, "sides must be a whole number between 3 and 12"));
                }
                match sides.as_deref_mut() {
                    Some(slot) => *slot = v as u32,
                    None => return Err(err(line, "sides is not valid for this shape")),
                }
            }
            _ => return Err(err(line, format!("unknown option \"{tok}\""))),
        }
    }
    Ok(style)
}

fn parse_line(line: usize, text: &str) -> Result<DslShape, DslError> {
    let tokens = tokenize(text);
    let Some((cmd, rest)) = tokens.split_first() else {
        return Err(err(line, "empty command"));
    };
    let cmd = cmd.to_ascii_lowercase();
    let need = |n: usize| -> Result<(), DslError> {
        if rest.len() < n {
            Err(err(line, format!("\"{cmd}\" needs {n} argument(s)")))
        } else {
            Ok(())
        }
    };
    let style_only = |args: &[&str], radius: Option<&mut f32>, sides: Option<&mut u32>| {
        parse_style(line, args, radius, sides)
    };
    match cmd.as_str() {
        "line" | "arrow" => {
            need(2)?;
            let start = pair(line, rest[0], "start")?;
            let end = pair(line, rest[1], "end")?;
            if (start.0 - end.0).abs() < 0.01 && (start.1 - end.1).abs() < 0.01 {
                return Err(err(line, "start and end points must differ"));
            }
            let style = style_only(&rest[2..], None, None)?;
            let geometry = if cmd == "line" {
                DslGeometry::Line { start, end }
            } else {
                DslGeometry::Arrow { start, end }
            };
            Ok(DslShape {
                geometry,
                color: style.color,
                width: style.width,
                fill: false,
            })
        }
        "rect" | "roundrect" => {
            need(2)?;
            let (x, y) = pair(line, rest[0], "position")?;
            let (w, h) = size(line, rest[1])?;
            let mut radius = if cmd == "roundrect" { 18.0f32 } else { 0.0f32 };
            let style = style_only(
                &rest[2..],
                if cmd == "roundrect" {
                    Some(&mut radius)
                } else {
                    None
                },
                None,
            )?;
            let geometry = if cmd == "roundrect" {
                DslGeometry::RoundedRect {
                    x,
                    y,
                    w,
                    h,
                    radius: radius.max(0.0),
                }
            } else {
                DslGeometry::Rect { x, y, w, h }
            };
            Ok(DslShape {
                geometry,
                color: style.color,
                width: style.width,
                fill: style.fill,
            })
        }
        "circle" => {
            need(2)?;
            let (cx, cy) = pair(line, rest[0], "centre")?;
            let r_raw = rest[1]
                .strip_prefix("r=")
                .or_else(|| rest[1].strip_prefix("R="))
                .unwrap_or(rest[1]);
            let r = positive(line, r_raw, "radius r")?;
            let style = style_only(&rest[2..], None, None)?;
            Ok(DslShape {
                geometry: DslGeometry::Circle { cx, cy, r },
                color: style.color,
                width: style.width,
                fill: style.fill,
            })
        }
        "ellipse" => {
            need(3)?;
            let (cx, cy) = pair(line, rest[0], "centre")?;
            let rx_raw = rest[1].strip_prefix("rx=").unwrap_or(rest[1]);
            let ry_raw = rest[2].strip_prefix("ry=").unwrap_or(rest[2]);
            let rx = positive(line, rx_raw, "radius rx")?;
            let ry = positive(line, ry_raw, "radius ry")?;
            let style = style_only(&rest[3..], None, None)?;
            Ok(DslShape {
                geometry: DslGeometry::Ellipse { cx, cy, rx, ry },
                color: style.color,
                width: style.width,
                fill: style.fill,
            })
        }
        "triangle" => {
            need(2)?;
            let (x, y) = pair(line, rest[0], "position")?;
            let (w, h) = size(line, rest[1])?;
            let style = style_only(&rest[2..], None, None)?;
            Ok(DslShape {
                geometry: DslGeometry::Triangle { x, y, w, h },
                color: style.color,
                width: style.width,
                fill: style.fill,
            })
        }
        "polygon" => {
            need(2)?;
            let (cx, cy) = pair(line, rest[0], "centre")?;
            let r_raw = rest[1].strip_prefix("r=").unwrap_or(rest[1]);
            let r = positive(line, r_raw, "radius r")?;
            let mut sides = 6u32;
            let style = style_only(&rest[2..], None, Some(&mut sides))?;
            Ok(DslShape {
                geometry: DslGeometry::Polygon { cx, cy, r, sides },
                color: style.color,
                width: style.width,
                fill: style.fill,
            })
        }
        other => Err(err(line, format!("unknown command \"{other}\""))),
    }
}

/// Parse a whole document. Returns shapes in input order, or the first error
/// with its line number. Blank lines and `#` comments are ignored. The input
/// size is capped at [`MAX_DSL_INPUT_BYTES`] before any tokenisation.
pub fn parse_shapes(input: &str) -> Result<Vec<DslShape>, DslError> {
    if input.len() > MAX_DSL_INPUT_BYTES {
        return Err(err(
            1,
            format!(
                "input is too large ({} bytes; limit {MAX_DSL_INPUT_BYTES})",
                input.len()
            ),
        ));
    }
    let mut shapes = Vec::new();
    for (idx, raw) in input.lines().enumerate() {
        let line = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // Reject non-ASCII garbage early with a clear message.
        if !trimmed.is_ascii() {
            return Err(err(
                line,
                "only ASCII commands and coordinates are supported",
            ));
        }
        if shapes.len() >= MAX_SHAPES_PER_INPUT {
            return Err(err(
                line,
                format!("too many shapes (limit {MAX_SHAPES_PER_INPUT} per input)"),
            ));
        }
        shapes.push(parse_line(line, trimmed)?);
    }
    Ok(shapes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_command() {
        let src = "\
            line 10,10 110,60\n\
            arrow 0,0 300,200 #0A84FF w=6\n\
            rect 10,10 200x100\n\
            roundrect 20,30 240x120 r=24 #34C759 w=3\n\
            circle 150,150 r=50 #FFD60A\n\
            ellipse 400,300 rx=120 ry=60 fill\n\
            triangle 50,60 100x80 #AF52DE\n\
            polygon 300,300 r=60 sides=5 #FF9F0A w=4\n";
        let shapes = parse_shapes(src).unwrap();
        assert_eq!(shapes.len(), 8);
        assert_eq!(
            shapes[0].geometry,
            DslGeometry::Line {
                start: (10.0, 10.0),
                end: (110.0, 60.0)
            }
        );
        assert_eq!(
            shapes[1].geometry,
            DslGeometry::Arrow {
                start: (0.0, 0.0),
                end: (300.0, 200.0)
            }
        );
        assert_eq!(shapes[1].color, Some([10, 132, 255]));
        assert_eq!(shapes[1].width, Some(6.0));
        assert_eq!(
            shapes[2].geometry,
            DslGeometry::Rect {
                x: 10.0,
                y: 10.0,
                w: 200.0,
                h: 100.0
            }
        );
        assert_eq!(
            shapes[3].geometry,
            DslGeometry::RoundedRect {
                x: 20.0,
                y: 30.0,
                w: 240.0,
                h: 120.0,
                radius: 24.0
            }
        );
        assert_eq!(shapes[3].color, Some([52, 199, 89]));
        assert_eq!(
            shapes[4].geometry,
            DslGeometry::Circle {
                cx: 150.0,
                cy: 150.0,
                r: 50.0
            }
        );
        assert_eq!(
            shapes[5].geometry,
            DslGeometry::Ellipse {
                cx: 400.0,
                cy: 300.0,
                rx: 120.0,
                ry: 60.0
            }
        );
        assert!(shapes[5].fill);
        assert_eq!(
            shapes[6].geometry,
            DslGeometry::Triangle {
                x: 50.0,
                y: 60.0,
                w: 100.0,
                h: 80.0
            }
        );
        assert_eq!(
            shapes[7].geometry,
            DslGeometry::Polygon {
                cx: 300.0,
                cy: 300.0,
                r: 60.0,
                sides: 5
            }
        );
        assert_eq!(shapes[7].width, Some(4.0));
        assert_eq!(shapes[0].width, None);
    }

    #[test]
    fn accepts_case_variants_negative_coordinates_and_decimals() {
        let shapes = parse_shapes(
            "RECT -10.5,-20.25 30.5x40.75 #abc\nCircle 5,6 R=7.5\nArrow -100,-50 100,50",
        )
        .unwrap();
        assert_eq!(
            shapes[0].geometry,
            DslGeometry::Rect {
                x: -10.5,
                y: -20.25,
                w: 30.5,
                h: 40.75
            }
        );
        assert_eq!(shapes[0].color, Some([170, 187, 204]));
        assert_eq!(
            shapes[1].geometry,
            DslGeometry::Circle {
                cx: 5.0,
                cy: 6.0,
                r: 7.5
            }
        );
        assert_eq!(
            shapes[2].geometry,
            DslGeometry::Arrow {
                start: (-100.0, -50.0),
                end: (100.0, 50.0)
            }
        );
    }

    #[test]
    fn ignores_blank_lines_and_comments() {
        assert!(parse_shapes("").unwrap().is_empty());
        assert!(
            parse_shapes("   \n\n# only a comment\n   # indented comment\n")
                .unwrap()
                .is_empty()
        );
        let shapes =
            parse_shapes("# header\nrect 0,0 10x10 #FF0000\ntriangle 0,0 5x5 # trailing comment")
                .unwrap();
        assert_eq!(shapes.len(), 2);
        assert_eq!(shapes[0].color, Some([255, 0, 0]));
        assert_eq!(shapes[1].color, None);
    }

    #[test]
    fn reports_line_numbers_for_errors() {
        let e = parse_shapes("rect 0,0 10x10\n\nbogus 1,2\n").unwrap_err();
        assert_eq!(e.line, 3);
        assert!(e.to_string().starts_with("Line 3:"), "{e}");
        assert!(e.message.contains("unknown command"));
        let e2 = parse_shapes("line 0,0 10,10\nrect 5,5 nope\n").unwrap_err();
        assert_eq!(e2.line, 2);
    }

    #[test]
    fn rejects_malformed_arguments_and_options() {
        for (src, needle) in [
            ("rect 10 200x100", "x,y"),
            ("rect 10,10 200", "WxH"),
            ("rect 10,10 -5x10", "greater than zero"),
            ("rect 10,10 0x10", "greater than zero"),
            ("line 5,5 5,5", "must differ"),
            ("circle 0,0 r=-3", "greater than zero"),
            ("circle 0,0 q=3", "number"),
            ("polygon 0,0 r=10 sides=2", "between 3 and 12"),
            ("polygon 0,0 r=10 sides=7.5", "whole number"),
            ("rect 0,0 10x10 r=4", "not valid"),
            ("circle 0,0 r=5 sides=6", "not valid"),
            ("rect 0,0 10x10 #ZZZZZZ", "colour"),
            ("line 0,0 10,10 w=0", "greater than zero"),
            ("line 0,0 10,10 flutter=1", "unknown option"),
            ("rect 0,0 10x10 banana", "unexpected token"),
        ]
        .into_iter()
        .filter(|(s, _)| !s.is_empty())
        {
            let e = parse_shapes(src).unwrap_err();
            assert!(
                e.message.to_lowercase().contains(&needle.to_lowercase()),
                "input `{src}` → `{}` (expected to mention `{needle}`)",
                e.message
            );
            assert_eq!(e.line, 1);
        }
    }

    #[test]
    fn rejects_non_ascii_and_excessive_input() {
        let e = parse_shapes("rect 0,0 10x10\nкруг 5,5 r=3").unwrap_err();
        assert_eq!(e.line, 2);
        let many = "rect 0,0 2x2\n".repeat(MAX_SHAPES_PER_INPUT + 1);
        let e = parse_shapes(&many).unwrap_err();
        assert_eq!(e.line, MAX_SHAPES_PER_INPUT + 1);
        assert!(e.message.contains("too many"));
        assert_eq!(
            parse_shapes(&"rect 0,0 2x2\n".repeat(MAX_SHAPES_PER_INPUT))
                .unwrap()
                .len(),
            MAX_SHAPES_PER_INPUT
        );
    }

    #[test]
    fn rejects_inputs_over_the_byte_limit_before_parsing() {
        let ok = "rect 0,0 2x2\n".repeat(10);
        assert!(parse_shapes(&ok).is_ok());
        let mut huge = "rect 0,0 2x2\n".repeat(MAX_SHAPES_PER_INPUT);
        while huge.len() <= MAX_DSL_INPUT_BYTES {
            huge.push_str("# padding padding padding padding padding padding\n");
        }
        let e = parse_shapes(&huge).unwrap_err();
        assert_eq!(e.line, 1);
        assert!(e.message.contains("too large"), "{e}");
        // Multi-byte payloads are measured in bytes, not characters.
        let unicode = "é".repeat(MAX_DSL_INPUT_BYTES / 2 + 1);
        assert!(unicode.len() > MAX_DSL_INPUT_BYTES);
        assert!(parse_shapes(&unicode)
            .unwrap_err()
            .message
            .contains("too large"));
    }

    #[test]
    fn split_colour_without_space_works_and_width_is_clamped() {
        let shapes = parse_shapes("rect 0,0 10x10#FF0000 w=99999").unwrap();
        assert_eq!(shapes[0].color, Some([255, 0, 0]));
        assert_eq!(shapes[0].width, Some(240.0));
        let s2 = parse_shapes("roundrect 0,0 20x20 r=99999").unwrap();
        assert_eq!(
            s2[0].geometry,
            DslGeometry::RoundedRect {
                x: 0.0,
                y: 0.0,
                w: 20.0,
                h: 20.0,
                radius: 4000.0
            }
        );
    }

    #[test]
    fn closed_flag_distinguishes_lines_from_shapes() {
        let shapes = parse_shapes("line 0,0 5,5\narrow 0,0 5,5\nrect 0,0 5x5").unwrap();
        assert!(!shapes[0].geometry.is_closed());
        assert!(!shapes[1].geometry.is_closed());
        assert!(shapes[2].geometry.is_closed());
    }
}
