import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import zlib from "node:zlib";

export const ALL_RELEASE_TARGETS = [
  "cli-macos",
  "apple-macos",
  "cli-linux",
  "linux-app",
  "android-apk",
  "cli-windows",
  "windows-app",
];

const ARTIFACT_RULES = [
  {
    target: "cli-macos",
    pattern: /^typica-cli-macos-(arm64|x86_64)\.tar\.gz$/,
    format: "targz",
    expectedPackage: "typica-cli",
    requiredBinaries: ["typica"],
    requiredFiles: ["typica", "release-manifest.json"],
  },
  {
    target: "apple-macos",
    pattern: /^typica-apple-macos-(arm64|x86_64)\.tar\.gz$/,
    format: "targz",
    expectedPackage: "Typica",
    requiredBinaries: ["Typica.app/Contents/MacOS/TypicaApp"],
    requiredFiles: [
      "Typica.app/Contents/MacOS/TypicaApp",
      "Typica.app/Contents/Info.plist",
      "release-manifest.json",
    ],
  },
  {
    target: "cli-linux",
    pattern: /^typica-cli-linux-(x86_64|aarch64|arm64)\.tar\.gz$/,
    format: "targz",
    expectedPackage: "typica-cli",
    requiredBinaries: ["typica"],
    requiredFiles: ["typica", "release-manifest.json"],
  },
  {
    target: "linux-app",
    pattern: /^typica-linux-(x86_64|aarch64|arm64)\.tar\.gz$/,
    format: "targz",
    expectedPackage: "typica-linux-app",
    requiredBinaries: ["typica-linux-app"],
    requiredFiles: ["typica-linux-app", "release-manifest.json"],
  },
  {
    target: "android-apk",
    pattern: /^typica-android(?:-([0-9A-Za-z.+-]+))?\.apk$/,
    format: "zip",
    expectedPackage: "io.damao.typica",
    requiredBinaries: [
      "classes.dex",
      "lib/arm64-v8a/libtypica_ffi.so",
      "lib/armeabi-v7a/libtypica_ffi.so",
      "lib/x86_64/libtypica_ffi.so",
    ],
    requiredFiles: [
      "AndroidManifest.xml",
      "classes.dex",
      "lib/arm64-v8a/libtypica_ffi.so",
      "lib/armeabi-v7a/libtypica_ffi.so",
      "lib/x86_64/libtypica_ffi.so",
    ],
  },
  {
    target: "cli-windows",
    pattern: /^typica-cli-windows-(x64|arm64)\.zip$/,
    format: "zip",
    expectedPackage: "typica-cli",
    requiredBinaries: ["typica.exe"],
    requiredFiles: ["typica.exe", "release-manifest.json"],
  },
  {
    target: "windows-app",
    pattern: /^typica-windows-(x64|arm64)\.zip$/,
    format: "zip",
    expectedPackage: "Typica.App",
    requiredBinaries: ["Typica.App.exe", "typica_ffi.dll"],
    requiredFiles: ["Typica.App.exe", "typica_ffi.dll", "release-manifest.json"],
  },
];

function normalizeVersion(raw) {
  return String(raw ?? "").trim().replace(/^v/, "");
}

function baseSemver(version) {
  const normalized = normalizeVersion(version);
  const dashIdx = normalized.indexOf("-");
  const plusIdx = normalized.indexOf("+");
  let end = normalized.length;
  if (dashIdx !== -1) {
    end = Math.min(end, dashIdx);
  }
  if (plusIdx !== -1) {
    end = Math.min(end, plusIdx);
  }
  return normalized.slice(0, end);
}

