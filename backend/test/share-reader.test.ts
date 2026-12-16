import { applyD1Migrations, type D1Migration } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { sha256Hex } from "../src/auth/index";

interface TestEnv extends Cloudflare.Env {
  TEST_MIGRATIONS: D1Migration[];
}

const testEnv = env as TestEnv;
const TEST_BOOTSTRAP_SECRET = testEnv.BOOTSTRAP_SECRET ?? "test-bootstrap-secret-1234";
const BROWSER_ACCEPT = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

async function resetAllTables() {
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
    testEnv.DB.prepare("DELETE FROM config_entries"),
    testEnv.DB.prepare("DELETE FROM sync_mutations"),
    testEnv.DB.prepare("DELETE FROM sync_log"),
    testEnv.DB.prepare("DELETE FROM auth_rate_limits"),
    testEnv.DB.prepare("DELETE FROM auth_challenges"),
    testEnv.DB.prepare("DELETE FROM auth_passkeys"),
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
      device_name: "Share Reader Test Runner",
    }),
  });
  expect(response.status).toBe(201);
  const body = await response.json<{ token: string }>();
  return body.token;
}

async function apiJson<T>(
  path: string,
  options: {
    method?: string;
    token?: string;
    body?: unknown;
    headers?: Record<string, string>;
  } = {},
): Promise<{ status: number; data: T; headers: Headers }> {
  const headers: Record<string, string> = { ...(options.headers ?? {}) };
  if (options.token) {
    headers.Authorization = `Bearer ${options.token}`;
  }
  if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
  }
  const response = await exports.default.fetch(`http://localhost:8787${path}`, {
    method: options.method ?? "GET",
    headers,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });
  const data = (await response.json()) as T;
  return { status: response.status, data, headers: response.headers };
}

async function uploadAndCommitBlob(
  token: string,
  bytes: Uint8Array,
  mimeType: string,
): Promise<string> {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const digest = await crypto.subtle.digest("SHA-256", copy.buffer);
  const sha256 = Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");

  const putRes = await exports.default.fetch(`http://localhost:8787/v1/blobs/upload/${sha256}`, {
    method: "PUT",
    headers: {
      Authorization: `Bearer ${token}`,
      "Content-Type": mimeType,
    },
    body: copy.buffer,
  });
  expect([200, 201]).toContain(putRes.status);

  const commitRes = await apiJson("/v1/blobs/commit", {
    method: "POST",
    token,
    body: {
      sha256,
      mime_type: mimeType,
      byte_size: bytes.byteLength,
      is_encrypted: false,
    },
  });
  expect([200, 201]).toContain(commitRes.status);
  return sha256;
}

function assertHardenedHtmlResponse(response: Response): void {
  const contentType = response.headers.get("Content-Type") ?? "";
  expect(contentType.toLowerCase()).toContain("text/html");
  const csp = response.headers.get("Content-Security-Policy") ?? "";
  expect(csp).toContain("script-src 'none'");
  expect(csp).toContain("object-src 'none'");
  expect(csp).toContain("frame-ancestors 'none'");
  expect(response.headers.get("X-Content-Type-Options")).toBe("nosniff");
  expect(response.headers.get("X-Frame-Options")).toBe("DENY");
}

beforeAll(async () => {
  await applyD1Migrations(testEnv.DB, testEnv.TEST_MIGRATIONS);
});

beforeEach(async () => {
  await resetAllTables();
});

