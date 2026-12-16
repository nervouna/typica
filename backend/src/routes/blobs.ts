import { Hono } from "hono";
import { z } from "zod";
import {
  bytesToHex,
  requireAuth,
  requireFolderAccess,
  requireScopes,
  type AppEnv,
  type AuthContext,
} from "../auth/index";
import { blobR2Key, isValidSha256, parseJsonBody } from "../lib/http";

const presignSchema = z.object({
  sha256: z.string().trim(),
  mime_type: z.string().trim().min(1).max(256).default("application/octet-stream"),
  byte_size: z.number().int().min(0),
  is_encrypted: z.union([z.boolean(), z.literal(0), z.literal(1)]).default(false),
});

const commitSchema = z.object({
  sha256: z.string().trim(),
  mime_type: z.string().trim().min(1).max(256).default("application/octet-stream"),
  byte_size: z.number().int().min(0).optional(),
  is_encrypted: z.union([z.boolean(), z.literal(0), z.literal(1)]).default(false),
  thumb_r2_key: z.string().trim().min(1).max(512).nullable().optional(),
});

type BlobRow = {
  sha256: string;
  r2_key: string;
  mime_type: string;
  byte_size: number;
  is_encrypted: number;
  thumb_r2_key: string | null;
  created_at: number;
};

function serializeBlob(row: BlobRow) {
  return {
    sha256: row.sha256,
    r2_key: row.r2_key,
    mime_type: row.mime_type,
    byte_size: row.byte_size,
    is_encrypted: row.is_encrypted === 1,
    thumb_r2_key: row.thumb_r2_key,
    created_at: row.created_at,
  };
}

export type ParsedRange =
  | { ok: true; start: number; end: number }
  | { ok: false };

export function parseHttpByteRange(rangeHeader: string, totalSize: number): ParsedRange {
  if (totalSize <= 0) {
    return { ok: false };
  }
  const match = /^bytes=(.+)$/i.exec(rangeHeader.trim());
  if (!match) {
    return { ok: false };
  }
  const spec = match[1].trim();
  if (spec.includes(",") || !spec.includes("-")) {
    return { ok: false };
  }

  const dashIndex = spec.indexOf("-");
  const startPart = spec.slice(0, dashIndex).trim();
  const endPart = spec.slice(dashIndex + 1).trim();

  if (startPart === "" && endPart === "") {
    return { ok: false };
  }

  if (startPart === "") {
    if (!/^\d+$/.test(endPart)) {
      return { ok: false };
    }
    const suffixLength = Number(endPart);
    if (!Number.isSafeInteger(suffixLength) || suffixLength <= 0) {
      return { ok: false };
    }
    const start = Math.max(0, totalSize - suffixLength);
    return { ok: true, start, end: totalSize - 1 };
  }

  if (!/^\d+$/.test(startPart)) {
    return { ok: false };
  }
  const start = Number(startPart);
  if (!Number.isSafeInteger(start) || start < 0 || start >= totalSize) {
    return { ok: false };
  }

  if (endPart === "") {
    return { ok: true, start, end: totalSize - 1 };
  }

  if (!/^\d+$/.test(endPart)) {
    return { ok: false };
  }
  const rawEnd = Number(endPart);
  if (!Number.isSafeInteger(rawEnd) || rawEnd < start) {
    return { ok: false };
  }
  const end = Math.min(rawEnd, totalSize - 1);
  return { ok: true, start, end };
}

export async function isBlobAccessibleForAuth(
  db: D1Database,
  auth: AuthContext,
  sha256: string,
): Promise<boolean> {
  if (auth.folderScope === null) {
    return true;
  }
  const grant = await db
    .prepare("SELECT 1 AS ok FROM blob_grants WHERE sha256 = ? AND token_id = ?")
    .bind(sha256, auth.tokenId)
    .first<{ ok: number }>();
  if (grant) {
    return true;
  }
  if (auth.folderScope.length === 0) {
    return false;
  }
  const refs = await db
    .prepare(
      "SELECT folder_id FROM items WHERE blob_sha256 = ? UNION SELECT i.folder_id AS folder_id FROM item_revisions r JOIN items i ON i.id = r.item_id WHERE r.blob_sha256 = ?",
    )
    .bind(sha256, sha256)
    .all<{ folder_id: string | null }>();
  return refs.results.some(
    (row) => row.folder_id !== null && auth.folderScope!.includes(row.folder_id),
  );
}

