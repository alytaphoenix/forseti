pub mod activity;
pub mod canvas;
pub mod chat;
pub mod dock;
pub mod input;
pub mod inspector;
pub mod library;
pub mod notifications;
pub mod orchestrator;
pub mod output;
pub mod policy;
pub mod review;
pub mod sidebar;
pub mod style;

use iced::{
    Alignment, Background, Element, Length, Theme,
    widget::{button, column, container, opaque, pane_grid, row, scrollable, space, stack, text},
};

use crate::app::{AppPage, DesignPanel, Forseti, Message, ModalKind, SidebarSection};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let main: Element<'_, Message> = match app.page {
        AppPage::Design => design_body(app),
        AppPage::Activity => activity::view(app),
    };
    let mut page_content = column![].spacing(style::PANEL_GAP).height(Length::Fill);
    if !app.active_tab().errors.is_empty() || !app.active_tab().field_errors.is_empty() {
        page_content = page_content.push(error_summary(app));
    }
    page_content = page_content.push(main);

    let main_region = container(page_content.padding(style::SHELL_PADDING))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(style::panel_style);
    let base = container(
        row![navigation_sidebar(app), main_region]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(app_background_style);

    let mut layers = vec![base.into()];
    let overlay: Option<Element<'_, Message>> = match app.modal {
        None => None,
        Some(ModalKind::Discard) => Some(discard_overlay(app)),
        Some(ModalKind::Library) => Some(library::view(app)),
        Some(ModalKind::SaveTemplate) => app
            .save_template_form
            .as_ref()
            .map(|_| save_template_overlay(app)),
        Some(ModalKind::DeleteTemplate) => app
            .confirm_delete_template
            .as_ref()
            .map(|id| delete_template_overlay(app, id)),
        Some(ModalKind::NewWorkflow) => Some(new_workflow_overlay(app)),
        Some(ModalKind::DeleteSelection) => Some(delete_selection_overlay(app)),
        Some(ModalKind::Settings) => Some(settings_overlay(app)),
        Some(ModalKind::Orchestrator) => Some(orchestrator::view(app)),
    };
    if let Some(overlay) = overlay {
        layers.push(opaque(overlay));
    }
    stack(layers)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn design_body(app: &Forseti) -> Element<'_, Message> {
    if app.settings.dock.visible {
        pane_grid::PaneGrid::new(
            &app.dock_layout.panes,
            |_pane, kind: &dock::DockPane, _maximized| {
                let element = match kind {
                    dock::DockPane::Workflow => workflow_workspace(app),
                    dock::DockPane::Sessions => dock::sessions_panel(app),
                    dock::DockPane::Agent => dock::agent_panel(app),
                };
                pane_grid::Content::new(element)
            },
        )
        .on_resize(10, Message::DockResized)
        .into()
    } else {
        workflow_workspace(app)
    }
}

