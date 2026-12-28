use crate::app::{Forseti, Message, ModalKind, PolicyRuleField, SettingsSection};
use crate::library::NodeTemplate;
use crate::model::{DefaultEffect, RuleEffect};

use super::widgets::{PanelSpec, RowSpec};
use super::{ConnectionDraft, FLAG_HELP_LINES, KEY_HELP_LINES, TuiState};

pub fn help_panel() -> PanelSpec {
    let mut rows = vec![
        RowSpec::local("local:close-overlay", "Close help (Escape)", None),
        RowSpec::heading("Help — keyboard contract"),
    ];
    for line in KEY_HELP_LINES {
        rows.push(RowSpec::note(*line));
    }
    rows.push(RowSpec::heading("Launch options"));
    for line in FLAG_HELP_LINES {
        rows.push(RowSpec::note(*line));
    }
    rows.push(RowSpec::note(
        "Quitting leaves durable runs active for external workers.",
    ));
    PanelSpec::new("help", "Help — F1", rows)
}

pub fn connection_panel(draft: &ConnectionDraft, app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let nodes: Vec<_> = tab.workflow.nodes.values().collect();
    let from_node = nodes.get(draft.from_node).copied();
    let to_node = nodes.get(draft.to_node).copied();

    let node_label = |node: Option<&crate::model::Node>| match node {
        Some(node) => format!("{} ({})", node.title, node.kind.kind_label()),
        None => "no node available".to_owned(),
    };
    let from_label = node_label(from_node);
    let to_label = node_label(to_node);

    let from_ports = from_node.map(|n| n.kind.outputs()).unwrap_or(&[]);
    let from_port_text = from_ports
        .get(draft.from_port % from_ports.len().max(1))
        .map(|port| format!("{} ({:?})", port.label, port.id))
        .unwrap_or_else(|| "no output ports".to_owned());

    let to_ports = to_node.map(|n| n.kind.inputs()).unwrap_or(&[]);
    let to_port_text = to_ports
        .get(draft.to_port % to_ports.len().max(1))
        .map(|port| format!("{} ({:?})", port.label, port.id))
        .unwrap_or_else(|| "no input ports".to_owned());

    let mut rows = vec![
        RowSpec::local(
            "conn:from_node",
            format!("Source node: {from_label} (Left/Right to change)"),
            None,
        ),
        RowSpec::local(
            "conn:from_port",
            format!("Source port: {from_port_text} (Left/Right to change)"),
            None,
        ),
        RowSpec::local(
            "conn:to_node",
            format!("Target node: {to_label} (Left/Right to change)"),
            None,
        ),
        RowSpec::local(
            "conn:to_port",
            format!("Target port: {to_port_text} (Left/Right to change)"),
            None,
        ),
        RowSpec::muted(
            "Connect runs CanvasConnect; compatibility, duplicate, cycle, and run-active checks apply.",
        ),
        RowSpec::local("conn:connect", "Connect (Enter)", None),
        RowSpec::local("local:close-overlay", "Cancel (Escape)", None),
    ];

    for error in tab.errors.iter().rev().take(2).rev() {
        rows.push(RowSpec::note("Connection error").error(Some(error.clone())));
    }

    PanelSpec::new("connection", "New connection", rows)
}

pub fn modal_panel(app: &Forseti, tui: &TuiState) -> Option<PanelSpec> {
    let kind = app.modal?;
    let (id, title, mut rows) = match kind {
        ModalKind::NewWorkflow => ("modal:new-workflow", "New workflow", new_workflow_rows()),
        ModalKind::Discard => ("modal:discard", "Discard unsaved changes?", discard_rows()),
        ModalKind::DeleteSelection => (
            "modal:delete-selection",
            "Delete selection",
            delete_selection_rows(app),
        ),
        ModalKind::SaveTemplate => (
            "modal:save-template",
            "Save node to library",
            save_template_rows(app),
        ),
        ModalKind::DeleteTemplate => (
            "modal:delete-template",
            "Delete this template?",
            delete_template_rows(app),
        ),
        ModalKind::Library => ("modal:library", "Template library", library_rows(app, tui)),
        ModalKind::Settings => ("modal:settings", "Workflow settings", settings_rows(app)),
        ModalKind::Orchestrator => (
            "modal:orchestrator",
            "New orchestrator workflow",
            orchestrator_rows(app),
        ),
    };
    append_tab_errors(app, &mut rows);
    Some(PanelSpec::new(id, title, rows))
}

