# Typica — Architecture & Product Blueprint

> **Typica** (`typica` / `typica://` / `io.damao.typica`) — The Ultimate Personal Knowledge & Media Workspace.
> Named after the heirloom Arabica mother varietal, and a nod to **Typography** as a first-class citizen and **Typed** native support for every format developers and researchers work with.

---

## 1. Design Pillars & Non-Negotiable Principles

| # | Pillar | Engineering Standard |
|---|---|---|
| 1 | **Instant Cold Start** | Rival `notepad.exe` / Apple Notes: **< 80 ms** to first interactive frame from local SQLite cache; zero network I/O on the startup critical path. |
| 2 | **All-Format Native R/W** | Plain text, Links (with reader snapshot), Markdown, HTML, Images, Audio, Video, XML, JSON, JSONL, and general source files — all first-class typed `Item`s with native reading, rendering, and editing. |
| 3 | **Headless & REST-First** | 100% of product operations are exposed via versioned RESTful HTTP APIs (`/v1/*`) backed by a Cloudflare-native serverless engine. |
| 4 | **LLM-Native & MCP** | Companion MCP Server supporting both **Streamable HTTP** (on Cloudflare Workers) and **`stdio`** (via local Rust `typica` CLI), with hybrid FTS5 + Vectorize search, context-safe large-file slicing/filtering, and toggleable async multimodal indexing. |
| 5 | **Mobile-First CRUD & Share** | Full native CRUD across all formats on mobile plus native system share ingestion (iOS Share Extension / Android Share Intent). |
| 6 | **Keyboard-Driven PC UX** | 100% command-driven keyboard navigation, customizable keymaps, and one-click switching between **Default / Vim / Emacs** presets (with native IME auto-coordination). |
| 7 | **Adaptive Multi-Form UI** | Coherent, unified UX across iPhone, iPad (Split View / Stage Manager), foldables (e.g., iPhone Duo), and desktop multi-pane/multi-window workspaces. |
| 8 | **Native i18n & CJK Excellence** | Zero IME regression across all platforms (native OS text input protocols), first-class CJK/Latin typography, and native localization from day one. |
| 9 | **First-Class Typography & Themes** | Declarative theme & typography token engine (color palettes, independent prose/UI/mono/CJK font stacks, font size, line height, paragraph spacing, line measure, CJK-Latin spacing) synced across devices. |
| 10 | **Modern Auth & Tiered Security** | Single-owner private instance with Account/Password, multiple Passkeys (WebAuthn/FIDO2), scoped API/MCP tokens, local device PIN + Biometrics, optional public read-only shares, and an optional client-side **E2EE Privacy Vault**. |

---

## 2. High-Level System Architecture

Typica adopts a **Server-First (Pure Cloudflare Native) + Offline-Capable Local Cache (Rust Core) + Thin Native Platform UIs** architecture.

```mermaid
flowchart TB
    subgraph Clients["Native Clients & CLI (Thin OS UI + Shared Rust Core)"]
        Apple["Apple App (macOS / iOS / iPadOS / Share Ext)\nSwiftUI + TextKit 2 + AuthenticationServices"]
        FutureUI["Phase 2/3 Native UIs\nAndroid (Kotlin/Compose) · Linux · Windows"]
        CLI["typica CLI\nHeadless Automation + stdio MCP"]
        RustCore["Rust Shared Client Core (typica-core via UniFFI)\nSQLite+FTS5 Cache · Mutation Outbox · Sync Engine\nR2 LRU Cache · Format Parsers · Vim/Emacs Keymap · E2EE Crypto"]

        Apple --> RustCore
        FutureUI --> RustCore
        CLI --> RustCore
    end

    subgraph CF["Cloudflare Native Backend (Single-Owner Private Instance)"]
        Worker["Cloudflare Workers (TypeScript + Hono)\nRESTful API /v1/* · Streamable HTTP MCP /mcp\nAuth (Passkey / Password / Bearer / OAuth 2.1) · Public Shares /s/*"]
        D1[("Cloudflare D1\nSQLite + FTS5\nMetadata, Text, Revisions,\nLinks, Auth, Sync Log")]
        R2[("Cloudflare R2\nContent-Addressed Blobs\nVideo, Audio, Images,\nLarge JSONL/XML/HTML")]
        DO["Durable Object: SyncHub\nMonotonic seq Allocator\nWebSocket Real-Time Fan-Out"]
        Queue["Cloudflare Queues\nAsync Multimodal Pipeline\n(Toggleable)"]
        AI["Workers AI / BYOK\nWhisper Audio · Vision OCR/Caption\nLink Snapshot · Embeddings"]
        Vec[("Cloudflare Vectorize\nSemantic Index")]

        Worker --> D1
        Worker --> R2
        Worker <--> DO
        Worker --> Queue
        Worker --> Vec
        Queue --> AI
        AI --> D1
        AI --> Vec
    end

    RustCore <-->|"HTTPS REST + Presigned R2\n+ WebSocket Delta Sync"| Worker
    RustCore <-->|"Direct Streaming / Range GET\n& Chunked PUT"| R2
```

