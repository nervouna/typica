import {
  generateAuthenticationOptions,
  generateRegistrationOptions,
  verifyAuthenticationResponse,
  verifyRegistrationResponse,
  type AuthenticationResponseJSON,
  type RegistrationResponseJSON,
} from "@simplewebauthn/server";
import { isoBase64URL } from "@simplewebauthn/server/helpers";
import { Hono, type Context } from "hono";
import { z } from "zod";
import {
  CHALLENGE_TTL_MS,
  OWNER_WEBAUTHN_USER_ID,
  TOKEN_SCOPES,
  TOKEN_TYPES,
  WebAuthnConfigError,
  checkRateLimit,
  clearRateLimits,
  constantTimeEqualStrings,
  consumePasskeyChallenge,
  createPasskeyChallenge,
  createToken,
  extractChallengeFromClientData,
  getPasswordLoginRateLimitKeys,
  hashPassword,
  isOwnerSession,
  issueSessionToken,
  listTokens,
  parseStoredOriginList,
  recordRateLimitFailure,
  requireAuth,
  requireScopes,
  resolveWebAuthnConfig,
  revokeToken,
  validateRequestOrigin,
  verifyPasswordConstantTime,
  type AppEnv,
} from "../auth/index";
import { MAX_INLINE_CONTENT_BYTES, utf8ByteLength } from "../lib/http";

const setupSchema = z.object({
  username: z.string().trim().min(1).max(128),
  password: z.string().min(8).max(1024),
  device_name: z.string().trim().min(1).max(128).optional(),
  bootstrap_secret: z.string().min(1).max(1024).optional(),
});

const loginPasswordSchema = z.object({
  username: z.string().trim().min(1).max(128),
  password: z.string().min(1).max(1024),
  device_name: z.string().trim().min(1).max(128).optional(),
});

const changePasswordSchema = z.object({
  current_password: z.string().min(1).max(1024),
  new_password: z.string().min(8).max(1024),
  revoke_other_sessions: z.boolean().default(true),
});

const createTokenSchema = z.object({
  name: z.string().trim().min(1).max(128),
  token_type: z.enum(TOKEN_TYPES).default("pat"),
  scopes: z.array(z.enum(TOKEN_SCOPES)).min(1),
  folder_scope: z.array(z.string().trim().min(1).max(128)).min(1).nullable().optional(),
  expires_in_seconds: z.number().int().min(1).max(315_360_000).optional(),
  expires_at: z.number().int().positive().optional(),
});

const deleteTokenBodySchema = z.object({
  id: z.string().trim().min(1).max(128),
});

const clientExtensionsSchema = z.object({}).passthrough();

const registrationResponseSchema = z.object({
  id: z.string().min(1),
  rawId: z.string().min(1),
  type: z.literal("public-key"),
  authenticatorAttachment: z.enum(["platform", "cross-platform"]).optional(),
  clientExtensionResults: clientExtensionsSchema.default({}),
  response: z.object({
    clientDataJSON: z.string().min(1),
    attestationObject: z.string().min(1),
    authenticatorData: z.string().optional(),
    transports: z.array(z.string()).optional(),
    publicKeyAlgorithm: z.number().int().optional(),
    publicKey: z.string().optional(),
  }),
});

const registerVerifySchema = z.object({
  challenge_id: z.string().trim().min(1).max(128).optional(),
  device_name: z.string().trim().min(1).max(128).default("Passkey"),
  response: registrationResponseSchema,
});

const authenticationResponseSchema = z.object({
  id: z.string().min(1),
  rawId: z.string().min(1),
  type: z.literal("public-key"),
  authenticatorAttachment: z.enum(["platform", "cross-platform"]).optional(),
  clientExtensionResults: clientExtensionsSchema.default({}),
  response: z.object({
    clientDataJSON: z.string().min(1),
    authenticatorData: z.string().min(1),
    signature: z.string().min(1),
    userHandle: z.string().optional(),
  }),
});

const loginVerifySchema = z.object({
  challenge_id: z.string().trim().min(1).max(128).optional(),
  response: authenticationResponseSchema,
});

const rekeyedRevisionSchema = z.object({
  id: z.string().trim().min(1).max(128),
  item_id: z.string().trim().min(1).max(128),
  revision: z.number().int().min(1),
  encryption_meta_json: z
    .string()
    .trim()
    .min(2)
    .max(16_384)
    .refine((raw) => {
      try {
        const parsed: unknown = JSON.parse(raw);
        return parsed !== null && typeof parsed === "object" && !Array.isArray(parsed);
      } catch {
        return false;
      }
    }, "encryption_meta_json must be a valid JSON object"),
  content_inline: z.string().nullable().optional(),
});

