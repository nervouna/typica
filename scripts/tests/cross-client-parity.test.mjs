import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");

function readRepoFile(relPath) {
  return fs.readFileSync(path.join(REPO_ROOT, relPath), "utf8");
}

function listFilesWithExt(relDir, exts) {
  const rootAbs = path.join(REPO_ROOT, relDir);
  const out = [];
  function walk(dir) {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (
        entry.name === ".git" ||
        entry.name === "target" ||
        entry.name === "build" ||
        entry.name === ".build" ||
        entry.name === ".gradle" ||
        entry.name === "bin" ||
        entry.name === "obj" ||
        entry.name === "Generated"
      ) {
        continue;
      }
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile() && exts.has(path.extname(entry.name).toLowerCase())) {
        out.push(path.relative(REPO_ROOT, full));
      }
    }
  }
  walk(rootAbs);
  return out.sort();
}

function camelToSnake(name) {
  return name.replace(/[A-Z]/g, (m) => `_${m.toLowerCase()}`);
}

function extractSwiftStringSet(content, symbolName) {
  const re = new RegExp(`${symbolName}[^=]*=\\s*\\[([^\\]]+)\\]`);
  const m = content.match(re);
  assert.ok(m, `Missing Swift array/set ${symbolName}`);
  return Array.from(m[1].matchAll(/"([^"]+)"/g), (hit) => hit[1]);
}

function extractKotlinStringSet(content, symbolName) {
  const re = new RegExp(`${symbolName}\\s*=\\s*setOf\\(([^)]+)\\)`);
  const m = content.match(re);
  assert.ok(m, `Missing Kotlin setOf ${symbolName}`);
  return Array.from(m[1].matchAll(/"([^"]+)"/g), (hit) => hit[1]);
}

