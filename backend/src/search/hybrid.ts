import { z } from "zod";
import { createCloudflareAiProviders, type AiProviders } from "../ai/providers";
import { isFolderAllowed, type AuthContext } from "../auth/index";
import { buildFtsMatchQuery, extractCjkBigrams } from "../lib/fts";
import { ITEM_KINDS } from "../lib/http";

export class SearchForbiddenError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "SearchForbiddenError";
  }
}

export class SearchValidationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "SearchValidationError";
  }
}

const kindFilterSchema = z.union([
  z.enum(ITEM_KINDS),
  z.array(z.enum(ITEM_KINDS)).min(1).max(20),
]);

const dateRangeSchema = z.object({
  from: z.union([z.number(), z.string()]).optional(),
  to: z.union([z.number(), z.string()]).optional(),
  field: z.enum(["created_at", "updated_at"]).default("updated_at"),
});

const nestedFiltersSchema = z.object({
  kind: kindFilterSchema.optional(),
  folder_id: z.string().trim().min(1).max(128).optional(),
  folder: z.string().trim().min(1).max(128).optional(),
  tags: z.array(z.string().trim().min(1).max(128)).max(50).optional(),
  date_range: dateRangeSchema.optional(),
});

export const searchQuerySchema = z.object({
  query: z.string().trim().min(1).max(2000),
  mode: z.enum(["hybrid", "keyword", "semantic"]).default("hybrid"),
  kind: kindFilterSchema.optional(),
  folder_id: z.string().trim().min(1).max(128).optional(),
  folder: z.string().trim().min(1).max(128).optional(),
  tags: z.array(z.string().trim().min(1).max(128)).max(50).optional(),
  date_range: dateRangeSchema.optional(),
  filters: nestedFiltersSchema.optional(),
  limit: z.number().int().min(1).max(100).default(20),
  offset: z.number().int().min(0).default(0),
  rrf_k: z.number().int().min(1).max(1000).default(60),
});

export type SearchQueryInput = z.infer<typeof searchQuerySchema>;

type NormalizedFilters = {
  kinds: string[] | null;
  folderId: string | null;
  tags: string[];
  dateField: "created_at" | "updated_at";
  dateFrom: number | null;
  dateTo: number | null;
};

type SearchCandidateRow = {
  id: string;
  folder_id: string | null;
  kind: string;
  mime_type: string;
  title: string;
  content_inline: string | null;
  extracted_text: string | null;
  created_at: number;
  updated_at: number;
};

export type HybridSearchResultItem = {
  item_id: string;
  title: string;
  kind: string;
  mime_type: string;
  folder_id: string | null;
  snippet: string;
  score: number;
  fts_rank: number | null;
  vector_rank: number | null;
  vector_score: number | null;
  tags: string[];
  created_at: number;
  updated_at: number;
};

export type HybridSearchResponse = {
  query: string;
  mode_requested: "hybrid" | "keyword" | "semantic";
  mode_used: "hybrid" | "fts5_only" | "semantic_only";
  degraded: boolean;
  total: number;
  limit: number;
  offset: number;
  results: HybridSearchResultItem[];
};

function parseTimestamp(value: number | string | undefined, label: string): number | null {
  if (value === undefined) {
    return null;
  }
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      throw new SearchValidationError(`Invalid date_range.${label}`);
    }
    return value;
  }
  const parsed = Date.parse(value);
  if (Number.isNaN(parsed)) {
    throw new SearchValidationError(`Invalid date_range.${label}`);
  }
  return parsed;
}

function normalizeFilters(input: SearchQueryInput): NormalizedFilters {
  const rawKind = input.kind ?? input.filters?.kind;
  const kinds = rawKind === undefined ? null : Array.isArray(rawKind) ? Array.from(new Set(rawKind)) : [rawKind];
  const folderId = input.folder_id ?? input.folder ?? input.filters?.folder_id ?? input.filters?.folder ?? null;
  const tags = Array.from(new Set(input.tags ?? input.filters?.tags ?? []));
  const rawDate = input.date_range ?? input.filters?.date_range;
  const dateField = rawDate?.field ?? "updated_at";
  const dateFrom = parseTimestamp(rawDate?.from, "from");
  const dateTo = parseTimestamp(rawDate?.to, "to");

  if (dateFrom !== null && dateTo !== null && dateFrom > dateTo) {
    throw new SearchValidationError("date_range.from must be <= date_range.to");
  }

  return {
    kinds,
    folderId,
    tags,
    dateField,
    dateFrom,
    dateTo,
  };
}

