use std::sync::Arc;
use tempfile::TempDir;
use typica_keymap::{CommandId, CommandInvocation, KeyCode, KeyEvent, KeymapMode, Modifiers};
use typica_linux_core::{
    EditorMatchRange, EditorPresentationMode, ImeCoordinator, InMemoryImeSwitcher, InMemoryKeyring,
    KeyController, LinuxCoreError, LinuxItemCreate, LinuxWorkspaceState, SaveDraftOutcome,
    SecretKeyring, TextBufferEdit, VimSearchDirection, lookup_command, rank_commands,
};
use typica_model::ItemKind;

fn make_workspace() -> (TempDir, LinuxWorkspaceState) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let ws = LinuxWorkspaceState::open(db_path, blobs_dir, 64 * 1024 * 1024, keyring)
        .expect("open workspace");
    (dir, ws)
}

#[test]
fn item_revisions_command_opens_inspector_refreshes_revisions_and_guards_locks() {
    let (_dir, mut ws) = make_workspace();

    ws.layout_mut().open_command_palette();
    assert!(ws.layout().is_command_palette_open);
    assert!(!ws.layout().is_inspector_open);
    assert!(
        ws.dispatch_command(CommandId::ItemRevisions)
            .expect("no item revisions")
    );
    assert!(ws.layout().is_inspector_open);
    assert!(!ws.layout().is_command_palette_open);
    assert!(ws.selected_revisions().is_empty());

    let note = ws
        .create_item(LinuxItemCreate {
            title: "Rev Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("V1".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create");
    ws.select_item(Some(&note.item.id)).expect("select");
    ws.layout_mut().draft.title_draft = "Rev Note V2".to_string();
    ws.layout_mut().draft.content_draft = "V2".to_string();
    assert!(matches!(
        ws.save_dirty_draft("owner").expect("save v2"),
        SaveDraftOutcome::Saved(_)
    ));

    ws.layout_mut().is_inspector_open = false;
    ws.layout_mut().open_command_palette();
    assert!(
        ws.dispatch_command(CommandId::ItemRevisions)
            .expect("item revisions")
    );
    assert!(ws.layout().is_inspector_open);
    assert!(!ws.layout().is_command_palette_open);
    let revs: Vec<u64> = ws.selected_revisions().iter().map(|r| r.revision).collect();
    assert_eq!(revs, vec![2, 1]);

    assert!(
        ws.dispatch_command(CommandId::ItemRevisions)
            .expect("keep open")
    );
    assert!(ws.layout().is_inspector_open);

    ws.setup_vault("vault-pass-revs").expect("setup vault");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");
    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Secret Rev".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Secret V1".to_string()),
            folder_id: Some(vault_folder.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create secret");
    ws.select_item(Some(&secret.item.id))
        .expect("select secret");
    ws.lock_vault().expect("lock vault");
    assert!(ws.layout().draft.locked);

    ws.layout_mut().is_inspector_open = false;
    assert!(
        ws.dispatch_command(CommandId::ItemRevisions)
            .expect("locked vault revisions")
    );
    assert!(ws.layout().is_inspector_open);
    assert!(ws.is_selected_revisions_vault_locked());
    assert!(ws.selected_revisions().is_empty());

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(matches!(
        ws.dispatch_command(CommandId::ItemRevisions),
        Err(LinuxCoreError::Auth(_))
    ));
}

#[test]
fn preview_and_split_toggle_commands_preserve_draft_and_cursor() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Markdown Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("# Heading\n\nSome **bold** text".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");
    ws.select_item(Some(&note.item.id)).expect("select");

    ws.layout_mut().draft.content_draft = "# Heading\n\nSome **edited** text".to_string();
    ws.layout_mut().editor_cursor_offset = 18;
    ws.layout_mut().editor_selection_len = 6;
    assert!(ws.layout().draft.is_dirty());
    assert_eq!(
        ws.layout().editor_presentation_mode,
        EditorPresentationMode::LivePreview
    );

    ws.layout_mut().open_command_palette();
    assert!(
        ws.dispatch_command(CommandId::EditorTogglePreview)
            .expect("toggle preview")
    );
    assert_eq!(
        ws.layout().editor_presentation_mode,
        EditorPresentationMode::Source
    );
    assert!(!ws.layout().is_command_palette_open);
    assert_eq!(
        ws.layout().draft.content_draft,
        "# Heading\n\nSome **edited** text"
    );
    assert_eq!(ws.layout().editor_cursor_offset, 18);
    assert_eq!(ws.layout().editor_selection_len, 6);
    assert!(ws.layout().draft.is_dirty());

    assert!(
        ws.dispatch_command(CommandId::EditorToggleSplit)
            .expect("toggle split")
    );
    assert_eq!(
        ws.layout().editor_presentation_mode,
        EditorPresentationMode::Split
    );
    assert_eq!(ws.layout().editor_cursor_offset, 18);
    assert_eq!(ws.layout().editor_selection_len, 6);

    assert!(
        ws.dispatch_command(CommandId::EditorToggleSplit)
            .expect("exit split")
    );
    assert_eq!(
        ws.layout().editor_presentation_mode,
        EditorPresentationMode::Source
    );
    assert_eq!(ws.layout().editor_cursor_offset, 18);
    assert_eq!(ws.layout().editor_selection_len, 6);

    assert!(
        ws.dispatch_command(CommandId::EmacsTogglePreview)
            .expect("emacs toggle preview")
    );
    assert_eq!(
        ws.layout().editor_presentation_mode,
        EditorPresentationMode::LivePreview
    );

    assert!(
        ws.dispatch_command(CommandId::EditorToggleSplit)
            .expect("enter split")
    );
    assert_eq!(
        ws.layout().editor_presentation_mode,
        EditorPresentationMode::Split
    );
    assert!(
        ws.dispatch_command(CommandId::EditorTogglePreview)
            .expect("preview from split")
    );
    assert_eq!(
        ws.layout().editor_presentation_mode,
        EditorPresentationMode::LivePreview
    );

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(matches!(
        ws.dispatch_command(CommandId::EditorTogglePreview),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::EmacsTogglePreview),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::EditorToggleSplit),
        Err(LinuxCoreError::Auth(_))
    ));
}

