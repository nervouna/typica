import { applyD1Migrations, type D1Migration } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { sha256Hex } from "../src/auth/index";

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

beforeAll(async () => {
  await applyD1Migrations(testEnv.DB, testEnv.TEST_MIGRATIONS);
});

beforeEach(async () => {
  await resetAllTables();
});

describe("Auth, scopes, and folder allowlists across /v1 data routes", () => {
  it("rejects unauthenticated requests with 401 and enforces scopes and folder_scope", async () => {
    const unauth = await apiJson<{ error: string }>("/v1/items");
    expect(unauth.status).toBe(401);
    expect(unauth.headers.get("WWW-Authenticate")).toBe("Bearer");

    const ownerToken = await setupOwnerAndToken();
    const f1 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Allowed" },
    });
    expect(f1.status).toBe(201);
    const f2 = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Restricted" },
    });
    expect(f2.status).toBe(201);

    const item1 = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: { folder_id: f1.data.id, kind: "markdown", title: "Visible", content_inline: "hello" },
    });
    const item2 = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token: ownerToken,
      body: { folder_id: f2.data.id, kind: "markdown", title: "Hidden", content_inline: "secret" },
    });
    expect(item1.status).toBe(201);
    expect(item2.status).toBe(201);

    const readOnlyToken = await createScopedToken(ownerToken, {
      name: "Read Only",
      scopes: ["items:read"],
    });
    const writeBlocked = await apiJson<{ error: string }>("/v1/items", {
      method: "POST",
      token: readOnlyToken,
      body: { kind: "markdown", title: "Fail", content_inline: "no" },
    });
    expect(writeBlocked.status).toBe(403);

    const scopedMcpToken = await createScopedToken(ownerToken, {
      name: "Agent",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
      folder_scope: [f1.data.id],
    });

    const listScoped = await apiJson<{ items: Array<{ id: string }> }>("/v1/items", {
      token: scopedMcpToken,
    });
    expect(listScoped.status).toBe(200);
    expect(listScoped.data.items.map((i) => i.id)).toEqual([item1.data.id]);

    const deniedItem = await apiJson<{ error: string }>(`/v1/items/${item2.data.id}`, {
      token: scopedMcpToken,
    });
    expect(deniedItem.status).toBe(403);

    const deniedCreate = await apiJson<{ error: string }>("/v1/items", {
      method: "POST",
      token: scopedMcpToken,
      body: { folder_id: f2.data.id, kind: "markdown", title: "Nope", content_inline: "x" },
    });
    expect(deniedCreate.status).toBe(403);

    const deniedRootCreate = await apiJson<{ error: string }>("/v1/items", {
      method: "POST",
      token: scopedMcpToken,
      body: { kind: "markdown", title: "Root Nope", content_inline: "x" },
    });
    expect(deniedRootCreate.status).toBe(403);

    const nonOwnerPat = await createScopedToken(ownerToken, {
      name: "Writer PAT",
      scopes: ["items:read", "items:write"],
    });
    const permDenied = await apiJson<{ error: string }>(
      `/v1/items/${item1.data.id}?permanent=true`,
      { method: "DELETE", token: nonOwnerPat },
    );
    expect(permDenied.status).toBe(403);

    const ownerConfigPut = await apiJson<{ revision: number }>("/v1/config/theme.active", {
      method: "PUT",
      token: ownerToken,
      body: { value: "light" },
    });
    expect(ownerConfigPut.status).toBe(200);

    const configPutDeniedForScoped = await apiJson<{ error: string; message: string }>(
      "/v1/config/theme.active",
      {
        method: "PUT",
        token: scopedMcpToken,
        body: { value: "dark" },
      },
    );
    expect(configPutDeniedForScoped.status).toBe(403);

    const configPutBypassDenied = await apiJson<{ error: string; message: string }>(
      `/v1/config/theme.active?folder_id=${encodeURIComponent(f1.data.id)}`,
      {
        method: "PUT",
        token: scopedMcpToken,
        body: { value: "dark" },
      },
    );
    expect(configPutBypassDenied.status).toBe(403);
    expect(configPutBypassDenied.data.message).toBe(
      "Folder-scoped tokens cannot access global config",
    );

    const configGetBypassDenied = await apiJson<{ error: string; message: string }>(
      `/v1/config/theme.active?folder_id=${encodeURIComponent(f1.data.id)}`,
      { token: scopedMcpToken },
    );
    expect(configGetBypassDenied.status).toBe(403);
    expect(configGetBypassDenied.data.message).toBe(
      "Folder-scoped tokens cannot access global config",
    );
  });
});

