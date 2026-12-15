use typica_crypto::{
    CryptoError, EncryptedPayload, ItemDek, KEY_LEN, KdfParams, RecoveryKey, VaultMasterKey,
    XNONCE_LEN, create_vault_key_check, decrypt_conflict_copy_inline_item, decrypt_inline_item,
    decrypt_item_blob, decrypt_item_bytes, decrypt_item_text, derive_vault_master_key,
    encrypt_inline_item, encrypt_item_blob, encrypt_item_bytes, encrypt_item_text,
    generate_vault_salt, generate_vault_salt_with_params, hash_pin, hash_pin_with_params,
    parse_vault_salt, rekey_conflict_copy_inline_item, setup_vault_credentials,
    unwrap_conflict_copy_dek, unwrap_dek, unwrap_vmk_with_recovery_key, verify_pin,
    verify_vault_key_check, wrap_dek, wrap_vmk_with_recovery_key,
};

fn fast_params() -> KdfParams {
    KdfParams::new(1024, 1, 1).unwrap()
}

#[test]
fn kdf_params_validation() {
    assert!(KdfParams::new(4, 1, 1).is_err());
    assert!(KdfParams::new(1024, 0, 1).is_err());
    assert!(KdfParams::new(1024, 1, 0).is_err());
    assert!(KdfParams::new(16, 1, 4).is_err());
    let default = KdfParams::default();
    assert_eq!(default.m_cost_kib, 65_536);
    assert_eq!(default.t_cost, 3);
    assert_eq!(default.p_cost, 1);
}

#[test]
fn argon2id_vmk_derivation_is_deterministic_and_salt_sensitive() {
    let salt_a = generate_vault_salt_with_params(fast_params()).unwrap();
    let salt_b = generate_vault_salt_with_params(fast_params()).unwrap();
    assert_ne!(salt_a, salt_b);
    assert!(salt_a.starts_with("$argon2id$v=19$"));
    assert!((16..=512).contains(&salt_a.len()));

    let (parsed_params, raw_salt) = parse_vault_salt(&salt_a).unwrap();
    assert_eq!(parsed_params, fast_params());
    assert_eq!(raw_salt.len(), 16);

    let vmk_1 = derive_vault_master_key("correct horse battery staple", &salt_a).unwrap();
    let vmk_2 = derive_vault_master_key("correct horse battery staple", &salt_a).unwrap();
    let vmk_diff_pass = derive_vault_master_key("wrong horse battery staple", &salt_a).unwrap();
    let vmk_diff_salt = derive_vault_master_key("correct horse battery staple", &salt_b).unwrap();

    assert_eq!(vmk_1, vmk_2);
    assert_ne!(vmk_1, vmk_diff_pass);
    assert_ne!(vmk_1, vmk_diff_salt);
    assert_eq!(format!("{vmk_1:?}"), "VaultMasterKey([REDACTED])");

    assert!(derive_vault_master_key("pw", "not-a-salt").is_err());
    assert!(
        derive_vault_master_key("pw", "$argon2i$v=19$m=1024,t=1,p=1$AAAAAAAAAAAAAAAAAAAAAA")
            .is_err()
    );
    assert!(derive_vault_master_key("pw", "$argon2id$v=19$m=1024,t=1,p=1$AAAA").is_err());
}

#[test]
fn argon2id_vmk_production_default_params_work() {
    let salt = generate_vault_salt().unwrap();
    let vmk = derive_vault_master_key("vault-passphrase", &salt).unwrap();
    assert_eq!(vmk.as_bytes().len(), KEY_LEN);
    let pin_hash = hash_pin("135790").unwrap();
    assert!(verify_pin("135790", &pin_hash).unwrap());
    assert!(!verify_pin("246801", &pin_hash).unwrap());
}

