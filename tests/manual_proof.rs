#![cfg(unix)]

use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};

use expectrl::{Expect, Session, process::unix::WaitStatus, session::OsSession};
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
}

impl Harness {
    /// Spawn the TUI against a pre-seeded database directory. The caller's
    /// tempdir must outlive the harness. A wide terminal keeps panel rows
    /// from wrapping mid-word, which would interleave panels in the scrape.
    fn spawn_in(dir: &std::path::Path, extra: &[&str], cols: u16, rows: u16) -> Self {
        let db = dir.join("runtime.redb");
        let settings = dir.join("settings.json");
        let library = dir.join("library.json");
        let bin = env!("CARGO_BIN_EXE_forseti-tui");

        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(format!("stty rows {rows} cols {cols}; exec \"$0\" \"$@\""))
            .arg(bin)
            .arg("--database")
            .arg(&db)
            .arg("--settings")
            .arg(&settings)
            .arg("--library")
            .arg(&library)
            .args(extra)
            .env("HOME", dir)
            .env_remove("TMUX")
            .env_remove("NO_COLOR");

        let mut session = Session::spawn(command).expect("spawn PTY session");
        session.set_expect_timeout(Some(Duration::from_secs(10)));
        let mut h = Self {
            session,
            raw: Vec::new(),
            screen: TermScreen::new(cols as usize, rows as usize),
            cols,
            rows,
            dsr_pos: 0,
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

// ---------------------------------------------------------------------------
// Manual proof: interactive review gates driven through the real TUI frontend
// with real keystrokes, against a seeded runtime database. The test process
// plays the agent (store API) while the TUI plays the human.
// ---------------------------------------------------------------------------

use std::sync::Arc;

use forseti::{
    broker::Broker,
    dispatch::RunServices,
    external::ExternalRuntime,
    model::{
        AgentDefinition, AgentMode, CommandTool, DefaultEffect, NodeKind, Point, PortId,
        ReviewRequirements, RunId, TaskId, Workflow, WorkflowPolicy,
    },
    review::{ReviewAnchor, ReviewId},
    run::Runner,
    store::Store,
    task::MessageAuthor,
};

fn command_tool() -> CommandTool {
    CommandTool {
        name: "echo".into(),
        description: "Echo JSON".into(),
        parameters: serde_json::json!({
            "type":"object",
            "properties":{"value":{"type":"string"}},
            "required":["value"],
            "additionalProperties":false
        }),
        program: "/bin/cat".into(),
        args: Vec::new(),
        working_dir: None,
        timeout_secs: 10,
    }
}

struct Seed {
    store: Arc<Store>,
    run_id: RunId,
    task_id: TaskId,
    review_id: ReviewId,
    thread_a: uuid::Uuid,
    thread_b: uuid::Uuid,
}

async fn seed_review_db(dir: &std::path::Path) -> Seed {
    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    };
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "hello".into(),
        },
        Point::default(),
        None,
    );
    let tool_node = workflow.add_node(
        NodeKind::Tool(command_tool()),
        Point { x: 0.0, y: 100.0 },
        None,
    );
    let agent = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "researcher".into(),
            mode: AgentMode::External,
            system_prompt: "work".into(),
            reviews: ReviewRequirements {
                plan: forseti::model::ReviewMode::Required,
                diff: forseti::model::ReviewMode::Off,
                ..forseti::model::ReviewRequirements::default()
            },
            ..AgentDefinition::default()
        }),
        Point { x: 200.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(NodeKind::TextOutput, Point { x: 400.0, y: 0.0 }, None);
    workflow
        .connect(chat, PortId::Out, agent, PortId::In)
        .unwrap();
    workflow
        .connect(tool_node, PortId::Tools, agent, PortId::Tools)
        .unwrap();
    workflow
        .connect(agent, PortId::Out, output, PortId::In)
        .unwrap();

    let store = Store::open(dir.join("runtime.redb")).unwrap();
    let runner = Runner::new(workflow.clone(), dir.to_path_buf()).unwrap();
    let record = store
        .create_run(None, dir.to_path_buf(), workflow, Some(runner))
        .unwrap();
    let run_id = record.id;
    let broker = Arc::new(Broker::new(store.clone()));
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id,
            dispatcher: broker,
        },
    );
    runtime.pump(run_id).await.unwrap();

    let task = store
        .list_tasks(run_id)
        .unwrap()
        .into_iter()
        .find(|task| task.agent_id == "researcher")
        .expect("researcher task created by pump");
    let task_id = task.id;

    // the agent submits plan v1
    let review = forseti::review::submit_plan(&store, task_id, "line one\nline two\nline three")
        .expect("submit plan v1");
    assert_eq!(review.status, forseti::review::ReviewStatus::Pending);
    let review_id = review.id;

    // thread A stays open; thread B gets an agent reply (answered)
    let opened = forseti::review::open_thread(
        &store,
        review_id,
        ReviewAnchor::PlanLine { line: 2 },
        "expand line two",
    )
    .unwrap();
    let thread_a = opened.threads[0].id;
    let opened = forseti::review::open_thread(
        &store,
        review_id,
        ReviewAnchor::PlanLine { line: 3 },
        "clarify line three",
    )
    .unwrap();
    let thread_b = opened.threads[1].id;
    forseti::review::reply_thread(
        &store,
        review_id,
        thread_b,
        MessageAuthor::Agent,
        "will clarify in v2",
    )
    .unwrap();

    Seed {
        store,
        run_id,
        task_id,
        review_id,
        thread_a,
        thread_b,
    }
}

