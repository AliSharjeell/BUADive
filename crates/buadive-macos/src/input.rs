//! Synthetic mouse and keyboard events.
use crate::cf::{CFTypeRef, Cf};
use crate::{CGPoint, require_accessibility};
use anyhow::{Result, anyhow, bail};
use std::time::Duration;

pub const SHIFT: u64 = 0x2_0000;
pub const CONTROL: u64 = 0x4_0000;
pub const OPTION: u64 = 0x8_0000;
pub const COMMAND: u64 = 0x10_0000;
const NUMERIC_PAD: u64 = 0x20_0000;
const FUNCTION: u64 = 0x80_0000;

pub const KEY_RETURN: u16 = 36;
pub const KEY_TAB: u16 = 48;
pub const KEY_ESCAPE: u16 = 53;

const HID_TAP: u32 = 0;
const HID_STATE: i32 = 1;
const CLICK_STATE: u32 = 1;
const SCROLL_LINES: u32 = 1;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: CFTypeRef) -> CFTypeRef;
    fn CGEventGetLocation(event: CFTypeRef) -> CGPoint;
    fn CGEventCreateMouseEvent(source: CFTypeRef, kind: u32, at: CGPoint, button: u32) -> CFTypeRef;
    fn CGEventCreateKeyboardEvent(source: CFTypeRef, key: u16, down: bool) -> CFTypeRef;
    fn CGEventCreateScrollWheelEvent2(source: CFTypeRef, unit: u32, wheels: u32, y: i32, x: i32, z: i32) -> CFTypeRef;
    fn CGEventKeyboardSetUnicodeString(event: CFTypeRef, len: usize, chars: *const u16);
    fn CGEventSetFlags(event: CFTypeRef, flags: u64);
    fn CGEventSetIntegerValueField(event: CFTypeRef, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: CFTypeRef);
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGWarpMouseCursorPosition(p: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u8) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Move,
    Down,
    Drag,
    Up,
}

fn event(raw: CFTypeRef) -> Result<Cf> {
    unsafe { Cf::owned(raw) }.ok_or_else(|| anyhow!("macOS could not create an input event"))
}

pub fn mouse(phase: Phase, button: Button, at: CGPoint, flags: u64, clicks: i64) -> Result<()> {
    require_accessibility()?;
    let kind = match (phase, button) {
        (Phase::Move, _) => 5,
        (Phase::Down, Button::Left) => 1,
        (Phase::Up, Button::Left) => 2,
        (Phase::Drag, Button::Left) => 6,
        (Phase::Down, Button::Right) => 3,
        (Phase::Up, Button::Right) => 4,
        (Phase::Drag, Button::Right) => 7,
        (Phase::Down, Button::Middle) => 25,
        (Phase::Up, Button::Middle) => 26,
        (Phase::Drag, Button::Middle) => 27,
    };
    unsafe {
        let e = event(CGEventCreateMouseEvent(std::ptr::null(), kind, at, button as u32))?;
        CGEventSetFlags(e.as_ptr(), flags);
        if clicks > 0 {
            CGEventSetIntegerValueField(e.as_ptr(), CLICK_STATE, clicks);
        }
        CGEventPost(HID_TAP, e.as_ptr());
    }
    Ok(())
}

/// Positive `dy` scrolls up, positive `dx` scrolls left, in lines.
pub fn scroll(dy: i32, dx: i32) -> Result<()> {
    require_accessibility()?;
    unsafe {
        let e = event(CGEventCreateScrollWheelEvent2(std::ptr::null(), SCROLL_LINES, 2, dy, dx, 0))?;
        CGEventPost(HID_TAP, e.as_ptr());
    }
    Ok(())
}

pub fn cursor_position() -> Option<CGPoint> {
    unsafe { Cf::owned(CGEventCreate(std::ptr::null())).map(|e| CGEventGetLocation(e.as_ptr())) }
}

pub fn warp_cursor(p: CGPoint) {
    unsafe {
        CGWarpMouseCursorPosition(p);
        // A warp otherwise freezes the physical mouse for a quarter second.
        CGAssociateMouseAndMouseCursorPosition(1);
    }
}

pub fn key(code: u16, down: bool, flags: u64) -> Result<()> {
    require_accessibility()?;
    let extra = match code {
        123..=126 => NUMERIC_PAD | FUNCTION,
        114..=117 | 119 | 121 => FUNCTION,
        _ => 0,
    };
    unsafe {
        let e = event(CGEventCreateKeyboardEvent(std::ptr::null(), code, down))?;
        CGEventSetFlags(e.as_ptr(), flags | extra);
        CGEventPost(HID_TAP, e.as_ptr());
    }
    Ok(())
}

pub fn tap(code: u16, flags: u64) -> Result<()> {
    key(code, true, flags)?;
    std::thread::sleep(Duration::from_millis(10));
    key(code, false, flags)
}

/// Types one character independent of the keyboard layout.
pub fn type_char(ch: char) -> Result<()> {
    require_accessibility()?;
    let mut buf = [0u16; 2];
    let units = ch.encode_utf16(&mut buf);
    for down in [true, false] {
        unsafe {
            let e = event(CGEventCreateKeyboardEvent(std::ptr::null(), 0, down))?;
            CGEventSetFlags(e.as_ptr(), 0);
            CGEventKeyboardSetUnicodeString(e.as_ptr(), units.len(), units.as_ptr());
            CGEventPost(HID_TAP, e.as_ptr());
        }
    }
    Ok(())
}

pub fn escape_down() -> bool {
    unsafe { CGEventSourceKeyState(HID_STATE, KEY_ESCAPE) }
}