describe("Public Share HTML5 Reader View & Password Flow (/s/:slug)", () => {
  it("content-negotiates GET /s/:slug between HTML5 reader, JSON, and raw downloads", async () => {
    const token = await setupOwnerAndToken();
    const noteBody = "# Hello Typica\n\nParagraph with **bold** and `inline`.";
    const item = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Negotiated Note",
        content_inline: noteBody,
      },
    });
    expect(item.status).toBe(201);

    const share = await apiJson<{ slug: string }>("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: item.data.id, slug: "negotiate-1", allow_download: true },
    });
    expect(share.status).toBe(201);

    const defaultRes = await exports.default.fetch("http://localhost:8787/s/negotiate-1");
    expect(defaultRes.status).toBe(200);
    expect(defaultRes.headers.get("Content-Type")).toContain("application/json");
    const defaultJson = await defaultRes.json<{ item: { title: string; content_inline: string } }>();
    expect(defaultJson.item.title).toBe("Negotiated Note");
    expect(defaultJson.item.content_inline).toBe(noteBody);

    const explicitJsonRes = await exports.default.fetch("http://localhost:8787/s/negotiate-1", {
      headers: { Accept: "application/json" },
    });
    expect(explicitJsonRes.status).toBe(200);
    expect(explicitJsonRes.headers.get("Content-Type")).toContain("application/json");

    const qJsonOverHtmlRes = await exports.default.fetch(
      "http://localhost:8787/s/negotiate-1?format=json",
      {
        headers: { Accept: BROWSER_ACCEPT },
      },
    );
    expect(qJsonOverHtmlRes.status).toBe(200);
    expect(qJsonOverHtmlRes.headers.get("Content-Type")).toContain("application/json");

    const preferJsonQRes = await exports.default.fetch("http://localhost:8787/s/negotiate-1", {
      headers: { Accept: "text/html;q=0.5, application/json;q=0.9" },
    });
    expect(preferJsonQRes.status).toBe(200);
    expect(preferJsonQRes.headers.get("Content-Type")).toContain("application/json");

    const browserHtmlRes = await exports.default.fetch("http://localhost:8787/s/negotiate-1", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(browserHtmlRes.status).toBe(200);
    assertHardenedHtmlResponse(browserHtmlRes);
    expect(browserHtmlRes.headers.get("Vary")).toContain("Accept");
    const html = await browserHtmlRes.text();
    expect(html).toContain("<!DOCTYPE html>");
    expect(html).toContain("Negotiated Note");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("/s/negotiate-1?download=1");

    const browserDownloadRes = await exports.default.fetch(
      "http://localhost:8787/s/negotiate-1?download=1",
      {
        headers: { Accept: BROWSER_ACCEPT },
      },
    );
    expect(browserDownloadRes.status).toBe(200);
    expect(browserDownloadRes.headers.get("Content-Type")).toContain("text/markdown");
    expect(await browserDownloadRes.text()).toBe(noteBody);
  });

  it("escapes untrusted HTML/XSS payloads in title, body, filename, and links", async () => {
    const token = await setupOwnerAndToken();

    const mdItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: '<script>alert("xss-title")</script> Safe Title',
        content_inline:
          'Body <script>alert("xss-body")</script> and <img src=x onerror=alert(1)> and [bad](javascript:alert(1)) and [ok](https://example.com/a?x=1&y=2)',
        metadata: { filename: '<script>alert("xss-file")</script>.md' },
      },
    });
    expect(mdItem.status).toBe(201);

    await apiJson("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: mdItem.data.id, slug: "xss-md-1", allow_download: true },
    });

    const mdResp = await exports.default.fetch("http://localhost:8787/s/xss-md-1", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(mdResp.status).toBe(200);
    assertHardenedHtmlResponse(mdResp);
    const mdHtml = await mdResp.text();
    expect(mdHtml).not.toContain("<script>");
    expect(mdHtml).not.toContain("<img src=x");
    expect(mdHtml).not.toContain('href="javascript:');
    expect(mdHtml).toContain("&lt;script&gt;alert(&quot;xss-title&quot;)&lt;/script&gt;");
    expect(mdHtml).toContain("&lt;script&gt;alert(&quot;xss-body&quot;)&lt;/script&gt;");
    expect(mdHtml).toContain("&lt;script&gt;alert(&quot;xss-file&quot;)&lt;/script&gt;.md");
    expect(mdHtml).toContain('href="https://example.com/a?x=1&amp;y=2"');

    const htmlItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "html",
        title: "Untrusted HTML Snippet",
        content_inline: '<script>alert("xss-html")</script><p>Sandboxed</p>',
      },
    });
    expect(htmlItem.status).toBe(201);

    await apiJson("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: htmlItem.data.id, slug: "xss-html-1", allow_download: true },
    });

    const htmlResp = await exports.default.fetch("http://localhost:8787/s/xss-html-1", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(htmlResp.status).toBe(200);
    assertHardenedHtmlResponse(htmlResp);
    const renderedHtml = await htmlResp.text();
    expect(renderedHtml).not.toContain("<script>");
    expect(renderedHtml).toContain("<iframe");
    expect(renderedHtml).toContain('sandbox=""');
    expect(renderedHtml).toContain("srcdoc=");
    expect(renderedHtml).toContain("&lt;script&gt;alert(&quot;xss-html&quot;)&lt;/script&gt;");
  });

  it("renders reader views across all supported item kinds including R2 media and blobs", async () => {
    const token = await setupOwnerAndToken();
    const encoder = new TextEncoder();

    const textBlobSha = await uploadAndCommitBlob(
      token,
      encoder.encode("## R2 Markdown\n\nLoaded from R2."),
      "text/markdown",
    );
    const pngSha = await uploadAndCommitBlob(
      token,
      new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4]),
      "image/png",
    );
    const audioSha = await uploadAndCommitBlob(token, new Uint8Array([0xff, 0xfb, 0x90, 0x00]), "audio/mpeg");
    const videoSha = await uploadAndCommitBlob(token, new Uint8Array([0x00, 0x00, 0x00, 0x18]), "video/mp4");
    const pdfSha = await uploadAndCommitBlob(token, encoder.encode("%PDF-1.4\n"), "application/pdf");

    const cases: Array<{
      slug: string;
      item: Record<string, unknown>;
      expectedSnippets: string[];
    }> = [
      {
        slug: "kind-plain",
        item: { kind: "plaintext", title: "Plain Note", content_inline: "line1\nline2" },
        expectedSnippets: ["<pre", "line1\nline2"],
      },
      {
        slug: "kind-link",
        item: {
          kind: "link",
          title: "Saved Article",
          content_inline: "Key takeaway",
          metadata: { url: "https://typica.example/article" },
        },
        expectedSnippets: ['href="https://typica.example/article"', "Key takeaway"],
      },
      {
        slug: "kind-json",
        item: {
          kind: "json",
          title: "Config JSON",
          content_inline: '{"b":2,"a":1}',
        },
        expectedSnippets: ["&quot;b&quot;: 2", "&quot;a&quot;: 1"],
      },
      {
        slug: "kind-jsonl",
        item: {
          kind: "jsonl",
          title: "Log Stream",
          content_inline: '{"lvl":"info","msg":"ok"}\n{"lvl":"warn","msg":"slow"}',
        },
        expectedSnippets: ["<table", "info", "slow"],
      },
      {
        slug: "kind-xml",
        item: {
          kind: "xml",
          title: "Feed XML",
          content_inline: "<root><item>42</item></root>",
        },
        expectedSnippets: ["&lt;root&gt;&lt;item&gt;42&lt;/item&gt;&lt;/root&gt;"],
      },
      {
        slug: "kind-md-r2",
        item: {
          kind: "markdown",
          title: "R2 Essay",
          content_inline: null,
          blob_sha256: textBlobSha,
        },
        expectedSnippets: ["<h2>R2 Markdown</h2>", "Loaded from R2."],
      },
      {
        slug: "kind-image",
        item: {
          kind: "image",
          title: "Shared Diagram",
          blob_sha256: pngSha,
          mime_type: "image/png",
          extracted_text: "Architecture figure",
        },
        expectedSnippets: ['<img', 'src="/s/kind-image?download=1"', "Architecture figure"],
      },
      {
        slug: "kind-audio",
        item: {
          kind: "audio",
          title: "Voice Memo",
          blob_sha256: audioSha,
          mime_type: "audio/mpeg",
          extracted_text: "Transcript text",
        },
        expectedSnippets: ["<audio", "controls", 'src="/s/kind-audio?download=1"', "Transcript text"],
      },
      {
        slug: "kind-video",
        item: {
          kind: "video",
          title: "Demo Clip",
          blob_sha256: videoSha,
          mime_type: "video/mp4",
        },
        expectedSnippets: ["<video", "controls", 'src="/s/kind-video?download=1"'],
      },
      {
        slug: "kind-file",
        item: {
          kind: "file",
          title: "Report Document",
          blob_sha256: pdfSha,
          mime_type: "application/pdf",
          metadata: { filename: "annual-report.pdf" },
        },
        expectedSnippets: ["annual-report.pdf", "application/pdf", "/s/kind-file?download=1"],
      },
    ];

    for (const testCase of cases) {
      const created = await apiJson<{ id: string }>("/v1/items", {
        method: "POST",
        token,
        body: testCase.item,
      });
      expect(created.status).toBe(201);
      const shared = await apiJson("/v1/shares", {
        method: "POST",
        token,
        body: { item_id: created.data.id, slug: testCase.slug, allow_download: true },
      });
      expect(shared.status).toBe(201);

      const res = await exports.default.fetch(`http://localhost:8787/s/${testCase.slug}`, {
        headers: { Accept: BROWSER_ACCEPT },
      });
      expect(res.status).toBe(200);
      assertHardenedHtmlResponse(res);
      const html = await res.text();
      for (const snippet of testCase.expectedSnippets) {
        expect(html).toContain(snippet);
      }
    }
  });

  it("hides download controls and blocks ?download=1 when allow_download=0", async () => {
    const token = await setupOwnerAndToken();
    const pngSha = await uploadAndCommitBlob(
      token,
      new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      "image/png",
    );

    const mdItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Read Only Essay",
        content_inline: "Visible in reader only.",
      },
    });
    const imgItem = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "image",
        title: "Locked Image",
        blob_sha256: pngSha,
        mime_type: "image/png",
        metadata: { filename: "secret-photo.png" },
      },
    });

    await apiJson("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: mdItem.data.id, slug: "nodl-md", allow_download: false },
    });
    await apiJson("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: imgItem.data.id, slug: "nodl-img", allow_download: false },
    });

    const mdHtmlRes = await exports.default.fetch("http://localhost:8787/s/nodl-md", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(mdHtmlRes.status).toBe(200);
    assertHardenedHtmlResponse(mdHtmlRes);
    const mdHtml = await mdHtmlRes.text();
    expect(mdHtml).toContain("Visible in reader only.");
    expect(mdHtml).not.toContain("?download=1");

    const mdDownloadJsonRes = await exports.default.fetch("http://localhost:8787/s/nodl-md?download=1");
    expect(mdDownloadJsonRes.status).toBe(403);

    const imgHtmlRes = await exports.default.fetch("http://localhost:8787/s/nodl-img", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(imgHtmlRes.status).toBe(200);
    assertHardenedHtmlResponse(imgHtmlRes);
    const imgHtml = await imgHtmlRes.text();
    expect(imgHtml).toContain("Locked Image");
    expect(imgHtml).not.toContain("?download=1");
    expect(imgHtml).not.toContain("<img");

    const imgDownloadRes = await exports.default.fetch("http://localhost:8787/s/nodl-img?download=1", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(imgDownloadRes.status).toBe(403);
    assertHardenedHtmlResponse(imgDownloadRes);
  });

  it("renders password form on 401 without metadata leaks and unlocks via POST form or GET ?password=", async () => {
    const token = await setupOwnerAndToken();
    const secretTitle = "Top Secret Share Title";
    const secretBody = "Confidential Reader Body Content";
    const secretFilename = "confidential-file.txt";
    const sharePassword = "correct-share-password";

    const item = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: secretTitle,
        content_inline: secretBody,
        metadata: { filename: secretFilename },
      },
    });

    await apiJson("/v1/shares", {
      method: "POST",
      token,
      body: {
        item_id: item.data.id,
        slug: "locked-reader-1",
        password: sharePassword,
        allow_download: true,
      },
    });

    await apiJson("/v1/shares", {
      method: "POST",
      token,
      body: {
        item_id: item.data.id,
        slug: "open-reader-1",
        allow_download: true,
      },
    });

    const json401 = await exports.default.fetch("http://localhost:8787/s/locked-reader-1");
    expect(json401.status).toBe(401);
    expect(json401.headers.get("WWW-Authenticate")).toContain("Basic");

    const html401 = await exports.default.fetch("http://localhost:8787/s/locked-reader-1", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(html401.status).toBe(401);
    assertHardenedHtmlResponse(html401);
    expect(html401.headers.get("WWW-Authenticate")).toBeNull();
    const challengeHtml = await html401.text();
    expect(challengeHtml).toContain("<form");
    expect(challengeHtml).toContain('name="password"');
    expect(challengeHtml).not.toContain(secretTitle);
    expect(challengeHtml).not.toContain(secretBody);
    expect(challengeHtml).not.toContain(secretFilename);

    const wrongPost = await exports.default.fetch("http://localhost:8787/s/locked-reader-1", {
      method: "POST",
      headers: {
        Accept: BROWSER_ACCEPT,
        "Content-Type": "application/x-www-form-urlencoded",
      },
      body: new URLSearchParams({ password: "wrong-password" }).toString(),
    });
    expect(wrongPost.status).toBe(403);
    assertHardenedHtmlResponse(wrongPost);
    const wrongHtml = await wrongPost.text();
    expect(wrongHtml).toContain("<form");
    expect(wrongHtml).not.toContain(secretTitle);
    expect(wrongHtml).not.toContain(secretBody);

    const validPost = await exports.default.fetch("http://localhost:8787/s/locked-reader-1", {
      method: "POST",
      headers: {
        Accept: BROWSER_ACCEPT,
        "Content-Type": "application/x-www-form-urlencoded",
      },
      body: new URLSearchParams({ password: sharePassword }).toString(),
    });
    expect(validPost.status).toBe(200);
    assertHardenedHtmlResponse(validPost);
    const unlockedHtml = await validPost.text();
    expect(unlockedHtml).toContain(secretTitle);
    expect(unlockedHtml).toContain(secretBody);
    const setCookie = validPost.headers.get("Set-Cookie") ?? "";
    expect(setCookie).toContain("typica_share_auth=");
    expect(setCookie).toContain("HttpOnly");
    const cookiePair = setCookie.split(";")[0];

    const cookieDownload = await exports.default.fetch(
      "http://localhost:8787/s/locked-reader-1?download=1",
      {
        headers: { Cookie: cookiePair },
      },
    );
    expect(cookieDownload.status).toBe(200);
    expect(await cookieDownload.text()).toBe(secretBody);

    const queryUnlock = await exports.default.fetch(
      `http://localhost:8787/s/locked-reader-1?password=${encodeURIComponent(sharePassword)}`,
      {
        headers: { Accept: BROWSER_ACCEPT },
      },
    );
    expect(queryUnlock.status).toBe(200);
    assertHardenedHtmlResponse(queryUnlock);
    const queryHtml = await queryUnlock.text();
    expect(queryHtml).toContain(secretTitle);
    expect(queryHtml).toContain(secretBody);

    const jsonPostReject = await exports.default.fetch("http://localhost:8787/s/open-reader-1", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ title: "Mutate" }),
    });
    expect([404, 405]).toContain(jsonPostReject.status);
  });

  it("returns styled 404, 410, and 403 HTML pages for missing, revoked, expired, and e2ee_v1 shares", async () => {
    const token = await setupOwnerAndToken();
    const now = Date.now();

    const item = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "markdown",
        title: "Ephemeral Note",
        content_inline: "Will be revoked",
      },
    });
    await apiJson("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: item.data.id, slug: "revoked-html-1" },
    });
    await apiJson("/v1/shares/revoked-html-1", {
      method: "DELETE",
      token,
    });

    await testEnv.DB.prepare(
      "INSERT INTO public_shares (slug, item_id, expires_at, allow_download, created_at) VALUES (?, ?, ?, 1, ?)",
    )
      .bind("expired-html-1", item.data.id, now - 5000, now - 10_000)
      .run();

    const vaultItemId = "01JVSHARE00000000000000001";
    await testEnv.DB.prepare(
      "INSERT INTO items (id, kind, mime_type, title, content_inline, byte_size, metadata_json, encryption_mode, encryption_meta_json, created_at, updated_at) VALUES (?, 'markdown', 'text/markdown', '[Encrypted]', 'ciphertext', 10, '{}', 'e2ee_v1', '{}', ?, ?)",
    )
      .bind(vaultItemId, now, now)
      .run();
    await testEnv.DB.prepare(
      "INSERT INTO public_shares (slug, item_id, allow_download, created_at) VALUES (?, ?, 1, ?)",
    )
      .bind("e2ee-html-1", vaultItemId, now)
      .run();

    const notFoundRes = await exports.default.fetch("http://localhost:8787/s/does-not-exist", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(notFoundRes.status).toBe(404);
    assertHardenedHtmlResponse(notFoundRes);
    expect(await notFoundRes.text()).toContain("<!DOCTYPE html>");

    const revokedRes = await exports.default.fetch("http://localhost:8787/s/revoked-html-1", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(revokedRes.status).toBe(410);
    assertHardenedHtmlResponse(revokedRes);
    const revokedHtml = await revokedRes.text();
    expect(revokedHtml).toContain("<!DOCTYPE html>");
    expect(revokedHtml).not.toContain("Will be revoked");

    const expiredRes = await exports.default.fetch("http://localhost:8787/s/expired-html-1", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(expiredRes.status).toBe(410);
    assertHardenedHtmlResponse(expiredRes);

    const e2eeRes = await exports.default.fetch("http://localhost:8787/s/e2ee-html-1", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(e2eeRes.status).toBe(403);
    assertHardenedHtmlResponse(e2eeRes);
    const e2eeHtml = await e2eeRes.text();
    expect(e2eeHtml).not.toContain("ciphertext");

    const hashLen = (await sha256Hex("ok")).length;
    expect(hashLen).toBe(64);
  });

  it("renders sparse JSONL rows with Object.prototype key names safely without crashing", async () => {
    const token = await setupOwnerAndToken();
    const item = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "jsonl",
        title: "Sparse Prototype Keys",
        content_inline: [
          JSON.stringify({ name: "alpha", constructor: "ctor<1>" }),
          JSON.stringify({ name: "beta", toString: "str&2" }),
          JSON.stringify({ name: "gamma" }),
        ].join("\n"),
      },
    });
    expect(item.status).toBe(201);

    const share = await apiJson<{ slug: string }>("/v1/shares", {
      method: "POST",
      token,
      body: { item_id: item.data.id, slug: "sparse-jsonl-proto", allow_download: true },
    });
    expect(share.status).toBe(201);

    const res = await exports.default.fetch("http://localhost:8787/s/sparse-jsonl-proto", {
      headers: { Accept: BROWSER_ACCEPT },
    });
    expect(res.status).toBe(200);
    assertHardenedHtmlResponse(res);
    const html = await res.text();
    expect(html).toContain("<th>constructor</th>");
    expect(html).toContain("<th>toString</th>");
    expect(html).toContain("<tr><td>alpha</td><td>ctor&lt;1&gt;</td><td></td></tr>");
    expect(html).toContain("<tr><td>beta</td><td></td><td>str&amp;2</td></tr>");
    expect(html).toContain("<tr><td>gamma</td><td></td><td></td></tr>");
  });

  it("supports HTTP byte ranges on GET /s/:slug?download=1 for shared blobs", async () => {
    const token = await setupOwnerAndToken();
    const payload = new TextEncoder().encode("0123456789abcdef");
    const blobSha = await uploadAndCommitBlob(token, payload, "audio/mpeg");

    const item = await apiJson<{ id: string }>("/v1/items", {
      method: "POST",
      token,
      body: {
        kind: "audio",
        title: "Seekable Audio",
        blob_sha256: blobSha,
        mime_type: "audio/mpeg",
      },
    });
    expect(item.status).toBe(201);

    const share = await apiJson<{ slug: string }>("/v1/shares", {
      method: "POST",
      token,
      body: {
        item_id: item.data.id,
        slug: "range-audio-1",
        password: "range-secret-password",
        allow_download: true,
      },
    });
    expect(share.status).toBe(201);

    const fullRes = await exports.default.fetch(
      "http://localhost:8787/s/range-audio-1?download=1&password=range-secret-password",
    );
    expect(fullRes.status).toBe(200);
    expect(fullRes.headers.get("Accept-Ranges")).toBe("bytes");
    expect(fullRes.headers.get("Content-Length")).toBe(String(payload.byteLength));
    expect(fullRes.headers.get("Set-Cookie")).toContain("typica_share_auth=");
    expect(await fullRes.text()).toBe("0123456789abcdef");

    const rangeRes = await exports.default.fetch(
      "http://localhost:8787/s/range-audio-1?download=1&password=range-secret-password",
      {
        headers: { Range: "bytes=4-9" },
      },
    );
    expect(rangeRes.status).toBe(206);
    expect(rangeRes.headers.get("Accept-Ranges")).toBe("bytes");
    expect(rangeRes.headers.get("Content-Range")).toBe(`bytes 4-9/${payload.byteLength}`);
    expect(rangeRes.headers.get("Content-Length")).toBe("6");
    expect(rangeRes.headers.get("Set-Cookie")).toContain("typica_share_auth=");
    expect(await rangeRes.text()).toBe("456789");

    const invalidRangeRes = await exports.default.fetch(
      "http://localhost:8787/s/range-audio-1?download=1&password=range-secret-password",
      {
        headers: { Range: "bytes=999-1005" },
      },
    );
    expect(invalidRangeRes.status).toBe(416);
    expect(invalidRangeRes.headers.get("Accept-Ranges")).toBe("bytes");
    expect(invalidRangeRes.headers.get("Content-Range")).toBe(`bytes */${payload.byteLength}`);
    expect(invalidRangeRes.headers.get("Set-Cookie")).toContain("typica_share_auth=");
  });
});
