use std::sync::Arc;
use typica_keymap::{
    CommandId, CommandInvocation, CommandTarget, KeyCode, KeyEvent, KeymapMode, Modifiers,
    RegisterContentKind, VimMode, VimMotion, VimOperator,
};
use typica_linux_core::{
    ImeCoordinator, InMemoryImeSwitcher, KeyController, VimEditorOutcome, VimEditorState,
};

fn key(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), Modifiers::NONE)
}

fn esc() -> KeyEvent {
    KeyEvent::new(KeyCode::Escape, Modifiers::NONE)
}

struct VimHarness {
    controller: KeyController,
    editor: VimEditorState,
    text: String,
    cursor: usize,
    selection_len: usize,
    editable: bool,
    clipboard: Option<String>,
}

impl VimHarness {
    fn new(text: &str, cursor: usize) -> Self {
        let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
        Self {
            controller: KeyController::new(KeymapMode::Vim, ImeCoordinator::new(switcher)),
            editor: VimEditorState::new(),
            text: text.to_string(),
            cursor,
            selection_len: 0,
            editable: true,
            clipboard: None,
        }
    }

    fn press_str(&mut self, s: &str) {
        for ch in s.chars() {
            self.press(key(ch));
        }
    }

    fn press(&mut self, ev: KeyEvent) {
        let outcome = self.controller.handle_key(ev);
        if outcome.forward_to_ime || outcome.commands.is_empty() {
            if self.controller.vim_mode() == VimMode::Insert
                && !ev.modifiers.ctrl
                && !ev.modifiers.alt
                && !ev.modifiers.meta
            {
                match ev.code {
                    KeyCode::Char(ch) => self.insert_char_in_insert_mode(ch),
                    KeyCode::Space => self.insert_char_in_insert_mode(' '),
                    KeyCode::Enter => self.insert_char_in_insert_mode('\n'),
                    KeyCode::Backspace => self.backspace_in_insert_mode(),
                    _ => {}
                }
            }
            return;
        }
        for inv in &outcome.commands {
            let res = self.editor.execute(
                &self.text,
                self.cursor,
                self.selection_len,
                self.editable,
                self.controller.mode(),
                outcome.vim_mode,
                inv,
            );
            self.apply_outcome(res);
        }
    }

    fn dispatch_invocation(&mut self, inv: &CommandInvocation) -> VimEditorOutcome {
        let res = self.editor.execute(
            &self.text,
            self.cursor,
            self.selection_len,
            self.editable,
            self.controller.mode(),
            self.controller.vim_mode(),
            inv,
        );
        self.apply_outcome(res.clone());
        res
    }

    fn insert_char_in_insert_mode(&mut self, ch: char) {
        let mut chars: Vec<char> = self.text.chars().collect();
        let pos = self.cursor.min(chars.len());
        chars.insert(pos, ch);
        self.text = chars.into_iter().collect();
        self.cursor = pos + 1;
        self.selection_len = 0;
    }

    fn backspace_in_insert_mode(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let mut chars: Vec<char> = self.text.chars().collect();
        let pos = self.cursor.min(chars.len());
        if pos > 0 {
            chars.remove(pos - 1);
            self.text = chars.into_iter().collect();
            self.cursor = pos - 1;
            self.selection_len = 0;
        }
    }

    fn apply_outcome(&mut self, res: VimEditorOutcome) {
        if let Some(clip) = res.clipboard_write {
            self.clipboard = Some(clip);
        }
        if let Some(after) = res.paste_system_clipboard {
            if self.editable
                && let Some(clip) = self.clipboard.clone()
            {
                let mut chars: Vec<char> = self.text.chars().collect();
                let mut pos = self.cursor.min(chars.len());
                if after && pos < chars.len() && chars[pos] != '\n' {
                    pos += 1;
                }
                let clip_chars: Vec<char> = clip.chars().collect();
                let n = clip_chars.len();
                for (i, c) in clip_chars.into_iter().enumerate() {
                    chars.insert(pos + i, c);
                }
                self.text = chars.into_iter().collect();
                self.cursor = pos + n;
                self.selection_len = 0;
            }
        } else if let Some(t) = res.transform {
            self.text = t.content;
            self.cursor = t.cursor_offset;
            self.selection_len = t.selection_len;
        } else if let Some((c, l)) = res.selection {
            self.cursor = c;
            self.selection_len = l;
        }
        for (reg, entry, is_yank) in res.updated_registers {
            if is_yank {
                self.controller
                    .store_vim_yank(reg, entry.content, entry.kind);
            } else {
                let target_reg = reg.unwrap_or('"');
                self.controller.set_vim_register(target_reg, entry);
            }
        }
    }
}

