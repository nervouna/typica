import { Hono, type Context } from "hono";
import { ulid } from "ulidx";
import { z } from "zod";
import {
  authenticateBearerToken,
  checkRateLimit,
  clearRateLimits,
  constantTimeEqualStrings,
  fromBase64Url,
  generateBearerToken,
  generateRandomBytes,
  getPasswordLoginRateLimitKeys,
  hasScope,
  isResourceAllowed,
  recordRateLimitFailure,
  sha256Bytes,
  sha256Hex,
  toBase64Url,
  verifyPasswordConstantTime,
  type AppEnv,
  type TokenScope,
} from "../auth/index";

const OAUTH_GRANTABLE_SCOPES = [
  "items:read",
  "items:write",
  "search",
  "ai:read",
] as const satisfies readonly TokenScope[];

const GRANTABLE_SCOPE_SET = new Set<string>(OAUTH_GRANTABLE_SCOPES);

const DEFAULT_OAUTH_SCOPES: TokenScope[] = [
  "items:read",
  "items:write",
  "search",
  "ai:read",
];

const SCOPE_DESCRIPTIONS: Record<(typeof OAUTH_GRANTABLE_SCOPES)[number], string> = {
  "items:read": "Read notes, folders, tags, and item revisions",
  "items:write": "Create, update, soft-delete, and restore non-vault items",
  search: "Search non-vault items using keyword and semantic search",
  "ai:read": "Inspect AI indexing status and trigger reindexing",
};

const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]"]);
const BLOCKED_REDIRECT_SCHEMES = new Set([
  "javascript:",
  "data:",
  "vbscript:",
  "file:",
  "about:",
  "blob:",
]);

const AUTH_METHODS = ["none", "client_secret_post", "client_secret_basic"] as const;
type ClientAuthMethod = (typeof AUTH_METHODS)[number];

const AUTH_CODE_TTL_MS = 5 * 60 * 1000;
const CONSENT_SESSION_TTL_MS = 5 * 60 * 1000;
const ACCESS_TOKEN_TTL_MS = 60 * 60 * 1000;
const ACCESS_TOKEN_TTL_SECONDS = 3600;
const REFRESH_TOKEN_TTL_MS = 30 * 24 * 60 * 60 * 1000;

const registerClientSchema = z.object({
  client_name: z.string().trim().min(1).max(128).default("MCP Client"),
  redirect_uris: z.array(z.string().trim().min(1).max(512)).min(1).max(20),
  grant_types: z
    .array(z.enum(["authorization_code", "refresh_token"]))
    .min(1)
    .max(2)
    .default(["authorization_code", "refresh_token"]),
  response_types: z.array(z.literal("code")).min(1).max(1).default(["code"]),
  token_endpoint_auth_method: z.enum(AUTH_METHODS).default("none"),
  scope: z.string().trim().max(512).optional(),
  client_uri: z.string().trim().max(512).optional(),
});

type OAuthClientRow = {
  client_id: string;
  client_secret_hash: string | null;
  client_name: string;
  redirect_uris_json: string;
  grant_types_json: string;
  response_types_json: string;
  scope: string;
  token_endpoint_auth_method: string;
  client_uri: string | null;
  created_at: number;
  updated_at: number;
};

type ParsedOAuthClient = {
  clientId: string;
  clientSecretHash: string | null;
  clientName: string;
  redirectUris: string[];
  grantTypes: string[];
  responseTypes: string[];
  scopes: TokenScope[];
  tokenEndpointAuthMethod: ClientAuthMethod;
};

type AuthCodeRow = {
  code_hash: string;
  client_id: string;
  redirect_uri: string;
  scopes_json: string;
  folder_scope_json: string | null;
  code_challenge: string;
  code_challenge_method: string;
  resource: string | null;
  family_id: string | null;
  expires_at: number;
  used_at: number | null;
  revoked_at: number | null;
  created_at: number;
};

type ConsentSessionRow = {
  token_hash: string;
  owner_token_id: string;
  client_id: string;
  redirect_uri: string;
  scopes_json: string;
  code_challenge: string;
  resource: string | null;
  state: string | null;
  expires_at: number;
  used_at: number | null;
  created_at: number;
};

type ParsedParams = {
  single: Record<string, string | undefined>;
  multi: Record<string, string[]>;
};

type ValidatedAuthorizeRequest = {
  client: ParsedOAuthClient;
  redirectUri: string;
  codeChallenge: string;
  scopes: TokenScope[];
  state: string | undefined;
  resource: string | null;
};

function setNoStoreHeaders(c: Context<AppEnv>): void {
  c.header("Cache-Control", "no-store");
  c.header("Pragma", "no-cache");
}

function oauthError(
  c: Context<AppEnv>,
  status: 400 | 401 | 403 | 429 | 503,
  error: string,
  errorDescription: string,
): Response {
  setNoStoreHeaders(c);
  return c.json({ error, error_description: errorDescription }, status);
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function isValidRedirectUri(raw: string): boolean {
  if (raw.length === 0 || raw.length > 512 || /\s/.test(raw) || raw.includes("*") || raw.includes("#")) {
    return false;
  }
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) {
      return false;
    }
  }
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    return false;
  }
  if (parsed.username !== "" || parsed.password !== "" || parsed.hash !== "") {
    return false;
  }
  const protocol = parsed.protocol.toLowerCase();
  if (BLOCKED_REDIRECT_SCHEMES.has(protocol)) {
    return false;
  }
  if (protocol === "https:") {
    return parsed.hostname.length > 0;
  }
  if (protocol === "http:") {
    return LOOPBACK_HOSTS.has(parsed.hostname.toLowerCase());
  }
  return (
    /^[a-z][a-z0-9+.-]*:$/.test(protocol) &&
    (parsed.hostname.length > 0 || (parsed.pathname.length > 1 && parsed.pathname.startsWith("/")))
  );
}

function isValidClientUri(raw: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    return false;
  }
  return (parsed.protocol === "https:" || parsed.protocol === "http:") && parsed.username === "" && parsed.password === "";
}

function parseGrantableScopeString(raw: string): TokenScope[] | null {
  const parts = raw
    .trim()
    .split(/\s+/)
    .filter((entry) => entry.length > 0);
  if (parts.length === 0) {
    return null;
  }
  const out: TokenScope[] = [];
  for (const part of parts) {
    if (!GRANTABLE_SCOPE_SET.has(part)) {
      return null;
    }
    out.push(part as TokenScope);
  }
  return Array.from(new Set(out));
}

function parseGrantableScopeList(items: string[]): TokenScope[] | null {
  if (items.length === 0) {
    return null;
  }
  const out: TokenScope[] = [];
  for (const item of items) {
    for (const part of item.trim().split(/\s+/)) {
      if (part.length === 0) {
        continue;
      }
      if (!GRANTABLE_SCOPE_SET.has(part)) {
        return null;
      }
      out.push(part as TokenScope);
    }
  }
  return out.length > 0 ? Array.from(new Set(out)) : null;
}

function parseStoredScopes(rawJson: string): TokenScope[] | null {
  try {
    const parsed: unknown = JSON.parse(rawJson);
    if (!Array.isArray(parsed) || parsed.length === 0) {
      return null;
    }
    const valid = parsed.filter(
      (entry): entry is TokenScope => typeof entry === "string" && GRANTABLE_SCOPE_SET.has(entry),
    );
    return valid.length === parsed.length ? Array.from(new Set(valid)) : null;
  } catch {
    return null;
  }
}

function parseFolderScopeValues(values: string[]): { ok: true; folderScope: string[] | null } | { ok: false } {
  const out: string[] = [];
  for (const value of values) {
    for (const part of value.split(/[\s,]+/)) {
      const trimmed = part.trim();
      if (trimmed.length === 0) {
        continue;
      }
      if (trimmed.length > 128) {
        return { ok: false };
      }
      out.push(trimmed);
    }
  }
  return { ok: true, folderScope: out.length > 0 ? Array.from(new Set(out)) : null };
}

