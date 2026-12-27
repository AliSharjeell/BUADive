//! Mouse and keyboard events through Quartz.

use crate::keys::Combo;
use anyhow::{Result, anyhow};
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use std::{thread::sleep, time::Duration};

const RETURN: u16 = 36;

fn source() -> Result<CGEventSource> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|_| anyhow!("could not create an event source"))
}

fn post(event: CGEvent) {
    event.post(CGEventTapLocation::HID);
    sleep(Duration::from_millis(8));
}

fn mouse(kind: CGEventType, at: CGPoint, button: CGMouseButton) -> Result<CGEvent> {
    let event = CGEvent::new_mouse_event(source()?, kind, at, button)
        .map_err(|_| anyhow!("could not create a mouse event"))?;
    // Otherwise a click right after cmd+something can arrive as a cmd-click.
    event.set_flags(CGEventFlags::CGEventFlagNull);
    Ok(event)
}

pub fn click(x: f64, y: f64, right: bool, count: i64) -> Result<()> {
    let at = CGPoint::new(x, y);
    let (down, up, button) = if right {
        (CGEventType::RightMouseDown, CGEventType::RightMouseUp, CGMouseButton::Right)
    } else {
        (CGEventType::LeftMouseDown, CGEventType::LeftMouseUp, CGMouseButton::Left)
    };
    post(mouse(CGEventType::MouseMoved, at, button)?);
    // Apps can drop a press that arrives together with the pointer move.
    sleep(Duration::from_millis(60));
    for state in 1..=count {
        for kind in [down, up] {
            let event = mouse(kind, at, button)?;
            event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, state);
            post(event);
            sleep(Duration::from_millis(30));
        }
    }
    Ok(())
}

fn key(code: u16, down: bool, flags: CGEventFlags, text: Option<&str>) -> Result<()> {
    let event = CGEvent::new_keyboard_event(source()?, code, down)
        .map_err(|_| anyhow!("could not create a key event"))?;
    event.set_flags(flags);
    if let Some(text) = text {
        event.set_string(text);
    }
    post(event);
    Ok(())
}

pub fn press(combo: Combo) -> Result<()> {
    let mut flags = CGEventFlags::CGEventFlagNull;
    for (on, flag) in [
        (combo.command, CGEventFlags::CGEventFlagCommand),
        (combo.shift, CGEventFlags::CGEventFlagShift),
        (combo.option, CGEventFlags::CGEventFlagAlternate),
        (combo.control, CGEventFlags::CGEventFlagControl),
    ] {
        if on {
            flags |= flag;
        }
    }
    key(combo.code, true, flags, None)?;
    key(combo.code, false, flags, None)
}

/// A key event carries at most 20 UTF-16 units; never split a character.
fn chunks(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut units = 0;
    for ch in line.chars() {
        if out.is_empty() || units + ch.len_utf16() > 20 {
            out.push(String::new());
            units = 0;
        }
        units += ch.len_utf16();
        out.last_mut().expect("pushed above").push(ch);
    }
    out
}

/// Line breaks are sent as Shift+Return so chat boxes and mail do not submit.
pub fn type_text(text: &str) -> Result<()> {
    let none = CGEventFlags::CGEventFlagNull;
    for (index, line) in text.replace("\r\n", "\n").split('\n').enumerate() {
        if index > 0 {
            press(Combo { code: RETURN, shift: true, ..Combo::default() })?;
        }
        for chunk in chunks(line) {
            key(0, true, none, Some(&chunk))?;
            key(0, false, none, Some(&chunk))?;
        }
    }
    Ok(())
}

/// Press at the first point, move through the rest, release at the last.
pub fn drag(points: &[(f64, f64)]) -> Result<()> {
    let (Some(&first), Some(&last)) = (points.first(), points.last()) else {
        return Ok(());
    };
    let left = CGMouseButton::Left;
    let at = |p: (f64, f64)| CGPoint::new(p.0, p.1);
    post(mouse(CGEventType::MouseMoved, at(first), left)?);
    sleep(Duration::from_millis(60));
    post(mouse(CGEventType::LeftMouseDown, at(first), left)?);
    sleep(Duration::from_millis(60));
    let mut from = first;
    let result = (|| -> Result<()> {
        for &to in &points[1..] {
            let steps = ((to.0 - from.0).hypot(to.1 - from.1) / 8.0).ceil().max(1.0);
            for i in 1..=steps as u32 {
                let t = f64::from(i) / steps;
                let p = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                post(mouse(CGEventType::LeftMouseDragged, at(p), left)?);
            }
            from = to;
        }
        Ok(())
    })();
    // Always release, so a failure cannot leave the button held down.
    post(mouse(CGEventType::LeftMouseUp, at(last), left)?);
    result
}

pub fn scroll(x: f64, y: f64, amount: i32) -> Result<()> {
    post(mouse(CGEventType::MouseMoved, CGPoint::new(x, y), CGMouseButton::Left)?);
    let event = CGEvent::new_scroll_event(source()?, ScrollEventUnit::PIXEL, 1, -amount, 0, 0)
        .map_err(|_| anyhow!("could not create a scroll event"))?;
    event.set_flags(CGEventFlags::CGEventFlagNull);
    post(event);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::chunks;

    #[test]
    fn chunks_respect_utf16_limit_and_keep_characters_whole() {
        let text = "a".repeat(19) + "😀" + &"b".repeat(30);
        let parts = chunks(&text);
        assert_eq!(parts.concat(), text);
        assert!(parts.iter().all(|p| p.encode_utf16().count() <= 20));
        assert!(chunks("").is_empty());
    }
}
