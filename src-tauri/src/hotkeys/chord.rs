//! Keyboard chord model for Luma's global hotkeys.
//!
//! Pure Rust (no Win32 dependency) so parsing, matching and validation can be
//! unit-tested on any host. `Key::vk()` / `Key::from_vk()` map to Win32 virtual
//! key codes.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Every key Luma can bind. Kept intentionally explicit: only keys we can
/// reliably observe through the low-level keyboard hook are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Num0,
    Num1,
    Num2,
    Num3,
    Num4,
    Num5,
    Num6,
    Num7,
    Num8,
    Num9,
    Space,
    CapsLock,
    Tab,
    Enter,
    Backspace,
    Escape,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    PrintScreen,
    ScrollLock,
    Pause,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Backslash,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    Backquote,
    Numpad0,
    Numpad1,
    Numpad2,
    Numpad3,
    Numpad4,
    Numpad5,
    Numpad6,
    Numpad7,
    Numpad8,
    Numpad9,
    NumpadAdd,
    NumpadSubtract,
    NumpadMultiply,
    NumpadDivide,
    NumpadDecimal,
}

impl Key {
    /// Win32 virtual-key code (layout independent).
    pub fn vk(self) -> u32 {
        use Key::*;
        match self {
            F1 => 0x70,
            F2 => 0x71,
            F3 => 0x72,
            F4 => 0x73,
            F5 => 0x74,
            F6 => 0x75,
            F7 => 0x76,
            F8 => 0x77,
            F9 => 0x78,
            F10 => 0x79,
            F11 => 0x7A,
            F12 => 0x7B,
            F13 => 0x7C,
            F14 => 0x7D,
            F15 => 0x7E,
            F16 => 0x7F,
            F17 => 0x80,
            F18 => 0x81,
            F19 => 0x82,
            F20 => 0x83,
            F21 => 0x84,
            F22 => 0x85,
            F23 => 0x86,
            F24 => 0x87,
            A => 0x41,
            B => 0x42,
            C => 0x43,
            D => 0x44,
            E => 0x45,
            F => 0x46,
            G => 0x47,
            H => 0x48,
            I => 0x49,
            J => 0x4A,
            K => 0x4B,
            L => 0x4C,
            M => 0x4D,
            N => 0x4E,
            O => 0x4F,
            P => 0x50,
            Q => 0x51,
            R => 0x52,
            S => 0x53,
            T => 0x54,
            U => 0x55,
            V => 0x56,
            W => 0x57,
            X => 0x58,
            Y => 0x59,
            Z => 0x5A,
            Num0 => 0x30,
            Num1 => 0x31,
            Num2 => 0x32,
            Num3 => 0x33,
            Num4 => 0x34,
            Num5 => 0x35,
            Num6 => 0x36,
            Num7 => 0x37,
            Num8 => 0x38,
            Num9 => 0x39,
            Space => 0x20,
            CapsLock => 0x14,
            Tab => 0x09,
            Enter => 0x0D,
            Backspace => 0x08,
            Escape => 0x1B,
            Delete => 0x2E,
            Insert => 0x2D,
            Home => 0x24,
            End => 0x23,
            PageUp => 0x21,
            PageDown => 0x22,
            Up => 0x26,
            Down => 0x28,
            Left => 0x25,
            Right => 0x27,
            PrintScreen => 0x2C,
            ScrollLock => 0x91,
            Pause => 0x13,
            Minus => 0xBD,
            Equal => 0xBB,
            BracketLeft => 0xDB,
            BracketRight => 0xDD,
            Backslash => 0xDC,
            Semicolon => 0xBA,
            Quote => 0xDE,
            Comma => 0xBC,
            Period => 0xBE,
            Slash => 0xBF,
            Backquote => 0xC0,
            Numpad0 => 0x60,
            Numpad1 => 0x61,
            Numpad2 => 0x62,
            Numpad3 => 0x63,
            Numpad4 => 0x64,
            Numpad5 => 0x65,
            Numpad6 => 0x66,
            Numpad7 => 0x67,
            Numpad8 => 0x68,
            Numpad9 => 0x69,
            NumpadAdd => 0x6B,
            NumpadSubtract => 0x6D,
            NumpadMultiply => 0x6A,
            NumpadDivide => 0x6F,
            NumpadDecimal => 0x6E,
        }
    }

