use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;
use typica_crypto::{derive_vault_master_key, encrypt_inline_item};
use typica_linux_core::{
    EndpointValidator, HtmlSanitizer, HtmlViewerModel, InMemoryKeyring, JsonTreeModel,
    JsonlFilterOperator, JsonlTableModel, LinkViewerModel, LinuxCoreError, LinuxWorkspaceState,
    MarkdownDecoratorPlan, MarkdownTagKind, PinRateLimitPolicy, SecretKeyring, ThemeStudioDraft,
    XmlTreeModel, generate_gtk_css,
};
use typica_model::{
    AiIndexStatus, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, ItemCreate, ItemKind,
};
use typica_storage::Storage;
use typica_theme::light_preset;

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
fn markdown_tag_mapping_and_preedit_isolation_work() {
    let src = "# Heading One\nSome **bold** and *italic* `code` with [[note-1|Alias]]\n";
    let cursor_utf8 = 0;
    let plan = MarkdownDecoratorPlan::build(src, cursor_utf8, cursor_utf8, None, &light_preset());

    assert!(
        plan.tags
            .iter()
            .any(|t| t.kind == MarkdownTagKind::Heading(1))
    );
    assert!(plan.tags.iter().any(|t| t.kind == MarkdownTagKind::Bold));
    assert!(plan.tags.iter().any(|t| t.kind == MarkdownTagKind::Italic));
    assert!(
        plan.tags
            .iter()
            .any(|t| t.kind == MarkdownTagKind::InlineCode)
    );
    assert!(plan.tags.iter().any(|t| t.kind == MarkdownTagKind::Link));

    let line0_syntax_muted = plan
        .tags
        .iter()
        .filter(|t| t.kind == MarkdownTagKind::SyntaxMuted)
        .any(|t| t.utf8_start == 0 && t.utf8_end == 2);
    assert!(!line0_syntax_muted);

    let line1_syntax_muted = plan
        .tags
        .iter()
        .filter(|t| t.kind == MarkdownTagKind::SyntaxMuted)
        .any(|t| &src[t.utf8_start..t.utf8_end] == "**");
    assert!(line1_syntax_muted);

    let active_preedit_plan = MarkdownDecoratorPlan::build(
        src,
        cursor_utf8,
        cursor_utf8,
        Some((14, 22)),
        &light_preset(),
    );
    assert!(active_preedit_plan.suspended_for_preedit);
    assert!(active_preedit_plan.tags.is_empty());
}

#[test]
fn markdown_cjk_latin_auto_spacing_boundaries_are_detected() {
    let src = "使用GTK4渲染中文";
    let plan = MarkdownDecoratorPlan::build(src, 0, 0, None, &light_preset());
    let boundaries: Vec<(usize, usize)> = plan
        .tags
        .iter()
        .filter(|t| t.kind == MarkdownTagKind::CjkLatinSpacing)
        .map(|t| (t.utf8_start, t.utf8_end))
        .collect();
    assert_eq!(boundaries.len(), 2);
}

