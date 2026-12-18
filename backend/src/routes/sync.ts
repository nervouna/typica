import { Hono } from "hono";
import {
  isFolderAllowed,
  isVaultExcludedAuth,
  requireAuth,
  requireFolderAccess,
  requireScopes,
  type AppEnv,
  type AuthContext,
} from "../auth/index";
import { parseJsonBody } from "../lib/http";
import { querySyncDelta, type DeltaEntry } from "../sync/delta";
import { getSyncHubStub } from "../sync/log";
import {
  PushHttpError,
  processSyncPush,
  pushRequestSchema,
  type PushMutationInput,
} from "../sync/push";

type DeltaResult = Awaited<ReturnType<typeof querySyncDelta>>;

type ItemVaultMeta = {
  id: string;
  folder_id: string | null;
  encryption_mode: string;
};

type ItemRevisionEncryptionRow = {
  item_id: string;
  revision: number;
  encryption_mode: string;
};

type StoredMutationVaultRow = {
  client_mutation_id: string;
  entity_type: string;
  entity_id: string;
  folder_id: string | null;
  result_json: string;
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
  const uniqueIds = Array.from(new Set(ids));
  for (let i = 0; i < uniqueIds.length; i += 80) {
    const chunk = uniqueIds.slice(i, i + 80);
    const placeholders = chunk.map(() => "?").join(", ");
    const rows = await db.prepare(buildSql(placeholders)).bind(...chunk).all<T>();
    out.push(...rows.results);
  }
  return out;
}

async function loadVaultFolderIds(db: D1Database): Promise<Set<string>> {
  const rows = await db.prepare("SELECT id FROM folders WHERE is_vault = 1").all<{ id: string }>();
  return new Set(rows.results.map((r) => r.id));
}

function isVaultResultPayload(
  entityType: string,
  entityId: string,
  folderId: string | null,
  resultJson: string,
  vaultFolderIds: Set<string>,
): boolean {
  if (folderId !== null && vaultFolderIds.has(folderId)) {
    return true;
  }
  if (entityType === "folder" && vaultFolderIds.has(entityId)) {
    return true;
  }
  try {
    const parsed = JSON.parse(resultJson) as Record<string, unknown>;
    if (entityType === "folder") {
      const folderObj = parsed.folder as Record<string, unknown> | undefined;
      if (folderObj?.is_vault === true || folderObj?.is_vault === 1) {
        return true;
      }
    }
    if (entityType === "item") {
      if (parsed.redacted === true) {
        return true;
      }
      for (const key of ["item", "conflict_item", "current_item"] as const) {
        const itemObj = parsed[key] as Record<string, unknown> | undefined;
        if (
          itemObj &&
          ((typeof itemObj.encryption_mode === "string" && itemObj.encryption_mode !== "none") ||
            (typeof itemObj.folder_id === "string" && vaultFolderIds.has(itemObj.folder_id)))
        ) {
          return true;
        }
      }
    }
  } catch {
    return true;
  }
  return false;
}