function normalizeEntryName(name) {
  return name.replace(/\\/g, "/").replace(/^\.\//, "");
}

function readCargoWorkspaceVersion(tomlPath) {
  const text = fs.readFileSync(tomlPath, "utf8");
  const sectionMatch = text.match(/\[workspace\.package\]([\s\S]*?)(?:\n\[|$)/);
  if (!sectionMatch) {
    throw new Error(`Missing [workspace.package] in ${tomlPath}`);
  }
  const versionMatch = sectionMatch[1].match(/^\s*version\s*=\s*"([^"]+)"/m);
  if (!versionMatch) {
    throw new Error(`Missing version in ${tomlPath}`);
  }
  return versionMatch[1];
}

export function readRepoVersions(repoRoot) {
  const core = readCargoWorkspaceVersion(path.join(repoRoot, "core", "Cargo.toml"));
  const linux = readCargoWorkspaceVersion(path.join(repoRoot, "linux", "Cargo.toml"));

  const gradlePath = path.join(repoRoot, "android", "app", "build.gradle.kts");
  const gradleText = fs.readFileSync(gradlePath, "utf8");
  const androidMatch = gradleText.match(/versionName\s*=\s*"([^"]+)"/);
  if (!androidMatch) {
    throw new Error(`Missing versionName in ${gradlePath}`);
  }
  const android = androidMatch[1];

  const backendPkgPath = path.join(repoRoot, "backend", "package.json");
  const backendPkg = JSON.parse(fs.readFileSync(backendPkgPath, "utf8"));
  if (typeof backendPkg.version !== "string" || backendPkg.version.length === 0) {
    throw new Error(`Missing version in ${backendPkgPath}`);
  }

  return {
    core,
    linux,
    android,
    backend: backendPkg.version,
  };
}

export function parseTarGz(filePath) {
  const gzBytes = fs.readFileSync(filePath);
  const tarBytes = zlib.gunzipSync(gzBytes);
  if (tarBytes.length < 512 || tarBytes.length % 512 !== 0) {
    throw new Error(`Invalid tar archive size: ${tarBytes.length}`);
  }

  const entries = new Map();
  let offset = 0;
  let paxPath = null;

  while (offset + 512 <= tarBytes.length) {
    const header = tarBytes.subarray(offset, offset + 512);
    let allZero = true;
    for (let i = 0; i < 512; i += 1) {
      if (header[i] !== 0) {
        allZero = false;
        break;
      }
    }
    if (allZero) {
      break;
    }

    const expectedSumRaw = header.subarray(148, 156).toString("ascii").replace(/\0.*$/, "").trim();
    const expectedSum = Number.parseInt(expectedSumRaw, 8);
    if (!Number.isFinite(expectedSum)) {
      throw new Error(`Corrupt tar header checksum at offset ${offset}`);
    }
    let actualSum = 0;
    for (let i = 0; i < 512; i += 1) {
      actualSum += i >= 148 && i < 156 ? 0x20 : header[i];
    }
    if (actualSum !== expectedSum) {
      throw new Error(`Tar header checksum mismatch at offset ${offset}`);
    }

    const namePart = header.subarray(0, 100).toString("utf8").replace(/\0.*$/, "");
    const prefixPart = header.subarray(345, 500).toString("utf8").replace(/\0.*$/, "");
    const sizeRaw = header.subarray(124, 136).toString("ascii").replace(/\0.*$/, "").trim();
    const size = sizeRaw === "" ? 0 : Number.parseInt(sizeRaw, 8);
    if (!Number.isFinite(size) || size < 0) {
      throw new Error(`Invalid tar entry size at offset ${offset}`);
    }

    const typeflag = String.fromCharCode(header[156]);
    const dataStart = offset + 512;
    const dataEnd = dataStart + size;
    if (dataEnd > tarBytes.length) {
      throw new Error(`Truncated tar entry ${namePart}`);
    }
    const payload = tarBytes.subarray(dataStart, dataEnd);
    const paddedBlocks = Math.ceil(size / 512) * 512;
    offset = dataStart + paddedBlocks;

    if (typeflag === "x") {
      const paxText = payload.toString("utf8");
      for (const line of paxText.split("\n")) {
        const spaceIdx = line.indexOf(" ");
        if (spaceIdx === -1) {
          continue;
        }
        const kv = line.slice(spaceIdx + 1);
        if (kv.startsWith("path=")) {
          paxPath = kv.slice(5);
        }
      }
      continue;
    }

    const combinedName = paxPath ?? (prefixPart ? `${prefixPart}/${namePart}` : namePart);
    paxPath = null;
    const normalizedName = normalizeEntryName(combinedName);
    if (!normalizedName || typeflag === "5" || typeflag === "g") {
      continue;
    }
    if (typeflag === "0" || typeflag === "\0") {
      entries.set(normalizedName, {
        name: normalizedName,
        size,
        readData: () => Buffer.from(payload),
      });
    }
  }

  return entries;
}