/// The letter, digit, function key or Space held right now, named as in a shortcut.
pub fn shortcut_key_down() -> Option<String> {
    let letters = (b'a'..=b'z').chain(b'0'..=b'9').map(|b| (b as char).to_string());
    let functions = (1..=11).map(|n| format!("f{n}"));
    letters.chain(functions).chain(["space".to_string()]).find_map(|name| {
        let (code, _) = key_code(&name)?;
        let shown = if name == "space" { "Space".into() } else { name.to_ascii_uppercase() };
        unsafe { CGEventSourceKeyState(HID_STATE, code) }.then_some(shown)
    })
}

/// Parses `"cmd+shift+["`, `"enter"` or `"cmd++"` into a key code and modifier flags.
pub fn parse_combo(combo: &str) -> Result<(Option<u16>, u64)> {
    let low = combo.trim().to_ascii_lowercase();
    if low.is_empty() {
        bail!("empty hotkey");
    }
    let (rest, plus) = match low.strip_suffix("++") {
        Some(rest) => (rest, true),
        None if low == "+" => ("", true),
        None => (low.as_str(), false),
    };
    let mut parts: Vec<&str> = rest.split('+').map(str::trim).filter(|s| !s.is_empty()).collect();
    if plus {
        parts.push("+");
    }
    let (mut code, mut flags) = (None, 0);
    for part in parts {
        match part {
            "cmd" | "command" | "win" | "super" | "meta" | "lwin" => flags |= COMMAND,
            "ctrl" | "control" => flags |= CONTROL,
            "alt" | "option" | "opt" | "menu" => flags |= OPTION,
            "shift" => flags |= SHIFT,
            key => {
                let (k, extra) = key_code(key).ok_or_else(|| anyhow!("unknown key '{key}'"))?;
                if code.replace(k).is_some() {
                    bail!("hotkey '{combo}' has more than one main key");
                }
                flags |= extra;
            }
        }
    }
    Ok((code, flags))
}

/// Virtual key codes name physical positions on the US ANSI layout.
fn key_code(key: &str) -> Option<(u16, u64)> {
    const LETTERS: [u16; 26] = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6,
    ];
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    const KEYPAD: [u16; 10] = [82, 83, 84, 85, 86, 87, 88, 89, 91, 92];
    const FUNCTION_KEYS: [u16; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
    if let [b] = key.as_bytes() {
        if b.is_ascii_lowercase() {
            return Some((LETTERS[(b - b'a') as usize], 0));
        }
        if b.is_ascii_digit() {
            return Some((DIGITS[(b - b'0') as usize], 0));
        }
    }
    let number = |prefix: &str| key.strip_prefix(prefix).and_then(|n| n.parse::<usize>().ok());
    if let Some(n) = number("f").filter(|n| (1..=12).contains(n)) {
        return Some((FUNCTION_KEYS[n - 1], 0));
    }
    if let Some(n) = number("numpad").or_else(|| number("num")).filter(|n| *n < 10) {
        return Some((KEYPAD[n], 0));
    }
    let code = match key {
        "enter" | "return" => KEY_RETURN,
        "tab" => KEY_TAB,
        "esc" | "escape" => KEY_ESCAPE,
        "space" => 49,
        "backspace" | "bksp" => 51,
        "del" | "delete" => 117,
        "ins" | "insert" => 114,
        "home" => 115,
        "end" => 119,
        "pageup" | "pgup" => 116,
        "pagedown" | "pgdn" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "[" | "lbracket" | "bracketleft" => 33,
        "]" | "rbracket" | "bracketright" => 30,
        "-" | "minus" | "hyphen" => 27,
        "=" | "equal" | "equals" => 24,
        "," | "comma" => 43,
        "." | "period" | "dot" => 47,
        "/" | "slash" => 44,
        ";" | "semicolon" => 41,
        "'" | "quote" | "apostrophe" => 39,
        "\\" | "backslash" => 42,
        "`" | "backtick" | "grave" => 50,
        "+" | "plus" => return Some((24, SHIFT)),
        "~" | "tilde" => return Some((50, SHIFT)),
        "numpad+" | "numpadadd" | "add" => 69,
        "numpad-" | "numpadsubtract" | "subtract" => 78,
        "numpad*" | "numpadmultiply" | "multiply" => 67,
        "numpad/" | "numpaddivide" | "divide" => 75,
        "numpad." | "numpaddecimal" | "decimal" => 65,
        _ => return None,
    };
    Some((code, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mac_and_windows_style_combos() {
        assert_eq!(parse_combo("cmd+a").unwrap(), (Some(0), COMMAND));
        assert_eq!(parse_combo("Cmd+Shift+[").unwrap(), (Some(33), COMMAND | SHIFT));
        assert_eq!(parse_combo("cmd++").unwrap(), (Some(24), COMMAND | SHIFT));
        assert_eq!(parse_combo("+").unwrap(), (Some(24), SHIFT));
        assert_eq!(parse_combo("win+space").unwrap(), (Some(49), COMMAND));
        assert_eq!(parse_combo("option+left").unwrap(), (Some(123), OPTION));
        assert_eq!(parse_combo("f12").unwrap(), (Some(111), 0));
        assert_eq!(parse_combo("numpad7").unwrap(), (Some(89), 0));
        assert_eq!(parse_combo("shift").unwrap(), (None, SHIFT));
        assert!(parse_combo("").is_err());
        assert!(parse_combo("cmd+a+b").is_err());
        assert!(parse_combo("cmd+nope").is_err());
    }
}
