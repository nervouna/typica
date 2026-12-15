use argon2::{
    ARGON2ID_IDENT, Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version,
    password_hash::phc::PasswordHash,
};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use bip39::{Language, Mnemonic};
use chacha20poly1305::{
    Key, XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use data_encoding::BASE32_NOPAD;
use serde::{Deserialize, Serialize};
use std::fmt;
use subtle::ConstantTimeEq;
use thiserror::Error;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

pub const KEY_LEN: usize = 32;
pub const XNONCE_LEN: usize = 24;
pub const SALT_LEN: usize = 16;
pub const TAG_LEN: usize = 16;
pub const DEFAULT_ARGON2_M_COST_KIB: u32 = 65_536;
pub const DEFAULT_ARGON2_T_COST: u32 = 3;
pub const DEFAULT_ARGON2_P_COST: u32 = 1;

const TOKEN_PREFIX: &str = "v1.";
const VAULT_KEY_CHECK_MAGIC: &[u8] = b"typica-vault-key-check-v1";
const RECOVERY_VMK_AAD: &[u8] = b"typica:recovery-vmk:v1";
const E2EE_VERSION: &str = "e2ee_v1";

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CryptoError {
    #[error("invalid key length")]
    InvalidKeyLength,
    #[error("invalid nonce length")]
    InvalidNonceLength,
    #[error("invalid salt: {0}")]
    InvalidSalt(String),
    #[error("invalid kdf params: {0}")]
    InvalidKdfParams(String),
    #[error("invalid pin: {0}")]
    InvalidPin(String),
    #[error("invalid phc hash: {0}")]
    InvalidPhcHash(String),
    #[error("invalid item id")]
    InvalidItemId,
    #[error("invalid ciphertext")]
    InvalidCiphertext,
    #[error("encryption failed")]
    EncryptionFailed,
    #[error("decryption failed")]
    DecryptionFailed,
    #[error("invalid vault key check token")]
    InvalidKeyCheckToken,
    #[error("invalid recovery key: {0}")]
    InvalidRecoveryKey(String),
    #[error("key derivation failed: {0}")]
    KeyDerivationFailed(String),
    #[error("random number generation failed")]
    RandomGenerationFailed,
    #[error("encoding error: {0}")]
    EncodingFailed(String),
    #[error("invalid utf-8 plaintext")]
    Utf8Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            m_cost_kib: DEFAULT_ARGON2_M_COST_KIB,
            t_cost: DEFAULT_ARGON2_T_COST,
            p_cost: DEFAULT_ARGON2_P_COST,
        }
    }
}

impl KdfParams {
    pub fn new(m_cost_kib: u32, t_cost: u32, p_cost: u32) -> Result<Self, CryptoError> {
        let params = Self {
            m_cost_kib,
            t_cost,
            p_cost,
        };
        params.to_argon2_params()?;
        Ok(params)
    }

    pub fn interactive() -> Self {
        Self {
            m_cost_kib: 19_456,
            t_cost: 2,
            p_cost: 1,
        }
    }

    fn to_argon2_params(self) -> Result<Params, CryptoError> {
        Params::new(self.m_cost_kib, self.t_cost, self.p_cost, Some(KEY_LEN))
            .map_err(|e| CryptoError::InvalidKdfParams(e.to_string()))
    }
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct VaultMasterKey([u8; KEY_LEN]);

impl fmt::Debug for VaultMasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VaultMasterKey([REDACTED])")
    }
}

impl PartialEq for VaultMasterKey {
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.0.ct_eq(&other.0))
    }
}

impl Eq for VaultMasterKey {}

impl VaultMasterKey {
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct ItemDek([u8; KEY_LEN]);

impl fmt::Debug for ItemDek {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ItemDek([REDACTED])")
    }
}

impl PartialEq for ItemDek {
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.0.ct_eq(&other.0))
    }
}

impl Eq for ItemDek {}

impl ItemDek {
    pub fn generate() -> Result<Self, CryptoError> {
        let mut dek = Self([0u8; KEY_LEN]);
        fill_random(&mut dek.0)?;
        Ok(dek)
    }

    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct RecoveryKey([u8; KEY_LEN]);

impl fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryKey([REDACTED])")
    }
}