function parseStoredFolderScope(rawJson: string | null): string[] | null {
  if (rawJson === null) {
    return null;
  }
  try {
    const parsed: unknown = JSON.parse(rawJson);
    if (!Array.isArray(parsed)) {
      return null;
    }
    const valid = parsed.filter((entry): entry is string => typeof entry === "string" && entry.length > 0);
    return valid.length > 0 ? Array.from(new Set(valid)) : null;
  } catch {
    return null;
  }
}

function isValidPkceS256Challenge(challenge: string | undefined): challenge is string {
  if (!challenge || challenge.length === 0 || challenge.includes("=")) {
    return false;
  }
  const decoded = fromBase64Url(challenge);
  return decoded !== null && decoded.byteLength === 32;
}

function isValidPkceVerifier(verifier: string | undefined): verifier is string {
  return typeof verifier === "string" && /^[A-Za-z0-9._~-]{43,128}$/.test(verifier);
}

function validateResourceParameter(raw: string | undefined, requestOrigin: string): string | null | "invalid" {
  if (raw === undefined || raw.trim() === "") {
    return null;
  }
  const trimmed = raw.trim();
  if (trimmed.includes("#") || trimmed.includes("?")) {
    return "invalid";
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return "invalid";
  }
  if (parsed.origin !== requestOrigin) {
    return "invalid";
  }
  if (parsed.pathname !== "/" && parsed.pathname !== "/mcp" && !parsed.pathname.startsWith("/v1")) {
    return "invalid";
  }
  return parsed.pathname === "/" ? parsed.origin : `${parsed.origin}${parsed.pathname}`;
}

async function resolveOAuthClient(db: D1Database, clientId: string): Promise<ParsedOAuthClient | null> {
  const row = await db
    .prepare(
      "SELECT client_id, client_secret_hash, client_name, redirect_uris_json, grant_types_json, response_types_json, scope, token_endpoint_auth_method, client_uri, created_at, updated_at FROM oauth_clients WHERE client_id = ?",
    )
    .bind(clientId)
    .first<OAuthClientRow>();

  if (!row) {
    return null;
  }

  let redirectUris: string[] = [];
  let grantTypes: string[] = [];
  let responseTypes: string[] = [];
  try {
    const parsedUris: unknown = JSON.parse(row.redirect_uris_json);
    const parsedGrants: unknown = JSON.parse(row.grant_types_json);
    const parsedResponses: unknown = JSON.parse(row.response_types_json);
    if (!Array.isArray(parsedUris) || !Array.isArray(parsedGrants) || !Array.isArray(parsedResponses)) {
      return null;
    }
    redirectUris = parsedUris.filter((u): u is string => typeof u === "string");
    grantTypes = parsedGrants.filter((g): g is string => typeof g === "string");
    responseTypes = parsedResponses.filter((r): r is string => typeof r === "string");
  } catch {
    return null;
  }

  const scopes = parseGrantableScopeString(row.scope);
  if (!scopes || redirectUris.length === 0) {
    return null;
  }
  if (!AUTH_METHODS.includes(row.token_endpoint_auth_method as ClientAuthMethod)) {
    return null;
  }

  return {
    clientId: row.client_id,
    clientSecretHash: row.client_secret_hash,
    clientName: row.client_name,
    redirectUris,
    grantTypes,
    responseTypes,
    scopes,
    tokenEndpointAuthMethod: row.token_endpoint_auth_method as ClientAuthMethod,
  };
}

async function parseRequestParams(c: Context<AppEnv>): Promise<{ ok: true; data: ParsedParams } | { ok: false }> {
  const contentType = (c.req.header("Content-Type") ?? "").toLowerCase();
  const rawText = await c.req.text();

  if (contentType.includes("application/json")) {
    let parsed: unknown;
    try {
      parsed = rawText.trim().length > 0 ? JSON.parse(rawText) : {};
    } catch {
      return { ok: false };
    }
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
      return { ok: false };
    }
    const single: Record<string, string | undefined> = {};
    const multi: Record<string, string[]> = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (typeof value === "string") {
        single[key] = value;
        multi[key] = [value];
      } else if (Array.isArray(value)) {
        const strs = value.filter((item): item is string => typeof item === "string");
        multi[key] = strs;
        if (strs.length === 1) {
          single[key] = strs[0];
        }
      }
    }
    return { ok: true, data: { single, multi } };
  }

  const form = new URLSearchParams(rawText);
  const single: Record<string, string | undefined> = {};
  const multi: Record<string, string[]> = {};
  for (const key of new Set(form.keys())) {
    const all = form.getAll(key);
    multi[key] = all;
    single[key] = all[0];
  }
  return { ok: true, data: { single, multi } };
}

function parseBasicClientCredentials(
  authorizationHeader: string | undefined,
): { present: false } | { present: true; ok: false } | { present: true; ok: true; clientId: string; clientSecret: string } {
  if (!authorizationHeader) {
    return { present: false };
  }
  const match = /^Basic\s+(\S+)$/i.exec(authorizationHeader.trim());
  if (!match) {
    return { present: false };
  }
  let decoded: string;
  try {
    decoded = atob(match[1]);
  } catch {
    return { present: true, ok: false };
  }
  const colonIdx = decoded.indexOf(":");
  if (colonIdx <= 0) {
    return { present: true, ok: false };
  }
  try {
    const clientId = decodeURIComponent(decoded.slice(0, colonIdx));
    const clientSecret = decodeURIComponent(decoded.slice(colonIdx + 1));
    if (clientId.length === 0) {
      return { present: true, ok: false };
    }
    return { present: true, ok: true, clientId, clientSecret };
  } catch {
    return { present: true, ok: false };
  }
}

async function authenticateOAuthClient(
  c: Context<AppEnv>,
  params: ParsedParams,
): Promise<{ ok: true; client: ParsedOAuthClient } | { ok: false; response: Response }> {
  const basic = parseBasicClientCredentials(c.req.header("Authorization"));
  if (basic.present && !basic.ok) {
    return { ok: false, response: oauthError(c, 401, "invalid_client", "Invalid Basic authorization header") };
  }

  const bodyClientId = params.single.client_id?.trim();
  const bodyClientSecret = params.single.client_secret;

  if (basic.present && bodyClientId && basic.clientId !== bodyClientId) {
    return { ok: false, response: oauthError(c, 400, "invalid_request", "Mismatched client_id") };
  }

  const clientId = basic.present ? basic.clientId : bodyClientId;
  if (!clientId) {
    return { ok: false, response: oauthError(c, 401, "invalid_client", "Missing client_id") };
  }

  const client = await resolveOAuthClient(c.env.DB, clientId);
  if (!client) {
    return { ok: false, response: oauthError(c, 401, "invalid_client", "Unknown client_id") };
  }

  if (client.tokenEndpointAuthMethod === "none") {
    if ((basic.present && basic.clientSecret.length > 0) || (bodyClientSecret !== undefined && bodyClientSecret.length > 0)) {
      return { ok: false, response: oauthError(c, 401, "invalid_client", "Public client must not supply client_secret") };
    }
    return { ok: true, client };
  }

  if (basic.present && bodyClientSecret !== undefined && bodyClientSecret.length > 0) {
    return { ok: false, response: oauthError(c, 400, "invalid_request", "Multiple client authentication methods used") };
  }

  const providedSecret =
    client.tokenEndpointAuthMethod === "client_secret_basic"
      ? basic.present
        ? basic.clientSecret
        : undefined
      : basic.present
        ? undefined
        : bodyClientSecret;

  if (!providedSecret || !client.clientSecretHash) {
    return { ok: false, response: oauthError(c, 401, "invalid_client", "Client authentication required") };
  }

  const secretHash = await sha256Hex(providedSecret);
  if (!(await constantTimeEqualStrings(secretHash, client.clientSecretHash))) {
    return { ok: false, response: oauthError(c, 401, "invalid_client", "Invalid client credentials") };
  }

  return { ok: true, client };
}

