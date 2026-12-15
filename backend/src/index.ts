import { DurableObject } from "cloudflare:workers";
import { Hono } from "hono";
import type { AppEnv } from "./auth/index";
import { authRoutes } from "./routes/auth";

export type { AppEnv };

export const app = new Hono<AppEnv>();

app.onError((error, c) => {
  console.error(
    JSON.stringify({
      message: "unhandled error",
      path: new URL(c.req.url).pathname,
      error: error instanceof Error ? error.message : String(error),
    }),
  );
  return c.json({ error: "Internal server error" }, 500);
});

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

app.route("/v1/auth", authRoutes);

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
