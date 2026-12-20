use std::sync::Arc;
use typica_keymap::{CommandId, CommandInvocation, KeyCode, KeyEvent, KeymapMode, Modifiers};
use typica_linux_core::{
    EmacsEditorOutcome, EmacsEditorState, ImeCoordinator, InMemoryImeSwitcher, KeyController,
};

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), Modifiers::CTRL)
}

fn alt(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), Modifiers::ALT)
}

fn ctrl_space() -> KeyEvent {
    KeyEvent::new(KeyCode::Space, Modifiers::CTRL)
}

struct EmacsHarness {
    controller: KeyController,
    editor: EmacsEditorState,
    text: String,
    cursor: usize,
    selection_len: usize,
    editable: bool,
    clipboard: Option<String>,
    recenter_count: usize,
    quit_count: usize,
}

impl EmacsHarness {
    fn new(text: &str, cursor: usize) -> Self {
        let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
        Self {
            controller: KeyController::new(KeymapMode::Emacs, ImeCoordinator::new(switcher)),
            editor: EmacsEditorState::new(),
            text: text.to_string(),
            cursor,
            selection_len: 0,
            editable: true,
            clipboard: None,
            recenter_count: 0,
            quit_count: 0,
        }
    }

    fn press(&mut self, ev: KeyEvent) -> Option<EmacsEditorOutcome> {
        let outcome = self.controller.handle_key(ev);
        let mut last = None;
        for inv in &outcome.commands {
            last = Some(self.dispatch(inv));
        }
        last
    }

    fn dispatch(&mut self, inv: &CommandInvocation) -> EmacsEditorOutcome {
        let res = self.editor.execute(
            &self.text,
            self.cursor,
            self.selection_len,
            self.editable,
            inv,
        );
        self.apply_outcome(inv.command, &res);
        res
    }

    fn apply_outcome(&mut self, command: CommandId, res: &EmacsEditorOutcome) {
        if let Some(ref clip) = res.clipboard_write {
            self.clipboard = Some(clip.clone());
        }
        if res.paste_system_clipboard {
            if self.editable
                && let Some(clip) = self.clipboard.clone()
            {
                let mut chars: Vec<char> = self.text.chars().collect();
                let total = chars.len();
                let start = self.cursor.min(total);
                let end = start.saturating_add(self.selection_len).min(total);
                let clip_chars: Vec<char> = clip.chars().collect();
                let clip_len = clip_chars.len();
                chars.splice(start..end, clip_chars);
                self.text = chars.into_iter().collect();
                self.cursor = start + clip_len;
                self.selection_len = 0;
            }
        } else if let Some(ref t) = res.transform {
            self.text = t.content.clone();
            self.cursor = t.cursor_offset;
            self.selection_len = t.selection_len;
        } else if let Some((c, l)) = res.selection {
            self.cursor = c;
            self.selection_len = l;
        }
        if res.recenter {
            self.recenter_count += 1;
        }
        if res.quit_requested {
            self.quit_count += 1;
            self.selection_len = 0;
        }
        if !res.handled {
            self.apply_navigation_fallback(command);
        }
    }

    fn apply_navigation_fallback(&mut self, command: CommandId) {
        let total = self.text.chars().count();
        match command {
            CommandId::EmacsMoveForwardChar => {
                self.cursor = (self.cursor + 1).min(total);
                self.selection_len = 0;
            }
            CommandId::EmacsMoveBackwardChar => {
                self.cursor = self.cursor.saturating_sub(1);
                self.selection_len = 0;
            }
            CommandId::EmacsMoveLineStart => {
                let chars: Vec<char> = self.text.chars().collect();
                let mut pos = self.cursor.min(chars.len());
                while pos > 0 && chars[pos - 1] != '\n' {
                    pos -= 1;
                }
                self.cursor = pos;
                self.selection_len = 0;
            }
            CommandId::EmacsMoveLineEnd => {
                let chars: Vec<char> = self.text.chars().collect();
                let mut pos = self.cursor.min(chars.len());
                while pos < chars.len() && chars[pos] != '\n' {
                    pos += 1;
                }
                self.cursor = pos;
                self.selection_len = 0;
            }
            _ => {}
        }
    }
}

