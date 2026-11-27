use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text},
};

use crate::{
    app::{AgentField, Forseti, Message, PathField, PredicateKind, ScopeLimit, ToolField},
    model::{LogicOperation, NodeKind, Predicate},
    run::NodeStatus,
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let Some(node) = app.selected_node_value() else {
        return container(
            container(style::empty_state(
                "Select a node",
                "Choose a node on the canvas to configure it.",
            ))
            .padding(style::SPACE_LG)
            .center_y(Length::Fill)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fixed(style::INSPECTOR_WIDTH))
        .height(Length::Fill)
        .style(style::panel_style)
        .into();
    };
    let id = node.id;
    let active = app.run_active();

    let mut header = column![
        style::section_title("Inspector"),
        row![
            style::kind_badge(node.kind.template_category()),
            space().width(Length::Fill),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
        input_row("Node title", &node.title, !active, move |value| {
            Message::SetNodeTitle(id, value)
        }),
    ]
    .spacing(style::SPACE_MD)
    .width(Length::Fill);
    if active {
        header = header.push(style::warning_callout(
            "Run in progress",
            "Editing is locked while a run is active.",
        ));
    }

    let mut configuration = column![].spacing(style::SPACE_MD).width(Length::Fill);
    match &node.kind {
        NodeKind::Chat { text: chat } => {
            configuration = configuration.push(
                text("Chat text is edited in the Input panel.")
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_DIM),
            );
            configuration = configuration.push(
                container(
                    text(chat.clone())
                        .size(style::TEXT_BODY)
                        .color(style::TEXT_MUTED)
                        .width(Length::Fill),
                )
                .padding(style::SPACE_MD)
                .width(Length::Fill)
                .style(style::card_style),
            );
        }
        NodeKind::Image { path } => {
            configuration = configuration.push(path_row(
                "Image path",
                path.to_str().unwrap_or(""),
                id,
                PathField::Image,
                crate::app::BrowseKind::Image,
                active,
            ));
        }
        NodeKind::Media { path } => {
            configuration = configuration.push(path_row(
                "Media path",
                path.to_str().unwrap_or(""),
                id,
                PathField::Media,
                crate::app::BrowseKind::Media,
                active,
            ));
        }
        NodeKind::Scope { root, .. } => {
            configuration = configuration.push(path_row(
                "Scope root",
                root.to_str().unwrap_or(""),
                id,
                PathField::ScopeRoot,
                crate::app::BrowseKind::ScopeFile,
                active,
            ));
            configuration = configuration.push(
                button(text("Browse folder").size(style::TEXT_BODY))
                    .padding(style::BUTTON_PADDING)
                    .style(style::ghost_button)
                    .on_press_maybe((!active).then_some(Message::BrowseNodePath(
                        id,
                        crate::app::BrowseKind::ScopeDirectory,
                    ))),
            );
            let file_limit = app.draft_ref(id, "max_file_bytes").unwrap_or("");
            configuration = configuration.push(input_row(
                "Max file bytes",
                file_limit,
                !active,
                move |value| Message::SetScopeLimit(id, ScopeLimit::MaxFileBytes, value),
            ));
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "max_file_bytes"),
            ));
            let total_limit = app.draft_ref(id, "max_total_bytes").unwrap_or("");
            configuration = configuration.push(input_row(
                "Max total bytes",
                total_limit,
                !active,
                move |value| Message::SetScopeLimit(id, ScopeLimit::MaxTotalBytes, value),
            ));
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "max_total_bytes"),
            ));
        }
        NodeKind::Agent(agent) => {
            configuration = configuration.push(
                row![
                    style::field_label("Agent mode"),
                    choice_pill(
                        "Embedded",
                        agent.mode == crate::model::AgentMode::Embedded,
                        (!active).then_some(Message::SetAgentMode(
                            id,
                            crate::model::AgentMode::Embedded
                        )),
                    ),
                    choice_pill(
                        "External MCP",
                        agent.mode == crate::model::AgentMode::External,
                        (!active).then_some(Message::SetAgentMode(
                            id,
                            crate::model::AgentMode::External
                        )),
                    ),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            );
            configuration = configuration.push(input_row(
                "Agent ID",
                &agent.agent_id,
                !active && agent.mode == crate::model::AgentMode::External,
                move |value| Message::SetAgentId(id, value),
            ));
            if agent.mode == crate::model::AgentMode::External {
                configuration = configuration.push(
                    row![
                        style::field_label("Start"),
                        choice_pill(
                            "Immediate",
                            agent.start == crate::model::StartPolicy::Immediate,
                            (!active).then_some(Message::SetAgentStart(
                                id,
                                crate::model::StartPolicy::Immediate
                            )),
                        ),
                        choice_pill(
                            "Manual",
                            agent.start == crate::model::StartPolicy::Manual,
                            (!active).then_some(Message::SetAgentStart(
                                id,
                                crate::model::StartPolicy::Manual
                            )),
                        ),
                        choice_pill(
                            "Scheduled",
                            matches!(agent.start, crate::model::StartPolicy::ScheduledAt(_)),
                            (!active).then_some(Message::SetAgentStart(
                                id,
                                crate::model::StartPolicy::ScheduledAt(
                                    crate::task::now_ms() as i64 + 3_600_000
                                )
                            )),
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                );
                if matches!(agent.start, crate::model::StartPolicy::ScheduledAt(_)) {
                    let draft = app
                        .schedule_drafts
                        .get(&id)
                        .map(String::as_str)
                        .unwrap_or("");
                    configuration = configuration.push(input_row(
                        "UTC start (YYYY-MM-DD HH:MM)",
                        draft,
                        !active,
                        move |value| Message::SetAgentSchedule(id, value),
                    ));
                    configuration =
                        configuration.push(crate::ui::field_error(app.field_error(id, "schedule")));
                }
                configuration = configuration.push(
                    row![
                        style::field_label("Reviews"),
                        choice_pill(
                            "Plan",
                            agent.reviews.plan == crate::model::ReviewMode::Required,
                            (!active).then_some(Message::SetAgentPlanReview(
                                id,
                                if agent.reviews.plan == crate::model::ReviewMode::Required {
                                    crate::model::ReviewMode::Off
                                } else {
                                    crate::model::ReviewMode::Required
                                }
                            )),
                        ),
                        choice_pill(
                            "Diff",
                            agent.reviews.diff == crate::model::ReviewMode::Required,
                            (!active).then_some(Message::SetAgentDiffReview(
                                id,
                                if agent.reviews.diff == crate::model::ReviewMode::Required {
                                    crate::model::ReviewMode::Off
                                } else {
                                    crate::model::ReviewMode::Required
                                }
                            )),
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                );
            }
            configuration = configuration.push(input_row(
                "Base URL",
                &agent.base_url,
                !active,
                move |value| Message::SetAgentField(id, AgentField::BaseUrl, value),
            ));
            configuration = configuration.push(input_row(
                "API-key environment name",
                &agent.api_key_env,
                !active,
                move |value| Message::SetAgentField(id, AgentField::ApiKeyEnv, value),
            ));
            configuration = configuration.push(input_row(
                "Efficient model",
                &agent.efficient_model,
                !active,
                move |value| Message::SetAgentField(id, AgentField::EfficientModel, value),
            ));
            configuration = configuration.push(input_row(
                "Capable model",
                &agent.capable_model,
                !active,
                move |value| Message::SetAgentField(id, AgentField::CapableModel, value),
            ));
            configuration = configuration.push(input_row(
                "System prompt",
                &agent.system_prompt,
                !active,
                move |value| Message::SetAgentField(id, AgentField::SystemPrompt, value),
            ));
            configuration = configuration.push(
                text("Switchyard Auto — efficient first")
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_DIM),
            );
        }
        NodeKind::AgentGroup(group) => {
            configuration = configuration.push(
                text(format!(
                    "{} members · {} · {}",
                    group.members.len(),
                    match group.flow {
                        crate::model::GroupFlow::Sequential => "sequential",
                        crate::model::GroupFlow::Parallel => "parallel",
                    },
                    match group.start {
                        crate::model::StartPolicy::Immediate => "immediate",
                        crate::model::StartPolicy::Manual => "manual",
                        crate::model::StartPolicy::ScheduledAt(_) => "scheduled",
                    }
                ))
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_MUTED),
            );
            configuration = configuration.push(
                row![
                    style::field_label("Flow"),
                    choice_pill(
                        "Sequential",
                        group.flow == crate::model::GroupFlow::Sequential,
                        (!active).then_some(Message::SetGroupFlow(
                            id,
                            crate::model::GroupFlow::Sequential
                        )),
                    ),
                    choice_pill(
                        "Parallel",
                        group.flow == crate::model::GroupFlow::Parallel,
                        (!active).then_some(Message::SetGroupFlow(
                            id,
                            crate::model::GroupFlow::Parallel
                        )),
                    ),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            );
            configuration = configuration.push(
                row![
                    style::field_label("Start"),
                    choice_pill(
                        "Immediate",
                        group.start == crate::model::StartPolicy::Immediate,
                        (!active).then_some(Message::SetGroupStart(
                            id,
                            crate::model::StartPolicy::Immediate
                        )),
                    ),
                    choice_pill(
                        "Manual",
                        group.start == crate::model::StartPolicy::Manual,
                        (!active).then_some(Message::SetGroupStart(
                            id,
                            crate::model::StartPolicy::Manual
                        )),
                    ),
                    choice_pill(
                        "Scheduled",
                        matches!(group.start, crate::model::StartPolicy::ScheduledAt(_)),
                        (!active).then_some(Message::SetGroupStart(
                            id,
                            crate::model::StartPolicy::ScheduledAt(
                                crate::task::now_ms() as i64 + 3_600_000
                            )
                        )),
                    ),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            );
            if matches!(group.start, crate::model::StartPolicy::ScheduledAt(_)) {
                let draft = app
                    .schedule_drafts
                    .get(&id)
                    .map(String::as_str)
                    .unwrap_or("");
                configuration = configuration.push(input_row(
                    "UTC start (YYYY-MM-DD HH:MM)",
                    draft,
                    !active,
                    move |value| Message::SetGroupSchedule(id, value),
                ));
                configuration =
                    configuration.push(crate::ui::field_error(app.field_error(id, "schedule")));
            }
            configuration = configuration.push(
                row![
                    style::field_label("Reviews"),
                    choice_pill(
                        "Plan",
                        group.reviews.plan == crate::model::ReviewMode::Required,
                        (!active).then_some(Message::SetGroupPlanReview(
                            id,
                            if group.reviews.plan == crate::model::ReviewMode::Required {
                                crate::model::ReviewMode::Off
                            } else {
                                crate::model::ReviewMode::Required
                            }
                        )),
                    ),
                    choice_pill(
                        "Diff",
                        group.reviews.diff == crate::model::ReviewMode::Required,
                        (!active).then_some(Message::SetGroupDiffReview(
                            id,
                            if group.reviews.diff == crate::model::ReviewMode::Required {
                                crate::model::ReviewMode::Off
                            } else {
                                crate::model::ReviewMode::Required
                            }
                        )),
                    ),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            );
            for (index, member) in group.members.iter().enumerate() {
                configuration = configuration.push(
                    container(
                        column![
                            row![
                                text(format!("Member {}", index + 1))
                                    .size(style::TEXT_BODY)
                                    .color(style::TEXT),
                                space().width(Length::Fill),
                                button(text("Remove").size(style::TEXT_OVERLINE))
                                    .padding(style::SPACE_XS)
                                    .style(style::danger_button)
                                    .on_press_maybe(
                                        (!active).then_some(Message::RemoveGroupMember(id, index))
                                    ),
                            ]
                            .align_y(Alignment::Center),
                            input_row("Agent ID", &member.agent_id, !active, move |value| {
                                Message::SetGroupMemberAgent(id, index, value)
                            }),
                            input_row(
                                "Instructions",
                                &member.instructions,
                                !active,
                                move |value| {
                                    Message::SetGroupMemberInstructions(id, index, value)
                                }
                            ),
                        ]
                        .spacing(style::SPACE_SM),
                    )
                    .padding(style::SPACE_SM)
                    .width(Length::Fill)
                    .style(style::card_style),
                );
            }
            configuration = configuration.push(
                button(text("Add member").size(style::TEXT_BODY))
                    .padding(style::BUTTON_PADDING)
                    .style(style::secondary_button)
                    .on_press_maybe((!active).then_some(Message::AddGroupMember(id))),
            );
        }
        NodeKind::Tool(tool) => {
            let tool_name = app.draft_ref(id, "name").unwrap_or(&tool.name);
            configuration = configuration.push(input_row(
                "Model-visible name",
                tool_name,
                !active,
                move |value| Message::SetToolField(id, ToolField::Name, value),
            ));
            configuration = configuration.push(crate::ui::field_error(app.field_error(id, "name")));
            configuration = configuration.push(input_row(
                "Description",
                &tool.description,
                !active,
                move |value| Message::SetToolField(id, ToolField::Description, value),
            ));
            let schema = app.draft_ref(id, "schema").unwrap_or("");
            configuration = configuration.push(code_row(
                "JSON parameter schema",
                schema,
                !active,
                move |value| Message::SetToolField(id, ToolField::Schema, value),
            ));
            configuration =
                configuration.push(crate::ui::field_error(app.field_error(id, "schema")));
            configuration = configuration.push(input_row(
                "Executable program",
                &tool.program,
                !active,
                move |value| Message::SetToolField(id, ToolField::Program, value),
            ));

            configuration = configuration.push(style::section_title("fixed arguments"));
            for (index, argument) in tool.args.iter().enumerate() {
                configuration = configuration.push(
                    container(
                        row![
                            if active {
                                style::field("Fixed argument", argument).width(Length::Fill)
                            } else {
                                style::field("Fixed argument", argument)
                                    .width(Length::Fill)
                                    .on_input(move |value| Message::SetToolArg(id, index, value))
                            },
                            button(text("Remove").size(style::TEXT_SECONDARY))
                                .padding([style::SPACE_XS, style::SPACE_MD])
                                .style(style::ghost_button)
                                .on_press_maybe(
                                    (!active).then_some(Message::RemoveToolArg(id, index))
                                ),
                        ]
                        .spacing(style::SPACE_SM)
                        .align_y(Alignment::Center),
                    )
                    .padding(style::SPACE_MD)
                    .width(Length::Fill)
                    .style(style::card_style),
                );
            }
            configuration = configuration.push(
                button(text("Add fixed argument").size(style::TEXT_BODY))
                    .padding(style::BUTTON_PADDING)
                    .style(style::secondary_button)
                    .on_press_maybe((!active).then_some(Message::AddToolArg(id))),
            );

            let working_dir = tool
                .working_dir
                .as_deref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Run working directory".into());
            configuration = configuration.push(
                row![
                    text(working_dir)
                        .size(style::TEXT_SECONDARY)
                        .font(style::monospace())
                        .color(style::TEXT_MUTED)
                        .width(Length::Fill),
                    button(text("Browse").size(style::TEXT_BODY))
                        .padding(style::BUTTON_PADDING)
                        .style(style::ghost_button)
                        .on_press_maybe((!active).then_some(Message::BrowseNodePath(
                            id,
                            crate::app::BrowseKind::WorkingDirectory
                        ))),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            );

            let timeout = app.draft_ref(id, "timeout").unwrap_or("");
            configuration = configuration.push(input_row(
                "Timeout seconds",
                timeout,
                !active,
                move |value| Message::SetToolField(id, ToolField::Timeout, value),
            ));
            configuration =
                configuration.push(crate::ui::field_error(app.field_error(id, "timeout")));
            configuration = configuration.push(style::warning_callout(
                "Local execution",
                "Brokered calls run with the executing Forseti process's permissions. Built-in agent tools and direct process/network access are not contained.",
            ));
        }
        NodeKind::Logic { operation } => {
            configuration = configuration.push(
                text(format!("Current: {:?}", operation))
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_MUTED),
            );
            let mut buttons = row![].spacing(style::SPACE_SM);
            for (label, value) in [
                ("And", LogicOperation::And),
                ("Or", LogicOperation::Or),
                ("Xor", LogicOperation::Xor),
                ("Not", LogicOperation::Not),
            ] {
                let selected = *operation == value;
                buttons = buttons.push(choice_pill(
                    label,
                    selected,
                    (!active).then_some(Message::SetLogicOperation(id, value)),
                ));
            }
            configuration = configuration.push(buttons);
        }
        NodeKind::Conditional { predicate } => {
            let current = PredicateKind::from_predicate(predicate);
            let mut buttons = row![].spacing(style::SPACE_SM);
            for kind in [
                PredicateKind::Contains,
                PredicateKind::Equals,
                PredicateKind::Matches,
                PredicateKind::IsEmpty,
                PredicateKind::IsTrue,
            ] {
                buttons = buttons.push(choice_pill(
                    kind.label(),
                    kind == current,
                    (!active).then_some(Message::SetPredicateKind(id, kind)),
                ));
            }
            configuration = configuration.push(buttons);
            if let Predicate::Contains(pattern)
            | Predicate::Equals(pattern)
            | Predicate::Matches(pattern) = predicate
            {
                configuration =
                    configuration.push(input_row("Pattern", pattern, !active, move |value| {
                        Message::SetConditionalPattern(id, value)
                    }));
            }
        }
        NodeKind::HumanGate { instructions } => {
            configuration = configuration.push(input_row(
                "Instructions",
                instructions,
                !active,
                move |value| Message::SetGateInstructions(id, value),
            ));
        }
        NodeKind::CodeOutput { language } => {
            configuration =
                configuration.push(input_row("Language", language, !active, move |value| {
                    Message::SetCodeLanguage(id, value)
                }));
        }
        NodeKind::TextOutput | NodeKind::ImageOutput | NodeKind::MediaOutput => {}
        NodeKind::AgentInput | NodeKind::AgentOutput => {}
        NodeKind::WorkflowTool(definition) => {
            let tool_name = app.draft_ref(id, "name").unwrap_or(&definition.name);
            configuration = configuration.push(input_row(
                "Model-visible name",
                tool_name,
                !active,
                move |value| Message::SetToolField(id, ToolField::Name, value),
            ));
            configuration = configuration.push(crate::ui::field_error(app.field_error(id, "name")));
            configuration = configuration.push(input_row(
                "Description",
                &definition.description,
                !active,
                move |value| Message::SetToolField(id, ToolField::Description, value),
            ));
            configuration = configuration.push(path_row(
                "Workflow file",
                definition.path.to_str().unwrap_or(""),
                id,
                PathField::Workflow,
                crate::app::BrowseKind::Workflow,
                active,
            ));
            configuration = configuration.push(
                text("Argument schema: { \"input\": string }")
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_MUTED),
            );
        }
    }

    configuration = configuration.push(
        button(text("Save to library").size(style::TEXT_BODY))
            .width(Length::Fill)
            .padding(style::BUTTON_PADDING)
            .style(style::secondary_button)
            .on_press_maybe(
                (!active && !app.library_read_only).then_some(Message::OpenSaveTemplate),
            ),
    );

    let mut body = column![header, section("configuration", configuration)]
        .spacing(style::SPACE_LG)
        .width(Length::Fill);

    let mut connections = column![].spacing(style::SPACE_SM).width(Length::Fill);
    let incident = app.workflow.incident_edges(id);
    if incident.is_empty() {
        connections = connections.push(
            text("No connections yet")
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_DIM),
        );
    }
    for (edge, direction) in incident {
        let other = if edge.from == id {
            app.workflow.node_title(edge.to).unwrap_or("?")
        } else {
            app.workflow.node_title(edge.from).unwrap_or("?")
        };
        connections = connections.push(
            container(
                row![
                    text(direction)
                        .size(style::TEXT_OVERLINE)
                        .font(style::semibold())
                        .color(style::TEXT_DIM),
                    text(other.to_owned())
                        .size(style::TEXT_SECONDARY)
                        .color(style::TEXT)
                        .width(Length::Fill),
                    button(text("Remove").size(style::TEXT_SECONDARY))
                        .padding([style::SPACE_XS, style::SPACE_MD])
                        .style(style::ghost_button)
                        .on_press_maybe((!active).then_some(Message::DisconnectEdge(edge))),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            )
            .padding([style::SPACE_SM, style::SPACE_MD])
            .width(Length::Fill)
            .style(style::card_style),
        );
    }
    body = body.push(section("connections", connections));

    if let Some(run) = app.node_run(id) {
        let color = style::node_status_color(run.status);
        let mut latest = column![
            row![
                style::status_badge(status_label(run.status), color),
                space().width(Length::Fill),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(style::SPACE_MD)
        .width(Length::Fill);

        for diagnostic in &run.diagnostics {
            latest = latest.push(diagnostic_line(diagnostic, run.status));
        }
        for model in &run.selected_models {
            latest = latest.push(
                row![
                    text("Model")
                        .size(style::TEXT_OVERLINE)
                        .color(style::TEXT_DIM)
                        .width(Length::Fixed(52.0)),
                    text(model.clone())
                        .size(style::TEXT_MONO)
                        .font(style::monospace())
                        .color(style::TEXT_MUTED)
                        .width(Length::Fill),
                ]
                .spacing(style::SPACE_SM),
            );
        }
        for call in &run.tool_calls {
            let badge = if call.is_error {
                style::status_badge("Error", style::ERROR)
            } else {
                style::status_badge("OK", style::SUCCESS)
            };
            let mut call_column = column![
                row![
                    text(call.name.clone())
                        .size(style::TEXT_SECONDARY)
                        .font(style::monospace())
                        .color(style::TEXT)
                        .width(Length::Fill),
                    badge,
                    text(format!("{:.1}s", call.duration.as_secs_f64()))
                        .size(style::TEXT_OVERLINE)
                        .font(style::monospace())
                        .color(style::TEXT_DIM),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center)
            ]
            .spacing(style::SPACE_XS);
            if !call.diagnostic.is_empty() {
                call_column = call_column.push(
                    text(call.diagnostic.clone())
                        .size(style::TEXT_MONO)
                        .font(style::monospace())
                        .color(style::TEXT_MUTED)
                        .width(Length::Fill),
                );
            }
            latest = latest.push(
                container(call_column)
                    .padding([style::SPACE_SM, style::SPACE_MD])
                    .width(Length::Fill)
                    .style(style::card_style),
            );
        }
        body = body.push(section("latest run", latest));
    }

    container(
        scrollable(body.padding(style::SPACE_LG))
            .direction(style::scrollable_direction())
            .style(style::scrollable_style),
    )
    .width(Length::Fixed(style::INSPECTOR_WIDTH))
    .height(Length::Fill)
    .style(style::panel_style)
    .into()
}

fn section<'a>(title: &str, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![style::section_title(title), content.into()]
        .spacing(style::SPACE_MD)
        .width(Length::Fill)
        .into()
}

fn choice_pill(
    label: &'static str,
    selected: bool,
    on_press: Option<Message>,
) -> Element<'static, Message> {
    button(text(label).size(style::TEXT_SECONDARY))
        .padding([style::SPACE_XS, style::SPACE_MD])
        .style(if selected {
            style::selected_tab
        } else {
            style::ghost_button
        })
        .on_press_maybe(on_press)
        .into()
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

fn diagnostic_line<'a>(diagnostic: &'a str, status: NodeStatus) -> Element<'a, Message> {
    match status {
        NodeStatus::Failed => style::error_callout(diagnostic, None),
        _ => container(
            text(diagnostic.to_owned())
                .size(style::TEXT_MONO)
                .font(style::monospace())
                .color(style::TEXT_MUTED)
                .width(Length::Fill),
        )
        .padding(style::SPACE_MD)
        .width(Length::Fill)
        .style(style::card_style)
        .into(),
    }
}

fn input_row<'a>(
    label: &'a str,
    value: &'a str,
    enabled: bool,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    let input = style::field("", value).width(Length::Fill);
    let input = if enabled {
        input.on_input(on_input)
    } else {
        input
    };
    column![style::field_label(label), input]
        .spacing(style::SPACE_XS + 2.0)
        .width(Length::Fill)
        .into()
}

fn code_row<'a>(
    label: &'a str,
    value: &'a str,
    enabled: bool,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    let input = style::mono_field("", value).width(Length::Fill);
    let input = if enabled {
        input.on_input(on_input)
    } else {
        input
    };
    column![style::field_label(label), input]
        .spacing(style::SPACE_XS + 2.0)
        .width(Length::Fill)
        .into()
}

fn path_row<'a>(
    label: &'a str,
    value: &'a str,
    id: crate::model::NodeId,
    field: PathField,
    browse: crate::app::BrowseKind,
    active: bool,
) -> Element<'a, Message> {
    let input = style::field("", value).width(Length::Fill);
    let input = if active {
        input
    } else {
        input.on_input(move |value| Message::SetNodePathString(id, field, value))
    };
    column![
        style::field_label(label),
        row![
            input,
            button(text("Browse").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::ghost_button)
                .on_press_maybe((!active).then_some(Message::BrowseNodePath(id, browse))),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
    ]
    .spacing(style::SPACE_XS + 2.0)
    .width(Length::Fill)
    .into()
}
