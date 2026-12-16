import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const CLOUDFLARE_RESOURCE_BINDINGS = new Set([
  "DB",
  "BLOBS",
  "SYNC_HUB",
  "AI_QUEUE",
  "VEC",
  "AI",
]);

const SECRET_VALUE_PATTERNS = [
  /-----BEGIN (?:RSA |EC |OPENSSH |PGP )?PRIVATE KEY-----/,
  /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}\b/,
  /\bAKIA[0-9A-Z]{16}\b/,
  /\bsk-ant-[A-Za-z0-9_-]{20,}\b/,
  /\bsk-[A-Za-z0-9]{20,}\b/,
  /\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\./,
];

const PLACEHOLDER_PREFIXES = [
  "replace-with-",
  "changeme",
  "placeholder",
  "example",
  "dev-",
  "local-",
  "test-",
];

function stripTomlComments(line) {
  let inDouble = false;
  let inSingle = false;
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i];
    if (ch === "\\" && inDouble) {
      i += 1;
      continue;
    }
    if (ch === '"' && !inSingle) {
      inDouble = !inDouble;
    } else if (ch === "'" && !inDouble) {
      inSingle = !inSingle;
    } else if (ch === "#" && !inDouble && !inSingle) {
      return line.slice(0, i);
    }
  }
  return line;
}

function splitTopLevel(str, delimiter) {
  const parts = [];
  let current = "";
  let depthBracket = 0;
  let depthBrace = 0;
  let inDouble = false;
  let inSingle = false;
  for (let i = 0; i < str.length; i += 1) {
    const ch = str[i];
    if (ch === "\\" && inDouble) {
      current += ch + (str[i + 1] ?? "");
      i += 1;
      continue;
    }
    if (ch === '"' && !inSingle) {
      inDouble = !inDouble;
    } else if (ch === "'" && !inDouble) {
      inSingle = !inSingle;
    } else if (!inDouble && !inSingle) {
      if (ch === "[") {
        depthBracket += 1;
      } else if (ch === "]") {
        depthBracket -= 1;
      } else if (ch === "{") {
        depthBrace += 1;
      } else if (ch === "}") {
        depthBrace -= 1;
      } else if (ch === delimiter && depthBracket === 0 && depthBrace === 0) {
        if (current.trim().length > 0) {
          parts.push(current.trim());
        }
        current = "";
        continue;
      }
    }
    current += ch;
  }
  if (current.trim().length > 0) {
    parts.push(current.trim());
  }
  return parts;
}

