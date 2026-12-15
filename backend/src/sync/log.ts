import type { SyncBroadcastEvent, SyncEntityType, SyncHub, SyncOp } from "./hub";

export type SyncLogEntryInput = {
  seq: number;
  entityType: SyncEntityType;
  entityId: string;
  op: SyncOp;
  payload?: Record<string, unknown> | null;
  createdAt: number;
  folderId?: string | null;
  prevFolderId?: string | null;
};

export function getSyncHubStub(env: Cloudflare.Env): DurableObjectStub<SyncHub> {
  return env.SYNC_HUB.getByName("singleton");
}

export async function allocateSyncSeqs(env: Cloudflare.Env, count: number): Promise<number[]> {
  if (count <= 0) {
    return [];
  }
  const stub = getSyncHubStub(env);
  const { start_seq, end_seq } = await stub.allocateSeq(count);
  const seqs: number[] = [];
  for (let seq = start_seq; seq <= end_seq; seq += 1) {
    seqs.push(seq);
  }
  return seqs;
}

export async function allocateSyncSeq(env: Cloudflare.Env): Promise<number> {
  const [seq] = await allocateSyncSeqs(env, 1);
  return seq;
}

export function buildSyncLogStatement(
  db: D1Database,
  entry: SyncLogEntryInput,
): D1PreparedStatement {
  const payloadJson = entry.payload ? JSON.stringify(entry.payload) : null;
  return db
    .prepare(
      "INSERT INTO sync_log (seq, entity_type, entity_id, op, payload_json, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(
      entry.seq,
      entry.entityType,
      entry.entityId,
      entry.op,
      payloadJson,
      entry.createdAt,
    );
}

export function buildConditionalSyncLogStatement(
  db: D1Database,
  entry: SyncLogEntryInput,
  existsSubquerySql: string,
  existsBindings: Array<string | number | null>,
): D1PreparedStatement {
  const payloadJson = entry.payload ? JSON.stringify(entry.payload) : null;
  return db
    .prepare(
      `INSERT INTO sync_log (seq, entity_type, entity_id, op, payload_json, created_at) SELECT ?, ?, ?, ?, ?, ? WHERE ${existsSubquerySql}`,
    )
    .bind(
      entry.seq,
      entry.entityType,
      entry.entityId,
      entry.op,
      payloadJson,
      entry.createdAt,
      ...existsBindings,
    );
}

export function toBroadcastEvent(entry: SyncLogEntryInput): SyncBroadcastEvent {
  return {
    seq: entry.seq,
    entity_type: entry.entityType,
    entity_id: entry.entityId,
    op: entry.op,
    folder_id: entry.folderId,
    prev_folder_id: entry.prevFolderId,
  };
}

export async function notifySyncHub(
  env: Cloudflare.Env,
  entries: SyncLogEntryInput[],
): Promise<void> {
  if (entries.length === 0) {
    return;
  }
  try {
    const stub = getSyncHubStub(env);
    await stub.broadcast(entries.map(toBroadcastEvent));
  } catch (error) {
    console.error(
      JSON.stringify({
        message: "sync broadcast failed",
        error: error instanceof Error ? error.message : String(error),
      }),
    );
  }
}
