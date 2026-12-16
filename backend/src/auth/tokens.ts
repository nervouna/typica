import { ulid } from "ulidx";
import { constantTimeEqualStrings, generateBearerToken, sha256Hex } from "./crypto";
import {
  TOKEN_SCOPES,
  TOKEN_TYPES,
  type AuthContext,
  type TokenScope,
  type TokenType,
} from "./types";

export const DEFAULT_SESSION_TTL_MS = 30 * 24 * 60 * 60 * 1000;

export type CreateTokenInput = {
  name: string;
  tokenType: TokenType;
  scopes: TokenScope[];
  folderScope: string[] | null;
  resource?: string | null;
  expiresAt: number | null;
};

export type CreatedTokenResult = {
  id: string;
  name: string;
  token: string;
  tokenType: TokenType;
  scopes: TokenScope[];
  folderScope: string[] | null;
  resource: string | null;
  expiresAt: number | null;
  createdAt: number;
};

export type PublicTokenRecord = {
  id: string;
  name: string;
  tokenType: TokenType;
  scopes: TokenScope[];
  folderScope: string[] | null;
  resource: string | null;
  expiresAt: number | null;
  lastUsedAt: number | null;
  revokedAt: number | null;
  createdAt: number;
};

type TokenRow = {
  id: string;
  name: string;
  token_hash: string;
  token_type: string;
  scopes_json: string;
  folder_scope_json: string | null;
  resource: string | null;
  expires_at: number | null;
  last_used_at: number | null;
  revoked_at: number | null;
  created_at: number;
};

const VALID_SCOPE_SET = new Set<string>(TOKEN_SCOPES);
const VALID_TYPE_SET = new Set<string>(TOKEN_TYPES);

function parseScopesJson(raw: string): TokenScope[] | null {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed) || parsed.length === 0) {
      return null;
    }
    const scopes: TokenScope[] = [];
    for (const entry of parsed) {
      if (typeof entry !== "string" || !VALID_SCOPE_SET.has(entry)) {
        return null;
      }
      scopes.push(entry as TokenScope);
    }
    return Array.from(new Set(scopes));
  } catch {
    return null;
  }
}

function parseFolderScopeJson(raw: string | null): string[] | null | undefined {
  if (raw === null) {
    return null;
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return undefined;
    }
    const folders: string[] = [];
    for (const entry of parsed) {
      if (typeof entry !== "string" || entry.length === 0) {
        return undefined;
      }
      folders.push(entry);
    }
    return Array.from(new Set(folders));
  } catch {
    return undefined;
  }
}

function buildActor(tokenType: TokenType, tokenName: string): string {
  if (tokenType === "session") {
    return "owner";
  }
  if (tokenType === "mcp") {
    return `mcp:${tokenName}`;
  }
  return `api:${tokenName}`;
}

export function extractBearerToken(authorizationHeader: string | undefined): string | null {
  if (!authorizationHeader) {
    return null;
  }
  const match = /^Bearer\s+(\S+)$/i.exec(authorizationHeader.trim());
  if (!match || match[1].length === 0) {
    return null;
  }
  return match[1];
}

export async function createToken(
  db: D1Database,
  input: CreateTokenInput,
): Promise<CreatedTokenResult> {
  const uniqueScopes = Array.from(new Set(input.scopes));
  if (uniqueScopes.length === 0) {
    throw new Error("At least one scope is required");
  }
  const folderScope =
    input.folderScope === null ? null : Array.from(new Set(input.folderScope));
  if (uniqueScopes.includes("owner") && folderScope !== null) {
    throw new Error("Owner scope cannot be combined with folder_scope");
  }

  const id = ulid();
  const rawToken = generateBearerToken();
  const tokenHash = await sha256Hex(rawToken);
  const createdAt = Date.now();
  const resource = input.resource ?? null;

  await db
    .prepare(
      "INSERT INTO auth_tokens (id, name, token_hash, token_type, scopes_json, folder_scope_json, resource, expires_at, last_used_at, revoked_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?)",
    )
    .bind(
      id,
      input.name,
      tokenHash,
      input.tokenType,
      JSON.stringify(uniqueScopes),
      folderScope === null ? null : JSON.stringify(folderScope),
      resource,
      input.expiresAt,
      createdAt,
    )
    .run();

  return {
    id,
    name: input.name,
    token: rawToken,
    tokenType: input.tokenType,
    scopes: uniqueScopes,
    folderScope,
    resource,
    expiresAt: input.expiresAt,
    createdAt,
  };
}