async function enforceSyncPushVaultIsolation(
  db: D1Database,
  mutations: PushMutationInput[],
): Promise<void> {
  const vaultFolderIds = await loadVaultFolderIds(db);

  const mutationIds = mutations.map((m) => m.client_mutation_id);
  const storedRows = await fetchByIdsChunked<StoredMutationVaultRow>(
    db,
    mutationIds,
    (placeholders) =>
      `SELECT client_mutation_id, entity_type, entity_id, folder_id, result_json FROM sync_mutations WHERE client_mutation_id IN (${placeholders})`,
  );
  const storedMap = new Map(storedRows.map((row) => [row.client_mutation_id, row]));

  const candidateItemIds: string[] = [];
  const candidateBlobShas: string[] = [];
  for (const mutation of mutations) {
    const data = mutation.data ?? mutation.payload ?? {};
    const entityId =
      mutation.entity_id ??
      (typeof data.id === "string" && data.id.trim().length > 0 ? data.id.trim() : undefined);
    if (mutation.entity_type === "item") {
      if (entityId) {
        candidateItemIds.push(entityId);
      }
      if (typeof data.blob_sha256 === "string" && data.blob_sha256.trim().length > 0) {
        candidateBlobShas.push(data.blob_sha256.trim());
      }
    }
  }

  const [itemRows, blobRows] = await Promise.all([
    fetchByIdsChunked<ItemVaultMeta>(
      db,
      candidateItemIds,
      (placeholders) =>
        `SELECT id, folder_id, encryption_mode FROM items WHERE id IN (${placeholders})`,
    ),
    fetchByIdsChunked<{ sha256: string; is_encrypted: number }>(
      db,
      candidateBlobShas,
      (placeholders) =>
        `SELECT sha256, is_encrypted FROM blobs WHERE sha256 IN (${placeholders})`,
    ),
  ]);
  const itemMap = new Map(itemRows.map((row) => [row.id, row]));
  const blobMap = new Map(blobRows.map((row) => [row.sha256, row]));

  for (const mutation of mutations) {
    const stored = storedMap.get(mutation.client_mutation_id);
    if (
      stored &&
      isVaultResultPayload(
        stored.entity_type,
        stored.entity_id,
        stored.folder_id,
        stored.result_json,
        vaultFolderIds,
      )
    ) {
      throw new PushHttpError(403, {
        error: "Forbidden",
        message: "MCP tokens cannot replay vault mutations",
      });
    }

    const data = mutation.data ?? mutation.payload ?? {};
    const entityId =
      mutation.entity_id ??
      (typeof data.id === "string" && data.id.trim().length > 0 ? data.id.trim() : undefined);

    if (mutation.entity_type === "folder") {
      if (entityId && vaultFolderIds.has(entityId)) {
        throw new PushHttpError(403, {
          error: "Forbidden",
          message: "MCP tokens cannot access or mutate vault folders",
        });
      }
      if (mutation.op === "upsert") {
        if (data.is_vault === true || data.is_vault === 1) {
          throw new PushHttpError(403, {
            error: "Forbidden",
            message: "MCP tokens cannot create or enable vault folders",
          });
        }
        if (typeof data.parent_id === "string" && vaultFolderIds.has(data.parent_id.trim())) {
          throw new PushHttpError(403, {
            error: "Forbidden",
            message: "MCP tokens cannot nest folders inside a vault folder",
          });
        }
      }
    }

    if (mutation.entity_type === "item") {
      if (entityId) {
        const existingItem = itemMap.get(entityId);
        if (
          existingItem &&
          (existingItem.encryption_mode !== "none" ||
            (existingItem.folder_id !== null && vaultFolderIds.has(existingItem.folder_id)))
        ) {
          throw new PushHttpError(403, {
            error: "Forbidden",
            message: "MCP tokens cannot access or mutate encrypted vault items",
          });
        }
      }
      if (mutation.op === "upsert") {
        if (data.encryption_mode !== undefined && data.encryption_mode !== "none") {
          throw new PushHttpError(403, {
            error: "Forbidden",
            message: "MCP tokens cannot create or mutate encrypted vault items",
          });
        }
        if (data.encryption_meta !== undefined && data.encryption_meta !== null) {
          throw new PushHttpError(403, {
            error: "Forbidden",
            message: "MCP tokens cannot set vault encryption metadata",
          });
        }
        if (typeof data.folder_id === "string" && vaultFolderIds.has(data.folder_id.trim())) {
          throw new PushHttpError(403, {
            error: "Forbidden",
            message: "MCP tokens cannot write items into a vault folder",
          });
        }
        if (typeof data.blob_sha256 === "string") {
          const blob = blobMap.get(data.blob_sha256.trim());
          if (blob && blob.is_encrypted === 1) {
            throw new PushHttpError(403, {
              error: "Forbidden",
              message: "MCP tokens cannot attach encrypted blobs",
            });
          }
        }
      }
    }
  }
}

function isVaultExcludedItemMeta(
  meta: ItemVaultMeta | undefined,
  entry: DeltaEntry,
  vaultFolderIds: Set<string>,
): boolean {
  if (meta) {
    return (
      meta.encryption_mode !== "none" ||
      (meta.folder_id !== null && vaultFolderIds.has(meta.folder_id))
    );
  }
  return (
    typeof entry.payload?.folder_id === "string" &&
    vaultFolderIds.has(entry.payload.folder_id)
  );
}

