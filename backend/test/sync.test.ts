import { applyD1Migrations, evictDurableObject, type D1Migration } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import type { AuthContext } from "../src/auth/index";
import type { SyncHub } from "../src/sync/hub";
import { buildSyncLogStatement } from "../src/sync/log";
import { processSyncPush } from "../src/sync/push";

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
      device_name: "Sync Test Runner",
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
    token_type?: "session" | "pat" | "mcp";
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
  } = {},
): Promise<{ status: number; data: T; headers: Headers }> {
  const headers: Record<string, string> = { ...(options.headers ?? {}) };
  if (options.token) {
    headers.Authorization = `Bearer ${options.token}`;
  }
  if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
  }
  const response = await exports.default.fetch(`http://localhost:8787${path}`, {
    method: options.method ?? "GET",
    headers,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });
  const data = (await response.json()) as T;
  return { status: response.status, data, headers: response.headers };
}

async function connectSyncWs(token: string): Promise<WebSocket> {
  const response = await exports.default.fetch("http://localhost:8787/v1/sync/ws", {
    headers: {
      Authorization: `Bearer ${token}`,
      Upgrade: "websocket",
    },
  });
  expect(response.status).toBe(101);
  expect(response.webSocket).toBeTruthy();
  const ws = response.webSocket!;
  ws.accept();
  return ws;
}

function createWsCollector(ws: WebSocket) {
  const messages: Array<Record<string, unknown>> = [];
  const waiters: Array<() => void> = [];
  ws.addEventListener("message", (event) => {
    const raw = typeof event.data === "string" ? event.data : "";
    if (!raw) {
      return;
    }
    messages.push(JSON.parse(raw) as Record<string, unknown>);
    while (waiters.length > 0) {
      const resolve = waiters.shift();
      resolve?.();
    }
  });
  return {
    messages,
    async waitForCount(expectedCount: number, timeoutMs: number = 3000): Promise<void> {
      const deadline = Date.now() + timeoutMs;
      while (messages.length < expectedCount) {
        const remaining = deadline - Date.now();
        if (remaining <= 0) {
          throw new Error(`Timed out waiting for ${expectedCount} WS messages; got ${messages.length}`);
        }
        await Promise.race([
          new Promise<void>((resolve) => waiters.push(resolve)),
          new Promise<void>((resolve) => setTimeout(resolve, Math.min(remaining, 50))),
        ]);
      }
    },
  };
}

type DeltaResponse = {
  since_seq: number;
  latest_seq: number;
  has_more: boolean;
  entries: Array<{
    seq: number;
    entity_type: "item" | "folder" | "tag" | "config";
    entity_id: string;
    op: "upsert" | "delete";
    payload: Record<string, unknown> | null;
    created_at: number;
  }>;
  entities: {
    items: Array<{
      id: string;
      folder_id: string | null;
      title: string;
      content_inline: string | null;
      revision: number;
      deleted_at: number | null;
      tags: Array<{ id: string; name: string }>;
    }>;
    folders: Array<{
      id: string;
      name: string;
      deleted_at: number | null;
    }>;
    tags: Array<{
      id: string;
      name: string;
      deleted_at: number | null;
    }>;
    config: Array<{
      key: string;
      value: unknown;
      revision: number;
    }>;
  };
};

type PushResponse = {
  results: Array<{
    client_mutation_id: string;
    status: "applied" | "conflict";
    replayed: boolean;
    redacted?: boolean;
    entity_type: "item" | "folder" | "tag" | "config";
    entity_id: string;
    op: "upsert" | "delete";
    seq: number;
    revision?: number;
    current_revision?: number;
    base_revision?: number;
    conflict_item_id?: string;
    conflict_item?: {
      id: string;
      title: string;
      content_inline: string | null;
      revision: number;
      metadata?: Record<string, unknown>;
      encryption_mode: string;
      encryption_meta?: Record<string, unknown> | null;
      ai_index_status: string;
      tags?: Array<{ id: string; name: string }>;
    };
    current_item?: {
      id: string;
      title: string;
      content_inline: string | null;
      revision: number;
    };
    conflict?: {
      reason: string;
      base_revision: number;
      current_revision: number;
      conflict_item_id: string;
      conflict_item: Record<string, unknown>;
      current_item: Record<string, unknown>;
    } | null;
  }>;
  conflicts: Array<Record<string, unknown>>;
  latest_seq: number;
};

beforeAll(async () => {
  await applyD1Migrations(testEnv.DB, testEnv.TEST_MIGRATIONS);
});

beforeEach(async () => {
  await resetAllTables();
});

describe("SyncHub Durable Object", () => {
  it("allocates strictly monotonic seq persisted in durable storage across DO eviction", async () => {
    const stub = testEnv.SYNC_HUB.getByName("singleton");

    const res1 = await stub.fetch("https://synchub.internal/seq", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ count: 1 }),
    });
    expect(res1.status).toBe(200);
    const body1 = await res1.json<{ start_seq: number; end_seq: number; seq: number }>();

    const res2 = await stub.fetch("https://synchub.internal/seq", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ count: 3 }),
    });
    expect(res2.status).toBe(200);
    const body2 = await res2.json<{ start_seq: number; end_seq: number; seq: number }>();
    expect(body2.start_seq).toBe(body1.end_seq + 1);
    expect(body2.end_seq).toBe(body1.end_seq + 3);

    await evictDurableObject(stub);

    const res3 = await stub.fetch("https://synchub.internal/seq", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ count: 1 }),
    });
    expect(res3.status).toBe(200);
    const body3 = await res3.json<{ start_seq: number; end_seq: number; seq: number }>();
    expect(body3.seq).toBe(body2.end_seq + 1);
  });

  it("enforces auth, upgrades WebSockets, survives DO hibernation, and filters broadcasts by folder scope", async () => {
    const unauth = await exports.default.fetch("http://localhost:8787/v1/sync/ws", {
      headers: { Upgrade: "websocket" },
    });
    expect(unauth.status).toBe(401);

    const ownerToken = await setupOwnerAndToken();
    const noUpgrade = await exports.default.fetch("http://localhost:8787/v1/sync/ws", {
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    expect(noUpgrade.status).toBe(426);

    const f1 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Allowed Folder" },
    });
    const f2 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Secret Folder" },
    });
    expect(f1.status).toBe(201);
    expect(f2.status).toBe(201);

    const scopedToken = await createScopedToken(ownerToken, {
      name: "Scoped WS Reader",
      scopes: ["items:read"],
      folder_scope: [f1.data.id],
    });

    const ownerWs = await connectSyncWs(ownerToken);
    const scopedWs = await connectSyncWs(scopedToken);
    const ownerCollector = createWsCollector(ownerWs);
    const scopedCollector = createWsCollector(scopedWs);

    try {
      ownerWs.send(JSON.stringify({ type: "ping" }));
      await ownerCollector.waitForCount(1);
      expect(ownerCollector.messages[0]).toMatchObject({ type: "pong" });
      ownerCollector.messages.length = 0;

      const stub = testEnv.SYNC_HUB.getByName("singleton");
      await evictDurableObject(stub);

      const secretItem = await apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token: ownerToken,
        body: { folder_id: f2.data.id, kind: "markdown", title: "Secret", content_inline: "hidden" },
      });
      expect(secretItem.status).toBe(201);

      const cfgPut = await apiJson<{ revision: number }>("/v1/config/theme.active", {
        method: "PUT",
        token: ownerToken,
        body: { value: "nord" },
      });
      expect(cfgPut.status).toBe(200);

      const visibleItem = await apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token: ownerToken,
        body: { folder_id: f1.data.id, kind: "markdown", title: "Visible", content_inline: "ok" },
      });
      expect(visibleItem.status).toBe(201);

      await ownerCollector.waitForCount(3);
      await scopedCollector.waitForCount(1);

      expect(ownerCollector.messages.map((m) => m.entity_id)).toEqual([
        secretItem.data.id,
        "theme.active",
        visibleItem.data.id,
      ]);
      expect(ownerCollector.messages[2]).toMatchObject({
        entity_type: "item",
        entity_id: visibleItem.data.id,
        op: "upsert",
      });
      expect(typeof ownerCollector.messages[2].seq).toBe("number");

      expect(scopedCollector.messages).toHaveLength(1);
      expect(scopedCollector.messages[0]).toMatchObject({
        entity_type: "item",
        entity_id: visibleItem.data.id,
        op: "upsert",
      });
    } finally {
      ownerWs.close(1000, "test complete");
      scopedWs.close(1000, "test complete");
    }
  });
});

