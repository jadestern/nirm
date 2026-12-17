use crate::state::NirmState;
use smithay::backend::input::KeyState;
use smithay::desktop::Window;
use smithay::input::keyboard::{FilterResult, Keycode};
use smithay::utils::{Clock, Monotonic, SERIAL_COUNTER};

// US evdev key positions, matching the nested seat's default xkb layout.
fn character(c: char) -> Option<(u32, bool)> {
    for (base, plain, shifted) in [
        (2, "1234567890-=", "!@#$%^&*()_+"),
        (16, "qwertyuiop[]", "QWERTYUIOP{}"),
        (30, "asdfghjkl;'\x60", "ASDFGHJKL:\"~"),
        (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
        (57, " ", " "),
    ] {
        if let Some(n) = plain.find(c) {
            return Some((base + n as u32, false));
        }
        if let Some(n) = shifted.find(c) {
            return Some((base + n as u32, true));
        }
    }
    None
}

fn chord(keys: &str) -> Option<Vec<u32>> {
    let lower = keys.to_ascii_lowercase();
    let mut parts = lower.split('+');
    let key = parts.next_back()?;
    let mut codes = Vec::new();
    for modifier in parts {
        let code = match modifier {
            "ctrl" => 29,
            "alt" => 56,
            "shift" => 42,
            "super" => 125,
            _ => return None,
        };
        if codes.contains(&code) {
            return None;
        }
        codes.push(code);
    }
    let code = match key {
        "esc" | "escape" => 1,
        "backspace" => 14,
        "tab" => 15,
        "enter" | "return" => 28,
        "space" => 57,
        "home" => 102,
        "up" => 103,
        "pageup" => 104,
        "left" => 105,
        "right" => 106,
        "end" => 107,
        "down" => 108,
        "pagedown" => 109,
        "insert" => 110,
        "delete" => 111,
        "f11" => 87,
        "f12" => 88,
        s if s.len() == 1 => {
            let (code, shift) = character(s.chars().next()?)?;
            if shift && !codes.contains(&42) {
                codes.push(42)
            }
            code
        }
        s if s.starts_with('f') => {
            let n = s[1..].parse::<u32>().ok()?;
            if !(1..=10).contains(&n) {
                return None;
            }
            58 + n
        }
        _ => return None,
    };
    codes.push(code);
    Some(codes)
}

impl NirmState {
    pub fn send_keys(
        &mut self,
        window: &Window,
        value: &str,
        text: bool,
    ) -> Result<(), &'static str> {
        let keyboard = self.seat.get_keyboard().ok_or("No keyboard")?;
        let surface = window.toplevel().ok_or("Missing surface")?.wl_surface();
        if keyboard.current_focus().as_ref() != Some(surface) || !self.seat_idle() {
            return Err("Focus target first or release held keys");
        }
        if value.is_empty() || value.chars().any(char::is_control) || value.chars().count() > 256 {
            return Err("Invalid text or key");
        }
        if text && self.text.send(surface, value) {
            self.revision += 1;
            return Ok(());
        }
        let sequence = if text {
            if keyboard.modifier_state().caps_lock {
                return Err("Caps lock active");
            }
            value
                .chars()
                .map(|c| {
                    let (code, shift) =
                        character(c).ok_or("App needs text-input-v3 for Unicode")?;
                    Ok(if shift { vec![42, code] } else { vec![code] })
                })
                .collect::<Result<Vec<_>, &str>>()?
        } else {
            vec![chord(value).ok_or("Unknown key chord")?]
        };
        let clock = Clock::<Monotonic>::new();
        for codes in sequence {
            for (key, state) in codes
                .iter()
                .map(|k| (k, KeyState::Pressed))
                .chain(codes.iter().rev().map(|k| (k, KeyState::Released)))
            {
                keyboard.input::<(), _>(
                    self,
                    Keycode::new(*key + 8),
                    state,
                    SERIAL_COUNTER.next_serial(),
                    clock.now().as_millis(),
                    |_, _, _| FilterResult::Forward,
                );
            }
        }
        self.revision += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chord_validation() {
        assert_eq!(chord("Ctrl+Shift+v"), Some(vec![29, 42, 47]));
        assert_eq!(chord("F11"), Some(vec![87]));
        assert_eq!(character('!'), Some((2, true)));
        for key in ["ctrl+ctrl+v", "enter+tab", "ctrl+", "f20", "x\n"] {
            assert!(chord(key).is_none())
        }
    }
}