### Key Architectural Decisions Summary

1. **Single-Owner Private Instance**: Eliminates multi-tenant ACL bloat; uses a single `SyncHub` Durable Object with a globally monotonic `seq` integer for deterministic delta sync; supports optional read-only/password-protected public share links (`/s/:slug`).
2. **Pure Cloudflare Native Backend**: Zero multi-cloud abstraction tax. Uses TypeScript + Hono on Workers with native bindings to D1, R2, Durable Objects, Queues, Vectorize, and Workers AI.
3. **Full Text Offline + On-Demand Media**: Every device maintains a full local SQLite + FTS5 replica of metadata and small/medium text/structured items (e.g., inline threshold ≤ 256 KB), guaranteeing instant cold start, offline full-text search, and offline editing via an outbox queue. Heavy media and large datasets stream from R2 with HTTP Range support and local LRU disk caching.
4. **Tiered Encryption**:
   - **Standard Workspace** (`encryption_mode = 'none'`): Protected by TLS in transit, Cloudflare at-rest encryption, and OS Keychain/optional SQLCipher locally. Participates in cloud D1 FTS5, Vectorize semantic search, async multimodal AI, and remote HTTP MCP.
   - **Privacy Vault** (`encryption_mode = 'e2ee_v1'`): Encrypted client-side inside `typica-crypto` (`XChaCha20-Poly1305`) before upload. Cloudflare only stores ciphertext; cloud FTS5, Vectorize, Workers AI, and remote HTTP MCP strictly exclude vault items.

---

## 3. Monorepo Layout

```text
typica/
├── docs/
│   ├── ARCHITECTURE.md          # This blueprint
│   └── ADR/                     # Architecture Decision Records
├── specs/
│   ├── openapi.yaml             # Single source of truth for RESTful API (/v1)
│   ├── mcp-schema.json          # Canonical MCP tool/resource definitions
│   ├── theme-schema.json        # Declarative Theme & Typography token schema
│   └── keymap-schema.json       # Command IDs & Default/Vim/Emacs keymap schema
├── backend/                     # Cloudflare Workers (TypeScript + Hono)
│   ├── wrangler.toml
│   ├── migrations/              # D1 SQL migrations
│   └── src/
│       ├── index.ts             # Hono app entry + Queue consumer + DO exports
│       ├── routes/              # /v1/auth, /v1/items, /v1/blobs, /v1/search, /v1/sync, /v1/shares, /v1/config
│       ├── mcp/                 # Streamable HTTP MCP server (/mcp)
│       ├── sync/                # Durable Object SyncHub
│       ├── pipeline/            # Cloudflare Queues multimodal indexing (Whisper, Vision, Link, Embeddings)
│       └── auth/                # WebAuthn Passkey, Password (PBKDF2/Argon2), Scoped Tokens, OAuth 2.1
├── core/                        # Rust Workspace (Shared Client Engine + CLI)
│   ├── Cargo.toml
│   └── crates/
│       ├── typica-model/        # Unified Item, Folder, Tag, Link, Revision, SyncEvent types
│       ├── typica-crypto/       # E2EE Privacy Vault (XChaCha20-Poly1305 + Argon2id KDF) & local PIN hashing
│       ├── typica-storage/      # Local SQLite + FTS5 cache, outbox mutation queue, R2 LRU blob cache
│       ├── typica-sync/         # Delta pull/push client, DO WebSocket listener, conflict copy handler
│       ├── typica-formats/      # Markdown AST/decorations, JSON/JSONL streaming indexer, XML parser, link parser
│       ├── typica-keymap/       # Command registry + Default / Vim / Emacs modal & chord state machine
│       ├── typica-theme/        # Theme & Typography token resolver + built-in presets
│       ├── typica-ffi/          # UniFFI bindings (Swift / Kotlin / C)
│       └── typica-cli/          # `typica` binary: headless CLI + local `stdio` MCP server
├── apple/                       # Phase 1: Native macOS, iOS, iPadOS + Share Extension
│   ├── Typica.xcodeproj / Package.swift
│   ├── Shared/                  # SwiftUI views, Adaptive Split/Duo layout, RustCore bridge, Auth/Passkey
│   ├── Editor/                  # TextKit 2 Live Preview, CJK IME coordinator, Vim/Emacs key interceptor
│   ├── Viewers/                 # JSON/XML Tree, JSONL Virtualized Table, Sandboxed HTML, AVKit Media
│   ├── macOS/                   # AppKit windowing, MenuBar/Quick Capture, TIS input-source switcher
│   ├── iOS/                     # iPhone / iPad / iPhone Duo adaptive scenes, Biometrics
│   └── ShareExtension/          # Native iOS/macOS Share Extension -> direct RustCore outbox write
├── android/                     # Phase 2: Kotlin + Jetpack Compose + WindowManager (foldables) + Share Intent
├── linux/                       # Phase 2: GTK4 / Libadwaita or native Wayland/X11 + IBus/Fcitx5
└── windows/                     # Phase 3: WinUI 3 + TSF IME + Windows Hello
```

