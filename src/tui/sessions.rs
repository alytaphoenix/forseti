use crate::app::{Forseti, Message};
use crate::model::{AgentMode, DockView, NodeKind};
use crate::task::MessageAuthor;

use super::widgets::{PanelSpec, RowSpec};

pub fn sessions_panels(app: &Forseti) -> Vec<PanelSpec> {
    vec![sessions_list_panel(app), session_view_panel(app)]
}

fn view_label(view: DockView) -> &'static str {
    match view {
        DockView::Chat => "Chat",
        DockView::Terminal => "Terminal",
    }
}

fn sessions_list_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let configs = &tab.workflow.agent_sessions;
    let mut rows = Vec::new();

    if configs.is_empty() {
        rows.push(RowSpec::muted("No agent sessions configured yet."));
    }
    for (index, cfg) in configs.iter().enumerate() {
        let state = tab.dock_sessions.get(&cfg.id);
        let running = state.and_then(|s| s.running_run).is_some();
        let activity = if running { "running" } else { "idle" };
        rows.push(
            RowSpec::button(
                format!("sess:item:{}", cfg.id.0),
                format!("{} · {} · {activity}", cfg.name, view_label(cfg.view)),
                Message::DockSelectSession(cfg.id),
            )
            .selected(tab.selected_session == Some(cfg.id)),
        );
        rows.push(RowSpec::button_if(
            format!("sess:up:{}", cfg.id.0),
            "Up",
            Message::DockMoveSession(cfg.id, true),
            index > 0,
            "already first",
        ));
        rows.push(RowSpec::button_if(
            format!("sess:down:{}", cfg.id.0),
            "Down",
            Message::DockMoveSession(cfg.id, false),
            index + 1 < configs.len(),
            "already last",
        ));
    }

    if let Some(selected_id) = tab.selected_session {
        if let Some(cfg) = configs.iter().find(|c| c.id == selected_id) {
            let running = tab
                .dock_sessions
                .get(&selected_id)
                .and_then(|s| s.running_run)
                .is_some();
            rows.push(RowSpec::heading(format!("Selected: {}", cfg.name)));
            rows.push(RowSpec::text_input(
                "sess:rename",
                "Session name",
                cfg.name.clone(),
                false,
                move |value| Message::DockSessionRename(selected_id, value),
            ));
            rows.push(RowSpec::button(
                "sess:configure",
                "Configure",
                Message::DockConfigureSession(selected_id),
            ));
            rows.push(RowSpec::button(
                "sess:remove",
                "Remove",
                Message::DockRemoveSession(selected_id),
            ));
            if running {
                rows.push(RowSpec::muted(
                    "Session turn running — cancel the active session turn before removing it",
                ));
            }
        }
    }

    rows.push(RowSpec::muted("New session:"));
    for node in tab.workflow.nodes.values() {
        if let NodeKind::Agent(agent) = &node.kind {
            if agent.mode == AgentMode::Embedded {
                rows.push(RowSpec::button(
                    format!("sess:new:{}", node.id.0),
                    format!("+ {}", node.title),
                    Message::DockNewSession(node.id),
                ));
            }
        }
    }

    PanelSpec::new("sessions-list", "Sessions", rows)
}

fn session_view_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let mut rows = Vec::new();

    let selected_id = tab
        .selected_session
        .or_else(|| tab.workflow.agent_sessions.first().map(|c| c.id));

    if tab.selected_session.is_none() {
        if let Some(fallback_id) = selected_id {
            if let Some(cfg) = tab
                .workflow
                .agent_sessions
                .iter()
                .find(|c| c.id == fallback_id)
            {
                rows.push(RowSpec::note(format!(
                    "Showing {} (no session explicitly selected)",
                    cfg.name
                )));
                rows.push(RowSpec::button(
                    "sess:select-fallback",
                    format!("Select {}", cfg.name),
                    Message::DockSelectSession(fallback_id),
                ));
            }
        }
    }

    let Some(session_id) = selected_id else {
        rows.push(RowSpec::note("Add an embedded agent session to begin."));
        return PanelSpec::new("sessions-view", "Session view", rows);
    };

    let Some(config) = tab
        .workflow
        .agent_sessions
        .iter()
        .find(|c| c.id == session_id)
    else {
        rows.push(RowSpec::note("Select a session from the Sessions list."));
        return PanelSpec::new("sessions-view", "Session view", rows);
    };

    rows.push(RowSpec::heading(config.name.clone()));
    rows.push(
        RowSpec::button(
            "sess:view-chat",
            "Chat",
            Message::DockSessionView(DockView::Chat),
        )
        .selected(config.view == DockView::Chat),
    );
    rows.push(
        RowSpec::button(
            "sess:view-terminal",
            "Terminal",
            Message::DockSessionView(DockView::Terminal),
        )
        .selected(config.view == DockView::Terminal),
    );

    match config.view {
        DockView::Chat => chat_rows(app, session_id, &mut rows),
        DockView::Terminal => terminal_rows(app, session_id, &mut rows),
    }

    PanelSpec::new("sessions-view", "Session view", rows)
}

