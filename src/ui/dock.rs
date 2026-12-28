use iced::{
    Alignment, Element, Length,
    widget::{column, container, pane_grid, row, scrollable, space, text, text_input},
};

use crate::{
    app::{Forseti, Message},
    model::{AgentMode, DockView, NodeKind},
    settings::{DockPresentation, DockSettings, DockSide, DockSidebarSide},
    task::MessageAuthor,
    ui::style,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockPane {
    Workflow,
    Sessions,
    Agent,
}

pub struct DockLayoutState {
    pub panes: pane_grid::State<DockPane>,
    pub workspace_split: Option<pane_grid::Split>,
    pub session_split: Option<pane_grid::Split>,
    pub side: DockSide,
    pub presentation: DockPresentation,
    pub sidebar_side: DockSidebarSide,
    pub sidebar_visible: bool,
}

impl DockLayoutState {
    pub fn new(settings: &DockSettings) -> Self {
        let mut layout = Self {
            panes: pane_grid::State::new(DockPane::Workflow).0,
            workspace_split: None,
            session_split: None,
            side: settings.side,
            presentation: settings.presentation,
            sidebar_side: settings.sidebar_side,
            sidebar_visible: settings.sidebar_visible,
        };
        layout.rebuild(settings);
        layout
    }

    pub fn rebuild(&mut self, settings: &DockSettings) {
        let (panes, workflow) = pane_grid::State::new(DockPane::Workflow);
        self.panes = panes;
        self.workspace_split = None;
        self.session_split = None;
        self.side = settings.side;
        self.presentation = settings.presentation;
        self.sidebar_side = settings.sidebar_side;
        self.sidebar_visible = settings.sidebar_visible;
        if !settings.visible {
            return;
        }
        let axis = match settings.side {
            DockSide::Right => pane_grid::Axis::Vertical,
            DockSide::Bottom => pane_grid::Axis::Horizontal,
        };
        let use_sidebar =
            settings.presentation == DockPresentation::Sidebar && settings.sidebar_visible;
        if use_sidebar {
            let (agent, workspace_split) = self
                .panes
                .split(axis, workflow, DockPane::Agent)
                .expect("workflow pane split");
            self.workspace_split = Some(workspace_split);
            let (sessions, session_split) = self
                .panes
                .split(pane_grid::Axis::Vertical, agent, DockPane::Sessions)
                .expect("agent pane split");
            self.session_split = Some(session_split);
            let session_position = match settings.sidebar_side {
                DockSidebarSide::Left => settings.sidebar_ratio,
                DockSidebarSide::Right => 1.0 - settings.sidebar_ratio,
            };
            self.panes
                .resize(workspace_split, 1.0 - settings.dock_ratio);
            self.panes.resize(session_split, session_position);
            if settings.sidebar_side == DockSidebarSide::Left {
                self.panes.swap(agent, sessions);
            }
        } else {
            let (_, workspace_split) = self
                .panes
                .split(axis, workflow, DockPane::Agent)
                .expect("workflow pane split");
            self.workspace_split = Some(workspace_split);
            self.panes
                .resize(workspace_split, 1.0 - settings.dock_ratio);
        }
    }

    pub fn has_kind(&self, target: DockPane) -> bool {
        self.panes.iter().any(|(_, kind)| *kind == target)
    }

    pub fn needs_rebuild(&self, settings: &DockSettings) -> bool {
        self.side != settings.side
            || self.presentation != settings.presentation
            || self.sidebar_side != settings.sidebar_side
            || self.sidebar_visible != settings.sidebar_visible
            || !self.has_kind(DockPane::Workflow)
            || self.has_kind(DockPane::Agent) != settings.visible
            || (self.has_kind(DockPane::Sessions)
                != (settings.visible
                    && settings.presentation == DockPresentation::Sidebar
                    && settings.sidebar_visible))
    }
}

pub fn sessions_panel(app: &Forseti) -> Element<'_, Message> {
    let tab = app.active_tab();
    let mut list = column![style::section_title("Sessions")].spacing(style::SPACE_SM);
    for config in &tab.workflow.agent_sessions {
        let selected = tab.selected_session == Some(config.id);
        list = list.push(
            row![button_style_session(&config.name, selected, config.id),].spacing(style::SPACE_XS),
        );
    }
    list = list.push(embedded_new_session_buttons(app));
    container(scrollable(list))
        .padding(style::SPACE_MD)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(style::panel_style)
        .into()
}

