import { Hono } from "hono";
import { requireAuth, requireScopes, type AppEnv } from "../auth/index";
import { parseJsonBody } from "../lib/http";
import {
  SearchForbiddenError,
  SearchValidationError,
  executeHybridSearch,
  searchQuerySchema,
} from "../search/hybrid";

export const searchRoutes = new Hono<AppEnv>();

searchRoutes.post("/", requireAuth(), requireScopes("search"), async (c) => {
  const auth = c.get("auth");
  const bodyResult = await parseJsonBody(c, searchQuerySchema);
  if (!bodyResult.ok) {
    return bodyResult.response;
  }

  try {
    const result = await executeHybridSearch(c.env, auth, bodyResult.data);
    return c.json(result);
  } catch (error) {
    if (error instanceof SearchForbiddenError) {
      return c.json({ error: "Forbidden", message: error.message }, 403);
    }
    if (error instanceof SearchValidationError) {
      return c.json({ error: error.message }, 400);
    }
    throw error;
  }
});