fn chat_rows(app: &Forseti, session_id: crate::model::AgentSessionId, rows: &mut Vec<RowSpec>) {
    let tab = app.active_tab();
    let state = tab.dock_sessions.get(&session_id);
    let running = state.and_then(|s| s.running_run).is_some();
    let draft = state.map(|s| s.draft.as_str()).unwrap_or("");

    if let Some(conversation) = state.and_then(|s| s.conversation.as_ref()) {
        for message in &conversation.messages {
            let who = match message.author {
                MessageAuthor::User => "You",
                MessageAuthor::Agent => "Agent",
                MessageAuthor::Reviewer => "Reviewer",
            };
            rows.push(RowSpec::note(format!("{who}: {}", message.body)));
        }
    }

    for approval in &tab.runtime_approvals {
        let name = approval.call.tool.name();
        rows.push(RowSpec::note(format!("Approval required for tool {name}")));
        rows.push(RowSpec::button(
            format!("sess:approve:{}", approval.approval.id),
            "Approve",
            Message::ApproveCall(approval.approval.id),
        ));
        rows.push(RowSpec::button(
            format!("sess:reject:{}", approval.approval.id),
            "Reject",
            Message::RejectCall(approval.approval.id),
        ));
    }

    if running {
        rows.push(RowSpec::note("Waiting for turn"));
    }

    let placeholder = if running {
        "Waiting for turn…"
    } else {
        "Message the agent…"
    };
    let can_send = !draft.trim().is_empty() && !running;
    rows.push(
        RowSpec::text_input(
            "sess:draft",
            placeholder,
            draft.to_owned(),
            false,
            Message::DockDraft,
        )
        .enter_message(Message::DockSendTurn),
    );
    rows.push(RowSpec::button_if(
        "sess:send",
        "Send",
        Message::DockSendTurn,
        can_send,
        if running {
            "session turn is running"
        } else {
            "message is empty"
        },
    ));
}

fn terminal_rows(app: &Forseti, session_id: crate::model::AgentSessionId, rows: &mut Vec<RowSpec>) {
    let tab = app.active_tab();
    let selected_run = tab
        .dock_sessions
        .get(&session_id)
        .and_then(|s| s.running_run.or(s.selected_run))
        .or(tab.selected_run);

    if let Some(run_id) = selected_run {
        rows.push(RowSpec::note(format!("run {}", run_id.0)));
        if let Some(record) = app.runtime_runs.iter().find(|r| r.id == run_id) {
            if let Some(runner) = record.external_runner.as_ref() {
                for node in record.workflow.nodes.values() {
                    if let Some(node_run) = runner.node_run(node.id) {
                        if !node_run.selected_models.is_empty() {
                            rows.push(RowSpec::note(format!(
                                "{} route: {}",
                                node.title,
                                node_run.selected_models.join(" -> ")
                            )));
                        }
                        for diagnostic in &node_run.diagnostics {
                            rows.push(RowSpec::note(format!("[{}] {}", node.title, diagnostic)));
                        }
                    }
                }
            }
        }
        if let Some(activity) = app.activity_by_run.get(&run_id) {
            for call in &activity.calls {
                rows.push(RowSpec::note(format!(
                    "call {} -> {:?}",
                    call.tool.name(),
                    call.status
                )));
                if let Some(result) = &call.result {
                    rows.push(RowSpec::note(result.content.clone()));
                }
            }
            for event in &activity.audit {
                rows.push(RowSpec::note(format!(
                    "{} #{}: {}",
                    event.kind, event.sequence, event.message
                )));
            }
        }
        if let Some(state) = tab.dock_sessions.get(&session_id) {
            if let Some(conversation) = state.conversation.as_ref() {
                for message in &conversation.messages {
                    if message.run_id == run_id && message.author == MessageAuthor::Agent {
                        rows.push(RowSpec::note(format!("reply: {}", message.body)));
                    }
                }
            }
        }
    } else {
        rows.push(RowSpec::note("No runs for this session yet."));
    }
}