#[test]
fn editor_find_falls_back_to_workspace_search_for_unfindable_or_no_selection() {
    let (_dir, mut ws) = make_workspace();

    ws.layout_mut().open_command_palette();
    assert!(
        ws.dispatch_command(CommandId::EditorFind)
            .expect("find no selection")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);
    assert!(!ws.layout().is_command_palette_open);

    let image_item = ws
        .create_item(LinuxItemCreate {
            title: "Photo".to_string(),
            kind: ItemKind::Image,
            content_inline: Some("caption".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create image");
    ws.select_item(Some(&image_item.item.id))
        .expect("select image");
    ws.layout_mut().is_search_focused = false;

    assert!(
        ws.dispatch_command(CommandId::EditorFind)
            .expect("find image")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);
    assert!(
        !ws.dispatch_command(CommandId::EditorFindNext)
            .expect("find next image")
    );
    assert!(
        !ws.dispatch_command(CommandId::EditorFindPrev)
            .expect("find prev image")
    );
    assert!(
        !ws.dispatch_command(CommandId::EditorReplace)
            .expect("replace image")
    );
}

#[test]
fn editor_find_next_prev_and_replace_cjk_utf8_and_char_offsets_are_exact() {
    let (_dir, mut ws) = make_workspace();
    let content = "你好😀Typica世界typica结束";
    let note = ws
        .create_item(LinuxItemCreate {
            title: "CJK Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some(content.to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");
    ws.select_item(Some(&note.item.id)).expect("select");
    assert!(!ws.layout().draft.is_dirty());

    assert!(
        ws.dispatch_command(CommandId::EditorFind)
            .expect("open find")
    );
    assert!(ws.layout().find_replace.visible);
    assert!(!ws.layout().is_search_focused);
    assert!(!ws.layout().draft.is_dirty());

    ws.layout_mut().update_editor_find_query("Typica");
    assert_eq!(ws.layout().find_replace.matches.len(), 2);
    let first = ws
        .layout()
        .find_replace
        .active_match_range
        .expect("first match");
    assert_eq!(
        first,
        EditorMatchRange {
            utf8_start: "你好😀".len(),
            utf8_end: "你好😀Typica".len(),
            char_start: 3,
            char_end: 9,
        }
    );
    assert_eq!(
        &ws.layout().draft.content_draft[first.utf8_start..first.utf8_end],
        "Typica"
    );
    assert_eq!(
        ws.layout()
            .draft
            .content_draft
            .chars()
            .skip(first.char_start)
            .take(first.char_end - first.char_start)
            .collect::<String>(),
        "Typica"
    );
    assert_eq!(ws.layout().editor_cursor_offset, 3);
    assert_eq!(ws.layout().editor_selection_len, 6);
    assert!(!ws.layout().draft.is_dirty());

    assert!(
        ws.dispatch_command(CommandId::EditorFindNext)
            .expect("find next")
    );
    let second = ws
        .layout()
        .find_replace
        .active_match_range
        .expect("second match");
    assert_eq!(
        second,
        EditorMatchRange {
            utf8_start: "你好😀Typica世界".len(),
            utf8_end: "你好😀Typica世界typica".len(),
            char_start: 11,
            char_end: 17,
        }
    );
    assert_eq!(ws.layout().editor_cursor_offset, 11);
    assert_eq!(ws.layout().editor_selection_len, 6);

    assert!(
        ws.dispatch_command(CommandId::EditorFindNext)
            .expect("wrap next")
    );
    assert_eq!(ws.layout().find_replace.active_match_range, Some(first));

    assert!(
        ws.dispatch_command(CommandId::EditorFindPrev)
            .expect("wrap prev")
    );
    assert_eq!(ws.layout().find_replace.active_match_range, Some(second));

    ws.layout_mut().set_editor_find_case_sensitive(true);
    assert_eq!(ws.layout().find_replace.matches.len(), 1);
    assert_eq!(ws.layout().find_replace.active_match_range, Some(first));

    ws.layout_mut().update_editor_find_query("不存在");
    assert!(ws.layout().find_replace.matches.is_empty());
    assert!(ws.layout().find_replace.active_match_range.is_none());
    assert!(!ws.layout_mut().replace_current_editor_match());
    assert_eq!(ws.layout_mut().replace_all_editor_matches(), 0);
    assert!(!ws.layout().draft.is_dirty());

    ws.layout_mut().update_editor_find_query("世界");
    assert_eq!(ws.layout().find_replace.matches.len(), 1);
    assert_eq!(
        ws.layout().find_replace.active_match_range,
        Some(EditorMatchRange {
            utf8_start: "你好😀Typica".len(),
            utf8_end: "你好😀Typica世界".len(),
            char_start: 9,
            char_end: 11,
        })
    );

    ws.layout_mut().find_replace.replacement = "地球🌏".to_string();
    assert!(
        ws.dispatch_command(CommandId::EditorReplace)
            .expect("replace current")
    );
    assert!(ws.layout().find_replace.replace_visible);
    assert_eq!(
        ws.layout().draft.content_draft,
        "你好😀Typica地球🌏typica结束"
    );
    assert!(ws.layout().draft.is_dirty());

    ws.layout_mut().set_editor_find_case_sensitive(false);
    ws.layout_mut().update_editor_find_query("typica");
    ws.layout_mut().find_replace.replacement = "TypicaPro".to_string();
    assert_eq!(ws.layout().find_replace.matches.len(), 2);
    let replaced = ws.layout_mut().replace_all_editor_matches();
    assert_eq!(replaced, 2);
    assert_eq!(
        ws.layout().draft.content_draft,
        "你好😀TypicaPro地球🌏TypicaPro结束"
    );
    assert!(ws.layout().draft.is_dirty());
}

#[test]
fn editor_replace_opens_bar_when_closed_without_mutating_clean_draft_and_supports_code_items() {
    let (_dir, mut ws) = make_workspace();
    let plain = ws
        .create_item(LinuxItemCreate {
            title: "Plain".to_string(),
            kind: ItemKind::Plaintext,
            content_inline: Some("alpha beta alpha".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create plain");
    ws.select_item(Some(&plain.item.id)).expect("select plain");

    ws.layout_mut().find_replace.query = "alpha".to_string();
    ws.layout_mut().find_replace.replacement = "gamma".to_string();
    ws.layout_mut().close_editor_find();
    assert!(!ws.layout().find_replace.visible);
    assert!(!ws.layout().draft.is_dirty());

    assert!(
        ws.dispatch_command(CommandId::EditorReplace)
            .expect("open replace bar")
    );
    assert!(ws.layout().find_replace.visible);
    assert!(ws.layout().find_replace.replace_visible);
    assert_eq!(ws.layout().draft.content_draft, "alpha beta alpha");
    assert!(!ws.layout().draft.is_dirty());

    assert!(
        ws.dispatch_command(CommandId::EditorReplace)
            .expect("replace once")
    );
    assert_eq!(ws.layout().draft.content_draft, "gamma beta alpha");
    assert!(ws.layout().draft.is_dirty());
    assert!(matches!(
        ws.save_dirty_draft("owner").expect("save"),
        SaveDraftOutcome::Saved(_)
    ));

    let json_item = ws
        .create_item(LinuxItemCreate {
            title: "Config".to_string(),
            kind: ItemKind::Json,
            content_inline: Some("{\"key\":\"alpha\",\"next\":\"alpha\"}".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create json");
    ws.select_item(Some(&json_item.item.id))
        .expect("select json");
    assert!(
        ws.dispatch_command(CommandId::EditorFind)
            .expect("find json")
    );
    assert!(ws.layout().find_replace.visible);
    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.matches.len(), 2);

    ws.delete_item(&plain.item.id, false, "owner")
        .expect("soft delete");
    ws.select_item(Some(&plain.item.id))
        .expect("select trashed");
    assert!(
        !ws.dispatch_command(CommandId::EditorReplace)
            .expect("trashed item replace blocked")
    );
    assert!(!ws.layout().draft.is_dirty());
}

#[test]
fn locked_vault_and_app_lock_guard_find_and_replace() {
    let (_dir, mut ws) = make_workspace();
    ws.setup_vault("correct horse battery staple")
        .expect("setup vault");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");
    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Secret".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("secret needle secret".to_string()),
            folder_id: Some(vault_folder.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create secret");
    ws.select_item(Some(&secret.item.id))
        .expect("select secret");

    assert!(
        ws.dispatch_command(CommandId::EditorFind)
            .expect("find unlocked")
    );
    ws.layout_mut().update_editor_find_query("needle");
    assert!(ws.layout().find_replace.visible);
    assert_eq!(ws.layout().find_replace.matches.len(), 1);

    assert!(
        ws.dispatch_command(CommandId::AppLockVault)
            .expect("lock vault")
    );
    assert!(ws.layout().draft.locked);
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().find_replace.matches.is_empty());
    assert!(ws.layout().find_replace.active_match_range.is_none());

    ws.layout_mut().find_replace.replacement = "pin".to_string();
    assert!(!ws.layout_mut().replace_current_editor_match());
    assert_eq!(ws.layout_mut().replace_all_editor_matches(), 0);
    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(ws.layout().draft.content_draft, "");

    assert!(
        ws.dispatch_command(CommandId::EditorFind)
            .expect("find locked draft")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(
        !ws.dispatch_command(CommandId::EditorFindNext)
            .expect("find next locked draft")
    );
    assert!(
        !ws.dispatch_command(CommandId::EditorFindPrev)
            .expect("find prev locked draft")
    );
    assert!(
        !ws.dispatch_command(CommandId::EditorReplace)
            .expect("replace locked draft")
    );
    assert!(!ws.layout().draft.is_dirty());

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().find_replace.query.is_empty());
    assert!(ws.layout().find_replace.replacement.is_empty());
    assert!(matches!(
        ws.dispatch_command(CommandId::EditorFind),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::EditorFindNext),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::EditorFindPrev),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::EditorReplace),
        Err(LinuxCoreError::Auth(_))
    ));
}

#[test]
fn replace_records_undoable_char_edits_and_closed_find_navigates_matches() {
    let (_dir, mut ws) = make_workspace();
    let json_item = ws
        .create_item(LinuxItemCreate {
            title: "JsonItem".to_string(),
            kind: ItemKind::Json,
            content_inline: Some("{\"a\":\"你好foo\",\"b\":\"foo\",\"c\":\"foo\"}".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create json");
    ws.select_item(Some(&json_item.item.id))
        .expect("select json");

    ws.layout_mut().open_editor_find(true);
    ws.layout_mut().update_editor_find_query("foo");
    ws.layout_mut().find_replace.replacement = "bar".to_string();
    assert_eq!(ws.layout().find_replace.matches.len(), 3);

    ws.layout_mut().close_editor_find();
    assert!(!ws.layout().find_replace.visible);
    assert!(
        ws.dispatch_command(CommandId::EditorFindNext)
            .expect("find next while closed")
    );
    let second = ws
        .layout()
        .find_replace
        .active_match_range
        .expect("second match active");
    assert_eq!(ws.layout().editor_cursor_offset, second.char_start);
    assert_eq!(
        ws.layout().editor_selection_len,
        second.char_end - second.char_start
    );

    ws.layout_mut().open_editor_find(true);
    ws.layout_mut().editor_cursor_offset = second.char_start;
    ws.layout_mut().editor_selection_len = second.char_end - second.char_start;
    assert!(
        ws.dispatch_command(CommandId::EditorReplace)
            .expect("replace synced selection")
    );
    assert_eq!(
        ws.layout_mut().take_last_replace_edits(),
        vec![TextBufferEdit {
            char_start: second.char_start,
            char_end: second.char_end,
            replacement: "bar".to_string(),
        }]
    );
    assert!(ws.layout_mut().take_last_replace_edits().is_empty());
    assert_eq!(
        ws.layout().draft.content_draft,
        "{\"a\":\"你好foo\",\"b\":\"bar\",\"c\":\"foo\"}"
    );

    let remaining = ws.layout().find_replace.matches.clone();
    assert_eq!(remaining.len(), 2);
    assert_eq!(ws.layout_mut().replace_all_editor_matches(), 2);
    assert_eq!(
        ws.layout_mut().take_last_replace_edits(),
        vec![
            TextBufferEdit {
                char_start: remaining[0].char_start,
                char_end: remaining[0].char_end,
                replacement: "bar".to_string(),
            },
            TextBufferEdit {
                char_start: remaining[1].char_start,
                char_end: remaining[1].char_end,
                replacement: "bar".to_string(),
            },
        ]
    );
    assert_eq!(
        ws.layout().draft.content_draft,
        "{\"a\":\"你好bar\",\"b\":\"bar\",\"c\":\"bar\"}"
    );
}

#[test]
fn emacs_isearch_forward_and_backward_state_transitions_and_discovery() {
    for (id, expected) in [
        ("emacs.isearch_forward", CommandId::EmacsIsearchForward),
        ("emacs.isearch_backward", CommandId::EmacsIsearchBackward),
    ] {
        assert_eq!(lookup_command(id).map(|d| d.id), Some(expected));
        assert_eq!(id.parse::<CommandId>().ok(), Some(expected));
        assert!(
            rank_commands(id)
                .iter()
                .any(|m| m.descriptor.id == expected)
        );
    }
    assert!(
        rank_commands("isearch forward")
            .iter()
            .any(|m| m.descriptor.id == CommandId::EmacsIsearchForward)
    );
    assert!(
        rank_commands("isearch backward")
            .iter()
            .any(|m| m.descriptor.id == CommandId::EmacsIsearchBackward)
    );

    let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
    let mut kc = KeyController::new(KeymapMode::Emacs, ImeCoordinator::new(switcher));
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let forward_ev = kc.handle_key(KeyEvent::new(KeyCode::Char('s'), ctrl));
    assert_eq!(forward_ev.commands.len(), 1);
    assert_eq!(
        forward_ev.commands[0].command,
        CommandId::EmacsIsearchForward
    );
    let backward_ev = kc.handle_key(KeyEvent::new(KeyCode::Char('r'), ctrl));
    assert_eq!(backward_ev.commands.len(), 1);
    assert_eq!(
        backward_ev.commands[0].command,
        CommandId::EmacsIsearchBackward
    );
    let prefix_ev = kc.handle_key(KeyEvent::new(KeyCode::Char('x'), ctrl));
    assert!(prefix_ev.consumed);
    let save_ev = kc.handle_key(KeyEvent::new(KeyCode::Char('s'), ctrl));
    assert_eq!(save_ev.commands.len(), 1);
    assert_eq!(save_ev.commands[0].command, CommandId::EmacsSaveBuffer);

    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Isearch Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("alpha beta alpha gamma alpha".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");
    ws.select_item(Some(&note.item.id)).expect("select note");
    assert!(!ws.layout().find_replace.visible);
    assert!(!ws.layout().draft.is_dirty());

    ws.layout_mut().open_command_palette();
    let initial_token = ws.layout().find_replace.reveal_token;
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("open find forward")
    );
    assert!(ws.layout().find_replace.visible);
    assert!(!ws.layout().find_replace.replace_visible);
    assert!(!ws.layout().is_search_focused);
    assert!(!ws.layout().is_command_palette_open);
    assert!(ws.layout().find_replace.reveal_token > initial_token);

    let empty_token = ws.layout().find_replace.reveal_token;
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward)
            .expect("keep find open when query empty")
    );
    assert!(ws.layout().find_replace.visible);
    assert!(ws.layout().find_replace.query.is_empty());
    assert!(ws.layout().find_replace.reveal_token > empty_token);

    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.matches.len(), 3);
    assert_eq!(ws.layout().find_replace.active_match_index, Some(0));

    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("advance to match 1")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));
    assert_eq!(ws.layout().editor_cursor_offset, 11);
    assert_eq!(ws.layout().editor_selection_len, 5);

    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("advance to match 2")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(2));
    assert_eq!(ws.layout().editor_cursor_offset, 23);

    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("wrap forward to match 0")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(0));
    assert_eq!(ws.layout().editor_cursor_offset, 0);

    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward)
            .expect("wrap backward to match 2")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(2));
    assert_eq!(ws.layout().editor_cursor_offset, 23);

    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward)
            .expect("move backward to match 1")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));
    assert_eq!(ws.layout().editor_cursor_offset, 11);

    ws.layout_mut().close_editor_find();
    assert!(!ws.layout().find_replace.visible);
    assert_eq!(ws.layout().find_replace.query, "alpha");
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("reopen find bar when hidden even with query")
    );
    assert!(ws.layout().find_replace.visible);
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));

    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("advance after reopened")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(2));

    ws.layout_mut().update_editor_find_query("missing");
    assert!(ws.layout().find_replace.matches.is_empty());
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("no-op forward on zero matches")
    );
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward)
            .expect("no-op backward on zero matches")
    );
    assert!(ws.layout().find_replace.active_match_index.is_none());
    assert!(!ws.layout().draft.is_dirty());
}