fn new_workflow_rows() -> Vec<RowSpec> {
    vec![
        RowSpec::muted("Choose a starting point. You can change every block later."),
        RowSpec::button(
            "modal:new:blank",
            "Blank workflow",
            Message::CreateBlankWorkflow,
        ),
        RowSpec::button(
            "modal:new:agent-starter",
            "Agent starter (Chat with an external agent)",
            Message::CreateAgentStarter,
        ),
        RowSpec::button(
            "modal:new:orchestrator",
            "Orchestrator team",
            Message::NewOrchestrator,
        ),
        RowSpec::button("modal:new:cancel", "Cancel", Message::CloseNewWorkflow),
    ]
}

fn discard_rows() -> Vec<RowSpec> {
    vec![
        RowSpec::note("Save before replacing the current workflow, discard it, or cancel."),
        RowSpec::button("modal:discard:save", "Save", Message::ConfirmDiscardSave),
        RowSpec::button("modal:discard:discard", "Discard", Message::ConfirmDiscard),
        RowSpec::button("modal:discard:cancel", "Cancel", Message::CancelDiscard),
    ]
}

fn delete_selection_rows(app: &Forseti) -> Vec<RowSpec> {
    let mut rows = Vec::new();
    if let Some(node) = app.selected_node_value() {
        let wf = &app.active_tab().workflow;
        let connections = wf.incident_edges(node.id).len();
        let sessions = wf
            .agent_sessions
            .iter()
            .filter(|config| config.agent_node == node.id)
            .count();
        let title = &node.title;
        rows.push(RowSpec::note(format!(
            "Deleting {title} will remove {connections} connections and {sessions} agent sessions. This cannot be undone."
        )));
        rows.push(RowSpec::button(
            "modal:delete-selection:confirm",
            "Delete",
            Message::ConfirmDeleteSelection,
        ));
    } else {
        rows.push(RowSpec::note("The selected block is no longer available."));
    }
    rows.push(RowSpec::button(
        "modal:delete-selection:cancel",
        "Cancel",
        Message::CancelDeleteSelection,
    ));
    rows
}

fn save_template_rows(app: &Forseti) -> Vec<RowSpec> {
    let mut rows = vec![RowSpec::note(
        "The template copies this node's configuration and node kind only.",
    )];
    if let Some(form) = &app.save_template_form {
        rows.push(
            RowSpec::text_input(
                "modal:save-template:name",
                "Name",
                form.name.clone(),
                false,
                Message::SaveTemplateName,
            )
            .enter_message(Message::ConfirmSaveTemplate),
        );
        rows.push(RowSpec::text_input(
            "modal:save-template:description",
            "Description",
            form.description.clone(),
            false,
            Message::SaveTemplateDescription,
        ));
        rows.push(RowSpec::button_if(
            "modal:save-template:save",
            "Save",
            Message::ConfirmSaveTemplate,
            !app.template_save_pending,
            "save in flight",
        ));
        rows.push(RowSpec::button(
            "modal:save-template:cancel",
            "Cancel",
            Message::CancelSaveTemplate,
        ));
    } else {
        rows.push(RowSpec::muted("No template form is open."));
        rows.push(RowSpec::button(
            "modal:save-template:cancel",
            "Cancel",
            Message::CancelSaveTemplate,
        ));
    }
    rows
}

fn delete_template_rows(app: &Forseti) -> Vec<RowSpec> {
    let mut rows = Vec::new();
    if let Some(id) = &app.confirm_delete_template {
        rows.push(RowSpec::note(format!(
            "{} and its favorite entry will be removed.",
            id.as_str()
        )));
    } else {
        rows.push(RowSpec::muted("No template is selected for deletion."));
    }
    rows.push(RowSpec::button(
        "modal:delete-template:confirm",
        "Confirm delete",
        Message::LibraryDeleteConfirm,
    ));
    rows.push(RowSpec::button(
        "modal:delete-template:cancel",
        "Cancel",
        Message::LibraryDeleteCancel,
    ));
    rows
}

