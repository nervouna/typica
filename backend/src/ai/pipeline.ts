import { buildFtsSyncStatements } from "../lib/fts";
import { blobR2Key, parseJsonObject } from "../lib/http";
import { createCloudflareAiProviders, type AiProviders } from "./providers";

export type AiQueueMessage = {
  itemId: string;
  revision?: number;
  trigger?: string;
};

export type AiPolicyResult = {
  enabled: boolean;
  reason?: string;
};

type ItemPipelineRow = {
  id: string;
  folder_id: string | null;
  kind: string;
  mime_type: string;
  title: string;
  content_inline: string | null;
  blob_sha256: string | null;
  metadata_json: string;
  extracted_text: string | null;
  encryption_mode: string;
  ai_index_status: string;
  revision: number;
  deleted_at: number | null;
};

const TEXT_KINDS = new Set(["markdown", "plaintext", "html", "json", "jsonl", "xml", "link"]);
const MAX_CHUNK_CHARS = 1500;
const CHUNK_OVERLAP_CHARS = 200;
const MAX_CHUNKS_PER_ITEM = 32;
const MAX_R2_TEXT_BYTES = 512 * 1024;

function isGlobalAiEnabledValue(valueJson: string): boolean {
  try {
    const parsed: unknown = JSON.parse(valueJson);
    if (typeof parsed === "boolean") {
      return parsed;
    }
    if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
      const enabled = (parsed as Record<string, unknown>).enabled;
      if (typeof enabled === "boolean") {
        return enabled;
      }
    }
  } catch {
    return true;
  }
  return true;
}

export async function isAiIndexingEnabled(
  db: D1Database,
  folderId: string | null,
): Promise<AiPolicyResult> {
  const globalRow = await db
    .prepare("SELECT value_json FROM config_entries WHERE key = ?")
    .bind("ai.global_enabled")
    .first<{ value_json: string }>();

  if (globalRow && !isGlobalAiEnabledValue(globalRow.value_json)) {
    return { enabled: false, reason: "global_disabled" };
  }

  let currentFolderId = folderId;
  const visited = new Set<string>();
  for (let depth = 0; depth < 128 && currentFolderId !== null; depth += 1) {
    if (visited.has(currentFolderId)) {
      break;
    }
    visited.add(currentFolderId);

    const folder = await db
      .prepare(
        "SELECT id, parent_id, is_vault, ai_index_policy, deleted_at FROM folders WHERE id = ?",
      )
      .bind(currentFolderId)
      .first<{
        id: string;
        parent_id: string | null;
        is_vault: number;
        ai_index_policy: string;
        deleted_at: number | null;
      }>();

    if (!folder || folder.deleted_at !== null) {
      break;
    }
    if (folder.is_vault === 1) {
      return { enabled: false, reason: "vault_folder" };
    }
    if (folder.ai_index_policy === "disabled") {
      return { enabled: false, reason: "folder_disabled" };
    }
    if (folder.ai_index_policy === "enabled") {
      return { enabled: true };
    }
    currentFolderId = folder.parent_id;
  }

  return { enabled: true };
}

function decodeHtmlEntities(text: string): string {
  return text
    .replace(/&nbsp;/gi, " ")
    .replace(/&amp;/gi, "&")
    .replace(/&lt;/gi, "<")
    .replace(/&gt;/gi, ">")
    .replace(/&quot;/gi, '"')
    .replace(/&#39;|&apos;/gi, "'");
}

export function extractReadableLinkContent(html: string): { title: string | null; text: string } {
  const titleMatch = /<title[^>]*>([\s\S]*?)<\/title>/i.exec(html);
  const rawTitle = titleMatch ? decodeHtmlEntities(titleMatch[1].replace(/\s+/g, " ").trim()) : null;

  const cleaned = html
    .replace(/<!--[\s\S]*?-->/g, " ")
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, " ")
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, " ")
    .replace(/<noscript\b[^>]*>[\s\S]*?<\/noscript>/gi, " ")
    .replace(/<svg\b[^>]*>[\s\S]*?<\/svg>/gi, " ")
    .replace(/<\/?(?:p|div|section|article|main|header|footer|li|h[1-6]|tr|br|hr)\b[^>]*>/gi, "\n")
    .replace(/<[^>]+>/g, " ");

  const lines = decodeHtmlEntities(cleaned)
    .split(/\r?\n/)
    .map((line) => line.replace(/[ \t]+/g, " ").trim())
    .filter((line) => line.length > 0);

  return {
    title: rawTitle && rawTitle.length > 0 ? rawTitle : null,
    text: lines.join("\n"),
  };
}

