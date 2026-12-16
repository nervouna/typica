import { ulid } from "ulidx";
import { z } from "zod";
import mcpSchema from "../../../specs/mcp-schema.json";
import { enqueueAiReindex } from "../ai/pipeline";
import { hasScope, isFolderAllowed, type AuthContext } from "../auth/index";
import {
  buildFtsSyncStatements,
  buildFtsSyncStatementsFromPlan,
  loadItemTagNames,
  prepareFtsSyncPlan,
} from "../lib/fts";
import {
  DEFAULT_MIME_BY_KIND,
  ITEM_KINDS,
  MAX_INLINE_CONTENT_BYTES,
  blobR2Key,
  parseJsonObject,
  utf8ByteLength,
} from "../lib/http";
import {
  QueryParseError,
  QueryValidationError,
  executeItemQuery,
  itemQuerySchema,
} from "../lib/item-query";
import {
  buildItemLinkStatements,
  buildItemLinkStatementsFromPlan,
  prepareItemLinkPlan,
} from "../lib/links";
import { isBlobAccessibleForAuth } from "../routes/blobs";
import {
  SearchForbiddenError,
  SearchValidationError,
  executeHybridSearch,
} from "../search/hybrid";
import {
  buildItemInsertStatement,
  buildItemRevisionStatement,
  buildTagCreateStatements,
  fetchItemRow,
  resolveTagAssignments,
  type ItemRevisionRow,
  type ItemRow,
  type TagCreateOp,
} from "../sync/entities";
import {
  buildConditionalSyncLogStatement,
  buildSyncLogStatement,
  buildTagSyncEntries,
  runWithSyncSeq,
  runWithSyncSeqs,
  type SyncLogEntryInput,
} from "../sync/log";
import { JsonPatchError, applyJsonPatch, type JsonPatchOperation } from "./json-patch";
import { XmlQueryError, queryXmlNodes } from "./xml-query";

export type JsonRpcId = string | number;

export type JsonRpcErrorResponse = {
  jsonrpc: "2.0";
  id: JsonRpcId | null;
  error: {
    code: number;
    message: string;
    data?: unknown;
  };
};

export type JsonRpcSuccessResponse = {
  jsonrpc: "2.0";
  id: JsonRpcId;
  result: unknown;
};

export type JsonRpcResponse = JsonRpcSuccessResponse | JsonRpcErrorResponse;

class McpProtocolError extends Error {
  readonly code: number;
  constructor(code: number, message: string) {
    super(message);
    this.code = code;
    this.name = "McpProtocolError";
  }
}

class McpToolExecutionError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "McpToolExecutionError";
  }
}

const TOOL_REQUIRED_SCOPES = new Map<string, string[]>(
  mcpSchema.tools.map((tool) => [tool.name, tool.requiredScopes]),
);

const TEXT_READABLE_KINDS = new Set([
  "markdown",
  "plaintext",
  "link",
  "html",
  "json",
  "jsonl",
  "xml",
]);

const searchItemsArgsSchema = z
  .object({
    query: z.string().trim().min(1).max(2000),
    mode: z.enum(["hybrid", "keyword", "semantic"]).default("hybrid"),
    kind: z
      .union([z.enum(ITEM_KINDS), z.array(z.enum(ITEM_KINDS)).min(1).max(20)])
      .optional(),
    folder_id: z.string().trim().min(1).max(128).optional(),
    folder: z.string().trim().min(1).max(128).optional(),
    tags: z.array(z.string().trim().min(1).max(128)).max(50).optional(),
    date_range: z
      .object({
        from: z.union([z.number(), z.string()]).optional(),
        to: z.union([z.number(), z.string()]).optional(),
        field: z.enum(["created_at", "updated_at"]).default("updated_at"),
      })
      .optional(),
    limit: z.number().int().min(1).max(100).default(20),
    offset: z.number().int().min(0).default(0),
  })
  .strict();

const getItemArgsSchema = z
  .object({
    id: z.string().trim().min(1).max(128),
    offset: z.number().int().min(0).default(0),
    limit: z.number().int().min(1).max(65_536).default(16_384),
  })
  .strict();

const readSliceArgsSchema = itemQuerySchema
  .extend({
    id: z.string().trim().min(1).max(128),
    mode: z.enum(["lines", "jsonpath", "jsonl", "xml"]).optional(),
    xpath: z.string().trim().min(1).max(1024).optional(),
  })
  .strict();

const listItemsArgsSchema = z
  .object({
    folder_id: z.string().trim().min(1).max(128).optional(),
    kind: z.enum(ITEM_KINDS).optional(),
    tag: z.string().trim().min(1).max(128).optional(),
    pinned: z.boolean().optional(),
    limit: z.number().int().min(1).max(200).default(50),
    offset: z.number().int().min(0).default(0),
  })
  .strict();

const listFoldersArgsSchema = z
  .object({
    parent_id: z.string().trim().min(1).max(128).optional(),
  })
  .strict();

const listTagsArgsSchema = z
  .object({
    q: z.string().trim().max(128).optional(),
  })
  .strict();

const createItemArgsSchema = z
  .object({
    id: z.string().trim().min(1).max(128).optional(),
    folder_id: z.string().trim().min(1).max(128).nullable().optional(),
    kind: z.enum(ITEM_KINDS),
    mime_type: z.string().trim().min(1).max(256).optional(),
    title: z.string().max(1024).default(""),
    content_inline: z.string().nullable().optional(),
    blob_sha256: z.string().trim().nullable().optional(),
    metadata: z.record(z.string(), z.unknown()).optional(),
    tags: z.array(z.string().trim().min(1).max(128)).max(100).optional(),
    pinned: z.boolean().default(false),
  })
  .strict();

const jsonPatchOpSchema = z.object({
  op: z.enum(["add", "remove", "replace", "move", "copy", "test"]),
  path: z.string().max(1024),
  from: z.string().max(1024).optional(),
  value: z.unknown().optional(),
});

const updateItemArgsSchema = z
  .object({
    id: z.string().trim().min(1).max(128),
    base_revision: z.number().int().min(1).optional(),
    mode: z.enum(["replace", "append", "prepend", "replace_range", "json_patch"]).default("replace"),
    folder_id: z.string().trim().min(1).max(128).nullable().optional(),
    kind: z.enum(ITEM_KINDS).optional(),
    mime_type: z.string().trim().min(1).max(256).optional(),
    title: z.string().max(1024).optional(),
    content_inline: z.string().nullable().optional(),
    content: z.string().optional(),
    start_line: z.number().int().min(1).optional(),
    end_line: z.number().int().min(1).optional(),
    patch: z.array(jsonPatchOpSchema).max(200).optional(),
    metadata: z.record(z.string(), z.unknown()).optional(),
    tags: z.array(z.string().trim().min(1).max(128)).max(100).optional(),
    pinned: z.boolean().optional(),
  })
  .strict();

