//! Golden-image regression tests (item 40): deterministic scenes covering all
//! drawing tools, rotation, zoom, text/sticky layout and the spotlight dim pass.
//!
//! Reference PNGs live in `src-tauri/tests/golden/`. Run with `BLESS_GOLDEN=1`
//! to (re)generate them after an intentional visual change. Comparison allows
//! a small per-channel tolerance and a tiny fraction of differing pixels to
//! absorb OS font-rasterisation differences on CI machines while still catching
//! any real rendering regression.

use luma_overlay_lib::config::settings::{AppSettings, TextAlign};
use luma_overlay_lib::drawing::engine::{Engine, RenderOptions};
use luma_overlay_lib::drawing::geometry::{Point, Rect};
use luma_overlay_lib::drawing::objects::{
    FreehandKind, Object, ObjectGeometry, RulerData, ShapeData, ShapeGeometry, ShapeKind,
    SpotlightData, StickyData, StrokeData, StrokePoint, TextData, TipShape,
};
use luma_overlay_lib::drawing::text::FontStore;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tiny_skia::Pixmap;

fn fonts() -> Arc<FontStore> {
    static FONTS: OnceLock<Arc<FontStore>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let store = Arc::new(FontStore::new());
            store.preload();
            store
        })
        .clone()
}

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(format!("{name}.png"))
}

fn render_fixture(kind: &str) -> Pixmap {
    let fonts = fonts();
    let mut settings = AppSettings::default();
    settings.drawing.tool = luma_overlay_lib::drawing::objects::ToolKind::Pen;
    let mut e = Engine::new(&settings, fonts.clone());
    let scale = fonts.measure("Golden", "Segoe UI", 26.0, true, TextAlign::Left);
    let mut objects = vec![
        Object::new(
            1,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Pen,
                points: (0..40)
                    .map(|i| {
                        let t = i as f32 / 39.0;
                        StrokePoint::new(
                            30.0 + t * 190.0,
                            70.0 + (t * std::f32::consts::TAU).sin() * 35.0,
                            0.65 + 0.35 * (t * 3.0).cos().abs(),
                        )
                    })
                    .collect(),
                width: 7.0,
                tip: TipShape::Round,
                speed_sensitive: true,
                seed: 17,
            }),
            [230, 57, 70],
            0.92,
        ),
        Object::new(
            2,
            ObjectGeometry::Stroke(StrokeData {
                kind: FreehandKind::Highlighter,
                points: (0..16)
                    .map(|i| {
                        StrokePoint::new(40.0 + i as f32 * 22.0, 250.0 + (i % 2) as f32 * 2.0, 0.9)
                    })
                    .collect(),
                width: 18.0,
                tip: TipShape::Flat,
                speed_sensitive: false,
                seed: 3,
            }),
            [255, 214, 10],
            0.45,
        ),
        Object::new(
            3,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::RoundedRectangle,
                geometry: ShapeGeometry::Rect(Rect::from_xywh(60.0, 145.0, 115.0, 72.0)),
                width: 3.0,
                fill: Some([50, 173, 230]),
                corner_radius: 12.0,
            }),
            [20, 90, 170],
            0.95,
        ),
        Object::new(
            4,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Arrow,
                geometry: ShapeGeometry::Line {
                    start: Point::new(35.0, 300.0),
                    end: Point::new(430.0, 278.0),
                },
                width: 2.5,
                fill: None,
                corner_radius: 0.0,
            }),
            [40, 40, 48],
            1.0,
        ),
        Object::new(
            5,
            ObjectGeometry::Shape(ShapeData {
                kind: ShapeKind::Circle,
                geometry: ShapeGeometry::Circle {
                    center: Point::new(355.0, 80.0),
                    radius: 38.0,
                },
                width: 2.4,
                fill: Some([52, 199, 89]),
                corner_radius: 0.0,
            }),
            [15, 110, 70],
            0.95,
        ),
        Object::new(
            6,
            ObjectGeometry::Text(TextData {
                position: Point::new(215.0, 118.0),
                text: "Golden".into(),
                font_family: "Segoe UI".into(),
                size: 26.0,
                bold: true,
                align: TextAlign::Left,
                stretch_x: 1.0,
                layout_size: [scale[0].max(26.0 * 0.28), scale[1].max(26.0 * 1.1)],
            }),
            [24, 24, 30],
            1.0,
        ),
        Object::new(
            7,
            ObjectGeometry::Sticky(StickyData {
                rect: Rect::from_xywh(260.0, 20.0, 150.0, 88.0),
                text: "Note\nsecond line".into(),
                text_size: 15.0,
            }),
            [255, 225, 110],
            1.0,
        ),
        Object::new(
            8,
            ObjectGeometry::Marker(luma_overlay_lib::drawing::objects::MarkerData {
                center: Point::new(420.0, 210.0),
                radius: 18.0,
                label: "1".into(),
            }),
            [255, 59, 48],
            1.0,
        ),
        Object::new(
            9,
            ObjectGeometry::Ruler(RulerData {
                start: Point::new(300.0, 190.0),
                end: Point::new(430.0, 155.0),
            }),
            [30, 120, 220],
            1.0,
        ),
        Object::new(
            10,
            ObjectGeometry::Spotlight(SpotlightData {
                hole: Rect::from_xywh(165.0, 152.0, 165.0, 100.0),
            }),
            [0, 0, 0],
            0.9,
        ),
    ];
    objects[2].rotation = 11.0;
    e.desktop.objects = objects;
    e.desktop.touch_revision();
    if kind == "zoom_rotate" {
        e.desktop.view.zoom = 1.45;
        e.desktop.view.offset = Point::new(-55.0, 18.0);
        e.desktop.objects[5].rotation = 24.0;
    }
    let mut pm = Pixmap::new(480, 320).unwrap();
    // Legacy direct-caller backdrop: a neutral light sheet under the scene.
    pm.data_mut().fill(0);
    paint_light_backdrop(&mut pm);
    let opts = RenderOptions {
        now_ms: 1000.0,
        show_interaction_ui: false,
        allow_grid: false,
        grid_light: true,
        caret_visible: false,
        accent: [10, 132, 255],
    };
    let _ = e.render_active(&mut pm, Point::new(0.0, 0.0), (480, 320), &opts);
    pm
}

