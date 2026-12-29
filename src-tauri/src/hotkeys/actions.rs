//! Catalog of every action that can be bound to a global hotkey, plus pure
//! validation rules (reserved combinations, unsafe single keys, conflicts).

use super::chord::{Chord, Key};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAction {
    HoldActivate,
    ToggleActivate,
    ToggleOff,
    ToggleClickThrough,
    CycleMouseMode,
    Undo,
    Redo,
    SelectAll,
    CopySelection,
    PasteClipboard,
    DuplicateSelection,
    DeleteSelection,
    ClearAll,
    ExportQuick,
    CopyCanvasImage,
    SizeUp,
    SizeDown,
    OpacityUp,
    OpacityDown,
    TogglePanel,
    BeginRegionSelect,
    SaveSession,
    TogglePenPressure,
    ToggleAutoShape,
    ColorNext,
    ColorPrev,
    ToggleToolbar,
    ToggleGrid,
    ResetView,
    ZoomIn,
    ZoomOut,
    ToolSelect,
    ToolPen,
    ToolPencil,
    ToolBrush,
    ToolHighlighter,
    ToolMarker,
    ToolEraser,
    ToolLine,
    ToolArrow,
    ToolRectangle,
    ToolEllipse,
    ToolText,
    ToolStickyNote,
    ToolNumberedMarker,
    ToolLaser,
    ToolSpotlight,
    ToolRuler,
    ToolColorPicker,
    ToolScreenshot,
    #[serde(rename = "preset_1")]
    Preset1,
    #[serde(rename = "preset_2")]
    Preset2,
    #[serde(rename = "preset_3")]
    Preset3,
    #[serde(rename = "preset_4")]
    Preset4,
    #[serde(rename = "preset_5")]
    Preset5,
    #[serde(rename = "preset_6")]
    Preset6,
    #[serde(rename = "preset_7")]
    Preset7,
    #[serde(rename = "preset_8")]
    Preset8,
    #[serde(rename = "preset_9")]
    Preset9,
}

/// When an action is allowed to fire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionScope {
    /// Processed even while the overlay is inactive (activation controls).
    Global,
    /// Only processed while the overlay is active.
    ActiveOnly,
}

#[derive(Clone, Copy, Debug)]
pub struct ActionMeta {
    pub action: HotkeyAction,
    pub id: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub scope: ActionScope,
    pub default_binding: Option<&'static str>,
    /// Hold actions emit a release event and are treated as push-to-hold.
    pub holdable: bool,
}

