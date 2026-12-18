use std::collections::HashSet;
use std::str::FromStr;
use typica_keymap::{
    CommandId, CommandRegistry, CommandTarget, ImeSignal, KeyCode, KeyDispatchResult, KeyEvent,
    KeyResolution, KeymapEngine, KeymapError, KeymapMode, KeymapOverrides, Modifiers,
    RegisterContentKind, RegisterEntry, TextObjectKind, TextObjectScope, VimMode, VimMotion,
    VimOperator, VimTextObject,
};

fn key(ch: char) -> KeyEvent {
    KeyEvent::char(ch)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::ctrl(ch)
}

fn alt(ch: char) -> KeyEvent {
    KeyEvent::alt(ch)
}

fn meta(ch: char) -> KeyEvent {
    KeyEvent::meta(ch)
}

fn esc() -> KeyEvent {
    KeyEvent::new(KeyCode::Escape, Modifiers::NONE)
}

fn enter() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, Modifiers::NONE)
}

fn backspace() -> KeyEvent {
    KeyEvent::new(KeyCode::Backspace, Modifiers::NONE)
}

fn ctrl_bracket() -> KeyEvent {
    KeyEvent::ctrl('[')
}

fn dispatch_one(engine: &mut KeymapEngine, ev: KeyEvent) -> KeyDispatchResult {
    let mut results = engine.process_key(ev);
    assert_eq!(results.len(), 1, "expected 1 result, got {results:?}");
    results.pop().expect("single result")
}

fn assert_command(res: KeyDispatchResult, expected: CommandId) -> typica_keymap::CommandInvocation {
    match res.resolution {
        KeyResolution::Command(inv) => {
            assert_eq!(inv.command, expected);
            inv
        }
        other => panic!("expected command {expected:?}, got {other:?}"),
    }
}

#[test]
fn canonical_command_ids_match_keymap_schema() {
    let schema_raw = include_str!("../../../../specs/keymap-schema.json");
    let schema: serde_json::Value = serde_json::from_str(schema_raw).expect("valid schema JSON");
    let enum_values = schema["$defs"]["commandId"]["enum"]
        .as_array()
        .expect("commandId enum array");

    let schema_ids: HashSet<String> = enum_values
        .iter()
        .map(|v| v.as_str().expect("string commandId").to_owned())
        .collect();

    let registry = CommandRegistry::global();
    let registry_ids: HashSet<String> = registry
        .all()
        .iter()
        .map(|d| d.id.as_str().to_owned())
        .collect();

    assert_eq!(schema_ids, registry_ids);
    assert!(CommandId::from_str("editor.toggle_preview").is_ok());
    assert!(CommandId::from_str("nav.quick_open").is_ok());
    assert!(CommandId::from_str("vim.yank_line").is_ok());
    assert!(CommandId::from_str("emacs.kill_line").is_ok());
    assert!(CommandId::from_str("nonexistent.cmd").is_err());
}

#[test]
fn default_keymap_dispatches_standard_shortcuts() {
    let mut engine = KeymapEngine::new(KeymapMode::Default);

    assert_command(
        dispatch_one(&mut engine, meta('k')),
        CommandId::NavQuickOpen,
    );
    assert_command(dispatch_one(&mut engine, meta('n')), CommandId::ItemNew);
    assert_command(dispatch_one(&mut engine, meta('s')), CommandId::ItemSave);
    assert_command(
        dispatch_one(&mut engine, meta('e')),
        CommandId::EditorTogglePreview,
    );

    let pass = dispatch_one(&mut engine, key('a'));
    assert!(matches!(pass.resolution, KeyResolution::PassThrough));
    assert_eq!(pass.ime_signal, None);
}

