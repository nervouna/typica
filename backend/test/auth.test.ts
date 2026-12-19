import { applyD1Migrations, createExecutionContext, waitOnExecutionContext, type D1Migration } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { Hono } from "hono";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import worker, { app } from "../src/index";
import {
  DEFAULT_PASSWORD_LOGIN_RATE_LIMIT,
  GLOBAL_PASSWORD_LOGIN_BUCKET,
  checkRateLimit,
  constantTimeEqualBytes,
  constantTimeEqualStrings,
  extractClientIp,
  getPasswordLoginRateLimitKeys,
  hashPassword,
  hasScope,
  isFolderAllowed,
  recordRateLimitFailure,
  requireAuth,
  requireFolderAccess,
  requireScopes,
  sha256Hex,
  verifyPassword,
  type AppEnv,
} from "../src/auth/index";

interface TestEnv extends Cloudflare.Env {
  TEST_MIGRATIONS: D1Migration[];
}

const testEnv = env as TestEnv;
const TEST_BOOTSTRAP_SECRET = testEnv.BOOTSTRAP_SECRET ?? "test-bootstrap-secret-1234";

function toBase64Url(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function fromBase64Url(input: string): Uint8Array<ArrayBuffer> {
  const normalized = input.replace(/-/g, "+").replace(/_/g, "/");
  const padding = normalized.length % 4 === 0 ? "" : "=".repeat(4 - (normalized.length % 4));
  const binary = atob(normalized + padding);
  const buffer = new ArrayBuffer(binary.length);
  const bytes = new Uint8Array(buffer);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function concatBytes(...chunks: Uint8Array[]): Uint8Array<ArrayBuffer> {
  const total = chunks.reduce((sum, c) => sum + c.length, 0);
  const buffer = new ArrayBuffer(total);
  const out = new Uint8Array(buffer);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.length;
  }
  return out;
}

function encodeCborLength(majorType: number, len: number): Uint8Array {
  const prefix = majorType << 5;
  if (len < 24) {
    return new Uint8Array([prefix | len]);
  }
  if (len < 256) {
    return new Uint8Array([prefix | 24, len]);
  }
  return new Uint8Array([prefix | 25, (len >> 8) & 0xff, len & 0xff]);
}

function encodeCborBytes(data: Uint8Array): Uint8Array {
  return concatBytes(encodeCborLength(2, data.length), data);
}

function encodeCborText(text: string): Uint8Array {
  const bytes = new TextEncoder().encode(text);
  return concatBytes(encodeCborLength(3, bytes.length), bytes);
}

function encodeCoseEc2P256PublicKey(x: Uint8Array, y: Uint8Array): Uint8Array {
  return concatBytes(
    new Uint8Array([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21]),
    encodeCborBytes(x),
    new Uint8Array([0x22]),
    encodeCborBytes(y),
  );
}

function encodeNoneAttestationObject(authData: Uint8Array): Uint8Array {
  return concatBytes(
    new Uint8Array([0xa3]),
    encodeCborText("fmt"),
    encodeCborText("none"),
    encodeCborText("attStmt"),
    new Uint8Array([0xa0]),
    encodeCborText("authData"),
    encodeCborBytes(authData),
  );
}

function rawEcdsaSignatureToDer(rawSignature: Uint8Array): Uint8Array {
  const encodeInteger = (part: Uint8Array): Uint8Array => {
    let start = 0;
    while (start < part.length - 1 && part[start] === 0) {
      start += 1;
    }
    let slice = part.slice(start);
    if (slice[0] & 0x80) {
      slice = concatBytes(new Uint8Array([0x00]), slice);
    }
    return concatBytes(new Uint8Array([0x02, slice.length]), slice);
  };
  const r = encodeInteger(rawSignature.slice(0, 32));
  const s = encodeInteger(rawSignature.slice(32, 64));
  return concatBytes(new Uint8Array([0x30, r.length + s.length]), r, s);
}

async function createVirtualPasskey() {
  const keyPair = (await crypto.subtle.generateKey(
    { name: "ECDSA", namedCurve: "P-256" },
    true,
    ["sign", "verify"],
  )) as CryptoKeyPair;
  const jwk = (await crypto.subtle.exportKey("jwk", keyPair.publicKey)) as JsonWebKey;
  if (!jwk.x || !jwk.y) {
    throw new Error("Missing ECDSA coordinates");
  }
  const x = fromBase64Url(jwk.x);
  const y = fromBase64Url(jwk.y);
  const cosePublicKey = encodeCoseEc2P256PublicKey(x, y);
  const credentialIdRaw = crypto.getRandomValues(new Uint8Array(16));
  const credentialId = toBase64Url(credentialIdRaw);

  return {
    credentialId,
    async buildRegistrationResponse(options: {
      challenge: string;
      origin: string;
      rpId: string;
      signCount?: number;
      uv?: boolean;
    }) {
      const clientDataJsonBytes = new TextEncoder().encode(
        JSON.stringify({
          type: "webauthn.create",
          challenge: options.challenge,
          origin: options.origin,
          crossOrigin: false,
        }),
      );
      const rpIdHash = new Uint8Array(
        await crypto.subtle.digest("SHA-256", new TextEncoder().encode(options.rpId)),
      );
      const flags = 0x01 | (options.uv === false ? 0 : 0x04) | 0x40;
      const signCount = options.signCount ?? 0;
      const counterBuf = new Uint8Array(4);
      new DataView(counterBuf.buffer).setUint32(0, signCount, false);
      const aaguid = new Uint8Array(16);
      const credIdLenBuf = new Uint8Array(2);
      new DataView(credIdLenBuf.buffer).setUint16(0, credentialIdRaw.length, false);
      const authData = concatBytes(
        rpIdHash,
        new Uint8Array([flags]),
        counterBuf,
        aaguid,
        credIdLenBuf,
        credentialIdRaw,
        cosePublicKey,
      );
      const attestationObject = encodeNoneAttestationObject(authData);
      return {
        id: credentialId,
        rawId: credentialId,
        type: "public-key" as const,
        clientExtensionResults: {},
        response: {
          clientDataJSON: toBase64Url(clientDataJsonBytes),
          attestationObject: toBase64Url(attestationObject),
          transports: ["internal"],
        },
      };
    },
    async buildAuthenticationResponse(options: {
      challenge: string;
      origin: string;
      rpId: string;
      signCount: number;
      uv?: boolean;
    }) {
      const clientDataJsonBytes = new TextEncoder().encode(
        JSON.stringify({
          type: "webauthn.get",
          challenge: options.challenge,
          origin: options.origin,
          crossOrigin: false,
        }),
      );
      const rpIdHash = new Uint8Array(
        await crypto.subtle.digest("SHA-256", new TextEncoder().encode(options.rpId)),
      );
      const flags = 0x01 | (options.uv === false ? 0 : 0x04);
      const counterBuf = new Uint8Array(4);
      new DataView(counterBuf.buffer).setUint32(0, options.signCount, false);
      const authData = concatBytes(rpIdHash, new Uint8Array([flags]), counterBuf);
      const clientDataHash = new Uint8Array(
        await crypto.subtle.digest("SHA-256", clientDataJsonBytes),
      );
      const signedPayload = concatBytes(authData, clientDataHash);
      const rawSig = new Uint8Array(
        await crypto.subtle.sign(
          { name: "ECDSA", hash: "SHA-256" },
          keyPair.privateKey,
          signedPayload,
        ),
      );
      const derSig = rawEcdsaSignatureToDer(rawSig);
      return {
        id: credentialId,
        rawId: credentialId,
        type: "public-key" as const,
        clientExtensionResults: {},
        response: {
          clientDataJSON: toBase64Url(clientDataJsonBytes),
          authenticatorData: toBase64Url(authData),
          signature: toBase64Url(derSig),
        },
      };
    },
  };
}

async function resetAuthTables() {
  await testEnv.DB.batch([
    testEnv.DB.prepare("DELETE FROM auth_rate_limits"),
    testEnv.DB.prepare("DELETE FROM auth_challenges"),
    testEnv.DB.prepare("DELETE FROM auth_passkeys"),
    testEnv.DB.prepare("DELETE FROM auth_tokens"),
    testEnv.DB.prepare("DELETE FROM auth_owner"),
  ]);
}

async function setupOwnerAndGetToken(): Promise<string> {
  const response = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Bootstrap-Secret": TEST_BOOTSTRAP_SECRET,
    },
    body: JSON.stringify({
      username: "nervouna",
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
  await resetAuthTables();
});

describe("Auth D1 migrations", () => {
  it("creates auth_challenges table, expiry index, and auth_rate_limits table", async () => {
    const schemaRows = await testEnv.DB.prepare(
      "SELECT name, type FROM sqlite_master WHERE name IN ('auth_challenges', 'idx_auth_challenges_expires', 'auth_rate_limits')",
    ).all<{ name: string; type: string }>();

    expect(schemaRows.results).toEqual(
      expect.arrayContaining([
        { name: "auth_challenges", type: "table" },
        { name: "idx_auth_challenges_expires", type: "index" },
        { name: "auth_rate_limits", type: "table" },
      ]),
    );
  });
});

describe("Auth crypto primitives", () => {
  it("hashes and verifies passwords with unique random salts and PBKDF2-SHA256", async () => {
    const hashA = await hashPassword("correct-horse-battery-staple");
    const hashB = await hashPassword("correct-horse-battery-staple");

    expect(hashA).toMatch(/^\$pbkdf2-sha256\$i=100000\$[A-Za-z0-9_-]+\$[A-Za-z0-9_-]+$/);
    expect(hashB).not.toBe(hashA);
    expect(await verifyPassword("correct-horse-battery-staple", hashA)).toBe(true);
    expect(await verifyPassword("correct-horse-battery-staple", hashB)).toBe(true);
    expect(await verifyPassword("wrong-password", hashA)).toBe(false);
    expect(await verifyPassword("correct-horse-battery-staple", "malformed")).toBe(false);
  });

  it("computes SHA-256 hex digests and performs constant-time comparisons", async () => {
    const digest = await sha256Hex("typ_test_token");
    expect(digest).toMatch(/^[0-9a-f]{64}$/);
    expect(await sha256Hex("typ_test_token")).toBe(digest);
    expect(await sha256Hex("typ_other_token")).not.toBe(digest);

    expect(constantTimeEqualBytes(new Uint8Array([1, 2, 3]), new Uint8Array([1, 2, 3]))).toBe(true);
    expect(constantTimeEqualBytes(new Uint8Array([1, 2, 3]), new Uint8Array([1, 2, 4]))).toBe(false);
    expect(constantTimeEqualBytes(new Uint8Array([1, 2]), new Uint8Array([1, 2, 3]))).toBe(false);

    expect(await constantTimeEqualStrings("alpha-secret", "alpha-secret")).toBe(true);
    expect(await constantTimeEqualStrings("alpha-secret", "alpha-secrex")).toBe(false);
    expect(await constantTimeEqualStrings("short", "much-longer-string")).toBe(false);
  });
});

describe("Owner bootstrap, password login, and logout", () => {
  it("fails closed with 503 when BOOTSTRAP_SECRET is missing or too short", async () => {
    for (const badSecret of [undefined, "", "   ", "too-short"]) {
      const ctx = createExecutionContext();
      const res = await worker.fetch(
        new Request("http://localhost:8787/v1/auth/setup", {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-Bootstrap-Secret": "any-caller-secret-1234",
          },
          body: JSON.stringify({
            username: "nervouna",
            password: "correct-horse-battery-staple",
          }),
        }),
        { ...testEnv, BOOTSTRAP_SECRET: badSecret },
        ctx,
      );
      await waitOnExecutionContext(ctx);
      expect(res.status).toBe(503);
      expect(await res.json()).toEqual({
        error: "Setup disabled: BOOTSTRAP_SECRET not configured",
      });
    }

    const owners = await testEnv.DB.prepare("SELECT COUNT(*) AS cnt FROM auth_owner").first<{
      cnt: number;
    }>();
    expect(owners?.cnt).toBe(0);
  });

  it("rejects missing or invalid bootstrap secret with 403 before owner check", async () => {
    const missingSecret = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
      }),
    });
    expect(missingSecret.status).toBe(403);
    expect(await missingSecret.json()).toEqual({ error: "Invalid bootstrap secret" });

    const wrongHeaderSecret = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Bootstrap-Secret": "wrong-bootstrap-secret-9999",
      },
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
      }),
    });
    expect(wrongHeaderSecret.status).toBe(403);

    const wrongBodySecret = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
        bootstrap_secret: "wrong-bootstrap-secret-9999",
      }),
    });
    expect(wrongBodySecret.status).toBe(403);

    const bodySecretSetup = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
        bootstrap_secret: TEST_BOOTSTRAP_SECRET,
      }),
    });
    expect(bodySecretSetup.status).toBe(201);

    const wrongSecretAfterSetup = await exports.default.fetch(
      "http://localhost:8787/v1/auth/setup",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Bootstrap-Secret": "wrong-bootstrap-secret-9999",
        },
        body: JSON.stringify({
          username: "attacker",
          password: "another-password-123",
        }),
      },
    );
    expect(wrongSecretAfterSetup.status).toBe(403);
  });

  it("allows single-owner setup once and locks subsequent attempts", async () => {
    const first = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Bootstrap-Secret": TEST_BOOTSTRAP_SECRET,
      },
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
      }),
    });
    expect(first.status).toBe(201);
    const firstBody = await first.json<{
      owner: { username: string };
      token: string;
      token_type: string;
      scopes: string[];
    }>();
    expect(firstBody.owner.username).toBe("nervouna");
    expect(firstBody.token).toMatch(/^typ_/);
    expect(firstBody.token_type).toBe("session");
    expect(firstBody.scopes).toContain("owner");

    const storedToken = await testEnv.DB.prepare(
      "SELECT token_hash FROM auth_tokens WHERE token_hash = ?",
    )
      .bind(await sha256Hex(firstBody.token))
      .first<{ token_hash: string }>();
    expect(storedToken?.token_hash).toBe(await sha256Hex(firstBody.token));

    const second = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Bootstrap-Secret": TEST_BOOTSTRAP_SECRET,
      },
      body: JSON.stringify({
        username: "attacker",
        password: "another-password-123",
      }),
    });
    expect(second.status).toBe(409);
  });

  it("prevents concurrent setup race from creating multiple sessions", async () => {
    const [resA, resB] = await Promise.all([
      exports.default.fetch("http://localhost:8787/v1/auth/setup", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Bootstrap-Secret": TEST_BOOTSTRAP_SECRET,
        },
        body: JSON.stringify({
          username: "owner-a",
          password: "password-one-1234",
        }),
      }),
      exports.default.fetch("http://localhost:8787/v1/auth/setup", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Bootstrap-Secret": TEST_BOOTSTRAP_SECRET,
        },
        body: JSON.stringify({
          username: "owner-b",
          password: "password-two-1234",
        }),
      }),
    ]);

    const statuses = [resA.status, resB.status].sort();
    expect(statuses).toEqual([201, 409]);

    const owners = await testEnv.DB.prepare("SELECT COUNT(*) AS cnt FROM auth_owner").first<{
      cnt: number;
    }>();
    const tokens = await testEnv.DB.prepare("SELECT COUNT(*) AS cnt FROM auth_tokens").first<{
      cnt: number;
    }>();
    expect(owners?.cnt).toBe(1);
    expect(tokens?.cnt).toBe(1);
  });

  it("authenticates owner password login and revokes session on logout", async () => {
    const setupRes = await exports.default.fetch("http://localhost:8787/v1/auth/setup", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Bootstrap-Secret": TEST_BOOTSTRAP_SECRET,
      },
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
      }),
    });
    expect(setupRes.status).toBe(201);

    const badUser = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "wrong",
        password: "correct-horse-battery-staple",
      }),
    });
    expect(badUser.status).toBe(401);

    const badPass = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "nervouna",
        password: "wrong-password-attempt",
      }),
    });
    expect(badPass.status).toBe(401);

    const loginRes = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
        device_name: "MacBook Pro",
      }),
    });
    expect(loginRes.status).toBe(200);
    const loginBody = await loginRes.json<{ token: string; token_type: string; scopes: string[] }>();
    expect(loginBody.token).toMatch(/^typ_/);
    expect(loginBody.token_type).toBe("session");
    expect(loginBody.scopes).toContain("owner");

    const listBeforeLogout = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${loginBody.token}` },
    });
    expect(listBeforeLogout.status).toBe(200);

    const logoutRes = await exports.default.fetch("http://localhost:8787/v1/auth/logout", {
      method: "POST",
      headers: { Authorization: `Bearer ${loginBody.token}` },
    });
    expect(logoutRes.status).toBe(200);

    const listAfterLogout = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${loginBody.token}` },
    });
    expect(listAfterLogout.status).toBe(401);
  });

  it("enforces durable D1 password login rate limiting, reset on success, cooldown, and window expiry", async () => {
    await setupOwnerAndGetToken();

    const ipHeaders = {
      "Content-Type": "application/json",
      "CF-Connecting-IP": "203.0.113.10",
    };

    for (let attempt = 1; attempt <= DEFAULT_PASSWORD_LOGIN_RATE_LIMIT.maxFailures; attempt += 1) {
      const res = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
        method: "POST",
        headers: ipHeaders,
        body: JSON.stringify({
          username: "nervouna",
          password: `wrong-password-${attempt}`,
        }),
      });
      expect(res.status).toBe(401);
    }

    const lockedValidRes = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
      }),
    });
    expect(lockedValidRes.status).toBe(429);
    const retryAfter = Number(lockedValidRes.headers.get("Retry-After"));
    expect(Number.isInteger(retryAfter)).toBe(true);
    expect(retryAfter).toBeGreaterThanOrEqual(1);
    expect(retryAfter).toBeLessThanOrEqual(60);
    const lockedBody = await lockedValidRes.json<{ error: string; retry_after_seconds: number }>();
    expect(lockedBody.error).toBe("Too many login attempts");
    expect(lockedBody.retry_after_seconds).toBe(retryAfter);

    const otherIpLockedRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/login/password",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Forwarded-For": "198.51.100.42, 10.0.0.1",
        },
        body: JSON.stringify({
          username: "nervouna",
          password: "correct-horse-battery-staple",
        }),
      },
    );
    expect(otherIpLockedRes.status).toBe(429);

    const pastCooldown = Date.now() - 1000;
    await testEnv.DB.prepare("UPDATE auth_rate_limits SET locked_until = ?").bind(pastCooldown).run();

    const failAfterCooldown = await exports.default.fetch(
      "http://localhost:8787/v1/auth/login/password",
      {
        method: "POST",
        headers: ipHeaders,
        body: JSON.stringify({
          username: "nervouna",
          password: "still-wrong-password",
        }),
      },
    );
    expect(failAfterCooldown.status).toBe(401);

    const backoffRow = await testEnv.DB.prepare(
      "SELECT failures, locked_until, updated_at FROM auth_rate_limits WHERE key = ?",
    )
      .bind("ip:203.0.113.10")
      .first<{ failures: number; locked_until: number | null; updated_at: number }>();
    expect(backoffRow?.failures).toBe(DEFAULT_PASSWORD_LOGIN_RATE_LIMIT.maxFailures + 1);
    expect(backoffRow?.locked_until).not.toBeNull();
    expect((backoffRow?.locked_until ?? 0) - (backoffRow?.updated_at ?? 0)).toBe(120_000);

    const relockedRes = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
      }),
    });
    expect(relockedRes.status).toBe(429);
    const doubledRetryAfter = Number(relockedRes.headers.get("Retry-After"));
    expect(doubledRetryAfter).toBeGreaterThan(60);
    expect(doubledRetryAfter).toBeLessThanOrEqual(120);

    const expiredWindowStart = Date.now() - DEFAULT_PASSWORD_LOGIN_RATE_LIMIT.windowMs - 5000;
    await testEnv.DB.prepare(
      "UPDATE auth_rate_limits SET window_started_at = ?, locked_until = ?",
    )
      .bind(expiredWindowStart, Date.now() - 1000)
      .run();

    const failAfterWindowExpiry = await exports.default.fetch(
      "http://localhost:8787/v1/auth/login/password",
      {
        method: "POST",
        headers: ipHeaders,
        body: JSON.stringify({
          username: "nervouna",
          password: "wrong-after-window",
        }),
      },
    );
    expect(failAfterWindowExpiry.status).toBe(401);

    const resetRow = await testEnv.DB.prepare(
      "SELECT failures, locked_until FROM auth_rate_limits WHERE key = ?",
    )
      .bind("ip:203.0.113.10")
      .first<{ failures: number; locked_until: number | null }>();
    expect(resetRow).toEqual({ failures: 1, locked_until: null });

    const successAfterFailures = await exports.default.fetch(
      "http://localhost:8787/v1/auth/login/password",
      {
        method: "POST",
        headers: ipHeaders,
        body: JSON.stringify({
          username: "nervouna",
          password: "correct-horse-battery-staple",
        }),
      },
    );
    expect(successAfterFailures.status).toBe(200);

    const clearedRows = await testEnv.DB.prepare(
      "SELECT key FROM auth_rate_limits WHERE key IN (?, ?)",
    )
      .bind("ip:203.0.113.10", GLOBAL_PASSWORD_LOGIN_BUCKET)
      .all<{ key: string }>();
    expect(clearedRows.results).toEqual([]);

    const postResetFail = await exports.default.fetch(
      "http://localhost:8787/v1/auth/login/password",
      {
        method: "POST",
        headers: ipHeaders,
        body: JSON.stringify({
          username: "nervouna",
          password: "wrong-again",
        }),
      },
    );
    expect(postResetFail.status).toBe(401);
  });

  it("extracts client IPs and enforces configurable rate-limit windows", async () => {
    expect(extractClientIp(new Headers({ "CF-Connecting-IP": "192.0.2.5", "X-Forwarded-For": "198.51.100.9" }))).toBe("192.0.2.5");
    expect(extractClientIp(new Headers({ "X-Forwarded-For": "198.51.100.9, 10.0.0.2" }))).toBe("198.51.100.9");
    expect(extractClientIp(new Headers())).toBe("unknown");

    const keys = getPasswordLoginRateLimitKeys(new Headers({ "X-Forwarded-For": "198.51.100.9" }));
    expect(keys).toEqual(["ip:198.51.100.9", GLOBAL_PASSWORD_LOGIN_BUCKET]);

    const config = { maxFailures: 2, windowMs: 10_000, baseBackoffMs: 5_000, maxBackoffMs: 20_000 };
    const t0 = 1_000_000;
    await recordRateLimitFailure(testEnv.DB, keys, config, t0);
    expect(await checkRateLimit(testEnv.DB, keys, t0 + 100)).toEqual({ allowed: true });

    await recordRateLimitFailure(testEnv.DB, keys, config, t0 + 500);
    expect(await checkRateLimit(testEnv.DB, keys, t0 + 1000)).toEqual({
      allowed: false,
      retryAfterSeconds: 5,
      lockedUntil: t0 + 5500,
    });

    await recordRateLimitFailure(testEnv.DB, keys, config, t0 + 10_500);
    expect(await checkRateLimit(testEnv.DB, keys, t0 + 10_600)).toEqual({ allowed: true });
  });
});

