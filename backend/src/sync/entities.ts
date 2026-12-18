import type { Context } from "hono";
import { ulid } from "ulidx";
import { isFolderAllowed, type AppEnv, type AuthContext } from "../auth/index";
import { buildFtsSyncStatements, type FtsItemInput } from "../lib/fts";
import {
  MAX_INLINE_CONTENT_BYTES,
  parseJsonObject,
  parseNullableJsonObject,
} from "../lib/http";

export const AI_INDEX_POLICIES = ["inherit", "enabled", "disabled"] as const;

export type ItemRow = {
  id: string;
  folder_id: string | null;
  kind: string;
  mime_type: string;
  title: string;
  content_inline: string | null;
  blob_sha256: string | null;
  byte_size: number;
  metadata_json: string;
  extracted_text: string | null;
  encryption_mode: string;
  encryption_meta_json: string | null;
  ai_index_status: string;
  revision: number;
  pinned: number;
  created_at: number;
  updated_at: number;
  deleted_at: number | null;
};

export type ItemRevisionRow = {
  id: string;
  item_id: string;
  revision: number;
  kind: string | null;
  mime_type: string | null;
  title: string;
  content_inline: string | null;
  blob_sha256: string | null;
  metadata_json: string;
  encryption_mode: string;
  encryption_meta_json: string | null;
  actor: string;
  created_at: number;
};

export type TagSummary = {
  id: string;
  name: string;
  color: string | null;
};

export type FolderRow = {
  id: string;
  parent_id: string | null;
  name: string;
  icon: string | null;
  sort_order: number;
  is_vault: number;
  ai_index_policy: string;
  created_at: number;
  updated_at: number;
  deleted_at: number | null;
};

export type TagRow = {
  id: string;
  name: string;
  color: string | null;
  created_at: number;
  deleted_at: number | null;
};

export type ConfigRow = {
  key: string;
  value_json: string;
  revision: number;
  updated_at: number;
};

type LinkNeighborRow = {
  source_item_id: string;
  target_item_id: string;
  link_type: string;
  context_snippet: string | null;
  neighbor_id: string;
  neighbor_title: string;
  neighbor_kind: string;
  neighbor_folder_id: string | null;
  neighbor_updated_at: number;
};

export function serializeItemBase(row: ItemRow) {
  return {
    id: row.id,
    folder_id: row.folder_id,
    kind: row.kind,
    mime_type: row.mime_type,
    title: row.title,
    content_inline: row.content_inline,
    blob_sha256: row.blob_sha256,
    blob_url: row.blob_sha256 ? `/v1/blobs/${row.blob_sha256}` : null,
    byte_size: row.byte_size,
    metadata: parseJsonObject(row.metadata_json),
    extracted_text: row.extracted_text,
    encryption_mode: row.encryption_mode,
    encryption_meta: parseNullableJsonObject(row.encryption_meta_json),
    ai_index_status: row.ai_index_status,
    revision: row.revision,
    pinned: row.pinned === 1,
    created_at: row.created_at,
    updated_at: row.updated_at,
    deleted_at: row.deleted_at,
  };
}

export function serializeFolder(row: FolderRow) {
  return {
    id: row.id,
    parent_id: row.parent_id,
    name: row.name,
    icon: row.icon,
    sort_order: row.sort_order,
    is_vault: row.is_vault === 1,
    ai_index_policy: row.ai_index_policy,
    created_at: row.created_at,
    updated_at: row.updated_at,
    deleted_at: row.deleted_at,
  };
}

export function isKeymapConfigKey(key: string): boolean {
  return key.startsWith("keymap.") || key === "editor.keymap_mode";
}

export function serializeConfig(row: ConfigRow) {
  let parsedValue: unknown = null;
  try {
    parsedValue = JSON.parse(row.value_json);
  } catch {
    parsedValue = row.value_json;
  }
  return {
    key: row.key,
    value: parsedValue,
    revision: row.revision,
    updated_at: row.updated_at,
  };
}

export function formatUtcConflictTimestamp(ms: number): string {
  const iso = new Date(ms).toISOString();
  return `${iso.slice(0, 10)} ${iso.slice(11, 16)}`;
}

export async function fetchItemRow(db: D1Database, id: string): Promise<ItemRow | null> {
  return db
    .prepare(
      "SELECT id, folder_id, kind, mime_type, title, content_inline, blob_sha256, byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json, ai_index_status, revision, pinned, created_at, updated_at, deleted_at FROM items WHERE id = ?",
    )
    .bind(id)
    .first<ItemRow>();
}

