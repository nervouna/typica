use std::sync::Arc;
use tempfile::TempDir;
use typica_keymap::{CommandId, CommandInvocation, KeyCode, KeyEvent, KeymapMode, Modifiers};
use typica_linux_core::{
    InMemoryKeyring, KeyController, LinuxCoreError, LinuxItemCreate, LinuxItemPatch,
    LinuxWorkspaceState, SearchMode, SecretKeyring, SplitOrientation, lookup_command,
    rank_commands,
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

fn create_markdown(ws: &mut LinuxWorkspaceState, title: &str, body: &str, pinned: bool) -> String {
    ws.create_item(LinuxItemCreate {
        title: title.to_string(),
        kind: ItemKind::Markdown,
        content_inline: Some(body.to_string()),
        folder_id: None,
        pinned,
        tag_names: Vec::new(),
        encrypt: false,
    })
    .expect("create markdown")
    .item
    .id
}

#[test]
fn item_pin_toggle_persists_enqueues_outbox_updates_filter_and_enforces_guards() {
    let (dir, mut ws) = make_workspace();
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");

    assert_eq!(
        lookup_command("item.pin_toggle").map(|d| d.id),
        Some(CommandId::ItemPinToggle)
    );
    assert!(
        rank_commands("item.pin_toggle")
            .iter()
            .any(|m| m.descriptor.id == CommandId::ItemPinToggle)
    );

    assert!(
        !ws.dispatch_command(CommandId::ItemPinToggle)
            .expect("no item selected")
    );

    let id_a = create_markdown(&mut ws, "Alpha", "Body A", false);
    let id_b = create_markdown(&mut ws, "Beta", "Body B", false);

    ws.delete_item(&id_b, false, "owner").expect("trash b");
    ws.select_item(Some(&id_b)).expect("select trashed b");
    assert!(
        !ws.dispatch_command(CommandId::ItemPinToggle)
            .expect("trashed item ignored")
    );
    assert!(
        !ws.get_item(&id_b)
            .expect("get b")
            .expect("b exists")
            .item
            .pinned
    );

    ws.select_item(Some(&id_a)).expect("select a");
    ws.layout_mut().draft.title_draft = "Alpha Edited".to_string();
    ws.layout_mut().draft.content_draft = "Body A Edited".to_string();
    assert!(ws.layout().draft.is_dirty());

    let outbox_before = ws.outbox_pending();
    assert!(
        ws.dispatch_command(CommandId::ItemPinToggle)
            .expect("pin toggle commits draft and pins")
    );
    assert!(!ws.layout().draft.is_dirty());
    let after_pin = ws.get_item(&id_a).expect("get a").expect("a exists");
    assert!(after_pin.item.pinned);
    assert_eq!(after_pin.item.title, "Alpha Edited");
    assert_eq!(
        after_pin.item.content_inline.as_deref(),
        Some("Body A Edited")
    );
    assert!(ws.outbox_pending() > outbox_before);

    ws.set_pinned_only(true).expect("filter pinned");
    assert_eq!(ws.items().len(), 1);
    assert_eq!(ws.items()[0].id, id_a);

    assert!(
        ws.dispatch_command(CommandId::ItemPinToggle)
            .expect("unpin a")
    );
    let after_unpin = ws.get_item(&id_a).expect("get a").expect("a exists");
    assert!(!after_unpin.item.pinned);
    assert!(ws.items().is_empty());

    assert!(
        ws.dispatch_command(CommandId::ItemPinToggle)
            .expect("re-pin a")
    );
    drop(ws);

    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut reopened = LinuxWorkspaceState::open(db_path, blobs_dir, 64 * 1024 * 1024, keyring)
        .expect("reopen workspace");
    let snap = reopened.bootstrap_cold_start(50).expect("cold start");
    assert_eq!(snap.last_open_item_id.as_deref(), Some(id_a.as_str()));
    assert!(
        reopened
            .get_item(&id_a)
            .expect("reopened get a")
            .expect("a exists")
            .item
            .pinned
    );

    let rev = reopened
        .get_item(&id_a)
        .expect("get a rev")
        .expect("a exists")
        .item
        .revision;
    reopened.layout_mut().draft.content_draft = "Local Conflict Draft".to_string();
    reopened
        .patch_item(
            &id_a,
            LinuxItemPatch {
                base_revision: rev,
                content_inline: Some("External Update".to_string()),
                ..Default::default()
            },
            "remote",
        )
        .expect("external patch");
    assert!(matches!(
        reopened.dispatch_command(CommandId::ItemPinToggle),
        Err(LinuxCoreError::Conflict(_))
    ));
    assert_eq!(
        reopened.layout().draft.content_draft,
        "Local Conflict Draft"
    );
    assert!(reopened.layout().draft.conflict.is_some());
    assert!(
        reopened
            .get_item(&id_a)
            .expect("get a after conflict")
            .expect("a exists")
            .item
            .pinned
    );

    reopened
        .resolve_draft_conflict_as_copy("owner")
        .expect("resolve conflict");
    reopened.setup_vault("vault-pass-pin").expect("setup vault");
    let vault_folder = reopened
        .create_folder("Vault", None, true)
        .expect("vault folder");
    let secret_id = reopened
        .create_item(LinuxItemCreate {
            title: "Secret Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Secret Body".to_string()),
            folder_id: Some(vault_folder.id),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: true,
        })
        .expect("create secret")
        .item
        .id;
    reopened
        .select_item(Some(&secret_id))
        .expect("select secret");
    reopened.lock_vault().expect("lock vault");
    assert!(matches!(
        reopened.dispatch_command(CommandId::ItemPinToggle),
        Err(LinuxCoreError::VaultLocked(_))
    ));
    assert!(
        reopened
            .unlock_vault("vault-pass-pin")
            .expect("unlock vault")
    );
    assert!(
        reopened
            .dispatch_command(CommandId::ItemPinToggle)
            .expect("pin unlocked vault item")
    );
    assert!(
        reopened
            .get_item(&secret_id)
            .expect("get secret")
            .expect("secret exists")
            .item
            .pinned
    );

    reopened.set_local_pin("4321").expect("set pin");
    reopened.lock_app().expect("lock app");
    assert!(matches!(
        reopened.dispatch_command(CommandId::ItemPinToggle),
        Err(LinuxCoreError::Auth(_))
    ));
}

