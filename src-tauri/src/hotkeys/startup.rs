//! Startup check of the global hotkey / Escape path.
//!
//! Runs once when the app boots: it verifies the Escape state machine, probes
//! the OS keyboard hook, and asks for one repair attempt (hook reinstall) when
//! the probe fails. If the hook still does not respond, the app keeps running
//! but reports the problem to the UI instead of silently pretending hotkeys
//! work. Blocking the whole app would lock the user out of the settings that
//! can fix the problem, so the check produces a warning rather than a refusal.

use super::health::escape_self_test;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyStartupStatus {
    /// The hook responds (possibly after one repair).
    Ok { repaired: bool },
    /// The hook thread/hook is not responding even after a repair attempt.
    Broken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyStartupReport {
    pub status: HotkeyStartupStatus,
}

impl HotkeyStartupReport {
    pub fn is_ok(self) -> bool {
        matches!(self.status, HotkeyStartupStatus::Ok { .. })
    }

    pub fn repaired(self) -> bool {
        matches!(self.status, HotkeyStartupStatus::Ok { repaired: true })
    }
}

/// Check the Escape path and the hook.
///
/// - `escape_ok` is the pure state-machine self-test.
/// - `probe` must report whether the OS keyboard hook is alive.
/// - `repair` must reinstall the hook and return whether a fresh probe then
///   succeeded.
pub fn run_startup_check(
    escape_ok: bool,
    mut probe: impl FnMut() -> bool,
    repair: impl FnOnce() -> bool,
) -> HotkeyStartupReport {
    if !escape_ok {
        // A broken state machine cannot be fixed by reinstalling the hook.
        return HotkeyStartupReport {
            status: HotkeyStartupStatus::Broken,
        };
    }
    if probe() {
        return HotkeyStartupReport {
            status: HotkeyStartupStatus::Ok { repaired: false },
        };
    }
    if repair() {
        HotkeyStartupReport {
            status: HotkeyStartupStatus::Ok { repaired: true },
        }
    } else {
        HotkeyStartupReport {
            status: HotkeyStartupStatus::Broken,
        }
    }
}

/// Convenience wrapper using the real Escape self-test.
pub fn check_escape_path(
    probe: impl FnMut() -> bool,
    repair: impl FnOnce() -> bool,
) -> HotkeyStartupReport {
    run_startup_check(escape_self_test(), probe, repair)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn healthy_hook_needs_no_repair() {
        let mut repaired = false;
        let r = run_startup_check(
            true,
            || true,
            || {
                repaired = true;
                true
            },
        );
        assert_eq!(r.status, HotkeyStartupStatus::Ok { repaired: false });
        assert!(!repaired, "repair must not run when the probe succeeds");
    }

    #[test]
    fn dead_hook_is_repaired_once() {
        let r = run_startup_check(true, || false, || true);
        assert_eq!(r.status, HotkeyStartupStatus::Ok { repaired: true });
        assert!(r.is_ok() && r.repaired());
    }

    #[test]
    fn failed_repair_is_reported_as_broken() {
        let r = run_startup_check(true, || false, || false);
        assert_eq!(r.status, HotkeyStartupStatus::Broken);
        assert!(!r.is_ok());
    }

    #[test]
    fn broken_state_machine_skips_the_probe() {
        let mut probed = false;
        let r = run_startup_check(
            false,
            || {
                probed = true;
                true
            },
            || true,
        );
        assert_eq!(r.status, HotkeyStartupStatus::Broken);
        assert!(!probed);
    }
}
