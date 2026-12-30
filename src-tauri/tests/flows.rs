//! End-to-end integration tests driving the real drawing engine through
//! simulated pointer / keyboard input, plus export and persistence flows.
//! These tests do not create any Win32 windows, so they run reliably in CI.

use luma_overlay_lib::config::settings::{AppSettings, ExportScope, ExportSettings, WheelMode};
use luma_overlay_lib::config::SettingsStore;
use luma_overlay_lib::drawing::engine::*;
use luma_overlay_lib::drawing::geometry::{rotate_point, Point, Rect};
use luma_overlay_lib::drawing::objects::*;
use luma_overlay_lib::drawing::stroke::StrokeSmoother;
use luma_overlay_lib::drawing::text::FontStore;
use luma_overlay_lib::export::{self, SceneSnapshot};
use std::sync::{Arc, OnceLock};

fn fonts() -> Arc<FontStore> {
    static FONTS: OnceLock<Arc<FontStore>> = OnceLock::new();
    FONTS.get_or_init(|| Arc::new(FontStore::new())).clone()
}

fn make_engine(tool: ToolKind) -> Engine {
    make_engine_with(|s| {
        s.drawing.tool = tool;
        s.mouse.tap_guard_enabled = false;
        s.mouse.min_point_distance = 0.0;
    })
}

fn make_engine_with(f: impl FnOnce(&mut AppSettings)) -> Engine {
    let mut s = AppSettings::default();
    s.mouse.tap_guard_enabled = false;
    s.mouse.min_point_distance = 0.0;
    f(&mut s);
    Engine::new(&s, fonts())
}

fn mods() -> Mods {
    Mods::default()
}

fn drag(e: &mut Engine, from: Point, to: Point, steps: u32, t0: f64) -> Vec<EngineEvent> {
    let mut ev = Vec::new();
    ev.extend(e.pointer_down(PointerButton::Left, from, mods(), t0, &NoScreen));
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let p = from.lerp(to, t);
        ev.extend(e.pointer_move(p, mods(), t0 + i as f64 * 12.0));
    }
    ev.extend(e.pointer_up(
        PointerButton::Left,
        to,
        mods(),
        t0 + steps as f64 * 12.0 + 5.0,
        &NoScreen,
    ));
    ev
}

fn click(e: &mut Engine, at: Point, t0: f64) -> Vec<EngineEvent> {
    let mut ev = Vec::new();
    ev.extend(e.pointer_down(PointerButton::Left, at, mods(), t0, &NoScreen));
    ev.extend(e.pointer_up(PointerButton::Left, at, mods(), t0 + 40.0, &NoScreen));
    ev
}

fn click_at(e: &mut Engine, at: Point, t0: f64) -> Vec<EngineEvent> {
    e.pointer_leave();
    click(e, at, t0)
}

fn has_event(events: &[EngineEvent], pred: impl Fn(&EngineEvent) -> bool) -> bool {
    events.iter().any(pred)
}

#[derive(Default)]
struct FakeScreen {
    color: Option<[u8; 3]>,
    capture: Option<ScreenCapture>,
    captured_rect: std::cell::RefCell<Option<Rect>>,
}

impl ScreenAccess for FakeScreen {
    fn pick_color(&self, _screen_pt: Point) -> Option<[u8; 3]> {
        self.color
    }
    fn capture_region(&self, screen_rect: Rect) -> Option<ScreenCapture> {
        *self.captured_rect.borrow_mut() = Some(screen_rect);
        self.capture.clone()
    }
}

// ---------------------------------------------------------------------------
// Freehand drawing, smoothing, history
// ---------------------------------------------------------------------------

#[test]
fn pen_stroke_undo_redo_and_export_integration() {
    let mut e = make_engine(ToolKind::Pen);
    let ev = drag(
        &mut e,
        Point::new(100.0, 100.0),
        Point::new(400.0, 220.0),
        30,
        1000.0,
    );
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    assert_eq!(e.desktop.objects.len(), 1);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Stroke(s) => {
            assert_eq!(s.kind, FreehandKind::Pen);
            assert!(
                s.points.len() >= 22,
                "smoothed stroke should keep most samples: {}",
                s.points.len()
            );
            assert!(s.width > 0.0);
        }
        other => panic!("expected stroke, got {other:?}"),
    }
    assert!(e.desktop.history.can_undo());
    assert!(!e.desktop.history.can_redo());

    // Undo / redo through the public engine API.
    e.undo();
    assert_eq!(e.desktop.objects.len(), 0);
    assert!(e.desktop.history.can_redo());
    e.redo();
    assert_eq!(e.desktop.objects.len(), 1);
    assert!(!e.desktop.history.can_redo());

    // Export the document and confirm the stroke is actually visible in the PNG.
    e.update_params({
        let mut s = AppSettings::default();
        s.drawing.tool = ToolKind::Pen;
        ToolParams::from_settings(&s)
    });
    let snap = snapshot_of(&e, Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0));
    let ex = ExportSettings {
        format: luma_overlay_lib::config::settings::ExportFormat::Png,
        scale: 1.0,
        ..ExportSettings::default()
    };
    let (plan, bytes) = export::render_and_encode(&snap, &ex).unwrap();
    assert_eq!((plan.output_width, plan.output_height), (1920, 1080));
    let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
    let px = img.get_pixel(250, 160);
    assert!(
        px.0[3] > 20,
        "stroke should leave pixels around its midpoint: {px:?}"
    );
    let corner = img.get_pixel(10, 10);
    assert_eq!(corner.0[3], 0, "transparent background outside the stroke");
}

fn snapshot_of(e: &Engine, virtual_screen: Rect) -> SceneSnapshot {
    SceneSnapshot {
        desktop_objects: e.desktop.objects.clone(),
        panel_objects: e.panel.objects.clone(),
        panel_size: (e.panel_rect.w, e.panel_rect.h),
        virtual_screen,
        fonts: fonts(),
    }
}

#[test]
fn tap_guard_discards_accidental_touchpad_taps_but_keeps_intentional_strokes() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.mouse.tap_guard_enabled = true;
        s.mouse.tap_guard_distance = 3.0;
        s.mouse.tap_guard_time_ms = 220;
    });
    // Tiny quick movement → discarded.
    e.pointer_down(
        PointerButton::Left,
        Point::new(50.0, 50.0),
        mods(),
        500.0,
        &NoScreen,
    );
    e.pointer_move(Point::new(51.5, 50.5), mods(), 520.0);
    e.pointer_up(
        PointerButton::Left,
        Point::new(52.0, 50.6),
        mods(),
        540.0,
        &NoScreen,
    );
    assert_eq!(
        e.desktop.objects.len(),
        0,
        "tap should not create an object"
    );
    assert!(
        !e.desktop.history.can_undo(),
        "discarded taps must not pollute undo history"
    );

    // Same short movement but held longer than the guard window → intentional dot is kept.
    e.pointer_down(
        PointerButton::Left,
        Point::new(60.0, 60.0),
        mods(),
        1000.0,
        &NoScreen,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(60.5, 60.0),
        mods(),
        1400.0,
        &NoScreen,
    );
    assert_eq!(e.desktop.objects.len(), 1, "long press is a deliberate dot");
}

#[test]
fn brush_speed_sensitivity_and_tool_variants() {
    // Brush with speed sensitivity → tapered/variable pressure values.
    let mut e = make_engine(ToolKind::Brush);
    let ev = drag(
        &mut e,
        Point::new(100.0, 100.0),
        Point::new(420.0, 120.0),
        16,
        0.0,
    ); // fast: 20px per 12ms
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Stroke(s) => {
            assert_eq!(s.kind, FreehandKind::Brush);
            assert!(s.speed_sensitive);
            let min_p = s
                .points
                .iter()
                .map(|p| p.pressure)
                .fold(f32::INFINITY, f32::min);
            assert!(
                min_p < 0.9,
                "fast strokes should thin out: min pressure {min_p}"
            );
        }
        _ => panic!(),
    }

    // Non-speed-sensitive brush keeps width uniform.
    let mut e2 = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Brush;
        s.drawing.speed_sensitive = false;
    });
    drag(
        &mut e2,
        Point::new(100.0, 100.0),
        Point::new(420.0, 120.0),
        16,
        0.0,
    );
    if let ObjectGeometry::Stroke(s) = &e2.desktop.objects[0].geometry {
        assert!(s.points.iter().all(|p| (p.pressure - 1.0).abs() < 1e-4));
    } else {
        panic!();
    }

    // Highlighter / Marker / Pencil store their tool kind; tip resolution maps Auto properly.
    for (tool, expected) in [
        (ToolKind::Highlighter, FreehandKind::Highlighter),
        (ToolKind::Marker, FreehandKind::Marker),
        (ToolKind::Pencil, FreehandKind::Pencil),
    ] {
        let mut e = make_engine(tool);
        drag(
            &mut e,
            Point::new(20.0, 20.0),
            Point::new(120.0, 60.0),
            6,
            0.0,
        );
        match &e.desktop.objects[0].geometry {
            ObjectGeometry::Stroke(s) => {
                assert_eq!(s.kind, expected);
                let flat_expected =
                    matches!(expected, FreehandKind::Highlighter | FreehandKind::Marker);
                assert_eq!(
                    s.tip == TipShape::Flat,
                    flat_expected,
                    "auto tip for {expected:?}"
                );
            }
            _ => panic!(),
        }
    }
}

#[test]
fn smoother_handles_slow_and_fast_touchpad_style_movements() {
    // Simulate slow, jittery two-finger touchpad cursor movement in tiny increments.
    let mut s = StrokeSmoother::new(0.5, false, 0.5, 4.0);
    s.add_sample(100.0, 100.0, 0.0);
    let mut t = 0.0;
    for i in 1..=40 {
        t += 8.0;
        let jitter = if i % 2 == 0 { 0.6 } else { -0.6 };
        // Sub-half-pixel jitter is filtered by min_distance, real motion gets smoothed.
        s.add_sample(100.0 + i as f32 * 1.4, 100.0 + jitter, t);
    }
    let pts = s.finish();
    assert!(
        pts.len() > 15,
        "smooth movement should still produce points: {}",
        pts.len()
    );
    // No wild jumps in the smoothed path.
    for w in pts.windows(2) {
        let d = Point::new(w[0].x, w[0].y).distance(Point::new(w[1].x, w[1].y));
        assert!(d < 12.0, "unexpected jump {d}");
    }
    // Fast flick reaches the end position accurately.
    let mut f = StrokeSmoother::new(0.5, false, 0.5, 4.0);
    f.add_sample(0.0, 0.0, 0.0);
    f.add_sample(300.0, 0.0, 16.0);
    let ended = f.finish();
    let last = ended.last().unwrap();
    assert!(
        (last.x - 300.0).abs() < 1.0,
        "stroke should catch up to the cursor: {last:?}"
    );
}

// ---------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------

#[test]
fn every_shape_tool_creates_its_geometry() {
    let cases: &[(ToolKind, ShapeKind)] = &[
        (ToolKind::Line, ShapeKind::Line),
        (ToolKind::Arrow, ShapeKind::Arrow),
        (ToolKind::DoubleArrow, ShapeKind::DoubleArrow),
        (ToolKind::Rectangle, ShapeKind::Rectangle),
        (ToolKind::RoundedRectangle, ShapeKind::RoundedRectangle),
        (ToolKind::Circle, ShapeKind::Circle),
        (ToolKind::Ellipse, ShapeKind::Ellipse),
        (ToolKind::Triangle, ShapeKind::Triangle),
        (ToolKind::Polygon, ShapeKind::Polygon),
    ];
    for &(tool, kind) in cases {
        let mut e = make_engine(tool);
        drag(
            &mut e,
            Point::new(120.0, 120.0),
            Point::new(280.0, 220.0),
            8,
            0.0,
        );
        assert_eq!(
            e.desktop.objects.len(),
            1,
            "tool {tool:?} should create one object"
        );
        match &e.desktop.objects[0].geometry {
            ObjectGeometry::Shape(s) => {
                assert_eq!(s.kind, kind, "tool {tool:?}");
                assert!(s.width > 0.0);
                assert!(!s.geometry.bounds().is_empty(), "bounds for {tool:?}");
            }
            other => panic!("tool {tool:?} produced {other:?}"),
        }
    }

    // Circle is centre-out with radius = drag distance.
    let mut e = make_engine(ToolKind::Circle);
    drag(
        &mut e,
        Point::new(200.0, 200.0),
        Point::new(250.0, 200.0),
        4,
        0.0,
    );
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => match &s.geometry {
            ShapeGeometry::Circle { center, radius } => {
                assert!((center.x - 200.0).abs() < 0.01 && (center.y - 200.0).abs() < 0.01);
                assert!((*radius - 50.0).abs() < 0.01, "radius {radius}");
            }
            g => panic!("unexpected {g:?}"),
        },
        _ => panic!(),
    }

    // Polygon uses the configured side count and points toward the drag direction.
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Polygon;
        s.drawing.polygon_sides = 6;
    });
    drag(
        &mut e,
        Point::new(200.0, 200.0),
        Point::new(260.0, 200.0),
        4,
        0.0,
    );
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => match &s.geometry {
            ShapeGeometry::Polygon { sides, radius, .. } => {
                assert_eq!(*sides, 6);
                assert!((*radius - 60.0).abs() < 0.01);
            }
            g => panic!("unexpected {g:?}"),
        },
        _ => panic!(),
    }
}

#[test]
fn tiny_shape_drags_are_discarded_and_shift_alt_constraints_work() {
    // A click without drag should not leave a degenerate shape behind.
    let mut e = make_engine(ToolKind::Rectangle);
    click(&mut e, Point::new(100.0, 100.0), 0.0);
    assert_eq!(e.desktop.objects.len(), 0);
    assert!(!e.desktop.history.can_undo());

    // Shift → square bounding box.
    let mut e = make_engine(ToolKind::Rectangle);
    e.pointer_down(
        PointerButton::Left,
        Point::new(100.0, 100.0),
        mods(),
        0.0,
        &NoScreen,
    );
    e.pointer_move(
        Point::new(260.0, 180.0),
        Mods {
            shift: true,
            ..Default::default()
        },
        14.0,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(260.0, 180.0),
        mods(),
        20.0,
        &NoScreen,
    );
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => match &s.geometry {
            ShapeGeometry::Rect(r) => assert!(
                (r.w - 160.0).abs() < 0.01 && (r.h - 160.0).abs() < 0.01,
                "{r:?}"
            ),
            g => panic!("{g:?}"),
        },
        _ => panic!(),
    }

    // Alt → drawn from the centre.
    let mut e = make_engine(ToolKind::Ellipse);
    e.pointer_down(
        PointerButton::Left,
        Point::new(300.0, 200.0),
        mods(),
        0.0,
        &NoScreen,
    );
    e.pointer_move(
        Point::new(360.0, 240.0),
        Mods {
            alt: true,
            ..Default::default()
        },
        14.0,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(360.0, 240.0),
        mods(),
        20.0,
        &NoScreen,
    );
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => match &s.geometry {
            ShapeGeometry::Ellipse(r) => {
                assert!((r.w - 120.0).abs() < 0.01 && (r.h - 80.0).abs() < 0.01);
                assert!((r.center().x - 300.0).abs() < 0.01 && (r.center().y - 200.0).abs() < 0.01);
            }
            g => panic!("{g:?}"),
        },
        _ => panic!(),
    }

    // Shift on lines snaps to 45° increments.
    let mut e = make_engine(ToolKind::Line);
    e.pointer_down(
        PointerButton::Left,
        Point::new(100.0, 100.0),
        mods(),
        0.0,
        &NoScreen,
    );
    e.pointer_move(
        Point::new(200.0, 106.0),
        Mods {
            shift: true,
            ..Default::default()
        },
        14.0,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(200.0, 106.0),
        mods(),
        20.0,
        &NoScreen,
    );
    if let ObjectGeometry::Shape(s) = &e.desktop.objects[0].geometry {
        if let ShapeGeometry::Line { start, end } = s.geometry {
            assert!(
                (end.y - start.y).abs() < 0.01,
                "shallow angle should snap to horizontal: {end:?}"
            );
        } else {
            panic!();
        }
    }
}

#[test]
fn freeform_shape_collects_clicks_and_closes_with_enter_or_double_click() {
    let mut e = make_engine(ToolKind::Freeform);
    for (i, p) in [
        (100.0, 100.0),
        (200.0, 110.0),
        (230.0, 200.0),
        (120.0, 220.0),
    ]
    .iter()
    .enumerate()
    {
        click(&mut e, Point::new(p.0, p.1), i as f64 * 500.0);
    }
    assert_eq!(e.desktop.objects.len(), 0, "not committed until finished");
    e.key_command(0x0D);
    assert_eq!(e.desktop.objects.len(), 1);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => {
            assert_eq!(s.kind, ShapeKind::Freeform);
            if let ShapeGeometry::Freeform(pts) = &s.geometry {
                assert_eq!(pts.len(), 4);
            } else {
                panic!();
            }
            assert!(s.fill.is_none(), "fill disabled by default");
        }
        _ => panic!(),
    }

    // Freeform with fewer than 3 points is discarded on finish.
    let mut e = make_engine(ToolKind::Freeform);
    click(&mut e, Point::new(10.0, 10.0), 0.0);
    click(&mut e, Point::new(40.0, 20.0), 500.0);
    e.key_command(0x1B);
    assert_eq!(e.desktop.objects.len(), 0);

    // Escape cancels an in-progress freeform and clears the live preview.
    let mut e = make_engine(ToolKind::Freeform);
    click(&mut e, Point::new(10.0, 10.0), 0.0);
    click(&mut e, Point::new(40.0, 20.0), 500.0);
    assert!(
        e.has_preview(),
        "freeform shows a rubber-band preview while active"
    );
    click(&mut e, Point::new(60.0, 80.0), 1000.0);
    e.pointer_down(
        PointerButton::Right,
        Point::new(0.0, 0.0),
        mods(),
        1100.0,
        &NoScreen,
    );
    assert!(!e.has_preview());
    assert_eq!(e.desktop.objects.len(), 0);
}

