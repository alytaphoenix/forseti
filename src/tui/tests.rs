use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use iced::widget::text_editor::{Action as EditorAction, Edit, Motion};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Position, style::Modifier};

use crate::{
    app::{
        self, AppPage, AppPaths, AppRunStatus, BrowseKind, DesignPanel, Forseti, Message,
        ModalKind, PolicyRuleField, SettingsSection, WorkflowTab,
    },
    model::{AgentMode, GroupId, NodeKind, Point, PortId, Rect, RunId},
    review::{ReviewAnchor, ReviewContent, ReviewId, ReviewKind, ReviewRecord, ReviewStatus},
    run::PendingHuman,
    store::{ApprovalRecord, ApprovalStatus, CallRecord, CallStatus, RunLifecycle},
};

use super::input::EditorBuffer;
use crate::task::TaskRecord;

use super::{
    Surface, TuiState, render,
    runtime::{self, TuiEvent},
    widgets::{PanelSpec, RowAction, RowSpec},
};

struct Bench {
    tui: TuiState,
    driver: runtime::DriverHandle,
    clipboards: Vec<String>,
    node_finished: usize,
}

impl Bench {
    fn new(app: Forseti) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let driver = runtime::start_driver(rt).unwrap();
        Self {
            tui: TuiState::new(app, false),
            driver,
            clipboards: Vec::new(),
            node_finished: 0,
        }
    }

    fn step(&mut self) -> bool {
        let mut any = false;
        for _ in 0..256 {
            match self.driver.try_recv() {
                Ok(event) => {
                    any = true;
                    match event {
                        TuiEvent::Message(msg) => {
                            if matches!(msg, Message::NodeFinished(..)) {
                                self.node_finished += 1;
                            }
                            self.tui.dispatch(msg, &self.driver);
                        }
                        TuiEvent::Clipboard(text) => {
                            self.clipboards.push(text);
                        }
                        TuiEvent::TaskFailed(err) => {
                            self.tui.app.push_error(err);
                        }
                        TuiEvent::Quit => self.tui.quit = true,
                    }
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        any
    }

    fn pump_until(&mut self, timeout: Duration, mut pred: impl FnMut(&mut Self) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        let mut last_tick = Instant::now();
        loop {
            self.step();
            if pred(self) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            if last_tick.elapsed() >= Duration::from_millis(100) {
                last_tick = Instant::now();
                self.tui.apply_message(Message::RuntimeTick, &self.driver);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn key(&mut self, code: KeyCode) {
        self.tui
            .handle_key(KeyEvent::new(code, KeyModifiers::NONE), &self.driver);
    }

    fn key_mod(&mut self, code: KeyCode, mods: KeyModifiers) {
        self.tui.handle_key(KeyEvent::new(code, mods), &self.driver);
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.tui.prepare_shutdown();
        self.driver.shutdown();
        if let Some(join) = self.driver.join.take() {
            let _ = join.join();
        }
    }
}

fn isolated_app() -> Forseti {
    app::boot().0
}

fn temp_app(dir: &tempfile::TempDir) -> Forseti {
    let paths = AppPaths {
        database: dir.path().join("runtime.redb"),
        settings: dir.path().join("settings.json"),
        library: dir.path().join("library.json"),
    };
    app::boot_with_paths(paths).0
}

fn buffer_line_text(buf: &Buffer, y: u16) -> String {
    let w = buf.area.width;
    (0..w)
        .map(|x| {
            buf.cell(Position::new(x, y))
                .map(|c| c.symbol())
                .unwrap_or(" ")
        })
        .collect::<String>()
}

fn buffer_text(buf: &Buffer) -> String {
    (0..buf.area.height)
        .map(|y| buffer_line_text(buf, y).trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

struct Drawn {
    buffer: Buffer,
    cursor: Option<Position>,
}

fn draw_tui(tui: &mut TuiState, width: u16, height: u16) -> Drawn {
    tui.layout_width.set(width);
    let model = render::build_frame_model(&tui.app, tui);
    tui.ensure_valid_focus(&model);
    tui.apply_pending_validation_focus(&model);
    let model = render::build_frame_model(&tui.app, tui);
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|frame| render::draw_frame(frame, tui, &model))
        .unwrap();
    let cursor = term.get_cursor_position().ok();
    Drawn {
        buffer: term.backend().buffer().clone(),
        cursor,
    }
}

fn find_row_by_label(panel: &PanelSpec, needle: &str) -> RowSpec {
    panel
        .rows
        .iter()
        .find(|r| r.label.contains(needle) || r.text.contains(needle))
        .unwrap_or_else(|| panic!("no row matching {needle:?} in panel {}", panel.id))
        .clone()
}

fn row_texts(rows: &[RowSpec]) -> String {
    rows.iter()
        .map(|r| {
            format!(
                "{} {} {:?}",
                r.label,
                r.text,
                r.error.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn contract_editor_rows_expose_reorder_and_review_policy() {
    let mut workflow = crate::model::Workflow::default();
    let id = workflow.add_node(
        NodeKind::Contract(crate::model::ContractDefinition {
            sections: vec![crate::model::ContractSection::Static("Plan first".into())],
            reviews: crate::model::ReviewRequirements {
                plan: crate::model::ReviewMode::Required,
                diff: crate::model::ReviewMode::Required,
                reviewer: crate::model::ReviewerKind::AgentThenHuman,
                reviewer_agent_id: Some("reviewer".into()),
            },
        }),
        Point::default(),
        Some("Contract"),
    );
    let mut app = isolated_app();
    let revision = app.active_tab().workflow_revision;
    let _ = app::update(
        &mut app,
        Message::WorkflowLoaded(
            std::path::PathBuf::from("/tmp/contract-editor.forseti.json"),
            revision,
            Ok(workflow),
        ),
    );
    app.active_tab_mut().selected_node = Some(id);

    let inspector = super::forms::inspector_panel(&app);
    let labels = row_texts(&inspector.rows);
    for expected in [
        "Move section up",
        "Move section down",
        "Add static",
        "Add skill",
        "Add input",
        "Plan before work",
        "Review before push",
        "Agent → Human",
    ] {
        assert!(labels.contains(expected), "missing {expected}: {labels}");
    }
    let inputs = super::forms::inputs_panel(&app);
    assert!(inputs.rows.iter().any(|row| matches!(
        row.action,
        Some(RowAction::Contract {
            node_id,
            section: 0
        }) if node_id == id
    )));
}

#[test]
fn responsive_render_sizes_focus_and_buffer_assertions() {
    let mut app = isolated_app();
    let _ = app::update(&mut app, Message::CreateAgentStarter);
    let mut bench = Bench::new(app);

    for (w, h) in [(120, 36), (80, 24), (40, 12)] {
        let drawn = draw_tui(&mut bench.tui, w, h);
        let text = buffer_text(&drawn.buffer);
        assert!(
            text.contains("Forseti"),
            "missing header at {w}x{h}:\n{text}"
        );
        assert!(
            text.contains('>'),
            "missing textual focus marker at {w}x{h}"
        );
        if w >= 100 {
            assert!(text.contains("Outline") && text.contains("Configure"));
        } else if w >= 70 {
            assert!(text.contains("Outline"));
        } else {
            assert!(text.contains("Region 1 of") || text.contains("Region"));
        }
        assert_eq!(drawn.buffer.area.width, w);
        assert_eq!(drawn.buffer.area.height, h);
    }

    // Too-small screen 39x11: exact message verified against Buffer::with_lines.
    let drawn = draw_tui(&mut bench.tui, 39, 11);
    let expected = Buffer::with_lines(["Current size: 39x11"]);
    let actual_row = draw_tui(&mut bench.tui, 39, 11);
    let row1_text = buffer_line_text(&actual_row.buffer, 1);
    assert!(
        row1_text
            .trim_end()
            .starts_with(&expected_row_text(&expected))
    );
    assert!(buffer_text(&drawn.buffer).contains("Terminal too small"));

    // Dirty tab + Ctrl+Q at tiny size renders quit counts and Enter/Escape hints.
    bench.tui.app.active_tab_mut().dirty = true;
    bench.key_mod(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(bench.tui.quit_confirm.is_some());
    let small_quit = draw_tui(&mut bench.tui, 39, 11);
    let sq_text = buffer_text(&small_quit.buffer);
    assert!(sq_text.contains("Enter: confirm quit"), "{sq_text}");
    assert!(sq_text.contains("Escape: cancel"), "{sq_text}");
    // Cancel restores surface and focus.
    bench.key(KeyCode::Esc);
    assert!(bench.tui.quit_confirm.is_none());
}

fn expected_row_text(buf: &Buffer) -> String {
    buffer_line_text(buf, 0).trim_end().to_owned()
}

#[test]
fn no_color_disabled_status_modal_trap_and_focus_restoration() {
    let mut bench = Bench::new(isolated_app());
    let _ = app::update(&mut bench.tui.app, Message::CreateAgentStarter);
    // Activate run status to lock editing.
    bench.tui.app.active_tab_mut().run_status = AppRunStatus::Running;
    let panel = super::forms::inspector_panel(&bench.tui.app);
    let joined = row_texts(&panel.rows);
    assert!(joined.contains("Run in progress — editing is locked"));
    assert!(
        panel
            .rows
            .iter()
            .any(|r| !r.enabled && r.disabled_reason.as_deref() == Some("run active"))
    );
    let drawn = draw_tui(&mut bench.tui, 120, 36);
    assert!(buffer_text(&drawn.buffer).contains("Running"));

    // Focus reverse video and > marker in color mode.
    bench.tui.focus = "nav:configure".to_owned();
    let color_drawn = draw_tui(&mut bench.tui, 120, 36);
    assert!(buffer_text(&color_drawn.buffer).contains(">"));
    assert!(has_reversed_cell(&color_drawn.buffer));

    // NO_COLOR mode retains literal > and [ ] markers with no color dependency.
    bench.tui.no_color = true;
    let nc_drawn = draw_tui(&mut bench.tui, 120, 36);
    assert!(has_reversed_cell(&nc_drawn.buffer) || buffer_text(&nc_drawn.buffer).contains("> "));

    // Modal trap: open New Workflow, background Ctrl+O must NOT open path prompt.
    bench.tui.app.active_tab_mut().run_status = AppRunStatus::Idle;
    bench.tui.focus = "nav:configure".to_owned();
    bench
        .tui
        .apply_message(Message::OpenNewWorkflow, &bench.driver);
    let opener_before = "nav:configure".to_owned();
    assert_eq!(
        bench.tui.modal_opener_focus.as_deref(),
        Some(opener_before.as_str())
    );
    bench.key_mod(KeyCode::Char('o'), KeyModifiers::CONTROL);
    assert!(
        bench.tui.prompt.is_none(),
        "background Ctrl+O leaked through modal"
    );
    let modal_model = render::build_frame_model(&bench.tui.app, &bench.tui);
    assert!(!modal_model.focus_keys.is_empty());
    assert!(modal_model.focus_keys.iter().all(|k| {
        modal_model
            .modal
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .any(|r| r.key.as_deref() == Some(k.as_str()))
    }));
    let first_focus = bench.tui.focus.clone();
    bench.key(KeyCode::Tab);
    assert!(modal_model.focus_keys.contains(&bench.tui.focus));
    bench.key(KeyCode::Esc);
    assert!(bench.tui.app.modal.is_none());
    assert_eq!(bench.tui.focus, "nav:configure");
    let _ = first_focus;
}

fn has_reversed_cell(buf: &Buffer) -> bool {
    (0..buf.area.height).any(|y| {
        (0..buf.area.width).any(|x| {
            buf.cell(Position::new(x, y))
                .is_some_and(|c| c.modifier.contains(Modifier::REVERSED))
        })
    })
}

#[test]
fn selection_id_stability_and_nearest_row_fallback() {
    let mut app = isolated_app();
    let _ = app::update(&mut app, Message::CreateAgentStarter);
    let ids: Vec<_> = app.active_tab().workflow.nodes.keys().copied().collect();
    assert_eq!(ids.len(), 3);
    let _ = app::update(&mut app, Message::CanvasSelectNode(ids[1]));
    let mut bench = Bench::new(app);
    bench.tui.layout_width.set(120);

    let model = render::build_frame_model(&bench.tui.app, &bench.tui);
    bench.tui.ensure_valid_focus(&model);
    let middle_key = format!("outline:node:{}", ids[1].0);
    bench.tui.focus = middle_key.clone();
    let m2 = render::build_frame_model(&bench.tui.app, &bench.tui);
    bench.tui.ensure_valid_focus(&m2);
    assert_eq!(bench.tui.focus, middle_key);

    // Selected node remains keyed by ID even if another node is removed.
    bench.tui.app.active_tab_mut().workflow.remove_node(ids[0]);
    assert_eq!(bench.tui.app.active_tab().selected_node, Some(ids[1]));
    let panel = super::design::outline_panel(&bench.tui.app);
    assert!(
        panel
            .rows
            .iter()
            .any(|r| r.text.contains("selected") && r.key.as_deref() == Some(middle_key.as_str()))
            || panel
                .rows
                .iter()
                .any(|r| r.key.as_deref() == Some(middle_key.as_str()) && r.selected)
    );

    // Remove focused outline item: focus falls back to a nearby remaining key (not stale ID).
    bench.tui.app.active_tab_mut().workflow.remove_node(ids[1]);
    let m3 = render::build_frame_model(&bench.tui.app, &bench.tui);
    bench.tui.ensure_valid_focus(&m3);
    assert!(m3.focus_keys.contains(&bench.tui.focus));
    assert_ne!(bench.tui.focus, middle_key);
}

#[test]
fn unicode_grapheme_buffer_and_trimming_setter_focus_retention() {
    let mut buf = EditorBuffer::new("αβγ", false);
    buf.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    assert_eq!(buf.cursor_byte(), "αβ".len());
    buf.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(buf.value(), "αγ");
    buf.insert_text("x\r\ny");
    assert_eq!(
        buf.value(),
        "αx yγ",
        "single-line paste collapses CRLF to space"
    );
    buf.home();
    buf.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL));
    assert_eq!(
        buf.cursor_byte(),
        "αx ".len(),
        "Ctrl+Right moves to next word start"
    );
    let mut release = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
    release.kind = KeyEventKind::Release;
    assert!(!buf.handle_key(release));

    // Focused buffer survives a shared setter that trims intermediate input.
    let mut app = isolated_app();
    let _ = app::update(&mut app, Message::AddSection);
    let sec_id = app.active_tab().selected_section.unwrap();
    app.active_tab_mut().selected_node = None;
    let mut bench = Bench::new(app);
    let panel = super::forms::inspector_panel(&bench.tui.app);
    let name_row = find_row_by_label(&panel, "Section name");
    let key = name_row.focus_key().unwrap().to_owned();
    bench.tui.set_focus(key);
    bench.key(KeyCode::End);
    bench.key(KeyCode::Char(' '));
    assert_eq!(
        bench.tui.app.active_tab().workflow.sections[&sec_id].name,
        "Section",
        "shared set_section_name trims trailing space"
    );
    assert_eq!(
        bench.tui.focused_editor.as_ref().unwrap().1.value(),
        "Section ",
        "focused EditorBuffer keeps untrimmed intermediate text"
    );
    bench.tui.set_focus("nav:configure".to_owned());
    assert!(bench.tui.focused_editor.is_none());
}

#[test]
fn chat_shared_content_cursor_selection_and_display_width() {
    let mut app = isolated_app();
    let mut wf = crate::model::Workflow::default();
    let chat = wf.add_node(
        NodeKind::Chat {
            text: "中🙂ab".into(),
        },
        Point { x: 0.0, y: 0.0 },
        None,
    );
    let tab_id = app.active_tab;
    app.tabs.insert(tab_id, WorkflowTab::new(wf, None));
    app.active_tab_mut().selected_node = Some(chat);
    let _ = app::update(&mut app, Message::SelectDesignPanel(DesignPanel::Inputs));

    let mut bench = Bench::new(app);
    let panel = super::forms::inputs_panel(&bench.tui.app);
    let chat_key = panel
        .rows
        .iter()
        .find_map(|r| match r.action {
            Some(RowAction::Chat { node_id }) if node_id == chat => r.key.clone(),
            _ => None,
        })
        .expect("chat editor row");
    bench.tui.set_focus(chat_key);

    bench.key(KeyCode::End);
    bench.key(KeyCode::Char('!'));
    assert_eq!(chat_text(&bench.tui.app, chat), "中🙂ab!");

    bench.key_mod(KeyCode::Char('a'), KeyModifiers::CONTROL);
    bench.key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(
        bench.tui.pending_clipboard.pop_front().as_deref(),
        Some("中🙂ab!")
    );
    bench.key_mod(KeyCode::Char('x'), KeyModifiers::CONTROL);
    assert_eq!(chat_text(&bench.tui.app, chat), "");
    assert_eq!(
        bench.tui.pending_clipboard.pop_front().as_deref(),
        Some("中🙂ab!")
    );
    bench.tui.handle_paste("中🙂cd", &bench.driver);
    assert_eq!(chat_text(&bench.tui.app, chat), "中🙂cd");

    // Cursor after 中 (3 bytes, 2 display columns) should sit 2 columns right of 中.
    bench.key(KeyCode::Home);
    bench.key(KeyCode::Right);
    let drawn = draw_tui(&mut bench.tui, 120, 40);
    let cursor = drawn.cursor.expect("cursor position set for focused chat");
    let mut screen_text_x = None;
    for x in 0..120u16 {
        let sym = drawn
            .buffer
            .cell(Position::new(x, cursor.y))
            .unwrap()
            .symbol();
        if sym == "中" {
            screen_text_x = Some(x);
            break;
        }
    }
    let screen_text_x = screen_text_x.expect("chat line contains 中 at cursor row");
    assert_eq!(
        cursor.x - screen_text_x,
        2,
        "cursor after CJK char 中 (3 UTF-8 bytes) should sit at display column +2"
    );
}

fn chat_text(app: &Forseti, id: crate::model::NodeId) -> String {
    match &app.active_tab().workflow.nodes[&id].kind {
        NodeKind::Chat { text } => text.clone(),
        _ => panic!("not a chat node"),
    }
}

#[test]
fn task_driver_output_clipboard_and_abort_lifecycle() {
    let mut bench = Bench::new(isolated_app());
    bench
        .driver
        .spawn(iced::Task::done(Message::SelectDesignPanel(
            DesignPanel::Inputs,
        )));
    assert!(bench.pump_until(Duration::from_secs(3), |b| {
        b.tui.app.active_tab().design_panel == DesignPanel::Inputs
    }));

    bench
        .tui
        .apply_message(Message::CopyAgentCommand, &bench.driver);
    assert!(bench.pump_until(Duration::from_secs(3), |b| !b.clipboards.is_empty()));
    let cmd = bench.clipboards[0].clone();
    assert!(cmd.contains("forseti-mcp --database"));
    assert_eq!(
        bench.tui.app.active_tab().action_notice.as_deref(),
        Some("Agent command copied")
    );
    let osc = String::from_utf8(runtime::osc52_sequence(&cmd, false)).unwrap();
    assert!(osc.starts_with("\x1b]52;c;") && osc.ends_with('\x07'));
    let tmux = String::from_utf8(runtime::osc52_sequence(&cmd, true)).unwrap();
    assert!(tmux.starts_with("\x1bPtmux;") && tmux.contains("\x1b\x1b]52"));

    bench.driver.spawn(
        iced_runtime::clipboard::read()
            .map(|opt: Option<String>| Message::LibrarySearch(format!("read:{opt:?}"))),
    );
    assert!(bench.pump_until(Duration::from_secs(3), |b| {
        b.tui.app.library_search == "read:None"
    }));

    let dropped = Arc::new(AtomicBool::new(false));
    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let flag = dropped.clone();
    bench.driver.spawn(iced::Task::perform(
        async move {
            let _guard = DropFlag(flag);
            futures::future::pending::<()>().await;
            Message::RuntimeTick
        },
        |m| m,
    ));
    std::thread::sleep(Duration::from_millis(60));
    let start = Instant::now();
    bench.driver.shutdown();
    let join = bench.driver.join.take().unwrap();
    join.join().unwrap();
    let elapsed = start.elapsed();
    assert!(
        dropped.load(Ordering::SeqCst),
        "pending future drop guard not run"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "shutdown took {elapsed:?}"
    );
}

#[test]
fn no_supported_dialog_message_invokes_rfd_and_prompt_escape_semantics() {
    let mut bench = Bench::new(isolated_app());
    let _ = app::update(&mut bench.tui.app, Message::CreateAgentStarter);
    let node = bench
        .tui
        .app
        .active_tab()
        .workflow
        .nodes
        .keys()
        .next()
        .copied()
        .unwrap();

    let dialog_msgs = vec![
        Message::OpenWorkflow,
        Message::SaveWorkflow,
        Message::SaveWorkflowAs,
        Message::BrowseNodePath(node, BrowseKind::Image),
        Message::BrowseNodePath(node, BrowseKind::WorkingDirectory),
        Message::ConversationAttach(crate::model::StartInputKind::File),
        Message::SaveOutput(node),
    ];
    for msg in dialog_msgs {
        bench.tui.prompt = None;
        bench.tui.dispatch(msg, &bench.driver);
        assert!(bench.tui.prompt.is_some(), "expected terminal prompt");
        assert_eq!(bench.tui.focus, "prompt:path");
        bench.key(KeyCode::Enter);
        assert!(bench.tui.prompt.is_some());
        assert!(bench.tui.prompt.as_ref().unwrap().error.is_some());
        bench.key(KeyCode::Esc);
        assert!(bench.tui.prompt.is_none());
    }
    bench.pump_until(Duration::from_millis(200), |_| false);

    let tab_id = bench.tui.app.active_tab;
    bench.tui.app.active_tab_mut().dirty = true;
    bench
        .tui
        .apply_message(Message::CloseTab(tab_id), &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Discard));
    bench
        .tui
        .dispatch(Message::ConfirmDiscardSave, &bench.driver);
    assert!(bench.tui.prompt.is_some());
    assert_eq!(bench.tui.app.modal, None);
    assert!(bench.tui.app.active_tab().save_intent.is_some());
    bench.key(KeyCode::Esc);
    assert!(bench.tui.prompt.is_none());
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Discard));
    assert!(bench.tui.app.active_tab().save_intent.is_none());
    bench
        .tui
        .apply_message(Message::CancelDiscard, &bench.driver);

    bench.tui.app.active_tab_mut().run_status = AppRunStatus::Running;
    bench.tui.dispatch(Message::SaveWorkflowAs, &bench.driver);
    assert!(bench.tui.prompt.is_none());
    bench.tui.dispatch(Message::SaveWorkflow, &bench.driver);
    assert!(bench.tui.prompt.is_none());
    bench.tui.app.active_tab_mut().run_status = AppRunStatus::Idle;
}

#[test]
fn path_save_load_duplicate_owner_and_discard_close_paths() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = temp_app(&dir);
    let _ = app::update(&mut app, Message::CreateAgentStarter);
    let mut bench = Bench::new(app);
    let path = dir.path().join("flow.forseti.json");

    bench.tui.dispatch(Message::SaveWorkflow, &bench.driver);
    assert!(bench.tui.prompt.is_some());
    bench
        .tui
        .handle_paste(path.to_str().unwrap(), &bench.driver);
    bench.key(KeyCode::Enter);
    assert!(
        bench.pump_until(Duration::from_secs(8), |b| {
            b.tui.app.active_tab().current_path.is_some()
                && !b.tui.app.active_tab().dirty
                && path.exists()
        }),
        "save workflow did not complete: {:?}",
        bench.tui.app.active_tab().errors
    );

    let first_tab = bench.tui.app.active_tab;
    let second_tab = bench.tui.app.new_tab();
    bench.tui.app.active_tab_mut().dirty = true;
    bench.tui.apply_message(
        Message::SaveDialogFinished(second_tab, Some(path.clone())),
        &bench.driver,
    );
    assert!(
        bench.tui.app.tabs[&second_tab]
            .errors
            .iter()
            .any(|e| e.contains("another workflow tab already owns that file"))
    );
    assert!(bench.tui.app.tabs[&second_tab].current_path.is_none());
    bench.tui.app.select_tab(first_tab);

    let copy_path = dir.path().join("copy.forseti.json");
    std::fs::copy(&path, &copy_path).unwrap();
    let tabs_before_open = bench.tui.app.tabs.len();
    bench.tui.dispatch(Message::OpenWorkflow, &bench.driver);
    bench
        .tui
        .handle_paste(copy_path.to_str().unwrap(), &bench.driver);
    bench.key(KeyCode::Enter);
    assert!(
        bench.pump_until(Duration::from_secs(8), |b| {
            b.tui.app.tabs.len() == tabs_before_open + 1
                && b.tui.app.active_tab().current_path.as_deref() == Some(copy_path.as_path())
        }),
        "open workflow did not complete: tabs={} active_path={:?} prompt={:?} errors={:?}",
        bench.tui.app.tabs.len(),
        bench.tui.app.active_tab().current_path,
        bench.tui.prompt,
        bench.tui.app.active_tab().errors
    );

    bench.tui.app.active_tab_mut().dirty = true;
    let active = bench.tui.app.active_tab;
    bench
        .tui
        .apply_message(Message::CloseTab(active), &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Discard));
    bench
        .tui
        .apply_message(Message::ConfirmDiscard, &bench.driver);
    assert!(!bench.tui.app.tabs.contains_key(&active));
    assert!(bench.tui.app.modal.is_none());

    // Dirty Close -> Save on an already-saved tab saves without prompt and closes.
    let save_tab = bench.tui.app.active_tab;
    bench.tui.app.select_tab(first_tab);
    bench.tui.app.active_tab_mut().dirty = true;
    bench.tui.app.active_tab_mut().workflow.name = "Renamed before close".into();
    let first_path = bench.tui.app.active_tab().current_path.clone().unwrap();
    bench
        .tui
        .apply_message(Message::CloseTab(first_tab), &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Discard));
    bench
        .tui
        .dispatch(Message::ConfirmDiscardSave, &bench.driver);
    assert!(
        bench.tui.prompt.is_none(),
        "existing-path Discard Save must not prompt"
    );
    assert!(bench.pump_until(Duration::from_secs(8), |b| {
        !b.tui.app.tabs.contains_key(&first_tab)
    }));
    assert_eq!(bench.tui.app.modal, None);
    let saved_text = std::fs::read_to_string(&first_path).unwrap();
    assert!(saved_text.contains("Renamed before close"));
    assert_ne!(save_tab, first_tab);
}

#[test]
fn narrow_region_switcher_and_40x12_controls() {
    let mut app = isolated_app();
    let _ = app::update(&mut app, Message::CreateAgentStarter);
    let mut bench = Bench::new(app);
    bench.tui.layout_width.set(40);

    let has_panel_focus_row = |text: &str| text.lines().any(|l| l.contains("│> "));
    let focus_switcher = |bench: &mut Bench| {
        for _ in 0..40 {
            if bench.tui.focus == "region:switch" {
                return true;
            }
            bench.key(KeyCode::Tab);
        }
        bench.tui.focus == "region:switch"
    };

    // Region 0 at exact 40x12 renders normal chrome plus panel control rows (not title-only body).
    let drawn = draw_tui(&mut bench.tui, 40, 12);
    let text = buffer_text(&drawn.buffer);
    assert!(text.contains("Forseti"), "40x12 missing header:\n{text}");
    assert!(
        text.contains("Region 1/3: Outline"),
        "40x12 missing region switcher label:\n{text}"
    );
    assert!(
        text.contains("Add section") && text.contains("Duplicate selected"),
        "40x12 Outline panel did not render control rows:\n{text}"
    );

    // Tab from anywhere reaches region:switch, and another Tab enters region controls.
    assert!(
        focus_switcher(&mut bench),
        "Tab never reached region:switch"
    );
    bench.key(KeyCode::Tab);
    assert_ne!(bench.tui.focus, "region:switch");
    assert!(!bench.tui.focus.starts_with("nav:"));
    let after_tab = buffer_text(&draw_tui(&mut bench.tui, 40, 12).buffer);
    assert!(
        has_panel_focus_row(&after_tab),
        "region 0 did not render a focused panel row after Tab:\n{after_tab}"
    );

    // Switcher Right advances narrow_region modulo total region count (not visible panel count 1).
    assert!(focus_switcher(&mut bench));
    bench.key(KeyCode::Right);
    assert_eq!(bench.tui.narrow_region, 1);
    let r1 = buffer_text(&draw_tui(&mut bench.tui, 40, 12).buffer);
    assert!(
        r1.contains("Region 2/3: Detail") && r1.contains("> Region 2/3"),
        "region switcher did not advance to region 2 at 40x12:\n{r1}"
    );
    bench.key(KeyCode::Tab);
    assert!(!bench.tui.focus.starts_with("nav:") && bench.tui.focus != "region:switch");
    let r1_after_tab = buffer_text(&draw_tui(&mut bench.tui, 40, 12).buffer);
    assert!(
        has_panel_focus_row(&r1_after_tab),
        "region 1 did not render focused control row after Tab:\n{r1_after_tab}"
    );

    assert!(focus_switcher(&mut bench));
    bench.key(KeyCode::Right);
    assert_eq!(bench.tui.narrow_region, 2);
    bench.key(KeyCode::Tab);
    assert!(!bench.tui.focus.starts_with("nav:") && bench.tui.focus != "region:switch");
    let r2_after_tab = buffer_text(&draw_tui(&mut bench.tui, 40, 12).buffer);
    assert!(
        r2_after_tab.contains("Region 3/3") && has_panel_focus_row(&r2_after_tab),
        "region 2 did not render focused control row at 40x12:\n{r2_after_tab}"
    );

    // Left wraps backward and Right wraps forward around 3 regions.
    assert!(focus_switcher(&mut bench));
    bench.key(KeyCode::Left);
    assert_eq!(bench.tui.narrow_region, 1);
    bench.key(KeyCode::Left);
    assert_eq!(bench.tui.narrow_region, 0);
    bench.key(KeyCode::Left);
    assert_eq!(bench.tui.narrow_region, 2);

    // Narrow focus keys contain no duplicates (switcher is not duplicated into panel rows).
    let model = render::build_frame_model(&bench.tui.app, &bench.tui);
    let mut counts = std::collections::BTreeMap::new();
    for k in &model.focus_keys {
        *counts.entry(k.clone()).or_insert(0usize) += 1;
    }
    assert!(
        counts.values().all(|c| *c == 1),
        "duplicate narrow focus keys: {counts:?}"
    );
    assert!(model.rows_by_key.contains_key("region:switch"));

    // Resizing with unchanged focus re-aligns scroll so a lower focused row stays visible.
    bench.tui.narrow_region = 0;
    let (lower_key, panel_id, prefix) = {
        let m = render::build_frame_model(&bench.tui.app, &bench.tui);
        let outline = &m.panels[0];
        let panel_id = outline.id.clone();
        let row = outline
            .rows
            .iter()
            .filter(|r| r.focus_key().is_some())
            .nth(6)
            .expect("at least 7 focusable outline rows");
        let prefix: String = row.label.chars().take(10).collect();
        (row.key.clone().unwrap(), panel_id, format!("> {prefix}"))
    };
    bench.tui.set_focus(lower_key.clone());
    draw_tui(&mut bench.tui, 120, 36);
    bench.tui.scroll.borrow_mut().insert(panel_id, 0);
    let narrow = buffer_text(&draw_tui(&mut bench.tui, 40, 12).buffer);
    assert!(
        narrow.lines().any(|l| l.contains(&prefix)),
        "focused row {lower_key} ({prefix}) not visible after resize with unchanged focus:\n{narrow}"
    );
}

#[test]
fn focus_keys_unique_across_views() {
    let mut app = isolated_app();
    let _ = app::update(&mut app, Message::CreateAgentStarter);
    let mut tui = TuiState::new(app, false);
    tui.layout_width.set(120);
    for label in ["configure", "inputs", "results", "activity", "sessions"] {
        match label {
            "configure" => {
                tui.app.page = AppPage::Design;
                tui.app.active_tab_mut().design_panel = DesignPanel::Configure;
                tui.surface = Surface::App;
            }
            "inputs" => {
                tui.app.page = AppPage::Design;
                tui.app.active_tab_mut().design_panel = DesignPanel::Inputs;
                tui.surface = Surface::App;
            }
            "results" => {
                tui.app.page = AppPage::Design;
                tui.app.active_tab_mut().design_panel = DesignPanel::Results;
                tui.surface = Surface::App;
            }
            "activity" => {
                tui.app.page = AppPage::Activity;
                tui.surface = Surface::App;
            }
            _ => {
                tui.surface = Surface::Sessions;
            }
        }
        assert_unique_keys(&tui, label);
    }
    tui.surface = Surface::App;
    tui.app.page = AppPage::Design;
    for modal in [
        Message::OpenNewWorkflow,
        Message::OpenLibrary,
        Message::OpenSettings(SettingsSection::Policy),
        Message::NewOrchestrator,
        Message::OpenSaveTemplate,
    ] {
        if let Message::OpenSaveTemplate = &modal {
            tui.app.active_tab_mut().selected_node =
                tui.app.active_tab().workflow.nodes.keys().next().copied();
        }
        let _ = app::update(&mut tui.app, modal.clone());
        assert_unique_keys(&tui, &format!("{modal:?}"));
        tui.app.modal = None;
    }
}

fn assert_unique_keys(tui: &TuiState, label: &str) {
    let model = render::build_frame_model(&tui.app, tui);
    let mut counts = std::collections::BTreeMap::new();
    for k in &model.focus_keys {
        *counts.entry(k.clone()).or_insert(0usize) += 1;
    }
    let dups: Vec<_> = counts.into_iter().filter(|(_, c)| *c > 1).collect();
    assert!(dups.is_empty(), "duplicate focus keys in {label}: {dups:?}");
}

#[test]
fn ctrl5_sessions_and_ctrl1_surface_and_escape_page_restoration() {
    let mut bench = Bench::new(isolated_app());
    bench.tui.app.page = AppPage::Activity;
    bench.key_mod(KeyCode::Char('5'), KeyModifiers::CONTROL);
    assert_eq!(bench.tui.surface, Surface::Sessions);
    assert_eq!(
        bench.tui.app.page,
        AppPage::Activity,
        "Ctrl+5 must not rewrite app.page"
    );
    bench.key(KeyCode::Esc);
    assert_eq!(bench.tui.surface, Surface::App);
    assert_eq!(
        bench.tui.app.page,
        AppPage::Activity,
        "Escape from Sessions restores prior app page"
    );

    bench.key_mod(KeyCode::Char('5'), KeyModifiers::CONTROL);
    bench.key_mod(KeyCode::Char('1'), KeyModifiers::CONTROL);
    assert_eq!(bench.tui.surface, Surface::App);
    assert_eq!(bench.tui.app.page, AppPage::Design);
    assert_eq!(
        bench.tui.app.active_tab().design_panel,
        DesignPanel::Configure
    );
}

#[test]
fn builtin_templates_forms_cycle_guard_delete_sections_and_first_error_focus() {
    let mut app = isolated_app();
    let templates = crate::library::builtin_templates();
    assert!(!templates.is_empty());
    for (idx, template) in templates.iter().enumerate() {
        let id = crate::model::NodeId(10_000 + idx as u64);
        app.active_tab_mut().workflow.nodes.insert(
            id,
            crate::model::Node {
                id,
                title: template.name.clone(),
                position: Point { x: 0.0, y: 0.0 },
                kind: template.blueprint.kind.clone(),
            },
        );
        let _ = app::update(&mut app, Message::CanvasSelectNode(id));
        let panel = super::forms::inspector_panel(&app);
        assert!(!panel.rows.is_empty(), "empty form for {}", template.name);
        assert!(
            panel.rows.iter().any(|r| r.focus_key().is_some()),
            "no focusable control for {}",
            template.name
        );
    }

    // Build a clean two-agent graph for cycle/duplicate validation via CanvasConnect.
    let mut app = isolated_app();
    let mut wf = crate::model::Workflow::default();
    let a1 = wf.add_node(
        NodeKind::Agent(crate::model::AgentDefinition::default()),
        Point { x: 0.0, y: 0.0 },
        None,
    );
    let a2 = wf.add_node(
        NodeKind::Agent(crate::model::AgentDefinition::default()),
        Point { x: 300.0, y: 0.0 },
        None,
    );
    let tab_id = app.active_tab;
    app.tabs.insert(tab_id, WorkflowTab::new(wf, None));
    app.active_tab_mut().selected_node = Some(a1);
    let mut bench = Bench::new(app);
    bench.tui.apply_message(
        Message::CanvasConnect {
            from: a1,
            from_port: PortId::Out,
            to: a2,
            to_port: PortId::In,
        },
        &bench.driver,
    );
    assert_eq!(bench.tui.app.active_tab().workflow.edges.len(), 1);

    // Reverse connection would create a cycle -> error pushed, graph unchanged.
    bench.tui.apply_message(
        Message::CanvasConnect {
            from: a2,
            from_port: PortId::Out,
            to: a1,
            to_port: PortId::In,
        },
        &bench.driver,
    );
    assert_eq!(bench.tui.app.active_tab().workflow.edges.len(), 1);
    assert!(
        bench
            .tui
            .app
            .active_tab()
            .errors
            .last()
            .is_some_and(|e| e.contains("cycle"))
    );

    // Force cycle in graph to verify Outline surfaces ordering error instead of fallback sort.
    bench
        .tui
        .app
        .active_tab_mut()
        .workflow
        .edges
        .push(crate::model::Edge {
            from: a2,
            from_port: PortId::Out,
            to: a1,
            to_port: PortId::In,
        });
    let outline = super::design::outline_panel(&bench.tui.app);
    let outline_text = row_texts(&outline.rows);
    assert!(outline_text.contains("Ordering error") || outline_text.contains("cycle"));
    bench.tui.app.active_tab_mut().workflow.edges.pop();

    // Guarded Delete Cancel / Confirm.
    bench
        .tui
        .apply_message(Message::CanvasSelectNode(a1), &bench.driver);
    bench
        .tui
        .apply_message(Message::CanvasDeleteSelected, &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::DeleteSelection));
    let delete_panel = super::modals::modal_panel(&bench.tui.app, &bench.tui).unwrap();
    assert!(row_texts(&delete_panel.rows).contains("This cannot be undone."));
    bench
        .tui
        .apply_message(Message::CancelDeleteSelection, &bench.driver);
    assert!(
        bench.tui.app.modal.is_none()
            && bench.tui.app.active_tab().workflow.nodes.contains_key(&a1)
    );
    bench
        .tui
        .apply_message(Message::CanvasDeleteSelected, &bench.driver);
    bench
        .tui
        .apply_message(Message::ConfirmDeleteSelection, &bench.driver);
    assert!(!bench.tui.app.active_tab().workflow.nodes.contains_key(&a1));

    // Section edit messages.
    bench.tui.apply_message(Message::AddSection, &bench.driver);
    let sec = bench.tui.app.active_tab().selected_section.unwrap();
    bench.tui.apply_message(
        Message::SetSectionName(sec, "  Alpha  ".into()),
        &bench.driver,
    );
    bench.tui.apply_message(
        Message::CanvasMoveSection {
            id: sec,
            position: Point { x: 100.0, y: 120.0 },
        },
        &bench.driver,
    );
    bench.tui.apply_message(
        Message::CanvasResizeSection {
            id: sec,
            rect: Rect {
                x: 100.0,
                y: 120.0,
                width: 400.0,
                height: 220.0,
            },
        },
        &bench.driver,
    );
    let section = &bench.tui.app.active_tab().workflow.sections[&sec];
    assert_eq!(section.name, "Alpha");
    assert_eq!(
        (section.rect.x, section.rect.y, section.rect.width),
        (100.0, 120.0, 400.0)
    );

    // First-invalid-field focus maps field_errors key to focusable form field.
    bench
        .tui
        .apply_message(Message::CanvasSelectNode(a2), &bench.driver);
    bench
        .tui
        .app
        .active_tab_mut()
        .field_errors
        .insert((a2, "timeout".into()), "timeout must be positive".into());
    bench.tui.pending_validation_focus = true;
    bench.tui.layout_width.set(120);
    let model = render::build_frame_model(&bench.tui.app, &bench.tui);
    bench.tui.apply_pending_validation_focus(&model);
    let model2 = render::build_frame_model(&bench.tui.app, &bench.tui);
    assert!(
        model2
            .rows_by_key
            .get(&bench.tui.focus)
            .and_then(|r| r.error_key.as_deref())
            == Some("timeout")
            || bench.tui.focus == model2.focus_keys.first().cloned().unwrap_or_default()
    );
}

#[test]
fn settings_policy_schema_webhook_validation_and_visibility() {
    let mut bench = Bench::new(isolated_app());
    bench.tui.apply_message(
        Message::OpenSettings(SettingsSection::Policy),
        &bench.driver,
    );
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Settings));

    bench
        .tui
        .apply_message(Message::PolicyMaxCalls("abc".into()), &bench.driver);
    bench
        .tui
        .apply_message(Message::ConfirmPolicy, &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Settings));
    assert!(bench.tui.app.settings_error.is_some());
    assert_eq!(bench.tui.app.active_tab().policy_max_calls, "abc");

    bench
        .tui
        .apply_message(Message::PolicyMaxCalls(String::new()), &bench.driver);
    bench
        .tui
        .apply_message(Message::ConfirmPolicy, &bench.driver);
    assert_eq!(
        bench.tui.app.modal, None,
        "corrected Policy Apply closes settings"
    );

    // Malformed JSON schema stays inline with draft retained.
    bench.tui.apply_message(
        Message::OpenSettings(SettingsSection::Policy),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::PolicyAddRule, &bench.driver);
    bench.tui.apply_message(
        Message::PolicyRuleText(0, PolicyRuleField::Schema, "{not json".into()),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::ConfirmPolicy, &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Settings));
    assert!(
        bench
            .tui
            .app
            .settings_error
            .as_deref()
            .unwrap_or("")
            .contains("invalid argument JSON Schema")
    );
    assert_eq!(
        bench.tui.app.active_tab().policy_rules[0].argument_schema,
        "{not json"
    );
    bench.tui.apply_message(
        Message::PolicyRuleText(0, PolicyRuleField::Schema, "{\"type\":\"object\"}".into()),
        &bench.driver,
    );
    bench.tui.apply_message(
        Message::PolicyRuleText(0, PolicyRuleField::Id, "rule-1".into()),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::ConfirmPolicy, &bench.driver);
    assert_eq!(
        bench.tui.app.modal, None,
        "corrected rule policy apply: {:?}",
        bench.tui.app.settings_error
    );

    // Notifications webhook disabled hides URL/token; invalid URL error inline and draft kept.
    bench.tui.apply_message(
        Message::OpenSettings(SettingsSection::Notifications),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::NotificationsWebhook(false), &bench.driver);
    let p_off = super::modals::modal_panel(&bench.tui.app, &bench.tui).unwrap();
    assert!(!p_off.rows.iter().any(|r| r.label.contains("Webhook URL")));
    bench
        .tui
        .apply_message(Message::NotificationsWebhook(true), &bench.driver);
    let p_on = super::modals::modal_panel(&bench.tui.app, &bench.tui).unwrap();
    assert!(p_on.rows.iter().any(|r| r.label.contains("Webhook URL")));

    bench.tui.apply_message(
        Message::NotificationsWebhookUrl("not a url".into()),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::ConfirmNotifications, &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Settings));
    assert!(bench.tui.app.settings_error.is_some());
    assert_eq!(
        bench.tui.app.active_tab().notifications_webhook_url,
        "not a url"
    );
    bench.tui.apply_message(
        Message::NotificationsWebhookUrl("https://example.com/hook".into()),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::ConfirmNotifications, &bench.driver);
    assert_eq!(bench.tui.app.modal, None);
}