fn navigation_sidebar(app: &Forseti) -> Element<'_, Message> {
    let mut workflows = column![].spacing(style::SPACE_XS).width(Length::Fill);
    for (tab_id, tab) in &app.tabs {
        let selected = *tab_id == app.active_tab;
        let name = if tab.workflow.name.trim().is_empty() {
            "Untitled".to_owned()
        } else {
            tab.workflow.name.clone()
        };
        let mut label = row![
            text(name)
                .size(style::TEXT_BODY)
                .color(style::TEXT)
                .width(Length::Fill),
        ]
        .spacing(style::SPACE_XS)
        .align_y(Alignment::Center);
        if tab.dirty {
            label = label.push(style::dot(style::WARNING, 7.0));
        }
        let select = button(label)
            .padding(style::COMPACT_PADDING)
            .width(Length::Fill)
            .style(if selected {
                style::selected_tab
            } else {
                style::ghost_button
            })
            .on_press(Message::SelectWorkflowTab(*tab_id));
        let close = style::with_tooltip(
            style::compact_pill("×", style::ghost_button, Some(Message::CloseTab(*tab_id))),
            "Close workflow",
        );
        workflows = workflows.push(
            column![
                row![select, close]
                    .spacing(style::SPACE_XS)
                    .align_y(Alignment::Center),
                attention_area(app, *tab_id),
            ]
            .spacing(2)
            .width(Length::Fill),
        );
    }

    let section_tabs = row![
        style::compact_pill(
            "Design",
            if app.page == AppPage::Design {
                style::selected_tab
            } else {
                style::secondary_button
            },
            Some(Message::SelectWorkflowTab(app.active_tab)),
        ),
        style::compact_pill(
            "Activity",
            if app.page == AppPage::Activity {
                style::selected_tab
            } else {
                style::secondary_button
            },
            Some(Message::OpenActivity),
        ),
    ]
    .spacing(style::SPACE_XS)
    .width(Length::Fill);

    let column_content = column![
        container(
            text("Forseti")
                .size(22.0)
                .font(style::semibold())
                .color(style::TEXT),
        )
        .padding([style::SPACE_MD, style::SPACE_LG])
        .width(Length::Fill),
        container(section_tabs).padding([0.0, style::SPACE_MD]),
        container(style::field_label("Open workflows")).padding(iced::Padding {
            top: style::SPACE_MD,
            right: style::SPACE_MD,
            bottom: 0.0,
            left: style::SPACE_MD,
        }),
        scrollable(workflows)
            .direction(style::scrollable_direction())
            .style(style::scrollable_style)
            .height(Length::Fixed(150.0)),
        container(style::pill(
            "+ New workflow",
            style::secondary_button,
            Some(Message::OpenNewWorkflow),
        ))
        .padding(iced::Padding {
            top: style::SPACE_XS,
            right: style::SPACE_MD,
            bottom: style::SPACE_MD,
            left: style::SPACE_MD,
        })
        .width(Length::Fill),
        container(
            row![
                style::compact_pill(
                    "Blocks",
                    if app.sidebar_section == SidebarSection::Blocks {
                        style::selected_tab
                    } else {
                        style::ghost_button
                    },
                    Some(Message::SelectSidebarSection(SidebarSection::Blocks)),
                ),
                style::compact_pill(
                    "Outline",
                    if app.sidebar_section == SidebarSection::Outline {
                        style::selected_tab
                    } else {
                        style::ghost_button
                    },
                    Some(Message::SelectSidebarSection(SidebarSection::Outline)),
                ),
            ]
            .spacing(style::SPACE_XS),
        )
        .padding([0.0, style::SPACE_MD]),
        container(sidebar::view(app))
            .padding([style::SPACE_SM, style::SPACE_MD])
            .width(Length::Fill)
            .height(Length::Fill),
        container(style::pill(
            "Agents",
            style::ghost_button,
            Some(Message::ToggleDock)
        ))
        .padding(style::SPACE_MD)
        .width(Length::Fill),
    ]
    .width(Length::Fixed(style::SIDEBAR_WIDTH))
    .height(Length::Fill);
    container(column_content)
        .width(Length::Fixed(style::SIDEBAR_WIDTH))
        .height(Length::Fill)
        .style(style::panel_style)
        .into()
}

fn attention_area(app: &Forseti, tab_id: crate::model::TabId) -> Element<'_, Message> {
    let summary = app.tab_attention(tab_id);
    if !summary.any() {
        return space().height(0).into();
    }
    let warning_button = |label: String, kind: crate::app::AttentionKind| {
        button(text(label).size(style::TEXT_OVERLINE).color(style::WARNING))
            .padding([2.0, style::SPACE_SM])
            .width(Length::Fill)
            .style(style::secondary_button)
            .on_press(Message::OpenAttention(tab_id, kind))
    };
    let mut buttons = column![].spacing(2).width(Length::Fill);
    if summary.human_gates > 0 {
        buttons = buttons.push(warning_button(
            format!(
                "{} gate{}",
                summary.human_gates,
                if summary.human_gates == 1 { "" } else { "s" }
            ),
            crate::app::AttentionKind::HumanGate,
        ));
    }
    if summary.approvals > 0 {
        buttons = buttons.push(warning_button(
            format!("{} approvals", summary.approvals),
            crate::app::AttentionKind::Approval,
        ));
    }
    if summary.reviews > 0 {
        buttons = buttons.push(warning_button(
            format!("{} reviews", summary.reviews),
            crate::app::AttentionKind::Review,
        ));
    }
    buttons.into()
}

