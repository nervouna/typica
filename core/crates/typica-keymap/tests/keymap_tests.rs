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

    assert_command(engine.process_key(meta('k')), CommandId::NavQuickOpen);
    assert_command(engine.process_key(meta('n')), CommandId::ItemNew);
    assert_command(engine.process_key(meta('s')), CommandId::ItemSave);
    assert_command(
        engine.process_key(meta('e')),
        CommandId::EditorTogglePreview,
    );

    let pass = engine.process_key(key('a'));
    assert!(matches!(pass.resolution, KeyResolution::PassThrough));
    assert_eq!(pass.ime_signal, None);
}

#[test]
fn vim_mode_transitions_and_ime_signals() {
    let mut engine = KeymapEngine::new(KeymapMode::Vim);
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    let res = engine.process_key(key('i'));
    assert_eq!(res.ime_signal, Some(ImeSignal::RestoreSavedInputSource));
    assert_command(res, CommandId::VimEnterInsert);
    assert_eq!(engine.vim().mode(), VimMode::Insert);

    let typed = engine.process_key(key('h'));
    assert!(matches!(typed.resolution, KeyResolution::PassThrough));
    assert_eq!(typed.ime_signal, None);

    let leave_esc = engine.process_key(esc());
    assert_eq!(leave_esc.ime_signal, Some(ImeSignal::SwitchToAsciiAndSave));
    assert_command(leave_esc, CommandId::VimEnterNormal);
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    let reenter = engine.process_key(key('a'));
    assert_eq!(reenter.ime_signal, Some(ImeSignal::RestoreSavedInputSource));
    assert_command(reenter, CommandId::VimEnterInsertAfter);
    assert_eq!(engine.vim().mode(), VimMode::Insert);

    let leave_ctrl_bracket = engine.process_key(ctrl_bracket());
    assert_eq!(
        leave_ctrl_bracket.ime_signal,
        Some(ImeSignal::SwitchToAsciiAndSave)
    );
    assert_command(leave_ctrl_bracket, CommandId::VimEnterNormal);
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    let no_ime_on_normal_esc = engine.process_key(esc());
    assert_eq!(no_ime_on_normal_esc.ime_signal, None);

    engine.process_key(key('v'));
    assert_eq!(engine.vim().mode(), VimMode::Visual);
    engine.process_key(esc());
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    engine.process_key(key('V'));
    assert_eq!(engine.vim().mode(), VimMode::VisualLine);
    engine.process_key(ctrl_bracket());
    assert_eq!(engine.vim().mode(), VimMode::Normal);
}