fn button_style_session(
    name: &str,
    selected: bool,
    id: crate::model::AgentSessionId,
) -> Element<'static, Message> {
    iced::widget::button(text(name.to_owned()).size(style::TEXT_BODY))
        .padding(style::SPACE_XS + 2.0)
        .width(Length::Fill)
        .style(if selected {
            style::selected_tab
        } else {
            style::ghost_button
        })
        .on_press(Message::DockSelectSession(id))
        .into()
}

fn embedded_new_session_buttons(app: &Forseti) -> Element<'_, Message> {
    let mut row = row![style::field_label("New session:")].spacing(style::SPACE_XS);
    for node in app.active_tab().workflow.nodes.values() {
        if let NodeKind::Agent(agent) = &node.kind {
            if agent.mode == AgentMode::Embedded {
                row = row.push(
                    iced::widget::button(
                        text(format!("+ {}", node.title)).size(style::TEXT_OVERLINE),
                    )
                    .padding(style::SPACE_XS)
                    .style(style::secondary_button)
                    .on_press(Message::DockNewSession(node.id)),
                );
            }
        }
    }
    row.into()
}

pub fn agent_panel(app: &Forseti) -> Element<'_, Message> {
    let dock = &app.settings.dock;
    let tab = app.active_tab();
    let header = column![
        row![
            style::pill(
                "Right",
                if dock.side == DockSide::Right {
                    style::selected_tab
                } else {
                    style::ghost_button
                },
                Some(Message::DockSideChanged(DockSide::Right)),
            ),
            style::pill(
                "Bottom",
                if dock.side == DockSide::Bottom {
                    style::selected_tab
                } else {
                    style::ghost_button
                },
                Some(Message::DockSideChanged(DockSide::Bottom)),
            ),
            style::pill(
                "Tabs",
                if dock.presentation == DockPresentation::Tabs {
                    style::selected_tab
                } else {
                    style::ghost_button
                },
                Some(Message::DockPresentationChanged(DockPresentation::Tabs)),
            ),
            style::pill(
                "Sidebar",
                if dock.presentation == DockPresentation::Sidebar {
                    style::selected_tab
                } else {
                    style::ghost_button
                },
                Some(Message::DockPresentationChanged(DockPresentation::Sidebar)),
            ),
            style::pill(
                if dock.sidebar_visible {
                    "Hide sidebar"
                } else {
                    "Show sidebar"
                },
                style::ghost_button,
                Some(Message::DockSidebarVisible(!dock.sidebar_visible)),
            ),
            style::pill(
                "Left",
                style::ghost_button,
                Some(Message::DockSidebarSideChanged(DockSidebarSide::Left)),
            ),
            style::pill(
                "Right",
                style::ghost_button,
                Some(Message::DockSidebarSideChanged(DockSidebarSide::Right)),
            ),
            space().width(Length::Fill),
            style::pill("Close", style::ghost_button, Some(Message::CloseDock)),
        ]
        .spacing(2)
        .align_y(Alignment::Center),
        row![
            style::pill(
                "Chat",
                if tab
                    .selected_session
                    .and_then(|id| tab.workflow.agent_sessions.iter().find(|c| c.id == id))
                    .is_some_and(|config| config.view == DockView::Chat)
                {
                    style::selected_tab
                } else {
                    style::ghost_button
                },
                Some(Message::DockSessionView(DockView::Chat)),
            ),
            style::pill(
                "Terminal",
                if tab
                    .selected_session
                    .and_then(|id| tab.workflow.agent_sessions.iter().find(|c| c.id == id))
                    .is_some_and(|config| config.view == DockView::Terminal)
                {
                    style::selected_tab
                } else {
                    style::ghost_button
                },
                Some(Message::DockSessionView(DockView::Terminal)),
            ),
            space().width(Length::Fill),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
    ]
    .spacing(style::SPACE_XS);

    let mut content = column![header]
        .spacing(style::SPACE_SM)
        .width(Length::Fill)
        .height(Length::Fill);
    if dock.presentation == DockPresentation::Tabs {
        let mut tabs = row![].spacing(style::SPACE_XS);
        for config in &tab.workflow.agent_sessions {
            tabs = tabs.push(
                iced::widget::button(text(config.name.clone()).size(style::TEXT_SECONDARY))
                    .padding(style::SPACE_XS)
                    .style(if tab.selected_session == Some(config.id) {
                        style::selected_tab
                    } else {
                        style::ghost_button
                    })
                    .on_press(Message::DockSelectSession(config.id)),
            );
        }
        content = content.push(tabs);
    }

    let selected_id = tab
        .selected_session
        .or_else(|| tab.workflow.agent_sessions.first().map(|config| config.id));
    if let Some(session_id) = selected_id {
        if let Some(config) = tab
            .workflow
            .agent_sessions
            .iter()
            .find(|c| c.id == session_id)
        {
            content = content.push(
                row![
                    style::mono_field("Session name", &config.name)
                        .on_input(move |value| Message::DockSessionRename(session_id, value))
                        .width(Length::FillPortion(3)),
                    style::pill(
                        "Up",
                        style::ghost_button,
                        Some(Message::DockMoveSession(session_id, true))
                    ),
                    style::pill(
                        "Down",
                        style::ghost_button,
                        Some(Message::DockMoveSession(session_id, false))
                    ),
                    style::pill(
                        "Configure",
                        style::ghost_button,
                        Some(Message::DockConfigureSession(session_id))
                    ),
                    style::pill(
                        "Remove",
                        style::ghost_button,
                        Some(Message::DockRemoveSession(session_id))
                    ),
                ]
                .spacing(style::SPACE_XS)
                .align_y(Alignment::Center),
            );
        }
        content = content.push(embedded_new_session_buttons(app));
        let state = tab.dock_sessions.get(&session_id);
        let running = state.and_then(|s| s.running_run).is_some();
        match config_view(tab, session_id) {
            DockView::Chat => {
                content = content.push(chat_body(app, session_id, running));
            }
            DockView::Terminal => {
                content = content.push(terminal_body(app, session_id));
            }
        }
    } else {
        content = content.push(
            column![
                style::empty_state("Agent dock", "Add an embedded agent session to begin."),
                embedded_new_session_buttons(app),
            ]
            .spacing(style::SPACE_MD),
        );
    }

    container(content)
        .padding(style::SPACE_MD)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(style::panel_style)
        .into()
}

