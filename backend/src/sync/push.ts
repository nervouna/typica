import { ulid } from "ulidx";
import { z } from "zod";
import { enqueueAiReindex } from "../ai/pipeline";
import { hasScope, isFolderAllowed, isOwnerSession, type AuthContext } from "../auth/index";
import { buildFtsSyncStatements, buildFtsSyncStatementsFromPlan, prepareFtsSyncPlan } from "../lib/fts";
import {
  AI_INDEX_STATUSES,
  DEFAULT_MIME_BY_KIND,
  ENCRYPTION_MODES,
  ITEM_KINDS,
  MAX_INLINE_CONTENT_BYTES,
  isValidSha256,
  parseJsonObject,
  parseNullableJsonObject,
  utf8ByteLength,
} from "../lib/http";
import {
  buildItemLinkStatements,
  buildItemLinkStatementsFromPlan,
  prepareItemLinkPlan,
} from "../lib/links";
import { isBlobAccessibleForAuth } from "../routes/blobs";
import {
  AI_INDEX_POLICIES,
  buildItemInsertStatement,
  buildItemRevisionStatement,
  buildTagCreateStatements,
  buildVaultScrubStatements,
  collectTagFtsStatements,
  fetchItemRow,
  fetchItemTags,
  formatUtcConflictTimestamp,
  isKeymapConfigKey,
  resolveTagAssignments,
  serializeConfig,
  serializeFolder,
  serializeItemBase,
  wouldCreateCycle,
  type ConfigRow,
  type FolderRow,
  type ItemRow,
  type TagCreateOp,
  type TagRow,
  type TagSummary,
} from "./entities";
import type { SyncEntityType, SyncOp } from "./hub";
import {
  buildConditionalSyncLogStatement,
  buildSyncLogStatement,
  getCommittedSyncSeq,
  runWithSyncSeq,
  runWithSyncSeqs,
  type SyncLogEntryInput,
} from "./log";

export const pushMutationSchema = z.object({
  client_mutation_id: z.string().trim().min(1).max(128),
  entity_type: z.enum(["item", "folder", "tag", "config"]),
  entity_id: z.string().trim().min(1).max(128).optional(),
  op: z.enum(["upsert", "delete"]),
  base_revision: z.number().int().min(0).nullable().optional(),
  permanent: z.union([z.boolean(), z.literal(0), z.literal(1)]).optional(),
  data: z.record(z.string(), z.unknown()).optional(),
  payload: z.record(z.string(), z.unknown()).optional(),
});

export const pushRequestSchema = z.object({
  mutations: z.array(pushMutationSchema).min(1).max(100),
});

export type PushMutationInput = z.infer<typeof pushMutationSchema>;

const pushItemUpsertSchema = z.object({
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
  deleted_at: z.number().int().nullable().optional(),
});

const pushFolderUpsertSchema = z.object({
  parent_id: z.string().trim().min(1).max(128).nullable().optional(),
  name: z.string().trim().min(1).max(256).optional(),
  icon: z.string().trim().min(1).max(128).nullable().optional(),
  sort_order: z.number().int().min(-1_000_000).max(1_000_000).optional(),
  is_vault: z.union([z.boolean(), z.literal(0), z.literal(1)]).optional(),
  ai_index_policy: z.enum(AI_INDEX_POLICIES).optional(),
});

const pushTagUpsertSchema = z.object({
  name: z.string().trim().min(1).max(128).optional(),
  color: z.string().trim().min(1).max(64).nullable().optional(),
});

const pushConfigUpsertSchema = z.object({
  value: z.unknown(),
});

type StoredMutationRow = {
  client_mutation_id: string;
  entity_type: SyncEntityType;
  entity_id: string;
  op: SyncOp;
  seq: number | null;
  status: string;
  folder_id: string | null;
  result_json: string;
};

export class PushHttpError extends Error {
  readonly status: 400 | 403 | 404 | 409 | 413;
  readonly body: Record<string, unknown>;

  constructor(status: 400 | 403 | 404 | 409 | 413, body: Record<string, unknown>) {
    super(typeof body.error === "string" ? body.error : "Push failed");
    this.status = status;
    this.body = body;
  }
}

function getMutationData(mutation: PushMutationInput): Record<string, unknown> {
  return mutation.data ?? mutation.payload ?? {};
}

function resolveEntityId(mutation: PushMutationInput, data: Record<string, unknown>): string | undefined {
  if (mutation.entity_id) {
    return mutation.entity_id;
  }
  if (typeof data.id === "string" && data.id.trim().length > 0) {
    return data.id.trim();
  }
  if (mutation.entity_type === "config" && typeof data.key === "string" && data.key.trim().length > 0) {
    return data.key.trim();
  }
  return undefined;
}

function resolveBaseRevision(
  mutation: PushMutationInput,
  data: Record<string, unknown>,
): number | null | undefined {
  if (mutation.base_revision !== undefined) {
    return mutation.base_revision;
  }
  if (typeof data.base_revision === "number" && Number.isInteger(data.base_revision)) {
    return data.base_revision;
  }
  return undefined;
}

function resolvePermanent(mutation: PushMutationInput, data: Record<string, unknown>): boolean {
  return (
    mutation.permanent === true ||
    mutation.permanent === 1 ||
    data.permanent === true ||
    data.permanent === 1
  );
}

function buildMutationRecordStatement(
  db: D1Database,
  params: {
    clientMutationId: string;
    entityType: SyncEntityType;
    entityId: string;
    op: SyncOp;
    seq: number | null;
    status: "applied" | "conflict";
    folderId: string | null;
    result: Record<string, unknown>;
    createdAt: number;
  },
  existsCondition?: { sql: string; bindings: Array<string | number | null> },
): D1PreparedStatement {
  const resultJson = JSON.stringify(params.result);
  if (existsCondition) {
    return db
      .prepare(
        `INSERT INTO sync_mutations (client_mutation_id, entity_type, entity_id, op, seq, status, folder_id, result_json, created_at) SELECT ?, ?, ?, ?, ?, ?, ?, ?, ? WHERE ${existsCondition.sql}`,
      )
      .bind(
        params.clientMutationId,
        params.entityType,
        params.entityId,
        params.op,
        params.seq,
        params.status,
        params.folderId,
        resultJson,
        params.createdAt,
        ...existsCondition.bindings,
      );
  }
  return db
    .prepare(
      "INSERT INTO sync_mutations (client_mutation_id, entity_type, entity_id, op, seq, status, folder_id, result_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(
      params.clientMutationId,
      params.entityType,
      params.entityId,
      params.op,
      params.seq,
      params.status,
      params.folderId,
      resultJson,
      params.createdAt,
    );
}

async function lookupStoredMutation(
  db: D1Database,
  auth: AuthContext,
  clientMutationId: string,
): Promise<Record<string, unknown> | null> {
  const stored = await db
    .prepare(
      "SELECT client_mutation_id, entity_type, entity_id, op, seq, status, folder_id, result_json FROM sync_mutations WHERE client_mutation_id = ?",
    )
    .bind(clientMutationId)
    .first<StoredMutationRow>();
  if (!stored) {
    return null;
  }
  if (auth.folderScope !== null) {
    if (stored.entity_type === "config") {
      throw new PushHttpError(403, {
        error: "Forbidden",
        message: "Folder-scoped tokens cannot access global config",
      });
    }
    if (stored.entity_type === "folder" && !isFolderAllowed(auth, stored.entity_id)) {
      throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
    }
    if (stored.entity_type === "item" && !isFolderAllowed(auth, stored.folder_id)) {
      throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
    }
  }
  if (
    stored.entity_type === "config" &&
    isKeymapConfigKey(stored.entity_id) &&
    !isOwnerSession(auth)
  ) {
    throw new PushHttpError(403, {
      error: "Forbidden",
      message: "Keymap config mutations require an owner session",
    });
  }
  const parsed = JSON.parse(stored.result_json) as Record<string, unknown>;
  return { ...parsed, replayed: true };
}

