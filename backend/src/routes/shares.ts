import { Hono } from "hono";
import { z } from "zod";
import {
  generateRandomBytes,
  hashPassword,
  isFolderAllowed,
  requireAuth,
  requireFolderAccess,
  requireScopes,
  toBase64Url,
  verifyPassword,
  type AppEnv,
} from "../auth/index";
import {
  blobR2Key,
  isTruthyQuery,
  parseJsonBody,
  parseJsonObject,
} from "../lib/http";

const SLUG_REGEX = /^[A-Za-z0-9_-]{4,64}$/;

const createShareSchema = z.object({
  item_id: z.string().trim().min(1).max(128),
  slug: z.string().trim().regex(SLUG_REGEX, "Invalid share slug").optional(),
  password: z.string().min(1).max(1024).nullable().optional(),
  expires_in_seconds: z.number().int().min(1).max(315_360_000).optional(),
  expires_at: z.number().int().positive().optional(),
  allow_download: z.union([z.boolean(), z.literal(0), z.literal(1)]).default(true),
});

type ShareItemRow = {
  slug: string;
  item_id: string;
  password_hash: string | null;
  expires_at: number | null;
  allow_download: number;
  created_at: number;
  revoked_at: number | null;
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
  revision: number;
  item_created_at: number;
  item_updated_at: number;
  item_deleted_at: number | null;
};

function extractSharePassword(c: {
  req: { header: (name: string) => string | undefined; query: (name: string) => string | undefined };
}): string | null {
  const headerPassword = c.req.header("X-Share-Password");
  if (headerPassword !== undefined && headerPassword.length > 0) {
    return headerPassword;
  }
  const authHeader = c.req.header("Authorization");
  if (authHeader) {
    const basicMatch = /^Basic\s+(\S+)$/i.exec(authHeader.trim());
    if (basicMatch) {
      try {
        const decoded = atob(basicMatch[1]);
        const colonIdx = decoded.indexOf(":");
        if (colonIdx >= 0) {
          return decoded.slice(colonIdx + 1);
        }
        return decoded;
      } catch {
        return null;
      }
    }
  }
  const queryPassword = c.req.query("password");
  if (queryPassword !== undefined && queryPassword.length > 0) {
    return queryPassword;
  }
  return null;
}

export const shareApiRoutes = new Hono<AppEnv>();

shareApiRoutes.get(
  "/",
  requireAuth(),
  requireScopes("items:read"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const itemId = c.req.query("item_id")?.trim();

    const conditions: string[] = [];
    const bindings: string[] = [];

    if (itemId) {
      conditions.push("s.item_id = ?");
      bindings.push(itemId);
    }
    if (auth.folderScope !== null) {
      if (auth.folderScope.length === 0) {
        return c.json({ shares: [] });
      }
      const placeholders = auth.folderScope.map(() => "?").join(", ");
      conditions.push(`i.folder_id IN (${placeholders})`);
      bindings.push(...auth.folderScope);
    }

    const whereClause = conditions.length > 0 ? `WHERE ${conditions.join(" AND ")}` : "";
    const rows = await c.env.DB.prepare(
      `SELECT s.slug, s.item_id, s.password_hash, s.expires_at, s.allow_download, s.created_at, s.revoked_at FROM public_shares s JOIN items i ON i.id = s.item_id ${whereClause} ORDER BY s.created_at DESC`,
    )
      .bind(...bindings)
      .all<{
        slug: string;
        item_id: string;
        password_hash: string | null;
        expires_at: number | null;
        allow_download: number;
        created_at: number;
        revoked_at: number | null;
      }>();

    return c.json({
      shares: rows.results.map((row) => ({
        slug: row.slug,
        item_id: row.item_id,
        has_password: row.password_hash !== null,
        expires_at: row.expires_at,
        allow_download: row.allow_download === 1,
        created_at: row.created_at,
        revoked_at: row.revoked_at,
        share_url: `/s/${row.slug}`,
      })),
    });
  },
);

shareApiRoutes.post("/", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const bodyResult = await parseJsonBody(c, createShareSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const input = bodyResult.data;

  if (input.expires_in_seconds !== undefined && input.expires_at !== undefined) {
    return c.json(
      { error: "Provide either expires_in_seconds or expires_at, not both" },
      400,
    );
  }

  const item = await c.env.DB.prepare(
    "SELECT id, folder_id, encryption_mode, deleted_at FROM items WHERE id = ?",
  )
    .bind(input.item_id)
    .first<{
      id: string;
      folder_id: string | null;
      encryption_mode: string;
      deleted_at: number | null;
    }>();

  if (!item || item.deleted_at !== null) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, item.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }
  if (item.encryption_mode === "e2ee_v1") {
    return c.json(
      { error: "Forbidden", message: "Encrypted vault items cannot be publicly shared" },
      403,
    );
  }

  const now = Date.now();
  let expiresAt: number | null = null;
  if (input.expires_in_seconds !== undefined) {
    expiresAt = now + input.expires_in_seconds * 1000;
  } else if (input.expires_at !== undefined) {
    if (input.expires_at <= now) {
      return c.json({ error: "expires_at must be in the future" }, 400);
    }
    expiresAt = input.expires_at;
  }

  const slug = input.slug ?? toBase64Url(generateRandomBytes(9));
  const passwordHash = input.password ? await hashPassword(input.password) : null;
  const allowDownload = input.allow_download === true || input.allow_download === 1 ? 1 : 0;

  const res = await c.env.DB.prepare(
    "INSERT INTO public_shares (slug, item_id, password_hash, expires_at, allow_download, created_at, revoked_at) VALUES (?, ?, ?, ?, ?, ?, NULL) ON CONFLICT(slug) DO NOTHING",
  )
    .bind(slug, item.id, passwordHash, expiresAt, allowDownload, now)
    .run();

  if (res.meta.changes !== 1) {
    return c.json({ error: "Share slug already exists" }, 409);
  }

  return c.json(
    {
      slug,
      item_id: item.id,
      has_password: passwordHash !== null,
      expires_at: expiresAt,
      allow_download: allowDownload === 1,
      created_at: now,
      revoked_at: null,
      share_url: `/s/${slug}`,
    },
    201,
  );
});

