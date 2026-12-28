use crate::app::{Forseti, Message, SettingsSection};
use crate::model::{Edge, NODE_HEIGHT, NODE_WIDTH, NodeId, SectionStatus, Workflow};
use crate::tui::widgets::{PanelSpec, RowSpec};
use crate::ui::style::section_status_label;

fn node_title(wf: &Workflow, id: NodeId) -> String {
    wf.node_title(id)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Node {}", id.0))
}

fn edge_summary(wf: &Workflow, edge: &Edge) -> String {
    format!(
        "{}/{:?} → {}/{:?}",
        node_title(wf, edge.from),
        edge.from_port,
        node_title(wf, edge.to),
        edge.to_port
    )
}

fn edge_compatibility(wf: &Workflow, edge: &Edge) -> &'static str {
    let source = wf
        .nodes
        .get(&edge.from)
        .and_then(|n| n.kind.output_port(edge.from_port));
    let target = wf
        .nodes
        .get(&edge.to)
        .and_then(|n| n.kind.input_port(edge.to_port));
    match (source, target) {
        (Some(source), Some(target)) => {
            if source.data_type.is_compatible(target.data_type) {
                "compatible"
            } else {
                "incompatible types"
            }
        }
        _ => "unknown port",
    }
}

fn section_status(
    runner: Option<&crate::run::Runner>,
    id: crate::model::SectionId,
) -> SectionStatus {
    runner
        .map(|runner| runner.section_status(id))
        .unwrap_or(SectionStatus::Pending)
}

