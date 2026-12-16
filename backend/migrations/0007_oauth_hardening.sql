CREATE TABLE oauth_consent_sessions (
  token_hash TEXT PRIMARY KEY,
  owner_token_id TEXT NOT NULL REFERENCES auth_tokens(id) ON DELETE CASCADE,
  client_id TEXT NOT NULL REFERENCES oauth_clients(client_id) ON DELETE CASCADE,
  redirect_uri TEXT NOT NULL,
  scopes_json TEXT NOT NULL,
  code_challenge TEXT NOT NULL,
  resource TEXT,
  state TEXT,
  expires_at INTEGER NOT NULL,
  used_at INTEGER,
  created_at INTEGER NOT NULL
);

CREATE INDEX idx_oauth_consent_sessions_expires ON oauth_consent_sessions(expires_at);

ALTER TABLE oauth_authorization_codes ADD COLUMN family_id TEXT;
ALTER TABLE oauth_authorization_codes ADD COLUMN revoked_at INTEGER;

CREATE INDEX idx_oauth_codes_family ON oauth_authorization_codes(family_id);

ALTER TABLE auth_tokens ADD COLUMN resource TEXT;

CREATE INDEX idx_auth_tokens_resource ON auth_tokens(resource);
