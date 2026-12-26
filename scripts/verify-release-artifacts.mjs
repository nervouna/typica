import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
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

const MAC_INFO_PLIST = "Typica.app/Contents/Info.plist";
const MAC_RESOURCES = [
  { name: "Typica.app/Contents/Resources/Typica.icns", isValid: isIcns },
  { name: "Typica.app/Contents/Resources/CoffeeSprig.webp", isValid: isWebp },
  { name: "Typica.app/Contents/Resources/TypicaMark.svg", isValid: isSvgMark },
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
      MAC_INFO_PLIST,
      ...MAC_RESOURCES.map(({ name }) => name),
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

const HOST_CLI_ARCH_MAP = {
  darwin: { target: "cli-macos", arches: { arm64: ["arm64"], x64: ["x86_64"] } },
  linux: { target: "cli-linux", arches: { x64: ["x86_64"], arm64: ["aarch64", "arm64"] } },
  win32: { target: "cli-windows", arches: { x64: ["x64"], arm64: ["arm64"] } },
};

function isUnsafeArchivePath(rawName) {
  if (!rawName || rawName.includes("\0")) {
    return true;
  }
  const slashNormalized = rawName.replace(/\\/g, "/");
  if (slashNormalized.startsWith("/") || /^[A-Za-z]:/.test(slashNormalized)) {
    return true;
  }
  const parts = slashNormalized.split("/").filter((p) => p.length > 0 && p !== ".");
  return parts.some((p) => p === "..");
}

function matchesHostCli(target, arch, platform = process.platform, hostArch = process.arch) {
  const hostSpec = HOST_CLI_ARCH_MAP[platform];
  if (!hostSpec || hostSpec.target !== target) {
    return false;
  }
  const allowedArches = hostSpec.arches[hostArch] ?? [];
  return allowedArches.includes(arch);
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

export function resolveReleaseMetadata(coreVersion, env) {
  const manual = env.EVENT_NAME === "workflow_dispatch";
  const tagPush = env.EVENT_NAME === "push" && env.REF_TYPE === "tag";
  if (!manual && !tagPush) {
    throw new Error("Release workflow requires a manual dispatch or tag push");
  }

  const publish = manual ? env.INPUT_PUBLISH ?? "" : "";
  const trial = manual ? env.INPUT_MACOS_TRIAL ?? "" : "";
  for (const [name, value] of [["publish", publish], ["macos_trial", trial]]) {
    if (!["", "false", "true"].includes(value)) {
      throw new Error(`${name} must be a boolean`);
    }
  }
  const macosTrial = trial === "true";
  const shouldPublish = tagPush || publish === "true";
  if (macosTrial && shouldPublish) {
    throw new Error("macos_trial cannot be combined with publish");
  }

  const manualTag = env.INPUT_TAG?.trim() || `v${coreVersion}`;
  const tag = tagPush ? env.REF_NAME : `v${manualTag.replace(/^v/, "")}`;
  if (!/^v[0-9A-Za-z.+-]+$/.test(tag ?? "") || baseSemver(tag) !== coreVersion) {
    throw new Error("Invalid release tag. Its base version must match the workspace version");
  }
  const version = tag.slice(1);
  return {
    version,
    tag,
    prerelease: version.includes("-"),
    should_publish: shouldPublish,
    macos_trial: macosTrial,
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
    const modeRaw = header.subarray(100, 108).toString("ascii").replace(/\0.*$/, "").trim();
    const mode = modeRaw === "" ? 0 : Number.parseInt(modeRaw, 8);
    if (!Number.isFinite(mode) || mode < 0) {
      throw new Error(`Invalid tar entry mode at offset ${offset}`);
    }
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
    if (combinedName && isUnsafeArchivePath(combinedName)) {
      throw new Error(`unsafe archive entry path: ${combinedName}`);
    }
    const normalizedName = normalizeEntryName(combinedName);
    if (!normalizedName || typeflag === "5" || typeflag === "g") {
      continue;
    }
    if (typeflag === "0" || typeflag === "\0") {
      entries.set(normalizedName, {
        name: normalizedName,
        size,
        mode,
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
    if (rawName && isUnsafeArchivePath(rawName)) {
      throw new Error(`unsafe archive entry path: ${rawName}`);
    }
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

function verifyApplePlist(plistText, expectedVersion, sourceLabel) {
  const errors = [];
  const bundleId = extractPlistString(plistText, "CFBundleIdentifier");
  const bundleExe = extractPlistString(plistText, "CFBundleExecutable");
  const shortVer = extractPlistString(plistText, "CFBundleShortVersionString");
  const pkgType = extractPlistString(plistText, "CFBundlePackageType");
  const bundleVer = extractPlistString(plistText, "CFBundleVersion");
  const icon = extractPlistString(plistText, "CFBundleIconFile");
  if (bundleId !== "io.damao.typica") {
    errors.push(`Info.plist CFBundleIdentifier mismatch in ${sourceLabel}: expected io.damao.typica, got ${bundleId}`);
  }
  if (bundleExe !== "TypicaApp") {
    errors.push(`Info.plist CFBundleExecutable mismatch in ${sourceLabel}: expected TypicaApp, got ${bundleExe}`);
  }
  if (shortVer !== expectedVersion) {
    errors.push(
      `Info.plist CFBundleShortVersionString mismatch in ${sourceLabel}: expected ${expectedVersion}, got ${shortVer}`,
    );
  }
  if (pkgType !== null && pkgType !== "APPL") {
    errors.push(`Info.plist CFBundlePackageType mismatch in ${sourceLabel}: expected APPL, got ${pkgType}`);
  }
  if (bundleVer !== null && bundleVer !== expectedVersion) {
    errors.push(`Info.plist CFBundleVersion mismatch in ${sourceLabel}: expected ${expectedVersion}, got ${bundleVer}`);
  }
  if (icon !== "Typica.icns") {
    errors.push(`Info.plist CFBundleIconFile mismatch in ${sourceLabel}: expected Typica.icns, got ${icon}`);
  }
  return errors;
}

function isIcns(data) {
  if (data.length < 16 || data.toString("latin1", 0, 4) !== "icns" || data.readUInt32BE(4) !== data.length) {
    return false;
  }
  let offset = 8;
  let hasImage = false;
  while (offset + 8 <= data.length) {
    const kind = data.toString("latin1", offset, offset + 4);
    const size = data.readUInt32BE(offset + 4);
    if (size < 8 || offset + size > data.length) {
      return false;
    }
    if (size > 8 && /^ic(?:p[456]|0[4-9]|1[0-4])$/.test(kind)) {
      hasImage = true;
    }
    offset += size;
  }
  return offset === data.length && hasImage;
}

function isWebp(data) {
  if (
    data.length < 20 ||
    data.toString("latin1", 0, 4) !== "RIFF" ||
    data.toString("latin1", 8, 12) !== "WEBP" ||
    data.readUInt32LE(4) + 8 !== data.length
  ) {
    return false;
  }
  let offset = 12;
  let hasImage = false;
  while (offset + 8 <= data.length) {
    const kind = data.toString("latin1", offset, offset + 4);
    const size = data.readUInt32LE(offset + 4);
    if ((kind === "VP8 " && size >= 10) || (kind === "VP8L" && size >= 5)) {
      hasImage = true;
    }
    offset += 8 + size + (size % 2);
  }
  return offset === data.length && hasImage;
}

function isSvgMark(data) {
  const svg = data.toString("utf8").trim();
  const root = /^<svg\b[^>]*\sxmlns="http:\/\/www\.w3\.org\/2000\/svg"[^>]*>([\s\S]*)<\/svg>$/;
  const path = /<path\b[^>]*\sd="\s*[Mm]\s*-?\d[^"]*"[^>]*\/>/;
  const match = svg.match(root);
  return match !== null && path.test(match[1]);
}

function verifyAppleBundle(readFile, expectedVersion, sourceLabel) {
  const errors = [];
  const plist = readFile(MAC_INFO_PLIST);
  if (plist) {
    errors.push(...verifyApplePlist(plist.toString("utf8"), expectedVersion, sourceLabel));
  }
  for (const { name, isValid } of MAC_RESOURCES) {
    const resource = readFile(name);
    if (resource && !isValid(resource)) {
      errors.push(`malformed Mac resource ${name} in ${sourceLabel}`);
    }
  }
  return errors;
}

function verifyReleaseManifest(rawText, rule, expectedArch, expectedVersion, sourceLabel) {
  const errors = [];
  let manifest;
  try {
    manifest = JSON.parse(rawText);
  } catch (err) {
    return { manifest: null, errors: [`invalid release-manifest.json in ${sourceLabel}: ${err.message}`] };
  }
  if (!manifest || typeof manifest !== "object" || Array.isArray(manifest)) {
    return { manifest: null, errors: [`invalid release-manifest.json in ${sourceLabel}: expected JSON object`] };
  }
  if (manifest.target !== rule.target) {
    errors.push(`manifest target mismatch in ${sourceLabel}: expected ${rule.target}, got ${manifest.target}`);
  }
  if (normalizeVersion(manifest.version) !== expectedVersion) {
    errors.push(
      `version mismatch in ${sourceLabel} release-manifest.json: expected ${expectedVersion}, got ${manifest.version}`,
    );
  }
  if (manifest.package !== rule.expectedPackage) {
    errors.push(
      `manifest package mismatch in ${sourceLabel}: expected ${rule.expectedPackage}, got ${manifest.package}`,
    );
  }
  if (expectedArch && manifest.arch !== expectedArch) {
    errors.push(`manifest arch mismatch in ${sourceLabel}: expected ${expectedArch}, got ${manifest.arch}`);
  }
  if (!expectedArch && (typeof manifest.arch !== "string" || manifest.arch.length === 0)) {
    errors.push(`manifest arch missing in ${sourceLabel}`);
  }
  const listedBinaries = Array.isArray(manifest.binaries) ? manifest.binaries : [];
  for (const reqBin of rule.requiredBinaries) {
    if (!listedBinaries.includes(reqBin)) {
      errors.push(`release-manifest.json in ${sourceLabel} missing binary declaration ${reqBin}`);
    }
  }
  return { manifest, errors };
}

function extractEntriesToDir(entries, destDir) {
  for (const [name, entry] of entries.entries()) {
    if (isUnsafeArchivePath(name)) {
      throw new Error(`unsafe archive entry path: ${name}`);
    }
    const targetPath = path.join(destDir, ...name.split("/"));
    fs.mkdirSync(path.dirname(targetPath), { recursive: true });
    fs.writeFileSync(targetPath, entry.readData());
    if (typeof entry.mode === "number") {
      fs.chmodSync(targetPath, entry.mode & 0o777);
    }
  }
}

function runCliSmokeProbe(binPath, expectedVersion, label) {
  const errors = [];
  const probeHome = fs.mkdtempSync(path.join(os.tmpdir(), "typica-cli-smoke-env-"));
  try {
    const configDir = path.join(probeHome, "config");
    const dbPath = path.join(probeHome, "typica.db");
    const blobsDir = path.join(probeHome, "blobs");
    fs.mkdirSync(configDir, { recursive: true });
    fs.mkdirSync(blobsDir, { recursive: true });
    const env = {
      ...process.env,
      HOME: probeHome,
      XDG_CONFIG_HOME: configDir,
      TYPICA_CONFIG_DIR: configDir,
      TYPICA_DB: dbPath,
      TYPICA_BLOBS_DIR: blobsDir,
    };

    let helpOut = "";
    try {
      helpOut = execFileSync(binPath, ["--help"], {
        cwd: probeHome,
        env,
        encoding: "utf8",
        timeout: 15000,
      });
    } catch (err) {
      const detail = err.stderr ? `${err.message}: ${String(err.stderr).trim()}` : err.message;
      errors.push(`CLI smoke --help failed for ${label}: ${detail}`);
      return errors;
    }
    if (!helpOut || !/typica/i.test(helpOut)) {
      errors.push(`CLI smoke --help returned unexpected output for ${label}`);
      return errors;
    }

    const initReq = {
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {
        protocolVersion: "2025-03-26",
        capabilities: {},
        clientInfo: { name: "typica-release-smoke", version: expectedVersion },
      },
    };
    let mcpOut = "";
    try {
      mcpOut = execFileSync(
        binPath,
        ["--config-dir", configDir, "--db", dbPath, "--blobs-dir", blobsDir, "mcp", "--stdio"],
        {
          cwd: probeHome,
          env,
          input: `${JSON.stringify(initReq)}\n`,
          encoding: "utf8",
          timeout: 15000,
        },
      );
    } catch (err) {
      const detail = err.stderr ? `${err.message}: ${String(err.stderr).trim()}` : err.message;
      errors.push(`CLI smoke mcp --stdio initialize failed for ${label}: ${detail}`);
      return errors;
    }

    let initResp = null;
    for (const rawLine of mcpOut.split(/\r?\n/)) {
      const trimmed = rawLine.trim();
      if (!trimmed) {
        continue;
      }
      try {
        const parsed = JSON.parse(trimmed);
        if (parsed && parsed.id === 1) {
          initResp = parsed;
          break;
        }
      } catch {
        continue;
      }
    }
    if (!initResp || initResp.jsonrpc !== "2.0" || initResp.error || !initResp.result) {
      errors.push(`CLI smoke mcp --stdio initialize returned invalid JSON-RPC response for ${label}`);
      return errors;
    }
    const serverInfo = initResp.result.serverInfo;
    if (!serverInfo || typeof serverInfo !== "object") {
      errors.push(`CLI smoke mcp --stdio initialize missing serverInfo for ${label}`);
      return errors;
    }
    if (serverInfo.name !== "typica") {
      errors.push(
        `CLI smoke mcp --stdio serverInfo.name mismatch for ${label}: expected typica, got ${serverInfo.name}`,
      );
    }
    if (typeof serverInfo.version !== "string" || serverInfo.version.length === 0) {
      errors.push(`CLI smoke mcp --stdio serverInfo.version missing for ${label}`);
    } else if (baseSemver(serverInfo.version) !== baseSemver(expectedVersion)) {
      errors.push(
        `CLI smoke mcp --stdio serverInfo.version mismatch for ${label}: expected ${baseSemver(expectedVersion)}, got ${serverInfo.version}`,
      );
    }
  } finally {
    fs.rmSync(probeHome, { recursive: true, force: true });
  }
  return errors;
}

function verifySingleArtifact(
  dir,
  fileName,
  expectedVersion,
  { smoke = true, checksumValid = true, platform = process.platform, hostArch = process.arch } = {},
) {
  const errors = [];
  const classified = classifyArtifact(fileName);
  if (!classified) {
    return {
      target: null,
      smoked: false,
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
      smoked: false,
      errors: [`corrupt archive ${fileName}: ${err.message}`],
    };
  }

  for (const reqFile of rule.requiredFiles) {
    if (!entries.has(reqFile)) {
      errors.push(`missing required entry ${reqFile} in ${fileName}`);
    } else if (rule.format === "zip") {
      try {
        entries.get(reqFile).readData();
      } catch (err) {
        errors.push(`corrupt entry ${reqFile} in ${fileName}: ${err.message}`);
      }
    }
  }

  for (const binPath of rule.requiredBinaries) {
    const entry = entries.get(binPath);
    if (entry && entry.size <= 0) {
      errors.push(`empty binary ${binPath} in ${fileName}`);
    }
    if (entry && rule.format === "targz" && (entry.mode & 0o111) === 0) {
      errors.push(
        `non-executable binary ${binPath} in ${fileName} (mode 0${(entry.mode & 0o777).toString(8)})`,
      );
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

  if (rule.target === "apple-macos") {
    const readFile = (name) => entries.get(name)?.readData();
    errors.push(...verifyAppleBundle(readFile, expectedVersion, fileName));
  }

  let manifest = null;
  if (entries.has("release-manifest.json")) {
    const manifestRes = verifyReleaseManifest(
      entries.get("release-manifest.json").readData().toString("utf8"),
      rule,
      match[1] ?? null,
      expectedVersion,
      fileName,
    );
    manifest = manifestRes.manifest;
    errors.push(...manifestRes.errors);
  }

  let smoked = false;
  const archiveArch = match[1] ?? manifest?.arch ?? null;
  if (
    smoke &&
    checksumValid &&
    errors.length === 0 &&
    matchesHostCli(rule.target, archiveArch, platform, hostArch)
  ) {
    const extractDir = fs.mkdtempSync(path.join(os.tmpdir(), "typica-smoke-extract-"));
    try {
      extractEntriesToDir(entries, extractDir);
      const binPath = path.join(extractDir, ...rule.requiredBinaries[0].split("/"));
      const smokeErrors = runCliSmokeProbe(binPath, expectedVersion, fileName);
      errors.push(...smokeErrors);
      if (smokeErrors.length === 0) {
        smoked = true;
      }
    } catch (err) {
      errors.push(`failed to extract ${fileName} for live smoke: ${err.message}`);
    } finally {
      fs.rmSync(extractDir, { recursive: true, force: true });
    }
  }

  return {
    target: rule.target,
    smoked,
    errors,
  };
}

function verifyStagingDirectory(
  stageDir,
  expectedVersion,
  { smoke = true, platform = process.platform, hostArch = process.arch } = {},
) {
  const errors = [];
  if (!stageDir || !fs.existsSync(stageDir) || !fs.statSync(stageDir).isDirectory()) {
    return {
      target: null,
      smoked: false,
      errors: [`staging directory does not exist: ${stageDir}`],
    };
  }

  const manifestPath = path.join(stageDir, "release-manifest.json");
  if (!fs.existsSync(manifestPath) || !fs.statSync(manifestPath).isFile()) {
    return {
      target: null,
      smoked: false,
      errors: [`missing release-manifest.json in staging directory ${stageDir}`],
    };
  }

  let rawManifestText;
  let parsedTarget = null;
  try {
    rawManifestText = fs.readFileSync(manifestPath, "utf8");
    const parsed = JSON.parse(rawManifestText);
    parsedTarget = parsed?.target ?? null;
  } catch (err) {
    return {
      target: null,
      smoked: false,
      errors: [`invalid release-manifest.json in ${stageDir}: ${err.message}`],
    };
  }

  const rule = ARTIFACT_RULES.find((r) => r.target === parsedTarget);
  if (!rule) {
    return {
      target: null,
      smoked: false,
      errors: [`unknown manifest target in ${stageDir}/release-manifest.json: ${parsedTarget}`],
    };
  }

  const manifestRes = verifyReleaseManifest(rawManifestText, rule, null, expectedVersion, stageDir);
  errors.push(...manifestRes.errors);

  for (const reqFile of rule.requiredFiles) {
    const fullReq = path.join(stageDir, ...reqFile.split("/"));
    if (!fs.existsSync(fullReq) || !fs.statSync(fullReq).isFile()) {
      errors.push(`missing required file ${reqFile} in staging directory ${stageDir}`);
    }
  }

  for (const binRel of rule.requiredBinaries) {
    const fullBin = path.join(stageDir, ...binRel.split("/"));
    if (!fs.existsSync(fullBin) || !fs.statSync(fullBin).isFile()) {
      continue;
    }
    const stat = fs.statSync(fullBin);
    if (stat.size <= 0) {
      errors.push(`empty binary ${binRel} in staging directory ${stageDir}`);
    }
    if (
      process.platform !== "win32" &&
      rule.format === "targz" &&
      (stat.mode & 0o111) === 0
    ) {
      errors.push(
        `non-executable binary ${binRel} in staging directory ${stageDir} (mode 0${(stat.mode & 0o777).toString(8)})`,
      );
    }
  }

  if (rule.target === "apple-macos") {
    const readFile = (name) => {
      const fullPath = path.join(stageDir, name);
      if (!fs.statSync(fullPath, { throwIfNoEntry: false })?.isFile()) {
        return undefined;
      }
      return fs.readFileSync(fullPath);
    };
    errors.push(...verifyAppleBundle(readFile, expectedVersion, stageDir));
  }

  let smoked = false;
  const arch = manifestRes.manifest?.arch ?? null;
  if (smoke && errors.length === 0 && matchesHostCli(rule.target, arch, platform, hostArch)) {
    const binPath = path.join(stageDir, ...rule.requiredBinaries[0].split("/"));
    const smokeErrors = runCliSmokeProbe(binPath, expectedVersion, stageDir);
    errors.push(...smokeErrors);
    if (smokeErrors.length === 0) {
      smoked = true;
    }
  }

  return {
    target: rule.target,
    smoked,
    errors,
  };
}

function isStagingDirectoryCandidate(dir) {
  const entries = fs.readdirSync(dir, { withFileTypes: true });
  const fileNames = new Set(entries.filter((e) => e.isFile()).map((e) => e.name));
  const dirNames = new Set(entries.filter((e) => e.isDirectory()).map((e) => e.name));
  const hasArchive = Array.from(fileNames).some(
    (name) => name.endsWith(".tar.gz") || name.endsWith(".zip") || name.endsWith(".apk"),
  );
  if (fileNames.has("SHA256SUMS.txt") || hasArchive) {
    return false;
  }
  if (fileNames.has("release-manifest.json") || dirNames.has("Typica.app")) {
    return true;
  }
  return (
    fileNames.has("typica") ||
    fileNames.has("typica.exe") ||
    fileNames.has("typica-linux-app") ||
    fileNames.has("Typica.App.exe")
  );
}

export function verifyReleaseArtifacts({
  dir,
  stageDir,
  version,
  targets = [],
  requireAll = false,
  smoke = true,
  platform = process.platform,
  hostArch = process.arch,
  repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), ".."),
}) {
  const errors = [];

  let repoVersions;
  try {
    repoVersions = readRepoVersions(repoRoot);
  } catch (err) {
    return {
      ok: false,
      errors: [err.message],
      verifiedTargets: [],
      smokedTargets: [],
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

  const presentTargets = new Set();
  const smokedTargets = new Set();

  if (stageDir) {
    const stageResult = verifyStagingDirectory(stageDir, expectedVersion, {
      smoke,
      platform,
      hostArch,
    });
    if (stageResult.target) {
      presentTargets.add(stageResult.target);
    }
    if (stageResult.smoked && stageResult.target) {
      smokedTargets.add(stageResult.target);
    }
    errors.push(...stageResult.errors);

    if (!dir) {
      const requiredTargets = requireAll ? ALL_RELEASE_TARGETS : targets;
      for (const target of requiredTargets) {
        if (!ALL_RELEASE_TARGETS.includes(target)) {
          errors.push(`unknown required target: ${target}`);
        } else if (!presentTargets.has(target)) {
          errors.push(`missing required target artifact: ${target}`);
        }
      }
      return {
        ok: errors.length === 0,
        errors,
        verifiedTargets: Array.from(presentTargets).sort(),
        smokedTargets: Array.from(smokedTargets).sort(),
        version: expectedVersion,
      };
    }
  }

  if (!dir || !fs.existsSync(dir) || !fs.statSync(dir).isDirectory()) {
    return {
      ok: false,
      errors: [...errors, `release artifact directory does not exist: ${dir}`],
      verifiedTargets: Array.from(presentTargets).sort(),
      smokedTargets: Array.from(smokedTargets).sort(),
      version: expectedVersion || null,
    };
  }

  if (!stageDir && isStagingDirectoryCandidate(dir)) {
    const stageResult = verifyStagingDirectory(dir, expectedVersion, {
      smoke,
      platform,
      hostArch,
    });
    if (stageResult.target) {
      presentTargets.add(stageResult.target);
    }
    if (stageResult.smoked && stageResult.target) {
      smokedTargets.add(stageResult.target);
    }
    errors.push(...stageResult.errors);

    const requiredTargets = requireAll ? ALL_RELEASE_TARGETS : targets;
    for (const target of requiredTargets) {
      if (!ALL_RELEASE_TARGETS.includes(target)) {
        errors.push(`unknown required target: ${target}`);
      } else if (!presentTargets.has(target)) {
        errors.push(`missing required target artifact: ${target}`);
      }
    }
    return {
      ok: errors.length === 0,
      errors,
      verifiedTargets: Array.from(presentTargets).sort(),
      smokedTargets: Array.from(smokedTargets).sort(),
      version: expectedVersion,
    };
  }

  const sumsPath = path.join(dir, "SHA256SUMS.txt");
  const diskFiles = fs
    .readdirSync(dir, { withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => entry.name)
    .sort();
  const artifactFiles = diskFiles.filter((name) => name !== "SHA256SUMS.txt");
  const checksumFailedFiles = new Set();

  if (!fs.existsSync(sumsPath)) {
    errors.push("missing SHA256SUMS.txt in release directory");
    for (const fileName of artifactFiles) {
      checksumFailedFiles.add(fileName);
    }
  } else {
    const parsedSums = parseChecksumsFile(fs.readFileSync(sumsPath, "utf8"));
    errors.push(...parsedSums.errors);

    for (const [fileName, expectedHash] of parsedSums.entries.entries()) {
      const targetPath = path.join(dir, fileName);
      if (!fs.existsSync(targetPath) || !fs.statSync(targetPath).isFile()) {
        errors.push(`missing file listed in SHA256SUMS.txt: ${fileName}`);
        checksumFailedFiles.add(fileName);
        continue;
      }
      const actualHash = sha256File(targetPath);
      if (actualHash !== expectedHash) {
        errors.push(`checksum mismatch for ${fileName}: expected ${expectedHash}, got ${actualHash}`);
        checksumFailedFiles.add(fileName);
      }
    }

    for (const fileName of artifactFiles) {
      if (!parsedSums.entries.has(fileName)) {
        errors.push(`artifact missing from SHA256SUMS.txt: ${fileName}`);
        checksumFailedFiles.add(fileName);
      }
    }
  }

  if (artifactFiles.length === 0) {
    errors.push(`no release artifacts found in ${dir}`);
  }

  for (const fileName of artifactFiles) {
    const result = verifySingleArtifact(dir, fileName, expectedVersion, {
      smoke,
      checksumValid: !checksumFailedFiles.has(fileName),
      platform,
      hostArch,
    });
    if (result.target) {
      presentTargets.add(result.target);
    }
    if (result.smoked && result.target) {
      smokedTargets.add(result.target);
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
    smokedTargets: Array.from(smokedTargets).sort(),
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
    ...["publish", "macos_trial"].map((input) => ({
      pattern: new RegExp(`^ {6}${input}:\\n(?: {8}[^\\n]*\\n)* {8}default: false\\n {8}type: boolean$`, "m"),
      message: `release.yml workflow_dispatch must define a boolean ${input} input that defaults to false`,
    })),
    { pattern: /^      macos_trial: \$\{\{ steps\.meta\.outputs\.macos_trial \}\}$/m, message: "release.yml prepare must expose the macos_trial output" },
    { pattern: /^          INPUT_MACOS_TRIAL: \$\{\{ inputs\.macos_trial \}\}$/m, message: "release.yml prepare must read the macos_trial input" },
    ...["package-linux", "package-android", "package-windows", "verify-bundle"].map((job) => ({
      pattern: new RegExp(`^  ${job}:\\n    name: [^\\n]+\\n    needs: [^\\n]+\\n    if: needs\\.prepare\\.outputs\\.macos_trial == 'false'$`, "m"),
      message: `release.yml ${job} must run only outside macos_trial mode`,
    })),
    { pattern: /^  verify-bundle:\n    name: [^\n]+\n    needs: \[prepare, package-macos, package-linux, package-android, package-windows\]$/m, message: "release.yml verify-bundle must depend on all packaging jobs" },
    { pattern: /^  publish-release:\n    name: [^\n]+\n    needs: \[prepare, verify-bundle\]\n    if: needs\.prepare\.outputs\.macos_trial == 'false' && needs\.prepare\.outputs\.should_publish == 'true'$/m, message: "release.yml publish-release must require a verified full bundle and explicit publish mode" },
    { pattern: /- uses: actions\/upload-artifact@v4\n        if: needs\.prepare\.outputs\.macos_trial == 'false'\n        with:\n          name: release-macos\n          path: dist\/typica-\*\.tar\.gz\n          if-no-files-found: error/, message: "release.yml full release macOS upload must include only the archives" },
    { pattern: /- uses: actions\/upload-artifact@v4\n        if: needs\.prepare\.outputs\.macos_trial == 'true'\n        with:\n          name: typica-macos-trial-\$\{\{ github\.sha \}\}\n          path: \|\n            dist\/typica-\*\.tar\.gz\n            dist\/SHA256SUMS\.txt\n          if-no-files-found: error/, message: "release.yml must upload both macOS archives and SHA256SUMS.txt in a trial artifact named with the source SHA" },
    { pattern: /macos-15/, message: "release.yml must build macOS artifacts on macos-15" },
    { pattern: /ubuntu-latest/, message: "release.yml must build Linux/Android artifacts on ubuntu-latest" },
    { pattern: /windows-latest/, message: "release.yml must build Windows artifacts on windows-latest" },
    { pattern: /cargo build --manifest-path core\/Cargo\.toml --release -p typica-cli/, message: "release.yml must build typica-cli in release mode" },
    { pattern: /package-macos:[\s\S]*?chmod \+x stage\/cli\/typica[\s\S]*?package-linux:/, message: "release.yml package-macos must chmod +x stage/cli/typica" },
    { pattern: /apple\/scripts\/build-rust-ffi\.sh/, message: "release.yml must build Apple Rust FFI" },
    { pattern: /swift build\b[\s\S]*?-c release/, message: "release.yml must build Apple client in release mode" },
    { pattern: /chmod \+x stage\/apple\/Typica\.app\/Contents\/MacOS\/TypicaApp/, message: "release.yml must chmod +x TypicaApp" },
    { pattern: /<key>CFBundleIdentifier<\/key>\s*\n\s*<string>io\.damao\.typica<\/string>/, message: "release.yml must set Info.plist CFBundleIdentifier to io.damao.typica" },
    { pattern: /scripts\/verify-release-artifacts\.mjs --dir dist --version "\$VERSION" --targets "cli-macos,apple-macos"/, message: "release.yml package-macos must verify cli-macos,apple-macos" },
    { pattern: /cargo build --manifest-path linux\/Cargo\.toml --release -p typica-linux-app/, message: "release.yml must build typica-linux-app in release mode" },
    { pattern: /package-linux:[\s\S]*?chmod \+x stage\/cli\/typica[\s\S]*?package-android:/, message: "release.yml package-linux must chmod +x stage/cli/typica" },
    { pattern: /chmod \+x stage\/linux\/typica-linux-app/, message: "release.yml must chmod +x typica-linux-app" },
    { pattern: /scripts\/verify-release-artifacts\.mjs --dir dist --version "\$VERSION" --targets "cli-linux,linux-app"/, message: "release.yml package-linux must verify cli-linux,linux-app" },
    { pattern: /scripts\/verify-release-artifacts\.mjs --dir dist --version "\$VERSION" --targets "android-apk"/, message: "release.yml package-android must verify android-apk" },
    { pattern: /scripts\/verify-release-artifacts\.mjs --dir dist --version "\$env:VERSION" --targets "cli-windows,windows-app"/, message: "release.yml package-windows must verify cli-windows,windows-app" },
    { pattern: /cargo install cargo-ndk --version 4\.1\.2 --locked/, message: "release.yml must pin cargo-ndk to version 4.1.2 with --locked" },
    { pattern: /android\/scripts\/build-rust-ffi\.sh/, message: "release.yml must build Android multi-ABI Rust FFI" },
    { pattern: /:app:assembleRelease/, message: "release.yml must assemble Android release APK" },
    { pattern: /SHOULD_PUBLISH:\s*\$\{\{\s*needs\.prepare\.outputs\.should_publish\s*\}\}/, message: "release.yml must pass SHOULD_PUBLISH to Android signing step" },
    { pattern: /\[\s*"\$SHOULD_PUBLISH"\s*=\s*"true"\s*\]/, message: "release.yml must require persistent Android keystore when SHOULD_PUBLISH is true" },
    { pattern: /ANDROID_KEYSTORE_BASE64/, message: "release.yml must support ANDROID_KEYSTORE_BASE64 signing secret" },
    { pattern: /keytool\s+-genkeypair/, message: "release.yml must generate an ephemeral keystore when ANDROID_KEYSTORE_BASE64 is absent" },
    { pattern: /apksigner/, message: "release.yml must locate apksigner for Android release APKs" },
    { pattern: /(?:apksigner|"\$APKSIGNER")\s+sign\b/, message: "release.yml must sign Android release APKs with apksigner" },
    { pattern: /--v4-signing-enabled\s+false/, message: "release.yml must pass --v4-signing-enabled false to apksigner sign" },
    { pattern: /rm\s+-f[^\n]*\.idsig/, message: "release.yml must clean up any apksigner .idsig sidecar files" },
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
      pattern: /^  prepare:\n[\s\S]*?\$\{\{\s*secrets\b[\s\S]*?^  package-linux:/m,
      message: "release.yml prepare and package-macos must not read secrets",
    },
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
    {
      pattern: /(?:"\$APKSIGNER"|apksigner)\s+sign(?:[^\n]*\\\r?\n)*[^\n]*--out\s+"?\$OUT_APK"?/,
      message: "release.yml must stage apksigner output outside dist/ instead of --out $OUT_APK",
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
    dir: "",
    stageDir: "",
    version: "",
    targets: [],
    requireAll: false,
    smoke: true,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--dir" || arg === "--dist") {
      args.dir = argv[i + 1] ?? "";
      i += 1;
    } else if (arg === "--stage-dir" || arg === "--staging-dir") {
      args.stageDir = argv[i + 1] ?? "";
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
    } else if (arg === "--no-smoke") {
      args.smoke = false;
    } else if (arg === "--help" || arg === "-h") {
      console.log(
        "usage: node scripts/verify-release-artifacts.mjs [--dir <dist>] [--stage-dir <stage>] [--version <semver>] [--targets <a,b>] [--require-all] [--no-smoke]",
      );
      process.exit(0);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  if (!args.dir && !args.stageDir) {
    args.dir = "dist";
  }
  return args;
}

export function main() {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const args = parseCliArgs(process.argv.slice(2));
  const resolvedDir = args.dir ? path.resolve(process.cwd(), args.dir) : undefined;
  const resolvedStageDir = args.stageDir ? path.resolve(process.cwd(), args.stageDir) : undefined;
  const result = verifyReleaseArtifacts({
    dir: resolvedDir,
    stageDir: resolvedStageDir,
    version: args.version || undefined,
    targets: args.targets,
    requireAll: args.requireAll,
    smoke: args.smoke,
    repoRoot,
  });

  if (!result.ok) {
    for (const err of result.errors) {
      console.error(`RELEASE ARTIFACT FAIL: ${err}`);
    }
    process.exit(1);
  }

  const smokedText = result.smokedTargets.length > 0 ? result.smokedTargets.join(",") : "none";
  console.log(
    `RELEASE ARTIFACTS OK (version=${result.version}, targets=${result.verifiedTargets.join(",")}, smoked=${smokedText})`,
  );
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  main();
}
