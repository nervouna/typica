use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use typica_crypto::{
    EncryptionMeta, KdfParams, VaultMasterKey, decrypt_item_blob, hash_pin,
    setup_vault_credentials, unwrap_dek, verify_pin,
};
use typica_model::{
    AiIndexStatus, BlobMeta, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, Item, ItemCreate,
    ItemKind, ItemPatch, MAX_INLINE_CONTENT_BYTES,
};
use typica_storage::{
    BlobCache, DateFilterField, ItemFilter, LocalSearchQuery, Storage, VaultSearchIndex,
};
use typica_sync::{SyncClientConfig, SyncEngine, SyncEngineConfig, SyncHttpClient};

use crate::config::{
    CliError, SYNC_STATE_LOCAL_PIN_HASH, SYNC_STATE_VAULT_CHECK, SYNC_STATE_VAULT_SALT,
    SavedConfig, decrypt_item_fields, encrypt_item_fields, enqueue_item_upsert, is_vault_folder,
    list_all_items, load_config, new_uuid, now_ms, parse_item_kind, resolve_or_create_tag_ids,
    resolve_paths, save_config, sync_links_for_item, unlock_vault_context,
};
use crate::mcp::{McpServerConfig, run_stdio};
use crate::query::{ContentEditSpec, SliceRequest, apply_content_edit, slice_item};

#[derive(Debug, Parser)]
#[command(
    name = "typica",
    version,
    about = "Typica personal knowledge & media CLI"
)]
pub struct Cli {
    #[arg(long, global = true, env = "TYPICA_CONFIG_DIR")]
    pub config_dir: Option<PathBuf>,
    #[arg(long, global = true, env = "TYPICA_DB")]
    pub db: Option<PathBuf>,
    #[arg(long, global = true, env = "TYPICA_BLOBS_DIR")]
    pub blobs_dir: Option<PathBuf>,
    #[arg(long, alias = "base-url", global = true, env = "TYPICA_SERVER_URL")]
    pub server: Option<String>,
    #[arg(long, global = true, env = "TYPICA_TOKEN")]
    pub token: Option<String>,
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    Mcp(McpArgs),
    New(NewArgs),
    Get(GetArgs),
    Edit(EditArgs),
    Ls(LsArgs),
    Search(SearchArgs),
    Sync(SyncArgs),
    Push(PushArgs),
    Export(ExportArgs),
    Share(ShareArgs),
    Auth(AuthArgs),
}

#[derive(Debug, Args)]
pub struct McpArgs {
    #[arg(long)]
    pub stdio: bool,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub vault_passphrase_file: Option<PathBuf>,
    #[arg(long)]
    pub folder_scope: Option<String>,
}

#[derive(Debug, Args)]
pub struct NewArgs {
    pub title: Option<String>,
    #[arg(long, default_value = "markdown")]
    pub kind: String,
    #[arg(long)]
    pub folder: Option<String>,
    #[arg(short = 't', long = "tag")]
    pub tags: Vec<String>,
    #[arg(short = 'c', long)]
    pub content: Option<String>,
    #[arg(short = 'f', long)]
    pub file: Option<PathBuf>,
    #[arg(long)]
    pub stdin: bool,
    #[arg(long)]
    pub pinned: bool,
    #[arg(long)]
    pub url: Option<String>,
    #[arg(long)]
    pub encrypt: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub id: Option<String>,
}

#[derive(Debug, Args)]
pub struct GetArgs {
    pub id: String,
    #[arg(long)]
    pub jsonpath: Option<String>,
    #[arg(long)]
    pub xpath: Option<String>,
    #[arg(long)]
    pub lines: Option<String>,
    #[arg(long, value_delimiter = ',')]
    pub fields: Option<Vec<String>>,
    #[arg(long)]
    pub filter: Option<String>,
    #[arg(long)]
    pub max_chars: Option<usize>,
    #[arg(long, default_value_t = 0)]
    pub offset: usize,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub remote: bool,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    pub id: String,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(short = 'c', long)]
    pub content: Option<String>,
    #[arg(short = 'f', long)]
    pub file: Option<PathBuf>,
    #[arg(long)]
    pub stdin: bool,
    #[arg(long)]
    pub append: Option<String>,
    #[arg(long)]
    pub prepend: Option<String>,
    #[arg(long)]
    pub replace_old: Option<String>,
    #[arg(long)]
    pub replace_new: Option<String>,
    #[arg(long)]
    pub json_patch: Option<String>,
    #[arg(long)]
    pub kind: Option<String>,
    #[arg(long)]
    pub folder: Option<String>,
    #[arg(long)]
    pub clear_folder: bool,
    #[arg(short = 't', long = "tag")]
    pub tags: Vec<String>,
    #[arg(long = "add-tag")]
    pub add_tags: Vec<String>,
    #[arg(long)]
    pub pin: bool,
    #[arg(long)]
    pub unpin: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LsTarget {
    Items,
    Folders,
    Tags,
    Outbox,
}

#[derive(Debug, Args)]
pub struct LsArgs {
    #[arg(value_enum, default_value_t = LsTarget::Items)]
    pub target: LsTarget,
    #[arg(long)]
    pub folder: Option<String>,
    #[arg(long)]
    pub kind: Option<String>,
    #[arg(long)]
    pub tag: Option<String>,
    #[arg(long)]
    pub pinned: bool,
    #[arg(long)]
    pub archived: Option<bool>,
    #[arg(long)]
    pub include_deleted: bool,
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
    #[arg(long, default_value_t = 0)]
    pub offset: usize,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    pub query: String,
    #[arg(long)]
    pub kind: Option<String>,
    #[arg(long)]
    pub folder: Option<String>,
    #[arg(short = 't', long = "tag")]
    pub tags: Vec<String>,
    #[arg(long, default_value = "hybrid")]
    pub mode: String,
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
    #[arg(long, default_value_t = 0)]
    pub offset: usize,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub remote: bool,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    #[arg(long)]
    pub pull_only: bool,
    #[arg(long)]
    pub push_only: bool,
    #[arg(long, default_value_t = 256)]
    pub blob_max_mb: u64,
}

