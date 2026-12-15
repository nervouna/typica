import { isFolderAllowed, type AuthContext } from "../auth/index";
import { parseNullableJsonObject } from "../lib/http";
import {
  fetchItemTagsMap,
  serializeConfig,
  serializeFolder,
  serializeItemBase,
  type ConfigRow,
  type FolderRow,
  type ItemRow,
  type TagRow,
} from "./entities";
import type { SyncEntityType, SyncOp } from "./hub";
import { getCommittedSyncSeq } from "./log";

type SyncLogRow = {
  seq: number;
  entity_type: SyncEntityType;
  entity_id: string;
  op: SyncOp;
  payload_json: string | null;
  created_at: number;
};

type ItemFolderRow = {
  id: string;
  folder_id: string | null;
};

export type DeltaEntry = {
  seq: number;
  entity_type: SyncEntityType;
  entity_id: string;
  op: SyncOp;
  payload: Record<string, unknown> | null;
  created_at: number;
};

async function fetchByIdsChunked<T>(
  db: D1Database,
  ids: string[],
  buildSql: (placeholders: string) => string,
): Promise<T[]> {
  if (ids.length === 0) {
    return [];
  }
  const out: T[] = [];
  const chunkSize = 80;
  for (let i = 0; i < ids.length; i += chunkSize) {
    const chunk = ids.slice(i, i + chunkSize);
    const placeholders = chunk.map(() => "?").join(", ");
    const rows = await db
      .prepare(buildSql(placeholders))
      .bind(...chunk)
      .all<T>();
    out.push(...rows.results);
  }
  return out;
}

async function getMaxSyncSeq(db: D1Database, committedSeq: number): Promise<number> {
  const row = await db
    .prepare("SELECT COALESCE(MAX(seq), 0) AS max_seq FROM sync_log WHERE seq <= ?")
    .bind(committedSeq)
    .first<{ max_seq: number }>();
  return row?.max_seq ?? 0;
}

function sanitizePayload(
  auth: AuthContext,
  payload: Record<string, unknown> | null,
): Record<string, unknown> | null {
  if (!payload) {
    return null;
  }
  if (auth.folderScope === null) {
    return payload;
  }
  let copy: Record<string, unknown> | null = null;
  if (
    "folder_id" in payload &&
    !isFolderAllowed(auth, typeof payload.folder_id === "string" ? payload.folder_id : null)
  ) {
    copy = { ...payload };
    delete copy.folder_id;
  }
  if (
    "prev_folder_id" in payload &&
    !isFolderAllowed(
      auth,
      typeof payload.prev_folder_id === "string" ? payload.prev_folder_id : null,
    )
  ) {
    copy = copy ?? { ...payload };
    delete copy.prev_folder_id;
  }
  return copy ?? payload;
}

function toDeltaEntry(auth: AuthContext, row: SyncLogRow): DeltaEntry {
  return {
    seq: row.seq,
    entity_type: row.entity_type,
    entity_id: row.entity_id,
    op: row.op,
    payload: sanitizePayload(auth, parseNullableJsonObject(row.payload_json)),
    created_at: row.created_at,
  };
}

async function fetchUnscopedDeltaRows(
  db: D1Database,
  sinceSeq: number,
  committedSeq: number,
  limit: number,
): Promise<{ entries: SyncLogRow[]; hasMore: boolean; latestSeq: number }> {
  const rows = await db
    .prepare(
      "SELECT seq, entity_type, entity_id, op, payload_json, created_at FROM sync_log WHERE seq > ? AND seq <= ? ORDER BY seq ASC LIMIT ?",
    )
    .bind(sinceSeq, committedSeq, limit + 1)
    .all<SyncLogRow>();

  const hasMore = rows.results.length > limit;
  const pageRows = rows.results.slice(0, limit);
  const latestSeq =
    pageRows.length > 0
      ? pageRows[pageRows.length - 1].seq
      : await getMaxSyncSeq(db, committedSeq);

  return { entries: pageRows, hasMore, latestSeq };
}

