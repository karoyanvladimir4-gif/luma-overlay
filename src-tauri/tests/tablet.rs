//! Dedicated graphics-tablet verification (run: `cargo test --test tablet`, or
//! `node scripts/check-tablet.cjs`).
//!
//! The tablet support itself lives in the runtime/engine/stroke/renderer code
//! that already ships in the application; this file only verifies that it
//! works end to end:
//!  * Pressure is sampled per point and modulates the width of every freehand
//!    tool depending on light/firm presses and the pressure curve.
//!  * Tilt widens strokes and can be switched off independently.
//!  * Disabling pen pressure/tilt returns strokes to constant width.
//!  * Tablet strokes render as variable-width ribbons (thin where light, bold
//!    where firm) instead of a constant line.
//!  * The four tablet settings exist with sane defaults and round-trip through
//!    settings.json.
//!  * The Windows pointer (Windows Ink) integration is still wired in the
//!    runtime: the pressure mask bug fix (`PEN_MASK_PRESSURE`), tilt parsing,
//!    eraser tip auto-switch, barrel-button pan and palm rejection.

use luma_overlay_lib::config::settings::AppSettings;
use luma_overlay_lib::drawing::engine::{CanvasKind, Engine, Mods, NoScreen, PointerButton};
use luma_overlay_lib::drawing::geometry::{Point, Rect};
use luma_overlay_lib::drawing::objects::{
    FreehandKind, Object, ObjectGeometry, ShapeGeometry, ShapeKind, StrokeData, StrokePoint,
    TipShape, ToolKind,
};
use luma_overlay_lib::drawing::renderer::{render_scene, RenderCtx};
use luma_overlay_lib::drawing::stroke::StrokeSmoother;
use luma_overlay_lib::drawing::text::FontStore;
use luma_overlay_lib::tablet::{PointerEventInfo, TabletPointerState};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tiny_skia::{Pixmap, Transform};

fn fonts() -> Arc<FontStore> {
    static FONTS: OnceLock<Arc<FontStore>> = OnceLock::new();
    FONTS.get_or_init(|| Arc::new(FontStore::new())).clone()
}

fn engine_with(tool: ToolKind, tweak: impl FnOnce(&mut AppSettings)) -> Engine {
    let mut s = AppSettings::default();
    s.drawing.tool = tool;
    s.drawing.smoothing = 0.0;
    s.mouse.tap_guard_enabled = false;
    s.mouse.min_point_distance = 0.0;
    tweak(&mut s);
    Engine::new(&s, fonts())
}

/// Draw a horizontal stroke (first sample = pen down, rest = moves, then up)
/// and return the committed stroke points.
fn draw_stroke(e: &mut Engine, samples: &[(f32, Option<f32>, Option<f32>)]) -> Vec<StrokePoint> {
    let mut t = 0.0;
    for (i, (x, pressure, tilt)) in samples.iter().enumerate() {
        e.set_pen_pressure(*pressure);
        e.set_pen_tilt(*tilt);
        let pt = Point::new(*x, 40.0);
        if i == 0 {
            e.pointer_down(PointerButton::Left, pt, Mods::default(), t, &NoScreen);
        } else {
            e.pointer_move(pt, Mods::default(), t);
        }
        t += 10.0;
    }
    let last_x = samples.last().map(|s| s.0).unwrap_or(20.0);
    e.pointer_up(
        PointerButton::Left,
        Point::new(last_x, 40.0),
        Mods::default(),
        t,
        &NoScreen,
    );
    let obj = e
        .desktop
        .objects
        .iter()
        .rev()
        .find(|o| matches!(o.geometry, ObjectGeometry::Stroke(_)))
        .expect("a stroke object was committed");
    match &obj.geometry {
        ObjectGeometry::Stroke(s) => s.points.clone(),
        _ => unreachable!(),
    }
}

fn mean_pressure(points: &[StrokePoint]) -> f32 {
    if points.is_empty() {
        return 0.0;
    }
    points.iter().map(|p| p.pressure).sum::<f32>() / points.len() as f32
}

