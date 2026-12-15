use crate::command::CommandId;
use crate::default_keymap::DefaultEngine;
use crate::emacs::EmacsEngine;
use crate::keys::KeyEvent;
use crate::overrides::{CompiledBinding, CompiledOverrides, KeymapOverrides};
use crate::types::{
    CommandInvocation, ImeSignal, KeyContext, KeyDispatchResult, KeyResolution, KeymapError,
    KeymapMode, VimMode,
};
use crate::vim::VimEngine;

#[derive(Debug, Clone)]
pub struct KeymapEngine {
    mode: KeymapMode,
    overrides: KeymapOverrides,
    compiled: CompiledOverrides,
    default_engine: DefaultEngine,
    vim_engine: VimEngine,
    emacs_engine: EmacsEngine,
    pending_override_keys: Vec<KeyEvent>,
}

impl KeymapEngine {
    pub fn new(mode: KeymapMode) -> Self {
        let overrides = KeymapOverrides::default();
        let compiled = overrides
            .compile()
            .expect("default overrides always compile");
        Self {
            mode,
            overrides,
            compiled,
            default_engine: DefaultEngine::new(),
            vim_engine: VimEngine::new(true),
            emacs_engine: EmacsEngine::new(),
            pending_override_keys: Vec::new(),
        }
    }

    pub fn with_overrides(
        mode: KeymapMode,
        overrides: KeymapOverrides,
    ) -> Result<Self, KeymapError> {
        let compiled = overrides.compile()?;
        let ime_auto = overrides.ime_auto_switch;
        Ok(Self {
            mode,
            overrides,
            compiled,
            default_engine: DefaultEngine::new(),
            vim_engine: VimEngine::new(ime_auto),
            emacs_engine: EmacsEngine::new(),
            pending_override_keys: Vec::new(),
        })
    }