describe("Folders and Tags CRUD", () => {
  it("supports hierarchical folders, cycle prevention, and soft/permanent delete", async () => {
    const token = await setupOwnerAndToken();

    const root = await apiJson<{ id: string; name: string; is_vault: boolean }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Projects", icon: "folder", sort_order: 1, is_vault: false },
    });
    expect(root.status).toBe(201);
    expect(root.data.name).toBe("Projects");
    expect(root.data.is_vault).toBe(false);

    const child = await apiJson<{ id: string; parent_id: string | null }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Typica", parent_id: root.data.id, sort_order: 2 },
    });
    expect(child.status).toBe(201);
    expect(child.data.parent_id).toBe(root.data.id);

    const cycleAttempt = await apiJson<{ error: string }>(`/v1/folders/${root.data.id}`, {
      method: "PATCH",
      token,
      body: { parent_id: child.data.id },
    });
    expect(cycleAttempt.status).toBe(400);

    const patched = await apiJson<{ id: string; name: string; ai_index_policy: string }>(
      `/v1/folders/${child.data.id}`,
      {
        method: "PATCH",
        token,
        body: { name: "Typica Core", ai_index_policy: "disabled" },
      },
    );
    expect(patched.status).toBe(200);
    expect(patched.data.name).toBe("Typica Core");
    expect(patched.data.ai_index_policy).toBe("disabled");

    const softDel = await apiJson<{ ok: boolean; permanent: boolean }>(
      `/v1/folders/${child.data.id}`,
      { method: "DELETE", token },
    );
    expect(softDel.status).toBe(200);
    expect(softDel.data.permanent).toBe(false);

    const listedActive = await apiJson<{ folders: Array<{ id: string }> }>("/v1/folders", {
      token,
    });
    expect(listedActive.data.folders.map((f) => f.id)).toEqual([root.data.id]);

    const listedWithDeleted = await apiJson<{ folders: Array<{ id: string }> }>(
      "/v1/folders?include_deleted=true",
      { token },
    );
    expect(listedWithDeleted.data.folders).toHaveLength(2);
  });

  it("supports tags creation, duplicate rejection, listing, and deletion", async () => {
    const token = await setupOwnerAndToken();

    const t1 = await apiJson<{ id: string; name: string; color: string | null }>("/v1/tags", {
      method: "POST",
      token,
      body: { name: "research/ml", color: "#3b82f6" },
    });
    expect(t1.status).toBe(201);
    expect(t1.data.name).toBe("research/ml");

    const dup = await apiJson<{ error: string }>("/v1/tags", {
      method: "POST",
      token,
      body: { name: "research/ml" },
    });
    expect(dup.status).toBe(409);

    const listRes = await apiJson<{ tags: Array<{ id: string; name: string }> }>("/v1/tags", {
      token,
    });
    expect(listRes.status).toBe(200);
    expect(listRes.data.tags).toHaveLength(1);

    const delRes = await apiJson<{ ok: boolean }>(`/v1/tags/${t1.data.id}`, {
      method: "DELETE",
      token,
    });
    expect(delRes.status).toBe(200);

    const afterDel = await apiJson<{ tags: Array<{ id: string }> }>("/v1/tags", { token });
    expect(afterDel.data.tags).toHaveLength(0);
  });

  it("rebuilds FTS entries when soft-deleting and reviving a tag", async () => {
    const token = await setupOwnerAndToken();

    const tagRes = await apiJson<{ id: string; name: string }>("/v1/tags", {
      method: "POST",
      token,
      body: { name: "tagftskeyword", color: "#10b981" },
    });
    expect(tagRes.status).toBe(201);

    const itemRes = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Untagged Title",
        content_inline: "plain body content",
        tag_ids: [tagRes.data.id],
      },
    });
    expect(itemRes.status).toBe(201);

    const beforeDelete = await apiJson<{ items: Array<{ id: string }> }>(
      "/v1/items?q=tagftskeyword",
      { token },
    );
    expect(beforeDelete.status).toBe(200);
    expect(beforeDelete.data.items.map((i) => i.id)).toEqual([itemRes.data.id]);

    const softDeleteTag = await apiJson<{ ok: boolean }>(`/v1/tags/${tagRes.data.id}`, {
      method: "DELETE",
      token,
    });
    expect(softDeleteTag.status).toBe(200);

    const afterDelete = await apiJson<{ items: Array<{ id: string }> }>(
      "/v1/items?q=tagftskeyword",
      { token },
    );
    expect(afterDelete.status).toBe(200);
    expect(afterDelete.data.items).toHaveLength(0);

    const reviveTag = await apiJson<{ id: string; deleted_at: number | null }>("/v1/tags", {
      method: "POST",
      token,
      body: { name: "tagftskeyword" },
    });
    expect(reviveTag.status).toBe(201);
    expect(reviveTag.data.id).toBe(tagRes.data.id);
    expect(reviveTag.data.deleted_at).toBeNull();

    const afterRevive = await apiJson<{ items: Array<{ id: string }> }>(
      "/v1/items?q=tagftskeyword",
      { token },
    );
    expect(afterRevive.status).toBe(200);
    expect(afterRevive.data.items.map((i) => i.id)).toEqual([itemRes.data.id]);
  });
});