describe("Scoped tokens and folder allowlist middleware", () => {
  it("manages PAT and MCP tokens, hides token hashes, and revokes tokens", async () => {
    const ownerToken = await setupOwnerAndGetToken();

    const unauth = await exports.default.fetch("http://localhost:8787/v1/auth/tokens");
    expect(unauth.status).toBe(401);
    expect(unauth.headers.get("WWW-Authenticate")).toBe("Bearer");

    const badOwnerWithFolder = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        name: "Invalid Owner Token",
        token_type: "pat",
        scopes: ["owner"],
        folder_scope: ["folder-inbox"],
      }),
    });
    expect(badOwnerWithFolder.status).toBe(400);

    const createRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        name: "Claude Desktop MCP",
        token_type: "mcp",
        scopes: ["items:read", "search"],
        folder_scope: ["01JFOLDER_INBOX"],
      }),
    });
    expect(createRes.status).toBe(201);
    const created = await createRes.json<{
      id: string;
      token: string;
      token_type: string;
      scopes: string[];
      folder_scope: string[];
    }>();
    expect(created.token_type).toBe("mcp");
    expect(created.scopes).toEqual(["items:read", "search"]);
    expect(created.folder_scope).toEqual(["01JFOLDER_INBOX"]);

    const nonOwnerTokenCall = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${created.token}` },
    });
    expect(nonOwnerTokenCall.status).toBe(403);

    const listRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${ownerToken}` },
    });
    expect(listRes.status).toBe(200);
    const listBody = await listRes.json<{ tokens: Array<Record<string, unknown>> }>();
    expect(listBody.tokens.length).toBe(2);
    for (const row of listBody.tokens) {
      expect(row.token_hash).toBeUndefined();
      expect(row.token).toBeUndefined();
    }

    const delRes = await exports.default.fetch(
      `http://localhost:8787/v1/auth/tokens/${created.id}`,
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    expect(delRes.status).toBe(200);

    const unknownDelRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/tokens/01JUNKNOWN0000000000000000",
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    expect(unknownDelRes.status).toBe(404);

    const patWithExpiryRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        name: "Short-lived PAT",
        token_type: "pat",
        scopes: ["items:read"],
        expires_in_seconds: 3600,
      }),
    });
    expect(patWithExpiryRes.status).toBe(201);
    const patWithExpiry = await patWithExpiryRes.json<{ id: string; expires_at: number | null }>();
    expect(patWithExpiry.expires_at).toBeGreaterThan(Date.now());

    const delByQueryRes = await exports.default.fetch(
      `http://localhost:8787/v1/auth/tokens?id=${patWithExpiry.id}`,
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    expect(delByQueryRes.status).toBe(200);

    const patBodyDelRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        name: "Body-delete PAT",
        token_type: "pat",
        scopes: ["items:read"],
      }),
    });
    expect(patBodyDelRes.status).toBe(201);
    const patBodyDel = await patBodyDelRes.json<{ id: string }>();
    const delByBodyRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "DELETE",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({ id: patBodyDel.id }),
    });
    expect(delByBodyRes.status).toBe(200);

    const pastExpiryRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        name: "Invalid past expiry",
        token_type: "pat",
        scopes: ["items:read"],
        expires_at: Date.now() - 1000,
      }),
    });
    expect(pastExpiryRes.status).toBe(400);

    const probeApp = new Hono<AppEnv>();
    probeApp.get("/probe", requireAuth(), (c) => c.json({ ok: true }));
    const revokedRes = await probeApp.fetch(
      new Request("http://localhost:8787/probe", {
        headers: { Authorization: `Bearer ${created.token}` },
      }),
      testEnv,
    );
    expect(revokedRes.status).toBe(401);
  });

  it("restricts POST /v1/auth/tokens session issuance to owner sessions", async () => {
    const ownerSessionToken = await setupOwnerAndGetToken();

    const ownerPatRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerSessionToken}`,
      },
      body: JSON.stringify({
        name: "Owner PAT",
        token_type: "pat",
        scopes: ["owner"],
      }),
    });
    expect(ownerPatRes.status).toBe(201);
    const ownerPat = await ownerPatRes.json<{ token: string; token_type: string }>();
    expect(ownerPat.token_type).toBe("pat");

    const ownerMcpRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerSessionToken}`,
      },
      body: JSON.stringify({
        name: "Owner MCP",
        token_type: "mcp",
        scopes: ["owner"],
      }),
    });
    expect(ownerMcpRes.status).toBe(201);
    const ownerMcp = await ownerMcpRes.json<{ token: string; token_type: string }>();
    expect(ownerMcp.token_type).toBe("mcp");

    const mintedSessionRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerSessionToken}`,
      },
      body: JSON.stringify({
        name: "Minted Session",
        token_type: "session",
        scopes: ["owner"],
      }),
    });
    expect(mintedSessionRes.status).toBe(201);
    const mintedSession = await mintedSessionRes.json<{ token: string; token_type: string }>();
    expect(mintedSession.token_type).toBe("session");

    const loginRes = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "nervouna",
        password: "correct-horse-battery-staple",
        device_name: "Interactive Client",
      }),
    });
    expect(loginRes.status).toBe(200);
    const loginSession = await loginRes.json<{ token: string; token_type: string }>();
    expect(loginSession.token_type).toBe("session");

    const sessionFromLoginRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${loginSession.token}`,
      },
      body: JSON.stringify({
        name: "Delegated Session",
        token_type: "session",
        scopes: ["owner"],
      }),
    });
    expect(sessionFromLoginRes.status).toBe(201);

    for (const [label, credential] of [
      ["pat", ownerPat.token],
      ["mcp", ownerMcp.token],
    ]) {
      const patFromOwner = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${credential}`,
        },
        body: JSON.stringify({
          name: `Child PAT from ${label}`,
          token_type: "pat",
          scopes: ["items:read"],
        }),
      });
      expect(patFromOwner.status).toBe(201);

      const mcpFromOwner = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${credential}`,
        },
        body: JSON.stringify({
          name: `Child MCP from ${label}`,
          token_type: "mcp",
          scopes: ["items:read"],
        }),
      });
      expect(mcpFromOwner.status).toBe(201);

      const escalatedSessionRes = await exports.default.fetch(
        "http://localhost:8787/v1/auth/tokens",
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${credential}`,
          },
          body: JSON.stringify({
            name: `Escalated Session from ${label}`,
            token_type: "session",
            scopes: ["owner"],
          }),
        },
      );
      expect(escalatedSessionRes.status).toBe(403);
      expect(await escalatedSessionRes.json()).toEqual({
        error: "Forbidden",
        message: "Issuing session tokens requires an owner session",
      });

      const nonOwnerSessionFromNonSessionRes = await exports.default.fetch(
        "http://localhost:8787/v1/auth/tokens",
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${credential}`,
          },
          body: JSON.stringify({
            name: `Scoped Session from ${label}`,
            token_type: "session",
            scopes: ["items:read"],
          }),
        },
      );
      expect(nonOwnerSessionFromNonSessionRes.status).toBe(403);
      expect(await nonOwnerSessionFromNonSessionRes.json()).toEqual({
        error: "Forbidden",
        message: "Issuing session tokens requires an owner session",
      });
    }
  });

  it("enforces all token scopes, expiration, and folder allowlists in middleware", async () => {
    const ownerToken = await setupOwnerAndGetToken();

    const createScoped = async (payload: Record<string, unknown>) => {
      const res = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify(payload),
      });
      expect(res.status).toBe(201);
      return res.json<{ id: string; token: string }>();
    };

    const readOnly = await createScoped({
      name: "Reader",
      token_type: "pat",
      scopes: ["items:read"],
      folder_scope: ["folder-allowed"],
    });
    const writer = await createScoped({
      name: "Writer",
      token_type: "mcp",
      scopes: ["items:read", "items:write", "search", "ai:read"],
    });

    const probeApp = new Hono<AppEnv>();
    probeApp.route("/", app);
    probeApp.get("/test/items", requireAuth(), requireScopes("items:read"), requireFolderAccess(), (c) =>
      c.json({ auth: c.get("auth") }),
    );
    probeApp.post(
      "/test/items",
      requireAuth(),
      requireScopes("items:write"),
      requireFolderAccess(),
      (c) => c.json({ ok: true }),
    );
    probeApp.post("/test/search", requireAuth(), requireScopes("search"), (c) => c.json({ ok: true }));
    probeApp.post("/test/ai", requireAuth(), requireScopes("ai:read"), (c) => c.json({ ok: true }));
    probeApp.get("/test/owner", requireAuth(), requireScopes("owner"), (c) => c.json({ ok: true }));
    probeApp.get(
      "/test/folders/:folderId/items",
      requireAuth(),
      requireScopes("items:read"),
      requireFolderAccess(),
      (c) => c.json({ folder: c.req.param("folderId") }),
    );
    probeApp.get(
      "/test/unscoped-list",
      requireAuth(),
      requireScopes("items:read"),
      requireFolderAccess({ allowUnscoped: true }),
      (c) => c.json({ folderScope: c.get("auth").folderScope }),
    );

    const callProbe = (path: string, token: string, init: RequestInit = {}) =>
      probeApp.fetch(
        new Request(`http://localhost:8787${path}`, {
          ...init,
          headers: {
            ...(init.headers ?? {}),
            Authorization: `Bearer ${token}`,
          },
        }),
        testEnv,
      );

    expect((await callProbe("/test/folders/folder-allowed/items", readOnly.token)).status).toBe(200);
    expect((await callProbe("/test/folders/folder-denied/items", readOnly.token)).status).toBe(403);
    expect((await callProbe("/test/items?folder_id=folder-allowed", readOnly.token)).status).toBe(200);
    expect((await callProbe("/test/items?folder_id=folder-denied", readOnly.token)).status).toBe(403);
    expect(
      (
        await callProbe(
          "/test/items?folder_id=folder-allowed&folder_id=folder-denied",
          readOnly.token,
        )
      ).status,
    ).toBe(403);
    expect(
      (
        await callProbe(
          "/test/items?folder_id=folder-allowed&folderId=folder-denied",
          readOnly.token,
        )
      ).status,
    ).toBe(403);
    expect((await callProbe("/test/unscoped-list", readOnly.token)).status).toBe(200);
    expect((await callProbe("/test/unscoped-list?folder_id=folder-denied", readOnly.token)).status).toBe(403);
    expect((await callProbe("/test/items", readOnly.token)).status).toBe(403);

    expect(
      (
        await callProbe("/test/items", readOnly.token, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ folder_id: "folder-allowed" }),
        })
      ).status,
    ).toBe(403);
    expect((await callProbe("/test/search", readOnly.token, { method: "POST" })).status).toBe(403);
    expect((await callProbe("/test/ai", readOnly.token, { method: "POST" })).status).toBe(403);
    expect((await callProbe("/test/owner", readOnly.token)).status).toBe(403);

    expect(
      (
        await callProbe("/test/items", writer.token, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ folder_id: "any-folder" }),
        })
      ).status,
    ).toBe(200);
    expect((await callProbe("/test/search", writer.token, { method: "POST" })).status).toBe(200);
    expect((await callProbe("/test/ai", writer.token, { method: "POST" })).status).toBe(200);
    expect((await callProbe("/test/owner", writer.token)).status).toBe(403);

    expect((await callProbe("/test/owner", ownerToken)).status).toBe(200);
    expect((await callProbe("/test/items", ownerToken)).status).toBe(200);

    const expiredToken = "typ_expired_token_123";
    const past = Date.now() - 10_000;
    await testEnv.DB.prepare(
      "INSERT INTO auth_tokens (id, name, token_hash, token_type, scopes_json, folder_scope_json, expires_at, created_at) VALUES (?, ?, ?, ?, ?, NULL, ?, ?)",
    )
      .bind(
        "01JEXPIRED0000000000000001",
        "Expired",
        await sha256Hex(expiredToken),
        "pat",
        JSON.stringify(["items:read"]),
        past,
        past - 60_000,
      )
      .run();
    expect((await callProbe("/test/folders/folder-allowed/items", expiredToken)).status).toBe(401);

    const restrictedAuth = {
      tokenId: readOnly.id,
      tokenName: "Reader",
      tokenType: "pat" as const,
      scopes: ["items:read" as const],
      folderScope: ["folder-allowed"],
      actor: "api:Reader",
    };
    expect(hasScope(restrictedAuth, "items:read")).toBe(true);
    expect(hasScope(restrictedAuth, "items:write")).toBe(false);
    expect(isFolderAllowed(restrictedAuth, "folder-allowed")).toBe(true);
    expect(isFolderAllowed(restrictedAuth, "folder-other")).toBe(false);
    expect(isFolderAllowed(restrictedAuth, null)).toBe(false);
  });
});

