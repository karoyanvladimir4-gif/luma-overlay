//! Pointer interaction policy for the five mouse modes.
//!
//! The overlay surfaces are layered windows. Windows performs hit testing on
//! layered windows per-pixel: pixels with alpha 0 are transparent to the
//! mouse, pixels with alpha >= 1 receive input (verified on Windows 11 during
//! development). The policies below encode how each mode uses that behaviour.
//! Window-style side effects are applied by the runtime; the decision table is
//! pure and unit-tested.

use crate::config::settings::MouseInteractionMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModePolicy {
    /// Set WS_EX_TRANSPARENT on overlay surfaces (all clicks pass through).
    pub ex_transparent: bool,
    /// Paint a 1/255 veil and keep every pixel's alpha >= 1 so the whole
    /// surface is hit-testable (and allow dimming/paper backdrops).
    pub fill_veil: bool,
    /// Backdrop dimming / paper is only rendered when the surface captures
    /// the pointer everywhere (Selective keeps empty areas click-through).
    pub allow_backdrop: bool,
    pub allow_grid: bool,
    /// Runtime forwards pointer messages to the drawing engine.
    pub forward_pointer: bool,
    /// Engine temporarily behaves as if the Select tool was chosen.
    pub force_select: bool,
    /// Draw selection handles, marquee, eraser ring and caret.
    pub show_handles: bool,
    /// Toolbar window accepts clicks (it is a separate always-opaque window).
    pub toolbar_interactive: bool,
    pub toolbar_visible: bool,
}

/// What happens to a primary mouse click at a surface pixel with the given
/// alpha while the overlay is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerOutcome {
    /// Captured by the overlay and handled by the drawing engine.
    Engine,
    /// Passed through to the application underneath.
    Underlying,
    /// Captured by the overlay and deliberately swallowed (Locked mode).
    Blocked,
}

pub fn policy_for(mode: MouseInteractionMode, overlay_active: bool) -> ModePolicy {
    if !overlay_active {
        return ModePolicy {
            ex_transparent: true,
            fill_veil: false,
            allow_backdrop: false,
            allow_grid: false,
            forward_pointer: false,
            force_select: false,
            show_handles: false,
            toolbar_interactive: false,
            toolbar_visible: false,
        };
    }
    match mode {
        MouseInteractionMode::Drawing => ModePolicy {
            ex_transparent: false,
            fill_veil: true,
            allow_backdrop: true,
            allow_grid: true,
            forward_pointer: true,
            force_select: false,
            show_handles: true,
            toolbar_interactive: true,
            toolbar_visible: true,
        },
        MouseInteractionMode::Selective => ModePolicy {
            ex_transparent: false,
            fill_veil: false,
            allow_backdrop: false,
            allow_grid: false,
            forward_pointer: true,
            force_select: true,
            show_handles: true,
            toolbar_interactive: true,
            toolbar_visible: true,
        },
        MouseInteractionMode::Interactive => ModePolicy {
            ex_transparent: false,
            fill_veil: true,
            allow_backdrop: true,
            allow_grid: true,
            forward_pointer: true,
            force_select: true,
            show_handles: true,
            toolbar_interactive: true,
            toolbar_visible: true,
        },
        MouseInteractionMode::Locked => ModePolicy {
            ex_transparent: false,
            fill_veil: true,
            allow_backdrop: true,
            allow_grid: true,
            forward_pointer: false,
            force_select: true,
            show_handles: false,
            toolbar_interactive: true,
            toolbar_visible: true,
        },
        MouseInteractionMode::ClickThrough => ModePolicy {
            ex_transparent: true,
            fill_veil: false,
            allow_backdrop: true,
            allow_grid: false,
            forward_pointer: false,
            force_select: true,
            show_handles: false,
            toolbar_interactive: true,
            toolbar_visible: true,
        },
    }
}

/// Decision table for normal (active) overlay sessions. `pixel_alpha` is the
/// rendered alpha of the overlay surface under the cursor (0 = fully
/// transparent pixel). In capturing modes the runtime guarantees alpha >= 1
/// everywhere, so clicks never leak through accidentally.
pub fn pointer_outcome(mode: MouseInteractionMode, pixel_alpha: u8) -> PointerOutcome {
    match mode {
        MouseInteractionMode::Drawing | MouseInteractionMode::Interactive => PointerOutcome::Engine,
        MouseInteractionMode::Locked => PointerOutcome::Blocked,
        MouseInteractionMode::ClickThrough => PointerOutcome::Underlying,
        MouseInteractionMode::Selective => {
            if pixel_alpha > 0 {
                PointerOutcome::Engine
            } else {
                PointerOutcome::Underlying
            }
        }
    }
}

/// Static panel shown while the overlay is inactive (pinned): always passes
/// clicks through to the desktop.
pub fn pinned_panel_click_through() -> bool {
    true
}

/// What pressing the built-in Escape key should do in the current overlay state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeOutcome {
    /// Overlay is not active: ignore the key entirely.
    Ignore,
    /// A region-selection session is in progress: cancel it.
    CancelRegion,
    /// Any other active mode: dismiss (hide) the overlay.
    Deactivate,
}