#[test]
fn freeform_drag_sketch_commits_immediately_and_simplifies() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Freeform;
        s.drawing.fill_enabled = true;
        s.drawing.fill_color = "#112233".into();
    });
    let path = [
        (100.0, 100.0),
        (170.0, 90.0),
        (220.0, 140.0),
        (205.0, 210.0),
        (140.0, 225.0),
        (90.0, 180.0),
        (98.0, 120.0),
    ];
    e.pointer_down(
        PointerButton::Left,
        Point::new(path[0].0, path[0].1),
        mods(),
        0.0,
        &NoScreen,
    );
    for (i, p) in path.iter().enumerate().skip(1) {
        e.pointer_move(Point::new(p.0, p.1), mods(), i as f64 * 16.0);
    }
    let last = Point::new(path[path.len() - 1].0, path[path.len() - 1].1);
    let ev = e.pointer_up(PointerButton::Left, last, mods(), 200.0, &NoScreen);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged {
            canvas: CanvasKind::Desktop
        }
    )));
    assert!(!e.has_preview());
    assert_eq!(e.desktop.objects.len(), 1);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => {
            assert_eq!(s.kind, ShapeKind::Freeform);
            assert_eq!(s.fill, Some([0x11, 0x22, 0x33]));
            if let ShapeGeometry::Freeform(pts) = &s.geometry {
                assert!(pts.len() >= 3, "drag shape keeps corners: {}", pts.len());
                assert!(pts.len() <= 96, "drag outline is simplified: {}", pts.len());
            } else {
                panic!();
            }
        }
        _ => panic!(),
    }
}

#[test]
fn freeform_switching_tools_commits_valid_draft_shape() {
    let mut e = make_engine(ToolKind::Freeform);
    for (i, p) in [(100.0, 100.0), (200.0, 110.0), (150.0, 210.0)]
        .iter()
        .enumerate()
    {
        click(&mut e, Point::new(p.0, p.1), i as f64 * 500.0);
    }
    assert_eq!(e.desktop.objects.len(), 0);
    let ev = e.set_tool(ToolKind::Rectangle);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged {
            canvas: CanvasKind::Desktop
        }
    )));
    assert_eq!(e.desktop.objects.len(), 1);
    assert!(!e.has_preview());
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => {
            assert_eq!(s.kind, ShapeKind::Freeform);
            if let ShapeGeometry::Freeform(pts) = &s.geometry {
                assert_eq!(pts.len(), 3);
            } else {
                panic!();
            }
        }
        _ => panic!(),
    }

    // Incomplete drafts (< 3 corners) are still dropped cleanly on switch.
    let mut e = make_engine(ToolKind::Freeform);
    click(&mut e, Point::new(10.0, 10.0), 0.0);
    click(&mut e, Point::new(60.0, 20.0), 500.0);
    let ev = e.set_tool(ToolKind::Pen);
    assert!(!has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    assert_eq!(e.desktop.objects.len(), 0);
    assert!(!e.has_preview());
}

#[test]
fn freeform_click_first_corner_closes_and_keys_control_draft() {
    let mut e = make_engine(ToolKind::Freeform);
    for (i, p) in [(100.0, 100.0), (200.0, 110.0), (150.0, 210.0)]
        .iter()
        .enumerate()
    {
        click(&mut e, Point::new(p.0, p.1), i as f64 * 500.0);
    }
    // Clicking near the first corner closes the shape without duplicating it.
    click(&mut e, Point::new(104.0, 103.0), 2000.0);
    assert_eq!(e.desktop.objects.len(), 1);
    assert!(!e.has_preview());
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => {
            if let ShapeGeometry::Freeform(pts) = &s.geometry {
                assert_eq!(pts.len(), 3);
            } else {
                panic!();
            }
        }
        _ => panic!(),
    }

    // Esc cancels a valid in-progress draft instead of committing it.
    let mut e = make_engine(ToolKind::Freeform);
    for (i, p) in [(10.0, 10.0), (120.0, 20.0), (80.0, 130.0)]
        .iter()
        .enumerate()
    {
        click(&mut e, Point::new(p.0, p.1), i as f64 * 500.0);
    }
    e.key_command(0x1B);
    assert_eq!(e.desktop.objects.len(), 0);
    assert!(!e.has_preview());

    // Backspace removes the last corner; Enter commits the remaining ones.
    let mut e = make_engine(ToolKind::Freeform);
    for (i, p) in [(10.0, 10.0), (120.0, 20.0), (150.0, 120.0), (40.0, 140.0)]
        .iter()
        .enumerate()
    {
        click(&mut e, Point::new(p.0, p.1), i as f64 * 500.0);
    }
    e.key_command(0x08);
    e.key_command(0x0D);
    assert_eq!(e.desktop.objects.len(), 1);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => {
            if let ShapeGeometry::Freeform(pts) = &s.geometry {
                assert_eq!(pts.len(), 3);
            } else {
                panic!();
            }
        }
        _ => panic!(),
    }
}

fn make_filled_freeform() -> Engine {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Freeform;
        s.drawing.fill_enabled = true;
        s.drawing.fill_color = "#3366FF".into();
    });
    for (i, p) in [
        (100.0, 100.0),
        (200.0, 100.0),
        (200.0, 200.0),
        (100.0, 200.0),
    ]
    .iter()
    .enumerate()
    {
        click(&mut e, Point::new(p.0, p.1), i as f64 * 500.0);
    }
    e.key_command(0x0D);
    assert_eq!(e.desktop.objects.len(), 1);
    e.set_tool(ToolKind::Select);
    e
}

fn freeform_points(obj: &Object) -> &[Point] {
    match &obj.geometry {
        ObjectGeometry::Shape(s) if s.kind == ShapeKind::Freeform => match &s.geometry {
            ShapeGeometry::Freeform(pts) => pts,
            _ => panic!("expected freeform geometry"),
        },
        _ => panic!("expected freeform shape"),
    }
}

#[test]
fn freeform_corners_can_be_moved_added_and_removed() {
    let mut e = make_filled_freeform();
    let id = e.desktop.objects[0].id;
    click_at(&mut e, Point::new(150.0, 150.0), 5000.0);
    assert_eq!(e.desktop.selected, vec![id]);
    assert_eq!(e.cursor_at(Point::new(100.0, 100.0)), CursorHint::Move);

    // Drag the first corner; the others stay put and undo restores it.
    drag(
        &mut e,
        Point::new(100.0, 100.0),
        Point::new(60.0, 80.0),
        5,
        6000.0,
    );
    {
        let pts = freeform_points(&e.desktop.objects[0]);
        assert_eq!(pts.len(), 4);
        assert!(
            (pts[0].x - 60.0).abs() < 0.05 && (pts[0].y - 80.0).abs() < 0.05,
            "dragged corner {:?}",
            pts[0]
        );
        assert!((pts[1].x - 200.0).abs() < 0.05 && (pts[1].y - 100.0).abs() < 0.05);
        assert!((pts[2].x - 200.0).abs() < 0.05 && (pts[2].y - 200.0).abs() < 0.05);
        assert!((pts[3].x - 100.0).abs() < 0.05 && (pts[3].y - 200.0).abs() < 0.05);
    }
    e.undo();
    {
        let pts = freeform_points(&e.desktop.objects[0]);
        assert!(
            (pts[0].x - 100.0).abs() < 0.05 && (pts[0].y - 100.0).abs() < 0.05,
            "undo restores the corner {:?}",
            pts[0]
        );
    }

    // Re-select, then double-click an edge (away from box handles) to add one.
    click_at(&mut e, Point::new(150.0, 150.0), 9000.0);
    assert_eq!(e.desktop.selected, vec![id]);
    let edge_point = Point::new(130.0, 100.0);
    click(&mut e, edge_point, 10000.0);
    click(&mut e, edge_point, 10100.0);
    {
        let pts = freeform_points(&e.desktop.objects[0]);
        assert_eq!(pts.len(), 5, "double-click on edge adds a corner");
        assert!(pts
            .iter()
            .any(|p| (p.x - 130.0).abs() < 0.2 && (p.y - 100.0).abs() < 0.2));
    }

    // Alt+click removes the inserted corner (never below three corners).
    let alt = Mods {
        alt: true,
        ..Default::default()
    };
    let ev = e.pointer_down(PointerButton::Left, edge_point, alt, 10200.0, &NoScreen);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    let _ = e.pointer_up(PointerButton::Left, edge_point, alt, 10220.0, &NoScreen);
    assert_eq!(freeform_points(&e.desktop.objects[0]).len(), 4);
}

#[test]
fn freeform_rotated_corner_edit_keeps_other_corners_in_place() {
    let mut e = make_filled_freeform();
    let id = e.desktop.objects[0].id;
    click_at(&mut e, Point::new(150.0, 150.0), 5000.0);
    assert_eq!(e.desktop.selected, vec![id]);

    // Rotate 90° using the rotate handle.
    let b = e.desktop.objects[0].local_bounds();
    let pivot = b.center();
    let rot_handle = Point::new(b.x + b.w / 2.0, b.y - 28.0);
    e.pointer_down(PointerButton::Left, rot_handle, mods(), 6000.0, &NoScreen);
    e.pointer_move(Point::new(pivot.x + 120.0, pivot.y), mods(), 6020.0);
    e.pointer_up(
        PointerButton::Left,
        Point::new(pivot.x + 120.0, pivot.y),
        mods(),
        6040.0,
        &NoScreen,
    );
    assert!((e.desktop.objects[0].rotation - 90.0).abs() < 0.5);

    let before_obj = e.desktop.objects[0].clone();
    let before_world: Vec<Point> = freeform_points(&before_obj)
        .iter()
        .map(|p| before_obj.local_to_world(*p))
        .collect();
    let grabbable = before_world[0];
    let target = Point::new(grabbable.x + 30.0, grabbable.y + 20.0);
    assert_eq!(e.cursor_at(grabbable), CursorHint::Move);
    drag(&mut e, grabbable, target, 4, 7000.0);

    let after_obj = e.desktop.objects[0].clone();
    let after_world: Vec<Point> = freeform_points(&after_obj)
        .iter()
        .map(|p| after_obj.local_to_world(*p))
        .collect();
    assert!(
        (after_world[0].x - target.x).abs() < 0.5 && (after_world[0].y - target.y).abs() < 0.5,
        "dragged corner {:?} should reach {target:?}",
        after_world[0]
    );
    for j in 1..before_world.len() {
        assert!(
            (after_world[j].x - before_world[j].x).abs() < 0.2
                && (after_world[j].y - before_world[j].y).abs() < 0.2,
            "corner {j} moved: {:?} -> {:?}",
            before_world[j],
            after_world[j]
        );
    }

    // Undo restores the rotated shape as it was before the corner drag.
    e.undo();
    assert!((e.desktop.objects[0].rotation - 90.0).abs() < 0.5);
    let restored = e.desktop.objects[0].clone();
    let restored_world: Vec<Point> = freeform_points(&restored)
        .iter()
        .map(|p| restored.local_to_world(*p))
        .collect();
    for (a, b) in restored_world.iter().zip(before_world.iter()) {
        assert!(
            (a.x - b.x).abs() < 0.2 && (a.y - b.y).abs() < 0.2,
            "undo restores corners: {a:?} vs {b:?}"
        );
    }
}

#[test]
fn shape_fill_uses_configured_fill_colour() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Rectangle;
        s.drawing.fill_enabled = true;
        s.drawing.fill_color = "#34C759".into();
    });
    drag(
        &mut e,
        Point::new(100.0, 100.0),
        Point::new(260.0, 200.0),
        4,
        0.0,
    );
    if let ObjectGeometry::Shape(s) = &e.desktop.objects[0].geometry {
        assert_eq!(s.fill, Some([0x34, 0xC7, 0x59]));
    } else {
        panic!();
    }
    // The fill toggle from the toolbar disables fill for new shapes.
    e.set_fill_enabled(false);
    drag(
        &mut e,
        Point::new(300.0, 100.0),
        Point::new(400.0, 200.0),
        4,
        1000.0,
    );
    if let ObjectGeometry::Shape(s) = &e.desktop.objects[1].geometry {
        assert!(s.fill.is_none());
    } else {
        panic!();
    }
}

// ---------------------------------------------------------------------------
// Text, sticky notes, markers
// ---------------------------------------------------------------------------

fn text_object(e: &Engine) -> &TextData {
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Text(t) => t,
        other => panic!("expected text, got {other:?}"),
    }
}

#[test]
fn text_tool_creates_multiline_text_with_caret_editing() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Text;
        s.drawing.font_size = 32.0;
        s.drawing.color = "#FFFFFF".into();
    });
    let mut ev = e.pointer_down(
        PointerButton::Left,
        Point::new(200.0, 300.0),
        mods(),
        1000.0,
        &NoScreen,
    );
    ev.extend(e.pointer_up(
        PointerButton::Left,
        Point::new(200.0, 300.0),
        mods(),
        1040.0,
        &NoScreen,
    ));
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::TextEditingChanged(true)
    )));
    assert!(e.is_text_editing());
    assert_eq!(
        e.desktop.objects.len(),
        1,
        "placeholder object exists while typing"
    );

    for ch in "Hello".chars() {
        e.text_input_char(ch);
    }
    e.text_input_key(0x0D); // newline
    for ch in "World".chars() {
        e.text_input_char(ch);
    }
    assert_eq!(text_object(&e).text, "Hello\nWorld");
    let two_line_height = text_object(&e).layout_size[1];
    assert!(
        two_line_height > 60.0,
        "two lines of 32px text should be taller than 60px: {two_line_height}"
    );

    // Caret movement + insertion in the middle of "World".
    e.text_input_key(0x25); // left (before 'd')
    e.text_input_char('!');
    assert_eq!(text_object(&e).text, "Hello\nWorl!d");
    e.text_input_key(0x08); // backspace removes '!'
    assert_eq!(text_object(&e).text, "Hello\nWorld");
    e.text_input_key(0x2E); // delete removes 'd'
    assert_eq!(text_object(&e).text, "Hello\nWorl");
    e.text_input_key(0x27); // right at end stays at end
    e.text_input_char('d');

    // Caret visual exists while editing.
    assert!(e.caret_screen_point().is_some());

    // Commit with Escape.
    let ev = e.text_input_key(0x1B);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::TextEditingChanged(false)
    )));
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    assert!(!e.is_text_editing());
    assert_eq!(text_object(&e).text, "Hello\nWorld");
    assert!(e.desktop.history.can_undo());

    // Undo removes the new text object, redo restores it.
    e.undo();
    assert_eq!(e.desktop.objects.len(), 0);
    e.redo();
    assert_eq!(e.desktop.objects.len(), 1);

    // Clicking the existing text edits it again; clicking empty space creates a new empty text that is discarded on commit.
    e.pointer_down(
        PointerButton::Left,
        Point::new(230.0, 320.0),
        mods(),
        3000.0,
        &NoScreen,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(230.0, 320.0),
        mods(),
        3040.0,
        &NoScreen,
    );
    assert!(e.is_text_editing());
    e.text_input_char('?');
    e.finish_text_edit(true);
    assert!(text_object(&e).text.ends_with('?'));

    // New empty text is removed cleanly and doesn't add a history entry.
    let depth_before = e.desktop.history.undo_depth();
    let count_before = e.desktop.objects.len();
    let mut ev = e.pointer_down(
        PointerButton::Left,
        Point::new(700.0, 700.0),
        mods(),
        4000.0,
        &NoScreen,
    );
    ev.extend(e.pointer_up(
        PointerButton::Left,
        Point::new(700.0, 700.0),
        mods(),
        4040.0,
        &NoScreen,
    ));
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::TextEditingChanged(true)
    )));
    assert_eq!(e.desktop.objects.len(), count_before + 1);
    e.finish_text_edit(true);
    assert_eq!(
        e.desktop.objects.len(),
        count_before,
        "empty new text is discarded"
    );
    assert_eq!(
        e.desktop.history.undo_depth(),
        depth_before,
        "discarded empty text should not add history"
    );
}

#[test]
fn text_toolbox_switching_commits_edit() {
    let mut e = make_engine(ToolKind::Text);
    click(&mut e, Point::new(100.0, 100.0), 0.0);
    e.text_input_char('A');
    assert!(e.is_text_editing());
    let ev = e.set_tool(ToolKind::Pen);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::TextEditingChanged(false)
    )));
    assert!(!e.is_text_editing());
    assert_eq!(e.desktop.objects.len(), 1);
}

