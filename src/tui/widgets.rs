use std::rc::Rc;

use ratatui::style::{Color, Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::Message;
use crate::model::NodeId;

pub type ChangeFn = Rc<dyn Fn(String) -> Message>;

#[derive(Clone)]
pub enum RowAction {
    Message(Message),
    Text {
        multiline: bool,
        value: String,
        on_change: ChangeFn,
    },
    Choice {
        options: Vec<(String, Message)>,
        selected: usize,
    },
    Chat {
        node_id: NodeId,
    },
    Contract {
        node_id: NodeId,
        section: usize,
    },
    Local,
}

#[derive(Clone)]
pub struct RowSpec {
    pub key: Option<String>,
    pub label: String,
    pub text: String,
    pub action: Option<RowAction>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub selected: bool,
    pub checked: Option<bool>,
    pub error: Option<String>,
    pub error_key: Option<String>,
    pub heading: bool,
    pub muted: bool,
    pub enter_message: Option<Message>,
}

impl RowSpec {
    pub fn note(text: impl Into<String>) -> Self {
        Self {
            key: None,
            label: String::new(),
            text: text.into(),
            action: None,
            enabled: true,
            disabled_reason: None,
            selected: false,
            checked: None,
            error: None,
            error_key: None,
            heading: false,
            muted: false,
            enter_message: None,
        }
    }

    pub fn muted(text: impl Into<String>) -> Self {
        Self {
            muted: true,
            ..Self::note(text)
        }
    }

    pub fn heading(text: impl Into<String>) -> Self {
        Self {
            heading: true,
            ..Self::note(text)
        }
    }

    pub fn button(key: impl Into<String>, label: impl Into<String>, msg: Message) -> Self {
        let label = label.into();
        Self {
            text: label.clone(),
            label,
            key: Some(key.into()),
            action: Some(RowAction::Message(msg)),
            ..Self::note("")
        }
    }

    pub fn button_if(
        key: impl Into<String>,
        label: impl Into<String>,
        msg: Message,
        enabled: bool,
        reason: impl Into<String>,
    ) -> Self {
        let mut row = Self::button(key, label, msg);
        if !enabled {
            row.enabled = false;
            row.disabled_reason = Some(reason.into());
        }
        row
    }

    pub fn local(key: impl Into<String>, text: impl Into<String>, checked: Option<bool>) -> Self {
        let text = text.into();
        Self {
            key: Some(key.into()),
            label: text.clone(),
            text,
            action: Some(RowAction::Local),
            checked,
            ..Self::note("")
        }
    }

    pub fn toggle(
        key: impl Into<String>,
        label: impl Into<String>,
        checked: bool,
        msg: Message,
    ) -> Self {
        Self {
            checked: Some(checked),
            ..Self::button(key, label, msg)
        }
    }

    pub fn toggle_if(
        key: impl Into<String>,
        label: impl Into<String>,
        checked: bool,
        msg: Message,
        enabled: bool,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            checked: Some(checked),
            ..Self::button_if(key, label, msg, enabled, reason)
        }
    }

    pub fn choice(
        key: impl Into<String>,
        label: impl Into<String>,
        options: Vec<(String, Message)>,
        selected: usize,
        enabled: bool,
        reason: impl Into<String>,
    ) -> Self {
        let label_str = label.into();
        let current = options
            .get(selected)
            .map(|(text, _)| text.as_str())
            .unwrap_or("none");
        let mut row = Self {
            key: Some(key.into()),
            label: label_str.clone(),
            text: format!("{label_str}: [{current}] (Left/Right to change)"),
            action: Some(RowAction::Choice { options, selected }),
            ..Self::note("")
        };
        if !enabled {
            row.enabled = false;
            row.disabled_reason = Some(reason.into());
        }
        row
    }

    pub fn text_input(
        key: impl Into<String>,
        label: impl Into<String>,
        value: impl Into<String>,
        multiline: bool,
        on_change: impl Fn(String) -> Message + 'static,
    ) -> Self {
        let label = label.into();
        Self {
            key: Some(key.into()),
            label: label.clone(),
            text: String::new(),
            action: Some(RowAction::Text {
                multiline,
                value: value.into(),
                on_change: Rc::new(on_change),
            }),
            ..Self::note("")
        }
    }

    pub fn enabled(mut self, enabled: bool, reason: impl Into<String>) -> Self {
        if !enabled {
            self.enabled = false;
            self.disabled_reason = Some(reason.into());
        }
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    pub fn error(mut self, error: Option<impl Into<String>>) -> Self {
        self.error = error.map(Into::into);
        self
    }

    pub fn error_key(mut self, key: impl Into<String>) -> Self {
        self.error_key = Some(key.into());
        self
    }

    pub fn enter_message(mut self, msg: Message) -> Self {
        self.enter_message = Some(msg);
        self
    }

    pub fn focus_key(&self) -> Option<&str> {
        if self.enabled {
            self.key.as_deref().filter(|_| self.action.is_some())
        } else {
            None
        }
    }

    pub fn prefix_text(&self, focused: bool) -> String {
        let mut s = String::new();
        s.push_str(if focused { "> " } else { "  " });
        if let Some(checked) = self.checked {
            s.push_str(if checked { "[x] " } else { "[ ] " });
        }
        s
    }

    pub fn suffix_text(&self) -> String {
        let mut s = String::new();
        if self.selected {
            s.push_str(" [selected]");
        }
        if !self.enabled {
            let reason = self.disabled_reason.as_deref().unwrap_or("unavailable");
            s.push_str(&format!(" [disabled: {reason}]"));
        }
        s
    }
}

#[derive(Clone)]
pub struct PanelSpec {
    pub id: String,
    pub title: String,
    pub rows: Vec<RowSpec>,
}

impl PanelSpec {
    pub fn new(id: impl Into<String>, title: impl Into<String>, rows: Vec<RowSpec>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            rows,
        }
    }
}

