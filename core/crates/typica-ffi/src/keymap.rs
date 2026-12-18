use std::sync::{Arc, Mutex};

use typica_keymap::{
    CommandInvocation, CommandRegistry, CommandTarget, ImeSignal, KeyCode, KeyEvent, KeyResolution,
    KeymapEngine, KeymapMode, KeymapOverrides, Modifiers, TextObjectKind, TextObjectScope, VimMode,
    VimMotion, VimOperator, VimTextObject,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiVimOperator {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
}

impl From<VimOperator> for FfiVimOperator {
    fn from(op: VimOperator) -> Self {
        match op {
            VimOperator::Delete => Self::Delete,
            VimOperator::Change => Self::Change,
            VimOperator::Yank => Self::Yank,
            VimOperator::Indent => Self::Indent,
            VimOperator::Outdent => Self::Outdent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTextObjectScope {
    Inner,
    Around,
}

impl From<TextObjectScope> for FfiTextObjectScope {
    fn from(scope: TextObjectScope) -> Self {
        match scope {
            TextObjectScope::Inner => Self::Inner,
            TextObjectScope::Around => Self::Around,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTextObjectKind {
    Word,
    BigWord,
    Parens,
    Brackets,
    Braces,
    AngleBrackets,
    SingleQuote,
    DoubleQuote,
    Backtick,
    Paragraph,
    Sentence,
}

impl From<TextObjectKind> for FfiTextObjectKind {
    fn from(kind: TextObjectKind) -> Self {
        match kind {
            TextObjectKind::Word => Self::Word,
            TextObjectKind::BigWord => Self::BigWord,
            TextObjectKind::Parens => Self::Parens,
            TextObjectKind::Brackets => Self::Brackets,
            TextObjectKind::Braces => Self::Braces,
            TextObjectKind::AngleBrackets => Self::AngleBrackets,
            TextObjectKind::SingleQuote => Self::SingleQuote,
            TextObjectKind::DoubleQuote => Self::DoubleQuote,
            TextObjectKind::Backtick => Self::Backtick,
            TextObjectKind::Paragraph => Self::Paragraph,
            TextObjectKind::Sentence => Self::Sentence,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiVimTextObject {
    pub scope: FfiTextObjectScope,
    pub kind: FfiTextObjectKind,
}

impl From<VimTextObject> for FfiVimTextObject {
    fn from(obj: VimTextObject) -> Self {
        Self {
            scope: obj.scope.into(),
            kind: obj.kind.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiVimMotion {
    Left,
    Down,
    Up,
    Right,
    WordForward,
    WordBackward,
    WordEnd,
    BigWordForward,
    BigWordBackward,
    BigWordEnd,
    LineStart,
    FirstNonBlank,
    LineEnd,
    DocStart,
    DocEnd,
    LineNumber { line: u32 },
    ParagraphForward,
    ParagraphBackward,
    MatchingBracket,
    FindCharForward { ch: String },
    FindCharBackward { ch: String },
    TillCharForward { ch: String },
    TillCharBackward { ch: String },
    RepeatFind,
    RepeatFindReverse,
}

impl From<VimMotion> for FfiVimMotion {
    fn from(motion: VimMotion) -> Self {
        match motion {
            VimMotion::Left => Self::Left,
            VimMotion::Down => Self::Down,
            VimMotion::Up => Self::Up,
            VimMotion::Right => Self::Right,
            VimMotion::WordForward => Self::WordForward,
            VimMotion::WordBackward => Self::WordBackward,
            VimMotion::WordEnd => Self::WordEnd,
            VimMotion::BigWordForward => Self::BigWordForward,
            VimMotion::BigWordBackward => Self::BigWordBackward,
            VimMotion::BigWordEnd => Self::BigWordEnd,
            VimMotion::LineStart => Self::LineStart,
            VimMotion::FirstNonBlank => Self::FirstNonBlank,
            VimMotion::LineEnd => Self::LineEnd,
            VimMotion::DocStart => Self::DocStart,
            VimMotion::DocEnd => Self::DocEnd,
            VimMotion::LineNumber(line) => Self::LineNumber { line },
            VimMotion::ParagraphForward => Self::ParagraphForward,
            VimMotion::ParagraphBackward => Self::ParagraphBackward,
            VimMotion::MatchingBracket => Self::MatchingBracket,
            VimMotion::FindCharForward(ch) => Self::FindCharForward { ch: ch.to_string() },
            VimMotion::FindCharBackward(ch) => Self::FindCharBackward { ch: ch.to_string() },
            VimMotion::TillCharForward(ch) => Self::TillCharForward { ch: ch.to_string() },
            VimMotion::TillCharBackward(ch) => Self::TillCharBackward { ch: ch.to_string() },
            VimMotion::RepeatFind => Self::RepeatFind,
            VimMotion::RepeatFindReverse => Self::RepeatFindReverse,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCommandTarget {
    Motion { motion: FfiVimMotion },
    TextObject { text_object: FfiVimTextObject },
    Line,
}

impl From<CommandTarget> for FfiCommandTarget {
    fn from(target: CommandTarget) -> Self {
        match target {
            CommandTarget::Motion(motion) => Self::Motion {
                motion: motion.into(),
            },
            CommandTarget::TextObject(obj) => Self::TextObject {
                text_object: obj.into(),
            },
            CommandTarget::Line => Self::Line,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiCommandInvocation {
    pub command_id: String,
    pub count: u32,
    pub register: Option<String>,
    pub operator: Option<FfiVimOperator>,
    pub target: Option<FfiCommandTarget>,
    pub char_arg: Option<String>,
    pub text_arg: Option<String>,
    pub args_json: Option<String>,
}

impl From<CommandInvocation> for FfiCommandInvocation {
    fn from(inv: CommandInvocation) -> Self {
        Self {
            command_id: inv.command.as_str().to_string(),
            count: inv.count,
            register: inv.register.map(|c| c.to_string()),
            operator: inv.operator.map(Into::into),
            target: inv.target.map(Into::into),
            char_arg: inv.char_arg.map(|c| c.to_string()),
            text_arg: inv.text_arg,
            args_json: inv.args.map(|v| v.to_string()),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiKeymapOutput {
    pub commands: Vec<String>,
    pub invocations: Vec<FfiCommandInvocation>,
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

    pub fn set_remote_overrides_json(
        &self,
        json: String,
        locally_approved: bool,
    ) -> Result<(), FfiError> {
        self.engine
            .lock()
            .expect("keymap lock")
            .set_remote_overrides_json(&json, locally_approved)?;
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
        let mut invocations = Vec::new();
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
                    invocations.push(inv.into());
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
            invocations,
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

#[uniffi::export]
pub fn validate_keymap_overrides_json(json: String) -> Result<(), FfiError> {
    let overrides = KeymapOverrides::from_json_str(&json)?;
    overrides.validate()?;
    Ok(())
}

#[uniffi::export]
pub fn validate_remote_keymap_overrides_json(
    json: String,
    locally_approved: bool,
) -> Result<(), FfiError> {
    KeymapOverrides::from_remote_json_str(&json, locally_approved)?;
    Ok(())
}

#[uniffi::export]
pub fn list_sensitive_remote_keymap_commands(json: String) -> Result<Vec<String>, FfiError> {
    let overrides = KeymapOverrides::from_json_str(&json)?;
    Ok(overrides
        .sensitive_commands()
        .into_iter()
        .map(|cmd| cmd.as_str().to_string())
        .collect())
}