function parseTomlValue(raw) {
  const val = raw.trim();
  if (val.startsWith('"') && val.endsWith('"')) {
    return val.slice(1, -1).replace(/\\"/g, '"').replace(/\\\\/g, "\\");
  }
  if (val.startsWith("'") && val.endsWith("'")) {
    return val.slice(1, -1);
  }
  if (val === "true") {
    return true;
  }
  if (val === "false") {
    return false;
  }
  if (/^-?\d+(?:\.\d+)?$/.test(val)) {
    return Number(val);
  }
  if (val.startsWith("[") && val.endsWith("]")) {
    const inner = val.slice(1, -1).trim();
    if (!inner) {
      return [];
    }
    return splitTopLevel(inner, ",").map((item) => parseTomlValue(item));
  }
  if (val.startsWith("{") && val.endsWith("}")) {
    const inner = val.slice(1, -1).trim();
    const obj = {};
    if (!inner) {
      return obj;
    }
    for (const pair of splitTopLevel(inner, ",")) {
      const eqIdx = pair.indexOf("=");
      if (eqIdx === -1) {
        throw new Error(`Invalid inline TOML table entry: ${pair}`);
      }
      const k = pair.slice(0, eqIdx).trim().replace(/^["']|["']$/g, "");
      const v = parseTomlValue(pair.slice(eqIdx + 1));
      obj[k] = v;
    }
    return obj;
  }
  return val;
}

function balanceDelta(str) {
  let brackets = 0;
  let braces = 0;
  let inDouble = false;
  let inSingle = false;
  for (let i = 0; i < str.length; i += 1) {
    const ch = str[i];
    if (ch === "\\" && inDouble) {
      i += 1;
      continue;
    }
    if (ch === '"' && !inSingle) {
      inDouble = !inDouble;
    } else if (ch === "'" && !inDouble) {
      inSingle = !inSingle;
    } else if (!inDouble && !inSingle) {
      if (ch === "[") {
        brackets += 1;
      } else if (ch === "]") {
        brackets -= 1;
      } else if (ch === "{") {
        braces += 1;
      } else if (ch === "}") {
        braces -= 1;
      }
    }
  }
  return { brackets, braces };
}

function getOrCreateTarget(root, pathParts, isArrayTable) {
  let cursor = root;
  for (let i = 0; i < pathParts.length; i += 1) {
    const part = pathParts[i];
    const isLast = i === pathParts.length - 1;
    if (isLast && isArrayTable) {
      if (!Array.isArray(cursor[part])) {
        cursor[part] = [];
      }
      const nextObj = {};
      cursor[part].push(nextObj);
      return nextObj;
    }
    if (Array.isArray(cursor[part])) {
      cursor = cursor[part][cursor[part].length - 1];
      continue;
    }
    if (typeof cursor[part] !== "object" || cursor[part] === null) {
      cursor[part] = {};
    }
    cursor = cursor[part];
  }
  return cursor;
}

export function parseToml(content) {
  const root = {};
  let current = root;
  const lines = content.split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    const stripped = stripTomlComments(lines[i]).trim();
    if (!stripped) {
      continue;
    }
    if (stripped.startsWith("[[") && stripped.endsWith("]]")) {
      const pathParts = stripped
        .slice(2, -2)
        .split(".")
        .map((p) => p.trim())
        .filter(Boolean);
      current = getOrCreateTarget(root, pathParts, true);
      continue;
    }
    if (stripped.startsWith("[") && stripped.endsWith("]")) {
      const pathParts = stripped
        .slice(1, -1)
        .split(".")
        .map((p) => p.trim())
        .filter(Boolean);
      current = getOrCreateTarget(root, pathParts, false);
      continue;
    }
    const eqIdx = stripped.indexOf("=");
    if (eqIdx === -1) {
      continue;
    }
    const key = stripped.slice(0, eqIdx).trim().replace(/^["']|["']$/g, "");
    let rawVal = stripped.slice(eqIdx + 1).trim();
    let delta = balanceDelta(rawVal);
    while ((delta.brackets > 0 || delta.braces > 0) && i + 1 < lines.length) {
      i += 1;
      const nextPart = stripTomlComments(lines[i]).trim();
      if (nextPart) {
        rawVal += ` ${nextPart}`;
        delta = balanceDelta(rawVal);
      }
    }
    current[key] = parseTomlValue(rawVal);
  }
  return root;
}

function listTsFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...listTsFiles(full));
    } else if (entry.isFile() && entry.name.endsWith(".ts")) {
      out.push(full);
    }
  }
  return out.sort();
}

export function extractBackendEnvReferences(srcDir) {
  const keys = new Set();
  for (const filePath of listTsFiles(srcDir)) {
    const content = fs.readFileSync(filePath, "utf8");
    for (const match of content.matchAll(/\benv\.([A-Z][A-Z0-9_]*)\b/g)) {
      if (!CLOUDFLARE_RESOURCE_BINDINGS.has(match[1])) {
        keys.add(match[1]);
      }
    }
    if (path.basename(filePath) === "env.d.ts") {
      const envInterfaceMatch = content.match(/interface\s+Env\s*\{([\s\S]*?)\}/);
      if (envInterfaceMatch) {
        for (const propMatch of envInterfaceMatch[1].matchAll(/^\s*([A-Z][A-Z0-9_]*)\??\s*:/gm)) {
          if (!CLOUDFLARE_RESOURCE_BINDINGS.has(propMatch[1])) {
            keys.add(propMatch[1]);
          }
        }
      }
    }
  }
  return Array.from(keys).sort();
}