fn paint_light_backdrop(pm: &mut Pixmap) {
    for px in pm.data_mut().chunks_exact_mut(4) {
        px.copy_from_slice(&[246, 247, 249, 255]);
    }
}

#[test]
fn golden_tools_scene_and_zoom_rotation() {
    std::fs::create_dir_all(golden_path("").parent().unwrap()).unwrap();
    let bless = std::env::var("BLESS_GOLDEN").is_ok();
    for name in ["tools_light", "zoom_rotate"] {
        let rendered = render_fixture(name);
        let path = golden_path(name);
        if bless || !path.exists() {
            std::fs::write(&path, rendered.encode_png().expect("encode golden PNG"))
                .expect("write golden PNG");
            continue;
        }
        let expected_bytes = std::fs::read(&path).expect("read golden PNG");
        let expected = Pixmap::decode_png(&expected_bytes).expect("decode golden PNG");
        assert_eq!(
            (rendered.width(), rendered.height()),
            (expected.width(), expected.height()),
            "{name}: dimensions changed"
        );
        let (mut differing, mut worst) = (0u32, 0i32);
        for (a, b) in rendered
            .data()
            .chunks_exact(4)
            .zip(expected.data().chunks_exact(4))
        {
            let d = a
                .iter()
                .zip(b.iter())
                .map(|(x, y)| (*x as i32 - *y as i32).abs())
                .max()
                .unwrap_or(0);
            worst = worst.max(d);
            if d > 6 {
                differing += 1;
            }
        }
        let total = rendered.width() * rendered.height();
        let fraction = differing as f32 / total as f32;
        assert!(
            fraction <= 0.02 && worst <= 96,
            "{name}: golden mismatch differing={differing}/{total} ({:.2}%) worst_channel_delta={worst}. \
             Run BLESS_GOLDEN=1 only for an intentional visual change.",
            fraction * 100.0
        );
    }
}
