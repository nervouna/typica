import {
  applyD1Migrations,
  createExecutionContext,
  createMessageBatch,
  getQueueResult,
  waitOnExecutionContext,
  type D1Migration,
} from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { sha256Hex } from "../src/auth/index";
import worker, { app } from "../src/index";
import mcpSchema from "../../specs/mcp-schema.json";

interface TestEnv extends Cloudflare.Env {
  TEST_MIGRATIONS: D1Migration[];
}

const testEnv = env as TestEnv;
const TEST_BOOTSTRAP_SECRET = testEnv.BOOTSTRAP_SECRET ?? "test-bootstrap-secret-1234";

async function resetAllTables() {
  await testEnv.DB.batch([
    testEnv.DB.prepare("DELETE FROM public_shares"),
    testEnv.DB.prepare("DELETE FROM item_links"),
    testEnv.DB.prepare("DELETE FROM item_tags"),
    testEnv.DB.prepare("DELETE FROM item_revisions"),
    testEnv.DB.prepare("DELETE FROM items_fts"),
    testEnv.DB.prepare("DELETE FROM items"),
    testEnv.DB.prepare("DELETE FROM blob_grants"),
    testEnv.DB.prepare("DELETE FROM blobs"),
    testEnv.DB.prepare("DELETE FROM tags"),
    testEnv.DB.prepare("DELETE FROM folders"),
    testEnv.DB.prepare("DELETE FROM config_entries"),
    testEnv.DB.prepare("DELETE FROM sync_log"),
    testEnv.DB.prepare("DELETE FROM auth_rate_limits"),
    testEnv.DB.prepare("DELETE FROM auth_challenges"),
    testEnv.DB.prepare("DELETE FROM auth_passkeys"),
    testEnv.DB.prepare("DELETE FROM auth_tokens"),
    testEnv.DB.prepare("DELETE FROM auth_owner"),
  ]);
}

async function setupOwnerAndToken(): Promise<string> {
  const response = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Bootstrap-Secret": TEST_BOOTSTRAP_SECRET,
    },
    body: JSON.stringify({
      username: "owner",
      password: "correct-horse-battery-staple",
      device_name: "Test Runner",
    }),
  });
  expect(response.status).toBe(201);
  const body = await response.json<{ token: string }>();
  return body.token;
}

async function createScopedToken(
  ownerToken: string,
  payload: {
    name: string;
    token_type?: "pat" | "mcp";
    scopes: string[];
    folder_scope?: string[] | null;
  },
): Promise<string> {
  const response = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${ownerToken}`,
    },
    body: JSON.stringify({
      name: payload.name,
      token_type: payload.token_type ?? "pat",
      scopes: payload.scopes,
      folder_scope: payload.folder_scope ?? null,
    }),
  });
  expect(response.status).toBe(201);
  const body = await response.json<{ token: string }>();
  return body.token;
}

async function apiJson<T>(
  path: string,
  options: {
    method?: string;
    token?: string;
    body?: unknown;
    headers?: Record<string, string>;
    customEnv?: Cloudflare.Env;
  } = {},
): Promise<{ status: number; data: T; headers: Headers }> {
  const headers: Record<string, string> = { ...(options.headers ?? {}) };
  if (options.token) {
    headers.Authorization = `Bearer ${options.token}`;
  }
  if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
  }
  const request = new Request(`http://localhost:8787${path}`, {
    method: options.method ?? "GET",
    headers,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });
  const response = options.customEnv
    ? await app.fetch(request, options.customEnv, createExecutionContext())
    : await exports.default.fetch(request);
  const text = await response.text();
  const data = (text.length > 0 ? JSON.parse(text) : {}) as T;
  return { status: response.status, data, headers: response.headers };
}

async function mcpRpc<T = Record<string, unknown>>(
  token: string,
  method: string,
  params?: Record<string, unknown>,
  options: { id?: number | string | null; sessionId?: string; customEnv?: Cloudflare.Env } = {},
): Promise<{
  status: number;
  data: { jsonrpc?: string; id?: number | string | null; result?: T; error?: { code: number; message: string } };
  headers: Headers;
}> {
  const headers: Record<string, string> = {
    Authorization: `Bearer ${token}`,
    "Content-Type": "application/json",
  };
  if (options.sessionId) {
    headers["Mcp-Session-Id"] = options.sessionId;
  }
  const payload: Record<string, unknown> = {
    jsonrpc: "2.0",
    method,
  };
  if (options.id !== null) {
    payload.id = options.id ?? 1;
  }
  if (params !== undefined) {
    payload.params = params;
  }
  const request = new Request("http://localhost:8787/mcp", {
    method: "POST",
    headers,
    body: JSON.stringify(payload),
  });
  const response = options.customEnv
    ? await app.fetch(request, options.customEnv, createExecutionContext())
    : await exports.default.fetch(request);
  const text = await response.text();
  const data = (text.length > 0 ? JSON.parse(text) : {}) as {
    jsonrpc?: string;
    id?: number | string | null;
    result?: T;
    error?: { code: number; message: string };
  };
  return { status: response.status, data, headers: response.headers };
}