---

## 4. Unified Domain Model & Multi-Format Design

Every piece of knowledge is a first-class **`Item`** identified by a ULID (`id`).

### 4.1 Supported Item Kinds (`kind`)

| `kind` | MIME Examples | Storage Strategy | Native Read / Write UX |
|---|---|---|---|
| `markdown` | `text/markdown` | Inline in D1 (≤ 256 KB) or R2 blob | TextKit 2 inline **Live Preview** + optional split preview + full Vim/Emacs & CJK IME |
| `plaintext` | `text/plain`, `text/x-*` | Inline in D1 or R2 blob | Fast native monospace/prose editor with syntax highlighting |
| `link` | `application/vnd.typica.link+json` | Structured metadata in D1 + optional archived HTML/Markdown snapshot in R2 | Rich link card + editable notes/tags + reader-mode offline snapshot |
| `html` | `text/html` | Inline / R2 blob | Dual mode: highlighted HTML source editor ↔ sandboxed `WKWebView` preview (JS disabled by default) |
| `json` | `application/json` | Inline / R2 blob | Dual mode: highlighted code editor (format/validate) ↔ collapsible tree view + JSONPath query |
| `jsonl` | `application/x-ndjson` | Inline / R2 blob + Rust byte-offset line index | Dual mode: highlighted text editor ↔ **virtualized paginated table** with column inference & filter (handles multi-GB files without OOM) |
| `xml` | `application/xml`, `image/svg+xml` | Inline / R2 blob | Dual mode: highlighted XML editor ↔ collapsible DOM tree (plus SVG visual preview) |
| `image` | `image/png`, `image/jpeg`, `image/webp`, `image/heic`, `image/gif` | R2 content-addressed blob + thumbnail blob | Native zoomable viewer + editable title/caption/alt/tags/OCR text |
| `audio` | `audio/m4a`, `audio/mpeg`, `audio/wav`, `audio/ogg` | R2 blob (HTTP Range streaming) | Native waveform player + timestamped transcript editor |
| `video` | `video/mp4`, `video/quicktime`, `video/webm` | R2 blob (HTTP Range streaming) + poster frame | Native `AVPlayer` streaming viewer + timestamped notes/chapters |
| `file` | `application/pdf`, `text/csv`, etc. | R2 blob | Native QuickLook / PDFKit / CSV table viewer + editable metadata & notes |

### 4.2 Organization & Transclusion
- **Folders**: Hierarchical tree (`folders.parent_id`), optional per-folder defaults (e.g., `ai_indexing_enabled`, `is_vault`).
- **Tags**: Flat or hierarchical (`#research/llm/eval`) via `tags` + `item_tags`.
- **Bidirectional Links & Embeds**: Parsed automatically by `typica-formats` from `[[item-id|alias]]`, `![[item-id]]` (embed image/video/audio/JSON snippet/note inside Markdown), and `typica://item/<id>`, stored in `item_links` for instant backlinks and graph views.

---

## 5. Cloudflare Native Backend Specification

### 5.1 D1 Relational & FTS5 Schema