describe("REST write sync_log wiring and GET /v1/sync/delta", () => {
  it("records ordered sync_log entries for items, folders, tags, config and supports paginated delta pull", async () => {
    const token = await setupOwnerAndToken();

    const folderRes = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Notes" },
    });
    expect(folderRes.status).toBe(201);

    const tagRes = await apiJson<{ id: string }>("/v1/tags", {
      method: "POST",
      token,
      body: { name: "inbox" },
    });
    expect(tagRes.status).toBe(201);

    const itemRes = await apiJson<{ id: string; revision: number }>("/v1/items", {
      method: "POST",
      token,
      body: {
        folder_id: folderRes.data.id,
        kind: "markdown",
        title: "First Note",
        content_inline: "Body v1",
        tag_ids: [tagRes.data.id],
      },
    });
    expect(itemRes.status).toBe(201);

    const patchRes = await apiJson<{ revision: number }>(`/v1/items/${itemRes.data.id}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        title: "First Note v2",
        content_inline: "Body v2",
      },
    });
    expect(patchRes.status).toBe(200);

    const failedPatch = await apiJson<{ error: string }>(`/v1/items/${itemRes.data.id}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        title: "Stale should not log",
      },
    });
    expect(failedPatch.status).toBe(409);

    const cfgRes = await apiJson<{ revision: number }>("/v1/config/keymap.mode", {
      method: "PUT",
      token,
      body: { value: "vim" },
    });
    expect(cfgRes.status).toBe(200);

    const page1 = await apiJson<DeltaResponse>("/v1/sync/delta?since_seq=0&limit=3", { token });
    expect(page1.status).toBe(200);
    expect(page1.data.entries).toHaveLength(3);
    expect(page1.data.has_more).toBe(true);
    expect(page1.data.latest_seq).toBe(page1.data.entries[2].seq);
    expect(page1.data.entries[0].seq).toBeLessThan(page1.data.entries[1].seq);
    expect(page1.data.entries[1].seq).toBeLessThan(page1.data.entries[2].seq);

    const page2 = await apiJson<DeltaResponse>(
      `/v1/sync/delta?since_seq=${page1.data.latest_seq}&limit=3`,
      { token },
    );
    expect(page2.status).toBe(200);
    expect(page2.data.entries).toHaveLength(2);
    expect(page2.data.has_more).toBe(false);
    expect(page2.data.latest_seq).toBe(page2.data.entries[1].seq);

    const allEntries = [...page1.data.entries, ...page2.data.entries];
    expect(
      allEntries.map((e) => `${e.entity_type}:${e.entity_id}:${e.op}`),
    ).toEqual([
      `folder:${folderRes.data.id}:upsert`,
      `tag:${tagRes.data.id}:upsert`,
      `item:${itemRes.data.id}:upsert`,
      `item:${itemRes.data.id}:upsert`,
      `config:keymap.mode:upsert`,
    ]);

    expect(page2.data.entities.items).toHaveLength(1);
    expect(page2.data.entities.items[0]).toMatchObject({
      id: itemRes.data.id,
      title: "First Note v2",
      content_inline: "Body v2",
      revision: 2,
    });
    expect(page2.data.entities.items[0].tags.map((t) => t.name)).toEqual(["inbox"]);
    expect(page2.data.entities.config).toEqual([
      expect.objectContaining({ key: "keymap.mode", value: "vim", revision: 1 }),
    ]);

    const delRes = await apiJson<{ ok: boolean }>(
      `/v1/items/${itemRes.data.id}?permanent=true`,
      { method: "DELETE", token },
    );
    expect(delRes.status).toBe(200);

    const page3 = await apiJson<DeltaResponse>(
      `/v1/sync/delta?since_seq=${page2.data.latest_seq}&limit=10`,
      { token },
    );
    expect(page3.status).toBe(200);
    expect(page3.data.entries).toHaveLength(1);
    expect(page3.data.entries[0]).toMatchObject({
      entity_type: "item",
      entity_id: itemRes.data.id,
      op: "delete",
    });
    expect(page3.data.entities.items).toHaveLength(0);
  });

  it("filters delta entries and hydrated entities for folder-scoped tokens", async () => {
    const ownerToken = await setupOwnerAndToken();
    const f1 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "F1" },
    });
    const f2 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "F2" },
    });

    const item1 = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: { folder_id: f1.data.id, kind: "markdown", title: "In F1", content_inline: "a" },
    });
    const item2 = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: { folder_id: f2.data.id, kind: "markdown", title: "In F2", content_inline: "b" },
    });
    await apiJson("/v1/config/theme.active", {
      method: "PUT",
      token: ownerToken,
      body: { value: "dark" },
    });

    const scopedToken = await createScopedToken(ownerToken, {
      name: "Folder Sync",
      scopes: ["items:read"],
      folder_scope: [f1.data.id],
    });

    const forbiddenFolderDelta = await apiJson<{ error: string }>(
      `/v1/sync/delta?folder_id=${encodeURIComponent(f2.data.id)}`,
      { token: scopedToken },
    );
    expect(forbiddenFolderDelta.status).toBe(403);

    const delta = await apiJson<DeltaResponse>("/v1/sync/delta?since_seq=0&limit=2", {
      token: scopedToken,
    });
    expect(delta.status).toBe(200);
    expect(delta.data.entries.map((e) => e.entity_id)).toEqual([f1.data.id, item1.data.id]);
    expect(delta.data.entities.folders.map((f) => f.id)).toEqual([f1.data.id]);
    expect(delta.data.entities.items.map((i) => i.id)).toEqual([item1.data.id]);
    expect(delta.data.entities.config).toEqual([]);
    expect(delta.data.entries.some((e) => e.entity_id === item2.data.id)).toBe(false);
    expect(delta.data.entries.some((e) => e.entity_id === f2.data.id)).toBe(false);
  });
});