fn library_rows(app: &Forseti, tui: &TuiState) -> Vec<RowSpec> {
    let mut rows = Vec::new();
    rows.push(RowSpec::text_input(
        "modal:library:search",
        "Search name, description, or kind",
        app.library_search.clone(),
        false,
        Message::LibrarySearch,
    ));

    const CATEGORIES: [&str; 9] = [
        "All", "Input", "Triggers", "Agent", "Tool", "Logic", "Control", "Pipeline", "Output",
    ];
    for category in CATEGORIES {
        let (message, selected) = if category == "All" {
            (
                Message::LibraryCategory(None),
                app.library_category.is_none() || app.library_category.as_deref() == Some("All"),
            )
        } else {
            (
                Message::LibraryCategory(Some(category.to_owned())),
                app.library_category.as_deref() == Some(category),
            )
        };
        rows.push(
            RowSpec::button(
                format!("modal:library:category:{category}"),
                format!("Category: {category}"),
                message,
            )
            .selected(selected),
        );
    }

    rows.push(RowSpec::local(
        "local:library-favorites",
        "Favorites only",
        Some(tui.library_favorites_only),
    ));

    if app.library_read_only {
        rows.push(RowSpec::heading("Library is read-only"));
        rows.push(RowSpec::note(
            "The library file could not be read. Built-ins are available read-only.",
        ));
    }
    if let Some(error) = &app.library_error {
        rows.push(RowSpec::note("Library error").error(Some(error.clone())));
    }
    if app.library_write_in_flight {
        rows.push(RowSpec::note("Library write in flight — saving changes…"));
    }

    let query = app.library_search.to_lowercase();
    let favorites = app.library.favorite_ids();
    let category_filter = app
        .library_category
        .as_deref()
        .filter(|category| *category != "All");

    let filtered: Vec<&NodeTemplate> = app
        .library
        .all()
        .filter(|template| {
            if let Some(category) = category_filter {
                if template.blueprint.kind.template_category() != category {
                    return false;
                }
            }
            if tui.library_favorites_only && !favorites.contains(&template.id) {
                return false;
            }
            if !query.is_empty() {
                let kind = template.blueprint.kind.kind_label();
                if !template.name.to_lowercase().contains(&query)
                    && !template.description.to_lowercase().contains(&query)
                    && !kind.to_lowercase().contains(&query)
                {
                    return false;
                }
            }
            true
        })
        .collect();

    let selected_id = tui
        .library_selected
        .as_ref()
        .filter(|id| filtered.iter().any(|template| &template.id == *id))
        .cloned()
        .or_else(|| filtered.first().map(|template| template.id.clone()));

    rows.push(RowSpec::heading(format!(
        "Templates ({} visible)",
        filtered.len()
    )));
    if filtered.is_empty() {
        rows.push(RowSpec::muted(
            "No templates match. Try a different search or category.",
        ));
    }
    for template in &filtered {
        let is_selected = selected_id.as_ref() == Some(&template.id);
        let badge = if template.id.as_str().starts_with("user:") {
            "custom"
        } else {
            "built-in"
        };
        let label = format!(
            "{} — {} · {} [{}]",
            template.name,
            template.description,
            template.blueprint.kind.kind_label(),
            badge
        );
        rows.push(
            RowSpec::local(
                format!("local:library-select:{}", template.id.as_str()),
                label,
                None,
            )
            .selected(is_selected),
        );
    }

    if let Some(id) = selected_id {
        let pinned = favorites.contains(&id);
        rows.push(RowSpec::heading("Selected template actions"));
        rows.push(RowSpec::button_if(
            "modal:library:add",
            "Add & configure",
            Message::LibraryAdd(id.clone()),
            !app.run_active(),
            "run active",
        ));
        if pinned {
            rows.push(RowSpec::button_if(
                "modal:library:pin",
                "Unpin",
                Message::LibraryUnpin(id.clone()),
                !app.library_read_only,
                "library read-only",
            ));
        } else {
            rows.push(RowSpec::button_if(
                "modal:library:pin",
                "Pin",
                Message::LibraryPin(id.clone()),
                !app.library_read_only,
                "library read-only",
            ));
        }
        rows.push(RowSpec::button_if(
            "modal:library:duplicate",
            "Duplicate",
            Message::LibraryDuplicate(id.clone()),
            !app.library_read_only,
            "library read-only",
        ));
        let can_delete = !app.library_read_only && id.as_str().starts_with("user:");
        let delete_reason = if app.library_read_only {
            "library read-only"
        } else {
            "built-in templates cannot be deleted"
        };
        rows.push(RowSpec::button_if(
            "modal:library:delete",
            "Delete",
            Message::LibraryDeleteRequest(id),
            can_delete,
            delete_reason,
        ));
    }

    let can_save_template =
        !app.run_active() && !app.library_read_only && app.selected_node_value().is_some();
    let save_reason = if app.run_active() {
        "run active"
    } else if app.library_read_only {
        "library read-only"
    } else {
        "no node selected"
    };
    rows.push(RowSpec::button_if(
        "modal:library:save-selected",
        "Save selected node as template",
        Message::OpenSaveTemplate,
        can_save_template,
        save_reason,
    ));
    rows.push(RowSpec::button(
        "modal:library:close",
        "Close library",
        Message::CloseLibrary,
    ));
    rows
}

