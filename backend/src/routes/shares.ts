import { Hono, type Context } from "hono";
import { z } from "zod";
import {
  constantTimeEqualStrings,
  generateRandomBytes,
  hashPassword,
  isFolderAllowed,
  requireAuth,
  requireFolderAccess,
  requireScopes,
  sha256Hex,
  toBase64Url,
  verifyPassword,
  type AppEnv,
} from "../auth/index";
import {
  blobR2Key,
  isTruthyQuery,
  parseJsonBody,
  parseJsonObject,
} from "../lib/http";
import { parseHttpByteRange } from "./blobs";

const SLUG_REGEX = /^[A-Za-z0-9_-]{4,64}$/;
const SHARE_AUTH_COOKIE = "typica_share_auth";
const MAX_READER_PREVIEW_BYTES = 512 * 1024;
const MAX_JSONL_PREVIEW_ROWS = 200;
const MAX_JSONL_COLUMNS = 16;
const TEXT_READER_KINDS = new Set([
  "markdown",
  "plaintext",
  "link",
  "json",
  "jsonl",
  "xml",
  "html",
]);
const SHARE_HTML_CSP =
  "default-src 'none'; script-src 'none'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; style-src 'unsafe-inline'; img-src 'self'; media-src 'self'; frame-src 'self'";

const createShareSchema = z.object({
  item_id: z.string().trim().min(1).max(128),
  slug: z.string().trim().regex(SLUG_REGEX, "Invalid share slug").optional(),
  password: z.string().min(1).max(1024).nullable().optional(),
  expires_in_seconds: z.number().int().min(1).max(315_360_000).optional(),
  expires_at: z.number().int().positive().optional(),
  allow_download: z.union([z.boolean(), z.literal(0), z.literal(1)]).default(true),
});

type ShareItemRow = {
  slug: string;
  item_id: string;
  password_hash: string | null;
  expires_at: number | null;
  allow_download: number;
  created_at: number;
  revoked_at: number | null;
  folder_id: string | null;
  kind: string;
  mime_type: string;
  title: string;
  content_inline: string | null;
  blob_sha256: string | null;
  byte_size: number;
  metadata_json: string;
  extracted_text: string | null;
  encryption_mode: string;
  revision: number;
  item_created_at: number;
  item_updated_at: number;
  item_deleted_at: number | null;
};

type ShareAuthResult =
  | { authorized: true; setCookieHeader: string | null }
  | { authorized: false; reason: "missing" | "invalid" };

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function isSafeHttpUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  try {
    const parsed = new URL(trimmed);
    const protocol = parsed.protocol.toLowerCase();
    if (protocol === "http:" || protocol === "https:") {
      return parsed.toString();
    }
    return null;
  } catch {
    return null;
  }
}

function extractSharePassword(c: {
  req: { header: (name: string) => string | undefined; query: (name: string) => string | undefined };
}): string | null {
  const headerPassword = c.req.header("X-Share-Password");
  if (headerPassword !== undefined && headerPassword.length > 0) {
    return headerPassword;
  }
  const authHeader = c.req.header("Authorization");
  if (authHeader) {
    const basicMatch = /^Basic\s+(\S+)$/i.exec(authHeader.trim());
    if (basicMatch) {
      try {
        const decoded = atob(basicMatch[1]);
        const colonIdx = decoded.indexOf(":");
        if (colonIdx >= 0) {
          return decoded.slice(colonIdx + 1);
        }
        return decoded;
      } catch {
        return null;
      }
    }
  }
  const queryPassword = c.req.query("password");
  if (queryPassword !== undefined && queryPassword.length > 0) {
    return queryPassword;
  }
  return null;
}

function extractCookieValue(cookieHeader: string | undefined, name: string): string | null {
  if (!cookieHeader) {
    return null;
  }
  const prefix = `${name}=`;
  for (const part of cookieHeader.split(";")) {
    const trimmed = part.trim();
    if (trimmed.startsWith(prefix)) {
      const value = trimmed.slice(prefix.length).trim();
      return value.length > 0 ? value : null;
    }
  }
  return null;
}

async function computeShareCookieProof(slug: string, passwordHash: string): Promise<string> {
  return sha256Hex(`typica-share-v1:${slug}:${passwordHash}`);
}

function buildShareAuthCookieHeader(reqUrl: string, slug: string, proof: string): string {
  const isHttps = new URL(reqUrl).protocol === "https:";
  const cookiePath = `/s/${encodeURIComponent(slug)}`;
  return `${SHARE_AUTH_COOKIE}=${proof}; Path=${cookiePath}; HttpOnly; SameSite=Lax${isHttps ? "; Secure" : ""}`;
}

async function verifyShareAuthorization(
  c: Context<AppEnv>,
  row: ShareItemRow,
  formPassword?: string,
): Promise<ShareAuthResult> {
  if (row.password_hash === null) {
    return { authorized: true, setCookieHeader: null };
  }

  if (formPassword !== undefined) {
    if (formPassword.length === 0) {
      return { authorized: false, reason: "missing" };
    }
    const valid = await verifyPassword(formPassword, row.password_hash);
    if (!valid) {
      return { authorized: false, reason: "invalid" };
    }
    const proof = await computeShareCookieProof(row.slug, row.password_hash);
    return {
      authorized: true,
      setCookieHeader: buildShareAuthCookieHeader(c.req.url, row.slug, proof),
    };
  }

  const providedPassword = extractSharePassword(c);
  if (providedPassword !== null) {
    const valid = await verifyPassword(providedPassword, row.password_hash);
    if (!valid) {
      return { authorized: false, reason: "invalid" };
    }
    const proof = await computeShareCookieProof(row.slug, row.password_hash);
    return {
      authorized: true,
      setCookieHeader: buildShareAuthCookieHeader(c.req.url, row.slug, proof),
    };
  }

  const cookieProof = extractCookieValue(c.req.header("Cookie"), SHARE_AUTH_COOKIE);
  if (cookieProof !== null) {
    const expectedProof = await computeShareCookieProof(row.slug, row.password_hash);
    if (await constantTimeEqualStrings(cookieProof, expectedProof)) {
      return { authorized: true, setCookieHeader: null };
    }
  }

  return { authorized: false, reason: "missing" };
}

