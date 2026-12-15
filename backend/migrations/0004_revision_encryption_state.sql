ALTER TABLE item_revisions ADD COLUMN kind TEXT;
ALTER TABLE item_revisions ADD COLUMN mime_type TEXT;
ALTER TABLE item_revisions ADD COLUMN encryption_mode TEXT NOT NULL DEFAULT 'none';
ALTER TABLE item_revisions ADD COLUMN encryption_meta_json TEXT;
CREATE TABLE blob_grants (
  sha256 TEXT NOT NULL,
  token_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (sha256, token_id)
);