#[test]
fn emacs_mark_ring_push_pop_exchange_and_capacity() {
    let mut h = EmacsHarness::new("0123456789abcdefghij", 2);

    assert!(!h.editor.is_region_active());
    assert_eq!(h.editor.current_mark(), None);

    h.press(ctrl_space());
    assert!(h.editor.is_region_active());
    assert_eq!(h.editor.current_mark(), Some(2));
    assert_eq!(h.editor.mark_ring().len(), 1);

    h.press(ctrl_space());
    assert_eq!(h.editor.mark_ring().len(), 1);

    h.cursor = 7;
    h.press(ctrl_space());
    assert_eq!(h.editor.current_mark(), Some(7));
    assert_eq!(h.editor.mark_ring().len(), 2);

    h.cursor = 15;
    h.press(ctrl('x'));
    h.press(ctrl('x'));
    assert_eq!(h.cursor, 7);
    assert_eq!(h.editor.current_mark(), Some(15));
    assert!(h.editor.is_region_active());

    h.press(ctrl('g'));
    assert!(!h.editor.is_region_active());
    assert_eq!(h.quit_count, 1);

    h.press(ctrl('x'));
    h.press(ctrl('x'));
    assert_eq!(h.cursor, 15);
    assert_eq!(h.editor.current_mark(), Some(7));
    assert!(h.editor.is_region_active());

    h.press(ctrl('u'));
    h.press(ctrl_space());
    assert_eq!(h.cursor, 7);
    assert_eq!(h.editor.current_mark(), Some(2));
    assert!(h.editor.is_region_active());

    h.press(ctrl('u'));
    h.press(ctrl_space());
    assert_eq!(h.cursor, 2);
    assert_eq!(h.editor.current_mark(), None);
    assert!(!h.editor.is_region_active());

    h.cursor = 19;
    h.press(ctrl('u'));
    h.press(ctrl_space());
    assert_eq!(h.cursor, 19);

    for offset in 0..20 {
        h.cursor = offset;
        h.press(ctrl_space());
    }
    assert_eq!(h.editor.mark_ring().len(), 16);
    assert_eq!(h.editor.current_mark(), Some(19));

    h.text = "short".to_string();
    h.press(ctrl('u'));
    h.press(ctrl_space());
    assert_eq!(h.cursor, 5);
}

#[test]
fn emacs_kill_region_and_copy_region_with_mark_and_selection() {
    let mut h = EmacsHarness::new("hello world!", 0);

    h.press(ctrl_space());
    for _ in 0..5 {
        h.press(ctrl('f'));
    }
    assert_eq!(h.cursor, 5);
    assert!(h.editor.is_region_active());

    h.press(ctrl('w'));
    assert_eq!(h.text, " world!");
    assert_eq!(h.cursor, 0);
    assert!(!h.editor.is_region_active());
    assert_eq!(h.clipboard.as_deref(), Some("hello"));
    assert_eq!(h.editor.kill_ring_top(), Some("hello"));

    h.cursor = 3;
    h.press(ctrl('w'));
    assert_eq!(h.text, " world!");
    assert_eq!(h.editor.kill_ring_len(), 1);

    h.cursor = 7;
    h.press(ctrl_space());
    h.cursor = 1;
    h.press(alt('w'));
    assert_eq!(h.text, " world!");
    assert_eq!(h.cursor, 1);
    assert!(!h.editor.is_region_active());
    assert_eq!(h.clipboard.as_deref(), Some("world!"));
    assert_eq!(h.editor.kill_ring_top(), Some("world!"));
    assert_eq!(h.editor.kill_ring_len(), 2);

    h.cursor = 1;
    h.selection_len = 5;
    h.editable = false;
    h.press(ctrl('w'));
    assert_eq!(h.text, " world!");
    assert_eq!(h.editor.kill_ring_len(), 2);

    h.cursor = 1;
    h.selection_len = 5;
    h.press(alt('w'));
    assert_eq!(h.text, " world!");
    assert_eq!(h.selection_len, 0);
    assert_eq!(h.clipboard.as_deref(), Some("world"));
    assert_eq!(h.editor.kill_ring_top(), Some("world"));
    assert_eq!(h.editor.kill_ring_len(), 3);

    h.editable = true;
    h.cursor = 1;
    h.selection_len = 5;
    h.press(ctrl('w'));
    assert_eq!(h.text, " !");
    assert_eq!(h.cursor, 1);
    assert_eq!(h.selection_len, 0);
    assert_eq!(h.clipboard.as_deref(), Some("world"));
    assert_eq!(h.editor.kill_ring_len(), 4);

    h.cursor = 1;
    h.press(ctrl_space());
    h.press(ctrl('w'));
    assert_eq!(h.text, " !");
    assert!(!h.editor.is_region_active());
    assert_eq!(h.editor.kill_ring_len(), 4);
}

