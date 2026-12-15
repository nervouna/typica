import { Hono } from "hono";
import { ulid } from "ulidx";
import { z } from "zod";
import { hasScope, requireAuth, requireScopes, type AppEnv } from "../auth/index";
import { isTruthyQuery, parseJsonBody } from "../lib/http";
import { collectTagFtsStatements, type TagRow } from "../sync/entities";
import {
  buildSyncLogStatement,
  runWithSyncSeq,
  type SyncLogEntryInput,
} from "../sync/log";

const createTagSchema = z.object({
  id: z.string().trim().min(1).max(128).optional(),
  name: z.string().trim().min(1).max(128),
  color: z.string().trim().min(1).max(64).nullable().optional(),
});

export const tagRoutes = new Hono<AppEnv>();

tagRoutes.get("/", requireAuth(), requireScopes("items:read"), async (c) => {
  const includeDeleted = isTruthyQuery(c.req.query("include_deleted"));
  const q = c.req.query("q")?.trim();

  const conditions: string[] = [];
  const bindings: string[] = [];

  if (!includeDeleted) {
    conditions.push("deleted_at IS NULL");
  }
  if (q) {
    conditions.push("name LIKE ?");
    bindings.push(`%${q}%`);
  }

  const whereClause = conditions.length > 0 ? `WHERE ${conditions.join(" AND ")}` : "";
  const rows = await c.env.DB.prepare(
    `SELECT id, name, color, created_at, deleted_at FROM tags ${whereClause} ORDER BY name ASC`,
  )
    .bind(...bindings)
    .all<TagRow>();

  return c.json({ tags: rows.results });
});

tagRoutes.post("/", requireAuth(), requireScopes("items:write"), async (c) => {
  const bodyResult = await parseJsonBody(c, createTagSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const { id, name, color } = bodyResult.data;

  const existingByName = await c.env.DB.prepare(
    "SELECT id, name, color, created_at, deleted_at FROM tags WHERE name = ?",
  )
    .bind(name)
    .first<TagRow>();

  if (existingByName) {
    if (existingByName.deleted_at === null) {
      return c.json({ error: "Tag already exists", tag: existingByName }, 409);
    }
    const now = Date.now();
    const nextColor = color !== undefined ? color : existingByName.color;
    const ftsStatements = await collectTagFtsStatements(
      c.env.DB,
      existingByName.id,
      "include",
      existingByName.name,
    );
    await runWithSyncSeq(c.env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "tag",
        entityId: existingByName.id,
        op: "upsert",
        createdAt: now,
      };
      await c.env.DB.batch([
        c.env.DB.prepare("UPDATE tags SET deleted_at = NULL, color = ? WHERE id = ?").bind(
          nextColor,
          existingByName.id,
        ),
        ...ftsStatements,
        buildSyncLogStatement(c.env.DB, syncEntry),
      ]);
      return { value: true, broadcasts: [syncEntry] };
    });
    const revived = await c.env.DB.prepare(
      "SELECT id, name, color, created_at, deleted_at FROM tags WHERE id = ?",
    )
      .bind(existingByName.id)
      .first<TagRow>();
    return c.json(revived!, 201);
  }

  const tagId = id ?? ulid();
  const existingById = await c.env.DB.prepare("SELECT id FROM tags WHERE id = ?")
    .bind(tagId)
    .first<{ id: string }>();
  if (existingById) {
    return c.json({ error: "Tag id already exists" }, 409);
  }

  const createdAt = Date.now();
  try {
    await runWithSyncSeq(c.env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "tag",
        entityId: tagId,
        op: "upsert",
        createdAt,
      };
      await c.env.DB.batch([
        c.env.DB.prepare(
          "INSERT INTO tags (id, name, color, created_at, deleted_at) VALUES (?, ?, ?, ?, NULL)",
        ).bind(tagId, name, color ?? null, createdAt),
        buildSyncLogStatement(c.env.DB, syncEntry),
      ]);
      return { value: true, broadcasts: [syncEntry] };
    });
  } catch {
    return c.json({ error: "Tag id already exists" }, 409);
  }

  const created = await c.env.DB.prepare(
    "SELECT id, name, color, created_at, deleted_at FROM tags WHERE id = ?",
  )
    .bind(tagId)
    .first<TagRow>();

  return c.json(created!, 201);
});

tagRoutes.delete("/:id", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const tagId = c.req.param("id").trim();
  if (!tagId) {
    return c.json({ error: "Tag id is required" }, 400);
  }
  const permanent = isTruthyQuery(c.req.query("permanent"));
  if (permanent && !hasScope(auth, "owner")) {
    return c.json(
      { error: "Forbidden", message: "Permanent delete requires owner scope" },
      403,
    );
  }

  const existing = await c.env.DB.prepare("SELECT id, deleted_at FROM tags WHERE id = ?")
    .bind(tagId)
    .first<{ id: string; deleted_at: number | null }>();
  if (!existing) {
    return c.json({ error: "Tag not found" }, 404);
  }

  const now = Date.now();
  if (permanent) {
    const ftsStatements = await collectTagFtsStatements(c.env.DB, tagId, "exclude");
    await runWithSyncSeq(c.env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "tag",
        entityId: tagId,
        op: "delete",
        payload: { permanent: true },
        createdAt: now,
      };
      await c.env.DB.batch([
        c.env.DB.prepare("DELETE FROM tags WHERE id = ?").bind(tagId),
        ...ftsStatements,
        buildSyncLogStatement(c.env.DB, syncEntry),
      ]);
      return { value: true, broadcasts: [syncEntry] };
    });
    return c.json({ ok: true, id: tagId, permanent: true, deleted_at: now });
  }

  const deletedAt = existing.deleted_at ?? now;
  if (existing.deleted_at === null) {
    const ftsStatements = await collectTagFtsStatements(c.env.DB, tagId, "exclude");
    await runWithSyncSeq(c.env, async (seq) => {
      const syncEntry: SyncLogEntryInput = {
        seq,
        entityType: "tag",
        entityId: tagId,
        op: "delete",
        payload: { permanent: false },
        createdAt: now,
      };
      await c.env.DB.batch([
        c.env.DB.prepare("UPDATE tags SET deleted_at = ? WHERE id = ?").bind(deletedAt, tagId),
        ...ftsStatements,
        buildSyncLogStatement(c.env.DB, syncEntry),
      ]);
      return { value: true, broadcasts: [syncEntry] };
    });
  }

  return c.json({ ok: true, id: tagId, permanent: false, deleted_at: deletedAt });
});