    pub fn from_vk(vk: u32) -> Option<Key> {
        use Key::*;
        let key = match vk {
            0x70 => F1,
            0x71 => F2,
            0x72 => F3,
            0x73 => F4,
            0x74 => F5,
            0x75 => F6,
            0x76 => F7,
            0x77 => F8,
            0x78 => F9,
            0x79 => F10,
            0x7A => F11,
            0x7B => F12,
            0x7C => F13,
            0x7D => F14,
            0x7E => F15,
            0x7F => F16,
            0x80 => F17,
            0x81 => F18,
            0x82 => F19,
            0x83 => F20,
            0x84 => F21,
            0x85 => F22,
            0x86 => F23,
            0x87 => F24,
            0x41 => A,
            0x42 => B,
            0x43 => C,
            0x44 => D,
            0x45 => E,
            0x46 => F,
            0x47 => G,
            0x48 => H,
            0x49 => I,
            0x4A => J,
            0x4B => K,
            0x4C => L,
            0x4D => M,
            0x4E => N,
            0x4F => O,
            0x50 => P,
            0x51 => Q,
            0x52 => R,
            0x53 => S,
            0x54 => T,
            0x55 => U,
            0x56 => V,
            0x57 => W,
            0x58 => X,
            0x59 => Y,
            0x5A => Z,
            0x30 => Num0,
            0x31 => Num1,
            0x32 => Num2,
            0x33 => Num3,
            0x34 => Num4,
            0x35 => Num5,
            0x36 => Num6,
            0x37 => Num7,
            0x38 => Num8,
            0x39 => Num9,
            0x20 => Space,
            0x14 => CapsLock,
            0x09 => Tab,
            0x0D => Enter,
            0x08 => Backspace,
            0x1B => Escape,
            0x2E => Delete,
            0x2D => Insert,
            0x24 => Home,
            0x23 => End,
            0x21 => PageUp,
            0x22 => PageDown,
            0x26 => Up,
            0x28 => Down,
            0x25 => Left,
            0x27 => Right,
            0x2C => PrintScreen,
            0x91 => ScrollLock,
            0x13 => Pause,
            0xBD => Minus,
            0xBB => Equal,
            0xDB => BracketLeft,
            0xDD => BracketRight,
            0xDC => Backslash,
            0xBA => Semicolon,
            0xDE => Quote,
            0xBC => Comma,
            0xBE => Period,
            0xBF => Slash,
            0xC0 => Backquote,
            0x60 => Numpad0,
            0x61 => Numpad1,
            0x62 => Numpad2,
            0x63 => Numpad3,
            0x64 => Numpad4,
            0x65 => Numpad5,
            0x66 => Numpad6,
            0x67 => Numpad7,
            0x68 => Numpad8,
            0x69 => Numpad9,
            0x6B => NumpadAdd,
            0x6D => NumpadSubtract,
            0x6A => NumpadMultiply,
            0x6F => NumpadDivide,
            0x6E => NumpadDecimal,
            _ => return None,
        };
        Some(key)
    }

