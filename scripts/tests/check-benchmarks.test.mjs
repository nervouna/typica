import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  BENCHMARK_PLATFORMS,
  COLD_START_BUDGET_MS,
  evaluateLatencyBudget,
  parseCargoTestSummary,
  parseCliArgs,
  parseDotnetTestSummary,
  parseMeasuredColdStartMs,
  parseSwiftTestSummary,
  runBenchmarks,
} from "../check-benchmarks.mjs";

function makeFakeFs(existingPaths = []) {
  const pathSet = new Set(existingPaths);
  return {
    fileExists: (p) => pathSet.has(p),
    dirExists: (p) => pathSet.has(p),
  };
}

test("parseMeasuredColdStartMs extracts single, multiple, and missing markers", () => {
  assert.deepEqual(
    parseMeasuredColdStartMs(
      "Test Suite 'ColdStartBenchmarkTests' passed.\nMEASURED_COLD_START_MS=1.29\n"
    ),
    { measuredMs: 1.29, measurementsMs: [1.29] }
  );

  assert.deepEqual(
    parseMeasuredColdStartMs(
      "MEASURED_COLD_START_MS=12.40\nother output\nMEASURED_COLD_START_MS = 45.10\n"
    ),
    { measuredMs: 45.1, measurementsMs: [12.4, 45.1] }
  );

  assert.deepEqual(parseMeasuredColdStartMs("no measurement marker here\n"), {
    measuredMs: null,
    measurementsMs: [],
  });
});

test("evaluateLatencyBudget enforces strictly under 80 ms budget", () => {
  assert.equal(COLD_START_BUDGET_MS, 80);
  assert.deepEqual(evaluateLatencyBudget(79.99, 80, true), { ok: true, reason: null });
  assert.equal(evaluateLatencyBudget(80, 80, true).ok, false);
  assert.equal(evaluateLatencyBudget(84.5, 80, false).ok, false);
  assert.equal(evaluateLatencyBudget(null, 80, true).ok, false);
  assert.deepEqual(evaluateLatencyBudget(null, 80, false), { ok: true, reason: null });
});

test("test runner parsers verify executed test counts", () => {
  assert.deepEqual(
    parseCargoTestSummary("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out"),
    { ok: true, passed: 1, failed: 0 }
  );
  assert.deepEqual(
    parseCargoTestSummary("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 15 filtered out"),
    { ok: false, passed: 0, failed: 0 }
  );

  assert.deepEqual(
    parseSwiftTestSummary("Executed 2 tests, with 0 failures (0 unexpected) in 0.149 (0.150) seconds"),
    { ok: true, executed: 2, failures: 0 }
  );
  assert.deepEqual(
    parseSwiftTestSummary("Executed 0 tests, with 0 failures (0 unexpected) in 0.001 seconds"),
    { ok: false, executed: 0, failures: 0 }
  );

  assert.deepEqual(
    parseDotnetTestSummary("Passed!  - Failed:     0, Passed:     2, Skipped:     0, Total:     2, Duration: 18 ms"),
    { ok: true, passed: 2, failed: 0 }
  );
  assert.deepEqual(
    parseDotnetTestSummary("Passed!  - Failed:     0, Passed:     0, Skipped:     0, Total:     0"),
    { ok: false, passed: 0, failed: 0 }
  );
  assert.deepEqual(
    parseDotnetTestSummary(
      "  Passed ColdStartSnapshotHydratesUnder80MillisecondsWithZeroNetworkIo [12 ms]\n" +
        "  Standard Output Messages:\n" +
        "   MEASURED_COLD_START_MS=2.34\n\n" +
        "Test Run Successful.\n" +
        "Total tests: 2\n" +
        "     Passed: 2\n" +
        " Total time: 0.4200 Seconds\n"
    ),
    { ok: true, passed: 2, failed: 0 }
  );
  assert.deepEqual(
    parseDotnetTestSummary(
      "Test Run Failed.\n" +
        "Total tests: 2\n" +
        "     Passed: 1\n" +
        "     Failed: 1\n" +
        " Total time: 0.5100 Seconds\n"
    ),
    { ok: false, passed: 1, failed: 1 }
  );
  assert.deepEqual(
    parseDotnetTestSummary(
      "Test Run Failed.\n" +
        "Total tests: 2\n" +
        "     Failed: 2\n" +
        " Total time: 0.5100 Seconds\n"
    ),
    { ok: false, passed: 0, failed: 2 }
  );
  assert.deepEqual(
    parseDotnetTestSummary("Total tests: 0\n Total time: 0.1200 Seconds\n"),
    { ok: false, passed: 0, failed: 0 }
  );
});