async function preflightBatchAuth(
  db: D1Database,
  auth: AuthContext,
  mutations: PushMutationInput[],
): Promise<void> {
  const createdItemFoldersInBatch = new Map<string, string | null>();
  for (const mutation of mutations) {
    const data = getMutationData(mutation);
    const entityId = resolveEntityId(mutation, data);
    if (resolvePermanent(mutation, data) && !hasScope(auth, "owner")) {
      throw new PushHttpError(403, {
        error: "Forbidden",
        message: "Permanent delete requires owner scope",
      });
    }
    if (auth.folderScope === null) {
      if (
        mutation.entity_type === "config" &&
        entityId &&
        isKeymapConfigKey(entityId) &&
        !isOwnerSession(auth)
      ) {
        throw new PushHttpError(403, {
          error: "Forbidden",
          message: "Keymap config mutations require an owner session",
        });
      }
      continue;
    }
    if (mutation.entity_type === "config") {
      throw new PushHttpError(403, {
        error: "Forbidden",
        message: "Folder-scoped tokens cannot access global config",
      });
    }
    if (mutation.entity_type === "folder") {
      if (!entityId || !isFolderAllowed(auth, entityId)) {
        throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
      }
      if (
        mutation.op === "upsert" &&
        "parent_id" in data &&
        data.parent_id !== undefined &&
        !isFolderAllowed(auth, data.parent_id as string | null)
      ) {
        throw new PushHttpError(403, { error: "Forbidden", message: "Target parent folder denied" });
      }
    }
    if (mutation.entity_type === "item") {
      if (
        mutation.op === "upsert" &&
        "folder_id" in data &&
        data.folder_id !== undefined &&
        !isFolderAllowed(auth, data.folder_id as string | null)
      ) {
        throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
      }
      if (entityId && createdItemFoldersInBatch.has(entityId)) {
        const batchFolderId =
          mutation.op === "upsert" && "folder_id" in data && data.folder_id !== undefined
            ? (data.folder_id as string | null)
            : (createdItemFoldersInBatch.get(entityId) ?? null);
        if (!isFolderAllowed(auth, batchFolderId)) {
          throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
        }
        createdItemFoldersInBatch.set(entityId, batchFolderId);
        continue;
      }
      const existing = entityId
        ? await db
            .prepare("SELECT folder_id FROM items WHERE id = ?")
            .bind(entityId)
            .first<{ folder_id: string | null }>()
        : null;
      if (existing) {
        if (!isFolderAllowed(auth, existing.folder_id)) {
          throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
        }
      } else if (mutation.op === "upsert") {
        if (!("folder_id" in data) || !isFolderAllowed(auth, data.folder_id as string | null)) {
          throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
        }
        if (entityId) {
          createdItemFoldersInBatch.set(entityId, data.folder_id as string | null);
        }
      }
    }
  }
}

async function resolveBlobSizeForPush(
  db: D1Database,
  auth: AuthContext,
  blobSha256: string | null,
  checkGrant: boolean,
): Promise<number> {
  if (blobSha256 === null) {
    return 0;
  }
  if (!isValidSha256(blobSha256)) {
    throw new PushHttpError(400, { error: "blob_sha256 must be 64-character lowercase hex" });
  }
  const blobRow = await db
    .prepare("SELECT sha256, byte_size FROM blobs WHERE sha256 = ?")
    .bind(blobSha256)
    .first<{ sha256: string; byte_size: number }>();
  if (!blobRow) {
    throw new PushHttpError(404, { error: "Referenced blob not found" });
  }
  if (checkGrant && !(await isBlobAccessibleForAuth(db, auth, blobSha256))) {
    throw new PushHttpError(403, { error: "Forbidden", message: "Blob access denied" });
  }
  return blobRow.byte_size;
}

async function verifyTargetFolderExists(db: D1Database, folderId: string | null): Promise<void> {
  if (folderId === null) {
    return;
  }
  const folder = await db
    .prepare("SELECT id, deleted_at FROM folders WHERE id = ?")
    .bind(folderId)
    .first<{ id: string; deleted_at: number | null }>();
  if (!folder || folder.deleted_at !== null) {
    throw new PushHttpError(404, { error: "Folder not found" });
  }
}

function buildTagSyncEntries(mutatedTagIds: string[], seqs: number[], now: number): SyncLogEntryInput[] {
  return mutatedTagIds.map((tagId, idx) => ({
    seq: seqs[idx],
    entityType: "tag",
    entityId: tagId,
    op: "upsert",
    createdAt: now,
  }));
}