#[test]
fn vim_mode_transitions_and_ime_signals() {
    let mut engine = KeymapEngine::new(KeymapMode::Vim);
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    let res = dispatch_one(&mut engine, key('i'));
    assert_eq!(res.ime_signal, Some(ImeSignal::RestoreSavedInputSource));
    assert_command(res, CommandId::VimEnterInsert);
    assert_eq!(engine.vim().mode(), VimMode::Insert);

    let typed = dispatch_one(&mut engine, key('h'));
    assert!(matches!(typed.resolution, KeyResolution::PassThrough));
    assert_eq!(typed.ime_signal, None);

    let leave_esc = dispatch_one(&mut engine, esc());
    assert_eq!(leave_esc.ime_signal, Some(ImeSignal::SwitchToAsciiAndSave));
    assert_command(leave_esc, CommandId::VimEnterNormal);
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    let reenter = dispatch_one(&mut engine, key('a'));
    assert_eq!(reenter.ime_signal, Some(ImeSignal::RestoreSavedInputSource));
    assert_command(reenter, CommandId::VimEnterInsertAfter);
    assert_eq!(engine.vim().mode(), VimMode::Insert);

    let leave_ctrl_bracket = dispatch_one(&mut engine, ctrl_bracket());
    assert_eq!(
        leave_ctrl_bracket.ime_signal,
        Some(ImeSignal::SwitchToAsciiAndSave)
    );
    assert_command(leave_ctrl_bracket, CommandId::VimEnterNormal);
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    let no_ime_on_normal_esc = dispatch_one(&mut engine, esc());
    assert_eq!(no_ime_on_normal_esc.ime_signal, None);

    dispatch_one(&mut engine, key('v'));
    assert_eq!(engine.vim().mode(), VimMode::Visual);
    dispatch_one(&mut engine, esc());
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    dispatch_one(&mut engine, key('V'));
    assert_eq!(engine.vim().mode(), VimMode::VisualLine);
    dispatch_one(&mut engine, ctrl_bracket());
    assert_eq!(engine.vim().mode(), VimMode::Normal);
}