impl PartialEq for RecoveryKey {
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.0.ct_eq(&other.0))
    }
}

impl Eq for RecoveryKey {}

impl RecoveryKey {
    pub fn generate() -> Result<Self, CryptoError> {
        let mut rk = Self([0u8; KEY_LEN]);
        fill_random(&mut rk.0)?;
        Ok(rk)
    }

    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    pub fn to_words(&self) -> Result<Vec<&'static str>, CryptoError> {
        let mnemonic = Mnemonic::from_entropy_in(Language::English, &self.0)
            .map_err(|e| CryptoError::InvalidRecoveryKey(e.to_string()))?;
        Ok(mnemonic.words().collect())
    }

    pub fn to_mnemonic(&self) -> Result<String, CryptoError> {
        Ok(self.to_words()?.join(" "))
    }

    pub fn from_mnemonic(phrase: &str) -> Result<Self, CryptoError> {
        let words: Vec<String> = phrase
            .split_whitespace()
            .map(|w| w.to_ascii_lowercase())
            .collect();
        if words.len() != 24 {
            return Err(CryptoError::InvalidRecoveryKey(format!(
                "expected 24 words, got {}",
                words.len()
            )));
        }
        let normalized = Zeroizing::new(words.join(" "));
        let mnemonic = Mnemonic::parse_in_normalized(Language::English, &normalized)
            .map_err(|e| CryptoError::InvalidRecoveryKey(e.to_string()))?;
        let (mut entropy_buf, len) = mnemonic.to_entropy_array();
        if len != KEY_LEN {
            entropy_buf.zeroize();
            return Err(CryptoError::InvalidRecoveryKey(format!(
                "unexpected entropy length: {len}"
            )));
        }
        let mut rk = Self([0u8; KEY_LEN]);
        rk.0.copy_from_slice(&entropy_buf[..KEY_LEN]);
        entropy_buf.zeroize();
        Ok(rk)
    }

    pub fn from_words<S: AsRef<str>>(words: &[S]) -> Result<Self, CryptoError> {
        if words.len() != 24 {
            return Err(CryptoError::InvalidRecoveryKey(format!(
                "expected 24 words, got {}",
                words.len()
            )));
        }
        let mut joined = Zeroizing::new(String::new());
        for (idx, word) in words.iter().enumerate() {
            let part = word.as_ref().trim();
            if part.is_empty() || part.contains(char::is_whitespace) {
                return Err(CryptoError::InvalidRecoveryKey(format!(
                    "invalid word at index {idx}"
                )));
            }
            if idx > 0 {
                joined.push(' ');
            }
            joined.push_str(part);
        }
        Self::from_mnemonic(&joined)
    }

    pub fn to_base32(&self) -> String {
        BASE32_NOPAD.encode(&self.0)
    }

    pub fn to_base32_grouped(&self) -> String {
        let raw = self.to_base32();
        let mut out = String::with_capacity(raw.len() + raw.len() / 4);
        for (idx, chunk) in raw.as_bytes().chunks(4).enumerate() {
            if idx > 0 {
                out.push('-');
            }
            if let Ok(s) = std::str::from_utf8(chunk) {
                out.push_str(s);
            }
        }
        out
    }

    pub fn from_base32(encoded: &str) -> Result<Self, CryptoError> {
        let normalized: Zeroizing<String> = Zeroizing::new(
            encoded
                .chars()
                .filter(|c| *c != '-' && !c.is_ascii_whitespace())
                .map(|c| c.to_ascii_uppercase())
                .collect(),
        );
        let decoded = Zeroizing::new(
            BASE32_NOPAD
                .decode(normalized.as_bytes())
                .map_err(|e| CryptoError::InvalidRecoveryKey(e.to_string()))?,
        );
        if decoded.len() != KEY_LEN {
            return Err(CryptoError::InvalidRecoveryKey(format!(
                "expected {KEY_LEN} decoded bytes, got {}",
                decoded.len()
            )));
        }
        let mut rk = Self([0u8; KEY_LEN]);
        rk.0.copy_from_slice(&decoded);
        Ok(rk)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedPayload {
    pub nonce: [u8; XNONCE_LEN],
    pub ciphertext: Vec<u8>,
}

impl EncryptedPayload {
    pub fn to_combined_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(XNONCE_LEN + self.ciphertext.len());
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.ciphertext);
        out
    }

    pub fn from_combined_bytes(bytes: &[u8]) -> Result<Self, CryptoError> {
        if bytes.len() < XNONCE_LEN + TAG_LEN {
            return Err(CryptoError::InvalidCiphertext);
        }
        let mut nonce = [0u8; XNONCE_LEN];
        nonce.copy_from_slice(&bytes[..XNONCE_LEN]);
        Ok(Self {
            nonce,
            ciphertext: bytes[XNONCE_LEN..].to_vec(),
        })
    }

    pub fn to_base64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.to_combined_bytes())
    }

    pub fn from_base64(encoded: &str) -> Result<Self, CryptoError> {
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded.as_bytes())
            .map_err(|e| CryptoError::EncodingFailed(e.to_string()))?;
        Self::from_combined_bytes(&bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptionMeta {
    pub version: String,
    pub key_id: String,
    pub wrapped_dek: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_item_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptedItemData {
    pub content_inline: Option<String>,
    pub encryption_meta: EncryptionMeta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptedItemData {
    pub title: String,
    pub content_inline: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VaultSetupBundle {
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    pub vmk: VaultMasterKey,
    pub recovery_key: RecoveryKey,
    pub wrapped_vmk_by_recovery: String,
}

fn fill_random(dest: &mut [u8]) -> Result<(), CryptoError> {
    getrandom::fill(dest).map_err(|_| CryptoError::RandomGenerationFailed)
}

fn validate_item_id(item_id: &str) -> Result<(), CryptoError> {
    if item_id.is_empty() {
        return Err(CryptoError::InvalidItemId);
    }
    Ok(())
}

fn bytes_to_utf8_zeroizing(bytes: Vec<u8>) -> Result<String, CryptoError> {
    String::from_utf8(bytes).map_err(|err| {
        let mut raw = err.into_bytes();
        raw.zeroize();
        CryptoError::Utf8Failed
    })
}

fn seal_versioned_token(
    key: &[u8; KEY_LEN],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<String, CryptoError> {
    let payload = encrypt_bytes_with_aad(key, plaintext, aad)?;
    Ok(format!("{TOKEN_PREFIX}{}", payload.to_base64()))
}

fn open_versioned_token(
    key: &[u8; KEY_LEN],
    token: &str,
    aad: &[u8],
    malformed_error: CryptoError,
) -> Result<Vec<u8>, CryptoError> {
    let Some(encoded) = token.strip_prefix(TOKEN_PREFIX) else {
        return Err(malformed_error);
    };
    let payload = EncryptedPayload::from_base64(encoded).map_err(|_| malformed_error)?;
    decrypt_bytes_with_aad(key, &payload.nonce, &payload.ciphertext, aad)
}

fn dek_wrap_aad(item_id: &str) -> Vec<u8> {
    format!("typica:dek:v1:{item_id}").into_bytes()
}

fn title_wrap_aad(item_id: &str) -> Vec<u8> {
    format!("typica:title:v1:{item_id}").into_bytes()
}

pub fn generate_vault_salt() -> Result<String, CryptoError> {
    generate_vault_salt_with_params(KdfParams::default())
}

pub fn generate_vault_salt_with_params(params: KdfParams) -> Result<String, CryptoError> {
    params.to_argon2_params()?;
    let mut raw_salt = [0u8; SALT_LEN];
    fill_random(&mut raw_salt)?;
    let encoded_salt = URL_SAFE_NO_PAD.encode(raw_salt);
    Ok(format!(
        "$argon2id$v=19$m={},t={},p={}${}",
        params.m_cost_kib, params.t_cost, params.p_cost, encoded_salt
    ))
}

pub fn parse_vault_salt(vault_kdf_salt: &str) -> Result<(KdfParams, Vec<u8>), CryptoError> {
    let parts: Vec<&str> = vault_kdf_salt.split('$').collect();
    if parts.len() != 5 || !parts[0].is_empty() || parts[1] != "argon2id" || parts[2] != "v=19" {
        return Err(CryptoError::InvalidSalt(
            "expected $argon2id$v=19$m=...,t=...,p=...$<salt>".to_owned(),
        ));
    }

    let mut m_cost: Option<u32> = None;
    let mut t_cost: Option<u32> = None;
    let mut p_cost: Option<u32> = None;
    for pair in parts[3].split(',') {
        let Some((k, v)) = pair.split_once('=') else {
            return Err(CryptoError::InvalidSalt(
                "malformed kdf parameter".to_owned(),
            ));
        };
        let parsed = v
            .parse::<u32>()
            .map_err(|_| CryptoError::InvalidSalt(format!("invalid integer for {k}")))?;
        match k {
            "m" if m_cost.is_none() => m_cost = Some(parsed),
            "t" if t_cost.is_none() => t_cost = Some(parsed),
            "p" if p_cost.is_none() => p_cost = Some(parsed),
            _ => {
                return Err(CryptoError::InvalidSalt(format!(
                    "unexpected or duplicate parameter: {k}"
                )));
            }
        }
    }

    let params = KdfParams::new(
        m_cost.ok_or_else(|| CryptoError::InvalidSalt("missing m parameter".to_owned()))?,
        t_cost.ok_or_else(|| CryptoError::InvalidSalt("missing t parameter".to_owned()))?,
        p_cost.ok_or_else(|| CryptoError::InvalidSalt("missing p parameter".to_owned()))?,
    )?;

    let salt_bytes = URL_SAFE_NO_PAD
        .decode(parts[4].as_bytes())
        .map_err(|e| CryptoError::InvalidSalt(e.to_string()))?;
    if salt_bytes.len() < SALT_LEN {
        return Err(CryptoError::InvalidSalt(format!(
            "salt must be at least {SALT_LEN} bytes"
        )));
    }

    Ok((params, salt_bytes))
}

pub fn derive_vault_master_key(
    passphrase: &str,
    vault_kdf_salt: &str,
) -> Result<VaultMasterKey, CryptoError> {
    let (params, salt_bytes) = parse_vault_salt(vault_kdf_salt)?;
    derive_vault_master_key_raw(passphrase.as_bytes(), &salt_bytes, params)
}

pub fn derive_vault_master_key_raw(
    passphrase: &[u8],
    salt: &[u8],
    params: KdfParams,
) -> Result<VaultMasterKey, CryptoError> {
    if salt.len() < SALT_LEN {
        return Err(CryptoError::InvalidSalt(format!(
            "salt must be at least {SALT_LEN} bytes"
        )));
    }
    let argon_params = params.to_argon2_params()?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params);
    let mut vmk = VaultMasterKey([0u8; KEY_LEN]);
    argon2
        .hash_password_into(passphrase, salt, &mut vmk.0)
        .map_err(|e| CryptoError::KeyDerivationFailed(e.to_string()))?;
    Ok(vmk)
}

pub fn hash_pin(pin: &str) -> Result<String, CryptoError> {
    hash_pin_with_params(pin, KdfParams::default())
}

pub fn hash_pin_with_params(pin: &str, params: KdfParams) -> Result<String, CryptoError> {
    if pin.is_empty() {
        return Err(CryptoError::InvalidPin("pin must not be empty".to_owned()));
    }
    let argon_params = params.to_argon2_params()?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params);
    let hash = argon2
        .hash_password(pin.as_bytes())
        .map_err(|e| CryptoError::KeyDerivationFailed(e.to_string()))?;
    Ok(hash.to_string())
}

pub fn verify_pin(pin: &str, phc_hash: &str) -> Result<bool, CryptoError> {
    let parsed =
        PasswordHash::new(phc_hash).map_err(|e| CryptoError::InvalidPhcHash(e.to_string()))?;
    if parsed.algorithm != ARGON2ID_IDENT {
        return Err(CryptoError::InvalidPhcHash(
            "expected argon2id algorithm".to_owned(),
        ));
    }
    if parsed.salt.is_none() || parsed.hash.is_none() {
        return Err(CryptoError::InvalidPhcHash(
            "missing salt or hash".to_owned(),
        ));
    }
    if pin.is_empty() {
        return Ok(false);
    }
    match Argon2::default().verify_password(pin.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::PasswordInvalid) => Ok(false),
        Err(e) => Err(CryptoError::InvalidPhcHash(e.to_string())),
    }
}

pub fn create_vault_key_check(vmk: &VaultMasterKey) -> Result<String, CryptoError> {
    seal_versioned_token(vmk.as_bytes(), VAULT_KEY_CHECK_MAGIC, VAULT_KEY_CHECK_MAGIC)
}

pub fn verify_vault_key_check(vmk: &VaultMasterKey, token: &str) -> Result<bool, CryptoError> {
    match open_versioned_token(
        vmk.as_bytes(),
        token,
        VAULT_KEY_CHECK_MAGIC,
        CryptoError::InvalidKeyCheckToken,
    ) {
        Ok(plaintext) => Ok(bool::from(plaintext.ct_eq(VAULT_KEY_CHECK_MAGIC))),
        Err(CryptoError::DecryptionFailed) => Ok(false),
        Err(err) => Err(err),
    }
}

pub fn setup_vault_credentials(
    passphrase: &str,
    params: KdfParams,
) -> Result<VaultSetupBundle, CryptoError> {
    let vault_kdf_salt = generate_vault_salt_with_params(params)?;
    let vmk = derive_vault_master_key(passphrase, &vault_kdf_salt)?;
    let vault_key_check = create_vault_key_check(&vmk)?;
    let recovery_key = RecoveryKey::generate()?;
    let wrapped_vmk_by_recovery = wrap_vmk_with_recovery_key(&recovery_key, &vmk)?;
    Ok(VaultSetupBundle {
        vault_kdf_salt,
        vault_key_check,
        vmk,
        recovery_key,
        wrapped_vmk_by_recovery,
    })
}

pub fn encrypt_bytes_with_aad(
    key: &[u8; KEY_LEN],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<EncryptedPayload, CryptoError> {
    let mut nonce_bytes = [0u8; XNONCE_LEN];
    fill_random(&mut nonce_bytes)?;
    let cipher = XChaCha20Poly1305::new(&Key::from(*key));
    let nonce = XNonce::from(nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| CryptoError::EncryptionFailed)?;
    Ok(EncryptedPayload {
        nonce: nonce_bytes,
        ciphertext,
    })
}

pub fn decrypt_bytes_with_aad(
    key: &[u8; KEY_LEN],
    nonce: &[u8; XNONCE_LEN],
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if ciphertext.len() < TAG_LEN {
        return Err(CryptoError::InvalidCiphertext);
    }
    let cipher = XChaCha20Poly1305::new(&Key::from(*key));
    let xnonce = XNonce::from(*nonce);
    cipher
        .decrypt(
            &xnonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| CryptoError::DecryptionFailed)
}

pub fn encrypt_item_bytes(
    dek: &ItemDek,
    item_id: &str,
    plaintext: &[u8],
) -> Result<EncryptedPayload, CryptoError> {
    validate_item_id(item_id)?;
    encrypt_bytes_with_aad(dek.as_bytes(), plaintext, item_id.as_bytes())
}

pub fn decrypt_item_bytes(
    dek: &ItemDek,
    item_id: &str,
    payload: &EncryptedPayload,
) -> Result<Vec<u8>, CryptoError> {
    validate_item_id(item_id)?;
    decrypt_bytes_with_aad(
        dek.as_bytes(),
        &payload.nonce,
        &payload.ciphertext,
        item_id.as_bytes(),
    )
}

pub fn encrypt_item_blob(
    dek: &ItemDek,
    item_id: &str,
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    Ok(encrypt_item_bytes(dek, item_id, plaintext)?.to_combined_bytes())
}

pub fn decrypt_item_blob(
    dek: &ItemDek,
    item_id: &str,
    combined_ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let payload = EncryptedPayload::from_combined_bytes(combined_ciphertext)?;
    decrypt_item_bytes(dek, item_id, &payload)
}

pub fn encrypt_item_text(
    dek: &ItemDek,
    item_id: &str,
    plaintext: &str,
) -> Result<EncryptedPayload, CryptoError> {
    encrypt_item_bytes(dek, item_id, plaintext.as_bytes())
}

pub fn decrypt_item_text(
    dek: &ItemDek,
    item_id: &str,
    payload: &EncryptedPayload,
) -> Result<String, CryptoError> {
    let plaintext = decrypt_item_bytes(dek, item_id, payload)?;
    bytes_to_utf8_zeroizing(plaintext)
}

pub fn wrap_dek(vmk: &VaultMasterKey, dek: &ItemDek, item_id: &str) -> Result<String, CryptoError> {
    validate_item_id(item_id)?;
    seal_versioned_token(vmk.as_bytes(), dek.as_bytes(), &dek_wrap_aad(item_id))
}

pub fn unwrap_dek(
    vmk: &VaultMasterKey,
    wrapped_dek: &str,
    item_id: &str,
) -> Result<ItemDek, CryptoError> {
    validate_item_id(item_id)?;
    let raw = Zeroizing::new(open_versioned_token(
        vmk.as_bytes(),
        wrapped_dek,
        &dek_wrap_aad(item_id),
        CryptoError::InvalidCiphertext,
    )?);
    if raw.len() != KEY_LEN {
        return Err(CryptoError::InvalidKeyLength);
    }
    let mut dek = ItemDek([0u8; KEY_LEN]);
    dek.0.copy_from_slice(&raw);
    Ok(dek)
}

pub fn wrap_vmk_with_recovery_key(
    recovery_key: &RecoveryKey,
    vmk: &VaultMasterKey,
) -> Result<String, CryptoError> {
    seal_versioned_token(recovery_key.as_bytes(), vmk.as_bytes(), RECOVERY_VMK_AAD)
}

pub fn unwrap_vmk_with_recovery_key(
    recovery_key: &RecoveryKey,
    wrapped_vmk: &str,
) -> Result<VaultMasterKey, CryptoError> {
    let raw = Zeroizing::new(open_versioned_token(
        recovery_key.as_bytes(),
        wrapped_vmk,
        RECOVERY_VMK_AAD,
        CryptoError::InvalidCiphertext,
    )?);
    if raw.len() != KEY_LEN {
        return Err(CryptoError::InvalidKeyLength);
    }
    let mut vmk = VaultMasterKey([0u8; KEY_LEN]);
    vmk.0.copy_from_slice(&raw);
    Ok(vmk)
}

pub fn encrypt_inline_item(
    vmk: &VaultMasterKey,
    key_id: &str,
    item_id: &str,
    title: &str,
    content_inline: Option<&str>,
) -> Result<EncryptedItemData, CryptoError> {
    validate_item_id(item_id)?;
    let dek = ItemDek::generate()?;
    let wrapped_dek = wrap_dek(vmk, &dek, item_id)?;
    let encrypted_title =
        seal_versioned_token(dek.as_bytes(), title.as_bytes(), &title_wrap_aad(item_id))?;

    let (encoded_content, encoded_nonce) = match content_inline {
        Some(content) => {
            let payload = encrypt_item_text(&dek, item_id, content)?;
            (
                Some(BASE64_STANDARD.encode(&payload.ciphertext)),
                Some(BASE64_STANDARD.encode(payload.nonce)),
            )
        }
        None => (None, None),
    };

    Ok(EncryptedItemData {
        content_inline: encoded_content,
        encryption_meta: EncryptionMeta {
            version: E2EE_VERSION.to_owned(),
            key_id: key_id.to_owned(),
            wrapped_dek,
            nonce: encoded_nonce,
            encrypted_title: Some(encrypted_title),
            source_item_id: None,
        },
    })
}

fn decrypt_inline_item_with_dek(
    dek: &ItemDek,
    aad_item_id: &str,
    encrypted_content_inline: Option<&str>,
    encryption_meta: &EncryptionMeta,
) -> Result<DecryptedItemData, CryptoError> {
    let title = match &encryption_meta.encrypted_title {
        Some(title_token) => {
            let raw_title = open_versioned_token(
                dek.as_bytes(),
                title_token,
                &title_wrap_aad(aad_item_id),
                CryptoError::InvalidCiphertext,
            )?;
            bytes_to_utf8_zeroizing(raw_title)?
        }
        None => String::new(),
    };

    let content_inline = match (encrypted_content_inline, &encryption_meta.nonce) {
        (Some(content_b64), Some(nonce_b64)) => {
            let nonce_bytes = BASE64_STANDARD
                .decode(nonce_b64.as_bytes())
                .map_err(|e| CryptoError::EncodingFailed(e.to_string()))?;
            if nonce_bytes.len() != XNONCE_LEN {
                return Err(CryptoError::InvalidNonceLength);
            }
            let mut nonce = [0u8; XNONCE_LEN];
            nonce.copy_from_slice(&nonce_bytes);
            let ciphertext = BASE64_STANDARD
                .decode(content_b64.as_bytes())
                .map_err(|e| CryptoError::EncodingFailed(e.to_string()))?;
            let payload = EncryptedPayload { nonce, ciphertext };
            Some(decrypt_item_text(dek, aad_item_id, &payload)?)
        }
        (None, None) => None,
        _ => return Err(CryptoError::InvalidCiphertext),
    };

    Ok(DecryptedItemData {
        title,
        content_inline,
    })
}

pub fn decrypt_inline_item(
    vmk: &VaultMasterKey,
    item_id: &str,
    encrypted_content_inline: Option<&str>,
    encryption_meta: &EncryptionMeta,
) -> Result<DecryptedItemData, CryptoError> {
    validate_item_id(item_id)?;
    if encryption_meta.version != E2EE_VERSION {
        return Err(CryptoError::InvalidCiphertext);
    }
    if matches!(encryption_meta.source_item_id.as_deref(), Some(src) if src != item_id) {
        return Err(CryptoError::InvalidCiphertext);
    }

    let dek = unwrap_dek(vmk, &encryption_meta.wrapped_dek, item_id)?;
    decrypt_inline_item_with_dek(&dek, item_id, encrypted_content_inline, encryption_meta)
}

pub fn unwrap_conflict_copy_dek(
    vmk: &VaultMasterKey,
    conflict_item_id: &str,
    expected_source_item_id: &str,
    encryption_meta: &EncryptionMeta,
) -> Result<ItemDek, CryptoError> {
    validate_item_id(conflict_item_id)?;
    validate_item_id(expected_source_item_id)?;
    if conflict_item_id == expected_source_item_id {
        return Err(CryptoError::InvalidItemId);
    }
    if encryption_meta.version != E2EE_VERSION {
        return Err(CryptoError::InvalidCiphertext);
    }
    if encryption_meta.source_item_id.as_deref() != Some(expected_source_item_id) {
        return Err(CryptoError::InvalidCiphertext);
    }

    unwrap_dek(vmk, &encryption_meta.wrapped_dek, expected_source_item_id)
}

pub fn decrypt_conflict_copy_inline_item(
    vmk: &VaultMasterKey,
    conflict_item_id: &str,
    expected_source_item_id: &str,
    encrypted_content_inline: Option<&str>,
    encryption_meta: &EncryptionMeta,
) -> Result<DecryptedItemData, CryptoError> {
    let dek = unwrap_conflict_copy_dek(
        vmk,
        conflict_item_id,
        expected_source_item_id,
        encryption_meta,
    )?;
    decrypt_inline_item_with_dek(
        &dek,
        expected_source_item_id,
        encrypted_content_inline,
        encryption_meta,
    )
}

pub fn rekey_conflict_copy_inline_item(
    vmk: &VaultMasterKey,
    conflict_item_id: &str,
    expected_source_item_id: &str,
    encrypted_content_inline: Option<&str>,
    encryption_meta: &EncryptionMeta,
) -> Result<(DecryptedItemData, EncryptedItemData), CryptoError> {
    let decrypted = decrypt_conflict_copy_inline_item(
        vmk,
        conflict_item_id,
        expected_source_item_id,
        encrypted_content_inline,
        encryption_meta,
    )?;
    let reencrypted = encrypt_inline_item(
        vmk,
        &encryption_meta.key_id,
        conflict_item_id,
        &decrypted.title,
        decrypted.content_inline.as_deref(),
    )?;
    Ok((decrypted, reencrypted))
}