pub fn outline_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let wf = &tab.workflow;
    let active = app.run_active();
    let mut rows = Vec::new();

    rows.push(RowSpec::heading("Actions"));
    rows.push(RowSpec::button(
        "outline:action:add-section",
        "Add section",
        Message::AddSection,
    ));
    rows.push(RowSpec::button_if(
        "outline:action:duplicate",
        "Duplicate selected",
        Message::DuplicateSelected,
        !active,
        "run active",
    ));
    rows.push(RowSpec::button_if(
        "outline:action:delete",
        "Delete selected",
        Message::CanvasDeleteSelected,
        !active,
        "run active",
    ));
    rows.push(RowSpec::button(
        "outline:action:new-workflow",
        "New workflow",
        Message::OpenNewWorkflow,
    ));
    rows.push(RowSpec::button(
        "outline:action:open-workflow",
        "Open workflow",
        Message::OpenWorkflow,
    ));
    rows.push(RowSpec::button(
        "outline:action:save",
        "Save",
        Message::SaveWorkflow,
    ));
    rows.push(RowSpec::button(
        "outline:action:save-as",
        "Save As",
        Message::SaveWorkflowAs,
    ));
    rows.push(RowSpec::local(
        "outline:open-connection",
        "Connect nodes...",
        None,
    ));

    if let Some(edge) = tab.selected_edge {
        rows.push(RowSpec::button_if(
            "outline:action:disconnect-edge",
            "Disconnect edge",
            Message::DisconnectEdge(edge),
            !active,
            "run active",
        ));
    }

    if let Some(node_id) = tab.selected_node {
        for (i, edge) in wf.edges.iter().enumerate() {
            if edge.from == node_id || edge.to == node_id {
                rows.push(RowSpec::button_if(
                    format!("outline:action:disconnect-incident-{i}"),
                    format!("Disconnect incident edge: {}", edge_summary(wf, edge)),
                    Message::DisconnectEdge(*edge),
                    !active,
                    "run active",
                ));
            }
        }
    }

    if let Some(section_id) = tab.selected_section {
        if let Some(section) = wf.sections.get(&section_id) {
            rows.push(RowSpec::button_if(
                "outline:action:fit-section",
                format!("Fit section to contents ({})", section.name),
                Message::FitSectionToContents(section_id),
                !active,
                "run active",
            ));
            rows.push(RowSpec::button_if(
                "outline:action:delete-section",
                "Delete section",
                Message::DeleteSelectedSection,
                !active,
                "run active",
            ));
        }
    }

    if wf.nodes.is_empty() && wf.edges.is_empty() && wf.sections.is_empty() {
        rows.push(RowSpec::note("Empty workflow — Ctrl+N: new workflow"));
        rows.push(RowSpec::muted("Enter: configure · F5: run"));
    }

    rows.push(RowSpec::heading("Nodes (section-aware order)"));
    match wf.section_aware_order() {
        Ok(ids) => {
            for id in ids {
                let Some(node) = wf.nodes.get(&id) else {
                    continue;
                };
                let mut text = String::new();
                if let Some(section_id) = wf.section_of(id) {
                    let name = wf
                        .sections
                        .get(&section_id)
                        .map(|s| s.name.as_str())
                        .unwrap_or("section");
                    text.push_str(&format!("[{name}] "));
                }
                text.push_str(&format!("{} — {}", node.title, node.kind.kind_label()));
                if let Some(run) = app.node_run(id) {
                    text.push_str(&format!(" · status: {:?}", run.status));
                }
                let incoming = wf.edges.iter().filter(|edge| edge.to == id).count();
                let outgoing = wf.edges.iter().filter(|edge| edge.from == id).count();
                text.push_str(&format!(" · in: {incoming} out: {outgoing}"));
                if tab.field_errors.keys().any(|(node_id, _)| *node_id == id) {
                    text.push_str(" · ! [validation] INVALID");
                }
                rows.push(
                    RowSpec::button(
                        format!("outline:node:{}", node.id.0),
                        text,
                        Message::CanvasSelectNode(node.id),
                    )
                    .selected(tab.selected_node == Some(node.id)),
                );
            }
        }
        Err(err) => {
            let mut message = format!("Ordering error: {err}");
            if !err.to_string().contains("workflow contains a cycle") {
                message.push_str(" (workflow contains a cycle)");
            }
            rows.push(RowSpec::note(message));
        }
    }

    rows.push(RowSpec::heading("Edges"));
    if wf.edges.is_empty() {
        rows.push(RowSpec::muted(
            "No edges yet — use Connect nodes... to wire blocks.",
        ));
    }
    for (i, edge) in wf.edges.iter().enumerate() {
        let selected = tab.selected_edge == Some(*edge);
        let mut text = edge_summary(wf, edge);
        text.push_str(&format!(
            " · {} · {:?} → {:?}",
            edge_compatibility(wf, edge),
            edge.from_port,
            edge.to_port
        ));
        if selected {
            text.push_str(" · selected");
        }
        rows.push(
            RowSpec::button(
                format!("outline:edge:{i}"),
                text,
                Message::CanvasSelectEdge(*edge),
            )
            .selected(selected),
        );
    }

    rows.push(RowSpec::heading("Sections"));
    if wf.sections.is_empty() {
        rows.push(RowSpec::muted(
            "No sections yet — use Add section to group blocks.",
        ));
    }
    for (id, section) in &wf.sections {
        let status = section_status_label(section_status(tab.runner.as_ref(), *id));
        let members = wf.section_members(*id);
        let text = format!(
            "{} ({:.0},{:.0} {:.0}x{:.0}) · status: {} · members: {}",
            section.name,
            section.rect.x,
            section.rect.y,
            section.rect.width,
            section.rect.height,
            status,
            members.len()
        );
        rows.push(
            RowSpec::button(
                format!("outline:section:{}", section.id.0),
                text,
                Message::CanvasSelectSection(section.id),
            )
            .selected(tab.selected_section == Some(*id)),
        );
    }

    PanelSpec::new("outline", "Outline", rows)
}