#[test]
fn emacs_isearch_non_findable_fallback_and_lock_guards() {
    let (_dir, mut ws) = make_workspace();

    ws.layout_mut().open_command_palette();
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("isearch forward with no selection")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);
    assert!(!ws.layout().is_command_palette_open);

    ws.layout_mut().is_search_focused = false;
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward)
            .expect("isearch backward with no selection")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);

    let image_item = ws
        .create_item(LinuxItemCreate {
            title: "Diagram".to_string(),
            kind: ItemKind::Image,
            content_inline: Some("diagram caption".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create image");
    ws.select_item(Some(&image_item.item.id))
        .expect("select image");

    ws.layout_mut().is_search_focused = false;
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("isearch forward on image")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);

    ws.layout_mut().is_search_focused = false;
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward)
            .expect("isearch backward on image")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);

    ws.setup_vault("correct horse battery staple")
        .expect("setup vault");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");
    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Vault Isearch".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("secret needle secret".to_string()),
            folder_id: Some(vault_folder.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create secret");
    ws.select_item(Some(&secret.item.id))
        .expect("select secret");
    ws.layout_mut().is_search_focused = false;
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("open isearch on unlocked vault item")
    );
    ws.layout_mut().update_editor_find_query("needle");
    assert!(ws.layout().find_replace.visible);
    assert_eq!(ws.layout().find_replace.matches.len(), 1);

    ws.lock_vault().expect("lock vault");
    assert!(ws.layout().draft.locked);
    assert!(!ws.layout().find_replace.visible);
    ws.layout_mut().is_search_focused = false;

    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("isearch forward guarded while vault locked")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);
    assert!(ws.layout().find_replace.matches.is_empty());

    ws.layout_mut().is_search_focused = false;
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward)
            .expect("isearch backward guarded while vault locked")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);
    assert!(!ws.layout().draft.is_dirty());

    ws.unlock_vault("correct horse battery staple")
        .expect("unlock vault");
    ws.layout_mut().is_search_focused = false;
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchForward)
            .expect("isearch forward after vault unlock")
    );
    assert!(ws.layout().find_replace.visible);
    assert!(!ws.layout().is_search_focused);
    assert_eq!(ws.layout().find_replace.matches.len(), 1);

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().find_replace.query.is_empty());
    assert!(matches!(
        ws.dispatch_command(CommandId::EmacsIsearchForward),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward),
        Err(LinuxCoreError::Auth(_))
    ));
}

