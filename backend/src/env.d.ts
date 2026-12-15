declare namespace Cloudflare {
  interface Env {
    DB: D1Database;
    BLOBS: R2Bucket;
    SYNC_HUB: DurableObjectNamespace<import("./index").SyncHub>;
    AI_QUEUE: Queue<unknown>;
    VEC: Vectorize;
    AI: Ai;
    SESSION_SECRET?: string;
    BOOTSTRAP_SECRET?: string;
    WEBAUTHN_RP_ID?: string;
    WEBAUTHN_ORIGIN?: string;
    WEBAUTHN_RP_NAME?: string;
    BYOK_AI_API_KEY?: string;
  }

  interface GlobalProps {
    mainModule: typeof import("./index");
    durableNamespaces: "SyncHub";
  }
}