function extractRustStructFields(content, structName) {
  const re = new RegExp(`pub struct ${structName}\\s*\\{([\\s\\S]*?)\\n\\}`);
  const m = content.match(re);
  assert.ok(m, `Missing Rust struct ${structName}`);
  return Array.from(m[1].matchAll(/pub\s+(?:r#)?([a-z0-9_]+)\s*:/g), (hit) => hit[1]);
}

function extractSwiftStructFields(content, structName) {
  const re = new RegExp(`(?:public\\s+)?struct ${structName}[^{]*\\{([\\s\\S]*?)\\n\\s*(?:public\\s+init|\\})`);
  const m = content.match(re);
  assert.ok(m, `Missing Swift struct ${structName}`);
  return Array.from(m[1].matchAll(/(?:public\s+)?(?:var|let)\s+`?([A-Za-z0-9_]+)`?\s*:/g), (hit) => hit[1]);
}

function extractKotlinJsonMapKeys(content, marker) {
  const idx = content.indexOf(marker);
  assert.notEqual(idx, -1, `Missing Kotlin marker ${marker}`);
  const mapIdx = content.indexOf("linkedMapOf(", idx);
  assert.notEqual(mapIdx, -1, `Missing linkedMapOf after ${marker}`);
  const endIdx = content.indexOf("\n        )", mapIdx);
  const block = endIdx === -1 ? content.slice(mapIdx, mapIdx + 3000) : content.slice(mapIdx, endIdx);
  return Array.from(block.matchAll(/"([A-Za-z0-9_]+)"\s+to\s+JsonValue\./g), (hit) => hit[1]);
}

function extractCSharpHashSet(content, symbolName) {
  const re = new RegExp(`${symbolName}\\s*\\{[^}]*\\}\\s*=\\s*new\\s+HashSet<string>\\([^)]*\\)\\s*\\{([\\s\\S]*?)\\};`);
  const m = content.match(re);
  assert.ok(m, `Missing C# HashSet ${symbolName}`);
  return Array.from(m[1].matchAll(/"([^"]+)"/g), (hit) => hit[1]);
}

function extractCSharpJsonPropertyNames(content, className) {
  const start = content.indexOf(`class ${className}`);
  assert.notEqual(start, -1, `Missing C# class ${className}`);
  const nextClass = content.indexOf("\npublic sealed class ", start + 1);
  const block = nextClass === -1 ? content.slice(start) : content.slice(start, nextClass);
  return Array.from(block.matchAll(/\[JsonPropertyName\("([^"]+)"\)\]/g), (hit) => hit[1]);
}

function extractCSharpConstNumber(content, constName) {
  const re = new RegExp(`public const (?:double|uint)\\s+${constName}\\s*=\\s*([0-9.-]+)u?;`);
  const m = content.match(re);
  assert.ok(m, `Missing C# constant ${constName}`);
  return Number(m[1]);
}

export function parseOpenApiSpec(yamlText) {
  const lines = yamlText.split(/\r?\n/);
  let inPaths = false;
  let currentPath = null;
  let currentMethod = null;
  let globalSecurity = [];
  const operations = new Map();

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (!inPaths) {
      if (line === "security:") {
        for (let j = i + 1; j < lines.length; j += 1) {
          const next = lines[j];
          if (/^[a-zA-Z]/.test(next)) {
            break;
          }
          const sm = next.match(/^\s+-\s+([A-Za-z0-9_]+):/);
          if (sm) {
            globalSecurity.push(sm[1]);
          }
        }
      }
      if (line === "paths:") {
        inPaths = true;
      }
      continue;
    }

    if (/^[a-zA-Z]/.test(line)) {
      break;
    }

    const pathMatch = line.match(/^  (\/[^:]*):$/);
    if (pathMatch) {
      currentPath = pathMatch[1];
      currentMethod = null;
      continue;
    }

    const methodMatch = line.match(/^    (get|post|put|patch|delete):$/);
    if (methodMatch && currentPath) {
      currentMethod = methodMatch[1].toUpperCase();
      operations.set(`${currentMethod} ${currentPath}`, {
        method: currentMethod,
        path: currentPath,
        security: [...globalSecurity],
        explicitEmptySecurity: false,
      });
      continue;
    }

    if (currentPath && currentMethod) {
      const opKey = `${currentMethod} ${currentPath}`;
      const op = operations.get(opKey);
      if (/^      security:\s*\[\s*\]/.test(line)) {
        op.security = [];
        op.explicitEmptySecurity = true;
      } else if (/^      security:\s*$/.test(line)) {
        const items = [];
        for (let j = i + 1; j < lines.length; j += 1) {
          const next = lines[j];
          if (!next.startsWith("        ")) {
            break;
          }
          const itemMatch = next.match(/^\s+-\s+(\{\}|[A-Za-z0-9_]+:?)/);
          if (itemMatch) {
            items.push(itemMatch[1].replace(/:$/, ""));
          }
        }
        op.security = items;
      }
    }
  }

  return { globalSecurity, operations };
}

export function verifyThemeParity(inputs) {
  const schema = inputs.themeSchema;
  const expectedPresets = schema.$defs.builtinPresetId.enum;
  const expectedAppearances = schema.$defs.appearance.enum;
  const expectedSemantic = schema.$defs.semanticColors.required;
  const expectedSyntax = schema.$defs.syntaxColors.required;
  const expectedTypography = schema.$defs.typographyTokens.required;

  const corePresetIds = Array.from(
    inputs.coreThemeTypes.matchAll(/#\[serde\(rename = "([^"]+)"\)\]/g),
    (m) => m[1]
  );
  assert.deepEqual(new Set(corePresetIds), new Set(expectedPresets), "core ThemePreset IDs must match theme-schema.json");

  for (const presetId of expectedPresets) {
    assert.ok(
      inputs.coreThemePresets.includes(`id: "${presetId}".to_owned()`),
      `core presets.rs must define preset ${presetId}`
    );
  }

  for (const app of expectedAppearances) {
    const pascal = app[0].toUpperCase() + app.slice(1);
    assert.ok(
      new RegExp(`pub enum Appearance[\\s\\S]*?\\b${pascal}\\b`).test(inputs.coreThemeTypes),
      `core Appearance enum must contain ${pascal}`
    );
  }

  const coreSemanticFields = extractRustStructFields(inputs.coreThemeTypes, "SemanticColors");
  assert.deepEqual(
    new Set(coreSemanticFields),
    new Set(expectedSemantic.map(camelToSnake)),
    "core SemanticColors fields must match theme-schema.json"
  );
  const coreSyntaxFields = extractRustStructFields(inputs.coreThemeTypes, "SyntaxColors");
  assert.deepEqual(
    new Set(coreSyntaxFields),
    new Set(expectedSyntax.map(camelToSnake)),
    "core SyntaxColors fields must match theme-schema.json"
  );
  const coreTypoFields = extractRustStructFields(inputs.coreThemeTypes, "TypographyTokens");
  assert.deepEqual(
    new Set(coreTypoFields),
    new Set(expectedTypography.map(camelToSnake)),
    "core TypographyTokens fields must match theme-schema.json"
  );

  const applePresets = extractSwiftStringSet(inputs.appleBridge, "builtinThemeIDs");
  assert.deepEqual(new Set(applePresets), new Set(expectedPresets), "apple builtinThemeIDs must match theme-schema.json");
  assert.ok(
    inputs.appleBridge.includes("TypicaFFI.builtinThemePresets()"),
    "apple must load builtinThemePresets from TypicaFFI"
  );

  const appleSemanticFields = extractSwiftStructFields(inputs.appleThemeStudio, "MutableSemanticColors");
  assert.deepEqual(new Set(appleSemanticFields), new Set(expectedSemantic), "apple MutableSemanticColors must match theme-schema.json");
  const appleSyntaxFields = extractSwiftStructFields(inputs.appleThemeStudio, "MutableSyntaxColors");
  assert.deepEqual(new Set(appleSyntaxFields), new Set(expectedSyntax), "apple MutableSyntaxColors must match theme-schema.json");
  const appleTypoFields = extractSwiftStructFields(inputs.appleThemeStudio, "TypographyPayload");
  assert.deepEqual(new Set(appleTypoFields), new Set(expectedTypography), "apple TypographyPayload must match theme-schema.json");

  const androidPresets = extractKotlinStringSet(inputs.androidRepository, "BUILTIN_THEME_IDS");
  assert.deepEqual(new Set(androidPresets), new Set(expectedPresets), "android BUILTIN_THEME_IDS must match theme-schema.json");

  const androidSemanticKeys = extractKotlinJsonMapKeys(inputs.androidThemeStudio, "class MutableSemanticColors");
  assert.deepEqual(new Set(androidSemanticKeys), new Set(expectedSemantic), "android MutableSemanticColors JSON keys must match theme-schema.json");
  const androidSyntaxKeys = extractKotlinJsonMapKeys(inputs.androidThemeStudio, "class MutableSyntaxColors");
  assert.deepEqual(new Set(androidSyntaxKeys), new Set(expectedSyntax), "android MutableSyntaxColors JSON keys must match theme-schema.json");
  const androidTypoKeys = extractKotlinJsonMapKeys(inputs.androidThemeStudio, 'entries["typography"] = JsonValue.Object');
  assert.deepEqual(new Set(androidTypoKeys), new Set(expectedTypography), "android typography JSON keys must match theme-schema.json");

  const typoProps = schema.$defs.typographyTokens.properties;
  assert.ok(
    inputs.androidThemeCompose.includes(`coerceIn(${typoProps.fontSize.minimum}f, ${typoProps.fontSize.maximum}f)`) &&
      inputs.androidThemeCompose.includes(`coerceIn(${typoProps.lineHeightMultiple.minimum}f, ${typoProps.lineHeightMultiple.maximum}f)`) &&
      inputs.androidThemeCompose.includes(`coerceIn(${typoProps.paragraphSpacing.minimum}f, ${typoProps.paragraphSpacing.maximum}f)`) &&
      inputs.androidThemeCompose.includes(`coerceIn(${typoProps.letterSpacing.minimum}f, ${typoProps.letterSpacing.maximum}f)`) &&
      inputs.androidThemeCompose.includes(`coerceIn(${typoProps.maxLineWidthChars.minimum}, ${typoProps.maxLineWidthChars.maximum})`),
    "android TypicaTheme typography clamps must match theme-schema.json bounds"
  );

  const linuxSidebarThemes = Array.from(
    inputs.linuxApp.matchAll(/"theme:([a-z0-9-]+)"/g),
    (m) => m[1]
  );
  assert.deepEqual(new Set(linuxSidebarThemes), new Set(expectedPresets), "linux sidebar theme presets must match theme-schema.json");
  for (const presetId of expectedPresets) {
    assert.ok(
      inputs.linuxThemeCss.includes(`"${presetId}"`) || presetId === "light",
      `linux theme_css.rs must handle preset ${presetId}`
    );
  }
  const linuxSemanticStart = inputs.linuxThemeCss.indexOf("SemanticColorsPatch {");
  const linuxSyntaxStart = inputs.linuxThemeCss.indexOf("SyntaxColorsPatch {");
  const linuxTypoStart = inputs.linuxThemeCss.indexOf("TypographyPatch {");
  const linuxToJsonStart = inputs.linuxThemeCss.indexOf("fn to_json");
  assert.ok(linuxSemanticStart !== -1 && linuxSyntaxStart > linuxSemanticStart && linuxTypoStart > linuxSyntaxStart);
  const linuxSemanticPatch = inputs.linuxThemeCss.slice(linuxSemanticStart, linuxSyntaxStart);
  for (const token of expectedSemantic) {
    assert.ok(
      linuxSemanticPatch.includes(`${camelToSnake(token)}:`),
      `linux ThemeStudioDraft missing semantic token ${token}`
    );
  }
  const linuxSyntaxPatch = inputs.linuxThemeCss.slice(linuxSyntaxStart, linuxTypoStart);
  for (const token of expectedSyntax) {
    assert.ok(
      linuxSyntaxPatch.includes(`${camelToSnake(token)}:`),
      `linux ThemeStudioDraft missing syntax token ${token}`
    );
  }
  const linuxTypoPatch = inputs.linuxThemeCss.slice(linuxTypoStart, linuxToJsonStart);
  for (const token of expectedTypography) {
    assert.ok(
      linuxTypoPatch.includes(`${camelToSnake(token)}:`),
      `linux ThemeStudioDraft missing typography token ${token}`
    );
  }

  const windowsPresets = extractCSharpHashSet(inputs.windowsThemeMetadata, "BuiltinPresetIds");
  assert.deepEqual(new Set(windowsPresets), new Set(expectedPresets), "windows BuiltinPresetIds must match theme-schema.json");
  assert.ok(
    inputs.windowsThemeService.includes("TypicaWorkspaceBridge.BuiltinThemePresets()"),
    "windows ThemeStudioService must load BuiltinThemePresets from TypicaWorkspaceBridge"
  );

  const windowsAppearances = extractCSharpHashSet(inputs.windowsThemeMetadata, "Appearances");
  assert.deepEqual(new Set(windowsAppearances), new Set(expectedAppearances), "windows Appearances must match theme-schema.json");

  const windowsSemanticCatalog = extractCSharpHashSet(inputs.windowsThemeMetadata, "SemanticTokenNames");
  assert.deepEqual(new Set(windowsSemanticCatalog), new Set(expectedSemantic), "windows SemanticTokenNames must match theme-schema.json");
  const windowsSemanticProps = extractCSharpJsonPropertyNames(inputs.windowsThemeModels, "MutableSemanticColors");
  assert.deepEqual(new Set(windowsSemanticProps), new Set(expectedSemantic), "windows MutableSemanticColors JSON keys must match theme-schema.json");

  const windowsSyntaxCatalog = extractCSharpHashSet(inputs.windowsThemeMetadata, "SyntaxTokenNames");
  assert.deepEqual(new Set(windowsSyntaxCatalog), new Set(expectedSyntax), "windows SyntaxTokenNames must match theme-schema.json");
  const windowsSyntaxProps = extractCSharpJsonPropertyNames(inputs.windowsThemeModels, "MutableSyntaxColors");
  assert.deepEqual(new Set(windowsSyntaxProps), new Set(expectedSyntax), "windows MutableSyntaxColors JSON keys must match theme-schema.json");

  const windowsTypoCatalog = extractCSharpHashSet(inputs.windowsThemeMetadata, "TypographyTokenNames");
  assert.deepEqual(new Set(windowsTypoCatalog), new Set(expectedTypography), "windows TypographyTokenNames must match theme-schema.json");
  const windowsTypoProps = extractCSharpJsonPropertyNames(inputs.windowsThemeModels, "MutableTypographyTokens");
  assert.deepEqual(new Set(windowsTypoProps), new Set(expectedTypography), "windows MutableTypographyTokens JSON keys must match theme-schema.json");

  for (const token of expectedSemantic) {
    const pascal = token[0].toUpperCase() + token.slice(1);
    assert.ok(
      inputs.windowsThemeResourceManager.includes(`tokens.${pascal}`),
      `windows WinUiThemeResourceManager missing semantic token ${token}`
    );
  }
  for (const token of expectedSyntax) {
    const pascal = token[0].toUpperCase() + token.slice(1);
    assert.ok(
      inputs.windowsThemeResourceManager.includes(`syntax.${pascal}`),
      `windows WinUiThemeResourceManager missing syntax token ${token}`
    );
  }
  for (const token of expectedTypography) {
    const pascal = token[0].toUpperCase() + token.slice(1);
    assert.ok(
      inputs.windowsThemeResourceManager.includes(`typo.${pascal}`),
      `windows WinUiThemeResourceManager missing typography token ${token}`
    );
  }

  assert.equal(extractCSharpConstNumber(inputs.windowsThemeMetadata, "MinFontSize"), typoProps.fontSize.minimum);
  assert.equal(extractCSharpConstNumber(inputs.windowsThemeMetadata, "MaxFontSize"), typoProps.fontSize.maximum);
  assert.equal(
    extractCSharpConstNumber(inputs.windowsThemeMetadata, "MinLineHeightMultiple"),
    typoProps.lineHeightMultiple.minimum
  );
  assert.equal(
    extractCSharpConstNumber(inputs.windowsThemeMetadata, "MaxLineHeightMultiple"),
    typoProps.lineHeightMultiple.maximum
  );
  assert.equal(
    extractCSharpConstNumber(inputs.windowsThemeMetadata, "MinParagraphSpacing"),
    typoProps.paragraphSpacing.minimum
  );
  assert.equal(
    extractCSharpConstNumber(inputs.windowsThemeMetadata, "MaxParagraphSpacing"),
    typoProps.paragraphSpacing.maximum
  );
  assert.equal(
    extractCSharpConstNumber(inputs.windowsThemeMetadata, "MinLetterSpacing"),
    typoProps.letterSpacing.minimum
  );
  assert.equal(
    extractCSharpConstNumber(inputs.windowsThemeMetadata, "MaxLetterSpacing"),
    typoProps.letterSpacing.maximum
  );
  assert.equal(
    extractCSharpConstNumber(inputs.windowsThemeMetadata, "MinMaxLineWidthChars"),
    typoProps.maxLineWidthChars.minimum
  );
  assert.equal(
    extractCSharpConstNumber(inputs.windowsThemeMetadata, "MaxMaxLineWidthChars"),
    typoProps.maxLineWidthChars.maximum
  );
}

const CONFIG_ENTRY_KEYS = new Set(["editor.keymap_mode", "sync.endpoint", "sync.device_id"]);
const UI_ONLY_APP_COMMANDS = new Set([
  "app.auth",
  "app.lock_app",
  "item.quick_capture",
  "app.theme_studio",
  "app.security_center",
  "app.lock_workspace",
]);

function sliceBetween(content, startMarker, endMarker, fromIdx = 0) {
  const start = content.indexOf(startMarker, fromIdx);
  assert.notEqual(start, -1, `Missing start marker ${startMarker}`);
  const end = content.indexOf(endMarker, start + startMarker.length);
  assert.notEqual(end, -1, `Missing end marker ${endMarker}`);
  return content.slice(start, end);
}

function commandIdToRustVariant(cmdId) {
  return cmdId
    .split(".")
    .flatMap((seg) => seg.split("_"))
    .map((p) => p[0].toUpperCase() + p.slice(1))
    .join("");
}

function extractAppleHandledCommands(dispatcherSrc, editingCommandsSrc) {
  const dispatcherSwitch = sliceBetween(
    dispatcherSrc,
    "switch commandId {",
    "\n        layout.closeCommandPalette()"
  );
  const directDict = sliceBetween(
    editingCommandsSrc,
    "private static let directLineOperators",
    "private var registerEntries"
  );
  const executeIdx = editingCommandsSrc.indexOf("public func execute(");
  assert.notEqual(executeIdx, -1, "Missing public func execute( in TypicaEditingCommands.swift");
  const editorSwitch = sliceBetween(
    editingCommandsSrc,
    "switch commandId {",
    "private func clearVisualSelection",
    executeIdx
  );
  const motionIdx = editingCommandsSrc.indexOf("private func resolveMotion(");
  assert.notEqual(motionIdx, -1, "Missing private func resolveMotion( in TypicaEditingCommands.swift");
  const motionSwitch = sliceBetween(
    editingCommandsSrc,
    "switch invocation.commandId {",
    "\n        default:",
    motionIdx
  );

  const handled = new Set();
  for (const block of [dispatcherSwitch, editorSwitch, motionSwitch]) {
    for (const m of block.matchAll(/\bcase\s+([^\n:]+):/g)) {
      for (const s of m[1].matchAll(/"([a-z0-9_.]+)"/g)) {
        handled.add(s[1]);
      }
    }
  }
  for (const m of directDict.matchAll(/"([a-z0-9_.]+)"\s*:/g)) {
    handled.add(m[1]);
  }
  return handled;
}

function extractAndroidHandledCommands(workspaceStateSrc, imeEditorSrc) {
  const dispatchIdx = workspaceStateSrc.indexOf("fun dispatchCommand(commandId: String)");
  assert.notEqual(dispatchIdx, -1, "Missing fun dispatchCommand(commandId: String) in TypicaWorkspaceState.kt");
  const workspaceWhen = sliceBetween(workspaceStateSrc, "when (commandId) {", "closeCommandPalette()", dispatchIdx);

  const repeatBlock = sliceBetween(imeEditorSrc, 'if (cmdId == "vim.repeat_last") {', "val outcome = when {");
  const mainWhen = sliceBetween(imeEditorSrc, "val outcome = when {", "else -> {");
  const simpleIdx = imeEditorSrc.indexOf("private fun applySimpleCommand(");
  assert.notEqual(simpleIdx, -1, "Missing applySimpleCommand in TypicaMarkdownImeEditor.kt");
  const simpleWhen = sliceBetween(imeEditorSrc, "return when (cmdId) {", "else -> KeymapInvocationDispatcher", simpleIdx);
  const opIdx = imeEditorSrc.indexOf("private fun resolveOperator(");
  assert.notEqual(opIdx, -1, "Missing resolveOperator in TypicaMarkdownImeEditor.kt");
  const opWhen = sliceBetween(imeEditorSrc, "return when (invocation.commandId) {", "else -> null", opIdx);
  const motionIdx = imeEditorSrc.indexOf("private fun resolveMotion(");
  assert.notEqual(motionIdx, -1, "Missing resolveMotion in TypicaMarkdownImeEditor.kt");
  const motionWhen = sliceBetween(imeEditorSrc, "return when (invocation.commandId) {", "else -> null", motionIdx);

  const handled = new Set();
  for (const block of [workspaceWhen, simpleWhen, opWhen, motionWhen]) {
    for (const line of block.split(/\r?\n/)) {
      const arrowIdx = line.indexOf("->");
      const target = arrowIdx !== -1 ? line.slice(0, arrowIdx) : line;
      if (/^\s*(?:"[a-z0-9_.]+"|[,])/.test(target)) {
        for (const s of target.matchAll(/"([a-z0-9_.]+)"/g)) {
          handled.add(s[1]);
        }
      }
    }
  }
  for (const block of [repeatBlock, mainWhen]) {
    for (const m of block.matchAll(/cmdId\s*==\s*"([a-z0-9_.]+)"/g)) {
      handled.add(m[1]);
    }
  }
  return handled;
}

function extractLinuxHandledVariants(vimEditorSrc, emacsEditorSrc, workspaceSrc, appSrc) {
  const vimIf = sliceBetween(vimEditorSrc, "fn execute_inner(", "match invocation.command {");
  const vimMatch = sliceBetween(vimEditorSrc, "match invocation.command {", "fn handle_insert_newline");
  const vimOp = sliceBetween(vimEditorSrc, "fn resolve_operator_and_target(", "fn line_start_at");
  const emacsMatch = sliceBetween(emacsEditorSrc, "match invocation.command {", "fn resolve_region");
  const workspaceMatch = sliceBetween(workspaceSrc, "let handled = match invocation.command {", "if handled {");
  const appDispatchIdx = appSrc.indexOf("fn dispatch_command_invocation(");
  assert.notEqual(appDispatchIdx, -1, "Missing fn dispatch_command_invocation in app.rs");
  const appDispatchMatch = sliceBetween(appSrc, "match inv.command {", "fn apply_editor_command(", appDispatchIdx);
  const appEditorIdx = appSrc.indexOf("fn apply_editor_command(");
  assert.notEqual(appEditorIdx, -1, "Missing fn apply_editor_command in app.rs");
  const appEditorMatch = sliceBetween(appSrc, "match inv.command {", "fn write_export_atomically", appEditorIdx);

  const appDispatchArms = [];
  const armRe = /((?:\s*\|?\s*CommandId::[A-Za-z0-9]+\s*)+)=>\s*([\s\S]*?)(?=\n            (?:\||CommandId::|_ =>))/g;
  for (const m of appDispatchMatch.matchAll(armRe)) {
    if (!m[2].includes(".dispatch_command")) {
      appDispatchArms.push(`${m[1]}=>`);
    }
  }

  const handled = new Set();
  for (const block of [vimMatch, vimOp, emacsMatch, workspaceMatch, appDispatchArms.join("\n"), appEditorMatch]) {
    for (const line of block.split(/\r?\n/)) {
      if (line.includes("match ") || line.includes("=>")) {
        const prefix = line.includes("=>") ? line.slice(0, line.indexOf("=>")) : line;
        for (const m of prefix.matchAll(/CommandId::([A-Za-z0-9]+)/g)) {
          handled.add(m[1]);
        }
      } else if (/^\s*\|?\s*CommandId::/.test(line)) {
        for (const m of line.matchAll(/CommandId::([A-Za-z0-9]+)/g)) {
          handled.add(m[1]);
        }
      }
    }
  }
  for (const m of vimIf.matchAll(/invocation\.command\s*==\s*CommandId::([A-Za-z0-9]+)/g)) {
    handled.add(m[1]);
  }
  return handled;
}

function extractWindowsHandledCommands(dispatcherSrc, editingCommandsSrc) {
  const dispatcherSwitch = sliceBetween(
    dispatcherSrc,
    "switch (commandId.Trim())",
    "public bool CommitPendingDraftIfNeeded"
  );
  const directDict = sliceBetween(
    editingCommandsSrc,
    "DirectLineOperators =",
    "private readonly Dictionary<string, RegisterValue>"
  );
  const executeIdx = editingCommandsSrc.indexOf("public void Execute(");
  assert.notEqual(executeIdx, -1, "Missing public void Execute( in TypicaEditingCommands.cs");
  const editorSwitch = sliceBetween(editingCommandsSrc, "switch (commandId)", "private bool ExecuteOperator", executeIdx);
  const motionIdx = editingCommandsSrc.indexOf("private static FfiVimMotion? ResolveMotion(");
  assert.notEqual(motionIdx, -1, "Missing ResolveMotion in TypicaEditingCommands.cs");
  const motionExpr = sliceBetween(editingCommandsSrc, "return invocation.CommandId switch", "_ => null", motionIdx);

  const handled = new Set();
  for (const block of [dispatcherSwitch, editorSwitch]) {
    for (const m of block.matchAll(/\bcase\s+"([a-z0-9_.]+)"\s*:/g)) {
      handled.add(m[1]);
    }
  }
  for (const m of directDict.matchAll(/\["([a-z0-9_.]+)"\]\s*=/g)) {
    handled.add(m[1]);
  }
  for (const line of motionExpr.split(/\r?\n/)) {
    const arrowIdx = line.indexOf("=>");
    if (arrowIdx !== -1) {
      for (const s of line.slice(0, arrowIdx).matchAll(/"([a-z0-9_.]+)"/g)) {
        handled.add(s[1]);
      }
    }
  }
  return handled;
}

export function verifyKeymapParity(inputs) {
  const schema = inputs.keymapSchema;
  const expectedCommandIds = new Set(schema.$defs.commandId.enum);
  const expectedKeymapModes = schema.$defs.keymapMode.enum;
  const expectedVimModes = schema.$defs.vimMode.enum;

  const coreCommands = Array.from(
    inputs.coreCommandRs.matchAll(/canonical_id:\s*"([^"]+)"/g),
    (m) => m[1]
  );
  assert.equal(coreCommands.length, expectedCommandIds.size, "core CommandRegistry count must equal keymap-schema.json");
  assert.deepEqual(new Set(coreCommands), expectedCommandIds, "core CommandRegistry IDs must match keymap-schema.json");

  for (const mode of expectedKeymapModes) {
    const pascal = mode[0].toUpperCase() + mode.slice(1);
    assert.ok(
      new RegExp(`pub enum KeymapMode[\\s\\S]*?\\b${pascal}\\b`).test(inputs.coreKeymapTypes),
      `core KeymapMode must include ${pascal}`
    );
    assert.ok(
      new RegExp(`pub enum FfiKeymapMode[\\s\\S]*?\\b${pascal}\\b`).test(inputs.coreFfiKeymap),
      `core FfiKeymapMode must include ${pascal}`
    );
    assert.ok(
      inputs.linuxApp.includes(`"keymap:${mode}"`),
      `linux app.rs sidebar must include keymap:${mode}`
    );
    assert.ok(
      inputs.windowsMarkdownEditor.includes(`FfiKeymapMode.${pascal}`),
      `windows MarkdownEditorControl must support FfiKeymapMode.${pascal}`
    );
  }

  for (const vmode of expectedVimModes) {
    const pascal = vmode
      .split("_")
      .map((part) => part[0].toUpperCase() + part.slice(1))
      .join("");
    assert.ok(
      new RegExp(`pub enum VimMode[\\s\\S]*?\\b${pascal}\\b`).test(inputs.coreKeymapTypes),
      `core VimMode must include ${pascal}`
    );
    assert.ok(
      new RegExp(`pub enum FfiVimMode[\\s\\S]*?\\b${pascal}\\b`).test(inputs.coreFfiKeymap),
      `core FfiVimMode must include ${pascal}`
    );
    if (vmode === "command") {
      assert.ok(
        inputs.windowsEditingCommands.includes('"vim.enter_command"') &&
          inputs.windowsEditingCommands.includes('"vim.ex_command"'),
        "windows TypicaEditingCommands must handle Vim command mode"
      );
    } else {
      assert.ok(
        inputs.windowsEditingCommands.includes(`FfiVimMode.${pascal}`),
        `windows TypicaEditingCommands must handle FfiVimMode.${pascal}`
      );
    }
  }

  for (const [clientName, fileMap] of [
    ["apple", inputs.appleSources],
    ["android", inputs.androidSources],
    ["linux", inputs.linuxSources],
    ["windows", inputs.windowsSources],
  ]) {
    for (const [relPath, content] of Object.entries(fileMap)) {
      for (const m of content.matchAll(/"((?:nav|item|sync|app|editor|vim|emacs)\.[a-z0-9_]+)"/g)) {
        const id = m[1];
        if (CONFIG_ENTRY_KEYS.has(id) || UI_ONLY_APP_COMMANDS.has(id)) {
          continue;
        }
        assert.ok(
          expectedCommandIds.has(id),
          `${clientName} file ${relPath} references unknown command ID "${id}" not in specs/keymap-schema.json`
        );
      }
    }
  }

  const sharedWorkspaceCommands = [
    "nav.command_palette",
    "nav.quick_open",
    "nav.search",
    "nav.toggle_sidebar",
    "nav.toggle_inspector",
    "app.settings",
    "app.lock_vault",
    "item.new",
    "item.save",
    "emacs.save_buffer",
    "sync.trigger",
  ];
  for (const cmdId of sharedWorkspaceCommands) {
    assert.ok(expectedCommandIds.has(cmdId), `shared workspace command ${cmdId} must be in schema`);
    assert.ok(
      inputs.appleDispatcher.includes(`"${cmdId}"`),
      `apple WorkspaceCommandDispatcher missing shared command ${cmdId}`
    );
    assert.ok(
      inputs.androidWorkspaceState.includes(`"${cmdId}"`),
      `android TypicaWorkspaceState missing shared command ${cmdId}`
    );
    const rustVariant = commandIdToRustVariant(cmdId);
    assert.ok(
      inputs.linuxApp.includes(`CommandId::${rustVariant}`),
      `linux app.rs missing shared command CommandId::${rustVariant}`
    );
    assert.ok(
      inputs.windowsDispatcher.includes(`"${cmdId}"`),
      `windows WorkspaceCommandDispatcher missing shared command ${cmdId}`
    );
  }

  assert.ok(
    inputs.linuxApp.includes("CommandId::NavSearch =>"),
    "linux typica-linux-app must handle CommandId::NavSearch"
  );
  assert.ok(
    inputs.linuxWorkspace.includes("CommandId::NavSearch =>"),
    "linux typica-linux-core must handle CommandId::NavSearch"
  );

  const directVimCommands = [
    "vim.move_line_number",
    "vim.delete_line",
    "vim.delete_to_line_end",
    "vim.change_line",
    "vim.change_to_line_end",
    "vim.yank_line",
    "vim.indent_line",
    "vim.outdent_line",
  ];
  for (const cmdId of directVimCommands) {
    assert.ok(expectedCommandIds.has(cmdId), `direct Vim command ${cmdId} must be in schema`);
    assert.ok(
      inputs.appleEditingCommands.includes(`"${cmdId}"`),
      `apple TypicaEditingCommands.swift missing direct Vim command ${cmdId}`
    );
    assert.ok(
      inputs.androidImeEditor.includes(`"${cmdId}"`),
      `android TypicaMarkdownImeEditor.kt missing direct Vim command ${cmdId}`
    );
    const rustVariant = commandIdToRustVariant(cmdId);
    assert.ok(
      inputs.linuxVimEditor.includes(`CommandId::${rustVariant}`),
      `linux vim_editor.rs missing direct Vim command CommandId::${rustVariant}`
    );
    assert.ok(
      inputs.windowsEditingCommands.includes(`"${cmdId}"`),
      `windows TypicaEditingCommands.cs missing direct Vim command ${cmdId}`
    );
  }

  const appleHandled = extractAppleHandledCommands(inputs.appleDispatcher, inputs.appleEditingCommands);
  const androidHandled = extractAndroidHandledCommands(inputs.androidWorkspaceState, inputs.androidImeEditor);
  const linuxHandled = extractLinuxHandledVariants(
    inputs.linuxVimEditor,
    inputs.linuxEmacsEditor,
    inputs.linuxWorkspace,
    inputs.linuxApp
  );
  const windowsHandled = extractWindowsHandledCommands(inputs.windowsDispatcher, inputs.windowsEditingCommands);

  for (const cmdId of expectedCommandIds) {
    assert.ok(
      appleHandled.has(cmdId),
      `apple TypicaEditingCommands.swift / WorkspaceCommandDispatcher.swift missing handler for command ${cmdId}`
    );
    assert.ok(
      androidHandled.has(cmdId),
      `android TypicaMarkdownImeEditor.kt / TypicaWorkspaceState.kt missing handler for command ${cmdId}`
    );
    const rustVariant = commandIdToRustVariant(cmdId);
    assert.ok(
      linuxHandled.has(rustVariant),
      `linux vim_editor.rs / emacs_editor.rs / workspace.rs / app.rs missing handler for CommandId::${rustVariant} (${cmdId})`
    );
    assert.ok(
      windowsHandled.has(cmdId),
      `windows TypicaEditingCommands.cs / WorkspaceCommandDispatcher.cs missing handler for command ${cmdId}`
    );
  }

  assert.ok(inputs.appleDispatcher.includes("guard !store.isAppLocked"), "apple dispatcher must enforce app lock gate");
  assert.ok(inputs.androidWorkspaceState.includes("if (_uiState.value.isAppLocked)"), "android dispatcher must enforce app lock gate");
  assert.ok(inputs.linuxApp.includes("is_app_locked()"), "linux app must enforce app lock gate");
  assert.ok(inputs.windowsDispatcher.includes("_isAppLocked?.Invoke() == true"), "windows dispatcher must enforce app lock gate");
  assert.ok(
    inputs.windowsWorkspaceBridge.includes("ListKeymapCommands()") &&
      inputs.windowsWorkspaceBridge.includes("FfiKeymapEngine.New(mode)"),
    "windows TypicaWorkspaceBridge must expose ListKeymapCommands and FfiKeymapEngine"
  );
}

function assertOpenApiOperation(operations, call, sourceLabel) {
  const key = `${call.method} ${call.path}`;
  const op = operations.get(key);
  assert.ok(op, `${sourceLabel} calls unknown OpenAPI endpoint ${key}`);
  const opRequiresBearer = op.security.includes("bearerAuth");
  if (opRequiresBearer) {
    assert.equal(call.sendsBearerAuth, true, `${sourceLabel} ${key} requires bearerAuth token`);
  } else {
    assert.ok(
      op.security.length === 0 || op.security.includes("{}"),
      `${sourceLabel} ${key} has unexpected OpenAPI security ${JSON.stringify(op.security)}`
    );
    assert.equal(call.sendsBearerAuth, false, `${sourceLabel} ${key} is public and must not send bearerAuth`);
  }
}

function canStartJsRegex(prevChar) {
  return prevChar === "" || "=(,[!&|?:;{}\n".includes(prevChar);
}

function findMatchingParen(content, openIdx) {
  let depth = 1;
  let state = "code";
  let inRegexClass = false;
  let lastNonSpace = "";
  for (let i = openIdx + 1; i < content.length; i += 1) {
    const ch = content[i];
    if (state === "code") {
      if (ch === '"' || ch === "'" || ch === "`") {
        state = ch;
        lastNonSpace = ch;
        continue;
      }
      if (ch === "/" && content[i + 1] === "/") {
        while (i < content.length && content[i] !== "\n") {
          i += 1;
        }
        continue;
      }
      if (ch === "/" && content[i + 1] === "*") {
        i += 2;
        while (i < content.length && !(content[i] === "*" && content[i + 1] === "/")) {
          i += 1;
        }
        i += 1;
        continue;
      }
      if (ch === "/" && canStartJsRegex(lastNonSpace)) {
        state = "regex";
        inRegexClass = false;
        lastNonSpace = "/";
        continue;
      }
      if (ch === "(") {
        depth += 1;
      } else if (ch === ")") {
        depth -= 1;
        if (depth === 0) {
          return i;
        }
      }
      if (ch !== " " && ch !== "\t" && ch !== "\r" && ch !== "\n") {
        lastNonSpace = ch;
      }
    } else if (state === "regex") {
      if (ch === "\\") {
        i += 1;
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
    } else {
      if (ch === "\\") {
        i += 1;
        continue;
      }
      if (ch === state) {
        state = "code";
      }
    }
  }
  return -1;
}

function splitTopLevelArgs(argsText) {
  const args = [];
  let parenDepth = 0;
  let braceDepth = 0;
  let bracketDepth = 0;
  let state = "code";
  let inRegexClass = false;
  let lastNonSpace = "";
  let start = 0;
  for (let i = 0; i < argsText.length; i += 1) {
    const ch = argsText[i];
    if (state === "code") {
      if (ch === '"' || ch === "'" || ch === "`") {
        state = ch;
        lastNonSpace = ch;
        continue;
      }
      if (ch === "/" && canStartJsRegex(lastNonSpace)) {
        state = "regex";
        inRegexClass = false;
        lastNonSpace = "/";
        continue;
      }
      if (ch === "(") {
        parenDepth += 1;
      } else if (ch === ")") {
        parenDepth -= 1;
      } else if (ch === "{") {
        braceDepth += 1;
      } else if (ch === "}") {
        braceDepth -= 1;
      } else if (ch === "[") {
        bracketDepth += 1;
      } else if (ch === "]") {
        bracketDepth -= 1;
      } else if (ch === "," && parenDepth === 0 && braceDepth === 0 && bracketDepth === 0) {
        args.push(argsText.slice(start, i).trim());
        start = i + 1;
      }
      if (ch !== " " && ch !== "\t" && ch !== "\r" && ch !== "\n") {
        lastNonSpace = ch;
      }
    } else if (state === "regex") {
      if (ch === "\\") {
        i += 1;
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
    } else {
      if (ch === "\\") {
        i += 1;
        continue;
      }
      if (ch === state) {
        state = "code";
      }
    }
  }
  const tail = argsText.slice(start).trim();
  if (tail.length > 0) {
    args.push(tail);
  }
  return args;
}

function normalizeHonoMountPath(prefix, subPath) {
  const cleanPrefix = prefix === "/" ? "" : prefix.replace(/\/+$/, "");
  const cleanSub = subPath === "/" ? "" : subPath.startsWith("/") ? subPath : `/${subPath}`;
  const combined = cleanPrefix + cleanSub || "/";
  return combined.replace(/:([A-Za-z0-9_]+)/g, "{$1}");
}

function extractHonoRouterCalls(content, routerVar, prefix, source) {
  const calls = [];
  const re = new RegExp(`\\b${routerVar}\\.(get|post|put|patch|delete)\\s*\\(`, "g");
  for (const m of content.matchAll(re)) {
    const method = m[1].toUpperCase();
    const openIdx = m.index + m[0].length - 1;
    const closeIdx = findMatchingParen(content, openIdx);
    assert.notEqual(closeIdx, -1, `Unclosed Hono call ${routerVar}.${m[1]} in ${source}`);
    const argsText = content.slice(openIdx + 1, closeIdx);
    const args = splitTopLevelArgs(argsText);
    assert.ok(args.length >= 2, `Expected path and handler in ${routerVar}.${m[1]} in ${source}`);
    const pathMatch = args[0].match(/^["']([^"']+)["']$/);
    assert.ok(pathMatch, `Expected string literal route path in ${routerVar}.${m[1]} in ${source}: ${args[0]}`);
    const fullPath = normalizeHonoMountPath(prefix, pathMatch[1]);
    const middlewareArgs = args.slice(1, -1);
    const requiresAuth = middlewareArgs.some((arg) => /\brequireAuth\s*\(/.test(arg));
    calls.push({ method, path: fullPath, requiresAuth, source });
  }
  return calls;
}

export function extractBackendRoutes(backendIndex, backendRoutes) {
  const importFileByVar = new Map();
  for (const m of backendIndex.matchAll(/import\s*\{([^}]+)\}\s*from\s*["']\.\/routes\/([^"']+)["']/g)) {
    const filePath = `backend/src/routes/${m[2]}.ts`;
    for (const part of m[1].split(",")) {
      const cleaned = part.trim();
      if (!cleaned) {
        continue;
      }
      const aliasMatch = cleaned.match(/^([A-Za-z0-9_]+)\s+as\s+([A-Za-z0-9_]+)$/);
      const ident = aliasMatch ? aliasMatch[2] : cleaned;
      importFileByVar.set(ident, filePath);
    }
  }

  const mounts = [];
  const mountedFiles = new Set();
  const mountedVars = new Set();
  for (const m of backendIndex.matchAll(/\bapp\.route\(\s*["']([^"']+)["']\s*,\s*([A-Za-z0-9_]+)\s*\)/g)) {
    const prefix = m[1];
    const varName = m[2];
    const filePath = importFileByVar.get(varName);
    assert.ok(filePath, `Mounted router ${varName} in backend/src/index.ts has no route import`);
    assert.ok(
      Object.prototype.hasOwnProperty.call(backendRoutes, filePath),
      `Mounted route file ${filePath} missing from backendRoutes`
    );
    mounts.push({ prefix, varName, filePath });
    mountedFiles.add(filePath);
    mountedVars.add(varName);
  }

  for (const [filePath, content] of Object.entries(backendRoutes)) {
    assert.ok(mountedFiles.has(filePath), `Unmounted backend route file ${filePath}`);
    for (const m of content.matchAll(/export\s+const\s+([A-Za-z0-9_]+)\s*=\s*new\s+Hono\b/g)) {
      assert.ok(mountedVars.has(m[1]), `Unmounted Hono router ${m[1]} in ${filePath}`);
    }
  }

  const routeMap = new Map();
  const allCalls = [...extractHonoRouterCalls(backendIndex, "app", "", "backend/src/index.ts")];
  for (const mount of mounts) {
    allCalls.push(
      ...extractHonoRouterCalls(backendRoutes[mount.filePath], mount.varName, mount.prefix, mount.filePath)
    );
  }

  for (const call of allCalls) {
    const key = `${call.method} ${call.path}`;
    assert.ok(!routeMap.has(key), `Duplicate backend route ${key} in ${call.source}`);
    routeMap.set(key, call);
  }
  return routeMap;
}

function normalizeRustSyncPath(rawPath) {
  let normalized = rawPath.trim().replace(/^\/+/, "");
  if (!normalized.startsWith("/")) {
    normalized = `/${normalized}`;
  }
  return normalized.replace(/\{trimmed\}/g, "{id}");
}

export function extractRustSyncClientCalls(content) {
  assert.ok(
    content.includes(".header(AUTHORIZATION, format!(\"Bearer {token}\"))"),
    "core/crates/typica-sync/src/client.rs request_builder must attach Authorization Bearer header"
  );

  const implStart = content.indexOf("impl SyncHttpClient {");
  assert.notEqual(implStart, -1, "Missing impl SyncHttpClient in core/crates/typica-sync/src/client.rs");
  const implEnd = content.indexOf("\n}\n", implStart);
  const implBlock = implEnd === -1 ? content.slice(implStart) : content.slice(implStart, implEnd + 3);

  assert.ok(
    implBlock.includes('self.endpoint_url("v1/blobs/multipart")'),
    "multipart_upload_url must target v1/blobs/multipart"
  );
  assert.ok(
    implBlock.includes('self.endpoint_url("v1/ai/reindex")'),
    "ai_reindex_url must target v1/ai/reindex"
  );
  assert.ok(
    implBlock.includes('self.endpoint_url("v1/config")'),
    "config_url must target v1/config"
  );

  const helperAuthByMethod = new Map();
  for (const fnMatch of implBlock.matchAll(/    (?:pub\s+)?(?:async\s+)?fn\s+([a-z0-9_]+)\s*\([\s\S]*?\n    \}/g)) {
    const fnName = fnMatch[1];
    const body = fnMatch[0];
    if (fnName === "commit_blob_at" || fnName === "create_multipart_upload_at") {
      const mMatch = body.match(/request_builder\(\s*Method::(GET|POST|PUT|PATCH|DELETE)\s*,[^,]+,\s*([^)]+)\)/);
      assert.ok(mMatch, `${fnName} must call request_builder with Method and auth flag`);
      helperAuthByMethod.set(fnName, {
        method: mMatch[1],
        sendsBearerAuth: mMatch[2].trim() === "true" || body.includes("self.same_origin("),
      });
    }
  }

  const calls = [];
  for (const fnMatch of implBlock.matchAll(/    (?:pub\s+)?(?:async\s+)?fn\s+([a-z0-9_]+)\s*\([\s\S]*?\n    \}/g)) {
    const fnName = fnMatch[1];
    const body = fnMatch[0];
    if (
      fnName === "endpoint_url" ||
      fnName === "multipart_upload_url" ||
      fnName === "ai_reindex_url" ||
      fnName === "config_url" ||
      fnName === "same_origin" ||
      fnName === "request_builder" ||
      fnName === "commit_blob_at" ||
      fnName === "create_multipart_upload_at"
    ) {
      continue;
    }

    if (fnName === "ws_url") {
      const wsMatch = body.match(/self\s*\.endpoint_url\(\s*"([^"]+)"\s*\)/);
      assert.ok(wsMatch, "ws_url must build endpoint URL");
      calls.push({
        method: "GET",
        path: normalizeRustSyncPath(wsMatch[1]),
        sendsBearerAuth: content.includes("pub fn bearer_token(&self)"),
        fnName,
      });
      continue;
    }

    for (const callMatch of body.matchAll(/self\s*\.(commit_blob_at|create_multipart_upload_at)\(\s*"([^"]+)"/g)) {
      const helper = helperAuthByMethod.get(callMatch[1]);
      assert.ok(helper, `Missing helper metadata for ${callMatch[1]}`);
      calls.push({
        method: helper.method,
        path: normalizeRustSyncPath(callMatch[2]),
        sendsBearerAuth: helper.sendsBearerAuth,
        fnName,
      });
    }

    for (const fallbackMatch of body.matchAll(/\.unwrap_or\(\s*"(\/(?:v1|s)\/[^"]+)"\s*\)/g)) {
      const helperName = fallbackMatch[1].includes("multipart")
        ? "create_multipart_upload_at"
        : "commit_blob_at";
      const helper = helperAuthByMethod.get(helperName);
      assert.ok(helper, `Missing helper metadata for fallback ${fallbackMatch[1]}`);
      calls.push({
        method: helper.method,
        path: normalizeRustSyncPath(fallbackMatch[1]),
        sendsBearerAuth: helper.sendsBearerAuth,
        fnName,
      });
    }

    const reqMatch = body.match(/self\s*\.request_builder\(\s*Method::(GET|POST|PUT|PATCH|DELETE)\s*,\s*[^,]+,\s*([^)]+)\)/);
    if (!reqMatch) {
      continue;
    }
    const method = reqMatch[1];
    const authArg = reqMatch[2].trim();
    const sendsBearerAuth = authArg === "true";

    const literalUrlMatch = body.match(/self\s*\.endpoint_url\(\s*"([^"]+)"\s*\)/);
    const formatUrlMatch = body.match(/self\s*\.endpoint_url\(\s*&format!\(\s*"([^"]+)"\s*\)\s*\)/);
    const multipartMatch = body.match(/self\s*\.multipart_upload_url\(\s*[^,]+,\s*&\[([^\]]*)\]\s*\)/);
    const aiMatch = body.match(/self\s*\.ai_reindex_url\(/);
    const configMatch = body.match(/self\s*\.config_url\(/);

    if (multipartMatch) {
      const rawSuffix = multipartMatch[1];
      let suffixPath = "";
      if (rawSuffix.includes('"part"')) {
        suffixPath = "/part/{partNumber}";
      } else if (rawSuffix.includes('"complete"')) {
        suffixPath = "/complete";
      }
      calls.push({
        method,
        path: `/v1/blobs/multipart/{uploadId}${suffixPath}`,
        sendsBearerAuth,
        fnName,
      });
    } else if (aiMatch) {
      calls.push({ method, path: "/v1/ai/reindex/{id}", sendsBearerAuth, fnName });
    } else if (configMatch) {
      calls.push({ method, path: "/v1/config/{key}", sendsBearerAuth, fnName });
    } else if (formatUrlMatch) {
      calls.push({ method, path: normalizeRustSyncPath(formatUrlMatch[1]), sendsBearerAuth, fnName });
    } else if (literalUrlMatch) {
      let full = normalizeRustSyncPath(literalUrlMatch[1]);
      for (const seg of body.matchAll(/segments\.push\(\s*([^)]+)\s*\)/g)) {
        const arg = seg[1].trim();
        if (/^"([^"]+)"$/.test(arg)) {
          full += `/${arg.slice(1, -1)}`;
        } else {
          full += "/{id}";
        }
      }
      calls.push({ method, path: full, sendsBearerAuth, fnName });
    }
  }

  for (const m of implBlock.matchAll(/self\s*\.endpoint_url\(\s*(?:&format!\(\s*)?"([^"]+)"/g)) {
    const raw = normalizeRustSyncPath(m[1]);
    if (
      raw === "/v1/blobs/multipart" ||
      raw === "/v1/ai/reindex" ||
      raw === "/v1/config" ||
      raw === "/v1/items"
    ) {
      continue;
    }
    assert.ok(
      calls.some((c) => c.path === raw),
      `Unparsed endpoint_url("${m[1]}") in core/crates/typica-sync/src/client.rs`
    );
  }

  return calls;
}

function normalizeRustCliPath(rawPath) {
  let out = rawPath.split("?")[0];
  out = out.replace(/\{\}/g, "{id}");
  out = out.replace(/\{encoded_id\}/g, "{id}");
  return out;
}

export function extractRustCliCalls(content) {
  assert.ok(
    content.includes("reqwest::header::AUTHORIZATION") && content.includes('format!("Bearer {tok}")'),
    "core/crates/typica-cli/src/commands.rs authed_http_client must attach Authorization Bearer header"
  );

  const scopeStack = [{ clientAuth: undefined, lastUrl: undefined }];
  const calls = [];

  for (let i = 0; i < content.length; i += 1) {
    const ch = content[i];
    if (ch === "r" && content[i + 1] === "#" && content[i + 2] === '"') {
      i += 3;
      while (i < content.length && !(content[i] === '"' && content[i + 1] === "#")) {
        i += 1;
      }
      i += 1;
      continue;
    }
    if (ch === '"') {
      i += 1;
      while (i < content.length && content[i] !== '"') {
        if (content[i] === "\\") {
          i += 1;
        }
        i += 1;
      }
      continue;
    }
    if (ch === "{") {
      scopeStack.push({ clientAuth: undefined, lastUrl: undefined });
      continue;
    }
    if (ch === "}") {
      if (scopeStack.length > 1) {
        scopeStack.pop();
      }
      continue;
    }

    const currentScope = scopeStack[scopeStack.length - 1];
    const prevCh = i > 0 ? content[i - 1] : "";
    if (!/[A-Za-z0-9_]/.test(prevCh)) {
      if (content.startsWith("authed_http_client(", i)) {
        currentScope.clientAuth = true;
      } else if (content.startsWith("reqwest::Client::new()", i)) {
        currentScope.clientAuth = false;
      } else if (content.startsWith("let ", i)) {
        const urlVarMatch = content
          .slice(i, i + 160)
          .match(/^let\s+(?:mut\s+)?url\s*=\s*format!\(\s*"\{base\}(\/(?:v1|s)\/[^"]+)"/);
        if (urlVarMatch) {
          currentScope.lastUrl = normalizeRustCliPath(urlVarMatch[1]);
        }
      } else if (content.startsWith("client", i)) {
        const callMatch = content.slice(i, i + 40).match(/^client\s*\.\s*(get|post|put|patch|delete)\s*\(/);
        if (callMatch) {
          const method = callMatch[1].toUpperCase();
          const openIdx = i + callMatch[0].length - 1;
          const closeIdx = findMatchingParen(content, openIdx);
          assert.notEqual(closeIdx, -1, `Unclosed client.${callMatch[1]}(...) in commands.rs`);
          const argText = content.slice(openIdx + 1, closeIdx);
          let resolvedPath = null;
          const inlineFmt = argText.match(/format!\(\s*"\{base\}(\/(?:v1|s)\/[^"]+)"/);
          if (inlineFmt) {
            resolvedPath = normalizeRustCliPath(inlineFmt[1]);
          } else if (/\burl\b/.test(argText)) {
            for (let s = scopeStack.length - 1; s >= 0; s -= 1) {
              if (scopeStack[s].lastUrl) {
                resolvedPath = scopeStack[s].lastUrl;
                break;
              }
            }
          }
          assert.ok(resolvedPath, `Could not resolve CLI HTTP URL in client.${callMatch[1]}(${argText.trim()})`);

          let sendsBearerAuth;
          for (let s = scopeStack.length - 1; s >= 0; s -= 1) {
            if (scopeStack[s].clientAuth !== undefined) {
              sendsBearerAuth = scopeStack[s].clientAuth;
              break;
            }
          }
          assert.notEqual(
            sendsBearerAuth,
            undefined,
            `Could not determine auth mode for CLI ${method} ${resolvedPath}`
          );
          calls.push({ method, path: resolvedPath, sendsBearerAuth });
        }
      }
    }
  }

  for (const m of content.matchAll(/format!\(\s*"\{base\}(\/(?:v1|s)\/[^"]+)"/g)) {
    const p = normalizeRustCliPath(m[1]);
    assert.ok(
      calls.some((c) => c.path === p),
      `Unparsed CLI endpoint ${p} in core/crates/typica-cli/src/commands.rs`
    );
  }

  return calls;
}

function extractSwiftShareClientCalls(content) {
  const calls = [];
  const fnRe = /public func (listShares|createShare|revokeShare)\([\s\S]*?\n    \}/g;
  for (const m of content.matchAll(fnRe)) {
    const body = m[0];
    const pathMatch = body.match(/endpoint\.appendingPathComponent\("([^"]+)"\)/);
    if (!pathMatch) {
      continue;
    }
    const methodMatch = body.match(/request\.httpMethod\s*=\s*"([^"]+)"/);
    assert.ok(methodMatch, `Swift Share client ${m[1]} missing request.httpMethod`);
    const rawPath = `/${pathMatch[1].replace(/\\\(encodedSlug\)/g, "{slug}")}`;
    const sendsBearerAuth =
      body.includes('setValue("Bearer \\(token)", forHTTPHeaderField: "Authorization")') &&
      !body.includes('setValue("Bearer ", forHTTPHeaderField: "Authorization")');
    calls.push({ method: methodMatch[1], path: rawPath, sendsBearerAuth });
  }
  assert.ok(
    content.includes('"/s/\\(encodedSlug)"'),
    "apple TypicaShareAPIClient must resolve public /s/{slug} share URLs"
  );
  calls.push({ method: "GET", path: "/s/{slug}", sendsBearerAuth: false, urlBuilderOnly: true });
  for (const m of content.matchAll(/appendingPathComponent\("(v1\/[^"]+)"\)/g)) {
    const p = `/${m[1].replace(/\\\(encodedSlug\)/g, "{slug}")}`;
    assert.ok(calls.some((c) => c.path === p), `Unparsed Swift Share endpoint ${p}`);
  }
  return calls;
}

function extractKotlinShareClientCalls(content) {
  const sendHelperValid =
    content.includes('"Authorization" to "Bearer ${token.trim()}"') &&
    content.includes("if (token.isBlank())");
  const calls = [];
  const fnRe = /    suspend fun (listShares|createShare|revokeShare)\([\s\S]*?\n    \}/g;
  for (const fnMatch of content.matchAll(fnRe)) {
    const body = fnMatch[0];
    const sendMatch = body.match(
      /sendJsonObject\(\s*url\s*=\s*([^,\n]+),\s*method\s*=\s*"([^"]+)",\s*token\s*=\s*([^,\n]+),/
    );
    if (!sendMatch) {
      continue;
    }
    const urlExpr = sendMatch[1].trim();
    const method = sendMatch[2];
    const tokenExpr = sendMatch[3].trim();
    const urlMatch = urlExpr.startsWith('"')
      ? urlExpr.match(/"([^"]+)"/)
      : body.match(/"(\$base\/(?:v1|s)\/[^"?]+)/);
    assert.ok(urlMatch, `Kotlin Share client ${fnMatch[1]} missing base URL`);
    const rawPath = urlMatch[1]
      .replace(/^\$base/, "")
      .split("?")[0]
      .replace(/\$encodedSlug/g, "{slug}");
    const sendsBearerAuth = sendHelperValid && tokenExpr !== "null" && tokenExpr !== '""';
    calls.push({ method, path: rawPath, sendsBearerAuth });
  }
  assert.ok(
    content.includes('"/s/${urlEncodeSegment(cleanSlug)}"'),
    "android TypicaShareApiClient must resolve public /s/{slug} share URLs"
  );
  calls.push({ method: "GET", path: "/s/{slug}", sendsBearerAuth: false, urlBuilderOnly: true });
  for (const m of content.matchAll(/"\$base(\/(?:v1|s)\/[^"?]+)/g)) {
    const p = m[1].replace(/\$encodedSlug/g, "{slug}");
    assert.ok(calls.some((c) => c.path === p), `Unparsed Kotlin Share endpoint ${p}`);
  }
  return calls;
}

