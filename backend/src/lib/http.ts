import type { Context } from "hono";
import type { z } from "zod";
import type { AppEnv } from "../auth/index";

export const MAX_INLINE_CONTENT_BYTES = 256 * 1024;
export const SHA256_HEX_REGEX = /^[0-9a-f]{64}$/;
export const ITEM_KINDS = [
  "markdown",
  "plaintext",
  "link",
  "html",
  "json",
  "jsonl",
  "xml",
  "image",
  "audio",
  "video",
  "file",
] as const;

export type ItemKind = (typeof ITEM_KINDS)[number];

export const ENCRYPTION_MODES = ["none", "e2ee_v1"] as const;
export type EncryptionMode = (typeof ENCRYPTION_MODES)[number];

export const AI_INDEX_STATUSES = ["disabled", "pending", "indexed", "failed"] as const;
export type AiIndexStatus = (typeof AI_INDEX_STATUSES)[number];

export const DEFAULT_MIME_BY_KIND: Record<ItemKind, string> = {
  markdown: "text/markdown",
  plaintext: "text/plain",
  link: "application/vnd.typica.link+json",
  html: "text/html",
  json: "application/json",
  jsonl: "application/x-ndjson",
  xml: "application/xml",
  image: "image/png",
  audio: "audio/mpeg",
  video: "video/mp4",
  file: "application/octet-stream",
};

const utf8Encoder = new TextEncoder();

export function utf8ByteLength(text: string): number {
  return utf8Encoder.encode(text).byteLength;
}

export function isValidSha256(value: string): boolean {
  return SHA256_HEX_REGEX.test(value);
}

export function blobR2Key(sha256: string): string {
  return `blobs/${sha256.slice(0, 2)}/${sha256.slice(2, 4)}/${sha256}`;
}

export function isTruthyQuery(value: string | undefined): boolean {
  return value === "true" || value === "1";
}

export function parseJsonObject(raw: string | null): Record<string, unknown> {
  if (!raw) {
    return {};
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    return {};
  }
  return {};
}

export function parseNullableJsonObject(raw: string | null): Record<string, unknown> | null {
  if (!raw) {
    return null;
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    return null;
  }
  return null;
}

export async function parseJsonBody<T>(
  c: Context<AppEnv>,
  schema: z.ZodType<T>,
): Promise<{ ok: true; data: T } | { ok: false; response: Response }> {
  let raw: unknown;
  try {
    raw = await c.req.json();
  } catch {
    return {
      ok: false,
      response: c.json({ error: "Invalid JSON body" }, 400),
    };
  }
  const parsed = schema.safeParse(raw);
  if (!parsed.success) {
    return {
      ok: false,
      response: c.json(
        {
          error: "Validation failed",
          issues: parsed.error.issues.map((issue) => ({
            path: issue.path.join("."),
            message: issue.message,
          })),
        },
        400,
      ),
    };
  }
  return { ok: true, data: parsed.data };
}