describe("WebAuthn Passkey registration, login, and challenge lifecycle", () => {
  it("completes full Passkey registration and login flow with D1 challenges", async () => {
    const ownerToken = await setupOwnerAndGetToken();
    const passkey = await createVirtualPasskey();

    const unauthRegOpts = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      { method: "POST" },
    );
    expect(unauthRegOpts.status).toBe(401);

    const regOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: {
          Authorization: `Bearer ${ownerToken}`,
          Origin: "http://localhost:8787",
        },
      },
    );
    expect(regOptsRes.status).toBe(200);
    const regOptsBody = await regOptsRes.json<{
      challenge_id: string;
      options: { challenge: string; rp: { id: string; name: string }; user: { name: string } };
    }>();
    expect(regOptsBody.challenge_id).toBeTruthy();
    expect(regOptsBody.options.rp.id).toBe("localhost");
    expect(regOptsBody.options.user.name).toBe("nervouna");

    const regChallengeRow = await testEnv.DB.prepare(
      "SELECT flow, rp_id, used_at FROM auth_challenges WHERE id = ?",
    )
      .bind(regOptsBody.challenge_id)
      .first<{ flow: string; rp_id: string; used_at: number | null }>();
    expect(regChallengeRow).toEqual({
      flow: "register",
      rp_id: "localhost",
      used_at: null,
    });

    const regAssertion = await passkey.buildRegistrationResponse({
      challenge: regOptsBody.options.challenge,
      origin: "http://localhost:8787",
      rpId: "localhost",
    });

    const regVerifyRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
          Origin: "http://localhost:8787",
        },
        body: JSON.stringify({
          challenge_id: regOptsBody.challenge_id,
          device_name: "MacBook Pro Touch ID",
          response: regAssertion,
        }),
      },
    );
    expect(regVerifyRes.status).toBe(201);
    const regVerifyBody = await regVerifyRes.json<{
      verified: boolean;
      credential_id: string;
      device_name: string;
    }>();
    expect(regVerifyBody.verified).toBe(true);
    expect(regVerifyBody.credential_id).toBe(passkey.credentialId);
    expect(regVerifyBody.device_name).toBe("MacBook Pro Touch ID");

    const replayRegRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
          Origin: "http://localhost:8787",
        },
        body: JSON.stringify({
          challenge_id: regOptsBody.challenge_id,
          device_name: "Replay Attempt",
          response: regAssertion,
        }),
      },
    );
    expect(replayRegRes.status).toBe(400);

    const secondRegOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    expect(secondRegOptsRes.status).toBe(200);
    const secondRegOpts = await secondRegOptsRes.json<{
      options: { excludeCredentials?: Array<{ id: string }> };
    }>();
    expect(secondRegOpts.options.excludeCredentials?.map((c) => c.id)).toContain(
      passkey.credentialId,
    );

    const loginOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/login/options",
      {
        method: "POST",
        headers: { Origin: "http://localhost:8787" },
      },
    );
    expect(loginOptsRes.status).toBe(200);
    const loginOptsBody = await loginOptsRes.json<{
      challenge_id: string;
      options: { challenge: string; rpId: string; allowCredentials?: Array<{ id: string }> };
    }>();
    expect(loginOptsBody.options.rpId).toBe("localhost");
    expect(loginOptsBody.options.allowCredentials?.map((c) => c.id)).toContain(passkey.credentialId);

    const loginAssertion = await passkey.buildAuthenticationResponse({
      challenge: loginOptsBody.options.challenge,
      origin: "http://localhost:8787",
      rpId: "localhost",
      signCount: 1,
    });

    const loginVerifyRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/login/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Origin: "http://localhost:8787",
        },
        body: JSON.stringify({
          challenge_id: loginOptsBody.challenge_id,
          response: loginAssertion,
        }),
      },
    );
    expect(loginVerifyRes.status).toBe(200);
    const loginVerifyBody = await loginVerifyRes.json<{
      verified: boolean;
      token: string;
      token_type: string;
      scopes: string[];
    }>();
    expect(loginVerifyBody.verified).toBe(true);
    expect(loginVerifyBody.token).toMatch(/^typ_/);
    expect(loginVerifyBody.token_type).toBe("session");
    expect(loginVerifyBody.scopes).toContain("owner");

    const passkeyRow = await testEnv.DB.prepare(
      "SELECT sign_count, last_used_at FROM auth_passkeys WHERE credential_id = ?",
    )
      .bind(passkey.credentialId)
      .first<{ sign_count: number; last_used_at: number | null }>();
    expect(passkeyRow?.sign_count).toBe(1);
    expect(passkeyRow?.last_used_at).not.toBeNull();

    const replayLoginRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/login/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Origin: "http://localhost:8787",
        },
        body: JSON.stringify({
          challenge_id: loginOptsBody.challenge_id,
          response: loginAssertion,
        }),
      },
    );
    expect(replayLoginRes.status).toBe(400);

    const rollbackOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/login/options",
      { method: "POST" },
    );
    const rollbackOpts = await rollbackOptsRes.json<{
      challenge_id: string;
      options: { challenge: string };
    }>();
    const rollbackAssertion = await passkey.buildAuthenticationResponse({
      challenge: rollbackOpts.options.challenge,
      origin: "http://localhost:8787",
      rpId: "localhost",
      signCount: 1,
    });
    const rollbackVerifyRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/login/verify",
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          challenge_id: rollbackOpts.challenge_id,
          response: rollbackAssertion,
        }),
      },
    );
    expect(rollbackVerifyRes.status).toBe(401);
  });

  it("rejects expired challenges, wrong Origin/RP ID, and missing WebAuthn config", async () => {
    const ownerToken = await setupOwnerAndGetToken();
    const passkey = await createVirtualPasskey();

    const badHeaderOrigin = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/login/options",
      {
        method: "POST",
        headers: { Origin: "https://evil.example" },
      },
    );
    expect(badHeaderOrigin.status).toBe(403);

    const ctx = createExecutionContext();
    const unconfiguredRes = await worker.fetch(
      new Request("http://localhost:8787/v1/auth/passkey/login/options", { method: "POST" }),
      { ...testEnv, WEBAUTHN_RP_ID: undefined, WEBAUTHN_ORIGIN: undefined },
      ctx,
    );
    await waitOnExecutionContext(ctx);
    expect(unconfiguredRes.status).toBe(503);

    const regOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    const regOpts = await regOptsRes.json<{
      challenge_id: string;
      options: { challenge: string };
    }>();

    const wrongOriginReg = await passkey.buildRegistrationResponse({
      challenge: regOpts.options.challenge,
      origin: "https://evil.example",
      rpId: "localhost",
    });
    const wrongOriginRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          challenge_id: regOpts.challenge_id,
          device_name: "Evil Origin",
          response: wrongOriginReg,
        }),
      },
    );
    expect(wrongOriginRes.status).toBe(400);

    const expiredChallengeRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    const expiredChallengeBody = await expiredChallengeRes.json<{
      challenge_id: string;
      options: { challenge: string };
    }>();
    await testEnv.DB.prepare("UPDATE auth_challenges SET expires_at = ? WHERE id = ?")
      .bind(Date.now() - 1000, expiredChallengeBody.challenge_id)
      .run();

    const expiredAssertion = await passkey.buildRegistrationResponse({
      challenge: expiredChallengeBody.options.challenge,
      origin: "http://localhost:8787",
      rpId: "localhost",
    });
    const verifyExpiredRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          challenge_id: expiredChallengeBody.challenge_id,
          device_name: "Expired",
          response: expiredAssertion,
        }),
      },
    );
    expect(verifyExpiredRes.status).toBe(400);

    const wrongRpOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    const wrongRpOpts = await wrongRpOptsRes.json<{
      options: { challenge: string };
    }>();
    const wrongRpAssertion = await passkey.buildRegistrationResponse({
      challenge: wrongRpOpts.options.challenge,
      origin: "http://localhost:8787",
      rpId: "evil.example",
    });
    const wrongRpVerifyRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          device_name: "Wrong RP",
          response: wrongRpAssertion,
        }),
      },
    );
    expect(wrongRpVerifyRes.status).toBe(400);

    const crossFlowOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    const crossFlowOpts = await crossFlowOptsRes.json<{
      challenge_id: string;
      options: { challenge: string };
    }>();
    const crossFlowAssertion = await passkey.buildAuthenticationResponse({
      challenge: crossFlowOpts.options.challenge,
      origin: "http://localhost:8787",
      rpId: "localhost",
      signCount: 1,
    });
    const crossFlowVerifyRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/login/verify",
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          challenge_id: crossFlowOpts.challenge_id,
          response: crossFlowAssertion,
        }),
      },
    );
    expect(crossFlowVerifyRes.status).toBe(400);

    const omitChallengeIdOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    const omitChallengeIdOpts = await omitChallengeIdOptsRes.json<{
      options: { challenge: string };
    }>();
    const omitChallengeAssertion = await passkey.buildRegistrationResponse({
      challenge: omitChallengeIdOpts.options.challenge,
      origin: "http://localhost:8787",
      rpId: "localhost",
    });
    const omitChallengeVerifyRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          device_name: "Omitted challenge_id",
          response: omitChallengeAssertion,
        }),
      },
    );
    expect(omitChallengeVerifyRes.status).toBe(201);

    const dupChallengeOptsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: { Authorization: `Bearer ${ownerToken}` },
      },
    );
    const dupChallengeOpts = await dupChallengeOptsRes.json<{
      options: { challenge: string };
    }>();
    const dupAssertion = await passkey.buildRegistrationResponse({
      challenge: dupChallengeOpts.options.challenge,
      origin: "http://localhost:8787",
      rpId: "localhost",
    });
    const dupVerifyRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          device_name: "Duplicate Passkey",
          response: dupAssertion,
        }),
      },
    );
    expect(dupVerifyRes.status).toBe(409);
  });
});

