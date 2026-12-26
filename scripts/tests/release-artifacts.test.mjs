import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";
import {
  ALL_RELEASE_TARGETS,
  readRepoVersions,
  validateReleaseWorkflow,
  verifyReleaseArtifacts,
} from "../verify-release-artifacts.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function createTarBuffer(entries) {
  const blocks = [];
  for (const entry of entries) {
    const data = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data, "utf8");
    const header = Buffer.alloc(512, 0);
    const nameBytes = Buffer.from(entry.name, "utf8");
    if (nameBytes.length > 100) {
      throw new Error(`tar entry name too long for test helper: ${entry.name}`);
    }
    nameBytes.copy(header, 0);
    const modeOctal = (entry.mode ?? 0o755).toString(8).padStart(7, "0");
    header.write(`${modeOctal}\0`, 100, 8, "ascii");
    header.write("0000000\0", 108, 8, "ascii");
    header.write("0000000\0", 116, 8, "ascii");
    header.write(`${data.length.toString(8).padStart(11, "0")}\0`, 124, 12, "ascii");
    header.write("00000000000\0", 136, 12, "ascii");
    header.fill(0x20, 148, 156);
    header.write("0", 156, 1, "ascii");
    header.write("ustar\0", 257, 6, "ascii");
    header.write("00", 263, 2, "ascii");
    let sum = 0;
    for (let i = 0; i < 512; i += 1) {
      sum += header[i];
    }
    header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148, 8, "ascii");
    blocks.push(header);
    if (data.length > 0) {
      blocks.push(data);
      const rem = data.length % 512;
      if (rem !== 0) {
        blocks.push(Buffer.alloc(512 - rem, 0));
      }
    }
  }
  blocks.push(Buffer.alloc(1024, 0));
  return Buffer.concat(blocks);
}

