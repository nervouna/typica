import assert from "node:assert/strict";
import test from "node:test";
import {
  COLD_START_BUDGET_MS,
  evaluateLatencyBudget,
  parseCargoTestSummary,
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
    parseDotnetTestSummary("Passed!  - Failed:     0, Passed:     2, Skipped:     0, Total:     2"),
    { ok: true, passed: 2, failed: 0 }
  );
  assert.deepEqual(
    parseDotnetTestSummary("Passed!  - Failed:     0, Passed:     0, Skipped:     0, Total:     0"),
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
            : "test result: ok. 1 passed; 0 failed; 0 ignored\n",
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
          stdout: "Passed!  - Failed:     0, Passed:     2, Skipped:     0, Total:     2\n",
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
  assert.equal(summary.platforms.apple.status, "passed");
  assert.equal(summary.platforms.apple.measuredMs, 1.29);
  assert.equal(summary.platforms.android.status, "passed");
  assert.equal(summary.platforms.android.measuredMs, 14.5);
  assert.equal(summary.platforms.linux.status, "passed");
  assert.equal(summary.platforms.linux.measuredMs, 3.8);
  assert.equal(summary.platforms.windows.status, "passed");
  assert.ok(calls.some((c) => c.cmd === "sh" && c.args.includes("scripts/build-rust-ffi.sh")));
  assert.ok(calls.some((c) => c.cmd === "sh" && c.args.includes("--host-only")));
  assert.ok(calls.some((c) => c.cmd === "pwsh"));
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
          : "test result: ok. 1 passed; 0 failed; 0 ignored\n",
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
          : "test result: ok. 1 passed; 0 failed; 0 ignored\n",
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