pub fn workflow_workspace(app: &Forseti) -> Element<'_, Message> {
    column![
        design_header(app),
        row![canvas_panel(app), design_right_panel(app)]
            .spacing(style::PANEL_GAP)
            .width(Length::Fill)
            .height(Length::Fill),
    ]
    .spacing(style::PANEL_GAP)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn design_right_panel(app: &Forseti) -> Element<'_, Message> {
    let tab = app.active_tab();
    let input_count = tab
        .workflow
        .nodes
        .values()
        .filter(|node| {
            matches!(
                node.kind,
                crate::model::NodeKind::Chat { .. }
                    | crate::model::NodeKind::Image { .. }
                    | crate::model::NodeKind::Scope { .. }
                    | crate::model::NodeKind::Media { .. }
            )
        })
        .count();
    let output_count = tab
        .workflow
        .nodes
        .values()
        .filter(|node| {
            matches!(
                node.kind,
                crate::model::NodeKind::TextOutput
                    | crate::model::NodeKind::CodeOutput { .. }
                    | crate::model::NodeKind::ImageOutput
                    | crate::model::NodeKind::MediaOutput
                    | crate::model::NodeKind::RestOutput(_)
                    | crate::model::NodeKind::End(_)
            )
        })
        .count();
    let tabs = row![
        style::compact_pill(
            "Configure",
            if tab.design_panel == DesignPanel::Configure {
                style::selected_tab
            } else {
                style::ghost_button
            },
            Some(Message::SelectDesignPanel(DesignPanel::Configure)),
        ),
        style::compact_pill(
            "Inputs (".to_owned() + &input_count.to_string() + ")",
            if tab.design_panel == DesignPanel::Inputs {
                style::selected_tab
            } else {
                style::ghost_button
            },
            Some(Message::SelectDesignPanel(DesignPanel::Inputs)),
        ),
        style::compact_pill(
            "Results (".to_owned() + &output_count.to_string() + ")",
            if tab.design_panel == DesignPanel::Results {
                style::selected_tab
            } else {
                style::ghost_button
            },
            Some(Message::SelectDesignPanel(DesignPanel::Results)),
        ),
    ]
    .spacing(style::SPACE_XS)
    .padding(style::SPACE_SM)
    .width(Length::Fill);

    let content: Element<'_, Message> = match tab.design_panel {
        DesignPanel::Configure => inspector::view(app),
        DesignPanel::Inputs => input::view(app),
        DesignPanel::Results => output::view(app),
    };
    column![tabs, content]
        .width(Length::Fixed(style::INSPECTOR_WIDTH))
        .height(Length::Fill)
        .into()
}