describe("POST /v1/sync/push idempotency and conflict copies", () => {
  it("applies batched mutations, replays idempotently on duplicate client_mutation_id, and creates conflict copies with actor = 'conflict_backup'", async () => {
    const token = await setupOwnerAndToken();

    const folderId = "01JTESTFOLDER0000000000001";
    const itemId = "01JTESTITEM000000000000001";

    const pushCreate = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-folder-1",
            entity_type: "folder",
            entity_id: folderId,
            op: "upsert",
            data: { name: "Outbox Folder" },
          },
          {
            client_mutation_id: "mut-item-1",
            entity_type: "item",
            entity_id: itemId,
            op: "upsert",
            data: {
              folder_id: folderId,
              kind: "markdown",
              title: "Offline Draft",
              content_inline: "Initial offline text",
              tags: ["sync", "draft"],
            },
          },
          {
            client_mutation_id: "mut-cfg-1",
            entity_type: "config",
            entity_id: "theme.active",
            op: "upsert",
            data: { value: "solarized" },
          },
        ],
      },
    });
    expect(pushCreate.status).toBe(200);
    expect(pushCreate.data.results).toHaveLength(3);
    expect(pushCreate.data.results[0]).toMatchObject({
      client_mutation_id: "mut-folder-1",
      status: "applied",
      replayed: false,
    });
    expect(pushCreate.data.results[1]).toMatchObject({
      client_mutation_id: "mut-item-1",
      status: "applied",
      replayed: false,
      revision: 1,
    });

    const replayCreate = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-item-1",
            entity_type: "item",
            entity_id: itemId,
            op: "upsert",
            data: {
              folder_id: folderId,
              kind: "markdown",
              title: "Offline Draft",
              content_inline: "Initial offline text",
            },
          },
        ],
      },
    });
    expect(replayCreate.status).toBe(200);
    expect(replayCreate.data.results[0]).toMatchObject({
      client_mutation_id: "mut-item-1",
      status: "applied",
      replayed: true,
      seq: pushCreate.data.results[1].seq,
      revision: 1,
    });

    const serverUpdate = await apiJson<{ revision: number }>(`/v1/items/${itemId}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        title: "Offline Draft",
        content_inline: "Server winning text",
      },
    });
    expect(serverUpdate.status).toBe(200);
    expect(serverUpdate.data.revision).toBe(2);

    const conflictPush = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-conflict-1",
            entity_type: "item",
            entity_id: itemId,
            op: "upsert",
            base_revision: 1,
            data: {
              title: "Offline Draft",
              content_inline: "Offline conflicting edit",
            },
          },
        ],
      },
    });
    expect(conflictPush.status).toBe(200);
    expect(conflictPush.data.conflicts).toHaveLength(1);
    const conflictResult = conflictPush.data.results[0];
    expect(conflictResult).toMatchObject({
      client_mutation_id: "mut-conflict-1",
      status: "conflict",
      replayed: false,
      entity_type: "item",
      entity_id: itemId,
      base_revision: 1,
      current_revision: 2,
    });
    expect(conflictResult.conflict_item_id).toBeTruthy();
    expect(conflictResult.conflict_item_id).not.toBe(itemId);
    expect(conflictResult.conflict_item?.title).toMatch(
      /^Offline Draft \(Conflict \d{4}-\d{2}-\d{2} \d{2}:\d{2}\)$/,
    );
    expect(conflictResult.conflict_item?.content_inline).toBe("Offline conflicting edit");
    expect(conflictResult.current_item?.content_inline).toBe("Server winning text");

    const serverItemAfter = await apiJson<{ revision: number; content_inline: string }>(
      `/v1/items/${itemId}`,
      { token },
    );
    expect(serverItemAfter.data.revision).toBe(2);
    expect(serverItemAfter.data.content_inline).toBe("Server winning text");

    const conflictRevisions = await apiJson<{
      revisions: Array<{ revision: number; actor: string; content_inline: string }>;
    }>(`/v1/items/${conflictResult.conflict_item_id}/revisions`, { token });
    expect(conflictRevisions.status).toBe(200);
    expect(conflictRevisions.data.revisions).toHaveLength(1);
    expect(conflictRevisions.data.revisions[0]).toMatchObject({
      revision: 1,
      actor: "conflict_backup",
      content_inline: "Offline conflicting edit",
    });

    const replayConflict = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-conflict-1",
            entity_type: "item",
            entity_id: itemId,
            op: "upsert",
            base_revision: 1,
            data: {
              title: "Offline Draft",
              content_inline: "Offline conflicting edit",
            },
          },
        ],
      },
    });
    expect(replayConflict.status).toBe(200);
    expect(replayConflict.data.results[0]).toMatchObject({
      client_mutation_id: "mut-conflict-1",
      status: "conflict",
      replayed: true,
      seq: conflictResult.seq,
      conflict_item_id: conflictResult.conflict_item_id,
    });

    const allItems = await apiJson<{ items: Array<{ id: string }> }>("/v1/items", { token });
    expect(allItems.data.items).toHaveLength(2);
  });

  it("preserves e2ee_v1 vault isolation on conflict copies and enforces folder/scope checks on push", async () => {
    const ownerToken = await setupOwnerAndToken();
    const f1 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Allowed" },
    });
    const f2 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Restricted" },
    });

    const vaultItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: f1.data.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "cipher-v1",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n1", wrapped_dek: "d1", key_id: "k1" },
      },
    });
    expect(vaultItem.status).toBe(201);

    await apiJson(`/v1/items/${vaultItem.data.id}`, {
      method: "PATCH",
      token: ownerToken,
      body: {
        base_revision: 1,
        content_inline: "cipher-v2",
        encryption_meta: { nonce: "n2", wrapped_dek: "d2", key_id: "k1" },
      },
    });

    const vaultConflict = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token: ownerToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-vault-conflict",
            entity_type: "item",
            entity_id: vaultItem.data.id,
            op: "upsert",
            base_revision: 1,
            data: {
              title: "[Encrypted]",
              content_inline: "cipher-offline-secret-marker",
              encryption_mode: "e2ee_v1",
              encryption_meta: { nonce: "n3", wrapped_dek: "d3", key_id: "k1" },
            },
          },
        ],
      },
    });
    expect(vaultConflict.status).toBe(200);
    const conflictItemId = vaultConflict.data.results[0].conflict_item_id!;
    expect(vaultConflict.data.results[0].conflict_item).toMatchObject({
      title: "[Encrypted]",
      content_inline: "cipher-offline-secret-marker",
      encryption_mode: "e2ee_v1",
      ai_index_status: "disabled",
      metadata: {
        conflict_of: vaultItem.data.id,
      },
      encryption_meta: {
        nonce: "n3",
        wrapped_dek: "d3",
        key_id: "k1",
        source_item_id: vaultItem.data.id,
      },
    });
    expect(typeof vaultConflict.data.results[0].conflict_item?.metadata?.conflict_at).toBe("number");

    const ftsHit = await testEnv.DB.prepare("SELECT item_id FROM items_fts WHERE item_id = ?")
      .bind(conflictItemId)
      .first();
    expect(ftsHit).toBeNull();

    const scopedToken = await createScopedToken(ownerToken, {
      name: "Scoped Writer",
      scopes: ["items:read", "items:write"],
      folder_scope: [f1.data.id],
    });

    const cfgRejected = await apiJson<{ error: string }>("/v1/sync/push", {
      method: "POST",
      token: scopedToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-scoped-cfg",
            entity_type: "config",
            entity_id: "theme.active",
            op: "upsert",
            data: { value: "hacked" },
          },
        ],
      },
    });
    expect(cfgRejected.status).toBe(403);

    const folderRejected = await apiJson<{ error: string }>("/v1/sync/push", {
      method: "POST",
      token: scopedToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-scoped-item",
            entity_type: "item",
            entity_id: "01JSCOPEDITEM0000000000001",
            op: "upsert",
            data: {
              folder_id: f2.data.id,
              kind: "markdown",
              title: "Unauthorized",
              content_inline: "nope",
            },
          },
        ],
      },
    });
    expect(folderRejected.status).toBe(403);

    const sameBatchItemId = "01JSCOPEDBATCHITEM00000001";
    const sameBatchAllowed = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token: scopedToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-scoped-create",
            entity_type: "item",
            entity_id: sameBatchItemId,
            op: "upsert",
            data: {
              folder_id: f1.data.id,
              kind: "markdown",
              title: "Batch v1",
              content_inline: "first",
            },
          },
          {
            client_mutation_id: "mut-scoped-update",
            entity_type: "item",
            entity_id: sameBatchItemId,
            op: "upsert",
            base_revision: 1,
            data: {
              title: "Batch v2",
              content_inline: "second",
            },
          },
        ],
      },
    });
    expect(sameBatchAllowed.status).toBe(200);
    expect(sameBatchAllowed.data.results[0]).toMatchObject({ status: "applied", revision: 1 });
    expect(sameBatchAllowed.data.results[1]).toMatchObject({ status: "applied", revision: 2 });

    const permDeleteDenied = await apiJson<{ error: string }>("/v1/sync/push", {
      method: "POST",
      token: scopedToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-scoped-perm-del",
            entity_type: "item",
            entity_id: sameBatchItemId,
            op: "delete",
            permanent: true,
          },
        ],
      },
    });
    expect(permDeleteDenied.status).toBe(403);
  });

  it("retains encrypted conflict copy title, metadata.conflict_of, and encryption_meta.source_item_id across push conflicts", async () => {
    const token = await setupOwnerAndToken();
    const folder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Privacy Vault", is_vault: true },
    });
    expect(folder.status).toBe(201);

    const originalItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        folder_id: folder.data.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "cipher-rev-1",
        metadata: { client_hint: "vault-doc" },
        encryption_mode: "e2ee_v1",
        encryption_meta: {
          version: "e2ee_v1",
          key_id: "vmk_v1",
          wrapped_dek: "v1.wrapped-dek-1",
          nonce: "nonce-1",
          encrypted_title: "v1.title-1",
        },
      },
    });
    expect(originalItem.status).toBe(201);
    const originalItemId = originalItem.data.id;

    const serverPatch = await apiJson<{ revision: number }>(`/v1/items/${originalItemId}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        content_inline: "cipher-rev-2",
        encryption_meta: {
          version: "e2ee_v1",
          key_id: "vmk_v1",
          wrapped_dek: "v1.wrapped-dek-2",
          nonce: "nonce-2",
          encrypted_title: "v1.title-2",
        },
      },
    });
    expect(serverPatch.status).toBe(200);
    expect(serverPatch.data.revision).toBe(2);

    const offlineConflictPush = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-e2ee-conflict-1",
            entity_type: "item",
            entity_id: originalItemId,
            op: "upsert",
            base_revision: 1,
            data: {
              title: "[Encrypted]",
              content_inline: "cipher-offline-edit",
              metadata: { client_hint: "offline-branch" },
              encryption_mode: "e2ee_v1",
              encryption_meta: {
                version: "e2ee_v1",
                key_id: "vmk_v1",
                wrapped_dek: "v1.wrapped-dek-offline",
                nonce: "nonce-offline",
                encrypted_title: "v1.title-offline",
              },
            },
          },
        ],
      },
    });
    expect(offlineConflictPush.status).toBe(200);
    expect(offlineConflictPush.data.conflicts).toHaveLength(1);

    const firstConflict = offlineConflictPush.data.results[0];
    expect(firstConflict.status).toBe("conflict");
    const firstConflictId = firstConflict.conflict_item_id!;
    expect(firstConflictId).toBeTruthy();
    expect(firstConflictId).not.toBe(originalItemId);
    expect(firstConflict.conflict_item).toMatchObject({
      id: firstConflictId,
      title: "[Encrypted]",
      content_inline: "cipher-offline-edit",
      encryption_mode: "e2ee_v1",
      ai_index_status: "disabled",
      metadata: {
        client_hint: "offline-branch",
        conflict_of: originalItemId,
      },
      encryption_meta: {
        version: "e2ee_v1",
        key_id: "vmk_v1",
        wrapped_dek: "v1.wrapped-dek-offline",
        nonce: "nonce-offline",
        encrypted_title: "v1.title-offline",
        source_item_id: originalItemId,
      },
    });
    expect(typeof firstConflict.conflict_item?.metadata?.conflict_at).toBe("number");

    const fetchedFirstConflict = await apiJson<{
      id: string;
      title: string;
      content_inline: string | null;
      metadata: Record<string, unknown>;
      encryption_mode: string;
      encryption_meta: Record<string, unknown> | null;
      ai_index_status: string;
    }>(`/v1/items/${firstConflictId}`, { token });
    expect(fetchedFirstConflict.status).toBe(200);
    expect(fetchedFirstConflict.data).toMatchObject({
      id: firstConflictId,
      title: "[Encrypted]",
      content_inline: "cipher-offline-edit",
      encryption_mode: "e2ee_v1",
      ai_index_status: "disabled",
      metadata: {
        client_hint: "offline-branch",
        conflict_of: originalItemId,
      },
      encryption_meta: {
        version: "e2ee_v1",
        key_id: "vmk_v1",
        wrapped_dek: "v1.wrapped-dek-offline",
        nonce: "nonce-offline",
        encrypted_title: "v1.title-offline",
        source_item_id: originalItemId,
      },
    });

    const patchConflictCopy = await apiJson<{ revision: number }>(`/v1/items/${firstConflictId}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        pinned: true,
      },
    });
    expect(patchConflictCopy.status).toBe(200);
    expect(patchConflictCopy.data.revision).toBe(2);

    const chainedConflictPush = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-e2ee-conflict-2",
            entity_type: "item",
            entity_id: firstConflictId,
            op: "upsert",
            base_revision: 1,
            data: {
              title: "[Encrypted]",
              content_inline: "cipher-chained-offline-edit",
              encryption_mode: "e2ee_v1",
              encryption_meta: {
                version: "e2ee_v1",
                key_id: "vmk_v1",
                wrapped_dek: "v1.wrapped-dek-chained",
                nonce: "nonce-chained",
                encrypted_title: "v1.title-chained",
                source_item_id: originalItemId,
              },
            },
          },
        ],
      },
    });
    expect(chainedConflictPush.status).toBe(200);
    const secondConflict = chainedConflictPush.data.results[0];
    expect(secondConflict.status).toBe("conflict");
    expect(secondConflict.conflict_item_id).not.toBe(firstConflictId);
    expect(secondConflict.conflict_item_id).not.toBe(originalItemId);
    expect(secondConflict.conflict_item).toMatchObject({
      title: "[Encrypted]",
      content_inline: "cipher-chained-offline-edit",
      encryption_mode: "e2ee_v1",
      ai_index_status: "disabled",
      metadata: {
        conflict_of: firstConflictId,
      },
      encryption_meta: {
        version: "e2ee_v1",
        key_id: "vmk_v1",
        wrapped_dek: "v1.wrapped-dek-chained",
        nonce: "nonce-chained",
        encrypted_title: "v1.title-chained",
        source_item_id: originalItemId,
      },
    });
  });

  it("protects against stale deletes, soft-deleted item edits, config conflicts, and cross-folder moves", async () => {
    const ownerToken = await setupOwnerAndToken();
    const f1 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Inbox" },
    });
    const f2 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Vault" },
    });

    const item = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: f1.data.id,
        kind: "markdown",
        title: "Moving Note",
        content_inline: "hello",
        tags: ["auto-tag"],
      },
    });
    expect(item.status).toBe(201);

    const softDeleted = await apiJson<{ ok: boolean }>(`/v1/items/${item.data.id}`, {
      method: "DELETE",
      token: ownerToken,
    });
    expect(softDeleted.status).toBe(200);

    const offlineEditAfterTrash = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token: ownerToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-edit-trashed",
            entity_type: "item",
            entity_id: item.data.id,
            op: "upsert",
            base_revision: 1,
            data: {
              title: "Moving Note",
              content_inline: "saved offline work",
            },
          },
        ],
      },
    });
    expect(offlineEditAfterTrash.status).toBe(200);
    expect(offlineEditAfterTrash.data.results[0]).toMatchObject({
      status: "conflict",
      current_revision: 2,
      base_revision: 1,
    });
    expect(offlineEditAfterTrash.data.results[0].conflict_item?.content_inline).toBe("saved offline work");

    const restored = await apiJson<{ revision: number }>(`/v1/items/${item.data.id}/restore/1`, {
      method: "POST",
      token: ownerToken,
      body: { base_revision: 2 },
    });
    expect(restored.status).toBe(200);
    expect(restored.data.revision).toBe(3);

    const staleDelete = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token: ownerToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-stale-del",
            entity_type: "item",
            entity_id: item.data.id,
            op: "delete",
            base_revision: 1,
          },
        ],
      },
    });
    expect(staleDelete.status).toBe(200);
    expect(staleDelete.data.results[0]).toMatchObject({
      status: "conflict",
      entity_id: item.data.id,
      op: "delete",
      current_revision: 3,
      base_revision: 1,
    });
    const stillAlive = await apiJson<{ deleted_at: number | null; revision: number }>(
      `/v1/items/${item.data.id}`,
      { token: ownerToken },
    );
    expect(stillAlive.data.deleted_at).toBeNull();
    expect(stillAlive.data.revision).toBe(3);

    await apiJson("/v1/config/theme.active", {
      method: "PUT",
      token: ownerToken,
      body: { value: "light" },
    });
    const cfgConflict = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token: ownerToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-cfg-conflict",
            entity_type: "config",
            entity_id: "theme.active",
            op: "upsert",
            base_revision: 99,
            data: { value: "dark" },
          },
        ],
      },
    });
    expect(cfgConflict.status).toBe(200);
    expect(cfgConflict.data.results[0]).toMatchObject({
      status: "conflict",
      entity_type: "config",
      entity_id: "theme.active",
      current_revision: 1,
    });

    const scopedWsToken = await createScopedToken(ownerToken, {
      name: "F1 Watcher",
      scopes: ["items:read"],
      folder_scope: [f1.data.id],
    });
    const noReadScopeToken = await createScopedToken(ownerToken, {
      name: "Search Only",
      scopes: ["search"],
    });
    const wsForbidden = await exports.default.fetch("http://localhost:8787/v1/sync/ws", {
      headers: {
        Authorization: `Bearer ${noReadScopeToken}`,
        Upgrade: "websocket",
      },
    });
    expect(wsForbidden.status).toBe(403);

    const preMoveDelta = await apiJson<DeltaResponse>("/v1/sync/delta?since_seq=0&limit=50", {
      token: ownerToken,
    });
    const cursorBeforeMove = preMoveDelta.data.latest_seq;

    const f1Ws = await connectSyncWs(scopedWsToken);
    const f1Collector = createWsCollector(f1Ws);
    try {
      const moved = await apiJson<{ folder_id: string }>(`/v1/items/${item.data.id}`, {
        method: "PATCH",
        token: ownerToken,
        body: { base_revision: 3, folder_id: f2.data.id },
      });
      expect(moved.status).toBe(200);

      await f1Collector.waitForCount(1);
      expect(f1Collector.messages[0]).toMatchObject({
        entity_type: "item",
        entity_id: item.data.id,
        op: "delete",
      });

      const scopedAfterMove = await apiJson<DeltaResponse>(
        `/v1/sync/delta?since_seq=${cursorBeforeMove}&limit=50`,
        { token: scopedWsToken },
      );
      expect(scopedAfterMove.data.entries).toHaveLength(1);
      expect(scopedAfterMove.data.entries[0]).toMatchObject({
        entity_type: "item",
        entity_id: item.data.id,
        op: "delete",
        payload: { moved_out: true },
      });
      expect(scopedAfterMove.data.entities.items).toHaveLength(0);
    } finally {
      f1Ws.close(1000, "test complete");
    }
  });
});

describe("Sync ordering, lease recovery, delete revision guard, and partial push broadcasts", () => {
  const ownerAuth: AuthContext = {
    tokenId: "sync-test-token",
    tokenName: "Sync Test Runner",
    tokenType: "session",
    actor: "owner",
    scopes: ["owner", "items:read", "items:write", "search", "ai:read"],
    folderScope: null,
  };

  const createRacingPushEnv = (onBeforeLeaseReturn: () => Promise<void>): Cloudflare.Env => {
    const realStub = testEnv.SYNC_HUB.getByName("singleton");
    let triggered = false;
    const wrappedStub = {
      leaseSeq: async (count?: number, ttlMs?: number) => {
        const lease = await realStub.leaseSeq(count, ttlMs);
        if (!triggered) {
          triggered = true;
          await onBeforeLeaseReturn();
        }
        return lease;
      },
      commitLease: (leaseId: string, events?: Parameters<typeof realStub.commitLease>[1]) =>
        realStub.commitLease(leaseId, events),
      releaseLease: (leaseId: string) => realStub.releaseLease(leaseId),
      getCommittedSeq: () => realStub.getCommittedSeq(),
      getLastSeq: () => realStub.getLastSeq(),
      broadcast: (events: Parameters<typeof realStub.broadcast>[0]) => realStub.broadcast(events),
    };
    const wrappedNamespace = {
      getByName: () => wrappedStub,
    } as unknown as DurableObjectNamespace<SyncHub>;
    return { ...testEnv, SYNC_HUB: wrappedNamespace };
  };

  it("never advances delta latest_seq or delivers WS broadcasts past an uncommitted in-flight seq", async () => {
    const token = await setupOwnerAndToken();
    const baseItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: { kind: "markdown", title: "Baseline", content_inline: "base" },
    });
    expect(baseItem.status).toBe(201);

    const deltaBefore = await apiJson<DeltaResponse>("/v1/sync/delta?since_seq=0&limit=50", {
      token,
    });
    const baselineSeq = deltaBefore.data.latest_seq;

    const ws = await connectSyncWs(token);
    const collector = createWsCollector(ws);

    try {
      let releaseFirstBatch!: () => void;
      let firstBatchEnteredResolve!: () => void;
      const firstBatchEntered = new Promise<void>((resolve) => {
        firstBatchEnteredResolve = resolve;
      });
      const firstBatchGate = new Promise<void>((resolve) => {
        releaseFirstBatch = resolve;
      });

      const pausedDb = new Proxy(testEnv.DB, {
        get(target, prop, receiver) {
          if (prop === "batch") {
            return async (statements: D1PreparedStatement[]) => {
              firstBatchEnteredResolve();
              await firstBatchGate;
              return target.batch(statements);
            };
          }
          const value = Reflect.get(target, prop, receiver);
          return typeof value === "function" ? value.bind(target) : value;
        },
      });
      const pausedEnv: Cloudflare.Env = { ...testEnv, DB: pausedDb };

      const firstItemId = "01JINFLIGHTITEM00000000001";
      const inFlightPushPromise = processSyncPush(pausedEnv, ownerAuth, [
        {
          client_mutation_id: "mut-inflight-1",
          entity_type: "item",
          entity_id: firstItemId,
          op: "upsert",
          data: { kind: "markdown", title: "First In-Flight", content_inline: "first" },
        },
      ]);

      await firstBatchEntered;

      const laterItem = await apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token,
        body: { kind: "markdown", title: "Committed Second", content_inline: "second" },
      });
      expect(laterItem.status).toBe(201);

      const stub = testEnv.SYNC_HUB.getByName("singleton");
      await evictDurableObject(stub);

      const deltaWhilePaused = await apiJson<DeltaResponse>(
        `/v1/sync/delta?since_seq=${baselineSeq}&limit=50`,
        { token },
      );
      expect(deltaWhilePaused.status).toBe(200);
      expect(deltaWhilePaused.data.entries).toHaveLength(0);
      expect(deltaWhilePaused.data.latest_seq).toBe(baselineSeq);
      expect(collector.messages).toHaveLength(0);

      releaseFirstBatch();
      const firstPushRes = await inFlightPushPromise;
      const seq1 = firstPushRes.results[0].seq as number;
      expect(typeof seq1).toBe("number");

      const deltaAfterCommit = await apiJson<DeltaResponse>(
        `/v1/sync/delta?since_seq=${baselineSeq}&limit=50`,
        { token },
      );
      expect(deltaAfterCommit.status).toBe(200);
      expect(deltaAfterCommit.data.entries).toHaveLength(2);
      expect(deltaAfterCommit.data.entries[0].seq).toBe(seq1);
      expect(deltaAfterCommit.data.entries[0].entity_id).toBe(firstItemId);
      expect(deltaAfterCommit.data.entries[1].seq).toBe(seq1 + 1);
      expect(deltaAfterCommit.data.entries[1].entity_id).toBe(laterItem.data.id);
      expect(deltaAfterCommit.data.latest_seq).toBe(seq1 + 1);
      expect(deltaAfterCommit.data.entities.items.map((item) => item.id).sort()).toEqual(
        [firstItemId, laterItem.data.id].sort(),
      );

      await collector.waitForCount(2);
      expect(collector.messages.map((m) => m.seq)).toEqual([seq1, seq1 + 1]);
      expect(collector.messages.map((m) => m.entity_id)).toEqual([firstItemId, laterItem.data.id]);

      const stub2 = testEnv.SYNC_HUB.getByName("singleton");
      expect(await stub2.getCommittedSeq()).toBe(await stub2.getLastSeq());

      const directSeqRes = await apiJson<DeltaResponse>(
        `/v1/sync/delta?since_seq=${seq1 + 1}&limit=50`,
        { token },
      );
      expect(directSeqRes.data.entries).toHaveLength(0);
    } finally {
      ws.close(1000, "test complete");
    }
  });

  it("releases failed write leases immediately, expires abandoned leases, and stays monotonic under concurrent writes", async () => {
    const token = await setupOwnerAndToken();
    const baseItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: { kind: "markdown", title: "Seed", content_inline: "seed" },
    });
    expect(baseItem.status).toBe(201);

    const delta0 = await apiJson<DeltaResponse>("/v1/sync/delta?since_seq=0&limit=50", { token });
    const cursor0 = delta0.data.latest_seq;

    const failingDb = new Proxy(testEnv.DB, {
      get(target, prop, receiver) {
        if (prop === "batch") {
          return async () => {
            throw new Error("Simulated D1 batch failure");
          };
        }
        const value = Reflect.get(target, prop, receiver);
        return typeof value === "function" ? value.bind(target) : value;
      },
    });
    const failingEnv: Cloudflare.Env = { ...testEnv, DB: failingDb };

    await expect(
      processSyncPush(failingEnv, ownerAuth, [
        {
          client_mutation_id: "mut-d1-fail",
          entity_type: "item",
          entity_id: "01JD1FAILITEM0000000000001",
          op: "upsert",
          data: { kind: "markdown", title: "Should Fail", content_inline: "fail" },
        },
      ]),
    ).rejects.toThrow("Simulated D1 batch failure");

    const afterFailItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: { kind: "markdown", title: "After Failure", content_inline: "ok" },
    });
    expect(afterFailItem.status).toBe(201);

    const deltaAfterFail = await apiJson<DeltaResponse>(
      `/v1/sync/delta?since_seq=${cursor0}&limit=50`,
      { token },
    );
    expect(deltaAfterFail.data.entries).toHaveLength(1);
    expect(deltaAfterFail.data.entries[0].entity_id).toBe(afterFailItem.data.id);
    const cursor1 = deltaAfterFail.data.latest_seq;

    const stub = testEnv.SYNC_HUB.getByName("singleton");
    expect(await stub.getCommittedSeq()).toBe(await stub.getLastSeq());

    const shortLease = await stub.leaseSeq(1, 500);
    const itemDuringLease = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: { kind: "markdown", title: "During TTL Lease", content_inline: "ttl" },
    });
    expect(itemDuringLease.status).toBe(201);

    const blockedDelta = await apiJson<DeltaResponse>(
      `/v1/sync/delta?since_seq=${cursor1}&limit=50`,
      { token },
    );
    expect(blockedDelta.data.entries).toHaveLength(0);
    expect(blockedDelta.data.latest_seq).toBe(cursor1);

    await new Promise((resolve) => setTimeout(resolve, 600));

    const unblockedDelta = await apiJson<DeltaResponse>(
      `/v1/sync/delta?since_seq=${cursor1}&limit=50`,
      { token },
    );
    expect(unblockedDelta.data.entries).toHaveLength(1);
    expect(unblockedDelta.data.entries[0].entity_id).toBe(itemDuringLease.data.id);
    expect(unblockedDelta.data.entries[0].seq).toBeGreaterThan(shortLease.end_seq);
    const cursor2 = unblockedDelta.data.latest_seq;

    const batchWrites = await Promise.all([
      apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token,
        body: { kind: "markdown", title: "Concurrent 1", content_inline: "c1" },
      }),
      apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token,
        body: { kind: "markdown", title: "Concurrent 2", content_inline: "c2" },
      }),
      apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token,
        body: { kind: "markdown", title: "Concurrent 3", content_inline: "c3" },
      }),
      apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token,
        body: { kind: "markdown", title: "Concurrent 4", content_inline: "c4" },
      }),
      apiJson<PushResponse>("/v1/sync/push", {
        method: "POST",
        token,
        body: {
          mutations: [
            {
              client_mutation_id: "mut-conc-push-1",
              entity_type: "item",
              entity_id: "01JCONCPUSH000000000000001",
              op: "upsert",
              data: { kind: "markdown", title: "Concurrent Push", content_inline: "cp" },
            },
          ],
        },
      }),
      apiJson<{ revision: number }>(`/v1/items/${baseItem.data.id}`, {
        method: "PATCH",
        token,
        body: { base_revision: 1, title: "Seed Race A" },
      }),
      apiJson<{ revision: number }>(`/v1/items/${baseItem.data.id}`, {
        method: "PATCH",
        token,
        body: { base_revision: 1, title: "Seed Race B" },
      }),
    ]);

    expect(batchWrites.slice(0, 5).every((r) => r.status === 201 || r.status === 200)).toBe(true);
    const patchStatuses = [batchWrites[5].status, batchWrites[6].status].sort();
    expect(patchStatuses).toEqual([200, 409]);

    const concurrentDelta = await apiJson<DeltaResponse>(
      `/v1/sync/delta?since_seq=${cursor2}&limit=50`,
      { token },
    );
    expect(concurrentDelta.status).toBe(200);
    expect(concurrentDelta.data.entries).toHaveLength(6);
    expect(await stub.getCommittedSeq()).toBe(await stub.getLastSeq());

    const manualLease = await stub.leaseSeq(1);
    const afterManual = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: { kind: "markdown", title: "Manual Commit Order", content_inline: "manual" },
    });
    expect(afterManual.status).toBe(201);

    const beforeManualCommit = await apiJson<DeltaResponse>(
      `/v1/sync/delta?since_seq=${concurrentDelta.data.latest_seq}&limit=50`,
      { token },
    );
    expect(beforeManualCommit.data.entries).toHaveLength(0);
    expect(beforeManualCommit.data.latest_seq).toBe(concurrentDelta.data.latest_seq);

    const manualItemId = "01JMANUALITEM0000000000001";
    const manualNow = Date.now();
    await testEnv.DB.batch([
      testEnv.DB.prepare(
        "INSERT INTO items (id, folder_id, kind, mime_type, title, content_inline, byte_size, metadata_json, encryption_mode, ai_index_status, revision, pinned, created_at, updated_at, deleted_at) VALUES (?, NULL, 'markdown', 'text/markdown', 'Manual Item', 'manual', 6, '{}', 'none', 'pending', 1, 0, ?, ?, NULL)",
      ).bind(manualItemId, manualNow, manualNow),
      buildSyncLogStatement(testEnv.DB, {
        seq: manualLease.start_seq,
        entityType: "item",
        entityId: manualItemId,
        op: "upsert",
        payload: { folder_id: null, revision: 1 },
        createdAt: manualNow,
      }),
    ]);
    await stub.commitLease(manualLease.lease_id, [
      {
        seq: manualLease.start_seq,
        entity_type: "item",
        entity_id: manualItemId,
        op: "upsert",
        folder_id: null,
      },
    ]);

    const afterManualCommit = await apiJson<DeltaResponse>(
      `/v1/sync/delta?since_seq=${concurrentDelta.data.latest_seq}&limit=50`,
      { token },
    );
    expect(afterManualCommit.data.entries.map((e) => e.entity_id)).toEqual([
      manualItemId,
      afterManual.data.id,
    ]);
    expect(afterManualCommit.data.latest_seq).toBe(afterManualCommit.data.entries[1].seq);
  });

  it("enforces base_revision inside deleteItemMutation batches for both soft and permanent deletes", async () => {
    const token = await setupOwnerAndToken();
    const softTarget = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "SoftGuardMarker",
        content_inline: "initial soft body",
      },
    });
    const permTarget = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "PermGuardMarker",
        content_inline: "initial perm body",
      },
    });
    expect(softTarget.status).toBe(201);
    expect(permTarget.status).toBe(201);

    const softRaceEnv = createRacingPushEnv(async () => {
      const patchRes = await apiJson<{ revision: number }>(`/v1/items/${softTarget.data.id}`, {
        method: "PATCH",
        token,
        body: {
          base_revision: 1,
          title: "SoftGuardMarker v2",
          content_inline: "concurrent winner soft",
        },
      });
      expect(patchRes.status).toBe(200);
      expect(patchRes.data.revision).toBe(2);
    });

    const softDeleteRaceRes = await processSyncPush(softRaceEnv, ownerAuth, [
      {
        client_mutation_id: "mut-race-soft-delete",
        entity_type: "item",
        entity_id: softTarget.data.id,
        op: "delete",
        base_revision: 1,
      },
    ]);
    expect(softDeleteRaceRes.conflicts).toHaveLength(1);
    expect(softDeleteRaceRes.results[0]).toMatchObject({
      client_mutation_id: "mut-race-soft-delete",
      status: "conflict",
      op: "delete",
      seq: null,
      base_revision: 1,
      current_revision: 2,
    });

    const softStillAlive = await apiJson<{
      revision: number;
      deleted_at: number | null;
      content_inline: string;
    }>(`/v1/items/${softTarget.data.id}`, { token });
    expect(softStillAlive.status).toBe(200);
    expect(softStillAlive.data.revision).toBe(2);
    expect(softStillAlive.data.deleted_at).toBeNull();
    expect(softStillAlive.data.content_inline).toBe("concurrent winner soft");

    const softFts = await testEnv.DB.prepare("SELECT item_id FROM items_fts WHERE item_id = ?")
      .bind(softTarget.data.id)
      .first();
    expect(softFts).not.toBeNull();

    const softDeleteLogs = await testEnv.DB.prepare(
      "SELECT seq FROM sync_log WHERE entity_id = ? AND op = 'delete'",
    )
      .bind(softTarget.data.id)
      .all();
    expect(softDeleteLogs.results).toHaveLength(0);

    const softReplay = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-race-soft-delete",
            entity_type: "item",
            entity_id: softTarget.data.id,
            op: "delete",
            base_revision: 1,
          },
        ],
      },
    });
    expect(softReplay.status).toBe(200);
    expect(softReplay.data.results[0]).toMatchObject({
      status: "conflict",
      replayed: true,
      current_revision: 2,
    });

    const permRaceEnv = createRacingPushEnv(async () => {
      const patchRes = await apiJson<{ revision: number }>(`/v1/items/${permTarget.data.id}`, {
        method: "PATCH",
        token,
        body: {
          base_revision: 1,
          title: "PermGuardMarker v2",
          content_inline: "concurrent winner perm",
        },
      });
      expect(patchRes.status).toBe(200);
      expect(patchRes.data.revision).toBe(2);
    });

    const permDeleteRaceRes = await processSyncPush(permRaceEnv, ownerAuth, [
      {
        client_mutation_id: "mut-race-perm-delete",
        entity_type: "item",
        entity_id: permTarget.data.id,
        op: "delete",
        base_revision: 1,
        permanent: true,
      },
    ]);
    expect(permDeleteRaceRes.conflicts).toHaveLength(1);
    expect(permDeleteRaceRes.results[0]).toMatchObject({
      client_mutation_id: "mut-race-perm-delete",
      status: "conflict",
      op: "delete",
      seq: null,
      base_revision: 1,
      current_revision: 2,
    });

    const permStillAlive = await apiJson<{
      revision: number;
      deleted_at: number | null;
      content_inline: string;
    }>(`/v1/items/${permTarget.data.id}`, { token });
    expect(permStillAlive.status).toBe(200);
    expect(permStillAlive.data.revision).toBe(2);
    expect(permStillAlive.data.deleted_at).toBeNull();
    expect(permStillAlive.data.content_inline).toBe("concurrent winner perm");

    const permFts = await testEnv.DB.prepare("SELECT item_id FROM items_fts WHERE item_id = ?")
      .bind(permTarget.data.id)
      .first();
    expect(permFts).not.toBeNull();

    const permDeleteLogs = await testEnv.DB.prepare(
      "SELECT seq FROM sync_log WHERE entity_id = ? AND op = 'delete'",
    )
      .bind(permTarget.data.id)
      .all();
    expect(permDeleteLogs.results).toHaveLength(0);

    const stub = testEnv.SYNC_HUB.getByName("singleton");
    expect(await stub.getCommittedSeq()).toBe(await stub.getLastSeq());
  });

  it("broadcasts committed mutations when a later mutation in a push batch throws PushHttpError", async () => {
    const token = await setupOwnerAndToken();
    const ws = await connectSyncWs(token);
    const collector = createWsCollector(ws);

    try {
      const committedItemId = "01JPARTIALPUSHITEM00000001";
      const secondItemId = "01JPARTIALPUSHITEM00000002";

      const failedBatch = await apiJson<{ error: string }>("/v1/sync/push", {
        method: "POST",
        token,
        body: {
          mutations: [
            {
              client_mutation_id: "mut-partial-commit-1",
              entity_type: "item",
              entity_id: committedItemId,
              op: "upsert",
              data: {
                kind: "markdown",
                title: "Committed Before Error",
                content_inline: "saved",
              },
            },
            {
              client_mutation_id: "mut-partial-fail-2",
              entity_type: "item",
              entity_id: "01JMISSINGTARGET0000000001",
              op: "delete",
            },
          ],
        },
      });
      expect(failedBatch.status).toBe(404);

      await collector.waitForCount(1);
      expect(collector.messages[0]).toMatchObject({
        entity_type: "item",
        entity_id: committedItemId,
        op: "upsert",
      });

      const deltaAfterPartial = await apiJson<DeltaResponse>("/v1/sync/delta?since_seq=0&limit=50", {
        token,
      });
      expect(deltaAfterPartial.data.entries.map((e) => e.entity_id)).toEqual([committedItemId]);

      const retryBatch = await apiJson<PushResponse>("/v1/sync/push", {
        method: "POST",
        token,
        body: {
          mutations: [
            {
              client_mutation_id: "mut-partial-commit-1",
              entity_type: "item",
              entity_id: committedItemId,
              op: "upsert",
              data: {
                kind: "markdown",
                title: "Committed Before Error",
                content_inline: "saved",
              },
            },
            {
              client_mutation_id: "mut-partial-commit-2",
              entity_type: "item",
              entity_id: secondItemId,
              op: "upsert",
              data: {
                kind: "markdown",
                title: "Second After Retry",
                content_inline: "saved2",
              },
            },
          ],
        },
      });
      expect(retryBatch.status).toBe(200);
      expect(retryBatch.data.results[0]).toMatchObject({
        client_mutation_id: "mut-partial-commit-1",
        status: "applied",
        replayed: true,
      });
      expect(retryBatch.data.results[1]).toMatchObject({
        client_mutation_id: "mut-partial-commit-2",
        status: "applied",
        replayed: false,
      });

      await collector.waitForCount(2);
      expect(collector.messages.map((m) => m.entity_id)).toEqual([committedItemId, secondItemId]);
    } finally {
      ws.close(1000, "test complete");
    }
  });

  it("gates item update side effects on base_revision when a concurrent soft-delete wins", async () => {
    const token = await setupOwnerAndToken();
    const linkedTarget = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Linked Target",
        content_inline: "target body",
      },
    });
    expect(linkedTarget.status).toBe(201);

    const item = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Race Item",
        content_inline: `original content [[${linkedTarget.data.id}]]`,
        tags: ["initial-tag"],
      },
    });
    expect(item.status).toBe(201);
    const itemId = item.data.id;

    const raceEnv = createRacingPushEnv(async () => {
      const delRes = await apiJson<{ ok: boolean }>(`/v1/items/${itemId}`, {
        method: "DELETE",
        token,
      });
      expect(delRes.status).toBe(200);
    });

    const pushRes = await processSyncPush(raceEnv, ownerAuth, [
      {
        client_mutation_id: "mut-race-update-vs-soft-delete",
        entity_type: "item",
        entity_id: itemId,
        op: "upsert",
        base_revision: 1,
        data: {
          title: "Stale Update Title",
          content_inline: "stale update body without link",
          tags: ["initial-tag", "raced-new-tag"],
        },
      },
    ]);

    expect(pushRes.conflicts).toHaveLength(1);
    expect(pushRes.results[0]).toMatchObject({
      client_mutation_id: "mut-race-update-vs-soft-delete",
      status: "conflict",
      entity_type: "item",
      entity_id: itemId,
      op: "upsert",
      base_revision: 1,
      current_revision: 2,
    });
    const conflictItemId = pushRes.results[0].conflict_item_id as string;
    expect(typeof conflictItemId).toBe("string");

    const originalRow = await testEnv.DB.prepare(
      "SELECT title, content_inline, revision, deleted_at FROM items WHERE id = ?",
    )
      .bind(itemId)
      .first<{
        title: string;
        content_inline: string;
        revision: number;
        deleted_at: number | null;
      }>();
    expect(originalRow).not.toBeNull();
    expect(originalRow!.revision).toBe(2);
    expect(originalRow!.deleted_at).not.toBeNull();
    expect(originalRow!.title).toBe("Race Item");
    expect(originalRow!.content_inline).toBe(`original content [[${linkedTarget.data.id}]]`);

    const revisions = await testEnv.DB.prepare(
      "SELECT revision, title FROM item_revisions WHERE item_id = ? ORDER BY revision ASC",
    )
      .bind(itemId)
      .all<{ revision: number; title: string }>();
    expect(revisions.results).toEqual([{ revision: 1, title: "Race Item" }]);

    const itemTags = await testEnv.DB.prepare(
      "SELECT t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ? ORDER BY t.name ASC",
    )
      .bind(itemId)
      .all<{ name: string }>();
    expect(itemTags.results).toEqual([{ name: "initial-tag" }]);

    const itemLinks = await testEnv.DB.prepare(
      "SELECT target_item_id FROM item_links WHERE source_item_id = ?",
    )
      .bind(itemId)
      .all<{ target_item_id: string }>();
    expect(itemLinks.results).toEqual([{ target_item_id: linkedTarget.data.id }]);

    const ftsRow = await testEnv.DB.prepare("SELECT item_id FROM items_fts WHERE item_id = ?")
      .bind(itemId)
      .first();
    expect(ftsRow).toBeNull();

    const mutationRows = await testEnv.DB.prepare(
      "SELECT status, entity_id FROM sync_mutations WHERE client_mutation_id = ?",
    )
      .bind("mut-race-update-vs-soft-delete")
      .all<{ status: string; entity_id: string }>();
    expect(mutationRows.results).toEqual([{ status: "conflict", entity_id: itemId }]);

    const replayRes = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-race-update-vs-soft-delete",
            entity_type: "item",
            entity_id: itemId,
            op: "upsert",
            base_revision: 1,
            data: {
              title: "Stale Update Title",
              content_inline: "stale update body without link",
              tags: ["initial-tag", "raced-new-tag"],
            },
          },
        ],
      },
    });
    expect(replayRes.status).toBe(200);
    expect(replayRes.data.results[0]).toMatchObject({
      status: "conflict",
      replayed: true,
      conflict_item_id: conflictItemId,
      current_revision: 2,
    });

    const delta = await apiJson<DeltaResponse>("/v1/sync/delta?since_seq=0&limit=50", { token });
    const racedTagEntity = delta.data.entities.tags.find((t) => t.name === "raced-new-tag");
    expect(racedTagEntity).toBeDefined();
    expect(
      delta.data.entries.some((e) => e.entity_type === "tag" && e.entity_id === racedTagEntity!.id),
    ).toBe(true);

    const stub = testEnv.SYNC_HUB.getByName("singleton");
    expect(await stub.getCommittedSeq()).toBe(await stub.getLastSeq());
  });

  it("enforces revision check inside config delete batches when concurrently updated or deleted", async () => {
    const token = await setupOwnerAndToken();
    const put1 = await apiJson<{ revision: number }>("/v1/config/theme.race", {
      method: "PUT",
      token,
      body: { value: "light" },
    });
    expect(put1.status).toBe(200);
    expect(put1.data.revision).toBe(1);

    const updateRaceEnv = createRacingPushEnv(async () => {
      const put2 = await apiJson<{ revision: number }>("/v1/config/theme.race", {
        method: "PUT",
        token,
        body: { value: "dark", base_revision: 1 },
      });
      expect(put2.status).toBe(200);
      expect(put2.data.revision).toBe(2);
    });

    const deleteRaceRes = await processSyncPush(updateRaceEnv, ownerAuth, [
      {
        client_mutation_id: "mut-race-config-delete-vs-update",
        entity_type: "config",
        entity_id: "theme.race",
        op: "delete",
        base_revision: 1,
      },
    ]);
    expect(deleteRaceRes.conflicts).toHaveLength(1);
    expect(deleteRaceRes.results[0]).toMatchObject({
      client_mutation_id: "mut-race-config-delete-vs-update",
      status: "conflict",
      entity_type: "config",
      entity_id: "theme.race",
      op: "delete",
      seq: null,
      base_revision: 1,
      current_revision: 2,
      current_entry: {
        key: "theme.race",
        value: "dark",
        revision: 2,
      },
    });

    const preserved = await apiJson<{ key: string; value: unknown; revision: number }>(
      "/v1/config/theme.race",
      { token },
    );
    expect(preserved.status).toBe(200);
    expect(preserved.data.value).toBe("dark");
    expect(preserved.data.revision).toBe(2);

    const deleteLogs = await testEnv.DB.prepare(
      "SELECT seq FROM sync_log WHERE entity_type = 'config' AND entity_id = 'theme.race' AND op = 'delete'",
    ).all();
    expect(deleteLogs.results).toHaveLength(0);

    const replayDeleteConflict = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-race-config-delete-vs-update",
            entity_type: "config",
            entity_id: "theme.race",
            op: "delete",
            base_revision: 1,
          },
        ],
      },
    });
    expect(replayDeleteConflict.status).toBe(200);
    expect(replayDeleteConflict.data.results[0]).toMatchObject({
      status: "conflict",
      replayed: true,
      current_revision: 2,
    });

    const concurrentDeleteEnv = createRacingPushEnv(async () => {
      const delRes = await apiJson<PushResponse>("/v1/sync/push", {
        method: "POST",
        token,
        body: {
          mutations: [
            {
              client_mutation_id: "mut-concurrent-config-winner-del",
              entity_type: "config",
              entity_id: "theme.race",
              op: "delete",
              base_revision: 2,
            },
          ],
        },
      });
      expect(delRes.status).toBe(200);
      expect(delRes.data.results[0]).toMatchObject({ status: "applied" });
    });

    const doubleDeleteRes = await processSyncPush(concurrentDeleteEnv, ownerAuth, [
      {
        client_mutation_id: "mut-race-config-delete-vs-delete",
        entity_type: "config",
        entity_id: "theme.race",
        op: "delete",
        base_revision: 2,
      },
    ]);
    expect(doubleDeleteRes.conflicts).toHaveLength(1);
    expect(doubleDeleteRes.results[0]).toMatchObject({
      client_mutation_id: "mut-race-config-delete-vs-delete",
      status: "conflict",
      entity_type: "config",
      entity_id: "theme.race",
      op: "delete",
      seq: null,
      base_revision: 2,
      current_revision: 0,
      current_entry: null,
    });

    const stub = testEnv.SYNC_HUB.getByName("singleton");
    expect(await stub.getCommittedSeq()).toBe(await stub.getLastSeq());
  });

  it("scrubs plaintext revisions, extracted_text, and sync_mutations when transitioning an item to e2ee_v1", async () => {
    const token = await setupOwnerAndToken();
    const vaultFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Vault Scrub Test", is_vault: true },
    });
    expect(vaultFolder.status).toBe(201);

    const pushCreate = await apiJson<{
      results: Array<{ status: string; entity_id: string }>;
    }>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-plain-before-vault",
            entity_type: "item",
            entity_id: "item-scrub-push",
            op: "upsert",
            data: {
              kind: "markdown",
              title: "PlainSyncSecretTitle",
              content_inline: "PlainSyncSecretBody",
              extracted_text: "PlainSyncOcrSecret",
              metadata: { source: "secret-meta" },
            },
          },
        ],
      },
    });
    expect(pushCreate.status).toBe(200);
    expect(pushCreate.data.results[0].status).toBe("applied");

    const pushEncrypt = await apiJson<{
      results: Array<{ status: string; revision: number }>;
    }>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-encrypt-into-vault",
            entity_type: "item",
            entity_id: "item-scrub-push",
            op: "upsert",
            base_revision: 1,
            data: {
              folder_id: vaultFolder.data.id,
              title: "[Encrypted]",
              content_inline: "ciphertext-v2",
              encryption_mode: "e2ee_v1",
              encryption_meta: { version: "e2ee_v1", wrapped_dek: "wdek-2", key_id: "vk_1" },
            },
          },
        ],
      },
    });
    expect(pushEncrypt.status).toBe(200);
    expect(pushEncrypt.data.results[0].status).toBe("applied");

    const pushItemRow = await testEnv.DB.prepare(
      "SELECT extracted_text, encryption_mode, ai_index_status FROM items WHERE id = ?",
    )
      .bind("item-scrub-push")
      .first<{ extracted_text: string | null; encryption_mode: string; ai_index_status: string }>();
    expect(pushItemRow).toEqual({
      extracted_text: null,
      encryption_mode: "e2ee_v1",
      ai_index_status: "disabled",
    });

    const pushRev1 = await testEnv.DB.prepare(
      "SELECT title, content_inline, blob_sha256, metadata_json, encryption_mode FROM item_revisions WHERE item_id = ? AND revision = 1",
    )
      .bind("item-scrub-push")
      .first<{
        title: string;
        content_inline: string | null;
        blob_sha256: string | null;
        metadata_json: string;
        encryption_mode: string;
      }>();
    expect(pushRev1).toEqual({
      title: "[Encrypted]",
      content_inline: null,
      blob_sha256: null,
      metadata_json: "{}",
      encryption_mode: "none",
    });

    const priorMut = await testEnv.DB.prepare(
      "SELECT folder_id, result_json FROM sync_mutations WHERE client_mutation_id = ?",
    )
      .bind("mut-plain-before-vault")
      .first<{ folder_id: string | null; result_json: string }>();
    expect(priorMut?.folder_id).toBe(vaultFolder.data.id);
    expect(priorMut?.result_json).not.toContain("PlainSyncSecretTitle");
    expect(priorMut?.result_json).not.toContain("PlainSyncSecretBody");
    expect(priorMut?.result_json).not.toContain("PlainSyncOcrSecret");
    expect(JSON.parse(priorMut?.result_json ?? "{}")).toMatchObject({
      redacted: true,
      replayed: false,
    });

    const restoreScrubbed = await apiJson<{ error: string }>(
      "/v1/items/item-scrub-push/restore/1",
      {
        method: "POST",
        token,
        body: { base_revision: 2 },
      },
    );
    expect(restoreScrubbed.status).toBe(409);

    const restCreate = await apiJson<{ id: string; revision: number }>("/v1/items", {
      method: "POST",
      token,
      body: {
        id: "item-scrub-rest",
        kind: "markdown",
        title: "RestPlainSecretTitle",
        content_inline: "RestPlainSecretBody",
        extracted_text: "RestPlainOcrSecret",
        metadata: { ref: "rest-secret" },
      },
    });
    expect(restCreate.status).toBe(201);

    const restPatch = await apiJson<{ extracted_text: string | null; encryption_mode: string }>(
      `/v1/items/${restCreate.data.id}`,
      {
        method: "PATCH",
        token,
        body: {
          base_revision: 1,
          folder_id: vaultFolder.data.id,
          title: "[Encrypted]",
          content_inline: "rest-ciphertext-v2",
          encryption_mode: "e2ee_v1",
          encryption_meta: { version: "e2ee_v1", wrapped_dek: "wdek-rest", key_id: "vk_1" },
        },
      },
    );
    expect(restPatch.status).toBe(200);
    expect(restPatch.data.extracted_text).toBeNull();
    expect(restPatch.data.encryption_mode).toBe("e2ee_v1");

    const restRev1 = await testEnv.DB.prepare(
      "SELECT title, content_inline, blob_sha256, metadata_json, encryption_mode FROM item_revisions WHERE item_id = ? AND revision = 1",
    )
      .bind("item-scrub-rest")
      .first<{
        title: string;
        content_inline: string | null;
        blob_sha256: string | null;
        metadata_json: string;
        encryption_mode: string;
      }>();
    expect(restRev1).toEqual({
      title: "[Encrypted]",
      content_inline: null,
      blob_sha256: null,
      metadata_json: "{}",
      encryption_mode: "none",
    });

    const mcpToken = await createScopedToken(token, {
      name: "VaultScrubMcp",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
    });
    const replayRedacted = await apiJson<{ error: string }>("/v1/sync/push", {
      method: "POST",
      token: mcpToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-plain-before-vault",
            entity_type: "item",
            entity_id: "item-scrub-push",
            op: "upsert",
            data: { kind: "markdown", title: "Probe" },
          },
        ],
      },
    });
    expect(replayRedacted.status).toBe(403);
  });

  it("redacts prior conflict sync_mutations when moving a plaintext conflict copy to vault via sync push", async () => {
    const token = await setupOwnerAndToken();
    const vaultFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Conflict Vault Push", is_vault: true },
    });
    expect(vaultFolder.status).toBe(201);

    const origItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        id: "item-conflict-orig-push",
        kind: "markdown",
        title: "OriginalPlainTitlePush",
        content_inline: "OriginalPlainBodyPush",
      },
    });
    expect(origItem.status).toBe(201);

    const updateOrig = await apiJson<{ revision: number }>(`/v1/items/${origItem.data.id}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        title: "OriginalUpdatedTitlePush",
        content_inline: "OriginalUpdatedBodyPush",
      },
    });
    expect(updateOrig.status).toBe(200);

    const conflictPush = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-conflict-copy-push",
            entity_type: "item",
            entity_id: origItem.data.id,
            op: "upsert",
            base_revision: 1,
            data: {
              kind: "markdown",
              title: "ConflictCopyPushSecretTitle",
              content_inline: "ConflictCopyPushSecretBody",
            },
          },
        ],
      },
    });
    expect(conflictPush.status).toBe(200);
    expect(conflictPush.data.results[0].status).toBe("conflict");
    const conflictItemId = conflictPush.data.results[0].conflict_item_id!;
    expect(conflictItemId).toBeTruthy();

    const moveConflict = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-move-conflict-into-vault-push",
            entity_type: "item",
            entity_id: conflictItemId,
            op: "upsert",
            base_revision: 1,
            data: {
              folder_id: vaultFolder.data.id,
              title: "[Encrypted]",
              content_inline: "cipher-conflict-push",
              encryption_mode: "e2ee_v1",
              encryption_meta: { version: "e2ee_v1", wrapped_dek: "wdek-c1", key_id: "vk_1" },
            },
          },
        ],
      },
    });
    expect(moveConflict.status).toBe(200);
    expect(moveConflict.data.results[0].status).toBe("applied");

    const storedConflictMut = await testEnv.DB.prepare(
      "SELECT folder_id, result_json FROM sync_mutations WHERE client_mutation_id = ?",
    )
      .bind("mut-conflict-copy-push")
      .first<{ folder_id: string | null; result_json: string }>();
    expect(storedConflictMut?.folder_id).toBe(vaultFolder.data.id);
    expect(storedConflictMut?.result_json).not.toContain("ConflictCopyPushSecretTitle");
    expect(storedConflictMut?.result_json).not.toContain("ConflictCopyPushSecretBody");
    expect(JSON.parse(storedConflictMut?.result_json ?? "{}")).toMatchObject({
      redacted: true,
      replayed: false,
    });

    const ownerReplay = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-conflict-copy-push",
            entity_type: "item",
            entity_id: origItem.data.id,
            op: "upsert",
            data: { kind: "markdown", title: "ReplayProbe" },
          },
        ],
      },
    });
    expect(ownerReplay.status).toBe(200);
    expect(ownerReplay.data.results[0]).toMatchObject({
      client_mutation_id: "mut-conflict-copy-push",
      status: "conflict",
      replayed: true,
      redacted: true,
    });
    expect(ownerReplay.data.results[0].conflict_item).toBeUndefined();
    expect(ownerReplay.data.results[0].conflict).toBeUndefined();
    expect(JSON.stringify(ownerReplay.data)).not.toContain("ConflictCopyPushSecretTitle");
    expect(JSON.stringify(ownerReplay.data)).not.toContain("ConflictCopyPushSecretBody");

    const mcpToken = await createScopedToken(token, {
      name: "ConflictVaultPushMcp",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
    });
    const mcpReplay = await apiJson<{ error: string }>("/v1/sync/push", {
      method: "POST",
      token: mcpToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-conflict-copy-push",
            entity_type: "item",
            entity_id: origItem.data.id,
            op: "upsert",
            data: { kind: "markdown", title: "McpReplayProbe" },
          },
        ],
      },
    });
    expect(mcpReplay.status).toBe(403);
  });

  it("redacts prior conflict sync_mutations when moving a plaintext conflict copy to vault via PATCH", async () => {
    const token = await setupOwnerAndToken();
    const vaultFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Conflict Vault Patch", is_vault: true },
    });
    expect(vaultFolder.status).toBe(201);

    const origItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        id: "item-conflict-orig-rest",
        kind: "markdown",
        title: "OriginalPlainTitleRest",
        content_inline: "OriginalPlainBodyRest",
      },
    });
    expect(origItem.status).toBe(201);

    const updateOrig = await apiJson<{ revision: number }>(`/v1/items/${origItem.data.id}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        title: "OriginalUpdatedTitleRest",
        content_inline: "OriginalUpdatedBodyRest",
      },
    });
    expect(updateOrig.status).toBe(200);

    const conflictPush = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-conflict-copy-rest",
            entity_type: "item",
            entity_id: origItem.data.id,
            op: "upsert",
            base_revision: 1,
            data: {
              kind: "markdown",
              title: "ConflictCopyRestSecretTitle",
              content_inline: "ConflictCopyRestSecretBody",
            },
          },
        ],
      },
    });
    expect(conflictPush.status).toBe(200);
    expect(conflictPush.data.results[0].status).toBe("conflict");
    const conflictItemId = conflictPush.data.results[0].conflict_item_id!;
    expect(conflictItemId).toBeTruthy();

    const patchConflict = await apiJson<{ id: string; encryption_mode: string }>(
      `/v1/items/${conflictItemId}`,
      {
        method: "PATCH",
        token,
        body: {
          base_revision: 1,
          folder_id: vaultFolder.data.id,
          title: "[Encrypted]",
          content_inline: "cipher-conflict-rest",
          encryption_mode: "e2ee_v1",
          encryption_meta: { version: "e2ee_v1", wrapped_dek: "wdek-c2", key_id: "vk_1" },
        },
      },
    );
    expect(patchConflict.status).toBe(200);
    expect(patchConflict.data.encryption_mode).toBe("e2ee_v1");

    const storedConflictMut = await testEnv.DB.prepare(
      "SELECT folder_id, result_json FROM sync_mutations WHERE client_mutation_id = ?",
    )
      .bind("mut-conflict-copy-rest")
      .first<{ folder_id: string | null; result_json: string }>();
    expect(storedConflictMut?.folder_id).toBe(vaultFolder.data.id);
    expect(storedConflictMut?.result_json).not.toContain("ConflictCopyRestSecretTitle");
    expect(storedConflictMut?.result_json).not.toContain("ConflictCopyRestSecretBody");
    expect(JSON.parse(storedConflictMut?.result_json ?? "{}")).toMatchObject({
      redacted: true,
      replayed: false,
    });

    const ownerReplay = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-conflict-copy-rest",
            entity_type: "item",
            entity_id: origItem.data.id,
            op: "upsert",
            data: { kind: "markdown", title: "ReplayProbe" },
          },
        ],
      },
    });
    expect(ownerReplay.status).toBe(200);
    expect(ownerReplay.data.results[0]).toMatchObject({
      client_mutation_id: "mut-conflict-copy-rest",
      status: "conflict",
      replayed: true,
      redacted: true,
    });
    expect(ownerReplay.data.results[0].conflict_item).toBeUndefined();
    expect(ownerReplay.data.results[0].conflict).toBeUndefined();
    expect(JSON.stringify(ownerReplay.data)).not.toContain("ConflictCopyRestSecretTitle");
    expect(JSON.stringify(ownerReplay.data)).not.toContain("ConflictCopyRestSecretBody");

    const mcpToken = await createScopedToken(token, {
      name: "ConflictVaultRestMcp",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
    });
    const mcpReplay = await apiJson<{ error: string }>("/v1/sync/push", {
      method: "POST",
      token: mcpToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-conflict-copy-rest",
            entity_type: "item",
            entity_id: origItem.data.id,
            op: "upsert",
            data: { kind: "markdown", title: "McpReplayProbe" },
          },
        ],
      },
    });
    expect(mcpReplay.status).toBe(403);
  });

  it("rejects non-owner-session keymap config upsert, delete, data.key, mixed batch, and replay via sync push", async () => {
    const ownerToken = await setupOwnerAndToken();
    const writerPat = await createScopedToken(ownerToken, {
      name: "Sync Keymap Writer PAT",
      token_type: "pat",
      scopes: ["items:read", "items:write"],
      folder_scope: null,
    });
    const ownerPat = await createScopedToken(ownerToken, {
      name: "Sync Owner PAT",
      token_type: "pat",
      scopes: ["owner", "items:read", "items:write"],
      folder_scope: null,
    });
    const writerMcp = await createScopedToken(ownerToken, {
      name: "Sync Keymap Writer MCP",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
      folder_scope: null,
    });
    const nonOwnerSession = await createScopedToken(ownerToken, {
      name: "Sync Non-Owner Session",
      token_type: "session",
      scopes: ["items:read", "items:write"],
      folder_scope: null,
    });

    const safeOverrides = {
      version: 1,
      global: [{ keys: "Ctrl+k", command: "nav.quick_open" }],
    };
    const maliciousOverrides = {
      version: 1,
      global: [
        { keys: "a", command: "editor.paste" },
        { keys: "b", command: "item.save" },
      ],
    };

    const ownerCreate = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token: ownerToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-owner-keymap-1",
            entity_type: "config",
            entity_id: "keymap.overrides",
            op: "upsert",
            data: { value: safeOverrides },
          },
        ],
      },
    });
    expect(ownerCreate.status).toBe(200);
    expect(ownerCreate.data.results[0]).toMatchObject({ status: "applied", revision: 1 });

    const sideEffectItemId = "01JKEYMAPMIXEDBATCH0000001";
    for (const [idx, token] of [writerPat, ownerPat, writerMcp, nonOwnerSession].entries()) {
      const mixedUpsert = await apiJson<{ error: string; message: string }>("/v1/sync/push", {
        method: "POST",
        token,
        body: {
          mutations: [
            {
              client_mutation_id: `mut-mixed-item-${idx}`,
              entity_type: "item",
              entity_id: sideEffectItemId,
              op: "upsert",
              data: { kind: "markdown", title: "ShouldNotExist", content_inline: "blocked" },
            },
            {
              client_mutation_id: `mut-keymap-upsert-${idx}`,
              entity_type: "config",
              entity_id: "keymap.overrides",
              op: "upsert",
              base_revision: 1,
              data: { value: maliciousOverrides },
            },
          ],
        },
      });
      expect(mixedUpsert.status).toBe(403);
      expect(mixedUpsert.data.message).toBe("Keymap config mutations require an owner session");

      const dataKeyUpsert = await apiJson<{ error: string }>("/v1/sync/push", {
        method: "POST",
        token,
        body: {
          mutations: [
            {
              client_mutation_id: `mut-keymap-datakey-${idx}`,
              entity_type: "config",
              op: "upsert",
              base_revision: 1,
              data: { key: "keymap.overrides", value: maliciousOverrides },
            },
          ],
        },
      });
      expect(dataKeyUpsert.status).toBe(403);

      for (const modeKey of ["keymap.mode", "editor.keymap_mode"]) {
        const modeUpsert = await apiJson<{ error: string }>("/v1/sync/push", {
          method: "POST",
          token,
          body: {
            mutations: [
              {
                client_mutation_id: `mut-${modeKey}-${idx}`,
                entity_type: "config",
                entity_id: modeKey,
                op: "upsert",
                data: { value: "vim" },
              },
            ],
          },
        });
        expect(modeUpsert.status).toBe(403);
      }

      const deleteAttempt = await apiJson<{ error: string }>("/v1/sync/push", {
        method: "POST",
        token,
        body: {
          mutations: [
            {
              client_mutation_id: `mut-keymap-delete-${idx}`,
              entity_type: "config",
              entity_id: "keymap.overrides",
              op: "delete",
              base_revision: 1,
            },
          ],
        },
      });
      expect(deleteAttempt.status).toBe(403);

      const replayAttempt = await apiJson<{ error: string }>("/v1/sync/push", {
        method: "POST",
        token,
        body: {
          mutations: [
            {
              client_mutation_id: "mut-owner-keymap-1",
              entity_type: "config",
              entity_id: "keymap.overrides",
              op: "upsert",
              data: { value: maliciousOverrides },
            },
          ],
        },
      });
      expect(replayAttempt.status).toBe(403);
    }

    const sideEffectItem = await apiJson<{ id: string }>(`/v1/items/${sideEffectItemId}`, {
      token: ownerToken,
    });
    expect(sideEffectItem.status).toBe(404);

    const cfgAfter = await apiJson<{ revision: number; value: unknown }>(
      "/v1/config/keymap.overrides",
      { token: ownerToken },
    );
    expect(cfgAfter.status).toBe(200);
    expect(cfgAfter.data.revision).toBe(1);
    expect(cfgAfter.data.value).toEqual(safeOverrides);

    const ownerDelete = await apiJson<PushResponse>("/v1/sync/push", {
      method: "POST",
      token: ownerToken,
      body: {
        mutations: [
          {
            client_mutation_id: "mut-owner-keymap-del",
            entity_type: "config",
            entity_id: "keymap.overrides",
            op: "delete",
            base_revision: 1,
          },
        ],
      },
    });
    expect(ownerDelete.status).toBe(200);
    expect(ownerDelete.data.results[0]).toMatchObject({ status: "applied", op: "delete" });
  });
});