export async function issueSessionToken(
  db: D1Database,
  name: string,
  ttlMs: number = DEFAULT_SESSION_TTL_MS,
): Promise<CreatedTokenResult> {
  return createToken(db, {
    name,
    tokenType: "session",
    scopes: [...TOKEN_SCOPES],
    folderScope: null,
    expiresAt: Date.now() + ttlMs,
  });
}

export async function authenticateBearerToken(
  db: D1Database,
  authorizationHeader: string | undefined,
): Promise<AuthContext | null> {
  const rawToken = extractBearerToken(authorizationHeader);
  if (!rawToken) {
    return null;
  }
  const tokenHash = await sha256Hex(rawToken);
  const row = await db
    .prepare(
      "SELECT id, name, token_hash, token_type, scopes_json, folder_scope_json, resource, expires_at, revoked_at FROM auth_tokens WHERE token_hash = ?",
    )
    .bind(tokenHash)
    .first<Omit<TokenRow, "last_used_at" | "created_at">>();

  if (!row) {
    return null;
  }
  const hashMatches = await constantTimeEqualStrings(row.token_hash, tokenHash);
  if (!hashMatches) {
    return null;
  }

  const now = Date.now();
  if (row.revoked_at !== null) {
    return null;
  }
  if (row.expires_at !== null && row.expires_at <= now) {
    return null;
  }
  if (!VALID_TYPE_SET.has(row.token_type)) {
    return null;
  }
  const scopes = parseScopesJson(row.scopes_json);
  const folderScope = parseFolderScopeJson(row.folder_scope_json);
  if (!scopes || folderScope === undefined) {
    return null;
  }

  const updated = await db
    .prepare(
      "UPDATE auth_tokens SET last_used_at = ? WHERE id = ? AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?) RETURNING id",
    )
    .bind(now, row.id, now)
    .first<{ id: string }>();

  if (!updated) {
    return null;
  }

  const tokenType = row.token_type as TokenType;
  return {
    tokenId: row.id,
    tokenName: row.name,
    tokenType,
    scopes,
    folderScope,
    resource: row.resource ?? null,
    actor: buildActor(tokenType, row.name),
  };
}

export async function listTokens(db: D1Database): Promise<PublicTokenRecord[]> {
  const result = await db
    .prepare(
      "SELECT id, name, token_type, scopes_json, folder_scope_json, resource, expires_at, last_used_at, revoked_at, created_at FROM auth_tokens ORDER BY created_at DESC",
    )
    .all<Omit<TokenRow, "token_hash">>();

  const out: PublicTokenRecord[] = [];
  for (const row of result.results) {
    const scopes = parseScopesJson(row.scopes_json);
    const folderScope = parseFolderScopeJson(row.folder_scope_json);
    if (!scopes || folderScope === undefined || !VALID_TYPE_SET.has(row.token_type)) {
      continue;
    }
    out.push({
      id: row.id,
      name: row.name,
      tokenType: row.token_type as TokenType,
      scopes,
      folderScope,
      resource: row.resource ?? null,
      expiresAt: row.expires_at,
      lastUsedAt: row.last_used_at,
      revokedAt: row.revoked_at,
      createdAt: row.created_at,
    });
  }
  return out;
}

export async function revokeToken(
  db: D1Database,
  tokenId: string,
): Promise<{ found: boolean; revokedAt: number | null }> {
  const now = Date.now();
  const batchResults = await db.batch([
    db
      .prepare("UPDATE auth_tokens SET revoked_at = COALESCE(revoked_at, ?) WHERE id = ?")
      .bind(now, tokenId),
    db
      .prepare(
        "UPDATE auth_tokens SET revoked_at = COALESCE(revoked_at, ?) WHERE id IN (SELECT sibling.access_token_id FROM oauth_refresh_tokens target JOIN oauth_refresh_tokens sibling ON sibling.family_id = target.family_id WHERE target.access_token_id = ? AND sibling.access_token_id IS NOT NULL)",
      )
      .bind(now, tokenId),
    db
      .prepare(
        "UPDATE oauth_refresh_tokens SET revoked_at = COALESCE(revoked_at, ?) WHERE family_id IN (SELECT family_id FROM oauth_refresh_tokens WHERE access_token_id = ?)",
      )
      .bind(now, tokenId),
    db.prepare("SELECT revoked_at FROM auth_tokens WHERE id = ?").bind(tokenId),
  ]);

  const row = batchResults[3].results[0] as { revoked_at: number | null } | undefined;
  if (!row) {
    return { found: false, revokedAt: null };
  }
  return { found: true, revokedAt: row.revoked_at };
}
