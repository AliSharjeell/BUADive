//! Key combination parsing into macOS virtual key codes.

use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Combo {
    pub code: u16,
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

pub fn parse(text: &str) -> Result<Combo> {
    let mut combo = Combo::default();
    let parts: Vec<String> = text.split('+').map(|p| p.trim().to_ascii_lowercase()).collect();
    let (key, modifiers) = parts.split_last().expect("split yields at least one part");
    for modifier in modifiers {
        match modifier.as_str() {
            "cmd" | "command" | "meta" => combo.command = true,
            "shift" => combo.shift = true,
            "alt" | "option" | "opt" => combo.option = true,
            "ctrl" | "control" => combo.control = true,
            other => bail!("unknown modifier '{other}'"),
        }
    }
    combo.code = key_code(key)?;
    Ok(combo)
}

/// ANSI (US) layout key codes.
fn key_code(key: &str) -> Result<u16> {
    Ok(match key {
        "a" => 0, "s" => 1, "d" => 2, "f" => 3, "h" => 4, "g" => 5, "z" => 6, "x" => 7,
        "c" => 8, "v" => 9, "b" => 11, "q" => 12, "w" => 13, "e" => 14, "r" => 15,
        "y" => 16, "t" => 17, "1" => 18, "2" => 19, "3" => 20, "4" => 21, "6" => 22,
        "5" => 23, "9" => 25, "7" => 26, "8" => 28, "0" => 29, "o" => 31, "u" => 32,
        "i" => 34, "p" => 35, "l" => 37, "j" => 38, "k" => 40, "n" => 45, "m" => 46,
        "enter" | "return" => 36,
        "tab" => 48,
        "space" => 49,
        "backspace" | "delete" => 51,
        "esc" | "escape" => 53,
        "home" => 115,
        "pageup" => 116,
        "forwarddelete" => 117,
        "end" => 119,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        other => bail!("unknown key '{other}'"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifiers_and_key() {
        let combo = parse("Cmd+Shift+T").unwrap();
        assert_eq!(combo, Combo { code: 17, command: true, shift: true, ..Combo::default() });
        assert_eq!(parse("enter").unwrap().code, 36);
    }

    #[test]
    fn rejects_unknown_parts() {
        assert!(parse("hyper+a").is_err());
        assert!(parse("cmd+").is_err());
        assert!(parse("").is_err());
    }
}