    /// Canonical human-readable name used in chord strings.
    pub fn name(self) -> &'static str {
        use Key::*;
        match self {
            F1 => "F1",
            F2 => "F2",
            F3 => "F3",
            F4 => "F4",
            F5 => "F5",
            F6 => "F6",
            F7 => "F7",
            F8 => "F8",
            F9 => "F9",
            F10 => "F10",
            F11 => "F11",
            F12 => "F12",
            F13 => "F13",
            F14 => "F14",
            F15 => "F15",
            F16 => "F16",
            F17 => "F17",
            F18 => "F18",
            F19 => "F19",
            F20 => "F20",
            F21 => "F21",
            F22 => "F22",
            F23 => "F23",
            F24 => "F24",
            A => "A",
            B => "B",
            C => "C",
            D => "D",
            E => "E",
            F => "F",
            G => "G",
            H => "H",
            I => "I",
            J => "J",
            K => "K",
            L => "L",
            M => "M",
            N => "N",
            O => "O",
            P => "P",
            Q => "Q",
            R => "R",
            S => "S",
            T => "T",
            U => "U",
            V => "V",
            W => "W",
            X => "X",
            Y => "Y",
            Z => "Z",
            Num0 => "0",
            Num1 => "1",
            Num2 => "2",
            Num3 => "3",
            Num4 => "4",
            Num5 => "5",
            Num6 => "6",
            Num7 => "7",
            Num8 => "8",
            Num9 => "9",
            Space => "Space",
            CapsLock => "CapsLock",
            Tab => "Tab",
            Enter => "Enter",
            Backspace => "Backspace",
            Escape => "Esc",
            Delete => "Delete",
            Insert => "Insert",
            Home => "Home",
            End => "End",
            PageUp => "PageUp",
            PageDown => "PageDown",
            Up => "Up",
            Down => "Down",
            Left => "Left",
            Right => "Right",
            PrintScreen => "PrintScreen",
            ScrollLock => "ScrollLock",
            Pause => "Pause",
            Minus => "-",
            Equal => "=",
            BracketLeft => "[",
            BracketRight => "]",
            Backslash => "\\",
            Semicolon => ";",
            Quote => "'",
            Comma => ",",
            Period => ".",
            Slash => "/",
            Backquote => "`",
            Numpad0 => "Num0",
            Numpad1 => "Num1",
            Numpad2 => "Num2",
            Numpad3 => "Num3",
            Numpad4 => "Num4",
            Numpad5 => "Num5",
            Numpad6 => "Num6",
            Numpad7 => "Num7",
            Numpad8 => "Num8",
            Numpad9 => "Num9",
            NumpadAdd => "Num+",
            NumpadSubtract => "Num-",
            NumpadMultiply => "Num*",
            NumpadDivide => "Num/",
            NumpadDecimal => "Num.",
        }
    }

    /// True for keys that are safe to bind without a modifier as a global
    /// activation key (they do not produce text in normal applications).
    pub fn is_safe_global_alone(self) -> bool {
        matches!(
            self,
            Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
                | Key::F13
                | Key::F14
                | Key::F15
                | Key::F16
                | Key::F17
                | Key::F18
                | Key::F19
                | Key::F20
                | Key::F21
                | Key::F22
                | Key::F23
                | Key::F24
                | Key::CapsLock
                | Key::ScrollLock
                | Key::Pause
                | Key::PrintScreen
        )
    }

    pub fn is_function(self) -> bool {
        let vk = self.vk();
        (0x70..=0x87).contains(&vk)
    }

    pub fn parse(name: &str) -> Option<Key> {
        use Key::*;
        let n = name.trim();
        let upper = n.to_ascii_uppercase();
        // Single characters first.
        if upper.len() == 1 {
            let c = upper.chars().next()?;
            return match c {
                'A'..='Z' | '0'..='9' => Key::from_vk(c as u32),
                '-' => Some(Minus),
                '=' => Some(Equal),
                '[' => Some(BracketLeft),
                ']' => Some(BracketRight),
                '\\' => Some(Backslash),
                ';' => Some(Semicolon),
                '\'' => Some(Quote),
                ',' => Some(Comma),
                '.' => Some(Period),
                '/' => Some(Slash),
                '`' => Some(Backquote),
                _ => None,
            };
        }
        let key = match upper.as_str() {
            "SPACE" | "SPACEBAR" => Space,
            "CAPS" | "CAPSLOCK" => CapsLock,
            "TAB" => Tab,
            "ENTER" | "RETURN" => Enter,
            "BACKSPACE" | "BACK" => Backspace,
            "ESC" | "ESCAPE" => Escape,
            "DEL" | "DELETE" => Delete,
            "INS" | "INSERT" => Insert,
            "HOME" => Home,
            "END" => End,
            "PGUP" | "PAGEUP" | "PRIOR" => PageUp,
            "PGDN" | "PAGEDOWN" | "PAGEDN" => PageDown,
            "UP" | "ARROWUP" => Up,
            "DOWN" | "ARROWDOWN" => Down,
            "LEFT" | "ARROWLEFT" => Left,
            "RIGHT" | "ARROWRIGHT" => Right,
            "PRINTSCREEN" | "PRTSC" | "SNAPSHOT" => PrintScreen,
            "SCROLLLOCK" | "SCROLL" => ScrollLock,
            "PAUSE" | "BREAK" => Pause,
            "NUM+" | "ADD" | "NUMPADADD" => NumpadAdd,
            "NUM-" | "SUBTRACT" | "NUMPADSUBTRACT" => NumpadSubtract,
            "NUM*" | "MULTIPLY" | "NUMPADMULTIPLY" => NumpadMultiply,
            "NUM/" | "DIVIDE" | "NUMPADDIVIDE" => NumpadDivide,
            "NUM." | "DECIMAL" | "NUMPADDECIMAL" => NumpadDecimal,
            other => {
                if let Some(rest) = other.strip_prefix("F") {
                    if let Ok(n) = rest.parse::<u32>() {
                        if (1..=24).contains(&n) {
                            return Key::from_vk(0x70 + n - 1);
                        }
                    }
                }
                if let Some(rest) = other
                    .strip_prefix("NUM")
                    .or_else(|| other.strip_prefix("NUMPAD"))
                {
                    if rest.len() == 1 {
                        let c = rest.chars().next()?;
                        if c.is_ascii_digit() {
                            return Key::from_vk(0x60 + (c as u32 - '0' as u32));
                        }
                    }
                }
                return None;
            }
        };
        Some(key)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A key plus the exact set of modifiers that must be held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    pub key: Key,
}

