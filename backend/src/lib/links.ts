export type ExtractedLink = {
  targetId: string;
  linkType: "reference" | "embed";
  contextSnippet: string;
};

function cleanLinkTarget(rawTarget: string): string {
  const withoutAlias = rawTarget.split("|", 1)[0] ?? "";
  const withoutAnchor = withoutAlias.split("#", 1)[0] ?? "";
  return withoutAnchor.trim();
}

function extractContextSnippet(content: string, matchIndex: number, matchLength: number): string {
  const lineStart = content.lastIndexOf("\n", matchIndex - 1);
  const lineEnd = content.indexOf("\n", matchIndex + matchLength);
  const start = lineStart === -1 ? 0 : lineStart + 1;
  const end = lineEnd === -1 ? content.length : lineEnd;
  const line = content.slice(start, end).trim();
  if (line.length <= 160) {
    return line;
  }
  const relOffset = Math.max(0, matchIndex - start);
  const sliceStart = Math.max(0, relOffset - 60);
  return line.slice(sliceStart, sliceStart + 160);
}

export function extractLinksFromText(content: string): ExtractedLink[] {
  const results = new Map<string, ExtractedLink>();

  const addLink = (targetId: string, linkType: "reference" | "embed", index: number, length: number) => {
    if (!targetId || targetId.length > 128 || /[\s/\\]/.test(targetId)) {
      return;
    }
    const key = `${linkType}:${targetId}`;
    if (!results.has(key)) {
      results.set(key, {
        targetId,
        linkType,
        contextSnippet: extractContextSnippet(content, index, length),
      });
    }
  };

  const wikiRegex = /(!?)\[\[([^\]]+)\]\]/g;
  for (const match of content.matchAll(wikiRegex)) {
    const isEmbed = match[1] === "!";
    const targetId = cleanLinkTarget(match[2] ?? "");
    addLink(targetId, isEmbed ? "embed" : "reference", match.index ?? 0, match[0].length);
  }

  const uriRegex = /typica:\/\/item\/([A-Za-z0-9_-]+)/g;
  for (const match of content.matchAll(uriRegex)) {
    const targetId = (match[1] ?? "").trim();
    addLink(targetId, "reference", match.index ?? 0, match[0].length);
  }

  return Array.from(results.values());
}

async function fetchExistingItemIds(db: D1Database, candidateIds: string[]): Promise<Set<string>> {
  const existing = new Set<string>();
  const chunkSize = 80;
  for (let i = 0; i < candidateIds.length; i += chunkSize) {
    const chunk = candidateIds.slice(i, i + chunkSize);
    const placeholders = chunk.map(() => "?").join(", ");
    const rows = await db
      .prepare(`SELECT id FROM items WHERE id IN (${placeholders}) AND deleted_at IS NULL`)
      .bind(...chunk)
      .all<{ id: string }>();
    for (const row of rows.results) {
      existing.add(row.id);
    }
  }
  return existing;
}

export type ItemLinkPlan = {
  sourceItemId: string;
  links: ExtractedLink[];
};

export async function prepareItemLinkPlan(
  db: D1Database,
  sourceItemId: string,
  encryptionMode: string,
  contentInline: string | null,
): Promise<ItemLinkPlan> {
  if (encryptionMode !== "none" || !contentInline) {
    return { sourceItemId, links: [] };
  }

  const extracted = extractLinksFromText(contentInline).filter(
    (link) => link.targetId !== sourceItemId,
  );
  if (extracted.length === 0) {
    return { sourceItemId, links: [] };
  }

  const uniqueTargets = Array.from(new Set(extracted.map((link) => link.targetId)));
  const existingTargets = await fetchExistingItemIds(db, uniqueTargets);

  return {
    sourceItemId,
    links: extracted.filter((link) => existingTargets.has(link.targetId)),
  };
}

export function buildItemLinkStatementsFromPlan(
  db: D1Database,
  plan: ItemLinkPlan,
  existsCondition?: { sql: string; bindings: Array<string | number | null> },
): D1PreparedStatement[] {
  const statements: D1PreparedStatement[] = [
    existsCondition
      ? db
          .prepare(`DELETE FROM item_links WHERE source_item_id = ? AND ${existsCondition.sql}`)
          .bind(plan.sourceItemId, ...existsCondition.bindings)
      : db.prepare("DELETE FROM item_links WHERE source_item_id = ?").bind(plan.sourceItemId),
  ];

  for (const link of plan.links) {
    statements.push(
      existsCondition
        ? db
            .prepare(
              `INSERT OR IGNORE INTO item_links (source_item_id, target_item_id, link_type, context_snippet) SELECT ?, ?, ?, ? WHERE ${existsCondition.sql}`,
            )
            .bind(
              plan.sourceItemId,
              link.targetId,
              link.linkType,
              link.contextSnippet,
              ...existsCondition.bindings,
            )
        : db
            .prepare(
              "INSERT OR IGNORE INTO item_links (source_item_id, target_item_id, link_type, context_snippet) VALUES (?, ?, ?, ?)",
            )
            .bind(plan.sourceItemId, link.targetId, link.linkType, link.contextSnippet),
    );
  }

  return statements;
}

export async function buildItemLinkStatements(
  db: D1Database,
  sourceItemId: string,
  encryptionMode: string,
  contentInline: string | null,
): Promise<D1PreparedStatement[]> {
  const plan = await prepareItemLinkPlan(db, sourceItemId, encryptionMode, contentInline);
  return buildItemLinkStatementsFromPlan(db, plan);
}