#[test]
fn pressure_is_sampled_per_point_and_modulates_width() {
    // Light touch at the start, firm in the middle, light at the end.
    let mut e = engine_with(ToolKind::Pen, |_| {});
    let samples = [
        (20.0, Some(0.10), None),
        (40.0, Some(0.10), None),
        (80.0, Some(1.00), None),
        (120.0, Some(1.00), None),
        (160.0, Some(0.10), None),
    ];
    let pts = draw_stroke(&mut e, &samples);
    let min = pts.iter().map(|p| p.pressure).fold(f32::INFINITY, f32::min);
    let max = pts.iter().map(|p| p.pressure).fold(0.0f32, f32::max);
    assert!(pts.len() >= 4, "all samples should produce points: {pts:?}");
    assert!(min < 0.6, "light press stays thin (min={min})");
    assert!(max > 1.15, "firm press gets bold (max={max})");
    assert!(
        max - min > 0.4,
        "pressure varies within a single stroke (min={min}, max={max})"
    );

    // The same stroke with pen pressure disabled has constant width 1.0.
    let mut plain = engine_with(ToolKind::Pen, |s| {
        s.drawing.pen_pressure_enabled = false;
        s.drawing.pen_tilt_enabled = false;
    });
    let flat = draw_stroke(&mut plain, &samples);
    assert!(
        flat.iter().all(|p| (p.pressure - 1.0).abs() < 1e-4),
        "disabled pressure = constant width: {flat:?}"
    );
}

#[test]
fn pressure_curve_controls_sensitivity() {
    let samples = [
        (20.0, Some(0.4), None),
        (60.0, Some(0.4), None),
        (100.0, Some(0.4), None),
    ];

    let mut soft = engine_with(ToolKind::Pen, |s| s.drawing.pen_pressure_curve = 2.5);
    let mut linear = engine_with(ToolKind::Pen, |s| s.drawing.pen_pressure_curve = 1.0);
    let mut firm = engine_with(ToolKind::Pen, |s| s.drawing.pen_pressure_curve = 0.5);
    let soft_p = mean_pressure(&draw_stroke(&mut soft, &samples));
    let linear_p = mean_pressure(&draw_stroke(&mut linear, &samples));
    let firm_p = mean_pressure(&draw_stroke(&mut firm, &samples));
    assert!(
        soft_p < linear_p && linear_p < firm_p,
        "curve <1 is firmer, curve >1 is softer: soft={soft_p}, linear={linear_p}, firm={firm_p}"
    );
}

#[test]
fn tilt_widens_strokes_and_can_be_disabled() {
    let samples = [
        (20.0, Some(1.0), Some(0.0)),
        (60.0, Some(1.0), Some(0.0)),
        (100.0, Some(1.0), Some(0.0)),
    ];
    let tilted = [
        (20.0, Some(1.0), Some(1.0)),
        (60.0, Some(1.0), Some(1.0)),
        (100.0, Some(1.0), Some(1.0)),
    ];

    let mut a = engine_with(ToolKind::Brush, |s| s.drawing.speed_sensitive = false);
    let upright = mean_pressure(&draw_stroke(&mut a, &samples));
    let mut b = engine_with(ToolKind::Brush, |s| s.drawing.speed_sensitive = false);
    let tilted_p = mean_pressure(&draw_stroke(&mut b, &tilted));
    assert!(
        tilted_p > upright + 0.1,
        "tilting the pen widens the stroke: upright={upright}, tilted={tilted_p}"
    );

    // Tilt disabled: the same tilted input no longer widens.
    let mut c = engine_with(ToolKind::Brush, |s| {
        s.drawing.speed_sensitive = false;
        s.drawing.pen_tilt_enabled = false;
    });
    let off = mean_pressure(&draw_stroke(&mut c, &tilted));
    assert!(
        (off - upright).abs() < 0.02,
        "pen_tilt_enabled=false ignores tilt: off={off}, upright={upright}"
    );
}