function extractLinuxShareClientCalls(content) {
  const implStart = content.indexOf("impl ShareHttpClient {");
  assert.notEqual(implStart, -1, "Missing impl ShareHttpClient in linux/crates/typica-linux-core/src/shares.rs");
  const implEnd = content.indexOf("\n}\n", implStart);
  const implBlock = implEnd === -1 ? content.slice(implStart) : content.slice(implStart, implEnd + 3);
  const sendJsonValid = implBlock.includes(".bearer_auth(trimmed_token)");

  const calls = [];
  for (const fnMatch of implBlock.matchAll(/    pub async fn ([a-z_]+)\([\s\S]*?\n    \}/g)) {
    const body = fnMatch[0];
    const urlMatch = body.match(/format!\("\{base\}(\/(?:v1|s)\/[^"]+)"\)/);
    if (!urlMatch) {
      continue;
    }
    const methodMatch = body.match(/Method::(GET|POST|PUT|PATCH|DELETE)/);
    assert.ok(methodMatch, `Linux Share client ${fnMatch[1]} missing HTTP Method`);
    let fullPath = urlMatch[1];
    if (body.includes("segments.push(trimmed)")) {
      fullPath += "/{slug}";
    }
    const sendMatch = body.match(/\.send_json(?:<[^>]+>)?\([^,]+,\s*[^,]+,\s*([^,]+),/);
    const tokenExpr = sendMatch ? sendMatch[1].trim() : "";
    const sendsBearerAuth = sendJsonValid && tokenExpr !== '""' && tokenExpr !== "None";
    calls.push({ method: methodMatch[1], path: fullPath, sendsBearerAuth });
  }
  assert.ok(
    content.includes('segments.push("s");'),
    "linux shares.rs must resolve public /s/{slug} share URLs"
  );
  calls.push({ method: "GET", path: "/s/{slug}", sendsBearerAuth: false, urlBuilderOnly: true });
  for (const m of content.matchAll(/format!\("\{base\}(\/(?:v1|s)\/[^"]+)"\)/g)) {
    assert.ok(
      calls.some((c) => c.path === m[1] || c.path === `${m[1]}/{slug}`),
      `Unparsed Linux Share endpoint ${m[1]}`
    );
  }
  return calls;
}

function extractWindowsShareClientCalls(content) {
  const sendHelperValid =
    content.includes('new AuthenticationHeaderValue("Bearer", bearerToken)') &&
    content.includes("RequireBearer(");
  const calls = [];
  const fnRe = /    public async Task<[^\n]+>\s+(ListSharesAsync|CreateShareAsync|RevokeShareAsync)\([\s\S]*?\n    \}/g;
  for (const fnMatch of content.matchAll(fnRe)) {
    const body = fnMatch[0];
    const urlMatch = body.match(/\$"\{baseUrl\}(\/(?:v1|s)\/[^"?]+)/);
    assert.ok(urlMatch, `Windows Share client ${fnMatch[1]} missing baseUrl path`);
    const rawPath = urlMatch[1].replace(/\{Uri\.EscapeDataString\([^}]+\)\}/g, "{slug}");
    const sendMatch = body.match(
      /SendJsonAsync<[^>]+>\(\s*HttpMethod\.(Get|Post|Put|Patch|Delete),\s*[^,]+,\s*([^,\n]+),/
    );
    assert.ok(sendMatch, `Windows Share client ${fnMatch[1]} missing SendJsonAsync call`);
    const method = sendMatch[1].toUpperCase();
    const tokenExpr = sendMatch[2].trim();
    const sendsBearerAuth = sendHelperValid && tokenExpr !== "null" && tokenExpr !== '""';
    calls.push({ method, path: rawPath, sendsBearerAuth });
  }
  assert.ok(
    content.includes('$"/s/{Uri.EscapeDataString('),
    "windows PublicShareApiClient must resolve public /s/{slug} share URLs"
  );
  calls.push({ method: "GET", path: "/s/{slug}", sendsBearerAuth: false, urlBuilderOnly: true });
  for (const m of content.matchAll(/\$"\{baseUrl\}(\/(?:v1|s)\/[^"?]+)/g)) {
    const p = m[1].replace(/\{Uri\.EscapeDataString\([^}]+\)\}/g, "{slug}");
    assert.ok(calls.some((c) => c.path === p), `Unparsed Windows Share endpoint ${p}`);
  }
  return calls;
}

