//! Pure hotkey state machine. Driven by the Win32 hook thread, but fully
//! testable without Windows: tests simulate key events and the polling
//! reconciliation used to recover from lost key-up events.

use super::actions::HotkeyAction;
use super::chord::{modifier_for_vk, Chord, Key, ModifierKind, ModifierState};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindingSpec {
    pub action: HotkeyAction,
    pub chord: Chord,
    /// Whether matching presses of the main key are hidden from other apps.
    pub suppress: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeySignal {
    pub action: HotkeyAction,
    /// `true` on the initial key-down edge, `false` when the chord is released.
    pub pressed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct HotkeyState {
    mods: ModifierState,
    down_keys: HashSet<u32>,
    active: BTreeMap<HotkeyAction, Chord>,
    suppressed_keys: HashSet<u32>,
}

impl HotkeyState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn modifiers(&self) -> ModifierState {
        self.mods
    }

    pub fn is_down(&self, vk: u32) -> bool {
        self.down_keys.contains(&vk)
    }

    pub fn is_action_active(&self, action: HotkeyAction) -> bool {
        self.active.contains_key(&action)
    }

    /// True while any shortcut action is latched (hold key down or toggle
    /// awaiting release); the adaptive watchdog switches to its fast cadence.
    pub fn has_active(&self) -> bool {
        !self.active.is_empty()
    }

    /// Drop all latched actions, emitting releases. Used when bindings or
    /// hotkey enablement change so a held key cannot stay stuck.
    pub fn reset_active(&mut self, emit: &mut impl FnMut(HotkeySignal)) {
        let actions: Vec<HotkeyAction> = self.active.keys().cloned().collect();
        for action in actions {
            let Some(chord) = self.active.remove(&action) else {
                continue;
            };
            emit(HotkeySignal {
                action,
                pressed: false,
            });
            self.suppressed_keys.remove(&chord.key.vk());
        }
    }

    /// Release latched actions that do not satisfy `keep`, emitting release
    /// signals. Used when text input starts so tool shortcuts stop firing.
    pub fn release_active_except(
        &mut self,
        keep: impl Fn(HotkeyAction) -> bool,
        emit: &mut impl FnMut(HotkeySignal),
    ) {
        let actions: Vec<HotkeyAction> =
            self.active.keys().copied().filter(|a| !keep(*a)).collect();
        for action in actions {
            let Some(chord) = self.active.remove(&action) else {
                continue;
            };
            if !self.down_keys.contains(&chord.key.vk()) {
                self.suppressed_keys.remove(&chord.key.vk());
            }
            emit(HotkeySignal {
                action,
                pressed: false,
            });
        }
    }

    /// Release latched state without emitting (e.g. when the listener stops).
    pub fn clear(&mut self) {
        self.mods = ModifierState::default();
        self.down_keys.clear();
        self.active.clear();
        self.suppressed_keys.clear();
    }

    fn set_modifier(&mut self, kind: ModifierKind, down: bool) {
        self.mods.set(kind, down);
    }

    /// Process a raw key event. Returns `true` when the event must be
    /// swallowed (not delivered to the foreground application).
    pub fn on_key(
        &mut self,
        vk: u32,
        down: bool,
        specs: &[BindingSpec],
        caps_passthrough: bool,
        emit: &mut impl FnMut(HotkeySignal),
    ) -> bool {
        if let Some(kind) = modifier_for_vk(vk) {
            if down {
                let first = self.down_keys.insert(vk);
                if first {
                    self.set_modifier(kind, true);
                }
            } else {
                self.down_keys.remove(&vk);
                // Only clear the flag when no other key of the same kind is held.
                let still_held = self
                    .down_keys
                    .iter()
                    .any(|k| modifier_for_vk(*k) == Some(kind));
                if !still_held {
                    self.set_modifier(kind, false);
                    self.release_holds_missing_modifier(kind, emit);
                }
            }
            return false;
        }

        if down {
            let first = self.down_keys.insert(vk);
            if !first {
                // Auto-repeat: never emit a second press, but keep swallowing
                // repeats of keys that belong to an active shortcut.
                return self.suppressed_keys.contains(&vk)
                    || self.active.values().any(|c| c.key.vk() == vk);
            }
            // Deterministic single action: when several actions share one
            // chord only the first matching binding in spec order runs.
            let Some(spec) = specs
                .iter()
                .find(|s| s.chord.key.vk() == vk && self.mods.matches(&s.chord))
                .copied()
            else {
                return false;
            };
            let is_caps = spec.chord.key == Key::CapsLock;
            let swallow = spec.suppress && !(is_caps && caps_passthrough);
            if swallow {
                self.suppressed_keys.insert(vk);
            }
            if let std::collections::btree_map::Entry::Vacant(entry) =
                self.active.entry(spec.action)
            {
                entry.insert(spec.chord);
                emit(HotkeySignal {
                    action: spec.action,
                    pressed: true,
                });
            }
            swallow
        } else {
            self.down_keys.remove(&vk);
            let was_suppressed = self.suppressed_keys.remove(&vk);
            let released_actions: Vec<HotkeyAction> = self
                .active
                .iter()
                .filter(|(_, c)| c.key.vk() == vk)
                .map(|(a, _)| *a)
                .collect();
            for action in released_actions {
                self.active.remove(&action);
                emit(HotkeySignal {
                    action,
                    pressed: false,
                });
            }
            was_suppressed
        }
    }

    /// If a required modifier was released, an active hold shortcut is no
    /// longer held even if its main key is still down.
    fn release_holds_missing_modifier(
        &mut self,
        _released: ModifierKind,
        emit: &mut impl FnMut(HotkeySignal),
    ) {
        let stale: Vec<HotkeyAction> = self
            .active
            .iter()
            .filter(|(action, chord)| {
                // Only push-to-hold actions are released early when a modifier
                // is let go; latched toggle/tool actions wait for their main key.
                if !super::actions::meta(**action).holdable {
                    return false;
                }
                let ctrl_ok = !chord.ctrl || self.mods.ctrl;
                let shift_ok = !chord.shift || self.mods.shift;
                let alt_ok = !chord.alt || self.mods.alt;
                let win_ok = !chord.win || self.mods.win;
                !(ctrl_ok && shift_ok && alt_ok && win_ok)
            })
            .map(|(a, _)| *a)
            .collect();
        for action in stale {
            let Some(chord) = self.active.remove(&action) else {
                continue;
            };
            let still_down = self.down_keys.contains(&chord.key.vk());
            if !still_down {
                self.suppressed_keys.remove(&chord.key.vk());
            }
            emit(HotkeySignal {
                action,
                pressed: false,
            });
        }
    }

    /// Reconcile state with the physical keyboard (polling fallback).
    ///
    /// `is_down(vk)` must report whether a virtual key is currently held, e.g.
    /// via `GetAsyncKeyState(vk) & 0x8000 != 0`. This recovers from:
    /// - lost key-up events (hold mode would otherwise stay active forever),
    /// - a hook that Windows silently removed,
    /// - modifier releases that happened while the hook was not delivering.
    pub fn reconcile(
        &mut self,
        vk_down: &dyn Fn(u32) -> bool,
        specs: &[BindingSpec],
        caps_passthrough: bool,
        emit: &mut impl FnMut(HotkeySignal),
    ) {
        // 1. Release anything tracked as down that is physically up.
        let tracked: Vec<u32> = self.down_keys.iter().copied().collect();
        for vk in tracked {
            if !vk_down(vk) {
                self.on_key(vk, false, specs, caps_passthrough, emit);
            }
        }

        // 2. Sync modifier flags with physical reality.
        let polled = ModifierState {
            ctrl: vk_down(0x11) || vk_down(0xA2) || vk_down(0xA3),
            shift: vk_down(0x10) || vk_down(0xA0) || vk_down(0xA1),
            alt: vk_down(0x12) || vk_down(0xA4) || vk_down(0xA5),
            win: vk_down(0x5B) || vk_down(0x5C),
        };
        self.mods = polled;
        // A hold shortcut whose modifier vanished must release.
        self.release_holds_missing_modifier(ModifierKind::Ctrl, emit);

        // 3. Detect chords pressed without a hook event.
        let mut candidates: Vec<u32> = specs
            .iter()
            .filter(|s| {
                let vk = s.chord.key.vk();
                !self.down_keys.contains(&vk) && vk_down(vk) && self.mods.matches(&s.chord)
            })
            .map(|s| s.chord.key.vk())
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        for vk in candidates {
            self.on_key(vk, true, specs, caps_passthrough, emit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(action: HotkeyAction, chord: &str) -> BindingSpec {
        BindingSpec {
            action,
            chord: chord.parse().unwrap(),
            suppress: true,
        }
    }

    fn key(
        st: &mut HotkeyState,
        vk: u32,
        down: bool,
        specs: &[BindingSpec],
        caps_passthrough: bool,
        events: &mut Vec<HotkeySignal>,
    ) -> bool {
        st.on_key(vk, down, specs, caps_passthrough, &mut |s| events.push(s))
    }

    fn reconcile(
        st: &mut HotkeyState,
        down: &dyn Fn(u32) -> bool,
        specs: &[BindingSpec],
        caps_passthrough: bool,
        events: &mut Vec<HotkeySignal>,
    ) {
        st.reconcile(down, specs, caps_passthrough, &mut |s| events.push(s));
    }

    const F1: u32 = 0x70;
    const VK_CONTROL: u32 = 0x11;
    const VK_LCONTROL: u32 = 0xA2;
    const VK_SPACE: u32 = 0x20;
    const VK_A: u32 = 0x41;
    const VK_P: u32 = 0x50;
    const VK_CAPITAL: u32 = 0x14;

    #[test]
    fn hold_press_and_release_edges_only_once() {
        let specs = vec![spec(HotkeyAction::HoldActivate, "F1")];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        assert!(key(&mut st, F1, true, &specs, false, &mut events)); // suppressed
        assert!(key(&mut st, F1, true, &specs, false, &mut events)); // repeat: suppressed, no event
        assert!(key(&mut st, F1, true, &specs, false, &mut events));
        assert_eq!(
            events,
            vec![HotkeySignal {
                action: HotkeyAction::HoldActivate,
                pressed: true
            }]
        );
        assert!(key(&mut st, F1, false, &specs, false, &mut events)); // release suppressed
        assert!(!key(&mut st, F1, false, &specs, false, &mut events)); // duplicate up not suppressed
        assert_eq!(
            events,
            vec![
                HotkeySignal {
                    action: HotkeyAction::HoldActivate,
                    pressed: true
                },
                HotkeySignal {
                    action: HotkeyAction::HoldActivate,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn toggle_fires_once_per_press_cycle_and_ignores_key_repeat() {
        let specs = vec![spec(HotkeyAction::ToggleActivate, "F1")];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        key(&mut st, F1, true, &specs, false, &mut events);
        key(&mut st, F1, true, &specs, false, &mut events);
        key(&mut st, F1, true, &specs, false, &mut events);
        let presses = |ev: &Vec<HotkeySignal>| ev.iter().filter(|e| e.pressed).count();
        assert_eq!(presses(&events), 1);
        key(&mut st, F1, false, &specs, false, &mut events);
        assert_eq!(presses(&events), 1, "key release must not toggle");
        key(&mut st, F1, true, &specs, false, &mut events);
        assert_eq!(presses(&events), 2, "second press toggles again");
    }

    #[test]
    fn duplicate_bindings_run_only_the_first_matching_action() {
        let specs = vec![
            spec(HotkeyAction::Undo, "Ctrl+Z"),
            spec(HotkeyAction::Redo, "Ctrl+Z"),
            spec(HotkeyAction::SaveSession, "Ctrl+Z"),
        ];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        key(&mut st, VK_LCONTROL, true, &specs, false, &mut events);
        assert!(key(&mut st, 0x5A, true, &specs, false, &mut events));
        assert_eq!(
            events,
            vec![HotkeySignal {
                action: HotkeyAction::Undo,
                pressed: true
            }],
            "only the first binding for a shared chord may fire"
        );
        // Release emits only the action that actually ran.
        key(&mut st, 0x5A, false, &specs, false, &mut events);
        key(&mut st, VK_LCONTROL, false, &specs, false, &mut events);
        let released: Vec<HotkeyAction> = events
            .iter()
            .filter(|e| !e.pressed)
            .map(|e| e.action)
            .collect();
        assert_eq!(released, vec![HotkeyAction::Undo]);
        // Reconcile path behaves identically.
        let mut events2 = Vec::new();
        let mut st2 = HotkeyState::new();
        st2.reconcile(
            &|vk| vk == VK_LCONTROL || vk == 0x5A,
            &specs,
            false,
            &mut |s| events2.push(s),
        );
        let presses: Vec<HotkeyAction> = events2
            .iter()
            .filter(|e| e.pressed)
            .map(|e| e.action)
            .collect();
        assert_eq!(presses, vec![HotkeyAction::Undo]);
    }

    #[test]
    fn modifiers_must_match_exactly() {
        let specs = vec![spec(HotkeyAction::HoldActivate, "Ctrl+Space")];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        key(&mut st, VK_LCONTROL, true, &specs, false, &mut events);
        assert!(events.is_empty());
        // Extra Shift must prevent Ctrl+Space from firing.
        key(&mut st, 0xA0, true, &specs, false, &mut events);
        assert!(
            !key(&mut st, VK_SPACE, true, &specs, false, &mut events),
            "unmatched chord is not swallowed"
        );
        assert!(events.is_empty());
        key(&mut st, VK_SPACE, false, &specs, false, &mut events);
        key(&mut st, 0xA0, false, &specs, false, &mut events);
        key(&mut st, VK_SPACE, true, &specs, false, &mut events);
        assert!(key(&mut st, VK_SPACE, false, &specs, false, &mut events));
        assert_eq!(
            events,
            vec![
                HotkeySignal {
                    action: HotkeyAction::HoldActivate,
                    pressed: true
                },
                HotkeySignal {
                    action: HotkeyAction::HoldActivate,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn releasing_modifier_before_main_key_releases_hold() {
        let specs = vec![spec(HotkeyAction::HoldActivate, "Ctrl+Space")];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        key(&mut st, VK_LCONTROL, true, &specs, false, &mut events);
        key(&mut st, VK_SPACE, true, &specs, false, &mut events);
        key(&mut st, VK_LCONTROL, false, &specs, false, &mut events);
        assert_eq!(
            events.last(),
            Some(&HotkeySignal {
                action: HotkeyAction::HoldActivate,
                pressed: false
            })
        );
        let n = events.len();
        key(&mut st, VK_SPACE, false, &specs, false, &mut events);
        assert_eq!(
            events.len(),
            n,
            "releasing main key after hold ended emits nothing"
        );
    }

    #[test]
    fn caps_lock_intercept_vs_passthrough() {
        let specs = vec![spec(HotkeyAction::ToggleActivate, "CapsLock")];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        // Intercept: down and up are both swallowed, OS Caps Lock never toggles.
        assert!(key(&mut st, VK_CAPITAL, true, &specs, false, &mut events));
        assert!(key(&mut st, VK_CAPITAL, false, &specs, false, &mut events));
        assert_eq!(events.iter().filter(|e| e.pressed).count(), 1);
        // Passthrough: key reaches Windows, shortcut still triggers.
        assert!(!key(&mut st, VK_CAPITAL, true, &specs, true, &mut events));
        assert!(!key(&mut st, VK_CAPITAL, false, &specs, true, &mut events));
        assert_eq!(events.iter().filter(|e| e.pressed).count(), 2);
    }

    #[test]
    fn unmatched_keys_are_never_suppressed() {
        let specs = vec![
            spec(HotkeyAction::ToolPen, "P"),
            spec(HotkeyAction::HoldActivate, "Ctrl+Space"),
        ];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        assert!(!key(&mut st, VK_A, true, &specs, false, &mut events));
        assert!(!key(&mut st, VK_A, false, &specs, false, &mut events));
        assert!(key(&mut st, VK_P, true, &specs, false, &mut events));
        assert_eq!(
            events,
            vec![HotkeySignal {
                action: HotkeyAction::ToolPen,
                pressed: true
            }]
        );
        key(&mut st, VK_P, false, &specs, false, &mut events);
        // Ctrl+P does not match the plain "P" binding and is not swallowed.
        key(&mut st, VK_LCONTROL, true, &specs, false, &mut events);
        events.clear();
        assert!(!key(&mut st, VK_P, true, &specs, false, &mut events));
        assert!(events.is_empty());
    }

    #[test]
    fn reconcile_releases_lost_key_up() {
        let specs = vec![spec(HotkeyAction::HoldActivate, "F1")];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        key(&mut st, F1, true, &specs, false, &mut events);
        assert!(st.is_action_active(HotkeyAction::HoldActivate));
        // Key-up event was lost (window switch, hook timeout, UAC prompt...).
        reconcile(&mut st, &|vk| vk != F1, &specs, false, &mut events);
        assert!(!st.is_action_active(HotkeyAction::HoldActivate));
        assert_eq!(
            events.last(),
            Some(&HotkeySignal {
                action: HotkeyAction::HoldActivate,
                pressed: false
            })
        );
        let n = events.len();
        reconcile(&mut st, &|_| false, &specs, false, &mut events);
        assert_eq!(events.len(), n, "second reconcile is a no-op");
    }

    #[test]
    fn reconcile_detects_press_when_hook_missed_it() {
        let specs = vec![spec(HotkeyAction::ToggleActivate, "Ctrl+F2")];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        let down = |vk: u32| vk == VK_CONTROL || vk == 0x71;
        reconcile(&mut st, &down, &specs, false, &mut events);
        assert_eq!(
            events,
            vec![HotkeySignal {
                action: HotkeyAction::ToggleActivate,
                pressed: true
            }]
        );
        reconcile(&mut st, &down, &specs, false, &mut events);
        assert_eq!(events.len(), 1, "held key must not re-trigger");
        reconcile(&mut st, &|_| false, &specs, false, &mut events);
        assert_eq!(events.len(), 2);
        reconcile(&mut st, &down, &specs, false, &mut events);
        assert_eq!(events.len(), 3, "re-press after release toggles again");
    }

    #[test]
    fn reset_active_releases_stuck_hold() {
        let specs = vec![spec(HotkeyAction::HoldActivate, "F1")];
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        key(&mut st, F1, true, &specs, false, &mut events);
        st.reset_active(&mut |s| events.push(s));
        assert!(!st.is_action_active(HotkeyAction::HoldActivate));
        assert_eq!(
            events.last(),
            Some(&HotkeySignal {
                action: HotkeyAction::HoldActivate,
                pressed: false
            })
        );
    }

    #[test]
    fn reset_active_is_noop_when_nothing_held() {
        let mut st = HotkeyState::new();
        let mut events = Vec::new();
        st.reset_active(&mut |s| events.push(s));
        assert!(events.is_empty());
    }
}

#[cfg(test)]
mod chaos_tests {
    use super::*;
    use std::collections::HashSet;

    const VK_CONTROL: u32 = 0x11;
    const VK_F1: u32 = 0x70;
    const VK_F2: u32 = 0x71;
    const VK_SPACE: u32 = 0x20;
    const VK_P: u32 = 0x50;

    fn spec(action: HotkeyAction, chord: &str) -> BindingSpec {
        BindingSpec {
            action,
            chord: chord.parse().unwrap(),
            suppress: true,
        }
    }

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
        fn pick(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn chance(&mut self, percent: usize) -> bool {
            self.pick(100) < percent
        }
    }

    /// Chaos test: random real events, dropped events, duplicated events and
    /// reconciliations. After a final reconciliation the state must match the
    /// physical keyboard, hold nothing that is physically up, and a second
    /// reconciliation must be a no-op (invariants 4, 5, 6, 8).
    #[test]
    fn random_event_chaos_converges_to_physical_keyboard() {
        let specs = [
            spec(HotkeyAction::ToggleActivate, "F1"),
            spec(HotkeyAction::ToggleActivate, "Ctrl+F2"),
            spec(HotkeyAction::HoldActivate, "Ctrl+Space"),
            spec(HotkeyAction::ToolPen, "P"),
        ];
        let keys = [VK_F1, VK_CONTROL, VK_F2, VK_SPACE, VK_P];
        for scenario in 0..200u64 {
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (scenario + 1));
            let mut st = HotkeyState::new();
            let mut physical: HashSet<u32> = HashSet::new();
            let mut events: Vec<HotkeySignal> = Vec::new();
            for _ in 0..400 {
                let vk = keys[rng.pick(keys.len())];
                match rng.pick(7) {
                    0..=2 => {
                        // A real key event; auto-repeat keeps it down.
                        let down = if physical.contains(&vk) {
                            rng.chance(50)
                        } else {
                            rng.chance(60)
                        };
                        if down {
                            physical.insert(vk);
                        } else {
                            physical.remove(&vk);
                        }
                        st.on_key(vk, down, &specs, false, &mut |s| events.push(s));
                    }
                    3 => {
                        // The event was lost: only the physical keyboard changed.
                        if physical.contains(&vk) {
                            physical.remove(&vk);
                        } else {
                            physical.insert(vk);
                        }
                    }
                    4 => {
                        // Duplicate delivery of the current physical state.
                        let down = physical.contains(&vk);
                        st.on_key(vk, down, &specs, false, &mut |s| events.push(s));
                    }
                    5 => {
                        // Reordered event: deliver the opposite edge late.
                        let down = !physical.contains(&vk);
                        st.on_key(vk, down, &specs, false, &mut |s| events.push(s));
                    }
                    _ => {
                        st.reconcile(&|v| physical.contains(&v), &specs, false, &mut |s| {
                            events.push(s)
                        });
                    }
                }
            }
            for _ in 0..3 {
                st.reconcile(&|v| physical.contains(&v), &specs, false, &mut |s| {
                    events.push(s)
                });
            }
            let mods = st.modifiers();
            assert_eq!(
                mods.ctrl,
                physical.contains(&VK_CONTROL),
                "scenario {scenario}: Ctrl desync"
            );
            assert_eq!(
                mods.shift,
                physical.contains(&0xA0),
                "scenario {scenario}: Shift desync"
            );
            assert_eq!(
                mods.alt,
                physical.contains(&0x12),
                "scenario {scenario}: Alt desync"
            );
            // Every latched action must correspond to a physically held main key.
            for (action, chord) in &st.active {
                assert!(
                    physical.contains(&chord.key.vk()),
                    "scenario {scenario}: {action:?} latched while {} is physically up",
                    chord.key
                );
            }
            let before = events.len();
            st.reconcile(&|v| physical.contains(&v), &specs, false, &mut |s| {
                events.push(s)
            });
            assert_eq!(
                events.len(),
                before,
                "scenario {scenario}: a converged state must reconcile to a no-op"
            );
        }
    }
}

#[cfg(test)]
mod lost_key_tests {
    use super::*;

    fn spec(action: HotkeyAction, chord: &str) -> BindingSpec {
        BindingSpec {
            action,
            chord: chord.parse().unwrap(),
            suppress: true,
        }
    }

    /// Invariant 6: after a generation change (reset_active) a lost key-up must
    /// not swallow the next press. The watchdog reconciles with the physical
    /// keyboard, and the following press produces exactly one action again.
    #[test]
    fn generation_change_does_not_swallow_next_press_after_lost_key_up() {
        const F1: u32 = 0x70;
        let specs = vec![spec(HotkeyAction::ToggleActivate, "F1")];
        let mut st = HotkeyState::new();
        let mut events: Vec<HotkeySignal> = Vec::new();
        st.on_key(F1, true, &specs, false, &mut |s| events.push(s));
        assert!(st.is_action_active(HotkeyAction::ToggleActivate));
        // Configuration changed while the key was held.
        st.reset_active(&mut |s| events.push(s));
        // The key-up event was lost; only the watchdog sees the real keyboard.
        st.reconcile(&|_| false, &specs, false, &mut |s| events.push(s));
        events.clear();
        // A fresh press must be recognised as a press, not as auto-repeat.
        st.on_key(F1, true, &specs, false, &mut |s| events.push(s));
        assert_eq!(
            events.iter().filter(|e| e.pressed).count(),
            1,
            "next press after a lost key-up must not be swallowed"
        );
        st.on_key(F1, false, &specs, false, &mut |s| events.push(s));
    }
}
