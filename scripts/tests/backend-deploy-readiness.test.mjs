import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  extractBackendEnvReferences,
  parseDevVars,
  parseToml,
  validateDevVarsExample,
  validateMigrationsDir,
  validateWranglerConfig,
  verifyDeployReadiness,
} from "../../backend/scripts/verify-deploy-config.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const BACKEND_DIR = path.join(REPO_ROOT, "backend");
const WRANGLER_BIN = path.join(
  BACKEND_DIR,
  "node_modules",
  ".bin",
  process.platform === "win32" ? "wrangler.cmd" : "wrangler",
);

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function runWrangler(args) {
  return execFileSync(WRANGLER_BIN, args, {
    cwd: BACKEND_DIR,
    encoding: "utf8",
    env: {
      ...process.env,
      CI: "true",
      WRANGLER_HIDE_BANNER: "true",
    },
  });
}

test("verifyDeployReadiness passes on current repository backend configuration", () => {
  const result = verifyDeployReadiness(BACKEND_DIR);
  assert.equal(result.ok, true, result.errors.join("\n"));
  assert.deepEqual(result.errors, []);
  assert.ok(result.migrations.length >= 5);
  assert.equal(result.migrations[0].number, 1);
  assert.ok(result.envRefs.includes("BOOTSTRAP_SECRET"));
  assert.ok(result.envRefs.includes("WEBAUTHN_RP_ID"));
  assert.ok(result.envRefs.includes("WEBAUTHN_ORIGIN"));
  assert.ok(result.envRefs.includes("WEBAUTHN_RP_NAME"));
});

