import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  commandExists as defaultCommandExists,
  resolvePowerShellCommand,
  shouldRunAndroidGradle,
  shouldRunWindowsCoreTests,
  supportsMinDotnetVersion,
} from "./check-gates.mjs";

export const COLD_START_BUDGET_MS = 80;
export const BENCHMARK_PLATFORMS = ["core", "apple", "android", "linux", "windows"];

const DEFAULT_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const MEASURED_MARKER_RE = /MEASURED_COLD_START_MS\s*=\s*(-?\d+(?:\.\d+)?)/g;

export function parseMeasuredColdStartMs(output) {
  const measurementsMs = [];
  for (const match of String(output ?? "").matchAll(MEASURED_MARKER_RE)) {
    const value = Number(match[1]);
    if (Number.isFinite(value) && value >= 0) {
      measurementsMs.push(value);
    }
  }
  return {
    measuredMs: measurementsMs.length > 0 ? Math.max(...measurementsMs) : null,
    measurementsMs,
  };
}

export function evaluateLatencyBudget(measuredMs, budgetMs = COLD_START_BUDGET_MS, requireMeasured = false) {
  if (measuredMs === null || measuredMs === undefined) {
    if (requireMeasured) {
      return {
        ok: false,
        reason: "missing MEASURED_COLD_START_MS measurement",
      };
    }
    return { ok: true, reason: null };
  }
  if (!Number.isFinite(measuredMs)) {
    return {
      ok: false,
      reason: `invalid MEASURED_COLD_START_MS value: ${String(measuredMs)}`,
    };
  }
  if (measuredMs >= budgetMs) {
    return {
      ok: false,
      reason: `cold start ${measuredMs.toFixed(2)} ms meets or exceeds ${budgetMs} ms budget`,
    };
  }
  return { ok: true, reason: null };
}

export function parseCargoTestSummary(output) {
  const matches = Array.from(
    String(output ?? "").matchAll(/test result:\s*(\w+)\.\s*(\d+)\s+passed;\s*(\d+)\s+failed/g)
  );
  if (matches.length === 0) {
    return { ok: false, passed: 0, failed: 0 };
  }
  let passed = 0;
  let failed = 0;
  let allOk = true;
  for (const m of matches) {
    if (m[1] !== "ok") {
      allOk = false;
    }
    passed += Number(m[2]);
    failed += Number(m[3]);
  }
  return {
    ok: allOk && passed > 0 && failed === 0,
    passed,
    failed,
  };
}

export function parseSwiftTestSummary(output) {
  const matches = Array.from(
    String(output ?? "").matchAll(/Executed\s+(\d+)\s+tests?,\s+with\s+(\d+)\s+failures?/g)
  );
  if (matches.length === 0) {
    return { ok: false, executed: 0, failures: 0 };
  }
  const last = matches[matches.length - 1];
  const executed = Number(last[1]);
  const failures = Number(last[2]);
  return {
    ok: executed > 0 && failures === 0,
    executed,
    failures,
  };
}

export function parseDotnetTestSummary(output) {
  const text = String(output ?? "");
  const compactMatches = Array.from(
    text.matchAll(/Failed:\s*(\d+),\s*Passed:\s*(\d+)/g)
  );
  if (compactMatches.length > 0) {
    let failed = 0;
    let passed = 0;
    for (const m of compactMatches) {
      failed += Number(m[1]);
      passed += Number(m[2]);
    }
    return {
      ok: passed > 0 && failed === 0,
      passed,
      failed,
    };
  }

  const lines = text.split(/\r?\n/);
  let foundDetailed = false;
  let total = 0;
  let passed = 0;
  let failed = 0;
  let inDetailedSummary = false;

  for (const line of lines) {
    const totalMatch = line.match(/^\s*Total tests:\s*(\d+)\s*$/);
    if (totalMatch) {
      foundDetailed = true;
      total += Number(totalMatch[1]);
      inDetailedSummary = true;
      continue;
    }
    if (!inDetailedSummary) {
      continue;
    }
    const passedMatch = line.match(/^\s*Passed:\s*(\d+)\s*$/);
    if (passedMatch) {
      passed += Number(passedMatch[1]);
      continue;
    }
    const failedMatch = line.match(/^\s*Failed:\s*(\d+)\s*$/);
    if (failedMatch) {
      failed += Number(failedMatch[1]);
      continue;
    }
    if (/^\s*Skipped:\s*\d+\s*$/.test(line) || line.trim() === "") {
      continue;
    }
    inDetailedSummary = false;
  }

  if (!foundDetailed) {
    return { ok: false, passed: 0, failed: 0 };
  }

  return {
    ok: total > 0 && passed > 0 && failed === 0,
    passed,
    failed,
  };
}

