export class JsonPathSyntaxError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "JsonPathSyntaxError";
  }
}

type FilterOperator = "==" | "!=" | ">" | ">=" | "<" | "<=";

type FilterPredicate =
  | { kind: "exists"; path: string[] }
  | { kind: "compare"; path: string[]; op: FilterOperator; value: unknown };

type PathStep =
  | { kind: "child"; key: string }
  | { kind: "wildcard" }
  | { kind: "recursive_child"; key: string }
  | { kind: "recursive_wildcard" }
  | { kind: "index"; index: number }
  | { kind: "slice"; start: number | null; end: number | null }
  | { kind: "filter"; predicate: FilterPredicate };

function parseLiteral(raw: string): unknown {
  const trimmed = raw.trim();
  if (
    (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2) ||
    (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2)
  ) {
    return trimmed.slice(1, -1);
  }
  if (trimmed === "true") {
    return true;
  }
  if (trimmed === "false") {
    return false;
  }
  if (trimmed === "null") {
    return null;
  }
  const num = Number(trimmed);
  if (!Number.isNaN(num) && trimmed.length > 0) {
    return num;
  }
  throw new JsonPathSyntaxError(`Invalid filter literal: ${trimmed}`);
}

function parseFilterExpression(expr: string): FilterPredicate {
  const trimmed = expr.trim();
  const compareMatch = /^@((?:\.[A-Za-z0-9_-]+)+)\s*(==|!=|>=|<=|>|<)\s*(.+)$/.exec(trimmed);
  if (compareMatch) {
    const path = compareMatch[1].slice(1).split(".");
    const op = compareMatch[2] as FilterOperator;
    const value = parseLiteral(compareMatch[3]);
    return { kind: "compare", path, op, value };
  }

  const existsMatch = /^@((?:\.[A-Za-z0-9_-]+)+)$/.exec(trimmed);
  if (existsMatch) {
    return { kind: "exists", path: existsMatch[1].slice(1).split(".") };
  }

  throw new JsonPathSyntaxError(`Unsupported JSONPath filter expression: ${expr}`);
}

