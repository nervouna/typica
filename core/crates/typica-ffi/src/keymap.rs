use std::sync::{Arc, Mutex};

use typica_keymap::{
    CommandRegistry, ImeSignal, KeyCode, KeyEvent, KeyResolution, KeymapEngine, KeymapMode,
    Modifiers, VimMode,
};

use crate::error::FfiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiKeymapMode {
    Default,
    Vim,
    Emacs,
}

impl From<KeymapMode> for FfiKeymapMode {
    fn from(mode: KeymapMode) -> Self {
        match mode {
            KeymapMode::Default => Self::Default,
            KeymapMode::Vim => Self::Vim,
            KeymapMode::Emacs => Self::Emacs,
        }
    }
}

impl From<FfiKeymapMode> for KeymapMode {
    fn from(mode: FfiKeymapMode) -> Self {
        match mode {
            FfiKeymapMode::Default => Self::Default,
            FfiKeymapMode::Vim => Self::Vim,
            FfiKeymapMode::Emacs => Self::Emacs,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiVimMode {
    Normal,
    Insert,
    Visual,
    VisualLine,
    Command,
}

impl From<VimMode> for FfiVimMode {
    fn from(mode: VimMode) -> Self {
        match mode {
            VimMode::Normal => Self::Normal,
            VimMode::Insert => Self::Insert,
            VimMode::Visual => Self::Visual,
            VimMode::VisualLine => Self::VisualLine,
            VimMode::Command => Self::Command,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiImeSignal {
    SwitchToAsciiAndSave,
    RestoreSavedInputSource,
}

impl From<ImeSignal> for FfiImeSignal {
    fn from(sig: ImeSignal) -> Self {
        match sig {
            ImeSignal::SwitchToAsciiAndSave => Self::SwitchToAsciiAndSave,
            ImeSignal::RestoreSavedInputSource => Self::RestoreSavedInputSource,
        }
    }
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct FfiKeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiKeymapOutput {
    pub commands: Vec<String>,
    pub consumed: bool,
    pub pending_hint: Option<String>,
    pub ime_signal: Option<FfiImeSignal>,
    pub vim_mode: FfiVimMode,
    pub command_buffer: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiCommandDescriptor {
    pub id: String,
    pub title: String,
    pub category: String,
}

#[derive(uniffi::Object)]
pub struct FfiKeymapEngine {
    engine: Mutex<KeymapEngine>,
}

fn parse_key_code(raw: &str) -> Result<KeyCode, FfiError> {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "escape" | "esc" => Ok(KeyCode::Escape),
        "enter" | "return" => Ok(KeyCode::Enter),
        "tab" => Ok(KeyCode::Tab),
        "backspace" => Ok(KeyCode::Backspace),
        "delete" | "del" => Ok(KeyCode::Delete),
        "space" | " " => Ok(KeyCode::Space),
        "up" | "arrowup" => Ok(KeyCode::Up),
        "down" | "arrowdown" => Ok(KeyCode::Down),
        "left" | "arrowleft" => Ok(KeyCode::Left),
        "right" | "arrowright" => Ok(KeyCode::Right),
        "home" => Ok(KeyCode::Home),
        "end" => Ok(KeyCode::End),
        "pageup" => Ok(KeyCode::PageUp),
        "pagedown" => Ok(KeyCode::PageDown),
        other => {
            if let Some(num) = other.strip_prefix('f')
                && let Ok(idx) = num.parse::<u8>()
            {
                return Ok(KeyCode::F(idx));
            }
            let mut chars = trimmed.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                return Ok(KeyCode::Char(ch));
            }
            Err(FfiError::InvalidInput {
                message: format!("unsupported key code: {raw}"),
            })
        }
    }
}

#[uniffi::export]
impl FfiKeymapEngine {
    #[uniffi::constructor]
    pub fn new(mode: FfiKeymapMode) -> Arc<Self> {
        Arc::new(Self {
            engine: Mutex::new(KeymapEngine::new(mode.into())),
        })
    }

    pub fn set_mode(&self, mode: FfiKeymapMode) {
        self.engine
            .lock()
            .expect("keymap lock")
            .set_mode(mode.into());
    }

    pub fn mode(&self) -> FfiKeymapMode {
        self.engine.lock().expect("keymap lock").mode().into()
    }

    pub fn set_overrides_json(&self, json: String) -> Result<(), FfiError> {
        self.engine
            .lock()
            .expect("keymap lock")
            .set_overrides_json(&json)?;
        Ok(())
    }

    pub fn process_key(
        &self,
        key: String,
        modifiers: FfiKeyModifiers,
    ) -> Result<FfiKeymapOutput, FfiError> {
        let code = parse_key_code(&key)?;
        let mods = Modifiers {
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
            meta: modifiers.meta,
        };
        let mut guard = self.engine.lock().expect("keymap lock");
        let results = guard.process_key(KeyEvent::new(code, mods));
        let mut commands = Vec::new();
        let mut consumed = false;
        let mut pending_hint = None;
        let mut ime_signal = None;
        for res in results {
            if let Some(sig) = res.ime_signal {
                ime_signal = Some(sig.into());
            }
            match res.resolution {
                KeyResolution::Command(inv) => {
                    consumed = true;
                    commands.push(inv.command.as_str().to_string());
                }
                KeyResolution::Pending { hint } => {
                    consumed = true;
                    pending_hint = Some(hint);
                }
                KeyResolution::Consumed => {
                    consumed = true;
                }
                KeyResolution::PassThrough => {}
            }
        }
        Ok(FfiKeymapOutput {
            commands,
            consumed,
            pending_hint,
            ime_signal,
            vim_mode: guard.vim().mode().into(),
            command_buffer: guard.vim().command_buffer().to_string(),
        })
    }

    pub fn vim_mode(&self) -> FfiVimMode {
        self.engine.lock().expect("keymap lock").vim().mode().into()
    }

    pub fn command_buffer(&self) -> String {
        self.engine
            .lock()
            .expect("keymap lock")
            .vim()
            .command_buffer()
            .to_string()
    }
}

#[uniffi::export]
pub fn list_keymap_commands() -> Vec<FfiCommandDescriptor> {
    CommandRegistry::global()
        .all()
        .iter()
        .map(|d| FfiCommandDescriptor {
            id: d.canonical_id.to_string(),
            title: d.title.to_string(),
            category: format!("{:?}", d.category).to_ascii_lowercase(),
        })
        .collect()
}
