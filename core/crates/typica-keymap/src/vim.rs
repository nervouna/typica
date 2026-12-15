use crate::command::CommandId;
use crate::keys::{KeyCode, KeyEvent};
use crate::types::{
    CommandInvocation, CommandTarget, ImeSignal, KeyDispatchResult, RegisterContentKind,
    RegisterEntry, TextObjectKind, TextObjectScope, VimMode, VimMotion, VimOperator, VimTextObject,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FindDirection {
    Forward,
    Backward,
    TillForward,
    TillBackward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingPrefix {
    G,
    RegisterQuote,
    TextObject(TextObjectScope),
    FindChar(FindDirection),
    ReplaceChar,
}

#[derive(Debug, Clone)]
pub struct VimEngine {
    mode: VimMode,
    count: Option<u32>,
    operator: Option<VimOperator>,
    operator_count: Option<u32>,
    pending_register: Option<char>,
    pending_prefix: Option<PendingPrefix>,
    command_buffer: String,
    registers: BTreeMap<char, RegisterEntry>,
    ime_auto_switch: bool,
}

impl Default for VimEngine {
    fn default() -> Self {
        Self::new(true)
    }
}

impl VimEngine {
    pub fn new(ime_auto_switch: bool) -> Self {
        Self {
            mode: VimMode::Normal,
            count: None,
            operator: None,
            operator_count: None,
            pending_register: None,
            pending_prefix: None,
            command_buffer: String::new(),
            registers: BTreeMap::new(),
            ime_auto_switch,
        }
    }

    pub fn mode(&self) -> VimMode {
        self.mode
    }

    pub fn command_buffer(&self) -> &str {
        &self.command_buffer
    }

    pub fn ime_auto_switch(&self) -> bool {
        self.ime_auto_switch
    }

    pub fn set_ime_auto_switch(&mut self, enabled: bool) {
        self.ime_auto_switch = enabled;
    }

    pub fn register(&self, name: char) -> Option<&RegisterEntry> {
        self.registers.get(&name)
    }

    pub fn set_register(&mut self, name: char, entry: RegisterEntry) {
        self.registers.insert('"', entry.clone());
        self.registers.insert(name, entry);
    }

    pub fn store_yank(
        &mut self,
        register: Option<char>,
        content: String,
        kind: RegisterContentKind,
    ) {
        let entry = RegisterEntry { content, kind };
        self.registers.insert('"', entry.clone());
        self.registers.insert('0', entry.clone());
        if let Some(reg) = register {
            self.registers.insert(reg, entry);
        }
    }

    pub fn reset(&mut self) {
        self.mode = VimMode::Normal;
        self.clear_pending();
        self.command_buffer.clear();
    }

    pub(crate) fn set_mode_internal(&mut self, mode: VimMode) {
        self.mode = mode;
        self.clear_pending();
        if mode != VimMode::Command {
            self.command_buffer.clear();
        }
    }

    pub fn pending_display(&self) -> String {
        let mut out = String::new();
        if let Some(reg) = self.pending_register {
            out.push('"');
            out.push(reg);
        }
        if let Some(c) = self.count {
            out.push_str(&c.to_string());
        }
        if let Some(op) = self.operator {
            out.push(match op {
                VimOperator::Delete => 'd',
                VimOperator::Change => 'c',
                VimOperator::Yank => 'y',
                VimOperator::Indent => '>',
                VimOperator::Outdent => '<',
            });
        }
        if let Some(c) = self.operator_count {
            out.push_str(&c.to_string());
        }
        if let Some(prefix) = self.pending_prefix {
            match prefix {
                PendingPrefix::G => out.push('g'),
                PendingPrefix::RegisterQuote => out.push('"'),
                PendingPrefix::TextObject(TextObjectScope::Inner) => out.push('i'),
                PendingPrefix::TextObject(TextObjectScope::Around) => out.push('a'),
                PendingPrefix::FindChar(FindDirection::Forward) => out.push('f'),
                PendingPrefix::FindChar(FindDirection::Backward) => out.push('F'),
                PendingPrefix::FindChar(FindDirection::TillForward) => out.push('t'),
                PendingPrefix::FindChar(FindDirection::TillBackward) => out.push('T'),
                PendingPrefix::ReplaceChar => out.push('r'),
            }
        }
        out
    }

    fn clear_pending(&mut self) {
        self.count = None;
        self.operator = None;
        self.operator_count = None;
        self.pending_register = None;
        self.pending_prefix = None;
    }

    fn effective_count(&self) -> u32 {
        let c1 = self.count.unwrap_or(1);
        let c2 = self.operator_count.unwrap_or(1);
        c1.saturating_mul(c2).max(1)
    }

    fn enter_insert_ime_signal(&self) -> Option<ImeSignal> {
        if self.ime_auto_switch {
            Some(ImeSignal::RestoreSavedInputSource)
        } else {
            None
        }
    }

    fn leave_insert_ime_signal(&self) -> Option<ImeSignal> {
        if self.ime_auto_switch {
            Some(ImeSignal::SwitchToAsciiAndSave)
        } else {
            None
        }
    }

    fn enter_insert(&mut self, command: CommandId) -> KeyDispatchResult {
        self.mode = VimMode::Insert;
        self.clear_pending();
        KeyDispatchResult::command_with_ime(
            CommandInvocation::simple(command),
            self.enter_insert_ime_signal(),
        )
    }

    pub fn handle_key(&mut self, event: KeyEvent) -> KeyDispatchResult {
        let ev = event.normalized();
        match self.mode {
            VimMode::Insert => self.handle_insert(ev),
            VimMode::Command => self.handle_command(ev),
            VimMode::Visual | VimMode::VisualLine => self.handle_visual(ev),
            VimMode::Normal => self.handle_normal(ev),
        }
    }

    fn handle_insert(&mut self, ev: KeyEvent) -> KeyDispatchResult {
        if ev.is_escape_or_ctrl_bracket() {
            self.mode = VimMode::Normal;
            self.clear_pending();
            return KeyDispatchResult::command_with_ime(
                CommandInvocation::simple(CommandId::VimEnterNormal),
                self.leave_insert_ime_signal(),
            );
        }
        KeyDispatchResult::pass_through()
    }

    fn handle_command(&mut self, ev: KeyEvent) -> KeyDispatchResult {
        if ev.is_escape_or_ctrl_bracket() {
            self.mode = VimMode::Normal;
            self.command_buffer.clear();
            self.clear_pending();
            return KeyDispatchResult::command(CommandInvocation::simple(
                CommandId::VimEnterNormal,
            ));
        }

        if ev.code == KeyCode::Enter && !ev.modifiers.has_non_shift() {
            let cmd = std::mem::take(&mut self.command_buffer);
            self.mode = VimMode::Normal;
            self.clear_pending();
            let mut inv = CommandInvocation::simple(CommandId::VimExCommand);
            inv.text_arg = Some(cmd);
            return KeyDispatchResult::command(inv);
        }

        if ev.code == KeyCode::Backspace && !ev.modifiers.has_non_shift() {
            if self.command_buffer.pop().is_none() {
                self.mode = VimMode::Normal;
                self.clear_pending();
                return KeyDispatchResult::command(CommandInvocation::simple(
                    CommandId::VimEnterNormal,
                ));
            }
            return KeyDispatchResult::pending(format!(":{}", self.command_buffer));
        }

        if !ev.modifiers.has_non_shift() {
            match ev.code {
                KeyCode::Char(ch) => {
                    self.command_buffer.push(ch);
                    return KeyDispatchResult::pending(format!(":{}", self.command_buffer));
                }
                KeyCode::Space => {
                    self.command_buffer.push(' ');
                    return KeyDispatchResult::pending(format!(":{}", self.command_buffer));
                }
                _ => {}
            }
        }

        KeyDispatchResult::consumed()
    }

    fn handle_pending_prefix(&mut self, prefix: PendingPrefix, ev: KeyEvent) -> KeyDispatchResult {
        match prefix {
            PendingPrefix::RegisterQuote => {
                if !ev.modifiers.has_non_shift()
                    && let KeyCode::Char(ch) = ev.code
                    && is_valid_register_name(ch)
                {
                    self.pending_register = Some(ch);
                    self.pending_prefix = None;
                    return KeyDispatchResult::pending(self.pending_display());
                }
                self.clear_pending();
                KeyDispatchResult::consumed()
            }
            PendingPrefix::ReplaceChar => {
                if !ev.modifiers.has_non_shift()
                    && let KeyCode::Char(ch) = ev.code
                {
                    let count = self.effective_count();
                    self.clear_pending();
                    let mut inv = CommandInvocation::with_count(CommandId::VimReplaceChar, count);
                    inv.char_arg = Some(ch);
                    return KeyDispatchResult::command(inv);
                }
                self.clear_pending();
                KeyDispatchResult::consumed()
            }
            PendingPrefix::FindChar(dir) => {
                if !ev.modifiers.has_non_shift()
                    && let KeyCode::Char(ch) = ev.code
                {
                    let motion = match dir {
                        FindDirection::Forward => VimMotion::FindCharForward(ch),
                        FindDirection::Backward => VimMotion::FindCharBackward(ch),
                        FindDirection::TillForward => VimMotion::TillCharForward(ch),
                        FindDirection::TillBackward => VimMotion::TillCharBackward(ch),
                    };
                    let cmd = match dir {
                        FindDirection::Forward => CommandId::VimFindCharForward,
                        FindDirection::Backward => CommandId::VimFindCharBackward,
                        FindDirection::TillForward => CommandId::VimTillCharForward,
                        FindDirection::TillBackward => CommandId::VimTillCharBackward,
                    };
                    return self.finish_motion_or_operator(motion, cmd, Some(ch));
                }
                self.clear_pending();
                KeyDispatchResult::consumed()
            }
            PendingPrefix::G => {
                if !ev.modifiers.has_non_shift() && ev.code == KeyCode::Char('g') {
                    return self.finish_motion_or_operator(
                        VimMotion::DocStart,
                        CommandId::VimMoveDocStart,
                        None,
                    );
                }
                self.clear_pending();
                KeyDispatchResult::consumed()
            }
            PendingPrefix::TextObject(scope) => {
                if !ev.modifiers.has_non_shift()
                    && let KeyCode::Char(ch) = ev.code
                    && let Some(kind) = parse_text_object_kind(ch)
                {
                    let obj = VimTextObject { scope, kind };
                    return self.finish_text_object(obj);
                }
                self.clear_pending();
                KeyDispatchResult::consumed()
            }
        }
    }

    fn finish_text_object(&mut self, obj: VimTextObject) -> KeyDispatchResult {
        let count = self.effective_count();
        let register = self.pending_register;
        if let Some(op) = self.operator {
            let cmd = operator_motion_command(op);
            let ime_signal = if op == VimOperator::Change {
                self.mode = VimMode::Insert;
                self.enter_insert_ime_signal()
            } else {
                None
            };
            self.clear_pending();
            return KeyDispatchResult::command_with_ime(
                CommandInvocation {
                    command: cmd,
                    count,
                    register,
                    operator: Some(op),
                    target: Some(CommandTarget::TextObject(obj)),
                    char_arg: None,
                    text_arg: None,
                    args: None,
                },
                ime_signal,
            );
        }

        self.clear_pending();
        if matches!(self.mode, VimMode::Visual | VimMode::VisualLine) {
            return KeyDispatchResult::command(CommandInvocation {
                command: CommandId::VimEnterVisual,
                count,
                register,
                operator: None,
                target: Some(CommandTarget::TextObject(obj)),
                char_arg: None,
                text_arg: None,
                args: None,
            });
        }
        KeyDispatchResult::consumed()
    }

    fn finish_motion_or_operator(
        &mut self,
        motion: VimMotion,
        standalone_cmd: CommandId,
        char_arg: Option<char>,
    ) -> KeyDispatchResult {
        let count = self.effective_count();
        let register = self.pending_register;
        if let Some(op) = self.operator {
            let cmd = operator_motion_command(op);
            let ime_signal = if op == VimOperator::Change {
                self.mode = VimMode::Insert;
                self.enter_insert_ime_signal()
            } else {
                None
            };
            self.clear_pending();
            return KeyDispatchResult::command_with_ime(
                CommandInvocation {
                    command: cmd,
                    count,
                    register,
                    operator: Some(op),
                    target: Some(CommandTarget::Motion(motion)),
                    char_arg,
                    text_arg: None,
                    args: None,
                },
                ime_signal,
            );
        }

        self.clear_pending();
        KeyDispatchResult::command(CommandInvocation {
            command: standalone_cmd,
            count,
            register,
            operator: None,
            target: Some(CommandTarget::Motion(motion)),
            char_arg,
            text_arg: None,
            args: None,
        })
    }

    fn finish_line_operator(&mut self, op: VimOperator) -> KeyDispatchResult {
        let count = self.effective_count();
        let register = self.pending_register;
        let cmd = match op {
            VimOperator::Delete => CommandId::VimDeleteLine,
            VimOperator::Change => CommandId::VimChangeLine,
            VimOperator::Yank => CommandId::VimYankLine,
            VimOperator::Indent => CommandId::VimIndentLine,
            VimOperator::Outdent => CommandId::VimOutdentLine,
        };
        let ime_signal = if op == VimOperator::Change {
            self.mode = VimMode::Insert;
            self.enter_insert_ime_signal()
        } else {
            None
        };
        self.clear_pending();
        KeyDispatchResult::command_with_ime(
            CommandInvocation {
                command: cmd,
                count,
                register,
                operator: Some(op),
                target: Some(CommandTarget::Line),
                char_arg: None,
                text_arg: None,
                args: None,
            },
            ime_signal,
        )
    }

    fn handle_visual(&mut self, ev: KeyEvent) -> KeyDispatchResult {
        if ev.is_escape_or_ctrl_bracket() {
            self.mode = VimMode::Normal;
            self.clear_pending();
            return KeyDispatchResult::command(CommandInvocation::simple(
                CommandId::VimEnterNormal,
            ));
        }

        if let Some(prefix) = self.pending_prefix {
            return self.handle_pending_prefix(prefix, ev);
        }

        if !ev.modifiers.has_non_shift()
            && let KeyCode::Char(ch) = ev.code
        {
            match ch {
                'v' if self.mode == VimMode::Visual => {
                    self.mode = VimMode::Normal;
                    self.clear_pending();
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::VimEnterNormal,
                    ));
                }
                'V' if self.mode == VimMode::VisualLine => {
                    self.mode = VimMode::Normal;
                    self.clear_pending();
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::VimEnterNormal,
                    ));
                }
                'V' => {
                    self.mode = VimMode::VisualLine;
                    self.clear_pending();
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::VimEnterVisualLine,
                    ));
                }
                'v' => {
                    self.mode = VimMode::Visual;
                    self.clear_pending();
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::VimEnterVisual,
                    ));
                }
                'i' => {
                    self.pending_prefix = Some(PendingPrefix::TextObject(TextObjectScope::Inner));
                    return KeyDispatchResult::pending(self.pending_display());
                }
                'a' => {
                    self.pending_prefix = Some(PendingPrefix::TextObject(TextObjectScope::Around));
                    return KeyDispatchResult::pending(self.pending_display());
                }
                '"' => {
                    self.pending_prefix = Some(PendingPrefix::RegisterQuote);
                    return KeyDispatchResult::pending(self.pending_display());
                }
                'd' | 'x' | 'c' | 'y' | '>' | '<' => {
                    let op = match ch {
                        'd' | 'x' => VimOperator::Delete,
                        'c' => VimOperator::Change,
                        'y' => VimOperator::Yank,
                        '>' => VimOperator::Indent,
                        '<' => VimOperator::Outdent,
                        _ => unreachable!(),
                    };
                    let cmd = operator_motion_command(op);
                    let target = if self.mode == VimMode::VisualLine {
                        Some(CommandTarget::Line)
                    } else {
                        None
                    };
                    let register = self.pending_register;
                    let count = self.effective_count();
                    let ime_signal = if op == VimOperator::Change {
                        self.mode = VimMode::Insert;
                        self.enter_insert_ime_signal()
                    } else {
                        self.mode = VimMode::Normal;
                        None
                    };
                    self.clear_pending();
                    return KeyDispatchResult::command_with_ime(
                        CommandInvocation {
                            command: cmd,
                            count,
                            register,
                            operator: Some(op),
                            target,
                            char_arg: None,
                            text_arg: None,
                            args: None,
                        },
                        ime_signal,
                    );
                }
                _ => {}
            }
        }

        self.handle_motion_or_digit_in_normal_or_visual(ev, false)
    }

    fn handle_normal(&mut self, ev: KeyEvent) -> KeyDispatchResult {
        if ev.is_escape_or_ctrl_bracket() {
            self.clear_pending();
            return KeyDispatchResult::command(CommandInvocation::simple(
                CommandId::VimEnterNormal,
            ));
        }

        if let Some(prefix) = self.pending_prefix {
            return self.handle_pending_prefix(prefix, ev);
        }

        if ev.modifiers.ctrl
            && !ev.modifiers.alt
            && !ev.modifiers.meta
            && ev.code == KeyCode::Char('r')
        {
            let count = self.effective_count();
            self.clear_pending();
            return KeyDispatchResult::command(CommandInvocation::with_count(
                CommandId::VimRedo,
                count,
            ));
        }

        if let KeyCode::Char(ch) = ev.code
            && !ev.modifiers.has_non_shift()
        {
            if ch == '"' {
                self.pending_prefix = Some(PendingPrefix::RegisterQuote);
                return KeyDispatchResult::pending(self.pending_display());
            }

            if let Some(active_op) = self.operator {
                if ch == 'i' {
                    self.pending_prefix = Some(PendingPrefix::TextObject(TextObjectScope::Inner));
                    return KeyDispatchResult::pending(self.pending_display());
                }
                if ch == 'a' {
                    self.pending_prefix = Some(PendingPrefix::TextObject(TextObjectScope::Around));
                    return KeyDispatchResult::pending(self.pending_display());
                }
                let doubled = matches!(
                    (active_op, ch),
                    (VimOperator::Delete, 'd')
                        | (VimOperator::Change, 'c')
                        | (VimOperator::Yank, 'y')
                        | (VimOperator::Indent, '>')
                        | (VimOperator::Outdent, '<')
                );
                if doubled {
                    return self.finish_line_operator(active_op);
                }
            } else {
                match ch {
                    'd' | 'c' | 'y' | '>' | '<' => {
                        self.operator = Some(match ch {
                            'd' => VimOperator::Delete,
                            'c' => VimOperator::Change,
                            'y' => VimOperator::Yank,
                            '>' => VimOperator::Indent,
                            '<' => VimOperator::Outdent,
                            _ => unreachable!(),
                        });
                        return KeyDispatchResult::pending(self.pending_display());
                    }
                    'i' => return self.enter_insert(CommandId::VimEnterInsert),
                    'a' => return self.enter_insert(CommandId::VimEnterInsertAfter),
                    'I' => return self.enter_insert(CommandId::VimEnterInsertLineStart),
                    'A' => return self.enter_insert(CommandId::VimEnterInsertLineEnd),
                    'o' => return self.enter_insert(CommandId::VimOpenLineBelow),
                    'O' => return self.enter_insert(CommandId::VimOpenLineAbove),
                    'v' => {
                        self.mode = VimMode::Visual;
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::simple(
                            CommandId::VimEnterVisual,
                        ));
                    }
                    'V' => {
                        self.mode = VimMode::VisualLine;
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::simple(
                            CommandId::VimEnterVisualLine,
                        ));
                    }
                    ':' => {
                        self.mode = VimMode::Command;
                        self.command_buffer.clear();
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::simple(
                            CommandId::VimEnterCommand,
                        ));
                    }
                    'r' => {
                        self.pending_prefix = Some(PendingPrefix::ReplaceChar);
                        return KeyDispatchResult::pending(self.pending_display());
                    }
                    'x' => {
                        let count = self.effective_count();
                        let reg = self.pending_register;
                        self.clear_pending();
                        let mut inv =
                            CommandInvocation::with_count(CommandId::VimDeleteChar, count);
                        inv.register = reg;
                        return KeyDispatchResult::command(inv);
                    }
                    'X' => {
                        let count = self.effective_count();
                        let reg = self.pending_register;
                        self.clear_pending();
                        let mut inv =
                            CommandInvocation::with_count(CommandId::VimDeleteCharBackward, count);
                        inv.register = reg;
                        return KeyDispatchResult::command(inv);
                    }
                    'D' => {
                        let reg = self.pending_register;
                        let count = self.effective_count();
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation {
                            command: CommandId::VimDeleteToLineEnd,
                            count,
                            register: reg,
                            operator: Some(VimOperator::Delete),
                            target: Some(CommandTarget::Motion(VimMotion::LineEnd)),
                            char_arg: None,
                            text_arg: None,
                            args: None,
                        });
                    }
                    'C' => {
                        let reg = self.pending_register;
                        let count = self.effective_count();
                        self.mode = VimMode::Insert;
                        let ime = self.enter_insert_ime_signal();
                        self.clear_pending();
                        return KeyDispatchResult::command_with_ime(
                            CommandInvocation {
                                command: CommandId::VimChangeToLineEnd,
                                count,
                                register: reg,
                                operator: Some(VimOperator::Change),
                                target: Some(CommandTarget::Motion(VimMotion::LineEnd)),
                                char_arg: None,
                                text_arg: None,
                                args: None,
                            },
                            ime,
                        );
                    }
                    'Y' => {
                        return self.finish_line_operator(VimOperator::Yank);
                    }
                    'p' | 'P' => {
                        let count = self.effective_count();
                        let reg = self.pending_register;
                        let lookup = reg.unwrap_or('"');
                        let text = self.registers.get(&lookup).map(|r| r.content.clone());
                        self.clear_pending();
                        let cmd = if ch == 'p' {
                            CommandId::VimPutAfter
                        } else {
                            CommandId::VimPutBefore
                        };
                        let mut inv = CommandInvocation::with_count(cmd, count);
                        inv.register = reg;
                        inv.text_arg = text;
                        return KeyDispatchResult::command(inv);
                    }
                    'u' => {
                        let count = self.effective_count();
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::with_count(
                            CommandId::VimUndo,
                            count,
                        ));
                    }
                    '.' => {
                        let count = self.effective_count();
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::with_count(
                            CommandId::VimRepeatLast,
                            count,
                        ));
                    }
                    'J' => {
                        let count = self.effective_count();
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::with_count(
                            CommandId::VimJoinLines,
                            count,
                        ));
                    }
                    '/' => {
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::simple(
                            CommandId::VimSearchForward,
                        ));
                    }
                    '?' => {
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::simple(
                            CommandId::VimSearchBackward,
                        ));
                    }
                    'n' => {
                        let count = self.effective_count();
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::with_count(
                            CommandId::VimSearchNext,
                            count,
                        ));
                    }
                    'N' => {
                        let count = self.effective_count();
                        self.clear_pending();
                        return KeyDispatchResult::command(CommandInvocation::with_count(
                            CommandId::VimSearchPrev,
                            count,
                        ));
                    }
                    _ => {}
                }
            }
        }

        self.handle_motion_or_digit_in_normal_or_visual(ev, true)
    }

    fn handle_motion_or_digit_in_normal_or_visual(
        &mut self,
        ev: KeyEvent,
        allow_reset_on_unknown: bool,
    ) -> KeyDispatchResult {
        if ev.modifiers.has_non_shift() {
            return KeyDispatchResult::pass_through();
        }

        let KeyCode::Char(ch) = ev.code else {
            return match ev.code {
                KeyCode::Left => {
                    self.finish_motion_or_operator(VimMotion::Left, CommandId::VimMoveLeft, None)
                }
                KeyCode::Down => {
                    self.finish_motion_or_operator(VimMotion::Down, CommandId::VimMoveDown, None)
                }
                KeyCode::Up => {
                    self.finish_motion_or_operator(VimMotion::Up, CommandId::VimMoveUp, None)
                }
                KeyCode::Right => {
                    self.finish_motion_or_operator(VimMotion::Right, CommandId::VimMoveRight, None)
                }
                _ => KeyDispatchResult::pass_through(),
            };
        };

        if let Some(digit) = ch.to_digit(10) {
            let slot = if self.operator.is_some() {
                &mut self.operator_count
            } else {
                &mut self.count
            };
            if digit > 0 || slot.is_some() {
                let next = slot.unwrap_or(0).saturating_mul(10).saturating_add(digit);
                *slot = Some(next.clamp(1, 100_000));
                return KeyDispatchResult::pending(self.pending_display());
            }
        }

        match ch {
            'g' => {
                self.pending_prefix = Some(PendingPrefix::G);
                KeyDispatchResult::pending(self.pending_display())
            }
            'f' => {
                self.pending_prefix = Some(PendingPrefix::FindChar(FindDirection::Forward));
                KeyDispatchResult::pending(self.pending_display())
            }
            'F' => {
                self.pending_prefix = Some(PendingPrefix::FindChar(FindDirection::Backward));
                KeyDispatchResult::pending(self.pending_display())
            }
            't' => {
                self.pending_prefix = Some(PendingPrefix::FindChar(FindDirection::TillForward));
                KeyDispatchResult::pending(self.pending_display())
            }
            'T' => {
                self.pending_prefix = Some(PendingPrefix::FindChar(FindDirection::TillBackward));
                KeyDispatchResult::pending(self.pending_display())
            }
            'h' => self.finish_motion_or_operator(VimMotion::Left, CommandId::VimMoveLeft, None),
            'j' => self.finish_motion_or_operator(VimMotion::Down, CommandId::VimMoveDown, None),
            'k' => self.finish_motion_or_operator(VimMotion::Up, CommandId::VimMoveUp, None),
            'l' => self.finish_motion_or_operator(VimMotion::Right, CommandId::VimMoveRight, None),
            'w' => self.finish_motion_or_operator(
                VimMotion::WordForward,
                CommandId::VimMoveWordForward,
                None,
            ),
            'b' => self.finish_motion_or_operator(
                VimMotion::WordBackward,
                CommandId::VimMoveWordBackward,
                None,
            ),
            'e' => {
                self.finish_motion_or_operator(VimMotion::WordEnd, CommandId::VimMoveWordEnd, None)
            }
            'W' => self.finish_motion_or_operator(
                VimMotion::BigWordForward,
                CommandId::VimMoveBigWordForward,
                None,
            ),
            'B' => self.finish_motion_or_operator(
                VimMotion::BigWordBackward,
                CommandId::VimMoveBigWordBackward,
                None,
            ),
            'E' => self.finish_motion_or_operator(
                VimMotion::BigWordEnd,
                CommandId::VimMoveBigWordEnd,
                None,
            ),
            '0' => self.finish_motion_or_operator(
                VimMotion::LineStart,
                CommandId::VimMoveLineStart,
                None,
            ),
            '^' => self.finish_motion_or_operator(
                VimMotion::FirstNonBlank,
                CommandId::VimMoveFirstNonBlank,
                None,
            ),
            '$' => {
                self.finish_motion_or_operator(VimMotion::LineEnd, CommandId::VimMoveLineEnd, None)
            }
            'G' => {
                if let Some(line) = self.count {
                    self.finish_motion_or_operator(
                        VimMotion::LineNumber(line),
                        CommandId::VimMoveLineNumber,
                        None,
                    )
                } else {
                    self.finish_motion_or_operator(
                        VimMotion::DocEnd,
                        CommandId::VimMoveDocEnd,
                        None,
                    )
                }
            }
            '}' => self.finish_motion_or_operator(
                VimMotion::ParagraphForward,
                CommandId::VimMoveParagraphForward,
                None,
            ),
            '{' => self.finish_motion_or_operator(
                VimMotion::ParagraphBackward,
                CommandId::VimMoveParagraphBackward,
                None,
            ),
            '%' => self.finish_motion_or_operator(
                VimMotion::MatchingBracket,
                CommandId::VimMoveMatchingBracket,
                None,
            ),
            ';' => self.finish_motion_or_operator(
                VimMotion::RepeatFind,
                CommandId::VimRepeatFind,
                None,
            ),
            ',' => self.finish_motion_or_operator(
                VimMotion::RepeatFindReverse,
                CommandId::VimRepeatFindReverse,
                None,
            ),
            _ => {
                if allow_reset_on_unknown {
                    self.clear_pending();
                }
                KeyDispatchResult::consumed()
            }
        }
    }
}

