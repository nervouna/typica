use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use typica_keymap::{ImeSignal, KeyEvent, VimMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImeBackend {
    Fcitx5,
    IBus,
    WaylandTextInput,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputMethodDescriptor {
    pub id: String,
    pub display_name: String,
    pub is_ascii: bool,
    pub backend: ImeBackend,
}

pub trait ImeSwitcher: Send + Sync {
    fn current_input_method(&self) -> Option<InputMethodDescriptor>;
    fn ascii_input_method_id(&self) -> Option<String>;
    fn select_input_method(&self, id: &str) -> bool;
}

#[derive(Debug)]
pub struct InMemoryImeSwitcher {
    current_id: Mutex<String>,
    ascii_id: String,
    available: HashMap<String, InputMethodDescriptor>,
    history: Mutex<Vec<String>>,
}

impl InMemoryImeSwitcher {
    pub fn new(
        initial_id: impl Into<String>,
        ascii_id: impl Into<String>,
        available: HashMap<String, InputMethodDescriptor>,
    ) -> Self {
        Self {
            current_id: Mutex::new(initial_id.into()),
            ascii_id: ascii_id.into(),
            available,
            history: Mutex::new(Vec::new()),
        }
    }

    pub fn ascii_only(ascii_id: impl Into<String>) -> Self {
        let id = ascii_id.into();
        let mut available = HashMap::new();
        available.insert(
            id.clone(),
            InputMethodDescriptor {
                id: id.clone(),
                display_name: "English (US)".to_string(),
                is_ascii: true,
                backend: ImeBackend::Unknown,
            },
        );
        Self::new(id.clone(), id, available)
    }

    pub fn current_id(&self) -> String {
        self.current_id.lock().expect("ime current lock").clone()
    }

    pub fn switch_history(&self) -> Vec<String> {
        self.history.lock().expect("ime history lock").clone()
    }
}

impl ImeSwitcher for InMemoryImeSwitcher {
    fn current_input_method(&self) -> Option<InputMethodDescriptor> {
        let id = self.current_id.lock().expect("ime current lock").clone();
        self.available.get(&id).cloned()
    }

    fn ascii_input_method_id(&self) -> Option<String> {
        Some(self.ascii_id.clone())
    }

    fn select_input_method(&self, id: &str) -> bool {
        if !self.available.contains_key(id) {
            return false;
        }
        *self.current_id.lock().expect("ime current lock") = id.to_string();
        self.history
            .lock()
            .expect("ime history lock")
            .push(id.to_string());
        true
    }
}

#[derive(Debug, Default)]
pub struct NoOpImeSwitcher;

impl ImeSwitcher for NoOpImeSwitcher {
    fn current_input_method(&self) -> Option<InputMethodDescriptor> {
        None
    }

    fn ascii_input_method_id(&self) -> Option<String> {
        None
    }

    fn select_input_method(&self, _id: &str) -> bool {
        false
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
pub struct LinuxImeSwitcher;

#[cfg(target_os = "linux")]
impl LinuxImeSwitcher {
    pub fn detect_backend() -> ImeBackend {
        let im_module = std::env::var("GTK_IM_MODULE")
            .or_else(|_| std::env::var("QT_IM_MODULE"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if im_module.contains("fcitx") {
            return ImeBackend::Fcitx5;
        }
        if im_module.contains("ibus") {
            return ImeBackend::IBus;
        }
        if im_module.contains("wayland") {
            return ImeBackend::WaylandTextInput;
        }
        if std::env::var("XMODIFIERS")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .contains("fcitx")
        {
            return ImeBackend::Fcitx5;
        }
        ImeBackend::Unknown
    }

    fn is_ascii_engine(name: &str) -> bool {
        let lower = name.trim().to_ascii_lowercase();
        lower.starts_with("keyboard-")
            || lower.starts_with("xkb:")
            || lower == "english"
            || lower == "us"
    }
}

#[cfg(target_os = "linux")]
impl ImeSwitcher for LinuxImeSwitcher {
    fn current_input_method(&self) -> Option<InputMethodDescriptor> {
        match Self::detect_backend() {
            ImeBackend::Fcitx5 => {
                let output = std::process::Command::new("fcitx5-remote")
                    .arg("-n")
                    .output()
                    .ok()?;
                if !output.status.success() {
                    return None;
                }
                let id = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if id.is_empty() {
                    return None;
                }
                Some(InputMethodDescriptor {
                    is_ascii: Self::is_ascii_engine(&id),
                    display_name: id.clone(),
                    id,
                    backend: ImeBackend::Fcitx5,
                })
            }
            ImeBackend::IBus => {
                let output = std::process::Command::new("ibus")
                    .arg("engine")
                    .output()
                    .ok()?;
                if !output.status.success() {
                    return None;
                }
                let id = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if id.is_empty() {
                    return None;
                }
                Some(InputMethodDescriptor {
                    is_ascii: Self::is_ascii_engine(&id),
                    display_name: id.clone(),
                    id,
                    backend: ImeBackend::IBus,
                })
            }
            ImeBackend::WaylandTextInput | ImeBackend::Unknown => None,
        }
    }

    fn ascii_input_method_id(&self) -> Option<String> {
        match Self::detect_backend() {
            ImeBackend::Fcitx5 => Some("keyboard-us".to_string()),
            ImeBackend::IBus => Some("xkb:us::eng".to_string()),
            ImeBackend::WaylandTextInput | ImeBackend::Unknown => None,
        }
    }

    fn select_input_method(&self, id: &str) -> bool {
        match Self::detect_backend() {
            ImeBackend::Fcitx5 => {
                if Self::is_ascii_engine(id) {
                    std::process::Command::new("fcitx5-remote")
                        .arg("-c")
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false)
                } else {
                    std::process::Command::new("fcitx5-remote")
                        .args(["-s", id])
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false)
                }
            }
            ImeBackend::IBus => std::process::Command::new("ibus")
                .args(["engine", id])
                .status()
                .map(|s| s.success())
                .unwrap_or(false),
            ImeBackend::WaylandTextInput | ImeBackend::Unknown => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreeditState {
    pub active: bool,
    pub text: String,
    pub cursor_chars: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeAction {
    CommitText(String),
    FlushImPreedit,
    SetInputMethod(String),
    ExitVimInsertToNormal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeKeyGuard {
    ForwardToIm,
    DeferLeaveInsert(Vec<ImeAction>),
    PassToKeymap,
}

pub struct ImeCoordinator {
    switcher: Arc<dyn ImeSwitcher>,
    preedit: PreeditState,
    saved_non_ascii_im: Option<String>,
    pending_switch_to_ascii: bool,
    pending_exit_insert: bool,
    switch_completed_for_deferred_exit: bool,
}

impl ImeCoordinator {
    pub fn new(switcher: Arc<dyn ImeSwitcher>) -> Self {
        Self {
            switcher,
            preedit: PreeditState::default(),
            saved_non_ascii_im: None,
            pending_switch_to_ascii: false,
            pending_exit_insert: false,
            switch_completed_for_deferred_exit: false,
        }
    }

    pub fn system_default() -> Self {
        #[cfg(target_os = "linux")]
        let switcher: Arc<dyn ImeSwitcher> = Arc::new(LinuxImeSwitcher);
        #[cfg(not(target_os = "linux"))]
        let switcher: Arc<dyn ImeSwitcher> = Arc::new(NoOpImeSwitcher);
        Self::new(switcher)
    }

    pub fn has_active_preedit(&self) -> bool {
        self.preedit.active || !self.preedit.text.is_empty()
    }

    pub fn preedit(&self) -> &PreeditState {
        &self.preedit
    }

    pub fn saved_non_ascii_im(&self) -> Option<&str> {
        self.saved_non_ascii_im.as_deref()
    }

    pub fn is_pending_leave_insert(&self) -> bool {
        self.pending_exit_insert || self.pending_switch_to_ascii
    }

    pub fn on_preedit_start(&mut self) {
        self.preedit.active = true;
        self.switch_completed_for_deferred_exit = false;
    }

    pub fn on_preedit_changed(&mut self, text: impl Into<String>, cursor_chars: usize) {
        let next = text.into();
        if !next.is_empty() {
            self.preedit.active = true;
        }
        self.preedit.text = next;
        self.preedit.cursor_chars = cursor_chars;
    }

    pub fn on_commit(&mut self, text: impl Into<String>) -> Vec<ImeAction> {
        let committed = text.into();
        self.clear_preedit_state();
        let mut actions = Vec::new();
        if !committed.is_empty() {
            actions.push(ImeAction::CommitText(committed));
        }
        self.finish_deferred_leave(&mut actions);
        actions
    }

    pub fn on_preedit_end(&mut self) -> Vec<ImeAction> {
        let leftover = std::mem::take(&mut self.preedit.text);
        self.preedit.active = false;
        self.preedit.cursor_chars = 0;
        let mut actions = Vec::new();
        if !leftover.is_empty() && (self.pending_switch_to_ascii || self.pending_exit_insert) {
            actions.push(ImeAction::CommitText(leftover));
        }
        self.finish_deferred_leave(&mut actions);
        actions
    }

    pub fn flush_preedit_sync(&mut self) -> Vec<ImeAction> {
        let text = std::mem::take(&mut self.preedit.text);
        self.preedit.active = false;
        self.preedit.cursor_chars = 0;
        let mut actions = Vec::new();
        if !text.is_empty() {
            actions.push(ImeAction::CommitText(text));
        }
        self.finish_deferred_leave(&mut actions);
        actions
    }

    pub fn guard_key(&mut self, event: KeyEvent, vim_mode: VimMode) -> ImeKeyGuard {
        if !self.has_active_preedit() {
            return ImeKeyGuard::PassToKeymap;
        }
        if vim_mode == VimMode::Insert && event.is_escape_or_ctrl_bracket() {
            self.pending_switch_to_ascii = true;
            self.pending_exit_insert = true;
            return ImeKeyGuard::DeferLeaveInsert(vec![ImeAction::FlushImPreedit]);
        }
        if !event.modifiers.meta && !event.modifiers.ctrl && !event.modifiers.alt {
            return ImeKeyGuard::ForwardToIm;
        }
        ImeKeyGuard::PassToKeymap
    }

    pub fn handle_ime_signal(&mut self, signal: ImeSignal) -> Vec<ImeAction> {
        match signal {
            ImeSignal::SwitchToAsciiAndSave => {
                if self.switch_completed_for_deferred_exit {
                    self.switch_completed_for_deferred_exit = false;
                    return Vec::new();
                }
                if self.has_active_preedit() {
                    self.pending_switch_to_ascii = true;
                    return vec![ImeAction::FlushImPreedit];
                }
                let mut actions = Vec::new();
                self.switch_to_ascii_and_save_into(&mut actions);
                actions
            }
            ImeSignal::RestoreSavedInputSource => {
                self.pending_switch_to_ascii = false;
                self.pending_exit_insert = false;
                self.switch_completed_for_deferred_exit = false;
                let mut actions = Vec::new();
                if let Some(saved) = self.saved_non_ascii_im.take()
                    && self.switcher.select_input_method(&saved)
                {
                    actions.push(ImeAction::SetInputMethod(saved));
                }
                actions
            }
        }
    }

    pub fn reset(&mut self) {
        self.clear_preedit_state();
        self.saved_non_ascii_im = None;
        self.pending_switch_to_ascii = false;
        self.pending_exit_insert = false;
        self.switch_completed_for_deferred_exit = false;
    }

    fn clear_preedit_state(&mut self) {
        self.preedit.active = false;
        self.preedit.text.clear();
        self.preedit.cursor_chars = 0;
    }

    fn finish_deferred_leave(&mut self, actions: &mut Vec<ImeAction>) {
        let mut did_switch = false;
        if self.pending_switch_to_ascii {
            self.pending_switch_to_ascii = false;
            self.switch_to_ascii_and_save_into(actions);
            did_switch = true;
        }
        if self.pending_exit_insert {
            self.pending_exit_insert = false;
            self.switch_completed_for_deferred_exit = did_switch;
            actions.push(ImeAction::ExitVimInsertToNormal);
        }
    }

    fn switch_to_ascii_and_save_into(&mut self, actions: &mut Vec<ImeAction>) {
        let Some(current) = self.switcher.current_input_method() else {
            self.saved_non_ascii_im = None;
            return;
        };
        if current.is_ascii {
            self.saved_non_ascii_im = None;
            return;
        }
        self.saved_non_ascii_im = Some(current.id.clone());
        if let Some(ascii_id) = self.switcher.ascii_input_method_id()
            && ascii_id != current.id
            && self.switcher.select_input_method(&ascii_id)
        {
            actions.push(ImeAction::SetInputMethod(ascii_id));
        }
    }
}