#[test]
fn vim_counts_motions_operators_text_objects_and_registers() {
    let mut engine = KeymapEngine::new(KeymapMode::Vim);

    assert!(matches!(
        dispatch_one(&mut engine, key('3')).resolution,
        KeyResolution::Pending { .. }
    ));
    let move_res = assert_command(dispatch_one(&mut engine, key('j')), CommandId::VimMoveDown);
    assert_eq!(move_res.count, 3);

    assert!(matches!(
        dispatch_one(&mut engine, key('1')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('0')).resolution,
        KeyResolution::Pending { .. }
    ));
    let goto_line = assert_command(
        dispatch_one(&mut engine, key('G')),
        CommandId::VimMoveLineNumber,
    );
    assert_eq!(goto_line.count, 10);
    assert_eq!(
        goto_line.target,
        Some(CommandTarget::Motion(VimMotion::LineNumber(10)))
    );

    assert_command(
        dispatch_one(&mut engine, key('0')),
        CommandId::VimMoveLineStart,
    );

    assert!(matches!(
        dispatch_one(&mut engine, key('g')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut engine, key('g')),
        CommandId::VimMoveDocStart,
    );

    assert!(matches!(
        dispatch_one(&mut engine, key('f')).resolution,
        KeyResolution::Pending { .. }
    ));
    let find_char = assert_command(
        dispatch_one(&mut engine, key('x')),
        CommandId::VimFindCharForward,
    );
    assert_eq!(find_char.char_arg, Some('x'));

    assert!(matches!(
        dispatch_one(&mut engine, key('2')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('d')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('3')).resolution,
        KeyResolution::Pending { .. }
    ));
    let del_words = assert_command(
        dispatch_one(&mut engine, key('w')),
        CommandId::VimDeleteMotion,
    );
    assert_eq!(del_words.count, 6);
    assert_eq!(del_words.operator, Some(VimOperator::Delete));
    assert_eq!(
        del_words.target,
        Some(CommandTarget::Motion(VimMotion::WordForward))
    );

    assert!(matches!(
        dispatch_one(&mut engine, key('c')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('i')).resolution,
        KeyResolution::Pending { .. }
    ));
    let change_inner_word = dispatch_one(&mut engine, key('w'));
    assert_eq!(
        change_inner_word.ime_signal,
        Some(ImeSignal::RestoreSavedInputSource)
    );
    let inv = assert_command(change_inner_word, CommandId::VimChangeMotion);
    assert_eq!(inv.operator, Some(VimOperator::Change));
    assert_eq!(
        inv.target,
        Some(CommandTarget::TextObject(VimTextObject {
            scope: TextObjectScope::Inner,
            kind: TextObjectKind::Word,
        }))
    );
    assert_eq!(engine.vim().mode(), VimMode::Insert);
    dispatch_one(&mut engine, esc());

    assert!(matches!(
        dispatch_one(&mut engine, key('"')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('a')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('y')).resolution,
        KeyResolution::Pending { .. }
    ));
    let yank_reg = assert_command(dispatch_one(&mut engine, key('y')), CommandId::VimYankLine);
    assert_eq!(yank_reg.register, Some('a'));

    engine.vim_mut().set_register(
        'a',
        RegisterEntry {
            content: "hello\n".to_owned(),
            kind: RegisterContentKind::Linewise,
        },
    );
    assert_eq!(
        engine.vim().register('a').map(|r| r.content.as_str()),
        Some("hello\n")
    );

    assert!(matches!(
        dispatch_one(&mut engine, key('"')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('a')).resolution,
        KeyResolution::Pending { .. }
    ));
    let put_reg = assert_command(dispatch_one(&mut engine, key('p')), CommandId::VimPutAfter);
    assert_eq!(put_reg.register, Some('a'));
    assert_eq!(put_reg.text_arg.as_deref(), Some("hello\n"));
}

#[test]
fn vim_command_mode_and_visual_operators() {
    let mut engine = KeymapEngine::new(KeymapMode::Vim);

    assert_command(
        dispatch_one(&mut engine, key(':')),
        CommandId::VimEnterCommand,
    );
    assert_eq!(engine.vim().mode(), VimMode::Command);

    assert!(matches!(
        dispatch_one(&mut engine, key('w')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('q')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, backspace()).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_eq!(engine.vim().command_buffer(), "w");

    let ex = assert_command(dispatch_one(&mut engine, enter()), CommandId::VimExCommand);
    assert_eq!(ex.text_arg.as_deref(), Some("w"));
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    dispatch_one(&mut engine, key('V'));
    assert_eq!(engine.vim().mode(), VimMode::VisualLine);
    let vis_yank = assert_command(
        dispatch_one(&mut engine, key('y')),
        CommandId::VimYankMotion,
    );
    assert_eq!(vis_yank.operator, Some(VimOperator::Yank));
    assert_eq!(vis_yank.target, Some(CommandTarget::Line));
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    assert_command(dispatch_one(&mut engine, ctrl('r')), CommandId::VimRedo);
}

#[test]
fn emacs_chords_navigation_editing_and_mark_ring() {
    let mut engine = KeymapEngine::new(KeymapMode::Emacs);

    assert_command(
        dispatch_one(&mut engine, ctrl('n')),
        CommandId::EmacsMoveNextLine,
    );
    assert_command(
        dispatch_one(&mut engine, ctrl('p')),
        CommandId::EmacsMovePrevLine,
    );
    assert_command(
        dispatch_one(&mut engine, ctrl('f')),
        CommandId::EmacsMoveForwardChar,
    );
    assert_command(
        dispatch_one(&mut engine, ctrl('b')),
        CommandId::EmacsMoveBackwardChar,
    );
    assert_command(
        dispatch_one(&mut engine, ctrl('a')),
        CommandId::EmacsMoveLineStart,
    );
    assert_command(
        dispatch_one(&mut engine, ctrl('e')),
        CommandId::EmacsMoveLineEnd,
    );
    assert_command(
        dispatch_one(&mut engine, ctrl('k')),
        CommandId::EmacsKillLine,
    );
    assert_command(dispatch_one(&mut engine, ctrl('y')), CommandId::EmacsYank);
    assert_command(
        dispatch_one(&mut engine, alt('x')),
        CommandId::EmacsExecuteExtendedCommand,
    );
    assert_command(
        dispatch_one(&mut engine, alt('f')),
        CommandId::EmacsMoveForwardWord,
    );
    assert_command(
        dispatch_one(&mut engine, alt('b')),
        CommandId::EmacsMoveBackwardWord,
    );

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut engine, ctrl('s')),
        CommandId::EmacsSaveBuffer,
    );

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut engine, ctrl('f')),
        CommandId::EmacsFindFile,
    );

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('c')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut engine, key('p')),
        CommandId::EmacsTogglePreview,
    );

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut engine, ctrl('g')),
        CommandId::EmacsKeyboardQuit,
    );

    let set_mark_event = KeyEvent::new(KeyCode::Space, Modifiers::CTRL);
    assert_command(
        dispatch_one(&mut engine, set_mark_event),
        CommandId::EmacsSetMark,
    );
    engine.emacs_mut().mark_ring_mut().push(10);
    engine.emacs_mut().mark_ring_mut().push(42);
    assert!(engine.emacs().mark_ring().is_region_active());
    assert_eq!(engine.emacs().mark_ring().current(), Some(42));

    assert_eq!(
        engine.emacs_mut().mark_ring_mut().exchange_with_point(88),
        Some(42)
    );
    assert_eq!(engine.emacs().mark_ring().current(), Some(88));

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut engine, set_mark_event),
        CommandId::EmacsPopMark,
    );
    assert_eq!(engine.emacs_mut().mark_ring_mut().pop(), Some(88));
    assert_eq!(engine.emacs().mark_ring().current(), Some(10));

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('5')).resolution,
        KeyResolution::Pending { .. }
    ));
    let repeated = assert_command(
        dispatch_one(&mut engine, ctrl('n')),
        CommandId::EmacsMoveNextLine,
    );
    assert_eq!(repeated.count, 5);
}