export function parseDevVars(content) {
  const entries = new Map();
  const duplicates = [];
  const invalidLines = [];
  const lines = content.split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i].trim();
    if (!line || line.startsWith("#")) {
      continue;
    }
    const eqIdx = line.indexOf("=");
    if (eqIdx <= 0) {
      invalidLines.push(i + 1);
      continue;
    }
    const key = line.slice(0, eqIdx).trim();
    let value = line.slice(eqIdx + 1).trim();
    if (
      (value.startsWith('"') && value.endsWith('"')) ||
      (value.startsWith("'") && value.endsWith("'"))
    ) {
      value = value.slice(1, -1);
    }
    if (entries.has(key)) {
      duplicates.push(key);
    }
    entries.set(key, value);
  }
  return { entries, duplicates, invalidLines };
}

function isPlaceholderSecret(value) {
  if (value === "") {
    return true;
  }
  const lower = value.toLowerCase();
  if (PLACEHOLDER_PREFIXES.some((prefix) => lower.startsWith(prefix))) {
    return true;
  }
  if (/^[0-9a-f]{24,}$/i.test(value)) {
    return false;
  }
  if (value.length >= 24 && /^[A-Za-z0-9+/=_-]+$/.test(value)) {
    return false;
  }
  return true;
}

export function validateDevVarsExample(parsed, envRefs) {
  const errors = [];
  if (parsed.invalidLines.length > 0) {
    errors.push(`.dev.vars.example contains invalid lines: ${parsed.invalidLines.join(", ")}`);
  }
  if (parsed.duplicates.length > 0) {
    errors.push(`.dev.vars.example contains duplicate keys: ${parsed.duplicates.join(", ")}`);
  }
  for (const key of envRefs) {
    if (!parsed.entries.has(key)) {
      errors.push(`.dev.vars.example is missing env binding referenced in backend/src: ${key}`);
    }
  }
  for (const [key, value] of parsed.entries.entries()) {
    for (const pat of SECRET_VALUE_PATTERNS) {
      if (pat.test(value)) {
        errors.push(`.dev.vars.example appears to contain a real secret for ${key}`);
      }
    }
    if (/(?:_SECRET|_KEY|_TOKEN)$/.test(key) && !isPlaceholderSecret(value)) {
      errors.push(
        `.dev.vars.example value for ${key} must be empty or an explicit placeholder`,
      );
    }
  }
  return errors;
}

export function validateMigrationsDir(fileNames, readSqlContent) {
  const errors = [];
  const entries = fileNames.slice().sort();
  if (entries.length === 0) {
    errors.push("migrations directory has no migration files");
    return errors;
  }
  const seenNumbers = new Set();
  const parsed = [];
  for (const name of entries) {
    const match = name.match(/^(\d{4})_[a-z0-9_]+\.sql$/);
    if (!match) {
      errors.push(`migration filename does not match NNNN_name.sql: ${name}`);
      continue;
    }
    const num = Number(match[1]);
    if (seenNumbers.has(num)) {
      errors.push(`duplicate migration number ${match[1]} (${name})`);
      continue;
    }
    seenNumbers.add(num);
    const sql = readSqlContent(name);
    if (typeof sql !== "string" || sql.trim().length === 0) {
      errors.push(`migration file is empty: ${name}`);
    }
    parsed.push({ number: num, name });
  }
  parsed.sort((a, b) => a.number - b.number);
  for (let i = 0; i < parsed.length; i += 1) {
    const expected = i + 1;
    if (parsed[i].number !== expected) {
      const padded = String(expected).padStart(4, "0");
      errors.push(
        `migration numbering gap or invalid start: expected ${padded}_*.sql before ${parsed[i].name}`,
      );
      break;
    }
  }
  return errors;
}

