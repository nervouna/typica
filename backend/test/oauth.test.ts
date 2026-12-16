import { applyD1Migrations, type D1Migration } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";

interface TestEnv extends Cloudflare.Env {
  TEST_MIGRATIONS: D1Migration[];
}

const testEnv = env as TestEnv;
const TEST_BOOTSTRAP_SECRET = testEnv.BOOTSTRAP_SECRET ?? "test-bootstrap-secret-1234";
const BASE_URL = "http://localhost:8787";

function toBase64Url(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

async function generatePkcePair(): Promise<{ verifier: string; challenge: string }> {
  const random = crypto.getRandomValues(new Uint8Array(32));
  const verifier = toBase64Url(random);
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier));
  const challenge = toBase64Url(new Uint8Array(digest));
  return { verifier, challenge };
}

async function resetAllTables() {
  await testEnv.DB.batch([
    testEnv.DB.prepare("DELETE FROM oauth_refresh_tokens"),
    testEnv.DB.prepare("DELETE FROM oauth_authorization_codes"),
    testEnv.DB.prepare("DELETE FROM oauth_clients"),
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
  const response = await exports.default.fetch(`${BASE_URL}/v1/auth/setup`, {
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

async function registerOAuthClient(payload: Record<string, unknown>) {
  const response = await exports.default.fetch(`${BASE_URL}/oauth/register`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
  const data = await response.json<Record<string, unknown>>();
  return { status: response.status, data, headers: response.headers };
}

async function postForm(url: string, body: Record<string, string | string[]>, headers: Record<string, string> = {}) {
  const params = new URLSearchParams();
  for (const [k, v] of Object.entries(body)) {
    if (Array.isArray(v)) {
      for (const item of v) {
        params.append(k, item);
      }
    } else {
      params.set(k, v);
    }
  }
  return exports.default.fetch(url, {
    method: "POST",
    redirect: "manual",
    headers: {
      "Content-Type": "application/x-www-form-urlencoded",
      ...headers,
    },
    body: params.toString(),
  });
}

async function mcpRpc(token: string, method: string, params?: Record<string, unknown>, id = 1) {
  const response = await exports.default.fetch(`${BASE_URL}/mcp`, {
    method: "POST",
    headers: {
      Authorization: `Bearer ${token}`,
      "Content-Type": "application/json",
    },
    body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
  });
  const text = await response.text();
  return {
    status: response.status,
    data: text ? JSON.parse(text) : null,
    headers: response.headers,
  };
}

async function issuePublicOAuthTokens(
  ownerToken: string,
  clientId: string,
  redirectUri: string,
  scope = "items:read items:write search",
) {
  const pkce = await generatePkcePair();
  const authRes = await postForm(
    `${BASE_URL}/oauth/authorize`,
    {
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      scope,
    },
    { Authorization: `Bearer ${ownerToken}` },
  );
  expect(authRes.status).toBe(302);
  const code = new URL(authRes.headers.get("Location")!).searchParams.get("code")!;
  const tokenRes = await postForm(`${BASE_URL}/oauth/token`, {
    grant_type: "authorization_code",
    client_id: clientId,
    code,
    redirect_uri: redirectUri,
    code_verifier: pkce.verifier,
  });
  expect(tokenRes.status).toBe(200);
  return tokenRes.json<{ access_token: string; refresh_token: string; scope: string }>();
}

beforeAll(async () => {
  await applyD1Migrations(testEnv.DB, testEnv.TEST_MIGRATIONS);
});

beforeEach(async () => {
  await resetAllTables();
});

describe("OAuth 2.1 Discovery & Dynamic Client Registration", () => {
  it("serves RFC 9728 Protected Resource Metadata and RFC 8414 Authorization Server Metadata", async () => {
    const prmRes = await exports.default.fetch(`${BASE_URL}/.well-known/oauth-protected-resource`);
    expect(prmRes.status).toBe(200);
    const prm = await prmRes.json<{
      resource: string;
      authorization_servers: string[];
      scopes_supported: string[];
      bearer_methods_supported: string[];
    }>();
    expect(prm.resource).toBe(`${BASE_URL}/mcp`);
    expect(prm.authorization_servers).toEqual([BASE_URL]);
    expect(prm.scopes_supported).toEqual(["items:read", "items:write", "search", "ai:read"]);
    expect(prm.bearer_methods_supported).toEqual(["header"]);

    const asRes = await exports.default.fetch(`${BASE_URL}/.well-known/oauth-authorization-server`);
    expect(asRes.status).toBe(200);
    const asMeta = await asRes.json<{
      issuer: string;
      authorization_endpoint: string;
      token_endpoint: string;
      registration_endpoint: string;
      revocation_endpoint: string;
      response_types_supported: string[];
      grant_types_supported: string[];
      code_challenge_methods_supported: string[];
      scopes_supported: string[];
      token_endpoint_auth_methods_supported: string[];
    }>();
    expect(asMeta.issuer).toBe(BASE_URL);
    expect(asMeta.authorization_endpoint).toBe(`${BASE_URL}/oauth/authorize`);
    expect(asMeta.token_endpoint).toBe(`${BASE_URL}/oauth/token`);
    expect(asMeta.registration_endpoint).toBe(`${BASE_URL}/oauth/register`);
    expect(asMeta.revocation_endpoint).toBe(`${BASE_URL}/oauth/revoke`);
    expect(asMeta.response_types_supported).toEqual(["code"]);
    expect(asMeta.grant_types_supported).toEqual(["authorization_code", "refresh_token"]);
    expect(asMeta.code_challenge_methods_supported).toEqual(["S256"]);
    expect(asMeta.scopes_supported).toEqual(["items:read", "items:write", "search", "ai:read"]);
    expect(asMeta.token_endpoint_auth_methods_supported).toContain("none");
  });

  it("includes WWW-Authenticate resource_metadata on all /mcp 401 responses while preserving /v1/* Bearer header", async () => {
    const unauthPostMcp = await exports.default.fetch(`${BASE_URL}/mcp`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize" }),
    });
    expect(unauthPostMcp.status).toBe(401);
    expect(unauthPostMcp.headers.get("WWW-Authenticate")).toBe(
      `Bearer resource_metadata="${BASE_URL}/.well-known/oauth-protected-resource"`,
    );

    const unauthGetMcp = await exports.default.fetch(`${BASE_URL}/mcp`);
    expect(unauthGetMcp.status).toBe(401);
    expect(unauthGetMcp.headers.get("WWW-Authenticate")).toBe(
      `Bearer resource_metadata="${BASE_URL}/.well-known/oauth-protected-resource"`,
    );

    const unauthDeleteMcp = await exports.default.fetch(`${BASE_URL}/mcp`, { method: "DELETE" });
    expect(unauthDeleteMcp.status).toBe(401);
    expect(unauthDeleteMcp.headers.get("WWW-Authenticate")).toBe(
      `Bearer resource_metadata="${BASE_URL}/.well-known/oauth-protected-resource"`,
    );

    const unauthItems = await exports.default.fetch(`${BASE_URL}/v1/items`);
    expect(unauthItems.status).toBe(401);
    expect(unauthItems.headers.get("WWW-Authenticate")).toBe("Bearer");
  });

  it("registers valid OAuth clients via RFC 7591 and rejects unsafe redirect URIs and invalid scopes", async () => {
    const valid = await registerOAuthClient({
      client_name: "Claude Desktop",
      redirect_uris: [
        "http://127.0.0.1:43210/callback",
        "http://localhost:3000/cb",
        "https://app.example.com/oauth/callback",
        "cursor://anysphere.cursor-retrieval/oauth/callback",
      ],
      scope: "items:read search",
    });
    expect(valid.status).toBe(201);
    expect(typeof valid.data.client_id).toBe("string");
    expect(valid.data.client_name).toBe("Claude Desktop");
    expect(valid.data.token_endpoint_auth_method).toBe("none");
    expect(valid.data.scope).toBe("items:read search");
    expect(valid.data.client_secret).toBeUndefined();

    const confidential = await registerOAuthClient({
      client_name: "Server Agent",
      redirect_uris: ["https://agent.example.com/cb"],
      token_endpoint_auth_method: "client_secret_basic",
    });
    expect(confidential.status).toBe(201);
    expect(typeof confidential.data.client_secret).toBe("string");

    const invalidRedirectCases = [
      ["http://evil.example.com/callback"],
      ["http://192.168.1.50/callback"],
      ["https://app.example.com/cb#fragment"],
      ["https://user:pass@app.example.com/cb"],
      ["javascript:alert(1)"],
      ["data:text/html,hi"],
      ["https://app.example.com/*"],
      [],
    ];

    for (const redirect_uris of invalidRedirectCases) {
      const bad = await registerOAuthClient({
        client_name: "Bad Client",
        redirect_uris,
      });
      expect(bad.status).toBe(400);
      expect(bad.data.error).toBeTruthy();
    }

    const ownerScopeRejected = await registerOAuthClient({
      client_name: "Privilege Escalation",
      redirect_uris: ["http://127.0.0.1:9999/cb"],
      scope: "items:read owner",
    });
    expect(ownerScopeRejected.status).toBe(400);
    expect(ownerScopeRejected.data.error).toBe("invalid_scope");
  });
});

describe("OAuth 2.1 Authorization, PKCE S256, Rotation, Revocation, and Isolation", () => {
  it("renders consent HTML, enforces PKCE S256, authenticates owner credentials, exchanges code, and enforces scopes/folders/vault isolation", async () => {
    const ownerToken = await setupOwnerAndToken();
    const allowedFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "MCP Inbox", is_vault: false }),
    });
    expect(allowedFolderRes.status).toBe(201);
    const allowedFolder = await allowedFolderRes.json<{ id: string }>();

    const blockedFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Private Notes", is_vault: false }),
    });
    expect(blockedFolderRes.status).toBe(201);
    const blockedFolder = await blockedFolderRes.json<{ id: string }>();

    const vaultFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Secret Vault Folder", is_vault: true }),
    });
    expect(vaultFolderRes.status).toBe(201);
    const vaultFolder = await vaultFolderRes.json<{ id: string }>();

    const allowedItemRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        folder_id: allowedFolder.id,
        kind: "markdown",
        title: "Inbox Draft",
        content_inline: "OAuth reachable alpha note",
      }),
    });
    expect(allowedItemRes.status).toBe(201);
    const allowedItem = await allowedItemRes.json<{ id: string }>();

    const blockedItemRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        folder_id: blockedFolder.id,
        kind: "markdown",
        title: "Blocked Folder Note",
        content_inline: "OAuth forbidden beta secret",
      }),
    });
    expect(blockedItemRes.status).toBe(201);
    const blockedItem = await blockedItemRes.json<{ id: string }>();

    const vaultItemRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        folder_id: allowedFolder.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "ciphertext-vault-secret",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n1", wrapped_dek: "d1", key_id: "k1" },
      }),
    });
    expect(vaultItemRes.status).toBe(201);
    const vaultItem = await vaultItemRes.json<{ id: string }>();

    const vaultFolderItemRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        folder_id: vaultFolder.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "ciphertext-vault-folder-secret",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n2", wrapped_dek: "d2", key_id: "k2" },
      }),
    });
    expect(vaultFolderItemRes.status).toBe(201);
    const vaultFolderItem = await vaultFolderItemRes.json<{ id: string }>();

    const reg = await registerOAuthClient({
      client_name: "OAuthTestClient",
      redirect_uris: ["http://127.0.0.1:41000/cb"],
      scope: "items:read items:write search",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;
    const redirectUri = "http://127.0.0.1:41000/cb";
    const pkce = await generatePkcePair();

    const badMethodGet = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent(redirectUri)}&code_challenge=${encodeURIComponent(pkce.challenge)}&code_challenge_method=plain&state=s1`,
    );
    expect(badMethodGet.status).toBe(400);

    const badRedirectGet = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent("http://127.0.0.1:41000/other")}&code_challenge=${encodeURIComponent(pkce.challenge)}&code_challenge_method=S256`,
      { redirect: "manual" },
    );
    expect(badRedirectGet.status).toBe(400);

    const consentUnauth = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent(redirectUri)}&code_challenge=${encodeURIComponent(pkce.challenge)}&code_challenge_method=S256&scope=${encodeURIComponent("items:read search")}&state=xyz`,
    );
    expect(consentUnauth.status).toBe(200);
    expect(consentUnauth.headers.get("Content-Type")).toContain("text/html");
    const htmlUnauth = await consentUnauth.text();
    expect(htmlUnauth).toContain("OAuthTestClient");
    expect(htmlUnauth).toContain("items:read");
    expect(htmlUnauth).toContain("search");
    expect(htmlUnauth).toContain("folder_scope");
    expect(htmlUnauth).not.toContain("MCP Inbox");
    expect(htmlUnauth).not.toContain("Secret Vault Folder");

    const consentAuthed = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent(redirectUri)}&code_challenge=${encodeURIComponent(pkce.challenge)}&code_challenge_method=S256&scope=${encodeURIComponent("items:read search")}&state=xyz`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(consentAuthed.status).toBe(200);
    const htmlAuthed = await consentAuthed.text();
    expect(htmlAuthed).toContain("MCP Inbox");
    expect(htmlAuthed).toContain("Private Notes");
    expect(htmlAuthed).not.toContain("Secret Vault Folder");

    const wrongCreds = await postForm(`${BASE_URL}/oauth/authorize`, {
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      scope: "items:read search",
      state: "xyz",
      username: "owner",
      password: "wrong-password-123",
    });
    expect(wrongCreds.status).toBe(401);

    const denyRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      state: "deny-state",
      decision: "deny",
    });
    expect(denyRes.status).toBe(302);
    const denyLocation = new URL(denyRes.headers.get("Location")!);
    expect(denyLocation.searchParams.get("error")).toBe("access_denied");
    expect(denyLocation.searchParams.get("state")).toBe("deny-state");

    const authApprove = await postForm(`${BASE_URL}/oauth/authorize`, {
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      scopes: ["items:read", "search"],
      folder_scope: allowedFolder.id,
      state: "state-123",
      username: "owner",
      password: "correct-horse-battery-staple",
    });
    expect(authApprove.status).toBe(302);
    const redirectLocation = new URL(authApprove.headers.get("Location")!);
    expect(redirectLocation.origin + redirectLocation.pathname).toBe(redirectUri);
    expect(redirectLocation.searchParams.get("state")).toBe("state-123");
    const authCode = redirectLocation.searchParams.get("code")!;
    expect(authCode.length).toBeGreaterThan(20);

    const badVerifierRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: authCode,
      redirect_uri: redirectUri,
      code_verifier: "A".repeat(43),
    });
    expect(badVerifierRes.status).toBe(400);

    const replayUsedCodeRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: authCode,
      redirect_uri: redirectUri,
      code_verifier: pkce.verifier,
    });
    expect(replayUsedCodeRes.status).toBe(400);

    const pkce2 = await generatePkcePair();
    const authApprove2 = await postForm(
      `${BASE_URL}/oauth/authorize`,
      {
        response_type: "code",
        client_id: clientId,
        redirect_uri: redirectUri,
        code_challenge: pkce2.challenge,
        code_challenge_method: "S256",
        scopes: ["items:read", "search"],
        folder_scope: allowedFolder.id,
        state: "state-456",
      },
      { Authorization: `Bearer ${ownerToken}` },
    );
    expect(authApprove2.status).toBe(302);
    const authCode2 = new URL(authApprove2.headers.get("Location")!).searchParams.get("code")!;

    const tokenRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: authCode2,
      redirect_uri: redirectUri,
      code_verifier: pkce2.verifier,
    });
    expect(tokenRes.status).toBe(200);
    expect(tokenRes.headers.get("Cache-Control")).toBe("no-store");
    const tokenJson = await tokenRes.json<{
      access_token: string;
      token_type: string;
      expires_in: number;
      refresh_token: string;
      scope: string;
    }>();
    expect(tokenJson.token_type).toBe("Bearer");
    expect(tokenJson.expires_in).toBe(3600);
    expect(tokenJson.scope).toBe("items:read search");

    const replayAfterSuccess = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: authCode2,
      redirect_uri: redirectUri,
      code_verifier: pkce2.verifier,
    });
    expect(replayAfterSuccess.status).toBe(400);

    const revokedByReplay = await mcpRpc(tokenJson.access_token, "tools/list");
    expect(revokedByReplay.status).toBe(401);

    const pkce3 = await generatePkcePair();
    const authApprove3 = await postForm(
      `${BASE_URL}/oauth/authorize`,
      {
        response_type: "code",
        client_id: clientId,
        redirect_uri: redirectUri,
        code_challenge: pkce3.challenge,
        code_challenge_method: "S256",
        scopes: ["items:read", "search"],
        folder_scope: allowedFolder.id,
        state: "state-789",
      },
      { Authorization: `Bearer ${ownerToken}` },
    );
    expect(authApprove3.status).toBe(302);
    const authCode3 = new URL(authApprove3.headers.get("Location")!).searchParams.get("code")!;

    const validTokensRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: authCode3,
      redirect_uri: redirectUri,
      code_verifier: pkce3.verifier,
    });
    expect(validTokensRes.status).toBe(200);
    const validTokens = await validTokensRes.json<{
      access_token: string;
      refresh_token: string;
      scope: string;
    }>();

    const listItemsMcp = await mcpRpc(validTokens.access_token, "tools/call", {
      name: "list_items",
      arguments: {},
    });
    expect(listItemsMcp.status).toBe(200);
    const listedItems = JSON.parse(listItemsMcp.data.result.content[0].text) as {
      items: Array<{ id: string }>;
    };
    expect(listedItems.items.map((i) => i.id)).toEqual([allowedItem.id]);

    const blockedMcp = await mcpRpc(validTokens.access_token, "tools/call", {
      name: "get_item",
      arguments: { id: blockedItem.id },
    });
    expect(blockedMcp.status).toBe(200);
    expect(blockedMcp.data.error?.code).toBe(-32003);

    const vaultMcp = await mcpRpc(validTokens.access_token, "tools/call", {
      name: "get_item",
      arguments: { id: vaultItem.id },
    });
    expect(vaultMcp.status).toBe(200);
    expect(vaultMcp.data.result?.isError).toBe(true);

    const vaultFolderMcp = await mcpRpc(validTokens.access_token, "tools/call", {
      name: "get_item",
      arguments: { id: vaultFolderItem.id },
    });
    expect(vaultFolderMcp.status).toBe(200);
    expect(vaultFolderMcp.data.error?.code).toBe(-32003);

    const writeBlockedMcp = await mcpRpc(validTokens.access_token, "tools/call", {
      name: "create_item",
      arguments: { folder_id: allowedFolder.id, kind: "markdown", title: "Nope" },
    });
    expect(writeBlockedMcp.status).toBe(200);
    expect(writeBlockedMcp.data.error?.code).toBe(-32003);

    const restAllowed = await exports.default.fetch(`${BASE_URL}/v1/items?folder_id=${allowedFolder.id}`, {
      headers: { Authorization: `Bearer ${validTokens.access_token}` },
    });
    expect(restAllowed.status).toBe(200);

    const restBlocked = await exports.default.fetch(`${BASE_URL}/v1/items?folder_id=${blockedFolder.id}`, {
      headers: { Authorization: `Bearer ${validTokens.access_token}` },
    });
    expect(restBlocked.status).toBe(403);

    const restWriteBlocked = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${validTokens.access_token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ folder_id: allowedFolder.id, kind: "markdown", title: "Nope" }),
    });
    expect(restWriteBlocked.status).toBe(403);

    const searchRes = await exports.default.fetch(`${BASE_URL}/v1/search`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${validTokens.access_token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ query: "ciphertext" }),
    });
    expect(searchRes.status).toBe(200);
    const searchData = await searchRes.json<{ results: unknown[] }>();
    expect(searchData.results).toHaveLength(0);
  });

  it("rotates refresh tokens, detects refresh reuse, supports confidential clients, and revokes via RFC 7009", async () => {
    await setupOwnerAndToken();
    const reg = await registerOAuthClient({
      client_name: "Confidential MCP",
      redirect_uris: ["https://client.example.com/cb"],
      token_endpoint_auth_method: "client_secret_basic",
      scope: "items:read items:write search",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;
    const clientSecret = reg.data.client_secret as string;
    const basicAuth = `Basic ${btoa(`${encodeURIComponent(clientId)}:${encodeURIComponent(clientSecret)}`)}`;

    const pkce = await generatePkcePair();
    const authRes = await exports.default.fetch(`${BASE_URL}/oauth/authorize`, {
      method: "POST",
      redirect: "manual",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        response_type: "code",
        client_id: clientId,
        redirect_uri: "https://client.example.com/cb",
        code_challenge: pkce.challenge,
        code_challenge_method: "S256",
        scope: "items:read items:write search",
        username: "owner",
        password: "correct-horse-battery-staple",
      }),
    });
    expect(authRes.status).toBe(302);
    const code = new URL(authRes.headers.get("Location")!).searchParams.get("code")!;

    const missingBasic = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code,
      redirect_uri: "https://client.example.com/cb",
      code_verifier: pkce.verifier,
    });
    expect(missingBasic.status).toBe(401);

    const tokenRes = await postForm(
      `${BASE_URL}/oauth/token`,
      {
        grant_type: "authorization_code",
        code,
        redirect_uri: "https://client.example.com/cb",
        code_verifier: pkce.verifier,
      },
      { Authorization: basicAuth },
    );
    expect(tokenRes.status).toBe(200);
    const tokens1 = await tokenRes.json<{ access_token: string; refresh_token: string }>();

    const createdItem = await mcpRpc(tokens1.access_token, "tools/call", {
      name: "create_item",
      arguments: { kind: "markdown", title: "OAuth Created", content_inline: "hello" },
    });
    expect(createdItem.status).toBe(200);
    const createdBody = JSON.parse(createdItem.data.result.content[0].text) as { actor: string };
    expect(createdBody.actor).toBe("mcp:Confidential MCP");

    const escalateRefresh = await postForm(
      `${BASE_URL}/oauth/token`,
      {
        grant_type: "refresh_token",
        refresh_token: tokens1.refresh_token,
        scope: "items:read ai:read",
      },
      { Authorization: basicAuth },
    );
    expect(escalateRefresh.status).toBe(400);

    const rotatedRes = await postForm(
      `${BASE_URL}/oauth/token`,
      {
        grant_type: "refresh_token",
        refresh_token: tokens1.refresh_token,
        scope: "items:read search",
      },
      { Authorization: basicAuth },
    );
    expect(rotatedRes.status).toBe(200);
    const tokens2 = await rotatedRes.json<{
      access_token: string;
      refresh_token: string;
      scope: string;
    }>();
    expect(tokens2.access_token).not.toBe(tokens1.access_token);
    expect(tokens2.refresh_token).not.toBe(tokens1.refresh_token);
    expect(tokens2.scope).toBe("items:read search");

    const reuseRes = await postForm(
      `${BASE_URL}/oauth/token`,
      {
        grant_type: "refresh_token",
        refresh_token: tokens1.refresh_token,
      },
      { Authorization: basicAuth },
    );
    expect(reuseRes.status).toBe(400);

    const tokens2AfterReuse = await mcpRpc(tokens2.access_token, "tools/list");
    expect(tokens2AfterReuse.status).toBe(401);

    const refresh2AfterReuse = await postForm(
      `${BASE_URL}/oauth/token`,
      {
        grant_type: "refresh_token",
        refresh_token: tokens2.refresh_token,
      },
      { Authorization: basicAuth },
    );
    expect(refresh2AfterReuse.status).toBe(400);

    const pkceRevoke = await generatePkcePair();
    const authRevoke = await exports.default.fetch(`${BASE_URL}/oauth/authorize`, {
      method: "POST",
      redirect: "manual",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        response_type: "code",
        client_id: clientId,
        redirect_uri: "https://client.example.com/cb",
        code_challenge: pkceRevoke.challenge,
        code_challenge_method: "S256",
        username: "owner",
        password: "correct-horse-battery-staple",
      }),
    });
    const codeRevoke = new URL(authRevoke.headers.get("Location")!).searchParams.get("code")!;
    const tokRevokeRes = await postForm(
      `${BASE_URL}/oauth/token`,
      {
        grant_type: "authorization_code",
        code: codeRevoke,
        redirect_uri: "https://client.example.com/cb",
        code_verifier: pkceRevoke.verifier,
      },
      { Authorization: basicAuth },
    );
    const tokRevoke = await tokRevokeRes.json<{ access_token: string; refresh_token: string }>();

    const revokeRes = await postForm(
      `${BASE_URL}/oauth/revoke`,
      {
        token: tokRevoke.refresh_token,
        token_type_hint: "refresh_token",
      },
      { Authorization: basicAuth },
    );
    expect(revokeRes.status).toBe(200);

    const accessAfterRevoke = await mcpRpc(tokRevoke.access_token, "tools/list");
    expect(accessAfterRevoke.status).toBe(401);

    const unknownRevoke = await postForm(
      `${BASE_URL}/oauth/revoke`,
      { token: "nonexistent-token" },
      { Authorization: basicAuth },
    );
    expect(unknownRevoke.status).toBe(200);

    const postClientReg = await registerOAuthClient({
      client_name: "PostSecretClient",
      redirect_uris: ["https://post.example.com/cb"],
      token_endpoint_auth_method: "client_secret_post",
    });
    expect(postClientReg.status).toBe(201);
    const postClientId = postClientReg.data.client_id as string;
    const postClientSecret = postClientReg.data.client_secret as string;
    const pkcePost = await generatePkcePair();
    const authPost = await exports.default.fetch(`${BASE_URL}/oauth/authorize`, {
      method: "POST",
      redirect: "manual",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        response_type: "code",
        client_id: postClientId,
        redirect_uri: "https://post.example.com/cb",
        code_challenge: pkcePost.challenge,
        code_challenge_method: "S256",
        username: "owner",
        password: "correct-horse-battery-staple",
      }),
    });
    const codePost = new URL(authPost.headers.get("Location")!).searchParams.get("code")!;
    const tokPostRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: postClientId,
      client_secret: postClientSecret,
      code: codePost,
      redirect_uri: "https://post.example.com/cb",
      code_verifier: pkcePost.verifier,
    });
    expect(tokPostRes.status).toBe(200);
    const tokPost = await tokPostRes.json<{ access_token: string }>();

    const revokeAccessRes = await postForm(`${BASE_URL}/oauth/revoke`, {
      client_id: postClientId,
      client_secret: postClientSecret,
      token: tokPost.access_token,
      token_type_hint: "access_token",
    });
    expect(revokeAccessRes.status).toBe(200);

    const postAccessAfterRevoke = await mcpRpc(tokPost.access_token, "tools/list");
    expect(postAccessAfterRevoke.status).toBe(401);
  });

  it("blocks non-owner bearer tokens from approving /oauth/authorize and enforces rate limiting on bad owner passwords", async () => {
    const ownerToken = await setupOwnerAndToken();
    const limitedRes = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        name: "read-only-pat",
        token_type: "pat",
        scopes: ["items:read"],
      }),
    });
    const limitedToken = (await limitedRes.json<{ token: string }>()).token;

    const reg = await registerOAuthClient({
      client_name: "RateLimitClient",
      redirect_uris: ["http://127.0.0.1:42000/cb"],
    });
    const clientId = reg.data.client_id as string;
    const pkce = await generatePkcePair();

    const nonOwnerAttempt = await postForm(
      `${BASE_URL}/oauth/authorize`,
      {
        response_type: "code",
        client_id: clientId,
        redirect_uri: "http://127.0.0.1:42000/cb",
        code_challenge: pkce.challenge,
        code_challenge_method: "S256",
      },
      { Authorization: `Bearer ${limitedToken}` },
    );
    expect(nonOwnerAttempt.status).toBe(403);

    for (let i = 0; i < 5; i += 1) {
      const attempt = await postForm(`${BASE_URL}/oauth/authorize`, {
        response_type: "code",
        client_id: clientId,
        redirect_uri: "http://127.0.0.1:42000/cb",
        code_challenge: pkce.challenge,
        code_challenge_method: "S256",
        username: "owner",
        password: "bad-password",
      });
      expect(attempt.status).toBe(401);
    }

    const lockedAttempt = await postForm(`${BASE_URL}/oauth/authorize`, {
      response_type: "code",
      client_id: clientId,
      redirect_uri: "http://127.0.0.1:42000/cb",
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      username: "owner",
      password: "correct-horse-battery-staple",
    });
    expect(lockedAttempt.status).toBe(429);
    expect(lockedAttempt.headers.get("Retry-After")).toBeTruthy();
  });

  it("propagates owner DELETE /v1/auth/tokens/:id and access token revocation to the linked OAuth family", async () => {
    const ownerToken = await setupOwnerAndToken();
    const redirectUri = "http://127.0.0.1:43001/cb";
    const reg = await registerOAuthClient({
      client_name: "OwnerRevokeClient",
      redirect_uris: [redirectUri],
      scope: "items:read search",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;

    const directTokens = await issuePublicOAuthTokens(ownerToken, clientId, redirectUri, "items:read search");
    const listRes1 = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens`, {
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    expect(listRes1.status).toBe(200);
    const list1 = await listRes1.json<{ tokens: Array<{ id: string; name: string; token_type: string; revoked_at: number | null }> }>();
    const directRecord = list1.tokens.find((t) => t.token_type === "mcp" && t.name === "OwnerRevokeClient" && t.revoked_at === null)!;
    expect(directRecord).toBeDefined();

    const deleteDirectRes = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens/${directRecord.id}`, {
      method: "DELETE",
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    expect(deleteDirectRes.status).toBe(200);

    expect((await mcpRpc(directTokens.access_token, "tools/list")).status).toBe(401);
    const refreshAfterOwnerDelete = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: directTokens.refresh_token,
    });
    expect(refreshAfterOwnerDelete.status).toBe(400);
    expect((await refreshAfterOwnerDelete.json<{ error: string }>()).error).toBe("invalid_grant");

    const rotatedGrant1 = await issuePublicOAuthTokens(ownerToken, clientId, redirectUri, "items:read search");
    const listRes2 = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens`, {
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    const list2 = await listRes2.json<{ tokens: Array<{ id: string; token_type: string; revoked_at: number | null }> }>();
    const ancestorRecord = list2.tokens.find((t) => t.token_type === "mcp" && t.revoked_at === null)!;
    expect(ancestorRecord).toBeDefined();

    const rotateRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: rotatedGrant1.refresh_token,
    });
    expect(rotateRes.status).toBe(200);
    const rotatedGrant2 = await rotateRes.json<{ access_token: string; refresh_token: string }>();

    const deleteAncestorRes = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens/${ancestorRecord.id}`, {
      method: "DELETE",
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    expect(deleteAncestorRes.status).toBe(200);

    expect((await mcpRpc(rotatedGrant2.access_token, "tools/list")).status).toBe(401);
    const refreshChildAfterAncestorDelete = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: rotatedGrant2.refresh_token,
    });
    expect(refreshChildAfterAncestorDelete.status).toBe(400);
    expect((await refreshChildAfterAncestorDelete.json<{ error: string }>()).error).toBe("invalid_grant");

    const accessRevokeTokens = await issuePublicOAuthTokens(ownerToken, clientId, redirectUri, "items:read search");
    const oauthRevokeAccessRes = await postForm(`${BASE_URL}/oauth/revoke`, {
      client_id: clientId,
      token: accessRevokeTokens.access_token,
      token_type_hint: "access_token",
    });
    expect(oauthRevokeAccessRes.status).toBe(200);

    const refreshAfterAccessRevoke = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: accessRevokeTokens.refresh_token,
    });
    expect(refreshAfterAccessRevoke.status).toBe(400);
    expect((await refreshAfterAccessRevoke.json<{ error: string }>()).error).toBe("invalid_grant");

    const activeRefreshRows = await testEnv.DB.prepare(
      "SELECT COUNT(*) AS cnt FROM oauth_refresh_tokens WHERE client_id = ? AND revoked_at IS NULL",
    )
      .bind(clientId)
      .first<{ cnt: number }>();
    expect(activeRefreshRows?.cnt).toBe(0);
  });

  it("handles concurrent refresh_token rotation and concurrent owner revocation atomically with zero surviving tokens", async () => {
    const ownerToken = await setupOwnerAndToken();
    const redirectUri = "http://127.0.0.1:43002/cb";
    const reg = await registerOAuthClient({
      client_name: "ConcurrentRefreshClient",
      redirect_uris: [redirectUri],
      scope: "items:read search",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;

    const tokens1 = await issuePublicOAuthTokens(ownerToken, clientId, redirectUri, "items:read search");

    const [resA, resB] = await Promise.all([
      postForm(`${BASE_URL}/oauth/token`, {
        grant_type: "refresh_token",
        client_id: clientId,
        refresh_token: tokens1.refresh_token,
      }),
      postForm(`${BASE_URL}/oauth/token`, {
        grant_type: "refresh_token",
        client_id: clientId,
        refresh_token: tokens1.refresh_token,
      }),
    ]);

    const responses = [resA, resB];
    const successes = responses.filter((r) => r.status === 200);
    const failures = responses.filter((r) => r.status === 400);
    expect(successes.length).toBeLessThanOrEqual(1);
    expect(failures.length).toBeGreaterThanOrEqual(1);
    expect(successes.length + failures.length).toBe(2);

    for (const failed of failures) {
      const errBody = await failed.json<{ error: string }>();
      expect(errBody.error).toBe("invalid_grant");
    }

    for (const ok of successes) {
      const issued = await ok.json<{ access_token: string; refresh_token: string }>();
      expect((await mcpRpc(issued.access_token, "tools/list")).status).toBe(401);
      const followUpRefresh = await postForm(`${BASE_URL}/oauth/token`, {
        grant_type: "refresh_token",
        client_id: clientId,
        refresh_token: issued.refresh_token,
      });
      expect(followUpRefresh.status).toBe(400);
    }

    expect((await mcpRpc(tokens1.access_token, "tools/list")).status).toBe(401);

    const raceTokens = await issuePublicOAuthTokens(ownerToken, clientId, redirectUri, "items:read search");
    const listRes = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens`, {
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    const listBody = await listRes.json<{ tokens: Array<{ id: string; token_type: string; revoked_at: number | null }> }>();
    const activeTokenRow = listBody.tokens.find((t) => t.token_type === "mcp" && t.revoked_at === null)!;
    expect(activeTokenRow).toBeDefined();

    const [raceRefresh, raceDelete] = await Promise.all([
      postForm(`${BASE_URL}/oauth/token`, {
        grant_type: "refresh_token",
        client_id: clientId,
        refresh_token: raceTokens.refresh_token,
      }),
      exports.default.fetch(`${BASE_URL}/v1/auth/tokens/${activeTokenRow.id}`, {
        method: "DELETE",
        headers: { Authorization: `Bearer ${ownerToken}` },
      }),
    ]);

    expect(raceDelete.status).toBe(200);
    expect([200, 400]).toContain(raceRefresh.status);
    if (raceRefresh.status === 200) {
      const racedIssued = await raceRefresh.json<{ access_token: string; refresh_token: string }>();
      expect((await mcpRpc(racedIssued.access_token, "tools/list")).status).toBe(401);
      const retryRaced = await postForm(`${BASE_URL}/oauth/token`, {
        grant_type: "refresh_token",
        client_id: clientId,
        refresh_token: racedIssued.refresh_token,
      });
      expect(retryRaced.status).toBe(400);
    }

    const activeRefreshCount = await testEnv.DB.prepare(
      "SELECT COUNT(*) AS cnt FROM oauth_refresh_tokens WHERE client_id = ? AND revoked_at IS NULL",
    )
      .bind(clientId)
      .first<{ cnt: number }>();
    expect(activeRefreshCount?.cnt).toBe(0);

    const activeMcpTokenCount = await testEnv.DB.prepare(
      "SELECT COUNT(*) AS cnt FROM auth_tokens WHERE token_type = 'mcp' AND revoked_at IS NULL",
    ).first<{ cnt: number }>();
    expect(activeMcpTokenCount?.cnt).toBe(0);
  });
});