#[test]
fn vim_paragraph_bracket_find_till_and_line_number_motions_work() {
    let mut h = VimHarness::new("alpha one\nalpha two\n\nbeta one\n\ngamma\n", 0);

    h.press_str("}");
    assert_eq!(h.cursor, 20);
    h.press_str("}");
    assert_eq!(h.cursor, 30);
    h.press_str("{");
    assert_eq!(h.cursor, 20);
    h.press_str("{");
    assert_eq!(h.cursor, 0);

    h.press_str("2}");
    assert_eq!(h.cursor, 30);
    h.press_str("2{");
    assert_eq!(h.cursor, 0);

    h.press_str("4G");
    assert_eq!(h.cursor, 21);
    h.press_str("1G");
    assert_eq!(h.cursor, 0);
    h.press_str("99G");
    assert_eq!(h.cursor, 37);

    let mut hb = VimHarness::new("  fn foo(a, [b, {c}]) { ok }", 0);
    hb.press_str("%");
    assert_eq!(hb.cursor, 20);
    hb.press_str("%");
    assert_eq!(hb.cursor, 8);
    hb.cursor = 12;
    hb.press_str("%");
    assert_eq!(hb.cursor, 19);
    hb.cursor = 16;
    hb.press_str("%");
    assert_eq!(hb.cursor, 18);
    hb.cursor = 0;
    let mut no_bracket = VimHarness::new("plain line\n(other)", 0);
    no_bracket.press_str("%");
    assert_eq!(no_bracket.cursor, 0);

    let mut hf = VimHarness::new("你好abc你好defx\nnext", 0);
    hf.press_str("f好");
    assert_eq!(hf.cursor, 1);
    hf.press_str(";");
    assert_eq!(hf.cursor, 6);
    hf.press_str(",");
    assert_eq!(hf.cursor, 1);
    hf.press_str("0");
    hf.press_str("2f好");
    assert_eq!(hf.cursor, 6);
    hf.press_str("Fb");
    assert_eq!(hf.cursor, 3);
    hf.press_str("tx");
    assert_eq!(hf.cursor, 9);
    hf.press_str("Ta");
    assert_eq!(hf.cursor, 3);

    let mut ht = VimHarness::new("axbxc", 0);
    ht.press_str("tx");
    assert_eq!(ht.cursor, 0);
    ht.press_str(";");
    assert_eq!(ht.cursor, 2);
    ht.press_str(",");
    assert_eq!(ht.cursor, 2);

    let mut hmiss = VimHarness::new("hello", 1);
    hmiss.press_str("fz");
    assert_eq!(hmiss.cursor, 1);
}