function defaultRunStep(cmd, args, cwd) {
  const started = performance.now();
  const res = spawnSync(cmd, args, {
    cwd,
    encoding: "utf8",
    maxBuffer: 20 * 1024 * 1024,
  });
  const durationMs = Math.round(performance.now() - started);
  return {
    status: res.status ?? 1,
    stdout: res.stdout ?? "",
    stderr: res.stderr ?? "",
    error: res.error ? res.error.message : null,
    durationMs,
  };
}

function extractFailureDetail(step) {
  if (step.error) {
    return step.error;
  }
  const combined = `${step.stdout ?? ""}\n${step.stderr ?? ""}`.trim();
  if (!combined) {
    return `command exited with status ${step.status}`;
  }
  const lines = combined.split(/\r?\n/).filter((line) => line.trim().length > 0);
  return lines.slice(-6).join(" | ");
}

function makeSkippedResult(budgetMs, command, reason) {
  return {
    status: "skipped",
    budgetMs,
    measuredMs: null,
    measurementsMs: [],
    durationMs: 0,
    command,
    reason,
  };
}

function evaluatePlatformStep({
  step,
  budgetMs,
  command,
  requireMeasured = false,
  parseTestSummary = null,
}) {
  const combined = `${step.stdout ?? ""}\n${step.stderr ?? ""}`;
  const { measuredMs, measurementsMs } = parseMeasuredColdStartMs(combined);

  if (step.status !== 0) {
    return {
      status: "failed",
      budgetMs,
      measuredMs,
      measurementsMs,
      durationMs: step.durationMs,
      command,
      reason: extractFailureDetail(step),
    };
  }

  if (parseTestSummary) {
    const parsed = parseTestSummary(combined);
    if (!parsed.ok) {
      return {
        status: "failed",
        budgetMs,
        measuredMs,
        measurementsMs,
        durationMs: step.durationMs,
        command,
        reason: "benchmark test runner did not report passing executed tests",
      };
    }
  }

  const budgetCheck = evaluateLatencyBudget(measuredMs, budgetMs, requireMeasured);
  if (!budgetCheck.ok) {
    return {
      status: "failed",
      budgetMs,
      measuredMs,
      measurementsMs,
      durationMs: step.durationMs,
      command,
      reason: budgetCheck.reason,
    };
  }

  return {
    status: "passed",
    budgetMs,
    measuredMs,
    measurementsMs,
    durationMs: step.durationMs,
    command,
    reason: null,
  };
}

function runCoreBenchmark({ root, budgetMs, fileExists, commandExists, runStep }) {
  const manifest = path.join(root, "core", "Cargo.toml");
  const args = [
    "test",
    "-p",
    "typica-storage",
    "--test",
    "storage_tests",
    "temp_dir_sqlite_wal_cold_open_latency_and_schema",
    "--",
    "--nocapture",
  ];
  const command = `cargo ${args.join(" ")}`;
  if (!fileExists(manifest) || !commandExists("cargo")) {
    return makeSkippedResult(budgetMs, command, "cargo or core/Cargo.toml not available");
  }
  const step = runStep("cargo", args, path.join(root, "core"));
  return evaluatePlatformStep({
    step,
    budgetMs,
    command,
    requireMeasured: true,
    parseTestSummary: parseCargoTestSummary,
  });
}

