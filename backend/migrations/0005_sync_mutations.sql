CREATE TABLE sync_mutations (
  client_mutation_id TEXT PRIMARY KEY,
  entity_type TEXT NOT NULL,
  entity_id TEXT NOT NULL,
  op TEXT NOT NULL,
  seq INTEGER,
  status TEXT NOT NULL,
  folder_id TEXT,
  result_json TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE INDEX idx_sync_mutations_created ON sync_mutations(created_at);