describe("E2EE Privacy Vault parameters", () => {
  it("enforces owner auth and one-time vault setup semantics", async () => {
    const ownerToken = await setupOwnerAndGetToken();

    const unauthGet = await exports.default.fetch("http://localhost:8787/v1/auth/vault/params");
    expect(unauthGet.status).toBe(401);

    const tokenCreateRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        name: "MCP Token",
        token_type: "mcp",
        scopes: ["items:read"],
      }),
    });
    const mcpToken = (await tokenCreateRes.json<{ token: string }>()).token;

    const mcpVaultGet = await exports.default.fetch("http://localhost:8787/v1/auth/vault/params", {
      headers: { Authorization: `Bearer ${mcpToken}` },
    });
    expect(mcpVaultGet.status).toBe(403);

    const initialParamsRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/vault/params",
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(initialParamsRes.status).toBe(200);
    expect(await initialParamsRes.json()).toEqual({
      configured: false,
      vault_kdf_salt: null,
      vault_key_check: null,
      updated_at: expect.any(Number),
    });

    const setupVaultRes = await exports.default.fetch("http://localhost:8787/v1/auth/vault/setup", {
      method: "PUT",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        vault_kdf_salt: "dGVzdC12YXVsdC1rZGYtc2FsdC0xMjM0NTY",
        vault_key_check: "ZW5jcnlwdGVkLWtleS1jaGVjay12ZXJpZmljYXRpb24",
      }),
    });
    expect(setupVaultRes.status).toBe(200);
    const setupVaultBody = await setupVaultRes.json<{
      configured: boolean;
      vault_kdf_salt: string;
      vault_key_check: string;
    }>();
    expect(setupVaultBody.configured).toBe(true);
    expect(setupVaultBody.vault_kdf_salt).toBe("dGVzdC12YXVsdC1rZGYtc2FsdC0xMjM0NTY");
    expect(setupVaultBody.vault_key_check).toBe("ZW5jcnlwdGVkLWtleS1jaGVjay12ZXJpZmljYXRpb24");

    const paramsAfterSetup = await exports.default.fetch(
      "http://localhost:8787/v1/auth/vault/params",
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(paramsAfterSetup.status).toBe(200);
    expect(await paramsAfterSetup.json()).toEqual({
      configured: true,
      vault_kdf_salt: "dGVzdC12YXVsdC1rZGYtc2FsdC0xMjM0NTY",
      vault_key_check: "ZW5jcnlwdGVkLWtleS1jaGVjay12ZXJpZmljYXRpb24",
      updated_at: expect.any(Number),
    });

    const duplicateSetupRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/vault/setup",
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          vault_kdf_salt: "bmV3LXNhbHQtbm8tb3ZlcndyaXRlLTEyMzQ",
          vault_key_check: "bmV3LWtleS1jaGVjay1uby1vdmVyd3JpdGUtMTIzNA",
        }),
      },
    );
    expect(duplicateSetupRes.status).toBe(409);

    const overwriteSetupRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/vault/setup",
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          vault_kdf_salt: "cm90YXRlZC1zYWx0LW92ZXJ3cml0ZS0xMjM0",
          vault_key_check: "cm90YXRlZC1rZXktY2hlY2stb3ZlcndyaXRlLTEyMzQ",
          overwrite: true,
        }),
      },
    );
    expect(overwriteSetupRes.status).toBe(200);
    const overwriteBody = await overwriteSetupRes.json<{
      configured: boolean;
      vault_kdf_salt: string;
      vault_key_check: string;
    }>();
    expect(overwriteBody.vault_kdf_salt).toBe("cm90YXRlZC1zYWx0LW92ZXJ3cml0ZS0xMjM0");
    expect(overwriteBody.vault_key_check).toBe("cm90YXRlZC1rZXktY2hlY2stb3ZlcndyaXRlLTEyMzQ");

    const vaultFolderRes = await exports.default.fetch("http://localhost:8787/v1/folders", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({ name: "AuthVaultRev", is_vault: true }),
    });
    expect(vaultFolderRes.status).toBe(201);
    const vaultFolder = await vaultFolderRes.json<{ id: string }>();

    const createdItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        folder_id: vaultFolder.id,
        kind: "markdown",
        title: "[Encrypted]",
        content_inline: "old-cipher-rev1",
        encryption_mode: "e2ee_v1",
        encryption_meta: { version: "e2ee_v1", wrapped_dek: "old-wrapped-dek-rev1" },
      }),
    });
    expect(createdItemRes.status).toBe(201);
    const createdItem = await createdItemRes.json<{ id: string }>();

    const plainItemRes = await exports.default.fetch("http://localhost:8787/v1/items", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerToken}`,
      },
      body: JSON.stringify({
        kind: "markdown",
        title: "Plain Note",
        content_inline: "plain-body-rev1",
        encryption_mode: "none",
      }),
    });
    expect(plainItemRes.status).toBe(201);
    const plainItem = await plainItemRes.json<{ id: string }>();

    const revsRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${createdItem.id}/revisions`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(revsRes.status).toBe(200);
    const revsBody = await revsRes.json<{
      revisions: Array<{ id: string; item_id: string; revision: number }>;
    }>();
    expect(revsBody.revisions.length).toBe(1);
    const rev1 = revsBody.revisions[0];

    const plainRevsRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${plainItem.id}/revisions`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(plainRevsRes.status).toBe(200);
    const plainRev1 = (
      await plainRevsRes.json<{
        revisions: Array<{ id: string; item_id: string; revision: number }>;
      }>()
    ).revisions[0];

    const rejectNoOverwrite = await exports.default.fetch(
      "http://localhost:8787/v1/auth/vault/setup",
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          vault_kdf_salt: "cm90YXRlZC1zYWx0LW92ZXJ3cml0ZS0xMjM0",
          vault_key_check: "cm90YXRlZC1rZXktY2hlY2stb3ZlcndyaXRlLTEyMzQ",
          rekeyed_revisions: [
            {
              id: rev1.id,
              item_id: rev1.item_id,
              revision: rev1.revision,
              encryption_meta_json: JSON.stringify({
                version: "e2ee_v1",
                wrapped_dek: "new-wrapped-dek-rev1",
              }),
            },
          ],
        }),
      },
    );
    expect(rejectNoOverwrite.status).toBe(400);

    const atomicRotateRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/vault/setup",
      {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerToken}`,
        },
        body: JSON.stringify({
          vault_kdf_salt: "cm90YXRlZC1zYWx0LXYyLTEyMzQ1Njc4OTA",
          vault_key_check: "cm90YXRlZC1jaGVjay12Mi0xMjM0NTY3ODkw",
          overwrite: true,
          rekeyed_revisions: [
            {
              id: rev1.id,
              item_id: rev1.item_id,
              revision: rev1.revision,
              encryption_meta_json: JSON.stringify({
                version: "e2ee_v1",
                wrapped_dek: "new-wrapped-dek-rev1",
              }),
            },
            {
              id: plainRev1.id,
              item_id: plainRev1.item_id,
              revision: plainRev1.revision,
              encryption_meta_json: JSON.stringify({
                version: "e2ee_v1",
                wrapped_dek: "should-not-apply-to-plain",
              }),
              content_inline: "tampered",
            },
          ],
        }),
      },
    );
    expect(atomicRotateRes.status).toBe(200);
    const atomicRotateBody = await atomicRotateRes.json<{ rekeyed_revisions: number }>();
    expect(atomicRotateBody.rekeyed_revisions).toBe(1);

    const revsAfterRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${createdItem.id}/revisions`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    expect(revsAfterRes.status).toBe(200);
    const revsAfter = await revsAfterRes.json<{
      revisions: Array<{
        content_inline: string | null;
        encryption_meta: { wrapped_dek?: string } | null;
      }>;
    }>();
    expect(revsAfter.revisions[0].content_inline).toBe("old-cipher-rev1");
    expect(revsAfter.revisions[0].encryption_meta).toEqual({
      version: "e2ee_v1",
      wrapped_dek: "new-wrapped-dek-rev1",
    });

    const plainRevsAfterRes = await exports.default.fetch(
      `http://localhost:8787/v1/items/${plainItem.id}/revisions`,
      { headers: { Authorization: `Bearer ${ownerToken}` } },
    );
    const plainRevsAfter = await plainRevsAfterRes.json<{
      revisions: Array<{
        content_inline: string | null;
        encryption_meta: unknown;
      }>;
    }>();
    expect(plainRevsAfter.revisions[0].content_inline).toBe("plain-body-rev1");
    expect(plainRevsAfter.revisions[0].encryption_meta).toBeNull();
  });
});

