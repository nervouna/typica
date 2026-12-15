export type FtsItemInput = {
  id: string;
  title: string;
  content_inline: string | null;
  extracted_text: string | null;
  encryption_mode: string;
  deleted_at: number | null;
};

export async function loadItemTagNames(db: D1Database, itemId: string): Promise<string[]> {
  const rows = await db
    .prepare(
      "SELECT t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ? AND t.deleted_at IS NULL ORDER BY t.name ASC",
    )
    .bind(itemId)
    .all<{ name: string }>();
  return rows.results.map((r) => r.name);
}

export async function buildFtsSyncStatements(
  db: D1Database,
  item: FtsItemInput,
  tagNames?: string[],
): Promise<D1PreparedStatement[]> {
  const statements: D1PreparedStatement[] = [
    db.prepare("DELETE FROM items_fts WHERE item_id = ?").bind(item.id),
  ];

  if (item.encryption_mode !== "none" || item.deleted_at !== null) {
    return statements;
  }

  const resolvedTags = tagNames ?? (await loadItemTagNames(db, item.id));
  statements.push(
    db
      .prepare(
        "INSERT INTO items_fts (item_id, title, content, extracted_text, tags) VALUES (?, ?, ?, ?, ?)",
      )
      .bind(
        item.id,
        item.title,
        item.content_inline ?? "",
        item.extracted_text ?? "",
        resolvedTags.join(" "),
      ),
  );

  return statements;
}

export function buildFtsMatchQuery(raw: string): string | null {
  const tokens = raw
    .trim()
    .split(/\s+/)
    .map((token) => token.replace(/"/g, "").trim())
    .filter((token) => token.length > 0);
  if (tokens.length === 0) {
    return null;
  }
  return tokens.map((token) => `"${token}"`).join(" ");
}
