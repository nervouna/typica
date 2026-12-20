use std::collections::VecDeque;
use typica_keymap::{CommandId, CommandInvocation, MarkRing};

use crate::layout::{TextBufferEdit, TextBufferTransform};

const DEFAULT_MARK_RING_CAPACITY: usize = 16;
const DEFAULT_KILL_RING_CAPACITY: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct YankSpan {
    char_start: usize,
    char_len: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmacsEditorOutcome {
    pub handled: bool,
    pub transform: Option<TextBufferTransform>,
    pub selection: Option<(usize, usize)>,
    pub clipboard_write: Option<String>,
    pub paste_system_clipboard: bool,
    pub recenter: bool,
    pub quit_requested: bool,
}

#[derive(Debug, Clone)]
pub struct EmacsEditorState {
    mark_ring: MarkRing,
    mark_ring_capacity: usize,
    kill_ring: VecDeque<String>,
    kill_ring_capacity: usize,
    last_yank: Option<YankSpan>,
}

impl Default for EmacsEditorState {
    fn default() -> Self {
        Self::new()
    }
}

impl EmacsEditorState {
    pub fn new() -> Self {
        Self::with_capacities(DEFAULT_MARK_RING_CAPACITY, DEFAULT_KILL_RING_CAPACITY)
    }

    pub fn with_capacities(mark_capacity: usize, kill_capacity: usize) -> Self {
        let mark_cap = mark_capacity.max(1);
        let kill_cap = kill_capacity.max(1);
        Self {
            mark_ring: MarkRing::new(mark_cap),
            mark_ring_capacity: mark_cap,
            kill_ring: VecDeque::new(),
            kill_ring_capacity: kill_cap,
            last_yank: None,
        }
    }

    pub fn mark_ring(&self) -> &MarkRing {
        &self.mark_ring
    }

    pub fn is_region_active(&self) -> bool {
        self.mark_ring.is_region_active()
    }

    pub fn current_mark(&self) -> Option<usize> {
        self.mark_ring.current()
    }

    pub fn kill_ring_len(&self) -> usize {
        self.kill_ring.len()
    }

    pub fn kill_ring_top(&self) -> Option<&str> {
        self.kill_ring.back().map(String::as_str)
    }

    pub fn is_yank_pop_eligible(&self) -> bool {
        self.last_yank.is_some()
    }

    pub fn invalidate_yank_pop(&mut self) {
        self.last_yank = None;
    }

    pub fn clear_buffer_state(&mut self) {
        self.mark_ring = MarkRing::new(self.mark_ring_capacity);
        self.last_yank = None;
    }

    pub fn adjust_marks_for_edit(
        &mut self,
        edit_start_char: usize,
        deleted_chars: usize,
        inserted_chars: usize,
    ) {
        if (deleted_chars == 0 && inserted_chars == 0) || self.mark_ring.is_empty() {
            return;
        }
        let was_active = self.mark_ring.is_region_active();
        let del_end = edit_start_char.saturating_add(deleted_chars);
        let mut popped = Vec::with_capacity(self.mark_ring.len());
        while let Some(pos) = self.mark_ring.pop() {
            let adjusted = if pos > del_end || (deleted_chars > 0 && pos == del_end) {
                pos.saturating_sub(deleted_chars)
                    .saturating_add(inserted_chars)
            } else if pos > edit_start_char {
                edit_start_char
            } else {
                pos
            };
            popped.push(adjusted);
        }
        for pos in popped.into_iter().rev() {
            self.mark_ring.push(pos);
        }
        if !was_active {
            self.mark_ring.deactivate();
        }
    }

    pub fn push_kill(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        if self.kill_ring.len() >= self.kill_ring_capacity {
            self.kill_ring.pop_front();
        }
        self.kill_ring.push_back(text);
    }

    pub fn execute(
        &mut self,
        text: &str,
        cursor_char: usize,
        selection_len: usize,
        editable: bool,
        invocation: &CommandInvocation,
    ) -> EmacsEditorOutcome {
        self.execute_with_point(
            text,
            cursor_char,
            selection_len,
            cursor_char,
            editable,
            invocation,
        )
    }

    pub fn execute_with_point(
        &mut self,
        text: &str,
        cursor_char: usize,
        selection_len: usize,
        point_char: usize,
        editable: bool,
        invocation: &CommandInvocation,
    ) -> EmacsEditorOutcome {
        if invocation.command != CommandId::EmacsYankPop {
            self.last_yank = None;
        }

        match invocation.command {
            CommandId::EmacsSetMark => {
                let total = text.chars().count();
                let point = cursor_char.min(total);
                self.mark_ring.push(point);
                EmacsEditorOutcome {
                    handled: true,
                    selection: Some((point, 0)),
                    ..Default::default()
                }
            }
            CommandId::EmacsExchangePointAndMark => {
                let total = text.chars().count();
                let point = cursor_char.min(total);
                if let Some(mark) = self.mark_ring.exchange_with_point(point) {
                    EmacsEditorOutcome {
                        handled: true,
                        selection: Some((mark.min(total), 0)),
                        ..Default::default()
                    }
                } else {
                    EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    }
                }
            }
            CommandId::EmacsPopMark => {
                let total = text.chars().count();
                if let Some(mark) = self.mark_ring.pop() {
                    EmacsEditorOutcome {
                        handled: true,
                        selection: Some((mark.min(total), 0)),
                        ..Default::default()
                    }
                } else {
                    EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    }
                }
            }
            CommandId::EmacsKillRegion => {
                let chars: Vec<char> = text.chars().collect();
                let total = chars.len();
                let region = self.resolve_region(total, cursor_char, selection_len);
                self.mark_ring.deactivate();
                if !editable {
                    return EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                if let Some((start, end)) = region {
                    let killed: String = chars[start..end].iter().collect();
                    self.push_kill(killed.clone());
                    build_delete_outcome(chars, start, end, killed)
                } else {
                    EmacsEditorOutcome {
                        handled: true,
                        selection: (selection_len > 0).then(|| (point_char.min(total), 0)),
                        ..Default::default()
                    }
                }
            }
            CommandId::EmacsCopyRegion => {
                let chars: Vec<char> = text.chars().collect();
                let total = chars.len();
                let region = self.resolve_region(total, cursor_char, selection_len);
                self.mark_ring.deactivate();
                let clipboard_write = region.map(|(start, end)| {
                    let copied: String = chars[start..end].iter().collect();
                    self.push_kill(copied.clone());
                    copied
                });
                EmacsEditorOutcome {
                    handled: true,
                    clipboard_write,
                    selection: (selection_len > 0).then(|| (point_char.min(total), 0)),
                    ..Default::default()
                }
            }
            CommandId::EmacsKillLine => {
                if !editable {
                    return EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let chars: Vec<char> = text.chars().collect();
                let total = chars.len();
                let pos = cursor_char.min(total);
                let count = invocation.count.max(1) as usize;
                let kill_end = compute_kill_line_end(&chars, pos, count);
                if kill_end > pos {
                    let killed: String = chars[pos..kill_end].iter().collect();
                    self.push_kill(killed.clone());
                    build_delete_outcome(chars, pos, kill_end, killed)
                } else {
                    EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    }
                }
            }
            CommandId::EmacsYank => {
                if !editable {
                    return EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                self.mark_ring.deactivate();
                let Some(yank_text) = self.kill_ring.back().cloned() else {
                    return EmacsEditorOutcome {
                        handled: true,
                        paste_system_clipboard: true,
                        ..Default::default()
                    };
                };
                let chars: Vec<char> = text.chars().collect();
                let total = chars.len();
                let sel_start = cursor_char.min(total);
                let sel_end = sel_start.saturating_add(selection_len).min(total);
                let (transform, rep_len) =
                    build_replace_transform(&chars, sel_start, sel_end, yank_text);
                self.last_yank = Some(YankSpan {
                    char_start: sel_start,
                    char_len: rep_len,
                });
                EmacsEditorOutcome {
                    handled: true,
                    transform: Some(transform),
                    ..Default::default()
                }
            }
            CommandId::EmacsYankPop => {
                if !editable {
                    self.last_yank = None;
                    return EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let Some(last) = self.last_yank else {
                    return EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                };
                if self.kill_ring.len() <= 1 {
                    return EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let chars: Vec<char> = text.chars().collect();
                let total = chars.len();
                let end = last.char_start.saturating_add(last.char_len);
                if end > total {
                    self.last_yank = None;
                    return EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                let steps = (invocation.count.max(1) as usize) % self.kill_ring.len();
                if steps == 0 {
                    return EmacsEditorOutcome {
                        handled: true,
                        ..Default::default()
                    };
                }
                for _ in 0..steps {
                    if let Some(rotated) = self.kill_ring.pop_back() {
                        self.kill_ring.push_front(rotated);
                    }
                }
                let next_text = self.kill_ring.back().cloned().unwrap_or_default();
                let (transform, rep_len) =
                    build_replace_transform(&chars, last.char_start, end, next_text);
                self.last_yank = Some(YankSpan {
                    char_start: last.char_start,
                    char_len: rep_len,
                });
                EmacsEditorOutcome {
                    handled: true,
                    transform: Some(transform),
                    ..Default::default()
                }
            }
            CommandId::EmacsRecenter => EmacsEditorOutcome {
                handled: true,
                recenter: true,
                ..Default::default()
            },
            CommandId::EmacsKeyboardQuit => {
                self.mark_ring.deactivate();
                let total = text.chars().count();
                EmacsEditorOutcome {
                    handled: true,
                    selection: (selection_len > 0).then(|| (point_char.min(total), 0)),
                    quit_requested: true,
                    ..Default::default()
                }
            }
            _ => EmacsEditorOutcome::default(),
        }
    }

    fn resolve_region(
        &self,
        total_chars: usize,
        cursor_char: usize,
        selection_len: usize,
    ) -> Option<(usize, usize)> {
        if selection_len > 0 {
            let start = cursor_char.min(total_chars);
            let end = start.saturating_add(selection_len).min(total_chars);
            return (start < end).then_some((start, end));
        }
        if self.mark_ring.is_region_active()
            && let Some(mark) = self.mark_ring.current()
        {
            let m = mark.min(total_chars);
            let p = cursor_char.min(total_chars);
            let start = m.min(p);
            let end = m.max(p);
            return (start < end).then_some((start, end));
        }
        None
    }
}

fn compute_kill_line_end(chars: &[char], pos: usize, count: usize) -> usize {
    let total = chars.len();
    if count <= 1 {
        let mut line_end = pos;
        while line_end < total && chars[line_end] != '\n' {
            line_end += 1;
        }
        if pos < line_end {
            line_end
        } else if pos < total {
            pos + 1
        } else {
            pos
        }
    } else {
        let mut end = pos;
        for _ in 0..count {
            while end < total && chars[end] != '\n' {
                end += 1;
            }
            if end < total && chars[end] == '\n' {
                end += 1;
            }
        }
        end
    }
}

fn build_delete_outcome(
    chars: Vec<char>,
    start: usize,
    end: usize,
    killed: String,
) -> EmacsEditorOutcome {
    let mut updated_chars = chars;
    updated_chars.drain(start..end);
    let updated: String = updated_chars.into_iter().collect();
    EmacsEditorOutcome {
        handled: true,
        transform: Some(TextBufferTransform {
            content: updated,
            cursor_offset: start,
            selection_len: 0,
            edits: vec![TextBufferEdit {
                char_start: start,
                char_end: end,
                replacement: String::new(),
            }],
            changed: true,
        }),
        clipboard_write: Some(killed),
        ..Default::default()
    }
}

fn build_replace_transform(
    chars: &[char],
    start: usize,
    end: usize,
    replacement: String,
) -> (TextBufferTransform, usize) {
    let rep_chars: Vec<char> = replacement.chars().collect();
    let rep_len = rep_chars.len();
    let mut updated_chars = Vec::with_capacity(chars.len() - (end - start) + rep_len);
    updated_chars.extend_from_slice(&chars[..start]);
    updated_chars.extend(rep_chars);
    updated_chars.extend_from_slice(&chars[end..]);
    let updated: String = updated_chars.into_iter().collect();
    let new_cursor = start + rep_len;
    (
        TextBufferTransform {
            content: updated,
            cursor_offset: new_cursor,
            selection_len: 0,
            edits: vec![TextBufferEdit {
                char_start: start,
                char_end: end,
                replacement,
            }],
            changed: true,
        },
        rep_len,
    )
}