export async function fetchItemTags(db: D1Database, itemId: string): Promise<TagSummary[]> {
  const rows = await db
    .prepare(
      "SELECT t.id, t.name, t.color FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ? AND t.deleted_at IS NULL ORDER BY t.name ASC",
    )
    .bind(itemId)
    .all<TagSummary>();
  return rows.results;
}

export async function fetchItemTagsMap(
  db: D1Database,
  itemIds: string[],
): Promise<Map<string, TagSummary[]>> {
  const map = new Map<string, TagSummary[]>();
  for (const id of itemIds) {
    map.set(id, []);
  }
  const chunkSize = 80;
  for (let i = 0; i < itemIds.length; i += chunkSize) {
    const chunk = itemIds.slice(i, i + chunkSize);
    const placeholders = chunk.map(() => "?").join(", ");
    const rows = await db
      .prepare(
        `SELECT it.item_id, t.id, t.name, t.color FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id IN (${placeholders}) AND t.deleted_at IS NULL ORDER BY t.name ASC`,
      )
      .bind(...chunk)
      .all<TagSummary & { item_id: string }>();
    for (const row of rows.results) {
      const list = map.get(row.item_id);
      if (list) {
        list.push({ id: row.id, name: row.name, color: row.color });
      }
    }
  }
  return map;
}

export async function fetchItemLinks(db: D1Database, itemId: string, auth: AuthContext) {
  const incomingRows = await db
    .prepare(
      "SELECT l.source_item_id, l.target_item_id, l.link_type, l.context_snippet, i.id AS neighbor_id, i.title AS neighbor_title, i.kind AS neighbor_kind, i.folder_id AS neighbor_folder_id, i.updated_at AS neighbor_updated_at FROM item_links l JOIN items i ON i.id = l.source_item_id WHERE l.target_item_id = ? AND i.deleted_at IS NULL ORDER BY i.updated_at DESC",
    )
    .bind(itemId)
    .all<LinkNeighborRow>();

  const outgoingRows = await db
    .prepare(
      "SELECT l.source_item_id, l.target_item_id, l.link_type, l.context_snippet, i.id AS neighbor_id, i.title AS neighbor_title, i.kind AS neighbor_kind, i.folder_id AS neighbor_folder_id, i.updated_at AS neighbor_updated_at FROM item_links l JOIN items i ON i.id = l.target_item_id WHERE l.source_item_id = ? AND i.deleted_at IS NULL ORDER BY i.updated_at DESC",
    )
    .bind(itemId)
    .all<LinkNeighborRow>();

  const mapRows = (rows: LinkNeighborRow[]) =>
    rows
      .filter((row) => isFolderAllowed(auth, row.neighbor_folder_id))
      .map((row) => ({
        source_item_id: row.source_item_id,
        target_item_id: row.target_item_id,
        link_type: row.link_type,
        context_snippet: row.context_snippet,
        item: {
          id: row.neighbor_id,
          title: row.neighbor_title,
          kind: row.neighbor_kind,
          folder_id: row.neighbor_folder_id,
          updated_at: row.neighbor_updated_at,
        },
      }));

  return {
    backlinks: mapRows(incomingRows.results),
    outgoing_links: mapRows(outgoingRows.results),
  };
}

export async function buildFullItemResponse(db: D1Database, row: ItemRow, auth: AuthContext) {
  const [tags, links] = await Promise.all([
    fetchItemTags(db, row.id),
    fetchItemLinks(db, row.id, auth),
  ]);
  return {
    ...serializeItemBase(row),
    tags,
    backlinks: links.backlinks,
    outgoing_links: links.outgoing_links,
  };
}

export type TagCreateOp =
  | { kind: "restore"; id: string }
  | { kind: "create"; id: string; name: string };

export function buildTagCreateStatements(
  db: D1Database,
  ops: TagCreateOp[],
  now: number,
  existsCondition?: { sql: string; bindings: Array<string | number | null> },
): D1PreparedStatement[] {
  return ops.map((op) => {
    if (op.kind === "restore") {
      return existsCondition
        ? db
            .prepare(`UPDATE tags SET deleted_at = NULL WHERE id = ? AND ${existsCondition.sql}`)
            .bind(op.id, ...existsCondition.bindings)
        : db.prepare("UPDATE tags SET deleted_at = NULL WHERE id = ?").bind(op.id);
    }
    return existsCondition
      ? db
          .prepare(
            `INSERT INTO tags (id, name, color, created_at, deleted_at) SELECT ?, ?, NULL, ?, NULL WHERE ${existsCondition.sql}`,
          )
          .bind(op.id, op.name, now, ...existsCondition.bindings)
      : db
          .prepare(
            "INSERT INTO tags (id, name, color, created_at, deleted_at) VALUES (?, ?, NULL, ?, NULL)",
          )
          .bind(op.id, op.name, now);
  });
}