#[test]
fn emacs_split_commands_manage_panes_discovery_pruning_and_all_guards() {
    for (id, expected) in [
        ("emacs.split_window_below", CommandId::EmacsSplitWindowBelow),
        ("emacs.split_window_right", CommandId::EmacsSplitWindowRight),
        (
            "emacs.delete_other_windows",
            CommandId::EmacsDeleteOtherWindows,
        ),
        ("emacs.other_window", CommandId::EmacsOtherWindow),
    ] {
        assert_eq!(lookup_command(id).map(|d| d.id), Some(expected));
        assert!(
            rank_commands(id)
                .iter()
                .any(|m| m.descriptor.id == expected)
        );
    }

    let switcher = Arc::new(typica_linux_core::InMemoryImeSwitcher::ascii_only(
        "keyboard-us",
    ));
    let mut kc = KeyController::new(
        KeymapMode::Emacs,
        typica_linux_core::ImeCoordinator::new(switcher),
    );
    for (second_key, expected_cmd) in [
        (KeyCode::Char('2'), CommandId::EmacsSplitWindowBelow),
        (KeyCode::Char('3'), CommandId::EmacsSplitWindowRight),
        (KeyCode::Char('1'), CommandId::EmacsDeleteOtherWindows),
        (KeyCode::Char('o'), CommandId::EmacsOtherWindow),
    ] {
        let prefix = kc.handle_key(KeyEvent::new(
            KeyCode::Char('x'),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        ));
        assert!(prefix.consumed);
        let chord = kc.handle_key(KeyEvent::new(second_key, Modifiers::NONE));
        assert_eq!(chord.commands.len(), 1);
        assert_eq!(chord.commands[0].command, expected_cmd);
    }

    let (_dir, mut ws) = make_workspace();
    assert_eq!(ws.layout().split_orientation, SplitOrientation::None);
    assert_eq!(ws.layout().active_split_pane, 0);
    assert_eq!(ws.layout().secondary_item_id, None);
    assert!(
        !ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("other window without split")
    );
    assert!(
        !ws.dispatch_command(CommandId::EmacsDeleteOtherWindows)
            .expect("delete other windows without split")
    );

    let id_a = create_markdown(&mut ws, "Note A", "Body A", false);
    let id_b = create_markdown(&mut ws, "Note B", "Body B", false);
    ws.select_item(Some(&id_a)).expect("select a");

    assert!(
        ws.dispatch_command(CommandId::EmacsSplitWindowBelow)
            .expect("split below")
    );
    assert_eq!(ws.layout().split_orientation, SplitOrientation::Vertical);
    assert_eq!(ws.layout().active_split_pane, 0);
    assert_eq!(ws.layout().primary_item_id.as_deref(), Some(id_a.as_str()));
    assert_eq!(
        ws.layout().secondary_item_id.as_deref(),
        Some(id_a.as_str())
    );

    assert!(
        ws.dispatch_command(CommandId::EmacsSplitWindowRight)
            .expect("split right")
    );
    assert_eq!(ws.layout().split_orientation, SplitOrientation::Horizontal);
    assert_eq!(ws.layout().active_split_pane, 0);

    assert!(
        ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("switch to pane 1")
    );
    assert_eq!(ws.layout().active_split_pane, 1);

    ws.select_item(Some(&id_b)).expect("open b in pane 1");
    assert_eq!(ws.layout().primary_item_id.as_deref(), Some(id_a.as_str()));
    assert_eq!(
        ws.layout().secondary_item_id.as_deref(),
        Some(id_b.as_str())
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(id_b.as_str())
    );

    let even_other = CommandInvocation::with_count(CommandId::EmacsOtherWindow, 2);
    assert!(
        ws.dispatch_command_invocation(&even_other)
            .expect("count 2 keeps pane 1")
    );
    assert_eq!(ws.layout().active_split_pane, 1);

    assert!(
        ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("switch back to pane 0")
    );
    assert_eq!(ws.layout().active_split_pane, 0);
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(id_a.as_str())
    );

    ws.layout_mut().draft.content_draft = "Body A Dirty".to_string();
    assert!(
        ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("other window commits dirty draft")
    );
    assert_eq!(ws.layout().active_split_pane, 1);
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(id_b.as_str())
    );
    assert_eq!(
        ws.get_item(&id_a)
            .expect("get a")
            .expect("a exists")
            .item
            .content_inline
            .as_deref(),
        Some("Body A Dirty")
    );

    assert!(
        ws.dispatch_command(CommandId::EmacsDeleteOtherWindows)
            .expect("delete other windows keeps active pane 1")
    );
    assert_eq!(ws.layout().split_orientation, SplitOrientation::None);
    assert_eq!(ws.layout().active_split_pane, 0);
    assert_eq!(ws.layout().secondary_item_id, None);
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(id_b.as_str())
    );

    assert!(
        ws.dispatch_command(CommandId::EmacsSplitWindowRight)
            .expect("split right from b")
    );
    assert!(
        ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("move to pane 1")
    );
    ws.select_item(Some(&id_a)).expect("open a in pane 1");
    assert!(
        ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("back to pane 0 (b)")
    );
    ws.delete_item(&id_a, false, "owner")
        .expect("soft delete inactive pane item a");
    assert_eq!(ws.layout().split_orientation, SplitOrientation::None);
    assert_eq!(ws.layout().active_split_pane, 0);
    assert_eq!(ws.layout().secondary_item_id, None);
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(id_b.as_str())
    );

    let id_c = create_markdown(&mut ws, "Note C", "Body C", false);
    assert!(
        ws.dispatch_command(CommandId::EmacsSplitWindowBelow)
            .expect("split below from b")
    );
    assert!(
        ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("move to pane 1")
    );
    ws.select_item(Some(&id_c)).expect("open c in pane 1");
    ws.delete_item(&id_c, false, "owner")
        .expect("delete active pane item c");
    assert_eq!(ws.layout().split_orientation, SplitOrientation::None);
    assert_eq!(ws.layout().active_split_pane, 0);
    assert_eq!(ws.layout().primary_item_id, None);
    assert_eq!(ws.layout().secondary_item_id, None);
    assert_eq!(ws.layout().draft.selected_item_id, None);

    let id_d = create_markdown(&mut ws, "Note D", "Body D", false);
    ws.select_item(Some(&id_b)).expect("select b");
    ws.select_item(Some(&id_d)).expect("select d");

    ws.layout_mut().draft.content_draft = "Body D Commit Below".to_string();
    assert!(
        ws.dispatch_command(CommandId::EmacsSplitWindowBelow)
            .expect("split below commits dirty draft")
    );
    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(
        ws.get_item(&id_d)
            .expect("get d below")
            .expect("d")
            .item
            .content_inline
            .as_deref(),
        Some("Body D Commit Below")
    );

    ws.layout_mut().draft.content_draft = "Body D Commit Right".to_string();
    assert!(
        ws.dispatch_command(CommandId::EmacsSplitWindowRight)
            .expect("split right commits dirty draft")
    );
    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(
        ws.get_item(&id_d)
            .expect("get d right")
            .expect("d")
            .item
            .content_inline
            .as_deref(),
        Some("Body D Commit Right")
    );

    ws.layout_mut().draft.content_draft = "Body D Commit Delete Others".to_string();
    assert!(
        ws.dispatch_command(CommandId::EmacsDeleteOtherWindows)
            .expect("delete other windows commits dirty draft")
    );
    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(
        ws.get_item(&id_d)
            .expect("get d delete others")
            .expect("d")
            .item
            .content_inline
            .as_deref(),
        Some("Body D Commit Delete Others")
    );

    for cmd in [
        CommandId::EmacsSplitWindowBelow,
        CommandId::EmacsSplitWindowRight,
        CommandId::EmacsOtherWindow,
        CommandId::EmacsDeleteOtherWindows,
    ] {
        ws.select_item(Some(&id_d)).expect("select d");
        if matches!(
            cmd,
            CommandId::EmacsOtherWindow | CommandId::EmacsDeleteOtherWindows
        ) {
            ws.dispatch_command(CommandId::EmacsSplitWindowRight)
                .expect("prepare split");
        }
        let latest_rev = ws.get_item(&id_d).expect("get d").expect("d").item.revision;
        ws.layout_mut().draft.content_draft = format!("Dirty conflict before {cmd:?}");
        ws.patch_item(
            &id_d,
            LinuxItemPatch {
                base_revision: latest_rev,
                content_inline: Some(format!("Remote update before {cmd:?}")),
                ..Default::default()
            },
            "remote",
        )
        .expect("remote update");
        assert!(matches!(
            ws.dispatch_command(cmd),
            Err(LinuxCoreError::Conflict(_))
        ));
        assert_eq!(
            ws.layout().draft.content_draft,
            format!("Dirty conflict before {cmd:?}")
        );
        ws.resolve_draft_conflict_as_copy("owner")
            .expect("clear conflict");
        let _ = ws.dispatch_command(CommandId::EmacsDeleteOtherWindows);
    }

    ws.setup_vault("vault-pass-split").expect("setup vault");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");
    let secret_id = ws
        .create_item(LinuxItemCreate {
            title: "Secret Split".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Vault Body".to_string()),
            folder_id: Some(vault_folder.id),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: true,
        })
        .expect("create secret")
        .item
        .id;

    ws.select_item(Some(&id_b)).expect("select b");
    assert!(
        ws.dispatch_command(CommandId::EmacsSplitWindowRight)
            .expect("split b")
    );
    assert!(
        ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("pane 1")
    );
    ws.select_item(Some(&secret_id))
        .expect("open secret in pane 1");
    assert!(
        ws.dispatch_command(CommandId::EmacsOtherWindow)
            .expect("back to b")
    );
    assert_eq!(ws.layout().split_orientation, SplitOrientation::Horizontal);
    assert_eq!(
        ws.layout().secondary_item_id.as_deref(),
        Some(secret_id.as_str())
    );

    ws.lock_vault().expect("lock vault reconciles secret pane");
    assert_eq!(ws.layout().split_orientation, SplitOrientation::None);
    assert_eq!(ws.layout().active_split_pane, 0);
    assert_eq!(ws.layout().secondary_item_id, None);
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(id_b.as_str())
    );

    ws.select_item(Some(&secret_id))
        .expect("select locked secret");
    assert!(ws.layout().draft.locked);
    for cmd in [
        CommandId::EmacsSplitWindowBelow,
        CommandId::EmacsSplitWindowRight,
        CommandId::EmacsOtherWindow,
        CommandId::EmacsDeleteOtherWindows,
    ] {
        assert!(matches!(
            ws.dispatch_command(cmd),
            Err(LinuxCoreError::VaultLocked(_))
        ));
    }

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    for cmd in [
        CommandId::EmacsSplitWindowBelow,
        CommandId::EmacsSplitWindowRight,
        CommandId::EmacsOtherWindow,
        CommandId::EmacsDeleteOtherWindows,
    ] {
        assert!(matches!(
            ws.dispatch_command(cmd),
            Err(LinuxCoreError::Auth(_))
        ));
    }
}

