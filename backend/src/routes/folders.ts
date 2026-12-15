import { Hono } from "hono";
import { ulid } from "ulidx";
import { z } from "zod";
import {
  hasScope,
  isFolderAllowed,
  requireAuth,
  requireFolderAccess,
  requireScopes,
  type AppEnv,
} from "../auth/index";
import { isTruthyQuery, parseJsonBody } from "../lib/http";
import {
  AI_INDEX_POLICIES,
  serializeFolder,
  wouldCreateCycle,
  type FolderRow,
} from "../sync/entities";
import {
  buildSyncLogStatement,
  runWithSyncSeq,
  type SyncLogEntryInput,
} from "../sync/log";

const createFolderSchema = z.object({
  id: z.string().trim().min(1).max(128).optional(),
  parent_id: z.string().trim().min(1).max(128).nullable().optional(),
  name: z.string().trim().min(1).max(256),
  icon: z.string().trim().min(1).max(128).nullable().optional(),
  sort_order: z.number().int().min(-1_000_000).max(1_000_000).default(0),
  is_vault: z.union([z.boolean(), z.literal(0), z.literal(1)]).default(false),
  ai_index_policy: z.enum(AI_INDEX_POLICIES).default("inherit"),
});

const patchFolderSchema = z.object({
  parent_id: z.string().trim().min(1).max(128).nullable().optional(),
  name: z.string().trim().min(1).max(256).optional(),
  icon: z.string().trim().min(1).max(128).nullable().optional(),
  sort_order: z.number().int().min(-1_000_000).max(1_000_000).optional(),
  is_vault: z.union([z.boolean(), z.literal(0), z.literal(1)]).optional(),
  ai_index_policy: z.enum(AI_INDEX_POLICIES).optional(),
});

export const folderRoutes = new Hono<AppEnv>();

folderRoutes.get(
  "/",
  requireAuth(),
  requireScopes("items:read"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const includeDeleted = isTruthyQuery(c.req.query("include_deleted"));
    const parentId = c.req.query("parent_id")?.trim();

    if (auth.folderScope !== null && parentId && !isFolderAllowed(auth, parentId)) {
      return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
    }

    const conditions: string[] = [];
    const bindings: Array<string | number> = [];

    if (!includeDeleted) {
      conditions.push("deleted_at IS NULL");
    }
    if (parentId) {
      conditions.push("parent_id = ?");
      bindings.push(parentId);
    }
    if (auth.folderScope !== null) {
      if (auth.folderScope.length === 0) {
        return c.json({ folders: [] });
      }
      const placeholders = auth.folderScope.map(() => "?").join(", ");
      conditions.push(`id IN (${placeholders})`);
      bindings.push(...auth.folderScope);
    }

    const whereClause = conditions.length > 0 ? `WHERE ${conditions.join(" AND ")}` : "";
    const rows = await c.env.DB.prepare(
      `SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at FROM folders ${whereClause} ORDER BY sort_order ASC, created_at ASC`,
    )
      .bind(...bindings)
      .all<FolderRow>();

    return c.json({
      folders: rows.results.map(serializeFolder),
    });
  },
);

folderRoutes.post("/", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const bodyResult = await parseJsonBody(c, createFolderSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const input = bodyResult.data;
  const parentId = input.parent_id ?? null;

  if (auth.folderScope !== null && !isFolderAllowed(auth, parentId)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const folderId = input.id ?? ulid();
  if (parentId === folderId) {
    return c.json({ error: "Folder cannot be its own parent" }, 400);
  }

  if (parentId !== null) {
    const parent = await c.env.DB.prepare(
      "SELECT id, deleted_at FROM folders WHERE id = ?",
    )
      .bind(parentId)
      .first<{ id: string; deleted_at: number | null }>();
    if (!parent || parent.deleted_at !== null) {
      return c.json({ error: "Parent folder not found" }, 404);
    }
  }

  const existingFolder = await c.env.DB.prepare("SELECT id FROM folders WHERE id = ?")
    .bind(folderId)
    .first<{ id: string }>();
  if (existingFolder) {
    return c.json({ error: "Folder already exists" }, 409);
  }

  const now = Date.now();
  const isVault = input.is_vault === true || input.is_vault === 1 ? 1 : 0;

  try {
    await runWithSyncSeq(c.env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "folder",
        entityId: folderId,
        op: "upsert",
        createdAt: now,
      };
      await c.env.DB.batch([
        c.env.DB.prepare(
          "INSERT INTO folders (id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        ).bind(
          folderId,
          parentId,
          input.name,
          input.icon ?? null,
          input.sort_order,
          isVault,
          input.ai_index_policy,
          now,
          now,
        ),
        buildSyncLogStatement(c.env.DB, syncEntry),
      ]);
      return { value: true, broadcasts: [syncEntry] };
    });
  } catch {
    return c.json({ error: "Folder already exists" }, 409);
  }

  const created = await c.env.DB.prepare(
    "SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at FROM folders WHERE id = ?",
  )
    .bind(folderId)
    .first<FolderRow>();

  return c.json(serializeFolder(created!), 201);
});