#[test]
fn vim_operator_plus_motion_covers_delete_change_yank_indent_outdent() {
    let mut hd = VimHarness::new("one two three", 0);
    hd.press_str("dw");
    assert_eq!(hd.text, "two three");
    assert_eq!(hd.cursor, 0);
    assert_eq!(
        hd.editor
            .register('"')
            .map(|r| (r.content.as_str(), r.kind)),
        Some(("one ", RegisterContentKind::Charwise))
    );

    let mut hcw = VimHarness::new("one two three", 0);
    hcw.press_str("cw");
    assert_eq!(hcw.text, " two three");
    assert_eq!(hcw.cursor, 0);
    assert_eq!(hcw.controller.vim_mode(), VimMode::Insert);
    hcw.press_str("uno");
    hcw.press(esc());
    assert_eq!(hcw.text, "uno two three");
    assert_eq!(hcw.controller.vim_mode(), VimMode::Normal);

    let mut hfind = VimHarness::new("alpha (beta) gamma", 0);
    hfind.press_str("df)");
    assert_eq!(hfind.text, " gamma");
    assert_eq!(
        hfind.editor.register('"').map(|r| r.content.as_str()),
        Some("alpha (beta)")
    );

    let mut hbrk = VimHarness::new("let x = (one + two) + 1;", 8);
    hbrk.press_str("d%");
    assert_eq!(hbrk.text, "let x =  + 1;");
    assert_eq!(hbrk.cursor, 8);

    let mut hpara = VimHarness::new("p1 line1\np1 line2\n\np2 line1\n", 0);
    hpara.press_str("d}");
    assert_eq!(hpara.text, "p2 line1\n");
    assert_eq!(
        hpara
            .editor
            .register('"')
            .map(|r| (r.content.as_str(), r.kind)),
        Some(("p1 line1\np1 line2\n\n", RegisterContentKind::Linewise))
    );

    let mut hline = VimHarness::new("l1\nl2\nl3\nl4", 0);
    hline.press_str("d3G");
    assert_eq!(hline.text, "l4");
    assert_eq!(
        hline
            .editor
            .register('"')
            .map(|r| (r.content.as_str(), r.kind)),
        Some(("l1\nl2\nl3\n", RegisterContentKind::Linewise))
    );

    let mut hind = VimHarness::new("  a\n  b\n\nc\n", 0);
    hind.press_str(">}");
    assert_eq!(hind.text, "    a\n    b\n\nc\n");
    hind.press_str("<}");
    assert_eq!(hind.text, "  a\n  b\n\nc\n");

    let mut hy = VimHarness::new("first second", 0);
    hy.press_str("yw");
    assert_eq!(hy.text, "first second");
    assert_eq!(
        hy.editor
            .register('0')
            .map(|r| (r.content.as_str(), r.kind)),
        Some(("first ", RegisterContentKind::Charwise))
    );

    let mut hro = VimHarness::new("read only text", 0);
    hro.editable = false;
    hro.press_str("dw");
    assert_eq!(hro.text, "read only text");
    hro.press_str("yw");
    assert_eq!(
        hro.editor.register('0').map(|r| r.content.as_str()),
        Some("read ")
    );
}

#[test]
fn vim_indent_outdent_line_and_editor_insert_newline_work() {
    let mut h = VimHarness::new("one\ntwo\nthree", 0);
    h.press_str("2>>");
    assert_eq!(h.text, "  one\n  two\nthree");
    h.press_str("2<<");
    assert_eq!(h.text, "one\ntwo\nthree");

    h.cursor = 4;
    let indent_res = h.dispatch_invocation(&CommandInvocation::simple(CommandId::VimIndentLine));
    assert!(indent_res.handled);
    assert_eq!(h.text, "one\n  two\nthree");
    let outdent_res = h.dispatch_invocation(&CommandInvocation::simple(CommandId::VimOutdentLine));
    assert!(outdent_res.handled);
    assert_eq!(h.text, "one\ntwo\nthree");

    h.cursor = 3;
    h.selection_len = 0;
    let nl_res = h.dispatch_invocation(&CommandInvocation::simple(CommandId::EditorInsertNewline));
    assert!(nl_res.handled);
    assert_eq!(h.text, "one\n\ntwo\nthree");
    assert_eq!(h.cursor, 4);

    h.cursor = 4;
    h.selection_len = 4;
    let nl_sel = h.dispatch_invocation(&CommandInvocation::simple(CommandId::EditorInsertNewline));
    assert!(nl_sel.handled);
    assert_eq!(h.text, "one\n\n\nthree");
    assert_eq!(h.cursor, 5);
}