function assertLoopbackAllowlistParity(content, label) {
  for (const host of ["localhost", "127.0.0.1", "::1", "[::1]"]) {
    assert.ok(content.includes(`"${host}"`), `${label} must include loopback host "${host}"`);
  }
  assert.ok(
    content.includes('"https"') || content.includes("Uri.UriSchemeHttps"),
    `${label} must explicitly allow https scheme`
  );
  assert.ok(
    content.includes('"http"') || content.includes("Uri.UriSchemeHttp"),
    `${label} must explicitly handle http scheme`
  );
}

function extractSwiftSendJsonCalls(content) {
  const calls = [];
  const re = /(?:sendJSON|sendEmptyOrIgnorable)\(\s*endpoint:\s*endpoint,\s*path:\s*"([^"]+)",\s*method:\s*"([^"]+)",\s*token:\s*([^,\n)]+)/g;
  for (const m of content.matchAll(re)) {
    const rawPath = m[1].replace(/\\\(encodedId\)/g, "{id}");
    calls.push({ path: rawPath, method: m[2], tokenExpr: m[3].trim() });
  }
  return calls;
}

function extractKotlinSendJsonCalls(content) {
  const calls = [];
  const re = /(?:sendJsonObject|sendRawJsonObject)\(\s*endpoint,\s*"([^"]+)",\s*"([^"]+)",\s*([^,\n)]+)/g;
  for (const m of content.matchAll(re)) {
    const rawPath = m[1].replace(/\$encodedId/g, "{id}");
    calls.push({ path: rawPath, method: m[2], tokenExpr: m[3].trim() });
  }
  return calls;
}

