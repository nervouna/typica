import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const BACKEND_DIR = path.join(REPO_ROOT, "backend");
const BOOTSTRAP_SECRET = "e2e-oauth-bootstrap-secret-1234";
const OWNER_PASSWORD = "correct-horse-battery-staple";

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      srv.close((err) => {
        if (err) {
          reject(err);
        } else {
          resolve(port);
        }
      });
    });
  });
}

function wranglerBinPath() {
  const bin = path.join(
    BACKEND_DIR,
    "node_modules",
    ".bin",
    process.platform === "win32" ? "wrangler.cmd" : "wrangler"
  );
  assert.ok(fs.existsSync(bin), `Missing wrangler binary at ${bin}; run npm ci in backend/`);
  return bin;
}

function createPkcePair() {
  const verifier = crypto.randomBytes(32).toString("base64url");
  const challenge = crypto.createHash("sha256").update(verifier).digest("base64url");
  return { verifier, challenge };
}

async function startWranglerServer(persistDir) {
  const wrangler = wranglerBinPath();
  const env = {
    ...process.env,
    CI: "true",
    WRANGLER_HIDE_BANNER: "true",
    WRANGLER_SEND_METRICS: "false",
  };

  execFileSync(
    wrangler,
    ["d1", "migrations", "apply", "typica-db", "--local", "--persist-to", persistDir, "-y"],
    { cwd: BACKEND_DIR, env, stdio: "pipe" }
  );

  const port = await getFreePort();
  const inspectorPort = await getFreePort();
  const baseUrl = `http://127.0.0.1:${port}`;
  const child = spawn(
    wrangler,
    [
      "dev",
      "--local",
      "--ip",
      "127.0.0.1",
      "--port",
      String(port),
      "--host",
      `127.0.0.1:${port}`,
      "--inspector-port",
      String(inspectorPort),
      "--persist-to",
      persistDir,
      "--show-interactive-dev-session=false",
      "--var",
      `BOOTSTRAP_SECRET:${BOOTSTRAP_SECRET}`,
      "--var",
      "WEBAUTHN_RP_ID:localhost",
      "--var",
      `WEBAUTHN_ORIGIN:${baseUrl}`,
    ],
    { cwd: BACKEND_DIR, env, stdio: ["ignore", "pipe", "pipe"] }
  );

  let logs = "";
  child.stdout.on("data", (d) => {
    logs += d.toString("utf8");
  });
  child.stderr.on("data", (d) => {
    logs += d.toString("utf8");
  });

  const deadline = Date.now() + 45_000;
  let ready = false;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(`wrangler dev exited prematurely (${child.exitCode}):\n${logs}`);
    }
    try {
      const resp = await fetch(`${baseUrl}/health`);
      if (resp.ok) {
        const body = await resp.json();
        if (body.status === "ok" && body.d1 === "ok") {
          ready = true;
          break;
        }
      }
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  if (!ready) {
    child.kill("SIGKILL");
    throw new Error(`Timed out waiting for wrangler dev /health:\n${logs}`);
  }

  return {
    baseUrl,
    async stop() {
      if (child.exitCode !== null || child.signalCode !== null) {
        return;
      }
      child.kill("SIGTERM");
      const exited = await new Promise((resolve) => {
        const timer = setTimeout(() => resolve(false), 5000);
        child.once("exit", () => {
          clearTimeout(timer);
          resolve(true);
        });
      });
      if (!exited) {
        child.kill("SIGKILL");
        await new Promise((resolve) => child.once("exit", resolve));
      }
    },
  };
}

async function httpJson(baseUrl, route, options = {}) {
  const headers = { ...(options.headers ?? {}) };
  if (options.token) {
    headers.Authorization = `Bearer ${options.token}`;
  }
  if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
  }
  const resp = await fetch(`${baseUrl}${route}`, {
    method: options.method ?? "GET",
    headers,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });
  const text = await resp.text();
  const data = text.length > 0 ? JSON.parse(text) : null;
  return { status: resp.status, data, headers: resp.headers };
}

async function postForm(url, body, headers = {}) {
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
  return fetch(url, {
    method: "POST",
    redirect: "manual",
    headers: {
      "Content-Type": "application/x-www-form-urlencoded",
      ...headers,
    },
    body: params.toString(),
  });
}