const APK_SIG_BLOCK_MAGIC = "APK Sig Block 42";
const APK_SIG_V2_ID = 0x7109871a;
const APK_SIG_V3_ID = 0xf05368c0;
const APK_SIG_V31_ID = 0x1b93ad61;

function readZipLayout(buf) {
  if (buf.length < 22) {
    throw new Error("ZIP archive is too small");
  }

  const minOffset = Math.max(0, buf.length - 65535 - 22);
  let eocdOffset = -1;
  for (let i = buf.length - 22; i >= minOffset; i -= 1) {
    if (buf.readUInt32LE(i) === 0x06054b50) {
      eocdOffset = i;
      break;
    }
  }
  if (eocdOffset === -1) {
    throw new Error("Missing ZIP End of Central Directory record");
  }

  const totalEntries = buf.readUInt16LE(eocdOffset + 10);
  const centralSize = buf.readUInt32LE(eocdOffset + 12);
  const centralOffset = buf.readUInt32LE(eocdOffset + 16);
  if (centralOffset + centralSize > eocdOffset) {
    throw new Error("Corrupt ZIP central directory bounds");
  }

  return { eocdOffset, totalEntries, centralSize, centralOffset };
}

function parseZipBuffer(buf) {
  const { totalEntries, centralOffset } = readZipLayout(buf);

  const entries = new Map();
  let pos = centralOffset;
  for (let idx = 0; idx < totalEntries; idx += 1) {
    if (pos + 46 > buf.length || buf.readUInt32LE(pos) !== 0x02014b50) {
      throw new Error(`Invalid ZIP central directory header at index ${idx}`);
    }
    const method = buf.readUInt16LE(pos + 10);
    const compressedSize = buf.readUInt32LE(pos + 20);
    const uncompressedSize = buf.readUInt32LE(pos + 24);
    const nameLen = buf.readUInt16LE(pos + 28);
    const extraLen = buf.readUInt16LE(pos + 30);
    const commentLen = buf.readUInt16LE(pos + 32);
    const localHeaderOffset = buf.readUInt32LE(pos + 42);
    const rawName = buf.toString("utf8", pos + 46, pos + 46 + nameLen);
    const normalizedName = normalizeEntryName(rawName);
    pos += 46 + nameLen + extraLen + commentLen;

    if (!normalizedName || normalizedName.endsWith("/")) {
      continue;
    }

    entries.set(normalizedName, {
      name: normalizedName,
      size: uncompressedSize,
      readData: () => {
        if (localHeaderOffset + 30 > buf.length || buf.readUInt32LE(localHeaderOffset) !== 0x04034b50) {
          throw new Error(`Corrupt ZIP local file header for ${normalizedName}`);
        }
        const localNameLen = buf.readUInt16LE(localHeaderOffset + 26);
        const localExtraLen = buf.readUInt16LE(localHeaderOffset + 28);
        const dataStart = localHeaderOffset + 30 + localNameLen + localExtraLen;
        const dataEnd = dataStart + compressedSize;
        if (dataEnd > buf.length) {
          throw new Error(`Truncated ZIP entry data for ${normalizedName}`);
        }
        const slice = buf.subarray(dataStart, dataEnd);
        if (method === 0) {
          return Buffer.from(slice);
        }
        if (method === 8) {
          return zlib.inflateRawSync(slice);
        }
        throw new Error(`Unsupported ZIP compression method ${method} for ${normalizedName}`);
      },
    });
  }

  return entries;
}

export function parseZip(filePath) {
  return parseZipBuffer(fs.readFileSync(filePath));
}

