//! Graphics-tablet support (Windows Ink / `WM_POINTER`).
//!
//! This module owns the tablet-specific logic that used to live inline in
//! `overlay/runtime.rs` and `drawing/engine.rs`:
//!
//! * decoding `POINTER_PEN_INFO` into pressure, tilt, eraser-tip and barrel
//!   button flags (`decode_pressure`, `decode_tilt`, `decode_pen_flags`,
//!   `pointer_event_from_wparam`) — including the pressure-mask fix
//!   (`PEN_MASK_PRESSURE` = 0x1; the tilt bit 0x4 is *not* pressure);
//! * tracking the owning pen/touch pointer, the temporary eraser-tip tool,
//!   the barrel-button pan and the pen hover state (`TabletPointerState`);
//! * the per-sample pressure/tilt width factor shared with the engine
//!   (`width_factor`).
//!
//! The runtime still dispatches `WM_POINTERDOWN` / `WM_POINTERUPDATE` /
//! `WM_POINTERUP` / `WM_POINTERCAPTURECHANGED` and forwards the decoded
//! samples to the engine; rendering of pressure-variable strokes stays in
//! `drawing/renderer.rs`. All behaviour is unchanged — the original checks
//! and their comments were kept alongside the moved code.

use crate::drawing::engine::PointerButton;
use crate::drawing::geometry::Point;
use crate::drawing::objects::ToolKind;
use windows::Win32::Foundation::WPARAM;

/// Decoded information about one `WM_POINTER*` event (pen, touch or touchpad).
#[derive(Clone, Copy, Debug)]
pub struct PointerEventInfo {
    pub pointer_id: u32,
    pub screen: Point,
    pub is_pen: bool,
    pub is_pen_or_touch: bool,
    pub contact: bool,
    /// Pen is hovering in range (used for palm rejection).
    pub in_range: bool,
    /// Normalized stylus pressure 0.0..=1.0 (pen only, when the device reports it).
    pub pressure: Option<f32>,
    /// Stylus tilt magnitude 0.0..=1.0 (0 = upright, 1 = fully tilted), when reported.
    pub tilt: Option<f32>,
    /// Stylus eraser tip / inverted pen.
    pub eraser: bool,
    /// Stylus barrel (side) button held.
    pub barrel: bool,
}

/// `WM_POINTER*` `wParam` low word carries the pointer ID (`GET_POINTERID_WPARAM`).
pub fn pointer_id_from_wparam(wparam: WPARAM) -> u32 {
    (wparam.0 as u32) & 0xFFFF
}

/// Normalised stylus pressure from raw pen info.
///
/// `PEN_MASK_PRESSURE` is `0x1`. The old buggy check used `0x4`, which is
/// `PEN_MASK_TILT_X`, so pens that do not report tilt lost pressure entirely.
pub fn decode_pressure(pen_mask: u32, pressure: u32) -> Option<f32> {
    use windows::Win32::UI::WindowsAndMessaging::PEN_MASK_PRESSURE;
    if pen_mask & PEN_MASK_PRESSURE != 0 && pressure > 0 {
        Some((pressure as f32 / 1024.0).clamp(0.0, 1.0))
    } else {
        None
    }
}

/// Tilt magnitude 0..=1 from the tilt X/Y angles reported by the digitizer.
pub fn decode_tilt(pen_mask: u32, tilt_x: i32, tilt_y: i32) -> Option<f32> {
    use windows::Win32::UI::WindowsAndMessaging::{PEN_MASK_TILT_X, PEN_MASK_TILT_Y};
    if pen_mask & (PEN_MASK_TILT_X | PEN_MASK_TILT_Y) != 0 {
        let tx = (tilt_x.clamp(-90, 90) as f32) / 90.0;
        let ty = (tilt_y.clamp(-90, 90) as f32) / 90.0;
        Some((tx * tx + ty * ty).sqrt().clamp(0.0, 1.0))
    } else {
        None
    }
}