function prefersHtmlResponse(c: Context<AppEnv>): boolean {
  const formatParam = c.req.query("format")?.trim().toLowerCase();
  if (formatParam === "json") {
    return false;
  }
  if (formatParam === "html") {
    return true;
  }

  const accept = c.req.header("Accept");
  if (!accept) {
    return false;
  }

  let htmlBest: { q: number; index: number } | null = null;
  let jsonBest: { q: number; index: number } | null = null;

  const entries = accept.split(",");
  for (let i = 0; i < entries.length; i += 1) {
    const parts = entries[i].split(";").map((part) => part.trim());
    const media = (parts[0] ?? "").toLowerCase();
    if (!media) {
      continue;
    }

    let q = 1;
    for (let j = 1; j < parts.length; j += 1) {
      const param = parts[j].toLowerCase();
      if (param.startsWith("q=")) {
        const parsedQ = Number.parseFloat(param.slice(2));
        if (!Number.isNaN(parsedQ)) {
          q = Math.max(0, Math.min(1, parsedQ));
        }
      }
    }

    if (media === "text/html" || media === "application/xhtml+xml") {
      if (htmlBest === null || q > htmlBest.q) {
        htmlBest = { q, index: i };
      }
    } else if (media === "application/json") {
      if (jsonBest === null || q > jsonBest.q) {
        jsonBest = { q, index: i };
      }
    }
  }

  if (htmlBest === null || htmlBest.q <= 0) {
    return false;
  }
  if (jsonBest !== null) {
    if (jsonBest.q > htmlBest.q) {
      return false;
    }
    if (jsonBest.q === htmlBest.q && jsonBest.index < htmlBest.index) {
      return false;
    }
  }
  return true;
}

function htmlResponse(
  html: string,
  status: 200 | 401 | 403 | 404 | 410,
  extraHeaders?: Record<string, string>,
): Response {
  const headers = new Headers({
    "Content-Type": "text/html; charset=utf-8",
    "Content-Security-Policy": SHARE_HTML_CSP,
    "X-Content-Type-Options": "nosniff",
    "X-Frame-Options": "DENY",
    "Referrer-Policy": "no-referrer",
    "Cache-Control": "no-store",
    Vary: "Accept",
  });
  if (extraHeaders) {
    for (const [key, value] of Object.entries(extraHeaders)) {
      headers.set(key, value);
    }
  }
  return new Response(html, { status, headers });
}