```sql
-- Core folder hierarchy
CREATE TABLE folders (
  id TEXT PRIMARY KEY,                 -- ULID
  parent_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
  name TEXT NOT NULL,
  icon TEXT,
  sort_order INTEGER NOT NULL DEFAULT 0,
  is_vault INTEGER NOT NULL DEFAULT 0, -- 1 = client-side E2EE privacy vault
  ai_index_policy TEXT NOT NULL DEFAULT 'inherit', -- 'inherit' | 'enabled' | 'disabled'
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER                   -- Soft delete for sync & recovery
);

-- Unified first-class content items
CREATE TABLE items (
  id TEXT PRIMARY KEY,                 -- ULID
  folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
  kind TEXT NOT NULL,                  -- markdown | plaintext | link | html | json | jsonl | xml | image | audio | video | file
  mime_type TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '',
  -- Content storage: inline UTF-8 text (<= 256 KB) OR pointer to R2 blob
  content_inline TEXT,                 -- Plaintext OR Base64 ciphertext if encryption_mode != 'none'
  blob_sha256 TEXT REFERENCES blobs(sha256),
  byte_size INTEGER NOT NULL DEFAULT 0,
  -- Extensible format-specific metadata (URL, duration, width/height, line_count, link snapshot blob, etc.)
  metadata_json TEXT NOT NULL DEFAULT '{}',
  -- Multimodal extracted text (transcript, OCR, image caption, link reader text) for search
  extracted_text TEXT,
  -- Security & AI flags
  encryption_mode TEXT NOT NULL DEFAULT 'none', -- 'none' | 'e2ee_v1'
  encryption_meta_json TEXT,           -- nonce, wrapped_dek, key_id (null if none)
  ai_index_status TEXT NOT NULL DEFAULT 'pending', -- 'disabled' | 'pending' | 'indexed' | 'failed'
  -- Optimistic concurrency & sync
  revision INTEGER NOT NULL DEFAULT 1,
  pinned INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);
CREATE INDEX idx_items_folder ON items(folder_id) WHERE deleted_at IS NULL;
CREATE INDEX idx_items_kind ON items(kind) WHERE deleted_at IS NULL;
CREATE INDEX idx_items_updated ON items(updated_at DESC);

-- Content-addressed R2 blobs (deduplicated)
CREATE TABLE blobs (
  sha256 TEXT PRIMARY KEY,             -- Hex SHA-256 of stored bytes (ciphertext if E2EE)
  r2_key TEXT NOT NULL UNIQUE,         -- e.g., blobs/ab/cd/<sha256>
  mime_type TEXT NOT NULL,
  byte_size INTEGER NOT NULL,
  is_encrypted INTEGER NOT NULL DEFAULT 0,
  thumb_r2_key TEXT,                   -- Optional thumbnail/poster
  created_at INTEGER NOT NULL
);

-- Revision history (protects against accidental edits and rogue LLM/MCP mutations)
CREATE TABLE item_revisions (
  id TEXT PRIMARY KEY,                 -- ULID
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  revision INTEGER NOT NULL,
  title TEXT NOT NULL,
  content_inline TEXT,
  blob_sha256 TEXT,
  metadata_json TEXT NOT NULL,
  actor TEXT NOT NULL,                 -- 'owner' | 'mcp:<token_name>' | 'api:<token_name>' | 'conflict_backup'
  created_at INTEGER NOT NULL,
  UNIQUE(item_id, revision)
);

-- Tags & Bidirectional Links
CREATE TABLE tags (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,           -- e.g., "research/ml"
  color TEXT,
  created_at INTEGER NOT NULL,
  deleted_at INTEGER
);

CREATE TABLE item_tags (
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
  PRIMARY KEY (item_id, tag_id)
);

CREATE TABLE item_links (
  source_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  target_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  link_type TEXT NOT NULL DEFAULT 'reference', -- 'reference' | 'embed'
  context_snippet TEXT,
  PRIMARY KEY (source_item_id, target_item_id, link_type)
);
CREATE INDEX idx_item_links_target ON item_links(target_item_id);

-- Full-text search index (only populated for encryption_mode = 'none')
CREATE VIRTUAL TABLE items_fts USING fts5(
  item_id UNINDEXED,
  title,
  content,
  extracted_text,
  tags,
  tokenize = 'unicode61 remove_diacritics 2'
);
-- Note: CJK search enhanced via bigram/trigram segmentation in `typica-formats` & Worker indexing helper
-- so Chinese/Japanese/Korean substring queries match natively with high recall.

-- Monotonic sync log (coordinated by SyncHub Durable Object)
CREATE TABLE sync_log (
  seq INTEGER PRIMARY KEY,             -- Strictly monotonic sequence assigned by SyncHub DO
  entity_type TEXT NOT NULL,           -- 'item' | 'folder' | 'tag' | 'config'
  entity_id TEXT NOT NULL,
  op TEXT NOT NULL,                    -- 'upsert' | 'delete'
  payload_json TEXT,                   -- Optional summary; client fetches full row or batch
  created_at INTEGER NOT NULL
);

-- Synced user preferences, custom themes, and custom keymaps
CREATE TABLE config_entries (
  key TEXT PRIMARY KEY,                -- e.g., 'theme.active', 'theme.custom.solarized', 'keymap.mode', 'keymap.overrides', 'ai.global_enabled'
  value_json TEXT NOT NULL,
  revision INTEGER NOT NULL DEFAULT 1,
  updated_at INTEGER NOT NULL
);

-- Public read-only share links
CREATE TABLE public_shares (
  slug TEXT PRIMARY KEY,               -- Short random URL-safe token
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  password_hash TEXT,                  -- Optional share password
  expires_at INTEGER,
  allow_download INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL,
  revoked_at INTEGER
);

-- Single-owner Authentication tables
CREATE TABLE auth_owner (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  username TEXT NOT NULL,
  password_hash TEXT NOT NULL,         -- PBKDF2-SHA256 / Argon2id formatted string
  vault_kdf_salt TEXT,                 -- Public salt for client-side E2EE Vault key derivation
  vault_key_check TEXT,                -- Encrypted verification token to verify passphrase client-side
  updated_at INTEGER NOT NULL
);

CREATE TABLE auth_passkeys (
  credential_id TEXT PRIMARY KEY,      -- Base64URL WebAuthn credential ID
  public_key_cose TEXT NOT NULL,       -- COSE public key
  sign_count INTEGER NOT NULL DEFAULT 0,
  transports_json TEXT,
  device_name TEXT NOT NULL,           -- e.g., "MacBook Pro Touch ID", "iPhone 17 Face ID"
  created_at INTEGER NOT NULL,
  last_used_at INTEGER
);

CREATE TABLE auth_tokens (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,                  -- e.g., "Claude Desktop MCP", "MacBook Session"
  token_hash TEXT NOT NULL UNIQUE,     -- SHA-256 of raw bearer token
  token_type TEXT NOT NULL,            -- 'session' | 'pat' | 'mcp'
  scopes_json TEXT NOT NULL,           -- e.g., ["items:read","items:write","search","ai:read"]
  folder_scope_json TEXT,              -- Optional allowlist of folder IDs
  expires_at INTEGER,
  last_used_at INTEGER,
  revoked_at INTEGER,
  created_at INTEGER NOT NULL
);
```

