use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;
use typica_keymap::{CommandId, KeyCode, KeyEvent, KeymapMode, Modifiers, VimMode};
use typica_linux_core::{
    AdaptiveLayoutState, DraftResolution, ImeAction, ImeBackend, ImeCoordinator,
    InMemoryImeSwitcher, InMemoryKeyring, InputMethodDescriptor, KeyController, KeyModifiers,
    LayoutMode, LinuxCoreError, LinuxItemCreate, LinuxItemPatch, LinuxWorkspaceState,
    SaveDraftOutcome, SecretKeyring, SplitVisibility, generate_gtk_css, rank_commands,
    translate_gdk_keyval,
};
use typica_model::{ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, ItemKind};
use typica_storage::Storage;
use typica_theme::{dark_preset, light_preset};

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
fn cold_start_hydration_and_filtering_work() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());

    let (folder_id, item_a_id, item_b_id) = {
        let mut ws =
            LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring.clone())
                .expect("open");
        let folder = ws.create_folder("Research", None, false).expect("folder");
        let a = ws
            .create_item(LinuxItemCreate {
                title: "Markdown Architecture".to_string(),
                kind: ItemKind::Markdown,
                content_inline: Some("# Typica Linux\nGTK4 and Libadwaita notes".to_string()),
                folder_id: Some(folder.id.clone()),
                pinned: true,
                tag_names: vec!["linux".to_string(), "gtk4".to_string()],
                encrypt: false,
            })
            .expect("item a");
        let b = ws
            .create_item(LinuxItemCreate {
                title: "Scratchpad".to_string(),
                kind: ItemKind::Plaintext,
                content_inline: Some("Quick unpinned note".to_string()),
                folder_id: None,
                pinned: false,
                tag_names: vec!["inbox".to_string()],
                encrypt: false,
            })
            .expect("item b");
        ws.set_active_theme("dark").expect("theme");
        ws.set_keymap_mode(KeymapMode::Vim).expect("keymap");
        ws.set_last_open_item_id(Some(a.item.id.clone()))
            .expect("last open");
        (folder.id, a.item.id, b.item.id)
    };

    let mut reopened =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("reopen");
    let snapshot = reopened.bootstrap_cold_start(50).expect("cold start");
    println!(
        "MEASURED_COLD_START_MS={:.2}",
        snapshot.cold_start_latency_ms
    );
    assert!(
        snapshot.cold_start_latency_ms < 80.0,
        "cold start took {:.2} ms, exceeding 80 ms budget",
        snapshot.cold_start_latency_ms
    );

    assert_eq!(
        snapshot.last_open_item_id.as_deref(),
        Some(item_a_id.as_str())
    );
    assert_eq!(
        snapshot
            .last_open_item
            .as_ref()
            .map(|d| d.item.title.as_str()),
        Some("Markdown Architecture")
    );
    assert_eq!(snapshot.active_theme.id, "dark");
    assert_eq!(snapshot.keymap_mode, KeymapMode::Vim);
    assert_eq!(snapshot.folders.len(), 1);
    assert_eq!(snapshot.recent_items.len(), 2);
    assert_eq!(
        reopened.layout().draft.selected_item_id.as_deref(),
        Some(item_a_id.as_str())
    );

    reopened
        .select_folder(Some(folder_id))
        .expect("filter folder");
    assert_eq!(reopened.items().len(), 1);
    assert_eq!(reopened.items()[0].id, item_a_id);

    reopened
        .select_tag(Some("inbox".to_string()))
        .expect("filter tag");
    assert_eq!(reopened.items().len(), 1);
    assert_eq!(reopened.items()[0].id, item_b_id);

    reopened.set_pinned_only(true).expect("filter pinned");
    assert_eq!(reopened.items().len(), 1);
    assert_eq!(reopened.items()[0].id, item_a_id);

    let hits = reopened
        .search("Libadwaita", None, None, 20, 0)
        .expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].item_id, item_a_id);
}