test("runBenchmarks passes across all five platforms when measurements are under 80 ms", () => {
  const root = "/repo";
  const fakeFs = makeFakeFs([
    "/repo/core/Cargo.toml",
    "/repo/apple/Package.swift",
    "/repo/apple/scripts/build-rust-ffi.sh",
    "/repo/android/settings.gradle.kts",
    "/repo/android/gradlew",
    "/repo/android/scripts/build-rust-ffi.sh",
    "/repo/linux/Cargo.toml",
    "/repo/windows/tests/Typica.Core.Tests/Typica.Core.Tests.csproj",
    "/repo/windows/scripts/build-rust-ffi.ps1",
    "/fake/android-sdk",
  ]);
  const calls = [];
  const summary = runBenchmarks({
    root,
    platform: "darwin",
    env: { ANDROID_HOME: "/fake/android-sdk" },
    ...fakeFs,
    commandExists: (cmd) => ["cargo", "swift", "dotnet", "pwsh"].includes(cmd),
    supportsMinDotnet: () => true,
    runStep: (cmd, args, cwd) => {
      calls.push({ cmd, args, cwd });
      if (cmd === "cargo") {
        const isLinux = cwd.endsWith("linux");
        return {
          status: 0,
          stdout: isLinux
            ? "test result: ok. 1 passed; 0 failed; 0 ignored\nMEASURED_COLD_START_MS=3.80\n"
            : "test result: ok. 1 passed; 0 failed; 0 ignored\nMEASURED_COLD_START_MS=1.45\n",
          stderr: "",
          durationMs: 12,
        };
      }
      if (cmd === "swift") {
        return {
          status: 0,
          stdout: "Executed 2 tests, with 0 failures (0 unexpected) in 0.149 seconds\nMEASURED_COLD_START_MS=1.29\n",
          stderr: "",
          durationMs: 150,
        };
      }
      if (cmd.endsWith("gradlew")) {
        return {
          status: 0,
          stdout: "BUILD SUCCESSFUL\nMEASURED_COLD_START_MS=14.50\n",
          stderr: "",
          durationMs: 300,
        };
      }
      if (cmd === "dotnet") {
        return {
          status: 0,
          stdout:
            "  Passed ColdStartSnapshotHydratesUnder80MillisecondsWithZeroNetworkIo [3 ms]\n" +
            "  Standard Output Messages:\n" +
            "   MEASURED_COLD_START_MS=2.75\n\n" +
            "Test Run Successful.\n" +
            "Total tests: 2\n" +
            "     Passed: 2\n" +
            " Total time: 0.4200 Seconds\n",
          stderr: "",
          durationMs: 180,
        };
      }
      return { status: 0, stdout: "", stderr: "", durationMs: 10 };
    },
  });

  assert.equal(summary.ok, true);
  assert.equal(summary.budgetMs, 80);
  assert.deepEqual(summary.summary, { passed: 5, failed: 0, skipped: 0 });
  assert.equal(summary.platforms.core.status, "passed");
  assert.equal(summary.platforms.core.measuredMs, 1.45);
  assert.equal(summary.platforms.apple.status, "passed");
  assert.equal(summary.platforms.apple.measuredMs, 1.29);
  assert.equal(summary.platforms.android.status, "passed");
  assert.equal(summary.platforms.android.measuredMs, 14.5);
  assert.equal(summary.platforms.linux.status, "passed");
  assert.equal(summary.platforms.linux.measuredMs, 3.8);
  assert.equal(summary.platforms.windows.status, "passed");
  assert.equal(summary.platforms.windows.measuredMs, 2.75);
  assert.ok(calls.some((c) => c.cmd === "sh" && c.args.includes("scripts/build-rust-ffi.sh")));
  assert.ok(calls.some((c) => c.cmd === "sh" && c.args.includes("--host-only")));
  assert.ok(calls.some((c) => c.cmd === "pwsh"));
  const dotnetCall = calls.find((c) => c.cmd === "dotnet");
  assert.ok(dotnetCall);
  const loggerIdx = dotnetCall.args.indexOf("--logger");
  assert.notEqual(loggerIdx, -1, `expected --logger flag in ${JSON.stringify(dotnetCall.args)}`);
  assert.equal(dotnetCall.args[loggerIdx + 1], "console;verbosity=detailed");
  assert.match(summary.platforms.windows.command, /--logger "console;verbosity=detailed"/);
});