### 5.2 R2 Object Storage Layout
- `blobs/{sha[0:2]}/{sha[2:4]}/{sha256}` — Immutable content-addressed raw payloads (or ciphertext payloads for E2EE Vault items).
- `thumbs/{sha[0:2]}/{sha[2:4]}/{sha256}.webp` — Generated image thumbnails & video poster frames.
- `snapshots/{item_id}/{revision}.html` — Archived web snapshots for `link` items.
- **Uploads**: Clients request a short-lived presigned PUT URL (or multipart upload session for files > 20 MB) via `POST /v1/blobs/presign`, upload directly to R2, and confirm via `POST /v1/blobs/commit`.
- **Downloads & Media Streaming**: Workers authenticate and issue short-lived signed GET URLs or proxy streaming responses with full `Accept-Ranges: bytes` / `206 Partial Content` support so AVKit seeks smoothly across gigabyte videos.

### 5.3 Real-Time Sync Protocol (`SyncHub` Durable Object)
1. Every write mutation in Workers acquires the next strictly monotonic `seq` from the singleton `SyncHub` Durable Object, writes the mutation + `sync_log` entry to D1, and notifies `SyncHub` to broadcast `{ seq, entity_type, entity_id, op }` over active WebSockets.
2. **Client Pull**: `GET /v1/sync/delta?since_seq=<N>&limit=200` returns ordered changes + new `latest_seq`.
3. **Client Push (Offline Outbox)**: Clients send mutations with `base_revision` and an idempotency `client_mutation_id`.
   - If `server.revision == base_revision`: apply update, increment `revision`, emit new `seq`.
   - If `server.revision != base_revision` (offline edit conflict): server preserves the incoming version as a sibling conflict copy (`"<Title> (Conflict YYYY-MM-DD HH:mm)"`) or records a conflict revision in `item_revisions` and returns `409` with both versions — **zero silent data loss**.

### 5.4 Async Multimodal Indexing Pipeline (Cloudflare Queues + Workers AI)
Triggered asynchronously whenever a non-E2EE item is created/updated and AI indexing is enabled (globally & per-folder):
1. **Link items**: Fetch URL (respecting timeouts/size caps), extract clean readability Markdown + title/favicon, store snapshot in R2, generate summary.
2. **Audio items**: Stream/chunk audio to Workers AI Whisper (`@cf/openai/whisper-large-v3-turbo`) or configured BYOK endpoint → save timestamped transcript to `items.extracted_text`.
3. **Image items**: Run Workers AI vision model (or BYOK) for caption + OCR text → save to `items.extracted_text`.
4. **CJK-Aware FTS5 + Vectorize**:
   - Chunk `title + content + extracted_text` (e.g., 512-token overlapping chunks with item/line metadata).
   - Generate multilingual embeddings (`@cf/baai/bge-m3`, strong CJK + English support) and upsert into Cloudflare **Vectorize** with metadata `{ item_id, kind, folder_id, chunk_index }`.
   - Update D1 `items_fts` with Unicode + CJK bigram tokens.
5. **Hybrid Search (`POST /v1/search`)**: Runs D1 FTS5 keyword search and Vectorize cosine similarity search in parallel, then fuses scores via **Reciprocal Rank Fusion (RRF)** with optional filters (`kind`, `folder_id`, `tags`, `date_range`).

---

## 6. RESTful API & MCP Contracts

### 6.1 RESTful API (`/v1/*`, OpenAPI 3.1)
100% feature parity with all GUI operations:
- **Auth**:
  - `POST /v1/auth/login/password` — Owner password login → session token
  - `POST /v1/auth/passkey/register/options` & `/verify` — Enroll new WebAuthn Passkey
  - `POST /v1/auth/passkey/login/options` & `/verify` — Passwordless Passkey login
  - `GET/POST/DELETE /v1/auth/tokens` — Manage scoped API & MCP tokens
  - `GET /v1/auth/vault/params` & `PUT /v1/auth/vault/setup` — E2EE Vault KDF salt & key-check
- **Items**:
  - `GET /v1/items` — List/filter/paginate items (`folder_id`, `kind`, `tag`, `q`, `include_deleted`)
  - `POST /v1/items` — Create item of any kind
  - `GET /v1/items/:id` — Get full item metadata, inline content or blob URL, tags, backlinks
  - `PATCH /v1/items/:id` — Partial update (requires `base_revision`)
  - `DELETE /v1/items/:id` — Soft delete (with `?permanent=true` only for owner scope, never default for MCP)
  - `GET /v1/items/:id/revisions` & `POST /v1/items/:id/restore/:rev` — Full version history & rollback
  - `POST /v1/items/:id/query` — Server-side structured slice/query (line ranges, JSONPath, JSONL filter/pagination)
