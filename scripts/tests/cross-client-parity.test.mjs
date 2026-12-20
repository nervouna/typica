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

function commandIdToRustVariant(cmdId) {
  return cmdId
    .split(".")
    .flatMap((seg) => seg.split("_"))
    .map((p) => p[0].toUpperCase() + p.slice(1))
    .join("");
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

export function verifyOpenApiParity(inputs) {
  const { globalSecurity, operations } = parseOpenApiSpec(inputs.openapiYaml);
  assert.ok(globalSecurity.includes("bearerAuth"), "openapi.yaml must default to bearerAuth");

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
    "GET /v1/auth/tokens",
    "POST /v1/auth/tokens",
    "DELETE /v1/auth/tokens/{id}",
    "GET /v1/auth/vault/params",
    "PUT /v1/auth/vault/setup",
    "POST /v1/blobs/presign",
    "PUT /v1/blobs/upload/{sha256}",
    "POST /v1/blobs/commit",
    "GET /v1/blobs/{sha256}",
  ];
  for (const key of expectedProtectedAuthEndpoints) {
    const op = operations.get(key);
    assert.ok(op, `openapi.yaml missing ${key}`);
    assert.ok(op.security.includes("bearerAuth"), `${key} must require bearerAuth in openapi.yaml`);
  }

  const appleCalls = extractSwiftSendJsonCalls(inputs.appleAuthClient);
  assert.ok(appleCalls.length >= 10, "apple auth client must expose full OpenAPI auth operations");
  for (const call of appleCalls) {
    const op = operations.get(`${call.method} ${call.path}`);
    assert.ok(op, `apple auth client calls unknown OpenAPI endpoint ${call.method} ${call.path}`);
    if (op.security.length === 0) {
      assert.equal(call.tokenExpr, "nil", `apple ${call.method} ${call.path} is public and must pass token: nil`);
    } else {
      assert.notEqual(call.tokenExpr, "nil", `apple ${call.method} ${call.path} requires bearerAuth token`);
    }
  }

  const androidCalls = extractKotlinSendJsonCalls(inputs.androidAuthClient);
  assert.ok(androidCalls.length >= 10, "android auth client must expose full OpenAPI auth operations");
  for (const call of androidCalls) {
    const op = operations.get(`${call.method} ${call.path}`);
    assert.ok(op, `android auth client calls unknown OpenAPI endpoint ${call.method} ${call.path}`);
    if (op.security.length === 0) {
      assert.equal(call.tokenExpr, "null", `android ${call.method} ${call.path} is public and must pass null token`);
    } else {
      assert.notEqual(call.tokenExpr, "null", `android ${call.method} ${call.path} requires bearerAuth token`);
    }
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
        call.tokenExpr.startsWith("Some("),
        `linux ${call.method} ${call.path} requires bearerAuth token`
      );
    }
  }

  const windowsCalls = extractWindowsSendJsonCalls(inputs.windowsAuthClient);
  assert.ok(windowsCalls.length >= 10, "windows auth client must expose full OpenAPI auth operations");
  for (const call of windowsCalls) {
    const op = operations.get(`${call.method} ${call.path}`);
    assert.ok(op, `windows auth client calls unknown OpenAPI endpoint ${call.method} ${call.path}`);
    if (op.security.length === 0) {
      assert.equal(call.tokenExpr, "null", `windows ${call.method} ${call.path} is public and must pass null token`);
    } else {
      assert.notEqual(call.tokenExpr, "null", `windows ${call.method} ${call.path} requires bearerAuth token`);
    }
  }

  assert.ok(
    inputs.appleShareCoordinator.includes("v1/blobs/presign") &&
      inputs.appleShareCoordinator.includes("v1/blobs/upload/") &&
      inputs.appleShareCoordinator.includes("v1/blobs/commit"),
    "apple ShareBlobFlushCoordinator must call OpenAPI blob endpoints"
  );
  assert.ok(
    inputs.androidShareCoordinator.includes("/v1/blobs/presign") &&
      inputs.androidShareCoordinator.includes("/v1/blobs/commit") &&
      inputs.androidEndpointValidator.includes("/v1/blobs/upload/"),
    "android ShareBlobUploadCoordinator must call OpenAPI blob endpoints"
  );
  assert.ok(
    inputs.coreSyncClient.includes("v1/blobs/presign") &&
      inputs.coreSyncClient.includes("v1/blobs/commit") &&
      inputs.coreSyncClient.includes("v1/blobs/{sha256}") &&
      inputs.coreSyncClient.includes("self.same_origin(&target)"),
    "core SyncHttpClient must call OpenAPI blob endpoints and guard Bearer header with same_origin"
  );
  assert.ok(
    inputs.windowsShareUploader.includes("v1/blobs/presign") &&
      inputs.windowsShareUploader.includes("v1/blobs/upload/") &&
      inputs.windowsShareUploader.includes("v1/blobs/commit"),
    "windows ShareBackgroundUploader must call OpenAPI blob endpoints"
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
    coreThemeTypes: readRepoFile("core/crates/typica-theme/src/types.rs"),
    coreThemePresets: readRepoFile("core/crates/typica-theme/src/presets.rs"),
    coreCommandRs: readRepoFile("core/crates/typica-keymap/src/command.rs"),
    coreKeymapTypes: readRepoFile("core/crates/typica-keymap/src/types.rs"),
    coreFfiKeymap: readRepoFile("core/crates/typica-ffi/src/keymap.rs"),
    coreSyncClient: readRepoFile("core/crates/typica-sync/src/client.rs"),
    appleBridge: readRepoFile("apple/Sources/TypicaCore/TypicaWorkspaceBridge.swift"),
    appleThemeStudio: readRepoFile("apple/Sources/TypicaSettings/ThemeStudioModel.swift"),
    appleDispatcher: readRepoFile("apple/Sources/TypicaUI/WorkspaceCommandDispatcher.swift"),
    appleEditingCommands: readRepoFile("apple/Sources/TypicaEditor/TypicaEditingCommands.swift"),
    appleAuthClient: readRepoFile("apple/Sources/TypicaAuth/TypicaAuthAPIClient.swift"),
    appleAppEnvironment: readRepoFile("apple/Sources/TypicaCore/AppEnvironment.swift"),
    appleShareCoordinator: readRepoFile("apple/Sources/TypicaShareExtension/ShareIngestionCoordinator.swift"),
    androidRepository: readRepoFile("android/app/src/main/kotlin/io/damao/typica/data/TypicaRepository.kt"),
    androidThemeStudio: readRepoFile("android/app/src/main/kotlin/io/damao/typica/settings/ThemeStudioModel.kt"),
    androidThemeCompose: readRepoFile("android/app/src/main/kotlin/io/damao/typica/ui/theme/TypicaTheme.kt"),
    androidWorkspaceState: readRepoFile("android/app/src/main/kotlin/io/damao/typica/state/TypicaWorkspaceState.kt"),
    androidImeEditor: readRepoFile("android/app/src/main/kotlin/io/damao/typica/ui/editor/TypicaMarkdownImeEditor.kt"),
    androidAuthClient: readRepoFile("android/app/src/main/kotlin/io/damao/typica/auth/TypicaAuthApiClient.kt"),
    androidEndpointValidator: readRepoFile("android/app/src/main/kotlin/io/damao/typica/share/EndpointValidator.kt"),
    androidShareCoordinator: readRepoFile("android/app/src/main/kotlin/io/damao/typica/share/ShareBlobUploadCoordinator.kt"),
    linuxThemeCss: readRepoFile("linux/crates/typica-linux-core/src/theme_css.rs"),
    linuxApp: readRepoFile("linux/crates/typica-linux-app/src/app.rs"),
    linuxAuth: readRepoFile("linux/crates/typica-linux-core/src/auth.rs"),
    linuxWorkspace: readRepoFile("linux/crates/typica-linux-core/src/workspace.rs"),
    linuxVimEditor: readRepoFile("linux/crates/typica-linux-core/src/vim_editor.rs"),
    windowsThemeMetadata: readRepoFile("windows/src/Typica.Core/Theme/ThemeSchemaMetadata.cs"),
    windowsThemeModels: readRepoFile("windows/src/Typica.Core/Theme/ThemeStudioModels.cs"),
    windowsThemeService: readRepoFile("windows/src/Typica.Core/Theme/ThemeStudioService.cs"),
    windowsThemeResourceManager: readRepoFile("windows/src/Typica.App/Theme/WinUiThemeResourceManager.cs"),
    windowsDispatcher: readRepoFile("windows/src/Typica.Core/WorkspaceCommandDispatcher.cs"),
    windowsMarkdownEditor: readRepoFile("windows/src/Typica.App/Editor/MarkdownEditorControl.cs"),
    windowsEditingCommands: readRepoFile("windows/src/Typica.Core/Editor/TypicaEditingCommands.cs"),
    windowsWorkspaceBridge: readRepoFile("windows/src/Typica.Core/TypicaWorkspaceBridge.cs"),
    windowsAuthClient: readRepoFile("windows/src/Typica.Core/Security/AuthModelsAndClient.cs"),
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
});
