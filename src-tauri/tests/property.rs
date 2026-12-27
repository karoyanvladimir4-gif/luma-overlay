//! Deterministic property-style tests for parsers and session validation.
//! No external fuzzing dependency is required: a fixed xorshift generator
//! drives thousands of boundary-heavy inputs so regressions are reproducible
//! in CI and offline.

use luma_overlay_lib::drawing::dsl::{parse_shapes, MAX_SHAPES_PER_INPUT};
use luma_overlay_lib::drawing::geometry::{point_in_polygon, Point, Rect};
use luma_overlay_lib::drawing::objects::{
    FreehandKind, Object, ObjectGeometry, ShapeData, ShapeGeometry, ShapeKind, StickyData,
    StrokeData, StrokePoint, TipShape,
};
use luma_overlay_lib::session::{
    validate_session, SessionCanvas, SessionData, SessionStore, MAX_COORD_ABS, MAX_SESSION_OBJECTS,
};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn f32(&mut self) -> f32 {
        // Mix finite values, huge magnitudes and non-finite bit patterns.
        match self.below(16) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => -0.0,
            4 => f32::MAX,
            5 => f32::MIN,
            _ => ((self.next() % 200_000) as f32 - 100_000.0) / 37.0,
        }
    }
}

#[test]
fn dsl_random_garbage_never_panics_and_respects_limits() {
    let alphabet: Vec<char> =
        "rect circle roundrect line arrow triangle diamond polygon text sticky marker freeform r= w= x R= #1234567890.,-+ \n\t\r\u{1F600}Ж".chars().collect();
    let mut rng = Rng(0x9E3779B97F4A7C15);
    for _ in 0..2000 {
        let len = rng.below(160);
        let s: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        let parsed = parse_shapes(&s);
        if let Ok(shapes) = parsed {
            assert!(shapes.len() <= MAX_SHAPES_PER_INPUT);
        }
    }
    // A valid maximum-size input succeeds; one line more reports an error.
    let many = "rect 0,0 2x2\n".repeat(MAX_SHAPES_PER_INPUT);
    assert_eq!(parse_shapes(&many).unwrap().len(), MAX_SHAPES_PER_INPUT);
    let too_many = "rect 0,0 2x2\n".repeat(MAX_SHAPES_PER_INPUT + 1);
    assert!(parse_shapes(&too_many).is_err());
}

#[test]
fn session_validation_survives_random_geometry_and_enforces_finite_bounds() {
    let mut rng = Rng(0xDEADBEEFCAFEBABE);
    for _ in 0..600 {
        let mut data = SessionData::new("fuzz", 1);
        let mut objects = Vec::new();
        for id in 1..=(1 + rng.below(4) as u64) {
            let object = match rng.below(4) {
                0 => Object::new(
                    id,
                    ObjectGeometry::Stroke(StrokeData {
                        kind: FreehandKind::Pen,
                        points: (0..1 + rng.below(8))
                            .map(|_| StrokePoint::new(rng.f32(), rng.f32(), rng.f32()))
                            .collect(),
                        width: rng.f32(),
                        tip: TipShape::Round,
                        speed_sensitive: rng.below(2) == 0,
                        seed: rng.next() as u32,
                    }),
                    [1, 2, 3],
                    if rng.below(5) == 0 { rng.f32() } else { 1.0 },
                ),
                1 => Object::new(
                    id,
                    ObjectGeometry::Shape(ShapeData {
                        kind: ShapeKind::Rectangle,
                        geometry: ShapeGeometry::Rect(Rect::from_xywh(
                            rng.f32(),
                            rng.f32(),
                            rng.f32(),
                            rng.f32(),
                        )),
                        width: rng.f32(),
                        fill: None,
                        corner_radius: rng.f32(),
                    }),
                    [1, 2, 3],
                    rng.f32(),
                ),
                2 => Object::new(
                    id,
                    ObjectGeometry::Sticky(StickyData {
                        rect: Rect::from_xywh(rng.f32(), rng.f32(), rng.f32(), rng.f32()),
                        text: "x".repeat(rng.below(32)),
                        text_size: rng.f32(),
                    }),
                    [1, 2, 3],
                    1.0,
                ),
                _ => Object::new(
                    id,
                    ObjectGeometry::Text(luma_overlay_lib::drawing::objects::TextData {
                        position: Point::new(rng.f32(), rng.f32()),
                        text: "y".repeat(rng.below(32)),
                        font_family: "Segoe UI".into(),
                        size: rng.f32(),
                        bold: false,
                        align: luma_overlay_lib::config::settings::TextAlign::Left,
                        stretch_x: rng.f32(),
                        layout_size: [rng.f32(), rng.f32()],
                    }),
                    [1, 2, 3],
                    1.0,
                ),
            };
            objects.push(object);
        }
        data.desktop = SessionCanvas {
            objects,
            next_id: 9,
            next_marker: 1,
            zoom: rng.f32(),
            offset_x: rng.f32(),
            offset_y: rng.f32(),
        };
        data.panel.zoom = rng.f32();
        let ok = validate_session(&data).is_ok();
        // Whatever the outcome, no panic — and accepted objects must be finite.
        if ok {
            for o in data.desktop.objects.iter().chain(data.panel.objects.iter()) {
                assert!(o.rotation.is_finite());
                assert!(o.opacity.is_finite());
                if let ObjectGeometry::Stroke(s) = &o.geometry {
                    for p in &s.points {
                        assert!(p.x.is_finite() && p.x.abs() <= MAX_COORD_ABS);
                        assert!(p.y.is_finite() && p.y.abs() <= MAX_COORD_ABS);
                    }
                }
            }
        }
    }
    // Oversized object lists are rejected before geometry traversal.
    let mut huge = SessionData::new("huge", 1);
    huge.desktop.objects = (0..=MAX_SESSION_OBJECTS as u64)
        .map(|id| {
            Object::new(
                id,
                ObjectGeometry::Sticky(StickyData {
                    rect: Rect::from_xywh(0.0, 0.0, 1.0, 1.0),
                    text: String::new(),
                    text_size: 12.0,
                }),
                [255, 255, 255],
                1.0,
            )
        })
        .collect();
    assert!(validate_session(&huge).is_err());
}

