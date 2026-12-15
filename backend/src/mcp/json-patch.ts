export class JsonPatchError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "JsonPatchError";
  }
}

export type JsonPatchOperation = {
  op: "add" | "remove" | "replace" | "move" | "copy" | "test";
  path: string;
  from?: string;
  value?: unknown;
};

const FORBIDDEN_KEYS = new Set(["__proto__", "constructor", "prototype"]);

function parseJsonPointer(pointer: string): string[] {
  if (pointer === "") {
    return [];
  }
  if (!pointer.startsWith("/")) {
    throw new JsonPatchError(`Invalid JSON Pointer: ${pointer}`);
  }
  return pointer
    .slice(1)
    .split("/")
    .map((segment) => {
      const decoded = segment.replace(/~1/g, "/").replace(/~0/g, "~");
      if (FORBIDDEN_KEYS.has(decoded)) {
        throw new JsonPatchError(`Forbidden JSON Pointer key: ${decoded}`);
      }
      return decoded;
    });
}

function deepClone<T>(value: T): T {
  return value === undefined ? value : (JSON.parse(JSON.stringify(value)) as T);
}

function deepEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) {
    return true;
  }
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") {
    return false;
  }
  if (Array.isArray(a) !== Array.isArray(b)) {
    return false;
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) {
      return false;
    }
    for (let i = 0; i < a.length; i += 1) {
      if (!deepEqual(a[i], b[i])) {
        return false;
      }
    }
    return true;
  }
  const objA = a as Record<string, unknown>;
  const objB = b as Record<string, unknown>;
  const keysA = Object.keys(objA);
  const keysB = Object.keys(objB);
  if (keysA.length !== keysB.length) {
    return false;
  }
  for (const key of keysA) {
    if (!Object.prototype.hasOwnProperty.call(objB, key)) {
      return false;
    }
    if (!deepEqual(objA[key], objB[key])) {
      return false;
    }
  }
  return true;
}

function parseArrayIndex(segment: string, length: number, allowEnd: boolean): number {
  if (segment === "-" && allowEnd) {
    return length;
  }
  if (!/^(0|[1-9]\d*)$/.test(segment)) {
    throw new JsonPatchError(`Invalid array index: ${segment}`);
  }
  const index = Number(segment);
  if (allowEnd ? index > length : index >= length) {
    throw new JsonPatchError(`Array index out of bounds: ${segment}`);
  }
  return index;
}

function resolveParent(root: unknown, segments: string[]): { parent: unknown; key: string } {
  if (segments.length === 0) {
    throw new JsonPatchError("Operation cannot target root without segments");
  }
  let current: unknown = root;
  for (let i = 0; i < segments.length - 1; i += 1) {
    const seg = segments[i];
    if (Array.isArray(current)) {
      const idx = parseArrayIndex(seg, current.length, false);
      current = current[idx];
    } else if (current !== null && typeof current === "object") {
      const obj = current as Record<string, unknown>;
      if (!Object.prototype.hasOwnProperty.call(obj, seg)) {
        throw new JsonPatchError(`Path segment not found: ${seg}`);
      }
      current = obj[seg];
    } else {
      throw new JsonPatchError(`Cannot traverse primitive at: ${seg}`);
    }
  }
  return { parent: current, key: segments[segments.length - 1] };
}

function getValueAtPointer(root: unknown, segments: string[]): unknown {
  let current: unknown = root;
  for (const seg of segments) {
    if (Array.isArray(current)) {
      const idx = parseArrayIndex(seg, current.length, false);
      current = current[idx];
    } else if (current !== null && typeof current === "object") {
      const obj = current as Record<string, unknown>;
      if (!Object.prototype.hasOwnProperty.call(obj, seg)) {
        throw new JsonPatchError(`Path not found: /${segments.join("/")}`);
      }
      current = obj[seg];
    } else {
      throw new JsonPatchError(`Cannot read segment: ${seg}`);
    }
  }
  return current;
}

