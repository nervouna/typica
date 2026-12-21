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
const OPENAPI_PATH = path.join(REPO_ROOT, "specs", "openapi.yaml");
const BOOTSTRAP_SECRET = "e2e-openapi-contract-bootstrap-secret";
const OWNER_PASSWORD = "correct-horse-battery-staple";
const NEW_OWNER_PASSWORD = "correct-horse-battery-staple-v2";

function splitFlowTopLevel(inner) {
  const parts = [];
  let current = "";
  let quote = null;
  let depthBrace = 0;
  let depthBracket = 0;
  for (let i = 0; i < inner.length; i += 1) {
    const ch = inner[i];
    if (quote !== null) {
      current += ch;
      if (ch === "\\" && quote === '"' && i + 1 < inner.length) {
        current += inner[i + 1];
        i += 1;
      } else if (ch === quote) {
        quote = null;
      }
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      current += ch;
      continue;
    }
    if (ch === "{") {
      depthBrace += 1;
      current += ch;
      continue;
    }
    if (ch === "}") {
      depthBrace -= 1;
      current += ch;
      continue;
    }
    if (ch === "[") {
      depthBracket += 1;
      current += ch;
      continue;
    }
    if (ch === "]") {
      depthBracket -= 1;
      current += ch;
      continue;
    }
    if (ch === "," && depthBrace === 0 && depthBracket === 0) {
      parts.push(current.trim());
      current = "";
      continue;
    }
    current += ch;
  }
  if (current.trim().length > 0) {
    parts.push(current.trim());
  }
  return parts;
}

function splitKeyValue(text) {
  let quote = null;
  let depthBrace = 0;
  let depthBracket = 0;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i];
    if (quote !== null) {
      if (ch === "\\" && quote === '"' && i + 1 < text.length) {
        i += 1;
      } else if (ch === quote) {
        quote = null;
      }
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      continue;
    }
    if (ch === "{") {
      depthBrace += 1;
      continue;
    }
    if (ch === "}") {
      depthBrace -= 1;
      continue;
    }
    if (ch === "[") {
      depthBracket += 1;
      continue;
    }
    if (ch === "]") {
      depthBracket -= 1;
      continue;
    }
    if (ch === ":" && depthBrace === 0 && depthBracket === 0) {
      const next = text[i + 1];
      if (next === undefined || next === " " || next === "\t") {
        return {
          key: text.slice(0, i).trim(),
          rest: text.slice(i + 1).trim(),
        };
      }
    }
  }
  return null;
}

function parseQuotedString(raw) {
  const quote = raw[0];
  if (quote === "'") {
    return raw.slice(1, -1).replace(/''/g, "'");
  }
  return JSON.parse(raw);
}

function parseYamlKey(rawKey) {
  if (
    (rawKey.startsWith('"') && rawKey.endsWith('"')) ||
    (rawKey.startsWith("'") && rawKey.endsWith("'"))
  ) {
    return parseQuotedString(rawKey);
  }
  return rawKey;
}

function parseScalarOrFlow(raw) {
  const trimmed = raw.trim();
  if (trimmed === "" || trimmed === "null" || trimmed === "~") {
    return null;
  }
  if (trimmed === "true") {
    return true;
  }
  if (trimmed === "false") {
    return false;
  }
  if (
    (trimmed.startsWith('"') && trimmed.endsWith('"')) ||
    (trimmed.startsWith("'") && trimmed.endsWith("'"))
  ) {
    return parseQuotedString(trimmed);
  }
  if (trimmed.startsWith("[") && trimmed.endsWith("]")) {
    const inner = trimmed.slice(1, -1).trim();
    if (inner === "") {
      return [];
    }
    return splitFlowTopLevel(inner).map((item) => parseScalarOrFlow(item));
  }
  if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
    const inner = trimmed.slice(1, -1).trim();
    if (inner === "") {
      return {};
    }
    const obj = {};
    for (const entry of splitFlowTopLevel(inner)) {
      const kv = splitKeyValue(entry);
      assert.ok(kv, `Invalid YAML flow object entry: ${entry}`);
      obj[parseYamlKey(kv.key)] = parseScalarOrFlow(kv.rest);
    }
    return obj;
  }
  if (/^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$/.test(trimmed)) {
    return Number(trimmed);
  }
  return trimmed;
}

export function parseOpenApiYaml(yamlText) {
  const rawLines = yamlText.split(/\r?\n/);
  const lines = [];
  for (let i = 0; i < rawLines.length; i += 1) {
    const raw = rawLines[i];
    if (raw.trim() === "") {
      continue;
    }
    const indent = raw.match(/^ */)[0].length;
    lines.push({ indent, text: raw.slice(indent), lineNumber: i + 1 });
  }

  let index = 0;

  function parseBlock(minIndent) {
    assert.ok(index < lines.length, "Unexpected end of YAML");
    if (lines[index].text === "-" || lines[index].text.startsWith("- ")) {
      return parseSequence(lines[index].indent);
    }
    return parseMapping(minIndent);
  }

  function parseSequence(seqIndent) {
    const arr = [];
    while (index < lines.length) {
      const line = lines[index];
      if (line.indent < seqIndent) {
        break;
      }
      if (line.indent !== seqIndent || (line.text !== "-" && !line.text.startsWith("- "))) {
        break;
      }
      const afterDash = line.text === "-" ? "" : line.text.slice(2).trim();
      index += 1;
      if (afterDash === "") {
        if (index < lines.length && lines[index].indent > seqIndent) {
          arr.push(parseBlock(lines[index].indent));
        } else {
          arr.push(null);
        }
        continue;
      }
      const inlineKv = splitKeyValue(afterDash);
      if (inlineKv && !afterDash.startsWith("{") && !afterDash.startsWith("[")) {
        const obj = {};
        const key = parseYamlKey(inlineKv.key);
        if (inlineKv.rest !== "") {
          obj[key] = parseScalarOrFlow(inlineKv.rest);
        } else if (index < lines.length && lines[index].indent > seqIndent + 2) {
          obj[key] = parseBlock(lines[index].indent);
        } else if (index < lines.length && lines[index].indent > seqIndent && (lines[index].text === "-" || lines[index].text.startsWith("- "))) {
          obj[key] = parseSequence(lines[index].indent);
        } else {
          obj[key] = null;
        }
        const itemIndent = seqIndent + 2;
        while (index < lines.length) {
          const nextLine = lines[index];
          if (nextLine.indent < itemIndent) {
            break;
          }
          if (nextLine.indent === itemIndent && (nextLine.text === "-" || nextLine.text.startsWith("- "))) {
            break;
          }
          const nextKv = splitKeyValue(nextLine.text);
          assert.ok(nextKv, `Invalid YAML mapping inside sequence at line ${nextLine.lineNumber}`);
          index += 1;
          const nextKey = parseYamlKey(nextKv.key);
          if (nextKv.rest !== "") {
            obj[nextKey] = parseScalarOrFlow(nextKv.rest);
          } else if (index < lines.length && lines[index].indent > nextLine.indent) {
            obj[nextKey] = parseBlock(lines[index].indent);
          } else {
            obj[nextKey] = null;
          }
        }
        arr.push(obj);
        continue;
      }
      arr.push(parseScalarOrFlow(afterDash));
    }
    return arr;
  }

  function parseMapping(mapIndent) {
    const obj = {};
    while (index < lines.length) {
      const line = lines[index];
      if (line.indent < mapIndent) {
        break;
      }
      if (line.indent > mapIndent) {
        break;
      }
      if (line.text === "-" || line.text.startsWith("- ")) {
        break;
      }
      const kv = splitKeyValue(line.text);
      assert.ok(kv, `Invalid YAML mapping at line ${line.lineNumber}: ${line.text}`);
      index += 1;
      const key = parseYamlKey(kv.key);
      if (kv.rest !== "") {
        obj[key] = parseScalarOrFlow(kv.rest);
      } else if (index < lines.length && lines[index].indent > mapIndent) {
        obj[key] = parseBlock(lines[index].indent);
      } else {
        obj[key] = null;
      }
    }
    return obj;
  }

  return parseBlock(lines[0].indent);
}

export function resolveSchemaRef(spec, ref) {
  assert.ok(typeof ref === "string" && ref.startsWith("#/"), `Unsupported $ref: ${ref}`);
  const parts = ref
    .slice(2)
    .split("/")
    .map((p) => p.replace(/~1/g, "/").replace(/~0/g, "~"));
  let current = spec;
  for (const part of parts) {
    assert.ok(
      current !== null && typeof current === "object" && Object.prototype.hasOwnProperty.call(current, part),
      `Unresolved $ref ${ref} at segment "${part}"`
    );
    current = current[part];
  }
  return current;
}