fn design_header(app: &Forseti) -> Element<'_, Message> {
    let active = app.run_active();
    let saving = app.active_tab().workflow_save_in_flight;
    let tab = app.active_tab();
    let mut subtitle = row![].spacing(style::SPACE_XS).align_y(Alignment::Center);
    if tab.dirty {
        subtitle = subtitle.push(style::dot(style::WARNING, 6.0)).push(
            text("Unsaved")
                .size(style::TEXT_OVERLINE)
                .color(style::TEXT_DIM),
        );
    }
    let path_caption = tab
        .current_path
        .as_deref()
        .and_then(std::path::Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Not saved yet".to_owned());
    subtitle = subtitle.push(
        text(path_caption)
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_DIM),
    );
    let identity = column![
        style::field("Workflow name", &tab.workflow.name)
            .on_input(Message::RenameWorkflow)
            .width(Length::Fixed(210.0)),
        subtitle,
    ]
    .spacing(2);

    let can_save = !active && !saving;
    let save_label = if saving { "Saving…" } else { "Save" };
    let run_action: Element<'_, Message> = if active {
        style::pill("Cancel", style::danger_button, Some(Message::CancelRun))
    } else {
        style::pill("Run", style::primary_button, Some(Message::StartRun))
    };

    container(
        row![
            identity,
            space().width(Length::Fill),
            style::pill("Open", style::ghost_button, Some(Message::OpenWorkflow)),
            style::pill(
                save_label,
                style::secondary_button,
                can_save.then_some(Message::SaveWorkflow)
            ),
            style::pill(
                "Save As",
                style::secondary_button,
                can_save.then_some(Message::SaveWorkflowAs)
            ),
            style::pill(
                "Settings",
                style::secondary_button,
                Some(Message::OpenSettings(crate::app::SettingsSection::Policy)),
            ),
            style::status_badge(
                tab.run_status.label(),
                style::app_status_color(tab.run_status)
            ),
            run_action,
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .height(Length::Fixed(style::TOOLBAR_HEIGHT))
    .width(Length::Fill)
    .align_y(Alignment::Center)
    .into()
}

fn canvas_panel(app: &Forseti) -> Element<'_, Message> {
    let header = container(
        row![
            text("Canvas")
                .size(style::TEXT_BODY)
                .font(style::semibold())
                .color(style::TEXT_MUTED),
            text(format!(
                "{} nodes · {} sections",
                app.active_tab().workflow.nodes.len(),
                app.active_tab().workflow.sections.len()
            ))
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_DIM),
            space().width(Length::Fill),
            style::pill(
                "Section",
                style::secondary_button,
                Some(Message::AddSection)
            ),
            style::with_tooltip(
                style::pill("−", style::secondary_button, Some(Message::CanvasZoomOut)),
                "Zoom out",
            ),
            style::with_tooltip(
                style::pill("+", style::secondary_button, Some(Message::CanvasZoomIn)),
                "Zoom in",
            ),
            style::with_tooltip(
                style::pill("Fit", style::secondary_button, Some(Message::CanvasFit)),
                "Fit workflow to canvas",
            ),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
    )
    .height(Length::Fixed(style::CANVAS_HEADER_HEIGHT))
    .padding([0.0, style::SPACE_MD])
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let divider = container(space())
        .height(Length::Fixed(1.0))
        .width(Length::Fill)
        .style(|_theme| iced::widget::container::Style {
            background: Some(Background::Color(style::BORDER)),
            ..iced::widget::container::Style::default()
        });

    let graph = iced::widget::canvas(canvas::CanvasProgram::new(app))
        .width(Length::Fill)
        .height(Length::Fill);
    let canvas_area: Element<'_, Message> = if app.active_tab().workflow.nodes.is_empty() {
        stack![
            graph,
            container(
                container(style::actionable_empty_state(
                    "Build your first workflow",
                    "Start with a guided agent, or add blocks and connect their ports.",
                    vec![
                        style::pill(
                            "Use agent starter",
                            style::primary_button,
                            Some(Message::CreateAgentStarter)
                        ),
                        style::pill(
                            "Browse blocks",
                            style::secondary_button,
                            Some(Message::OpenLibraryCategory(None))
                        ),
                    ],
                ))
                .width(Length::Fixed(400.0)),
            )
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .padding(style::SPACE_XL)
            .width(Length::Fill)
            .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        graph.into()
    };

    let footer = container(
        text("Drag to pan · Scroll to zoom · Drag ports to connect · Delete removes the selection")
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_DIM),
    )
    .padding([style::SPACE_XS, style::SPACE_MD])
    .width(Length::Fill);

    container(
        column![header, divider, canvas_area, footer]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(style::panel_style)
    .into()
}