test("runBenchmarks skips unavailable toolchains cleanly without failing", () => {
  const root = "/repo";
  const fakeFs = makeFakeFs([
    "/repo/core/Cargo.toml",
    "/repo/apple/Package.swift",
    "/repo/android/settings.gradle.kts",
    "/repo/linux/Cargo.toml",
    "/repo/windows/tests/Typica.Core.Tests/Typica.Core.Tests.csproj",
  ]);
  const summary = runBenchmarks({
    root,
    platform: "darwin",
    env: {},
    ...fakeFs,
    commandExists: (cmd) => cmd === "cargo" || cmd === "swift",
    supportsMinDotnet: () => false,
    runStep: (cmd, _args, cwd) => {
      if (cmd === "swift") {
        return {
          status: 0,
          stdout: "Executed 2 tests, with 0 failures (0 unexpected)\nMEASURED_COLD_START_MS=2.10\n",
          stderr: "",
          durationMs: 100,
        };
      }
      return {
        status: 0,
        stdout: cwd.endsWith("linux")
          ? "test result: ok. 1 passed; 0 failed; 0 ignored\nMEASURED_COLD_START_MS=4.10\n"
          : "test result: ok. 1 passed; 0 failed; 0 ignored\nMEASURED_COLD_START_MS=1.10\n",
        stderr: "",
        durationMs: 25,
      };
    },
  });

  assert.equal(summary.ok, true);
  assert.deepEqual(summary.summary, { passed: 3, failed: 0, skipped: 2 });
  assert.equal(summary.platforms.core.status, "passed");
  assert.equal(summary.platforms.apple.status, "passed");
  assert.equal(summary.platforms.linux.status, "passed");
  assert.equal(summary.platforms.android.status, "skipped");
  assert.equal(summary.platforms.windows.status, "skipped");
  assert.ok(summary.platforms.android.reason.length > 0);
  assert.ok(summary.platforms.windows.reason.length > 0);
});

test("runBenchmarks fails when measured latency meets or exceeds 80 ms", () => {
  const root = "/repo";
  const fakeFs = makeFakeFs([
    "/repo/core/Cargo.toml",
    "/repo/apple/Package.swift",
    "/repo/linux/Cargo.toml",
  ]);
  const summary = runBenchmarks({
    root,
    platform: "darwin",
    env: {},
    ...fakeFs,
    commandExists: (cmd) => cmd === "cargo" || cmd === "swift",
    supportsMinDotnet: () => false,
    runStep: (cmd, _args, cwd) => {
      if (cmd === "swift") {
        return {
          status: 0,
          stdout: "Executed 2 tests, with 0 failures (0 unexpected)\nMEASURED_COLD_START_MS=81.40\n",
          stderr: "",
          durationMs: 200,
        };
      }
      return {
        status: 0,
        stdout: cwd.endsWith("linux")
          ? "test result: ok. 1 passed; 0 failed; 0 ignored\nMEASURED_COLD_START_MS=5.20\n"
          : "test result: ok. 1 passed; 0 failed; 0 ignored\nMEASURED_COLD_START_MS=1.20\n",
        stderr: "",
        durationMs: 25,
      };
    },
  });

  assert.equal(summary.ok, false);
  assert.equal(summary.summary.failed, 1);
  assert.equal(summary.platforms.apple.status, "failed");
  assert.equal(summary.platforms.apple.measuredMs, 81.4);
  assert.match(summary.platforms.apple.reason, /80/);
});