    pub fn mode(&self) -> KeymapMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: KeymapMode) {
        if self.mode != mode {
            self.mode = mode;
            self.pending_override_keys.clear();
            self.vim_engine.reset();
            self.emacs_engine.reset();
        }
    }

    pub fn overrides(&self) -> &KeymapOverrides {
        &self.overrides
    }

    pub fn set_overrides(&mut self, overrides: KeymapOverrides) -> Result<(), KeymapError> {
        let compiled = overrides.compile()?;
        self.vim_engine
            .set_ime_auto_switch(overrides.ime_auto_switch);
        self.overrides = overrides;
        self.compiled = compiled;
        self.pending_override_keys.clear();
        Ok(())
    }

    pub fn set_overrides_json(&mut self, json: &str) -> Result<(), KeymapError> {
        let overrides = KeymapOverrides::from_json_str(json)?;
        self.set_overrides(overrides)
    }

    pub fn vim(&self) -> &VimEngine {
        &self.vim_engine
    }

    pub fn vim_mut(&mut self) -> &mut VimEngine {
        &mut self.vim_engine
    }

    pub fn emacs(&self) -> &EmacsEngine {
        &self.emacs_engine
    }

    pub fn emacs_mut(&mut self) -> &mut EmacsEngine {
        &mut self.emacs_engine
    }

    fn active_contexts(&self) -> Vec<KeyContext> {
        match self.mode {
            KeymapMode::Default => vec![KeyContext::Editor, KeyContext::Global],
            KeymapMode::Vim => {
                let vim_ctx = match self.vim_engine.mode() {
                    VimMode::Normal => KeyContext::VimNormal,
                    VimMode::Insert => KeyContext::VimInsert,
                    VimMode::Visual => KeyContext::VimVisual,
                    VimMode::VisualLine => KeyContext::VimVisualLine,
                    VimMode::Command => KeyContext::VimCommand,
                };
                vec![vim_ctx, KeyContext::Editor, KeyContext::Global]
            }
            KeymapMode::Emacs => vec![KeyContext::Emacs, KeyContext::Editor, KeyContext::Global],
        }
    }

    fn context_matches(&self, when: Option<KeyContext>) -> bool {
        match when {
            None => true,
            Some(ctx) => self.active_contexts().contains(&ctx),
        }
    }

    fn candidate_override_layers(&self) -> Vec<&[CompiledBinding]> {
        match self.mode {
            KeymapMode::Default => vec![
                self.compiled.default_bindings.as_slice(),
                self.compiled.global.as_slice(),
            ],
            KeymapMode::Vim => {
                let mode_layer = match self.vim_engine.mode() {
                    VimMode::Normal => self.compiled.vim_normal.as_slice(),
                    VimMode::Insert => self.compiled.vim_insert.as_slice(),
                    VimMode::Visual => self.compiled.vim_visual.as_slice(),
                    VimMode::VisualLine => self.compiled.vim_visual_line.as_slice(),
                    VimMode::Command => self.compiled.vim_command.as_slice(),
                };
                vec![
                    mode_layer,
                    self.compiled.vim_bindings.as_slice(),
                    self.compiled.global.as_slice(),
                ]
            }
            KeymapMode::Emacs => vec![
                self.compiled.emacs_bindings.as_slice(),
                self.compiled.global.as_slice(),
            ],
        }
    }

    fn is_disabled(&self, seq: &[KeyEvent]) -> bool {
        self.compiled
            .disabled
            .iter()
            .any(|d| d.sequence == seq && self.context_matches(d.when))
    }

    fn sync_vim_state_for_override(&mut self, command: CommandId) -> Option<ImeSignal> {
        if self.mode != KeymapMode::Vim {
            return None;
        }
        let prev = self.vim_engine.mode();
        let next = match command {
            CommandId::VimEnterNormal => Some(VimMode::Normal),
            CommandId::VimEnterInsert
            | CommandId::VimEnterInsertAfter
            | CommandId::VimEnterInsertLineStart
            | CommandId::VimEnterInsertLineEnd
            | CommandId::VimOpenLineBelow
            | CommandId::VimOpenLineAbove => Some(VimMode::Insert),
            CommandId::VimEnterVisual => Some(VimMode::Visual),
            CommandId::VimEnterVisualLine => Some(VimMode::VisualLine),
            CommandId::VimEnterCommand => Some(VimMode::Command),
            _ => None,
        };

        if let Some(target_mode) = next {
            self.vim_engine.set_mode_internal(target_mode);
            if target_mode == VimMode::Insert && prev != VimMode::Insert {
                if self.overrides.ime_auto_switch {
                    return Some(ImeSignal::RestoreSavedInputSource);
                }
            } else if target_mode == VimMode::Normal
                && prev == VimMode::Insert
                && self.overrides.ime_auto_switch
            {
                return Some(ImeSignal::SwitchToAsciiAndSave);
            }
        }
        None
    }

    fn dispatch_underlying(&mut self, ev: KeyEvent) -> KeyDispatchResult {
        match self.mode {
            KeymapMode::Default => self.default_engine.handle_key(ev),
            KeymapMode::Vim => self.vim_engine.handle_key(ev),
            KeymapMode::Emacs => self.emacs_engine.handle_key(ev),
        }
    }

    pub fn process_key(&mut self, event: KeyEvent) -> KeyDispatchResult {
        let ev = event.normalized();
        let mut candidate_seq = self.pending_override_keys.clone();
        candidate_seq.push(ev);

        let mut exact_match: Option<CompiledBinding> = None;
        let mut has_prefix_match = false;

        let vim_or_emacs_idle = match self.mode {
            KeymapMode::Default => true,
            KeymapMode::Vim => self.vim_engine.pending_display().is_empty(),
            KeymapMode::Emacs => {
                matches!(self.emacs_engine.prefix(), crate::emacs::EmacsPrefix::Idle)
            }
        };

        if vim_or_emacs_idle || !self.pending_override_keys.is_empty() {
            for layer in self.candidate_override_layers() {
                for binding in layer {
                    if !self.context_matches(binding.when) {
                        continue;
                    }
                    if binding.sequence == candidate_seq {
                        if exact_match.is_none() {
                            exact_match = Some(binding.clone());
                        }
                    } else if binding.sequence.starts_with(&candidate_seq) {
                        has_prefix_match = true;
                    }
                }
            }
        }

        if has_prefix_match && exact_match.is_none() {
            self.pending_override_keys.push(ev);
            let hint = self
                .pending_override_keys
                .iter()
                .map(|k| k.to_string())
                .collect::<Vec<_>>()
                .join(" ");
            return KeyDispatchResult::pending(hint);
        }

        if let Some(binding) = exact_match {
            self.pending_override_keys.clear();
            let ime = self.sync_vim_state_for_override(binding.command);
            let mut inv = CommandInvocation::simple(binding.command);
            inv.args = binding.args;
            return KeyDispatchResult::command_with_ime(inv, ime);
        }

        if !self.pending_override_keys.is_empty() {
            let buffered = std::mem::take(&mut self.pending_override_keys);
            for prev in buffered {
                let _ = self.dispatch_underlying(prev);
            }
        }

        if self.is_disabled(&[ev]) {
            return KeyDispatchResult::pass_through();
        }

        let res = self.dispatch_underlying(ev);
        if matches!(res.resolution, KeyResolution::PassThrough)
            && self.mode != KeymapMode::Default
            && ev.modifiers.meta
            && !ev.modifiers.ctrl
            && !ev.modifiers.alt
        {
            return self.default_engine.handle_key(ev);
        }
        res
    }
}
