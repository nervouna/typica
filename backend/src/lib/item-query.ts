import { z } from "zod";
import { JsonPathSyntaxError, evaluateJsonPath } from "./jsonpath";

export class QueryValidationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "QueryValidationError";
  }
}

export class QueryParseError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "QueryParseError";
  }
}

const filterSchema = z.object({
  field: z.string().trim().min(1).max(256),
  op: z.enum(["eq", "neq", "contains", "gt", "gte", "lt", "lte", "in", "exists"]),
  value: z.unknown().optional(),
});

export const itemQuerySchema = z.object({
  mode: z.enum(["lines", "jsonpath", "jsonl"]).optional(),
  start_line: z.number().int().min(1).optional(),
  end_line: z.number().int().min(1).optional(),
  max_lines: z.number().int().min(1).max(10_000).optional(),
  jsonpath: z.string().trim().min(1).max(1024).optional(),
  fields: z.array(z.string().trim().min(1).max(256)).max(200).optional(),
  filters: z.array(filterSchema).max(50).optional(),
  where: z.record(z.string(), z.unknown()).optional(),
  offset: z.number().int().min(0).default(0),
  limit: z.number().int().min(1).max(500).default(50),
});

export type ItemQueryInput = z.infer<typeof itemQuerySchema>;

type JsonlFilter = z.infer<typeof filterSchema>;

const FORBIDDEN_PATH_SEGMENTS = new Set(["__proto__", "constructor", "prototype"]);

function parseSafeDotPath(path: string): string[] {
  const segments = path.split(".");
  for (const segment of segments) {
    if (segment.length === 0 || FORBIDDEN_PATH_SEGMENTS.has(segment)) {
      throw new QueryValidationError(`Invalid field path: ${path}`);
    }
  }
  return segments;
}

function readDotPath(record: unknown, path: string): { found: boolean; value: unknown } {
  const segments = parseSafeDotPath(path);
  let current: unknown = record;
  for (const segment of segments) {
    if (current === null || typeof current !== "object" || Array.isArray(current)) {
      return { found: false, value: undefined };
    }
    const obj = current as Record<string, unknown>;
    if (!Object.prototype.hasOwnProperty.call(obj, segment)) {
      return { found: false, value: undefined };
    }
    current = obj[segment];
  }
  return { found: true, value: current };
}

function setDotPath(target: Record<string, unknown>, path: string, value: unknown): void {
  const segments = parseSafeDotPath(path);
  let current = target;
  for (let i = 0; i < segments.length - 1; i += 1) {
    const key = segments[i];
    const hasOwn = Object.prototype.hasOwnProperty.call(current, key);
    const existing = hasOwn ? current[key] : undefined;
    if (!hasOwn || existing === null || typeof existing !== "object" || Array.isArray(existing)) {
      const nextObj = Object.create(null) as Record<string, unknown>;
      Object.defineProperty(current, key, {
        value: nextObj,
        enumerable: true,
        writable: true,
        configurable: true,
      });
      current = nextObj;
    } else {
      current = existing as Record<string, unknown>;
    }
  }
  const leafKey = segments[segments.length - 1];
  Object.defineProperty(current, leafKey, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  });
}

function matchesJsonlFilter(row: unknown, filter: JsonlFilter): boolean {
  const resolved = readDotPath(row, filter.field);
  switch (filter.op) {
    case "exists":
      return resolved.found && resolved.value !== null && resolved.value !== undefined;
    case "eq":
      return resolved.found && resolved.value === filter.value;
    case "neq":
      return !resolved.found || resolved.value !== filter.value;
    case "contains": {
      if (!resolved.found) {
        return false;
      }
      if (typeof resolved.value === "string") {
        return resolved.value.includes(String(filter.value ?? ""));
      }
      if (Array.isArray(resolved.value)) {
        return resolved.value.includes(filter.value);
      }
      return false;
    }
    case "in":
      return (
        resolved.found &&
        Array.isArray(filter.value) &&
        filter.value.includes(resolved.value)
      );
    case "gt":
      return (
        resolved.found &&
        typeof resolved.value === "number" &&
        typeof filter.value === "number" &&
        resolved.value > filter.value
      );
    case "gte":
      return (
        resolved.found &&
        typeof resolved.value === "number" &&
        typeof filter.value === "number" &&
        resolved.value >= filter.value
      );
    case "lt":
      return (
        resolved.found &&
        typeof resolved.value === "number" &&
        typeof filter.value === "number" &&
        resolved.value < filter.value
      );
    case "lte":
      return (
        resolved.found &&
        typeof resolved.value === "number" &&
        typeof filter.value === "number" &&
        resolved.value <= filter.value
      );
  }
}

