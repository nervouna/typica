import { applyD1Migrations, type D1Migration } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { sha256Hex } from "../src/auth/index";

interface TestEnv extends Cloudflare.Env {
  TEST_MIGRATIONS: D1Migration[];
}

const testEnv = env as TestEnv;
const TEST_BOOTSTRAP_SECRET = testEnv.BOOTSTRAP_SECRET ?? "test-bootstrap-secret-1234";

async function resetTables() {
  await testEnv.DB.batch([
    testEnv.DB.prepare("DELETE FROM public_shares"),
    testEnv.DB.prepare("DELETE FROM item_links"),
    testEnv.DB.prepare("DELETE FROM item_tags"),
    testEnv.DB.prepare("DELETE FROM item_revisions"),
    testEnv.DB.prepare("DELETE FROM items_fts"),
    testEnv.DB.prepare("DELETE FROM items"),
    testEnv.DB.prepare("DELETE FROM blobs"),
    testEnv.DB.prepare("DELETE FROM tags"),
    testEnv.DB.prepare("DELETE FROM folders"),
    testEnv.DB.prepare("DELETE FROM auth_tokens"),
    testEnv.DB.prepare("DELETE FROM auth_owner"),
  ]);
}

async function setupOwnerAndToken(): Promise<string> {
  const response = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Bootstrap-Secret": TEST_BOOTSTRAP_SECRET,
    },
    body: JSON.stringify({
      username: "owner",
      password: "correct-horse-battery-staple",
    }),
  });
  expect(response.status).toBe(201);
  const body = await response.json<{ token: string }>();
  return body.token;
}

beforeAll(async () => {
  await applyD1Migrations(testEnv.DB, testEnv.TEST_MIGRATIONS);
});

beforeEach(async () => {
  await resetTables();
});