const deleteItemArgsSchema = z
  .object({
    id: z.string().trim().min(1).max(128),
  })
  .strict();

const itemIdArgsSchema = z
  .object({
    id: z.string().trim().min(1).max(128),
  })
  .strict();

const listRevisionsArgsSchema = z
  .object({
    id: z.string().trim().min(1).max(128),
    limit: z.number().int().min(1).max(200).default(50),
  })
  .strict();

const restoreRevisionArgsSchema = z
  .object({
    id: z.string().trim().min(1).max(128),
    revision: z.number().int().min(1),
    base_revision: z.number().int().min(1).optional(),
  })
  .strict();

function mcpActorName(auth: AuthContext): string {
  return auth.actor.startsWith("mcp:") ? auth.actor : `mcp:${auth.tokenName}`;
}

function toolJsonResult(payload: unknown) {
  return {
    content: [
      {
        type: "text",
        text: JSON.stringify(payload),
      },
    ],
    isError: false,
  };
}

function toolErrorResult(message: string) {
  return {
    content: [
      {
        type: "text",
        text: message,
      },
    ],
    isError: true,
  };
}

function assertItemAccessibleForMcp(auth: AuthContext, row: ItemRow | null): asserts row is ItemRow {
  if (!row || row.deleted_at !== null) {
    throw new McpToolExecutionError("Item not found");
  }
  if (!isFolderAllowed(auth, row.folder_id)) {
    throw new McpProtocolError(-32003, "Forbidden: folder access denied");
  }
  if (row.encryption_mode !== "none") {
    throw new McpToolExecutionError("Encrypted vault items are excluded from remote MCP");
  }
}

async function loadReadableItemContent(
  env: Cloudflare.Env,
  item: ItemRow,
): Promise<{ text: string | null; binary: boolean }> {
  if (item.content_inline !== null) {
    return { text: item.content_inline, binary: false };
  }
  if (item.blob_sha256 === null) {
    return { text: "", binary: false };
  }
  if (!TEXT_READABLE_KINDS.has(item.kind)) {
    return { text: null, binary: true };
  }
  const obj = await env.BLOBS.get(blobR2Key(item.blob_sha256));
  if (!obj) {
    throw new McpToolExecutionError("Item blob not found in R2");
  }
  if (obj.size > 1024 * 1024) {
    return { text: null, binary: true };
  }
  return { text: await obj.text(), binary: false };
}

function parseArgs<T>(schema: z.ZodType<T>, rawArgs: unknown): T {
  const parsed = schema.safeParse(rawArgs ?? {});
  if (!parsed.success) {
    const first = parsed.error.issues[0];
    throw new McpProtocolError(
      -32602,
      `Invalid tool arguments${first ? `: ${first.path.join(".")} ${first.message}` : ""}`,
    );
  }
  return parsed.data;
}

