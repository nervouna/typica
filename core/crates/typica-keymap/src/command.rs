use crate::types::KeymapError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandCategory {
    Navigation,
    Item,
    Sync,
    App,
    Editor,
    Vim,
    Emacs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandId {
    NavQuickOpen,
    NavCommandPalette,
    NavSearch,
    NavFocusSidebar,
    NavFocusList,
    NavFocusEditor,
    NavFocusInspector,
    NavToggleSidebar,
    NavToggleInspector,
    NavBack,
    NavForward,
    NavNextTab,
    NavPrevTab,
    NavCloseTab,
    ItemNew,
    ItemSave,
    ItemDelete,
    ItemPinToggle,
    ItemShare,
    ItemExport,
    ItemRevisions,
    SyncTrigger,
    AppSettings,
    AppLockVault,
    EditorTogglePreview,
    EditorToggleSplit,
    EditorUndo,
    EditorRedo,
    EditorCut,
    EditorCopy,
    EditorPaste,
    EditorSelectAll,
    EditorFind,
    EditorFindNext,
    EditorFindPrev,
    EditorReplace,
    EditorInsertNewline,
    EditorDeleteBackward,
    EditorDeleteForward,
    EditorIndent,
    EditorOutdent,
    EditorToggleBold,
    EditorToggleItalic,
    EditorToggleCode,
    EditorInsertLink,
    EditorMoveLeft,
    EditorMoveRight,
    EditorMoveUp,
    EditorMoveDown,
    EditorMoveLineStart,
    EditorMoveLineEnd,
    EditorMoveDocStart,
    EditorMoveDocEnd,
    EditorMoveWordForward,
    EditorMoveWordBackward,
    EditorPageUp,
    EditorPageDown,
    EditorCancel,
    VimEnterNormal,
    VimEnterInsert,
    VimEnterInsertAfter,
    VimEnterInsertLineStart,
    VimEnterInsertLineEnd,
    VimOpenLineBelow,
    VimOpenLineAbove,
    VimEnterVisual,
    VimEnterVisualLine,
    VimEnterCommand,
    VimMoveLeft,
    VimMoveDown,
    VimMoveUp,
    VimMoveRight,
    VimMoveWordForward,
    VimMoveWordBackward,
    VimMoveWordEnd,
    VimMoveBigWordForward,
    VimMoveBigWordBackward,
    VimMoveBigWordEnd,
    VimMoveLineStart,
    VimMoveFirstNonBlank,
    VimMoveLineEnd,
    VimMoveDocStart,
    VimMoveDocEnd,
    VimMoveLineNumber,
    VimMoveParagraphForward,
    VimMoveParagraphBackward,
    VimMoveMatchingBracket,
    VimFindCharForward,
    VimFindCharBackward,
    VimTillCharForward,
    VimTillCharBackward,
    VimRepeatFind,
    VimRepeatFindReverse,
    VimDeleteChar,
    VimDeleteCharBackward,
    VimDeleteMotion,
    VimDeleteLine,
    VimDeleteToLineEnd,
    VimChangeMotion,
    VimChangeLine,
    VimChangeToLineEnd,
    VimYankMotion,
    VimYankLine,
    VimIndentMotion,
    VimIndentLine,
    VimOutdentMotion,
    VimOutdentLine,
    VimPutAfter,
    VimPutBefore,
    VimUndo,
    VimRedo,
    VimRepeatLast,
    VimJoinLines,
    VimReplaceChar,
    VimSearchForward,
    VimSearchBackward,
    VimSearchNext,
    VimSearchPrev,
    VimExCommand,
    EmacsMoveNextLine,
    EmacsMovePrevLine,
    EmacsMoveForwardChar,
    EmacsMoveBackwardChar,
    EmacsMoveLineStart,
    EmacsMoveLineEnd,
    EmacsMoveForwardWord,
    EmacsMoveBackwardWord,
    EmacsMoveDocStart,
    EmacsMoveDocEnd,
    EmacsScrollUp,
    EmacsScrollDown,
    EmacsRecenter,
    EmacsDeleteForwardChar,
    EmacsKillLine,
    EmacsKillRegion,
    EmacsCopyRegion,
    EmacsYank,
    EmacsYankPop,
    EmacsSetMark,
    EmacsExchangePointAndMark,
    EmacsPopMark,
    EmacsKeyboardQuit,
    EmacsUndo,
    EmacsIsearchForward,
    EmacsIsearchBackward,
    EmacsExecuteExtendedCommand,
    EmacsSaveBuffer,
    EmacsFindFile,
    EmacsSwitchBuffer,
    EmacsKillBuffer,
    EmacsSplitWindowBelow,
    EmacsSplitWindowRight,
    EmacsDeleteOtherWindows,
    EmacsOtherWindow,
    EmacsTogglePreview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandDescriptor {
    pub id: CommandId,
    pub canonical_id: &'static str,
    pub category: CommandCategory,
    pub title: &'static str,
}

const COMMAND_DESCRIPTORS: &[CommandDescriptor] = &[
    CommandDescriptor {
        id: CommandId::NavQuickOpen,
        canonical_id: "nav.quick_open",
        category: CommandCategory::Navigation,
        title: "Quick Open",
    },
    CommandDescriptor {
        id: CommandId::NavCommandPalette,
        canonical_id: "nav.command_palette",
        category: CommandCategory::Navigation,
        title: "Command Palette",
    },
    CommandDescriptor {
        id: CommandId::NavSearch,
        canonical_id: "nav.search",
        category: CommandCategory::Navigation,
        title: "Workspace Search",
    },
    CommandDescriptor {
        id: CommandId::NavFocusSidebar,
        canonical_id: "nav.focus_sidebar",
        category: CommandCategory::Navigation,
        title: "Focus Sidebar",
    },
    CommandDescriptor {
        id: CommandId::NavFocusList,
        canonical_id: "nav.focus_list",
        category: CommandCategory::Navigation,
        title: "Focus Item List",
    },
    CommandDescriptor {
        id: CommandId::NavFocusEditor,
        canonical_id: "nav.focus_editor",
        category: CommandCategory::Navigation,
        title: "Focus Editor",
    },
    CommandDescriptor {
        id: CommandId::NavFocusInspector,
        canonical_id: "nav.focus_inspector",
        category: CommandCategory::Navigation,
        title: "Focus Inspector",
    },
    CommandDescriptor {
        id: CommandId::NavToggleSidebar,
        canonical_id: "nav.toggle_sidebar",
        category: CommandCategory::Navigation,
        title: "Toggle Sidebar",
    },
    CommandDescriptor {
        id: CommandId::NavToggleInspector,
        canonical_id: "nav.toggle_inspector",
        category: CommandCategory::Navigation,
        title: "Toggle Inspector",
    },
    CommandDescriptor {
        id: CommandId::NavBack,
        canonical_id: "nav.back",
        category: CommandCategory::Navigation,
        title: "Navigate Back",
    },
    CommandDescriptor {
        id: CommandId::NavForward,
        canonical_id: "nav.forward",
        category: CommandCategory::Navigation,
        title: "Navigate Forward",
    },
    CommandDescriptor {
        id: CommandId::NavNextTab,
        canonical_id: "nav.next_tab",
        category: CommandCategory::Navigation,
        title: "Next Tab",
    },
    CommandDescriptor {
        id: CommandId::NavPrevTab,
        canonical_id: "nav.prev_tab",
        category: CommandCategory::Navigation,
        title: "Previous Tab",
    },
    CommandDescriptor {
        id: CommandId::NavCloseTab,
        canonical_id: "nav.close_tab",
        category: CommandCategory::Navigation,
        title: "Close Tab",
    },
    CommandDescriptor {
        id: CommandId::ItemNew,
        canonical_id: "item.new",
        category: CommandCategory::Item,
        title: "New Item",
    },
    CommandDescriptor {
        id: CommandId::ItemSave,
        canonical_id: "item.save",
        category: CommandCategory::Item,
        title: "Save Item",
    },
    CommandDescriptor {
        id: CommandId::ItemDelete,
        canonical_id: "item.delete",
        category: CommandCategory::Item,
        title: "Delete Item",
    },
    CommandDescriptor {
        id: CommandId::ItemPinToggle,
        canonical_id: "item.pin_toggle",
        category: CommandCategory::Item,
        title: "Toggle Pin",
    },
    CommandDescriptor {
        id: CommandId::ItemShare,
        canonical_id: "item.share",
        category: CommandCategory::Item,
        title: "Share Item",
    },
    CommandDescriptor {
        id: CommandId::ItemExport,
        canonical_id: "item.export",
        category: CommandCategory::Item,
        title: "Export Item",
    },
    CommandDescriptor {
        id: CommandId::ItemRevisions,
        canonical_id: "item.revisions",
        category: CommandCategory::Item,
        title: "View Revisions",
    },
    CommandDescriptor {
        id: CommandId::SyncTrigger,
        canonical_id: "sync.trigger",
        category: CommandCategory::Sync,
        title: "Sync Now",
    },
    CommandDescriptor {
        id: CommandId::AppSettings,
        canonical_id: "app.settings",
        category: CommandCategory::App,
        title: "Open Settings",
    },
    CommandDescriptor {
        id: CommandId::AppLockVault,
        canonical_id: "app.lock_vault",
        category: CommandCategory::App,
        title: "Lock Privacy Vault",
    },
    CommandDescriptor {
        id: CommandId::EditorTogglePreview,
        canonical_id: "editor.toggle_preview",
        category: CommandCategory::Editor,
        title: "Toggle Live Preview",
    },
    CommandDescriptor {
        id: CommandId::EditorToggleSplit,
        canonical_id: "editor.toggle_split",
        category: CommandCategory::Editor,
        title: "Toggle Split Editor",
    },
    CommandDescriptor {
        id: CommandId::EditorUndo,
        canonical_id: "editor.undo",
        category: CommandCategory::Editor,
        title: "Undo",
    },
    CommandDescriptor {
        id: CommandId::EditorRedo,
        canonical_id: "editor.redo",
        category: CommandCategory::Editor,
        title: "Redo",
    },
    CommandDescriptor {
        id: CommandId::EditorCut,
        canonical_id: "editor.cut",
        category: CommandCategory::Editor,
        title: "Cut",
    },
    CommandDescriptor {
        id: CommandId::EditorCopy,
        canonical_id: "editor.copy",
        category: CommandCategory::Editor,
        title: "Copy",
    },
    CommandDescriptor {
        id: CommandId::EditorPaste,
        canonical_id: "editor.paste",
        category: CommandCategory::Editor,
        title: "Paste",
    },
    CommandDescriptor {
        id: CommandId::EditorSelectAll,
        canonical_id: "editor.select_all",
        category: CommandCategory::Editor,
        title: "Select All",
    },
    CommandDescriptor {
        id: CommandId::EditorFind,
        canonical_id: "editor.find",
        category: CommandCategory::Editor,
        title: "Find",
    },
    CommandDescriptor {
        id: CommandId::EditorFindNext,
        canonical_id: "editor.find_next",
        category: CommandCategory::Editor,
        title: "Find Next",
    },
    CommandDescriptor {
        id: CommandId::EditorFindPrev,
        canonical_id: "editor.find_prev",
        category: CommandCategory::Editor,
        title: "Find Previous",
    },
    CommandDescriptor {
        id: CommandId::EditorReplace,
        canonical_id: "editor.replace",
        category: CommandCategory::Editor,
        title: "Replace",
    },
    CommandDescriptor {
        id: CommandId::EditorInsertNewline,
        canonical_id: "editor.insert_newline",
        category: CommandCategory::Editor,
        title: "Insert Newline",
    },
    CommandDescriptor {
        id: CommandId::EditorDeleteBackward,
        canonical_id: "editor.delete_backward",
        category: CommandCategory::Editor,
        title: "Delete Backward",
    },
    CommandDescriptor {
        id: CommandId::EditorDeleteForward,
        canonical_id: "editor.delete_forward",
        category: CommandCategory::Editor,
        title: "Delete Forward",
    },
    CommandDescriptor {
        id: CommandId::EditorIndent,
        canonical_id: "editor.indent",
        category: CommandCategory::Editor,
        title: "Indent",
    },
    CommandDescriptor {
        id: CommandId::EditorOutdent,
        canonical_id: "editor.outdent",
        category: CommandCategory::Editor,
        title: "Outdent",
    },
    CommandDescriptor {
        id: CommandId::EditorToggleBold,
        canonical_id: "editor.toggle_bold",
        category: CommandCategory::Editor,
        title: "Toggle Bold",
    },
    CommandDescriptor {
        id: CommandId::EditorToggleItalic,
        canonical_id: "editor.toggle_italic",
        category: CommandCategory::Editor,
        title: "Toggle Italic",
    },
    CommandDescriptor {
        id: CommandId::EditorToggleCode,
        canonical_id: "editor.toggle_code",
        category: CommandCategory::Editor,
        title: "Toggle Inline Code",
    },
    CommandDescriptor {
        id: CommandId::EditorInsertLink,
        canonical_id: "editor.insert_link",
        category: CommandCategory::Editor,
        title: "Insert Link",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveLeft,
        canonical_id: "editor.move_left",
        category: CommandCategory::Editor,
        title: "Move Left",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveRight,
        canonical_id: "editor.move_right",
        category: CommandCategory::Editor,
        title: "Move Right",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveUp,
        canonical_id: "editor.move_up",
        category: CommandCategory::Editor,
        title: "Move Up",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveDown,
        canonical_id: "editor.move_down",
        category: CommandCategory::Editor,
        title: "Move Down",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveLineStart,
        canonical_id: "editor.move_line_start",
        category: CommandCategory::Editor,
        title: "Move to Line Start",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveLineEnd,
        canonical_id: "editor.move_line_end",
        category: CommandCategory::Editor,
        title: "Move to Line End",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveDocStart,
        canonical_id: "editor.move_doc_start",
        category: CommandCategory::Editor,
        title: "Move to Document Start",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveDocEnd,
        canonical_id: "editor.move_doc_end",
        category: CommandCategory::Editor,
        title: "Move to Document End",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveWordForward,
        canonical_id: "editor.move_word_forward",
        category: CommandCategory::Editor,
        title: "Move Word Forward",
    },
    CommandDescriptor {
        id: CommandId::EditorMoveWordBackward,
        canonical_id: "editor.move_word_backward",
        category: CommandCategory::Editor,
        title: "Move Word Backward",
    },
    CommandDescriptor {
        id: CommandId::EditorPageUp,
        canonical_id: "editor.page_up",
        category: CommandCategory::Editor,
        title: "Page Up",
    },
    CommandDescriptor {
        id: CommandId::EditorPageDown,
        canonical_id: "editor.page_down",
        category: CommandCategory::Editor,
        title: "Page Down",
    },
    CommandDescriptor {
        id: CommandId::EditorCancel,
        canonical_id: "editor.cancel",
        category: CommandCategory::Editor,
        title: "Cancel",
    },
    CommandDescriptor {
        id: CommandId::VimEnterNormal,
        canonical_id: "vim.enter_normal",
        category: CommandCategory::Vim,
        title: "Vim Normal Mode",
    },
    CommandDescriptor {
        id: CommandId::VimEnterInsert,
        canonical_id: "vim.enter_insert",
        category: CommandCategory::Vim,
        title: "Vim Insert Mode",
    },
    CommandDescriptor {
        id: CommandId::VimEnterInsertAfter,
        canonical_id: "vim.enter_insert_after",
        category: CommandCategory::Vim,
        title: "Vim Append",
    },
    CommandDescriptor {
        id: CommandId::VimEnterInsertLineStart,
        canonical_id: "vim.enter_insert_line_start",
        category: CommandCategory::Vim,
        title: "Vim Insert at Line Start",
    },
    CommandDescriptor {
        id: CommandId::VimEnterInsertLineEnd,
        canonical_id: "vim.enter_insert_line_end",
        category: CommandCategory::Vim,
        title: "Vim Append at Line End",
    },
    CommandDescriptor {
        id: CommandId::VimOpenLineBelow,
        canonical_id: "vim.open_line_below",
        category: CommandCategory::Vim,
        title: "Vim Open Line Below",
    },
    CommandDescriptor {
        id: CommandId::VimOpenLineAbove,
        canonical_id: "vim.open_line_above",
        category: CommandCategory::Vim,
        title: "Vim Open Line Above",
    },
    CommandDescriptor {
        id: CommandId::VimEnterVisual,
        canonical_id: "vim.enter_visual",
        category: CommandCategory::Vim,
        title: "Vim Visual Mode",
    },
    CommandDescriptor {
        id: CommandId::VimEnterVisualLine,
        canonical_id: "vim.enter_visual_line",
        category: CommandCategory::Vim,
        title: "Vim Visual Line Mode",
    },
    CommandDescriptor {
        id: CommandId::VimEnterCommand,
        canonical_id: "vim.enter_command",
        category: CommandCategory::Vim,
        title: "Vim Command Mode",
    },
    CommandDescriptor {
        id: CommandId::VimMoveLeft,
        canonical_id: "vim.move_left",
        category: CommandCategory::Vim,
        title: "Vim Move Left",
    },
    CommandDescriptor {
        id: CommandId::VimMoveDown,
        canonical_id: "vim.move_down",
        category: CommandCategory::Vim,
        title: "Vim Move Down",
    },
    CommandDescriptor {
        id: CommandId::VimMoveUp,
        canonical_id: "vim.move_up",
        category: CommandCategory::Vim,
        title: "Vim Move Up",
    },
    CommandDescriptor {
        id: CommandId::VimMoveRight,
        canonical_id: "vim.move_right",
        category: CommandCategory::Vim,
        title: "Vim Move Right",
    },
    CommandDescriptor {
        id: CommandId::VimMoveWordForward,
        canonical_id: "vim.move_word_forward",
        category: CommandCategory::Vim,
        title: "Vim Move Word Forward",
    },
    CommandDescriptor {
        id: CommandId::VimMoveWordBackward,
        canonical_id: "vim.move_word_backward",
        category: CommandCategory::Vim,
        title: "Vim Move Word Backward",
    },
    CommandDescriptor {
        id: CommandId::VimMoveWordEnd,
        canonical_id: "vim.move_word_end",
        category: CommandCategory::Vim,
        title: "Vim Move Word End",
    },
    CommandDescriptor {
        id: CommandId::VimMoveBigWordForward,
        canonical_id: "vim.move_big_word_forward",
        category: CommandCategory::Vim,
        title: "Vim Move WORD Forward",
    },
    CommandDescriptor {
        id: CommandId::VimMoveBigWordBackward,
        canonical_id: "vim.move_big_word_backward",
        category: CommandCategory::Vim,
        title: "Vim Move WORD Backward",
    },
    CommandDescriptor {
        id: CommandId::VimMoveBigWordEnd,
        canonical_id: "vim.move_big_word_end",
        category: CommandCategory::Vim,
        title: "Vim Move WORD End",
    },
    CommandDescriptor {
        id: CommandId::VimMoveLineStart,
        canonical_id: "vim.move_line_start",
        category: CommandCategory::Vim,
        title: "Vim Line Start",
    },
    CommandDescriptor {
        id: CommandId::VimMoveFirstNonBlank,
        canonical_id: "vim.move_first_non_blank",
        category: CommandCategory::Vim,
        title: "Vim First Non-Blank",
    },
    CommandDescriptor {
        id: CommandId::VimMoveLineEnd,
        canonical_id: "vim.move_line_end",
        category: CommandCategory::Vim,
        title: "Vim Line End",
    },
    CommandDescriptor {
        id: CommandId::VimMoveDocStart,
        canonical_id: "vim.move_doc_start",
        category: CommandCategory::Vim,
        title: "Vim Document Start",
    },
    CommandDescriptor {
        id: CommandId::VimMoveDocEnd,
        canonical_id: "vim.move_doc_end",
        category: CommandCategory::Vim,
        title: "Vim Document End",
    },
    CommandDescriptor {
        id: CommandId::VimMoveLineNumber,
        canonical_id: "vim.move_line_number",
        category: CommandCategory::Vim,
        title: "Vim Go To Line",
    },
    CommandDescriptor {
        id: CommandId::VimMoveParagraphForward,
        canonical_id: "vim.move_paragraph_forward",
        category: CommandCategory::Vim,
        title: "Vim Paragraph Forward",
    },
    CommandDescriptor {
        id: CommandId::VimMoveParagraphBackward,
        canonical_id: "vim.move_paragraph_backward",
        category: CommandCategory::Vim,
        title: "Vim Paragraph Backward",
    },
    CommandDescriptor {
        id: CommandId::VimMoveMatchingBracket,
        canonical_id: "vim.move_matching_bracket",
        category: CommandCategory::Vim,
        title: "Vim Matching Bracket",
    },
    CommandDescriptor {
        id: CommandId::VimFindCharForward,
        canonical_id: "vim.find_char_forward",
        category: CommandCategory::Vim,
        title: "Vim Find Char Forward",
    },
    CommandDescriptor {
        id: CommandId::VimFindCharBackward,
        canonical_id: "vim.find_char_backward",
        category: CommandCategory::Vim,
        title: "Vim Find Char Backward",
    },
    CommandDescriptor {
        id: CommandId::VimTillCharForward,
        canonical_id: "vim.till_char_forward",
        category: CommandCategory::Vim,
        title: "Vim Till Char Forward",
    },
    CommandDescriptor {
        id: CommandId::VimTillCharBackward,
        canonical_id: "vim.till_char_backward",
        category: CommandCategory::Vim,
        title: "Vim Till Char Backward",
    },
    CommandDescriptor {
        id: CommandId::VimRepeatFind,
        canonical_id: "vim.repeat_find",
        category: CommandCategory::Vim,
        title: "Vim Repeat Find",
    },
    CommandDescriptor {
        id: CommandId::VimRepeatFindReverse,
        canonical_id: "vim.repeat_find_reverse",
        category: CommandCategory::Vim,
        title: "Vim Repeat Find Reverse",
    },
    CommandDescriptor {
        id: CommandId::VimDeleteChar,
        canonical_id: "vim.delete_char",
        category: CommandCategory::Vim,
        title: "Vim Delete Char",
    },
    CommandDescriptor {
        id: CommandId::VimDeleteCharBackward,
        canonical_id: "vim.delete_char_backward",
        category: CommandCategory::Vim,
        title: "Vim Delete Char Backward",
    },
    CommandDescriptor {
        id: CommandId::VimDeleteMotion,
        canonical_id: "vim.delete_motion",
        category: CommandCategory::Vim,
        title: "Vim Delete Motion",
    },
    CommandDescriptor {
        id: CommandId::VimDeleteLine,
        canonical_id: "vim.delete_line",
        category: CommandCategory::Vim,
        title: "Vim Delete Line",
    },
    CommandDescriptor {
        id: CommandId::VimDeleteToLineEnd,
        canonical_id: "vim.delete_to_line_end",
        category: CommandCategory::Vim,
        title: "Vim Delete to Line End",
    },
    CommandDescriptor {
        id: CommandId::VimChangeMotion,
        canonical_id: "vim.change_motion",
        category: CommandCategory::Vim,
        title: "Vim Change Motion",
    },
    CommandDescriptor {
        id: CommandId::VimChangeLine,
        canonical_id: "vim.change_line",
        category: CommandCategory::Vim,
        title: "Vim Change Line",
    },
    CommandDescriptor {
        id: CommandId::VimChangeToLineEnd,
        canonical_id: "vim.change_to_line_end",
        category: CommandCategory::Vim,
        title: "Vim Change to Line End",
    },
    CommandDescriptor {
        id: CommandId::VimYankMotion,
        canonical_id: "vim.yank_motion",
        category: CommandCategory::Vim,
        title: "Vim Yank Motion",
    },
    CommandDescriptor {
        id: CommandId::VimYankLine,
        canonical_id: "vim.yank_line",
        category: CommandCategory::Vim,
        title: "Vim Yank Line",
    },
    CommandDescriptor {
        id: CommandId::VimIndentMotion,
        canonical_id: "vim.indent_motion",
        category: CommandCategory::Vim,
        title: "Vim Indent Motion",
    },
    CommandDescriptor {
        id: CommandId::VimIndentLine,
        canonical_id: "vim.indent_line",
        category: CommandCategory::Vim,
        title: "Vim Indent Line",
    },
    CommandDescriptor {
        id: CommandId::VimOutdentMotion,
        canonical_id: "vim.outdent_motion",
        category: CommandCategory::Vim,
        title: "Vim Outdent Motion",
    },
    CommandDescriptor {
        id: CommandId::VimOutdentLine,
        canonical_id: "vim.outdent_line",
        category: CommandCategory::Vim,
        title: "Vim Outdent Line",
    },
    CommandDescriptor {
        id: CommandId::VimPutAfter,
        canonical_id: "vim.put_after",
        category: CommandCategory::Vim,
        title: "Vim Put After",
    },
    CommandDescriptor {
        id: CommandId::VimPutBefore,
        canonical_id: "vim.put_before",
        category: CommandCategory::Vim,
        title: "Vim Put Before",
    },
    CommandDescriptor {
        id: CommandId::VimUndo,
        canonical_id: "vim.undo",
        category: CommandCategory::Vim,
        title: "Vim Undo",
    },
    CommandDescriptor {
        id: CommandId::VimRedo,
        canonical_id: "vim.redo",
        category: CommandCategory::Vim,
        title: "Vim Redo",
    },
    CommandDescriptor {
        id: CommandId::VimRepeatLast,
        canonical_id: "vim.repeat_last",
        category: CommandCategory::Vim,
        title: "Vim Repeat Last",
    },
    CommandDescriptor {
        id: CommandId::VimJoinLines,
        canonical_id: "vim.join_lines",
        category: CommandCategory::Vim,
        title: "Vim Join Lines",
    },
    CommandDescriptor {
        id: CommandId::VimReplaceChar,
        canonical_id: "vim.replace_char",
        category: CommandCategory::Vim,
        title: "Vim Replace Char",
    },
    CommandDescriptor {
        id: CommandId::VimSearchForward,
        canonical_id: "vim.search_forward",
        category: CommandCategory::Vim,
        title: "Vim Search Forward",
    },
    CommandDescriptor {
        id: CommandId::VimSearchBackward,
        canonical_id: "vim.search_backward",
        category: CommandCategory::Vim,
        title: "Vim Search Backward",
    },
    CommandDescriptor {
        id: CommandId::VimSearchNext,
        canonical_id: "vim.search_next",
        category: CommandCategory::Vim,
        title: "Vim Search Next",
    },
    CommandDescriptor {
        id: CommandId::VimSearchPrev,
        canonical_id: "vim.search_prev",
        category: CommandCategory::Vim,
        title: "Vim Search Previous",
    },
    CommandDescriptor {
        id: CommandId::VimExCommand,
        canonical_id: "vim.ex_command",
        category: CommandCategory::Vim,
        title: "Vim Ex Command",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveNextLine,
        canonical_id: "emacs.move_next_line",
        category: CommandCategory::Emacs,
        title: "Emacs Next Line",
    },
    CommandDescriptor {
        id: CommandId::EmacsMovePrevLine,
        canonical_id: "emacs.move_prev_line",
        category: CommandCategory::Emacs,
        title: "Emacs Previous Line",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveForwardChar,
        canonical_id: "emacs.move_forward_char",
        category: CommandCategory::Emacs,
        title: "Emacs Forward Char",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveBackwardChar,
        canonical_id: "emacs.move_backward_char",
        category: CommandCategory::Emacs,
        title: "Emacs Backward Char",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveLineStart,
        canonical_id: "emacs.move_line_start",
        category: CommandCategory::Emacs,
        title: "Emacs Line Start",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveLineEnd,
        canonical_id: "emacs.move_line_end",
        category: CommandCategory::Emacs,
        title: "Emacs Line End",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveForwardWord,
        canonical_id: "emacs.move_forward_word",
        category: CommandCategory::Emacs,
        title: "Emacs Forward Word",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveBackwardWord,
        canonical_id: "emacs.move_backward_word",
        category: CommandCategory::Emacs,
        title: "Emacs Backward Word",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveDocStart,
        canonical_id: "emacs.move_doc_start",
        category: CommandCategory::Emacs,
        title: "Emacs Beginning of Buffer",
    },
    CommandDescriptor {
        id: CommandId::EmacsMoveDocEnd,
        canonical_id: "emacs.move_doc_end",
        category: CommandCategory::Emacs,
        title: "Emacs End of Buffer",
    },
    CommandDescriptor {
        id: CommandId::EmacsScrollUp,
        canonical_id: "emacs.scroll_up",
        category: CommandCategory::Emacs,
        title: "Emacs Scroll Up",
    },
    CommandDescriptor {
        id: CommandId::EmacsScrollDown,
        canonical_id: "emacs.scroll_down",
        category: CommandCategory::Emacs,
        title: "Emacs Scroll Down",
    },
    CommandDescriptor {
        id: CommandId::EmacsRecenter,
        canonical_id: "emacs.recenter",
        category: CommandCategory::Emacs,
        title: "Emacs Recenter",
    },
    CommandDescriptor {
        id: CommandId::EmacsDeleteForwardChar,
        canonical_id: "emacs.delete_forward_char",
        category: CommandCategory::Emacs,
        title: "Emacs Delete Char",
    },
    CommandDescriptor {
        id: CommandId::EmacsKillLine,
        canonical_id: "emacs.kill_line",
        category: CommandCategory::Emacs,
        title: "Emacs Kill Line",
    },
    CommandDescriptor {
        id: CommandId::EmacsKillRegion,
        canonical_id: "emacs.kill_region",
        category: CommandCategory::Emacs,
        title: "Emacs Kill Region",
    },
    CommandDescriptor {
        id: CommandId::EmacsCopyRegion,
        canonical_id: "emacs.copy_region",
        category: CommandCategory::Emacs,
        title: "Emacs Copy Region",
    },
    CommandDescriptor {
        id: CommandId::EmacsYank,
        canonical_id: "emacs.yank",
        category: CommandCategory::Emacs,
        title: "Emacs Yank",
    },
    CommandDescriptor {
        id: CommandId::EmacsYankPop,
        canonical_id: "emacs.yank_pop",
        category: CommandCategory::Emacs,
        title: "Emacs Yank Pop",
    },
    CommandDescriptor {
        id: CommandId::EmacsSetMark,
        canonical_id: "emacs.set_mark",
        category: CommandCategory::Emacs,
        title: "Emacs Set Mark",
    },
    CommandDescriptor {
        id: CommandId::EmacsExchangePointAndMark,
        canonical_id: "emacs.exchange_point_and_mark",
        category: CommandCategory::Emacs,
        title: "Emacs Exchange Point and Mark",
    },
    CommandDescriptor {
        id: CommandId::EmacsPopMark,
        canonical_id: "emacs.pop_mark",
        category: CommandCategory::Emacs,
        title: "Emacs Pop Mark",
    },
    CommandDescriptor {
        id: CommandId::EmacsKeyboardQuit,
        canonical_id: "emacs.keyboard_quit",
        category: CommandCategory::Emacs,
        title: "Emacs Keyboard Quit",
    },
    CommandDescriptor {
        id: CommandId::EmacsUndo,
        canonical_id: "emacs.undo",
        category: CommandCategory::Emacs,
        title: "Emacs Undo",
    },
    CommandDescriptor {
        id: CommandId::EmacsIsearchForward,
        canonical_id: "emacs.isearch_forward",
        category: CommandCategory::Emacs,
        title: "Emacs Isearch Forward",
    },
    CommandDescriptor {
        id: CommandId::EmacsIsearchBackward,
        canonical_id: "emacs.isearch_backward",
        category: CommandCategory::Emacs,
        title: "Emacs Isearch Backward",
    },
    CommandDescriptor {
        id: CommandId::EmacsExecuteExtendedCommand,
        canonical_id: "emacs.execute_extended_command",
        category: CommandCategory::Emacs,
        title: "Emacs Execute Command",
    },
    CommandDescriptor {
        id: CommandId::EmacsSaveBuffer,
        canonical_id: "emacs.save_buffer",
        category: CommandCategory::Emacs,
        title: "Emacs Save Buffer",
    },
    CommandDescriptor {
        id: CommandId::EmacsFindFile,
        canonical_id: "emacs.find_file",
        category: CommandCategory::Emacs,
        title: "Emacs Find File",
    },
    CommandDescriptor {
        id: CommandId::EmacsSwitchBuffer,
        canonical_id: "emacs.switch_buffer",
        category: CommandCategory::Emacs,
        title: "Emacs Switch Buffer",
    },
    CommandDescriptor {
        id: CommandId::EmacsKillBuffer,
        canonical_id: "emacs.kill_buffer",
        category: CommandCategory::Emacs,
        title: "Emacs Kill Buffer",
    },
    CommandDescriptor {
        id: CommandId::EmacsSplitWindowBelow,
        canonical_id: "emacs.split_window_below",
        category: CommandCategory::Emacs,
        title: "Emacs Split Below",
    },
    CommandDescriptor {
        id: CommandId::EmacsSplitWindowRight,
        canonical_id: "emacs.split_window_right",
        category: CommandCategory::Emacs,
        title: "Emacs Split Right",
    },
    CommandDescriptor {
        id: CommandId::EmacsDeleteOtherWindows,
        canonical_id: "emacs.delete_other_windows",
        category: CommandCategory::Emacs,
        title: "Emacs Delete Other Windows",
    },
    CommandDescriptor {
        id: CommandId::EmacsOtherWindow,
        canonical_id: "emacs.other_window",
        category: CommandCategory::Emacs,
        title: "Emacs Other Window",
    },
    CommandDescriptor {
        id: CommandId::EmacsTogglePreview,
        canonical_id: "emacs.toggle_preview",
        category: CommandCategory::Emacs,
        title: "Emacs Toggle Preview",
    },
];

impl CommandId {
    pub fn as_str(self) -> &'static str {
        CommandRegistry::global()
            .get(self)
            .map(|d| d.canonical_id)
            .unwrap_or("")
    }

    pub fn descriptor(self) -> &'static CommandDescriptor {
        CommandRegistry::global()
            .get(self)
            .expect("all CommandId variants are registered")
    }

    pub fn is_sensitive_for_remote_override(self) -> bool {
        match self {
            Self::ItemNew
            | Self::ItemSave
            | Self::ItemDelete
            | Self::ItemPinToggle
            | Self::ItemShare
            | Self::ItemExport
            | Self::SyncTrigger
            | Self::AppSettings
            | Self::AppLockVault
            | Self::EditorCut
            | Self::EditorCopy
            | Self::EditorPaste
            | Self::EditorReplace
            | Self::VimEnterCommand
            | Self::VimExCommand
            | Self::VimDeleteChar
            | Self::VimDeleteCharBackward
            | Self::VimDeleteMotion
            | Self::VimDeleteLine
            | Self::VimDeleteToLineEnd
            | Self::VimChangeMotion
            | Self::VimChangeLine
            | Self::VimChangeToLineEnd
            | Self::VimYankMotion
            | Self::VimYankLine
            | Self::VimPutAfter
            | Self::VimPutBefore
            | Self::EmacsKillLine
            | Self::EmacsKillRegion
            | Self::EmacsCopyRegion
            | Self::EmacsYank
            | Self::EmacsYankPop
            | Self::EmacsExecuteExtendedCommand
            | Self::EmacsSaveBuffer
            | Self::EmacsKillBuffer => true,
            Self::NavQuickOpen
            | Self::NavCommandPalette
            | Self::NavSearch
            | Self::NavFocusSidebar
            | Self::NavFocusList
            | Self::NavFocusEditor
            | Self::NavFocusInspector
            | Self::NavToggleSidebar
            | Self::NavToggleInspector
            | Self::NavBack
            | Self::NavForward
            | Self::NavNextTab
            | Self::NavPrevTab
            | Self::NavCloseTab
            | Self::ItemRevisions
            | Self::EditorTogglePreview
            | Self::EditorToggleSplit
            | Self::EditorUndo
            | Self::EditorRedo
            | Self::EditorSelectAll
            | Self::EditorFind
            | Self::EditorFindNext
            | Self::EditorFindPrev
            | Self::EditorInsertNewline
            | Self::EditorDeleteBackward
            | Self::EditorDeleteForward
            | Self::EditorIndent
            | Self::EditorOutdent
            | Self::EditorToggleBold
            | Self::EditorToggleItalic
            | Self::EditorToggleCode
            | Self::EditorInsertLink
            | Self::EditorMoveLeft
            | Self::EditorMoveRight
            | Self::EditorMoveUp
            | Self::EditorMoveDown
            | Self::EditorMoveLineStart
            | Self::EditorMoveLineEnd
            | Self::EditorMoveDocStart
            | Self::EditorMoveDocEnd
            | Self::EditorMoveWordForward
            | Self::EditorMoveWordBackward
            | Self::EditorPageUp
            | Self::EditorPageDown
            | Self::EditorCancel
            | Self::VimEnterNormal
            | Self::VimEnterInsert
            | Self::VimEnterInsertAfter
            | Self::VimEnterInsertLineStart
            | Self::VimEnterInsertLineEnd
            | Self::VimOpenLineBelow
            | Self::VimOpenLineAbove
            | Self::VimEnterVisual
            | Self::VimEnterVisualLine
            | Self::VimMoveLeft
            | Self::VimMoveDown
            | Self::VimMoveUp
            | Self::VimMoveRight
            | Self::VimMoveWordForward
            | Self::VimMoveWordBackward
            | Self::VimMoveWordEnd
            | Self::VimMoveBigWordForward
            | Self::VimMoveBigWordBackward
            | Self::VimMoveBigWordEnd
            | Self::VimMoveLineStart
            | Self::VimMoveFirstNonBlank
            | Self::VimMoveLineEnd
            | Self::VimMoveDocStart
            | Self::VimMoveDocEnd
            | Self::VimMoveLineNumber
            | Self::VimMoveParagraphForward
            | Self::VimMoveParagraphBackward
            | Self::VimMoveMatchingBracket
            | Self::VimFindCharForward
            | Self::VimFindCharBackward
            | Self::VimTillCharForward
            | Self::VimTillCharBackward
            | Self::VimRepeatFind
            | Self::VimRepeatFindReverse
            | Self::VimIndentMotion
            | Self::VimIndentLine
            | Self::VimOutdentMotion
            | Self::VimOutdentLine
            | Self::VimUndo
            | Self::VimRedo
            | Self::VimRepeatLast
            | Self::VimJoinLines
            | Self::VimReplaceChar
            | Self::VimSearchForward
            | Self::VimSearchBackward
            | Self::VimSearchNext
            | Self::VimSearchPrev
            | Self::EmacsMoveNextLine
            | Self::EmacsMovePrevLine
            | Self::EmacsMoveForwardChar
            | Self::EmacsMoveBackwardChar
            | Self::EmacsMoveLineStart
            | Self::EmacsMoveLineEnd
            | Self::EmacsMoveForwardWord
            | Self::EmacsMoveBackwardWord
            | Self::EmacsMoveDocStart
            | Self::EmacsMoveDocEnd
            | Self::EmacsScrollUp
            | Self::EmacsScrollDown
            | Self::EmacsRecenter
            | Self::EmacsDeleteForwardChar
            | Self::EmacsSetMark
            | Self::EmacsExchangePointAndMark
            | Self::EmacsPopMark
            | Self::EmacsKeyboardQuit
            | Self::EmacsUndo
            | Self::EmacsIsearchForward
            | Self::EmacsIsearchBackward
            | Self::EmacsFindFile
            | Self::EmacsSwitchBuffer
            | Self::EmacsSplitWindowBelow
            | Self::EmacsSplitWindowRight
            | Self::EmacsDeleteOtherWindows
            | Self::EmacsOtherWindow
            | Self::EmacsTogglePreview => false,
        }
    }
}