function buildVectorMetadataFilter(
  auth: AuthContext,
  filters: NormalizedFilters,
): VectorizeVectorMetadataFilter | undefined {
  const filter: VectorizeVectorMetadataFilter = {};

  if (filters.folderId !== null) {
    filter.folder_id = filters.folderId;
  } else if (auth.folderScope !== null && auth.folderScope.length === 1) {
    filter.folder_id = auth.folderScope[0];
  }

  if (filters.kinds !== null && filters.kinds.length > 0) {
    filter.kind = filters.kinds.length === 1 ? filters.kinds[0] : { $in: filters.kinds };
  }

  return Object.keys(filter).length > 0 ? filter : undefined;
}

function buildFilterSql(
  auth: AuthContext,
  filters: NormalizedFilters,
): { empty: boolean; whereSql: string; bindings: Array<string | number> } {
  const conditions: string[] = [
    "i.deleted_at IS NULL",
    "i.encryption_mode = 'none'",
    "(i.folder_id IS NULL OR NOT EXISTS (WITH RECURSIVE vault_folders(id) AS (SELECT id FROM folders WHERE is_vault = 1 UNION SELECT f.id FROM folders f JOIN vault_folders vf ON f.parent_id = vf.id) SELECT 1 FROM vault_folders vf WHERE vf.id = i.folder_id))",
  ];
  const bindings: Array<string | number> = [];

  if (filters.folderId !== null) {
    conditions.push("i.folder_id = ?");
    bindings.push(filters.folderId);
  } else if (auth.folderScope !== null) {
    if (auth.folderScope.length === 0) {
      return { empty: true, whereSql: "", bindings: [] };
    }
    const placeholders = auth.folderScope.map(() => "?").join(", ");
    conditions.push(`i.folder_id IN (${placeholders})`);
    bindings.push(...auth.folderScope);
  }

  if (filters.kinds !== null && filters.kinds.length > 0) {
    const placeholders = filters.kinds.map(() => "?").join(", ");
    conditions.push(`i.kind IN (${placeholders})`);
    bindings.push(...filters.kinds);
  }

  for (const tag of filters.tags) {
    conditions.push(
      "EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = i.id AND (t.id = ? OR t.name = ?) AND t.deleted_at IS NULL)",
    );
    bindings.push(tag, tag);
  }

  const dateCol = filters.dateField === "created_at" ? "i.created_at" : "i.updated_at";
  if (filters.dateFrom !== null) {
    conditions.push(`${dateCol} >= ?`);
    bindings.push(filters.dateFrom);
  }
  if (filters.dateTo !== null) {
    conditions.push(`${dateCol} <= ?`);
    bindings.push(filters.dateTo);
  }

  return {
    empty: false,
    whereSql: conditions.join(" AND "),
    bindings,
  };
}

function buildSearchSnippet(row: SearchCandidateRow, query: string): string {
  const sources = [row.content_inline, row.extracted_text, row.title].filter(
    (s): s is string => typeof s === "string" && s.trim().length > 0,
  );
  if (sources.length === 0) {
    return "";
  }

  const needles: string[] = [];
  const trimmed = query.trim();
  if (trimmed.length > 0) {
    needles.push(trimmed);
    for (const part of trimmed.split(/\s+/)) {
      if (part.length > 0) {
        needles.push(part);
      }
    }
    for (const bigram of extractCjkBigrams(trimmed)) {
      needles.push(bigram);
    }
  }

  for (const source of sources) {
    const normalized = source.replace(/\s+/g, " ").trim();
    const lower = normalized.toLowerCase();
    for (const needle of needles) {
      const idx = lower.indexOf(needle.toLowerCase());
      if (idx !== -1) {
        if (normalized.length <= 180) {
          return normalized;
        }
        const start = Math.max(0, idx - 60);
        const end = Math.min(normalized.length, start + 180);
        const prefix = start > 0 ? "..." : "";
        const suffix = end < normalized.length ? "..." : "";
        return `${prefix}${normalized.slice(start, end)}${suffix}`;
      }
    }
  }

  const fallback = sources[0].replace(/\s+/g, " ").trim();
  return fallback.length <= 180 ? fallback : `${fallback.slice(0, 180)}...`;
}

