use crate::types::KeymapError;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };
    pub const CTRL: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
        meta: false,
    };
    pub const ALT: Self = Self {
        ctrl: false,
        alt: true,
        shift: false,
        meta: false,
    };
    pub const SHIFT: Self = Self {
        ctrl: false,
        alt: false,
        shift: true,
        meta: false,
    };
    pub const META: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: true,
    };

    pub fn has_non_shift(self) -> bool {
        self.ctrl || self.alt || self.meta
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyCode {
    Char(char),
    Escape,
    Enter,
    Tab,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyEvent {
    pub code: KeyCode,
    pub modifiers: Modifiers,
}

impl KeyEvent {
    pub fn new(code: KeyCode, modifiers: Modifiers) -> Self {
        Self { code, modifiers }.normalized()
    }

    pub fn char(ch: char) -> Self {
        Self::new(KeyCode::Char(ch), Modifiers::NONE)
    }

    pub fn ctrl(ch: char) -> Self {
        Self::new(KeyCode::Char(ch), Modifiers::CTRL)
    }

    pub fn alt(ch: char) -> Self {
        Self::new(KeyCode::Char(ch), Modifiers::ALT)
    }

    pub fn meta(ch: char) -> Self {
        Self::new(KeyCode::Char(ch), Modifiers::META)
    }

    pub fn normalized(self) -> Self {
        let mut modifiers = self.modifiers;
        let code = match self.code {
            KeyCode::Char(' ') if !modifiers.has_non_shift() && !modifiers.shift => KeyCode::Space,
            KeyCode::Char(' ') => KeyCode::Space,
            KeyCode::Char(c) if !modifiers.has_non_shift() => {
                if !c.is_ascii_lowercase() {
                    modifiers.shift = false;
                }
                KeyCode::Char(c)
            }
            KeyCode::Char(c) => {
                if c.is_ascii_uppercase() {
                    modifiers.shift = true;
                    KeyCode::Char(c.to_ascii_lowercase())
                } else {
                    KeyCode::Char(c)
                }
            }
            other => other,
        };
        Self { code, modifiers }
    }

    pub fn is_escape_or_ctrl_bracket(self) -> bool {
        let norm = self.normalized();
        (norm.code == KeyCode::Escape && !norm.modifiers.has_non_shift())
            || (norm.code == KeyCode::Char('[')
                && norm.modifiers.ctrl
                && !norm.modifiers.alt
                && !norm.modifiers.meta
                && !norm.modifiers.shift)
    }
}

impl fmt::Display for KeyEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.modifiers.alt {
            f.write_str("Alt+")?;
        }
        if self.modifiers.meta {
            f.write_str("Cmd+")?;
        }
        if self.modifiers.shift {
            f.write_str("Shift+")?;
        }
        match self.code {
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::Escape => f.write_str("Esc"),
            KeyCode::Enter => f.write_str("Enter"),
            KeyCode::Tab => f.write_str("Tab"),
            KeyCode::Backspace => f.write_str("Backspace"),
            KeyCode::Delete => f.write_str("Delete"),
            KeyCode::Space => f.write_str("Space"),
            KeyCode::Up => f.write_str("Up"),
            KeyCode::Down => f.write_str("Down"),
            KeyCode::Left => f.write_str("Left"),
            KeyCode::Right => f.write_str("Right"),
            KeyCode::Home => f.write_str("Home"),
            KeyCode::End => f.write_str("End"),
            KeyCode::PageUp => f.write_str("PageUp"),
            KeyCode::PageDown => f.write_str("PageDown"),
            KeyCode::F(n) => write!(f, "F{n}"),
        }
    }
}

