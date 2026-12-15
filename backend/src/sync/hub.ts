import { DurableObject } from "cloudflare:workers";

export type SyncEntityType = "item" | "folder" | "tag" | "config";
export type SyncOp = "upsert" | "delete";

export type SyncBroadcastEvent = {
  seq: number;
  entity_type: SyncEntityType;
  entity_id: string;
  op: SyncOp;
  folder_id?: string | null;
  prev_folder_id?: string | null;
};

export type SyncSeqLease = {
  lease_id: string;
  start_seq: number;
  end_seq: number;
};

type WsAttachment = {
  folderScope: string[] | null;
  tokenId: string;
};

const DEFAULT_LEASE_TTL_MS = 60_000;
const MIN_LEASE_TTL_MS = 100;
const MAX_LEASE_TTL_MS = 300_000;

function parseFolderScopeHeader(raw: string | null): string[] | null {
  if (!raw) {
    return [];
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed === null) {
      return null;
    }
    if (Array.isArray(parsed) && parsed.every((entry) => typeof entry === "string" && entry.length > 0)) {
      return Array.from(new Set(parsed));
    }
  } catch {
    return [];
  }
  return [];
}

function shouldDeliverToSocket(
  folderScope: string[] | null,
  event: SyncBroadcastEvent,
): { deliver: boolean; op: SyncOp } {
  if (folderScope === null) {
    return { deliver: true, op: event.op };
  }
  if (event.entity_type === "config") {
    return { deliver: false, op: event.op };
  }
  if (event.entity_type === "tag") {
    return { deliver: true, op: event.op };
  }
  if (event.entity_type === "folder") {
    return {
      deliver: folderScope.includes(event.entity_id),
      op: event.op,
    };
  }
  if (event.folder_id && folderScope.includes(event.folder_id)) {
    return { deliver: true, op: event.op };
  }
  if (event.prev_folder_id && folderScope.includes(event.prev_folder_id)) {
    return { deliver: true, op: "delete" };
  }
  return { deliver: false, op: event.op };
}

function safeCloseCode(code: number): number {
  if (code >= 1000 && code <= 4999 && code !== 1005 && code !== 1006 && code !== 1015) {
    return code;
  }
  return 1000;
}

export class SyncHub extends DurableObject<Cloudflare.Env> {
  constructor(ctx: DurableObjectState, env: Cloudflare.Env) {
    super(ctx, env);
    ctx.blockConcurrencyWhile(async () => {
      this.ctx.storage.sql.exec(
        "CREATE TABLE IF NOT EXISTS sync_state (id INTEGER PRIMARY KEY CHECK (id = 1), last_seq INTEGER NOT NULL DEFAULT 0)",
      );
      this.ctx.storage.sql.exec(
        "INSERT OR IGNORE INTO sync_state (id, last_seq) VALUES (1, 0)",
      );
      this.ctx.storage.sql.exec(
        "CREATE TABLE IF NOT EXISTS sync_leases (lease_id TEXT PRIMARY KEY, start_seq INTEGER NOT NULL, end_seq INTEGER NOT NULL, expires_at INTEGER NOT NULL)",
      );
      this.ctx.storage.sql.exec(
        "CREATE INDEX IF NOT EXISTS idx_sync_leases_start ON sync_leases(start_seq)",
      );
      this.ctx.storage.sql.exec(
        "CREATE INDEX IF NOT EXISTS idx_sync_leases_expires ON sync_leases(expires_at)",
      );
      this.ctx.storage.sql.exec(
        "CREATE TABLE IF NOT EXISTS pending_broadcasts (seq INTEGER PRIMARY KEY, event_json TEXT NOT NULL)",
      );
    });
  }

  private pruneExpiredLeasesSync(now: number): boolean {
    const cursor = this.ctx.storage.sql.exec(
      "DELETE FROM sync_leases WHERE expires_at <= ?",
      now,
    );
    return cursor.rowsWritten > 0;
  }

  private getMinPendingStartSeqSync(): number | null {
    const row = this.ctx.storage.sql
      .exec<{ min_seq: number | null }>("SELECT MIN(start_seq) AS min_seq FROM sync_leases")
      .one();
    return row.min_seq ?? null;
  }

  private readCommittedSeqSync(): number {
    const stateRow = this.ctx.storage.sql
      .exec<{ last_seq: number }>("SELECT last_seq FROM sync_state WHERE id = 1")
      .one();
    const minPending = this.getMinPendingStartSeqSync();
    if (minPending === null) {
      return stateRow.last_seq;
    }
    return Math.max(0, minPending - 1);
  }