#[test]
fn local_pin_argon2id_hash_and_verify() {
    assert!(hash_pin_with_params("", fast_params()).is_err());

    let hash1 = hash_pin_with_params("2580", fast_params()).unwrap();
    let hash2 = hash_pin_with_params("2580", fast_params()).unwrap();
    assert_ne!(hash1, hash2);
    assert!(hash1.starts_with("$argon2id$"));

    assert!(verify_pin("2580", &hash1).unwrap());
    assert!(verify_pin("2580", &hash2).unwrap());
    assert!(!verify_pin("0000", &hash1).unwrap());
    assert!(!verify_pin("", &hash1).unwrap());

    assert!(verify_pin("2580", "not-a-phc-hash").is_err());
    let non_argon2id = hash1.replacen("$argon2id$", "$argon2i$", 1);
    assert!(verify_pin("2580", &non_argon2id).is_err());
}

#[test]
fn vault_key_check_token_verifies_passphrase_and_rejects_wrong_or_tampered() {
    let salt = generate_vault_salt_with_params(fast_params()).unwrap();
    let vmk_good = derive_vault_master_key("my-secret-passphrase", &salt).unwrap();
    let vmk_bad = derive_vault_master_key("not-my-passphrase", &salt).unwrap();

    let token = create_vault_key_check(&vmk_good).unwrap();
    let token2 = create_vault_key_check(&vmk_good).unwrap();
    assert_ne!(token, token2);
    assert!((16..=2048).contains(&token.len()));

    assert!(verify_vault_key_check(&vmk_good, &token).unwrap());
    assert!(!verify_vault_key_check(&vmk_bad, &token).unwrap());

    let mut tampered_bytes = token.as_bytes().to_vec();
    let last = tampered_bytes.len() - 1;
    tampered_bytes[last] = if tampered_bytes[last] == b'A' {
        b'B'
    } else {
        b'A'
    };
    let tampered = String::from_utf8(tampered_bytes).unwrap();
    assert!(!matches!(
        verify_vault_key_check(&vmk_good, &tampered),
        Ok(true)
    ));

    assert!(matches!(
        verify_vault_key_check(&vmk_good, "bad-format"),
        Err(CryptoError::InvalidKeyCheckToken)
    ));
}

#[test]
fn dek_generation_and_xchacha20_poly1305_item_encryption_aad_and_tamper() {
    let dek1 = ItemDek::generate().unwrap();
    let dek2 = ItemDek::generate().unwrap();
    assert_ne!(dek1, dek2);
    assert_ne!(dek1.as_bytes(), &[0u8; KEY_LEN]);
    assert_eq!(format!("{dek1:?}"), "ItemDek([REDACTED])");

    let item_id = "01JITEM0000000000000000001";
    let plaintext = "Confidential note with 中文 and 🔐";

    let enc_a = encrypt_item_text(&dek1, item_id, plaintext).unwrap();
    let enc_b = encrypt_item_text(&dek1, item_id, plaintext).unwrap();
    assert_ne!(enc_a.nonce, enc_b.nonce);
    assert_ne!(enc_a.ciphertext, enc_b.ciphertext);
    assert_eq!(enc_a.nonce.len(), XNONCE_LEN);

    let decrypted = decrypt_item_text(&dek1, item_id, &enc_a).unwrap();
    assert_eq!(decrypted, plaintext);

    assert_eq!(
        decrypt_item_text(&dek1, "01JITEM0000000000000000002", &enc_a),
        Err(CryptoError::DecryptionFailed)
    );
    assert_eq!(
        decrypt_item_text(&dek2, item_id, &enc_a),
        Err(CryptoError::DecryptionFailed)
    );

    let mut tampered_ct = enc_a.clone();
    tampered_ct.ciphertext[0] ^= 0x01;
    assert_eq!(
        decrypt_item_text(&dek1, item_id, &tampered_ct),
        Err(CryptoError::DecryptionFailed)
    );

    let mut tampered_tag = enc_a.clone();
    let tag_idx = tampered_tag.ciphertext.len() - 1;
    tampered_tag.ciphertext[tag_idx] ^= 0x80;
    assert_eq!(
        decrypt_item_text(&dek1, item_id, &tampered_tag),
        Err(CryptoError::DecryptionFailed)
    );

    let mut tampered_nonce = enc_a.clone();
    tampered_nonce.nonce[0] ^= 0x01;
    assert_eq!(
        decrypt_item_text(&dek1, item_id, &tampered_nonce),
        Err(CryptoError::DecryptionFailed)
    );

    let empty_enc = encrypt_item_bytes(&dek1, item_id, b"").unwrap();
    assert_eq!(decrypt_item_bytes(&dek1, item_id, &empty_enc).unwrap(), b"");

    let blob_data = vec![0u8, 1, 2, 3, 254, 255];
    let encrypted_blob = encrypt_item_blob(&dek1, item_id, &blob_data).unwrap();
    assert_eq!(
        decrypt_item_blob(&dek1, item_id, &encrypted_blob).unwrap(),
        blob_data
    );
    assert_eq!(
        decrypt_item_blob(&dek1, "other-item", &encrypted_blob),
        Err(CryptoError::DecryptionFailed)
    );
    assert!(decrypt_item_blob(&dek1, item_id, &[0u8; 10]).is_err());
}

