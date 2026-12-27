//! Configuration model and local persistence.

pub mod settings;
pub mod storage;

pub use settings::AppSettings;
pub use storage::{LoadOutcome, SettingsStore};
