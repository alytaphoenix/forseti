pub mod activity;
pub mod design;
pub mod forms;
pub mod input;
pub mod modals;
pub mod prompts;
pub mod render;
pub mod runtime;
pub mod sessions;
pub mod terminal;
pub mod widgets;

#[cfg(test)]
mod tests;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap, VecDeque},
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::app::{
    self, AppPage, AppPaths, BrowseKind, DesignPanel, Forseti, Message, ModalKind, PendingAction,
    SettingsSection,
};
use crate::library::TemplateId;
use crate::model::{NodeId, TabId};
use crate::store::RunLifecycle;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use iced::widget::text_editor::{Action as EditorAction, Edit, Motion};

use input::EditorBuffer;
use prompts::{PathPrompt, PromptCompletion};
use runtime::{DriverHandle, TuiEvent, osc52_for_environment};
use widgets::RowAction;

pub const CLI_USAGE: &str = "Usage: forseti-tui [WORKFLOW] [--database PATH] [--settings PATH] [--library PATH] [--inline] [--no-color]";

pub const FLAG_HELP_LINES: &[&str] = &[
    "  [WORKFLOW]          Open a saved workflow after startup through the shared app loader",
    "  --database PATH     Override the runtime redb database for this process",
    "  --settings PATH     Override settings.json for this process",
    "  --library PATH      Override library.json for this process (read-only fallback preserved)",
    "  --inline            Draw in an inline viewport instead of the alternate screen",
    "  --no-color          Disable styling colors (NO_COLOR also disables styling)",
];

pub const KEY_HELP_LINES: &[&str] = &[
    "Global keys (outside modals and text editors):",
    "  Ctrl+Q            Quit (asks confirmation with dirty tab / active owned run counts when needed)",
    "  Ctrl+N            New Workflow dialog (Blank, Agent starter, Orchestrator team)",
    "  Ctrl+O            Open workflow via terminal path prompt",
    "  Ctrl+S            Save workflow (path prompt when unsaved)",
    "  F6 / Ctrl+Shift+S Save As (path prompt)",
    "  F5                Run workflow when allowed (Ctrl+Enter alias outside chat drafts)",
    "  Ctrl+1/2/3        Configure / Inputs / Results panels (switches to app surface)",
    "  Ctrl+4            Activity page (switches to app surface)",
    "  Ctrl+5            Sessions page (Escape restores the prior app page)",
    "  Ctrl+PageUp/Down  Switch workflow tab ([ and ] also switch outside text editors)",
    "  Ctrl+W            Close active workflow tab",
    "  F1                Open scrollable Help overlay",
    "  F9                Settings (Policy tab)",
    "  Alt+Enter         Send conversation / task chat / session message when allowed (Ctrl+Enter alias)",
    "",
    "Focus and navigation:",
    "  Tab / Shift+Tab   Move through visible enabled regions and controls (trapped in modals)",
    "  Up / Down         Previous / next focusable row in the current focus scope",
    "  Left / Right      Move text cursor, or cycle a choice / local selector",
    "  PageUp/PageDown   Scroll the focused panel without losing focus",
    "  Home / End        Move text cursor in fields, or first / last control outside text fields",
    "  Enter / Space     Activate button, toggle checkbox, or apply choice",
    "  Escape            Cancel quit prompt or path prompt (submitting None), close overlay, or CloseActiveSurface",
    "",
    "Text and Chat editors:",
    "  Grapheme-safe Left/Right/Home/End/Backspace/Delete, Ctrl+Left/Right word motion, bracketed paste.",
    "  Single-line fields collapse pasted newlines to spaces; multiline fields preserve them.",
    "  Chat edits the shared workflow Content: Ctrl+C copies selection, Ctrl+X cuts, paste inserts.",
    "  Focus shows literal '> ' and reverse video; toggles use [x]/[ ]; disabled rows say disabled: reason.",
    "  Quitting leaves durable runs active for recovery; owned in-process run handles are aborted.",
];

#[derive(Debug, Clone)]
pub struct Options {
    pub paths: AppPaths,
    pub workflow: Option<PathBuf>,
    pub inline: bool,
    pub no_color: bool,
    pub help: bool,
}

pub fn usage_text() -> String {
    let mut out = String::from(CLI_USAGE);
    out.push_str("\n\nLaunch options:\n");
    out.push_str(&FLAG_HELP_LINES.join("\n"));
    out.push_str("\n\nKeyboard contract:\n");
    out.push_str(&KEY_HELP_LINES.join("\n"));
    out.push('\n');
    out
}

pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    parse_args_with_paths(AppPaths::resolve(), args)
}

pub fn parse_args_with_paths(
    paths: AppPaths,
    args: impl IntoIterator<Item = String>,
) -> Result<Options, String> {
    let mut options = Options {
        paths: paths.clone(),
        workflow: None,
        inline: false,
        no_color: false,
        help: false,
    };
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => options.help = true,
            "--database" => {
                options.paths.database = PathBuf::from(
                    iter.next()
                        .ok_or_else(|| format!("missing value for --database\n{CLI_USAGE}"))?,
                );
            }
            "--settings" => {
                options.paths.settings = PathBuf::from(
                    iter.next()
                        .ok_or_else(|| format!("missing value for --settings\n{CLI_USAGE}"))?,
                );
            }
            "--library" => {
                options.paths.library = PathBuf::from(
                    iter.next()
                        .ok_or_else(|| format!("missing value for --library\n{CLI_USAGE}"))?,
                );
            }
            "--inline" => options.inline = true,
            "--no-color" => options.no_color = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown option {other}\n{CLI_USAGE}"));
            }
            other => {
                if options.workflow.is_some() {
                    return Err(format!(
                        "unexpected extra workflow argument {other}\n{CLI_USAGE}"
                    ));
                }
                options.workflow = Some(PathBuf::from(other));
            }
        }
    }
    let _ = paths;
    Ok(options)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    App,
    Sessions,
}

#[derive(Debug, Clone)]
pub struct QuitConfirm {
    pub dirty: usize,
    pub active_runs: usize,
}

