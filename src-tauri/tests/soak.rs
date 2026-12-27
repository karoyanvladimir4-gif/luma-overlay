//! Soak / stress coverage (item 42 & 45).
//!
//! The default test is a bounded, fast CI soak of the drawing engine + hotkey
//! state machine. The long-running variant simulates hours of pointer traffic
//! and is marked `#[ignore]` so it can be run on release candidates with:
//! `cargo test --test soak --release -- --ignored --nocapture`.

use luma_overlay_lib::config::settings::AppSettings;
use luma_overlay_lib::drawing::engine::{Engine, Mods, PointerButton, RenderOptions};
use luma_overlay_lib::drawing::geometry::Point;
use luma_overlay_lib::drawing::objects::ToolKind;
use luma_overlay_lib::drawing::text::FontStore;
use luma_overlay_lib::hotkeys::chord::Chord;
use luma_overlay_lib::hotkeys::state::{BindingSpec, HotkeySignal, HotkeyState};
use luma_overlay_lib::memory::memory_status;
use std::sync::Arc;
use std::time::Instant;
use tiny_skia::Pixmap;

struct NoScreen;
impl luma_overlay_lib::drawing::engine::ScreenAccess for NoScreen {}

fn engine() -> Engine {
    let mut settings = AppSettings::default();
    settings.drawing.tool = ToolKind::Pen;
    settings.drawing.auto_shape_enabled = false;
    settings.performance.history_memory_mb = 16;
    settings.performance.max_undo_steps = 64;
    let fonts = Arc::new(FontStore::new());
    fonts.preload();
    Engine::new(&settings, fonts)
}

fn draw_stroke(e: &mut Engine, index: usize, points: usize, now: &mut f64) {
    let x = 40.0 + (index % 12) as f32 * 55.0;
    let y = 40.0 + (index % 7) as f32 * 45.0;
    e.pointer_down(
        PointerButton::Left,
        Point::new(x, y),
        Mods::default(),
        *now,
        &NoScreen,
    );
    for k in 1..=points {
        let t = k as f32 / points as f32;
        *now += 4.0;
        e.pointer_move(
            Point::new(x + t * 160.0, y + (t * 9.0).sin() * 22.0),
            Mods::default(),
            *now,
        );
    }
    *now += 8.0;
    e.pointer_up(
        PointerButton::Left,
        Point::new(x + 160.0, y),
        Mods::default(),
        *now,
        &NoScreen,
    );
}

fn hotkeys_soak(cycles: usize) {
    let mut state = HotkeyState::new();
    let specs = [
        BindingSpec {
            action: luma_overlay_lib::hotkeys::actions::HotkeyAction::HoldActivate,
            chord: "Ctrl+Space".parse::<Chord>().unwrap(),
            suppress: true,
        },
        BindingSpec {
            action: luma_overlay_lib::hotkeys::actions::HotkeyAction::Undo,
            chord: "Ctrl+Z".parse::<Chord>().unwrap(),
            suppress: true,
        },
    ];
    let mut signals: Vec<HotkeySignal> = Vec::new();
    for i in 0..cycles {
        let mut emit = |sig: HotkeySignal| signals.push(sig);
        // Deliberately inject lost key-up events and let reconcile repair them.
        state.on_key(0x11, true, &specs, false, &mut emit);
        state.on_key(0x20, true, &specs, false, &mut emit);
        if i % 5 != 0 {
            state.on_key(0x20, false, &specs, false, &mut emit);
            state.on_key(0x11, false, &specs, false, &mut emit);
        } else {
            state.reconcile(&|vk| vk != 0x20 && vk != 0x11, &specs, false, &mut emit);
        }
        if signals.len() > 4096 {
            signals.clear();
        }
    }
    assert!(!state.has_active(), "soak left a latched key behind");
}

#[test]
fn short_engine_and_hotkey_soak_is_bounded() {
    let mut e = engine();
    let mut now = 0.0f64;
    let mut pm = Pixmap::new(800, 600).unwrap();
    let opts = RenderOptions {
        now_ms: 0.0,
        show_interaction_ui: true,
        allow_grid: true,
        ..RenderOptions::default()
    };
    let before = memory_status().working_set_bytes;
    for i in 0..140 {
        draw_stroke(&mut e, i, 14, &mut now);
        if i % 8 == 0 {
            let _ = e.render_active(
                &mut pm,
                Point::new(0.0, 0.0),
                (800, 600),
                &RenderOptions {
                    now_ms: now,
                    ..opts
                },
            );
        }
        if i % 11 == 0 && e.desktop.history.undo_depth() > 2 {
            let _ = e.undo();
            let _ = e.redo();
        }
        if i % 23 == 0 {
            e.clear_selected();
        }
        if i % 37 == 0 {
            let _ = e.clear_all();
        }
    }
    assert!(e.desktop.history.undo_depth() <= e.params.max_undo_steps);
    assert!(
        e.desktop.history.memory_used() <= 16 * 1024 * 1024 || e.desktop.history.undo_depth() <= 1
    );
    hotkeys_soak(3_000);
    let after = memory_status().working_set_bytes;
    // Bounded caches/history: working set must not grow by tens of megabytes
    // over this short soak.
    assert!(
        after.saturating_sub(before) < 96 * 1024 * 1024,
        "short soak grew working set by {} MB",
        (after.saturating_sub(before)) / (1024 * 1024)
    );
}

#[test]
#[ignore = "long soak (minutes); run explicitly on release candidates"]
fn soak_hours_of_pointer_events_and_cache_churn() {
    let mut e = engine();
    let mut now = 0.0f64;
    let mut pm = Pixmap::new(1920, 1080).unwrap();
    let start_rss = memory_status().working_set_bytes;
    let started = Instant::now();
    for i in 0..12_000 {
        draw_stroke(&mut e, i, 120, &mut now);
        if i % 20 == 0 {
            let _ = e.render_active(
                &mut pm,
                Point::new(0.0, 0.0),
                (1920, 1080),
                &RenderOptions {
                    now_ms: now,
                    show_interaction_ui: true,
                    allow_grid: true,
                    ..RenderOptions::default()
                },
            );
        }
        if i % 500 == 0 {
            let _ = e.clear_all();
            e.trim_caches();
        }
    }
    hotkeys_soak(200_000);
    let end_rss = memory_status().working_set_bytes;
    let growth_mb = end_rss.saturating_sub(start_rss) / (1024 * 1024);
    println!(
        "soak finished: {} undo steps, {:?}, RSS growth {} MB",
        e.desktop.history.undo_depth(),
        started.elapsed(),
        growth_mb
    );
    assert!(growth_mb < 256, "soak leaked {growth_mb} MB");
}