/// `(eraser_tip_or_inverted, barrel_button)` from the raw pen flags.
pub fn decode_pen_flags(pen_flags: u32) -> (bool, bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED,
    };
    let eraser = pen_flags & (PEN_FLAG_ERASER | PEN_FLAG_INVERTED) != 0;
    let barrel = pen_flags & PEN_FLAG_BARREL != 0;
    (eraser, barrel)
}

/// Decode the current pointer event for `pointer_id` (Windows Ink).
pub fn pointer_event_from_wparam(wparam: WPARAM) -> Option<PointerEventInfo> {
    use windows::Win32::UI::Input::Pointer::{
        GetPointerInfo, GetPointerPenInfo, GetPointerType, POINTER_INFO, POINTER_PEN_INFO,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        POINTER_INPUT_TYPE, PT_PEN, PT_TOUCH, PT_TOUCHPAD,
    };
    let pointer_id = pointer_id_from_wparam(wparam);
    let mut info = POINTER_INFO::default();
    unsafe {
        if GetPointerInfo(pointer_id, &mut info).is_err() {
            return None;
        }
    }
    let mut ptype = POINTER_INPUT_TYPE::default();
    unsafe {
        let _ = GetPointerType(pointer_id, &mut ptype);
    }
    let is_pen = ptype == PT_PEN;
    let is_pen_or_touch = is_pen || ptype == PT_TOUCH || ptype == PT_TOUCHPAD;
    let screen = Point::new(info.ptPixelLocation.x as f32, info.ptPixelLocation.y as f32);
    let mut pressure = None;
    let mut tilt = None;
    let mut eraser = false;
    let mut barrel = false;
    if is_pen {
        let mut pen = POINTER_PEN_INFO::default();
        if unsafe { GetPointerPenInfo(pointer_id, &mut pen) }.is_ok() {
            // PEN_MASK_PRESSURE = 0x1 (0x4 is TILT_X — checking the wrong bit
            // silently disabled pen pressure on tablets that report no tilt).
            pressure = decode_pressure(pen.penMask, pen.pressure);
            tilt = decode_tilt(pen.penMask, pen.tiltX, pen.tiltY);
            let (er, br) = decode_pen_flags(pen.penFlags);
            eraser = er;
            barrel = br;
        }
    }
    // Newer Windows SDKs expose `pointerFlags` as a struct; use a bitmask on the raw value.
    const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
    const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
    Some(PointerEventInfo {
        pointer_id,
        screen,
        is_pen,
        is_pen_or_touch,
        contact: (info.pointerFlags.0 & POINTER_FLAG_INCONTACT) != 0,
        in_range: (info.pointerFlags.0 & POINTER_FLAG_INRANGE) != 0,
        pressure,
        tilt,
        eraser,
        barrel,
    })
}

/// Per-sample width multiplier from stylus pressure and tilt.
///
/// * Pressure (when enabled) maps through `pressure_curve` to 0.45 (light) …
///   1.3 (firm): `0.45 + 0.85 * shaped`.
/// * Tilt (when enabled) widens the stroke by up to +35 % (`1.0 + 0.35 * tilt`).
/// * Mouse/touch (`None` values) or disabled features give 1.0.
/// * Result is clamped to 0.15..=1.6 so stroke points stay valid.
pub fn width_factor(
    pressure_enabled: bool,
    pressure: Option<f32>,
    pressure_curve: f32,
    tilt_enabled: bool,
    tilt: Option<f32>,
) -> f32 {
    let mut factor = 1.0f32;
    if pressure_enabled {
        if let Some(p) = pressure {
            let curve = pressure_curve.clamp(0.3, 3.0);
            let shaped = p.clamp(0.0, 1.0).powf(curve);
            factor = 0.45 + 0.85 * shaped;
        }
    }
    if tilt_enabled {
        if let Some(t) = tilt {
            factor *= 1.0 + 0.35 * t;
        }
    }
    factor.clamp(0.15, 1.6)
}