function extractLinuxAuthCalls(content) {
  const calls = [];
  const fnRe = /pub async fn [a-z_]+\([\s\S]*?\n    \}/g;
  for (const fnMatch of content.matchAll(fnRe)) {
    const body = fnMatch[0];
    const urlMatch = body.match(/format!\("\{base\}(\/v1\/[^"]+)"\)/);
    if (!urlMatch) {
      continue;
    }
    const methodMatch = body.match(/Method::(GET|POST|PUT|PATCH|DELETE)/);
    assert.ok(methodMatch, `Linux auth method missing HTTP method for ${urlMatch[1]}`);
    const sendMatch = body.match(/send_json\([^,]+,\s*&url,\s*([^,]+),/);
    const bearerAuthMatch = body.match(/\.bearer_auth\(token\)/);
    const tokenExpr = sendMatch ? sendMatch[1].trim() : bearerAuthMatch ? "Some(token)" : "unknown";
    calls.push({ path: urlMatch[1], method: methodMatch[1], tokenExpr });
  }
  return calls;
}

function extractWindowsSendJsonCalls(content) {
  const calls = [];
  const re = /(?:SendJsonAsync<[^>]+>|SendEmptyAsync)\(\s*HttpMethod\.(Get|Post|Put|Patch|Delete),\s*\$"\{baseUrl\}(\/v1\/[^"]+)",\s*(?:bearerToken:\s*)?([^,\n)]+)/g;
  for (const m of content.matchAll(re)) {
    const rawPath = m[2].replace(/\{Uri\.EscapeDataString\([^}]+\)\}/g, "{id}");
    calls.push({ path: rawPath, method: m[1].toUpperCase(), tokenExpr: m[3].trim() });
  }
  return calls;
}

function assertClientEndpointsPresent(calls, requiredKeys, sourceLabel, requireBearer = true) {
  for (const key of requiredKeys) {
    const matches = calls.filter((c) => `${c.method} ${c.path}` === key);
    assert.ok(matches.length > 0, `${sourceLabel} missing endpoint ${key}`);
    if (requireBearer) {
      assert.ok(
        matches.every((c) => c.sendsBearerAuth === true),
        `${sourceLabel} ${key} must send bearerAuth token`
      );
    }
  }
}

function extractSwiftShareUploaderCalls(content) {
  const uploaderStart = content.indexOf("public struct ShareBackgroundUploader");
  assert.notEqual(uploaderStart, -1, "Missing ShareBackgroundUploader in ShareIngestionCoordinator.swift");
  const block = content.slice(uploaderStart);

  const presignBody = sliceBetween(block, "private func requestPresign(", "private func uploadMultipartAndCommit(");
  const uploadMultipartBody = sliceBetween(block, "private func uploadMultipartAndCommit(", "private func createMultipartUpload(");
  const createMultipartBody = sliceBetween(block, "private func createMultipartUpload(", "private func uploadMultipartParts(");
  const partsBody = sliceBetween(block, "private func uploadMultipartParts(", "private func completeMultipartUpload(");
  const completeBody = sliceBetween(block, "private func completeMultipartUpload(", "private func bestEffortAbortMultipartUpload(");
  const abortBody = sliceBetween(block, "private func bestEffortAbortMultipartUpload(", "private func uploadBytes(");
  const uploadBytesBody = sliceBetween(block, "private func uploadBytes(", "private func commitBlob(");
  const commitBody = sliceBetween(block, "private func commitBlob(", "\n}");

  const calls = [];
  const checkAuth = (body, sameOrigin = false) =>
    body.includes('setValue("Bearer \\(token)", forHTTPHeaderField: "Authorization")') &&
    (!sameOrigin || body.includes("Self.isSameOrigin("));

  if (presignBody.includes('appendingPathComponent("v1/blobs/presign")')) {
    const m = presignBody.match(/request\.httpMethod\s*=\s*"([^"]+)"/);
    assert.ok(m, "apple requestPresign missing httpMethod");
    calls.push({ method: m[1], path: "/v1/blobs/presign", sendsBearerAuth: checkAuth(presignBody, false) });
  }
  if (block.includes('defaultPath: "v1/blobs/upload/\\(sha256)"') || block.includes('v1/blobs/upload/\\(sha256)')) {
    const m = uploadBytesBody.match(/request\.httpMethod\s*=\s*"([^"]+)"/);
    assert.ok(m, "apple uploadBytes missing httpMethod");
    calls.push({ method: m[1], path: "/v1/blobs/upload/{sha256}", sendsBearerAuth: checkAuth(uploadBytesBody, true) });
  }
  if (block.includes('defaultPath: "v1/blobs/commit"')) {
    const m = commitBody.match(/request\.httpMethod\s*=\s*"([^"]+)"/);
    assert.ok(m, "apple commitBlob missing httpMethod");
    calls.push({ method: m[1], path: "/v1/blobs/commit", sendsBearerAuth: checkAuth(commitBody, true) });
  }
  if (uploadMultipartBody.includes('defaultPath: "v1/blobs/multipart/create"')) {
    const m = createMultipartBody.match(/request\.httpMethod\s*=\s*"([^"]+)"/);
    assert.ok(m, "apple createMultipartUpload missing httpMethod");
    calls.push({ method: m[1], path: "/v1/blobs/multipart/create", sendsBearerAuth: checkAuth(createMultipartBody, true) });
  }
  if (partsBody.includes('suffixSegments: ["part", "\\(partNumber)"]')) {
    const m = partsBody.match(/request\.httpMethod\s*=\s*"([^"]+)"/);
    assert.ok(m, "apple uploadMultipartParts missing httpMethod");
    calls.push({
      method: m[1],
      path: "/v1/blobs/multipart/{uploadId}/part/{partNumber}",
      sendsBearerAuth: checkAuth(partsBody, false),
    });
  }
  if (completeBody.includes('suffixSegments: ["complete"]')) {
    const m = completeBody.match(/request\.httpMethod\s*=\s*"([^"]+)"/);
    assert.ok(m, "apple completeMultipartUpload missing httpMethod");
    calls.push({
      method: m[1],
      path: "/v1/blobs/multipart/{uploadId}/complete",
      sendsBearerAuth: checkAuth(completeBody, false),
    });
  }
  if (abortBody.includes("Self.multipartURL(")) {
    const m = abortBody.match(/request\.httpMethod\s*=\s*"([^"]+)"/);
    assert.ok(m, "apple bestEffortAbortMultipartUpload missing httpMethod");
    calls.push({
      method: m[1],
      path: "/v1/blobs/multipart/{uploadId}",
      sendsBearerAuth: checkAuth(abortBody, false),
    });
  }
  return calls;
}

function extractKotlinShareUploaderCalls(shareCoordinator, endpointValidator) {
  const presignBody = sliceBetween(shareCoordinator, "private suspend fun requestPresign(", "private suspend fun uploadMultipartAndCommit(");
  const uploadMultipartBody = sliceBetween(shareCoordinator, "private suspend fun uploadMultipartAndCommit(", "private suspend fun createMultipartUpload(");
  const createBody = sliceBetween(shareCoordinator, "private suspend fun createMultipartUpload(", "private suspend fun uploadMultipartParts(");
  const partsBody = sliceBetween(shareCoordinator, "private suspend fun uploadMultipartParts(", "private suspend fun completeMultipartUpload(");
  const completeBody = sliceBetween(shareCoordinator, "private suspend fun completeMultipartUpload(", "private suspend fun bestEffortAbortMultipartUpload(");
  const abortBody = sliceBetween(shareCoordinator, "private suspend fun bestEffortAbortMultipartUpload(", "private suspend fun uploadBytes(");
  const uploadBytesBody = sliceBetween(shareCoordinator, "private suspend fun uploadBytes(", "private suspend fun commitBlob(");
  const commitBody = sliceBetween(shareCoordinator, "private suspend fun commitBlob(", "private suspend fun uploadThumbnail(");
  const thumbBody = sliceBetween(shareCoordinator, "private suspend fun uploadThumbnail(", "private fun resolveEndpointUri(");

  const calls = [];
  const checkMapAuth = (body) => body.includes('"Authorization" to "Bearer $token"');
  const checkSameOriginAuth = (body) =>
    body.includes("isSameOrigin(") && body.includes('headers["Authorization"] = "Bearer $token"');

  if (presignBody.includes("/v1/blobs/presign")) {
    const m = presignBody.match(/method\s*=\s*"([^"]+)"/);
    assert.ok(m, "android requestPresign missing method");
    calls.push({ method: m[1], path: "/v1/blobs/presign", sendsBearerAuth: checkMapAuth(presignBody) });
  }
  if (endpointValidator.includes("/v1/blobs/upload/$sha256")) {
    const m = uploadBytesBody.match(/method\s*=\s*"([^"]+)"/);
    assert.ok(m, "android uploadBytes missing method");
    calls.push({ method: m[1], path: "/v1/blobs/upload/{sha256}", sendsBearerAuth: checkSameOriginAuth(uploadBytesBody) });
  }
  if (shareCoordinator.includes('"/v1/blobs/commit"')) {
    const m = commitBody.match(/method\s*=\s*"([^"]+)"/);
    assert.ok(m, "android commitBlob missing method");
    calls.push({ method: m[1], path: "/v1/blobs/commit", sendsBearerAuth: checkSameOriginAuth(commitBody) });
  }
  if (uploadMultipartBody.includes('"/v1/blobs/multipart/create"')) {
    const m = createBody.match(/method\s*=\s*"([^"]+)"/);
    assert.ok(m, "android createMultipartUpload missing method");
    calls.push({ method: m[1], path: "/v1/blobs/multipart/create", sendsBearerAuth: checkSameOriginAuth(createBody) });
  }
  if (partsBody.includes('suffixSegments = listOf("part"')) {
    const m = partsBody.match(/method\s*=\s*"([^"]+)"/);
    assert.ok(m, "android uploadMultipartParts missing method");
    calls.push({
      method: m[1],
      path: "/v1/blobs/multipart/{uploadId}/part/{partNumber}",
      sendsBearerAuth: checkMapAuth(partsBody),
    });
  }
  if (completeBody.includes('suffixSegments = listOf("complete")')) {
    const m = completeBody.match(/method\s*=\s*"([^"]+)"/);
    assert.ok(m, "android completeMultipartUpload missing method");
    calls.push({
      method: m[1],
      path: "/v1/blobs/multipart/{uploadId}/complete",
      sendsBearerAuth: checkMapAuth(completeBody),
    });
  }
  if (abortBody.includes("suffixSegments = emptyList()")) {
    const m = abortBody.match(/method\s*=\s*"([^"]+)"/);
    assert.ok(m, "android bestEffortAbortMultipartUpload missing method");
    calls.push({
      method: m[1],
      path: "/v1/blobs/multipart/{uploadId}",
      sendsBearerAuth: checkMapAuth(abortBody),
    });
  }
  if (thumbBody.includes("/v1/blobs/thumb/$sha256")) {
    const m = thumbBody.match(/method\s*=\s*"([^"]+)"/);
    assert.ok(m, "android uploadThumbnail missing method");
    calls.push({ method: m[1], path: "/v1/blobs/thumb/{sha256}", sendsBearerAuth: checkMapAuth(thumbBody) });
  }
  return calls;
}