export function validateWranglerConfig(config, backendDir, indexSource) {
  const errors = [];
  if (typeof config.name !== "string" || config.name.trim().length === 0) {
    errors.push("wrangler.toml must define non-empty name");
  }
  if (typeof config.main !== "string" || config.main.trim().length === 0) {
    errors.push("wrangler.toml must define main entrypoint");
  } else if (!fs.existsSync(path.join(backendDir, config.main))) {
    errors.push(`wrangler.toml main entrypoint does not exist: ${config.main}`);
  }
  if (
    typeof config.compatibility_date !== "string" ||
    !/^\d{4}-\d{2}-\d{2}$/.test(config.compatibility_date)
  ) {
    errors.push("wrangler.toml must define valid compatibility_date (YYYY-MM-DD)");
  }
  if (!Array.isArray(config.compatibility_flags) || !config.compatibility_flags.includes("nodejs_compat")) {
    errors.push("wrangler.toml compatibility_flags must include nodejs_compat");
  }
  if (config.observability?.enabled !== true) {
    errors.push("wrangler.toml observability.enabled must be true");
  }
  if (config.observability?.logs?.enabled !== true) {
    errors.push("wrangler.toml observability.logs.enabled must be true");
  }
  if (config.observability?.traces?.enabled !== true) {
    errors.push("wrangler.toml observability.traces.enabled must be true");
  }
  if (config.account_id !== undefined) {
    errors.push("wrangler.toml must not commit account_id");
  }
  if (config.zone_id !== undefined) {
    errors.push("wrangler.toml must not commit zone_id");
  }

  const routes = Array.isArray(config.routes) ? config.routes : [];
  const hasTypicaDomain = routes.some(
    (r) =>
      r &&
      typeof r === "object" &&
      r.pattern === "typica.damao.io" &&
      r.custom_domain === true,
  );
  if (!hasTypicaDomain) {
    errors.push('wrangler.toml routes must include { pattern = "typica.damao.io", custom_domain = true }');
  }
  for (const route of routes) {
    if (route && typeof route === "object" && route.zone_id !== undefined) {
      errors.push("wrangler.toml routes must not commit zone_id");
    }
  }

  const d1List = Array.isArray(config.d1_databases) ? config.d1_databases : [];
  const dbBinding = d1List.find((d) => d && d.binding === "DB");
  if (!dbBinding) {
    errors.push("wrangler.toml must declare [[d1_databases]] binding DB");
  } else {
    if (!dbBinding.database_name) {
      errors.push("wrangler.toml DB binding must declare database_name");
    }
    if (!dbBinding.database_id) {
      errors.push("wrangler.toml DB binding must declare database_id");
    }
    if (!dbBinding.migrations_dir) {
      errors.push("wrangler.toml DB binding must declare migrations_dir");
    } else if (!fs.existsSync(path.join(backendDir, dbBinding.migrations_dir))) {
      errors.push(`wrangler.toml migrations_dir does not exist: ${dbBinding.migrations_dir}`);
    }
  }

  const r2List = Array.isArray(config.r2_buckets) ? config.r2_buckets : [];
  const blobsBinding = r2List.find((b) => b && b.binding === "BLOBS");
  if (!blobsBinding || !blobsBinding.bucket_name) {
    errors.push("wrangler.toml must declare [[r2_buckets]] binding BLOBS with bucket_name");
  }

  const doBindings = Array.isArray(config.durable_objects?.bindings)
    ? config.durable_objects.bindings
    : [];
  const syncHubBinding = doBindings.find((b) => b && b.name === "SYNC_HUB");
  if (!syncHubBinding || !syncHubBinding.class_name) {
    errors.push("wrangler.toml must declare [[durable_objects.bindings]] name SYNC_HUB");
  } else {
    const className = syncHubBinding.class_name;
    const migrations = Array.isArray(config.migrations) ? config.migrations : [];
    const hasDoMigration = migrations.some(
      (m) =>
        m &&
        ((Array.isArray(m.new_sqlite_classes) && m.new_sqlite_classes.includes(className)) ||
          (Array.isArray(m.new_classes) && m.new_classes.includes(className))),
    );
    if (!hasDoMigration) {
      errors.push(`wrangler.toml [[migrations]] must declare Durable Object class ${className}`);
    }
    if (
      typeof indexSource === "string" &&
      !new RegExp(`export\\s+(?:\\{[^}]*\\b${className}\\b[^}]*\\}|class\\s+${className}\\b)`).test(
        indexSource,
      )
    ) {
      errors.push(`src/index.ts must export Durable Object class ${className}`);
    }
  }

  const producers = Array.isArray(config.queues?.producers) ? config.queues.producers : [];
  const consumers = Array.isArray(config.queues?.consumers) ? config.queues.consumers : [];
  const aiQueueProducer = producers.find((q) => q && q.binding === "AI_QUEUE");
  if (!aiQueueProducer || !aiQueueProducer.queue) {
    errors.push("wrangler.toml must declare [[queues.producers]] binding AI_QUEUE");
  } else if (!consumers.some((c) => c && c.queue === aiQueueProducer.queue)) {
    errors.push(
      `wrangler.toml must declare [[queues.consumers]] for queue ${aiQueueProducer.queue}`,
    );
  }

  const vecList = Array.isArray(config.vectorize) ? config.vectorize : [];
  const vecBinding = vecList.find((v) => v && v.binding === "VEC");
  if (!vecBinding || !vecBinding.index_name) {
    errors.push("wrangler.toml must declare [[vectorize]] binding VEC with index_name");
  }

  if (config.ai?.binding !== "AI") {
    errors.push("wrangler.toml must declare [ai] binding AI");
  }

  return errors;
}

