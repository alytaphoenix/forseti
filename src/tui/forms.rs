use crate::app::{
    AgentField, BrowseKind, ContractSectionKind, DecisionOptionField, FilePredicateKind, Forseti,
    GateParameterField, HttpHeaderField, Message, ModelTargetField, ModelTargetMode, PathField,
    PredicateKind, ScopeLimit, StageField, ToolField,
};
use crate::model::{
    AgentMode, DecisionMode, DecisionProvider, EndTarget, FilePredicate, GitAction, GithubPrAction, GroupFlow,
    HttpMethod, JiraAction, LogicOperation, MAX_DECISION_OPTIONS, ModelTargetTier,
    ModelTargetTransport, NodeId, NodeKind, Point, Predicate, Rect, ReviewMode, ReviewRequirements,
    ReviewerKind, RouteStrategy, SectionId, SectionStatus, StartInput, StartInputKind, StartPolicy,
    StartSource, Value,
};
use crate::run::{NodeStatus, PendingHuman};

use super::widgets::{PanelSpec, RowAction, RowSpec, parse_f32};

const LOCK_REASON: &str = "run active";

#[allow(clippy::too_many_arguments)]
fn ti(
    key: String,
    label: &str,
    value: impl Into<String>,
    multiline: bool,
    enabled: bool,
    on_change: impl Fn(String) -> Message + 'static,
) -> RowSpec {
    RowSpec::text_input(key, label, value, multiline, on_change).enabled(enabled, LOCK_REASON)
}

fn with_err(row: RowSpec, app: &Forseti, id: NodeId, error_key: &str) -> RowSpec {
    row.error_key(error_key)
        .error(app.field_error(id, error_key).map(str::to_owned))
}

fn err_note(app: &Forseti, id: NodeId, error_key: &str) -> Option<RowSpec> {
    app.field_error(id, error_key)
        .map(|error| RowSpec::note(format!("error ({error_key}): {error}")))
}

fn btn(key: String, label: impl Into<String>, msg: Message, enabled: bool) -> RowSpec {
    RowSpec::button_if(key, label, msg, enabled, LOCK_REASON)
}

fn ch(
    key: String,
    label: &str,
    options: Vec<(String, Message)>,
    selected: usize,
    enabled: bool,
) -> RowSpec {
    let selected = selected.min(options.len().saturating_sub(1));
    RowSpec::choice(key, label, options, selected, enabled, LOCK_REASON)
}

fn review_policy(
    id: NodeId,
    reviews: &ReviewRequirements,
    active: bool,
    managed: bool,
    contract: bool,
) -> Vec<RowSpec> {
    let enabled = !active && !managed;
    let reason = if managed {
        "managed by incoming Contract"
    } else {
        LOCK_REASON
    };
    let plan_mode = if reviews.plan == ReviewMode::Required {
        ReviewMode::Off
    } else {
        ReviewMode::Required
    };
    let diff_mode = if reviews.diff == ReviewMode::Required {
        ReviewMode::Off
    } else {
        ReviewMode::Required
    };
    let plan_message = if contract {
        Message::SetContractPlanReview(id, plan_mode)
    } else {
        Message::SetPlanReview(id, plan_mode)
    };
    let diff_message = if contract {
        Message::SetContractDiffReview(id, diff_mode)
    } else {
        Message::SetDiffReview(id, diff_mode)
    };
    let reviewer_message = |reviewer| {
        if contract {
            Message::SetContractReviewer(id, reviewer)
        } else {
            Message::SetReviewer(id, reviewer)
        }
    };
    let mut rows = vec![RowSpec::note(if managed {
        "Managed by Contract — configure reviews on the incoming Contract."
    } else {
        "Review requirements"
    })];
    rows.push(RowSpec::toggle_if(
        format!("inspector:f:{}:plan_review", id.0),
        "Plan before work",
        reviews.plan == ReviewMode::Required,
        plan_message,
        enabled,
        reason,
    ));
    rows.push(RowSpec::toggle_if(
        format!("inspector:f:{}:diff_review", id.0),
        "Review before push",
        reviews.diff == ReviewMode::Required,
        diff_message,
        enabled,
        reason,
    ));
    rows.push(RowSpec::choice(
        format!("inspector:f:{}:reviewer", id.0),
        "Reviewer",
        vec![
            ("Human".into(), reviewer_message(ReviewerKind::Human)),
            ("Agent".into(), reviewer_message(ReviewerKind::Agent)),
            (
                "Agent → Human".into(),
                reviewer_message(ReviewerKind::AgentThenHuman),
            ),
        ],
        match reviews.reviewer {
            ReviewerKind::Human => 0,
            ReviewerKind::Agent => 1,
            ReviewerKind::AgentThenHuman => 2,
        },
        enabled,
        reason,
    ));
    if reviews.reviewer != ReviewerKind::Human {
        rows.push(
            RowSpec::text_input(
                format!("inspector:f:{}:reviewer_agent", id.0),
                "Reviewer agent ID",
                reviews.reviewer_agent_id.clone().unwrap_or_default(),
                false,
                move |value| {
                    if contract {
                        Message::SetContractReviewerAgent(id, value)
                    } else {
                        Message::SetReviewerAgent(id, value)
                    }
                },
            )
            .enabled(enabled, reason),
        );
    }
    rows
}

fn path_rows(
    prefix: &str,
    label: &str,
    value: &str,
    id: NodeId,
    field: PathField,
    browse: BrowseKind,
    active: bool,
) -> Vec<RowSpec> {
    vec![
        ti(
            format!("{prefix}:path"),
            label,
            value,
            false,
            !active,
            move |v| Message::SetNodePathString(id, field, v),
        ),
        btn(
            format!("{prefix}:browse"),
            format!("Browse {label}"),
            Message::BrowseNodePath(id, browse),
            !active,
        ),
    ]
}

fn timeout_rows(app: &Forseti, id: NodeId, active: bool, prefix: &str) -> Vec<RowSpec> {
    let timeout = app.draft_ref(id, "timeout").unwrap_or("");
    vec![with_err(
        ti(
            format!("{prefix}:timeout"),
            "Timeout seconds",
            timeout,
            false,
            !active,
            move |v| Message::SetStageField(id, StageField::Timeout, v),
        ),
        app,
        id,
        "timeout",
    )]
}

fn max_bytes_rows(app: &Forseti, id: NodeId, active: bool, prefix: &str) -> Vec<RowSpec> {
    let limit = app.draft_ref(id, "max_bytes").unwrap_or("");
    vec![with_err(
        ti(
            format!("{prefix}:max_bytes"),
            "Max bytes",
            limit,
            false,
            !active,
            move |v| Message::SetStageField(id, StageField::MaxBytes, v),
        ),
        app,
        id,
        "max_bytes",
    )]
}

fn status_label(status: NodeStatus) -> &'static str {
    match status {
        NodeStatus::Pending => "Pending",
        NodeStatus::Running => "Running",
        NodeStatus::Waiting => "Waiting",
        NodeStatus::Succeeded => "Succeeded",
        NodeStatus::Failed => "Failed",
        NodeStatus::Skipped => "Skipped",
    }
}

fn section_status_label(status: SectionStatus) -> &'static str {
    match status {
        SectionStatus::Pending => "Pending",
        SectionStatus::Running => "Running",
        SectionStatus::Complete => "Complete",
        SectionStatus::Failed => "Failed",
        SectionStatus::Skipped => "Skipped",
    }
}

fn push_text_lines(rows: &mut Vec<RowSpec>, text: &str) {
    if text.is_empty() {
        rows.push(RowSpec::muted("(empty)"));
        return;
    }
    for line in text.split('\n') {
        rows.push(RowSpec::note(if line.is_empty() { " " } else { line }));
    }
}

pub fn inspector_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let active = app.run_active();
    let mut rows = Vec::new();

    if let Some(id) = tab.selected_node {
        if let Some(node) = tab.workflow.nodes.get(&id) {
            rows.push(RowSpec::heading(format!(
                "{} · {}",
                node.kind.kind_label(),
                node.kind.template_category()
            )));
            match tab.workflow.validate() {
                Ok(()) => rows.push(RowSpec::muted("Validation: graph structure OK")),
                Err(error) => rows.push(RowSpec::note(format!("Validation: {error}"))),
            }
            let node_errors: Vec<_> = tab
                .field_errors
                .iter()
                .filter(|((node_id, _), _)| *node_id == id)
                .collect();
            if node_errors.is_empty() {
                rows.push(RowSpec::muted("No field validation errors"));
            } else {
                for ((_, key), error) in node_errors {
                    rows.push(RowSpec::note(format!("error ({key}): {error}")));
                }
            }
            if active {
                rows.push(RowSpec::note("Run in progress — editing is locked"));
            }
            rows.push(ti(
                "inspector:title".into(),
                "Node title",
                &node.title,
                false,
                !active,
                move |v| Message::SetNodeTitle(id, v),
            ));
            let px = node.position.x;
            let py = node.position.y;
            rows.push(ti(
                "inspector:pos_x".into(),
                "Position X",
                px.to_string(),
                false,
                !active,
                move |v| {
                    Message::CanvasMoveNode(
                        id,
                        Point {
                            x: parse_f32(&v).unwrap_or(px),
                            y: py,
                        },
                    )
                },
            ));
            rows.push(ti(
                "inspector:pos_y".into(),
                "Position Y",
                py.to_string(),
                false,
                !active,
                move |v| {
                    Message::CanvasMoveNode(
                        id,
                        Point {
                            x: px,
                            y: parse_f32(&v).unwrap_or(py),
                        },
                    )
                },
            ));
            rows.push(btn(
                "inspector:duplicate".into(),
                "Duplicate",
                Message::DuplicateSelected,
                !active,
            ));
            rows.push(RowSpec::button_if(
                "inspector:save-template",
                "Save to library",
                Message::OpenSaveTemplate,
                !active && !app.library_read_only,
                if active {
                    LOCK_REASON
                } else {
                    "library is read-only"
                },
            ));
            rows.push(btn(
                "inspector:delete".into(),
                "Delete",
                Message::CanvasDeleteSelected,
                !active,
            ));
            rows.push(RowSpec::local(
                "local:open-connection",
                "Connect node / edge...",
                None,
            ));

            rows.push(RowSpec::heading("Configuration"));
            rows.extend(node_form(app, id, &node.kind, active));

            rows.push(RowSpec::heading("Connections"));
            let incident = tab.workflow.incident_edges(id);
            if incident.is_empty() {
                rows.push(RowSpec::muted("No connections yet"));
            }
            for (index, (edge, direction)) in incident.into_iter().enumerate() {
                let other_id = if edge.from == id { edge.to } else { edge.from };
                let other = tab.workflow.node_title(other_id).unwrap_or("?");
                rows.push(RowSpec::note(format!(
                    "{direction}: {other} ({:?} -> {:?})",
                    edge.from_port, edge.to_port
                )));
                rows.push(btn(
                    format!("inspector:incident:{index}:remove"),
                    "Remove connection",
                    Message::DisconnectEdge(edge),
                    !active,
                ));
            }

            if let Some(run) = app.node_run(id) {
                rows.push(RowSpec::heading("Latest run"));
                rows.push(RowSpec::note(format!(
                    "Status: {}",
                    status_label(run.status)
                )));
                for diagnostic in &run.diagnostics {
                    rows.push(RowSpec::note(format!("diagnostic: {diagnostic}")));
                }
                for model in &run.selected_models {
                    rows.push(RowSpec::note(format!("Model: {model}")));
                }
                for call in &run.tool_calls {
                    let badge = if call.is_error { "Error" } else { "OK" };
                    rows.push(RowSpec::note(format!(
                        "{} · {badge} · {:.1}s",
                        call.name,
                        call.duration.as_secs_f64()
                    )));
                    if !call.diagnostic.is_empty() {
                        rows.push(RowSpec::muted(&call.diagnostic));
                    }
                }
            }
            return PanelSpec::new("inspector", "Configure", rows);
        }
    }

    if let Some(edge) = tab.selected_edge {
        let source = tab
            .workflow
            .node_title(edge.from)
            .unwrap_or("Missing source")
            .to_owned();
        let target = tab
            .workflow
            .node_title(edge.to)
            .unwrap_or("Missing target")
            .to_owned();
        rows.push(RowSpec::heading("Connection"));
        rows.push(RowSpec::note(format!("Source: {source}")));
        rows.push(RowSpec::note(format!("Target: {target}")));
        rows.push(btn(
            "inspector:edge:disconnect".into(),
            "Disconnect",
            Message::DisconnectEdge(edge),
            !active,
        ));
        return PanelSpec::new("inspector", "Configure", rows);
    }

    if let Some(section_id) = tab.selected_section {
        return section_panel(app, section_id);
    }

    rows.push(RowSpec::note(
        "Select a node, connection, or section to configure it.",
    ));
    rows.push(RowSpec::muted(
        "Ctrl+N: new workflow · Enter on an outline row: configure",
    ));
    PanelSpec::new("inspector", "Configure", rows)
}

