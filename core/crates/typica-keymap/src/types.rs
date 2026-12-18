use crate::command::CommandId;
use crate::keys::KeyEvent;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum KeymapError {
    #[error("invalid keymap overrides json: {0}")]
    InvalidJson(String),
    #[error("unsupported keymap overrides version: {0}")]
    UnsupportedVersion(u32),
    #[error("unknown command id: {0}")]
    UnknownCommandId(String),
    #[error("invalid key sequence: {0}")]
    InvalidKeySequence(String),
    #[error("unknown keymap mode: {0}")]
    UnknownKeymapMode(String),
    #[error("unknown key context: {0}")]
    UnknownKeyContext(String),
    #[error("remote keymap override command requires local approval: {0}")]
    SensitiveCommandRequiresApproval(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeymapMode {
    #[default]
    Default,
    Vim,
    Emacs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyContext {
    Global,
    Editor,
    VimNormal,
    VimInsert,
    VimVisual,
    VimVisualLine,
    VimCommand,
    Emacs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImeSignal {
    SwitchToAsciiAndSave,
    RestoreSavedInputSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VimMode {
    #[default]
    Normal,
    Insert,
    Visual,
    VisualLine,
    Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VimOperator {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VimMotion {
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
    LineNumber(u32),
    ParagraphForward,
    ParagraphBackward,
    MatchingBracket,
    FindCharForward(char),
    FindCharBackward(char),
    TillCharForward(char),
    TillCharBackward(char),
    RepeatFind,
    RepeatFindReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextObjectScope {
    Inner,
    Around,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextObjectKind {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VimTextObject {
    pub scope: TextObjectScope,
    pub kind: TextObjectKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegisterContentKind {
    Charwise,
    Linewise,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterEntry {
    pub content: String,
    pub kind: RegisterContentKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandTarget {
    Motion(VimMotion),
    TextObject(VimTextObject),
    Line,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandInvocation {
    pub command: CommandId,
    pub count: u32,
    pub register: Option<char>,
    pub operator: Option<VimOperator>,
    pub target: Option<CommandTarget>,
    pub char_arg: Option<char>,
    pub text_arg: Option<String>,
    pub args: Option<serde_json::Value>,
}

impl CommandInvocation {
    pub fn simple(command: CommandId) -> Self {
        Self {
            command,
            count: 1,
            register: None,
            operator: None,
            target: None,
            char_arg: None,
            text_arg: None,
            args: None,
        }
    }

    pub fn with_count(command: CommandId, count: u32) -> Self {
        Self {
            command,
            count: count.max(1),
            register: None,
            operator: None,
            target: None,
            char_arg: None,
            text_arg: None,
            args: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum KeyResolution {
    Command(CommandInvocation),
    Pending { hint: String },
    PassThrough,
    Consumed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyDispatchResult {
    pub resolution: KeyResolution,
    pub ime_signal: Option<ImeSignal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<KeyEvent>,
}

impl KeyDispatchResult {
    pub fn command(invocation: CommandInvocation) -> Self {
        Self {
            resolution: KeyResolution::Command(invocation),
            ime_signal: None,
            event: None,
        }
    }

    pub fn command_with_ime(invocation: CommandInvocation, ime_signal: Option<ImeSignal>) -> Self {
        Self {
            resolution: KeyResolution::Command(invocation),
            ime_signal,
            event: None,
        }
    }

    pub fn pending(hint: impl Into<String>) -> Self {
        Self {
            resolution: KeyResolution::Pending { hint: hint.into() },
            ime_signal: None,
            event: None,
        }
    }

    pub fn pass_through() -> Self {
        Self {
            resolution: KeyResolution::PassThrough,
            ime_signal: None,
            event: None,
        }
    }

    pub fn consumed() -> Self {
        Self {
            resolution: KeyResolution::Consumed,
            ime_signal: None,
            event: None,
        }
    }

    pub fn with_event(mut self, event: KeyEvent) -> Self {
        self.event = Some(event);
        self
    }
}