describe("Items, optimistic 409, revisions/restore, 256KB limit, and FTS", () => {
  it("enforces 256 KB inline limit and supports full item lifecycle with revisions and restore", async () => {
    const token = await setupOwnerAndToken();
    const mcpToken = await createScopedToken(token, {
      name: "Claude",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
    });

    const tooBig = "a".repeat(256 * 1024 + 1);
    const oversizedRes = await apiJson<{ error: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "plaintext",
        mime_type: "text/plain",
        title: "Too large",
        content_inline: tooBig,
      },
    });
    expect(oversizedRes.status).toBe(413);

    const exactLimit = "b".repeat(256 * 1024);
    const exactRes = await apiJson<{ id: string; byte_size: number }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "plaintext",
        mime_type: "text/plain",
        title: "Exact 256KB",
        content_inline: exactLimit,
      },
    });
    expect(exactRes.status).toBe(201);
    expect(exactRes.data.byte_size).toBe(256 * 1024);

    const created = await apiJson<{
      id: string;
      revision: number;
      title: string;
      tags: Array<{ id: string; name: string }>;
    }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        mime_type: "text/markdown",
        title: "Architecture Notes",
        content_inline: "Initial body about typica sync",
        tags: ["architecture", "sync"],
      },
    });
    expect(created.status).toBe(201);
    expect(created.data.revision).toBe(1);
    expect(created.data.tags.map((t) => t.name).sort()).toEqual(["architecture", "sync"]);

    const missingBaseRev = await apiJson<{ error: string }>(`/v1/items/${created.data.id}`, {
      method: "PATCH",
      token,
      body: { title: "No rev" },
    });
    expect(missingBaseRev.status).toBe(400);

    const updated = await apiJson<{ revision: number; title: string; content_inline: string }>(
      `/v1/items/${created.data.id}`,
      {
        method: "PATCH",
        token: mcpToken,
        body: {
          base_revision: 1,
          title: "Architecture Notes v2",
          content_inline: "Updated body about cloudflare workers",
        },
      },
    );
    expect(updated.status).toBe(200);
    expect(updated.data.revision).toBe(2);

    const conflict = await apiJson<{ error: string; current_revision: number }>(
      `/v1/items/${created.data.id}`,
      {
        method: "PATCH",
        token,
        body: {
          base_revision: 1,
          title: "Stale update",
        },
      },
    );
    expect(conflict.status).toBe(409);
    expect(conflict.data.current_revision).toBe(2);

    const revisions = await apiJson<{
      revisions: Array<{ revision: number; title: string; actor: string }>;
    }>(`/v1/items/${created.data.id}/revisions`, { token });
    expect(revisions.status).toBe(200);
    expect(revisions.data.revisions).toHaveLength(2);
    expect(revisions.data.revisions[0]).toMatchObject({
      revision: 2,
      title: "Architecture Notes v2",
      actor: "mcp:Claude",
    });
    expect(revisions.data.revisions[1]).toMatchObject({
      revision: 1,
      title: "Architecture Notes",
      actor: "owner",
    });

    const restored = await apiJson<{
      revision: number;
      title: string;
      content_inline: string;
    }>(`/v1/items/${created.data.id}/restore/1`, {
      method: "POST",
      token,
      body: {},
    });
    expect(restored.status).toBe(200);
    expect(restored.data.revision).toBe(3);
    expect(restored.data.title).toBe("Architecture Notes");
    expect(restored.data.content_inline).toBe("Initial body about typica sync");

    const ftsSearch = await apiJson<{ items: Array<{ id: string }> }>(
      "/v1/items?q=typica&tag=architecture",
      { token },
    );
    expect(ftsSearch.status).toBe(200);
    expect(ftsSearch.data.items.map((i) => i.id)).toEqual([created.data.id]);

    const softDelete = await apiJson<{ ok: boolean; permanent: boolean }>(
      `/v1/items/${created.data.id}`,
      { method: "DELETE", token },
    );
    expect(softDelete.status).toBe(200);
    expect(softDelete.data.permanent).toBe(false);

    const ftsAfterSoftDelete = await apiJson<{ items: Array<{ id: string }> }>(
      "/v1/items?q=typica",
      { token },
    );
    expect(ftsAfterSoftDelete.data.items).toHaveLength(0);

    const permDelete = await apiJson<{ ok: boolean; permanent: boolean }>(
      `/v1/items/${created.data.id}?permanent=true`,
      { method: "DELETE", token },
    );
    expect(permDelete.status).toBe(200);
    expect(permDelete.data.permanent).toBe(true);

    const getAfterPerm = await apiJson<{ error: string }>(`/v1/items/${created.data.id}`, {
      token,
    });
    expect(getAfterPerm.status).toBe(404);
  });

  it("snapshots and restores kind and mime_type across item revisions", async () => {
    const token = await setupOwnerAndToken();

    const created = await apiJson<{
      id: string;
      revision: number;
      kind: string;
      mime_type: string;
    }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        mime_type: "text/markdown",
        title: "Format Shift",
        content_inline: "# Markdown v1",
      },
    });
    expect(created.status).toBe(201);
    expect(created.data.kind).toBe("markdown");
    expect(created.data.mime_type).toBe("text/markdown");

    const patched = await apiJson<{
      revision: number;
      kind: string;
      mime_type: string;
    }>(`/v1/items/${created.data.id}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        kind: "audio",
        mime_type: "audio/mpeg",
        title: "Format Shift Audio",
        content_inline: null,
      },
    });
    expect(patched.status).toBe(200);
    expect(patched.data.revision).toBe(2);
    expect(patched.data.kind).toBe("audio");
    expect(patched.data.mime_type).toBe("audio/mpeg");

    const revisions = await apiJson<{
      revisions: Array<{ revision: number; kind: string | null; mime_type: string | null }>;
    }>(`/v1/items/${created.data.id}/revisions`, { token });
    expect(revisions.status).toBe(200);
    expect(revisions.data.revisions[0]).toMatchObject({
      revision: 2,
      kind: "audio",
      mime_type: "audio/mpeg",
    });
    expect(revisions.data.revisions[1]).toMatchObject({
      revision: 1,
      kind: "markdown",
      mime_type: "text/markdown",
    });

    const restored = await apiJson<{
      revision: number;
      kind: string;
      mime_type: string;
      content_inline: string | null;
    }>(`/v1/items/${created.data.id}/restore/1`, {
      method: "POST",
      token,
      body: { base_revision: 2 },
    });
    expect(restored.status).toBe(200);
    expect(restored.data.revision).toBe(3);
    expect(restored.data.kind).toBe("markdown");
    expect(restored.data.mime_type).toBe("text/markdown");
    expect(restored.data.content_inline).toBe("# Markdown v1");
  });
});

describe("Links, backlinks, and graph", () => {
  it("extracts [[id]], ![[id]], and typica://item/<id> while ignoring missing targets", async () => {
    const token = await setupOwnerAndToken();

    const targetA = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: { kind: "markdown", title: "Target A", content_inline: "Alpha" },
    });
    const targetB = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: { kind: "image", mime_type: "image/png", title: "Target B" },
    });

    const source = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Source",
        content_inline: `See [[${targetA.data.id}|Alias]], embed ![[${targetB.data.id}]], deep typica://item/${targetA.data.id}, and dangling [[missing-id]] [[]]`,
      },
    });
    expect(source.status).toBe(201);

    const backlinksA = await apiJson<{
      backlinks: Array<{ source_item_id: string; link_type: string }>;
    }>(`/v1/items/${targetA.data.id}/backlinks`, { token });
    expect(backlinksA.status).toBe(200);
    expect(backlinksA.data.backlinks).toHaveLength(1);
    expect(backlinksA.data.backlinks[0]).toMatchObject({
      source_item_id: source.data.id,
      link_type: "reference",
    });

    const backlinksB = await apiJson<{
      backlinks: Array<{ source_item_id: string; link_type: string }>;
    }>(`/v1/items/${targetB.data.id}/backlinks`, { token });
    expect(backlinksB.data.backlinks).toHaveLength(1);
    expect(backlinksB.data.backlinks[0]).toMatchObject({
      source_item_id: source.data.id,
      link_type: "embed",
    });

    const graph = await apiJson<{
      nodes: Array<{ id: string }>;
      edges: Array<{ source: string; target: string; link_type: string }>;
    }>("/v1/graph", { token });
    expect(graph.status).toBe(200);
    expect(graph.data.nodes).toHaveLength(3);
    expect(graph.data.edges).toHaveLength(2);
  });
});

