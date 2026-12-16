import {
  applyD1Migrations,
  createExecutionContext,
  createMessageBatch,
  getQueueResult,
  waitOnExecutionContext,
  type D1Migration,
} from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { beforeAll, describe, expect, it } from "vitest";
import worker from "../src/index";

interface TestEnv extends Cloudflare.Env {
  TEST_MIGRATIONS: D1Migration[];
}

const testEnv = env as TestEnv;

beforeAll(async () => {
  await applyD1Migrations(testEnv.DB, testEnv.TEST_MIGRATIONS);
});

describe("D1 migrations and schema", () => {
  it("creates all relational tables, indexes, and items_fts virtual table", async () => {
    const tablesResult = await testEnv.DB.prepare(
      "SELECT name, type, sql FROM sqlite_master WHERE type IN ('table', 'index') ORDER BY name",
    ).all<{ name: string; type: string; sql: string | null }>();

    const tableNames = tablesResult.results
      .filter((row) => row.type === "table")
      .map((row) => row.name);

    const expectedTables = [
      "auth_owner",
      "auth_passkeys",
      "auth_tokens",
      "blobs",
      "config_entries",
      "folders",
      "item_links",
      "item_revisions",
      "item_tags",
      "items",
      "items_fts",
      "public_shares",
      "sync_log",
      "tags",
    ];

    for (const name of expectedTables) {
      expect(tableNames).toContain(name);
    }

    const indexNames = tablesResult.results
      .filter((row) => row.type === "index")
      .map((row) => row.name);

    expect(indexNames).toContain("idx_items_folder");
    expect(indexNames).toContain("idx_items_kind");
    expect(indexNames).toContain("idx_items_updated");
    expect(indexNames).toContain("idx_item_links_target");

    const ftsRow = tablesResult.results.find((row) => row.name === "items_fts");
    expect(ftsRow?.sql).toContain("USING fts5");
    expect(ftsRow?.sql).toContain("unicode61 remove_diacritics 2");
  });

  it("supports FTS5 indexing and diacritic-insensitive matching on items_fts", async () => {
    await testEnv.DB.prepare(
      "INSERT INTO items_fts (item_id, title, content, extracted_text, tags) VALUES (?, ?, ?, ?, ?)",
    )
      .bind(
        "01JTEST0000000000000000001",
        "Café Architecture",
        "Typica offline sync notes",
        "extracted text sample",
        "notes/sync",
      )
      .run();

    const searchResult = await testEnv.DB.prepare(
      "SELECT item_id, title FROM items_fts WHERE items_fts MATCH ?",
    )
      .bind("cafe")
      .all<{ item_id: string; title: string }>();

    expect(searchResult.results).toHaveLength(1);
    expect(searchResult.results[0]).toEqual({
      item_id: "01JTEST0000000000000000001",
      title: "Café Architecture",
    });
  });

  it("enforces relational columns and constraints across core tables", async () => {
    const now = 1765785600000;
    await testEnv.DB.prepare(
      "INSERT INTO folders (id, name, created_at, updated_at) VALUES (?, ?, ?, ?)",
    )
      .bind("01JFOLDER00000000000000001", "Inbox", now, now)
      .run();

    await testEnv.DB.prepare(
      "INSERT INTO items (id, folder_id, kind, mime_type, title, content_inline, byte_size, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
      .bind(
        "01JITEM0000000000000000001",
        "01JFOLDER00000000000000001",
        "markdown",
        "text/markdown",
        "Welcome",
        "# Hello",
        7,
        now,
        now,
      )
      .run();

    const item = await testEnv.DB.prepare(
      "SELECT id, folder_id, kind, encryption_mode, ai_index_status, revision FROM items WHERE id = ?",
    )
      .bind("01JITEM0000000000000000001")
      .first<{
        id: string;
        folder_id: string;
        kind: string;
        encryption_mode: string;
        ai_index_status: string;
        revision: number;
      }>();

    expect(item).toEqual({
      id: "01JITEM0000000000000000001",
      folder_id: "01JFOLDER00000000000000001",
      kind: "markdown",
      encryption_mode: "none",
      ai_index_status: "pending",
      revision: 1,
    });

    await expect(
      testEnv.DB.prepare(
        "INSERT INTO auth_owner (id, username, password_hash, updated_at) VALUES (?, ?, ?, ?)",
      )
        .bind(2, "owner", "hash", now)
        .run(),
    ).rejects.toThrow();
  });
});

describe("GET /health", () => {
  it("returns 200 ok with D1 connectivity verified", async () => {
    const response = await exports.default.fetch("https://example.com/health");
    expect(response.status).toBe(200);
    const body = await response.json<{ status: string; d1: string }>();
    expect(body).toEqual({
      status: "ok",
      d1: "ok",
    });
  });

  it("returns 200 ok on /v1/health as well", async () => {
    const response = await exports.default.fetch("https://example.com/v1/health");
    expect(response.status).toBe(200);
    const body = await response.json<{ status: string; d1: string }>();
    expect(body).toEqual({
      status: "ok",
      d1: "ok",
    });
  });
});

describe("Stub exports", () => {
  it("exposes SyncHub Durable Object", async () => {
    const stub = testEnv.SYNC_HUB.getByName("singleton");
    const response = await stub.fetch("https://example.com/sync");
    expect(response.status).toBe(404);
  });

  it("exposes queue handler stub that acknowledges messages", async () => {
    const batch = createMessageBatch("typica-ai-queue", [
      {
        id: "msg-1",
        timestamp: new Date(),
        attempts: 1,
        body: { itemId: "01JITEM0000000000000000001" },
      },
    ]);
    const ctx = createExecutionContext();
    await worker.queue(batch, testEnv, ctx);
    await waitOnExecutionContext(ctx);
    const result = await getQueueResult(batch, ctx);
    expect(result.outcome).toBe("ok");
    expect(result.ackAll).toBe(false);
  });
});