/// Mutable pen/touch contact state owned by the overlay runtime.
///
/// Tracks the owning pointer ID, its button (Middle while the stylus barrel
/// button pans), the tool active before a stylus eraser-tip stroke and
/// whether a pen is hovering in range (palm rejection).
#[derive(Clone, Copy, Debug)]
pub struct TabletPointerState {
    /// Pointer ID of the pen/touch contact currently owning the surface
    /// gesture. Promoted legacy mouse messages and other contacts are ignored
    /// until that exact pointer ends/cancels.
    pub active_pointer_id: Option<u32>,
    /// Button of the owning pointer contact (Middle while the stylus barrel
    /// button pans; Left otherwise).
    pub active_pointer_button: PointerButton,
    /// Tool active before a stylus eraser-tip stroke; restored afterwards.
    pub tool_before_eraser: Option<ToolKind>,
    /// True while a pen is hovering in range (palm rejection for touch).
    pub pen_in_range: bool,
}

impl Default for TabletPointerState {
    fn default() -> Self {
        Self {
            active_pointer_id: None,
            active_pointer_button: PointerButton::Left,
            tool_before_eraser: None,
            pen_in_range: false,
        }
    }
}

impl TabletPointerState {
    /// A pen/touch contact currently owns the gesture.
    pub fn is_active(&self) -> bool {
        self.active_pointer_id.is_some()
    }

    /// Track pen hover range (only pen events carry it).
    pub fn pen_hover_updated(&mut self, ev: &PointerEventInfo) {
        if ev.is_pen {
            self.pen_in_range = ev.in_range;
        }
    }

    /// Palm rejection: ignore finger touches while the pen hovers in range.
    pub fn palm_rejects_touch(&self, ev: &PointerEventInfo, palm_rejection_enabled: bool) -> bool {
        !ev.is_pen && palm_rejection_enabled && self.pen_in_range
    }

    /// Does `pointer_id` own the current contact?
    pub fn matches_pointer(&self, pointer_id: u32) -> bool {
        self.active_pointer_id == Some(pointer_id)
    }

    /// Start tracking a new contact. Returns the pointer button to use, or
    /// `None` if another pointer already owns the gesture (extra fingers must
    /// not interfere).
    pub fn begin_contact(
        &mut self,
        ev: &PointerEventInfo,
        barrel_pan_enabled: bool,
        middle_pan_enabled: bool,
    ) -> Option<PointerButton> {
        if self.active_pointer_id.is_some() {
            return None;
        }
        self.active_pointer_id = Some(ev.pointer_id);
        // Stylus barrel/side button pans the canvas like the middle mouse
        // button for this contact.
        let button = if ev.is_pen && ev.barrel && barrel_pan_enabled && middle_pan_enabled {
            PointerButton::Middle
        } else {
            PointerButton::Left
        };
        self.active_pointer_button = button;
        Some(button)
    }

    /// Stylus eraser tip (or inverted pen): erase temporarily.
    pub fn wants_eraser(
        &self,
        ev: &PointerEventInfo,
        eraser_tip_enabled: bool,
        current_tool: ToolKind,
    ) -> bool {
        ev.is_pen && ev.eraser && eraser_tip_enabled && current_tool != ToolKind::Eraser
    }

    /// Remember the tool to restore after the eraser-tip stroke (only the
    /// first time, so nested calls cannot overwrite it).
    pub fn remember_tool_for_eraser(&mut self, tool: ToolKind) {
        if self.tool_before_eraser.is_none() {
            self.tool_before_eraser = Some(tool);
        }
    }

    /// End the current contact. Returns the tool to restore after an eraser
    /// stroke, if any. Pen hover range is intentionally left untouched: it is
    /// updated independently from every pen pointer event.
    pub fn clear_contact(&mut self) -> Option<ToolKind> {
        self.active_pointer_id = None;
        self.active_pointer_button = PointerButton::Left;
        self.tool_before_eraser.take()
    }