#[derive(Debug, Clone)]
pub struct ConnectionDraft {
    pub from_node: usize,
    pub from_port: usize,
    pub to_node: usize,
    pub to_port: usize,
}

#[derive(Debug, Clone)]
pub enum Overlay {
    Help,
    Connection(ConnectionDraft),
}

pub struct TuiState {
    pub app: Forseti,
    pub surface: Surface,
    pub previous_page: AppPage,
    pub overlay: Option<Overlay>,
    pub prompt: Option<PathPrompt>,
    pub quit_confirm: Option<QuitConfirm>,
    pub quit_focus_cancel: bool,
    pub focus: String,
    pub focused_editor: Option<(String, EditorBuffer)>,
    pub scroll: RefCell<HashMap<String, usize>>,
    pub library_favorites_only: bool,
    pub library_selected: Option<TemplateId>,
    pub narrow_region: usize,
    pub no_color: bool,
    pub dirty: bool,
    pub quit: bool,
    pub pending_clipboard: VecDeque<String>,
    pub modal_opener_focus: Option<String>,
    pub prev_modal: Option<ModalKind>,
    pub prev_modal_like_open: bool,
    pub last_focus_for_scroll: RefCell<Option<String>>,
    pub pending_validation_focus: bool,
    pub layout_width: Cell<u16>,
    pub last_render_geometry: RefCell<Option<(u16, u16, usize, String)>>,
    pub last_focus_keys: Vec<String>,
}

impl TuiState {
    pub fn new(app: Forseti, no_color: bool) -> Self {
        Self {
            app,
            surface: Surface::App,
            previous_page: AppPage::Design,
            overlay: None,
            prompt: None,
            quit_confirm: None,
            quit_focus_cancel: false,
            focus: "nav:configure".to_owned(),
            focused_editor: None,
            scroll: RefCell::new(HashMap::new()),
            library_favorites_only: false,
            library_selected: None,
            narrow_region: 0,
            no_color: no_color || std::env::var_os("NO_COLOR").is_some(),
            dirty: true,
            quit: false,
            pending_clipboard: VecDeque::new(),
            modal_opener_focus: None,
            prev_modal: None,
            prev_modal_like_open: false,
            last_focus_for_scroll: RefCell::new(None),
            pending_validation_focus: false,
            layout_width: Cell::new(120),
            last_render_geometry: RefCell::new(None),
            last_focus_keys: Vec::new(),
        }
    }

    pub fn modal_like_open(&self) -> bool {
        self.quit_confirm.is_some()
            || self.prompt.is_some()
            || self.overlay.is_some()
            || self.app.modal.is_some()
    }

    pub fn ensure_valid_focus(&mut self, model: &render::FrameModel) {
        if self.focus_keys_contains(&model.focus_keys, &self.focus) {
            if self
                .focused_editor
                .as_ref()
                .is_some_and(|(key, _)| key != &self.focus)
            {
                self.focused_editor = None;
            }
            self.last_focus_keys = model.focus_keys.clone();
            return;
        }
        self.focused_editor = None;
        if !model.focus_keys.is_empty() {
            let old_index = self
                .last_focus_keys
                .iter()
                .position(|key| key == &self.focus);
            if let Some(index) = old_index {
                let nearest = index.min(model.focus_keys.len() - 1);
                self.focus = model.focus_keys[nearest].clone();
            } else if let Some(first) = model.focus_keys.first() {
                self.focus = first.clone();
            }
        }
        self.last_focus_keys = model.focus_keys.clone();
    }

    pub fn apply_pending_validation_focus(&mut self, model: &render::FrameModel) {
        if !self.pending_validation_focus {
            return;
        }
        self.pending_validation_focus = false;
        let tab = self.app.active_tab();
        let target_node = tab.selected_node;
        let first_key = tab
            .field_errors
            .keys()
            .find(|(id, _)| Some(*id) == target_node)
            .or_else(|| tab.field_errors.keys().next())
            .map(|(_, key)| key.clone());
        if let Some(err_key) = first_key {
            if let Some(fk) = model
                .field_focus
                .iter()
                .find(|(ek, _)| *ek == err_key)
                .map(|(_, fk)| fk.clone())
            {
                self.focus = fk;
                self.focused_editor = None;
            }
        }
    }

    fn focus_keys_contains(&self, keys: &[String], key: &str) -> bool {
        keys.iter().any(|candidate| candidate == key)
    }

    pub fn move_focus(&mut self, model: &render::FrameModel, delta: isize) {
        if model.focus_keys.is_empty() {
            return;
        }
        let current = model
            .focus_keys
            .iter()
            .position(|key| key == &self.focus)
            .unwrap_or(0) as isize;
        let len = model.focus_keys.len() as isize;
        let next = (current + delta).rem_euclid(len) as usize;
        self.set_focus(model.focus_keys[next].clone());
    }

    pub fn set_focus(&mut self, key: String) {
        if self.focus != key {
            self.focused_editor = None;
            self.focus = key;
        }
        self.dirty = true;
    }

    pub fn reconcile_transitions(&mut self) {
        let modal_now = self.app.modal;
        if modal_now != self.prev_modal {
            if modal_now.is_some() {
                if self.prev_modal.is_none() {
                    self.modal_opener_focus = Some(self.focus.clone());
                }
                self.focused_editor = None;
                let first_modal_focus = modals::modal_panel(&self.app, self).and_then(|panel| {
                    panel
                        .rows
                        .iter()
                        .find_map(|r| r.focus_key().map(str::to_owned))
                });
                if let Some(key) = first_modal_focus {
                    self.focus = key;
                }
            } else if self.prev_modal.is_some() {
                if let Some(opener) = self.modal_opener_focus.take() {
                    self.focus = opener;
                }
                self.focused_editor = None;
            }
            self.prev_modal = modal_now;
            self.dirty = true;
        }
        let modal_like = self.modal_like_open();
        if modal_like != self.prev_modal_like_open {
            self.dirty = true;
            self.prev_modal_like_open = modal_like;
        }
    }