fn error_summary(app: &Forseti) -> Element<'static, Message> {
    let mut content = column![].spacing(style::SPACE_XS).width(Length::Fill);
    for error in &app.active_tab().errors {
        content = content.push(
            text(error.clone())
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT),
        );
    }
    let mut actions = row![space().width(Length::Fill)].spacing(style::SPACE_SM);
    if !app.active_tab().field_errors.is_empty() {
        actions = actions.push(style::compact_pill(
            "Review first issue",
            style::secondary_button,
            Some(Message::ReviewFirstIssue),
        ));
    }
    actions = actions.push(style::compact_pill(
        "Dismiss",
        style::ghost_button,
        Some(Message::DismissError),
    ));
    style::error_panel(
        column![
            scrollable(content)
                .direction(style::scrollable_direction())
                .style(style::scrollable_style)
                .height(Length::Fixed(96.0)),
            actions,
        ]
        .spacing(style::SPACE_SM),
    )
}

fn modal_panel<'a>(
    app: &Forseti,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut dialog = column![].spacing(style::SPACE_MD).width(Length::Shrink);
    if !app.active_tab().errors.is_empty() || !app.active_tab().field_errors.is_empty() {
        dialog = dialog.push(error_summary(app));
    }
    dialog = dialog.push(content.into());
    container(container(dialog.padding(style::SPACE_XL)).style(modal_panel_style))
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .padding(style::SPACE_XL)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(modal_backdrop_style)
        .into()
}

pub fn large_dialog<'a>(
    app: &Forseti,
    content: impl Into<Element<'a, Message>>,
    width: f32,
) -> Element<'a, Message> {
    let mut body = column![].spacing(style::SPACE_MD).width(Length::Fill);
    if !app.active_tab().errors.is_empty() || !app.active_tab().field_errors.is_empty() {
        body = body.push(error_summary(app));
    }
    body = body.push(content.into());
    container(
        container(
            scrollable(body.padding(style::SPACE_XL))
                .direction(style::scrollable_direction())
                .style(style::scrollable_style)
                .height(Length::Fill),
        )
        .width(Length::Fixed(width))
        .height(Length::Fill)
        .style(modal_panel_style),
    )
    .center_x(Length::Fill)
    .center_y(Length::Fill)
    .padding(style::SPACE_XL)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(modal_backdrop_style)
    .into()
}

fn settings_overlay(app: &Forseti) -> Element<'_, Message> {
    let section = app.settings_section;
    let tabs = row![
        style::tab_button(
            "Policy".to_owned(),
            if section == crate::app::SettingsSection::Policy {
                style::selected_tab
            } else {
                style::ghost_button
            },
            Some(Message::SelectSettingsSection(
                crate::app::SettingsSection::Policy
            )),
        ),
        style::tab_button(
            "Notifications".to_owned(),
            if section == crate::app::SettingsSection::Notifications {
                style::selected_tab
            } else {
                style::ghost_button
            },
            Some(Message::SelectSettingsSection(
                crate::app::SettingsSection::Notifications,
            )),
        ),
    ]
    .spacing(style::SPACE_SM);
    let content: Element<'_, Message> = match section {
        crate::app::SettingsSection::Policy => policy::view(app),
        crate::app::SettingsSection::Notifications => notifications::view(app),
    };
    let mut body = column![modal_title("Workflow settings"), tabs, content,]
        .spacing(style::SPACE_LG)
        .width(Length::Fill);
    if let Some(error) = &app.settings_error {
        body = body.push(style::error_callout(error, None));
    }
    let apply: Element<'static, Message> = match section {
        crate::app::SettingsSection::Policy => {
            style::pill("Apply", style::primary_button, Some(Message::ConfirmPolicy))
        }
        crate::app::SettingsSection::Notifications => style::pill(
            "Apply",
            style::primary_button,
            Some(Message::ConfirmNotifications),
        ),
    };
    body = body.push(modal_actions(vec![
        style::pill("Cancel", style::ghost_button, Some(Message::CloseSettings)),
        apply,
    ]));
    large_dialog(app, body, 880.0)
}

