//! Silent self-healing for the global hotkey subsystem.
//!
//! Runs in the background on the hook thread: periodically verifies that the
//! built-in Escape path still produces its signal, and reports whether the
//! low-level hook has been reinstalled or events had to be recovered by the
//! watchdog. Failures trigger a state reset and a hook reinstall instead of a
//! user-visible error.

use super::actions::HotkeyAction;
use super::state::HotkeyState;
use std::time::{Duration, Instant};

/// How often the silent self-test runs.
pub const HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyHealth {
    pub checks: u64,
    pub repairs: u64,
    pub recovered_events: u64,
    last_check: Option<Instant>,
}

impl HotkeyHealth {
    pub fn due(&self, now: Instant) -> bool {
        match self.last_check {
            Some(last) => now.saturating_duration_since(last) >= HEALTH_CHECK_INTERVAL,
            None => true,
        }
    }

    pub fn mark_check(&mut self, now: Instant) {
        self.last_check = Some(now);
        self.checks = self.checks.saturating_add(1);
    }

    pub fn mark_repair(&mut self) {
        self.repairs = self.repairs.saturating_add(1);
    }

    pub fn mark_recovered(&mut self, count: u64) {
        self.recovered_events = self.recovered_events.saturating_add(count);
    }

    pub fn summary(&self) -> String {
        format!(
            "checks={} repairs={} recovered_events={}",
            self.checks, self.repairs, self.recovered_events
        )
    }
}

/// Pure self-test of the built-in Escape path: a plain Escape press fed
/// through a throwaway state machine must emit exactly one `ToggleOff` press
/// and its release. Returns false when the hotkey state machine is broken.
pub fn escape_self_test() -> bool {
    let spec = super::manager::escape_exit_spec();
    let mut st = HotkeyState::new();
    let mut presses = 0u32;
    let mut releases = 0u32;
    let count = |sig: super::state::HotkeySignal, presses: &mut u32, releases: &mut u32| {
        if sig.action == HotkeyAction::ToggleOff {
            if sig.pressed {
                *presses += 1;
            } else {
                *releases += 1;
            }
        }
    };
    st.on_key(0x1B, true, std::slice::from_ref(&spec), false, &mut |sig| {
        count(sig, &mut presses, &mut releases)
    });
    // Auto-repeat while the key stays held must not produce a second action.
    st.on_key(0x1B, true, std::slice::from_ref(&spec), false, &mut |sig| {
        count(sig, &mut presses, &mut releases)
    });
    st.on_key(
        0x1B,
        false,
        std::slice::from_ref(&spec),
        false,
        &mut |sig| count(sig, &mut presses, &mut releases),
    );
    presses == 1 && releases == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_self_test_passes_on_the_real_state_machine() {
        assert!(escape_self_test());
    }

    #[test]
    fn health_checks_are_periodic() {
        let t = Instant::now();
        let mut h = HotkeyHealth::default();
        assert!(h.due(t), "first check runs immediately");
        h.mark_check(t);
        assert!(!h.due(t + Duration::from_secs(9)));
        assert!(h.due(t + HEALTH_CHECK_INTERVAL));
        assert_eq!(h.checks, 1);
    }

    #[test]
    fn counters_saturate_and_summarise() {
        let mut h = HotkeyHealth::default();
        h.mark_repair();
        h.mark_repair();
        h.mark_recovered(5);
        h.mark_recovered(7);
        assert_eq!(h.repairs, 2);
        assert_eq!(h.recovered_events, 12);
        let s = h.summary();
        assert!(s.contains("repairs=2"));
        assert!(s.contains("recovered_events=12"));
    }
}