function readBracketContent(input: string, openIndex: number): { content: string; nextIndex: number } {
  let depth = 0;
  let quote: string | null = null;
  for (let i = openIndex; i < input.length; i += 1) {
    const ch = input[i];
    if (quote !== null) {
      if (ch === "\\" && i + 1 < input.length) {
        i += 1;
        continue;
      }
      if (ch === quote) {
        quote = null;
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if (ch === "[") {
      depth += 1;
      continue;
    }
    if (ch === "]") {
      depth -= 1;
      if (depth === 0) {
        return { content: input.slice(openIndex + 1, i), nextIndex: i + 1 };
      }
    }
  }
  throw new JsonPathSyntaxError("Unclosed bracket in JSONPath");
}

function parseBracketStep(content: string): PathStep {
  const trimmed = content.trim();
  if (trimmed === "*") {
    return { kind: "wildcard" };
  }
  if (
    (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2) ||
    (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2)
  ) {
    return { kind: "child", key: trimmed.slice(1, -1) };
  }
  if (trimmed.startsWith("?(") && trimmed.endsWith(")")) {
    return { kind: "filter", predicate: parseFilterExpression(trimmed.slice(2, -1)) };
  }
  if (/^-?\d+$/.test(trimmed)) {
    return { kind: "index", index: Number(trimmed) };
  }
  const sliceMatch = /^(-?\d*):(-?\d*)$/.exec(trimmed);
  if (sliceMatch) {
    const start = sliceMatch[1].length > 0 ? Number(sliceMatch[1]) : null;
    const end = sliceMatch[2].length > 0 ? Number(sliceMatch[2]) : null;
    return { kind: "slice", start, end };
  }
  throw new JsonPathSyntaxError(`Invalid bracket selector [${trimmed}]`);
}

function parseJsonPath(path: string): PathStep[] {
  const trimmed = path.trim();
  if (!trimmed.startsWith("$")) {
    throw new JsonPathSyntaxError("JSONPath must start with $");
  }
  const steps: PathStep[] = [];
  let i = 1;
  while (i < trimmed.length) {
    if (trimmed.startsWith("..", i)) {
      i += 2;
      if (trimmed[i] === "*") {
        steps.push({ kind: "recursive_wildcard" });
        i += 1;
        continue;
      }
      const keyMatch = /^[A-Za-z0-9_-]+/.exec(trimmed.slice(i));
      if (!keyMatch) {
        throw new JsonPathSyntaxError(`Expected property name after '..' at index ${i}`);
      }
      steps.push({ kind: "recursive_child", key: keyMatch[0] });
      i += keyMatch[0].length;
      continue;
    }
    if (trimmed[i] === ".") {
      i += 1;
      if (trimmed[i] === "*") {
        steps.push({ kind: "wildcard" });
        i += 1;
        continue;
      }
      const keyMatch = /^[A-Za-z0-9_-]+/.exec(trimmed.slice(i));
      if (!keyMatch) {
        throw new JsonPathSyntaxError(`Expected property name after '.' at index ${i}`);
      }
      steps.push({ kind: "child", key: keyMatch[0] });
      i += keyMatch[0].length;
      continue;
    }
    if (trimmed[i] === "[") {
      const { content, nextIndex } = readBracketContent(trimmed, i);
      steps.push(parseBracketStep(content));
      i = nextIndex;
      continue;
    }
    throw new JsonPathSyntaxError(`Unexpected character '${trimmed[i]}' at index ${i}`);
  }
  return steps;
}

function getNestedValue(node: unknown, path: string[]): { found: boolean; value: unknown } {
  let current: unknown = node;
  for (const key of path) {
    if (current === null || typeof current !== "object" || Array.isArray(current)) {
      return { found: false, value: undefined };
    }
    const record = current as Record<string, unknown>;
    if (!(key in record)) {
      return { found: false, value: undefined };
    }
    current = record[key];
  }
  return { found: true, value: current };
}

function matchesPredicate(node: unknown, predicate: FilterPredicate): boolean {
  const resolved = getNestedValue(node, predicate.path);
  if (predicate.kind === "exists") {
    return resolved.found && Boolean(resolved.value);
  }
  if (!resolved.found) {
    return false;
  }
  const left = resolved.value;
  const right = predicate.value;
  switch (predicate.op) {
    case "==":
      return left === right;
    case "!=":
      return left !== right;
    case ">":
      return typeof left === "number" && typeof right === "number" && left > right;
    case ">=":
      return typeof left === "number" && typeof right === "number" && left >= right;
    case "<":
      return typeof left === "number" && typeof right === "number" && left < right;
    case "<=":
      return typeof left === "number" && typeof right === "number" && left <= right;
  }
}

function collectRecursive(node: unknown, out: unknown[]): void {
  out.push(node);
  if (Array.isArray(node)) {
    for (const item of node) {
      collectRecursive(item, out);
    }
  } else if (node !== null && typeof node === "object") {
    for (const value of Object.values(node as Record<string, unknown>)) {
      collectRecursive(value, out);
    }
  }
}

function applyStep(nodes: unknown[], step: PathStep): unknown[] {
  const next: unknown[] = [];

  for (const node of nodes) {
    switch (step.kind) {
      case "child": {
        if (node !== null && typeof node === "object" && !Array.isArray(node)) {
          const rec = node as Record<string, unknown>;
          if (Object.prototype.hasOwnProperty.call(rec, step.key)) {
            next.push(rec[step.key]);
          }
        }
        break;
      }
      case "wildcard": {
        if (Array.isArray(node)) {
          next.push(...node);
        } else if (node !== null && typeof node === "object") {
          next.push(...Object.values(node as Record<string, unknown>));
        }
        break;
      }
      case "recursive_child": {
        const allNodes: unknown[] = [];
        collectRecursive(node, allNodes);
        for (const candidate of allNodes) {
          if (candidate !== null && typeof candidate === "object" && !Array.isArray(candidate)) {
            const rec = candidate as Record<string, unknown>;
            if (Object.prototype.hasOwnProperty.call(rec, step.key)) {
              next.push(rec[step.key]);
            }
          }
        }
        break;
      }
      case "recursive_wildcard": {
        const allNodes: unknown[] = [];
        collectRecursive(node, allNodes);
        for (const candidate of allNodes) {
          if (Array.isArray(candidate)) {
            next.push(...candidate);
          } else if (candidate !== null && typeof candidate === "object") {
            next.push(...Object.values(candidate as Record<string, unknown>));
          }
        }
        break;
      }
      case "index": {
        if (Array.isArray(node)) {
          const idx = step.index < 0 ? node.length + step.index : step.index;
          if (idx >= 0 && idx < node.length) {
            next.push(node[idx]);
          }
        }
        break;
      }
      case "slice": {
        if (Array.isArray(node)) {
          const sliced = node.slice(step.start ?? undefined, step.end ?? undefined);
          next.push(...sliced);
        }
        break;
      }
      case "filter": {
        if (Array.isArray(node)) {
          for (const item of node) {
            if (matchesPredicate(item, step.predicate)) {
              next.push(item);
            }
          }
        } else if (node !== null && typeof node === "object") {
          for (const item of Object.values(node as Record<string, unknown>)) {
            if (matchesPredicate(item, step.predicate)) {
              next.push(item);
            }
          }
        }
        break;
      }
    }
  }

  return next;
}

export function evaluateJsonPath(root: unknown, path: string): unknown[] {
  const steps = parseJsonPath(path);
  let current: unknown[] = [root];
  for (const step of steps) {
    current = applyStep(current, step);
  }
  return current;
}