async function createConflictCopyItem(
  env: Cloudflare.Env,
  auth: AuthContext,
  params: {
    clientMutationId: string;
    targetItemId: string;
    baseRevision: number;
    existing: ItemRow | null;
    input: z.infer<typeof pushItemUpsertSchema>;
    now: number;
  },
): Promise<Record<string, unknown>> {
  const { existing, input, now } = params;
  const folderId = input.folder_id !== undefined ? input.folder_id : (existing?.folder_id ?? null);
  await verifyTargetFolderExists(env.DB, folderId);

  const kind = input.kind ?? existing?.kind ?? "markdown";
  const mimeType =
    input.mime_type ??
    existing?.mime_type ??
    DEFAULT_MIME_BY_KIND[kind as keyof typeof DEFAULT_MIME_BY_KIND] ??
    "text/plain";
  const encryptionMode = input.encryption_mode ?? existing?.encryption_mode ?? "none";
  const rawSourceTitle = input.title ?? existing?.title ?? "";
  const baseTitle = rawSourceTitle.length > 0 ? rawSourceTitle : "Untitled";
  const conflictTitle =
    encryptionMode === "e2ee_v1"
      ? "[Encrypted]"
      : `${baseTitle} (Conflict ${formatUtcConflictTimestamp(now)})`;
  const contentInline =
    input.content_inline !== undefined ? input.content_inline : (existing?.content_inline ?? null);
  const blobSha256 =
    input.blob_sha256 !== undefined ? input.blob_sha256 : (existing?.blob_sha256 ?? null);
  const blobSize = await resolveBlobSizeForPush(
    env.DB,
    auth,
    blobSha256,
    input.blob_sha256 !== undefined && input.blob_sha256 !== null,
  );
  const byteSize = contentInline !== null ? utf8ByteLength(contentInline) : blobSize;
  const rawMetadataJson =
    input.metadata !== undefined
      ? JSON.stringify(input.metadata)
      : (existing?.metadata_json ?? "{}");
  const metadataJson =
    encryptionMode === "e2ee_v1"
      ? JSON.stringify({
          ...parseJsonObject(rawMetadataJson),
          conflict_of: params.targetItemId,
          conflict_at: now,
        })
      : rawMetadataJson;
  const extractedText =
    input.extracted_text !== undefined ? input.extracted_text : (existing?.extracted_text ?? null);
  const rawEncryptionMetaJson =
    input.encryption_meta !== undefined
      ? input.encryption_meta === null
        ? null
        : JSON.stringify(input.encryption_meta)
      : (existing?.encryption_meta_json ?? null);
  let encryptionMetaJson = rawEncryptionMetaJson;
  if (encryptionMode === "e2ee_v1" && rawEncryptionMetaJson !== null) {
    const parsedEncryptionMeta = parseNullableJsonObject(rawEncryptionMetaJson);
    if (parsedEncryptionMeta !== null) {
      const existingSourceItemId =
        typeof parsedEncryptionMeta.source_item_id === "string" &&
        parsedEncryptionMeta.source_item_id.trim().length > 0
          ? parsedEncryptionMeta.source_item_id
          : undefined;
      encryptionMetaJson = JSON.stringify({
        ...parsedEncryptionMeta,
        source_item_id: existingSourceItemId ?? params.targetItemId,
      });
    }
  }
  const aiIndexStatus =
    encryptionMode === "e2ee_v1"
      ? "disabled"
      : (input.ai_index_status ?? existing?.ai_index_status ?? "pending");
  const pinnedInt =
    input.pinned !== undefined
      ? input.pinned === true || input.pinned === 1
        ? 1
        : 0
      : (existing?.pinned ?? 0);

  let resolvedTags: TagSummary[] = [];
  let tagCreateStatements: D1PreparedStatement[] = [];
  let mutatedTagIds: string[] = [];

  if (input.tags !== undefined || input.tag_ids !== undefined) {
    const resolved = await resolveTagAssignments(env.DB, input.tags, input.tag_ids, now);
    if (!resolved.ok) {
      throw new PushHttpError(resolved.status, { error: resolved.error });
    }
    resolvedTags = resolved.tags;
    tagCreateStatements = resolved.createStatements;
    mutatedTagIds = resolved.mutatedTagIds;
  } else if (existing) {
    resolvedTags = await fetchItemTags(env.DB, existing.id);
  }

  const tagIds = resolvedTags.map((t) => t.id);
  const tagNames = resolvedTags.map((t) => t.name);
  const conflictItemId = ulid();

  const linkStatements = await buildItemLinkStatements(env.DB, conflictItemId, encryptionMode, contentInline);
  const ftsStatements = await buildFtsSyncStatements(
    env.DB,
    {
      id: conflictItemId,
      title: conflictTitle,
      content_inline: contentInline,
      extracted_text: extractedText,
      encryption_mode: encryptionMode,
      deleted_at: null,
    },
    tagNames,
  );

  const conflictRow: ItemRow = {
    id: conflictItemId,
    folder_id: folderId,
    kind,
    mime_type: mimeType,
    title: conflictTitle,
    content_inline: contentInline,
    blob_sha256: blobSha256,
    byte_size: byteSize,
    metadata_json: metadataJson,
    extracted_text: extractedText,
    encryption_mode: encryptionMode,
    encryption_meta_json: encryptionMetaJson,
    ai_index_status: aiIndexStatus,
    revision: 1,
    pinned: pinnedInt,
    created_at: now,
    updated_at: now,
    deleted_at: null,
  };

  const currentTags = existing ? await fetchItemTags(env.DB, existing.id) : [];
  const conflictItemPayload = { ...serializeItemBase(conflictRow), tags: resolvedTags };
  const currentItemPayload = existing ? { ...serializeItemBase(existing), tags: currentTags } : null;
  const currentRevision = existing?.revision ?? 0;

  const conflictResult = await runWithSyncSeqs(env, 1 + mutatedTagIds.length, async (seqs) => {
    const tagSyncEntries = buildTagSyncEntries(mutatedTagIds, seqs, now);
    const conflictSeq = seqs[seqs.length - 1];
    const conflictSyncEntry: SyncLogEntryInput = {
      seq: conflictSeq,
      entityType: "item",
      entityId: conflictItemId,
      op: "upsert",
      payload: { folder_id: folderId, revision: 1, conflict_of: params.targetItemId },
      createdAt: now,
      folderId,
    };

    const result: Record<string, unknown> = {
      client_mutation_id: params.clientMutationId,
      status: "conflict",
      replayed: false,
      entity_type: "item",
      entity_id: params.targetItemId,
      op: "upsert",
      seq: conflictSeq,
      base_revision: params.baseRevision,
      current_revision: currentRevision,
      conflict_item_id: conflictItemId,
      conflict_item: conflictItemPayload,
      current_item: currentItemPayload,
      conflict: {
        reason: "revision_mismatch",
        base_revision: params.baseRevision,
        current_revision: currentRevision,
        conflict_item_id: conflictItemId,
        conflict_item: conflictItemPayload,
        current_item: currentItemPayload,
      },
    };

    await env.DB.batch([
      buildItemInsertStatement(env.DB, conflictRow),
      buildItemRevisionStatement(env.DB, {
        itemId: conflictItemId,
        revision: 1,
        kind,
        mimeType,
        title: conflictTitle,
        contentInline,
        blobSha256,
        metadataJson,
        encryptionMode,
        encryptionMetaJson,
        actor: "conflict_backup",
        createdAt: now,
      }),
      ...tagCreateStatements,
      ...tagIds.map((tagId) =>
        env.DB.prepare("INSERT OR IGNORE INTO item_tags (item_id, tag_id) VALUES (?, ?)").bind(
          conflictItemId,
          tagId,
        ),
      ),
      ...linkStatements,
      ...ftsStatements,
      ...tagSyncEntries.map((entry) => buildSyncLogStatement(env.DB, entry)),
      buildSyncLogStatement(env.DB, conflictSyncEntry),
      buildMutationRecordStatement(env.DB, {
        clientMutationId: params.clientMutationId,
        entityType: "item",
        entityId: params.targetItemId,
        op: "upsert",
        seq: conflictSeq,
        status: "conflict",
        folderId,
        result,
        createdAt: now,
      }),
    ]);

    return { value: result, broadcasts: [...tagSyncEntries, conflictSyncEntry] };
  });
  await enqueueAiReindex(env, conflictRow, "sync_push");
  return conflictResult;
}

async function recordItemDeleteConflict(
  env: Cloudflare.Env,
  mutation: PushMutationInput,
  itemId: string,
  baseRevision: number,
  fallbackFolderId: string | null,
  now: number,
  preloaded?: ItemRow,
): Promise<Record<string, unknown>> {
  const current = preloaded ?? (await fetchItemRow(env.DB, itemId));
  const currentTags = current ? await fetchItemTags(env.DB, current.id) : [];
  const currentItem = current ? { ...serializeItemBase(current), tags: currentTags } : null;
  const currentRevision = current?.revision ?? 0;
  const folderId = current ? current.folder_id : fallbackFolderId;

  const result: Record<string, unknown> = {
    client_mutation_id: mutation.client_mutation_id,
    status: "conflict",
    replayed: false,
    entity_type: "item",
    entity_id: itemId,
    op: "delete",
    seq: null,
    base_revision: baseRevision,
    current_revision: currentRevision,
    current_item: currentItem,
    conflict: {
      reason: "revision_mismatch",
      base_revision: baseRevision,
      current_revision: currentRevision,
      current_item: currentItem,
    },
  };
  await env.DB.batch([
    buildMutationRecordStatement(env.DB, {
      clientMutationId: mutation.client_mutation_id,
      entityType: "item",
      entityId: itemId,
      op: "delete",
      seq: null,
      status: "conflict",
      folderId,
      result,
      createdAt: now,
    }),
  ]);
  return result;
}

async function deleteItemMutation(
  env: Cloudflare.Env,
  auth: AuthContext,
  mutation: PushMutationInput,
  data: Record<string, unknown>,
  baseRevision: number | null | undefined,
  now: number,
): Promise<Record<string, unknown>> {
  const itemId = resolveEntityId(mutation, data);
  if (!itemId) {
    throw new PushHttpError(400, { error: "entity_id is required for item delete" });
  }
  const existing = await fetchItemRow(env.DB, itemId);
  if (!existing) {
    throw new PushHttpError(404, { error: "Item not found" });
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
  }

  if (baseRevision !== undefined && baseRevision !== null && existing.revision !== baseRevision) {
    return recordItemDeleteConflict(
      env,
      mutation,
      itemId,
      baseRevision,
      existing.folder_id,
      now,
      existing,
    );
  }

  const expectedRevision = baseRevision ?? existing.revision;
  const permanent = resolvePermanent(mutation, data);
  const nextRevision = permanent
    ? undefined
    : existing.deleted_at === null
      ? existing.revision + 1
      : existing.revision;
  const deletedAt = permanent ? now : (existing.deleted_at ?? now);
  const guardSql = permanent
    ? "id = ? AND revision = ?"
    : existing.deleted_at === null
      ? "id = ? AND revision = ? AND deleted_at IS NULL"
      : "id = ? AND revision = ? AND deleted_at IS NOT NULL";
  const mutateStmt = permanent
    ? env.DB.prepare("DELETE FROM items WHERE id = ? AND revision = ?").bind(
        itemId,
        expectedRevision,
      )
    : env.DB.prepare(
        `UPDATE items SET deleted_at = ?, revision = ?, updated_at = ? WHERE ${guardSql}`,
      ).bind(deletedAt, nextRevision!, now, itemId, expectedRevision);

  const applied = await runWithSyncSeq(env, async (seq) => {
    const syncEntry: SyncLogEntryInput = {
      seq,
      entityType: "item",
      entityId: itemId,
      op: "delete",
      payload: {
        folder_id: existing.folder_id,
        permanent,
        ...(nextRevision !== undefined ? { revision: nextRevision } : {}),
      },
      createdAt: now,
      folderId: existing.folder_id,
    };
    const result: Record<string, unknown> = {
      client_mutation_id: mutation.client_mutation_id,
      status: "applied",
      replayed: false,
      entity_type: "item",
      entity_id: itemId,
      op: "delete",
      seq,
      ...(nextRevision !== undefined ? { revision: nextRevision } : {}),
      permanent,
      deleted_at: deletedAt,
    };
    const syncLogGuard = {
      sql: "EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
      bindings: [seq],
    };
    const batchResults = await env.DB.batch([
      buildConditionalSyncLogStatement(
        env.DB,
        syncEntry,
        `EXISTS (SELECT 1 FROM items WHERE ${guardSql})`,
        [itemId, expectedRevision],
      ),
      env.DB.prepare(
        "DELETE FROM items_fts WHERE item_id = ? AND EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
      ).bind(itemId, seq),
      buildMutationRecordStatement(
        env.DB,
        {
          clientMutationId: mutation.client_mutation_id,
          entityType: "item",
          entityId: itemId,
          op: "delete",
          seq,
          status: "applied",
          folderId: existing.folder_id,
          result,
          createdAt: now,
        },
        syncLogGuard,
      ),
      mutateStmt,
    ]);
    if (batchResults[3].meta.changes !== 1) {
      return { value: null, broadcasts: [] };
    }
    return { value: result, broadcasts: [syncEntry] };
  });
  if (!applied) {
    return recordItemDeleteConflict(
      env,
      mutation,
      itemId,
      expectedRevision,
      existing.folder_id,
      now,
    );
  }
  return applied;
}