function addAtPointer(root: unknown, segments: string[], value: unknown): unknown {
  if (segments.length === 0) {
    return deepClone(value);
  }
  const { parent, key } = resolveParent(root, segments);
  const cloned = deepClone(value);
  if (Array.isArray(parent)) {
    const idx = parseArrayIndex(key, parent.length, true);
    parent.splice(idx, 0, cloned);
    return root;
  }
  if (parent !== null && typeof parent === "object") {
    Object.defineProperty(parent, key, {
      value: cloned,
      enumerable: true,
      writable: true,
      configurable: true,
    });
    return root;
  }
  throw new JsonPatchError("Target parent is not an object or array");
}

function removeAtPointer(root: unknown, segments: string[]): { root: unknown; removed: unknown } {
  if (segments.length === 0) {
    throw new JsonPatchError("Cannot remove root document");
  }
  const { parent, key } = resolveParent(root, segments);
  if (Array.isArray(parent)) {
    const idx = parseArrayIndex(key, parent.length, false);
    const [removed] = parent.splice(idx, 1);
    return { root, removed };
  }
  if (parent !== null && typeof parent === "object") {
    const obj = parent as Record<string, unknown>;
    if (!Object.prototype.hasOwnProperty.call(obj, key)) {
      throw new JsonPatchError(`Key not found for remove: ${key}`);
    }
    const removed = obj[key];
    delete obj[key];
    return { root, removed };
  }
  throw new JsonPatchError("Target parent is not an object or array");
}

function replaceAtPointer(root: unknown, segments: string[], value: unknown): unknown {
  if (segments.length === 0) {
    return deepClone(value);
  }
  const { parent, key } = resolveParent(root, segments);
  const cloned = deepClone(value);
  if (Array.isArray(parent)) {
    const idx = parseArrayIndex(key, parent.length, false);
    parent[idx] = cloned;
    return root;
  }
  if (parent !== null && typeof parent === "object") {
    const obj = parent as Record<string, unknown>;
    if (!Object.prototype.hasOwnProperty.call(obj, key)) {
      throw new JsonPatchError(`Key not found for replace: ${key}`);
    }
    obj[key] = cloned;
    return root;
  }
  throw new JsonPatchError("Target parent is not an object or array");
}

export function applyJsonPatch(document: unknown, operations: JsonPatchOperation[]): unknown {
  let current = deepClone(document);
  for (const op of operations) {
    const pathSegments = parseJsonPointer(op.path);
    switch (op.op) {
      case "add":
        current = addAtPointer(current, pathSegments, op.value);
        break;
      case "remove":
        current = removeAtPointer(current, pathSegments).root;
        break;
      case "replace":
        current = replaceAtPointer(current, pathSegments, op.value);
        break;
      case "move": {
        if (typeof op.from !== "string") {
          throw new JsonPatchError("move requires 'from'");
        }
        const fromSegments = parseJsonPointer(op.from);
        if (
          pathSegments.length > fromSegments.length &&
          fromSegments.every((seg, idx) => pathSegments[idx] === seg)
        ) {
          throw new JsonPatchError("Cannot move value into one of its children");
        }
        const { root, removed } = removeAtPointer(current, fromSegments);
        current = addAtPointer(root, pathSegments, removed);
        break;
      }
      case "copy": {
        if (typeof op.from !== "string") {
          throw new JsonPatchError("copy requires 'from'");
        }
        const fromSegments = parseJsonPointer(op.from);
        const copied = getValueAtPointer(current, fromSegments);
        current = addAtPointer(current, pathSegments, copied);
        break;
      }
      case "test": {
        const actual = getValueAtPointer(current, pathSegments);
        if (!deepEqual(actual, op.value)) {
          throw new JsonPatchError(`JSON Patch test failed at ${op.path}`);
        }
        break;
      }
    }
  }
  return current;
}