function runAppleBenchmark({ root, platform, budgetMs, fileExists, commandExists, runStep }) {
  const appleDir = path.join(root, "apple");
  const pkgSwift = path.join(appleDir, "Package.swift");
  const command = "swift test --filter ColdStartBenchmarkTests";
  if (platform !== "darwin") {
    return makeSkippedResult(budgetMs, command, "Apple benchmarks require macOS");
  }
  if (!fileExists(pkgSwift) || !commandExists("swift") || !commandExists("cargo")) {
    return makeSkippedResult(budgetMs, command, "swift, cargo, or apple/Package.swift not available");
  }

  const buildFfiScript = path.join(appleDir, "scripts", "build-rust-ffi.sh");
  let prepDuration = 0;
  if (fileExists(buildFfiScript)) {
    const prep = runStep("sh", ["scripts/build-rust-ffi.sh"], appleDir);
    prepDuration = prep.durationMs;
    if (prep.status !== 0) {
      return {
        status: "failed",
        budgetMs,
        measuredMs: null,
        measurementsMs: [],
        durationMs: prepDuration,
        command: "sh scripts/build-rust-ffi.sh",
        reason: extractFailureDetail(prep),
      };
    }
  }

  const step = runStep("swift", ["test", "--filter", "ColdStartBenchmarkTests"], appleDir);
  const result = evaluatePlatformStep({
    step,
    budgetMs,
    command,
    requireMeasured: true,
    parseTestSummary: parseSwiftTestSummary,
  });
  result.durationMs += prepDuration;
  return result;
}

function runAndroidBenchmark({
  root,
  platform,
  env,
  budgetMs,
  fileExists,
  dirExists,
  commandExists,
  supportsMinGradle,
  runStep,
}) {
  const androidDir = path.join(root, "android");
  const hasSettingsGradle = fileExists(path.join(androidDir, "settings.gradle.kts"));
  const gradlewName = platform === "win32" ? "gradlew.bat" : "gradlew";
  const gradlewPath = path.join(androidDir, gradlewName);
  const gradleArgs = [
    "--no-daemon",
    "--rerun-tasks",
    ":app:testDebugUnitTest",
    "--tests",
    "io.damao.typica.TypicaWorkspaceStateTest.coldStartHydratesPersistedWorkspaceWithoutNetwork",
  ];
  const gradleCmd = fileExists(gradlewPath) ? gradlewPath : "gradle";
  const command = `${fileExists(gradlewPath) ? gradlewName : "gradle"} ${gradleArgs.join(" ")}`;

  const gradleReady = shouldRunAndroidGradle({
    hasSettingsGradle,
    env,
    dirExists,
    fileExists: (p) =>
      fileExists(p) ||
      (path.basename(p) === gradlewName ? fileExists(gradlewPath) : false),
    commandExists,
    supportsMinGradle,
  });

  if (!gradleReady || !commandExists("cargo")) {
    return makeSkippedResult(
      budgetMs,
      command,
      "Android SDK, compatible Gradle >= 8.9, or cargo not available"
    );
  }

  const buildFfiScript = path.join(androidDir, "scripts", "build-rust-ffi.sh");
  let prepDuration = 0;
  if (fileExists(buildFfiScript)) {
    const prep = runStep("sh", ["scripts/build-rust-ffi.sh", "--host-only"], androidDir);
    prepDuration = prep.durationMs;
    if (prep.status !== 0) {
      return {
        status: "failed",
        budgetMs,
        measuredMs: null,
        measurementsMs: [],
        durationMs: prepDuration,
        command: "sh scripts/build-rust-ffi.sh --host-only",
        reason: extractFailureDetail(prep),
      };
    }
  }

  const step = runStep(gradleCmd, gradleArgs, androidDir);
  const result = evaluatePlatformStep({
    step,
    budgetMs,
    command,
    requireMeasured: true,
  });
  result.durationMs += prepDuration;
  return result;
}