export function chunkText(
  text: string,
  maxChars = MAX_CHUNK_CHARS,
  overlapChars = CHUNK_OVERLAP_CHARS,
): string[] {
  const normalized = text.trim();
  if (normalized.length === 0) {
    return [];
  }
  if (normalized.length <= maxChars) {
    return [normalized];
  }

  const chunks: string[] = [];
  const step = Math.max(1, maxChars - overlapChars);
  let offset = 0;
  while (offset < normalized.length && chunks.length < MAX_CHUNKS_PER_ITEM) {
    const end = Math.min(normalized.length, offset + maxChars);
    const slice = normalized.slice(offset, end).trim();
    if (slice.length > 0) {
      chunks.push(slice);
    }
    if (end >= normalized.length) {
      break;
    }
    offset += step;
  }
  return chunks;
}

function extractLinkUrl(item: ItemPipelineRow, metadata: Record<string, unknown>): string | null {
  if (typeof metadata.url === "string" && metadata.url.trim().length > 0) {
    return metadata.url.trim();
  }
  if (item.content_inline) {
    const trimmed = item.content_inline.trim();
    if (/^https?:\/\//i.test(trimmed)) {
      return trimmed.split(/\s+/, 1)[0] ?? null;
    }
    if (trimmed.startsWith("{")) {
      try {
        const parsed = JSON.parse(trimmed) as Record<string, unknown>;
        if (typeof parsed.url === "string" && parsed.url.trim().length > 0) {
          return parsed.url.trim();
        }
      } catch {
        return null;
      }
    }
  }
  return null;
}

async function resolveInlineOrBlobText(
  env: Cloudflare.Env,
  item: ItemPipelineRow,
): Promise<string> {
  if (item.content_inline !== null) {
    return item.content_inline;
  }
  if (item.blob_sha256 !== null && TEXT_KINDS.has(item.kind)) {
    const obj = await env.BLOBS.get(blobR2Key(item.blob_sha256));
    if (obj && obj.size <= MAX_R2_TEXT_BYTES) {
      return await obj.text();
    }
  }
  return "";
}

export async function enqueueAiReindex(
  env: Cloudflare.Env,
  item: {
    id: string;
    folder_id: string | null;
    encryption_mode: string;
    revision: number;
    deleted_at: number | null;
  },
  trigger = "write",
): Promise<{ queued: boolean; reason?: string }> {
  if (item.encryption_mode !== "none") {
    return { queued: false, reason: "e2ee_excluded" };
  }
  if (item.deleted_at !== null) {
    return { queued: false, reason: "deleted" };
  }
  const policy = await isAiIndexingEnabled(env.DB, item.folder_id);
  if (!policy.enabled) {
    return { queued: false, reason: policy.reason };
  }
  if (!env.AI_QUEUE) {
    return { queued: false, reason: "queue_unavailable" };
  }
  try {
    await env.AI_QUEUE.send({
      itemId: item.id,
      revision: item.revision,
      trigger,
    } satisfies AiQueueMessage);
    return { queued: true };
  } catch {
    return { queued: false, reason: "queue_error" };
  }
}