#[test]
fn custom_keymap_override_precedence_and_layering() {
    let overrides_json = r#"{
      "version": 1,
      "imeAutoSwitch": false,
      "disabled": [
        { "keys": "Cmd+e", "when": "global" }
      ],
      "global": [
        { "keys": "Cmd+p", "command": "nav.quick_open" },
        { "keys": "Ctrl+l", "command": "editor.insert_link" }
      ],
      "presets": {
        "vim": {
          "normal": [
            { "keys": "Space f", "command": "nav.quick_open" },
            { "keys": "j", "command": "vim.move_up" }
          ],
          "insert": [
            { "keys": "j k", "command": "vim.enter_normal" }
          ]
        },
        "emacs": {
          "bindings": [
            { "keys": "Ctrl+l", "command": "nav.toggle_sidebar" }
          ]
        }
      }
    }"#;

    let overrides = KeymapOverrides::from_json_str(overrides_json).expect("valid overrides");
    let mut vim_engine = KeymapEngine::with_overrides(KeymapMode::Vim, overrides.clone())
        .expect("engine initializes");

    let disabled_res = dispatch_one(&mut vim_engine, meta('e'));
    assert!(matches!(
        disabled_res.resolution,
        KeyResolution::PassThrough
    ));

    assert!(matches!(
        dispatch_one(
            &mut vim_engine,
            KeyEvent::new(KeyCode::Space, Modifiers::NONE)
        )
        .resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut vim_engine, key('f')),
        CommandId::NavQuickOpen,
    );

    assert_command(
        dispatch_one(&mut vim_engine, key('j')),
        CommandId::VimMoveUp,
    );
    assert_command(
        dispatch_one(&mut vim_engine, ctrl('l')),
        CommandId::EditorInsertLink,
    );

    let enter_ins = dispatch_one(&mut vim_engine, key('i'));
    assert_eq!(enter_ins.ime_signal, None);
    assert_eq!(vim_engine.vim().mode(), VimMode::Insert);

    assert!(matches!(
        dispatch_one(&mut vim_engine, key('j')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut vim_engine, key('k')),
        CommandId::VimEnterNormal,
    );
    assert_eq!(vim_engine.vim().mode(), VimMode::Normal);

    let mut emacs_engine =
        KeymapEngine::with_overrides(KeymapMode::Emacs, overrides).expect("emacs engine");
    assert_command(
        dispatch_one(&mut emacs_engine, ctrl('l')),
        CommandId::NavToggleSidebar,
    );

    let bad_cmd = r#"{ "global": [{ "keys": "Cmd+k", "command": "invalid.cmd" }] }"#;
    assert!(matches!(
        KeymapOverrides::from_json_str(bad_cmd),
        Err(KeymapError::InvalidJson(_))
    ));
}

