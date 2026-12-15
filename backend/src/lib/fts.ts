export type FtsItemInput = {
  id: string;
  title: string;
  content_inline: string | null;
  extracted_text: string | null;
  encryption_mode: string;
  deleted_at: number | null;
};

const CJK_CHAR_REGEX = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u;
const WORD_OR_NUMBER_REGEX = /[\p{L}\p{N}]/u;

type TextSegment = {
  text: string;
  isCjk: boolean;
};

function segmentCjkRuns(input: string): TextSegment[] {
  const segments: TextSegment[] = [];
  let currentText = "";
  let currentIsCjk: boolean | null = null;

  for (const ch of input) {
    const isCjk = CJK_CHAR_REGEX.test(ch);
    if (currentIsCjk === null || currentIsCjk === isCjk) {
      currentText += ch;
      currentIsCjk = isCjk;
    } else {
      segments.push({ text: currentText, isCjk: currentIsCjk });
      currentText = ch;
      currentIsCjk = isCjk;
    }
  }

  if (currentText.length > 0 && currentIsCjk !== null) {
    segments.push({ text: currentText, isCjk: currentIsCjk });
  }

  return segments;
}

export function extractCjkBigrams(input: string): string[] {
  if (!input) {
    return [];
  }
  const bigrams: string[] = [];
  for (const seg of segmentCjkRuns(input)) {
    if (!seg.isCjk) {
      continue;
    }
    const chars = Array.from(seg.text);
    if (chars.length < 2) {
      continue;
    }
    for (let i = 0; i < chars.length - 1; i += 1) {
      bigrams.push(chars[i] + chars[i + 1]);
    }
  }
  return bigrams;
}

export function augmentTextWithCjkBigrams(input: string): string {
  if (!input) {
    return "";
  }
  const bigrams = extractCjkBigrams(input);
  if (bigrams.length === 0) {
    return input;
  }
  return `${input} ${bigrams.join(" ")}`;
}

export async function loadItemTagNames(db: D1Database, itemId: string): Promise<string[]> {
  const rows = await db
    .prepare(
      "SELECT t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id WHERE it.item_id = ? AND t.deleted_at IS NULL ORDER BY t.name ASC",
    )
    .bind(itemId)
    .all<{ name: string }>();
  return rows.results.map((r) => r.name);
}

export type FtsSyncPlan = {
  item: FtsItemInput;
  tagNames: string[] | null;
};

export async function prepareFtsSyncPlan(
  db: D1Database,
  item: FtsItemInput,
  tagNames?: string[],
): Promise<FtsSyncPlan> {
  if (item.encryption_mode !== "none" || item.deleted_at !== null) {
    return { item, tagNames: null };
  }

  const resolvedTags = tagNames ?? (await loadItemTagNames(db, item.id));
  return { item, tagNames: resolvedTags };
}

export function buildFtsSyncStatementsFromPlan(
  db: D1Database,
  plan: FtsSyncPlan,
  existsCondition?: { sql: string; bindings: Array<string | number | null> },
): D1PreparedStatement[] {
  const { item, tagNames } = plan;
  const statements: D1PreparedStatement[] = [
    existsCondition
      ? db
          .prepare(`DELETE FROM items_fts WHERE item_id = ? AND ${existsCondition.sql}`)
          .bind(item.id, ...existsCondition.bindings)
      : db.prepare("DELETE FROM items_fts WHERE item_id = ?").bind(item.id),
  ];

  if (tagNames === null) {
    return statements;
  }

  const title = augmentTextWithCjkBigrams(item.title);
  const content = augmentTextWithCjkBigrams(item.content_inline ?? "");
  const extractedText = augmentTextWithCjkBigrams(item.extracted_text ?? "");
  const tagsText = augmentTextWithCjkBigrams(tagNames.join(" "));

  statements.push(
    existsCondition
      ? db
          .prepare(
            `INSERT INTO items_fts (item_id, title, content, extracted_text, tags) SELECT ?, ?, ?, ?, ? WHERE ${existsCondition.sql}`,
          )
          .bind(
            item.id,
            title,
            content,
            extractedText,
            tagsText,
            ...existsCondition.bindings,
          )
      : db
          .prepare(
            "INSERT INTO items_fts (item_id, title, content, extracted_text, tags) VALUES (?, ?, ?, ?, ?)",
          )
          .bind(
            item.id,
            title,
            content,
            extractedText,
            tagsText,
          ),
  );

  return statements;
}

export async function buildFtsSyncStatements(
  db: D1Database,
  item: FtsItemInput,
  tagNames?: string[],
): Promise<D1PreparedStatement[]> {
  const plan = await prepareFtsSyncPlan(db, item, tagNames);
  return buildFtsSyncStatementsFromPlan(db, plan);
}

export function buildFtsMatchQuery(raw: string): string | null {
  const rawTokens = raw
    .trim()
    .split(/\s+/)
    .map((token) => token.replace(/["*]/g, "").trim())
    .filter((token) => token.length > 0);

  if (rawTokens.length === 0) {
    return null;
  }

  const ftsTerms: string[] = [];
  for (const token of rawTokens) {
    for (const seg of segmentCjkRuns(token)) {
      if (seg.isCjk) {
        const chars = Array.from(seg.text);
        if (chars.length === 1) {
          ftsTerms.push(`"${chars[0]}"*`);
        } else {
          const bigrams: string[] = [];
          for (let i = 0; i < chars.length - 1; i += 1) {
            bigrams.push(`"${chars[i]}${chars[i + 1]}"`);
          }
          ftsTerms.push(`((${bigrams.join(" AND ")}) OR "${seg.text}"*)`);
        }
      } else if (WORD_OR_NUMBER_REGEX.test(seg.text)) {
        ftsTerms.push(`"${seg.text}"`);
      }
    }
  }

  if (ftsTerms.length === 0) {
    return null;
  }

  return ftsTerms.join(" AND ");
}