const vaultSetupSchema = z.object({
  vault_kdf_salt: z.string().trim().min(16).max(512),
  vault_key_check: z.string().trim().min(16).max(2048),
  overwrite: z.boolean().optional(),
  rekeyed_revisions: z.array(rekeyedRevisionSchema).max(5000).optional(),
});

async function parseJsonBody<T>(
  c: Context<AppEnv>,
  schema: z.ZodType<T>,
): Promise<{ ok: true; data: T } | { ok: false; response: Response }> {
  let raw: unknown;
  try {
    raw = await c.req.json();
  } catch {
    return {
      ok: false,
      response: c.json({ error: "Invalid JSON body" }, 400),
    };
  }
  const parsed = schema.safeParse(raw);
  if (!parsed.success) {
    return {
      ok: false,
      response: c.json(
        {
          error: "Validation failed",
          issues: parsed.error.issues.map((issue) => ({
            path: issue.path.join("."),
            message: issue.message,
          })),
        },
        400,
      ),
    };
  }
  return { ok: true, data: parsed.data };
}

function parseTransportsJson(raw: string | null): string[] | undefined {
  if (!raw) {
    return undefined;
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      const items = parsed.filter((v): v is string => typeof v === "string" && v.length > 0);
      return items.length > 0 ? items : undefined;
    }
  } catch {
    return undefined;
  }
  return undefined;
}

function resolveWebAuthnRequestContext(c: Context<AppEnv>) {
  const config = resolveWebAuthnConfig(c.env);
  const originCheck = validateRequestOrigin(c.req.header("Origin"), config.allowedOrigins);
  return { config, originCheck };
}

function computeEffectiveOrigins(
  storedOrigins: string[],
  allowedOrigins: string[],
  matchedOrigin: string | null,
): string[] {
  const allowedSet = new Set(allowedOrigins);
  let effective = storedOrigins.filter((origin) => allowedSet.has(origin));
  if (matchedOrigin !== null) {
    effective = effective.filter((origin) => origin === matchedOrigin);
  }
  return effective;
}

type OwnerRow = {
  username: string;
  password_hash: string;
};

type PasskeyRow = {
  credential_id: string;
  public_key_cose: string;
  sign_count: number;
  transports_json: string | null;
  device_name: string;
};

type PasskeyListRow = {
  credential_id: string;
  device_name: string;
  transports_json: string | null;
  created_at: number;
  last_used_at: number | null;
};

export const authRoutes = new Hono<AppEnv>();

authRoutes.post("/setup", async (c) => {
  const configuredBootstrapSecret = c.env.BOOTSTRAP_SECRET?.trim() ?? "";
  if (configuredBootstrapSecret.length < 16) {
    return c.json({ error: "Setup disabled: BOOTSTRAP_SECRET not configured" }, 503);
  }

  const headerSecret = c.req.header("X-Bootstrap-Secret")?.trim();
  const hasHeaderSecret = headerSecret !== undefined && headerSecret.length > 0;
  if (hasHeaderSecret && !(await constantTimeEqualStrings(headerSecret, configuredBootstrapSecret))) {
    return c.json({ error: "Invalid bootstrap secret" }, 403);
  }

  let rawBody: unknown;
  try {
    rawBody = await c.req.json();
  } catch {
    if (!hasHeaderSecret) {
      return c.json({ error: "Invalid bootstrap secret" }, 403);
    }
    return c.json({ error: "Invalid JSON body" }, 400);
  }

  const rawBodySecret =
    rawBody !== null &&
    typeof rawBody === "object" &&
    !Array.isArray(rawBody) &&
    typeof (rawBody as Record<string, unknown>).bootstrap_secret === "string"
      ? ((rawBody as Record<string, unknown>).bootstrap_secret as string).trim()
      : undefined;
  const hasBodySecret = rawBodySecret !== undefined && rawBodySecret.length > 0;

  if (!hasHeaderSecret && (!hasBodySecret || !(await constantTimeEqualStrings(rawBodySecret, configuredBootstrapSecret)))) {
    return c.json({ error: "Invalid bootstrap secret" }, 403);
  }
  if (hasHeaderSecret && hasBodySecret && !(await constantTimeEqualStrings(rawBodySecret, configuredBootstrapSecret))) {
    return c.json({ error: "Invalid bootstrap secret" }, 403);
  }

  const parsed = setupSchema.safeParse(rawBody);
  if (!parsed.success) {
    return c.json(
      {
        error: "Validation failed",
        issues: parsed.error.issues.map((issue) => ({
          path: issue.path.join("."),
          message: issue.message,
        })),
      },
      400,
    );
  }
  const { username, password, device_name } = parsed.data;

  const existing = await c.env.DB.prepare("SELECT id FROM auth_owner WHERE id = 1").first<{
    id: number;
  }>();
  if (existing) {
    return c.json({ error: "Owner account already exists" }, 409);
  }

  const passwordHash = await hashPassword(password);
  const now = Date.now();
  const insertResult = await c.env.DB.prepare(
    "INSERT INTO auth_owner (id, username, password_hash, updated_at) VALUES (1, ?, ?, ?) ON CONFLICT(id) DO NOTHING",
  )
    .bind(username, passwordHash, now)
    .run();

  if (insertResult.meta.changes !== 1) {
    return c.json({ error: "Owner account already exists" }, 409);
  }

  const session = await issueSessionToken(c.env.DB, device_name ?? "Owner Setup Session");
  return c.json(
    {
      owner: { username },
      token: session.token,
      token_id: session.id,
      token_type: session.tokenType,
      scopes: session.scopes,
      expires_at: session.expiresAt,
    },
    201,
  );
});

