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
import { blobR2Key } from "../src/lib/http";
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
    testEnv.DB.prepare("DELETE FROM sync_mutations"),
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

function matchesVectorFilter(
  metadata: Record<string, VectorizeVectorMetadata> | undefined,
  filter: VectorizeVectorMetadataFilter | undefined,
): boolean {
  if (!filter) {
    return true;
  }
  const meta = metadata ?? {};
  for (const [field, condition] of Object.entries(filter)) {
    const actual = meta[field];
    if (condition === null || typeof condition !== "object" || Array.isArray(condition)) {
      if (actual !== condition) {
        return false;
      }
      continue;
    }
    const opObj = condition as Record<string, unknown>;
    if ("$eq" in opObj && actual !== opObj.$eq) {
      return false;
    }
    if ("$ne" in opObj && actual === opObj.$ne) {
      return false;
    }
    if ("$in" in opObj && Array.isArray(opObj.$in) && !opObj.$in.includes(actual)) {
      return false;
    }
    if ("$nin" in opObj && Array.isArray(opObj.$nin) && opObj.$nin.includes(actual)) {
      return false;
    }
  }
  return true;
}

function createMockVectorize() {
  const store = new Map<
    string,
    { id: string; values: number[]; metadata?: Record<string, VectorizeVectorMetadata> }
  >();
  let queryOverride:
    | ((vector: number[], options?: VectorizeQueryOptions) => Promise<VectorizeMatches>)
    | null = null;
  const queryCalls: VectorizeQueryOptions[] = [];

  const mock: Vectorize = {
    describe: async () => ({
      dimensions: 4,
      vectorsCount: store.size,
      config: { dimensions: 4, metric: "cosine" },
    }),
    query: async (vector: VectorFloatArray | number[], options?: VectorizeQueryOptions) => {
      queryCalls.push(options ?? {});
      if (queryOverride) {
        return queryOverride(Array.from(vector), options);
      }
      const q = Array.from(vector);
      const qNorm = Math.hypot(...q) || 1;
      const scored = Array.from(store.values())
        .filter((entry) => matchesVectorFilter(entry.metadata, options?.filter))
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
    queryCalls,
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
  embedFn?: (texts: string[]) => number[][] | Promise<number[][]>;
} = {}): Ai {
  return {
    run: async (model: string, input: Record<string, unknown>) => {
      if (model.includes("bge-m3")) {
        const texts = Array.isArray(input.text) ? (input.text as string[]) : [String(input.text ?? "")];
        const data = options.embedFn ? await options.embedFn(texts) : texts.map(deterministicEmbedding);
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

  it("matches pre-upgrade CJK FTS rows lacking bigrams alongside bigram-augmented rows", async () => {
    const ownerToken = await setupOwnerAndToken();
    const legacyId = "legacy-cjk-item";
    const now = Date.now();

    await testEnv.DB.batch([
      testEnv.DB.prepare(
        "INSERT INTO items (id, folder_id, kind, mime_type, title, content_inline, blob_sha256, byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json, ai_index_status, revision, pinned, created_at, updated_at, deleted_at) VALUES (?, NULL, 'markdown', 'text/markdown', ?, ?, NULL, 24, '{}', NULL, 'none', NULL, 'indexed', 1, 0, ?, ?, NULL)",
      ).bind(legacyId, "旧版中文标题", "旧版笔记内容", now, now),
      testEnv.DB.prepare(
        "INSERT INTO items_fts (item_id, title, content, extracted_text, tags) VALUES (?, ?, ?, '', '')",
      ).bind(legacyId, "旧版中文标题", "旧版笔记内容"),
    ]);

    const legacyTitleSearch = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "旧版中文标题", mode: "keyword" },
    });
    expect(legacyTitleSearch.status).toBe(200);
    expect(legacyTitleSearch.data.results.map((r) => r.item_id)).toEqual([legacyId]);

    const legacyPrefixSearch = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "旧版中文", mode: "keyword" },
    });
    expect(legacyPrefixSearch.status).toBe(200);
    expect(legacyPrefixSearch.data.results.map((r) => r.item_id)).toEqual([legacyId]);

    const combinedMissingTerm = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "MissingWord 旧版笔记内容", mode: "keyword" },
    });
    expect(combinedMissingTerm.status).toBe(200);
    expect(combinedMissingTerm.data.results).toHaveLength(0);
  });

  it("passes eligible metadata filters into Vectorize before top-K selection", async () => {
    const ownerToken = await setupOwnerAndToken();
    const targetFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Target Folder" },
    });
    const noisyFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Noisy Folder" },
    });

    const targetItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: targetFolder.data.id,
        kind: "markdown",
        title: "Target Note",
        content_inline: "Typica target semantic item",
      },
    });
    const wrongKindInTarget = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: targetFolder.data.id,
        kind: "plaintext",
        title: "Plaintext In Target",
        content_inline: "Typica plaintext item",
      },
    });

    const mockVec = createMockVectorize();
    await mockVec.vec.upsert([
      {
        id: `${targetItem.data.id}#0`,
        values: [0.6, 0.8, 0.1, 0.1],
        metadata: { item_id: targetItem.data.id, kind: "markdown", folder_id: targetFolder.data.id, chunk_index: 0 },
      },
      {
        id: `${wrongKindInTarget.data.id}#0`,
        values: [0.95, 0.1, 0.1, 0.1],
        metadata: { item_id: wrongKindInTarget.data.id, kind: "plaintext", folder_id: targetFolder.data.id, chunk_index: 0 },
      },
    ]);

    const noisyVectors: VectorizeVector[] = [];
    for (let i = 0; i < 65; i += 1) {
      const noisyItem = await apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token: ownerToken,
        body: {
          folder_id: noisyFolder.data.id,
          kind: "plaintext",
          title: `Noise ${i}`,
          content_inline: "noise",
        },
      });
      noisyVectors.push({
        id: `${noisyItem.data.id}#0`,
        values: [1, 0.1, 0.1, 0.1],
        metadata: { item_id: noisyItem.data.id, kind: "plaintext", folder_id: noisyFolder.data.id, chunk_index: 0 },
      });
    }
    await mockVec.vec.upsert(noisyVectors);

    const customEnv: Cloudflare.Env = {
      ...testEnv,
      AI: createMockAi(),
      VEC: mockVec.vec,
    };

    const filteredRes = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: {
        query: "neural",
        mode: "semantic",
        folder_id: targetFolder.data.id,
        kind: "markdown",
        limit: 5,
      },
      customEnv,
    });
    expect(filteredRes.status).toBe(200);
    expect(filteredRes.data.results.map((r) => r.item_id)).toEqual([targetItem.data.id]);
    expect(mockVec.queryCalls[0]?.filter).toEqual({
      folder_id: targetFolder.data.id,
      kind: "markdown",
    });

    const singleScopedToken = await createScopedToken(ownerToken, {
      name: "Single Folder Search",
      scopes: ["search"],
      folder_scope: [targetFolder.data.id],
    });
    const scopedRes = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: singleScopedToken,
      body: {
        query: "neural",
        mode: "semantic",
        limit: 5,
      },
      customEnv,
    });
    expect(scopedRes.status).toBe(200);
    expect(scopedRes.data.results.map((r) => r.item_id)).toEqual([
      wrongKindInTarget.data.id,
      targetItem.data.id,
    ]);
    expect(mockVec.queryCalls[1]?.filter).toEqual({
      folder_id: targetFolder.data.id,
    });

    const multiKindRes = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: {
        query: "neural",
        mode: "semantic",
        kind: ["markdown", "html"],
        limit: 5,
      },
      customEnv,
    });
    expect(multiKindRes.status).toBe(200);
    expect(multiKindRes.data.results.map((r) => r.item_id)).toEqual([targetItem.data.id]);
    expect(mockVec.queryCalls[2]?.filter).toEqual({
      kind: { $in: ["markdown", "html"] },
    });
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

  it("loads R2 blob-backed text items before targeted MCP updates and rejects missing or binary blobs", async () => {
    const ownerToken = await setupOwnerAndToken();
    const mcpToken = await createScopedToken(ownerToken, {
      name: "BlobEditor",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
    });

    const mdSha = await uploadAndCommitBlob(
      ownerToken,
      new TextEncoder().encode("Line A\nLine B"),
      "text/markdown",
    );
    const mdItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "markdown",
        mime_type: "text/markdown",
        title: "R2 Markdown",
        content_inline: null,
        blob_sha256: mdSha,
      },
    });
    expect(mdItem.status).toBe(201);

    const appendRes = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
      mcpToken,
      "tools/call",
      {
        name: "update_item",
        arguments: {
          id: mdItem.data.id,
          mode: "append",
          content: "\nLine C",
        },
      },
    );
    expect(appendRes.data.result?.isError).toBe(false);
    const appended = JSON.parse(appendRes.data.result!.content[0].text) as {
      content_inline: string;
      blob_sha256: string | null;
      revision: number;
    };
    expect(appended.content_inline).toBe("Line A\nLine B\nLine C");
    expect(appended.blob_sha256).toBeNull();
    expect(appended.revision).toBe(2);

    const prependSha = await uploadAndCommitBlob(
      ownerToken,
      new TextEncoder().encode("Body Line"),
      "text/markdown",
    );
    const prependItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "markdown",
        title: "R2 Prepend",
        content_inline: null,
        blob_sha256: prependSha,
      },
    });
    const prependRes = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
      mcpToken,
      "tools/call",
      {
        name: "update_item",
        arguments: {
          id: prependItem.data.id,
          mode: "prepend",
          content: "Header Line\n",
        },
      },
    );
    const prepended = JSON.parse(prependRes.data.result!.content[0].text) as {
      content_inline: string;
      blob_sha256: string | null;
    };
    expect(prepended.content_inline).toBe("Header Line\nBody Line");
    expect(prepended.blob_sha256).toBeNull();

    const rangeSha = await uploadAndCommitBlob(
      ownerToken,
      new TextEncoder().encode("One\nTwo\nThree"),
      "text/plain",
    );
    const rangeItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "plaintext",
        title: "R2 Range",
        content_inline: null,
        blob_sha256: rangeSha,
      },
    });
    const rangeRes = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
      mcpToken,
      "tools/call",
      {
        name: "update_item",
        arguments: {
          id: rangeItem.data.id,
          mode: "replace_range",
          start_line: 2,
          end_line: 2,
          content: "Dos",
        },
      },
    );
    const ranged = JSON.parse(rangeRes.data.result!.content[0].text) as {
      content_inline: string;
      blob_sha256: string | null;
    };
    expect(ranged.content_inline).toBe("One\nDos\nThree");
    expect(ranged.blob_sha256).toBeNull();

    const jsonSha = await uploadAndCommitBlob(
      ownerToken,
      new TextEncoder().encode(JSON.stringify({ count: 1 })),
      "application/json",
    );
    const jsonItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "json",
        title: "R2 JSON",
        content_inline: null,
        blob_sha256: jsonSha,
      },
    });
    const patchRes = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
      mcpToken,
      "tools/call",
      {
        name: "update_item",
        arguments: {
          id: jsonItem.data.id,
          mode: "json_patch",
          patch: [{ op: "replace", path: "/count", value: 2 }],
        },
      },
    );
    const patched = JSON.parse(patchRes.data.result!.content[0].text) as {
      content_inline: string;
      blob_sha256: string | null;
    };
    expect(JSON.parse(patched.content_inline)).toEqual({ count: 2 });
    expect(patched.blob_sha256).toBeNull();

    const binarySha = await uploadAndCommitBlob(
      ownerToken,
      new TextEncoder().encode("png-binary-bytes"),
      "image/png",
    );
    const binaryItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "image",
        mime_type: "image/png",
        title: "Binary Image",
        content_inline: null,
        blob_sha256: binarySha,
      },
    });
    const binaryEdit = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
      mcpToken,
      "tools/call",
      {
        name: "update_item",
        arguments: {
          id: binaryItem.data.id,
          mode: "append",
          content: "corrupt",
        },
      },
    );
    expect(binaryEdit.data.result?.isError).toBe(true);
    const binaryCheck = await apiJson<{ revision: number; blob_sha256: string | null; content_inline: string | null }>(
      `/v1/items/${binaryItem.data.id}`,
      { token: ownerToken },
    );
    expect(binaryCheck.data.revision).toBe(1);
    expect(binaryCheck.data.blob_sha256).toBe(binarySha);
    expect(binaryCheck.data.content_inline).toBeNull();

    const missingSha = await uploadAndCommitBlob(
      ownerToken,
      new TextEncoder().encode("Ephemeral blob"),
      "text/markdown",
    );
    const missingItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "markdown",
        title: "Missing Blob",
        content_inline: null,
        blob_sha256: missingSha,
      },
    });
    await testEnv.BLOBS.delete(blobR2Key(missingSha));
    const missingEdit = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
      mcpToken,
      "tools/call",
      {
        name: "update_item",
        arguments: {
          id: missingItem.data.id,
          mode: "append",
          content: "more",
        },
      },
    );
    expect(missingEdit.data.result?.isError).toBe(true);
    expect(missingEdit.data.result?.content[0].text).toContain("Item blob not found in R2");
    const missingCheck = await apiJson<{ revision: number; blob_sha256: string | null }>(
      `/v1/items/${missingItem.data.id}`,
      { token: ownerToken },
    );
    expect(missingCheck.data.revision).toBe(1);
    expect(missingCheck.data.blob_sha256).toBe(missingSha);
  });

  it("publishes MCP create_item, update_item, restore_revision, and delete_item (plus new tags) to /v1/sync/delta and /v1/sync/ws", async () => {
    const ownerToken = await setupOwnerAndToken();
    const folder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "MCP Sync Folder" },
    });
    expect(folder.status).toBe(201);

    const mcpToken = await createScopedToken(ownerToken, {
      name: "SyncMcpClient",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
      folder_scope: [folder.data.id],
    });

    const baselineDelta = await apiJson<{ latest_seq: number }>("/v1/sync/delta?since_seq=0&limit=50", {
      token: ownerToken,
    });
    expect(baselineDelta.status).toBe(200);
    const baselineSeq = baselineDelta.data.latest_seq;

    const wsResponse = await exports.default.fetch("http://localhost:8787/v1/sync/ws", {
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        Upgrade: "websocket",
      },
    });
    expect(wsResponse.status).toBe(101);
    const ws = wsResponse.webSocket!;
    ws.accept();

    const wsMessages: Array<Record<string, unknown>> = [];
    const wsWaiters: Array<() => void> = [];
    ws.addEventListener("message", (event) => {
      const raw = typeof event.data === "string" ? event.data : "";
      if (!raw) {
        return;
      }
      wsMessages.push(JSON.parse(raw) as Record<string, unknown>);
      while (wsWaiters.length > 0) {
        wsWaiters.shift()?.();
      }
    });

    const waitForWsCount = async (expected: number) => {
      const deadline = Date.now() + 3000;
      while (wsMessages.length < expected) {
        const remaining = deadline - Date.now();
        if (remaining <= 0) {
          throw new Error(`Timed out waiting for ${expected} WS messages; got ${wsMessages.length}`);
        }
        await Promise.race([
          new Promise<void>((resolve) => wsWaiters.push(resolve)),
          new Promise<void>((resolve) => setTimeout(resolve, Math.min(remaining, 50))),
        ]);
      }
    };

    try {
      const createdRes = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
        mcpToken,
        "tools/call",
        {
          name: "create_item",
          arguments: {
            folder_id: folder.data.id,
            kind: "markdown",
            title: "MCP Sync Note",
            content_inline: "Initial MCP content",
            tags: ["mcp-sync-one"],
          },
        },
      );
      expect(createdRes.data.result?.isError).toBe(false);
      const createdItem = JSON.parse(createdRes.data.result!.content[0].text) as {
        id: string;
        revision: number;
      };
      expect(createdItem.revision).toBe(1);

      const updatedRes = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
        mcpToken,
        "tools/call",
        {
          name: "update_item",
          arguments: {
            id: createdItem.id,
            base_revision: 1,
            title: "MCP Sync Note Updated",
            content_inline: "Updated MCP content",
            tags: ["mcp-sync-one", "mcp-sync-two"],
          },
        },
      );
      expect(updatedRes.data.result?.isError).toBe(false);
      const updatedItem = JSON.parse(updatedRes.data.result!.content[0].text) as { revision: number };
      expect(updatedItem.revision).toBe(2);

      const restoredRes = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
        mcpToken,
        "tools/call",
        {
          name: "restore_revision",
          arguments: {
            id: createdItem.id,
            revision: 1,
            base_revision: 2,
          },
        },
      );
      expect(restoredRes.data.result?.isError).toBe(false);
      const restoredItem = JSON.parse(restoredRes.data.result!.content[0].text) as {
        revision: number;
      };
      expect(restoredItem.revision).toBe(3);

      const deletedRes = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
        mcpToken,
        "tools/call",
        {
          name: "delete_item",
          arguments: { id: createdItem.id },
        },
      );
      expect(deletedRes.data.result?.isError).toBe(false);
      expect(JSON.parse(deletedRes.data.result!.content[0].text)).toMatchObject({
        ok: true,
        id: createdItem.id,
        permanent: false,
      });

      await waitForWsCount(6);

      const deltaRes = await apiJson<{
        entries: Array<{
          seq: number;
          entity_type: string;
          entity_id: string;
          op: string;
          payload: Record<string, unknown> | null;
        }>;
        entities: {
          items: Array<{ id: string; revision: number; deleted_at: number | null }>;
          tags: Array<{ id: string; name: string }>;
        };
      }>(`/v1/sync/delta?since_seq=${baselineSeq}&limit=50`, { token: ownerToken });
      expect(deltaRes.status).toBe(200);

      const tagOne = deltaRes.data.entities.tags.find((t) => t.name === "mcp-sync-one");
      const tagTwo = deltaRes.data.entities.tags.find((t) => t.name === "mcp-sync-two");
      expect(tagOne).toBeDefined();
      expect(tagTwo).toBeDefined();

      expect(deltaRes.data.entries.map((e) => [e.entity_type, e.entity_id, e.op])).toEqual([
        ["tag", tagOne!.id, "upsert"],
        ["item", createdItem.id, "upsert"],
        ["tag", tagTwo!.id, "upsert"],
        ["item", createdItem.id, "upsert"],
        ["item", createdItem.id, "upsert"],
        ["item", createdItem.id, "delete"],
      ]);
      expect(deltaRes.data.entries[1].payload).toMatchObject({
        folder_id: folder.data.id,
        revision: 1,
      });
      expect(deltaRes.data.entries[3].payload).toMatchObject({
        folder_id: folder.data.id,
        revision: 2,
      });
      expect(deltaRes.data.entries[4].payload).toMatchObject({
        folder_id: folder.data.id,
        revision: 3,
      });
      expect(deltaRes.data.entries[5].payload).toMatchObject({
        folder_id: folder.data.id,
        permanent: false,
        revision: 4,
      });

      for (let i = 1; i < deltaRes.data.entries.length; i += 1) {
        expect(deltaRes.data.entries[i].seq).toBeGreaterThan(deltaRes.data.entries[i - 1].seq);
      }

      expect(
        wsMessages.map((m) => [m.seq, m.entity_type, m.entity_id, m.op]),
      ).toEqual(
        deltaRes.data.entries.map((e) => [e.seq, e.entity_type, e.entity_id, e.op]),
      );

      const syncedItem = deltaRes.data.entities.items.find((i) => i.id === createdItem.id);
      expect(syncedItem?.revision).toBe(4);
      expect(syncedItem?.deleted_at).not.toBeNull();
    } finally {
      ws.close(1000, "test complete");
    }
  });

  it("guards MCP update_item, restore_revision, and delete_item against concurrent races without committing stale side effects", async () => {
    const ownerToken = await setupOwnerAndToken();
    const mcpToken = await createScopedToken(ownerToken, {
      name: "RaceMcpClient",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
    });

    const linkedTarget = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "markdown",
        title: "Linked Target",
        content_inline: "target body",
      },
    });
    expect(linkedTarget.status).toBe(201);

    const createRacingEnv = (onBeforeBatch: () => Promise<void>): Cloudflare.Env => {
      let raced = false;
      const racingDb = new Proxy(testEnv.DB, {
        get(target, prop, receiver) {
          if (prop === "batch") {
            return async (statements: D1PreparedStatement[]) => {
              if (!raced) {
                raced = true;
                await onBeforeBatch();
              }
              return target.batch(statements);
            };
          }
          const value = Reflect.get(target, prop, receiver);
          return typeof value === "function" ? value.bind(target) : value;
        },
      });
      return { ...testEnv, DB: racingDb };
    };

    const wsResponse = await exports.default.fetch("http://localhost:8787/v1/sync/ws", {
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        Upgrade: "websocket",
      },
    });
    expect(wsResponse.status).toBe(101);
    const ws = wsResponse.webSocket!;
    ws.accept();
    const wsMessages: Array<Record<string, unknown>> = [];
    ws.addEventListener("message", (event) => {
      const raw = typeof event.data === "string" ? event.data : "";
      if (raw) {
        wsMessages.push(JSON.parse(raw) as Record<string, unknown>);
      }
    });

    try {
      const updateRaceItem = await apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token: ownerToken,
        body: {
          kind: "markdown",
          title: "Update Race Item",
          content_inline: `keep body [[${linkedTarget.data.id}]]`,
          tags: ["keep-tag"],
        },
      });
      expect(updateRaceItem.status).toBe(201);
      const item1 = updateRaceItem.data.id;

      const updateRaceEnv = createRacingEnv(async () => {
        const delRes = await apiJson<{ ok: boolean }>(`/v1/items/${item1}`, {
          method: "DELETE",
          token: ownerToken,
        });
        expect(delRes.status).toBe(200);
      });

      const staleUpdate = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
        mcpToken,
        "tools/call",
        {
          name: "update_item",
          arguments: {
            id: item1,
            base_revision: 1,
            title: "Stale MCP Update",
            content_inline: "stale update without link",
            tags: ["keep-tag", "raced-mcp-tag"],
          },
        },
        { customEnv: updateRaceEnv },
      );
      expect(staleUpdate.data.result?.isError).toBe(true);
      expect(staleUpdate.data.result?.content[0].text).toContain("Revision conflict");

      const row1 = await testEnv.DB.prepare(
        "SELECT title, content_inline, revision, deleted_at FROM items WHERE id = ?",
      )
        .bind(item1)
        .first<{ title: string; content_inline: string; revision: number; deleted_at: number | null }>();
      expect(row1?.revision).toBe(2);
      expect(row1?.deleted_at).not.toBeNull();
      expect(row1?.title).toBe("Update Race Item");

      const revs1 = await testEnv.DB.prepare(
        "SELECT revision FROM item_revisions WHERE item_id = ? ORDER BY revision ASC",
      )
        .bind(item1)
        .all<{ revision: number }>();
      expect(revs1.results).toEqual([{ revision: 1 }]);

      const tags1 = await testEnv.DB.prepare(
        "SELECT t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ? ORDER BY t.name ASC",
      )
        .bind(item1)
        .all<{ name: string }>();
      expect(tags1.results).toEqual([{ name: "keep-tag" }]);

      const racedTagRow = await testEnv.DB.prepare("SELECT id FROM tags WHERE name = ?")
        .bind("raced-mcp-tag")
        .first();
      expect(racedTagRow).toBeNull();

      const links1 = await testEnv.DB.prepare(
        "SELECT target_item_id FROM item_links WHERE source_item_id = ?",
      )
        .bind(item1)
        .all<{ target_item_id: string }>();
      expect(links1.results).toEqual([{ target_item_id: linkedTarget.data.id }]);

      const fts1 = await testEnv.DB.prepare("SELECT item_id FROM items_fts WHERE item_id = ?")
        .bind(item1)
        .first();
      expect(fts1).toBeNull();

      const logs1 = await testEnv.DB.prepare(
        "SELECT entity_type, op FROM sync_log WHERE entity_id = ? ORDER BY seq ASC",
      )
        .bind(item1)
        .all<{ entity_type: string; op: string }>();
      expect(logs1.results).toEqual([
        { entity_type: "item", op: "upsert" },
        { entity_type: "item", op: "delete" },
      ]);

      const restoreRaceItem = await apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token: ownerToken,
        body: {
          kind: "markdown",
          title: "Restore Race V1",
          content_inline: `v1 link [[${linkedTarget.data.id}]]`,
        },
      });
      expect(restoreRaceItem.status).toBe(201);
      const item2 = restoreRaceItem.data.id;

      const patchItem2 = await apiJson<{ revision: number }>(`/v1/items/${item2}`, {
        method: "PATCH",
        token: ownerToken,
        body: {
          base_revision: 1,
          title: "Restore Race V2",
          content_inline: "v2 no link",
        },
      });
      expect(patchItem2.status).toBe(200);

      const restoreRaceEnv = createRacingEnv(async () => {
        const delRes = await apiJson<{ ok: boolean }>(`/v1/items/${item2}`, {
          method: "DELETE",
          token: ownerToken,
        });
        expect(delRes.status).toBe(200);
      });

      const staleRestore = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
        mcpToken,
        "tools/call",
        {
          name: "restore_revision",
          arguments: {
            id: item2,
            revision: 1,
            base_revision: 2,
          },
        },
        { customEnv: restoreRaceEnv },
      );
      expect(staleRestore.data.result?.isError).toBe(true);
      expect(staleRestore.data.result?.content[0].text).toContain("Revision conflict");

      const row2 = await testEnv.DB.prepare(
        "SELECT title, content_inline, revision, deleted_at FROM items WHERE id = ?",
      )
        .bind(item2)
        .first<{ title: string; content_inline: string; revision: number; deleted_at: number | null }>();
      expect(row2?.revision).toBe(3);
      expect(row2?.deleted_at).not.toBeNull();
      expect(row2?.title).toBe("Restore Race V2");

      const revs2 = await testEnv.DB.prepare(
        "SELECT revision FROM item_revisions WHERE item_id = ? ORDER BY revision ASC",
      )
        .bind(item2)
        .all<{ revision: number }>();
      expect(revs2.results).toEqual([{ revision: 1 }, { revision: 2 }]);

      const links2 = await testEnv.DB.prepare(
        "SELECT target_item_id FROM item_links WHERE source_item_id = ?",
      )
        .bind(item2)
        .all<{ target_item_id: string }>();
      expect(links2.results).toEqual([]);

      const fts2 = await testEnv.DB.prepare("SELECT item_id FROM items_fts WHERE item_id = ?")
        .bind(item2)
        .first();
      expect(fts2).toBeNull();

      const logs2 = await testEnv.DB.prepare(
        "SELECT entity_type, op FROM sync_log WHERE entity_id = ? ORDER BY seq ASC",
      )
        .bind(item2)
        .all<{ entity_type: string; op: string }>();
      expect(logs2.results).toEqual([
        { entity_type: "item", op: "upsert" },
        { entity_type: "item", op: "upsert" },
        { entity_type: "item", op: "delete" },
      ]);

      const deleteRaceItem = await apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token: ownerToken,
        body: {
          kind: "markdown",
          title: "Delete Race V1",
          content_inline: "searchable alive body",
        },
      });
      expect(deleteRaceItem.status).toBe(201);
      const item3 = deleteRaceItem.data.id;

      const deleteRaceEnv = createRacingEnv(async () => {
        const patchRes = await apiJson<{ revision: number }>(`/v1/items/${item3}`, {
          method: "PATCH",
          token: ownerToken,
          body: {
            base_revision: 1,
            title: "Delete Race V2",
            content_inline: "concurrently updated searchable body",
          },
        });
        expect(patchRes.status).toBe(200);
      });

      const staleDelete = await mcpRpc<{ content: Array<{ text: string }>; isError?: boolean }>(
        mcpToken,
        "tools/call",
        {
          name: "delete_item",
          arguments: { id: item3 },
        },
        { customEnv: deleteRaceEnv },
      );
      expect(staleDelete.data.result?.isError).toBe(true);
      expect(staleDelete.data.result?.content[0].text).toContain("Revision conflict");

      const row3 = await testEnv.DB.prepare(
        "SELECT title, revision, deleted_at FROM items WHERE id = ?",
      )
        .bind(item3)
        .first<{ title: string; revision: number; deleted_at: number | null }>();
      expect(row3?.revision).toBe(2);
      expect(row3?.deleted_at).toBeNull();
      expect(row3?.title).toBe("Delete Race V2");

      const fts3 = await testEnv.DB.prepare("SELECT item_id FROM items_fts WHERE item_id = ?")
        .bind(item3)
        .first();
      expect(fts3).not.toBeNull();

      const logs3 = await testEnv.DB.prepare(
        "SELECT entity_type, op FROM sync_log WHERE entity_id = ? ORDER BY seq ASC",
      )
        .bind(item3)
        .all<{ entity_type: string; op: string }>();
      expect(logs3.results).toEqual([
        { entity_type: "item", op: "upsert" },
        { entity_type: "item", op: "upsert" },
      ]);

      await new Promise<void>((resolve) => setTimeout(resolve, 50));
      expect(
        wsMessages.filter((m) => m.entity_id === item1).map((m) => m.op),
      ).toEqual(["upsert", "delete"]);
      expect(
        wsMessages.filter((m) => m.entity_id === item2).map((m) => m.op),
      ).toEqual(["upsert", "upsert", "delete"]);
      expect(
        wsMessages.filter((m) => m.entity_id === item3).map((m) => m.op),
      ).toEqual(["upsert", "upsert"]);

      const stub = testEnv.SYNC_HUB.getByName("singleton");
      expect(await stub.getCommittedSeq()).toBe(await stub.getLastSeq());
    } finally {
      ws.close(1000, "test complete");
    }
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

  it("guards success and failure AI indexing writes against concurrent item revisions", async () => {
    const ownerToken = await setupOwnerAndToken();
    const mockVec = createMockVectorize();

    const itemRes = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        kind: "markdown",
        title: "Revision One Title",
        content_inline: "neural draftone content",
        metadata: { source: "rev1" },
      },
    });
    expect(itemRes.status).toBe(201);
    const itemId = itemRes.data.id;

    let editedDuringSuccessEmbed = false;
    const raceSuccessEnv: Cloudflare.Env = {
      ...testEnv,
      VEC: mockVec.vec,
      AI: createMockAi({
        embedFn: async (texts) => {
          if (!editedDuringSuccessEmbed) {
            editedDuringSuccessEmbed = true;
            const patch = await apiJson<{ revision: number }>(`/v1/items/${itemId}`, {
              method: "PATCH",
              token: ownerToken,
              body: {
                base_revision: 1,
                title: "Revision Two Title",
                content_inline: "coffee revtwo content",
                metadata: { source: "rev2" },
                ai_index_status: "pending",
              },
            });
            expect(patch.status).toBe(200);
            expect(patch.data.revision).toBe(2);
          }
          return texts.map(deterministicEmbedding);
        },
      }),
    };

    const batch1 = createMessageBatch("typica-ai-queue", [
      { id: "race-success", timestamp: new Date(), attempts: 1, body: { itemId } },
    ]);
    const ctx1 = createExecutionContext();
    await worker.queue(batch1, raceSuccessEnv, ctx1);
    await waitOnExecutionContext(ctx1);
    await getQueueResult(batch1, ctx1);

    const afterRaceSuccess = await apiJson<{
      revision: number;
      title: string;
      content_inline: string;
      ai_index_status: string;
      metadata: Record<string, unknown>;
    }>(`/v1/items/${itemId}`, { token: ownerToken });
    expect(afterRaceSuccess.data.revision).toBe(2);
    expect(afterRaceSuccess.data.title).toBe("Revision Two Title");
    expect(afterRaceSuccess.data.content_inline).toBe("coffee revtwo content");
    expect(afterRaceSuccess.data.ai_index_status).toBe("pending");
    expect(afterRaceSuccess.data.metadata).toEqual({ source: "rev2" });
    expect(mockVec.store.has(`${itemId}#0`)).toBe(false);

    const ftsNewSearch = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "revtwo", mode: "keyword" },
    });
    expect(ftsNewSearch.data.results.map((r) => r.item_id)).toEqual([itemId]);

    const ftsOldSearch = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "draftone", mode: "keyword" },
    });
    expect(ftsOldSearch.data.results).toHaveLength(0);

    let editedDuringFailureEmbed = false;
    const raceFailEnv: Cloudflare.Env = {
      ...testEnv,
      VEC: mockVec.vec,
      AI: createMockAi({
        embedFn: async () => {
          if (!editedDuringFailureEmbed) {
            editedDuringFailureEmbed = true;
            const patch = await apiJson<{ revision: number }>(`/v1/items/${itemId}`, {
              method: "PATCH",
              token: ownerToken,
              body: {
                base_revision: 2,
                title: "Revision Three Title",
                content_inline: "coffee revthree content",
                metadata: { source: "rev3" },
                ai_index_status: "indexed",
              },
            });
            expect(patch.status).toBe(200);
            expect(patch.data.revision).toBe(3);
          }
          throw new Error("Simulated embedding failure");
        },
      }),
    };

    const batch2 = createMessageBatch("typica-ai-queue", [
      { id: "race-fail", timestamp: new Date(), attempts: 1, body: { itemId } },
    ]);
    const ctx2 = createExecutionContext();
    await worker.queue(batch2, raceFailEnv, ctx2);
    await waitOnExecutionContext(ctx2);
    await getQueueResult(batch2, ctx2);

    const afterRaceFail = await apiJson<{
      revision: number;
      ai_index_status: string;
      metadata: Record<string, unknown>;
    }>(`/v1/items/${itemId}`, { token: ownerToken });
    expect(afterRaceFail.data.revision).toBe(3);
    expect(afterRaceFail.data.ai_index_status).toBe("indexed");
    expect(afterRaceFail.data.metadata).toEqual({ source: "rev3" });
  });

  it("enqueues AI reindex jobs on REST item create, update, and restore, and excludes e2ee_v1", async () => {
    const ownerToken = await setupOwnerAndToken();
    const sentMessages: Array<{ itemId: string; revision?: number; trigger?: string }> = [];
    const customEnv: Cloudflare.Env = {
      ...testEnv,
      AI_QUEUE: {
        send: async (msg: unknown) => {
          sentMessages.push(msg as { itemId: string; revision?: number; trigger?: string });
        },
        sendBatch: async () => {},
      } as unknown as Queue<unknown>,
    };

    const created = await apiJson<{ id: string; revision: number }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      customEnv,
      body: {
        kind: "markdown",
        title: "REST Queue Item",
        content_inline: "initial content",
      },
    });
    expect(created.status).toBe(201);
    expect(created.data.revision).toBe(1);
    expect(sentMessages).toEqual([
      { itemId: created.data.id, revision: 1, trigger: "create" },
    ]);

    const updated = await apiJson<{ id: string; revision: number }>(`/v1/items/${created.data.id}`, {
      method: "PATCH",
      token: ownerToken,
      customEnv,
      body: {
        base_revision: 1,
        title: "REST Queue Item Updated",
        content_inline: "updated content",
      },
    });
    expect(updated.status).toBe(200);
    expect(updated.data.revision).toBe(2);
    expect(sentMessages).toEqual([
      { itemId: created.data.id, revision: 1, trigger: "create" },
      { itemId: created.data.id, revision: 2, trigger: "update" },
    ]);

    const restored = await apiJson<{ id: string; revision: number }>(
      `/v1/items/${created.data.id}/restore/1`,
      {
        method: "POST",
        token: ownerToken,
        customEnv,
        body: { base_revision: 2 },
      },
    );
    expect(restored.status).toBe(200);
    expect(restored.data.revision).toBe(3);
    expect(sentMessages).toEqual([
      { itemId: created.data.id, revision: 1, trigger: "create" },
      { itemId: created.data.id, revision: 2, trigger: "update" },
      { itemId: created.data.id, revision: 3, trigger: "restore" },
    ]);

    const vaultCreated = await apiJson<{ id: string; revision: number }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      customEnv,
      body: {
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "ciphertext-1",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n1", wrapped_dek: "d1", key_id: "k1" },
      },
    });
    expect(vaultCreated.status).toBe(201);

    const vaultUpdated = await apiJson<{ id: string; revision: number }>(
      `/v1/items/${vaultCreated.data.id}`,
      {
        method: "PATCH",
        token: ownerToken,
        customEnv,
        body: {
          base_revision: 1,
          content_inline: "ciphertext-2",
        },
      },
    );
    expect(vaultUpdated.status).toBe(200);

    const vaultRestored = await apiJson<{ id: string; revision: number }>(
      `/v1/items/${vaultCreated.data.id}/restore/1`,
      {
        method: "POST",
        token: ownerToken,
        customEnv,
        body: { base_revision: 2 },
      },
    );
    expect(vaultRestored.status).toBe(200);
    expect(sentMessages).toHaveLength(3);

    const noQueueEnv = { ...testEnv, AI_QUEUE: undefined } as unknown as Cloudflare.Env;
    const withoutQueue = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      customEnv: noQueueEnv,
      body: {
        kind: "markdown",
        title: "No Queue Item",
        content_inline: "graceful degrade",
      },
    });
    expect(withoutQueue.status).toBe(201);
  });

  it("enqueues AI reindex and indexes CJK bigrams on sync push writes while excluding e2ee_v1", async () => {
    const ownerToken = await setupOwnerAndToken();
    const sentMessages: Array<{ itemId: string; revision?: number; trigger?: string }> = [];
    const customEnv: Cloudflare.Env = {
      ...testEnv,
      AI_QUEUE: {
        send: async (msg: unknown) => {
          sentMessages.push(msg as { itemId: string; revision?: number; trigger?: string });
        },
        sendBatch: async () => {},
      } as unknown as Queue<unknown>,
    };

    const createPush = await apiJson<{ results: Array<{ entity_id: string; revision: number }> }>(
      "/v1/sync/push",
      {
        method: "POST",
        token: ownerToken,
        customEnv,
        body: {
          mutations: [
            {
              client_mutation_id: "mut-sync-cjk-1",
              entity_type: "item",
              entity_id: "01JSYNCCJKITEM000000000001",
              op: "upsert",
              data: {
                kind: "markdown",
                title: "分布式数据库",
                content_inline: "支持中文双字索引",
              },
            },
            {
              client_mutation_id: "mut-sync-e2ee-1",
              entity_type: "item",
              entity_id: "01JSYNCE2EEITEM00000000001",
              op: "upsert",
              data: {
                kind: "markdown",
                title: "[Encrypted]",
                content_inline: "ciphertext",
                encryption_mode: "e2ee_v1",
                encryption_meta: { nonce: "n", wrapped_dek: "d", key_id: "k" },
              },
            },
          ],
        },
      },
    );
    expect(createPush.status).toBe(200);
    expect(sentMessages).toEqual([
      { itemId: "01JSYNCCJKITEM000000000001", revision: 1, trigger: "sync_push" },
    ]);

    const updatePush = await apiJson<{ results: Array<{ entity_id: string; revision: number }> }>(
      "/v1/sync/push",
      {
        method: "POST",
        token: ownerToken,
        customEnv,
        body: {
          mutations: [
            {
              client_mutation_id: "mut-sync-cjk-2",
              entity_type: "item",
              entity_id: "01JSYNCCJKITEM000000000001",
              op: "upsert",
              base_revision: 1,
              data: {
                title: "分布式数据库架构",
                content_inline: "支持中文双字检索与同步",
              },
            },
          ],
        },
      },
    );
    expect(updatePush.status).toBe(200);
    expect(sentMessages).toEqual([
      { itemId: "01JSYNCCJKITEM000000000001", revision: 1, trigger: "sync_push" },
      { itemId: "01JSYNCCJKITEM000000000001", revision: 2, trigger: "sync_push" },
    ]);

    const cjkSearch = await apiJson<{ results: Array<{ item_id: string }> }>("/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "双字检索", mode: "keyword" },
    });
    expect(cjkSearch.status).toBe(200);
    expect(cjkSearch.data.results.map((r) => r.item_id)).toEqual(["01JSYNCCJKITEM000000000001"]);
  });
});