#[derive(Debug, Args)]
pub struct PushArgs {
    pub file: Option<PathBuf>,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub kind: Option<String>,
    #[arg(long)]
    pub folder: Option<String>,
    #[arg(short = 't', long = "tag")]
    pub tags: Vec<String>,
    #[arg(long)]
    pub local_only: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ExportFormat {
    Files,
    Markdown,
    Json,
}

#[derive(Debug, Args)]
pub struct ExportArgs {
    pub out_dir: PathBuf,
    #[arg(long, value_enum, default_value_t = ExportFormat::Files)]
    pub format: ExportFormat,
    #[arg(long)]
    pub folder: Option<String>,
    #[arg(long)]
    pub include_deleted: bool,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
}

#[derive(Debug, Args)]
pub struct ShareArgs {
    #[command(subcommand)]
    pub command: ShareCommand,
}

#[derive(Debug, Subcommand)]
pub enum ShareCommand {
    Create {
        item_id: String,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        expires_in: Option<u64>,
        #[arg(long)]
        allow_download: bool,
        #[arg(long)]
        no_download: bool,
    },
    Ls {
        #[arg(long)]
        item: Option<String>,
    },
    Revoke {
        slug: String,
    },
    Get {
        slug: String,
        #[arg(long)]
        password: Option<String>,
    },
}

#[derive(Debug, Args)]
pub struct AuthArgs {
    #[command(subcommand)]
    pub command: AuthCommand,
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    Login {
        #[arg(long)]
        server: String,
        #[arg(long)]
        username: Option<String>,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        device_name: Option<String>,
    },
    Logout {
        #[arg(long)]
        local_only: bool,
    },
    Status,
    Tokens {
        #[command(subcommand)]
        command: TokenCommand,
    },
    VaultSetup {
        #[arg(long)]
        passphrase: String,
        #[arg(long)]
        interactive_kdf: bool,
        #[arg(long)]
        sync_remote: bool,
        #[arg(long)]
        overwrite: bool,
    },
    VaultSync,
    SetPin {
        #[arg(long)]
        pin: String,
    },
    VerifyPin {
        #[arg(long)]
        pin: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum TokenCommand {
    List,
    Create {
        #[arg(long)]
        name: String,
        #[arg(long = "type", default_value = "pat")]
        token_type: String,
        #[arg(long = "scope", default_value = "items:read")]
        scopes: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        folder_scope: Vec<String>,
        #[arg(long)]
        expires_in: Option<u64>,
    },
    Revoke {
        id: String,
    },
}

pub async fn run_cli(cli: Cli) -> Result<(), CliError> {
    let paths = resolve_paths(cli.config_dir, cli.db, cli.blobs_dir);
    crate::config::ensure_parent_dir(&paths.db_path)?;
    fs::create_dir_all(&paths.blobs_dir)?;
    let saved_cfg = load_config(&paths.config_file)?;

    let server_override = cli.server.or_else(|| saved_cfg.server_url.clone());
    let token_override = cli.token.or_else(|| saved_cfg.token.clone());

    match cli.command {
        Command::Mcp(args) => {
            if !args.stdio {
                return Err(CliError::InvalidInput(
                    "pass --stdio to start the stdio MCP server".to_string(),
                ));
            }
            let passphrase = if let Some(path) = args.vault_passphrase_file {
                Some(
                    fs::read_to_string(path)?
                        .trim_end_matches(['\r', '\n'])
                        .to_string(),
                )
            } else {
                args.vault_passphrase
            };
            let storage = Storage::open(&paths.db_path)?;
            run_stdio(
                storage,
                McpServerConfig {
                    unlock_vault: args.unlock_vault,
                    vault_passphrase: passphrase,
                    folder_scope: args.folder_scope,
                },
            )
            .await
        }
        Command::New(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_new(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Get(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_get(
                &storage,
                args,
                server_override.as_deref(),
                token_override.as_deref(),
            )
            .await?;
            print_output(cli.json, &out)
        }
        Command::Edit(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_edit(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Ls(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_ls(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Search(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_search(
                &storage,
                args,
                server_override.as_deref(),
                token_override.as_deref(),
            )
            .await?;
            print_output(cli.json, &out)
        }
        Command::Sync(args) => {
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_sync(
                storage,
                &paths.blobs_dir,
                args,
                server_override.as_deref(),
                token_override.as_deref(),
            )
            .await?;
            print_output(cli.json, &out)
        }
        Command::Push(args) => {
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_push(
                storage,
                &paths.blobs_dir,
                args,
                server_override.as_deref(),
                token_override.as_deref(),
            )
            .await?;
            print_output(cli.json, &out)
        }
        Command::Export(args) => {
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_export(
                storage,
                &paths.blobs_dir,
                args,
                server_override.as_deref(),
                token_override.as_deref(),
                cli.json,
            )
            .await?;
            if !out.is_null() {
                print_output(cli.json, &out)?;
            }
            Ok(())
        }
        Command::Share(args) => {
            let out =
                cmd_share(args, server_override.as_deref(), token_override.as_deref()).await?;
            print_output(cli.json, &out)
        }
        Command::Auth(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_auth(
                &storage,
                &paths.config_file,
                saved_cfg,
                args,
                server_override,
                token_override,
            )
            .await?;
            print_output(cli.json, &out)
        }
    }
}

fn print_output(as_json: bool, value: &Value) -> Result<(), CliError> {
    if as_json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else if let Some(s) = value.as_str() {
        println!("{s}");
    } else {
        println!("{}", serde_json::to_string_pretty(value)?);
    }
    Ok(())
}

fn read_text_source(
    content: Option<String>,
    file: Option<PathBuf>,
    from_stdin: bool,
) -> Result<Option<String>, CliError> {
    if let Some(text) = content {
        return Ok(Some(text));
    }
    if let Some(path) = file {
        return Ok(Some(fs::read_to_string(path)?));
    }
    if from_stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        return Ok(Some(buf));
    }
    Ok(None)
}

fn cmd_new(storage: &Storage, args: NewArgs) -> Result<Value, CliError> {
    let kind = parse_item_kind(&args.kind)?;
    let content_opt = read_text_source(args.content, args.file, args.stdin)?;
    let title = args
        .title
        .or_else(|| args.url.clone())
        .ok_or_else(|| CliError::InvalidInput("title is required".to_string()))?;

    let mut metadata = None;
    if let Some(url) = &args.url {
        metadata = Some(json!({ "url": url }));
    }
    if let Some(body) = content_opt.as_deref() {
        if body.len() > MAX_INLINE_CONTENT_BYTES {
            return Err(CliError::InvalidInput(
                "content exceeds 256 KiB inline limit".to_string(),
            ));
        }
        if kind == ItemKind::Json {
            let _ = typica_formats::validate_json(body)?;
        }
    }

    let ts = now_ms();
    let item_id = args.id.unwrap_or(new_uuid()?);
    let tag_ids = resolve_or_create_tag_ids(storage, &args.tags, ts)?;

    let folder_is_vault = crate::config::is_vault_folder(storage, args.folder.as_deref())?;
    let encrypt = args.encrypt || folder_is_vault;

    let (stored_title, stored_content, encryption_mode, encryption_meta, stored_tags) = if encrypt {
        let pass = args.vault_passphrase.as_deref().ok_or_else(|| {
            CliError::VaultLocked("creating an E2EE item requires --vault-passphrase".to_string())
        })?;
        let (vmk, _) = unlock_vault_context(storage, pass)?;
        let (ph, enc_content, meta) =
            encrypt_item_fields(&vmk, &item_id, &title, content_opt.as_deref())?;
        (
            Some(ph),
            enc_content,
            EncryptionMode::E2eeV1,
            Some(meta),
            None,
        )
    } else {
        (
            Some(title.clone()),
            content_opt,
            EncryptionMode::None,
            None,
            if args.tags.is_empty() {
                None
            } else {
                Some(args.tags.clone())
            },
        )
    };

    let detail = storage.create_item(
        ItemCreate {
            id: Some(item_id.clone()),
            kind,
            title: stored_title,
            content_inline: stored_content,
            blob_sha256: None,
            mime_type: Some(kind.default_mime_type().to_string()),
            metadata,
            extracted_text: None,
            folder_id: args.folder,
            encryption_mode,
            encryption_meta,
            ai_index_status: None,
            pinned: Some(args.pinned),
            tags: stored_tags,
            tag_ids: if tag_ids.is_empty() {
                None
            } else {
                Some(tag_ids)
            },
        },
        "cli",
        ts,
    )?;

    sync_links_for_item(storage, &detail.item, None)?;
    enqueue_item_upsert(storage, &detail, None, ts)?;
    let reloaded = storage.get_item_detail(&item_id)?.unwrap_or(detail);
    Ok(serde_json::to_value(&reloaded)?)
}

async fn cmd_get(
    storage: &Storage,
    args: GetArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    if args.remote {
        let (client, base) = authed_http_client(server, token)?;
        let url = format!("{base}/v1/items/{}", args.id);
        let resp = client.get(&url).send().await?;
        return parse_json_response(resp).await;
    }

    let detail = storage
        .get_item_detail(&args.id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {}", args.id)))?;

    let vmk = if let Some(pass) = args.vault_passphrase.as_deref()
        && (args.unlock_vault || detail.item.encryption_mode == EncryptionMode::E2eeV1)
    {
        Some(unlock_vault_context(storage, pass)?.0)
    } else {
        None
    };

    let dec = decrypt_item_fields(storage, vmk.as_ref(), &detail.item, None)?;

    if args.jsonpath.is_some()
        || args.xpath.is_some()
        || args.lines.is_some()
        || args.fields.is_some()
        || args.filter.is_some()
    {
        let req = SliceRequest {
            jsonpath: args.jsonpath,
            xpath: args.xpath,
            lines: args.lines,
            fields: args.fields,
            filter: args.filter,
            max_chars: args.max_chars,
        };
        return slice_item(&detail.item, dec.content_inline.as_deref(), &req);
    }

    let mut out = serde_json::to_value(&detail)?;
    out["title"] = Value::String(dec.title);
    if let Some(content) = dec.content_inline {
        if let Some(max) = args.max_chars {
            let (sliced, total, truncated, next_offset) =
                crate::query::truncate_chars(&content, args.offset, max);
            out["content_inline"] = Value::String(sliced);
            out["truncated"] = Value::Bool(truncated);
            out["total_chars"] = json!(total);
            out["next_offset"] = json!(next_offset);
        } else {
            out["content_inline"] = Value::String(content);
        }
    }
    Ok(out)
}

fn cmd_edit(storage: &Storage, args: EditArgs) -> Result<Value, CliError> {
    if args.clear_folder && args.folder.is_some() {
        return Err(CliError::InvalidInput(
            "--folder and --clear-folder cannot be used together".to_string(),
        ));
    }
    let existing = storage
        .get_item_detail(&args.id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {}", args.id)))?;

    let effective_folder_id = if args.clear_folder {
        None
    } else {
        args.folder
            .as_deref()
            .or(existing.item.folder_id.as_deref())
    };
    let dest_is_vault = is_vault_folder(storage, effective_folder_id)?;
    let was_e2ee = existing.item.encryption_mode == EncryptionMode::E2eeV1;
    let should_be_e2ee = was_e2ee || dest_is_vault;

    if !was_e2ee && dest_is_vault && existing.item.blob_sha256.is_some() {
        return Err(CliError::InvalidInput(
            "cannot move unencrypted blob-backed item into a vault folder".to_string(),
        ));
    }

    let vmk = if should_be_e2ee {
        let pass = args.vault_passphrase.as_deref().ok_or_else(|| {
            CliError::VaultLocked(if was_e2ee {
                "editing an E2EE item requires --vault-passphrase".to_string()
            } else {
                "moving an item into a vault folder requires --vault-passphrase".to_string()
            })
        })?;
        Some(unlock_vault_context(storage, pass)?.0)
    } else {
        None
    };

    let current = decrypt_item_fields(storage, vmk.as_ref(), &existing.item, None)?;
    let replace_content = read_text_source(args.content, args.file, args.stdin)?;
    let replace_range = match (args.replace_old, args.replace_new) {
        (Some(old_t), Some(new_t)) => Some((old_t, new_t)),
        (None, None) => None,
        _ => {
            return Err(CliError::InvalidInput(
                "--replace-old and --replace-new must be passed together".to_string(),
            ));
        }
    };
    let json_patch = args
        .json_patch
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;

    let next_kind = args.kind.as_deref().map(parse_item_kind).transpose()?;
    let eff_kind = next_kind.unwrap_or(existing.item.kind);

    let next_body_opt = apply_content_edit(
        eff_kind,
        current.content_inline.as_deref().unwrap_or(""),
        &ContentEditSpec {
            replace_content,
            append: args.append,
            prepend: args.prepend,
            replace_range,
            json_patch,
        },
    )?;

    let ts = now_ms();
    let tag_ids = if !args.tags.is_empty() {
        Some(resolve_or_create_tag_ids(storage, &args.tags, ts)?)
    } else if !args.add_tags.is_empty() {
        let mut combined: Vec<String> = existing.tags.iter().map(|t| t.id.clone()).collect();
        for new_id in resolve_or_create_tag_ids(storage, &args.add_tags, ts)? {
            if !combined.contains(&new_id) {
                combined.push(new_id);
            }
        }
        Some(combined)
    } else {
        None
    };

    let pinned = if args.pin {
        Some(true)
    } else if args.unpin {
        Some(false)
    } else {
        None
    };
    let folder_id = if args.clear_folder {
        Some(None)
    } else {
        args.folder.map(Some)
    };

    let next_title = args.title.clone().unwrap_or_else(|| current.title.clone());
    let next_plain_body = next_body_opt.clone().or(current.content_inline);

    let (
        patch_title,
        patch_content,
        patch_enc_mode,
        patch_meta,
        patch_ai_status,
        patch_extracted_text,
    ) = if let Some(master_key) = &vmk {
        let (_, enc_content, meta) = encrypt_item_fields(
            master_key,
            &existing.item.id,
            &next_title,
            next_plain_body.as_deref(),
        )?;
        (
            Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
            Some(enc_content),
            if was_e2ee {
                None
            } else {
                Some(EncryptionMode::E2eeV1)
            },
            Some(Some(meta)),
            if was_e2ee {
                None
            } else {
                Some(AiIndexStatus::Disabled)
            },
            if was_e2ee { None } else { Some(None) },
        )
    } else {
        (args.title, next_body_opt.map(Some), None, None, None, None)
    };

    let updated = storage.patch_item(
        &existing.item.id,
        ItemPatch {
            kind: next_kind,
            title: patch_title,
            content_inline: patch_content,
            blob_sha256: None,
            mime_type: None,
            metadata: None,
            extracted_text: patch_extracted_text,
            folder_id,
            encryption_mode: patch_enc_mode,
            encryption_meta: patch_meta,
            ai_index_status: patch_ai_status,
            pinned,
            tags: None,
            tag_ids,
            base_revision: existing.item.revision,
        },
        "cli",
        ts,
    )?;

    sync_links_for_item(storage, &updated.item, None)?;
    enqueue_item_upsert(storage, &updated, Some(existing.item.revision), ts)?;

    let mut out = serde_json::to_value(&updated)?;
    out["title"] = Value::String(next_title);
    if vmk.is_some() {
        out["content_inline"] = json!(next_plain_body);
    }
    Ok(out)
}

fn cmd_ls(storage: &Storage, args: LsArgs) -> Result<Value, CliError> {
    match args.target {
        LsTarget::Folders => {
            let folders = storage.list_folders(args.folder.as_deref(), args.include_deleted)?;
            Ok(json!({ "count": folders.len(), "folders": folders }))
        }
        LsTarget::Tags => {
            let tags = storage.list_tags(None, args.include_deleted)?;
            Ok(json!({ "count": tags.len(), "tags": tags }))
        }
        LsTarget::Outbox => {
            let items = storage.peek_outbox(args.limit, now_ms() + 86_400_000)?;
            let total = storage.count_outbox_pending()?;
            Ok(json!({ "count": total, "mutations": items }))
        }
        LsTarget::Items => {
            let kind = args.kind.as_deref().map(parse_item_kind).transpose()?;
            let mut items = list_all_items(
                storage,
                ItemFilter {
                    folder_id: args.folder,
                    kind,
                    pinned: args.pinned.then_some(true),
                    include_deleted: args.include_deleted,
                    ..Default::default()
                },
            )?;
            if let Some(tag_name) = args.tag.as_deref() {
                let mut filtered = Vec::new();
                for item in items {
                    if let Some(detail) = storage.get_item_detail(&item.id)?
                        && detail.tags.iter().any(|t| t.name == tag_name)
                    {
                        filtered.push(item);
                    }
                }
                items = filtered;
            }
            let total = items.len();
            let paged: Vec<Item> = items
                .into_iter()
                .skip(args.offset)
                .take(args.limit)
                .collect();
            Ok(json!({ "total": total, "items": paged }))
        }
    }
}

async fn cmd_search(
    storage: &Storage,
    args: SearchArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    if args.remote {
        let (client, base) = authed_http_client(server, token)?;
        let mut body = json!({
            "query": args.query,
            "mode": args.mode,
            "limit": args.limit,
            "offset": args.offset
        });
        if let Some(kind) = args.kind {
            body["kind"] = Value::String(kind);
        }
        if let Some(folder) = args.folder {
            body["folder_id"] = Value::String(folder);
        }
        if !args.tags.is_empty() {
            body["tags"] = json!(args.tags);
        }
        let resp = client
            .post(format!("{base}/v1/search"))
            .json(&body)
            .send()
            .await?;
        return parse_json_response(resp).await;
    }

    let kind = args.kind.as_deref().map(parse_item_kind).transpose()?;
    let vault_index: Option<VaultSearchIndex> = if args.unlock_vault {
        let pass = args.vault_passphrase.as_deref().ok_or_else(|| {
            CliError::Auth("--unlock-vault requires --vault-passphrase".to_string())
        })?;
        Some(unlock_vault_context(storage, pass)?.1)
    } else {
        None
    };

    let res = storage.search_with_vault(
        &LocalSearchQuery {
            query: args.query,
            kinds: kind.into_iter().collect(),
            folder_id: args.folder,
            tags: args.tags,
            date_field: DateFilterField::default(),
            date_from: None,
            date_to: None,
            limit: args.limit,
            offset: args.offset,
        },
        vault_index.as_ref(),
    )?;

    Ok(json!({
        "query": res.query,
        "total": res.total,
        "results": res.results
    }))
}

fn build_sync_engine(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    server: Option<&str>,
    token: Option<&str>,
    blob_max_mb: u64,
) -> Result<SyncEngine, CliError> {
    let base_url = server.ok_or_else(|| {
        CliError::Auth(
            "server URL is not configured (run `typica auth login` or pass --server)".to_string(),
        )
    })?;
    let mut cfg = SyncClientConfig::new(base_url.to_string());
    if let Some(tok) = token {
        cfg.bearer_token = Some(tok.to_string());
    }
    let client = SyncHttpClient::new(cfg)?;
    let _ = (blobs_dir, blob_max_mb);
    Ok(SyncEngine::new(
        client,
        storage,
        SyncEngineConfig::default(),
    )?)
}

async fn cmd_sync(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: SyncArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    let engine = build_sync_engine(storage.clone(), blobs_dir, server, token, args.blob_max_mb)?;
    let (pulled, pushed_acked, pushed_rejected) = if args.pull_only {
        let p = engine.pull_now().await?;
        (p.entries_applied, 0usize, 0usize)
    } else if args.push_only {
        let ps = engine.push_now().await?;
        (
            0usize,
            ps.applied_count,
            ps.mutations_processed.saturating_sub(ps.applied_count),
        )
    } else {
        let rep = engine.sync_now().await?;
        let total_pulled = rep.initial_pull.entries_applied
            + rep.follow_up_pull.as_ref().map_or(0, |p| p.entries_applied);
        (
            total_pulled,
            rep.push.applied_count,
            rep.push
                .mutations_processed
                .saturating_sub(rep.push.applied_count),
        )
    };
    let seq = storage.last_synced_seq()?;
    let pending = storage.count_outbox_pending()?;
    Ok(json!({
        "pulled_changes": pulled,
        "pushed_acked": pushed_acked,
        "pushed_rejected": pushed_rejected,
        "last_synced_seq": seq,
        "outbox_pending": pending
    }))
}

fn infer_kind_from_path(path: &Path) -> (ItemKind, String) {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" => (ItemKind::Markdown, "text/markdown".to_string()),
        "txt" | "log" => (ItemKind::Plaintext, "text/plain".to_string()),
        "html" | "htm" => (ItemKind::Html, "text/html".to_string()),
        "json" => (ItemKind::Json, "application/json".to_string()),
        "jsonl" | "ndjson" => (ItemKind::Jsonl, "application/x-ndjson".to_string()),
        "xml" | "svg" => (ItemKind::Xml, "application/xml".to_string()),
        "png" => (ItemKind::Image, "image/png".to_string()),
        "jpg" | "jpeg" => (ItemKind::Image, "image/jpeg".to_string()),
        "webp" => (ItemKind::Image, "image/webp".to_string()),
        "gif" => (ItemKind::Image, "image/gif".to_string()),
        "mp3" => (ItemKind::Audio, "audio/mpeg".to_string()),
        "wav" => (ItemKind::Audio, "audio/wav".to_string()),
        "m4a" => (ItemKind::Audio, "audio/mp4".to_string()),
        "mp4" => (ItemKind::Video, "video/mp4".to_string()),
        "mov" => (ItemKind::Video, "video/quicktime".to_string()),
        _ => (ItemKind::File, "application/octet-stream".to_string()),
    }
}

async fn cmd_push(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: PushArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    let Some(file_path) = args.file else {
        let engine = build_sync_engine(storage.clone(), blobs_dir, server, token, 256)?;
        let pushed = engine.push_now().await?;
        let pending = storage.count_outbox_pending()?;
        return Ok(json!({
            "pushed_acked": pushed.applied_count,
            "pushed_rejected": pushed.mutations_processed.saturating_sub(pushed.applied_count),
            "outbox_pending": pending
        }));
    };

    if is_vault_folder(&storage, args.folder.as_deref())? {
        return Err(CliError::VaultLocked(
            "cannot push unencrypted items into a vault folder".to_string(),
        ));
    }

    let bytes = fs::read(&file_path)?;
    let (detected_kind, detected_mime) = infer_kind_from_path(&file_path);
    let kind = args
        .kind
        .as_deref()
        .map(parse_item_kind)
        .transpose()?
        .unwrap_or(detected_kind);
    let title = args.title.unwrap_or_else(|| {
        file_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("untitled")
            .to_string()
    });
    let ts = now_ms();
    let item_id = new_uuid()?;
    let tag_ids = resolve_or_create_tag_ids(&storage, &args.tags, ts)?;

    let is_text_inline = matches!(
        kind,
        ItemKind::Markdown
            | ItemKind::Plaintext
            | ItemKind::Html
            | ItemKind::Json
            | ItemKind::Jsonl
            | ItemKind::Xml
    ) && bytes.len() <= MAX_INLINE_CONTENT_BYTES;

    let (content_inline, blob_sha256, mime_type) = if is_text_inline {
        let text = String::from_utf8(bytes.clone())
            .map_err(|_| CliError::InvalidInput("text file is not valid UTF-8".to_string()))?;
        if kind == ItemKind::Json {
            let _ = typica_formats::validate_json(&text)?;
        }
        (Some(text), None, Some(kind.default_mime_type().to_string()))
    } else {
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let sha_hex = hex::encode(hasher.finalize());
        let r2_key = BlobMeta::r2_key_for_sha256(&sha_hex)?;
        let blob_meta = BlobMeta {
            sha256: sha_hex.clone(),
            r2_key,
            mime_type: detected_mime.clone(),
            byte_size: bytes.len() as u64,
            is_encrypted: false,
            thumb_r2_key: None,
            created_at: ts,
        };
        storage.upsert_blob_meta(&blob_meta)?;
        let cache = BlobCache::new(blobs_dir, 512 * 1024 * 1024)?;
        cache.put(&storage, Some(&sha_hex), &bytes, false, ts)?;
        if !args.local_only
            && let (Some(base), Some(tok)) = (server, token)
        {
            let engine = build_sync_engine(storage.clone(), blobs_dir, Some(base), Some(tok), 256)?;
            let _ = engine
                .upload_blob(&bytes, &detected_mime, false, None)
                .await?;
        }
        (None, Some(sha_hex), Some(detected_mime))
    };

    let detail = storage.create_item(
        ItemCreate {
            id: Some(item_id.clone()),
            kind,
            title: Some(title),
            content_inline,
            blob_sha256: blob_sha256.clone(),
            mime_type,
            metadata: None,
            extracted_text: None,
            folder_id: args.folder,
            encryption_mode: EncryptionMode::None,
            encryption_meta: None,
            ai_index_status: None,
            pinned: None,
            tags: if args.tags.is_empty() {
                None
            } else {
                Some(args.tags)
            },
            tag_ids: if tag_ids.is_empty() {
                None
            } else {
                Some(tag_ids)
            },
        },
        "cli",
        ts,
    )?;

    sync_links_for_item(&storage, &detail.item, None)?;
    enqueue_item_upsert(&storage, &detail, None, ts)?;
    let mut val = serde_json::to_value(&detail)?;
    if let Some(sha) = blob_sha256 {
        val["r2_key"] = Value::String(BlobMeta::r2_key_for_sha256(&sha)?);
    }
    Ok(val)
}

fn is_text_item_kind(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Markdown
            | ItemKind::Plaintext
            | ItemKind::Link
            | ItemKind::Html
            | ItemKind::Json
            | ItemKind::Jsonl
            | ItemKind::Xml
    )
}

fn extension_for_item(item: &Item) -> &'static str {
    match item.kind {
        ItemKind::Markdown => "md",
        ItemKind::Plaintext => "txt",
        ItemKind::Link => "url.txt",
        ItemKind::Html => "html",
        ItemKind::Json => "json",
        ItemKind::Jsonl => "jsonl",
        ItemKind::Xml => "xml",
        ItemKind::Image => match item.mime_type.as_str() {
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => "png",
        },
        ItemKind::Audio => match item.mime_type.as_str() {
            "audio/wav" => "wav",
            "audio/mp4" => "m4a",
            _ => "mp3",
        },
        ItemKind::Video => match item.mime_type.as_str() {
            "video/quicktime" => "mov",
            _ => "mp4",
        },
        ItemKind::File => "bin",
    }
}

fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }
    if out.is_empty() {
        "untitled".to_string()
    } else {
        out
    }
}

struct ExportBlobContext<'a> {
    storage: &'a Arc<Storage>,
    blobs_dir: &'a Path,
    cache: BlobCache,
    engine: Option<SyncEngine>,
    server: Option<&'a str>,
    token: Option<&'a str>,
    vmk: Option<&'a VaultMasterKey>,
    ts: i64,
}

impl<'a> ExportBlobContext<'a> {
    fn new(
        storage: &'a Arc<Storage>,
        blobs_dir: &'a Path,
        server: Option<&'a str>,
        token: Option<&'a str>,
        vmk: Option<&'a VaultMasterKey>,
        ts: i64,
    ) -> Result<Self, CliError> {
        let cache = BlobCache::new(blobs_dir, 512 * 1024 * 1024)?;
        Ok(Self {
            storage,
            blobs_dir,
            cache,
            engine: None,
            server,
            token,
            vmk,
            ts,
        })
    }

    async fn resolve(&mut self, item: &Item, sha256: &str) -> Result<Vec<u8>, String> {
        let raw_bytes = match self
            .cache
            .get(self.storage.as_ref(), sha256, self.ts)
            .map_err(|e| e.to_string())?
        {
            Some(bytes) => bytes,
            None => {
                let Some(srv) = self.server else {
                    return Err(
                        "blob not found in local cache and remote server is not configured"
                            .to_string(),
                    );
                };
                if self.engine.is_none() {
                    let engine = build_sync_engine(
                        self.storage.clone(),
                        self.blobs_dir,
                        Some(srv),
                        self.token,
                        512,
                    )
                    .map_err(|e| e.to_string())?;
                    self.engine = Some(engine);
                }
                let engine = self.engine.as_ref().expect("sync engine initialized");
                engine
                    .download_blob_cached(&self.cache, sha256, false)
                    .await
                    .map_err(|e| e.to_string())?
            }
        };

        if item.encryption_mode == EncryptionMode::E2eeV1 {
            let blob_encrypted = self
                .storage
                .get_blob_meta(sha256)
                .map_err(|e| e.to_string())?
                .is_none_or(|m| m.is_encrypted);
            if blob_encrypted {
                let master_key = self.vmk.ok_or_else(|| "vault is locked".to_string())?;
                let meta_val = item
                    .encryption_meta
                    .as_ref()
                    .ok_or_else(|| "missing encryption_meta".to_string())?;
                let meta: EncryptionMeta =
                    serde_json::from_value(meta_val.clone()).map_err(|e| e.to_string())?;
                let dek = unwrap_dek(master_key, &meta.wrapped_dek, &item.id)
                    .map_err(|e| e.to_string())?;
                return decrypt_item_blob(&dek, &item.id, &raw_bytes).map_err(|e| e.to_string());
            }
        }

        Ok(raw_bytes)
    }
}

async fn cmd_export(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: ExportArgs,
    server: Option<&str>,
    token: Option<&str>,
    as_json: bool,
) -> Result<Value, CliError> {
    let vmk = if args.unlock_vault {
        let pass = args.vault_passphrase.as_deref().ok_or_else(|| {
            CliError::Auth("--unlock-vault requires --vault-passphrase".to_string())
        })?;
        Some(unlock_vault_context(&storage, pass)?.0)
    } else {
        None
    };

    let items = list_all_items(
        &storage,
        ItemFilter {
            folder_id: args.folder,
            include_deleted: args.include_deleted,
            ..Default::default()
        },
    )?;

    let mut exported_items = Vec::new();
    for item in items {
        if vmk.is_none()
            && (item.encryption_mode == EncryptionMode::E2eeV1
                || is_vault_folder(&storage, item.folder_id.as_deref())?)
        {
            continue;
        }
        let dec = decrypt_item_fields(&storage, vmk.as_ref(), &item, None)?;
        let detail = storage.get_item_detail(&item.id)?;
        let tags: Vec<String> = detail
            .map(|d| d.tags.into_iter().map(|t| t.name).collect())
            .unwrap_or_default();
        exported_items.push((item, dec.title, dec.content_inline, tags));
    }

    let ts = now_ms();
    let mut blob_ctx =
        ExportBlobContext::new(&storage, blobs_dir, server, token, vmk.as_ref(), ts)?;
    let mut unavailable = Vec::new();

    match args.format {
        ExportFormat::Json => {
            let mut json_items = Vec::with_capacity(exported_items.len());
            for (item, title, mut body, tags) in exported_items {
                if body.is_none()
                    && let Some(sha) = item.blob_sha256.as_deref()
                    && is_text_item_kind(item.kind)
                {
                    match blob_ctx.resolve(&item, sha).await {
                        Ok(bytes) => match String::from_utf8(bytes) {
                            Ok(text) => body = Some(text),
                            Err(_) => unavailable.push(json!({
                                "item_id": item.id,
                                "title": title,
                                "blob_sha256": sha,
                                "reason": "blob content is not valid UTF-8 text"
                            })),
                        },
                        Err(reason) => unavailable.push(json!({
                            "item_id": item.id,
                            "title": title,
                            "blob_sha256": sha,
                            "reason": reason
                        })),
                    }
                }
                json_items.push(json!({
                    "id": item.id,
                    "kind": item.kind,
                    "mime_type": item.mime_type,
                    "title": title,
                    "content_inline": body,
                    "blob_sha256": item.blob_sha256,
                    "folder_id": item.folder_id,
                    "tags": tags,
                    "revision": item.revision,
                    "created_at": item.created_at,
                    "updated_at": item.updated_at
                }));
            }
            let bundle = json!({
                "exported_at": ts,
                "count": json_items.len(),
                "unavailable_count": unavailable.len(),
                "unavailable": unavailable,
                "items": json_items
            });
            if args.out_dir.as_os_str() == "-" {
                println!("{}", serde_json::to_string_pretty(&bundle)?);
                return Ok(Value::Null);
            }
            fs::create_dir_all(&args.out_dir)?;
            let out_file = args.out_dir.join("typica-export.json");
            fs::write(&out_file, serde_json::to_string_pretty(&bundle)?)?;
            if as_json {
                return Ok(json!({
                    "exported_count": bundle["count"],
                    "unavailable_count": bundle["unavailable_count"],
                    "unavailable": bundle["unavailable"],
                    "file": out_file.to_string_lossy()
                }));
            }
            Ok(bundle)
        }
        ExportFormat::Files | ExportFormat::Markdown => {
            fs::create_dir_all(&args.out_dir)?;
            let mut written = Vec::new();
            for (item, title, body, _tags) in exported_items {
                let short_id: String = item.id.chars().take(8).collect();
                let slug = sanitize_filename(&title);
                let (ext, bytes): (&str, Vec<u8>) = if let Some(text) = body {
                    let ext = if matches!(args.format, ExportFormat::Markdown) {
                        "md"
                    } else {
                        extension_for_item(&item)
                    };
                    (ext, text.into_bytes())
                } else if let Some(sha) = item.blob_sha256.as_deref() {
                    match blob_ctx.resolve(&item, sha).await {
                        Ok(raw) => {
                            let ext = if matches!(args.format, ExportFormat::Markdown)
                                && is_text_item_kind(item.kind)
                                && std::str::from_utf8(&raw).is_ok()
                            {
                                "md"
                            } else {
                                extension_for_item(&item)
                            };
                            (ext, raw)
                        }
                        Err(reason) => {
                            unavailable.push(json!({
                                "item_id": item.id,
                                "title": title,
                                "blob_sha256": sha,
                                "reason": reason
                            }));
                            continue;
                        }
                    }
                } else {
                    let ext = if matches!(args.format, ExportFormat::Markdown) {
                        "md"
                    } else {
                        extension_for_item(&item)
                    };
                    (ext, Vec::new())
                };

                let filename = format!("{short_id}-{slug}.{ext}");
                let dest = args.out_dir.join(&filename);
                fs::write(&dest, bytes)?;
                written.push(filename);
            }
            Ok(json!({
                "exported_count": written.len(),
                "files": written,
                "unavailable_count": unavailable.len(),
                "unavailable": unavailable
            }))
        }
    }
}

fn authed_http_client(
    server: Option<&str>,
    token: Option<&str>,
) -> Result<(reqwest::Client, String), CliError> {
    let base = server
        .ok_or_else(|| CliError::Auth("server URL is required".to_string()))?
        .trim_end_matches('/')
        .to_string();
    let tok = token.ok_or_else(|| CliError::Auth("bearer token is required".to_string()))?;
    let mut headers = reqwest::header::HeaderMap::new();
    let auth_val = reqwest::header::HeaderValue::from_str(&format!("Bearer {tok}"))
        .map_err(|e| CliError::InvalidInput(e.to_string()))?;
    headers.insert(reqwest::header::AUTHORIZATION, auth_val);
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()?;
    Ok((client, base))
}

async fn parse_json_response(resp: reqwest::Response) -> Result<Value, CliError> {
    let status = resp.status();
    let text = resp.text().await?;
    let parsed = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({ "raw": text }));
    if !status.is_success() {
        let msg = parsed
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or(&text)
            .to_string();
        return Err(CliError::Http(format!("HTTP {}: {msg}", status.as_u16())));
    }
    Ok(parsed)
}

async fn cmd_share(
    args: ShareArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    match args.command {
        ShareCommand::Create {
            item_id,
            slug,
            password,
            expires_in,
            allow_download,
            no_download,
        } => {
            let (client, base) = authed_http_client(server, token)?;
            let _ = allow_download;
            let allow = !no_download;
            let mut body = json!({
                "item_id": item_id,
                "allow_download": allow
            });
            if let Some(s) = slug {
                body["slug"] = Value::String(s);
            }
            if let Some(p) = password {
                body["password"] = Value::String(p);
            }
            if let Some(exp) = expires_in {
                body["expires_in_seconds"] = json!(exp);
            }
            let resp = client
                .post(format!("{base}/v1/shares"))
                .json(&body)
                .send()
                .await?;
            parse_json_response(resp).await
        }
        ShareCommand::Ls { item } => {
            let (client, base) = authed_http_client(server, token)?;
            let mut url = format!("{base}/v1/shares");
            if let Some(item_id) = item {
                url.push_str(&format!("?item_id={item_id}"));
            }
            let resp = client.get(url).send().await?;
            parse_json_response(resp).await
        }
        ShareCommand::Revoke { slug } => {
            let (client, base) = authed_http_client(server, token)?;
            let resp = client
                .delete(format!("{base}/v1/shares/{slug}"))
                .send()
                .await?;
            parse_json_response(resp).await
        }
        ShareCommand::Get { slug, password } => {
            let base = server
                .ok_or_else(|| CliError::Auth("server URL is required".to_string()))?
                .trim_end_matches('/');
            let client = reqwest::Client::new();
            let mut req = client.get(format!("{base}/s/{slug}"));
            if let Some(pass) = password {
                req = req.header("X-Share-Password", pass);
            }
            let resp = req.send().await?;
            parse_json_response(resp).await
        }
    }
}

async fn cmd_auth(
    storage: &Storage,
    config_file: &Path,
    mut saved_cfg: SavedConfig,
    args: AuthArgs,
    server: Option<String>,
    token: Option<String>,
) -> Result<Value, CliError> {
    match args.command {
        AuthCommand::Login {
            server: srv,
            username,
            password,
            token: pat,
            device_name,
        } => {
            let base = srv.trim_end_matches('/').to_string();
            let result = if let Some(tok) = pat {
                saved_cfg.server_url = Some(base.clone());
                saved_cfg.token = Some(tok);
                saved_cfg.username = username;
                save_config(config_file, &saved_cfg)?;
                json!({
                    "authenticated": true,
                    "server_url": base,
                    "token_type": "pat"
                })
            } else {
                let user = username.ok_or_else(|| {
                    CliError::InvalidInput("pass --username and --password, or --token".to_string())
                })?;
                let pass = password.ok_or_else(|| {
                    CliError::InvalidInput("pass --password with --username".to_string())
                })?;
                let client = reqwest::Client::new();
                let mut login_body = json!({
                    "username": user,
                    "password": pass
                });
                if let Some(dev) = device_name {
                    login_body["device_name"] = Value::String(dev);
                }
                let resp = client
                    .post(format!("{base}/v1/auth/login/password"))
                    .json(&login_body)
                    .send()
                    .await?;
                let payload = parse_json_response(resp).await?;
                let tok = payload["token"]
                    .as_str()
                    .ok_or_else(|| CliError::Auth("login response missing token".to_string()))?
                    .to_string();
                let tok_id = payload["token_id"].as_str().map(str::to_string);
                saved_cfg.server_url = Some(base);
                saved_cfg.token = Some(tok);
                saved_cfg.token_id = tok_id;
                saved_cfg.username = Some(user);
                save_config(config_file, &saved_cfg)?;
                payload
            };
            Ok(result)
        }
        AuthCommand::Logout { local_only } => {
            if !local_only && let (Some(srv), Some(tok)) = (server.as_deref(), token.as_deref()) {
                let (client, base) = authed_http_client(Some(srv), Some(tok))?;
                let _ = client.post(format!("{base}/v1/auth/logout")).send().await;
            }
            saved_cfg.token = None;
            saved_cfg.token_id = None;
            save_config(config_file, &saved_cfg)?;
            Ok(json!({ "ok": true, "logged_out": true }))
        }
        AuthCommand::Status => {
            let vault_configured = storage.get_sync_state(SYNC_STATE_VAULT_SALT)?.is_some()
                && storage.get_sync_state(SYNC_STATE_VAULT_CHECK)?.is_some();
            let pin_configured = storage.get_sync_state(SYNC_STATE_LOCAL_PIN_HASH)?.is_some();
            Ok(json!({
                "authenticated": token.is_some(),
                "server_url": server,
                "username": saved_cfg.username,
                "token_id": saved_cfg.token_id,
                "vault_configured": vault_configured,
                "pin_configured": pin_configured
            }))
        }
        AuthCommand::Tokens { command } => {
            let (client, base) = authed_http_client(server.as_deref(), token.as_deref())?;
            match command {
                TokenCommand::List => {
                    let resp = client.get(format!("{base}/v1/auth/tokens")).send().await?;
                    parse_json_response(resp).await
                }
                TokenCommand::Create {
                    name,
                    token_type,
                    scopes,
                    folder_scope,
                    expires_in,
                } => {
                    let mut token_body = json!({
                        "name": name,
                        "token_type": token_type,
                        "scopes": scopes
                    });
                    if !folder_scope.is_empty() {
                        token_body["folder_scope"] = json!(folder_scope);
                    }
                    if let Some(exp) = expires_in {
                        token_body["expires_in_seconds"] = json!(exp);
                    }
                    let resp = client
                        .post(format!("{base}/v1/auth/tokens"))
                        .json(&token_body)
                        .send()
                        .await?;
                    parse_json_response(resp).await
                }
                TokenCommand::Revoke { id } => {
                    let resp = client
                        .delete(format!("{base}/v1/auth/tokens/{id}"))
                        .send()
                        .await?;
                    parse_json_response(resp).await
                }
            }
        }
        AuthCommand::VaultSetup {
            passphrase,
            interactive_kdf,
            sync_remote,
            overwrite,
        } => {
            let already_configured = storage.get_sync_state(SYNC_STATE_VAULT_SALT)?.is_some()
                || storage.get_sync_state(SYNC_STATE_VAULT_CHECK)?.is_some();
            if already_configured && !overwrite {
                return Err(CliError::Conflict(
                    "vault is already configured locally; pass --overwrite to reset credentials"
                        .to_string(),
                ));
            }
            let has_encrypted = !storage
                .list_items(&ItemFilter {
                    encryption_mode: Some(EncryptionMode::E2eeV1),
                    include_deleted: true,
                    limit: 1,
                    offset: 0,
                    ..Default::default()
                })?
                .is_empty();
            if has_encrypted {
                return Err(CliError::Conflict(
                    "cannot overwrite vault credentials while encrypted items exist in storage"
                        .to_string(),
                ));
            }

            let params = if interactive_kdf {
                KdfParams::interactive()
            } else {
                KdfParams::default()
            };
            let bundle = setup_vault_credentials(&passphrase, params)?;
            let recovery_key_mnemonic = bundle.recovery_key.to_mnemonic()?;
            let recovery_key_base32 = bundle.recovery_key.to_base32_grouped();
            let _ = VaultSearchIndex::unlock_from_storage(storage, &bundle.vmk)?;

            if sync_remote {
                let (client, base) = authed_http_client(server.as_deref(), token.as_deref())?;
                let resp = client
                    .put(format!("{base}/v1/auth/vault/setup"))
                    .json(&json!({
                        "vault_kdf_salt": bundle.vault_kdf_salt,
                        "vault_key_check": bundle.vault_key_check,
                        "overwrite": overwrite
                    }))
                    .send()
                    .await?;
                let _ = parse_json_response(resp).await?;
            }

            let ts = now_ms();
            storage.set_sync_state(SYNC_STATE_VAULT_SALT, &bundle.vault_kdf_salt, ts)?;
            storage.set_sync_state(SYNC_STATE_VAULT_CHECK, &bundle.vault_key_check, ts)?;

            Ok(json!({
                "configured": true,
                "vault_kdf_salt": bundle.vault_kdf_salt,
                "vault_key_check": bundle.vault_key_check,
                "recovery_key_mnemonic": recovery_key_mnemonic,
                "recovery_key_base32": recovery_key_base32
            }))
        }
        AuthCommand::VaultSync => {
            let (client, base) = authed_http_client(server.as_deref(), token.as_deref())?;
            let resp = client
                .get(format!("{base}/v1/auth/vault/params"))
                .send()
                .await?;
            let payload = parse_json_response(resp).await?;
            if payload["configured"].as_bool() == Some(true)
                && let (Some(salt), Some(check)) = (
                    payload["vault_kdf_salt"].as_str(),
                    payload["vault_key_check"].as_str(),
                )
            {
                let ts = now_ms();
                storage.set_sync_state(SYNC_STATE_VAULT_SALT, salt, ts)?;
                storage.set_sync_state(SYNC_STATE_VAULT_CHECK, check, ts)?;
            }
            Ok(payload)
        }
        AuthCommand::SetPin { pin } => {
            let phc = hash_pin(&pin)?;
            storage.set_sync_state(SYNC_STATE_LOCAL_PIN_HASH, &phc, now_ms())?;
            Ok(json!({ "ok": true, "pin_configured": true }))
        }
        AuthCommand::VerifyPin { pin } => {
            let phc = storage
                .get_sync_state(SYNC_STATE_LOCAL_PIN_HASH)?
                .ok_or_else(|| CliError::NotFound("local PIN is not configured".to_string()))?;
            let valid = verify_pin(&pin, &phc)?;
            Ok(json!({ "valid": valid }))
        }
    }
}
