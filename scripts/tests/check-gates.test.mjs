import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  findCStyleComments,
  findHashComments,
  findSqlComments,
  findXmlComments,
  scanFileContent,
  shouldRunAndroidGradle,
  shouldRunLinuxWorkspace,
  shouldRunWindowsCoreTests,
  shouldRunWindowsSolution,
  supportsMinDotnetVersion,
} from "../check-gates.mjs";

test("findCStyleComments scans .kts and .kt while preserving string URLs", () => {
  const cleanKts = [
    'plugins { alias(libs.plugins.kotlin.android) }',
    'val url = "https://services.gradle.org/distributions/gradle-8.11.1-bin.zip"',
    'val regex = "//not-a-comment"',
  ].join("\n");
  assert.deepEqual(findCStyleComments(cleanKts, ".kts"), []);

  const commentedKts = [
    "plugins {",
    "  // line comment",
    "  /* block comment */",
    "}",
  ].join("\n");
  assert.deepEqual(findCStyleComments(commentedKts, ".kts"), [2, 3]);

  const commentedKt = [
    "package io.damao.typica",
    "val endpoint = \"https://notes.example.com\"",
    "// trailing comment",
  ].join("\n");
  assert.deepEqual(findCStyleComments(commentedKt, ".kt"), [3]);
});

test("findXmlComments flags XML comments without flagging processing instructions or CDATA", () => {
  const cleanXml = [
    '<?xml version="1.0" encoding="utf-8"?>',
    '<manifest xmlns:android="http://schemas.android.com/apk/res/android">',
    '    <application android:label="<!-- literal in attr -->">',
    '        <![CDATA[<!-- literal inside cdata -->]]>',
    "    </application>",
    "</manifest>",
  ].join("\n");
  assert.deepEqual(findXmlComments(cleanXml), []);

  const commentedXml = [
    '<?xml version="1.0" encoding="utf-8"?>',
    "<!-- single line comment -->",
    "<resources>",
    "    <!--",
    "      multiline comment",
    "    -->",
    '    <string name="app_name">Typica</string>',
    "</resources>",
  ].join("\n");
  assert.deepEqual(findXmlComments(commentedXml), [2, 4]);
});

test("scanFileContent catches comments across .kt, .kts, .xml, .rs, .sql, and .sh and local info", () => {
  assert.deepEqual(
    scanFileContent("android/app/build.gradle.kts", "val x = 1 // bad\n"),
    ["comment forbidden: android/app/build.gradle.kts:1"]
  );
  assert.deepEqual(
    scanFileContent("android/app/src/main/AndroidManifest.xml", '<?xml version="1.0" encoding="utf-8"?>\n<!-- bad -->\n<manifest />'),
    ["comment forbidden: android/app/src/main/AndroidManifest.xml:2"]
  );
  assert.deepEqual(
    scanFileContent("linux/crates/typica-linux-core/src/lib.rs", "pub fn ok() {} /* bad */\n"),
    ["comment forbidden: linux/crates/typica-linux-core/src/lib.rs:1"]
  );
  const fakeMacPath = `${"/Users"}/example/work`;
  assert.deepEqual(
    scanFileContent("android/app/src/main/kotlin/Main.kt", `val p = "${fakeMacPath}"\n`),
    ["local machine info (macos-user-path) matched: android/app/src/main/kotlin/Main.kt"]
  );
  assert.deepEqual(findSqlComments("SELECT '-- ok';\n-- bad\n"), [2]);
  assert.deepEqual(findHashComments("echo '# ok'\n# bad\n"), [2]);
});

test("platform gating helpers distinguish GTK4 pkg-config and Android SDK/Gradle availability", () => {
  assert.equal(shouldRunLinuxWorkspace(() => true), true);
  assert.equal(shouldRunLinuxWorkspace(() => false), false);

  assert.equal(
    shouldRunAndroidGradle({
      hasSettingsGradle: true,
      env: {},
      dirExists: () => true,
      fileExists: () => false,
      commandExists: () => false,
    }),
    false
  );

  assert.equal(
    shouldRunAndroidGradle({
      hasSettingsGradle: true,
      env: { ANDROID_HOME: "/fake/sdk" },
      dirExists: () => true,
      fileExists: () => false,
      commandExists: () => false,
    }),
    false
  );

  assert.equal(
    shouldRunAndroidGradle({
      hasSettingsGradle: true,
      env: { ANDROID_SDK_ROOT: "/fake/sdk" },
      dirExists: () => true,
      fileExists: () => true,
      commandExists: () => false,
    }),
    true
  );

  assert.equal(
    shouldRunAndroidGradle({
      hasSettingsGradle: true,
      env: { ANDROID_HOME: "/fake/sdk" },
      dirExists: () => true,
      fileExists: () => false,
      commandExists: (cmd) => cmd === "gradle",
      supportsMinGradle: () => true,
    }),
    true
  );

  assert.equal(
    shouldRunAndroidGradle({
      hasSettingsGradle: true,
      env: { ANDROID_HOME: "/fake/sdk" },
      dirExists: () => true,
      fileExists: () => false,
      commandExists: (cmd) => cmd === "gradle",
      supportsMinGradle: () => false,
    }),
    false
  );
});

