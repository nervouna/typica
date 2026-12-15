use crate::command::CommandId;
use crate::keys::{KeyCode, KeyEvent};
use crate::types::{CommandInvocation, KeyDispatchResult};

#[derive(Debug, Default, Clone)]
pub struct DefaultEngine;

impl DefaultEngine {
    pub fn new() -> Self {
        Self
    }

    pub fn handle_key(&self, event: KeyEvent) -> KeyDispatchResult {
        let ev = event.normalized();
        let m = ev.modifiers;

        if m.meta && !m.ctrl && !m.alt {
            let cmd = match ev.code {
                KeyCode::Char('k') if !m.shift => Some(CommandId::NavQuickOpen),
                KeyCode::Char('p') if m.shift => Some(CommandId::NavCommandPalette),
                KeyCode::Char('f') if m.shift => Some(CommandId::NavSearch),
                KeyCode::Char('f') if !m.shift => Some(CommandId::EditorFind),
                KeyCode::Char('n') if !m.shift => Some(CommandId::ItemNew),
                KeyCode::Char('s') if !m.shift => Some(CommandId::ItemSave),
                KeyCode::Char('e') if !m.shift => Some(CommandId::EditorTogglePreview),
                KeyCode::Char('\\') if !m.shift => Some(CommandId::NavToggleSidebar),
                KeyCode::Char('z') if !m.shift => Some(CommandId::EditorUndo),
                KeyCode::Char('z') if m.shift => Some(CommandId::EditorRedo),
                KeyCode::Char('b') if !m.shift => Some(CommandId::EditorToggleBold),
                KeyCode::Char('i') if !m.shift => Some(CommandId::EditorToggleItalic),
                KeyCode::Char('a') if !m.shift => Some(CommandId::EditorSelectAll),
                KeyCode::Char('w') if !m.shift => Some(CommandId::NavCloseTab),
                KeyCode::Char(',') if !m.shift => Some(CommandId::AppSettings),
                _ => None,
            };
            if let Some(id) = cmd {
                return KeyDispatchResult::command(CommandInvocation::simple(id));
            }
        }

        if m.ctrl && !m.meta && !m.alt {
            let cmd = match ev.code {
                KeyCode::Char('k') if !m.shift => Some(CommandId::NavQuickOpen),
                KeyCode::Char('s') if !m.shift => Some(CommandId::ItemSave),
                KeyCode::Char('n') if !m.shift => Some(CommandId::ItemNew),
                KeyCode::Char('f') if !m.shift => Some(CommandId::EditorFind),
                KeyCode::Char('z') if !m.shift => Some(CommandId::EditorUndo),
                KeyCode::Char('y') if !m.shift => Some(CommandId::EditorRedo),
                _ => None,
            };
            if let Some(id) = cmd {
                return KeyDispatchResult::command(CommandInvocation::simple(id));
            }
        }

        if !m.ctrl && !m.alt && !m.meta {
            let cmd = match ev.code {
                KeyCode::Escape => Some(CommandId::EditorCancel),
                _ => None,
            };
            if let Some(id) = cmd {
                return KeyDispatchResult::command(CommandInvocation::simple(id));
            }
        }

        KeyDispatchResult::pass_through()
    }
}