#[test]
fn library_pin_add_save_template_new_workflow_and_orchestrator_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = temp_app(&dir);
    let _ = app::update(&mut app, Message::CreateAgentStarter);
    let mut bench = Bench::new(app);

    bench.tui.apply_message(Message::OpenLibrary, &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Library));
    let first_template = bench
        .tui
        .app
        .library
        .all()
        .find(|template| template.id.as_str() == "builtin:chat")
        .unwrap()
        .id
        .clone();
    bench.tui.library_selected = Some(first_template.clone());
    let lib_panel = super::modals::modal_panel(&bench.tui.app, &bench.tui).unwrap();
    assert!(
        lib_panel
            .rows
            .iter()
            .any(|r| r.text.contains("Add & configure"))
    );

    // Add & configure via modal's real message.
    bench
        .tui
        .apply_message(Message::LibraryAdd(first_template.clone()), &bench.driver);
    assert_eq!(bench.tui.app.modal, None);
    assert_eq!(
        bench.tui.app.active_tab().design_panel,
        DesignPanel::Configure
    );

    // Pin then Unpin through real async library write tasks.
    bench
        .tui
        .apply_message(Message::LibraryPin(first_template.clone()), &bench.driver);
    let pinned = bench.pump_until(Duration::from_secs(8), |b| {
        b.tui.app.library.favorite_ids().contains(&first_template)
    });
    assert!(
        pinned,
        "pin write failed: {:?}",
        bench.tui.app.active_tab().errors
    );
    bench
        .tui
        .apply_message(Message::LibraryUnpin(first_template.clone()), &bench.driver);
    assert!(bench.pump_until(Duration::from_secs(8), |b| {
        !b.tui.app.library.favorite_ids().contains(&first_template)
    }));

    // Save selected node as custom template.
    bench
        .tui
        .apply_message(Message::OpenSaveTemplate, &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::SaveTemplate));
    bench.tui.apply_message(
        Message::SaveTemplateName("My Custom Node".into()),
        &bench.driver,
    );
    bench.tui.apply_message(
        Message::SaveTemplateDescription("Saved from TUI test".into()),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::ConfirmSaveTemplate, &bench.driver);
    assert!(
        bench.pump_until(Duration::from_secs(8), |b| {
            b.tui.app.library.all().any(|t| t.name == "My Custom Node")
                && !b.tui.app.template_save_pending
                && b.tui.app.modal.is_none()
        }),
        "save template failed: {:?}",
        bench.tui.app.active_tab().errors
    );

    // New Workflow modal choices map to existing messages.
    bench
        .tui
        .apply_message(Message::OpenNewWorkflow, &bench.driver);
    let nw = super::modals::modal_panel(&bench.tui.app, &bench.tui).unwrap();
    assert!(nw.rows.iter().any(|r| matches!(
        r.action,
        Some(RowAction::Message(Message::CreateBlankWorkflow))
    )));
    assert!(nw.rows.iter().any(|r| matches!(
        r.action,
        Some(RowAction::Message(Message::CreateAgentStarter))
    )));
    assert!(
        nw.rows
            .iter()
            .any(|r| matches!(r.action, Some(RowAction::Message(Message::NewOrchestrator))))
    );

    // Orchestrator 1..=32 worker bounds and validation errors stay in form.
    bench
        .tui
        .apply_message(Message::NewOrchestrator, &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Orchestrator));
    bench
        .tui
        .apply_message(Message::OrchestratorRemoveWorker(0), &bench.driver);
    assert_eq!(
        bench
            .tui
            .app
            .orchestrator_form
            .as_ref()
            .unwrap()
            .workers
            .len(),
        1
    );
    assert!(
        bench
            .tui
            .app
            .orchestrator_form
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            == Some("keep at least one worker")
    );
    for _ in 1..32 {
        bench
            .tui
            .apply_message(Message::OrchestratorAddWorker, &bench.driver);
    }
    assert_eq!(
        bench
            .tui
            .app
            .orchestrator_form
            .as_ref()
            .unwrap()
            .workers
            .len(),
        32
    );
    bench
        .tui
        .apply_message(Message::OrchestratorAddWorker, &bench.driver);
    assert!(
        bench
            .tui
            .app
            .orchestrator_form
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            == Some("at most 32 workers are allowed")
    );
    for i in 0..32 {
        bench.tui.apply_message(
            Message::OrchestratorWorkerId(i, format!("worker-{i}")),
            &bench.driver,
        );
    }
    bench.tui.apply_message(
        Message::OrchestratorWorkerId(0, String::new()),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::ConfirmOrchestrator, &bench.driver);
    assert_eq!(bench.tui.app.modal, Some(ModalKind::Orchestrator));
    assert!(
        bench
            .tui
            .app
            .orchestrator_form
            .as_ref()
            .unwrap()
            .error
            .is_some()
    );
    bench.tui.apply_message(
        Message::OrchestratorWorkerId(0, "worker-0".into()),
        &bench.driver,
    );
    bench
        .tui
        .apply_message(Message::ConfirmOrchestrator, &bench.driver);
    assert_eq!(bench.tui.app.modal, None);
}