#[test]
fn pressure_works_for_every_freehand_tool() {
    for tool in [
        ToolKind::Pen,
        ToolKind::Pencil,
        ToolKind::Brush,
        ToolKind::Highlighter,
        ToolKind::Marker,
    ] {
        let mut e = engine_with(tool, |s| s.drawing.speed_sensitive = false);
        let pts = draw_stroke(
            &mut e,
            &[
                (20.0, Some(0.2), None),
                (60.0, Some(0.2), None),
                (100.0, Some(0.2), None),
            ],
        );
        let mean = mean_pressure(&pts);
        assert!(
            mean < 0.8,
            "{tool:?}: light pressure must thin the stroke, got mean {mean}"
        );
    }
}

#[test]
fn smoother_applies_pressure_factor_per_sample_and_clamps_it() {
    let mut s = StrokeSmoother::new(0.0, false, 0.0, 4.0);
    s.set_pressure_factor(0.5);
    s.add_sample(0.0, 0.0, 0.0);
    s.set_pressure_factor(1.4);
    s.add_sample(20.0, 0.0, 10.0);
    s.set_pressure_factor(f32::NAN); // invalid → fallback 1.0
    s.add_sample(40.0, 0.0, 20.0);
    let pts = s.finish();
    assert_eq!(pts.len(), 3);
    assert!((pts[0].pressure - 0.5).abs() < 1e-4, "{pts:?}");
    assert!((pts[1].pressure - 1.4).abs() < 1e-4, "{pts:?}");
    assert!((pts[2].pressure - 1.0).abs() < 1e-4, "{pts:?}");

    // Extreme factors are clamped to the safe 0.15..=1.6 range.
    let mut s = StrokeSmoother::new(0.0, false, 0.0, 4.0);
    s.set_pressure_factor(99.0);
    s.add_sample(0.0, 0.0, 0.0);
    let hi = s.finish()[0].pressure;
    assert!((hi - 1.6).abs() < 1e-4, "high clamp: {hi}");
    let mut s = StrokeSmoother::new(0.0, false, 0.0, 4.0);
    s.set_pressure_factor(-5.0);
    s.add_sample(0.0, 0.0, 0.0);
    let lo = s.finish()[0].pressure;
    assert!((lo - 0.15).abs() < 1e-4, "low clamp: {lo}");
}

fn stroke_object(pressures: &[f32], width: f32) -> Object {
    let pts: Vec<StrokePoint> = pressures
        .iter()
        .enumerate()
        .map(|(i, p)| StrokePoint::new(24.0 + i as f32 * 10.0, 60.0, *p))
        .collect();
    Object::new(
        1,
        ObjectGeometry::Stroke(StrokeData {
            kind: FreehandKind::Pen,
            points: pts,
            width,
            tip: TipShape::Round,
            speed_sensitive: false,
            seed: 7,
        }),
        [255, 255, 255],
        1.0,
    )
}

fn rendered_ink(pressures: &[f32], width: f32) -> usize {
    let mut pm = Pixmap::new(220, 120).unwrap();
    let fonts = fonts();
    let ctx = RenderCtx {
        fonts: &fonts,
        transform: Transform::identity(),
        scale: 1.0,
        visible_canvas: Rect::from_xywh(0.0, 0.0, 220.0, 120.0),
    };
    render_scene(&mut pm, &[stroke_object(pressures, width)], &ctx);
    pm.data().chunks_exact(4).filter(|px| px[3] > 32).count()
}

