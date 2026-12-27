//! Shared core for the three standalone Luma Overlay setup programs:
//! `INSTALL.exe`, `UPDATE.exe` and `UNINSTALL.exe`.
//!
//! All operations are real filesystem/registry/shortcut/process operations;
//! GUI and silent modes call the same implementation.

pub mod cli;
pub mod common;
pub mod crypto;
pub mod hash;
pub mod http;
pub mod install;
pub mod logger;
pub mod package;
pub mod paths;
pub mod processes;
pub mod registry;
pub mod shortcuts;
pub mod syscheck;
pub mod uninstall;
pub mod update;
pub mod winverify;

#[cfg(windows)]
pub mod gui;