test("android/app/build.gradle.kts restricts verifyAndroidJniLibs to APK/AAB packaging tasks", () => {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
  const buildGradle = fs.readFileSync(path.join(repoRoot, "android", "app", "build.gradle.kts"), "utf8");
  assert.match(buildGradle, /verifyAndroidJniLibs/);
  assert.equal(/startsWith\(\s*"assemble"\s*\)/.test(buildGradle), false);
  assert.equal(/startsWith\(\s*"bundle"\s*\)/.test(buildGradle), false);
  assert.match(buildGradle, /"assembleDebug"[\s\S]*"assembleRelease"[\s\S]*"bundleDebug"[\s\S]*"bundleRelease"/);
});

test("scanFileContent checks windows .cs, .csproj, .sln, .xaml, .ps1, and .appxmanifest files", () => {
  const cleanCs = [
    "namespace Typica.Core;",
    'public static class Sample { public const string Url = "https://sync.typica.app"; }',
  ].join("\n");
  assert.deepEqual(scanFileContent("windows/src/Typica.Core/Sample.cs", cleanCs), []);
  assert.deepEqual(
    scanFileContent("windows/src/Typica.Core/Sample.cs", "class Sample {} // bad\n/* block */\n"),
    [
      "comment forbidden: windows/src/Typica.Core/Sample.cs:1",
      "comment forbidden: windows/src/Typica.Core/Sample.cs:2",
    ]
  );

  assert.deepEqual(
    scanFileContent("windows/scripts/build-rust-ffi.ps1", 'Write-Host "# ok"\n# bad\n'),
    ["comment forbidden: windows/scripts/build-rust-ffi.ps1:2"]
  );
  assert.deepEqual(
    scanFileContent("windows/Typica.sln", "Microsoft Visual Studio Solution File, Format Version 12.00\n# comment\n"),
    ["comment forbidden: windows/Typica.sln:2"]
  );

  assert.deepEqual(
    scanFileContent("windows/src/Typica.App/MainWindow.xaml", '<?xml version="1.0" encoding="utf-8"?>\n<!-- bad -->\n<Window />'),
    ["comment forbidden: windows/src/Typica.App/MainWindow.xaml:2"]
  );
  assert.deepEqual(
    scanFileContent("windows/src/Typica.Core/Typica.Core.csproj", '<Project Sdk="Microsoft.NET.Sdk">\n<!-- bad -->\n</Project>'),
    ["comment forbidden: windows/src/Typica.Core/Typica.Core.csproj:2"]
  );
  assert.deepEqual(
    scanFileContent("windows/src/Typica.App/Package.appxmanifest", '<?xml version="1.0" encoding="utf-8"?>\n<!-- bad -->\n<Package />'),
    ["comment forbidden: windows/src/Typica.App/Package.appxmanifest:2"]
  );

  const fakeWinPath = ["C:", "Users", "example", "work"].join("\\");
  assert.deepEqual(
    scanFileContent("windows/src/Typica.App/App.xaml.cs", `var p = "${fakeWinPath}";\n`),
    ["local machine info (windows-user-path) matched: windows/src/Typica.App/App.xaml.cs"]
  );
});

test("windows platform gating checks dotnet SDK >= 8, PowerShell/cargo, and Windows targeting", () => {
  assert.equal(
    supportsMinDotnetVersion(8, () => "7.0.400 [/usr/share/dotnet/sdk]\n"),
    false
  );
  assert.equal(
    supportsMinDotnetVersion(8, () => "7.0.400 [/usr/share/dotnet/sdk]\n8.0.404 [/usr/share/dotnet/sdk]\n"),
    true
  );
  assert.equal(
    supportsMinDotnetVersion(8, () => "9.0.100 [/usr/share/dotnet/sdk]\n"),
    true
  );
  assert.equal(
    supportsMinDotnetVersion(8, () => {
      throw new Error("dotnet missing");
    }),
    false
  );

  assert.equal(
    shouldRunWindowsCoreTests({
      hasCoreTests: true,
      platform: "darwin",
      commandExists: () => false,
      supportsMinDotnet: () => false,
    }),
    false
  );

  assert.equal(
    shouldRunWindowsCoreTests({
      hasCoreTests: true,
      platform: "linux",
      commandExists: (cmd) => cmd === "dotnet" || cmd === "cargo",
      supportsMinDotnet: () => true,
    }),
    false
  );

  assert.equal(
    shouldRunWindowsCoreTests({
      hasCoreTests: true,
      platform: "linux",
      commandExists: (cmd) => cmd === "dotnet" || cmd === "cargo" || cmd === "pwsh",
      supportsMinDotnet: () => true,
    }),
    true
  );

  assert.equal(
    shouldRunWindowsCoreTests({
      hasCoreTests: true,
      platform: "win32",
      commandExists: (cmd) => cmd === "dotnet" || cmd === "cargo" || cmd === "powershell",
      supportsMinDotnet: () => true,
    }),
    true
  );

  assert.equal(
    shouldRunWindowsSolution({
      hasSolution: true,
      platform: "linux",
      commandExists: () => true,
      supportsMinDotnet: () => true,
    }),
    false
  );

  assert.equal(
    shouldRunWindowsSolution({
      hasSolution: true,
      platform: "win32",
      commandExists: (cmd) => cmd === "dotnet" || cmd === "cargo" || cmd === "pwsh",
      supportsMinDotnet: () => false,
    }),
    false
  );

  assert.equal(
    shouldRunWindowsSolution({
      hasSolution: true,
      platform: "win32",
      commandExists: (cmd) => cmd === "dotnet" || cmd === "cargo" || cmd === "powershell",
      supportsMinDotnet: () => true,
    }),
    true
  );
});