#[test]
fn vim_search_direction_tracking_next_prev_inversion_count_and_discovery() {
    for (id, expected) in [
        ("vim.search_forward", CommandId::VimSearchForward),
        ("vim.search_backward", CommandId::VimSearchBackward),
        ("vim.search_next", CommandId::VimSearchNext),
        ("vim.search_prev", CommandId::VimSearchPrev),
    ] {
        assert_eq!(lookup_command(id).map(|d| d.id), Some(expected));
        assert_eq!(id.parse::<CommandId>().ok(), Some(expected));
        assert!(
            rank_commands(id)
                .iter()
                .any(|m| m.descriptor.id == expected)
        );
    }

    let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
    let mut kc = KeyController::new(KeymapMode::Vim, ImeCoordinator::new(switcher));
    let slash_ev = kc.handle_key(KeyEvent::char('/'));
    assert_eq!(slash_ev.commands.len(), 1);
    assert_eq!(slash_ev.commands[0].command, CommandId::VimSearchForward);

    let question_ev = kc.handle_key(KeyEvent::char('?'));
    assert_eq!(question_ev.commands.len(), 1);
    assert_eq!(
        question_ev.commands[0].command,
        CommandId::VimSearchBackward
    );

    assert!(kc.handle_key(KeyEvent::char('3')).consumed);
    let next_3 = kc.handle_key(KeyEvent::char('n'));
    assert_eq!(next_3.commands.len(), 1);
    assert_eq!(next_3.commands[0].command, CommandId::VimSearchNext);
    assert_eq!(next_3.commands[0].count, 3);

    assert!(kc.handle_key(KeyEvent::char('2')).consumed);
    let prev_2 = kc.handle_key(KeyEvent::char('N'));
    assert_eq!(prev_2.commands.len(), 1);
    assert_eq!(prev_2.commands[0].command, CommandId::VimSearchPrev);
    assert_eq!(prev_2.commands[0].count, 2);

    let (_dir, mut ws) = make_workspace();
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );

    let note = ws
        .create_item(LinuxItemCreate {
            title: "Vim Search Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("alpha beta alpha gamma alpha delta alpha".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");
    ws.select_item(Some(&note.item.id)).expect("select note");
    assert!(!ws.layout().find_replace.visible);

    assert!(
        ws.dispatch_command(CommandId::VimSearchNext)
            .expect("n with empty query opens find bar")
    );
    assert!(ws.layout().find_replace.visible);
    assert!(ws.layout().find_replace.query.is_empty());

    ws.layout_mut().close_editor_find();
    assert!(!ws.layout().find_replace.visible);
    assert!(
        ws.dispatch_command(CommandId::VimSearchPrev)
            .expect("N with empty query opens find bar")
    );
    assert!(ws.layout().find_replace.visible);

    ws.layout_mut().close_editor_find();
    ws.layout_mut().open_command_palette();
    let token_before = ws.layout().find_replace.reveal_token;
    assert!(
        ws.dispatch_command(CommandId::VimSearchForward)
            .expect("vim search forward")
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );
    assert!(ws.layout().find_replace.visible);
    assert!(!ws.layout().find_replace.replace_visible);
    assert!(!ws.layout().is_search_focused);
    assert!(!ws.layout().is_command_palette_open);
    assert!(ws.layout().find_replace.reveal_token > token_before);

    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.matches.len(), 4);
    assert_eq!(ws.layout().find_replace.active_match_index, Some(0));

    assert!(
        ws.dispatch_command(CommandId::VimSearchNext)
            .expect("n forward 1")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));

    assert!(
        ws.dispatch_command_invocation(&CommandInvocation::with_count(CommandId::VimSearchNext, 2))
            .expect("2n forward")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(3));

    assert!(
        ws.dispatch_command(CommandId::VimSearchPrev)
            .expect("N forward 1")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(2));

    assert!(
        ws.dispatch_command_invocation(&CommandInvocation::with_count(CommandId::VimSearchPrev, 2))
            .expect("2N forward")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(0));

    assert!(
        ws.dispatch_command(CommandId::VimSearchBackward)
            .expect("vim search backward")
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Backward
    );
    assert!(ws.layout().find_replace.visible);
    assert_eq!(ws.layout().find_replace.active_match_index, Some(0));

    assert!(
        ws.dispatch_command(CommandId::VimSearchNext)
            .expect("n after ? moves backward")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(3));

    assert!(
        ws.dispatch_command_invocation(&CommandInvocation::with_count(CommandId::VimSearchNext, 2))
            .expect("2n after ? moves backward 2")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));

    assert!(
        ws.dispatch_command(CommandId::VimSearchPrev)
            .expect("N after ? moves forward")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(2));

    assert!(
        ws.dispatch_command_invocation(&CommandInvocation::with_count(CommandId::VimSearchPrev, 2))
            .expect("2N after ? moves forward 2")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(0));

    ws.layout_mut().close_editor_find();
    assert!(!ws.layout().find_replace.visible);
    assert!(
        ws.dispatch_command(CommandId::VimSearchNext)
            .expect("n while closed navigates backward")
    );
    assert!(!ws.layout().find_replace.visible);
    assert_eq!(ws.layout().find_replace.active_match_index, Some(3));

    ws.layout_mut().update_editor_find_query("missing");
    assert!(ws.layout().find_replace.matches.is_empty());
    assert!(
        ws.dispatch_command_invocation(&CommandInvocation::with_count(CommandId::VimSearchNext, 5))
            .expect("n on zero matches")
    );
    assert!(
        ws.dispatch_command_invocation(&CommandInvocation::with_count(CommandId::VimSearchPrev, 5))
            .expect("N on zero matches")
    );
    assert!(ws.layout().find_replace.active_match_index.is_none());
    assert!(!ws.layout().draft.is_dirty());
}

