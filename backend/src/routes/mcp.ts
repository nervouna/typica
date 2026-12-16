import { Hono } from "hono";
import { ulid } from "ulidx";
import { requireAuth, type AppEnv } from "../auth/index";
import { handleMcpJsonRpcRequest, type JsonRpcResponse } from "../mcp/server";

export const mcpRoutes = new Hono<AppEnv>();

mcpRoutes.use("*", async (c, next) => {
  await next();
  if (c.res.status === 401) {
    const origin = new URL(c.req.url).origin;
    c.header(
      "WWW-Authenticate",
      `Bearer resource_metadata="${origin}/.well-known/oauth-protected-resource"`,
    );
  }
});

mcpRoutes.post("/", requireAuth(), async (c) => {
  const auth = c.get("auth");
  let payload: unknown;
  try {
    payload = await c.req.json();
  } catch {
    return c.json(
      {
        jsonrpc: "2.0",
        id: null,
        error: { code: -32700, message: "Parse error" },
      },
      400,
    );
  }

  const existingSessionId = c.req.header("Mcp-Session-Id")?.trim();
  const isInitialize =
    !Array.isArray(payload) &&
    payload !== null &&
    typeof payload === "object" &&
    (payload as Record<string, unknown>).method === "initialize";

  const sessionId = existingSessionId && existingSessionId.length > 0 ? existingSessionId : ulid();
  if (isInitialize || (existingSessionId && existingSessionId.length > 0)) {
    c.header("Mcp-Session-Id", sessionId);
  }

  const acceptHeader = (c.req.header("Accept") ?? "").toLowerCase();
  const preferSse =
    acceptHeader.includes("text/event-stream") && !acceptHeader.includes("application/json");

  if (Array.isArray(payload)) {
    if (payload.length === 0) {
      return c.json(
        {
          jsonrpc: "2.0",
          id: null,
          error: { code: -32600, message: "Invalid Request: empty batch" },
        },
        400,
      );
    }
    const responses: JsonRpcResponse[] = [];
    for (const item of payload) {
      const res = await handleMcpJsonRpcRequest(c.env, auth, item);
      if (res !== null) {
        responses.push(res);
      }
    }
    if (responses.length === 0) {
      return c.body(null, 202);
    }
    if (preferSse) {
      const body = `event: message\ndata: ${JSON.stringify(responses)}\n\n`;
      return new Response(body, {
        status: 200,
        headers: {
          "Content-Type": "text/event-stream; charset=utf-8",
          "Cache-Control": "no-cache",
          ...(isInitialize || existingSessionId ? { "Mcp-Session-Id": sessionId } : {}),
        },
      });
    }
    return c.json(responses, 200);
  }

  const response = await handleMcpJsonRpcRequest(c.env, auth, payload);
  if (response === null) {
    return c.body(null, 202);
  }

  if (preferSse) {
    const body = `event: message\ndata: ${JSON.stringify(response)}\n\n`;
    return new Response(body, {
      status: 200,
      headers: {
        "Content-Type": "text/event-stream; charset=utf-8",
        "Cache-Control": "no-cache",
        ...(isInitialize || existingSessionId ? { "Mcp-Session-Id": sessionId } : {}),
      },
    });
  }

  return c.json(response, 200);
});

mcpRoutes.get("/", requireAuth(), (c) => {
  const acceptHeader = (c.req.header("Accept") ?? "").toLowerCase();
  if (acceptHeader.includes("text/event-stream")) {
    const stream = new ReadableStream({
      start(controller) {
        controller.enqueue(new TextEncoder().encode(": typica mcp stream ready\n\n"));
        controller.close();
      },
    });
    return new Response(stream, {
      status: 200,
      headers: {
        "Content-Type": "text/event-stream; charset=utf-8",
        "Cache-Control": "no-cache",
      },
    });
  }
  return c.json(
    { error: "Method Not Allowed", message: "Use POST /mcp for JSON-RPC requests" },
    405,
    { Allow: "POST, DELETE" },
  );
});

mcpRoutes.delete("/", requireAuth(), (c) => {
  const sessionId = c.req.header("Mcp-Session-Id")?.trim() ?? null;
  return c.json({ ok: true, session_id: sessionId }, 200);
});