async function createItemMutation(
  env: Cloudflare.Env,
  auth: AuthContext,
  mutation: PushMutationInput,
  itemId: string,
  input: z.infer<typeof pushItemUpsertSchema>,
  now: number,
): Promise<Record<string, unknown>> {
  if (!input.kind) {
    throw new PushHttpError(400, { error: "kind is required when creating an item" });
  }
  const folderId = input.folder_id ?? null;
  if (!isFolderAllowed(auth, folderId)) {
    throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
  }
  await verifyTargetFolderExists(env.DB, folderId);

  const contentInline = input.content_inline ?? null;
  const blobSha256 = input.blob_sha256 ?? null;
  const blobSize = await resolveBlobSizeForPush(env.DB, auth, blobSha256, blobSha256 !== null);
  const byteSize = contentInline !== null ? utf8ByteLength(contentInline) : blobSize;

  const tagResolution = await resolveTagAssignments(env.DB, input.tags, input.tag_ids, now);
  if (!tagResolution.ok) {
    throw new PushHttpError(tagResolution.status, { error: tagResolution.error });
  }

  const mimeType = input.mime_type ?? DEFAULT_MIME_BY_KIND[input.kind];
  const title = input.title ?? "";
  const metadataJson = JSON.stringify(input.metadata ?? {});
  const encryptionMode = input.encryption_mode ?? "none";
  const encryptionMetaJson =
    input.encryption_meta !== undefined && input.encryption_meta !== null
      ? JSON.stringify(input.encryption_meta)
      : null;
  const aiIndexStatus =
    encryptionMode === "e2ee_v1" ? "disabled" : (input.ai_index_status ?? "pending");
  const pinnedInt = input.pinned === true || input.pinned === 1 ? 1 : 0;

  const linkStatements = await buildItemLinkStatements(env.DB, itemId, encryptionMode, contentInline);
  const ftsStatements = await buildFtsSyncStatements(
    env.DB,
    {
      id: itemId,
      title,
      content_inline: contentInline,
      extracted_text: input.extracted_text ?? null,
      encryption_mode: encryptionMode,
      deleted_at: null,
    },
    tagResolution.tagNames,
  );

  const createdRow: ItemRow = {
    id: itemId,
    folder_id: folderId,
    kind: input.kind,
    mime_type: mimeType,
    title,
    content_inline: contentInline,
    blob_sha256: blobSha256,
    byte_size: byteSize,
    metadata_json: metadataJson,
    extracted_text: input.extracted_text ?? null,
    encryption_mode: encryptionMode,
    encryption_meta_json: encryptionMetaJson,
    ai_index_status: aiIndexStatus,
    revision: 1,
    pinned: pinnedInt,
    created_at: now,
    updated_at: now,
    deleted_at: null,
  };

  try {
    const createdResult = await runWithSyncSeqs(env, 1 + tagResolution.mutatedTagIds.length, async (seqs) => {
      const tagSyncEntries = buildTagSyncEntries(tagResolution.mutatedTagIds, seqs, now);
      const itemSeq = seqs[seqs.length - 1];
      const itemSyncEntry: SyncLogEntryInput = {
        seq: itemSeq,
        entityType: "item",
        entityId: itemId,
        op: "upsert",
        payload: { folder_id: folderId, revision: 1 },
        createdAt: now,
        folderId,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "item",
        entity_id: itemId,
        op: "upsert",
        seq: itemSeq,
        revision: 1,
        item: { ...serializeItemBase(createdRow), tags: tagResolution.tags },
      };

      await env.DB.batch([
        buildItemInsertStatement(env.DB, createdRow),
        buildItemRevisionStatement(env.DB, {
          itemId,
          revision: 1,
          kind: input.kind!,
          mimeType,
          title,
          contentInline,
          blobSha256,
          metadataJson,
          encryptionMode,
          encryptionMetaJson,
          actor: auth.actor,
          createdAt: now,
        }),
        ...tagResolution.createStatements,
        ...tagResolution.tagIds.map((tagId) =>
          env.DB.prepare("INSERT OR IGNORE INTO item_tags (item_id, tag_id) VALUES (?, ?)").bind(
            itemId,
            tagId,
          ),
        ),
        ...linkStatements,
        ...ftsStatements,
        ...tagSyncEntries.map((entry) => buildSyncLogStatement(env.DB, entry)),
        buildSyncLogStatement(env.DB, itemSyncEntry),
        buildMutationRecordStatement(env.DB, {
          clientMutationId: mutation.client_mutation_id,
          entityType: "item",
          entityId: itemId,
          op: "upsert",
          seq: itemSeq,
          status: "applied",
          folderId,
          result,
          createdAt: now,
        }),
      ]);
      return { value: result, broadcasts: [...tagSyncEntries, itemSyncEntry] };
    });
    await enqueueAiReindex(env, createdRow, "sync_push");
    return createdResult;
  } catch (error) {
    const replay = await lookupStoredMutation(env.DB, auth, mutation.client_mutation_id);
    if (replay) {
      return replay;
    }
    const existingAfterRace = await fetchItemRow(env.DB, itemId);
    if (existingAfterRace) {
      return createConflictCopyItem(env, auth, {
        clientMutationId: mutation.client_mutation_id,
        targetItemId: itemId,
        baseRevision: 0,
        existing: existingAfterRace,
        input,
        now,
      });
    }
    throw error;
  }
}