authRoutes.post("/login/password", async (c) => {
  const rateLimitKeys = getPasswordLoginRateLimitKeys(c.req.raw.headers);
  const rateLimit = await checkRateLimit(c.env.DB, rateLimitKeys);
  if (!rateLimit.allowed) {
    c.header("Retry-After", String(rateLimit.retryAfterSeconds));
    return c.json(
      {
        error: "Too many login attempts",
        retry_after_seconds: rateLimit.retryAfterSeconds,
      },
      429,
    );
  }

  const bodyResult = await parseJsonBody(c, loginPasswordSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const { username, password, device_name } = bodyResult.data;

  const owner = await c.env.DB.prepare(
    "SELECT username, password_hash FROM auth_owner WHERE id = 1",
  ).first<OwnerRow>();

  const [usernameOk, passwordOk] = await Promise.all([
    constantTimeEqualStrings(username, owner?.username ?? ""),
    verifyPasswordConstantTime(password, owner?.password_hash ?? null),
  ]);

  if (!owner || !usernameOk || !passwordOk) {
    await recordRateLimitFailure(c.env.DB, rateLimitKeys);
    return c.json({ error: "Invalid credentials" }, 401);
  }

  await clearRateLimits(c.env.DB, rateLimitKeys);

  const session = await issueSessionToken(c.env.DB, device_name ?? "Password Session");
  return c.json({
    owner: { username: owner.username },
    token: session.token,
    token_id: session.id,
    token_type: session.tokenType,
    scopes: session.scopes,
    expires_at: session.expiresAt,
  });
});

authRoutes.post("/logout", requireAuth(), async (c) => {
  const auth = c.get("auth");
  const revoked = await revokeToken(c.env.DB, auth.tokenId);
  return c.json({
    ok: true,
    revoked: true,
    token_id: auth.tokenId,
    revoked_at: revoked.revokedAt,
  });
});

authRoutes.post("/passkey/register/options", requireAuth(), requireScopes("owner"), async (c) => {
  let webAuthnCtx: ReturnType<typeof resolveWebAuthnRequestContext>;
  try {
    webAuthnCtx = resolveWebAuthnRequestContext(c);
  } catch (error) {
    if (error instanceof WebAuthnConfigError) {
      return c.json({ error: error.message }, 503);
    }
    throw error;
  }
  if (!webAuthnCtx.originCheck.ok) {
    return c.json({ error: "Origin not allowed" }, 403);
  }

  const owner = await c.env.DB.prepare("SELECT username FROM auth_owner WHERE id = 1").first<{
    username: string;
  }>();
  if (!owner) {
    return c.json({ error: "Owner not initialized" }, 404);
  }

  const existingPasskeys = await c.env.DB.prepare(
    "SELECT credential_id, transports_json FROM auth_passkeys",
  ).all<Pick<PasskeyRow, "credential_id" | "transports_json">>();

  const excludeCredentials = existingPasskeys.results.map((row) => ({
    id: row.credential_id,
    transports: parseTransportsJson(row.transports_json),
  }));

  const options = await generateRegistrationOptions({
    rpName: webAuthnCtx.config.rpName,
    rpID: webAuthnCtx.config.rpId,
    userName: owner.username,
    userDisplayName: owner.username,
    userID: OWNER_WEBAUTHN_USER_ID,
    attestationType: "none",
    timeout: CHALLENGE_TTL_MS,
    excludeCredentials,
    authenticatorSelection: {
      residentKey: "preferred",
      userVerification: "required",
    },
  });

  const expectedOrigins = webAuthnCtx.originCheck.matchedOrigin
    ? [webAuthnCtx.originCheck.matchedOrigin]
    : webAuthnCtx.config.allowedOrigins;

  const stored = await createPasskeyChallenge(c.env.DB, {
    challenge: options.challenge,
    flow: "register",
    rpId: webAuthnCtx.config.rpId,
    expectedOrigins,
  });

  return c.json({
    challenge_id: stored.id,
    expires_at: stored.expiresAt,
    options,
  });
});

authRoutes.post("/passkey/register/verify", requireAuth(), requireScopes("owner"), async (c) => {
  let webAuthnCtx: ReturnType<typeof resolveWebAuthnRequestContext>;
  try {
    webAuthnCtx = resolveWebAuthnRequestContext(c);
  } catch (error) {
    if (error instanceof WebAuthnConfigError) {
      return c.json({ error: error.message }, 503);
    }
    throw error;
  }
  if (!webAuthnCtx.originCheck.ok) {
    return c.json({ error: "Origin not allowed" }, 403);
  }

  const bodyResult = await parseJsonBody(c, registerVerifySchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const { challenge_id, device_name, response } = bodyResult.data;

  const clientChallenge = extractChallengeFromClientData(response.response.clientDataJSON);
  if (!clientChallenge) {
    return c.json({ error: "Invalid clientDataJSON challenge" }, 400);
  }

  const consumed = await consumePasskeyChallenge(c.env.DB, {
    challengeId: challenge_id,
    challenge: clientChallenge,
    flow: "register",
  });
  if (!consumed) {
    return c.json({ error: "Invalid, expired, or already used challenge" }, 400);
  }

  if (consumed.rp_id !== webAuthnCtx.config.rpId) {
    return c.json({ error: "RP ID mismatch" }, 403);
  }

  const effectiveOrigins = computeEffectiveOrigins(
    parseStoredOriginList(consumed.origin),
    webAuthnCtx.config.allowedOrigins,
    webAuthnCtx.originCheck.matchedOrigin,
  );
  if (effectiveOrigins.length === 0) {
    return c.json({ error: "Origin mismatch" }, 403);
  }

  const registrationResponse: RegistrationResponseJSON = {
    id: response.id,
    rawId: response.rawId,
    type: response.type,
    authenticatorAttachment: response.authenticatorAttachment,
    clientExtensionResults: response.clientExtensionResults,
    response: response.response,
  };

  let verification: Awaited<ReturnType<typeof verifyRegistrationResponse>>;
  try {
    verification = await verifyRegistrationResponse({
      response: registrationResponse,
      expectedChallenge: consumed.challenge,
      expectedOrigin: effectiveOrigins,
      expectedRPID: consumed.rp_id,
      requireUserPresence: true,
      requireUserVerification: true,
    });
  } catch (error) {
    return c.json(
      {
        error: "Passkey registration verification failed",
        detail: error instanceof Error ? error.message : "Verification error",
      },
      400,
    );
  }

  if (!verification.verified) {
    return c.json({ error: "Passkey registration not verified" }, 400);
  }

  const { registrationInfo } = verification;
  const credentialId = registrationInfo.credential.id;
  const publicKeyCose = isoBase64URL.fromBuffer(registrationInfo.credential.publicKey);
  const transports =
    registrationInfo.credential.transports ?? response.response.transports ?? null;
  const createdAt = Date.now();

  const insertResult = await c.env.DB.prepare(
    "INSERT INTO auth_passkeys (credential_id, public_key_cose, sign_count, transports_json, device_name, created_at, last_used_at) VALUES (?, ?, ?, ?, ?, ?, NULL) ON CONFLICT(credential_id) DO NOTHING",
  )
    .bind(
      credentialId,
      publicKeyCose,
      registrationInfo.credential.counter,
      transports ? JSON.stringify(transports) : null,
      device_name,
      createdAt,
    )
    .run();

  if (insertResult.meta.changes !== 1) {
    return c.json({ error: "Passkey credential already registered" }, 409);
  }

  return c.json(
    {
      verified: true,
      credential_id: credentialId,
      device_name,
      credential_device_type: registrationInfo.credentialDeviceType,
      credential_backed_up: registrationInfo.credentialBackedUp,
      created_at: createdAt,
    },
    201,
  );
});

authRoutes.post("/passkey/login/options", async (c) => {
  let webAuthnCtx: ReturnType<typeof resolveWebAuthnRequestContext>;
  try {
    webAuthnCtx = resolveWebAuthnRequestContext(c);
  } catch (error) {
    if (error instanceof WebAuthnConfigError) {
      return c.json({ error: error.message }, 503);
    }
    throw error;
  }
  if (!webAuthnCtx.originCheck.ok) {
    return c.json({ error: "Origin not allowed" }, 403);
  }

  const owner = await c.env.DB.prepare("SELECT username FROM auth_owner WHERE id = 1").first<{
    username: string;
  }>();
  if (!owner) {
    return c.json({ error: "Owner not initialized" }, 404);
  }

  const passkeys = await c.env.DB.prepare(
    "SELECT credential_id, transports_json FROM auth_passkeys",
  ).all<Pick<PasskeyRow, "credential_id" | "transports_json">>();

  const allowCredentials = passkeys.results.map((row) => ({
    id: row.credential_id,
    transports: parseTransportsJson(row.transports_json),
  }));

  const options = await generateAuthenticationOptions({
    rpID: webAuthnCtx.config.rpId,
    timeout: CHALLENGE_TTL_MS,
    allowCredentials: allowCredentials.length > 0 ? allowCredentials : undefined,
    userVerification: "required",
  });

  const expectedOrigins = webAuthnCtx.originCheck.matchedOrigin
    ? [webAuthnCtx.originCheck.matchedOrigin]
    : webAuthnCtx.config.allowedOrigins;

  const stored = await createPasskeyChallenge(c.env.DB, {
    challenge: options.challenge,
    flow: "login",
    rpId: webAuthnCtx.config.rpId,
    expectedOrigins,
  });

  return c.json({
    challenge_id: stored.id,
    expires_at: stored.expiresAt,
    options,
  });
});

authRoutes.post("/passkey/login/verify", async (c) => {
  let webAuthnCtx: ReturnType<typeof resolveWebAuthnRequestContext>;
  try {
    webAuthnCtx = resolveWebAuthnRequestContext(c);
  } catch (error) {
    if (error instanceof WebAuthnConfigError) {
      return c.json({ error: error.message }, 503);
    }
    throw error;
  }
  if (!webAuthnCtx.originCheck.ok) {
    return c.json({ error: "Origin not allowed" }, 403);
  }

  const bodyResult = await parseJsonBody(c, loginVerifySchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const { challenge_id, response } = bodyResult.data;

  const clientChallenge = extractChallengeFromClientData(response.response.clientDataJSON);
  if (!clientChallenge) {
    return c.json({ error: "Invalid clientDataJSON challenge" }, 400);
  }

  const consumed = await consumePasskeyChallenge(c.env.DB, {
    challengeId: challenge_id,
    challenge: clientChallenge,
    flow: "login",
  });
  if (!consumed) {
    return c.json({ error: "Invalid, expired, or already used challenge" }, 400);
  }

  if (consumed.rp_id !== webAuthnCtx.config.rpId) {
    return c.json({ error: "RP ID mismatch" }, 403);
  }

  const effectiveOrigins = computeEffectiveOrigins(
    parseStoredOriginList(consumed.origin),
    webAuthnCtx.config.allowedOrigins,
    webAuthnCtx.originCheck.matchedOrigin,
  );
  if (effectiveOrigins.length === 0) {
    return c.json({ error: "Origin mismatch" }, 403);
  }

  const owner = await c.env.DB.prepare("SELECT username FROM auth_owner WHERE id = 1").first<{
    username: string;
  }>();
  if (!owner) {
    return c.json({ error: "Invalid credentials" }, 401);
  }

  const passkey = await c.env.DB.prepare(
    "SELECT credential_id, public_key_cose, sign_count, transports_json, device_name FROM auth_passkeys WHERE credential_id = ?",
  )
    .bind(response.id)
    .first<PasskeyRow>();

  if (!passkey) {
    return c.json({ error: "Unknown passkey credential" }, 401);
  }

  const authenticationResponse: AuthenticationResponseJSON = {
    id: response.id,
    rawId: response.rawId,
    type: response.type,
    authenticatorAttachment: response.authenticatorAttachment,
    clientExtensionResults: response.clientExtensionResults,
    response: response.response,
  };

  let verification: Awaited<ReturnType<typeof verifyAuthenticationResponse>>;
  try {
    verification = await verifyAuthenticationResponse({
      response: authenticationResponse,
      expectedChallenge: consumed.challenge,
      expectedOrigin: effectiveOrigins,
      expectedRPID: consumed.rp_id,
      credential: {
        id: passkey.credential_id,
        publicKey: isoBase64URL.toBuffer(passkey.public_key_cose),
        counter: passkey.sign_count,
        transports: parseTransportsJson(passkey.transports_json),
      },
      requireUserVerification: true,
    });
  } catch (error) {
    return c.json(
      {
        error: "Passkey authentication failed",
        detail: error instanceof Error ? error.message : "Verification error",
      },
      401,
    );
  }

  if (!verification.verified) {
    return c.json({ error: "Passkey authentication not verified" }, 401);
  }

  const newCounter = verification.authenticationInfo.newCounter;
  const now = Date.now();
  const updateResult = await c.env.DB.prepare(
    "UPDATE auth_passkeys SET sign_count = ?, last_used_at = ? WHERE credential_id = ? AND ((sign_count = 0 AND ? = 0) OR sign_count < ?)",
  )
    .bind(newCounter, now, passkey.credential_id, newCounter, newCounter)
    .run();

  if (updateResult.meta.changes !== 1) {
    return c.json({ error: "Passkey counter check failed" }, 401);
  }

  const session = await issueSessionToken(c.env.DB, `Passkey: ${passkey.device_name}`);
  return c.json({
    verified: true,
    owner: { username: owner.username },
    credential_id: passkey.credential_id,
    token: session.token,
    token_id: session.id,
    token_type: session.tokenType,
    scopes: session.scopes,
    expires_at: session.expiresAt,
  });
});

authRoutes.get("/passkeys", requireAuth(), requireScopes("owner"), async (c) => {
  const result = await c.env.DB.prepare(
    "SELECT credential_id, device_name, transports_json, created_at, last_used_at FROM auth_passkeys ORDER BY created_at DESC, credential_id ASC",
  ).all<PasskeyListRow>();

  return c.json({
    passkeys: result.results.map((row) => ({
      credential_id: row.credential_id,
      device_name: row.device_name,
      transports: parseTransportsJson(row.transports_json) ?? [],
      created_at: row.created_at,
      last_used_at: row.last_used_at,
    })),
  });
});

authRoutes.delete("/passkeys/:id", requireAuth(), requireScopes("owner"), async (c) => {
  if (!isOwnerSession(c.get("auth"))) {
    return c.json(
      {
        error: "Forbidden",
        message: "Revoking passkeys requires an owner session",
      },
      403,
    );
  }

  const credentialId = c.req.param("id").trim();
  if (!credentialId) {
    return c.json({ error: "Passkey credential_id is required" }, 400);
  }

  const deleteResult = await c.env.DB.prepare(
    "DELETE FROM auth_passkeys WHERE credential_id = ?",
  )
    .bind(credentialId)
    .run();

  if (deleteResult.meta.changes !== 1) {
    return c.json({ error: "Passkey not found" }, 404);
  }

  return c.json({
    ok: true,
    credential_id: credentialId,
    deleted: true,
  });
});

authRoutes.put("/password", requireAuth(), requireScopes("owner"), async (c) => {
  const auth = c.get("auth");
  if (!isOwnerSession(auth)) {
    return c.json(
      {
        error: "Forbidden",
        message: "Changing password requires an owner session",
      },
      403,
    );
  }

  const rateLimitKeys = getPasswordLoginRateLimitKeys(c.req.raw.headers);
  const rateLimit = await checkRateLimit(c.env.DB, rateLimitKeys);
  if (!rateLimit.allowed) {
    c.header("Retry-After", String(rateLimit.retryAfterSeconds));
    return c.json(
      {
        error: "Too many password attempts",
        retry_after_seconds: rateLimit.retryAfterSeconds,
      },
      429,
    );
  }

  const bodyResult = await parseJsonBody(c, changePasswordSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const { current_password, new_password, revoke_other_sessions } = bodyResult.data;

  const owner = await c.env.DB.prepare(
    "SELECT username, password_hash FROM auth_owner WHERE id = 1",
  ).first<OwnerRow>();

  const passwordOk = await verifyPasswordConstantTime(
    current_password,
    owner?.password_hash ?? null,
  );
  if (!owner || !passwordOk) {
    await recordRateLimitFailure(c.env.DB, rateLimitKeys);
    return c.json({ error: "Invalid current password" }, 401);
  }

  await clearRateLimits(c.env.DB, rateLimitKeys);

  const newPasswordHash = await hashPassword(new_password);
  const updatedAt = Date.now();
  const shouldRevokeOtherSessions = revoke_other_sessions !== false;

  if (shouldRevokeOtherSessions) {
    const batchResults = await c.env.DB.batch([
      c.env.DB.prepare(
        "UPDATE auth_owner SET password_hash = ?, updated_at = ? WHERE id = 1",
      ).bind(newPasswordHash, updatedAt),
      c.env.DB.prepare(
        "UPDATE auth_tokens SET revoked_at = ? WHERE token_type = 'session' AND id != ? AND revoked_at IS NULL",
      ).bind(updatedAt, auth.tokenId),
    ]);
    if (batchResults[0].meta.changes !== 1) {
      return c.json({ error: "Owner not initialized" }, 404);
    }
    return c.json({
      ok: true,
      updated_at: updatedAt,
      revoked_sessions: batchResults[1].meta.changes ?? 0,
    });
  }

  const updateResult = await c.env.DB.prepare(
    "UPDATE auth_owner SET password_hash = ?, updated_at = ? WHERE id = 1",
  )
    .bind(newPasswordHash, updatedAt)
    .run();
  if (updateResult.meta.changes !== 1) {
    return c.json({ error: "Owner not initialized" }, 404);
  }

  return c.json({
    ok: true,
    updated_at: updatedAt,
    revoked_sessions: 0,
  });
});

authRoutes.get("/tokens", requireAuth(), requireScopes("owner"), async (c) => {
  const records = await listTokens(c.env.DB);
  return c.json({
    tokens: records.map((record) => ({
      id: record.id,
      name: record.name,
      token_type: record.tokenType,
      scopes: record.scopes,
      folder_scope: record.folderScope,
      expires_at: record.expiresAt,
      last_used_at: record.lastUsedAt,
      revoked_at: record.revokedAt,
      created_at: record.createdAt,
    })),
  });
});

authRoutes.post("/tokens", requireAuth(), requireScopes("owner"), async (c) => {
  const bodyResult = await parseJsonBody(c, createTokenSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const { name, token_type, scopes, folder_scope, expires_in_seconds, expires_at } =
    bodyResult.data;

  if (token_type === "session" && !isOwnerSession(c.get("auth"))) {
    return c.json(
      {
        error: "Forbidden",
        message: "Issuing session tokens requires an owner session",
      },
      403,
    );
  }

  const uniqueScopes = Array.from(new Set(scopes));
  const normalizedFolderScope = folder_scope ?? null;

  if (uniqueScopes.includes("owner") && normalizedFolderScope !== null) {
    return c.json({ error: "Owner scope cannot be combined with folder_scope" }, 400);
  }
  if (expires_in_seconds !== undefined && expires_at !== undefined) {
    return c.json(
      { error: "Provide either expires_in_seconds or expires_at, not both" },
      400,
    );
  }

  const now = Date.now();
  let resolvedExpiresAt: number | null = null;
  if (expires_in_seconds !== undefined) {
    resolvedExpiresAt = now + expires_in_seconds * 1000;
  } else if (expires_at !== undefined) {
    if (expires_at <= now) {
      return c.json({ error: "expires_at must be in the future" }, 400);
    }
    resolvedExpiresAt = expires_at;
  }

  const created = await createToken(c.env.DB, {
    name,
    tokenType: token_type,
    scopes: uniqueScopes,
    folderScope: normalizedFolderScope,
    expiresAt: resolvedExpiresAt,
  });

  return c.json(
    {
      id: created.id,
      name: created.name,
      token: created.token,
      token_type: created.tokenType,
      scopes: created.scopes,
      folder_scope: created.folderScope,
      expires_at: created.expiresAt,
      created_at: created.createdAt,
    },
    201,
  );
});

async function handleDeleteToken(c: Context<AppEnv>, tokenId: string): Promise<Response> {
  const result = await revokeToken(c.env.DB, tokenId);
  if (!result.found) {
    return c.json({ error: "Token not found" }, 404);
  }
  return c.json({
    ok: true,
    id: tokenId,
    revoked_at: result.revokedAt,
  });
}

authRoutes.delete("/tokens/:id", requireAuth(), requireScopes("owner"), async (c) => {
  const tokenId = c.req.param("id").trim();
  if (!tokenId) {
    return c.json({ error: "Token id is required" }, 400);
  }
  return handleDeleteToken(c, tokenId);
});

authRoutes.delete("/tokens", requireAuth(), requireScopes("owner"), async (c) => {
  const queryId = c.req.query("id")?.trim();
  if (queryId) {
    return handleDeleteToken(c, queryId);
  }
  const bodyResult = await parseJsonBody(c, deleteTokenBodySchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  return handleDeleteToken(c, bodyResult.data.id);
});

authRoutes.get("/vault/params", requireAuth(), requireScopes("owner"), async (c) => {
  const row = await c.env.DB.prepare(
    "SELECT vault_kdf_salt, vault_key_check, updated_at FROM auth_owner WHERE id = 1",
  ).first<{
    vault_kdf_salt: string | null;
    vault_key_check: string | null;
    updated_at: number;
  }>();

  if (!row) {
    return c.json({ error: "Owner not initialized" }, 404);
  }

  const configured = row.vault_kdf_salt !== null && row.vault_key_check !== null;
  return c.json({
    configured,
    vault_kdf_salt: row.vault_kdf_salt,
    vault_key_check: row.vault_key_check,
    updated_at: row.updated_at,
  });
});

authRoutes.put("/vault/setup", requireAuth(), requireScopes("owner"), async (c) => {
  const bodyResult = await parseJsonBody(c, vaultSetupSchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }
  const { vault_kdf_salt, vault_key_check, overwrite, rekeyed_revisions } = bodyResult.data;
  if (rekeyed_revisions && rekeyed_revisions.length > 0 && overwrite !== true) {
    return c.json({ error: "rekeyed_revisions requires overwrite: true" }, 400);
  }
  for (const rev of rekeyed_revisions ?? []) {
    if (typeof rev.content_inline === "string") {
      const bytes = utf8ByteLength(rev.content_inline);
      if (bytes > MAX_INLINE_CONTENT_BYTES) {
        return c.json({ error: "Inline content exceeds 256 KB limit" }, 413);
      }
    }
  }
  const updatedAt = Date.now();
  let rekeyedRevisionsCount = 0;

  if (overwrite === true) {
    const ownerStmt = c.env.DB.prepare(
      "UPDATE auth_owner SET vault_kdf_salt = ?, vault_key_check = ?, updated_at = ? WHERE id = 1",
    ).bind(vault_kdf_salt, vault_key_check, updatedAt);

    if (rekeyed_revisions && rekeyed_revisions.length > 0) {
      const revisionStmts = rekeyed_revisions.map((rev) =>
        c.env.DB.prepare(
          "UPDATE item_revisions SET encryption_meta_json = ?, content_inline = COALESCE(?, content_inline) WHERE id = ? AND item_id = ? AND revision = ? AND encryption_mode = 'e2ee_v1'",
        ).bind(
          rev.encryption_meta_json,
          rev.content_inline ?? null,
          rev.id,
          rev.item_id,
          rev.revision,
        ),
      );
      const batchResults = await c.env.DB.batch([ownerStmt, ...revisionStmts]);
      if (batchResults[0].meta.changes !== 1) {
        return c.json({ error: "Owner not initialized" }, 404);
      }
      for (let i = 1; i < batchResults.length; i += 1) {
        rekeyedRevisionsCount += batchResults[i].meta.changes ?? 0;
      }
    } else {
      const res = await ownerStmt.run();
      if (res.meta.changes !== 1) {
        return c.json({ error: "Owner not initialized" }, 404);
      }
    }
  } else {
    const res = await c.env.DB.prepare(
      "UPDATE auth_owner SET vault_kdf_salt = ?, vault_key_check = ?, updated_at = ? WHERE id = 1 AND vault_kdf_salt IS NULL AND vault_key_check IS NULL",
    )
      .bind(vault_kdf_salt, vault_key_check, updatedAt)
      .run();

    if (res.meta.changes !== 1) {
      const owner = await c.env.DB.prepare("SELECT id FROM auth_owner WHERE id = 1").first<{
        id: number;
      }>();
      if (!owner) {
        return c.json({ error: "Owner not initialized" }, 404);
      }
      return c.json({ error: "Vault is already configured" }, 409);
    }
  }

  return c.json({
    configured: true,
    vault_kdf_salt,
    vault_key_check,
    updated_at: updatedAt,
    rekeyed_revisions: rekeyedRevisionsCount,
  });
});
