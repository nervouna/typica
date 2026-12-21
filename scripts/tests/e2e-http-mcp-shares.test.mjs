import assert from "node:assert/strict";
import { execFile, execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const BACKEND_DIR = path.join(REPO_ROOT, "backend");
const CORE_DIR = path.join(REPO_ROOT, "core");
const SCHEMA_PATH = path.join(REPO_ROOT, "specs", "mcp-schema.json");
const BOOTSTRAP_SECRET = "e2e-http-mcp-shares-bootstrap-secret";
const OWNER_PASSWORD = "correct-horse-battery-staple";
const VAULT_PASSPHRASE = "e2e-http-mcp-vault-pass-4321";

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
  let data = null;
  if (text.length > 0) {
    try {
      data = JSON.parse(text);
    } catch {
      data = null;
    }
  }
  return { status: resp.status, data, text, headers: resp.headers };
}

async function httpRaw(baseUrl, route, options = {}) {
  const headers = { ...(options.headers ?? {}) };
  if (options.token) {
    headers.Authorization = `Bearer ${options.token}`;
  }
  const resp = await fetch(`${baseUrl}${route}`, {
    method: options.method ?? "GET",
    headers,
    body: options.body,
  });
  const buf = Buffer.from(await resp.arrayBuffer());
  return { status: resp.status, body: buf, text: buf.toString("utf8"), headers: resp.headers };
}

function parseSseMessages(rawText) {
  const events = [];
  for (const block of rawText.split(/\r?\n\r?\n/)) {
    const lines = block
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0 && !line.startsWith(":"));
    if (lines.length === 0) {
      continue;
    }
    let eventName = "message";
    const dataParts = [];
    for (const line of lines) {
      if (line.startsWith("event:")) {
        eventName = line.slice("event:".length).trim();
      } else if (line.startsWith("data:")) {
        dataParts.push(line.slice("data:".length).trim());
      }
    }
    if (dataParts.length > 0) {
      events.push({
        event: eventName,
        data: JSON.parse(dataParts.join("\n")),
      });
    }
  }
  return events;
}