fn settings_rows(app: &Forseti) -> Vec<RowSpec> {
    let tab = app.active_tab();
    let mut rows = vec![
        RowSpec::button(
            "modal:settings:tab:policy",
            "Policy",
            Message::SelectSettingsSection(SettingsSection::Policy),
        )
        .selected(app.settings_section == SettingsSection::Policy),
        RowSpec::button(
            "modal:settings:tab:notifications",
            "Notifications",
            Message::SelectSettingsSection(SettingsSection::Notifications),
        )
        .selected(app.settings_section == SettingsSection::Notifications),
    ];

    if let Some(error) = &app.settings_error {
        rows.push(RowSpec::note("Settings error").error(Some(error.clone())));
    }

    match app.settings_section {
        SettingsSection::Policy => {
            rows.push(RowSpec::heading("Workflow policy"));
            rows.push(RowSpec::muted(
                "Matching rules take precedence; Deny beats Require approval, which beats Allow.",
            ));
            let default_options = vec![
                (
                    "Block unmatched tools (recommended)".to_owned(),
                    Message::PolicyDefaultEffect(DefaultEffect::Deny),
                ),
                (
                    "Allow unmatched tools".to_owned(),
                    Message::PolicyDefaultEffect(DefaultEffect::Allow),
                ),
            ];
            let default_selected = match tab.policy_default_effect {
                DefaultEffect::Deny => 0,
                DefaultEffect::Allow => 1,
            };
            rows.push(RowSpec::choice(
                "modal:settings:policy:default-effect",
                "Default effect",
                default_options,
                default_selected,
                true,
                "",
            ));
            rows.push(RowSpec::text_input(
                "modal:settings:policy:max-calls",
                "Maximum tool calls per run (blank = unlimited)",
                tab.policy_max_calls.clone(),
                false,
                Message::PolicyMaxCalls,
            ));
            rows.push(RowSpec::text_input(
                "modal:settings:policy:max-tasks",
                "Maximum tasks per run",
                tab.policy_max_tasks.clone(),
                false,
                Message::PolicyMaxTasks,
            ));
            rows.push(RowSpec::text_input(
                "modal:settings:policy:depth",
                "Maximum nested delegation depth",
                tab.policy_depth.clone(),
                false,
                Message::PolicyDepth,
            ));

            rows.push(RowSpec::heading("Rules"));
            rows.push(RowSpec::button(
                "modal:settings:policy:add-rule",
                "Add rule",
                Message::PolicyAddRule,
            ));
            if tab.policy_rules.is_empty() {
                rows.push(RowSpec::muted(
                    "No custom rules. The default policy applies to unmatched tools.",
                ));
            }
            for (index, rule) in tab.policy_rules.iter().enumerate() {
                rows.push(RowSpec::heading(format!("Rule {}", index + 1)));
                rows.push(RowSpec::text_input(
                    format!("modal:settings:rule:{index}:id"),
                    "Rule ID",
                    rule.id.clone(),
                    false,
                    move |v| Message::PolicyRuleText(index, PolicyRuleField::Id, v),
                ));
                rows.push(RowSpec::text_input(
                    format!("modal:settings:rule:{index}:agents"),
                    "Agent IDs (comma-separated; empty = all)",
                    rule.agent_ids.clone(),
                    false,
                    move |v| Message::PolicyRuleText(index, PolicyRuleField::Agents, v),
                ));
                rows.push(RowSpec::text_input(
                    format!("modal:settings:rule:{index}:tools"),
                    "Tool names (comma-separated; empty = all)",
                    rule.tool_names.clone(),
                    false,
                    move |v| Message::PolicyRuleText(index, PolicyRuleField::Tools, v),
                ));
                rows.push(RowSpec::text_input(
                    format!("modal:settings:rule:{index}:schema"),
                    "Argument JSON Schema",
                    rule.argument_schema.clone(),
                    true,
                    move |v| Message::PolicyRuleText(index, PolicyRuleField::Schema, v),
                ));
                let effect_options = vec![
                    (
                        "Allow".to_owned(),
                        Message::PolicyRuleEffect(index, RuleEffect::Allow),
                    ),
                    (
                        "Require approval".to_owned(),
                        Message::PolicyRuleEffect(index, RuleEffect::RequireApproval),
                    ),
                    (
                        "Deny".to_owned(),
                        Message::PolicyRuleEffect(index, RuleEffect::Deny),
                    ),
                ];
                let effect_selected = match rule.effect {
                    RuleEffect::Allow => 0,
                    RuleEffect::RequireApproval => 1,
                    RuleEffect::Deny => 2,
                };
                rows.push(RowSpec::choice(
                    format!("modal:settings:rule:{index}:effect"),
                    "Effect",
                    effect_options,
                    effect_selected,
                    true,
                    "",
                ));
                rows.push(RowSpec::button(
                    format!("modal:settings:rule:{index}:remove"),
                    format!("Remove rule {}", index + 1),
                    Message::PolicyRemoveRule(index),
                ));
            }
            rows.push(RowSpec::button(
                "modal:settings:policy:apply",
                "Apply",
                Message::ConfirmPolicy,
            ));
            rows.push(RowSpec::button(
                "modal:settings:policy:cancel",
                "Cancel",
                Message::CloseSettings,
            ));
        }
        SettingsSection::Notifications => {
            rows.push(RowSpec::heading("Notifications"));
            rows.push(RowSpec::muted(
                "Attention notifications alert when a human gate, tool approval, plan review, or diff review needs you.",
            ));
            rows.push(RowSpec::toggle(
                "modal:settings:notifications:system",
                "System notifications (macOS)",
                tab.notifications_system,
                Message::NotificationsSystem(!tab.notifications_system),
            ));
            rows.push(RowSpec::toggle(
                "modal:settings:notifications:webhook",
                "JSON webhook notifications",
                tab.notifications_webhook_enabled,
                Message::NotificationsWebhook(!tab.notifications_webhook_enabled),
            ));
            if tab.notifications_webhook_enabled {
                rows.push(
                    RowSpec::text_input(
                        "modal:settings:notifications:url",
                        "Webhook URL",
                        tab.notifications_webhook_url.clone(),
                        false,
                        Message::NotificationsWebhookUrl,
                    )
                    .enter_message(Message::ConfirmNotifications),
                );
                rows.push(
                    RowSpec::text_input(
                        "modal:settings:notifications:token-env",
                        "Bearer token environment variable (optional)",
                        tab.notifications_webhook_token_env.clone(),
                        false,
                        Message::NotificationsWebhookTokenEnv,
                    )
                    .enter_message(Message::ConfirmNotifications),
                );
            }
            rows.push(RowSpec::button(
                "modal:settings:notifications:apply",
                "Apply",
                Message::ConfirmNotifications,
            ));
            rows.push(RowSpec::button(
                "modal:settings:notifications:cancel",
                "Cancel",
                Message::CloseSettings,
            ));
        }
    }
    rows
}