#[test]
fn vim_search_backward_initial_query_selects_preceding_and_wraps_and_resets_for_editor_find() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Initial Direction Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("lead alpha middle alpha tail".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");
    ws.select_item(Some(&note.item.id)).expect("select note");

    ws.layout_mut().editor_cursor_offset = 14;
    ws.layout_mut().editor_selection_len = 0;
    assert!(
        ws.dispatch_command(CommandId::VimSearchBackward)
            .expect("open ? search")
    );
    assert_eq!(
        ws.layout().find_replace.initial_direction,
        VimSearchDirection::Backward
    );
    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.matches.len(), 2);
    assert_eq!(ws.layout().find_replace.active_match_index, Some(0));
    assert_eq!(ws.layout().editor_cursor_offset, 5);
    assert_eq!(ws.layout().editor_selection_len, 5);

    ws.layout_mut().update_editor_find_query("");
    ws.layout_mut().editor_cursor_offset = 2;
    ws.layout_mut().editor_selection_len = 0;
    assert!(
        ws.dispatch_command(CommandId::VimSearchBackward)
            .expect("reopen ? before first match")
    );
    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));
    assert_eq!(ws.layout().editor_cursor_offset, 18);
    assert_eq!(ws.layout().editor_selection_len, 5);

    ws.layout_mut().close_editor_find();
    assert_eq!(
        ws.layout().find_replace.initial_direction,
        VimSearchDirection::Forward
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Backward
    );

    ws.layout_mut().update_editor_find_query("");
    ws.layout_mut().editor_cursor_offset = 14;
    ws.layout_mut().editor_selection_len = 0;
    assert!(
        ws.dispatch_command(CommandId::EditorFind)
            .expect("open EditorFind")
    );
    assert_eq!(
        ws.layout().find_replace.initial_direction,
        VimSearchDirection::Forward
    );
    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));
    assert_eq!(ws.layout().editor_cursor_offset, 18);

    ws.layout_mut().update_editor_find_query("");
    ws.layout_mut().editor_cursor_offset = 14;
    ws.layout_mut().editor_selection_len = 0;
    assert!(
        ws.dispatch_command(CommandId::VimSearchBackward)
            .expect("set backward prompt")
    );
    assert_eq!(
        ws.layout().find_replace.initial_direction,
        VimSearchDirection::Backward
    );
    assert!(
        ws.dispatch_command(CommandId::EmacsIsearchBackward)
            .expect("isearch backward resets prompt initial direction")
    );
    assert_eq!(
        ws.layout().find_replace.initial_direction,
        VimSearchDirection::Forward
    );
    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));

    ws.layout_mut().update_editor_find_query("");
    ws.layout_mut().editor_cursor_offset = 14;
    ws.layout_mut().editor_selection_len = 0;
    assert!(
        ws.dispatch_command(CommandId::VimSearchBackward)
            .expect("set backward prompt again")
    );
    assert!(
        ws.dispatch_command(CommandId::VimSearchForward)
            .expect("vim search forward resets prompt initial direction")
    );
    assert_eq!(
        ws.layout().find_replace.initial_direction,
        VimSearchDirection::Forward
    );
    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));
}