function projectRow(row: unknown, fields: string[] | undefined): unknown {
  if (!fields || fields.length === 0) {
    return row;
  }
  if (row === null || typeof row !== "object" || Array.isArray(row)) {
    return row;
  }
  const projected = Object.create(null) as Record<string, unknown>;
  for (const field of fields) {
    const resolved = readDotPath(row, field);
    if (resolved.found) {
      setDotPath(projected, field, resolved.value);
    }
  }
  return projected;
}

function runLineSliceQuery(itemId: string, kind: string, content: string, query: ItemQueryInput) {
  const lines = content.length === 0 ? [] : content.split(/\r?\n/);
  const totalLines = lines.length;
  const startLine = query.start_line ?? 1;
  let endLine = query.end_line ?? totalLines;
  if (query.end_line === undefined && query.max_lines !== undefined) {
    endLine = Math.min(totalLines, startLine + query.max_lines - 1);
  }
  if (query.end_line !== undefined && query.end_line < startLine) {
    throw new QueryValidationError("end_line must be greater than or equal to start_line");
  }
  if (query.max_lines !== undefined && endLine - startLine + 1 > query.max_lines) {
    endLine = startLine + query.max_lines - 1;
  }

  const clampedEnd = Math.min(endLine, totalLines);
  const sliced = totalLines === 0 || startLine > totalLines ? [] : lines.slice(startLine - 1, clampedEnd);

  return {
    item_id: itemId,
    kind,
    mode: "lines" as const,
    total_lines: totalLines,
    start_line: startLine,
    end_line: clampedEnd,
    lines: sliced,
    text: sliced.join("\n"),
  };
}

function runJsonPathQuery(itemId: string, kind: string, content: string, jsonpath: string) {
  let parsed: unknown;
  try {
    parsed = JSON.parse(content);
  } catch {
    throw new QueryParseError("Item content is not valid JSON");
  }
  try {
    const matches = evaluateJsonPath(parsed, jsonpath);
    return {
      item_id: itemId,
      kind,
      mode: "jsonpath" as const,
      jsonpath,
      matches,
      count: matches.length,
    };
  } catch (error) {
    if (error instanceof JsonPathSyntaxError) {
      throw new QueryValidationError(error.message);
    }
    throw error;
  }
}

function runJsonlQuery(itemId: string, kind: string, content: string, query: ItemQueryInput) {
  const allFilters: JsonlFilter[] = [...(query.filters ?? [])];
  if (query.where) {
    for (const [field, value] of Object.entries(query.where)) {
      allFilters.push({ field, op: "eq", value });
    }
  }
  for (const filter of allFilters) {
    parseSafeDotPath(filter.field);
  }
  for (const field of query.fields ?? []) {
    parseSafeDotPath(field);
  }

  const rawLines = content
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);

  const parsedRows: unknown[] = [];
  for (let i = 0; i < rawLines.length; i += 1) {
    try {
      parsedRows.push(JSON.parse(rawLines[i]));
    } catch {
      throw new QueryParseError(`Invalid JSONL at line ${i + 1}`);
    }
  }

  const matched =
    allFilters.length === 0
      ? parsedRows
      : parsedRows.filter((row) => allFilters.every((filter) => matchesJsonlFilter(row, filter)));

  const page = matched.slice(query.offset, query.offset + query.limit);
  const projected = page.map((row) => projectRow(row, query.fields));

  return {
    item_id: itemId,
    kind,
    mode: "jsonl" as const,
    total_rows: parsedRows.length,
    matched_rows: matched.length,
    offset: query.offset,
    limit: query.limit,
    rows: projected,
  };
}

export function executeItemQuery(
  itemId: string,
  kind: string,
  content: string,
  query: ItemQueryInput,
) {
  const mode =
    query.mode ??
    (query.jsonpath !== undefined
      ? "jsonpath"
      : query.start_line !== undefined || query.end_line !== undefined || query.max_lines !== undefined
        ? "lines"
        : kind === "jsonl"
          ? "jsonl"
          : kind === "json"
            ? "jsonpath"
            : "lines");

  if (mode === "jsonpath") {
    if (kind !== "json" && query.mode !== "jsonpath" && query.jsonpath === undefined) {
      return runLineSliceQuery(itemId, kind, content, query);
    }
    return runJsonPathQuery(itemId, kind, content, query.jsonpath ?? "$");
  }

  if (mode === "jsonl") {
    return runJsonlQuery(itemId, kind, content, query);
  }

  return runLineSliceQuery(itemId, kind, content, query);
}