pub const CATALOG: &[ActionMeta] = &[
    ActionMeta { action: HotkeyAction::HoldActivate, id: "hold_activate", group: "Activation", label: "Hold to draw", description: "Hold this shortcut to show the overlay and draw. Release to dismiss it.", scope: ActionScope::Global, default_binding: Some("F1"), holdable: true },
    ActionMeta { action: HotkeyAction::ToggleActivate, id: "toggle_activate", group: "Activation", label: "Toggle drawing", description: "Press once to turn drawing on, press again to turn it off.", scope: ActionScope::Global, default_binding: Some("F1"), holdable: false },
    ActionMeta { action: HotkeyAction::ToggleOff, id: "toggle_off", group: "Activation", label: "Turn off overlay", description: "Optional extra shortcut that dismisses the overlay (in Locked mode it first unlocks back to the previous mode).", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToggleClickThrough, id: "toggle_click_through", group: "Mouse", label: "Toggle click-through", description: "Instantly let clicks pass through the overlay without hiding your drawings.", scope: ActionScope::ActiveOnly, default_binding: Some("F3"), holdable: false },
    ActionMeta { action: HotkeyAction::CycleMouseMode, id: "cycle_mouse_mode", group: "Mouse", label: "Cycle mouse mode", description: "Switch between Draw, Selective, Click-through, Interactive and Locked.", scope: ActionScope::ActiveOnly, default_binding: Some("F4"), holdable: false },
    ActionMeta { action: HotkeyAction::Undo, id: "undo", group: "Edit", label: "Undo", description: "Undo the last change on the active canvas.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+Z"), holdable: false },
    ActionMeta { action: HotkeyAction::Redo, id: "redo", group: "Edit", label: "Redo", description: "Redo the last undone change.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+Y"), holdable: false },
    ActionMeta { action: HotkeyAction::SelectAll, id: "select_all", group: "Edit", label: "Select all", description: "Select every object on the active canvas.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+A"), holdable: false },
    ActionMeta { action: HotkeyAction::CopySelection, id: "copy_selection", group: "Edit", label: "Copy selection", description: "Copy selected objects to the internal clipboard.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+C"), holdable: false },
    ActionMeta { action: HotkeyAction::PasteClipboard, id: "paste_clipboard", group: "Edit", label: "Paste", description: "Paste copied objects onto the active canvas.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+V"), holdable: false },
    ActionMeta { action: HotkeyAction::DuplicateSelection, id: "duplicate_selection", group: "Edit", label: "Duplicate selection", description: "Duplicate the selected objects with a small offset.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+D"), holdable: false },
    ActionMeta { action: HotkeyAction::DeleteSelection, id: "delete_selection", group: "Edit", label: "Delete selection", description: "Remove selected objects. Clears the selection when nothing is selected.", scope: ActionScope::ActiveOnly, default_binding: Some("Delete"), holdable: false },
    ActionMeta { action: HotkeyAction::ClearAll, id: "clear_all", group: "Edit", label: "Clear canvas", description: "Remove every object from the active canvas. Undo can restore it.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ExportQuick, id: "export_quick", group: "Edit", label: "Quick export", description: "Save the active canvas as PNG using your export settings.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+E"), holdable: false },
    ActionMeta { action: HotkeyAction::CopyCanvasImage, id: "copy_canvas_image", group: "Edit", label: "Copy drawing to clipboard", description: "Copy the whole drawing as a transparent image to the Windows clipboard.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+Shift+C"), holdable: false },
    ActionMeta { action: HotkeyAction::SizeUp, id: "size_up", group: "Drawing", label: "Thicker stroke", description: "Increase the current tool thickness.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+Shift+="), holdable: false },
    ActionMeta { action: HotkeyAction::SizeDown, id: "size_down", group: "Drawing", label: "Thinner stroke", description: "Decrease the current tool thickness.", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+Shift+-"), holdable: false },
    ActionMeta { action: HotkeyAction::OpacityUp, id: "opacity_up", group: "Drawing", label: "More opaque", description: "Increase the current tool opacity.", scope: ActionScope::ActiveOnly, default_binding: Some("Shift+Alt+="), holdable: false },
    ActionMeta { action: HotkeyAction::OpacityDown, id: "opacity_down", group: "Drawing", label: "More transparent", description: "Decrease the current tool opacity.", scope: ActionScope::ActiveOnly, default_binding: Some("Shift+Alt+-"), holdable: false },
    ActionMeta { action: HotkeyAction::ColorNext, id: "color_next", group: "Drawing", label: "Next colour", description: "Switch to the next recent colour.", scope: ActionScope::ActiveOnly, default_binding: Some("]"), holdable: false },
    ActionMeta { action: HotkeyAction::ColorPrev, id: "color_prev", group: "Drawing", label: "Previous colour", description: "Switch to the previous recent colour.", scope: ActionScope::ActiveOnly, default_binding: Some("["), holdable: false },
    ActionMeta { action: HotkeyAction::TogglePenPressure, id: "toggle_pen_pressure", group: "Drawing", label: "Toggle pen pressure", description: "Turn stylus pressure sensitivity on or off while drawing.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToggleAutoShape, id: "toggle_auto_shape", group: "Drawing", label: "Toggle auto-align shapes", description: "Turn hold-to-align shape recognition on or off while drawing.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::TogglePanel, id: "toggle_panel", group: "View", label: "Show / hide floating panel", description: "Toggle the floating drawing panel on the active overlay.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::BeginRegionSelect, id: "begin_region_select", group: "View", label: "Select screenshot region", description: "Start selecting a screen region (used by the screenshot tool and region export).", scope: ActionScope::Global, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::SaveSession, id: "save_session", group: "Edit", label: "Save session", description: "Save both canvases to a new .luma session file.", scope: ActionScope::Global, default_binding: Some("Ctrl+S"), holdable: false },
    ActionMeta { action: HotkeyAction::ToggleToolbar, id: "toggle_toolbar", group: "View", label: "Show / hide toolbar", description: "Toggle the floating drawing toolbar while the overlay is active.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToggleGrid, id: "toggle_grid", group: "View", label: "Toggle grid", description: "Show or hide the alignment grid on the active overlay.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ResetView, id: "reset_view", group: "View", label: "Reset zoom & pan", description: "Return the active canvas to 100% with no panning.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ZoomIn, id: "zoom_in", group: "View", label: "Zoom in", description: "Enlarge the active canvas around its centre (same range as Ctrl+wheel).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+="), holdable: false },
    ActionMeta { action: HotkeyAction::ZoomOut, id: "zoom_out", group: "View", label: "Zoom out", description: "Shrink the active canvas around its centre (same range as Ctrl+wheel).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+-"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolSelect, id: "tool_select", group: "Tools", label: "Select tool", description: "Pick, move, resize, rotate and edit objects.", scope: ActionScope::ActiveOnly, default_binding: Some("V"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolPen, id: "tool_pen", group: "Tools", label: "Pen", description: "Smooth ink pen.", scope: ActionScope::ActiveOnly, default_binding: Some("P"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolPencil, id: "tool_pencil", group: "Tools", label: "Pencil", description: "Textured graphite pencil.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToolBrush, id: "tool_brush", group: "Tools", label: "Brush", description: "Speed-sensitive calligraphy brush.", scope: ActionScope::ActiveOnly, default_binding: Some("B"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolHighlighter, id: "tool_highlighter", group: "Tools", label: "Highlighter", description: "Translucent chisel-tip highlighter.", scope: ActionScope::ActiveOnly, default_binding: Some("H"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolMarker, id: "tool_marker", group: "Tools", label: "Marker", description: "Bold flat-tip marker.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToolEraser, id: "tool_eraser", group: "Tools", label: "Eraser", description: "Erase whole objects by touching them.", scope: ActionScope::ActiveOnly, default_binding: Some("E"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolLine, id: "tool_line", group: "Tools", label: "Line", description: "Straight line with optional arrow heads.", scope: ActionScope::ActiveOnly, default_binding: Some("L"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolArrow, id: "tool_arrow", group: "Tools", label: "Arrow", description: "Arrow with a single head.", scope: ActionScope::ActiveOnly, default_binding: Some("A"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolRectangle, id: "tool_rectangle", group: "Tools", label: "Rectangle", description: "Rectangle or rounded rectangle with optional fill.", scope: ActionScope::ActiveOnly, default_binding: Some("R"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolEllipse, id: "tool_ellipse", group: "Tools", label: "Circle / Ellipse", description: "Ellipse, or hold Shift for a perfect circle.", scope: ActionScope::ActiveOnly, default_binding: Some("O"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolText, id: "tool_text", group: "Tools", label: "Text", description: "Type text directly over any application.", scope: ActionScope::ActiveOnly, default_binding: Some("T"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolStickyNote, id: "tool_sticky_note", group: "Tools", label: "Sticky note", description: "Place a small editable note.", scope: ActionScope::ActiveOnly, default_binding: Some("N"), holdable: false },
    ActionMeta { action: HotkeyAction::ToolNumberedMarker, id: "tool_numbered_marker", group: "Tools", label: "Numbered marker", description: "Place auto-numbered step markers.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToolLaser, id: "tool_laser", group: "Tools", label: "Laser pointer", description: "Glowing temporary pointer trail that fades away.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToolSpotlight, id: "tool_spotlight", group: "Tools", label: "Spotlight", description: "Dim everything except a chosen region.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToolRuler, id: "tool_ruler", group: "Tools", label: "Ruler & measure", description: "Measure pixel distance and angle on screen.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToolColorPicker, id: "tool_color_picker", group: "Tools", label: "Color picker", description: "Pick a colour from anywhere on screen.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::ToolScreenshot, id: "tool_screenshot", group: "Tools", label: "Screenshot region", description: "Capture a rectangular screen region to a PNG file.", scope: ActionScope::ActiveOnly, default_binding: None, holdable: false },
    ActionMeta { action: HotkeyAction::Preset1, id: "preset_1", group: "Presets", label: "Apply preset 1", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+1"), holdable: false },
    ActionMeta { action: HotkeyAction::Preset2, id: "preset_2", group: "Presets", label: "Apply preset 2", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+2"), holdable: false },
    ActionMeta { action: HotkeyAction::Preset3, id: "preset_3", group: "Presets", label: "Apply preset 3", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+3"), holdable: false },
    ActionMeta { action: HotkeyAction::Preset4, id: "preset_4", group: "Presets", label: "Apply preset 4", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+4"), holdable: false },
    ActionMeta { action: HotkeyAction::Preset5, id: "preset_5", group: "Presets", label: "Apply preset 5", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+5"), holdable: false },
    ActionMeta { action: HotkeyAction::Preset6, id: "preset_6", group: "Presets", label: "Apply preset 6", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+6"), holdable: false },
    ActionMeta { action: HotkeyAction::Preset7, id: "preset_7", group: "Presets", label: "Apply preset 7", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+7"), holdable: false },
    ActionMeta { action: HotkeyAction::Preset8, id: "preset_8", group: "Presets", label: "Apply preset 8", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+8"), holdable: false },
    ActionMeta { action: HotkeyAction::Preset9, id: "preset_9", group: "Presets", label: "Apply preset 9", description: "Apply a saved tool preset (tool, colour, size, opacity and smoothing).", scope: ActionScope::ActiveOnly, default_binding: Some("Ctrl+9"), holdable: false },
];

pub fn meta(action: HotkeyAction) -> &'static ActionMeta {
    match CATALOG.iter().find(|m| m.action == action) {
        Some(m) => m,
        None => {
            // Every variant is covered by the catalogue (unit test below);
            // degrade to the first entry instead of panicking in release.
            debug_assert!(false, "every HotkeyAction has catalog metadata");
            &CATALOG[0]
        }
    }
}

pub fn default_bindings() -> BTreeMap<HotkeyAction, String> {
    let mut map = BTreeMap::new();
    for m in CATALOG {
        if let Some(b) = m.default_binding {
            map.insert(m.action, b.to_string());
        }
    }
    map
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingAvailability {
    Available,
    /// Allowed, but the user should know about a caveat.
    Warning(String),
    /// Cannot be used reliably; the binding must not be activated.
    Unavailable(String),
}

impl BindingAvailability {
    pub fn is_usable(&self) -> bool {
        !matches!(self, BindingAvailability::Unavailable(_))
    }
    pub fn message(&self) -> Option<&str> {
        match self {
            BindingAvailability::Available => None,
            BindingAvailability::Warning(m) | BindingAvailability::Unavailable(m) => Some(m),
        }
    }
}

/// Check whether Windows itself prevents intercepting this chord.
pub fn os_reserved_reason(chord: &Chord) -> Option<String> {
    if chord.win {
        return Some("Windows reserves Win-key shortcuts for system actions and does not deliver them to overlays.".into());
    }
    let reserved: &[(bool, bool, bool, Key, &str)] = &[
        (true, false, true, Key::Delete, "Ctrl+Alt+Delete is handled by Windows security and cannot be intercepted."),
        (false, false, true, Key::Tab, "Alt+Tab is reserved by the Windows window switcher."),
        (false, true, true, Key::Tab, "Ctrl+Alt+Tab is reserved by the Windows window switcher."),
        (false, false, true, Key::Escape, "Alt+Esc is reserved by Windows."),
        (true, false, false, Key::Escape, "Ctrl+Esc opens the Start menu and is reserved by Windows."),
        (true, true, false, Key::Escape, "Ctrl+Shift+Esc opens Task Manager and is reserved by Windows."),
        (false, false, false, Key::PrintScreen, "PrintScreen is reserved by Windows for screen capture (Fn+PrtScn may still work as a raw key)."),
    ];
    for (ctrl, shift, alt, key, reason) in reserved {
        if chord.ctrl == *ctrl && chord.shift == *shift && chord.alt == *alt && chord.key == *key {
            return Some((*reason).to_string());
        }
    }
    None
}

/// Validate one chord for an action, ignoring conflicts with other actions.
pub fn validate_single(action: HotkeyAction, chord: &Chord) -> BindingAvailability {
    if let Some(reason) = os_reserved_reason(chord) {
        return BindingAvailability::Unavailable(reason);
    }
    // Plain Escape is handled by a dedicated built-in branch before user
    // bindings are consulted. Only the exit action (ToggleOff) observes that
    // signal; for any other action the binding would be silently dead.
    if !chord.ctrl
        && !chord.shift
        && !chord.alt
        && !chord.win
        && chord.key == Key::Escape
        && action != HotkeyAction::ToggleOff
    {
        return BindingAvailability::Unavailable(
            "Escape is reserved for the built-in overlay exit (and dialog cancel).".into(),
        );
    }
    let m = meta(action);
    if m.scope == ActionScope::Global
        && chord.modifier_count() == 0
        && !chord.key.is_safe_global_alone()
    {
        let name = chord.key.name();
        return BindingAvailability::Unavailable(format!(
            "\"{name}\" is a typing key. Add Ctrl, Alt or Shift, or use F1–F24 / Caps Lock as the main key."
        ));
    }
    let mut notes: Vec<String> = Vec::new();
    if matches!(chord.key, Key::CapsLock) {
        notes.push(
            "Caps Lock behavior follows your setting in Hotkeys (Intercept is recommended).".into(),
        );
    }
    if action == HotkeyAction::HoldActivate && chord.key == Key::PrintScreen {
        notes.push(
            "PrintScreen produces a single event on some keyboards; holding it may be unreliable."
                .into(),
        );
    }
    if notes.is_empty() {
        BindingAvailability::Available
    } else {
        BindingAvailability::Warning(notes.join(" "))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingReport {
    pub action: HotkeyAction,
    pub chord: Option<Chord>,
    pub availability: BindingAvailability,
    pub conflicts: Vec<HotkeyAction>,
}

/// Validate an entire binding map: syntax, OS restrictions and duplicate chords.
pub fn validate_bindings(bindings: &BTreeMap<HotkeyAction, String>) -> Vec<BindingReport> {
    let mut parsed: Vec<(HotkeyAction, Option<Chord>)> = Vec::new();
    for m in CATALOG {
        let chord = bindings
            .get(&m.action)
            .and_then(|raw| Chord::from_str(raw).ok());
        parsed.push((m.action, chord));
    }

    // F1 is the default binding for both activation modes. Those two are a
    // deliberate pair (only one is live at a time), so they never conflict.
    let intentional_pair = |a: HotkeyAction, b: HotkeyAction| {
        matches!(
            (a, b),
            (HotkeyAction::HoldActivate, HotkeyAction::ToggleActivate)
                | (HotkeyAction::ToggleActivate, HotkeyAction::HoldActivate)
        )
    };

    let mut reports = Vec::new();
    for (action, chord_opt) in &parsed {
        let m = meta(*action);
        let (availability, conflicts) = match chord_opt {
            None => {
                if bindings
                    .get(action)
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
                {
                    (
                        BindingAvailability::Unavailable(
                            "This shortcut could not be parsed. Record it again.".into(),
                        ),
                        vec![],
                    )
                } else {
                    (BindingAvailability::Available, vec![])
                }
            }
            Some(chord) => {
                let mut avail = validate_single(*action, chord);
                let mut conflicts = Vec::new();
                for (other_action, other_chord) in &parsed {
                    if other_action == action {
                        continue;
                    }
                    if other_chord == chord_opt && !intentional_pair(*action, *other_action) {
                        conflicts.push(*other_action);
                    }
                }
                if availability_is_available_like(&avail) && !conflicts.is_empty() {
                    let names: Vec<String> = conflicts
                        .iter()
                        .map(|a| meta(*a).label.to_string())
                        .collect();
                    avail = BindingAvailability::Warning(format!(
                        "Same shortcut as {}. Only the first matching action will run.",
                        names.join(", ")
                    ));
                }
                if m.scope == ActionScope::Global {
                    // Global shortcuts are only useful if usable.
                    if !avail.is_usable() {
                        // keep unavailable
                    }
                }
                (avail, conflicts)
            }
        };
        reports.push(BindingReport {
            action: *action,
            chord: *chord_opt,
            availability,
            conflicts,
        });
    }
    reports
}

fn availability_is_available_like(a: &BindingAvailability) -> bool {
    !matches!(a, BindingAvailability::Unavailable(_))
}

/// Pure conflict check used by both the controller and tests. Returns other
/// actions currently holding the same chord (the F1 pair for Hold/Toggle is
/// intentional and never reported as a conflict).
pub fn find_conflicts(
    action: HotkeyAction,
    chord: &Chord,
    bindings: &BTreeMap<HotkeyAction, String>,
) -> Vec<HotkeyAction> {
    let intentional_pair = |a: HotkeyAction, b: HotkeyAction| {
        matches!(
            (a, b),
            (HotkeyAction::HoldActivate, HotkeyAction::ToggleActivate)
                | (HotkeyAction::ToggleActivate, HotkeyAction::HoldActivate)
        )
    };
    let mut conflicts = Vec::new();
    for m in CATALOG {
        if m.action == action || intentional_pair(action, m.action) {
            continue;
        }
        if let Some(raw) = bindings.get(&m.action) {
            if let Ok(other) = Chord::from_str(raw) {
                if other == *chord {
                    conflicts.push(m.action);
                }
            }
        }
    }
    conflicts
}

/// Returns the usable, parsed chords for an action. Unavailable bindings are
/// skipped so a bad configuration can never swallow keyboard input.
pub fn usable_binding(action: HotkeyAction, raw: Option<&String>) -> Option<Chord> {
    let raw = raw?;
    let chord = Chord::from_str(raw).ok()?;
    if validate_single(action, &chord).is_usable() {
        Some(chord)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_unique_ids_and_valid_defaults() {
        let mut ids = std::collections::HashSet::new();
        for m in CATALOG {
            assert!(ids.insert(m.id), "duplicate catalog id {}", m.id);
            assert_eq!(
                serde_json::to_value(m.action).unwrap().as_str(),
                Some(m.id),
                "serde id mismatch for {:?}",
                m.action
            );
            if let Some(b) = m.default_binding {
                let chord: Chord = b.parse().unwrap();
                assert!(
                    validate_single(m.action, &chord).is_usable(),
                    "default binding {b} for {} is unusable",
                    m.id
                );
            }
        }
    }

    #[test]
    fn default_bindings_have_no_unexpected_conflicts() {
        let reports = validate_bindings(&default_bindings());
        for r in &reports {
            assert!(
                r.conflicts.is_empty(),
                "{:?} conflicts: {:?}",
                r.action,
                r.conflicts
            );
            assert!(
                r.availability.is_usable(),
                "{:?} default unavailable: {:?}",
                r.action,
                r.availability
            );
        }
    }

    #[test]
    fn win_and_os_combos_are_unavailable() {
        for combo in [
            "Win+L",
            "Win+Shift+S",
            "Ctrl+Alt+Delete",
            "Alt+Tab",
            "Ctrl+Shift+Esc",
            "Ctrl+Esc",
            "Alt+Esc",
            "PrintScreen",
            "Escape",
        ] {
            let c: Chord = combo.parse().unwrap();
            let v = validate_single(HotkeyAction::ToggleActivate, &c);
            assert!(
                matches!(v, BindingAvailability::Unavailable(_)),
                "{combo} should be unavailable, got {v:?}"
            );
        }
        // Plain Escape is reserved for every action, including active-only ones.
        let esc: Chord = "Escape".parse().unwrap();
        assert!(matches!(
            validate_single(HotkeyAction::ToolPen, &esc),
            BindingAvailability::Unavailable(_)
        ));
        assert!(!usable_binding(HotkeyAction::ToolPen, Some(&"Escape".to_string())).is_some());
        // ToggleOff is the built-in Escape slot, so that one binding is valid
        // (and matches the existing hook flow).
        assert!(validate_single(HotkeyAction::ToggleOff, &esc).is_usable());
        // Modifier+Escape (not OS-reserved) remains assignable where modifiers are allowed.
        assert!(validate_single(
            HotkeyAction::ToggleActivate,
            &"Shift+Escape".parse().unwrap()
        )
        .is_usable());
    }

    #[test]
    fn global_typing_keys_require_modifiers() {
        let letter: Chord = "A".parse().unwrap();
        assert!(matches!(
            validate_single(HotkeyAction::ToggleActivate, &letter),
            BindingAvailability::Unavailable(_)
        ));
        assert!(
            validate_single(HotkeyAction::HoldActivate, &"Ctrl+A".parse().unwrap()).is_usable()
        );
        assert!(validate_single(HotkeyAction::ToggleActivate, &"F9".parse().unwrap()).is_usable());
        assert!(
            validate_single(HotkeyAction::ToggleActivate, &"CapsLock".parse().unwrap()).is_usable()
        );
        // Active-only tool shortcuts may be single keys.
        assert!(validate_single(HotkeyAction::ToolPen, &"P".parse().unwrap()).is_usable());
    }

    #[test]
    fn duplicate_chords_are_reported_and_f1_pair_is_allowed() {
        let mut b = default_bindings();
        b.insert(HotkeyAction::ToggleOff, "F1".into());
        let reports = validate_bindings(&b);
        let off = reports
            .iter()
            .find(|r| r.action == HotkeyAction::ToggleOff)
            .unwrap();
        assert!(off.conflicts.contains(&HotkeyAction::HoldActivate));
        let hold = reports
            .iter()
            .find(|r| r.action == HotkeyAction::HoldActivate)
            .unwrap();
        assert!(!hold.conflicts.contains(&HotkeyAction::ToggleActivate));
        assert!(!hold.conflicts.contains(&HotkeyAction::ToggleActivate));
    }

    #[test]
    fn unusable_binding_is_never_returned_for_runtime() {
        assert_eq!(
            usable_binding(HotkeyAction::ToggleActivate, Some(&"Win+L".to_string())),
            None
        );
        assert_eq!(
            usable_binding(HotkeyAction::ToolPen, Some(&"P".to_string()))
                .unwrap()
                .to_string(),
            "P"
        );
        assert_eq!(
            usable_binding(HotkeyAction::ToolPen, Some(&"garbage".to_string())),
            None
        );
        assert_eq!(usable_binding(HotkeyAction::ToolPen, None), None);
    }
}