test("runBenchmarks fails when Apple omits MEASURED_COLD_START_MS or cargo runs zero tests or a command exits non-zero", () => {
  const root = "/repo";
  const fakeFs = makeFakeFs([
    "/repo/core/Cargo.toml",
    "/repo/apple/Package.swift",
    "/repo/linux/Cargo.toml",
  ]);
  const summary = runBenchmarks({
    root,
    platform: "darwin",
    env: {},
    ...fakeFs,
    commandExists: (cmd) => cmd === "cargo" || cmd === "swift",
    supportsMinDotnet: () => false,
    runStep: (cmd, _args, cwd) => {
      if (cmd === "swift") {
        return {
          status: 0,
          stdout: "Executed 2 tests, with 0 failures (0 unexpected)\n",
          stderr: "",
          durationMs: 100,
        };
      }
      if (cwd.endsWith("core")) {
        return {
          status: 0,
          stdout: "test result: ok. 0 passed; 0 failed; 0 ignored\n",
          stderr: "",
          durationMs: 10,
        };
      }
      return {
        status: 101,
        stdout: "assertion failed: cold open + read took 95ms (>= 80ms)\n",
        stderr: "",
        durationMs: 95,
      };
    },
  });

  assert.equal(summary.ok, false);
  assert.deepEqual(summary.summary, { passed: 0, failed: 3, skipped: 2 });
  assert.equal(summary.platforms.core.status, "failed");
  assert.equal(summary.platforms.apple.status, "failed");
  assert.equal(summary.platforms.linux.status, "failed");
});

test("runBenchmarks fails when Linux or Android omits MEASURED_COLD_START_MS", () => {
  const root = "/repo";
  const fakeFs = makeFakeFs([
    "/repo/android/settings.gradle.kts",
    "/repo/android/gradlew",
    "/repo/linux/Cargo.toml",
    "/fake/android-sdk",
  ]);
  const summary = runBenchmarks({
    root,
    platform: "linux",
    env: { ANDROID_HOME: "/fake/android-sdk" },
    ...fakeFs,
    commandExists: (cmd) => cmd === "cargo",
    supportsMinDotnet: () => false,
    runStep: (cmd) => {
      if (cmd.endsWith("gradlew")) {
        return {
          status: 0,
          stdout: "BUILD SUCCESSFUL\n",
          stderr: "",
          durationMs: 300,
        };
      }
      return {
        status: 0,
        stdout: "test result: ok. 1 passed; 0 failed; 0 ignored\n",
        stderr: "",
        durationMs: 25,
      };
    },
  });

  assert.equal(summary.ok, false);
  assert.equal(summary.platforms.linux.status, "failed");
  assert.match(summary.platforms.linux.reason, /MEASURED_COLD_START_MS/);
  assert.equal(summary.platforms.android.status, "failed");
  assert.match(summary.platforms.android.reason, /MEASURED_COLD_START_MS/);
});

test("runBenchmarks fails when Core or Windows omits MEASURED_COLD_START_MS", () => {
  const root = "/repo";
  const fakeFs = makeFakeFs([
    "/repo/core/Cargo.toml",
    "/repo/windows/tests/Typica.Core.Tests/Typica.Core.Tests.csproj",
  ]);
  const summary = runBenchmarks({
    root,
    platform: "win32",
    platforms: ["core", "windows"],
    env: {},
    ...fakeFs,
    commandExists: (cmd) => ["cargo", "dotnet", "powershell"].includes(cmd),
    supportsMinDotnet: () => true,
    runStep: (cmd) => {
      if (cmd === "dotnet") {
        return {
          status: 0,
          stdout: "Passed!  - Failed:     0, Passed:     2, Skipped:     0, Total:     2\n",
          stderr: "",
          durationMs: 180,
        };
      }
      return {
        status: 0,
        stdout: "test result: ok. 1 passed; 0 failed; 0 ignored\n",
        stderr: "",
        durationMs: 25,
      };
    },
  });

  assert.equal(summary.ok, false);
  assert.equal(summary.platforms.core.status, "failed");
  assert.match(summary.platforms.core.reason, /MEASURED_COLD_START_MS/);
  assert.equal(summary.platforms.windows.status, "failed");
  assert.match(summary.platforms.windows.reason, /MEASURED_COLD_START_MS/);
});

