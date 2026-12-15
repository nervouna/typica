import { decodeClientDataJSON } from "@simplewebauthn/server/helpers";
import { ulid } from "ulidx";

export const CHALLENGE_TTL_MS = 5 * 60 * 1000;
export const OWNER_WEBAUTHN_USER_ID = new TextEncoder().encode("typica-owner-1");

export type ChallengeFlow = "register" | "login";

export type ResolvedWebAuthnConfig = {
  rpId: string;
  rpName: string;
  allowedOrigins: string[];
};

export type ChallengeRecord = {
  id: string;
  challenge: string;
  flow: ChallengeFlow;
  rp_id: string;
  origin: string;
  expires_at: number;
  used_at: number | null;
  created_at: number;
};

export class WebAuthnConfigError extends Error {
  readonly status: 503;

  constructor(message: string) {
    super(message);
    this.status = 503;
  }
}

const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]"]);

function validateRpId(rawRpId: string): string {
  const rpId = rawRpId.trim();
  if (
    rpId.length === 0 ||
    rpId.includes("://") ||
    rpId.includes("/") ||
    rpId.includes("?") ||
    rpId.includes("#") ||
    rpId.includes(":") ||
    /\s/.test(rpId)
  ) {
    throw new WebAuthnConfigError("Invalid WEBAUTHN_RP_ID");
  }
  try {
    const parsed = new URL(`https://${rpId}`);
    if (parsed.hostname !== rpId) {
      throw new WebAuthnConfigError("Invalid WEBAUTHN_RP_ID");
    }
    return rpId;
  } catch {
    throw new WebAuthnConfigError("Invalid WEBAUTHN_RP_ID");
  }
}

function validateOriginEntry(origin: string, rpId: string): string {
  if (origin.startsWith("https://") || origin.startsWith("http://")) {
    let parsed: URL;
    try {
      parsed = new URL(origin);
    } catch {
      throw new WebAuthnConfigError("Invalid WEBAUTHN_ORIGIN");
    }
    if (parsed.origin !== origin) {
      throw new WebAuthnConfigError("Invalid WEBAUTHN_ORIGIN");
    }
    if (parsed.protocol === "http:" && !LOOPBACK_HOSTS.has(parsed.hostname)) {
      throw new WebAuthnConfigError("Non-loopback HTTP origin is not allowed for WebAuthn");
    }
    const hostMatchesRpId =
      parsed.hostname === rpId || parsed.hostname.endsWith(`.${rpId}`);
    if (!hostMatchesRpId) {
      throw new WebAuthnConfigError("WEBAUTHN_ORIGIN does not match WEBAUTHN_RP_ID");
    }
    return origin;
  }
  if (!/^[a-z][a-z0-9+.-]*:[^\s]+$/i.test(origin)) {
    throw new WebAuthnConfigError("Invalid WEBAUTHN_ORIGIN");
  }
  return origin;
}

export function resolveWebAuthnConfig(env: Cloudflare.Env): ResolvedWebAuthnConfig {
  const rawRpId = env.WEBAUTHN_RP_ID?.trim();
  const rawOrigins = env.WEBAUTHN_ORIGIN?.trim();
  if (!rawRpId || !rawOrigins) {
    throw new WebAuthnConfigError("WebAuthn is not configured");
  }
  const rpId = validateRpId(rawRpId);
  const originEntries = rawOrigins
    .split(",")
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
  if (originEntries.length === 0) {
    throw new WebAuthnConfigError("WebAuthn is not configured");
  }
  const allowedOrigins = Array.from(
    new Set(originEntries.map((entry) => validateOriginEntry(entry, rpId))),
  );
  const rpName = env.WEBAUTHN_RP_NAME?.trim() || "Typica";
  return {
    rpId,
    rpName,
    allowedOrigins,
  };
}

export function validateRequestOrigin(
  requestOriginHeader: string | undefined,
  allowedOrigins: string[],
): { ok: true; matchedOrigin: string | null } | { ok: false } {
  if (requestOriginHeader === undefined) {
    return { ok: true, matchedOrigin: null };
  }
  const trimmed = requestOriginHeader.trim();
  if (trimmed.length === 0 || !allowedOrigins.includes(trimmed)) {
    return { ok: false };
  }
  return { ok: true, matchedOrigin: trimmed };
}

export function extractChallengeFromClientData(clientDataJSON: string): string | null {
  try {
    const decoded = decodeClientDataJSON(clientDataJSON);
    if (typeof decoded.challenge !== "string" || decoded.challenge.length === 0) {
      return null;
    }
    return decoded.challenge;
  } catch {
    return null;
  }
}

export function parseStoredOriginList(raw: string): string[] {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      return parsed.filter((entry): entry is string => typeof entry === "string" && entry.length > 0);
    }
  } catch {
    return raw.length > 0 ? [raw] : [];
  }
  return [];
}

export async function createPasskeyChallenge(
  db: D1Database,
  params: {
    challenge: string;
    flow: ChallengeFlow;
    rpId: string;
    expectedOrigins: string[];
  },
): Promise<{ id: string; expiresAt: number }> {
  const id = ulid();
  const createdAt = Date.now();
  const expiresAt = createdAt + CHALLENGE_TTL_MS;

  await db.batch([
    db.prepare("DELETE FROM auth_challenges WHERE expires_at <= ?").bind(createdAt),
    db
      .prepare(
        "INSERT INTO auth_challenges (id, challenge, flow, rp_id, origin, expires_at, used_at, created_at) VALUES (?, ?, ?, ?, ?, ?, NULL, ?)",
      )
      .bind(
        id,
        params.challenge,
        params.flow,
        params.rpId,
        JSON.stringify(params.expectedOrigins),
        expiresAt,
        createdAt,
      ),
  ]);

  return { id, expiresAt };
}

export async function consumePasskeyChallenge(
  db: D1Database,
  params: {
    challengeId?: string;
    challenge: string;
    flow: ChallengeFlow;
  },
): Promise<ChallengeRecord | null> {
  const now = Date.now();
  if (params.challengeId) {
    return db
      .prepare(
        "UPDATE auth_challenges SET used_at = ? WHERE id = ? AND challenge = ? AND flow = ? AND used_at IS NULL AND expires_at > ? RETURNING id, challenge, flow, rp_id, origin, expires_at, used_at, created_at",
      )
      .bind(now, params.challengeId, params.challenge, params.flow, now)
      .first<ChallengeRecord>();
  }

  return db
    .prepare(
      "UPDATE auth_challenges SET used_at = ? WHERE challenge = ? AND flow = ? AND used_at IS NULL AND expires_at > ? RETURNING id, challenge, flow, rp_id, origin, expires_at, used_at, created_at",
    )
    .bind(now, params.challenge, params.flow, now)
    .first<ChallengeRecord>();
}
