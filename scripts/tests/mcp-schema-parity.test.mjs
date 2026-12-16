import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import test from "node:test";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const SCHEMA_PATH = path.join(REPO_ROOT, "specs", "mcp-schema.json");
const BACKEND_MCP_SERVER_PATH = path.join(REPO_ROOT, "backend", "src", "mcp", "server.ts");
const BACKEND_MCP_ROUTES_PATH = path.join(REPO_ROOT, "backend", "src", "routes", "mcp.ts");
const BACKEND_ITEM_QUERY_PATH = path.join(REPO_ROOT, "backend", "src", "lib", "item-query.ts");
const BACKEND_HYBRID_SEARCH_PATH = path.join(REPO_ROOT, "backend", "src", "search", "hybrid.ts");
const CORE_DIR = path.join(REPO_ROOT, "core");

const EXPECTED_TOOL_NAMES = [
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
];

const EXPECTED_RESOURCE_URIS = [
  "typica://items/{id}",
  "typica://folders/{id}",
  "typica://recent",
];

function readText(filePath) {
  return fs.readFileSync(filePath, "utf8");
}

function buildTypicaCliBinary() {
  execFileSync("cargo", ["build", "-p", "typica-cli"], {
    cwd: CORE_DIR,
    stdio: "pipe",
  });
  const ext = process.platform === "win32" ? ".exe" : "";
  const binPath = path.join(CORE_DIR, "target", "debug", `typica${ext}`);
  assert.ok(fs.existsSync(binPath), `Expected compiled typica binary at ${binPath}`);
  return binPath;
}

function runCliJson(binPath, envDir, args) {
  const out = execFileSync(
    binPath,
    [
      "--config-dir",
      path.join(envDir, "config"),
      "--db",
      path.join(envDir, "typica.db"),
      "--blobs-dir",
      path.join(envDir, "blobs"),
      "--json",
      ...args,
    ],
    { encoding: "utf8" }
  );
  return JSON.parse(out);
}

