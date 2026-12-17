import { Hono } from "hono";
import {
  isFolderAllowed,
  requireAuth,
  requireFolderAccess,
  requireScopes,
  type AppEnv,
} from "../auth/index";

type GraphNodeRow = {
  id: string;
  title: string;
  kind: string;
  folder_id: string | null;
  pinned: number;
  updated_at: number;
};

type GraphEdgeRow = {
  source_item_id: string;
  target_item_id: string;
  link_type: string;
  context_snippet: string | null;
};

export const graphRoutes = new Hono<AppEnv>();

graphRoutes.get(
  "/",
  requireAuth(),
  requireScopes("items:read"),
  requireFolderAccess({ allowUnscoped: true }),
  async (c) => {
    const auth = c.get("auth");
    const folderIdFilter = c.req.query("folder_id")?.trim();

    if (auth.folderScope !== null && folderIdFilter && !isFolderAllowed(auth, folderIdFilter)) {
      return c.json({ error: "Forbidden", message: "Folder access denied" }, 403);
    }

    const conditions = [
      "deleted_at IS NULL",
      "encryption_mode = 'none'",
      "(folder_id IS NULL OR NOT EXISTS (WITH RECURSIVE vault_folders(id) AS (SELECT id FROM folders WHERE is_vault = 1 UNION SELECT f.id FROM folders f JOIN vault_folders vf ON f.parent_id = vf.id) SELECT 1 FROM vault_folders vf WHERE vf.id = items.folder_id))",
    ];
    const bindings: string[] = [];

    if (folderIdFilter) {
      conditions.push("folder_id = ?");
      bindings.push(folderIdFilter);
    } else if (auth.folderScope !== null) {
      if (auth.folderScope.length === 0) {
        return c.json({ nodes: [], edges: [] });
      }
      const placeholders = auth.folderScope.map(() => "?").join(", ");
      conditions.push(`folder_id IN (${placeholders})`);
      bindings.push(...auth.folderScope);
    }

    const nodeRows = await c.env.DB.prepare(
      `SELECT id, title, kind, folder_id, pinned, updated_at FROM items WHERE ${conditions.join(" AND ")} ORDER BY updated_at DESC`,
    )
      .bind(...bindings)
      .all<GraphNodeRow>();

    const allowedNodeIds = new Set(nodeRows.results.map((node) => node.id));
    if (allowedNodeIds.size === 0) {
      return c.json({ nodes: [], edges: [] });
    }

    const edgeRows = await c.env.DB.prepare(
      "SELECT source_item_id, target_item_id, link_type, context_snippet FROM item_links",
    ).all<GraphEdgeRow>();

    const edges = edgeRows.results
      .filter(
        (edge) =>
          allowedNodeIds.has(edge.source_item_id) && allowedNodeIds.has(edge.target_item_id),
      )
      .map((edge) => ({
        source: edge.source_item_id,
        target: edge.target_item_id,
        link_type: edge.link_type,
        context_snippet: edge.context_snippet,
      }));

    return c.json({
      nodes: nodeRows.results.map((node) => ({
        id: node.id,
        title: node.title,
        kind: node.kind,
        folder_id: node.folder_id,
        pinned: node.pinned === 1,
        updated_at: node.updated_at,
      })),
      edges,
    });
  },
);
