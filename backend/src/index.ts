import { DurableObject } from "cloudflare:workers";
import { Hono } from "hono";

export type AppEnv = {
  Bindings: Cloudflare.Env;
};

export const app = new Hono<AppEnv>();

app.get("/health", async (c) => {
  try {
    const row = await c.env.DB.prepare("SELECT 1 AS ok").first<{ ok: number }>();
    if (!row || row.ok !== 1) {
      return c.json({ status: "error", d1: "unavailable" }, 503);
    }
    return c.json({ status: "ok", d1: "ok" }, 200);
  } catch (error) {
    console.error(
      JSON.stringify({
        message: "healthcheck failed",
        error: error instanceof Error ? error.message : String(error),
      }),
    );
    return c.json({ status: "error", d1: "unavailable" }, 503);
  }
});

export class SyncHub extends DurableObject<Cloudflare.Env> {
  async fetch(_request: Request): Promise<Response> {
    return new Response("Not implemented", { status: 501 });
  }
}

export default {
  fetch: app.fetch,
  async queue(
    batch: MessageBatch<unknown>,
    _env: Cloudflare.Env,
    _ctx: ExecutionContext,
  ): Promise<void> {
    for (const message of batch.messages) {
      message.ack();
    }
  },
} satisfies ExportedHandler<Cloudflare.Env>;