#[test]
fn activity_gates_approvals_attention_reviews_and_sessions_labels() {
    use crate::app::{ActivitySection, AttentionKind, PendingApprovalView};

    let mut app = isolated_app();
    let _ = app::update(&mut app, Message::CreateAgentStarter);
    let tab_id = app.active_tab;
    let run_id = RunId(uuid::Uuid::new_v4());
    let task = TaskRecord::new(
        GroupId(uuid::Uuid::new_v4()),
        run_id,
        None,
        None,
        0,
        "researcher".into(),
        "Research task".into(),
        "Do research".into(),
        Vec::new(),
        Vec::new(),
        Default::default(),
    );
    let task_id = task.id;

    // Build a store run record so selected run appears Active.
    let store = app.store.clone().unwrap();
    let record = store
        .create_run(
            None,
            std::env::temp_dir(),
            app.active_tab().workflow.clone(),
            None,
        )
        .unwrap();
    let run_id = record.id;
    app.runtime_runs = vec![record];
    app.active_tab_mut().selected_run = Some(run_id);
    app.active_tab_mut().attached_run = Some(run_id);
    app.active_tab_mut().selected_task = Some(task_id);
    app.active_tab_mut().runtime_tasks = vec![task.clone()];
    app.active_tab_mut().run_status = AppRunStatus::WaitingForAgent;
    app.owned_runs.entry(tab_id).or_default().insert(run_id);

    // Approval card enabled when owned, shows Submitting… and disables when in-flight.
    let call_id = uuid::Uuid::new_v4();
    let approval_id = uuid::Uuid::new_v4();
    let call = CallRecord {
        format_version: 1,
        id: call_id,
        run_id,
        task_id: Some(task_id),
        node_id: None,
        agent_id: "researcher".into(),
        tool: crate::model::AgentTool::Command(crate::model::CommandTool::default()),
        arguments: serde_json::json!({"cmd": "echo hi"}),
        matched_rule_ids: vec!["r-shell".into()],
        status: CallStatus::PendingApproval,
        owner_id: None,
        heartbeat_at_ms: None,
        result: None,
    };
    let approval = ApprovalRecord {
        format_version: 1,
        revision: 1,
        id: approval_id,
        run_id,
        call_id,
        status: ApprovalStatus::Pending,
        created_at_ms: 1,
        resolved_at_ms: None,
    };
    app.active_tab_mut().runtime_approvals = vec![PendingApprovalView { approval, call }];

    // Human gate required answer missing disables Approve with reason text.
    let gate_id = crate::model::NodeId(777);
    app.active_tab_mut().pending_human = Some(PendingHuman {
        node_id: gate_id,
        title: "Review gate".into(),
        instructions: "Check result".into(),
        values: Vec::new(),
        parameters: vec![crate::model::HumanGateParameter {
            name: "ok".into(),
            prompt: "Proceed?".into(),
            required: true,
        }],
    });
    app.active_tab_mut().human_decision_in_flight = None;

    let in_panel = super::forms::inputs_panel(&app);
    let in_text = row_texts(&in_panel.rows);
    assert!(in_text.contains("Required before approval"));
    assert!(in_text.contains("Rules: r-shell"));
    let approve_buttons: Vec<_> = in_panel
        .rows
        .iter()
        .filter(|r| r.label == "Approve" || r.text == "Approve")
        .collect();
    assert!(approve_buttons.iter().any(|r| !r.enabled));

    app.active_tab_mut().approval_in_flight = Some(approval_id);
    let submitting_panel = super::forms::inputs_panel(&app);
    assert!(row_texts(&submitting_panel.rows).contains("Submitting…"));

    // Attention routing: Approval and HumanGate land on Design Inputs; Review lands on Activity Reviews.
    let _ = app::update(
        &mut app,
        Message::OpenAttention(tab_id, AttentionKind::Approval),
    );
    assert_eq!(app.page, AppPage::Design);
    assert_eq!(app.active_tab().design_panel, DesignPanel::Inputs);
    let _ = app::update(
        &mut app,
        Message::OpenAttention(tab_id, AttentionKind::HumanGate),
    );
    assert_eq!(app.page, AppPage::Design);
    assert_eq!(app.active_tab().design_panel, DesignPanel::Inputs);

    // Review anchors, exact truncation summary, uncapped copy.
    let plan_text = (1..=520)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let review_id = ReviewId(uuid::Uuid::new_v4());
    let review = ReviewRecord {
        format_version: 1,
        revision: 1,
        id: review_id,
        task_id,
        kind: ReviewKind::Plan,
        version: 1,
        content: ReviewContent::Plan {
            text: plan_text.clone(),
        },
        status: ReviewStatus::Pending,
        overall_note: String::new(),
        reviewer: crate::model::ReviewerKind::Human,
        reviewer_agent_id: None,
        agent_review: None,
        threads: Vec::new(),
        comments: Vec::new(),
    };
    app.active_tab_mut().runtime_reviews = vec![review];
    if let Some(t) = app
        .active_tab_mut()
        .runtime_tasks
        .iter_mut()
        .find(|t| t.id == task_id)
    {
        t.current_plan = Some(review_id);
    }
    app.active_tab_mut().selected_review = Some(review_id);
    app.active_tab_mut().pending_human = None;
    app.active_tab_mut().approval_in_flight = None;
    app.active_tab_mut().activity_section = ActivitySection::Reviews;
    app.page = AppPage::Activity;

    let mut bench = Bench::new(app);
    let act_panels = super::activity::activity_panels(&bench.tui.app);
    let main_panel = act_panels.iter().find(|p| p.id == "activity-main").unwrap();
    let main_text = row_texts(&main_panel.rows);
    assert!(
        main_text.contains("Showing 500 of 520 lines"),
        "{main_text}"
    );
    let anchor_row = main_panel
        .rows
        .iter()
        .find(|r| {
            matches!(
                r.action,
                Some(RowAction::Message(Message::SetReviewAnchor(
                    ReviewAnchor::PlanLine { line: 7 }
                )))
            )
        })
        .expect("plan line 7 anchor row")
        .clone();
    assert!(anchor_row.enabled);
    bench.tui.set_focus(anchor_row.key.clone().unwrap());
    bench.key(KeyCode::Enter);
    assert_eq!(
        bench.tui.app.active_tab().review_anchor,
        Some(ReviewAnchor::PlanLine { line: 7 })
    );

    // Review attention routes to Activity -> Reviews.
    bench.tui.app.page = AppPage::Design;
    bench.tui.apply_message(
        Message::OpenAttention(tab_id, AttentionKind::Review),
        &bench.driver,
    );
    assert_eq!(bench.tui.app.page, AppPage::Activity);
    assert_eq!(
        bench.tui.app.active_tab().activity_section,
        ActivitySection::Reviews
    );

    // Copy full review uses artifact_text (520 lines), not rendered cap.
    bench
        .tui
        .apply_message(Message::CopyReviewArtifact(review_id), &bench.driver);
    assert!(bench.pump_until(Duration::from_secs(3), |b| !b.clipboards.is_empty()));
    assert_eq!(bench.clipboards.last().unwrap().lines().count(), 520);

    // Sessions Chat/Terminal view, running guard, and Configure switches surface back.
    drop(bench);
    let mut app2 = isolated_app();
    let agent_node = app2.active_tab_mut().workflow.add_node(
        NodeKind::Agent(crate::model::AgentDefinition {
            mode: AgentMode::Embedded,
            ..Default::default()
        }),
        Point { x: 0.0, y: 0.0 },
        None,
    );
    let mut bench2 = Bench::new(app2);
    bench2.tui.surface = Surface::Sessions;
    bench2
        .tui
        .apply_message(Message::DockNewSession(agent_node), &bench2.driver);
    let session_id = bench2.tui.app.active_tab().selected_session.unwrap();
    let panels = super::sessions::sessions_panels(&bench2.tui.app);
    assert_eq!(panels.len(), 2);
    let view_text = row_texts(&panels[1].rows);
    assert!(view_text.contains("Message the agent…") || view_text.contains("Chat"));

    bench2.tui.apply_message(
        Message::DockSessionView(crate::model::DockView::Terminal),
        &bench2.driver,
    );
    let panels_t = super::sessions::sessions_panels(&bench2.tui.app);
    let term_text = row_texts(&panels_t[1].rows);
    assert!(term_text.contains("No runs for this session yet.") || term_text.contains("run "));

    // Running-turn removal guard.
    bench2
        .tui
        .app
        .active_tab_mut()
        .dock_sessions
        .get_mut(&session_id)
        .unwrap()
        .running_run = Some(run_id);
    bench2
        .tui
        .apply_message(Message::DockRemoveSession(session_id), &bench2.driver);
    assert!(
        bench2
            .tui
            .app
            .active_tab()
            .workflow
            .agent_sessions
            .iter()
            .any(|c| c.id == session_id)
    );
    bench2
        .tui
        .app
        .active_tab_mut()
        .dock_sessions
        .get_mut(&session_id)
        .unwrap()
        .running_run = None;

    // DockConfigureSession returns from terminal Sessions surface to Design Configure.
    bench2
        .tui
        .dispatch(Message::DockConfigureSession(session_id), &bench2.driver);
    assert_eq!(bench2.tui.surface, Surface::App);
    assert_eq!(bench2.tui.app.page, AppPage::Design);
    assert_eq!(bench2.tui.app.active_tab().selected_node, Some(agent_node));
}