fn delete_selection_overlay(app: &Forseti) -> Element<'static, Message> {
    let Some(node) = app.selected_node_value() else {
        return modal_panel(
            app,
            column![
                modal_title("Delete block?"),
                modal_caption("The selected block is no longer available."),
                modal_actions(vec![style::pill(
                    "Close",
                    style::ghost_button,
                    Some(Message::CancelDeleteSelection),
                )]),
            ]
            .spacing(style::SPACE_LG)
            .width(Length::Fixed(460.0)),
        );
    };
    let title = node.title.clone();
    let connections = app.active_tab().workflow.incident_edges(node.id).len();
    let sessions = app
        .active_tab()
        .workflow
        .agent_sessions
        .iter()
        .filter(|config| config.agent_node == node.id)
        .count();
    modal_panel(
        app,
        column![
            modal_title(format!("Delete {title}?")),
            modal_caption(format!(
                "Deleting {title} will remove {connections} connections and {sessions} agent sessions. This cannot be undone."
            )),
            modal_actions(vec![
                style::pill("Cancel", style::ghost_button, Some(Message::CancelDeleteSelection)),
                style::pill("Delete", style::danger_button, Some(Message::ConfirmDeleteSelection)),
            ]),
        ]
        .spacing(style::SPACE_LG)
        .width(Length::Fixed(500.0)),
    )
}

fn new_workflow_overlay(app: &Forseti) -> Element<'_, Message> {
    modal_panel(
        app,
        column![
            modal_title("New workflow"),
            modal_caption("Choose a starting point. You can change every block later."),
            modal_title_card(
                "Blank workflow",
                "Start with an empty canvas and build block by block.",
                "Blank workflow",
                Message::CreateBlankWorkflow,
            ),
            modal_title_card(
                "Chat with an external agent",
                "Chat, an external assistant, and a Text Output connected for you.",
                "Chat with an external agent",
                Message::CreateAgentStarter,
            ),
            modal_title_card(
                "Orchestrator team",
                "Create a coordinator with external specialist workers.",
                "Orchestrator team",
                Message::NewOrchestrator,
            ),
            modal_actions(vec![style::pill(
                "Cancel",
                style::ghost_button,
                Some(Message::CloseNewWorkflow),
            )]),
        ]
        .spacing(style::SPACE_MD)
        .width(Length::Fixed(600.0)),
    )
}

fn modal_title_card(
    title: &'static str,
    body: &'static str,
    action_label: &'static str,
    message: Message,
) -> Element<'static, Message> {
    container(
        row![
            column![
                text(title)
                    .size(style::TEXT_BODY)
                    .font(style::semibold())
                    .color(style::TEXT),
                text(body)
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_MUTED),
            ]
            .spacing(style::SPACE_XS)
            .width(Length::Fill),
            style::pill(action_label, style::secondary_button, Some(message)),
        ]
        .spacing(style::SPACE_LG)
        .align_y(Alignment::Center),
    )
    .padding(style::SPACE_LG)
    .width(Length::Fill)
    .style(style::card_style)
    .into()
}

fn modal_title(title: impl Into<String>) -> Element<'static, Message> {
    text(title.into())
        .size(style::TEXT_TITLE)
        .font(style::semibold())
        .color(style::TEXT)
        .into()
}

fn modal_caption(caption: impl Into<String>) -> Element<'static, Message> {
    text(caption.into())
        .size(style::TEXT_SECONDARY)
        .color(style::TEXT_MUTED)
        .into()
}

fn modal_actions(actions: Vec<Element<'static, Message>>) -> Element<'static, Message> {
    let mut actions_row = row![space().width(Length::Fill)].spacing(style::SPACE_SM);
    for action in actions {
        actions_row = actions_row.push(action);
    }
    actions_row.align_y(Alignment::Center).into()
}

fn discard_overlay(app: &Forseti) -> Element<'_, Message> {
    modal_panel(
        app,
        column![
            modal_title("Discard unsaved changes?"),
            modal_caption("Save before replacing the current workflow, discard it, or cancel."),
            modal_actions(vec![
                style::pill("Cancel", style::ghost_button, Some(Message::CancelDiscard)),
                style::pill(
                    "Save",
                    style::primary_button,
                    Some(Message::ConfirmDiscardSave)
                ),
                style::pill(
                    "Discard",
                    style::danger_button,
                    Some(Message::ConfirmDiscard)
                ),
            ]),
        ]
        .spacing(style::SPACE_LG)
        .width(Length::Fixed(460.0)),
    )
}

