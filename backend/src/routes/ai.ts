import { Hono } from "hono";
import {
  hasScope,
  isFolderAllowed,
  requireAuth,
  requireScopes,
  type AppEnv,
} from "../auth/index";
import { enqueueAiReindex, isAiIndexingEnabled } from "../ai/pipeline";

type AiItemRow = {
  id: string;
  folder_id: string | null;
  encryption_mode: string;
  ai_index_status: string;
  revision: number;
  updated_at: number;
  deleted_at: number | null;
};

export const aiRoutes = new Hono<AppEnv>();

aiRoutes.get("/reindex/:id", requireAuth(), async (c) => {
  const auth = c.get("auth");
  if (!hasScope(auth, "ai:read") && !hasScope(auth, "items:read")) {
    return c.json(
      {
        error: "Forbidden",
        message: "Insufficient token scope",
        required_scopes: ["ai:read"],
      },
      403,
    );
  }

  const itemId = c.req.param("id").trim();
  const item = await c.env.DB.prepare(
    "SELECT id, folder_id, encryption_mode, ai_index_status, revision, updated_at, deleted_at FROM items WHERE id = ?",
  )
    .bind(itemId)
    .first<AiItemRow>();

  if (!item || item.deleted_at !== null) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, item.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }
  if (item.encryption_mode !== "none") {
    return c.json(
      { error: "Forbidden", message: "Encrypted vault items are excluded from AI indexing" },
      403,
    );
  }

  const policy = await isAiIndexingEnabled(c.env.DB, item.folder_id);
  return c.json({
    item_id: item.id,
    ai_index_status: item.ai_index_status,
    ai_enabled: policy.enabled,
    policy_reason: policy.reason ?? null,
    revision: item.revision,
    updated_at: item.updated_at,
  });
});

aiRoutes.post("/reindex/:id", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const itemId = c.req.param("id").trim();

  const item = await c.env.DB.prepare(
    "SELECT id, folder_id, encryption_mode, ai_index_status, revision, updated_at, deleted_at FROM items WHERE id = ?",
  )
    .bind(itemId)
    .first<AiItemRow>();

  if (!item || item.deleted_at !== null) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, item.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }
  if (item.encryption_mode !== "none") {
    return c.json(
      { error: "Forbidden", message: "Encrypted vault items cannot be AI indexed" },
      403,
    );
  }

  const policy = await isAiIndexingEnabled(c.env.DB, item.folder_id);
  if (!policy.enabled) {
    await c.env.DB.prepare("UPDATE items SET ai_index_status = 'disabled' WHERE id = ?")
      .bind(item.id)
      .run();
    return c.json(
      {
        item_id: item.id,
        queued: false,
        ai_index_status: "disabled",
        reason: policy.reason ?? "disabled",
      },
      200,
    );
  }

  await c.env.DB.prepare("UPDATE items SET ai_index_status = 'pending' WHERE id = ?")
    .bind(item.id)
    .run();

  const enqueued = await enqueueAiReindex(c.env, item, "manual");
  if (!enqueued.queued) {
    return c.json(
      {
        item_id: item.id,
        queued: false,
        ai_index_status: "pending",
        reason: enqueued.reason ?? "queue_unavailable",
      },
      200,
    );
  }

  return c.json(
    {
      item_id: item.id,
      queued: true,
      ai_index_status: "pending",
    },
    202,
  );
});
