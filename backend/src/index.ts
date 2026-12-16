import { Hono, type Context } from "hono";
import { processAiQueueBatch } from "./ai/pipeline";
import type { AppEnv } from "./auth/index";
import { aiRoutes } from "./routes/ai";
import { authRoutes } from "./routes/auth";
import { blobRoutes } from "./routes/blobs";
import { configRoutes } from "./routes/config";
import { folderRoutes } from "./routes/folders";
import { graphRoutes } from "./routes/graph";
import { itemRoutes } from "./routes/items";
import { mcpRoutes } from "./routes/mcp";
import { oauthRoutes, oauthWellKnownRoutes } from "./routes/oauth";
import { searchRoutes } from "./routes/search";
import { publicShareRoutes, shareApiRoutes } from "./routes/shares";
import { syncRoutes } from "./routes/sync";
import { tagRoutes } from "./routes/tags";
import { SyncHub } from "./sync/hub";

export type { AppEnv };
export { SyncHub };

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

async function handleHealth(c: Context<AppEnv>) {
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
}

app.get("/health", handleHealth);
app.get("/v1/health", handleHealth);

app.route("/.well-known", oauthWellKnownRoutes);
app.route("/oauth", oauthRoutes);
app.route("/v1/auth", authRoutes);
app.route("/v1/folders", folderRoutes);
app.route("/v1/tags", tagRoutes);
app.route("/v1/items", itemRoutes);
app.route("/v1/search", searchRoutes);
app.route("/v1/ai", aiRoutes);
app.route("/v1/graph", graphRoutes);
app.route("/v1/blobs", blobRoutes);
app.route("/v1/config", configRoutes);
app.route("/v1/shares", shareApiRoutes);
app.route("/s", publicShareRoutes);
app.route("/mcp", mcpRoutes);
app.route("/v1/sync", syncRoutes);

export default {
  fetch: app.fetch,
  async queue(
    batch: MessageBatch<unknown>,
    env: Cloudflare.Env,
    _ctx: ExecutionContext,
  ): Promise<void> {
    await processAiQueueBatch(batch, env);
  },
} satisfies ExportedHandler<Cloudflare.Env>;