#[test]
fn dek_wrapping_unwrapping_binds_to_vmk_and_item_id() {
    let vmk = VaultMasterKey::from_bytes([7u8; KEY_LEN]);
    let other_vmk = VaultMasterKey::from_bytes([8u8; KEY_LEN]);
    let dek = ItemDek::generate().unwrap();
    let item_id = "01JITEM_WRAP_TEST";

    let wrapped = wrap_dek(&vmk, &dek, item_id).unwrap();
    let unwrapped = unwrap_dek(&vmk, &wrapped, item_id).unwrap();
    assert_eq!(unwrapped, dek);

    assert_eq!(
        unwrap_dek(&vmk, &wrapped, "01JITEM_OTHER"),
        Err(CryptoError::DecryptionFailed)
    );
    assert_eq!(
        unwrap_dek(&other_vmk, &wrapped, item_id),
        Err(CryptoError::DecryptionFailed)
    );

    let mut tampered = wrapped.as_bytes().to_vec();
    let pos = tampered.len() - 2;
    tampered[pos] = if tampered[pos] == b'a' { b'b' } else { b'a' };
    let tampered_str = String::from_utf8(tampered).unwrap();
    assert!(unwrap_dek(&vmk, &tampered_str, item_id).is_err());
}

#[test]
fn recovery_key_24_words_and_base32_encode_decode_and_vmk_recovery() {
    let rk = RecoveryKey::generate().unwrap();
    assert_eq!(format!("{rk:?}"), "RecoveryKey([REDACTED])");

    let words = rk.to_words().unwrap();
    assert_eq!(words.len(), 24);
    let mnemonic = rk.to_mnemonic().unwrap();
    let decoded_from_mnemonic = RecoveryKey::from_mnemonic(&mnemonic).unwrap();
    assert_eq!(decoded_from_mnemonic, rk);

    let messy_mnemonic = format!("  {}  ", mnemonic.to_ascii_uppercase().replace(' ', "   "));
    assert_eq!(RecoveryKey::from_mnemonic(&messy_mnemonic).unwrap(), rk);

    let decoded_from_words = RecoveryKey::from_words(&words).unwrap();
    assert_eq!(decoded_from_words, rk);

    let mut bad_checksum_words = words.clone();
    bad_checksum_words[0] = if bad_checksum_words[0] == "abandon" {
        "ability"
    } else {
        "abandon"
    };
    assert!(RecoveryKey::from_words(&bad_checksum_words).is_err());
    assert!(RecoveryKey::from_words(&words[..23]).is_err());
    assert!(RecoveryKey::from_mnemonic("notvalidword abandon abandon").is_err());

    let base32 = rk.to_base32();
    assert_eq!(base32.len(), 52);
    assert_eq!(RecoveryKey::from_base32(&base32).unwrap(), rk);

    let grouped = rk.to_base32_grouped();
    assert!(grouped.contains('-'));
    assert_eq!(
        RecoveryKey::from_base32(&grouped.to_ascii_lowercase()).unwrap(),
        rk
    );
    assert!(RecoveryKey::from_base32("INVALID!BASE32").is_err());
    assert!(RecoveryKey::from_base32("AAAA").is_err());

    let bundle = setup_vault_credentials("top-secret-vault-pw", fast_params()).unwrap();
    assert!(verify_vault_key_check(&bundle.vmk, &bundle.vault_key_check).unwrap());

    let recovered_rk =
        RecoveryKey::from_mnemonic(&bundle.recovery_key.to_mnemonic().unwrap()).unwrap();
    let recovered_vmk =
        unwrap_vmk_with_recovery_key(&recovered_rk, &bundle.wrapped_vmk_by_recovery).unwrap();
    assert_eq!(recovered_vmk, bundle.vmk);

    let wrong_rk = RecoveryKey::generate().unwrap();
    assert_eq!(
        unwrap_vmk_with_recovery_key(&wrong_rk, &bundle.wrapped_vmk_by_recovery),
        Err(CryptoError::DecryptionFailed)
    );

    let wrapped_again = wrap_vmk_with_recovery_key(&rk, &bundle.vmk).unwrap();
    assert_eq!(
        unwrap_vmk_with_recovery_key(&rk, &wrapped_again).unwrap(),
        bundle.vmk
    );
}

