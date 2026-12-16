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