- **Blobs**:
  - `POST /v1/blobs/presign` / `POST /v1/blobs/commit` / `GET /v1/blobs/:sha256` (supports HTTP Range)
- **Folders, Tags, Links & Graph**:
  - `GET/POST/PATCH/DELETE /v1/folders`, `GET/POST/DELETE /v1/tags`, `GET /v1/items/:id/backlinks`, `GET /v1/graph`
- **Search & AI**:
  - `POST /v1/search` — Hybrid (FTS5 + Vectorize + RRF) / keyword / semantic search
  - `POST /v1/ai/reindex/:id` — Manually trigger or inspect multimodal indexing status
- **Sync, Config & Public Shares**:
  - `GET /v1/sync/delta`, `POST /v1/sync/push`, `GET /v1/sync/ws` (Upgrade to SyncHub DO)
  - `GET/PUT /v1/config/:key` (themes, keymaps, preferences)
  - `POST/DELETE /v1/shares`, `GET /s/:slug` (public read-only view)

### 6.2 Companion MCP Server (`Streamable HTTP` & `stdio`)

Both transports expose the **exact same canonical tool & resource contract** (`specs/mcp-schema.json`):
- **Remote Transport**: `POST/GET/DELETE https://<your-domain>/mcp` (Cloudflare Workers Streamable HTTP MCP, authenticated via OAuth 2.1 or scoped Bearer token).
- **Local Transport**: `typica mcp --stdio` (Rust CLI; talks directly to the local SQLite cache for ultra-low-latency reads/offline work and syncs writes to Cloudflare).

#### Canonical MCP Tools
| Tool | Purpose & LLM-Friendly Design |
|---|---|
| `search_items` | Hybrid search (FTS5 + Vectorize) with filters (`kind`, `folder`, `tags`, `date_range`). Returns compact snippets, relevance scores, and `item_id`s to preserve context window. |
| `get_item` | Fetches metadata + content. Automatically truncates or paginates large files with explicit `offset`/`limit` hints instead of flooding context. |
| `read_item_slice` | Context-safe reader for large text/Markdown/JSON/JSONL/XML: supports `start_line`/`end_line`, **JSONPath** queries, **JSONL** field projection & filter predicates, and XPath-like XML node queries. |
| `list_items` / `list_folders` / `list_tags` | Browses workspace hierarchy and taxonomy. |
| `create_item` | Creates Markdown, text, link, JSON, JSONL, XML, HTML, or attaches a media reference. |
| `update_item` | Supports full replace or targeted patch (`append`, `prepend`, `replace_range`, `json_patch`), always recording an `item_revisions` entry tagged `mcp:<token_name>`. |
| `delete_item` | **Soft-delete only** (recoverable via UI/API). |
| `get_backlinks` | Traverses knowledge graph neighbors (incoming & outgoing references/embeds). |
| `list_revisions` / `restore_revision` | Lets agents or users inspect and roll back changes safely. |

#### Canonical MCP Resources
- `typica://items/{id}` — Direct URI reading of any non-E2EE item.
- `typica://folders/{id}` — Folder listing resource.
- `typica://recent` — Recently modified items digest.

#### MCP Safety Guardrails
- **Vault Isolation**: Items with `encryption_mode = 'e2ee_v1'` are completely invisible to remote HTTP MCP (and invisible to local `stdio` MCP unless explicitly unlocked and granted).
- **Scoped Tokens**: Tokens can be read-only (`items:read`, `search`) or restricted to specific folders (e.g., an agent only gets write access to `Inbox/`).
- **Non-Destructive by Default**: Every MCP mutation creates a revision snapshot and deletions are soft-deletes.

---

## 7. Security, Authentication & Privacy Vault Crypto

### 7.1 Authentication Matrix
| Context | Supported Methods | Implementation |
|---|---|---|
| **Cloudflare Account Sign-In** | Passkey (WebAuthn/FIDO2), Account + Password | `@simplewebauthn/server` on Workers + WebCrypto PBKDF2/Argon2; Apple `ASAuthorizationController` native Passkey sheet |
| **Headless REST & HTTP MCP** | Scoped PAT Bearer Tokens, OAuth 2.1 (for MCP clients) | SHA-256 hashed tokens in D1 `auth_tokens`, scope & folder middleware |
| **Local Device Unlock** | PIN (4–8+ digits/alphanumeric), Biometrics (Face ID / Touch ID / Android BiometricPrompt / Windows Hello) | Session key & Vault DEK wrapped in OS Secure Enclave / Keychain; local PIN hashed with Argon2id in `typica-crypto`; optional lock timeout & background blur |

### 7.2 Tiered E2EE Privacy Vault Specification (`e2ee_v1`)
1. User creates a **Vault Passphrase** (plus receives a printable 24-word / Base32 **Recovery Key**).
2. `typica-crypto` derives a 256-bit **Vault Master Key (VMK)** using `Argon2id(passphrase, vault_kdf_salt)`. Optionally cached in the device's hardware Keychain/Secure Enclave gated by Biometrics/PIN.
3. Each Vault item generates a random 256-bit **Item DEK**:
   - Content & blobs are encrypted with `XChaCha20-Poly1305(DEK, nonce, plaintext, aad=item_id)`.
   - The Item DEK is wrapped with the VMK and stored in `encryption_meta_json`.
   - Item title is encrypted inside `encryption_meta_json` (the server `items.title` holds a generic placeholder `"[Encrypted]"`).