#[test]
fn importing_a_session_reports_text_edit_closure() {
    let mut e = make_engine(ToolKind::Text);
    click(&mut e, Point::new(120.0, 120.0), 0.0);
    e.text_input_char('Z');
    assert!(e.is_text_editing(), "text edit should be active");
    let data = e.export_session("target", 123);
    let events = e.import_session(&data).expect("import must succeed");
    assert!(
        has_event(&events, |x| matches!(
            x,
            EngineEvent::TextEditingChanged(false)
        )),
        "import must surface the TextEditingChanged(false) event so the hidden input closes"
    );
    assert!(!e.is_text_editing());
}

#[test]
fn sticky_note_creation_editing_and_auto_growth() {
    let mut e = make_engine(ToolKind::StickyNote);
    let ev = click(&mut e, Point::new(300.0, 300.0), 1000.0);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::TextEditingChanged(true)
    )));
    assert_eq!(e.desktop.objects.len(), 1);
    let initial_h = match &e.desktop.objects[0].geometry {
        ObjectGeometry::Sticky(s) => {
            assert_eq!(s.rect, Rect::from_xywh(300.0, 300.0, 232.0, 148.0));
            s.rect.h
        }
        _ => panic!(),
    };
    for line in 0..9 {
        for ch in format!("note line {line}").chars() {
            e.text_input_char(ch);
        }
        if line < 8 {
            e.text_input_key(0x0D);
        }
    }
    let grown_h = match &e.desktop.objects[0].geometry {
        ObjectGeometry::Sticky(s) => s.rect.h,
        _ => panic!(),
    };
    assert!(
        grown_h > initial_h,
        "sticky note should grow to fit text: {initial_h} -> {grown_h}"
    );
    e.text_input_key(0x08);
    e.finish_text_edit(true);
    assert!(!e.is_text_editing());
    // Editing an existing sticky note by clicking it.
    e.pointer_down(
        PointerButton::Left,
        Point::new(320.0, 320.0),
        mods(),
        5000.0,
        &NoScreen,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(320.0, 320.0),
        mods(),
        5040.0,
        &NoScreen,
    );
    assert!(e.is_text_editing());
    e.text_input_char('!');
    e.finish_text_edit(true);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Sticky(s) => assert!(s.text.ends_with('!')),
        _ => panic!(),
    }
    // Undo removes the note (the initial creation was recorded as one history step plus edits).
    while e
        .undo()
        .iter()
        .any(|x| matches!(x, EngineEvent::DocumentChanged { .. }))
        && !e.desktop.objects.is_empty()
    {}
    assert!(e.desktop.objects.is_empty());
}

#[test]
fn numbered_markers_increment_and_reset() {
    let mut e = make_engine(ToolKind::NumberedMarker);
    for i in 0..3 {
        click(
            &mut e,
            Point::new(100.0 + i as f32 * 80.0, 100.0),
            i as f64 * 500.0,
        );
    }
    let labels: Vec<String> = e
        .desktop
        .objects
        .iter()
        .map(|o| match &o.geometry {
            ObjectGeometry::Marker(m) => m.label.clone(),
            _ => panic!(),
        })
        .collect();
    assert_eq!(labels, vec!["1", "2", "3"]);
    e.undo();
    assert_eq!(e.desktop.objects.len(), 2);
    click(&mut e, Point::new(400.0, 100.0), 3000.0);
    let last_label = match &e.desktop.objects[2].geometry {
        ObjectGeometry::Marker(m) => m.label.clone(),
        _ => panic!(),
    };
    assert_eq!(last_label, "4", "numbers stay unique after undo");
    e.clear_all();
    assert!(e.desktop.objects.is_empty());
    click(&mut e, Point::new(120.0, 120.0), 4000.0);
    let first_after_clear = match &e.desktop.objects[0].geometry {
        ObjectGeometry::Marker(m) => m.label.clone(),
        _ => panic!(),
    };
    assert_eq!(first_after_clear, "1", "clear_all resets numbering");
    // Clear all is undoable.
    e.undo();
    assert!(e.desktop.objects.is_empty());
}

// ---------------------------------------------------------------------------
// Additional tools
// ---------------------------------------------------------------------------

#[test]
fn eraser_removes_objects_under_the_cursor_with_undo() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Rectangle;
        s.drawing.fill_enabled = true;
    });
    drag(
        &mut e,
        Point::new(100.0, 100.0),
        Point::new(220.0, 200.0),
        4,
        0.0,
    );
    drag(
        &mut e,
        Point::new(500.0, 100.0),
        Point::new(620.0, 200.0),
        4,
        1000.0,
    );
    assert_eq!(e.desktop.objects.len(), 2);
    e.set_tool(ToolKind::Eraser);
    // Single drag across both rectangles removes both in one history step.
    drag(
        &mut e,
        Point::new(160.0, 150.0),
        Point::new(560.0, 150.0),
        30,
        2000.0,
    );
    assert_eq!(e.desktop.objects.len(), 0);
    e.undo();
    assert_eq!(
        e.desktop.objects.len(),
        2,
        "one undo restores everything erased by the gesture"
    );
    e.redo();
    assert_eq!(e.desktop.objects.len(), 0);
}

#[test]
fn colour_picker_picks_colour_remembers_it_and_returns_to_previous_tool() {
    let mut e = make_engine(ToolKind::Pen);
    e.set_tool(ToolKind::ColorPicker);
    let fake = FakeScreen {
        color: Some([0x12, 0x34, 0x56]),
        ..Default::default()
    };
    let ev = e.pointer_down(
        PointerButton::Left,
        Point::new(300.0, 300.0),
        mods(),
        100.0,
        &fake,
    );
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::ParamsChanged(_)
    )));
    assert_eq!(e.params.color, [0x12, 0x34, 0x56]);
    assert_eq!(
        e.params.tool,
        ToolKind::Pen,
        "picker returns to the previous tool"
    );
    assert_eq!(e.params.recent_colors[0], "#123456");
    assert_eq!(e.cursor_at(Point::new(10.0, 10.0)), CursorHint::Crosshair); // pen again

    // Picker failure keeps the previous colour and reports a toast.
    e.set_color([255, 0, 0]);
    e.set_tool(ToolKind::ColorPicker);
    let ev = e.pointer_down(
        PointerButton::Left,
        Point::new(300.0, 300.0),
        mods(),
        200.0,
        &FakeScreen::default(),
    );
    assert!(has_event(&ev, |x| matches!(x, EngineEvent::Toast(_))));
    assert_eq!(e.params.color, [255, 0, 0]);
    assert_eq!(e.params.tool, ToolKind::Pen);
}

#[test]
fn recent_colors_keep_the_documented_twenty_entries() {
    let mut e = make_engine(ToolKind::Pen);
    e.params.recent_colors = (0..20)
        .map(|i| format!("#{:02X}{:02X}00", i * 10, 255 - i * 8))
        .collect();
    let before: Vec<String> = e.params.recent_colors.clone();
    e.set_color([1, 2, 3]);
    assert_eq!(
        e.params.recent_colors.len(),
        luma_overlay_lib::config::settings::RECENT_COLORS_LIMIT
    );
    assert_eq!(e.params.recent_colors[0], "#010203");
    // The newest 19 previous entries survive; only the oldest falls off.
    assert_eq!(e.params.recent_colors[1..], before[..19]);
}

#[test]
fn screenshot_tool_emits_capture_and_returns_to_previous_tool() {
    let mut e = make_engine(ToolKind::Highlighter);
    e.set_tool(ToolKind::Screenshot);
    let cap = ScreenCapture {
        width: 2,
        height: 2,
        rgba: vec![255; 16],
    };
    let fake = FakeScreen {
        capture: Some(cap.clone()),
        ..Default::default()
    };
    let mut ev = e.pointer_down(
        PointerButton::Left,
        Point::new(100.0, 150.0),
        mods(),
        0.0,
        &fake,
    );
    ev.extend(e.pointer_move(Point::new(200.0, 220.0), mods(), 50.0));
    ev.extend(e.pointer_up(
        PointerButton::Left,
        Point::new(250.0, 230.0),
        mods(),
        80.0,
        &fake,
    ));
    let shot = ev
        .iter()
        .find_map(|x| {
            if let EngineEvent::ScreenshotCaptured(r) = x {
                Some(r.clone())
            } else {
                None
            }
        })
        .expect("screenshot event");
    assert_eq!(
        shot.region_canvas,
        Rect::from_xywh(100.0, 150.0, 150.0, 80.0)
    );
    assert_eq!(shot.region_screen, shot.region_canvas);
    assert_eq!(shot.capture, cap);
    assert_eq!(e.params.tool, ToolKind::Highlighter);

    // Too-small regions are ignored and keep the tool active.
    let mut e = make_engine(ToolKind::Screenshot);
    let fake = FakeScreen {
        capture: Some(cap),
        ..Default::default()
    };
    click(&mut e, Point::new(50.0, 50.0), 0.0);
    assert_eq!(e.params.tool, ToolKind::Screenshot);
    assert!(fake.captured_rect.borrow().is_none());
}

#[test]
fn laser_pointer_trail_animates_and_expires() {
    let mut e = make_engine(ToolKind::Laser);
    for i in 0..10 {
        e.pointer_move(
            Point::new(100.0 + i as f32 * 10.0, 100.0),
            mods(),
            1000.0 + i as f64 * 16.0,
        );
    }
    assert!(e.has_animation(1100.0));
    let last_point_time = 1000.0 + 9.0 * 16.0;
    // Just before the last point's trail expires, it is still animating; afterwards it is gone.
    assert!(e.has_animation(last_point_time + 600.0));
    assert!(
        !e.has_animation(last_point_time + 651.0),
        "laser trail expires after its lifetime"
    );
    let mut pm = tiny_skia::Pixmap::new(400, 300).unwrap();
    let opts = RenderOptions {
        now_ms: 1100.0,
        show_interaction_ui: true,
        allow_grid: false,
        grid_light: true,
        caret_visible: false,
        accent: [10, 132, 255],
    };
    let animating = e.render_active(&mut pm, Point::new(0.0, 0.0), (400, 300), &opts);
    assert!(animating, "render_active reports active laser animation");
    let lit = pm.data().chunks(4).filter(|p| p[3] > 10).count();
    assert!(lit > 100, "laser trail should draw visible pixels: {lit}");
    // After expiry no animation remains and the trail is pruned.
    e.render_active(
        &mut pm,
        Point::new(0.0, 0.0),
        (400, 300),
        &RenderOptions {
            now_ms: 5000.0,
            ..opts
        },
    );
    assert!(!e.has_animation(5000.0));
    // Laser points are transient: they never become persistent objects.
    assert!(e.desktop.objects.is_empty());
}

#[test]
fn laser_trail_fades_smoothly_and_clears_on_tool_switch() {
    let mut e = make_engine(ToolKind::Laser);
    for i in 0..10 {
        e.pointer_move(
            Point::new(100.0 + i as f32 * 12.0, 100.0 + ((i % 3) as f32) * 8.0),
            mods(),
            1000.0 + i as f64 * 16.0,
        );
    }
    let opts = |now_ms: f64| RenderOptions {
        now_ms,
        show_interaction_ui: false,
        allow_grid: false,
        grid_light: true,
        caret_visible: false,
        accent: [10, 132, 255],
    };
    let alpha_sum = |pixmap: &tiny_skia::Pixmap| -> u64 {
        pixmap.data().chunks_exact(4).map(|p| u64::from(p[3])).sum()
    };

    // Each rendered frame uses the current time: the trail must visibly fade
    // from frame to frame, not stay frozen until the next input event.
    let mut early = tiny_skia::Pixmap::new(400, 300).unwrap();
    e.render_active(&mut early, Point::new(0.0, 0.0), (400, 300), &opts(1200.0));
    let alpha_early = alpha_sum(&early);
    let mut late = tiny_skia::Pixmap::new(400, 300).unwrap();
    e.render_active(&mut late, Point::new(0.0, 0.0), (400, 300), &opts(1600.0));
    let alpha_late = alpha_sum(&late);
    assert!(alpha_early > 0, "laser frame should draw pixels");
    assert!(
        alpha_late > 0 && alpha_late < alpha_early,
        "laser trail should fade over time: {alpha_early} -> {alpha_late}"
    );

    // A final animation frame after expiry erases the trail completely.
    let mut cleanup = tiny_skia::Pixmap::new(400, 300).unwrap();
    let animating = e.render_active(
        &mut cleanup,
        Point::new(0.0, 0.0),
        (400, 300),
        &opts(1900.0),
    );
    assert!(
        !animating,
        "expired laser needs no more frames after cleanup"
    );
    assert_eq!(alpha_sum(&cleanup), 0, "expired laser trail must be erased");

    // Picking another tool clears any remaining laser trail immediately.
    e.pointer_move(Point::new(150.0, 120.0), mods(), 2000.0);
    assert_eq!(e.laser_point_count(), 1);
    e.set_tool(ToolKind::Pen);
    assert_eq!(e.laser_point_count(), 0);
    assert!(!e.has_animation(2000.0));
}

#[test]
fn spotlight_ruler_and_sticky_objects_render() {
    let mut e = make_engine(ToolKind::Spotlight);
    drag(
        &mut e,
        Point::new(120.0, 100.0),
        Point::new(280.0, 220.0),
        6,
        0.0,
    );
    assert!(
        matches!(&e.desktop.objects[0].geometry, ObjectGeometry::Spotlight(s) if s.hole == Rect::from_xywh(120.0, 100.0, 160.0, 120.0))
    );

    e.set_tool(ToolKind::Ruler);
    drag(
        &mut e,
        Point::new(100.0, 300.0),
        Point::new(420.0, 500.0),
        6,
        2000.0,
    );
    match &e.desktop.objects[1].geometry {
        ObjectGeometry::Ruler(r) => {
            assert!((r.start.x - 100.0).abs() < 0.01 && (r.end.x - 420.0).abs() < 0.01);
        }
        _ => panic!(),
    }

    e.set_tool(ToolKind::StickyNote);
    drag(
        &mut e,
        Point::new(500.0, 300.0),
        Point::new(760.0, 460.0),
        6,
        3000.0,
    );
    // Dragging a note starts text editing; commit it in place.
    e.finish_text_edit(true);
    match &e.desktop.objects[2].geometry {
        ObjectGeometry::Sticky(s) => {
            assert!(s.rect.w >= 240.0 && s.rect.h >= 140.0);
        }
        _ => panic!(),
    }

    // Everything renders onto one surface without panicking and leaves ink.
    let mut pm = tiny_skia::Pixmap::new(900, 650).unwrap();
    let opts = RenderOptions {
        now_ms: 5000.0,
        show_interaction_ui: false,
        allow_grid: false,
        grid_light: true,
        caret_visible: false,
        accent: [10, 132, 255],
    };
    e.render_active(&mut pm, Point::new(0.0, 0.0), (900, 650), &opts);
    let covered = pm.data().chunks(4).filter(|p| p[3] > 20).count();
    assert!(
        covered > 30_000,
        "spotlight backdrop + note + ruler should cover pixels: {covered}"
    );
}

// ---------------------------------------------------------------------------
// Selection, transforms, clipboard
// ---------------------------------------------------------------------------

fn filled_rect_engine() -> Engine {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Rectangle;
        s.drawing.fill_enabled = true;
        s.drawing.size = 4.0;
    });
    drag(
        &mut e,
        Point::new(100.0, 100.0),
        Point::new(300.0, 220.0),
        6,
        0.0,
    );
    e.set_tool(ToolKind::Select);
    e
}