fn section_panel(app: &Forseti, id: SectionId) -> PanelSpec {
    let tab = app.active_tab();
    let active = app.run_active();
    let mut rows = Vec::new();
    let Some(frame) = tab.workflow.sections.get(&id) else {
        rows.push(RowSpec::note("Section no longer exists."));
        return PanelSpec::new("inspector", "Configure", rows);
    };
    let status = tab
        .runner
        .as_ref()
        .map(|runner| runner.section_status(id))
        .filter(|status| !matches!(status, SectionStatus::Pending));
    rows.push(RowSpec::heading(match status {
        Some(status) => format!("Section · {}", section_status_label(status)),
        None => "Section".to_owned(),
    }));
    if active {
        rows.push(RowSpec::note("Run in progress — editing is locked"));
    }
    rows.push(ti(
        "inspector:section:name".into(),
        "Section name",
        &frame.name,
        false,
        !active,
        move |v| Message::SetSectionName(id, v),
    ));
    let rect = frame.rect;
    rows.push(ti(
        "inspector:section:x".into(),
        "X",
        rect.x.to_string(),
        false,
        !active,
        move |v| Message::CanvasMoveSection {
            id,
            position: Point {
                x: parse_f32(&v).unwrap_or(rect.x),
                y: rect.y,
            },
        },
    ));
    rows.push(ti(
        "inspector:section:y".into(),
        "Y",
        rect.y.to_string(),
        false,
        !active,
        move |v| Message::CanvasMoveSection {
            id,
            position: Point {
                x: rect.x,
                y: parse_f32(&v).unwrap_or(rect.y),
            },
        },
    ));
    rows.push(ti(
        "inspector:section:width".into(),
        "Width",
        rect.width.to_string(),
        false,
        !active,
        move |v| Message::CanvasResizeSection {
            id,
            rect: Rect {
                width: parse_f32(&v).unwrap_or(rect.width),
                ..rect
            },
        },
    ));
    rows.push(ti(
        "inspector:section:height".into(),
        "Height",
        rect.height.to_string(),
        false,
        !active,
        move |v| Message::CanvasResizeSection {
            id,
            rect: Rect {
                height: parse_f32(&v).unwrap_or(rect.height),
                ..rect
            },
        },
    ));

    rows.push(RowSpec::heading("Blocks"));
    let members = tab.workflow.section_members(id);
    if members.is_empty() {
        rows.push(RowSpec::muted(
            "No blocks inside this frame yet; move a node so its centre is inside the frame.",
        ));
    }
    for member in members {
        if let Some(node) = tab.workflow.nodes.get(&member) {
            rows.push(btn(
                format!("inspector:section:member:{}", member.0),
                node.title.clone(),
                Message::CanvasSelectNode(member),
                !active,
            ));
        }
    }

    rows.push(RowSpec::heading("Execution"));
    rows.push(RowSpec::muted(
        "Every section feeding this one finishes before any of its blocks starts.",
    ));
    let upstream: Vec<String> = tab
        .workflow
        .upstream_sections(id)
        .into_iter()
        .filter_map(|sid| tab.workflow.sections.get(&sid))
        .map(|s| s.name.clone())
        .collect();
    if upstream.is_empty() {
        rows.push(RowSpec::muted("No section feeds this one."));
    } else {
        rows.push(RowSpec::note(format!("Fed by: {}", upstream.join(", "))));
    }

    rows.push(btn(
        "inspector:section:fit".into(),
        "Fit to contents",
        Message::FitSectionToContents(id),
        !active,
    ));
    rows.push(btn(
        "inspector:section:delete".into(),
        "Delete section",
        Message::DeleteSelectedSection,
        !active,
    ));
    rows.push(RowSpec::muted(
        "Deleting a section keeps its blocks: they become unsectioned.",
    ));
    PanelSpec::new("inspector", "Configure", rows)
}

#[allow(clippy::too_many_arguments)]
fn field(
    key: &str,
    label: &str,
    value: impl Into<String>,
    multiline: bool,
    active: bool,
    on_change: impl Fn(String) -> Message + 'static,
) -> RowSpec {
    ti(
        format!("inspector:f:{key}"),
        label,
        value,
        multiline,
        !active,
        on_change,
    )
}

#[allow(clippy::too_many_arguments)]
fn field_err(
    app: &Forseti,
    id: NodeId,
    key: &str,
    label: &str,
    value: impl Into<String>,
    multiline: bool,
    active: bool,
    on_change: impl Fn(String) -> Message + 'static,
) -> RowSpec {
    let row = field(key, label, value, multiline, active, on_change);
    with_err(row, app, id, key)
}