function hasApkSigningBlock(buf) {
  const { centralOffset } = readZipLayout(buf);
  if (centralOffset < 32) {
    return false;
  }
  const magic = buf.subarray(centralOffset - 16, centralOffset).toString("ascii");
  if (magic !== APK_SIG_BLOCK_MAGIC) {
    return false;
  }
  const footerSize = buf.readBigUInt64LE(centralOffset - 24);
  if (footerSize < 24n || BigInt(centralOffset) < footerSize + 8n) {
    return false;
  }
  const headerOffset = Number(BigInt(centralOffset) - footerSize - 8n);
  const headerSize = buf.readBigUInt64LE(headerOffset);
  if (headerSize !== footerSize) {
    return false;
  }
  let pos = headerOffset + 8;
  const pairsEnd = centralOffset - 24;
  while (pos + 12 <= pairsEnd) {
    const pairLen = buf.readBigUInt64LE(pos);
    if (pairLen < 4n) {
      return false;
    }
    const nextPos = pos + 8 + Number(pairLen);
    if (nextPos > pairsEnd) {
      return false;
    }
    const id = buf.readUInt32LE(pos + 8);
    if ((id === APK_SIG_V2_ID || id === APK_SIG_V3_ID || id === APK_SIG_V31_ID) && pairLen > 4n) {
      return true;
    }
    pos = nextPos;
  }
  return false;
}

function hasV1JarSignature(entries) {
  const sfBases = new Set();
  const certBases = new Set();
  for (const [name, entry] of entries.entries()) {
    if (entry.size <= 0) {
      continue;
    }
    const sfMatch = name.match(/^META-INF\/([^/]+)\.SF$/i);
    if (sfMatch) {
      sfBases.add(sfMatch[1].toUpperCase());
      continue;
    }
    const certMatch = name.match(/^META-INF\/([^/]+)\.(RSA|DSA|EC)$/i);
    if (certMatch) {
      certBases.add(certMatch[1].toUpperCase());
    }
  }
  for (const base of sfBases) {
    if (certBases.has(base)) {
      return true;
    }
  }
  return false;
}

export function parseChecksumsFile(content) {
  const entries = new Map();
  const errors = [];
  const lines = content.split(/\r?\n/);

  for (let i = 0; i < lines.length; i += 1) {
    const raw = lines[i].trim();
    if (!raw) {
      continue;
    }
    const match = raw.match(/^([0-9a-fA-F]{64})\s+\*?(.+)$/);
    if (!match) {
      errors.push(`SHA256SUMS.txt line ${i + 1} is malformed`);
      continue;
    }
    const digest = match[1].toLowerCase();
    const fileName = normalizeEntryName(match[2].trim());
    if (fileName.includes("/") || fileName === ".." || fileName === ".") {
      errors.push(`SHA256SUMS.txt line ${i + 1} contains invalid path: ${fileName}`);
      continue;
    }
    if (fileName === "SHA256SUMS.txt") {
      errors.push("SHA256SUMS.txt must not list itself");
      continue;
    }
    if (entries.has(fileName)) {
      errors.push(`SHA256SUMS.txt contains duplicate entry: ${fileName}`);
      continue;
    }
    entries.set(fileName, digest);
  }

  if (entries.size === 0 && errors.length === 0) {
    errors.push("SHA256SUMS.txt is empty");
  }
  return { entries, errors };
}

function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

function classifyArtifact(fileName) {
  for (const rule of ARTIFACT_RULES) {
    const match = fileName.match(rule.pattern);
    if (match) {
      return { rule, match };
    }
  }
  return null;
}

function extractPlistString(plistXml, key) {
  const escaped = key.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const regex = new RegExp(`<key>\\s*${escaped}\\s*</key>\\s*<string>([^<]*)</string>`);
  const match = plistXml.match(regex);
  return match ? match[1].trim() : null;
}

