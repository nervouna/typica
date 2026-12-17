import assert from "node:assert/strict";
import { execFile, execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const BACKEND_DIR = path.join(REPO_ROOT, "backend");
const CORE_DIR = path.join(REPO_ROOT, "core");
const SCHEMA_PATH = path.join(REPO_ROOT, "specs", "mcp-schema.json");
const BOOTSTRAP_SECRET = "e2e-bootstrap-secret-123456";
const OWNER_PASSWORD = "correct-horse-battery-staple";
const VAULT_PASSPHRASE = "e2e-vault-passphrase-9876";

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

let cachedCliBinPath = null;

function buildTypicaCliBinary() {
  if (cachedCliBinPath && fs.existsSync(cachedCliBinPath)) {
    return cachedCliBinPath;
  }
  execFileSync("cargo", ["build", "-p", "typica-cli"], {
    cwd: CORE_DIR,
    stdio: "pipe",
  });
  const ext = process.platform === "win32" ? ".exe" : "";
  const binPath = path.join(CORE_DIR, "target", "debug", `typica${ext}`);
  assert.ok(fs.existsSync(binPath), `Missing compiled typica binary at ${binPath}`);
  cachedCliBinPath = binPath;
  return binPath;
}

function sha256Hex(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function blobCacheFilePath(profileDir, sha256) {
  return path.join(profileDir, "blobs", "blobs", sha256.slice(0, 2), sha256.slice(2, 4), sha256);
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

async function runCli(binPath, profileDir, args, options = {}) {
  const fullArgs = [
    "--config-dir",
    path.join(profileDir, "config"),
    "--db",
    path.join(profileDir, "typica.db"),
    "--blobs-dir",
    path.join(profileDir, "blobs"),
    ...(options.json === false ? [] : ["--json"]),
    ...args,
  ];
  try {
    const { stdout, stderr } = await execFileAsync(binPath, fullArgs, {
      cwd: options.cwd ?? profileDir,
      env: { ...process.env, ...(options.env ?? {}) },
    });
    const trimmed = stdout.trim();
    const data = options.json === false ? trimmed : trimmed.length > 0 ? JSON.parse(trimmed) : null;
    return { ok: true, data, stdout, stderr };
  } catch (error) {
    return {
      ok: false,
      data: null,
      stdout: error.stdout ?? "",
      stderr: error.stderr ?? error.message,
      code: error.code,
    };
  }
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

async function mcpHttpRpc(baseUrl, token, method, params, options = {}) {
  const headers = {
    Authorization: `Bearer ${token}`,
    "Content-Type": "application/json",
  };
  if (options.sessionId) {
    headers["Mcp-Session-Id"] = options.sessionId;
  }
  const payload = { jsonrpc: "2.0", method };
  if (options.id !== null) {
    payload.id = options.id ?? 1;
  }
  if (params !== undefined) {
    payload.params = params;
  }
  const resp = await fetch(`${baseUrl}/mcp`, {
    method: "POST",
    headers,
    body: JSON.stringify(payload),
  });
  const text = await resp.text();
  const data = text.length > 0 ? JSON.parse(text) : null;
  return { status: resp.status, data, headers: resp.headers };
}

class StdioMcpClient {
  constructor(binPath, profileDir, extraArgs = []) {
    this.child = spawn(
      binPath,
      [
        "--config-dir",
        path.join(profileDir, "config"),
        "--db",
        path.join(profileDir, "typica.db"),
        "--blobs-dir",
        path.join(profileDir, "blobs"),
        "mcp",
        "--stdio",
        ...extraArgs,
      ],
      { stdio: ["pipe", "pipe", "pipe"] }
    );
    this.nextId = 1;
    this.pending = new Map();
    this.stderr = "";
    this.child.stderr.on("data", (chunk) => {
      this.stderr += chunk.toString("utf8");
    });
    this.rl = readline.createInterface({ input: this.child.stdout });
    this.rl.on("line", (line) => {
      const trimmed = line.trim();
      if (!trimmed) {
        return;
      }
      const msg = JSON.parse(trimmed);
      if (msg.id !== undefined && msg.id !== null && this.pending.has(msg.id)) {
        const { resolve } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        resolve(msg);
      }
    });
  }

  request(method, params) {
    const id = this.nextId;
    this.nextId += 1;
    const payload = { jsonrpc: "2.0", id, method };
    if (params !== undefined) {
      payload.params = params;
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.has(id)) {
          this.pending.delete(id);
          reject(new Error(`Timeout waiting for stdio MCP ${method}: ${this.stderr}`));
        }
      }, 15_000);
      this.pending.set(id, {
        resolve: (msg) => {
          clearTimeout(timer);
          resolve(msg);
        },
        reject: (err) => {
          clearTimeout(timer);
          reject(err);
        },
      });
      this.child.stdin.write(`${JSON.stringify(payload)}\n`);
    });
  }

  async callTool(name, args) {
    const resp = await this.request("tools/call", { name, arguments: args });
    if (resp.error) {
      return { rpcError: resp.error, isError: true, parsed: null };
    }
    const text = resp.result?.content?.[0]?.text ?? "";
    let parsed = null;
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = null;
    }
    return {
      rpcError: null,
      isError: Boolean(resp.result?.isError),
      parsed,
    };
  }

  async close() {
    this.rl.close();
    if (this.child.exitCode !== null || this.child.signalCode !== null) {
      return;
    }
    this.child.stdin.end();
    const exited = await new Promise((resolve) => {
      const t = setTimeout(() => resolve(false), 3000);
      this.child.once("exit", () => {
        clearTimeout(t);
        resolve(true);
      });
    });
    if (!exited) {
      this.child.kill("SIGKILL");
      await new Promise((resolve) => this.child.once("exit", resolve));
    }
  }
}

async function connectSyncWs(baseUrl, token) {
  const wsUrl = baseUrl.replace(/^http/, "ws") + "/v1/sync/ws";
  const ws = new WebSocket(wsUrl, {
    headers: { Authorization: `Bearer ${token}` },
  });
  const messages = [];
  const waiters = [];

  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("Timed out opening SyncHub WebSocket")), 10_000);
    ws.addEventListener("open", () => {
      clearTimeout(timer);
      resolve();
    });
    ws.addEventListener("error", (ev) => {
      clearTimeout(timer);
      reject(new Error(`SyncHub WebSocket error: ${ev.message ?? "connection failed"}`));
    });
  });

  ws.addEventListener("message", (event) => {
    if (typeof event.data !== "string") {
      return;
    }
    const parsed = JSON.parse(event.data);
    messages.push(parsed);
    while (waiters.length > 0) {
      waiters.shift()();
    }
  });

  async function waitForMessage(predicate, timeoutMs = 10_000) {
    const deadline = Date.now() + timeoutMs;
    while (true) {
      const found = messages.find(predicate);
      if (found) {
        return found;
      }
      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw new Error(`Timed out waiting for SyncHub WebSocket message; got ${JSON.stringify(messages)}`);
      }
      await Promise.race([
        new Promise((resolve) => waiters.push(resolve)),
        new Promise((resolve) => setTimeout(resolve, Math.min(remaining, 100))),
      ]);
    }
  }

  return {
    ws,
    messages,
    waitForMessage,
    close() {
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        ws.close(1000, "test complete");
      }
    },
  };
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