shareApiRoutes.delete("/:slug", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const slug = c.req.param("slug").trim();
  if (!slug) {
    return c.json({ error: "Share slug is required" }, 400);
  }

  const existing = await c.env.DB.prepare(
    "SELECT s.slug, s.revoked_at, i.folder_id FROM public_shares s JOIN items i ON i.id = s.item_id WHERE s.slug = ?",
  )
    .bind(slug)
    .first<{ slug: string; revoked_at: number | null; folder_id: string | null }>();

  if (!existing) {
    return c.json({ error: "Share not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const now = Date.now();
  const revokedAt = existing.revoked_at ?? now;
  if (existing.revoked_at === null) {
    await c.env.DB.prepare("UPDATE public_shares SET revoked_at = ? WHERE slug = ?")
      .bind(revokedAt, slug)
      .run();
  }

  return c.json({ ok: true, slug, revoked_at: revokedAt });
});

export const publicShareRoutes = new Hono<AppEnv>();

publicShareRoutes.get("/:slug", async (c) => {
  const slug = c.req.param("slug").trim();
  if (!slug) {
    return c.json({ error: "Share not found" }, 404);
  }

  const row = await c.env.DB.prepare(
    "SELECT s.slug, s.item_id, s.password_hash, s.expires_at, s.allow_download, s.created_at, s.revoked_at, i.folder_id, i.kind, i.mime_type, i.title, i.content_inline, i.blob_sha256, i.byte_size, i.metadata_json, i.extracted_text, i.encryption_mode, i.revision, i.created_at AS item_created_at, i.updated_at AS item_updated_at, i.deleted_at AS item_deleted_at FROM public_shares s JOIN items i ON i.id = s.item_id WHERE s.slug = ?",
  )
    .bind(slug)
    .first<ShareItemRow>();

  if (!row) {
    return c.json({ error: "Share not found" }, 404);
  }
  if (row.revoked_at !== null) {
    return c.json({ error: "Share has been revoked" }, 410);
  }
  if (row.expires_at !== null && row.expires_at <= Date.now()) {
    return c.json({ error: "Share has expired" }, 410);
  }
  if (row.item_deleted_at !== null) {
    return c.json({ error: "Shared item not found" }, 404);
  }
  if (row.encryption_mode === "e2ee_v1") {
    return c.json(
      { error: "Forbidden", message: "Encrypted vault items cannot be publicly shared" },
      403,
    );
  }

  if (row.password_hash !== null) {
    const providedPassword = extractSharePassword(c);
    if (providedPassword === null) {
      c.header("WWW-Authenticate", 'Basic realm="Typica Share"');
      return c.json({ error: "Share password required" }, 401);
    }
    const valid = await verifyPassword(providedPassword, row.password_hash);
    if (!valid) {
      return c.json({ error: "Invalid share password" }, 403);
    }
  }

  const wantDownload = isTruthyQuery(c.req.query("download")) || isTruthyQuery(c.req.query("raw"));
  if (wantDownload) {
    if (row.allow_download !== 1) {
      return c.json({ error: "Download not permitted for this share" }, 403);
    }
    if (row.blob_sha256) {
      const obj = await c.env.BLOBS.get(blobR2Key(row.blob_sha256));
      if (!obj) {
        return c.json({ error: "Shared blob not found" }, 404);
      }
      const headers = new Headers();
      headers.set("Content-Type", row.mime_type);
      headers.set("Content-Length", String(obj.size));
      return new Response(obj.body, { status: 200, headers });
    }
    return new Response(row.content_inline ?? "", {
      status: 200,
      headers: { "Content-Type": row.mime_type },
    });
  }

  return c.json({
    slug: row.slug,
    allow_download: row.allow_download === 1,
    expires_at: row.expires_at,
    item: {
      id: row.item_id,
      kind: row.kind,
      mime_type: row.mime_type,
      title: row.title,
      content_inline: row.content_inline,
      blob_sha256: row.blob_sha256,
      byte_size: row.byte_size,
      metadata: parseJsonObject(row.metadata_json),
      extracted_text: row.extracted_text,
      revision: row.revision,
      created_at: row.item_created_at,
      updated_at: row.item_updated_at,
    },
  });
});