  private stageAndDrainBroadcastsSync(newEvents: SyncBroadcastEvent[]): SyncBroadcastEvent[] {
    const minPending = this.getMinPendingStartSeqSync();
    const readyNew: SyncBroadcastEvent[] = [];
    for (const event of newEvents) {
      if (minPending === null || event.seq < minPending) {
        readyNew.push(event);
      } else {
        this.ctx.storage.sql.exec(
          "INSERT INTO pending_broadcasts (seq, event_json) VALUES (?, ?) ON CONFLICT(seq) DO UPDATE SET event_json = excluded.event_json",
          event.seq,
          JSON.stringify(event),
        );
      }
    }

    const storedRows =
      minPending === null
        ? this.ctx.storage.sql
            .exec<{ seq: number; event_json: string }>(
              "SELECT seq, event_json FROM pending_broadcasts ORDER BY seq ASC",
            )
            .toArray()
        : this.ctx.storage.sql
            .exec<{ seq: number; event_json: string }>(
              "SELECT seq, event_json FROM pending_broadcasts WHERE seq < ? ORDER BY seq ASC",
              minPending,
            )
            .toArray();

    if (storedRows.length > 0) {
      if (minPending === null) {
        this.ctx.storage.sql.exec("DELETE FROM pending_broadcasts");
      } else {
        this.ctx.storage.sql.exec("DELETE FROM pending_broadcasts WHERE seq < ?", minPending);
      }
    }

    const readyEvents: SyncBroadcastEvent[] = [];
    for (const row of storedRows) {
      try {
        readyEvents.push(JSON.parse(row.event_json) as SyncBroadcastEvent);
      } catch {
      }
    }
    readyEvents.push(...readyNew);
    readyEvents.sort((a, b) => a.seq - b.seq);
    return readyEvents;
  }

  private deliverEvents(list: SyncBroadcastEvent[]): void {
    if (list.length === 0) {
      return;
    }
    const sockets = this.ctx.getWebSockets();
    if (sockets.length === 0) {
      return;
    }
    for (const ws of sockets) {
      const attachment = ws.deserializeAttachment() as WsAttachment | null;
      const folderScope = attachment ? attachment.folderScope : [];
      for (const event of list) {
        const decision = shouldDeliverToSocket(folderScope, event);
        if (!decision.deliver) {
          continue;
        }
        const message = JSON.stringify({
          seq: event.seq,
          entity_type: event.entity_type,
          entity_id: event.entity_id,
          op: decision.op,
        });
        try {
          ws.send(message);
        } catch {
          try {
            ws.close(1011, "Send failed");
          } catch {
          }
        }
      }
    }
  }

  async allocateSeq(count: number = 1): Promise<{ start_seq: number; end_seq: number }> {
    if (!Number.isInteger(count) || count < 1 || count > 1000) {
      throw new Error("count must be an integer between 1 and 1000");
    }
    const row = this.ctx.storage.sql
      .exec<{ last_seq: number }>(
        "UPDATE sync_state SET last_seq = last_seq + ? WHERE id = 1 RETURNING last_seq",
        count,
      )
      .one();
    return {
      start_seq: row.last_seq - count + 1,
      end_seq: row.last_seq,
    };
  }

  async leaseSeq(count: number = 1, ttlMs: number = DEFAULT_LEASE_TTL_MS): Promise<SyncSeqLease> {
    if (!Number.isInteger(count) || count < 1 || count > 1000) {
      throw new Error("count must be an integer between 1 and 1000");
    }
    if (!Number.isInteger(ttlMs) || ttlMs < MIN_LEASE_TTL_MS || ttlMs > MAX_LEASE_TTL_MS) {
      throw new Error("ttlMs out of range");
    }
    const now = Date.now();
    const leaseId = crypto.randomUUID();
    const { startSeq, endSeq, readyEvents } = this.ctx.storage.transactionSync(() => {
      const pruned = this.pruneExpiredLeasesSync(now);
      const row = this.ctx.storage.sql
        .exec<{ last_seq: number }>(
          "UPDATE sync_state SET last_seq = last_seq + ? WHERE id = 1 RETURNING last_seq",
          count,
        )
        .one();
      const nextStartSeq = row.last_seq - count + 1;
      const nextEndSeq = row.last_seq;
      this.ctx.storage.sql.exec(
        "INSERT INTO sync_leases (lease_id, start_seq, end_seq, expires_at) VALUES (?, ?, ?, ?)",
        leaseId,
        nextStartSeq,
        nextEndSeq,
        now + ttlMs,
      );
      const ready = pruned ? this.stageAndDrainBroadcastsSync([]) : [];
      return { startSeq: nextStartSeq, endSeq: nextEndSeq, readyEvents: ready };
    });
    this.deliverEvents(readyEvents);
    return {
      lease_id: leaseId,
      start_seq: startSeq,
      end_seq: endSeq,
    };
  }

  async commitLease(
    leaseId: string,
    events: SyncBroadcastEvent | SyncBroadcastEvent[] = [],
  ): Promise<{ committed_seq: number }> {
    const list = Array.isArray(events) ? events : [events];
    const now = Date.now();
    const { committedSeq, readyEvents } = this.ctx.storage.transactionSync(() => {
      this.pruneExpiredLeasesSync(now);
      this.ctx.storage.sql.exec("DELETE FROM sync_leases WHERE lease_id = ?", leaseId);
      const ready = this.stageAndDrainBroadcastsSync(list);
      const committed = this.readCommittedSeqSync();
      return { committedSeq: committed, readyEvents: ready };
    });
    this.deliverEvents(readyEvents);
    return { committed_seq: committedSeq };
  }