fn node_form(app: &Forseti, id: NodeId, kind: &NodeKind, active: bool) -> Vec<RowSpec> {
    let mut out: Vec<RowSpec> = Vec::new();
    match kind {
        NodeKind::WebhookTrigger(definition) => {
            out.push(field_err(
                app,
                id,
                "webhook_path",
                "Path",
                &definition.path,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::WebhookPath, v),
            ));
            out.push(field_err(
                app,
                id,
                "webhook_token_env",
                "Token environment name",
                &definition.token_env,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::WebhookTokenEnv, v),
            ));
            out.push(RowSpec::muted("Listens on 127.0.0.1:8787. Send an authenticated POST with a bearer token from the named environment variable; each request starts one durable run with the body as text."));
        }
        NodeKind::Chat { text } => {
            out.push(RowSpec::muted("Chat text is edited in the Input panel."));
            push_text_lines(&mut out, text);
        }
        NodeKind::Image { path } => {
            out.extend(path_rows(
                "inspector:image",
                "Image path",
                path.to_str().unwrap_or(""),
                id,
                PathField::Image,
                BrowseKind::Image,
                active,
            ));
        }
        NodeKind::Media { path } => {
            out.extend(path_rows(
                "inspector:media",
                "Media path",
                path.to_str().unwrap_or(""),
                id,
                PathField::Media,
                BrowseKind::Media,
                active,
            ));
        }
        NodeKind::Scope {
            root,
            max_file_bytes,
            max_total_bytes,
        } => {
            out.extend(path_rows(
                "inspector:scope",
                "Scope root",
                root.to_str().unwrap_or(""),
                id,
                PathField::ScopeRoot,
                BrowseKind::ScopeFile,
                active,
            ));
            out.push(btn(
                "inspector:f:scope_dir".into(),
                "Browse folder",
                Message::BrowseNodePath(id, BrowseKind::ScopeDirectory),
                !active,
            ));
            let file_limit = app.draft(id, "max_file_bytes", max_file_bytes.to_string());
            out.push(field_err(
                app,
                id,
                "max_file_bytes",
                "Max file bytes",
                file_limit,
                false,
                active,
                move |v| Message::SetScopeLimit(id, ScopeLimit::MaxFileBytes, v),
            ));
            let total_limit = app.draft(id, "max_total_bytes", max_total_bytes.to_string());
            out.push(field_err(
                app,
                id,
                "max_total_bytes",
                "Max total bytes",
                total_limit,
                false,
                active,
                move |v| Message::SetScopeLimit(id, ScopeLimit::MaxTotalBytes, v),
            ));
        }
        NodeKind::Agent(agent) => {
            out.push(ch(
                "inspector:f:agent_mode".into(),
                "Agent mode",
                vec![
                    (
                        "Embedded".into(),
                        Message::SetAgentMode(id, AgentMode::Embedded),
                    ),
                    (
                        "External MCP".into(),
                        Message::SetAgentMode(id, AgentMode::External),
                    ),
                    (
                        "Orchestrator".into(),
                        Message::SetAgentMode(id, AgentMode::Orchestrator),
                    ),
                ],
                match agent.mode {
                    AgentMode::Embedded => 0,
                    AgentMode::External => 1,
                    AgentMode::Orchestrator => 2,
                },
                !active,
            ));

            let can_route = agent.mode == AgentMode::Embedded && agent.acp.is_none();
            out.push(ch(
                "inspector:f:agent_route".into(),
                "Workflow route",
                vec![
                    ("Off".into(), Message::SetAgentRouteEnabled(id, false)),
                    ("Enforced".into(), Message::SetAgentRouteEnabled(id, true)),
                ],
                usize::from(agent.route.enabled && can_route),
                !active && can_route,
            ));
            if agent.route.enabled && can_route {
                out.push(RowSpec::muted(
                    "Routed graphs require embedded agents and data input/output edges.",
                ));
                out.push(ch(
                    "inspector:f:agent_strategy".into(),
                    "Route policy",
                    vec![
                        (
                            "Efficient first".into(),
                            Message::SetAgentRouteStrategy(id, RouteStrategy::EfficientFirst),
                        ),
                        (
                            "Efficient only".into(),
                            Message::SetAgentRouteStrategy(id, RouteStrategy::EfficientOnly),
                        ),
                        (
                            "Capable only".into(),
                            Message::SetAgentRouteStrategy(id, RouteStrategy::CapableOnly),
                        ),
                    ],
                    match agent.route.strategy {
                        RouteStrategy::EfficientFirst => 0,
                        RouteStrategy::EfficientOnly => 1,
                        RouteStrategy::CapableOnly => 2,
                    },
                    !active,
                ));
            }
            let agent_id_editable =
                matches!(agent.mode, AgentMode::External | AgentMode::Orchestrator);
            out.push(
                RowSpec::text_input(
                    "inspector:f:agent_id",
                    "Agent ID",
                    agent.agent_id.clone(),
                    false,
                    move |v| Message::SetAgentId(id, v),
                )
                .enabled(
                    !active && agent_id_editable,
                    if active {
                        LOCK_REASON
                    } else {
                        "Agent ID applies to External MCP / Orchestrator modes"
                    },
                ),
            );

            if agent_id_editable {
                out.push(ch(
                    "inspector:f:agent_start".into(),
                    "Start",
                    vec![
                        (
                            "Immediate".into(),
                            Message::SetAgentStart(id, StartPolicy::Immediate),
                        ),
                        (
                            "Manual".into(),
                            Message::SetAgentStart(id, StartPolicy::Manual),
                        ),
                        (
                            "Scheduled".into(),
                            Message::SetAgentStart(
                                id,
                                StartPolicy::ScheduledAt(crate::task::now_ms() as i64 + 3_600_000),
                            ),
                        ),
                    ],
                    match agent.start {
                        StartPolicy::Immediate => 0,
                        StartPolicy::Manual => 1,
                        StartPolicy::ScheduledAt(_) => 2,
                    },
                    !active,
                ));
                if matches!(agent.start, StartPolicy::ScheduledAt(_)) {
                    let draft = app
                        .active_tab()
                        .schedule_drafts
                        .get(&id)
                        .map(String::as_str)
                        .unwrap_or("");
                    out.push(field_err(
                        app,
                        id,
                        "schedule",
                        "UTC start (YYYY-MM-DD HH:MM)",
                        draft,
                        false,
                        active,
                        move |v| Message::SetAgentSchedule(id, v),
                    ));
                }
                if let Some(reviews) = app.active_tab().workflow.contract_reviews(id) {
                    out.extend(review_policy(id, &reviews, active, true, false));
                } else {
                    out.extend(review_policy(id, &agent.reviews, active, false, false));
                }
            }

            if agent.mode == AgentMode::Embedded {
                out.push(ch(
                    "inspector:f:agent_transport".into(),
                    "Transport",
                    vec![
                        ("HTTP model".into(), Message::SetAgentAcpEnabled(id, false)),
                        ("ACP stdio".into(), Message::SetAgentAcpEnabled(id, true)),
                    ],
                    usize::from(agent.acp.is_some()),
                    !active,
                ));
            }
            if let Some(acp) = &agent.acp {
                let args_text = app
                    .draft_ref(id, "acp_args")
                    .map(str::to_owned)
                    .unwrap_or_else(|| acp.args.join(" "));
                let timeout_text = app
                    .draft_ref(id, "acp_timeout")
                    .map(str::to_owned)
                    .unwrap_or_else(|| acp.timeout_secs.to_string());
                out.push(field(
                    "acp_command",
                    "ACP command",
                    &acp.command,
                    false,
                    active,
                    move |v| Message::SetAgentField(id, AgentField::AcpCommand, v),
                ));
                out.push(field(
                    "acp_args",
                    "ACP arguments (space-separated)",
                    &args_text,
                    false,
                    active,
                    move |v| Message::SetAgentField(id, AgentField::AcpArgs, v),
                ));
                out.push(ch(
                    "inspector:f:acp_auto".into(),
                    "Tool permissions",
                    vec![
                        (
                            "Require approval".into(),
                            Message::SetAgentAcpAutoApprove(id, false),
                        ),
                        (
                            "Auto-approve".into(),
                            Message::SetAgentAcpAutoApprove(id, true),
                        ),
                    ],
                    usize::from(acp.auto_approve),
                    !active,
                ));
                out.push(field(
                    "acp_timeout",
                    "ACP timeout (seconds)",
                    &timeout_text,
                    false,
                    active,
                    move |v| Message::SetAgentField(id, AgentField::AcpTimeout, v),
                ));
                out.push(btn(
                    "inspector:f:vali_preset".into(),
                    "Apply Vali preset",
                    Message::SetAgentAcpValiPreset(id),
                    !active,
                ));
                out.push(btn(
                    "inspector:f:vibe_preset".into(),
                    "Apply Vibe preset",
                    Message::SetAgentAcpVibePreset(id),
                    !active,
                ));
                out.push(RowSpec::muted("Runs turns through the ACP subprocess over stdio. Presets launch `vali acp --bot <slug>` or Vibe's `vibe-acp` (Vibe auth comes from `vibe` login or MISTRAL_API_KEY)."));
            } else {
                out.push(field(
                    "agent_base_url",
                    "Base URL",
                    &agent.base_url,
                    false,
                    active,
                    move |v| Message::SetAgentField(id, AgentField::BaseUrl, v),
                ));
                out.push(field(
                    "agent_api_key_env",
                    "API-key environment name",
                    &agent.api_key_env,
                    false,
                    active,
                    move |v| Message::SetAgentField(id, AgentField::ApiKeyEnv, v),
                ));
                out.push(field(
                    "agent_eff_model",
                    "Efficient model",
                    &agent.efficient_model,
                    false,
                    active,
                    move |v| Message::SetAgentField(id, AgentField::EfficientModel, v),
                ));
                out.push(field(
                    "agent_cap_model",
                    "Capable model",
                    &agent.capable_model,
                    false,
                    active,
                    move |v| Message::SetAgentField(id, AgentField::CapableModel, v),
                ));
            }
            if agent.mode == AgentMode::Embedded {
                out.push(RowSpec::muted("Tier targets override the Default HTTP model for Switchyard routing (or Efficient/Capable-only strategy). ACP targets run a subprocess per call and return text only."));
                for tier in [ModelTargetTier::Efficient, ModelTargetTier::Capable] {
                    out.extend(model_target_tier_rows(app, id, agent, tier, active));
                }
            }
            out.push(field(
                "agent_system",
                "System prompt",
                &agent.system_prompt,
                true,
                active,
                move |v| Message::SetAgentField(id, AgentField::SystemPrompt, v),
            ));
            out.push(RowSpec::heading("Skills"));
            for (index, skill) in agent.skills.iter().enumerate() {
                out.push(field(
                    &format!("skill_{index}"),
                    "Skill file or directory",
                    skill.to_str().unwrap_or(""),
                    false,
                    active,
                    move |v| Message::SetAgentSkill(id, index, v),
                ));
                out.push(btn(
                    format!("inspector:f:skill_{index}:rm"),
                    "Remove skill",
                    Message::RemoveAgentSkill(id, index),
                    !active,
                ));
            }
            out.push(btn(
                "inspector:f:skill_add".into(),
                "Add skill",
                Message::AddAgentSkill(id),
                !active,
            ));
            out.push(RowSpec::muted("A directory reads <dir>/SKILL.md. Skill text is inlined into the system prompt when a run starts; the saved workflow keeps the paths."));
            out.push(RowSpec::muted("Switchyard Auto — efficient first"));
        }
        NodeKind::AgentGroup(group) => {
            out.push(RowSpec::note(format!(
                "{} members · {} · {}",
                group.members.len(),
                match group.flow {
                    GroupFlow::Sequential => "sequential",
                    GroupFlow::Parallel => "parallel",
                },
                match group.start {
                    StartPolicy::Immediate => "immediate",
                    StartPolicy::Manual => "manual",
                    StartPolicy::ScheduledAt(_) => "scheduled",
                }
            )));
            out.push(ch(
                "inspector:f:group_flow".into(),
                "Flow",
                vec![
                    (
                        "Sequential".into(),
                        Message::SetGroupFlow(id, GroupFlow::Sequential),
                    ),
                    (
                        "Parallel".into(),
                        Message::SetGroupFlow(id, GroupFlow::Parallel),
                    ),
                ],
                match group.flow {
                    GroupFlow::Sequential => 0,
                    GroupFlow::Parallel => 1,
                },
                !active,
            ));
            out.push(ch(
                "inspector:f:group_start".into(),
                "Start",
                vec![
                    (
                        "Immediate".into(),
                        Message::SetGroupStart(id, StartPolicy::Immediate),
                    ),
                    (
                        "Manual".into(),
                        Message::SetGroupStart(id, StartPolicy::Manual),
                    ),
                    (
                        "Scheduled".into(),
                        Message::SetGroupStart(
                            id,
                            StartPolicy::ScheduledAt(crate::task::now_ms() as i64 + 3_600_000),
                        ),
                    ),
                ],
                match group.start {
                    StartPolicy::Immediate => 0,
                    StartPolicy::Manual => 1,
                    StartPolicy::ScheduledAt(_) => 2,
                },
                !active,
            ));
            if matches!(group.start, StartPolicy::ScheduledAt(_)) {
                let draft = app
                    .active_tab()
                    .schedule_drafts
                    .get(&id)
                    .map(String::as_str)
                    .unwrap_or("");
                out.push(field_err(
                    app,
                    id,
                    "schedule",
                    "UTC start (YYYY-MM-DD HH:MM)",
                    draft,
                    false,
                    active,
                    move |v| Message::SetGroupSchedule(id, v),
                ));
            }
            if let Some(reviews) = app.active_tab().workflow.contract_reviews(id) {
                out.extend(review_policy(id, &reviews, active, true, false));
            } else {
                out.extend(review_policy(id, &group.reviews, active, false, false));
            }
            for (index, member) in group.members.iter().enumerate() {
                out.push(RowSpec::heading(format!("Member {}", index + 1)));
                out.push(field(
                    &format!("member_{index}_agent"),
                    "Agent ID",
                    &member.agent_id,
                    false,
                    active,
                    move |v| Message::SetGroupMemberAgent(id, index, v),
                ));
                out.push(field(
                    &format!("member_{index}_instr"),
                    "Instructions",
                    &member.instructions,
                    true,
                    active,
                    move |v| Message::SetGroupMemberInstructions(id, index, v),
                ));
                out.push(btn(
                    format!("inspector:f:member_{index}:rm"),
                    "Remove member",
                    Message::RemoveGroupMember(id, index),
                    !active,
                ));
            }
            out.push(btn(
                "inspector:f:member_add".into(),
                "Add member",
                Message::AddGroupMember(id),
                !active,
            ));
        }
        NodeKind::Tool(tool) => {
            let tool_name = app.draft_ref(id, "name").unwrap_or(&tool.name);
            out.push(field_err(
                app,
                id,
                "name",
                "Model-visible name",
                tool_name,
                false,
                active,
                move |v| Message::SetToolField(id, ToolField::Name, v),
            ));
            out.push(field(
                "tool_desc",
                "Description",
                &tool.description,
                true,
                active,
                move |v| Message::SetToolField(id, ToolField::Description, v),
            ));
            let schema = app.draft_ref(id, "schema").unwrap_or("");
            out.push(field_err(
                app,
                id,
                "schema",
                "JSON parameter schema",
                schema,
                true,
                active,
                move |v| Message::SetToolField(id, ToolField::Schema, v),
            ));
            out.push(field(
                "tool_prog",
                "Executable program",
                &tool.program,
                false,
                active,
                move |v| Message::SetToolField(id, ToolField::Program, v),
            ));
            out.push(RowSpec::heading("Fixed arguments"));
            for (index, argument) in tool.args.iter().enumerate() {
                out.push(field(
                    &format!("tool_arg_{index}"),
                    "Fixed argument",
                    argument,
                    false,
                    active,
                    move |v| Message::SetToolArg(id, index, v),
                ));
                out.push(btn(
                    format!("inspector:f:tool_arg_{index}:rm"),
                    "Remove fixed argument",
                    Message::RemoveToolArg(id, index),
                    !active,
                ));
            }
            out.push(btn(
                "inspector:f:tool_arg_add".into(),
                "Add fixed argument",
                Message::AddToolArg(id),
                !active,
            ));
            let working_dir = tool
                .working_dir
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Run working directory".into());
            out.push(RowSpec::note(format!("Working directory: {working_dir}")));
            out.push(btn(
                "inspector:f:tool_wd:browse".into(),
                "Browse working directory",
                Message::BrowseNodePath(id, BrowseKind::WorkingDirectory),
                !active,
            ));
            let timeout = app.draft_ref(id, "timeout").unwrap_or("");
            out.push(field_err(
                app,
                id,
                "timeout",
                "Timeout seconds",
                timeout,
                false,
                active,
                move |v| Message::SetToolField(id, ToolField::Timeout, v),
            ));
            out.push(RowSpec::muted("Local execution: Brokered calls run with the executing Forseti process's permissions. Built-in agent tools and direct process/network access are not contained."));
        }
        NodeKind::Logic { operation } => {
            out.push(RowSpec::note(format!("Current: {operation:?}")));
            out.push(ch(
                "inspector:f:logic_op".into(),
                "Operation",
                vec![
                    (
                        "And".into(),
                        Message::SetLogicOperation(id, LogicOperation::And),
                    ),
                    (
                        "Or".into(),
                        Message::SetLogicOperation(id, LogicOperation::Or),
                    ),
                    (
                        "Xor".into(),
                        Message::SetLogicOperation(id, LogicOperation::Xor),
                    ),
                    (
                        "Not".into(),
                        Message::SetLogicOperation(id, LogicOperation::Not),
                    ),
                ],
                match operation {
                    LogicOperation::And => 0,
                    LogicOperation::Or => 1,
                    LogicOperation::Xor => 2,
                    LogicOperation::Not => 3,
                },
                !active,
            ));
        }
        NodeKind::Conditional { predicate } => {
            let current = PredicateKind::from_predicate(predicate);
            out.push(predicate_kind_choice(
                "inspector:f:cond_kind",
                "Predicate",
                current,
                !active,
                move |k| Message::SetPredicateKind(id, k),
            ));
            if let Predicate::Contains(pattern)
            | Predicate::Equals(pattern)
            | Predicate::Matches(pattern) = predicate
            {
                out.push(field(
                    "cond_pattern",
                    "Pattern",
                    pattern,
                    false,
                    active,
                    move |v| Message::SetConditionalPattern(id, v),
                ));
            }
        }
        NodeKind::HumanGate {
            instructions,
            parameters,
        } => {
            out.push(field(
                "gate_instr",
                "Instructions",
                instructions,
                true,
                active,
                move |v| Message::SetGateInstructions(id, v),
            ));
            if let Some(e) = err_note(app, id, "parameters") {
                out.push(e);
            }
            out.push(RowSpec::heading("Questions"));
            for (index, parameter) in parameters.iter().enumerate() {
                out.push(field(
                    &format!("gp_{index}_name"),
                    "Answer name",
                    &parameter.name,
                    false,
                    active,
                    move |v| Message::SetGateParameter(id, index, GateParameterField::Name, v),
                ));
                out.push(field(
                    &format!("gp_{index}_prompt"),
                    "Question shown at the gate",
                    &parameter.prompt,
                    false,
                    active,
                    move |v| Message::SetGateParameter(id, index, GateParameterField::Prompt, v),
                ));
                out.push(RowSpec::toggle_if(
                    format!("inspector:f:gp_{index}_req"),
                    "Required",
                    parameter.required,
                    Message::SetGateParameterRequired(id, index, !parameter.required),
                    !active,
                    LOCK_REASON,
                ));
                out.push(btn(
                    format!("inspector:f:gp_{index}:rm"),
                    "Remove question",
                    Message::RemoveGateParameter(id, index),
                    !active,
                ));
            }
            out.push(btn(
                "inspector:f:gp_add".into(),
                "Add question",
                Message::AddGateParameter(id),
                !active,
            ));
            out.push(RowSpec::muted("Answers leave the gate on the Response port as a JSON object. A required answer must be non-blank before the gate can be approved."));
        }
        NodeKind::Decision(definition) => {
            out.push(ch(
                "inspector:f:dec_mode".into(),
                "Mode",
                vec![
                    (
                        "Rules".into(),
                        Message::SetDecisionMode(id, DecisionMode::Rules),
                    ),
                    (
                        "Model".into(),
                        Message::SetDecisionMode(id, DecisionMode::Model),
                    ),
                    (
                        "Logic".into(),
                        Message::SetDecisionMode(id, DecisionMode::Logic),
                    ),
                ],
                match definition.mode {
                    DecisionMode::Rules => 0,
                    DecisionMode::Model => 1,
                    DecisionMode::Logic => 2,
                },
                !active,
            ));
            if let Some(e) = err_note(app, id, "decision_mode") {
                out.push(e);
            }
            out.push(RowSpec::heading("Options"));
            if let Some(e) = err_note(app, id, "decision_options") {
                out.push(e);
            }
            for (index, option) in definition.options.iter().enumerate() {
                let option_key = format!("decision_option_{index}_id");
                out.push(field_err(
                    app,
                    id,
                    &option_key,
                    "Option id",
                    &option.id,
                    false,
                    active,
                    move |v| Message::SetDecisionOption(id, index, DecisionOptionField::Id, v),
                ));
                out.push(field(
                    &format!("dec_opt_{index}_desc"),
                    "Description",
                    &option.description,
                    false,
                    active,
                    move |v| {
                        Message::SetDecisionOption(id, index, DecisionOptionField::Description, v)
                    },
                ));
                out.push(btn(
                    format!("inspector:f:dec_opt_{index}:rm"),
                    "Remove option",
                    Message::RemoveDecisionOption(id, index),
                    !active && definition.options.len() > 2,
                ));
                out.push(RowSpec::muted(format!("output port {}", index + 1)));
            }
            let add_enabled = !active
                && definition.mode != DecisionMode::Logic
                && definition.options.len() < MAX_DECISION_OPTIONS;
            out.push(RowSpec::button_if(
                "inspector:f:dec_opt_add",
                "Add option",
                Message::AddDecisionOption(id),
                add_enabled,
                if active {
                    LOCK_REASON
                } else {
                    "Logic mode or maximum options reached"
                },
            ));
            out.push(RowSpec::muted(
                "Only the chosen branch emits. The Response port carries the choice as JSON.",
            ));
            if definition.mode == DecisionMode::Rules {
                out.push(RowSpec::heading("Rules"));
                if let Some(e) = err_note(app, id, "decision_rules") {
                    out.push(e);
                }
                for (index, rule) in definition.rules.iter().enumerate() {
                    let current = PredicateKind::from_predicate(&rule.predicate);
                    out.push(predicate_kind_choice(
                        &format!("inspector:f:dr_{index}_kind"),
                        "Rule predicate",
                        current,
                        !active,
                        move |k| Message::SetDecisionRuleKind(id, index, k),
                    ));
                    if let Predicate::Contains(pattern)
                    | Predicate::Equals(pattern)
                    | Predicate::Matches(pattern) = &rule.predicate
                    {
                        out.push(field(
                            &format!("dr_{index}_pattern"),
                            "Pattern",
                            pattern,
                            false,
                            active,
                            move |v| Message::SetDecisionRulePattern(id, index, v),
                        ));
                    }
                    let opts: Vec<(String, Message)> = definition
                        .options
                        .iter()
                        .map(|o| {
                            (
                                o.id.clone(),
                                Message::SetDecisionRuleOption(id, index, o.id.clone()),
                            )
                        })
                        .collect();
                    let sel = definition
                        .options
                        .iter()
                        .position(|o| o.id == rule.option)
                        .unwrap_or(0);
                    out.push(ch(
                        format!("inspector:f:dr_{index}_opt"),
                        "Target option",
                        opts,
                        sel,
                        !active,
                    ));
                    out.push(btn(
                        format!("inspector:f:dr_{index}:rm"),
                        "Remove rule",
                        Message::RemoveDecisionRule(id, index),
                        !active,
                    ));
                }
                out.push(btn(
                    "inspector:f:dr_add".into(),
                    "Add rule",
                    Message::AddDecisionRule(id),
                    !active,
                ));
                let fb_opts: Vec<(String, Message)> = definition
                    .options
                    .iter()
                    .map(|o| (o.id.clone(), Message::SetDecisionFallback(id, o.id.clone())))
                    .collect();
                let fb_sel = definition
                    .options
                    .iter()
                    .position(|o| o.id == definition.fallback)
                    .unwrap_or(0);
                out.push(ch(
                    "inspector:f:dec_fb".into(),
                    "Fallback",
                    fb_opts,
                    fb_sel,
                    !active,
                ));
                if let Some(e) = err_note(app, id, "decision_fallback") {
                    out.push(e);
                }
                out.push(RowSpec::muted("The first rule that matches any received value wins; otherwise the fallback option is taken."));
            } else if definition.mode == DecisionMode::Model {
                out.push(ch(
                    "inspector:f:dec_prov".into(),
                    "Provider",
                    vec![
                        (
                            "System One".into(),
                            Message::SetDecisionProvider(id, DecisionProvider::SystemOne),
                        ),
                        (
                            "Chat".into(),
                            Message::SetDecisionProvider(id, DecisionProvider::Chat),
                        ),
                    ],
                    match definition.model.provider {
                        DecisionProvider::SystemOne => 0,
                        DecisionProvider::Chat => 1,
                    },
                    !active,
                ));
                out.push(field_err(
                    app,
                    id,
                    "decision_endpoint",
                    "Endpoint URL",
                    &definition.model.endpoint,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::DecisionEndpoint, v),
                ));
                out.push(field_err(
                    app,
                    id,
                    "decision_api_key_env",
                    "API-key environment name",
                    &definition.model.api_key_env,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::DecisionApiKeyEnv, v),
                ));
                out.push(field_err(
                    app,
                    id,
                    "decision_model",
                    "Model",
                    &definition.model.model,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::DecisionModel, v),
                ));
                out.push(field_err(
                    app,
                    id,
                    "decision_instructions",
                    "Instructions",
                    &definition.model.instructions,
                    true,
                    active,
                    move |v| Message::SetStageField(id, StageField::DecisionInstructions, v),
                ));
                out.extend(timeout_rows(app, id, active, "inspector:dec"));
                out.push(RowSpec::muted("The endpoint is used exactly as configured: the full System One URL, or the full chat completions URL. Leave the key name empty for an unauthenticated local endpoint."));
            } else {
                out.push(RowSpec::heading("Operation"));
                out.push(ch(
                    "inspector:f:dec_logic_op".into(),
                    "Operation",
                    vec![
                        (
                            "And".into(),
                            Message::SetDecisionLogicOperation(id, LogicOperation::And),
                        ),
                        (
                            "Or".into(),
                            Message::SetDecisionLogicOperation(id, LogicOperation::Or),
                        ),
                        (
                            "Xor".into(),
                            Message::SetDecisionLogicOperation(id, LogicOperation::Xor),
                        ),
                        (
                            "Not".into(),
                            Message::SetDecisionLogicOperation(id, LogicOperation::Not),
                        ),
                    ],
                    match definition.logic_operation {
                        LogicOperation::And => 0,
                        LogicOperation::Or => 1,
                        LogicOperation::Xor => 2,
                        LogicOperation::Not => 3,
                    },
                    !active,
                ));
                out.push(RowSpec::muted("Boolean inputs are required. The first option is true; the second option is false."));
            }
        }
        NodeKind::CodeStage(stage) => {
            out.push(field(
                "code_prog",
                "Program",
                &stage.program,
                true,
                active,
                move |v| Message::SetStageField(id, StageField::Program, v),
            ));
            out.push(RowSpec::heading("Arguments"));
            for (index, argument) in stage.args.iter().enumerate() {
                out.push(field(
                    &format!("code_arg_{index}"),
                    "Argument",
                    argument,
                    false,
                    active,
                    move |v| Message::SetCodeArg(id, index, v),
                ));
                out.push(btn(
                    format!("inspector:f:code_arg_{index}:rm"),
                    "Remove argument",
                    Message::RemoveCodeArg(id, index),
                    !active,
                ));
            }
            out.push(btn(
                "inspector:f:code_arg_add".into(),
                "Add argument",
                Message::AddCodeArg(id),
                !active,
            ));
            let working_dir = stage
                .working_dir
                .as_deref()
                .and_then(|p| p.to_str())
                .unwrap_or("");
            out.extend(path_rows(
                "inspector:code_wd",
                "Working directory",
                working_dir,
                id,
                PathField::StageWorkingDirectory,
                BrowseKind::WorkingDirectory,
                active,
            ));
            out.extend(timeout_rows(app, id, active, "inspector:code"));
            out.push(RowSpec::muted("Received text is written to standard input. Exit status 0 routes Out and True; any other exit status routes False with the exit description."));
        }
        NodeKind::Container(container) => {
            out.push(field_err(
                app,
                id,
                "container_image",
                "Image",
                &container.image,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::ContainerImage, v),
            ));
            out.push(field_err(
                app,
                id,
                "container_command",
                "Command",
                &container.command,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::ContainerCommand, v),
            ));
            out.push(RowSpec::heading("Arguments"));
            for (index, argument) in container.args.iter().enumerate() {
                out.push(field(
                    &format!("cont_arg_{index}"),
                    "Argument",
                    argument,
                    false,
                    active,
                    move |v| Message::SetContainerArg(id, index, v),
                ));
                out.push(btn(
                    format!("inspector:f:cont_arg_{index}:rm"),
                    "Remove argument",
                    Message::RemoveContainerArg(id, index),
                    !active,
                ));
            }
            out.push(btn(
                "inspector:f:cont_arg_add".into(),
                "Add argument",
                Message::AddContainerArg(id),
                !active,
            ));
            out.push(field_err(
                app,
                id,
                "container_workspace",
                "Workspace",
                container.workspace.to_str().unwrap_or(""),
                false,
                active,
                move |v| Message::SetStageField(id, StageField::ContainerWorkspace, v),
            ));
            out.extend(timeout_rows(app, id, active, "inspector:cont"));
            out.push(RowSpec::muted("Runs rootless in a unique Lima instance with no network, a read-only root filesystem, dropped capabilities, resource limits, and only the workspace mounted. The instance is deleted afterward."));
        }
        NodeKind::FileRead { path, .. } => {
            out.extend(path_rows(
                "inspector:fread",
                "File path",
                path.to_str().unwrap_or(""),
                id,
                PathField::StagePath,
                BrowseKind::StageFile,
                active,
            ));
            out.extend(max_bytes_rows(app, id, active, "inspector:fread"));
        }
        NodeKind::FileCheck {
            path, predicate, ..
        } => {
            let current = FilePredicateKind::from_predicate(predicate);
            out.push(file_predicate_choice(
                "inspector:f:fc_kind",
                current,
                !active,
                move |k| Message::SetFilePredicateKind(id, k),
            ));
            if let FilePredicate::Contains(pattern) | FilePredicate::Matches(pattern) = predicate {
                out.push(field(
                    "fc_pattern",
                    "Pattern",
                    pattern,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::PredicatePattern, v),
                ));
            }
            out.extend(path_rows(
                "inspector:fcheck",
                "File path",
                path.to_str().unwrap_or(""),
                id,
                PathField::StagePath,
                BrowseKind::StageFile,
                active,
            ));
            out.extend(max_bytes_rows(app, id, active, "inspector:fcheck"));
            out.push(RowSpec::muted("Text predicates read at most the file limit above. A missing file routes False; an unreadable existing file fails the node."));
        }
        NodeKind::HttpRequest(request) | NodeKind::RestOutput(request) => {
            out.push(ch(
                "inspector:f:http_method".into(),
                "Method",
                [
                    HttpMethod::Get,
                    HttpMethod::Post,
                    HttpMethod::Put,
                    HttpMethod::Patch,
                    HttpMethod::Delete,
                ]
                .into_iter()
                .map(|m| (m.label().to_owned(), Message::SetHttpMethod(id, m)))
                .collect(),
                [
                    HttpMethod::Get,
                    HttpMethod::Post,
                    HttpMethod::Put,
                    HttpMethod::Patch,
                    HttpMethod::Delete,
                ]
                .iter()
                .position(|m| *m == request.method)
                .unwrap_or(0),
                !active,
            ));
            out.push(field_err(
                app,
                id,
                "url",
                "Request URL",
                &request.url,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::Url, v),
            ));
            out.push(RowSpec::heading("Headers"));
            if let Some(e) = err_note(app, id, "headers") {
                out.push(e);
            }
            for (index, header) in request.headers.iter().enumerate() {
                out.push(field(
                    &format!("hdr_{index}_name"),
                    "Header name",
                    &header.name,
                    false,
                    active,
                    move |v| Message::SetHttpHeader(id, index, HttpHeaderField::Name, v),
                ));
                out.push(field(
                    &format!("hdr_{index}_val"),
                    "Header value",
                    &header.value,
                    false,
                    active,
                    move |v| Message::SetHttpHeader(id, index, HttpHeaderField::Value, v),
                ));
                out.push(btn(
                    format!("inspector:f:hdr_{index}:rm"),
                    "Remove header",
                    Message::RemoveHttpHeader(id, index),
                    !active,
                ));
            }
            out.push(btn(
                "inspector:f:hdr_add".into(),
                "Add header",
                Message::AddHttpHeader(id),
                !active,
            ));
            out.push(field(
                "http_body",
                "Body",
                &request.body,
                true,
                active,
                move |v| Message::SetStageField(id, StageField::Body, v),
            ));
            out.extend(timeout_rows(app, id, active, "inspector:http"));
            let hint_text = if matches!(kind, NodeKind::RestOutput(_)) {
                "Received text is the request body when input is present, otherwise the configured body is sent. The request is sent without reading the response body; HTTP status is recorded in diagnostics with no response or routes."
            } else {
                "Received text is the request body when input is present, otherwise the configured body is sent. 2xx routes Out and True; any other status routes False with the response body."
            };
            out.push(RowSpec::muted(hint_text));
        }
        NodeKind::JsonExtract { pointer } => {
            out.push(field(
                "json_ptr",
                "JSON pointer",
                pointer,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::Pointer, v),
            ));
            out.push(RowSpec::muted("RFC 6901 pointer, for example /a/b/0. One output value is emitted per received document."));
        }
        NodeKind::FileWrite { path } => {
            out.extend(path_rows(
                "inspector:fwrite",
                "File path",
                path.to_str().unwrap_or(""),
                id,
                PathField::StagePath,
                BrowseKind::StageFile,
                active,
            ));
            out.push(RowSpec::muted(
                "Received text replaces the file contents, written atomically.",
            ));
        }
        NodeKind::Env { name } => {
            out.push(field(
                "env_name",
                "Environment variable name",
                name,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::EnvName, v),
            ));
        }
        NodeKind::Git(git) => {
            out.push(ch(
                "inspector:f:git_action".into(),
                "Action",
                [GitAction::Commit, GitAction::Push]
                    .into_iter()
                    .map(|action| (action.label().to_owned(), Message::SetGitAction(id, action)))
                    .collect(),
                match git.action {
                    GitAction::Commit => 0,
                    GitAction::Push => 1,
                },
                !active,
            ));
            out.push(field_err(
                app,
                id,
                "git_path",
                "git executable",
                &git.git_path,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::GitPath, v),
            ));
            if git.action == GitAction::Commit {
                out.push(field_err(
                    app,
                    id,
                    "git_message",
                    "Commit message",
                    &git.message,
                    true,
                    active,
                    move |v| Message::SetStageField(id, StageField::GitMessage, v),
                ));
            } else {
                out.push(field_err(
                    app,
                    id,
                    "git_remote",
                    "Remote",
                    &git.remote,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::GitRemote, v),
                ));
                out.push(field_err(
                    app,
                    id,
                    "git_branch",
                    "Branch",
                    &git.branch,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::GitBranch, v),
                ));
            }
            let working_dir = git
                .working_dir
                .as_deref()
                .and_then(|path| path.to_str())
                .unwrap_or("");
            out.extend(path_rows(
                "inspector:git_wd",
                "Working directory",
                working_dir,
                id,
                PathField::StageWorkingDirectory,
                BrowseKind::WorkingDirectory,
                active,
            ));
            out.extend(timeout_rows(app, id, active, "inspector:git"));
            out.push(RowSpec::muted("Git operations require an exact approved diff snapshot. Commit and Push recover from persisted operation state instead of blindly repeating an uncertain side effect."));
        }
        NodeKind::GithubPr(pr) => {
            out.push(ch(
                "inspector:f:gh_action".into(),
                "Action",
                [
                    GithubPrAction::Create,
                    GithubPrAction::Comment,
                    GithubPrAction::View,
                ]
                .into_iter()
                .map(|a| (a.label().to_owned(), Message::SetGithubPrAction(id, a)))
                .collect(),
                match pr.action {
                    GithubPrAction::Create => 0,
                    GithubPrAction::Comment => 1,
                    GithubPrAction::View => 2,
                },
                !active,
            ));
            out.push(field(
                "gh_bin",
                "gh executable",
                &pr.gh_path,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::GhPath, v),
            ));
            out.push(field(
                "gh_repo",
                "Repository",
                &pr.repo,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::Repo, v),
            ));
            if pr.action != GithubPrAction::Create {
                out.push(field(
                    "gh_ref",
                    "Pull request number or URL",
                    &pr.reference,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::Reference, v),
                ));
            }
            if pr.action == GithubPrAction::Create {
                out.push(field(
                    "gh_git_bin",
                    "git executable (PR head)",
                    &pr.git_path,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::GitPath, v),
                ));
                out.push(field(
                    "gh_title",
                    "Title",
                    &pr.title,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::Title, v),
                ));
                out.push(field(
                    "gh_base",
                    "Base branch",
                    &pr.base,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::Base, v),
                ));
                out.push(field(
                    "gh_head",
                    "Head branch",
                    &pr.head,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::Head, v),
                ));
                out.push(RowSpec::toggle_if(
                    "inspector:f:gh_draft",
                    "Draft",
                    pr.draft,
                    Message::SetGithubPrDraft(id, !pr.draft),
                    !active,
                    LOCK_REASON,
                ));
            }
            if pr.action != GithubPrAction::View {
                out.push(field("gh_body", "Body", &pr.body, true, active, move |v| {
                    Message::SetStageField(id, StageField::Body, v)
                }));
                out.push(RowSpec::muted(
                    "Received text replaces the configured body when input is present.",
                ));
            }
            let working_dir = pr
                .working_dir
                .as_deref()
                .and_then(|p| p.to_str())
                .unwrap_or("");
            out.extend(path_rows(
                "inspector:gh_wd",
                "Working directory",
                working_dir,
                id,
                PathField::StageWorkingDirectory,
                BrowseKind::WorkingDirectory,
                active,
            ));
            out.extend(timeout_rows(app, id, active, "inspector:gh"));
        }
        NodeKind::JiraIssue(issue) => {
            out.push(ch(
                "inspector:f:jira_action".into(),
                "Action",
                [JiraAction::Create, JiraAction::Get, JiraAction::Comment]
                    .into_iter()
                    .map(|a| (a.label().to_owned(), Message::SetJiraAction(id, a)))
                    .collect(),
                match issue.action {
                    JiraAction::Create => 0,
                    JiraAction::Get => 1,
                    JiraAction::Comment => 2,
                },
                !active,
            ));
            out.push(field(
                "jira_url",
                "Base URL",
                &issue.base_url,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::BaseUrl, v),
            ));
            out.push(field(
                "jira_email",
                "Account email",
                &issue.email,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::Email, v),
            ));
            out.push(field(
                "jira_token",
                "API-token environment name",
                &issue.token_env,
                false,
                active,
                move |v| Message::SetStageField(id, StageField::TokenEnv, v),
            ));
            if issue.action == JiraAction::Create {
                out.push(field(
                    "jira_proj",
                    "Project key",
                    &issue.project,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::Project, v),
                ));
                out.push(field(
                    "jira_summary",
                    "Summary",
                    &issue.summary,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::Summary, v),
                ));
                out.push(field(
                    "jira_type",
                    "Issue type",
                    &issue.issue_type,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::IssueType, v),
                ));
                out.push(field(
                    "jira_desc",
                    "Description",
                    &issue.description,
                    true,
                    active,
                    move |v| Message::SetStageField(id, StageField::Description, v),
                ));
            } else {
                out.push(field(
                    "jira_key",
                    "Issue key",
                    &issue.issue_key,
                    false,
                    active,
                    move |v| Message::SetStageField(id, StageField::IssueKey, v),
                ));
                if issue.action == JiraAction::Comment {
                    out.push(field(
                        "jira_body",
                        "Body",
                        &issue.description,
                        true,
                        active,
                        move |v| Message::SetStageField(id, StageField::Description, v),
                    ));
                }
            }
            out.extend(timeout_rows(app, id, active, "inspector:jira"));
        }
        NodeKind::CodeOutput { language } => {
            out.push(field(
                "code_lang",
                "Language",
                language,
                false,
                active,
                move |v| Message::SetCodeLanguage(id, v),
            ));
        }
        NodeKind::TextOutput | NodeKind::ImageOutput | NodeKind::MediaOutput => {
            out.push(RowSpec::muted(
                "No configuration for this output block; see the Results panel for values.",
            ));
        }
        NodeKind::Start(definition) => {
            out.push(ch(
                "inspector:f:start_src".into(),
                "Started by",
                vec![
                    (
                        "External agent".into(),
                        Message::SetStartSource(id, StartSource::ExternalAgent),
                    ),
                    (
                        "Chat".into(),
                        Message::SetStartSource(id, StartSource::Chat),
                    ),
                ],
                match definition.source {
                    StartSource::ExternalAgent => 0,
                    StartSource::Chat => 1,
                },
                !active,
            ));
            out.push(RowSpec::muted(
                "Each input is one output port: text, file, image or JSON.",
            ));
            for (index, input) in definition.inputs.iter().enumerate() {
                out.extend(start_input_rows(id, index, input, !active));
            }
            out.push(btn(
                "inspector:f:start_in_add".into(),
                "Add input",
                Message::AddStartInput(id),
                !active,
            ));
        }
        NodeKind::End(definition) => {
            out.push(ch(
                "inspector:f:end_target".into(),
                "Returns to",
                vec![
                    (
                        "External agent".into(),
                        Message::SetEndTarget(id, EndTarget::ExternalAgent),
                    ),
                    ("Chat".into(), Message::SetEndTarget(id, EndTarget::Chat)),
                ],
                match definition.target {
                    EndTarget::ExternalAgent => 0,
                    EndTarget::Chat => 1,
                },
                !active,
            ));
            let explanation = match definition.target {
                EndTarget::ExternalAgent => {
                    "The agent calling this workflow receives its text as the tool result."
                }
                EndTarget::Chat => {
                    "The text is posted back into the conversation that sent the message."
                }
            };
            out.push(RowSpec::muted(explanation));
        }
        NodeKind::Contract(contract) => {
            out.push(RowSpec::muted(
                "Contract content is appended to system instructions. Use an External or Orchestrator target for reviews; sections render in order.",
            ));
            for (index, section) in contract.sections.iter().enumerate() {
                out.push(RowSpec::heading(format!("Section {}", index + 1)));
                out.push(RowSpec::choice(
                    format!("inspector:f:contract_{index}:kind"),
                    "Type",
                    vec![
                        (
                            "Static".into(),
                            Message::SetContractSectionKind(id, index, ContractSectionKind::Static),
                        ),
                        (
                            "Skill".into(),
                            Message::SetContractSectionKind(id, index, ContractSectionKind::Skill),
                        ),
                        (
                            "Input".into(),
                            Message::SetContractSectionKind(id, index, ContractSectionKind::Input),
                        ),
                    ],
                    match section {
                        crate::model::ContractSection::Static(_) => 0,
                        crate::model::ContractSection::Skill(_) => 1,
                        crate::model::ContractSection::Input => 2,
                    },
                    !active,
                    LOCK_REASON,
                ));
                match section {
                    crate::model::ContractSection::Static(text) => out.push(ti(
                        format!("inspector:f:contract_{index}:text"),
                        "Static text",
                        text.clone(),
                        true,
                        !active,
                        move |value| Message::SetContractSectionText(id, index, value),
                    )),
                    crate::model::ContractSection::Skill(path) => out.push(ti(
                        format!("inspector:f:contract_{index}:path"),
                        "Skill path",
                        path.display().to_string(),
                        false,
                        !active,
                        move |value| Message::SetContractSkill(id, index, value),
                    )),
                    crate::model::ContractSection::Input => out.push(RowSpec::muted(
                        "Insert the received input at this position.",
                    )),
                }
                out.push(RowSpec::button_if(
                    format!("inspector:f:contract_{index}:up"),
                    "Move section up",
                    Message::MoveContractSectionUp(id, index),
                    !active && index > 0,
                    if active { LOCK_REASON } else { "first section" },
                ));
                out.push(RowSpec::button_if(
                    format!("inspector:f:contract_{index}:down"),
                    "Move section down",
                    Message::MoveContractSectionDown(id, index),
                    !active && index + 1 < contract.sections.len(),
                    if active {
                        LOCK_REASON
                    } else {
                        "last section"
                    },
                ));
                out.push(btn(
                    format!("inspector:f:contract_{index}:remove"),
                    "Remove section",
                    Message::RemoveContractSection(id, index),
                    !active,
                ));
            }
            out.push(btn(
                "inspector:f:contract_add_static".into(),
                "Add static",
                Message::AddContractSection(
                    id,
                    crate::model::ContractSection::Static(String::new()),
                ),
                !active,
            ));
            out.push(btn(
                "inspector:f:contract_add_skill".into(),
                "Add skill",
                Message::AddContractSection(
                    id,
                    crate::model::ContractSection::Skill(std::path::PathBuf::new()),
                ),
                !active,
            ));
            out.push(btn(
                "inspector:f:contract_add_input".into(),
                "Add input",
                Message::AddContractSection(id, crate::model::ContractSection::Input),
                !active,
            ));
            out.extend(review_policy(id, &contract.reviews, active, false, true));
        }
        NodeKind::WorkflowTool(definition) => {
            let tool_name = app.draft_ref(id, "name").unwrap_or(&definition.name);
            out.push(field_err(
                app,
                id,
                "name",
                "Model-visible name",
                tool_name,
                false,
                active,
                move |v| Message::SetToolField(id, ToolField::Name, v),
            ));
            out.push(field(
                "wt_desc",
                "Description",
                &definition.description,
                true,
                active,
                move |v| Message::SetToolField(id, ToolField::Description, v),
            ));
            out.extend(path_rows(
                "inspector:wt_path",
                "Workflow file",
                definition.path.to_str().unwrap_or(""),
                id,
                PathField::Workflow,
                BrowseKind::Workflow,
                active,
            ));
            out.push(RowSpec::muted("The agent passes text, an absolute file path, an absolute image path or a JSON object."));
        }
    }
    out
}