export async function resolveTagAssignments(
  db: D1Database,
  tagsInput: string[] | undefined,
  tagIdsInput: string[] | undefined,
  now: number,
): Promise<
  | {
      ok: true;
      tagIds: string[];
      tagNames: string[];
      tags: TagSummary[];
      tagCreates: TagCreateOp[];
      createStatements: D1PreparedStatement[];
      mutatedTagIds: string[];
    }
  | { ok: false; status: 404; error: string }
> {
  const resolvedById = new Map<string, TagSummary>();
  const tagCreates: TagCreateOp[] = [];
  const mutatedTagIds: string[] = [];

  if (tagIdsInput && tagIdsInput.length > 0) {
    for (const tagId of tagIdsInput) {
      const existing = await db
        .prepare("SELECT id, name, color FROM tags WHERE id = ? AND deleted_at IS NULL")
        .bind(tagId)
        .first<TagSummary>();
      if (!existing) {
        return { ok: false, status: 404, error: `Tag not found: ${tagId}` };
      }
      resolvedById.set(existing.id, existing);
    }
  }

  if (tagsInput && tagsInput.length > 0) {
    for (const entry of tagsInput) {
      const existing = await db
        .prepare("SELECT id, name, color, deleted_at FROM tags WHERE id = ? OR name = ?")
        .bind(entry, entry)
        .first<TagSummary & { deleted_at: number | null }>();
      if (existing) {
        if (existing.deleted_at !== null) {
          tagCreates.push({ kind: "restore", id: existing.id });
          mutatedTagIds.push(existing.id);
        }
        resolvedById.set(existing.id, {
          id: existing.id,
          name: existing.name,
          color: existing.color,
        });
      } else {
        const newId = ulid();
        tagCreates.push({ kind: "create", id: newId, name: entry });
        mutatedTagIds.push(newId);
        resolvedById.set(newId, { id: newId, name: entry, color: null });
      }
    }
  }

  const tags = Array.from(resolvedById.values()).sort((a, b) => a.name.localeCompare(b.name));
  return {
    ok: true,
    tagIds: tags.map((t) => t.id),
    tagNames: tags.map((t) => t.name),
    tags,
    tagCreates,
    createStatements: buildTagCreateStatements(db, tagCreates, now),
    mutatedTagIds: Array.from(new Set(mutatedTagIds)),
  };
}

export function buildItemInsertStatement(db: D1Database, row: ItemRow): D1PreparedStatement {
  return db
    .prepare(
      "INSERT INTO items (id, folder_id, kind, mime_type, title, content_inline, blob_sha256, byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json, ai_index_status, revision, pinned, created_at, updated_at, deleted_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(
      row.id,
      row.folder_id,
      row.kind,
      row.mime_type,
      row.title,
      row.content_inline,
      row.blob_sha256,
      row.byte_size,
      row.metadata_json,
      row.extracted_text,
      row.encryption_mode,
      row.encryption_meta_json,
      row.ai_index_status,
      row.revision,
      row.pinned,
      row.created_at,
      row.updated_at,
      row.deleted_at,
    );
}

export function buildItemRevisionStatement(
  db: D1Database,
  params: {
    itemId: string;
    revision: number;
    kind: string;
    mimeType: string;
    title: string;
    contentInline: string | null;
    blobSha256: string | null;
    metadataJson: string;
    encryptionMode: string;
    encryptionMetaJson: string | null;
    actor: string;
    createdAt: number;
  },
  existsCondition?: { sql: string; bindings: Array<string | number | null> },
): D1PreparedStatement {
  if (existsCondition) {
    return db
      .prepare(
        `INSERT INTO item_revisions (id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, encryption_meta_json, actor, created_at) SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ? WHERE ${existsCondition.sql}`,
      )
      .bind(
        ulid(),
        params.itemId,
        params.revision,
        params.kind,
        params.mimeType,
        params.title,
        params.contentInline,
        params.blobSha256,
        params.metadataJson,
        params.encryptionMode,
        params.encryptionMetaJson,
        params.actor,
        params.createdAt,
        ...existsCondition.bindings,
      );
  }
  return db
    .prepare(
      "INSERT INTO item_revisions (id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, encryption_meta_json, actor, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(
      ulid(),
      params.itemId,
      params.revision,
      params.kind,
      params.mimeType,
      params.title,
      params.contentInline,
      params.blobSha256,
      params.metadataJson,
      params.encryptionMode,
      params.encryptionMetaJson,
      params.actor,
      params.createdAt,
    );
}