#[test]
fn select_tool_moves_resizes_and_rotates_objects() {
    let mut e = filled_rect_engine();
    let id = e.desktop.objects[0].id;
    // Local bounds of a 200x120 rect with 4px stroke: inflated by 2px.
    assert_eq!(
        e.desktop.objects[0].local_bounds(),
        Rect::from_xywh(98.0, 98.0, 204.0, 124.0)
    );

    // Click selects the object.
    click_at(&mut e, Point::new(200.0, 160.0), 1000.0);
    assert_eq!(e.desktop.selected, vec![id]);
    assert_eq!(e.cursor_at(Point::new(200.0, 160.0)), CursorHint::Move);

    // Drag moves it; Shift locks the axis.
    drag(
        &mut e,
        Point::new(200.0, 160.0),
        Point::new(260.0, 190.0),
        8,
        2000.0,
    );
    let b = e.desktop.objects[0].local_bounds();
    assert!(
        (b.x - 158.0).abs() < 0.01 && (b.y - 128.0).abs() < 0.01,
        "moved bounds {b:?}"
    );
    // One undo returns to the original position in a single step.
    e.undo();
    let b = e.desktop.objects[0].local_bounds();
    assert!(
        (b.x - 98.0).abs() < 0.01,
        "undo should restore position: {b:?}"
    );
    e.redo();
    assert!((e.desktop.objects[0].local_bounds().x - 158.0).abs() < 0.01);

    // Shift-drag locks to horizontal movement.
    e.undo();
    e.pointer_down(
        PointerButton::Left,
        Point::new(200.0, 160.0),
        mods(),
        3000.0,
        &NoScreen,
    );
    e.pointer_move(
        Point::new(250.0, 190.0),
        Mods {
            shift: true,
            ..Default::default()
        },
        3020.0,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(250.0, 190.0),
        mods(),
        3040.0,
        &NoScreen,
    );
    let b = e.desktop.objects[0].local_bounds();
    assert!(
        (b.x - 148.0).abs() < 0.01 && (b.y - 98.0).abs() < 0.01,
        "shift should lock movement to x: {b:?}"
    );
    e.undo();
    let b = e.desktop.objects[0].local_bounds();
    assert_eq!((b.x, b.y), (98.0, 98.0));

    // After the shift-drag undo, select the object again (undo clears selection).
    click_at(&mut e, Point::new(200.0, 160.0), 3500.0);
    assert_eq!(e.desktop.selected.len(), 1);

    // Resize using the bottom-right handle: (302, 222).
    assert_eq!(
        e.cursor_at(Point::new(302.0, 222.0)),
        CursorHint::ResizeNWSE
    );
    e.pointer_down(
        PointerButton::Left,
        Point::new(302.0, 222.0),
        mods(),
        4000.0,
        &NoScreen,
    );
    e.pointer_move(Point::new(402.0, 272.0), mods(), 4020.0);
    e.pointer_up(
        PointerButton::Left,
        Point::new(402.0, 272.0),
        mods(),
        4040.0,
        &NoScreen,
    );
    let b2 = e.desktop.objects[0].local_bounds();
    // The anchor is the inflated bounds corner; stroke-width scaling can shift it by a fraction of a pixel.
    assert!(
        (b2.x - 98.0).abs() < 0.2 && (b2.y - 98.0).abs() < 0.2,
        "anchor stays fixed: {b2:?}"
    );
    assert!(
        (b2.w - 304.0).abs() < 1.0 && (b2.h - 174.0).abs() < 1.0,
        "resized bounds {b2:?}"
    );
    // Undo of the resize clears selection; the object stays selected after re-selecting.
    e.undo();
    assert_eq!(
        e.desktop.objects[0].local_bounds(),
        Rect::from_xywh(98.0, 98.0, 204.0, 124.0)
    );
    click_at(&mut e, Point::new(200.0, 160.0), 4500.0);
    assert_eq!(e.desktop.selected.len(), 1);

    // Rotate using the handle above the top edge.
    let b = e.desktop.objects[0].local_bounds();
    let pivot = b.center();
    let rotate_handle = Point::new(b.x + b.w / 2.0, b.y - 28.0);
    assert_eq!(e.cursor_at(rotate_handle), CursorHint::Hand);
    e.pointer_down(
        PointerButton::Left,
        rotate_handle,
        mods(),
        5000.0,
        &NoScreen,
    );
    // Drag to directly right of the pivot → +90° from the initial -90° angle.
    e.pointer_move(Point::new(pivot.x + 120.0, pivot.y), mods(), 5020.0);
    e.pointer_up(
        PointerButton::Left,
        Point::new(pivot.x + 120.0, pivot.y),
        mods(),
        5040.0,
        &NoScreen,
    );
    let rot = e.desktop.objects[0].rotation;
    assert!(
        (rot - 90.0).abs() < 0.5,
        "rotation should be ~90°, got {rot}"
    );
    // World AABB is now tall instead of wide.
    let aabb = e.desktop.objects[0].world_aabb();
    assert!(aabb.h > aabb.w, "rotated rect should be taller: {aabb:?}");
    // Originating point (old bottom-left corner) is no longer inside the shape.
    assert!(!e.desktop.objects[0].hit_test(Point::new(110.0, 210.0), 0.0));
    e.undo();
    assert_eq!(e.desktop.objects[0].rotation, 0.0);
}

#[test]
fn multi_select_marquee_copy_paste_duplicate_and_delete() {
    let mut e = filled_rect_engine();
    e.set_tool(ToolKind::Rectangle);
    drag(
        &mut e,
        Point::new(500.0, 300.0),
        Point::new(650.0, 420.0),
        4,
        1000.0,
    );
    assert_eq!(e.desktop.objects.len(), 2);
    e.set_tool(ToolKind::Select);

    // Marquee over empty space selects both.
    drag(
        &mut e,
        Point::new(40.0, 40.0),
        Point::new(760.0, 500.0),
        8,
        2000.0,
    );
    assert_eq!(e.desktop.selected.len(), 2);
    // Moving one moves the whole selection.
    drag(
        &mut e,
        Point::new(200.0, 160.0),
        Point::new(230.0, 175.0),
        6,
        3000.0,
    );
    let x1 = e.desktop.objects[0].local_bounds().x;
    let x2 = e.desktop.objects[1].local_bounds().x;
    assert!(
        (x1 - 128.0).abs() < 0.01 && (x2 - 528.0).abs() < 0.01,
        "{x1} {x2}"
    );

    // Copy + paste twice cascades with +24px offsets and selects pasted objects.
    let ev = e.copy_selection();
    assert!(has_event(&ev, |x| matches!(x, EngineEvent::Toast(_))));
    e.paste_clipboard();
    assert_eq!(e.desktop.objects.len(), 4);
    assert_eq!(e.desktop.selected.len(), 2);
    let pasted = e
        .desktop
        .objects
        .iter()
        .find(|o| o.id == e.desktop.selected[0])
        .unwrap()
        .local_bounds();
    let source = e.desktop.objects[0].local_bounds();
    assert!(
        (pasted.x - (source.x + 24.0)).abs() < 0.01,
        "paste offset 24px: {} vs {}",
        pasted.x,
        source.x
    );
    e.paste_clipboard();
    assert_eq!(e.desktop.objects.len(), 6);
    let third = e
        .desktop
        .objects
        .iter()
        .find(|o| o.id == e.desktop.selected[0])
        .unwrap()
        .local_bounds();
    assert!(
        (third.x - (source.x + 48.0)).abs() < 0.01,
        "repeated paste cascades: {}",
        third.x
    );

    // Duplicate adds offset copies selected, without touching the clipboard.
    e.duplicate_selection();
    assert_eq!(e.desktop.objects.len(), 8);
    assert_eq!(e.desktop.selected.len(), 2);
    // Delete removes the selection in one undoable step.
    e.delete_selection();
    assert_eq!(e.desktop.objects.len(), 6);
    assert!(e.desktop.selected.is_empty());
    e.undo();
    assert_eq!(e.desktop.objects.len(), 8);

    // Select all selects every object; right click clears selection.
    e.select_all();
    assert_eq!(e.desktop.selected.len(), 8);
    e.pointer_down(
        PointerButton::Right,
        Point::new(10.0, 10.0),
        mods(),
        9000.0,
        &NoScreen,
    );
    assert!(e.desktop.selected.is_empty());

    // Empty marquee (click on empty) clears selection.
    e.select_all();
    click_at(&mut e, Point::new(900.0, 800.0), 9500.0);
    assert!(e.desktop.selected.is_empty());

    // Shift-click toggles membership on a clean two-object canvas.
    let mut e = filled_rect_engine();
    e.set_tool(ToolKind::Rectangle);
    drag(
        &mut e,
        Point::new(500.0, 300.0),
        Point::new(650.0, 420.0),
        4,
        1000.0,
    );
    e.set_tool(ToolKind::Select);
    let id_a = e.desktop.objects[0].id;
    let id_b = e.desktop.objects[1].id;
    click_at(&mut e, Point::new(200.0, 160.0), 2000.0);
    assert_eq!(e.desktop.selected, vec![id_a]);
    let shift = Mods {
        shift: true,
        ..Default::default()
    };
    e.pointer_down(
        PointerButton::Left,
        Point::new(560.0, 360.0),
        shift,
        2100.0,
        &NoScreen,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(560.0, 360.0),
        shift,
        2120.0,
        &NoScreen,
    );
    assert_eq!(e.desktop.selected.len(), 2);
    assert!(e.desktop.selected.contains(&id_a) && e.desktop.selected.contains(&id_b));
    // Shift-clicking an already selected object removes it from the selection.
    e.pointer_down(
        PointerButton::Left,
        Point::new(200.0, 160.0),
        shift,
        2200.0,
        &NoScreen,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(200.0, 160.0),
        shift,
        2220.0,
        &NoScreen,
    );
    assert_eq!(e.desktop.selected, vec![id_b]);
}

#[test]
fn double_click_on_text_with_select_tool_edits_it() {
    let mut e = make_engine(ToolKind::Text);
    click(&mut e, Point::new(100.0, 100.0), 0.0);
    for ch in "Edit me".chars() {
        e.text_input_char(ch);
    }
    e.finish_text_edit(true);
    e.set_tool(ToolKind::Select);
    // Two clicks within 480 ms at the same point.
    e.pointer_down(
        PointerButton::Left,
        Point::new(140.0, 118.0),
        mods(),
        2000.0,
        &NoScreen,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(140.0, 118.0),
        mods(),
        2020.0,
        &NoScreen,
    );
    e.pointer_down(
        PointerButton::Left,
        Point::new(140.0, 118.0),
        mods(),
        2200.0,
        &NoScreen,
    );
    assert!(
        e.is_text_editing(),
        "double click should start editing the text object"
    );
    e.text_input_char('!');
    e.finish_text_edit(true);
    if let ObjectGeometry::Text(t) = &e.desktop.objects[0].geometry {
        assert!(t.text.ends_with('!'));
    } else {
        panic!();
    }
}

#[test]
fn interactive_mode_override_forces_select_behaviour() {
    let mut e = filled_rect_engine();
    e.set_tool(ToolKind::Pen);
    e.set_force_select(true);
    assert_eq!(e.effective_tool(), ToolKind::Select);
    let before = e.desktop.objects.len();
    let _ev = drag(
        &mut e,
        Point::new(700.0, 600.0),
        Point::new(800.0, 650.0),
        5,
        1000.0,
    );
    assert_eq!(
        e.desktop.objects.len(),
        before,
        "no stroke may be created in forced select mode"
    );
    assert!(
        e.desktop.selected.is_empty(),
        "dragging on empty space only clears/marquees selection"
    );
    // Existing objects can still be selected and moved.
    e.pointer_down(
        PointerButton::Left,
        Point::new(200.0, 160.0),
        Mods::default(),
        2000.0,
        &NoScreen,
    );
    e.pointer_move(Point::new(230.0, 160.0), Mods::default(), 2020.0);
    e.pointer_up(
        PointerButton::Left,
        Point::new(230.0, 160.0),
        Mods::default(),
        2040.0,
        &NoScreen,
    );
    assert!((e.desktop.objects[0].local_bounds().x - 128.0).abs() < 0.01);
    // Leaving the override restores the pen.
    e.set_force_select(false);
    assert_eq!(e.effective_tool(), ToolKind::Pen);
}

// ---------------------------------------------------------------------------
// View transform & wheel gestures
// ---------------------------------------------------------------------------

#[test]
fn zoom_keeps_point_under_cursor_and_pan_wheel_gestures_work() {
    let mut e = make_engine(ToolKind::Pen);
    let anchor = Point::new(500.0, 400.0);
    e.zoom_at(anchor, 2.0);
    assert!((e.desktop.view.zoom - 2.0).abs() < 0.001);
    let under = e.screen_to_canvas(anchor);
    assert!(
        (under.x - 500.0).abs() < 0.01 && (under.y - 400.0).abs() < 0.01,
        "canvas point under cursor must stay fixed: {under:?}"
    );
    let back = e.canvas_to_screen(under);
    assert!(back.distance(anchor) < 0.01);

    // Ctrl+wheel zooms around the pointer.
    let before = e.desktop.view.zoom;
    e.pointer_wheel(
        anchor,
        120.0,
        0.0,
        Mods {
            ctrl: true,
            ..Default::default()
        },
    );
    assert!(
        (e.desktop.view.zoom - before * 1.12).abs() < 0.01,
        "ctrl+wheel should zoom ~12% per notch: {} -> {}",
        before,
        e.desktop.view.zoom
    );
    // Zoom clamps to the configured limits (wide defaults: 0.01 .. 32.0).
    let max_zoom = AppSettings::default().mouse.max_zoom;
    let min_zoom = AppSettings::default().mouse.min_zoom;
    assert!(
        max_zoom >= 32.0 && min_zoom <= 0.01,
        "zoom limits should be wide by default"
    );
    for _ in 0..80 {
        e.pointer_wheel(
            anchor,
            120.0,
            0.0,
            Mods {
                ctrl: true,
                ..Default::default()
            },
        );
    }
    assert!((e.desktop.view.zoom - max_zoom).abs() < 0.001);
    for _ in 0..160 {
        e.pointer_wheel(
            anchor,
            -120.0,
            0.0,
            Mods {
                ctrl: true,
                ..Default::default()
            },
        );
    }
    assert!((e.desktop.view.zoom - min_zoom).abs() < 0.001);

    // Reset then test scroll panning: vertical scroll and shift+scroll horizontal.
    e.reset_view();
    assert_eq!(e.desktop.view.zoom, 1.0);
    assert_eq!(e.desktop.view.offset, Point::new(0.0, 0.0));
    e.pointer_wheel(anchor, 120.0, 0.0, Mods::default());
    assert!(
        (e.desktop.view.offset.y - 78.0).abs() < 0.01,
        "vertical pan: {:?}",
        e.desktop.view.offset
    );
    assert_eq!(e.desktop.view.offset.x, 0.0);
    e.pointer_wheel(
        anchor,
        120.0,
        0.0,
        Mods {
            shift: true,
            ..Default::default()
        },
    );
    assert!(
        (e.desktop.view.offset.x - -78.0).abs() < 0.01,
        "shift+wheel pans horizontally: {:?}",
        e.desktop.view.offset
    );
    // Horizontal wheel deltas pan horizontally.
    e.reset_view();
    e.pointer_wheel(anchor, 0.0, 120.0, Mods::default());
    assert!(e.desktop.view.offset.x < -70.0 && e.desktop.view.offset.y.abs() < 0.01);

    // Adjust-size wheel mode changes the tool size instead of the view.
    let mut e = make_engine_with(|s| {
        s.mouse.wheel_mode = WheelMode::AdjustSize;
        s.drawing.size = 4.0;
    });
    let ev = e.pointer_wheel(anchor, 120.0, 0.0, Mods::default());
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::ParamsChanged(_)
    )));
    assert!(e.params.size > 4.0);
    assert_eq!(e.desktop.view.offset, Point::new(0.0, 0.0));
    // Ignored mode leaves both alone.
    e.update_params({
        let mut s = AppSettings::default();
        s.mouse.wheel_mode = WheelMode::Ignore;
        s.drawing.size = 4.0;
        ToolParams::from_settings(&s)
    });
    e.pointer_wheel(anchor, 120.0, 0.0, Mods::default());
    assert_eq!(e.params.size, 4.0);
    assert_eq!(e.desktop.view.zoom, 1.0);
}

#[test]
fn zoomed_drawing_maps_screen_coordinates_to_canvas_and_renders_transformed() {
    let mut e = make_engine(ToolKind::Pen);
    e.zoom_at(Point::new(300.0, 200.0), 2.0);
    // Draw in screen space; the stored stroke should be in canvas coordinates.
    drag(
        &mut e,
        Point::new(300.0, 200.0),
        Point::new(500.0, 200.0),
        8,
        1000.0,
    );
    if let ObjectGeometry::Stroke(s) = &e.desktop.objects[0].geometry {
        let first = s.points.first().unwrap();
        let last = s.points.last().unwrap();
        assert!(
            (first.x - 300.0).abs() < 0.01,
            "zoom anchor maps to canvas 300: {}",
            first.x
        );
        assert!(
            (last.x - 400.0).abs() < 0.01,
            "100 screen px at 2x = 50 canvas px: {}",
            last.x
        );
    } else {
        panic!();
    }
    // Rendering the zoomed scene with an identity view would place the stroke at screen 600..700; sanity check that render_active covers pixels.
    let mut pm = tiny_skia::Pixmap::new(800, 500).unwrap();
    let opts = RenderOptions {
        now_ms: 3000.0,
        show_interaction_ui: true,
        allow_grid: false,
        grid_light: true,
        caret_visible: true,
        accent: [10, 132, 255],
    };
    e.render_active(&mut pm, Point::new(0.0, 0.0), (800, 500), &opts);
    let lit = pm.data().chunks(4).filter(|p| p[3] > 20).count();
    assert!(lit > 200, "zoomed stroke should be visible: {lit}");
    assert!(
        pm.data()[((200 * 800 + 400) * 4 + 3) as usize] > 100,
        "stroke passes through the zoom anchor in screen space"
    );
    e.reset_view();
}

// ---------------------------------------------------------------------------
// Panel canvas & cross-canvas clipboard
// ---------------------------------------------------------------------------