async function updateItemMutation(
  env: Cloudflare.Env,
  auth: AuthContext,
  mutation: PushMutationInput,
  existing: ItemRow,
  baseRevision: number,
  input: z.infer<typeof pushItemUpsertSchema>,
  now: number,
): Promise<Record<string, unknown>> {
  const itemId = existing.id;
  const nextFolderId = input.folder_id !== undefined ? input.folder_id : existing.folder_id;
  if (input.folder_id !== undefined && input.folder_id !== null) {
    await verifyTargetFolderExists(env.DB, input.folder_id);
  }

  const nextKind = input.kind ?? existing.kind;
  const nextMimeType = input.mime_type ?? existing.mime_type;
  const nextTitle = input.title ?? existing.title;
  const nextContentInline =
    input.content_inline !== undefined ? input.content_inline : existing.content_inline;
  const nextBlobSha = input.blob_sha256 !== undefined ? input.blob_sha256 : existing.blob_sha256;
  const nextBlobSize = await resolveBlobSizeForPush(
    env.DB,
    auth,
    nextBlobSha,
    input.blob_sha256 !== undefined && input.blob_sha256 !== null,
  );
  const nextByteSize = nextContentInline !== null ? utf8ByteLength(nextContentInline) : nextBlobSize;
  const nextMetadataJson =
    input.metadata !== undefined ? JSON.stringify(input.metadata) : existing.metadata_json;
  const nextEncryptionMode = input.encryption_mode ?? existing.encryption_mode;
  const transitionsToE2ee = existing.encryption_mode === "none" && nextEncryptionMode === "e2ee_v1";
  const nextExtractedText =
    nextEncryptionMode === "e2ee_v1"
      ? null
      : input.extracted_text !== undefined
        ? input.extracted_text
        : existing.extracted_text;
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
  const nextDeletedAt = input.deleted_at === null ? null : existing.deleted_at;
  const nextRevision = existing.revision + 1;

  let resolvedTags: TagSummary[];
  let tagAssignment: { tagIds: string[]; tagCreates: TagCreateOp[] } | null = null;
  let mutatedTagIds: string[] = [];
  let tagNames: string[] | undefined;

  if (input.tags !== undefined || input.tag_ids !== undefined) {
    const resolved = await resolveTagAssignments(env.DB, input.tags, input.tag_ids, now);
    if (!resolved.ok) {
      throw new PushHttpError(resolved.status, { error: resolved.error });
    }
    resolvedTags = resolved.tags;
    tagNames = resolved.tagNames;
    mutatedTagIds = resolved.mutatedTagIds;
    tagAssignment = {
      tagIds: resolved.tagIds,
      tagCreates: resolved.tagCreates,
    };
  } else {
    resolvedTags = await fetchItemTags(env.DB, itemId);
  }

  const prevFolderId = existing.folder_id !== nextFolderId ? existing.folder_id : undefined;

  const linkPlan = await prepareItemLinkPlan(
    env.DB,
    itemId,
    nextEncryptionMode,
    nextContentInline,
  );
  const ftsPlan = await prepareFtsSyncPlan(
    env.DB,
    {
      id: itemId,
      title: nextTitle,
      content_inline: nextContentInline,
      extracted_text: nextExtractedText,
      encryption_mode: nextEncryptionMode,
      deleted_at: nextDeletedAt,
    },
    tagNames,
  );

  const updatedRow: ItemRow = {
    id: itemId,
    folder_id: nextFolderId,
    kind: nextKind,
    mime_type: nextMimeType,
    title: nextTitle,
    content_inline: nextContentInline,
    blob_sha256: nextBlobSha,
    byte_size: nextByteSize,
    metadata_json: nextMetadataJson,
    extracted_text: nextExtractedText,
    encryption_mode: nextEncryptionMode,
    encryption_meta_json: nextEncryptionMetaJson,
    ai_index_status: nextAiIndexStatus,
    revision: nextRevision,
    pinned: nextPinned,
    created_at: existing.created_at,
    updated_at: now,
    deleted_at: nextDeletedAt,
  };

  try {
    const applied = await runWithSyncSeqs(env, 1 + mutatedTagIds.length, async (seqs) => {
      const tagSyncEntries = buildTagSyncEntries(mutatedTagIds, seqs, now);
      const itemSeq = seqs[seqs.length - 1];
      const itemSyncEntry: SyncLogEntryInput = {
        seq: itemSeq,
        entityType: "item",
        entityId: itemId,
        op: "upsert",
        payload: {
          folder_id: nextFolderId,
          ...(prevFolderId !== undefined ? { prev_folder_id: prevFolderId } : {}),
          revision: nextRevision,
        },
        createdAt: now,
        folderId: nextFolderId,
        prevFolderId,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "item",
        entity_id: itemId,
        op: "upsert",
        seq: itemSeq,
        revision: nextRevision,
        item: { ...serializeItemBase(updatedRow), tags: resolvedTags },
      };
      const syncLogGuard = {
        sql: "EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
        bindings: [itemSeq],
      };
      const tagStatements: D1PreparedStatement[] = tagAssignment
        ? [
            env.DB.prepare(
              `DELETE FROM item_tags WHERE item_id = ? AND ${syncLogGuard.sql}`,
            ).bind(itemId, ...syncLogGuard.bindings),
            ...buildTagCreateStatements(env.DB, tagAssignment.tagCreates, now, syncLogGuard),
            ...tagAssignment.tagIds.map((tagId) =>
              env.DB.prepare(
                `INSERT OR IGNORE INTO item_tags (item_id, tag_id) SELECT ?, ? WHERE ${syncLogGuard.sql}`,
              ).bind(itemId, tagId, ...syncLogGuard.bindings),
            ),
          ]
        : [];
      const linkStatements = buildItemLinkStatementsFromPlan(env.DB, linkPlan, syncLogGuard);
      const ftsStatements = buildFtsSyncStatementsFromPlan(env.DB, ftsPlan, syncLogGuard);
      const vaultScrubStatements: D1PreparedStatement[] = transitionsToE2ee
        ? buildVaultScrubStatements(
            env.DB,
            { itemId, folderId: nextFolderId },
            syncLogGuard,
          )
        : [];

      const batchResults = await env.DB.batch([
        buildConditionalSyncLogStatement(
          env.DB,
          itemSyncEntry,
          "EXISTS (SELECT 1 FROM items WHERE id = ? AND revision = ? AND deleted_at IS ?)",
          [itemId, baseRevision, existing.deleted_at],
        ),
        env.DB.prepare(
          "UPDATE items SET folder_id = ?, kind = ?, mime_type = ?, title = ?, content_inline = ?, blob_sha256 = ?, byte_size = ?, metadata_json = ?, extracted_text = ?, encryption_mode = ?, encryption_meta_json = ?, ai_index_status = ?, revision = ?, pinned = ?, updated_at = ?, deleted_at = ? WHERE id = ? AND revision = ? AND deleted_at IS ? AND EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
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
          nextDeletedAt,
          itemId,
          baseRevision,
          existing.deleted_at,
          itemSeq,
        ),
        buildItemRevisionStatement(
          env.DB,
          {
            itemId,
            revision: nextRevision,
            kind: nextKind,
            mimeType: nextMimeType,
            title: nextTitle,
            contentInline: nextContentInline,
            blobSha256: nextBlobSha,
            metadataJson: nextMetadataJson,
            encryptionMode: nextEncryptionMode,
            encryptionMetaJson: nextEncryptionMetaJson,
            actor: auth.actor,
            createdAt: now,
          },
          syncLogGuard,
        ),
        ...vaultScrubStatements,
        ...tagStatements,
        ...linkStatements,
        ...ftsStatements,
        ...tagSyncEntries.map((entry) =>
          buildConditionalSyncLogStatement(
            env.DB,
            entry,
            syncLogGuard.sql,
            syncLogGuard.bindings,
          ),
        ),
        buildMutationRecordStatement(
          env.DB,
          {
            clientMutationId: mutation.client_mutation_id,
            entityType: "item",
            entityId: itemId,
            op: "upsert",
            seq: itemSeq,
            status: "applied",
            folderId: nextFolderId,
            result,
            createdAt: now,
          },
          syncLogGuard,
        ),
      ]);

      if (batchResults[0].meta.changes !== 1) {
        return { value: null, broadcasts: [] };
      }
      return { value: result, broadcasts: [...tagSyncEntries, itemSyncEntry] };
    });

    if (!applied) {
      const reloaded = await fetchItemRow(env.DB, itemId);
      return createConflictCopyItem(env, auth, {
        clientMutationId: mutation.client_mutation_id,
        targetItemId: itemId,
        baseRevision,
        existing: reloaded,
        input,
        now,
      });
    }
    await enqueueAiReindex(env, updatedRow, "sync_push");
    return applied;
  } catch (error) {
    const replay = await lookupStoredMutation(env.DB, auth, mutation.client_mutation_id);
    if (replay) {
      return replay;
    }
    const reloaded = await fetchItemRow(env.DB, itemId);
    if (!reloaded || reloaded.revision !== baseRevision) {
      return createConflictCopyItem(env, auth, {
        clientMutationId: mutation.client_mutation_id,
        targetItemId: itemId,
        baseRevision,
        existing: reloaded,
        input,
        now,
      });
    }
    throw error;
  }
}