function createMockVectorize() {
  const store = new Map<
    string,
    { id: string; values: number[]; metadata?: Record<string, VectorizeVectorMetadata> }
  >();
  let queryOverride:
    | ((vector: number[], options?: VectorizeQueryOptions) => Promise<VectorizeMatches>)
    | null = null;

  const mock: Vectorize = {
    describe: async () => ({
      dimensions: 4,
      vectorsCount: store.size,
      config: { dimensions: 4, metric: "cosine" },
    }),
    query: async (vector: VectorFloatArray | number[], options?: VectorizeQueryOptions) => {
      if (queryOverride) {
        return queryOverride(Array.from(vector), options);
      }
      const q = Array.from(vector);
      const qNorm = Math.hypot(...q) || 1;
      const scored = Array.from(store.values())
        .map((entry) => {
          const vNorm = Math.hypot(...entry.values) || 1;
          let dot = 0;
          for (let i = 0; i < Math.min(q.length, entry.values.length); i += 1) {
            dot += q[i] * entry.values[i];
          }
          return {
            id: entry.id,
            score: dot / (qNorm * vNorm),
            metadata: entry.metadata,
          };
        })
        .sort((a, b) => b.score - a.score)
        .slice(0, options?.topK ?? 10);
      return { matches: scored, count: scored.length };
    },
    insert: async (vectors: VectorizeVector[]) => {
      for (const v of vectors) {
        store.set(v.id, { id: v.id, values: Array.from(v.values), metadata: v.metadata });
      }
      return { mutationId: "mut-insert" };
    },
    upsert: async (vectors: VectorizeVector[]) => {
      for (const v of vectors) {
        store.set(v.id, { id: v.id, values: Array.from(v.values), metadata: v.metadata });
      }
      return { mutationId: "mut-upsert" };
    },
    deleteByIds: async (ids: string[]) => {
      for (const id of ids) {
        store.delete(id);
      }
      return { mutationId: "mut-delete" };
    },
    getByIds: async (ids: string[]) =>
      ids
        .map((id) => store.get(id))
        .filter((v): v is NonNullable<typeof v> => Boolean(v)),
  } as unknown as Vectorize;

  return {
    vec: mock,
    store,
    setQueryOverride(
      fn: (vector: number[], options?: VectorizeQueryOptions) => Promise<VectorizeMatches>,
    ) {
      queryOverride = fn;
    },
  };
}

function deterministicEmbedding(text: string): number[] {
  const lower = text.toLowerCase();
  return [
    lower.includes("neural") || lower.includes("ai") || lower.includes("人工") ? 1 : 0.1,
    lower.includes("coffee") || lower.includes("typica") || lower.includes("咖啡") ? 1 : 0.1,
    lower.includes("audio") || lower.includes("whisper") || lower.includes("podcast") ? 1 : 0.1,
    lower.includes("image") || lower.includes("ocr") || lower.includes("diagram") ? 1 : 0.1,
  ];
}

function createMockAi(options: {
  transcript?: string;
  caption?: string;
  embedFn?: (texts: string[]) => number[][];
} = {}): Ai {
  return {
    run: async (model: string, input: Record<string, unknown>) => {
      if (model.includes("bge-m3")) {
        const texts = Array.isArray(input.text) ? (input.text as string[]) : [String(input.text ?? "")];
        const data = options.embedFn ? options.embedFn(texts) : texts.map(deterministicEmbedding);
        return { data };
      }
      if (model.includes("whisper")) {
        return { text: options.transcript ?? "Transcribed audio about Typica architecture" };
      }
      if (model.includes("vision") || model.includes("llava")) {
        return { response: options.caption ?? "Diagram showing Cloudflare Worker OCR text" };
      }
      throw new Error(`Unexpected AI model: ${model}`);
    },
  } as unknown as Ai;
}