async function executeMcpTool(
  env: Cloudflare.Env,
  auth: AuthContext,
  name: string,
  rawArgs: unknown,
): Promise<unknown> {
  const requiredScopes = TOOL_REQUIRED_SCOPES.get(name);
  if (!requiredScopes) {
    throw new McpProtocolError(-32602, `Unknown tool: ${name}`);
  }
  for (const scope of requiredScopes) {
    if (!hasScope(auth, scope as AuthContext["scopes"][number])) {
      throw new McpProtocolError(-32003, `Forbidden: missing required scope ${scope}`);
    }
  }

  switch (name) {
    case "search_items": {
      const input = parseArgs(searchItemsArgsSchema, rawArgs);
      try {
        return await executeHybridSearch(env, auth, { ...input, rrf_k: 60 });
      } catch (error) {
        if (error instanceof SearchForbiddenError) {
          throw new McpProtocolError(-32003, error.message);
        }
        if (error instanceof SearchValidationError) {
          throw new McpProtocolError(-32602, error.message);
        }
        throw error;
      }
    }

    case "get_item": {
      const args = parseArgs(getItemArgsSchema, rawArgs);
      const row = await fetchItemRow(env.DB, args.id);
      assertItemAccessibleForMcp(auth, row);

      const loaded = await loadReadableItemContent(env, row);
      const tagNames = await loadItemTagNames(env.DB, row.id);

      let contentSlice: string | null = null;
      let totalChars = 0;
      let truncated = false;
      let nextOffset: number | null = null;
      let hint: string | null = null;

      if (loaded.text !== null) {
        totalChars = loaded.text.length;
        const start = Math.min(args.offset, totalChars);
        const end = Math.min(totalChars, start + args.limit);
        contentSlice = loaded.text.slice(start, end);
        truncated = end < totalChars || start > 0;
        if (end < totalChars) {
          nextOffset = end;
          hint = `Content truncated (${start}-${end} of ${totalChars} chars). Call get_item with offset=${end} or use read_item_slice.`;
        }
      } else if (loaded.binary) {
        hint = "Binary or oversized blob; fetch via blob_url or use read_item_slice if text-structured.";
      }

      return {
        id: row.id,
        folder_id: row.folder_id,
        kind: row.kind,
        mime_type: row.mime_type,
        title: row.title,
        content_inline: contentSlice,
        extracted_text: row.extracted_text,
        blob_sha256: row.blob_sha256,
        blob_url: row.blob_sha256 ? `/v1/blobs/${row.blob_sha256}` : null,
        byte_size: row.byte_size,
        metadata: parseJsonObject(row.metadata_json),
        tags: tagNames,
        ai_index_status: row.ai_index_status,
        revision: row.revision,
        pinned: row.pinned === 1,
        created_at: row.created_at,
        updated_at: row.updated_at,
        offset: args.offset,
        limit: args.limit,
        total_chars: totalChars,
        truncated,
        next_offset: nextOffset,
        hint,
      };
    }

    case "read_item_slice": {
      const args = parseArgs(readSliceArgsSchema, rawArgs);
      const row = await fetchItemRow(env.DB, args.id);
      assertItemAccessibleForMcp(auth, row);

      const loaded = await loadReadableItemContent(env, row);
      if (loaded.text === null) {
        throw new McpToolExecutionError("Item content is binary or exceeds slice reader limit");
      }

      if (args.mode === "xml" || args.xpath !== undefined) {
        try {
          const matches = queryXmlNodes(loaded.text, args.xpath ?? "/*");
          return {
            item_id: row.id,
            kind: row.kind,
            mode: "xml",
            xpath: args.xpath ?? "/*",
            matches,
            count: matches.length,
          };
        } catch (error) {
          if (error instanceof XmlQueryError) {
            throw new McpToolExecutionError(error.message);
          }
          throw error;
        }
      }

      try {
        return executeItemQuery(row.id, row.kind, loaded.text, {
          mode: args.mode,
          start_line: args.start_line,
          end_line: args.end_line,
          max_lines: args.max_lines,
          jsonpath: args.jsonpath,
          fields: args.fields,
          filters: args.filters,
          where: args.where,
          offset: args.offset,
          limit: args.limit,
        });
      } catch (error) {
        if (error instanceof QueryValidationError || error instanceof QueryParseError) {
          throw new McpToolExecutionError(error.message);
        }
        throw error;
      }
    }

    case "list_items": {
      const args = parseArgs(listItemsArgsSchema, rawArgs);
      if (args.folder_id && !isFolderAllowed(auth, args.folder_id)) {
        throw new McpProtocolError(-32003, "Forbidden: folder access denied");
      }

      const conditions: string[] = ["i.deleted_at IS NULL", "i.encryption_mode = 'none'"];
      const bindings: Array<string | number> = [];

      if (args.folder_id) {
        conditions.push("i.folder_id = ?");
        bindings.push(args.folder_id);
      } else if (auth.folderScope !== null) {
        if (auth.folderScope.length === 0) {
          return { items: [], total: 0, limit: args.limit, offset: args.offset };
        }
        const placeholders = auth.folderScope.map(() => "?").join(", ");
        conditions.push(`i.folder_id IN (${placeholders})`);
        bindings.push(...auth.folderScope);
      }

      if (args.kind) {
        conditions.push("i.kind = ?");
        bindings.push(args.kind);
      }
      if (args.pinned !== undefined) {
        conditions.push("i.pinned = ?");
        bindings.push(args.pinned ? 1 : 0);
      }
      if (args.tag) {
        conditions.push(
          "i.id IN (SELECT it.item_id FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE (t.id = ? OR t.name = ?) AND t.deleted_at IS NULL)",
        );
        bindings.push(args.tag, args.tag);
      }

      const whereSql = conditions.join(" AND ");
      const countRow = await env.DB.prepare(`SELECT COUNT(*) AS total FROM items i WHERE ${whereSql}`)
        .bind(...bindings)
        .first<{ total: number }>();

      const rows = await env.DB.prepare(
        `SELECT i.id, i.folder_id, i.kind, i.mime_type, i.title, i.byte_size, i.ai_index_status, i.revision, i.pinned, i.created_at, i.updated_at FROM items i WHERE ${whereSql} ORDER BY i.updated_at DESC LIMIT ? OFFSET ?`,
      )
        .bind(...bindings, args.limit, args.offset)
        .all<{
          id: string;
          folder_id: string | null;
          kind: string;
          mime_type: string;
          title: string;
          byte_size: number;
          ai_index_status: string;
          revision: number;
          pinned: number;
          created_at: number;
          updated_at: number;
        }>();

      return {
        items: rows.results.map((r) => ({ ...r, pinned: r.pinned === 1 })),
        total: countRow?.total ?? 0,
        limit: args.limit,
        offset: args.offset,
      };
    }

    case "list_folders": {
      const args = parseArgs(listFoldersArgsSchema, rawArgs);
      if (auth.folderScope !== null && args.parent_id && !isFolderAllowed(auth, args.parent_id)) {
        throw new McpProtocolError(-32003, "Forbidden: folder access denied");
      }

      const conditions: string[] = ["deleted_at IS NULL"];
      const bindings: string[] = [];

      if (args.parent_id) {
        conditions.push("parent_id = ?");
        bindings.push(args.parent_id);
      }
      if (auth.folderScope !== null) {
        if (auth.folderScope.length === 0) {
          return { folders: [] };
        }
        const placeholders = auth.folderScope.map(() => "?").join(", ");
        conditions.push(`id IN (${placeholders})`);
        bindings.push(...auth.folderScope);
      }

      const rows = await env.DB.prepare(
        `SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at FROM folders WHERE ${conditions.join(" AND ")} ORDER BY sort_order ASC, created_at ASC`,
      )
        .bind(...bindings)
        .all<{
          id: string;
          parent_id: string | null;
          name: string;
          icon: string | null;
          sort_order: number;
          is_vault: number;
          ai_index_policy: string;
          created_at: number;
          updated_at: number;
        }>();

      return {
        folders: rows.results.map((f) => ({ ...f, is_vault: f.is_vault === 1 })),
      };
    }

    case "list_tags": {
      const args = parseArgs(listTagsArgsSchema, rawArgs);
      const conditions = ["deleted_at IS NULL"];
      const bindings: string[] = [];
      if (args.q && args.q.length > 0) {
        conditions.push("name LIKE ?");
        bindings.push(`%${args.q}%`);
      }
      const rows = await env.DB.prepare(
        `SELECT id, name, color, created_at FROM tags WHERE ${conditions.join(" AND ")} ORDER BY name ASC`,
      )
        .bind(...bindings)
        .all<{ id: string; name: string; color: string | null; created_at: number }>();
      return { tags: rows.results };
    }

    case "create_item": {
      const args = parseArgs(createItemArgsSchema, rawArgs);
      const folderId = args.folder_id ?? null;
      if (!isFolderAllowed(auth, folderId)) {
        throw new McpProtocolError(-32003, "Forbidden: folder access denied");
      }

      const contentInline = args.content_inline ?? null;
      if (contentInline !== null && utf8ByteLength(contentInline) > MAX_INLINE_CONTENT_BYTES) {
        throw new McpToolExecutionError("Inline content exceeds 256 KB limit");
      }

      if (folderId !== null) {
        const folder = await env.DB.prepare("SELECT id, is_vault, deleted_at FROM folders WHERE id = ?")
          .bind(folderId)
          .first<{ id: string; is_vault: number; deleted_at: number | null }>();
        if (!folder || folder.deleted_at !== null) {
          throw new McpToolExecutionError("Folder not found");
        }
        if (folder.is_vault === 1) {
          throw new McpToolExecutionError("Cannot create unencrypted MCP items in a vault folder");
        }
      }

      let blobSize = 0;
      const blobSha256 = args.blob_sha256 ?? null;
      if (blobSha256 !== null) {
        const blobRow = await env.DB.prepare("SELECT sha256, byte_size, is_encrypted FROM blobs WHERE sha256 = ?")
          .bind(blobSha256)
          .first<{ sha256: string; byte_size: number; is_encrypted: number }>();
        if (!blobRow) {
          throw new McpToolExecutionError("Referenced blob not found");
        }
        if (blobRow.is_encrypted === 1) {
          throw new McpToolExecutionError("Encrypted blobs cannot be attached via remote MCP");
        }
        if (!(await isBlobAccessibleForAuth(env.DB, auth, blobSha256))) {
          throw new McpProtocolError(-32003, "Forbidden: blob access denied");
        }
        blobSize = blobRow.byte_size;
      }

      const itemId = args.id ?? ulid();
      const existing = await env.DB.prepare("SELECT id FROM items WHERE id = ?")
        .bind(itemId)
        .first<{ id: string }>();
      if (existing) {
        throw new McpToolExecutionError("Item already exists");
      }

      const now = Date.now();
      const mimeType = args.mime_type ?? DEFAULT_MIME_BY_KIND[args.kind];
      const byteSize = contentInline !== null ? utf8ByteLength(contentInline) : blobSize;
      const metadataJson = JSON.stringify(args.metadata ?? {});
      const actor = mcpActorName(auth);
      const pinnedInt = args.pinned ? 1 : 0;

      const tagResolution = args.tags
        ? await resolveTagAssignments(env.DB, Array.from(new Set(args.tags)), undefined, now)
        : {
            ok: true as const,
            tagIds: [] as string[],
            tagNames: [] as string[],
            tags: [],
            tagCreates: [] as TagCreateOp[],
            createStatements: [] as D1PreparedStatement[],
            mutatedTagIds: [] as string[],
          };
      if (!tagResolution.ok) {
        throw new McpToolExecutionError(tagResolution.error);
      }

      const linkStatements = await buildItemLinkStatements(env.DB, itemId, "none", contentInline);
      const ftsStatements = await buildFtsSyncStatements(
        env.DB,
        {
          id: itemId,
          title: args.title,
          content_inline: contentInline,
          extracted_text: null,
          encryption_mode: "none",
          deleted_at: null,
        },
        tagResolution.tagNames,
      );

      const createdRow: ItemRow = {
        id: itemId,
        folder_id: folderId,
        kind: args.kind,
        mime_type: mimeType,
        title: args.title,
        content_inline: contentInline,
        blob_sha256: blobSha256,
        byte_size: byteSize,
        metadata_json: metadataJson,
        extracted_text: null,
        encryption_mode: "none",
        encryption_meta_json: null,
        ai_index_status: "pending",
        revision: 1,
        pinned: pinnedInt,
        created_at: now,
        updated_at: now,
        deleted_at: null,
      };

      await runWithSyncSeqs(env, 1 + tagResolution.mutatedTagIds.length, async (seqs) => {
        const tagSyncEntries = buildTagSyncEntries(tagResolution.mutatedTagIds, seqs, now);
        const itemSyncEntry: SyncLogEntryInput = {
          seq: seqs[seqs.length - 1],
          entityType: "item",
          entityId: itemId,
          op: "upsert",
          payload: { folder_id: folderId, revision: 1 },
          createdAt: now,
          folderId,
        };
        await env.DB.batch([
          buildItemInsertStatement(env.DB, createdRow),
          buildItemRevisionStatement(env.DB, {
            itemId,
            revision: 1,
            kind: args.kind,
            mimeType,
            title: args.title,
            contentInline,
            blobSha256,
            metadataJson,
            encryptionMode: "none",
            encryptionMetaJson: null,
            actor,
            createdAt: now,
          }),
          ...tagResolution.createStatements,
          ...tagResolution.tagIds.map((tagId) =>
            env.DB.prepare("INSERT OR IGNORE INTO item_tags (item_id, tag_id) VALUES (?, ?)").bind(
              itemId,
              tagId,
            ),
          ),
          ...linkStatements,
          ...ftsStatements,
          ...tagSyncEntries.map((entry) => buildSyncLogStatement(env.DB, entry)),
          buildSyncLogStatement(env.DB, itemSyncEntry),
        ]);
        return { value: true, broadcasts: [...tagSyncEntries, itemSyncEntry] };
      });

      await enqueueAiReindex(env, {
        id: itemId,
        folder_id: folderId,
        encryption_mode: "none",
        revision: 1,
        deleted_at: null,
      });

      return {
        id: itemId,
        folder_id: folderId,
        kind: args.kind,
        mime_type: mimeType,
        title: args.title,
        content_inline: contentInline,
        blob_sha256: blobSha256,
        byte_size: byteSize,
        metadata: parseJsonObject(metadataJson),
        tags: tagResolution.tagNames,
        revision: 1,
        actor,
        created_at: now,
        updated_at: now,
      };
    }

    case "update_item": {
      const args = parseArgs(updateItemArgsSchema, rawArgs);
      const existing = await fetchItemRow(env.DB, args.id);
      assertItemAccessibleForMcp(auth, existing);

      if (args.folder_id !== undefined && !isFolderAllowed(auth, args.folder_id)) {
        throw new McpProtocolError(-32003, "Forbidden: target folder access denied");
      }

      if (args.base_revision !== undefined && existing.revision !== args.base_revision) {
        throw new McpToolExecutionError(
          `Revision conflict: expected ${args.base_revision}, current is ${existing.revision}`,
        );
      }

      const nextFolderId = args.folder_id !== undefined ? args.folder_id : existing.folder_id;
      if (args.folder_id !== undefined && args.folder_id !== null) {
        const folder = await env.DB.prepare("SELECT id, is_vault, deleted_at FROM folders WHERE id = ?")
          .bind(args.folder_id)
          .first<{ id: string; is_vault: number; deleted_at: number | null }>();
        if (!folder || folder.deleted_at !== null) {
          throw new McpToolExecutionError("Target folder not found");
        }
        if (folder.is_vault === 1) {
          throw new McpToolExecutionError("Cannot move item into a vault folder via remote MCP");
        }
      }

      let nextContentInline = existing.content_inline;
      let nextBlobSha256 = existing.blob_sha256;
      if (args.mode === "replace") {
        if (args.content_inline !== undefined) {
          nextContentInline = args.content_inline;
          if (nextContentInline !== null) {
            nextBlobSha256 = null;
          }
        } else if (args.content !== undefined) {
          nextContentInline = args.content;
          nextBlobSha256 = null;
        }
      } else {
        const loaded = await loadReadableItemContent(env, existing);
        if (loaded.text === null) {
          throw new McpToolExecutionError(
            "Cannot apply targeted text edit to binary or oversized blob item",
          );
        }
        const baseText = loaded.text;
        if (args.mode === "append") {
          const delta = args.content ?? args.content_inline ?? "";
          nextContentInline = `${baseText}${delta}`;
        } else if (args.mode === "prepend") {
          const delta = args.content ?? args.content_inline ?? "";
          nextContentInline = `${delta}${baseText}`;
        } else if (args.mode === "replace_range") {
          if (args.start_line === undefined || args.end_line === undefined) {
            throw new McpProtocolError(-32602, "replace_range requires start_line and end_line");
          }
          if (args.end_line < args.start_line) {
            throw new McpProtocolError(-32602, "end_line must be >= start_line");
          }
          const replacementText = args.content ?? args.content_inline ?? "";
          const existingLines = baseText.split(/\r?\n/);
          const startIdx = args.start_line - 1;
          if (startIdx > existingLines.length) {
            throw new McpToolExecutionError("start_line is beyond end of item");
          }
          const deleteCount = Math.max(0, Math.min(existingLines.length, args.end_line) - startIdx);
          const replacementLines = replacementText.length === 0 ? [] : replacementText.split(/\r?\n/);
          existingLines.splice(startIdx, deleteCount, ...replacementLines);
          nextContentInline = existingLines.join("\n");
        } else if (args.mode === "json_patch") {
          if (!args.patch) {
            throw new McpProtocolError(-32602, "json_patch mode requires patch operations");
          }
          const jsonSource =
            existing.content_inline === null && existing.blob_sha256 === null && baseText === ""
              ? "null"
              : baseText;
          let parsedDoc: unknown;
          try {
            parsedDoc = JSON.parse(jsonSource);
          } catch {
            throw new McpToolExecutionError("Existing item content is not valid JSON");
          }
          try {
            const patched = applyJsonPatch(parsedDoc, args.patch as JsonPatchOperation[]);
            nextContentInline = JSON.stringify(patched, null, 2);
          } catch (error) {
            if (error instanceof JsonPatchError) {
              throw new McpToolExecutionError(error.message);
            }
            throw error;
          }
        }
        nextBlobSha256 = null;
      }

      if (nextContentInline !== null && utf8ByteLength(nextContentInline) > MAX_INLINE_CONTENT_BYTES) {
        throw new McpToolExecutionError("Updated inline content exceeds 256 KB limit");
      }

      const now = Date.now();
      const nextRevision = existing.revision + 1;
      const nextKind = args.kind ?? existing.kind;
      const nextMimeType = args.mime_type ?? existing.mime_type;
      const nextTitle = args.title ?? existing.title;
      const nextMetadataJson =
        args.metadata !== undefined ? JSON.stringify(args.metadata) : existing.metadata_json;
      const nextPinned = args.pinned !== undefined ? (args.pinned ? 1 : 0) : existing.pinned;
      const nextByteSize =
        nextContentInline !== null ? utf8ByteLength(nextContentInline) : existing.byte_size;
      const actor = mcpActorName(auth);

      let tagAssignment: { tagIds: string[]; tagCreates: TagCreateOp[] } | null = null;
      let mutatedTagIds: string[] = [];
      let nextTagNames: string[] | undefined;
      if (args.tags !== undefined) {
        const resolved = await resolveTagAssignments(
          env.DB,
          Array.from(new Set(args.tags)),
          undefined,
          now,
        );
        if (!resolved.ok) {
          throw new McpToolExecutionError(resolved.error);
        }
        nextTagNames = resolved.tagNames;
        mutatedTagIds = resolved.mutatedTagIds;
        tagAssignment = {
          tagIds: resolved.tagIds,
          tagCreates: resolved.tagCreates,
        };
      }

      const prevFolderId = existing.folder_id !== nextFolderId ? existing.folder_id : undefined;
      const linkPlan = await prepareItemLinkPlan(env.DB, existing.id, "none", nextContentInline);
      const ftsPlan = await prepareFtsSyncPlan(
        env.DB,
        {
          id: existing.id,
          title: nextTitle,
          content_inline: nextContentInline,
          extracted_text: existing.extracted_text,
          encryption_mode: "none",
          deleted_at: null,
        },
        nextTagNames,
      );

      const applied = await runWithSyncSeqs(env, 1 + mutatedTagIds.length, async (seqs) => {
        const tagSyncEntries = buildTagSyncEntries(mutatedTagIds, seqs, now);
        const itemSeq = seqs[seqs.length - 1];
        const itemSyncEntry: SyncLogEntryInput = {
          seq: itemSeq,
          entityType: "item",
          entityId: existing.id,
          op: "upsert",
          payload: {
            folder_id: nextFolderId,
            ...(prevFolderId !== undefined ? { prev_folder_id: prevFolderId } : {}),
            revision: nextRevision,
          },
          createdAt: now,
          folderId: nextFolderId,
          prevFolderId,
        };
        const syncLogGuard = {
          sql: "EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
          bindings: [itemSeq],
        };
        const tagStatements: D1PreparedStatement[] = tagAssignment
          ? [
              env.DB.prepare(
                `DELETE FROM item_tags WHERE item_id = ? AND ${syncLogGuard.sql}`,
              ).bind(existing.id, ...syncLogGuard.bindings),
              ...buildTagCreateStatements(env.DB, tagAssignment.tagCreates, now, syncLogGuard),
              ...tagAssignment.tagIds.map((tagId) =>
                env.DB.prepare(
                  `INSERT OR IGNORE INTO item_tags (item_id, tag_id) SELECT ?, ? WHERE ${syncLogGuard.sql}`,
                ).bind(existing.id, tagId, ...syncLogGuard.bindings),
              ),
            ]
          : [];
        const linkStatements = buildItemLinkStatementsFromPlan(env.DB, linkPlan, syncLogGuard);
        const ftsStatements = buildFtsSyncStatementsFromPlan(env.DB, ftsPlan, syncLogGuard);

        const batchResults = await env.DB.batch([
          buildConditionalSyncLogStatement(
            env.DB,
            itemSyncEntry,
            "EXISTS (SELECT 1 FROM items WHERE id = ? AND revision = ? AND deleted_at IS ? AND encryption_mode = 'none')",
            [existing.id, existing.revision, existing.deleted_at],
          ),
          env.DB.prepare(
            "UPDATE items SET folder_id = ?, kind = ?, mime_type = ?, title = ?, content_inline = ?, blob_sha256 = ?, byte_size = ?, metadata_json = ?, revision = ?, pinned = ?, updated_at = ? WHERE id = ? AND revision = ? AND deleted_at IS ? AND encryption_mode = 'none' AND EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
          ).bind(
            nextFolderId,
            nextKind,
            nextMimeType,
            nextTitle,
            nextContentInline,
            nextBlobSha256,
            nextByteSize,
            nextMetadataJson,
            nextRevision,
            nextPinned,
            now,
            existing.id,
            existing.revision,
            existing.deleted_at,
            itemSeq,
          ),
          buildItemRevisionStatement(
            env.DB,
            {
              itemId: existing.id,
              revision: nextRevision,
              kind: nextKind,
              mimeType: nextMimeType,
              title: nextTitle,
              contentInline: nextContentInline,
              blobSha256: nextBlobSha256,
              metadataJson: nextMetadataJson,
              encryptionMode: "none",
              encryptionMetaJson: null,
              actor,
              createdAt: now,
            },
            syncLogGuard,
          ),
          ...tagStatements,
          ...linkStatements,
          ...ftsStatements,
          ...tagSyncEntries.map((entry) =>
            buildConditionalSyncLogStatement(
              env.DB,
              entry,
              syncLogGuard.sql,
              syncLogGuard.bindings,
            ),
          ),
        ]);

        if (batchResults[0].meta.changes !== 1) {
          return { value: null, broadcasts: [] };
        }
        return { value: true, broadcasts: [...tagSyncEntries, itemSyncEntry] };
      });

      if (!applied) {
        throw new McpToolExecutionError("Revision conflict while updating item");
      }

      await enqueueAiReindex(env, {
        id: existing.id,
        folder_id: nextFolderId,
        encryption_mode: "none",
        revision: nextRevision,
        deleted_at: null,
      });

      const resolvedTags = nextTagNames ?? (await loadItemTagNames(env.DB, existing.id));
      return {
        id: existing.id,
        folder_id: nextFolderId,
        kind: nextKind,
        mime_type: nextMimeType,
        title: nextTitle,
        content_inline: nextContentInline,
        blob_sha256: nextBlobSha256,
        byte_size: nextByteSize,
        metadata: parseJsonObject(nextMetadataJson),
        tags: resolvedTags,
        revision: nextRevision,
        pinned: nextPinned === 1,
        actor,
        updated_at: now,
      };
    }

    case "delete_item": {
      const args = parseArgs(deleteItemArgsSchema, rawArgs);
      const existing = await fetchItemRow(env.DB, args.id);
      assertItemAccessibleForMcp(auth, existing);

      const now = Date.now();
      const nextRevision = existing.revision + 1;
      const deleted = await runWithSyncSeq(env, async (seq) => {
        const syncEntry: SyncLogEntryInput = {
          seq,
          entityType: "item",
          entityId: existing.id,
          op: "delete",
          payload: {
            folder_id: existing.folder_id,
            permanent: false,
            revision: nextRevision,
          },
          createdAt: now,
          folderId: existing.folder_id,
        };
        const batchResults = await env.DB.batch([
          buildConditionalSyncLogStatement(
            env.DB,
            syncEntry,
            "EXISTS (SELECT 1 FROM items WHERE id = ? AND revision = ? AND deleted_at IS ? AND encryption_mode = 'none')",
            [existing.id, existing.revision, existing.deleted_at],
          ),
          env.DB.prepare(
            "UPDATE items SET deleted_at = ?, revision = ?, updated_at = ? WHERE id = ? AND revision = ? AND deleted_at IS ? AND encryption_mode = 'none' AND EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
          ).bind(
            now,
            nextRevision,
            now,
            existing.id,
            existing.revision,
            existing.deleted_at,
            seq,
          ),
          env.DB.prepare(
            "DELETE FROM items_fts WHERE item_id = ? AND EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
          ).bind(existing.id, seq),
        ]);
        if (batchResults[0].meta.changes !== 1) {
          return { value: null, broadcasts: [] };
        }
        return { value: true, broadcasts: [syncEntry] };
      });

      if (!deleted) {
        throw new McpToolExecutionError("Revision conflict while deleting item");
      }

      return {
        ok: true,
        id: existing.id,
        permanent: false,
        deleted_at: now,
      };
    }

    case "get_backlinks": {
      const args = parseArgs(itemIdArgsSchema, rawArgs);
      const existing = await fetchItemRow(env.DB, args.id);
      assertItemAccessibleForMcp(auth, existing);

      const incoming = await env.DB.prepare(
        "SELECT l.source_item_id, l.target_item_id, l.link_type, l.context_snippet, i.id AS neighbor_id, i.title AS neighbor_title, i.kind AS neighbor_kind, i.folder_id AS neighbor_folder_id, i.updated_at AS neighbor_updated_at FROM item_links l JOIN items i ON i.id = l.source_item_id WHERE l.target_item_id = ? AND i.deleted_at IS NULL AND i.encryption_mode = 'none' ORDER BY i.updated_at DESC",
      )
        .bind(existing.id)
        .all<{
          source_item_id: string;
          target_item_id: string;
          link_type: string;
          context_snippet: string | null;
          neighbor_id: string;
          neighbor_title: string;
          neighbor_kind: string;
          neighbor_folder_id: string | null;
          neighbor_updated_at: number;
        }>();

      const outgoing = await env.DB.prepare(
        "SELECT l.source_item_id, l.target_item_id, l.link_type, l.context_snippet, i.id AS neighbor_id, i.title AS neighbor_title, i.kind AS neighbor_kind, i.folder_id AS neighbor_folder_id, i.updated_at AS neighbor_updated_at FROM item_links l JOIN items i ON i.id = l.target_item_id WHERE l.source_item_id = ? AND i.deleted_at IS NULL AND i.encryption_mode = 'none' ORDER BY i.updated_at DESC",
      )
        .bind(existing.id)
        .all<{
          source_item_id: string;
          target_item_id: string;
          link_type: string;
          context_snippet: string | null;
          neighbor_id: string;
          neighbor_title: string;
          neighbor_kind: string;
          neighbor_folder_id: string | null;
          neighbor_updated_at: number;
        }>();

      const mapRows = (rows: typeof incoming.results) =>
        rows
          .filter((r) => isFolderAllowed(auth, r.neighbor_folder_id))
          .map((r) => ({
            source_item_id: r.source_item_id,
            target_item_id: r.target_item_id,
            link_type: r.link_type,
            context_snippet: r.context_snippet,
            item: {
              id: r.neighbor_id,
              title: r.neighbor_title,
              kind: r.neighbor_kind,
              folder_id: r.neighbor_folder_id,
              updated_at: r.neighbor_updated_at,
            },
          }));

      return {
        item_id: existing.id,
        backlinks: mapRows(incoming.results),
        outgoing_links: mapRows(outgoing.results),
      };
    }

    case "list_revisions": {
      const args = parseArgs(listRevisionsArgsSchema, rawArgs);
      const existing = await fetchItemRow(env.DB, args.id);
      assertItemAccessibleForMcp(auth, existing);

      const rows = await env.DB.prepare(
        "SELECT id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, actor, created_at FROM item_revisions WHERE item_id = ? AND encryption_mode = 'none' ORDER BY revision DESC LIMIT ?",
      )
        .bind(existing.id, args.limit)
        .all<Omit<ItemRevisionRow, "encryption_meta_json">>();

      return {
        item_id: existing.id,
        revisions: rows.results.map((rev) => ({
          id: rev.id,
          item_id: rev.item_id,
          revision: rev.revision,
          kind: rev.kind,
          mime_type: rev.mime_type,
          title: rev.title,
          content_inline: rev.content_inline,
          blob_sha256: rev.blob_sha256,
          metadata: parseJsonObject(rev.metadata_json),
          actor: rev.actor,
          created_at: rev.created_at,
        })),
      };
    }

    case "restore_revision": {
      const args = parseArgs(restoreRevisionArgsSchema, rawArgs);
      const existing = await fetchItemRow(env.DB, args.id);
      assertItemAccessibleForMcp(auth, existing);

      if (args.base_revision !== undefined && existing.revision !== args.base_revision) {
        throw new McpToolExecutionError(
          `Revision conflict: expected ${args.base_revision}, current is ${existing.revision}`,
        );
      }

      const targetRev = await env.DB.prepare(
        "SELECT id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256, metadata_json, encryption_mode, encryption_meta_json, actor, created_at FROM item_revisions WHERE item_id = ? AND revision = ?",
      )
        .bind(existing.id, args.revision)
        .first<ItemRevisionRow>();

      if (!targetRev) {
        throw new McpToolExecutionError("Revision not found");
      }
      if (targetRev.encryption_mode !== "none") {
        throw new McpToolExecutionError("Cannot restore an encrypted revision via remote MCP");
      }
      if (
        targetRev.content_inline !== null &&
        utf8ByteLength(targetRev.content_inline) > MAX_INLINE_CONTENT_BYTES
      ) {
        throw new McpToolExecutionError("Restored inline content exceeds 256 KB limit");
      }

      let restoredByteSize = 0;
      if (targetRev.content_inline !== null) {
        restoredByteSize = utf8ByteLength(targetRev.content_inline);
      } else if (targetRev.blob_sha256 !== null) {
        const blobRow = await env.DB.prepare("SELECT byte_size FROM blobs WHERE sha256 = ?")
          .bind(targetRev.blob_sha256)
          .first<{ byte_size: number }>();
        restoredByteSize = blobRow?.byte_size ?? 0;
      }

      const now = Date.now();
      const nextRevision = existing.revision + 1;
      const restoredKind = targetRev.kind ?? existing.kind;
      const restoredMimeType = targetRev.mime_type ?? existing.mime_type;
      const actor = mcpActorName(auth);
      const tagNames = await loadItemTagNames(env.DB, existing.id);
      const linkPlan = await prepareItemLinkPlan(
        env.DB,
        existing.id,
        "none",
        targetRev.content_inline,
      );
      const ftsPlan = await prepareFtsSyncPlan(
        env.DB,
        {
          id: existing.id,
          title: targetRev.title,
          content_inline: targetRev.content_inline,
          extracted_text: existing.extracted_text,
          encryption_mode: "none",
          deleted_at: null,
        },
        tagNames,
      );

      const restored = await runWithSyncSeq(env, async (seq) => {
        const syncEntry: SyncLogEntryInput = {
          seq,
          entityType: "item",
          entityId: existing.id,
          op: "upsert",
          payload: { folder_id: existing.folder_id, revision: nextRevision },
          createdAt: now,
          folderId: existing.folder_id,
        };
        const syncLogGuard = {
          sql: "EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
          bindings: [seq],
        };
        const linkStatements = buildItemLinkStatementsFromPlan(env.DB, linkPlan, syncLogGuard);
        const ftsStatements = buildFtsSyncStatementsFromPlan(env.DB, ftsPlan, syncLogGuard);

        const results = await env.DB.batch([
          buildConditionalSyncLogStatement(
            env.DB,
            syncEntry,
            "EXISTS (SELECT 1 FROM items WHERE id = ? AND revision = ? AND deleted_at IS ? AND encryption_mode = 'none')",
            [existing.id, existing.revision, existing.deleted_at],
          ),
          env.DB.prepare(
            "UPDATE items SET kind = ?, mime_type = ?, title = ?, content_inline = ?, blob_sha256 = ?, byte_size = ?, metadata_json = ?, revision = ?, updated_at = ? WHERE id = ? AND revision = ? AND deleted_at IS ? AND encryption_mode = 'none' AND EXISTS (SELECT 1 FROM sync_log WHERE seq = ?)",
          ).bind(
            restoredKind,
            restoredMimeType,
            targetRev.title,
            targetRev.content_inline,
            targetRev.blob_sha256,
            restoredByteSize,
            targetRev.metadata_json,
            nextRevision,
            now,
            existing.id,
            existing.revision,
            existing.deleted_at,
            seq,
          ),
          buildItemRevisionStatement(
            env.DB,
            {
              itemId: existing.id,
              revision: nextRevision,
              kind: restoredKind,
              mimeType: restoredMimeType,
              title: targetRev.title,
              contentInline: targetRev.content_inline,
              blobSha256: targetRev.blob_sha256,
              metadataJson: targetRev.metadata_json,
              encryptionMode: "none",
              encryptionMetaJson: null,
              actor,
              createdAt: now,
            },
            syncLogGuard,
          ),
          ...linkStatements,
          ...ftsStatements,
        ]);

        if (results[0].meta.changes !== 1) {
          return { value: null, broadcasts: [] };
        }
        return { value: true, broadcasts: [syncEntry] };
      });

      if (!restored) {
        throw new McpToolExecutionError("Revision conflict while restoring item");
      }

      await enqueueAiReindex(env, {
        id: existing.id,
        folder_id: existing.folder_id,
        encryption_mode: "none",
        revision: nextRevision,
        deleted_at: null,
      });

      return {
        id: existing.id,
        folder_id: existing.folder_id,
        kind: restoredKind,
        mime_type: restoredMimeType,
        title: targetRev.title,
        content_inline: targetRev.content_inline,
        blob_sha256: targetRev.blob_sha256,
        byte_size: restoredByteSize,
        metadata: parseJsonObject(targetRev.metadata_json),
        tags: tagNames,
        revision: nextRevision,
        actor,
        updated_at: now,
      };
    }

    default:
      throw new McpProtocolError(-32602, `Unknown tool: ${name}`);
  }
}

