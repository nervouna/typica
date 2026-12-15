use crate::command::CommandId;
use crate::keys::{KeyCode, KeyEvent};
use crate::types::{CommandInvocation, KeyDispatchResult};
use std::collections::VecDeque;

const DEFAULT_MARK_RING_CAPACITY: usize = 16;

#[derive(Debug, Clone)]
pub struct MarkRing {
    capacity: usize,
    entries: VecDeque<usize>,
    region_active: bool,
}

impl Default for MarkRing {
    fn default() -> Self {
        Self::new(DEFAULT_MARK_RING_CAPACITY)
    }
}

impl MarkRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::new(),
            region_active: false,
        }
    }

    pub fn push(&mut self, offset: usize) {
        if self.entries.back().copied() != Some(offset) {
            if self.entries.len() == self.capacity {
                self.entries.pop_front();
            }
            self.entries.push_back(offset);
        }
        self.region_active = true;
    }

    pub fn pop(&mut self) -> Option<usize> {
        let popped = self.entries.pop_back();
        if self.entries.is_empty() {
            self.region_active = false;
        }
        popped
    }

    pub fn current(&self) -> Option<usize> {
        self.entries.back().copied()
    }

    pub fn exchange_with_point(&mut self, point: usize) -> Option<usize> {
        let current = self.entries.back_mut()?;
        let previous = *current;
        *current = point;
        self.region_active = true;
        Some(previous)
    }

    pub fn is_region_active(&self) -> bool {
        self.region_active
    }

    pub fn deactivate(&mut self) {
        self.region_active = false;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EmacsPrefix {
    #[default]
    Idle,
    CtrlX,
    CtrlC,
    UniversalArg {
        value: i32,
        explicit_digits: bool,
    },
}

#[derive(Debug, Clone, Default)]
pub struct EmacsEngine {
    prefix: EmacsPrefix,
    pending_count: Option<u32>,
    mark_ring: MarkRing,
}

impl EmacsEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn prefix(&self) -> EmacsPrefix {
        self.prefix
    }

    pub fn mark_ring(&self) -> &MarkRing {
        &self.mark_ring
    }

    pub fn mark_ring_mut(&mut self) -> &mut MarkRing {
        &mut self.mark_ring
    }

    pub fn reset(&mut self) {
        self.prefix = EmacsPrefix::Idle;
        self.pending_count = None;
    }

    pub fn handle_key(&mut self, event: KeyEvent) -> KeyDispatchResult {
        let ev = event.normalized();
        let m = ev.modifiers;

        if m.ctrl && !m.alt && !m.meta && !m.shift && ev.code == KeyCode::Char('g') {
            self.prefix = EmacsPrefix::Idle;
            self.pending_count = None;
            self.mark_ring.deactivate();
            return KeyDispatchResult::command(CommandInvocation::simple(
                CommandId::EmacsKeyboardQuit,
            ));
        }

        match self.prefix {
            EmacsPrefix::CtrlX => self.handle_ctrl_x(ev),
            EmacsPrefix::CtrlC => self.handle_ctrl_c(ev),
            EmacsPrefix::UniversalArg {
                value,
                explicit_digits,
            } => self.handle_universal_arg(ev, value, explicit_digits),
            EmacsPrefix::Idle => self.handle_idle(ev),
        }
    }

    fn handle_ctrl_x(&mut self, ev: KeyEvent) -> KeyDispatchResult {
        self.prefix = EmacsPrefix::Idle;
        let count = self.pending_count.take().unwrap_or(1);
        let m = ev.modifiers;

        if m.ctrl && !m.alt && !m.meta && !m.shift {
            let cmd = match ev.code {
                KeyCode::Char('s') => Some(CommandId::EmacsSaveBuffer),
                KeyCode::Char('f') => Some(CommandId::EmacsFindFile),
                KeyCode::Char('x') => Some(CommandId::EmacsExchangePointAndMark),
                KeyCode::Char('c') => Some(CommandId::NavCloseTab),
                _ => None,
            };
            if let Some(id) = cmd {
                return KeyDispatchResult::command(CommandInvocation::with_count(id, count));
            }
        }

        if !m.ctrl && !m.alt && !m.meta {
            let cmd = match ev.code {
                KeyCode::Char('b') => Some(CommandId::EmacsSwitchBuffer),
                KeyCode::Char('k') => Some(CommandId::EmacsKillBuffer),
                KeyCode::Char('0') => Some(CommandId::NavCloseTab),
                KeyCode::Char('1') => Some(CommandId::EmacsDeleteOtherWindows),
                KeyCode::Char('2') => Some(CommandId::EmacsSplitWindowBelow),
                KeyCode::Char('3') => Some(CommandId::EmacsSplitWindowRight),
                KeyCode::Char('o') => Some(CommandId::EmacsOtherWindow),
                KeyCode::Char('u') => Some(CommandId::EmacsUndo),
                KeyCode::Char('h') => Some(CommandId::EditorSelectAll),
                _ => None,
            };
            if let Some(id) = cmd {
                return KeyDispatchResult::command(CommandInvocation::with_count(id, count));
            }
        }

        KeyDispatchResult::consumed()
    }

    fn handle_ctrl_c(&mut self, ev: KeyEvent) -> KeyDispatchResult {
        self.prefix = EmacsPrefix::Idle;
        let count = self.pending_count.take().unwrap_or(1);
        let m = ev.modifiers;

        if !m.alt && !m.meta && (!m.ctrl || !m.shift) {
            let cmd = match ev.code {
                KeyCode::Char('p') => Some(CommandId::EmacsTogglePreview),
                KeyCode::Char('s') => Some(CommandId::NavSearch),
                KeyCode::Char('i') => Some(CommandId::NavToggleInspector),
                _ => None,
            };
            if let Some(id) = cmd {
                return KeyDispatchResult::command(CommandInvocation::with_count(id, count));
            }
        }

        KeyDispatchResult::consumed()
    }

    fn handle_universal_arg(
        &mut self,
        ev: KeyEvent,
        value: i32,
        explicit_digits: bool,
    ) -> KeyDispatchResult {
        let m = ev.modifiers;

        if m.ctrl && !m.alt && !m.meta && !m.shift && ev.code == KeyCode::Char('u') {
            let next = value.saturating_mul(4);
            self.prefix = EmacsPrefix::UniversalArg {
                value: next,
                explicit_digits: false,
            };
            return KeyDispatchResult::pending(format!("C-u ({next})"));
        }

        if !m.has_non_shift()
            && let KeyCode::Char(ch) = ev.code
            && let Some(digit) = ch.to_digit(10)
        {
            let next = if explicit_digits {
                value.saturating_mul(10).saturating_add(digit as i32)
            } else {
                digit as i32
            };
            self.prefix = EmacsPrefix::UniversalArg {
                value: next,
                explicit_digits: true,
            };
            return KeyDispatchResult::pending(format!("C-u {next}"));
        }

        if m.ctrl
            && !m.alt
            && !m.meta
            && (ev.code == KeyCode::Space || ev.code == KeyCode::Char('@'))
        {
            self.prefix = EmacsPrefix::Idle;
            self.pending_count = None;
            return KeyDispatchResult::command(CommandInvocation::simple(CommandId::EmacsPopMark));
        }

        self.prefix = EmacsPrefix::Idle;
        let count = value.unsigned_abs().max(1);
        let mut res = self.handle_idle(ev);
        match res.resolution {
            crate::types::KeyResolution::Command(ref mut inv) => {
                inv.count = count;
                self.pending_count = None;
            }
            crate::types::KeyResolution::Pending { ref mut hint }
                if matches!(self.prefix, EmacsPrefix::CtrlX | EmacsPrefix::CtrlC) =>
            {
                self.pending_count = Some(count);
                *hint = format!("C-u {count} {hint}");
            }
            _ => {
                self.pending_count = None;
            }
        }
        res
    }

    fn handle_idle(&mut self, ev: KeyEvent) -> KeyDispatchResult {
        self.pending_count = None;
        let m = ev.modifiers;

        if m.ctrl && !m.alt && !m.meta && !m.shift {
            match ev.code {
                KeyCode::Char('x') => {
                    self.prefix = EmacsPrefix::CtrlX;
                    return KeyDispatchResult::pending("C-x");
                }
                KeyCode::Char('c') => {
                    self.prefix = EmacsPrefix::CtrlC;
                    return KeyDispatchResult::pending("C-c");
                }
                KeyCode::Char('u') => {
                    self.prefix = EmacsPrefix::UniversalArg {
                        value: 4,
                        explicit_digits: false,
                    };
                    return KeyDispatchResult::pending("C-u");
                }
                KeyCode::Space | KeyCode::Char('@') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsSetMark,
                    ));
                }
                KeyCode::Char('n') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsMoveNextLine,
                    ));
                }
                KeyCode::Char('p') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsMovePrevLine,
                    ));
                }
                KeyCode::Char('f') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsMoveForwardChar,
                    ));
                }
                KeyCode::Char('b') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsMoveBackwardChar,
                    ));
                }
                KeyCode::Char('a') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsMoveLineStart,
                    ));
                }
                KeyCode::Char('e') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsMoveLineEnd,
                    ));
                }
                KeyCode::Char('v') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsScrollUp,
                    ));
                }
                KeyCode::Char('l') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsRecenter,
                    ));
                }
                KeyCode::Char('d') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsDeleteForwardChar,
                    ));
                }
                KeyCode::Char('k') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsKillLine,
                    ));
                }
                KeyCode::Char('w') => {
                    self.mark_ring.deactivate();
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsKillRegion,
                    ));
                }
                KeyCode::Char('y') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsYank,
                    ));
                }
                KeyCode::Char('/') | KeyCode::Char('_') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsUndo,
                    ));
                }
                KeyCode::Char('s') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsIsearchForward,
                    ));
                }
                KeyCode::Char('r') => {
                    return KeyDispatchResult::command(CommandInvocation::simple(
                        CommandId::EmacsIsearchBackward,
                    ));
                }
                _ => {}
            }
        }

        if m.alt && !m.ctrl && !m.meta {
            let cmd = match ev.code {
                KeyCode::Char('x') if !m.shift => Some(CommandId::EmacsExecuteExtendedCommand),
                KeyCode::Char('f') if !m.shift => Some(CommandId::EmacsMoveForwardWord),
                KeyCode::Char('b') if !m.shift => Some(CommandId::EmacsMoveBackwardWord),
                KeyCode::Char('<') => Some(CommandId::EmacsMoveDocStart),
                KeyCode::Char('>') => Some(CommandId::EmacsMoveDocEnd),
                KeyCode::Char('v') if !m.shift => Some(CommandId::EmacsScrollDown),
                KeyCode::Char('w') if !m.shift => {
                    self.mark_ring.deactivate();
                    Some(CommandId::EmacsCopyRegion)
                }
                KeyCode::Char('y') if !m.shift => Some(CommandId::EmacsYankPop),
                _ => None,
            };
            if let Some(id) = cmd {
                return KeyDispatchResult::command(CommandInvocation::simple(id));
            }
        }

        KeyDispatchResult::pass_through()
    }
}