fn predicate_kind_choice(
    key: &str,
    label: &str,
    current: PredicateKind,
    enabled: bool,
    make: impl Fn(PredicateKind) -> Message + Copy + 'static,
) -> RowSpec {
    let kinds = [
        PredicateKind::Contains,
        PredicateKind::Equals,
        PredicateKind::Matches,
        PredicateKind::IsEmpty,
        PredicateKind::IsTrue,
    ];
    let selected = kinds.iter().position(|k| *k == current).unwrap_or(0);
    let options = kinds
        .into_iter()
        .map(|k| (k.label().to_owned(), make(k)))
        .collect();
    ch(key.to_owned(), label, options, selected, enabled)
}

fn file_predicate_choice(
    key: &str,
    current: FilePredicateKind,
    enabled: bool,
    make: impl Fn(FilePredicateKind) -> Message + Copy + 'static,
) -> RowSpec {
    let kinds = [
        FilePredicateKind::Exists,
        FilePredicateKind::NotExists,
        FilePredicateKind::Contains,
        FilePredicateKind::Matches,
        FilePredicateKind::IsEmpty,
    ];
    let selected = kinds.iter().position(|k| *k == current).unwrap_or(0);
    let options = kinds
        .into_iter()
        .map(|k| (k.label().to_owned(), make(k)))
        .collect();
    ch(key.to_owned(), "File predicate", options, selected, enabled)
}

