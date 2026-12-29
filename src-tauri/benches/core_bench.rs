//! Dependency-free reproducible micro-benchmarks for the performance-critical
//! core (DSL parser, layered scene rasteriser, dirty-rect swizzle, PNG/JPEG
//! export and undo history trimming). Run with `cargo bench --bench core_bench`.
//!
//! Each measurement warms up, then reports median / p95 / mean in
//! microseconds. Set `BENCH_JSON=1` to additionally emit machine-readable
//! `BENCH_JSON {...}` lines consumed by `scripts/bench-check.cjs`.

use luma_overlay_lib::config::settings::{AppSettings, ExportFormat};
use luma_overlay_lib::drawing::dirty::IntRect;
use luma_overlay_lib::drawing::dsl::parse_shapes;
use luma_overlay_lib::drawing::engine::{Engine, Mods, NoScreen, PointerButton, RenderOptions};
use luma_overlay_lib::drawing::geometry::{Point, Rect};
use luma_overlay_lib::drawing::history::History;
use luma_overlay_lib::drawing::objects::{
    FreehandKind, Object, ObjectGeometry, ShapeData, ShapeGeometry, ShapeKind, StrokeData,
    StrokePoint, TipShape,
};
use luma_overlay_lib::drawing::renderer::{render_scene, RenderCtx};
use luma_overlay_lib::drawing::text::FontStore;
use luma_overlay_lib::export::{render_and_encode, unpremultiply, SceneSnapshot};
use luma_overlay_lib::overlay::window::{swizzle_rgba_to_bgra, swizzle_rgba_to_bgra_rect};
use std::sync::Arc;
use std::time::Instant;
use tiny_skia::{Pixmap, Transform};

