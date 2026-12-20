use std::cmp::Ordering;
use typica_keymap::{
    CommandDescriptor, CommandId, CommandInvocation, CommandRegistry, KeyBindingOverride, KeyCode,
    KeyContext, KeyEvent, KeyResolution, KeymapEngine, KeymapMode, KeymapOverrides, Modifiers,
    RegisterContentKind, RegisterEntry, VimMode, parse_sequence,
};

use crate::error::LinuxCoreError;
use crate::ime::{ImeAction, ImeCoordinator, ImeKeyGuard};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl From<KeyModifiers> for Modifiers {
    fn from(m: KeyModifiers) -> Self {
        Self {
            ctrl: m.ctrl,
            alt: m.alt,
            shift: m.shift,
            meta: m.meta,
        }
    }
}

pub fn translate_gdk_keyval(keyval: u32, modifiers: KeyModifiers) -> Option<KeyEvent> {
    let code = match keyval {
        0xff1b => KeyCode::Escape,
        0xff0d | 0xff8d => KeyCode::Enter,
        0xff09 | 0xfe20 => KeyCode::Tab,
        0xff08 => KeyCode::Backspace,
        0xffff => KeyCode::Delete,
        0x0020 => KeyCode::Space,
        0xff50 => KeyCode::Home,
        0xff51 => KeyCode::Left,
        0xff52 => KeyCode::Up,
        0xff53 => KeyCode::Right,
        0xff54 => KeyCode::Down,
        0xff55 => KeyCode::PageUp,
        0xff56 => KeyCode::PageDown,
        0xff57 => KeyCode::End,
        0xffbe..=0xffd5 => KeyCode::F((keyval - 0xffbe + 1) as u8),
        0x0021..=0x007e => {
            let ch = char::from_u32(keyval)?;
            KeyCode::Char(ch)
        }
        0x0100_0000..=0x0110_ffff => {
            let ch = char::from_u32(keyval - 0x0100_0000)?;
            KeyCode::Char(ch)
        }
        _ => return None,
    };
    Some(KeyEvent::new(code, modifiers.into()))
}

pub fn resolve_tab_navigation_shortcut(keyval: u32, modifiers: KeyModifiers) -> Option<CommandId> {
    if !modifiers.ctrl || modifiers.alt || modifiers.meta {
        return None;
    }
    let event = translate_gdk_keyval(keyval, modifiers)?;
    if event.code != KeyCode::Tab {
        return None;
    }
    if keyval == 0xfe20 || event.modifiers.shift {
        Some(CommandId::NavPrevTab)
    } else {
        Some(CommandId::NavNextTab)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandMatch {
    pub descriptor: &'static CommandDescriptor,
    pub score: i32,
}

pub fn rank_commands(query: &str) -> Vec<CommandMatch> {
    rank_commands_from(CommandRegistry::global().all(), query)
}

pub fn lookup_command(canonical_id: &str) -> Option<&'static CommandDescriptor> {
    let trimmed = canonical_id.trim();
    CommandRegistry::global()
        .all()
        .iter()
        .find(|d| d.canonical_id == trimmed)
}

pub fn rank_commands_from(
    commands: &'static [CommandDescriptor],
    query: &str,
) -> Vec<CommandMatch> {
    let trimmed = query.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return commands
            .iter()
            .map(|descriptor| CommandMatch {
                descriptor,
                score: 0,
            })
            .collect();
    }

    let mut matches: Vec<CommandMatch> = commands
        .iter()
        .filter_map(|descriptor| {
            score_command(descriptor, &trimmed).map(|score| CommandMatch { descriptor, score })
        })
        .collect();

    matches.sort_by(|lhs, rhs| {
        rhs.score
            .cmp(&lhs.score)
            .then_with(|| lhs.descriptor.title.len().cmp(&rhs.descriptor.title.len()))
            .then_with(|| lhs.descriptor.canonical_id.cmp(rhs.descriptor.canonical_id))
    });
    matches
}

