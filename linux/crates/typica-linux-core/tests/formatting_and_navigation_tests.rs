use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;
use typica_keymap::{CommandId, CommandInvocation};
use typica_linux_core::{
    FocusPane, InMemoryKeyring, LinuxCoreError, LinuxItemCreate, LinuxWorkspaceState,
    SecretKeyring, TextBufferEdit, indent_text_lines, insert_markdown_link, outdent_text_lines,
    toggle_markdown_bold, toggle_markdown_code, toggle_markdown_italic,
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
fn markdown_formatting_toggle_bold_italic_code_and_insert_link_preserve_cjk_and_undo_edits() {
    let t1 = toggle_markdown_bold("你好世界😀", 2, 2);
    assert!(t1.changed);
    assert_eq!(t1.content, "你好**世界**😀");
    assert_eq!(t1.cursor_offset, 4);
    assert_eq!(t1.selection_len, 2);
    assert_eq!(
        t1.edits,
        vec![TextBufferEdit {
            char_start: 2,
            char_end: 4,
            replacement: "**世界**".to_string(),
        }]
    );

    let t2 = toggle_markdown_bold(&t1.content, t1.cursor_offset, t1.selection_len);
    assert!(t2.changed);
    assert_eq!(t2.content, "你好世界😀");
    assert_eq!(t2.cursor_offset, 2);
    assert_eq!(t2.selection_len, 2);

    let t3 = toggle_markdown_italic(&t1.content, t1.cursor_offset, t1.selection_len);
    assert_eq!(t3.content, "你好***世界***😀");
    assert_eq!(t3.cursor_offset, 5);
    assert_eq!(t3.selection_len, 2);

    let t4 = toggle_markdown_italic(&t3.content, t3.cursor_offset, t3.selection_len);
    assert_eq!(t4.content, "你好**世界**😀");
    assert_eq!(t4.cursor_offset, 4);
    assert_eq!(t4.selection_len, 2);

    let t_empty = toggle_markdown_code("abc", 1, 0);
    assert_eq!(t_empty.content, "a``bc");
    assert_eq!(t_empty.cursor_offset, 2);
    assert_eq!(t_empty.selection_len, 0);
    let t_empty_unwrap = toggle_markdown_code(
        &t_empty.content,
        t_empty.cursor_offset,
        t_empty.selection_len,
    );
    assert_eq!(t_empty_unwrap.content, "abc");
    assert_eq!(t_empty_unwrap.cursor_offset, 1);

    let link_empty = insert_markdown_link("hello ", 6, 0, None, None);
    assert_eq!(link_empty.content, "hello [](url)");
    assert_eq!(link_empty.cursor_offset, 7);
    assert_eq!(link_empty.selection_len, 0);

    let link_sel = insert_markdown_link("open Typica now", 5, 6, None, None);
    assert_eq!(link_sel.content, "open [Typica](url) now");
    assert_eq!(link_sel.cursor_offset, 14);
    assert_eq!(link_sel.selection_len, 3);

    let (_dir, mut ws) = make_workspace();
    let md = ws
        .create_item(LinuxItemCreate {
            title: "MD".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Hello World".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create md");
    ws.select_item(Some(&md.item.id)).expect("select md");
    ws.layout_mut().editor_cursor_offset = 6;
    ws.layout_mut().editor_selection_len = 5;

    assert!(
        ws.dispatch_command(CommandId::EditorToggleBold)
            .expect("bold")
    );
    assert_eq!(ws.layout().draft.content_draft, "Hello **World**");
    assert_eq!(ws.layout().editor_cursor_offset, 8);
    assert_eq!(ws.layout().editor_selection_len, 5);
    assert!(!ws.layout_mut().take_last_transform_edits().is_empty());

    let mut link_inv = CommandInvocation::simple(CommandId::EditorInsertLink);
    link_inv.args = Some(json!({"text": "Typica", "url": "https://typica.dev"}));
    assert!(
        ws.dispatch_command_invocation(&link_inv)
            .expect("insert link args")
    );
    assert_eq!(
        ws.layout().draft.content_draft,
        "Hello **[Typica](https://typica.dev)**"
    );

    let plain = ws
        .create_item(LinuxItemCreate {
            title: "Plain".to_string(),
            kind: ItemKind::Plaintext,
            content_inline: Some("plain text".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create plain");
    ws.select_item(Some(&plain.item.id)).expect("select plain");
    ws.layout_mut().editor_cursor_offset = 0;
    ws.layout_mut().editor_selection_len = 5;
    assert!(
        !ws.dispatch_command(CommandId::EditorToggleBold)
            .expect("plaintext ignores md bold")
    );
    assert_eq!(ws.layout().draft.content_draft, "plain text");

    ws.delete_item(&md.item.id, false, "owner")
        .expect("trash md");
    ws.select_item(Some(&md.item.id)).expect("select trashed");
    assert!(
        !ws.dispatch_command(CommandId::EditorToggleItalic)
            .expect("trashed blocked")
    );

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(matches!(
        ws.dispatch_command(CommandId::EditorToggleBold),
        Err(LinuxCoreError::Auth(_))
    ));
}

#[test]
fn line_indent_and_outdent_transforms_single_and_multiline_cjk_and_code_items() {
    let i1 = indent_text_lines("你好\n\n世界", 0, 6, 2, 1);
    assert!(i1.changed);
    assert_eq!(i1.content, "  你好\n\n  世界");
    assert_eq!(i1.cursor_offset, 0);
    assert_eq!(i1.selection_len, 10);

    let o1 = outdent_text_lines(&i1.content, i1.cursor_offset, i1.selection_len, 2, 1);
    assert!(o1.changed);
    assert_eq!(o1.content, "你好\n\n世界");
    assert_eq!(o1.cursor_offset, 0);
    assert_eq!(o1.selection_len, 6);

    let tab_out = outdent_text_lines("\talpha\n beta", 0, 11, 2, 1);
    assert_eq!(tab_out.content, "alpha\nbeta");

    let boundary = indent_text_lines("one\ntwo", 0, 4, 2, 1);
    assert_eq!(boundary.content, "  one\ntwo");

    let (_dir, mut ws) = make_workspace();
    let json_item = ws
        .create_item(LinuxItemCreate {
            title: "JSON".to_string(),
            kind: ItemKind::Json,
            content_inline: Some("{\"a\":1}\n{\"b\":2}".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create json");
    ws.select_item(Some(&json_item.item.id))
        .expect("select json");
    ws.layout_mut().editor_cursor_offset = 0;
    ws.layout_mut().editor_selection_len = 15;

    let mut indent_inv = CommandInvocation::with_count(CommandId::EditorIndent, 1);
    indent_inv.args = Some(json!({"spaces": 4}));
    assert!(
        ws.dispatch_command_invocation(&indent_inv)
            .expect("indent json")
    );
    assert_eq!(
        ws.layout().draft.content_draft,
        "    {\"a\":1}\n    {\"b\":2}"
    );

    let mut outdent_inv = CommandInvocation::with_count(CommandId::EditorOutdent, 1);
    outdent_inv.args = Some(json!({"spaces": 4}));
    assert!(
        ws.dispatch_command_invocation(&outdent_inv)
            .expect("outdent json")
    );
    assert_eq!(ws.layout().draft.content_draft, "{\"a\":1}\n{\"b\":2}");

    let img = ws
        .create_item(LinuxItemCreate {
            title: "Img".to_string(),
            kind: ItemKind::Image,
            content_inline: None,
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create img");
    ws.select_item(Some(&img.item.id)).expect("select img");
    assert!(
        !ws.dispatch_command(CommandId::EditorIndent)
            .expect("image cannot indent")
    );
}

#[test]
fn pane_focus_commands_update_focus_target_and_reveal_hidden_panes() {
    let (_dir, mut ws) = make_workspace();

    assert_eq!(ws.layout().focused_pane, FocusPane::Editor);
    ws.dispatch_command(CommandId::NavToggleSidebar)
        .expect("hide sidebar");
    assert!(!ws.layout().is_sidebar_visible);

    ws.layout_mut().open_command_palette();
    assert!(
        ws.dispatch_command(CommandId::NavFocusSidebar)
            .expect("focus sidebar")
    );
    assert_eq!(ws.layout().focused_pane, FocusPane::Sidebar);
    assert!(ws.layout().is_sidebar_visible);
    assert!(!ws.layout().is_command_palette_open);

    assert!(
        ws.dispatch_command(CommandId::NavFocusList)
            .expect("focus list")
    );
    assert_eq!(ws.layout().focused_pane, FocusPane::List);

    assert!(!ws.layout().is_inspector_open);
    assert!(
        ws.dispatch_command(CommandId::NavFocusInspector)
            .expect("focus inspector")
    );
    assert_eq!(ws.layout().focused_pane, FocusPane::Inspector);
    assert!(ws.layout().is_inspector_open);

    assert!(
        ws.dispatch_command(CommandId::NavToggleInspector)
            .expect("close inspector")
    );
    assert!(!ws.layout().is_inspector_open);
    assert_eq!(ws.layout().focused_pane, FocusPane::Editor);

    assert!(
        ws.dispatch_command(CommandId::NavFocusSidebar)
            .expect("focus sidebar again")
    );
    assert!(
        ws.dispatch_command(CommandId::NavToggleSidebar)
            .expect("hide sidebar again")
    );
    assert_eq!(ws.layout().focused_pane, FocusPane::Editor);

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(matches!(
        ws.dispatch_command(CommandId::NavFocusSidebar),
        Err(LinuxCoreError::Auth(_))
    ));
}

#[test]
fn navigation_history_back_forward_tracks_visits_preserves_forward_and_skips_deleted() {
    let (_dir, mut ws) = make_workspace();
    let a = ws
        .create_item(LinuxItemCreate {
            title: "A".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body A".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create A");
    let b = ws
        .create_item(LinuxItemCreate {
            title: "B".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body B".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create B");
    let c = ws
        .create_item(LinuxItemCreate {
            title: "C".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body C".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create C");
    let d = ws
        .create_item(LinuxItemCreate {
            title: "D".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body D".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create D");

    assert!(!ws.dispatch_command(CommandId::NavBack).expect("empty back"));
    assert!(
        !ws.dispatch_command(CommandId::NavForward)
            .expect("empty forward")
    );

    ws.select_item(Some(&a.item.id)).expect("select A");
    ws.select_item(Some(&b.item.id)).expect("select B");
    ws.select_item(Some(&c.item.id)).expect("select C");
    assert!(ws.layout().can_go_back());
    assert!(!ws.layout().can_go_forward());

    ws.layout_mut().draft.content_draft = "Body C Edited".to_string();
    assert!(ws.dispatch_command(CommandId::NavBack).expect("back to B"));
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(b.item.id.as_str())
    );
    assert!(ws.layout().can_go_forward());
    let c_saved = ws
        .get_item_snapshot(&c.item.id)
        .expect("snapshot C")
        .expect("C exists");
    assert_eq!(
        c_saved.item.content_inline.as_deref(),
        Some("Body C Edited")
    );

    assert!(ws.dispatch_command(CommandId::NavBack).expect("back to A"));
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(a.item.id.as_str())
    );
    assert!(!ws.layout().can_go_back());

    assert!(
        ws.dispatch_command(CommandId::NavForward)
            .expect("forward to B")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(b.item.id.as_str())
    );

    ws.select_item(Some(&d.item.id)).expect("select D");
    assert!(!ws.layout().can_go_forward());

    ws.delete_item(&b.item.id, false, "owner")
        .expect("delete B");
    assert!(
        ws.dispatch_command(CommandId::NavBack)
            .expect("back skips deleted B to A")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(a.item.id.as_str())
    );
}

#[test]
fn open_item_tabs_and_emacs_buffer_aliases_cycle_close_and_guard_conflicts() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws = LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring.clone())
        .expect("open workspace");

    let a = ws
        .create_item(LinuxItemCreate {
            title: "Tab A".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("A".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create A");
    let b = ws
        .create_item(LinuxItemCreate {
            title: "Tab B".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("B".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create B");
    let c = ws
        .create_item(LinuxItemCreate {
            title: "Tab C".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("C".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create C");

    ws.select_item(Some(&a.item.id)).expect("open A");
    ws.select_item(Some(&b.item.id)).expect("open B");
    ws.select_item(Some(&c.item.id)).expect("open C");
    ws.select_item(Some(&a.item.id)).expect("reselect A");

    assert_eq!(
        ws.layout().open_tabs(),
        &[a.item.id.clone(), b.item.id.clone(), c.item.id.clone()]
    );

    assert!(
        ws.dispatch_command(CommandId::NavNextTab)
            .expect("next tab to B")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(b.item.id.as_str())
    );

    assert!(
        ws.dispatch_command(CommandId::EmacsSwitchBuffer)
            .expect("emacs switch buffer to C")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(c.item.id.as_str())
    );

    assert!(
        ws.dispatch_command(CommandId::NavNextTab)
            .expect("wrap next tab to A")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(a.item.id.as_str())
    );

    assert!(
        ws.dispatch_command(CommandId::NavPrevTab)
            .expect("wrap prev tab to C")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(c.item.id.as_str())
    );

    assert!(
        ws.dispatch_command(CommandId::NavPrevTab)
            .expect("prev tab to B")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(b.item.id.as_str())
    );

    assert!(
        ws.dispatch_command(CommandId::NavCloseTab)
            .expect("close middle tab B")
    );
    assert_eq!(
        ws.layout().open_tabs(),
        &[a.item.id.clone(), c.item.id.clone()]
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(c.item.id.as_str())
    );

    assert!(
        ws.dispatch_command(CommandId::EmacsKillBuffer)
            .expect("emacs kill buffer C")
    );
    assert_eq!(ws.layout().open_tabs(), std::slice::from_ref(&a.item.id));
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(a.item.id.as_str())
    );
    assert!(
        !ws.dispatch_command(CommandId::NavNextTab)
            .expect("single tab does not switch")
    );

    assert!(
        ws.dispatch_command(CommandId::NavCloseTab)
            .expect("close last tab A")
    );
    assert!(ws.layout().open_tabs().is_empty());
    assert_eq!(ws.layout().draft.selected_item_id, None);
    assert!(
        !ws.dispatch_command(CommandId::NavCloseTab)
            .expect("no open tabs to close")
    );

    ws.select_item(Some(&a.item.id))
        .expect("open A for cold start");
    drop(ws);

    let mut reopened = LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring)
        .expect("reopen workspace");
    let snap = reopened.bootstrap_cold_start(20).expect("cold start");
    assert_eq!(snap.last_open_item_id.as_deref(), Some(a.item.id.as_str()));
    assert_eq!(
        reopened.layout().open_tabs(),
        std::slice::from_ref(&a.item.id)
    );
}

#[test]
fn vault_lock_draft_conflict_and_app_lock_guard_formatting_history_and_tabs() {
    let (_dir, mut ws) = make_workspace();
    ws.setup_vault("vault-pass-m25").expect("setup vault");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");

    let plain = ws
        .create_item(LinuxItemCreate {
            title: "Plain MD".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("plain body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create plain");
    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Secret MD".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("secret body".to_string()),
            folder_id: Some(vault_folder.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create secret");

    ws.select_item(Some(&plain.item.id)).expect("select plain");
    ws.select_item(Some(&secret.item.id))
        .expect("select secret");
    ws.lock_vault().expect("lock vault");
    assert!(ws.layout().draft.locked);

    assert!(
        !ws.dispatch_command(CommandId::EditorToggleBold)
            .expect("locked vault bold blocked")
    );
    assert!(
        !ws.dispatch_command(CommandId::EditorIndent)
            .expect("locked vault indent blocked")
    );
    assert_eq!(ws.layout().draft.content_draft, "");

    assert!(
        ws.dispatch_command(CommandId::NavBack)
            .expect("back from locked secret to plain")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(plain.item.id.as_str())
    );
    assert!(!ws.layout().draft.locked);

    assert!(
        ws.dispatch_command(CommandId::NavNextTab)
            .expect("switch to locked secret tab")
    );
    assert!(ws.layout().draft.locked);
    assert_eq!(ws.layout().draft.content_draft, "");

    assert!(
        ws.dispatch_command(CommandId::NavPrevTab)
            .expect("switch back to plain")
    );
    ws.patch_item(
        &plain.item.id,
        typica_linux_core::LinuxItemPatch {
            base_revision: plain.item.revision,
            content_inline: Some("external update".to_string()),
            ..Default::default()
        },
        "remote",
    )
    .expect("patch plain");
    ws.layout_mut().draft.content_draft = "local unsaved conflict".to_string();

    let tabs_before = ws.layout().open_tabs().to_vec();
    assert!(matches!(
        ws.dispatch_command(CommandId::NavCloseTab),
        Err(LinuxCoreError::Conflict(_))
    ));
    assert_eq!(ws.layout().open_tabs(), tabs_before.as_slice());
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(plain.item.id.as_str())
    );
    assert_eq!(ws.layout().draft.content_draft, "local unsaved conflict");

    assert!(matches!(
        ws.dispatch_command(CommandId::NavNextTab),
        Err(LinuxCoreError::Conflict(_))
    ));
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(plain.item.id.as_str())
    );

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    for cmd in [
        CommandId::EditorToggleItalic,
        CommandId::EditorToggleCode,
        CommandId::EditorInsertLink,
        CommandId::EditorIndent,
        CommandId::EditorOutdent,
        CommandId::NavFocusList,
        CommandId::NavFocusEditor,
        CommandId::NavFocusInspector,
        CommandId::NavBack,
        CommandId::NavForward,
        CommandId::NavNextTab,
        CommandId::NavPrevTab,
        CommandId::NavCloseTab,
        CommandId::EmacsSwitchBuffer,
        CommandId::EmacsKillBuffer,
    ] {
        assert!(matches!(
            ws.dispatch_command(cmd),
            Err(LinuxCoreError::Auth(_))
        ));
    }
}

#[test]
fn closing_background_tab_preserves_active_editor_selection_and_find_state() {
    let (_dir, mut ws) = make_workspace();
    let first = ws
        .create_item(LinuxItemCreate {
            title: "Active Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("alpha beta alpha".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create first");
    let second = ws
        .create_item(LinuxItemCreate {
            title: "Background Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("second body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create second");

    ws.select_item(Some(&second.item.id))
        .expect("select second");
    ws.select_item(Some(&first.item.id)).expect("select first");
    assert_eq!(
        ws.layout().open_tabs(),
        &[second.item.id.clone(), first.item.id.clone()]
    );

    ws.layout_mut().draft.content_draft = "alpha beta alpha unsaved".to_string();
    ws.layout_mut().open_editor_find(false);
    ws.layout_mut().update_editor_find_query("alpha");
    ws.layout_mut().editor_cursor_offset = 6;
    ws.layout_mut().editor_selection_len = 4;

    assert!(ws.close_tab(&second.item.id).expect("close background tab"));
    assert_eq!(
        ws.layout().open_tabs(),
        std::slice::from_ref(&first.item.id)
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(first.item.id.as_str())
    );
    assert_eq!(ws.layout().draft.content_draft, "alpha beta alpha unsaved");
    assert_eq!(ws.layout().editor_cursor_offset, 6);
    assert_eq!(ws.layout().editor_selection_len, 4);
    assert_eq!(ws.layout().find_replace.query, "alpha");
    assert_eq!(ws.layout().find_replace.matches.len(), 2);

    assert!(!ws.close_tab("missing-tab").expect("close missing tab"));
    assert!(ws.close_tab(&first.item.id).expect("close active tab"));
    assert!(ws.layout().open_tabs().is_empty());
    assert_eq!(ws.layout().draft.selected_item_id, None);
}

#[test]
fn ctrl_tab_and_ctrl_shift_tab_route_to_nav_next_and_prev_tab() {
    let ctrl = typica_linux_core::KeyModifiers {
        ctrl: true,
        ..Default::default()
    };
    let ctrl_shift = typica_linux_core::KeyModifiers {
        ctrl: true,
        shift: true,
        ..Default::default()
    };

    let next_cmd = typica_linux_core::resolve_tab_navigation_shortcut(0xff09, ctrl)
        .expect("Ctrl+Tab should resolve");
    assert_eq!(next_cmd, CommandId::NavNextTab);
    assert_eq!(next_cmd.as_str(), "nav.next_tab");

    let prev_shift_tab = typica_linux_core::resolve_tab_navigation_shortcut(0xff09, ctrl_shift)
        .expect("Ctrl+Shift+Tab should resolve");
    assert_eq!(prev_shift_tab, CommandId::NavPrevTab);
    assert_eq!(prev_shift_tab.as_str(), "nav.prev_tab");

    let prev_iso_left_tab = typica_linux_core::resolve_tab_navigation_shortcut(0xfe20, ctrl)
        .expect("Ctrl+ISO_Left_Tab without shift bit should resolve");
    assert_eq!(prev_iso_left_tab, CommandId::NavPrevTab);

    let prev_iso_left_tab_shift =
        typica_linux_core::resolve_tab_navigation_shortcut(0xfe20, ctrl_shift)
            .expect("Ctrl+Shift+ISO_Left_Tab should resolve");
    assert_eq!(prev_iso_left_tab_shift, CommandId::NavPrevTab);

    assert_eq!(
        typica_linux_core::resolve_tab_navigation_shortcut(
            0xff09,
            typica_linux_core::KeyModifiers::default()
        ),
        None
    );
    assert_eq!(
        typica_linux_core::resolve_tab_navigation_shortcut(
            0xfe20,
            typica_linux_core::KeyModifiers {
                shift: true,
                ..Default::default()
            }
        ),
        None
    );
    assert_eq!(
        typica_linux_core::resolve_tab_navigation_shortcut(
            0xff09,
            typica_linux_core::KeyModifiers {
                ctrl: true,
                alt: true,
                ..Default::default()
            }
        ),
        None
    );
    assert_eq!(
        typica_linux_core::resolve_tab_navigation_shortcut(
            0xff09,
            typica_linux_core::KeyModifiers {
                ctrl: true,
                meta: true,
                ..Default::default()
            }
        ),
        None
    );
    assert_eq!(
        typica_linux_core::resolve_tab_navigation_shortcut(0x006b, ctrl),
        None
    );

    let (_dir, mut ws) = make_workspace();
    let tab_a = ws
        .create_item(LinuxItemCreate {
            title: "Tab A".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("alpha".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create tab a");
    let tab_b = ws
        .create_item(LinuxItemCreate {
            title: "Tab B".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("beta".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create tab b");
    ws.select_item(Some(&tab_a.item.id)).expect("select a");
    ws.select_item(Some(&tab_b.item.id)).expect("select b");
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(tab_b.item.id.as_str())
    );

    assert!(ws.dispatch_command(next_cmd).expect("dispatch next_tab"));
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(tab_a.item.id.as_str())
    );

    assert!(
        ws.dispatch_command(prev_iso_left_tab_shift)
            .expect("dispatch prev_tab")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(tab_b.item.id.as_str())
    );

    for mode in [
        typica_keymap::KeymapMode::Default,
        typica_keymap::KeymapMode::Vim,
        typica_keymap::KeymapMode::Emacs,
    ] {
        let switcher = Arc::new(typica_linux_core::InMemoryImeSwitcher::ascii_only(
            "keyboard-us",
        ));
        let mut key_controller = typica_linux_core::KeyController::new(
            mode,
            typica_linux_core::ImeCoordinator::new(switcher),
        );
        let out_next = key_controller.handle_gdk_key(0xff09, ctrl);
        assert!(!out_next.consumed);
        assert!(out_next.commands.is_empty());
        let out_prev = key_controller.handle_gdk_key(0xfe20, ctrl_shift);
        assert!(!out_prev.consumed);
        assert!(out_prev.commands.is_empty());
    }
}

#[test]
fn nav_search_focuses_search_reveals_collapsed_list_and_enforces_lock_guards() {
    use typica_keymap::{KeyCode, KeyEvent, KeymapMode, Modifiers};
    use typica_linux_core::{
        ImeCoordinator, InMemoryImeSwitcher, KeyController, LayoutMode, SplitVisibility,
        lookup_command, rank_commands,
    };

    assert_eq!(
        lookup_command("nav.search").map(|d| d.id),
        Some(CommandId::NavSearch)
    );
    assert_eq!(
        "nav.search".parse::<CommandId>().ok(),
        Some(CommandId::NavSearch)
    );
    assert!(
        rank_commands("workspace search")
            .iter()
            .any(|m| m.descriptor.id == CommandId::NavSearch)
    );

    let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
    let mut default_kc =
        KeyController::new(KeymapMode::Default, ImeCoordinator::new(switcher.clone()));
    let meta_shift = Modifiers {
        shift: true,
        meta: true,
        ..Default::default()
    };
    let default_out = default_kc.handle_key(KeyEvent::new(KeyCode::Char('f'), meta_shift));
    assert_eq!(default_out.commands.len(), 1);
    assert_eq!(default_out.commands[0].command, CommandId::NavSearch);

    let mut emacs_kc = KeyController::new(KeymapMode::Emacs, ImeCoordinator::new(switcher.clone()));
    let cc = emacs_kc.handle_key(KeyEvent::new(KeyCode::Char('c'), Modifiers::CTRL));
    assert!(cc.consumed);
    let ccs = emacs_kc.handle_key(KeyEvent::new(KeyCode::Char('s'), Modifiers::NONE));
    assert_eq!(ccs.commands.len(), 1);
    assert_eq!(ccs.commands[0].command, CommandId::NavSearch);

    let mut custom_kc = KeyController::new(KeymapMode::Vim, ImeCoordinator::new(switcher));
    custom_kc
        .set_overrides_json(
            r#"{"version":1,"imeAutoSwitch":true,"disabled":[],"global":[{"keys":"Alt+s","command":"nav.search"}],"presets":{}}"#,
        )
        .expect("set overrides");
    let custom_out = custom_kc.handle_key(KeyEvent::new(KeyCode::Char('s'), Modifiers::ALT));
    assert_eq!(custom_out.commands.len(), 1);
    assert_eq!(custom_out.commands[0].command, CommandId::NavSearch);

    let (_dir, mut ws) = make_workspace();
    assert!(!ws.layout().is_search_focused);
    assert_eq!(ws.layout().focused_pane, FocusPane::Editor);

    ws.layout_mut().open_command_palette();
    ws.layout_mut().open_share_sheet();
    ws.layout_mut().open_export_sheet();
    ws.layout_mut().open_graph_dialog();
    ws.dispatch_command(CommandId::NavToggleSidebar)
        .expect("collapse sidebar");
    assert!(!ws.layout().is_sidebar_visible);
    assert_eq!(ws.layout().split_visibility, SplitVisibility::DetailOnly);

    assert!(
        ws.dispatch_command(CommandId::NavSearch)
            .expect("nav.search succeeds")
    );
    assert!(ws.layout().is_search_focused);
    assert!(ws.layout().is_sidebar_visible);
    assert_eq!(ws.layout().split_visibility, SplitVisibility::All);
    assert_eq!(ws.layout().focused_pane, FocusPane::List);
    assert!(!ws.layout().is_command_palette_open);
    assert!(!ws.layout().is_share_sheet_open);
    assert!(!ws.layout().is_export_sheet_open);
    assert!(!ws.layout().is_graph_open);

    ws.layout_mut().is_search_focused = false;
    ws.layout_mut().update_window_width(720.0);
    assert_eq!(ws.layout().mode, LayoutMode::Medium);
    ws.dispatch_command(CommandId::NavToggleSidebar)
        .expect("collapse sidebar in medium");
    assert!(!ws.layout().is_sidebar_visible);
    assert!(
        ws.dispatch_command(CommandId::NavSearch)
            .expect("nav.search in medium")
    );
    assert!(ws.layout().is_search_focused);
    assert!(ws.layout().is_sidebar_visible);
    assert_eq!(ws.layout().split_visibility, SplitVisibility::DoubleColumn);
    assert_eq!(ws.layout().focused_pane, FocusPane::List);

    ws.layout_mut().is_search_focused = false;
    ws.setup_vault("correct horse battery staple")
        .expect("setup vault");
    ws.lock_vault().expect("lock vault");
    assert!(
        ws.dispatch_command(CommandId::NavSearch)
            .expect("nav.search allowed while vault locked")
    );
    assert!(ws.layout().is_search_focused);

    ws.layout_mut().is_search_focused = false;
    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(matches!(
        ws.dispatch_command(CommandId::NavSearch),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(!ws.layout().is_search_focused);
}

#[test]
fn key_controller_override_and_disabled_sequence_queries_honor_context() {
    use typica_keymap::{CommandInvocation, KeyCode, KeyEvent, KeymapMode, Modifiers};
    use typica_linux_core::{
        ImeCoordinator, InMemoryImeSwitcher, KeyController, OverrideSequenceResolution,
    };

    let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
    let mut kc = KeyController::new(KeymapMode::Default, ImeCoordinator::new(switcher));
    let meta_shift_f = KeyEvent::new(
        KeyCode::Char('F'),
        Modifiers {
            shift: true,
            meta: true,
            ..Default::default()
        },
    );
    let ctrl_shift_f = KeyEvent::new(
        KeyCode::Char('F'),
        Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        },
    );
    let alt_s = KeyEvent::new(KeyCode::Char('s'), Modifiers::ALT);

    assert_eq!(
        kc.resolve_override_sequence(&[meta_shift_f], true),
        OverrideSequenceResolution::None
    );
    assert!(!kc.is_sequence_disabled(&[meta_shift_f], true));

    kc.set_overrides_json(
        r#"{"version":1,"imeAutoSwitch":true,"disabled":[{"keys":"Cmd+Shift+F","when":"editor"},{"keys":"Ctrl+Shift+F","when":"global"}],"global":[{"keys":"Alt+s","command":"nav.search"}],"presets":{}}"#,
    )
    .expect("valid overrides");

    assert!(kc.is_sequence_disabled(&[meta_shift_f], true));
    assert!(!kc.is_sequence_disabled(&[meta_shift_f], false));
    assert_eq!(
        kc.resolve_override_sequence(&[meta_shift_f], true),
        OverrideSequenceResolution::Disabled
    );
    assert_eq!(
        kc.resolve_override_sequence(&[meta_shift_f], false),
        OverrideSequenceResolution::None
    );

    assert_eq!(
        kc.resolve_override_sequence(&[ctrl_shift_f], true),
        OverrideSequenceResolution::Disabled
    );
    assert_eq!(
        kc.resolve_override_sequence(&[ctrl_shift_f], false),
        OverrideSequenceResolution::Disabled
    );

    assert_eq!(
        kc.resolve_override_sequence(&[alt_s], false),
        OverrideSequenceResolution::Command(CommandInvocation::simple(CommandId::NavSearch))
    );

    kc.set_mode(KeymapMode::Emacs);
    kc.set_overrides_json(
        r#"{"version":1,"imeAutoSwitch":true,"disabled":[{"keys":"C-c s","when":"emacs"}],"global":[],"presets":{}}"#,
    )
    .expect("valid emacs overrides");
    assert_eq!(
        kc.resolve_override_sequence(&[KeyEvent::ctrl('c')], false),
        OverrideSequenceResolution::None
    );
    assert_eq!(
        kc.resolve_override_sequence(&[KeyEvent::ctrl('c'), KeyEvent::char('s')], false),
        OverrideSequenceResolution::Disabled
    );
    kc.set_mode(KeymapMode::Default);
    assert_eq!(
        kc.resolve_override_sequence(&[KeyEvent::ctrl('c'), KeyEvent::char('s')], false),
        OverrideSequenceResolution::None
    );
}