#[test]
fn vim_search_prev_empty_query_backward_prompt_preserves_forward_direction_and_steps_backward() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Vim N Empty Query Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("lead alpha middle alpha tail alpha end".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");
    ws.select_item(Some(&note.item.id)).expect("select note");

    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );
    assert!(ws.layout().find_replace.query.is_empty());
    ws.layout_mut().editor_cursor_offset = 14;
    ws.layout_mut().editor_selection_len = 0;

    assert!(
        ws.dispatch_command(CommandId::VimSearchPrev)
            .expect("N opens backward prompt")
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );
    assert_eq!(
        ws.layout().find_replace.initial_direction,
        VimSearchDirection::Backward
    );
    assert!(ws.layout().find_replace.visible);

    ws.layout_mut().update_editor_find_query("alpha");
    assert_eq!(ws.layout().find_replace.matches.len(), 3);
    assert_eq!(ws.layout().find_replace.active_match_index, Some(0));
    assert_eq!(ws.layout().editor_cursor_offset, 5);
    assert_eq!(ws.layout().editor_selection_len, 5);

    assert!(
        ws.dispatch_command(CommandId::EditorFindPrev)
            .expect("submit backward prompt via editor.find_prev")
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(2));
    assert_eq!(ws.layout().editor_cursor_offset, 29);

    assert!(
        ws.dispatch_command(CommandId::EditorFindPrev)
            .expect("second submit backward")
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));
    assert_eq!(ws.layout().editor_cursor_offset, 18);

    assert!(
        ws.dispatch_command(CommandId::VimSearchNext)
            .expect("n still steps forward")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(2));

    assert!(
        ws.dispatch_command(CommandId::VimSearchPrev)
            .expect("N still steps backward")
    );
    assert_eq!(ws.layout().find_replace.active_match_index, Some(1));
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );
}