test("Live Wrangler Worker <-> compiled Rust typica CLI E2E sync, WebSocket, MCP, and E2EE Vault isolation", async () => {
  const schema = JSON.parse(fs.readFileSync(SCHEMA_PATH, "utf8"));
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileA = path.join(tmpRoot, "profile-a");
  const profileB = path.join(tmpRoot, "profile-b");
  const exportDir = path.join(tmpRoot, "export");
  const fixturesDir = path.join(tmpRoot, "fixtures");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileA, { recursive: true });
  fs.mkdirSync(profileB, { recursive: true });
  fs.mkdirSync(exportDir, { recursive: true });
  fs.mkdirSync(fixturesDir, { recursive: true });

  let server = null;
  const openCleanups = [];

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;

    const setupRes = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: {
        username: "owner",
        password: OWNER_PASSWORD,
        device_name: "E2E Bootstrap",
      },
    });
    assert.equal(setupRes.status, 201, `Owner setup failed: ${JSON.stringify(setupRes.data)}`);
    assert.ok(setupRes.data.token);

    const repeatSetup = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: {
        username: "owner",
        password: OWNER_PASSWORD,
      },
    });
    assert.equal(repeatSetup.status, 409);

    const loginA = await runCli(binPath, profileA, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginA.ok, true, `Profile A login failed: ${loginA.stderr}`);
    assert.ok(loginA.data.token);

    const statusA = await runCli(binPath, profileA, ["auth", "status"]);
    assert.equal(statusA.ok, true);
    assert.equal(statusA.data.authenticated, true);
    assert.equal(statusA.data.server_url, baseUrl);

    const folderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: loginA.data.token,
      body: { name: "E2E Notes", is_vault: false },
    });
    assert.equal(folderRes.status, 201);
    const notesFolderId = folderRes.data.id;

    const vaultFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: loginA.data.token,
      body: { name: "Privacy Vault", is_vault: true },
    });
    assert.equal(vaultFolderRes.status, 201);
    const vaultFolderId = vaultFolderRes.data.id;

    const patBRes = await runCli(binPath, profileA, [
      "auth",
      "tokens",
      "create",
      "--name",
      "profile-b-pat",
      "--type",
      "pat",
      "--scope",
      "items:read",
      "--scope",
      "items:write",
      "--scope",
      "search",
    ]);
    assert.equal(patBRes.ok, true, `PAT creation failed: ${patBRes.stderr}`);
    assert.ok(patBRes.data.token);

    const tempPatRes = await runCli(binPath, profileA, [
      "auth",
      "tokens",
      "create",
      "--name",
      "temp-revoke-pat",
      "--type",
      "pat",
      "--scope",
      "items:read",
    ]);
    assert.equal(tempPatRes.ok, true, `Temp PAT creation failed: ${tempPatRes.stderr}`);

    const mcpTokenRes = await runCli(binPath, profileA, [
      "auth",
      "tokens",
      "create",
      "--name",
      "e2e-mcp-agent",
      "--type",
      "mcp",
      "--scope",
      "items:read",
      "--scope",
      "items:write",
      "--scope",
      "search",
      "--folder-scope",
      notesFolderId,
    ]);
    assert.equal(mcpTokenRes.ok, true, `MCP token creation failed: ${mcpTokenRes.stderr}`);
    const scopedMcpToken = mcpTokenRes.data.token;

    const fullMcpTokenRes = await runCli(binPath, profileA, [
      "auth",
      "tokens",
      "create",
      "--name",
      "e2e-full-mcp",
      "--type",
      "mcp",
      "--scope",
      "items:read",
      "--scope",
      "items:write",
      "--scope",
      "search",
    ]);
    assert.equal(fullMcpTokenRes.ok, true, `Full MCP token creation failed: ${fullMcpTokenRes.stderr}`);
    const fullMcpToken = fullMcpTokenRes.data.token;

    const listTokRes = await runCli(binPath, profileA, ["auth", "tokens", "list"]);
    assert.equal(listTokRes.ok, true);
    assert.ok(listTokRes.data.tokens.some((t) => t.id === tempPatRes.data.id));

    const revokeTokRes = await runCli(binPath, profileA, [
      "auth",
      "tokens",
      "revoke",
      tempPatRes.data.id,
    ]);
    assert.equal(revokeTokRes.ok, true, `Token revoke failed: ${revokeTokRes.stderr}`);

    const loginB = await runCli(binPath, profileB, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--token",
      patBRes.data.token,
    ]);
    assert.equal(loginB.ok, true, `Profile B PAT login failed: ${loginB.stderr}`);

    const pullFoldersA = await runCli(binPath, profileA, ["sync", "--pull-only"]);
    assert.equal(pullFoldersA.ok, true, `Initial pull A failed: ${pullFoldersA.stderr}`);
    const lsFoldersA = await runCli(binPath, profileA, ["ls", "folders"]);
    assert.equal(lsFoldersA.ok, true);
    assert.ok(lsFoldersA.data.folders.some((f) => f.id === notesFolderId));
    assert.ok(lsFoldersA.data.folders.some((f) => f.id === vaultFolderId && f.is_vault === true));

    const wsA = await connectSyncWs(baseUrl, loginA.data.token);
    openCleanups.push(() => wsA.close());
    const wsB = await connectSyncWs(baseUrl, patBRes.data.token);
    openCleanups.push(() => wsB.close());
    const wsScoped = await connectSyncWs(baseUrl, scopedMcpToken);
    openCleanups.push(() => wsScoped.close());

    wsB.ws.send("ping");
    const pongMsg = await wsB.waitForMessage((m) => m.type === "pong");
    assert.equal(typeof pongMsg.last_seq, "number");

    const newMdA = await runCli(binPath, profileA, [
      "new",
      "Live Sync Note",
      "--kind",
      "markdown",
      "--folder",
      notesFolderId,
      "--content",
      "Line 1: Live Worker\nLine 2: 端到端集成测试",
      "--tag",
      "e2e",
    ]);
    assert.equal(newMdA.ok, true, `typica new md failed: ${newMdA.stderr}`);
    const mdId = newMdA.data.id;

    const editMdA = await runCli(binPath, profileA, [
      "edit",
      mdId,
      "--append",
      "\nLine 3: Appended on A",
      "--add-tag",
      "synced",
      "--pin",
    ]);
    assert.equal(editMdA.ok, true, `typica edit failed: ${editMdA.stderr}`);
    assert.equal(editMdA.data.revision, 2);

    const newJsonA = await runCli(binPath, profileA, [
      "new",
      "Settings Doc",
      "--kind",
      "json",
      "--folder",
      notesFolderId,
      "--content",
      JSON.stringify({ env: "e2e", flags: { sync: true } }),
    ]);
    assert.equal(newJsonA.ok, true, `typica new json failed: ${newJsonA.stderr}`);
    const jsonId = newJsonA.data.id;

    const getLinesA = await runCli(binPath, profileA, ["get", mdId, "--lines", "1-2"]);
    assert.equal(getLinesA.ok, true);
    assert.ok(getLinesA.data.content.includes("端到端集成测试"));

    const getJsonPathA = await runCli(binPath, profileA, ["get", jsonId, "--jsonpath", "$.flags.sync"]);
    assert.equal(getJsonPathA.ok, true);
    assert.deepEqual(getJsonPathA.data.matches, [true]);

    const localSearchA = await runCli(binPath, profileA, ["search", "端到端"]);
    assert.equal(localSearchA.ok, true);
    assert.ok(localSearchA.data.results.some((r) => r.item_id === mdId));

    const binFixture = path.join(fixturesDir, "sample.png");
    const binBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4]);
    fs.writeFileSync(binFixture, binBytes);
    const pushBinA = await runCli(binPath, profileA, [
      "push",
      binFixture,
      "--title",
      "E2E Image",
      "--folder",
      notesFolderId,
    ]);
    assert.equal(pushBinA.ok, true, `typica push failed: ${pushBinA.stderr}`);
    const binId = pushBinA.data.id;
    assert.equal(pushBinA.data.kind, "image");
    assert.ok(pushBinA.data.blob_sha256);

    const lsOutboxA = await runCli(binPath, profileA, ["ls", "outbox"]);
    assert.equal(lsOutboxA.ok, true);
    assert.ok(lsOutboxA.data.count >= 3);

    const syncA = await runCli(binPath, profileA, ["sync"]);
    assert.equal(syncA.ok, true, `profile A sync failed: ${syncA.stderr}`);
    assert.ok(syncA.data.pushed_acked >= 3);
    assert.equal(syncA.data.outbox_pending, 0);

    const wsEventMd = await wsB.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === mdId && m.op === "upsert"
    );
    const wsEventBin = await wsB.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === binId && m.op === "upsert"
    );
    const wsScopedMd = await wsScoped.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === mdId && m.op === "upsert"
    );
    assert.equal(wsScopedMd.seq, wsEventMd.seq);
    assert.ok(wsEventBin.seq > wsEventMd.seq);

    const pullB = await runCli(binPath, profileB, ["sync", "--pull-only"]);
    assert.equal(pullB.ok, true, `profile B pull failed: ${pullB.stderr}`);
    assert.ok(pullB.data.last_synced_seq >= wsEventBin.seq);

    const lsItemsB = await runCli(binPath, profileB, ["ls", "items"]);
    assert.equal(lsItemsB.ok, true);
    assert.ok(lsItemsB.data.items.some((i) => i.id === mdId));
    assert.ok(lsItemsB.data.items.some((i) => i.id === jsonId));
    assert.ok(lsItemsB.data.items.some((i) => i.id === binId));

    const getMdB = await runCli(binPath, profileB, ["get", mdId]);
    assert.equal(getMdB.ok, true);
    assert.equal(getMdB.data.title, "Live Sync Note");
    assert.ok(getMdB.data.content_inline.includes("Line 3: Appended on A"));

    const getRemoteB = await runCli(binPath, profileB, ["get", mdId, "--remote"]);
    assert.equal(getRemoteB.ok, true, `typica get --remote failed: ${getRemoteB.stderr}`);
    assert.equal(getRemoteB.data.id, mdId);

    const remoteSearchB = await runCli(binPath, profileB, ["search", "端到端", "--remote"]);
    assert.equal(remoteSearchB.ok, true, `typica search --remote failed: ${remoteSearchB.stderr}`);
    assert.ok(remoteSearchB.data.results.some((r) => r.item_id === mdId));

    const exportResB = await runCli(binPath, profileB, ["export", exportDir, "--format", "files"]);
    assert.equal(exportResB.ok, true, `typica export failed: ${exportResB.stderr}`);
    assert.equal(exportResB.data.unavailable_count, 0);
    assert.ok(exportResB.data.exported_count >= 3);
    const exportedPngName = exportResB.data.files.find((f) => f.endsWith(".png"));
    assert.ok(exportedPngName);
    assert.deepEqual(fs.readFileSync(path.join(exportDir, exportedPngName)), binBytes);

    const editMdB = await runCli(binPath, profileB, [
      "edit",
      mdId,
      "--append",
      "\nLine 4: Edited on B",
    ]);
    assert.equal(editMdB.ok, true);
    const pushOnlyB = await runCli(binPath, profileB, ["push"]);
    assert.equal(pushOnlyB.ok, true, `typica push (outbox) failed: ${pushOnlyB.stderr}`);
    assert.equal(pushOnlyB.data.pushed_acked, 1);

    const wsEventFromB = await wsA.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === mdId && m.seq > wsEventBin.seq
    );
    const pullBackA = await runCli(binPath, profileA, ["sync", "--pull-only"]);
    assert.equal(pullBackA.ok, true);
    assert.ok(pullBackA.data.last_synced_seq >= wsEventFromB.seq);
    const getMdAfterB = await runCli(binPath, profileA, ["get", mdId]);
    assert.equal(getMdAfterB.ok, true);
    assert.ok(getMdAfterB.data.content_inline.includes("Line 4: Edited on B"));

    const shareCreate = await runCli(binPath, profileA, [
      "share",
      "create",
      mdId,
      "--slug",
      "e2e-live-share",
      "--allow-download",
    ]);
    assert.equal(shareCreate.ok, true, `typica share create failed: ${shareCreate.stderr}`);
    assert.equal(shareCreate.data.slug, "e2e-live-share");

    const shareLs = await runCli(binPath, profileA, ["share", "ls", "--item", mdId]);
    assert.equal(shareLs.ok, true);
    assert.ok(shareLs.data.shares.some((s) => s.slug === "e2e-live-share"));

    const shareGet = await runCli(binPath, profileA, ["share", "get", "e2e-live-share"]);
    assert.equal(shareGet.ok, true, `typica share get failed: ${shareGet.stderr}`);
    assert.equal(shareGet.data.item.id, mdId);

    const shareRevoke = await runCli(binPath, profileA, ["share", "revoke", "e2e-live-share"]);
    assert.equal(shareRevoke.ok, true);

    const shareGetRevoked = await runCli(binPath, profileA, ["share", "get", "e2e-live-share"]);
    assert.equal(shareGetRevoked.ok, false);

    const mcpInit = await mcpHttpRpc(baseUrl, scopedMcpToken, "initialize", {
      protocolVersion: schema.protocolVersion,
      capabilities: {},
      clientInfo: { name: "e2e-http-mcp", version: "1.0.0" },
    });
    assert.equal(mcpInit.status, 200);
    const mcpSessionId = mcpInit.headers.get("Mcp-Session-Id");
    assert.ok(mcpSessionId);

    const mcpTools = await mcpHttpRpc(baseUrl, scopedMcpToken, "tools/list", {}, { sessionId: mcpSessionId });
    assert.equal(mcpTools.status, 200);
    assert.deepEqual(
      mcpTools.data.result.tools.map((t) => t.name),
      schema.tools.map((t) => t.name)
    );

    const mcpCreate = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      {
        name: "create_item",
        arguments: {
          folder_id: notesFolderId,
          kind: "markdown",
          title: "HTTP MCP Created",
          content_inline: `Created over live HTTP MCP [[${mdId}]]`,
          tags: ["http-mcp"],
        },
      },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpCreate.status, 200);
    assert.equal(mcpCreate.data.result.isError, false);
    const mcpCreatedItem = JSON.parse(mcpCreate.data.result.content[0].text);

    const mcpResList = await mcpHttpRpc(baseUrl, scopedMcpToken, "resources/list", {}, { sessionId: mcpSessionId });
    assert.equal(mcpResList.status, 200);
    assert.equal(mcpResList.data.result.resources[0].uri, "typica://recent");

    const mcpTplList = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "resources/templates/list",
      {},
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpTplList.status, 200);
    assert.equal(mcpTplList.data.result.resourceTemplates.length, 2);

    const mcpReadItemRes = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "resources/read",
      { uri: `typica://items/${mcpCreatedItem.id}` },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpReadItemRes.status, 200);
    assert.equal(mcpReadItemRes.data.result.contents[0].mimeType, "application/json");
    assert.equal(
      JSON.parse(mcpReadItemRes.data.result.contents[0].text).title,
      "HTTP MCP Created"
    );

    const mcpReadFolderRes = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "resources/read",
      { uri: `typica://folders/${notesFolderId}` },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpReadFolderRes.status, 200);
    assert.ok(
      JSON.parse(mcpReadFolderRes.data.result.contents[0].text).items.some(
        (i) => i.id === mcpCreatedItem.id
      )
    );

    const mcpGet = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "get_item", arguments: { id: mcpCreatedItem.id, offset: 0, limit: 16384 } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpGet.status, 200);
    assert.equal(JSON.parse(mcpGet.data.result.content[0].text).title, "HTTP MCP Created");

    const mcpSlice = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "read_item_slice", arguments: { id: mcpCreatedItem.id, mode: "lines", start_line: 1, end_line: 1 } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpSlice.status, 200);
    assert.ok(JSON.parse(mcpSlice.data.result.content[0].text).text.includes("Created over live HTTP MCP"));

    const mcpSearch = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "search_items", arguments: { query: "HTTP MCP Created", mode: "keyword" } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpSearch.status, 200);
    assert.ok(
      JSON.parse(mcpSearch.data.result.content[0].text).results.some((r) => r.item_id === mcpCreatedItem.id)
    );

    const mcpListItems = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "list_items", arguments: { folder_id: notesFolderId, tag: "http-mcp" } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpListItems.status, 200);
    assert.ok(
      JSON.parse(mcpListItems.data.result.content[0].text).items.some((i) => i.id === mcpCreatedItem.id)
    );

    const mcpListFolders = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "list_folders", arguments: {} },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpListFolders.status, 200);
    const listedFolders = JSON.parse(mcpListFolders.data.result.content[0].text).folders;
    assert.ok(listedFolders.some((f) => f.id === notesFolderId));
    assert.equal(listedFolders.some((f) => f.id === vaultFolderId), false);

    const mcpListTags = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "list_tags", arguments: { q: "http" } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpListTags.status, 200);
    assert.ok(JSON.parse(mcpListTags.data.result.content[0].text).tags.some((t) => t.name === "http-mcp"));

    const mcpBacklinks = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "get_backlinks", arguments: { id: mdId } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpBacklinks.status, 200);
    assert.ok(
      JSON.parse(mcpBacklinks.data.result.content[0].text).backlinks.some(
        (b) => b.item.id === mcpCreatedItem.id
      )
    );

    const mcpUpdate = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      {
        name: "update_item",
        arguments: {
          id: mcpCreatedItem.id,
          base_revision: 1,
          mode: "append",
          content: "\nAppended via live HTTP MCP",
        },
      },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpUpdate.status, 200);
    assert.equal(JSON.parse(mcpUpdate.data.result.content[0].text).revision, 2);

    const mcpRevs = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "list_revisions", arguments: { id: mcpCreatedItem.id, limit: 10 } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpRevs.status, 200);
    assert.equal(JSON.parse(mcpRevs.data.result.content[0].text).revisions.length, 2);

    const mcpRestore = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "restore_revision", arguments: { id: mcpCreatedItem.id, revision: 1, base_revision: 2 } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpRestore.status, 200);
    assert.equal(JSON.parse(mcpRestore.data.result.content[0].text).revision, 3);

    const mcpCrossFolderDeny = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      {
        name: "create_item",
        arguments: { folder_id: vaultFolderId, kind: "markdown", title: "Out of scope", content_inline: "x" },
      },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpCrossFolderDeny.data.error?.code, -32003);

    const mcpTempCreate = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "create_item", arguments: { folder_id: notesFolderId, kind: "plaintext", title: "Temp Delete" } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpTempCreate.status, 200);
    const tempDeleteId = JSON.parse(mcpTempCreate.data.result.content[0].text).id;

    const mcpPermDeleteReject = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "delete_item", arguments: { id: tempDeleteId, permanent: true } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpPermDeleteReject.data.error?.code, -32602);

    const mcpSoftDelete = await mcpHttpRpc(
      baseUrl,
      scopedMcpToken,
      "tools/call",
      { name: "delete_item", arguments: { id: tempDeleteId } },
      { sessionId: mcpSessionId }
    );
    assert.equal(mcpSoftDelete.status, 200);
    assert.equal(JSON.parse(mcpSoftDelete.data.result.content[0].text).permanent, false);

    await wsA.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === mcpCreatedItem.id && m.op === "upsert"
    );
    const pullMcpItem = await runCli(binPath, profileA, ["sync", "--pull-only"]);
    assert.equal(pullMcpItem.ok, true);

    const stdioClientA = new StdioMcpClient(binPath, profileA);
    openCleanups.push(() => stdioClientA.close());
    await stdioClientA.request("initialize", {});
    const stdioGet = await stdioClientA.callTool("get_item", { id: mcpCreatedItem.id });
    assert.equal(stdioGet.isError, false, "stdio MCP must read item synced from live HTTP MCP");
    assert.equal(stdioGet.parsed.title, "HTTP MCP Created");
    await stdioClientA.close();

    const vaultSetupA = await runCli(binPath, profileA, [
      "auth",
      "vault-setup",
      "--passphrase",
      VAULT_PASSPHRASE,
      "--interactive-kdf",
      "--sync-remote",
    ]);
    assert.equal(vaultSetupA.ok, true, `vault-setup failed: ${vaultSetupA.stderr}`);

    const vaultSyncForbiddenB = await runCli(binPath, profileB, ["auth", "vault-sync"]);
    assert.equal(
      vaultSyncForbiddenB.ok,
      false,
      "Non-owner PAT without owner scope must be denied access to /v1/auth/vault/params"
    );

    const ownerLoginB = await runCli(binPath, profileB, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(ownerLoginB.ok, true, `Profile B owner re-login failed: ${ownerLoginB.stderr}`);

    const vaultSyncB = await runCli(binPath, profileB, ["auth", "vault-sync"]);
    assert.equal(vaultSyncB.ok, true, `vault-sync failed: ${vaultSyncB.stderr}`);
    assert.equal(vaultSyncB.data.configured, true);

    const vaultSecretTitle = "VaultConfidentialTitle";
    const vaultSecretBody = "UltraSecretVaultCiphertextPhrase991";
    const newVaultA = await runCli(binPath, profileA, [
      "new",
      vaultSecretTitle,
      "--folder",
      vaultFolderId,
      "--content",
      vaultSecretBody,
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(newVaultA.ok, true, `creating vault item failed: ${newVaultA.stderr}`);
    const vaultItemId = newVaultA.data.id;
    assert.equal(newVaultA.data.encryption_mode, "e2ee_v1");
    assert.equal(newVaultA.data.title, "[Encrypted]");

    const syncVaultA = await runCli(binPath, profileA, ["sync"]);
    assert.equal(syncVaultA.ok, true);

    assert.equal(
      wsScoped.messages.some((m) => m.entity_id === vaultItemId),
      false,
      "Folder-scoped WebSocket must not receive out-of-scope vault events"
    );

    const workerVaultItem = await httpJson(baseUrl, `/v1/items/${vaultItemId}`, {
      token: loginA.data.token,
    });
    assert.equal(workerVaultItem.status, 200);
    assert.equal(workerVaultItem.data.encryption_mode, "e2ee_v1");
    assert.equal(workerVaultItem.data.title, "[Encrypted]");
    assert.equal(workerVaultItem.data.content_inline.includes(vaultSecretBody), false);
    assert.equal(workerVaultItem.data.content_inline.includes(vaultSecretTitle), false);

    const workerSearch = await httpJson(baseUrl, "/v1/search", {
      method: "POST",
      token: loginA.data.token,
      body: { query: vaultSecretBody },
    });
    assert.equal(workerSearch.status, 200);
    assert.equal(workerSearch.data.results.length, 0);

    const cliRemoteSearch = await runCli(binPath, profileA, ["search", vaultSecretBody, "--remote"]);
    assert.equal(cliRemoteSearch.ok, true);
    assert.equal(cliRemoteSearch.data.results.length, 0);

    const mcpVaultSearch = await mcpHttpRpc(baseUrl, fullMcpToken, "tools/call", {
      name: "search_items",
      arguments: { query: vaultSecretBody },
    });
    assert.equal(JSON.parse(mcpVaultSearch.data.result.content[0].text).results.length, 0);

    const mcpVaultList = await mcpHttpRpc(baseUrl, fullMcpToken, "tools/call", {
      name: "list_items",
      arguments: {},
    });
    assert.equal(
      JSON.parse(mcpVaultList.data.result.content[0].text).items.some((i) => i.id === vaultItemId),
      false
    );

    const mcpVaultGet = await mcpHttpRpc(baseUrl, fullMcpToken, "tools/call", {
      name: "get_item",
      arguments: { id: vaultItemId },
    });
    assert.equal(mcpVaultGet.data.result.isError, true);

    const mcpVaultResource = await mcpHttpRpc(baseUrl, fullMcpToken, "resources/read", {
      uri: `typica://items/${vaultItemId}`,
    });
    assert.ok(mcpVaultResource.data.error);

    const mcpVaultRecent = await mcpHttpRpc(baseUrl, fullMcpToken, "resources/read", {
      uri: "typica://recent",
    });
    assert.equal(mcpVaultRecent.status, 200);
    assert.equal(
      JSON.parse(mcpVaultRecent.data.result.contents[0].text).items.some((i) => i.id === vaultItemId),
      false
    );

    const mcpVaultFolderRes = await mcpHttpRpc(baseUrl, fullMcpToken, "resources/read", {
      uri: `typica://folders/${vaultFolderId}`,
    });
    assert.equal(mcpVaultFolderRes.status, 200);
    assert.equal(
      JSON.parse(mcpVaultFolderRes.data.result.contents[0].text).items.some((i) => i.id === vaultItemId),
      false
    );

    const mcpCreateInVault = await mcpHttpRpc(baseUrl, fullMcpToken, "tools/call", {
      name: "create_item",
      arguments: {
        folder_id: vaultFolderId,
        kind: "markdown",
        title: "Blocked Vault Write",
        content_inline: "must fail",
      },
    });
    assert.equal(mcpCreateInVault.data.result.isError, true);

    const pullVaultB = await runCli(binPath, profileB, ["sync", "--pull-only"]);
    assert.equal(pullVaultB.ok, true);

    const lockedGetB = await runCli(binPath, profileB, ["get", vaultItemId]);
    assert.equal(lockedGetB.ok, false, "Reading E2EE item without unlock must fail");

    const unlockedGetB = await runCli(binPath, profileB, [
      "get",
      vaultItemId,
      "--unlock-vault",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(unlockedGetB.ok, true, `Decrypting vault item on profile B failed: ${unlockedGetB.stderr}`);
    assert.equal(unlockedGetB.data.title, vaultSecretTitle);
    assert.equal(unlockedGetB.data.content_inline, vaultSecretBody);

    const lockedStdioB = new StdioMcpClient(binPath, profileB);
    openCleanups.push(() => lockedStdioB.close());
    await lockedStdioB.request("initialize", {});
    const stdioLockedGet = await lockedStdioB.callTool("get_item", { id: vaultItemId });
    assert.equal(stdioLockedGet.isError, true);
    const stdioLockedSearch = await lockedStdioB.callTool("search_items", { query: vaultSecretBody });
    assert.equal(stdioLockedSearch.parsed.results.length, 0);
    await lockedStdioB.close();

    const unlockedStdioB = new StdioMcpClient(binPath, profileB, [
      "--unlock-vault",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    openCleanups.push(() => unlockedStdioB.close());
    await unlockedStdioB.request("initialize", {});
    const stdioUnlockedGet = await unlockedStdioB.callTool("get_item", { id: vaultItemId });
    assert.equal(stdioUnlockedGet.isError, false);
    assert.equal(stdioUnlockedGet.parsed.title, vaultSecretTitle);
    assert.equal(stdioUnlockedGet.parsed.content_inline, vaultSecretBody);
    const stdioUnlockedSearch = await unlockedStdioB.callTool("search_items", {
      query: vaultSecretBody,
    });
    assert.equal(stdioUnlockedSearch.parsed.results.length, 1);
    assert.equal(stdioUnlockedSearch.parsed.results[0].item_id, vaultItemId);
    await unlockedStdioB.close();

    const shareVaultRes = await runCli(binPath, profileA, ["share", "create", vaultItemId]);
    assert.equal(shareVaultRes.ok, false, "Sharing E2EE vault item must be rejected");
  } finally {
    for (const cleanup of openCleanups) {
      try {
        await cleanup();
      } catch {}
    }
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("Live E2E multi-profile conflict copy preservation and encrypted conflict copy decryption on vault unlock", async () => {
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-conflict-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileA = path.join(tmpRoot, "profile-a");
  const profileB = path.join(tmpRoot, "profile-b");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileA, { recursive: true });
  fs.mkdirSync(profileB, { recursive: true });

  let server = null;
  const openCleanups = [];

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;

    const setupRes = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: { username: "owner", password: OWNER_PASSWORD, device_name: "Conflict Setup" },
    });
    assert.equal(setupRes.status, 201);

    const loginA = await runCli(binPath, profileA, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginA.ok, true, `Profile A login failed: ${loginA.stderr}`);

    const loginB = await runCli(binPath, profileB, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginB.ok, true, `Profile B login failed: ${loginB.stderr}`);

    const notesFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: loginA.data.token,
      body: { name: "Conflict Notes", is_vault: false },
    });
    assert.equal(notesFolderRes.status, 201);
    const notesFolderId = notesFolderRes.data.id;

    const vaultFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: loginA.data.token,
      body: { name: "Conflict Vault", is_vault: true },
    });
    assert.equal(vaultFolderRes.status, 201);
    const vaultFolderId = vaultFolderRes.data.id;

    const vaultSetupA = await runCli(binPath, profileA, [
      "auth",
      "vault-setup",
      "--passphrase",
      VAULT_PASSPHRASE,
      "--interactive-kdf",
      "--sync-remote",
    ]);
    assert.equal(vaultSetupA.ok, true, `vault-setup A failed: ${vaultSetupA.stderr}`);

    const vaultSyncB = await runCli(binPath, profileB, ["auth", "vault-sync"]);
    assert.equal(vaultSyncB.ok, true, `vault-sync B failed: ${vaultSyncB.stderr}`);

    assert.equal((await runCli(binPath, profileA, ["sync", "--pull-only"])).ok, true);
    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);

    const wsA = await connectSyncWs(baseUrl, loginA.data.token);
    openCleanups.push(() => wsA.close());
    const wsB = await connectSyncWs(baseUrl, loginB.data.token);
    openCleanups.push(() => wsB.close());

    const plainTitle = "Shared Conflict Doc";
    const newPlainA = await runCli(binPath, profileA, [
      "new",
      plainTitle,
      "--folder",
      notesFolderId,
      "--content",
      "Base line 1",
    ]);
    assert.equal(newPlainA.ok, true, `new plain A failed: ${newPlainA.stderr}`);
    const plainId = newPlainA.data.id;

    const syncInitPlainA = await runCli(binPath, profileA, ["sync"]);
    assert.equal(syncInitPlainA.ok, true);
    assert.equal(syncInitPlainA.data.pushed_acked, 1);

    const wsPlainInitB = await wsB.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === plainId && m.op === "upsert"
    );
    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);

    assert.equal(
      (
        await runCli(binPath, profileA, [
          "edit",
          plainId,
          "--append",
          "\nWinner edit from Profile A",
        ])
      ).ok,
      true
    );
    assert.equal(
      (
        await runCli(binPath, profileB, [
          "edit",
          plainId,
          "--append",
          "\nConflicting edit from Profile B",
        ])
      ).ok,
      true
    );

    const syncWinA = await runCli(binPath, profileA, ["sync"]);
    assert.equal(syncWinA.ok, true);
    assert.equal(syncWinA.data.pushed_acked, 1);
    const wsPlainWinB = await wsB.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === plainId && m.seq > wsPlainInitB.seq
    );

    const syncConflictB = await runCli(binPath, profileB, ["sync"]);
    assert.equal(syncConflictB.ok, true, `syncConflictB failed: ${syncConflictB.stderr}`);
    assert.equal(syncConflictB.data.pushed_acked, 0);
    assert.equal(syncConflictB.data.pushed_conflicts, 1);
    assert.equal(syncConflictB.data.outbox_pending, 0);
    assert.equal(syncConflictB.data.conflict_item_ids.length, 1);
    const plainConflictId = syncConflictB.data.conflict_item_ids[0];
    assert.notEqual(plainConflictId, plainId);

    await wsA.waitForMessage(
      (m) =>
        m.entity_type === "item" &&
        m.entity_id === plainConflictId &&
        m.op === "upsert" &&
        m.seq > wsPlainWinB.seq
    );
    assert.equal((await runCli(binPath, profileA, ["sync", "--pull-only"])).ok, true);

    const getWinA = await runCli(binPath, profileA, ["get", plainId]);
    const getWinB = await runCli(binPath, profileB, ["get", plainId]);
    assert.equal(getWinA.ok, true);
    assert.equal(getWinB.ok, true);
    assert.ok(getWinA.data.content_inline.includes("Winner edit from Profile A"));
    assert.ok(getWinB.data.content_inline.includes("Winner edit from Profile A"));
    assert.equal(getWinB.data.content_inline.includes("Conflicting edit from Profile B"), false);

    const getConfA = await runCli(binPath, profileA, ["get", plainConflictId]);
    const getConfB = await runCli(binPath, profileB, ["get", plainConflictId]);
    assert.equal(getConfA.ok, true);
    assert.equal(getConfB.ok, true);
    assert.match(getConfA.data.title, /^Shared Conflict Doc \(Conflict \d{4}-\d{2}-\d{2} \d{2}:\d{2}\)$/);
    assert.equal(getConfA.data.title, getConfB.data.title);
    assert.ok(getConfA.data.content_inline.includes("Conflicting edit from Profile B"));
    assert.ok(getConfB.data.content_inline.includes("Conflicting edit from Profile B"));

    const serverPlainConfRevs = await httpJson(baseUrl, `/v1/items/${plainConflictId}/revisions`, {
      token: loginA.data.token,
    });
    assert.equal(serverPlainConfRevs.status, 200);
    assert.equal(serverPlainConfRevs.data.revisions[0].actor, "conflict_backup");

    const vaultTitle = "Vault Conflict Memo";
    const vaultBaseBody = "Vault Base Secret Alpha";
    const newVaultA = await runCli(binPath, profileA, [
      "new",
      vaultTitle,
      "--folder",
      vaultFolderId,
      "--content",
      vaultBaseBody,
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(newVaultA.ok, true, `newVaultA failed: ${newVaultA.stderr}`);
    const vaultId = newVaultA.data.id;

    const syncVaultInitA = await runCli(binPath, profileA, ["sync"]);
    assert.equal(syncVaultInitA.ok, true);
    assert.equal(syncVaultInitA.data.pushed_acked, 1);

    const wsVaultInitB = await wsB.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === vaultId && m.op === "upsert"
    );
    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);

    const vaultWinnerLine = "VaultWinnerSecretTokenA111";
    const vaultConflictLine = "VaultConflictSecretTokenB222";
    assert.equal(
      (
        await runCli(binPath, profileA, [
          "edit",
          vaultId,
          "--append",
          `\n${vaultWinnerLine}`,
          "--vault-passphrase",
          VAULT_PASSPHRASE,
        ])
      ).ok,
      true
    );
    assert.equal(
      (
        await runCli(binPath, profileB, [
          "edit",
          vaultId,
          "--append",
          `\n${vaultConflictLine}`,
          "--vault-passphrase",
          VAULT_PASSPHRASE,
        ])
      ).ok,
      true
    );

    const syncVaultWinA = await runCli(binPath, profileA, ["sync"]);
    assert.equal(syncVaultWinA.ok, true);
    assert.equal(syncVaultWinA.data.pushed_acked, 1);
    const wsVaultWinB = await wsB.waitForMessage(
      (m) => m.entity_type === "item" && m.entity_id === vaultId && m.seq > wsVaultInitB.seq
    );

    const syncVaultConflictB = await runCli(binPath, profileB, ["sync"]);
    assert.equal(syncVaultConflictB.ok, true, `syncVaultConflictB failed: ${syncVaultConflictB.stderr}`);
    assert.equal(syncVaultConflictB.data.pushed_acked, 0);
    assert.equal(syncVaultConflictB.data.pushed_conflicts, 1);
    assert.equal(syncVaultConflictB.data.outbox_pending, 0);
    assert.equal(syncVaultConflictB.data.conflict_item_ids.length, 1);
    const vaultConflictId = syncVaultConflictB.data.conflict_item_ids[0];
    assert.notEqual(vaultConflictId, vaultId);

    await wsA.waitForMessage(
      (m) =>
        m.entity_type === "item" &&
        m.entity_id === vaultConflictId &&
        m.op === "upsert" &&
        m.seq > wsVaultWinB.seq
    );
    assert.equal((await runCli(binPath, profileA, ["sync", "--pull-only"])).ok, true);

    const serverVaultConf = await httpJson(baseUrl, `/v1/items/${vaultConflictId}`, {
      token: loginA.data.token,
    });
    assert.equal(serverVaultConf.status, 200);
    assert.equal(serverVaultConf.data.encryption_mode, "e2ee_v1");
    assert.equal(serverVaultConf.data.title, "[Encrypted]");
    assert.equal(serverVaultConf.data.metadata.conflict_of, vaultId);
    assert.equal(serverVaultConf.data.encryption_meta.source_item_id, vaultId);
    assert.equal(JSON.stringify(serverVaultConf.data).includes(vaultConflictLine), false);
    assert.equal(JSON.stringify(serverVaultConf.data).includes(vaultTitle), false);

    const serverVaultSearch = await httpJson(baseUrl, "/v1/search", {
      method: "POST",
      token: loginA.data.token,
      body: { query: vaultConflictLine },
    });
    assert.equal(serverVaultSearch.status, 200);
    assert.equal(serverVaultSearch.data.results.length, 0);

    assert.equal((await runCli(binPath, profileB, ["get", vaultConflictId])).ok, false);
    assert.equal((await runCli(binPath, profileA, ["get", vaultConflictId])).ok, false);

    const unlockedConfB = await runCli(binPath, profileB, [
      "get",
      vaultConflictId,
      "--unlock-vault",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(unlockedConfB.ok, true, `Profile B conflict decrypt failed: ${unlockedConfB.stderr}`);
    assert.equal(unlockedConfB.data.title, vaultTitle);
    assert.ok(unlockedConfB.data.content_inline.includes(vaultConflictLine));
    assert.equal(unlockedConfB.data.content_inline.includes(vaultWinnerLine), false);

    const unlockedConfA = await runCli(binPath, profileA, [
      "get",
      vaultConflictId,
      "--unlock-vault",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(unlockedConfA.ok, true, `Profile A conflict decrypt failed: ${unlockedConfA.stderr}`);
    assert.equal(unlockedConfA.data.title, vaultTitle);
    assert.ok(unlockedConfA.data.content_inline.includes(vaultConflictLine));

    const unlockedWinB = await runCli(binPath, profileB, [
      "get",
      vaultId,
      "--unlock-vault",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(unlockedWinB.ok, true);
    assert.ok(unlockedWinB.data.content_inline.includes(vaultWinnerLine));

    const stdioB = new StdioMcpClient(binPath, profileB, [
      "--unlock-vault",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    openCleanups.push(() => stdioB.close());
    await stdioB.request("initialize", {});
    const stdioConfGet = await stdioB.callTool("get_item", { id: vaultConflictId });
    assert.equal(stdioConfGet.isError, false);
    assert.equal(stdioConfGet.parsed.title, vaultTitle);
    assert.ok(stdioConfGet.parsed.content_inline.includes(vaultConflictLine));
    const stdioConfSearch = await stdioB.callTool("search_items", { query: vaultConflictLine });
    assert.equal(stdioConfSearch.parsed.results.length, 1);
    assert.equal(stdioConfSearch.parsed.results[0].item_id, vaultConflictId);
    await stdioB.close();

    const rekeySyncA = await runCli(binPath, profileA, [
      "sync",
      "--unlock-vault",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(rekeySyncA.ok, true, `rekeySyncA failed: ${rekeySyncA.stderr}`);
    assert.equal(rekeySyncA.data.pushed_acked, 1);

    const serverRekeyedConf = await httpJson(baseUrl, `/v1/items/${vaultConflictId}`, {
      token: loginA.data.token,
    });
    assert.equal(serverRekeyedConf.status, 200);
    assert.equal(serverRekeyedConf.data.revision, 2);
    assert.equal(serverRekeyedConf.data.encryption_meta.source_item_id ?? null, null);
    assert.equal(serverRekeyedConf.data.metadata.conflict_of, vaultId);
    assert.equal(JSON.stringify(serverRekeyedConf.data).includes(vaultConflictLine), false);

    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);
    const unlockedAfterRekeyB = await runCli(binPath, profileB, [
      "get",
      vaultConflictId,
      "--unlock-vault",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(unlockedAfterRekeyB.ok, true);
    assert.equal(unlockedAfterRekeyB.data.title, vaultTitle);
    assert.ok(unlockedAfterRekeyB.data.content_inline.includes(vaultConflictLine));
  } finally {
    for (const cleanup of openCleanups) {
      try {
        await cleanup();
      } catch {}
    }
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("Live E2E E2EE Privacy Vault recovery key verification/export, live rotation, and fresh profile unlock with zero plaintext leakage", async () => {
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-vault-rotate-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileA = path.join(tmpRoot, "profile-a");
  const profileFresh = path.join(tmpRoot, "profile-fresh");
  const bundleDir = path.join(tmpRoot, "bundles");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileA, { recursive: true });
  fs.mkdirSync(profileFresh, { recursive: true });
  fs.mkdirSync(bundleDir, { recursive: true });

  const oldPassphrase = "vault-initial-passphrase-111";
  const newPassphrase = "vault-rotated-passphrase-222";
  let server = null;
  const openCleanups = [];

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;

    const setupRes = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: { username: "owner", password: OWNER_PASSWORD, device_name: "Vault Rotate Setup" },
    });
    assert.equal(setupRes.status, 201);

    const loginA = await runCli(binPath, profileA, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginA.ok, true, `Profile A login failed: ${loginA.stderr}`);

    const patNonOwnerRes = await runCli(binPath, profileA, [
      "auth",
      "tokens",
      "create",
      "--name",
      "non-owner-rotate-check",
      "--type",
      "pat",
      "--scope",
      "items:read",
      "--scope",
      "items:write",
    ]);
    assert.equal(patNonOwnerRes.ok, true);
    const nonOwnerPat = patNonOwnerRes.data.token;

    const vaultFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: loginA.data.token,
      body: { name: "Rotated Vault", is_vault: true },
    });
    assert.equal(vaultFolderRes.status, 201);
    const vaultFolderId = vaultFolderRes.data.id;
    assert.equal((await runCli(binPath, profileA, ["sync", "--pull-only"])).ok, true);

    const vaultSetupA = await runCli(binPath, profileA, [
      "auth",
      "vault-setup",
      "--passphrase",
      oldPassphrase,
      "--interactive-kdf",
      "--sync-remote",
    ]);
    assert.equal(vaultSetupA.ok, true, `vault-setup A failed: ${vaultSetupA.stderr}`);
    const oldMnemonic = vaultSetupA.data.recovery_key_mnemonic;
    const oldBase32 = vaultSetupA.data.recovery_key_base32;
    const oldSalt = vaultSetupA.data.vault_kdf_salt;
    const oldCheck = vaultSetupA.data.vault_key_check;
    assert.equal(oldMnemonic.trim().split(/\s+/).length, 24);
    assert.ok(oldBase32.length > 0);
    assert.ok(vaultSetupA.data.wrapped_vmk_by_recovery);

    const verifyMnemonic = await runCli(binPath, profileA, [
      "auth",
      "vault-verify-recovery",
      "--recovery-key",
      oldMnemonic,
    ]);
    assert.equal(verifyMnemonic.ok, true, `verify mnemonic failed: ${verifyMnemonic.stderr}`);
    assert.equal(verifyMnemonic.data.valid, true);
    assert.equal(verifyMnemonic.data.format, "mnemonic");

    const verifyBase32 = await runCli(binPath, profileA, [
      "auth",
      "vault-verify-recovery",
      "--recovery-key",
      oldBase32,
    ]);
    assert.equal(verifyBase32.ok, true);
    assert.equal(verifyBase32.data.valid, true);
    assert.equal(verifyBase32.data.format, "base32");

    const wrongVerify = await runCli(binPath, profileA, [
      "auth",
      "vault-verify-recovery",
      "--recovery-key",
      "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    ]);
    assert.equal(wrongVerify.ok, true);
    assert.equal(wrongVerify.data.valid, false);

    const initialExportPath = path.join(bundleDir, "initial-recovery.json");
    const exportInitial = await runCli(binPath, profileA, [
      "auth",
      "vault-recovery-export",
      "--out",
      initialExportPath,
    ]);
    assert.equal(exportInitial.ok, true, `vault-recovery-export failed: ${exportInitial.stderr}`);
    const initialBundleRaw = fs.readFileSync(initialExportPath, "utf8");
    const initialBundle = JSON.parse(initialBundleRaw);
    assert.equal(initialBundle.vault_kdf_salt, oldSalt);
    assert.equal(initialBundle.vault_key_check, oldCheck);
    assert.ok(initialBundle.wrapped_vmk_by_recovery.startsWith("v1."));
    assert.equal(initialBundleRaw.includes(oldPassphrase), false);
    assert.equal(initialBundleRaw.includes(oldMnemonic), false);
    assert.equal(initialBundleRaw.includes(oldBase32), false);

    const secretTitle1 = "VaultSecretRotateTitleOne";
    const secretBody1Rev1 = "VaultSecretRotateBodyRev1Alpha";
    const secretBody1Rev2 = "VaultSecretRotateBodyRev2Beta";
    const secretTitle2 = "VaultSecretRotateTitleTwo";
    const secretBody2 = "VaultSecretRotateBodyGamma";

    const newItem1 = await runCli(binPath, profileA, [
      "new",
      secretTitle1,
      "--folder",
      vaultFolderId,
      "--content",
      secretBody1Rev1,
      "--vault-passphrase",
      oldPassphrase,
    ]);
    assert.equal(newItem1.ok, true);
    const item1Id = newItem1.data.id;

    const editItem1 = await runCli(binPath, profileA, [
      "edit",
      item1Id,
      "--content",
      secretBody1Rev2,
      "--vault-passphrase",
      oldPassphrase,
    ]);
    assert.equal(editItem1.ok, true);

    const newItem2 = await runCli(binPath, profileA, [
      "new",
      secretTitle2,
      "--folder",
      vaultFolderId,
      "--content",
      secretBody2,
      "--vault-passphrase",
      oldPassphrase,
    ]);
    assert.equal(newItem2.ok, true);
    const item2Id = newItem2.data.id;

    assert.equal((await runCli(binPath, profileA, ["sync"])).ok, true);

    const preRotateRemoteItem1 = await httpJson(baseUrl, `/v1/items/${item1Id}`, {
      token: loginA.data.token,
    });
    assert.equal(preRotateRemoteItem1.status, 200);
    const preRotateWrappedDek1 = preRotateRemoteItem1.data.encryption_meta.wrapped_dek;

    const nonOwnerRotate = await runCli(binPath, profileA, [
      "--token",
      nonOwnerPat,
      "auth",
      "vault-rotate",
      "--recovery-key",
      oldMnemonic,
      "--new-passphrase",
      newPassphrase,
      "--interactive-kdf",
      "--sync-remote",
    ]);
    assert.equal(nonOwnerRotate.ok, false, "Non-owner PAT must be rejected by /v1/auth/vault/setup");

    const stillPreRotateGet = await runCli(binPath, profileA, [
      "get",
      item1Id,
      "--unlock-vault",
      "--vault-passphrase",
      oldPassphrase,
    ]);
    assert.equal(stillPreRotateGet.ok, true);

    const rotateRes = await runCli(binPath, profileA, [
      "auth",
      "vault-rotate",
      "--recovery-key",
      oldMnemonic,
      "--new-passphrase",
      newPassphrase,
      "--interactive-kdf",
      "--sync-remote",
    ]);
    assert.equal(rotateRes.ok, true, `vault-rotate failed: ${rotateRes.stderr}`);
    assert.equal(rotateRes.data.rotated, true);
    assert.equal(rotateRes.data.synced_remote, true);
    assert.ok(rotateRes.data.rekeyed_items >= 2);
    assert.ok(rotateRes.data.pushed_acked >= 2);
    const newMnemonic = rotateRes.data.recovery_key_mnemonic;
    const newBase32 = rotateRes.data.recovery_key_base32;
    const newSalt = rotateRes.data.vault_kdf_salt;
    const newCheck = rotateRes.data.vault_key_check;
    assert.notEqual(newSalt, oldSalt);
    assert.notEqual(newCheck, oldCheck);
    assert.notEqual(newMnemonic, oldMnemonic);
    assert.notEqual(newBase32, oldBase32);

    const oldVerifyAfterRotate = await runCli(binPath, profileA, [
      "auth",
      "vault-verify-recovery",
      "--recovery-key",
      oldMnemonic,
    ]);
    assert.equal(oldVerifyAfterRotate.ok, true);
    assert.equal(oldVerifyAfterRotate.data.valid, false);

    const newVerifyAfterRotate = await runCli(binPath, profileA, [
      "auth",
      "vault-verify-recovery",
      "--recovery-key",
      newBase32,
    ]);
    assert.equal(newVerifyAfterRotate.ok, true);
    assert.equal(newVerifyAfterRotate.data.valid, true);

    assert.equal(
      (
        await runCli(binPath, profileA, [
          "get",
          item1Id,
          "--unlock-vault",
          "--vault-passphrase",
          oldPassphrase,
        ])
      ).ok,
      false
    );
    const getAfterRotateA = await runCli(binPath, profileA, [
      "get",
      item1Id,
      "--unlock-vault",
      "--vault-passphrase",
      newPassphrase,
    ]);
    assert.equal(getAfterRotateA.ok, true);
    assert.equal(getAfterRotateA.data.title, secretTitle1);
    assert.equal(getAfterRotateA.data.content_inline, secretBody1Rev2);

    const rotatedExportPath = path.join(bundleDir, "rotated-recovery.json");
    assert.equal(
      (
        await runCli(binPath, profileA, [
          "auth",
          "vault-recovery-export",
          "--out",
          rotatedExportPath,
        ])
      ).ok,
      true
    );

    const loginFresh = await runCli(binPath, profileFresh, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginFresh.ok, true);

    const vaultSyncFresh = await runCli(binPath, profileFresh, ["auth", "vault-sync"]);
    assert.equal(vaultSyncFresh.ok, true, `vault-sync fresh failed: ${vaultSyncFresh.stderr}`);
    assert.equal(vaultSyncFresh.data.configured, true);
    assert.equal(vaultSyncFresh.data.vault_kdf_salt, newSalt);
    assert.equal(vaultSyncFresh.data.vault_key_check, newCheck);

    assert.equal((await runCli(binPath, profileFresh, ["sync", "--pull-only"])).ok, true);

    assert.equal(
      (
        await runCli(binPath, profileFresh, [
          "get",
          item1Id,
          "--unlock-vault",
          "--vault-passphrase",
          oldPassphrase,
        ])
      ).ok,
      false
    );
    const freshPassUnlock1 = await runCli(binPath, profileFresh, [
      "get",
      item1Id,
      "--unlock-vault",
      "--vault-passphrase",
      newPassphrase,
    ]);
    assert.equal(freshPassUnlock1.ok, true, `fresh profile unlock failed: ${freshPassUnlock1.stderr}`);
    assert.equal(freshPassUnlock1.data.title, secretTitle1);
    assert.equal(freshPassUnlock1.data.content_inline, secretBody1Rev2);

    const freshPassUnlock2 = await runCli(binPath, profileFresh, [
      "get",
      item2Id,
      "--unlock-vault",
      "--vault-passphrase",
      newPassphrase,
    ]);
    assert.equal(freshPassUnlock2.ok, true);
    assert.equal(freshPassUnlock2.data.title, secretTitle2);
    assert.equal(freshPassUnlock2.data.content_inline, secretBody2);

    const freshSearch = await runCli(binPath, profileFresh, [
      "search",
      secretBody1Rev2,
      "--unlock-vault",
      "--vault-passphrase",
      newPassphrase,
    ]);
    assert.equal(freshSearch.ok, true);
    assert.equal(freshSearch.data.results.length, 1);
    assert.equal(freshSearch.data.results[0].item_id, item1Id);

    const importFresh = await runCli(binPath, profileFresh, [
      "auth",
      "vault-recovery-import",
      "--file",
      rotatedExportPath,
    ]);
    assert.equal(importFresh.ok, true, `vault-recovery-import failed: ${importFresh.stderr}`);

    assert.equal(
      (
        await runCli(binPath, profileFresh, [
          "get",
          item2Id,
          "--unlock-vault",
          "--recovery-key",
          oldBase32,
        ])
      ).ok,
      false
    );

    const freshRecoveryUnlock = await runCli(binPath, profileFresh, [
      "get",
      item2Id,
      "--unlock-vault",
      "--recovery-key",
      newBase32,
    ]);
    assert.equal(freshRecoveryUnlock.ok, true, `fresh recovery unlock failed: ${freshRecoveryUnlock.stderr}`);
    assert.equal(freshRecoveryUnlock.data.title, secretTitle2);
    assert.equal(freshRecoveryUnlock.data.content_inline, secretBody2);

    const stdioFresh = new StdioMcpClient(binPath, profileFresh, [
      "--unlock-vault",
      "--recovery-key",
      newMnemonic,
    ]);
    openCleanups.push(() => stdioFresh.close());
    await stdioFresh.request("initialize", {});
    const stdioFreshGet = await stdioFresh.callTool("get_item", { id: item1Id });
    assert.equal(stdioFreshGet.isError, false);
    assert.equal(stdioFreshGet.parsed.title, secretTitle1);
    assert.equal(stdioFreshGet.parsed.content_inline, secretBody1Rev2);
    await stdioFresh.close();

    const restorePreRotateRevRes = await httpJson(
      baseUrl,
      `/v1/items/${item1Id}/restore/1`,
      {
        method: "POST",
        token: loginA.data.token,
        body: {},
      }
    );
    assert.equal(
      restorePreRotateRevRes.status,
      200,
      `restore pre-rotation revision failed: ${JSON.stringify(restorePreRotateRevRes.data)}`
    );
    assert.ok(restorePreRotateRevRes.data.revision >= 4);

    assert.equal((await runCli(binPath, profileFresh, ["sync", "--pull-only"])).ok, true);
    assert.equal(
      (
        await runCli(binPath, profileFresh, [
          "get",
          item1Id,
          "--unlock-vault",
          "--vault-passphrase",
          oldPassphrase,
        ])
      ).ok,
      false
    );
    const freshRestoredRev1Pass = await runCli(binPath, profileFresh, [
      "get",
      item1Id,
      "--unlock-vault",
      "--vault-passphrase",
      newPassphrase,
    ]);
    assert.equal(
      freshRestoredRev1Pass.ok,
      true,
      `decrypting restored pre-rotation revision with new passphrase failed: ${freshRestoredRev1Pass.stderr}`
    );
    assert.equal(freshRestoredRev1Pass.data.title, secretTitle1);
    assert.equal(freshRestoredRev1Pass.data.content_inline, secretBody1Rev1);

    const freshRestoredRev1Rec = await runCli(binPath, profileFresh, [
      "get",
      item1Id,
      "--unlock-vault",
      "--recovery-key",
      newBase32,
    ]);
    assert.equal(
      freshRestoredRev1Rec.ok,
      true,
      `decrypting restored pre-rotation revision with new recovery key failed: ${freshRestoredRev1Rec.stderr}`
    );
    assert.equal(freshRestoredRev1Rec.data.title, secretTitle1);
    assert.equal(freshRestoredRev1Rec.data.content_inline, secretBody1Rev1);

    const remoteItems = await httpJson(baseUrl, "/v1/items", { token: loginA.data.token });
    const remoteItem1 = await httpJson(baseUrl, `/v1/items/${item1Id}`, { token: loginA.data.token });
    const remoteItem1Revs = await httpJson(baseUrl, `/v1/items/${item1Id}/revisions`, {
      token: loginA.data.token,
    });
    const remoteDelta = await httpJson(baseUrl, "/v1/sync/delta?since_seq=0&limit=200", {
      token: loginA.data.token,
    });
    const remoteSearch = await httpJson(baseUrl, "/v1/search", {
      method: "POST",
      token: loginA.data.token,
      body: { query: secretBody1Rev2 },
    });
    const remoteVaultParams = await httpJson(baseUrl, "/v1/auth/vault/params", {
      token: loginA.data.token,
    });

    assert.equal(remoteItem1.status, 200);
    assert.notEqual(remoteItem1.data.encryption_meta.wrapped_dek, preRotateWrappedDek1);
    assert.equal(remoteSearch.status, 200);
    assert.equal(remoteSearch.data.results.length, 0);
    assert.equal(remoteVaultParams.data.vault_kdf_salt, newSalt);
    assert.equal(remoteVaultParams.data.vault_key_check, newCheck);

    const combinedRemotePayload = JSON.stringify({
      remoteItems: remoteItems.data,
      remoteItem1: remoteItem1.data,
      remoteItem1Revs: remoteItem1Revs.data,
      remoteDelta: remoteDelta.data,
      remoteVaultParams: remoteVaultParams.data,
    });
    for (const secret of [
      secretTitle1,
      secretBody1Rev1,
      secretBody1Rev2,
      secretTitle2,
      secretBody2,
      oldPassphrase,
      newPassphrase,
      oldMnemonic,
      oldBase32,
      newMnemonic,
      newBase32,
    ]) {
      assert.equal(
        combinedRemotePayload.includes(secret),
        false,
        `Plaintext or secret leaked into live D1/REST payload: ${secret}`
      );
    }
  } finally {
    for (const cleanup of openCleanups) {
      try {
        await cleanup();
      } catch {}
    }
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("Live E2E large/binary attachment push, R2 LRU cache eviction/clear, and SHA-256 verified re-fetch", async () => {
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-r2-cache-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileA = path.join(tmpRoot, "profile-a");
  const profileB = path.join(tmpRoot, "profile-b");
  const fixturesDir = path.join(tmpRoot, "fixtures");
  const exportDirA = path.join(tmpRoot, "export-a");
  const exportDirB = path.join(tmpRoot, "export-b");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileA, { recursive: true });
  fs.mkdirSync(profileB, { recursive: true });
  fs.mkdirSync(fixturesDir, { recursive: true });
  fs.mkdirSync(exportDirA, { recursive: true });
  fs.mkdirSync(exportDirB, { recursive: true });

  let server = null;

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;

    const setupRes = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: { username: "owner", password: OWNER_PASSWORD, device_name: "Blob E2E Setup" },
    });
    assert.equal(setupRes.status, 201);

    const loginA = await runCli(binPath, profileA, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginA.ok, true);

    const loginB = await runCli(binPath, profileB, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginB.ok, true);

    const mediaFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: loginA.data.token,
      body: { name: "Large Media", is_vault: false },
    });
    assert.equal(mediaFolderRes.status, 201);
    const mediaFolderId = mediaFolderRes.data.id;
    assert.equal((await runCli(binPath, profileA, ["sync", "--pull-only"])).ok, true);
    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);

    const largeBinSize = 320 * 1024;
    const largeBinBytes = Buffer.alloc(largeBinSize);
    for (let i = 0; i < largeBinSize; i += 1) {
      largeBinBytes[i] = (i * 31 + (i >> 8)) & 0xff;
    }
    const expectedBinSha = sha256Hex(largeBinBytes);
    const binPathFixture = path.join(fixturesDir, "large-dataset.bin");
    fs.writeFileSync(binPathFixture, largeBinBytes);

    const largeLines = [];
    for (let i = 1; i <= 4000; i += 1) {
      largeLines.push(`line-${String(i).padStart(4, "0")}: payload=${"x".repeat(56)}`);
    }
    const largeMdText = largeLines.join("\n");
    const largeMdBytes = Buffer.from(largeMdText, "utf8");
    assert.ok(largeMdBytes.length > 262144);
    const expectedMdSha = sha256Hex(largeMdBytes);
    const mdPathFixture = path.join(fixturesDir, "large-notes.md");
    fs.writeFileSync(mdPathFixture, largeMdBytes);

    const pushBinA = await runCli(binPath, profileA, [
      "push",
      binPathFixture,
      "--title",
      "Large Binary Blob",
      "--folder",
      mediaFolderId,
    ]);
    assert.equal(pushBinA.ok, true, `push large bin failed: ${pushBinA.stderr}`);
    const binItemId = pushBinA.data.id;
    assert.equal(pushBinA.data.content_inline, null);
    assert.equal(pushBinA.data.blob_sha256, expectedBinSha);
    assert.equal(pushBinA.data.byte_size, largeBinSize);

    const pushMdA = await runCli(binPath, profileA, [
      "push",
      mdPathFixture,
      "--title",
      "Large Markdown Blob",
      "--folder",
      mediaFolderId,
    ]);
    assert.equal(pushMdA.ok, true, `push large md failed: ${pushMdA.stderr}`);
    const mdItemId = pushMdA.data.id;
    assert.equal(pushMdA.data.content_inline, null);
    assert.equal(pushMdA.data.blob_sha256, expectedMdSha);
    assert.equal(pushMdA.data.byte_size, largeMdBytes.length);

    const syncA = await runCli(binPath, profileA, ["sync"]);
    assert.equal(syncA.ok, true);
    assert.equal(syncA.data.pushed_acked, 2);

    const rangeResp = await fetch(`${baseUrl}/v1/blobs/${expectedBinSha}`, {
      headers: {
        Authorization: `Bearer ${loginA.data.token}`,
        Range: "bytes=1024-2047",
      },
    });
    assert.equal(rangeResp.status, 206);
    assert.equal(rangeResp.headers.get("content-range"), `bytes 1024-2047/${largeBinSize}`);
    const rangeBuf = Buffer.from(await rangeResp.arrayBuffer());
    assert.deepEqual(rangeBuf, largeBinBytes.subarray(1024, 2048));

    const statsBeforeEvict = await runCli(binPath, profileA, ["cache", "stats"]);
    assert.equal(statsBeforeEvict.ok, true, `cache stats failed: ${statsBeforeEvict.stderr}`);
    assert.equal(statsBeforeEvict.data.entry_count, 2);
    assert.equal(statsBeforeEvict.data.total_bytes, largeBinSize + largeMdBytes.length);

    const oneBlobBudget = largeMdBytes.length + 1024;
    const evictRes = await runCli(binPath, profileA, [
      "cache",
      "evict",
      "--max-bytes",
      String(oneBlobBudget),
    ]);
    assert.equal(evictRes.ok, true, `cache evict failed: ${evictRes.stderr}`);
    assert.deepEqual(evictRes.data.evicted_sha256s, [expectedBinSha]);
    assert.equal(evictRes.data.evicted_bytes, largeBinSize);
    assert.equal(evictRes.data.remaining_bytes, largeMdBytes.length);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedBinSha)), false);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedMdSha)), true);

    const getBlobLines = await runCli(binPath, profileA, ["get", mdItemId, "--lines", "1-3"]);
    assert.equal(getBlobLines.ok, true, `get --lines on blob item failed: ${getBlobLines.stderr}`);
    assert.ok(getBlobLines.data.content.includes("line-0001:"));
    assert.ok(getBlobLines.data.content.includes("line-0003:"));

    const fetchedBinOut = path.join(tmpRoot, "refetched-single.bin");
    const getBinOut = await runCli(binPath, profileA, [
      "get",
      binItemId,
      "--output",
      fetchedBinOut,
    ]);
    assert.equal(getBinOut.ok, true, `get --output re-fetch failed: ${getBinOut.stderr}`);
    const singleRefetched = fs.readFileSync(fetchedBinOut);
    assert.equal(sha256Hex(singleRefetched), expectedBinSha);
    assert.deepEqual(singleRefetched, largeBinBytes);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedBinSha)), true);

    const pinMdRes = await runCli(binPath, profileA, ["cache", "pin", expectedMdSha]);
    assert.equal(pinMdRes.ok, true);
    assert.equal(pinMdRes.data.pinned, true);

    const syncEvictZero = await runCli(binPath, profileA, ["sync", "--blob-max-mb", "0"]);
    assert.equal(syncEvictZero.ok, true);
    assert.equal(syncEvictZero.data.cache_evicted_blobs, 1);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedBinSha)), false);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedMdSha)), true);

    const clearAllRes = await runCli(binPath, profileA, ["cache", "clear", "--all"]);
    assert.equal(clearAllRes.ok, true);
    const statsAfterClear = await runCli(binPath, profileA, ["cache", "stats"]);
    assert.equal(statsAfterClear.ok, true);
    assert.equal(statsAfterClear.data.entry_count, 0);
    assert.equal(statsAfterClear.data.total_bytes, 0);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedBinSha)), false);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedMdSha)), false);

    const exportA = await runCli(binPath, profileA, ["export", exportDirA, "--format", "files"]);
    assert.equal(exportA.ok, true, `exportA re-fetch failed: ${exportA.stderr}`);
    assert.equal(exportA.data.exported_count, 2);
    assert.equal(exportA.data.unavailable_count, 0);

    const binShort = binItemId.slice(0, 8);
    const mdShort = mdItemId.slice(0, 8);
    const exportedBinNameA = exportA.data.files.find((f) => f.startsWith(binShort));
    const exportedMdNameA = exportA.data.files.find((f) => f.startsWith(mdShort));
    assert.ok(exportedBinNameA);
    assert.ok(exportedMdNameA);
    const exportedBinBytesA = fs.readFileSync(path.join(exportDirA, exportedBinNameA));
    const exportedMdBytesA = fs.readFileSync(path.join(exportDirA, exportedMdNameA));
    assert.equal(sha256Hex(exportedBinBytesA), expectedBinSha);
    assert.equal(sha256Hex(exportedMdBytesA), expectedMdSha);
    assert.deepEqual(exportedBinBytesA, largeBinBytes);
    assert.deepEqual(exportedMdBytesA, largeMdBytes);

    const statsAfterRefetchA = await runCli(binPath, profileA, ["cache", "stats"]);
    assert.equal(statsAfterRefetchA.ok, true);
    assert.equal(statsAfterRefetchA.data.entry_count, 2);
    assert.equal(statsAfterRefetchA.data.total_bytes, largeBinSize + largeMdBytes.length);

    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);
    const statsBeforePullB = await runCli(binPath, profileB, ["cache", "stats"]);
    assert.equal(statsBeforePullB.data.entry_count, 0);

    const exportB = await runCli(binPath, profileB, ["export", exportDirB, "--format", "files"]);
    assert.equal(exportB.ok, true, `exportB re-fetch failed: ${exportB.stderr}`);
    assert.equal(exportB.data.exported_count, 2);
    assert.equal(exportB.data.unavailable_count, 0);
    const exportedBinNameB = exportB.data.files.find((f) => f.startsWith(binShort));
    const exportedMdNameB = exportB.data.files.find((f) => f.startsWith(mdShort));
    assert.equal(
      sha256Hex(fs.readFileSync(path.join(exportDirB, exportedBinNameB))),
      expectedBinSha
    );
    assert.equal(
      sha256Hex(fs.readFileSync(path.join(exportDirB, exportedMdNameB))),
      expectedMdSha
    );

    const localOnlySize = 1_500_000;
    const localOnlyBytes = Buffer.alloc(localOnlySize, 0x5c);
    const expectedLocalOnlySha = sha256Hex(localOnlyBytes);
    const localOnlyFixture = path.join(fixturesDir, "local-only-protected.bin");
    fs.writeFileSync(localOnlyFixture, localOnlyBytes);

    const pushLocalOnlyA = await runCli(binPath, profileA, [
      "push",
      localOnlyFixture,
      "--title",
      "Local Only Protected Blob",
      "--folder",
      mediaFolderId,
      "--local-only",
    ]);
    assert.equal(pushLocalOnlyA.ok, true, `push --local-only failed: ${pushLocalOnlyA.stderr}`);
    const localOnlyItemId = pushLocalOnlyA.data.id;
    assert.equal(pushLocalOnlyA.data.blob_sha256, expectedLocalOnlySha);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedLocalOnlySha)), true);

    const syncPullOnlyProtected = await runCli(binPath, profileA, [
      "sync",
      "--pull-only",
      "--blob-max-mb",
      "1",
    ]);
    assert.equal(
      syncPullOnlyProtected.ok,
      true,
      `sync --pull-only failed: ${syncPullOnlyProtected.stderr}`
    );
    assert.equal(syncPullOnlyProtected.data.cache_evicted_blobs, 2);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedBinSha)), false);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedMdSha)), false);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedLocalOnlySha)), true);

    const syncUploadAndEvict = await runCli(binPath, profileA, [
      "sync",
      "--blob-max-mb",
      "1",
    ]);
    assert.equal(
      syncUploadAndEvict.ok,
      true,
      `sync upload+evict failed: ${syncUploadAndEvict.stderr}`
    );
    assert.equal(syncUploadAndEvict.data.pushed_acked, 1);
    assert.equal(syncUploadAndEvict.data.outbox_pending, 0);
    assert.ok(syncUploadAndEvict.data.cache_evicted_blobs >= 1);
    assert.equal(fs.existsSync(blobCacheFilePath(profileA, expectedLocalOnlySha)), false);

    const refetchedLocalOnlyOut = path.join(tmpRoot, "refetched-local-only.bin");
    const getLocalOnlyRes = await runCli(binPath, profileA, [
      "get",
      localOnlyItemId,
      "--output",
      refetchedLocalOnlyOut,
    ]);
    assert.equal(getLocalOnlyRes.ok, true, `re-fetch local-only blob failed: ${getLocalOnlyRes.stderr}`);
    assert.equal(sha256Hex(fs.readFileSync(refetchedLocalOnlyOut)), expectedLocalOnlySha);
  } finally {
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

function startWatchCli(binPath, profileDir, extraArgs = []) {
  const fullArgs = [
    "--config-dir",
    path.join(profileDir, "config"),
    "--db",
    path.join(profileDir, "typica.db"),
    "--blobs-dir",
    path.join(profileDir, "blobs"),
    "--json",
    "sync",
    "--watch",
    ...extraArgs,
  ];
  const child = spawn(binPath, fullArgs, { stdio: ["ignore", "pipe", "pipe"] });
  let stdout = "";
  let stderr = "";
  const stderrEvents = [];
  const waiters = [];
  let closeInfo = null;
  const closePromise = new Promise((resolve) => {
    child.once("close", (code, signal) => {
      closeInfo = { code, signal };
      resolve(closeInfo);
    });
  });

  child.stdout.on("data", (chunk) => {
    stdout += chunk.toString("utf8");
  });

  const rl = readline.createInterface({ input: child.stderr });
  rl.on("line", (line) => {
    stderr += `${line}\n`;
    const trimmed = line.trim();
    if (!trimmed) {
      return;
    }
    try {
      const parsed = JSON.parse(trimmed);
      stderrEvents.push(parsed);
      while (waiters.length > 0) {
        waiters.shift()();
      }
    } catch {}
  });

  async function waitForStderrEvent(predicate, timeoutMs = 15_000) {
    const deadline = Date.now() + timeoutMs;
    while (true) {
      const found = stderrEvents.find(predicate);
      if (found) {
        return found;
      }
      if (closeInfo !== null) {
        throw new Error(
          `typica sync --watch exited prematurely (${closeInfo.code}/${closeInfo.signal}): stderr=${stderr} stdout=${stdout}`
        );
      }
      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw new Error(`Timed out waiting for watch stderr event; stderr=${stderr}`);
      }
      await Promise.race([
        new Promise((resolve) => waiters.push(resolve)),
        new Promise((resolve) => setTimeout(resolve, Math.min(remaining, 100))),
      ]);
    }
  }

  async function waitForExit(timeoutMs = 20_000) {
    const exitResult = await new Promise((resolve, reject) => {
      if (closeInfo !== null) {
        resolve(closeInfo);
        return;
      }
      const timer = setTimeout(() => {
        reject(new Error(`Timed out waiting for watch CLI exit; stderr=${stderr} stdout=${stdout}`));
      }, timeoutMs);
      closePromise.then((info) => {
        clearTimeout(timer);
        resolve(info);
      });
    });
    rl.close();
    const trimmed = stdout.trim();
    const data = trimmed.length > 0 ? JSON.parse(trimmed) : null;
    return {
      code: exitResult.code,
      signal: exitResult.signal,
      data,
      stdout,
      stderr,
      stderrEvents,
    };
  }

  async function kill() {
    rl.close();
    if (child.exitCode !== null || child.signalCode !== null) {
      return;
    }
    child.kill("SIGKILL");
    await new Promise((resolve) => child.once("exit", resolve));
  }

  return { child, waitForStderrEvent, waitForExit, kill };
}