    pub fn request_quit(&mut self) {
        if self.quit_confirm.is_some() {
            return;
        }
        let dirty = self.app.tabs.values().filter(|tab| tab.dirty).count();
        let mut active_ids = BTreeSet::new();
        for set in self.app.owned_runs.values() {
            for id in set {
                let terminal_record = self
                    .app
                    .runtime_runs
                    .iter()
                    .any(|record| record.id == *id && record.lifecycle != RunLifecycle::Active);
                if !terminal_record {
                    active_ids.insert(*id);
                }
            }
        }
        for tab in self.app.tabs.values() {
            if tab.run_active() {
                if let Some(id) = tab.attached_run.or(tab.selected_run) {
                    active_ids.insert(id);
                }
            }
        }
        if dirty == 0 && active_ids.is_empty() {
            self.quit = true;
        } else {
            self.quit_confirm = Some(QuitConfirm {
                dirty,
                active_runs: active_ids.len(),
            });
            self.quit_focus_cancel = false;
            self.modal_opener_focus = Some(self.focus.clone());
            self.focus = "quit:confirm".to_owned();
            self.focused_editor = None;
        }
        self.dirty = true;
    }

    pub fn prepare_shutdown(&mut self) {
        for tab in self.app.tabs.values_mut() {
            if let Some(handle) = tab.run_handle.take() {
                handle.abort();
            }
        }
        self.quit = true;
    }

    /// Intercepts every outgoing rfd-producing message before `app::update`.
    pub fn dispatch(&mut self, msg: Message, driver: &DriverHandle) {
        match msg {
            Message::GlobalEvent(_) => {
                // Never route terminal keys into the GUI shortcut handler.
            }
            Message::OpenWorkflow => {
                let revision = self.app.active_tab().workflow_revision;
                self.modal_opener_focus = Some(self.focus.clone());
                self.prompt = Some(PathPrompt::new(
                    "Open workflow",
                    "workflow file (pick file)",
                    String::new(),
                    PromptCompletion::Open { revision },
                ));
                self.focused_editor = None;
                self.focus = "prompt:path".to_owned();
                self.dirty = true;
            }
            Message::SaveWorkflow => {
                if self.app.run_active() || self.app.active_tab().workflow_save_in_flight {
                    return;
                }
                if self.app.active_tab().current_path.is_some() {
                    self.apply_message(msg, driver);
                } else {
                    let tab_id = self.app.active_tab;
                    self.app.active_tab_mut().save_intent = None;
                    self.open_save_prompt(tab_id);
                }
            }
            Message::SaveWorkflowAs => {
                if self.app.run_active() || self.app.active_tab().workflow_save_in_flight {
                    return;
                }
                let tab_id = self.app.active_tab;
                self.app.active_tab_mut().save_intent = None;
                self.open_save_prompt(tab_id);
            }
            Message::ConfirmDiscardSave => {
                let action = self.app.pending_action.take();
                self.app.modal = None;
                if let Some(action @ PendingAction::CloseTab(tab_id)) = action {
                    let existing = self
                        .app
                        .tabs
                        .get(&tab_id)
                        .and_then(|tab| tab.current_path.clone());
                    if let Some(tab) = self.app.tab_mut(tab_id) {
                        tab.save_intent = Some(action);
                    }
                    if let Some(path) = existing {
                        self.apply_message(Message::SaveDialogFinished(tab_id, Some(path)), driver);
                    } else {
                        self.modal_opener_focus = Some(self.focus.clone());
                        self.prompt = Some(PathPrompt::new(
                            "Save workflow before closing",
                            "workflow file (save)",
                            String::new(),
                            PromptCompletion::Save { tab_id },
                        ));
                        self.focused_editor = None;
                        self.focus = "prompt:path".to_owned();
                    }
                }
            }
            Message::BrowseNodePath(id, kind) => {
                let tab_id = self.app.active_tab;
                let folder = matches!(
                    kind,
                    BrowseKind::ScopeDirectory | BrowseKind::WorkingDirectory
                );
                self.modal_opener_focus = Some(self.focus.clone());
                self.prompt = Some(PathPrompt::new(
                    format!("Browse node path — {kind:?}"),
                    if folder { "folder" } else { "file" },
                    String::new(),
                    PromptCompletion::Browse {
                        tab_id,
                        node_id: id,
                        kind,
                    },
                ));
                self.focused_editor = None;
                self.focus = "prompt:path".to_owned();
                self.dirty = true;
            }
            Message::ConversationAttach(kind) => {
                let tab_id = self.app.active_tab;
                self.modal_opener_focus = Some(self.focus.clone());
                self.prompt = Some(PathPrompt::new(
                    format!("Attach {} file", kind.label()),
                    "file",
                    String::new(),
                    PromptCompletion::Attach { tab_id, kind },
                ));
                self.focused_editor = None;
                self.focus = "prompt:path".to_owned();
                self.dirty = true;
            }
            Message::SaveOutput(id) => {
                let tab_id = self.app.active_tab;
                self.modal_opener_focus = Some(self.focus.clone());
                self.prompt = Some(PathPrompt::new(
                    "Save node output",
                    "output file (save)",
                    String::new(),
                    PromptCompletion::SaveOutput {
                        tab_id,
                        node_id: id,
                    },
                ));
                self.focused_editor = None;
                self.focus = "prompt:path".to_owned();
                self.dirty = true;
            }
            Message::DockConfigureSession(session_id) => {
                self.apply_message(Message::DockConfigureSession(session_id), driver);
                self.surface = Surface::App;
                self.app.page = AppPage::Design;
            }
            other => self.apply_message(other, driver),
        }
        self.dirty = true;
    }

    fn open_save_prompt(&mut self, tab_id: TabId) {
        self.modal_opener_focus = Some(self.focus.clone());
        self.prompt = Some(PathPrompt::new(
            "Save workflow",
            "workflow file (save)",
            String::new(),
            PromptCompletion::Save { tab_id },
        ));
        self.focused_editor = None;
        self.focus = "prompt:path".to_owned();
        self.dirty = true;
    }