test("runBenchmarks passes --rerun-tasks to Android Gradle to prevent UP-TO-DATE caching", () => {
  const root = "/repo";
  const fakeFs = makeFakeFs([
    "/repo/android/settings.gradle.kts",
    "/repo/android/gradlew",
    "/repo/android/scripts/build-rust-ffi.sh",
    "/fake/android-sdk",
  ]);
  const calls = [];
  const summary = runBenchmarks({
    root,
    platform: "linux",
    platforms: ["android"],
    env: { ANDROID_HOME: "/fake/android-sdk" },
    ...fakeFs,
    commandExists: (cmd) => cmd === "cargo",
    supportsMinDotnet: () => false,
    runStep: (cmd, args, cwd) => {
      calls.push({ cmd, args, cwd });
      if (cmd.endsWith("gradlew")) {
        return {
          status: 0,
          stdout: "BUILD SUCCESSFUL\nMEASURED_COLD_START_MS=11.25\n",
          stderr: "",
          durationMs: 250,
        };
      }
      return { status: 0, stdout: "", stderr: "", durationMs: 15 };
    },
  });

  assert.equal(summary.ok, true);
  assert.deepEqual(Object.keys(summary.platforms), ["android"]);
  const gradleCall = calls.find((c) => c.cmd.endsWith("gradlew"));
  assert.ok(gradleCall);
  assert.ok(
    gradleCall.args.includes("--rerun-tasks") || gradleCall.args.includes("--rerun"),
    `expected Gradle rerun flag in ${JSON.stringify(gradleCall.args)}`
  );
  assert.ok(gradleCall.args.includes(":app:testDebugUnitTest"));
  assert.match(summary.platforms.android.command, /--rerun(?:-tasks)?/);
});

test("parseCliArgs parses default, single, comma-separated, and repeated --platform flags and rejects invalid inputs", () => {
  assert.deepEqual(BENCHMARK_PLATFORMS, ["core", "apple", "android", "linux", "windows"]);
  assert.deepEqual(parseCliArgs([]), { platforms: null, help: false });
  assert.deepEqual(parseCliArgs(["--help"]), { platforms: null, help: true });
  assert.deepEqual(parseCliArgs(["--platform", "core"]), {
    platforms: ["core"],
    help: false,
  });
  assert.deepEqual(
    parseCliArgs(["--platform", "core,apple", "--platform=linux", "--platform", "apple"]),
    {
      platforms: ["core", "apple", "linux"],
      help: false,
    }
  );

  assert.throws(() => parseCliArgs(["--platform"]), /missing value/);
  assert.throws(() => parseCliArgs(["--platform="]), /missing value/);
  assert.throws(() => parseCliArgs(["--platform", " , "]), /missing value/);
  assert.throws(() => parseCliArgs(["--platform", "--help"]), /missing value/);
  assert.throws(() => parseCliArgs(["--platform", "ios"]), /invalid platform/);
  assert.throws(() => parseCliArgs(["--platform", "core,bogus"]), /invalid platform/);
  assert.throws(() => parseCliArgs(["--unknown-flag"]), /unknown argument/);
});