fn save_template_overlay(app: &Forseti) -> Element<'_, Message> {
    let Some(form) = &app.save_template_form else {
        return space().into();
    };
    modal_panel(
        app,
        column![
            modal_title("Save node to library"),
            modal_caption("The template copies this node's configuration and node kind only."),
            iced::widget::text_input("Name", &form.name)
                .id(crate::app::save_template_name_id())
                .on_input(Message::SaveTemplateName)
                .padding(style::SPACE_SM)
                .style(style::field_style),
            text_input_field(
                "Description",
                &form.description,
                Message::SaveTemplateDescription
            ),
            modal_actions(vec![
                style::pill(
                    "Cancel",
                    style::ghost_button,
                    Some(Message::CancelSaveTemplate)
                ),
                style::pill(
                    "Save",
                    style::primary_button,
                    Some(Message::ConfirmSaveTemplate)
                ),
            ]),
        ]
        .spacing(style::SPACE_LG)
        .width(Length::Fixed(480.0)),
    )
}

fn delete_template_overlay(
    app: &Forseti,
    id: &crate::library::TemplateId,
) -> Element<'static, Message> {
    let _ = id;
    modal_panel(
        app,
        column![
            modal_title("Delete this template?"),
            modal_caption(format!(
                "{} and its favorite entry will be removed.",
                id.as_str()
            )),
            modal_actions(vec![
                style::pill(
                    "Cancel",
                    style::ghost_button,
                    Some(Message::LibraryDeleteCancel)
                ),
                style::pill(
                    "Delete",
                    style::danger_button,
                    Some(Message::LibraryDeleteConfirm)
                ),
            ]),
        ]
        .spacing(style::SPACE_LG)
        .width(Length::Fixed(440.0)),
    )
}

pub fn text_input_field<'a>(
    label: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    column![
        style::field_label(label),
        style::field("", value).on_input(on_input),
    ]
    .spacing(style::SPACE_XS + 2.0)
    .width(Length::Fill)
    .into()
}

pub fn field_error<'a>(message: Option<&'a str>) -> Element<'a, Message> {
    match message {
        Some(message) => style::inline_error(message),
        None => space().into(),
    }
}

pub fn image_frame(bytes: Vec<u8>, max_width: f32, max_height: f32) -> Element<'static, Message> {
    let Some((width, height)) = image::load_from_memory(&bytes)
        .ok()
        .map(|image| (image.width(), image.height()))
        .filter(|(width, height)| *width > 0 && *height > 0)
    else {
        return text("Preview unavailable for this image.")
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_DIM)
            .into();
    };
    let scale = (max_width / width as f32)
        .min(max_height / height as f32)
        .min(1.0);
    let width = (width as f32 * scale).max(1.0);
    let height = (height as f32 * scale).max(1.0);
    container(
        container(
            iced::widget::image(iced::widget::image::Handle::from_bytes(bytes))
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .content_fit(iced::ContentFit::Contain),
        )
        .padding(style::SPACE_MD)
        .style(style::card_style),
    )
    .into()
}

pub fn image_frame_centered(
    bytes: Vec<u8>,
    max_width: f32,
    max_height: f32,
) -> Element<'static, Message> {
    container(image_frame(bytes, max_width, max_height))
        .width(Length::Fill)
        .center_x(Length::Fill)
        .into()
}

pub fn card<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(style::SPACE_LG)
        .width(Length::Fill)
        .style(card_style)
        .into()
}

pub fn app_background_style(theme: &Theme) -> iced::widget::container::Style {
    style::app_background_style(theme)
}

pub fn card_style(theme: &Theme) -> iced::widget::container::Style {
    style::card_style(theme)
}

pub fn modal_panel_style(theme: &Theme) -> iced::widget::container::Style {
    style::modal_panel_style(theme)
}

pub fn modal_backdrop_style(theme: &Theme) -> iced::widget::container::Style {
    style::modal_backdrop_style(theme)
}
