use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use typica_crypto::{
    EncryptionMeta, KdfParams, VaultMasterKey, decrypt_item_blob, hash_pin,
    setup_vault_credentials, unwrap_conflict_copy_dek, unwrap_dek, unwrap_vmk_with_recovery_key,
    verify_pin, verify_vault_key_check,
};
use typica_formats::{
    build_export_json_value, extension_for_item, is_text_item_kind, sanitize_filename_stem,
};
use typica_model::{
    AiIndexPolicy, AiIndexStatus, BlobMeta, ConfigEntry, ENCRYPTED_TITLE_PLACEHOLDER,
    EncryptionMode, FolderCreate, FolderPatch, Item, ItemCreate, ItemKind, ItemPatch, ItemRevision,
    MAX_INLINE_CONTENT_BYTES, PushMutation, SyncEntityType, SyncOp,
};
use typica_storage::{
    BlobCache, DateFilterField, ItemFilter, LocalSearchQuery, Storage, VaultSearchIndex,
    VaultTransitionOptions,
};
use typica_sync::{
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, IncompleteVaultRotation, RemoteSearchMode,
    RemoteSearchRequest, SyncClientConfig, SyncEngine, SyncEngineConfig, SyncError, SyncHttpClient,
    SyncNotification, WatchOptions, rotate_vault_local, rotate_vault_with_remote_sync,
};

use crate::config::{
    CliError, DecryptedItemView, SYNC_STATE_DEFAULT_KEY_ID, SYNC_STATE_LOCAL_PIN_HASH,
    SYNC_STATE_VAULT_CHECK, SYNC_STATE_VAULT_SALT, SYNC_STATE_VAULT_WRAPPED_RECOVERY, SavedConfig,
    decrypt_item_fields, encrypt_item_fields, enqueue_item_delete, enqueue_item_upsert,
    enqueue_item_upsert_clearing_deleted, enqueue_outbox_mutation,
    ensure_folder_move_preserves_vault_isolation, is_vault_folder, list_all_items, load_config,
    new_uuid, now_ms, parse_item_kind, parse_recovery_key, resolve_or_create_tag_ids,
    resolve_paths, save_config, sync_links_for_item, unlock_vault_context_with_credentials,
    unlock_vmk_with_credentials,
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
    #[command(visible_alias = "rm")]
    Delete(DeleteArgs),
    Revisions(RevisionsArgs),
    Restore(RestoreArgs),
    Ls(LsArgs),
    Folder(FolderArgs),
    Tag(TagArgs),
    Search(SearchArgs),
    Graph(GraphArgs),
    Ai(AiArgs),
    Config(ConfigArgs),
    Sync(SyncArgs),
    Push(PushArgs),
    Export(ExportArgs),
    Cache(CacheArgs),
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
    pub recovery_key: Option<String>,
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
    pub recovery_key: Option<String>,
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
    #[arg(short = 'o', long)]
    pub output: Option<PathBuf>,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub recovery_key: Option<String>,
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
    #[arg(long)]
    pub recovery_key: Option<String>,
}

#[derive(Debug, Args)]
pub struct DeleteArgs {
    pub id: String,
    #[arg(long)]
    pub permanent: bool,
}

#[derive(Debug, Args)]
pub struct RevisionsArgs {
    pub id: String,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub recovery_key: Option<String>,
}

#[derive(Debug, Args)]
pub struct RestoreArgs {
    pub id: String,
    pub revision: u64,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub recovery_key: Option<String>,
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

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliAiIndexPolicy {
    Inherit,
    Enabled,
    Disabled,
}

impl From<CliAiIndexPolicy> for AiIndexPolicy {
    fn from(policy: CliAiIndexPolicy) -> Self {
        match policy {
            CliAiIndexPolicy::Inherit => Self::Inherit,
            CliAiIndexPolicy::Enabled => Self::Enabled,
            CliAiIndexPolicy::Disabled => Self::Disabled,
        }
    }
}

#[derive(Debug, Args)]
pub struct FolderArgs {
    #[command(subcommand)]
    pub command: FolderCommand,
}

#[derive(Debug, Subcommand)]
pub enum FolderCommand {
    Ls {
        #[arg(long, alias = "folder", alias = "parent-id")]
        parent: Option<String>,
        #[arg(long)]
        include_deleted: bool,
    },
    New {
        name: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long, alias = "parent-id")]
        parent: Option<String>,
        #[arg(long)]
        icon: Option<String>,
        #[arg(long, default_value_t = 0)]
        sort_order: i64,
        #[arg(long, alias = "is-vault")]
        vault: bool,
        #[arg(long, alias = "ai-index-policy", value_enum)]
        ai_policy: Option<CliAiIndexPolicy>,
    },
    Update {
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, alias = "parent-id")]
        parent: Option<String>,
        #[arg(long)]
        clear_parent: bool,
        #[arg(long)]
        icon: Option<String>,
        #[arg(long)]
        clear_icon: bool,
        #[arg(long)]
        sort_order: Option<i64>,
        #[arg(long, alias = "ai-index-policy", value_enum)]
        ai_policy: Option<CliAiIndexPolicy>,
    },
    Rm {
        id: String,
        #[arg(long)]
        permanent: bool,
    },
}

#[derive(Debug, Args)]
pub struct TagArgs {
    #[command(subcommand)]
    pub command: TagCommand,
}

#[derive(Debug, Subcommand)]
pub enum TagCommand {
    Ls {
        #[arg(short = 'q', long)]
        query: Option<String>,
        #[arg(long)]
        include_deleted: bool,
    },
    New {
        name: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        color: Option<String>,
    },
    Rm {
        id: String,
        #[arg(long)]
        permanent: bool,
    },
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
    pub recovery_key: Option<String>,
    #[arg(long)]
    pub remote: bool,
}

#[derive(Debug, Args)]
pub struct GraphArgs {
    #[arg(long)]
    pub folder: Option<String>,
    #[arg(long)]
    pub remote: bool,
    #[arg(long)]
    pub include_vault: bool,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub recovery_key: Option<String>,
}

#[derive(Debug, Args)]
pub struct AiArgs {
    #[command(subcommand)]
    pub command: AiCommand,
}

#[derive(Debug, Subcommand)]
pub enum AiCommand {
    Status {
        item_id: String,
    },
    Reindex {
        item_id: String,
    },
    Policy {
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        #[arg(long, conflicts_with = "enable")]
        disable: bool,
        #[arg(long)]
        base_revision: Option<u64>,
        #[arg(long)]
        local: bool,
    },
}

#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    Get {
        key: String,
        #[arg(long)]
        local: bool,
    },
    Set {
        key: String,
        value: String,
        #[arg(long)]
        base_revision: Option<u64>,
        #[arg(long)]
        local: bool,
    },
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    #[arg(long)]
    pub pull_only: bool,
    #[arg(long)]
    pub push_only: bool,
    #[arg(long, default_value_t = 256)]
    pub blob_max_mb: u64,
    #[arg(long)]
    pub unlock_vault: bool,
    #[arg(long, env = "TYPICA_VAULT_PASSPHRASE")]
    pub vault_passphrase: Option<String>,
    #[arg(long)]
    pub recovery_key: Option<String>,
    #[arg(long)]
    pub watch: bool,
    #[arg(long)]
    pub max_events: Option<usize>,
    #[arg(long)]
    pub watch_timeout_secs: Option<u64>,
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
    #[arg(long)]
    pub recovery_key: Option<String>,
}