export function verifyDeployReadiness(backendDir) {
  const errors = [];
  const wranglerPath = path.join(backendDir, "wrangler.toml");
  const devVarsExamplePath = path.join(backendDir, ".dev.vars.example");
  const srcDir = path.join(backendDir, "src");
  const indexPath = path.join(srcDir, "index.ts");

  if (!fs.existsSync(wranglerPath)) {
    return {
      ok: false,
      errors: ["missing backend/wrangler.toml"],
      migrations: [],
      envRefs: [],
      config: null,
    };
  }

  const config = parseToml(fs.readFileSync(wranglerPath, "utf8"));
  const indexSource = fs.existsSync(indexPath) ? fs.readFileSync(indexPath, "utf8") : "";
  errors.push(...validateWranglerConfig(config, backendDir, indexSource));

  const d1List = Array.isArray(config.d1_databases) ? config.d1_databases : [];
  const dbBinding = d1List.find((d) => d && d.binding === "DB");
  const migrationsRel = dbBinding?.migrations_dir || "migrations";
  const migrationsAbs = path.join(backendDir, migrationsRel);

  let migrations = [];
  if (fs.existsSync(migrationsAbs)) {
    const fileNames = fs
      .readdirSync(migrationsAbs, { withFileTypes: true })
      .filter((e) => e.isFile())
      .map((e) => e.name)
      .sort();
    errors.push(
      ...validateMigrationsDir(fileNames, (name) =>
        fs.readFileSync(path.join(migrationsAbs, name), "utf8"),
      ),
    );
    migrations = fileNames
      .map((name) => {
        const m = name.match(/^(\d{4})_/);
        return m ? { number: Number(m[1]), name } : null;
      })
      .filter(Boolean)
      .sort((a, b) => a.number - b.number);
  }

  const envRefs = fs.existsSync(srcDir) ? extractBackendEnvReferences(srcDir) : [];
  if (!fs.existsSync(devVarsExamplePath)) {
    errors.push("missing backend/.dev.vars.example");
  } else {
    const parsedDevVars = parseDevVars(fs.readFileSync(devVarsExamplePath, "utf8"));
    errors.push(...validateDevVarsExample(parsedDevVars, envRefs));
  }

  return {
    ok: errors.length === 0,
    errors,
    migrations,
    envRefs,
    config,
  };
}

export function main() {
  const backendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const result = verifyDeployReadiness(backendDir);
  if (!result.ok) {
    for (const err of result.errors) {
      console.error(`DEPLOY CONFIG FAIL: ${err}`);
    }
    process.exit(1);
  }
  console.log(
    `DEPLOY CONFIG OK (migrations=${result.migrations.length}, envRefs=${result.envRefs.length})`,
  );
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  main();
}