#[test]
fn vim_search_non_findable_fallback_and_lock_guards() {
    let (_dir, mut ws) = make_workspace();

    ws.layout_mut().open_command_palette();
    assert!(
        ws.dispatch_command(CommandId::VimSearchBackward)
            .expect("? with no selection")
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Backward
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);
    assert!(!ws.layout().is_command_palette_open);
    assert!(
        !ws.dispatch_command(CommandId::VimSearchNext)
            .expect("n with no selection")
    );
    assert!(
        !ws.dispatch_command(CommandId::VimSearchPrev)
            .expect("N with no selection")
    );

    let image_item = ws
        .create_item(LinuxItemCreate {
            title: "Diagram".to_string(),
            kind: ItemKind::Image,
            content_inline: Some("diagram caption".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create image");
    ws.select_item(Some(&image_item.item.id))
        .expect("select image");

    ws.layout_mut().is_search_focused = false;
    assert!(
        ws.dispatch_command(CommandId::VimSearchForward)
            .expect("/ on image")
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);
    assert!(
        !ws.dispatch_command(CommandId::VimSearchNext)
            .expect("n on image")
    );
    assert!(
        !ws.dispatch_command(CommandId::VimSearchPrev)
            .expect("N on image")
    );

    ws.setup_vault("correct horse battery staple")
        .expect("setup vault");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");
    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Vault Vim Search".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("secret needle secret".to_string()),
            folder_id: Some(vault_folder.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create secret");
    ws.select_item(Some(&secret.item.id))
        .expect("select secret");
    assert!(
        ws.dispatch_command(CommandId::VimSearchBackward)
            .expect("? on unlocked vault item")
    );
    ws.layout_mut().update_editor_find_query("needle");
    assert!(ws.layout().find_replace.visible);
    assert_eq!(ws.layout().find_replace.matches.len(), 1);

    ws.lock_vault().expect("lock vault");
    assert!(ws.layout().draft.locked);
    assert!(!ws.layout().find_replace.visible);
    ws.layout_mut().is_search_focused = false;

    assert!(
        ws.dispatch_command(CommandId::VimSearchForward)
            .expect("/ guarded while vault locked")
    );
    assert!(!ws.layout().find_replace.visible);
    assert!(ws.layout().is_search_focused);
    assert!(ws.layout().find_replace.matches.is_empty());
    assert!(
        !ws.dispatch_command(CommandId::VimSearchNext)
            .expect("n guarded while vault locked")
    );
    assert!(
        !ws.dispatch_command(CommandId::VimSearchPrev)
            .expect("N guarded while vault locked")
    );

    ws.unlock_vault("correct horse battery staple")
        .expect("unlock vault");
    ws.layout_mut().is_search_focused = false;
    assert!(
        ws.dispatch_command(CommandId::VimSearchBackward)
            .expect("? after vault unlock")
    );
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Backward
    );
    assert!(ws.layout().find_replace.visible);
    assert!(!ws.layout().is_search_focused);
    assert_eq!(ws.layout().find_replace.matches.len(), 1);

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert_eq!(
        ws.layout().find_replace.vim_search_direction,
        VimSearchDirection::Forward
    );
    assert!(matches!(
        ws.dispatch_command(CommandId::VimSearchForward),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::VimSearchBackward),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::VimSearchNext),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::VimSearchPrev),
        Err(LinuxCoreError::Auth(_))
    ));
}