describe("R2 Content-Addressed Blobs & Range 206 Streaming", () => {
  it("validates SHA-256, rejects mismatches, deduplicates blobs, and streams Range requests", async () => {
    const token = await setupOwnerAndToken();
    const payloadText = "0123456789ABCDEF";
    const payloadBytes = new TextEncoder().encode(payloadText);
    const validSha = await sha256Hex(payloadText);
    const expectedKey = `blobs/${validSha.slice(0, 2)}/${validSha.slice(2, 4)}/${validSha}`;

    const badShaRes = await exports.default.fetch("http://localhost:8787/v1/blobs/presign", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        sha256: "INVALID",
        mime_type: "text/plain",
        byte_size: 16,
      }),
    });
    expect(badShaRes.status).toBe(400);

    const presign1 = await exports.default.fetch("http://localhost:8787/v1/blobs/presign", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        sha256: validSha,
        mime_type: "application/octet-stream",
        byte_size: payloadBytes.byteLength,
      }),
    });
    expect(presign1.status).toBe(200);
    const presign1Body = await presign1.json<{
      exists: boolean;
      r2_key: string;
      upload_url: string | null;
    }>();
    expect(presign1Body.exists).toBe(false);
    expect(presign1Body.r2_key).toBe(expectedKey);
    expect(presign1Body.upload_url).toBe(`/v1/blobs/upload/${validSha}`);

    const mismatchRes = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/upload/${validSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/octet-stream",
          Authorization: `Bearer ${token}`,
        },
        body: "tampered-bytes",
      },
    );
    expect(mismatchRes.status).toBe(422);
    expect(await testEnv.BLOBS.head(expectedKey)).toBeNull();

    const upload1 = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/upload/${validSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/octet-stream",
          Authorization: `Bearer ${token}`,
        },
        body: payloadText,
      },
    );
    expect(upload1.status).toBe(201);

    const commit1 = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        sha256: validSha,
        mime_type: "application/octet-stream",
        byte_size: payloadBytes.byteLength,
      }),
    });
    expect(commit1.status).toBe(201);
    const commit1Body = await commit1.json<{ deduplicated: boolean; r2_key: string }>();
    expect(commit1Body.deduplicated).toBe(false);
    expect(commit1Body.r2_key).toBe(expectedKey);

    const presignDedup = await exports.default.fetch("http://localhost:8787/v1/blobs/presign", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        sha256: validSha,
        mime_type: "application/octet-stream",
        byte_size: payloadBytes.byteLength,
      }),
    });
    expect(presignDedup.status).toBe(200);
    const presignDedupBody = await presignDedup.json<{ exists: boolean; deduplicated: boolean }>();
    expect(presignDedupBody.exists).toBe(true);
    expect(presignDedupBody.deduplicated).toBe(true);

    const commitDedup = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        sha256: validSha,
        mime_type: "application/octet-stream",
        byte_size: payloadBytes.byteLength,
      }),
    });
    expect(commitDedup.status).toBe(200);
    const commitDedupBody = await commitDedup.json<{ deduplicated: boolean }>();
    expect(commitDedupBody.deduplicated).toBe(true);

    const fullGet = await exports.default.fetch(`http://localhost:8787/v1/blobs/${validSha}`, {
      headers: { Authorization: `Bearer ${token}` },
    });
    expect(fullGet.status).toBe(200);
    expect(fullGet.headers.get("Accept-Ranges")).toBe("bytes");
    expect(await fullGet.text()).toBe(payloadText);

    const rangeStartEnd = await exports.default.fetch(`http://localhost:8787/v1/blobs/${validSha}`, {
      headers: {
        Authorization: `Bearer ${token}`,
        Range: "bytes=2-6",
      },
    });
    expect(rangeStartEnd.status).toBe(206);
    expect(rangeStartEnd.headers.get("Content-Range")).toBe("bytes 2-6/16");
    expect(rangeStartEnd.headers.get("Content-Length")).toBe("5");
    expect(await rangeStartEnd.text()).toBe("23456");

    const rangeOpenEnd = await exports.default.fetch(`http://localhost:8787/v1/blobs/${validSha}`, {
      headers: {
        Authorization: `Bearer ${token}`,
        Range: "bytes=10-",
      },
    });
    expect(rangeOpenEnd.status).toBe(206);
    expect(rangeOpenEnd.headers.get("Content-Range")).toBe("bytes 10-15/16");
    expect(await rangeOpenEnd.text()).toBe("ABCDEF");

    const rangeSuffix = await exports.default.fetch(`http://localhost:8787/v1/blobs/${validSha}`, {
      headers: {
        Authorization: `Bearer ${token}`,
        Range: "bytes=-4",
      },
    });
    expect(rangeSuffix.status).toBe(206);
    expect(rangeSuffix.headers.get("Content-Range")).toBe("bytes 12-15/16");
    expect(await rangeSuffix.text()).toBe("CDEF");

    const rangeOob = await exports.default.fetch(`http://localhost:8787/v1/blobs/${validSha}`, {
      headers: {
        Authorization: `Bearer ${token}`,
        Range: "bytes=999-1005",
      },
    });
    expect(rangeOob.status).toBe(416);
    expect(rangeOob.headers.get("Content-Range")).toBe("bytes */16");

    const rangeBad = await exports.default.fetch(`http://localhost:8787/v1/blobs/${validSha}`, {
      headers: {
        Authorization: `Bearer ${token}`,
        Range: "bytes=8-3",
      },
    });
    expect(rangeBad.status).toBe(416);
  });
});

