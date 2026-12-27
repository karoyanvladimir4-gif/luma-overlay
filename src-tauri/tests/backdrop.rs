//! Dedicated backdrop verification (run: `cargo test --test backdrop`, or
//! `node scripts/check-backdrop.cjs`).
//!
//! Checks that the background feature actually works end to end:
//!  * Transparent mode is always completely clear.
//!  * Paper at 100 % produces pure opaque white, at 0 % full transparency.
//!  * Dim / Custom follow the slider over the entire 0..100 % range.
//!  * The painted backdrop survives the engine's committed-scene cache on
//!    repeated frames (the 1.2.0 regression where the cache overwrote it) and
//!    updates as soon as mode / colour / opacity changes.
//!  * The mouse-mode policy (allow_backdrop) is respected.
//!  * Backdrop mode and intensity round-trip through settings unchanged.

use luma_overlay_lib::config::settings::{AppSettings, BackdropMode};
use luma_overlay_lib::drawing::engine::{Engine, RenderOptions};
use luma_overlay_lib::drawing::geometry::Point;
use luma_overlay_lib::drawing::objects::ToolKind;
use luma_overlay_lib::drawing::text::FontStore;
use luma_overlay_lib::overlay::backdrop::{backdrop_fill, backdrop_stamp, paint_backdrop};
use std::sync::{Arc, OnceLock};
use tiny_skia::Pixmap;

fn fonts() -> Arc<FontStore> {
    static FONTS: OnceLock<Arc<FontStore>> = OnceLock::new();
    FONTS.get_or_init(|| Arc::new(FontStore::new())).clone()
}

fn engine() -> Engine {
    let mut s = AppSettings::default();
    s.drawing.tool = ToolKind::Pen;
    Engine::new(&s, fonts())
}

fn pixel(pm: &Pixmap, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * pm.width() + x) * 4) as usize;
    let d = pm.data();
    [d[i], d[i + 1], d[i + 2], d[i + 3]]
}

/// Mirrors exactly what `OverlayRuntime::render_scene_surfaces` does per frame:
/// clear → paint backdrop (when the mouse policy allows it) → stamp the engine
/// → render the committed scene.
fn render_frame(
    engine: &mut Engine,
    settings: &AppSettings,
    allow_backdrop: bool,
    pm: &mut Pixmap,
) {
    pm.data_mut().fill(0);
    if allow_backdrop {
        paint_backdrop(
            pm,
            settings.overlay.backdrop,
            &settings.overlay.backdrop_color,
            settings.overlay.backdrop_intensity,
        );
    }
    let stamp = backdrop_stamp(
        settings.overlay.backdrop,
        &settings.overlay.backdrop_color,
        settings.overlay.backdrop_intensity,
        allow_backdrop,
    );
    engine.set_backdrop_stamp(stamp);
    let opts = RenderOptions {
        now_ms: 0.0,
        show_interaction_ui: false,
        allow_grid: false,
        ..RenderOptions::default()
    };
    let _ = engine.render_active(pm, Point::new(0.0, 0.0), (pm.width(), pm.height()), &opts);
}

fn settings_with(mode: BackdropMode, color: &str, intensity: f32) -> AppSettings {
    let mut s = AppSettings::default();
    s.overlay.backdrop = mode;
    s.overlay.backdrop_color = color.to_string();
    s.overlay.backdrop_intensity = intensity;
    s
}

#[test]
fn paper_backdrop_can_be_made_fully_white_and_fully_transparent() {
    let mut e = engine();
    let mut pm = Pixmap::new(96, 64).unwrap();

    // 100 % Paper → pure opaque white everywhere.
    let s = settings_with(BackdropMode::Paper, "#FFFFFF", 1.0);
    render_frame(&mut e, &s, true, &mut pm);
    assert_eq!(
        pixel(&pm, 0, 0),
        [255, 255, 255, 255],
        "paper 100% = pure white"
    );
    assert_eq!(pixel(&pm, 95, 63), [255, 255, 255, 255]);

    // 0 % Paper → fully transparent again.
    let s = settings_with(BackdropMode::Paper, "#FFFFFF", 0.0);
    render_frame(&mut e, &s, true, &mut pm);
    assert_eq!(
        pixel(&pm, 0, 0),
        [0, 0, 0, 0],
        "paper 0% = fully transparent"
    );

    // Transparent mode stays clear at every intensity.
    for intensity in [0.0, 0.5, 1.0] {
        let s = settings_with(BackdropMode::Transparent, "#FFFFFF", intensity);
        render_frame(&mut e, &s, true, &mut pm);
        assert_eq!(
            pixel(&pm, 10, 10),
            [0, 0, 0, 0],
            "transparent mode is clear at {intensity}"
        );
    }
}

#[test]
fn backdrop_survives_repeated_cached_frames() {
    // Regression: the 1.2.0 committed-scene cache used to overwrite the painted
    // backdrop, so changing the background appeared to do nothing at all.
    let mut e = engine();
    let s = settings_with(BackdropMode::Paper, "#FFFFFF", 1.0);
    let mut pm = Pixmap::new(96, 64).unwrap();

    for frame in 0..5 {
        render_frame(&mut e, &s, true, &mut pm);
        assert_eq!(
            pixel(&pm, 0, 0),
            [255, 255, 255, 255],
            "frame {frame}: backdrop must be painted and kept across cached frames"
        );
        assert_eq!(pixel(&pm, 95, 63), [255, 255, 255, 255]);
    }

    // Dim at 50 % also stays on repeated (cache-hit) frames.
    let s = settings_with(BackdropMode::Dim, "#FFFFFF", 0.5);
    for frame in 0..3 {
        render_frame(&mut e, &s, true, &mut pm);
        assert_eq!(
            pixel(&pm, 0, 0),
            [0, 0, 0, 128],
            "frame {frame}: 50% dim remains a half-transparent black layer"
        );
    }
}