function runLinuxBenchmark({ root, budgetMs, fileExists, commandExists, runStep }) {
  const linuxDir = path.join(root, "linux");
  const manifest = path.join(linuxDir, "Cargo.toml");
  const args = [
    "test",
    "-p",
    "typica-linux-core",
    "--test",
    "linux_core_tests",
    "cold_start_hydration_and_filtering_work",
    "--",
    "--nocapture",
  ];
  const command = `cargo ${args.join(" ")}`;
  if (!fileExists(manifest) || !commandExists("cargo")) {
    return makeSkippedResult(budgetMs, command, "cargo or linux/Cargo.toml not available");
  }
  const step = runStep("cargo", args, linuxDir);
  return evaluatePlatformStep({
    step,
    budgetMs,
    command,
    requireMeasured: true,
    parseTestSummary: parseCargoTestSummary,
  });
}

function runWindowsBenchmark({
  root,
  platform,
  budgetMs,
  fileExists,
  commandExists,
  supportsMinDotnet,
  runStep,
}) {
  const windowsCoreTests = path.join(
    root,
    "windows",
    "tests",
    "Typica.Core.Tests",
    "Typica.Core.Tests.csproj"
  );
  const windowsFfiScript = path.join(root, "windows", "scripts", "build-rust-ffi.ps1");
  const args = [
    "test",
    windowsCoreTests,
    "-c",
    "Release",
    "--filter",
    "FullyQualifiedName~ColdStartBenchmarkTests",
    "--logger",
    "console;verbosity=detailed",
  ];
  const command =
    'dotnet test windows/tests/Typica.Core.Tests/Typica.Core.Tests.csproj -c Release --filter FullyQualifiedName~ColdStartBenchmarkTests --logger "console;verbosity=detailed"';
  const hasCoreTests = fileExists(windowsCoreTests);
  const ready = shouldRunWindowsCoreTests({
    hasCoreTests,
    platform,
    commandExists,
    supportsMinDotnet,
  });
  if (!ready) {
    return makeSkippedResult(
      budgetMs,
      command,
      "dotnet SDK >= 8, cargo, or PowerShell not available"
    );
  }

  let prepDuration = 0;
  const psCmd = resolvePowerShellCommand(platform, commandExists);
  if (fileExists(windowsFfiScript) && psCmd) {
    const psArgs =
      platform === "win32"
        ? ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", windowsFfiScript, "-Configuration", "Release"]
        : ["-NoProfile", "-File", windowsFfiScript, "-Configuration", "Release"];
    const prep = runStep(psCmd, psArgs, root);
    prepDuration = prep.durationMs;
    if (prep.status !== 0) {
      return {
        status: "failed",
        budgetMs,
        measuredMs: null,
        measurementsMs: [],
        durationMs: prepDuration,
        command: `${psCmd} -File windows/scripts/build-rust-ffi.ps1 -Configuration Release`,
        reason: extractFailureDetail(prep),
      };
    }
  }

  const step = runStep("dotnet", args, root);
  const result = evaluatePlatformStep({
    step,
    budgetMs,
    command,
    requireMeasured: true,
    parseTestSummary: parseDotnetTestSummary,
  });
  result.durationMs += prepDuration;
  return result;
}

const PLATFORM_RUNNERS = {
  core: runCoreBenchmark,
  apple: runAppleBenchmark,
  android: runAndroidBenchmark,
  linux: runLinuxBenchmark,
  windows: runWindowsBenchmark,
};