function matchesSchemaType(typeName, value) {
  switch (typeName) {
    case "null":
      return value === null;
    case "boolean":
      return typeof value === "boolean";
    case "integer":
      return typeof value === "number" && Number.isInteger(value);
    case "number":
      return typeof value === "number" && Number.isFinite(value);
    case "string":
      return typeof value === "string";
    case "array":
      return Array.isArray(value);
    case "object":
      return value !== null && typeof value === "object" && !Array.isArray(value);
    default:
      return false;
  }
}

export function validateOpenApiSchema(spec, rawSchema, value, jsonPath = "$") {
  const errors = [];
  if (!rawSchema || typeof rawSchema !== "object") {
    return errors;
  }

  const schema = rawSchema.$ref ? resolveSchemaRef(spec, rawSchema.$ref) : rawSchema;

  if (Array.isArray(schema.oneOf)) {
    const branchErrors = schema.oneOf.map((branch, idx) =>
      validateOpenApiSchema(spec, branch, value, `${jsonPath}<oneOf[${idx}]>`)
    );
    const matches = branchErrors.filter((errs) => errs.length === 0).length;
    if (matches !== 1) {
      errors.push(
        `${jsonPath}: expected exactly 1 oneOf branch to match, got ${matches} (${branchErrors
          .map((e) => e[0] ?? "ok")
          .join(" | ")})`
      );
    }
    return errors;
  }

  if (Array.isArray(schema.anyOf)) {
    const branchErrors = schema.anyOf.map((branch, idx) =>
      validateOpenApiSchema(spec, branch, value, `${jsonPath}<anyOf[${idx}]>`)
    );
    const matches = branchErrors.filter((errs) => errs.length === 0).length;
    if (matches < 1) {
      errors.push(`${jsonPath}: expected at least 1 anyOf branch to match`);
    }
    return errors;
  }

  if (Array.isArray(schema.allOf)) {
    for (let i = 0; i < schema.allOf.length; i += 1) {
      errors.push(...validateOpenApiSchema(spec, schema.allOf[i], value, jsonPath));
    }
  }

  if (schema.nullable === true && value === null) {
    return errors;
  }

  if (schema.type !== undefined) {
    const allowedTypes = Array.isArray(schema.type) ? schema.type : [schema.type];
    const isBinary = schema.format === "binary" && (Buffer.isBuffer(value) || value instanceof Uint8Array);
    const typeMatched =
      allowedTypes.some((t) => matchesSchemaType(t, value)) ||
      (allowedTypes.includes("string") && isBinary);
    if (!typeMatched) {
      const actualKind = value === null ? "null" : Array.isArray(value) ? "array" : typeof value;
      errors.push(`${jsonPath}: expected type ${JSON.stringify(schema.type)}, got ${actualKind} (${JSON.stringify(value)})`);
      return errors;
    }
  }

  if (Object.prototype.hasOwnProperty.call(schema, "const")) {
    if (value !== schema.const) {
      errors.push(`${jsonPath}: expected const ${JSON.stringify(schema.const)}, got ${JSON.stringify(value)}`);
    }
  }

  if (Array.isArray(schema.enum)) {
    if (!schema.enum.includes(value)) {
      errors.push(`${jsonPath}: expected one of ${JSON.stringify(schema.enum)}, got ${JSON.stringify(value)}`);
    }
  }

  if (typeof value === "string") {
    if (typeof schema.minLength === "number" && value.length < schema.minLength) {
      errors.push(`${jsonPath}: string length ${value.length} < minLength ${schema.minLength}`);
    }
    if (typeof schema.maxLength === "number" && value.length > schema.maxLength) {
      errors.push(`${jsonPath}: string length ${value.length} > maxLength ${schema.maxLength}`);
    }
    if (typeof schema.pattern === "string" && !new RegExp(schema.pattern).test(value)) {
      errors.push(`${jsonPath}: string ${JSON.stringify(value)} does not match /${schema.pattern}/`);
    }
  }

  if (typeof value === "number") {
    if (typeof schema.minimum === "number" && value < schema.minimum) {
      errors.push(`${jsonPath}: number ${value} < minimum ${schema.minimum}`);
    }
    if (typeof schema.maximum === "number" && value > schema.maximum) {
      errors.push(`${jsonPath}: number ${value} > maximum ${schema.maximum}`);
    }
  }

  if (Array.isArray(value)) {
    if (typeof schema.minItems === "number" && value.length < schema.minItems) {
      errors.push(`${jsonPath}: array length ${value.length} < minItems ${schema.minItems}`);
    }
    if (typeof schema.maxItems === "number" && value.length > schema.maxItems) {
      errors.push(`${jsonPath}: array length ${value.length} > maxItems ${schema.maxItems}`);
    }
    if (schema.items) {
      for (let i = 0; i < value.length; i += 1) {
        errors.push(...validateOpenApiSchema(spec, schema.items, value[i], `${jsonPath}[${i}]`));
      }
    }
  }

  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    const props = schema.properties ?? {};
    if (Array.isArray(schema.required)) {
      for (const reqKey of schema.required) {
        if (!Object.prototype.hasOwnProperty.call(value, reqKey)) {
          errors.push(`${jsonPath}: missing required property "${reqKey}"`);
        }
      }
    }
    for (const [propKey, propSchema] of Object.entries(props)) {
      if (Object.prototype.hasOwnProperty.call(value, propKey)) {
        errors.push(...validateOpenApiSchema(spec, propSchema, value[propKey], `${jsonPath}.${propKey}`));
      }
    }
    if (schema.additionalProperties === false) {
      for (const actualKey of Object.keys(value)) {
        if (!Object.prototype.hasOwnProperty.call(props, actualKey)) {
          errors.push(`${jsonPath}: unexpected additional property "${actualKey}"`);
        }
      }
    } else if (
      schema.additionalProperties &&
      typeof schema.additionalProperties === "object" &&
      Object.keys(schema.additionalProperties).length > 0
    ) {
      for (const actualKey of Object.keys(value)) {
        if (!Object.prototype.hasOwnProperty.call(props, actualKey)) {
          errors.push(
            ...validateOpenApiSchema(
              spec,
              schema.additionalProperties,
              value[actualKey],
              `${jsonPath}.${actualKey}`
            )
          );
        }
      }
    }
  }

  return errors;
}

export function assertOpenApiSchema(spec, schemaOrRef, value, label) {
  const errors = validateOpenApiSchema(spec, schemaOrRef, value, "$");
  assert.equal(
    errors.length,
    0,
    `${label} failed OpenAPI schema validation:\n${errors.join("\n")}`
  );
}

export function assertEndpointResponse(spec, method, routePath, status, body, options = {}) {
  const pathSpec = spec.paths?.[routePath];
  assert.ok(pathSpec, `OpenAPI spec missing path ${routePath}`);
  const opSpec = pathSpec[method.toLowerCase()];
  assert.ok(opSpec, `OpenAPI spec missing operation ${method.toUpperCase()} ${routePath}`);
  const statusStr = String(status);
  const respSpec = opSpec.responses?.[statusStr];
  assert.ok(respSpec, `OpenAPI spec missing response ${statusStr} for ${method.toUpperCase()} ${routePath}`);

  const mediaType = options.mediaType ?? "application/json";
  const specSchema = respSpec.content?.[mediaType]?.schema;
  if (specSchema) {
    assertOpenApiSchema(
      spec,
      specSchema,
      body,
      `${method.toUpperCase()} ${routePath} (${statusStr} ${mediaType})`
    );
  }
  if (options.fallbackSchema) {
    assertOpenApiSchema(
      spec,
      options.fallbackSchema,
      body,
      `${method.toUpperCase()} ${routePath} (${statusStr} contract)`
    );
  }
}