async function mcpRpc(baseUrl, token, method, params, id = 1) {
  const resp = await fetch(`${baseUrl}/mcp`, {
    method: "POST",
    headers: {
      Authorization: `Bearer ${token}`,
      "Content-Type": "application/json",
    },
    body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
  });
  const text = await resp.text();
  return {
    status: resp.status,
    data: text.length > 0 ? JSON.parse(text) : null,
    headers: resp.headers,
  };
}

test("Live OAuth 2.1 discovery, DCR, PKCE S256 consent/token flow, refresh rotation, revocation, and MCP scope/folder/e2ee_v1 isolation", async () => {
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-oauth-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  fs.mkdirSync(persistDir, { recursive: true });

  let server = null;
  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;

    const unauthMcp = await fetch(`${baseUrl}/mcp`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize" }),
    });
    assert.equal(unauthMcp.status, 401);
    const wwwAuth = unauthMcp.headers.get("WWW-Authenticate") ?? "";
    assert.equal(
      wwwAuth,
      `Bearer resource_metadata="${baseUrl}/.well-known/oauth-protected-resource"`
    );
    const resourceMetaUrl = wwwAuth.match(/resource_metadata="([^"]+)"/)?.[1];
    assert.ok(resourceMetaUrl);

    const prmRes = await fetch(resourceMetaUrl);
    assert.equal(prmRes.status, 200);
    const prm = await prmRes.json();
    assert.equal(prm.resource, `${baseUrl}/mcp`);
    assert.ok(Array.isArray(prm.authorization_servers) && prm.authorization_servers.length >= 1);
    const authServerOrigin = prm.authorization_servers[0];
    assert.equal(authServerOrigin, baseUrl);

    const asMetaRes = await fetch(`${authServerOrigin}/.well-known/oauth-authorization-server`);
    assert.equal(asMetaRes.status, 200);
    const asMeta = await asMetaRes.json();
    assert.equal(asMeta.issuer, baseUrl);
    assert.deepEqual(asMeta.code_challenge_methods_supported, ["S256"]);

    const setupRes = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: { username: "owner", password: OWNER_PASSWORD, device_name: "OAuth E2E" },
    });
    assert.equal(setupRes.status, 201);
    const ownerToken = setupRes.data.token;

    const allowedFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "OAuth Allowed", is_vault: false },
    });
    assert.equal(allowedFolderRes.status, 201);
    const allowedFolderId = allowedFolderRes.data.id;

    const hiddenFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "OAuth Hidden", is_vault: false },
    });
    assert.equal(hiddenFolderRes.status, 201);
    const hiddenFolderId = hiddenFolderRes.data.id;

    const visibleItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: allowedFolderId,
        kind: "markdown",
        title: "Allowed OAuth Note",
        content_inline: "Hello from OAuth 2.1 MCP",
      },
    });
    assert.equal(visibleItemRes.status, 201);
    const visibleItemId = visibleItemRes.data.id;

    const hiddenItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: hiddenFolderId,
        kind: "markdown",
        title: "Hidden OAuth Note",
        content_inline: "Should not be visible",
      },
    });
    assert.equal(hiddenItemRes.status, 201);
    const hiddenItemId = hiddenItemRes.data.id;

    const vaultItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: allowedFolderId,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "vault-ciphertext-e2e",
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n", wrapped_dek: "d", key_id: "k" },
      },
    });
    assert.equal(vaultItemRes.status, 201);
    const vaultItemId = vaultItemRes.data.id;

    const redirectUri = "http://127.0.0.1:49152/oauth/callback";
    const dcrRes = await fetch(asMeta.registration_endpoint, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        client_name: "E2E MCP Client",
        redirect_uris: [redirectUri],
        scope: "items:read items:write search",
      }),
    });
    assert.equal(dcrRes.status, 201);
    const client = await dcrRes.json();
    assert.ok(client.client_id);

    const pkce = createPkcePair();
    const consentGetUrl = new URL(asMeta.authorization_endpoint);
    consentGetUrl.searchParams.set("response_type", "code");
    consentGetUrl.searchParams.set("client_id", client.client_id);
    consentGetUrl.searchParams.set("redirect_uri", redirectUri);
    consentGetUrl.searchParams.set("code_challenge", pkce.challenge);
    consentGetUrl.searchParams.set("code_challenge_method", "S256");
    consentGetUrl.searchParams.set("scope", "items:read search");
    consentGetUrl.searchParams.set("state", "e2e-state");

    const consentHtmlRes = await fetch(consentGetUrl.toString());
    assert.equal(consentHtmlRes.status, 200);
    const consentHtml = await consentHtmlRes.text();
    assert.ok(consentHtml.includes("E2E MCP Client"));
    assert.ok(consentHtml.includes("items:read"));

    const approveRes = await postForm(asMeta.authorization_endpoint, {
      response_type: "code",
      client_id: client.client_id,
      redirect_uri: redirectUri,
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      scopes: ["items:read", "search"],
      folder_scope: allowedFolderId,
      state: "e2e-state",
      username: "owner",
      password: OWNER_PASSWORD,
    });
    assert.equal(approveRes.status, 302);
    const loc = new URL(approveRes.headers.get("Location"));
    assert.equal(loc.searchParams.get("state"), "e2e-state");
    const code = loc.searchParams.get("code");
    assert.ok(code);

    const tokenRes = await postForm(asMeta.token_endpoint, {
      grant_type: "authorization_code",
      client_id: client.client_id,
      code,
      redirect_uri: redirectUri,
      code_verifier: pkce.verifier,
    });
    assert.equal(tokenRes.status, 200);
    const token1 = await tokenRes.json();
    assert.ok(token1.access_token);
    assert.ok(token1.refresh_token);

    const initMcp = await mcpRpc(baseUrl, token1.access_token, "initialize", {
      protocolVersion: "2025-03-26",
      capabilities: {},
      clientInfo: { name: "e2e-oauth-mcp", version: "1.0.0" },
    });
    assert.equal(initMcp.status, 200);
    assert.equal(initMcp.data.result.serverInfo.name, "typica");

    const listMcp = await mcpRpc(baseUrl, token1.access_token, "tools/call", {
      name: "list_items",
      arguments: {},
    });
    assert.equal(listMcp.status, 200);
    const listed = JSON.parse(listMcp.data.result.content[0].text);
    assert.deepEqual(
      listed.items.map((i) => i.id),
      [visibleItemId]
    );

    const hiddenMcp = await mcpRpc(baseUrl, token1.access_token, "tools/call", {
      name: "get_item",
      arguments: { id: hiddenItemId },
    });
    assert.equal(hiddenMcp.data.error?.code, -32003);

    const vaultMcp = await mcpRpc(baseUrl, token1.access_token, "tools/call", {
      name: "get_item",
      arguments: { id: vaultItemId },
    });
    assert.equal(vaultMcp.data.result?.isError, true);

    const writeMcp = await mcpRpc(baseUrl, token1.access_token, "tools/call", {
      name: "create_item",
      arguments: { folder_id: allowedFolderId, kind: "markdown", title: "Blocked Write" },
    });
    assert.equal(writeMcp.data.error?.code, -32003);

    const restOk = await httpJson(baseUrl, `/v1/items/${visibleItemId}`, {
      token: token1.access_token,
    });
    assert.equal(restOk.status, 200);

    const restForbidden = await httpJson(baseUrl, `/v1/items/${hiddenItemId}`, {
      token: token1.access_token,
    });
    assert.equal(restForbidden.status, 403);

    const refreshRes = await postForm(asMeta.token_endpoint, {
      grant_type: "refresh_token",
      client_id: client.client_id,
      refresh_token: token1.refresh_token,
    });
    assert.equal(refreshRes.status, 200);
    const token2 = await refreshRes.json();
    assert.notEqual(token2.access_token, token1.access_token);
    assert.notEqual(token2.refresh_token, token1.refresh_token);

    const revokeRes = await postForm(asMeta.revocation_endpoint, {
      client_id: client.client_id,
      token: token2.refresh_token,
      token_type_hint: "refresh_token",
    });
    assert.equal(revokeRes.status, 200);

    const revokedMcp = await mcpRpc(baseUrl, token2.access_token, "tools/list");
    assert.equal(revokedMcp.status, 401);
    assert.equal(
      revokedMcp.headers.get("WWW-Authenticate"),
      `Bearer resource_metadata="${baseUrl}/.well-known/oauth-protected-resource"`
    );
  } finally {
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});