async function validateAuthorizeInputs(
  c: Context<AppEnv>,
  input: {
    responseType: string | undefined;
    clientId: string | undefined;
    redirectUri: string | undefined;
    codeChallenge: string | undefined;
    codeChallengeMethod: string | undefined;
    scopesFromArray: string[] | undefined;
    scopeString: string | undefined;
    consentFormFlag: string | undefined;
    state: string | undefined;
    resource: string | undefined;
  },
): Promise<{ ok: true; data: ValidatedAuthorizeRequest } | { ok: false; response: Response }> {
  const clientId = input.clientId?.trim();
  const redirectUri = input.redirectUri?.trim();
  if (!clientId || !redirectUri) {
    return { ok: false, response: oauthError(c, 400, "invalid_request", "client_id and redirect_uri are required") };
  }

  const client = await resolveOAuthClient(c.env.DB, clientId);
  if (!client) {
    return { ok: false, response: oauthError(c, 400, "invalid_client", "Unknown client_id") };
  }

  if (!client.redirectUris.includes(redirectUri)) {
    return { ok: false, response: oauthError(c, 400, "invalid_request", "Unregistered redirect_uri") };
  }

  if (input.responseType !== "code") {
    return { ok: false, response: oauthError(c, 400, "unsupported_response_type", "Only response_type=code is supported") };
  }

  if (input.codeChallengeMethod !== "S256" || !isValidPkceS256Challenge(input.codeChallenge)) {
    return { ok: false, response: oauthError(c, 400, "invalid_request", "PKCE S256 code_challenge and code_challenge_method=S256 are required") };
  }

  let requestedScopes: TokenScope[];
  const arrayScopes = (input.scopesFromArray ?? []).filter((s) => s.trim().length > 0);
  if (arrayScopes.length > 0) {
    const parsed = parseGrantableScopeList(arrayScopes);
    if (!parsed) {
      return { ok: false, response: oauthError(c, 400, "invalid_scope", "Unsupported scope requested") };
    }
    requestedScopes = parsed;
  } else if (input.scopeString !== undefined && input.scopeString.trim().length > 0) {
    const parsed = parseGrantableScopeString(input.scopeString);
    if (!parsed) {
      return { ok: false, response: oauthError(c, 400, "invalid_scope", "Unsupported scope requested") };
    }
    requestedScopes = parsed;
  } else if (input.consentFormFlag === "1") {
    return { ok: false, response: oauthError(c, 400, "invalid_scope", "At least one scope must be selected") };
  } else {
    requestedScopes = [...client.scopes];
  }

  const allowedClientScopes = new Set(client.scopes);
  if (requestedScopes.some((scope) => !allowedClientScopes.has(scope))) {
    return { ok: false, response: oauthError(c, 400, "invalid_scope", "Requested scope exceeds client registration") };
  }

  const origin = new URL(c.req.url).origin;
  const validatedResource = validateResourceParameter(input.resource, origin);
  if (validatedResource === "invalid") {
    return { ok: false, response: oauthError(c, 400, "invalid_target", "Invalid resource indicator") };
  }

  return {
    ok: true,
    data: {
      client,
      redirectUri,
      codeChallenge: input.codeChallenge,
      scopes: requestedScopes,
      state: input.state,
      resource: validatedResource,
    },
  };
}