#[test]
fn emacs_kill_line_integrates_with_kill_ring_and_clipboard() {
    let mut h = EmacsHarness::new("alpha\nbeta\ngamma", 0);

    h.press(ctrl('k'));
    assert_eq!(h.text, "\nbeta\ngamma");
    assert_eq!(h.cursor, 0);
    assert_eq!(h.clipboard.as_deref(), Some("alpha"));
    assert_eq!(h.editor.kill_ring_top(), Some("alpha"));

    h.press(ctrl('k'));
    assert_eq!(h.text, "beta\ngamma");
    assert_eq!(h.cursor, 0);
    assert_eq!(h.clipboard.as_deref(), Some("\n"));
    assert_eq!(h.editor.kill_ring_top(), Some("\n"));

    h.press(ctrl('u'));
    h.press(KeyEvent::new(KeyCode::Char('2'), Modifiers::NONE));
    h.press(ctrl('k'));
    assert_eq!(h.text, "");
    assert_eq!(h.cursor, 0);
    assert_eq!(h.clipboard.as_deref(), Some("beta\ngamma"));
    assert_eq!(h.editor.kill_ring_top(), Some("beta\ngamma"));

    h.press(ctrl('k'));
    assert_eq!(h.editor.kill_ring_len(), 3);

    h.text = "locked".to_string();
    h.editable = false;
    h.press(ctrl('k'));
    assert_eq!(h.text, "locked");
    assert_eq!(h.editor.kill_ring_len(), 3);
}

#[test]
fn emacs_yank_and_yank_pop_cycling_and_clipboard_fallback() {
    let mut h = EmacsHarness::new("base", 4);
    h.clipboard = Some(" sys".to_string());

    let fallback = h.press(ctrl('y')).expect("yank outcome");
    assert!(fallback.paste_system_clipboard);
    assert_eq!(h.text, "base sys");
    assert_eq!(h.cursor, 8);
    assert!(!h.editor.is_yank_pop_eligible());

    h.press(alt('y'));
    assert_eq!(h.text, "base sys");

    h.editor.push_kill("first".to_string());
    h.cursor = 4;
    h.selection_len = 4;
    h.press(ctrl('y'));
    assert_eq!(h.text, "basefirst");
    assert_eq!(h.cursor, 9);
    assert!(h.editor.is_yank_pop_eligible());

    h.press(alt('y'));
    assert_eq!(h.text, "basefirst");
    assert!(h.editor.is_yank_pop_eligible());

    h.text = "one\ntwo\nthree\n".to_string();
    h.cursor = 0;
    h.editor.clear_buffer_state();
    h.editor = EmacsEditorState::new();

    h.press(ctrl('k'));
    h.cursor = 1;
    h.press(ctrl('k'));
    h.cursor = 2;
    h.press(ctrl('k'));
    assert_eq!(h.text, "\n\n\n");
    assert_eq!(h.editor.kill_ring_len(), 3);

    h.cursor = 3;
    h.press(ctrl('y'));
    assert_eq!(h.text, "\n\n\nthree");
    assert_eq!(h.cursor, 8);

    h.press(alt('y'));
    assert_eq!(h.text, "\n\n\ntwo");
    assert_eq!(h.cursor, 6);

    h.press(alt('y'));
    assert_eq!(h.text, "\n\n\none");
    assert_eq!(h.cursor, 6);

    h.press(alt('y'));
    assert_eq!(h.text, "\n\n\nthree");
    assert_eq!(h.cursor, 8);
}

#[test]
fn emacs_yank_pop_invalidated_by_intervening_commands_and_keyboard_quit() {
    let mut h = EmacsHarness::new("alpha\nbeta\n", 0);
    h.press(ctrl('k'));
    h.cursor = 1;
    h.press(ctrl('k'));
    assert_eq!(h.text, "\n\n");

    h.cursor = 2;
    h.press(ctrl('y'));
    assert_eq!(h.text, "\n\nbeta");
    assert!(h.editor.is_yank_pop_eligible());

    h.press(ctrl('b'));
    assert!(!h.editor.is_yank_pop_eligible());
    h.press(alt('y'));
    assert_eq!(h.text, "\n\nbeta");

    h.cursor = 6;
    h.press(ctrl('y'));
    assert_eq!(h.text, "\n\nbetabeta");
    assert!(h.editor.is_yank_pop_eligible());
    h.press(ctrl('l'));
    assert!(!h.editor.is_yank_pop_eligible());
    assert_eq!(h.recenter_count, 1);
    h.press(alt('y'));
    assert_eq!(h.text, "\n\nbetabeta");

    h.cursor = 10;
    h.press(ctrl('y'));
    assert!(h.editor.is_yank_pop_eligible());
    h.press(ctrl('g'));
    assert!(!h.editor.is_yank_pop_eligible());
    h.press(alt('y'));
    assert_eq!(h.text, "\n\nbetabetabeta");

    h.cursor = 2;
    h.press(ctrl_space());
    assert!(h.editor.is_region_active());
    h.press(ctrl('y'));
    assert!(h.editor.is_yank_pop_eligible());
    assert!(!h.editor.is_region_active());
    h.editor.invalidate_yank_pop();
    assert!(!h.editor.is_yank_pop_eligible());

    h.editor.clear_buffer_state();
    assert_eq!(h.editor.current_mark(), None);
    assert!(!h.editor.is_region_active());
    assert!(!h.editor.is_yank_pop_eligible());
    assert_eq!(h.editor.kill_ring_len(), 2);
}