function extractWindowsShareUploaderCalls(content) {
  assert.ok(
    content.includes('new AuthenticationHeaderValue("Bearer", bearerToken)'),
    "windows ShareBackgroundUploader transport must attach Bearer header"
  );
  const uploadPendingBody = sliceBetween(content, "public async Task<int> UploadPendingBlobsAsync(", "public async Task<int> FlushStagedBlobsViaFfiAsync(");
  const multipartBody = sliceBetween(content, "private async Task UploadMultipartAndCommitAsync(", "private async Task BestEffortAbortMultipartAsync(");
  const abortBody = sliceBetween(content, "private async Task BestEffortAbortMultipartAsync(", "private async Task CommitBlobAsync(");
  const commitBody = sliceBetween(content, "private async Task CommitBlobAsync(", "private static Uri BuildMultipartUri(");

  const parseSendArgs = (body, urlIdent) => {
    const idx = body.search(new RegExp(`_transport\\.SendAsync\\(\\s*HttpMethod\\.(?:Get|Post|Put|Patch|Delete),\\s*${urlIdent}\\b`));
    if (idx === -1) {
      return null;
    }
    const openIdx = body.indexOf("(", idx);
    const closeIdx = findMatchingParen(body, openIdx);
    assert.notEqual(closeIdx, -1, `Unclosed _transport.SendAsync(${urlIdent}) in ShareBackgroundUploader.cs`);
    const args = splitTopLevelArgs(body.slice(openIdx + 1, closeIdx));
    const methodMatch = args[0]?.match(/^HttpMethod\.(Get|Post|Put|Patch|Delete)$/);
    assert.ok(methodMatch, `Missing HttpMethod in _transport.SendAsync(${urlIdent})`);
    return { method: methodMatch[1].toUpperCase(), tokenArg: args[2] ?? "" };
  };

  const calls = [];
  if (uploadPendingBody.includes('"v1/blobs/presign"')) {
    const parsed = parseSendArgs(uploadPendingBody, "presignUri");
    assert.ok(parsed, "windows UploadPendingBlobsAsync missing presign SendAsync");
    calls.push({ method: parsed.method, path: "/v1/blobs/presign", sendsBearerAuth: parsed.tokenArg === "bearerToken" });
  }
  if (content.includes('$"v1/blobs/upload/{sha256}"')) {
    const parsed = parseSendArgs(uploadPendingBody, "uploadUri");
    assert.ok(parsed, "windows UploadPendingBlobsAsync missing upload SendAsync");
    calls.push({
      method: parsed.method,
      path: "/v1/blobs/upload/{sha256}",
      sendsBearerAuth: uploadPendingBody.includes("IsSameOrigin(uploadUri, baseUri)") && parsed.tokenArg === "uploadToken",
    });
  }
  if (uploadPendingBody.includes('$"v1/blobs/thumb/{descriptor.Sha256}"')) {
    const parsed = parseSendArgs(uploadPendingBody, "thumbUri");
    assert.ok(parsed, "windows UploadPendingBlobsAsync missing thumb SendAsync");
    calls.push({ method: parsed.method, path: "/v1/blobs/thumb/{sha256}", sendsBearerAuth: parsed.tokenArg === "bearerToken" });
  }
  if (content.includes('"v1/blobs/commit"')) {
    const parsed = parseSendArgs(commitBody, "commitUri");
    assert.ok(parsed, "windows CommitBlobAsync missing SendAsync");
    calls.push({
      method: parsed.method,
      path: "/v1/blobs/commit",
      sendsBearerAuth: commitBody.includes("IsSameOrigin(commitUri, baseUri)") && parsed.tokenArg === "commitToken",
    });
  }
  if (multipartBody.includes('"v1/blobs/multipart/create"')) {
    const parsed = parseSendArgs(multipartBody, "createUri");
    assert.ok(parsed, "windows UploadMultipartAndCommitAsync missing create SendAsync");
    calls.push({
      method: parsed.method,
      path: "/v1/blobs/multipart/create",
      sendsBearerAuth:
        parsed.tokenArg.includes("IsSameOrigin(createUri, baseUri)") && parsed.tokenArg.includes("bearerToken"),
    });
  }
  if (multipartBody.includes('$"part/{partNumber}"')) {
    const parsed = parseSendArgs(multipartBody, "partUri");
    assert.ok(parsed, "windows UploadMultipartAndCommitAsync missing part SendAsync");
    calls.push({
      method: parsed.method,
      path: "/v1/blobs/multipart/{uploadId}/part/{partNumber}",
      sendsBearerAuth: parsed.tokenArg === "bearerToken",
    });
  }
  if (multipartBody.includes('"complete"')) {
    const parsed = parseSendArgs(multipartBody, "completeUri");
    assert.ok(parsed, "windows UploadMultipartAndCommitAsync missing complete SendAsync");
    calls.push({
      method: parsed.method,
      path: "/v1/blobs/multipart/{uploadId}/complete",
      sendsBearerAuth: parsed.tokenArg === "bearerToken",
    });
  }
  if (abortBody.includes("BuildMultipartUri(")) {
    const parsed = parseSendArgs(abortBody, "abortUri");
    assert.ok(parsed, "windows BestEffortAbortMultipartAsync missing abort SendAsync");
    calls.push({
      method: parsed.method,
      path: "/v1/blobs/multipart/{uploadId}",
      sendsBearerAuth: parsed.tokenArg === "bearerToken",
    });
  }
  return calls;
}

export function verifyOpenApiParity(inputs) {
  const { globalSecurity, operations } = parseOpenApiSpec(inputs.openapiYaml);
  assert.ok(globalSecurity.includes("bearerAuth"), "openapi.yaml must default to bearerAuth");

  const backendRoutes = extractBackendRoutes(inputs.backendIndex, inputs.backendRoutes);
  for (const [key, backendOp] of backendRoutes) {
    const specOp = operations.get(key);
    assert.ok(specOp, `undocumented backend route ${key} (${backendOp.source}) missing from specs/openapi.yaml`);
    if (backendOp.requiresAuth) {
      assert.ok(
        specOp.security.includes("bearerAuth"),
        `protected backend route ${key} must require bearerAuth in specs/openapi.yaml`
      );
    } else {
      assert.ok(
        !specOp.security.includes("bearerAuth"),
        `public backend route ${key} must not require bearerAuth in specs/openapi.yaml`
      );
      assert.ok(
        specOp.security.length === 0 || specOp.security.includes("{}"),
        `public backend route ${key} must permit unauthenticated access in specs/openapi.yaml`
      );
    }
  }
  for (const [key] of operations) {
    assert.ok(backendRoutes.has(key), `ghost OpenAPI route ${key} has no mounted backend handler`);
  }

  const syncCalls = extractRustSyncClientCalls(inputs.coreSyncClient);
  assert.ok(syncCalls.length >= 20, "core SyncHttpClient must expose full OpenAPI sync/blob/config/vault endpoints");
  for (const call of syncCalls) {
    assertOpenApiOperation(operations, call, "core/crates/typica-sync/src/client.rs");
  }
  assertClientEndpointsPresent(
    syncCalls,
    [
      "POST /v1/blobs/presign",
      "POST /v1/blobs/commit",
      "POST /v1/blobs/multipart/create",
      "PUT /v1/blobs/multipart/{uploadId}/part/{partNumber}",
      "POST /v1/blobs/multipart/{uploadId}/complete",
      "DELETE /v1/blobs/multipart/{uploadId}",
      "PUT /v1/blobs/thumb/{sha256}",
      "GET /v1/blobs/{sha256}/thumb",
      "GET /v1/blobs/{sha256}",
      "GET /v1/config/{key}",
      "PUT /v1/config/{key}",
    ],
    "core/crates/typica-sync/src/client.rs"
  );

  const cliCalls = extractRustCliCalls(inputs.coreCliCommands);
  assert.ok(cliCalls.length >= 14, "core typica-cli commands.rs must expose OpenAPI CLI endpoints");
  for (const call of cliCalls) {
    assertOpenApiOperation(operations, call, "core/crates/typica-cli/src/commands.rs");
  }
  assertClientEndpointsPresent(
    cliCalls,
    [
      "POST /v1/auth/logout",
      "GET /v1/auth/tokens",
      "POST /v1/auth/tokens",
      "DELETE /v1/auth/tokens/{id}",
      "GET /v1/auth/passkeys",
      "DELETE /v1/auth/passkeys/{id}",
      "PUT /v1/auth/password",
      "GET /v1/auth/vault/params",
      "PUT /v1/auth/vault/setup",
    ],
    "core/crates/typica-cli/src/commands.rs"
  );
  assertClientEndpointsPresent(
    cliCalls,
    ["POST /v1/auth/login/password"],
    "core/crates/typica-cli/src/commands.rs",
    false
  );

  const expectedShareEndpoints = ["GET /v1/shares", "POST /v1/shares", "DELETE /v1/shares/{slug}"];
  for (const [label, shareCalls] of [
    ["apple TypicaShareAPIClient.swift", extractSwiftShareClientCalls(inputs.appleShareClient)],
    ["android TypicaShareApiClient.kt", extractKotlinShareClientCalls(inputs.androidShareClient)],
    ["linux shares.rs", extractLinuxShareClientCalls(inputs.linuxShareClient)],
    ["windows PublicShareModelsAndClient.cs", extractWindowsShareClientCalls(inputs.windowsShareClient)],
  ]) {
    for (const expectedKey of expectedShareEndpoints) {
      assert.ok(
        shareCalls.some((c) => `${c.method} ${c.path}` === expectedKey),
        `${label} missing Share API operation ${expectedKey}`
      );
    }
    for (const call of shareCalls) {
      assertOpenApiOperation(operations, call, label);
    }
  }

  const expectedPublicAuthEndpoints = [
    "POST /v1/auth/setup",
    "POST /v1/auth/login/password",
    "POST /v1/auth/passkey/login/options",
    "POST /v1/auth/passkey/login/verify",
  ];
  for (const key of expectedPublicAuthEndpoints) {
    const op = operations.get(key);
    assert.ok(op, `openapi.yaml missing ${key}`);
    assert.equal(op.security.length, 0, `${key} must have empty security in openapi.yaml`);
  }

  const expectedProtectedAuthEndpoints = [
    "POST /v1/auth/logout",
    "POST /v1/auth/passkey/register/options",
    "POST /v1/auth/passkey/register/verify",
    "GET /v1/auth/passkeys",
    "DELETE /v1/auth/passkeys/{id}",
    "PUT /v1/auth/password",
    "GET /v1/auth/tokens",
    "POST /v1/auth/tokens",
    "DELETE /v1/auth/tokens/{id}",
    "GET /v1/auth/vault/params",
    "PUT /v1/auth/vault/setup",
    "POST /v1/blobs/presign",
    "POST /v1/blobs/multipart/create",
    "PUT /v1/blobs/multipart/{uploadId}/part/{partNumber}",
    "POST /v1/blobs/multipart/{uploadId}/complete",
    "DELETE /v1/blobs/multipart/{uploadId}",
    "PUT /v1/blobs/thumb/{sha256}",
    "PUT /v1/blobs/upload/{sha256}",
    "POST /v1/blobs/commit",
    "GET /v1/blobs/{sha256}/thumb",
    "GET /v1/blobs/{sha256}",
  ];
  for (const key of expectedProtectedAuthEndpoints) {
    const op = operations.get(key);
    assert.ok(op, `openapi.yaml missing ${key}`);
    assert.ok(op.security.includes("bearerAuth"), `${key} must require bearerAuth in openapi.yaml`);
  }

  const requiredSharedNativeAuthEndpoints = [
    "POST /v1/auth/setup",
    "POST /v1/auth/login/password",
    "POST /v1/auth/logout",
    "GET /v1/auth/passkeys",
    "DELETE /v1/auth/passkeys/{id}",
    "PUT /v1/auth/password",
    "GET /v1/auth/tokens",
    "POST /v1/auth/tokens",
    "DELETE /v1/auth/tokens/{id}",
    "GET /v1/auth/vault/params",
    "PUT /v1/auth/vault/setup",
  ];
  const requiredWebAuthnNativeAuthEndpoints = [
    "POST /v1/auth/passkey/register/options",
    "POST /v1/auth/passkey/register/verify",
    "POST /v1/auth/passkey/login/options",
    "POST /v1/auth/passkey/login/verify",
  ];

  const appleCalls = extractSwiftSendJsonCalls(inputs.appleAuthClient);
  assert.ok(appleCalls.length >= 10, "apple auth client must expose full OpenAPI auth operations");
  for (const call of appleCalls) {
    const op = operations.get(`${call.method} ${call.path}`);
    assert.ok(op, `apple auth client calls unknown OpenAPI endpoint ${call.method} ${call.path}`);
    if (op.security.length === 0) {
      assert.equal(call.tokenExpr, "nil", `apple ${call.method} ${call.path} is public and must pass token: nil`);
    } else {
      assert.ok(
        call.tokenExpr !== "nil" && call.tokenExpr !== '""',
        `apple ${call.method} ${call.path} requires bearerAuth token`
      );
    }
  }
  for (const key of [...requiredSharedNativeAuthEndpoints, ...requiredWebAuthnNativeAuthEndpoints]) {
    assert.ok(
      appleCalls.some((c) => `${c.method} ${c.path}` === key),
      `apple auth client missing ${key}`
    );
  }

  const androidCalls = extractKotlinSendJsonCalls(inputs.androidAuthClient);
  assert.ok(androidCalls.length >= 10, "android auth client must expose full OpenAPI auth operations");
  for (const call of androidCalls) {
    const op = operations.get(`${call.method} ${call.path}`);
    assert.ok(op, `android auth client calls unknown OpenAPI endpoint ${call.method} ${call.path}`);
    if (op.security.length === 0) {
      assert.equal(call.tokenExpr, "null", `android ${call.method} ${call.path} is public and must pass null token`);
    } else {
      assert.ok(
        call.tokenExpr !== "null" && call.tokenExpr !== '""',
        `android ${call.method} ${call.path} requires bearerAuth token`
      );
    }
  }
  for (const key of [...requiredSharedNativeAuthEndpoints, ...requiredWebAuthnNativeAuthEndpoints]) {
    assert.ok(
      androidCalls.some((c) => `${c.method} ${c.path}` === key),
      `android auth client missing ${key}`
    );
  }

  const linuxCalls = extractLinuxAuthCalls(inputs.linuxAuth);
  assert.ok(linuxCalls.length >= 5, "linux auth client must expose OpenAPI auth operations");
  for (const call of linuxCalls) {
    const op = operations.get(`${call.method} ${call.path}`);
    assert.ok(op, `linux auth client calls unknown OpenAPI endpoint ${call.method} ${call.path}`);
    if (op.security.length === 0) {
      assert.equal(call.tokenExpr, "None", `linux ${call.method} ${call.path} is public and must pass None token`);
    } else {
      assert.ok(
        call.tokenExpr.startsWith("Some(") && !call.tokenExpr.includes('""'),
        `linux ${call.method} ${call.path} requires bearerAuth token`
      );
    }
  }
  for (const key of requiredSharedNativeAuthEndpoints) {
    assert.ok(
      linuxCalls.some((c) => `${c.method} ${c.path}` === key),
      `linux auth client missing ${key}`
    );
  }

  const windowsCalls = extractWindowsSendJsonCalls(inputs.windowsAuthClient);
  assert.ok(windowsCalls.length >= 10, "windows auth client must expose full OpenAPI auth operations");
  for (const call of windowsCalls) {
    const op = operations.get(`${call.method} ${call.path}`);
    assert.ok(op, `windows auth client calls unknown OpenAPI endpoint ${call.method} ${call.path}`);
    if (op.security.length === 0) {
      assert.equal(call.tokenExpr, "null", `windows ${call.method} ${call.path} is public and must pass null token`);
    } else {
      assert.ok(
        call.tokenExpr !== "null" && call.tokenExpr !== '""' && call.tokenExpr !== "string.Empty",
        `windows ${call.method} ${call.path} requires bearerAuth token`
      );
    }
  }
  for (const key of [...requiredSharedNativeAuthEndpoints, ...requiredWebAuthnNativeAuthEndpoints]) {
    assert.ok(
      windowsCalls.some((c) => `${c.method} ${c.path}` === key),
      `windows auth client missing ${key}`
    );
  }

  const requiredMultipartBlobEndpoints = [
    "POST /v1/blobs/presign",
    "PUT /v1/blobs/upload/{sha256}",
    "POST /v1/blobs/commit",
    "POST /v1/blobs/multipart/create",
    "PUT /v1/blobs/multipart/{uploadId}/part/{partNumber}",
    "POST /v1/blobs/multipart/{uploadId}/complete",
    "DELETE /v1/blobs/multipart/{uploadId}",
  ];
  const appleUploaderCalls = extractSwiftShareUploaderCalls(inputs.appleShareCoordinator);
  assertClientEndpointsPresent(
    appleUploaderCalls,
    requiredMultipartBlobEndpoints,
    "apple ShareIngestionCoordinator.swift"
  );
  for (const call of appleUploaderCalls) {
    assertOpenApiOperation(operations, call, "apple ShareIngestionCoordinator.swift");
  }

  const androidUploaderCalls = extractKotlinShareUploaderCalls(
    inputs.androidShareCoordinator,
    inputs.androidEndpointValidator
  );
  assertClientEndpointsPresent(
    androidUploaderCalls,
    [...requiredMultipartBlobEndpoints, "PUT /v1/blobs/thumb/{sha256}"],
    "android ShareBlobUploadCoordinator.kt"
  );
  for (const call of androidUploaderCalls) {
    assertOpenApiOperation(operations, call, "android ShareBlobUploadCoordinator.kt");
  }

  const windowsUploaderCalls = extractWindowsShareUploaderCalls(inputs.windowsShareUploader);
  assertClientEndpointsPresent(
    windowsUploaderCalls,
    [...requiredMultipartBlobEndpoints, "PUT /v1/blobs/thumb/{sha256}"],
    "windows ShareBackgroundUploader.cs"
  );
  for (const call of windowsUploaderCalls) {
    assertOpenApiOperation(operations, call, "windows ShareBackgroundUploader.cs");
  }

  assert.ok(
    inputs.appleBridge.includes("func uploadBlobThumbnail(") &&
      inputs.appleBridge.includes("func fetchBlobThumbnail("),
    "apple TypicaWorkspaceBridge must expose uploadBlobThumbnail and fetchBlobThumbnail via FFI"
  );
  assert.ok(
    inputs.androidRepository.includes("fun uploadBlobThumbnail(") &&
      inputs.androidRepository.includes("fun fetchBlobThumbnail("),
    "android TypicaRepository must expose uploadBlobThumbnail and fetchBlobThumbnail via FFI"
  );
  assert.ok(
    inputs.linuxWorkspace.includes(".upload_blob_thumbnail(") &&
      inputs.linuxWorkspace.includes(".fetch_blob_thumbnail("),
    "linux workspace.rs must wire upload_blob_thumbnail and fetch_blob_thumbnail via SyncHttpClient"
  );
  assert.ok(
    inputs.windowsWorkspaceBridge.includes("UploadBlobThumbnail(") &&
      inputs.windowsWorkspaceBridge.includes("FetchBlobThumbnail("),
    "windows TypicaWorkspaceBridge must expose UploadBlobThumbnail and FetchBlobThumbnail via FFI"
  );
  assert.ok(
    inputs.coreSyncClient.includes("v1/blobs/presign") &&
      inputs.coreSyncClient.includes("v1/blobs/commit") &&
      inputs.coreSyncClient.includes("v1/blobs/{sha256}") &&
      inputs.coreSyncClient.includes("self.same_origin(&target)"),
    "core SyncHttpClient must call OpenAPI blob endpoints and guard Bearer header with same_origin"
  );

  const getConfigOp = operations.get("GET /v1/config/{key}");
  const putConfigOp = operations.get("PUT /v1/config/{key}");
  assert.ok(getConfigOp && getConfigOp.security.includes("bearerAuth"), "GET /v1/config/{key} must require bearerAuth");
  assert.ok(putConfigOp && putConfigOp.security.includes("bearerAuth"), "PUT /v1/config/{key} must require bearerAuth");
  assert.ok(
    inputs.windowsThemeConfigClient.includes("/v1/config/") &&
      inputs.windowsThemeConfigClient.includes("HttpMethod.Get") &&
      inputs.windowsThemeConfigClient.includes("HttpMethod.Put") &&
      inputs.windowsThemeConfigClient.includes('new AuthenticationHeaderValue("Bearer"'),
    "windows ThemeConfigSyncClient must call /v1/config/{key} with Bearer authorization"
  );

  assertLoopbackAllowlistParity(inputs.appleAppEnvironment, "apple TypicaEndpointValidator");
  assertLoopbackAllowlistParity(inputs.androidEndpointValidator, "android EndpointValidator");
  assertLoopbackAllowlistParity(inputs.linuxAuth, "linux EndpointValidator");
  assertLoopbackAllowlistParity(inputs.windowsEndpointValidator, "windows EndpointValidator");

  assert.ok(
    inputs.windowsEndpointValidator.includes("!IsLoopbackHost(uri.Host)") &&
      inputs.windowsEndpointValidator.includes("uri.UserInfo") &&
      inputs.windowsEndpointValidator.includes("uri.Query") &&
      inputs.windowsEndpointValidator.includes("uri.Fragment") &&
      inputs.windowsEndpointValidator.includes('"/v1/sync/ws"') &&
      inputs.windowsEndpointValidator.includes('"wss"') &&
      inputs.windowsEndpointValidator.includes('"ws"'),
    "windows EndpointValidator must enforce HTTPS/loopback/ws security rules"
  );

  assert.ok(
    inputs.appleAuthClient.includes("TypicaEndpointValidator.normalizedEndpointURL"),
    "apple auth client must validate endpoint via TypicaEndpointValidator"
  );
  assert.ok(
    inputs.androidAuthClient.includes("EndpointValidator.isAllowed") &&
      inputs.androidAuthClient.includes("EndpointValidator.normalizedEndpointUrl") &&
      inputs.androidRepository.includes("EndpointValidator.normalizedEndpointUrl"),
    "android auth and sync repository must validate endpoints via EndpointValidator"
  );
  assert.ok(
    inputs.linuxAuth.includes("EndpointValidator::normalize") &&
      inputs.linuxWorkspace.includes("EndpointValidator::normalize"),
    "linux auth and workspace sync must validate endpoints via EndpointValidator"
  );
  assert.ok(
    inputs.windowsAuthClient.includes("EndpointValidator.NormalizeOrThrow") &&
      inputs.windowsShareUploader.includes("EndpointValidator.NormalizeOrThrow") &&
      inputs.windowsThemeConfigClient.includes("EndpointValidator.NormalizeOrThrow") &&
      inputs.windowsSyncCoordinator.includes("EndpointValidator.NormalizeOrThrow") &&
      inputs.windowsSyncCoordinator.includes("EndpointValidator.BuildWebSocketUri") &&
      inputs.windowsWorkspaceBridge.includes("EndpointValidator.NormalizeOrThrow"),
    "windows auth, config sync, share uploader, and sync clients must validate endpoints via EndpointValidator"
  );
}