#[test]
fn panel_canvas_is_independent_and_clipboard_transfers_between_canvases() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.size = 6.0;
    });
    drag(
        &mut e,
        Point::new(100.0, 100.0),
        Point::new(300.0, 100.0),
        10,
        0.0,
    ); // desktop stroke
    e.set_panel_rect(Rect::from_xywh(400.0, 200.0, 600.0, 420.0));
    let ev = e.set_active_canvas(CanvasKind::Panel);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged {
            canvas: CanvasKind::Panel
        }
    )));
    // Screen (500,300) → panel-local canvas (100,100).
    drag(
        &mut e,
        Point::new(500.0, 300.0),
        Point::new(700.0, 300.0),
        10,
        1000.0,
    );
    assert_eq!(e.panel.objects.len(), 1);
    assert_eq!(e.desktop.objects.len(), 1);
    if let ObjectGeometry::Stroke(s) = &e.panel.objects[0].geometry {
        assert!(
            (s.points.first().unwrap().x - 100.0).abs() < 0.01,
            "panel canvas origin is the panel window: {:?}",
            s.points.first()
        );
    } else {
        panic!();
    }
    // Panel honours its own view transform.
    e.zoom_at(Point::new(700.0, 400.0), 2.0);
    assert!((e.panel.view.zoom - 2.0).abs() < 0.01);
    assert_eq!(e.desktop.view.zoom, 1.0);

    // Copy the desktop stroke, paste it onto the panel: it is placed near the top-left of the panel canvas.
    e.set_active_canvas(CanvasKind::Desktop);
    e.select_all();
    e.copy_selection();
    e.set_active_canvas(CanvasKind::Panel);
    let ev = e.paste_clipboard();
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged {
            canvas: CanvasKind::Panel
        }
    )));
    assert_eq!(e.panel.objects.len(), 2);
    let pasted = e.panel.objects.last().unwrap();
    let b = pasted.world_aabb();
    assert!(
        b.x >= 40.0 && b.x < 60.0 && b.y >= 40.0 && b.y < 60.0,
        "clipboard from another canvas lands near (48,48): {b:?}"
    );

    // History is independent per canvas.
    e.undo(); // panel: removes paste
    assert_eq!(e.panel.objects.len(), 1);
    assert_eq!(e.desktop.objects.len(), 1);
    e.set_active_canvas(CanvasKind::Desktop);
    e.undo(); // desktop: removes the original stroke
    assert_eq!(e.desktop.objects.len(), 0);
    assert_eq!(
        e.panel.objects.len(),
        1,
        "undo on desktop must not affect the panel"
    );
}

#[test]
fn panel_content_exports_panel_objects_at_panel_resolution() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Rectangle;
        s.drawing.fill_enabled = true;
        s.drawing.fill_color = "#FFD60A".into();
        s.drawing.opacity = 1.0;
    });
    let panel_rect = Rect::from_xywh(300.0, 200.0, 500.0, 400.0);
    e.set_panel_rect(panel_rect);
    e.set_active_canvas(CanvasKind::Panel);
    drag(
        &mut e,
        Point::new(350.0, 260.0),
        Point::new(500.0, 380.0),
        4,
        0.0,
    ); // local (50,60)-(200,180)
    let snap = snapshot_of(&e, Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0));
    let ex = ExportSettings {
        scope: ExportScope::PanelContent,
        scale: 2.0,
        ..ExportSettings::default()
    };
    let (plan, bytes) = export::render_and_encode(&snap, &ex).unwrap();
    assert_eq!((plan.output_width, plan.output_height), (1000, 800));
    let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
    assert_eq!(
        img.get_pixel(250, 240).0,
        [0xFF, 0xD6, 0x0A, 255],
        "panel-local (125,120) at 2x is yellow fill"
    );
    assert_eq!(
        img.get_pixel(900, 700).0[3],
        0,
        "outside the rectangle stays transparent"
    );
}

// ---------------------------------------------------------------------------
// Deactivation behaviour & persistence
// ---------------------------------------------------------------------------

#[test]
fn deactivation_commits_text_clears_laser_and_clear_on_deactivate_is_undoable() {
    let mut e = make_engine(ToolKind::Text);
    click(&mut e, Point::new(100.0, 100.0), 0.0);
    e.text_input_char('A');
    let ev = e.on_deactivate();
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::TextEditingChanged(false)
    )));
    assert!(!e.is_text_editing());
    assert_eq!(
        e.desktop.objects.len(),
        1,
        "text edit committed when the overlay closes"
    );

    // Selection is cleared for a clean reactivation.
    e.set_tool(ToolKind::Select);
    click(&mut e, Point::new(110.0, 110.0), 2000.0);
    assert_eq!(e.desktop.selected.len(), 1);
    e.clear_selected();
    assert!(e.desktop.selected.is_empty());

    // clear_on_deactivate through a fresh engine + settings.
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.clear_on_deactivate = true;
    });
    drag(
        &mut e,
        Point::new(10.0, 10.0),
        Point::new(200.0, 50.0),
        5,
        0.0,
    );
    assert_eq!(e.desktop.objects.len(), 1);
    // The runtime performs the clear; emulate its sequence: on_deactivate then clear_all.
    e.on_deactivate();
    e.clear_all();
    assert!(e.desktop.objects.is_empty());
    e.undo();
    assert_eq!(
        e.desktop.objects.len(),
        1,
        "clearing on deactivate remains undoable"
    );
}

#[test]
fn settings_survive_a_simulated_restart_with_all_sections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let store = SettingsStore::new(&path);
    let mut s = AppSettings::default();
    // Simulate a user configuring Luma across every section.
    s.general.close_to_tray = false;
    s.overlay.activation_mode = luma_overlay_lib::config::settings::ActivationMode::Toggle;
    s.overlay.display_mode = luma_overlay_lib::config::settings::DisplayMode::FloatingPanel;
    s.overlay.backdrop = luma_overlay_lib::config::settings::BackdropMode::Dim;
    s.overlay.backdrop_intensity = 0.5;
    s.overlay.interaction_mode =
        luma_overlay_lib::config::settings::MouseInteractionMode::Selective;
    s.overlay.panel.pinned = true;
    s.overlay.panel.width = 720.0;
    s.drawing.tool = ToolKind::Highlighter;
    s.drawing.color = "#34C759".into();
    s.drawing.size = 18.0;
    s.drawing.smoothing = 0.7;
    s.drawing.fill_enabled = true;
    s.drawing.font_family = "Georgia".into();
    s.mouse.wheel_mode = luma_overlay_lib::config::settings::WheelMode::AdjustSize;
    s.hotkeys.bindings.insert(
        luma_overlay_lib::hotkeys::actions::HotkeyAction::ToggleActivate,
        "Ctrl+Alt+T".into(),
    );
    s.hotkeys.capslock_behavior = luma_overlay_lib::config::settings::CapsLockBehavior::Passthrough;
    s.appearance.theme = luma_overlay_lib::config::settings::ThemeMode::Dark;
    s.appearance.accent = "#FF375F".into();
    s.appearance.ui_scale = 1.15;
    s.performance.target_fps = 120;
    s.performance.max_undo_steps = 120;
    s.export.format = luma_overlay_lib::config::settings::ExportFormat::Jpeg;
    s.export.scale = 2.0;
    s.export.jpeg_quality = 88;
    s.export.directory = dir.path().to_string_lossy().to_string();
    s.export.region = Some(luma_overlay_lib::config::settings::ExportRegion {
        x: 10.0,
        y: 20.0,
        width: 640.0,
        height: 480.0,
    });
    s.advanced.log_level = luma_overlay_lib::config::settings::LogLevel::Debug;
    s.advanced.hotkey_watchdog_ms = 120;
    store.save(&s).unwrap();

    // "Restart": a brand-new store instance reads the file back.
    let reloaded_store = SettingsStore::new(&path);
    let (loaded, outcome) = reloaded_store.load();
    assert_eq!(outcome, luma_overlay_lib::config::LoadOutcome::Loaded);
    assert_eq!(loaded, s);
    // Engine picks the persisted tool & parameters up from settings.
    let params = ToolParams::from_settings(&loaded);
    assert_eq!(params.tool, ToolKind::Highlighter);
    assert_eq!(params.size, 18.0);
    assert_eq!(params.color, [0x34, 0xC7, 0x59]);
    assert_eq!(params.wheel_mode, WheelMode::AdjustSize);
    assert_eq!(
        loaded
            .hotkeys
            .bindings
            .get(&luma_overlay_lib::hotkeys::actions::HotkeyAction::ToggleActivate)
            .map(String::as_str),
        Some("Ctrl+Alt+T")
    );
}

#[test]
fn keyboard_shortcuts_are_managed_per_mode() {
    use luma_overlay_lib::config::settings::ActivationMode;
    use luma_overlay_lib::hotkeys::actions::HotkeyAction;
    use luma_overlay_lib::hotkeys::manager::build_hook_config;
    use luma_overlay_lib::hotkeys::state::HotkeyState;

    // Defaults: F1 bound to both Hold and Toggle; only the mode's binding is live.
    let settings = AppSettings::default();
    let hold_cfg = build_hook_config(&settings.hotkeys, ActivationMode::Hold, false, 60);
    assert_eq!(hold_cfg.bindings.len(), 1);
    assert_eq!(hold_cfg.bindings[0].action, HotkeyAction::HoldActivate);

    // Drive the pure state machine: F1 hold → press & release edges.
    let mut st = HotkeyState::new();
    let mut out = Vec::new();
    st.on_key(0x70, true, &hold_cfg.bindings, false, &mut |s| out.push(s));
    st.on_key(0x70, true, &hold_cfg.bindings, false, &mut |s| out.push(s)); // repeat ignored
    assert_eq!(out.len(), 1);
    assert!(out[0].pressed);
    // Simulate a lost key-up (focus switch, secure desktop...) → reconcile releases.
    st.reconcile(&|_| false, &hold_cfg.bindings, false, &mut |s| out.push(s));
    assert_eq!(out.len(), 2);
    assert!(!out[1].pressed);

    // Toggle mode config with a custom toggle binding and separate off binding.
    let mut s = settings.clone();
    s.overlay.activation_mode = ActivationMode::Toggle;
    s.hotkeys
        .bindings
        .insert(HotkeyAction::ToggleActivate, "Ctrl+Alt+Space".into());
    s.hotkeys
        .bindings
        .insert(HotkeyAction::ToggleOff, "Esc".into());
    let active_cfg = build_hook_config(&s.hotkeys, ActivationMode::Toggle, true, 60);
    let actions: Vec<HotkeyAction> = active_cfg.bindings.iter().map(|b| b.action).collect();
    assert!(actions.contains(&HotkeyAction::ToggleActivate));
    assert!(actions.contains(&HotkeyAction::ToggleOff));
    assert!(actions.contains(&HotkeyAction::Undo));
    assert!(!actions.contains(&HotkeyAction::HoldActivate));
    let mut st = HotkeyState::new();
    let mut out = Vec::new();
    // Ctrl down, Alt down, Space press → single toggle signal; release does not toggle again.
    st.on_key(0xA2, true, &active_cfg.bindings, false, &mut |x| {
        out.push(x)
    });
    st.on_key(0xA4, true, &active_cfg.bindings, false, &mut |x| {
        out.push(x)
    });
    assert!(
        st.on_key(0x20, true, &active_cfg.bindings, false, &mut |x| out
            .push(x))
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].action, HotkeyAction::ToggleActivate);
    st.on_key(0x20, false, &active_cfg.bindings, false, &mut |x| {
        out.push(x)
    });
    st.on_key(0xA4, false, &active_cfg.bindings, false, &mut |x| {
        out.push(x)
    });
    st.on_key(0xA2, false, &active_cfg.bindings, false, &mut |x| {
        out.push(x)
    });
    let presses: Vec<_> = out.iter().filter(|s| s.pressed).collect();
    assert_eq!(presses.len(), 1, "releasing keys must never toggle again");
    assert_eq!(presses[0].action, HotkeyAction::ToggleActivate);
    assert!(
        !st.is_action_active(HotkeyAction::ToggleActivate),
        "all keys are released"
    );
}

// ---------------------------------------------------------------------------
// 1.0.1: Text-to-shape DSL
// ---------------------------------------------------------------------------

#[test]
fn dsl_creates_shapes_with_styles_and_undoes_in_one_step() {
    let mut e = make_engine_with(|s| {
        s.drawing.color = "#FF3B30".into();
        s.drawing.fill_enabled = false;
        s.drawing.fill_color = "#FFD60A".into();
        s.drawing.size = 5.0;
    });
    let src = "rect 10,10 200x100\ncircle 300,200 r=40 #0A84FF w=8\narrow 0,0 150,80\nellipse 500,300 rx=60 ry=30 fill\n";
    assert_eq!(e.apply_dsl(src).unwrap(), 4);
    assert_eq!(e.desktop.objects.len(), 4);
    let ids: std::collections::BTreeSet<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    assert_eq!(ids.len(), 4, "ids must be unique");

    let ObjectGeometry::Shape(s0) = &e.desktop.objects[0].geometry else {
        panic!("expected shape")
    };
    assert_eq!(s0.kind, ShapeKind::Rectangle);
    assert_eq!(
        s0.geometry,
        ShapeGeometry::Rect(Rect::from_xywh(10.0, 10.0, 200.0, 100.0))
    );
    assert_eq!(s0.width, 5.0, "default stroke width follows drawing.size");
    assert_eq!(s0.fill, None);
    assert_eq!(e.desktop.objects[0].color, [255, 59, 48]);

    let ObjectGeometry::Shape(s1) = &e.desktop.objects[1].geometry else {
        panic!("expected shape")
    };
    assert_eq!(s1.kind, ShapeKind::Circle);
    assert_eq!(
        s1.geometry,
        ShapeGeometry::Circle {
            center: Point::new(300.0, 200.0),
            radius: 40.0
        }
    );
    assert_eq!(s1.width, 8.0);
    assert_eq!(e.desktop.objects[1].color, [10, 132, 255]);

    let ObjectGeometry::Shape(s2) = &e.desktop.objects[2].geometry else {
        panic!("expected shape")
    };
    assert_eq!(s2.kind, ShapeKind::Arrow);
    assert_eq!(
        s2.geometry,
        ShapeGeometry::Line {
            start: Point::new(0.0, 0.0),
            end: Point::new(150.0, 80.0)
        }
    );
    assert_eq!(s2.fill, None, "open shapes are never filled");

    let ObjectGeometry::Shape(s3) = &e.desktop.objects[3].geometry else {
        panic!("expected shape")
    };
    assert_eq!(s3.kind, ShapeKind::Ellipse);
    assert_eq!(
        s3.geometry,
        ShapeGeometry::Ellipse(Rect::from_xywh(440.0, 270.0, 120.0, 60.0))
    );
    assert_eq!(
        s3.fill,
        Some([255, 214, 10]),
        "`fill` token uses the configured fill colour"
    );

    // One undo removes the whole batch; redo brings it back; selection is clean.
    e.undo();
    assert_eq!(e.desktop.objects.len(), 0);
    e.redo();
    assert_eq!(e.desktop.objects.len(), 4);
}

#[test]
fn dsl_parse_errors_do_not_mutate_the_canvas_and_report_the_line() {
    let mut e = make_engine(ToolKind::Pen);
    let err = e
        .apply_dsl("rect 0,0 20x20\nline 0,0 10,10\nbogus 1,2\n")
        .unwrap_err();
    assert!(err.contains("Line 3"), "unexpected error: {err}");
    assert_eq!(e.desktop.objects.len(), 0);
    assert!(
        !e.desktop.history.can_undo(),
        "a failed parse must not touch history"
    );
    let empty = e.apply_dsl("  \n# only a comment\n").unwrap_err();
    assert!(
        empty.to_lowercase().contains("nothing to create"),
        "{empty}"
    );
    assert_eq!(e.apply_dsl("rect 0,0 20x20").unwrap(), 1);
    assert_eq!(e.desktop.objects.len(), 1);
}

#[test]
fn dsl_respects_default_fill_and_draws_on_the_active_panel_canvas() {
    let mut e = make_engine_with(|s| {
        s.drawing.fill_enabled = true;
        s.drawing.fill_color = "#34C759".into();
    });
    e.set_active_canvas(CanvasKind::Panel);
    assert_eq!(e.apply_dsl("rect 5,5 30x20\nline 0,0 10,10\n").unwrap(), 2);
    assert_eq!(e.desktop.objects.len(), 0, "shapes go to the active canvas");
    assert_eq!(e.panel.objects.len(), 2);
    let ObjectGeometry::Shape(rect) = &e.panel.objects[0].geometry else {
        panic!("shape expected")
    };
    assert_eq!(
        rect.fill,
        Some([52, 199, 89]),
        "fill_enabled fills closed shapes by default"
    );
    let ObjectGeometry::Shape(line) = &e.panel.objects[1].geometry else {
        panic!("shape expected")
    };
    assert_eq!(line.fill, None);
    // New shapes continue the id sequence of the panel canvas.
    e.apply_dsl("circle 0,0 r=3").unwrap();
    let ids: std::collections::BTreeSet<u64> = e.panel.objects.iter().map(|o| o.id).collect();
    assert_eq!(ids.len(), 3);
}