#[test]
fn emacs_find_file_and_execute_extended_command_dispatch_discovery_and_locks() {
    for (id, expected) in [
        ("emacs.find_file", CommandId::EmacsFindFile),
        (
            "emacs.execute_extended_command",
            CommandId::EmacsExecuteExtendedCommand,
        ),
    ] {
        assert_eq!(lookup_command(id).map(|d| d.id), Some(expected));
        assert_eq!(id.parse::<CommandId>().ok(), Some(expected));
        assert!(
            rank_commands(id)
                .iter()
                .any(|m| m.descriptor.id == expected)
        );
    }

    let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
    let mut kc = KeyController::new(KeymapMode::Emacs, ImeCoordinator::new(switcher));
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    let cx = kc.handle_key(KeyEvent::new(KeyCode::Char('x'), ctrl));
    assert!(cx.consumed);
    let cf = kc.handle_key(KeyEvent::new(KeyCode::Char('f'), ctrl));
    assert_eq!(cf.commands.len(), 1);
    assert_eq!(cf.commands[0].command, CommandId::EmacsFindFile);

    let mx = kc.handle_key(KeyEvent::new(KeyCode::Char('x'), alt));
    assert_eq!(mx.commands.len(), 1);
    assert_eq!(
        mx.commands[0].command,
        CommandId::EmacsExecuteExtendedCommand
    );

    let (_dir, mut ws) = make_workspace();
    assert!(!ws.layout().is_command_palette_open);
    assert!(
        ws.dispatch_command(CommandId::EmacsFindFile)
            .expect("emacs.find_file opens palette")
    );
    assert!(ws.layout().is_command_palette_open);

    ws.layout_mut().close_command_palette();
    assert!(!ws.layout().is_command_palette_open);
    assert!(
        ws.dispatch_command(CommandId::EmacsExecuteExtendedCommand)
            .expect("emacs.execute_extended_command opens palette")
    );
    assert!(ws.layout().is_command_palette_open);

    ws.setup_vault("correct horse battery staple")
        .expect("setup vault");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");
    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Vault Secret".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("secret body".to_string()),
            folder_id: Some(vault_folder.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create secret");
    ws.select_item(Some(&secret.item.id))
        .expect("select secret");
    ws.lock_vault().expect("lock vault");
    assert!(ws.layout().draft.locked);

    ws.layout_mut().close_command_palette();
    assert!(
        ws.dispatch_command(CommandId::EmacsFindFile)
            .expect("emacs.find_file allowed while vault locked")
    );
    assert!(ws.layout().is_command_palette_open);
    assert!(ws.layout().draft.locked);

    ws.layout_mut().close_command_palette();
    assert!(
        ws.dispatch_command(CommandId::EmacsExecuteExtendedCommand)
            .expect("emacs.execute_extended_command allowed while vault locked")
    );
    assert!(ws.layout().is_command_palette_open);
    assert!(ws.layout().draft.locked);

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(matches!(
        ws.dispatch_command(CommandId::EmacsFindFile),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.dispatch_command(CommandId::EmacsExecuteExtendedCommand),
        Err(LinuxCoreError::Auth(_))
    ));
}