#[test]
fn conflict_safe_draft_reconciliation_preserves_dirty_edits_and_redacts_vault() {
    let (_dir, mut ws) = make_workspace();
    let created = ws
        .create_item(LinuxItemCreate {
            title: "Original Title".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Local base content".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create");
    ws.select_item(Some(&created.item.id)).expect("select");
    assert!(!ws.layout().draft.is_dirty());

    ws.layout_mut().draft.content_draft = "Unsaved local edit".to_string();
    assert!(ws.layout().draft.is_dirty());

    let updated = ws
        .patch_item(
            &created.item.id,
            LinuxItemPatch {
                base_revision: created.item.revision,
                title: Some("Remote Synced Title".to_string()),
                content_inline: Some("Remote synced content".to_string()),
                ..Default::default()
            },
            "sync",
        )
        .expect("external patch");

    let rec = ws.reconcile_selected_item(&updated);
    assert!(matches!(rec, DraftResolution::ConflictPreserved));
    assert_eq!(ws.layout().draft.content_draft, "Unsaved local edit");
    assert!(ws.layout().draft.conflict.is_some());

    let save_outcome = ws.save_dirty_draft("owner").expect("save check");
    assert!(matches!(
        save_outcome,
        SaveDraftOutcome::ConflictDetected { .. }
    ));

    let resolved = ws
        .resolve_draft_conflict_as_copy("owner")
        .expect("resolve conflict copy");
    assert_ne!(resolved.item.id, created.item.id);
    assert!(resolved.item.title.contains("Conflict"));
    assert_eq!(
        resolved.item.content_inline.as_deref(),
        Some("Unsaved local edit")
    );

    ws.setup_vault("passphrase-123").expect("setup vault");
    let secret_item = ws
        .create_item(LinuxItemCreate {
            title: "Vault Secret".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Top secret notes".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("vault item");
    ws.select_item(Some(&secret_item.item.id))
        .expect("select secret");
    assert_eq!(ws.layout().draft.content_draft, "Top secret notes");

    ws.lock_vault().expect("lock vault");
    assert!(ws.layout().draft.locked);
    assert!(ws.layout().draft.title_draft.is_empty());
    assert!(ws.layout().draft.content_draft.is_empty());

    assert!(ws.unlock_vault("passphrase-123").expect("unlock"));
    assert!(!ws.layout().draft.locked);
    assert_eq!(ws.layout().draft.title_draft, "Vault Secret");
    assert_eq!(ws.layout().draft.content_draft, "Top secret notes");
}

#[test]
fn ime_coordinator_guards_vim_insert_leave_without_dropping_cjk_preedit() {
    let mut available = HashMap::new();
    available.insert(
        "keyboard-us".to_string(),
        InputMethodDescriptor {
            id: "keyboard-us".to_string(),
            display_name: "English (US)".to_string(),
            is_ascii: true,
            backend: ImeBackend::Fcitx5,
        },
    );
    available.insert(
        "pinyin".to_string(),
        InputMethodDescriptor {
            id: "pinyin".to_string(),
            display_name: "Pinyin".to_string(),
            is_ascii: false,
            backend: ImeBackend::Fcitx5,
        },
    );
    let switcher = Arc::new(InMemoryImeSwitcher::new("pinyin", "keyboard-us", available));
    let ime = ImeCoordinator::new(switcher.clone());
    let mut controller = KeyController::new(KeymapMode::Vim, ime);

    let enter_insert = controller.handle_key(KeyEvent::char('i'));
    assert_eq!(enter_insert.vim_mode, VimMode::Insert);

    controller.ime_mut().on_preedit_start();
    controller.ime_mut().on_preedit_changed("nihao", 5);
    assert!(controller.ime().has_active_preedit());

    let typing_during_preedit = controller.handle_key(KeyEvent::char('a'));
    assert!(typing_during_preedit.forward_to_ime);
    assert!(typing_during_preedit.commands.is_empty());
    assert_eq!(controller.vim_mode(), VimMode::Insert);

    let esc_during_preedit = controller.handle_key(KeyEvent::new(KeyCode::Escape, Modifiers::NONE));
    assert!(esc_during_preedit.consumed);
    assert_eq!(controller.vim_mode(), VimMode::Insert);
    assert_eq!(switcher.current_id(), "pinyin");
    assert!(
        esc_during_preedit
            .ime_actions
            .contains(&ImeAction::FlushImPreedit)
    );

    let after_commit = controller.on_ime_commit("你好");
    assert!(
        after_commit
            .ime_actions
            .contains(&ImeAction::CommitText("你好".to_string()))
    );
    assert!(
        after_commit
            .ime_actions
            .contains(&ImeAction::SetInputMethod("keyboard-us".to_string()))
    );
    assert!(
        after_commit
            .ime_actions
            .contains(&ImeAction::ExitVimInsertToNormal)
    );
    assert_eq!(controller.vim_mode(), VimMode::Normal);
    assert_eq!(switcher.current_id(), "keyboard-us");
    assert_eq!(controller.ime().saved_non_ascii_im(), Some("pinyin"));

    let reenter = controller.handle_key(KeyEvent::char('a'));
    assert_eq!(reenter.vim_mode, VimMode::Insert);
    assert_eq!(switcher.current_id(), "pinyin");

    controller.ime_mut().on_preedit_start();
    controller.ime_mut().on_preedit_changed("世界", 2);
    let ctrl_bracket = controller.handle_key(KeyEvent::ctrl('['));
    assert!(ctrl_bracket.consumed);
    assert_eq!(controller.vim_mode(), VimMode::Insert);
    let flushed = controller.ime_mut().flush_preedit_sync();
    assert!(flushed.contains(&ImeAction::CommitText("世界".to_string())));
    assert!(flushed.contains(&ImeAction::SetInputMethod("keyboard-us".to_string())));
}

#[test]
fn key_controller_handles_gtk_keys_vim_emacs_and_command_palette() {
    let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
    let mut controller =
        KeyController::new(KeymapMode::Default, ImeCoordinator::new(switcher.clone()));

    let ctrl_k = controller.handle_gdk_key(
        0x006b,
        KeyModifiers {
            ctrl: true,
            ..Default::default()
        },
    );
    assert_eq!(ctrl_k.commands.len(), 1);
    assert_eq!(ctrl_k.commands[0].command, CommandId::NavQuickOpen);

    let esc = translate_gdk_keyval(0xff1b, KeyModifiers::default()).expect("escape");
    assert_eq!(esc.code, KeyCode::Escape);

    controller.set_mode(KeymapMode::Emacs);
    let cx = controller.handle_key(KeyEvent::ctrl('x'));
    assert!(cx.consumed);
    assert!(cx.commands.is_empty());
    let cs = controller.handle_key(KeyEvent::ctrl('s'));
    assert_eq!(cs.commands.len(), 1);
    assert_eq!(cs.commands[0].command, CommandId::EmacsSaveBuffer);

    let mx = controller.handle_key(KeyEvent::alt('x'));
    assert_eq!(mx.commands.len(), 1);
    assert_eq!(
        mx.commands[0].command,
        CommandId::EmacsExecuteExtendedCommand
    );

    controller.set_mode(KeymapMode::Vim);
    let dd_1 = controller.handle_key(KeyEvent::char('d'));
    assert!(dd_1.pending_hint.is_some());
    let dd_2 = controller.handle_key(KeyEvent::char('d'));
    assert_eq!(dd_2.commands.len(), 1);
    assert_eq!(dd_2.commands[0].command, CommandId::VimDeleteLine);

    let ranked = rank_commands("cmd pal");
    assert!(!ranked.is_empty());
    assert_eq!(ranked[0].descriptor.id, CommandId::NavCommandPalette);
}

#[test]
fn adaptive_layout_theme_css_and_keyring_work() {
    let mut layout = AdaptiveLayoutState::new(1280.0);
    assert_eq!(layout.mode, LayoutMode::Regular);
    assert_eq!(layout.split_visibility, SplitVisibility::All);

    layout.selected_folder_id = Some("f-1".to_string());
    layout.draft.selected_item_id = Some("item-1".to_string());
    layout.editor_scroll_offset = 42.5;
    layout.editor_cursor_offset = 17;
    layout.is_inspector_open = true;

    layout.update_window_width(780.0);
    assert_eq!(layout.mode, LayoutMode::Medium);
    assert_eq!(layout.split_visibility, SplitVisibility::DoubleColumn);
    assert_eq!(layout.draft.selected_item_id.as_deref(), Some("item-1"));
    assert_eq!(layout.editor_scroll_offset, 42.5);
    assert!(layout.is_inspector_open);

    layout.update_window_width(420.0);
    assert_eq!(layout.mode, LayoutMode::Compact);
    assert_eq!(layout.draft.selected_item_id.as_deref(), Some("item-1"));
    assert_eq!(layout.editor_cursor_offset, 17);

    let light_css = generate_gtk_css(&light_preset());
    let dark_css = generate_gtk_css(&dark_preset());
    assert!(light_css.contains("@define-color window_bg_color #FFFFFF;"));
    assert!(dark_css.contains("@define-color window_bg_color #141619;"));
    assert!(light_css.contains(".typica-prose-editor"));
    assert!(dark_css.contains(".typica-command-palette"));

    let keyring = InMemoryKeyring::new();
    assert_eq!(
        keyring.load_secret("sync_bearer_token").expect("load"),
        None
    );
    keyring
        .store_secret("sync_bearer_token", "pat_secret_123")
        .expect("store");
    assert_eq!(
        keyring.load_secret("sync_bearer_token").expect("load"),
        Some("pat_secret_123".to_string())
    );
    assert!(keyring.delete_secret("sync_bearer_token").expect("delete"));
    assert_eq!(
        keyring.load_secret("sync_bearer_token").expect("load"),
        None
    );
}

#[test]
fn cjk_search_revisions_backlinks_pin_and_keyring_vault_unlock_work() {
    let (_dir, mut ws) = make_workspace();
    ws.set_local_pin("2580").expect("set pin");
    assert!(ws.verify_local_pin("2580").expect("verify pin"));
    assert!(!ws.verify_local_pin("0000").expect("wrong pin"));

    ws.setup_vault("vault-pass-cjk").expect("setup vault");
    ws.store_vault_passphrase_in_keyring("vault-pass-cjk")
        .expect("store passphrase");
    ws.store_sync_token_in_keyring("tok-xyz")
        .expect("store sync token");
    assert_eq!(
        ws.load_sync_token_from_keyring().expect("load token"),
        Some("tok-xyz".to_string())
    );
    ws.lock_vault().expect("lock");
    assert!(!ws.is_vault_unlocked());
    assert!(ws.unlock_vault_from_keyring().expect("unlock from keyring"));
    assert!(ws.is_vault_unlocked());

    let target = ws
        .create_item(LinuxItemCreate {
            title: "中文笔记".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("第一版内容：支持 Fcitx5 与 IBus 输入法。".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec!["cjk".to_string()],
            encrypt: false,
        })
        .expect("create target");

    let source = ws
        .create_item(LinuxItemCreate {
            title: "索引页".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some(format!("参见 [[{}|中文]]", target.item.id)),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create source");

    let backlinks = ws.get_backlinks(&target.item.id).expect("backlinks");
    assert_eq!(backlinks.len(), 1);
    assert_eq!(backlinks[0].source_item_id, source.item.id);

    let cjk_hits = ws.search("输入法", None, None, 10, 0).expect("cjk search");
    assert_eq!(cjk_hits.len(), 1);
    assert_eq!(cjk_hits[0].item_id, target.item.id);

    let v2 = ws
        .patch_item(
            &target.item.id,
            LinuxItemPatch {
                base_revision: target.item.revision,
                content_inline: Some("第二版内容".to_string()),
                ..Default::default()
            },
            "owner",
        )
        .expect("patch v2");
    assert_eq!(v2.item.revision, 2);

    let revisions = ws
        .list_item_revisions(&target.item.id)
        .expect("list revisions");
    assert_eq!(revisions.len(), 2);

    let restored = ws
        .restore_item_revision(&target.item.id, 1, "owner")
        .expect("restore rev 1");
    assert!(
        restored
            .item
            .content_inline
            .as_deref()
            .unwrap_or("")
            .contains("第一版内容")
    );
}

#[test]
fn custom_theme_css_and_vim_emacs_edge_cases_work() {
    let custom_json = r##"{
        "id": "nordic-linux",
        "name": "Nordic Linux",
        "base": "dark",
        "colors": {
            "semantic": {
                "accent": "#88C0D0"
            }
        },
        "typography": {
            "proseFont": "Inter, serif",
            "fontSize": 18
        }
    }"##;
    let css =
        typica_linux_core::generate_gtk_css_from_custom_json(custom_json).expect("custom css");
    assert!(css.contains("@define-color accent_color #88C0D0;"));
    assert!(css.contains("font-size: 18.0pt;"));

    let mut available = HashMap::new();
    available.insert(
        "xkb:us::eng".to_string(),
        InputMethodDescriptor {
            id: "xkb:us::eng".to_string(),
            display_name: "English".to_string(),
            is_ascii: true,
            backend: ImeBackend::IBus,
        },
    );
    available.insert(
        "rime".to_string(),
        InputMethodDescriptor {
            id: "rime".to_string(),
            display_name: "Rime".to_string(),
            is_ascii: false,
            backend: ImeBackend::IBus,
        },
    );
    let switcher = Arc::new(InMemoryImeSwitcher::new("rime", "xkb:us::eng", available));
    let mut controller = KeyController::new(KeymapMode::Vim, ImeCoordinator::new(switcher.clone()));

    controller.handle_key(KeyEvent::char('i'));
    controller.ime_mut().on_preedit_start();
    controller.ime_mut().on_preedit_changed("测", 1);
    let _ = controller.handle_key(KeyEvent::new(KeyCode::Escape, Modifiers::NONE));
    let ended = controller.on_ime_preedit_end();
    assert!(
        ended
            .ime_actions
            .contains(&ImeAction::CommitText("测".to_string()))
    );
    assert!(
        ended
            .ime_actions
            .contains(&ImeAction::ExitVimInsertToNormal)
    );
    assert_eq!(controller.vim_mode(), VimMode::Normal);
    assert_eq!(switcher.current_id(), "xkb:us::eng");

    controller.set_mode(KeymapMode::Emacs);
    let ck = controller.handle_key(KeyEvent::ctrl('k'));
    assert_eq!(ck.commands[0].command, CommandId::EmacsKillLine);

    let f5 = translate_gdk_keyval(0xffc2, KeyModifiers::default()).expect("f5");
    assert_eq!(f5.code, KeyCode::F(5));

    let mut layout = AdaptiveLayoutState::new(1000.0);
    assert!(layout.is_sidebar_visible);
    layout.toggle_sidebar();
    assert!(!layout.is_sidebar_visible);
    assert_eq!(layout.split_visibility, SplitVisibility::DetailOnly);
    layout.toggle_sidebar();
    assert!(layout.is_sidebar_visible);
    layout.open_command_palette();
    assert!(layout.is_command_palette_open);
    layout.close_command_palette();
    assert!(!layout.is_command_palette_open);
}

#[test]
fn restoring_plaintext_revision_inside_vault_preserves_encryption_and_redacts_on_lock() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");

    let created = ws
        .create_item(LinuxItemCreate {
            title: "Plain Original Title".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Plain Original Secret Body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create plaintext item");
    assert_eq!(created.item.encryption_mode, EncryptionMode::None);

    ws.setup_vault("vault-restore-pass").expect("setup vault");
    let vault = ws
        .create_folder("Vault", None, true)
        .expect("create vault folder");

    let sync_storage = Storage::open(&db_path).expect("sync storage");
    let create_mut_id = sync_storage
        .peek_outbox(50, i64::MAX)
        .expect("peek create outbox")
        .into_iter()
        .find(|entry| entry.entity_id.as_deref() == Some(created.item.id.as_str()))
        .expect("create outbox entry")
        .client_mutation_id;
    assert!(
        sync_storage
            .mark_outbox_acked(&create_mut_id, 100)
            .expect("ack create outbox")
    );
    drop(sync_storage);

    let moved = ws
        .patch_item(
            &created.item.id,
            LinuxItemPatch {
                base_revision: created.item.revision,
                folder_id: Some(vault.id.clone()),
                content_inline: Some("Edited Vault Body".to_string()),
                ..Default::default()
            },
            "owner",
        )
        .expect("move into vault");
    assert_eq!(moved.item.encryption_mode, EncryptionMode::E2eeV1);

    ws.lock_vault().expect("lock vault");
    let locked_restore = ws.restore_item_revision(&created.item.id, 1, "owner");
    assert!(matches!(
        locked_restore,
        Err(LinuxCoreError::VaultLocked(_))
    ));

    assert!(ws.unlock_vault("vault-restore-pass").expect("unlock vault"));
    let restored = ws
        .restore_item_revision(&created.item.id, 1, "owner")
        .expect("restore revision 1 inside vault");
    assert_eq!(restored.item.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(restored.item.title, "Plain Original Title");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("Plain Original Secret Body")
    );

    let verify_storage = Storage::open(&db_path).expect("verify storage");
    let raw_item = verify_storage
        .get_item(&created.item.id)
        .expect("get raw item")
        .expect("raw item exists");
    assert_eq!(raw_item.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(raw_item.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(
        !raw_item
            .content_inline
            .as_deref()
            .unwrap_or("")
            .contains("Plain Original Secret Body")
    );
    assert_eq!(
        verify_storage
            .raw_fts_count_for_item(&created.item.id)
            .expect("fts count"),
        0
    );

    let revisions = verify_storage
        .list_item_revisions(&created.item.id)
        .expect("list revisions");
    let latest_rev = revisions
        .iter()
        .find(|r| r.revision == restored.item.revision)
        .expect("latest revision");
    assert_eq!(latest_rev.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(latest_rev.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(
        !latest_rev
            .content_inline
            .as_deref()
            .unwrap_or("")
            .contains("Plain Original Secret Body")
    );

    let outbox = verify_storage
        .peek_outbox(100, i64::MAX)
        .expect("peek outbox");
    assert!(
        verify_storage
            .get_outbox_entry(&create_mut_id)
            .expect("get create outbox")
            .is_none()
    );
    let restore_outbox = outbox
        .iter()
        .rfind(|entry| entry.entity_id.as_deref() == Some(created.item.id.as_str()))
        .expect("outbox entry for restored item");
    let outbox_data = restore_outbox.data.as_ref().expect("outbox data");
    assert_eq!(
        outbox_data.get("encryption_mode").and_then(|v| v.as_str()),
        Some("e2ee_v1")
    );
    assert_eq!(
        outbox_data.get("title").and_then(|v| v.as_str()),
        Some(ENCRYPTED_TITLE_PLACEHOLDER)
    );
    assert!(
        !outbox_data
            .to_string()
            .contains("Plain Original Secret Body")
    );

    ws.select_item(Some(&created.item.id))
        .expect("select restored item");
    assert_eq!(ws.layout().draft.title_draft, "Plain Original Title");
    assert_eq!(
        ws.layout().draft.content_draft,
        "Plain Original Secret Body"
    );

    ws.lock_vault().expect("lock vault after restore");
    assert!(ws.layout().draft.locked);
    assert!(ws.layout().draft.title_draft.is_empty());
    assert!(ws.layout().draft.content_draft.is_empty());
    let locked_snap = ws
        .get_item_snapshot(&created.item.id)
        .expect("snapshot")
        .expect("exists");
    assert!(locked_snap.decryption_locked);
    assert_eq!(locked_snap.item.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(locked_snap.item.content_inline.is_none());
}

#[test]
fn select_item_preserves_and_saves_dirty_drafts_and_aborts_on_save_error() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");

    let item_a = ws
        .create_item(LinuxItemCreate {
            title: "Note A".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body A".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create A");
    let item_b = ws
        .create_item(LinuxItemCreate {
            title: "Note B".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body B".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create B");

    ws.select_item(Some(&item_a.item.id)).expect("select A");
    ws.layout_mut().draft.title_draft = "Note A Edited".to_string();
    ws.layout_mut().draft.content_draft = "Body A Edited".to_string();
    assert!(ws.layout().draft.is_dirty());

    ws.select_item(Some(&item_a.item.id))
        .expect("reselect A keeps dirty draft");
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(item_a.item.id.as_str())
    );
    assert_eq!(ws.layout().draft.title_draft, "Note A Edited");
    assert_eq!(ws.layout().draft.content_draft, "Body A Edited");
    assert!(ws.layout().draft.is_dirty());

    ws.select_item(Some(&item_b.item.id))
        .expect("switch to B saves A");
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(item_b.item.id.as_str())
    );
    assert_eq!(ws.layout().draft.title_draft, "Note B");
    assert!(!ws.layout().draft.is_dirty());

    let saved_a = ws
        .get_item(&item_a.item.id)
        .expect("get A")
        .expect("A exists");
    assert_eq!(saved_a.item.title, "Note A Edited");
    assert_eq!(
        saved_a.item.content_inline.as_deref(),
        Some("Body A Edited")
    );

    ws.layout_mut().draft.title_draft = "Note B Unsaved".to_string();
    ws.layout_mut().draft.content_draft = "Body B Unsaved".to_string();
    ws.patch_item(
        &item_b.item.id,
        LinuxItemPatch {
            base_revision: item_b.item.revision,
            content_inline: Some("Remote B".to_string()),
            ..Default::default()
        },
        "sync",
    )
    .expect("concurrent patch on B");

    let switch_err = ws.select_item(Some(&item_a.item.id));
    assert!(matches!(switch_err, Err(LinuxCoreError::Conflict(_))));
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(item_b.item.id.as_str())
    );
    assert_eq!(ws.layout().draft.title_draft, "Note B Unsaved");
    assert_eq!(ws.layout().draft.content_draft, "Body B Unsaved");
    assert!(ws.layout().draft.conflict.is_some());

    let resolved_copy = ws
        .resolve_draft_conflict_as_copy("owner")
        .expect("resolve conflict copy");
    assert_eq!(
        resolved_copy.item.content_inline.as_deref(),
        Some("Body B Unsaved")
    );

    ws.select_item(Some(&item_a.item.id))
        .expect("switch to A after resolving conflict");
    ws.layout_mut().draft.content_draft = "Body A Must Survive Error".to_string();

    let external_storage = Storage::open(&db_path).expect("open external storage");
    external_storage
        .delete_item(&item_a.item.id, true, "sync", 9_999_999)
        .expect("external hard delete A");

    let not_found_err = ws.select_item(Some(&item_b.item.id));
    assert!(matches!(not_found_err, Err(LinuxCoreError::NotFound(_))));
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(item_a.item.id.as_str())
    );
    assert_eq!(ws.layout().draft.content_draft, "Body A Must Survive Error");
}

#[test]
fn lock_vault_saves_dirty_vault_draft_before_redacting_and_restores_on_unlock() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");

    ws.setup_vault("dirty-vault-pass").expect("setup vault");
    let vault = ws.create_folder("Vault", None, true).expect("vault folder");
    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Vault Initial Title".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Initial encrypted body".to_string()),
            folder_id: Some(vault.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create vault note");

    ws.select_item(Some(&secret.item.id)).expect("select");
    ws.layout_mut().draft.title_draft = "Vault Unsaved Title".to_string();
    ws.layout_mut().draft.content_draft = "Unsaved dirty secret edits".to_string();
    assert!(ws.layout().draft.is_dirty());

    ws.lock_vault().expect("lock vault");

    assert!(!ws.is_vault_unlocked());
    assert!(ws.layout().draft.locked);
    assert!(ws.layout().draft.title_draft.is_empty());
    assert!(ws.layout().draft.content_draft.is_empty());
    assert!(!ws.layout().draft.is_dirty());

    let locked_snap = ws
        .get_item_snapshot(&secret.item.id)
        .expect("snapshot")
        .expect("item exists");
    assert!(locked_snap.decryption_locked);
    assert_eq!(locked_snap.item.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(locked_snap.item.content_inline.is_none());
    assert_eq!(locked_snap.item.revision, 2);

    let verify_storage = Storage::open(&db_path).expect("open verify storage");
    let raw = verify_storage
        .get_item(&secret.item.id)
        .expect("get raw")
        .expect("exists");
    assert_eq!(raw.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(raw.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(
        !raw.content_inline
            .as_deref()
            .unwrap_or("")
            .contains("Unsaved dirty secret edits")
    );
    assert_eq!(
        verify_storage
            .raw_fts_count_for_item(&secret.item.id)
            .expect("fts"),
        0
    );

    assert!(ws.unlock_vault("dirty-vault-pass").expect("unlock"));
    assert!(!ws.layout().draft.locked);
    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(ws.layout().draft.title_draft, "Vault Unsaved Title");
    assert_eq!(
        ws.layout().draft.content_draft,
        "Unsaved dirty secret edits"
    );
    assert_eq!(ws.layout().draft.base_revision, Some(2));
}

#[test]
fn lock_vault_seals_conflicting_dirty_vault_draft_and_restores_conflict_on_unlock() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");

    ws.setup_vault("conflict-vault-pass").expect("setup vault");
    let vault = ws.create_folder("Vault", None, true).expect("vault folder");
    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Vault Base Title".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Vault Base Content".to_string()),
            folder_id: Some(vault.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create vault note");

    ws.select_item(Some(&secret.item.id)).expect("select");
    ws.layout_mut().draft.title_draft = "Local Conflict Title".to_string();
    ws.layout_mut().draft.content_draft = "Local Conflict Secret Body".to_string();
    assert!(ws.layout().draft.is_dirty());

    ws.patch_item(
        &secret.item.id,
        LinuxItemPatch {
            base_revision: secret.item.revision,
            title: Some("Remote Concurrent Title".to_string()),
            content_inline: Some("Remote Concurrent Body".to_string()),
            ..Default::default()
        },
        "sync",
    )
    .expect("concurrent remote patch");

    ws.lock_vault().expect("lock vault on conflict");

    assert!(!ws.is_vault_unlocked());
    assert!(ws.layout().draft.locked);
    assert!(ws.layout().draft.title_draft.is_empty());
    assert!(ws.layout().draft.content_draft.is_empty());
    assert!(ws.layout().draft.conflict.is_none());

    ws.lock_vault().expect("second lock vault is idempotent");
    assert!(!ws.is_vault_unlocked());
    assert!(ws.layout().draft.locked);

    assert!(!ws.unlock_vault("wrong-pass").expect("wrong pass"));
    assert!(!ws.is_vault_unlocked());

    assert!(ws.unlock_vault("conflict-vault-pass").expect("unlock"));
    assert!(!ws.layout().draft.locked);
    assert!(ws.layout().draft.is_dirty());
    assert_eq!(ws.layout().draft.title_draft, "Local Conflict Title");
    assert_eq!(
        ws.layout().draft.content_draft,
        "Local Conflict Secret Body"
    );
    assert_eq!(ws.layout().draft.clean_title, "Remote Concurrent Title");
    assert_eq!(ws.layout().draft.clean_content, "Remote Concurrent Body");
    assert_eq!(ws.layout().draft.base_revision, Some(1));
    let conflict = ws
        .layout()
        .draft
        .conflict
        .as_ref()
        .expect("conflict restored");
    assert_eq!(conflict.incoming_revision, 2);
    assert_eq!(conflict.base_revision, Some(1));

    let copy = ws
        .resolve_draft_conflict_as_copy("owner")
        .expect("resolve conflict copy");
    assert_eq!(copy.item.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(
        copy.item.content_inline.as_deref(),
        Some("Local Conflict Secret Body")
    );
}

#[test]
fn moving_unsynced_plaintext_item_to_vault_scrubs_pending_outbox_and_revisions() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");

    let created = ws
        .create_item(LinuxItemCreate {
            title: "OfflinePlainTitle".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("OfflinePlainSecret".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create plaintext item");
    ws.setup_vault("linux-scrub-pass").expect("setup vault");
    let vault = ws
        .create_folder("Vault", None, true)
        .expect("create vault folder");

    let moved = ws
        .patch_item(
            &created.item.id,
            LinuxItemPatch {
                base_revision: created.item.revision,
                folder_id: Some(vault.id),
                content_inline: Some("OfflineVaultSecret".to_string()),
                ..Default::default()
            },
            "owner",
        )
        .expect("move into vault");
    assert_eq!(moved.item.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(moved.item.revision, 1);

    let verify_storage = Storage::open(&db_path).expect("verify storage");
    let outbox: Vec<_> = verify_storage
        .peek_outbox(50, i64::MAX)
        .expect("peek outbox")
        .into_iter()
        .filter(|entry| entry.entity_id.as_deref() == Some(created.item.id.as_str()))
        .collect();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].base_revision, None);
    let outbox_raw = serde_json::to_string(&outbox[0]).expect("serialize outbox");
    assert!(!outbox_raw.contains("OfflinePlainTitle"));
    assert!(!outbox_raw.contains("OfflinePlainSecret"));
    assert!(!outbox_raw.contains("OfflineVaultSecret"));
}