#[test]
fn override_mismatch_flushes_buffered_keys_and_ime_signals_in_order() {
    let overrides_json = r#"{
      "version": 1,
      "imeAutoSwitch": true,
      "presets": {
        "vim": {
          "normal": [
            { "keys": "i x", "command": "nav.quick_open" }
          ],
          "insert": [
            { "keys": "j k", "command": "vim.enter_normal" }
          ]
        }
      }
    }"#;
    let overrides = KeymapOverrides::from_json_str(overrides_json).expect("valid overrides");
    let mut engine = KeymapEngine::with_overrides(KeymapMode::Vim, overrides).expect("engine");

    let pending_i = dispatch_one(&mut engine, key('i'));
    assert!(matches!(
        pending_i.resolution,
        KeyResolution::Pending { .. }
    ));

    let flushed_normal = engine.process_key(key('h'));
    assert_eq!(flushed_normal.len(), 2);
    assert_eq!(
        flushed_normal[0].ime_signal,
        Some(ImeSignal::RestoreSavedInputSource)
    );
    assert_eq!(flushed_normal[0].event, Some(key('i')));
    assert_command(flushed_normal[0].clone(), CommandId::VimEnterInsert);
    assert!(matches!(
        flushed_normal[1].resolution,
        KeyResolution::PassThrough
    ));
    assert_eq!(flushed_normal[1].event, Some(key('h')));
    assert_eq!(engine.vim().mode(), VimMode::Insert);

    let pending_j = dispatch_one(&mut engine, key('j'));
    assert!(matches!(
        pending_j.resolution,
        KeyResolution::Pending { .. }
    ));

    let flushed_just = engine.process_key(key('u'));
    assert_eq!(flushed_just.len(), 2);
    assert!(matches!(
        flushed_just[0].resolution,
        KeyResolution::PassThrough
    ));
    assert_eq!(flushed_just[0].event, Some(key('j')));
    assert!(matches!(
        flushed_just[1].resolution,
        KeyResolution::PassThrough
    ));
    assert_eq!(flushed_just[1].event, Some(key('u')));
    assert!(matches!(
        dispatch_one(&mut engine, key('s')).resolution,
        KeyResolution::PassThrough
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('t')).resolution,
        KeyResolution::PassThrough
    ));

    assert!(matches!(
        dispatch_one(&mut engine, key('j')).resolution,
        KeyResolution::Pending { .. }
    ));
    let j_then_j = engine.process_key(key('j'));
    assert_eq!(j_then_j.len(), 2);
    assert!(matches!(j_then_j[0].resolution, KeyResolution::PassThrough));
    assert_eq!(j_then_j[0].event, Some(key('j')));
    assert!(matches!(
        j_then_j[1].resolution,
        KeyResolution::Pending { .. }
    ));
    let exit_insert = dispatch_one(&mut engine, key('k'));
    assert_eq!(
        exit_insert.ime_signal,
        Some(ImeSignal::SwitchToAsciiAndSave)
    );
    assert_command(exit_insert, CommandId::VimEnterNormal);
    assert_eq!(engine.vim().mode(), VimMode::Normal);
}

#[test]
fn disabled_multi_key_sequences_are_suppressed() {
    let overrides_json = r#"{
      "version": 1,
      "disabled": [
        { "keys": "C-x C-s", "when": "emacs" }
      ]
    }"#;
    let overrides = KeymapOverrides::from_json_str(overrides_json).expect("valid overrides");
    let mut engine = KeymapEngine::with_overrides(KeymapMode::Emacs, overrides).expect("engine");

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    let second = dispatch_one(&mut engine, ctrl('s'));
    assert!(matches!(second.resolution, KeyResolution::PassThrough));
    assert_eq!(engine.emacs().prefix(), typica_keymap::EmacsPrefix::Idle);

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    let find_file = engine.process_key(ctrl('f'));
    assert_eq!(find_file.len(), 2);
    assert!(matches!(
        find_file[0].resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(find_file[1].clone(), CommandId::EmacsFindFile);

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    let after_cu = dispatch_one(&mut engine, ctrl('s'));
    assert!(matches!(after_cu.resolution, KeyResolution::PassThrough));
    assert_eq!(engine.emacs().prefix(), typica_keymap::EmacsPrefix::Idle);
}

#[test]
fn vim_change_overrides_enter_insert_mode_with_ime_signal() {
    let overrides_json = r#"{
      "version": 1,
      "imeAutoSwitch": true,
      "presets": {
        "vim": {
          "normal": [
            { "keys": "S", "command": "vim.change_line" },
            { "keys": "Q", "command": "vim.change_to_line_end" }
          ]
        }
      }
    }"#;
    let overrides = KeymapOverrides::from_json_str(overrides_json).expect("valid overrides");
    let mut engine = KeymapEngine::with_overrides(KeymapMode::Vim, overrides).expect("engine");

    let res_line = dispatch_one(&mut engine, key('S'));
    assert_eq!(
        res_line.ime_signal,
        Some(ImeSignal::RestoreSavedInputSource)
    );
    assert_command(res_line, CommandId::VimChangeLine);
    assert_eq!(engine.vim().mode(), VimMode::Insert);

    dispatch_one(&mut engine, esc());
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    let res_eol = dispatch_one(&mut engine, key('Q'));
    assert_eq!(res_eol.ime_signal, Some(ImeSignal::RestoreSavedInputSource));
    assert_command(res_eol, CommandId::VimChangeToLineEnd);
    assert_eq!(engine.vim().mode(), VimMode::Insert);
}