function toRedactedMovedOutDelete(entry: DeltaEntry): DeltaEntry {
  return {
    seq: entry.seq,
    entity_type: "item",
    entity_id: entry.entity_id,
    op: "delete",
    payload: { moved_out: true },
    created_at: entry.created_at,
  };
}

function shouldEmitRedactedVaultDelete(
  entry: DeltaEntry,
  meta: ItemVaultMeta | undefined,
  auth: AuthContext,
  folderIdFilter: string | undefined,
  vaultFolderIds: Set<string>,
  revMap: Map<number, string> | undefined,
): boolean {
  if (entry.op !== "upsert") {
    return false;
  }

  const payload = entry.payload;
  const hasPrevFolder = payload !== null && "prev_folder_id" in payload;
  const prevFolderId = typeof payload?.prev_folder_id === "string" ? payload.prev_folder_id : null;
  const entryFolderId = typeof payload?.folder_id === "string" ? payload.folder_id : null;
  const priorFolderId = hasPrevFolder
    ? prevFolderId
    : payload !== null && "folder_id" in payload
      ? entryFolderId
      : (meta?.folder_id ?? null);

  if (priorFolderId !== null && vaultFolderIds.has(priorFolderId)) {
    return false;
  }
  if (!isFolderAllowed(auth, priorFolderId)) {
    return false;
  }
  if (folderIdFilter && priorFolderId !== folderIdFilter) {
    return false;
  }

  const movedToVaultAtEntry = entryFolderId !== null && vaultFolderIds.has(entryFolderId);
  const rev = typeof payload?.revision === "number" ? payload.revision : null;
  if (rev === 1) {
    return false;
  }
  if (rev === null) {
    return hasPrevFolder && movedToVaultAtEntry;
  }

  const prevMode = revMap?.get(rev - 1);
  if (prevMode !== undefined) {
    if (prevMode !== "none") {
      return false;
    }
    const currMode = revMap?.get(rev);
    const encryptedAtEntry = currMode !== undefined && currMode !== "none";
    return encryptedAtEntry || movedToVaultAtEntry;
  }

  return hasPrevFolder && movedToVaultAtEntry && (!revMap || revMap.size === 0);
}