function renderConsentHtml(params: {
  clientName: string;
  clientId: string;
  redirectUri: string;
  codeChallenge: string;
  scopes: TokenScope[];
  state: string | undefined;
  resource: string | null;
  folders: Array<{ id: string; name: string }> | null;
  hasActiveOwnerSession: boolean;
  consentSessionToken: string | null;
}): string {
  const scopeInputs = params.scopes
    .map((scope) => {
      const desc = SCOPE_DESCRIPTIONS[scope as (typeof OAUTH_GRANTABLE_SCOPES)[number]] ?? scope;
      const escapedScope = escapeHtml(scope);
      return `<label class="row"><input type="checkbox" name="scopes" value="${escapedScope}" checked /> <strong>${escapedScope}</strong> <span>${escapeHtml(desc)}</span></label>`;
    })
    .join("");

  const folderSection =
    params.folders !== null
      ? `<fieldset><legend>Optional Folder Scope (leave unchecked for all non-vault folders)</legend>${
          params.folders.length > 0
            ? params.folders
                .map(
                  (folder) =>
                    `<label class="row"><input type="checkbox" name="folder_scope" value="${escapeHtml(folder.id)}" /> <span>${escapeHtml(folder.name)}</span> <code>${escapeHtml(folder.id)}</code></label>`,
                )
                .join("")
            : `<p class="hint">No non-vault folders created yet.</p>`
        }<label class="field">Additional Folder IDs (comma-separated)<input type="text" name="folder_scope" value="" placeholder="optional folder ULIDs" /></label></fieldset>`
      : `<fieldset><legend>Optional Folder Scope</legend><label class="field">Allowed Folder IDs (comma-separated, leave blank for all non-vault folders)<input type="text" name="folder_scope" value="" placeholder="optional folder ULIDs" /></label></fieldset>`;

  const authSection = params.hasActiveOwnerSession
    ? `<p class="hint">Authenticated as owner session.</p>`
    : `<fieldset><legend>Owner Authentication</legend><label class="field">Username<input type="text" name="username" autocomplete="username" required /></label><label class="field">Password<input type="password" name="password" autocomplete="current-password" required /></label></fieldset>`;

  const stateInput =
    params.state !== undefined
      ? `<input type="hidden" name="state" value="${escapeHtml(params.state)}" />`
      : "";
  const resourceInput =
    params.resource !== null
      ? `<input type="hidden" name="resource" value="${escapeHtml(params.resource)}" />`
      : "";
  const consentSessionInput =
    params.consentSessionToken !== null
      ? `<input type="hidden" name="consent_session" value="${escapeHtml(params.consentSessionToken)}" />`
      : "";

  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Authorize ${escapeHtml(params.clientName)} - Typica</title>
<style>
body{font-family:system-ui,-apple-system,sans-serif;max-width:560px;margin:2rem auto;padding:0 1rem;color:#111;background:#fafafa}
.card{background:#fff;border:1px solid #ddd;border-radius:10px;padding:1.5rem}
fieldset{border:1px solid #e5e5e5;border-radius:8px;margin:1rem 0;padding:.75rem 1rem}
.row{display:block;margin:.45rem 0}
.field{display:block;margin:.5rem 0;font-size:.9rem}
.field input{display:block;width:100%;box-sizing:border-box;padding:.5rem;margin-top:.25rem;border:1px solid #ccc;border-radius:6px}
.actions{display:flex;gap:.75rem;margin-top:1rem}
button{padding:.6rem 1.2rem;border-radius:6px;border:1px solid #222;cursor:pointer;font-weight:600}
button.approve{background:#111;color:#fff}
button.deny{background:#fff;color:#111}
.hint{color:#555;font-size:.875rem}
code{font-size:.8rem;color:#444}
</style>
</head>
<body>
<div class="card">
<h1>Authorize Application</h1>
<p><strong>${escapeHtml(params.clientName)}</strong> (<code>${escapeHtml(params.clientId)}</code>) is requesting access to your Typica workspace.</p>
<p class="hint">Redirect URI: <code>${escapeHtml(params.redirectUri)}</code></p>
<p class="hint">Privacy Vault items (<code>e2ee_v1</code>) are always excluded from remote MCP access.</p>
<form method="POST" action="/oauth/authorize">
<input type="hidden" name="consent_form" value="1" />
<input type="hidden" name="response_type" value="code" />
<input type="hidden" name="client_id" value="${escapeHtml(params.clientId)}" />
<input type="hidden" name="redirect_uri" value="${escapeHtml(params.redirectUri)}" />
<input type="hidden" name="code_challenge" value="${escapeHtml(params.codeChallenge)}" />
<input type="hidden" name="code_challenge_method" value="S256" />
${stateInput}
${resourceInput}
${consentSessionInput}
<fieldset><legend>Requested Permissions</legend>${scopeInputs}</fieldset>
${folderSection}
${authSection}
<div class="actions">
<button type="submit" name="decision" value="approve" class="approve">Approve</button>
<button type="submit" name="decision" value="deny" class="deny" formnovalidate>Deny</button>
</div>
</form>
</div>
</body>
</html>`;
}

async function revokeTokenFamily(db: D1Database, familyId: string, now: number): Promise<void> {
  await db.batch([
    db
      .prepare(
        "UPDATE auth_tokens SET revoked_at = COALESCE(revoked_at, ?) WHERE id IN (SELECT access_token_id FROM oauth_refresh_tokens WHERE family_id = ? AND access_token_id IS NOT NULL)",
      )
      .bind(now, familyId),
    db
      .prepare("UPDATE oauth_refresh_tokens SET revoked_at = COALESCE(revoked_at, ?) WHERE family_id = ?")
      .bind(now, familyId),
  ]);
}

async function revokeCodeReplayFamilies(
  db: D1Database,
  codeHash: string,
  now: number,
): Promise<void> {
  await db.batch([
    db
      .prepare(
        "UPDATE oauth_authorization_codes SET revoked_at = COALESCE(revoked_at, ?) WHERE code_hash = ? AND used_at IS NOT NULL",
      )
      .bind(now, codeHash),
    db
      .prepare(
        "UPDATE auth_tokens SET revoked_at = COALESCE(revoked_at, ?) WHERE id IN (SELECT access_token_id FROM oauth_refresh_tokens WHERE (auth_code_hash = ? OR family_id IN (SELECT family_id FROM oauth_authorization_codes WHERE code_hash = ? AND family_id IS NOT NULL AND used_at IS NOT NULL)) AND access_token_id IS NOT NULL)",
      )
      .bind(now, codeHash, codeHash),
    db
      .prepare(
        "UPDATE oauth_refresh_tokens SET revoked_at = COALESCE(revoked_at, ?) WHERE auth_code_hash = ? OR family_id IN (SELECT family_id FROM oauth_authorization_codes WHERE code_hash = ? AND family_id IS NOT NULL AND used_at IS NOT NULL)",
      )
      .bind(now, codeHash, codeHash),
  ]);
}

async function issueOAuthTokenPairFromAuthCode(
  db: D1Database,
  params: {
    client: ParsedOAuthClient;
    scopes: TokenScope[];
    folderScope: string[] | null;
    familyId: string;
    authCodeHash: string;
    resource: string | null;
    now: number;
  },
): Promise<{
  accessToken: string;
  refreshToken: string;
  expiresIn: number;
  scope: string;
} | null> {
  const accessTokenId = ulid();
  const refreshId = ulid();
  const rawAccessToken = generateBearerToken();
  const rawRefreshToken = `rt_${toBase64Url(generateRandomBytes(32))}`;
  const [accessTokenHash, refreshTokenHash] = await Promise.all([
    sha256Hex(rawAccessToken),
    sha256Hex(rawRefreshToken),
  ]);

  const accessExpiresAt = params.now + ACCESS_TOKEN_TTL_MS;
  const refreshExpiresAt = params.now + REFRESH_TOKEN_TTL_MS;
  const scopesJson = JSON.stringify(params.scopes);
  const folderScopeJson = params.folderScope === null ? null : JSON.stringify(params.folderScope);

  const batchResults = await db.batch([
    db
      .prepare(
        "INSERT INTO auth_tokens (id, name, token_hash, token_type, scopes_json, folder_scope_json, resource, expires_at, last_used_at, revoked_at, created_at) SELECT ?, ?, ?, 'mcp', ?, ?, ?, ?, NULL, NULL, ? FROM oauth_authorization_codes c WHERE c.code_hash = ? AND c.family_id = ? AND c.used_at IS NOT NULL AND c.revoked_at IS NULL",
      )
      .bind(
        accessTokenId,
        params.client.clientName,
        accessTokenHash,
        scopesJson,
        folderScopeJson,
        params.resource,
        accessExpiresAt,
        params.now,
        params.authCodeHash,
        params.familyId,
      ),
    db
      .prepare(
        "INSERT INTO oauth_refresh_tokens (id, token_hash, family_id, client_id, auth_code_hash, access_token_id, scopes_json, folder_scope_json, resource, expires_at, rotated_at, revoked_at, replaced_by_id, created_at) SELECT ?, ?, c.family_id, ?, c.code_hash, ?, ?, ?, ?, ?, NULL, NULL, NULL, ? FROM oauth_authorization_codes c WHERE c.code_hash = ? AND c.family_id = ? AND c.used_at IS NOT NULL AND c.revoked_at IS NULL",
      )
      .bind(
        refreshId,
        refreshTokenHash,
        params.client.clientId,
        accessTokenId,
        scopesJson,
        folderScopeJson,
        params.resource,
        refreshExpiresAt,
        params.now,
        params.authCodeHash,
        params.familyId,
      ),
  ]);

  if ((batchResults[0].meta.changes ?? 0) !== 1 || (batchResults[1].meta.changes ?? 0) !== 1) {
    await revokeTokenFamily(db, params.familyId, params.now);
    return null;
  }

  return {
    accessToken: rawAccessToken,
    refreshToken: rawRefreshToken,
    expiresIn: ACCESS_TOKEN_TTL_SECONDS,
    scope: params.scopes.join(" "),
  };
}

async function handleAuthorizationCodeGrant(
  c: Context<AppEnv>,
  client: ParsedOAuthClient,
  params: ParsedParams,
): Promise<Response> {
  if (!client.grantTypes.includes("authorization_code")) {
    return oauthError(c, 400, "unauthorized_client", "Client is not authorized for authorization_code");
  }

  const code = params.single.code?.trim();
  const redirectUri = params.single.redirect_uri?.trim();
  const codeVerifier = params.single.code_verifier?.trim();

  if (!code || !redirectUri || !isValidPkceVerifier(codeVerifier)) {
    return oauthError(c, 400, "invalid_request", "Valid code, redirect_uri, and PKCE code_verifier are required");
  }

  const origin = new URL(c.req.url).origin;
  const validatedTokenResource = validateResourceParameter(params.single.resource, origin);

  const now = Date.now();
  const codeHash = await sha256Hex(code);
  const fallbackFamilyId = ulid();

  const consumed = await c.env.DB.prepare(
    "UPDATE oauth_authorization_codes SET used_at = ?, family_id = COALESCE(family_id, ?) WHERE code_hash = ? AND used_at IS NULL AND revoked_at IS NULL AND expires_at > ? RETURNING code_hash, client_id, redirect_uri, scopes_json, folder_scope_json, code_challenge, code_challenge_method, resource, family_id, expires_at, used_at, revoked_at, created_at",
  )
    .bind(now, fallbackFamilyId, codeHash, now)
    .first<AuthCodeRow>();

  if (!consumed) {
    await revokeCodeReplayFamilies(c.env.DB, codeHash, now);
    return oauthError(c, 400, "invalid_grant", "Invalid, expired, or already used authorization code");
  }

  const markCodeRevoked = async () => {
    await c.env.DB.prepare(
      "UPDATE oauth_authorization_codes SET revoked_at = COALESCE(revoked_at, ?) WHERE code_hash = ?",
    )
      .bind(now, consumed.code_hash)
      .run();
  };

  if (consumed.client_id !== client.clientId || consumed.redirect_uri !== redirectUri) {
    await markCodeRevoked();
    return oauthError(c, 400, "invalid_grant", "Authorization code client_id or redirect_uri mismatch");
  }

  if (consumed.code_challenge_method !== "S256") {
    await markCodeRevoked();
    return oauthError(c, 400, "invalid_grant", "Unsupported code_challenge_method");
  }

  if (validatedTokenResource === "invalid") {
    await markCodeRevoked();
    return oauthError(c, 400, "invalid_target", "Invalid resource indicator");
  }

  if (
    validatedTokenResource !== null &&
    consumed.resource !== null &&
    consumed.resource !== validatedTokenResource
  ) {
    await markCodeRevoked();
    return oauthError(c, 400, "invalid_grant", "Resource parameter mismatch");
  }

  const computedChallenge = toBase64Url(await sha256Bytes(codeVerifier));
  if (!(await constantTimeEqualStrings(computedChallenge, consumed.code_challenge))) {
    await markCodeRevoked();
    return oauthError(c, 400, "invalid_grant", "PKCE code_verifier verification failed");
  }

  const scopes = parseStoredScopes(consumed.scopes_json);
  if (!scopes) {
    await markCodeRevoked();
    return oauthError(c, 400, "invalid_grant", "Stored authorization scopes are invalid");
  }
  const folderScope = parseStoredFolderScope(consumed.folder_scope_json);
  const familyId = consumed.family_id ?? fallbackFamilyId;
  const effectiveResource = consumed.resource ?? validatedTokenResource;

  const issued = await issueOAuthTokenPairFromAuthCode(c.env.DB, {
    client,
    scopes,
    folderScope,
    familyId,
    authCodeHash: consumed.code_hash,
    resource: effectiveResource,
    now,
  });

  if (!issued) {
    return oauthError(c, 400, "invalid_grant", "Invalid, expired, or already used authorization code");
  }

  setNoStoreHeaders(c);
  return c.json({
    access_token: issued.accessToken,
    token_type: "Bearer",
    expires_in: issued.expiresIn,
    refresh_token: issued.refreshToken,
    scope: issued.scope,
  });
}

async function revokeRefreshFamilyOnFailure(
  db: D1Database,
  refreshHash: string,
  clientId: string,
  now: number,
): Promise<void> {
  const existing = await db
    .prepare(
      "SELECT r.family_id, r.client_id, r.rotated_at, r.revoked_at, EXISTS (SELECT 1 FROM oauth_refresh_tokens f WHERE f.family_id = r.family_id AND f.revoked_at IS NOT NULL) AS family_revoked, EXISTS (SELECT 1 FROM auth_tokens tok WHERE tok.id = r.access_token_id AND tok.revoked_at IS NOT NULL) AS access_token_revoked FROM oauth_refresh_tokens r WHERE r.token_hash = ?",
    )
    .bind(refreshHash)
    .first<{
      family_id: string;
      client_id: string;
      rotated_at: number | null;
      revoked_at: number | null;
      family_revoked: number;
      access_token_revoked: number;
    }>();

  if (
    existing &&
    (existing.rotated_at !== null ||
      existing.client_id !== clientId ||
      existing.revoked_at !== null ||
      existing.family_revoked === 1 ||
      existing.access_token_revoked === 1)
  ) {
    await revokeTokenFamily(db, existing.family_id, now);
  }
}

async function handleRefreshTokenGrant(
  c: Context<AppEnv>,
  client: ParsedOAuthClient,
  params: ParsedParams,
): Promise<Response> {
  if (!client.grantTypes.includes("refresh_token")) {
    return oauthError(c, 400, "unauthorized_client", "Client is not authorized for refresh_token");
  }

  const rawRefreshToken = params.single.refresh_token?.trim();
  if (!rawRefreshToken) {
    return oauthError(c, 400, "invalid_request", "refresh_token is required");
  }

  let parsedRequestedScopes: TokenScope[] | null = null;
  const requestedScopeStr = params.single.scope?.trim();
  if (requestedScopeStr !== undefined && requestedScopeStr.length > 0) {
    parsedRequestedScopes = parseGrantableScopeString(requestedScopeStr);
    if (!parsedRequestedScopes) {
      return oauthError(c, 400, "invalid_scope", "Unsupported scope requested");
    }
  }

  const origin = new URL(c.req.url).origin;
  const validatedRefreshResource = validateResourceParameter(params.single.resource, origin);
  if (validatedRefreshResource === "invalid") {
    return oauthError(c, 400, "invalid_target", "Invalid resource indicator");
  }

  const precheckNow = Date.now();
  const refreshHash = await sha256Hex(rawRefreshToken);

  const precheck = await c.env.DB.prepare(
    "SELECT scopes_json, resource FROM oauth_refresh_tokens WHERE token_hash = ? AND client_id = ? AND rotated_at IS NULL AND revoked_at IS NULL AND expires_at > ? AND NOT EXISTS (SELECT 1 FROM oauth_refresh_tokens f WHERE f.family_id = oauth_refresh_tokens.family_id AND f.revoked_at IS NOT NULL) AND NOT EXISTS (SELECT 1 FROM auth_tokens tok WHERE tok.id = oauth_refresh_tokens.access_token_id AND tok.revoked_at IS NOT NULL)",
  )
    .bind(refreshHash, client.clientId, precheckNow)
    .first<{ scopes_json: string; resource: string | null }>();

  if (!precheck) {
    await revokeRefreshFamilyOnFailure(c.env.DB, refreshHash, client.clientId, precheckNow);
    return oauthError(c, 400, "invalid_grant", "Invalid, expired, or revoked refresh_token");
  }

  if (
    validatedRefreshResource !== null &&
    precheck.resource !== null &&
    precheck.resource !== validatedRefreshResource
  ) {
    return oauthError(c, 400, "invalid_grant", "Resource parameter mismatch");
  }

  const grantedScopes = parseStoredScopes(precheck.scopes_json);
  if (!grantedScopes) {
    return oauthError(c, 400, "invalid_grant", "Stored refresh token scopes are invalid");
  }

  let nextScopes = grantedScopes;
  if (parsedRequestedScopes !== null) {
    const grantedSet = new Set(grantedScopes);
    if (parsedRequestedScopes.some((scope) => !grantedSet.has(scope))) {
      return oauthError(c, 400, "invalid_scope", "Requested scope exceeds original grant");
    }
    nextScopes = parsedRequestedScopes;
  }

  const accessTokenId = ulid();
  const refreshId = ulid();
  const rawAccessToken = generateBearerToken();
  const rawRefreshTokenNext = `rt_${toBase64Url(generateRandomBytes(32))}`;
  const [accessTokenHash, refreshTokenHash] = await Promise.all([
    sha256Hex(rawAccessToken),
    sha256Hex(rawRefreshTokenNext),
  ]);

  const now = Date.now();
  const accessExpiresAt = now + ACCESS_TOKEN_TTL_MS;
  const refreshExpiresAt = now + REFRESH_TOKEN_TTL_MS;
  const nextScopesJson = JSON.stringify(nextScopes);
  const nextResource = precheck.resource ?? validatedRefreshResource;

  const batchResults = await c.env.DB.batch([
    c.env.DB.prepare(
      "UPDATE oauth_refresh_tokens SET rotated_at = ?, replaced_by_id = ? WHERE token_hash = ? AND client_id = ? AND rotated_at IS NULL AND revoked_at IS NULL AND expires_at > ? AND NOT EXISTS (SELECT 1 FROM oauth_refresh_tokens f WHERE f.family_id = oauth_refresh_tokens.family_id AND f.revoked_at IS NOT NULL) AND NOT EXISTS (SELECT 1 FROM auth_tokens tok WHERE tok.id = oauth_refresh_tokens.access_token_id AND tok.revoked_at IS NOT NULL)",
    ).bind(now, refreshId, refreshHash, client.clientId, now),
    c.env.DB.prepare(
      "INSERT INTO auth_tokens (id, name, token_hash, token_type, scopes_json, folder_scope_json, resource, expires_at, last_used_at, revoked_at, created_at) SELECT ?, ?, ?, 'mcp', ?, p.folder_scope_json, COALESCE(p.resource, ?), ?, NULL, NULL, ? FROM oauth_refresh_tokens p WHERE p.token_hash = ? AND p.replaced_by_id = ? AND p.revoked_at IS NULL",
    ).bind(
      accessTokenId,
      client.clientName,
      accessTokenHash,
      nextScopesJson,
      nextResource,
      accessExpiresAt,
      now,
      refreshHash,
      refreshId,
    ),
    c.env.DB.prepare(
      "INSERT INTO oauth_refresh_tokens (id, token_hash, family_id, client_id, auth_code_hash, access_token_id, scopes_json, folder_scope_json, resource, expires_at, rotated_at, revoked_at, replaced_by_id, created_at) SELECT ?, ?, p.family_id, p.client_id, p.auth_code_hash, ?, ?, p.folder_scope_json, COALESCE(p.resource, ?), ?, NULL, NULL, NULL, ? FROM oauth_refresh_tokens p WHERE p.token_hash = ? AND p.replaced_by_id = ? AND p.revoked_at IS NULL",
    ).bind(
      refreshId,
      refreshTokenHash,
      accessTokenId,
      nextScopesJson,
      nextResource,
      refreshExpiresAt,
      now,
      refreshHash,
      refreshId,
    ),
  ]);

  if ((batchResults[0].meta.changes ?? 0) !== 1) {
    await revokeRefreshFamilyOnFailure(c.env.DB, refreshHash, client.clientId, now);
    return oauthError(c, 400, "invalid_grant", "Invalid, expired, or revoked refresh_token");
  }

  setNoStoreHeaders(c);
  return c.json({
    access_token: rawAccessToken,
    token_type: "Bearer",
    expires_in: ACCESS_TOKEN_TTL_SECONDS,
    refresh_token: rawRefreshTokenNext,
    scope: nextScopes.join(" "),
  });
}

export const oauthWellKnownRoutes = new Hono<AppEnv>();

function buildProtectedResourceMetadata(origin: string) {
  return {
    resource: `${origin}/mcp`,
    authorization_servers: [origin],
    scopes_supported: [...OAUTH_GRANTABLE_SCOPES],
    bearer_methods_supported: ["header"],
    resource_name: "Typica MCP Server",
  };
}

oauthWellKnownRoutes.get("/oauth-protected-resource", (c) => {
  const origin = new URL(c.req.url).origin;
  return c.json(buildProtectedResourceMetadata(origin));
});

oauthWellKnownRoutes.get("/oauth-protected-resource/mcp", (c) => {
  const origin = new URL(c.req.url).origin;
  return c.json(buildProtectedResourceMetadata(origin));
});

oauthWellKnownRoutes.get("/oauth-authorization-server", (c) => {
  const origin = new URL(c.req.url).origin;
  return c.json({
    issuer: origin,
    authorization_endpoint: `${origin}/oauth/authorize`,
    token_endpoint: `${origin}/oauth/token`,
    registration_endpoint: `${origin}/oauth/register`,
    revocation_endpoint: `${origin}/oauth/revoke`,
    scopes_supported: [...OAUTH_GRANTABLE_SCOPES],
    response_types_supported: ["code"],
    response_modes_supported: ["query"],
    grant_types_supported: ["authorization_code", "refresh_token"],
    token_endpoint_auth_methods_supported: [...AUTH_METHODS],
    revocation_endpoint_auth_methods_supported: [...AUTH_METHODS],
    code_challenge_methods_supported: ["S256"],
  });
});

export const oauthRoutes = new Hono<AppEnv>();

oauthRoutes.post("/register", async (c) => {
  let rawBody: unknown;
  try {
    rawBody = await c.req.json();
  } catch {
    return oauthError(c, 400, "invalid_client_metadata", "Invalid JSON body");
  }

  const parsed = registerClientSchema.safeParse(rawBody);
  if (!parsed.success) {
    return oauthError(c, 400, "invalid_client_metadata", parsed.error.issues[0]?.message ?? "Invalid client metadata");
  }

  const data = parsed.data;
  if (!data.grant_types.includes("authorization_code")) {
    return oauthError(c, 400, "invalid_client_metadata", "grant_types must include authorization_code");
  }

  for (const uri of data.redirect_uris) {
    if (!isValidRedirectUri(uri)) {
      return oauthError(c, 400, "invalid_redirect_uri", `Invalid redirect_uri: ${uri}`);
    }
  }
  const uniqueRedirectUris = Array.from(new Set(data.redirect_uris));

  if (data.client_uri !== undefined && data.client_uri.length > 0 && !isValidClientUri(data.client_uri)) {
    return oauthError(c, 400, "invalid_client_metadata", "Invalid client_uri");
  }

  let scopes = DEFAULT_OAUTH_SCOPES;
  if (data.scope !== undefined && data.scope.length > 0) {
    const parsedScopes = parseGrantableScopeString(data.scope);
    if (!parsedScopes) {
      return oauthError(c, 400, "invalid_scope", "Unsupported scope in client metadata");
    }
    scopes = parsedScopes;
  }

  const clientId = `oa_${ulid()}`;
  const now = Date.now();
  const issuedAtSeconds = Math.floor(now / 1000);
  const needsSecret = data.token_endpoint_auth_method !== "none";
  const clientSecret = needsSecret ? `cs_${toBase64Url(generateRandomBytes(32))}` : null;
  const clientSecretHash = clientSecret ? await sha256Hex(clientSecret) : null;
  const scopeStr = scopes.join(" ");
  const uniqueGrantTypes = Array.from(new Set(data.grant_types));

  await c.env.DB.prepare(
    "INSERT INTO oauth_clients (client_id, client_secret_hash, client_name, redirect_uris_json, grant_types_json, response_types_json, scope, token_endpoint_auth_method, client_uri, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
  )
    .bind(
      clientId,
      clientSecretHash,
      data.client_name,
      JSON.stringify(uniqueRedirectUris),
      JSON.stringify(uniqueGrantTypes),
      JSON.stringify(data.response_types),
      scopeStr,
      data.token_endpoint_auth_method,
      data.client_uri ?? null,
      now,
      now,
    )
    .run();

  setNoStoreHeaders(c);
  return c.json(
    {
      client_id: clientId,
      ...(clientSecret !== null ? { client_secret: clientSecret, client_secret_expires_at: 0 } : {}),
      client_id_issued_at: issuedAtSeconds,
      client_name: data.client_name,
      redirect_uris: uniqueRedirectUris,
      grant_types: uniqueGrantTypes,
      response_types: data.response_types,
      token_endpoint_auth_method: data.token_endpoint_auth_method,
      scope: scopeStr,
      ...(data.client_uri ? { client_uri: data.client_uri } : {}),
    },
    201,
  );
});

oauthRoutes.get("/authorize", async (c) => {
  const validated = await validateAuthorizeInputs(c, {
    responseType: c.req.query("response_type"),
    clientId: c.req.query("client_id"),
    redirectUri: c.req.query("redirect_uri"),
    codeChallenge: c.req.query("code_challenge"),
    codeChallengeMethod: c.req.query("code_challenge_method"),
    scopesFromArray: undefined,
    scopeString: c.req.query("scope"),
    consentFormFlag: undefined,
    state: c.req.query("state"),
    resource: c.req.query("resource"),
  });

  if (!validated.ok) {
    return validated.response;
  }

  let folders: Array<{ id: string; name: string }> | null = null;
  let hasActiveOwnerSession = false;
  let consentSessionToken: string | null = null;
  const authHeader = c.req.header("Authorization");
  if (authHeader) {
    const auth = await authenticateBearerToken(c.env.DB, authHeader);
    if (auth && hasScope(auth, "owner") && isResourceAllowed(auth.resource, c.req.url)) {
      hasActiveOwnerSession = true;
      const folderRows = await c.env.DB.prepare(
        "SELECT id, name FROM folders WHERE deleted_at IS NULL AND is_vault = 0 ORDER BY sort_order ASC, name ASC",
      ).all<{ id: string; name: string }>();
      folders = folderRows.results;

      const rawConsentToken = `ocs_${toBase64Url(generateRandomBytes(32))}`;
      const consentTokenHash = await sha256Hex(rawConsentToken);
      const now = Date.now();
      await c.env.DB.batch([
        c.env.DB.prepare("DELETE FROM oauth_consent_sessions WHERE expires_at <= ?").bind(now),
        c.env.DB.prepare(
          "INSERT INTO oauth_consent_sessions (token_hash, owner_token_id, client_id, redirect_uri, scopes_json, code_challenge, resource, state, expires_at, used_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)",
        ).bind(
          consentTokenHash,
          auth.tokenId,
          validated.data.client.clientId,
          validated.data.redirectUri,
          JSON.stringify(validated.data.scopes),
          validated.data.codeChallenge,
          validated.data.resource,
          validated.data.state ?? null,
          now + CONSENT_SESSION_TTL_MS,
          now,
        ),
      ]);
      consentSessionToken = rawConsentToken;
    }
  }

  const html = renderConsentHtml({
    clientName: validated.data.client.clientName,
    clientId: validated.data.client.clientId,
    redirectUri: validated.data.redirectUri,
    codeChallenge: validated.data.codeChallenge,
    scopes: validated.data.scopes,
    state: validated.data.state,
    resource: validated.data.resource,
    folders,
    hasActiveOwnerSession,
    consentSessionToken,
  });

  setNoStoreHeaders(c);
  c.header("X-Frame-Options", "DENY");
  c.header("X-Content-Type-Options", "nosniff");
  c.header("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'");
  return c.html(html, 200);
});

oauthRoutes.post("/authorize", async (c) => {
  const parsedBody = await parseRequestParams(c);
  if (!parsedBody.ok) {
    return oauthError(c, 400, "invalid_request", "Malformed authorization request body");
  }
  const { single, multi } = parsedBody.data;

  const validated = await validateAuthorizeInputs(c, {
    responseType: single.response_type,
    clientId: single.client_id,
    redirectUri: single.redirect_uri,
    codeChallenge: single.code_challenge,
    codeChallengeMethod: single.code_challenge_method,
    scopesFromArray: multi.scopes,
    scopeString: single.scope,
    consentFormFlag: single.consent_form,
    state: single.state,
    resource: single.resource,
  });

  if (!validated.ok) {
    return validated.response;
  }

  const now = Date.now();
  const consentSession = single.consent_session?.trim();

  if (single.decision === "deny") {
    if (consentSession) {
      const consentHash = await sha256Hex(consentSession);
      await c.env.DB.prepare(
        "UPDATE oauth_consent_sessions SET used_at = COALESCE(used_at, ?) WHERE token_hash = ?",
      )
        .bind(now, consentHash)
        .run();
    }
    const denyTarget = new URL(validated.data.redirectUri);
    denyTarget.searchParams.set("error", "access_denied");
    if (validated.data.state !== undefined) {
      denyTarget.searchParams.set("state", validated.data.state);
    }
    setNoStoreHeaders(c);
    return c.redirect(denyTarget.toString(), 302);
  }

  const folderScopeParsed = parseFolderScopeValues(multi.folder_scope ?? []);
  if (!folderScopeParsed.ok) {
    return oauthError(c, 400, "invalid_request", "Invalid folder_scope");
  }
  if (folderScopeParsed.folderScope !== null && folderScopeParsed.folderScope.length > 0) {
    for (let i = 0; i < folderScopeParsed.folderScope.length; i += 80) {
      const chunk = folderScopeParsed.folderScope.slice(i, i + 80);
      const placeholders = chunk.map(() => "?").join(", ");
      const vaultRow = await c.env.DB.prepare(
        `SELECT id FROM folders WHERE is_vault = 1 AND id IN (${placeholders}) LIMIT 1`,
      )
        .bind(...chunk)
        .first<{ id: string }>();
      if (vaultRow) {
        return oauthError(c, 400, "invalid_request", "Vault folders cannot be granted via OAuth");
      }
    }
  }

  const bearerHeader =
    c.req.header("Authorization") ??
    (single.session_token ? `Bearer ${single.session_token}` : undefined);
  if (bearerHeader) {
    const auth = await authenticateBearerToken(c.env.DB, bearerHeader);
    if (!auth) {
      return oauthError(c, 401, "access_denied", "Invalid or expired owner session");
    }
    if (!isResourceAllowed(auth.resource, c.req.url)) {
      return oauthError(c, 403, "access_denied", "Token resource audience does not permit authorization");
    }
    if (!hasScope(auth, "owner")) {
      return oauthError(c, 403, "access_denied", "Owner scope required to authorize OAuth clients");
    }
    if (consentSession) {
      const consentHash = await sha256Hex(consentSession);
      await c.env.DB.prepare(
        "UPDATE oauth_consent_sessions SET used_at = COALESCE(used_at, ?) WHERE token_hash = ? AND owner_token_id = ?",
      )
        .bind(now, consentHash, auth.tokenId)
        .run();
    }
  } else if (consentSession) {
    const consentHash = await sha256Hex(consentSession);
    const consumedConsent = await c.env.DB.prepare(
      "UPDATE oauth_consent_sessions SET used_at = ? WHERE token_hash = ? AND used_at IS NULL AND expires_at > ? RETURNING token_hash, owner_token_id, client_id, redirect_uri, scopes_json, code_challenge, resource, state, expires_at, used_at, created_at",
    )
      .bind(now, consentHash, now)
      .first<ConsentSessionRow>();

    if (!consumedConsent) {
      return oauthError(c, 401, "access_denied", "Invalid or expired consent session");
    }
    if (
      consumedConsent.client_id !== validated.data.client.clientId ||
      consumedConsent.redirect_uri !== validated.data.redirectUri ||
      consumedConsent.code_challenge !== validated.data.codeChallenge ||
      consumedConsent.resource !== validated.data.resource ||
      consumedConsent.state !== (validated.data.state ?? null)
    ) {
      return oauthError(c, 401, "access_denied", "Consent session does not match authorization request");
    }
    const allowedConsentScopes = parseStoredScopes(consumedConsent.scopes_json);
    if (
      !allowedConsentScopes ||
      validated.data.scopes.some((scope) => !allowedConsentScopes.includes(scope))
    ) {
      return oauthError(c, 400, "invalid_scope", "Requested scope exceeds consent session");
    }

    const ownerTokenRow = await c.env.DB.prepare(
      "SELECT id, scopes_json, folder_scope_json, resource, expires_at, revoked_at FROM auth_tokens WHERE id = ?",
    )
      .bind(consumedConsent.owner_token_id)
      .first<{
        id: string;
        scopes_json: string;
        folder_scope_json: string | null;
        resource: string | null;
        expires_at: number | null;
        revoked_at: number | null;
      }>();

    if (
      !ownerTokenRow ||
      ownerTokenRow.revoked_at !== null ||
      (ownerTokenRow.expires_at !== null && ownerTokenRow.expires_at <= now) ||
      ownerTokenRow.folder_scope_json !== null ||
      !isResourceAllowed(ownerTokenRow.resource, c.req.url)
    ) {
      return oauthError(c, 401, "access_denied", "Invalid or expired owner session");
    }
    let ownerHasScope = false;
    try {
      const parsedOwnerScopes: unknown = JSON.parse(ownerTokenRow.scopes_json);
      ownerHasScope = Array.isArray(parsedOwnerScopes) && parsedOwnerScopes.includes("owner");
    } catch {
      ownerHasScope = false;
    }
    if (!ownerHasScope) {
      return oauthError(c, 403, "access_denied", "Owner scope required to authorize OAuth clients");
    }
  } else {
    const rateLimitKeys = getPasswordLoginRateLimitKeys(c.req.raw.headers);
    const rateLimit = await checkRateLimit(c.env.DB, rateLimitKeys);
    if (!rateLimit.allowed) {
      c.header("Retry-After", String(rateLimit.retryAfterSeconds));
      return oauthError(c, 429, "temporarily_unavailable", "Too many login attempts");
    }

    const username = single.username?.trim() ?? "";
    const password = single.password ?? "";
    const owner = await c.env.DB.prepare("SELECT username, password_hash FROM auth_owner WHERE id = 1").first<{
      username: string;
      password_hash: string;
    }>();

    const [usernameOk, passwordOk] = await Promise.all([
      constantTimeEqualStrings(username, owner?.username ?? ""),
      verifyPasswordConstantTime(password, owner?.password_hash ?? null),
    ]);

    if (!owner || username.length === 0 || password.length === 0 || !usernameOk || !passwordOk) {
      await recordRateLimitFailure(c.env.DB, rateLimitKeys);
      return oauthError(c, 401, "access_denied", "Invalid owner credentials");
    }

    await clearRateLimits(c.env.DB, rateLimitKeys);
  }

  const rawCode = `ac_${toBase64Url(generateRandomBytes(32))}`;
  const codeHash = await sha256Hex(rawCode);
  const familyId = ulid();
  const issueNow = Date.now();
  const expiresAt = issueNow + AUTH_CODE_TTL_MS;

  await c.env.DB.batch([
    c.env.DB.prepare("DELETE FROM oauth_authorization_codes WHERE expires_at <= ?").bind(issueNow),
    c.env.DB.prepare(
      "INSERT INTO oauth_authorization_codes (code_hash, client_id, redirect_uri, scopes_json, folder_scope_json, code_challenge, code_challenge_method, resource, family_id, expires_at, used_at, revoked_at, created_at) VALUES (?, ?, ?, ?, ?, ?, 'S256', ?, ?, ?, NULL, NULL, ?)",
    ).bind(
      codeHash,
      validated.data.client.clientId,
      validated.data.redirectUri,
      JSON.stringify(validated.data.scopes),
      folderScopeParsed.folderScope === null ? null : JSON.stringify(folderScopeParsed.folderScope),
      validated.data.codeChallenge,
      validated.data.resource,
      familyId,
      expiresAt,
      issueNow,
    ),
  ]);

  const target = new URL(validated.data.redirectUri);
  target.searchParams.set("code", rawCode);
  if (validated.data.state !== undefined) {
    target.searchParams.set("state", validated.data.state);
  }
  setNoStoreHeaders(c);
  return c.redirect(target.toString(), 302);
});

oauthRoutes.post("/token", async (c) => {
  const parsedBody = await parseRequestParams(c);
  if (!parsedBody.ok) {
    return oauthError(c, 400, "invalid_request", "Malformed token request body");
  }
  const clientAuth = await authenticateOAuthClient(c, parsedBody.data);
  if (!clientAuth.ok) {
    return clientAuth.response;
  }

  const grantType = parsedBody.data.single.grant_type?.trim();
  if (grantType === "authorization_code") {
    return handleAuthorizationCodeGrant(c, clientAuth.client, parsedBody.data);
  }
  if (grantType === "refresh_token") {
    return handleRefreshTokenGrant(c, clientAuth.client, parsedBody.data);
  }

  return oauthError(c, 400, "unsupported_grant_type", "Supported grant_type values are authorization_code and refresh_token");
});

oauthRoutes.post("/revoke", async (c) => {
  const parsedBody = await parseRequestParams(c);
  if (!parsedBody.ok) {
    return oauthError(c, 400, "invalid_request", "Malformed revocation request body");
  }

  const token = parsedBody.data.single.token?.trim();
  if (!token) {
    return oauthError(c, 400, "invalid_request", "token is required");
  }

  const hasBasic = parseBasicClientCredentials(c.req.header("Authorization")).present;
  const hasBodyClient =
    (parsedBody.data.single.client_id !== undefined && parsedBody.data.single.client_id.length > 0) ||
    (parsedBody.data.single.client_secret !== undefined && parsedBody.data.single.client_secret.length > 0);

  let authenticatedClient: ParsedOAuthClient | null = null;
  if (hasBasic || hasBodyClient) {
    const clientAuth = await authenticateOAuthClient(c, parsedBody.data);
    if (!clientAuth.ok) {
      return clientAuth.response;
    }
    authenticatedClient = clientAuth.client;
  }

  const tokenHash = await sha256Hex(token);
  const now = Date.now();
  const hint = parsedBody.data.single.token_type_hint?.trim();

  const tryRevokeRefreshToken = async (): Promise<{ handled: boolean; errorResponse?: Response }> => {
    const row = await c.env.DB.prepare(
      "SELECT family_id, client_id FROM oauth_refresh_tokens WHERE token_hash = ?",
    )
      .bind(tokenHash)
      .first<{ family_id: string; client_id: string }>();
    if (!row) {
      return { handled: false };
    }
    if (authenticatedClient) {
      if (row.client_id !== authenticatedClient.clientId) {
        return { handled: true };
      }
    } else {
      const ownerClient = await resolveOAuthClient(c.env.DB, row.client_id);
      if (ownerClient && ownerClient.tokenEndpointAuthMethod !== "none") {
        return {
          handled: true,
          errorResponse: oauthError(c, 401, "invalid_client", "Client authentication required for confidential client token revocation"),
        };
      }
    }
    await revokeTokenFamily(c.env.DB, row.family_id, now);
    return { handled: true };
  };

  const tryRevokeAccessToken = async (): Promise<{ handled: boolean; errorResponse?: Response }> => {
    const tokenRow = await c.env.DB.prepare("SELECT id FROM auth_tokens WHERE token_hash = ?")
      .bind(tokenHash)
      .first<{ id: string }>();
    if (!tokenRow) {
      return { handled: false };
    }
    const linked = await c.env.DB.prepare(
      "SELECT client_id FROM oauth_refresh_tokens WHERE access_token_id = ? LIMIT 1",
    )
      .bind(tokenRow.id)
      .first<{ client_id: string }>();
    if (!linked) {
      return { handled: false };
    }
    if (authenticatedClient) {
      if (linked.client_id !== authenticatedClient.clientId) {
        return { handled: true };
      }
    } else {
      const ownerClient = await resolveOAuthClient(c.env.DB, linked.client_id);
      if (ownerClient && ownerClient.tokenEndpointAuthMethod !== "none") {
        return {
          handled: true,
          errorResponse: oauthError(c, 401, "invalid_client", "Client authentication required for confidential client token revocation"),
        };
      }
    }
    await c.env.DB.prepare("UPDATE auth_tokens SET revoked_at = COALESCE(revoked_at, ?) WHERE id = ?")
      .bind(now, tokenRow.id)
      .run();
    return { handled: true };
  };

  if (hint === "access_token") {
    const first = await tryRevokeAccessToken();
    if (first.errorResponse) {
      return first.errorResponse;
    }
    if (!first.handled) {
      const second = await tryRevokeRefreshToken();
      if (second.errorResponse) {
        return second.errorResponse;
      }
    }
  } else {
    const first = await tryRevokeRefreshToken();
    if (first.errorResponse) {
      return first.errorResponse;
    }
    if (!first.handled) {
      const second = await tryRevokeAccessToken();
      if (second.errorResponse) {
        return second.errorResponse;
      }
    }
  }

  setNoStoreHeaders(c);
  return c.json({ ok: true, revoked: true }, 200);
});