#[derive(Debug, Args)]
pub struct CacheArgs {
    #[command(subcommand)]
    pub command: CacheCommand,
}

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    Stats,
    Evict {
        #[arg(long)]
        max_bytes: Option<u64>,
    },
    Pin {
        sha256: String,
        #[arg(long)]
        unpin: bool,
    },
    Clear {
        #[arg(long)]
        all: bool,
    },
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
    Passkeys {
        #[command(subcommand)]
        command: PasskeyCommand,
    },
    ChangePassword {
        #[arg(long)]
        current_password: String,
        #[arg(long)]
        new_password: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        revoke_other_sessions: bool,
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
    VaultVerifyRecovery {
        #[arg(long)]
        recovery_key: Option<String>,
        #[arg(long)]
        recovery_key_file: Option<PathBuf>,
    },
    VaultRecoveryExport {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    VaultRecoveryImport {
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        wrapped_vmk: Option<String>,
        #[arg(long)]
        vault_kdf_salt: Option<String>,
        #[arg(long)]
        vault_key_check: Option<String>,
    },
    VaultRotate {
        #[arg(long)]
        old_passphrase: Option<String>,
        #[arg(long)]
        recovery_key: Option<String>,
        #[arg(long)]
        recovery_key_file: Option<PathBuf>,
        #[arg(long)]
        new_passphrase: String,
        #[arg(long)]
        interactive_kdf: bool,
        #[arg(long)]
        sync_remote: bool,
    },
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
        #[arg(long = "type", alias = "token-type", default_value = "pat")]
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

#[derive(Debug, Subcommand)]
pub enum PasskeyCommand {
    List,
    Revoke {
        #[arg(long)]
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
            let passphrase =
                resolve_file_or_inline_secret(args.vault_passphrase, args.vault_passphrase_file)?;
            let storage = Storage::open(&paths.db_path)?;
            run_stdio(
                storage,
                McpServerConfig {
                    unlock_vault: args.unlock_vault,
                    vault_passphrase: passphrase,
                    recovery_key: args.recovery_key,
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
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_get(
                storage,
                &paths.blobs_dir,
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
        Command::Delete(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_delete(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Revisions(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_revisions(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Restore(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_restore(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Ls(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_ls(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Folder(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_folder(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Tag(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_tag(&storage, args)?;
            print_output(cli.json, &out)
        }
        Command::Search(args) => {
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_search(
                storage,
                &paths.blobs_dir,
                args,
                server_override.as_deref(),
                token_override.as_deref(),
            )
            .await?;
            print_output(cli.json, &out)
        }
        Command::Graph(args) => {
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_graph(
                storage,
                &paths.blobs_dir,
                args,
                server_override.as_deref(),
                token_override.as_deref(),
            )
            .await?;
            print_output(cli.json, &out)
        }
        Command::Ai(args) => {
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_ai(
                storage,
                &paths.blobs_dir,
                args,
                server_override.as_deref(),
                token_override.as_deref(),
            )
            .await?;
            print_output(cli.json, &out)
        }
        Command::Config(args) => {
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_config(
                storage,
                &paths.blobs_dir,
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
                cli.json,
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
        Command::Cache(args) => {
            let storage = Storage::open(&paths.db_path)?;
            let out = cmd_cache(&storage, &paths.blobs_dir, args)?;
            print_output(cli.json, &out)
        }
        Command::Auth(args) => {
            let storage = Arc::new(Storage::open(&paths.db_path)?);
            let out = cmd_auth(
                storage,
                &paths.blobs_dir,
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

fn resolve_file_or_inline_secret(
    inline: Option<String>,
    file: Option<PathBuf>,
) -> Result<Option<String>, CliError> {
    if let Some(path) = file {
        Ok(Some(
            fs::read_to_string(path)?
                .trim_end_matches(['\r', '\n'])
                .to_string(),
        ))
    } else {
        Ok(inline)
    }
}

fn resolve_exclusive_secret(
    inline: Option<String>,
    file: Option<PathBuf>,
    flag_name: &str,
) -> Result<Option<String>, CliError> {
    if inline.is_some() && file.is_some() {
        return Err(CliError::InvalidInput(format!(
            "pass either {flag_name} or {flag_name}-file, not both"
        )));
    }
    resolve_file_or_inline_secret(inline, file)
}

fn collect_conflict_item_ids(push: &typica_sync::OutboxPushReport) -> Vec<String> {
    push.outcomes
        .iter()
        .filter_map(|outcome| match &outcome.kind {
            typica_sync::PushOutcomeKind::Conflict {
                conflict_item_id, ..
            } => conflict_item_id.clone(),
            _ => None,
        })
        .collect()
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
        if args.vault_passphrase.is_none() && args.recovery_key.is_none() {
            return Err(CliError::VaultLocked(
                "creating an E2EE item requires --vault-passphrase or --recovery-key".to_string(),
            ));
        }
        let vmk = unlock_vmk_with_credentials(
            storage,
            args.vault_passphrase.as_deref(),
            args.recovery_key.as_deref(),
        )?;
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
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: GetArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    if args.remote {
        if args.output.is_some() {
            return Err(CliError::InvalidInput(
                "--remote cannot be combined with --output".to_string(),
            ));
        }
        let (client, base) = authed_http_client(server, token)?;
        let url = format!("{base}/v1/items/{}", args.id);
        let resp = client.get(&url).send().await?;
        return parse_json_response(resp).await;
    }

    let detail = storage
        .get_item_detail(&args.id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {}", args.id)))?;

    let vmk = if (args.vault_passphrase.is_some() || args.recovery_key.is_some())
        && (args.unlock_vault || detail.item.encryption_mode == EncryptionMode::E2eeV1)
    {
        Some(unlock_vmk_with_credentials(
            storage.as_ref(),
            args.vault_passphrase.as_deref(),
            args.recovery_key.as_deref(),
        )?)
    } else {
        None
    };

    let mut dec = decrypt_item_fields(storage.as_ref(), vmk.as_ref(), &detail.item, None)?;

    if let Some(out_path) = args.output {
        if detail.item.encryption_mode == EncryptionMode::E2eeV1 && vmk.is_none() {
            return Err(CliError::VaultLocked(
                "exporting an E2EE item requires --vault-passphrase or --recovery-key".to_string(),
            ));
        }
        let bytes = if let Some(sha) = detail.item.blob_sha256.as_deref() {
            let mut blob_ctx =
                ExportBlobContext::new(&storage, blobs_dir, server, token, vmk.as_ref(), now_ms())?;
            blob_ctx
                .resolve(&detail.item, sha)
                .await
                .map_err(|reason| {
                    CliError::NotFound(format!("failed to resolve blob {sha}: {reason}"))
                })?
        } else {
            dec.content_inline
                .as_deref()
                .unwrap_or_default()
                .as_bytes()
                .to_vec()
        };
        crate::config::ensure_parent_dir(&out_path)?;
        fs::write(&out_path, &bytes)?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let sha256_hex = hex::encode(hasher.finalize());
        let mut out = serde_json::to_value(&detail)?;
        out["title"] = Value::String(dec.title);
        out["output_path"] = Value::String(out_path.to_string_lossy().to_string());
        out["bytes_written"] = json!(bytes.len());
        out["sha256"] = json!(sha256_hex);
        return Ok(out);
    }

    let needs_text_body = args.jsonpath.is_some()
        || args.xpath.is_some()
        || args.lines.is_some()
        || args.fields.is_some()
        || args.filter.is_some();
    if needs_text_body
        && dec.content_inline.is_none()
        && let Some(sha) = detail.item.blob_sha256.as_deref()
        && is_text_item_kind(detail.item.kind)
    {
        let mut blob_ctx =
            ExportBlobContext::new(&storage, blobs_dir, server, token, vmk.as_ref(), now_ms())?;
        let bytes = blob_ctx
            .resolve(&detail.item, sha)
            .await
            .map_err(|reason| {
                CliError::NotFound(format!("failed to resolve blob {sha}: {reason}"))
            })?;
        let text = String::from_utf8(bytes).map_err(|_| {
            CliError::InvalidInput("blob content is not valid UTF-8 text".to_string())
        })?;
        dec.content_inline = Some(text);
    }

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
        if args.vault_passphrase.is_none() && args.recovery_key.is_none() {
            return Err(CliError::VaultLocked(if was_e2ee {
                "editing an E2EE item requires --vault-passphrase or --recovery-key".to_string()
            } else {
                "moving an item into a vault folder requires --vault-passphrase or --recovery-key"
                    .to_string()
            }));
        }
        Some(unlock_vmk_with_credentials(
            storage,
            args.vault_passphrase.as_deref(),
            args.recovery_key.as_deref(),
        )?)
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

    let item_patch = ItemPatch {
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
    };
    let transitioned_to_e2ee = !was_e2ee && vmk.is_some();
    let updated = if let Some(master_key) = (!was_e2ee).then_some(vmk.as_ref()).flatten() {
        let mutation_id = new_uuid()?;
        storage.patch_item_for_vault_transition(
            &existing.item.id,
            item_patch,
            "cli",
            ts,
            VaultTransitionOptions {
                vmk: master_key,
                key_id: SYNC_STATE_DEFAULT_KEY_ID,
                client_mutation_id: &mutation_id,
                fallback_base_revision: None,
            },
        )?
    } else {
        storage.patch_item(&existing.item.id, item_patch, "cli", ts)?
    };

    sync_links_for_item(storage, &updated.item, None)?;
    if !transitioned_to_e2ee {
        enqueue_item_upsert(storage, &updated, Some(existing.item.revision), ts)?;
    }

    let mut out = serde_json::to_value(&updated)?;
    out["title"] = Value::String(next_title);
    if vmk.is_some() {
        out["content_inline"] = json!(next_plain_body);
    }
    Ok(out)
}

fn resolve_optional_vault_vmk(
    storage: &Storage,
    needs_vault: bool,
    unlock_vault: bool,
    vault_passphrase: Option<&str>,
    recovery_key: Option<&str>,
    locked_msg: &str,
) -> Result<Option<VaultMasterKey>, CliError> {
    if needs_vault {
        if vault_passphrase.is_none() && recovery_key.is_none() {
            return Err(CliError::VaultLocked(locked_msg.to_string()));
        }
        Ok(Some(unlock_vmk_with_credentials(
            storage,
            vault_passphrase,
            recovery_key,
        )?))
    } else if unlock_vault {
        Ok(Some(unlock_vmk_with_credentials(
            storage,
            vault_passphrase,
            recovery_key,
        )?))
    } else {
        Ok(None)
    }
}

fn decrypt_revision_fields(
    storage: &Storage,
    vmk: Option<&VaultMasterKey>,
    item: &Item,
    rev: &ItemRevision,
) -> Result<DecryptedItemView, CliError> {
    let mut candidate = item.clone();
    candidate.title = rev.title.clone();
    candidate.content_inline = rev.content_inline.clone();
    candidate.encryption_mode = rev.encryption_mode;
    candidate.encryption_meta = rev.encryption_meta.clone();
    decrypt_item_fields(storage, vmk, &candidate, None)
}

fn cmd_delete(storage: &Storage, args: DeleteArgs) -> Result<Value, CliError> {
    let existing = storage
        .get_item(&args.id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {}", args.id)))?;
    if !args.permanent && existing.deleted_at.is_some() {
        return Err(CliError::NotFound(format!("item not found: {}", args.id)));
    }
    let ts = now_ms();
    storage.delete_item(&args.id, args.permanent, "cli", ts)?;
    enqueue_item_delete(storage, &args.id, existing.revision, args.permanent, ts)?;
    Ok(json!({
        "deleted": true,
        "id": args.id,
        "permanent": args.permanent
    }))
}

fn cmd_revisions(storage: &Storage, args: RevisionsArgs) -> Result<Value, CliError> {
    let item = storage
        .get_item(&args.id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {}", args.id)))?;
    let mut revisions = storage.list_item_revisions(&args.id)?;
    let in_vault = is_vault_folder(storage, item.folder_id.as_deref())?;
    let needs_vault = item.encryption_mode == EncryptionMode::E2eeV1
        || in_vault
        || revisions
            .iter()
            .any(|rev| rev.encryption_mode == EncryptionMode::E2eeV1);
    let vmk = resolve_optional_vault_vmk(
        storage,
        needs_vault,
        args.unlock_vault,
        args.vault_passphrase.as_deref(),
        args.recovery_key.as_deref(),
        "vault is locked: E2EE item revisions require --vault-passphrase or --recovery-key",
    )?;
    if let Some(master_key) = vmk.as_ref() {
        for rev in &mut revisions {
            if rev.encryption_mode == EncryptionMode::E2eeV1 {
                let dec = decrypt_revision_fields(storage, Some(master_key), &item, rev)?;
                rev.title = dec.title;
                rev.content_inline = dec.content_inline;
            }
        }
    }
    Ok(json!({
        "item_id": args.id,
        "count": revisions.len(),
        "revisions": revisions
    }))
}

fn cmd_restore(storage: &Storage, args: RestoreArgs) -> Result<Value, CliError> {
    let existing = storage
        .get_item(&args.id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {}", args.id)))?;
    let target_rev = storage
        .get_item_revision(&args.id, args.revision)?
        .ok_or_else(|| {
            CliError::NotFound(format!(
                "item revision not found: {}@{}",
                args.id, args.revision
            ))
        })?;
    let in_vault = is_vault_folder(storage, existing.folder_id.as_deref())?;
    let needs_vault = existing.encryption_mode == EncryptionMode::E2eeV1
        || target_rev.encryption_mode == EncryptionMode::E2eeV1
        || in_vault;
    let vmk = resolve_optional_vault_vmk(
        storage,
        needs_vault,
        args.unlock_vault,
        args.vault_passphrase.as_deref(),
        args.recovery_key.as_deref(),
        "vault is locked: restoring an E2EE item revision requires --vault-passphrase or --recovery-key",
    )?;

    let ts = now_ms();
    let should_encrypt_plain_rev = (in_vault || existing.encryption_mode == EncryptionMode::E2eeV1)
        && target_rev.encryption_mode == EncryptionMode::None;
    if should_encrypt_plain_rev {
        if in_vault && target_rev.blob_sha256.is_some() {
            return Err(CliError::InvalidInput(
                "cannot restore unencrypted blob-backed revision inside a vault folder".to_string(),
            ));
        }
        let master_key = vmk.as_ref().ok_or_else(|| {
            CliError::VaultLocked(
                "vault is locked: restoring an E2EE item revision requires --vault-passphrase or --recovery-key"
                    .to_string(),
            )
        })?;
        let (ph, enc_content, meta_val) = encrypt_item_fields(
            master_key,
            &args.id,
            &target_rev.title,
            target_rev.content_inline.as_deref(),
        )?;
        let transitioned_to_e2ee = existing.encryption_mode == EncryptionMode::None;
        let restored = if existing.deleted_at.is_none() {
            let item_patch = ItemPatch {
                base_revision: existing.revision,
                folder_id: None,
                kind: target_rev.kind,
                mime_type: target_rev.mime_type,
                title: Some(ph),
                content_inline: Some(enc_content),
                blob_sha256: Some(target_rev.blob_sha256),
                metadata: Some(target_rev.metadata),
                extracted_text: Some(None),
                encryption_mode: Some(EncryptionMode::E2eeV1),
                encryption_meta: Some(Some(meta_val)),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            };
            if transitioned_to_e2ee {
                let mutation_id = new_uuid()?;
                storage.patch_item_for_vault_transition(
                    &args.id,
                    item_patch,
                    "owner",
                    ts,
                    VaultTransitionOptions {
                        vmk: master_key,
                        key_id: SYNC_STATE_DEFAULT_KEY_ID,
                        client_mutation_id: &mutation_id,
                        fallback_base_revision: None,
                    },
                )?
            } else {
                storage.patch_item(&args.id, item_patch, "owner", ts)?
            }
        } else {
            let raw_restored =
                storage.restore_item_revision(&args.id, args.revision, "owner", ts)?;
            let item_patch = ItemPatch {
                base_revision: raw_restored.item.revision,
                folder_id: None,
                kind: None,
                mime_type: None,
                title: Some(ph),
                content_inline: Some(enc_content),
                blob_sha256: None,
                metadata: None,
                extracted_text: Some(None),
                encryption_mode: Some(EncryptionMode::E2eeV1),
                encryption_meta: Some(Some(meta_val)),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            };
            let mutation_id = new_uuid()?;
            storage.patch_item_for_vault_transition(
                &args.id,
                item_patch,
                "owner",
                ts,
                VaultTransitionOptions {
                    vmk: master_key,
                    key_id: SYNC_STATE_DEFAULT_KEY_ID,
                    client_mutation_id: &mutation_id,
                    fallback_base_revision: Some(existing.revision),
                },
            )?
        };
        sync_links_for_item(storage, &restored.item, None)?;
        if !transitioned_to_e2ee && existing.deleted_at.is_none() {
            enqueue_item_upsert(storage, &restored, Some(existing.revision), ts)?;
        }
        let mut out = serde_json::to_value(&restored)?;
        out["title"] = Value::String(target_rev.title);
        out["content_inline"] = json!(target_rev.content_inline);
        return Ok(out);
    }

    if target_rev.encryption_mode == EncryptionMode::E2eeV1 {
        let _ = decrypt_revision_fields(storage, vmk.as_ref(), &existing, &target_rev)?;
    }

    let restored = storage.restore_item_revision(&args.id, args.revision, "owner", ts)?;
    sync_links_for_item(storage, &restored.item, None)?;
    enqueue_item_upsert_clearing_deleted(
        storage,
        &restored,
        Some(existing.revision),
        existing.deleted_at.is_some(),
        ts,
    )?;

    let mut out = serde_json::to_value(&restored)?;
    if restored.item.encryption_mode == EncryptionMode::E2eeV1 {
        let dec = decrypt_item_fields(storage, vmk.as_ref(), &restored.item, None)?;
        out["title"] = Value::String(dec.title);
        out["content_inline"] = json!(dec.content_inline);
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

fn cmd_folder(storage: &Storage, args: FolderArgs) -> Result<Value, CliError> {
    match args.command {
        FolderCommand::Ls {
            parent,
            include_deleted,
        } => {
            let folders = storage.list_folders(parent.as_deref(), include_deleted)?;
            Ok(json!({ "count": folders.len(), "folders": folders }))
        }
        FolderCommand::New {
            name,
            id,
            parent,
            icon,
            sort_order,
            vault,
            ai_policy,
        } => {
            let ts = now_ms();
            let folder_id = id.unwrap_or(new_uuid()?);
            let normalized_icon = icon.map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_owned())
                }
            });
            let created = storage.create_folder(
                FolderCreate {
                    id: Some(folder_id),
                    parent_id: parent.map(Some),
                    name,
                    icon: normalized_icon,
                    sort_order: Some(sort_order),
                    is_vault: Some(vault),
                    ai_index_policy: ai_policy.map(Into::into),
                },
                ts,
            )?;
            enqueue_outbox_mutation(
                storage,
                SyncEntityType::Folder,
                &created.id,
                SyncOp::Upsert,
                None,
                Some(serde_json::to_value(&created)?),
                ts,
            )?;
            Ok(serde_json::to_value(&created)?)
        }
        FolderCommand::Update {
            id,
            name,
            parent,
            clear_parent,
            icon,
            clear_icon,
            sort_order,
            ai_policy,
        } => {
            if clear_parent && parent.is_some() {
                return Err(CliError::InvalidInput(
                    "--parent and --clear-parent cannot be used together".to_string(),
                ));
            }
            if clear_icon && icon.is_some() {
                return Err(CliError::InvalidInput(
                    "--icon and --clear-icon cannot be used together".to_string(),
                ));
            }
            if !clear_parent && let Some(ref pid) = parent {
                ensure_folder_move_preserves_vault_isolation(storage, &id, pid)?;
            }
            let parent_id = if clear_parent {
                Some(None)
            } else {
                parent.map(Some)
            };
            let normalized_icon = if clear_icon {
                Some(None)
            } else {
                icon.map(|raw| {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_owned())
                    }
                })
            };
            let ts = now_ms();
            let updated = storage.patch_folder(
                &id,
                FolderPatch {
                    parent_id,
                    name,
                    icon: normalized_icon,
                    sort_order,
                    is_vault: None,
                    ai_index_policy: ai_policy.map(Into::into),
                },
                ts,
            )?;
            enqueue_outbox_mutation(
                storage,
                SyncEntityType::Folder,
                &updated.id,
                SyncOp::Upsert,
                None,
                Some(serde_json::to_value(&updated)?),
                ts,
            )?;
            Ok(serde_json::to_value(&updated)?)
        }
        FolderCommand::Rm { id, permanent } => {
            let ts = now_ms();
            storage.delete_folder(&id, permanent, ts)?;
            enqueue_outbox_mutation(
                storage,
                SyncEntityType::Folder,
                &id,
                SyncOp::Delete,
                Some(permanent),
                None,
                ts,
            )?;
            Ok(json!({
                "ok": true,
                "id": id,
                "permanent": permanent,
                "deleted_at": ts
            }))
        }
    }
}

fn cmd_tag(storage: &Storage, args: TagArgs) -> Result<Value, CliError> {
    match args.command {
        TagCommand::Ls {
            query,
            include_deleted,
        } => {
            let tags = storage.list_tags(query.as_deref(), include_deleted)?;
            Ok(json!({ "count": tags.len(), "tags": tags }))
        }
        TagCommand::New { name, id, color } => {
            let ts = now_ms();
            let created = storage.create_tag(id.as_deref(), &name, color.as_deref(), ts)?;
            enqueue_outbox_mutation(
                storage,
                SyncEntityType::Tag,
                &created.id,
                SyncOp::Upsert,
                None,
                Some(serde_json::to_value(&created)?),
                ts,
            )?;
            Ok(serde_json::to_value(&created)?)
        }
        TagCommand::Rm { id, permanent } => {
            let ts = now_ms();
            storage.delete_tag(&id, permanent, ts)?;
            enqueue_outbox_mutation(
                storage,
                SyncEntityType::Tag,
                &id,
                SyncOp::Delete,
                Some(permanent),
                None,
                ts,
            )?;
            Ok(json!({
                "ok": true,
                "id": id,
                "permanent": permanent,
                "deleted_at": ts
            }))
        }
    }
}

async fn cmd_search(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: SearchArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    let kind = args.kind.as_deref().map(parse_item_kind).transpose()?;
    if args.remote {
        let mode = RemoteSearchMode::from_str(&args.mode)?;
        let engine = build_authed_sync_engine(storage, blobs_dir, server, token, 256)?;
        let res = engine
            .remote_search(&RemoteSearchRequest {
                query: args.query,
                mode,
                folder_id: args.folder,
                kind,
                tags: args.tags,
                limit: args.limit,
                offset: args.offset,
            })
            .await?;
        return Ok(serde_json::to_value(res)?);
    }

    let vault_index: Option<VaultSearchIndex> = if args.unlock_vault {
        Some(
            unlock_vault_context_with_credentials(
                &storage,
                args.vault_passphrase.as_deref(),
                args.recovery_key.as_deref(),
                None,
            )?
            .1,
        )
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

async fn cmd_graph(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: GraphArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    if args.remote {
        if args.include_vault || args.unlock_vault {
            return Err(CliError::InvalidInput(
                "--remote cannot be combined with --include-vault or --unlock-vault".to_string(),
            ));
        }
        let engine = build_authed_sync_engine(storage, blobs_dir, server, token, 256)?;
        let snapshot = engine.fetch_remote_graph(args.folder.as_deref()).await?;
        return Ok(serde_json::to_value(snapshot)?);
    }

    let vmk = if args.unlock_vault {
        Some(unlock_vmk_with_credentials(
            &storage,
            args.vault_passphrase.as_deref(),
            args.recovery_key.as_deref(),
        )?)
    } else {
        None
    };
    let allow_vault = args.include_vault || args.unlock_vault;
    let snapshot = storage
        .query_graph_decrypted(args.folder.as_deref(), vmk.as_ref().filter(|_| allow_vault))?;
    Ok(serde_json::to_value(snapshot)?)
}

fn ensure_local_item_ai_eligible(storage: &Storage, item_id: &str) -> Result<(), CliError> {
    let trimmed = item_id.trim();
    if trimmed.is_empty() {
        return Err(CliError::InvalidInput(
            "item_id must not be empty".to_string(),
        ));
    }
    if storage.is_item_vault_scoped(trimmed)? {
        return Err(CliError::InvalidInput(format!(
            "encrypted or vault-scoped item {trimmed} is excluded from remote AI indexing"
        )));
    }
    Ok(())
}

async fn cmd_ai(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: AiArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    match args.command {
        AiCommand::Status { item_id } => {
            ensure_local_item_ai_eligible(&storage, &item_id)?;
            let engine = build_authed_sync_engine(storage, blobs_dir, server, token, 256)?;
            let status = engine.get_ai_index_status(&item_id).await?;
            Ok(serde_json::to_value(status)?)
        }
        AiCommand::Reindex { item_id } => {
            ensure_local_item_ai_eligible(&storage, &item_id)?;
            let engine = build_authed_sync_engine(storage, blobs_dir, server, token, 256)?;
            let res = engine.trigger_ai_reindex(&item_id).await?;
            Ok(serde_json::to_value(res)?)
        }
        AiCommand::Policy {
            enable,
            disable,
            base_revision,
            local,
        } => {
            let desired = match (enable, disable) {
                (true, false) => Some(true),
                (false, true) => Some(false),
                (false, false) => None,
                (true, true) => {
                    return Err(CliError::InvalidInput(
                        "--enable and --disable cannot be used together".to_string(),
                    ));
                }
            };
            if desired.is_none() && base_revision.is_some() {
                return Err(CliError::InvalidInput(
                    "--base-revision requires --enable or --disable".to_string(),
                ));
            }
            if local {
                return match desired {
                    Some(enabled) => {
                        let entry = set_local_config_with_outbox(
                            &storage,
                            AI_GLOBAL_ENABLED_KEY,
                            Value::Bool(enabled),
                            base_revision,
                        )?;
                        Ok(serde_json::to_value(AiGlobalPolicy::from_config_entry(
                            Some(&entry),
                        ))?)
                    }
                    None => {
                        let entry = storage.get_config(AI_GLOBAL_ENABLED_KEY)?;
                        Ok(serde_json::to_value(AiGlobalPolicy::from_config_entry(
                            entry.as_ref(),
                        ))?)
                    }
                };
            }
            let engine = build_authed_sync_engine(storage, blobs_dir, server, token, 256)?;
            let policy = match desired {
                Some(enabled) => engine.set_ai_global_enabled(enabled, base_revision).await?,
                None => engine.get_ai_global_enabled().await?,
            };
            Ok(serde_json::to_value(policy)?)
        }
    }
}

async fn cmd_config(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: ConfigArgs,
    server: Option<&str>,
    token: Option<&str>,
) -> Result<Value, CliError> {
    match args.command {
        ConfigCommand::Get { key, local } => {
            let trimmed = validate_cli_config_key(&key)?;
            let entry = if local {
                storage.get_config(trimmed)?
            } else {
                let engine = build_authed_sync_engine(storage, blobs_dir, server, token, 256)?;
                engine.get_remote_config(trimmed).await?
            };
            let entry = entry
                .ok_or_else(|| CliError::NotFound(format!("config entry not found: {trimmed}")))?;
            Ok(serde_json::to_value(entry)?)
        }
        ConfigCommand::Set {
            key,
            value,
            base_revision,
            local,
        } => {
            let trimmed = validate_cli_config_key(&key)?;
            let parsed_val: Value = serde_json::from_str(&value)?;
            let entry = if local {
                set_local_config_with_outbox(&storage, trimmed, parsed_val, base_revision)?
            } else {
                let engine = build_authed_sync_engine(storage, blobs_dir, server, token, 256)?;
                engine
                    .put_remote_config(trimmed, &value, base_revision)
                    .await?
            };
            Ok(serde_json::to_value(entry)?)
        }
    }
}

fn validate_cli_config_key(key: &str) -> Result<&str, CliError> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(CliError::InvalidInput(
            "config key must be between 1 and 128 characters".to_string(),
        ));
    }
    Ok(trimmed)
}

fn set_local_config_with_outbox(
    storage: &Storage,
    key: &str,
    value: Value,
    base_revision: Option<u64>,
) -> Result<ConfigEntry, CliError> {
    let trimmed = key.trim();
    let ts = now_ms();
    let effective_base_revision = match base_revision {
        Some(rev) => Some(rev),
        None => storage.get_config(trimmed)?.map(|entry| entry.revision),
    };
    let entry = storage.set_config(trimmed, value, effective_base_revision, ts)?;
    let mutation = PushMutation {
        client_mutation_id: new_uuid()?,
        entity_type: SyncEntityType::Config,
        entity_id: Some(entry.key.clone()),
        op: SyncOp::Upsert,
        base_revision: effective_base_revision,
        permanent: None,
        data: Some(serde_json::to_value(&entry)?),
        payload: None,
    };
    storage.enqueue_outbox(&mutation, ts)?;
    Ok(entry)
}

fn build_authed_sync_engine(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    server: Option<&str>,
    token: Option<&str>,
    blob_max_mb: u64,
) -> Result<SyncEngine, CliError> {
    let _ = token.ok_or_else(|| CliError::Auth("bearer token is required".to_string()))?;
    build_sync_engine(storage, blobs_dir, server, token, blob_max_mb)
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
    let engine_cfg = SyncEngineConfig {
        blobs_dir: Some(blobs_dir.to_path_buf()),
        blob_max_bytes: blob_max_mb.saturating_mul(1024 * 1024),
        ..SyncEngineConfig::default()
    };
    Ok(SyncEngine::new(client, storage, engine_cfg)?)
}

fn emit_watch_stderr(as_json: bool, note: &SyncNotification) {
    let line = match note {
        SyncNotification::Connected { reconnect_attempt } => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "connected",
                    "reconnect_attempt": reconnect_attempt
                }))
                .unwrap_or_default()
            } else {
                format!("watch: connected (reconnect_attempt={reconnect_attempt})")
            }
        }
        SyncNotification::WsEvent(ev) => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "ws_event",
                    "seq": ev.seq,
                    "entity_type": ev.entity_type,
                    "entity_id": ev.entity_id,
                    "op": ev.op
                }))
                .unwrap_or_default()
            } else {
                format!(
                    "watch: ws_event seq={} entity={:?}:{} op={:?}",
                    ev.seq, ev.entity_type, ev.entity_id, ev.op
                )
            }
        }
        SyncNotification::GapDetected {
            expected_min_seq,
            received_seq,
        } => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "gap_detected",
                    "expected_min_seq": expected_min_seq,
                    "received_seq": received_seq
                }))
                .unwrap_or_default()
            } else {
                format!(
                    "watch: gap_detected expected_min_seq={expected_min_seq} received_seq={received_seq}"
                )
            }
        }
        SyncNotification::PongSeqBehind {
            local_seq,
            remote_seq,
        } => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "pong_seq_behind",
                    "local_seq": local_seq,
                    "remote_seq": remote_seq
                }))
                .unwrap_or_default()
            } else {
                format!("watch: pong_seq_behind local_seq={local_seq} remote_seq={remote_seq}")
            }
        }
        SyncNotification::DeltaSynced(rep) => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "delta_synced",
                    "starting_seq": rep.starting_seq,
                    "latest_seq": rep.latest_seq,
                    "entries_applied": rep.entries_applied,
                    "items_upserted": rep.items_upserted,
                    "items_deleted": rep.items_deleted
                }))
                .unwrap_or_default()
            } else {
                format!(
                    "watch: delta_synced seq={}->{} entries={}",
                    rep.starting_seq, rep.latest_seq, rep.entries_applied
                )
            }
        }
        SyncNotification::OutboxPushed(rep) => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "outbox_pushed",
                    "applied_count": rep.applied_count,
                    "conflict_count": rep.conflict_count,
                    "failed_count": rep.failed_count,
                    "latest_seq": rep.latest_seq
                }))
                .unwrap_or_default()
            } else {
                format!(
                    "watch: outbox_pushed applied={} conflicts={} failed={}",
                    rep.applied_count, rep.conflict_count, rep.failed_count
                )
            }
        }
        SyncNotification::Disconnected { reason } => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "disconnected",
                    "reason": reason
                }))
                .unwrap_or_default()
            } else {
                format!("watch: disconnected ({reason})")
            }
        }
        SyncNotification::Reconnecting { attempt, delay_ms } => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "reconnecting",
                    "attempt": attempt,
                    "delay_ms": delay_ms
                }))
                .unwrap_or_default()
            } else {
                format!("watch: reconnecting attempt={attempt} delay_ms={delay_ms}")
            }
        }
        SyncNotification::Error { message } => {
            if as_json {
                serde_json::to_string(&json!({
                    "event": "error",
                    "message": message
                }))
                .unwrap_or_default()
            } else {
                format!("watch: error {message}")
            }
        }
    };
    if !line.is_empty() {
        eprintln!("{line}");
    }
}

