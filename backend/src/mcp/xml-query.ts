export class XmlQueryError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "XmlQueryError";
  }
}

export type XmlNode = {
  tag: string;
  attributes: Record<string, string>;
  text: string;
  children: XmlNode[];
};

function decodeXmlEntities(input: string): string {
  return input
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&apos;|&#39;/g, "'")
    .replace(/&amp;/g, "&");
}

function parseAttributes(raw: string): Record<string, string> {
  const attrs: Record<string, string> = {};
  const attrRegex = /([A-Za-z_][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
  for (const match of raw.matchAll(attrRegex)) {
    const key = match[1];
    const val = match[2] ?? match[3] ?? "";
    if (key !== "__proto__" && key !== "constructor" && key !== "prototype") {
      attrs[key] = decodeXmlEntities(val);
    }
  }
  return attrs;
}

function collectNodeText(node: XmlNode): string {
  if (node.children.length === 0) {
    return node.text;
  }
  const parts: string[] = [];
  if (node.text.length > 0) {
    parts.push(node.text);
  }
  for (const child of node.children) {
    const childText = collectNodeText(child);
    if (childText.length > 0) {
      parts.push(childText);
    }
  }
  return parts.join(" ").trim();
}

export function parseXmlDocument(xml: string): XmlNode {
  const cleaned = xml
    .replace(/<\?[\s\S]*?\?>/g, "")
    .replace(/<!--[\s\S]*?-->/g, "")
    .replace(/<!DOCTYPE[\s\S]*?>/gi, "")
    .trim();

  if (cleaned.length === 0) {
    throw new XmlQueryError("Empty XML document");
  }

  const stack: XmlNode[] = [];
  let root: XmlNode | null = null;
  let cursor = 0;
  const tagRegex = /<(\/?)([A-Za-z_][\w:.-]*)([^>]*?)(\/?)>/g;

  for (const match of cleaned.matchAll(tagRegex)) {
    const full = match[0];
    const isClosing = match[1] === "/";
    const tagName = match[2];
    const attrPart = match[3] ?? "";
    const isSelfClosing = match[4] === "/";
    const index = match.index ?? 0;

    if (index > cursor && stack.length > 0) {
      const between = decodeXmlEntities(cleaned.slice(cursor, index)).trim();
      if (between.length > 0) {
        const top = stack[stack.length - 1];
        top.text = top.text.length > 0 ? `${top.text} ${between}` : between;
      }
    }

    if (isClosing) {
      const top = stack.pop();
      if (!top || top.tag !== tagName) {
        throw new XmlQueryError(`Mismatched XML closing tag: </${tagName}>`);
      }
    } else {
      const node: XmlNode = {
        tag: tagName,
        attributes: parseAttributes(attrPart),
        text: "",
        children: [],
      };
      if (stack.length > 0) {
        stack[stack.length - 1].children.push(node);
      } else if (!root) {
        root = node;
      } else {
        throw new XmlQueryError("Multiple root XML elements are not allowed");
      }
      if (!isSelfClosing) {
        stack.push(node);
      }
    }

    cursor = index + full.length;
  }

  if (!root || stack.length > 0) {
    throw new XmlQueryError("Malformed XML document");
  }

  return root;
}

type XPathStep = {
  descendant: boolean;
  tag: string;
  attrExtract: string | null;
  textExtract: boolean;
  indexFilter: number | null;
  attrFilter: { name: string; value: string | null } | null;
};

function parseXPath(xpath: string): XPathStep[] {
  const trimmed = xpath.trim();
  if (trimmed.length === 0) {
    throw new XmlQueryError("XPath cannot be empty");
  }

  const steps: XPathStep[] = [];
  let pos = 0;

  while (pos < trimmed.length) {
    let descendant = false;
    if (trimmed.startsWith("//", pos)) {
      descendant = true;
      pos += 2;
    } else if (trimmed[pos] === "/") {
      pos += 1;
      if (pos >= trimmed.length) {
        break;
      }
    }

    let nextSlash = trimmed.indexOf("/", pos);
    let inQuote: string | null = null;
    for (let i = pos; i < trimmed.length; i += 1) {
      const ch = trimmed[i];
      if (inQuote) {
        if (ch === inQuote) {
          inQuote = null;
        }
        continue;
      }
      if (ch === "'" || ch === '"') {
        inQuote = ch;
        continue;
      }
      if (ch === "/") {
        nextSlash = i;
        break;
      }
    }
    if (nextSlash < pos) {
      nextSlash = trimmed.length;
    }

    const segment = trimmed.slice(pos, nextSlash).trim();
    pos = nextSlash;

    if (segment.length === 0) {
      continue;
    }

    if (segment.startsWith("@")) {
      steps.push({
        descendant: false,
        tag: "",
        attrExtract: segment.slice(1),
        textExtract: false,
        indexFilter: null,
        attrFilter: null,
      });
      continue;
    }

    if (segment === "text()") {
      steps.push({
        descendant: false,
        tag: "",
        attrExtract: null,
        textExtract: true,
        indexFilter: null,
        attrFilter: null,
      });
      continue;
    }

    const bracketIdx = segment.indexOf("[");
    const tag = (bracketIdx === -1 ? segment : segment.slice(0, bracketIdx)).trim();
    if (!tag) {
      throw new XmlQueryError(`Invalid XPath segment: ${segment}`);
    }

    let indexFilter: number | null = null;
    let attrFilter: { name: string; value: string | null } | null = null;

    if (bracketIdx !== -1) {
      if (!segment.endsWith("]")) {
        throw new XmlQueryError(`Unclosed predicate in XPath: ${segment}`);
      }
      const pred = segment.slice(bracketIdx + 1, -1).trim();
      if (/^\d+$/.test(pred)) {
        const idx = Number(pred);
        if (idx < 1) {
          throw new XmlQueryError("XPath indices are 1-based");
        }
        indexFilter = idx;
      } else {
        const eqMatch = /^@([A-Za-z_][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')$/.exec(pred);
        if (eqMatch) {
          attrFilter = { name: eqMatch[1], value: eqMatch[2] ?? eqMatch[3] ?? "" };
        } else {
          const existsMatch = /^@([A-Za-z_][\w:.-]*)$/.exec(pred);
          if (existsMatch) {
            attrFilter = { name: existsMatch[1], value: null };
          } else {
            throw new XmlQueryError(`Unsupported XPath predicate: [${pred}]`);
          }
        }
      }
    }

    steps.push({
      descendant,
      tag,
      attrExtract: null,
      textExtract: false,
      indexFilter,
      attrFilter,
    });
  }

  if (steps.length === 0) {
    throw new XmlQueryError("Invalid XPath expression");
  }
  return steps;
}

function collectDescendants(node: XmlNode, includeSelf: boolean): XmlNode[] {
  const out: XmlNode[] = includeSelf ? [node] : [];
  for (const child of node.children) {
    out.push(...collectDescendants(child, true));
  }
  return out;
}

function matchesStep(node: XmlNode, step: XPathStep): boolean {
  if (step.tag !== "*" && node.tag !== step.tag) {
    return false;
  }
  if (step.attrFilter) {
    if (!Object.prototype.hasOwnProperty.call(node.attributes, step.attrFilter.name)) {
      return false;
    }
    if (
      step.attrFilter.value !== null &&
      node.attributes[step.attrFilter.name] !== step.attrFilter.value
    ) {
      return false;
    }
  }
  return true;
}

export function queryXmlNodes(
  xml: string,
  xpath: string,
): Array<string | { tag: string; attributes: Record<string, string>; text: string; children_count: number }> {
  const root = parseXmlDocument(xml);
  const steps = parseXPath(xpath);

  let currentNodes: XmlNode[] = [];
  for (let i = 0; i < steps.length; i += 1) {
    const step = steps[i];

    if (step.attrExtract !== null) {
      return currentNodes
        .filter((node) => Object.prototype.hasOwnProperty.call(node.attributes, step.attrExtract!))
        .map((node) => node.attributes[step.attrExtract!]);
    }
    if (step.textExtract) {
      return currentNodes.map((node) => collectNodeText(node));
    }

    const candidates: XmlNode[] = [];
    if (i === 0) {
      const pool = step.descendant ? collectDescendants(root, true) : [root];
      for (const node of pool) {
        if (matchesStep(node, step)) {
          candidates.push(node);
        }
      }
    } else {
      for (const parent of currentNodes) {
        const pool = step.descendant ? collectDescendants(parent, false) : parent.children;
        for (const node of pool) {
          if (matchesStep(node, step)) {
            candidates.push(node);
          }
        }
      }
    }

    if (step.indexFilter !== null) {
      const picked = candidates[step.indexFilter - 1];
      currentNodes = picked ? [picked] : [];
    } else {
      currentNodes = candidates;
    }
  }

  return currentNodes.map((node) => ({
    tag: node.tag,
    attributes: node.attributes,
    text: collectNodeText(node),
    children_count: node.children.length,
  }));
}