describe("Passkey list/revoke and owner password rotation", () => {
  it("lists passkeys ordered by created_at DESC, credential_id ASC and restricts deletion to owner sessions", async () => {
    const ownerSessionToken = await setupOwnerAndGetToken();

    const unauthList = await exports.default.fetch("http://localhost:8787/v1/auth/passkeys");
    expect(unauthList.status).toBe(401);

    const unauthDelete = await exports.default.fetch("http://localhost:8787/v1/auth/passkeys/missing", {
      method: "DELETE",
    });
    expect(unauthDelete.status).toBe(401);

    const readPatRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerSessionToken}`,
      },
      body: JSON.stringify({
        name: "Reader PAT",
        token_type: "pat",
        scopes: ["items:read"],
      }),
    });
    const readPat = await readPatRes.json<{ token: string }>();

    const ownerPatRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerSessionToken}`,
      },
      body: JSON.stringify({
        name: "Owner PAT",
        token_type: "pat",
        scopes: ["owner"],
      }),
    });
    const ownerPat = await ownerPatRes.json<{ token: string }>();

    const ownerMcpRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${ownerSessionToken}`,
      },
      body: JSON.stringify({
        name: "Owner MCP",
        token_type: "mcp",
        scopes: ["owner"],
      }),
    });
    const ownerMcp = await ownerMcpRes.json<{ token: string }>();

    const nonOwnerList = await exports.default.fetch("http://localhost:8787/v1/auth/passkeys", {
      headers: { Authorization: `Bearer ${readPat.token}` },
    });
    expect(nonOwnerList.status).toBe(403);

    const passkeyA = await createVirtualPasskey();
    const regOptsARes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/options",
      {
        method: "POST",
        headers: {
          Authorization: `Bearer ${ownerSessionToken}`,
          Origin: "http://localhost:8787",
        },
      },
    );
    const regOptsA = await regOptsARes.json<{ challenge_id: string; options: { challenge: string } }>();
    const regAssertionA = await passkeyA.buildRegistrationResponse({
      challenge: regOptsA.options.challenge,
      origin: "http://localhost:8787",
      rpId: "localhost",
    });
    const regVerifyARes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkey/register/verify",
      {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${ownerSessionToken}`,
          Origin: "http://localhost:8787",
        },
        body: JSON.stringify({
          challenge_id: regOptsA.challenge_id,
          device_name: "Primary Passkey",
          response: regAssertionA,
        }),
      },
    );
    expect(regVerifyARes.status).toBe(201);

    await testEnv.DB.prepare(
      "INSERT INTO auth_passkeys (credential_id, public_key_cose, sign_count, transports_json, device_name, created_at, last_used_at) VALUES (?, ?, 0, NULL, ?, ?, NULL)",
    )
      .bind("cred-null-b", "cose-placeholder-b", "Backup Key B", 1_700_000_000_000)
      .run();
    await testEnv.DB.prepare(
      "INSERT INTO auth_passkeys (credential_id, public_key_cose, sign_count, transports_json, device_name, created_at, last_used_at) VALUES (?, ?, 0, ?, ?, ?, NULL)",
    )
      .bind(
        "cred-null-a",
        "cose-placeholder-a",
        JSON.stringify(["usb", "nfc"]),
        "Backup Key A",
        1_700_000_000_000,
      )
      .run();

    const listOwnerPatRes = await exports.default.fetch("http://localhost:8787/v1/auth/passkeys", {
      headers: { Authorization: `Bearer ${ownerPat.token}` },
    });
    expect(listOwnerPatRes.status).toBe(200);

    const listRes = await exports.default.fetch("http://localhost:8787/v1/auth/passkeys", {
      headers: { Authorization: `Bearer ${ownerSessionToken}` },
    });
    expect(listRes.status).toBe(200);
    const listBody = await listRes.json<{
      passkeys: Array<{
        credential_id: string;
        device_name: string;
        transports: string[];
        created_at: number;
        last_used_at: number | null;
        public_key_cose?: unknown;
        sign_count?: unknown;
      }>;
    }>();
    expect(listBody.passkeys).toHaveLength(3);
    expect(listBody.passkeys.map((p) => p.credential_id)).toEqual([
      passkeyA.credentialId,
      "cred-null-a",
      "cred-null-b",
    ]);
    expect(listBody.passkeys[0]).toEqual({
      credential_id: passkeyA.credentialId,
      device_name: "Primary Passkey",
      transports: ["internal"],
      created_at: expect.any(Number),
      last_used_at: null,
    });
    expect(listBody.passkeys[1].transports).toEqual(["usb", "nfc"]);
    expect(listBody.passkeys[2].transports).toEqual([]);
    for (const row of listBody.passkeys) {
      expect(row.public_key_cose).toBeUndefined();
      expect(row.sign_count).toBeUndefined();
    }

    for (const token of [ownerPat.token, ownerMcp.token]) {
      const forbiddenDelete = await exports.default.fetch(
        `http://localhost:8787/v1/auth/passkeys/${passkeyA.credentialId}`,
        {
          method: "DELETE",
          headers: { Authorization: `Bearer ${token}` },
        },
      );
      expect(forbiddenDelete.status).toBe(403);
    }

    const notFoundDelete = await exports.default.fetch(
      "http://localhost:8787/v1/auth/passkeys/non-existent-cred",
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${ownerSessionToken}` },
      },
    );
    expect(notFoundDelete.status).toBe(404);

    const deleteRes = await exports.default.fetch(
      `http://localhost:8787/v1/auth/passkeys/${passkeyA.credentialId}`,
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${ownerSessionToken}` },
      },
    );
    expect(deleteRes.status).toBe(200);
    expect(await deleteRes.json()).toEqual({
      ok: true,
      credential_id: passkeyA.credentialId,
      deleted: true,
    });

    const listAfterDeleteRes = await exports.default.fetch("http://localhost:8787/v1/auth/passkeys", {
      headers: { Authorization: `Bearer ${ownerSessionToken}` },
    });
    expect(listAfterDeleteRes.status).toBe(200);
    const listAfterDelete = await listAfterDeleteRes.json<{
      passkeys: Array<{ credential_id: string }>;
    }>();
    expect(listAfterDelete.passkeys.map((p) => p.credential_id)).toEqual([
      "cred-null-a",
      "cred-null-b",
    ]);
  });

  it("rotates owner password, enforces owner-session 403, rate limits failures, and manages session revocation", async () => {
    const primarySession = await setupOwnerAndGetToken();

    const unauthPut = await exports.default.fetch("http://localhost:8787/v1/auth/password", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        current_password: "correct-horse-battery-staple",
        new_password: "new-strong-password-1234",
      }),
    });
    expect(unauthPut.status).toBe(401);

    const ownerPatRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${primarySession}`,
      },
      body: JSON.stringify({
        name: "Owner PAT",
        token_type: "pat",
        scopes: ["owner"],
      }),
    });
    const ownerPat = await ownerPatRes.json<{ token: string }>();

    const ownerMcpRes = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${primarySession}`,
      },
      body: JSON.stringify({
        name: "Owner MCP",
        token_type: "mcp",
        scopes: ["owner"],
      }),
    });
    const ownerMcp = await ownerMcpRes.json<{ token: string }>();

    for (const token of [ownerPat.token, ownerMcp.token]) {
      const forbiddenPut = await exports.default.fetch("http://localhost:8787/v1/auth/password", {
        method: "PUT",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({
          current_password: "correct-horse-battery-staple",
          new_password: "new-strong-password-1234",
        }),
      });
      expect(forbiddenPut.status).toBe(403);
    }

    const shortPasswordRes = await exports.default.fetch("http://localhost:8787/v1/auth/password", {
      method: "PUT",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${primarySession}`,
      },
      body: JSON.stringify({
        current_password: "correct-horse-battery-staple",
        new_password: "short",
      }),
    });
    expect(shortPasswordRes.status).toBe(400);

    const tooLongPasswordRes = await exports.default.fetch("http://localhost:8787/v1/auth/password", {
      method: "PUT",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${primarySession}`,
      },
      body: JSON.stringify({
        current_password: "correct-horse-battery-staple",
        new_password: "a".repeat(1025),
      }),
    });
    expect(tooLongPasswordRes.status).toBe(400);

    const ipHeaders = {
      "Content-Type": "application/json",
      Authorization: `Bearer ${primarySession}`,
      "CF-Connecting-IP": "203.0.113.77",
    };

    for (let attempt = 1; attempt <= DEFAULT_PASSWORD_LOGIN_RATE_LIMIT.maxFailures; attempt += 1) {
      const wrongCurrentRes = await exports.default.fetch("http://localhost:8787/v1/auth/password", {
        method: "PUT",
        headers: ipHeaders,
        body: JSON.stringify({
          current_password: `wrong-current-${attempt}`,
          new_password: "new-strong-password-1234",
        }),
      });
      expect(wrongCurrentRes.status).toBe(401);
    }

    const rateLimitedRes = await exports.default.fetch("http://localhost:8787/v1/auth/password", {
      method: "PUT",
      headers: ipHeaders,
      body: JSON.stringify({
        current_password: "correct-horse-battery-staple",
        new_password: "new-strong-password-1234",
      }),
    });
    expect(rateLimitedRes.status).toBe(429);
    expect(Number(rateLimitedRes.headers.get("Retry-After"))).toBeGreaterThanOrEqual(1);

    await testEnv.DB.prepare("DELETE FROM auth_rate_limits").run();

    const otherSessionLoginRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/login/password",
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          username: "nervouna",
          password: "correct-horse-battery-staple",
          device_name: "Second Device",
        }),
      },
    );
    expect(otherSessionLoginRes.status).toBe(200);
    const otherSession = await otherSessionLoginRes.json<{ token: string }>();

    const keepSessionsRotateRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/password",
      {
        method: "PUT",
        headers: ipHeaders,
        body: JSON.stringify({
          current_password: "correct-horse-battery-staple",
          new_password: "rotated-password-phase-1",
          revoke_other_sessions: false,
        }),
      },
    );
    expect(keepSessionsRotateRes.status).toBe(200);
    expect(await keepSessionsRotateRes.json()).toEqual({
      ok: true,
      updated_at: expect.any(Number),
      revoked_sessions: 0,
    });

    const otherStillValid = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${otherSession.token}` },
    });
    expect(otherStillValid.status).toBe(200);

    const wrongAfterFirstRotate = await exports.default.fetch(
      "http://localhost:8787/v1/auth/password",
      {
        method: "PUT",
        headers: ipHeaders,
        body: JSON.stringify({
          current_password: "correct-horse-battery-staple",
          new_password: "rotated-password-phase-2",
        }),
      },
    );
    expect(wrongAfterFirstRotate.status).toBe(401);

    const defaultRevokeRotateRes = await exports.default.fetch(
      "http://localhost:8787/v1/auth/password",
      {
        method: "PUT",
        headers: ipHeaders,
        body: JSON.stringify({
          current_password: "rotated-password-phase-1",
          new_password: "rotated-password-phase-2",
        }),
      },
    );
    expect(defaultRevokeRotateRes.status).toBe(200);
    expect(await defaultRevokeRotateRes.json()).toEqual({
      ok: true,
      updated_at: expect.any(Number),
      revoked_sessions: 1,
    });

    const clearedLimits = await testEnv.DB.prepare("SELECT key FROM auth_rate_limits").all<{
      key: string;
    }>();
    expect(clearedLimits.results).toEqual([]);

    const currentStillValid = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${primarySession}` },
    });
    expect(currentStillValid.status).toBe(200);

    const otherRevoked = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${otherSession.token}` },
    });
    expect(otherRevoked.status).toBe(401);

    const patStillValid = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${ownerPat.token}` },
    });
    expect(patStillValid.status).toBe(200);

    const mcpStillValid = await exports.default.fetch("http://localhost:8787/v1/auth/tokens", {
      headers: { Authorization: `Bearer ${ownerMcp.token}` },
    });
    expect(mcpStillValid.status).toBe(200);

    const oldLoginRes = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "nervouna",
        password: "rotated-password-phase-1",
      }),
    });
    expect(oldLoginRes.status).toBe(401);

    const newLoginRes = await exports.default.fetch("http://localhost:8787/v1/auth/login/password", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: "nervouna",
        password: "rotated-password-phase-2",
      }),
    });
    expect(newLoginRes.status).toBe(200);
  });
});
