import { Hono } from "hono";
import { ulid } from "ulidx";
import { z } from "zod";
import { hasScope, requireAuth, requireScopes, type AppEnv } from "../auth/index";
import { buildFtsSyncStatements, type FtsItemInput } from "../lib/fts";
import { isTruthyQuery, parseJsonBody } from "../lib/http";

const createTagSchema = z.object({
  id: z.string().trim().min(1).max(128).optional(),
  name: z.string().trim().min(1).max(128),
  color: z.string().trim().min(1).max(64).nullable().optional(),
});

type TagRow = {
  id: string;
  name: string;
  color: string | null;
  created_at: number;
  deleted_at: number | null;
};

async function loadTagFtsItems(db: D1Database, tagId: string): Promise<FtsItemInput[]> {
  const affectedItems = await db
    .prepare(
      "SELECT i.id, i.title, i.content_inline, i.extracted_text, i.encryption_mode, i.deleted_at FROM items i JOIN item_tags it ON it.item_id = i.id WHERE it.tag_id = ? AND i.deleted_at IS NULL AND i.encryption_mode = 'none'",
    )
    .bind(tagId)
    .all<FtsItemInput>();
  return affectedItems.results;
}

async function rebuildFtsForTag(
  db: D1Database,
  tagId: string,
  preloadedItems?: FtsItemInput[],
): Promise<void> {
  const items = preloadedItems ?? (await loadTagFtsItems(db, tagId));
  const ftsUpdates: D1PreparedStatement[] = [];
  for (const item of items) {
    ftsUpdates.push(...(await buildFtsSyncStatements(db, item)));
  }
  if (ftsUpdates.length > 0) {
    await db.batch(ftsUpdates);
  }
}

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
    const nextColor = color !== undefined ? color : existingByName.color;
    await c.env.DB.prepare("UPDATE tags SET deleted_at = NULL, color = ? WHERE id = ?")
      .bind(nextColor, existingByName.id)
      .run();
    await rebuildFtsForTag(c.env.DB, existingByName.id);
    const revived = await c.env.DB.prepare(
      "SELECT id, name, color, created_at, deleted_at FROM tags WHERE id = ?",
    )
      .bind(existingByName.id)
      .first<TagRow>();
    return c.json(revived!, 201);
  }

  const tagId = id ?? ulid();
  const createdAt = Date.now();
  const res = await c.env.DB.prepare(
    "INSERT INTO tags (id, name, color, created_at, deleted_at) VALUES (?, ?, ?, ?, NULL) ON CONFLICT(id) DO NOTHING",
  )
    .bind(tagId, name, color ?? null, createdAt)
    .run();

  if (res.meta.changes !== 1) {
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
    const affectedItems = await loadTagFtsItems(c.env.DB, tagId);
    await c.env.DB.prepare("DELETE FROM tags WHERE id = ?").bind(tagId).run();
    await rebuildFtsForTag(c.env.DB, tagId, affectedItems);
    return c.json({ ok: true, id: tagId, permanent: true, deleted_at: now });
  }

  const deletedAt = existing.deleted_at ?? now;
  if (existing.deleted_at === null) {
    await c.env.DB.prepare("UPDATE tags SET deleted_at = ? WHERE id = ?")
      .bind(deletedAt, tagId)
      .run();
    await rebuildFtsForTag(c.env.DB, tagId);
  }

  return c.json({ ok: true, id: tagId, permanent: false, deleted_at: deletedAt });
});