async function uploadAndCommitBlob(
  ownerToken: string,
  bytes: Uint8Array,
  mimeType: string,
): Promise<string> {
  const hashBuffer = await crypto.subtle.digest("SHA-256", bytes);
  const sha = Array.from(new Uint8Array(hashBuffer))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
  const uploadRes = await exports.default.fetch(`http://localhost:8787/v1/blobs/upload/${sha}`, {
    method: "PUT",
    headers: {
      "Content-Type": mimeType,
      Authorization: `Bearer ${ownerToken}`,
    },
    body: bytes,
  });
  expect([200, 201]).toContain(uploadRes.status);
  const commitRes = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${ownerToken}`,
    },
    body: JSON.stringify({
      sha256: sha,
      mime_type: mimeType,
      byte_size: bytes.byteLength,
      is_encrypted: false,
    }),
  });
  expect([200, 201]).toContain(commitRes.status);
  return sha;
}

beforeAll(async () => {
  await applyD1Migrations(testEnv.DB, testEnv.TEST_MIGRATIONS);
});

beforeEach(async () => {
  await resetAllTables();
  vi.restoreAllMocks();
});

describe("CJK Bigram FTS5 and Hybrid RRF Search (POST /v1/search)", () => {
  it("indexes CJK bigrams on writes and supports substring matching with graceful FTS5 fallback", async () => {
    const ownerToken = await setupOwnerAndToken();

    const cjkItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "markdown",
        title: "人工智能与大语言模型",
        content_inline: "Typica支持中文笔记检索以及日本語テスト和한국어검색。",
        tags: ["中文标签"],
      },
    });
    expect(cjkItem.status).toBe(201);

    const falsePairItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "markdown",
        title: "人际关系",
        content_inline: "模型训练基础，没有连续出现的关键词。",
      },
    });
    expect(falsePairItem.status).toBe(201);

    const listSearch = await apiJson<{ items: Array<{ id: string }> }>(
      `/v1/items?q=${encodeURIComponent("语言模型")}`,
      { token: ownerToken },
    );
    expect(listSearch.status).toBe(200);
    expect(listSearch.data.items.map((i) => i.id)).toEqual([cjkItem.data.id]);

    const fallbackSearch = await apiJson<{
      mode_used: string;
      degraded: boolean;
      results: Array<{ item_id: string; snippet: string; fts_rank: number | null }>;
    }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "中文笔记" },
    });
    expect(fallbackSearch.status).toBe(200);
    expect(fallbackSearch.data.mode_used).toBe("fts5_only");
    expect(fallbackSearch.data.degraded).toBe(true);
    expect(fallbackSearch.data.results.map((r) => r.item_id)).toEqual([cjkItem.data.id]);
    expect(fallbackSearch.data.results[0].fts_rank).toBe(1);
    expect(fallbackSearch.data.results[0].snippet).toContain("中文笔记");

    const noFalsePositive = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "人工模型" },
    });
    expect(noFalsePositive.status).toBe(200);
    expect(noFalsePositive.data.results).toHaveLength(0);

    const jaSearch = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "日本語テスト" },
    });
    expect(jaSearch.status).toBe(200);
    expect(jaSearch.data.results.map((r) => r.item_id)).toEqual([cjkItem.data.id]);

    const koSearch = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "한국어" },
    });
    expect(koSearch.status).toBe(200);
    expect(koSearch.data.results.map((r) => r.item_id)).toEqual([cjkItem.data.id]);
  });

  it("fuses D1 FTS5 and Vectorize hits via RRF, applies filters, enforces scopes, and excludes e2ee_v1", async () => {
    const ownerToken = await setupOwnerAndToken();
    const folderAllowed = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Research" },
    });
    const folderBlocked = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Private" },
    });

    const bothItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderAllowed.data.id,
        kind: "markdown",
        title: "Coffee Roasts",
        content_inline: "Typica arabica coffee heirloom guide",
        tags: ["coffee", "roast"],
      },
    });
    const ftsOnlyItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderAllowed.data.id,
        kind: "plaintext",
        title: "Brew Log",
        content_inline: "Typica extraction notes",
        tags: ["coffee"],
      },
    });
    const semanticOnlyItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderAllowed.data.id,
        kind: "markdown",
        title: "Semantic Roast Note",
        content_inline: "Single origin beans from mountain farms",
        tags: ["coffee", "roast"],
      },
    });
    const blockedFolderItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderBlocked.data.id,
        kind: "markdown",
        title: "Hidden Coffee",
        content_inline: "Typica secret roast",
        tags: ["coffee"],
      },
    });
    const vaultItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderAllowed.data.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "Typica vault secret ciphertext",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n", wrapped_dek: "d", key_id: "k" },
      },
    });

    const mockVec = createMockVectorize();
    mockVec.setQueryOverride(async () => ({
      count: 4,
      matches: [
        {
          id: `${vaultItem.data.id}#0`,
          score: 0.99,
          metadata: { item_id: vaultItem.data.id, kind: "markdown", folder_id: folderAllowed.data.id, chunk_index: 0 },
        },
        {
          id: `${blockedFolderItem.data.id}#0`,
          score: 0.95,
          metadata: { item_id: blockedFolderItem.data.id, kind: "markdown", folder_id: folderBlocked.data.id, chunk_index: 0 },
        },
        {
          id: `${bothItem.data.id}#0`,
          score: 0.91,
          metadata: { item_id: bothItem.data.id, kind: "markdown", folder_id: folderAllowed.data.id, chunk_index: 0 },
        },
        {
          id: `${semanticOnlyItem.data.id}#0`,
          score: 0.88,
          metadata: { item_id: semanticOnlyItem.data.id, kind: "markdown", folder_id: folderAllowed.data.id, chunk_index: 0 },
        },
      ],
    }));

    const customEnv: Cloudflare.Env = {
      ...testEnv,
      AI: createMockAi(),
      VEC: mockVec.vec,
    };

    const readOnlyNoSearch = await createScopedToken(ownerToken, {
      name: "No Search",
      scopes: ["items:read"],
    });
    const scopeDenied = await apiJson<{ error: string }>("/v1/search", {
      method: "POST",
      token: readOnlyNoSearch,
      body: { query: "Typica" },
      customEnv,
    });
    expect(scopeDenied.status).toBe(403);

    const scopedSearchToken = await createScopedToken(ownerToken, {
      name: "Scoped Search",
      scopes: ["search"],
      folder_scope: [folderAllowed.data.id],
    });

    const folderDenied = await apiJson<{ error: string }>("/v1/search", {
      method: "POST",
      token: scopedSearchToken,
      body: { query: "Typica", folder_id: folderBlocked.data.id },
      customEnv,
    });
    expect(folderDenied.status).toBe(403);

    const hybridRes = await apiJson<{
      mode_used: string;
      degraded: boolean;
      results: Array<{
        item_id: string;
        score: number;
        fts_rank: number | null;
        vector_rank: number | null;
      }>;
    }>("/v1/search", {
      method: "POST",
      token: scopedSearchToken,
      body: { query: "Typica" },
      customEnv,
    });
    expect(hybridRes.status).toBe(200);
    expect(hybridRes.data.mode_used).toBe("hybrid");
    expect(hybridRes.data.degraded).toBe(false);
    const ids = hybridRes.data.results.map((r) => r.item_id);
    expect(ids).not.toContain(vaultItem.data.id);
    expect(ids).not.toContain(blockedFolderItem.data.id);
    expect(ids[0]).toBe(bothItem.data.id);
    expect(ids).toContain(ftsOnlyItem.data.id);
    expect(ids).toContain(semanticOnlyItem.data.id);

    const filteredRes = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: scopedSearchToken,
      body: {
        query: "Typica",
        kind: "markdown",
        folder_id: folderAllowed.data.id,
        tags: ["roast"],
        date_range: { from: Date.now() - 60_000, to: Date.now() + 60_000 },
      },
      customEnv,
    });
    expect(filteredRes.status).toBe(200);
    expect(filteredRes.data.results.map((r) => r.item_id)).toEqual([
      bothItem.data.id,
      semanticOnlyItem.data.id,
    ]);
  });
});