async fn cmd_sync(
    storage: Arc<Storage>,
    blobs_dir: &Path,
    args: SyncArgs,
    server: Option<&str>,
    token: Option<&str>,
    as_json: bool,
) -> Result<Value, CliError> {
    if args.pull_only && args.push_only {
        return Err(CliError::InvalidInput(
            "--pull-only and --push-only cannot be combined".to_string(),
        ));
    }
    if args.push_only && args.watch {
        return Err(CliError::InvalidInput(
            "--push-only and --watch cannot be combined".to_string(),
        ));
    }
    if !args.watch && (args.max_events.is_some() || args.watch_timeout_secs.is_some()) {
        return Err(CliError::InvalidInput(
            "--max-events and --watch-timeout-secs require --watch".to_string(),
        ));
    }
    let engine = build_sync_engine(storage.clone(), blobs_dir, server, token, args.blob_max_mb)?;
    if args.unlock_vault {
        let vmk = unlock_vmk_with_credentials(
            &storage,
            args.vault_passphrase.as_deref(),
            args.recovery_key.as_deref(),
        )?;
        if !args.pull_only {
            let e2ee_items = list_all_items(
                &storage,
                ItemFilter {
                    encryption_mode: Some(EncryptionMode::E2eeV1),
                    include_deleted: false,
                    ..Default::default()
                },
            )?;
            let ts = now_ms();
            for item in e2ee_items {
                let has_source_id = item
                    .encryption_meta
                    .as_ref()
                    .and_then(|m| m.get("source_item_id"))
                    .and_then(|v| v.as_str())
                    .is_some();
                if has_source_id {
                    let _ = storage.rekey_verified_conflict_copy_at(&vmk, &item.id, ts)?;
                }
            }
        }
        engine.set_vault_master_key(Some(vmk));
    }
    if args.watch {
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let watch_rep = Arc::new(engine)
            .watch_with_callback(
                WatchOptions {
                    pull_only: args.pull_only,
                    max_events: args.max_events,
                    timeout: args.watch_timeout_secs.map(std::time::Duration::from_secs),
                },
                shutdown_rx,
                |note| emit_watch_stderr(as_json, note),
            )
            .await?;
        let eviction = BlobCache::new(blobs_dir, args.blob_max_mb.saturating_mul(1024 * 1024))?
            .evict_to_budget_for_sync(&storage)?;
        let seq = storage.last_synced_seq()?;
        let pending = storage.count_outbox_pending()?;
        return Ok(json!({
            "watched": true,
            "pulled_changes": watch_rep.entries_applied,
            "pushed_acked": watch_rep.pushed_acked,
            "pushed_rejected": watch_rep.pushed_rejected,
            "pushed_conflicts": watch_rep.pushed_conflicts,
            "conflict_item_ids": watch_rep.conflict_item_ids,
            "events_received": watch_rep.events_received,
            "deltas_pulled": watch_rep.deltas_pulled,
            "reconnect_count": watch_rep.reconnect_count,
            "stop_reason": watch_rep.stop_reason,
            "last_synced_seq": seq,
            "outbox_pending": pending,
            "cache_evicted_blobs": eviction.evicted_sha256s.len(),
            "cache_evicted_bytes": eviction.evicted_bytes
        }));
    }
    let (pulled, pushed_acked, pushed_rejected, pushed_conflicts, conflict_item_ids) =
        if args.pull_only {
            let p = engine.pull_now().await?;
            (p.entries_applied, 0usize, 0usize, 0usize, Vec::new())
        } else if args.push_only {
            let ps = engine.push_now().await?;
            (
                0usize,
                ps.applied_count,
                ps.mutations_processed.saturating_sub(ps.applied_count),
                ps.conflict_count,
                collect_conflict_item_ids(&ps),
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
                rep.push.conflict_count,
                collect_conflict_item_ids(&rep.push),
            )
        };
    let eviction = BlobCache::new(blobs_dir, args.blob_max_mb.saturating_mul(1024 * 1024))?
        .evict_to_budget_for_sync(&storage)?;
    let seq = storage.last_synced_seq()?;
    let pending = storage.count_outbox_pending()?;
    Ok(json!({
        "pulled_changes": pulled,
        "pushed_acked": pushed_acked,
        "pushed_rejected": pushed_rejected,
        "pushed_conflicts": pushed_conflicts,
        "conflict_item_ids": conflict_item_ids,
        "last_synced_seq": seq,
        "outbox_pending": pending,
        "cache_evicted_blobs": eviction.evicted_sha256s.len(),
        "cache_evicted_bytes": eviction.evicted_bytes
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
            "pushed_conflicts": pushed.conflict_count,
            "conflict_item_ids": collect_conflict_item_ids(&pushed),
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
                let (dek, aad_item_id) = if let Some(src) =
                    meta.source_item_id.as_deref().filter(|src| *src != item.id)
                {
                    self.storage
                        .authorize_e2ee_source_item(item, src, None)
                        .map_err(|e| e.to_string())?;
                    let dek = unwrap_conflict_copy_dek(master_key, &item.id, src, &meta)
                        .map_err(|e| e.to_string())?;
                    (dek, src)
                } else {
                    let dek = unwrap_dek(master_key, &meta.wrapped_dek, &item.id)
                        .map_err(|e| e.to_string())?;
                    (dek, item.id.as_str())
                };
                return decrypt_item_blob(&dek, aad_item_id, &raw_bytes).map_err(|e| e.to_string());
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
        Some(unlock_vmk_with_credentials(
            &storage,
            args.vault_passphrase.as_deref(),
            args.recovery_key.as_deref(),
        )?)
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
                json_items.push(build_export_json_value(
                    &item,
                    &title,
                    body.as_deref(),
                    &tags,
                ));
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
                let slug = sanitize_filename_stem(&title, "untitled");
                let (ext, bytes): (&str, Vec<u8>) = if let Some(text) = body {
                    let ext = if matches!(args.format, ExportFormat::Markdown) {
                        "md"
                    } else {
                        extension_for_item(item.kind, &item.mime_type)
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
                                extension_for_item(item.kind, &item.mime_type)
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
                        extension_for_item(item.kind, &item.mime_type)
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

fn encode_path_segment(raw: &str) -> String {
    if raw == "." || raw == ".." {
        return raw.replace('.', "%2E");
    }
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn parse_json_response(resp: reqwest::Response) -> Result<Value, CliError> {
    let status = resp.status();
    let text = resp.text().await?;
    let parsed = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({ "raw": text }));
    if !status.is_success() {
        let err_str = parsed
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let msg_str = parsed
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let msg = match (err_str, msg_str) {
            (Some(e), Some(m)) if e != m => format!("{e}: {m}"),
            (Some(_), Some(m)) => m.to_string(),
            (None, Some(m)) => m.to_string(),
            (Some(e), None) => e.to_string(),
            (None, None) => text.clone(),
        };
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

fn cmd_cache(storage: &Storage, blobs_dir: &Path, args: CacheArgs) -> Result<Value, CliError> {
    match args.command {
        CacheCommand::Stats => {
            let cache = BlobCache::new(blobs_dir, 512 * 1024 * 1024)?;
            let stats = cache.stats(storage)?;
            Ok(serde_json::to_value(stats)?)
        }
        CacheCommand::Evict { max_bytes } => {
            let budget = max_bytes.unwrap_or(512 * 1024 * 1024);
            let cache = BlobCache::new(blobs_dir, budget)?;
            let report = cache.evict_to_budget(storage)?;
            Ok(serde_json::to_value(report)?)
        }
        CacheCommand::Pin { sha256, unpin } => {
            let cache = BlobCache::new(blobs_dir, 512 * 1024 * 1024)?;
            let pinned = !unpin;
            let found = cache.pin(storage, &sha256, pinned)?;
            Ok(json!({
                "sha256": sha256,
                "pinned": pinned,
                "found": found
            }))
        }
        CacheCommand::Clear { all } => {
            if all {
                let cache = BlobCache::new(blobs_dir, 512 * 1024 * 1024)?;
                let entries = cache.list_entries(storage)?;
                let mut evicted_sha256s = Vec::new();
                let mut evicted_bytes = 0u64;
                for entry in entries {
                    if cache.remove(storage, &entry.sha256)? {
                        evicted_sha256s.push(entry.sha256);
                        evicted_bytes = evicted_bytes.saturating_add(entry.byte_size);
                    }
                }
                let remaining = cache.stats(storage)?.total_bytes;
                Ok(json!({
                    "cleared_count": evicted_sha256s.len(),
                    "evicted_sha256s": evicted_sha256s,
                    "evicted_bytes": evicted_bytes,
                    "remaining_bytes": remaining
                }))
            } else {
                let cache = BlobCache::new(blobs_dir, 0)?;
                let report = cache.evict_to_budget(storage)?;
                Ok(json!({
                    "cleared_count": report.evicted_sha256s.len(),
                    "evicted_sha256s": report.evicted_sha256s,
                    "evicted_bytes": report.evicted_bytes,
                    "remaining_bytes": report.remaining_bytes
                }))
            }
        }
    }
}

async fn cmd_auth(
    storage: Arc<Storage>,
    blobs_dir: &Path,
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
            let vault_recovery_available = storage
                .get_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY)?
                .is_some();
            let pin_configured = storage.get_sync_state(SYNC_STATE_LOCAL_PIN_HASH)?.is_some();
            Ok(json!({
                "authenticated": token.is_some(),
                "server_url": server,
                "username": saved_cfg.username,
                "token_id": saved_cfg.token_id,
                "vault_configured": vault_configured,
                "vault_recovery_available": vault_recovery_available,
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
                    let is_session = token_type.trim().eq_ignore_ascii_case("session");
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
                    if is_session && resp.status() == reqwest::StatusCode::FORBIDDEN {
                        let err = parse_json_response(resp).await.unwrap_err();
                        let msg = err.to_string();
                        if msg.to_ascii_lowercase().contains("owner session") {
                            return Err(err);
                        }
                        return Err(CliError::Http(format!(
                            "{msg}: issuing session tokens requires an owner session"
                        )));
                    }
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
        AuthCommand::Passkeys { command } => match command {
            PasskeyCommand::List => {
                let (client, base) = authed_http_client(server.as_deref(), token.as_deref())?;
                let resp = client
                    .get(format!("{base}/v1/auth/passkeys"))
                    .send()
                    .await?;
                parse_json_response(resp).await
            }
            PasskeyCommand::Revoke { id } => {
                let trimmed = id.trim();
                if trimmed.is_empty() {
                    return Err(CliError::InvalidInput(
                        "passkey --id cannot be empty".to_string(),
                    ));
                }
                if trimmed == "." || trimmed == ".." {
                    return Err(CliError::InvalidInput(
                        "passkey --id cannot be '.' or '..'".to_string(),
                    ));
                }
                let (client, base) = authed_http_client(server.as_deref(), token.as_deref())?;
                let encoded_id = encode_path_segment(trimmed);
                let resp = client
                    .delete(format!("{base}/v1/auth/passkeys/{encoded_id}"))
                    .send()
                    .await?;
                parse_json_response(resp).await
            }
        },
        AuthCommand::ChangePassword {
            current_password,
            new_password,
            revoke_other_sessions,
        } => {
            if current_password.trim().is_empty() {
                return Err(CliError::InvalidInput(
                    "--current-password cannot be empty".to_string(),
                ));
            }
            if new_password.chars().count() < 8 {
                return Err(CliError::InvalidInput(
                    "--new-password must be at least 8 characters".to_string(),
                ));
            }
            let (client, base) = authed_http_client(server.as_deref(), token.as_deref())?;
            let resp = client
                .put(format!("{base}/v1/auth/password"))
                .json(&json!({
                    "current_password": current_password,
                    "new_password": new_password,
                    "revoke_other_sessions": revoke_other_sessions
                }))
                .send()
                .await?;
            parse_json_response(resp).await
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
            let _ = VaultSearchIndex::unlock_from_storage(&storage, &bundle.vmk)?;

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
            storage.set_sync_state(
                SYNC_STATE_VAULT_WRAPPED_RECOVERY,
                &bundle.wrapped_vmk_by_recovery,
                ts,
            )?;

            Ok(json!({
                "configured": true,
                "vault_kdf_salt": bundle.vault_kdf_salt,
                "vault_key_check": bundle.vault_key_check,
                "wrapped_vmk_by_recovery": bundle.wrapped_vmk_by_recovery,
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
                let prev_salt = storage.get_sync_state(SYNC_STATE_VAULT_SALT)?;
                let prev_check = storage.get_sync_state(SYNC_STATE_VAULT_CHECK)?;
                let params_changed =
                    prev_salt.as_deref() != Some(salt) || prev_check.as_deref() != Some(check);
                let ts = now_ms();
                storage.set_sync_state(SYNC_STATE_VAULT_SALT, salt, ts)?;
                storage.set_sync_state(SYNC_STATE_VAULT_CHECK, check, ts)?;
                if params_changed && (prev_salt.is_some() || prev_check.is_some()) {
                    storage.delete_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY)?;
                }
            }
            Ok(payload)
        }
        AuthCommand::VaultVerifyRecovery {
            recovery_key,
            recovery_key_file,
        } => {
            let raw = resolve_exclusive_secret(recovery_key, recovery_key_file, "--recovery-key")?
                .ok_or_else(|| {
                    CliError::InvalidInput("pass --recovery-key or --recovery-key-file".to_string())
                })?;
            let (rk, format) = parse_recovery_key(&raw)?;
            let check = storage
                .get_sync_state(SYNC_STATE_VAULT_CHECK)?
                .ok_or_else(|| CliError::VaultLocked("vault key check is missing".to_string()))?;
            let wrapped = storage
                .get_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY)?
                .ok_or_else(|| {
                    CliError::VaultLocked(
                        "vault wrapped recovery key is missing locally".to_string(),
                    )
                })?;
            let valid = match unwrap_vmk_with_recovery_key(&rk, &wrapped) {
                Ok(vmk) => verify_vault_key_check(&vmk, &check)?,
                Err(_) => false,
            };
            Ok(json!({
                "valid": valid,
                "format": format
            }))
        }
        AuthCommand::VaultRecoveryExport { out } => {
            let salt = storage
                .get_sync_state(SYNC_STATE_VAULT_SALT)?
                .ok_or_else(|| {
                    CliError::VaultLocked("vault is not configured locally".to_string())
                })?;
            let check = storage
                .get_sync_state(SYNC_STATE_VAULT_CHECK)?
                .ok_or_else(|| CliError::VaultLocked("vault key check is missing".to_string()))?;
            let wrapped = storage
                .get_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY)?
                .ok_or_else(|| {
                    CliError::VaultLocked(
                        "vault wrapped recovery key is missing locally".to_string(),
                    )
                })?;
            let mut payload = json!({
                "version": "e2ee_v1",
                "vault_kdf_salt": salt,
                "vault_key_check": check,
                "wrapped_vmk_by_recovery": wrapped
            });
            if let Some(out_path) = out {
                crate::config::ensure_parent_dir(&out_path)?;
                let encoded = serde_json::to_string_pretty(&payload)?;
                fs::write(&out_path, format!("{encoded}\n"))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&out_path, fs::Permissions::from_mode(0o600))?;
                }
                payload["exported"] = json!(true);
                payload["path"] = Value::String(out_path.to_string_lossy().to_string());
            }
            Ok(payload)
        }
        AuthCommand::VaultRecoveryImport {
            file,
            wrapped_vmk,
            vault_kdf_salt,
            vault_key_check,
        } => {
            if (file.is_some() && wrapped_vmk.is_some())
                || (file.is_none() && wrapped_vmk.is_none())
            {
                return Err(CliError::InvalidInput(
                    "pass either --file or --wrapped-vmk".to_string(),
                ));
            }
            let (wrapped, imp_salt, imp_check) = if let Some(path) = file {
                if vault_kdf_salt.is_some() || vault_key_check.is_some() {
                    return Err(CliError::InvalidInput(
                        "--vault-kdf-salt and --vault-key-check cannot be combined with --file"
                            .to_string(),
                    ));
                }
                let raw = fs::read_to_string(path)?;
                let v: Value = serde_json::from_str(&raw)?;
                if let Some(ver) = v["version"].as_str()
                    && ver != "e2ee_v1"
                {
                    return Err(CliError::InvalidInput(format!(
                        "unsupported recovery bundle version: {ver}"
                    )));
                }
                let wrapped = v["wrapped_vmk_by_recovery"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        CliError::InvalidInput(
                            "recovery bundle missing wrapped_vmk_by_recovery".to_string(),
                        )
                    })?
                    .to_string();
                let s = v["vault_kdf_salt"].as_str().map(str::to_string);
                let c = v["vault_key_check"].as_str().map(str::to_string);
                (wrapped, s, c)
            } else {
                let w = wrapped_vmk
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        CliError::InvalidInput("--wrapped-vmk cannot be empty".to_string())
                    })?;
                (w, vault_kdf_salt, vault_key_check)
            };

            let local_salt = storage.get_sync_state(SYNC_STATE_VAULT_SALT)?;
            let local_check = storage.get_sync_state(SYNC_STATE_VAULT_CHECK)?;
            if let (Some(local_s), Some(imp_s)) = (local_salt.as_deref(), imp_salt.as_deref())
                && local_s != imp_s
            {
                return Err(CliError::Conflict(
                    "imported vault_kdf_salt does not match local vault params; run `typica auth vault-sync` first"
                        .to_string(),
                ));
            }
            if let (Some(local_c), Some(imp_c)) = (local_check.as_deref(), imp_check.as_deref())
                && local_c != imp_c
            {
                return Err(CliError::Conflict(
                    "imported vault_key_check does not match local vault params; run `typica auth vault-sync` first"
                        .to_string(),
                ));
            }

            let effective_salt = imp_salt.or(local_salt).ok_or_else(|| {
                CliError::InvalidInput(
                    "vault_kdf_salt is not present locally; supply recovery bundle or run `typica auth vault-sync`"
                        .to_string(),
                )
            })?;
            let effective_check = imp_check.or(local_check).ok_or_else(|| {
                CliError::InvalidInput(
                    "vault_key_check is not present locally; supply recovery bundle or run `typica auth vault-sync`"
                        .to_string(),
                )
            })?;

            let ts = now_ms();
            storage.set_sync_state(SYNC_STATE_VAULT_SALT, &effective_salt, ts)?;
            storage.set_sync_state(SYNC_STATE_VAULT_CHECK, &effective_check, ts)?;
            storage.set_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY, &wrapped, ts)?;

            Ok(json!({
                "imported": true,
                "vault_kdf_salt": effective_salt,
                "vault_key_check": effective_check
            }))
        }
        AuthCommand::VaultRotate {
            old_passphrase,
            recovery_key,
            recovery_key_file,
            new_passphrase,
            interactive_kdf,
            sync_remote,
        } => {
            let resolved_recovery =
                resolve_exclusive_secret(recovery_key, recovery_key_file, "--recovery-key")?;
            if old_passphrase.is_none() && resolved_recovery.is_none() {
                return Err(CliError::InvalidInput(
                    "pass either --old-passphrase or --recovery-key".to_string(),
                ));
            }
            if old_passphrase.is_some() && resolved_recovery.is_some() {
                return Err(CliError::InvalidInput(
                    "pass either --old-passphrase or --recovery-key, not both".to_string(),
                ));
            }
            if new_passphrase.trim().is_empty() {
                return Err(CliError::InvalidInput(
                    "--new-passphrase cannot be empty".to_string(),
                ));
            }

            let old_vmk = unlock_vmk_with_credentials(
                &storage,
                old_passphrase.as_deref(),
                resolved_recovery.as_deref(),
            )?;

            let params = if interactive_kdf {
                KdfParams::interactive()
            } else {
                KdfParams::default()
            };
            let actor = saved_cfg.username.as_deref().unwrap_or("cli");

            let report = if sync_remote {
                let engine = build_authed_sync_engine(
                    storage.clone(),
                    blobs_dir,
                    server.as_deref(),
                    token.as_deref(),
                    256,
                )?;
                match rotate_vault_with_remote_sync(
                    &engine,
                    &old_vmk,
                    &new_passphrase,
                    params,
                    actor,
                )
                .await
                {
                    Ok(rep) => rep,
                    Err(SyncError::IncompleteVaultRotation(info)) => {
                        let _ = VaultSearchIndex::unlock_from_storage(&storage, &info.new_vmk);
                        let payload = build_incomplete_rotation_payload(&info);
                        println!("{}", serde_json::to_string_pretty(&payload)?);
                        let msg = if let Some(ref cause) = info.cause {
                            format!(
                                "local vault rotation succeeded, but post-rotation push failed ({cause}); rekey mutations remain queued in outbox, run `typica sync` to complete remote rotation"
                            )
                        } else {
                            format!(
                                "local vault rotation succeeded, but remote rotation is incomplete (applied: {}, conflicts: {}, failed: {}, retried: {}, pending_outbox: {}); rekey mutations remain queued in outbox, run `typica sync` to complete remote rotation",
                                info.applied_count,
                                info.conflict_count,
                                info.failed_count,
                                info.retried_count,
                                info.pending_outbox
                            )
                        };
                        return Err(CliError::Conflict(msg));
                    }
                    Err(err) => return Err(err.into()),
                }
            } else {
                rotate_vault_local(&storage, &old_vmk, &new_passphrase, params, actor)?
            };

            let _ = VaultSearchIndex::unlock_from_storage(&storage, &report.new_vmk)?;

            Ok(json!({
                "rotated": true,
                "rekeyed_items": report.rekeyed_items,
                "rekeyed_revisions_count": report.rekeyed_revisions_count,
                "synced_remote": report.synced_remote,
                "pushed_acked": report.pushed_acked,
                "vault_kdf_salt": report.vault_kdf_salt,
                "vault_key_check": report.vault_key_check,
                "wrapped_vmk_by_recovery": report.wrapped_vmk_by_recovery,
                "recovery_key_mnemonic": report.recovery_key_mnemonic,
                "recovery_key_base32": report.recovery_key_base32
            }))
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

fn build_incomplete_rotation_payload(info: &IncompleteVaultRotation) -> Value {
    json!({
        "rotated": true,
        "local_rotated": true,
        "synced_remote": false,
        "incomplete_remote_rotation": true,
        "rekeyed_items": info.rekeyed_items,
        "rekeyed_revisions_count": info.rekeyed_revisions_count,
        "pending_outbox": info.pending_outbox,
        "vault_kdf_salt": info.vault_kdf_salt,
        "vault_key_check": info.vault_key_check,
        "wrapped_vmk_by_recovery": info.wrapped_vmk_by_recovery,
        "recovery_key_mnemonic": info.recovery_key_mnemonic,
        "recovery_key_base32": info.recovery_key_base32
    })
}