test("Live E2E >20 MB multipart blob upload/commit/range-read and typica sync --watch live delta sync", async () => {
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-multipart-watch-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileA = path.join(tmpRoot, "profile-a");
  const profileB = path.join(tmpRoot, "profile-b");
  const fixturesDir = path.join(tmpRoot, "fixtures");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileA, { recursive: true });
  fs.mkdirSync(profileB, { recursive: true });
  fs.mkdirSync(fixturesDir, { recursive: true });

  let server = null;
  const openCleanups = [];

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;

    const setupRes = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: { username: "owner", password: OWNER_PASSWORD, device_name: "Multipart Watch Setup" },
    });
    assert.equal(setupRes.status, 201);

    const loginA = await runCli(binPath, profileA, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginA.ok, true);

    const loginB = await runCli(binPath, profileB, [
      "auth",
      "login",
      "--server",
      baseUrl,
      "--username",
      "owner",
      "--password",
      OWNER_PASSWORD,
    ]);
    assert.equal(loginB.ok, true);

    const folderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: loginA.data.token,
      body: { name: "Multipart Watch", is_vault: false },
    });
    assert.equal(folderRes.status, 201);
    const folderId = folderRes.data.id;

    assert.equal((await runCli(binPath, profileA, ["sync", "--pull-only"])).ok, true);
    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);

    const thresholdBytes = 20 * 1024 * 1024;
    const partSizeBytes = 5 * 1024 * 1024;
    const totalSize = thresholdBytes + 12_345;
    const largeBytes = Buffer.allocUnsafe(totalSize);
    for (let i = 0; i < totalSize; i += 1) {
      largeBytes[i] = (i * 31 + (i >> 8) + (i >> 16)) & 0xff;
    }
    const boundaryMarker = Buffer.from("MULTIPART_5MB_BOUNDARY_MARKER_OK");
    boundaryMarker.copy(largeBytes, partSizeBytes - 16);
    const expectedSha = sha256Hex(largeBytes);

    const videoFixture = path.join(fixturesDir, "multipart-sample.mp4");
    fs.writeFileSync(videoFixture, largeBytes);

    const pushVideoA = await runCli(binPath, profileA, [
      "push",
      videoFixture,
      "--title",
      "Multipart 20MB Video",
      "--folder",
      folderId,
    ]);
    assert.equal(pushVideoA.ok, true, `multipart push failed: ${pushVideoA.stderr}`);
    const videoItemId = pushVideoA.data.id;
    assert.equal(pushVideoA.data.kind, "video");
    assert.equal(pushVideoA.data.blob_sha256, expectedSha);
    assert.equal(pushVideoA.data.byte_size, totalSize);

    const syncVideoA = await runCli(binPath, profileA, ["sync"]);
    assert.equal(syncVideoA.ok, true, `sync after multipart push failed: ${syncVideoA.stderr}`);
    assert.equal(syncVideoA.data.pushed_acked, 1);
    assert.equal(syncVideoA.data.outbox_pending, 0);

    const boundaryStart = partSizeBytes - 16;
    const boundaryEnd = boundaryStart + boundaryMarker.length - 1;
    const boundaryRangeResp = await fetch(`${baseUrl}/v1/blobs/${expectedSha}`, {
      headers: {
        Authorization: `Bearer ${loginA.data.token}`,
        Range: `bytes=${boundaryStart}-${boundaryEnd}`,
      },
    });
    assert.equal(boundaryRangeResp.status, 206);
    assert.equal(
      boundaryRangeResp.headers.get("content-range"),
      `bytes ${boundaryStart}-${boundaryEnd}/${totalSize}`
    );
    const boundaryBuf = Buffer.from(await boundaryRangeResp.arrayBuffer());
    assert.deepEqual(boundaryBuf, boundaryMarker);

    const tailStart = totalSize - 64;
    const tailEnd = totalSize - 1;
    const tailRangeResp = await fetch(`${baseUrl}/v1/blobs/${expectedSha}`, {
      headers: {
        Authorization: `Bearer ${loginA.data.token}`,
        Range: `bytes=${tailStart}-${tailEnd}`,
      },
    });
    assert.equal(tailRangeResp.status, 206);
    assert.equal(
      tailRangeResp.headers.get("content-range"),
      `bytes ${tailStart}-${tailEnd}/${totalSize}`
    );
    const tailBuf = Buffer.from(await tailRangeResp.arrayBuffer());
    assert.deepEqual(tailBuf, largeBytes.subarray(tailStart, totalSize));

    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);
    const downloadedVideoOut = path.join(tmpRoot, "profile-b-multipart.mp4");
    const getVideoB = await runCli(binPath, profileB, [
      "get",
      videoItemId,
      "--output",
      downloadedVideoOut,
    ]);
    assert.equal(getVideoB.ok, true, `Profile B get multipart video failed: ${getVideoB.stderr}`);
    assert.equal(sha256Hex(fs.readFileSync(downloadedVideoOut)), expectedSha);

    const watcherB = startWatchCli(binPath, profileB, [
      "--pull-only",
      "--max-events",
      "1",
      "--watch-timeout-secs",
      "20",
    ]);
    openCleanups.push(() => watcherB.kill());

    await watcherB.waitForStderrEvent((ev) => ev.event === "connected");

    const liveNoteContent = "Delivered live via SyncHub WebSocket to typica sync --watch";
    const liveServerRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: loginA.data.token,
      body: {
        folder_id: folderId,
        kind: "markdown",
        title: "Live Watch Server Mutation",
        content_inline: liveNoteContent,
      },
    });
    assert.equal(liveServerRes.status, 201);
    const liveItemId = liveServerRes.data.id;

    const watchOutcome = await watcherB.waitForExit();
    assert.equal(watchOutcome.code, 0, `watch CLI failed: ${watchOutcome.stderr}`);
    assert.equal(watchOutcome.data.watched, true);
    assert.equal(watchOutcome.data.stop_reason, "max_events");
    assert.equal(watchOutcome.data.events_received, 1);
    assert.ok(watchOutcome.data.pulled_changes >= 1);
    assert.ok(
      watchOutcome.stderrEvents.some(
        (ev) => ev.event === "ws_event" && ev.entity_type === "item" && ev.entity_id === liveItemId
      )
    );

    const getWatchedItemB = await runCli(binPath, profileB, ["get", liveItemId]);
    assert.equal(getWatchedItemB.ok, true, `Profile B failed to read watched item: ${getWatchedItemB.stderr}`);
    assert.equal(getWatchedItemB.data.title, "Live Watch Server Mutation");
    assert.equal(getWatchedItemB.data.content_inline, liveNoteContent);

    const watchTimeoutRes = await runCli(binPath, profileB, [
      "sync",
      "--watch",
      "--pull-only",
      "--watch-timeout-secs",
      "1",
    ]);
    assert.equal(watchTimeoutRes.ok, true, `watch timeout run failed: ${watchTimeoutRes.stderr}`);
    assert.equal(watchTimeoutRes.data.watched, true);
    assert.equal(watchTimeoutRes.data.stop_reason, "timeout");
    assert.equal(watchTimeoutRes.data.events_received, 0);

    const watcherA = startWatchCli(binPath, profileA, ["--watch-timeout-secs", "20"]);
    openCleanups.push(() => watcherA.kill());
    await watcherA.waitForStderrEvent((ev) => ev.event === "connected");

    const postWatchBytes = Buffer.alloc(300 * 1024, 0x6d);
    const postWatchSha = sha256Hex(postWatchBytes);
    const postWatchFixture = path.join(fixturesDir, "post-watch-local-only.bin");
    fs.writeFileSync(postWatchFixture, postWatchBytes);

    const pushPostWatchA = await runCli(binPath, profileA, [
      "push",
      postWatchFixture,
      "--title",
      "Post-Watch External Blob",
      "--folder",
      folderId,
      "--local-only",
    ]);
    assert.equal(
      pushPostWatchA.ok,
      true,
      `post-watch push --local-only failed: ${pushPostWatchA.stderr}`
    );
    const postWatchItemId = pushPostWatchA.data.id;
    assert.equal(pushPostWatchA.data.blob_sha256, postWatchSha);

    const pushedEvent = await watcherA.waitForStderrEvent(
      (ev) => ev.event === "outbox_pushed" && ev.applied_count >= 1
    );
    assert.equal(pushedEvent.failed_count, 0);
    await watcherA.kill();

    const outboxAfterWatch = await runCli(binPath, profileA, ["ls", "outbox"]);
    assert.equal(outboxAfterWatch.ok, true);
    assert.equal(outboxAfterWatch.data.count, 0);

    const postWatchBlobResp = await fetch(`${baseUrl}/v1/blobs/${postWatchSha}`, {
      headers: { Authorization: `Bearer ${loginA.data.token}` },
    });
    assert.equal(postWatchBlobResp.status, 200);
    assert.deepEqual(Buffer.from(await postWatchBlobResp.arrayBuffer()), postWatchBytes);

    assert.equal((await runCli(binPath, profileB, ["sync", "--pull-only"])).ok, true);
    const postWatchOutB = path.join(tmpRoot, "profile-b-post-watch.bin");
    const getPostWatchB = await runCli(binPath, profileB, [
      "get",
      postWatchItemId,
      "--output",
      postWatchOutB,
    ]);
    assert.equal(
      getPostWatchB.ok,
      true,
      `Profile B get post-watch blob failed: ${getPostWatchB.stderr}`
    );
    assert.equal(sha256Hex(fs.readFileSync(postWatchOutB)), postWatchSha);
  } finally {
    for (const cleanup of openCleanups) {
      try {
        await cleanup();
      } catch {}
    }
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});