  async releaseLease(leaseId: string): Promise<{ committed_seq: number }> {
    return this.commitLease(leaseId, []);
  }

  async getLastSeq(): Promise<number> {
    const row = this.ctx.storage.sql
      .exec<{ last_seq: number }>("SELECT last_seq FROM sync_state WHERE id = 1")
      .one();
    return row.last_seq;
  }

  async getCommittedSeq(): Promise<number> {
    const now = Date.now();
    const { committedSeq, readyEvents } = this.ctx.storage.transactionSync(() => {
      const pruned = this.pruneExpiredLeasesSync(now);
      const ready = pruned ? this.stageAndDrainBroadcastsSync([]) : [];
      const committed = this.readCommittedSeqSync();
      return { committedSeq: committed, readyEvents: ready };
    });
    this.deliverEvents(readyEvents);
    return committedSeq;
  }

  async broadcast(events: SyncBroadcastEvent | SyncBroadcastEvent[]): Promise<void> {
    const list = Array.isArray(events) ? events : [events];
    if (list.length === 0) {
      return;
    }
    const now = Date.now();
    const readyEvents = this.ctx.storage.transactionSync(() => {
      this.pruneExpiredLeasesSync(now);
      return this.stageAndDrainBroadcastsSync(list);
    });
    this.deliverEvents(readyEvents);
  }

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);

    if (url.pathname === "/ws") {
      const upgradeHeader = request.headers.get("Upgrade");
      if (!upgradeHeader || upgradeHeader.toLowerCase() !== "websocket") {
        return new Response("Expected Upgrade: websocket", {
          status: 426,
          headers: { Upgrade: "websocket" },
        });
      }
      const folderScope = parseFolderScopeHeader(request.headers.get("X-Typica-Folder-Scope"));
      const tokenId = request.headers.get("X-Typica-Token-Id") ?? "";
      const pair = new WebSocketPair();
      const client = pair[0];
      const server = pair[1];
      this.ctx.acceptWebSocket(server);
      server.serializeAttachment({ folderScope, tokenId } satisfies WsAttachment);
      return new Response(null, { status: 101, webSocket: client });
    }

    if (url.pathname === "/seq" && request.method === "GET") {
      const [lastSeq, committedSeq] = await Promise.all([
        this.getLastSeq(),
        this.getCommittedSeq(),
      ]);
      return Response.json({ last_seq: lastSeq, committed_seq: committedSeq });
    }

    if (url.pathname === "/seq" && request.method === "POST") {
      let count = 1;
      const rawText = await request.text();
      if (rawText.trim().length > 0) {
        let parsed: unknown;
        try {
          parsed = JSON.parse(rawText);
        } catch {
          return Response.json({ error: "Invalid JSON body" }, { status: 400 });
        }
        if (parsed !== null && typeof parsed === "object" && "count" in parsed) {
          const candidate = (parsed as { count: unknown }).count;
          if (typeof candidate !== "number" || !Number.isInteger(candidate) || candidate < 1 || candidate > 1000) {
            return Response.json({ error: "count must be an integer between 1 and 1000" }, { status: 400 });
          }
          count = candidate;
        }
      }
      const allocated = await this.allocateSeq(count);
      return Response.json({
        start_seq: allocated.start_seq,
        end_seq: allocated.end_seq,
        seq: allocated.end_seq,
      });
    }

    if (url.pathname === "/broadcast" && request.method === "POST") {
      let parsed: unknown;
      try {
        parsed = await request.json();
      } catch {
        return Response.json({ error: "Invalid JSON body" }, { status: 400 });
      }
      if (
        !parsed ||
        (!Array.isArray(parsed) && typeof parsed !== "object")
      ) {
        return Response.json({ error: "Invalid broadcast payload" }, { status: 400 });
      }
      await this.broadcast(parsed as SyncBroadcastEvent | SyncBroadcastEvent[]);
      return Response.json({ ok: true });
    }

    return new Response("Not found", { status: 404 });
  }

  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    if (typeof message !== "string") {
      return;
    }
    if (message === "ping") {
      try {
        ws.send(JSON.stringify({ type: "pong", last_seq: await this.getCommittedSeq() }));
      } catch {
      }
      return;
    }
    try {
      const parsed: unknown = JSON.parse(message);
      if (
        parsed !== null &&
        typeof parsed === "object" &&
        (parsed as { type?: unknown }).type === "ping"
      ) {
        ws.send(JSON.stringify({ type: "pong", last_seq: await this.getCommittedSeq() }));
      }
    } catch {
    }
  }

  async webSocketClose(
    ws: WebSocket,
    code: number,
    reason: string,
    _wasClean: boolean,
  ): Promise<void> {
    try {
      ws.close(safeCloseCode(code), reason);
    } catch {
    }
  }

  async webSocketError(ws: WebSocket, _error: unknown): Promise<void> {
    try {
      ws.close(1011, "WebSocket error");
    } catch {
    }
  }
}