async function readMcpResource(env: Cloudflare.Env, auth: AuthContext, uri: string) {
  if (!hasScope(auth, "items:read")) {
    throw new McpProtocolError(-32003, "Forbidden: missing required scope items:read");
  }

  if (uri === "typica://recent") {
    const conditions = ["deleted_at IS NULL", "encryption_mode = 'none'"];
    const bindings: string[] = [];
    if (auth.folderScope !== null) {
      if (auth.folderScope.length === 0) {
        return {
          contents: [
            {
              uri,
              mimeType: "application/json",
              text: JSON.stringify({ items: [] }),
            },
          ],
        };
      }
      const placeholders = auth.folderScope.map(() => "?").join(", ");
      conditions.push(`folder_id IN (${placeholders})`);
      bindings.push(...auth.folderScope);
    }

    const rows = await env.DB.prepare(
      `SELECT id, folder_id, kind, mime_type, title, byte_size, revision, updated_at FROM items WHERE ${conditions.join(" AND ")} ORDER BY updated_at DESC LIMIT 20`,
    )
      .bind(...bindings)
      .all<{
        id: string;
        folder_id: string | null;
        kind: string;
        mime_type: string;
        title: string;
        byte_size: number;
        revision: number;
        updated_at: number;
      }>();

    return {
      contents: [
        {
          uri,
          mimeType: "application/json",
          text: JSON.stringify({ items: rows.results }),
        },
      ],
    };
  }

  const itemMatch = /^typica:\/\/items\/([^/]+)$/.exec(uri);
  if (itemMatch) {
    const itemId = decodeURIComponent(itemMatch[1]);
    const row = await fetchItemRow(env.DB, itemId);
    if (!row || row.deleted_at !== null) {
      throw new McpProtocolError(-32002, "Resource not found");
    }
    if (!isFolderAllowed(auth, row.folder_id)) {
      throw new McpProtocolError(-32003, "Forbidden: folder access denied");
    }
    if (row.encryption_mode !== "none") {
      throw new McpProtocolError(-32003, "Forbidden: encrypted vault items are excluded from remote MCP");
    }

    const loaded = await loadReadableItemContent(env, row);
    const tags = await loadItemTagNames(env.DB, row.id);
    return {
      contents: [
        {
          uri,
          mimeType: "application/json",
          text: JSON.stringify({
            id: row.id,
            folder_id: row.folder_id,
            kind: row.kind,
            mime_type: row.mime_type,
            title: row.title,
            content_inline: loaded.text,
            extracted_text: row.extracted_text,
            blob_sha256: row.blob_sha256,
            byte_size: row.byte_size,
            metadata: parseJsonObject(row.metadata_json),
            tags,
            revision: row.revision,
            updated_at: row.updated_at,
          }),
        },
      ],
    };
  }

  const folderMatch = /^typica:\/\/folders\/([^/]+)$/.exec(uri);
  if (folderMatch) {
    const folderId = decodeURIComponent(folderMatch[1]);
    if (!isFolderAllowed(auth, folderId)) {
      throw new McpProtocolError(-32003, "Forbidden: folder access denied");
    }
    const folder = await env.DB.prepare(
      "SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at FROM folders WHERE id = ?",
    )
      .bind(folderId)
      .first<{
        id: string;
        parent_id: string | null;
        name: string;
        icon: string | null;
        sort_order: number;
        is_vault: number;
        ai_index_policy: string;
        created_at: number;
        updated_at: number;
        deleted_at: number | null;
      }>();

    if (!folder || folder.deleted_at !== null) {
      throw new McpProtocolError(-32002, "Folder not found");
    }

    const items = await env.DB.prepare(
      "SELECT id, kind, mime_type, title, byte_size, revision, updated_at FROM items WHERE folder_id = ? AND deleted_at IS NULL AND encryption_mode = 'none' ORDER BY updated_at DESC LIMIT 200",
    )
      .bind(folderId)
      .all<{
        id: string;
        kind: string;
        mime_type: string;
        title: string;
        byte_size: number;
        revision: number;
        updated_at: number;
      }>();

    return {
      contents: [
        {
          uri,
          mimeType: "application/json",
          text: JSON.stringify({
            folder: {
              id: folder.id,
              parent_id: folder.parent_id,
              name: folder.name,
              icon: folder.icon,
              sort_order: folder.sort_order,
              is_vault: folder.is_vault === 1,
              ai_index_policy: folder.ai_index_policy,
              created_at: folder.created_at,
              updated_at: folder.updated_at,
            },
            items: items.results,
          }),
        },
      ],
    };
  }

  throw new McpProtocolError(-32002, `Unknown resource URI: ${uri}`);
}