#[test]
fn vim_repeat_last_replays_operators_inserts_and_counts() {
    let mut h1 = VimHarness::new("a\nb\nc\nd", 0);
    h1.press_str("dd");
    assert_eq!(h1.text, "b\nc\nd");
    h1.press_str(".");
    assert_eq!(h1.text, "c\nd");

    let mut h2 = VimHarness::new("alpha beta gamma delta", 0);
    h2.press_str("cw");
    h2.press_str("X");
    h2.press(esc());
    assert_eq!(h2.text, "X beta gamma delta");
    h2.press_str("w");
    h2.press_str(".");
    assert_eq!(h2.text, "X X gamma delta");
    h2.press_str("w");
    h2.press_str("2.");
    assert_eq!(h2.text, "X X X");

    let mut h3 = VimHarness::new("line1\nline2", 0);
    h3.press_str("o");
    h3.press_str("你好");
    h3.press(esc());
    assert_eq!(h3.text, "line1\n你好\nline2");
    h3.press_str(".");
    assert_eq!(h3.text, "line1\n你好\n你好\nline2");

    let mut h4 = VimHarness::new("a\nb\nc", 0);
    h4.press_str(">>");
    assert_eq!(h4.text, "  a\nb\nc");
    h4.press_str("j.");
    assert_eq!(h4.text, "  a\n  b\nc");

    let mut h5 = VimHarness::new("one two\nthree four", 0);
    h5.press_str("dw");
    assert_eq!(h5.text, "two\nthree four");
    h5.press_str("yy");
    h5.press_str("j.");
    assert_eq!(h5.text, "two\nfour");

    let mut h6 = VimHarness::new("abc", 0);
    h6.press_str("rx");
    assert_eq!(h6.text, "xbc");
    h6.press_str("l.");
    assert_eq!(h6.text, "xxc");

    let mut h7 = VimHarness::new("one\n  two\nthree", 0);
    h7.press_str("J");
    assert_eq!(h7.text, "one two\nthree");
    h7.press_str(".");
    assert_eq!(h7.text, "one two three");
}

#[test]
fn vim_registers_preserve_linewise_charwise_named_and_clipboard_semantics() {
    let mut h = VimHarness::new("alpha\nbeta\ngamma", 0);
    h.press_str("\"ayy");
    assert_eq!(
        h.editor.register('a').map(|r| (r.content.as_str(), r.kind)),
        Some(("alpha\n", RegisterContentKind::Linewise))
    );
    h.press_str("jdd");
    assert_eq!(h.text, "alpha\ngamma");
    assert_eq!(
        h.editor.register('0').map(|r| r.content.as_str()),
        Some("alpha\n")
    );
    assert_eq!(
        h.editor.register('"').map(|r| r.content.as_str()),
        Some("beta\n")
    );

    h.press_str("\"ap");
    assert_eq!(h.text, "alpha\ngamma\nalpha");
    h.press_str("P");
    assert_eq!(h.text, "alpha\ngamma\nbeta\nalpha");

    let mut hc = VimHarness::new("hello world", 0);
    hc.press_str("dw");
    assert_eq!(hc.text, "world");
    hc.press_str("p");
    assert_eq!(hc.text, "whello orld");

    let mut hbh = VimHarness::new("keep\ndrop\nlast", 0);
    hbh.press_str("yy");
    hbh.press_str("j\"_dd");
    assert_eq!(hbh.text, "keep\nlast");
    assert_eq!(
        hbh.editor.register('"').map(|r| r.content.as_str()),
        Some("keep\n")
    );

    let mut hclip = VimHarness::new("clip line\nsecond", 0);
    hclip.press_str("\"+yy");
    assert_eq!(hclip.clipboard.as_deref(), Some("clip line\n"));
    hclip.press_str("j\"+p");
    assert_eq!(hclip.text, "clip line\nsclip line\necond");

    let inv_op = CommandInvocation {
        command: CommandId::VimDeleteMotion,
        count: 1,
        register: Some('b'),
        operator: Some(VimOperator::Delete),
        target: Some(CommandTarget::Motion(VimMotion::FindCharForward('o'))),
        char_arg: Some('o'),
        text_arg: None,
        args: None,
    };
    let mut hop = VimHarness::new("hello world", 0);
    hop.dispatch_invocation(&inv_op);
    assert_eq!(hop.text, " world");
    assert_eq!(
        hop.editor
            .register('b')
            .map(|r| (r.content.as_str(), r.kind)),
        Some(("hello", RegisterContentKind::Charwise))
    );
}