#[test]
fn session_path_resolution_random_inputs_never_escape() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = dir.path().join("profile").join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let store = SessionStore::new(&sessions);
    let canonical_sessions = std::fs::canonicalize(&sessions).unwrap();
    let mut rng = Rng(0x1234567890ABCDEF);
    let names = [
        "ok.luma",
        "evil.luma",
        "..",
        ".",
        "sub",
        "autosave.luma",
        "x.txt",
        "a\\..\\b.luma",
        "",
    ];
    for _ in 0..800 {
        let mut p = if rng.below(2) == 0 {
            sessions.clone()
        } else {
            dir.path().join("profile").join("other")
        };
        for _ in 0..1 + rng.below(3) {
            p.push(names[rng.below(names.len())]);
        }
        let text = p.to_string_lossy().to_string();
        if let Ok(resolved) = store.resolve(&text) {
            let parent = resolved.parent().expect("resolved path has a parent");
            assert_eq!(
                std::fs::canonicalize(parent).unwrap(),
                canonical_sessions,
                "resolved path escaped sessions dir: {}",
                resolved.display()
            );
            assert_eq!(resolved.extension().and_then(|e| e.to_str()), Some("luma"));
            assert_ne!(
                resolved.file_name().and_then(|n| n.to_str()),
                Some("autosave.luma")
            );
        }
    }
}

#[test]
fn point_in_polygon_is_stable_for_rotations_and_degenerate_inputs() {
    let rect = [
        Point::new(0.0, 0.0),
        Point::new(100.0, 0.0),
        Point::new(100.0, 60.0),
        Point::new(0.0, 60.0),
    ];
    let reversed = [rect[3], rect[2], rect[1], rect[0]];
    let inside = [
        Point::new(50.0, 30.0),
        Point::new(1.0, 1.0),
        Point::new(99.0, 59.0),
    ];
    let outside = [
        Point::new(-1.0, 30.0),
        Point::new(101.0, 30.0),
        Point::new(50.0, 61.0),
    ];
    for p in inside {
        assert!(point_in_polygon(p, &rect));
        assert!(point_in_polygon(p, &reversed));
    }
    for p in outside {
        assert!(!point_in_polygon(p, &rect));
        assert!(!point_in_polygon(p, &reversed));
    }
    // Degenerate polygons must not panic.
    for n in 0..=2 {
        let poly = &rect[..n];
        let _ = point_in_polygon(Point::new(50.0, 30.0), poly);
    }
}