async function applyItemMutation(
  env: Cloudflare.Env,
  auth: AuthContext,
  mutation: PushMutationInput,
): Promise<Record<string, unknown>> {
  const data = getMutationData(mutation);
  const now = Date.now();
  const baseRevision = resolveBaseRevision(mutation, data);

  if (mutation.op === "delete") {
    return deleteItemMutation(env, auth, mutation, data, baseRevision, now);
  }

  const parsed = pushItemUpsertSchema.safeParse(data);
  if (!parsed.success) {
    throw new PushHttpError(400, {
      error: "Validation failed",
      issues: parsed.error.issues.map((i) => ({ path: i.path.join("."), message: i.message })),
    });
  }
  const input = parsed.data;

  if (input.content_inline !== undefined && input.content_inline !== null) {
    const bytes = utf8ByteLength(input.content_inline);
    if (bytes > MAX_INLINE_CONTENT_BYTES) {
      throw new PushHttpError(413, {
        error: "Inline content exceeds 256 KB limit",
        max_bytes: MAX_INLINE_CONTENT_BYTES,
        actual_bytes: bytes,
      });
    }
  }

  const itemId = resolveEntityId(mutation, data) ?? ulid();
  const existing = await fetchItemRow(env.DB, itemId);

  if (!existing) {
    if (baseRevision !== undefined && baseRevision !== null && baseRevision >= 1) {
      return createConflictCopyItem(env, auth, {
        clientMutationId: mutation.client_mutation_id,
        targetItemId: itemId,
        baseRevision,
        existing: null,
        input,
        now,
      });
    }
    return createItemMutation(env, auth, mutation, itemId, input, now);
  }

  if (!isFolderAllowed(auth, existing.folder_id)) {
    throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
  }
  if (input.folder_id !== undefined && !isFolderAllowed(auth, input.folder_id)) {
    throw new PushHttpError(403, { error: "Forbidden", message: "Target folder access denied" });
  }

  const isRevisionConflict =
    baseRevision === undefined ||
    baseRevision === null ||
    baseRevision !== existing.revision ||
    (existing.deleted_at !== null && input.deleted_at !== null);

  if (isRevisionConflict) {
    return createConflictCopyItem(env, auth, {
      clientMutationId: mutation.client_mutation_id,
      targetItemId: itemId,
      baseRevision: baseRevision ?? 0,
      existing,
      input,
      now,
    });
  }

  return updateItemMutation(env, auth, mutation, existing, baseRevision, input, now);
}

async function applyFolderMutation(
  env: Cloudflare.Env,
  auth: AuthContext,
  mutation: PushMutationInput,
): Promise<Record<string, unknown>> {
  const data = getMutationData(mutation);
  const now = Date.now();

  if (mutation.op === "delete") {
    const folderId = resolveEntityId(mutation, data);
    if (!folderId) {
      throw new PushHttpError(400, { error: "entity_id is required for folder delete" });
    }
    if (!isFolderAllowed(auth, folderId)) {
      throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
    }
    const existing = await env.DB.prepare("SELECT id, deleted_at FROM folders WHERE id = ?")
      .bind(folderId)
      .first<{ id: string; deleted_at: number | null }>();
    if (!existing) {
      throw new PushHttpError(404, { error: "Folder not found" });
    }
    const permanent = resolvePermanent(mutation, data);
    const deletedAt = permanent ? now : (existing.deleted_at ?? now);
    const mutateStmt = permanent
      ? env.DB.prepare("DELETE FROM folders WHERE id = ?").bind(folderId)
      : env.DB.prepare("UPDATE folders SET deleted_at = ?, updated_at = ? WHERE id = ?").bind(
          deletedAt,
          now,
          folderId,
        );
    return runWithSyncSeq(env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "folder",
        entityId: folderId,
        op: "delete",
        payload: { permanent },
        createdAt: now,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "folder",
        entity_id: folderId,
        op: "delete",
        seq,
        permanent,
        deleted_at: deletedAt,
      };
      await env.DB.batch([
        mutateStmt,
        buildSyncLogStatement(env.DB, syncEntry),
        buildMutationRecordStatement(env.DB, {
          clientMutationId: mutation.client_mutation_id,
          entityType: "folder",
          entityId: folderId,
          op: "delete",
          seq,
          status: "applied",
          folderId,
          result,
          createdAt: now,
        }),
      ]);
      return { value: result, broadcasts: [syncEntry] };
    });
  }

  const parsed = pushFolderUpsertSchema.safeParse(data);
  if (!parsed.success) {
    throw new PushHttpError(400, {
      error: "Validation failed",
      issues: parsed.error.issues.map((i) => ({ path: i.path.join("."), message: i.message })),
    });
  }
  const input = parsed.data;
  const folderId = resolveEntityId(mutation, data) ?? ulid();

  if (auth.folderScope !== null && !isFolderAllowed(auth, folderId)) {
    throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
  }

  const existing = await env.DB.prepare(
    "SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at FROM folders WHERE id = ?",
  )
    .bind(folderId)
    .first<FolderRow>();

  if (!existing) {
    if (!input.name) {
      throw new PushHttpError(400, { error: "name is required when creating a folder" });
    }
    const parentId = input.parent_id ?? null;
    if (parentId === folderId) {
      throw new PushHttpError(400, { error: "Folder cannot be its own parent" });
    }
    if (auth.folderScope !== null && !isFolderAllowed(auth, parentId)) {
      throw new PushHttpError(403, { error: "Forbidden", message: "Folder access denied" });
    }
    if (parentId !== null) {
      const parent = await env.DB.prepare("SELECT id, deleted_at FROM folders WHERE id = ?")
        .bind(parentId)
        .first<{ id: string; deleted_at: number | null }>();
      if (!parent || parent.deleted_at !== null) {
        throw new PushHttpError(404, { error: "Parent folder not found" });
      }
    }
    const row: FolderRow = {
      id: folderId,
      parent_id: parentId,
      name: input.name,
      icon: input.icon ?? null,
      sort_order: input.sort_order ?? 0,
      is_vault: input.is_vault === true || input.is_vault === 1 ? 1 : 0,
      ai_index_policy: input.ai_index_policy ?? "inherit",
      created_at: now,
      updated_at: now,
      deleted_at: null,
    };
    return runWithSyncSeq(env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "folder",
        entityId: folderId,
        op: "upsert",
        createdAt: now,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "folder",
        entity_id: folderId,
        op: "upsert",
        seq,
        folder: serializeFolder(row),
      };
      await env.DB.batch([
        env.DB.prepare(
          "INSERT INTO folders (id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        ).bind(
          row.id,
          row.parent_id,
          row.name,
          row.icon,
          row.sort_order,
          row.is_vault,
          row.ai_index_policy,
          now,
          now,
        ),
        buildSyncLogStatement(env.DB, syncEntry),
        buildMutationRecordStatement(env.DB, {
          clientMutationId: mutation.client_mutation_id,
          entityType: "folder",
          entityId: folderId,
          op: "upsert",
          seq,
          status: "applied",
          folderId,
          result,
          createdAt: now,
        }),
      ]);
      return { value: result, broadcasts: [syncEntry] };
    });
  }

  const nextParentId = input.parent_id !== undefined ? input.parent_id : existing.parent_id;
  if (input.parent_id !== undefined && input.parent_id !== null) {
    if (auth.folderScope !== null && !isFolderAllowed(auth, input.parent_id)) {
      throw new PushHttpError(403, { error: "Forbidden", message: "Target parent folder denied" });
    }
    const parent = await env.DB.prepare("SELECT id, deleted_at FROM folders WHERE id = ?")
      .bind(input.parent_id)
      .first<{ id: string; deleted_at: number | null }>();
    if (!parent || parent.deleted_at !== null) {
      throw new PushHttpError(404, { error: "Parent folder not found" });
    }
    if (await wouldCreateCycle(env.DB, folderId, input.parent_id)) {
      throw new PushHttpError(400, { error: "Circular folder hierarchy is not allowed" });
    }
  }

  const updatedRow: FolderRow = {
    id: folderId,
    parent_id: nextParentId,
    name: input.name ?? existing.name,
    icon: input.icon !== undefined ? input.icon : existing.icon,
    sort_order: input.sort_order ?? existing.sort_order,
    is_vault:
      input.is_vault !== undefined ? (input.is_vault === true || input.is_vault === 1 ? 1 : 0) : existing.is_vault,
    ai_index_policy: input.ai_index_policy ?? existing.ai_index_policy,
    created_at: existing.created_at,
    updated_at: now,
    deleted_at: existing.deleted_at,
  };
  return runWithSyncSeq(env, async (seq) => {
    const syncEntry: SyncLogEntryInput = {
      seq,
      entityType: "folder",
      entityId: folderId,
      op: "upsert",
      createdAt: now,
    };
    const result: Record<string, unknown> = {
      client_mutation_id: mutation.client_mutation_id,
      status: "applied",
      replayed: false,
      entity_type: "folder",
      entity_id: folderId,
      op: "upsert",
      seq,
      folder: serializeFolder(updatedRow),
    };
    await env.DB.batch([
      env.DB.prepare(
        "UPDATE folders SET parent_id = ?, name = ?, icon = ?, sort_order = ?, is_vault = ?, ai_index_policy = ?, updated_at = ? WHERE id = ?",
      ).bind(
        updatedRow.parent_id,
        updatedRow.name,
        updatedRow.icon,
        updatedRow.sort_order,
        updatedRow.is_vault,
        updatedRow.ai_index_policy,
        now,
        folderId,
      ),
      buildSyncLogStatement(env.DB, syncEntry),
      buildMutationRecordStatement(env.DB, {
        clientMutationId: mutation.client_mutation_id,
        entityType: "folder",
        entityId: folderId,
        op: "upsert",
        seq,
        status: "applied",
        folderId,
        result,
        createdAt: now,
      }),
    ]);
    return { value: result, broadcasts: [syncEntry] };
  });
}