#[test]
fn vim_text_objects_visual_mode_repeat_find_and_change_motions_work() {
    let mut ht = VimHarness::new("say \"hello world\" (one two)", 6);
    ht.press_str("yi\"");
    assert_eq!(
        ht.editor.register('0').map(|r| r.content.as_str()),
        Some("hello world")
    );
    ht.press_str("diw");
    assert_eq!(ht.text, "say \" world\" (one two)");
    ht.cursor = 17;
    ht.press_str("da(");
    assert_eq!(ht.text, "say \" world\" ");

    let mut hciw = VimHarness::new("foo bar baz", 5);
    hciw.press_str("ciw");
    hciw.press_str("qux");
    hciw.press(esc());
    assert_eq!(hciw.text, "foo qux baz");
    hciw.press_str("w.");
    assert_eq!(hciw.text, "foo qux qux");

    let mut hv = VimHarness::new("alpha beta gamma", 0);
    hv.press_str("vwy");
    assert_eq!(
        hv.editor
            .register('0')
            .map(|r| (r.content.as_str(), r.kind)),
        Some(("alpha b", RegisterContentKind::Charwise))
    );
    hv.press_str("0ved");
    assert_eq!(hv.text, " beta gamma");

    let mut hvl = VimHarness::new("l1\nl2\nl3\nl4", 0);
    hvl.press_str("Vj>");
    assert_eq!(hvl.text, "  l1\n  l2\nl3\nl4");
    hvl.press_str("Vjc");
    hvl.press_str("top");
    hvl.press(esc());
    assert_eq!(hvl.text, "top\nl3\nl4");

    let mut hrf = VimHarness::new("a:b:c:d", 0);
    hrf.press_str("f:");
    assert_eq!(hrf.cursor, 1);
    hrf.press_str("d;");
    assert_eq!(hrf.text, "ac:d");
    hrf.press_str("$d,");
    assert_eq!(hrf.text, "ac");

    let mut hc_line = VimHarness::new("first\nsecond\n\nthird", 0);
    hc_line.press_str("c}");
    hc_line.press_str("one");
    hc_line.press(esc());
    assert_eq!(hc_line.text, "one\nthird");

    let mut hc_cc = VimHarness::new("  keep\nnext", 2);
    hc_cc.press_str("cc");
    hc_cc.press_str("replaced");
    hc_cc.press(esc());
    assert_eq!(hc_cc.text, "replaced\nnext");
    hc_cc.press_str("j.");
    assert_eq!(hc_cc.text, "replaced\nreplaced");

    let mut h3dg = VimHarness::new("r1\nr2\nr3\nr4", 0);
    h3dg.press_str("3dG");
    assert_eq!(h3dg.text, "r4");

    let mut hyb = VimHarness::new("fn (a, b) end", 3);
    hyb.press_str("y%");
    assert_eq!(
        hyb.editor.register('0').map(|r| r.content.as_str()),
        Some("(a, b)")
    );

    let mut h_bs = VimHarness::new("hello world", 0);
    h_bs.press_str("i");
    h_bs.press_str("ab");
    h_bs.press(KeyEvent::new(KeyCode::Backspace, Modifiers::NONE));
    h_bs.press_str("X");
    h_bs.press(esc());
    assert_eq!(h_bs.text, "aXhello world");
    h_bs.press_str("w2.");
    assert_eq!(h_bs.text, "aXhello aXaXworld");

    let mut h_o2 = VimHarness::new("head\ntail", 0);
    h_o2.press_str("o");
    h_o2.press_str("mid");
    h_o2.press(esc());
    h_o2.press_str("2.");
    assert_eq!(h_o2.text, "head\nmid\nmid\nmid\ntail");

    h_o2.editor.sync_mode(VimMode::Visual);
    h_o2.editor.clear_transient_state();
}

#[test]
fn vim_characterwise_visual_delete_change_and_indent_dot_repeat() {
    let mut hd = VimHarness::new("abcdef ghi", 0);
    hd.press_str("v2ld");
    assert_eq!(hd.text, "def ghi");
    assert_eq!(hd.cursor, 0);
    hd.press_str(".");
    assert_eq!(hd.text, " ghi");
    assert_eq!(hd.cursor, 0);

    let mut hc = VimHarness::new("abcdef ghijkl", 0);
    hc.press_str("v2lc");
    hc.press_str("XYZ");
    hc.press(esc());
    assert_eq!(hc.text, "XYZdef ghijkl");
    assert_eq!(hc.cursor, 2);
    hc.press_str("w.");
    assert_eq!(hc.text, "XYZdef XYZjkl");
    assert_eq!(hc.cursor, 9);

    let mut hi = VimHarness::new("one\ntwo\nthree", 0);
    hi.press_str("v2l>");
    assert_eq!(hi.text, "  one\ntwo\nthree");
    hi.press_str("j0.");
    assert_eq!(hi.text, "  one\n  two\nthree");

    let mut him = VimHarness::new("one\ntwo\nthree\nfour", 0);
    him.press_str("vj>");
    assert_eq!(him.text, "  one\n  two\nthree\nfour");
    him.press_str("2j.");
    assert_eq!(him.text, "  one\n  two\n  three\n  four");
}

