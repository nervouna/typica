import { Hono, type MiddlewareHandler } from "hono";
import { z } from "zod";
import {
  requireAuth,
  requireScopes,
  type AppEnv,
} from "../auth/index";
import { parseJsonBody } from "../lib/http";

const putConfigSchema = z.object({
  value: z.unknown(),
  base_revision: z.number().int().min(1).optional(),
});

type ConfigRow = {
  key: string;
  value_json: string;
  revision: number;
  updated_at: number;
};

export const configRoutes = new Hono<AppEnv>();

const rejectFolderScopedToken: MiddlewareHandler<AppEnv> = async (c, next) => {
  const auth = c.get("auth");
  if (auth.folderScope !== null) {
    return c.json(
      { error: "Forbidden", message: "Folder-scoped tokens cannot access global config" },
      403,
    );
  }
  await next();
};

configRoutes.get(
  "/:key",
  requireAuth(),
  requireScopes("items:read"),
  rejectFolderScopedToken,
  async (c) => {
    const key = c.req.param("key").trim();
    if (!key || key.length > 128) {
      return c.json({ error: "Invalid config key" }, 400);
    }

    const row = await c.env.DB.prepare(
      "SELECT key, value_json, revision, updated_at FROM config_entries WHERE key = ?",
    )
      .bind(key)
      .first<ConfigRow>();

    if (!row) {
      return c.json({ error: "Config entry not found" }, 404);
    }

    let parsedValue: unknown = null;
    try {
      parsedValue = JSON.parse(row.value_json);
    } catch {
      parsedValue = row.value_json;
    }

    return c.json({
      key: row.key,
      value: parsedValue,
      revision: row.revision,
      updated_at: row.updated_at,
    });
  },
);

configRoutes.put(
  "/:key",
  requireAuth(),
  requireScopes("items:write"),
  rejectFolderScopedToken,
  async (c) => {
    const key = c.req.param("key").trim();
    if (!key || key.length > 128) {
      return c.json({ error: "Invalid config key" }, 400);
    }

    const bodyResult = await parseJsonBody(c, putConfigSchema);
    if (!bodyResult.ok) {
      return bodyResult.response;
    }
    if (bodyResult.data.value === undefined) {
      return c.json({ error: "Config value is required" }, 400);
    }

    const valueJson = JSON.stringify(bodyResult.data.value);
    const updatedAt = Date.now();
    const existing = await c.env.DB.prepare(
      "SELECT key, value_json, revision, updated_at FROM config_entries WHERE key = ?",
    )
      .bind(key)
      .first<ConfigRow>();

    if (!existing) {
      if (bodyResult.data.base_revision !== undefined) {
        return c.json({ error: "Config entry not found for base_revision" }, 409);
      }
      const inserted = await c.env.DB.prepare(
        "INSERT INTO config_entries (key, value_json, revision, updated_at) VALUES (?, ?, 1, ?) ON CONFLICT(key) DO NOTHING",
      )
        .bind(key, valueJson, updatedAt)
        .run();
      if (inserted.meta.changes !== 1) {
        return c.json({ error: "Config revision conflict" }, 409);
      }
      return c.json({
        key,
        value: bodyResult.data.value,
        revision: 1,
        updated_at: updatedAt,
      });
    }

    if (
      bodyResult.data.base_revision !== undefined &&
      existing.revision !== bodyResult.data.base_revision
    ) {
      return c.json(
        {
          error: "Config revision conflict",
          current_revision: existing.revision,
          base_revision: bodyResult.data.base_revision,
        },
        409,
      );
    }

    const nextRevision = existing.revision + 1;
    const updated = await c.env.DB.prepare(
      "UPDATE config_entries SET value_json = ?, revision = ?, updated_at = ? WHERE key = ? AND revision = ?",
    )
      .bind(valueJson, nextRevision, updatedAt, key, existing.revision)
      .run();

    if (updated.meta.changes !== 1) {
      return c.json({ error: "Config revision conflict" }, 409);
    }

    return c.json({
      key,
      value: bodyResult.data.value,
      revision: nextRevision,
      updated_at: updatedAt,
    });
  },
);
