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
    pending_keys: Vec<KeyEvent>,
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
            pending_keys: Vec::new(),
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
            pending_keys: Vec::new(),
        })
    }

    pub fn mode(&self) -> KeymapMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: KeymapMode) {
        if self.mode != mode {
            self.mode = mode;
            self.pending_keys.clear();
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
        self.pending_keys.clear();
        Ok(())
    }

    pub fn set_overrides_json(&mut self, json: &str) -> Result<(), KeymapError> {
        let overrides = KeymapOverrides::from_json_str(json)?;
        self.set_overrides(overrides)
    }

    pub fn set_remote_overrides(
        &mut self,
        overrides: KeymapOverrides,
        locally_approved: bool,
    ) -> Result<(), KeymapError> {
        overrides.validate_for_remote_activation(locally_approved)?;
        self.set_overrides(overrides)
    }

    pub fn set_remote_overrides_json(
        &mut self,
        json: &str,
        locally_approved: bool,
    ) -> Result<(), KeymapError> {
        let overrides = KeymapOverrides::from_remote_json_str(json, locally_approved)?;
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

    fn longest_disabled_prefix(&self, seq: &[KeyEvent]) -> Option<usize> {
        (1..=seq.len())
            .rev()
            .find(|&len| self.is_disabled(&seq[..len]))
    }

    fn match_override(&self, seq: &[KeyEvent]) -> (Option<CompiledBinding>, bool) {
        let mut exact_match: Option<CompiledBinding> = None;
        let mut has_prefix_match = false;
        for layer in self.candidate_override_layers() {
            for binding in layer {
                if !self.context_matches(binding.when) {
                    continue;
                }
                if binding.sequence == seq {
                    if exact_match.is_none() {
                        exact_match = Some(binding.clone());
                    }
                } else if binding.sequence.len() > seq.len() && binding.sequence.starts_with(seq) {
                    has_prefix_match = true;
                }
            }
        }
        (exact_match, has_prefix_match)
    }

    fn match_disabled(&self, seq: &[KeyEvent]) -> (bool, bool) {
        let mut exact = false;
        let mut has_prefix = false;
        for disabled in &self.compiled.disabled {
            if !self.context_matches(disabled.when) {
                continue;
            }
            if disabled.sequence == seq {
                exact = true;
            } else if disabled.sequence.len() > seq.len() && disabled.sequence.starts_with(seq) {
                has_prefix = true;
            }
        }
        (exact, has_prefix)
    }

    fn is_vim_or_emacs_idle(&self) -> bool {
        match self.mode {
            KeymapMode::Default => true,
            KeymapMode::Vim => self.vim_engine.pending_display().is_empty(),
            KeymapMode::Emacs => {
                matches!(self.emacs_engine.prefix(), crate::emacs::EmacsPrefix::Idle)
            }
        }
    }

    fn pending_hint(&self) -> String {
        self.pending_keys
            .iter()
            .map(|k| k.to_string())
            .collect::<Vec<_>>()
            .join(" ")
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
            | CommandId::VimOpenLineAbove
            | CommandId::VimChangeMotion
            | CommandId::VimChangeLine
            | CommandId::VimChangeToLineEnd => Some(VimMode::Insert),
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

    fn dispatch_underlying_with_fallback(&mut self, ev: KeyEvent) -> KeyDispatchResult {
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

    fn replay_events(
        &mut self,
        events: &[KeyEvent],
        emit_final_pending: bool,
        out: &mut Vec<KeyDispatchResult>,
    ) {
        for (idx, &ev) in events.iter().enumerate() {
            let is_last = idx + 1 == events.len();
            self.process_event_into(ev, emit_final_pending && is_last, out);
        }
    }

    fn process_event_into(
        &mut self,
        ev: KeyEvent,
        emit_pending: bool,
        out: &mut Vec<KeyDispatchResult>,
    ) {
        let mut candidate_seq = self.pending_keys.clone();
        candidate_seq.push(ev);

        let check_sequences = self.is_vim_or_emacs_idle() || !self.pending_keys.is_empty();
        let (exact_override, has_override_prefix) = if check_sequences {
            self.match_override(&candidate_seq)
        } else {
            (None, false)
        };
        let (exact_disabled, has_disabled_prefix) = if check_sequences {
            self.match_disabled(&candidate_seq)
        } else {
            (false, false)
        };

        if has_override_prefix && exact_override.is_none() {
            self.pending_keys.push(ev);
            if emit_pending {
                out.push(KeyDispatchResult::pending(self.pending_hint()).with_event(ev));
            }
            return;
        }

        if let Some(binding) = exact_override {
            self.pending_keys.clear();
            let ime = self.sync_vim_state_for_override(binding.command);
            let mut inv = CommandInvocation::simple(binding.command);
            inv.args = binding.args;
            out.push(KeyDispatchResult::command_with_ime(inv, ime).with_event(ev));
            return;
        }

        if has_disabled_prefix && !exact_disabled {
            self.pending_keys.push(ev);
            if emit_pending {
                out.push(KeyDispatchResult::pending(self.pending_hint()).with_event(ev));
            }
            return;
        }

        if exact_disabled {
            self.pending_keys.clear();
            out.push(KeyDispatchResult::pass_through().with_event(ev));
            return;
        }

        if !self.pending_keys.is_empty() {
            if let Some(disabled_len) = self.longest_disabled_prefix(&self.pending_keys) {
                let drained: Vec<KeyEvent> = self.pending_keys.drain(..disabled_len).collect();
                let last_ev = *drained.last().expect("non-empty disabled prefix");
                out.push(KeyDispatchResult::pass_through().with_event(last_ev));
                let mut tail = std::mem::take(&mut self.pending_keys);
                tail.push(ev);
                self.replay_events(&tail, emit_pending, out);
                return;
            }

            let first = self.pending_keys.remove(0);
            let mut tail = std::mem::take(&mut self.pending_keys);
            tail.push(ev);
            if self.is_disabled(&[first]) {
                out.push(KeyDispatchResult::pass_through().with_event(first));
            } else {
                out.push(
                    self.dispatch_underlying_with_fallback(first)
                        .with_event(first),
                );
            }
            self.replay_events(&tail, emit_pending, out);
            return;
        }

        if self.mode == KeymapMode::Emacs {
            let emacs_prefix = match self.emacs_engine.prefix() {
                crate::emacs::EmacsPrefix::CtrlX => Some(KeyEvent::ctrl('x')),
                crate::emacs::EmacsPrefix::CtrlC => Some(KeyEvent::ctrl('c')),
                _ => None,
            };
            if let Some(prefix_ev) = emacs_prefix
                && self.is_disabled(&[prefix_ev, ev])
            {
                self.emacs_engine.reset();
                out.push(KeyDispatchResult::pass_through().with_event(ev));
                return;
            }
        }

        out.push(self.dispatch_underlying_with_fallback(ev).with_event(ev));
    }

    pub fn process_key(&mut self, event: KeyEvent) -> Vec<KeyDispatchResult> {
        let ev = event.normalized();
        let mut out = Vec::new();
        self.process_event_into(ev, true, &mut out);
        out
    }
}