async function fetchFilteredDeltaRows(
  db: D1Database,
  auth: AuthContext,
  sinceSeq: number,
  committedSeq: number,
  limit: number,
  folderIdFilter?: string,
): Promise<{ entries: DeltaEntry[]; hasMore: boolean; latestSeq: number }> {
  if (auth.folderScope !== null && auth.folderScope.length === 0) {
    const maxSeq = await getMaxSyncSeq(db, committedSeq);
    return { entries: [], hasMore: false, latestSeq: maxSeq };
  }

  const visible: DeltaEntry[] = [];
  let cursor = sinceSeq;
  let hasMore = false;
  let reachedEnd = false;
  const chunkLimit = Math.min(Math.max(limit * 2, 100), 500);
  const maxChunks = 20;

  for (let chunkIndex = 0; chunkIndex < maxChunks; chunkIndex += 1) {
    const chunk = await db
      .prepare(
        "SELECT seq, entity_type, entity_id, op, payload_json, created_at FROM sync_log WHERE seq > ? AND seq <= ? ORDER BY seq ASC LIMIT ?",
      )
      .bind(cursor, committedSeq, chunkLimit)
      .all<SyncLogRow>();

    if (chunk.results.length === 0) {
      reachedEnd = true;
      break;
    }

    const itemIds = Array.from(
      new Set(
        chunk.results
          .filter((row) => row.entity_type === "item")
          .map((row) => row.entity_id),
      ),
    );
    const itemFolders = await fetchByIdsChunked<ItemFolderRow>(
      db,
      itemIds,
      (placeholders) => `SELECT id, folder_id FROM items WHERE id IN (${placeholders})`,
    );
    const itemFolderMap = new Map(itemFolders.map((row) => [row.id, row.folder_id]));

    for (const row of chunk.results) {
      cursor = row.seq;
      if (row.entity_type === "config") {
        continue;
      }
      if (row.entity_type === "tag") {
        if (!folderIdFilter) {
          visible.push(toDeltaEntry(auth, row));
        }
      } else if (row.entity_type === "folder") {
        const allowed =
          isFolderAllowed(auth, row.entity_id) &&
          (!folderIdFilter || row.entity_id === folderIdFilter);
        if (allowed) {
          visible.push(toDeltaEntry(auth, row));
        }
      } else if (row.entity_type === "item") {
        const payload = parseNullableJsonObject(row.payload_json);
        const currentFolderId = itemFolderMap.has(row.entity_id)
          ? (itemFolderMap.get(row.entity_id) ?? null)
          : typeof payload?.folder_id === "string"
            ? payload.folder_id
            : null;
        const prevFolderId =
          typeof payload?.prev_folder_id === "string" ? payload.prev_folder_id : null;
        const currentAllowed =
          isFolderAllowed(auth, currentFolderId) &&
          (!folderIdFilter || currentFolderId === folderIdFilter);
        if (currentAllowed) {
          visible.push(toDeltaEntry(auth, row));
        } else {
          const prevAllowed =
            prevFolderId !== null &&
            isFolderAllowed(auth, prevFolderId) &&
            (!folderIdFilter || prevFolderId === folderIdFilter);
          if (prevAllowed) {
            visible.push({
              seq: row.seq,
              entity_type: "item",
              entity_id: row.entity_id,
              op: "delete",
              payload: { moved_out: true },
              created_at: row.created_at,
            });
          }
        }
      }

      if (visible.length > limit) {
        hasMore = true;
        break;
      }
    }

    if (hasMore) {
      break;
    }
    if (chunk.results.length < chunkLimit) {
      reachedEnd = true;
      break;
    }
  }

  if (!hasMore && !reachedEnd) {
    const remaining = await db
      .prepare("SELECT 1 AS ok FROM sync_log WHERE seq > ? AND seq <= ? LIMIT 1")
      .bind(cursor, committedSeq)
      .first<{ ok: number }>();
    hasMore = remaining !== null;
  }

  const entries = visible.slice(0, limit);
  const latestSeq = hasMore
    ? entries.length >= limit
      ? entries[entries.length - 1].seq
      : cursor
    : entries.length > 0
      ? Math.max(cursor, entries[entries.length - 1].seq)
      : cursor > sinceSeq
        ? cursor
        : await getMaxSyncSeq(db, committedSeq);

  return { entries, hasMore, latestSeq };
}

