declare namespace Cloudflare {
  interface Env {
    DB: D1Database;
    BLOBS: R2Bucket;
    SYNC_HUB: DurableObjectNamespace<import("./index").SyncHub>;
    AI_QUEUE: Queue<unknown>;
    VEC: Vectorize;
    AI: Ai;
  }

  interface GlobalProps {
    mainModule: typeof import("./index");
    durableNamespaces: "SyncHub";
  }
}