async function grantBlobAccess(db: D1Database, sha256: string, tokenId: string): Promise<void> {
  await db
    .prepare("INSERT OR IGNORE INTO blob_grants (sha256, token_id, created_at) VALUES (?, ?, ?)")
    .bind(sha256, tokenId, Date.now())
    .run();
}

export const blobRoutes = new Hono<AppEnv>();

blobRoutes.post(
  "/presign",
  requireAuth(),
  requireScopes("items:write"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const bodyResult = await parseJsonBody(c, presignSchema);
    if (!bodyResult.ok) {
      return bodyResult.response;
    }
    const { sha256, mime_type, byte_size } = bodyResult.data;
    if (!isValidSha256(sha256)) {
      return c.json({ error: "sha256 must be 64-character lowercase hex" }, 400);
    }

    const r2Key = blobR2Key(sha256);
    const existing = await c.env.DB.prepare(
      "SELECT sha256, r2_key, mime_type, byte_size, is_encrypted, thumb_r2_key, created_at FROM blobs WHERE sha256 = ?",
    )
      .bind(sha256)
      .first<BlobRow>();

    if (existing) {
      const r2Head = await c.env.BLOBS.head(existing.r2_key);
      if (r2Head && (await isBlobAccessibleForAuth(c.env.DB, auth, sha256))) {
        return c.json({
          exists: true,
          deduplicated: true,
          sha256,
          r2_key: existing.r2_key,
          upload_method: null,
          upload_url: null,
          commit_url: "/v1/blobs/commit",
          blob: serializeBlob(existing),
        });
      }
    }

    return c.json({
      exists: false,
      deduplicated: false,
      sha256,
      r2_key: r2Key,
      mime_type,
      byte_size,
      upload_method: "PUT",
      upload_url: `/v1/blobs/upload/${sha256}`,
      commit_url: "/v1/blobs/commit",
    });
  },
);

blobRoutes.put(
  "/upload/:sha256",
  requireAuth(),
  requireScopes("items:write"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const sha256 = c.req.param("sha256").trim();
    if (!isValidSha256(sha256)) {
      return c.json({ error: "sha256 must be 64-character lowercase hex" }, 400);
    }

    const payloadBuffer = await c.req.arrayBuffer();
    const digestBuffer = await crypto.subtle.digest("SHA-256", payloadBuffer);
    const actualSha256 = bytesToHex(new Uint8Array(digestBuffer));

    if (actualSha256 !== sha256) {
      return c.json(
        {
          error: "SHA-256 mismatch",
          expected: sha256,
          actual: actualSha256,
        },
        422,
      );
    }

    const r2Key = blobR2Key(sha256);
    const contentType = c.req.header("Content-Type")?.trim() || "application/octet-stream";
    const existingHead = await c.env.BLOBS.head(r2Key);
    if (existingHead) {
      await grantBlobAccess(c.env.DB, sha256, auth.tokenId);
      return c.json({
        sha256,
        r2_key: r2Key,
        byte_size: existingHead.size,
        mime_type: contentType,
        deduplicated: true,
      });
    }

    await c.env.BLOBS.put(r2Key, payloadBuffer, {
      httpMetadata: { contentType },
      customMetadata: { sha256 },
    });
    await grantBlobAccess(c.env.DB, sha256, auth.tokenId);

    return c.json(
      {
        sha256,
        r2_key: r2Key,
        byte_size: payloadBuffer.byteLength,
        mime_type: contentType,
        deduplicated: false,
      },
      201,
    );
  },
);