function loadActualRepoInputs() {
  const appleSources = Object.fromEntries(
    listFilesWithExt("apple/Sources", new Set([".swift"])).map((p) => [p, readRepoFile(p)])
  );
  const androidSources = Object.fromEntries(
    listFilesWithExt("android/app/src/main", new Set([".kt"])).map((p) => [p, readRepoFile(p)])
  );
  const linuxSources = Object.fromEntries(
    listFilesWithExt("linux/crates", new Set([".rs"])).map((p) => [p, readRepoFile(p)])
  );
  const windowsSources = Object.fromEntries(
    listFilesWithExt("windows/src", new Set([".cs"])).map((p) => [p, readRepoFile(p)])
  );

  return {
    themeSchema: JSON.parse(readRepoFile("specs/theme-schema.json")),
    keymapSchema: JSON.parse(readRepoFile("specs/keymap-schema.json")),
    openapiYaml: readRepoFile("specs/openapi.yaml"),
    backendIndex: readRepoFile("backend/src/index.ts"),
    backendRoutes: Object.fromEntries(
      listFilesWithExt("backend/src/routes", new Set([".ts"])).map((p) => [p, readRepoFile(p)])
    ),
    coreThemeTypes: readRepoFile("core/crates/typica-theme/src/types.rs"),
    coreThemePresets: readRepoFile("core/crates/typica-theme/src/presets.rs"),
    coreCommandRs: readRepoFile("core/crates/typica-keymap/src/command.rs"),
    coreKeymapTypes: readRepoFile("core/crates/typica-keymap/src/types.rs"),
    coreFfiKeymap: readRepoFile("core/crates/typica-ffi/src/keymap.rs"),
    coreSyncClient: readRepoFile("core/crates/typica-sync/src/client.rs"),
    coreCliCommands: readRepoFile("core/crates/typica-cli/src/commands.rs"),
    appleBridge: readRepoFile("apple/Sources/TypicaCore/TypicaWorkspaceBridge.swift"),
    appleThemeStudio: readRepoFile("apple/Sources/TypicaSettings/ThemeStudioModel.swift"),
    appleDispatcher: readRepoFile("apple/Sources/TypicaUI/WorkspaceCommandDispatcher.swift"),
    appleEditingCommands: readRepoFile("apple/Sources/TypicaEditor/TypicaEditingCommands.swift"),
    appleAuthClient: readRepoFile("apple/Sources/TypicaAuth/TypicaAuthAPIClient.swift"),
    appleShareClient: readRepoFile("apple/Sources/TypicaAuth/TypicaShareAPIClient.swift"),
    appleAppEnvironment: readRepoFile("apple/Sources/TypicaCore/AppEnvironment.swift"),
    appleShareCoordinator: readRepoFile("apple/Sources/TypicaShareExtension/ShareIngestionCoordinator.swift"),
    androidRepository: readRepoFile("android/app/src/main/kotlin/io/damao/typica/data/TypicaRepository.kt"),
    androidThemeStudio: readRepoFile("android/app/src/main/kotlin/io/damao/typica/settings/ThemeStudioModel.kt"),
    androidThemeCompose: readRepoFile("android/app/src/main/kotlin/io/damao/typica/ui/theme/TypicaTheme.kt"),
    androidWorkspaceState: readRepoFile("android/app/src/main/kotlin/io/damao/typica/state/TypicaWorkspaceState.kt"),
    androidImeEditor: readRepoFile("android/app/src/main/kotlin/io/damao/typica/ui/editor/TypicaMarkdownImeEditor.kt"),
    androidAuthClient: readRepoFile("android/app/src/main/kotlin/io/damao/typica/auth/TypicaAuthApiClient.kt"),
    androidShareClient: readRepoFile("android/app/src/main/kotlin/io/damao/typica/share/TypicaShareApiClient.kt"),
    androidEndpointValidator: readRepoFile("android/app/src/main/kotlin/io/damao/typica/share/EndpointValidator.kt"),
    androidShareCoordinator: readRepoFile("android/app/src/main/kotlin/io/damao/typica/share/ShareBlobUploadCoordinator.kt"),
    linuxThemeCss: readRepoFile("linux/crates/typica-linux-core/src/theme_css.rs"),
    linuxApp: readRepoFile("linux/crates/typica-linux-app/src/app.rs"),
    linuxAuth: readRepoFile("linux/crates/typica-linux-core/src/auth.rs"),
    linuxShareClient: readRepoFile("linux/crates/typica-linux-core/src/shares.rs"),
    linuxWorkspace: readRepoFile("linux/crates/typica-linux-core/src/workspace.rs"),
    linuxVimEditor: readRepoFile("linux/crates/typica-linux-core/src/vim_editor.rs"),
    linuxEmacsEditor: readRepoFile("linux/crates/typica-linux-core/src/emacs_editor.rs"),
    windowsThemeMetadata: readRepoFile("windows/src/Typica.Core/Theme/ThemeSchemaMetadata.cs"),
    windowsThemeModels: readRepoFile("windows/src/Typica.Core/Theme/ThemeStudioModels.cs"),
    windowsThemeService: readRepoFile("windows/src/Typica.Core/Theme/ThemeStudioService.cs"),
    windowsThemeResourceManager: readRepoFile("windows/src/Typica.App/Theme/WinUiThemeResourceManager.cs"),
    windowsDispatcher: readRepoFile("windows/src/Typica.Core/WorkspaceCommandDispatcher.cs"),
    windowsMarkdownEditor: readRepoFile("windows/src/Typica.App/Editor/MarkdownEditorControl.cs"),
    windowsEditingCommands: readRepoFile("windows/src/Typica.Core/Editor/TypicaEditingCommands.cs"),
    windowsWorkspaceBridge: readRepoFile("windows/src/Typica.Core/TypicaWorkspaceBridge.cs"),
    windowsAuthClient: readRepoFile("windows/src/Typica.Core/Security/AuthModelsAndClient.cs"),
    windowsShareClient: readRepoFile("windows/src/Typica.Core/Share/PublicShareModelsAndClient.cs"),
    windowsEndpointValidator: readRepoFile("windows/src/Typica.Core/EndpointValidator.cs"),
    windowsShareUploader: readRepoFile("windows/src/Typica.Core/Share/ShareBackgroundUploader.cs"),
    windowsThemeConfigClient: readRepoFile("windows/src/Typica.Core/Theme/ThemeConfigSyncClient.cs"),
    windowsSyncCoordinator: readRepoFile("windows/src/Typica.Core/SyncHubCoordinator.cs"),
    appleSources,
    androidSources,
    linuxSources,
    windowsSources,
  };
}

test("theme-schema.json presets and tokens match across core, apple, android, linux, and windows", () => {
  verifyThemeParity(loadActualRepoInputs());
});

test("keymap-schema.json command IDs and modes match across core, apple, android, linux, and windows", () => {
  verifyKeymapParity(loadActualRepoInputs());
});

test("openapi.yaml endpoints and security rules match across core, apple, android, linux, and windows", () => {
  verifyOpenApiParity(loadActualRepoInputs());
});