export async function processAiQueueItem(
  itemId: string,
  env: Cloudflare.Env,
  providers: AiProviders,
): Promise<void> {
  const item = await env.DB.prepare(
    "SELECT id, folder_id, kind, mime_type, title, content_inline, blob_sha256, metadata_json, extracted_text, encryption_mode, ai_index_status, revision, deleted_at FROM items WHERE id = ?",
  )
    .bind(itemId)
    .first<ItemPipelineRow>();

  if (!item) {
    return;
  }

  if (item.encryption_mode !== "none") {
    if (item.ai_index_status !== "disabled") {
      await env.DB.prepare(
        "UPDATE items SET ai_index_status = 'disabled' WHERE id = ? AND revision = ? AND encryption_mode != 'none'",
      )
        .bind(item.id, item.revision)
        .run();
    }
    return;
  }

  if (item.deleted_at !== null) {
    return;
  }

  const policy = await isAiIndexingEnabled(env.DB, item.folder_id);
  if (!policy.enabled) {
    if (item.ai_index_status !== "disabled") {
      await env.DB.prepare(
        "UPDATE items SET ai_index_status = 'disabled' WHERE id = ? AND revision = ? AND deleted_at IS NULL",
      )
        .bind(item.id, item.revision)
        .run();
    }
    return;
  }

  const metadata = parseJsonObject(item.metadata_json);
  let nextExtractedText = item.extracted_text;
  let extractionChanged = false;

  try {
    if (item.kind === "link") {
      const linkUrl = extractLinkUrl(item, metadata);
      if (linkUrl) {
        const snapshot = await providers.fetchLinkSnapshot(linkUrl);
        const snapshotKey = `snapshots/${item.id}/${item.revision}.html`;
        await env.BLOBS.put(snapshotKey, snapshot.html, {
          httpMetadata: { contentType: snapshot.contentType ?? "text/html; charset=utf-8" },
        });
        const readable = extractReadableLinkContent(snapshot.html);
        metadata.snapshot_r2_key = snapshotKey;
        metadata.final_url = snapshot.finalUrl;
        if (readable.title) {
          metadata.extracted_title = readable.title;
        }
        const combinedExtracted = [readable.title, readable.text]
          .filter((part): part is string => Boolean(part && part.trim().length > 0))
          .join("\n\n");
        if (combinedExtracted.length > 0) {
          nextExtractedText = combinedExtracted;
          extractionChanged = true;
        }
      }
    } else if (item.kind === "audio" && item.blob_sha256) {
      const blobObj = await env.BLOBS.get(blobR2Key(item.blob_sha256));
      if (!blobObj) {
        throw new Error("Audio blob missing from R2");
      }
      const bytes = await blobObj.arrayBuffer();
      const transcript = await providers.transcribeAudio(bytes, item.mime_type);
      if (transcript.length > 0) {
        nextExtractedText = transcript;
        extractionChanged = true;
      }
    } else if (item.kind === "image" && item.blob_sha256) {
      const blobObj = await env.BLOBS.get(blobR2Key(item.blob_sha256));
      if (!blobObj) {
        throw new Error("Image blob missing from R2");
      }
      const bytes = await blobObj.arrayBuffer();
      const description = await providers.describeImage(bytes, item.mime_type);
      if (description.length > 0) {
        nextExtractedText = description;
        extractionChanged = true;
      }
    }

    const bodyText = await resolveInlineOrBlobText(env, item);
    const fullText = [item.title, bodyText, nextExtractedText ?? ""]
      .map((s) => s.trim())
      .filter((s) => s.length > 0)
      .join("\n\n");

    const chunks = chunkText(fullText);
    const prevChunkCount =
      typeof metadata.ai_chunk_count === "number" && Number.isInteger(metadata.ai_chunk_count)
        ? metadata.ai_chunk_count
        : 0;

    let vectorsToUpsert: VectorizeVector[] = [];
    if (chunks.length > 0) {
      const embeddings = await providers.embedTexts(chunks);
      if (embeddings.length !== chunks.length) {
        throw new Error("Embedding count mismatch");
      }
      vectorsToUpsert = chunks.map((_, idx) => ({
        id: `${item.id}#${idx}`,
        values: embeddings[idx],
        metadata: {
          item_id: item.id,
          kind: item.kind,
          folder_id: item.folder_id ?? "",
          chunk_index: idx,
        },
      }));
    }

    const staleIds: string[] = [];
    if (prevChunkCount > chunks.length) {
      for (let i = chunks.length; i < prevChunkCount; i += 1) {
        staleIds.push(`${item.id}#${i}`);
      }
    }

    const successMetadataJson = JSON.stringify({
      ...metadata,
      ai_chunk_count: chunks.length,
    });

    const updateResult = await env.DB.prepare(
      "UPDATE items SET extracted_text = ?, metadata_json = ?, ai_index_status = 'indexed' WHERE id = ? AND revision = ? AND encryption_mode = 'none' AND deleted_at IS NULL",
    )
      .bind(nextExtractedText, successMetadataJson, item.id, item.revision)
      .run();

    if ((updateResult.meta.changes ?? 0) === 0) {
      return;
    }

    if (vectorsToUpsert.length > 0) {
      await providers.upsertVectors(vectorsToUpsert);
    }
    if (staleIds.length > 0) {
      await providers.deleteVectors(staleIds);
    }

    const latest = await env.DB.prepare(
      "SELECT id, title, content_inline, extracted_text, encryption_mode, deleted_at, revision FROM items WHERE id = ?",
    )
      .bind(item.id)
      .first<
        Pick<
          ItemPipelineRow,
          "id" | "title" | "content_inline" | "extracted_text" | "encryption_mode" | "deleted_at" | "revision"
        >
      >();

    if (
      !latest ||
      latest.revision !== item.revision ||
      latest.encryption_mode !== "none" ||
      latest.deleted_at !== null
    ) {
      return;
    }

    const ftsStatements = await buildFtsSyncStatements(env.DB, {
      id: latest.id,
      title: latest.title,
      content_inline: latest.content_inline,
      extracted_text: latest.extracted_text,
      encryption_mode: latest.encryption_mode,
      deleted_at: latest.deleted_at,
    });
    await env.DB.batch(ftsStatements);
  } catch {
    const nextMetadataJson = JSON.stringify(metadata);
    const failResult = await env.DB.prepare(
      "UPDATE items SET extracted_text = ?, metadata_json = ?, ai_index_status = 'failed' WHERE id = ? AND revision = ? AND encryption_mode = 'none' AND deleted_at IS NULL",
    )
      .bind(nextExtractedText, nextMetadataJson, item.id, item.revision)
      .run();

    if ((failResult.meta.changes ?? 0) > 0 && extractionChanged) {
      const ftsStatements = await buildFtsSyncStatements(env.DB, {
        id: item.id,
        title: item.title,
        content_inline: item.content_inline,
        extracted_text: nextExtractedText,
        encryption_mode: item.encryption_mode,
        deleted_at: item.deleted_at,
      });
      await env.DB.batch(ftsStatements);
    }
  }
}

export async function processAiQueueBatch(
  batch: MessageBatch<unknown>,
  env: Cloudflare.Env,
  providerOverrides?: Partial<AiProviders>,
): Promise<void> {
  const providers = createCloudflareAiProviders(env, providerOverrides);
  for (const message of batch.messages) {
    const body = message.body;
    const itemId =
      body !== null &&
      typeof body === "object" &&
      !Array.isArray(body) &&
      typeof (body as Record<string, unknown>).itemId === "string"
        ? ((body as Record<string, unknown>).itemId as string).trim()
        : "";
    if (itemId.length > 0) {
      await processAiQueueItem(itemId, env, providers);
    }
    message.ack();
  }
}
