import { applyD1Migrations, type D1Migration } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { bytesToHex, sha256Bytes, sha256Hex } from "../src/auth/index";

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
    testEnv.DB.prepare("DELETE FROM blob_grants"),
    testEnv.DB.prepare("DELETE FROM blobs"),
    testEnv.DB.prepare("DELETE FROM tags"),
    testEnv.DB.prepare("DELETE FROM folders"),
    testEnv.DB.prepare("DELETE FROM sync_mutations"),
    testEnv.DB.prepare("DELETE FROM sync_log"),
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

async function createFolderAndToken(
  ownerToken: string,
  folderName: string,
  scopes: string[],
): Promise<{ folderId: string; token: string }> {
  const folderRes = await exports.default.fetch("http://localhost:8787/v1/folders", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${ownerToken}`,
    },
    body: JSON.stringify({ name: folderName }),
  });
  expect(folderRes.status).toBe(201);
  const folderBody = await folderRes.json<{ id: string }>();

  const tokenRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${ownerToken}`,
    },
    body: JSON.stringify({
      name: `${folderName} token`,
      token_type: "mcp",
      scopes,
      folder_scope: [folderBody.id],
    }),
  });
  expect(tokenRes.status).toBe(201);
  const tokenBody = await tokenRes.json<{ token: string }>();
  return { folderId: folderBody.id, token: tokenBody.token };
}