4. Client-side full-text search over unlocked Vault items runs exclusively in memory / local encrypted SQLite; **nothing decrypted ever leaves the device**.

---

## 8. Rust Shared Client Core (`core/`)

The Rust workspace is the brain shared by **Apple (Phase 1)**, **Android & Linux (Phase 2)**, **Windows (Phase 3)**, and the **`typica` CLI (`stdio` MCP)**:

- **`typica-storage`**: Embedded SQLite (`rusqlite` with FTS5 + optional SQLCipher) storing full local mirrors of folders, tags, links, config, and text items; durable mutation outbox; R2 LRU media cache with byte budget.
- **`typica-sync`**: Background async sync loop (`tokio` + `reqwest` + WebSocket to `SyncHub` DO); delta pull, outbox push with exponential backoff, automatic conflict copy creation.
- **`typica-formats`**:
  - Incremental Markdown parser producing style ranges (headings, inline code, emphasis, links, embeds, callouts, tables, math) for **Live Preview** rendering on native TextKit 2 / Compose / GTK text views.
  - Streaming **JSONL byte-offset line indexer** + column schema sniffer + filter evaluator (opens 1 GB JSONL instantaneously with O(1) memory per viewport!).
  - Fast JSON formatter/validator/tree-model + JSONPath evaluator; XML tokenizer/DOM tree model.
  - CJK-aware tokenizer for local offline FTS5 search.
- **`typica-keymap`**:
  - Platform-independent **Command Registry** (every UI action has a stable `CommandId`, e.g. `editor.toggle_preview`, `nav.quick_open`, `vim.yank_line`, `emacs.kill_line`).
  - Modal **Vim** state machine (`Normal`, `Insert`, `Visual`, `VisualLine`, `Command`, motions, operators, text objects, counts, registers).
  - Chorded **Emacs** state machine (`C-x`, `C-c`, `M-x`, `C-n/p/f/b`, `C-a/e`, `C-k/y`, mark ring).
  - User custom override layering (`config_entries['keymap.overrides']`).
- **`typica-theme`**: Resolves theme tokens (semantic colors, syntax tokens, typography metrics) with instant live preview and device sync.
- **`typica-ffi`**: Exposes clean, ergonomic async/sync APIs to Swift & Kotlin via **UniFFI**.
- **`typica-cli`**: Single fast native binary (`typica`) supporting:
  - `typica mcp --stdio` (local MCP server)
  - `typica new / get / edit / ls / search / sync / push / export / share / auth`

---

## 9. Apple Native Client Architecture (Phase 1: macOS / iOS / iPadOS)

### 9.1 Cold-Start Budget (< 80 ms to Interactive)
1. **0–25 ms**: Process launch + SwiftUI App initialization (zero heavy SDKs, zero Electron/WebView boot).
2. **25–50 ms**: Open local SQLite via `typica-ffi` (WAL mode, memory-mapped I/O), read active workspace state + last open item + cached theme tokens.
3. **50–80 ms**: First frame rendered with live editable TextKit 2 editor & sidebar.
4. **Post-first-frame (async background)**: WebSocket connect to Cloudflare `SyncHub` DO, delta pull, outbox flush, R2 thumbnail prefetch.

### 9.2 Native CJK & Typography Editor (`TextKit 2`)
- **Engine**: Native `NSTextView` (macOS) / `UITextView` (iOS/iPadOS) backed by **TextKit 2** (`NSTextLayoutManager`).
- **Zero IME Regression**: Preserves 100% native `NSTextInputClient` / `UITextInput` marked-text composition, candidate window positioning, floating cursor, and system dictionaries.
- **Vim + CJK IME Harmony**: On macOS, when pressing `Esc` / `Ctrl-[` to leave Vim Insert mode, Typica optionally saves the active input source (e.g., InkFlow / macOS Pinyin) and switches to ASCII via `TISSelectInputSource`, restoring it smoothly when re-entering Insert mode!
- **Markdown Live Preview**: `typica-formats` computes incremental decoration ranges on edits; TextKit 2 applies native typography attributes (`NSFont`, `NSParagraphStyle` line-height/paragraph-spacing, muted syntax hiding outside the active cursor line) while keeping the underlying buffer 100% pure Markdown text.
- **Typography Token Controls**:
  - Independent font stacks: `proseFont`, `uiFont`, `monoFont`, `cjkFallbackFont`
  - Granular metrics: `fontSize`, `lineHeightMultiple`, `paragraphSpacing`, `letterSpacing`, `maxLineWidthChars` (readable measure), `cjkLatinAutoSpacing` (visual kerning without mutating raw text!).