test("runBenchmarks filters to requested platforms and fails if a requested platform is invalid or skipped", () => {
  const root = "/repo";
  const fakeFs = makeFakeFs([
    "/repo/core/Cargo.toml",
    "/repo/apple/Package.swift",
    "/repo/linux/Cargo.toml",
  ]);
  const executedCwds = [];
  const filtered = runBenchmarks({
    root,
    platform: "darwin",
    platforms: ["core", "linux"],
    env: {},
    ...fakeFs,
    commandExists: (cmd) => cmd === "cargo" || cmd === "swift",
    supportsMinDotnet: () => false,
    runStep: (_cmd, _args, cwd) => {
      executedCwds.push(cwd);
      return {
        status: 0,
        stdout: cwd.endsWith("linux")
          ? "test result: ok. 1 passed; 0 failed; 0 ignored\nMEASURED_COLD_START_MS=4.20\n"
          : "test result: ok. 1 passed; 0 failed; 0 ignored\nMEASURED_COLD_START_MS=1.35\n",
        stderr: "",
        durationMs: 20,
      };
    },
  });

  assert.equal(filtered.ok, true);
  assert.deepEqual(Object.keys(filtered.platforms), ["core", "linux"]);
  assert.deepEqual(filtered.summary, { passed: 2, failed: 0, skipped: 0 });
  assert.deepEqual(executedCwds, ["/repo/core", "/repo/linux"]);

  assert.throws(
    () =>
      runBenchmarks({
        root,
        platform: "darwin",
        platforms: ["invalid"],
        ...fakeFs,
      }),
    /invalid platform/
  );

  assert.throws(
    () =>
      runBenchmarks({
        root,
        platform: "darwin",
        platforms: [],
        ...fakeFs,
      }),
    /at least one platform/
  );

  const skippedRequested = runBenchmarks({
    root,
    platform: "darwin",
    platforms: ["windows"],
    env: {},
    ...fakeFs,
    commandExists: () => false,
    supportsMinDotnet: () => false,
  });
  assert.equal(skippedRequested.ok, false);
  assert.deepEqual(skippedRequested.summary, { passed: 0, failed: 1, skipped: 0 });
  assert.equal(skippedRequested.platforms.windows.status, "failed");
  assert.match(skippedRequested.platforms.windows.reason, /skipped/i);
});

test("check-benchmarks CLI rejects invalid --platform and accepts --help", () => {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
  const scriptPath = path.join(repoRoot, "scripts", "check-benchmarks.mjs");

  const invalidRes = spawnSync(process.execPath, [scriptPath, "--platform", "bogus"], {
    cwd: repoRoot,
    encoding: "utf8",
  });
  assert.notEqual(invalidRes.status, 0);
  assert.match(invalidRes.stderr, /invalid platform/i);

  const helpRes = spawnSync(process.execPath, [scriptPath, "--help"], {
    cwd: repoRoot,
    encoding: "utf8",
  });
  assert.equal(helpRes.status, 0);
  assert.match(helpRes.stdout, /--platform/);
});

test(".github/workflows/ci.yml enforces cold-start benchmarks across all five platforms", () => {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
  const ciPath = path.join(repoRoot, ".github", "workflows", "ci.yml");
  const yml = fs.readFileSync(ciPath, "utf8");

  const expectedJobPlatforms = [
    ["rust-core", "core"],
    ["apple-native", "apple"],
    ["android-native", "android"],
    ["linux-native", "linux"],
    ["windows-native", "windows"],
  ];

  const jobMatches = Array.from(yml.matchAll(/^  ([a-z0-9-]+):\s*$/gm));
  assert.ok(jobMatches.length >= expectedJobPlatforms.length);

  for (const [jobId, platformName] of expectedJobPlatforms) {
    const idx = jobMatches.findIndex((m) => m[1] === jobId);
    assert.notEqual(idx, -1, `missing job ${jobId} in .github/workflows/ci.yml`);
    const start = jobMatches[idx].index;
    const end = idx + 1 < jobMatches.length ? jobMatches[idx + 1].index : yml.length;
    const jobBlock = yml.slice(start, end);
    assert.match(
      jobBlock,
      /actions\/setup-node@v4/,
      `${jobId} must set up Node.js before running scripts/check-benchmarks.mjs`
    );
    assert.match(
      jobBlock,
      new RegExp(`node scripts/check-benchmarks\\.mjs --platform ${platformName}\\b`),
      `${jobId} must run node scripts/check-benchmarks.mjs --platform ${platformName}`
    );
  }
});