#[test]
fn slider_changes_apply_immediately_without_stale_cache() {
    let mut e = engine();
    let mut pm = Pixmap::new(96, 64).unwrap();

    // Paper: 100 % → 50 % → 25 % → 0 %.
    for (intensity, alpha) in [(1.0f32, 255u8), (0.5, 128), (0.25, 64), (0.0, 0)] {
        let s = settings_with(BackdropMode::Paper, "#FFFFFF", intensity);
        render_frame(&mut e, &s, true, &mut pm);
        let px = pixel(&pm, 20, 20);
        assert_eq!(px[3], alpha, "paper alpha at {intensity}");
        if alpha > 0 {
            assert_eq!(&px[..3], &[alpha, alpha, alpha], "white premultiplied");
        } else {
            assert_eq!(px, [0, 0, 0, 0]);
        }
    }

    // Custom colour: 100 % is the exact opaque colour and follows the slider.
    let s = settings_with(BackdropMode::Custom, "#336699", 1.0);
    render_frame(&mut e, &s, true, &mut pm);
    assert_eq!(pixel(&pm, 5, 5), [0x33, 0x66, 0x99, 255]);
    let s = settings_with(BackdropMode::Custom, "#336699", 0.5);
    render_frame(&mut e, &s, true, &mut pm);
    let px = pixel(&pm, 5, 5);
    assert_eq!(px[3], 128);
    // Premultiplied 50 % of #336699: (26, 51, 77, 128).
    assert_eq!(px, [26, 51, 77, 128]);
    // Changing only the custom colour invalidates the cache too.
    let s = settings_with(BackdropMode::Custom, "#FF0000", 1.0);
    render_frame(&mut e, &s, true, &mut pm);
    assert_eq!(pixel(&pm, 5, 5), [255, 0, 0, 255]);
}

#[test]
fn mouse_policy_can_suppress_the_backdrop_and_respects_it() {
    // Selective mode passes allow_backdrop = false so empty pixels stay
    // click-through; no backdrop may be painted in that case.
    let mut e = engine();
    let s = settings_with(BackdropMode::Paper, "#FFFFFF", 1.0);
    let mut pm = Pixmap::new(64, 64).unwrap();
    render_frame(&mut e, &s, false, &mut pm);
    assert_eq!(pixel(&pm, 5, 5), [0, 0, 0, 0]);

    // Enabling the policy again (Drawing mode) shows the backdrop again.
    render_frame(&mut e, &s, true, &mut pm);
    assert_eq!(pixel(&pm, 5, 5), [255, 255, 255, 255]);
}

#[test]
fn backdrop_fill_has_no_095_cap_and_no_09_scaling() {
    assert_eq!(
        backdrop_fill(BackdropMode::Dim, "#000000", 1.0),
        Some(([0, 0, 0], 1.0))
    );
    assert_eq!(
        backdrop_fill(BackdropMode::Paper, "#000000", 1.0),
        Some(([255, 255, 255], 1.0))
    );
    assert_eq!(
        backdrop_fill(BackdropMode::Custom, "#123456", 1.0),
        Some(([0x12, 0x34, 0x56], 1.0))
    );
    assert_eq!(
        backdrop_fill(BackdropMode::Paper, "#FFFFFF", 0.25),
        Some(([255, 255, 255], 0.25))
    );
    assert_eq!(
        backdrop_fill(BackdropMode::Paper, "#FFFFFF", 0.0),
        Some(([255, 255, 255], 0.0))
    );
}

#[test]
fn backdrop_settings_round_trip_all_modes_and_full_range() {
    for (mode, color) in [
        (BackdropMode::Transparent, "#FFFFFF"),
        (BackdropMode::Dim, "#000000"),
        (BackdropMode::Paper, "#FFFFFF"),
        (BackdropMode::Custom, "#336699"),
    ] {
        for intensity in [0.0f32, 0.25, 0.5, 1.0] {
            let s = settings_with(mode, color, intensity);
            let json = serde_json::to_string(&s).expect("serialize settings");
            let mut back: AppSettings = serde_json::from_str(&json).expect("deserialize settings");
            back.sanitize();
            assert_eq!(back.overlay.backdrop, mode);
            assert!(
                (back.overlay.backdrop_intensity - intensity).abs() < 1e-6,
                "intensity {intensity} survives sanitation (got {})",
                back.overlay.backdrop_intensity
            );
        }
    }
    // Out-of-range values are clamped to the full 0..=1 range, not to 0.95.
    let mut s = settings_with(BackdropMode::Paper, "#FFFFFF", 5.0);
    s.sanitize();
    assert_eq!(s.overlay.backdrop_intensity, 1.0);
    let mut s = settings_with(BackdropMode::Paper, "#FFFFFF", -2.0);
    s.sanitize();
    assert_eq!(s.overlay.backdrop_intensity, 0.0);
}