impl fmt::Display for CommandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CommandId {
    type Err = KeymapError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        CommandRegistry::global()
            .resolve(s)
            .ok_or_else(|| KeymapError::UnknownCommandId(s.to_owned()))
    }
}

impl Serialize for CommandId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CommandId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        CommandId::from_str(&raw).map_err(serde::de::Error::custom)
    }
}

pub struct CommandRegistry {
    by_id: HashMap<CommandId, &'static CommandDescriptor>,
    by_name: HashMap<&'static str, CommandId>,
}

static GLOBAL_REGISTRY: OnceLock<CommandRegistry> = OnceLock::new();

impl CommandRegistry {
    pub fn global() -> &'static Self {
        GLOBAL_REGISTRY.get_or_init(Self::new)
    }

    fn new() -> Self {
        let mut by_id = HashMap::with_capacity(COMMAND_DESCRIPTORS.len());
        let mut by_name = HashMap::with_capacity(COMMAND_DESCRIPTORS.len());
        for desc in COMMAND_DESCRIPTORS {
            by_id.insert(desc.id, desc);
            by_name.insert(desc.canonical_id, desc.id);
        }
        Self { by_id, by_name }
    }

    pub fn all(&self) -> &'static [CommandDescriptor] {
        COMMAND_DESCRIPTORS
    }

    pub fn get(&self, id: CommandId) -> Option<&'static CommandDescriptor> {
        self.by_id.get(&id).copied()
    }

    pub fn resolve(&self, canonical_id: &str) -> Option<CommandId> {
        self.by_name.get(canonical_id).copied()
    }

    pub fn by_category(&self, category: CommandCategory) -> Vec<&'static CommandDescriptor> {
        COMMAND_DESCRIPTORS
            .iter()
            .filter(|d| d.category == category)
            .collect()
    }
}
