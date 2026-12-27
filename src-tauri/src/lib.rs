//! Luma Overlay library root. See `docs/ARCHITECTURE.md` for the module map.

pub mod app;
pub mod concurrency;
pub mod config;
pub mod diagnostics;
pub mod drawing;
pub mod export;
pub mod hotkeys;
pub mod i18n;
pub mod input;
pub mod memory;
pub mod overlay;
pub mod perf;
pub mod platform;
pub mod session;
pub mod tablet;

pub fn run() {
    app::lifecycle::run();
}