export async function handleMcpJsonRpcRequest(
  env: Cloudflare.Env,
  auth: AuthContext,
  rawRequest: unknown,
): Promise<JsonRpcResponse | null> {
  if (rawRequest === null || typeof rawRequest !== "object" || Array.isArray(rawRequest)) {
    return {
      jsonrpc: "2.0",
      id: null,
      error: { code: -32600, message: "Invalid JSON-RPC request" },
    };
  }

  const req = rawRequest as Record<string, unknown>;
  const hasId = Object.prototype.hasOwnProperty.call(req, "id") && req.id !== undefined && req.id !== null;
  const id = hasId ? (req.id as JsonRpcId) : null;

  if (req.jsonrpc !== "2.0" || typeof req.method !== "string" || req.method.length === 0) {
    return {
      jsonrpc: "2.0",
      id,
      error: { code: -32600, message: "Invalid JSON-RPC 2.0 envelope" },
    };
  }

  if (id === null) {
    return null;
  }

  const method = req.method;
  const params =
    req.params !== undefined && req.params !== null && typeof req.params === "object" && !Array.isArray(req.params)
      ? (req.params as Record<string, unknown>)
      : {};

  try {
    switch (method) {
      case "initialize":
        return {
          jsonrpc: "2.0",
          id,
          result: {
            protocolVersion: mcpSchema.protocolVersion,
            capabilities: {
              tools: { listChanged: false },
              resources: { subscribe: false, listChanged: false },
            },
            serverInfo: mcpSchema.serverInfo,
          },
        };

      case "ping":
        return { jsonrpc: "2.0", id, result: {} };

      case "tools/list":
        return {
          jsonrpc: "2.0",
          id,
          result: {
            tools: mcpSchema.tools.map((tool) => ({
              name: tool.name,
              description: tool.description,
              inputSchema: tool.inputSchema,
              annotations: tool.annotations,
            })),
          },
        };

      case "tools/call": {
        const toolName = typeof params.name === "string" ? params.name : "";
        if (!toolName) {
          throw new McpProtocolError(-32602, "tools/call requires a tool name");
        }
        try {
          const toolOutput = await executeMcpTool(env, auth, toolName, params.arguments);
          return {
            jsonrpc: "2.0",
            id,
            result: toolJsonResult(toolOutput),
          };
        } catch (error) {
          if (error instanceof McpToolExecutionError) {
            return {
              jsonrpc: "2.0",
              id,
              result: toolErrorResult(error.message),
            };
          }
          throw error;
        }
      }

      case "resources/list":
        return {
          jsonrpc: "2.0",
          id,
          result: {
            resources: mcpSchema.resources
              .filter((r) => !r.uri.includes("{"))
              .map((r) => ({
                uri: r.uri,
                name: r.name,
                description: r.description,
                mimeType: r.mimeType,
              })),
          },
        };

      case "resources/templates/list":
        return {
          jsonrpc: "2.0",
          id,
          result: {
            resourceTemplates: mcpSchema.resourceTemplates,
          },
        };

      case "resources/read": {
        const uri = typeof params.uri === "string" ? params.uri : "";
        if (!uri) {
          throw new McpProtocolError(-32602, "resources/read requires uri");
        }
        const readResult = await readMcpResource(env, auth, uri);
        return {
          jsonrpc: "2.0",
          id,
          result: readResult,
        };
      }

      default:
        throw new McpProtocolError(-32601, `Method not found: ${method}`);
    }
  } catch (error) {
    if (error instanceof McpProtocolError) {
      return {
        jsonrpc: "2.0",
        id,
        error: { code: error.code, message: error.message },
      };
    }
    return {
      jsonrpc: "2.0",
      id,
      error: {
        code: -32603,
        message: error instanceof Error ? error.message : "Internal server error",
      },
    };
  }
}