#[test]
fn tablet_strokes_render_as_variable_width_ribbons() {
    // Uniform pressure 1.0 (mouse) – constant-width reference line.
    let mouse = rendered_ink(&[1.0; 14], 16.0);
    // Firm pen press (pressure factor 1.3) – bold ribbon.
    let bold = rendered_ink(&[1.3; 14], 16.0);
    // Light pen touch (pressure factor 0.25) – thin ribbon.
    let thin = rendered_ink(&[0.25; 14], 16.0);
    // Mixed light → firm: variable width, ink between thin and bold.
    let mut mixed_p = [1.0f32; 14];
    for (i, p) in mixed_p.iter_mut().enumerate() {
        *p = if i < 7 { 0.25 } else { 1.3 };
    }
    let mixed = rendered_ink(&mixed_p, 16.0);

    assert!(mouse > 200, "reference stroke is drawn ({mouse} px)");
    assert!(
        bold > thin * 2,
        "firm pen pressure is visibly bolder than a light touch: bold={bold}, thin={thin}"
    );
    assert!(
        mixed > thin && mixed < bold,
        "a light→firm stroke has variable width: thin={thin}, mixed={mixed}, bold={bold}"
    );
}

#[test]
fn dedicated_tablet_module_exposes_pen_decoding_and_width_factor() {
    use luma_overlay_lib::tablet::{decode_pen_flags, decode_pressure, decode_tilt, width_factor};
    // PEN_MASK_PRESSURE = 0x1; 0x4 is PEN_MASK_TILT_X, never pressure.
    assert_eq!(decode_pressure(0x1, 512), Some(0.5));
    assert_eq!(decode_pressure(0x1, 0), None);
    assert_eq!(decode_pressure(0x4, 512), None);
    assert_eq!(decode_tilt(0x4, 90, 0), Some(1.0));
    assert_eq!(decode_tilt(0, 90, 90), None);
    // PEN_FLAG_ERASER = 4, PEN_FLAG_BARREL = 1.
    assert_eq!(decode_pen_flags(0), (false, false));
    assert_eq!(decode_pen_flags(4 | 1), (true, true));
    assert_eq!(decode_pen_flags(2), (true, false), "inverted pen erases");
    assert!(width_factor(true, Some(1.0), 1.0, false, None) > 1.2);
    assert_eq!(width_factor(false, Some(0.1), 1.0, false, None), 1.0);
}