function createTarGzBuffer(entries) {
  return zlib.gzipSync(createTarBuffer(entries));
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let c = i;
    for (let j = 0; j < 8; j += 1) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let crc = 0xffffffff;
  for (let i = 0; i < buf.length; i += 1) {
    crc = CRC_TABLE[(crc ^ buf[i]) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function createZipParts(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;

  for (const entry of entries) {
    const nameBuf = Buffer.from(entry.name, "utf8");
    const raw = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data, "utf8");
    const compressed = entry.deflate ? zlib.deflateRawSync(raw) : raw;
    const method = entry.deflate ? 8 : 0;
    const crc = crc32(raw);

    const local = Buffer.alloc(30 + nameBuf.length);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0, 6);
    local.writeUInt16LE(method, 8);
    local.writeUInt16LE(0, 10);
    local.writeUInt16LE(0, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(raw.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28);
    nameBuf.copy(local, 30);

    localParts.push(local, compressed);

    const central = Buffer.alloc(46 + nameBuf.length);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0, 8);
    central.writeUInt16LE(method, 10);
    central.writeUInt16LE(0, 12);
    central.writeUInt16LE(0, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(compressed.length, 20);
    central.writeUInt32LE(raw.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(0, 38);
    central.writeUInt32LE(offset, 42);
    nameBuf.copy(central, 46);
    centralParts.push(central);

    offset += local.length + compressed.length;
  }

  return {
    localBuf: Buffer.concat(localParts),
    centralBuf: Buffer.concat(centralParts),
    entryCount: entries.length,
  };
}

function buildEocd(entryCount, centralSize, centralOffset) {
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entryCount, 8);
  eocd.writeUInt16LE(entryCount, 10);
  eocd.writeUInt32LE(centralSize, 12);
  eocd.writeUInt32LE(centralOffset, 16);
  eocd.writeUInt16LE(0, 20);
  return eocd;
}

function createZipBuffer(entries) {
  const { localBuf, centralBuf, entryCount } = createZipParts(entries);
  const eocd = buildEocd(entryCount, centralBuf.length, localBuf.length);
  return Buffer.concat([localBuf, centralBuf, eocd]);
}

function buildApkSigningBlock(schemeId = 0x7109871a) {
  const payload = Buffer.from("mock-apk-signing-block-payload", "utf8");
  const pairLen = BigInt(4 + payload.length);
  const pairBuf = Buffer.alloc(8 + Number(pairLen));
  pairBuf.writeBigUInt64LE(pairLen, 0);
  pairBuf.writeUInt32LE(schemeId, 8);
  payload.copy(pairBuf, 12);

  const blockSize = BigInt(pairBuf.length + 8 + 16);
  const block = Buffer.alloc(8 + Number(blockSize));
  block.writeBigUInt64LE(blockSize, 0);
  pairBuf.copy(block, 8);
  block.writeBigUInt64LE(blockSize, 8 + pairBuf.length);
  Buffer.from("APK Sig Block 42", "ascii").copy(block, 8 + pairBuf.length + 8);
  return block;
}

function createSignedApkBuffer(entries, { mode = "v2" } = {}) {
  if (mode === "v1") {
    return createZipBuffer([
      ...entries,
      { name: "META-INF/CERT.SF", data: Buffer.from("Signature-Version: 1.0\n") },
      { name: "META-INF/CERT.RSA", data: Buffer.from("mock-pkcs7-signature") },
    ]);
  }
  const schemeId = mode === "v3" ? 0xf05368c0 : 0x7109871a;
  const { localBuf, centralBuf, entryCount } = createZipParts(entries);
  const sigBlock = buildApkSigningBlock(schemeId);
  const centralOffset = localBuf.length + sigBlock.length;
  const eocd = buildEocd(entryCount, centralBuf.length, centralOffset);
  return Buffer.concat([localBuf, sigBlock, centralBuf, eocd]);
}

function buildApplePlist(version) {
  return [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<plist version="1.0">',
    "<dict>",
    "  <key>CFBundleIdentifier</key>",
    "  <string>io.damao.typica</string>",
    "  <key>CFBundleExecutable</key>",
    "  <string>TypicaApp</string>",
    "  <key>CFBundleIconFile</key>",
    "  <string>Typica.icns</string>",
    "  <key>CFBundleShortVersionString</key>",
    `  <string>${version}</string>`,
    "</dict>",
    "</plist>",
  ].join("\n");
}

const macResourceNames = ["Typica.icns", "CoffeeSprig.webp", "TypicaMark.svg"];

function macResourceEntries() {
  return macResourceNames.map((name) => ({
    name: `Typica.app/Contents/Resources/${name}`,
    data: fs.readFileSync(path.join(REPO_ROOT, "apple", "MacResources", name)),
  }));
}

function writeStageEntries(stageDir, entries) {
  for (const entry of entries) {
    const destination = path.join(stageDir, entry.name);
    fs.mkdirSync(path.dirname(destination), { recursive: true });
    fs.writeFileSync(destination, entry.data, { mode: entry.mode });
  }
}

function manifestJson(target, version, pkg, arch, binaries) {
  return JSON.stringify({
    target,
    version,
    package: pkg,
    arch,
    binaries,
  });
}

function writeChecksums(dir, fileNames) {
  const lines = fileNames.map((name) => {
    const hash = crypto.createHash("sha256").update(fs.readFileSync(path.join(dir, name))).digest("hex");
    return `${hash}  ${name}`;
  });
  fs.writeFileSync(path.join(dir, "SHA256SUMS.txt"), `${lines.join("\n")}\n`, "utf8");
}

function makeMockCliScript(version = "0.1.0", { serverName = "typica", helpText = "Typica personal knowledge & media CLI", exitCode = 0 } = {}) {
  const safeHelp = helpText.replace(/'/g, "'\"'\"'");
  return Buffer.from(
    [
      "#!/bin/sh",
      'for arg in "$@"; do',
      '  if [ "$arg" = "--help" ]; then',
      `    printf '%s\\nUsage: typica [OPTIONS] <COMMAND>\\n' '${safeHelp}'`,
      `    exit ${exitCode}`,
      "  fi",
      "done",
      "while IFS= read -r line; do",
      '  [ -z "$line" ] && continue',
      `  printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"${serverName}","version":"${version}"}}}\\n'`,
      "done",
      `exit ${exitCode}`,
      "",
    ].join("\n"),
    "utf8",
  );
}

function buildCompleteDistDir(dir, version = "0.1.0", overrides = {}) {
  const artifacts = {
    "typica-cli-macos-arm64.tar.gz": createTarGzBuffer([
      { name: "typica", data: makeMockCliScript(version) },
      {
        name: "release-manifest.json",
        data: manifestJson("cli-macos", version, "typica-cli", "arm64", ["typica"]),
      },
    ]),
    "typica-apple-macos-arm64.tar.gz": createTarGzBuffer([
      { name: "Typica.app/Contents/MacOS/TypicaApp", data: Buffer.from("macos-app-bin") },
      { name: "Typica.app/Contents/Info.plist", data: buildApplePlist(version) },
      ...macResourceEntries(),
      {
        name: "release-manifest.json",
        data: manifestJson("apple-macos", version, "Typica", "arm64", [
          "Typica.app/Contents/MacOS/TypicaApp",
        ]),
      },
    ]),
    "typica-cli-linux-x86_64.tar.gz": createTarGzBuffer([
      { name: "typica", data: makeMockCliScript(version) },
      {
        name: "release-manifest.json",
        data: manifestJson("cli-linux", version, "typica-cli", "x86_64", ["typica"]),
      },
    ]),
    "typica-linux-x86_64.tar.gz": createTarGzBuffer([
      { name: "typica-linux-app", data: Buffer.from("linux-gtk-bin") },
      {
        name: "release-manifest.json",
        data: manifestJson("linux-app", version, "typica-linux-app", "x86_64", [
          "typica-linux-app",
        ]),
      },
    ]),
    [`typica-android-${version}.apk`]: createSignedApkBuffer([
      { name: "AndroidManifest.xml", data: Buffer.from("axml"), deflate: true },
      { name: "classes.dex", data: Buffer.from("dex-bytecode"), deflate: true },
      { name: "lib/arm64-v8a/libtypica_ffi.so", data: Buffer.from("elf-arm64") },
      { name: "lib/armeabi-v7a/libtypica_ffi.so", data: Buffer.from("elf-armv7") },
      { name: "lib/x86_64/libtypica_ffi.so", data: Buffer.from("elf-x86_64") },
    ]),
    "typica-cli-windows-x64.zip": createZipBuffer([
      { name: "typica.exe", data: Buffer.from("win-cli-exe"), deflate: true },
      {
        name: "release-manifest.json",
        data: manifestJson("cli-windows", version, "typica-cli", "x64", ["typica.exe"]),
      },
    ]),
    "typica-windows-x64.zip": createZipBuffer([
      { name: "Typica.App.exe", data: Buffer.from("win-app-exe"), deflate: true },
      { name: "typica_ffi.dll", data: Buffer.from("win-ffi-dll"), deflate: true },
      {
        name: "release-manifest.json",
        data: manifestJson("windows-app", version, "Typica.App", "x64", [
          "Typica.App.exe",
          "typica_ffi.dll",
        ]),
      },
    ]),
    ...overrides,
  };

  for (const [name, content] of Object.entries(artifacts)) {
    if (content === null) {
      continue;
    }
    fs.writeFileSync(path.join(dir, name), content);
  }
  const written = Object.entries(artifacts)
    .filter(([, content]) => content !== null)
    .map(([name]) => name)
    .sort();
  writeChecksums(dir, written);
  return written;
}

test("verifyReleaseArtifacts passes on complete multi-platform release bundle", () => {
  const dir = makeTempDir("typica-rel-ok-");
  try {
    buildCompleteDistDir(dir, "0.1.0");
    const result = verifyReleaseArtifacts({
      dir,
      version: "0.1.0",
      requireAll: true,
      repoRoot: REPO_ROOT,
    });
    assert.equal(result.ok, true, result.errors.join("\n"));
    assert.deepEqual(result.errors, []);
    assert.deepEqual(result.verifiedTargets.sort(), [...ALL_RELEASE_TARGETS].sort());
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("verifyReleaseArtifacts supports single-target local packaging and rejects missing targets under requireAll", () => {
  const dir = makeTempDir("typica-rel-partial-");
  try {
    const buf = createTarGzBuffer([
      { name: "typica", data: makeMockCliScript("0.1.0") },
      {
        name: "release-manifest.json",
        data: manifestJson("cli-macos", "0.1.0", "typica-cli", "arm64", ["typica"]),
      },
    ]);
    fs.writeFileSync(path.join(dir, "typica-cli-macos-arm64.tar.gz"), buf);
    writeChecksums(dir, ["typica-cli-macos-arm64.tar.gz"]);

    const partial = verifyReleaseArtifacts({
      dir,
      version: "0.1.0",
      targets: ["cli-macos"],
      repoRoot: REPO_ROOT,
    });
    assert.equal(partial.ok, true, partial.errors.join("\n"));

    const full = verifyReleaseArtifacts({
      dir,
      version: "0.1.0",
      requireAll: true,
      repoRoot: REPO_ROOT,
    });
    assert.equal(full.ok, false);
    assert.ok(full.errors.some((e) => e.includes("apple-macos")));
    assert.ok(full.errors.some((e) => e.includes("android-apk")));
    assert.ok(full.errors.some((e) => e.includes("windows-app")));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("verifyReleaseArtifacts fails clearly on missing SHA256SUMS.txt, missing files, unlisted files, and checksum mismatches", () => {
  const dir = makeTempDir("typica-rel-sha-");
  try {
    const files = buildCompleteDistDir(dir, "0.1.0");

    const sumsPath = path.join(dir, "SHA256SUMS.txt");
    const savedSums = fs.readFileSync(sumsPath, "utf8");
    fs.unlinkSync(sumsPath);
    const noSums = verifyReleaseArtifacts({ dir, version: "0.1.0", requireAll: true, repoRoot: REPO_ROOT });
    assert.equal(noSums.ok, false);
    assert.ok(noSums.errors.some((e) => e.includes("SHA256SUMS.txt")));

    fs.writeFileSync(sumsPath, `${savedSums}${"0".repeat(64)}  missing-artifact.tar.gz\n`, "utf8");
    const missingListed = verifyReleaseArtifacts({ dir, version: "0.1.0", repoRoot: REPO_ROOT });
    assert.equal(missingListed.ok, false);
    assert.ok(missingListed.errors.some((e) => e.includes("missing-artifact.tar.gz")));

    fs.writeFileSync(sumsPath, savedSums, "utf8");
    fs.writeFileSync(path.join(dir, files[0]), Buffer.from("tampered-bytes"));
    const mismatch = verifyReleaseArtifacts({ dir, version: "0.1.0", repoRoot: REPO_ROOT });
    assert.equal(mismatch.ok, false);
    assert.ok(mismatch.errors.some((e) => e.includes("checksum mismatch") && e.includes(files[0])));

    buildCompleteDistDir(dir, "0.1.0");
    fs.writeFileSync(path.join(dir, "typica-cli-linux-aarch64.tar.gz"), Buffer.from("extra"));
    const unlisted = verifyReleaseArtifacts({ dir, version: "0.1.0", repoRoot: REPO_ROOT });
    assert.equal(unlisted.ok, false);
    assert.ok(
      unlisted.errors.some(
        (e) => e.includes("typica-cli-linux-aarch64.tar.gz") && e.includes("SHA256SUMS.txt"),
      ),
    );
    buildCompleteDistDir(dir, "0.1.0");
    fs.writeFileSync(path.join(dir, "typica-android-0.1.0.apk.idsig"), Buffer.from("v4-idsig-sidecar"));
    const idsigRes = verifyReleaseArtifacts({ dir, version: "0.1.0", targets: ["android-apk"], repoRoot: REPO_ROOT });
    assert.equal(idsigRes.ok, false);
    assert.ok(idsigRes.errors.some((e) => e.includes("typica-android-0.1.0.apk.idsig")));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("verifyReleaseArtifacts fails clearly on empty binaries, missing archive entries, and version/manifest mismatches", () => {
  const dirEmpty = makeTempDir("typica-rel-empty-");
  try {
    buildCompleteDistDir(dirEmpty, "0.1.0", {
      "typica-cli-linux-x86_64.tar.gz": createTarGzBuffer([
        { name: "typica", data: Buffer.alloc(0) },
        {
          name: "release-manifest.json",
          data: manifestJson("cli-linux", "0.1.0", "typica-cli", "x86_64", ["typica"]),
        },
      ]),
      "typica-windows-x64.zip": createZipBuffer([
        { name: "Typica.App.exe", data: Buffer.from("win-app") },
        { name: "typica_ffi.dll", data: Buffer.alloc(0) },
        {
          name: "release-manifest.json",
          data: manifestJson("windows-app", "0.1.0", "Typica.App", "x64", [
            "Typica.App.exe",
            "typica_ffi.dll",
          ]),
        },
      ]),
    });
    const emptyRes = verifyReleaseArtifacts({ dir: dirEmpty, version: "0.1.0", repoRoot: REPO_ROOT });
    assert.equal(emptyRes.ok, false);
    assert.ok(emptyRes.errors.some((e) => e.includes("empty") && e.includes("typica")));
    assert.ok(emptyRes.errors.some((e) => e.includes("empty") && e.includes("typica_ffi.dll")));
  } finally {
    fs.rmSync(dirEmpty, { recursive: true, force: true });
  }

  const dirStruct = makeTempDir("typica-rel-struct-");
  try {
    buildCompleteDistDir(dirStruct, "0.1.0", {
      "typica-android-0.1.0.apk": createSignedApkBuffer([
        { name: "AndroidManifest.xml", data: Buffer.from("axml") },
        { name: "classes.dex", data: Buffer.from("dex") },
        { name: "lib/arm64-v8a/libtypica_ffi.so", data: Buffer.from("arm64") },
      ]),
      "typica-apple-macos-arm64.tar.gz": createTarGzBuffer([
        { name: "Typica.app/Contents/MacOS/TypicaApp", data: Buffer.from("macos-app") },
        { name: "Typica.app/Contents/Info.plist", data: buildApplePlist("9.9.9") },
        ...macResourceEntries(),
        {
          name: "release-manifest.json",
          data: manifestJson("apple-macos", "0.2.0", "Typica", "arm64", [
            "Typica.app/Contents/MacOS/TypicaApp",
          ]),
        },
      ]),
    });
    const badRes = verifyReleaseArtifacts({ dir: dirStruct, version: "0.1.0", repoRoot: REPO_ROOT });
    assert.equal(badRes.ok, false);
    assert.ok(badRes.errors.some((e) => e.includes("armeabi-v7a/libtypica_ffi.so")));
    assert.ok(badRes.errors.some((e) => e.includes("x86_64/libtypica_ffi.so")));
    assert.ok(badRes.errors.some((e) => e.includes("CFBundleShortVersionString")));
    assert.ok(badRes.errors.some((e) => e.includes("version mismatch")));
  } finally {
    fs.rmSync(dirStruct, { recursive: true, force: true });
  }
});

test("repository versions and .github/workflows/release.yml satisfy release packaging invariants", () => {
  const versions = readRepoVersions(REPO_ROOT);
  assert.equal(versions.core, versions.linux);
  assert.equal(versions.core, versions.android);
  assert.equal(versions.core, versions.backend);

  const workflowResult = validateReleaseWorkflow(REPO_ROOT);
  assert.equal(workflowResult.ok, true, workflowResult.errors.join("\n"));
  assert.deepEqual(workflowResult.errors, []);
});

test("release metadata and job dependencies route tag pushes and manual flags", (t) => {
  const yml = fs.readFileSync(path.join(REPO_ROOT, ".github", "workflows", "release.yml"), "utf8");
  const metadata = yml.match(/id: meta\n[\s\S]*?node --input-type=module -e '\n([\s\S]*?)\n {10}'/)[1];
  const jobs = Object.fromEntries(Array.from(
    yml.split("\njobs:\n")[1].matchAll(/^ {2}([\w-]+):\n([\s\S]*?)(?=^ {2}[\w-]+:\n|(?![\s\S]))/gm),
    ([, name, body]) => [name, body.split("\n    steps:\n")[0]],
  ));
  const allPackages = ["package-macos", "package-linux", "package-android", "package-windows"];
  const fullDryRun = ["prepare", ...allPackages, "verify-bundle"];
  const fullPublish = [...fullDryRun, "publish-release"];
  const trial = ["prepare", "package-macos"];
  const { core } = readRepoVersions(REPO_ROOT);
  const tag = `v${core}-rc.1`;
  const push = { EVENT_NAME: "push", REF_TYPE: "tag", REF_NAME: tag, INPUT_PUBLISH: "", INPUT_MACOS_TRIAL: "" };
  const cases = [
    { name: "default manual dry run", expected: fullDryRun },
    { name: "manual publish", env: { INPUT_PUBLISH: "true", INPUT_TAG: core }, expected: fullPublish },
    { name: "tag push", env: push, expected: fullPublish, tag },
    { name: "tag push ignores trial flag", env: { ...push, INPUT_MACOS_TRIAL: "true" }, expected: fullPublish, tag },
    { name: "macOS trial", env: { INPUT_MACOS_TRIAL: "true" }, expected: trial },
    { name: "macOS trial with a metadata tag", env: { INPUT_MACOS_TRIAL: "true", INPUT_TAG: tag }, expected: trial, tag },
    { name: "trial and publish", env: { INPUT_MACOS_TRIAL: "true", INPUT_PUBLISH: "true" }, error: /macos_trial.*publish/ },
    { name: "invalid trial flag", env: { INPUT_MACOS_TRIAL: "yes" }, error: /macos_trial.*boolean/ },
    { name: "invalid publish flag", env: { INPUT_PUBLISH: "1" }, error: /publish.*boolean/ },
    { name: "invalid release tag", env: { INPUT_TAG: "v0.1.0\nshould_publish=true" }, error: /invalid release tag/i },
    { name: "invalid pushed tag", env: { ...push, REF_NAME: "not-a-version" }, error: /invalid release tag/i },
  ];

  const dir = makeTempDir("typica-release-routing-");
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  for (const [index, { name, env, expected, tag: expectedTag = `v${core}`, error }] of cases.entries()) {
    const outputFile = path.join(dir, `${index}.txt`);
    fs.writeFileSync(outputFile, "");
    const result = spawnSync(process.execPath, ["--input-type=module", "-e", metadata], {
      cwd: REPO_ROOT,
      encoding: "utf8",
      env: {
        ...process.env,
        EVENT_NAME: "workflow_dispatch",
        REF_TYPE: "branch",
        REF_NAME: "main",
        INPUT_PUBLISH: "false",
        INPUT_MACOS_TRIAL: "false",
        INPUT_TAG: "",
        GITHUB_OUTPUT: outputFile,
        ...env,
      },
    });
    const output = fs.readFileSync(outputFile, "utf8");
    if (error) {
      assert.equal(result.status, 1, name);
      assert.match(result.stderr, error, name);
      assert.equal(output, "", `${name} must fail prepare before emitting job outputs`);
      continue;
    }

    assert.equal(result.status, 0, `${name}: ${result.stderr}`);
    const outputs = Object.fromEntries(output.trim().split("\n").map((line) => line.split("=")));
    assert.equal(outputs.tag, expectedTag, name);
    assert.equal(outputs.version, expectedTag.slice(1), name);
    assert.equal(outputs.prerelease, String(expectedTag.includes("-")), name);
    assert.equal(outputs.macos_trial, String(expected === trial), name);
    assert.equal(outputs.should_publish, String(expected === fullPublish), name);

    const ran = [];
    for (const [job, header] of Object.entries(jobs)) {
      const needs = header.match(/^    needs: (.+)$/m)?.[1].replace(/^\[|\]$/g, "").split(/,\s*/) ?? [];
      const condition = header.match(/^    if: (.+)$/m)?.[1];
      const matches = condition?.split(" && ").every((clause) => {
        const comparison = clause.match(/^needs\.prepare\.outputs\.(\w+) == '(true|false)'$/);
        assert.ok(comparison, `unexpected workflow condition for ${job}: ${clause}`);
        return outputs[comparison[1]] === comparison[2];
      }) ?? true;
      if (matches && needs.every((dependency) => ran.includes(dependency))) {
        ran.push(job);
      }
    }
    assert.deepEqual(ran, expected, name);
  }
});

test("verifyReleaseArtifacts rejects unsigned APKs and incomplete v1 signatures, and accepts v1/v3 signed APKs", () => {
  const baseApkEntries = [
    { name: "AndroidManifest.xml", data: Buffer.from("axml"), deflate: true },
    { name: "classes.dex", data: Buffer.from("dex-bytecode"), deflate: true },
    { name: "lib/arm64-v8a/libtypica_ffi.so", data: Buffer.from("elf-arm64") },
    { name: "lib/armeabi-v7a/libtypica_ffi.so", data: Buffer.from("elf-armv7") },
    { name: "lib/x86_64/libtypica_ffi.so", data: Buffer.from("elf-x86_64") },
  ];

  const dirUnsigned = makeTempDir("typica-rel-apk-unsigned-");
  try {
    buildCompleteDistDir(dirUnsigned, "0.1.0", {
      "typica-android-0.1.0.apk": createZipBuffer(baseApkEntries),
    });
    const res = verifyReleaseArtifacts({
      dir: dirUnsigned,
      version: "0.1.0",
      targets: ["android-apk"],
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("unsigned APK")));
  } finally {
    fs.rmSync(dirUnsigned, { recursive: true, force: true });
  }

  const dirPartialV1 = makeTempDir("typica-rel-apk-partial-v1-");
  try {
    buildCompleteDistDir(dirPartialV1, "0.1.0", {
      "typica-android-0.1.0.apk": createZipBuffer([
        ...baseApkEntries,
        { name: "META-INF/CERT.SF", data: Buffer.from("Signature-Version: 1.0\n") },
        { name: "META-INF/CERT.RSA", data: Buffer.alloc(0) },
      ]),
    });
    const res = verifyReleaseArtifacts({
      dir: dirPartialV1,
      version: "0.1.0",
      targets: ["android-apk"],
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("unsigned APK")));
  } finally {
    fs.rmSync(dirPartialV1, { recursive: true, force: true });
  }

  const dirV1 = makeTempDir("typica-rel-apk-v1-");
  try {
    buildCompleteDistDir(dirV1, "0.1.0", {
      "typica-android-0.1.0.apk": createSignedApkBuffer(baseApkEntries, { mode: "v1" }),
    });
    const res = verifyReleaseArtifacts({
      dir: dirV1,
      version: "0.1.0",
      requireAll: true,
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, true, res.errors.join("\n"));
  } finally {
    fs.rmSync(dirV1, { recursive: true, force: true });
  }

  const dirV3 = makeTempDir("typica-rel-apk-v3-");
  try {
    buildCompleteDistDir(dirV3, "0.1.0", {
      "typica-android-0.1.0.apk": createSignedApkBuffer(baseApkEntries, { mode: "v3" }),
    });
    const res = verifyReleaseArtifacts({
      dir: dirV3,
      version: "0.1.0",
      requireAll: true,
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, true, res.errors.join("\n"));
  } finally {
    fs.rmSync(dirV3, { recursive: true, force: true });
  }
});

test("verifyReleaseArtifacts rejects SHA256SUMS.txt self-inclusion", () => {
  const dir = makeTempDir("typica-rel-self-sum-");
  try {
    buildCompleteDistDir(dir, "0.1.0");
    const sumsPath = path.join(dir, "SHA256SUMS.txt");
    const existing = fs.readFileSync(sumsPath, "utf8");
    fs.writeFileSync(sumsPath, `${existing}${"a".repeat(64)}  SHA256SUMS.txt\n`, "utf8");
    const res = verifyReleaseArtifacts({ dir, version: "0.1.0", requireAll: true, repoRoot: REPO_ROOT });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("SHA256SUMS.txt")));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("validateReleaseWorkflow rejects regressions in routing, checksums, and signing", () => {
  const originalYml = fs.readFileSync(path.join(REPO_ROOT, ".github", "workflows", "release.yml"), "utf8");

  const dirSelfSum = makeTempDir("typica-wf-selfsum-");
  try {
    fs.mkdirSync(path.join(dirSelfSum, ".github", "workflows"), { recursive: true });
    const brokenYml = originalYml.replace(
      /\(cd dist && find \. -maxdepth 1 -type f ! -name 'SHA256SUMS\.txt'[^\n]*\)/,
      "(cd dist && LC_ALL=C ls -1 | sort | xargs sha256sum > SHA256SUMS.txt)",
    );
    assert.notEqual(brokenYml, originalYml);
    fs.writeFileSync(path.join(dirSelfSum, ".github", "workflows", "release.yml"), brokenYml, "utf8");
    const res = validateReleaseWorkflow(dirSelfSum);
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("SHA256SUMS.txt")));
  } finally {
    fs.rmSync(dirSelfSum, { recursive: true, force: true });
  }

  const dirUnsigned = makeTempDir("typica-wf-unsigned-");
  try {
    fs.mkdirSync(path.join(dirUnsigned, ".github", "workflows"), { recursive: true });
    const brokenYml = originalYml
      .replace(/apksigner/g, "disabled_tool")
      .replace(/\$APKSIGNER/g, "$DISABLED_TOOL")
      .replace(
        /UNSIGNED_APK="android\/app\/build\/outputs\/apk\/release\/app-release-unsigned\.apk"/,
        'for candidate in android/app/build/outputs/apk/release/app-release-unsigned.apk; do cp "$candidate" "dist/typica-android-${VERSION}.apk"; done',
      );
    fs.writeFileSync(path.join(dirUnsigned, ".github", "workflows", "release.yml"), brokenYml, "utf8");
    const res = validateReleaseWorkflow(dirUnsigned);
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("apksigner") || e.includes("app-release-unsigned.apk")));
  } finally {
    fs.rmSync(dirUnsigned, { recursive: true, force: true });
  }

  const mutations = [
    ...["package-linux", "package-android", "package-windows", "verify-bundle", "publish-release"].map((job) => ({
      name: `missing ${job} trial guard`,
      mutate: (yml) => yml.replace(new RegExp(`(\\n  ${job}:\\n[^\\n]*\\n[^\\n]*\\n)    if: [^\\n]*\\n`), "$1"),
      expectedText: job,
    })),
    {
      name: "verify-bundle ignores an Android packaging failure",
      mutate: (yml) => yml.replace("package-linux, package-android, package-windows]", "package-linux, package-windows]"),
      expectedText: "verify-bundle",
    },
    {
      name: "missing trial checksums",
      mutate: (yml) => yml.replace("            dist/SHA256SUMS.txt\n", ""),
      expectedText: "trial artifact",
    },
    {
      name: "missing source commit in trial artifact name",
      mutate: (yml) => yml.replace("typica-macos-trial-${{ github.sha }}", "typica-macos-trial"),
      expectedText: "source SHA",
    },
    {
      name: "signing secret read by macOS job",
      mutate: (yml) => yml.replace(
        "    runs-on: macos-15\n",
        "    runs-on: macos-15\n    env:\n      ANDROID_KEYSTORE_BASE64: ${{ secrets.ANDROID_KEYSTORE_BASE64 }}\n",
      ),
      expectedText: "prepare and package-macos",
    },
    {
      name: "unpinned cargo-ndk",
      mutate: (yml) => yml.replace("cargo install cargo-ndk --version 4.1.2 --locked", "cargo install cargo-ndk --locked"),
      expectedText: "cargo-ndk",
    },
    {
      name: "secrets in Android build step",
      mutate: (yml) =>
        yml.replace(
          "- name: Build Rust FFI and assemble Android release APK\n",
          "- name: Build Rust FFI and assemble Android release APK\n        env:\n          ANDROID_KEYSTORE_BASE64: ${{ secrets.ANDROID_KEYSTORE_BASE64 }}\n",
        ),
      expectedText: "ANDROID_KEYSTORE_*",
    },
    {
      name: "missing SHOULD_PUBLISH guard",
      mutate: (yml) => yml.replace('elif [ "$SHOULD_PUBLISH" = "true" ]; then', "elif false; then"),
      expectedText: "SHOULD_PUBLISH",
    },
    {
      name: "top-level contents: write",
      mutate: (yml) => yml.replace("permissions:\n  contents: read", "permissions:\n  contents: write"),
      expectedText: "contents: read",
    },
    {
      name: "missing persist-credentials: false",
      mutate: (yml) => yml.replace("persist-credentials: false", "fetch-depth: 1"),
      expectedText: "persist-credentials",
    },
    {
      name: "missing chmod +x on staged macOS CLI binary",
      mutate: (yml) => yml.replace("chmod +x stage/cli/typica\n", ""),
      expectedText: "chmod +x",
    },
    {
      name: "missing Info.plist bundle identifier",
      mutate: (yml) => yml.replace("io.damao.typica", "io.example.other"),
      expectedText: "io.damao.typica",
    },
    {
      name: "missing macOS package verification step",
      mutate: (yml) => yml.replace('--targets "cli-macos,apple-macos"', '--targets "apple-macos"'),
      expectedText: "cli-macos,apple-macos",
    },
    {
      name: "missing Linux package verification step",
      mutate: (yml) => yml.replace('--targets "cli-linux,linux-app"', '--targets "linux-app"'),
      expectedText: "cli-linux,linux-app",
    },
    {
      name: "apksigner outputs directly to dist/ OUT_APK",
      mutate: (yml) => yml.replace('--out "$SIGNED_APK"', '--out "$OUT_APK"'),
      expectedText: "$OUT_APK",
    },
    {
      name: "missing --v4-signing-enabled false on apksigner",
      mutate: (yml) => yml.replaceAll("--v4-signing-enabled false", "--v3-signing-enabled true"),
      expectedText: "--v4-signing-enabled false",
    },
    {
      name: "missing .idsig cleanup in Android signing step",
      mutate: (yml) => yml.replaceAll(".idsig", ".tmp"),
      expectedText: ".idsig",
    },
  ];

  for (const item of mutations) {
    const tmp = makeTempDir("typica-wf-sec-");
    try {
      fs.mkdirSync(path.join(tmp, ".github", "workflows"), { recursive: true });
      const mutated = item.mutate(originalYml);
      assert.notEqual(mutated, originalYml, `mutation did not change workflow: ${item.name}`);
      fs.writeFileSync(path.join(tmp, ".github", "workflows", "release.yml"), mutated, "utf8");
      const res = validateReleaseWorkflow(tmp);
      assert.equal(res.ok, false, `expected failure for ${item.name}`);
      assert.ok(
        res.errors.some((e) => e.includes(item.expectedText)),
        `expected error mentioning ${item.expectedText} for ${item.name}, got: ${res.errors.join("; ")}`,
      );
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  }
});

test("verifyReleaseArtifacts executes live CLI --help and mcp --stdio initialize smoke on host-matching archive", { skip: process.platform === "win32" }, () => {
  const isMac = process.platform === "darwin";
  const hostTarget = isMac ? "cli-macos" : "cli-linux";
  const hostArch = isMac
    ? (process.arch === "arm64" ? "arm64" : "x86_64")
    : (process.arch === "arm64" ? "aarch64" : "x86_64");
  const fileName = isMac ? `typica-cli-macos-${hostArch}.tar.gz` : `typica-cli-linux-${hostArch}.tar.gz`;

  const dirOk = makeTempDir("typica-rel-smoke-ok-");
  try {
    const markerPath = path.join(dirOk, "smoke-invoked.log");
    const script = Buffer.from(
      [
        "#!/bin/sh",
        `printf '%s\\n' "$*" >> '${markerPath}'`,
        'for arg in "$@"; do',
        '  if [ "$arg" = "--help" ]; then',
        '    echo "Typica personal knowledge & media CLI"',
        "    exit 0",
        "  fi",
        "done",
        "while IFS= read -r line; do",
        '  [ -z "$line" ] && continue',
        '  printf \'{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"typica","version":"0.1.0"}}}\\n\'',
        "done",
        "",
      ].join("\n"),
      "utf8",
    );
    fs.writeFileSync(
      path.join(dirOk, fileName),
      createTarGzBuffer([
        { name: "typica", data: script, mode: 0o755 },
        {
          name: "release-manifest.json",
          data: manifestJson(hostTarget, "0.1.0", "typica-cli", hostArch, ["typica"]),
        },
      ]),
    );
    writeChecksums(dirOk, [fileName]);
    const res = verifyReleaseArtifacts({
      dir: dirOk,
      version: "0.1.0",
      targets: [hostTarget],
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, true, res.errors.join("\n"));
    assert.ok(res.smokedTargets.includes(hostTarget), `expected smokedTargets to include ${hostTarget}`);
    const log = fs.readFileSync(markerPath, "utf8");
    assert.match(log, /--help/);
    assert.match(log, /mcp --stdio/);
  } finally {
    fs.rmSync(dirOk, { recursive: true, force: true });
  }

  const dirBadServer = makeTempDir("typica-rel-smoke-bad-");
  try {
    fs.writeFileSync(
      path.join(dirBadServer, fileName),
      createTarGzBuffer([
        { name: "typica", data: makeMockCliScript("0.1.0", { serverName: "wrong-server" }), mode: 0o755 },
        {
          name: "release-manifest.json",
          data: manifestJson(hostTarget, "0.1.0", "typica-cli", hostArch, ["typica"]),
        },
      ]),
    );
    writeChecksums(dirBadServer, [fileName]);
    const res = verifyReleaseArtifacts({
      dir: dirBadServer,
      version: "0.1.0",
      targets: [hostTarget],
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("serverInfo")), res.errors.join("\n"));
  } finally {
    fs.rmSync(dirBadServer, { recursive: true, force: true });
  }

  const dirBadHelp = makeTempDir("typica-rel-smoke-help-");
  try {
    fs.writeFileSync(
      path.join(dirBadHelp, fileName),
      createTarGzBuffer([
        { name: "typica", data: makeMockCliScript("0.1.0", { exitCode: 2 }), mode: 0o755 },
        {
          name: "release-manifest.json",
          data: manifestJson(hostTarget, "0.1.0", "typica-cli", hostArch, ["typica"]),
        },
      ]),
    );
    writeChecksums(dirBadHelp, [fileName]);
    const res = verifyReleaseArtifacts({
      dir: dirBadHelp,
      version: "0.1.0",
      targets: [hostTarget],
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("--help") || e.includes("smoke")), res.errors.join("\n"));
  } finally {
    fs.rmSync(dirBadHelp, { recursive: true, force: true });
  }
});

test("verifyReleaseArtifacts skips live smoke on non-host OS/arch CLI archives", () => {
  const dir = makeTempDir("typica-rel-cross-");
  try {
    const fileName = "typica-cli-linux-x86_64.tar.gz";
    fs.writeFileSync(
      path.join(dir, fileName),
      createTarGzBuffer([
        { name: "typica", data: Buffer.from("non-host-elf-placeholder"), mode: 0o755 },
        {
          name: "release-manifest.json",
          data: manifestJson("cli-linux", "0.1.0", "typica-cli", "x86_64", ["typica"]),
        },
      ]),
    );
    writeChecksums(dir, [fileName]);
    const res = verifyReleaseArtifacts({
      dir,
      version: "0.1.0",
      targets: ["cli-linux"],
      platform: "darwin",
      hostArch: "arm64",
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, true, res.errors.join("\n"));
    assert.deepEqual(res.smokedTargets, []);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("verifyReleaseArtifacts rejects non-executable binaries, missing release-manifest.json, bad Info.plist, and path traversal", () => {
  const dirNonExec = makeTempDir("typica-rel-nonexec-");
  try {
    buildCompleteDistDir(dirNonExec, "0.1.0", {
      "typica-cli-macos-arm64.tar.gz": createTarGzBuffer([
        { name: "typica", data: makeMockCliScript("0.1.0"), mode: 0o644 },
        {
          name: "release-manifest.json",
          data: manifestJson("cli-macos", "0.1.0", "typica-cli", "arm64", ["typica"]),
        },
      ]),
      "typica-apple-macos-arm64.tar.gz": createTarGzBuffer([
        { name: "Typica.app/Contents/MacOS/TypicaApp", data: Buffer.from("macos-app-bin"), mode: 0o644 },
        { name: "Typica.app/Contents/Info.plist", data: buildApplePlist("0.1.0") },
        ...macResourceEntries(),
        {
          name: "release-manifest.json",
          data: manifestJson("apple-macos", "0.1.0", "Typica", "arm64", [
            "Typica.app/Contents/MacOS/TypicaApp",
          ]),
        },
      ]),
      "typica-linux-x86_64.tar.gz": createTarGzBuffer([
        { name: "typica-linux-app", data: Buffer.from("linux-gtk-bin"), mode: 0o644 },
        {
          name: "release-manifest.json",
          data: manifestJson("linux-app", "0.1.0", "typica-linux-app", "x86_64", [
            "typica-linux-app",
          ]),
        },
      ]),
    });
    const res = verifyReleaseArtifacts({
      dir: dirNonExec,
      version: "0.1.0",
      requireAll: true,
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("non-executable") && e.includes("typica")));
    assert.ok(res.errors.some((e) => e.includes("non-executable") && e.includes("TypicaApp")));
    assert.ok(res.errors.some((e) => e.includes("non-executable") && e.includes("typica-linux-app")));
  } finally {
    fs.rmSync(dirNonExec, { recursive: true, force: true });
  }

  const dirNoManifest = makeTempDir("typica-rel-nomanifest-");
  try {
    buildCompleteDistDir(dirNoManifest, "0.1.0", {
      "typica-cli-linux-x86_64.tar.gz": createTarGzBuffer([
        { name: "typica", data: makeMockCliScript("0.1.0"), mode: 0o755 },
      ]),
    });
    const res = verifyReleaseArtifacts({
      dir: dirNoManifest,
      version: "0.1.0",
      targets: ["cli-linux"],
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("release-manifest.json")));
  } finally {
    fs.rmSync(dirNoManifest, { recursive: true, force: true });
  }

  const dirBadPlist = makeTempDir("typica-rel-badplist-");
  try {
    const badPlist = buildApplePlist("0.1.0").replace("io.damao.typica", "com.evil.spoof");
    buildCompleteDistDir(dirBadPlist, "0.1.0", {
      "typica-apple-macos-arm64.tar.gz": createTarGzBuffer([
        { name: "Typica.app/Contents/MacOS/TypicaApp", data: Buffer.from("macos-app-bin"), mode: 0o755 },
        { name: "Typica.app/Contents/Info.plist", data: badPlist },
        ...macResourceEntries(),
        {
          name: "release-manifest.json",
          data: manifestJson("apple-macos", "0.1.0", "Typica", "arm64", [
            "Typica.app/Contents/MacOS/TypicaApp",
          ]),
        },
      ]),
    });
    const res = verifyReleaseArtifacts({
      dir: dirBadPlist,
      version: "0.1.0",
      targets: ["apple-macos"],
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("CFBundleIdentifier")));
  } finally {
    fs.rmSync(dirBadPlist, { recursive: true, force: true });
  }

  const dirTraversal = makeTempDir("typica-rel-traversal-");
  try {
    buildCompleteDistDir(dirTraversal, "0.1.0", {
      "typica-cli-linux-x86_64.tar.gz": createTarGzBuffer([
        { name: "../escaped", data: Buffer.from("bad"), mode: 0o755 },
        { name: "typica", data: makeMockCliScript("0.1.0"), mode: 0o755 },
        {
          name: "release-manifest.json",
          data: manifestJson("cli-linux", "0.1.0", "typica-cli", "x86_64", ["typica"]),
        },
      ]),
    });
    const res = verifyReleaseArtifacts({
      dir: dirTraversal,
      version: "0.1.0",
      targets: ["cli-linux"],
      repoRoot: REPO_ROOT,
    });
    assert.equal(res.ok, false);
    assert.ok(res.errors.some((e) => e.includes("unsafe")));
  } finally {
    fs.rmSync(dirTraversal, { recursive: true, force: true });
  }
});

test("verifyReleaseArtifacts validates extracted staging directories with live CLI smoke and rejects missing manifests or non-executable binaries", { skip: process.platform === "win32" }, () => {
  const isMac = process.platform === "darwin";
  const hostTarget = isMac ? "cli-macos" : "cli-linux";
  const hostArch = isMac
    ? (process.arch === "arm64" ? "arm64" : "x86_64")
    : (process.arch === "arm64" ? "aarch64" : "x86_64");

  const stageCli = makeTempDir("typica-stage-cli-");
  try {
    fs.writeFileSync(path.join(stageCli, "typica"), makeMockCliScript("0.1.0"), { mode: 0o755 });
    fs.writeFileSync(
      path.join(stageCli, "release-manifest.json"),
      manifestJson(hostTarget, "0.1.0", "typica-cli", hostArch, ["typica"]),
    );

    const okViaStage = verifyReleaseArtifacts({
      stageDir: stageCli,
      version: "0.1.0",
      repoRoot: REPO_ROOT,
    });
    assert.equal(okViaStage.ok, true, okViaStage.errors.join("\n"));
    assert.ok(okViaStage.smokedTargets.includes(hostTarget));

    const okViaDir = verifyReleaseArtifacts({
      dir: stageCli,
      version: "0.1.0",
      repoRoot: REPO_ROOT,
    });
    assert.equal(okViaDir.ok, true, okViaDir.errors.join("\n"));
    assert.ok(okViaDir.smokedTargets.includes(hostTarget));

    fs.chmodSync(path.join(stageCli, "typica"), 0o644);
    const nonExec = verifyReleaseArtifacts({
      stageDir: stageCli,
      version: "0.1.0",
      repoRoot: REPO_ROOT,
    });
    assert.equal(nonExec.ok, false);
    assert.ok(nonExec.errors.some((e) => e.includes("non-executable")));

    fs.chmodSync(path.join(stageCli, "typica"), 0o755);
    fs.unlinkSync(path.join(stageCli, "release-manifest.json"));
    const noManifest = verifyReleaseArtifacts({
      stageDir: stageCli,
      version: "0.1.0",
      repoRoot: REPO_ROOT,
    });
    assert.equal(noManifest.ok, false);
    assert.ok(noManifest.errors.some((e) => e.includes("release-manifest.json")));
  } finally {
    fs.rmSync(stageCli, { recursive: true, force: true });
  }

  const stageApple = makeTempDir("typica-stage-apple-");
  try {
    const macOsDir = path.join(stageApple, "Typica.app", "Contents", "MacOS");
    fs.mkdirSync(macOsDir, { recursive: true });
    fs.writeFileSync(path.join(macOsDir, "TypicaApp"), Buffer.from("macos-app-bin"), { mode: 0o755 });
    fs.writeFileSync(path.join(stageApple, "Typica.app", "Contents", "Info.plist"), buildApplePlist("0.1.0"));
    writeStageEntries(stageApple, macResourceEntries());
    fs.writeFileSync(
      path.join(stageApple, "release-manifest.json"),
      manifestJson("apple-macos", "0.1.0", "Typica", "arm64", ["Typica.app/Contents/MacOS/TypicaApp"]),
    );
    const okApple = verifyReleaseArtifacts({
      stageDir: stageApple,
      version: "0.1.0",
      repoRoot: REPO_ROOT,
    });
    assert.equal(okApple.ok, true, okApple.errors.join("\n"));
  } finally {
    fs.rmSync(stageApple, { recursive: true, force: true });
  }
});

test("verifyReleaseArtifacts checks Mac identity resources and icon association in archives and staging", () => {
  const version = "0.1.0";
  const plist = buildApplePlist(version);
  const resources = macResourceEntries();
  const plistPath = "Typica.app/Contents/Info.plist";
  const entries = [
    { name: "Typica.app/Contents/MacOS/TypicaApp", data: "macos-app-bin", mode: 0o755 },
    { name: plistPath, data: plist },
    ...resources,
    {
      name: "release-manifest.json",
      data: manifestJson("apple-macos", version, "Typica", "arm64", ["Typica.app/Contents/MacOS/TypicaApp"]),
    },
  ];
  const scenarios = [
    { entries },
    {
      entries: entries.map((entry) => {
        if (entry.name !== plistPath) {
          return entry;
        }
        return { ...entry, data: plist.replace("Typica.icns", "Another.icns") };
      }),
      error: "CFBundleIconFile mismatch",
    },
    {
      entries: entries.map((entry) => {
        if (entry.name !== plistPath) {
          return entry;
        }
        const data = plist.replace("  <key>CFBundleIconFile</key>\n  <string>Typica.icns</string>\n", "");
        return { ...entry, data };
      }),
      error: "CFBundleIconFile mismatch",
    },
  ];

  for (const resource of resources) {
    scenarios.push({
      entries: entries.filter((entry) => entry.name !== resource.name),
      error: resource.name,
    });
    scenarios.push({
      entries: entries.map((entry) => {
        if (entry !== resource) {
          return entry;
        }
        return { ...entry, data: resource.data.subarray(0, resource.data.length - 8) };
      }),
      error: `malformed Mac resource ${resource.name}`,
    });
  }

  for (const scenario of scenarios) {
    const dir = makeTempDir("typica-rel-mac-identity-");
    try {
      const stageDir = path.join(dir, "stage");
      const distDir = path.join(dir, "dist");
      fs.mkdirSync(distDir);
      writeStageEntries(stageDir, scenario.entries);

      const fileName = "typica-apple-macos-arm64.tar.gz";
      fs.writeFileSync(path.join(distDir, fileName), createTarGzBuffer(scenario.entries));
      writeChecksums(distDir, [fileName]);

      const options = { version, targets: ["apple-macos"], repoRoot: REPO_ROOT };
      for (const input of [{ dir: distDir }, { stageDir }]) {
        const result = verifyReleaseArtifacts({ ...options, ...input });
        if (scenario.error) {
          assert.equal(result.ok, false);
          assert.ok(result.errors.some((error) => error.includes(scenario.error)), result.errors.join("\n"));
        } else {
          assert.equal(result.ok, true, result.errors.join("\n"));
        }
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }
});