impl Chord {
    pub const fn new(key: Key, ctrl: bool, shift: bool, alt: bool, win: bool) -> Self {
        Self {
            ctrl,
            shift,
            alt,
            win,
            key,
        }
    }

    pub const fn plain(key: Key) -> Self {
        Self::new(key, false, false, false, false)
    }

    pub fn modifier_count(&self) -> usize {
        self.ctrl as usize + self.shift as usize + self.alt as usize + self.win as usize
    }

    pub fn has_modifiers(&self) -> bool {
        self.modifier_count() > 0
    }

    /// True if the Win key is part of the chord. Windows reserves most Win
    /// combinations for shell actions; the validator reports those as reserved.
    pub fn uses_win(&self) -> bool {
        self.win
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for (flag, name) in [
            (self.ctrl, "Ctrl"),
            (self.shift, "Shift"),
            (self.alt, "Alt"),
            (self.win, "Win"),
        ] {
            if flag {
                if !first {
                    f.write_str("+")?;
                }
                f.write_str(name)?;
                first = false;
            }
        }
        if !first {
            f.write_str("+")?;
        }
        write!(f, "{}", self.key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChordParseError(pub String);

impl fmt::Display for ChordParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ChordParseError {}

impl FromStr for Chord {
    type Err = ChordParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(ChordParseError("Shortcut is empty".into()));
        }
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut win = false;
        // Consume leading modifier names separated by '+'. Whatever remains is
        // the main key, which may itself contain '+' ("Num+") or be a literal
        // "+" (written as "+" or "Ctrl++").
        let mut rest = trimmed;
        while let Some(pos) = rest.find('+') {
            let head = rest[..pos].trim();
            if head.is_empty() {
                // Leading or doubled '+': the rest is the literal "+" key.
                break;
            }
            let upper = head.to_ascii_uppercase();
            match upper.as_str() {
                "CTRL" | "CONTROL" | "CTL" => ctrl = true,
                "SHIFT" => shift = true,
                "ALT" | "OPTION" | "OPT" => alt = true,
                "WIN" | "SUPER" | "META" | "CMD" | "WINDOWS" => win = true,
                _ => break,
            }
            rest = rest[pos + 1..].trim_start();
        }
        let token = rest.trim();
        if token.is_empty() {
            return Err(ChordParseError(
                "Shortcut needs a main key, not only modifiers".into(),
            ));
        }
        let parsed = if token == "+" {
            Some(Key::NumpadAdd) // "+" is only reachable via the numpad key on Windows scan-code level
        } else {
            Key::parse(token)
        };
        let key = parsed
            .ok_or_else(|| ChordParseError(format!("Unknown key or modifier \"{token}\"")))?;
        Ok(Chord {
            ctrl,
            shift,
            alt,
            win,
            key,
        })
    }
}

impl Serialize for Chord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Chord {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Chord::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// Pressed modifier state as tracked by the hotkey listener.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModifierState {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
}

impl ModifierState {
    pub fn matches(&self, chord: &Chord) -> bool {
        self.ctrl == chord.ctrl
            && self.shift == chord.shift
            && self.alt == chord.alt
            && self.win == chord.win
    }
}

/// Return the modifier flag affected by a Win32 virtual key, if the key is a modifier.
pub fn modifier_for_vk(vk: u32) -> Option<ModifierKind> {
    match vk {
        0x11 | 0xA2 | 0xA3 => Some(ModifierKind::Ctrl),
        0x10 | 0xA0 | 0xA1 => Some(ModifierKind::Shift),
        0x12 | 0xA4 | 0xA5 => Some(ModifierKind::Alt),
        0x5B | 0x5C => Some(ModifierKind::Win),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModifierKind {
    Ctrl,
    Shift,
    Alt,
    Win,
}

impl ModifierState {
    pub fn set(&mut self, kind: ModifierKind, down: bool) {
        match kind {
            ModifierKind::Ctrl => self.ctrl = down,
            ModifierKind::Shift => self.shift = down,
            ModifierKind::Alt => self.alt = down,
            ModifierKind::Win => self.win = down,
        }
    }

    /// Rebuild the modifier state from `GetAsyncKeyState`-style queries. The
    /// closure receives a virtual key and returns whether it is down.
    pub fn from_down_query(mut is_down: impl FnMut(u32) -> bool) -> Self {
        Self {
            ctrl: is_down(0x11),
            shift: is_down(0x10),
            alt: is_down(0x12),
            win: is_down(0x5B) || is_down(0x5C),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_chords() {
        let c: Chord = "ctrl+shift+f1".parse().unwrap();
        assert_eq!(c, Chord::new(Key::F1, true, true, false, false));
        assert_eq!(c.to_string(), "Ctrl+Shift+F1");

        let c: Chord = "Win + Alt + Space".parse().unwrap();
        assert_eq!(c.to_string(), "Alt+Win+Space");

        let c: Chord = "CapsLock".parse().unwrap();
        assert_eq!(c, Chord::plain(Key::CapsLock));

        let c: Chord = "Ctrl+Z".parse().unwrap();
        assert_eq!(c.to_string(), "Ctrl+Z");

        let c: Chord = "Option+Num5".parse().unwrap();
        assert_eq!(c.to_string(), "Alt+Num5");
    }

    #[test]
    fn parses_literal_plus_and_numpad_plus_chords() {
        let plus: Chord = "+".parse().unwrap();
        assert_eq!(plus, Chord::plain(Key::NumpadAdd));
        let ctrl_plus: Chord = "Ctrl++".parse().unwrap();
        assert_eq!(
            ctrl_plus,
            Chord::new(Key::NumpadAdd, true, false, false, false)
        );
        assert_eq!(ctrl_plus.to_string(), "Ctrl+Num+");
        // Canonical formatting must round-trip back to the same chord.
        assert_eq!(ctrl_plus.to_string().parse::<Chord>().unwrap(), ctrl_plus);
        let num_plus: Chord = "Ctrl+Num+".parse().unwrap();
        assert_eq!(num_plus, ctrl_plus);
        let shift_plus: Chord = "Ctrl+Shift++".parse().unwrap();
        assert_eq!(
            shift_plus,
            Chord::new(Key::NumpadAdd, true, true, false, false)
        );
        assert_eq!(plus.to_string().parse::<Chord>().unwrap(), plus);
        for raw in ["Ctrl+", "Ctrl+++", "Num++", "Ctrl+A+B"] {
            assert!(raw.parse::<Chord>().is_err(), "{raw} must be rejected");
        }
    }

    #[test]
    fn rejects_invalid_chords() {
        assert!("".parse::<Chord>().is_err());
        assert!("Ctrl+Shift".parse::<Chord>().is_err());
        assert!("Ctrl+A+B".parse::<Chord>().is_err());
        assert!("Ctrl+Nope".parse::<Chord>().is_err());
        assert!("F25".parse::<Chord>().is_err());
    }

    #[test]
    fn round_trips_through_serde_json() {
        let c = Chord::new(Key::F1, true, true, false, false);
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(json, "\"Ctrl+Shift+F1\"");
        let back: Chord = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn vk_round_trip_for_every_bound_key() {
        let keys = [
            Key::F1,
            Key::F12,
            Key::F24,
            Key::A,
            Key::Z,
            Key::Num0,
            Key::Num9,
            Key::Space,
            Key::CapsLock,
            Key::Escape,
            Key::Delete,
            Key::Backquote,
            Key::NumpadDivide,
            Key::NumpadDecimal,
            Key::PrintScreen,
            Key::Pause,
        ];
        for k in keys {
            assert_eq!(Key::from_vk(k.vk()), Some(k), "round trip failed for {k:?}");
            assert_eq!(
                k.name().parse::<Chord>().unwrap().key,
                k,
                "name round trip failed for {k:?}"
            );
        }
    }

    #[test]
    fn modifier_matching_is_exact() {
        let chord = Chord::new(Key::F1, true, false, false, false);
        let state = ModifierState {
            ctrl: true,
            shift: true,
            alt: false,
            win: false,
        };
        assert!(
            !state.matches(&chord),
            "extra Shift must not trigger Ctrl+F1"
        );
        let state = ModifierState {
            ctrl: true,
            shift: false,
            alt: false,
            win: false,
        };
        assert!(state.matches(&chord));
    }

    #[test]
    fn global_safety_classification() {
        assert!(Key::F1.is_safe_global_alone());
        assert!(Key::CapsLock.is_safe_global_alone());
        assert!(!Key::A.is_safe_global_alone());
        assert!(!Key::Space.is_safe_global_alone());
        assert!(!Key::Num1.is_safe_global_alone());
    }

    #[test]
    fn modifier_mapping_covers_left_and_right_variants() {
        assert_eq!(modifier_for_vk(0xA2), Some(ModifierKind::Ctrl));
        assert_eq!(modifier_for_vk(0xA3), Some(ModifierKind::Ctrl));
        assert_eq!(modifier_for_vk(0xA0), Some(ModifierKind::Shift));
        assert_eq!(modifier_for_vk(0xA5), Some(ModifierKind::Alt));
        assert_eq!(modifier_for_vk(0x5C), Some(ModifierKind::Win));
        assert_eq!(modifier_for_vk(0x41), None);
    }
}