    /// The pen left the digitizer range.
    pub fn clear_pen_range(&mut self) {
        self.pen_in_range = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pen_event(
        pressure: Option<f32>,
        tilt: Option<f32>,
        eraser: bool,
        barrel: bool,
        in_range: bool,
    ) -> PointerEventInfo {
        PointerEventInfo {
            pointer_id: 7,
            screen: Point::new(10.0, 20.0),
            is_pen: true,
            is_pen_or_touch: true,
            contact: true,
            in_range,
            pressure,
            tilt,
            eraser,
            barrel,
        }
    }

    fn touch_event(id: u32) -> PointerEventInfo {
        PointerEventInfo {
            pointer_id: id,
            screen: Point::new(50.0, 60.0),
            is_pen: false,
            is_pen_or_touch: true,
            contact: true,
            in_range: true,
            pressure: None,
            tilt: None,
            eraser: false,
            barrel: false,
        }
    }

    #[test]
    fn pressure_mask_uses_the_pressure_bit_not_the_tilt_bit() {
        // PEN_MASK_PRESSURE = 0x1
        assert_eq!(decode_pressure(0x1, 512), Some(0.5));
        assert_eq!(decode_pressure(0x1, 1024), Some(1.0));
        assert_eq!(decode_pressure(0x1 | 0x4 | 0x8, 256), Some(0.25));
        // 0x4 is PEN_MASK_TILT_X: the old check treated tilt as pressure.
        assert_eq!(decode_pressure(0x4, 512), None);
        assert_eq!(decode_pressure(0x0, 512), None);
        // A pen that reports pressure mask 0 is not pressed.
        assert_eq!(decode_pressure(0x1, 0), None);
        // Out-of-range raw pressure is clamped.
        assert_eq!(decode_pressure(0x1, 8192), Some(1.0));
    }

    #[test]
    fn tilt_magnitude_is_decoded_from_tilt_axes() {
        use windows::Win32::UI::WindowsAndMessaging::{PEN_MASK_TILT_X, PEN_MASK_TILT_Y};
        assert_eq!(decode_tilt(0, 30, 40), None);
        assert_eq!(decode_tilt(PEN_MASK_TILT_X, 0, 0), Some(0.0));
        assert_eq!(decode_tilt(PEN_MASK_TILT_X, 90, 0), Some(1.0));
        assert_eq!(decode_tilt(PEN_MASK_TILT_Y, 0, -90), Some(1.0));
        let diagonal = decode_tilt(PEN_MASK_TILT_X | PEN_MASK_TILT_Y, 90, 90).unwrap();
        assert!(
            (diagonal - 1.0).abs() < 1e-5,
            "diagonal clamped to 1, got {diagonal}"
        );
        // Values beyond ±90 are clamped rather than exaggerating tilt.
        assert_eq!(decode_tilt(PEN_MASK_TILT_X, 500, -500), Some(1.0));
    }

    #[test]
    fn pen_flags_decode_eraser_inverted_and_barrel() {
        use windows::Win32::UI::WindowsAndMessaging::{
            PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED,
        };
        assert_eq!(decode_pen_flags(0), (false, false));
        assert_eq!(decode_pen_flags(PEN_FLAG_ERASER), (true, false));
        assert_eq!(decode_pen_flags(PEN_FLAG_INVERTED), (true, false));
        assert_eq!(decode_pen_flags(PEN_FLAG_BARREL), (false, true));
        assert_eq!(
            decode_pen_flags(PEN_FLAG_BARREL | PEN_FLAG_ERASER),
            (true, true)
        );
    }

    #[test]
    fn width_factor_matches_the_original_engine_formula() {
        // pressure 0.4, curve 1.0 → 0.45 + 0.85 * 0.4 = 0.79
        let p = width_factor(true, Some(0.4), 1.0, false, None);
        assert!((p - 0.79).abs() < 1e-4, "got {p}");
        // curve 2.0 softens mid pressure: 0.45 + 0.85 * 0.16 = 0.586
        let soft = width_factor(true, Some(0.4), 2.0, false, None);
        assert!(soft < p);
        // firm tilt widens by 35 %; both clamps hold.
        let tilted = width_factor(true, Some(1.0), 1.0, true, Some(1.0));
        assert!((tilted - 1.6).abs() < 1e-4, "clamped at 1.6, got {tilted}");
        let light = width_factor(true, Some(0.0), 1.0, false, None);
        assert!((light - 0.45).abs() < 1e-4);
        // Mouse/touch or disabled features: 1.0.
        assert_eq!(width_factor(true, None, 1.0, true, None), 1.0);
        assert_eq!(width_factor(false, Some(0.1), 1.0, false, None), 1.0);
        assert_eq!(width_factor(false, Some(0.1), 1.0, true, Some(0.5)), 1.175);
    }

    #[test]
    fn pointer_state_tracks_owner_eraser_barrel_and_palm_rejection() {
        let mut st = TabletPointerState::default();
        let hover_pen = PointerEventInfo {
            contact: false,
            ..pen_event(None, None, false, false, true)
        };
        st.pen_hover_updated(&hover_pen);
        assert!(st.pen_in_range);
        assert!(
            st.palm_rejects_touch(&touch_event(9), true),
            "touch ignored while pen hovers"
        );
        assert!(
            !st.palm_rejects_touch(&touch_event(9), false),
            "palm rejection disabled"
        );
        assert!(
            !st.palm_rejects_touch(&hover_pen, true),
            "pen itself is never palm-rejected"
        );

        // First contact owns the gesture; a second pointer is ignored.
        let pen = pen_event(Some(0.6), Some(0.2), false, false, true);
        assert_eq!(
            st.begin_contact(&pen, true, true),
            Some(PointerButton::Left)
        );
        assert!(st.is_active());
        assert!(st.begin_contact(&touch_event(9), true, true).is_none());
        assert!(st.matches_pointer(7));
        assert!(!st.matches_pointer(9));

        // Eraser tip switches tool and restores it on release.
        let eraser = pen_event(Some(0.6), None, true, false, true);
        assert!(st.wants_eraser(&eraser, true, ToolKind::Pen));
        assert!(
            !st.wants_eraser(&eraser, false, ToolKind::Pen),
            "setting off"
        );
        assert!(
            !st.wants_eraser(&eraser, true, ToolKind::Eraser),
            "already erasing"
        );
        st.remember_tool_for_eraser(ToolKind::Pen);
        st.remember_tool_for_eraser(ToolKind::Marker);
        assert_eq!(
            st.clear_contact(),
            Some(ToolKind::Pen),
            "first tool is kept"
        );
        assert!(!st.is_active());
        assert_eq!(st.active_pointer_button, PointerButton::Left);

        // Barrel button → middle-button pan.
        let barrel = pen_event(Some(0.5), None, false, true, true);
        assert_eq!(
            st.begin_contact(&barrel, true, true),
            Some(PointerButton::Middle)
        );
        st.clear_contact();
        assert_eq!(
            st.begin_contact(&barrel, false, true),
            Some(PointerButton::Left)
        );
        st.clear_contact();
        assert_eq!(
            st.begin_contact(&barrel, true, false),
            Some(PointerButton::Left)
        );
        st.clear_contact();

        // Pen leaving range clears the hover flag.
        st.pen_hover_updated(&hover_pen);
        assert!(st.pen_in_range);
        st.clear_pen_range();
        assert!(!st.pen_in_range);
        assert!(!st.palm_rejects_touch(&touch_event(9), true));
    }

    #[test]
    fn pointer_id_is_the_low_word_of_wparam() {
        assert_eq!(pointer_id_from_wparam(WPARAM(0x1234_0007)), 7);
        assert_eq!(pointer_id_from_wparam(WPARAM(0xFFFF_0003)), 3);
        assert_eq!(pointer_id_from_wparam(WPARAM(0)), 0);
    }
}