test("parity verifiers fail when intentional mismatches are introduced", () => {
  const base = loadActualRepoInputs();

  assert.throws(() => {
    verifyThemeParity({
      ...base,
      androidRepository: base.androidRepository.replace('"high-contrast"', '"solarized"'),
    });
  }, /BUILTIN_THEME_IDS/);

  assert.throws(() => {
    verifyThemeParity({
      ...base,
      linuxApp: base.linuxApp.replace('"theme:high-contrast"', '"theme:sepia"'),
    });
  }, /linux sidebar theme presets/);

  assert.throws(() => {
    verifyThemeParity({
      ...base,
      windowsThemeMetadata: base.windowsThemeMetadata.replace('"high-contrast"', '"solarized"'),
    });
  }, /BuiltinPresetIds/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      androidSources: {
        ...base.androidSources,
        "android/app/src/main/kotlin/Fake.kt": 'val bad = "vim.nonexistent_command"',
      },
    });
  }, /unknown command ID/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxApp: base.linuxApp.replace("CommandId::NavToggleSidebar", "CommandId::NavBack"),
    });
  }, /NavToggleSidebar/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      windowsSources: {
        ...base.windowsSources,
        "windows/src/Typica.Core/Fake.cs": 'const string bad = "vim.nonexistent_command";',
      },
    });
  }, /unknown command ID/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      windowsDispatcher: base.windowsDispatcher.replace('case "nav.toggle_inspector":', 'case "nav.back":'),
    });
  }, /nav\.toggle_inspector/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      appleDispatcher: base.appleDispatcher.replace('"nav.search"', '"nav.back"'),
    });
  }, /nav\.search/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      androidWorkspaceState: base.androidWorkspaceState.replace('"nav.search"', '"nav.back"'),
    });
  }, /nav\.search/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxApp: base.linuxApp.replace("CommandId::NavSearch =>", "CommandId::NavBack =>"),
    });
  }, /NavSearch/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxWorkspace: base.linuxWorkspace.replace("CommandId::NavSearch", "CommandId::NavBack"),
    });
  }, /NavSearch/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      windowsDispatcher: base.windowsDispatcher.replace('case "nav.search":', 'case "nav.back":'),
    });
  }, /nav\.search/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      appleEditingCommands: base.appleEditingCommands.replace('"vim.move_line_number"', '"vim.move_doc_end"'),
    });
  }, /vim\.move_line_number/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      appleEditingCommands: base.appleEditingCommands.replace('"vim.change_line"', '"vim.delete_line"'),
    });
  }, /vim\.change_line/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      androidImeEditor: base.androidImeEditor.replace('"vim.move_line_number"', '"vim.move_doc_end"'),
    });
  }, /vim\.move_line_number/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      androidImeEditor: base.androidImeEditor.replaceAll('"vim.delete_to_line_end"', '"vim.delete_line"'),
    });
  }, /vim\.delete_to_line_end/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxVimEditor: base.linuxVimEditor.replace("CommandId::VimMoveLineNumber", "CommandId::VimMoveDocEnd"),
    });
  }, /VimMoveLineNumber/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxVimEditor: base.linuxVimEditor.replace("CommandId::VimIndentLine", "CommandId::VimYankLine"),
    });
  }, /VimIndentLine/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      windowsEditingCommands: base.windowsEditingCommands.replace('"vim.move_line_number"', '"vim.move_doc_end"'),
    });
  }, /vim\.move_line_number/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      windowsEditingCommands: base.windowsEditingCommands.replace('"vim.outdent_line"', '"vim.indent_line"'),
    });
  }, /vim\.outdent_line/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      androidAuthClient: base.androidAuthClient.replace(
        'sendJsonObject(endpoint, "/v1/auth/login/password", "POST", null, body)',
        'sendJsonObject(endpoint, "/v1/auth/login/password", "POST", "leaked_token", body)'
      ),
    });
  }, /public and must pass null token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      linuxAuth: base.linuxAuth.replace('"[::1]"', '"10.0.0.1"'),
    });
  }, /loopback host/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      windowsAuthClient: base.windowsAuthClient.replace(
        '            $"{baseUrl}/v1/auth/login/password",\n            bearerToken: null,',
        '            $"{baseUrl}/v1/auth/login/password",\n            bearerToken: "leaked_token",'
      ),
    });
  }, /public and must pass null token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      windowsEndpointValidator: base.windowsEndpointValidator.replace('"[::1]"', '"10.0.0.1"'),
    });
  }, /loopback host/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      backendRoutes: {
        ...base.backendRoutes,
        "backend/src/routes/tags.ts": `${base.backendRoutes["backend/src/routes/tags.ts"]}\ntagRoutes.get("/undocumented", requireAuth(), async (c) => c.json({ ok: true }));\n`,
      },
    });
  }, /undocumented backend route GET \/v1\/tags\/undocumented/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      openapiYaml: base.openapiYaml.replace(
        "  /v1/graph:\n    get:",
        "  /v1/ghost:\n    get:\n      summary: Ghost route\n      responses:\n        \"200\":\n          description: Ghost\n  /v1/graph:\n    get:"
      ),
    });
  }, /ghost OpenAPI route GET \/v1\/ghost/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      backendRoutes: {
        ...base.backendRoutes,
        "backend/src/routes/tags.ts": base.backendRoutes["backend/src/routes/tags.ts"].replace(
          'tagRoutes.get("/", requireAuth(), requireScopes("items:read")',
          'tagRoutes.get("/", requireScopes("items:read")'
        ),
      },
    });
  }, /public backend route GET \/v1\/tags must not require bearerAuth/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      openapiYaml: base.openapiYaml.replace(
        "  /v1/graph:\n    get:\n      tags: [Graph]",
        "  /v1/graph:\n    get:\n      tags: [Graph]\n      security: []"
      ),
    });
  }, /protected backend route GET \/v1\/graph must require bearerAuth/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreSyncClient: base.coreSyncClient.replace(
        "let resp = self.request_builder(Method::GET, url, true).send().await?;",
        "let resp = self.request_builder(Method::GET, url, false).send().await?;"
      ),
    });
  }, /GET \/v1\/sync\/delta requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreSyncClient: base.coreSyncClient.replace(
        'self.endpoint_url("v1/sync/push")',
        'self.endpoint_url("v1/sync/nonexistent")'
      ),
    });
  }, /unknown OpenAPI endpoint POST \/v1\/sync\/nonexistent/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreCliCommands: base.coreCliCommands.replace(
        'let (client, base) = authed_http_client(server, token)?;',
        'let client = reqwest::Client::new();\n        let base = server.unwrap_or("");'
      ),
    });
  }, /GET \/v1\/items\/\{id\} requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreCliCommands: base.coreCliCommands.replace(
        '.post(format!("{base}/v1/shares"))',
        '.put(format!("{base}/v1/shares"))'
      ),
    });
  }, /unknown OpenAPI endpoint PUT \/v1\/shares/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      appleShareClient: base.appleShareClient.replace(
        '        if !token.isEmpty {\n            request.setValue("Bearer \\(token)", forHTTPHeaderField: "Authorization")\n        }',
        ""
      ),
    });
  }, /GET \/v1\/shares requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      androidShareClient: base.androidShareClient.replace(
        '"Authorization" to "Bearer ${token.trim()}"',
        '"X-No-Auth" to "none"'
      ),
    });
  }, /GET \/v1\/shares requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      linuxShareClient: base.linuxShareClient.replace(
        "req = req.bearer_auth(trimmed_token);",
        ""
      ),
    });
  }, /GET \/v1\/shares requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      windowsShareClient: base.windowsShareClient.replace(
        'req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken);',
        ""
      ),
    });
  }, /GET \/v1\/shares requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreCliCommands: base.coreCliCommands.replace(
        "            let client = reqwest::Client::new();\n            let mut req = client.get(format!(\"{base}/s/{slug}\"));",
        "            let (client, _) = authed_http_client(server, token)?;\n            let mut req = client.get(format!(\"{base}/s/{slug}\"));"
      ),
    });
  }, /GET \/s\/\{slug\} is public and must not send bearerAuth/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      appleEditingCommands: base.appleEditingCommands.replace('case "vim.join_lines":', 'case "vim.undo":'),
    });
  }, /vim\.join_lines/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      appleDispatcher: base.appleDispatcher.replace('case "item.revisions":', 'case "item.delete":'),
    });
  }, /item\.revisions/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      androidImeEditor: base.androidImeEditor.replace('"emacs.yank_pop" -> {', '"emacs.yank" -> {'),
    });
  }, /emacs\.yank_pop/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      androidWorkspaceState: base.androidWorkspaceState.replace('"item.revisions" ->', '"item.delete" ->'),
    });
  }, /item\.revisions/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxVimEditor: base.linuxVimEditor.replace("CommandId::VimJoinLines =>", "CommandId::VimUndo =>"),
    });
  }, /VimJoinLines/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxEmacsEditor: base.linuxEmacsEditor.replace("CommandId::EmacsYankPop =>", "CommandId::EmacsUndo =>"),
    });
  }, /EmacsYankPop/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxWorkspace: base.linuxWorkspace.replace("CommandId::ItemRevisions =>", "CommandId::ItemDelete =>"),
    });
  }, /ItemRevisions/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      linuxApp: base.linuxApp.replace("CommandId::VimUndo | CommandId::EmacsUndo | CommandId::EditorUndo =>", "CommandId::VimUndo | CommandId::EmacsUndo =>"),
    });
  }, /EditorUndo/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      windowsEditingCommands: base.windowsEditingCommands.replace('case "emacs.yank_pop":', 'case "emacs.yank":'),
    });
  }, /emacs\.yank_pop/);

  assert.throws(() => {
    verifyKeymapParity({
      ...base,
      windowsDispatcher: base.windowsDispatcher.replace('case "item.revisions":', 'case "item.delete":'),
    });
  }, /item\.revisions/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      appleAuthClient: base.appleAuthClient.replace('path: "/v1/auth/passkeys",', 'path: "/v1/auth/tokens",'),
    });
  }, /apple auth client missing GET \/v1\/auth\/passkeys/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      androidAuthClient: base.androidAuthClient.replace(
        'sendJsonObject(endpoint, "/v1/auth/passkeys/$encodedId", "DELETE", token, null)',
        'sendJsonObject(endpoint, "/v1/auth/passkeys/$encodedId", "DELETE", null, null)'
      ),
    });
  }, /DELETE \/v1\/auth\/passkeys\/\{id\} requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      linuxAuth: base.linuxAuth.replace(
        'let url = format!("{base}/v1/auth/passkeys/{id}");\n        self.send_json(Method::DELETE, &url, Some(token), None)',
        'let url = format!("{base}/v1/auth/passkeys/{id}");\n        self.send_json(Method::DELETE, &url, None, None)'
      ),
    });
  }, /DELETE \/v1\/auth\/passkeys\/\{id\} requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      windowsAuthClient: base.windowsAuthClient.replace(
        'HttpMethod.Put,\n            $"{baseUrl}/v1/auth/password",\n            bearerToken,',
        'HttpMethod.Put,\n            $"{baseUrl}/v1/auth/password",\n            null,'
      ),
    });
  }, /PUT \/v1\/auth\/password requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreCliCommands: base.coreCliCommands.replace(
        '.put(format!("{base}/v1/auth/password"))',
        '.post(format!("{base}/v1/auth/password"))'
      ),
    });
  }, /unknown OpenAPI endpoint POST \/v1\/auth\/password/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreCliCommands: base.coreCliCommands.replace(
        '.get(format!("{base}/v1/auth/passkeys"))',
        '.get(format!("{base}/v1/auth/tokens"))'
      ),
    });
  }, /core\/crates\/typica-cli\/src\/commands\.rs missing endpoint GET \/v1\/auth\/passkeys/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreSyncClient: base.coreSyncClient.replace(
        'let mut url = self.multipart_upload_url(trimmed_id, &["part", &part_number.to_string()])?;\n        url.query_pairs_mut().append_pair("sha256", sha256);\n        let resp = self\n            .request_builder(Method::PUT, url, true)',
        'let mut url = self.multipart_upload_url(trimmed_id, &["part", &part_number.to_string()])?;\n        url.query_pairs_mut().append_pair("sha256", sha256);\n        let resp = self\n            .request_builder(Method::PUT, url, false)'
      ),
    });
  }, /PUT \/v1\/blobs\/multipart\/\{uploadId\}\/part\/\{partNumber\} requires bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      coreSyncClient: base.coreSyncClient.replace(
        'self.endpoint_url(&format!("v1/blobs/{sha256}/thumb"))',
        'self.endpoint_url(&format!("v1/blobs/{sha256}"))'
      ),
    });
  }, /core\/crates\/typica-sync\/src\/client\.rs missing endpoint GET \/v1\/blobs\/\{sha256\}\/thumb/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      appleShareCoordinator: base.appleShareCoordinator.replace(
        'request.setValue("Bearer \\(token)", forHTTPHeaderField: "Authorization")\n        _ = try? await transport.send(request, body: nil)',
        '_ = try? await transport.send(request, body: nil)'
      ),
    });
  }, /DELETE \/v1\/blobs\/multipart\/\{uploadId\} must send bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      androidShareCoordinator: base.androidShareCoordinator.replace(
        '    private suspend fun uploadThumbnail(\n        activeTransport: ShareBlobUploadTransport,\n        baseUri: URI,\n        token: String,\n        sha256: String,\n        bytes: ByteArray,\n        mimeType: String,\n    ) {\n        val url = "${baseUri.toString().trimEnd(\'/\')}/v1/blobs/thumb/$sha256"\n        val resp = activeTransport.send(\n            method = "PUT",\n            url = url,\n            headers = mapOf(\n                "Authorization" to "Bearer $token",',
        '    private suspend fun uploadThumbnail(\n        activeTransport: ShareBlobUploadTransport,\n        baseUri: URI,\n        token: String,\n        sha256: String,\n        bytes: ByteArray,\n        mimeType: String,\n    ) {\n        val url = "${baseUri.toString().trimEnd(\'/\')}/v1/blobs/thumb/$sha256"\n        val resp = activeTransport.send(\n            method = "PUT",\n            url = url,\n            headers = mapOf(\n                "X-No-Auth" to "none",'
      ),
    });
  }, /PUT \/v1\/blobs\/thumb\/\{sha256\} must send bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      windowsShareUploader: base.windowsShareUploader.replace(
        "var (thumbStatus, _) = await _transport.SendAsync(\n                    HttpMethod.Put,\n                    thumbUri,\n                    bearerToken,",
        "var (thumbStatus, _) = await _transport.SendAsync(\n                    HttpMethod.Put,\n                    thumbUri,\n                    string.Empty,"
      ),
    });
  }, /PUT \/v1\/blobs\/thumb\/\{sha256\} must send bearerAuth token/);

  assert.throws(() => {
    verifyOpenApiParity({
      ...base,
      backendRoutes: {
        ...base.backendRoutes,
        "backend/src/routes/blobs.ts": base.backendRoutes["backend/src/routes/blobs.ts"].replace(
          'blobRoutes.get(\n  "/:sha256/thumb",\n  requireAuth(),',
          'blobRoutes.get(\n  "/:sha256/thumb",'
        ),
      },
    });
  }, /public backend route GET \/v1\/blobs\/\{sha256\}\/thumb must not require bearerAuth/);
});
