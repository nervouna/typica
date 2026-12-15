import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const ROOT = process.cwd();
const C_STYLE_EXTS = new Set([".ts", ".tsx", ".js", ".mjs", ".cjs", ".rs", ".swift", ".kt", ".java", ".c", ".h"]);
const HASH_EXTS = new Set([".py", ".sh", ".zsh", ".bash"]);
const SQL_EXTS = new Set([".sql"]);
const SWIFT_PACKAGE_FILE_RE = /^Package(?:@swift-[0-9]+(?:\.[0-9]+)*)?\.swift$/;
const SWIFT_TOOLS_VERSION_LINE_RE = /^\/\/\s*swift-tools-version:\s*\d+\.\d+(?:\.\d+)?$/;

const SECRET_PATTERNS = [
  { name: "private-key", regex: /-----BEGIN (?:RSA |EC |OPENSSH |PGP )?PRIVATE KEY-----/ },
  { name: "github-token", regex: /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}\b/ },
  { name: "aws-key", regex: /\bAKIA[0-9A-Z]{16}\b/ },
  { name: "anthropic-key", regex: /\bsk-ant-[A-Za-z0-9_-]{20,}\b/ },
  { name: "openai-key", regex: /\bsk-[A-Za-z0-9]{32,}\b/ },
  { name: "cloudflare-secret", regex: /\bCLOUDFLARE_API_TOKEN\s*=\s*["']?[A-Za-z0-9_-]{20,}/ },
];

const LOCAL_INFO_PATTERNS = [
  { name: "macos-user-path", regex: /\/Users\/[A-Za-z0-9._-]+/ },
  { name: "linux-home-path", regex: /\/home\/[A-Za-z0-9._-]+/ },
  { name: "windows-user-path", regex: /[A-Za-z]:\\Users\\[A-Za-z0-9._-]+/ },
  { name: "homebrew-prefix", regex: /\/opt\/homebrew\// },
];

function listTrackedFiles() {
  const out = execFileSync("git", ["ls-files", "-z"], { cwd: ROOT, encoding: "utf8" });
  return out.split("\0").filter(Boolean);
}

function listCandidateFiles() {
  try {
    const tracked = listTrackedFiles();
    const untracked = execFileSync("git", ["ls-files", "--others", "--exclude-standard", "-z"], {
      cwd: ROOT,
      encoding: "utf8",
    })
      .split("\0")
      .filter(Boolean);
    return Array.from(new Set([...tracked, ...untracked])).filter((f) => fs.existsSync(path.join(ROOT, f)));
  } catch {
    return walkDir(ROOT).map((p) => path.relative(ROOT, p));
  }
}

function walkDir(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === ".git" || entry.name === ".worktrees" || entry.name === "node_modules" || entry.name === "target") {
      continue;
    }
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkDir(full));
    } else if (entry.isFile()) {
      out.push(full);
    }
  }
  return out;
}

function canStartRegex(prevChar) {
  return prevChar === "" || "=(,[!&|?:;{}\n".includes(prevChar);
}

function findCStyleComments(content, ext) {
  const hits = [];
  const isJsLike = ext === ".js" || ext === ".mjs" || ext === ".cjs" || ext === ".ts" || ext === ".tsx";
  let line = 1;
  let state = "code";
  let inRegexClass = false;
  let lastNonSpace = "";
  let i = 0;
  while (i < content.length) {
    const ch = content[i];
    const next = content[i + 1] ?? "";
    if (ch === "\n") {
      line += 1;
      if (state === "regex") {
        state = "code";
        inRegexClass = false;
      }
      i += 1;
      continue;
    }
    if (state === "code") {
      if (ch === '"' || ch === "'" || (isJsLike && ch === "`")) {
        state = ch;
        lastNonSpace = ch;
        i += 1;
        continue;
      }
      if (ch === "/" && next === "/") {
        hits.push(line);
        while (i < content.length && content[i] !== "\n") {
          i += 1;
        }
        continue;
      }
      if (ch === "/" && next === "*") {
        hits.push(line);
        i += 2;
        while (i < content.length && !(content[i] === "*" && content[i + 1] === "/")) {
          if (content[i] === "\n") {
            line += 1;
          }
          i += 1;
        }
        i += 2;
        continue;
      }
      if (isJsLike && ch === "/" && canStartRegex(lastNonSpace)) {
        state = "regex";
        inRegexClass = false;
        lastNonSpace = "/";
        i += 1;
        continue;
      }
      if (ch !== " " && ch !== "\t" && ch !== "\r") {
        lastNonSpace = ch;
      }
      i += 1;
      continue;
    }
    if (state === "regex") {
      if (ch === "\\") {
        i += 2;
        continue;
      }
      if (ch === "[") {
        inRegexClass = true;
      } else if (ch === "]") {
        inRegexClass = false;
      } else if (ch === "/" && !inRegexClass) {
        state = "code";
        lastNonSpace = "/";
      }
      i += 1;
      continue;
    }
    if (ch === "\\") {
      i += 2;
      continue;
    }
    if (ch === state) {
      state = "code";
    }
    i += 1;
  }
  return hits;
}