    pub fn apply_message(&mut self, msg: Message, driver: &DriverHandle) {
        if let Message::SelectDesignPanel(_) = &msg {
            self.surface = Surface::App;
            self.app.page = AppPage::Design;
        }
        let opens_configure = matches!(
            msg,
            Message::CanvasSelectEdge(_) | Message::CanvasSelectSection(_)
        );
        if matches!(msg, Message::StartRun | Message::ReviewFirstIssue) {
            self.pending_validation_focus = true;
        }
        let focus_first_inspector_text = matches!(msg, Message::CreateAgentStarter);
        let task = app::update(&mut self.app, msg);
        driver.spawn(task);
        self.reconcile_transitions();
        if focus_first_inspector_text {
            let panel = forms::inspector_panel(&self.app);
            if let Some(key) = panel.rows.iter().find_map(|r| {
                if matches!(r.action, Some(widgets::RowAction::Text { .. })) {
                    r.focus_key().map(str::to_owned)
                } else {
                    None
                }
            }) {
                self.set_focus(key);
            }
        }
        if opens_configure {
            self.app.page = AppPage::Design;
            self.app.active_tab_mut().design_panel = DesignPanel::Configure;
        }
        self.dirty = true;
    }

    pub fn handle_paste(&mut self, text: &str, driver: &DriverHandle) {
        self.dirty = true;
        if self.quit_confirm.is_some() {
            return;
        }
        if let Some(prompt) = self.prompt.as_mut() {
            prompt.buffer.insert_text(text);
            prompt.error = None;
            return;
        }
        let model = render::build_frame_model(&self.app, self);
        if let Some(row) = model.rows_by_key.get(&self.focus).cloned() {
            match row.action {
                Some(RowAction::Text {
                    multiline,
                    value,
                    on_change,
                }) if row.enabled => {
                    let buffer = self.ensure_editor(&self.focus.clone(), &value, multiline);
                    buffer.insert_text(text);
                    let next = buffer.value().to_owned();
                    self.apply_message(on_change(next), driver);
                }
                Some(RowAction::Chat { node_id }) if row.enabled => {
                    self.apply_message(
                        Message::ChatEdited(
                            node_id,
                            EditorAction::Edit(Edit::Paste(Arc::new(text.to_owned()))),
                        ),
                        driver,
                    );
                }
                Some(RowAction::Contract { node_id, section }) if row.enabled => {
                    self.apply_message(
                        Message::ContractEdited(
                            node_id,
                            section,
                            EditorAction::Edit(Edit::Paste(Arc::new(text.to_owned()))),
                        ),
                        driver,
                    );
                }
                _ => {}
            }
        }
    }

    fn ensure_editor(&mut self, key: &str, value: &str, multiline: bool) -> &mut EditorBuffer {
        if self
            .focused_editor
            .as_ref()
            .is_none_or(|(existing, _)| existing != key)
        {
            self.focused_editor = Some((key.to_owned(), EditorBuffer::new(value, multiline)));
        }
        &mut self.focused_editor.as_mut().expect("just inserted").1
    }

    pub fn handle_key(&mut self, key: KeyEvent, driver: &DriverHandle) {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return;
        }
        self.dirty = true;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let code = key.code;

        // Sole modal / too-small-screen lifecycle exception.
        if ctrl && matches!(code, KeyCode::Char('q') | KeyCode::Char('Q')) {
            self.request_quit();
            return;
        }

        if self.quit_confirm.is_some() {
            match code {
                KeyCode::Esc => self.cancel_quit_confirm(),
                KeyCode::Tab
                | KeyCode::BackTab
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right => {
                    self.quit_focus_cancel = !self.quit_focus_cancel;
                    self.focus = if self.quit_focus_cancel {
                        "quit:cancel"
                    } else {
                        "quit:confirm"
                    }
                    .to_owned();
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    let cancel = self.quit_focus_cancel || self.focus == "quit:cancel";
                    if cancel {
                        self.cancel_quit_confirm();
                    } else {
                        self.prepare_shutdown();
                    }
                }
                _ => {}
            }
            return;
        }

        // Path prompt modal.
        if self.prompt.is_some() {
            match code {
                KeyCode::Esc => {
                    let message = self.prompt.as_ref().expect("checked").cancel_message();
                    self.close_prompt();
                    self.dispatch(message, driver);
                }
                KeyCode::Enter if !alt && !ctrl => {
                    let next = self.prompt.as_mut().and_then(PathPrompt::submit);
                    if let Some(message) = next {
                        self.close_prompt();
                        self.dispatch(message, driver);
                    }
                }
                KeyCode::Tab | KeyCode::BackTab => {}
                _ => {
                    if let Some(prompt) = self.prompt.as_mut() {
                        prompt.error = None;
                        prompt.buffer.handle_key(key);
                    }
                }
            }
            return;
        }

        let model = render::build_frame_model(&self.app, self);
        self.ensure_valid_focus(&model);

        // Escape hierarchy: overlay -> CloseActiveSurface (or Sessions restore).
        if code == KeyCode::Esc {
            if self.overlay.is_some() {
                self.overlay = None;
                if let Some(opener) = self.modal_opener_focus.take() {
                    self.focus = opener;
                }
            } else if self.surface == Surface::Sessions && self.app.modal.is_none() {
                self.surface = Surface::App;
                self.app.page = self.previous_page;
            } else {
                self.focused_editor = None;
                self.apply_message(Message::CloseActiveSurface, driver);
            }
            self.reconcile_transitions();
            return;
        }

        // Focus movement always works, including inside modals.
        if code == KeyCode::Tab || code == KeyCode::BackTab {
            self.move_focus(&model, if code == KeyCode::Tab { 1 } else { -1 });
            return;
        }

        // Modal / overlay focus trap: no background workflow shortcuts.
        if !self.modal_like_open() {
            if self.handle_global_key(code, ctrl, alt, shift, &model, driver) {
                return;
            }
        }