/// Decide the effect of Escape from the current overlay state. Pure.
///
/// Escape is the unconditional exit from drawing: it cancels region selection
/// when one is in progress and otherwise dismisses the overlay immediately,
/// whatever the mouse mode or tool is. It never needs a second press.
pub fn escape_outcome(
    active: bool,
    region_selecting: bool,
    _mode: MouseInteractionMode,
) -> EscapeOutcome {
    // The region selector is a modal context even when the overlay itself is inactive,
    // and Escape must always cancel the topmost active context first.
    if region_selecting {
        return EscapeOutcome::CancelRegion;
    }
    if !active {
        return EscapeOutcome::Ignore;
    }
    EscapeOutcome::Deactivate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_mode_captures_everywhere_and_never_leaks_clicks() {
        let p = policy_for(MouseInteractionMode::Drawing, true);
        assert!(!p.ex_transparent);
        assert!(p.fill_veil && p.forward_pointer && !p.force_select);
        for alpha in [0u8, 1, 128, 255] {
            assert_eq!(
                pointer_outcome(MouseInteractionMode::Drawing, alpha),
                PointerOutcome::Engine
            );
        }
    }

    #[test]
    fn click_through_mode_lets_everything_pass() {
        let p = policy_for(MouseInteractionMode::ClickThrough, true);
        assert!(p.ex_transparent);
        assert!(!p.forward_pointer);
        for alpha in [0u8, 1, 128, 255] {
            assert_eq!(
                pointer_outcome(MouseInteractionMode::ClickThrough, alpha),
                PointerOutcome::Underlying
            );
        }
        // The toolbar stays interactive so the user can leave click-through mode.
        assert!(p.toolbar_interactive && p.toolbar_visible);
    }

    #[test]
    fn locked_mode_blocks_underlying_apps_without_touching_engine() {
        let p = policy_for(MouseInteractionMode::Locked, true);
        assert!(!p.ex_transparent && p.fill_veil);
        assert!(!p.forward_pointer);
        assert!(!p.show_handles);
        for alpha in [0u8, 128, 255] {
            assert_eq!(
                pointer_outcome(MouseInteractionMode::Locked, alpha),
                PointerOutcome::Blocked
            );
        }
        assert!(p.toolbar_interactive, "toolbar must stay usable to unlock");
    }

    #[test]
    fn selective_mode_passes_empty_pixels_and_captures_annotations() {
        let p = policy_for(MouseInteractionMode::Selective, true);
        assert!(
            !p.ex_transparent,
            "selective relies on layered per-pixel alpha hit testing"
        );
        assert!(!p.fill_veil, "veil would make empty areas hit-testable");
        assert!(!p.allow_backdrop, "dim/paper would cover transparent areas");
        assert!(
            !p.allow_grid,
            "grid lines would capture clicks on empty areas"
        );
        assert!(p.forward_pointer && p.force_select);
        assert_eq!(
            pointer_outcome(MouseInteractionMode::Selective, 0),
            PointerOutcome::Underlying
        );
        assert_eq!(
            pointer_outcome(MouseInteractionMode::Selective, 1),
            PointerOutcome::Engine
        );
        assert_eq!(
            pointer_outcome(MouseInteractionMode::Selective, 255),
            PointerOutcome::Engine
        );
    }

    #[test]
    fn interactive_mode_captures_but_forces_select_tool() {
        let p = policy_for(MouseInteractionMode::Interactive, true);
        assert!(!p.ex_transparent && p.fill_veil && p.forward_pointer);
        assert!(p.force_select);
        assert!(p.show_handles);
    }

    #[test]
    fn inactive_overlay_is_always_click_through_and_hidden() {
        for mode in [
            MouseInteractionMode::Drawing,
            MouseInteractionMode::Selective,
            MouseInteractionMode::ClickThrough,
            MouseInteractionMode::Interactive,
            MouseInteractionMode::Locked,
        ] {
            let p = policy_for(mode, false);
            assert!(p.ex_transparent);
            assert!(!p.forward_pointer && !p.toolbar_visible && !p.toolbar_interactive);
            assert!(!p.show_handles && !p.fill_veil && !p.allow_backdrop);
        }
        assert!(pinned_panel_click_through());
    }

    #[test]
    fn every_mode_cycle_preserves_toolbar_accessibility() {
        let mut m = MouseInteractionMode::Drawing;
        for _ in 0..5 {
            let p = policy_for(m, true);
            assert!(
                p.toolbar_visible && p.toolbar_interactive,
                "{m:?} toolbar must stay usable"
            );
            m = m.next();
        }
        assert_eq!(m, MouseInteractionMode::Drawing);
    }

    #[test]
    fn escape_leaves_locked_mode_and_dismisses_other_active_modes() {
        use MouseInteractionMode::*;
        // Inactive overlay without region selection: Escape is never our business.
        assert_eq!(escape_outcome(false, false, Drawing), EscapeOutcome::Ignore);
        assert_eq!(escape_outcome(false, false, Locked), EscapeOutcome::Ignore);
        // Region selection is the topmost modal context and cancels even when the overlay is inactive.
        assert_eq!(
            escape_outcome(false, true, Drawing),
            EscapeOutcome::CancelRegion
        );
        assert_eq!(
            escape_outcome(false, true, Locked),
            EscapeOutcome::CancelRegion
        );
        // Every active mode is dismissed by Escape, including Locked.
        for m in [Drawing, Selective, ClickThrough, Interactive, Locked] {
            assert_eq!(
                escape_outcome(true, false, m),
                EscapeOutcome::Deactivate,
                "mode {m:?}"
            );
        }
        // Region selection is cancelled first.
        assert_eq!(
            escape_outcome(true, true, Drawing),
            EscapeOutcome::CancelRegion
        );
        assert_eq!(
            escape_outcome(true, true, Locked),
            EscapeOutcome::CancelRegion
        );
    }
}
