import type { Context, MiddlewareHandler } from "hono";
import { authenticateBearerToken } from "./tokens";
import type { AppEnv, AuthContext, TokenScope } from "./types";

export type FolderIdResolver = (
  c: Context<AppEnv>,
) => string | null | undefined | Promise<string | null | undefined>;

export type RequireFolderAccessOptions = {
  resolveFolderId?: FolderIdResolver;
  allowUnscoped?: boolean;
};

export function hasScope(auth: AuthContext, requiredScope: TokenScope): boolean {
  if (requiredScope === "owner") {
    return auth.scopes.includes("owner") && auth.folderScope === null;
  }
  if (auth.scopes.includes("owner") && auth.folderScope === null) {
    return true;
  }
  return auth.scopes.includes(requiredScope);
}

export function isOwnerSession(auth: AuthContext): boolean {
  return auth.tokenType === "session" && hasScope(auth, "owner");
}

export function isFolderAllowed(
  auth: AuthContext,
  folderId: string | null | undefined,
): boolean {
  if (auth.folderScope === null) {
    return true;
  }
  if (typeof folderId !== "string" || folderId.length === 0) {
    return false;
  }
  return auth.folderScope.includes(folderId);
}

export function isResourceAllowed(
  resource: string | null | undefined,
  requestUrl: string,
): boolean {
  if (!resource) {
    return true;
  }
  let target: URL;
  let bound: URL;
  try {
    target = new URL(requestUrl);
    bound = new URL(resource);
  } catch {
    return false;
  }
  if (target.origin !== bound.origin) {
    return false;
  }
  const boundPath = bound.pathname === "/" ? "/" : bound.pathname.replace(/\/+$/, "");
  if (boundPath === "/") {
    return true;
  }
  return target.pathname === boundPath || target.pathname.startsWith(`${boundPath}/`);
}

export function isVaultExcludedAuth(auth: AuthContext): boolean {
  if (auth.tokenType === "mcp") {
    return true;
  }
  if (!auth.resource) {
    return false;
  }
  try {
    const boundPath = new URL(auth.resource).pathname.replace(/\/+$/, "");
    return boundPath === "/mcp";
  } catch {
    return true;
  }
}

export function requireAuth(): MiddlewareHandler<AppEnv> {
  return async (c, next) => {
    const auth = await authenticateBearerToken(c.env.DB, c.req.header("Authorization"));
    if (!auth) {
      c.header("WWW-Authenticate", "Bearer");
      return c.json({ error: "Unauthorized" }, 401);
    }
    if (!isResourceAllowed(auth.resource, c.req.url)) {
      return c.json(
        {
          error: "Forbidden",
          message: "Token resource audience does not permit this endpoint",
        },
        403,
      );
    }
    c.set("auth", auth);
    await next();
  };
}

export function requireScopes(...requiredScopes: TokenScope[]): MiddlewareHandler<AppEnv> {
  return async (c, next) => {
    const auth = c.get("auth");
    if (!auth) {
      c.header("WWW-Authenticate", "Bearer");
      return c.json({ error: "Unauthorized" }, 401);
    }
    const allowed = requiredScopes.every((scope) => hasScope(auth, scope));
    if (!allowed) {
      return c.json(
        {
          error: "Forbidden",
          message: "Insufficient token scope",
          required_scopes: requiredScopes,
        },
        403,
      );
    }
    await next();
  };
}

export function requireScope(scope: TokenScope): MiddlewareHandler<AppEnv> {
  return requireScopes(scope);
}

async function defaultResolveFolderId(c: Context<AppEnv>): Promise<string | null | undefined> {
  const candidates: string[] = [];
  let sawNullOrInvalid = false;

  const pushCandidate = (value: unknown) => {
    if (value === undefined) {
      return;
    }
    if (typeof value === "string" && value.length > 0) {
      candidates.push(value);
      return;
    }
    sawNullOrInvalid = true;
  };

  pushCandidate(c.req.param("folderId"));
  pushCandidate(c.req.param("folder_id"));

  for (const q of c.req.queries("folder_id") ?? []) {
    pushCandidate(q);
  }
  for (const q of c.req.queries("folderId") ?? []) {
    pushCandidate(q);
  }

  const method = c.req.method.toUpperCase();
  if (method === "POST" || method === "PUT" || method === "PATCH") {
    const contentType = c.req.header("Content-Type") ?? "";
    if (contentType.toLowerCase().includes("application/json")) {
      const body = await c.req.raw
        .clone()
        .json()
        .catch(() => null);
      if (body !== null && typeof body === "object" && !Array.isArray(body)) {
        const record = body as Record<string, unknown>;
        if ("folder_id" in record) {
          pushCandidate(record.folder_id);
        }
        if ("folderId" in record) {
          pushCandidate(record.folderId);
        }
      }
    }
  }

  if (sawNullOrInvalid) {
    return null;
  }
  if (candidates.length === 0) {
    return undefined;
  }
  const unique = new Set(candidates);
  if (unique.size > 1) {
    return null;
  }
  return candidates[0];
}

export function requireFolderAccess(
  options?: RequireFolderAccessOptions,
): MiddlewareHandler<AppEnv> {
  return async (c, next) => {
    const auth = c.get("auth");
    if (!auth) {
      c.header("WWW-Authenticate", "Bearer");
      return c.json({ error: "Unauthorized" }, 401);
    }
    if (auth.folderScope === null) {
      await next();
      return;
    }
    const resolver = options?.resolveFolderId ?? defaultResolveFolderId;
    const folderId = await resolver(c);
    if (folderId === undefined) {
      if (options?.allowUnscoped) {
        await next();
        return;
      }
      return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
    }
    if (folderId === null || !isFolderAllowed(auth, folderId)) {
      return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
    }
    await next();
  };
}