fn config_view(tab: &crate::app::WorkflowTab, id: crate::model::AgentSessionId) -> DockView {
    tab.workflow
        .agent_sessions
        .iter()
        .find(|config| config.id == id)
        .map(|config| config.view)
        .unwrap_or(DockView::Chat)
}

fn chat_body(
    app: &Forseti,
    session_id: crate::model::AgentSessionId,
    running: bool,
) -> Element<'_, Message> {
    let tab = app.active_tab();
    let state = tab.dock_sessions.get(&session_id);
    let draft = state.map(|s| s.draft.as_str()).unwrap_or("");
    let mut transcript = column![].spacing(style::SPACE_SM).width(Length::Fill);
    if let Some(conversation) = state.and_then(|s| s.conversation.as_ref()) {
        for message in &conversation.messages {
            let who = match message.author {
                MessageAuthor::User => "You",
                MessageAuthor::Agent => "Agent",
                MessageAuthor::Reviewer => "Reviewer",
            };
            transcript = transcript.push(
                container(
                    column![
                        text(who)
                            .size(style::TEXT_OVERLINE)
                            .color(style::TEXT_MUTED),
                        text(message.body.clone()).size(style::TEXT_BODY),
                    ]
                    .spacing(2),
                )
                .padding(style::SPACE_SM)
                .width(Length::Fill)
                .style(style::card_style),
            );
        }
    }
    for approval in &tab.runtime_approvals {
        let name = approval.call.tool.name();
        transcript = transcript.push(
            row![
                text(format!("Approval required for tool {name}")).size(style::TEXT_SECONDARY),
                space().width(Length::Fill),
                style::pill(
                    "Approve",
                    style::primary_button,
                    Some(Message::ApproveCall(approval.approval.id))
                ),
                style::pill(
                    "Reject",
                    style::danger_button,
                    Some(Message::RejectCall(approval.approval.id))
                ),
            ]
            .spacing(style::SPACE_SM)
            .align_y(Alignment::Center),
        );
    }
    let can_send = !draft.trim().is_empty() && !running;
    column![
        scrollable(transcript)
            .height(Length::Fill)
            .width(Length::Fill),
        row![
            text_input(
                if running {
                    "Waiting for turn…"
                } else {
                    "Message the agent…"
                },
                draft
            )
            .on_input(Message::DockDraft)
            .on_submit_maybe(can_send.then_some(Message::DockSendTurn))
            .padding(style::SPACE_SM)
            .width(Length::Fill),
            iced::widget::button(text("Send").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::primary_button)
                .on_press_maybe(can_send.then_some(Message::DockSendTurn)),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
    ]
    .spacing(style::SPACE_SM)
    .height(Length::Fill)
    .width(Length::Fill)
    .into()
}