function verifySingleArtifact(dir, fileName, expectedVersion) {
  const errors = [];
  const classified = classifyArtifact(fileName);
  if (!classified) {
    return {
      target: null,
      errors: [`unrecognized release artifact: ${fileName}`],
    };
  }

  const { rule, match } = classified;
  const fullPath = path.join(dir, fileName);
  let entries;
  let zipBuf = null;
  try {
    if (rule.format === "targz") {
      entries = parseTarGz(fullPath);
    } else {
      zipBuf = fs.readFileSync(fullPath);
      entries = parseZipBuffer(zipBuf);
    }
  } catch (err) {
    return {
      target: rule.target,
      errors: [`corrupt archive ${fileName}: ${err.message}`],
    };
  }

  for (const reqFile of rule.requiredFiles) {
    if (!entries.has(reqFile)) {
      errors.push(`missing required entry ${reqFile} in ${fileName}`);
    }
  }

  for (const binPath of rule.requiredBinaries) {
    const entry = entries.get(binPath);
    if (entry && entry.size <= 0) {
      errors.push(`empty binary ${binPath} in ${fileName}`);
    }
  }

  if (rule.target === "android-apk") {
    const manifestEntry = entries.get("AndroidManifest.xml");
    if (manifestEntry && manifestEntry.size <= 0) {
      errors.push(`empty AndroidManifest.xml in ${fileName}`);
    }
    if (match[1] && match[1] !== expectedVersion) {
      errors.push(`version mismatch in ${fileName}: expected ${expectedVersion}, got ${match[1]}`);
    }
    if (!hasApkSigningBlock(zipBuf) && !hasV1JarSignature(entries)) {
      errors.push(`unsigned APK ${fileName}: missing APK Signing Block (v2/v3) and v1 JAR signature`);
    }
  }

  if (rule.target === "apple-macos" && entries.has("Typica.app/Contents/Info.plist")) {
    const plistText = entries.get("Typica.app/Contents/Info.plist").readData().toString("utf8");
    const bundleId = extractPlistString(plistText, "CFBundleIdentifier");
    const bundleExe = extractPlistString(plistText, "CFBundleExecutable");
    const shortVer = extractPlistString(plistText, "CFBundleShortVersionString");
    if (bundleId !== "io.damao.typica") {
      errors.push(`Info.plist CFBundleIdentifier mismatch in ${fileName}: expected io.damao.typica, got ${bundleId}`);
    }
    if (bundleExe !== "TypicaApp") {
      errors.push(`Info.plist CFBundleExecutable mismatch in ${fileName}: expected TypicaApp, got ${bundleExe}`);
    }
    if (shortVer !== expectedVersion) {
      errors.push(
        `Info.plist CFBundleShortVersionString mismatch in ${fileName}: expected ${expectedVersion}, got ${shortVer}`,
      );
    }
  }

  if (entries.has("release-manifest.json")) {
    let manifest;
    try {
      manifest = JSON.parse(entries.get("release-manifest.json").readData().toString("utf8"));
    } catch (err) {
      errors.push(`invalid release-manifest.json in ${fileName}: ${err.message}`);
      manifest = null;
    }

    if (manifest && typeof manifest === "object") {
      if (manifest.target !== rule.target) {
        errors.push(`manifest target mismatch in ${fileName}: expected ${rule.target}, got ${manifest.target}`);
      }
      if (normalizeVersion(manifest.version) !== expectedVersion) {
        errors.push(
          `version mismatch in ${fileName} release-manifest.json: expected ${expectedVersion}, got ${manifest.version}`,
        );
      }
      if (manifest.package !== rule.expectedPackage) {
        errors.push(
          `manifest package mismatch in ${fileName}: expected ${rule.expectedPackage}, got ${manifest.package}`,
        );
      }
      if (match[1] && manifest.arch !== match[1]) {
        errors.push(`manifest arch mismatch in ${fileName}: expected ${match[1]}, got ${manifest.arch}`);
      }
      const listedBinaries = Array.isArray(manifest.binaries) ? manifest.binaries : [];
      for (const reqBin of rule.requiredBinaries) {
        if (!listedBinaries.includes(reqBin)) {
          errors.push(`release-manifest.json in ${fileName} missing binary declaration ${reqBin}`);
        }
      }
    }
  }

  return {
    target: rule.target,
    errors,
  };
}