fn bench<F: FnMut()>(name: &str, iterations: usize, mut f: F) {
    for _ in 0..2 {
        f();
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let median = samples[samples.len() / 2];
    let p95_idx = ((samples.len() as f32 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(samples.len() - 1);
    let p95 = samples[p95_idx];
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    println!(
        "{name:45} median={median:9.1} µs  p95={p95:9.1} µs  mean={mean:9.1} µs  n={iterations}"
    );
    if std::env::var("BENCH_JSON").is_ok() {
        println!(
            "BENCH_JSON {{\"name\":\"{name}\",\"median_us\":{median:.1},\"p95_us\":{p95:.1},\"mean_us\":{mean:.1},\"iterations\":{iterations}}}"
        );
    }
}

fn sample_objects(count: usize) -> Vec<Object> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let id = i as u64 + 1;
        if i % 3 == 0 {
            let pts: Vec<StrokePoint> = (0..24)
                .map(|k| {
                    StrokePoint::new(
                        (i % 20) as f32 * 60.0 + k as f32 * 4.0,
                        (i % 12) as f32 * 45.0 + (k as f32 * 0.7).sin() * 20.0,
                        0.8,
                    )
                })
                .collect();
            out.push(Object::new(
                id,
                ObjectGeometry::Stroke(StrokeData {
                    kind: FreehandKind::Pen,
                    points: pts,
                    width: 4.0,
                    tip: TipShape::Round,
                    speed_sensitive: false,
                    seed: 7,
                }),
                [255, 59, 48],
                0.95,
            ));
        } else {
            let r = Rect::from_xywh(
                (i % 20) as f32 * 60.0 + 10.0,
                (i % 12) as f32 * 45.0 + 10.0,
                110.0,
                70.0,
            );
            out.push(Object::new(
                id,
                ObjectGeometry::Shape(ShapeData {
                    kind: ShapeKind::Rectangle,
                    geometry: ShapeGeometry::Rect(r),
                    width: 3.0,
                    fill: if i % 2 == 0 {
                        Some([10, 132, 255])
                    } else {
                        None
                    },
                    corner_radius: 8.0,
                }),
                [10, 132, 255],
                1.0,
            ));
        }
    }
    out
}

fn main() {
    let settings = AppSettings::default();

    // 1. Text-to-shape DSL parser (500 shapes = maximum input).
    let dsl = "rect 0,0 10x10 #FF0000\ncircle 5,5 r=4\nline 0,0 30,40\n".repeat(166);
    bench("dsl.parse_shapes(~498 shapes)", 100, || {
        let parsed = parse_shapes(&dsl).expect("bench DSL must parse");
        assert!(parsed.len() > 400);
    });

    // 2. RGBA → BGRA swizzle into the DIB at 1080p and 4K (full frames).
    for (label, w, h) in [
        ("swizzle.1080p full (1920x1080)", 1920usize, 1080usize),
        ("swizzle.4k full (3840x2160)", 3840, 2160),
    ] {
        let mut src = vec![0u8; w * h * 4];
        for (i, px) in src.chunks_exact_mut(4).enumerate() {
            px[0] = (i & 0xFF) as u8;
            px[1] = ((i >> 8) & 0xFF) as u8;
            px[2] = ((i >> 16) & 0xFF) as u8;
            px[3] = 255;
        }
        let mut dst = vec![0u8; src.len()];
        let iters = if w > 3000 { 30 } else { 60 };
        bench(label, iters, || {
            swizzle_rgba_to_bgra(&src, &mut dst);
            assert_eq!(dst[0], src[2]);
        });
    }

    // 2b. Dirty-rect swizzle of a typical moving-preview box on a 1080p surface.
    let (sw, sh) = (1920u32, 1080u32);
    let src = vec![128u8; (sw * sh * 4) as usize];
    let mut dst = vec![0u8; src.len()];
    let dirty = IntRect::from_xyxy(600, 300, 1000, 600); // ~120k px
    bench("swizzle.1080p dirty preview rect", 120, || {
        let px = swizzle_rgba_to_bgra_rect(&src, &mut dst, sw, sh, dirty, true);
        assert_eq!(px, 400 * 300);
    });

    // 3. Scene rendering (240 mixed objects at 1920x1080).
    let fonts = Arc::new(FontStore::new());
    fonts.preload();
    let objects = sample_objects(240);
    let mut pixmap = Pixmap::new(1920, 1080).unwrap();
    let ctx = RenderCtx {
        fonts: &fonts,
        transform: Transform::identity(),
        scale: 1.0,
        visible_canvas: Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0),
    };
    bench("render.scene 240 objects 1080p", 20, || {
        pixmap.data_mut().fill(0);
        render_scene(&mut pixmap, &objects, &ctx);
    });

    // 3b. Layered committed-scene cache hit while a live preview stroke moves.
    let mut engine = Engine::new(&settings, fonts.clone());
    engine.desktop.objects = sample_objects(240);
    engine.desktop.touch_revision();
    engine.pointer_down(
        PointerButton::Left,
        Point::new(300.0, 300.0),
        Mods::default(),
        0.0,
        &NoScreen,
    );
    for i in 1..=40 {
        engine.pointer_move(
            Point::new(
                300.0 + i as f32 * 8.0,
                320.0 + (i as f32 * 0.5).sin() * 30.0,
            ),
            Mods::default(),
            i as f64 * 8.0,
        );
    }
    let opts = RenderOptions {
        now_ms: 1000.0,
        ..RenderOptions::default()
    };
    let mut cache_pm = Pixmap::new(1920, 1080).unwrap();
    engine.render_active_tracked(
        &mut cache_pm,
        Point::new(0.0, 0.0),
        (1920, 1080),
        &opts,
        |pm| pm.data_mut().fill(0),
    );
    bench("engine.cache_hit 240obj + preview 1080p", 60, || {
        let (_, dirty) = engine.render_active_tracked(
            &mut cache_pm,
            Point::new(0.0, 0.0),
            (1920, 1080),
            &opts,
            |pm| pm.data_mut().fill(0),
        );
        assert!(!dirty.is_empty());
    });

    // 3c. Long 10k-point freehand stroke rasterisation.
    let long_points: Vec<StrokePoint> = (0..10_000)
        .map(|i| {
            let t = i as f32 / 10_000.0;
            StrokePoint::new(
                t * 1900.0,
                540.0 + (t * 60.0).sin() * 300.0 * (1.0 - t * 0.4),
                0.45 + 0.5 * (t * 20.0).sin().abs(),
            )
        })
        .collect();
    let long_objects = vec![Object::new(
        1,
        ObjectGeometry::Stroke(StrokeData {
            kind: FreehandKind::Brush,
            points: long_points,
            width: 14.0,
            tip: TipShape::Round,
            speed_sensitive: true,
            seed: 9,
        }),
        [30, 120, 220],
        0.9,
    )];
    bench("render.long_stroke 10k points 1080p", 5, || {
        pixmap.data_mut().fill(0);
        render_scene(&mut pixmap, &long_objects, &ctx);
    });

    // 3b. Premultiplied -> straight RGBA conversion at 1080p (PNG export hot
    // path). Pixels use varying semi-transparent alpha so the LUT path is
    // exercised instead of the fully-opaque shortcut.
    let mut alpha_pix = Pixmap::new(1920, 1080).unwrap();
    for (i, px) in alpha_pix.data_mut().chunks_exact_mut(4).enumerate() {
        let a = 32 + (i % 224) as u16;
        let c0 = (i % 251) as u16;
        let c1 = (i * 7 % 253) as u16;
        let c2 = (i * 13 % 257) as u16;
        px[0] = (c0 * a / 255) as u8;
        px[1] = (c1 * a / 255) as u8;
        px[2] = (c2 * a / 255) as u8;
        px[3] = a as u8;
    }
    bench("export.unpremultiply 1080p", 30, || {
        let out = unpremultiply(&alpha_pix);
        assert_eq!(out.len(), 1920 * 1080 * 4);
    });

    // 4. Export pipeline (render + PNG/JPEG encode at default 1x 1920x1080).
    let snapshot = SceneSnapshot {
        desktop_objects: objects.clone(),
        panel_objects: Vec::new(),
        panel_size: (800.0, 600.0),
        virtual_screen: Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0),
        fonts: fonts.clone(),
    };
    let mut export_settings = settings.export.clone();
    export_settings.scale = 1.0;
    export_settings.format = ExportFormat::Png;
    bench("export.render_and_encode 1080p PNG", 5, || {
        let (plan, bytes) = render_and_encode(&snapshot, &export_settings).expect("export");
        assert_eq!((plan.output_width, plan.output_height), (1920, 1080));
        assert!(!bytes.is_empty());
    });
    export_settings.format = ExportFormat::Jpeg;
    export_settings.transparent_background = false;
    bench("export.render_and_encode 1080p JPEG", 5, || {
        let (plan, bytes) = render_and_encode(&snapshot, &export_settings).expect("export");
        assert_eq!((plan.output_width, plan.output_height), (1920, 1080));
        assert!(!bytes.is_empty());
    });

    // 5. Undo-history record/trim with a bounded shared memory budget.
    let snapshots: Vec<Vec<Object>> = (0..200)
        .map(|i| {
            vec![
                sample_objects(1).remove(0),
                Object::new(
                    10_000 + i as u64,
                    ObjectGeometry::Shape(ShapeData {
                        kind: ShapeKind::Rectangle,
                        geometry: ShapeGeometry::Rect(Rect::from_xywh(0.0, 0.0, 20.0, 20.0)),
                        width: 2.0,
                        fill: None,
                        corner_radius: 0.0,
                    }),
                    [255, 255, 255],
                    1.0,
                ),
            ]
        })
        .collect();
    bench("history.record 200 snapshots (bounded)", 50, || {
        let mut h = History::with_budget(2000, 256 * 1024);
        for s in &snapshots {
            h.record(s.clone());
        }
        assert!(h.memory_used() <= 256 * 1024 || h.undo_depth() == 1);
    });
}