fn model_target_tier_rows(
    app: &Forseti,
    id: NodeId,
    agent: &crate::model::AgentDefinition,
    tier: ModelTargetTier,
    active: bool,
) -> Vec<RowSpec> {
    let mut out = Vec::new();
    let target = agent.model_target(tier);
    let (tier_label, slug) = match tier {
        ModelTargetTier::Efficient => ("Efficient tier target", "eff"),
        ModelTargetTier::Capable => ("Capable tier target", "cap"),
    };
    let selected = match target.map(|t| &t.transport) {
        None => 0,
        Some(ModelTargetTransport::Http { .. }) => 1,
        Some(ModelTargetTransport::Acp { .. }) => 2,
    };
    out.push(ch(
        format!("inspector:f:mt_{slug}_mode"),
        tier_label,
        vec![
            (
                "Default".into(),
                Message::SetModelTargetMode(id, tier, ModelTargetMode::Default),
            ),
            (
                "HTTP".into(),
                Message::SetModelTargetMode(id, tier, ModelTargetMode::Http),
            ),
            (
                "ACP".into(),
                Message::SetModelTargetMode(id, tier, ModelTargetMode::Acp),
            ),
        ],
        selected,
        !active,
    ));
    if let Some(target) = target {
        out.push(field(
            &format!("mt_{slug}_model"),
            "Target model ID",
            &target.model_id,
            false,
            active,
            move |v| Message::SetModelTargetField(id, tier, ModelTargetField::ModelId, v),
        ));
        match &target.transport {
            ModelTargetTransport::Http {
                base_url,
                api_key_env,
            } => {
                out.push(field(
                    &format!("mt_{slug}_url"),
                    "Target base URL",
                    base_url,
                    false,
                    active,
                    move |v| {
                        Message::SetModelTargetField(id, tier, ModelTargetField::HttpBaseUrl, v)
                    },
                ));
                out.push(field(
                    &format!("mt_{slug}_env"),
                    "Target API-key env (blank = none)",
                    api_key_env,
                    false,
                    active,
                    move |v| {
                        Message::SetModelTargetField(id, tier, ModelTargetField::HttpApiKeyEnv, v)
                    },
                ));
            }
            ModelTargetTransport::Acp { config } => {
                let args_key = format!("model_target_args_{}", tier.key());
                let timeout_key = format!("model_target_timeout_{}", tier.key());
                let args_text = app
                    .draft_ref(id, &args_key)
                    .map(str::to_owned)
                    .unwrap_or_else(|| config.args.join(" "));
                let timeout_text = app
                    .draft_ref(id, &timeout_key)
                    .map(str::to_owned)
                    .unwrap_or_else(|| config.timeout_secs.to_string());
                out.push(field(
                    &format!("mt_{slug}_cmd"),
                    "Target ACP command",
                    &config.command,
                    false,
                    active,
                    move |v| {
                        Message::SetModelTargetField(id, tier, ModelTargetField::AcpCommand, v)
                    },
                ));
                out.push(field(
                    &format!("mt_{slug}_args"),
                    "Target ACP arguments (space-separated)",
                    &args_text,
                    false,
                    active,
                    move |v| Message::SetModelTargetField(id, tier, ModelTargetField::AcpArgs, v),
                ));
                out.push(field(
                    &format!("mt_{slug}_to"),
                    "Target ACP timeout (seconds)",
                    &timeout_text,
                    false,
                    active,
                    move |v| {
                        Message::SetModelTargetField(id, tier, ModelTargetField::AcpTimeout, v)
                    },
                ));
                out.push(RowSpec::muted("ACP targets return final text to Switchyard and never emit OpenAI tool calls. Auth uses the subprocess environment (e.g. vibe login or MISTRAL_API_KEY)."));
            }
        }
    }
    out
}