async function loadTagsForItems(
  db: D1Database,
  itemIds: string[],
): Promise<Map<string, string[]>> {
  const map = new Map<string, string[]>();
  if (itemIds.length === 0) {
    return map;
  }
  const placeholders = itemIds.map(() => "?").join(", ");
  const rows = await db
    .prepare(
      `SELECT it.item_id, t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id IN (${placeholders}) AND t.deleted_at IS NULL ORDER BY t.name ASC`,
    )
    .bind(...itemIds)
    .all<{ item_id: string; name: string }>();

  for (const row of rows.results) {
    const list = map.get(row.item_id);
    if (list) {
      list.push(row.name);
    } else {
      map.set(row.item_id, [row.name]);
    }
  }
  return map;
}

export async function executeHybridSearch(
  env: Cloudflare.Env,
  auth: AuthContext,
  input: SearchQueryInput,
  providerOverrides?: Partial<AiProviders>,
): Promise<HybridSearchResponse> {
  const filters = normalizeFilters(input);
  if (filters.folderId !== null && !isFolderAllowed(auth, filters.folderId)) {
    throw new SearchForbiddenError("Folder access denied");
  }

  const filterSql = buildFilterSql(auth, filters);
  if (filterSql.empty) {
    return {
      query: input.query,
      mode_requested: input.mode,
      mode_used: input.mode === "keyword" ? "fts5_only" : input.mode === "semantic" ? "semantic_only" : "hybrid",
      degraded: false,
      total: 0,
      limit: input.limit,
      offset: input.offset,
      results: [],
    };
  }

  const candidateCap = Math.min(200, Math.max(50, (input.offset + input.limit) * 4));
  const ftsHits = new Map<string, { rank: number; row: SearchCandidateRow }>();
  const vecHits = new Map<string, { rank: number; score: number; row: SearchCandidateRow }>();

  let ftsActive = false;
  if (input.mode !== "semantic") {
    const matchExpr = buildFtsMatchQuery(input.query);
    if (matchExpr) {
      ftsActive = true;
      const rows = await env.DB.prepare(
        `SELECT i.id, i.folder_id, i.kind, i.mime_type, i.title, i.content_inline, i.extracted_text, i.created_at, i.updated_at FROM items_fts JOIN items i ON i.id = items_fts.item_id WHERE items_fts MATCH ? AND ${filterSql.whereSql} ORDER BY bm25(items_fts) ASC, i.updated_at DESC LIMIT ?`,
      )
        .bind(matchExpr, ...filterSql.bindings, candidateCap)
        .all<SearchCandidateRow>();

      rows.results.forEach((row, index) => {
        ftsHits.set(row.id, { rank: index + 1, row });
      });
    }
  }

  let vectorAvailable = false;
  if (input.mode !== "keyword") {
    try {
      const providers = createCloudflareAiProviders(env, providerOverrides);
      const embeddings = await providers.embedTexts([input.query]);
      const queryVector = embeddings[0];
      if (Array.isArray(queryVector) && queryVector.length > 0) {
        const vectorFilter = buildVectorMetadataFilter(auth, filters);
        const queryOptions: VectorizeQueryOptions = {
          topK: Math.min(100, candidateCap),
          returnMetadata: "all",
        };
        if (vectorFilter) {
          queryOptions.filter = vectorFilter;
        }
        const matchesRes = await providers.queryVectors(queryVector, queryOptions);
        vectorAvailable = true;

        const bestScoreByItem = new Map<string, number>();
        for (const match of matchesRes.matches ?? []) {
          const metaItemId =
            match.metadata && typeof match.metadata.item_id === "string"
              ? match.metadata.item_id
              : "";
          const itemId = metaItemId.length > 0 ? metaItemId : match.id.split("#", 1)[0] ?? "";
          if (!itemId) {
            continue;
          }
          const prev = bestScoreByItem.get(itemId);
          if (prev === undefined || match.score > prev) {
            bestScoreByItem.set(itemId, match.score);
          }
        }

        const candidateIds = Array.from(bestScoreByItem.keys());
        if (candidateIds.length > 0) {
          const idPlaceholders = candidateIds.map(() => "?").join(", ");
          const verifiedRows = await env.DB.prepare(
            `SELECT i.id, i.folder_id, i.kind, i.mime_type, i.title, i.content_inline, i.extracted_text, i.created_at, i.updated_at FROM items i WHERE i.id IN (${idPlaceholders}) AND ${filterSql.whereSql}`,
          )
            .bind(...candidateIds, ...filterSql.bindings)
            .all<SearchCandidateRow>();

          const sortedVerified = verifiedRows.results
            .map((row) => ({
              row,
              score: bestScoreByItem.get(row.id) ?? 0,
            }))
            .sort((a, b) => b.score - a.score || b.row.updated_at - a.row.updated_at);

          sortedVerified.forEach((entry, idx) => {
            vecHits.set(entry.row.id, {
              rank: idx + 1,
              score: entry.score,
              row: entry.row,
            });
          });
        }
      }
    } catch {
      vectorAvailable = false;
    }
  }

  const degraded = input.mode !== "keyword" && !vectorAvailable;
  const modeUsed: HybridSearchResponse["mode_used"] =
    input.mode === "keyword"
      ? "fts5_only"
      : input.mode === "semantic"
        ? "semantic_only"
        : vectorAvailable
          ? "hybrid"
          : "fts5_only";

  const mergedIds = new Set<string>([...ftsHits.keys(), ...vecHits.keys()]);
  if (!ftsActive && input.mode === "keyword") {
    mergedIds.clear();
  }

  const k = input.rrf_k;
  const fused = Array.from(mergedIds)
    .map((itemId) => {
      const ftsHit = ftsHits.get(itemId);
      const vecHit = vecHits.get(itemId);
      const row = ftsHit?.row ?? vecHit!.row;
      const ftsRank = ftsHit ? ftsHit.rank : null;
      const vecRank = vecHit ? vecHit.rank : null;
      const score =
        (ftsRank !== null ? 1 / (k + ftsRank) : 0) +
        (vecRank !== null ? 1 / (k + vecRank) : 0);

      return {
        row,
        score,
        ftsRank,
        vecRank,
        vecScore: vecHit ? vecHit.score : null,
      };
    })
    .sort(
      (a, b) =>
        b.score - a.score ||
        b.row.updated_at - a.row.updated_at ||
        a.row.id.localeCompare(b.row.id),
    );

  const page = fused.slice(input.offset, input.offset + input.limit);
  const tagMap = await loadTagsForItems(
    env.DB,
    page.map((entry) => entry.row.id),
  );

  return {
    query: input.query,
    mode_requested: input.mode,
    mode_used: modeUsed,
    degraded,
    total: fused.length,
    limit: input.limit,
    offset: input.offset,
    results: page.map((entry) => ({
      item_id: entry.row.id,
      title: entry.row.title,
      kind: entry.row.kind,
      mime_type: entry.row.mime_type,
      folder_id: entry.row.folder_id,
      snippet: buildSearchSnippet(entry.row, input.query),
      score: Number(entry.score.toFixed(8)),
      fts_rank: entry.ftsRank,
      vector_rank: entry.vecRank,
      vector_score: entry.vecScore !== null ? Number(entry.vecScore.toFixed(6)) : null,
      tags: tagMap.get(entry.row.id) ?? [],
      created_at: entry.row.created_at,
      updated_at: entry.row.updated_at,
    })),
  };
}