blobRoutes.post(
  "/commit",
  requireAuth(),
  requireScopes("items:write"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const bodyResult = await parseJsonBody(c, commitSchema);
    if (!bodyResult.ok) {
      return bodyResult.response;
    }
    const { sha256, mime_type, byte_size, is_encrypted, thumb_r2_key } = bodyResult.data;
    if (!isValidSha256(sha256)) {
      return c.json({ error: "sha256 must be 64-character lowercase hex" }, 400);
    }

    if (!(await isBlobAccessibleForAuth(c.env.DB, auth, sha256))) {
      return c.json({ error: "Forbidden", message: "Blob access denied" }, 403);
    }

    const r2Key = blobR2Key(sha256);
    const r2Head = await c.env.BLOBS.head(r2Key);
    if (!r2Head) {
      return c.json({ error: "Uploaded blob object not found in R2" }, 404);
    }

    if (byte_size !== undefined && r2Head.size !== byte_size) {
      return c.json(
        {
          error: "Blob byte_size mismatch",
          expected: byte_size,
          actual: r2Head.size,
        },
        422,
      );
    }

    const existing = await c.env.DB.prepare(
      "SELECT sha256, r2_key, mime_type, byte_size, is_encrypted, thumb_r2_key, created_at FROM blobs WHERE sha256 = ?",
    )
      .bind(sha256)
      .first<BlobRow>();

    if (existing) {
      return c.json({
        ...serializeBlob(existing),
        deduplicated: true,
      });
    }

    const createdAt = Date.now();
    const isEncryptedInt = is_encrypted === true || is_encrypted === 1 ? 1 : 0;

    await c.env.DB.prepare(
      "INSERT INTO blobs (sha256, r2_key, mime_type, byte_size, is_encrypted, thumb_r2_key, created_at) VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT(sha256) DO NOTHING",
    )
      .bind(
        sha256,
        r2Key,
        mime_type,
        r2Head.size,
        isEncryptedInt,
        thumb_r2_key ?? null,
        createdAt,
      )
      .run();

    const committed = await c.env.DB.prepare(
      "SELECT sha256, r2_key, mime_type, byte_size, is_encrypted, thumb_r2_key, created_at FROM blobs WHERE sha256 = ?",
    )
      .bind(sha256)
      .first<BlobRow>();

    return c.json(
      {
        ...serializeBlob(committed!),
        deduplicated: false,
      },
      201,
    );
  },
);

blobRoutes.get(
  "/:sha256",
  requireAuth(),
  requireScopes("items:read"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const sha256 = c.req.param("sha256").trim();
    if (!isValidSha256(sha256)) {
      return c.json({ error: "sha256 must be 64-character lowercase hex" }, 400);
    }

    if (!(await isBlobAccessibleForAuth(c.env.DB, auth, sha256))) {
      return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
    }

    const blobRow = await c.env.DB.prepare(
      "SELECT sha256, r2_key, mime_type, byte_size, is_encrypted, thumb_r2_key, created_at FROM blobs WHERE sha256 = ?",
    )
      .bind(sha256)
      .first<BlobRow>();

    const r2Key = blobRow?.r2_key ?? blobR2Key(sha256);
    const rangeHeader = c.req.header("Range");

    if (rangeHeader === undefined) {
      const obj = await c.env.BLOBS.get(r2Key);
      if (!obj) {
        return c.json({ error: "Blob not found" }, 404);
      }
      const headers = new Headers();
      headers.set(
        "Content-Type",
        blobRow?.mime_type ?? obj.httpMetadata?.contentType ?? "application/octet-stream",
      );
      headers.set("Content-Length", String(obj.size));
      headers.set("Accept-Ranges", "bytes");
      if (obj.httpEtag) {
        headers.set("ETag", obj.httpEtag);
      }
      return new Response(obj.body, { status: 200, headers });
    }

    const head = await c.env.BLOBS.head(r2Key);
    if (!head) {
      return c.json({ error: "Blob not found" }, 404);
    }

    const parsedRange = parseHttpByteRange(rangeHeader, head.size);
    if (!parsedRange.ok) {
      return new Response(null, {
        status: 416,
        headers: {
          "Content-Range": `bytes */${head.size}`,
          "Accept-Ranges": "bytes",
        },
      });
    }

    const length = parsedRange.end - parsedRange.start + 1;
    const rangedObj = await c.env.BLOBS.get(r2Key, {
      range: { offset: parsedRange.start, length },
    });
    if (!rangedObj) {
      return c.json({ error: "Blob not found" }, 404);
    }

    const headers = new Headers();
    headers.set(
      "Content-Type",
      blobRow?.mime_type ?? rangedObj.httpMetadata?.contentType ?? "application/octet-stream",
    );
    headers.set("Content-Range", `bytes ${parsedRange.start}-${parsedRange.end}/${head.size}`);
    headers.set("Content-Length", String(length));
    headers.set("Accept-Ranges", "bytes");
    if (rangedObj.httpEtag) {
      headers.set("ETag", rangedObj.httpEtag);
    }

    return new Response(rangedObj.body, { status: 206, headers });
  },
);