fn parse_key_code(token: &str) -> Result<KeyCode, KeymapError> {
    if token.chars().count() == 1 {
        let ch = token.chars().next().expect("single char");
        return Ok(if ch == ' ' {
            KeyCode::Space
        } else {
            KeyCode::Char(ch)
        });
    }
    match token.to_ascii_lowercase().as_str() {
        "esc" | "escape" => Ok(KeyCode::Escape),
        "enter" | "return" | "cr" => Ok(KeyCode::Enter),
        "tab" => Ok(KeyCode::Tab),
        "bs" | "backspace" => Ok(KeyCode::Backspace),
        "del" | "delete" => Ok(KeyCode::Delete),
        "space" | "spc" => Ok(KeyCode::Space),
        "up" => Ok(KeyCode::Up),
        "down" => Ok(KeyCode::Down),
        "left" => Ok(KeyCode::Left),
        "right" => Ok(KeyCode::Right),
        "home" => Ok(KeyCode::Home),
        "end" => Ok(KeyCode::End),
        "pageup" | "pgup" => Ok(KeyCode::PageUp),
        "pagedown" | "pgdn" => Ok(KeyCode::PageDown),
        lower if lower.starts_with('f') => {
            let num: u8 = lower[1..]
                .parse()
                .map_err(|_| KeymapError::InvalidKeySequence(token.to_owned()))?;
            if (1..=24).contains(&num) {
                Ok(KeyCode::F(num))
            } else {
                Err(KeymapError::InvalidKeySequence(token.to_owned()))
            }
        }
        _ => Err(KeymapError::InvalidKeySequence(token.to_owned())),
    }
}

pub fn parse_chord(raw: &str) -> Result<KeyEvent, KeymapError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(KeymapError::InvalidKeySequence(raw.to_owned()));
    }
    let unwrapped = if trimmed.len() >= 3 && trimmed.starts_with('<') && trimmed.ends_with('>') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };

    if unwrapped == "+" || unwrapped == "-" {
        return Ok(KeyEvent::char(
            unwrapped.chars().next().expect("single symbol"),
        ));
    }

    let mut modifiers = Modifiers::NONE;
    let mut rest = unwrapped;
    loop {
        if let Some(next) = rest
            .strip_prefix("Ctrl+")
            .or_else(|| rest.strip_prefix("ctrl+"))
        {
            modifiers.ctrl = true;
            rest = next;
        } else if let Some(next) = rest
            .strip_prefix("Control+")
            .or_else(|| rest.strip_prefix("control+"))
        {
            modifiers.ctrl = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("C-").or_else(|| rest.strip_prefix("c-")) {
            modifiers.ctrl = true;
            rest = next;
        } else if let Some(next) = rest
            .strip_prefix("Alt+")
            .or_else(|| rest.strip_prefix("alt+"))
        {
            modifiers.alt = true;
            rest = next;
        } else if let Some(next) = rest
            .strip_prefix("Opt+")
            .or_else(|| rest.strip_prefix("opt+"))
        {
            modifiers.alt = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("M-").or_else(|| rest.strip_prefix("m-")) {
            modifiers.alt = true;
            rest = next;
        } else if let Some(next) = rest
            .strip_prefix("Cmd+")
            .or_else(|| rest.strip_prefix("cmd+"))
        {
            modifiers.meta = true;
            rest = next;
        } else if let Some(next) = rest
            .strip_prefix("Super+")
            .or_else(|| rest.strip_prefix("super+"))
        {
            modifiers.meta = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("D-").or_else(|| rest.strip_prefix("d-")) {
            modifiers.meta = true;
            rest = next;
        } else if let Some(next) = rest
            .strip_prefix("Shift+")
            .or_else(|| rest.strip_prefix("shift+"))
        {
            modifiers.shift = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("S-").or_else(|| rest.strip_prefix("s-")) {
            modifiers.shift = true;
            rest = next;
        } else {
            break;
        }
    }

    if rest.is_empty() {
        return Err(KeymapError::InvalidKeySequence(raw.to_owned()));
    }

    let code = parse_key_code(rest)?;
    Ok(KeyEvent::new(code, modifiers))
}

pub fn parse_sequence(raw: &str) -> Result<Vec<KeyEvent>, KeymapError> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(KeymapError::InvalidKeySequence(raw.to_owned()));
    }
    let mut seq = Vec::with_capacity(tokens.len());
    for token in tokens {
        seq.push(parse_chord(token)?);
    }
    Ok(seq)
}