### 9.3 Adaptive UI (iPhone · iPhone Duo / Foldables · iPad · macOS)
- Built around an adaptive **3-Column Workspace Engine** (`NavigationSplitView` + collapsible Inspector + optional Dual-Editor Split):
  - **Compact (iPhone Portrait)**: Fluid stack navigation + floating quick-capture bar + swipe gestures.
  - **Medium / Foldable (iPhone Duo Unfolded / iPad Slide Over / 50-50 Split View)**: Automatic 2-pane layout (Sidebar + Editor, or Editor + Inspector/Preview) preserving exact scroll offset, selection, and editor focus across fold/unfold transitions.
  - **Regular / Expanded (iPad Full / Stage Manager / macOS)**: 3-column layout (Sidebar · Item List · Editor/Viewer) + toggleable Inspector (backlinks, metadata, revisions, tags) + multi-tab / split-pane editing + full Command Palette (`Cmd+K` / `M-x` / `:`).

### 9.4 Native System Share Extension (iOS / iPadOS / macOS)
- Lightweight Share Extension shares an App Group container (`group.io.damao.typica`) with the main app.
- Accepts URLs, selected text, Markdown, images, videos, audio, JSON/JSONL/XML/any file from Safari, WeChat, Photos, Files, etc.
- Writes directly into the shared SQLite outbox + staged blob directory via `typica-ffi` in < 100 ms so the share sheet dismisses instantaneously; background `URLSession` uploads to R2 and syncs to Cloudflare immediately.

---

## 10. Phased Implementation Roadmap

### Phase 1 — Core Foundation & Apple Ecosystem (Vertical Slices)

#### Slice 1A: Cloudflare Native Backend (`backend/` + `specs/`)
- Initialize Monorepo + OpenAPI 3.1 spec + `wrangler.toml` (D1, R2, Durable Objects, Queues, Vectorize, Workers AI).
- Apply D1 migrations + FTS5 + CJK bigram indexer.
- Implement Single-Owner Auth (Password + WebAuthn Passkeys + Scoped PAT/MCP Tokens).
- Implement full `/v1/*` RESTful API (Items, Folders, Tags, Links, Revisions, Blobs presign/stream, Config, Public Shares, Hybrid Search).
- Implement `SyncHub` Durable Object (`seq` allocation + delta pull/push + conflict copy preservation + WebSocket fan-out).
- Implement Streamable HTTP MCP Server (`/mcp`) with full tool/resource suite & safety guardrails.
- Implement toggleable Cloudflare Queues async multimodal pipeline (Link snapshot, Whisper audio, Vision image, BGE-M3 Vectorize embeddings).
- Automated integration test suite (`vitest` + Cloudflare Workers pool).

#### Slice 1B: Rust Shared Client Core & `typica` CLI (`core/`)
- Implement `typica-model`, `typica-crypto` (E2EE Privacy Vault + PIN Argon2id), `typica-storage` (SQLite + FTS5 + outbox + R2 LRU cache), `typica-sync`.
- Implement `typica-formats` (Markdown Live Preview ranges, streaming JSONL table/filter, JSON/XML trees, link/backlink extractor).
- Implement `typica-keymap` (Command Registry + Default / Vim / Emacs engines) & `typica-theme`.
- Build `typica-cli` binary with full CLI commands + `typica mcp --stdio` verified against MCP clients.
- Wire `typica-ffi` UniFFI bindings and Swift Package generation (`XCFramework`).

#### Slice 1C: Apple Native App (`apple/`: macOS, iOS, iPadOS)
- Multiplatform SwiftUI shell + instant cold-start pipeline (< 80 ms target benchmarked).
- Adaptive layout across macOS, iPadOS (Stage Manager/Split View), iPhone, and foldable/compact widths.
- TextKit 2 Markdown Live Preview editor + CJK IME verification + macOS Vim IME auto-switcher + full Vim/Emacs/Custom shortcuts + Command Palette.
- Native multi-format viewers/editors: JSON/XML Tree + Code, JSONL Virtualized Table, Sandboxed HTML Preview, Link Cards + Reader Snapshot, AVKit Audio/Video Streaming, Image Zoomer.
- Typography & Custom Theme Studio (live preview + synced presets).
- Auth & Security UX: Passkey (`ASAuthorizationController`), Password, Local PIN + Face ID / Touch ID, E2EE Privacy Vault unlock flow.
- Native iOS & macOS Share Extension via App Group.

### Phase 2 — Android & Linux Native Clients
- **Android** (`android/`): Kotlin + Jetpack Compose + `typica-ffi` Kotlin bindings; Jetpack WindowManager foldable/tablet adaptive layouts; Android `InputConnection` CJK IME; native Share Intent; BiometricPrompt + Passkey Credential Manager.
- **Linux** (`linux/`): Native GTK4/Libadwaita (or native Wayland/X11 toolkit) + `typica-ffi`; first-class Fcitx5/IBus CJK IME; full Vim/Emacs keyboard workflow; Secret Service keyring.

### Phase 3 — Windows Native Client
- **Windows** (`windows/`): WinUI 3 + `typica-ffi`; native TSF CJK IME; Windows Hello biometrics + Passkey; instant `notepad.exe`-class cold start.