async function applyTagMutation(
  env: Cloudflare.Env,
  mutation: PushMutationInput,
): Promise<Record<string, unknown>> {
  const data = getMutationData(mutation);
  const now = Date.now();

  if (mutation.op === "delete") {
    const tagId = resolveEntityId(mutation, data);
    if (!tagId) {
      throw new PushHttpError(400, { error: "entity_id is required for tag delete" });
    }
    const existing = await env.DB.prepare("SELECT id, deleted_at FROM tags WHERE id = ?")
      .bind(tagId)
      .first<{ id: string; deleted_at: number | null }>();
    if (!existing) {
      throw new PushHttpError(404, { error: "Tag not found" });
    }
    const permanent = resolvePermanent(mutation, data);
    const ftsStatements = await collectTagFtsStatements(env.DB, tagId, "exclude");
    const deletedAt = permanent ? now : (existing.deleted_at ?? now);
    const mutateStmt = permanent
      ? env.DB.prepare("DELETE FROM tags WHERE id = ?").bind(tagId)
      : env.DB.prepare("UPDATE tags SET deleted_at = ? WHERE id = ?").bind(deletedAt, tagId);
    return runWithSyncSeq(env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "tag",
        entityId: tagId,
        op: "delete",
        payload: { permanent },
        createdAt: now,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "tag",
        entity_id: tagId,
        op: "delete",
        seq,
        permanent,
        deleted_at: deletedAt,
      };
      await env.DB.batch([
        mutateStmt,
        ...ftsStatements,
        buildSyncLogStatement(env.DB, syncEntry),
        buildMutationRecordStatement(env.DB, {
          clientMutationId: mutation.client_mutation_id,
          entityType: "tag",
          entityId: tagId,
          op: "delete",
          seq,
          status: "applied",
          folderId: null,
          result,
          createdAt: now,
        }),
      ]);
      return { value: result, broadcasts: [syncEntry] };
    });
  }

  const parsed = pushTagUpsertSchema.safeParse(data);
  if (!parsed.success) {
    throw new PushHttpError(400, {
      error: "Validation failed",
      issues: parsed.error.issues.map((i) => ({ path: i.path.join("."), message: i.message })),
    });
  }
  const input = parsed.data;
  const tagId = resolveEntityId(mutation, data) ?? ulid();

  const existingById = await env.DB.prepare(
    "SELECT id, name, color, created_at, deleted_at FROM tags WHERE id = ?",
  )
    .bind(tagId)
    .first<TagRow>();

  if (existingById) {
    const nextName = input.name ?? existingById.name;
    const nextColor = input.color !== undefined ? input.color : existingById.color;
    const ftsStatements = await collectTagFtsStatements(env.DB, tagId, "include", nextName);
    const row: TagRow = {
      id: tagId,
      name: nextName,
      color: nextColor,
      created_at: existingById.created_at,
      deleted_at: null,
    };
    return runWithSyncSeq(env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "tag",
        entityId: tagId,
        op: "upsert",
        createdAt: now,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "tag",
        entity_id: tagId,
        op: "upsert",
        seq,
        tag: row,
      };
      await env.DB.batch([
        env.DB.prepare("UPDATE tags SET name = ?, color = ?, deleted_at = NULL WHERE id = ?").bind(
          nextName,
          nextColor,
          tagId,
        ),
        ...ftsStatements,
        buildSyncLogStatement(env.DB, syncEntry),
        buildMutationRecordStatement(env.DB, {
          clientMutationId: mutation.client_mutation_id,
          entityType: "tag",
          entityId: tagId,
          op: "upsert",
          seq,
          status: "applied",
          folderId: null,
          result,
          createdAt: now,
        }),
      ]);
      return { value: result, broadcasts: [syncEntry] };
    });
  }

  if (!input.name) {
    throw new PushHttpError(400, { error: "name is required when creating a tag" });
  }
  const existingByName = await env.DB.prepare(
    "SELECT id, name, color, created_at, deleted_at FROM tags WHERE name = ?",
  )
    .bind(input.name)
    .first<TagRow>();

  if (existingByName) {
    if (existingByName.deleted_at === null) {
      throw new PushHttpError(409, { error: "Tag already exists", tag: existingByName });
    }
    const nextColor = input.color !== undefined ? input.color : existingByName.color;
    const ftsStatements = await collectTagFtsStatements(
      env.DB,
      existingByName.id,
      "include",
      existingByName.name,
    );
    const row: TagRow = { ...existingByName, color: nextColor, deleted_at: null };
    return runWithSyncSeq(env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "tag",
        entityId: existingByName.id,
        op: "upsert",
        createdAt: now,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "tag",
        entity_id: existingByName.id,
        op: "upsert",
        seq,
        tag: row,
      };
      await env.DB.batch([
        env.DB.prepare("UPDATE tags SET deleted_at = NULL, color = ? WHERE id = ?").bind(
          nextColor,
          existingByName.id,
        ),
        ...ftsStatements,
        buildSyncLogStatement(env.DB, syncEntry),
        buildMutationRecordStatement(env.DB, {
          clientMutationId: mutation.client_mutation_id,
          entityType: "tag",
          entityId: existingByName.id,
          op: "upsert",
          seq,
          status: "applied",
          folderId: null,
          result,
          createdAt: now,
        }),
      ]);
      return { value: result, broadcasts: [syncEntry] };
    });
  }

  const row: TagRow = {
    id: tagId,
    name: input.name,
    color: input.color ?? null,
    created_at: now,
    deleted_at: null,
  };
  return runWithSyncSeq(env, async (seq) => {
    const syncEntry: SyncLogEntryInput = {
      seq,
      entityType: "tag",
      entityId: tagId,
      op: "upsert",
      createdAt: now,
    };
    const result: Record<string, unknown> = {
      client_mutation_id: mutation.client_mutation_id,
      status: "applied",
      replayed: false,
      entity_type: "tag",
      entity_id: tagId,
      op: "upsert",
      seq,
      tag: row,
    };
    await env.DB.batch([
      env.DB.prepare(
        "INSERT INTO tags (id, name, color, created_at, deleted_at) VALUES (?, ?, ?, ?, NULL)",
      ).bind(tagId, input.name!, input.color ?? null, now),
      buildSyncLogStatement(env.DB, syncEntry),
      buildMutationRecordStatement(env.DB, {
        clientMutationId: mutation.client_mutation_id,
        entityType: "tag",
        entityId: tagId,
        op: "upsert",
        seq,
        status: "applied",
        folderId: null,
        result,
        createdAt: now,
      }),
    ]);
    return { value: result, broadcasts: [syncEntry] };
  });
}