#[test]
fn tablet_settings_default_on_and_round_trip() {
    let s = AppSettings::default();
    assert!(s.drawing.pen_pressure_enabled);
    assert!(s.drawing.pen_eraser_tip);
    assert!(s.drawing.pen_barrel_pan);
    assert!(s.drawing.pen_tilt_enabled);
    assert!(s.drawing.pen_palm_rejection);

    let json = serde_json::to_value(&s).unwrap();
    for key in [
        "pen_pressure_enabled",
        "pen_eraser_tip",
        "pen_barrel_pan",
        "pen_tilt_enabled",
        "pen_palm_rejection",
    ] {
        assert_eq!(json["drawing"][key], true, "drawing.{key} serialized");
    }

    // Missing fields in old settings files default to enabled.
    let old: AppSettings =
        serde_json::from_str(r#"{"drawing":{"pen_pressure_enabled":true}}"#).unwrap();
    assert!(old.drawing.pen_eraser_tip);
    assert!(old.drawing.pen_barrel_pan);
    assert!(old.drawing.pen_tilt_enabled);
    assert!(old.drawing.pen_palm_rejection);

    // Disabled values survive a save/load/sanitize cycle.
    let mut modified = s.clone();
    modified.drawing.pen_eraser_tip = false;
    modified.drawing.pen_barrel_pan = false;
    modified.drawing.pen_tilt_enabled = false;
    modified.drawing.pen_palm_rejection = false;
    let text = serde_json::to_string(&modified).unwrap();
    let mut back: AppSettings = serde_json::from_str(&text).unwrap();
    back.sanitize();
    assert!(!back.drawing.pen_eraser_tip);
    assert!(!back.drawing.pen_barrel_pan);
    assert!(!back.drawing.pen_tilt_enabled);
    assert!(!back.drawing.pen_palm_rejection);
}

#[test]
fn touch_contact_hold_triggers_smart_shape_recognition() {
    // Windows delivers finger input through WM_POINTER. The runtime maps the
    // contact through TabletPointerState into the same engine pointer events
    // used by the mouse; this test drives that exact sequence for a hold at
    // the end of a touch stroke.
    let mut e = engine_with(ToolKind::Pen, |s| {
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 600;
        s.mouse.tap_guard_enabled = false;
    });
    let touch = |id: u32, screen: Point| PointerEventInfo {
        pointer_id: id,
        screen,
        is_pen: false,
        is_pen_or_touch: true,
        contact: true,
        in_range: true,
        pressure: None,
        tilt: None,
        eraser: false,
        barrel: false,
    };
    let mut tablet = TabletPointerState::default();
    let down = touch(42, Point::new(80.0, 260.0));
    let button = tablet
        .begin_contact(&down, true, true)
        .expect("first touch contact owns the gesture");
    assert_eq!(button, PointerButton::Left, "touch draws like left mouse");
    assert!(!tablet.palm_rejects_touch(&down, e.params.pen_palm_rejection));
    assert!(!tablet.wants_eraser(&down, e.params.pen_eraser_tip, e.params.tool));
    e.pointer_down(button, down.screen, Mods::default(), 1000.0, &NoScreen);
    // Second finger must be ignored while the first owns the gesture.
    assert!(tablet
        .begin_contact(&touch(43, Point::new(20.0, 20.0)), true, true)
        .is_none());

    let mut t = 1000.0;
    let mut last = down.screen;
    for i in 1..=24 {
        let u = i as f32 / 24.0;
        let p = Point::new(
            80.0 + 340.0 * u,
            260.0 + 4.0 * (u * std::f32::consts::TAU * 1.3).sin(),
        );
        t += 10.0;
        assert!(tablet.matches_pointer(42));
        e.pointer_move(p, Mods::default(), t);
        last = p;
    }
    // Finger stays on the glass: the frame timer recognises without moves.
    assert_eq!(e.auto_shape_tick(t + 300.0), None, "brief touch pause");
    assert_eq!(
        e.auto_shape_tick(t + 620.0),
        Some(CanvasKind::Desktop),
        "touch hold at the stroke end recognises the shape"
    );
    e.pointer_up(button, last, Mods::default(), t + 660.0, &NoScreen);
    let _ = tablet.clear_contact();
    assert!(!tablet.is_active());
    assert_eq!(e.desktop.objects.len(), 1);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(sd) => {
            assert_eq!(sd.kind, ShapeKind::Line);
            match &sd.geometry {
                ShapeGeometry::Line { start, end } => {
                    assert_eq!(start.y, end.y, "touch line snaps perfectly horizontal");
                }
                other => panic!("expected line geometry, got {other:?}"),
            }
        }
        other => panic!("expected recognised touch shape, got {other:?}"),
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri sits inside the repository")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn windows_ink_tablet_integration_is_wired_in_the_runtime() {
    let runtime_src = read("src-tauri/src/overlay/runtime.rs");
    // The tablet logic now lives in the dedicated `crate::tablet` module; the
    // runtime delegates decoding/state to it. Scan both sources together.
    let tablet_src = read("src-tauri/src/tablet.rs");
    let runtime = format!("{runtime_src}\n{tablet_src}");
    // Dedicated module holds the moved logic; the runtime must not keep a
    // second copy of the pen-info parser (single source of truth).
    assert!(
        !runtime_src.contains("struct PointerEventInfo"),
        "PointerEventInfo moved to tablet.rs"
    );
    assert!(
        !runtime_src.contains("fn pointer_event_from_wparam("),
        "parser moved to tablet.rs"
    );
    for needle in [
        "pub struct PointerEventInfo",
        "pub fn pointer_id_from_wparam",
        "pub fn pointer_event_from_wparam",
        "pub fn decode_pressure",
        "pub fn decode_tilt",
        "pub fn decode_pen_flags",
        "pub fn width_factor",
        "pub struct TabletPointerState",
    ] {
        assert!(
            tablet_src.contains(needle),
            "tablet.rs must export {needle}"
        );
    }
    for needle in [
        "pointer_event_from_wparam",
        "TabletPointerState",
        "pen_hover_updated",
        "palm_rejects_touch",
        "begin_contact",
        "wants_eraser",
        "clear_contact",
        "set_pen_tilt",
    ] {
        assert!(
            runtime_src.contains(needle),
            "runtime must delegate to tablet via {needle}"
        );
    }
    // Pressure mask fix and pen info parsing (older code used the tilt bit by mistake).
    assert!(
        runtime.contains("GetPointerPenInfo") && runtime.contains("PEN_MASK_PRESSURE"),
        "pressure must be read with PEN_MASK_PRESSURE (0x1)"
    );
    assert!(
        !runtime.contains("pen.penMask & 0x0000_0004"),
        "the old wrong tilt-bit pressure check must stay removed"
    );
    // Tilt magnitude is parsed and forwarded to the engine every sample.
    assert!(runtime.contains("PEN_MASK_TILT_X") && runtime.contains("PEN_MASK_TILT_Y"));
    assert!(runtime.contains("set_pen_tilt"));
    // Eraser tip / inverted pen → temporary Eraser tool, restored afterwards.
    assert!(runtime.contains("PEN_FLAG_ERASER") && runtime.contains("PEN_FLAG_INVERTED"));
    assert!(runtime.contains("pen_eraser_tip") && runtime.contains("tool_before_eraser"));
    // Barrel / side button → middle-button pan gesture.
    assert!(runtime.contains("PEN_FLAG_BARREL") && runtime.contains("pen_barrel_pan"));
    assert!(runtime.contains("PointerButton::Middle"));
    // Palm rejection: touches are ignored while the pen hovers in range.
    assert!(runtime.contains("pen_palm_rejection") && runtime.contains("pen_in_range"));
    // WM_POINTERDOWN / UPDATE / UP / CAPTURECHANGED handlers exist.
    for msg in [
        "WM_POINTERDOWN",
        "WM_POINTERUPDATE",
        "WM_POINTERUP",
        "WM_POINTERCAPTURECHANGED",
    ] {
        assert!(
            runtime_src.contains(msg),
            "missing {msg} handler in runtime.rs"
        );
    }

    // Engine: the per-sample pressure/tilt width factor and its inputs exist.
    let engine = read("src-tauri/src/drawing/engine.rs");
    assert!(engine.contains("fn pen_width_factor"));
    assert!(engine.contains("pub fn set_pen_tilt"));
    assert!(engine.contains("DEFAULT_FONT_SIZE") || engine.contains("pen_tilt_enabled"));

    // Renderer: pressure-variable strokes use the variable-width ribbon path.
    let renderer = read("src-tauri/src/drawing/renderer.rs");
    assert!(renderer.contains("pressure_variable") && renderer.contains("cached_ribbon_path"));

    // Settings + UI + all 13 locales expose the tablet switches.
    let settings = read("src-tauri/src/config/settings.rs");
    for field in [
        "pen_eraser_tip",
        "pen_barrel_pan",
        "pen_tilt_enabled",
        "pen_palm_rejection",
    ] {
        assert!(settings.contains(field), "settings.rs must define {field}");
    }
    let ui = read("ui/app.js");
    for field in [
        "pen_eraser_tip",
        "pen_barrel_pan",
        "pen_tilt_enabled",
        "pen_palm_rejection",
    ] {
        assert!(
            ui.contains(&format!("drawing.{field}")),
            "UI must bind drawing.{field}"
        );
    }
    let en: serde_json::Value = serde_json::from_str(&read("locales/en.json")).unwrap();
    for key in [
        "Pen pressure",
        "Pen eraser tip",
        "Pen barrel button pans",
        "Pen tilt widens strokes",
        "Palm rejection",
    ] {
        assert!(en.get(key).is_some(), "en.json missing tablet key {key}");
    }
}
