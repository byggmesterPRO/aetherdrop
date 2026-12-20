use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseButtonShortcut {
    MiddleClick,
    Mouse4,
    Mouse5,
}

/// Parsed keyboard or mouse shortcut (e.g. `Ctrl+Alt+Space`, `F13`, `Mouse4`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyCombo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
    pub mouse: Option<MouseButtonShortcut>,
}

impl KeyCombo {
    pub fn parse(raw: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut win = false;
        let mut key_token: Option<&str> = None;

        for part in raw.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            match part.to_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                "win" | "super" => win = true,
                _ => key_token = Some(part),
            }
        }

        let token = key_token?;
        let lower = token.to_lowercase();
        let mouse = match lower.as_str() {
            "middleclick" | "mbutton" => Some(MouseButtonShortcut::MiddleClick),
            "mouse4" | "xbutton1" => Some(MouseButtonShortcut::Mouse4),
            "mouse5" | "xbutton2" => Some(MouseButtonShortcut::Mouse5),
            _ => None,
        };
        if mouse.is_some() {
            return Some(Self {
                ctrl,
                alt,
                shift,
                win,
                vk: 0,
                mouse,
            });
        }

        let vk = parse_vk(&lower)?;
        // F13..F24 are allowed without Ctrl/Alt; other keys need at least Ctrl, Alt, or Win
        let is_high_fn = (0x7C..=0x87).contains(&vk);
        if !is_high_fn && !ctrl && !alt && !win {
            return None;
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            win,
            vk,
            mouse: None,
        })
    }

    /// Win32 `RegisterHotKey` modifier flags (`MOD_ALT=1, MOD_CONTROL=2, MOD_SHIFT=4, MOD_WIN=8, MOD_NOREPEAT=0x4000`).
    pub fn win32_modifiers(&self) -> u32 {
        let mut m = 0x4000u32; // MOD_NOREPEAT
        if self.alt { m |= 0x0001; }
        if self.ctrl { m |= 0x0002; }
        if self.shift { m |= 0x0004; }
        if self.win { m |= 0x0008; }
        m
    }

    pub fn format(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl { parts.push("Ctrl".to_string()); }
        if self.alt { parts.push("Alt".to_string()); }
        if self.shift { parts.push("Shift".to_string()); }
        if self.win { parts.push("Win".to_string()); }
        if let Some(m) = self.mouse {
            parts.push(match m {
                MouseButtonShortcut::MiddleClick => "MiddleClick".to_string(),
                MouseButtonShortcut::Mouse4 => "Mouse4".to_string(),
                MouseButtonShortcut::Mouse5 => "Mouse5".to_string(),
            });
        } else {
            parts.push(format_vk(self.vk));
        }
        parts.join("+")
    }
}

fn parse_vk(lower: &str) -> Option<u32> {
    if lower == "space" {
        return Some(0x20);
    }
    if lower == "tab" { return Some(0x09); }
    if lower == "enter" || lower == "return" { return Some(0x0D); }
    if lower == "esc" || lower == "escape" { return Some(0x1B); }
    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some((b - b'a' + b'A') as u32);
        }
        if b.is_ascii_digit() {
            return Some(b as u32);
        }
    }
    if let Some(num) = lower.strip_prefix('f') {
        if let Ok(n) = num.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }
    None
}

fn format_vk(vk: u32) -> String {
    match vk {
        0x20 => "Space".to_string(),
        0x09 => "Tab".to_string(),
        0x0D => "Enter".to_string(),
        0x1B => "Esc".to_string(),
        0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        _ => format!("0x{vk:02X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keyboard_and_mouse_combos() {
        let space = KeyCombo::parse("Ctrl+Alt+Space").unwrap();
        assert_eq!(space.vk, 0x20);
        assert!(space.ctrl && space.alt && !space.shift);
        assert_eq!(space.format(), "Ctrl+Alt+Space");

        let m4 = KeyCombo::parse("Mouse4").unwrap();
        assert_eq!(m4.mouse, Some(MouseButtonShortcut::Mouse4));
        assert_eq!(m4.format(), "Mouse4");

        let f13 = KeyCombo::parse("F13").unwrap();
        assert_eq!(f13.vk, 0x7C);
    }
}