export function buildVaultScrubStatements(
  db: D1Database,
  params: {
    itemId: string;
    folderId: string | null;
  },
  existsCondition: { sql: string; bindings: Array<string | number | null> },
): D1PreparedStatement[] {
  return [
    db
      .prepare(
        `UPDATE item_revisions SET title = '[Encrypted]', content_inline = NULL, blob_sha256 = NULL, metadata_json = '{}' WHERE item_id = ? AND encryption_mode = 'none' AND ${existsCondition.sql}`,
      )
      .bind(params.itemId, ...existsCondition.bindings),
    db
      .prepare(
        `UPDATE sync_mutations SET folder_id = ?, result_json = json_object('client_mutation_id', client_mutation_id, 'status', status, 'replayed', json('false'), 'entity_type', entity_type, 'entity_id', entity_id, 'op', op, 'seq', seq, 'redacted', json('true')) WHERE entity_type = 'item' AND (entity_id = ? OR json_extract(result_json, '$.conflict_item_id') = ? OR json_extract(result_json, '$.conflict_item.id') = ? OR json_extract(result_json, '$.conflict.conflict_item_id') = ? OR json_extract(result_json, '$.conflict.conflict_item.id') = ?) AND ${existsCondition.sql}`,
      )
      .bind(
        params.folderId,
        params.itemId,
        params.itemId,
        params.itemId,
        params.itemId,
        params.itemId,
        ...existsCondition.bindings,
      ),
  ];
}

export async function wouldCreateCycle(
  db: D1Database,
  folderId: string,
  newParentId: string,
): Promise<boolean> {
  if (folderId === newParentId) {
    return true;
  }
  const visited = new Set<string>([folderId]);
  let current: string | null = newParentId;
  for (let depth = 0; depth < 128 && current !== null; depth += 1) {
    if (visited.has(current)) {
      return true;
    }
    visited.add(current);
    const parentRow: { parent_id: string | null } | null = await db
      .prepare("SELECT parent_id FROM folders WHERE id = ?")
      .bind(current)
      .first<{ parent_id: string | null }>();
    if (!parentRow) {
      return false;
    }
    current = parentRow.parent_id;
  }
  return false;
}

export async function loadTagFtsItems(db: D1Database, tagId: string): Promise<FtsItemInput[]> {
  const affectedItems = await db
    .prepare(
      "SELECT i.id, i.title, i.content_inline, i.extracted_text, i.encryption_mode, i.deleted_at FROM items i JOIN item_tags it ON it.item_id = i.id WHERE it.tag_id = ? AND i.deleted_at IS NULL AND i.encryption_mode = 'none'",
    )
    .bind(tagId)
    .all<FtsItemInput>();
  return affectedItems.results;
}

export async function collectTagFtsStatements(
  db: D1Database,
  tagId: string,
  mode: "exclude" | "include",
  tagName?: string,
  preloadedItems?: FtsItemInput[],
): Promise<D1PreparedStatement[]> {
  const items = preloadedItems ?? (await loadTagFtsItems(db, tagId));
  if (items.length === 0) {
    return [];
  }
  const tagsMap = await fetchItemTagsMap(
    db,
    items.map((item) => item.id),
  );
  const statements: D1PreparedStatement[] = [];
  for (const item of items) {
    const existing = tagsMap.get(item.id) ?? [];
    let nextNames: string[];
    if (mode === "exclude") {
      nextNames = existing.filter((tag) => tag.id !== tagId).map((tag) => tag.name);
    } else {
      const nameSet = new Set(existing.map((tag) => tag.name));
      if (tagName) {
        nameSet.add(tagName);
      }
      nextNames = Array.from(nameSet).sort((a, b) => a.localeCompare(b));
    }
    statements.push(...(await buildFtsSyncStatements(db, item, nextNames)));
  }
  return statements;
}

export function inlineLimitResponse(c: Context<AppEnv>, actualBytes: number) {
  return c.json(
    {
      error: "Inline content exceeds 256 KB limit",
      max_bytes: MAX_INLINE_CONTENT_BYTES,
      actual_bytes: actualBytes,
    },
    413,
  );
}