/// True when some "> " focus marker on this screen line is followed, within
/// the same panel segment (up to the next panel border), by `needle`.
/// Panel-interleaved lines make naive contains() checks false-match.
fn focused_match(line: &str, needle: &str) -> bool {
    line.match_indices("> ").any(|(i, _)| {
        let rest = &line[i + 2..];
        let end = rest.find(['│', '║']).unwrap_or(rest.len());
        rest[..end].contains(needle)
    })
}

/// Press Down until the focused control's marker is immediately followed by
/// `needle` (" > needle"). Safe on borderless lines like the page tab row,
/// where segment-based matching would leak across sibling labels.
fn tab_to(h: &mut Harness, needle: &str, max_tabs: usize) -> bool {
    let marker = format!("> {needle}");
    for _ in 0..max_tabs {
        h.send(b"\x1b[B"); // Down
        let text = h.screen.text();
        if text.lines().any(|line| line.contains(&marker)) {
            return true;
        }
    }
    false
}

/// For rows inside bordered panels whose labels have leading padding
/// (plan line anchors): the marker and needle must share a panel segment.
fn tab_to_row(h: &mut Harness, needle: &str, max_tabs: usize) -> bool {
    for _ in 0..max_tabs {
        h.send(b"\x1b[B"); // Down
        let text = h.screen.text();
        if text.lines().any(|line| focused_match(line, needle)) {
            return true;
        }
    }
    false
}

/// Screen text with all whitespace and box-drawing stripped, so assertions
/// survive mid-word panel wrapping and padding.
fn squash(h: &Harness) -> String {
    h.screen
        .text()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '[' | ']' | '{' | '}' | ':'))
        .collect()
}