pub fn clean_display(text: &str) -> String {
    text.replace('\t', "    ").replace('\r', "")
}

pub fn grapheme_width(g: &str) -> usize {
    let w = UnicodeWidthStr::width(g);
    if w == 0 { 0 } else { w }
}

/// Wraps text by display columns on grapheme boundaries; never splits a grapheme
/// and never produces a line wider than `width` (except a single >width glyph).
pub fn wrap_display(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let clean = clean_display(text);
    let mut out = Vec::new();
    for logical in clean.split('\n') {
        let mut current = String::new();
        let mut col = 0usize;
        for g in logical.graphemes(true) {
            let gw = grapheme_width(g);
            if col > 0 && col + gw > width {
                out.push(std::mem::take(&mut current));
                col = 0;
            }
            current.push_str(g);
            col += gw;
        }
        out.push(current);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Returns (wrapped lines of `value` up to cursor, cursor line within value, cursor col).
pub fn wrapped_before_cursor(value: &str, cursor_byte: usize, width: usize) -> (usize, usize) {
    let width = width.max(1);
    let cursor_byte = cursor_byte.min(value.len());
    let mut cursor = cursor_byte;
    while cursor > 0 && !value.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let clean = clean_display(&value[..cursor]);
    let mut line = 0usize;
    let mut col = 0usize;
    for (idx, logical) in clean.split('\n').enumerate() {
        if idx > 0 {
            line += 1;
            col = 0;
        }
        for g in logical.graphemes(true) {
            let gw = grapheme_width(g);
            if col > 0 && col + gw > width {
                line += 1;
                col = 0;
            }
            col += gw;
        }
    }
    (line, col)
}

pub fn row_style(focused: bool, row: &RowSpec, no_color: bool) -> Style {
    let mut style = Style::default();
    if row.heading {
        style = style.add_modifier(Modifier::BOLD);
        if !no_color {
            style = style.fg(Color::Cyan);
        }
    }
    if row.muted {
        style = style.add_modifier(Modifier::DIM);
    }
    if row.error.is_some() {
        style = style.fg(if no_color { Color::Reset } else { Color::Red });
    }
    if !row.enabled {
        style = style.add_modifier(Modifier::DIM);
    }
    if row.selected {
        style = style.add_modifier(Modifier::BOLD);
    }
    if focused {
        style = style.add_modifier(Modifier::REVERSED);
        if !no_color {
            style = style.fg(Color::Yellow).bg(Color::DarkGray);
        }
    }
    style
}

pub fn row_error_line(error: &str, width: usize) -> Vec<String> {
    wrap_display(&format!("  error: {error}"), width)
}

/// Helper to convert f32 form field text to Point/Rect updates.
pub fn parse_f32(text: &str) -> Option<f32> {
    text.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}