const FALLBACK_SCHEMAS = {
  authTokenIssued: {
    type: "object",
    required: ["owner", "token", "token_id", "token_type", "scopes", "expires_at"],
    properties: {
      owner: {
        type: "object",
        required: ["username"],
        properties: { username: { type: "string" } },
      },
      token: { type: "string", minLength: 10 },
      token_id: { type: "string", minLength: 1 },
      token_type: { type: "string", enum: ["session"] },
      scopes: { type: "array", items: { type: "string" }, minItems: 1 },
      expires_at: { type: ["integer", "null"] },
    },
  },
  authLogout: {
    type: "object",
    required: ["ok", "revoked", "token_id", "revoked_at"],
    properties: {
      ok: { type: "boolean", const: true },
      revoked: { type: "boolean", const: true },
      token_id: { type: "string" },
      revoked_at: { type: "integer" },
    },
  },
  authTokenCreate: {
    type: "object",
    required: ["id", "name", "token", "token_type", "scopes", "folder_scope", "expires_at", "created_at"],
    properties: {
      id: { type: "string" },
      name: { type: "string" },
      token: { type: "string", minLength: 10 },
      token_type: { type: "string", enum: ["session", "pat", "mcp"] },
      scopes: { type: "array", items: { type: "string" } },
      folder_scope: { type: ["array", "null"], items: { type: "string" } },
      expires_at: { type: ["integer", "null"] },
      created_at: { type: "integer" },
    },
  },
  authTokenList: {
    type: "object",
    required: ["tokens"],
    properties: {
      tokens: {
        type: "array",
        items: {
          type: "object",
          required: ["id", "name", "token_type", "scopes", "folder_scope", "expires_at", "last_used_at", "revoked_at", "created_at"],
          properties: {
            id: { type: "string" },
            name: { type: "string" },
            token_type: { type: "string", enum: ["session", "pat", "mcp"] },
            scopes: { type: "array", items: { type: "string" } },
            folder_scope: { type: ["array", "null"], items: { type: "string" } },
            expires_at: { type: ["integer", "null"] },
            last_used_at: { type: ["integer", "null"] },
            revoked_at: { type: ["integer", "null"] },
            created_at: { type: "integer" },
          },
        },
      },
    },
  },
  authTokenRevoke: {
    type: "object",
    required: ["ok", "id", "revoked_at"],
    properties: {
      ok: { type: "boolean", const: true },
      id: { type: "string" },
      revoked_at: { type: "integer" },
    },
  },
  authVaultParams: {
    type: "object",
    required: ["configured", "vault_kdf_salt", "vault_key_check", "updated_at"],
    properties: {
      configured: { type: "boolean" },
      vault_kdf_salt: { type: ["string", "null"] },
      vault_key_check: { type: ["string", "null"] },
      updated_at: { type: "integer" },
    },
  },
  authVaultSetup: {
    type: "object",
    required: ["configured", "vault_kdf_salt", "vault_key_check", "updated_at", "rekeyed_revisions"],
    properties: {
      configured: { type: "boolean", const: true },
      vault_kdf_salt: { type: "string" },
      vault_key_check: { type: "string" },
      updated_at: { type: "integer" },
      rekeyed_revisions: { type: "integer", minimum: 0 },
    },
  },
  authPasswordUpdate: {
    type: "object",
    required: ["ok", "updated_at", "revoked_sessions"],
    properties: {
      ok: { type: "boolean", const: true },
      updated_at: { type: "integer" },
      revoked_sessions: { type: "integer", minimum: 0 },
    },
  },
  entityDelete: {
    type: "object",
    required: ["ok", "id", "permanent", "deleted_at"],
    properties: {
      ok: { type: "boolean", const: true },
      id: { type: "string" },
      permanent: { type: "boolean" },
      deleted_at: { type: "integer" },
    },
  },
  itemsList: {
    type: "object",
    required: ["items", "total", "limit", "offset"],
    properties: {
      items: {
        type: "array",
        items: { $ref: "#/components/schemas/SyncDeltaItem" },
      },
      total: { type: "integer", minimum: 0 },
      limit: { type: "integer", minimum: 1 },
      offset: { type: "integer", minimum: 0 },
    },
  },
  itemRevisions: {
    type: "object",
    required: ["item_id", "revisions"],
    properties: {
      item_id: { type: "string" },
      revisions: {
        type: "array",
        items: {
          type: "object",
          required: [
            "id",
            "item_id",
            "revision",
            "kind",
            "mime_type",
            "title",
            "content_inline",
            "blob_sha256",
            "metadata",
            "encryption_mode",
            "encryption_meta",
            "actor",
            "created_at",
          ],
          properties: {
            id: { type: "string" },
            item_id: { type: "string" },
            revision: { type: "integer", minimum: 1 },
            kind: { type: ["string", "null"] },
            mime_type: { type: ["string", "null"] },
            title: { type: "string" },
            content_inline: { type: ["string", "null"] },
            blob_sha256: { type: ["string", "null"] },
            metadata: { type: "object" },
            encryption_mode: { type: "string", enum: ["none", "e2ee_v1"] },
            encryption_meta: { type: ["object", "null"] },
            actor: { type: "string" },
            created_at: { type: "integer" },
          },
        },
      },
    },
  },
  itemBacklinks: {
    type: "object",
    required: ["item_id", "backlinks", "outgoing_links"],
    properties: {
      item_id: { type: "string" },
      backlinks: { type: "array", items: { type: "object" } },
      outgoing_links: { type: "array", items: { type: "object" } },
    },
  },
  itemQueryLines: {
    type: "object",
    required: ["item_id", "kind", "mode", "total_lines", "start_line", "end_line", "lines", "text"],
    properties: {
      item_id: { type: "string" },
      kind: { $ref: "#/components/schemas/ItemKind" },
      mode: { type: "string", const: "lines" },
      total_lines: { type: "integer", minimum: 0 },
      start_line: { type: "integer", minimum: 1 },
      end_line: { type: "integer", minimum: 0 },
      lines: { type: "array", items: { type: "string" } },
      text: { type: "string" },
    },
  },
  itemQueryJsonpath: {
    type: "object",
    required: ["item_id", "kind", "mode", "jsonpath", "matches", "count"],
    properties: {
      item_id: { type: "string" },
      kind: { $ref: "#/components/schemas/ItemKind" },
      mode: { type: "string", const: "jsonpath" },
      jsonpath: { type: "string" },
      matches: { type: "array" },
      count: { type: "integer", minimum: 0 },
    },
  },
  itemQueryJsonl: {
    type: "object",
    required: ["item_id", "kind", "mode", "total_rows", "matched_rows", "offset", "limit", "rows"],
    properties: {
      item_id: { type: "string" },
      kind: { $ref: "#/components/schemas/ItemKind" },
      mode: { type: "string", const: "jsonl" },
      total_rows: { type: "integer", minimum: 0 },
      matched_rows: { type: "integer", minimum: 0 },
      offset: { type: "integer", minimum: 0 },
      limit: { type: "integer", minimum: 1 },
      rows: { type: "array" },
    },
  },
  graphResponse: {
    type: "object",
    required: ["nodes", "edges"],
    properties: {
      nodes: {
        type: "array",
        items: {
          type: "object",
          required: ["id", "title", "kind", "folder_id", "pinned", "updated_at"],
          properties: {
            id: { type: "string" },
            title: { type: "string" },
            kind: { $ref: "#/components/schemas/ItemKind" },
            folder_id: { type: ["string", "null"] },
            pinned: { type: "boolean" },
            updated_at: { type: "integer" },
          },
        },
      },
      edges: {
        type: "array",
        items: {
          type: "object",
          required: ["source", "target", "link_type", "context_snippet"],
          properties: {
            source: { type: "string" },
            target: { type: "string" },
            link_type: { type: "string" },
            context_snippet: { type: ["string", "null"] },
          },
        },
      },
    },
  },
  shareObject: {
    type: "object",
    required: ["slug", "item_id", "has_password", "expires_at", "allow_download", "created_at", "revoked_at", "share_url"],
    properties: {
      slug: { type: "string" },
      item_id: { type: "string" },
      has_password: { type: "boolean" },
      expires_at: { type: ["integer", "null"] },
      allow_download: { type: "boolean" },
      created_at: { type: "integer" },
      revoked_at: { type: ["integer", "null"] },
      share_url: { type: "string" },
    },
  },
  shareList: {
    type: "object",
    required: ["shares"],
    properties: {
      shares: {
        type: "array",
        items: {
          type: "object",
          required: ["slug", "item_id", "has_password", "expires_at", "allow_download", "created_at", "revoked_at", "share_url"],
        },
      },
    },
  },
  shareRevoke: {
    type: "object",
    required: ["ok", "slug", "revoked_at"],
    properties: {
      ok: { type: "boolean", const: true },
      slug: { type: "string" },
      revoked_at: { type: "integer" },
    },
  },
  blobUpload: {
    type: "object",
    required: ["sha256", "r2_key", "byte_size", "mime_type", "deduplicated"],
    properties: {
      sha256: { type: "string", pattern: "^[0-9a-f]{64}$" },
      r2_key: { type: "string" },
      byte_size: { type: "integer", minimum: 0 },
      mime_type: { type: "string" },
      deduplicated: { type: "boolean" },
    },
  },
  blobCommit: {
    type: "object",
    required: ["sha256", "r2_key", "mime_type", "byte_size", "is_encrypted", "thumb_r2_key", "created_at", "deduplicated"],
    properties: {
      sha256: { type: "string", pattern: "^[0-9a-f]{64}$" },
      r2_key: { type: "string" },
      mime_type: { type: "string" },
      byte_size: { type: "integer", minimum: 0 },
      is_encrypted: { type: "boolean" },
      thumb_r2_key: { type: ["string", "null"] },
      created_at: { type: "integer" },
      deduplicated: { type: "boolean" },
    },
  },
  blobThumbUpload: {
    type: "object",
    required: ["sha256", "thumb_r2_key", "byte_size", "mime_type", "etag"],
    properties: {
      sha256: { type: "string", pattern: "^[0-9a-f]{64}$" },
      thumb_r2_key: { type: "string" },
      byte_size: { type: "integer", minimum: 1 },
      mime_type: { type: "string" },
      etag: { type: "string" },
    },
  },
  blobMultipartCreate: {
    type: "object",
    required: ["deduplicated", "exists", "upload_id", "key", "r2_key", "sha256"],
    properties: {
      deduplicated: { type: "boolean" },
      exists: { type: "boolean" },
      upload_id: { type: ["string", "null"] },
      key: { type: "string" },
      r2_key: { type: "string" },
      sha256: { type: "string", pattern: "^[0-9a-f]{64}$" },
    },
  },
  blobMultipartPart: {
    type: "object",
    required: ["part_number", "etag"],
    properties: {
      part_number: { type: "integer", minimum: 1, maximum: 10000 },
      etag: { type: "string", minLength: 1 },
    },
  },
  blobMultipartComplete: {
    type: "object",
    required: ["sha256", "r2_key", "byte_size", "mime_type"],
    properties: {
      sha256: { type: "string", pattern: "^[0-9a-f]{64}$" },
      r2_key: { type: "string" },
      byte_size: { type: "integer", minimum: 0 },
      mime_type: { type: "string" },
    },
  },
  blobMultipartAbort: {
    type: "object",
    required: ["aborted", "upload_id", "sha256", "r2_key"],
    properties: {
      aborted: { type: "boolean", const: true },
      upload_id: { type: "string" },
      sha256: { type: "string", pattern: "^[0-9a-f]{64}$" },
      r2_key: { type: "string" },
    },
  },
  oauthProtectedResource: {
    type: "object",
    required: ["resource", "authorization_servers", "scopes_supported", "bearer_methods_supported", "resource_name"],
    properties: {
      resource: { type: "string" },
      authorization_servers: { type: "array", items: { type: "string" }, minItems: 1 },
      scopes_supported: { type: "array", items: { type: "string" }, minItems: 1 },
      bearer_methods_supported: { type: "array", items: { type: "string" } },
      resource_name: { type: "string" },
    },
  },
  oauthAuthServer: {
    type: "object",
    required: [
      "issuer",
      "authorization_endpoint",
      "token_endpoint",
      "registration_endpoint",
      "revocation_endpoint",
      "scopes_supported",
      "response_types_supported",
      "grant_types_supported",
      "code_challenge_methods_supported",
    ],
    properties: {
      issuer: { type: "string" },
      authorization_endpoint: { type: "string" },
      token_endpoint: { type: "string" },
      registration_endpoint: { type: "string" },
      revocation_endpoint: { type: "string" },
      scopes_supported: { type: "array", items: { type: "string" } },
      response_types_supported: { type: "array", items: { type: "string" } },
      grant_types_supported: { type: "array", items: { type: "string" } },
      code_challenge_methods_supported: { type: "array", items: { type: "string" } },
    },
  },
  oauthRegister: {
    type: "object",
    required: ["client_id", "client_id_issued_at", "client_name", "redirect_uris", "grant_types", "response_types", "token_endpoint_auth_method", "scope"],
    properties: {
      client_id: { type: "string" },
      client_id_issued_at: { type: "integer" },
      client_name: { type: "string" },
      redirect_uris: { type: "array", items: { type: "string" } },
      grant_types: { type: "array", items: { type: "string" } },
      response_types: { type: "array", items: { type: "string" } },
      token_endpoint_auth_method: { type: "string", enum: ["none", "client_secret_post", "client_secret_basic"] },
      scope: { type: "string" },
    },
  },
  oauthToken: {
    type: "object",
    required: ["access_token", "token_type", "expires_in", "refresh_token", "scope"],
    properties: {
      access_token: { type: "string" },
      token_type: { type: "string", const: "Bearer" },
      expires_in: { type: "integer", minimum: 1 },
      refresh_token: { type: "string" },
      scope: { type: "string" },
    },
  },
  oauthRevoke: {
    type: "object",
    required: ["ok", "revoked"],
    properties: {
      ok: { type: "boolean", const: true },
      revoked: { type: "boolean", const: true },
    },
  },
};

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
    redirect: options.redirect ?? "follow",
  });
  const buf = Buffer.from(await resp.arrayBuffer());
  return { status: resp.status, body: buf, text: buf.toString("utf8"), headers: resp.headers };
}