function findSqlComments(content) {
  const hits = [];
  let line = 1;
  let inSingle = false;
  let inDouble = false;
  let i = 0;
  while (i < content.length) {
    const ch = content[i];
    const next = content[i + 1] ?? "";
    if (ch === "\n") {
      line += 1;
      i += 1;
      continue;
    }
    if (!inSingle && !inDouble) {
      if (ch === "'") {
        inSingle = true;
        i += 1;
        continue;
      }
      if (ch === '"') {
        inDouble = true;
        i += 1;
        continue;
      }
      if (ch === "-" && next === "-") {
        hits.push(line);
        while (i < content.length && content[i] !== "\n") {
          i += 1;
        }
        continue;
      }
      if (ch === "/" && next === "*") {
        hits.push(line);
        i += 2;
        while (i < content.length && !(content[i] === "*" && content[i + 1] === "/")) {
          if (content[i] === "\n") {
            line += 1;
          }
          i += 1;
        }
        i += 2;
        continue;
      }
    } else if (inSingle && ch === "'") {
      if (next === "'") {
        i += 2;
        continue;
      }
      inSingle = false;
    } else if (inDouble && ch === '"') {
      inDouble = false;
    }
    i += 1;
  }
  return hits;
}

function findHashComments(content) {
  const hits = [];
  const lines = content.split("\n");
  for (let idx = 0; idx < lines.length; idx += 1) {
    const raw = lines[idx];
    let inSingle = false;
    let inDouble = false;
    for (let i = 0; i < raw.length; i += 1) {
      const ch = raw[i];
      if (ch === "\\" && (inSingle || inDouble)) {
        i += 1;
        continue;
      }
      if (!inDouble && ch === "'") {
        inSingle = !inSingle;
      } else if (!inSingle && ch === '"') {
        inDouble = !inDouble;
      } else if (!inSingle && !inDouble && ch === "#") {
        hits.push(idx + 1);
        break;
      }
    }
  }
  return hits;
}

function isAllowedSwiftToolsVersionPragma(rel, content, lineNumber) {
  if (lineNumber !== 1 || !SWIFT_PACKAGE_FILE_RE.test(path.basename(rel))) {
    return false;
  }
  const firstLine = content.split("\n", 1)[0].replace(/\r$/, "");
  return SWIFT_TOOLS_VERSION_LINE_RE.test(firstLine);
}

function runCommand(cmd, args, cwd) {
  execFileSync(cmd, args, { cwd, stdio: "inherit" });
}

function main() {
  const files = listCandidateFiles();
  const failures = [];

  for (const rel of files) {
    if (rel.startsWith(".worktrees/") || rel === ".worktrees") {
      failures.push(`tracked worktree artifact: ${rel}`);
      continue;
    }
    if (rel === ".dev.vars" || rel.endsWith("/.dev.vars") || rel === ".env" || rel.endsWith("/.env")) {
      failures.push(`forbidden secret file tracked: ${rel}`);
      continue;
    }
    const abs = path.join(ROOT, rel);
    const stat = fs.statSync(abs);
    if (!stat.isFile() || stat.size > 2 * 1024 * 1024) {
      continue;
    }
    const content = fs.readFileSync(abs, "utf8");
    const ext = path.extname(rel).toLowerCase();

    if (C_STYLE_EXTS.has(ext)) {
      for (const ln of findCStyleComments(content, ext)) {
        if (ext === ".swift" && isAllowedSwiftToolsVersionPragma(rel, content, ln)) {
          continue;
        }
        failures.push(`comment forbidden: ${rel}:${ln}`);
      }
    } else if (SQL_EXTS.has(ext)) {
      for (const ln of findSqlComments(content)) {
        failures.push(`comment forbidden: ${rel}:${ln}`);
      }
    } else if (HASH_EXTS.has(ext)) {
      for (const ln of findHashComments(content)) {
        failures.push(`comment forbidden: ${rel}:${ln}`);
      }
    }

    if (rel !== "scripts/check-gates.mjs") {
      for (const pat of SECRET_PATTERNS) {
        if (pat.regex.test(content)) {
          failures.push(`secret pattern (${pat.name}) matched: ${rel}`);
        }
      }
      for (const pat of LOCAL_INFO_PATTERNS) {
        if (pat.regex.test(content)) {
          failures.push(`local machine info (${pat.name}) matched: ${rel}`);
        }
      }
    }
  }

  if (failures.length > 0) {
    for (const msg of failures) {
      console.error(`GATE FAIL: ${msg}`);
    }
    process.exit(1);
  }

  const backendPkg = path.join(ROOT, "backend", "package.json");
  if (fs.existsSync(backendPkg)) {
    const pkg = JSON.parse(fs.readFileSync(backendPkg, "utf8"));
    const scripts = pkg.scripts ?? {};
    for (const name of ["typecheck", "lint", "test"]) {
      if (scripts[name]) {
        runCommand("npm", ["run", name], path.join(ROOT, "backend"));
      }
    }
  }

  const cargoToml = path.join(ROOT, "core", "Cargo.toml");
  if (fs.existsSync(cargoToml)) {
    runCommand("cargo", ["fmt", "--all", "--", "--check"], path.join(ROOT, "core"));
    runCommand("cargo", ["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"], path.join(ROOT, "core"));
    runCommand("cargo", ["test", "--workspace"], path.join(ROOT, "core"));
  }

  const swiftPkg = path.join(ROOT, "apple", "Package.swift");
  if (fs.existsSync(swiftPkg) && process.platform === "darwin") {
    const buildFfiScript = path.join(ROOT, "apple", "scripts", "build-rust-ffi.sh");
    if (fs.existsSync(buildFfiScript)) {
      runCommand("sh", ["scripts/build-rust-ffi.sh"], path.join(ROOT, "apple"));
    }
    runCommand("swift", ["test"], path.join(ROOT, "apple"));
  }

  console.log(`GATES PASSED (${files.length} files scanned)`);
}

main();