export async function querySyncDelta(
  env: Cloudflare.Env,
  auth: AuthContext,
  sinceSeq: number,
  limit: number,
  folderIdFilter?: string,
) {
  const db = env.DB;
  const committedSeq = await getCommittedSyncSeq(env);
  let entries: DeltaEntry[];
  let hasMore: boolean;
  let latestSeq: number;

  if (auth.folderScope === null && !folderIdFilter) {
    const raw = await fetchUnscopedDeltaRows(db, sinceSeq, committedSeq, limit);
    entries = raw.entries.map((row) => toDeltaEntry(auth, row));
    hasMore = raw.hasMore;
    latestSeq = raw.latestSeq;
  } else {
    const filtered = await fetchFilteredDeltaRows(
      db,
      auth,
      sinceSeq,
      committedSeq,
      limit,
      folderIdFilter,
    );
    entries = filtered.entries;
    hasMore = filtered.hasMore;
    latestSeq = filtered.latestSeq;
  }

  const itemIdsToHydrate = new Set<string>();
  const folderIdsToHydrate = new Set<string>();
  const tagIdsToHydrate = new Set<string>();
  const configKeysToHydrate = new Set<string>();

  const latestEntryByEntity = new Map<string, DeltaEntry>();
  for (const entry of entries) {
    latestEntryByEntity.set(`${entry.entity_type}:${entry.entity_id}`, entry);
  }

  for (const entry of latestEntryByEntity.values()) {
    if (entry.entity_type === "item") {
      if (entry.payload?.moved_out !== true) {
        itemIdsToHydrate.add(entry.entity_id);
      }
    } else if (entry.entity_type === "folder") {
      folderIdsToHydrate.add(entry.entity_id);
    } else if (entry.entity_type === "tag") {
      tagIdsToHydrate.add(entry.entity_id);
    } else if (entry.entity_type === "config" && auth.folderScope === null) {
      configKeysToHydrate.add(entry.entity_id);
    }
  }

  const [rawItems, rawFolders, rawTags, rawConfig] = await Promise.all([
    fetchByIdsChunked<ItemRow>(
      db,
      Array.from(itemIdsToHydrate),
      (placeholders) =>
        `SELECT id, folder_id, kind, mime_type, title, content_inline, blob_sha256, byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json, ai_index_status, revision, pinned, created_at, updated_at, deleted_at FROM items WHERE id IN (${placeholders})`,
    ),
    fetchByIdsChunked<FolderRow>(
      db,
      Array.from(folderIdsToHydrate),
      (placeholders) =>
        `SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at FROM folders WHERE id IN (${placeholders})`,
    ),
    fetchByIdsChunked<TagRow>(
      db,
      Array.from(tagIdsToHydrate),
      (placeholders) =>
        `SELECT id, name, color, created_at, deleted_at FROM tags WHERE id IN (${placeholders})`,
    ),
    fetchByIdsChunked<ConfigRow>(
      db,
      Array.from(configKeysToHydrate),
      (placeholders) =>
        `SELECT key, value_json, revision, updated_at FROM config_entries WHERE key IN (${placeholders})`,
    ),
  ]);

  const allowedItems = rawItems.filter(
    (item) =>
      isFolderAllowed(auth, item.folder_id) &&
      (!folderIdFilter || item.folder_id === folderIdFilter),
  );
  const itemTagsMap = await fetchItemTagsMap(
    db,
    allowedItems.map((item) => item.id),
  );

  const allowedFolders = rawFolders.filter(
    (folder) =>
      isFolderAllowed(auth, folder.id) &&
      (!folderIdFilter || folder.id === folderIdFilter),
  );

  return {
    since_seq: sinceSeq,
    latest_seq: latestSeq,
    has_more: hasMore,
    entries,
    entities: {
      items: allowedItems.map((item) => ({
        ...serializeItemBase(item),
        tags: itemTagsMap.get(item.id) ?? [],
      })),
      folders: allowedFolders.map(serializeFolder),
      tags: rawTags,
      config: auth.folderScope === null ? rawConfig.map(serializeConfig) : [],
    },
  };
}