function normalizePlatforms(platforms) {
  if (platforms === undefined || platforms === null) {
    return [...BENCHMARK_PLATFORMS];
  }
  const list = Array.isArray(platforms) ? platforms : Array.from(platforms);
  if (list.length === 0) {
    throw new Error(`expected at least one platform from: ${BENCHMARK_PLATFORMS.join(", ")}`);
  }
  const normalized = [];
  for (const raw of list) {
    const name = String(raw ?? "").trim();
    if (!BENCHMARK_PLATFORMS.includes(name)) {
      throw new Error(
        `invalid platform "${name}"; expected one of: ${BENCHMARK_PLATFORMS.join(", ")}`
      );
    }
    if (!normalized.includes(name)) {
      normalized.push(name);
    }
  }
  return normalized;
}

export function parseCliArgs(argv = []) {
  const selected = [];
  let hasPlatformFlag = false;
  let help = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--help" || arg === "-h") {
      help = true;
      continue;
    }
    let rawValue = null;
    if (arg === "--platform") {
      if (i + 1 >= argv.length) {
        throw new Error("missing value for --platform");
      }
      rawValue = argv[i + 1];
      i += 1;
    } else if (arg.startsWith("--platform=")) {
      rawValue = arg.slice("--platform=".length);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }

    hasPlatformFlag = true;
    if (rawValue.startsWith("-")) {
      throw new Error("missing value for --platform");
    }
    const parts = rawValue
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    if (parts.length === 0) {
      throw new Error("missing value for --platform");
    }
    for (const name of parts) {
      if (!BENCHMARK_PLATFORMS.includes(name)) {
        throw new Error(
          `invalid platform "${name}"; expected one of: ${BENCHMARK_PLATFORMS.join(", ")}`
        );
      }
      if (!selected.includes(name)) {
        selected.push(name);
      }
    }
  }

  return {
    platforms: hasPlatformFlag ? selected : null,
    help,
  };
}

export function runBenchmarks({
  root = DEFAULT_ROOT,
  platform = process.platform,
  platforms: requestedPlatforms = null,
  env = process.env,
  budgetMs = COLD_START_BUDGET_MS,
  fileExists = (p) => fs.existsSync(p),
  dirExists = (p) => fs.existsSync(p),
  commandExists = defaultCommandExists,
  supportsMinDotnet = () => supportsMinDotnetVersion(8),
  supportsMinGradle,
  runStep = defaultRunStep,
} = {}) {
  const hasExplicitPlatforms = requestedPlatforms !== undefined && requestedPlatforms !== null;
  const selectedPlatforms = normalizePlatforms(requestedPlatforms);

  const ctx = {
    root,
    platform,
    env,
    budgetMs,
    fileExists,
    dirExists,
    commandExists,
    supportsMinDotnet,
    supportsMinGradle,
    runStep,
  };

  const platforms = {};
  for (const name of selectedPlatforms) {
    let result = PLATFORM_RUNNERS[name](ctx);
    if (hasExplicitPlatforms && result.status === "skipped") {
      result = {
        ...result,
        status: "failed",
        reason: `requested platform "${name}" skipped: ${result.reason}`,
      };
    }
    platforms[name] = result;
  }

  const counts = { passed: 0, failed: 0, skipped: 0 };
  for (const result of Object.values(platforms)) {
    counts[result.status] += 1;
  }

  return {
    ok: counts.failed === 0,
    budgetMs,
    generatedAt: new Date().toISOString(),
    summary: counts,
    platforms,
  };
}

export function main(argv = process.argv.slice(2)) {
  let parsed;
  try {
    parsed = parseCliArgs(argv);
  } catch (err) {
    console.error(`BENCHMARK CHECK FAIL: ${err.message}`);
    process.exitCode = 1;
    return;
  }
  if (parsed.help) {
    console.log(
      `usage: node scripts/check-benchmarks.mjs [--platform <${BENCHMARK_PLATFORMS.join("|")}>]`
    );
    return;
  }
  const summary = runBenchmarks({ platforms: parsed.platforms });
  console.log(JSON.stringify(summary, null, 2));
  if (!summary.ok) {
    process.exitCode = 1;
  }
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  main();
}