fn orchestrator_rows(app: &Forseti) -> Vec<RowSpec> {
    let mut rows = Vec::new();
    if let Some(form) = &app.orchestrator_form {
        rows.push(RowSpec::muted(
            "A guided Chat coordinator connected to Start and End, with disconnected External workers.",
        ));
        rows.push(
            RowSpec::text_input(
                "modal:orchestrator:name",
                "Workflow name",
                form.name.clone(),
                false,
                Message::OrchestratorName,
            )
            .enter_message(Message::ConfirmOrchestrator),
        );
        rows.push(RowSpec::text_input(
            "modal:orchestrator:coordinator",
            "Coordinator agent ID",
            form.coordinator_id.clone(),
            false,
            Message::OrchestratorCoordinator,
        ));
        rows.push(RowSpec::heading(format!(
            "{} workers (1-32)",
            form.workers.len()
        )));
        for (index, worker) in form.workers.iter().enumerate() {
            rows.push(RowSpec::heading(format!("Worker {}", index + 1)));
            rows.push(RowSpec::text_input(
                format!("modal:orchestrator:worker:{index}:id"),
                format!("Agent ID (worker {})", index + 1),
                worker.agent_id.clone(),
                false,
                move |v| Message::OrchestratorWorkerId(index, v),
            ));
            rows.push(RowSpec::text_input(
                format!("modal:orchestrator:worker:{index}:instructions"),
                "Instructions",
                worker.instructions.clone(),
                true,
                move |v| Message::OrchestratorWorkerInstructions(index, v),
            ));
            rows.push(RowSpec::button(
                format!("modal:orchestrator:worker:{index}:remove"),
                format!("Remove worker {}", index + 1),
                Message::OrchestratorRemoveWorker(index),
            ));
        }
        rows.push(RowSpec::button(
            "modal:orchestrator:add-worker",
            "Add worker",
            Message::OrchestratorAddWorker,
        ));
        rows.push(RowSpec::toggle(
            "modal:orchestrator:plan-review",
            "Require coordinator plan review",
            form.plan_review,
            Message::OrchestratorPlanReview(!form.plan_review),
        ));
        rows.push(RowSpec::toggle(
            "modal:orchestrator:diff-review",
            "Require coordinator diff review",
            form.diff_review,
            Message::OrchestratorDiffReview(!form.diff_review),
        ));
        if let Some(error) = &form.error {
            rows.push(RowSpec::note("Orchestrator error").error(Some(error.clone())));
        }
        rows.push(RowSpec::button(
            "modal:orchestrator:create",
            "Create workflow",
            Message::ConfirmOrchestrator,
        ));
        rows.push(RowSpec::button(
            "modal:orchestrator:cancel",
            "Cancel",
            Message::CloseOrchestrator,
        ));
    } else {
        rows.push(RowSpec::muted("No orchestrator form is open."));
        rows.push(RowSpec::button(
            "modal:orchestrator:close",
            "Close",
            Message::CloseOrchestrator,
        ));
    }
    rows
}

fn append_tab_errors(app: &Forseti, rows: &mut Vec<RowSpec>) {
    let tab = app.active_tab();
    if tab.errors.is_empty() && tab.field_errors.is_empty() {
        return;
    }
    rows.push(RowSpec::heading(format!(
        "Errors ({} general, {} field)",
        tab.errors.len(),
        tab.field_errors.len()
    )));
    for error in tab.errors.iter().rev().take(3) {
        rows.push(RowSpec::note("Workflow error").error(Some(error.clone())));
    }
    for ((node_id, field), error) in tab.field_errors.iter().take(3) {
        let node_title = tab
            .workflow
            .nodes
            .get(node_id)
            .map(|node| node.title.as_str())
            .unwrap_or("unknown node");
        rows.push(
            RowSpec::note(format!("Field error on {node_title} ({field})"))
                .error(Some(error.clone())),
        );
    }
    rows.push(RowSpec::button(
        "modal:errors:review-first",
        "Review first issue",
        Message::ReviewFirstIssue,
    ));
    rows.push(RowSpec::button(
        "modal:errors:dismiss",
        "Dismiss errors",
        Message::DismissError,
    ));
}