describe("Vault isolation (e2ee_v1)", () => {
  it("excludes e2ee_v1 items from items_fts, item_links, public shares, and server queries", async () => {
    const token = await setupOwnerAndToken();

    const secretMarker = "vaultultrasecretphrase99";
    const vaultItem = await apiJson<{ id: string; ai_index_status: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: `${secretMarker} [[some-id]]`,
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "abc", wrapped_dek: "def", key_id: "k1" },
      },
    });
    expect(vaultItem.status).toBe(201);
    expect(vaultItem.data.ai_index_status).toBe("disabled");

    const ftsRow = await testEnv.DB.prepare("SELECT item_id FROM items_fts WHERE item_id = ?")
      .bind(vaultItem.data.id)
      .first();
    expect(ftsRow).toBeNull();

    const searchRes = await apiJson<{ items: Array<{ id: string }> }>(
      `/v1/items?q=${secretMarker}`,
      { token },
    );
    expect(searchRes.status).toBe(200);
    expect(searchRes.data.items).toHaveLength(0);

    const shareRes = await apiJson<{ error: string }>("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: vaultItem.data.id },
    });
    expect(shareRes.status).toBe(403);

    const queryRes = await apiJson<{ error: string }>(`/v1/items/${vaultItem.data.id}/query`, {
      method: "POST",
      token,
      body: { start_line: 1, end_line: 1 },
    });
    expect(queryRes.status).toBe(403);

    const now = Date.now();
    await testEnv.DB.prepare(
      "INSERT INTO public_shares (slug, item_id, created_at) VALUES (?, ?, ?)",
    )
      .bind("e2eeslug", vaultItem.data.id, now)
      .run();

    const publicGet = await apiJson<{ error: string }>("/s/e2eeslug");
    expect(publicGet.status).toBe(403);
  });

  it("excludes e2ee_v1 items and vault-folder items from GET /v1/graph and /v1/search", async () => {
    const token = await setupOwnerAndToken();

    const vaultFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Vault Root", is_vault: true },
    });
    expect(vaultFolder.status).toBe(201);

    const vaultChildFolder = await apiJson<{ id: string }>("/v1/folders", {
      method: "POST",
      token,
      body: { name: "Vault Nested", parent_id: vaultFolder.data.id },
    });
    expect(vaultChildFolder.status).toBe(201);

    const publicPeer = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Public Graph Peer",
        content_inline: "Public peer note graphisolationtoken",
      },
    });
    expect(publicPeer.status).toBe(201);

    const e2eeItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: `graphisolationtoken [[${publicPeer.data.id}]]`,
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n1", wrapped_dek: "d1", key_id: "k1" },
      },
    });
    expect(e2eeItem.status).toBe(201);

    const vaultFolderItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        folder_id: vaultFolder.data.id,
        kind: "markdown",
        title: "Vault Folder Note",
        content_inline: `graphisolationtoken [[${publicPeer.data.id}]]`,
      },
    });
    expect(vaultFolderItem.status).toBe(201);

    const vaultChildItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        folder_id: vaultChildFolder.data.id,
        kind: "markdown",
        title: "Vault Child Note",
        content_inline: `graphisolationtoken [[${publicPeer.data.id}]]`,
      },
    });
    expect(vaultChildItem.status).toBe(201);

    const publicSource = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Public Graph Source",
        content_inline: `Links [[${publicPeer.data.id}]], [[${e2eeItem.data.id}]], [[${vaultFolderItem.data.id}]], and [[${vaultChildItem.data.id}]]`,
      },
    });
    expect(publicSource.status).toBe(201);

    const graphRes = await apiJson<{
      nodes: Array<{ id: string }>;
      edges: Array<{ source: string; target: string; link_type: string }>;
    }>("/v1/graph", { token });
    expect(graphRes.status).toBe(200);
    const nodeIds = graphRes.data.nodes.map((node) => node.id);
    expect(nodeIds).toContain(publicPeer.data.id);
    expect(nodeIds).toContain(publicSource.data.id);
    expect(nodeIds).not.toContain(e2eeItem.data.id);
    expect(nodeIds).not.toContain(vaultFolderItem.data.id);
    expect(nodeIds).not.toContain(vaultChildItem.data.id);
    expect(graphRes.data.edges).toHaveLength(1);
    expect(graphRes.data.edges[0]).toMatchObject({
      source: publicSource.data.id,
      target: publicPeer.data.id,
      link_type: "reference",
    });

    const vaultFolderGraph = await apiJson<{
      nodes: Array<{ id: string }>;
      edges: Array<{ source: string; target: string }>;
    }>(`/v1/graph?folder_id=${encodeURIComponent(vaultFolder.data.id)}`, { token });
    expect(vaultFolderGraph.status).toBe(200);
    expect(vaultFolderGraph.data.nodes).toHaveLength(0);
    expect(vaultFolderGraph.data.edges).toHaveLength(0);

    const searchRes = await apiJson<{
      total: number;
      results: Array<{ item_id: string }>;
    }>("/v1/search", {
      method: "POST",
      token,
      body: { query: "graphisolationtoken", mode: "keyword" },
    });
    expect(searchRes.status).toBe(200);
    expect(searchRes.data.total).toBe(1);
    expect(searchRes.data.results.map((hit) => hit.item_id)).toEqual([publicPeer.data.id]);
  });

  it("preserves encryption_mode and encryption_meta across item revisions and restore", async () => {
    const token = await setupOwnerAndToken();
    const rev1Meta = { nonce: "nonce-r1", wrapped_dek: "dek-r1", key_id: "key-1" };
    const rev2Meta = { nonce: "nonce-r2", wrapped_dek: "dek-r2", key_id: "key-2" };

    const created = await apiJson<{
      id: string;
      revision: number;
      content_inline: string;
      encryption_mode: string;
      encryption_meta: Record<string, unknown> | null;
    }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "[Encrypted v1]",
        content_inline: "ciphertext-rev-1",
        encryption_mode: "e2ee_v1",
        encryption_meta: rev1Meta,
      },
    });
    expect(created.status).toBe(201);
    expect(created.data.revision).toBe(1);
    expect(created.data.encryption_mode).toBe("e2ee_v1");
    expect(created.data.encryption_meta).toEqual(rev1Meta);

    const patched = await apiJson<{
      revision: number;
      content_inline: string;
      encryption_mode: string;
      encryption_meta: Record<string, unknown> | null;
    }>(`/v1/items/${created.data.id}`, {
      method: "PATCH",
      token,
      body: {
        base_revision: 1,
        title: "[Encrypted v2]",
        content_inline: "ciphertext-rev-2",
        encryption_mode: "e2ee_v1",
        encryption_meta: rev2Meta,
      },
    });
    expect(patched.status).toBe(200);
    expect(patched.data.revision).toBe(2);
    expect(patched.data.content_inline).toBe("ciphertext-rev-2");
    expect(patched.data.encryption_meta).toEqual(rev2Meta);

    const revisionsRes = await apiJson<{
      revisions: Array<{
        revision: number;
        encryption_mode: string;
        encryption_meta: Record<string, unknown> | null;
      }>;
    }>(`/v1/items/${created.data.id}/revisions`, { token });
    expect(revisionsRes.status).toBe(200);
    expect(revisionsRes.data.revisions[0]).toMatchObject({
      revision: 2,
      encryption_mode: "e2ee_v1",
      encryption_meta: rev2Meta,
    });
    expect(revisionsRes.data.revisions[1]).toMatchObject({
      revision: 1,
      encryption_mode: "e2ee_v1",
      encryption_meta: rev1Meta,
    });

    const restored = await apiJson<{
      revision: number;
      title: string;
      content_inline: string;
      encryption_mode: string;
      encryption_meta: Record<string, unknown> | null;
    }>(`/v1/items/${created.data.id}/restore/1`, {
      method: "POST",
      token,
      body: { base_revision: 2 },
    });
    expect(restored.status).toBe(200);
    expect(restored.data.revision).toBe(3);
    expect(restored.data.title).toBe("[Encrypted v1]");
    expect(restored.data.content_inline).toBe("ciphertext-rev-1");
    expect(restored.data.encryption_mode).toBe("e2ee_v1");
    expect(restored.data.encryption_meta).toEqual(rev1Meta);
  });
});