async function applyConfigMutation(
  env: Cloudflare.Env,
  auth: AuthContext,
  mutation: PushMutationInput,
): Promise<Record<string, unknown>> {
  if (auth.folderScope !== null) {
    throw new PushHttpError(403, {
      error: "Forbidden",
      message: "Folder-scoped tokens cannot access global config",
    });
  }
  const data = getMutationData(mutation);
  const key = resolveEntityId(mutation, data);
  if (!key || key.length > 128) {
    throw new PushHttpError(400, { error: "Invalid config key" });
  }
  if (isKeymapConfigKey(key) && !isOwnerSession(auth)) {
    throw new PushHttpError(403, {
      error: "Forbidden",
      message: "Keymap config mutations require an owner session",
    });
  }
  const now = Date.now();
  const baseRevision = resolveBaseRevision(mutation, data);
  const existing = await env.DB.prepare(
    "SELECT key, value_json, revision, updated_at FROM config_entries WHERE key = ?",
  )
    .bind(key)
    .first<ConfigRow>();

  const recordConfigConflict = async (
    op: SyncOp,
    currentRevision: number,
    currentEntry: ReturnType<typeof serializeConfig> | null,
  ): Promise<Record<string, unknown>> => {
    const result: Record<string, unknown> = {
      client_mutation_id: mutation.client_mutation_id,
      status: "conflict",
      replayed: false,
      entity_type: "config",
      entity_id: key,
      op,
      seq: null,
      base_revision: baseRevision ?? 0,
      current_revision: currentRevision,
      current_entry: currentEntry,
      conflict: {
        reason: "revision_mismatch",
        base_revision: baseRevision ?? 0,
        current_revision: currentRevision,
        current_entry: currentEntry,
      },
    };
    await env.DB.batch([
      buildMutationRecordStatement(env.DB, {
        clientMutationId: mutation.client_mutation_id,
        entityType: "config",
        entityId: key,
        op,
        seq: null,
        status: "conflict",
        folderId: null,
        result,
        createdAt: now,
      }),
    ]);
    return result;
  };

  if (mutation.op === "delete") {
    if (!existing) {
      throw new PushHttpError(404, { error: "Config entry not found" });
    }
    if (baseRevision !== undefined && baseRevision !== null && existing.revision !== baseRevision) {
      return recordConfigConflict("delete", existing.revision, serializeConfig(existing));
    }
    const applied = await runWithSyncSeq(env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "config",
        entityId: key,
        op: "delete",
        createdAt: now,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "config",
        entity_id: key,
        op: "delete",
        seq,
        deleted_at: now,
      };
      const syncLogGuard = {
        sql: "EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
        bindings: [seq],
      };
      const batchRes = await env.DB.batch([
        buildConditionalSyncLogStatement(
          env.DB,
          syncEntry,
          "EXISTS (SELECT 1 FROM config_entries WHERE key = ? AND revision = ?)",
          [key, existing.revision],
        ),
        env.DB.prepare(
          "DELETE FROM config_entries WHERE key = ? AND revision = ? AND EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
        ).bind(key, existing.revision, seq),
        buildMutationRecordStatement(
          env.DB,
          {
            clientMutationId: mutation.client_mutation_id,
            entityType: "config",
            entityId: key,
            op: "delete",
            seq,
            status: "applied",
            folderId: null,
            result,
            createdAt: now,
          },
          syncLogGuard,
        ),
      ]);
      if (batchRes[0].meta.changes !== 1) {
        return { value: null, broadcasts: [] };
      }
      return { value: result, broadcasts: [syncEntry] };
    });
    if (!applied) {
      const reloaded = await env.DB.prepare(
        "SELECT key, value_json, revision, updated_at FROM config_entries WHERE key = ?",
      )
        .bind(key)
        .first<ConfigRow>();
      if (!reloaded) {
        return recordConfigConflict("delete", 0, null);
      }
      return recordConfigConflict("delete", reloaded.revision, serializeConfig(reloaded));
    }
    return applied;
  }

  const parsed = pushConfigUpsertSchema.safeParse(data);
  if (!parsed.success || parsed.data.value === undefined) {
    throw new PushHttpError(400, { error: "Config value is required" });
  }
  const valueJson = JSON.stringify(parsed.data.value);

  if (!existing) {
    if (baseRevision !== undefined && baseRevision !== null && baseRevision >= 1) {
      return recordConfigConflict("upsert", 0, null);
    }
    return runWithSyncSeq(env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "config",
        entityId: key,
        op: "upsert",
        payload: { revision: 1 },
        createdAt: now,
      };
      const result: Record<string, unknown> = {
        client_mutation_id: mutation.client_mutation_id,
        status: "applied",
        replayed: false,
        entity_type: "config",
        entity_id: key,
        op: "upsert",
        seq,
        revision: 1,
        entry: { key, value: parsed.data.value, revision: 1, updated_at: now },
      };
      await env.DB.batch([
        env.DB.prepare(
          "INSERT INTO config_entries (key, value_json, revision, updated_at) VALUES (?, ?, 1, ?)",
        ).bind(key, valueJson, now),
        buildSyncLogStatement(env.DB, syncEntry),
        buildMutationRecordStatement(env.DB, {
          clientMutationId: mutation.client_mutation_id,
          entityType: "config",
          entityId: key,
          op: "upsert",
          seq,
          status: "applied",
          folderId: null,
          result,
          createdAt: now,
        }),
      ]);
      return { value: result, broadcasts: [syncEntry] };
    });
  }

  if (baseRevision === undefined || baseRevision === null || existing.revision !== baseRevision) {
    return recordConfigConflict("upsert", existing.revision, serializeConfig(existing));
  }

  const nextRevision = existing.revision + 1;
  const applied = await runWithSyncSeq(env, async (seq) => {
    const syncEntry: SyncLogEntryInput = {
      seq,
      entityType: "config",
      entityId: key,
      op: "upsert",
      payload: { revision: nextRevision },
      createdAt: now,
    };
    const result: Record<string, unknown> = {
      client_mutation_id: mutation.client_mutation_id,
      status: "applied",
      replayed: false,
      entity_type: "config",
      entity_id: key,
      op: "upsert",
      seq,
      revision: nextRevision,
      entry: { key, value: parsed.data.value, revision: nextRevision, updated_at: now },
    };
    const syncLogGuard = {
      sql: "EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
      bindings: [seq],
    };
    const batchRes = await env.DB.batch([
      buildConditionalSyncLogStatement(
        env.DB,
        syncEntry,
        "EXISTS (SELECT 1 FROM config_entries WHERE key = ? AND revision = ?)",
        [key, existing.revision],
      ),
      env.DB.prepare(
        "UPDATE config_entries SET value_json = ?, revision = ?, updated_at = ? WHERE key = ? AND revision = ?",
      ).bind(valueJson, nextRevision, now, key, existing.revision),
      buildMutationRecordStatement(
        env.DB,
        {
          clientMutationId: mutation.client_mutation_id,
          entityType: "config",
          entityId: key,
          op: "upsert",
          seq,
          status: "applied",
          folderId: null,
          result,
          createdAt: now,
        },
        syncLogGuard,
      ),
    ]);
    if (batchRes[1].meta.changes !== 1) {
      return { value: null, broadcasts: [] };
    }
    return { value: result, broadcasts: [syncEntry] };
  });
  if (!applied) {
    const reloaded = await env.DB.prepare(
      "SELECT key, value_json, revision, updated_at FROM config_entries WHERE key = ?",
    )
      .bind(key)
      .first<ConfigRow>();
    if (!reloaded) {
      return recordConfigConflict("upsert", 0, null);
    }
    return recordConfigConflict("upsert", reloaded.revision, serializeConfig(reloaded));
  }
  return applied;
}

export async function processSyncPush(
  env: Cloudflare.Env,
  auth: AuthContext,
  mutations: PushMutationInput[],
) {
  await preflightBatchAuth(env.DB, auth, mutations);

  const results: Array<Record<string, unknown>> = [];

  for (const mutation of mutations) {
    const existingStored = await lookupStoredMutation(env.DB, auth, mutation.client_mutation_id);
    if (existingStored) {
      results.push(existingStored);
      continue;
    }

    let result: Record<string, unknown>;
    try {
      if (mutation.entity_type === "item") {
        result = await applyItemMutation(env, auth, mutation);
      } else if (mutation.entity_type === "folder") {
        result = await applyFolderMutation(env, auth, mutation);
      } else if (mutation.entity_type === "tag") {
        result = await applyTagMutation(env, mutation);
      } else {
        result = await applyConfigMutation(env, auth, mutation);
      }
    } catch (error) {
      if (error instanceof PushHttpError) {
        throw error;
      }
      const replay = await lookupStoredMutation(env.DB, auth, mutation.client_mutation_id);
      if (replay) {
        results.push(replay);
        continue;
      }
      throw error;
    }

    results.push(result);
  }

  const conflicts = results.filter((entry) => entry.status === "conflict");
  const committedSeq = await getCommittedSyncSeq(env);
  const row = await env.DB.prepare(
    "SELECT COALESCE(MAX(seq), 0) AS max_seq FROM sync_log WHERE seq <= ?",
  )
    .bind(committedSeq)
    .first<{ max_seq: number }>();
  const latestSeq = row?.max_seq ?? committedSeq;

  return {
    results,
    conflicts,
    latest_seq: latestSeq,
  };
}