async function queryVaultFilteredSyncDelta(
  env: Cloudflare.Env,
  auth: AuthContext,
  sinceSeq: number,
  limit: number,
  folderIdFilter?: string,
): Promise<DeltaResult> {
  const vaultFolderIds = await loadVaultFolderIds(env.DB);
  const visibleEntries: DeltaEntry[] = [];
  const itemsById = new Map<string, DeltaResult["entities"]["items"][number]>();
  const foldersById = new Map<string, DeltaResult["entities"]["folders"][number]>();
  const tagsById = new Map<string, DeltaResult["entities"]["tags"][number]>();
  const configByKey = new Map<string, DeltaResult["entities"]["config"][number]>();

  let cursor = sinceSeq;
  let lastPageLatestSeq = sinceSeq;
  let lastPageHasMore = false;
  const batchLimit = Math.min(500, Math.max(limit * 2, 100));

  for (let pageIndex = 0; pageIndex < 20; pageIndex += 1) {
    const page = await querySyncDelta(env, auth, cursor, batchLimit, folderIdFilter);
    lastPageLatestSeq = page.latest_seq;
    lastPageHasMore = page.has_more;

    const itemIds = page.entries
      .filter((entry) => entry.entity_type === "item")
      .map((entry) => entry.entity_id);
    const itemMetas = await fetchByIdsChunked<ItemVaultMeta>(
      env.DB,
      itemIds,
      (placeholders) =>
        `SELECT id, folder_id, encryption_mode FROM items WHERE id IN (${placeholders})`,
    );
    const itemMetaMap = new Map(itemMetas.map((row) => [row.id, row]));

    const vaultExcludedItemIds = itemMetas
      .filter(
        (row) =>
          row.encryption_mode !== "none" ||
          (row.folder_id !== null && vaultFolderIds.has(row.folder_id)),
      )
      .map((row) => row.id);
    const itemRevisions = await fetchByIdsChunked<ItemRevisionEncryptionRow>(
      env.DB,
      vaultExcludedItemIds,
      (placeholders) =>
        `SELECT item_id, revision, encryption_mode FROM item_revisions WHERE item_id IN (${placeholders})`,
    );
    const revisionModeByItem = new Map<string, Map<number, string>>();
    const plaintextRevisionItems = new Set<string>();
    for (const row of itemRevisions) {
      let revMap = revisionModeByItem.get(row.item_id);
      if (!revMap) {
        revMap = new Map<number, string>();
        revisionModeByItem.set(row.item_id, revMap);
      }
      revMap.set(row.revision, row.encryption_mode);
      if (row.encryption_mode === "none") {
        plaintextRevisionItems.add(row.item_id);
      }
    }

    for (const item of page.entities.items) {
      if (
        item.encryption_mode === "none" &&
        (item.folder_id === null || !vaultFolderIds.has(item.folder_id))
      ) {
        itemsById.set(item.id, item);
      }
    }
    for (const folder of page.entities.folders) {
      if (!folder.is_vault && !vaultFolderIds.has(folder.id)) {
        foldersById.set(folder.id, folder);
      }
    }
    for (const tag of page.entities.tags) {
      tagsById.set(tag.id, tag);
    }
    for (const cfg of page.entities.config) {
      configByKey.set(cfg.key, cfg);
    }

    for (const entry of page.entries) {
      if (entry.entity_type === "folder" && vaultFolderIds.has(entry.entity_id)) {
        continue;
      }
      let emittedEntry = entry;
      if (entry.entity_type === "item") {
        const meta = itemMetaMap.get(entry.entity_id);
        if (entry.op === "delete" && entry.payload?.moved_out === true) {
          if (
            meta &&
            meta.encryption_mode !== "none" &&
            !plaintextRevisionItems.has(entry.entity_id)
          ) {
            continue;
          }
        } else if (isVaultExcludedItemMeta(meta, entry, vaultFolderIds)) {
          if (
            !shouldEmitRedactedVaultDelete(
              entry,
              meta,
              auth,
              folderIdFilter,
              vaultFolderIds,
              revisionModeByItem.get(entry.entity_id),
            )
          ) {
            continue;
          }
          emittedEntry = toRedactedMovedOutDelete(entry);
        }
      }
      visibleEntries.push(emittedEntry);
      if (visibleEntries.length > limit) {
        break;
      }
    }

    if (visibleEntries.length > limit || !page.has_more || page.latest_seq <= cursor) {
      break;
    }
    cursor = page.latest_seq;
  }

  const finalEntries = visibleEntries.slice(0, limit);
  const hasMore = visibleEntries.length > limit || lastPageHasMore;
  const latestSeq = hasMore
    ? finalEntries.length >= limit
      ? finalEntries[finalEntries.length - 1].seq
      : lastPageLatestSeq
    : Math.max(
        sinceSeq,
        lastPageLatestSeq,
        finalEntries.length > 0 ? finalEntries[finalEntries.length - 1].seq : 0,
      );

  const latestByEntity = new Map<string, DeltaEntry>();
  for (const entry of finalEntries) {
    latestByEntity.set(`${entry.entity_type}:${entry.entity_id}`, entry);
  }

  const neededItemIds = new Set<string>();
  const neededFolderIds = new Set<string>();
  const neededTagIds = new Set<string>();
  const neededConfigKeys = new Set<string>();

  for (const entry of latestByEntity.values()) {
    if (entry.entity_type === "item") {
      if (entry.payload?.moved_out !== true) {
        neededItemIds.add(entry.entity_id);
      }
    } else if (entry.entity_type === "folder") {
      neededFolderIds.add(entry.entity_id);
    } else if (entry.entity_type === "tag") {
      neededTagIds.add(entry.entity_id);
    } else if (entry.entity_type === "config" && auth.folderScope === null) {
      neededConfigKeys.add(entry.entity_id);
    }
  }

  return {
    since_seq: sinceSeq,
    latest_seq: latestSeq,
    has_more: hasMore,
    entries: finalEntries,
    entities: {
      items: Array.from(neededItemIds)
        .map((id) => itemsById.get(id))
        .filter((item): item is DeltaResult["entities"]["items"][number] => item !== undefined),
      folders: Array.from(neededFolderIds)
        .map((id) => foldersById.get(id))
        .filter(
          (folder): folder is DeltaResult["entities"]["folders"][number] => folder !== undefined,
        ),
      tags: Array.from(neededTagIds)
        .map((id) => tagsById.get(id))
        .filter((tag): tag is DeltaResult["entities"]["tags"][number] => tag !== undefined),
      config:
        auth.folderScope === null
          ? Array.from(neededConfigKeys)
              .map((key) => configByKey.get(key))
              .filter(
                (cfg): cfg is DeltaResult["entities"]["config"][number] => cfg !== undefined,
              )
          : [],
    },
  };
}