fn start_input_rows(id: NodeId, index: usize, input: &StartInput, enabled: bool) -> Vec<RowSpec> {
    let kinds = StartInputKind::ALL;
    let options = kinds
        .iter()
        .map(|kind| {
            (
                kind.label().to_owned(),
                Message::SetStartInputKind(id, index, *kind),
            )
        })
        .collect();
    let selected = kinds.iter().position(|k| *k == input.kind).unwrap_or(0);
    vec![
        ch(
            format!("inspector:f:si_{index}_kind"),
            &format!("Input {} kind", index + 1),
            options,
            selected,
            enabled,
        ),
        field(
            &format!("si_{index}_name"),
            input.kind.default_name(),
            &input.name,
            false,
            !enabled,
            move |v| Message::SetStartInputName(id, index, v),
        ),
        RowSpec::toggle_if(
            format!("inspector:f:si_{index}_req"),
            "Required",
            input.required,
            Message::SetStartInputRequired(id, index, !input.required),
            enabled,
            LOCK_REASON,
        ),
        RowSpec::button_if(
            format!("inspector:f:si_{index}:rm"),
            "Remove input",
            Message::RemoveStartInput(id, index),
            enabled,
            LOCK_REASON,
        ),
    ]
}

pub fn inputs_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let active = app.run_active();
    let count = tab
        .workflow
        .nodes
        .values()
        .filter(|node| {
            matches!(
                node.kind,
                NodeKind::Chat { .. }
                    | NodeKind::Image { .. }
                    | NodeKind::Scope { .. }
                    | NodeKind::Media { .. }
                    | NodeKind::Contract(_)
            )
        })
        .count();
    let mut rows = vec![RowSpec::heading(format!("Input blocks ({count})"))];
    if active {
        rows.push(RowSpec::note("Run in progress — editing is locked"));
    }

    if let Some((run_id, pending)) = app.visible_pending_human() {
        push_human_gate(app, &mut rows, run_id, pending);
    }

    if let Some(start) = app.chat_start() {
        push_conversation(app, &mut rows, &start, active);
    }

    for approval in &tab.runtime_approvals {
        let submitting = tab.approval_in_flight == Some(approval.approval.id);
        let enabled = app.selected_is_owned() && tab.approval_in_flight.is_none();
        rows.push(RowSpec::heading(format!(
            "Approval required · {} · {}",
            approval.call.agent_id,
            approval.call.tool.name()
        )));
        push_text_lines(
            &mut rows,
            &serde_json::to_string_pretty(&approval.call.arguments).unwrap_or_default(),
        );
        rows.push(RowSpec::muted(format!(
            "Rules: {}",
            approval.call.matched_rule_ids.join(", ")
        )));
        rows.push(RowSpec::button_if(
            format!("in:approval:{}:approve", approval.approval.id),
            if submitting {
                "Submitting…"
            } else {
                "Approve"
            },
            Message::ApproveCall(approval.approval.id),
            enabled,
            "Not owned run or approval in flight",
        ));
        rows.push(RowSpec::button_if(
            format!("in:approval:{}:reject", approval.approval.id),
            if submitting {
                "Submitting…"
            } else {
                "Reject"
            },
            Message::RejectCall(approval.approval.id),
            enabled,
            "Not owned run or approval in flight",
        ));
    }

    for node in tab.workflow.nodes.values() {
        match &node.kind {
            NodeKind::Chat { .. } => {
                if tab.chat_contents.get(&node.id).is_some() {
                    rows.push(RowSpec::heading(format!(
                        "{} · Chat · {}",
                        node.title,
                        node.kind.template_category()
                    )));
                    rows.push(
                        RowSpec {
                            key: Some(format!("in:chat:{}", node.id.0)),
                            label: "Chat prompt".into(),
                            text: String::new(),
                            action: Some(RowAction::Chat { node_id: node.id }),
                            ..RowSpec::note("")
                        }
                        .enabled(!active, LOCK_REASON),
                    );
                }
            }
            NodeKind::Contract(contract) => {
                let node_id = node.id;
                rows.push(RowSpec::heading(format!("{} · Contract", node.title)));
                for (index, section) in contract.sections.iter().enumerate() {
                    match section {
                        crate::model::ContractSection::Static(_) => {
                            if tab.contract_contents.contains_key(&(node.id, index)) {
                                rows.push(
                                    RowSpec {
                                        key: Some(format!("in:contract:{}:{index}", node.id.0)),
                                        label: format!("Section {} · Static", index + 1),
                                        text: String::new(),
                                        action: Some(RowAction::Contract {
                                            node_id,
                                            section: index,
                                        }),
                                        ..RowSpec::note("")
                                    }
                                    .enabled(!active, LOCK_REASON),
                                );
                            }
                        }
                        crate::model::ContractSection::Skill(path) => rows.push(ti(
                            format!("in:contract:{}:{index}:path", node.id.0),
                            &format!("Section {} · Skill path", index + 1),
                            path.display().to_string(),
                            false,
                            !active,
                            move |value| Message::SetContractSkill(node_id, index, value),
                        )),
                        crate::model::ContractSection::Input => rows.push(RowSpec::muted(format!(
                            "Section {} · received input",
                            index + 1
                        ))),
                    }
                }
            }
            NodeKind::Image { path } => {
                rows.push(RowSpec::heading(format!("{} · Image", node.title)));
                push_input_file(
                    app,
                    &mut rows,
                    node.id,
                    path,
                    BrowseKind::Image,
                    PathField::Image,
                    active,
                );
            }
            NodeKind::Media { path } => {
                rows.push(RowSpec::heading(format!("{} · Media", node.title)));
                push_input_file(
                    app,
                    &mut rows,
                    node.id,
                    path,
                    BrowseKind::Media,
                    PathField::Media,
                    active,
                );
            }
            NodeKind::Scope {
                root,
                max_file_bytes,
                max_total_bytes,
            } => {
                rows.push(RowSpec::heading(format!("{} · Scope", node.title)));
                let scope_node_id = node.id;
                rows.push(ti(
                    format!("in:scope:{}:root", node.id.0),
                    "Scope root",
                    root.to_str().unwrap_or(""),
                    false,
                    !active,
                    move |v| Message::SetNodePathString(scope_node_id, PathField::ScopeRoot, v),
                ));
                rows.push(btn(
                    format!("in:scope:{}:file_browse", node.id.0),
                    "Browse Scope File",
                    Message::BrowseNodePath(node.id, BrowseKind::ScopeFile),
                    !active,
                ));
                rows.push(btn(
                    format!("in:scope:{}:dir_browse", node.id.0),
                    "Browse Scope Directory",
                    Message::BrowseNodePath(node.id, BrowseKind::ScopeDirectory),
                    !active,
                ));
                let max_file = app.draft(node.id, "max_file_bytes", max_file_bytes.to_string());
                rows.push(with_err(
                    ti(
                        format!("in:scope:{}:max_file", node.id.0),
                        "Max file bytes",
                        max_file,
                        false,
                        !active,
                        move |v| Message::SetScopeLimit(scope_node_id, ScopeLimit::MaxFileBytes, v),
                    ),
                    app,
                    node.id,
                    "max_file_bytes",
                ));
                rows.push(with_err(
                    ti(
                        format!("in:scope:{}:max_total", node.id.0),
                        "Max total bytes",
                        app.draft(node.id, "max_total_bytes", max_total_bytes.to_string()),
                        false,
                        !active,
                        move |v| {
                            Message::SetScopeLimit(scope_node_id, ScopeLimit::MaxTotalBytes, v)
                        },
                    ),
                    app,
                    node.id,
                    "max_total_bytes",
                ));
                rows.push(RowSpec::muted(
                    "Byte limits apply to each file and to the whole scope.",
                ));
            }
            _ => {}
        }
    }

    if count == 0 {
        if app.visible_pending_human().is_none() {
            rows.push(RowSpec::note("No inputs yet"));
            rows.push(RowSpec::muted(
                "Add an input node to provide values for a run.",
            ));
            rows.push(btn(
                "in:browse_inputs".into(),
                "Browse input blocks",
                Message::OpenLibraryCategory(Some("Input".to_owned())),
                true,
            ));
        }
    }

    PanelSpec::new("inputs", "Inputs", rows)
}

