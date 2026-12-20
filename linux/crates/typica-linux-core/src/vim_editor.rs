use std::collections::BTreeMap;
use typica_keymap::{
    CommandId, CommandInvocation, CommandTarget, KeymapMode, RegisterContentKind, RegisterEntry,
    TextObjectKind, TextObjectScope, VimMode, VimMotion, VimOperator, VimTextObject,
};

use crate::layout::{TextBufferEdit, TextBufferTransform, indent_text_lines, outdent_text_lines};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LastFindChar {
    ch: char,
    forward: bool,
    till: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct RepeatableEdit {
    invocation: CommandInvocation,
    visual_char_len: Option<usize>,
    deleted_before_insert: usize,
    deleted_after_insert: usize,
    inserted_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct InsertRecordingSession {
    entry_invocation: CommandInvocation,
    visual_char_len: Option<usize>,
    is_mutating_entry: bool,
    start_buffer: String,
    start_cursor: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VimEditorOutcome {
    pub handled: bool,
    pub transform: Option<TextBufferTransform>,
    pub selection: Option<(usize, usize)>,
    pub clipboard_write: Option<String>,
    pub paste_system_clipboard: Option<bool>,
    pub updated_registers: Vec<(Option<char>, RegisterEntry, bool)>,
}

#[derive(Debug, Clone, Default)]
pub struct VimEditorState {
    registers: BTreeMap<char, RegisterEntry>,
    last_find_char: Option<LastFindChar>,
    last_repeatable_edit: Option<RepeatableEdit>,
    pending_insert_session: Option<InsertRecordingSession>,
    visual_anchor: Option<usize>,
    visual_head: Option<usize>,
    is_replaying_repeat: bool,
    active_vim_mode: VimMode,
}

impl VimEditorState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, name: char) -> Option<&RegisterEntry> {
        self.registers.get(&name)
    }

    pub fn sync_mode(&mut self, mode: VimMode) {
        if self.active_vim_mode != mode {
            if self.active_vim_mode == VimMode::Insert && mode != VimMode::Insert {
                self.pending_insert_session = None;
            }
            if !matches!(mode, VimMode::Visual | VimMode::VisualLine) {
                self.clear_visual_selection();
            }
            self.active_vim_mode = mode;
        }
    }

    pub fn clear_transient_state(&mut self) {
        self.pending_insert_session = None;
        self.clear_visual_selection();
        self.active_vim_mode = VimMode::Normal;
    }

    fn clear_visual_selection(&mut self) {
        self.visual_anchor = None;
        self.visual_head = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute(
        &mut self,
        text: &str,
        cursor_char: usize,
        selection_len: usize,
        editable: bool,
        keymap_mode: KeymapMode,
        vim_mode_after: VimMode,
        invocation: &CommandInvocation,
    ) -> VimEditorOutcome {
        let previous_vim_mode = self.active_vim_mode;
        if keymap_mode != KeymapMode::Vim {
            self.pending_insert_session = None;
            self.clear_visual_selection();
        }

        let outcome = self.execute_inner(
            text,
            cursor_char,
            selection_len,
            editable,
            keymap_mode,
            previous_vim_mode,
            vim_mode_after,
            invocation,
        );

        self.active_vim_mode = if keymap_mode == KeymapMode::Vim {
            vim_mode_after
        } else {
            VimMode::Normal
        };
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_inner(
        &mut self,
        text: &str,
        cursor_char: usize,
        selection_len: usize,
        editable: bool,
        keymap_mode: KeymapMode,
        previous_vim_mode: VimMode,
        vim_mode_after: VimMode,
        invocation: &CommandInvocation,
    ) -> VimEditorOutcome {
        let count = invocation.count.max(1) as usize;
        self.track_last_find_char(invocation);

        if invocation.command == CommandId::EditorInsertNewline {
            return self.handle_insert_newline(text, cursor_char, selection_len, editable, count);
        }

        if let Some((op, synthetic_target)) = resolve_operator_and_target(invocation) {
            let mut effective_inv = invocation.clone();
            if effective_inv.operator.is_none() {
                effective_inv.operator = Some(op);
            }
            if effective_inv.target.is_none() {
                effective_inv.target = synthetic_target;
            }
            let outcome = self.execute_operator(
                op,
                &effective_inv,
                count,
                text,
                cursor_char,
                selection_len,
                editable,
                previous_vim_mode,
            );
            if outcome.handled && op != VimOperator::Yank && !self.is_replaying_repeat {
                let is_mutating_ok = match &outcome.transform {
                    Some(t) => t.changed || op == VimOperator::Change,
                    None => false,
                };
                if is_mutating_ok {
                    let mut recorded_inv = effective_inv.clone();
                    let mut visual_char_len = None;
                    if matches!(previous_vim_mode, VimMode::VisualLine)
                        && recorded_inv.target == Some(CommandTarget::Line)
                    {
                        let lines = count_lines_in_selection(text, cursor_char, selection_len);
                        recorded_inv.count = lines as u32;
                    } else if previous_vim_mode == VimMode::Visual
                        && recorded_inv.target.is_none()
                        && selection_len > 0
                    {
                        let total = text.chars().count();
                        let start = cursor_char.min(total);
                        let end = start.saturating_add(selection_len).min(total);
                        let len = end.saturating_sub(start);
                        if len > 0 {
                            visual_char_len = Some(len);
                        }
                    }
                    self.last_repeatable_edit = Some(RepeatableEdit {
                        invocation: recorded_inv.clone(),
                        visual_char_len,
                        deleted_before_insert: 0,
                        deleted_after_insert: 0,
                        inserted_text: (op == VimOperator::Change).then(String::new),
                    });
                    if op == VimOperator::Change
                        && keymap_mode == KeymapMode::Vim
                        && let Some(ref t) = outcome.transform
                    {
                        self.begin_insert_recording(
                            &recorded_inv,
                            visual_char_len,
                            true,
                            &t.content,
                            t.cursor_offset,
                        );
                    }
                }
            }
            self.clear_visual_selection();
            return outcome;
        }

        match invocation.command {
            CommandId::VimEnterNormal => {
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                let next_pos = if previous_vim_mode == VimMode::Insert {
                    self.finish_insert_recording(text, pos);
                    retreat_cursor_after_leaving_insert(&chars, pos)
                } else if matches!(previous_vim_mode, VimMode::Visual | VimMode::VisualLine) {
                    self.visual_head.unwrap_or(pos).min(chars.len())
                } else {
                    pos
                };
                self.clear_visual_selection();
                VimEditorOutcome {
                    handled: true,
                    selection: Some((next_pos, 0)),
                    ..Default::default()
                }
            }
            CommandId::VimEnterInsert => {
                self.clear_visual_selection();
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                if keymap_mode == KeymapMode::Vim && !self.is_replaying_repeat {
                    self.begin_insert_recording(invocation, None, false, text, pos);
                }
                VimEditorOutcome {
                    handled: true,
                    selection: Some((pos, 0)),
                    ..Default::default()
                }
            }
            CommandId::VimEnterInsertAfter => {
                self.clear_visual_selection();
                let chars: Vec<char> = text.chars().collect();
                let mut pos = cursor_char.min(chars.len());
                let line_end = line_content_end_at(&chars, pos);
                if pos < line_end {
                    pos += 1;
                }
                if keymap_mode == KeymapMode::Vim && !self.is_replaying_repeat {
                    self.begin_insert_recording(invocation, None, false, text, pos);
                }
                VimEditorOutcome {
                    handled: true,
                    selection: Some((pos, 0)),
                    ..Default::default()
                }
            }
            CommandId::VimEnterInsertLineStart => {
                self.clear_visual_selection();
                let chars: Vec<char> = text.chars().collect();
                let pos = first_non_blank_at(&chars, cursor_char.min(chars.len()));
                if keymap_mode == KeymapMode::Vim && !self.is_replaying_repeat {
                    self.begin_insert_recording(invocation, None, false, text, pos);
                }
                VimEditorOutcome {
                    handled: true,
                    selection: Some((pos, 0)),
                    ..Default::default()
                }
            }
            CommandId::VimEnterInsertLineEnd => {
                self.clear_visual_selection();
                let chars: Vec<char> = text.chars().collect();
                let pos = line_content_end_at(&chars, cursor_char.min(chars.len()));
                if keymap_mode == KeymapMode::Vim && !self.is_replaying_repeat {
                    self.begin_insert_recording(invocation, None, false, text, pos);
                }
                VimEditorOutcome {
                    handled: true,
                    selection: Some((pos, 0)),
                    ..Default::default()
                }
            }
            CommandId::VimOpenLineBelow => {
                self.clear_visual_selection();
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                let line_end = line_content_end_at(&chars, pos);
                let mut updated_chars = chars.clone();
                updated_chars.insert(line_end, '\n');
                let updated: String = updated_chars.into_iter().collect();
                let new_cursor = line_end + 1;
                let transform = TextBufferTransform {
                    content: updated.clone(),
                    cursor_offset: new_cursor,
                    selection_len: 0,
                    edits: vec![TextBufferEdit {
                        char_start: line_end,
                        char_end: line_end,
                        replacement: "\n".to_string(),
                    }],
                    changed: true,
                };
                if keymap_mode == KeymapMode::Vim && !self.is_replaying_repeat {
                    self.last_repeatable_edit = Some(RepeatableEdit {
                        invocation: invocation.clone(),
                        visual_char_len: None,
                        deleted_before_insert: 0,
                        deleted_after_insert: 0,
                        inserted_text: Some(String::new()),
                    });
                    self.begin_insert_recording(invocation, None, true, &updated, new_cursor);
                }
                VimEditorOutcome {
                    handled: true,
                    transform: Some(transform),
                    ..Default::default()
                }
            }
            CommandId::VimOpenLineAbove => {
                self.clear_visual_selection();
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                let line_start = line_start_at(&chars, pos);
                let mut updated_chars = chars.clone();
                updated_chars.insert(line_start, '\n');
                let updated: String = updated_chars.into_iter().collect();
                let new_cursor = line_start;
                let transform = TextBufferTransform {
                    content: updated.clone(),
                    cursor_offset: new_cursor,
                    selection_len: 0,
                    edits: vec![TextBufferEdit {
                        char_start: line_start,
                        char_end: line_start,
                        replacement: "\n".to_string(),
                    }],
                    changed: true,
                };
                if keymap_mode == KeymapMode::Vim && !self.is_replaying_repeat {
                    self.last_repeatable_edit = Some(RepeatableEdit {
                        invocation: invocation.clone(),
                        visual_char_len: None,
                        deleted_before_insert: 0,
                        deleted_after_insert: 0,
                        inserted_text: Some(String::new()),
                    });
                    self.begin_insert_recording(invocation, None, true, &updated, new_cursor);
                }
                VimEditorOutcome {
                    handled: true,
                    transform: Some(transform),
                    ..Default::default()
                }
            }
            CommandId::VimEnterVisual => {
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                if let Some(CommandTarget::TextObject(obj)) = invocation.target {
                    let obj_pos =
                        if matches!(previous_vim_mode, VimMode::Visual | VimMode::VisualLine) {
                            self.visual_head.unwrap_or(pos).min(chars.len())
                        } else {
                            pos
                        };
                    if let Some((start, end)) =
                        resolve_text_object_range(obj, &chars, obj_pos, count)
                    {
                        self.visual_anchor = Some(start);
                        let head = if end > start { end - 1 } else { start };
                        self.visual_head = Some(head);
                        return VimEditorOutcome {
                            handled: true,
                            selection: Some((start, end.saturating_sub(start))),
                            ..Default::default()
                        };
                    }
                }
                if matches!(previous_vim_mode, VimMode::Visual | VimMode::VisualLine)
                    && let (Some(anchor), Some(head)) = (self.visual_anchor, self.visual_head)
                {
                    let (start, len) = inclusive_visual_range(&chars, anchor, head);
                    return VimEditorOutcome {
                        handled: true,
                        selection: Some((start, len)),
                        ..Default::default()
                    };
                }
                self.visual_anchor = Some(pos);
                self.visual_head = Some(pos);
                let len = usize::from(pos < chars.len());
                VimEditorOutcome {
                    handled: true,
                    selection: Some((pos, len)),
                    ..Default::default()
                }
            }
            CommandId::VimEnterVisualLine => {
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                if matches!(previous_vim_mode, VimMode::Visual | VimMode::VisualLine)
                    && let (Some(anchor), Some(head)) = (self.visual_anchor, self.visual_head)
                {
                    let (start, len) = linewise_visual_range(&chars, anchor, head);
                    return VimEditorOutcome {
                        handled: true,
                        selection: Some((start, len)),
                        ..Default::default()
                    };
                }
                self.visual_anchor = Some(pos);
                self.visual_head = Some(pos);
                let (start, len) = linewise_visual_range(&chars, pos, pos);
                VimEditorOutcome {
                    handled: true,
                    selection: Some((start, len)),
                    ..Default::default()
                }
            }
            CommandId::VimEnterCommand => VimEditorOutcome {
                handled: true,
                ..Default::default()
            },
            CommandId::VimDeleteChar => {
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                self.record_non_insert_repeatable(invocation);
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                let line_end = line_content_end_at(&chars, pos);
                let del_end = pos.saturating_add(count).min(line_end);
                if del_end <= pos {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let deleted: String = chars[pos..del_end].iter().collect();
                let mut updated_chars = chars;
                updated_chars.drain(pos..del_end);
                let updated: String = updated_chars.into_iter().collect();
                let mut outcome = VimEditorOutcome {
                    handled: true,
                    transform: Some(TextBufferTransform {
                        content: updated,
                        cursor_offset: pos,
                        selection_len: 0,
                        edits: vec![TextBufferEdit {
                            char_start: pos,
                            char_end: del_end,
                            replacement: String::new(),
                        }],
                        changed: true,
                    }),
                    ..Default::default()
                };
                self.apply_register_store(
                    invocation.register,
                    deleted,
                    RegisterContentKind::Charwise,
                    false,
                    &mut outcome,
                );
                outcome
            }
            CommandId::VimDeleteCharBackward => {
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                self.record_non_insert_repeatable(invocation);
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                let line_start = line_start_at(&chars, pos);
                let del_start = pos.saturating_sub(count).max(line_start);
                if pos <= del_start {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let deleted: String = chars[del_start..pos].iter().collect();
                let mut updated_chars = chars;
                updated_chars.drain(del_start..pos);
                let updated: String = updated_chars.into_iter().collect();
                let mut outcome = VimEditorOutcome {
                    handled: true,
                    transform: Some(TextBufferTransform {
                        content: updated,
                        cursor_offset: del_start,
                        selection_len: 0,
                        edits: vec![TextBufferEdit {
                            char_start: del_start,
                            char_end: pos,
                            replacement: String::new(),
                        }],
                        changed: true,
                    }),
                    ..Default::default()
                };
                self.apply_register_store(
                    invocation.register,
                    deleted,
                    RegisterContentKind::Charwise,
                    false,
                    &mut outcome,
                );
                outcome
            }
            CommandId::VimReplaceChar => {
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let Some(ch) = invocation.char_arg else {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                };
                let chars: Vec<char> = text.chars().collect();
                let pos = cursor_char.min(chars.len());
                let line_end = line_content_end_at(&chars, pos);
                let rep_end = pos.saturating_add(count).min(line_end);
                if rep_end <= pos {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                self.record_non_insert_repeatable(invocation);
                let repl_len = rep_end - pos;
                let replacement: String = std::iter::repeat_n(ch, repl_len).collect();
                let mut updated_chars = chars;
                updated_chars.splice(pos..rep_end, std::iter::repeat_n(ch, repl_len));
                let updated: String = updated_chars.into_iter().collect();
                let next_cursor = pos + repl_len - 1;
                VimEditorOutcome {
                    handled: true,
                    transform: Some(TextBufferTransform {
                        content: updated,
                        cursor_offset: next_cursor,
                        selection_len: 0,
                        edits: vec![TextBufferEdit {
                            char_start: pos,
                            char_end: rep_end,
                            replacement,
                        }],
                        changed: true,
                    }),
                    ..Default::default()
                }
            }
            CommandId::VimJoinLines => {
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                self.record_non_insert_repeatable(invocation);
                self.join_lines(text, cursor_char, count)
            }
            CommandId::VimPutAfter => {
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                self.record_non_insert_repeatable(invocation);
                self.put_from_register(invocation, true, text, cursor_char, count)
            }
            CommandId::VimPutBefore => {
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                self.record_non_insert_repeatable(invocation);
                self.put_from_register(invocation, false, text, cursor_char, count)
            }
            CommandId::VimRepeatLast => {
                if !editable {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let Some(last) = self.last_repeatable_edit.clone() else {
                    return VimEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                };
                self.replay_repeatable_edit(
                    &last,
                    count,
                    invocation.count > 1,
                    text,
                    cursor_char,
                    selection_len,
                    editable,
                    keymap_mode,
                    previous_vim_mode,
                )
            }
            _ => {
                if let Some(motion) = resolve_motion(invocation) {
                    let chars: Vec<char> = text.chars().collect();
                    let base_pos =
                        if matches!(vim_mode_after, VimMode::Visual | VimMode::VisualLine) {
                            self.visual_head.unwrap_or(cursor_char).min(chars.len())
                        } else {
                            cursor_char.min(chars.len())
                        };
                    let new_pos = self.resolve_standalone_motion(&chars, base_pos, motion, count);
                    if vim_mode_after == VimMode::Visual
                        && let Some(anchor) = self.visual_anchor
                    {
                        self.visual_head = Some(new_pos);
                        let (start, len) = inclusive_visual_range(&chars, anchor, new_pos);
                        return VimEditorOutcome {
                            handled: true,
                            selection: Some((start, len)),
                            ..Default::default()
                        };
                    }
                    if vim_mode_after == VimMode::VisualLine
                        && let Some(anchor) = self.visual_anchor
                    {
                        self.visual_head = Some(new_pos);
                        let (start, len) = linewise_visual_range(&chars, anchor, new_pos);
                        return VimEditorOutcome {
                            handled: true,
                            selection: Some((start, len)),
                            ..Default::default()
                        };
                    }
                    return VimEditorOutcome {
                        handled: true,
                        selection: Some((new_pos, 0)),
                        ..Default::default()
                    };
                }
                VimEditorOutcome::default()
            }
        }
    }

    fn handle_insert_newline(
        &mut self,
        text: &str,
        cursor_char: usize,
        selection_len: usize,
        editable: bool,
        count: usize,
    ) -> VimEditorOutcome {
        if !editable {
            return VimEditorOutcome {
                handled: true,
                ..Default::default()
            };
        }
        let chars: Vec<char> = text.chars().collect();
        let total = chars.len();
        let sel_start = cursor_char.min(total);
        let sel_end = sel_start.saturating_add(selection_len).min(total);
        let replacement: String = std::iter::repeat_n('\n', count.max(1)).collect();
        let repl_chars = replacement.chars().count();
        let mut updated_chars = Vec::with_capacity(total - (sel_end - sel_start) + repl_chars);
        updated_chars.extend_from_slice(&chars[..sel_start]);
        updated_chars.extend(replacement.chars());
        updated_chars.extend_from_slice(&chars[sel_end..]);
        let updated: String = updated_chars.into_iter().collect();
        VimEditorOutcome {
            handled: true,
            transform: Some(TextBufferTransform {
                content: updated,
                cursor_offset: sel_start + repl_chars,
                selection_len: 0,
                edits: vec![TextBufferEdit {
                    char_start: sel_start,
                    char_end: sel_end,
                    replacement,
                }],
                changed: true,
            }),
            ..Default::default()
        }
    }

    fn track_last_find_char(&mut self, invocation: &CommandInvocation) {
        if let Some(ch) = invocation.char_arg {
            match invocation.command {
                CommandId::VimFindCharForward => {
                    self.last_find_char = Some(LastFindChar {
                        ch,
                        forward: true,
                        till: false,
                    });
                    return;
                }
                CommandId::VimFindCharBackward => {
                    self.last_find_char = Some(LastFindChar {
                        ch,
                        forward: false,
                        till: false,
                    });
                    return;
                }
                CommandId::VimTillCharForward => {
                    self.last_find_char = Some(LastFindChar {
                        ch,
                        forward: true,
                        till: true,
                    });
                    return;
                }
                CommandId::VimTillCharBackward => {
                    self.last_find_char = Some(LastFindChar {
                        ch,
                        forward: false,
                        till: true,
                    });
                    return;
                }
                _ => {}
            }
        }
        if let Some(CommandTarget::Motion(motion)) = invocation.target {
            match motion {
                VimMotion::FindCharForward(ch) => {
                    self.last_find_char = Some(LastFindChar {
                        ch,
                        forward: true,
                        till: false,
                    });
                }
                VimMotion::FindCharBackward(ch) => {
                    self.last_find_char = Some(LastFindChar {
                        ch,
                        forward: false,
                        till: false,
                    });
                }
                VimMotion::TillCharForward(ch) => {
                    self.last_find_char = Some(LastFindChar {
                        ch,
                        forward: true,
                        till: true,
                    });
                }
                VimMotion::TillCharBackward(ch) => {
                    self.last_find_char = Some(LastFindChar {
                        ch,
                        forward: false,
                        till: true,
                    });
                }
                _ => {}
            }
        }
    }

    fn apply_register_store(
        &mut self,
        register: Option<char>,
        content: String,
        kind: RegisterContentKind,
        is_yank: bool,
        outcome: &mut VimEditorOutcome,
    ) {
        if register == Some('_') {
            return;
        }
        let entry = RegisterEntry { content, kind };
        self.registers.insert('"', entry.clone());
        if is_yank {
            self.registers.insert('0', entry.clone());
        }
        if let Some(reg) = register {
            if reg.is_ascii_uppercase() {
                let lower = reg.to_ascii_lowercase();
                let mut combined = self
                    .registers
                    .get(&lower)
                    .map(|e| e.content.clone())
                    .unwrap_or_default();
                combined.push_str(&entry.content);
                let appended = RegisterEntry {
                    content: combined,
                    kind: entry.kind,
                };
                self.registers.insert(lower, appended.clone());
                self.registers.insert('"', appended);
            } else if reg != '"' {
                self.registers.insert(reg, entry.clone());
            }
            if reg == '+' || reg == '*' {
                outcome.clipboard_write = Some(entry.content.clone());
            }
        }
        outcome.updated_registers.push((register, entry, is_yank));
    }

    fn begin_insert_recording(
        &mut self,
        entry_invocation: &CommandInvocation,
        visual_char_len: Option<usize>,
        is_mutating_entry: bool,
        buffer_text: &str,
        cursor_char: usize,
    ) {
        if self.is_replaying_repeat {
            return;
        }
        self.pending_insert_session = Some(InsertRecordingSession {
            entry_invocation: entry_invocation.clone(),
            visual_char_len,
            is_mutating_entry,
            start_buffer: buffer_text.to_string(),
            start_cursor: cursor_char,
        });
    }

    fn finish_insert_recording(&mut self, end_buffer: &str, end_cursor: usize) {
        let Some(session) = self.pending_insert_session.take() else {
            return;
        };
        if end_buffer == session.start_buffer && !session.is_mutating_entry {
            return;
        }
        let (deleted_before, deleted_after, inserted_text) = extract_insert_session_delta(
            &session.start_buffer,
            session.start_cursor,
            end_buffer,
            end_cursor,
        );
        if session.is_mutating_entry
            || deleted_before > 0
            || deleted_after > 0
            || !inserted_text.is_empty()
        {
            self.last_repeatable_edit = Some(RepeatableEdit {
                invocation: session.entry_invocation,
                visual_char_len: session.visual_char_len,
                deleted_before_insert: deleted_before,
                deleted_after_insert: deleted_after,
                inserted_text: Some(inserted_text),
            });
        }
    }

    fn record_non_insert_repeatable(&mut self, invocation: &CommandInvocation) {
        if !self.is_replaying_repeat {
            self.last_repeatable_edit = Some(RepeatableEdit {
                invocation: invocation.clone(),
                visual_char_len: None,
                deleted_before_insert: 0,
                deleted_after_insert: 0,
                inserted_text: None,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn replay_repeatable_edit(
        &mut self,
        edit: &RepeatableEdit,
        repeat_count: usize,
        has_explicit_count: bool,
        text: &str,
        cursor_char: usize,
        selection_len: usize,
        editable: bool,
        keymap_mode: KeymapMode,
        previous_vim_mode: VimMode,
    ) -> VimEditorOutcome {
        self.is_replaying_repeat = true;
        let result = self.replay_repeatable_edit_inner(
            edit,
            repeat_count,
            has_explicit_count,
            text,
            cursor_char,
            selection_len,
            editable,
            keymap_mode,
            previous_vim_mode,
        );
        self.is_replaying_repeat = false;
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn replay_repeatable_edit_inner(
        &mut self,
        edit: &RepeatableEdit,
        repeat_count: usize,
        has_explicit_count: bool,
        text: &str,
        cursor_char: usize,
        selection_len: usize,
        editable: bool,
        keymap_mode: KeymapMode,
        previous_vim_mode: VimMode,
    ) -> VimEditorOutcome {
        let mut replayed = edit.invocation.clone();
        if has_explicit_count {
            replayed.count = repeat_count.max(1) as u32;
        }
        let (replay_prev_mode, replay_sel_len) = if let Some(char_len) = edit.visual_char_len {
            let len = if has_explicit_count {
                repeat_count.max(1)
            } else {
                char_len
            };
            (VimMode::Visual, len)
        } else {
            (previous_vim_mode, selection_len)
        };

        let Some(ref inserted) = edit.inserted_text else {
            return self.execute_inner(
                text,
                cursor_char,
                replay_sel_len,
                editable,
                keymap_mode,
                replay_prev_mode,
                VimMode::Normal,
                &replayed,
            );
        };

        if replayed.operator.is_some() || resolve_operator_and_target(&replayed).is_some() {
            let first = self.execute_inner(
                text,
                cursor_char,
                replay_sel_len,
                editable,
                keymap_mode,
                replay_prev_mode,
                VimMode::Insert,
                &replayed,
            );
            let Some(first_t) = first.transform else {
                return first;
            };
            let (after_text, after_cursor) = apply_recorded_insert(
                &first_t.content,
                first_t.cursor_offset,
                edit.deleted_before_insert,
                edit.deleted_after_insert,
                inserted,
            );
            let after_chars: Vec<char> = after_text.chars().collect();
            let final_cursor = retreat_cursor_after_leaving_insert(&after_chars, after_cursor);
            return VimEditorOutcome {
                handled: true,
                transform: Some(build_diff_transform(text, &after_text, final_cursor)),
                clipboard_write: first.clipboard_write,
                updated_registers: first.updated_registers,
                ..Default::default()
            };
        }

        if matches!(
            replayed.command,
            CommandId::VimOpenLineBelow | CommandId::VimOpenLineAbove
        ) {
            let times = if has_explicit_count { repeat_count } else { 1 };
            let mut cur_text = text.to_string();
            let mut cur_cursor = cursor_char;
            for _ in 0..times {
                let opened = self.execute_inner(
                    &cur_text,
                    cur_cursor,
                    0,
                    editable,
                    keymap_mode,
                    VimMode::Normal,
                    VimMode::Insert,
                    &replayed,
                );
                if let Some(t) = opened.transform {
                    cur_text = t.content;
                    cur_cursor = t.cursor_offset;
                }
                let (next_text, next_cursor) = apply_recorded_insert(
                    &cur_text,
                    cur_cursor,
                    edit.deleted_before_insert,
                    edit.deleted_after_insert,
                    inserted,
                );
                let next_chars: Vec<char> = next_text.chars().collect();
                cur_text = next_text;
                cur_cursor = retreat_cursor_after_leaving_insert(&next_chars, next_cursor);
            }
            return VimEditorOutcome {
                handled: true,
                transform: Some(build_diff_transform(text, &cur_text, cur_cursor)),
                ..Default::default()
            };
        }

        let entry = self.execute_inner(
            text,
            cursor_char,
            0,
            editable,
            keymap_mode,
            VimMode::Normal,
            VimMode::Insert,
            &replayed,
        );
        let mut cur_text = text.to_string();
        let mut cur_cursor = entry.selection.map(|(c, _)| c).unwrap_or(cursor_char);
        let times = if has_explicit_count {
            repeat_count
        } else {
            replayed.count.max(1) as usize
        };
        if edit.deleted_before_insert > 0 || edit.deleted_after_insert > 0 || !inserted.is_empty() {
            for _ in 0..times {
                let (next_text, next_cursor) = apply_recorded_insert(
                    &cur_text,
                    cur_cursor,
                    edit.deleted_before_insert,
                    edit.deleted_after_insert,
                    inserted,
                );
                cur_text = next_text;
                cur_cursor = next_cursor;
            }
        }
        let final_chars: Vec<char> = cur_text.chars().collect();
        let final_cursor = retreat_cursor_after_leaving_insert(&final_chars, cur_cursor);
        VimEditorOutcome {
            handled: true,
            transform: Some(build_diff_transform(text, &cur_text, final_cursor)),
            ..Default::default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_operator(
        &mut self,
        op: VimOperator,
        invocation: &CommandInvocation,
        count: usize,
        text: &str,
        cursor_char: usize,
        selection_len: usize,
        editable: bool,
        previous_vim_mode: VimMode,
    ) -> VimEditorOutcome {
        if !editable && op != VimOperator::Yank {
            return VimEditorOutcome {
                handled: true,
                ..Default::default()
            };
        }

        let chars: Vec<char> = text.chars().collect();
        let total = chars.len();
        let loc = cursor_char.min(total);

        let affected: Option<(usize, usize, bool)> =
            if matches!(previous_vim_mode, VimMode::Visual | VimMode::VisualLine)
                && selection_len > 0
                && (invocation.target.is_none() || invocation.target == Some(CommandTarget::Line))
            {
                let start = loc;
                let end = start.saturating_add(selection_len).min(total);
                Some((start, end, previous_vim_mode == VimMode::VisualLine))
            } else if let Some(target) = invocation.target {
                match target {
                    CommandTarget::Line => {
                        let (s, e) = linewise_range(&chars, loc, count);
                        Some((s, e, true))
                    }
                    CommandTarget::TextObject(obj) => {
                        resolve_text_object_range(obj, &chars, loc, count)
                            .map(|(s, e)| (s, e, obj.kind == TextObjectKind::Paragraph))
                    }
                    CommandTarget::Motion(motion) => {
                        self.resolve_operator_motion_range(motion, op, count, &chars, loc)
                    }
                }
            } else {
                None
            };

        let Some((range_start, range_end, linewise)) = affected else {
            return VimEditorOutcome {
                handled: true,
                ..Default::default()
            };
        };

        let is_empty_range = range_end <= range_start;
        if is_empty_range
            && !matches!(
                op,
                VimOperator::Change | VimOperator::Indent | VimOperator::Outdent
            )
        {
            return VimEditorOutcome {
                handled: true,
                ..Default::default()
            };
        }

        match op {
            VimOperator::Yank => {
                let mut yanked: String = chars[range_start..range_end].iter().collect();
                if linewise && !yanked.ends_with('\n') {
                    yanked.push('\n');
                }
                let kind = if linewise {
                    RegisterContentKind::Linewise
                } else {
                    RegisterContentKind::Charwise
                };
                let mut outcome = VimEditorOutcome {
                    handled: true,
                    selection: Some((range_start, 0)),
                    ..Default::default()
                };
                self.apply_register_store(invocation.register, yanked, kind, true, &mut outcome);
                outcome
            }
            VimOperator::Delete | VimOperator::Change => {
                let mut reg_text: String = chars[range_start..range_end].iter().collect();
                if linewise && !reg_text.ends_with('\n') {
                    reg_text.push('\n');
                }
                let kind = if linewise {
                    RegisterContentKind::Linewise
                } else {
                    RegisterContentKind::Charwise
                };

                let (del_start, del_end, next_cursor_raw) = if linewise {
                    if op == VimOperator::Change {
                        let c_end = if range_end > range_start && chars[range_end - 1] == '\n' {
                            range_end - 1
                        } else {
                            range_end
                        };
                        (range_start, c_end, range_start)
                    } else if range_end > range_start && chars[range_end - 1] == '\n' {
                        (range_start, range_end, range_start)
                    } else if range_start > 0 && chars[range_start - 1] == '\n' {
                        (range_start - 1, range_end, range_start - 1)
                    } else {
                        (range_start, range_end, range_start)
                    }
                } else {
                    (range_start, range_end, range_start)
                };

                let mut updated_chars = chars;
                updated_chars.drain(del_start..del_end);
                let next_cursor =
                    if linewise && op == VimOperator::Delete && !updated_chars.is_empty() {
                        let clamped = next_cursor_raw.min(updated_chars.len().saturating_sub(1));
                        let ls = line_start_at(&updated_chars, clamped);
                        if del_start < range_start {
                            ls
                        } else {
                            first_non_blank_at(&updated_chars, ls)
                        }
                    } else {
                        next_cursor_raw.min(updated_chars.len())
                    };
                let updated: String = updated_chars.into_iter().collect();
                let edits = if del_end > del_start {
                    vec![TextBufferEdit {
                        char_start: del_start,
                        char_end: del_end,
                        replacement: String::new(),
                    }]
                } else {
                    Vec::new()
                };
                let mut outcome = VimEditorOutcome {
                    handled: true,
                    transform: Some(TextBufferTransform {
                        content: updated,
                        cursor_offset: next_cursor,
                        selection_len: 0,
                        edits,
                        changed: del_end > del_start,
                    }),
                    ..Default::default()
                };
                if !reg_text.is_empty() {
                    self.apply_register_store(
                        invocation.register,
                        reg_text,
                        kind,
                        false,
                        &mut outcome,
                    );
                }
                outcome
            }
            VimOperator::Indent | VimOperator::Outdent => {
                let is_indent = op == VimOperator::Indent;
                let mut transform = if is_indent {
                    indent_text_lines(
                        text,
                        range_start,
                        range_end.saturating_sub(range_start),
                        2,
                        1,
                    )
                } else {
                    outdent_text_lines(
                        text,
                        range_start,
                        range_end.saturating_sub(range_start),
                        2,
                        1,
                    )
                };
                let updated_chars: Vec<char> = transform.content.chars().collect();
                let line_start =
                    line_start_at(&updated_chars, range_start.min(updated_chars.len()));
                transform.cursor_offset = first_non_blank_at(&updated_chars, line_start);
                transform.selection_len = 0;
                VimEditorOutcome {
                    handled: true,
                    transform: Some(transform),
                    ..Default::default()
                }
            }
        }
    }

    fn resolve_standalone_motion(
        &self,
        chars: &[char],
        loc: usize,
        motion: VimMotion,
        count: usize,
    ) -> usize {
        let total = chars.len();
        let pos = loc.min(total);
        match motion {
            VimMotion::Left => {
                let line_start = line_start_at(chars, pos);
                pos.saturating_sub(count).max(line_start)
            }
            VimMotion::Right => {
                let line_end = line_content_end_at(chars, pos);
                pos.saturating_add(count).min(line_end)
            }
            VimMotion::Down => move_vertical(chars, pos, count as isize),
            VimMotion::Up => move_vertical(chars, pos, -(count as isize)),
            VimMotion::LineStart => line_start_at(chars, pos),
            VimMotion::FirstNonBlank => first_non_blank_at(chars, pos),
            VimMotion::LineEnd => line_content_end_at(chars, pos),
            VimMotion::DocStart => 0,
            VimMotion::DocEnd => {
                if count > 1 {
                    location_of_line(chars, count)
                } else {
                    total
                }
            }
            VimMotion::LineNumber(line_num) => location_of_line(chars, line_num as usize),
            VimMotion::WordForward => move_word_forward(chars, pos, count, false),
            VimMotion::BigWordForward => move_word_forward(chars, pos, count, true),
            VimMotion::WordBackward => move_word_backward(chars, pos, count, false),
            VimMotion::BigWordBackward => move_word_backward(chars, pos, count, true),
            VimMotion::WordEnd => move_word_end(chars, pos, count, false),
            VimMotion::BigWordEnd => move_word_end(chars, pos, count, true),
            VimMotion::ParagraphForward => move_paragraph(chars, pos, count, true),
            VimMotion::ParagraphBackward => move_paragraph(chars, pos, count, false),
            VimMotion::MatchingBracket => find_matching_bracket(chars, pos).unwrap_or(pos),
            VimMotion::FindCharForward(ch) => {
                find_char_on_line(chars, pos, ch, true, false, false, count).unwrap_or(pos)
            }
            VimMotion::FindCharBackward(ch) => {
                find_char_on_line(chars, pos, ch, false, false, false, count).unwrap_or(pos)
            }
            VimMotion::TillCharForward(ch) => {
                find_char_on_line(chars, pos, ch, true, true, false, count).unwrap_or(pos)
            }
            VimMotion::TillCharBackward(ch) => {
                find_char_on_line(chars, pos, ch, false, true, false, count).unwrap_or(pos)
            }
            VimMotion::RepeatFind => self
                .last_find_char
                .and_then(|last| {
                    find_char_on_line(chars, pos, last.ch, last.forward, last.till, true, count)
                })
                .unwrap_or(pos),
            VimMotion::RepeatFindReverse => self
                .last_find_char
                .and_then(|last| {
                    find_char_on_line(chars, pos, last.ch, !last.forward, last.till, true, count)
                })
                .unwrap_or(pos),
        }
    }

    fn resolve_operator_motion_range(
        &self,
        motion: VimMotion,
        op: VimOperator,
        count: usize,
        chars: &[char],
        loc: usize,
    ) -> Option<(usize, usize, bool)> {
        let total = chars.len();
        match motion {
            VimMotion::Up
            | VimMotion::Down
            | VimMotion::DocStart
            | VimMotion::DocEnd
            | VimMotion::LineNumber(_)
            | VimMotion::ParagraphForward
            | VimMotion::ParagraphBackward => {
                let dest = self.resolve_standalone_motion(chars, loc, motion, count);
                let (s, len) = linewise_visual_range(chars, loc, dest);
                Some((s, s + len, true))
            }
            VimMotion::WordForward | VimMotion::BigWordForward if op == VimOperator::Change => {
                let big_word = motion == VimMotion::BigWordForward;
                let mut end = move_word_forward(chars, loc, count, big_word);
                if loc < total && !chars[loc].is_whitespace() {
                    while end > loc && matches!(chars[end - 1], ' ' | '\t' | '\n' | '\r') {
                        end -= 1;
                    }
                }
                Some((loc, end.max(loc), false))
            }
            VimMotion::WordForward | VimMotion::BigWordForward => {
                let big_word = motion == VimMotion::BigWordForward;
                let mid = if count > 1 {
                    move_word_forward(chars, loc, count - 1, big_word)
                } else {
                    loc
                };
                let mid_line_end = line_content_end_at(chars, mid);
                let mut dest = move_word_forward(chars, mid, 1, big_word);
                if mid < mid_line_end && dest > mid_line_end {
                    dest = mid_line_end;
                }
                Some((loc, dest.max(loc), false))
            }
            VimMotion::WordEnd | VimMotion::BigWordEnd => {
                let big_word = motion == VimMotion::BigWordEnd;
                let dest = move_word_end(chars, loc, count, big_word);
                let end = if dest < total { dest + 1 } else { dest };
                let lo = loc.min(end);
                let hi = loc.max(end);
                Some((lo, hi, false))
            }
            VimMotion::FindCharForward(ch) => {
                let dest = find_char_on_line(chars, loc, ch, true, false, false, count)?;
                let end = if dest < total { dest + 1 } else { dest };
                Some((loc.min(end), loc.max(end), false))
            }
            VimMotion::TillCharForward(ch) => {
                let dest = find_char_on_line(chars, loc, ch, true, true, false, count)?;
                let end = if dest < total { dest + 1 } else { dest };
                Some((loc.min(end), loc.max(end), false))
            }
            VimMotion::FindCharBackward(ch) => {
                let dest = find_char_on_line(chars, loc, ch, false, false, false, count)?;
                Some((loc.min(dest), loc.max(dest), false))
            }
            VimMotion::TillCharBackward(ch) => {
                let dest = find_char_on_line(chars, loc, ch, false, true, false, count)?;
                Some((loc.min(dest), loc.max(dest), false))
            }
            VimMotion::MatchingBracket => {
                let dest = find_matching_bracket(chars, loc)?;
                let lo = loc.min(dest);
                let hi = loc.max(dest);
                let end = if hi < total { hi + 1 } else { hi };
                Some((lo, end, false))
            }
            VimMotion::RepeatFind => {
                let last = self.last_find_char?;
                let dest =
                    find_char_on_line(chars, loc, last.ch, last.forward, last.till, true, count)?;
                if last.forward {
                    let end = if dest < total { dest + 1 } else { dest };
                    Some((loc.min(end), loc.max(end), false))
                } else {
                    Some((loc.min(dest), loc.max(dest), false))
                }
            }
            VimMotion::RepeatFindReverse => {
                let last = self.last_find_char?;
                let forward = !last.forward;
                let dest = find_char_on_line(chars, loc, last.ch, forward, last.till, true, count)?;
                if forward {
                    let end = if dest < total { dest + 1 } else { dest };
                    Some((loc.min(end), loc.max(end), false))
                } else {
                    Some((loc.min(dest), loc.max(dest), false))
                }
            }
            VimMotion::LineEnd => {
                let line_end = line_content_end_at(chars, loc);
                Some((loc.min(line_end), loc.max(line_end), false))
            }
            VimMotion::Left => {
                let line_start = line_start_at(chars, loc);
                let dest = loc.saturating_sub(count).max(line_start);
                Some((dest, loc, false))
            }
            VimMotion::Right => {
                let line_end = line_content_end_at(chars, loc);
                let dest = loc.saturating_add(count).min(line_end);
                Some((loc, dest, false))
            }
            VimMotion::LineStart => {
                let line_start = line_start_at(chars, loc);
                Some((line_start, loc.max(line_start), false))
            }
            VimMotion::FirstNonBlank => {
                let fnb = first_non_blank_at(chars, loc);
                Some((loc.min(fnb), loc.max(fnb), false))
            }
            VimMotion::WordBackward | VimMotion::BigWordBackward => {
                let dest = self.resolve_standalone_motion(chars, loc, motion, count);
                Some((dest.min(loc), dest.max(loc), false))
            }
        }
    }

    fn join_lines(&self, text: &str, cursor_char: usize, count: usize) -> VimEditorOutcome {
        let joins = if count <= 1 { 1 } else { count - 1 };
        let mut cur_chars: Vec<char> = text.chars().collect();
        let mut pos = cursor_char.min(cur_chars.len());
        let mut any_changed = false;

        for _ in 0..joins {
            let line_end = line_content_end_at(&cur_chars, pos);
            let full_end = full_line_end_at(&cur_chars, pos);
            if line_end >= full_end || full_end > cur_chars.len() {
                break;
            }
            let mut next_non_blank = full_end;
            while next_non_blank < cur_chars.len()
                && matches!(cur_chars[next_non_blank], ' ' | '\t')
            {
                next_non_blank += 1;
            }
            cur_chars.splice(line_end..next_non_blank, std::iter::once(' '));
            pos = line_end;
            any_changed = true;
        }

        if !any_changed {
            return VimEditorOutcome {
                handled: true,
                ..Default::default()
            };
        }
        let updated: String = cur_chars.into_iter().collect();
        VimEditorOutcome {
            handled: true,
            transform: Some(build_diff_transform(text, &updated, pos)),
            ..Default::default()
        }
    }

    fn put_from_register(
        &self,
        invocation: &CommandInvocation,
        after: bool,
        text: &str,
        cursor_char: usize,
        count: usize,
    ) -> VimEditorOutcome {
        let reg_key = invocation.register.unwrap_or('"');
        if reg_key == '+' || reg_key == '*' {
            return VimEditorOutcome {
                handled: true,
                paste_system_clipboard: Some(after),
                ..Default::default()
            };
        }
        let entry = if let Some(found) = self
            .registers
            .get(&reg_key)
            .or_else(|| {
                if invocation.register.is_none() {
                    self.registers.get(&'"')
                } else {
                    None
                }
            })
            .cloned()
        {
            found
        } else if let Some(ref arg_text) = invocation.text_arg
            && !arg_text.is_empty()
        {
            RegisterEntry {
                content: arg_text.clone(),
                kind: if arg_text.ends_with('\n') {
                    RegisterContentKind::Linewise
                } else {
                    RegisterContentKind::Charwise
                },
            }
        } else if invocation.register.is_none() {
            return VimEditorOutcome {
                handled: true,
                paste_system_clipboard: Some(after),
                ..Default::default()
            };
        } else {
            return VimEditorOutcome {
                handled: true,
                ..Default::default()
            };
        };

        if entry.content.is_empty() {
            return VimEditorOutcome {
                handled: true,
                ..Default::default()
            };
        }

        let chars: Vec<char> = text.chars().collect();
        let total = chars.len();
        let loc = cursor_char.min(total);

        if entry.kind == RegisterContentKind::Linewise {
            let payload_unit = if entry.content.ends_with('\n') {
                entry.content.clone()
            } else {
                format!("{}\n", entry.content)
            };
            let payload = payload_unit.repeat(count.max(1));
            let line_start = line_start_at(&chars, loc);
            let full_end = full_line_end_at(&chars, loc);
            let (insert_at, normalized, cursor_base) = if after {
                if full_end == total && (total == 0 || chars[total - 1] != '\n') {
                    let trimmed = payload.strip_suffix('\n').unwrap_or(&payload);
                    if total == 0 {
                        (0, trimmed.to_string(), 0)
                    } else {
                        (total, format!("\n{trimmed}"), total + 1)
                    }
                } else {
                    (full_end, payload, full_end)
                }
            } else {
                (line_start, payload, line_start)
            };
            let mut updated_chars = Vec::with_capacity(total + normalized.chars().count());
            updated_chars.extend_from_slice(&chars[..insert_at]);
            updated_chars.extend(normalized.chars());
            updated_chars.extend_from_slice(&chars[insert_at..]);
            let next_cursor = first_non_blank_at(&updated_chars, cursor_base);
            let updated: String = updated_chars.into_iter().collect();
            return VimEditorOutcome {
                handled: true,
                transform: Some(TextBufferTransform {
                    content: updated,
                    cursor_offset: next_cursor,
                    selection_len: 0,
                    edits: vec![TextBufferEdit {
                        char_start: insert_at,
                        char_end: insert_at,
                        replacement: normalized,
                    }],
                    changed: true,
                }),
                ..Default::default()
            };
        }

        let payload = entry.content.repeat(count.max(1));
        let payload_chars: Vec<char> = payload.chars().collect();
        let payload_len = payload_chars.len();
        let line_end = line_content_end_at(&chars, loc);
        let insert_at = if after && loc < line_end {
            loc + 1
        } else {
            loc
        };
        let mut updated_chars = Vec::with_capacity(total + payload_len);
        updated_chars.extend_from_slice(&chars[..insert_at]);
        updated_chars.extend(payload_chars);
        updated_chars.extend_from_slice(&chars[insert_at..]);
        let next_cursor = if payload_len > 0 {
            insert_at + payload_len - 1
        } else {
            insert_at
        };
        let updated: String = updated_chars.into_iter().collect();
        VimEditorOutcome {
            handled: true,
            transform: Some(TextBufferTransform {
                content: updated,
                cursor_offset: next_cursor,
                selection_len: 0,
                edits: vec![TextBufferEdit {
                    char_start: insert_at,
                    char_end: insert_at,
                    replacement: payload,
                }],
                changed: true,
            }),
            ..Default::default()
        }
    }
}

fn resolve_operator_and_target(
    invocation: &CommandInvocation,
) -> Option<(VimOperator, Option<CommandTarget>)> {
    if let Some(op) = invocation.operator {
        return Some((op, invocation.target));
    }
    match invocation.command {
        CommandId::VimDeleteLine => Some((VimOperator::Delete, Some(CommandTarget::Line))),
        CommandId::VimChangeLine => Some((VimOperator::Change, Some(CommandTarget::Line))),
        CommandId::VimYankLine => Some((VimOperator::Yank, Some(CommandTarget::Line))),
        CommandId::VimIndentLine => Some((VimOperator::Indent, Some(CommandTarget::Line))),
        CommandId::VimOutdentLine => Some((VimOperator::Outdent, Some(CommandTarget::Line))),
        CommandId::VimDeleteToLineEnd => Some((
            VimOperator::Delete,
            Some(CommandTarget::Motion(VimMotion::LineEnd)),
        )),
        CommandId::VimChangeToLineEnd => Some((
            VimOperator::Change,
            Some(CommandTarget::Motion(VimMotion::LineEnd)),
        )),
        CommandId::VimDeleteMotion => Some((VimOperator::Delete, invocation.target)),
        CommandId::VimChangeMotion => Some((VimOperator::Change, invocation.target)),
        CommandId::VimYankMotion => Some((VimOperator::Yank, invocation.target)),
        CommandId::VimIndentMotion => Some((VimOperator::Indent, invocation.target)),
        CommandId::VimOutdentMotion => Some((VimOperator::Outdent, invocation.target)),
        _ => None,
    }
}

fn resolve_motion(invocation: &CommandInvocation) -> Option<VimMotion> {
    if let Some(CommandTarget::Motion(motion)) = invocation.target {
        return Some(motion);
    }
    match invocation.command {
        CommandId::VimMoveLeft => Some(VimMotion::Left),
        CommandId::VimMoveRight => Some(VimMotion::Right),
        CommandId::VimMoveUp => Some(VimMotion::Up),
        CommandId::VimMoveDown => Some(VimMotion::Down),
        CommandId::VimMoveWordForward => Some(VimMotion::WordForward),
        CommandId::VimMoveWordBackward => Some(VimMotion::WordBackward),
        CommandId::VimMoveWordEnd => Some(VimMotion::WordEnd),
        CommandId::VimMoveBigWordForward => Some(VimMotion::BigWordForward),
        CommandId::VimMoveBigWordBackward => Some(VimMotion::BigWordBackward),
        CommandId::VimMoveBigWordEnd => Some(VimMotion::BigWordEnd),
        CommandId::VimMoveLineStart => Some(VimMotion::LineStart),
        CommandId::VimMoveFirstNonBlank => Some(VimMotion::FirstNonBlank),
        CommandId::VimMoveLineEnd => Some(VimMotion::LineEnd),
        CommandId::VimMoveDocStart => Some(VimMotion::DocStart),
        CommandId::VimMoveDocEnd => Some(VimMotion::DocEnd),
        CommandId::VimMoveLineNumber => Some(VimMotion::LineNumber(invocation.count.max(1))),
        CommandId::VimMoveParagraphForward => Some(VimMotion::ParagraphForward),
        CommandId::VimMoveParagraphBackward => Some(VimMotion::ParagraphBackward),
        CommandId::VimMoveMatchingBracket => Some(VimMotion::MatchingBracket),
        CommandId::VimFindCharForward => invocation.char_arg.map(VimMotion::FindCharForward),
        CommandId::VimFindCharBackward => invocation.char_arg.map(VimMotion::FindCharBackward),
        CommandId::VimTillCharForward => invocation.char_arg.map(VimMotion::TillCharForward),
        CommandId::VimTillCharBackward => invocation.char_arg.map(VimMotion::TillCharBackward),
        CommandId::VimRepeatFind => Some(VimMotion::RepeatFind),
        CommandId::VimRepeatFindReverse => Some(VimMotion::RepeatFindReverse),
        _ => None,
    }
}

fn line_start_at(chars: &[char], pos: usize) -> usize {
    let mut i = pos.min(chars.len());
    while i > 0 && chars[i - 1] != '\n' {
        i -= 1;
    }
    i
}

fn line_content_end_at(chars: &[char], pos: usize) -> usize {
    let start = line_start_at(chars, pos);
    let mut end = pos.min(chars.len());
    while end < chars.len() && chars[end] != '\n' {
        end += 1;
    }
    if end > start && chars[end - 1] == '\r' {
        end -= 1;
    }
    end
}

fn full_line_end_at(chars: &[char], pos: usize) -> usize {
    let mut end = pos.min(chars.len());
    while end < chars.len() && chars[end] != '\n' {
        end += 1;
    }
    if end < chars.len() && chars[end] == '\n' {
        end += 1;
    }
    end
}

fn first_non_blank_at(chars: &[char], pos: usize) -> usize {
    let start = line_start_at(chars, pos);
    let end = line_content_end_at(chars, pos);
    let mut i = start;
    while i < end && matches!(chars[i], ' ' | '\t') {
        i += 1;
    }
    i
}

fn linewise_range(chars: &[char], pos: usize, line_count: usize) -> (usize, usize) {
    let start = line_start_at(chars, pos);
    let mut end = full_line_end_at(chars, pos);
    for _ in 1..line_count.max(1) {
        if end >= chars.len() {
            break;
        }
        end = full_line_end_at(chars, end);
    }
    (start, end)
}

fn count_lines_in_selection(text: &str, cursor_char: usize, selection_len: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let total = chars.len();
    let start = cursor_char.min(total);
    let end = start.saturating_add(selection_len).min(total);
    let line_start = line_start_at(&chars, start);
    let last_probe = if end > start { end - 1 } else { start };
    let line_end = full_line_end_at(&chars, last_probe);
    let mut count = 1usize;
    let mut pos = full_line_end_at(&chars, line_start);
    while pos < line_end && pos < total {
        count += 1;
        pos = full_line_end_at(&chars, pos);
    }
    count
}

fn inclusive_visual_range(chars: &[char], anchor: usize, head: usize) -> (usize, usize) {
    let total = chars.len();
    let a = anchor.min(total);
    let h = head.min(total);
    let start = a.min(h);
    let end_base = a.max(h);
    let end = if end_base < total {
        end_base + 1
    } else {
        end_base
    };
    (start, end.saturating_sub(start))
}

fn linewise_visual_range(chars: &[char], anchor: usize, head: usize) -> (usize, usize) {
    let total = chars.len();
    let a = anchor.min(total);
    let h = head.min(total);
    let start = line_start_at(chars, a.min(h));
    let end = full_line_end_at(chars, a.max(h));
    (start, end.saturating_sub(start))
}

fn move_vertical(chars: &[char], pos: usize, delta_lines: isize) -> usize {
    let mut cur_start = line_start_at(chars, pos);
    let col = pos.min(chars.len()).saturating_sub(cur_start);
    if delta_lines > 0 {
        for _ in 0..delta_lines {
            let next_start = full_line_end_at(chars, cur_start);
            if next_start >= chars.len() {
                break;
            }
            cur_start = next_start;
        }
    } else if delta_lines < 0 {
        for _ in 0..(-delta_lines) {
            if cur_start == 0 {
                break;
            }
            cur_start = line_start_at(chars, cur_start - 1);
        }
    }
    let target_end = line_content_end_at(chars, cur_start);
    (cur_start + col).min(target_end)
}

fn location_of_line(chars: &[char], target_line: usize) -> usize {
    let target = target_line.max(1);
    let mut cur_line = 1usize;
    let mut pos = 0usize;
    while cur_line < target && pos < chars.len() {
        let next = full_line_end_at(chars, pos);
        if next >= chars.len() {
            if next > pos && chars[next - 1] == '\n' {
                pos = next;
            }
            break;
        }
        pos = next;
        cur_line += 1;
    }
    first_non_blank_at(chars, pos)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Whitespace,
    Word,
    Punctuation,
}

fn classify_char(ch: char, big_word: bool) -> WordClass {
    if ch.is_whitespace() {
        WordClass::Whitespace
    } else if big_word || ch.is_alphanumeric() || ch == '_' {
        WordClass::Word
    } else {
        WordClass::Punctuation
    }
}

fn move_word_forward(chars: &[char], loc: usize, count: usize, big_word: bool) -> usize {
    let mut pos = loc.min(chars.len());
    for _ in 0..count {
        if pos >= chars.len() {
            break;
        }
        let initial = classify_char(chars[pos], big_word);
        if initial != WordClass::Whitespace {
            while pos < chars.len() && classify_char(chars[pos], big_word) == initial {
                pos += 1;
            }
        }
        while pos < chars.len() && classify_char(chars[pos], big_word) == WordClass::Whitespace {
            pos += 1;
        }
    }
    pos
}

fn move_word_backward(chars: &[char], loc: usize, count: usize, big_word: bool) -> usize {
    let mut pos = loc.min(chars.len());
    for _ in 0..count {
        if pos == 0 {
            break;
        }
        pos -= 1;
        while pos > 0 && classify_char(chars[pos], big_word) == WordClass::Whitespace {
            pos -= 1;
        }
        let cls = classify_char(chars[pos], big_word);
        while pos > 0 && classify_char(chars[pos - 1], big_word) == cls {
            pos -= 1;
        }
    }
    pos
}

fn move_word_end(chars: &[char], loc: usize, count: usize, big_word: bool) -> usize {
    let len = chars.len();
    if len == 0 {
        return 0;
    }
    let mut pos = loc.min(len);
    for _ in 0..count {
        if pos + 1 >= len {
            pos = len - 1;
            break;
        }
        pos += 1;
        while pos < len && classify_char(chars[pos], big_word) == WordClass::Whitespace {
            pos += 1;
        }
        if pos >= len {
            pos = len - 1;
            break;
        }
        let cls = classify_char(chars[pos], big_word);
        while pos + 1 < len && classify_char(chars[pos + 1], big_word) == cls {
            pos += 1;
        }
    }
    pos
}

fn is_blank_line_at(chars: &[char], pos: usize) -> bool {
    let start = line_start_at(chars, pos);
    let end = line_content_end_at(chars, pos);
    chars[start..end].iter().all(|c| c.is_whitespace())
}

fn move_paragraph(chars: &[char], loc: usize, count: usize, forward: bool) -> usize {
    let mut pos = loc.min(chars.len());
    for _ in 0..count {
        if forward {
            while pos < chars.len() && is_blank_line_at(chars, pos) {
                pos = full_line_end_at(chars, pos);
            }
            while pos < chars.len() && !is_blank_line_at(chars, pos) {
                pos = full_line_end_at(chars, pos);
            }
        } else {
            while pos > 0 && is_blank_line_at(chars, pos) {
                let ls = line_start_at(chars, pos);
                if ls == 0 {
                    pos = 0;
                    break;
                }
                pos = ls - 1;
            }
            while pos > 0 && !is_blank_line_at(chars, pos) {
                let ls = line_start_at(chars, pos);
                if ls == 0 {
                    pos = 0;
                    break;
                }
                pos = ls - 1;
            }
            if pos > 0 {
                pos = line_start_at(chars, pos);
            }
        }
    }
    pos
}

fn find_char_on_line(
    chars: &[char],
    loc: usize,
    target: char,
    forward: bool,
    till: bool,
    is_repeat: bool,
    count: usize,
) -> Option<usize> {
    let pos = loc.min(chars.len());
    let line_start = line_start_at(chars, pos);
    let line_end = line_content_end_at(chars, pos);
    let mut remaining = count.max(1);

    if forward {
        let mut scan = pos + 1;
        if is_repeat && till && scan < line_end && chars[scan] == target {
            scan += 1;
        }
        while scan < line_end {
            if chars[scan] == target {
                remaining -= 1;
                if remaining == 0 {
                    return Some(if till {
                        scan.saturating_sub(1).max(line_start)
                    } else {
                        scan
                    });
                }
            }
            scan += 1;
        }
    } else {
        if pos <= line_start {
            return None;
        }
        let mut scan = pos - 1;
        if is_repeat && till && chars[scan] == target {
            if scan <= line_start {
                return None;
            }
            scan -= 1;
        }
        loop {
            if chars[scan] == target {
                remaining -= 1;
                if remaining == 0 {
                    return Some(if till { (scan + 1).min(line_end) } else { scan });
                }
            }
            if scan <= line_start {
                break;
            }
            scan -= 1;
        }
    }
    None
}

fn find_matching_bracket(chars: &[char], loc: usize) -> Option<usize> {
    let pairs = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];
    let pos = loc.min(chars.len());
    let line_end = line_content_end_at(chars, pos);
    let mut scan = pos;
    let mut found_pair: Option<(char, char, bool)> = None;

    while scan < line_end {
        let ch = chars[scan];
        for &(open, close) in &pairs {
            if ch == open {
                found_pair = Some((open, close, true));
                break;
            }
            if ch == close {
                found_pair = Some((open, close, false));
                break;
            }
        }
        if found_pair.is_some() {
            break;
        }
        scan += 1;
    }

    let (open, close, is_forward) = found_pair?;
    let mut depth = 0usize;
    if is_forward {
        for (i, &ch) in chars.iter().enumerate().skip(scan) {
            if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
    } else {
        let mut i = scan;
        loop {
            let ch = chars[i];
            if ch == close {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            if i == 0 {
                break;
            }
            i -= 1;
        }
    }
    None
}

fn resolve_text_object_range(
    obj: VimTextObject,
    chars: &[char],
    loc: usize,
    count: usize,
) -> Option<(usize, usize)> {
    let pos = loc.min(chars.len());
    let is_around = obj.scope == TextObjectScope::Around;
    match obj.kind {
        TextObjectKind::Word | TextObjectKind::BigWord => {
            if pos >= chars.len() {
                return None;
            }
            let big = obj.kind == TextObjectKind::BigWord;
            let cls = classify_char(chars[pos], big);
            let mut start = pos;
            while start > 0 && classify_char(chars[start - 1], big) == cls {
                start -= 1;
            }
            let mut end = pos + 1;
            let mut remaining = count.saturating_sub(1);
            while end < chars.len() {
                if classify_char(chars[end], big) == cls {
                    end += 1;
                } else if remaining > 0 {
                    while end < chars.len()
                        && classify_char(chars[end], big) == WordClass::Whitespace
                    {
                        end += 1;
                    }
                    if end < chars.len() {
                        let next_cls = classify_char(chars[end], big);
                        while end < chars.len() && classify_char(chars[end], big) == next_cls {
                            end += 1;
                        }
                    }
                    remaining -= 1;
                } else {
                    break;
                }
            }
            if is_around {
                let mut trailing = end;
                while trailing < chars.len() && matches!(chars[trailing], ' ' | '\t') {
                    trailing += 1;
                }
                if trailing > end {
                    end = trailing;
                } else {
                    while start > 0 && matches!(chars[start - 1], ' ' | '\t') {
                        start -= 1;
                    }
                }
            }
            Some((start, end))
        }
        TextObjectKind::Parens => enclosing_delimiter_range(chars, pos, '(', ')', is_around),
        TextObjectKind::Brackets => enclosing_delimiter_range(chars, pos, '[', ']', is_around),
        TextObjectKind::Braces => enclosing_delimiter_range(chars, pos, '{', '}', is_around),
        TextObjectKind::AngleBrackets => enclosing_delimiter_range(chars, pos, '<', '>', is_around),
        TextObjectKind::SingleQuote => enclosing_quote_range(chars, pos, '\'', is_around),
        TextObjectKind::DoubleQuote => enclosing_quote_range(chars, pos, '"', is_around),
        TextObjectKind::Backtick => enclosing_quote_range(chars, pos, '`', is_around),
        TextObjectKind::Paragraph => paragraph_object_range(chars, pos, is_around),
        TextObjectKind::Sentence => sentence_object_range(chars, pos, is_around),
    }
}

fn enclosing_delimiter_range(
    chars: &[char],
    loc: usize,
    open: char,
    close: char,
    around: bool,
) -> Option<(usize, usize)> {
    if chars.is_empty() {
        return None;
    }
    let mut depth = 0usize;
    let mut open_pos: Option<usize> = None;
    let mut i = loc.min(chars.len() - 1);
    loop {
        let ch = chars[i];
        if ch == close && i != loc {
            depth += 1;
        } else if ch == open {
            if depth == 0 {
                open_pos = Some(i);
                break;
            }
            depth -= 1;
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    let start = open_pos?;
    depth = 0;
    for (j, &ch) in chars.iter().enumerate().skip(start + 1) {
        if ch == open {
            depth += 1;
        } else if ch == close {
            if depth == 0 {
                let r_start = if around { start } else { start + 1 };
                let r_end = if around { j + 1 } else { j };
                return Some((r_start, r_end.max(r_start)));
            }
            depth -= 1;
        }
    }
    None
}

fn has_odd_preceding_backslashes(chars: &[char], line_start: usize, idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut j = idx;
    while j > line_start && chars[j - 1] == '\\' {
        backslashes += 1;
        j -= 1;
    }
    backslashes % 2 == 1
}

fn enclosing_quote_range(
    chars: &[char],
    loc: usize,
    quote: char,
    around: bool,
) -> Option<(usize, usize)> {
    let line_start = line_start_at(chars, loc);
    let line_end = line_content_end_at(chars, loc);
    let quote_positions: Vec<usize> = (line_start..line_end)
        .filter(|&i| chars[i] == quote && !has_odd_preceding_backslashes(chars, line_start, i))
        .collect();
    let mut idx = 0usize;
    while idx + 1 < quote_positions.len() {
        let first = quote_positions[idx];
        let second = quote_positions[idx + 1];
        if loc <= second {
            let start = if around { first } else { first + 1 };
            let end = if around { second + 1 } else { second };
            return Some((start, end.max(start)));
        }
        idx += 2;
    }
    None
}

fn paragraph_object_range(chars: &[char], loc: usize, around: bool) -> Option<(usize, usize)> {
    if chars.is_empty() {
        return None;
    }
    let mut start = line_start_at(chars, loc);
    while start > 0 && !is_blank_line_at(chars, start - 1) {
        start = line_start_at(chars, start - 1);
    }
    let mut end = full_line_end_at(chars, loc);
    while end < chars.len() && !is_blank_line_at(chars, end) {
        end = full_line_end_at(chars, end);
    }
    if around {
        while end < chars.len() && is_blank_line_at(chars, end) {
            end = full_line_end_at(chars, end);
        }
    }
    Some((start, end.max(start)))
}

fn sentence_object_range(chars: &[char], loc: usize, around: bool) -> Option<(usize, usize)> {
    if chars.is_empty() {
        return None;
    }
    let is_end = |c: char| matches!(c, '.' | '!' | '?');
    let mut start = loc.min(chars.len());
    while start > 0 && !is_end(chars[start - 1]) {
        start -= 1;
    }
    while start < chars.len() && matches!(chars[start], ' ' | '\n') {
        start += 1;
    }
    let mut end = loc.min(chars.len());
    while end < chars.len() && !is_end(chars[end]) {
        end += 1;
    }
    if end < chars.len() {
        end += 1;
    }
    if around {
        while end < chars.len() && chars[end] == ' ' {
            end += 1;
        }
    }
    Some((start.min(end), end))
}

fn retreat_cursor_after_leaving_insert(chars: &[char], loc: usize) -> usize {
    let pos = loc.min(chars.len());
    let line_start = line_start_at(chars, pos);
    if pos > line_start { pos - 1 } else { pos }
}

fn extract_insert_session_delta(
    start_buffer: &str,
    start_cursor: usize,
    end_buffer: &str,
    end_cursor: usize,
) -> (usize, usize, String) {
    if start_buffer == end_buffer {
        return (0, 0, String::new());
    }
    let start_chars: Vec<char> = start_buffer.chars().collect();
    let end_chars: Vec<char> = end_buffer.chars().collect();
    let safe_start = start_cursor.min(start_chars.len());
    let safe_end = end_cursor.min(end_chars.len());

    if start_chars[safe_start..] == end_chars[safe_end..] {
        let max_prefix = safe_start.min(safe_end);
        let common_prefix = start_chars[..max_prefix]
            .iter()
            .zip(end_chars[..max_prefix].iter())
            .take_while(|(a, b)| a == b)
            .count();
        let deleted_before = safe_start.saturating_sub(common_prefix);
        let inserted: String = end_chars[common_prefix..safe_end].iter().collect();
        return (deleted_before, 0, inserted);
    }

    let max_prefix = safe_start.min(safe_end);
    let common_prefix = start_chars[..max_prefix]
        .iter()
        .zip(end_chars[..max_prefix].iter())
        .take_while(|(a, b)| a == b)
        .count();
    let remaining_limit = (start_chars.len() - common_prefix).min(end_chars.len() - common_prefix);
    let mut common_suffix = 0usize;
    while common_suffix < remaining_limit
        && start_chars[start_chars.len() - 1 - common_suffix]
            == end_chars[end_chars.len() - 1 - common_suffix]
    {
        common_suffix += 1;
    }
    let start_changed_end = start_chars.len() - common_suffix;
    let deleted_before = safe_start.saturating_sub(common_prefix);
    let deleted_after = start_changed_end.saturating_sub(safe_start);
    let inserted: String = end_chars[common_prefix..(end_chars.len() - common_suffix)]
        .iter()
        .collect();
    (deleted_before, deleted_after, inserted)
}

fn apply_recorded_insert(
    text: &str,
    cursor_char: usize,
    deleted_before: usize,
    deleted_after: usize,
    inserted_text: &str,
) -> (String, usize) {
    let mut chars: Vec<char> = text.chars().collect();
    let pos = cursor_char.min(chars.len());
    let raw_start = pos.saturating_sub(deleted_before);
    let raw_end = pos.saturating_add(deleted_after).min(chars.len());
    let ins_chars: Vec<char> = inserted_text.chars().collect();
    let ins_len = ins_chars.len();
    chars.splice(raw_start..raw_end, ins_chars);
    let updated: String = chars.into_iter().collect();
    (updated, raw_start + ins_len)
}

fn build_diff_transform(before: &str, after: &str, cursor_offset: usize) -> TextBufferTransform {
    if before == after {
        return TextBufferTransform {
            content: after.to_string(),
            cursor_offset,
            selection_len: 0,
            edits: Vec::new(),
            changed: false,
        };
    }
    let before_chars: Vec<char> = before.chars().collect();
    let after_chars: Vec<char> = after.chars().collect();
    let min_len = before_chars.len().min(after_chars.len());
    let mut prefix = 0usize;
    while prefix < min_len && before_chars[prefix] == after_chars[prefix] {
        prefix += 1;
    }
    let max_suffix = (before_chars.len() - prefix).min(after_chars.len() - prefix);
    let mut suffix = 0usize;
    while suffix < max_suffix
        && before_chars[before_chars.len() - 1 - suffix]
            == after_chars[after_chars.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let char_start = prefix;
    let char_end = before_chars.len() - suffix;
    let replacement: String = after_chars[prefix..(after_chars.len() - suffix)]
        .iter()
        .collect();
    TextBufferTransform {
        content: after.to_string(),
        cursor_offset,
        selection_len: 0,
        edits: vec![TextBufferEdit {
            char_start,
            char_end,
            replacement,
        }],
        changed: true,
    }
}