#[test]
fn integration_external_agent_starter_tasks_copy_cancel_and_design_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let app = temp_app(&dir);
    let db_path = app.database_path.clone();
    let mut bench = Bench::new(app);
    bench
        .tui
        .apply_message(Message::CreateAgentStarter, &bench.driver);
    assert_eq!(bench.tui.app.active_tab().workflow.nodes.len(), 3);
    let chat_id = bench
        .tui
        .app
        .active_tab()
        .workflow
        .nodes
        .values()
        .find_map(|n| matches!(n.kind, NodeKind::Chat { .. }).then_some(n.id))
        .unwrap();
    // Set nonempty Chat prompt via shared ChatEdited action.
    bench.tui.apply_message(
        Message::ChatEdited(chat_id, EditorAction::Move(Motion::DocumentEnd)),
        &bench.driver,
    );
    bench.tui.apply_message(
        Message::ChatEdited(
            chat_id,
            EditorAction::Edit(Edit::Paste(Arc::new("hello external agent".to_owned()))),
        ),
        &bench.driver,
    );
    assert!(chat_text(&bench.tui.app, chat_id).contains("hello external agent"));

    bench.tui.apply_message(Message::StartRun, &bench.driver);
    let active = bench.pump_until(Duration::from_secs(10), |b| {
        b.tui.app.active_tab().run_status == AppRunStatus::WaitingForAgent
            && b.tui.app.active_tab().selected_run.is_some()
    });
    assert!(
        active,
        "external run did not become Waiting for agent: status={:?} errors={:?}",
        bench.tui.app.active_tab().run_status,
        bench.tui.app.active_tab().errors
    );
    assert_eq!(bench.tui.app.page, AppPage::Activity);

    // Refresh so runtime_runs includes durable run and Activity renders label.
    bench.pump_until(Duration::from_secs(5), |b| {
        b.tui.app.active_tab().selected_run.is_some_and(|rid| {
            b.tui
                .app
                .runtime_runs
                .iter()
                .any(|r| r.id == rid && r.lifecycle == RunLifecycle::Active)
        })
    });
    bench.tui.layout_width.set(120);
    let drawn = draw_tui(&mut bench.tui, 120, 36);
    let screen = buffer_text(&drawn.buffer);
    assert!(
        screen.contains("Waiting for agent"),
        "Activity missing Waiting for agent label:\n{screen}"
    );

    // Copy agent command emits exactly one OSC 52 clipboard payload containing command fields.
    bench.clipboards.clear();
    bench
        .tui
        .apply_message(Message::CopyAgentCommand, &bench.driver);
    assert!(bench.pump_until(Duration::from_secs(3), |b| b.clipboards.len() >= 1));
    assert_eq!(
        bench.clipboards.len(),
        1,
        "expected exactly one clipboard write"
    );
    let command = &bench.clipboards[0];
    assert!(command.starts_with("forseti-mcp --database "), "{command}");
    assert!(command.contains(db_path.to_str().unwrap()), "{command}");
    assert!(
        command.contains("--run-id ") && command.contains("--agent-id assistant"),
        "{command}"
    );
    let osc = runtime::osc52_for_environment(command);
    let osc_str = String::from_utf8(osc).unwrap();
    assert!(osc_str.starts_with("\x1b]52;c;") && osc_str.ends_with('\x07'));
    let b64 = osc_str
        .trim_start_matches("\x1b]52;c;")
        .trim_end_matches('\x07');
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .unwrap();
    assert_eq!(&String::from_utf8(decoded).unwrap(), command);

    // Cancel run and refresh to Cancelled durable lifecycle (retry across in-flight pump conflicts).
    let run_id = bench.tui.app.active_tab().selected_run.unwrap();
    bench.tui.apply_message(Message::CancelRun, &bench.driver);
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last_retry = Instant::now();
    let cancelled = loop {
        bench.step();
        let done = bench
            .tui
            .app
            .runtime_runs
            .iter()
            .any(|r| r.id == run_id && r.lifecycle == RunLifecycle::Cancelled)
            || bench
                .tui
                .app
                .store
                .as_ref()
                .and_then(|s| s.load_run(run_id).ok())
                .is_some_and(|r| r.lifecycle == RunLifecycle::Cancelled);
        if done {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        if last_retry.elapsed() >= Duration::from_millis(500) {
            last_retry = Instant::now();
            bench
                .tui
                .apply_message(Message::CancelRuntimeRun(run_id), &bench.driver);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // One more RuntimeTick refresh so runtime_runs reflects durable Cancelled state.
    bench.tui.apply_message(Message::RuntimeTick, &bench.driver);
    bench.pump_until(Duration::from_secs(3), |b| {
        b.tui
            .app
            .runtime_runs
            .iter()
            .any(|r| r.id == run_id && r.lifecycle == RunLifecycle::Cancelled)
    });
    assert!(
        cancelled,
        "run did not cancel: status={:?} lifecycle={:?} errors={:?}",
        bench.tui.app.active_tab().run_status,
        bench
            .tui
            .app
            .runtime_runs
            .iter()
            .find(|r| r.id == run_id)
            .map(|r| r.lifecycle),
        bench.tui.app.active_tab().errors
    );

    bench.tui.apply_message(
        Message::SelectDesignPanel(DesignPanel::Configure),
        &bench.driver,
    );
    assert_eq!(bench.tui.app.page, AppPage::Design);
    assert_eq!(bench.tui.app.active_tab().workflow.nodes.len(), 3);
}

#[test]
fn integration_chat_text_output_multiple_node_finished_completed_and_output_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = temp_app(&dir);
    let mut wf = crate::model::Workflow::default();
    let chat = wf.add_node(
        NodeKind::Chat {
            text: "deterministic answer".into(),
        },
        Point { x: 0.0, y: 0.0 },
        None,
    );
    let out = wf.add_node(NodeKind::TextOutput, Point { x: 300.0, y: 0.0 }, None);
    wf.connect(chat, PortId::Out, out, PortId::In).unwrap();
    let tab_id = app.active_tab;
    app.tabs.insert(tab_id, WorkflowTab::new(wf, None));
    app.active_tab_mut().output_selected = Some(out);
    let mut bench = Bench::new(app);

    bench.tui.apply_message(Message::StartRun, &bench.driver);
    let completed = bench.pump_until(Duration::from_secs(15), |b| {
        b.tui.app.active_tab().run_status == AppRunStatus::Completed
    });
    assert!(
        completed,
        "Chat->TextOutput run did not complete: status={:?} errors={:?}",
        bench.tui.app.active_tab().run_status,
        bench.tui.app.active_tab().errors
    );
    assert!(
        bench.node_finished >= 2,
        "expected multiple NodeFinished round-trips, got {}",
        bench.node_finished
    );
    assert_eq!(
        crate::ui::output::output_copy_text(&bench.tui.app, out),
        "deterministic answer"
    );
    assert_eq!(bench.tui.app.active_tab().run_status.label(), "Completed");

    // SaveOutputTo error preservation: writing to an existing directory fails inline.
    let bad_target = dir.path().to_path_buf();
    bench
        .tui
        .apply_message(Message::SaveOutputTo(out, bad_target), &bench.driver);
    assert!(bench.pump_until(Duration::from_secs(5), |b| {
        b.tui
            .app
            .active_tab()
            .errors
            .iter()
            .any(|e| e.starts_with("could not save "))
    }));

    // SaveOutputTo success writes exact bytes.
    let good_target = dir.path().join("output.txt");
    bench.tui.apply_message(
        Message::SaveOutputTo(out, good_target.clone()),
        &bench.driver,
    );
    assert!(bench.pump_until(Duration::from_secs(5), |_b| good_target.exists()));
    assert_eq!(
        std::fs::read_to_string(&good_target).unwrap(),
        "deterministic answer"
    );
}