describe("Structured Item Query (line-range, JSONPath, JSONL)", () => {
  it("supports line-range slicing, JSONPath extraction, and JSONL filter/projection/pagination", async () => {
    const token = await setupOwnerAndToken();

    const mdItem = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        kind: "markdown",
        mime_type: "text/markdown",
        title: "Lines Doc",
        content_inline: "line1\nline2\nline3\nline4\nline5",
      }),
    });
    expect(mdItem.status).toBe(201);
    const mdBody = await mdItem.json<{ id: string }>();

    const lineQuery = await exports.default.fetch(
      `http://localhost:8787/v1/items/${mdBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ start_line: 2, end_line: 4 }),
      },
    );
    expect(lineQuery.status).toBe(200);
    const lineResult = await lineQuery.json<{
      mode: string;
      total_lines: number;
      lines: string[];
      text: string;
    }>();
    expect(lineResult.mode).toBe("lines");
    expect(lineResult.total_lines).toBe(5);
    expect(lineResult.lines).toEqual(["line2", "line3", "line4"]);
    expect(lineResult.text).toBe("line2\nline3\nline4");

    const jsonPayload = JSON.stringify({
      workspace: "typica",
      users: [
        { id: 1, name: "Alice", role: "admin" },
        { id: 2, name: "Bob", role: "reader" },
        { id: 3, name: "Cara", role: "admin" },
      ],
    });
    const jsonItem = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        kind: "json",
        mime_type: "application/json",
        title: "Users JSON",
        content_inline: jsonPayload,
      }),
    });
    const jsonBody = await jsonItem.json<{ id: string }>();

    const jsonPathRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${jsonBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ jsonpath: "$.users[?(@.role == 'admin')].name" }),
      },
    );
    expect(jsonPathRes.status).toBe(200);
    const jpBody = await jsonPathRes.json<{ mode: string; matches: unknown[]; count: number }>();
    expect(jpBody.mode).toBe("jsonpath");
    expect(jpBody.matches).toEqual(["Alice", "Cara"]);
    expect(jpBody.count).toBe(2);

    const jsonlText = [
      JSON.stringify({ id: 1, status: "ok", tag: "alpha-test", meta: { score: 90 } }),
      JSON.stringify({ id: 2, status: "fail", tag: "beta-prod", meta: { score: 40 } }),
      JSON.stringify({ id: 3, status: "ok", tag: "alpha-prod", meta: { score: 95 } }),
      JSON.stringify({ id: 4, status: "ok", tag: "alpha-stage", meta: { score: 85 } }),
    ].join("\n");
    const jsonlSha = await sha256Hex(jsonlText);

    await exports.default.fetch(`http://localhost:8787/v1/blobs/upload/${jsonlSha}`, {
      method: "PUT",
      headers: {
        "Content-Type": "application/x-ndjson",
        Authorization: `Bearer ${token}`,
      },
      body: jsonlText,
    });
    await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        sha256: jsonlSha,
        mime_type: "application/x-ndjson",
        byte_size: new TextEncoder().encode(jsonlText).byteLength,
      }),
    });

    const jsonlItem = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        kind: "jsonl",
        mime_type: "application/x-ndjson",
        title: "Eval Results",
        blob_sha256: jsonlSha,
      }),
    });
    expect(jsonlItem.status).toBe(201);
    const jsonlItemBody = await jsonlItem.json<{ id: string }>();

    const jsonlQuery = await exports.default.fetch(
      `http://localhost:8787/v1/items/${jsonlItemBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({
          filters: [
            { field: "status", op: "eq", value: "ok" },
            { field: "tag", op: "contains", value: "alpha" },
          ],
          fields: ["id", "meta.score"],
          offset: 1,
          limit: 1,
        }),
      },
    );
    expect(jsonlQuery.status).toBe(200);
    const jsonlResult = await jsonlQuery.json<{
      mode: string;
      total_rows: number;
      matched_rows: number;
      rows: unknown[];
    }>();
    expect(jsonlResult.mode).toBe("jsonl");
    expect(jsonlResult.total_rows).toBe(4);
    expect(jsonlResult.matched_rows).toBe(3);
    expect(jsonlResult.rows).toEqual([{ id: 3, meta: { score: 95 } }]);

    const badJsonPath = await exports.default.fetch(
      `http://localhost:8787/v1/items/${jsonBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ jsonpath: "users.name" }),
      },
    );
    expect(badJsonPath.status).toBe(400);

    const badLineRange = await exports.default.fetch(
      `http://localhost:8787/v1/items/${mdBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ start_line: 4, end_line: 2 }),
      },
    );
    expect(badLineRange.status).toBe(400);

    const htmlBlobText = "<html>\n<body>\n<h1>Hello</h1>\n</body>\n</html>";
    const htmlSha = await sha256Hex(htmlBlobText);
    await exports.default.fetch(`http://localhost:8787/v1/blobs/upload/${htmlSha}`, {
      method: "PUT",
      headers: {
        "Content-Type": "text/html",
        Authorization: `Bearer ${token}`,
      },
      body: htmlBlobText,
    });
    await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        sha256: htmlSha,
        mime_type: "text/html",
        byte_size: new TextEncoder().encode(htmlBlobText).byteLength,
      }),
    });
    const htmlItem = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        kind: "html",
        mime_type: "text/html",
        title: "Large HTML",
        blob_sha256: htmlSha,
      }),
    });
    const htmlBody = await htmlItem.json<{ id: string }>();

    const htmlSlice = await exports.default.fetch(
      `http://localhost:8787/v1/items/${htmlBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ start_line: 2, end_line: 3 }),
      },
    );
    expect(htmlSlice.status).toBe(200);
    const htmlSliceBody = await htmlSlice.json<{ lines: string[] }>();
    expect(htmlSliceBody.lines).toEqual(["<body>", "<h1>Hello</h1>"]);
  });
});
