#![cfg(unix)]

use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use expectrl::{Expect, Session, process::unix::WaitStatus, session::OsSession};
use tempfile::TempDir;
use unicode_width::UnicodeWidthChar;

/// Minimal VT100/xterm screen model for verifying rendered terminal output
/// independent of cursor-move and diff sequences.
struct TermScreen {
    cols: usize,
    rows: usize,
    grid: Vec<Vec<char>>,
    row: usize,
    col: usize,
    saved: (usize, usize),
    pending: Vec<u8>,
    params: String,
    mode: u8, // 0 text, 1 esc, 2 csi, 3 osc
}

impl TermScreen {
    fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            grid: vec![vec![' '; cols]; rows],
            row: 0,
            col: 0,
            saved: (0, 0),
            pending: Vec::new(),
            params: String::new(),
            mode: 0,
        }
    }

    fn clear(&mut self) {
        self.grid = vec![vec![' '; self.cols]; self.rows];
    }

    fn scroll_up(&mut self) {
        self.grid.remove(0);
        self.grid.push(vec![' '; self.cols]);
    }

    fn put_char(&mut self, ch: char) {
        if ch == '\n' {
            self.row += 1;
            if self.row >= self.rows {
                self.scroll_up();
                self.row = self.rows - 1;
            }
            return;
        }
        if ch == '\r' {
            self.col = 0;
            return;
        }
        if ch == '\u{8}' {
            self.col = self.col.saturating_sub(1);
            return;
        }
        if (ch as u32) < 0x20 {
            return;
        }
        let w = UnicodeWidthChar::width(ch).unwrap_or(1).max(1);
        if self.col + w > self.cols {
            self.col = 0;
            self.row += 1;
            if self.row >= self.rows {
                self.scroll_up();
                self.row = self.rows - 1;
            }
        }
        self.grid[self.row][self.col] = ch;
        if w == 2 && self.col + 1 < self.cols {
            self.grid[self.row][self.col + 1] = ' ';
        }
        self.col += w;
    }

    fn csi(&mut self, final_byte: u8) {
        let clean = self.params.trim_start_matches('?');
        let mut nums = clean
            .split(';')
            .map(|s| s.parse::<usize>().unwrap_or(0))
            .collect::<Vec<_>>();
        if nums.is_empty() {
            nums.push(0);
        }
        let p = nums[0].max(1);
        match final_byte {
            b'H' | b'f' => {
                self.row = nums[0].saturating_sub(1).min(self.rows - 1);
                self.col = nums
                    .get(1)
                    .copied()
                    .unwrap_or(1)
                    .saturating_sub(1)
                    .min(self.cols - 1);
            }
            b'A' => self.row = self.row.saturating_sub(p),
            b'B' => self.row = (self.row + p).min(self.rows - 1),
            b'C' => self.col = (self.col + p).min(self.cols - 1),
            b'D' => self.col = self.col.saturating_sub(p),
            b'G' => self.col = p.saturating_sub(1).min(self.cols - 1),
            b'd' => self.row = p.saturating_sub(1).min(self.rows - 1),
            b'J' => {
                self.clear();
            }
            b'K' => {
                for c in self.col..self.cols {
                    self.grid[self.row][c] = ' ';
                }
            }
            _ => {}
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        let mut consumed = 0usize;
        while consumed < self.pending.len() {
            let b = self.pending[consumed];
            match self.mode {
                0 => {
                    if b == 0x1b {
                        self.mode = 1;
                        consumed += 1;
                        continue;
                    }
                    if b < 0x20 || b == 0x7f {
                        let ch = b as char;
                        self.put_char(ch);
                        consumed += 1;
                        continue;
                    }
                    let rest = &self.pending[consumed..];
                    let run_len = rest
                        .iter()
                        .position(|byte| *byte < 0x20 || *byte == 0x7f || *byte == 0x1b)
                        .unwrap_or(rest.len());
                    let slice = &rest[..run_len];
                    match std::str::from_utf8(slice) {
                        Ok(s) => {
                            let chars: Vec<char> = s.chars().collect();
                            for ch in chars {
                                self.put_char(ch);
                            }
                            consumed += run_len;
                        }
                        Err(e) => {
                            let valid = e.valid_up_to();
                            if valid > 0 {
                                let chars: Vec<char> = std::str::from_utf8(&slice[..valid])
                                    .unwrap()
                                    .chars()
                                    .collect();
                                for ch in chars {
                                    self.put_char(ch);
                                }
                                consumed += valid;
                            } else if e.error_len().is_some() {
                                consumed += 1;
                            } else {
                                break; // incomplete UTF-8 tail
                            }
                        }
                    }
                }
                1 => match b {
                    b'[' => {
                        self.mode = 2;
                        self.params.clear();
                        consumed += 1;
                    }
                    b']' | b'P' => {
                        self.mode = 3;
                        consumed += 1;
                    }
                    b'7' => {
                        self.saved = (self.row, self.col);
                        self.mode = 0;
                        consumed += 1;
                    }
                    b'8' => {
                        (self.row, self.col) = self.saved;
                        self.mode = 0;
                        consumed += 1;
                    }
                    _ => {
                        self.mode = 0;
                        consumed += 1;
                    }
                },
                2 => {
                    consumed += 1;
                    if (0x40..=0x7e).contains(&b) {
                        self.csi(b);
                        self.mode = 0;
                    } else {
                        self.params.push(b as char);
                    }
                }
                3 => {
                    if b == 0x07 {
                        self.mode = 0;
                    } else if b == b'\\'
                        && self.pending.get(consumed.wrapping_sub(1)) == Some(&0x1b)
                    {
                        self.mode = 0;
                    }
                    consumed += 1;
                }
                _ => unreachable!(),
            }
        }
        self.pending.drain(..consumed);
    }

    fn text(&self) -> String {
        self.grid
            .iter()
            .map(|row| row.iter().collect::<String>().trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

struct Harness {
    session: OsSession,
    raw: Vec<u8>,
    screen: TermScreen,
    cols: u16,
    rows: u16,
    dsr_pos: usize,
    _dir: TempDir,
}

impl Harness {
    fn spawn(extra: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("runtime.redb");
        let settings = dir.path().join("settings.json");
        let library = dir.path().join("library.json");
        let bin = env!("CARGO_BIN_EXE_forseti-tui");

        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("stty rows 30 cols 100; exec \"$0\" \"$@\"")
            .arg(bin)
            .arg("--database")
            .arg(&db)
            .arg("--settings")
            .arg(&settings)
            .arg("--library")
            .arg(&library)
            .args(extra)
            .env("HOME", dir.path())
            .env_remove("TMUX")
            .env_remove("NO_COLOR");

        let mut session = Session::spawn(command).expect("spawn PTY session");
        session.set_expect_timeout(Some(Duration::from_secs(10)));
        let mut h = Self {
            session,
            raw: Vec::new(),
            screen: TermScreen::new(100, 30),
            cols: 100,
            rows: 30,
            dsr_pos: 0,
            _dir: dir,
        };
        h.pump(300);
        h
    }

    fn pump(&mut self, duration_ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(duration_ms);
        let mut buf = [0u8; 65536];
        loop {
            match self.session.try_read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let prev_len = self.raw.len();
                    self.raw.extend_from_slice(&buf[..n]);
                    self.screen.feed(&buf[..n]);
                    // Respond to terminal cursor-position queries (ESC[6n) like a real terminal.
                    let scan_from = self.dsr_pos.min(prev_len).saturating_sub(3);
                    if self.raw[scan_from..].windows(4).any(|w| w == b"\x1b[6n") {
                        let _ = self.session.send(b"\x1b[1;1R");
                    }
                    self.dsr_pos = self.raw.len();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_screen(&mut self, needle: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump(60);
            if self.screen.text().contains(needle) {
                return true;
            }
            if Instant::now() >= deadline {
                eprintln!("SCREEN DID NOT CONTAIN {needle:?}:\n{}", self.screen.text());
                return false;
            }
        }
    }

    fn wait_for_raw(&mut self, needle: &[u8]) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump(60);
            if self.raw.windows(needle.len()).any(|w| w == needle) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.session.send(bytes).expect("send PTY bytes");
        self.pump(120);
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        let _ = self.session.get_process_mut().set_window_size(cols, rows);
        self.screen = TermScreen::new(cols as usize, rows as usize);
    }

    fn redraw_fresh(&mut self) -> usize {
        let _ = self
            .session
            .get_process_mut()
            .set_window_size(self.cols.saturating_add(1), self.rows);
        self.pump(80);
        let mark = self.raw.len();
        self.screen = TermScreen::new(self.cols as usize, self.rows as usize);
        let _ = self
            .session
            .get_process_mut()
            .set_window_size(self.cols, self.rows);
        self.pump(200);
        mark
    }

    fn expect_fresh(&mut self, needle: &str) -> bool {
        self.redraw_fresh();
        // Screen now reflects the redraw; verify needle appears on the visible grid.
        if self.screen.text().contains(needle) {
            return true;
        }
        self.wait_for_screen(needle)
    }

    fn focus_line(&mut self, needle: &str) -> bool {
        let focused = format!("> {needle}");
        for _ in 0..160 {
            if self.screen.text().lines().any(|line| line.contains(&focused)) {
                return true;
            }
            self.session.send(b"\t").expect("send focus key");
            self.pump(30);
        }
        false
    }

    fn quit_cleanly(&mut self) {
        self.send(b"\x11"); // Ctrl+Q
        self.pump(200);
        let mut confirm_sent = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.session.get_process().status() {
                Ok(WaitStatus::Exited(_, 0)) => break,
                Ok(WaitStatus::StillAlive) => {
                    if !confirm_sent {
                        self.send(b"\r"); // confirm quit if confirmation dialog is open
                        confirm_sent = true;
                    }
                }
                Ok(other) => panic!(
                    "forseti-tui exited with non-success status {other:?}\nscreen:\n{}",
                    self.screen.text()
                ),
                Err(e) => panic!("failed to read child exit status: {e:?}"),
            }
            assert!(
                Instant::now() < deadline,
                "forseti-tui did not exit within 10s\nscreen:\n{}",
                self.screen.text()
            );
            self.pump(50);
        }
        self.pump(100);
    }
}

#[test]
fn pty_40x12_region_switcher_focuses_controls_and_exits_zero() {
    let mut h = Harness::spawn(&[]);
    assert!(h.wait_for_screen("Forseti"), "initial render missing");
    h.send(b"\x0e"); // Ctrl+N
    assert!(h.expect_fresh("Agent starter"));
    h.send(b"\x1b[B");
    h.send(b"\r");
    assert!(h.expect_fresh("Agent assistant"));

    // Resize to exact 40x12 minimum supported terminal and reset emulator grid.
    h.session
        .get_process_mut()
        .set_window_size(40, 12)
        .expect("resize PTY to 40x12");
    h.cols = 40;
    h.rows = 12;
    h.screen = TermScreen::new(40, 12);
    assert!(
        h.wait_for_screen("Region 1/3: Outline"),
        "40x12 switcher missing:\n{}",
        h.screen.text()
    );
    assert!(
        h.screen.text().lines().any(|l| l.contains("│> ")),
        "40x12 must render a focused panel control row, not only panel title:\n{}",
        h.screen.text()
    );

    let focused_switcher = |text: &str| {
        text.lines()
            .any(|l| l.contains("> Region ") && l.contains("/3:"))
    };
    let panel_focus_row = |text: &str| text.lines().any(|l| l.contains("│> "));
    let mut on_switcher = false;
    for _ in 0..30 {
        if focused_switcher(&h.screen.text()) {
            on_switcher = true;
            break;
        }
        h.send(b"\t");
    }
    assert!(
        on_switcher,
        "Tab never focused region switcher:\n{}",
        h.screen.text()
    );

    // Tab into region 1 controls, then back to switcher.
    h.send(b"\t");
    assert!(
        panel_focus_row(&h.screen.text()),
        "Tab from switcher did not focus region 1 controls:\n{}",
        h.screen.text()
    );
    for _ in 0..40 {
        if focused_switcher(&h.screen.text()) {
            break;
        }
        h.send(b"\t");
    }
    assert!(focused_switcher(&h.screen.text()));

    // Right advances switcher to region 2/3 and Tab enters its focused control rows.
    h.send(b"\x1b[C");
    assert!(
        h.wait_for_screen("Region 2/3:"),
        "Right did not advance to region 2:\n{}",
        h.screen.text()
    );
    h.send(b"\t");
    assert!(
        panel_focus_row(&h.screen.text()),
        "region 2 had no focused control row at 40x12:\n{}",
        h.screen.text()
    );

    // Advance to region 3/3 through switcher.
    for _ in 0..50 {
        if focused_switcher(&h.screen.text()) {
            break;
        }
        h.send(b"\t");
    }
    assert!(focused_switcher(&h.screen.text()));
    h.send(b"\x1b[C");
    assert!(
        h.wait_for_screen("Region 3/3:"),
        "Right did not advance to region 3:\n{}",
        h.screen.text()
    );
    h.send(b"\t");
    assert!(
        panel_focus_row(&h.screen.text()),
        "region 3 had no focused control row at 40x12:\n{}",
        h.screen.text()
    );

    h.quit_cleanly();
    assert!(
        h.raw.windows(8).any(|w| w == b"\x1b[?1049l"),
        "LeaveAlternateScreen missing"
    );
    assert!(
        h.raw.windows(6).any(|w| w == b"\x1b[?25h"),
        "Show cursor missing"
    );
}

#[test]
fn pty_contract_creation_reviewer_selection_and_narrow_focus() {
    let mut h = Harness::spawn(&[]);
    assert!(h.wait_for_screen("Forseti"), "initial render missing");
    h.send(b"\x0e"); // Ctrl+N
    assert!(h.wait_for_screen("New workflow"), "new workflow dialog missing");
    h.send(b"\r"); // Blank workflow
    assert!(h.expect_fresh("Open library"), "blank workflow detail missing");

    assert!(
        h.focus_line("Open library"),
        "Open library was not focusable:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    assert!(h.expect_fresh("Template library"), "library did not open");
    assert!(
        h.focus_line("Search name"),
        "library search was not focusable:\n{}",
        h.screen.text()
    );
    h.send(b"Contract");
    assert!(
        h.expect_fresh("Contract —"),
        "Contract template was not filtered:\n{}",
        h.screen.text()
    );
    assert!(
        h.focus_line("Contract —"),
        "Contract template was not focusable:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    assert!(
        h.focus_line("Add & configure"),
        "Contract add action was not focusable:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    assert!(
        h.expect_fresh("Contract content is appended"),
        "Contract node was not created:\n{}",
        h.screen.text()
    );

    assert!(
        h.focus_line("Reviewer"),
        "reviewer choice was not focusable:\n{}",
        h.screen.text()
    );
    h.send(b"\x1b[C"); // Human -> Agent
    h.send(b"\x1b[C"); // Agent -> Agent -> Human
    assert!(
        h.focus_line("Reviewer agent ID"),
        "reviewer agent field did not appear:\n{}",
        h.screen.text()
    );
    h.send(b"pty-reviewer");
    assert!(
        h.expect_fresh("pty-reviewer"),
        "reviewer agent ID was not edited:\n{}",
        h.screen.text()
    );

    h.resize(40, 12);
    assert!(h.wait_for_screen("Region"), "40x12 region switcher missing");
    assert!(
        h.focus_line("Region"),
        "40x12 region switcher was not focusable:\n{}",
        h.screen.text()
    );
    h.send(b"\x1b[C");
    h.send(b"\x1b[C"); // Outline -> Detail -> Inspector
    assert!(
        h.wait_for_screen("Region 3/3: Configure"),
        "Contract inspector missing after resize:\n{}",
        h.screen.text()
    );
    h.send(b"\t");
    assert!(
        h.focus_line("Node title"),
        "40x12 Contract inspector lost focus:\n{}",
        h.screen.text()
    );
    h.quit_cleanly();
}

#[test]
fn pty_full_keyboard_lifecycle_and_terminal_restoration() {
    let mut h = Harness::spawn(&[]);
    assert!(
        h.wait_for_screen("Forseti"),
        "initial Forseti render missing"
    );

    h.send(b"\x1bOP"); // F1
    assert!(h.expect_fresh("Global keys"), "Help overlay missing");
    h.send(b"\x1b");
    assert!(
        h.expect_fresh("pages: Configure"),
        "Help did not close on Escape"
    );

    h.send(b"\x0e"); // Ctrl+N
    assert!(
        h.expect_fresh("Agent starter"),
        "New Workflow modal missing"
    );
    h.send(b"\x1b[B"); // Down from Blank workflow to Agent starter
    h.send(b"\r");
    assert!(
        h.expect_fresh("Agent assistant"),
        "Agent starter workflow not created"
    );

    // Focused form input: focus starts on first text field of inspector.
    h.send(b"ZZ");
    assert!(h.expect_fresh("ZZ"), "focused form edit not rendered");

    // Ctrl+S opens terminal path prompt and saves through real task driver.
    h.send(b"\x13");
    assert!(h.expect_fresh("Selected kind"), "Save path prompt missing");
    let save_path = h._dir.path().join("saved-workflow.forseti.json");
    h.send(save_path.to_str().unwrap().as_bytes());
    h.send(b"\r");
    assert!(
        h.wait_for_screen("(saved)"),
        "workflow did not reach saved state"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !save_path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        save_path.exists(),
        "saved workflow file missing on disk at {:?}; screen:\n{}\nfiles: {:?}",
        save_path,
        h.screen.text(),
        std::fs::read_dir(h._dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<Vec<_>>()
    );

    // Close clean tab and reopen via Ctrl+O path prompt.
    h.send(b"\x17"); // Ctrl+W
    h.send(b"\x0f"); // Ctrl+O
    assert!(h.expect_fresh("Open workflow"), "Open prompt missing");
    h.send(save_path.to_str().unwrap().as_bytes());
    h.send(b"\r");
    assert!(
        h.expect_fresh("Agent assistant"),
        "reopened workflow content missing"
    );

    // Settings open via F9 and Escape close.
    h.send(b"\x1b[20~"); // F9
    assert!(
        h.expect_fresh("Block unmatched tools"),
        "Settings Policy dialog missing"
    );
    h.send(b"\x1b");
    assert!(
        h.expect_fresh("Outline"),
        "Settings did not close on Escape"
    );

    // Resize terminal to 80x24 and verify render continues.
    h.resize(80, 24);
    assert!(
        h.wait_for_screen("Forseti"),
        "render missing after resize to 80x24"
    );

    let mark = h.raw.len();
    h.quit_cleanly();
    assert!(
        h.wait_for_raw(b"\x1b[?1049l"),
        "LeaveAlternateScreen missing"
    );
    let tail = String::from_utf8_lossy(&h.raw[mark.min(h.raw.len())..]);
    let all = String::from_utf8_lossy(&h.raw);
    assert!(all.contains("\x1b[?1049h"), "EnterAlternateScreen missing");
    assert!(
        tail.contains("\x1b[?25h") || all.contains("\x1b[?25h"),
        "Show cursor missing"
    );
    assert!(
        tail.contains("\x1b[?2004l") || all.contains("\x1b[?2004l"),
        "DisableBracketedPaste missing"
    );
}

#[test]
fn pty_inline_no_color_never_enters_alternate_screen() {
    let mut h = Harness::spawn(&["--inline", "--no-color"]);
    assert!(
        h.wait_for_screen("Forseti"),
        "inline initial render missing"
    );
    assert!(
        h.wait_for_screen(">"),
        "textual focus marker missing in no-color mode"
    );
    h.quit_cleanly();
    let text = String::from_utf8_lossy(&h.raw);
    assert!(
        !text.contains("\x1b[?1049h"),
        "inline mode entered alternate screen"
    );
    assert!(
        text.contains("\x1b[?2004l"),
        "inline bracketed paste disable missing"
    );
    assert!(text.contains("\x1b[?25h"), "inline show cursor missing");
}

#[test]
fn invalid_cli_and_help_exit_without_entering_raw_mode() {
    let bad = Command::new(env!("CARGO_BIN_EXE_forseti-tui"))
        .arg("--not-a-flag")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run binary with invalid flag");
    assert_eq!(bad.status.code(), Some(2));
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.contains("Usage: forseti-tui"), "usage missing: {err}");
    assert!(
        !err.as_bytes().contains(&0x1b),
        "invalid CLI emitted ANSI escapes"
    );

    let missing_val = Command::new(env!("CARGO_BIN_EXE_forseti-tui"))
        .arg("--database")
        .stdin(Stdio::null())
        .output()
        .expect("run binary missing flag value");
    assert_eq!(missing_val.status.code(), Some(2));

    let help = Command::new(env!("CARGO_BIN_EXE_forseti-tui"))
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .output()
        .expect("run --help");
    assert_eq!(help.status.code(), Some(0));
    let out = String::from_utf8_lossy(&help.stdout);
    assert!(out.contains("--inline") && out.contains("--no-color") && out.contains("Ctrl+Q"));
    assert!(!out.as_bytes().contains(&0x1b), "help emitted ANSI escapes");
}
