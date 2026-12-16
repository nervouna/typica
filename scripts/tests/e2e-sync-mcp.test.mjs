import assert from "node:assert/strict";
import { execFile, execFileSync, spawn } from "node:child_process";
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

function buildTypicaCliBinary() {
  execFileSync("cargo", ["build", "-p", "typica-cli"], {
    cwd: CORE_DIR,
    stdio: "pipe",
  });
  const ext = process.platform === "win32" ? ".exe" : "";
  const binPath = path.join(CORE_DIR, "target", "debug", `typica${ext}`);
  assert.ok(fs.existsSync(binPath), `Missing compiled typica binary at ${binPath}`);
  return binPath;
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
