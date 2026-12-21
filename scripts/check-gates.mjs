import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const ROOT = process.cwd();
const C_STYLE_EXTS = new Set([
  ".ts",
  ".tsx",
  ".js",
  ".mjs",
  ".cjs",
  ".rs",
  ".swift",
  ".kt",
  ".kts",
  ".java",
  ".c",
  ".h",
  ".cs",
]);
const HASH_EXTS = new Set([".py", ".sh", ".zsh", ".bash", ".ps1", ".sln"]);
const SQL_EXTS = new Set([".sql"]);
const XML_EXTS = new Set([".xml", ".xaml", ".csproj", ".appxmanifest", ".manifest"]);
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
    if (
      entry.name === ".git" ||
      entry.name === ".worktrees" ||
      entry.name === "node_modules" ||
      entry.name === "target" ||
      entry.name === ".gradle" ||
      entry.name === ".build" ||
      entry.name === "build" ||
      entry.name === "bin" ||
      entry.name === "obj" ||
      entry.name === "Generated"
    ) {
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

export function findCStyleComments(content, ext) {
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

export function findSqlComments(content) {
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

export function findHashComments(content) {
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

export function findXmlComments(content) {
  const hits = [];
  let line = 1;
  let state = "text";
  let i = 0;
  while (i < content.length) {
    const ch = content[i];
    if (ch === "\n") {
      line += 1;
      i += 1;
      continue;
    }
    if (state === "text") {
      if (content.startsWith("<!--", i)) {
        hits.push(line);
        state = "comment";
        i += 4;
        continue;
      }
      if (content.startsWith("<![CDATA[", i)) {
        state = "cdata";
        i += 9;
        continue;
      }
      if (content.startsWith("<?", i)) {
        state = "pi";
        i += 2;
        continue;
      }
      if (ch === "<") {
        state = "tag";
        i += 1;
        continue;
      }
      i += 1;
      continue;
    }
    if (state === "comment") {
      if (content.startsWith("-->", i)) {
        state = "text";
        i += 3;
        continue;
      }
      i += 1;
      continue;
    }
    if (state === "cdata") {
      if (content.startsWith("]]>", i)) {
        state = "text";
        i += 3;
        continue;
      }
      i += 1;
      continue;
    }
    if (state === "pi") {
      if (content.startsWith("?>", i)) {
        state = "text";
        i += 2;
        continue;
      }
      i += 1;
      continue;
    }
    if (state === "tag") {
      if (ch === '"') {
        state = "tag_double";
      } else if (ch === "'") {
        state = "tag_single";
      } else if (ch === ">") {
        state = "text";
      }
      i += 1;
      continue;
    }
    if (state === "tag_double" && ch === '"') {
      state = "tag";
    } else if (state === "tag_single" && ch === "'") {
      state = "tag";
    }
    i += 1;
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

export function scanFileContent(rel, content) {
  const failures = [];
  const ext = path.extname(rel).toLowerCase();

  if (C_STYLE_EXTS.has(ext)) {
    for (const ln of findCStyleComments(content, ext)) {
      if (ext === ".swift" && isAllowedSwiftToolsVersionPragma(rel, content, ln)) {
        continue;
      }
      failures.push(`comment forbidden: ${rel}:${ln}`);
    }
  } else if (XML_EXTS.has(ext)) {
    for (const ln of findXmlComments(content)) {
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

  return failures;
}

export function commandExists(cmd) {
  try {
    execFileSync(process.platform === "win32" ? "where" : "which", [cmd], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

export function hasGtkPkgConfig() {
  if (!commandExists("pkg-config")) {
    return false;
  }
  try {
    execFileSync("pkg-config", ["--exists", "gtk4", "libadwaita-1", "libsecret-1"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

export function shouldRunLinuxWorkspace(gtkProbe = hasGtkPkgConfig) {
  return Boolean(gtkProbe());
}

function supportsMinGradleVersion(minMajor, minMinor) {
  try {
    const out = execFileSync("gradle", ["--version"], { encoding: "utf8" });
    const match = out.match(/Gradle\s+(\d+)\.(\d+)/);
    if (!match) {
      return false;
    }
    const major = Number(match[1]);
    const minor = Number(match[2]);
    return major > minMajor || (major === minMajor && minor >= minMinor);
  } catch {
    return false;
  }
}

export function shouldRunAndroidGradle({
  hasSettingsGradle,
  env = process.env,
  dirExists = (p) => fs.existsSync(p),
  fileExists = (p) => fs.existsSync(p),
  commandExists: cmdExists = commandExists,
  supportsMinGradle = () => supportsMinGradleVersion(8, 9),
}) {
  if (!hasSettingsGradle) {
    return false;
  }
  const sdkRoot = env.ANDROID_HOME || env.ANDROID_SDK_ROOT;
  if (!sdkRoot || !dirExists(sdkRoot)) {
    return false;
  }
  const gradlewPath = path.join(ROOT, "android", process.platform === "win32" ? "gradlew.bat" : "gradlew");
  if (fileExists(gradlewPath)) {
    return true;
  }
  return cmdExists("gradle") && supportsMinGradle();
}

function readDotnetSdkListOutput() {
  try {
    return execFileSync("dotnet", ["--list-sdks"], { encoding: "utf8" });
  } catch {
    return execFileSync("dotnet", ["--version"], { encoding: "utf8" });
  }
}

export function supportsMinDotnetVersion(minMajor = 8, readSdks = readDotnetSdkListOutput) {
  try {
    const out = readSdks();
    for (const line of String(out).split(/\r?\n/)) {
      const match = line.trim().match(/^(\d+)\.(\d+)/);
      if (match && Number(match[1]) >= minMajor) {
        return true;
      }
    }
    return false;
  } catch {
    return false;
  }
}

export function resolvePowerShellCommand(platform = process.platform, cmdExists = commandExists) {
  if (cmdExists("pwsh")) {
    return "pwsh";
  }
  if (platform === "win32" && cmdExists("powershell")) {
    return "powershell";
  }
  return null;
}

export function shouldRunWindowsCoreTests({
  hasCoreTests,
  platform = process.platform,
  commandExists: cmdExists = commandExists,
  supportsMinDotnet = () => supportsMinDotnetVersion(8),
}) {
  if (!hasCoreTests) {
    return false;
  }
  if (!cmdExists("dotnet") || !supportsMinDotnet() || !cmdExists("cargo")) {
    return false;
  }
  return resolvePowerShellCommand(platform, cmdExists) !== null;
}

export function shouldRunWindowsSolution({
  hasSolution,
  platform = process.platform,
  commandExists: cmdExists = commandExists,
  supportsMinDotnet = () => supportsMinDotnetVersion(8),
  windowsTargeting = platform === "win32",
}) {
  if (!hasSolution || !windowsTargeting) {
    return false;
  }
  if (!cmdExists("dotnet") || !supportsMinDotnet() || !cmdExists("cargo")) {
    return false;
  }
  return resolvePowerShellCommand(platform, cmdExists) !== null;
}

function runCommand(cmd, args, cwd) {
  execFileSync(cmd, args, { cwd, stdio: "inherit" });
}

export function main() {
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
    failures.push(...scanFileContent(rel, content));
  }

  if (failures.length > 0) {
    for (const msg of failures) {
      console.error(`GATE FAIL: ${msg}`);
    }
    process.exit(1);
  }

  const gateTests = [
    "scripts/tests/check-gates.test.mjs",
    "scripts/tests/tick-lock.test.mjs",
    "scripts/tests/check-benchmarks.test.mjs",
    "scripts/tests/cross-client-parity.test.mjs",
    "scripts/tests/backend-deploy-readiness.test.mjs",
    "scripts/tests/mcp-schema-parity.test.mjs",
    "scripts/tests/release-artifacts.test.mjs",
  ].filter((rel) => fs.existsSync(path.join(ROOT, rel)));
  if (gateTests.length > 0) {
    runCommand(process.execPath, ["--test", ...gateTests], ROOT);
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

  const linuxDir = path.join(ROOT, "linux");
  if (fs.existsSync(path.join(linuxDir, "Cargo.toml")) && commandExists("cargo")) {
    runCommand("cargo", ["fmt", "--all", "--", "--check"], linuxDir);
    if (shouldRunLinuxWorkspace()) {
      runCommand("cargo", ["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"], linuxDir);
      runCommand("cargo", ["test", "--workspace"], linuxDir);
    } else {
      console.log("Skipping linux/ full --workspace checks (gtk4/libadwaita-1/libsecret-1 pkg-config not present)");
      runCommand("cargo", ["clippy", "-p", "typica-linux-core", "--all-targets", "--", "-D", "warnings"], linuxDir);
      runCommand("cargo", ["test", "-p", "typica-linux-core"], linuxDir);
    }
  }

  const androidDir = path.join(ROOT, "android");
  const androidBuildFfi = path.join(androidDir, "scripts", "build-rust-ffi.sh");
  if (fs.existsSync(androidBuildFfi) && commandExists("cargo")) {
    runCommand("sh", ["scripts/build-rust-ffi.sh", "--host-only"], androidDir);
  }
  const hasSettingsGradle = fs.existsSync(path.join(androidDir, "settings.gradle.kts"));
  if (shouldRunAndroidGradle({ hasSettingsGradle })) {
    const gradlewPath = path.join(androidDir, process.platform === "win32" ? "gradlew.bat" : "gradlew");
    const gradleCmd = fs.existsSync(gradlewPath) ? gradlewPath : "gradle";
    runCommand(gradleCmd, ["--no-daemon", ":core-ffi:testDebugUnitTest", ":app:testDebugUnitTest"], androidDir);
  } else if (hasSettingsGradle) {
    console.log("Skipping android/ Gradle checks (Android SDK or compatible Gradle >= 8.9 not available)");
  }

  const windowsDir = path.join(ROOT, "windows");
  const windowsBindgenManifest = path.join(windowsDir, "tools", "typica-cs-bindgen", "Cargo.toml");
  if (fs.existsSync(windowsBindgenManifest) && commandExists("cargo")) {
    runCommand("cargo", ["fmt", "--manifest-path", windowsBindgenManifest, "--", "--check"], ROOT);
    runCommand(
      "cargo",
      [
        "clippy",
        "--manifest-path",
        windowsBindgenManifest,
        "--target-dir",
        path.join(ROOT, "core", "target"),
        "--all-targets",
        "--",
        "-D",
        "warnings",
      ],
      ROOT
    );
  }

  const windowsSolution = path.join(windowsDir, "Typica.sln");
  const windowsCoreTests = path.join(windowsDir, "tests", "Typica.Core.Tests", "Typica.Core.Tests.csproj");
  const windowsAppProj = path.join(windowsDir, "src", "Typica.App", "Typica.App.csproj");
  const windowsFfiScript = path.join(windowsDir, "scripts", "build-rust-ffi.ps1");
  const hasSolution = fs.existsSync(windowsSolution);
  const hasCoreTests = fs.existsSync(windowsCoreTests);
  const runCoreTests = shouldRunWindowsCoreTests({ hasCoreTests });
  const runSolution = shouldRunWindowsSolution({ hasSolution });

  if (runCoreTests || runSolution) {
    const psCmd = resolvePowerShellCommand();
    if (fs.existsSync(windowsFfiScript) && psCmd) {
      const psArgs =
        process.platform === "win32"
          ? ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", windowsFfiScript, "-Configuration", "Release"]
          : ["-NoProfile", "-File", windowsFfiScript, "-Configuration", "Release"];
      runCommand(psCmd, psArgs, ROOT);
    }
    if (runCoreTests) {
      runCommand("dotnet", ["test", windowsCoreTests, "-c", "Release"], ROOT);
    }
    if (runSolution) {
      if (fs.existsSync(windowsAppProj)) {
        runCommand("dotnet", ["build", windowsAppProj, "-c", "Release", "-p:Platform=x64"], ROOT);
      }
      runCommand("dotnet", ["build", windowsSolution, "-c", "Release", "-p:Platform=x64"], ROOT);
    } else if (hasSolution) {
      console.log("Skipping windows/ WinUI 3 solution build (Windows targeting not available)");
    }
  } else if (hasSolution || hasCoreTests) {
    console.log("Skipping windows/ .NET checks (dotnet SDK >= 8, cargo, or PowerShell not available)");
  }

  console.log(`GATES PASSED (${files.length} files scanned)`);
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  main();
}