folderRoutes.patch("/:id", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const folderId = c.req.param("id").trim();
  if (!folderId) {
    return c.json({ error: "Folder id is required" }, 400);
  }

  const existing = await c.env.DB.prepare(
    "SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at FROM folders WHERE id = ?",
  )
    .bind(folderId)
    .first<FolderRow>();

  if (!existing) {
    return c.json({ error: "Folder not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const bodyResult = await parseJsonBody(c, patchFolderSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const input = bodyResult.data;

  const nextParentId =
    input.parent_id !== undefined ? input.parent_id : existing.parent_id;

  if (input.parent_id !== undefined && input.parent_id !== null) {
    if (auth.folderScope !== null && !isFolderAllowed(auth, input.parent_id)) {
      return c.json({ error: "Forbidden", message: "Target parent folder denied" }, 403);
    }
    const parent = await c.env.DB.prepare(
      "SELECT id, deleted_at FROM folders WHERE id = ?",
    )
      .bind(input.parent_id)
      .first<{ id: string; deleted_at: number | null }>();
    if (!parent || parent.deleted_at !== null) {
      return c.json({ error: "Parent folder not found" }, 404);
    }
    if (await wouldCreateCycle(c.env.DB, folderId, input.parent_id)) {
      return c.json({ error: "Circular folder hierarchy is not allowed" }, 400);
    }
  }

  const nextName = input.name ?? existing.name;
  const nextIcon = input.icon !== undefined ? input.icon : existing.icon;
  const nextSortOrder = input.sort_order ?? existing.sort_order;
  const nextIsVault =
    input.is_vault !== undefined
      ? input.is_vault === true || input.is_vault === 1
        ? 1
        : 0
      : existing.is_vault;
  const nextPolicy = input.ai_index_policy ?? existing.ai_index_policy;
  const updatedAt = Date.now();
  await runWithSyncSeq(c.env, async (seq) => {
    const syncEntry: SyncLogEntryInput = {
      seq,
      entityType: "folder",
      entityId: folderId,
      op: "upsert",
      createdAt: updatedAt,
    };
    await c.env.DB.batch([
      c.env.DB.prepare(
        "UPDATE folders SET parent_id = ?, name = ?, icon = ?, sort_order = ?, is_vault = ?, ai_index_policy = ?, updated_at = ? WHERE id = ?",
      ).bind(
        nextParentId,
        nextName,
        nextIcon,
        nextSortOrder,
        nextIsVault,
        nextPolicy,
        updatedAt,
        folderId,
      ),
      buildSyncLogStatement(c.env.DB, syncEntry),
    ]);
    return { value: true, broadcasts: [syncEntry] };
  });

  const updated = await c.env.DB.prepare(
    "SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at FROM folders WHERE id = ?",
  )
    .bind(folderId)
    .first<FolderRow>();

  return c.json(serializeFolder(updated!));
});

folderRoutes.delete("/:id", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const folderId = c.req.param("id").trim();
  if (!folderId) {
    return c.json({ error: "Folder id is required" }, 400);
  }
  const permanent = isTruthyQuery(c.req.query("permanent"));
  if (permanent && !hasScope(auth, "owner")) {
    return c.json(
      { error: "Forbidden", message: "Permanent delete requires owner scope" },
      403,
    );
  }

  const existing = await c.env.DB.prepare("SELECT id, deleted_at FROM folders WHERE id = ?")
    .bind(folderId)
    .first<{ id: string; deleted_at: number | null }>();
  if (!existing) {
    return c.json({ error: "Folder not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const now = Date.now();
  if (permanent) {
    await runWithSyncSeq(c.env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "folder",
        entityId: folderId,
        op: "delete",
        payload: { permanent: true },
        createdAt: now,
      };
      await c.env.DB.batch([
        c.env.DB.prepare("DELETE FROM folders WHERE id = ?").bind(folderId),
        buildSyncLogStatement(c.env.DB, syncEntry),
      ]);
      return { value: true, broadcasts: [syncEntry] };
    });
    return c.json({ ok: true, id: folderId, permanent: true, deleted_at: now });
  }

  const deletedAt = existing.deleted_at ?? now;
  if (existing.deleted_at === null) {
    await runWithSyncSeq(c.env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "folder",
        entityId: folderId,
        op: "delete",
        payload: { permanent: false },
        createdAt: now,
      };
      await c.env.DB.batch([
        c.env.DB.prepare("UPDATE folders SET deleted_at = ?, updated_at = ? WHERE id = ?").bind(
          deletedAt,
          now,
          folderId,
        ),
        buildSyncLogStatement(c.env.DB, syncEntry),
      ]);
      return { value: true, broadcasts: [syncEntry] };
    });
  }

  return c.json({ ok: true, id: folderId, permanent: false, deleted_at: deletedAt });
});