#[test]
fn chord_parser_random_strings_never_panic_and_reparse_canonically() {
    use luma_overlay_lib::hotkeys::chord::Chord;
    let alphabet: Vec<char> =
        "Ctrl+Shift+Alt+WinABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789F1F12SpaceEscTabEnterBackspaceDeleteInsertHomeEndPageUpPageDownLeftRightUpDownNum+,-./[]\\;'\" ".chars().collect();
    let mut rng = Rng(0xC0FF_EE12_3456_789A);
    for _ in 0..2500 {
        let len = rng.below(48);
        let s: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        if let Ok(parsed) = s.parse::<Chord>() {
            let rendered = parsed.to_string();
            let reparsed: Chord = rendered.parse().expect("canonical chord must reparse");
            assert_eq!(parsed, reparsed, "round-trip for {s:?} -> {rendered:?}");
            assert!(parsed.modifier_count() <= 4);
        }
    }
    for good in ["Ctrl+Shift+F5", "Alt+Q", "CapsLock", "F12", "Shift+/"] {
        assert!(good.parse::<Chord>().is_ok(), "expected valid chord {good}");
    }
}

#[test]
fn settings_lossy_migration_random_json_never_panics_and_stays_finite() {
    use luma_overlay_lib::config::settings::{AppSettings, SETTINGS_VERSION};
    let mut rng = Rng(0x5E77_71A6_5000_0001);
    for _ in 0..800 {
        let mut map = serde_json::Map::new();
        map.insert(
            "version".into(),
            serde_json::json!(1 + (rng.below(SETTINGS_VERSION as usize + 2) as u32)),
        );
        for section in [
            "general",
            "overlay",
            "drawing",
            "appearance",
            "performance",
            "export",
            "advanced",
            "hotkeys",
        ] {
            if rng.below(3) == 0 {
                continue;
            }
            let mut obj = serde_json::Map::new();
            match rng.below(5) {
                0 => {
                    obj.insert("unknown_field".into(), serde_json::json!(rng.next()));
                }
                1 => {
                    obj.insert("ui_scale".into(), serde_json::json!(rng.f32()));
                }
                2 => {
                    obj.insert("theme".into(), serde_json::json!("not-a-theme"));
                }
                3 => {
                    obj.insert(
                        "history_memory_mb".into(),
                        serde_json::json!(rng.next() as i64),
                    );
                }
                _ => {
                    obj.insert("target_fps".into(), serde_json::json!(rng.next() % 100000));
                }
            }
            map.insert(section.into(), serde_json::Value::Object(obj));
        }
        let value = serde_json::Value::Object(map);
        if let Ok(parsed) = AppSettings::from_json_value_lossy(value) {
            let mut settings = parsed.settings;
            settings.sanitize();
            let json = serde_json::to_string(&settings).expect("settings serialize");
            assert!(json.len() < 2 * 1024 * 1024, "settings must stay bounded");
            assert!(settings.appearance.ui_scale.is_finite());
            assert!(settings.appearance.ui_scale > 0.0);
            assert!(settings.performance.target_fps >= 15);
        }
    }
}

#[test]
fn geometry_and_path_builders_survive_extreme_inputs() {
    use luma_overlay_lib::drawing::dirty::IntRect;
    use luma_overlay_lib::drawing::spatial::{SpatialBuildKey, SpatialIndex};
    use luma_overlay_lib::drawing::stroke::{build_ribbon_path, build_smooth_path};
    let mut rng = Rng(0x1357_9BDF_2468_ACE0);
    let mut objects = Vec::new();
    for id in 0..30u64 {
        let pts: Vec<StrokePoint> = (0..8)
            .map(|_| StrokePoint::new(rng.f32(), rng.f32(), rng.f32()))
            .collect();
        let _ = build_smooth_path(&pts);
        let _ = build_ribbon_path(&pts, rng.f32(), rng.below(2) == 0);
        objects.push(Object::new(
            id,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Rectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(
                    rng.f32(),
                    rng.f32(),
                    rng.f32(),
                    rng.f32(),
                )),
                width: rng.f32(),
                fill: None,
                corner_radius: rng.f32(),
            }),
            [1, 2, 3],
            1.0,
        ));
    }
    let mut index = SpatialIndex::build(
        SpatialBuildKey {
            canvas: 0,
            revision: 1,
        },
        &objects,
    );
    let _ = index.query_point(Point::new(rng.f32(), rng.f32()), rng.f32().abs());
    let _ = index.query_rect(Rect::from_xywh(rng.f32(), rng.f32(), rng.f32(), rng.f32()));
    let _ = IntRect::from_rect_f32(
        Rect::from_xywh(rng.f32(), rng.f32(), rng.f32(), rng.f32()),
        rng.f32(),
    );
}