async function postForm(url, body) {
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
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: params.toString(),
  });
}

function sha256Hex(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function createPkcePair() {
  const verifier = crypto.randomBytes(32).toString("base64url");
  const challenge = crypto.createHash("sha256").update(verifier).digest("base64url");
  return { verifier, challenge };
}

test("OpenAPI 3.1 schema parser and validator resolve $refs, unions, enums, nested objects, and fail on schema drift", () => {
  const spec = parseOpenApiYaml(fs.readFileSync(OPENAPI_PATH, "utf8"));
  assert.equal(spec.openapi, "3.1.0");
  for (const name of [
    "HealthResponse",
    "Folder",
    "Tag",
    "ItemDetail",
    "HybridSearchResponse",
    "AiReindexStatusResponse",
    "AiReindexEnqueueResponse",
    "ConfigEntry",
    "SyncDeltaResponse",
    "SyncPushResponse",
    "JsonRpcResponse",
    "JsonRpcErrorResponse",
  ]) {
    assert.ok(spec.components?.schemas?.[name], `Missing component schema ${name}`);
  }

  assertEndpointResponse(spec, "GET", "/health", 200, { status: "ok", d1: "ok" });

  assert.throws(() => {
    assertEndpointResponse(spec, "GET", "/health", 200, { status: "ok" });
  }, /missing required property "d1"/);

  assert.throws(() => {
    assertEndpointResponse(spec, "GET", "/health", 200, { status: "degraded", d1: "ok" });
  }, /expected one of/);

  assert.throws(() => {
    assertEndpointResponse(spec, "GET", "/health", 418, { status: "ok", d1: "ok" });
  }, /missing response 418/);

  assert.throws(() => {
    assertEndpointResponse(spec, "POST", "/v1/folders", 201, {
      id: "f1",
      parent_id: 123,
      name: "Bad Parent Type",
      icon: null,
      sort_order: 0,
      is_vault: 1,
      ai_index_policy: "unknown",
      created_at: 1,
      updated_at: 1,
      deleted_at: null,
    });
  }, /expected type \["string","null"\][\s\S]*expected type "boolean"[\s\S]*expected one of/);

  assert.throws(() => {
    assertEndpointResponse(spec, "POST", "/v1/search", 200, {
      query: "test",
      mode_requested: "hybrid",
      mode_used: "fts5_only",
      degraded: true,
      total: 1,
      limit: 20,
      offset: 0,
      results: [
        {
          item_id: "i1",
          title: "Missing snippet",
          kind: "invalid_kind",
          mime_type: "text/plain",
          folder_id: null,
          score: 0.5,
          fts_rank: 1,
          vector_rank: null,
          vector_score: null,
          tags: [42],
          created_at: 1,
          updated_at: 1,
        },
      ],
    });
  }, /missing required property "snippet"[\s\S]*results\[0\]\.kind[\s\S]*results\[0\]\.tags\[0\]/);

  assert.throws(() => {
    assertEndpointResponse(spec, "POST", "/v1/blobs/presign", 200, {
      exists: false,
      deduplicated: false,
      sha256: "a".repeat(64),
      r2_key: "blobs/aa/aa/" + "a".repeat(64),
      upload_method: "POST",
      upload_url: null,
      commit_url: "/v1/blobs/commit",
    });
  }, /expected one of \["PUT","MULTIPART",null\]/);

  assert.throws(() => {
    assertEndpointResponse(spec, "POST", "/mcp", 200, {
      jsonrpc: "2.0",
      id: 1,
      result: {},
      error: { code: -32600, message: "both result and error" },
    });
  }, /expected exactly 1 oneOf branch to match, got 2/);

  assert.throws(() => {
    assertOpenApiSchema(
      spec,
      {
        type: "object",
        required: ["ok"],
        additionalProperties: false,
        properties: { ok: { type: "boolean" } },
      },
      { ok: true, extra: "drift" },
      "strict-object"
    );
  }, /unexpected additional property "extra"/);
});

test("Live wrangler dev HTTP responses conform to specs/openapi.yaml across all endpoint groups", async () => {
  const spec = parseOpenApiYaml(fs.readFileSync(OPENAPI_PATH, "utf8"));
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "typica-e2e-openapi-"));
  const persistDir = path.join(tmpRoot, "wrangler-persist");
  fs.mkdirSync(persistDir, { recursive: true });

  let server = null;
  try {
    server = await startWranglerServer(persistDir);
    const baseUrl = server.baseUrl;

    const health = await httpJson(baseUrl, "/health");
    assert.equal(health.status, 200);
    assertEndpointResponse(spec, "GET", "/health", health.status, health.data);

    const v1Health = await httpJson(baseUrl, "/v1/health");
    assert.equal(v1Health.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/health", v1Health.status, v1Health.data);

    const setupRes = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: { username: "owner", password: OWNER_PASSWORD, device_name: "OpenAPI Contract" },
    });
    assert.equal(setupRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/auth/setup", setupRes.status, setupRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authTokenIssued,
    });
    const ownerToken = setupRes.data.token;

    const dupSetupRes = await httpJson(baseUrl, "/v1/auth/setup", {
      method: "POST",
      headers: { "X-Bootstrap-Secret": BOOTSTRAP_SECRET },
      body: { username: "owner", password: OWNER_PASSWORD },
    });
    assert.equal(dupSetupRes.status, 409);
    assertEndpointResponse(spec, "POST", "/v1/auth/setup", dupSetupRes.status, dupSetupRes.data);

    const loginRes = await httpJson(baseUrl, "/v1/auth/login/password", {
      method: "POST",
      body: { username: "owner", password: OWNER_PASSWORD, device_name: "Second Session" },
    });
    assert.equal(loginRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/auth/login/password", loginRes.status, loginRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authTokenIssued,
    });
    const secondSessionToken = loginRes.data.token;

    const badLoginRes = await httpJson(baseUrl, "/v1/auth/login/password", {
      method: "POST",
      body: { username: "owner", password: "wrong-password-123" },
    });
    assert.equal(badLoginRes.status, 401);
    assertEndpointResponse(spec, "POST", "/v1/auth/login/password", badLoginRes.status, badLoginRes.data);

    const passkeysRes = await httpJson(baseUrl, "/v1/auth/passkeys", { token: ownerToken });
    assert.equal(passkeysRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/auth/passkeys", passkeysRes.status, passkeysRes.data);

    const patCreateRes = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "contract-pat",
        token_type: "pat",
        scopes: ["items:read", "items:write", "search", "ai:read"],
      },
    });
    assert.equal(patCreateRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/auth/tokens", patCreateRes.status, patCreateRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authTokenCreate,
    });
    const patId1 = patCreateRes.data.id;

    const patCreate2Res = await httpJson(baseUrl, "/v1/auth/tokens", {
      method: "POST",
      token: ownerToken,
      body: {
        name: "contract-mcp",
        token_type: "mcp",
        scopes: ["items:read", "items:write", "search", "ai:read"],
      },
    });
    assert.equal(patCreate2Res.status, 201);
    const patId2 = patCreate2Res.data.id;
    const mcpToken = patCreate2Res.data.token;

    const listTokensRes = await httpJson(baseUrl, "/v1/auth/tokens", { token: ownerToken });
    assert.equal(listTokensRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/auth/tokens", listTokensRes.status, listTokensRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authTokenList,
    });

    const vaultParamsBefore = await httpJson(baseUrl, "/v1/auth/vault/params", { token: ownerToken });
    assert.equal(vaultParamsBefore.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/auth/vault/params", vaultParamsBefore.status, vaultParamsBefore.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authVaultParams,
    });

    const vaultSetupRes = await httpJson(baseUrl, "/v1/auth/vault/setup", {
      method: "PUT",
      token: ownerToken,
      body: {
        vault_kdf_salt: "0123456789abcdef0123456789abcdef",
        vault_key_check: "fedcba9876543210fedcba9876543210",
      },
    });
    assert.equal(vaultSetupRes.status, 200);
    assertEndpointResponse(spec, "PUT", "/v1/auth/vault/setup", vaultSetupRes.status, vaultSetupRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authVaultSetup,
    });

    const vaultParamsAfter = await httpJson(baseUrl, "/v1/auth/vault/params", { token: ownerToken });
    assert.equal(vaultParamsAfter.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/auth/vault/params", vaultParamsAfter.status, vaultParamsAfter.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authVaultParams,
    });

    const createFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Contract Folder", is_vault: false, ai_index_policy: "enabled" },
    });
    assert.equal(createFolderRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/folders", createFolderRes.status, createFolderRes.data);
    const folderId = createFolderRes.data.id;

    const createTempFolderRes = await httpJson(baseUrl, "/v1/folders", {
      method: "POST",
      token: ownerToken,
      body: { name: "Temp Folder", is_vault: false },
    });
    assert.equal(createTempFolderRes.status, 201);
    const tempFolderId = createTempFolderRes.data.id;

    const listFoldersRes = await httpJson(baseUrl, "/v1/folders", { token: ownerToken });
    assert.equal(listFoldersRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/folders", listFoldersRes.status, listFoldersRes.data);

    const patchFolderRes = await httpJson(baseUrl, `/v1/folders/${folderId}`, {
      method: "PATCH",
      token: ownerToken,
      body: { name: "Contract Folder Renamed", sort_order: 2 },
    });
    assert.equal(patchFolderRes.status, 200);
    assertEndpointResponse(spec, "PATCH", "/v1/folders/{id}", patchFolderRes.status, patchFolderRes.data);

    const delFolderRes = await httpJson(baseUrl, `/v1/folders/${tempFolderId}`, {
      method: "DELETE",
      token: ownerToken,
    });
    assert.equal(delFolderRes.status, 200);
    assertEndpointResponse(spec, "DELETE", "/v1/folders/{id}", delFolderRes.status, delFolderRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.entityDelete,
    });

    const createTagRes = await httpJson(baseUrl, "/v1/tags", {
      method: "POST",
      token: ownerToken,
      body: { name: "contract-tag", color: "#336699" },
    });
    assert.equal(createTagRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/tags", createTagRes.status, createTagRes.data);

    const createTempTagRes = await httpJson(baseUrl, "/v1/tags", {
      method: "POST",
      token: ownerToken,
      body: { name: "temp-contract-tag" },
    });
    assert.equal(createTempTagRes.status, 201);
    const tempTagId = createTempTagRes.data.id;

    const listTagsRes = await httpJson(baseUrl, "/v1/tags", { token: ownerToken });
    assert.equal(listTagsRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/tags", listTagsRes.status, listTagsRes.data);

    const delTagRes = await httpJson(baseUrl, `/v1/tags/${tempTagId}`, {
      method: "DELETE",
      token: ownerToken,
    });
    assert.equal(delTagRes.status, 200);
    assertEndpointResponse(spec, "DELETE", "/v1/tags/{id}", delTagRes.status, delTagRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.entityDelete,
    });

    const blobBytes = Buffer.from("OpenAPI contract blob payload 0123456789abcdef", "utf8");
    const blobSha = sha256Hex(blobBytes);
    const presignPutRes = await httpJson(baseUrl, "/v1/blobs/presign", {
      method: "POST",
      token: ownerToken,
      body: { sha256: blobSha, mime_type: "text/plain", byte_size: blobBytes.byteLength },
    });
    assert.equal(presignPutRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/blobs/presign", presignPutRes.status, presignPutRes.data);

    const presignMultipartRes = await httpJson(baseUrl, "/v1/blobs/presign", {
      method: "POST",
      token: ownerToken,
      body: {
        sha256: sha256Hex(Buffer.from("large-multipart-marker", "utf8")),
        mime_type: "application/octet-stream",
        byte_size: 25 * 1024 * 1024,
      },
    });
    assert.equal(presignMultipartRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/blobs/presign", presignMultipartRes.status, presignMultipartRes.data);

    const uploadBlobRes = await httpRaw(baseUrl, `/v1/blobs/upload/${blobSha}`, {
      method: "PUT",
      token: ownerToken,
      headers: { "Content-Type": "text/plain" },
      body: blobBytes,
    });
    assert.equal(uploadBlobRes.status, 201);
    assertEndpointResponse(
      spec,
      "PUT",
      "/v1/blobs/upload/{sha256}",
      uploadBlobRes.status,
      JSON.parse(uploadBlobRes.text),
      { fallbackSchema: FALLBACK_SCHEMAS.blobUpload }
    );

    const commitBlobRes = await httpJson(baseUrl, "/v1/blobs/commit", {
      method: "POST",
      token: ownerToken,
      body: { sha256: blobSha, mime_type: "text/plain", byte_size: blobBytes.byteLength },
    });
    assert.equal(commitBlobRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/blobs/commit", commitBlobRes.status, commitBlobRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.blobCommit,
    });

    const presignDedupRes = await httpJson(baseUrl, "/v1/blobs/presign", {
      method: "POST",
      token: ownerToken,
      body: { sha256: blobSha, mime_type: "text/plain", byte_size: blobBytes.byteLength },
    });
    assert.equal(presignDedupRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/blobs/presign", presignDedupRes.status, presignDedupRes.data);

    const thumbBytes = Buffer.from([0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]);
    const putThumbRes = await httpRaw(baseUrl, `/v1/blobs/thumb/${blobSha}`, {
      method: "PUT",
      token: ownerToken,
      headers: { "Content-Type": "image/webp" },
      body: thumbBytes,
    });
    assert.equal(putThumbRes.status, 201);
    assertEndpointResponse(
      spec,
      "PUT",
      "/v1/blobs/thumb/{sha256}",
      putThumbRes.status,
      JSON.parse(putThumbRes.text),
      { fallbackSchema: FALLBACK_SCHEMAS.blobThumbUpload }
    );

    const getThumbRes = await httpRaw(baseUrl, `/v1/blobs/${blobSha}/thumb`, { token: ownerToken });
    assert.equal(getThumbRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/blobs/{sha256}/thumb", getThumbRes.status, getThumbRes.body, {
      mediaType: "image/webp",
    });
    assert.deepEqual(getThumbRes.body, thumbBytes);

    const getBlobFullRes = await httpRaw(baseUrl, `/v1/blobs/${blobSha}`, { token: ownerToken });
    assert.equal(getBlobFullRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/blobs/{sha256}", getBlobFullRes.status, getBlobFullRes.body, {
      mediaType: "application/octet-stream",
    });
    assert.deepEqual(getBlobFullRes.body, blobBytes);

    const getBlobRangeRes = await httpRaw(baseUrl, `/v1/blobs/${blobSha}`, {
      token: ownerToken,
      headers: { Range: "bytes=0-6" },
    });
    assert.equal(getBlobRangeRes.status, 206);
    assertEndpointResponse(spec, "GET", "/v1/blobs/{sha256}", getBlobRangeRes.status, getBlobRangeRes.body, {
      mediaType: "application/octet-stream",
    });
    assert.equal(getBlobRangeRes.text, "OpenAPI");

    const badBlobRangeRes = await httpRaw(baseUrl, `/v1/blobs/${blobSha}`, {
      token: ownerToken,
      headers: { Range: "bytes=99999-100000" },
    });
    assert.equal(badBlobRangeRes.status, 416);
    assertEndpointResponse(spec, "GET", "/v1/blobs/{sha256}", badBlobRangeRes.status, null);

    const mpBytes = Buffer.from("multipart-contract-blob-bytes", "utf8");
    const mpSha = sha256Hex(mpBytes);
    const mpCreateRes = await httpJson(baseUrl, "/v1/blobs/multipart/create", {
      method: "POST",
      token: ownerToken,
      body: { sha256: mpSha, mime_type: "application/octet-stream", byte_size: mpBytes.byteLength },
    });
    assert.equal(mpCreateRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/blobs/multipart/create", mpCreateRes.status, mpCreateRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.blobMultipartCreate,
    });
    const mpUploadId = mpCreateRes.data.upload_id;

    const mpPartRes = await httpRaw(
      baseUrl,
      `/v1/blobs/multipart/${encodeURIComponent(mpUploadId)}/part/1?sha256=${mpSha}`,
      {
        method: "PUT",
        token: ownerToken,
        headers: { "Content-Type": "application/octet-stream" },
        body: mpBytes,
      }
    );
    assert.equal(mpPartRes.status, 200);
    const mpPartJson = JSON.parse(mpPartRes.text);
    assertEndpointResponse(
      spec,
      "PUT",
      "/v1/blobs/multipart/{uploadId}/part/{partNumber}",
      mpPartRes.status,
      mpPartJson,
      { fallbackSchema: FALLBACK_SCHEMAS.blobMultipartPart }
    );

    const mpCompleteRes = await httpJson(
      baseUrl,
      `/v1/blobs/multipart/${encodeURIComponent(mpUploadId)}/complete`,
      {
        method: "POST",
        token: ownerToken,
        body: {
          sha256: mpSha,
          parts: [{ part_number: 1, etag: mpPartJson.etag }],
          mime_type: "application/octet-stream",
          byte_size: mpBytes.byteLength,
        },
      }
    );
    assert.equal(mpCompleteRes.status, 200);
    assertEndpointResponse(
      spec,
      "POST",
      "/v1/blobs/multipart/{uploadId}/complete",
      mpCompleteRes.status,
      mpCompleteRes.data,
      { fallbackSchema: FALLBACK_SCHEMAS.blobMultipartComplete }
    );

    const abortSha = sha256Hex(Buffer.from("multipart-abort-bytes", "utf8"));
    const mpAbortCreateRes = await httpJson(baseUrl, "/v1/blobs/multipart/create", {
      method: "POST",
      token: ownerToken,
      body: { sha256: abortSha, mime_type: "application/octet-stream", byte_size: 21 },
    });
    assert.equal(mpAbortCreateRes.status, 201);
    const mpAbortRes = await httpJson(
      baseUrl,
      `/v1/blobs/multipart/${encodeURIComponent(mpAbortCreateRes.data.upload_id)}?sha256=${abortSha}`,
      { method: "DELETE", token: ownerToken }
    );
    assert.equal(mpAbortRes.status, 200);
    assertEndpointResponse(spec, "DELETE", "/v1/blobs/multipart/{uploadId}", mpAbortRes.status, mpAbortRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.blobMultipartAbort,
    });

    const targetItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderId,
        kind: "markdown",
        title: "Contract Target",
        content_inline: "Target needle line 1\nTarget needle line 2",
        tags: ["contract-tag"],
      },
    });
    assert.equal(targetItemRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/items", targetItemRes.status, targetItemRes.data);
    const targetItemId = targetItemRes.data.id;

    const sourceItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderId,
        kind: "markdown",
        title: "Contract Source",
        content_inline: `Line 1\nLinks to [[${targetItemId}|Target]]\nLine 3`,
        tags: ["contract-tag"],
      },
    });
    assert.equal(sourceItemRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/items", sourceItemRes.status, sourceItemRes.data);
    const sourceItemId = sourceItemRes.data.id;

    const jsonItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderId,
        kind: "json",
        title: "Contract JSON",
        content_inline: JSON.stringify({ ok: true, count: 7 }),
      },
    });
    assert.equal(jsonItemRes.status, 201);
    const jsonItemId = jsonItemRes.data.id;

    const jsonlItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderId,
        kind: "jsonl",
        title: "Contract JSONL",
        content_inline: '{"lvl":"info","n":1}\n{"lvl":"error","n":2}',
      },
    });
    assert.equal(jsonlItemRes.status, 201);
    const jsonlItemId = jsonlItemRes.data.id;

    const blobItemRes = await httpJson(baseUrl, "/v1/items", {
      method: "POST",
      token: ownerToken,
      body: {
        folder_id: folderId,
        kind: "file",
        mime_type: "text/plain",
        title: "Contract Blob Item",
        blob_sha256: blobSha,
      },
    });
    assert.equal(blobItemRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/items", blobItemRes.status, blobItemRes.data);

    const listItemsRes = await httpJson(baseUrl, `/v1/items?folder_id=${folderId}`, {
      token: ownerToken,
    });
    assert.equal(listItemsRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/items", listItemsRes.status, listItemsRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.itemsList,
    });

    const getItemRes = await httpJson(baseUrl, `/v1/items/${sourceItemId}`, { token: ownerToken });
    assert.equal(getItemRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/items/{id}", getItemRes.status, getItemRes.data);

    const patchItemRes = await httpJson(baseUrl, `/v1/items/${sourceItemId}`, {
      method: "PATCH",
      token: ownerToken,
      body: {
        base_revision: 1,
        title: "Contract Source v2",
        content_inline: `Line 1 edited\nLinks to [[${targetItemId}|Target]]\nLine 3`,
      },
    });
    assert.equal(patchItemRes.status, 200);
    assertEndpointResponse(spec, "PATCH", "/v1/items/{id}", patchItemRes.status, patchItemRes.data);

    const patchConflictRes = await httpJson(baseUrl, `/v1/items/${sourceItemId}`, {
      method: "PATCH",
      token: ownerToken,
      body: { base_revision: 1, title: "Conflict" },
    });
    assert.equal(patchConflictRes.status, 409);
    assertEndpointResponse(spec, "PATCH", "/v1/items/{id}", patchConflictRes.status, patchConflictRes.data);

    const revsRes = await httpJson(baseUrl, `/v1/items/${sourceItemId}/revisions`, {
      token: ownerToken,
    });
    assert.equal(revsRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/items/{id}/revisions", revsRes.status, revsRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.itemRevisions,
    });

    const restoreRes = await httpJson(baseUrl, `/v1/items/${sourceItemId}/restore/1`, {
      method: "POST",
      token: ownerToken,
      body: { base_revision: 2 },
    });
    assert.equal(restoreRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/items/{id}/restore/{rev}", restoreRes.status, restoreRes.data, {
      fallbackSchema: { $ref: "#/components/schemas/ItemDetail" },
    });

    const backlinksRes = await httpJson(baseUrl, `/v1/items/${targetItemId}/backlinks`, {
      token: ownerToken,
    });
    assert.equal(backlinksRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/items/{id}/backlinks", backlinksRes.status, backlinksRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.itemBacklinks,
    });

    const queryLinesRes = await httpJson(baseUrl, `/v1/items/${sourceItemId}/query`, {
      method: "POST",
      token: ownerToken,
      body: { mode: "lines", start_line: 1, end_line: 2 },
    });
    assert.equal(queryLinesRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/items/{id}/query", queryLinesRes.status, queryLinesRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.itemQueryLines,
    });

    const queryJsonpathRes = await httpJson(baseUrl, `/v1/items/${jsonItemId}/query`, {
      method: "POST",
      token: ownerToken,
      body: { mode: "jsonpath", jsonpath: "$.count" },
    });
    assert.equal(queryJsonpathRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/items/{id}/query", queryJsonpathRes.status, queryJsonpathRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.itemQueryJsonpath,
    });

    const queryJsonlRes = await httpJson(baseUrl, `/v1/items/${jsonlItemId}/query`, {
      method: "POST",
      token: ownerToken,
      body: { mode: "jsonl", fields: ["n"], filters: [{ field: "lvl", op: "eq", value: "error" }] },
    });
    assert.equal(queryJsonlRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/items/{id}/query", queryJsonlRes.status, queryJsonlRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.itemQueryJsonl,
    });

    const searchRes = await httpJson(baseUrl, "/v1/search", {
      method: "POST",
      token: ownerToken,
      body: { query: "needle", mode: "hybrid", folder_id: folderId },
    });
    assert.equal(searchRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/search", searchRes.status, searchRes.data);

    const aiStatusRes = await httpJson(baseUrl, `/v1/ai/reindex/${targetItemId}`, {
      token: ownerToken,
    });
    assert.equal(aiStatusRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/ai/reindex/{id}", aiStatusRes.status, aiStatusRes.data);

    const aiEnqueueRes = await httpJson(baseUrl, `/v1/ai/reindex/${targetItemId}`, {
      method: "POST",
      token: ownerToken,
    });
    assert.ok(aiEnqueueRes.status === 200 || aiEnqueueRes.status === 202);
    assertEndpointResponse(spec, "POST", "/v1/ai/reindex/{id}", aiEnqueueRes.status, aiEnqueueRes.data);

    const graphRes = await httpJson(baseUrl, `/v1/graph?folder_id=${folderId}`, {
      token: ownerToken,
    });
    assert.equal(graphRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/graph", graphRes.status, graphRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.graphResponse,
    });

    const putConfigRes = await httpJson(baseUrl, "/v1/config/ui.theme", {
      method: "PUT",
      token: ownerToken,
      body: { value: { preset: "paper" } },
    });
    assert.equal(putConfigRes.status, 200);
    assertEndpointResponse(spec, "PUT", "/v1/config/{key}", putConfigRes.status, putConfigRes.data, {
      fallbackSchema: { $ref: "#/components/schemas/ConfigEntry" },
    });

    const getConfigRes = await httpJson(baseUrl, "/v1/config/ui.theme", {
      token: ownerToken,
    });
    assert.equal(getConfigRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/config/{key}", getConfigRes.status, getConfigRes.data, {
      fallbackSchema: { $ref: "#/components/schemas/ConfigEntry" },
    });

    const createShareRes = await httpJson(baseUrl, "/v1/shares", {
      method: "POST",
      token: ownerToken,
      body: { item_id: targetItemId, slug: "contract-share-1", allow_download: true },
    });
    assert.equal(createShareRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/shares", createShareRes.status, createShareRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.shareObject,
    });

    const listSharesRes = await httpJson(baseUrl, `/v1/shares?item_id=${targetItemId}`, {
      token: ownerToken,
    });
    assert.equal(listSharesRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/shares", listSharesRes.status, listSharesRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.shareList,
    });

    const publicJsonShare = await httpJson(baseUrl, "/s/contract-share-1?format=json");
    assert.equal(publicJsonShare.status, 200);
    assertEndpointResponse(spec, "GET", "/s/{slug}", publicJsonShare.status, publicJsonShare.data, {
      mediaType: "application/json",
    });

    const publicHtmlShare = await httpRaw(baseUrl, "/s/contract-share-1", {
      headers: { Accept: "text/html" },
    });
    assert.equal(publicHtmlShare.status, 200);
    assertEndpointResponse(spec, "GET", "/s/{slug}", publicHtmlShare.status, publicHtmlShare.text, {
      mediaType: "text/html",
    });

    const publicDownloadShare = await httpRaw(baseUrl, "/s/contract-share-1?download=1");
    assert.equal(publicDownloadShare.status, 200);
    assertEndpointResponse(spec, "GET", "/s/{slug}", publicDownloadShare.status, publicDownloadShare.body, {
      mediaType: "application/octet-stream",
    });

    const revokeShareRes = await httpJson(baseUrl, "/v1/shares/contract-share-1", {
      method: "DELETE",
      token: ownerToken,
    });
    assert.equal(revokeShareRes.status, 200);
    assertEndpointResponse(spec, "DELETE", "/v1/shares/{slug}", revokeShareRes.status, revokeShareRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.shareRevoke,
    });

    const goneShareRes = await httpJson(baseUrl, "/s/contract-share-1?format=json");
    assert.equal(goneShareRes.status, 410);
    assertEndpointResponse(spec, "GET", "/s/{slug}", goneShareRes.status, goneShareRes.data);

    const pwShareRes = await httpJson(baseUrl, "/v1/shares", {
      method: "POST",
      token: ownerToken,
      body: {
        item_id: targetItemId,
        slug: "contract-pw-share",
        password: "share-pass-contract",
      },
    });
    assert.equal(pwShareRes.status, 201);
    assertEndpointResponse(spec, "POST", "/v1/shares", pwShareRes.status, pwShareRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.shareObject,
    });

    const pwShareFormRes = await postForm(`${baseUrl}/s/contract-pw-share`, {
      password: "share-pass-contract",
    });
    assert.equal(pwShareFormRes.status, 200);
    const pwShareHtml = await pwShareFormRes.text();
    assertEndpointResponse(spec, "POST", "/s/{slug}", pwShareFormRes.status, pwShareHtml, {
      mediaType: "text/html",
    });

    const pushRes = await httpJson(baseUrl, "/v1/sync/push", {
      method: "POST",
      token: ownerToken,
      body: {
        mutations: [
          {
            client_mutation_id: "contract-push-1",
            entity_type: "item",
            entity_id: "01CONTRACTPUSHITEM00000001",
            op: "upsert",
            data: {
              folder_id: folderId,
              kind: "markdown",
              title: "Pushed Contract Item",
              content_inline: "Hello from sync push",
            },
          },
          {
            client_mutation_id: "contract-push-conflict",
            entity_type: "item",
            entity_id: sourceItemId,
            op: "upsert",
            base_revision: 1,
            data: { title: "Stale Conflict" },
          },
        ],
      },
    });
    assert.equal(pushRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/sync/push", pushRes.status, pushRes.data);
    assert.equal(pushRes.data.results[0].status, "applied");
    assert.equal(pushRes.data.conflicts.length, 1);

    const deltaRes = await httpJson(baseUrl, "/v1/sync/delta?since_seq=0&limit=200", {
      token: ownerToken,
    });
    assert.equal(deltaRes.status, 200);
    assertEndpointResponse(spec, "GET", "/v1/sync/delta", deltaRes.status, deltaRes.data);

    const delItemRes = await httpJson(baseUrl, `/v1/items/${jsonItemId}`, {
      method: "DELETE",
      token: ownerToken,
    });
    assert.equal(delItemRes.status, 200);
    assertEndpointResponse(spec, "DELETE", "/v1/items/{id}", delItemRes.status, delItemRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.entityDelete,
    });

    const prmRes = await httpJson(baseUrl, "/.well-known/oauth-protected-resource");
    assert.equal(prmRes.status, 200);
    assertEndpointResponse(spec, "GET", "/.well-known/oauth-protected-resource", prmRes.status, prmRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.oauthProtectedResource,
    });

    const prmMcpRes = await httpJson(baseUrl, "/.well-known/oauth-protected-resource/mcp");
    assert.equal(prmMcpRes.status, 200);
    assertEndpointResponse(
      spec,
      "GET",
      "/.well-known/oauth-protected-resource/mcp",
      prmMcpRes.status,
      prmMcpRes.data,
      { fallbackSchema: FALLBACK_SCHEMAS.oauthProtectedResource }
    );

    const asMetaRes = await httpJson(baseUrl, "/.well-known/oauth-authorization-server");
    assert.equal(asMetaRes.status, 200);
    assertEndpointResponse(
      spec,
      "GET",
      "/.well-known/oauth-authorization-server",
      asMetaRes.status,
      asMetaRes.data,
      { fallbackSchema: FALLBACK_SCHEMAS.oauthAuthServer }
    );

    const redirectUri = "http://127.0.0.1:49153/oauth/callback";
    const dcrRes = await httpJson(baseUrl, "/oauth/register", {
      method: "POST",
      body: {
        client_name: "OpenAPI OAuth Client",
        redirect_uris: [redirectUri],
        scope: "items:read items:write search",
      },
    });
    assert.equal(dcrRes.status, 201);
    assertEndpointResponse(spec, "POST", "/oauth/register", dcrRes.status, dcrRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.oauthRegister,
    });
    const clientId = dcrRes.data.client_id;

    const pkce = createPkcePair();
    const authUrl = new URL(`${baseUrl}/oauth/authorize`);
    authUrl.searchParams.set("response_type", "code");
    authUrl.searchParams.set("client_id", clientId);
    authUrl.searchParams.set("redirect_uri", redirectUri);
    authUrl.searchParams.set("code_challenge", pkce.challenge);
    authUrl.searchParams.set("code_challenge_method", "S256");
    authUrl.searchParams.set("scope", "items:read search");
    authUrl.searchParams.set("state", "openapi-state");

    const authGetRes = await fetch(authUrl.toString());
    assert.equal(authGetRes.status, 200);
    const authGetHtml = await authGetRes.text();
    assertEndpointResponse(spec, "GET", "/oauth/authorize", authGetRes.status, authGetHtml, {
      mediaType: "text/html",
    });

    const authPostRes = await postForm(`${baseUrl}/oauth/authorize`, {
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: pkce.challenge,
      code_challenge_method: "S256",
      scopes: ["items:read", "search"],
      state: "openapi-state",
      username: "owner",
      password: OWNER_PASSWORD,
    });
    assert.equal(authPostRes.status, 302);
    assertEndpointResponse(spec, "POST", "/oauth/authorize", authPostRes.status, null);
    const authCode = new URL(authPostRes.headers.get("Location")).searchParams.get("code");
    assert.ok(authCode);

    const tokenRes = await postForm(`${baseUrl}/oauth/token`, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: authCode,
      redirect_uri: redirectUri,
      code_verifier: pkce.verifier,
    });
    assert.equal(tokenRes.status, 200);
    const tokenBody = await tokenRes.json();
    assertEndpointResponse(spec, "POST", "/oauth/token", tokenRes.status, tokenBody, {
      fallbackSchema: FALLBACK_SCHEMAS.oauthToken,
    });

    const refreshRes = await postForm(`${baseUrl}/oauth/token`, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: tokenBody.refresh_token,
    });
    assert.equal(refreshRes.status, 200);
    const refreshBody = await refreshRes.json();
    assertEndpointResponse(spec, "POST", "/oauth/token", refreshRes.status, refreshBody, {
      fallbackSchema: FALLBACK_SCHEMAS.oauthToken,
    });

    const revokeRes = await postForm(`${baseUrl}/oauth/revoke`, {
      client_id: clientId,
      token: refreshBody.refresh_token,
      token_type_hint: "refresh_token",
    });
    assert.equal(revokeRes.status, 200);
    const revokeBody = await revokeRes.json();
    assertEndpointResponse(spec, "POST", "/oauth/revoke", revokeRes.status, revokeBody, {
      fallbackSchema: FALLBACK_SCHEMAS.oauthRevoke,
    });

    const mcpInit = await httpJson(baseUrl, "/mcp", {
      method: "POST",
      token: mcpToken,
      body: {
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          protocolVersion: "2025-03-26",
          capabilities: {},
          clientInfo: { name: "openapi-contract", version: "1.0.0" },
        },
      },
    });
    assert.equal(mcpInit.status, 200);
    assertEndpointResponse(spec, "POST", "/mcp", mcpInit.status, mcpInit.data);
    const sessionId = mcpInit.headers.get("Mcp-Session-Id");
    assert.ok(sessionId);

    const mcpBatch = await httpJson(baseUrl, "/mcp", {
      method: "POST",
      token: mcpToken,
      headers: { "Mcp-Session-Id": sessionId },
      body: [
        { jsonrpc: "2.0", id: 2, method: "ping" },
        { jsonrpc: "2.0", id: 3, method: "tools/list" },
      ],
    });
    assert.equal(mcpBatch.status, 200);
    assertEndpointResponse(spec, "POST", "/mcp", mcpBatch.status, mcpBatch.data);

    const mcpParseErr = await fetch(`${baseUrl}/mcp`, {
      method: "POST",
      headers: { Authorization: `Bearer ${mcpToken}`, "Content-Type": "application/json" },
      body: "{bad-json",
    });
    assert.equal(mcpParseErr.status, 400);
    assertEndpointResponse(spec, "POST", "/mcp", mcpParseErr.status, await mcpParseErr.json());

    const mcpDel = await httpJson(baseUrl, "/mcp", {
      method: "DELETE",
      token: mcpToken,
      headers: { "Mcp-Session-Id": sessionId },
    });
    assert.equal(mcpDel.status, 200);
    assertEndpointResponse(spec, "DELETE", "/mcp", mcpDel.status, mcpDel.data);

    const delTokenPathRes = await httpJson(baseUrl, `/v1/auth/tokens/${patId1}`, {
      method: "DELETE",
      token: ownerToken,
    });
    assert.equal(delTokenPathRes.status, 200);
    assertEndpointResponse(spec, "DELETE", "/v1/auth/tokens/{id}", delTokenPathRes.status, delTokenPathRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authTokenRevoke,
    });

    const delTokenQueryRes = await httpJson(baseUrl, `/v1/auth/tokens?id=${patId2}`, {
      method: "DELETE",
      token: ownerToken,
    });
    assert.equal(delTokenQueryRes.status, 200);
    assertEndpointResponse(spec, "DELETE", "/v1/auth/tokens", delTokenQueryRes.status, delTokenQueryRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authTokenRevoke,
    });

    const changePwRes = await httpJson(baseUrl, "/v1/auth/password", {
      method: "PUT",
      token: ownerToken,
      body: {
        current_password: OWNER_PASSWORD,
        new_password: NEW_OWNER_PASSWORD,
        revoke_other_sessions: false,
      },
    });
    assert.equal(changePwRes.status, 200);
    assertEndpointResponse(spec, "PUT", "/v1/auth/password", changePwRes.status, changePwRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authPasswordUpdate,
    });

    const logoutRes = await httpJson(baseUrl, "/v1/auth/logout", {
      method: "POST",
      token: secondSessionToken,
    });
    assert.equal(logoutRes.status, 200);
    assertEndpointResponse(spec, "POST", "/v1/auth/logout", logoutRes.status, logoutRes.data, {
      fallbackSchema: FALLBACK_SCHEMAS.authLogout,
    });
  } finally {
    if (server) {
      await server.stop();
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
});