#[test]
fn vim_find_and_replace_accept_space_events() {
    let mut engine = KeymapEngine::new(KeymapMode::Vim);
    let space = KeyEvent::new(KeyCode::Space, Modifiers::NONE);

    assert!(matches!(
        dispatch_one(&mut engine, key('f')).resolution,
        KeyResolution::Pending { .. }
    ));
    let find_space = assert_command(
        dispatch_one(&mut engine, space),
        CommandId::VimFindCharForward,
    );
    assert_eq!(find_space.char_arg, Some(' '));
    assert_eq!(
        find_space.target,
        Some(CommandTarget::Motion(VimMotion::FindCharForward(' ')))
    );

    assert!(matches!(
        dispatch_one(&mut engine, key('t')).resolution,
        KeyResolution::Pending { .. }
    ));
    let till_space = assert_command(
        dispatch_one(&mut engine, space),
        CommandId::VimTillCharForward,
    );
    assert_eq!(till_space.char_arg, Some(' '));

    assert!(matches!(
        dispatch_one(&mut engine, key('F')).resolution,
        KeyResolution::Pending { .. }
    ));
    let find_back_space = assert_command(
        dispatch_one(&mut engine, space),
        CommandId::VimFindCharBackward,
    );
    assert_eq!(find_back_space.char_arg, Some(' '));

    assert!(matches!(
        dispatch_one(&mut engine, key('T')).resolution,
        KeyResolution::Pending { .. }
    ));
    let till_back_space = assert_command(
        dispatch_one(&mut engine, space),
        CommandId::VimTillCharBackward,
    );
    assert_eq!(till_back_space.char_arg, Some(' '));

    assert!(matches!(
        dispatch_one(&mut engine, key('r')).resolution,
        KeyResolution::Pending { .. }
    ));
    let replace_space = assert_command(dispatch_one(&mut engine, space), CommandId::VimReplaceChar);
    assert_eq!(replace_space.char_arg, Some(' '));

    assert!(matches!(
        dispatch_one(&mut engine, key('d')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('f')).resolution,
        KeyResolution::Pending { .. }
    ));
    let df_space = assert_command(dispatch_one(&mut engine, space), CommandId::VimDeleteMotion);
    assert_eq!(df_space.char_arg, Some(' '));
    assert_eq!(
        df_space.target,
        Some(CommandTarget::Motion(VimMotion::FindCharForward(' ')))
    );

    assert!(matches!(
        dispatch_one(&mut engine, key('c')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('t')).resolution,
        KeyResolution::Pending { .. }
    ));
    let ct_space_res = dispatch_one(&mut engine, space);
    assert_eq!(
        ct_space_res.ime_signal,
        Some(ImeSignal::RestoreSavedInputSource)
    );
    let ct_space = assert_command(ct_space_res, CommandId::VimChangeMotion);
    assert_eq!(ct_space.char_arg, Some(' '));
    assert_eq!(
        ct_space.target,
        Some(CommandTarget::Motion(VimMotion::TillCharForward(' ')))
    );
    assert_eq!(engine.vim().mode(), VimMode::Insert);
}