fn operator_motion_command(op: VimOperator) -> CommandId {
    match op {
        VimOperator::Delete => CommandId::VimDeleteMotion,
        VimOperator::Change => CommandId::VimChangeMotion,
        VimOperator::Yank => CommandId::VimYankMotion,
        VimOperator::Indent => CommandId::VimIndentMotion,
        VimOperator::Outdent => CommandId::VimOutdentMotion,
    }
}

fn parse_text_object_kind(ch: char) -> Option<TextObjectKind> {
    match ch {
        'w' => Some(TextObjectKind::Word),
        'W' => Some(TextObjectKind::BigWord),
        '(' | ')' | 'b' => Some(TextObjectKind::Parens),
        '[' | ']' => Some(TextObjectKind::Brackets),
        '{' | '}' | 'B' => Some(TextObjectKind::Braces),
        '<' | '>' => Some(TextObjectKind::AngleBrackets),
        '\'' => Some(TextObjectKind::SingleQuote),
        '"' => Some(TextObjectKind::DoubleQuote),
        '`' => Some(TextObjectKind::Backtick),
        'p' => Some(TextObjectKind::Paragraph),
        's' => Some(TextObjectKind::Sentence),
        _ => None,
    }
}

fn is_valid_register_name(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '"' | '+' | '*' | '_' | '-' | '/' | '.')
}
