use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Terminal-local editing buffer for plain `String` fields and path prompts.
/// `cursor` is always a UTF-8 char boundary; cursor motion is grapheme-aware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorBuffer {
    text: String,
    cursor: usize,
    multiline: bool,
}

impl EditorBuffer {
    pub fn new(value: impl Into<String>, multiline: bool) -> Self {
        let text = value.into();
        let cursor = text.len();
        Self {
            text,
            cursor,
            multiline,
        }
    }

    pub fn value(&self) -> &str {
        &self.text
    }

    pub fn cursor_byte(&self) -> usize {
        self.cursor
    }

    pub fn set_value(&mut self, value: impl Into<String>) {
        self.text = value.into();
        self.cursor = self.cursor.min(self.text.len());
        while !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
    }

    fn prev_boundary(&self) -> usize {
        if self.cursor == 0 {
            return 0;
        }
        self.text[..self.cursor]
            .grapheme_indices(true)
            .last()
            .map(|(index, _)| index)
            .unwrap_or(0)
    }

    fn next_boundary(&self) -> usize {
        if self.cursor >= self.text.len() {
            return self.text.len();
        }
        let len = self.text[self.cursor..]
            .graphemes(true)
            .next()
            .map(str::len)
            .unwrap_or(0);
        (self.cursor + len).min(self.text.len())
    }

    pub fn move_left(&mut self) {
        self.cursor = self.prev_boundary();
    }

    pub fn move_right(&mut self) {
        self.cursor = self.next_boundary();
    }

    pub fn move_word_left(&mut self) {
        let mut pos = self.cursor;
        let bytes = self.text.as_bytes();
        while pos > 0 {
            let ch = self.text[..pos].chars().next_back().unwrap_or(' ');
            if ch.is_whitespace() {
                pos = self.prev_boundary_at(pos);
            } else {
                break;
            }
        }
        while pos > 0 {
            let ch = self.text[..pos].chars().next_back().unwrap_or(' ');
            if ch.is_alphanumeric() || ch == '_' {
                pos = self.prev_boundary_at(pos);
            } else {
                break;
            }
        }
        let _ = bytes;
        self.cursor = pos;
    }

    pub fn move_word_right(&mut self) {
        let mut pos = self.cursor;
        while pos < self.text.len() {
            let Some(ch) = self.text[pos..].chars().next() else {
                break;
            };
            if ch.is_alphanumeric() || ch == '_' {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        while pos < self.text.len() {
            let Some(ch) = self.text[pos..].chars().next() else {
                break;
            };
            if !ch.is_alphanumeric() && ch != '_' {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        self.cursor = pos;
    }

    fn prev_boundary_at(&self, pos: usize) -> usize {
        self.text[..pos]
            .grapheme_indices(true)
            .last()
            .map(|(index, _)| index)
            .unwrap_or(0)
    }

    pub fn home(&mut self) {
        self.cursor = self.text[..self.cursor]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
    }

    pub fn end(&mut self) {
        self.cursor = self.text[self.cursor..]
            .find('\n')
            .map(|index| self.cursor + index)
            .unwrap_or(self.text.len());
    }

    pub fn insert_text(&mut self, value: &str) {
        let clean = if self.multiline {
            value.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            value.replace("\r\n", " ").replace(['\r', '\n'], " ")
        };
        if clean.is_empty() {
            return;
        }
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
    }

    pub fn insert_char(&mut self, ch: char) {
        if !self.multiline && matches!(ch, '\r' | '\n') {
            self.insert_text(" ");
        } else {
            self.text.insert(self.cursor, ch);
            self.cursor += ch.len_utf8();
        }
    }

    pub fn backspace(&mut self) {
        let start = self.prev_boundary();
        if start < self.cursor {
            self.text.replace_range(start..self.cursor, "");
            self.cursor = start;
        }
    }

    pub fn delete(&mut self) {
        let end = self.next_boundary();
        if end > self.cursor {
            self.text.replace_range(self.cursor..end, "");
        }
    }

    /// Returns `true` when the key edited or moved the buffer (so Enter on a
    /// single-line field and global shortcuts bubble to the caller).
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if alt {
            return false;
        }
        match key.code {
            KeyCode::Left => {
                if ctrl {
                    self.move_word_left();
                } else {
                    self.move_left();
                }
                true
            }
            KeyCode::Right => {
                if ctrl {
                    self.move_word_right();
                } else {
                    self.move_right();
                }
                true
            }
            KeyCode::Home => {
                self.home();
                true
            }
            KeyCode::End => {
                self.end();
                true
            }
            KeyCode::Backspace => {
                if ctrl {
                    let anchor = self.cursor;
                    self.move_word_left();
                    let start = self.cursor;
                    self.cursor = anchor;
                    self.text.replace_range(start..anchor, "");
                    self.cursor = start;
                } else {
                    self.backspace();
                }
                true
            }
            KeyCode::Delete => {
                self.delete();
                true
            }
            KeyCode::Enter if self.multiline && !ctrl => {
                self.insert_char('\n');
                true
            }
            KeyCode::Char(ch) if !ctrl => {
                self.insert_char(ch);
                true
            }
            _ => false,
        }
    }

    /// Display column of the cursor on its current logical line.
    pub fn cursor_display_column(&self) -> usize {
        let line_start = self.text[..self.cursor]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        UnicodeWidthStr::width(&self.text[line_start..self.cursor])
    }

    /// Zero-based logical line of the cursor.
    pub fn cursor_line(&self) -> usize {
        self.text[..self.cursor].matches('\n').count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn grapheme_motion_and_editing_are_utf8_safe() {
        let mut buf = EditorBuffer::new("aé👨‍👩‍👧e\u{301}", false);
        assert_eq!(buf.cursor_byte(), "aé👨‍👩‍👧e\u{301}".len());
        buf.move_left();
        buf.move_left();
        assert_eq!(
            buf.cursor_byte(),
            "aé".len(),
            "cursor sits after two graphemes a, é"
        );
        buf.backspace();
        assert_eq!(
            buf.value(),
            "a👨‍👩‍👧e\u{301}",
            "backspace removes whole grapheme é"
        );
        buf.move_right();
        buf.insert_text("Z\nQ");
        assert_eq!(buf.value(), "a👨‍👩‍👧Z Qe\u{301}");
        buf.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE));
        assert!(buf.value().starts_with("a👨‍👩‍👧Z QX"), "got {}", buf.value());
    }

    #[test]
    fn multiline_preserves_newlines_and_release_ignored() {
        let mut buf = EditorBuffer::new("ab", true);
        buf.handle_key(press(KeyCode::Enter));
        buf.insert_text("c\r\nd\re");
        assert_eq!(buf.value(), "ab\nc\nd\ne");
        let mut release = press(KeyCode::Char('!'));
        release.kind = KeyEventKind::Release;
        assert!(!buf.handle_key(release));
        assert_eq!(buf.value(), "ab\nc\nd\ne");
    }

    #[test]
    fn display_width_counts_cjk_and_emoji_as_two_columns() {
        let buf = EditorBuffer::new("中🙂x", false);
        assert_eq!(buf.cursor_display_column(), 5);
    }
}
