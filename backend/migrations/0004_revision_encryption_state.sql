ALTER TABLE item_revisions ADD COLUMN encryption_mode TEXT NOT NULL DEFAULT 'none';
ALTER TABLE item_revisions ADD COLUMN encryption_meta_json TEXT;