#[tokio::test]
async fn manual_proof_interactive_review_gate_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let seed = seed_review_db(dir.path()).await;

    let mut h = Harness::spawn_in(dir.path(), &[], 200, 50);
    assert!(h.wait_for_screen("Forseti"), "initial render missing");

    // Activity page via the focusable page tab row (Ctrl+4 needs CSI-u
    // encoding, so drive the tab button directly)
    assert!(
        tab_to(&mut h, "Activity", 12),
        "could not focus the Activity page tab:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(500);
    println!("=== ACTIVITY PAGE ===\n{}", h.screen.text());

    // Select the seeded run in the run browser
    let short_id = &seed.run_id.0.to_string()[..8];
    assert!(
        tab_to(&mut h, short_id, 20),
        "could not focus the run row:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(500);
    println!("=== RUN SELECTED ===\n{}", h.screen.text());

    // Open the Reviews section
    assert!(
        tab_to(&mut h, "Reviews", 25),
        "could not focus the Reviews section tab:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(500);
    println!("=== REVIEWS SECTION ===\n{}", h.screen.text());

    // Attach the run so review interactions unlock ("Open live run")
    assert!(
        tab_to(&mut h, "Open live run", 25),
        "could not focus Open live run:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(600);
    println!("=== RUN ATTACHED ===\n{}", h.screen.text());

    // Attaching resets the section; return to Reviews
    assert!(
        tab_to(&mut h, "Reviews", 25),
        "could not refocus the Reviews section tab:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(500);
    println!("=== REVIEWS (ATTACHED) ===\n{}", h.screen.text());

    // Activate the version tab: the panel's fallback display shows a review
    // as selected, but tab.selected_review is only set by SelectReview.
    assert!(
        tab_to(&mut h, "Plan v1", 30),
        "could not focus the Plan v1 version tab:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(400);

    // Anchor plan line 1 and open a thread from the TUI composer
    assert!(
        tab_to_row(&mut h, "line one", 30),
        "could not focus plan line 1:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(300);
    println!("=== LINE 1 ANCHORED ===\n{}", h.screen.text());

    // Focus the comment draft input (the enabled "Comment" field, not the
    // disabled button), type, then move Down to the Comment button (Down
    // bypasses the editor, which would swallow Tab) and activate it.
    let mut input_focused = false;
    for _ in 0..30 {
        h.send(b"\x1b[B");
        let text = h.screen.text();
        if text
            .lines()
            .any(|line| focused_match(line, "Comment") && !focused_match(line, "disabled"))
        {
            input_focused = true;
            break;
        }
    }
    assert!(
        input_focused,
        "could not focus the comment draft:\n{}",
        h.screen.text()
    );
    h.send(b"tighten line one");
    h.pump(200);
    h.send(b"\x1b[B"); // Down: input -> Comment button
    h.pump(200);
    h.send(b"\r");
    h.pump(600);
    let text = h.screen.text();
    println!("=== THREAD C OPENED FROM TUI ===\n{text}");
    let flat = squash(&h);
    assert!(
        flat.contains("tightenlineone"),
        "thread opened from the TUI missing:\n{text}"
    );
    assert_eq!(flat.matches("[Open]").count(), 2, "A and C open:\n{text}");
    assert_eq!(flat.matches("[Answered]").count(), 1, "B answered:\n{text}");
    assert_eq!(
        seed.store
            .load_review(seed.review_id)
            .unwrap()
            .threads
            .len(),
        3,
        "store confirms the TUI opened the third thread"
    );

    // The agent replies to thread A through the store; the TUI's 250ms tick
    // picks it up live.
    forseti::review::reply_thread(
        &seed.store,
        seed.review_id,
        seed.thread_a,
        MessageAuthor::Agent,
        "expanded in v2",
    )
    .unwrap();
    h.pump(700);
    let text = h.screen.text();
    println!("=== AGENT REPLY ARRIVED LIVE ===\n{text}");
    let flat = squash(&h);
    assert_eq!(flat.matches("[Open]").count(), 1, "only C open:\n{text}");
    assert_eq!(
        flat.matches("[Answered]").count(),
        2,
        "A and B answered:\n{text}"
    );

    // Approve is refused while threads are unresolved; the footer shows the
    // store's blocking error.
    assert!(
        tab_to_row(&mut h, "Approve", 40),
        "could not focus Approve:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(600);
    let text = h.screen.text();
    println!("=== APPROVE BLOCKED ===\n{text}");
    assert!(
        squash(&h).contains("approveblocked"),
        "expected the blocking error in the footer:\n{text}"
    );
    let still = seed.store.load_review(seed.review_id).unwrap();
    assert_eq!(still.status, forseti::review::ReviewStatus::Pending);

    // Request changes with a decision note.
    let mut note_focused = false;
    for _ in 0..40 {
        h.send(b"\x1b[B");
        let text = h.screen.text();
        if text.lines().any(|line| line.contains("> Decision note")) {
            note_focused = true;
            break;
        }
    }
    assert!(
        note_focused,
        "could not focus the decision note:\n{}",
        h.screen.text()
    );
    h.send(b"revise per threads");
    h.pump(200);
    assert!(
        tab_to_row(&mut h, "Request changes", 40),
        "could not focus Request changes:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(600);
    let changed = seed.store.load_review(seed.review_id).unwrap();
    assert_eq!(
        changed.status,
        forseti::review::ReviewStatus::ChangesRequested
    );
    let task = seed.store.load_task(seed.task_id).unwrap();
    assert!(
        task.messages
            .iter()
            .any(|m| m.author == MessageAuthor::Reviewer && m.body.contains("revise per threads")),
        "feedback reached the agent's task chat"
    );
    println!("=== CHANGES REQUESTED ===\n{}", h.screen.text());

    // The agent submits v2 with every anchored line shifted down by one;
    // threads must re-anchor by text.
    let v2 = forseti::review::submit_plan(
        &seed.store,
        seed.task_id,
        "new first line\nline one\nline two\nline three",
    )
    .unwrap();
    h.pump(700);
    let v2_record = seed.store.load_review(v2.id).unwrap();
    let anchors: Vec<String> = v2_record
        .threads
        .iter()
        .map(|t| format!("{:?}", t.anchor))
        .collect();
    println!("=== V2 SUBMITTED, ANCHORS: {anchors:?} ===");
    assert!(
        anchors.contains(&"PlanLine { line: 2 }".to_owned()),
        "thread C re-anchored 1 -> 2: {anchors:?}"
    );
    assert!(
        anchors.contains(&"PlanLine { line: 3 }".to_owned()),
        "thread A re-anchored 2 -> 3: {anchors:?}"
    );
    assert!(
        anchors.contains(&"PlanLine { line: 4 }".to_owned()),
        "thread B re-anchored 3 -> 4: {anchors:?}"
    );

    // Select the v2 tab in the TUI and confirm the re-anchored threads render.
    assert!(
        tab_to(&mut h, "Plan v2", 40),
        "could not focus the Plan v2 tab:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(600);
    let text = h.screen.text();
    println!("=== V2 SELECTED IN TUI ===\n{text}");
    let flat = squash(&h);
    assert!(flat.contains("PlanLine{line:2}"), "C at line 2:\n{text}");
    assert!(flat.contains("PlanLine{line:3}"), "A at line 3:\n{text}");
    assert!(flat.contains("PlanLine{line:4}"), "B at line 4:\n{text}");

    // Resolving threads is a GUI-only operation in this pass; drive it
    // through the store as the human would from the GUI thread list.
    for thread in &v2_record.threads {
        forseti::review::resolve_thread(&seed.store, v2.id, thread.id).unwrap();
    }
    h.pump(700);
    let text = h.screen.text();
    println!("=== ALL THREADS RESOLVED ===\n{text}");
    let flat = squash(&h);
    assert_eq!(
        flat.matches("[Resolved]").count(),
        3,
        "all resolved:\n{text}"
    );
    assert_eq!(flat.matches("[Open]").count(), 0, "none open:\n{text}");

    // Approve now succeeds from the TUI.
    assert!(
        tab_to_row(&mut h, "Approve", 40),
        "could not focus Approve:\n{}",
        h.screen.text()
    );
    h.send(b"\r");
    h.pump(700);
    let approved = seed.store.load_review(v2.id).unwrap();
    assert_eq!(approved.status, forseti::review::ReviewStatus::Approved);
    let task = seed.store.load_task(seed.task_id).unwrap();
    assert_eq!(task.stage, forseti::task::TaskStage::Active);
    println!("=== APPROVED ===\n{}", h.screen.text());

    h.quit_cleanly();
}