fn push_human_gate(
    app: &Forseti,
    rows: &mut Vec<RowSpec>,
    run_id: crate::model::RunId,
    pending: &PendingHuman,
) {
    rows.push(RowSpec::heading(format!("Human gate: {}", pending.title)));
    if pending.instructions.is_empty() {
        rows.push(RowSpec::note("Approve or reject this run."));
    } else {
        rows.push(RowSpec::note(&pending.instructions));
    }
    for value in &pending.values {
        match value.value.as_ref() {
            Value::Image(image) => rows.push(RowSpec::note(format!(
                "{}: image {} ({} bytes)",
                value.source_title,
                image.path.display(),
                image.bytes.len()
            ))),
            other => rows.push(RowSpec::note(format!(
                "{}: {}",
                value.source_title,
                other.text_preview()
            ))),
        }
    }
    let submitting = app.active_tab().human_decision_in_flight == Some((run_id, pending.node_id));
    let mut missing_required = false;
    if !pending.parameters.is_empty() {
        rows.push(RowSpec::heading("Answers"));
    }
    for parameter in &pending.parameters {
        let draft = app
            .active_tab()
            .human_answers
            .get(&(run_id, pending.node_id))
            .and_then(|drafts| drafts.get(&parameter.name))
            .cloned()
            .unwrap_or_default();
        let prompt = if parameter.prompt.trim().is_empty() {
            parameter.name.clone()
        } else if parameter.required {
            format!("{} *", parameter.prompt)
        } else {
            parameter.prompt.clone()
        };
        let name = parameter.name.clone();
        let gate_node_id = pending.node_id;
        rows.push(ti(
            format!("in:gate:{}:{name}", pending.node_id.0),
            &prompt,
            draft.clone(),
            false,
            true,
            move |v| Message::SetHumanAnswer(gate_node_id, name.clone(), v),
        ));
        if parameter.required && draft.trim().is_empty() {
            missing_required = true;
            rows.push(RowSpec::note("Required before approval"));
        }
    }
    rows.push(RowSpec::button_if(
        "in:gate:approve",
        if submitting {
            "Submitting…"
        } else {
            "Approve"
        },
        Message::HumanDecision(true),
        !submitting && !missing_required,
        "Submitting or missing required answers",
    ));
    rows.push(RowSpec::button_if(
        "in:gate:reject",
        if submitting {
            "Submitting…"
        } else {
            "Reject"
        },
        Message::HumanDecision(false),
        !submitting,
        "Submitting…",
    ));
}