#[test]
fn json_xml_jsonl_html_and_link_viewer_models_work() {
    let json_src = r#"{"name":"Typica","meta":{"count":2},"items":["a","b"]}"#;
    let mut json_model = JsonTreeModel::default();
    json_model.load(json_src);
    assert!(json_model.is_valid);
    assert_eq!(json_model.roots.len(), 1);
    assert_eq!(json_model.roots[0].children.len(), 3);
    json_model.jsonpath_query = "$.meta.count".to_string();
    json_model.evaluate_query(json_src);
    assert_eq!(json_model.jsonpath_result.trim(), "2");

    let xml_src = r#"<root env="prod"><item id="1">Hello</item></root>"#;
    let mut xml_model = XmlTreeModel::default();
    xml_model.load(xml_src, "application/xml");
    assert!(xml_model.parse_error.is_none());
    assert_eq!(
        xml_model.root.as_ref().map(|r| r.tag.as_str()),
        Some("root")
    );
    xml_model.xpath_query = "//item[@id='1']/text()".to_string();
    xml_model.evaluate_xpath(xml_src);
    assert_eq!(xml_model.xpath_results, vec!["Hello".to_string()]);

    let mut jsonl_src = String::new();
    for i in 0..120 {
        jsonl_src.push_str(&format!(
            "{{\"id\":{},\"kind\":\"{}\"}}\n",
            i,
            if i % 2 == 0 { "even" } else { "odd" }
        ));
    }
    let mut jsonl_model = JsonlTableModel::new(25);
    jsonl_model.load_inline(&jsonl_src);
    assert_eq!(jsonl_model.total_rows, 120);
    assert_eq!(jsonl_model.rows.len(), 25);
    jsonl_model.next_page();
    assert_eq!(jsonl_model.offset, 25);
    assert_eq!(
        jsonl_model.rows[0].cells.get("id").map(String::as_str),
        Some("25")
    );
    jsonl_model.apply_filter("kind", JsonlFilterOperator::Eq, "even", &[]);
    assert_eq!(jsonl_model.matched_rows, 60);

    let dirty_html = "<h1>Title</h1><script>alert(1)</script><p onclick=\"evil()\">Safe <a href=\"javascript:bad()\">bad</a> and <a href=\"https://example.com\">ok</a></p><iframe src=\"https://evil.com\"></iframe>";
    let sanitized = HtmlSanitizer::sanitize(dirty_html);
    assert!(!sanitized.sanitized_html.contains("<script"));
    assert!(!sanitized.sanitized_html.contains("onclick"));
    assert!(!sanitized.sanitized_html.contains("javascript:"));
    assert!(!sanitized.sanitized_html.contains("<iframe"));
    assert!(sanitized.sanitized_html.contains("https://example.com"));
    assert!(sanitized.stripped_elements >= 2);
    let mut html_model = HtmlViewerModel::default();
    html_model.load(dirty_html);
    assert!(html_model.plain_preview.contains("Title"));
    assert!(!html_model.plain_preview.contains("alert(1)"));

    let mut link_model = LinkViewerModel::default();
    link_model.load(
        "{\"url\":\"https://typica.example/doc\",\"site_name\":\"Typica Docs\",\"notes\":\"See [[abc123|Ref]]\",\"snapshot_markdown\":\"## Reader\\nBody\"}",
        &["docs".to_string()],
    );
    assert_eq!(
        link_model.openable_url().as_deref(),
        Some("https://typica.example/doc")
    );
    assert!(link_model.has_offline_snapshot());
    assert_eq!(link_model.extracted_links.len(), 1);
}

#[test]
fn https_non_loopback_endpoint_validation_is_enforced() {
    assert!(EndpointValidator::normalize("https://notes.example.com/").is_ok());
    assert!(EndpointValidator::normalize("http://localhost:8787").is_ok());
    assert!(EndpointValidator::normalize("http://127.0.0.1:8787/").is_ok());
    assert!(EndpointValidator::normalize("http://[::1]:8787").is_ok());

    assert!(EndpointValidator::normalize("http://notes.example.com").is_err());
    assert!(EndpointValidator::normalize("http://192.168.1.10:8787").is_err());
    assert!(EndpointValidator::normalize("ftp://notes.example.com").is_err());
    assert!(EndpointValidator::normalize("not a url").is_err());

    let (_dir, ws) = make_workspace();
    let err = ws.configure_sync("http://remote.example.com", Some("tok".to_string()));
    assert!(matches!(err, Err(LinuxCoreError::InvalidInput(_))));
    assert!(
        ws.configure_sync("https://remote.example.com/", Some("tok".to_string()))
            .is_ok()
    );
    assert!(ws.configure_sync("http://127.0.0.1:8787", None).is_ok());
}

#[test]
fn persisted_pin_rate_limiting_and_lockout_survive_reopen() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());

    {
        let mut ws =
            LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring.clone())
                .expect("open");
        ws.set_local_pin("4242").expect("set pin");
        ws.lock_app().expect("lock app");
        assert!(ws.is_app_locked());

        for attempt in 1..PinRateLimitPolicy::MAX_UNTHROTTLED_ATTEMPTS {
            let ok = ws.unlock_app_with_pin("0000").expect("attempt");
            assert!(!ok);
            assert_eq!(ws.pin_failed_attempts(), attempt);
            assert_eq!(ws.pin_lockout_remaining_seconds(), 0);
        }

        let trigger = ws.unlock_app_with_pin("0000").expect("5th wrong attempt");
        assert!(!trigger);
        assert_eq!(
            ws.pin_failed_attempts(),
            PinRateLimitPolicy::MAX_UNTHROTTLED_ATTEMPTS
        );
        assert!(ws.pin_lockout_remaining_seconds() > 0);
    }

    let mut reopened =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("reopen");
    let snapshot = reopened.bootstrap_cold_start(20).expect("cold start");
    assert!(snapshot.pin_configured);
    assert!(reopened.is_app_locked());
    assert_eq!(
        reopened.pin_failed_attempts(),
        PinRateLimitPolicy::MAX_UNTHROTTLED_ATTEMPTS
    );
    assert!(reopened.pin_lockout_remaining_seconds() > 0);

    let blocked = reopened.unlock_app_with_pin("4242");
    assert!(matches!(blocked, Err(LinuxCoreError::Auth(_))));
}