#[test]
fn dsl_shapes_are_exported_to_png() {
    let mut e = make_engine_with(|s| {
        s.drawing.fill_enabled = false;
    });
    e.apply_dsl("rect 100,100 200x100 #FF0000 fill\ncircle 500,300 r=50 #00FF00 w=10\n")
        .unwrap();
    let snap = snapshot_of(&e, Rect::from_xywh(0.0, 0.0, 800.0, 600.0));
    let dir = tempfile::tempdir().unwrap();
    let settings = ExportSettings {
        directory: dir.path().to_string_lossy().to_string(),
        ..ExportSettings::default()
    };
    let outcome = export::export_to_file(&snap, &settings).unwrap();
    assert_eq!((outcome.width, outcome.height), (800, 600));
    let img = image::open(&outcome.path).unwrap().to_rgba8();
    let inside = img.get_pixel(200, 150);
    assert!(
        inside[0] > 240 && inside[3] > 240,
        "filled DSL rectangle should be red, got {inside:?}"
    );
    let outside = img.get_pixel(700, 50);
    assert_eq!(outside[3], 0, "background stays transparent");
}

// ---------------------------------------------------------------------------
// 1.0.1: Sessions (.luma) and crash-recovery data
// ---------------------------------------------------------------------------

#[test]
fn session_round_trip_preserves_both_canvases_views_and_ids() {
    let mut e = make_engine(ToolKind::Pen);
    drag(
        &mut e,
        Point::new(100.0, 100.0),
        Point::new(300.0, 200.0),
        10,
        1000.0,
    );
    drag(
        &mut e,
        Point::new(120.0, 260.0),
        Point::new(420.0, 300.0),
        10,
        2000.0,
    );
    e.zoom_at(Point::new(400.0, 300.0), 1.5);
    e.pan_by(25.0, -15.0);
    e.set_active_canvas(CanvasKind::Panel);
    e.apply_dsl("circle 50,50 r=20 #0A84FF\n").unwrap();

    let data = e.export_session("Demo", 1_700_000_000_000);
    assert_eq!(data.format, "luma-session");
    assert_eq!(data.name, "Demo");
    assert_eq!(data.desktop.objects.len(), 2);
    assert_eq!(data.panel.objects.len(), 1);
    assert_eq!(data.active_canvas, CanvasKind::Panel);
    assert_eq!(data.desktop.zoom, e.desktop.view.zoom);

    // Round-trip through JSON exactly as the store writes/reads it.
    let json = serde_json::to_string(&data).unwrap();
    let parsed: luma_overlay_lib::session::SessionData = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, data);

    let mut e2 = make_engine(ToolKind::Pen);
    e2.import_session(&parsed).unwrap();
    assert_eq!(e2.desktop.objects.len(), 2);
    assert_eq!(e2.panel.objects.len(), 1);
    assert_eq!(e2.active_canvas().kind, CanvasKind::Panel);
    assert_eq!(e2.desktop.view.zoom, e.desktop.view.zoom);
    assert_eq!(e2.desktop.view.offset.x, e.desktop.view.offset.x);
    assert_eq!(e2.desktop.view.offset.y, e.desktop.view.offset.y);
    assert_eq!(e2.desktop.objects, e.desktop.objects);
    assert_eq!(e2.panel.objects, e.panel.objects);

    // Creating another object on the imported canvas never collides with loaded ids.
    let before: std::collections::BTreeSet<u64> = e2.panel.objects.iter().map(|o| o.id).collect();
    e2.apply_dsl("rect 0,0 10x10").unwrap();
    assert_eq!(e2.panel.objects.len(), 2);
    let new_id = e2.panel.objects[1].id;
    assert!(!before.contains(&new_id));
    // Active canvas is still the panel after the import.
    assert!(e2.apply_dsl("rect 0,0 4x4").is_ok());
    assert_eq!(e2.desktop.objects.len(), 2);
    assert_eq!(e2.panel.objects.len(), 3);
}

#[test]
fn loading_a_session_is_undoable_on_each_canvas() {
    let mut src = make_engine(ToolKind::Pen);
    src.apply_dsl("rect 0,0 50x50\ncircle 100,100 r=20\n")
        .unwrap();
    src.set_active_canvas(CanvasKind::Panel);
    src.apply_dsl("ellipse 200,200 rx=30 ry=10\n").unwrap();
    let loaded = src.export_session("Loaded", 1);

    let mut e = make_engine(ToolKind::Pen);
    drag(
        &mut e,
        Point::new(10.0, 10.0),
        Point::new(80.0, 80.0),
        6,
        100.0,
    );
    drag(
        &mut e,
        Point::new(20.0, 90.0),
        Point::new(90.0, 140.0),
        6,
        500.0,
    );
    e.set_active_canvas(CanvasKind::Desktop);
    let old_ids: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();

    e.import_session(&loaded).unwrap();
    assert_eq!(e.desktop.objects.len(), 2);
    assert_eq!(e.panel.objects.len(), 1);
    assert_eq!(e.active_canvas().kind, CanvasKind::Panel);

    // Undo on the panel restores the empty panel that existed before the load.
    e.undo();
    assert_eq!(e.panel.objects.len(), 0);
    e.redo();
    assert_eq!(e.panel.objects.len(), 1);
    // On the desktop, undo restores the two strokes drawn before loading.
    e.set_active_canvas(CanvasKind::Desktop);
    e.undo();
    let restored: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    assert_eq!(
        restored, old_ids,
        "undo after loading brings back the previous scene"
    );
    e.redo();
    assert_eq!(e.desktop.objects.len(), 2);
    let ObjectGeometry::Shape(s) = &e.desktop.objects[0].geometry else {
        panic!("expected loaded shape")
    };
    assert_eq!(s.kind, ShapeKind::Rectangle);
}

#[test]
fn invalid_or_newer_sessions_are_rejected_without_touching_the_scene() {
    let mut e = make_engine(ToolKind::Pen);
    drag(
        &mut e,
        Point::new(0.0, 0.0),
        Point::new(60.0, 60.0),
        5,
        100.0,
    );
    let before = e.export_session("before", 1);

    let mut wrong_format = before.clone();
    wrong_format.format = "other-app".into();
    let err = e.import_session(&wrong_format).unwrap_err();
    assert!(err.contains("Not a Luma session"), "{err}");

    let mut newer = before.clone();
    newer.format_version = 99;
    let err = e.import_session(&newer).unwrap_err();
    assert!(err.contains("newer"), "{err}");

    let mut broken = before.clone();
    broken.desktop.objects.push(Object::new(
        99,
        ObjectGeometry::Stroke(StrokeData {
            kind: FreehandKind::Pen,
            points: vec![StrokePoint::new(f32::NAN, 0.0, 1.0)],
            width: 2.0,
            tip: TipShape::Round,
            speed_sensitive: false,
            seed: 0,
        }),
        [255, 255, 255],
        1.0,
    ));
    let err = e.import_session(&broken).unwrap_err();
    assert!(err.contains("invalid object"), "{err}");

    // Nothing changed after all the rejected imports.
    assert_eq!(e.desktop.objects.len(), 1);
    assert_eq!(
        e.export_session("after", 2).desktop.objects,
        before.desktop.objects
    );
    assert_eq!(e.panel.objects.len(), 0);
}

#[test]
fn session_exported_while_typing_keeps_the_text_being_edited() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Text;
        s.drawing.font_size = 24.0;
    });
    e.pointer_down(
        PointerButton::Left,
        Point::new(150.0, 200.0),
        mods(),
        1000.0,
        &NoScreen,
    );
    e.pointer_up(
        PointerButton::Left,
        Point::new(150.0, 200.0),
        mods(),
        1040.0,
        &NoScreen,
    );
    assert!(e.is_text_editing());
    for ch in "Live text".chars() {
        e.text_input_char(ch);
    }
    // export_session is a pure read: it must not end the edit.
    let data = e.export_session("typing", 10);
    assert!(
        e.is_text_editing(),
        "exporting must never finish an active text edit"
    );
    assert_eq!(data.desktop.objects.len(), 1);
    let ObjectGeometry::Text(t) = &data.desktop.objects[0].geometry else {
        panic!("expected text")
    };
    assert_eq!(t.text, "Live text");

    let mut e2 = make_engine(ToolKind::Pen);
    e2.import_session(&data).unwrap();
    let ObjectGeometry::Text(t2) = &e2.desktop.objects[0].geometry else {
        panic!("expected text")
    };
    assert_eq!(t2.text, "Live text");
    // The original edit can still be committed normally afterwards.
    e.text_input_char('!');
    e.finish_text_edit(true);
    assert!(!e.is_text_editing());
    assert_eq!(text_object(&e).text, "Live text!");
}

#[test]
fn session_with_shapes_text_sticky_and_markers_survives_json_and_export() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::StickyNote;
        s.mouse.min_point_distance = 0.0;
    });
    e.apply_dsl("roundrect 20,20 120x60 r=12 #AF52DE fill\ntriangle 200,40 80x70 #FF9F00")
        .unwrap();
    // Sticky note via drag (like the sticky tests).
    let mut ev = e.pointer_down(
        PointerButton::Left,
        Point::new(400.0, 100.0),
        mods(),
        1000.0,
        &NoScreen,
    );
    ev.extend(e.pointer_move(Point::new(520.0, 190.0), mods(), 1050.0));
    ev.extend(e.pointer_up(
        PointerButton::Left,
        Point::new(520.0, 190.0),
        mods(),
        1100.0,
        &NoScreen,
    ));
    assert!(
        e.is_text_editing(),
        "placing a sticky note starts editing its text"
    );
    for ch in "note".chars() {
        e.text_input_char(ch);
    }
    e.finish_text_edit(true);
    let data = e.export_session("mixed", 5);
    assert!(
        data.object_count() >= 3,
        "dsl shapes + sticky note: {}",
        data.object_count()
    );
    let json = serde_json::to_string(&data).unwrap();
    assert!(!json.contains("NaN"), "sessions must stay strict JSON");
    let parsed: luma_overlay_lib::session::SessionData = serde_json::from_str(&json).unwrap();
    let mut e2 = make_engine(ToolKind::Pen);
    e2.import_session(&parsed).unwrap();
    assert_eq!(e2.desktop.objects.len(), data.desktop.objects.len());
    assert!(e2
        .desktop
        .objects
        .iter()
        .any(|o| matches!(o.geometry, ObjectGeometry::Sticky(_))));
    assert!(e2
        .desktop
        .objects
        .iter()
        .any(|o| matches!(o.geometry, ObjectGeometry::Shape(_))));
    // And the imported scene can be exported through the normal export pipeline.
    let snap = snapshot_of(&e2, Rect::from_xywh(0.0, 0.0, 800.0, 600.0));
    let dir = tempfile::tempdir().unwrap();
    let settings = ExportSettings {
        directory: dir.path().to_string_lossy().to_string(),
        ..ExportSettings::default()
    };
    let out = export::export_to_file(&snap, &settings).unwrap();
    assert_eq!((out.width, out.height), (800, 600));
    assert!(out.bytes_len > 500);
}

// ---------------------------------------------------------------------------
// 1.0.1: Memory-budgeted undo history inside the engine
// ---------------------------------------------------------------------------

#[test]
fn engine_history_memory_budget_limits_old_snapshots_but_keeps_recent_undo() {
    let mut e = make_engine_with(|s| {
        s.performance.max_undo_steps = 200;
        s.performance.history_memory_mb = 8;
    });
    // Apply a tight memory budget for this engine instance (as if the slider were lowered).
    let mut p = ToolParams::from_settings(&AppSettings::default());
    p.history_memory_bytes = 2500;
    p.tool = ToolKind::Pen;
    e.update_params(p);

    for i in 0..8 {
        let y = 60.0 + i as f32 * 30.0;
        drag(
            &mut e,
            Point::new(40.0, y),
            Point::new(360.0, y),
            30,
            1000.0 + i as f64 * 500.0,
        );
    }
    assert_eq!(e.desktop.objects.len(), 8);
    assert!(
        e.desktop.history.memory_used() <= 2500 + 2000,
        "history should be trimmed close to the budget: {}",
        e.desktop.history.memory_used()
    );
    assert!(
        e.desktop.history.undo_depth() < 8,
        "the oldest snapshots must have been dropped, depth={}",
        e.desktop.history.undo_depth()
    );

    let mut steps = 0;
    while !e.desktop.objects.is_empty() {
        let before = e.desktop.objects.len();
        let ev = e.undo();
        if e.desktop.objects.len() == before {
            break;
        }
        assert!(has_event(&ev, |x| matches!(
            x,
            EngineEvent::DocumentChanged { .. }
        )));
        steps += 1;
        assert!(steps <= 8);
    }
    assert!(
        steps >= 1,
        "at least the most recent snapshot must be undoable"
    );
    assert!(
        steps < 8,
        "the tight budget should have dropped some old steps (steps={steps})"
    );
    // Redo walks forward again through the snapshots that were kept.
    let mut redone = 0;
    while e
        .redo()
        .iter()
        .any(|x| matches!(x, EngineEvent::DocumentChanged { .. }))
    {
        redone += 1;
        assert!(redone <= 8);
    }
    assert!(redone >= 1);
    assert_eq!(
        e.desktop.objects.len(),
        8,
        "redo brings back every object after the undo walk"
    );
    assert!(
        redone <= steps,
        "redo can only replay snapshots that survived in the budget"
    );
}

// ---------------------------------------------------------------------------
// Auto-shape hold recognition
// ---------------------------------------------------------------------------

/// Feed a rough closed rectangle-like path, then hold still until `up_time`.
fn draw_then_hold(e: &mut Engine, up_time: f64) -> Vec<EngineEvent> {
    let rect = Rect::from_xywh(140.0, 120.0, 280.0, 190.0);
    let corners = [
        Point::new(rect.x, rect.y),
        Point::new(rect.right(), rect.y + 6.0),
        Point::new(rect.right() - 5.0, rect.bottom()),
        Point::new(rect.x + 4.0, rect.bottom() - 7.0),
        Point::new(rect.x, rect.y + 2.0),
    ];
    let mut pts = Vec::new();
    for pair in corners.windows(2) {
        for k in 0..12 {
            pts.push(pair[0].lerp(pair[1], k as f32 / 12.0));
        }
    }
    pts.push(*corners.last().unwrap());
    let t0 = 1000.0;
    let mut ev = Vec::new();
    ev.extend(e.pointer_down(PointerButton::Left, pts[0], mods(), t0, &NoScreen));
    for (i, p) in pts.iter().enumerate().skip(1) {
        ev.extend(e.pointer_move(*p, mods(), t0 + i as f64 * 10.0));
    }
    let last = *pts.last().unwrap();
    let hold_start = t0 + pts.len() as f64 * 10.0;
    ev.extend(e.pointer_move(last, mods(), hold_start + 200.0));
    ev.extend(e.pointer_move(last, mods(), hold_start + 800.0));
    ev.extend(e.pointer_up(PointerButton::Left, last, mods(), up_time, &NoScreen));
    ev
}

#[test]
fn auto_shape_hold_converts_rough_rectangle_and_can_be_disabled() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 1000;
    });
    let ev = draw_then_hold(&mut e, 4000.0);
    assert_eq!(
        e.desktop.objects.len(),
        1,
        "exactly one object after the hold"
    );
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => {
            assert_eq!(
                s.kind,
                ShapeKind::Rectangle,
                "rough rectangle becomes a clean rectangle"
            );
        }
        other => panic!("expected recognized shape, got {other:?}"),
    }
    assert!(
        has_event(
            &ev,
            |x| matches!(x, EngineEvent::Toast(m) if m.contains("aligned"))
        ),
        "recognition is announced to the user"
    );

    let mut off = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = false;
        s.drawing.auto_shape_hold_ms = 1000;
    });
    draw_then_hold(&mut off, 4000.0);
    assert_eq!(off.desktop.objects.len(), 1);
    assert!(
        matches!(off.desktop.objects[0].geometry, ObjectGeometry::Stroke(_)),
        "disabled auto-shape keeps the freehand stroke"
    );
}

#[test]
fn auto_shape_cancels_when_pointer_keeps_moving() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 1000;
    });
    let rect = Rect::from_xywh(140.0, 120.0, 280.0, 190.0);
    let mut pts = Vec::new();
    for pair in [
        Point::new(rect.x, rect.y),
        Point::new(rect.right(), rect.y),
        Point::new(rect.right(), rect.bottom()),
        Point::new(rect.x, rect.bottom()),
        Point::new(rect.x, rect.y),
    ]
    .windows(2)
    {
        for k in 0..10 {
            pts.push(pair[0].lerp(pair[1], k as f32 / 10.0));
        }
    }
    let mut t = 1000.0;
    e.pointer_down(PointerButton::Left, pts[0], mods(), t, &NoScreen);
    for p in pts.iter().skip(1) {
        t += 10.0;
        e.pointer_move(*p, mods(), t);
    }
    // Keep moving instead of holding still.
    for i in 0..8 {
        t += 10.0;
        e.pointer_move(
            Point::new(
                pts.last().unwrap().x + i as f32 * 4.0,
                pts.last().unwrap().y + 3.0,
            ),
            mods(),
            t,
        );
    }
    e.pointer_up(
        PointerButton::Left,
        *pts.last().unwrap(),
        mods(),
        t + 3000.0,
        &NoScreen,
    );
    assert_eq!(e.desktop.objects.len(), 1);
    assert!(
        matches!(e.desktop.objects[0].geometry, ObjectGeometry::Stroke(_)),
        "a still-moving stroke must not be converted"
    );
}

// ---------------------------------------------------------------------------
// Pen pressure from graphics tablets
// ---------------------------------------------------------------------------