describe("Streamable HTTP MCP server (/mcp) and specs/mcp-schema.json", () => {
  it("registers all 12 canonical tools and 3 resources, enforces auth/scopes/folders, and excludes e2ee_v1", async () => {
    const schemaTools = mcpSchema.tools.map((t) => t.name);
    expect(schemaTools).toEqual([
      "search_items",
      "get_item",
      "read_item_slice",
      "list_items",
      "list_folders",
      "list_tags",
      "create_item",
      "update_item",
      "delete_item",
      "get_backlinks",
      "list_revisions",
      "restore_revision",
    ]);
    expect(mcpSchema.resources.map((r) => r.uri)).toEqual([
      "typica://items/{id}",
      "typica://folders/{id}",
      "typica://recent",
    ]);

    const unauthPost = await exports.default.fetch("http://localhost:8787/mcp", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize" }),
    });
    expect(unauthPost.status).toBe(401);

    const unauthGet = await exports.default.fetch("http://localhost:8787/mcp");
    expect(unauthGet.status).toBe(401);

    const ownerToken = await setupOwnerAndToken();
    const allowedFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "MCP Workspace" },
    });
    const blockedFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Hidden Folder" },
    });

    const mcpToken = await createScopedToken(ownerToken, {
      name: "ClaudeDesktop",
      token_type: "mcp",
      scopes: ["items:read", "items:write", "search"],
      folder_scope: [allowedFolder.data.id],
    });
    const readOnlyMcpToken = await createScopedToken(ownerToken, {
      name: "ReadOnlyAgent",
      token_type: "mcp",
      scopes: ["items:read"],
      folder_scope: [allowedFolder.data.id],
    });

    const initRes = await mcpRpc<{
      protocolVersion: string;
      capabilities: Record<string, unknown>;
      serverInfo: { name: string; version: string };
    }>(mcpToken, "initialize", {
      protocolVersion: "2025-03-26",
      capabilities: {},
      clientInfo: { name: "vitest", version: "1.0.0" },
    });
    expect(initRes.status).toBe(200);
    expect(initRes.data.result?.serverInfo.name).toBe("typica");
    const sessionId = initRes.headers.get("Mcp-Session-Id");
    expect(sessionId).toBeTruthy();

    const notifyRes = await mcpRpc(mcpToken, "notifications/initialized", undefined, {
      id: null,
      sessionId: sessionId ?? undefined,
    });
    expect(notifyRes.status).toBe(202);

    const toolsList = await mcpRpc<{ tools: Array<{ name: string }> }>(mcpToken, "tools/list", {}, {
      sessionId: sessionId ?? undefined,
    });
    expect(toolsList.status).toBe(200);
    expect(toolsList.data.result?.tools.map((t) => t.name)).toEqual(schemaTools);

    const resList = await mcpRpc<{ resources: Array<{ uri: string }> }>(
      mcpToken,
      "resources/list",
      {},
      { sessionId: sessionId ?? undefined },
    );
    expect(resList.status).toBe(200);
    expect(resList.data.result?.resources.map((r) => r.uri)).toContain("typica://recent");

    const tmplList = await mcpRpc<{ resourceTemplates: Array<{ uriTemplate: string }> }>(
      mcpToken,
      "resources/templates/list",
      {},
      { sessionId: sessionId ?? undefined },
    );
    expect(tmplList.status).toBe(200);
    expect(tmplList.data.result?.resourceTemplates.map((r) => r.uriTemplate)).toEqual([
      "typica://items/{id}",
      "typica://folders/{id}",
    ]);

    const vaultItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: allowedFolder.data.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "secret-mcp-excluded",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n", wrapped_dek: "d", key_id: "k" },
      },
    });
    const hiddenItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: blockedFolder.data.id,
        kind: "markdown",
        title: "Out of Scope",
        content_inline: "restricted content",
      },
    });

    const writeDenied = await mcpRpc(readOnlyMcpToken, "tools/call", {
      name: "create_item",
      arguments: {
        folder_id: allowedFolder.data.id,
        kind: "markdown",
        title: "Denied",
        content_inline: "no",
      },
    });
    expect(writeDenied.data.error?.code).toBe(-32003);

    const searchDenied = await mcpRpc(readOnlyMcpToken, "tools/call", {
      name: "search_items",
      arguments: { query: "test" },
    });
    expect(searchDenied.data.error?.code).toBe(-32003);

    const createdTarget = await mcpRpc<{ content: Array<{ text: string }> }>(
      mcpToken,
      "tools/call",
      {
        name: "create_item",
        arguments: {
          folder_id: allowedFolder.data.id,
          kind: "markdown",
          title: "目标笔记",
          content_inline: "第一行内容",
          tags: ["mcp-tag"],
        },
      },
    );
    expect(createdTarget.status).toBe(200);
    const targetObj = JSON.parse(createdTarget.data.result!.content[0].text) as {
      id: string;
      revision: number;
    };

    const createdNote = await mcpRpc<{ content: Array<{ text: string }> }>(
      mcpToken,
      "tools/call",
      {
        name: "create_item",
        arguments: {
          folder_id: allowedFolder.data.id,
          kind: "markdown",
          title: "混合搜索设计",
          content_inline: `Line 1\nLine 2\nLine 3 [[${targetObj.id}]]`,
          tags: ["mcp-tag"],
        },
      },
    );
    const noteObj = JSON.parse(createdNote.data.result!.content[0].text) as {
      id: string;
      revision: number;
    };

    const appendRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "update_item",
      arguments: {
        id: noteObj.id,
        mode: "append",
        content: "\nLine 4 appended",
      },
    });
    const afterAppend = JSON.parse(appendRes.data.result!.content[0].text) as {
      revision: number;
      content_inline: string;
    };
    expect(afterAppend.revision).toBe(2);
    expect(afterAppend.content_inline).toContain("Line 4 appended");

    const prependRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "update_item",
      arguments: {
        id: noteObj.id,
        mode: "prepend",
        content: "Line 0 prepended\n",
      },
    });
    const afterPrepend = JSON.parse(prependRes.data.result!.content[0].text) as {
      revision: number;
      content_inline: string;
    };
    expect(afterPrepend.content_inline.startsWith("Line 0 prepended\n")).toBe(true);

    const replaceRangeRes = await mcpRpc<{ content: Array<{ text: string }> }>(
      mcpToken,
      "tools/call",
      {
        name: "update_item",
        arguments: {
          id: noteObj.id,
          mode: "replace_range",
          start_line: 2,
          end_line: 3,
          content: "Replaced 1-2",
        },
      },
    );
    const afterReplaceRange = JSON.parse(replaceRangeRes.data.result!.content[0].text) as {
      revision: number;
      content_inline: string;
    };
    expect(afterReplaceRange.content_inline).toContain("Replaced 1-2");

    const jsonCreated = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "create_item",
      arguments: {
        folder_id: allowedFolder.data.id,
        kind: "json",
        title: "Config JSON",
        content_inline: JSON.stringify({ theme: "light", nested: { count: 1 } }),
      },
    });
    const jsonObj = JSON.parse(jsonCreated.data.result!.content[0].text) as { id: string };

    const jsonPatchRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "update_item",
      arguments: {
        id: jsonObj.id,
        mode: "json_patch",
        patch: [
          { op: "replace", path: "/theme", value: "dark" },
          { op: "add", path: "/nested/enabled", value: true },
        ],
      },
    });
    const afterPatch = JSON.parse(jsonPatchRes.data.result!.content[0].text) as {
      content_inline: string;
    };
    expect(JSON.parse(afterPatch.content_inline)).toEqual({
      theme: "dark",
      nested: { count: 1, enabled: true },
    });

    const jsonSlice = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "read_item_slice",
      arguments: {
        id: jsonObj.id,
        mode: "jsonpath",
        jsonpath: "$.theme",
      },
    });
    expect(JSON.parse(jsonSlice.data.result!.content[0].text).matches).toEqual(["dark"]);

    const xmlItem = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "create_item",
      arguments: {
        folder_id: allowedFolder.data.id,
        kind: "xml",
        title: "Catalog XML",
        content_inline: "<catalog><book id='b1'><title>Typica Guide</title></book></catalog>",
      },
    });
    const xmlObj = JSON.parse(xmlItem.data.result!.content[0].text) as { id: string };
    const xmlSlice = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "read_item_slice",
      arguments: {
        id: xmlObj.id,
        mode: "xml",
        xpath: "//book[@id='b1']/title",
      },
    });
    expect(JSON.parse(xmlSlice.data.result!.content[0].text).matches[0].text).toBe("Typica Guide");

    const largeItem = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "create_item",
      arguments: {
        folder_id: allowedFolder.data.id,
        kind: "plaintext",
        title: "Large Doc",
        content_inline: "0123456789".repeat(2000),
      },
    });
    const largeObj = JSON.parse(largeItem.data.result!.content[0].text) as { id: string };
    const truncatedGet = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "get_item",
      arguments: { id: largeObj.id, offset: 10, limit: 25 },
    });
    const truncatedBody = JSON.parse(truncatedGet.data.result!.content[0].text) as {
      truncated: boolean;
      total_chars: number;
      content_inline: string;
      next_offset: number;
      hint: string;
    };
    expect(truncatedBody.truncated).toBe(true);
    expect(truncatedBody.total_chars).toBe(20000);
    expect(truncatedBody.content_inline).toHaveLength(25);
    expect(truncatedBody.next_offset).toBe(35);
    expect(truncatedBody.hint).toBeTruthy();

    const searchMcp = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "search_items",
      arguments: { query: "混合搜索" },
    });
    const searchData = JSON.parse(searchMcp.data.result!.content[0].text) as {
      results: Array<{ item_id: string }>;
    };
    expect(searchData.results.map((r) => r.item_id)).toEqual([noteObj.id]);

    const listItemsRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "list_items",
      arguments: {},
    });
    const listedIds = (
      JSON.parse(listItemsRes.data.result!.content[0].text) as { items: Array<{ id: string }> }
    ).items.map((i) => i.id);
    expect(listedIds).not.toContain(vaultItem.data.id);
    expect(listedIds).not.toContain(hiddenItem.data.id);

    const listFoldersRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "list_folders",
      arguments: {},
    });
    const listedFolders = (
      JSON.parse(listFoldersRes.data.result!.content[0].text) as { folders: Array<{ id: string }> }
    ).folders.map((f) => f.id);
    expect(listedFolders).toEqual([allowedFolder.data.id]);

    const listTagsRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "list_tags",
      arguments: {},
    });
    expect(
      (JSON.parse(listTagsRes.data.result!.content[0].text) as { tags: Array<{ name: string }> }).tags.map(
        (t) => t.name,
      ),
    ).toContain("mcp-tag");

    const backlinksRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "get_backlinks",
      arguments: { id: targetObj.id },
    });
    const backlinksData = JSON.parse(backlinksRes.data.result!.content[0].text) as {
      backlinks: Array<{ source_item_id: string }>;
    };
    expect(backlinksData.backlinks.map((b) => b.source_item_id)).toEqual([noteObj.id]);

    const revsRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "list_revisions",
      arguments: { id: noteObj.id },
    });
    const revsData = JSON.parse(revsRes.data.result!.content[0].text) as {
      revisions: Array<{ revision: number; actor: string }>;
    };
    expect(revsData.revisions[0].actor).toBe("mcp:ClaudeDesktop");

    const restoreRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "restore_revision",
      arguments: { id: noteObj.id, revision: 1 },
    });
    const restoredItem = JSON.parse(restoreRes.data.result!.content[0].text) as {
      revision: number;
      content_inline: string;
    };
    expect(restoredItem.revision).toBe(5);
    expect(restoredItem.content_inline).toContain("Line 1");

    const e2eeGet = await mcpRpc<{ isError?: boolean }>(mcpToken, "tools/call", {
      name: "get_item",
      arguments: { id: vaultItem.data.id },
    });
    expect(Boolean(e2eeGet.data.error || e2eeGet.data.result?.isError)).toBe(true);

    const hiddenGet = await mcpRpc<{ isError?: boolean }>(mcpToken, "tools/call", {
      name: "get_item",
      arguments: { id: hiddenItem.data.id },
    });
    expect(hiddenGet.data.error?.code).toBe(-32003);

    const deleteRes = await mcpRpc<{ content: Array<{ text: string }> }>(mcpToken, "tools/call", {
      name: "delete_item",
      arguments: { id: largeObj.id },
    });
    const deleteBody = JSON.parse(deleteRes.data.result!.content[0].text) as {
      ok: boolean;
      permanent: boolean;
    };
    expect(deleteBody.ok).toBe(true);
    expect(deleteBody.permanent).toBe(false);

    const readItemRes = await mcpRpc<{ contents: Array<{ uri: string; text: string }> }>(
      mcpToken,
      "resources/read",
      { uri: `typica://items/${targetObj.id}` },
    );
    expect(readItemRes.status).toBe(200);
    expect(readItemRes.data.result?.contents[0].text).toContain("目标笔记");

    const readFolderRes = await mcpRpc<{ contents: Array<{ uri: string; text: string }> }>(
      mcpToken,
      "resources/read",
      { uri: `typica://folders/${allowedFolder.data.id}` },
    );
    expect(readFolderRes.status).toBe(200);
    const folderPayload = JSON.parse(readFolderRes.data.result!.contents[0].text) as {
      items: Array<{ id: string }>;
    };
    expect(folderPayload.items.map((i) => i.id)).not.toContain(vaultItem.data.id);

    const readRecentRes = await mcpRpc<{ contents: Array<{ uri: string; text: string }> }>(
      mcpToken,
      "resources/read",
      { uri: "typica://recent" },
    );
    expect(readRecentRes.status).toBe(200);
    const recentPayload = JSON.parse(readRecentRes.data.result!.contents[0].text) as {
      items: Array<{ id: string }>;
    };
    expect(recentPayload.items.map((i) => i.id)).not.toContain(vaultItem.data.id);
    expect(recentPayload.items.map((i) => i.id)).not.toContain(hiddenItem.data.id);

    const readE2eeResource = await mcpRpc(mcpToken, "resources/read", {
      uri: `typica://items/${vaultItem.data.id}`,
    });
    expect(readE2eeResource.data.error).toBeDefined();

    const getMcp = await exports.default.fetch("http://localhost:8787/mcp", {
      method: "GET",
      headers: { Authorization: `Bearer ${mcpToken}`, Accept: "text/event-stream" },
    });
    expect(getMcp.status).toBe(200);
    expect(getMcp.headers.get("Content-Type")).toContain("text/event-stream");
    await getMcp.text();

    const delMcp = await exports.default.fetch("http://localhost:8787/mcp", {
      method: "DELETE",
      headers: { Authorization: `Bearer ${mcpToken}`, "Mcp-Session-Id": sessionId! },
    });
    expect(delMcp.status).toBe(200);
  });
});