#[test]
fn vim_counts_motions_operators_text_objects_and_registers() {
    let mut engine = KeymapEngine::new(KeymapMode::Vim);

    assert!(matches!(
        engine.process_key(key('3')).resolution,
        KeyResolution::Pending { .. }
    ));
    let move_res = assert_command(engine.process_key(key('j')), CommandId::VimMoveDown);
    assert_eq!(move_res.count, 3);

    assert!(matches!(
        engine.process_key(key('1')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('0')).resolution,
        KeyResolution::Pending { .. }
    ));
    let goto_line = assert_command(engine.process_key(key('G')), CommandId::VimMoveLineNumber);
    assert_eq!(goto_line.count, 10);
    assert_eq!(
        goto_line.target,
        Some(CommandTarget::Motion(VimMotion::LineNumber(10)))
    );

    assert_command(engine.process_key(key('0')), CommandId::VimMoveLineStart);

    assert!(matches!(
        engine.process_key(key('g')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(engine.process_key(key('g')), CommandId::VimMoveDocStart);

    assert!(matches!(
        engine.process_key(key('f')).resolution,
        KeyResolution::Pending { .. }
    ));
    let find_char = assert_command(engine.process_key(key('x')), CommandId::VimFindCharForward);
    assert_eq!(find_char.char_arg, Some('x'));

    assert!(matches!(
        engine.process_key(key('2')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('d')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('3')).resolution,
        KeyResolution::Pending { .. }
    ));
    let del_words = assert_command(engine.process_key(key('w')), CommandId::VimDeleteMotion);
    assert_eq!(del_words.count, 6);
    assert_eq!(del_words.operator, Some(VimOperator::Delete));
    assert_eq!(
        del_words.target,
        Some(CommandTarget::Motion(VimMotion::WordForward))
    );

    assert!(matches!(
        engine.process_key(key('c')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('i')).resolution,
        KeyResolution::Pending { .. }
    ));
    let change_inner_word = engine.process_key(key('w'));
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
    engine.process_key(esc());

    assert!(matches!(
        engine.process_key(key('"')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('a')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('y')).resolution,
        KeyResolution::Pending { .. }
    ));
    let yank_reg = assert_command(engine.process_key(key('y')), CommandId::VimYankLine);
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
        engine.process_key(key('"')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('a')).resolution,
        KeyResolution::Pending { .. }
    ));
    let put_reg = assert_command(engine.process_key(key('p')), CommandId::VimPutAfter);
    assert_eq!(put_reg.register, Some('a'));
    assert_eq!(put_reg.text_arg.as_deref(), Some("hello\n"));
}

#[test]
fn vim_command_mode_and_visual_operators() {
    let mut engine = KeymapEngine::new(KeymapMode::Vim);

    assert_command(engine.process_key(key(':')), CommandId::VimEnterCommand);
    assert_eq!(engine.vim().mode(), VimMode::Command);

    assert!(matches!(
        engine.process_key(key('w')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('q')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(backspace()).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_eq!(engine.vim().command_buffer(), "w");

    let ex = assert_command(engine.process_key(enter()), CommandId::VimExCommand);
    assert_eq!(ex.text_arg.as_deref(), Some("w"));
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    engine.process_key(key('V'));
    assert_eq!(engine.vim().mode(), VimMode::VisualLine);
    let vis_yank = assert_command(engine.process_key(key('y')), CommandId::VimYankMotion);
    assert_eq!(vis_yank.operator, Some(VimOperator::Yank));
    assert_eq!(vis_yank.target, Some(CommandTarget::Line));
    assert_eq!(engine.vim().mode(), VimMode::Normal);

    assert_command(engine.process_key(ctrl('r')), CommandId::VimRedo);
}

#[test]
fn emacs_chords_navigation_editing_and_mark_ring() {
    let mut engine = KeymapEngine::new(KeymapMode::Emacs);

    assert_command(engine.process_key(ctrl('n')), CommandId::EmacsMoveNextLine);
    assert_command(engine.process_key(ctrl('p')), CommandId::EmacsMovePrevLine);
    assert_command(
        engine.process_key(ctrl('f')),
        CommandId::EmacsMoveForwardChar,
    );
    assert_command(
        engine.process_key(ctrl('b')),
        CommandId::EmacsMoveBackwardChar,
    );
    assert_command(engine.process_key(ctrl('a')), CommandId::EmacsMoveLineStart);
    assert_command(engine.process_key(ctrl('e')), CommandId::EmacsMoveLineEnd);
    assert_command(engine.process_key(ctrl('k')), CommandId::EmacsKillLine);
    assert_command(engine.process_key(ctrl('y')), CommandId::EmacsYank);
    assert_command(
        engine.process_key(alt('x')),
        CommandId::EmacsExecuteExtendedCommand,
    );
    assert_command(
        engine.process_key(alt('f')),
        CommandId::EmacsMoveForwardWord,
    );
    assert_command(
        engine.process_key(alt('b')),
        CommandId::EmacsMoveBackwardWord,
    );

    assert!(matches!(
        engine.process_key(ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(engine.process_key(ctrl('s')), CommandId::EmacsSaveBuffer);

    assert!(matches!(
        engine.process_key(ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(engine.process_key(ctrl('f')), CommandId::EmacsFindFile);

    assert!(matches!(
        engine.process_key(ctrl('c')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(engine.process_key(key('p')), CommandId::EmacsTogglePreview);

    assert!(matches!(
        engine.process_key(ctrl('x')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(engine.process_key(ctrl('g')), CommandId::EmacsKeyboardQuit);

    let set_mark_event = KeyEvent::new(KeyCode::Space, Modifiers::CTRL);
    assert_command(engine.process_key(set_mark_event), CommandId::EmacsSetMark);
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
        engine.process_key(ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(engine.process_key(set_mark_event), CommandId::EmacsPopMark);
    assert_eq!(engine.emacs_mut().mark_ring_mut().pop(), Some(88));
    assert_eq!(engine.emacs().mark_ring().current(), Some(10));

    assert!(matches!(
        engine.process_key(ctrl('u')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert!(matches!(
        engine.process_key(key('5')).resolution,
        KeyResolution::Pending { .. }
    ));
    let repeated = assert_command(engine.process_key(ctrl('n')), CommandId::EmacsMoveNextLine);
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

    let disabled_res = vim_engine.process_key(meta('e'));
    assert!(matches!(
        disabled_res.resolution,
        KeyResolution::PassThrough
    ));

    assert!(matches!(
        vim_engine
            .process_key(KeyEvent::new(KeyCode::Space, Modifiers::NONE))
            .resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(vim_engine.process_key(key('f')), CommandId::NavQuickOpen);

    assert_command(vim_engine.process_key(key('j')), CommandId::VimMoveUp);
    assert_command(
        vim_engine.process_key(ctrl('l')),
        CommandId::EditorInsertLink,
    );

    let enter_ins = vim_engine.process_key(key('i'));
    assert_eq!(enter_ins.ime_signal, None);
    assert_eq!(vim_engine.vim().mode(), VimMode::Insert);

    assert!(matches!(
        vim_engine.process_key(key('j')).resolution,
        KeyResolution::Pending { .. }
    ));
    assert_command(vim_engine.process_key(key('k')), CommandId::VimEnterNormal);
    assert_eq!(vim_engine.vim().mode(), VimMode::Normal);

    let mut emacs_engine =
        KeymapEngine::with_overrides(KeymapMode::Emacs, overrides).expect("emacs engine");
    assert_command(
        emacs_engine.process_key(ctrl('l')),
        CommandId::NavToggleSidebar,
    );

    let bad_cmd = r#"{ "global": [{ "keys": "Cmd+k", "command": "invalid.cmd" }] }"#;
    assert!(matches!(
        KeymapOverrides::from_json_str(bad_cmd),
        Err(KeymapError::InvalidJson(_))
    ));
}