export function verifyReleaseArtifacts({
  dir,
  version,
  targets = [],
  requireAll = false,
  repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), ".."),
}) {
  const errors = [];
  if (!dir || !fs.existsSync(dir) || !fs.statSync(dir).isDirectory()) {
    return {
      ok: false,
      errors: [`release artifact directory does not exist: ${dir}`],
      verifiedTargets: [],
      version: null,
    };
  }

  let repoVersions;
  try {
    repoVersions = readRepoVersions(repoRoot);
  } catch (err) {
    return {
      ok: false,
      errors: [err.message],
      verifiedTargets: [],
      version: null,
    };
  }

  if (repoVersions.core !== repoVersions.linux) {
    errors.push(`version mismatch between core/Cargo.toml (${repoVersions.core}) and linux/Cargo.toml (${repoVersions.linux})`);
  }
  if (repoVersions.core !== repoVersions.android) {
    errors.push(
      `version mismatch between core/Cargo.toml (${repoVersions.core}) and android/app/build.gradle.kts (${repoVersions.android})`,
    );
  }
  if (repoVersions.core !== repoVersions.backend) {
    errors.push(`version mismatch between core/Cargo.toml (${repoVersions.core}) and backend/package.json (${repoVersions.backend})`);
  }

  const expectedVersion = normalizeVersion(version || repoVersions.core);
  if (!expectedVersion) {
    errors.push("resolved release version is empty");
  } else if (baseSemver(expectedVersion) !== repoVersions.core) {
    errors.push(
      `release version ${expectedVersion} base semver (${baseSemver(expectedVersion)}) does not match workspace version (${repoVersions.core})`,
    );
  }

  const sumsPath = path.join(dir, "SHA256SUMS.txt");
  const diskFiles = fs
    .readdirSync(dir, { withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => entry.name)
    .sort();
  const artifactFiles = diskFiles.filter((name) => name !== "SHA256SUMS.txt");

  if (!fs.existsSync(sumsPath)) {
    errors.push("missing SHA256SUMS.txt in release directory");
  } else {
    const parsedSums = parseChecksumsFile(fs.readFileSync(sumsPath, "utf8"));
    errors.push(...parsedSums.errors);

    for (const [fileName, expectedHash] of parsedSums.entries.entries()) {
      const targetPath = path.join(dir, fileName);
      if (!fs.existsSync(targetPath) || !fs.statSync(targetPath).isFile()) {
        errors.push(`missing file listed in SHA256SUMS.txt: ${fileName}`);
        continue;
      }
      const actualHash = sha256File(targetPath);
      if (actualHash !== expectedHash) {
        errors.push(`checksum mismatch for ${fileName}: expected ${expectedHash}, got ${actualHash}`);
      }
    }

    for (const fileName of artifactFiles) {
      if (!parsedSums.entries.has(fileName)) {
        errors.push(`artifact missing from SHA256SUMS.txt: ${fileName}`);
      }
    }
  }

  if (artifactFiles.length === 0) {
    errors.push(`no release artifacts found in ${dir}`);
  }

  const presentTargets = new Set();
  for (const fileName of artifactFiles) {
    const result = verifySingleArtifact(dir, fileName, expectedVersion);
    if (result.target) {
      presentTargets.add(result.target);
    }
    errors.push(...result.errors);
  }

  const requiredTargets = requireAll ? ALL_RELEASE_TARGETS : targets;
  for (const target of requiredTargets) {
    if (!ALL_RELEASE_TARGETS.includes(target)) {
      errors.push(`unknown required target: ${target}`);
      continue;
    }
    if (!presentTargets.has(target)) {
      errors.push(`missing required target artifact: ${target}`);
    }
  }

  return {
    ok: errors.length === 0,
    errors,
    verifiedTargets: Array.from(presentTargets).sort(),
    version: expectedVersion,
  };
}

export function validateReleaseWorkflow(repoRoot) {
  const errors = [];
  const workflowPath = path.join(repoRoot, ".github", "workflows", "release.yml");
  if (!fs.existsSync(workflowPath)) {
    return {
      ok: false,
      errors: ["missing .github/workflows/release.yml"],
    };
  }

  const yml = fs.readFileSync(workflowPath, "utf8");
  const requiredPatterns = [
    { pattern: /^permissions:\s*\n\s*contents:\s*read\b/m, message: "release.yml must set top-level permissions to contents: read" },
    { pattern: /tags:\s*\n\s*-\s*["']?v\*["']?/, message: "release.yml must trigger on v* tags" },
    { pattern: /workflow_dispatch:/, message: "release.yml must support workflow_dispatch" },
    { pattern: /publish:\s*[\s\S]*?type:\s*boolean/, message: "release.yml workflow_dispatch must define boolean publish input" },
    { pattern: /default:\s*false/, message: "release.yml publish input must default to false" },
    { pattern: /macos-15/, message: "release.yml must build macOS artifacts on macos-15" },
    { pattern: /ubuntu-latest/, message: "release.yml must build Linux/Android artifacts on ubuntu-latest" },
    { pattern: /windows-latest/, message: "release.yml must build Windows artifacts on windows-latest" },
    { pattern: /cargo build --manifest-path core\/Cargo\.toml --release -p typica-cli/, message: "release.yml must build typica-cli in release mode" },
    { pattern: /apple\/scripts\/build-rust-ffi\.sh/, message: "release.yml must build Apple Rust FFI" },
    { pattern: /swift build\b[\s\S]*?-c release/, message: "release.yml must build Apple client in release mode" },
    { pattern: /cargo build --manifest-path linux\/Cargo\.toml --release -p typica-linux-app/, message: "release.yml must build typica-linux-app in release mode" },
    { pattern: /cargo install cargo-ndk --version 4\.1\.2 --locked/, message: "release.yml must pin cargo-ndk to version 4.1.2 with --locked" },
    { pattern: /android\/scripts\/build-rust-ffi\.sh/, message: "release.yml must build Android multi-ABI Rust FFI" },
    { pattern: /:app:assembleRelease/, message: "release.yml must assemble Android release APK" },
    { pattern: /SHOULD_PUBLISH:\s*\$\{\{\s*needs\.prepare\.outputs\.should_publish\s*\}\}/, message: "release.yml must pass SHOULD_PUBLISH to Android signing step" },
    { pattern: /\[\s*"\$SHOULD_PUBLISH"\s*=\s*"true"\s*\]/, message: "release.yml must require persistent Android keystore when SHOULD_PUBLISH is true" },
    { pattern: /ANDROID_KEYSTORE_BASE64/, message: "release.yml must support ANDROID_KEYSTORE_BASE64 signing secret" },
    { pattern: /keytool\s+-genkeypair/, message: "release.yml must generate an ephemeral keystore when ANDROID_KEYSTORE_BASE64 is absent" },
    { pattern: /apksigner/, message: "release.yml must locate apksigner for Android release APKs" },
    { pattern: /(?:apksigner|"\$APKSIGNER")\s+sign\b/, message: "release.yml must sign Android release APKs with apksigner" },
    { pattern: /(?:apksigner|"\$APKSIGNER")\s+verify\b/, message: "release.yml must verify signed Android release APKs with apksigner" },
    { pattern: /windows\/scripts\/build-rust-ffi\.ps1\s+-Configuration\s+Release/, message: "release.yml must build Windows Rust FFI in Release configuration" },
    { pattern: /Typica\.App\.csproj\s+-c\s+Release\s+-p:Platform=x64/, message: "release.yml must build WinUI 3 x64 Release package" },
    { pattern: /SHA256SUMS\.txt/, message: "release.yml must generate SHA256SUMS.txt" },
    { pattern: /find\s+\.\s+-maxdepth\s+1\s+-type\s+f\s+!\s+-name\s+['"]?SHA256SUMS\.txt['"]?/, message: "release.yml must exclude SHA256SUMS.txt from checksum inputs" },
    { pattern: /verify-bundle:[\s\S]*?scripts\/verify-release-artifacts\.mjs[\s\S]*?--require-all/, message: "release.yml verify-bundle must run verify-release-artifacts.mjs --require-all" },
    { pattern: /publish-release:[\s\S]*?needs:\s*\[prepare,\s*verify-bundle\][\s\S]*?permissions:\s*\n\s*contents:\s*write/, message: "release.yml must isolate contents: write to publish-release job depending on verify-bundle" },
    { pattern: /gh release create/, message: "release.yml must publish GitHub release on tag/publish runs" },
  ];

  const forbiddenPatterns = [
    {
      pattern: /(?:ls\b|find\b)[^\n]*sha256sum[^\n]*>\s*(?:dist\/)?SHA256SUMS\.txt/,
      message: "release.yml must not redirect sha256sum directly to SHA256SUMS.txt inside the listed directory",
    },
    {
      pattern: /for\s+candidate\s+in[\s\S]*?app-release-unsigned\.apk/,
      message: "release.yml must not accept app-release-unsigned.apk as an unsigned candidate artifact",
    },
    {
      pattern: /cp\s+[^\n]*app-release-unsigned\.apk[^\n]*dist\//,
      message: "release.yml must not copy app-release-unsigned.apk directly to dist/",
    },
    {
      pattern: /- name: Build Rust FFI and assemble Android release APK[\s\S]*?ANDROID_KEYSTORE_[\s\S]*?- name: Sign, stage Android APK, and verify/,
      message: "release.yml must not expose ANDROID_KEYSTORE_* secrets to Android build tooling",
    },
    {
      pattern: /publish-release:[\s\S]*?actions\/checkout/,
      message: "release.yml publish-release job must not run actions/checkout",
    },
  ];

  for (const check of requiredPatterns) {
    if (!check.pattern.test(yml)) {
      errors.push(check.message);
    }
  }
  for (const check of forbiddenPatterns) {
    if (check.pattern.test(yml)) {
      errors.push(check.message);
    }
  }

  const checkoutCount = (yml.match(/uses:\s*actions\/checkout@v4/g) ?? []).length;
  const persistDisabledCount = (
    yml.match(/uses:\s*actions\/checkout@v4\s*\n\s*with:\s*\n\s*persist-credentials:\s*false/g) ?? []
  ).length;
  if (checkoutCount === 0 || checkoutCount !== persistDisabledCount) {
    errors.push("release.yml must set persist-credentials: false on every actions/checkout@v4 step");
  }

  const writePermCount = (yml.match(/contents:\s*write/g) ?? []).length;
  if (writePermCount !== 1) {
    errors.push("release.yml must grant contents: write only in publish-release");
  }

  return {
    ok: errors.length === 0,
    errors,
  };
}

function parseCliArgs(argv) {
  const args = {
    dir: "dist",
    version: "",
    targets: [],
    requireAll: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--dir" || arg === "--dist") {
      args.dir = argv[i + 1] ?? "";
      i += 1;
    } else if (arg === "--version") {
      args.version = argv[i + 1] ?? "";
      i += 1;
    } else if (arg === "--targets") {
      const raw = argv[i + 1] ?? "";
      args.targets = raw
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      i += 1;
    } else if (arg === "--require-all") {
      args.requireAll = true;
    } else if (arg === "--help" || arg === "-h") {
      console.log(
        "usage: node scripts/verify-release-artifacts.mjs [--dir <dist>] [--version <semver>] [--targets <a,b>] [--require-all]",
      );
      process.exit(0);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  return args;
}

export function main() {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const args = parseCliArgs(process.argv.slice(2));
  const resolvedDir = path.resolve(process.cwd(), args.dir);
  const result = verifyReleaseArtifacts({
    dir: resolvedDir,
    version: args.version || undefined,
    targets: args.targets,
    requireAll: args.requireAll,
    repoRoot,
  });

  if (!result.ok) {
    for (const err of result.errors) {
      console.error(`RELEASE ARTIFACT FAIL: ${err}`);
    }
    process.exit(1);
  }

  console.log(
    `RELEASE ARTIFACTS OK (version=${result.version}, targets=${result.verifiedTargets.join(",")})`,
  );
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  main();
}