#[test]
fn pen_pressure_scales_stroke_width_and_honours_curve() {
    fn max_pressure(e: &Engine) -> f32 {
        match &e.desktop.objects.last().expect("one object").geometry {
            ObjectGeometry::Stroke(s) => s.points.iter().map(|p| p.pressure).fold(0.0f32, f32::max),
            other => panic!("expected stroke, got {other:?}"),
        }
    }
    let draw = |e: &mut Engine| {
        drag(
            e,
            Point::new(100.0, 100.0),
            Point::new(300.0, 160.0),
            20,
            1000.0,
        );
    };

    let mut plain = make_engine(ToolKind::Pen);
    draw(&mut plain);
    let base = max_pressure(&plain);

    let mut full = make_engine(ToolKind::Pen);
    full.set_pen_pressure(Some(1.0));
    draw(&mut full);
    let full_pressure = max_pressure(&full);
    assert!(
        full_pressure > base * 1.2,
        "full pressure should widen the stroke: base {base}, got {full_pressure}"
    );

    let mut half = make_engine(ToolKind::Pen);
    half.set_pen_pressure(Some(0.5));
    draw(&mut half);
    let linear = max_pressure(&half);
    assert!(linear < full_pressure && linear > base * 0.7);

    // Curve > 1 makes light pressure even lighter.
    let mut half_curve = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.pen_pressure_curve = 2.0;
    });
    half_curve.set_pen_pressure(Some(0.5));
    draw(&mut half_curve);
    assert!(
        max_pressure(&half_curve) < linear,
        "curve 2.0 should reduce the shaped pressure"
    );

    // Disabling pressure support ignores the tablet value completely.
    let mut disabled = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.pen_pressure_enabled = false;
    });
    disabled.set_pen_pressure(Some(1.0));
    draw(&mut disabled);
    assert!((max_pressure(&disabled) - base).abs() < 1e-6);
}

// ---------------------------------------------------------------------------
// Snap to grid, colour cycling and live toggles
// ---------------------------------------------------------------------------

#[test]
fn snap_to_grid_aligns_shapes_and_color_cycle_and_toggles_work() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Rectangle;
        s.drawing.grid_enabled = true;
        s.drawing.grid_size = 50.0;
        s.drawing.snap_to_grid = true;
    });
    drag(
        &mut e,
        Point::new(12.0, 13.0),
        Point::new(108.0, 97.0),
        12,
        1000.0,
    );
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => match &s.geometry {
            ShapeGeometry::Rect(r) => {
                assert_eq!(
                    (r.x, r.y),
                    (0.0, 0.0),
                    "start snaps to the 50px grid: {r:?}"
                );
                assert_eq!(
                    (r.w, r.h),
                    (100.0, 100.0),
                    "end snaps to the 50px grid: {r:?}"
                );
            }
            other => panic!("expected rectangle, got {other:?}"),
        },
        other => panic!("expected shape, got {other:?}"),
    }

    // Without snapping the raw coordinates are kept.
    let mut raw = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Rectangle;
        s.drawing.grid_enabled = true;
        s.drawing.grid_size = 50.0;
        s.drawing.snap_to_grid = false;
    });
    drag(
        &mut raw,
        Point::new(12.0, 13.0),
        Point::new(108.0, 97.0),
        12,
        1000.0,
    );
    match &raw.desktop.objects[0].geometry {
        ObjectGeometry::Shape(s) => match &s.geometry {
            ShapeGeometry::Rect(r) => {
                assert!(r.x > 1.0 && r.y > 1.0, "no snapping expected: {r:?}")
            }
            other => panic!("expected rectangle, got {other:?}"),
        },
        other => panic!("expected shape, got {other:?}"),
    }

    // Colour cycling changes the current colour to another recent swatch.
    let before = e.params.color;
    e.cycle_color(1);
    assert_ne!(e.params.color, before, "next colour should change the ink");
    e.cycle_color(-1);
    assert_eq!(e.params.color, before, "previous colour returns");

    // Live toggles flip the runtime parameters.
    let pressure = e.params.pen_pressure_enabled;
    e.toggle_pen_pressure();
    assert_ne!(e.params.pen_pressure_enabled, pressure);
    let auto = e.params.auto_shape_enabled;
    e.toggle_auto_shape();
    assert_ne!(e.params.auto_shape_enabled, auto);
}

#[test]
fn auto_shape_tick_aligns_while_the_button_is_still_held() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 1000;
    });
    let rect = Rect::from_xywh(140.0, 120.0, 280.0, 190.0);
    let corners = [
        Point::new(rect.x, rect.y),
        Point::new(rect.right(), rect.y + 5.0),
        Point::new(rect.right() - 4.0, rect.bottom()),
        Point::new(rect.x + 3.0, rect.bottom() - 6.0),
        Point::new(rect.x, rect.y + 2.0),
    ];
    let mut pts = Vec::new();
    for pair in corners.windows(2) {
        for k in 0..12 {
            pts.push(pair[0].lerp(pair[1], k as f32 / 12.0));
        }
    }
    let t0 = 1000.0;
    e.pointer_down(PointerButton::Left, pts[0], mods(), t0, &NoScreen);
    let mut t = t0;
    for p in pts.iter().skip(1) {
        t += 10.0;
        e.pointer_move(*p, mods(), t);
    }
    let last = *pts.last().unwrap();
    // No mouse movement at all: only the frame timer ticks.
    assert_eq!(e.auto_shape_tick(t + 200.0), None, "too early");
    assert_eq!(
        e.auto_shape_tick(t + 1200.0),
        Some(CanvasKind::Desktop),
        "after the hold time the preview must be aligned without any further mouse event"
    );
    e.pointer_up(PointerButton::Left, last, mods(), t + 1300.0, &NoScreen);
    assert_eq!(e.desktop.objects.len(), 1);
    assert!(
        matches!(e.desktop.objects[0].geometry, ObjectGeometry::Shape(_)),
        "release after the aligned preview keeps the clean shape"
    );
}

#[test]
fn smart_shape_quick_release_keeps_the_original_stroke() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 600;
        s.drawing.smoothing = 0.0;
    });
    let pts: Vec<Point> = (0..=20)
        .map(|i| {
            let t = i as f32 / 20.0;
            Point::new(
                80.0 + 320.0 * t,
                200.0 + 5.0 * (t * std::f32::consts::TAU * 1.5).sin(),
            )
        })
        .collect();
    e.pointer_down(PointerButton::Left, pts[0], mods(), 1000.0, &NoScreen);
    let mut t = 1000.0;
    for p in pts.iter().skip(1) {
        t += 20.0;
        e.pointer_move(*p, mods(), t);
    }
    // Brief hesitation (well under the 500–700 ms hold window) must not
    // trigger recognition.
    assert_eq!(e.auto_shape_tick(t + 300.0), None);
    assert!(e.has_preview());
    // Immediate release keeps the raw freehand stroke.
    e.pointer_up(
        PointerButton::Left,
        *pts.last().unwrap(),
        mods(),
        t + 320.0,
        &NoScreen,
    );
    assert_eq!(e.desktop.objects.len(), 1);
    assert!(
        matches!(e.desktop.objects[0].geometry, ObjectGeometry::Stroke(_)),
        "quick release must keep the freehand stroke unchanged"
    );
}

#[test]
fn smart_shape_hold_commits_clean_line_and_supports_undo_redo() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 600;
        s.drawing.smoothing = 0.0;
    });
    let pts: Vec<Point> = (0..=24)
        .map(|i| {
            let t = i as f32 / 24.0;
            Point::new(80.0 + 320.0 * t, 220.0 + 4.0 * (t * 9.0).sin())
        })
        .collect();
    e.pointer_down(PointerButton::Left, pts[0], mods(), 1000.0, &NoScreen);
    let mut t = 1000.0;
    for p in pts.iter().skip(1) {
        t += 10.0;
        e.pointer_move(*p, mods(), t);
    }
    // Hold still: recognition happens on the frame timer without any move.
    assert_eq!(e.auto_shape_tick(t + 400.0), None, "too early");
    assert_eq!(
        e.auto_shape_tick(t + 610.0),
        Some(CanvasKind::Desktop),
        "hold at the end of the stroke recognises the shape"
    );
    // Release while the animation is still running commits the final shape.
    let ev = e.pointer_up(
        PointerButton::Left,
        *pts.last().unwrap(),
        mods(),
        t + 650.0,
        &NoScreen,
    );
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::Toast(m) if m.contains("aligned")
    )));
    assert_eq!(e.desktop.objects.len(), 1);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(sd) => {
            assert_eq!(sd.kind, ShapeKind::Line);
            match &sd.geometry {
                ShapeGeometry::Line { start, end } => {
                    assert_eq!(start.y, end.y, "straight line is perfectly flat");
                    assert!((start.y - 220.0).abs() < 3.0);
                    assert!((start.x - 80.0).abs() < 4.0);
                    assert!((end.x - 400.0).abs() < 4.0);
                }
                other => panic!("expected line geometry, got {other:?}"),
            }
        }
        other => panic!("expected recognised shape, got {other:?}"),
    }
    // One undo restores the raw contour; a second undo removes it. Redo walks
    // stroke → clean shape again.
    e.undo();
    assert_eq!(e.desktop.objects.len(), 1);
    assert!(
        matches!(e.desktop.objects[0].geometry, ObjectGeometry::Stroke(_)),
        "first undo restores the raw freehand contour"
    );
    e.undo();
    assert!(e.desktop.objects.is_empty());
    e.redo();
    assert!(matches!(
        e.desktop.objects.first().map(|o| &o.geometry),
        Some(ObjectGeometry::Stroke(_))
    ));
    e.redo();
    assert_eq!(e.desktop.objects.len(), 1);
    assert!(matches!(
        e.desktop.objects[0].geometry,
        ObjectGeometry::Shape(_)
    ));
}

#[test]
fn smart_shape_temporary_pause_cancels_when_pointer_draws_on() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 600;
        s.drawing.smoothing = 0.0;
    });
    let rect = Rect::from_xywh(100.0, 100.0, 260.0, 160.0);
    let corners = [
        Point::new(rect.x, rect.y),
        Point::new(rect.right(), rect.y + 2.0),
        Point::new(rect.right() - 2.0, rect.bottom()),
        Point::new(rect.x + 2.0, rect.bottom() - 2.0),
        Point::new(rect.x, rect.y + 1.0),
    ];
    let mut pts = Vec::new();
    for pair in corners.windows(2) {
        for k in 0..12 {
            pts.push(pair[0].lerp(pair[1], k as f32 / 12.0));
        }
    }
    pts.push(*corners.last().unwrap());
    e.pointer_down(PointerButton::Left, pts[0], mods(), 1000.0, &NoScreen);
    let mut t = 1000.0;
    for p in pts.iter().skip(1) {
        t += 10.0;
        e.pointer_move(*p, mods(), t);
    }
    let pause_pos = *pts.last().unwrap();
    assert_eq!(e.auto_shape_tick(t + 610.0), Some(CanvasKind::Desktop));
    // Resume drawing immediately: the clean preview must be cancelled and the
    // freehand stroke continues to the new pointer position.
    let next = Point::new(pause_pos.x + 70.0, pause_pos.y - 30.0);
    e.pointer_move(next, mods(), t + 630.0);
    e.pointer_up(PointerButton::Left, next, mods(), t + 700.0, &NoScreen);
    assert_eq!(e.desktop.objects.len(), 1);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Stroke(s) => {
            let last = s.points.last().unwrap().point();
            assert!(
                last.distance(next) < 8.0,
                "stroke continues to the resumed point: {last:?}"
            );
        }
        other => panic!("resumed drawing must stay freehand, got {other:?}"),
    }
}

#[test]
fn smart_shape_preserves_rotation_and_works_when_zoomed() {
    let mut e = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 600;
        s.drawing.smoothing = 0.0;
    });
    let canvas_center = Point::new(300.0, 250.0);
    e.zoom_at(canvas_center, 2.0);
    // Rotated 20° rough rectangle drawn in canvas space, converted to screen
    // coordinates like real pointer input at 2× zoom.
    let local = Rect::from_xywh(180.0, 190.0, 240.0, 120.0);
    let corners = [
        Point::new(local.x, local.y),
        Point::new(local.right(), local.y + 2.0),
        Point::new(local.right() - 2.0, local.bottom()),
        Point::new(local.x + 2.0, local.bottom() - 2.0),
        Point::new(local.x, local.y + 1.0),
    ];
    let mut pts = Vec::new();
    for pair in corners.windows(2) {
        for k in 0..12 {
            let p = pair[0].lerp(pair[1], k as f32 / 12.0);
            pts.push(rotate_point(p, Point::new(300.0, 250.0), 20.0));
        }
    }
    pts.push(*pts.first().unwrap());
    let screen: Vec<Point> = pts.iter().map(|p| e.canvas_to_screen(*p)).collect();
    e.pointer_down(PointerButton::Left, screen[0], mods(), 1000.0, &NoScreen);
    let mut t = 1000.0;
    for p in screen.iter().skip(1) {
        t += 8.0;
        e.pointer_move(*p, mods(), t);
    }
    assert_eq!(e.auto_shape_tick(t + 610.0), Some(CanvasKind::Desktop));
    e.pointer_up(
        PointerButton::Left,
        *screen.last().unwrap(),
        mods(),
        t + 650.0,
        &NoScreen,
    );
    assert_eq!(e.desktop.objects.len(), 1);
    let obj = &e.desktop.objects[0];
    assert!(
        (obj.rotation - 20.0).abs() < 3.0,
        "rotation preserved: {}",
        obj.rotation
    );
    match &obj.geometry {
        ObjectGeometry::Shape(sd) => {
            assert_eq!(sd.kind, ShapeKind::Rectangle);
            match &sd.geometry {
                ShapeGeometry::Rect(r) => {
                    let c = r.center();
                    assert!(
                        (c.x - canvas_center.x).abs() < 4.0 && (c.y - canvas_center.y).abs() < 4.0,
                        "canvas-space position preserved: {c:?}"
                    );
                    let (long, short) = (r.w.max(r.h), r.w.min(r.h));
                    assert!((long - 240.0).abs() < 10.0, "long side {long}");
                    assert!((short - 120.0).abs() < 10.0, "short side {short}");
                }
                other => panic!("expected rect geometry, got {other:?}"),
            }
        }
        other => panic!("expected recognised rectangle, got {other:?}"),
    }
}

