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
    testEnv.DB.prepare("DELETE FROM oauth_consent_sessions"),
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

  it("supports authenticated HTML consent form submission via single-use request-bound consent_session without exposing owner bearer token", async () => {
    const ownerToken = await setupOwnerAndToken();

    const normalFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Consent Inbox", is_vault: false }),
    });
    expect(normalFolderRes.status).toBe(201);
    const normalFolder = await normalFolderRes.json<{ id: string }>();

    const vaultFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Consent Vault", is_vault: true }),
    });
    expect(vaultFolderRes.status).toBe(201);
    const vaultFolder = await vaultFolderRes.json<{ id: string }>();

    const redirectUri = "http://127.0.0.1:43010/cb";
    const reg = await registerOAuthClient({
      client_name: "ConsentFormClient",
      redirect_uris: [redirectUri],
      scope: "items:read items:write search",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;

    const pkce = await generatePkcePair();
    const resourceUrl = `${BASE_URL}/mcp`;
    const authorizeUrl = new URL(`${BASE_URL}/oauth/authorize`);
    authorizeUrl.searchParams.set("response_type", "code");
    authorizeUrl.searchParams.set("client_id", clientId);
    authorizeUrl.searchParams.set("redirect_uri", redirectUri);
    authorizeUrl.searchParams.set("code_challenge", pkce.challenge);
    authorizeUrl.searchParams.set("code_challenge_method", "S256");
    authorizeUrl.searchParams.set("scope", "items:read search");
    authorizeUrl.searchParams.set("state", "consent-state-1");
    authorizeUrl.searchParams.set("resource", resourceUrl);

    const getRes = await exports.default.fetch(authorizeUrl.toString(), {
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    expect(getRes.status).toBe(200);
    const html = await getRes.text();
    expect(html).toContain("Consent Inbox");
    expect(html).not.toContain("Consent Vault");
    expect(html).not.toContain(ownerToken);
    expect(html).not.toContain('name="username"');
    expect(html).not.toContain('name="password"');
    const consentMatch = html.match(/<input[^>]*name="consent_session"[^>]*value="([^"]+)"/);
    expect(consentMatch).not.toBeNull();
    const consentSession = consentMatch![1];
    expect(consentSession.length).toBeGreaterThan(20);

    const submitFormRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      consent_form: "1",
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      state: "consent-state-1",
      resource: resourceUrl,
      consent_session: consentSession,
      scopes: ["items:read", "search"],
      folder_scope: [normalFolder.id, ""],
      decision: "approve",
    });
    expect(submitFormRes.status).toBe(302);
    const approvedLocation = new URL(submitFormRes.headers.get("Location")!);
    expect(approvedLocation.searchParams.get("state")).toBe("consent-state-1");
    const code = approvedLocation.searchParams.get("code")!;
    expect(code.length).toBeGreaterThan(20);

    const tokenRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code,
      redirect_uri: redirectUri,
      code_verifier: pkce.verifier,
      resource: resourceUrl,
    });
    expect(tokenRes.status).toBe(200);

    const replayFormRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      consent_form: "1",
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      state: "consent-state-1",
      resource: resourceUrl,
      consent_session: consentSession,
      scopes: ["items:read", "search"],
      decision: "approve",
    });
    expect(replayFormRes.status).toBe(401);

    const pkceMismatch = await generatePkcePair();
    const mismatchGet = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent(redirectUri)}&code_challenge=${encodeURIComponent(pkceMismatch.challenge)}&code_challenge_method=S256&scope=items:read&state=st-a`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    const mismatchHtml = await mismatchGet.text();
    const mismatchConsent = mismatchHtml.match(/<input[^>]*name="consent_session"[^>]*value="([^"]+)"/)![1];

    const tamperedStateRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      consent_form: "1",
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkceMismatch.challenge,
      code_challenge_method: "S256",
      state: "st-tampered",
      consent_session: mismatchConsent,
      scopes: ["items:read"],
      decision: "approve",
    });
    expect(tamperedStateRes.status).toBe(401);

    const scopeEscGet = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent(redirectUri)}&code_challenge=${encodeURIComponent(pkceMismatch.challenge)}&code_challenge_method=S256&scope=items:read&state=st-b`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    const scopeEscHtml = await scopeEscGet.text();
    const scopeEscConsent = scopeEscHtml.match(/<input[^>]*name="consent_session"[^>]*value="([^"]+)"/)![1];

    const scopeEscRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      consent_form: "1",
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkceMismatch.challenge,
      code_challenge_method: "S256",
      state: "st-b",
      consent_session: scopeEscConsent,
      scopes: ["items:read", "items:write"],
      decision: "approve",
    });
    expect(scopeEscRes.status).toBe(400);

    const vaultFolderConsentGet = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent(redirectUri)}&code_challenge=${encodeURIComponent(pkceMismatch.challenge)}&code_challenge_method=S256&scope=items:read&state=st-v`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    const vaultFolderConsentHtml = await vaultFolderConsentGet.text();
    const vaultFolderConsent = vaultFolderConsentHtml.match(
      /<input[^>]*name="consent_session"[^>]*value="([^"]+)"/,
    )![1];

    const vaultFolderRejectRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      consent_form: "1",
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkceMismatch.challenge,
      code_challenge_method: "S256",
      state: "st-v",
      consent_session: vaultFolderConsent,
      scopes: ["items:read"],
      folder_scope: [vaultFolder.id],
      decision: "approve",
    });
    expect(vaultFolderRejectRes.status).toBe(400);

    const denyGet = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent(redirectUri)}&code_challenge=${encodeURIComponent(pkceMismatch.challenge)}&code_challenge_method=S256&scope=items:read&state=st-d`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    const denyHtml = await denyGet.text();
    const denyConsent = denyHtml.match(/<input[^>]*name="consent_session"[^>]*value="([^"]+)"/)![1];

    const denyFormRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      consent_form: "1",
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkceMismatch.challenge,
      code_challenge_method: "S256",
      state: "st-d",
      consent_session: denyConsent,
      scopes: ["items:read"],
      decision: "deny",
    });
    expect(denyFormRes.status).toBe(302);
    expect(new URL(denyFormRes.headers.get("Location")!).searchParams.get("error")).toBe("access_denied");

    const reuseAfterDenyRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      consent_form: "1",
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkceMismatch.challenge,
      code_challenge_method: "S256",
      state: "st-d",
      consent_session: denyConsent,
      scopes: ["items:read"],
      decision: "approve",
    });
    expect(reuseAfterDenyRes.status).toBe(401);

    const logoutGet = await exports.default.fetch(
      `${BASE_URL}/oauth/authorize?response_type=code&client_id=${encodeURIComponent(clientId)}&redirect_uri=${encodeURIComponent(redirectUri)}&code_challenge=${encodeURIComponent(pkceMismatch.challenge)}&code_challenge_method=S256&scope=items:read&state=st-c`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    const logoutHtml = await logoutGet.text();
    const logoutConsent = logoutHtml.match(/<input[^>]*name="consent_session"[^>]*value="([^"]+)"/)![1];

    const logoutRes = await exports.default.fetch(`${BASE_URL}/v1/auth/logout`, {
      method: "POST",
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    expect(logoutRes.status).toBe(200);

    const afterLogoutRes = await postForm(`${BASE_URL}/oauth/authorize`, {
      consent_form: "1",
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkceMismatch.challenge,
      code_challenge_method: "S256",
      state: "st-c",
      consent_session: logoutConsent,
      scopes: ["items:read"],
      decision: "approve",
    });
    expect(afterLogoutRes.status).toBe(401);
  });

  it("atomically revokes issued token families when authorization codes are exchanged concurrently", async () => {
    const ownerToken = await setupOwnerAndToken();
    const redirectUri = "http://127.0.0.1:43011/cb";
    const reg = await registerOAuthClient({
      client_name: "ConcurrentCodeClient",
      redirect_uris: [redirectUri],
      scope: "items:read search",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;

    for (let round = 0; round < 5; round += 1) {
      const pkce = await generatePkcePair();
      const authRes = await postForm(
        `${BASE_URL}/oauth/authorize`,
        {
          response_type: "code",
          client_id: clientId,
          redirect_uri: redirectUri,
          code_challenge: pkce.challenge,
          code_challenge_method: "S256",
          scope: "items:read search",
          state: `race-${round}`,
        },
        { Authorization: `Bearer ${ownerToken}` },
      );
      expect(authRes.status).toBe(302);
      const code = new URL(authRes.headers.get("Location")!).searchParams.get("code")!;

      const [resA, resB, resC] = await Promise.all([
        postForm(`${BASE_URL}/oauth/token`, {
          grant_type: "authorization_code",
          client_id: clientId,
          code,
          redirect_uri: redirectUri,
          code_verifier: pkce.verifier,
        }),
        postForm(`${BASE_URL}/oauth/token`, {
          grant_type: "authorization_code",
          client_id: clientId,
          code,
          redirect_uri: redirectUri,
          code_verifier: pkce.verifier,
        }),
        postForm(`${BASE_URL}/oauth/token`, {
          grant_type: "authorization_code",
          client_id: clientId,
          code,
          redirect_uri: redirectUri,
          code_verifier: pkce.verifier,
        }),
      ]);

      const responses = [resA, resB, resC];
      const successes = responses.filter((r) => r.status === 200);
      const failures = responses.filter((r) => r.status === 400);
      expect(successes.length).toBeLessThanOrEqual(1);
      expect(failures.length).toBeGreaterThanOrEqual(2);
      expect(successes.length + failures.length).toBe(3);

      for (const failed of failures) {
        const errBody = await failed.json<{ error: string }>();
        expect(errBody.error).toBe("invalid_grant");
      }

      for (const ok of successes) {
        const issued = await ok.json<{ access_token: string; refresh_token: string }>();
        expect((await mcpRpc(issued.access_token, "tools/list")).status).toBe(401);
        const restProbe = await exports.default.fetch(`${BASE_URL}/v1/items`, {
          headers: { Authorization: `Bearer ${issued.access_token}` },
        });
        expect(restProbe.status).toBe(401);
        const refreshProbe = await postForm(`${BASE_URL}/oauth/token`, {
          grant_type: "refresh_token",
          client_id: clientId,
          refresh_token: issued.refresh_token,
        });
        expect(refreshProbe.status).toBe(400);
        expect((await refreshProbe.json<{ error: string }>()).error).toBe("invalid_grant");
      }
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

    const codeStates = await testEnv.DB.prepare(
      "SELECT COUNT(*) AS total, SUM(CASE WHEN used_at IS NOT NULL AND revoked_at IS NOT NULL AND family_id IS NOT NULL THEN 1 ELSE 0 END) AS coordinated FROM oauth_authorization_codes WHERE client_id = ?",
    )
      .bind(clientId)
      .first<{ total: number; coordinated: number }>();
    expect(codeStates?.total).toBe(5);
    expect(codeStates?.coordinated).toBe(5);
  });

  it("persists OAuth resource audience and isolates e2ee_v1 vault records on /v1/items and /v1/sync for OAuth and mcp tokens", async () => {
    const ownerToken = await setupOwnerAndToken();

    const patRes = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        name: "Owner Sync PAT",
        token_type: "pat",
        scopes: ["items:read", "items:write", "search"],
      }),
    });
    expect(patRes.status).toBe(201);
    const patToken = (await patRes.json<{ token: string }>()).token;

    const normalFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Public Workspace", is_vault: false }),
    });
    expect(normalFolderRes.status).toBe(201);
    const normalFolder = await normalFolderRes.json<{ id: string }>();

    const vaultFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "E2EE Vault", is_vault: true }),
    });
    expect(vaultFolderRes.status).toBe(201);
    const vaultFolder = await vaultFolderRes.json<{ id: string }>();

    const normalItemRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        folder_id: normalFolder.id,
        kind: "markdown",
        title: "Normal Visible Note",
        content_inline: "Plaintext visible body",
      }),
    });
    expect(normalItemRes.status).toBe(201);
    const normalItem = await normalItemRes.json<{ id: string; revision: number }>();

    const vaultInNormalRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        folder_id: normalFolder.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "secret-ciphertext-in-normal-folder",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n-norm", wrapped_dek: "dek-norm", key_id: "k1" },
      }),
    });
    expect(vaultInNormalRes.status).toBe(201);
    const vaultInNormal = await vaultInNormalRes.json<{ id: string }>();

    const vaultInVaultPush = await exports.default.fetch(`${BASE_URL}/v1/sync/push`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        mutations: [
          {
            client_mutation_id: "owner-vault-push-mut-1",
            entity_type: "item",
            entity_id: "01JVAULTITEMPUSH0000000001",
            op: "upsert",
            data: {
              folder_id: vaultFolder.id,
              kind: "markdown",
              title: "[Encrypted]",
              content_inline: "secret-ciphertext-via-sync-push",
              encryption_mode: "e2ee_v1",
              encryption_meta: { nonce: "n-push", wrapped_dek: "dek-push", key_id: "k1" },
            },
          },
        ],
      }),
    });
    expect(vaultInVaultPush.status).toBe(200);
    const vaultInVaultId = "01JVAULTITEMPUSH0000000001";

    const redirectUri = "http://127.0.0.1:43012/cb";
    const reg = await registerOAuthClient({
      client_name: "ResourceIsolationClient",
      redirect_uris: [redirectUri],
      scope: "items:read items:write search",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;

    const pkceMcp = await generatePkcePair();
    const mcpAuthRes = await postForm(
      `${BASE_URL}/oauth/authorize`,
      {
        response_type: "code",
        client_id: clientId,
        redirect_uri: redirectUri,
        code_challenge: pkceMcp.challenge,
        code_challenge_method: "S256",
        scope: "items:read items:write search",
        resource: `${BASE_URL}/mcp`,
      },
      { Authorization: `Bearer ${ownerToken}` },
    );
    expect(mcpAuthRes.status).toBe(302);
    const mcpCode = new URL(mcpAuthRes.headers.get("Location")!).searchParams.get("code")!;
    const mcpTokRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: mcpCode,
      redirect_uri: redirectUri,
      code_verifier: pkceMcp.verifier,
      resource: `${BASE_URL}/mcp`,
    });
    expect(mcpTokRes.status).toBe(200);
    const mcpResourceTokens = await mcpTokRes.json<{ access_token: string; refresh_token: string }>();

    const mcpOk = await mcpRpc(mcpResourceTokens.access_token, "tools/call", {
      name: "list_items",
      arguments: {},
    });
    expect(mcpOk.status).toBe(200);
    expect(
      (JSON.parse(mcpOk.data.result.content[0].text) as { items: Array<{ id: string }> }).items.map(
        (i) => i.id,
      ),
    ).toEqual([normalItem.id]);

    for (const path of [
      "/v1/items",
      `/v1/items/${normalItem.id}`,
      `/v1/items/${vaultInNormal.id}`,
      "/v1/sync/delta?since_seq=0",
    ]) {
      const blocked = await exports.default.fetch(`${BASE_URL}${path}`, {
        headers: { Authorization: `Bearer ${mcpResourceTokens.access_token}` },
      });
      expect(blocked.status).toBe(403);
    }

    const mcpResourcePushBlocked = await exports.default.fetch(`${BASE_URL}/v1/sync/push`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${mcpResourceTokens.access_token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        mutations: [
          {
            client_mutation_id: "mcp-aud-push-blocked",
            entity_type: "item",
            op: "upsert",
            data: { folder_id: normalFolder.id, kind: "markdown", title: "X" },
          },
        ],
      }),
    });
    expect(mcpResourcePushBlocked.status).toBe(403);

    const rotatedMcpRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: mcpResourceTokens.refresh_token,
    });
    expect(rotatedMcpRes.status).toBe(200);
    const rotatedMcp = await rotatedMcpRes.json<{ access_token: string }>();
    expect((await mcpRpc(rotatedMcp.access_token, "tools/list")).status).toBe(200);
    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items`, {
          headers: { Authorization: `Bearer ${rotatedMcp.access_token}` },
        })
      ).status,
    ).toBe(403);

    const unrestrictedOAuthTokens = await issuePublicOAuthTokens(
      ownerToken,
      clientId,
      redirectUri,
      "items:read items:write search",
    );
    const restToken = unrestrictedOAuthTokens.access_token;

    const listItemsRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      headers: { Authorization: `Bearer ${restToken}` },
    });
    expect(listItemsRes.status).toBe(200);
    const listedBody = await listItemsRes.json<{ items: Array<{ id: string }>; total: number }>();
    expect(listedBody.items.map((i) => i.id)).toEqual([normalItem.id]);
    expect(listedBody.total).toBe(1);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items?folder_id=${vaultFolder.id}`, {
          headers: { Authorization: `Bearer ${restToken}` },
        })
      ).status,
    ).toBe(403);

    for (const vaultPath of [
      `/v1/items/${vaultInNormal.id}`,
      `/v1/items/${vaultInVaultId}`,
      `/v1/items/${vaultInNormal.id}/revisions`,
      `/v1/items/${vaultInNormal.id}/backlinks`,
    ]) {
      expect(
        (
          await exports.default.fetch(`${BASE_URL}${vaultPath}`, {
            headers: { Authorization: `Bearer ${restToken}` },
          })
        ).status,
      ).toBe(403);
    }

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items/${vaultInNormal.id}/query`, {
          method: "POST",
          headers: {
            Authorization: `Bearer ${restToken}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({ start_line: 1, end_line: 1 }),
        })
      ).status,
    ).toBe(403);

    const storedResources = await testEnv.DB.prepare(
      "SELECT resource FROM auth_tokens WHERE token_type = 'mcp' ORDER BY created_at ASC",
    ).all<{ resource: string | null }>();
    expect(storedResources.results.some((row) => row.resource === `${BASE_URL}/mcp`)).toBe(true);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items`, {
          method: "POST",
          headers: {
            Authorization: `Bearer ${restToken}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({
            folder_id: normalFolder.id,
            kind: "markdown",
            title: "[Encrypted]",
            content_inline: "oauth-cannot-write-e2ee",
            encryption_mode: "e2ee_v1",
            encryption_meta: { nonce: "n", wrapped_dek: "d", key_id: "k" },
          }),
        })
      ).status,
    ).toBe(403);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items`, {
          method: "POST",
          headers: {
            Authorization: `Bearer ${restToken}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({
            folder_id: vaultFolder.id,
            kind: "markdown",
            title: "Cannot enter vault folder",
            content_inline: "nope",
          }),
        })
      ).status,
    ).toBe(403);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items/${vaultInNormal.id}`, {
          method: "PATCH",
          headers: {
            Authorization: `Bearer ${restToken}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({ base_revision: 1, title: "Tampered" }),
        })
      ).status,
    ).toBe(403);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items/${normalItem.id}`, {
          method: "PATCH",
          headers: {
            Authorization: `Bearer ${restToken}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({
            base_revision: normalItem.revision,
            folder_id: vaultFolder.id,
          }),
        })
      ).status,
    ).toBe(403);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items/${normalItem.id}`, {
          method: "PATCH",
          headers: {
            Authorization: `Bearer ${restToken}`,
            "Content-Type": "application/json",
          },
          body: JSON.stringify({
            base_revision: normalItem.revision,
            encryption_mode: "e2ee_v1",
            encryption_meta: { nonce: "n", wrapped_dek: "d", key_id: "k" },
          }),
        })
      ).status,
    ).toBe(403);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items/${vaultInNormal.id}`, {
          method: "DELETE",
          headers: { Authorization: `Bearer ${restToken}` },
        })
      ).status,
    ).toBe(403);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items/${vaultInNormal.id}/restore/1`, {
          method: "POST",
          headers: { Authorization: `Bearer ${restToken}` },
          body: JSON.stringify({}),
        })
      ).status,
    ).toBe(403);

    const deltaRes = await exports.default.fetch(`${BASE_URL}/v1/sync/delta?since_seq=0&limit=10`, {
      headers: { Authorization: `Bearer ${restToken}` },
    });
    expect(deltaRes.status).toBe(200);
    const deltaJson = await deltaRes.json<{
      entries: Array<{ entity_id: string }>;
      entities: {
        items: Array<{ id: string }>;
        folders: Array<{ id: string }>;
      };
    }>();
    expect(deltaJson.entries.some((e) => e.entity_id === vaultInNormal.id)).toBe(false);
    expect(deltaJson.entries.some((e) => e.entity_id === vaultInVaultId)).toBe(false);
    expect(deltaJson.entries.some((e) => e.entity_id === vaultFolder.id)).toBe(false);
    expect(deltaJson.entities.items.map((i) => i.id)).toEqual([normalItem.id]);
    expect(deltaJson.entities.folders.map((f) => f.id)).toEqual([normalFolder.id]);

    const pagedDelta1 = await exports.default.fetch(`${BASE_URL}/v1/sync/delta?since_seq=0&limit=1`, {
      headers: { Authorization: `Bearer ${restToken}` },
    });
    expect(pagedDelta1.status).toBe(200);
    const paged1Body = await pagedDelta1.json<{
      latest_seq: number;
      has_more: boolean;
      entries: Array<{ entity_id: string }>;
    }>();
    expect(paged1Body.entries).toHaveLength(1);
    expect(paged1Body.entries[0].entity_id).toBe(normalFolder.id);
    expect(paged1Body.has_more).toBe(true);

    const pagedDelta2 = await exports.default.fetch(
      `${BASE_URL}/v1/sync/delta?since_seq=${paged1Body.latest_seq}&limit=1`,
      { headers: { Authorization: `Bearer ${restToken}` } },
    );
    expect(pagedDelta2.status).toBe(200);
    const paged2Body = await pagedDelta2.json<{
      entries: Array<{ entity_id: string }>;
      entities: { items: Array<{ id: string }> };
    }>();
    expect(paged2Body.entries).toHaveLength(1);
    expect(paged2Body.entries[0].entity_id).toBe(normalItem.id);
    expect(paged2Body.entities.items.map((i) => i.id)).toEqual([normalItem.id]);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/sync/delta?folder_id=${vaultFolder.id}`, {
          headers: { Authorization: `Bearer ${restToken}` },
        })
      ).status,
    ).toBe(403);

    for (const badMutations of [
      [
        {
          client_mutation_id: "oauth-push-e2ee-create",
          entity_type: "item",
          op: "upsert",
          data: {
            folder_id: normalFolder.id,
            kind: "markdown",
            title: "[Encrypted]",
            content_inline: "bad",
            encryption_mode: "e2ee_v1",
          },
        },
      ],
      [
        {
          client_mutation_id: "oauth-push-e2ee-update",
          entity_type: "item",
          entity_id: vaultInNormal.id,
          op: "upsert",
          base_revision: 1,
          data: { title: "Tampered" },
        },
      ],
      [
        {
          client_mutation_id: "oauth-push-e2ee-delete",
          entity_type: "item",
          entity_id: vaultInNormal.id,
          op: "delete",
        },
      ],
      [
        {
          client_mutation_id: "oauth-push-vault-folder-create",
          entity_type: "folder",
          op: "upsert",
          data: { name: "Evil Vault", is_vault: true },
        },
      ],
      [
        {
          client_mutation_id: "oauth-push-vault-folder-del",
          entity_type: "folder",
          entity_id: vaultFolder.id,
          op: "delete",
        },
      ],
      [
        {
          client_mutation_id: "owner-vault-push-mut-1",
          entity_type: "item",
          entity_id: vaultInVaultId,
          op: "upsert",
          data: { kind: "markdown", title: "Replay leak probe" },
        },
      ],
    ]) {
      const pushBlocked = await exports.default.fetch(`${BASE_URL}/v1/sync/push`, {
        method: "POST",
        headers: {
          Authorization: `Bearer ${restToken}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({ mutations: badMutations }),
      });
      expect(pushBlocked.status).toBe(403);
    }

    const patGetVault = await exports.default.fetch(`${BASE_URL}/v1/items/${vaultInNormal.id}`, {
      headers: { Authorization: `Bearer ${patToken}` },
    });
    expect(patGetVault.status).toBe(200);

    const patDelta = await exports.default.fetch(`${BASE_URL}/v1/sync/delta?since_seq=0&limit=10`, {
      headers: { Authorization: `Bearer ${patToken}` },
    });
    expect(patDelta.status).toBe(200);
    const patDeltaBody = await patDelta.json<{
      entities: { items: Array<{ id: string }>; folders: Array<{ id: string }> };
    }>();
    expect(patDeltaBody.entities.items.map((i) => i.id)).toContain(vaultInNormal.id);
    expect(patDeltaBody.entities.items.map((i) => i.id)).toContain(vaultInVaultId);
    expect(patDeltaBody.entities.folders.map((f) => f.id)).toContain(vaultFolder.id);

    const directMcpTokenRes = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        name: "Direct MCP Token",
        token_type: "mcp",
        scopes: ["items:read", "items:write", "search"],
      }),
    });
    expect(directMcpTokenRes.status).toBe(201);
    const directMcpToken = (await directMcpTokenRes.json<{ token: string }>()).token;

    const linkingItemRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        folder_id: normalFolder.id,
        kind: "markdown",
        title: "Linker Note",
        content_inline: `Refers to [[${vaultInNormal.id}]]`,
      }),
    });
    expect(linkingItemRes.status).toBe(201);
    const linkingItem = await linkingItemRes.json<{ id: string }>();

    const ownerBacklinksRes = await exports.default.fetch(
      `${BASE_URL}/v1/items/${linkingItem.id}`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(ownerBacklinksRes.status).toBe(200);
    const ownerItemFull = await ownerBacklinksRes.json<{
      outgoing_links: Array<{ target_item_id: string }>;
    }>();
    expect(ownerItemFull.outgoing_links.map((l) => l.target_item_id)).toContain(vaultInNormal.id);

    const mcpItemFullRes = await exports.default.fetch(
      `${BASE_URL}/v1/items/${linkingItem.id}`,
      { headers: { Authorization: `Bearer ${directMcpToken}` } },
    );
    expect(mcpItemFullRes.status).toBe(200);
    const mcpItemFull = await mcpItemFullRes.json<{
      outgoing_links: Array<{ target_item_id: string }>;
    }>();
    expect(mcpItemFull.outgoing_links).toHaveLength(0);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items/${vaultInNormal.id}`, {
          headers: { Authorization: `Bearer ${directMcpToken}` },
        })
      ).status,
    ).toBe(403);

    const directMcpDelta = await exports.default.fetch(`${BASE_URL}/v1/sync/delta?since_seq=0`, {
      headers: { Authorization: `Bearer ${directMcpToken}` },
    });
    expect(directMcpDelta.status).toBe(200);
    const directMcpDeltaBody = await directMcpDelta.json<{
      entities: { items: Array<{ id: string }>; folders: Array<{ id: string }> };
    }>();
    expect(directMcpDeltaBody.entities.items.map((i) => i.id)).not.toContain(vaultInNormal.id);
    expect(directMcpDeltaBody.entities.items.map((i) => i.id)).not.toContain(vaultInVaultId);
    expect(directMcpDeltaBody.entities.folders.map((f) => f.id)).not.toContain(vaultFolder.id);
  });

  it("preserves moved_out delete tombstones on /v1/sync/delta when an item moves from an allowed folder into a vault folder", async () => {
    const ownerToken = await setupOwnerAndToken();

    const normalFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Allowed Folder", is_vault: false }),
    });
    expect(normalFolderRes.status).toBe(201);
    const normalFolder = await normalFolderRes.json<{ id: string }>();

    const vaultFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Target Vault", is_vault: true }),
    });
    expect(vaultFolderRes.status).toBe(201);
    const vaultFolder = await vaultFolderRes.json<{ id: string }>();

    const itemRes = await exports.default.fetch(`${BASE_URL}/v1/items`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        folder_id: normalFolder.id,
        kind: "markdown",
        title: "Soon Vaulted Note",
        content_inline: "Plaintext before moving to vault",
      }),
    });
    expect(itemRes.status).toBe(201);
    const item = await itemRes.json<{ id: string; revision: number }>();

    const redirectUri = "http://127.0.0.1:43013/cb";
    const reg = await registerOAuthClient({
      client_name: "MovedOutDeltaClient",
      redirect_uris: [redirectUri],
      scope: "items:read",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;

    const pkce = await generatePkcePair();
    const authRes = await postForm(
      `${BASE_URL}/oauth/authorize`,
      {
        response_type: "code",
        client_id: clientId,
        redirect_uri: redirectUri,
        code_challenge: pkce.challenge,
        code_challenge_method: "S256",
        scope: "items:read",
        folder_scope: [normalFolder.id],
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
    const scopedOAuthToken = (await tokenRes.json<{ access_token: string }>()).access_token;

    const initialDeltaRes = await exports.default.fetch(`${BASE_URL}/v1/sync/delta?since_seq=0`, {
      headers: { Authorization: `Bearer ${scopedOAuthToken}` },
    });
    expect(initialDeltaRes.status).toBe(200);
    const initialDelta = await initialDeltaRes.json<{
      latest_seq: number;
      entities: { items: Array<{ id: string }>; folders: Array<{ id: string }> };
    }>();
    expect(initialDelta.entities.items.map((i) => i.id)).toEqual([item.id]);
    expect(initialDelta.entities.folders.map((f) => f.id)).toEqual([normalFolder.id]);

    const moveRes = await exports.default.fetch(`${BASE_URL}/v1/items/${item.id}`, {
      method: "PATCH",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        base_revision: item.revision,
        folder_id: vaultFolder.id,
      }),
    });
    expect(moveRes.status).toBe(200);

    const afterMoveRes = await exports.default.fetch(
      `${BASE_URL}/v1/sync/delta?since_seq=${initialDelta.latest_seq}`,
      { headers: { Authorization: `Bearer ${scopedOAuthToken}` } },
    );
    expect(afterMoveRes.status).toBe(200);
    const afterMoveDelta = await afterMoveRes.json<{
      latest_seq: number;
      entries: Array<{
        seq: number;
        entity_type: string;
        entity_id: string;
        op: string;
        payload: Record<string, unknown> | null;
      }>;
      entities: {
        items: Array<{ id: string }>;
        folders: Array<{ id: string }>;
      };
    }>();

    expect(afterMoveDelta.latest_seq).toBeGreaterThan(initialDelta.latest_seq);
    expect(afterMoveDelta.entries).toHaveLength(1);
    expect(afterMoveDelta.entries[0]).toMatchObject({
      entity_type: "item",
      entity_id: item.id,
      op: "delete",
      payload: { moved_out: true },
    });
    expect(afterMoveDelta.entities.items).toHaveLength(0);
    expect(afterMoveDelta.entities.folders).toHaveLength(0);

    const scopedFolderDeltaRes = await exports.default.fetch(
      `${BASE_URL}/v1/sync/delta?since_seq=${initialDelta.latest_seq}&folder_id=${normalFolder.id}`,
      { headers: { Authorization: `Bearer ${scopedOAuthToken}` } },
    );
    expect(scopedFolderDeltaRes.status).toBe(200);
    const scopedFolderDelta = await scopedFolderDeltaRes.json<{
      entries: Array<{
        entity_type: string;
        entity_id: string;
        op: string;
        payload: Record<string, unknown> | null;
      }>;
      entities: { items: Array<{ id: string }>; folders: Array<{ id: string }> };
    }>();
    expect(scopedFolderDelta.entries).toHaveLength(1);
    expect(scopedFolderDelta.entries[0]).toMatchObject({
      entity_type: "item",
      entity_id: item.id,
      op: "delete",
      payload: { moved_out: true },
    });
    expect(scopedFolderDelta.entities.items).toHaveLength(0);
    expect(scopedFolderDelta.entities.folders).toHaveLength(0);

    expect(
      (
        await exports.default.fetch(`${BASE_URL}/v1/items/${item.id}`, {
          headers: { Authorization: `Bearer ${scopedOAuthToken}` },
        })
      ).status,
    ).toBe(403);
  });

  it("emits redacted moved_out deletes for unscoped and folder-scoped OAuth/MCP tokens on vault folder moves and in-place e2ee_v1 transitions", async () => {
    const ownerToken = await setupOwnerAndToken();

    const normalFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Normal Sync Folder", is_vault: false }),
    });
    expect(normalFolderRes.status).toBe(201);
    const normalFolder = await normalFolderRes.json<{ id: string }>();

    const otherFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Other Normal Folder", is_vault: false }),
    });
    expect(otherFolderRes.status).toBe(201);
    const otherFolder = await otherFolderRes.json<{ id: string }>();

    const vaultFolderRes = await exports.default.fetch(`${BASE_URL}/v1/folders`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ name: "Vault Destination", is_vault: true }),
    });
    expect(vaultFolderRes.status).toBe(201);
    const vaultFolder = await vaultFolderRes.json<{ id: string }>();

    const createItem = async (payload: Record<string, unknown>) => {
      const res = await exports.default.fetch(`${BASE_URL}/v1/items`, {
        method: "POST",
        headers: {
          Authorization: `Bearer ${ownerToken}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify(payload),
      });
      expect(res.status).toBe(201);
      return res.json<{ id: string; revision: number }>();
    };

    const folderItem = await createItem({
      folder_id: normalFolder.id,
      kind: "markdown",
      title: "Folder Item Moving To Vault",
      content_inline: "Folder item plaintext",
    });
    const rootItem = await createItem({
      folder_id: null,
      kind: "markdown",
      title: "Root Item Moving To Vault",
      content_inline: "Root item plaintext",
    });
    const inPlaceItem = await createItem({
      folder_id: normalFolder.id,
      kind: "markdown",
      title: "In-Place Plaintext Note",
      content_inline: "Soon to be encrypted in place",
    });
    const vaultBornItem = await createItem({
      folder_id: normalFolder.id,
      kind: "markdown",
      title: "[Encrypted]",
      content_inline: "vault-born-ciphertext",
      encryption_mode: "e2ee_v1",
      encryption_meta: { nonce: "vb-nonce", wrapped_dek: "vb-dek", key_id: "k1" },
    });

    const redirectUri = "http://127.0.0.1:43014/cb";
    const reg = await registerOAuthClient({
      client_name: "UnscopedDeltaClient",
      redirect_uris: [redirectUri],
      scope: "items:read",
    });
    expect(reg.status).toBe(201);
    const clientId = reg.data.client_id as string;

    const unscopedOAuthTokens = await issuePublicOAuthTokens(
      ownerToken,
      clientId,
      redirectUri,
      "items:read",
    );
    const unscopedOAuthToken = unscopedOAuthTokens.access_token;

    const pkceScoped = await generatePkcePair();
    const scopedAuthRes = await postForm(
      `${BASE_URL}/oauth/authorize`,
      {
        response_type: "code",
        client_id: clientId,
        redirect_uri: redirectUri,
        code_challenge: pkceScoped.challenge,
        code_challenge_method: "S256",
        scope: "items:read",
        folder_scope: [normalFolder.id],
      },
      { Authorization: `Bearer ${ownerToken}` },
    );
    expect(scopedAuthRes.status).toBe(302);
    const scopedCode = new URL(scopedAuthRes.headers.get("Location")!).searchParams.get("code")!;
    const scopedTokenRes = await postForm(`${BASE_URL}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: scopedCode,
      redirect_uri: redirectUri,
      code_verifier: pkceScoped.verifier,
    });
    expect(scopedTokenRes.status).toBe(200);
    const scopedOAuthToken = (await scopedTokenRes.json<{ access_token: string }>()).access_token;

    const directMcpTokenRes = await exports.default.fetch(`${BASE_URL}/v1/auth/tokens`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        name: "Unscoped Direct MCP Sync Token",
        token_type: "mcp",
        scopes: ["items:read"],
      }),
    });
    expect(directMcpTokenRes.status).toBe(201);
    const directMcpToken = (await directMcpTokenRes.json<{ token: string }>()).token;

    const initialUnscopedRes = await exports.default.fetch(
      `${BASE_URL}/v1/sync/delta?since_seq=0`,
      { headers: { Authorization: `Bearer ${unscopedOAuthToken}` } },
    );
    expect(initialUnscopedRes.status).toBe(200);
    const initialUnscoped = await initialUnscopedRes.json<{
      latest_seq: number;
      entities: { items: Array<{ id: string }> };
    }>();
    expect(initialUnscoped.entities.items.map((i) => i.id).sort()).toEqual(
      [folderItem.id, rootItem.id, inPlaceItem.id].sort(),
    );

    const initialMcpRes = await exports.default.fetch(`${BASE_URL}/v1/sync/delta?since_seq=0`, {
      headers: { Authorization: `Bearer ${directMcpToken}` },
    });
    expect(initialMcpRes.status).toBe(200);
    const initialMcp = await initialMcpRes.json<{
      latest_seq: number;
      entities: { items: Array<{ id: string }> };
    }>();
    expect(initialMcp.latest_seq).toBe(initialUnscoped.latest_seq);

    const initialScopedRes = await exports.default.fetch(`${BASE_URL}/v1/sync/delta?since_seq=0`, {
      headers: { Authorization: `Bearer ${scopedOAuthToken}` },
    });
    expect(initialScopedRes.status).toBe(200);
    const initialScoped = await initialScopedRes.json<{
      latest_seq: number;
      entities: { items: Array<{ id: string }> };
    }>();
    expect(initialScoped.entities.items.map((i) => i.id).sort()).toEqual(
      [folderItem.id, inPlaceItem.id].sort(),
    );

    const moveFolderItemRes = await exports.default.fetch(`${BASE_URL}/v1/items/${folderItem.id}`, {
      method: "PATCH",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        base_revision: folderItem.revision,
        folder_id: vaultFolder.id,
      }),
    });
    expect(moveFolderItemRes.status).toBe(200);

    const pushMoveRootRes = await exports.default.fetch(`${BASE_URL}/v1/sync/push`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        mutations: [
          {
            client_mutation_id: "mut-move-root-to-vault",
            entity_type: "item",
            entity_id: rootItem.id,
            op: "upsert",
            base_revision: rootItem.revision,
            data: {
              folder_id: vaultFolder.id,
            },
          },
        ],
      }),
    });
    expect(pushMoveRootRes.status).toBe(200);

    const encryptInPlaceRes = await exports.default.fetch(`${BASE_URL}/v1/items/${inPlaceItem.id}`, {
      method: "PATCH",
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({
        base_revision: inPlaceItem.revision,
        title: "[Encrypted]",
        content_inline: "in-place-e2ee-ciphertext",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "ip-nonce", wrapped_dek: "ip-dek", key_id: "k1" },
      }),
    });
    expect(encryptInPlaceRes.status).toBe(200);

    const secondInPlaceEditRes = await exports.default.fetch(
      `${BASE_URL}/v1/items/${inPlaceItem.id}`,
      {
        method: "PATCH",
        headers: {
          Authorization: `Bearer ${ownerToken}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({
          base_revision: 2,
          content_inline: "in-place-e2ee-ciphertext-v3",
          encryption_meta: { nonce: "ip-nonce-3", wrapped_dek: "ip-dek-3", key_id: "k1" },
        }),
      },
    );
    expect(secondInPlaceEditRes.status).toBe(200);

    const secondFolderVaultEditRes = await exports.default.fetch(
      `${BASE_URL}/v1/items/${folderItem.id}`,
      {
        method: "PATCH",
        headers: {
          Authorization: `Bearer ${ownerToken}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({
          base_revision: 2,
          content_inline: "post-vault-edit-secret",
        }),
      },
    );
    expect(secondFolderVaultEditRes.status).toBe(200);

    const vaultBornMoveRes = await exports.default.fetch(
      `${BASE_URL}/v1/items/${vaultBornItem.id}`,
      {
        method: "PATCH",
        headers: {
          Authorization: `Bearer ${ownerToken}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({
          base_revision: vaultBornItem.revision,
          folder_id: otherFolder.id,
          content_inline: "vault-born-ciphertext-v2",
        }),
      },
    );
    expect(vaultBornMoveRes.status).toBe(200);

    for (const token of [unscopedOAuthToken, directMcpToken]) {
      const deltaRes = await exports.default.fetch(
        `${BASE_URL}/v1/sync/delta?since_seq=${initialUnscoped.latest_seq}`,
        { headers: { Authorization: `Bearer ${token}` } },
      );
      expect(deltaRes.status).toBe(200);
      const rawText = await deltaRes.text();
      expect(rawText).not.toContain("in-place-e2ee-ciphertext");
      expect(rawText).not.toContain("post-vault-edit-secret");
      expect(rawText).not.toContain("vault-born-ciphertext");
      expect(rawText).not.toContain("ip-nonce");
      expect(rawText).not.toContain("ip-dek");
      expect(rawText).not.toContain("vb-nonce");
      expect(rawText).not.toContain(vaultFolder.id);
      expect(rawText).not.toContain(vaultBornItem.id);

      const delta = JSON.parse(rawText) as {
        latest_seq: number;
        entries: Array<{
          seq: number;
          entity_type: string;
          entity_id: string;
          op: string;
          payload: Record<string, unknown> | null;
          created_at: number;
        }>;
        entities: {
          items: Array<{ id: string }>;
          folders: Array<{ id: string }>;
        };
      };
      expect(delta.latest_seq).toBeGreaterThan(initialUnscoped.latest_seq);
      expect(delta.entries).toHaveLength(3);
      expect(delta.entries.map((e) => e.entity_id)).toEqual([
        folderItem.id,
        rootItem.id,
        inPlaceItem.id,
      ]);
      for (const entry of delta.entries) {
        expect(entry.entity_type).toBe("item");
        expect(entry.op).toBe("delete");
        expect(entry.payload).toEqual({ moved_out: true });
        expect(Object.keys(entry.payload ?? {})).toEqual(["moved_out"]);
        expect(typeof entry.created_at).toBe("number");
      }
      expect(delta.entities.items).toHaveLength(0);
      expect(delta.entities.folders).toHaveLength(0);

      const followUpRes = await exports.default.fetch(
        `${BASE_URL}/v1/sync/delta?since_seq=${delta.latest_seq}`,
        { headers: { Authorization: `Bearer ${token}` } },
      );
      expect(followUpRes.status).toBe(200);
      const followUp = await followUpRes.json<{
        entries: unknown[];
        entities: { items: unknown[] };
      }>();
      expect(followUp.entries).toHaveLength(0);
      expect(followUp.entities.items).toHaveLength(0);
    }

    const pagedIds: string[] = [];
    let pageCursor = initialUnscoped.latest_seq;
    for (let i = 0; i < 5; i += 1) {
      const pageRes = await exports.default.fetch(
        `${BASE_URL}/v1/sync/delta?since_seq=${pageCursor}&limit=1`,
        { headers: { Authorization: `Bearer ${unscopedOAuthToken}` } },
      );
      expect(pageRes.status).toBe(200);
      const page = await pageRes.json<{
        latest_seq: number;
        has_more: boolean;
        entries: Array<{ entity_id: string; op: string; payload: Record<string, unknown> | null }>;
        entities: { items: unknown[] };
      }>();
      expect(page.entities.items).toHaveLength(0);
      for (const entry of page.entries) {
        expect(entry.op).toBe("delete");
        expect(entry.payload).toEqual({ moved_out: true });
        pagedIds.push(entry.entity_id);
      }
      pageCursor = page.latest_seq;
      if (!page.has_more) {
        break;
      }
    }
    expect(pagedIds).toEqual([folderItem.id, rootItem.id, inPlaceItem.id]);

    for (const querySuffix of ["", `&folder_id=${encodeURIComponent(normalFolder.id)}`]) {
      const scopedDeltaRes = await exports.default.fetch(
        `${BASE_URL}/v1/sync/delta?since_seq=${initialScoped.latest_seq}${querySuffix}`,
        { headers: { Authorization: `Bearer ${scopedOAuthToken}` } },
      );
      expect(scopedDeltaRes.status).toBe(200);
      const rawScopedText = await scopedDeltaRes.text();
      expect(rawScopedText).not.toContain("in-place-e2ee-ciphertext");
      expect(rawScopedText).not.toContain("post-vault-edit-secret");
      expect(rawScopedText).not.toContain("vault-born-ciphertext");
      expect(rawScopedText).not.toContain("ip-nonce");
      expect(rawScopedText).not.toContain("ip-dek");
      expect(rawScopedText).not.toContain(vaultFolder.id);
      expect(rawScopedText).not.toContain(vaultBornItem.id);

      const scopedDelta = JSON.parse(rawScopedText) as {
        latest_seq: number;
        entries: Array<{
          entity_type: string;
          entity_id: string;
          op: string;
          payload: Record<string, unknown> | null;
        }>;
        entities: { items: unknown[]; folders: unknown[] };
      };
      expect(scopedDelta.latest_seq).toBeGreaterThan(initialScoped.latest_seq);
      expect(scopedDelta.entries).toHaveLength(2);
      expect(scopedDelta.entries.map((e) => e.entity_id)).toEqual([
        folderItem.id,
        inPlaceItem.id,
      ]);
      for (const entry of scopedDelta.entries) {
        expect(entry.entity_type).toBe("item");
        expect(entry.op).toBe("delete");
        expect(entry.payload).toEqual({ moved_out: true });
      }
      expect(scopedDelta.entities.items).toHaveLength(0);
      expect(scopedDelta.entities.folders).toHaveLength(0);
    }
  });
});
