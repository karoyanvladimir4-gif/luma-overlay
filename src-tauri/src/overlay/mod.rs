//! Overlay engine: transparent layered windows, monitors, interaction modes,
//! floating panel, toolbar presentation and region selection.

pub mod backdrop;
pub mod interaction;
pub mod monitor;
pub mod panel;
pub mod runtime;
pub mod toolbar;
pub mod window;

pub use runtime::{
    spawn_overlay, OverlayCommand, OverlayConfig, OverlayEvent, OverlayHandle, OverlayRuntimeState,
};