async function uploadAndCommitBlob(ownerToken: string, text: string): Promise<string> {
  const sha = await sha256Hex(text);
  const uploadRes = await exports.default.fetch(`http://localhost:8787/v1/blobs/upload/${sha}`, {
    method: "PUT",
    headers: {
      "Content-Type": "application/octet-stream",
      Authorization: `Bearer ${ownerToken}`,
    },
    body: text,
  });
  expect([200, 201]).toContain(uploadRes.status);
  const commitRes = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${ownerToken}`,
    },
    body: JSON.stringify({
      sha256: sha,
      mime_type: "application/octet-stream",
      byte_size: new TextEncoder().encode(text).byteLength,
    }),
  });
  expect([200, 201]).toContain(commitRes.status);
  return sha;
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

  it("denies folder-scoped blob reads unless referenced in an allowed folder", async () => {
    const ownerToken = await setupOwnerAndToken();
    const { folderId: allowedFolderId, token: allowedReaderToken } = await createFolderAndToken(
      ownerToken,
      "Allowed",
      ["items:read"],
    );
    const { folderId: restrictedFolderId } = await createFolderAndToken(
      ownerToken,
      "Restricted",
      ["items:read"],
    );

    const unreferencedSha = await uploadAndCommitBlob(ownerToken, "unreferenced-secret-blob");
    const restrictedSoftDeletedSha = await uploadAndCommitBlob(
      ownerToken,
      "soft-deleted-restricted-blob",
    );
    const restrictedHistorySha = await uploadAndCommitBlob(
      ownerToken,
      "historical-restricted-blob",
    );
    const restrictedReplacementSha = await uploadAndCommitBlob(
      ownerToken,
      "replacement-restricted-blob",
    );
    const allowedHistorySha = await uploadAndCommitBlob(ownerToken, "historical-allowed-blob");
    const allowedReplacementSha = await uploadAndCommitBlob(
      ownerToken,
      "replacement-allowed-blob",
    );

    const unreferencedGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${unreferencedSha}`,
      { headers: { Authorization: `Bearer ${allowedReaderToken}` } },
    );
    expect(unreferencedGet.status).toBe(403);

    const softDeletedItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        folder_id: restrictedFolderId,
        kind: "file",
        title: "Soft Deleted Blob Item",
        blob_sha256: restrictedSoftDeletedSha,
      }),
    });
    expect(softDeletedItemRes.status).toBe(201);
    const softDeletedItem = await softDeletedItemRes.json<{ id: string }>();

    const softDelRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${softDeletedItem.id}`,
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    expect(softDelRes.status).toBe(200);

    const deniedSoftDeletedGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${restrictedSoftDeletedSha}`,
      { headers: { Authorization: `Bearer ${allowedReaderToken}` } },
    );
    expect(deniedSoftDeletedGet.status).toBe(403);

    const restrictedHistItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        folder_id: restrictedFolderId,
        kind: "file",
        title: "Restricted Historical Item",
        blob_sha256: restrictedHistorySha,
      }),
    });
    expect(restrictedHistItemRes.status).toBe(201);
    const restrictedHistItem = await restrictedHistItemRes.json<{ id: string }>();

    const patchRestrictedRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${restrictedHistItem.id}`,
      {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          base_revision: 1,
          blob_sha256: restrictedReplacementSha,
        }),
      },
    );
    expect(patchRestrictedRes.status).toBe(200);

    const deniedHistGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${restrictedHistorySha}`,
      { headers: { Authorization: `Bearer ${allowedReaderToken}` } },
    );
    expect(deniedHistGet.status).toBe(403);

    const allowedHistItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        folder_id: allowedFolderId,
        kind: "file",
        title: "Allowed Historical Item",
        blob_sha256: allowedHistorySha,
      }),
    });
    expect(allowedHistItemRes.status).toBe(201);
    const allowedHistItem = await allowedHistItemRes.json<{ id: string }>();

    const patchAllowedRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${allowedHistItem.id}`,
      {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          base_revision: 1,
          blob_sha256: allowedReplacementSha,
        }),
      },
    );
    expect(patchAllowedRes.status).toBe(200);

    const allowedActiveGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${allowedReplacementSha}`,
      { headers: { Authorization: `Bearer ${allowedReaderToken}` } },
    );
    expect(allowedActiveGet.status).toBe(200);
    expect(await allowedActiveGet.text()).toBe("replacement-allowed-blob");

    const allowedHistGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${allowedHistorySha}`,
      { headers: { Authorization: `Bearer ${allowedReaderToken}` } },
    );
    expect(allowedHistGet.status).toBe(200);
    expect(await allowedHistGet.text()).toBe("historical-allowed-blob");

    const ownerUnreferencedGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${unreferencedSha}`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(ownerUnreferencedGet.status).toBe(200);
  });

  it("enforces blob provenance across presign, commit, and item attachment for scoped tokens", async () => {
    const ownerToken = await setupOwnerAndToken();
    const { folderId: allowedFolderId, token: scopedToken } = await createFolderAndToken(
      ownerToken,
      "Allowed",
      ["items:read", "items:write"],
    );
    const { folderId: restrictedFolderId } = await createFolderAndToken(
      ownerToken,
      "Restricted",
      ["items:read", "items:write"],
    );

    const outOfScopeText = "secret-restricted-blob-payload";
    const outOfScopeBytes = new TextEncoder().encode(outOfScopeText);
    const outOfScopeSha = await uploadAndCommitBlob(ownerToken, outOfScopeText);

    const restrictedItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        folder_id: restrictedFolderId,
        kind: "file",
        title: "Restricted Blob Item",
        blob_sha256: outOfScopeSha,
      }),
    });
    expect(restrictedItemRes.status).toBe(201);

    const presignProbe = await exports.default.fetch("http://localhost:8787/v1/blobs/presign", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${scopedToken}`,
      },
      body: JSON.stringify({
        sha256: outOfScopeSha,
        mime_type: "application/octet-stream",
        byte_size: outOfScopeBytes.byteLength,
      }),
    });
    expect(presignProbe.status).toBe(200);
    const presignProbeBody = await presignProbe.json<{
      exists: boolean;
      deduplicated: boolean;
      upload_url: string | null;
    }>();
    expect(presignProbeBody.exists).toBe(false);
    expect(presignProbeBody.deduplicated).toBe(false);
    expect(presignProbeBody.upload_url).toBe(`/v1/blobs/upload/${outOfScopeSha}`);

    const commitWithoutUpload = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/commit",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: JSON.stringify({
          sha256: outOfScopeSha,
          mime_type: "application/octet-stream",
          byte_size: outOfScopeBytes.byteLength,
        }),
      },
    );
    expect(commitWithoutUpload.status).toBe(403);

    const createAttachDenied = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${scopedToken}`,
      },
      body: JSON.stringify({
        folder_id: allowedFolderId,
        kind: "file",
        title: "Attempted Attach",
        blob_sha256: outOfScopeSha,
      }),
    });
    expect(createAttachDenied.status).toBe(403);

    const allowedItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${scopedToken}`,
      },
      body: JSON.stringify({
        folder_id: allowedFolderId,
        kind: "markdown",
        title: "Allowed Note",
        content_inline: "initial text",
      }),
    });
    expect(allowedItemRes.status).toBe(201);
    const allowedItem = await allowedItemRes.json<{ id: string }>();

    const patchAttachDenied = await exports.default.fetch(
      `http://localhost:8787/v1/items/${allowedItem.id}`,
      {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: JSON.stringify({
          base_revision: 1,
          blob_sha256: outOfScopeSha,
        }),
      },
    );
    expect(patchAttachDenied.status).toBe(403);

    const scopedText = "scoped-token-genuine-upload-bytes";
    const scopedBytes = new TextEncoder().encode(scopedText);
    const scopedSha = await sha256Hex(scopedText);

    const scopedUploadRes = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/upload/${scopedSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/octet-stream",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: scopedText,
      },
    );
    expect(scopedUploadRes.status).toBe(201);

    const scopedCommitRes = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${scopedToken}`,
      },
      body: JSON.stringify({
        sha256: scopedSha,
        mime_type: "application/octet-stream",
        byte_size: scopedBytes.byteLength,
      }),
    });
    expect(scopedCommitRes.status).toBe(201);

    const scopedAttachRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${scopedToken}`,
      },
      body: JSON.stringify({
        folder_id: allowedFolderId,
        kind: "file",
        title: "Scoped Uploaded File",
        blob_sha256: scopedSha,
      }),
    });
    expect(scopedAttachRes.status).toBe(201);

    const scopedReadRes = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${scopedSha}`,
      { headers: { Authorization: `Bearer ${scopedToken}` } },
    );
    expect(scopedReadRes.status).toBe(200);
    expect(await scopedReadRes.text()).toBe(scopedText);

    const dedupUploadRes = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/upload/${outOfScopeSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/octet-stream",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: outOfScopeText,
      },
    );
    expect(dedupUploadRes.status).toBe(200);

    const dedupCommitRes = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${scopedToken}`,
      },
      body: JSON.stringify({
        sha256: outOfScopeSha,
        mime_type: "application/octet-stream",
        byte_size: outOfScopeBytes.byteLength,
      }),
    });
    expect(dedupCommitRes.status).toBe(200);

    const dedupPatchRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${allowedItem.id}`,
      {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: JSON.stringify({
          base_revision: 1,
          blob_sha256: outOfScopeSha,
        }),
      },
    );
    expect(dedupPatchRes.status).toBe(200);
  });

  it("guides >20 MB presign to multipart and supports create, uploadPart, complete, Range GET, and abort", async () => {
    const ownerToken = await setupOwnerAndToken();
    const thresholdBytes = 20 * 1024 * 1024;
    const partSizeBytes = 5 * 1024 * 1024;

    const part1 = new Uint8Array(partSizeBytes);
    part1.fill(0x41);
    const tailText = "0123456789ABCDEF_MULTIPART_TAIL_END";
    const part2 = new TextEncoder().encode(tailText);
    const fullBytes = new Uint8Array(part1.byteLength + part2.byteLength);
    fullBytes.set(part1, 0);
    fullBytes.set(part2, part1.byteLength);

    const mpSha = bytesToHex(await sha256Bytes(fullBytes));
    const expectedKey = `blobs/${mpSha.slice(0, 2)}/${mpSha.slice(2, 4)}/${mpSha}`;

    const presignAtThreshold = await exports.default.fetch("http://localhost:8787/v1/blobs/presign", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        sha256: mpSha,
        mime_type: "video/mp4",
        byte_size: thresholdBytes,
      }),
    });
    expect(presignAtThreshold.status).toBe(200);
    const thresholdBody = await presignAtThreshold.json<{
      upload_method: string;
      upload_url: string | null;
      multipart?: unknown;
    }>();
    expect(thresholdBody.upload_method).toBe("PUT");
    expect(thresholdBody.upload_url).toBe(`/v1/blobs/upload/${mpSha}`);
    expect(thresholdBody.multipart).toBeUndefined();

    const presignLarge = await exports.default.fetch("http://localhost:8787/v1/blobs/presign", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        sha256: mpSha,
        mime_type: "video/mp4",
        byte_size: thresholdBytes + 1,
      }),
    });
    expect(presignLarge.status).toBe(200);
    const largeBody = await presignLarge.json<{
      exists: boolean;
      deduplicated: boolean;
      upload_method: string;
      upload_url: string | null;
      commit_url: string;
      multipart?: {
        create_url: string;
        part_size_bytes: number;
        threshold_bytes: number;
      };
    }>();
    expect(largeBody.exists).toBe(false);
    expect(largeBody.deduplicated).toBe(false);
    expect(largeBody.upload_method).toBe("MULTIPART");
    expect(largeBody.upload_url).toBeNull();
    expect(largeBody.commit_url).toBe("/v1/blobs/commit");
    expect(largeBody.multipart).toEqual({
      create_url: "/v1/blobs/multipart/create",
      part_size_bytes: partSizeBytes,
      threshold_bytes: thresholdBytes,
    });

    const createRes = await exports.default.fetch("http://localhost:8787/v1/blobs/multipart/create", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        sha256: mpSha,
        mime_type: "video/mp4",
        byte_size: fullBytes.byteLength,
      }),
    });
    expect([200, 201]).toContain(createRes.status);
    const createBody = await createRes.json<{
      upload_id: string | null;
      key: string;
      sha256: string;
    }>();
    expect(createBody.upload_id).toBeTruthy();
    expect(createBody.key).toBe(expectedKey);
    expect(createBody.sha256).toBe(mpSha);

    const uploadId = createBody.upload_id!;
    const part1Res = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(uploadId)}/part/1?sha256=${mpSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/octet-stream",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: part1,
      },
    );
    expect(part1Res.status).toBe(200);
    const part1Body = await part1Res.json<{ part_number: number; etag: string }>();
    expect(part1Body.part_number).toBe(1);
    expect(part1Body.etag.length).toBeGreaterThan(0);

    const part2Res = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(uploadId)}/part/2?sha256=${mpSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/octet-stream",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: part2,
      },
    );
    expect(part2Res.status).toBe(200);
    const part2Body = await part2Res.json<{ part_number: number; etag: string }>();
    expect(part2Body.part_number).toBe(2);
    expect(part2Body.etag.length).toBeGreaterThan(0);

    const completeRes = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(uploadId)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          sha256: mpSha,
          parts: [
            { part_number: 2, etag: part2Body.etag },
            { part_number: 1, etag: part1Body.etag },
          ],
          mime_type: "video/mp4",
          byte_size: fullBytes.byteLength,
        }),
      },
    );
    expect(completeRes.status).toBe(200);
    const completeBody = await completeRes.json<{
      sha256: string;
      r2_key: string;
      byte_size: number;
      mime_type: string;
    }>();
    expect(completeBody).toEqual({
      sha256: mpSha,
      r2_key: expectedKey,
      byte_size: fullBytes.byteLength,
      mime_type: "video/mp4",
    });

    const commitRes = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        sha256: mpSha,
        mime_type: "video/mp4",
        byte_size: fullBytes.byteLength,
      }),
    });
    expect(commitRes.status).toBe(201);

    const dedupCreateRes = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          sha256: mpSha,
          mime_type: "video/mp4",
          byte_size: fullBytes.byteLength,
        }),
      },
    );
    expect(dedupCreateRes.status).toBe(200);
    const dedupCreateBody = await dedupCreateRes.json<{
      deduplicated?: boolean;
      upload_id: string | null;
      key: string;
      sha256: string;
    }>();
    expect(dedupCreateBody.deduplicated).toBe(true);
    expect(dedupCreateBody.upload_id).toBeNull();
    expect(dedupCreateBody.key).toBe(expectedKey);

    const fullGet = await exports.default.fetch(`http://localhost:8787/v1/blobs/${mpSha}`, {
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    expect(fullGet.status).toBe(200);
    expect(fullGet.headers.get("Content-Type")).toBe("video/mp4");
    expect(fullGet.headers.get("Content-Length")).toBe(String(fullBytes.byteLength));
    expect(fullGet.headers.get("Accept-Ranges")).toBe("bytes");
    await fullGet.body?.cancel();

    const rangeStart = partSizeBytes;
    const rangeEnd = partSizeBytes + 15;
    const rangeGet = await exports.default.fetch(`http://localhost:8787/v1/blobs/${mpSha}`, {
      headers: {
        Authorization: `Bearer ${ownerToken}`,
        Range: `bytes=${rangeStart}-${rangeEnd}`,
      },
    });
    expect(rangeGet.status).toBe(206);
    expect(rangeGet.headers.get("Content-Range")).toBe(
      `bytes ${rangeStart}-${rangeEnd}/${fullBytes.byteLength}`,
    );
    expect(await rangeGet.text()).toBe(tailText.slice(0, 16));

    const mismatchSha = await sha256Hex("multipart-size-mismatch-payload");
    const mismatchCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          sha256: mismatchSha,
          mime_type: "application/octet-stream",
          byte_size: 999,
        }),
      },
    );
    expect([200, 201]).toContain(mismatchCreate.status);
    const mismatchCreateBody = await mismatchCreate.json<{ upload_id: string }>();
    const mismatchPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(mismatchCreateBody.upload_id)}/part/1?sha256=${mismatchSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${ownerToken}` },
        body: "tiny-part",
      },
    );
    expect(mismatchPart.status).toBe(200);
    const mismatchPartBody = await mismatchPart.json<{ part_number: number; etag: string }>();
    const mismatchComplete = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(mismatchCreateBody.upload_id)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          sha256: mismatchSha,
          parts: [{ part_number: 1, etag: mismatchPartBody.etag }],
          byte_size: 999,
        }),
      },
    );
    expect(mismatchComplete.status).toBe(422);
    expect(
      await testEnv.BLOBS.head(
        `blobs/${mismatchSha.slice(0, 2)}/${mismatchSha.slice(2, 4)}/${mismatchSha}`,
      ),
    ).toBeNull();

    const abortSha = await sha256Hex("multipart-abort-payload");
    const abortCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          sha256: abortSha,
          mime_type: "application/octet-stream",
          byte_size: 16,
        }),
      },
    );
    expect([200, 201]).toContain(abortCreate.status);
    const abortCreateBody = await abortCreate.json<{ upload_id: string; key: string }>();
    const abortPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(abortCreateBody.upload_id)}/part/1?sha256=${abortSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${ownerToken}` },
        body: "aborted-part",
      },
    );
    expect(abortPart.status).toBe(200);
    const abortPartBody = await abortPart.json<{ part_number: number; etag: string }>();

    const abortRes = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(abortCreateBody.upload_id)}?sha256=${abortSha}`,
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    expect(abortRes.status).toBe(200);

    const completeAfterAbort = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(abortCreateBody.upload_id)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          sha256: abortSha,
          parts: [{ part_number: 1, etag: abortPartBody.etag }],
          byte_size: 12,
        }),
      },
    );
    expect(completeAfterAbort.status).toBe(404);
    expect(await testEnv.BLOBS.head(abortCreateBody.key)).toBeNull();
  });

  it("enforces ACL and provenance across multipart uploads and thumbnail routes", async () => {
    const ownerToken = await setupOwnerAndToken();
    const { folderId: allowedFolderId, token: allowedToken } = await createFolderAndToken(
      ownerToken,
      "Allowed",
      ["items:read", "items:write"],
    );
    const { folderId: restrictedFolderId } = await createFolderAndToken(
      ownerToken,
      "Restricted",
      ["items:read"],
    );

    const restrictedText = "restricted-blob-with-thumbnail";
    const restrictedSha = await uploadAndCommitBlob(ownerToken, restrictedText);
    const restrictedItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        folder_id: restrictedFolderId,
        kind: "image",
        title: "Restricted Image",
        blob_sha256: restrictedSha,
      }),
    });
    expect(restrictedItemRes.status).toBe(201);

    const probeCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: restrictedSha,
          mime_type: "image/png",
          byte_size: 10,
        }),
      },
    );
    expect([200, 201]).toContain(probeCreate.status);
    const probeCreateBody = await probeCreate.json<{
      deduplicated?: boolean;
      upload_id: string | null;
    }>();
    expect(probeCreateBody.deduplicated).not.toBe(true);
    expect(probeCreateBody.upload_id).toBeTruthy();

    const hijackPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(probeCreateBody.upload_id!)}/part/1?sha256=${restrictedSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${allowedToken}` },
        body: "tampered",
      },
    );
    expect(hijackPart.status).toBe(200);
    const hijackPartBody = await hijackPart.json<{ part_number: number; etag: string }>();

    const hijackComplete = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(probeCreateBody.upload_id!)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: restrictedSha,
          parts: [{ part_number: 1, etag: hijackPartBody.etag }],
          byte_size: 8,
        }),
      },
    );
    expect(hijackComplete.status).toBe(422);

    const ownerStillReadsOriginal = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${restrictedSha}`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(ownerStillReadsOriginal.status).toBe(200);
    expect(await ownerStillReadsOriginal.text()).toBe(restrictedText);

    const scopedDeniedGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${restrictedSha}`,
      { headers: { Authorization: `Bearer ${allowedToken}` } },
    );
    expect(scopedDeniedGet.status).toBe(403);

    const ownerThumbPut = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/thumb/${restrictedSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "image/webp",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: "restricted-webp-bytes",
      },
    );
    expect([200, 201]).toContain(ownerThumbPut.status);
    const expectedThumbKey = `thumbs/${restrictedSha.slice(0, 2)}/${restrictedSha.slice(2, 4)}/${restrictedSha}.webp`;
    const thumbRow = await testEnv.DB.prepare("SELECT thumb_r2_key FROM blobs WHERE sha256 = ?")
      .bind(restrictedSha)
      .first<{ thumb_r2_key: string | null }>();
    expect(thumbRow?.thumb_r2_key).toBe(expectedThumbKey);

    const ownerThumbGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${restrictedSha}/thumb`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(ownerThumbGet.status).toBe(200);
    expect(ownerThumbGet.headers.get("Content-Type")).toBe("image/webp");
    expect(ownerThumbGet.headers.get("ETag")).toBeTruthy();
    expect(await ownerThumbGet.text()).toBe("restricted-webp-bytes");

    const scopedThumbPutDenied = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/thumb/${restrictedSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "image/webp",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: "overwrite-attempt",
      },
    );
    expect(scopedThumbPutDenied.status).toBe(403);

    const scopedThumbGetDenied = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${restrictedSha}/thumb`,
      { headers: { Authorization: `Bearer ${allowedToken}` } },
    );
    expect(scopedThumbGetDenied.status).toBe(403);

    const scopedPayload = "scoped-multipart-video-payload";
    const scopedBytes = new TextEncoder().encode(scopedPayload);
    const scopedSha = await sha256Hex(scopedPayload);
    const scopedCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: scopedSha,
          mime_type: "video/mp4",
          byte_size: scopedBytes.byteLength,
        }),
      },
    );
    expect([200, 201]).toContain(scopedCreate.status);
    const scopedCreateBody = await scopedCreate.json<{ upload_id: string }>();
    const scopedPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(scopedCreateBody.upload_id)}/part/1?sha256=${scopedSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${allowedToken}` },
        body: scopedBytes,
      },
    );
    expect(scopedPart.status).toBe(200);
    const scopedPartBody = await scopedPart.json<{ part_number: number; etag: string }>();
    const scopedComplete = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(scopedCreateBody.upload_id)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: scopedSha,
          parts: [{ part_number: 1, etag: scopedPartBody.etag }],
          mime_type: "video/mp4",
          byte_size: scopedBytes.byteLength,
        }),
      },
    );
    expect(scopedComplete.status).toBe(200);

    const scopedThumbPut = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/thumb/${scopedSha}`,
      {
        method: "PUT",
        headers: {
          "Content-Type": "image/webp",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: "allowed-poster-webp",
      },
    );
    expect([200, 201]).toContain(scopedThumbPut.status);

    const scopedCommit = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${allowedToken}`,
      },
      body: JSON.stringify({
        sha256: scopedSha,
        mime_type: "video/mp4",
        byte_size: scopedBytes.byteLength,
      }),
    });
    expect(scopedCommit.status).toBe(201);

    const scopedAttach = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${allowedToken}`,
      },
      body: JSON.stringify({
        folder_id: allowedFolderId,
        kind: "video",
        title: "Allowed Video",
        blob_sha256: scopedSha,
      }),
    });
    expect(scopedAttach.status).toBe(201);

    const scopedThumbGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${scopedSha}/thumb`,
      { headers: { Authorization: `Bearer ${allowedToken}` } },
    );
    expect(scopedThumbGet.status).toBe(200);
    expect(scopedThumbGet.headers.get("Content-Type")).toBe("image/webp");
    expect(scopedThumbGet.headers.get("ETag")).toBeTruthy();
    expect(await scopedThumbGet.text()).toBe("allowed-poster-webp");

    const missingThumbSha = await sha256Hex("no-thumbnail-uploaded");
    const missingThumbGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${missingThumbSha}/thumb`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(missingThumbGet.status).toBe(404);
  });

  it("rejects multipart complete when payload bytes do not match declared sha256 and allows retry with valid bytes", async () => {
    const ownerToken = await setupOwnerAndToken();
    const { token: scopedToken } = await createFolderAndToken(ownerToken, "Multipart Integrity", [
      "items:read",
      "items:write",
    ]);

    const trueText = "valid-multipart-payload-0001";
    const corruptedText = "wrong-multipart-payload-0001";
    const trueBytes = new TextEncoder().encode(trueText);
    const corruptedBytes = new TextEncoder().encode(corruptedText);
    expect(trueBytes.byteLength).toBe(corruptedBytes.byteLength);

    const trueSha = await sha256Hex(trueText);
    const corruptedSha = await sha256Hex(corruptedText);
    const expectedKey = `blobs/${trueSha.slice(0, 2)}/${trueSha.slice(2, 4)}/${trueSha}`;

    const badCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: JSON.stringify({
          sha256: trueSha,
          mime_type: "application/octet-stream",
          byte_size: trueBytes.byteLength,
        }),
      },
    );
    expect(badCreate.status).toBe(201);
    const badCreateBody = await badCreate.json<{ upload_id: string }>();

    const badPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(badCreateBody.upload_id)}/part/1?sha256=${trueSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${scopedToken}` },
        body: corruptedBytes,
      },
    );
    expect(badPart.status).toBe(200);
    const badPartBody = await badPart.json<{ part_number: number; etag: string }>();

    const badComplete = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(badCreateBody.upload_id)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: JSON.stringify({
          sha256: trueSha,
          parts: [{ part_number: 1, etag: badPartBody.etag }],
          mime_type: "application/octet-stream",
          byte_size: trueBytes.byteLength,
        }),
      },
    );
    expect(badComplete.status).toBe(422);
    const badCompleteBody = await badComplete.json<{
      error: string;
      expected: string;
      actual: string;
    }>();
    expect(badCompleteBody).toEqual({
      error: "SHA-256 mismatch",
      expected: trueSha,
      actual: corruptedSha,
    });

    expect(await testEnv.BLOBS.head(expectedKey)).toBeNull();

    const scopedGetAfterFail = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${trueSha}`,
      { headers: { Authorization: `Bearer ${scopedToken}` } },
    );
    expect(scopedGetAfterFail.status).toBe(403);

    const ownerGetAfterFail = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${trueSha}`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(ownerGetAfterFail.status).toBe(404);

    const retryCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: JSON.stringify({
          sha256: trueSha,
          mime_type: "application/octet-stream",
          byte_size: trueBytes.byteLength,
        }),
      },
    );
    expect(retryCreate.status).toBe(201);
    const retryCreateBody = await retryCreate.json<{ upload_id: string }>();

    const retryPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(retryCreateBody.upload_id)}/part/1?sha256=${trueSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${scopedToken}` },
        body: trueBytes,
      },
    );
    expect(retryPart.status).toBe(200);
    const retryPartBody = await retryPart.json<{ part_number: number; etag: string }>();

    const retryComplete = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(retryCreateBody.upload_id)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${scopedToken}`,
        },
        body: JSON.stringify({
          sha256: trueSha,
          parts: [{ part_number: 1, etag: retryPartBody.etag }],
          mime_type: "application/octet-stream",
          byte_size: trueBytes.byteLength,
        }),
      },
    );
    expect(retryComplete.status).toBe(200);
    expect(await retryComplete.json()).toEqual({
      sha256: trueSha,
      r2_key: expectedKey,
      byte_size: trueBytes.byteLength,
      mime_type: "application/octet-stream",
    });

    const retryCommit = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${scopedToken}`,
      },
      body: JSON.stringify({
        sha256: trueSha,
        mime_type: "application/octet-stream",
        byte_size: trueBytes.byteLength,
      }),
    });
    expect(retryCommit.status).toBe(201);

    const retryGet = await exports.default.fetch(`http://localhost:8787/v1/blobs/${trueSha}`, {
      headers: { Authorization: `Bearer ${scopedToken}` },
    });
    expect(retryGet.status).toBe(200);
    expect(await retryGet.text()).toBe(trueText);
  });

  it("grants access on verified cross-folder duplicate multipart upload, rejects mismatched bytes with 422, and cleans up staging on mismatch and abort", async () => {
    const ownerToken = await setupOwnerAndToken();
    const { folderId: allowedFolderId, token: allowedToken } = await createFolderAndToken(
      ownerToken,
      "Allowed Multipart Dedup",
      ["items:read", "items:write"],
    );
    const { folderId: restrictedFolderId } = await createFolderAndToken(
      ownerToken,
      "Restricted Multipart Dedup",
      ["items:read"],
    );

    const sharedText = "cross-folder-multipart-blob-0001";
    const wrongText = "wrong-folder-multipart-blob-0001";
    const sharedBytes = new TextEncoder().encode(sharedText);
    const wrongBytes = new TextEncoder().encode(wrongText);
    expect(sharedBytes.byteLength).toBe(wrongBytes.byteLength);

    const sharedSha = await uploadAndCommitBlob(ownerToken, sharedText);
    const wrongSha = await sha256Hex(wrongText);
    const canonicalKey = `blobs/${sharedSha.slice(0, 2)}/${sharedSha.slice(2, 4)}/${sharedSha}`;

    const restrictedItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        folder_id: restrictedFolderId,
        kind: "file",
        title: "Restricted Shared File",
        blob_sha256: sharedSha,
      }),
    });
    expect(restrictedItemRes.status).toBe(201);

    const originalHead = await testEnv.BLOBS.head(canonicalKey);
    expect(originalHead).not.toBeNull();

    const preDeniedGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${sharedSha}`,
      { headers: { Authorization: `Bearer ${allowedToken}` } },
    );
    expect(preDeniedGet.status).toBe(403);

    const preDeniedCommit = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${allowedToken}`,
      },
      body: JSON.stringify({
        sha256: sharedSha,
        mime_type: "application/octet-stream",
        byte_size: sharedBytes.byteLength,
      }),
    });
    expect(preDeniedCommit.status).toBe(403);

    const mismatchCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: sharedSha,
          mime_type: "application/octet-stream",
          byte_size: sharedBytes.byteLength,
        }),
      },
    );
    expect(mismatchCreate.status).toBe(201);
    const mismatchCreateBody = await mismatchCreate.json<{
      deduplicated: boolean;
      upload_id: string | null;
      key: string;
      r2_key: string;
    }>();
    expect(mismatchCreateBody.deduplicated).toBe(false);
    expect(mismatchCreateBody.upload_id).toBeTruthy();
    expect(mismatchCreateBody.key).toBe(canonicalKey);
    expect(mismatchCreateBody.r2_key).toBe(canonicalKey);

    const mismatchPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(mismatchCreateBody.upload_id!)}/part/1?sha256=${sharedSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${allowedToken}` },
        body: wrongBytes,
      },
    );
    expect(mismatchPart.status).toBe(200);
    const mismatchPartBody = await mismatchPart.json<{ part_number: number; etag: string }>();

    const mismatchComplete = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(mismatchCreateBody.upload_id!)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: sharedSha,
          parts: [{ part_number: 1, etag: mismatchPartBody.etag }],
          mime_type: "application/octet-stream",
          byte_size: sharedBytes.byteLength,
        }),
      },
    );
    expect(mismatchComplete.status).toBe(422);
    expect(await mismatchComplete.json()).toEqual({
      error: "SHA-256 mismatch",
      expected: sharedSha,
      actual: wrongSha,
    });

    const headAfterMismatch = await testEnv.BLOBS.head(canonicalKey);
    expect(headAfterMismatch?.etag).toBe(originalHead?.etag);
    const stagingAfterMismatch = await testEnv.BLOBS.list({ prefix: "blobs-staging/" });
    expect(stagingAfterMismatch.objects).toHaveLength(0);

    const replayMismatchComplete = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(mismatchCreateBody.upload_id!)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: sharedSha,
          parts: [{ part_number: 1, etag: mismatchPartBody.etag }],
          mime_type: "application/octet-stream",
          byte_size: sharedBytes.byteLength,
        }),
      },
    );
    expect(replayMismatchComplete.status).toBe(404);

    const postMismatchGet = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${sharedSha}`,
      { headers: { Authorization: `Bearer ${allowedToken}` } },
    );
    expect(postMismatchGet.status).toBe(403);

    const postMismatchCommit = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${allowedToken}`,
      },
      body: JSON.stringify({
        sha256: sharedSha,
        mime_type: "application/octet-stream",
        byte_size: sharedBytes.byteLength,
      }),
    });
    expect(postMismatchCommit.status).toBe(403);

    const abortCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: sharedSha,
          mime_type: "application/octet-stream",
          byte_size: sharedBytes.byteLength,
        }),
      },
    );
    expect(abortCreate.status).toBe(201);
    const abortCreateBody = await abortCreate.json<{ upload_id: string }>();

    const abortPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(abortCreateBody.upload_id)}/part/1?sha256=${sharedSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${allowedToken}` },
        body: sharedBytes,
      },
    );
    expect(abortPart.status).toBe(200);
    const abortPartBody = await abortPart.json<{ part_number: number; etag: string }>();

    const abortRes = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(abortCreateBody.upload_id)}?sha256=${sharedSha}`,
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${allowedToken}` },
      },
    );
    expect(abortRes.status).toBe(200);

    const completeAfterAbort = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(abortCreateBody.upload_id)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: sharedSha,
          parts: [{ part_number: 1, etag: abortPartBody.etag }],
          mime_type: "application/octet-stream",
          byte_size: sharedBytes.byteLength,
        }),
      },
    );
    expect(completeAfterAbort.status).toBe(404);
    const stagingAfterAbort = await testEnv.BLOBS.list({ prefix: "blobs-staging/" });
    expect(stagingAfterAbort.objects).toHaveLength(0);

    const validCreate = await exports.default.fetch(
      "http://localhost:8787/v1/blobs/multipart/create",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: sharedSha,
          mime_type: "application/octet-stream",
          byte_size: sharedBytes.byteLength,
        }),
      },
    );
    expect(validCreate.status).toBe(201);
    const validCreateBody = await validCreate.json<{ upload_id: string }>();

    const validPart = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(validCreateBody.upload_id)}/part/1?sha256=${sharedSha}`,
      {
        method: "PUT",
        headers: { Authorization: `Bearer ${allowedToken}` },
        body: sharedBytes,
      },
    );
    expect(validPart.status).toBe(200);
    const validPartBody = await validPart.json<{ part_number: number; etag: string }>();

    const validComplete = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(validCreateBody.upload_id)}/complete`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: sharedSha,
          parts: [{ part_number: 1, etag: validPartBody.etag }],
          mime_type: "application/octet-stream",
          byte_size: sharedBytes.byteLength,
        }),
      },
    );
    expect(validComplete.status).toBe(200);
    expect(await validComplete.json()).toEqual({
      sha256: sharedSha,
      r2_key: canonicalKey,
      byte_size: sharedBytes.byteLength,
      mime_type: "application/octet-stream",
    });

    const headAfterValid = await testEnv.BLOBS.head(canonicalKey);
    expect(headAfterValid?.etag).toBe(originalHead?.etag);
    const stagingAfterValid = await testEnv.BLOBS.list({ prefix: "blobs-staging/" });
    expect(stagingAfterValid.objects).toHaveLength(0);

    const validCommit = await exports.default.fetch("http://localhost:8787/v1/blobs/commit", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${allowedToken}`,
      },
      body: JSON.stringify({
        sha256: sharedSha,
        mime_type: "application/octet-stream",
        byte_size: sharedBytes.byteLength,
      }),
    });
    expect(validCommit.status).toBe(200);
    const validCommitBody = await validCommit.json<{ deduplicated: boolean; r2_key: string }>();
    expect(validCommitBody.deduplicated).toBe(true);
    expect(validCommitBody.r2_key).toBe(canonicalKey);

    const validGet = await exports.default.fetch(`http://localhost:8787/v1/blobs/${sharedSha}`, {
      headers: { Authorization: `Bearer ${allowedToken}` },
    });
    expect(validGet.status).toBe(200);
    expect(await validGet.text()).toBe(sharedText);

    const attachAllowed = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${allowedToken}`,
      },
      body: JSON.stringify({
        folder_id: allowedFolderId,
        kind: "file",
        title: "Allowed Shared File",
        blob_sha256: sharedSha,
      }),
    });
    expect(attachAllowed.status).toBe(201);

    const ownerStillReads = await exports.default.fetch(
      `http://localhost:8787/v1/blobs/${sharedSha}`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(ownerStillReads.status).toBe(200);
    expect(await ownerStillReads.text()).toBe(sharedText);
  });

  it("isolates concurrent duplicate multipart uploads for the same sha256 and token by session", async () => {
    const ownerToken = await setupOwnerAndToken();
    const { token: allowedToken } = await createFolderAndToken(
      ownerToken,
      "Allowed Concurrent Dedup",
      ["items:read", "items:write"],
    );
    const { folderId: restrictedFolderId } = await createFolderAndToken(
      ownerToken,
      "Restricted Concurrent Dedup",
      ["items:read"],
    );

    const sharedText = "concurrent-cross-folder-multipart-payload";
    const sharedBytes = new TextEncoder().encode(sharedText);
    const sharedSha = await sha256Hex(sharedText);
    await uploadAndCommitBlob(ownerToken, sharedText);
    const canonicalKey = `blobs/${sharedSha.slice(0, 2)}/${sharedSha.slice(2, 4)}/${sharedSha}`;

    const restrictedItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        folder_id: restrictedFolderId,
        kind: "file",
        title: "Restricted Concurrent Blob",
        blob_sha256: sharedSha,
      }),
    });
    expect(restrictedItemRes.status).toBe(201);

    const createSession = () =>
      exports.default.fetch("http://localhost:8787/v1/blobs/multipart/create", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${allowedToken}`,
        },
        body: JSON.stringify({
          sha256: sharedSha,
          mime_type: "application/octet-stream",
          byte_size: sharedBytes.byteLength,
        }),
      });

    const [createRes1, createRes2] = await Promise.all([createSession(), createSession()]);
    expect(createRes1.status).toBe(201);
    expect(createRes2.status).toBe(201);
    const createBody1 = await createRes1.json<{ upload_id: string }>();
    const createBody2 = await createRes2.json<{ upload_id: string }>();
    expect(createBody1.upload_id).not.toBe(createBody2.upload_id);

    const uploadPart = (uploadId: string) =>
      exports.default.fetch(
        `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(uploadId)}/part/1?sha256=${sharedSha}`,
        {
          method: "PUT",
          headers: { Authorization: `Bearer ${allowedToken}` },
          body: sharedBytes,
        },
      );

    const [partRes1, partRes2] = await Promise.all([
      uploadPart(createBody1.upload_id),
      uploadPart(createBody2.upload_id),
    ]);
    expect(partRes1.status).toBe(200);
    expect(partRes2.status).toBe(200);
    const partBody1 = await partRes1.json<{ part_number: number; etag: string }>();
    const partBody2 = await partRes2.json<{ part_number: number; etag: string }>();

    const completeSession = (uploadId: string, etag: string) =>
      exports.default.fetch(
        `http://localhost:8787/v1/blobs/multipart/${encodeURIComponent(uploadId)}/complete`,
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${allowedToken}`,
          },
          body: JSON.stringify({
            sha256: sharedSha,
            parts: [{ part_number: 1, etag }],
            mime_type: "application/octet-stream",
            byte_size: sharedBytes.byteLength,
          }),
        },
      );

    const [completeRes1, completeRes2] = await Promise.all([
      completeSession(createBody1.upload_id, partBody1.etag),
      completeSession(createBody2.upload_id, partBody2.etag),
    ]);
    expect(completeRes1.status).toBe(200);
    expect(completeRes2.status).toBe(200);
    expect(await completeRes1.json()).toEqual({
      sha256: sharedSha,
      r2_key: canonicalKey,
      byte_size: sharedBytes.byteLength,
      mime_type: "application/octet-stream",
    });
    expect(await completeRes2.json()).toEqual({
      sha256: sharedSha,
      r2_key: canonicalKey,
      byte_size: sharedBytes.byteLength,
      mime_type: "application/octet-stream",
    });

    const stagingObjects = await testEnv.BLOBS.list({ prefix: "blobs-staging/" });
    expect(stagingObjects.objects).toHaveLength(0);

    const allowedRead = await exports.default.fetch(`http://localhost:8787/v1/blobs/${sharedSha}`, {
      headers: { Authorization: `Bearer ${allowedToken}` },
    });
    expect(allowedRead.status).toBe(200);
    expect(await allowedRead.text()).toBe(sharedText);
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

  it("rejects prototype-sensitive JSONL projection and filter paths without polluting Object.prototype", async () => {
    const token = await setupOwnerAndToken();
    const jsonlPayload = '{"__proto__":{"polluted":true},"name":"ok"}';

    const itemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({
        kind: "jsonl",
        mime_type: "application/x-ndjson",
        title: "Proto Test JSONL",
        content_inline: jsonlPayload,
      }),
    });
    expect(itemRes.status).toBe(201);
    const itemBody = await itemRes.json<{ id: string }>();

    const protoFieldRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${itemBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({
          fields: ["__proto__.polluted", "name"],
        }),
      },
    );
    expect(protoFieldRes.status).toBe(400);
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();

    const constructorFilterRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${itemBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({
          where: { "constructor.prototype.polluted": true },
        }),
      },
    );
    expect(constructorFilterRes.status).toBe(400);
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();

    const safeFieldsRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${itemBody.id}/query`,
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({
          fields: ["name"],
        }),
      },
    );
    expect(safeFieldsRes.status).toBe(200);
    const safeFieldsBody = await safeFieldsRes.json<{ rows: unknown[] }>();
    expect(safeFieldsBody.rows).toEqual([{ name: "ok" }]);
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
  });
});