function renderDocumentShell(params: {
  pageTitle: string;
  bodyHtml: string;
}): string {
  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>${escapeHtml(params.pageTitle)}</title>
<style>
:root{color-scheme:light dark;--bg:#f8f7f4;--card:#ffffff;--fg:#1c1b19;--muted:#68645e;--border:#e4e0d8;--code-bg:#f2efe9;--accent:#2f5d50;--accent-fg:#ffffff;--danger:#9f2d2d;--danger-bg:#fdf2f2}
@media (prefers-color-scheme:dark){:root{--bg:#141413;--card:#1d1c1a;--fg:#eceae4;--muted:#a29d94;--border:#2f2d29;--code-bg:#252320;--accent:#5fa08d;--accent-fg:#0d1714;--danger:#f29b9b;--danger-bg:#2d1a1a}}
*{box-sizing:border-box}
body{margin:0;padding:2rem 1rem 4rem;font-family:system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;background:var(--bg);color:var(--fg);line-height:1.65}
main{max-width:780px;margin:0 auto}
.card{background:var(--card);border:1px solid var(--border);border-radius:12px;padding:1.75rem;box-shadow:0 1px 3px rgba(0,0,0,.04)}
.brand{display:flex;align-items:center;justify-content:space-between;gap:1rem;margin-bottom:1rem;font-size:.85rem;color:var(--muted)}
.badges{display:flex;flex-wrap:wrap;gap:.5rem;align-items:center}
.badge{display:inline-block;padding:.15rem .55rem;border:1px solid var(--border);border-radius:999px;font-size:.78rem;color:var(--muted);background:var(--code-bg)}
h1{margin:.25rem 0 .75rem;font-size:1.65rem;line-height:1.25;overflow-wrap:anywhere}
.meta{display:flex;flex-wrap:wrap;gap:.75rem 1.25rem;font-size:.85rem;color:var(--muted);padding-bottom:1rem;margin-bottom:1.25rem;border-bottom:1px solid var(--border)}
.actions{display:flex;flex-wrap:wrap;gap:.75rem;margin-top:1rem}
.btn{display:inline-block;padding:.55rem 1rem;border-radius:8px;background:var(--accent);color:var(--accent-fg);text-decoration:none;font-weight:600;font-size:.9rem;border:0;cursor:pointer}
.prose{overflow-wrap:anywhere}
.prose h1,.prose h2,.prose h3,.prose h4,.prose h5,.prose h6{line-height:1.3;margin:1.35rem 0 .5rem}
.prose p{margin:.75rem 0}
.prose blockquote{margin:1rem 0;padding:.25rem 1rem;border-left:3px solid var(--border);color:var(--muted)}
.prose ul,.prose ol{padding-left:1.5rem;margin:.75rem 0}
.prose code{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:.88em;background:var(--code-bg);padding:.12rem .35rem;border-radius:4px}
.prose a{color:var(--accent)}
.code-block{margin:1rem 0;padding:1rem;background:var(--code-bg);border:1px solid var(--border);border-radius:8px;overflow-x:auto;font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:.875rem;line-height:1.5;white-space:pre-wrap;word-break:break-word}
.code-block code{background:transparent;padding:0;font-size:inherit}
.media-frame{margin:1rem 0}
.media-frame img,.media-frame video{max-width:100%;height:auto;border-radius:8px;border:1px solid var(--border);display:block}
.media-frame audio{width:100%}
.html-preview{width:100%;min-height:360px;border:1px solid var(--border);border-radius:8px;background:#fff}
.source-details{margin-top:1rem}
.source-details summary{cursor:pointer;color:var(--muted);font-size:.9rem}
.table-wrap{overflow-x:auto;margin:1rem 0;border:1px solid var(--border);border-radius:8px}
table{width:100%;border-collapse:collapse;font-size:.85rem}
th,td{padding:.5rem .7rem;border-bottom:1px solid var(--border);text-align:left;vertical-align:top;max-width:260px;overflow-wrap:anywhere}
th{background:var(--code-bg);font-weight:600}
.notice{padding:.75rem 1rem;border:1px solid var(--border);border-radius:8px;background:var(--code-bg);color:var(--muted);font-size:.9rem;margin:1rem 0}
.alert{padding:.75rem 1rem;border:1px solid var(--danger);border-radius:8px;background:var(--danger-bg);color:var(--danger);font-size:.9rem;margin:1rem 0}
.field{display:block;margin:1rem 0}
.field span{display:block;font-size:.9rem;margin-bottom:.35rem;font-weight:500}
.field input{width:100%;padding:.6rem .75rem;border:1px solid var(--border);border-radius:8px;background:var(--card);color:var(--fg);font-size:1rem}
.link-card{padding:1rem;border:1px solid var(--border);border-radius:8px;background:var(--code-bg);margin:1rem 0;overflow-wrap:anywhere}
.link-card a{color:var(--accent);font-weight:600;text-decoration:none}
</style>
</head>
<body>
<main>
${params.bodyHtml}
</main>
</body>
</html>`;
}

function renderStatusHtml(params: {
  status: 403 | 404 | 410;
  heading: string;
  message: string;
}): Response {
  const bodyHtml = `<section class="card">
<div class="brand"><span>Typica Public Share</span><span class="badge">HTTP ${params.status}</span></div>
<h1>${escapeHtml(params.heading)}</h1>
<p>${escapeHtml(params.message)}</p>
</section>`;
  return htmlResponse(
    renderDocumentShell({
      pageTitle: `${params.heading} - Typica`,
      bodyHtml,
    }),
    params.status,
  );
}

function renderPasswordFormHtml(params: {
  slug: string;
  status: 401 | 403;
  errorMessage: string | null;
}): Response {
  const actionUrl = `/s/${encodeURIComponent(params.slug)}`;
  const alertHtml = params.errorMessage
    ? `<div class="alert">${escapeHtml(params.errorMessage)}</div>`
    : "";
  const bodyHtml = `<section class="card">
<div class="brand"><span>Typica Public Share</span><span class="badge">Protected</span></div>
<h1>Password Required</h1>
<p>Enter the share password to view this shared item.</p>
${alertHtml}
<form method="POST" action="${escapeHtml(actionUrl)}">
<label class="field">
<span>Share Password</span>
<input type="password" name="password" autocomplete="current-password" required autofocus />
</label>
<div class="actions">
<button type="submit" class="btn">Unlock Share</button>
</div>
</form>
</section>`;
  return htmlResponse(
    renderDocumentShell({
      pageTitle: "Password Required - Typica",
      bodyHtml,
    }),
    params.status,
  );
}

function renderInlineEmphasis(text: string): string {
  let out = escapeHtml(text);
  out = out.replace(/\*\*([^\s*](?:.*?[^\s*])?)\*\*/g, "<strong>$1</strong>");
  out = out.replace(/~~([^\s~](?:.*?[^\s~])?)~~/g, "<del>$1</del>");
  out = out.replace(/(^|[^*])\*([^\s*](?:[^*]*?[^\s*])?)\*(?!\*)/g, "$1<em>$2</em>");
  return out;
}

function renderInlineLinksAndEmphasis(segment: string): string {
  const linkRegex = /(!?)\[([^\]]*)\]\(([^)\s]+)\)/g;
  let result = "";
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = linkRegex.exec(segment)) !== null) {
    if (match.index > lastIndex) {
      result += renderInlineEmphasis(segment.slice(lastIndex, match.index));
    }
    const isImage = match[1] === "!";
    const label = match[2];
    const url = match[3];
    if (isImage) {
      result += `[Image: ${escapeHtml(label || url)}]`;
    } else {
      const safeUrl = isSafeHttpUrl(url);
      if (safeUrl !== null) {
        result += `<a href="${escapeHtml(safeUrl)}" rel="noopener noreferrer nofollow" target="_blank">${renderInlineEmphasis(label)}</a>`;
      } else {
        result += `${renderInlineEmphasis(label)} (${escapeHtml(url)})`;
      }
    }
    lastIndex = match.index + match[0].length;
  }
  if (lastIndex < segment.length) {
    result += renderInlineEmphasis(segment.slice(lastIndex));
  }
  return result;
}

function renderInlineMarkdown(line: string): string {
  const parts = line.split(/(`[^`]+`)/g);
  return parts
    .map((part) => {
      if (part.length >= 2 && part.startsWith("`") && part.endsWith("`")) {
        return `<code>${escapeHtml(part.slice(1, -1))}</code>`;
      }
      return renderInlineLinksAndEmphasis(part);
    })
    .join("");
}

function renderMarkdownHtml(source: string): string {
  const lines = source.replace(/\r\n?/g, "\n").split("\n");
  const blocks: string[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (trimmed.length === 0) {
      i += 1;
      continue;
    }

    const fenceMatch = /^(```|~~~)/.exec(trimmed);
    if (fenceMatch) {
      const fence = fenceMatch[1];
      i += 1;
      const codeLines: string[] = [];
      while (i < lines.length && !lines[i].trim().startsWith(fence)) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) {
        i += 1;
      }
      blocks.push(`<pre class="code-block"><code>${escapeHtml(codeLines.join("\n"))}</code></pre>`);
      continue;
    }

    const headingMatch = /^(#{1,6})\s+(.+)$/.exec(trimmed);
    if (headingMatch) {
      const level = headingMatch[1].length;
      blocks.push(`<h${level}>${renderInlineMarkdown(headingMatch[2])}</h${level}>`);
      i += 1;
      continue;
    }

    if (/^(?:---+|\*\*\*+|___+)$/.test(trimmed)) {
      blocks.push("<hr />");
      i += 1;
      continue;
    }

    if (trimmed.startsWith(">")) {
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].trim().startsWith(">")) {
        quoteLines.push(lines[i].trim().replace(/^>\s?/, ""));
        i += 1;
      }
      blocks.push(
        `<blockquote><p>${quoteLines.map((q) => renderInlineMarkdown(q)).join("<br />")}</p></blockquote>`,
      );
      continue;
    }

    if (/^[-*+]\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^[-*+]\s+/.test(lines[i].trim())) {
        items.push(`<li>${renderInlineMarkdown(lines[i].trim().replace(/^[-*+]\s+/, ""))}</li>`);
        i += 1;
      }
      blocks.push(`<ul>${items.join("")}</ul>`);
      continue;
    }

    if (/^\d+\.\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^\d+\.\s+/.test(lines[i].trim())) {
        items.push(`<li>${renderInlineMarkdown(lines[i].trim().replace(/^\d+\.\s+/, ""))}</li>`);
        i += 1;
      }
      blocks.push(`<ol>${items.join("")}</ol>`);
      continue;
    }

    const paraLines: string[] = [];
    while (i < lines.length) {
      const cur = lines[i].trim();
      if (
        cur.length === 0 ||
        cur.startsWith("```") ||
        cur.startsWith("~~~") ||
        /^(#{1,6})\s+/.test(cur) ||
        /^(?:---+|\*\*\*+|___+)$/.test(cur) ||
        cur.startsWith(">") ||
        /^[-*+]\s+/.test(cur) ||
        /^\d+\.\s+/.test(cur)
      ) {
        break;
      }
      paraLines.push(lines[i]);
      i += 1;
    }
    blocks.push(`<p>${paraLines.map((p) => renderInlineMarkdown(p)).join("<br />")}</p>`);
  }

  return `<div class="prose">${blocks.join("\n")}</div>`;
}

function renderJsonlHtml(source: string): string {
  const rawLines = source
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0);

  if (rawLines.length === 0) {
    return `<pre class="code-block"><code></code></pre>`;
  }

  const sample = rawLines.slice(0, MAX_JSONL_PREVIEW_ROWS);
  const parsedRows: Array<Record<string, unknown>> = [];
  const columnSet = new Set<string>();

  for (const line of sample) {
    try {
      const val: unknown = JSON.parse(line);
      if (val !== null && typeof val === "object" && !Array.isArray(val)) {
        const obj = val as Record<string, unknown>;
        parsedRows.push(obj);
        for (const key of Object.keys(obj)) {
          if (columnSet.size < MAX_JSONL_COLUMNS) {
            columnSet.add(key);
          }
        }
      } else {
        return `<pre class="code-block"><code>${escapeHtml(source)}</code></pre>`;
      }
    } catch {
      return `<pre class="code-block"><code>${escapeHtml(source)}</code></pre>`;
    }
  }

  const columns = Array.from(columnSet);
  if (columns.length === 0) {
    return `<pre class="code-block"><code>${escapeHtml(source)}</code></pre>`;
  }

  const headCells = columns.map((col) => `<th>${escapeHtml(col)}</th>`).join("");
  const bodyRows = parsedRows
    .map((row) => {
      const cells = columns
        .map((col) => {
          const val = Object.hasOwn(row, col) ? row[col] : undefined;
          const text =
            val === undefined
              ? ""
              : typeof val === "string"
                ? val
                : (JSON.stringify(val) ?? "");
          return `<td>${escapeHtml(text)}</td>`;
        })
        .join("");
      return `<tr>${cells}</tr>`;
    })
    .join("");

  const truncationNote =
    rawLines.length > MAX_JSONL_PREVIEW_ROWS
      ? `<p class="notice">Showing first ${MAX_JSONL_PREVIEW_ROWS} of ${rawLines.length} lines.</p>`
      : "";

  return `<div class="table-wrap"><table><thead><tr>${headCells}</tr></thead><tbody>${bodyRows}</tbody></table></div>${truncationNote}`;
}

function formatBytes(byteSize: number): string {
  if (byteSize < 1024) {
    return `${byteSize} B`;
  }
  if (byteSize < 1024 * 1024) {
    return `${(byteSize / 1024).toFixed(1)} KB`;
  }
  if (byteSize < 1024 * 1024 * 1024) {
    return `${(byteSize / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${(byteSize / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function resolveMetadataFilename(
  row: ShareItemRow,
  metadata: Record<string, unknown>,
): string | null {
  for (const key of ["filename", "file_name", "original_filename"]) {
    const val = metadata[key];
    if (typeof val === "string" && val.trim().length > 0) {
      return val.trim();
    }
  }
  if (row.kind === "file" && row.title.trim().length > 0) {
    return row.title.trim();
  }
  return null;
}

async function resolveReaderText(
  env: Cloudflare.Env,
  row: ShareItemRow,
): Promise<{ text: string; truncated: boolean }> {
  if (row.content_inline !== null) {
    return { text: row.content_inline, truncated: false };
  }
  if (row.blob_sha256 && TEXT_READER_KINDS.has(row.kind)) {
    const obj = await env.BLOBS.get(blobR2Key(row.blob_sha256), {
      range: { offset: 0, length: MAX_READER_PREVIEW_BYTES },
    });
    if (!obj) {
      return { text: "", truncated: false };
    }
    const text = new TextDecoder().decode(await obj.arrayBuffer());
    return { text, truncated: row.byte_size > MAX_READER_PREVIEW_BYTES };
  }
  return { text: "", truncated: false };
}

async function renderShareReaderHtml(env: Cloudflare.Env, row: ShareItemRow): Promise<string> {
  const metadata = parseJsonObject(row.metadata_json);
  const title = row.title.trim().length > 0 ? row.title : row.slug;
  const filename = resolveMetadataFilename(row, metadata);
  const allowDownload = row.allow_download === 1;
  const downloadHref = `/s/${encodeURIComponent(row.slug)}?download=1`;
  const downloadFilename = (filename ?? title).replace(/[\r\n"/\\]/g, "_");

  const { text, truncated } = await resolveReaderText(env, row);
  let contentHtml = "";

  switch (row.kind) {
    case "markdown": {
      contentHtml = renderMarkdownHtml(text);
      break;
    }
    case "plaintext":
    case "xml": {
      contentHtml = `<pre class="code-block"><code>${escapeHtml(text)}</code></pre>`;
      break;
    }
    case "json": {
      let formatted = text;
      if (text.trim().length > 0) {
        try {
          formatted = JSON.stringify(JSON.parse(text), null, 2);
        } catch {
          formatted = text;
        }
      }
      contentHtml = `<pre class="code-block"><code>${escapeHtml(formatted)}</code></pre>`;
      break;
    }
    case "jsonl": {
      contentHtml = renderJsonlHtml(text);
      break;
    }
    case "html": {
      contentHtml = `<iframe class="html-preview" sandbox="" srcdoc="${escapeHtml(text)}" title="${escapeHtml(title)}"></iframe>
<details class="source-details"><summary>View HTML Source</summary><pre class="code-block"><code>${escapeHtml(text)}</code></pre></details>`;
      break;
    }
    case "link": {
      const rawUrl =
        typeof metadata.url === "string"
          ? metadata.url
          : typeof metadata.final_url === "string"
            ? metadata.final_url
            : "";
      const safeUrl = isSafeHttpUrl(rawUrl);
      const urlBlock = safeUrl
        ? `<div class="link-card"><a href="${escapeHtml(safeUrl)}" rel="noopener noreferrer nofollow" target="_blank">${escapeHtml(safeUrl)}</a></div>`
        : rawUrl.trim().length > 0
          ? `<div class="link-card"><span>${escapeHtml(rawUrl)}</span></div>`
          : "";
      const notesBlock = text.trim().length > 0 ? renderMarkdownHtml(text) : "";
      contentHtml = `${urlBlock}${notesBlock}`;
      break;
    }
    case "image": {
      if (allowDownload && row.blob_sha256) {
        contentHtml = `<figure class="media-frame"><img src="${escapeHtml(downloadHref)}" alt="${escapeHtml(title)}" /></figure>`;
      } else {
        contentHtml = `<div class="notice">Media preview and download are disabled for this share.</div>`;
      }
      break;
    }
    case "audio": {
      if (allowDownload && row.blob_sha256) {
        contentHtml = `<div class="media-frame"><audio controls preload="metadata" src="${escapeHtml(downloadHref)}"></audio></div>`;
      } else {
        contentHtml = `<div class="notice">Audio playback and download are disabled for this share.</div>`;
      }
      break;
    }
    case "video": {
      if (allowDownload && row.blob_sha256) {
        contentHtml = `<div class="media-frame"><video controls preload="metadata" src="${escapeHtml(downloadHref)}"></video></div>`;
      } else {
        contentHtml = `<div class="notice">Video playback and download are disabled for this share.</div>`;
      }
      break;
    }
    default: {
      const label = filename ?? title;
      const dlHint = allowDownload
        ? "Use the download button below to save this file."
        : "Download is disabled for this share.";
      contentHtml = `<div class="notice"><strong>${escapeHtml(label)}</strong> (${escapeHtml(row.mime_type)}, ${escapeHtml(formatBytes(row.byte_size))}). ${escapeHtml(dlHint)}</div>`;
      break;
    }
  }

  if (truncated) {
    contentHtml += `<div class="notice">Preview truncated to ${escapeHtml(formatBytes(MAX_READER_PREVIEW_BYTES))}.</div>`;
  }

  if (row.extracted_text && row.extracted_text.trim().length > 0) {
    contentHtml += `<section><h2>Extracted Text</h2><pre class="code-block"><code>${escapeHtml(row.extracted_text)}</code></pre></section>`;
  }

  const metaParts: string[] = [
    `<span>Type: ${escapeHtml(row.kind)}</span>`,
    `<span>MIME: ${escapeHtml(row.mime_type)}</span>`,
    `<span>Size: ${escapeHtml(formatBytes(row.byte_size))}</span>`,
  ];
  if (filename) {
    metaParts.push(`<span>File: ${escapeHtml(filename)}</span>`);
  }
  if (row.expires_at !== null) {
    metaParts.push(`<span>Expires: ${escapeHtml(new Date(row.expires_at).toISOString())}</span>`);
  }

  const downloadButton = allowDownload
    ? `<div class="actions"><a class="btn" href="${escapeHtml(downloadHref)}" download="${escapeHtml(downloadFilename)}">Download</a></div>`
    : "";

  const bodyHtml = `<article class="card">
<div class="brand"><span>Typica Public Share</span><div class="badges"><span class="badge">${escapeHtml(row.kind)}</span><span class="badge">${escapeHtml(row.mime_type)}</span></div></div>
<h1>${escapeHtml(title)}</h1>
<div class="meta">${metaParts.join("")}</div>
${contentHtml}
${downloadButton}
</article>`;

  return renderDocumentShell({
    pageTitle: `${title} - Typica`,
    bodyHtml,
  });
}

async function fetchShareRow(db: D1Database, slug: string): Promise<ShareItemRow | null> {
  const row = await db
    .prepare(
      "SELECT s.slug, s.item_id, s.password_hash, s.expires_at, s.allow_download, s.created_at, s.revoked_at, i.folder_id, i.kind, i.mime_type, i.title, i.content_inline, i.blob_sha256, i.byte_size, i.metadata_json, i.extracted_text, i.encryption_mode, i.revision, i.created_at AS item_created_at, i.updated_at AS item_updated_at, i.deleted_at AS item_deleted_at FROM public_shares s JOIN items i ON i.id = s.item_id WHERE s.slug = ?",
    )
    .bind(slug)
    .first<ShareItemRow>();
  return row ?? null;
}

export const shareApiRoutes = new Hono<AppEnv>();

shareApiRoutes.get(
  "/",
  requireAuth(),
  requireScopes("items:read"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const itemId = c.req.query("item_id")?.trim();

    const conditions: string[] = [];
    const bindings: string[] = [];

    if (itemId) {
      conditions.push("s.item_id = ?");
      bindings.push(itemId);
    }
    if (auth.folderScope !== null) {
      if (auth.folderScope.length === 0) {
        return c.json({ shares: [] });
      }
      const placeholders = auth.folderScope.map(() => "?").join(", ");
      conditions.push(`i.folder_id IN (${placeholders})`);
      bindings.push(...auth.folderScope);
    }

    const whereClause = conditions.length > 0 ? `WHERE ${conditions.join(" AND ")}` : "";
    const rows = await c.env.DB.prepare(
      `SELECT s.slug, s.item_id, s.password_hash, s.expires_at, s.allow_download, s.created_at, s.revoked_at FROM public_shares s JOIN items i ON i.id = s.item_id ${whereClause} ORDER BY s.created_at DESC`,
    )
      .bind(...bindings)
      .all<{
        slug: string;
        item_id: string;
        password_hash: string | null;
        expires_at: number | null;
        allow_download: number;
        created_at: number;
        revoked_at: number | null;
      }>();

    return c.json({
      shares: rows.results.map((row) => ({
        slug: row.slug,
        item_id: row.item_id,
        has_password: row.password_hash !== null,
        expires_at: row.expires_at,
        allow_download: row.allow_download === 1,
        created_at: row.created_at,
        revoked_at: row.revoked_at,
        share_url: `/s/${row.slug}`,
      })),
    });
  },
);

shareApiRoutes.post("/", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const bodyResult = await parseJsonBody(c, createShareSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const input = bodyResult.data;

  if (input.expires_in_seconds !== undefined && input.expires_at !== undefined) {
    return c.json(
      { error: "Provide either expires_in_seconds or expires_at, not both" },
      400,
    );
  }

  const item = await c.env.DB.prepare(
    "SELECT id, folder_id, encryption_mode, deleted_at FROM items WHERE id = ?",
  )
    .bind(input.item_id)
    .first<{
      id: string;
      folder_id: string | null;
      encryption_mode: string;
      deleted_at: number | null;
    }>();

  if (!item || item.deleted_at !== null) {
    return c.json({ error: "Item not found" }, 404);
  }
  if (!isFolderAllowed(auth, item.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }
  if (item.encryption_mode === "e2ee_v1") {
    return c.json(
      { error: "Forbidden", message: "Encrypted vault items cannot be publicly shared" },
      403,
    );
  }

  const now = Date.now();
  let expiresAt: number | null = null;
  if (input.expires_in_seconds !== undefined) {
    expiresAt = now + input.expires_in_seconds * 1000;
  } else if (input.expires_at !== undefined) {
    if (input.expires_at <= now) {
      return c.json({ error: "expires_at must be in the future" }, 400);
    }
    expiresAt = input.expires_at;
  }

  const slug = input.slug ?? toBase64Url(generateRandomBytes(9));
  const passwordHash = input.password ? await hashPassword(input.password) : null;
  const allowDownload = input.allow_download === true || input.allow_download === 1 ? 1 : 0;

  const res = await c.env.DB.prepare(
    "INSERT INTO public_shares (slug, item_id, password_hash, expires_at, allow_download, created_at, revoked_at) VALUES (?, ?, ?, ?, ?, ?, NULL) ON CONFLICT(slug) DO NOTHING",
  )
    .bind(slug, item.id, passwordHash, expiresAt, allowDownload, now)
    .run();

  if (res.meta.changes !== 1) {
    return c.json({ error: "Share slug already exists" }, 409);
  }

  return c.json(
    {
      slug,
      item_id: item.id,
      has_password: passwordHash !== null,
      expires_at: expiresAt,
      allow_download: allowDownload === 1,
      created_at: now,
      revoked_at: null,
      share_url: `/s/${slug}`,
    },
    201,
  );
});

shareApiRoutes.delete("/:slug", requireAuth(), requireScopes("items:write"), async (c) => {
  const auth = c.get("auth");
  const slug = c.req.param("slug").trim();
  if (!slug) {
    return c.json({ error: "Share slug is required" }, 400);
  }

  const existing = await c.env.DB.prepare(
    "SELECT s.slug, s.revoked_at, i.folder_id FROM public_shares s JOIN items i ON i.id = s.item_id WHERE s.slug = ?",
  )
    .bind(slug)
    .first<{ slug: string; revoked_at: number | null; folder_id: string | null }>();

  if (!existing) {
    return c.json({ error: "Share not found" }, 404);
  }
  if (!isFolderAllowed(auth, existing.folder_id)) {
    return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
  }

  const now = Date.now();
  const revokedAt = existing.revoked_at ?? now;
  if (existing.revoked_at === null) {
    await c.env.DB.prepare("UPDATE public_shares SET revoked_at = ? WHERE slug = ?")
      .bind(revokedAt, slug)
      .run();
  }

  return c.json({ ok: true, slug, revoked_at: revokedAt });
});

export const publicShareRoutes = new Hono<AppEnv>();

publicShareRoutes.get("/:slug", async (c) => {
  const slug = c.req.param("slug").trim();
  const wantsHtml = prefersHtmlResponse(c);
  if (!slug) {
    return wantsHtml
      ? renderStatusHtml({
          status: 404,
          heading: "Share Not Found",
          message: "The requested share link could not be found.",
        })
      : c.json({ error: "Share not found" }, 404);
  }

  const row = await fetchShareRow(c.env.DB, slug);
  if (!row) {
    return wantsHtml
      ? renderStatusHtml({
          status: 404,
          heading: "Share Not Found",
          message: "The requested share link does not exist.",
        })
      : c.json({ error: "Share not found" }, 404);
  }
  if (row.revoked_at !== null) {
    return wantsHtml
      ? renderStatusHtml({
          status: 410,
          heading: "Share Revoked",
          message: "This public share link has been revoked by its owner.",
        })
      : c.json({ error: "Share has been revoked" }, 410);
  }
  if (row.expires_at !== null && row.expires_at <= Date.now()) {
    return wantsHtml
      ? renderStatusHtml({
          status: 410,
          heading: "Share Expired",
          message: "This public share link has expired.",
        })
      : c.json({ error: "Share has expired" }, 410);
  }
  if (row.item_deleted_at !== null) {
    return wantsHtml
      ? renderStatusHtml({
          status: 404,
          heading: "Shared Item Not Found",
          message: "The shared item is no longer available.",
        })
      : c.json({ error: "Shared item not found" }, 404);
  }
  if (row.encryption_mode === "e2ee_v1") {
    return wantsHtml
      ? renderStatusHtml({
          status: 403,
          heading: "Access Denied",
          message: "Encrypted vault items cannot be publicly shared.",
        })
      : c.json(
          { error: "Forbidden", message: "Encrypted vault items cannot be publicly shared" },
          403,
        );
  }

  const authResult = await verifyShareAuthorization(c, row);
  if (!authResult.authorized) {
    if (authResult.reason === "missing") {
      if (wantsHtml) {
        return renderPasswordFormHtml({
          slug: row.slug,
          status: 401,
          errorMessage: null,
        });
      }
      c.header("WWW-Authenticate", 'Basic realm="Typica Share"');
      return c.json({ error: "Share password required" }, 401);
    }
    return wantsHtml
      ? renderPasswordFormHtml({
          slug: row.slug,
          status: 403,
          errorMessage: "Incorrect share password. Please try again.",
        })
      : c.json({ error: "Invalid share password" }, 403);
  }

  const wantDownload = isTruthyQuery(c.req.query("download")) || isTruthyQuery(c.req.query("raw"));
  if (wantDownload) {
    if (row.allow_download !== 1) {
      return wantsHtml
        ? renderStatusHtml({
            status: 403,
            heading: "Download Disabled",
            message: "Download is not permitted for this share.",
          })
        : c.json({ error: "Download not permitted for this share" }, 403);
    }
    if (row.blob_sha256) {
      const r2Key = blobR2Key(row.blob_sha256);
      const rangeHeader = c.req.header("Range");

      if (rangeHeader === undefined) {
        const obj = await c.env.BLOBS.get(r2Key);
        if (!obj) {
          return c.json({ error: "Shared blob not found" }, 404);
        }
        const headers = new Headers();
        headers.set("Content-Type", row.mime_type);
        headers.set("Content-Length", String(obj.size));
        headers.set("Accept-Ranges", "bytes");
        if (obj.httpEtag) {
          headers.set("ETag", obj.httpEtag);
        }
        if (authResult.setCookieHeader) {
          headers.set("Set-Cookie", authResult.setCookieHeader);
        }
        return new Response(obj.body, { status: 200, headers });
      }

      const head = await c.env.BLOBS.head(r2Key);
      if (!head) {
        return c.json({ error: "Shared blob not found" }, 404);
      }

      const parsedRange = parseHttpByteRange(rangeHeader, head.size);
      if (!parsedRange.ok) {
        const headers = new Headers({
          "Content-Range": `bytes */${head.size}`,
          "Accept-Ranges": "bytes",
        });
        if (authResult.setCookieHeader) {
          headers.set("Set-Cookie", authResult.setCookieHeader);
        }
        return new Response(null, { status: 416, headers });
      }

      const length = parsedRange.end - parsedRange.start + 1;
      const rangedObj = await c.env.BLOBS.get(r2Key, {
        range: { offset: parsedRange.start, length },
      });
      if (!rangedObj) {
        return c.json({ error: "Shared blob not found" }, 404);
      }

      const headers = new Headers();
      headers.set("Content-Type", row.mime_type);
      headers.set("Content-Range", `bytes ${parsedRange.start}-${parsedRange.end}/${head.size}`);
      headers.set("Content-Length", String(length));
      headers.set("Accept-Ranges", "bytes");
      if (rangedObj.httpEtag) {
        headers.set("ETag", rangedObj.httpEtag);
      }
      if (authResult.setCookieHeader) {
        headers.set("Set-Cookie", authResult.setCookieHeader);
      }
      return new Response(rangedObj.body, { status: 206, headers });
    }
    const headers = new Headers({ "Content-Type": row.mime_type });
    if (authResult.setCookieHeader) {
      headers.set("Set-Cookie", authResult.setCookieHeader);
    }
    return new Response(row.content_inline ?? "", {
      status: 200,
      headers,
    });
  }

  if (wantsHtml) {
    const html = await renderShareReaderHtml(c.env, row);
    return htmlResponse(
      html,
      200,
      authResult.setCookieHeader ? { "Set-Cookie": authResult.setCookieHeader } : undefined,
    );
  }

  c.header("Vary", "Accept");
  return c.json({
    slug: row.slug,
    allow_download: row.allow_download === 1,
    expires_at: row.expires_at,
    item: {
      id: row.item_id,
      kind: row.kind,
      mime_type: row.mime_type,
      title: row.title,
      content_inline: row.content_inline,
      blob_sha256: row.blob_sha256,
      byte_size: row.byte_size,
      metadata: parseJsonObject(row.metadata_json),
      extracted_text: row.extracted_text,
      revision: row.revision,
      created_at: row.item_created_at,
      updated_at: row.item_updated_at,
    },
  });
});

publicShareRoutes.post("/:slug", async (c) => {
  const contentType = (c.req.header("Content-Type") ?? "").toLowerCase();
  if (
    !contentType.includes("application/x-www-form-urlencoded") &&
    !contentType.includes("multipart/form-data")
  ) {
    c.header("Allow", "GET");
    return c.json({ error: "Method not allowed" }, 405);
  }

  const slug = c.req.param("slug").trim();
  if (!slug) {
    return renderStatusHtml({
      status: 404,
      heading: "Share Not Found",
      message: "The requested share link could not be found.",
    });
  }

  const row = await fetchShareRow(c.env.DB, slug);
  if (!row) {
    return renderStatusHtml({
      status: 404,
      heading: "Share Not Found",
      message: "The requested share link does not exist.",
    });
  }
  if (row.revoked_at !== null) {
    return renderStatusHtml({
      status: 410,
      heading: "Share Revoked",
      message: "This public share link has been revoked by its owner.",
    });
  }
  if (row.expires_at !== null && row.expires_at <= Date.now()) {
    return renderStatusHtml({
      status: 410,
      heading: "Share Expired",
      message: "This public share link has expired.",
    });
  }
  if (row.item_deleted_at !== null) {
    return renderStatusHtml({
      status: 404,
      heading: "Shared Item Not Found",
      message: "The shared item is no longer available.",
    });
  }
  if (row.encryption_mode === "e2ee_v1") {
    return renderStatusHtml({
      status: 403,
      heading: "Access Denied",
      message: "Encrypted vault items cannot be publicly shared.",
    });
  }
  if (row.password_hash === null) {
    c.header("Allow", "GET");
    return c.json({ error: "Method not allowed" }, 405);
  }

  let submittedPassword = "";
  try {
    const body = await c.req.parseBody();
    const rawPassword = body.password;
    if (typeof rawPassword === "string") {
      submittedPassword = rawPassword;
    }
  } catch {
    submittedPassword = "";
  }

  const authResult = await verifyShareAuthorization(c, row, submittedPassword);
  if (!authResult.authorized) {
    return renderPasswordFormHtml({
      slug: row.slug,
      status: authResult.reason === "missing" ? 401 : 403,
      errorMessage:
        authResult.reason === "invalid" ? "Incorrect share password. Please try again." : null,
    });
  }

  const html = await renderShareReaderHtml(c.env, row);
  return htmlResponse(
    html,
    200,
    authResult.setCookieHeader ? { "Set-Cookie": authResult.setCookieHeader } : undefined,
  );
});