#[test]
fn smart_shape_recognizes_arrow_circle_and_star_on_hold() {
    // Arrow: shaft + symmetric head drawn as one stroke.
    let make_arrow_pts = |tail: Point, tip: Point| -> Vec<Point> {
        let axis = tip.sub(tail);
        let len = axis.length();
        let u = Point::new(axis.x / len, axis.y / len);
        let perp = Point::new(-u.y, u.x);
        let back_len = 50.0 * 32.0f32.to_radians().cos();
        let side_len = 50.0 * 32.0f32.to_radians().sin();
        let base = tip.add(-u.x * back_len, -u.y * back_len);
        let w1 = base.add(perp.x * side_len, perp.y * side_len);
        let w2 = base.add(-perp.x * side_len, -perp.y * side_len);
        let mut pts: Vec<Point> = (0..=20).map(|i| tail.lerp(tip, i as f32 / 20.0)).collect();
        for i in 1..=8 {
            pts.push(tip.lerp(w1, i as f32 / 8.0));
        }
        for i in 1..=8 {
            pts.push(w1.lerp(w2, i as f32 / 8.0));
        }
        pts
    };
    let mut arrow_engine = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 600;
        s.drawing.smoothing = 0.0;
    });
    let pts = make_arrow_pts(Point::new(60.0, 200.0), Point::new(420.0, 204.0));
    arrow_engine.pointer_down(PointerButton::Left, pts[0], mods(), 1000.0, &NoScreen);
    let mut t = 1000.0;
    for p in pts.iter().skip(1) {
        t += 8.0;
        arrow_engine.pointer_move(*p, mods(), t);
    }
    assert_eq!(
        arrow_engine.auto_shape_tick(t + 610.0),
        Some(CanvasKind::Desktop)
    );
    arrow_engine.pointer_up(
        PointerButton::Left,
        *pts.last().unwrap(),
        mods(),
        t + 640.0,
        &NoScreen,
    );
    match &arrow_engine.desktop.objects[0].geometry {
        ObjectGeometry::Shape(sd) => {
            assert_eq!(sd.kind, ShapeKind::Arrow);
            match &sd.geometry {
                ShapeGeometry::Line { start, end } => {
                    assert_eq!(start.y, end.y, "arrow shaft snaps horizontal");
                    assert!((start.x - 60.0).abs() < 6.0);
                    assert!((end.x - 420.0).abs() < 6.0);
                    assert!(end.x > start.x, "arrow keeps its direction");
                }
                other => panic!("expected line geometry, got {other:?}"),
            }
        }
        other => panic!("expected arrow shape, got {other:?}"),
    }

    // Circle + five-point star.
    let mut shape_engine = make_engine_with(|s| {
        s.drawing.tool = ToolKind::Pen;
        s.drawing.auto_shape_enabled = true;
        s.drawing.auto_shape_hold_ms = 600;
        s.drawing.smoothing = 0.0;
    });
    let circle: Vec<Point> = (0..=72)
        .map(|i| {
            let a = i as f32 / 72.0 * std::f32::consts::TAU;
            Point::new(280.0 + 110.0 * a.cos(), 260.0 + 105.0 * a.sin())
        })
        .collect();
    shape_engine.pointer_down(PointerButton::Left, circle[0], mods(), 1000.0, &NoScreen);
    let mut ct = 1000.0;
    for p in circle.iter().skip(1) {
        ct += 8.0;
        shape_engine.pointer_move(*p, mods(), ct);
    }
    assert_eq!(
        shape_engine.auto_shape_tick(ct + 610.0),
        Some(CanvasKind::Desktop)
    );
    shape_engine.pointer_up(
        PointerButton::Left,
        *circle.last().unwrap(),
        mods(),
        ct + 640.0,
        &NoScreen,
    );
    match &shape_engine.desktop.objects[0].geometry {
        ObjectGeometry::Shape(sd) => assert_eq!(sd.kind, ShapeKind::Circle),
        other => panic!("expected circle, got {other:?}"),
    }

    // Star on a new canvas object (deselect and draw).
    let verts: Vec<Point> = (0..10)
        .map(|i| {
            let a = (-90.0 + i as f32 * 36.0).to_radians();
            let r = if i % 2 == 0 { 100.0 } else { 44.0 };
            Point::new(620.0 + r * a.cos(), 260.0 + r * a.sin())
        })
        .collect();
    let mut star = Vec::new();
    for i in 0..10 {
        let a = verts[i];
        let b = verts[(i + 1) % 10];
        for k in 0..=8 {
            star.push(a.lerp(b, k as f32 / 8.0));
        }
    }
    star.push(verts[0]);
    let st0 = ct + 2000.0;
    shape_engine.pointer_down(PointerButton::Left, star[0], mods(), st0, &NoScreen);
    let mut st = st0;
    for p in star.iter().skip(1) {
        st += 8.0;
        shape_engine.pointer_move(*p, mods(), st);
    }
    assert_eq!(
        shape_engine.auto_shape_tick(st + 610.0),
        Some(CanvasKind::Desktop)
    );
    shape_engine.pointer_up(
        PointerButton::Left,
        *star.last().unwrap(),
        mods(),
        st + 640.0,
        &NoScreen,
    );
    assert_eq!(shape_engine.desktop.objects.len(), 2);
    match &shape_engine.desktop.objects[1].geometry {
        ObjectGeometry::Shape(sd) => assert_eq!(sd.kind, ShapeKind::Star),
        other => panic!("expected star, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Shape gallery & selection quick actions
// ---------------------------------------------------------------------------

#[test]
fn shape_gallery_inserts_shapes_and_quick_actions_transform_them() {
    let mut e = make_engine(ToolKind::Pen);

    // Insert a star: freeform geometry with 10 alternating vertices.
    let ev = e.insert_shape(ShapeKind::Star, Point::new(500.0, 400.0), 160.0);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    assert_eq!(e.desktop.objects.len(), 1);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Shape(sd) => {
            assert_eq!(sd.kind, ShapeKind::Star);
            match &sd.geometry {
                ShapeGeometry::Freeform(pts) => assert_eq!(pts.len(), 10),
                other => panic!("star should be freeform, got {other:?}"),
            }
        }
        other => panic!("expected shape, got {other:?}"),
    }
    assert_eq!(e.desktop.selected, vec![e.desktop.objects[0].id]);

    // Insert a rectangle and round its corners.
    e.insert_shape(ShapeKind::Rectangle, Point::new(200.0, 200.0), 120.0);
    let rect_id = *e.desktop.selected.last().unwrap();
    e.apply_selection_action(SelectionAction::RoundCorners);
    let rounded = e.desktop.objects.iter().find(|o| o.id == rect_id).unwrap();
    match &rounded.geometry {
        ObjectGeometry::Shape(sd) => assert_eq!(sd.kind, ShapeKind::RoundedRectangle),
        other => panic!("expected rounded rectangle, got {other:?}"),
    }

    // Bring the star (now first) to the front.
    e.desktop.selected = vec![e.desktop.objects[1].id];
    e.apply_selection_action(SelectionAction::BringToFront);
    assert_eq!(e.desktop.objects.last().unwrap().id, rect_id);

    // Straighten a freehand stroke into a clean shape.
    let mut s = make_engine(ToolKind::Pen);
    drag(
        &mut s,
        Point::new(100.0, 100.0),
        Point::new(400.0, 160.0),
        20,
        1000.0,
    );
    assert!(matches!(
        s.desktop.objects[0].geometry,
        ObjectGeometry::Stroke(_)
    ));
    s.apply_selection_action(SelectionAction::Straighten);
    assert!(
        matches!(s.desktop.objects[0].geometry, ObjectGeometry::Shape(_)),
        "straighten converts a freehand stroke into a clean shape"
    );

    // Smooth stroke increases point density on a drawn stroke.
    let mut m = make_engine(ToolKind::Pen);
    drag(
        &mut m,
        Point::new(100.0, 100.0),
        Point::new(400.0, 200.0),
        20,
        1000.0,
    );
    let before = match &m.desktop.objects[0].geometry {
        ObjectGeometry::Stroke(sd) => sd.points.len(),
        other => panic!("expected stroke, got {other:?}"),
    };
    m.apply_selection_action(SelectionAction::Smooth);
    let after = match &m.desktop.objects[0].geometry {
        ObjectGeometry::Stroke(sd) => sd.points.len(),
        other => panic!("expected stroke, got {other:?}"),
    };
    assert!(
        after > before,
        "smoothing should resample the stroke ({before} -> {after})"
    );
}

#[test]
fn selection_align_and_distribute_reposition_objects_with_undo() {
    let mut e = make_engine(ToolKind::Pen);
    e.insert_shape(ShapeKind::Rectangle, Point::new(100.0, 100.0), 60.0);
    e.insert_shape(ShapeKind::Rectangle, Point::new(300.0, 200.0), 40.0);
    e.insert_shape(ShapeKind::Rectangle, Point::new(600.0, 260.0), 80.0);
    let ids: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    assert_eq!(ids.len(), 3);
    let before: Vec<luma_overlay_lib::drawing::geometry::Rect> =
        e.desktop.objects.iter().map(|o| o.world_aabb()).collect();

    // Distribute horizontally: the outer edges stay put and the two inner gaps
    // become equal.
    e.desktop.selected = ids.clone();
    let ev = e.apply_selection_action(SelectionAction::DistributeHorizontal);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    let mut boxes: Vec<_> = e.desktop.objects.iter().map(|o| o.world_aabb()).collect();
    boxes.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
    assert!((boxes[0].x - before.iter().map(|b| b.x).fold(f32::INFINITY, f32::min)).abs() < 1e-3);
    assert!(
        (boxes[2].right()
            - before
                .iter()
                .map(|b| b.right())
                .fold(f32::NEG_INFINITY, f32::max))
        .abs()
            < 1e-3
    );
    let gap1 = boxes[1].x - boxes[0].right();
    let gap2 = boxes[2].x - boxes[1].right();
    assert!((gap1 - gap2).abs() < 1e-3, "uneven gaps {gap1} vs {gap2}");

    // Align top: every selected object shares the combined top edge.
    e.desktop.selected = ids.clone();
    e.apply_selection_action(SelectionAction::AlignTop);
    let top = e
        .desktop
        .objects
        .iter()
        .map(|o| o.world_aabb().y)
        .fold(f32::INFINITY, f32::min);
    for o in &e.desktop.objects {
        assert!((o.world_aabb().y - top).abs() < 1e-3);
    }

    // Two undo steps restore the original scattered geometry.
    e.undo();
    e.undo();
    let restored: Vec<_> = e.desktop.objects.iter().map(|o| o.world_aabb()).collect();
    for (a, b) in before.iter().zip(&restored) {
        assert!((a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3);
    }

    // Align left and bottom, then verify they are idempotent (second call adds
    // no undo step).
    e.desktop.selected = ids.clone();
    e.apply_selection_action(SelectionAction::AlignLeft);
    e.apply_selection_action(SelectionAction::AlignBottom);
    let lefts: Vec<f32> = e.desktop.objects.iter().map(|o| o.world_aabb().x).collect();
    let bottoms: Vec<f32> = e
        .desktop
        .objects
        .iter()
        .map(|o| o.world_aabb().bottom())
        .collect();
    assert!(lefts.iter().all(|x| (x - lefts[0]).abs() < 1e-3));
    assert!(bottoms.iter().all(|y| (y - bottoms[0]).abs() < 1e-3));
    let depth = e.desktop.history.undo_depth();
    let ev = e.apply_selection_action(SelectionAction::AlignLeft);
    assert!(ev.is_empty(), "already aligned selection must be a no-op");
    assert_eq!(e.desktop.history.undo_depth(), depth);

    // Too few objects: align with one object or distribute with two does nothing.
    e.desktop.selected = vec![ids[0]];
    assert!(e
        .apply_selection_action(SelectionAction::AlignLeft)
        .is_empty());
    e.desktop.selected = vec![ids[0], ids[1]];
    assert!(e
        .apply_selection_action(SelectionAction::DistributeHorizontal)
        .is_empty());
}

#[test]
fn selection_bring_forward_and_send_backward_step_by_step() {
    let mut e = make_engine(ToolKind::Pen);
    e.insert_shape(ShapeKind::Rectangle, Point::new(100.0, 100.0), 40.0);
    e.insert_shape(ShapeKind::Rectangle, Point::new(200.0, 100.0), 40.0);
    e.insert_shape(ShapeKind::Rectangle, Point::new(300.0, 100.0), 40.0);
    let ids: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    let (a, b, c) = (ids[0], ids[1], ids[2]);

    e.desktop.selected = vec![a];
    let ev = e.apply_selection_action(SelectionAction::BringForward);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    let order: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    assert_eq!(order, vec![b, a, c]);
    e.apply_selection_action(SelectionAction::BringForward);
    let order: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    assert_eq!(order, vec![b, c, a]);
    // Already at the front: no-op, no extra undo step.
    let depth = e.desktop.history.undo_depth();
    assert!(e
        .apply_selection_action(SelectionAction::BringForward)
        .is_empty());
    assert_eq!(e.desktop.history.undo_depth(), depth);

    e.apply_selection_action(SelectionAction::SendBackward);
    let order: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    assert_eq!(order, vec![b, a, c]);
    e.apply_selection_action(SelectionAction::SendBackward);
    let order: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    assert_eq!(order, vec![a, b, c]);
    assert!(e
        .apply_selection_action(SelectionAction::SendBackward)
        .is_empty());

    // Multi-selection keeps relative order while bubbling one step forward.
    e.desktop.selected = vec![a, b];
    e.apply_selection_action(SelectionAction::BringForward);
    let order: Vec<u64> = e.desktop.objects.iter().map(|o| o.id).collect();
    assert_eq!(order, vec![c, a, b]);
}

#[test]
fn insert_image_is_selectable_undoable_and_renders_pixels() {
    use luma_overlay_lib::drawing::images::rgba_to_png_base64;
    use luma_overlay_lib::drawing::limits::MAX_CANVAS_IMAGE_BYTES;
    use luma_overlay_lib::drawing::renderer::{render_scene, RenderCtx};
    use tiny_skia::{Pixmap, Transform};

    let mut e = make_engine(ToolKind::Pen);
    let red = rgba_to_png_base64(2, 2, &[255, 0, 0, 255].repeat(4)).unwrap();
    let ev = e.insert_image(red.clone(), 2, 2, Point::new(100.0, 100.0), 400.0);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    assert_eq!(e.desktop.objects.len(), 1);
    assert_eq!(e.desktop.selected, vec![e.desktop.objects[0].id]);
    match &e.desktop.objects[0].geometry {
        ObjectGeometry::Image(img) => {
            assert_eq!((img.width, img.height), (2, 2));
            // Tiny images are shown at a minimum display size of 8 px.
            assert!((img.rect.x - 96.0).abs() < 1e-3 && (img.rect.w - 8.0).abs() < 1e-3);
        }
        other => panic!("expected image, got {other:?}"),
    }

    // Large images are scaled down to fit the extent without upscaling.
    let big = rgba_to_png_base64(1, 1, &[0, 0, 255, 255]).unwrap();
    e.insert_image(big.clone(), 200, 100, Point::new(500.0, 500.0), 50.0);
    match &e.desktop.objects[1].geometry {
        ObjectGeometry::Image(img) => {
            assert!((img.rect.w - 50.0).abs() < 1e-3, "w={}", img.rect.w);
            assert!((img.rect.h - 25.0).abs() < 1e-3, "h={}", img.rect.h);
        }
        other => panic!("expected image, got {other:?}"),
    }

    // Garbage payloads are rejected with a toast and no object is added.
    let before = e.desktop.objects.len();
    let ev = e.insert_image("not-base64!!".into(), 10, 10, Point::new(0.0, 0.0), 100.0);
    assert!(has_event(&ev, |x| matches!(x, EngineEvent::Toast(_))));
    assert_eq!(e.desktop.objects.len(), before);

    // Undo removes the last inserted image, redo brings it back.
    e.undo();
    assert_eq!(e.desktop.objects.len(), before - 1);
    e.redo();
    assert_eq!(e.desktop.objects.len(), before);

    // Rendering samples the decoded pixels at the mapped canvas position.
    let mut pm = Pixmap::new(200, 200).unwrap();
    let font_store = fonts();
    let ctx = RenderCtx {
        fonts: &font_store,
        transform: Transform::identity(),
        scale: 1.0,
        visible_canvas: Rect::from_xywh(0.0, 0.0, 200.0, 200.0),
    };
    render_scene(&mut pm, &e.desktop.objects[..1], &ctx);
    let px = &pm.data()[((100 * 200) + 100) * 4..((100 * 200) + 100) * 4 + 4];
    assert!(px[0] > 200 && px[1] < 40 && px[3] > 200, "pixel {px:?}");

    // Canvas image budget rejects further payloads cleanly.
    let huge = "A".repeat(MAX_CANVAS_IMAGE_BYTES);
    let ev = e.insert_image(huge, 10, 10, Point::new(0.0, 0.0), 100.0);
    assert!(has_event(&ev, |x| matches!(x, EngineEvent::Toast(_))));
}

#[test]
fn history_jump_navigates_to_any_step_and_clamps() {
    let mut e = make_engine(ToolKind::Pen);
    e.insert_shape(ShapeKind::Rectangle, Point::new(100.0, 100.0), 40.0);
    e.insert_shape(ShapeKind::Rectangle, Point::new(200.0, 100.0), 40.0);
    e.insert_shape(ShapeKind::Rectangle, Point::new(300.0, 100.0), 40.0);
    assert_eq!(e.desktop.history.undo_depth(), 3);

    let ev = e.history_jump(1);
    assert!(has_event(&ev, |x| matches!(
        x,
        EngineEvent::DocumentChanged { .. }
    )));
    assert_eq!(e.desktop.objects.len(), 1);
    assert_eq!(e.desktop.history.undo_depth(), 1);
    assert_eq!(e.desktop.history.redo_depth(), 2);
    // Jumping to the current position is a no-op with no event.
    assert!(e.history_jump(1).is_empty());

    e.history_jump(3);
    assert_eq!(e.desktop.objects.len(), 3);
    assert_eq!(e.desktop.history.redo_depth(), 0);

    e.history_jump(0);
    assert!(e.desktop.objects.is_empty());
    assert_eq!(e.desktop.history.undo_depth(), 0);
    assert_eq!(e.desktop.history.redo_depth(), 3);

    // Out-of-range targets are clamped to the available history.
    e.history_jump(99);
    assert_eq!(e.desktop.objects.len(), 3);
    assert_eq!(e.desktop.history.undo_depth(), 3);
    e.history_jump(0);
    e.undo();
    assert!(e.desktop.objects.is_empty());
}

#[test]
fn tool_preset_applies_tool_colour_size_opacity_and_smoothing_at_once() {
    let mut e = make_engine(ToolKind::Pen);
    let ev = e.apply_tool_preset(ToolKind::Highlighter, [10, 200, 30], 18.0, 0.45, 0.30);
    let params_events = ev
        .iter()
        .filter(|x| matches!(x, EngineEvent::ParamsChanged(_)))
        .count();
    assert_eq!(params_events, 1, "one atomic ParamsChanged event");
    assert_eq!(e.params.tool, ToolKind::Highlighter);
    assert_eq!(e.params.color, [10, 200, 30]);
    assert!((e.params.size - 18.0).abs() < 1e-4);
    assert!((e.params.opacity - 0.45).abs() < 1e-4);
    assert!((e.params.smoothing - 0.30).abs() < 1e-4);
    assert!(e.params.recent_colors.iter().any(|c| c == "#0AC81E"));
    // Out-of-range values are clamped like the individual setters.
    e.apply_tool_preset(ToolKind::Pen, [1, 2, 3], 9999.0, -1.0, 5.0);
    assert!((e.params.size - 240.0).abs() < 1e-4);
    assert!((e.params.opacity - 0.05).abs() < 1e-4);
    assert!((e.params.smoothing - 1.0).abs() < 1e-4);
}