#[test]
fn emacs_recenter_and_multibyte_cjk_char_offsets() {
    let mut h = EmacsHarness::new("你好世界🙂abc\n第二行", 2);

    h.press(ctrl_space());
    h.cursor = 5;
    h.press(alt('w'));
    assert_eq!(h.clipboard.as_deref(), Some("世界🙂"));
    assert_eq!(h.text, "你好世界🙂abc\n第二行");

    h.cursor = 5;
    h.press(ctrl_space());
    h.cursor = 8;
    h.press(ctrl('w'));
    assert_eq!(h.clipboard.as_deref(), Some("abc"));
    assert_eq!(h.text, "你好世界🙂\n第二行");
    assert_eq!(h.cursor, 5);

    h.press(ctrl('y'));
    assert_eq!(h.text, "你好世界🙂abc\n第二行");
    assert_eq!(h.cursor, 8);

    h.press(alt('y'));
    assert_eq!(h.text, "你好世界🙂世界🙂\n第二行");
    assert_eq!(h.cursor, 8);

    let rec = h.press(ctrl('l')).expect("recenter outcome");
    assert!(rec.handled);
    assert!(rec.recenter);
    assert_eq!(h.recenter_count, 1);
    assert!(!h.editor.is_yank_pop_eligible());

    h.cursor = 9;
    h.press(ctrl('k'));
    assert_eq!(h.clipboard.as_deref(), Some("第二行"));
    assert_eq!(h.text, "你好世界🙂世界🙂\n");
}

#[test]
fn emacs_kill_ring_capacity_count_pop_and_readonly_yank_guards() {
    let mut state = EmacsEditorState::with_capacities(3, 2);
    state.push_kill("one".to_string());
    state.push_kill("two".to_string());
    state.push_kill("three".to_string());
    assert_eq!(state.kill_ring_len(), 2);
    assert_eq!(state.kill_ring_top(), Some("three"));

    state.push_kill("".to_string());
    assert_eq!(state.kill_ring_len(), 2);

    let ro_yank = state.execute(
        "abc",
        0,
        0,
        false,
        &CommandInvocation::simple(CommandId::EmacsYank),
    );
    assert!(ro_yank.handled);
    assert!(ro_yank.transform.is_none());
    assert!(!ro_yank.paste_system_clipboard);

    let mut ring3 = EmacsEditorState::new();
    ring3.push_kill("a".to_string());
    ring3.push_kill("b".to_string());
    ring3.push_kill("c".to_string());
    let y = ring3.execute(
        "X",
        1,
        0,
        true,
        &CommandInvocation::simple(CommandId::EmacsYank),
    );
    let buf = y.transform.expect("yank transform").content;
    assert_eq!(buf, "Xc");

    let pop2 = ring3.execute(
        &buf,
        2,
        0,
        true,
        &CommandInvocation::with_count(CommandId::EmacsYankPop, 2),
    );
    let buf2 = pop2.transform.expect("pop2 transform").content;
    assert_eq!(buf2, "Xa");

    let pop_noop = ring3.execute(
        &buf2,
        2,
        0,
        true,
        &CommandInvocation::with_count(CommandId::EmacsYankPop, 3),
    );
    assert!(pop_noop.handled);
    assert!(pop_noop.transform.is_none());
    assert!(ring3.is_yank_pop_eligible());

    let ro_pop = ring3.execute(
        &buf2,
        2,
        0,
        false,
        &CommandInvocation::simple(CommandId::EmacsYankPop),
    );
    assert!(ro_pop.handled);
    assert!(ro_pop.transform.is_none());
    assert!(!ring3.is_yank_pop_eligible());
}