#[test]
fn inline_item_envelope_encrypt_decrypt_round_trip_and_tamper() {
    let bundle = setup_vault_credentials("vault-pw", fast_params()).unwrap();
    let item_id = "01JVAULTITEM00000000000001";
    let title = "Secret Journal 私密日记";
    let content = "Line 1\nLine 2\n";

    let encrypted =
        encrypt_inline_item(&bundle.vmk, "vmk_v1", item_id, title, Some(content)).unwrap();
    assert_eq!(encrypted.encryption_meta.version, "e2ee_v1");
    assert_eq!(encrypted.encryption_meta.key_id, "vmk_v1");
    assert!(encrypted.content_inline.is_some());
    assert!(encrypted.encryption_meta.nonce.is_some());
    assert!(encrypted.encryption_meta.encrypted_title.is_some());
    assert_eq!(encrypted.encryption_meta.source_item_id, None);

    let meta_json = serde_json::to_value(&encrypted.encryption_meta).unwrap();
    assert!(meta_json.get("source_item_id").is_none());
    let meta_back: typica_crypto::EncryptionMeta = serde_json::from_value(meta_json).unwrap();

    let decrypted = decrypt_inline_item(
        &bundle.vmk,
        item_id,
        encrypted.content_inline.as_deref(),
        &meta_back,
    )
    .unwrap();
    assert_eq!(decrypted.title, title);
    assert_eq!(decrypted.content_inline.as_deref(), Some(content));

    assert!(
        decrypt_inline_item(
            &bundle.vmk,
            "01JVAULTITEM00000000000002",
            encrypted.content_inline.as_deref(),
            &meta_back,
        )
        .is_err()
    );

    let wrong_vmk = derive_vault_master_key("wrong-pw", &bundle.vault_kdf_salt).unwrap();
    assert!(
        decrypt_inline_item(
            &wrong_vmk,
            item_id,
            encrypted.content_inline.as_deref(),
            &meta_back,
        )
        .is_err()
    );

    let encrypted_empty = encrypt_inline_item(&bundle.vmk, "vmk_v1", item_id, title, None).unwrap();
    assert!(encrypted_empty.content_inline.is_none());
    assert!(encrypted_empty.encryption_meta.nonce.is_none());
    let decrypted_empty =
        decrypt_inline_item(&bundle.vmk, item_id, None, &encrypted_empty.encryption_meta).unwrap();
    assert_eq!(decrypted_empty.title, title);
    assert_eq!(decrypted_empty.content_inline, None);

    let mut bad_version_meta = meta_back.clone();
    bad_version_meta.version = "e2ee_v2".to_string();
    assert!(
        decrypt_inline_item(
            &bundle.vmk,
            item_id,
            encrypted.content_inline.as_deref(),
            &bad_version_meta,
        )
        .is_err()
    );

    let mut tampered_content = encrypted.content_inline.clone().unwrap();
    let replacement = if tampered_content.starts_with('A') {
        "B"
    } else {
        "A"
    };
    tampered_content.replace_range(0..1, replacement);
    assert!(
        decrypt_inline_item(&bundle.vmk, item_id, Some(&tampered_content), &meta_back).is_err()
    );

    assert!(decrypt_inline_item(&bundle.vmk, item_id, None, &meta_back).is_err());
    assert!(
        decrypt_inline_item(
            &bundle.vmk,
            "",
            encrypted.content_inline.as_deref(),
            &meta_back,
        )
        .is_err()
    );

    let payload_b64 = enc_payload_roundtrip_helper();
    assert!(EncryptedPayload::from_base64(&payload_b64).is_ok());
    assert!(EncryptedPayload::from_base64("not-valid!").is_err());
    assert!(EncryptedPayload::from_combined_bytes(&[0u8; 39]).is_err());
}