#[test]
fn vim_open_line_preserves_count() {
    let mut engine = KeymapEngine::new(KeymapMode::Vim);

    assert!(matches!(
        dispatch_one(&mut engine, key('3')).resolution,
        KeyResolution::Pending { .. }
    ));
    let open_below = dispatch_one(&mut engine, key('o'));
    assert_eq!(
        open_below.ime_signal,
        Some(ImeSignal::RestoreSavedInputSource)
    );
    let below_inv = assert_command(open_below, CommandId::VimOpenLineBelow);
    assert_eq!(below_inv.count, 3);
    assert_eq!(engine.vim().mode(), VimMode::Insert);

    dispatch_one(&mut engine, esc());
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    assert!(matches!(
        dispatch_one(&mut engine, key('3')).resolution,
        KeyResolution::Pending { .. }
    ));
    let open_above = dispatch_one(&mut engine, key('O'));
    assert_eq!(
        open_above.ime_signal,
        Some(ImeSignal::RestoreSavedInputSource)
    );
    let above_inv = assert_command(open_above, CommandId::VimOpenLineAbove);
    assert_eq!(above_inv.count, 3);
    assert_eq!(engine.vim().mode(), VimMode::Insert);

    dispatch_one(&mut engine, esc());
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    let single_below = assert_command(
        dispatch_one(&mut engine, key('o')),
        CommandId::VimOpenLineBelow,
    );
    assert_eq!(single_below.count, 1);
}