#[test]
fn split_commands_commit_dirty_title_and_invalidate_search_when_active_item_unchanged() {
    let (_dir, mut ws) = make_workspace();
    let item_id = create_markdown(&mut ws, "Alpha Old Title", "split_old_token body", false);
    ws.select_item(Some(&item_id)).expect("select item");

    for (cmd, next_title, next_token) in [
        (
            CommandId::EmacsSplitWindowBelow,
            "Alpha Below Title",
            "split_below_token",
        ),
        (
            CommandId::EmacsOtherWindow,
            "Alpha Other Title",
            "split_other_token",
        ),
        (
            CommandId::EmacsSplitWindowRight,
            "Alpha Right Title",
            "split_right_token",
        ),
        (
            CommandId::EmacsDeleteOtherWindows,
            "Alpha Single Title",
            "split_single_token",
        ),
    ] {
        let search_before = ws
            .search_with_mode("Alpha", SearchMode::Local, None, None, 20, 0)
            .expect("search before split");
        assert_eq!(search_before.hits.len(), 1);
        assert!(
            ws.search_state()
                .matches_active_results("Alpha", None, None)
        );

        let prev_rev = ws.layout().draft.base_revision.expect("base revision");
        ws.layout_mut().draft.title_draft = next_title.to_string();
        ws.layout_mut().draft.content_draft = format!("{next_token} body");
        assert!(ws.layout().draft.is_dirty());

        assert!(ws.dispatch_command(cmd).expect("split command succeeds"));
        assert_eq!(
            ws.layout().draft.selected_item_id.as_deref(),
            Some(item_id.as_str())
        );
        assert!(!ws.layout().draft.is_dirty());
        assert_eq!(ws.layout().draft.base_revision, Some(prev_rev + 1));

        let item_row = ws
            .items()
            .iter()
            .find(|row| row.id == item_id)
            .expect("item row");
        assert_eq!(item_row.title, next_title);
        assert_eq!(item_row.revision, prev_rev + 1);
        assert!(
            !ws.search_state()
                .matches_active_results("Alpha", None, None)
        );

        let token_hits = ws
            .search_with_mode(next_token, SearchMode::Local, None, None, 20, 0)
            .expect("search new token");
        assert_eq!(token_hits.hits.len(), 1);
    }
}
