use crate::command::CommandId;
use crate::keys::{KeyEvent, parse_sequence};
use crate::types::{KeyContext, KeymapError};
use serde::{Deserialize, Serialize};

fn default_version() -> u32 {
    1
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyBindingOverride {
    pub keys: String,
    pub command: CommandId,
    pub when: Option<KeyContext>,
    pub args: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DisabledBinding {
    pub keys: String,
    pub when: Option<KeyContext>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefaultPresetOverrides {
    #[serde(default)]
    pub bindings: Vec<KeyBindingOverride>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct VimPresetOverrides {
    #[serde(default)]
    pub bindings: Vec<KeyBindingOverride>,
    #[serde(default)]
    pub normal: Vec<KeyBindingOverride>,
    #[serde(default)]
    pub insert: Vec<KeyBindingOverride>,
    #[serde(default)]
    pub visual: Vec<KeyBindingOverride>,
    #[serde(default)]
    pub visual_line: Vec<KeyBindingOverride>,
    #[serde(default)]
    pub command: Vec<KeyBindingOverride>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmacsPresetOverrides {
    #[serde(default)]
    pub bindings: Vec<KeyBindingOverride>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresetOverrides {
    #[serde(default)]
    pub default: DefaultPresetOverrides,
    #[serde(default)]
    pub vim: VimPresetOverrides,
    #[serde(default)]
    pub emacs: EmacsPresetOverrides,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeymapOverrides {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_true")]
    pub ime_auto_switch: bool,
    #[serde(default)]
    pub disabled: Vec<DisabledBinding>,
    #[serde(default)]
    pub global: Vec<KeyBindingOverride>,
    #[serde(default)]
    pub presets: PresetOverrides,
}

impl Default for KeymapOverrides {
    fn default() -> Self {
        Self {
            version: 1,
            ime_auto_switch: true,
            disabled: Vec::new(),
            global: Vec::new(),
            presets: PresetOverrides::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CompiledBinding {
    pub sequence: Vec<KeyEvent>,
    pub command: CommandId,
    pub when: Option<KeyContext>,
    pub args: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledDisabled {
    pub sequence: Vec<KeyEvent>,
    pub when: Option<KeyContext>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CompiledOverrides {
    pub disabled: Vec<CompiledDisabled>,
    pub global: Vec<CompiledBinding>,
    pub default_bindings: Vec<CompiledBinding>,
    pub vim_bindings: Vec<CompiledBinding>,
    pub vim_normal: Vec<CompiledBinding>,
    pub vim_insert: Vec<CompiledBinding>,
    pub vim_visual: Vec<CompiledBinding>,
    pub vim_visual_line: Vec<CompiledBinding>,
    pub vim_command: Vec<CompiledBinding>,
    pub emacs_bindings: Vec<CompiledBinding>,
}

fn compile_list(
    entries: &[KeyBindingOverride],
    default_when: Option<KeyContext>,
) -> Result<Vec<CompiledBinding>, KeymapError> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let sequence = parse_sequence(&entry.keys)?;
        out.push(CompiledBinding {
            sequence,
            command: entry.command,
            when: entry.when.or(default_when),
            args: entry.args.clone(),
        });
    }
    Ok(out)
}

impl KeymapOverrides {
    pub fn from_json_str(json: &str) -> Result<Self, KeymapError> {
        let overrides: Self =
            serde_json::from_str(json).map_err(|e| KeymapError::InvalidJson(e.to_string()))?;
        overrides.validate()?;
        Ok(overrides)
    }

    pub fn from_remote_json_str(json: &str, locally_approved: bool) -> Result<Self, KeymapError> {
        let overrides = Self::from_json_str(json)?;
        overrides.validate_for_remote_activation(locally_approved)?;
        Ok(overrides)
    }

    pub fn all_bindings(&self) -> impl Iterator<Item = &KeyBindingOverride> {
        self.global
            .iter()
            .chain(self.presets.default.bindings.iter())
            .chain(self.presets.vim.bindings.iter())
            .chain(self.presets.vim.normal.iter())
            .chain(self.presets.vim.insert.iter())
            .chain(self.presets.vim.visual.iter())
            .chain(self.presets.vim.visual_line.iter())
            .chain(self.presets.vim.command.iter())
            .chain(self.presets.emacs.bindings.iter())
    }

    pub fn sensitive_commands(&self) -> Vec<CommandId> {
        let mut seen = Vec::new();
        for binding in self.all_bindings() {
            if binding.command.is_sensitive_for_remote_override()
                && !seen.contains(&binding.command)
            {
                seen.push(binding.command);
            }
        }
        seen
    }

    pub fn requires_local_approval(&self) -> bool {
        self.all_bindings()
            .any(|binding| binding.command.is_sensitive_for_remote_override())
    }

    pub fn validate(&self) -> Result<(), KeymapError> {
        self.compile().map(|_| ())
    }

    pub fn validate_for_remote_activation(
        &self,
        locally_approved: bool,
    ) -> Result<(), KeymapError> {
        self.validate()?;
        if !locally_approved
            && let Some(cmd) = self
                .all_bindings()
                .map(|binding| binding.command)
                .find(|cmd| cmd.is_sensitive_for_remote_override())
        {
            return Err(KeymapError::SensitiveCommandRequiresApproval(
                cmd.as_str().to_owned(),
            ));
        }
        Ok(())
    }

    pub(crate) fn compile(&self) -> Result<CompiledOverrides, KeymapError> {
        if self.version != 1 {
            return Err(KeymapError::UnsupportedVersion(self.version));
        }

        let mut disabled = Vec::with_capacity(self.disabled.len());
        for entry in &self.disabled {
            disabled.push(CompiledDisabled {
                sequence: parse_sequence(&entry.keys)?,
                when: entry.when,
            });
        }

        Ok(CompiledOverrides {
            disabled,
            global: compile_list(&self.global, None)?,
            default_bindings: compile_list(&self.presets.default.bindings, None)?,
            vim_bindings: compile_list(&self.presets.vim.bindings, None)?,
            vim_normal: compile_list(&self.presets.vim.normal, Some(KeyContext::VimNormal))?,
            vim_insert: compile_list(&self.presets.vim.insert, Some(KeyContext::VimInsert))?,
            vim_visual: compile_list(&self.presets.vim.visual, Some(KeyContext::VimVisual))?,
            vim_visual_line: compile_list(
                &self.presets.vim.visual_line,
                Some(KeyContext::VimVisualLine),
            )?,
            vim_command: compile_list(&self.presets.vim.command, Some(KeyContext::VimCommand))?,
            emacs_bindings: compile_list(&self.presets.emacs.bindings, Some(KeyContext::Emacs))?,
        })
    }
}
