import { Hono, type Context } from "hono";
import { ulid } from "ulidx";
import { z } from "zod";
import {
  hasScope,
  isFolderAllowed,
  requireAuth,
  requireFolderAccess,
  requireScopes,
  type AppEnv,
  type AuthContext,
} from "../auth/index";
import { buildFtsMatchQuery, buildFtsSyncStatements, loadItemTagNames } from "../lib/fts";
import {
  AI_INDEX_STATUSES,
  DEFAULT_MIME_BY_KIND,
  ENCRYPTION_MODES,
  ITEM_KINDS,
  MAX_INLINE_CONTENT_BYTES,
  blobR2Key,
  isTruthyQuery,
  isValidSha256,
  parseJsonBody,
  parseJsonObject,
  parseNullableJsonObject,
  utf8ByteLength,
} from "../lib/http";
import {
  QueryParseError,
  QueryValidationError,
  executeItemQuery,
  itemQuerySchema,
} from "../lib/item-query";
import { buildItemLinkStatements } from "../lib/links";
import { isBlobAccessibleForAuth } from "./blobs";

const createItemSchema = z.object({
  id: z.string().trim().min(1).max(128).optional(),
  folder_id: z.string().trim().min(1).max(128).nullable().optional(),
  kind: z.enum(ITEM_KINDS),
  mime_type: z.string().trim().min(1).max(256).optional(),
  title: z.string().max(1024).default(""),
  content_inline: z.string().nullable().optional(),
  blob_sha256: z.string().trim().nullable().optional(),
  metadata: z.record(z.string(), z.unknown()).optional(),
  extracted_text: z.string().nullable().optional(),
  encryption_mode: z.enum(ENCRYPTION_MODES).default("none"),
  encryption_meta: z.record(z.string(), z.unknown()).nullable().optional(),
  ai_index_status: z.enum(AI_INDEX_STATUSES).optional(),
  pinned: z.union([z.boolean(), z.literal(0), z.literal(1)]).default(false),
  tags: z.array(z.string().trim().min(1).max(128)).max(100).optional(),
  tag_ids: z.array(z.string().trim().min(1).max(128)).max(100).optional(),
});

const patchItemSchema = z.object({
  base_revision: z.number().int().min(1),
  folder_id: z.string().trim().min(1).max(128).nullable().optional(),
  kind: z.enum(ITEM_KINDS).optional(),
  mime_type: z.string().trim().min(1).max(256).optional(),
  title: z.string().max(1024).optional(),
  content_inline: z.string().nullable().optional(),
  blob_sha256: z.string().trim().nullable().optional(),
  metadata: z.record(z.string(), z.unknown()).optional(),
  extracted_text: z.string().nullable().optional(),
  encryption_mode: z.enum(ENCRYPTION_MODES).optional(),
  encryption_meta: z.record(z.string(), z.unknown()).nullable().optional(),
  ai_index_status: z.enum(AI_INDEX_STATUSES).optional(),
  pinned: z.union([z.boolean(), z.literal(0), z.literal(1)]).optional(),
  tags: z.array(z.string().trim().min(1).max(128)).max(100).optional(),
  tag_ids: z.array(z.string().trim().min(1).max(128)).max(100).optional(),
});

const restoreBodySchema = z.object({
  base_revision: z.number().int().min(1).optional(),
});