describe("Config and Public Shares", () => {
  it("supports config get/put with optimistic concurrency and public shares with optional password", async () => {
    const token = await setupOwnerAndToken();

    const missingCfg = await apiJson<{ error: string }>("/v1/config/theme.active", { token });
    expect(missingCfg.status).toBe(404);

    const put1 = await apiJson<{ key: string; value: unknown; revision: number }>(
      "/v1/config/theme.active",
      {
        method: "PUT",
        token,
        body: { value: { name: "nord", fontSize: 16 } },
      },
    );
    expect(put1.status).toBe(200);
    expect(put1.data.revision).toBe(1);

    const putConflict = await apiJson<{ error: string }>("/v1/config/theme.active", {
      method: "PUT",
      token,
      body: { value: { name: "dracula" }, base_revision: 99 },
    });
    expect(putConflict.status).toBe(409);

    const getCfg = await apiJson<{ value: { name: string }; revision: number }>(
      "/v1/config/theme.active",
      { token },
    );
    expect(getCfg.status).toBe(200);
    expect(getCfg.data.value.name).toBe("nord");

    const item = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Public Essay",
        content_inline: "# Typica Public Essay",
      },
    });

    const openShare = await apiJson<{ slug: string }>("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: item.data.id, slug: "essay-open" },
    });
    expect(openShare.status).toBe(201);

    const publicOpen = await apiJson<{ item: { title: string; content_inline: string } }>(
      "/s/essay-open",
    );
    expect(publicOpen.status).toBe(200);
    expect(publicOpen.data.item.title).toBe("Public Essay");

    const protectedShare = await apiJson<{ slug: string; has_password: boolean }>("/v1/shares", {
      method: "POST",
      token,
      body: {
        item_id: item.data.id,
        slug: "essay-locked",
        password: "share-secret-pw",
      },
    });
    expect(protectedShare.status).toBe(201);
    expect(protectedShare.data.has_password).toBe(true);

    const noPw = await apiJson<{ error: string }>("/s/essay-locked");
    expect(noPw.status).toBe(401);
    expect(noPw.headers.get("WWW-Authenticate")).toContain("Basic");

    const wrongPw = await apiJson<{ error: string }>("/s/essay-locked", {
      headers: { "X-Share-Password": "wrong" },
    });
    expect(wrongPw.status).toBe(403);

    const rightPw = await apiJson<{ item: { title: string } }>("/s/essay-locked", {
      headers: { "X-Share-Password": "share-secret-pw" },
    });
    expect(rightPw.status).toBe(200);
    expect(rightPw.data.item.title).toBe("Public Essay");

    const revoke = await apiJson<{ ok: boolean }>("/v1/shares/essay-open", {
      method: "DELETE",
      token,
    });
    expect(revoke.status).toBe(200);

    const afterRevoke = await apiJson<{ error: string }>("/s/essay-open");
    expect(afterRevoke.status).toBe(410);

    const pastTime = Date.now() - 10_000;
    await testEnv.DB.prepare(
      "INSERT INTO public_shares (slug, item_id, expires_at, allow_download, created_at) VALUES (?, ?, ?, 0, ?)",
    )
      .bind("essay-expired", item.data.id, pastTime, pastTime - 5000)
      .run();

    const expiredRes = await apiJson<{ error: string }>("/s/essay-expired");
    expect(expiredRes.status).toBe(410);

    const noDownloadShare = await apiJson<{ slug: string }>("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: item.data.id, slug: "essay-nodl", allow_download: false },
    });
    expect(noDownloadShare.status).toBe(201);

    const downloadBlocked = await apiJson<{ error: string }>("/s/essay-nodl?download=1");
    expect(downloadBlocked.status).toBe(403);

    const hashCheck = await sha256Hex("unused");
    expect(hashCheck).toHaveLength(64);
  });

  it("restricts keymap config writes to owner session tokens while preserving theme config and read access", async () => {
    const ownerToken = await setupOwnerAndToken();
    const writerPat = await createScopedToken(ownerToken, {
      name: "Keymap Writer PAT",
      token_type: "pat",
      scopes: ["items:read", "items:write"],
      folder_scope: null,
    });
    const ownerPat = await createScopedToken(ownerToken, {
      name: "Owner Scoped PAT",
      token_type: "pat",
      scopes: ["owner", "items:read", "items:write"],
      folder_scope: null,
    });
    const writerMcp = await createScopedToken(ownerToken, {
      name: "Keymap Writer MCP",
      token_type: "mcp",
      scopes: ["items:read", "items:write"],
      folder_scope: null,
    });
    const ownerMcp = await createScopedToken(ownerToken, {
      name: "Owner Scoped MCP",
      token_type: "mcp",
      scopes: ["owner", "items:read", "items:write"],
      folder_scope: null,
    });
    const nonOwnerSession = await createScopedToken(ownerToken, {
      name: "Non-Owner Session",
      token_type: "session",
      scopes: ["items:read", "items:write"],
      folder_scope: null,
    });

    for (const nonSessionOwnerToken of [ownerPat, ownerMcp]) {
      const mintSessionRes = await apiJson<{ error: string; message: string }>("/v1/auth/tokens", {
        method: "POST",
        token: nonSessionOwnerToken,
        body: {
          name: "Escalated Keymap Session",
          token_type: "session",
          scopes: ["owner", "items:read", "items:write"],
        },
      });
      expect(mintSessionRes.status).toBe(403);
      expect(mintSessionRes.data.message).toBe("Issuing session tokens requires an owner session");
    }

    const maliciousOverrides = {
      version: 1,
      global: [
        { keys: "a", command: "editor.paste" },
        { keys: "b", command: "item.save" },
      ],
    };

    const nonOwnerTokens = [writerPat, ownerPat, writerMcp, ownerMcp, nonOwnerSession];
    for (const token of nonOwnerTokens) {
      for (const path of [
        "/v1/config/keymap.overrides",
        "/v1/config/keymap%2Eoverrides",
        "/v1/config/%20keymap.overrides%20",
        "/v1/config/keymap.mode",
        "/v1/config/editor.keymap_mode",
      ]) {
        const res = await apiJson<{ error: string; message: string }>(path, {
          method: "PUT",
          token,
          body: {
            value: path.includes("overrides") ? maliciousOverrides : "vim",
          },
        });
        expect(res.status).toBe(403);
        expect(res.data.message).toBe("Keymap config writes require an owner session");
      }
    }

    const notCreated = await apiJson<{ error: string }>("/v1/config/keymap.overrides", {
      token: ownerToken,
    });
    expect(notCreated.status).toBe(404);

    const themeWriteByPat = await apiJson<{ revision: number }>("/v1/config/theme.active", {
      method: "PUT",
      token: writerPat,
      body: { value: "dark" },
    });
    expect(themeWriteByPat.status).toBe(200);

    const safeOverrides = {
      version: 1,
      global: [{ keys: "Ctrl+k", command: "nav.quick_open" }],
    };
    const ownerOverridesPut = await apiJson<{ revision: number; value: unknown }>(
      "/v1/config/keymap.overrides",
      {
        method: "PUT",
        token: ownerToken,
        body: { value: safeOverrides },
      },
    );
    expect(ownerOverridesPut.status).toBe(200);
    expect(ownerOverridesPut.data.revision).toBe(1);

    const ownerModePut = await apiJson<{ revision: number }>("/v1/config/keymap.mode", {
      method: "PUT",
      token: ownerToken,
      body: { value: "vim" },
    });
    expect(ownerModePut.status).toBe(200);

    const ownerLegacyModePut = await apiJson<{ revision: number }>(
      "/v1/config/editor.keymap_mode",
      {
        method: "PUT",
        token: ownerToken,
        body: { value: "emacs" },
      },
    );
    expect(ownerLegacyModePut.status).toBe(200);

    const readByPat = await apiJson<{ revision: number; value: unknown }>(
      "/v1/config/keymap.overrides",
      { token: writerPat },
    );
    expect(readByPat.status).toBe(200);
    expect(readByPat.data.value).toEqual(safeOverrides);

    for (const token of nonOwnerTokens) {
      const overwrite = await apiJson<{ error: string }>("/v1/config/keymap.overrides", {
        method: "PUT",
        token,
        body: { value: maliciousOverrides },
      });
      expect(overwrite.status).toBe(403);
    }

    const stillSafe = await apiJson<{ revision: number; value: unknown }>(
      "/v1/config/keymap.overrides",
      { token: ownerToken },
    );
    expect(stillSafe.status).toBe(200);
    expect(stillSafe.data.revision).toBe(1);
    expect(stillSafe.data.value).toEqual(safeOverrides);
  });
});