test("validateWranglerConfig rejects missing bindings, missing migrations_dir, and leaked IDs", () => {
  const baseToml = fs.readFileSync(path.join(BACKEND_DIR, "wrangler.toml"), "utf8");
  const indexSource = fs.readFileSync(path.join(BACKEND_DIR, "src", "index.ts"), "utf8");
  const baseConfig = parseToml(baseToml);
  assert.deepEqual(validateWranglerConfig(baseConfig, BACKEND_DIR, indexSource), []);

  const missingVec = parseToml(baseToml.replace(/\[\[vectorize\]\][\s\S]*?index_name = "[^"]+"/, ""));
  assert.ok(
    validateWranglerConfig(missingVec, BACKEND_DIR, indexSource).some((e) => e.includes("VEC")),
  );

  const missingAi = parseToml(baseToml.replace(/\[ai\][\s\S]*?binding = "AI"/, ""));
  assert.ok(
    validateWranglerConfig(missingAi, BACKEND_DIR, indexSource).some((e) => e.includes("AI")),
  );

  const missingMigrationsDir = parseToml(baseToml.replace(/migrations_dir = "[^"]+"\n?/, ""));
  assert.ok(
    validateWranglerConfig(missingMigrationsDir, BACKEND_DIR, indexSource).some((e) =>
      e.includes("migrations_dir"),
    ),
  );

  const leakedAccountId = parseToml(
    `account_id = "0123456789abcdef0123456789abcdef"\n${baseToml}`,
  );
  assert.ok(
    validateWranglerConfig(leakedAccountId, BACKEND_DIR, indexSource).some((e) =>
      e.includes("account_id"),
    ),
  );
});

test("validateMigrationsDir detects numbering gaps, non-0001 start, and duplicates", () => {
  assert.ok(
    validateMigrationsDir(["0001_init.sql", "0003_gap.sql"], () => "CREATE TABLE t(id TEXT);").some(
      (e) => e.includes("0002"),
    ),
  );
  assert.ok(
    validateMigrationsDir(["0002_start.sql"], () => "CREATE TABLE t(id TEXT);").some((e) =>
      e.includes("0001"),
    ),
  );
  assert.ok(
    validateMigrationsDir(
      ["0001_a.sql", "0001_b.sql"],
      () => "CREATE TABLE t(id TEXT);",
    ).some((e) => e.includes("0002") || e.includes("duplicate")),
  );
});

test("validateDevVarsExample enforces coverage of backend/src env vars and rejects real secrets", () => {
  const envRefs = extractBackendEnvReferences(path.join(BACKEND_DIR, "src"));
  const exampleText = fs.readFileSync(path.join(BACKEND_DIR, ".dev.vars.example"), "utf8");
  const parsed = parseDevVars(exampleText);
  assert.deepEqual(validateDevVarsExample(parsed, envRefs), []);

  const missingWebAuthnName = parseDevVars(
    exampleText
      .split(/\r?\n/)
      .filter((line) => !line.startsWith("WEBAUTHN_RP_NAME="))
      .join("\n"),
  );
  assert.ok(
    validateDevVarsExample(missingWebAuthnName, envRefs).some((e) =>
      e.includes("WEBAUTHN_RP_NAME"),
    ),
  );

  const realHexSecret = parseDevVars(
    exampleText.replace(
      /BOOTSTRAP_SECRET=.*/,
      "BOOTSTRAP_SECRET=9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
    ),
  );
  assert.ok(
    validateDevVarsExample(realHexSecret, envRefs).some((e) => e.includes("BOOTSTRAP_SECRET")),
  );

  const fakeApiKey = ["sk", "ant", "api03", "1234567890abcdef123456"].join("-");
  const realApiKey = parseDevVars(
    exampleText.replace(/BYOK_AI_API_KEY=.*/, `BYOK_AI_API_KEY=${fakeApiKey}`),
  );
  assert.ok(
    validateDevVarsExample(realApiKey, envRefs).some((e) => e.includes("BYOK_AI_API_KEY")),
  );
});

test("local D1 migrations apply cleanly in an isolated temporary directory", () => {
  assert.ok(fs.existsSync(WRANGLER_BIN), "wrangler binary must exist in backend/node_modules");
  const persistDir = makeTempDir("typica-d1-local-");
  try {
    const applyOut = runWrangler([
      "d1",
      "migrations",
      "apply",
      "typica-db",
      "--local",
      "--force",
      "--persist-to",
      persistDir,
    ]);
    assert.match(applyOut, /0001_init\.sql/);

    const listOut = runWrangler([
      "d1",
      "migrations",
      "list",
      "typica-db",
      "--local",
      "--persist-to",
      persistDir,
    ]);
    assert.match(listOut, /No migrations to apply/i);
  } finally {
    fs.rmSync(persistDir, { recursive: true, force: true });
  }
});

test("wrangler deploy --dry-run generates bundle and declares expected bindings", () => {
  assert.ok(fs.existsSync(WRANGLER_BIN), "wrangler binary must exist in backend/node_modules");
  const outDir = makeTempDir("typica-wrangler-dryrun-");
  try {
    const dryRunOut = runWrangler(["deploy", "--dry-run", "--outdir", outDir]);
    for (const binding of ["SYNC_HUB", "AI_QUEUE", "DB", "VEC", "BLOBS", "AI"]) {
      assert.match(dryRunOut, new RegExp(`env\\.${binding}\\b`), `missing ${binding} in dry-run`);
    }
    const generatedFiles = fs.readdirSync(outDir);
    assert.ok(
      generatedFiles.some((name) => name.endsWith(".js") || name.endsWith(".mjs")),
      "expected bundled worker output in --outdir",
    );
  } finally {
    fs.rmSync(outDir, { recursive: true, force: true });
  }
});

test(".github/workflows/deploy-backend.yml configures opt-in dry-run/deploy workflow and /v1/health check", () => {
  const workflowPath = path.join(REPO_ROOT, ".github", "workflows", "deploy-backend.yml");
  assert.ok(fs.existsSync(workflowPath), "missing .github/workflows/deploy-backend.yml");
  const yml = fs.readFileSync(workflowPath, "utf8");
  assert.match(yml, /workflow_dispatch:/);
  assert.match(yml, /dry-run/);
  assert.match(yml, /deploy/);
  assert.match(yml, /CLOUDFLARE_API_TOKEN/);
  assert.match(yml, /CLOUDFLARE_ACCOUNT_ID/);
  assert.match(yml, /wrangler d1 migrations apply/);
  assert.match(yml, /wrangler deploy/);
  assert.match(yml, /\/v1\/health/);
});