fn score_command(desc: &CommandDescriptor, query: &str) -> Option<i32> {
    let title = desc.title.to_ascii_lowercase();
    let id = desc.canonical_id.to_ascii_lowercase();
    let category = format!("{:?}", desc.category).to_ascii_lowercase();

    if id == query || title == query {
        return Some(1000);
    }
    if title.starts_with(query) {
        return Some(850);
    }
    if id.starts_with(query) {
        return Some(800);
    }
    if title.contains(query) {
        return Some(650);
    }
    if id.contains(query) {
        return Some(600);
    }
    if category.contains(query) {
        return Some(450);
    }

    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.len() > 1 {
        let combined = format!("{title} {id} {category}");
        if tokens.iter().all(|t| combined.contains(t)) {
            return Some(550);
        }
    }

    let compact: String = query.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(sub) = subsequence_score(&compact, &title) {
        return Some(300 + sub);
    }
    if let Some(sub) = subsequence_score(&compact, &id) {
        return Some(250 + sub);
    }
    None
}

fn subsequence_score(needle: &str, haystack: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let needle_chars: Vec<char> = needle.chars().collect();
    let mut needle_idx = 0usize;
    let mut last_idx: Option<usize> = None;
    let mut gap_penalty = 0i32;

    for (idx, ch) in haystack.chars().enumerate() {
        if ch == needle_chars[needle_idx] {
            if let Some(prev) = last_idx
                && idx > prev + 1
            {
                gap_penalty += (idx - prev - 1) as i32;
            }
            last_idx = Some(idx);
            needle_idx += 1;
            if needle_idx == needle_chars.len() {
                return Some(10.max(120 - gap_penalty));
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub enum OverrideSequenceResolution {
    None,
    PrefixPending,
    Disabled,
    Command(CommandInvocation),
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyDispatchOutcome {
    pub commands: Vec<CommandInvocation>,
    pub consumed: bool,
    pub forward_to_ime: bool,
    pub pending_hint: Option<String>,
    pub ime_actions: Vec<ImeAction>,
    pub vim_mode: VimMode,
    pub command_buffer: String,
}

pub type LinuxKeymapController = KeyController;

pub fn parse_keymap_mode_str(raw: &str) -> Result<KeymapMode, LinuxCoreError> {
    match raw.trim() {
        "default" => Ok(KeymapMode::Default),
        "vim" => Ok(KeymapMode::Vim),
        "emacs" => Ok(KeymapMode::Emacs),
        other => Err(LinuxCoreError::InvalidInput(format!(
            "unsupported keymap mode '{other}'"
        ))),
    }
}

pub fn keymap_mode_as_str(mode: KeymapMode) -> &'static str {
    match mode {
        KeymapMode::Default => "default",
        KeymapMode::Vim => "vim",
        KeymapMode::Emacs => "emacs",
    }
}

pub fn validate_keymap_overrides_json(json: &str) -> Result<KeymapOverrides, LinuxCoreError> {
    let overrides = KeymapOverrides::from_json_str(json)?;
    overrides.validate()?;
    Ok(overrides)
}

pub fn validate_remote_keymap_overrides_json(
    json: &str,
    locally_approved: bool,
) -> Result<KeymapOverrides, LinuxCoreError> {
    let overrides = KeymapOverrides::from_remote_json_str(json, locally_approved)?;
    Ok(overrides)
}

pub fn list_sensitive_remote_keymap_commands(json: &str) -> Result<Vec<String>, LinuxCoreError> {
    let overrides = KeymapOverrides::from_json_str(json)?;
    Ok(overrides
        .sensitive_commands()
        .into_iter()
        .map(|cmd| cmd.as_str().to_owned())
        .collect())
}

pub fn default_keymap_overrides_pretty_json() -> String {
    serde_json::to_string_pretty(&KeymapOverrides::default())
        .unwrap_or_else(|_| "{\n  \"version\": 1,\n  \"imeAutoSwitch\": true,\n  \"disabled\": [],\n  \"global\": [],\n  \"presets\": {}\n}".to_string())
}

pub struct KeyController {
    engine: KeymapEngine,
    ime: ImeCoordinator,
}

impl KeyController {
    pub fn new(mode: KeymapMode, ime: ImeCoordinator) -> Self {
        Self {
            engine: KeymapEngine::new(mode),
            ime,
        }
    }

    pub fn mode(&self) -> KeymapMode {
        self.engine.mode()
    }

    pub fn set_mode(&mut self, mode: KeymapMode) {
        self.engine.set_mode(mode);
        if mode != KeymapMode::Vim {
            self.ime.reset();
        }
    }

    pub fn overrides(&self) -> &KeymapOverrides {
        self.engine.overrides()
    }

    pub fn set_overrides_json(&mut self, json: &str) -> Result<(), LinuxCoreError> {
        self.engine.set_overrides_json(json)?;
        Ok(())
    }

    pub fn set_remote_overrides_json(
        &mut self,
        json: &str,
        locally_approved: bool,
    ) -> Result<(), LinuxCoreError> {
        self.engine
            .set_remote_overrides_json(json, locally_approved)?;
        Ok(())
    }

    pub fn reset_overrides(&mut self) -> Result<(), LinuxCoreError> {
        self.engine.set_overrides(KeymapOverrides::default())?;
        Ok(())
    }

    pub fn apply_synced_config(
        &mut self,
        mode: KeymapMode,
        overrides_json: Option<&str>,
    ) -> Result<(), LinuxCoreError> {
        self.apply_synced_config_with_approval(mode, overrides_json, false)
    }

    pub fn apply_synced_config_with_approval(
        &mut self,
        mode: KeymapMode,
        overrides_json: Option<&str>,
        locally_approved: bool,
    ) -> Result<(), LinuxCoreError> {
        self.set_mode(mode);
        match overrides_json.map(str::trim).filter(|s| !s.is_empty()) {
            Some(json) => self.set_remote_overrides_json(json, locally_approved)?,
            None => self.reset_overrides()?,
        }
        Ok(())
    }

    pub fn vim_mode(&self) -> VimMode {
        self.engine.vim().mode()
    }

    pub fn command_buffer(&self) -> &str {
        self.engine.vim().command_buffer()
    }

    pub fn vim_register(&self, name: char) -> Option<&RegisterEntry> {
        self.engine.vim().register(name)
    }

    pub fn set_vim_register(&mut self, name: char, entry: RegisterEntry) {
        self.engine.vim_mut().set_register(name, entry);
    }

    pub fn store_vim_yank(
        &mut self,
        register: Option<char>,
        content: String,
        kind: RegisterContentKind,
    ) {
        self.engine.vim_mut().store_yank(register, content, kind);
    }

    pub fn ime(&self) -> &ImeCoordinator {
        &self.ime
    }

    pub fn ime_mut(&mut self) -> &mut ImeCoordinator {
        &mut self.ime
    }

    fn active_contexts(&self, editor_focused: bool) -> Vec<KeyContext> {
        match (self.mode(), editor_focused) {
            (KeymapMode::Default, true) => vec![KeyContext::Editor, KeyContext::Global],
            (KeymapMode::Default, false) => vec![KeyContext::Global],
            (KeymapMode::Vim, true) => {
                let vim_ctx = match self.vim_mode() {
                    VimMode::Normal => KeyContext::VimNormal,
                    VimMode::Insert => KeyContext::VimInsert,
                    VimMode::Visual => KeyContext::VimVisual,
                    VimMode::VisualLine => KeyContext::VimVisualLine,
                    VimMode::Command => KeyContext::VimCommand,
                };
                vec![vim_ctx, KeyContext::Editor, KeyContext::Global]
            }
            (KeymapMode::Vim, false) => vec![KeyContext::Global],
            (KeymapMode::Emacs, true) => {
                vec![KeyContext::Emacs, KeyContext::Editor, KeyContext::Global]
            }
            (KeymapMode::Emacs, false) => vec![KeyContext::Emacs, KeyContext::Global],
        }
    }

    pub fn is_sequence_disabled(&self, seq: &[KeyEvent], editor_focused: bool) -> bool {
        let norm_seq: Vec<KeyEvent> = seq.iter().map(|ev| ev.normalized()).collect();
        if norm_seq.is_empty() {
            return false;
        }
        let contexts = self.active_contexts(editor_focused);
        self.overrides().disabled.iter().any(|entry| {
            entry.when.is_none_or(|ctx| contexts.contains(&ctx))
                && parse_sequence(&entry.keys).is_ok_and(|parsed| parsed == norm_seq)
        })
    }

    pub fn resolve_override_sequence(
        &self,
        seq: &[KeyEvent],
        editor_focused: bool,
    ) -> OverrideSequenceResolution {
        let norm_seq: Vec<KeyEvent> = seq.iter().map(|ev| ev.normalized()).collect();
        if norm_seq.is_empty() {
            return OverrideSequenceResolution::None;
        }
        let contexts = self.active_contexts(editor_focused);
        let overrides = self.overrides();
        let layers: Vec<(&[KeyBindingOverride], Option<KeyContext>)> = match self.mode() {
            KeymapMode::Default => vec![
                (overrides.presets.default.bindings.as_slice(), None),
                (overrides.global.as_slice(), None),
            ],
            KeymapMode::Vim => {
                let mut layers = Vec::new();
                if editor_focused {
                    let (mode_slice, mode_ctx) = match self.vim_mode() {
                        VimMode::Normal => (
                            overrides.presets.vim.normal.as_slice(),
                            KeyContext::VimNormal,
                        ),
                        VimMode::Insert => (
                            overrides.presets.vim.insert.as_slice(),
                            KeyContext::VimInsert,
                        ),
                        VimMode::Visual => (
                            overrides.presets.vim.visual.as_slice(),
                            KeyContext::VimVisual,
                        ),
                        VimMode::VisualLine => (
                            overrides.presets.vim.visual_line.as_slice(),
                            KeyContext::VimVisualLine,
                        ),
                        VimMode::Command => (
                            overrides.presets.vim.command.as_slice(),
                            KeyContext::VimCommand,
                        ),
                    };
                    layers.push((mode_slice, Some(mode_ctx)));
                }
                layers.push((overrides.presets.vim.bindings.as_slice(), None));
                layers.push((overrides.global.as_slice(), None));
                layers
            }
            KeymapMode::Emacs => vec![
                (
                    overrides.presets.emacs.bindings.as_slice(),
                    Some(KeyContext::Emacs),
                ),
                (overrides.global.as_slice(), None),
            ],
        };

        let mut exact_match: Option<CommandInvocation> = None;
        let mut has_prefix_match = false;
        for (entries, default_when) in layers {
            for binding in entries {
                let when = binding.when.or(default_when);
                if !when.is_none_or(|ctx| contexts.contains(&ctx)) {
                    continue;
                }
                let Ok(parsed) = parse_sequence(&binding.keys) else {
                    continue;
                };
                if parsed == norm_seq {
                    if exact_match.is_none() {
                        let mut inv = CommandInvocation::simple(binding.command);
                        inv.args = binding.args.clone();
                        exact_match = Some(inv);
                    }
                } else if parsed.len() > norm_seq.len() && parsed.starts_with(&norm_seq) {
                    has_prefix_match = true;
                }
            }
        }
        if has_prefix_match && exact_match.is_none() {
            return OverrideSequenceResolution::PrefixPending;
        }
        if let Some(inv) = exact_match {
            return OverrideSequenceResolution::Command(inv);
        }
        if self.is_sequence_disabled(&norm_seq, editor_focused) {
            return OverrideSequenceResolution::Disabled;
        }
        OverrideSequenceResolution::None
    }

    pub fn handle_gdk_key(&mut self, keyval: u32, modifiers: KeyModifiers) -> KeyDispatchOutcome {
        let Some(event) = translate_gdk_keyval(keyval, modifiers) else {
            return KeyDispatchOutcome {
                commands: Vec::new(),
                consumed: false,
                forward_to_ime: false,
                pending_hint: None,
                ime_actions: Vec::new(),
                vim_mode: self.vim_mode(),
                command_buffer: self.command_buffer().to_string(),
            };
        };
        self.handle_key(event)
    }

    pub fn handle_key(&mut self, event: KeyEvent) -> KeyDispatchOutcome {
        if self.engine.mode() == KeymapMode::Vim {
            match self.ime.guard_key(event, self.engine.vim().mode()) {
                ImeKeyGuard::ForwardToIm => {
                    return KeyDispatchOutcome {
                        commands: Vec::new(),
                        consumed: false,
                        forward_to_ime: true,
                        pending_hint: None,
                        ime_actions: Vec::new(),
                        vim_mode: self.vim_mode(),
                        command_buffer: self.command_buffer().to_string(),
                    };
                }
                ImeKeyGuard::DeferLeaveInsert(actions) => {
                    return KeyDispatchOutcome {
                        commands: Vec::new(),
                        consumed: true,
                        forward_to_ime: true,
                        pending_hint: None,
                        ime_actions: actions,
                        vim_mode: self.vim_mode(),
                        command_buffer: self.command_buffer().to_string(),
                    };
                }
                ImeKeyGuard::PassToKeymap => {}
            }
        } else if self.ime.has_active_preedit()
            && !event.modifiers.ctrl
            && !event.modifiers.alt
            && !event.modifiers.meta
        {
            return KeyDispatchOutcome {
                commands: Vec::new(),
                consumed: false,
                forward_to_ime: true,
                pending_hint: None,
                ime_actions: Vec::new(),
                vim_mode: self.vim_mode(),
                command_buffer: self.command_buffer().to_string(),
            };
        }

        self.dispatch_to_keymap(event)
    }

    pub fn on_ime_commit(&mut self, text: &str) -> KeyDispatchOutcome {
        let actions = self.ime.on_commit(text);
        self.apply_post_ime_actions(actions)
    }

    pub fn on_ime_preedit_end(&mut self) -> KeyDispatchOutcome {
        let actions = self.ime.on_preedit_end();
        self.apply_post_ime_actions(actions)
    }

    fn apply_post_ime_actions(&mut self, actions: Vec<ImeAction>) -> KeyDispatchOutcome {
        let mut commands = Vec::new();
        let should_exit_insert = actions
            .iter()
            .any(|a| matches!(a, ImeAction::ExitVimInsertToNormal));
        let mut ime_actions = actions;

        if should_exit_insert
            && self.engine.mode() == KeymapMode::Vim
            && self.engine.vim().mode() == VimMode::Insert
        {
            let outcome = self.dispatch_to_keymap(KeyEvent::new(KeyCode::Escape, Modifiers::NONE));
            commands.extend(outcome.commands);
            for act in outcome.ime_actions {
                if !ime_actions.contains(&act) {
                    ime_actions.push(act);
                }
            }
        }

        KeyDispatchOutcome {
            commands,
            consumed: false,
            forward_to_ime: false,
            pending_hint: None,
            ime_actions,
            vim_mode: self.vim_mode(),
            command_buffer: self.command_buffer().to_string(),
        }
    }

    fn dispatch_to_keymap(&mut self, event: KeyEvent) -> KeyDispatchOutcome {
        let results = self.engine.process_key(event);
        let mut commands = Vec::new();
        let mut consumed = false;
        let mut pending_hint = None;
        let mut ime_actions = Vec::new();

        for res in results {
            if let Some(sig) = res.ime_signal {
                ime_actions.extend(self.ime.handle_ime_signal(sig));
            }
            match res.resolution {
                KeyResolution::Command(inv) => {
                    consumed = true;
                    commands.push(inv);
                }
                KeyResolution::Pending { hint } => {
                    consumed = true;
                    pending_hint = Some(hint);
                }
                KeyResolution::Consumed => {
                    consumed = true;
                }
                KeyResolution::PassThrough => {}
            }
        }

        let _ = Ordering::Equal;
        KeyDispatchOutcome {
            commands,
            consumed,
            forward_to_ime: false,
            pending_hint,
            ime_actions,
            vim_mode: self.vim_mode(),
            command_buffer: self.command_buffer().to_string(),
        }
    }
}
