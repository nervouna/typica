export type RateLimitConfig = {
  maxFailures: number;
  windowMs: number;
  baseBackoffMs: number;
  maxBackoffMs: number;
};

export type RateLimitCheckResult =
  | { allowed: true }
  | { allowed: false; retryAfterSeconds: number; lockedUntil: number };

type RateLimitRow = {
  key: string;
  failures: number;
  window_started_at: number;
  locked_until: number | null;
  updated_at: number;
};

export const DEFAULT_PASSWORD_LOGIN_RATE_LIMIT: RateLimitConfig = {
  maxFailures: 5,
  windowMs: 15 * 60 * 1000,
  baseBackoffMs: 60 * 1000,
  maxBackoffMs: 15 * 60 * 1000,
};

export const GLOBAL_PASSWORD_LOGIN_BUCKET = "global:password_login";

export function extractClientIp(headers: Headers): string {
  const cfIp = headers.get("CF-Connecting-IP")?.trim();
  if (cfIp && cfIp.length > 0) {
    return cfIp.slice(0, 128);
  }
  const forwardedFor = headers.get("X-Forwarded-For");
  if (forwardedFor) {
    const first = forwardedFor.split(",")[0]?.trim();
    if (first && first.length > 0) {
      return first.slice(0, 128);
    }
  }
  return "unknown";
}

export function getPasswordLoginRateLimitKeys(headers: Headers): string[] {
  return [`ip:${extractClientIp(headers)}`, GLOBAL_PASSWORD_LOGIN_BUCKET];
}

function resolveRateLimitConfig(overrides?: Partial<RateLimitConfig>): RateLimitConfig {
  const maxFailures = Math.max(
    1,
    Math.floor(overrides?.maxFailures ?? DEFAULT_PASSWORD_LOGIN_RATE_LIMIT.maxFailures),
  );
  const windowMs = Math.max(
    1000,
    Math.floor(overrides?.windowMs ?? DEFAULT_PASSWORD_LOGIN_RATE_LIMIT.windowMs),
  );
  const maxBackoffMs = Math.max(
    1000,
    Math.floor(overrides?.maxBackoffMs ?? DEFAULT_PASSWORD_LOGIN_RATE_LIMIT.maxBackoffMs),
  );
  const baseBackoffMs = Math.min(
    maxBackoffMs,
    Math.max(
      1000,
      Math.floor(overrides?.baseBackoffMs ?? DEFAULT_PASSWORD_LOGIN_RATE_LIMIT.baseBackoffMs),
    ),
  );
  return {
    maxFailures,
    windowMs,
    baseBackoffMs,
    maxBackoffMs,
  };
}

export async function checkRateLimit(
  db: D1Database,
  keys: string[],
  now = Date.now(),
): Promise<RateLimitCheckResult> {
  const uniqueKeys = Array.from(new Set(keys.filter((key) => key.length > 0)));
  if (uniqueKeys.length === 0) {
    return { allowed: true };
  }

  const placeholders = uniqueKeys.map(() => "?").join(", ");
  const result = await db
    .prepare(
      `SELECT key, failures, window_started_at, locked_until, updated_at FROM auth_rate_limits WHERE key IN (${placeholders})`,
    )
    .bind(...uniqueKeys)
    .all<RateLimitRow>();

  let maxLockedUntil = 0;
  for (const row of result.results) {
    if (row.locked_until !== null && row.locked_until > now && row.locked_until > maxLockedUntil) {
      maxLockedUntil = row.locked_until;
    }
  }

  if (maxLockedUntil > now) {
    const retryAfterSeconds = Math.max(1, Math.ceil((maxLockedUntil - now) / 1000));
    return {
      allowed: false,
      retryAfterSeconds,
      lockedUntil: maxLockedUntil,
    };
  }

  return { allowed: true };
}

export async function recordRateLimitFailure(
  db: D1Database,
  keys: string[],
  config?: Partial<RateLimitConfig>,
  now = Date.now(),
): Promise<void> {
  const uniqueKeys = Array.from(new Set(keys.filter((key) => key.length > 0)));
  if (uniqueKeys.length === 0) {
    return;
  }

  const cfg = resolveRateLimitConfig(config);
  const sql = `
    INSERT INTO auth_rate_limits (key, failures, window_started_at, locked_until, updated_at)
    VALUES (?, 1, ?, CASE WHEN 1 >= ? THEN ? + MIN(?, ?) ELSE NULL END, ?)
    ON CONFLICT(key) DO UPDATE SET
      failures = CASE
        WHEN ? - auth_rate_limits.window_started_at >= ? THEN 1
        ELSE auth_rate_limits.failures + 1
      END,
      window_started_at = CASE
        WHEN ? - auth_rate_limits.window_started_at >= ? THEN ?
        ELSE auth_rate_limits.window_started_at
      END,
      locked_until = CASE
        WHEN ? - auth_rate_limits.window_started_at >= ? THEN
          CASE WHEN 1 >= ? THEN ? + MIN(?, ?) ELSE NULL END
        WHEN auth_rate_limits.failures + 1 >= ? THEN
          ? + MIN(?, ? * (1 << MAX(0, MIN(20, (auth_rate_limits.failures + 1) - ?))))
        ELSE NULL
      END,
      updated_at = ?
  `;

  const statements = uniqueKeys.map((key) =>
    db
      .prepare(sql)
      .bind(
        key,
        now,
        cfg.maxFailures,
        now,
        cfg.maxBackoffMs,
        cfg.baseBackoffMs,
        now,
        now,
        cfg.windowMs,
        now,
        cfg.windowMs,
        now,
        now,
        cfg.windowMs,
        cfg.maxFailures,
        now,
        cfg.maxBackoffMs,
        cfg.baseBackoffMs,
        cfg.maxFailures,
        now,
        cfg.maxBackoffMs,
        cfg.baseBackoffMs,
        cfg.maxFailures,
        now,
      ),
  );

  await db.batch(statements);
}

export async function clearRateLimits(db: D1Database, keys: string[]): Promise<void> {
  const uniqueKeys = Array.from(new Set(keys.filter((key) => key.length > 0)));
  if (uniqueKeys.length === 0) {
    return;
  }
  const placeholders = uniqueKeys.map(() => "?").join(", ");
  await db
    .prepare(`DELETE FROM auth_rate_limits WHERE key IN (${placeholders})`)
    .bind(...uniqueKeys)
    .run();
}