fn push_conversation(
    app: &Forseti,
    rows: &mut Vec<RowSpec>,
    start: &crate::model::StartDefinition,
    active: bool,
) {
    let tab = app.active_tab();
    let draft = tab.conversation_draft.as_str();
    let attached = |kind: StartInputKind| {
        tab.conversation_attachments
            .iter()
            .find(|(attached, _)| *attached == kind)
            .map(|(_, path)| path.clone())
    };
    let provided = |kind: StartInputKind| match kind {
        StartInputKind::Text => !draft.trim().is_empty(),
        _ => attached(kind).is_some(),
    };
    let can_send = !active
        && start
            .inputs
            .iter()
            .any(|input| provided(input.kind) || !input.required)
        && start
            .inputs
            .iter()
            .all(|input| !input.required || provided(input.kind));

    rows.push(RowSpec::heading("Conversation"));
    match &tab.conversation {
        None => rows.push(RowSpec::muted(
            "Send a message to start the first run of this workflow.",
        )),
        Some(record) => {
            for message in &record.messages {
                let author = match message.author {
                    crate::task::MessageAuthor::User => "You",
                    _ => "Workflow",
                };
                rows.push(RowSpec::note(format!(
                    "{author} · run {}",
                    message.run_id.0
                )));
                push_text_lines(rows, &message.body);
                for (kind, path) in &message.attachments {
                    rows.push(RowSpec::muted(format!(
                        "{} · {}",
                        kind.label(),
                        path.display()
                    )));
                }
            }
        }
    }
    let summary = start
        .inputs
        .iter()
        .map(|input| {
            if input.required {
                format!("{} ({})", input.name, input.kind.label())
            } else {
                format!("{} ({}, optional)", input.name, input.kind.label())
            }
        })
        .collect::<Vec<_>>()
        .join("  ·  ");
    if !summary.is_empty() {
        rows.push(RowSpec::muted(format!("Starts with {summary}")));
    }
    for (index, input) in start.inputs.iter().enumerate() {
        if matches!(input.kind, StartInputKind::Text) {
            continue;
        }
        match attached(input.kind) {
            Some(path) => {
                rows.push(RowSpec::note(format!(
                    "{}: {}",
                    input.kind.label(),
                    path.display()
                )));
                rows.push(btn(
                    format!("in:conv:attach_rm:{index}"),
                    format!("Remove {}", input.kind.label()),
                    Message::ConversationRemoveAttachment(input.kind),
                    !active,
                ));
            }
            None => {
                rows.push(btn(
                    format!("in:conv:attach:{index}"),
                    format!("Attach {}", input.kind.label()),
                    Message::ConversationAttach(input.kind),
                    !active,
                ));
            }
        }
    }
    let composer = RowSpec::text_input(
        "in:conversation:draft",
        "Message",
        draft,
        true,
        Message::ConversationDraft,
    )
    .enabled(!active, LOCK_REASON);
    rows.push(if can_send {
        composer.enter_message(Message::SendConversationMessage)
    } else {
        composer
    });
    rows.push(RowSpec::button_if(
        "in:conversation:send",
        "Send",
        Message::SendConversationMessage,
        can_send,
        "Missing required input or run active",
    ));
    rows.push(btn(
        "in:conversation:new".into(),
        "New thread",
        Message::NewConversation,
        !active,
    ));
}

fn push_input_file(
    _app: &Forseti,
    rows: &mut Vec<RowSpec>,
    id: NodeId,
    path: &std::path::Path,
    browse: BrowseKind,
    field: PathField,
    active: bool,
) {
    let metadata = std::fs::metadata(path)
        .ok()
        .map(|m| format!("{} bytes", m.len()))
        .unwrap_or_else(|| "Not found until the run resolves it".into());
    let hint = match browse {
        BrowseKind::Image => "PNG, JPEG, GIF, or WebP",
        _ => "Any local file; not decoded before the run",
    };
    rows.push(ti(
        format!("in:file:{}:path", id.0),
        "File path",
        path.to_str().unwrap_or(""),
        false,
        !active,
        move |v| Message::SetNodePathString(id, field, v),
    ));
    rows.push(btn(
        format!("in:file:{}:browse", id.0),
        "Browse",
        Message::BrowseNodePath(id, browse),
        !active,
    ));
    rows.push(RowSpec::note(metadata));
    rows.push(RowSpec::muted(hint));
}

pub fn results_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let mut outputs = tab
        .workflow
        .nodes
        .values()
        .filter(|node| {
            matches!(
                node.kind,
                NodeKind::TextOutput
                    | NodeKind::CodeOutput { .. }
                    | NodeKind::ImageOutput
                    | NodeKind::MediaOutput
                    | NodeKind::RestOutput(_)
                    | NodeKind::End(_)
            )
        })
        .collect::<Vec<_>>();
    let order = tab.workflow.section_aware_order().unwrap_or_default();
    outputs.sort_by_key(|node| {
        (
            order
                .iter()
                .position(|id| *id == node.id)
                .unwrap_or(usize::MAX),
            node.id,
        )
    });
    let selected = tab
        .output_selected
        .filter(|id| outputs.iter().any(|node| node.id == *id))
        .or_else(|| outputs.first().map(|node| node.id));
    let node = selected.and_then(|id| tab.workflow.nodes.get(&id));
    let run = selected.and_then(|id| app.node_run(id));

    let mut rows = vec![RowSpec::heading(format!("Output ({})", outputs.len()))];
    rows.push(RowSpec::note(format!(
        "Run status: {}",
        tab.run_status.label()
    )));
    if let Some(notice) = &tab.action_notice {
        rows.push(RowSpec::note(notice.clone()));
    }

    if outputs.is_empty() {
        rows.push(RowSpec::note("No output nodes"));
        rows.push(RowSpec::muted(
            "Add an output node to inspect the results of a run.",
        ));
        rows.push(btn(
            "out:browse_outputs".into(),
            "Browse output blocks",
            Message::OpenLibraryCategory(Some("Output".to_owned())),
            true,
        ));
        return PanelSpec::new("results", "Results", rows);
    }

    let mut group: Option<crate::model::SectionId> = None;
    let mut grouped = false;
    for item in &outputs {
        let section = tab.workflow.section_of(item.id);
        if !grouped || section != group {
            grouped = true;
            group = section;
            if let Some(frame) = section.and_then(|sid| tab.workflow.sections.get(&sid)) {
                let label = match tab.runner.as_ref() {
                    Some(runner) => format!(
                        "{} · {}",
                        frame.name,
                        section_status_label(runner.section_status(frame.id))
                    ),
                    None => frame.name.clone(),
                };
                rows.push(RowSpec::heading(label));
            }
        }
        rows.push(
            RowSpec::button(
                format!("out:select:{}", item.id.0),
                item.title.clone(),
                Message::SelectOutput(item.id),
            )
            .selected(Some(item.id) == selected),
        );
    }

    let Some(node) = node else {
        return PanelSpec::new("results", "Results", rows);
    };
    let Some(run) = run else {
        rows.push(RowSpec::note("No results yet"));
        rows.push(RowSpec::muted("Run the workflow to see this output."));
        if !app.run_active() {
            rows.push(btn(
                "out:run".into(),
                "Run workflow",
                Message::StartRun,
                true,
            ));
        }
        return PanelSpec::new("results", "Results", rows);
    };

    rows.push(RowSpec::note(format!(
        "Received values: {}",
        run.received.len()
    )));
    if run.received.is_empty() {
        rows.push(RowSpec::note("Nothing received"));
        rows.push(RowSpec::muted("This output did not receive a value."));
    }

    let copy_text = crate::ui::output::output_copy_text(app, node.id);
    rows.push(RowSpec::button_if(
        "out:copy",
        "Copy Output",
        Message::CopyOutput(node.id),
        !copy_text.trim().is_empty(),
        "Nothing textual to copy",
    ));
    rows.push(RowSpec::button_if(
        "out:save",
        "Save Output",
        Message::SaveOutput(node.id),
        !run.received.is_empty(),
        "Nothing received",
    ));

    match &node.kind {
        NodeKind::TextOutput | NodeKind::End(_) => {
            let joined = run
                .received
                .iter()
                .map(|v| match v.value.as_ref() {
                    Value::Text(t) => t.clone(),
                    Value::Boolean(b) => b.to_string(),
                    other => other.text_preview(),
                })
                .collect::<Vec<_>>()
                .join("\n");
            push_text_lines(&mut rows, &joined);
        }
        NodeKind::CodeOutput { .. } => {
            if let Some(content) = tab.output_contents.get(&node.id) {
                push_text_lines(&mut rows, &content.text());
            } else {
                push_text_lines(&mut rows, &copy_text);
            }
        }
        NodeKind::ImageOutput => {
            for received in &run.received {
                match received.value.as_ref() {
                    Value::Image(image) => rows.push(RowSpec::note(format!(
                        "{} · {} bytes · {}",
                        image.path.display(),
                        image.bytes.len(),
                        image.mime
                    ))),
                    other => rows.push(RowSpec::note(other.text_preview())),
                }
            }
        }
        NodeKind::MediaOutput => {
            for received in &run.received {
                match received.value.as_ref() {
                    Value::File(file) => {
                        let mime = mime_guess::from_path(&file.path).first_or_octet_stream();
                        let name = file
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "media".into());
                        rows.push(RowSpec::note(name));
                        rows.push(RowSpec::note(file.path.to_string_lossy().into_owned()));
                        rows.push(RowSpec::muted(format!(
                            "{mime} · {} bytes",
                            file.bytes.len()
                        )));
                    }
                    other => rows.push(RowSpec::note(other.text_preview())),
                }
            }
        }
        NodeKind::RestOutput(_) => {
            for received in &run.received {
                rows.push(RowSpec::note(received.value.text_preview()));
            }
        }
        _ => {}
    }

    for diagnostic in &run.diagnostics {
        rows.push(RowSpec::note(format!("diagnostic: {diagnostic}")));
    }

    PanelSpec::new("results", "Results", rows)
}