pub fn detail_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let wf = &tab.workflow;
    let active = app.run_active();
    let mut rows = Vec::new();

    rows.push(RowSpec::heading("Workflow"));
    rows.push(RowSpec::note(format!("Name: {}", wf.name)));
    rows.push(
        RowSpec::text_input(
            "detail:workflow:name",
            "Rename workflow",
            wf.name.clone(),
            false,
            Message::RenameWorkflow,
        )
        .enabled(!active, "run active"),
    );
    match wf.validate() {
        Ok(()) => rows.push(RowSpec::note("Validation: Valid workflow")),
        Err(err) => rows.push(RowSpec::note(format!("Validation: INVALID — {err}"))),
    }
    if !tab.field_errors.is_empty() {
        rows.push(RowSpec::note(format!(
            "Field validation errors: {}",
            tab.field_errors.len()
        )));
    }
    rows.push(RowSpec::button(
        "detail:action:open-library",
        "Open library",
        Message::OpenLibrary,
    ));
    rows.push(RowSpec::button(
        "detail:action:settings-policy",
        "Settings (Policy)",
        Message::OpenSettings(SettingsSection::Policy),
    ));
    rows.push(RowSpec::button(
        "detail:action:settings-notifications",
        "Settings (Notifications)",
        Message::OpenSettings(SettingsSection::Notifications),
    ));
    if active {
        rows.push(RowSpec::note("Run in progress — editing is locked"));
    }

    let mut any_selected = false;

    if let Some(node) = tab
        .selected_node
        .and_then(|id| wf.nodes.get(&id).map(|node| (id, node)))
    {
        any_selected = true;
        let (id, node) = node;
        rows.push(RowSpec::heading(format!("Selected node: {}", node.title)));
        rows.push(RowSpec::note(format!(
            "Kind: {} (category {}) · id: {}",
            node.kind.kind_label(),
            node.kind.template_category(),
            node.id.0
        )));
        rows.push(RowSpec::note(format!(
            "Position: ({:.0}, {:.0}) · size: {:.0}x{:.0}",
            node.position.x, node.position.y, NODE_WIDTH, NODE_HEIGHT
        )));
        let field_errors: Vec<String> = tab
            .field_errors
            .iter()
            .filter(|((node_id, _), _)| *node_id == id)
            .map(|((_, key), msg)| format!("{key}: {msg}"))
            .collect();
        let field_errors_text = if field_errors.is_empty() {
            "none".to_owned()
        } else {
            field_errors.join("; ")
        };
        rows.push(RowSpec::note(format!("Field errors: {field_errors_text}")));

        let input_ports: Vec<String> = node
            .kind
            .inputs()
            .iter()
            .map(|p| format!("{} ({:?}: {})", p.label, p.id, p.data_type.label()))
            .collect();
        rows.push(RowSpec::note(format!(
            "Input ports: {}",
            if input_ports.is_empty() {
                "none".to_owned()
            } else {
                input_ports.join(", ")
            }
        )));
        let output_ports: Vec<String> = node
            .kind
            .outputs()
            .iter()
            .map(|p| {
                let label = node
                    .kind
                    .output_port_name(p.id)
                    .unwrap_or_else(|| p.label.to_string());
                format!("{label} ({:?}: {})", p.id, p.data_type.label())
            })
            .collect();
        rows.push(RowSpec::note(format!(
            "Output ports: {}",
            if output_ports.is_empty() {
                "none".to_owned()
            } else {
                output_ports.join(", ")
            }
        )));

        rows.push(RowSpec::heading("Incident edges"));
        let mut incident_count = 0;
        for (i, edge) in wf.edges.iter().enumerate() {
            if edge.from == id || edge.to == id {
                incident_count += 1;
                let direction = if edge.from == id {
                    "outgoing"
                } else {
                    "incoming"
                };
                rows.push(RowSpec::note(format!(
                    "{direction}: {} [{}]",
                    edge_summary(wf, edge),
                    edge_compatibility(wf, edge)
                )));
                rows.push(RowSpec::button_if(
                    format!("detail:edge:disconnect:{i}"),
                    format!("Disconnect edge ({direction}): {}", edge_summary(wf, edge)),
                    Message::DisconnectEdge(*edge),
                    !active,
                    "run active",
                ));
            }
        }
        if incident_count == 0 {
            rows.push(RowSpec::muted("No incident edges."));
        }

        rows.push(RowSpec::heading("Latest node run"));
        match app.node_run(id) {
            Some(run) => {
                rows.push(RowSpec::note(format!(
                    "Status: {:?} · received: {} · emitted ports: {} · selected models: {}",
                    run.status,
                    run.received.len(),
                    run.emitted.len(),
                    if run.selected_models.is_empty() {
                        "none".to_owned()
                    } else {
                        run.selected_models.join(", ")
                    }
                )));
                if run.diagnostics.is_empty() {
                    rows.push(RowSpec::muted("Diagnostics: none"));
                } else {
                    for diagnostic in &run.diagnostics {
                        rows.push(RowSpec::note(format!("Diagnostic: {diagnostic}")));
                    }
                }
            }
            None => rows.push(RowSpec::muted("No run recorded for this node.")),
        }

        if let Some(section_id) = wf.section_of(id) {
            if let Some(section) = wf.sections.get(&section_id) {
                rows.push(RowSpec::heading(format!("Section: {}", section.name)));
                let status = section_status_label(section_status(tab.runner.as_ref(), section_id));
                let members = wf.section_members(section_id);
                rows.push(RowSpec::note(format!(
                    "Rect: ({:.0},{:.0} {:.0}x{:.0}) · status: {} · members ({}): {}",
                    section.rect.x,
                    section.rect.y,
                    section.rect.width,
                    section.rect.height,
                    status,
                    members.len(),
                    members
                        .iter()
                        .map(|member| node_title(wf, *member))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
                let upstream_sections: Vec<String> = wf
                    .upstream_sections(section_id)
                    .into_iter()
                    .map(|up_id| {
                        wf.sections
                            .get(&up_id)
                            .map(|s| s.name.clone())
                            .unwrap_or_else(|| format!("Section {}", up_id.0))
                    })
                    .collect();
                rows.push(RowSpec::note(format!(
                    "Upstream sections: {}",
                    if upstream_sections.is_empty() {
                        "none".to_owned()
                    } else {
                        upstream_sections.join(", ")
                    }
                )));
                let upstream_nodes: Vec<String> = wf
                    .edges
                    .iter()
                    .filter(|edge| edge.to == id)
                    .map(|edge| node_title(wf, edge.from))
                    .collect();
                rows.push(RowSpec::note(format!(
                    "Upstream nodes: {}",
                    if upstream_nodes.is_empty() {
                        "none".to_owned()
                    } else {
                        upstream_nodes.join(", ")
                    }
                )));
            }
        }
    }

    if let Some(edge) = tab.selected_edge {
        any_selected = true;
        rows.push(RowSpec::heading("Selected edge"));
        rows.push(RowSpec::note(format!(
            "Connection: {}",
            edge_summary(wf, &edge)
        )));
        rows.push(RowSpec::note(format!(
            "Compatibility: {}",
            edge_compatibility(wf, &edge)
        )));
        if let Some(source) = wf.nodes.get(&edge.from) {
            rows.push(RowSpec::note(format!(
                "Source: {} ({})",
                source.title,
                source.kind.kind_label()
            )));
        }
        if let Some(target) = wf.nodes.get(&edge.to) {
            rows.push(RowSpec::note(format!(
                "Target: {} ({})",
                target.title,
                target.kind.kind_label()
            )));
        }
        rows.push(RowSpec::button_if(
            "detail:edge:disconnect-selected",
            "Disconnect edge",
            Message::DisconnectEdge(edge),
            !active,
            "run active",
        ));
    }

    if let Some((section_id, section)) = tab
        .selected_section
        .and_then(|id| wf.sections.get(&id).map(|s| (id, s)))
    {
        any_selected = true;
        rows.push(RowSpec::heading(format!(
            "Selected section: {}",
            section.name
        )));
        let status = section_status_label(section_status(tab.runner.as_ref(), section_id));
        let members = wf.section_members(section_id);
        rows.push(RowSpec::note(format!(
            "Rect: ({:.0},{:.0} {:.0}x{:.0}) · status: {} · member count: {}",
            section.rect.x,
            section.rect.y,
            section.rect.width,
            section.rect.height,
            status,
            members.len()
        )));
        rows.push(RowSpec::note(format!(
            "Members: {}",
            if members.is_empty() {
                "none".to_owned()
            } else {
                members
                    .iter()
                    .map(|m| {
                        format!("{} ({})", node_title(wf, *m), {
                            wf.nodes
                                .get(m)
                                .map(|n| n.kind.kind_label())
                                .unwrap_or("Node")
                        })
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        )));
        let upstream: Vec<String> = wf
            .upstream_sections(section_id)
            .into_iter()
            .map(|up_id| {
                wf.sections
                    .get(&up_id)
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| format!("Section {}", up_id.0))
            })
            .collect();
        rows.push(RowSpec::note(format!(
            "Upstream sections: {}",
            if upstream.is_empty() {
                "none".to_owned()
            } else {
                upstream.join(", ")
            }
        )));
        rows.push(RowSpec::button_if(
            "detail:section:fit",
            "Fit section to contents",
            Message::FitSectionToContents(section_id),
            !active,
            "run active",
        ));
        rows.push(RowSpec::button_if(
            "detail:section:delete",
            "Delete section",
            Message::DeleteSelectedSection,
            !active,
            "run active",
        ));
    }

    if !any_selected {
        rows.push(RowSpec::muted(
            "No node, edge, or section selected — Enter on an Outline row to inspect and configure it.",
        ));
    }

    PanelSpec::new("detail", "Detail", rows)
}