fn terminal_body(app: &Forseti, session_id: crate::model::AgentSessionId) -> Element<'_, Message> {
    let tab = app.active_tab();
    let selected_run = tab
        .dock_sessions
        .get(&session_id)
        .and_then(|s| s.running_run.or(s.selected_run))
        .or(tab.selected_run);
    let mut lines = column![].spacing(2).width(Length::Fill);
    if let Some(run_id) = selected_run {
        lines = lines.push(
            text(format!("run {}", run_id.0))
                .font(style::monospace())
                .size(style::TEXT_MONO)
                .color(style::PRIMARY),
        );
        if let Some(record) = app.runtime_runs.iter().find(|r| r.id == run_id) {
            if let Some(runner) = record.external_runner.as_ref() {
                for node in record.workflow.nodes.values() {
                    if let Some(node_run) = runner.node_run(node.id) {
                        if !node_run.selected_models.is_empty() {
                            lines = lines.push(
                                text(format!(
                                    "{} route: {}",
                                    node.title,
                                    node_run.selected_models.join(" -> ")
                                ))
                                .font(style::monospace())
                                .size(style::TEXT_MONO),
                            );
                        }
                        for diagnostic in &node_run.diagnostics {
                            lines = lines.push(
                                text(format!("[{}] {}", node.title, diagnostic))
                                    .font(style::monospace())
                                    .size(style::TEXT_MONO),
                            );
                        }
                    }
                }
            }
        }
        if let Some(activity) = app.activity_by_run.get(&run_id) {
            for call in &activity.calls {
                lines = lines.push(
                    text(format!("call {} -> {:?}", call.tool.name(), call.status))
                        .font(style::monospace())
                        .size(style::TEXT_MONO),
                );
                if let Some(result) = &call.result {
                    lines = lines.push(
                        text(result.content.clone())
                            .font(style::monospace())
                            .size(style::TEXT_MONO),
                    );
                }
            }
            for event in &activity.audit {
                lines = lines.push(
                    text(format!(
                        "{} #{}: {}",
                        event.kind, event.sequence, event.message
                    ))
                    .font(style::monospace())
                    .size(style::TEXT_MONO)
                    .color(style::TEXT_MUTED),
                );
            }
        }
        if let Some(state) = tab.dock_sessions.get(&session_id) {
            if let Some(conversation) = state.conversation.as_ref() {
                for message in &conversation.messages {
                    if message.run_id == run_id && message.author == MessageAuthor::Agent {
                        lines = lines.push(
                            text(format!("reply: {}", message.body))
                                .font(style::monospace())
                                .size(style::TEXT_MONO),
                        );
                    }
                }
            }
        }
    } else {
        lines = lines.push(text("No runs for this session yet.").size(style::TEXT_SECONDARY));
    }
    scrollable(lines)
        .height(Length::Fill)
        .width(Length::Fill)
        .into()
}