async function mcpHttpRpc(baseUrl, token, method, params, options = {}) {
  const headers = {
    Authorization: `Bearer ${token}`,
    "Content-Type": "application/json",
    ...(options.headers ?? {}),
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
  const contentType = (resp.headers.get("Content-Type") ?? "").toLowerCase();
  if (contentType.includes("text/event-stream")) {
    const events = parseSseMessages(text);
    return {
      status: resp.status,
      data: events.length > 0 ? events[0].data : null,
      events,
      text,
      headers: resp.headers,
    };
  }
  const data = text.length > 0 ? JSON.parse(text) : null;
  return { status: resp.status, data, events: null, text, headers: resp.headers };
}

async function mcpHttpBatch(baseUrl, token, payloads, options = {}) {
  const headers = {
    Authorization: `Bearer ${token}`,
    "Content-Type": "application/json",
    ...(options.headers ?? {}),
  };
  if (options.sessionId) {
    headers["Mcp-Session-Id"] = options.sessionId;
  }
  const resp = await fetch(`${baseUrl}/mcp`, {
    method: "POST",
    headers,
    body: JSON.stringify(payloads),
  });
  const text = await resp.text();
  const data = text.length > 0 ? JSON.parse(text) : null;
  return { status: resp.status, data, text, headers: resp.headers };
}

async function mcpCallTool(baseUrl, token, name, args, options = {}) {
  const resp = await mcpHttpRpc(baseUrl, token, "tools/call", { name, arguments: args }, options);
  if (resp.data?.error) {
    return {
      status: resp.status,
      rpcError: resp.data.error,
      isError: true,
      parsed: null,
      rawText: null,
    };
  }
  const rawText = resp.data?.result?.content?.[0]?.text ?? "";
  let parsed = null;
  if (rawText.length > 0) {
    try {
      parsed = JSON.parse(rawText);
    } catch {
      parsed = null;
    }
  }
  return {
    status: resp.status,
    rpcError: null,
    isError: Boolean(resp.data?.result?.isError),
    parsed,
    rawText,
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

async function setupOwnerAndCli(baseUrl, binPath, profileDir, deviceName = "E2E Owner") {
  const setupRes = await httpJson(baseUrl, "/v1/auth/setup", {
    method: "POST",
    headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
    body: {
      username: "owner",
      password: OWNER_PASSWORD,
      device_name: deviceName,
    },
  });
  assert.equal(setupRes.status, 201, `Owner setup failed: ${JSON.stringify(setupRes.data)}`);
  assert.ok(setupRes.data.token);

  const loginRes = await runCli(binPath, profileDir, [
    "auth",
    "login",
    "--server",
    baseUrl,
    "--username",
    "owner",
    "--password",
    OWNER_PASSWORD,
    "--device-name",
    deviceName,
  ]);
  assert.equal(loginRes.ok, true, `CLI login failed: ${loginRes.stderr}`);
  assert.ok(loginRes.data.token);

  return {
    ownerToken: setupRes.data.token,
    cliToken: loginRes.data.token,
  };
}

function sha256Hex(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

test("Live Streamable HTTP MCP (/mcp) tools, resources, R2 slicing, and e2ee_v1 vault invisibility", async () => {
  const schema = JSON.parse(fs.readFileSync(SCHEMA_PATH, "utf8"));
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-http-mcp-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileDir = path.join(tmpRoot, "profile-a");
  const fixturesDir = path.join(tmpRoot, "fixtures");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileDir, { recursive: true });
  fs.mkdirSync(fixturesDir, { recursive: true });

  let server = null;

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;

    const unauthPost = await fetch(`${baseUrl}/mcp`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize" }),
    });
    assert.equal(unauthPost.status, 401);
    assert.equal(
      unauthPost.headers.get("WWW-Authenticate"),
      `Bearer resource_metadata="${baseUrl}/.well-known/oauth-protected-resource"`
    );

    const unauthGet = await fetch(`${baseUrl}/mcp`);
    assert.equal(unauthGet.status, 401);

    const { ownerToken } = await setupOwnerAndCli(baseUrl, binPath, profileDir, "HTTP MCP E2E");

    const notesFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "MCP Workspace", is_vault: false },
    });
    assert.equal(notesFolderRes.status, 201);
    const notesFolderId = notesFolderRes.data.id;

    const extraFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Second Folder", is_vault: false },
    });
    assert.equal(extraFolderRes.status, 201);
    const extraFolderId = extraFolderRes.data.id;

    const vaultFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Privacy Vault", is_vault: true },
    });
    assert.equal(vaultFolderRes.status, 201);
    const vaultFolderId = vaultFolderRes.data.id;

    assert.equal((await runCli(binPath, profileDir, ["sync", "--pull-only"])).ok, true);

    const mcpTokenRes = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "live-http-agent",
        token_type: "mcp",
        scopes: ["items:read", "items:write", "search"],
      },
    });
    assert.equal(mcpTokenRes.status, 201);
    const mcpToken = mcpTokenRes.data.token;

    const initRes = await mcpHttpRpc(
      baseUrl,
      mcpToken,
      "initialize",
      {
        protocolVersion: schema.protocolVersion,
        capabilities: {},
        clientInfo: { name: "live-e2e-client", version: "1.0.0" },
      },
      { headers: { Accept: "application/json, text/event-stream" } }
    );
    assert.equal(initRes.status, 200);
    assert.equal(initRes.data.result.protocolVersion, schema.protocolVersion);
    assert.deepEqual(initRes.data.result.serverInfo, schema.serverInfo);
    const sessionId = initRes.headers.get("Mcp-Session-Id");
    assert.ok(sessionId);

    const notifyRes = await mcpHttpRpc(baseUrl, mcpToken, "notifications/initialized", undefined, {
      id: null,
      sessionId,
    });
    assert.equal(notifyRes.status, 202);

    const ssePingRes = await mcpHttpRpc(
      baseUrl,
      mcpToken,
      "ping",
      {},
      {
        id: 77,
        sessionId,
        headers: { Accept: "text/event-stream" },
      }
    );
    assert.equal(ssePingRes.status, 200);
    assert.ok((ssePingRes.headers.get("Content-Type") ?? "").includes("text/event-stream"));
    assert.equal(ssePingRes.headers.get("Mcp-Session-Id"), sessionId);
    assert.equal(ssePingRes.events.length, 1);
    assert.equal(ssePingRes.events[0].event, "message");
    assert.deepEqual(ssePingRes.events[0].data, { jsonrpc: "2.0", id: 77, result: {} });

    const getSse = await fetch(`${baseUrl}/mcp`, {
      method: "GET",
      headers: { Authorization: `Bearer ${mcpToken}`, Accept: "text/event-stream" },
    });
    assert.equal(getSse.status, 200);
    assert.ok((getSse.headers.get("Content-Type") ?? "").includes("text/event-stream"));
    await getSse.text();

    const getMethodNotAllowed = await fetch(`${baseUrl}/mcp`, {
      method: "GET",
      headers: { Authorization: `Bearer ${mcpToken}`, Accept: "application/json" },
    });
    assert.equal(getMethodNotAllowed.status, 405);

    const parseErrorRes = await fetch(`${baseUrl}/mcp`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${mcpToken}`,
        "Content-Type": "application/json",
      },
      body: "{invalid-json",
    });
    assert.equal(parseErrorRes.status, 400);
    assert.equal((await parseErrorRes.json()).error?.code, -32700);

    const emptyBatchRes = await mcpHttpBatch(baseUrl, mcpToken, [], { sessionId });
    assert.equal(emptyBatchRes.status, 400);
    assert.equal(emptyBatchRes.data.error?.code, -32600);

    const unknownMethodRes = await mcpHttpRpc(baseUrl, mcpToken, "unknown/method", {}, { sessionId });
    assert.equal(unknownMethodRes.data.error?.code, -32601);

    const unknownToolRes = await mcpCallTool(baseUrl, mcpToken, "nonexistent_tool", {}, { sessionId });
    assert.equal(unknownToolRes.rpcError?.code, -32602);

    const batchRes = await mcpHttpBatch(
      baseUrl,
      mcpToken,
      [
        { jsonrpc: "2.0", id: 10, method: "ping" },
        { jsonrpc: "2.0", id: 11, method: "tools/list" },
      ],
      { sessionId }
    );
    assert.equal(batchRes.status, 200);
    assert.equal(batchRes.data.length, 2);
    assert.deepEqual(batchRes.data[0], { jsonrpc: "2.0", id: 10, result: {} });
    const listedTools = batchRes.data[1].result.tools;
    assert.deepEqual(
      listedTools.map((t) => t.name),
      schema.tools.map((t) => t.name)
    );
    for (const specTool of schema.tools) {
      const actualTool = listedTools.find((t) => t.name === specTool.name);
      assert.deepEqual(actualTool.inputSchema, specTool.inputSchema);
      assert.deepEqual(actualTool.annotations, specTool.annotations);
    }

    const resList = await mcpHttpRpc(baseUrl, mcpToken, "resources/list", {}, { sessionId });
    assert.equal(resList.status, 200);
    assert.deepEqual(
      resList.data.result.resources.map((r) => r.uri),
      ["typica://recent"]
    );

    const tplList = await mcpHttpRpc(
      baseUrl,
      mcpToken,
      "resources/templates/list",
      {},
      { sessionId }
    );
    assert.equal(tplList.status, 200);
    assert.deepEqual(
      tplList.data.result.resourceTemplates,
      schema.resourceTemplates
    );

    const foldersRes = await mcpCallTool(baseUrl, mcpToken, "list_folders", {}, { sessionId });
    assert.equal(foldersRes.isError, false);
    assert.ok(foldersRes.parsed.folders.some((f) => f.id === notesFolderId));
    assert.ok(foldersRes.parsed.folders.some((f) => f.id === extraFolderId));
    assert.ok(foldersRes.parsed.folders.some((f) => f.id === vaultFolderId && f.is_vault === true));

    const targetCreate = await mcpCallTool(
      baseUrl,
      mcpToken,
      "create_item",
      {
        folder_id: notesFolderId,
        kind: "markdown",
        title: "Target Architecture",
        content_inline: "Alpha spec line\n分布式索引与全文搜索\nGamma spec line",
        tags: ["mcp-core", "docs"],
      },
      { sessionId }
    );
    assert.equal(targetCreate.isError, false, `create_item failed: ${targetCreate.rawText}`);
    const targetId = targetCreate.parsed.id;
    assert.equal(targetCreate.parsed.revision, 1);
    assert.equal(targetCreate.parsed.actor, "mcp:live-http-agent");

    const linkingCreate = await mcpCallTool(
      baseUrl,
      mcpToken,
      "create_item",
      {
        folder_id: notesFolderId,
        kind: "markdown",
        title: "Linking Summary",
        content_inline: `Line 1 intro\nLine 2 links [[${targetId}|Arch]] and typica://item/${targetId}\nLine 3 end`,
        tags: ["mcp-core"],
      },
      { sessionId }
    );
    assert.equal(linkingCreate.isError, false);
    const linkingId = linkingCreate.parsed.id;

    const jsonCreate = await mcpCallTool(
      baseUrl,
      mcpToken,
      "create_item",
      {
        folder_id: notesFolderId,
        kind: "json",
        title: "Feature Config",
        content_inline: JSON.stringify({ env: "staging", flags: { beta: false, count: 3 } }),
      },
      { sessionId }
    );
    assert.equal(jsonCreate.isError, false);
    const jsonId = jsonCreate.parsed.id;

    const jsonlCreate = await mcpCallTool(
      baseUrl,
      mcpToken,
      "create_item",
      {
        folder_id: notesFolderId,
        kind: "jsonl",
        title: "Worker Logs",
        content_inline: [
          JSON.stringify({ lvl: "info", n: 1, msg: "boot" }),
          JSON.stringify({ lvl: "error", n: 2, msg: "timeout" }),
          JSON.stringify({ lvl: "error", n: 3, msg: "retry" }),
        ].join("\n"),
      },
      { sessionId }
    );
    assert.equal(jsonlCreate.isError, false);
    const jsonlId = jsonlCreate.parsed.id;

    const xmlCreate = await mcpCallTool(
      baseUrl,
      mcpToken,
      "create_item",
      {
        folder_id: notesFolderId,
        kind: "xml",
        title: "Service Registry",
        content_inline: '<catalog><entry id="e1"><label>TypicaEdge</label></entry></catalog>',
      },
      { sessionId }
    );
    assert.equal(xmlCreate.isError, false);
    const xmlId = xmlCreate.parsed.id;

    const largeCreate = await mcpCallTool(
      baseUrl,
      mcpToken,
      "create_item",
      {
        folder_id: notesFolderId,
        kind: "plaintext",
        title: "Large Stream",
        content_inline: "0123456789".repeat(2500),
      },
      { sessionId }
    );
    assert.equal(largeCreate.isError, false);
    const largeId = largeCreate.parsed.id;

    const largeBlobLines = [];
    for (let i = 1; i <= 4200; i += 1) {
      largeBlobLines.push(`row-${String(i).padStart(4, "0")}:${"Z".repeat(64)}`);
    }
    const largeBlobFixture = path.join(fixturesDir, "large-r2-slice.md");
    fs.writeFileSync(largeBlobFixture, largeBlobLines.join("\n"), "utf8");
    const pushBlobCli = await runCli(binPath, profileDir, [
      "push",
      largeBlobFixture,
      "--title",
      "R2 Backed Slice Note",
      "--folder",
      notesFolderId,
    ]);
    assert.equal(pushBlobCli.ok, true, `typica push failed: ${pushBlobCli.stderr}`);
    const r2SliceItemId = pushBlobCli.data.id;
    assert.equal(pushBlobCli.data.content_inline, null);
    assert.ok(pushBlobCli.data.blob_sha256);
    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const r2SliceRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "read_item_slice",
      { id: r2SliceItemId, mode: "lines", start_line: 100, end_line: 102 },
      { sessionId }
    );
    assert.equal(r2SliceRes.isError, false, `R2 read_item_slice failed: ${r2SliceRes.rawText}`);
    assert.ok(r2SliceRes.parsed.text.includes("row-0100:"));
    assert.ok(r2SliceRes.parsed.text.includes("row-0102:"));

    const getTruncated = await mcpCallTool(
      baseUrl,
      mcpToken,
      "get_item",
      { id: largeId, offset: 15, limit: 20 },
      { sessionId }
    );
    assert.equal(getTruncated.isError, false);
    assert.equal(getTruncated.parsed.truncated, true);
    assert.equal(getTruncated.parsed.total_chars, 25_000);
    assert.equal(getTruncated.parsed.content_inline.length, 20);
    assert.equal(getTruncated.parsed.next_offset, 35);
    assert.ok(getTruncated.parsed.hint);

    const strictArgsReject = await mcpCallTool(
      baseUrl,
      mcpToken,
      "get_item",
      { id: largeId, unexpected_arg: true },
      { sessionId }
    );
    assert.equal(strictArgsReject.rpcError?.code, -32602);

    const sliceLines = await mcpCallTool(
      baseUrl,
      mcpToken,
      "read_item_slice",
      { id: linkingId, mode: "lines", start_line: 2, end_line: 2 },
      { sessionId }
    );
    assert.equal(sliceLines.isError, false);
    assert.ok(sliceLines.parsed.text.includes(`[[${targetId}|Arch]]`));

    const sliceJsonl = await mcpCallTool(
      baseUrl,
      mcpToken,
      "read_item_slice",
      {
        id: jsonlId,
        mode: "jsonl",
        fields: ["n", "msg"],
        filters: [{ field: "lvl", op: "eq", value: "error" }],
        offset: 0,
        limit: 1,
      },
      { sessionId }
    );
    assert.equal(sliceJsonl.isError, false);
    assert.equal(sliceJsonl.parsed.matched_rows, 2);
    assert.deepEqual(sliceJsonl.parsed.rows, [{ n: 2, msg: "timeout" }]);

    const sliceXml = await mcpCallTool(
      baseUrl,
      mcpToken,
      "read_item_slice",
      { id: xmlId, mode: "xml", xpath: "//entry[@id='e1']/label" },
      { sessionId }
    );
    assert.equal(sliceXml.isError, false);
    assert.equal(sliceXml.parsed.matches[0].text, "TypicaEdge");

    const jsonPatchRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "update_item",
      {
        id: jsonId,
        base_revision: 1,
        mode: "json_patch",
        patch: [
          { op: "replace", path: "/flags/beta", value: true },
          { op: "replace", path: "/flags/count", value: 9 },
        ],
      },
      { sessionId }
    );
    assert.equal(jsonPatchRes.isError, false);
    assert.equal(jsonPatchRes.parsed.revision, 2);
    assert.equal(jsonPatchRes.parsed.actor, "mcp:live-http-agent");

    const sliceJson = await mcpCallTool(
      baseUrl,
      mcpToken,
      "read_item_slice",
      { id: jsonId, mode: "jsonpath", jsonpath: "$.flags.beta" },
      { sessionId }
    );
    assert.equal(sliceJson.isError, false);
    assert.deepEqual(sliceJson.parsed.matches, [true]);

    const appendRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "update_item",
      {
        id: linkingId,
        base_revision: 1,
        mode: "append",
        content: "\nLine 4 appended",
      },
      { sessionId }
    );
    assert.equal(appendRes.isError, false);
    assert.equal(appendRes.parsed.revision, 2);

    const prependRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "update_item",
      {
        id: linkingId,
        base_revision: 2,
        mode: "prepend",
        content: "Line 0 prepended\n",
      },
      { sessionId }
    );
    assert.equal(prependRes.isError, false);
    assert.equal(prependRes.parsed.revision, 3);

    const replaceRangeRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "update_item",
      {
        id: linkingId,
        base_revision: 3,
        mode: "replace_range",
        start_line: 1,
        end_line: 1,
        content: "Line 0 replaced",
      },
      { sessionId }
    );
    assert.equal(replaceRangeRes.isError, false);
    assert.equal(replaceRangeRes.parsed.revision, 4);
    assert.ok(replaceRangeRes.parsed.content_inline.startsWith("Line 0 replaced\n"));

    const staleUpdateRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "update_item",
      {
        id: linkingId,
        base_revision: 1,
        mode: "replace",
        content_inline: "Should fail",
      },
      { sessionId }
    );
    assert.equal(staleUpdateRes.isError, true);

    const cjkSearch = await mcpCallTool(
      baseUrl,
      mcpToken,
      "search_items",
      { query: "全文搜索", mode: "hybrid", kind: ["markdown"], tags: ["mcp-core"] },
      { sessionId }
    );
    assert.equal(cjkSearch.isError, false);
    assert.ok(cjkSearch.parsed.results.some((r) => r.item_id === targetId));

    const kwSearch = await mcpCallTool(
      baseUrl,
      mcpToken,
      "search_items",
      { query: "Target Architecture", mode: "keyword", folder: notesFolderId },
      { sessionId }
    );
    assert.equal(kwSearch.isError, false);
    assert.ok(kwSearch.parsed.results.some((r) => r.item_id === targetId));

    const listItems = await mcpCallTool(
      baseUrl,
      mcpToken,
      "list_items",
      { folder_id: notesFolderId, tag: "mcp-core" },
      { sessionId }
    );
    assert.equal(listItems.isError, false);
    assert.ok(listItems.parsed.items.some((i) => i.id === targetId));
    assert.ok(listItems.parsed.items.some((i) => i.id === linkingId));

    const listTags = await mcpCallTool(
      baseUrl,
      mcpToken,
      "list_tags",
      { q: "mcp" },
      { sessionId }
    );
    assert.equal(listTags.isError, false);
    assert.ok(listTags.parsed.tags.some((t) => t.name === "mcp-core"));

    const backlinksRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "get_backlinks",
      { id: targetId },
      { sessionId }
    );
    assert.equal(backlinksRes.isError, false);
    assert.ok(backlinksRes.parsed.backlinks.some((b) => b.item.id === linkingId));

    const outgoingRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "get_backlinks",
      { id: linkingId },
      { sessionId }
    );
    assert.equal(outgoingRes.isError, false);
    assert.ok(outgoingRes.parsed.outgoing_links.some((b) => b.item.id === targetId));

    const revsRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "list_revisions",
      { id: linkingId, limit: 10 },
      { sessionId }
    );
    assert.equal(revsRes.isError, false);
    assert.equal(revsRes.parsed.revisions.length, 4);
    assert.equal(revsRes.parsed.revisions[0].actor, "mcp:live-http-agent");

    const restoreRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "restore_revision",
      { id: linkingId, revision: 1, base_revision: 4 },
      { sessionId }
    );
    assert.equal(restoreRes.isError, false);
    assert.equal(restoreRes.parsed.revision, 5);
    assert.ok(restoreRes.parsed.content_inline.startsWith("Line 1 intro"));

    const permDeleteReject = await mcpCallTool(
      baseUrl,
      mcpToken,
      "delete_item",
      { id: largeId, permanent: true },
      { sessionId }
    );
    assert.equal(permDeleteReject.rpcError?.code, -32602);

    const softDeleteRes = await mcpCallTool(
      baseUrl,
      mcpToken,
      "delete_item",
      { id: largeId },
      { sessionId }
    );
    assert.equal(softDeleteRes.isError, false);
    assert.equal(softDeleteRes.parsed.permanent, false);

    const readItemResource = await mcpHttpRpc(
      baseUrl,
      mcpToken,
      "resources/read",
      { uri: `typica://items/${targetId}` },
      { sessionId }
    );
    assert.equal(readItemResource.status, 200);
    const readItemJson = JSON.parse(readItemResource.data.result.contents[0].text);
    assert.equal(readItemJson.id, targetId);
    assert.equal(readItemJson.title, "Target Architecture");

    const readFolderResource = await mcpHttpRpc(
      baseUrl,
      mcpToken,
      "resources/read",
      { uri: `typica://folders/${notesFolderId}` },
      { sessionId }
    );
    assert.equal(readFolderResource.status, 200);
    const readFolderJson = JSON.parse(readFolderResource.data.result.contents[0].text);
    assert.equal(readFolderJson.folder.id, notesFolderId);
    assert.ok(readFolderJson.items.some((i) => i.id === targetId));

    const readRecentResource = await mcpHttpRpc(
      baseUrl,
      mcpToken,
      "resources/read",
      { uri: "typica://recent" },
      { sessionId }
    );
    assert.equal(readRecentResource.status, 200);
    const readRecentJson = JSON.parse(readRecentResource.data.result.contents[0].text);
    assert.ok(readRecentJson.items.some((i) => i.id === targetId));
    assert.equal(readRecentJson.items.some((i) => i.id === largeId), false);

    const missingResource = await mcpHttpRpc(
      baseUrl,
      mcpToken,
      "resources/read",
      { uri: "typica://items/does-not-exist-ulid" },
      { sessionId }
    );
    assert.equal(missingResource.data.error?.code, -32002);

    const vaultSetup = await runCli(binPath, profileDir, [
      "auth",
      "vault-setup",
      "--passphrase",
      VAULT_PASSPHRASE,
      "--interactive-kdf",
      "--sync-remote",
    ]);
    assert.equal(vaultSetup.ok, true, `vault-setup failed: ${vaultSetup.stderr}`);

    const cliVaultMarker = "CliVaultUltraSecret991";
    const cliVaultItem = await runCli(binPath, profileDir, [
      "new",
      "CliVaultSecretTitle",
      "--folder",
      vaultFolderId,
      "--content",
      `${cliVaultMarker} [[${targetId}]]`,
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(cliVaultItem.ok, true, `vault new failed: ${cliVaultItem.stderr}`);
    const cliVaultId = cliVaultItem.data.id;
    assert.equal(cliVaultItem.data.encryption_mode, "e2ee_v1");
    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const restVaultMarker = "RestVaultDirectCipherMarker882";
    const restVaultCreate = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: vaultFolderId,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: `${restVaultMarker} [[${targetId}]]`,
        encryption_mode: "e2ee_v1",
        encryption_meta: { nonce: "n1", wrapped_dek: "d1", key_id: "k1" },
      },
    });
    assert.equal(restVaultCreate.status, 201);
    const restVaultId = restVaultCreate.data.id;

    for (const token of [mcpToken, ownerToken]) {
      const restSearchCli = await httpJson(baseUrl, "/v1/search", {
        method: "POST",
        token,
        body: { query: cliVaultMarker },
      });
      assert.equal(restSearchCli.status, 200);
      assert.equal(restSearchCli.data.results.length, 0);

      const restSearchRest = await httpJson(baseUrl, "/v1/search", {
        method: "POST",
        token,
        body: { query: restVaultMarker },
      });
      assert.equal(restSearchRest.status, 200);
      assert.equal(restSearchRest.data.results.length, 0);

      const itemsQuery = await httpJson(
        baseUrl,
        `/v1/items?q=${encodeURIComponent(restVaultMarker)}`,
        { token }
      );
      assert.equal(itemsQuery.status, 200);
      assert.equal(itemsQuery.data.items.length, 0);

      const mcpSearch = await mcpCallTool(baseUrl, token, "search_items", {
        query: restVaultMarker,
      });
      assert.equal(mcpSearch.isError, false);
      assert.equal(mcpSearch.parsed.results.length, 0);

      const mcpList = await mcpCallTool(baseUrl, token, "list_items", {});
      assert.equal(mcpList.isError, false);
      assert.equal(mcpList.parsed.items.some((i) => i.id === cliVaultId), false);
      assert.equal(mcpList.parsed.items.some((i) => i.id === restVaultId), false);

      for (const toolCall of [
        ["get_item", { id: cliVaultId }],
        ["read_item_slice", { id: restVaultId, mode: "lines", start_line: 1, end_line: 1 }],
        ["update_item", { id: cliVaultId, mode: "append", content: "tamper" }],
        ["delete_item", { id: cliVaultId }],
        ["get_backlinks", { id: cliVaultId }],
        ["list_revisions", { id: cliVaultId }],
        ["restore_revision", { id: cliVaultId, revision: 1 }],
      ]) {
        const res = await mcpCallTool(baseUrl, token, toolCall[0], toolCall[1]);
        assert.equal(
          res.isError,
          true,
          `MCP ${toolCall[0]} must reject e2ee_v1 item even with ${token === ownerToken ? "owner" : "mcp"} token`
        );
      }

      const targetBacklinksAfterVault = await mcpCallTool(baseUrl, token, "get_backlinks", {
        id: targetId,
      });
      assert.equal(targetBacklinksAfterVault.isError, false);
      assert.equal(
        targetBacklinksAfterVault.parsed.backlinks.some(
          (b) => b.item.id === cliVaultId || b.item.id === restVaultId
        ),
        false
      );

      const readVaultItemRes = await mcpHttpRpc(baseUrl, token, "resources/read", {
        uri: `typica://items/${cliVaultId}`,
      });
      assert.equal(readVaultItemRes.data.error?.code, -32003);

      const readRecentAfterVault = await mcpHttpRpc(baseUrl, token, "resources/read", {
        uri: "typica://recent",
      });
      const recentIds = JSON.parse(readRecentAfterVault.data.result.contents[0].text).items.map(
        (i) => i.id
      );
      assert.equal(recentIds.includes(cliVaultId), false);
      assert.equal(recentIds.includes(restVaultId), false);

      const readVaultFolderRes = await mcpHttpRpc(baseUrl, token, "resources/read", {
        uri: `typica://folders/${vaultFolderId}`,
      });
      const vaultFolderItems = JSON.parse(
        readVaultFolderRes.data.result.contents[0].text
      ).items.map((i) => i.id);
      assert.deepEqual(vaultFolderItems, []);

      const createInVault = await mcpCallTool(baseUrl, token, "create_item", {
        folder_id: vaultFolderId,
        kind: "markdown",
        title: "Forbidden Vault Plaintext",
        content_inline: "must reject",
      });
      assert.equal(createInVault.isError, true);
    }

    const delSession = await fetch(`${baseUrl}/mcp`, {
      method: "DELETE",
      headers: { Authorization: `Bearer ${mcpToken}`, "Mcp-Session-Id": sessionId },
    });
    assert.equal(delSession.status, 200);
    const delSessionBody = await delSession.json();
    assert.equal(delSessionBody.ok, true);
    assert.equal(delSessionBody.session_id, sessionId);
  } finally {
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("Live Scoped PAT tokens (POST /v1/auth/tokens) enforce scopes, folder_scope, revocation, and expiry across REST and /mcp", async () => {
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-pat-scopes-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileDir = path.join(tmpRoot, "profile-a");
  const scopedProfileDir = path.join(tmpRoot, "profile-scoped");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileDir, { recursive: true });
  fs.mkdirSync(scopedProfileDir, { recursive: true });

  let server = null;

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;
    const { ownerToken } = await setupOwnerAndCli(baseUrl, binPath, profileDir, "PAT Scope E2E");

    const alphaRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Alpha Scope", is_vault: false },
    });
    const betaRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Beta Scope", is_vault: false },
    });
    assert.equal(alphaRes.status, 201);
    assert.equal(betaRes.status, 201);
    const alphaId = alphaRes.data.id;
    const betaId = betaRes.data.id;

    const alphaItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: alphaId,
        kind: "markdown",
        title: "Alpha Note",
        content_inline: "pat-needle alpha body",
        tags: ["alpha"],
      },
    });
    assert.equal(alphaItemRes.status, 201);
    const alphaItemId = alphaItemRes.data.id;

    const betaItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: betaId,
        kind: "markdown",
        title: "Beta Note",
        content_inline: `pat-needle beta body [[${alphaItemId}]]`,
        tags: ["beta"],
      },
    });
    assert.equal(betaItemRes.status, 201);
    const betaItemId = betaItemRes.data.id;

    const rootItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: null,
        kind: "markdown",
        title: "Root Note",
        content_inline: "pat-needle root body",
      },
    });
    assert.equal(rootItemRes.status, 201);
    const rootItemId = rootItemRes.data.id;

    const ownerWithFolderReject = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "invalid-owner-scoped",
        token_type: "pat",
        scopes: ["owner"],
        folder_scope: [alphaId],
      },
    });
    assert.equal(ownerWithFolderReject.status, 400);

    const pastExpiryReject = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "expired-on-create",
        token_type: "pat",
        scopes: ["items:read"],
        expires_at: Date.now() - 5000,
      },
    });
    assert.equal(pastExpiryReject.status, 400);

    const readOnlySearchPatRes = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "ro-search-pat",
        token_type: "pat",
        scopes: ["items:read", "search"],
      },
    });
    assert.equal(readOnlySearchPatRes.status, 201);
    const roSearchPat = readOnlySearchPatRes.data.token;

    const readOnlyNoSearchPatRes = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "ro-nosearch-pat",
        token_type: "pat",
        scopes: ["items:read"],
      },
    });
    assert.equal(readOnlyNoSearchPatRes.status, 201);
    const roNoSearchPat = readOnlyNoSearchPatRes.data.token;

    assert.equal((await httpJson(baseUrl, "/v1/items", { token: roSearchPat })).status, 200);
    assert.equal((await httpJson(baseUrl, `/v1/items/${alphaItemId}`, { token: roSearchPat })).status, 200);
    assert.equal(
      (await httpJson(baseUrl, `/v1/items/${alphaItemId}/revisions`, { token: roSearchPat })).status,
      200
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/items/${alphaItemId}/backlinks`, { token: roSearchPat })).status,
      200
    );
    assert.equal(
      (
        await httpJson(baseUrl, `/v1/items/${alphaItemId}/query`, {
          method: "POST",
          token: roSearchPat,
          body: { mode: "lines", start_line: 1, end_line: 1 },
        })
      ).status,
      200
    );
    assert.equal((await httpJson(baseUrl, "/v1/folders", { token: roSearchPat })).status, 200);
    assert.equal((await httpJson(baseUrl, "/v1/graph", { token: roSearchPat })).status, 200);
    const roSearchHit = await httpJson(baseUrl, "/v1/search", {
      method: "POST",
      token: roSearchPat,
      body: { query: "pat-needle" },
    });
    assert.equal(roSearchHit.status, 200);
    assert.equal(roSearchHit.data.results.length, 3);

    for (const [method, route, body] of [
      ["POST", "/v1/items", { folder_id: alphaId, kind: "markdown", title: "X", content_inline: "x" }],
      ["PATCH", `/v1/items/${alphaItemId}`, { base_revision: 1, title: "X" }],
      ["DELETE", `/v1/items/${alphaItemId}`, undefined],
      ["POST", `/v1/items/${alphaItemId}/restore/1`, {}],
      ["POST", "/v1/folders", { name: "Blocked" }],
      ["PATCH", `/v1/folders/${alphaId}`, { name: "Blocked" }],
      ["DELETE", `/v1/folders/${alphaId}`, undefined],
      ["POST", "/v1/shares", { item_id: alphaItemId }],
      ["DELETE", "/v1/shares/missing-slug", undefined],
      ["GET", "/v1/auth/tokens", undefined],
      ["POST", "/v1/auth/tokens", { name: "x", scopes: ["items:read"] }],
      ["GET", "/v1/auth/vault/params", undefined],
      ["PUT", "/v1/auth/vault/setup", { vault_kdf_salt: "0123456789abcdef", vault_key_check: "0123456789abcdef" }],
    ]) {
      const denied = await httpJson(baseUrl, route, { method, token: roSearchPat, body });
      assert.equal(denied.status, 403, `Read-only PAT must get 403 on ${method} ${route}`);
    }

    const roMcpRead = await mcpCallTool(baseUrl, roSearchPat, "get_item", { id: alphaItemId });
    assert.equal(roMcpRead.isError, false);
    const roMcpSearch = await mcpCallTool(baseUrl, roSearchPat, "search_items", { query: "pat-needle" });
    assert.equal(roMcpSearch.isError, false);
    assert.equal(roMcpSearch.parsed.results.length, 3);
    const roMcpRecent = await mcpHttpRpc(baseUrl, roSearchPat, "resources/read", {
      uri: "typica://recent",
    });
    assert.equal(roMcpRecent.status, 200);

    for (const [toolName, args] of [
      ["create_item", { folder_id: alphaId, kind: "markdown", title: "X", content_inline: "x" }],
      ["update_item", { id: alphaItemId, mode: "append", content: "x" }],
      ["delete_item", { id: alphaItemId }],
      ["restore_revision", { id: alphaItemId, revision: 1 }],
    ]) {
      const denied = await mcpCallTool(baseUrl, roSearchPat, toolName, args);
      assert.equal(denied.rpcError?.code, -32003, `Read-only PAT must fail MCP ${toolName} with -32003`);
    }

    assert.equal((await httpJson(baseUrl, "/v1/items", { token: roNoSearchPat })).status, 200);
    const noSearchRest = await httpJson(baseUrl, "/v1/search", {
      method: "POST",
      token: roNoSearchPat,
      body: { query: "pat-needle" },
    });
    assert.equal(noSearchRest.status, 403);
    const noSearchMcp = await mcpCallTool(baseUrl, roNoSearchPat, "search_items", {
      query: "pat-needle",
    });
    assert.equal(noSearchMcp.rpcError?.code, -32003);

    const alphaScopedCliRes = await runCli(binPath, profileDir, [
      "auth",
      "tokens",
      "create",
      "--name",
      "alpha-folder-pat",
      "--type",
      "pat",
      "--scope",
      "items:read",
      "--scope",
      "items:write",
      "--scope",
      "search",
      "--folder-scope",
      alphaId,
    ]);
    assert.equal(alphaScopedCliRes.ok, true, `CLI folder-scoped PAT create failed: ${alphaScopedCliRes.stderr}`);
    const alphaPatId = alphaScopedCliRes.data.id;
    const alphaPat = alphaScopedCliRes.data.token;
    assert.deepEqual(alphaScopedCliRes.data.folder_scope, [alphaId]);

    const scopedFolders = await httpJson(baseUrl, "/v1/folders", { token: alphaPat });
    assert.equal(scopedFolders.status, 200);
    assert.deepEqual(
      scopedFolders.data.folders.map((f) => f.id),
      [alphaId]
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/folders?parent_id=${betaId}`, { token: alphaPat })).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, "/v1/folders", {
          method: "POST",
          token: alphaPat,
          body: { name: "New Root Folder" },
        })
      ).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, "/v1/folders", {
          method: "POST",
          token: alphaPat,
          body: { name: "New Beta Sub", parent_id: betaId },
        })
      ).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, `/v1/folders/${betaId}`, {
          method: "PATCH",
          token: alphaPat,
          body: { name: "Hijack" },
        })
      ).status,
      403
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/folders/${betaId}`, { method: "DELETE", token: alphaPat })).status,
      403
    );

    const scopedItems = await httpJson(baseUrl, "/v1/items", { token: alphaPat });
    assert.equal(scopedItems.status, 200);
    assert.deepEqual(
      scopedItems.data.items.map((i) => i.id),
      [alphaItemId]
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/items?folder_id=${betaId}`, { token: alphaPat })).status,
      403
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/items?folder_id=${alphaId}`, { token: alphaPat })).status,
      200
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/items/${betaItemId}`, { token: alphaPat })).status,
      403
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/items/${rootItemId}`, { token: alphaPat })).status,
      403
    );

    const createInBeta = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: alphaPat,
      body: { folder_id: betaId, kind: "markdown", title: "Nope", content_inline: "no" },
    });
    assert.equal(createInBeta.status, 403);
    const createInRoot = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: alphaPat,
      body: { kind: "markdown", title: "Root Nope", content_inline: "no" },
    });
    assert.equal(createInRoot.status, 403);

    const createInAlpha = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: alphaPat,
      body: {
        folder_id: alphaId,
        kind: "markdown",
        title: "Alpha Child By PAT",
        content_inline: `pat-needle child [[${alphaItemId}]]`,
      },
    });
    assert.equal(createInAlpha.status, 201);
    const alphaChildId = createInAlpha.data.id;

    const childRevs = await httpJson(baseUrl, `/v1/items/${alphaChildId}/revisions`, {
      token: alphaPat,
    });
    assert.equal(childRevs.status, 200);
    assert.equal(childRevs.data.revisions[0].actor, "api:alpha-folder-pat");

    assert.equal(
      (
        await httpJson(baseUrl, `/v1/items/${betaItemId}`, {
          method: "PATCH",
          token: alphaPat,
          body: { base_revision: 1, title: "Tamper" },
        })
      ).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, `/v1/items/${alphaChildId}`, {
          method: "PATCH",
          token: alphaPat,
          body: { base_revision: 1, folder_id: betaId },
        })
      ).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, `/v1/items/${alphaChildId}`, {
          method: "PATCH",
          token: alphaPat,
          body: { base_revision: 1, folder_id: null },
        })
      ).status,
      403
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/items/${betaItemId}`, { method: "DELETE", token: alphaPat })).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, `/v1/items/${alphaChildId}?permanent=true`, {
          method: "DELETE",
          token: alphaPat,
        })
      ).status,
      403
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/items/${betaItemId}/revisions`, { token: alphaPat })).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, `/v1/items/${betaItemId}/restore/1`, {
          method: "POST",
          token: alphaPat,
          body: {},
        })
      ).status,
      403
    );
    assert.equal(
      (await httpJson(baseUrl, `/v1/items/${betaItemId}/backlinks`, { token: alphaPat })).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, `/v1/items/${betaItemId}/query`, {
          method: "POST",
          token: alphaPat,
          body: { mode: "lines", start_line: 1, end_line: 1 },
        })
      ).status,
      403
    );

    const alphaBacklinks = await httpJson(baseUrl, `/v1/items/${alphaItemId}/backlinks`, {
      token: alphaPat,
    });
    assert.equal(alphaBacklinks.status, 200);
    assert.ok(alphaBacklinks.data.backlinks.some((b) => b.source_item_id === alphaChildId));
    assert.equal(
      alphaBacklinks.data.backlinks.some((b) => b.source_item_id === betaItemId),
      false
    );

    const scopedSearch = await httpJson(baseUrl, "/v1/search", {
      method: "POST",
      token: alphaPat,
      body: { query: "pat-needle" },
    });
    assert.equal(scopedSearch.status, 200);
    const searchIds = scopedSearch.data.results.map((r) => r.item_id);
    assert.ok(searchIds.includes(alphaItemId));
    assert.ok(searchIds.includes(alphaChildId));
    assert.equal(searchIds.includes(betaItemId), false);
    assert.equal(searchIds.includes(rootItemId), false);

    assert.equal(
      (
        await httpJson(baseUrl, "/v1/search", {
          method: "POST",
          token: alphaPat,
          body: { query: "pat-needle", folder_id: betaId },
        })
      ).status,
      403
    );
    assert.equal(
      (
        await httpJson(baseUrl, "/v1/search", {
          method: "POST",
          token: alphaPat,
          body: { query: "pat-needle", folder_id: alphaId },
        })
      ).status,
      200
    );

    const scopedGraph = await httpJson(baseUrl, "/v1/graph", { token: alphaPat });
    assert.equal(scopedGraph.status, 200);
    assert.deepEqual(
      new Set(scopedGraph.data.nodes.map((n) => n.id)),
      new Set([alphaItemId, alphaChildId])
    );
    assert.equal(scopedGraph.data.edges.length, 1);
    assert.equal(scopedGraph.data.edges[0].source, alphaChildId);
    assert.equal(scopedGraph.data.edges[0].target, alphaItemId);
    assert.equal(
      (await httpJson(baseUrl, `/v1/graph?folder_id=${betaId}`, { token: alphaPat })).status,
      403
    );

    assert.equal(
      (
        await httpJson(baseUrl, "/v1/shares", {
          method: "POST",
          token: alphaPat,
          body: { item_id: betaItemId },
        })
      ).status,
      403
    );

    const mcpFolders = await mcpCallTool(baseUrl, alphaPat, "list_folders", {});
    assert.equal(mcpFolders.isError, false);
    assert.deepEqual(
      mcpFolders.parsed.folders.map((f) => f.id),
      [alphaId]
    );
    assert.equal(
      (await mcpCallTool(baseUrl, alphaPat, "list_folders", { parent_id: betaId })).rpcError?.code,
      -32003
    );

    const mcpListItems = await mcpCallTool(baseUrl, alphaPat, "list_items", {});
    assert.equal(mcpListItems.isError, false);
    assert.deepEqual(
      new Set(mcpListItems.parsed.items.map((i) => i.id)),
      new Set([alphaItemId, alphaChildId])
    );
    assert.equal(
      (await mcpCallTool(baseUrl, alphaPat, "list_items", { folder_id: betaId })).rpcError?.code,
      -32003
    );

    const mcpScopedSearch = await mcpCallTool(baseUrl, alphaPat, "search_items", {
      query: "pat-needle",
    });
    assert.equal(mcpScopedSearch.isError, false);
    assert.equal(mcpScopedSearch.parsed.results.some((r) => r.item_id === betaItemId), false);
    assert.equal(mcpScopedSearch.parsed.results.some((r) => r.item_id === rootItemId), false);
    assert.equal(
      (
        await mcpCallTool(baseUrl, alphaPat, "search_items", {
          query: "pat-needle",
          folder_id: betaId,
        })
      ).rpcError?.code,
      -32003
    );

    const mcpCreateBeta = await mcpCallTool(baseUrl, alphaPat, "create_item", {
      folder_id: betaId,
      kind: "markdown",
      title: "Denied",
      content_inline: "no",
    });
    assert.equal(mcpCreateBeta.rpcError?.code, -32003);

    const mcpCreateAlpha = await mcpCallTool(baseUrl, alphaPat, "create_item", {
      folder_id: alphaId,
      kind: "markdown",
      title: "Alpha From MCP With PAT",
      content_inline: "pat-needle mcp alpha",
    });
    assert.equal(mcpCreateAlpha.isError, false);
    assert.equal(mcpCreateAlpha.parsed.actor, "mcp:alpha-folder-pat");

    for (const [toolName, args] of [
      ["get_item", { id: betaItemId }],
      ["read_item_slice", { id: betaItemId, mode: "lines", start_line: 1, end_line: 1 }],
      ["update_item", { id: betaItemId, mode: "append", content: "x" }],
      ["delete_item", { id: betaItemId }],
      ["get_backlinks", { id: betaItemId }],
      ["list_revisions", { id: betaItemId }],
      ["restore_revision", { id: betaItemId, revision: 1 }],
    ]) {
      const denied = await mcpCallTool(baseUrl, alphaPat, toolName, args);
      assert.equal(denied.rpcError?.code, -32003, `Folder-scoped MCP ${toolName} must fail with -32003`);
    }

    const mcpMoveOut = await mcpCallTool(baseUrl, alphaPat, "update_item", {
      id: alphaChildId,
      folder_id: betaId,
    });
    assert.equal(mcpMoveOut.rpcError?.code, -32003);

    const resReadBetaItem = await mcpHttpRpc(baseUrl, alphaPat, "resources/read", {
      uri: `typica://items/${betaItemId}`,
    });
    assert.equal(resReadBetaItem.data.error?.code, -32003);

    const resReadBetaFolder = await mcpHttpRpc(baseUrl, alphaPat, "resources/read", {
      uri: `typica://folders/${betaId}`,
    });
    assert.equal(resReadBetaFolder.data.error?.code, -32003);

    const resReadRecent = await mcpHttpRpc(baseUrl, alphaPat, "resources/read", {
      uri: "typica://recent",
    });
    const recentIds = JSON.parse(resReadRecent.data.result.contents[0].text).items.map((i) => i.id);
    assert.equal(recentIds.includes(betaItemId), false);
    assert.equal(recentIds.includes(rootItemId), false);

    const cliScopedPull = await runCli(binPath, scopedProfileDir, [
      "--server",
      baseUrl,
      "--token",
      alphaPat,
      "sync",
      "--pull-only",
    ]);
    assert.equal(cliScopedPull.ok, true, `CLI folder-scoped pull failed: ${cliScopedPull.stderr}`);
    const cliScopedItems = await runCli(binPath, scopedProfileDir, ["ls", "items"]);
    assert.equal(cliScopedItems.ok, true);
    const cliSyncedIds = cliScopedItems.data.items.map((i) => i.id);
    assert.ok(cliSyncedIds.includes(alphaItemId));
    assert.ok(cliSyncedIds.includes(alphaChildId));
    assert.equal(cliSyncedIds.includes(betaItemId), false);
    assert.equal(cliSyncedIds.includes(rootItemId), false);

    const cliScopedRemoteSearch = await runCli(binPath, scopedProfileDir, [
      "--server",
      baseUrl,
      "--token",
      alphaPat,
      "search",
      "pat-needle",
      "--remote",
    ]);
    assert.equal(cliScopedRemoteSearch.ok, true);
    const cliSearchIds = cliScopedRemoteSearch.data.results.map((r) => r.item_id);
    assert.ok(cliSearchIds.includes(alphaItemId));
    assert.equal(cliSearchIds.includes(betaItemId), false);
    assert.equal(cliSearchIds.includes(rootItemId), false);

    const cliNoSearchRemote = await runCli(binPath, scopedProfileDir, [
      "--server",
      baseUrl,
      "--token",
      roNoSearchPat,
      "search",
      "pat-needle",
      "--remote",
    ]);
    assert.equal(cliNoSearchRemote.ok, false);

    const cliShareBetaDenied = await runCli(binPath, scopedProfileDir, [
      "--server",
      baseUrl,
      "--token",
      alphaPat,
      "share",
      "create",
      betaItemId,
    ]);
    assert.equal(cliShareBetaDenied.ok, false);

    const revokeRes = await httpJson(baseUrl, `/v1/auth/tokens/${alphaPatId}`, {
      method: "DELETE",
      token: ownerToken,
    });
    assert.equal(revokeRes.status, 200);
    assert.equal((await httpJson(baseUrl, "/v1/items", { token: alphaPat })).status, 401);
    assert.equal((await mcpCallTool(baseUrl, alphaPat, "list_folders", {})).status, 401);

    const shortLivedRes = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "short-lived-pat",
        token_type: "pat",
        scopes: ["items:read"],
        expires_in_seconds: 1,
      },
    });
    assert.equal(shortLivedRes.status, 201);
    const shortToken = shortLivedRes.data.token;
    await sleep(1250);
    assert.equal((await httpJson(baseUrl, "/v1/items", { token: shortToken })).status, 401);
    assert.equal((await mcpCallTool(baseUrl, shortToken, "list_folders", {})).status, 401);
  } finally {
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("Live Public Shares (/v1/shares, /s/:slug, typica share) support open, password, raw download, revocation, expiry, and reject e2ee_v1", async () => {
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-shares-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const ownerProfile = path.join(tmpRoot, "owner-profile");
  const anonProfile = path.join(tmpRoot, "anon-profile");
  const fixturesDir = path.join(tmpRoot, "fixtures");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(ownerProfile, { recursive: true });
  fs.mkdirSync(anonProfile, { recursive: true });
  fs.mkdirSync(fixturesDir, { recursive: true });

  let server = null;

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;
    const { ownerToken } = await setupOwnerAndCli(baseUrl, binPath, ownerProfile, "Share E2E");

    const notesFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Shared Docs", is_vault: false },
    });
    const vaultFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Private Vault", is_vault: true },
    });
    assert.equal(notesFolderRes.status, 201);
    assert.equal(vaultFolderRes.status, 201);
    const notesFolderId = notesFolderRes.data.id;
    const vaultFolderId = vaultFolderRes.data.id;

    assert.equal((await runCli(binPath, ownerProfile, ["sync", "--pull-only"])).ok, true);

    const shareBody = "# Public Typica Essay\nShared read-only note.";
    const newNote = await runCli(binPath, ownerProfile, [
      "new",
      "Public Typica Essay",
      "--folder",
      notesFolderId,
      "--content",
      shareBody,
    ]);
    assert.equal(newNote.ok, true);
    const docId = newNote.data.id;

    const pngBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 9, 8, 7, 6]);
    const pngPath = path.join(fixturesDir, "shared-image.png");
    fs.writeFileSync(pngPath, pngBytes);
    const pushPng = await runCli(binPath, ownerProfile, [
      "push",
      pngPath,
      "--title",
      "Shared Graphic",
      "--folder",
      notesFolderId,
    ]);
    assert.equal(pushPng.ok, true);
    const blobItemId = pushPng.data.id;

    assert.equal(
      (
        await runCli(binPath, ownerProfile, [
          "auth",
          "vault-setup",
          "--passphrase",
          VAULT_PASSPHRASE,
          "--interactive-kdf",
          "--sync-remote",
        ])
      ).ok,
      true
    );
    const vaultNote = await runCli(binPath, ownerProfile, [
      "new",
      "Unshareable Secret",
      "--folder",
      vaultFolderId,
      "--content",
      "ConfidentialVaultBody",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(vaultNote.ok, true);
    const vaultItemId = vaultNote.data.id;

    assert.equal((await runCli(binPath, ownerProfile, ["sync"])).ok, true);

    const openShareCli = await runCli(binPath, ownerProfile, [
      "share",
      "create",
      docId,
      "--slug",
      "open-essay-1",
      "--allow-download",
    ]);
    assert.equal(openShareCli.ok, true, `share create failed: ${openShareCli.stderr}`);
    assert.equal(openShareCli.data.slug, "open-essay-1");
    assert.equal(openShareCli.data.has_password, false);
    assert.equal(openShareCli.data.allow_download, true);

    const publicHttp = await httpJson(baseUrl, "/s/open-essay-1");
    assert.equal(publicHttp.status, 200);
    assert.equal(publicHttp.data.item.id, docId);
    assert.equal(publicHttp.data.item.title, "Public Typica Essay");
    assert.equal(publicHttp.data.item.content_inline, shareBody);

    const anonCliGet = await runCli(binPath, anonProfile, [
      "--server",
      baseUrl,
      "share",
      "get",
      "open-essay-1",
    ]);
    assert.equal(anonCliGet.ok, true, `unauthenticated typica share get failed: ${anonCliGet.stderr}`);
    assert.equal(anonCliGet.data.item.id, docId);
    assert.equal(anonCliGet.data.item.content_inline, shareBody);

    const rawDownload = await httpRaw(baseUrl, "/s/open-essay-1?download=1");
    assert.equal(rawDownload.status, 200);
    assert.equal(rawDownload.text, shareBody);

    for (const method of ["POST", "PATCH", "PUT", "DELETE"]) {
      const mutResp = await fetch(`${baseUrl}/s/open-essay-1`, {
        method,
        headers: { "Content-Type": "application/json" },
        body: method === "DELETE" ? undefined : JSON.stringify({ title: "Mutate" }),
      });
      assert.ok(
        mutResp.status === 404 || mutResp.status === 405,
        `Public share ${method} must be rejected, got ${mutResp.status}`
      );
    }

    const blobShareCli = await runCli(binPath, ownerProfile, [
      "share",
      "create",
      blobItemId,
      "--slug",
      "open-png-1",
      "--allow-download",
    ]);
    assert.equal(blobShareCli.ok, true);
    const blobRaw = await httpRaw(baseUrl, "/s/open-png-1?download=1");
    assert.equal(blobRaw.status, 200);
    assert.equal(sha256Hex(blobRaw.body), sha256Hex(pngBytes));
    assert.deepEqual(blobRaw.body, pngBytes);

    const noDlShareCli = await runCli(binPath, ownerProfile, [
      "share",
      "create",
      docId,
      "--slug",
      "nodl-essay-1",
      "--no-download",
    ]);
    assert.equal(noDlShareCli.ok, true);
    assert.equal(noDlShareCli.data.allow_download, false);
    assert.equal((await httpJson(baseUrl, "/s/nodl-essay-1")).status, 200);
    assert.equal((await httpJson(baseUrl, "/s/nodl-essay-1?download=1")).status, 403);

    const sharePassword = "correct-share-passphrase";
    const pwShareCli = await runCli(binPath, ownerProfile, [
      "share",
      "create",
      docId,
      "--slug",
      "locked-essay-1",
      "--password",
      sharePassword,
    ]);
    assert.equal(pwShareCli.ok, true, `password share create failed: ${pwShareCli.stderr}`);
    assert.equal(pwShareCli.data.has_password, true);

    const shareLsCli = await runCli(binPath, ownerProfile, ["share", "ls", "--item", docId]);
    assert.equal(shareLsCli.ok, true);
    assert.ok(shareLsCli.data.shares.some((s) => s.slug === "locked-essay-1" && s.has_password));

    const missingPwHttp = await httpJson(baseUrl, "/s/locked-essay-1");
    assert.equal(missingPwHttp.status, 401);
    assert.ok((missingPwHttp.headers.get("WWW-Authenticate") ?? "").includes("Basic"));

    const anonNoPwCli = await runCli(binPath, anonProfile, [
      "--server",
      baseUrl,
      "share",
      "get",
      "locked-essay-1",
    ]);
    assert.equal(anonNoPwCli.ok, false);

    const wrongPwHeader = await httpJson(baseUrl, "/s/locked-essay-1", {
      headers: { "X-Share-Password": "wrong-password" },
    });
    assert.equal(wrongPwHeader.status, 403);

    const wrongBasic = Buffer.from("share:wrong-password", "utf8").toString("base64");
    const wrongPwBasic = await httpJson(baseUrl, "/s/locked-essay-1", {
      headers: { Authorization: `Basic ${wrongBasic}` },
    });
    assert.equal(wrongPwBasic.status, 403);

    const anonWrongPwCli = await runCli(binPath, anonProfile, [
      "--server",
      baseUrl,
      "share",
      "get",
      "locked-essay-1",
      "--password",
      "wrong-password",
    ]);
    assert.equal(anonWrongPwCli.ok, false);

    const unlockHeader = await httpJson(baseUrl, "/s/locked-essay-1", {
      headers: { "X-Share-Password": sharePassword },
    });
    assert.equal(unlockHeader.status, 200);
    assert.equal(unlockHeader.data.item.id, docId);

    const rightBasic = Buffer.from(`share:${sharePassword}`, "utf8").toString("base64");
    const unlockBasic = await httpJson(baseUrl, "/s/locked-essay-1", {
      headers: { Authorization: `Basic ${rightBasic}` },
    });
    assert.equal(unlockBasic.status, 200);
    assert.equal(unlockBasic.data.item.title, "Public Typica Essay");

    const unlockQuery = await httpJson(
      baseUrl,
      `/s/locked-essay-1?password=${encodeURIComponent(sharePassword)}`
    );
    assert.equal(unlockQuery.status, 200);

    const unlockRaw = await httpRaw(baseUrl, "/s/locked-essay-1?download=1", {
      headers: { "X-Share-Password": sharePassword },
    });
    assert.equal(unlockRaw.status, 200);
    assert.equal(unlockRaw.text, shareBody);

    const anonUnlockCli = await runCli(binPath, anonProfile, [
      "--server",
      baseUrl,
      "share",
      "get",
      "locked-essay-1",
      "--password",
      sharePassword,
    ]);
    assert.equal(anonUnlockCli.ok, true, `CLI share password unlock failed: ${anonUnlockCli.stderr}`);
    assert.equal(anonUnlockCli.data.item.id, docId);
    assert.equal(anonUnlockCli.data.item.content_inline, shareBody);

    const revokeCli = await runCli(binPath, ownerProfile, [
      "share",
      "revoke",
      "open-essay-1",
    ]);
    assert.equal(revokeCli.ok, true);
    assert.ok(revokeCli.data.revoked_at);

    assert.equal((await httpJson(baseUrl, "/s/open-essay-1")).status, 410);
    assert.equal(
      (await runCli(binPath, anonProfile, ["--server", baseUrl, "share", "get", "open-essay-1"]))
        .ok,
      false
    );
    assert.equal((await httpJson(baseUrl, "/s/nonexistent-share-slug")).status, 404);

    const expiringShare = await httpJson(baseUrl, "/v1/shares", {
      method: "POST",
      token: ownerToken,
      body: { item_id: docId, slug: "short-share-1", expires_in_seconds: 1 },
    });
    assert.equal(expiringShare.status, 201);
    await sleep(1250);
    assert.equal((await httpJson(baseUrl, "/s/short-share-1")).status, 410);

    const vaultShareRest = await httpJson(baseUrl, "/v1/shares", {
      method: "POST",
      token: ownerToken,
      body: { item_id: vaultItemId, slug: "blocked-vault-share" },
    });
    assert.equal(vaultShareRest.status, 403);

    const vaultShareCli = await runCli(binPath, ownerProfile, [
      "share",
      "create",
      vaultItemId,
      "--slug",
      "blocked-vault-cli",
    ]);
    assert.equal(vaultShareCli.ok, false);
  } finally {
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("Live Revisions (/v1/items/:id/revisions, restore) and Graph/Backlinks (/v1/graph, [[item-id]]) parity", async () => {
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-revs-graph-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileDir = path.join(tmpRoot, "profile-a");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileDir, { recursive: true });

  let server = null;

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;
    const { ownerToken } = await setupOwnerAndCli(baseUrl, binPath, profileDir, "Revs Graph E2E");

    const folderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Knowledge Graph", is_vault: false },
    });
    assert.equal(folderRes.status, 201);
    const folderId = folderRes.data.id;
    assert.equal((await runCli(binPath, profileDir, ["sync", "--pull-only"])).ok, true);

    const apiPatRes = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "graph-pat",
        token_type: "pat",
        scopes: ["items:read", "items:write", "search"],
      },
    });
    const mcpTokenRes = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "graph-mcp",
        token_type: "mcp",
        scopes: ["items:read", "items:write", "search"],
      },
    });
    assert.equal(apiPatRes.status, 201);
    assert.equal(mcpTokenRes.status, 201);
    const apiPat = apiPatRes.data.token;
    const mcpToken = mcpTokenRes.data.token;

    const targetRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderId,
        kind: "markdown",
        title: "Target Concept",
        content_inline: "Concept definition",
      },
    });
    const embedRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderId,
        kind: "image",
        mime_type: "image/png",
        title: "Diagram Asset",
      },
    });
    assert.equal(targetRes.status, 201);
    assert.equal(embedRes.status, 201);
    const targetId = targetRes.data.id;
    const embedId = embedRes.data.id;

    const sourceRev1 = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderId,
        kind: "markdown",
        title: "Research Draft",
        content_inline: "Rev 1 initial unlinked text",
      },
    });
    assert.equal(sourceRev1.status, 201);
    const sourceId = sourceRev1.data.id;

    const rev2Content = `Rev 2 linking [[${targetId}|Concept Alias]], embed ![[${embedId}]], deep typica://item/${targetId}, dangling [[missing-node]]`;
    const sourceRev2 = await httpJson(baseUrl, `/v1/items/${sourceId}`, {
      method: "PATCH",
      token: apiPat,
      body: {
        base_revision: 1,
        title: "Research Draft v2",
        content_inline: rev2Content,
        tags: ["graph-v2"],
      },
    });
    assert.equal(sourceRev2.status, 200);
    assert.equal(sourceRev2.data.revision, 2);

    const sourceRev3 = await mcpCallTool(baseUrl, mcpToken, "update_item", {
      id: sourceId,
      base_revision: 2,
      mode: "replace",
      title: "Research Draft v3",
      content_inline: "Rev 3 links removed temporarily",
    });
    assert.equal(sourceRev3.isError, false);
    assert.equal(sourceRev3.parsed.revision, 3);

    const graphRev3 = await httpJson(baseUrl, `/v1/graph?folder_id=${folderId}`, {
      token: ownerToken,
    });
    assert.equal(graphRev3.status, 200);
    assert.deepEqual(
      new Set(graphRev3.data.nodes.map((n) => n.id)),
      new Set([targetId, embedId, sourceId])
    );
    assert.equal(graphRev3.data.edges.length, 0);

    const targetBacklinksRev3 = await httpJson(baseUrl, `/v1/items/${targetId}/backlinks`, {
      token: ownerToken,
    });
    assert.equal(targetBacklinksRev3.status, 200);
    assert.equal(targetBacklinksRev3.data.backlinks.length, 0);

    const revsList = await httpJson(baseUrl, `/v1/items/${sourceId}/revisions`, {
      token: ownerToken,
    });
    assert.equal(revsList.status, 200);
    assert.deepEqual(
      revsList.data.revisions.map((r) => ({ revision: r.revision, actor: r.actor })),
      [
        { revision: 3, actor: "mcp:graph-mcp" },
        { revision: 2, actor: "api:graph-pat" },
        { revision: 1, actor: "owner" },
      ]
    );

    const patchConflict = await httpJson(baseUrl, `/v1/items/${sourceId}`, {
      method: "PATCH",
      token: ownerToken,
      body: { base_revision: 2, title: "Stale Patch" },
    });
    assert.equal(patchConflict.status, 409);

    const restoreConflict = await httpJson(baseUrl, `/v1/items/${sourceId}/restore/2`, {
      method: "POST",
      token: ownerToken,
      body: { base_revision: 2 },
    });
    assert.equal(restoreConflict.status, 409);

    const restoreRev2 = await httpJson(baseUrl, `/v1/items/${sourceId}/restore/2`, {
      method: "POST",
      token: ownerToken,
      body: { base_revision: 3 },
    });
    assert.equal(restoreRev2.status, 200);
    assert.equal(restoreRev2.data.revision, 4);
    assert.equal(restoreRev2.data.title, "Research Draft v2");
    assert.equal(restoreRev2.data.content_inline, rev2Content);

    const targetBacklinksRev4 = await httpJson(baseUrl, `/v1/items/${targetId}/backlinks`, {
      token: ownerToken,
    });
    assert.equal(targetBacklinksRev4.status, 200);
    assert.equal(targetBacklinksRev4.data.backlinks.length, 1);
    assert.equal(targetBacklinksRev4.data.backlinks[0].source_item_id, sourceId);
    assert.equal(targetBacklinksRev4.data.backlinks[0].link_type, "reference");
    assert.ok(targetBacklinksRev4.data.backlinks[0].context_snippet.includes(targetId));

    const embedBacklinksRev4 = await httpJson(baseUrl, `/v1/items/${embedId}/backlinks`, {
      token: ownerToken,
    });
    assert.equal(embedBacklinksRev4.status, 200);
    assert.equal(embedBacklinksRev4.data.backlinks.length, 1);
    assert.equal(embedBacklinksRev4.data.backlinks[0].source_item_id, sourceId);
    assert.equal(embedBacklinksRev4.data.backlinks[0].link_type, "embed");

    const graphRev4 = await httpJson(baseUrl, `/v1/graph?folder_id=${folderId}`, {
      token: ownerToken,
    });
    assert.equal(graphRev4.status, 200);
    assert.equal(graphRev4.data.edges.length, 2);
    assert.ok(
      graphRev4.data.edges.some(
        (e) => e.source === sourceId && e.target === targetId && e.link_type === "reference"
      )
    );
    assert.ok(
      graphRev4.data.edges.some(
        (e) => e.source === sourceId && e.target === embedId && e.link_type === "embed"
      )
    );

    const softDelete = await httpJson(baseUrl, `/v1/items/${sourceId}`, {
      method: "DELETE",
      token: ownerToken,
    });
    assert.equal(softDelete.status, 200);

    const graphDeleted = await httpJson(baseUrl, `/v1/graph?folder_id=${folderId}`, {
      token: ownerToken,
    });
    assert.equal(graphDeleted.data.nodes.some((n) => n.id === sourceId), false);
    assert.equal(graphDeleted.data.edges.length, 0);

    const restoreAfterDelete = await httpJson(baseUrl, `/v1/items/${sourceId}/restore/2`, {
      method: "POST",
      token: apiPat,
      body: { base_revision: 5 },
    });
    assert.equal(restoreAfterDelete.status, 200);
    assert.equal(restoreAfterDelete.data.revision, 6);
    assert.equal(restoreAfterDelete.data.deleted_at, null);

    const graphRestored = await httpJson(baseUrl, `/v1/graph?folder_id=${folderId}`, {
      token: ownerToken,
    });
    assert.equal(graphRestored.data.nodes.some((n) => n.id === sourceId), true);
    assert.equal(graphRestored.data.edges.length, 2);

    const revsFinal = await httpJson(baseUrl, `/v1/items/${sourceId}/revisions`, {
      token: ownerToken,
    });
    assert.equal(revsFinal.status, 200);
    assert.equal(revsFinal.data.revisions.length, 5);
    assert.deepEqual(
      revsFinal.data.revisions.map((r) => r.revision),
      [6, 4, 3, 2, 1]
    );
    assert.equal(revsFinal.data.revisions[0].actor, "api:graph-pat");

    const cliPull = await runCli(binPath, profileDir, ["sync", "--pull-only"]);
    assert.equal(cliPull.ok, true, `CLI pull after restore failed: ${cliPull.stderr}`);
    const cliGet = await runCli(binPath, profileDir, ["get", sourceId]);
    assert.equal(cliGet.ok, true, `CLI get restored item failed: ${cliGet.stderr}`);
    assert.equal(cliGet.data.revision, 6);
    assert.equal(cliGet.data.title, "Research Draft v2");
    assert.equal(cliGet.data.content_inline, rev2Content);
  } finally {
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("Live typica-cli folder, tag, delete, revisions, restore, graph, and ai subcommands against wrangler dev", async () => {
  const binPath = buildTypicaCliBinary();
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-cli-cmds-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  const profileDir = path.join(tmpRoot, "profile-cli");
  fs.mkdirSync(persistDir, { recursive: true });
  fs.mkdirSync(profileDir, { recursive: true });

  let server = null;

  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;
    const { ownerToken } = await setupOwnerAndCli(baseUrl, binPath, profileDir, "CLI Subcommands E2E");

    const folderParent = await runCli(binPath, profileDir, [
      "folder",
      "new",
      "CLI Parent",
      "--icon",
      "book",
      "--sort-order",
      "1",
      "--ai-policy",
      "enabled",
    ]);
    assert.equal(folderParent.ok, true, `folder new failed: ${folderParent.stderr}`);
    const parentFolderId = folderParent.data.id;
    assert.equal(folderParent.data.icon, "book");
    assert.equal(folderParent.data.ai_index_policy, "enabled");

    const folderChild = await runCli(binPath, profileDir, [
      "folder",
      "new",
      "CLI Child",
      "--parent",
      parentFolderId,
    ]);
    assert.equal(folderChild.ok, true, `folder new child failed: ${folderChild.stderr}`);
    const childFolderId = folderChild.data.id;
    assert.equal(folderChild.data.parent_id, parentFolderId);

    const folderTemp = await runCli(binPath, profileDir, ["folder", "new", "CLI Temp"]);
    assert.equal(folderTemp.ok, true);
    const tempFolderId = folderTemp.data.id;

    const folderLsParent = await runCli(binPath, profileDir, [
      "folder",
      "ls",
      "--parent",
      parentFolderId,
    ]);
    assert.equal(folderLsParent.ok, true);
    assert.deepEqual(
      folderLsParent.data.folders.map((f) => f.id),
      [childFolderId]
    );

    const folderUpdated = await runCli(binPath, profileDir, [
      "folder",
      "update",
      parentFolderId,
      "--name",
      "CLI Parent Renamed",
      "--clear-icon",
      "--sort-order",
      "7",
      "--ai-policy",
      "inherit",
    ]);
    assert.equal(folderUpdated.ok, true, `folder update failed: ${folderUpdated.stderr}`);
    assert.equal(folderUpdated.data.name, "CLI Parent Renamed");
    assert.equal(folderUpdated.data.icon, null);
    assert.equal(folderUpdated.data.sort_order, 7);
    assert.equal(folderUpdated.data.ai_index_policy, "inherit");

    const folderClearParent = await runCli(binPath, profileDir, [
      "folder",
      "update",
      childFolderId,
      "--clear-parent",
    ]);
    assert.equal(folderClearParent.ok, true);
    assert.equal(folderClearParent.data.parent_id, null);

    const vaultFolder = await runCli(binPath, profileDir, [
      "folder",
      "new",
      "CLI Vault",
      "--vault",
    ]);
    assert.equal(vaultFolder.ok, true);
    assert.equal(vaultFolder.data.is_vault, true);
    const vaultFolderId = vaultFolder.data.id;

    const tagAlpha = await runCli(binPath, profileDir, [
      "tag",
      "new",
      "cli-alpha",
      "--color",
      "#225588",
    ]);
    assert.equal(tagAlpha.ok, true, `tag new failed: ${tagAlpha.stderr}`);
    assert.equal(tagAlpha.data.color, "#225588");

    const tagTemp = await runCli(binPath, profileDir, ["tag", "new", "cli-temp-remove"]);
    assert.equal(tagTemp.ok, true);
    const tempTagId = tagTemp.data.id;

    const tagLs = await runCli(binPath, profileDir, ["tag", "ls", "--query", "cli-"]);
    assert.equal(tagLs.ok, true);
    assert.equal(tagLs.data.tags.length, 2);

    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const remoteFolders = await httpJson(baseUrl, "/v1/folders", { token: ownerToken });
    assert.equal(remoteFolders.status, 200);
    assert.ok(
      remoteFolders.data.folders.some(
        (f) => f.id === parentFolderId && f.name === "CLI Parent Renamed" && f.sort_order === 7
      )
    );
    assert.ok(remoteFolders.data.folders.some((f) => f.id === childFolderId && f.parent_id === null));

    const remoteTags = await httpJson(baseUrl, "/v1/tags?q=cli-", { token: ownerToken });
    assert.equal(remoteTags.status, 200);
    assert.ok(remoteTags.data.tags.some((t) => t.name === "cli-alpha" && t.color === "#225588"));

    const folderRm = await runCli(binPath, profileDir, ["folder", "rm", tempFolderId]);
    assert.equal(folderRm.ok, true);
    assert.equal(folderRm.data.ok, true);
    assert.equal(folderRm.data.permanent, false);

    const tagRm = await runCli(binPath, profileDir, ["tag", "rm", tempTagId]);
    assert.equal(tagRm.ok, true);
    assert.equal(tagRm.data.ok, true);
    assert.equal(tagRm.data.permanent, false);

    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const remoteFoldersAfterRm = await httpJson(baseUrl, "/v1/folders", { token: ownerToken });
    assert.equal(remoteFoldersAfterRm.data.folders.some((f) => f.id === tempFolderId), false);
    const remoteTagsAfterRm = await httpJson(baseUrl, "/v1/tags", { token: ownerToken });
    assert.equal(remoteTagsAfterRm.data.tags.some((t) => t.id === tempTagId), false);

    const targetNote = await runCli(binPath, profileDir, [
      "new",
      "CLI Graph Target",
      "--folder",
      parentFolderId,
      "--content",
      "Target content for graph and AI",
      "--tag",
      "cli-alpha",
    ]);
    assert.equal(targetNote.ok, true);
    const targetId = targetNote.data.id;

    const sourceNote = await runCli(binPath, profileDir, [
      "new",
      "CLI Revision Note",
      "--folder",
      parentFolderId,
      "--content",
      "Revision 1 body",
      "--tag",
      "cli-alpha",
    ]);
    assert.equal(sourceNote.ok, true);
    const sourceId = sourceNote.data.id;

    const softDeleteTarget = await runCli(binPath, profileDir, [
      "new",
      "CLI Soft Delete Me",
      "--folder",
      parentFolderId,
      "--content",
      "Temporary note",
    ]);
    assert.equal(softDeleteTarget.ok, true);
    const softDelId = softDeleteTarget.data.id;

    const permDeleteTarget = await runCli(binPath, profileDir, [
      "new",
      "CLI Permanent Delete Me",
      "--folder",
      parentFolderId,
      "--content",
      "Permanent delete note",
    ]);
    assert.equal(permDeleteTarget.ok, true);
    const permDelId = permDeleteTarget.data.id;

    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const rev2Content = `Revision 2 linking [[${targetId}|Target]]`;
    const editNote = await runCli(binPath, profileDir, [
      "edit",
      sourceId,
      "--title",
      "CLI Revision Note v2",
      "--content",
      rev2Content,
    ]);
    assert.equal(editNote.ok, true);
    assert.equal(editNote.data.revision, 2);
    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const revsCli = await runCli(binPath, profileDir, ["revisions", sourceId]);
    assert.equal(revsCli.ok, true, `revisions failed: ${revsCli.stderr}`);
    assert.equal(revsCli.data.item_id, sourceId);
    assert.equal(revsCli.data.count, 2);
    assert.deepEqual(
      revsCli.data.revisions.map((r) => r.revision),
      [2, 1]
    );

    const restoreRev1 = await runCli(binPath, profileDir, ["restore", sourceId, "1"]);
    assert.equal(restoreRev1.ok, true, `restore 1 failed: ${restoreRev1.stderr}`);
    assert.equal(restoreRev1.data.revision, 3);
    assert.equal(restoreRev1.data.title, "CLI Revision Note");
    assert.equal(restoreRev1.data.content_inline, "Revision 1 body");
    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const remoteAfterRestore1 = await httpJson(baseUrl, `/v1/items/${sourceId}`, {
      token: ownerToken,
    });
    assert.equal(remoteAfterRestore1.status, 200);
    assert.equal(remoteAfterRestore1.data.revision, 3);
    assert.equal(remoteAfterRestore1.data.content_inline, "Revision 1 body");

    const restoreRev2 = await runCli(binPath, profileDir, ["restore", sourceId, "2"]);
    assert.equal(restoreRev2.ok, true, `restore 2 failed: ${restoreRev2.stderr}`);
    assert.equal(restoreRev2.data.revision, 4);
    assert.equal(restoreRev2.data.content_inline, rev2Content);
    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const localGraph = await runCli(binPath, profileDir, ["graph", "--folder", parentFolderId]);
    assert.equal(localGraph.ok, true, `local graph failed: ${localGraph.stderr}`);
    assert.ok(localGraph.data.nodes.some((n) => n.id === sourceId));
    assert.ok(localGraph.data.nodes.some((n) => n.id === targetId));
    assert.ok(
      localGraph.data.edges.some((e) => e.source === sourceId && e.target === targetId)
    );

    const remoteGraph = await runCli(binPath, profileDir, [
      "graph",
      "--remote",
      "--folder",
      parentFolderId,
    ]);
    assert.equal(remoteGraph.ok, true, `remote graph failed: ${remoteGraph.stderr}`);
    assert.ok(remoteGraph.data.nodes.some((n) => n.id === sourceId));
    assert.ok(remoteGraph.data.nodes.some((n) => n.id === targetId));
    assert.ok(
      remoteGraph.data.edges.some((e) => e.source === sourceId && e.target === targetId)
    );

    const aiStatusInit = await runCli(binPath, profileDir, ["ai", "status", targetId]);
    assert.equal(aiStatusInit.ok, true, `ai status failed: ${aiStatusInit.stderr}`);
    assert.equal(aiStatusInit.data.item_id, targetId);
    assert.equal(aiStatusInit.data.ai_enabled, true);

    const aiReindexEnabled = await runCli(binPath, profileDir, ["ai", "reindex", targetId]);
    assert.equal(aiReindexEnabled.ok, true, `ai reindex failed: ${aiReindexEnabled.stderr}`);
    assert.equal(aiReindexEnabled.data.item_id, targetId);

    const aiPolicyDisable = await runCli(binPath, profileDir, ["ai", "policy", "--disable"]);
    assert.equal(aiPolicyDisable.ok, true, `ai policy --disable failed: ${aiPolicyDisable.stderr}`);
    assert.equal(aiPolicyDisable.data.enabled, false);

    const aiPolicyGet = await runCli(binPath, profileDir, ["ai", "policy"]);
    assert.equal(aiPolicyGet.ok, true);
    assert.equal(aiPolicyGet.data.enabled, false);

    const aiStatusDisabled = await runCli(binPath, profileDir, ["ai", "status", targetId]);
    assert.equal(aiStatusDisabled.ok, true);
    assert.equal(aiStatusDisabled.data.ai_enabled, false);
    assert.equal(aiStatusDisabled.data.policy_reason, "global_disabled");

    const aiReindexDisabled = await runCli(binPath, profileDir, ["ai", "reindex", targetId]);
    assert.equal(aiReindexDisabled.ok, true);
    assert.equal(aiReindexDisabled.data.queued, false);
    assert.equal(aiReindexDisabled.data.ai_index_status, "disabled");

    const aiPolicyReenable = await runCli(binPath, profileDir, ["ai", "policy", "--enable"]);
    assert.equal(aiPolicyReenable.ok, true);
    assert.equal(aiPolicyReenable.data.enabled, true);

    assert.equal(
      (
        await runCli(binPath, profileDir, [
          "auth",
          "vault-setup",
          "--passphrase",
          VAULT_PASSPHRASE,
          "--interactive-kdf",
          "--sync-remote",
        ])
      ).ok,
      true
    );
    const vaultItem = await runCli(binPath, profileDir, [
      "new",
      "CLI Vault Secret",
      "--folder",
      vaultFolderId,
      "--content",
      "Never AI Indexed",
      "--vault-passphrase",
      VAULT_PASSPHRASE,
    ]);
    assert.equal(vaultItem.ok, true);
    const vaultAiDenied = await runCli(binPath, profileDir, ["ai", "status", vaultItem.data.id]);
    assert.equal(vaultAiDenied.ok, false);

    const softDeleteRes = await runCli(binPath, profileDir, ["delete", softDelId]);
    assert.equal(softDeleteRes.ok, true, `delete failed: ${softDeleteRes.stderr}`);
    assert.equal(softDeleteRes.data.deleted, true);
    assert.equal(softDeleteRes.data.id, softDelId);
    assert.equal(softDeleteRes.data.permanent, false);

    const permDeleteRes = await runCli(binPath, profileDir, [
      "delete",
      permDelId,
      "--permanent",
    ]);
    assert.equal(permDeleteRes.ok, true, `delete --permanent failed: ${permDeleteRes.stderr}`);
    assert.equal(permDeleteRes.data.deleted, true);
    assert.equal(permDeleteRes.data.id, permDelId);
    assert.equal(permDeleteRes.data.permanent, true);

    assert.equal((await runCli(binPath, profileDir, ["sync"])).ok, true);

    const activeItemsRemote = await httpJson(baseUrl, `/v1/items?folder_id=${parentFolderId}`, {
      token: ownerToken,
    });
    assert.equal(activeItemsRemote.status, 200);
    assert.equal(activeItemsRemote.data.items.some((i) => i.id === softDelId), false);
    assert.equal(activeItemsRemote.data.items.some((i) => i.id === permDelId), false);

    const softDeletedRemote = await httpJson(baseUrl, `/v1/items/${softDelId}`, {
      token: ownerToken,
    });
    assert.equal(softDeletedRemote.status, 200);
    assert.ok(softDeletedRemote.data.deleted_at !== null);

    const permDeletedRemote = await httpJson(baseUrl, `/v1/items/${permDelId}`, {
      token: ownerToken,
    });
    assert.equal(permDeletedRemote.status, 404);
  } finally {
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});