#[test]
fn vault_recovery_key_and_theme_studio_config_sync_work() {
    let (_dir, mut ws) = make_workspace();
    let setup = ws
        .setup_vault_with_recovery("initial-passphrase-99")
        .expect("setup vault with recovery");
    assert_eq!(setup.recovery_words.len(), 24);
    assert!(!setup.recovery_base32_grouped.is_empty());

    let secret = ws
        .create_item(typica_linux_core::LinuxItemCreate {
            title: "Recovered Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Vault recovery payload".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create vault note");
    ws.lock_vault().expect("lock vault");
    assert!(!ws.is_vault_unlocked());

    let mnemonic = setup.recovery_words.join(" ");
    ws.recover_vault_with_recovery_key(&mnemonic, "rotated-passphrase-100")
        .expect("recover vault");
    assert!(ws.is_vault_unlocked());
    let loaded = ws
        .get_item(&secret.item.id)
        .expect("get item")
        .expect("exists");
    assert_eq!(loaded.item.title, "Recovered Note");

    ws.lock_vault().expect("lock again");
    assert!(!ws.unlock_vault("initial-passphrase-99").expect("old fails"));
    assert!(
        ws.unlock_vault("rotated-passphrase-100")
            .expect("new works")
    );

    let mut draft = ThemeStudioDraft::from_resolved(&light_preset());
    draft.id = "studio-paper".to_string();
    draft.name = "Studio Paper".to_string();
    draft.typography.font_size = 19.0;
    draft.typography.line_height_multiple = 1.65;
    draft.typography.paragraph_spacing = 12.0;
    draft.typography.max_line_width_chars = 68;
    draft.typography.cjk_latin_auto_spacing = true;

    let saved_theme = ws
        .save_custom_theme_draft(&draft, true)
        .expect("save custom theme");
    assert_eq!(saved_theme.id, "studio-paper");
    let css = generate_gtk_css(&saved_theme);
    assert!(css.contains("font-size: 19.0pt;"));
    assert!(css.contains("line-height: 1.65;"));
    assert!(ws.list_custom_themes().expect("list custom").len() == 1);
}

#[test]
fn vault_recovery_rekeys_encrypted_conflict_copy_with_own_aad() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");

    let setup = ws
        .setup_vault_with_recovery("initial-passphrase-99")
        .expect("setup vault");
    let orig = ws
        .create_item(typica_linux_core::LinuxItemCreate {
            title: "Original Vault Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Original secret body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create orig");
    ws.lock_vault().expect("lock vault");

    let old_vmk = derive_vault_master_key("initial-passphrase-99", &setup.vault_kdf_salt)
        .expect("derive old vmk");
    let enc_conflict = encrypt_inline_item(
        &old_vmk,
        "vk_1",
        &orig.item.id,
        "Conflict Copy Title",
        Some("Conflict Copy Body Payload"),
    )
    .expect("encrypt conflict copy");
    let mut conflict_meta = enc_conflict.encryption_meta.clone();
    conflict_meta.source_item_id = Some(orig.item.id.clone());
    let conflict_id = "01JCONFLICTCOPY00000000001".to_string();

    let storage = Storage::open(&db_path).expect("open storage");
    storage
        .create_item(
            ItemCreate {
                id: Some(conflict_id.clone()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc_conflict.content_inline,
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: Some(json!({ "conflict_of": orig.item.id })),
                extracted_text: None,
                folder_id: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_meta).expect("meta json")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            1000,
        )
        .expect("insert conflict copy");

    let mnemonic = setup.recovery_words.join(" ");
    ws.recover_vault_with_recovery_key(&mnemonic, "rotated-passphrase-100")
        .expect("recover vault");

    let recovered_conflict = ws
        .get_item(&conflict_id)
        .expect("get conflict item")
        .expect("conflict exists");
    assert_eq!(recovered_conflict.item.title, "Conflict Copy Title");
    assert_eq!(
        recovered_conflict.item.content_inline.as_deref(),
        Some("Conflict Copy Body Payload")
    );
    assert!(!recovered_conflict.decryption_locked);

    let stored_conflict = storage
        .get_item(&conflict_id)
        .expect("get stored conflict")
        .expect("stored exists");
    assert!(
        stored_conflict
            .encryption_meta
            .as_ref()
            .and_then(|v| v.get("source_item_id"))
            .is_none()
    );

    ws.lock_vault().expect("lock vault");
    assert!(
        ws.unlock_vault("rotated-passphrase-100")
            .expect("unlock with rotated passphrase")
    );
    let after_reunlock = ws
        .get_item(&conflict_id)
        .expect("get after reunlock")
        .expect("exists after reunlock");
    assert_eq!(after_reunlock.item.title, "Conflict Copy Title");
    assert_eq!(
        after_reunlock.item.content_inline.as_deref(),
        Some("Conflict Copy Body Payload")
    );
}