export const syncRoutes = new Hono<AppEnv>();

syncRoutes.get(
  "/delta",
  requireAuth(),
  requireScopes("items:read"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const rawSince = c.req.query("since_seq");
    const rawLimit = c.req.query("limit");
    const folderIdFilter = c.req.query("folder_id")?.trim() || undefined;

    const sinceSeq = rawSince === undefined ? 0 : Number(rawSince);
    const limit = rawLimit === undefined ? 200 : Number(rawLimit);

    if (!Number.isInteger(sinceSeq) || sinceSeq < 0) {
      return c.json({ error: "since_seq must be a non-negative integer" }, 400);
    }
    if (!Number.isInteger(limit) || limit < 1 || limit > 500) {
      return c.json({ error: "limit must be an integer between 1 and 500" }, 400);
    }

    if (isVaultExcludedAuth(auth)) {
      if (folderIdFilter) {
        const folderRow = await c.env.DB.prepare("SELECT is_vault FROM folders WHERE id = ?")
          .bind(folderIdFilter)
          .first<{ is_vault: number }>();
        if (folderRow?.is_vault === 1) {
          return c.json({ error: "Forbidden", message: "Vault folder access denied" }, 403);
        }
      }
      const result = await queryVaultFilteredSyncDelta(
        c.env,
        auth,
        sinceSeq,
        limit,
        folderIdFilter,
      );
      return c.json(result);
    }

    const result = await querySyncDelta(c.env, auth, sinceSeq, limit, folderIdFilter);
    return c.json(result);
  },
);

syncRoutes.post(
  "/push",
  requireAuth(),
  requireScopes("items:write"),
  async (c) => {
    const auth = c.get("auth");
    const bodyResult = await parseJsonBody(c, pushRequestSchema);
    if (!bodyResult.ok) {
      return bodyResult.response;
    }

    try {
      if (isVaultExcludedAuth(auth)) {
        await enforceSyncPushVaultIsolation(c.env.DB, bodyResult.data.mutations);
      }
      const response = await processSyncPush(c.env, auth, bodyResult.data.mutations);
      return c.json(response);
    } catch (error) {
      if (error instanceof PushHttpError) {
        return c.json(error.body, error.status);
      }
      throw error;
    }
  },
);

syncRoutes.get(
  "/ws",
  requireAuth(),
  requireScopes("items:read"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const upgradeHeader = c.req.header("Upgrade");
    if (!upgradeHeader || upgradeHeader.toLowerCase() !== "websocket") {
      c.header("Upgrade", "websocket");
      return c.json({ error: "Expected Upgrade: websocket" }, 426);
    }
    const auth = c.get("auth");
    let effectiveFolderScope = auth.folderScope;
    if (isVaultExcludedAuth(auth) && effectiveFolderScope !== null) {
      const vaultFolderIds = await loadVaultFolderIds(c.env.DB);
      effectiveFolderScope = effectiveFolderScope.filter((id) => !vaultFolderIds.has(id));
    }
    const stub = getSyncHubStub(c.env);
    const headers = new Headers(c.req.raw.headers);
    headers.set("X-Typica-Folder-Scope", JSON.stringify(effectiveFolderScope));
    headers.set("X-Typica-Token-Id", auth.tokenId);
    return stub.fetch(new Request("https://synchub.internal/ws", { headers }));
  },
);
