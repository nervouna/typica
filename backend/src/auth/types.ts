export const TOKEN_SCOPES = [
  "items:read",
  "items:write",
  "search",
  "ai:read",
  "owner",
] as const;

export type TokenScope = (typeof TOKEN_SCOPES)[number];

export const TOKEN_TYPES = ["session", "pat", "mcp"] as const;

export type TokenType = (typeof TOKEN_TYPES)[number];

export type AuthContext = {
  tokenId: string;
  tokenName: string;
  tokenType: TokenType;
  scopes: TokenScope[];
  folderScope: string[] | null;
  resource?: string | null;
  actor: string;
};

export type AppEnv = {
  Bindings: Cloudflare.Env;
  Variables: {
    auth: AuthContext;
  };
};