        // Local presentation controls (Connection dialog, Library filters).
        if self.handle_local_key(&model, code, shift, driver) {
            return;
        }

        let focused_row = model.rows_by_key.get(&self.focus).cloned();

        if let Some(row) = focused_row.as_ref() {
            if row.enabled {
                match &row.action {
                    Some(RowAction::Chat { node_id }) => {
                        if self.handle_editor_key(*node_id, None, code, key.modifiers, driver) {
                            return;
                        }
                    }
                    Some(RowAction::Contract { node_id, section }) => {
                        if self.handle_editor_key(*node_id, Some(*section), code, key.modifiers, driver) {
                            return;
                        }
                    }
                    Some(RowAction::Text {
                        multiline,
                        value,
                        on_change,
                    }) => {
                        if !matches!(
                            code,
                            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
                        ) {
                            let buffer = self.ensure_editor(&self.focus.clone(), value, *multiline);
                            if buffer.handle_key(key) {
                                let next = buffer.value().to_owned();
                                self.apply_message(on_change(next), driver);
                                return;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        match code {
            KeyCode::Up => self.move_focus(&model, -1),
            KeyCode::Down => self.move_focus(&model, 1),
            KeyCode::PageUp => self.scroll_focused_panel(&model, -1, true),
            KeyCode::PageDown => self.scroll_focused_panel(&model, 1, true),
            KeyCode::Home
                if focused_row
                    .as_ref()
                    .is_none_or(|r| !matches!(r.action, Some(RowAction::Text { .. }))) =>
            {
                if let Some(first) = model.focus_keys.first() {
                    self.set_focus(first.clone());
                }
            }
            KeyCode::End
                if focused_row
                    .as_ref()
                    .is_none_or(|r| !matches!(r.action, Some(RowAction::Text { .. }))) =>
            {
                if let Some(last) = model.focus_keys.last() {
                    self.set_focus(last.clone());
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(row) = focused_row {
                    if !row.enabled {
                        return;
                    }
                    match row.action {
                        Some(RowAction::Message(msg)) => self.dispatch(msg, driver),
                        Some(RowAction::Choice { options, selected }) => {
                            if !options.is_empty() {
                                let next = (selected + 1) % options.len();
                                self.dispatch(options[next].1.clone(), driver);
                            }
                        }
                        Some(RowAction::Text { .. }) => {
                            if let Some(msg) = row.enter_message {
                                self.dispatch(msg, driver);
                            } else if code == KeyCode::Enter {
                                self.move_focus(&model, 1);
                            }
                        }
                        _ => {}
                    }
                }
            }
            KeyCode::Left | KeyCode::Right => {
                if let Some(row) = focused_row {
                    if row.enabled {
                        if let Some(RowAction::Choice { options, selected }) = row.action {
                            if !options.is_empty() {
                                let len = options.len() as isize;
                                let next = (selected as isize
                                    + if code == KeyCode::Left { -1 } else { 1 })
                                .rem_euclid(len)
                                    as usize;
                                self.dispatch(options[next].1.clone(), driver);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn cancel_quit_confirm(&mut self) {
        self.quit_confirm = None;
        if let Some(opener) = self.modal_opener_focus.take() {
            self.focus = opener;
        }
    }

    fn close_prompt(&mut self) {
        self.prompt = None;
        if let Some(opener) = self.modal_opener_focus.take() {
            self.focus = opener;
        }
        self.focused_editor = None;
    }

    fn scroll_focused_panel(&mut self, model: &render::FrameModel, direction: isize, page: bool) {
        let panel_id = model
            .panels
            .iter()
            .chain(model.modal.iter())
            .find(|panel| {
                panel
                    .rows
                    .iter()
                    .any(|row| row.key.as_deref() == Some(self.focus.as_str()))
            })
            .map(|panel| panel.id.clone())
            .or_else(|| model.modal.as_ref().map(|p| p.id.clone()));
        if let Some(id) = panel_id {
            let step = if page { 8 } else { 2 };
            let mut scroll = self.scroll.borrow_mut();
            let entry = scroll.entry(id).or_insert(0);
            *entry = if direction < 0 {
                entry.saturating_sub(step)
            } else {
                entry.saturating_add(step)
            };
        }
    }

    fn handle_global_key(
        &mut self,
        code: KeyCode,
        ctrl: bool,
        alt: bool,
        shift: bool,
        model: &render::FrameModel,
        driver: &DriverHandle,
    ) -> bool {
        if alt && code == KeyCode::Enter {
            self.submit_context_chat(driver);
            return true;
        }
        if ctrl && code == KeyCode::Enter {
            if self.focus_is_chat_draft(model) {
                self.submit_context_chat(driver);
            } else if !self.app.run_active() {
                self.apply_message(Message::StartRun, driver);
            }
            return true;
        }
        match (code, ctrl, alt) {
            (KeyCode::F(1), false, false) => {
                self.modal_opener_focus = Some(self.focus.clone());
                self.overlay = Some(Overlay::Help);
                self.focus = "local:close-overlay".to_owned();
                true
            }
            (KeyCode::F(9), false, false) => {
                self.apply_message(Message::OpenSettings(SettingsSection::Policy), driver);
                true
            }
            (KeyCode::Char('n') | KeyCode::Char('N'), true, false) => {
                self.apply_message(Message::OpenNewWorkflow, driver);
                true
            }
            (KeyCode::Char('o') | KeyCode::Char('O'), true, false) => {
                self.dispatch(Message::OpenWorkflow, driver);
                true
            }
            (KeyCode::Char('s') | KeyCode::Char('S'), true, false) if !shift => {
                self.dispatch(Message::SaveWorkflow, driver);
                true
            }
            (KeyCode::Char('s') | KeyCode::Char('S'), true, false) if shift => {
                self.dispatch(Message::SaveWorkflowAs, driver);
                true
            }
            (KeyCode::F(6), false, false) => {
                self.dispatch(Message::SaveWorkflowAs, driver);
                true
            }
            (KeyCode::F(5), false, false) => {
                if !self.app.run_active() {
                    self.apply_message(Message::StartRun, driver);
                }
                true
            }
            (KeyCode::Char('1'), true, false) => {
                self.select_app_panel(DesignPanel::Configure, driver);
                true
            }
            (KeyCode::Char('2'), true, false) => {
                self.select_app_panel(DesignPanel::Inputs, driver);
                true
            }
            (KeyCode::Char('3'), true, false) => {
                self.select_app_panel(DesignPanel::Results, driver);
                true
            }
            (KeyCode::Char('4'), true, false) => {
                self.surface = Surface::App;
                self.apply_message(Message::OpenActivity, driver);
                true
            }
            (KeyCode::Char('5'), true, false) => {
                self.open_sessions();
                true
            }
            (KeyCode::PageUp, true, false) => {
                self.cycle_tab(-1, driver);
                true
            }
            (KeyCode::PageDown, true, false) => {
                self.cycle_tab(1, driver);
                true
            }
            (KeyCode::Char('w') | KeyCode::Char('W'), true, false) => {
                let active = self.app.active_tab;
                self.dispatch(Message::CloseTab(active), driver);
                true
            }
            (KeyCode::Char('['), false, false) | (KeyCode::Char(']'), false, false) => {
                let in_text = model.rows_by_key.get(&self.focus).is_some_and(|row| {
                    matches!(
                        row.action,
                        Some(
                            RowAction::Text { .. }
                            | RowAction::Chat { .. }
                            | RowAction::Contract { .. },
                        )
                    )
                });
                if !in_text {
                    self.cycle_tab(if code == KeyCode::Char('[') { -1 } else { 1 }, driver);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn select_app_panel(&mut self, panel: DesignPanel, driver: &DriverHandle) {
        self.surface = Surface::App;
        self.app.page = AppPage::Design;
        self.apply_message(Message::SelectDesignPanel(panel), driver);
        let nav_key = match panel {
            DesignPanel::Configure => "nav:configure",
            DesignPanel::Inputs => "nav:inputs",
            DesignPanel::Results => "nav:results",
        };
        self.focus = nav_key.to_owned();
        self.focused_editor = None;
    }

    fn open_sessions(&mut self) {
        if self.surface != Surface::Sessions {
            self.previous_page = self.app.page;
        }
        self.surface = Surface::Sessions;
        self.dirty = true;
    }

    fn cycle_tab(&mut self, delta: isize, driver: &DriverHandle) {
        let ids: Vec<TabId> = self.app.tabs.keys().copied().collect();
        if ids.len() < 2 {
            return;
        }
        let current = ids
            .iter()
            .position(|id| *id == self.app.active_tab)
            .unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(ids.len() as isize) as usize;
        self.apply_message(Message::SelectTab(ids[next]), driver);
    }

    fn focus_is_chat_draft(&self, model: &render::FrameModel) -> bool {
        model
            .rows_by_key
            .get(&self.focus)
            .and_then(|row| row.enter_message.as_ref())
            .is_some_and(|msg| {
                matches!(
                    msg,
                    Message::SendConversationMessage | Message::SendChat | Message::DockSendTurn
                )
            })
    }

    pub fn submit_context_chat(&mut self, driver: &DriverHandle) {
        if self.surface == Surface::Sessions {
            self.apply_message(Message::DockSendTurn, driver);
            return;
        }
        if self.app.page == AppPage::Activity {
            self.apply_message(Message::SendChat, driver);
            return;
        }
        let model = render::build_frame_model(&self.app, self);
        if let Some(msg) = model
            .rows_by_key
            .get(&self.focus)
            .and_then(|row| row.enter_message.clone())
            .filter(|msg| matches!(msg, Message::SendConversationMessage | Message::SendChat))
        {
            self.apply_message(msg, driver);
        } else if self.app.active_tab().design_panel == DesignPanel::Inputs {
            self.apply_message(Message::SendConversationMessage, driver);
        } else {
            self.apply_message(Message::SendChat, driver);
        }
    }

    fn handle_local_key(
        &mut self,
        model: &render::FrameModel,
        code: KeyCode,
        shift: bool,
        driver: &DriverHandle,
    ) -> bool {
        let Some(row) = model.rows_by_key.get(&self.focus) else {
            return false;
        };
        if !row.enabled || !matches!(row.action, Some(RowAction::Local)) {
            return false;
        }
        let key = self.focus.clone();
        match key.as_str() {
            "local:open-connection" | "outline:open-connection" => {
                if matches!(code, KeyCode::Enter | KeyCode::Char(' ')) {
                    let wf = &self.app.active_tab().workflow;
                    let ids: Vec<NodeId> = wf.nodes.keys().copied().collect();
                    let selected = self
                        .app
                        .active_tab()
                        .selected_node
                        .and_then(|id| ids.iter().position(|candidate| *candidate == id))
                        .unwrap_or(0);
                    self.modal_opener_focus = Some(self.focus.clone());
                    self.overlay = Some(Overlay::Connection(ConnectionDraft {
                        from_node: selected,
                        from_port: 0,
                        to_node: if ids.len() > 1 {
                            (selected + 1) % ids.len()
                        } else {
                            0
                        },
                        to_port: 0,
                    }));
                    self.focus = "conn:from_node".to_owned();
                    self.dirty = true;
                    return true;
                }
            }
            "nav:sessions" | "local:open-sessions" => {
                if matches!(code, KeyCode::Enter | KeyCode::Char(' ')) {
                    self.open_sessions();
                    return true;
                }
            }
            "region:switch" => {
                if matches!(
                    code,
                    KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
                ) {
                    let forward = code != KeyCode::Left;
                    let len = model.total_region_count.max(1) as isize;
                    self.narrow_region = (self.narrow_region as isize
                        + if forward { 1 } else { -1 })
                    .rem_euclid(len) as usize;
                    self.dirty = true;
                    return true;
                }
            }
            "local:library-favorites" => {
                if matches!(code, KeyCode::Enter | KeyCode::Char(' ')) {
                    self.library_favorites_only = !self.library_favorites_only;
                    self.dirty = true;
                    return true;
                }
            }
            _ if key.starts_with("local:library-select:") => {
                if matches!(code, KeyCode::Enter | KeyCode::Char(' ')) {
                    let raw = key.trim_start_matches("local:library-select:");
                    self.library_selected = Some(TemplateId::new(raw));
                    self.dirty = true;
                    return true;
                }
            }
            "conn:from_node" | "conn:from_port" | "conn:to_node" | "conn:to_port" => {
                if matches!(
                    code,
                    KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
                ) {
                    let forward = code != KeyCode::Left;
                    if let Some(Overlay::Connection(draft)) = self.overlay.as_mut() {
                        let wf = &self.app.active_tab().workflow;
                        let count_nodes = wf.nodes.len().max(1) as isize;
                        let delta: isize = if forward { 1 } else { -1 };
                        match key.as_str() {
                            "conn:from_node" => {
                                draft.from_node = (draft.from_node as isize + delta)
                                    .rem_euclid(count_nodes)
                                    as usize
                            }
                            "conn:to_node" => {
                                draft.to_node = (draft.to_node as isize + delta)
                                    .rem_euclid(count_nodes)
                                    as usize
                            }
                            "conn:from_port" => {
                                draft.from_port =
                                    (draft.from_port as isize + delta).rem_euclid(32) as usize
                            }
                            _ => {
                                draft.to_port =
                                    (draft.to_port as isize + delta).rem_euclid(32) as usize
                            }
                        }
                        self.dirty = true;
                        return true;
                    }
                }
            }
            "local:close-overlay" => {
                if matches!(code, KeyCode::Enter | KeyCode::Char(' ')) {
                    self.overlay = None;
                    if let Some(opener) = self.modal_opener_focus.take() {
                        self.focus = opener;
                    }
                    self.dirty = true;
                    return true;
                }
            }
            "conn:connect" => {
                if matches!(code, KeyCode::Enter | KeyCode::Char(' ')) {
                    connect_selected_overlay(self, driver);
                    return true;
                }
            }
            _ => {
                let _ = shift;
            }
        }
        false
    }

    fn handle_editor_key(
        &mut self,
        node_id: NodeId,
        section: Option<usize>,
        code: KeyCode,
        modifiers: KeyModifiers,
        driver: &DriverHandle,
    ) -> bool {
        if self.app.run_active() {
            return false;
        }
        let ctrl = modifiers.contains(KeyModifiers::CONTROL);
        let alt = modifiers.contains(KeyModifiers::ALT);
        let shift = modifiers.contains(KeyModifiers::SHIFT);
        if alt {
            return false;
        }
        let content = match section {
            Some(section) => self
                .app
                .active_tab()
                .contract_contents
                .get(&(node_id, section)),
            None => self.app.active_tab().chat_contents.get(&node_id),
        };
        let Some(content) = content else {
            return false;
        };
        let action = match code {
            KeyCode::Char('c') | KeyCode::Char('C') if ctrl => {
                if let Some(selection) = content.selection() {
                    self.pending_clipboard.push_back(selection);
                }
                return true;
            }
            KeyCode::Char('x') | KeyCode::Char('X') if ctrl => {
                if let Some(selection) = content.selection() {
                    self.pending_clipboard.push_back(selection);
                    Some(EditorAction::Edit(Edit::Delete))
                } else {
                    None
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') if ctrl => Some(EditorAction::SelectAll),
            KeyCode::Left if ctrl => Some(motion_action(Motion::WordLeft, shift)),
            KeyCode::Right if ctrl => Some(motion_action(Motion::WordRight, shift)),
            KeyCode::Left => Some(motion_action(Motion::Left, shift)),
            KeyCode::Right => Some(motion_action(Motion::Right, shift)),
            KeyCode::Up => Some(motion_action(Motion::Up, shift)),
            KeyCode::Down => Some(motion_action(Motion::Down, shift)),
            KeyCode::Home => Some(motion_action(Motion::Home, shift)),
            KeyCode::End => Some(motion_action(Motion::End, shift)),
            KeyCode::Backspace if !ctrl => Some(EditorAction::Edit(Edit::Backspace)),
            KeyCode::Delete if !ctrl => Some(EditorAction::Edit(Edit::Delete)),
            KeyCode::Enter if !ctrl => Some(EditorAction::Edit(Edit::Enter)),
            KeyCode::Char(ch) if !ctrl => Some(EditorAction::Edit(Edit::Insert(ch))),
            _ => None,
        };
        if let Some(action) = action {
            let message = match section {
                Some(section) => Message::ContractEdited(node_id, section, action),
                None => Message::ChatEdited(node_id, action),
            };
            self.apply_message(message, driver);
            return true;
        }
        false
    }
}

fn motion_action(motion: Motion, select: bool) -> EditorAction {
    if select {
        EditorAction::Select(motion)
    } else {
        EditorAction::Move(motion)
    }
}

/// Connects the selected endpoints through `Workflow::connect` / app update.
pub fn connect_selected_overlay(tui: &mut TuiState, driver: &DriverHandle) {
    let Some(Overlay::Connection(draft)) = tui.overlay.as_ref() else {
        return;
    };
    let wf = &tui.app.active_tab().workflow;
    let nodes: Vec<&crate::model::Node> = wf.nodes.values().collect();
    let Some(from_node) = nodes.get(draft.from_node) else {
        tui.app.push_error("select a valid source node");
        tui.dirty = true;
        return;
    };
    let Some(to_node) = nodes.get(draft.to_node) else {
        tui.app.push_error("select a valid target node");
        tui.dirty = true;
        return;
    };
    let from_ports = from_node.kind.outputs();
    let to_ports = to_node.kind.inputs();
    let Some(from_port) = from_ports.get(draft.from_port.min(from_ports.len().saturating_sub(1)))
    else {
        tui.app.push_error("source node has no output ports");
        tui.dirty = true;
        return;
    };
    let Some(to_port) = to_ports.get(draft.to_port.min(to_ports.len().saturating_sub(1))) else {
        tui.app.push_error("target node has no input ports");
        tui.dirty = true;
        return;
    };
    let msg = Message::CanvasConnect {
        from: from_node.id,
        from_port: from_port.id,
        to: to_node.id,
        to_port: to_port.id,
    };
    let prior_error_count = tui.app.active_tab().errors.len();
    tui.apply_message(msg, driver);
    if tui.app.active_tab().errors.len() == prior_error_count {
        tui.overlay = None;
        if let Some(opener) = tui.modal_opener_focus.take() {
            tui.focus = opener;
        }
    }
}

pub fn run(options: Options) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not build async runtime: {error}"))?;
    let (app, boot_task) = app::boot_frontend_with_paths(options.paths.clone());
    let mut driver = runtime::start_driver(runtime)?;
    let mut session = match terminal::TerminalSession::init(options.inline) {
        Ok(session) => session,
        Err(error) => {
            driver.shutdown();
            if let Some(join) = driver.join.take() {
                let _ = join.join();
            }
            return Err(error);
        }
    };

    let mut state = TuiState::new(app, options.no_color);
    driver.spawn(boot_task);
    if let Some(workflow) = options.workflow.clone() {
        let revision = state.app.active_tab().workflow_revision;
        state.apply_message(
            Message::OpenDialogFinished(Some(workflow), revision),
            &driver,
        );
    }

    let loop_result = event_loop(&mut session, &mut state, &mut driver);
    if loop_result.is_err() {
        state.prepare_shutdown();
    }

    // Deterministic teardown: abort run handles, shut down task driver, restore terminal,
    // drop webhook then app, join driver owner thread (which already ran shutdown_timeout).
    state.prepare_shutdown();
    driver.shutdown();
    session.restore();
    drop(session);
    drop(state.app.webhook.take());
    drop(state);
    if let Some(join) = driver.join.take() {
        let _ = join.join();
    }
    loop_result
}

fn event_loop(
    session: &mut terminal::TerminalSession,
    state: &mut TuiState,
    driver: &mut DriverHandle,
) -> Result<(), String> {
    let mut last_tick = Instant::now();
    while !state.quit {
        let mut drained = 0usize;
        while drained < 256 {
            match driver.try_recv() {
                Ok(event) => {
                    drained += 1;
                    match event {
                        TuiEvent::Message(message) => state.dispatch(message, driver),
                        TuiEvent::Clipboard(text) => {
                            state.pending_clipboard.push_back(text);
                            state.dirty = true;
                        }
                        TuiEvent::TaskFailed(error) => {
                            state.app.push_error(error);
                            state.dirty = true;
                        }
                        TuiEvent::Quit => state.quit = true,
                    }
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    state.quit = true;
                    break;
                }
            }
        }

        if last_tick.elapsed() >= Duration::from_millis(250) {
            last_tick = Instant::now();
            // Polling tick alone does not force a redraw; returned tasks emit events when state changes.
            let tick_task = app::update(&mut state.app, Message::RuntimeTick);
            driver.spawn(tick_task);
        }

        if event::poll(Duration::from_millis(20))
            .map_err(|e| format!("terminal input poll failed: {e}"))?
        {
            match event::read().map_err(|e| format!("terminal input read failed: {e}"))? {
                Event::Key(key) => state.handle_key(key, driver),
                Event::Paste(text) => state.handle_paste(&text, driver),
                Event::Resize(width, height) => {
                    session.resize_terminal(width, height)?;
                    state.layout_width.set(width);
                    state.dirty = true;
                }
                Event::Mouse(_) | Event::FocusGained | Event::FocusLost => {}
            }
        }

        if !state.pending_clipboard.is_empty() {
            let mut stdout = io::stdout();
            for text in state.pending_clipboard.drain(..) {
                let bytes = osc52_for_environment(&text);
                stdout
                    .write_all(&bytes)
                    .map_err(|e| format!("could not write clipboard sequence: {e}"))?;
            }
            stdout
                .flush()
                .map_err(|e| format!("clipboard flush failed: {e}"))?;
        }

        if state.dirty && !state.quit {
            state.layout_width.set(
                crossterm::terminal::size()
                    .map(|(w, _)| w)
                    .unwrap_or_else(|_| state.layout_width.get()),
            );
            state.reconcile_transitions();
            let model = render::build_frame_model(&state.app, state);
            state.ensure_valid_focus(&model);
            state.apply_pending_validation_focus(&model);
            let model = render::build_frame_model(&state.app, state);
            session
                .terminal
                .draw(|frame| render::draw_frame(frame, state, &model))
                .map_err(|e| format!("terminal draw failed: {e}"))?;
            state.dirty = false;
        }
    }
    Ok(())
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn cli_parses_overrides_and_rejects_unknown() {
        let base = AppPaths {
            database: "base.redb".into(),
            settings: "base.json".into(),
            library: "lib.json".into(),
        };
        let opts = parse_args_with_paths(
            base,
            [
                "flow.json",
                "--database",
                "db.redb",
                "--settings",
                "s.json",
                "--library",
                "l.json",
                "--inline",
                "--no-color",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        assert_eq!(opts.workflow, Some(PathBuf::from("flow.json")));
        assert_eq!(opts.paths.database, PathBuf::from("db.redb"));
        assert!(opts.inline && opts.no_color);
        assert!(
            parse_args_with_paths(
                AppPaths {
                    database: "d".into(),
                    settings: "s".into(),
                    library: "l".into()
                },
                ["--bogus".into()]
            )
            .is_err()
        );
    }

    #[test]
    fn osc52_encodes_without_truncation_and_wraps_tmux() {
        let seq = runtime::osc52_sequence("hello", false);
        let text = String::from_utf8(seq).unwrap();
        assert!(text.starts_with("\x1b]52;c;"));
        assert!(text.ends_with('\x07'));
        let tmux = String::from_utf8(runtime::osc52_sequence("hi", true)).unwrap();
        assert!(tmux.starts_with("\x1bPtmux;\x1b\x1b]52;c;"));
        assert!(tmux.ends_with("\x1b\\"));
    }
}