#[test]
fn emacs_universal_arg_persists_across_chord_prefixes() {
    let mut engine = KeymapEngine::new(KeymapMode::Emacs);

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('3')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    let other_window = assert_command(
        dispatch_one(&mut engine, key('o')),
        CommandId::EmacsOtherWindow,
    );
    assert_eq!(other_window.count, 3);
    assert_eq!(engine.emacs().prefix(), typica_keymap::EmacsPrefix::Idle);

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    let plain_other_window = assert_command(
        dispatch_one(&mut engine, key('o')),
        CommandId::EmacsOtherWindow,
    );
    assert_eq!(plain_other_window.count, 1);

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('3')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, ctrl('c')).resolution,
        KeyResolution::Pending { .. }
    ));
    let toggle_preview = assert_command(
        dispatch_one(&mut engine, key('p')),
        CommandId::EmacsTogglePreview,
    );
    assert_eq!(toggle_preview.count, 3);
    assert_eq!(engine.emacs().prefix(), typica_keymap::EmacsPrefix::Idle);

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, ctrl('c')).resolution,
        KeyResolution::Pending { .. }
    ));
    let search = assert_command(dispatch_one(&mut engine, key('s')), CommandId::NavSearch);
    assert_eq!(search.count, 4);

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('5')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(
        dispatch_one(&mut engine, ctrl('g')),
        CommandId::EmacsKeyboardQuit,
    );

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    let after_quit = assert_command(
        dispatch_one(&mut engine, key('o')),
        CommandId::EmacsOtherWindow,
    );
    assert_eq!(after_quit.count, 1);

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('7')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('z')).resolution,
        KeyResolution::Consumed
    ));

    assert!(matches!(
        dispatch_one(&mut engine, ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    let after_unknown = assert_command(
        dispatch_one(&mut engine, key('o')),
        CommandId::EmacsOtherWindow,
    );
    assert_eq!(after_unknown.count, 1);
}

#[test]
fn remote_overrides_reject_sensitive_commands_until_locally_approved() {
    let benign_json = r#"{
      "version": 1,
      "global": [
        { "keys": "Ctrl+Alt+o", "command": "nav.quick_open" },
        { "keys": "Ctrl+Alt+l", "command": "editor.insert_link" }
      ],
      "presets": {
        "vim": {
          "normal": [{ "keys": "J", "command": "vim.move_down" }]
        }
      }
    }"#;
    let benign = KeymapOverrides::from_remote_json_str(benign_json, false)
        .expect("benign remote overrides allowed");
    assert!(!benign.requires_local_approval());
    assert!(benign.sensitive_commands().is_empty());

    let mut engine = KeymapEngine::new(KeymapMode::Default);
    engine
        .set_remote_overrides_json(benign_json, false)
        .expect("apply benign remote overrides");
    let ctrl_alt = Modifiers {
        ctrl: true,
        alt: true,
        shift: false,
        meta: false,
    };
    assert_command(
        dispatch_one(&mut engine, KeyEvent::new(KeyCode::Char('o'), ctrl_alt)),
        CommandId::NavQuickOpen,
    );

    let malicious_json = r#"{
      "version": 1,
      "global": [
        { "keys": "a", "command": "editor.paste" },
        { "keys": "b", "command": "item.save" },
        { "keys": "c", "command": "editor.paste" }
      ]
    }"#;
    let parsed_local = KeymapOverrides::from_json_str(malicious_json).expect("local overrides ok");
    assert!(parsed_local.requires_local_approval());
    assert_eq!(
        parsed_local.sensitive_commands(),
        vec![CommandId::EditorPaste, CommandId::ItemSave]
    );
    assert!(matches!(
        KeymapOverrides::from_remote_json_str(malicious_json, false),
        Err(KeymapError::SensitiveCommandRequiresApproval(cmd)) if cmd == "editor.paste"
    ));
    assert!(matches!(
        engine.set_remote_overrides_json(malicious_json, false),
        Err(KeymapError::SensitiveCommandRequiresApproval(cmd)) if cmd == "editor.paste"
    ));
    assert!(matches!(
        dispatch_one(&mut engine, key('a')).resolution,
        KeyResolution::PassThrough
    ));
    assert_command(
        dispatch_one(&mut engine, KeyEvent::new(KeyCode::Char('o'), ctrl_alt)),
        CommandId::NavQuickOpen,
    );

    let layer_cases = [
        (
            r#"{"version":1,"presets":{"default":{"bindings":[{"keys":"a","command":"editor.cut"}]}}}"#,
            "editor.cut",
        ),
        (
            r#"{"version":1,"presets":{"vim":{"bindings":[{"keys":"a","command":"item.share"}]}}}"#,
            "item.share",
        ),
        (
            r#"{"version":1,"presets":{"vim":{"normal":[{"keys":"a","command":"vim.put_after"}]}}}"#,
            "vim.put_after",
        ),
        (
            r#"{"version":1,"presets":{"vim":{"normal":[{"keys":"a","command":"vim.repeat_last"}]}}}"#,
            "vim.repeat_last",
        ),
        (
            r#"{"version":1,"presets":{"vim":{"insert":[{"keys":"a","command":"editor.copy"}]}}}"#,
            "editor.copy",
        ),
        (
            r#"{"version":1,"presets":{"vim":{"visual":[{"keys":"a","command":"vim.yank_line"}]}}}"#,
            "vim.yank_line",
        ),
        (
            r#"{"version":1,"presets":{"vim":{"visual_line":[{"keys":"a","command":"item.delete"}]}}}"#,
            "item.delete",
        ),
        (
            r#"{"version":1,"presets":{"vim":{"command":[{"keys":"a","command":"vim.ex_command"}]}}}"#,
            "vim.ex_command",
        ),
        (
            r#"{"version":1,"presets":{"emacs":{"bindings":[{"keys":"a","command":"emacs.yank"}]}}}"#,
            "emacs.yank",
        ),
        (
            r#"{"version":1,"global":[{"keys":"a","command":"item.export"}]}"#,
            "item.export",
        ),
        (
            r#"{"version":1,"global":[{"keys":"a","command":"sync.trigger"}]}"#,
            "sync.trigger",
        ),
        (
            r#"{"version":1,"global":[{"keys":"a","command":"app.lock_vault"}]}"#,
            "app.lock_vault",
        ),
        (
            r#"{"version":1,"global":[{"keys":"a","command":"emacs.save_buffer"}]}"#,
            "emacs.save_buffer",
        ),
        (
            r#"{"version":1,"global":[{"keys":"a","command":"emacs.execute_extended_command"}]}"#,
            "emacs.execute_extended_command",
        ),
    ];
    assert!(CommandId::VimRepeatLast.is_sensitive_for_remote_override());
    for (json, expected_cmd) in layer_cases {
        let parsed = KeymapOverrides::from_json_str(json).expect("local overrides parse");
        assert!(matches!(
            parsed.validate_for_remote_activation(false),
            Err(KeymapError::SensitiveCommandRequiresApproval(cmd)) if cmd == expected_cmd
        ));
        assert!(matches!(
            KeymapOverrides::from_remote_json_str(json, false),
            Err(KeymapError::SensitiveCommandRequiresApproval(cmd)) if cmd == expected_cmd
        ));
        assert!(matches!(
            engine.set_remote_overrides_json(json, false),
            Err(KeymapError::SensitiveCommandRequiresApproval(cmd)) if cmd == expected_cmd
        ));
    }

    engine
        .set_remote_overrides_json(malicious_json, true)
        .expect("locally approved remote overrides allowed");
    assert_command(dispatch_one(&mut engine, key('a')), CommandId::EditorPaste);
    assert_command(dispatch_one(&mut engine, key('b')), CommandId::ItemSave);
}