#[test]
fn vim_change_empty_text_objects_positions_cursor_and_records_repeat() {
    let mut hp = VimHarness::new("() ()", 0);
    hp.press_str("ci(");
    assert_eq!(hp.controller.vim_mode(), VimMode::Insert);
    assert_eq!(hp.cursor, 1);
    hp.press_str("x");
    hp.press(esc());
    assert_eq!(hp.text, "(x) ()");
    assert_eq!(hp.controller.vim_mode(), VimMode::Normal);
    hp.press_str("f(");
    hp.press_str(".");
    assert_eq!(hp.text, "(x) (x)");

    let mut hq = VimHarness::new("\"\" \"\"", 0);
    hq.press_str("ci\"");
    assert_eq!(hq.controller.vim_mode(), VimMode::Insert);
    assert_eq!(hq.cursor, 1);
    hq.press_str("hi");
    hq.press(esc());
    assert_eq!(hq.text, "\"hi\" \"\"");
    hq.press_str("2w.");
    assert_eq!(hq.text, "\"hi\" \"hi\"");
}

#[test]
fn vim_leaving_forward_visual_selection_restores_visual_head() {
    let mut h = VimHarness::new("abcdef", 0);
    h.press_str("v2l");
    assert_eq!(h.cursor, 0);
    assert_eq!(h.selection_len, 3);
    h.press(esc());
    assert_eq!(h.controller.vim_mode(), VimMode::Normal);
    assert_eq!(h.cursor, 2);
    assert_eq!(h.selection_len, 0);

    let mut hv = VimHarness::new("abcdef", 0);
    hv.press_str("v2lv");
    assert_eq!(hv.controller.vim_mode(), VimMode::Normal);
    assert_eq!(hv.cursor, 2);
    assert_eq!(hv.selection_len, 0);

    let mut hvl = VimHarness::new("abc\ndef\nghi", 1);
    hvl.press_str("Vj");
    assert_eq!(hvl.cursor, 0);
    assert_eq!(hvl.selection_len, 8);
    hvl.press(esc());
    assert_eq!(hvl.controller.vim_mode(), VimMode::Normal);
    assert_eq!(hvl.cursor, 5);
    assert_eq!(hvl.selection_len, 0);
}

#[test]
fn vim_visual_text_object_resolves_from_visual_head() {
    let mut hv = VimHarness::new("foo bar", 0);
    hv.press_str("vwiw");
    assert_eq!(hv.cursor, 4);
    assert_eq!(hv.selection_len, 3);
    hv.press_str("d");
    assert_eq!(hv.text, "foo ");

    let mut hvl = VimHarness::new("foo\nbar baz", 0);
    hvl.press_str("Vjiw");
    assert_eq!(hvl.cursor, 4);
    assert_eq!(hvl.selection_len, 3);
}

#[test]
fn vim_quote_text_object_ignores_escaped_quotes() {
    let mut hd = VimHarness::new(r#""say \"hello\" world""#, 7);
    hd.press_str("di\"");
    assert_eq!(hd.text, r#""""#);

    let mut heven = VimHarness::new(r#""path\\" after"#, 1);
    heven.press_str("di\"");
    assert_eq!(heven.text, r#""" after"#);

    let mut hpre = VimHarness::new(r#"foo \" bar "baz""#, 13);
    hpre.press_str("di\"");
    assert_eq!(hpre.text, r#"foo \" bar """#);

    let mut hsq = VimHarness::new(r"'it\'s ok'", 1);
    hsq.press_str("di'");
    assert_eq!(hsq.text, "''");

    let mut hbt = VimHarness::new(r"`a\`b`", 1);
    hbt.press_str("di`");
    assert_eq!(hbt.text, "``");
}