#[test]
fn emacs_mark_ring_tracks_buffer_insertions_deletions_and_exchange() {
    let mut h = EmacsHarness::new("abcdef", 5);
    h.press(ctrl_space());
    assert_eq!(h.editor.current_mark(), Some(5));
    assert!(h.editor.is_region_active());

    h.text = "bcdef".to_string();
    h.cursor = 2;
    h.editor.adjust_marks_for_edit(0, 1, 0);
    assert_eq!(h.editor.current_mark(), Some(4));
    assert!(h.editor.is_region_active());

    h.press(ctrl('x'));
    h.press(ctrl('x'));
    assert_eq!(h.cursor, 4);
    assert_eq!(h.editor.current_mark(), Some(2));
    assert!(h.editor.is_region_active());

    h.text = "bXYcdef".to_string();
    h.editor.adjust_marks_for_edit(1, 0, 2);
    assert_eq!(h.editor.current_mark(), Some(4));

    h.cursor = 6;
    h.press(ctrl_space());
    assert_eq!(h.editor.current_mark(), Some(6));
    assert_eq!(h.editor.mark_ring().len(), 2);

    h.press(ctrl('g'));
    assert!(!h.editor.is_region_active());

    h.text = "bZef".to_string();
    h.editor.adjust_marks_for_edit(1, 4, 1);
    assert!(!h.editor.is_region_active());
    assert_eq!(h.editor.current_mark(), Some(3));

    h.press(ctrl('u'));
    h.press(ctrl_space());
    assert_eq!(h.cursor, 3);
    assert_eq!(h.editor.current_mark(), Some(1));

    h.press(ctrl('u'));
    h.press(ctrl_space());
    assert_eq!(h.cursor, 1);
    assert_eq!(h.editor.current_mark(), None);
}

#[test]
fn emacs_copy_region_preserves_forward_and_backward_selection_point() {
    let mut state = EmacsEditorState::new();
    let forward = state.execute_with_point(
        "abcdef",
        1,
        3,
        4,
        true,
        &CommandInvocation::simple(CommandId::EmacsCopyRegion),
    );
    assert!(forward.handled);
    assert_eq!(forward.clipboard_write.as_deref(), Some("bcd"));
    assert_eq!(forward.selection, Some((4, 0)));
    assert_eq!(state.kill_ring_top(), Some("bcd"));

    let backward = state.execute_with_point(
        "abcdef",
        1,
        3,
        1,
        true,
        &CommandInvocation::simple(CommandId::EmacsCopyRegion),
    );
    assert!(backward.handled);
    assert_eq!(backward.clipboard_write.as_deref(), Some("bcd"));
    assert_eq!(backward.selection, Some((1, 0)));
}

#[test]
fn emacs_mark_stays_before_pure_insertion_at_exact_offset() {
    let mut h = EmacsHarness::new("abcdef", 0);
    h.press(ctrl_space());
    h.cursor = 2;
    h.press(ctrl_space());
    h.cursor = 5;
    h.press(ctrl_space());
    assert!(h.editor.is_region_active());

    h.text = "abXYZcdef".to_string();
    h.editor.adjust_marks_for_edit(2, 0, 3);
    assert!(h.editor.is_region_active());
    assert_eq!(h.editor.current_mark(), Some(8));

    h.press(ctrl('u'));
    h.press(ctrl_space());
    assert_eq!(h.cursor, 8);
    assert_eq!(h.editor.current_mark(), Some(2));

    h.press(ctrl('u'));
    h.press(ctrl_space());
    assert_eq!(h.cursor, 2);
    assert_eq!(h.editor.current_mark(), Some(0));

    let mut active_at_insert = EmacsHarness::new("abcdef", 2);
    active_at_insert.press(ctrl_space());
    active_at_insert.text = "abXYZcdef".to_string();
    active_at_insert.cursor = 5;
    active_at_insert.editor.adjust_marks_for_edit(2, 0, 3);
    assert_eq!(active_at_insert.editor.current_mark(), Some(2));
    assert!(active_at_insert.editor.is_region_active());

    active_at_insert.press(ctrl('w'));
    assert_eq!(active_at_insert.text, "abcdef");
    assert_eq!(active_at_insert.clipboard.as_deref(), Some("XYZ"));

    let mut replace_boundary = EmacsHarness::new("abcdef", 2);
    replace_boundary.press(ctrl_space());
    replace_boundary.cursor = 5;
    replace_boundary.press(ctrl_space());
    replace_boundary.text = "abQcdef".to_string();
    replace_boundary.editor.adjust_marks_for_edit(2, 3, 1);
    assert_eq!(replace_boundary.editor.current_mark(), Some(3));
    replace_boundary.press(ctrl('u'));
    replace_boundary.press(ctrl_space());
    assert_eq!(replace_boundary.cursor, 3);
    assert_eq!(replace_boundary.editor.current_mark(), Some(2));
}