fn enc_payload_roundtrip_helper() -> String {
    let dek = ItemDek::generate().unwrap();
    let p = encrypt_item_text(&dek, "item_helper", "hello").unwrap();
    let combined = p.to_combined_bytes();
    assert_eq!(EncryptedPayload::from_combined_bytes(&combined).unwrap(), p);
    let b64 = p.to_base64();
    assert_eq!(EncryptedPayload::from_base64(&b64).unwrap(), p);
    b64
}

#[test]
fn conflict_copy_inline_item_decrypt_and_rekey() {
    let bundle = setup_vault_credentials("vault-conflict-pw", fast_params()).unwrap();
    let orig_id = "01JVAULTITEM00000000000010";
    let conflict_id = "01JVAULTCONFLICT0000000020";
    let title = "Conflicted Secret 秘密";
    let content = "Offline secret edit body";

    let encrypted =
        encrypt_inline_item(&bundle.vmk, "vmk_v1", orig_id, title, Some(content)).unwrap();
    assert_eq!(encrypted.encryption_meta.source_item_id, None);

    let mut conflict_meta = encrypted.encryption_meta.clone();
    conflict_meta.source_item_id = Some(orig_id.to_owned());

    let conflict_meta_json = serde_json::to_value(&conflict_meta).unwrap();
    assert_eq!(
        conflict_meta_json
            .get("source_item_id")
            .and_then(|v| v.as_str()),
        Some(orig_id)
    );
    let conflict_meta: typica_crypto::EncryptionMeta =
        serde_json::from_value(conflict_meta_json).unwrap();

    assert_eq!(
        decrypt_inline_item(
            &bundle.vmk,
            conflict_id,
            encrypted.content_inline.as_deref(),
            &conflict_meta,
        ),
        Err(CryptoError::InvalidCiphertext)
    );

    let orig_dek =
        unwrap_dek(&bundle.vmk, &encrypted.encryption_meta.wrapped_dek, orig_id).unwrap();
    assert_eq!(
        unwrap_conflict_copy_dek(&bundle.vmk, conflict_id, orig_id, &conflict_meta).unwrap(),
        orig_dek
    );
    assert_eq!(
        unwrap_conflict_copy_dek(&bundle.vmk, orig_id, orig_id, &conflict_meta),
        Err(CryptoError::InvalidItemId)
    );
    assert_eq!(
        unwrap_conflict_copy_dek(
            &bundle.vmk,
            conflict_id,
            orig_id,
            &encrypted.encryption_meta
        ),
        Err(CryptoError::InvalidCiphertext)
    );

    let decrypted = decrypt_conflict_copy_inline_item(
        &bundle.vmk,
        conflict_id,
        orig_id,
        encrypted.content_inline.as_deref(),
        &conflict_meta,
    )
    .unwrap();
    assert_eq!(decrypted.title, title);
    assert_eq!(decrypted.content_inline.as_deref(), Some(content));

    assert_eq!(
        decrypt_conflict_copy_inline_item(
            &bundle.vmk,
            conflict_id,
            "01JVAULTOTHER0000000000099",
            encrypted.content_inline.as_deref(),
            &conflict_meta,
        ),
        Err(CryptoError::InvalidCiphertext)
    );
    assert_eq!(
        decrypt_conflict_copy_inline_item(
            &bundle.vmk,
            conflict_id,
            orig_id,
            encrypted.content_inline.as_deref(),
            &encrypted.encryption_meta,
        ),
        Err(CryptoError::InvalidCiphertext)
    );
    assert_eq!(
        decrypt_conflict_copy_inline_item(
            &bundle.vmk,
            orig_id,
            orig_id,
            encrypted.content_inline.as_deref(),
            &conflict_meta,
        ),
        Err(CryptoError::InvalidItemId)
    );
    assert_eq!(
        decrypt_conflict_copy_inline_item(
            &bundle.vmk,
            "",
            orig_id,
            encrypted.content_inline.as_deref(),
            &conflict_meta,
        ),
        Err(CryptoError::InvalidItemId)
    );

    let mut tampered_content = encrypted.content_inline.clone().unwrap();
    let replacement = if tampered_content.starts_with('A') {
        "B"
    } else {
        "A"
    };
    tampered_content.replace_range(0..1, replacement);
    assert_eq!(
        decrypt_conflict_copy_inline_item(
            &bundle.vmk,
            conflict_id,
            orig_id,
            Some(&tampered_content),
            &conflict_meta,
        ),
        Err(CryptoError::DecryptionFailed)
    );

    let (rekeyed_plain, rekeyed_enc) = rekey_conflict_copy_inline_item(
        &bundle.vmk,
        conflict_id,
        orig_id,
        encrypted.content_inline.as_deref(),
        &conflict_meta,
    )
    .unwrap();
    assert_eq!(rekeyed_plain, decrypted);
    assert_eq!(rekeyed_enc.encryption_meta.version, "e2ee_v1");
    assert_eq!(rekeyed_enc.encryption_meta.key_id, "vmk_v1");
    assert_eq!(rekeyed_enc.encryption_meta.source_item_id, None);
    assert_ne!(
        rekeyed_enc.encryption_meta.wrapped_dek,
        conflict_meta.wrapped_dek
    );
    let rekeyed_dek = unwrap_dek(
        &bundle.vmk,
        &rekeyed_enc.encryption_meta.wrapped_dek,
        conflict_id,
    )
    .unwrap();
    assert_ne!(rekeyed_dek, orig_dek);

    let normal_decrypted = decrypt_inline_item(
        &bundle.vmk,
        conflict_id,
        rekeyed_enc.content_inline.as_deref(),
        &rekeyed_enc.encryption_meta,
    )
    .unwrap();
    assert_eq!(normal_decrypted.title, title);
    assert_eq!(normal_decrypted.content_inline.as_deref(), Some(content));
    assert_eq!(
        decrypt_inline_item(
            &bundle.vmk,
            orig_id,
            rekeyed_enc.content_inline.as_deref(),
            &rekeyed_enc.encryption_meta,
        ),
        Err(CryptoError::DecryptionFailed)
    );

    let empty_enc = encrypt_inline_item(&bundle.vmk, "vmk_v1", orig_id, title, None).unwrap();
    let mut empty_conflict_meta = empty_enc.encryption_meta.clone();
    empty_conflict_meta.source_item_id = Some(orig_id.to_owned());
    let (empty_plain, empty_rekeyed) = rekey_conflict_copy_inline_item(
        &bundle.vmk,
        conflict_id,
        orig_id,
        None,
        &empty_conflict_meta,
    )
    .unwrap();
    assert_eq!(empty_plain.title, title);
    assert_eq!(empty_plain.content_inline, None);
    assert_eq!(empty_rekeyed.content_inline, None);
    assert_eq!(empty_rekeyed.encryption_meta.source_item_id, None);
    let empty_normal = decrypt_inline_item(
        &bundle.vmk,
        conflict_id,
        None,
        &empty_rekeyed.encryption_meta,
    )
    .unwrap();
    assert_eq!(empty_normal.title, title);
    assert_eq!(empty_normal.content_inline, None);
}
