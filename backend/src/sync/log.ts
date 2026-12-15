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

export type SyncedWriteResult<T> = {
  value: T;
  broadcasts: SyncLogEntryInput[];
};

export function getSyncHubStub(env: Cloudflare.Env): DurableObjectStub<SyncHub> {
  return env.SYNC_HUB.getByName("singleton");
}

export async function getCommittedSyncSeq(env: Cloudflare.Env): Promise<number> {
  const stub = getSyncHubStub(env);
  return stub.getCommittedSeq();
}

async function settleLeaseSafe(
  stub: DurableObjectStub<SyncHub>,
  leaseId: string,
  events: SyncBroadcastEvent[],
): Promise<void> {
  try {
    await stub.commitLease(leaseId, events);
  } catch (firstError) {
    try {
      await stub.commitLease(leaseId, events);
    } catch (secondError) {
      if (events.length > 0) {
        try {
          await stub.releaseLease(leaseId);
        } catch {
        }
      }
      const error = secondError ?? firstError;
      console.error(
        JSON.stringify({
          message: "sync lease settlement failed",
          lease_id: leaseId,
          error: error instanceof Error ? error.message : String(error),
        }),
      );
    }
  }
}

export async function runWithSyncSeqs<T>(
  env: Cloudflare.Env,
  count: number,
  fn: (seqs: number[]) => Promise<SyncedWriteResult<T>>,
): Promise<T> {
  if (count <= 0) {
    const result = await fn([]);
    return result.value;
  }
  const stub = getSyncHubStub(env);
  const lease = await stub.leaseSeq(count);
  const seqs: number[] = [];
  for (let seq = lease.start_seq; seq <= lease.end_seq; seq += 1) {
    seqs.push(seq);
  }
  let broadcasts: SyncBroadcastEvent[] = [];
  try {
    const result = await fn(seqs);
    broadcasts = result.broadcasts.map(toBroadcastEvent);
    return result.value;
  } finally {
    await settleLeaseSafe(stub, lease.lease_id, broadcasts);
  }
}

export async function runWithSyncSeq<T>(
  env: Cloudflare.Env,
  fn: (seq: number) => Promise<SyncedWriteResult<T>>,
): Promise<T> {
  return runWithSyncSeqs(env, 1, (seqs) => fn(seqs[0]));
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

export function buildTagSyncEntries(
  mutatedTagIds: string[],
  seqs: number[],
  createdAt: number,
): SyncLogEntryInput[] {
  return mutatedTagIds.map((tagId, idx) => ({
    seq: seqs[idx],
    entityType: "tag",
    entityId: tagId,
    op: "upsert",
    createdAt,
  }));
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