class StdioMcpClient {
  constructor(binPath, envDir, extraArgs = []) {
    this.child = spawn(
      binPath,
      [
        "--config-dir",
        path.join(envDir, "config"),
        "--db",
        path.join(envDir, "typica.db"),
        "--blobs-dir",
        path.join(envDir, "blobs"),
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
    this.child.on("exit", (code, signal) => {
      for (const { reject } of this.pending.values()) {
        reject(new Error(`MCP stdio exited early (${code ?? signal}): ${this.stderr}`));
      }
      this.pending.clear();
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
          reject(new Error(`Timed out waiting for stdio MCP response to ${method}: ${this.stderr}`));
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

  notify(method, params) {
    const payload = { jsonrpc: "2.0", method };
    if (params !== undefined) {
      payload.params = params;
    }
    this.child.stdin.write(`${JSON.stringify(payload)}\n`);
  }

  async callTool(name, args) {
    const resp = await this.request("tools/call", { name, arguments: args });
    if (resp.error) {
      return { rpcError: resp.error, isError: true, parsed: null, rawText: null };
    }
    const result = resp.result;
    const rawText = result?.content?.[0]?.text ?? "";
    let parsed = null;
    try {
      parsed = JSON.parse(rawText);
    } catch {
      parsed = null;
    }
    return {
      rpcError: null,
      isError: Boolean(result?.isError),
      parsed,
      rawText,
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

function extractSwitchCases(source, startMarker, endMarker) {
  const startIdx = source.indexOf(startMarker);
  assert.notEqual(startIdx, -1, `Missing marker ${startMarker}`);
  const endIdx = source.indexOf(endMarker, startIdx);
  assert.notEqual(endIdx, -1, `Missing end marker ${endMarker}`);
  const slice = source.slice(startIdx, endIdx);
  return Array.from(slice.matchAll(/\bcase\s+"([a-z_]+)"\s*:/g), (m) => m[1]);
}

function extractTsSchemaObjectKeys(source, schemaVarName) {
  const startRe = new RegExp(`(?:export\\s+)?const ${schemaVarName}\\s*=[\\s\\S]*?\\(\\{`);
  const m = startRe.exec(source);
  assert.ok(m, `Missing Zod schema ${schemaVarName}`);
  let idx = m.index + m[0].length;
  let depth = 1;
  const startIdx = idx;
  while (idx < source.length && depth > 0) {
    const ch = source[idx];
    if (ch === "{") {
      depth += 1;
    } else if (ch === "}") {
      depth -= 1;
    }
    idx += 1;
  }
  assert.equal(depth, 0, `Unclosed Zod schema ${schemaVarName}`);
  const body = source.slice(startIdx, idx - 1);
  const after = source.slice(idx);
  const isStrict = /^\)\s*\.strict\(\)/.test(after);
  const keys = [];
  let braceDepth = 0;
  for (const line of body.split(/\r?\n/)) {
    if (braceDepth === 0) {
      const km = line.match(/^\s*([a-z0-9_]+):/);
      if (km) {
        keys.push(km[1]);
      }
    }
    for (const ch of line) {
      if (ch === "{") {
        braceDepth += 1;
      } else if (ch === "}") {
        braceDepth -= 1;
      }
    }
  }
  return { keys, isStrict };
}

test("specs/mcp-schema.json defines canonical tools, resources, templates, and non-destructive metadata", () => {
  const schema = JSON.parse(readText(SCHEMA_PATH));
  assert.equal(schema.protocolVersion, "2025-03-26");
  assert.deepEqual(schema.serverInfo, { name: "typica", version: "0.1.0" });

  assert.deepEqual(
    schema.tools.map((t) => t.name),
    EXPECTED_TOOL_NAMES
  );
  for (const tool of schema.tools) {
    assert.ok(Array.isArray(tool.requiredScopes) && tool.requiredScopes.length > 0, `${tool.name} missing requiredScopes`);
    assert.equal(tool.inputSchema.type, "object", `${tool.name} inputSchema must be object`);
    assert.equal(tool.inputSchema.additionalProperties, false, `${tool.name} must set additionalProperties: false`);
  }

  const deleteTool = schema.tools.find((t) => t.name === "delete_item");
  assert.equal(deleteTool.annotations.destructiveHint, false);
  assert.equal(deleteTool.inputSchema.properties.permanent, undefined);

  assert.deepEqual(
    schema.resources.map((r) => r.uri),
    EXPECTED_RESOURCE_URIS
  );
  for (const resource of schema.resources) {
    assert.equal(resource.mimeType, "application/json");
    assert.deepEqual(resource.requiredScopes, ["items:read"]);
  }

  assert.deepEqual(
    schema.resourceTemplates.map((t) => t.uriTemplate),
    ["typica://items/{id}", "typica://folders/{id}"]
  );
  for (const tmpl of schema.resourceTemplates) {
    assert.equal(tmpl.mimeType, "application/json");
  }
});

test("backend/src/mcp/ matches specs/mcp-schema.json tools, input schemas, resources, and vault guardrails", () => {
  const schema = JSON.parse(readText(SCHEMA_PATH));
  const serverTs = readText(BACKEND_MCP_SERVER_PATH);
  const routesTs = readText(BACKEND_MCP_ROUTES_PATH);
  const itemQueryTs = readText(BACKEND_ITEM_QUERY_PATH);
  const hybridSearchTs = readText(BACKEND_HYBRID_SEARCH_PATH);

  assert.ok(serverTs.includes('import mcpSchema from "../../../specs/mcp-schema.json"'));
  assert.ok(serverTs.includes("protocolVersion: mcpSchema.protocolVersion"));
  assert.ok(serverTs.includes("serverInfo: mcpSchema.serverInfo"));
  assert.ok(serverTs.includes("tools: mcpSchema.tools.map"));
  assert.ok(serverTs.includes("mcpSchema.resources"));
  assert.ok(serverTs.includes("resourceTemplates: mcpSchema.resourceTemplates"));
  assert.ok(routesTs.includes("handleMcpJsonRpcRequest"));
  assert.ok(routesTs.includes("requireAuth()"));

  const implementedCases = extractSwitchCases(serverTs, "switch (name)", "async function readMcpResource");
  assert.deepEqual(new Set(implementedCases), new Set(EXPECTED_TOOL_NAMES));

  const schemaByName = new Map(schema.tools.map((t) => [t.name, t]));

  const backendZodSchemas = [
    ["get_item", serverTs, "getItemArgsSchema", []],
    ["list_items", serverTs, "listItemsArgsSchema", []],
    ["list_folders", serverTs, "listFoldersArgsSchema", []],
    ["list_tags", serverTs, "listTagsArgsSchema", []],
    ["create_item", serverTs, "createItemArgsSchema", []],
    ["update_item", serverTs, "updateItemArgsSchema", []],
    ["delete_item", serverTs, "deleteItemArgsSchema", []],
    ["get_backlinks", serverTs, "itemIdArgsSchema", []],
    ["list_revisions", serverTs, "listRevisionsArgsSchema", []],
    ["restore_revision", serverTs, "restoreRevisionArgsSchema", []],
    [
      "read_item_slice",
      serverTs,
      "readSliceArgsSchema",
      extractTsSchemaObjectKeys(itemQueryTs, "itemQuerySchema").keys,
    ],
  ];

  for (const [toolName, src, varName, inheritedKeys] of backendZodSchemas) {
    const specProps = Object.keys(schemaByName.get(toolName).inputSchema.properties);
    const extracted = extractTsSchemaObjectKeys(src, varName);
    const actualKeys = Array.from(new Set([...inheritedKeys, ...extracted.keys]));
    assert.deepEqual(
      new Set(actualKeys),
      new Set(specProps),
      `backend ${varName} properties for ${toolName} must match specs/mcp-schema.json`
    );
    assert.ok(
      extracted.isStrict,
      `backend ${varName} for ${toolName} must call .strict() to enforce additionalProperties: false`
    );
  }

  const searchSpec = schemaByName.get("search_items").inputSchema;
  const searchMcp = extractTsSchemaObjectKeys(serverTs, "searchItemsArgsSchema");
  assert.ok(
    searchMcp.isStrict,
    "backend/src/mcp/server.ts must define strict searchItemsArgsSchema matching specs/mcp-schema.json"
  );
  assert.deepEqual(
    new Set(searchMcp.keys),
    new Set(Object.keys(searchSpec.properties)),
    "backend searchItemsArgsSchema keys must match specs/mcp-schema.json"
  );
  assert.ok(
    hybridSearchTs.includes('z.enum(["hybrid", "keyword", "semantic"])'),
    "hybrid search mode enum must match specs/mcp-schema.json"
  );

  assert.ok(serverTs.includes('if (uri === "typica://recent")'));
  assert.ok(serverTs.includes("typica:\\/\\/items\\/([^/]+)"));
  assert.ok(serverTs.includes("typica:\\/\\/folders\\/([^/]+)"));
  assert.ok(
    serverTs.includes('if (row.encryption_mode !== "none")') &&
      serverTs.includes("i.encryption_mode = 'none'") &&
      serverTs.includes("folder.is_vault === 1") &&
      serverTs.includes("permanent: false"),
    "backend MCP server must enforce vault isolation and soft-delete only"
  );
});

test("core/crates/typica-cli (typica mcp --stdio) matches specs/mcp-schema.json tools, resources, and vault guardrails", async () => {
  const schema = JSON.parse(readText(SCHEMA_PATH));
  const binPath = buildTypicaCliBinary();
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "typica-mcp-parity-"));

  try {
    const client = new StdioMcpClient(binPath, tmpDir);
    try {
      const init = await client.request("initialize", {
        protocolVersion: schema.protocolVersion,
        capabilities: {},
        clientInfo: { name: "mcp-schema-parity", version: "1.0.0" },
      });
      assert.equal(init.result.protocolVersion, schema.protocolVersion);
      assert.deepEqual(init.result.serverInfo, schema.serverInfo);
      client.notify("notifications/initialized");

      const toolsResp = await client.request("tools/list");
      const actualTools = toolsResp.result?.tools ?? [];
      assert.deepEqual(
        actualTools.map((t) => t.name),
        schema.tools.map((t) => t.name),
        "typica mcp --stdio tools/list names must match specs/mcp-schema.json"
      );

      for (const specTool of schema.tools) {
        const actualTool = actualTools.find((t) => t.name === specTool.name);
        assert.ok(actualTool, `Missing tool ${specTool.name}`);
        assert.equal(
          actualTool.annotations?.readOnlyHint,
          specTool.annotations?.readOnlyHint,
          `${specTool.name} readOnlyHint mismatch`
        );
        if (specTool.annotations?.destructiveHint !== undefined) {
          assert.equal(
            actualTool.annotations?.destructiveHint,
            specTool.annotations.destructiveHint,
            `${specTool.name} destructiveHint mismatch`
          );
        }
        assert.deepEqual(
          actualTool.inputSchema,
          specTool.inputSchema,
          `${specTool.name} inputSchema in typica mcp --stdio must match specs/mcp-schema.json`
        );
      }

      const resListResp = await client.request("resources/list");
      assert.deepEqual(
        resListResp.result?.resources,
        schema.resources
          .filter((r) => !r.uri.includes("{"))
          .map((r) => ({
            uri: r.uri,
            name: r.name,
            description: r.description,
            mimeType: r.mimeType,
          })),
        "typica mcp --stdio resources/list must match specs/mcp-schema.json"
      );

      const tplListResp = await client.request("resources/templates/list");
      assert.deepEqual(
        tplListResp.result?.resourceTemplates,
        schema.resourceTemplates,
        "typica mcp --stdio resources/templates/list must match specs/mcp-schema.json"
      );

      const createdMd = await client.callTool("create_item", {
        kind: "markdown",
        title: "Parity Note",
        content_inline: "Line 1\nLine 2\nLine 3",
        tags: ["parity"],
      });
      assert.equal(createdMd.isError, false, `create_item failed: ${createdMd.rawText}`);
      const mdId = createdMd.parsed.id;
      assert.ok(mdId);

      const createdDefaultTitle = await client.callTool("create_item", {
        kind: "plaintext",
      });
      assert.equal(
        createdDefaultTitle.isError,
        false,
        `create_item with kind only must succeed per specs/mcp-schema.json: ${createdDefaultTitle.rawText}`
      );

      const badExtraArg = await client.callTool("get_item", {
        id: mdId,
        extra_unknown_key: true,
      });
      assert.equal(badExtraArg.rpcError?.code, -32602, "additionalProperties: false must reject unknown args");

      const badDeletePerm = await client.callTool("delete_item", {
        id: mdId,
        permanent: true,
      });
      assert.equal(badDeletePerm.rpcError?.code, -32602, "delete_item must reject permanent argument");

      const gotMd = await client.callTool("get_item", {
        id: mdId,
        offset: 0,
        limit: 6,
      });
      assert.equal(gotMd.isError, false, `get_item failed: ${gotMd.rawText}`);
      assert.equal(gotMd.parsed.content_inline, "Line 1");
      assert.equal(gotMd.parsed.truncated, true);
      assert.equal(gotMd.parsed.next_offset, 6);

      const slicedLines = await client.callTool("read_item_slice", {
        id: mdId,
        mode: "lines",
        start_line: 2,
        end_line: 3,
      });
      assert.equal(slicedLines.isError, false, `read_item_slice lines failed: ${slicedLines.rawText}`);
      assert.equal(slicedLines.parsed.text, "Line 2\nLine 3");

      const updatedRange = await client.callTool("update_item", {
        id: mdId,
        base_revision: 1,
        mode: "replace_range",
        start_line: 2,
        end_line: 2,
        content: "Line 2 Edited",
      });
      assert.equal(updatedRange.isError, false, `update_item replace_range failed: ${updatedRange.rawText}`);
      assert.equal(updatedRange.parsed.revision, 2);
      assert.equal(updatedRange.parsed.content_inline, "Line 1\nLine 2 Edited\nLine 3");

      const createdJsonl = await client.callTool("create_item", {
        kind: "jsonl",
        title: "Events",
        content_inline: '{"lvl":"info","n":1}\n{"lvl":"error","n":2}\n{"lvl":"error","n":3}',
      });
      assert.equal(createdJsonl.isError, false);
      const slicedJsonl = await client.callTool("read_item_slice", {
        id: createdJsonl.parsed.id,
        mode: "jsonl",
        fields: ["n"],
        filters: [{ field: "lvl", op: "eq", value: "error" }],
        offset: 0,
        limit: 1,
      });
      assert.equal(slicedJsonl.isError, false, `read_item_slice jsonl failed: ${slicedJsonl.rawText}`);
      assert.deepEqual(slicedJsonl.parsed.rows, [{ n: 2 }]);

      const createdJson = await client.callTool("create_item", {
        kind: "json",
        title: "Config",
        content_inline: '{"theme":"light","count":1}',
      });
      assert.equal(createdJson.isError, false);
      const patchedJson = await client.callTool("update_item", {
        id: createdJson.parsed.id,
        mode: "json_patch",
        patch: [{ op: "replace", path: "/theme", value: "dark" }],
      });
      assert.equal(patchedJson.isError, false, `update_item json_patch failed: ${patchedJson.rawText}`);
      const slicedJson = await client.callTool("read_item_slice", {
        id: createdJson.parsed.id,
        mode: "jsonpath",
        jsonpath: "$.theme",
      });
      assert.equal(slicedJson.isError, false);
      assert.deepEqual(slicedJson.parsed.matches, ["dark"]);

      const searchRes = await client.callTool("search_items", {
        query: "Edited",
        mode: "keyword",
        kind: ["markdown"],
        tags: ["parity"],
      });
      assert.equal(searchRes.isError, false, `search_items failed: ${searchRes.rawText}`);
      assert.equal(searchRes.parsed.results[0].item_id, mdId);

      const listTagsRes = await client.callTool("list_tags", { q: "par" });
      assert.equal(listTagsRes.isError, false);
      assert.ok(listTagsRes.parsed.tags.some((t) => t.name === "parity"));

      const listRevsRes = await client.callTool("list_revisions", { id: mdId, limit: 10 });
      assert.equal(listRevsRes.isError, false);
      assert.equal(listRevsRes.parsed.revisions.length, 2);

      const restoredRes = await client.callTool("restore_revision", {
        id: mdId,
        revision: 1,
        base_revision: 2,
      });
      assert.equal(restoredRes.isError, false);
      assert.equal(restoredRes.parsed.revision, 3);

      const readItemRes = await client.request("resources/read", {
        uri: `typica://items/${mdId}`,
      });
      assert.equal(readItemRes.result.contents[0].mimeType, "application/json");
      const readItemJson = JSON.parse(readItemRes.result.contents[0].text);
      assert.equal(readItemJson.id, mdId);
      assert.equal(readItemJson.title, "Parity Note");
      assert.equal(readItemJson.content_inline, "Line 1\nLine 2\nLine 3");

      const readRecentRes = await client.request("resources/read", {
        uri: "typica://recent",
      });
      assert.equal(readRecentRes.result.contents[0].mimeType, "application/json");
      const readRecentJson = JSON.parse(readRecentRes.result.contents[0].text);
      assert.ok(Array.isArray(readRecentJson.items));
      assert.ok(readRecentJson.items.some((i) => i.id === mdId));

      const readRootFolder = await client.request("resources/read", {
        uri: "typica://folders/root",
      });
      assert.equal(readRootFolder.result.contents[0].mimeType, "application/json");
      const readFolderJson = JSON.parse(readRootFolder.result.contents[0].text);
      assert.ok(Array.isArray(readFolderJson.items));
      assert.ok(readFolderJson.items.some((i) => i.id === mdId));

      const delRes = await client.callTool("delete_item", { id: mdId });
      assert.equal(delRes.isError, false);
      assert.equal(delRes.parsed.permanent, false);
    } finally {
      await client.close();
    }

    runCliJson(binPath, tmpDir, [
      "auth",
      "vault-setup",
      "--passphrase",
      "vault-parity-pass",
      "--interactive-kdf",
    ]);
    const vaultItem = runCliJson(binPath, tmpDir, [
      "new",
      "Vault Parity Secret",
      "--encrypt",
      "--content",
      "SecretVaultPhrase77",
      "--vault-passphrase",
      "vault-parity-pass",
    ]);
    const vaultItemId = vaultItem.id;

    const lockedClient = new StdioMcpClient(binPath, tmpDir);
    try {
      await lockedClient.request("initialize", {});
      const lockedSearch = await lockedClient.callTool("search_items", {
        query: "SecretVaultPhrase77",
      });
      assert.equal(lockedSearch.parsed.results.length, 0);
      const lockedGet = await lockedClient.callTool("get_item", { id: vaultItemId });
      assert.equal(lockedGet.isError, true);
      const lockedRes = await lockedClient.request("resources/read", {
        uri: `typica://items/${vaultItemId}`,
      });
      assert.ok(lockedRes.error);
    } finally {
      await lockedClient.close();
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