describe("Multimodal AI Queue pipeline and toggles (POST /v1/ai/reindex/:id)", () => {
  it("enforces global and folder ai_index_policy toggles and excludes e2ee_v1", async () => {
    const ownerToken = await setupOwnerAndToken();
    const sentMessages: unknown[] = [];
    const customEnv: Cloudflare.Env = {
      ...testEnv,
      AI_QUEUE: {
        send: async (msg: unknown) => {
          sentMessages.push(msg);
        },
        sendBatch: async () => {},
      } as unknown as Queue<unknown>,
      AI: createMockAi(),
      VEC: createMockVectorize().vec,
    };

    const disabledFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "No AI", ai_index_policy: "disabled" },
    });
    const childInherit = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Inherit Disabled", parent_id: disabledFolder.data.id, ai_index_policy: "inherit" },
    });
    const childEnabled = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Override Enabled", parent_id: disabledFolder.data.id, ai_index_policy: "enabled" },
    });

    const itemDisabled = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: { folder_id: childInherit.data.id, kind: "markdown", title: "Skip", content_inline: "hi" },
    });
    const itemEnabled = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: { folder_id: childEnabled.data.id, kind: "markdown", title: "Index Me", content_inline: "neural notes" },
    });
    const vaultItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: childEnabled.data.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "secret",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n", wrapped_dek: "d", key_id: "k" },
      },
    });

    const vaultReindex = await apiJson<{ error: string }>(`/v1/ai/reindex/${vaultItem.data.id}`, {
      method: "POST",
      token: ownerToken,
      customEnv,
    });
    expect(vaultReindex.status).toBe(403);

    const disabledReindex = await apiJson<{ queued: boolean; ai_index_status: string }>(
      `/v1/ai/reindex/${itemDisabled.data.id}`,
      { method: "POST", token: ownerToken, customEnv },
    );
    expect(disabledReindex.status).toBe(200);
    expect(disabledReindex.data.queued).toBe(false);
    expect(disabledReindex.data.ai_index_status).toBe("disabled");

    const enabledReindex = await apiJson<{ queued: boolean; ai_index_status: string }>(
      `/v1/ai/reindex/${itemEnabled.data.id}`,
      { method: "POST", token: ownerToken, customEnv },
    );
    expect(enabledReindex.status).toBe(202);
    expect(enabledReindex.data.queued).toBe(true);
    expect(sentMessages).toHaveLength(1);

    await apiJson("/v1/config/ai.global_enabled", {
      method: "PUT",
      token: ownerToken,
      body: { value: false },
    });

    const globalOffReindex = await apiJson<{ queued: boolean; ai_index_status: string }>(
      `/v1/ai/reindex/${itemEnabled.data.id}`,
      { method: "POST", token: ownerToken, customEnv },
    );
    expect(globalOffReindex.status).toBe(200);
    expect(globalOffReindex.data.queued).toBe(false);
    expect(globalOffReindex.data.ai_index_status).toBe("disabled");

    const batch = createMessageBatch("typica-ai-queue", [
      {
        id: "msg-disabled",
        timestamp: new Date(),
        attempts: 1,
        body: { itemId: itemEnabled.data.id },
      },
      {
        id: "msg-e2ee",
        timestamp: new Date(),
        attempts: 1,
        body: { itemId: vaultItem.data.id },
      },
    ]);
    const ctx = createExecutionContext();
    await worker.queue(batch, customEnv, ctx);
    await waitOnExecutionContext(ctx);
    const result = await getQueueResult(batch, ctx);
    expect(result.outcome).toBe("ok");

    const statusRes = await apiJson<{ ai_index_status: string }>(
      `/v1/ai/reindex/${itemEnabled.data.id}`,
      { token: ownerToken },
    );
    expect(statusRes.status).toBe(200);
    expect(statusRes.data.ai_index_status).toBe("disabled");
  });

  it("processes link snapshots, audio Whisper transcripts, image vision OCR, and BGE-M3 embeddings via queue()", async () => {
    const ownerToken = await setupOwnerAndToken();
    const mockVec = createMockVectorize();
    const mockAi = createMockAi({
      transcript: "Whisper transcript about coffee extraction",
      caption: "Whiteboard OCR: Typica Architecture Diagram",
    });
    const customEnv: Cloudflare.Env = {
      ...testEnv,
      AI: mockAi,
      VEC: mockVec.vec,
    };

    const audioSha = await uploadAndCommitBlob(
      ownerToken,
      new TextEncoder().encode("fake-mp3-bytes"),
      "audio/mpeg",
    );
    const imageSha = await uploadAndCommitBlob(
      ownerToken,
      new TextEncoder().encode("fake-png-bytes"),
      "image/png",
    );

    const linkItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "link",
        title: "Cloudflare Link",
        metadata: { url: "https://example.com/typica-post" },
      },
    });
    const audioItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "audio",
        mime_type: "audio/mpeg",
        title: "Voice Memo",
        blob_sha256: audioSha,
      },
    });
    const imageItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "image",
        mime_type: "image/png",
        title: "Diagram",
        blob_sha256: imageSha,
      },
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url === "https://example.com/typica-post") {
        return new Response(
          "<html><head><title>Typica Reader Article</title><style>.hidden{}</style></head><body><main><h1>Typica</h1><p>Neural hybrid search with CJK bigrams.</p></main></body></html>",
          { status: 200, headers: { "Content-Type": "text/html; charset=utf-8" } },
        );
      }
      throw new Error(`Unexpected fetch: ${url}`);
    });

    const batch = createMessageBatch("typica-ai-queue", [
      { id: "m1", timestamp: new Date(), attempts: 1, body: { itemId: linkItem.data.id } },
      { id: "m2", timestamp: new Date(), attempts: 1, body: { itemId: audioItem.data.id } },
      { id: "m3", timestamp: new Date(), attempts: 1, body: { itemId: imageItem.data.id } },
    ]);
    const ctx = createExecutionContext();
    await worker.queue(batch, customEnv, ctx);
    await waitOnExecutionContext(ctx);
    const qRes = await getQueueResult(batch, ctx);
    expect(qRes.outcome).toBe("ok");

    const updatedLink = await apiJson<{
      ai_index_status: string;
      extracted_text: string;
      metadata: { snapshot_r2_key?: string };
    }>(`/v1/items/${linkItem.data.id}`, { token: ownerToken });
    expect(updatedLink.data.ai_index_status).toBe("indexed");
    expect(updatedLink.data.extracted_text).toContain("Neural hybrid search");
    expect(updatedLink.data.metadata.snapshot_r2_key).toBe(`snapshots/${linkItem.data.id}/1.html`);
    const snapshotObj = await testEnv.BLOBS.get(`snapshots/${linkItem.data.id}/1.html`);
    expect(snapshotObj).not.toBeNull();

    const updatedAudio = await apiJson<{ ai_index_status: string; extracted_text: string }>(
      `/v1/items/${audioItem.data.id}`,
      { token: ownerToken },
    );
    expect(updatedAudio.data.ai_index_status).toBe("indexed");
    expect(updatedAudio.data.extracted_text).toBe("Whisper transcript about coffee extraction");

    const updatedImage = await apiJson<{ ai_index_status: string; extracted_text: string }>(
      `/v1/items/${imageItem.data.id}`,
      { token: ownerToken },
    );
    expect(updatedImage.data.ai_index_status).toBe("indexed");
    expect(updatedImage.data.extracted_text).toBe("Whiteboard OCR: Typica Architecture Diagram");

    expect(mockVec.store.has(`${linkItem.data.id}#0`)).toBe(true);
    expect(mockVec.store.has(`${audioItem.data.id}#0`)).toBe(true);
    expect(mockVec.store.has(`${imageItem.data.id}#0`)).toBe(true);

    const searchAudio = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "Whisper transcript" },
      customEnv,
    });
    expect(searchAudio.status).toBe(200);
    expect(searchAudio.data.results[0].item_id).toBe(audioItem.data.id);

    const unused = await sha256Hex("check");
    expect(unused).toHaveLength(64);
  });
});