type ItemRow = {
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

type ItemRevisionRow = {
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

type TagSummary = {
  id: string;
  name: string;
  color: string | null;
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

function serializeItemBase(row: ItemRow) {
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

async function fetchItemRow(db: D1Database, id: string): Promise<ItemRow | null> {
  return db
    .prepare(
      "SELECT id, folder_id, kind, mime_type, title, content_inline, blob_sha256, byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json, ai_index_status, revision, pinned, created_at, updated_at, deleted_at FROM items WHERE id = ?",
    )
    .bind(id)
    .first<ItemRow>();
}

async function fetchItemTags(db: D1Database, itemId: string): Promise<TagSummary[]> {
  const rows = await db
    .prepare(
      "SELECT t.id, t.name, t.color FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ? AND t.deleted_at IS NULL ORDER BY t.name ASC",
    )
    .bind(itemId)
    .all<TagSummary>();
  return rows.results;
}

async function fetchItemLinks(db: D1Database, itemId: string, auth: AuthContext) {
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

async function buildFullItemResponse(db: D1Database, row: ItemRow, auth: AuthContext) {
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

async function resolveTagAssignments(
  db: D1Database,
  tagsInput: string[] | undefined,
  tagIdsInput: string[] | undefined,
  now: number,
): Promise<
  | {
      ok: true;
      tagIds: string[];
      tagNames: string[];
      createStatements: D1PreparedStatement[];
    }
  | { ok: false; status: 404; error: string }
> {
  const resolvedIds = new Set<string>();
  const resolvedNames = new Set<string>();
  const createStatements: D1PreparedStatement[] = [];

  if (tagIdsInput && tagIdsInput.length > 0) {
    for (const tagId of tagIdsInput) {
      const existing = await db
        .prepare("SELECT id, name FROM tags WHERE id = ? AND deleted_at IS NULL")
        .bind(tagId)
        .first<{ id: string; name: string }>();
      if (!existing) {
        return { ok: false, status: 404, error: `Tag not found: ${tagId}` };
      }
      resolvedIds.add(existing.id);
      resolvedNames.add(existing.name);
    }
  }

  if (tagsInput && tagsInput.length > 0) {
    for (const entry of tagsInput) {
      const existing = await db
        .prepare("SELECT id, name, deleted_at FROM tags WHERE id = ? OR name = ?")
        .bind(entry, entry)
        .first<{ id: string; name: string; deleted_at: number | null }>();
      if (existing) {
        if (existing.deleted_at !== null) {
          createStatements.push(
            db.prepare("UPDATE tags SET deleted_at = NULL WHERE id = ?").bind(existing.id),
          );
        }
        resolvedIds.add(existing.id);
        resolvedNames.add(existing.name);
      } else {
        const newId = ulid();
        createStatements.push(
          db
            .prepare(
              "INSERT INTO tags (id, name, color, created_at, deleted_at) VALUES (?, ?, NULL, ?, NULL)",
            )
            .bind(newId, entry, now),
        );
        resolvedIds.add(newId);
        resolvedNames.add(entry);
      }
    }
  }

  return {
    ok: true,
    tagIds: Array.from(resolvedIds),
    tagNames: Array.from(resolvedNames),
    createStatements,
  };
}

function inlineLimitResponse(c: Context<AppEnv>, actualBytes: number) {
  return c.json(
    {
      error: "Inline content exceeds 256 KB limit",
      max_bytes: MAX_INLINE_CONTENT_BYTES,
      actual_bytes: actualBytes,
    },
    413,
  );
}

export const itemRoutes = new Hono<AppEnv>();

itemRoutes.get(
  "/",
  requireAuth(),
  requireScopes("items:read"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const folderId = c.req.query("folder_id")?.trim();
    const kind = c.req.query("kind")?.trim();
    const tag = c.req.query("tag")?.trim();
    const q = c.req.query("q")?.trim();
    const pinnedParam = c.req.query("pinned")?.trim();
    const includeDeleted = isTruthyQuery(c.req.query("include_deleted"));

    const rawLimit = Number(c.req.query("limit") ?? "50");
    const rawOffset = Number(c.req.query("offset") ?? "0");
    if (!Number.isInteger(rawLimit) || rawLimit < 1 || rawLimit > 200) {
      return c.json({ error: "limit must be an integer between 1 and 200" }, 400);
    }
    if (!Number.isInteger(rawOffset) || rawOffset < 0) {
      return c.json({ error: "offset must be a non-negative integer" }, 400);
    }

    const conditions: string[] = [];
    const bindings: Array<string | number> = [];

    if (!includeDeleted) {
      conditions.push("i.deleted_at IS NULL");
    }

    if (folderId) {
      conditions.push("i.folder_id = ?");
      bindings.push(folderId);
    } else if (auth.folderScope !== null) {
      if (auth.folderScope.length === 0) {
        return c.json({ items: [], total: 0, limit: rawLimit, offset: rawOffset });
      }
      const placeholders = auth.folderScope.map(() => "?").join(", ");
      conditions.push(`i.folder_id IN (${placeholders})`);
      bindings.push(...auth.folderScope);
    }

    if (kind) {
      conditions.push("i.kind = ?");
      bindings.push(kind);
    }

    if (pinnedParam !== undefined && pinnedParam.length > 0) {
      const pinnedVal = isTruthyQuery(pinnedParam) ? 1 : 0;
      conditions.push("i.pinned = ?");
      bindings.push(pinnedVal);
    }

    if (tag) {
      conditions.push(
        "i.id IN (SELECT it.item_id FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE (t.id = ? OR t.name = ?) AND t.deleted_at IS NULL)",
      );
      bindings.push(tag, tag);
    }

    if (q) {
      const ftsQuery = buildFtsMatchQuery(q);
      if (ftsQuery) {
        conditions.push("i.encryption_mode = 'none'");
        conditions.push("i.id IN (SELECT item_id FROM items_fts WHERE items_fts MATCH ?)");
        bindings.push(ftsQuery);
      }
    }

    const whereClause = conditions.length > 0 ? `WHERE ${conditions.join(" AND ")}` : "";

    const countRow = await c.env.DB.prepare(
      `SELECT COUNT(*) AS total FROM items i ${whereClause}`,
    )
      .bind(...bindings)
      .first<{ total: number }>();

    const rows = await c.env.DB.prepare(
      `SELECT i.id, i.folder_id, i.kind, i.mime_type, i.title, i.content_inline, i.blob_sha256, i.byte_size, i.metadata_json, i.extracted_text, i.encryption_mode, i.encryption_meta_json, i.ai_index_status, i.revision, i.pinned, i.created_at, i.updated_at, i.deleted_at FROM items i ${whereClause} ORDER BY i.updated_at DESC LIMIT ? OFFSET ?`,
    )
      .bind(...bindings, rawLimit, rawOffset)
      .all<ItemRow>();

    return c.json({
      items: rows.results.map(serializeItemBase),
      total: countRow?.total ?? 0,
      limit: rawLimit,
      offset: rawOffset,
    });
  },
);

itemRoutes.post(
  "/",
  requireAuth(),
  requireScopes("items:write"),
  requireFolderAccess(),
  async (c) => {
    const auth = c.get("auth");
    const bodyResult = await parseJsonBody(c, createItemSchema);
    if (!bodyResult.ok) {
      return bodyResult.response;
    }
    const input = bodyResult.data;

    const contentInline = input.content_inline ?? null;
    if (contentInline !== null) {
      const bytes = utf8ByteLength(contentInline);
      if (bytes > MAX_INLINE_CONTENT_BYTES) {
        return inlineLimitResponse(c, bytes);
      }
    }

    const folderId = input.folder_id ?? null;
    if (folderId !== null) {
      const folder = await c.env.DB.prepare(
        "SELECT id, deleted_at FROM folders WHERE id = ?",
      )
        .bind(folderId)
        .first<{ id: string; deleted_at: number | null }>();
      if (!folder || folder.deleted_at !== null) {
        return c.json({ error: "Folder not found" }, 404);
      }
    }

    let blobSize = 0;
    const blobSha256 = input.blob_sha256 ?? null;
    if (blobSha256 !== null) {
      if (!isValidSha256(blobSha256)) {
        return c.json({ error: "blob_sha256 must be 64-character lowercase hex" }, 400);
      }
      const blobRow = await c.env.DB.prepare(
        "SELECT sha256, byte_size FROM blobs WHERE sha256 = ?",
      )
        .bind(blobSha256)
        .first<{ sha256: string; byte_size: number }>();
      if (!blobRow) {
        return c.json({ error: "Referenced blob not found" }, 404);
      }
      if (!(await isBlobAccessibleForAuth(c.env.DB, auth, blobSha256))) {
        return c.json({ error: "Forbidden", message: "Blob access denied" }, 403);
      }
      blobSize = blobRow.byte_size;
    }

    const now = Date.now();
    const tagResolution = await resolveTagAssignments(
      c.env.DB,
      input.tags,
      input.tag_ids,
      now,
    );
    if (!tagResolution.ok) {
      return c.json({ error: tagResolution.error }, tagResolution.status);
    }

    const itemId = input.id ?? ulid();
    const existingItem = await c.env.DB.prepare("SELECT id FROM items WHERE id = ?")
      .bind(itemId)
      .first<{ id: string }>();
    if (existingItem) {
      return c.json({ error: "Item already exists" }, 409);
    }

    const mimeType = input.mime_type ?? DEFAULT_MIME_BY_KIND[input.kind];
    const byteSize = contentInline !== null ? utf8ByteLength(contentInline) : blobSize;
    const metadataJson = JSON.stringify(input.metadata ?? {});
    const encryptionMode = input.encryption_mode;
    const encryptionMetaJson =
      input.encryption_meta !== undefined && input.encryption_meta !== null
        ? JSON.stringify(input.encryption_meta)
        : null;
    const aiIndexStatus =
      encryptionMode === "e2ee_v1" ? "disabled" : (input.ai_index_status ?? "pending");
    const pinnedInt = input.pinned === true || input.pinned === 1 ? 1 : 0;

    const statements: D1PreparedStatement[] = [
      c.env.DB.prepare(
        "INSERT INTO items (id, folder_id, kind, mime_type, title, content_inline, blob_sha256, byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json, ai_index_status, revision, pinned, created_at, updated_at, deleted_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?, NULL)",
      ).bind(
        itemId,
        folderId,
        input.kind,
        mimeType,
        input.title,
        contentInline,
        blobSha256,
        byteSize,
        metadataJson,
        input.extracted_text ?? null,
        encryptionMode,
        encryptionMetaJson,
        aiIndexStatus,
        pinnedInt,
        now,
        now,
      ),
      c.env.DB.prepare(
        "INSERT INTO item_revisions (id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, encryption_meta_json, actor, created_at) VALUES (?, ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
      ).bind(
        ulid(),
        itemId,
        input.kind,
        mimeType,
        input.title,
        contentInline,
        blobSha256,
        metadataJson,
        encryptionMode,
        encryptionMetaJson,
        auth.actor,
        now,
      ),
      ...tagResolution.createStatements,
      ...tagResolution.tagIds.map((tagId) =>
        c.env.DB.prepare("INSERT OR IGNORE INTO item_tags (item_id, tag_id) VALUES (?, ?)").bind(
          itemId,
          tagId,
        ),
      ),
    ];

    const linkStatements = await buildItemLinkStatements(
      c.env.DB,
      itemId,
      encryptionMode,
      contentInline,
    );
    const ftsStatements = await buildFtsSyncStatements(
      c.env.DB,
      {
        id: itemId,
        title: input.title,
        content_inline: contentInline,
        extracted_text: input.extracted_text ?? null,
        encryption_mode: encryptionMode,
        deleted_at: null,
      },
      tagResolution.tagNames,
    );

    await c.env.DB.batch([...statements, ...linkStatements, ...ftsStatements]);

    const created = await fetchItemRow(c.env.DB, itemId);
    return c.json(await buildFullItemResponse(c.env.DB, created!, auth), 201);
  },
);

itemRoutes.get("/:id", requireAuth(), requireScopes("items:read"), async (c) => {
  const auth = c.get("auth");
  const itemId = c.req.param("id").trim();
  const row = await fetchItemRow(c.env.DB, itemId);
  if (!row) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, row.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }
  return c.json(await buildFullItemResponse(c.env.DB, row, auth));
});

itemRoutes.patch("/:id", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const itemId = c.req.param("id").trim();

  const existing = await fetchItemRow(c.env.DB, itemId);
  if (!existing) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const bodyResult = await parseJsonBody(c, patchItemSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const input = bodyResult.data;

  if (input.folder_id !== undefined && !isFolderAllowed(auth, input.folder_id)) {
    return c.json({ error: "Forbidden", message: "Target folder access denied" }, 403);
  }

  if (input.content_inline !== undefined && input.content_inline !== null) {
    const bytes = utf8ByteLength(input.content_inline);
    if (bytes > MAX_INLINE_CONTENT_BYTES) {
      return inlineLimitResponse(c, bytes);
    }
  }

  if (existing.revision !== input.base_revision) {
    return c.json(
      {
        error: "Revision conflict",
        current_revision: existing.revision,
        base_revision: input.base_revision,
        current_item: serializeItemBase(existing),
      },
      409,
    );
  }

  const nextFolderId = input.folder_id !== undefined ? input.folder_id : existing.folder_id;
  if (input.folder_id !== undefined && input.folder_id !== null) {
    const folder = await c.env.DB.prepare(
      "SELECT id, deleted_at FROM folders WHERE id = ?",
    )
      .bind(input.folder_id)
      .first<{ id: string; deleted_at: number | null }>();
    if (!folder || folder.deleted_at !== null) {
      return c.json({ error: "Folder not found" }, 404);
    }
  }

  const nextKind = input.kind ?? existing.kind;
  const nextMimeType = input.mime_type ?? existing.mime_type;
  const nextTitle = input.title ?? existing.title;
  const nextContentInline =
    input.content_inline !== undefined ? input.content_inline : existing.content_inline;
  const nextBlobSha =
    input.blob_sha256 !== undefined ? input.blob_sha256 : existing.blob_sha256;

  let nextBlobSize = 0;
  if (nextBlobSha !== null) {
    if (!isValidSha256(nextBlobSha)) {
      return c.json({ error: "blob_sha256 must be 64-character lowercase hex" }, 400);
    }
    const blobRow = await c.env.DB.prepare(
      "SELECT sha256, byte_size FROM blobs WHERE sha256 = ?",
    )
      .bind(nextBlobSha)
      .first<{ sha256: string; byte_size: number }>();
    if (!blobRow) {
      return c.json({ error: "Referenced blob not found" }, 404);
    }
    if (
      input.blob_sha256 !== undefined &&
      input.blob_sha256 !== null &&
      !(await isBlobAccessibleForAuth(c.env.DB, auth, nextBlobSha))
    ) {
      return c.json({ error: "Forbidden", message: "Blob access denied" }, 403);
    }
    nextBlobSize = blobRow.byte_size;
  }

  const nextByteSize =
    nextContentInline !== null ? utf8ByteLength(nextContentInline) : nextBlobSize;
  const nextMetadataJson =
    input.metadata !== undefined ? JSON.stringify(input.metadata) : existing.metadata_json;
  const nextExtractedText =
    input.extracted_text !== undefined ? input.extracted_text : existing.extracted_text;
  const nextEncryptionMode = input.encryption_mode ?? existing.encryption_mode;
  const nextEncryptionMetaJson =
    input.encryption_meta !== undefined
      ? input.encryption_meta === null
        ? null
        : JSON.stringify(input.encryption_meta)
      : existing.encryption_meta_json;
  const nextAiIndexStatus =
    nextEncryptionMode === "e2ee_v1"
      ? "disabled"
      : (input.ai_index_status ?? existing.ai_index_status);
  const nextPinned =
    input.pinned !== undefined
      ? input.pinned === true || input.pinned === 1
        ? 1
        : 0
      : existing.pinned;

  const now = Date.now();
  const nextRevision = existing.revision + 1;

  let tagResolution:
    | {
        ok: true;
        tagIds: string[];
        tagNames: string[];
        createStatements: D1PreparedStatement[];
      }
    | undefined;

  if (input.tags !== undefined || input.tag_ids !== undefined) {
    const resolved = await resolveTagAssignments(
      c.env.DB,
      input.tags,
      input.tag_ids,
      now,
    );
    if (!resolved.ok) {
      return c.json({ error: resolved.error }, resolved.status);
    }
    tagResolution = resolved;
  }

  const tagStatements: D1PreparedStatement[] = tagResolution
    ? [
        c.env.DB.prepare("DELETE FROM item_tags WHERE item_id = ?").bind(itemId),
        ...tagResolution.createStatements,
        ...tagResolution.tagIds.map((tagId) =>
          c.env.DB.prepare("INSERT OR IGNORE INTO item_tags (item_id, tag_id) VALUES (?, ?)").bind(
            itemId,
            tagId,
          ),
        ),
      ]
    : [];

  const linkStatements = await buildItemLinkStatements(
    c.env.DB,
    itemId,
    nextEncryptionMode,
    nextContentInline,
  );
  const ftsStatements = await buildFtsSyncStatements(
    c.env.DB,
    {
      id: itemId,
      title: nextTitle,
      content_inline: nextContentInline,
      extracted_text: nextExtractedText,
      encryption_mode: nextEncryptionMode,
      deleted_at: existing.deleted_at,
    },
    tagResolution?.tagNames,
  );

  const updateStmt = c.env.DB.prepare(
    "UPDATE items SET folder_id = ?, kind = ?, mime_type = ?, title = ?, content_inline = ?, blob_sha256 = ?, byte_size = ?, metadata_json = ?, extracted_text = ?, encryption_mode = ?, encryption_meta_json = ?, ai_index_status = ?, revision = ?, pinned = ?, updated_at = ? WHERE id = ? AND revision = ?",
  ).bind(
    nextFolderId,
    nextKind,
    nextMimeType,
    nextTitle,
    nextContentInline,
    nextBlobSha,
    nextByteSize,
    nextMetadataJson,
    nextExtractedText,
    nextEncryptionMode,
    nextEncryptionMetaJson,
    nextAiIndexStatus,
    nextRevision,
    nextPinned,
    now,
    itemId,
    input.base_revision,
  );

  const revisionStmt = c.env.DB.prepare(
    "INSERT INTO item_revisions (id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, encryption_meta_json, actor, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
  ).bind(
    ulid(),
    itemId,
    nextRevision,
    nextKind,
    nextMimeType,
    nextTitle,
    nextContentInline,
    nextBlobSha,
    nextMetadataJson,
    nextEncryptionMode,
    nextEncryptionMetaJson,
    auth.actor,
    now,
  );

  try {
    const results = await c.env.DB.batch([
      updateStmt,
      revisionStmt,
      ...tagStatements,
      ...linkStatements,
      ...ftsStatements,
    ]);
    if (results[0].meta.changes !== 1) {
      const reloaded = await fetchItemRow(c.env.DB, itemId);
      return c.json(
        {
          error: "Revision conflict",
          current_revision: reloaded?.revision ?? existing.revision,
          base_revision: input.base_revision,
        },
        409,
      );
    }
  } catch {
    const reloaded = await fetchItemRow(c.env.DB, itemId);
    if (reloaded && reloaded.revision !== input.base_revision) {
      return c.json(
        {
          error: "Revision conflict",
          current_revision: reloaded.revision,
          base_revision: input.base_revision,
        },
        409,
      );
    }
    throw new Error("Failed to update item");
  }

  const updated = await fetchItemRow(c.env.DB, itemId);
  return c.json(await buildFullItemResponse(c.env.DB, updated!, auth));
});

itemRoutes.delete("/:id", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const itemId = c.req.param("id").trim();
  const permanent = isTruthyQuery(c.req.query("permanent"));

  if (permanent && !hasScope(auth, "owner")) {
    return c.json(
      { error: "Forbidden", message: "Permanent delete requires owner scope" },
      403,
    );
  }

  const existing = await fetchItemRow(c.env.DB, itemId);
  if (!existing) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const now = Date.now();
  if (permanent) {
    await c.env.DB.batch([
      c.env.DB.prepare("DELETE FROM items_fts WHERE item_id = ?").bind(itemId),
      c.env.DB.prepare("DELETE FROM items WHERE id = ?").bind(itemId),
    ]);
    return c.json({ ok: true, id: itemId, permanent: true, deleted_at: now });
  }

  const deletedAt = existing.deleted_at ?? now;
  await c.env.DB.batch([
    c.env.DB.prepare("UPDATE items SET deleted_at = ?, updated_at = ? WHERE id = ?").bind(
      deletedAt,
      now,
      itemId,
    ),
    c.env.DB.prepare("DELETE FROM items_fts WHERE item_id = ?").bind(itemId),
  ]);

  return c.json({ ok: true, id: itemId, permanent: false, deleted_at: deletedAt });
});

itemRoutes.get("/:id/revisions", requireAuth(), requireScopes("items:read"), async (c) => {
  const auth = c.get("auth");
  const itemId = c.req.param("id").trim();
  const existing = await fetchItemRow(c.env.DB, itemId);
  if (!existing) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const rows = await c.env.DB.prepare(
    "SELECT id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, encryption_meta_json, actor, created_at FROM item_revisions WHERE item_id = ? ORDER BY revision DESC",
  )
    .bind(itemId)
    .all<ItemRevisionRow>();

  return c.json({
    item_id: itemId,
    revisions: rows.results.map((rev) => ({
      id: rev.id,
      item_id: rev.item_id,
      revision: rev.revision,
      kind: rev.kind,
      mime_type: rev.mime_type,
      title: rev.title,
      content_inline: rev.content_inline,
      blob_sha256: rev.blob_sha256,
      metadata: parseJsonObject(rev.metadata_json),
      encryption_mode: rev.encryption_mode,
      encryption_meta: parseNullableJsonObject(rev.encryption_meta_json),
      actor: rev.actor,
      created_at: rev.created_at,
    })),
  });
});

itemRoutes.post("/:id/restore/:rev", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const itemId = c.req.param("id").trim();
  const targetRevNum = Number(c.req.param("rev"));
  if (!Number.isInteger(targetRevNum) || targetRevNum < 1) {
    return c.json({ error: "Invalid revision number" }, 400);
  }

  const existing = await fetchItemRow(c.env.DB, itemId);
  if (!existing) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const rawText = await c.req.text();
  if (rawText.trim().length > 0) {
    let parsedRaw: unknown;
    try {
      parsedRaw = JSON.parse(rawText);
    } catch {
      return c.json({ error: "Invalid JSON body" }, 400);
    }
    const parsedBody = restoreBodySchema.safeParse(parsedRaw);
    if (!parsedBody.success) {
      return c.json({ error: "Validation failed" }, 400);
    }
    if (
      parsedBody.data.base_revision !== undefined &&
      parsedBody.data.base_revision !== existing.revision
    ) {
      return c.json(
        {
          error: "Revision conflict",
          current_revision: existing.revision,
          base_revision: parsedBody.data.base_revision,
        },
        409,
      );
    }
  }

  const targetRev = await c.env.DB.prepare(
    "SELECT id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, encryption_meta_json, actor, created_at FROM item_revisions WHERE item_id = ? AND revision = ?",
  )
    .bind(itemId, targetRevNum)
    .first<ItemRevisionRow>();

  if (!targetRev) {
    return c.json({ error: "Revision not found" }, 404);
  }

  if (targetRev.content_inline !== null) {
    const bytes = utf8ByteLength(targetRev.content_inline);
    if (bytes > MAX_INLINE_CONTENT_BYTES) {
      return inlineLimitResponse(c, bytes);
    }
  }

  let restoredByteSize = 0;
  if (targetRev.content_inline !== null) {
    restoredByteSize = utf8ByteLength(targetRev.content_inline);
  } else if (targetRev.blob_sha256 !== null) {
    const blobRow = await c.env.DB.prepare("SELECT byte_size FROM blobs WHERE sha256 = ?")
      .bind(targetRev.blob_sha256)
      .first<{ byte_size: number }>();
    restoredByteSize = blobRow?.byte_size ?? 0;
  }

  const now = Date.now();
  const nextRevision = existing.revision + 1;

  const tagNames = await loadItemTagNames(c.env.DB, itemId);
  const linkStatements = await buildItemLinkStatements(
    c.env.DB,
    itemId,
    targetRev.encryption_mode,
    targetRev.content_inline,
  );
  const ftsStatements = await buildFtsSyncStatements(
    c.env.DB,
    {
      id: itemId,
      title: targetRev.title,
      content_inline: targetRev.content_inline,
      extracted_text: existing.extracted_text,
      encryption_mode: targetRev.encryption_mode,
      deleted_at: null,
    },
    tagNames,
  );

  const restoredKind = targetRev.kind ?? existing.kind;
  const restoredMimeType = targetRev.mime_type ?? existing.mime_type;
  const restoredAiIndexStatus =
    targetRev.encryption_mode === "e2ee_v1" ? "disabled" : existing.ai_index_status;

  const updateStmt = c.env.DB.prepare(
    "UPDATE items SET kind = ?, mime_type = ?, title = ?, content_inline = ?, blob_sha256 = ?, byte_size = ?, metadata_json = ?, encryption_mode = ?, encryption_meta_json = ?, ai_index_status = ?, revision = ?, updated_at = ?, deleted_at = NULL WHERE id = ? AND revision = ?",
  ).bind(
    restoredKind,
    restoredMimeType,
    targetRev.title,
    targetRev.content_inline,
    targetRev.blob_sha256,
    restoredByteSize,
    targetRev.metadata_json,
    targetRev.encryption_mode,
    targetRev.encryption_meta_json,
    restoredAiIndexStatus,
    nextRevision,
    now,
    itemId,
    existing.revision,
  );

  const revisionStmt = c.env.DB.prepare(
    "INSERT INTO item_revisions (id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, encryption_meta_json, actor, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
  ).bind(
    ulid(),
    itemId,
    nextRevision,
    restoredKind,
    restoredMimeType,
    targetRev.title,
    targetRev.content_inline,
    targetRev.blob_sha256,
    targetRev.metadata_json,
    targetRev.encryption_mode,
    targetRev.encryption_meta_json,
    auth.actor,
    now,
  );

  try {
    const results = await c.env.DB.batch([
      updateStmt,
      revisionStmt,
      ...linkStatements,
      ...ftsStatements,
    ]);
    if (results[0].meta.changes !== 1) {
      return c.json({ error: "Revision conflict" }, 409);
    }
  } catch {
    return c.json({ error: "Revision conflict" }, 409);
  }

  const restored = await fetchItemRow(c.env.DB, itemId);
  return c.json(await buildFullItemResponse(c.env.DB, restored!, auth));
});

itemRoutes.get("/:id/backlinks", requireAuth(), requireScopes("items:read"), async (c) => {
  const auth = c.get("auth");
  const itemId = c.req.param("id").trim();
  const existing = await fetchItemRow(c.env.DB, itemId);
  if (!existing) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const links = await fetchItemLinks(c.env.DB, itemId, auth);
  return c.json({
    item_id: itemId,
    backlinks: links.backlinks,
    outgoing_links: links.outgoing_links,
  });
});

itemRoutes.post("/:id/query", requireAuth(), requireScopes("items:read"), async (c) => {
  const auth = c.get("auth");
  const itemId = c.req.param("id").trim();
  const existing = await fetchItemRow(c.env.DB, itemId);
  if (!existing || existing.deleted_at !== null) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }
  if (existing.encryption_mode === "e2ee_v1") {
    return c.json(
      { error: "Forbidden", message: "Encrypted vault items cannot be queried server-side" },
      403,
    );
  }

  const bodyResult = await parseJsonBody(c, itemQuerySchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }

  let content = existing.content_inline;
  if (content === null) {
    if (existing.blob_sha256 === null) {
      content = "";
    } else {
      const blobObj = await c.env.BLOBS.get(blobR2Key(existing.blob_sha256));
      if (!blobObj) {
        return c.json({ error: "Item blob not found in R2" }, 404);
      }
      content = await blobObj.text();
    }
  }

  try {
    const result = executeItemQuery(existing.id, existing.kind, content, bodyResult.data);
    return c.json(result);
  } catch (error) {
    if (error instanceof QueryValidationError) {
      return c.json({ error: error.message }, 400);
    }
    if (error instanceof QueryParseError) {
      return c.json({ error: error.message }, 422);
    }
    throw error;
  }
});
