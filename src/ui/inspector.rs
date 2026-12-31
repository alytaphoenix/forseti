use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text},
};

use crate::{
    app::{
        AgentField, ContractSectionKind, DecisionOptionField, FilePredicateKind, Forseti,
        GateParameterField, HttpHeaderField, Message, ModelTargetField, ModelTargetMode, PathField,
        PredicateKind, ScopeLimit, StageField, ToolField,
    },
    model::{
        AgentDefinition, DecisionMode, DecisionProvider, EndTarget, FilePredicate, GitAction, GithubPrAction,
        HttpMethod, JiraAction, LogicOperation, MAX_DECISION_OPTIONS, ModelTargetTier,
        ModelTargetTransport, NodeId, NodeKind, Predicate, ReviewMode, ReviewRequirements, ReviewerKind,
        SectionId, SectionStatus, StartInput, StartInputKind, StartSource,
    },
    run::NodeStatus,
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    if let Some(edge) = app.active_tab().selected_edge {
        let source = app
            .active_tab()
            .workflow
            .node_title(edge.from)
            .unwrap_or("Missing source")
            .to_owned();
        let target = app
            .active_tab()
            .workflow
            .node_title(edge.to)
            .unwrap_or("Missing target")
            .to_owned();
        return scrollable(
            column![
                style::section_title("Connection"),
                card_edge_summary(source, target),
                style::pill(
                    "Disconnect",
                    style::danger_button,
                    (!app.run_active()).then_some(Message::DisconnectEdge(edge)),
                ),
            ]
            .spacing(style::SPACE_MD),
        )
        .height(Length::Fill)
        .width(Length::Fill)
        .into();
    }
    if app.selected_node_value().is_none() {
        if let Some(id) = app.active_tab().selected_section {
            return section_view(app, id);
        }
    }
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
        .width(Length::Fill)
        .height(Length::Fill)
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
        NodeKind::WebhookTrigger(definition) => {
            configuration =
                configuration.push(input_row("Path", &definition.path, !active, move |value| {
                    Message::SetStageField(id, StageField::WebhookPath, value)
                }));
            configuration =
                configuration.push(crate::ui::field_error(app.field_error(id, "webhook_path")));
            configuration = configuration.push(input_row(
                "Token environment name",
                &definition.token_env,
                !active,
                move |value| Message::SetStageField(id, StageField::WebhookTokenEnv, value),
            ));
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "webhook_token_env"),
            ));
            configuration = configuration.push(hint(
                "Listens on 127.0.0.1:8787. Send an authenticated POST with a bearer token from the named environment variable; each request starts one durable run with the body as text.",
            ));
        }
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
                column![
                    style::field_label("Agent mode"),
                    row![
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
                        choice_pill(
                            "Orchestrator",
                            agent.mode == crate::model::AgentMode::Orchestrator,
                            (!active).then_some(Message::SetAgentMode(
                                id,
                                crate::model::AgentMode::Orchestrator
                            )),
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                ]
                .spacing(style::SPACE_XS),
            );
            let can_route = agent.mode == crate::model::AgentMode::Embedded && agent.acp.is_none();
            configuration = configuration.push(
                row![
                    style::field_label("Workflow route"),
                    choice_pill(
                        "Off",
                        !(agent.route.enabled && can_route),
                        (!active).then_some(Message::SetAgentRouteEnabled(id, false)),
                    ),
                    choice_pill(
                        "Enforced",
                        agent.route.enabled && can_route,
                        (!active && can_route).then_some(Message::SetAgentRouteEnabled(id, true)),
                    ),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            );
            if agent.route.enabled && can_route {
                configuration = configuration.push(hint(
                    "Routed graphs require embedded agents and data input/output edges.",
                ));
                configuration = configuration.push(
                    row![
                        style::field_label("Route policy"),
                        choice_pill(
                            "Efficient first",
                            agent.route.strategy == crate::model::RouteStrategy::EfficientFirst,
                            (!active).then_some(Message::SetAgentRouteStrategy(
                                id,
                                crate::model::RouteStrategy::EfficientFirst,
                            )),
                        ),
                        choice_pill(
                            "Efficient only",
                            agent.route.strategy == crate::model::RouteStrategy::EfficientOnly,
                            (!active).then_some(Message::SetAgentRouteStrategy(
                                id,
                                crate::model::RouteStrategy::EfficientOnly,
                            )),
                        ),
                        choice_pill(
                            "Capable only",
                            agent.route.strategy == crate::model::RouteStrategy::CapableOnly,
                            (!active).then_some(Message::SetAgentRouteStrategy(
                                id,
                                crate::model::RouteStrategy::CapableOnly,
                            )),
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                );
            }
            configuration = configuration.push(input_row(
                "Agent ID",
                &agent.agent_id,
                !active
                    && matches!(
                        agent.mode,
                        crate::model::AgentMode::External | crate::model::AgentMode::Orchestrator
                    ),
                move |value| Message::SetAgentId(id, value),
            ));
            if matches!(
                agent.mode,
                crate::model::AgentMode::External | crate::model::AgentMode::Orchestrator
            ) {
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
                        .active_tab()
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
                if let Some(reviews) = app.active_tab().workflow.contract_reviews(id) {
                    configuration = configuration.push(review_policy(id, &reviews, active, true, false));
                } else {
                    configuration = configuration.push(review_policy(id, &agent.reviews, active, false, false));
                }
            }
            if agent.mode == crate::model::AgentMode::Embedded {
                configuration = configuration.push(
                    row![
                        style::field_label("Transport"),
                        choice_pill(
                            "HTTP model",
                            agent.acp.is_none(),
                            (!active).then_some(Message::SetAgentAcpEnabled(id, false)),
                        ),
                        choice_pill(
                            "ACP stdio",
                            agent.acp.is_some(),
                            (!active).then_some(Message::SetAgentAcpEnabled(id, true)),
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                );
            }
            if let Some(acp) = &agent.acp {
                let args_text = app
                    .active_tab()
                    .inspector_drafts
                    .get(&(id, "acp_args".to_owned()))
                    .cloned()
                    .unwrap_or_else(|| acp.args.join(" "));
                let timeout_text = app
                    .active_tab()
                    .inspector_drafts
                    .get(&(id, "acp_timeout".to_owned()))
                    .cloned()
                    .unwrap_or_else(|| acp.timeout_secs.to_string());
                configuration = configuration.push(input_row(
                    "ACP command",
                    &acp.command,
                    !active,
                    move |value| Message::SetAgentField(id, AgentField::AcpCommand, value),
                ));
                configuration = configuration.push(input_row(
                    "ACP arguments (space-separated)",
                    &args_text,
                    !active,
                    move |value| Message::SetAgentField(id, AgentField::AcpArgs, value),
                ));
                configuration = configuration.push(
                    row![
                        style::field_label("Tool permissions"),
                        choice_pill(
                            "Require approval",
                            !acp.auto_approve,
                            (!active).then_some(Message::SetAgentAcpAutoApprove(id, false)),
                        ),
                        choice_pill(
                            "Auto-approve",
                            acp.auto_approve,
                            (!active).then_some(Message::SetAgentAcpAutoApprove(id, true)),
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                );
                configuration = configuration.push(input_row(
                    "ACP timeout (seconds)",
                    &timeout_text,
                    !active,
                    move |value| Message::SetAgentField(id, AgentField::AcpTimeout, value),
                ));
                configuration = configuration.push(
                    row![
                        choice_pill(
                            "Apply Vali preset",
                            false,
                            (!active).then_some(Message::SetAgentAcpValiPreset(id)),
                        ),
                        choice_pill(
                            "Apply Vibe preset",
                            false,
                            (!active).then_some(Message::SetAgentAcpVibePreset(id)),
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                );
                configuration = configuration.push(hint(
                    "Runs turns through the ACP subprocess over stdio. Presets launch `vali acp --bot <slug>` or Vibe's `vibe-acp` (Vibe auth comes from `vibe` login or MISTRAL_API_KEY).",
                ));
            } else {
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
            }
            if agent.mode == crate::model::AgentMode::Embedded {
                configuration = configuration.push(hint(
                    "Tier targets override the Default HTTP model for Switchyard routing (or Efficient/Capable-only strategy). ACP targets run a subprocess per call and return text only.",
                ));
                for tier in [ModelTargetTier::Efficient, ModelTargetTier::Capable] {
                    configuration =
                        configuration.push(model_target_tier_card(app, id, agent, tier, active));
                }
            }
            configuration = configuration.push(input_row(
                "System prompt",
                &agent.system_prompt,
                !active,
                move |value| Message::SetAgentField(id, AgentField::SystemPrompt, value),
            ));
            configuration = configuration.push(style::section_title("skills"));
            for (index, skill) in agent.skills.iter().enumerate() {
                configuration = configuration.push(list_field(
                    "Skill file or directory",
                    skill.to_str().unwrap_or(""),
                    active,
                    move |value| Message::SetAgentSkill(id, index, value),
                    Message::RemoveAgentSkill(id, index),
                ));
            }
            configuration = configuration.push(add_row_button(
                "Add skill",
                Message::AddAgentSkill(id),
                active,
            ));
            configuration = configuration.push(hint(
                "A directory reads <dir>/SKILL.md. Skill text is inlined into the system prompt when a run starts; the saved workflow keeps the paths.",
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
                    .active_tab()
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
            if let Some(reviews) = app.active_tab().workflow.contract_reviews(id) {
                configuration = configuration.push(review_policy(id, &reviews, active, true, false));
            } else {
                configuration = configuration.push(review_policy(id, &group.reviews, active, false, false));
            }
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
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "description"),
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
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "program"),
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

            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "working_dir"),
            ));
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
        NodeKind::HumanGate {
            instructions,
            parameters,
        } => {
            configuration = configuration.push(input_row(
                "Instructions",
                instructions,
                !active,
                move |value| Message::SetGateInstructions(id, value),
            ));
            configuration =
                configuration.push(crate::ui::field_error(app.field_error(id, "parameters")));
            configuration = configuration.push(style::section_title("questions"));
            for (index, parameter) in parameters.iter().enumerate() {
                let name = style::field("Answer name", &parameter.name).width(Length::Fill);
                let name = if active {
                    name
                } else {
                    name.on_input(move |value| {
                        Message::SetGateParameter(id, index, GateParameterField::Name, value)
                    })
                };
                let prompt = style::field("Question shown at the gate", &parameter.prompt)
                    .width(Length::Fill);
                let prompt = if active {
                    prompt
                } else {
                    prompt.on_input(move |value| {
                        Message::SetGateParameter(id, index, GateParameterField::Prompt, value)
                    })
                };
                configuration = configuration.push(
                    container(
                        column![
                            row![
                                name,
                                button(text("Remove").size(style::TEXT_SECONDARY))
                                    .padding([style::SPACE_XS, style::SPACE_MD])
                                    .style(style::ghost_button)
                                    .on_press_maybe(
                                        (!active)
                                            .then_some(Message::RemoveGateParameter(id, index))
                                    ),
                            ]
                            .spacing(style::SPACE_SM)
                            .align_y(Alignment::Center),
                            prompt,
                            row![
                                style::field_label("Required"),
                                choice_pill(
                                    "Required",
                                    parameter.required,
                                    (!active).then_some(Message::SetGateParameterRequired(
                                        id,
                                        index,
                                        !parameter.required,
                                    )),
                                ),
                            ]
                            .spacing(style::SPACE_SM)
                            .align_y(Alignment::Center),
                        ]
                        .spacing(style::SPACE_XS + 2.0)
                        .width(Length::Fill),
                    )
                    .padding(style::SPACE_MD)
                    .width(Length::Fill)
                    .style(style::card_style),
                );
            }
            configuration = configuration.push(add_row_button(
                "Add question",
                Message::AddGateParameter(id),
                active,
            ));
            configuration = configuration.push(hint(
                "Answers leave the gate on the Response port as a JSON object. A required answer must be non-blank before the gate can be approved.",
            ));
        }
        NodeKind::Decision(definition) => {
            let mut mode_buttons = row![].spacing(style::SPACE_SM);
            for (label, mode) in [
                ("Rules", DecisionMode::Rules),
                ("Model", DecisionMode::Model),
                ("Logic", DecisionMode::Logic),
            ] {
                mode_buttons = mode_buttons.push(choice_pill(
                    label,
                    definition.mode == mode,
                    (!active).then_some(Message::SetDecisionMode(id, mode)),
                ));
            }
            configuration = configuration.push(mode_buttons);
            configuration =
                configuration.push(crate::ui::field_error(app.field_error(id, "decision_mode")));
            configuration = configuration.push(style::section_title("options"));
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "decision_options"),
            ));
            for (index, option) in definition.options.iter().enumerate() {
                let option_key = format!("decision_option_{index}_id");
                let remove = button(text("Remove").size(style::TEXT_SECONDARY))
                    .padding([style::SPACE_XS, style::SPACE_MD])
                    .style(style::ghost_button)
                    .on_press_maybe(
                        (!active && definition.options.len() > 2)
                            .then_some(Message::RemoveDecisionOption(id, index)),
                    );
                configuration = configuration.push(
                    container(
                        column![
                            row![
                                input_row("Option id", &option.id, !active, move |value| {
                                    Message::SetDecisionOption(
                                        id,
                                        index,
                                        DecisionOptionField::Id,
                                        value,
                                    )
                                },),
                                remove,
                            ]
                            .spacing(style::SPACE_SM)
                            .align_y(Alignment::Center),
                            input_row("Description", &option.description, !active, move |value| {
                                Message::SetDecisionOption(
                                    id,
                                    index,
                                    DecisionOptionField::Description,
                                    value,
                                )
                            },),
                            crate::ui::field_error(app.field_error(id, &option_key)),
                            hint(&format!("output port {}", index + 1)),
                        ]
                        .spacing(style::SPACE_XS + 2.0)
                        .width(Length::Fill),
                    )
                    .padding(style::SPACE_MD)
                    .width(Length::Fill)
                    .style(style::card_style),
                );
            }
            configuration = configuration.push(add_row_button(
                "Add option",
                Message::AddDecisionOption(id),
                active
                    || definition.mode == DecisionMode::Logic
                    || definition.options.len() >= MAX_DECISION_OPTIONS,
            ));
            configuration = configuration.push(hint(
                "Only the chosen branch emits. The Response port carries the choice as JSON.",
            ));
            if definition.mode == DecisionMode::Rules {
                configuration = configuration.push(style::section_title("rules"));
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "decision_rules"),
                ));
                for (index, rule) in definition.rules.iter().enumerate() {
                    let current = PredicateKind::from_predicate(&rule.predicate);
                    let mut kind_buttons = row![].spacing(style::SPACE_SM);
                    for kind in [
                        PredicateKind::Contains,
                        PredicateKind::Equals,
                        PredicateKind::Matches,
                        PredicateKind::IsEmpty,
                        PredicateKind::IsTrue,
                    ] {
                        kind_buttons = kind_buttons.push(choice_pill(
                            kind.label(),
                            kind == current,
                            (!active).then_some(Message::SetDecisionRuleKind(id, index, kind)),
                        ));
                    }
                    let mut card = column![kind_buttons]
                        .spacing(style::SPACE_XS + 2.0)
                        .width(Length::Fill);
                    if let Predicate::Contains(pattern)
                    | Predicate::Equals(pattern)
                    | Predicate::Matches(pattern) = &rule.predicate
                    {
                        card = card.push(input_row("Pattern", pattern, !active, move |value| {
                            Message::SetDecisionRulePattern(id, index, value)
                        }));
                    }
                    let mut option_buttons = row![].spacing(style::SPACE_SM);
                    for option in &definition.options {
                        option_buttons = option_buttons.push(choice_pill(
                            option.id.clone(),
                            rule.option == option.id,
                            (!active).then_some(Message::SetDecisionRuleOption(
                                id,
                                index,
                                option.id.clone(),
                            )),
                        ));
                    }
                    card = card.push(option_buttons);
                    card = card.push(
                        row![
                            button(text("Remove").size(style::TEXT_SECONDARY))
                                .padding([style::SPACE_XS, style::SPACE_MD])
                                .style(style::ghost_button)
                                .on_press_maybe(
                                    (!active).then_some(Message::RemoveDecisionRule(id, index)),
                                )
                        ]
                        .spacing(style::SPACE_SM),
                    );
                    configuration = configuration.push(
                        container(card)
                            .padding(style::SPACE_MD)
                            .width(Length::Fill)
                            .style(style::card_style),
                    );
                }
                configuration = configuration.push(add_row_button(
                    "Add rule",
                    Message::AddDecisionRule(id),
                    active,
                ));
                let mut fallback_buttons = row![].spacing(style::SPACE_SM);
                for option in &definition.options {
                    fallback_buttons = fallback_buttons.push(choice_pill(
                        option.id.clone(),
                        definition.fallback == option.id,
                        (!active).then_some(Message::SetDecisionFallback(id, option.id.clone())),
                    ));
                }
                configuration = configuration.push(
                    row![style::field_label("Fallback"), fallback_buttons]
                        .spacing(style::SPACE_SM)
                        .align_y(Alignment::Center),
                );
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "decision_fallback"),
                ));
                configuration = configuration.push(hint(
                    "The first rule that matches any received value wins; otherwise the fallback option is taken.",
                ));
            } else if definition.mode == DecisionMode::Model {
                let mut provider_buttons = row![].spacing(style::SPACE_SM);
                for (label, provider) in [
                    ("System One", DecisionProvider::SystemOne),
                    ("Chat", DecisionProvider::Chat),
                ] {
                    provider_buttons = provider_buttons.push(choice_pill(
                        label,
                        definition.model.provider == provider,
                        (!active).then_some(Message::SetDecisionProvider(id, provider)),
                    ));
                }
                configuration = configuration.push(provider_buttons);
                configuration = configuration.push(input_row(
                    "Endpoint URL",
                    &definition.model.endpoint,
                    !active,
                    move |value| Message::SetStageField(id, StageField::DecisionEndpoint, value),
                ));
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "decision_endpoint"),
                ));
                configuration = configuration.push(input_row(
                    "API-key environment name",
                    &definition.model.api_key_env,
                    !active,
                    move |value| Message::SetStageField(id, StageField::DecisionApiKeyEnv, value),
                ));
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "decision_api_key_env"),
                ));
                configuration = configuration.push(input_row(
                    "Model",
                    &definition.model.model,
                    !active,
                    move |value| Message::SetStageField(id, StageField::DecisionModel, value),
                ));
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "decision_model"),
                ));
                configuration = configuration.push(input_row(
                    "Instructions",
                    &definition.model.instructions,
                    !active,
                    move |value| {
                        Message::SetStageField(id, StageField::DecisionInstructions, value)
                    },
                ));
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "decision_instructions"),
                ));
                configuration = configuration.push(timeout_row(app, id, active));
                configuration = configuration.push(hint(
                    "The endpoint is used exactly as configured: the full System One URL, or the full chat completions URL. Leave the key name empty for an unauthenticated local endpoint.",
                ));
            } else {
                configuration = configuration.push(style::section_title("operation"));
                let mut operation_buttons = row![].spacing(style::SPACE_SM);
                for (label, operation) in [
                    ("And", LogicOperation::And),
                    ("Or", LogicOperation::Or),
                    ("Xor", LogicOperation::Xor),
                    ("Not", LogicOperation::Not),
                ] {
                    operation_buttons = operation_buttons.push(choice_pill(
                        label,
                        definition.logic_operation == operation,
                        (!active).then_some(Message::SetDecisionLogicOperation(id, operation)),
                    ));
                }
                configuration = configuration.push(operation_buttons);
                configuration = configuration.push(hint(
                    "Boolean inputs are required. The first option is true; the second option is false.",
                ));
            }
        }
        NodeKind::CodeStage(stage) => {
            configuration =
                configuration.push(code_row("Program", &stage.program, !active, move |value| {
                    Message::SetStageField(id, StageField::Program, value)
                }));
            configuration = configuration.push(style::section_title("arguments"));
            for (index, argument) in stage.args.iter().enumerate() {
                configuration = configuration.push(list_field(
                    "Argument",
                    argument,
                    active,
                    move |value| Message::SetCodeArg(id, index, value),
                    Message::RemoveCodeArg(id, index),
                ));
            }
            configuration = configuration.push(add_row_button(
                "Add argument",
                Message::AddCodeArg(id),
                active,
            ));
            let working_dir = stage
                .working_dir
                .as_deref()
                .and_then(|path| path.to_str())
                .unwrap_or("");
            configuration = configuration.push(path_row(
                "Working directory",
                working_dir,
                id,
                PathField::StageWorkingDirectory,
                crate::app::BrowseKind::WorkingDirectory,
                active,
            ));
            configuration = configuration.push(timeout_row(app, id, active));
            configuration = configuration.push(hint(
                "Received text is written to standard input. Exit status 0 routes Out and True; any other exit status routes False with the exit description.",
            ));
        }
        NodeKind::Container(container) => {
            configuration = configuration.push(input_row(
                "Image",
                &container.image,
                !active,
                move |value| Message::SetStageField(id, StageField::ContainerImage, value),
            ));
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "container_image"),
            ));
            configuration = configuration.push(input_row(
                "Command",
                &container.command,
                !active,
                move |value| Message::SetStageField(id, StageField::ContainerCommand, value),
            ));
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "container_command"),
            ));
            configuration = configuration.push(style::section_title("arguments"));
            for (index, argument) in container.args.iter().enumerate() {
                configuration = configuration.push(list_field(
                    "Argument",
                    argument,
                    active,
                    move |value| Message::SetContainerArg(id, index, value),
                    Message::RemoveContainerArg(id, index),
                ));
            }
            configuration = configuration.push(add_row_button(
                "Add argument",
                Message::AddContainerArg(id),
                active,
            ));
            configuration = configuration.push(input_row(
                "Workspace",
                container.workspace.to_str().unwrap_or(""),
                !active,
                move |value| Message::SetStageField(id, StageField::ContainerWorkspace, value),
            ));
            configuration = configuration.push(crate::ui::field_error(
                app.field_error(id, "container_workspace"),
            ));
            configuration = configuration.push(timeout_row(app, id, active));
            configuration = configuration.push(hint(
                "Runs rootless in a unique Lima instance with no network, a read-only root filesystem, dropped capabilities, resource limits, and only the workspace mounted. The instance is deleted afterward.",
            ));
        }
        NodeKind::FileRead { path, .. } => {
            configuration = configuration.push(path_row(
                "File path",
                path.to_str().unwrap_or(""),
                id,
                PathField::StagePath,
                crate::app::BrowseKind::StageFile,
                active,
            ));
            configuration = configuration.push(max_bytes_row(app, id, active));
        }
        NodeKind::FileCheck {
            path, predicate, ..
        } => {
            let current = FilePredicateKind::from_predicate(predicate);
            let mut buttons = row![].spacing(style::SPACE_SM);
            for kind in [
                FilePredicateKind::Exists,
                FilePredicateKind::NotExists,
                FilePredicateKind::Contains,
                FilePredicateKind::Matches,
                FilePredicateKind::IsEmpty,
            ] {
                buttons = buttons.push(choice_pill(
                    kind.label(),
                    kind == current,
                    (!active).then_some(Message::SetFilePredicateKind(id, kind)),
                ));
            }
            configuration = configuration.push(buttons);
            if let FilePredicate::Contains(pattern) | FilePredicate::Matches(pattern) = predicate {
                configuration =
                    configuration.push(input_row("Pattern", pattern, !active, move |value| {
                        Message::SetStageField(id, StageField::PredicatePattern, value)
                    }));
            }
            configuration = configuration.push(path_row(
                "File path",
                path.to_str().unwrap_or(""),
                id,
                PathField::StagePath,
                crate::app::BrowseKind::StageFile,
                active,
            ));
            configuration = configuration.push(max_bytes_row(app, id, active));
            configuration = configuration.push(hint(
                "Text predicates read at most the file limit above. A missing file routes False; an unreadable existing file fails the node.",
            ));
        }
        NodeKind::HttpRequest(request) | NodeKind::RestOutput(request) => {
            let mut methods = row![style::field_label("Method")]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center);
            for method in [
                HttpMethod::Get,
                HttpMethod::Post,
                HttpMethod::Put,
                HttpMethod::Patch,
                HttpMethod::Delete,
            ] {
                methods = methods.push(choice_pill(
                    method.label(),
                    request.method == method,
                    (!active).then_some(Message::SetHttpMethod(id, method)),
                ));
            }
            configuration = configuration.push(methods);
            configuration = configuration.push(code_row(
                "Request URL",
                &request.url,
                !active,
                move |value| Message::SetStageField(id, StageField::Url, value),
            ));
            configuration = configuration.push(crate::ui::field_error(app.field_error(id, "url")));
            configuration = configuration.push(style::section_title("headers"));
            configuration =
                configuration.push(crate::ui::field_error(app.field_error(id, "headers")));
            for (index, header) in request.headers.iter().enumerate() {
                configuration =
                    configuration.push(header_card(id, active, index, &header.name, &header.value));
            }
            configuration = configuration.push(add_row_button(
                "Add header",
                Message::AddHttpHeader(id),
                active,
            ));
            configuration =
                configuration.push(code_row("Body", &request.body, !active, move |value| {
                    Message::SetStageField(id, StageField::Body, value)
                }));
            configuration = configuration.push(timeout_row(app, id, active));
            let hint_text = if matches!(&node.kind, NodeKind::RestOutput(_)) {
                "Received text is the request body when input is present, otherwise the configured body is sent. The request is sent without reading the response body; HTTP status is recorded in diagnostics with no response or routes."
            } else {
                "Received text is the request body when input is present, otherwise the configured body is sent. 2xx routes Out and True; any other status routes False with the response body."
            };
            configuration = configuration.push(hint(hint_text));
        }
        NodeKind::JsonExtract { pointer } => {
            configuration =
                configuration.push(code_row("JSON pointer", pointer, !active, move |value| {
                    Message::SetStageField(id, StageField::Pointer, value)
                }));
            configuration = configuration.push(hint(
                "RFC 6901 pointer, for example /a/b/0. One output value is emitted per received document.",
            ));
        }
        NodeKind::FileWrite { path } => {
            configuration = configuration.push(path_row(
                "File path",
                path.to_str().unwrap_or(""),
                id,
                PathField::StagePath,
                crate::app::BrowseKind::StageFile,
                active,
            ));
            configuration = configuration.push(hint(
                "Received text replaces the file contents, written atomically.",
            ));
        }
        NodeKind::Env { name } => {
            configuration = configuration.push(input_row(
                "Environment variable name",
                name,
                !active,
                move |value| Message::SetStageField(id, StageField::EnvName, value),
            ));
        }
        NodeKind::Git(git) => {
            let mut actions = row![style::field_label("Action")]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center);
            for action in [GitAction::Commit, GitAction::Push] {
                actions = actions.push(choice_pill(
                    action.label(),
                    git.action == action,
                    (!active).then_some(Message::SetGitAction(id, action)),
                ));
            }
            configuration = configuration.push(actions);
            configuration = configuration.push(input_row(
                "git executable",
                &git.git_path,
                !active,
                move |value| Message::SetStageField(id, StageField::GitPath, value),
            ));
            configuration = configuration.push(crate::ui::field_error(app.field_error(id, "git_path")));
            if git.action == GitAction::Commit {
                configuration = configuration.push(code_row(
                    "Commit message",
                    &git.message,
                    !active,
                    move |value| Message::SetStageField(id, StageField::GitMessage, value),
                ));
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "git_message"),
                ));
            } else {
                configuration = configuration.push(input_row(
                    "Remote",
                    &git.remote,
                    !active,
                    move |value| Message::SetStageField(id, StageField::GitRemote, value),
                ));
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "git_remote"),
                ));
                configuration = configuration.push(input_row(
                    "Branch",
                    &git.branch,
                    !active,
                    move |value| Message::SetStageField(id, StageField::GitBranch, value),
                ));
                configuration = configuration.push(crate::ui::field_error(
                    app.field_error(id, "git_branch"),
                ));
            }
            let working_dir = git
                .working_dir
                .as_deref()
                .and_then(|path| path.to_str())
                .unwrap_or("");
            configuration = configuration.push(path_row(
                "Working directory",
                working_dir,
                id,
                PathField::StageWorkingDirectory,
                crate::app::BrowseKind::WorkingDirectory,
                active,
            ));
            configuration = configuration.push(timeout_row(app, id, active));
            configuration = configuration.push(hint(
                "Git operations require an exact approved diff snapshot. Commit and Push recover from persisted operation state instead of blindly repeating an uncertain side effect.",
            ));
        }
        NodeKind::GithubPr(pull_request) => {
            let mut actions = row![style::field_label("Action")]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center);
            for action in [
                GithubPrAction::Create,
                GithubPrAction::Comment,
                GithubPrAction::View,
            ] {
                actions = actions.push(choice_pill(
                    action.label(),
                    pull_request.action == action,
                    (!active).then_some(Message::SetGithubPrAction(id, action)),
                ));
            }
            configuration = configuration.push(actions);
            configuration = configuration.push(input_row(
                "gh executable",
                &pull_request.gh_path,
                !active,
                move |value| Message::SetStageField(id, StageField::GhPath, value),
            ));
            configuration = configuration.push(input_row(
                "Repository",
                &pull_request.repo,
                !active,
                move |value| Message::SetStageField(id, StageField::Repo, value),
            ));
            if pull_request.action != GithubPrAction::Create {
                configuration = configuration.push(input_row(
                    "Pull request number or URL",
                    &pull_request.reference,
                    !active,
                    move |value| Message::SetStageField(id, StageField::Reference, value),
                ));
            }
            if pull_request.action == GithubPrAction::Create {
                configuration = configuration.push(input_row(
                    "git executable (PR head)",
                    &pull_request.git_path,
                    !active,
                    move |value| Message::SetStageField(id, StageField::GitPath, value),
                ));
                configuration = configuration.push(input_row(
                    "Title",
                    &pull_request.title,
                    !active,
                    move |value| Message::SetStageField(id, StageField::Title, value),
                ));
                configuration = configuration.push(input_row(
                    "Base branch",
                    &pull_request.base,
                    !active,
                    move |value| Message::SetStageField(id, StageField::Base, value),
                ));
                configuration = configuration.push(input_row(
                    "Head branch",
                    &pull_request.head,
                    !active,
                    move |value| Message::SetStageField(id, StageField::Head, value),
                ));
                configuration = configuration.push(
                    row![
                        style::field_label("Draft"),
                        choice_pill(
                            "Draft",
                            pull_request.draft,
                            (!active).then_some(Message::SetGithubPrDraft(id, !pull_request.draft))
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                );
            }
            if pull_request.action != GithubPrAction::View {
                configuration = configuration.push(code_row(
                    "Body",
                    &pull_request.body,
                    !active,
                    move |value| Message::SetStageField(id, StageField::Body, value),
                ));
                configuration = configuration.push(hint(
                    "Received text replaces the configured body when input is present.",
                ));
            }
            let working_dir = pull_request
                .working_dir
                .as_deref()
                .and_then(|path| path.to_str())
                .unwrap_or("");
            configuration = configuration.push(path_row(
                "Working directory",
                working_dir,
                id,
                PathField::StageWorkingDirectory,
                crate::app::BrowseKind::WorkingDirectory,
                active,
            ));
            configuration = configuration.push(timeout_row(app, id, active));
        }
        NodeKind::JiraIssue(issue) => {
            let mut actions = row![style::field_label("Action")]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center);
            for action in [JiraAction::Create, JiraAction::Get, JiraAction::Comment] {
                actions = actions.push(choice_pill(
                    action.label(),
                    issue.action == action,
                    (!active).then_some(Message::SetJiraAction(id, action)),
                ));
            }
            configuration = configuration.push(actions);
            configuration = configuration.push(code_row(
                "Base URL",
                &issue.base_url,
                !active,
                move |value| Message::SetStageField(id, StageField::BaseUrl, value),
            ));
            configuration = configuration.push(input_row(
                "Account email",
                &issue.email,
                !active,
                move |value| Message::SetStageField(id, StageField::Email, value),
            ));
            configuration = configuration.push(input_row(
                "API-token environment name",
                &issue.token_env,
                !active,
                move |value| Message::SetStageField(id, StageField::TokenEnv, value),
            ));
            if issue.action == JiraAction::Create {
                configuration = configuration.push(input_row(
                    "Project key",
                    &issue.project,
                    !active,
                    move |value| Message::SetStageField(id, StageField::Project, value),
                ));
                configuration = configuration.push(input_row(
                    "Summary",
                    &issue.summary,
                    !active,
                    move |value| Message::SetStageField(id, StageField::Summary, value),
                ));
                configuration = configuration.push(input_row(
                    "Issue type",
                    &issue.issue_type,
                    !active,
                    move |value| Message::SetStageField(id, StageField::IssueType, value),
                ));
                configuration = configuration.push(code_row(
                    "Description",
                    &issue.description,
                    !active,
                    move |value| Message::SetStageField(id, StageField::Description, value),
                ));
            } else {
                configuration = configuration.push(input_row(
                    "Issue key",
                    &issue.issue_key,
                    !active,
                    move |value| Message::SetStageField(id, StageField::IssueKey, value),
                ));
                if issue.action == JiraAction::Comment {
                    configuration = configuration.push(code_row(
                        "Body",
                        &issue.description,
                        !active,
                        move |value| Message::SetStageField(id, StageField::Description, value),
                    ));
                }
            }
            configuration = configuration.push(timeout_row(app, id, active));
        }
        NodeKind::CodeOutput { language } => {
            configuration =
                configuration.push(input_row("Language", language, !active, move |value| {
                    Message::SetCodeLanguage(id, value)
                }));
        }
        NodeKind::TextOutput | NodeKind::ImageOutput | NodeKind::MediaOutput => {}
        NodeKind::Start(definition) => {
            configuration = configuration.push(
                row![
                    style::field_label("Started by"),
                    choice_pill(
                        "External agent",
                        definition.source == StartSource::ExternalAgent,
                        (!active)
                            .then_some(Message::SetStartSource(id, StartSource::ExternalAgent)),
                    ),
                    choice_pill(
                        "Chat",
                        definition.source == StartSource::Chat,
                        (!active).then_some(Message::SetStartSource(id, StartSource::Chat)),
                    ),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            );
            configuration = configuration.push(
                text("Each input is one output port: text, file, image or JSON.")
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_DIM),
            );
            for (index, input) in definition.inputs.iter().enumerate() {
                configuration = configuration.push(start_input_row(id, index, input, !active));
            }
            configuration = configuration.push(
                button(text("Add input").size(style::TEXT_BODY))
                    .padding(style::BUTTON_PADDING)
                    .style(style::ghost_button)
                    .on_press_maybe((!active).then_some(Message::AddStartInput(id))),
            );
        }
        NodeKind::End(definition) => {
            configuration = configuration.push(
                row![
                    style::field_label("Returns to"),
                    choice_pill(
                        "External agent",
                        definition.target == EndTarget::ExternalAgent,
                        (!active).then_some(Message::SetEndTarget(id, EndTarget::ExternalAgent)),
                    ),
                    choice_pill(
                        "Chat",
                        definition.target == EndTarget::Chat,
                        (!active).then_some(Message::SetEndTarget(id, EndTarget::Chat)),
                    ),
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
            );
            let explanation = match definition.target {
                EndTarget::ExternalAgent => {
                    "The agent calling this workflow receives its text as the tool result."
                }
                EndTarget::Chat => {
                    "The text is posted back into the conversation that sent the message."
                }
            };
            configuration = configuration.push(
                text(explanation)
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_MUTED),
            );
        }
        NodeKind::Contract(contract) => {
            configuration = configuration.push(hint(
                "Contract content is appended to system instructions. Use an External or Orchestrator target for reviews; sections render in order.",
            ));
            for (index, section) in contract.sections.iter().enumerate() {
                let mut section_card = column![row![
                    text(format!("Section {}", index + 1))
                        .size(style::TEXT_BODY)
                        .color(style::TEXT),
                    space().width(Length::Fill),
                    button(text("Up").size(style::TEXT_OVERLINE))
                        .padding(style::SPACE_XS)
                        .style(style::ghost_button)
                        .on_press_maybe(
                            (!active && index > 0)
                                .then_some(Message::MoveContractSectionUp(id, index))
                        ),
                    button(text("Down").size(style::TEXT_OVERLINE))
                        .padding(style::SPACE_XS)
                        .style(style::ghost_button)
                        .on_press_maybe(
                            (!active && index + 1 < contract.sections.len())
                                .then_some(Message::MoveContractSectionDown(id, index))
                        ),
                    button(text("Remove").size(style::TEXT_OVERLINE))
                        .padding(style::SPACE_XS)
                        .style(style::danger_button)
                        .on_press_maybe(
                            (!active).then_some(Message::RemoveContractSection(id, index))
                        ),
                ]]
                .spacing(style::SPACE_SM)
                .width(Length::Fill);
                section_card = section_card.push(
                    row![
                        style::field_label("Type"),
                        choice_pill(
                            "Static",
                            matches!(section, crate::model::ContractSection::Static(_)),
                            (!active).then_some(Message::SetContractSectionKind(
                                id,
                                index,
                                ContractSectionKind::Static,
                            )),
                        ),
                        choice_pill(
                            "Skill",
                            matches!(section, crate::model::ContractSection::Skill(_)),
                            (!active).then_some(Message::SetContractSectionKind(
                                id,
                                index,
                                ContractSectionKind::Skill,
                            )),
                        ),
                        choice_pill(
                            "Input",
                            matches!(section, crate::model::ContractSection::Input),
                            (!active).then_some(Message::SetContractSectionKind(
                                id,
                                index,
                                ContractSectionKind::Input,
                            )),
                        ),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                );
                section_card = section_card.push(match section {
                    crate::model::ContractSection::Static(text) => code_row(
                        "Static text",
                        text,
                        !active,
                        move |value| Message::SetContractSectionText(id, index, value),
                    ),
                    crate::model::ContractSection::Skill(path) => input_row(
                        "Skill path",
                        path.to_str().unwrap_or(""),
                        !active,
                        move |value| Message::SetContractSkill(id, index, value),
                    ),
                    crate::model::ContractSection::Input => {
                        hint("Insert the received input at this position.")
                    }
                });
                configuration = configuration.push(
                    container(section_card)
                        .padding(style::SPACE_SM)
                        .width(Length::Fill)
                        .style(style::card_style),
                );
            }
            configuration = configuration.push(
                row![
                    button(text("Add static").size(style::TEXT_BODY))
                        .padding(style::BUTTON_PADDING)
                        .style(style::secondary_button)
                        .on_press_maybe(
                            (!active).then_some(Message::AddContractSection(
                                id,
                                crate::model::ContractSection::Static(String::new()),
                            )),
                        ),
                    button(text("Add skill").size(style::TEXT_BODY))
                        .padding(style::BUTTON_PADDING)
                        .style(style::secondary_button)
                        .on_press_maybe(
                            (!active).then_some(Message::AddContractSection(
                                id,
                                crate::model::ContractSection::Skill(std::path::PathBuf::new()),
                            )),
                        ),
                    button(text("Add input").size(style::TEXT_BODY))
                        .padding(style::BUTTON_PADDING)
                        .style(style::secondary_button)
                        .on_press_maybe(
                            (!active).then_some(Message::AddContractSection(
                                id,
                                crate::model::ContractSection::Input,
                            )),
                        ),
                ]
                .spacing(style::SPACE_SM),
            );
            configuration = configuration.push(review_policy(id, &contract.reviews, active, false, true));
        }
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
                text(
                    "The agent passes text, an absolute file path, an absolute image path or a JSON object.",
                )
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_MUTED),
            );
        }
    }

    let actions = row![
        style::compact_pill(
            "Duplicate",
            style::secondary_button,
            (!active).then_some(Message::DuplicateSelected),
        ),
        style::compact_pill(
            "Save to library",
            style::secondary_button,
            (!active && !app.library_read_only).then_some(Message::OpenSaveTemplate),
        ),
        style::compact_pill(
            "Delete…",
            style::danger_button,
            (!active).then_some(Message::CanvasDeleteSelected),
        ),
    ]
    .spacing(style::SPACE_XS);

    let mut body = column![header, actions, section("configuration", configuration)]
        .spacing(style::SPACE_LG)
        .width(Length::Fill);

    let mut connections = column![].spacing(style::SPACE_SM).width(Length::Fill);
    let incident = app.active_tab().workflow.incident_edges(id);
    if incident.is_empty() {
        connections = connections.push(
            text("No connections yet")
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_DIM),
        );
    }
    for (edge, direction) in incident {
        let other = if edge.from == id {
            app.active_tab().workflow.node_title(edge.to).unwrap_or("?")
        } else {
            app.active_tab()
                .workflow
                .node_title(edge.from)
                .unwrap_or("?")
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

    scrollable(body)
        .direction(style::scrollable_direction())
        .style(style::scrollable_style)
        .height(Length::Fill)
        .width(Length::Fill)
        .into()
}

fn card_edge_summary(source: String, target: String) -> Element<'static, Message> {
    crate::ui::card(
        column![
            style::field_label("Source"),
            text(source).size(style::TEXT_BODY).color(style::TEXT),
            style::field_label("Target"),
            text(target).size(style::TEXT_BODY).color(style::TEXT),
        ]
        .spacing(style::SPACE_XS),
    )
}

fn section<'a>(title: &str, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![style::section_title(title), content.into()]
        .spacing(style::SPACE_MD)
        .width(Length::Fill)
        .into()
}

/// One declared Start input: which kind of value it carries, what its block
/// calls it, and whether the run may start without it.
fn start_input_row(
    id: crate::model::NodeId,
    index: usize,
    input: &StartInput,
    enabled: bool,
) -> Element<'_, Message> {
    let mut kinds = row![].spacing(style::SPACE_XS);
    for kind in StartInputKind::ALL {
        kinds = kinds.push(choice_pill(
            kind.label(),
            input.kind == kind,
            enabled.then_some(Message::SetStartInputKind(id, index, kind)),
        ));
    }
    let name = style::field(input.kind.default_name(), &input.name).width(Length::Fill);
    let name = if enabled {
        name.on_input(move |value| Message::SetStartInputName(id, index, value))
    } else {
        name
    };
    column![
        row![
            kinds,
            choice_pill(
                "Required",
                input.required,
                enabled.then_some(Message::SetStartInputRequired(id, index, true)),
            ),
            choice_pill(
                "Optional",
                !input.required,
                enabled.then_some(Message::SetStartInputRequired(id, index, false)),
            ),
            space().width(Length::Fill),
            button(text("Remove").size(style::TEXT_SECONDARY))
                .padding(style::BUTTON_PADDING)
                .style(style::danger_button)
                .on_press_maybe(enabled.then_some(Message::RemoveStartInput(id, index))),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
        name,
    ]
    .spacing(style::SPACE_XS + 2.0)
    .width(Length::Fill)
    .into()
}

/// A section is an execution unit, so the inspector shows what it holds and
/// where it sits in the order of frames, not per-edge wiring.
fn section_view(app: &Forseti, id: SectionId) -> Element<'_, Message> {
    let Some(frame) = app.active_tab().workflow.sections.get(&id) else {
        return container(
            container(style::empty_state(
                "Select a section",
                "Choose a section frame on the canvas to configure it.",
            ))
            .padding(style::SPACE_LG)
            .center_y(Length::Fill)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    };
    let active = app.run_active();
    let members = app.active_tab().workflow.section_members(id);
    let upstream = app
        .active_tab()
        .workflow
        .upstream_sections(id)
        .into_iter()
        .filter_map(|section| app.active_tab().workflow.sections.get(&section))
        .map(|section| section.name.clone())
        .collect::<Vec<_>>();
    let status = app
        .active_tab()
        .runner
        .as_ref()
        .map(|runner| runner.section_status(id))
        .filter(|status| !matches!(status, SectionStatus::Pending));

    let mut body = column![
        style::section_title("Section"),
        row![
            style::kind_badge("Section"),
            space().width(Length::Fill),
            match status {
                Some(status) => {
                    style::status_badge(
                        style::section_status_label(status),
                        style::section_status_color(status),
                    )
                }
                None => style::dot(style::TEXT_DIM, 8.0),
            },
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
        input_row("Section name", &frame.name, !active, move |value| {
            Message::SetSectionName(id, value)
        }),
    ]
    .spacing(style::SPACE_MD)
    .width(Length::Fill);

    let mut member_list = column![].spacing(style::SPACE_XS).width(Length::Fill);
    if members.is_empty() {
        member_list = member_list.push(
            text("No blocks inside this frame yet; drag a node so its centre is inside the frame.")
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_DIM),
        );
    }
    for member in members {
        let Some(node) = app.active_tab().workflow.nodes.get(&member) else {
            continue;
        };
        member_list = member_list.push(
            button(text(node.title.clone()).size(style::TEXT_BODY))
                .width(Length::Fill)
                .padding([style::SPACE_XS, style::SPACE_MD])
                .style(style::ghost_button)
                .on_press_maybe((!active).then_some(Message::CanvasSelectNode(member))),
        );
    }
    body = body.push(section("blocks", member_list));

    let mut ordering = column![].spacing(style::SPACE_SM).width(Length::Fill);
    ordering = ordering.push(
        text("Every section feeding this one finishes before any of its blocks starts.")
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_MUTED),
    );
    ordering = ordering.push(
        text(if upstream.is_empty() {
            "No section feeds this one.".to_owned()
        } else {
            format!("Fed by: {}", upstream.join(", "))
        })
        .size(style::TEXT_SECONDARY)
        .color(style::TEXT_MUTED),
    );
    body = body.push(section("execution", ordering));

    body = body.push(
        row![
            button(text("Fit to contents").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::secondary_button)
                .on_press_maybe((!active).then_some(Message::FitSectionToContents(id))),
            button(text("Delete section").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::danger_button)
                .on_press_maybe((!active).then_some(Message::DeleteSelectedSection)),
        ]
        .spacing(style::SPACE_SM),
    );
    body = body.push(
        text("Deleting a section keeps its blocks: they become unsectioned.")
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_DIM),
    );

    scrollable(body)
        .direction(style::scrollable_direction())
        .style(style::scrollable_style)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn review_policy(
    id: NodeId,
    reviews: &ReviewRequirements,
    active: bool,
    managed: bool,
    contract: bool,
) -> Element<'static, Message> {
    let enabled = !active && !managed;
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
    let mut content = column![hint(if managed {
        "Managed by Contract — configure reviews on the incoming Contract."
    } else {
        "Review requirements"
    })]
    .spacing(style::SPACE_SM)
    .width(Length::Fill);
    content = content.push(
        row![
            style::field_label("Plan before work"),
            choice_pill(
                if reviews.plan == ReviewMode::Required { "Required" } else { "Off" },
                reviews.plan == ReviewMode::Required,
                enabled.then_some(plan_message),
            ),
            style::field_label("Review before push"),
            choice_pill(
                if reviews.diff == ReviewMode::Required { "Required" } else { "Off" },
                reviews.diff == ReviewMode::Required,
                enabled.then_some(diff_message),
            ),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
    );
    content = content.push(
        row![
            style::field_label("Reviewer"),
            choice_pill(
                "Human",
                reviews.reviewer == ReviewerKind::Human,
                enabled.then_some(if contract {
                    Message::SetContractReviewer(id, ReviewerKind::Human)
                } else {
                    Message::SetReviewer(id, ReviewerKind::Human)
                }),
            ),
            choice_pill(
                "Agent",
                reviews.reviewer == ReviewerKind::Agent,
                enabled.then_some(if contract {
                    Message::SetContractReviewer(id, ReviewerKind::Agent)
                } else {
                    Message::SetReviewer(id, ReviewerKind::Agent)
                }),
            ),
            choice_pill(
                "Agent → Human",
                reviews.reviewer == ReviewerKind::AgentThenHuman,
                enabled.then_some(if contract {
                    Message::SetContractReviewer(id, ReviewerKind::AgentThenHuman)
                } else {
                    Message::SetReviewer(id, ReviewerKind::AgentThenHuman)
                }),
            ),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
    );
    if reviews.reviewer != ReviewerKind::Human {
        content = content.push(input_row(
            "Reviewer agent ID",
            reviews.reviewer_agent_id.as_deref().unwrap_or(""),
            enabled,
            move |value| {
                if contract {
                    Message::SetContractReviewerAgent(id, value)
                } else {
                    Message::SetReviewerAgent(id, value)
                }
            },
        ));
    }
    content.into()
}

fn choice_pill(
    label: impl Into<String>,
    selected: bool,
    on_press: Option<Message>,
) -> Element<'static, Message> {
    button(text(label.into()).size(style::TEXT_SECONDARY))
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

fn hint<'a>(message: &str) -> Element<'a, Message> {
    text(message.to_owned())
        .size(style::TEXT_SECONDARY)
        .color(style::TEXT_DIM)
        .width(Length::Fill)
        .into()
}

fn model_target_tier_card<'a>(
    app: &'a Forseti,
    id: NodeId,
    agent: &'a AgentDefinition,
    tier: ModelTargetTier,
    active: bool,
) -> Element<'a, Message> {
    let target = agent.model_target(tier);
    let tier_label = match tier {
        ModelTargetTier::Efficient => "Efficient tier target",
        ModelTargetTier::Capable => "Capable tier target",
    };
    let is_http = matches!(
        target.map(|target| &target.transport),
        Some(ModelTargetTransport::Http { .. })
    );
    let is_acp = matches!(
        target.map(|target| &target.transport),
        Some(ModelTargetTransport::Acp { .. })
    );
    let pills = row![
        choice_pill(
            "Default",
            target.is_none(),
            (!active).then_some(Message::SetModelTargetMode(
                id,
                tier,
                ModelTargetMode::Default,
            )),
        ),
        choice_pill(
            "HTTP",
            is_http,
            (!active).then_some(Message::SetModelTargetMode(id, tier, ModelTargetMode::Http)),
        ),
        choice_pill(
            "ACP",
            is_acp,
            (!active).then_some(Message::SetModelTargetMode(id, tier, ModelTargetMode::Acp)),
        ),
    ]
    .spacing(style::SPACE_SM);

    let mut body = column![style::field_label(tier_label), pills]
        .spacing(style::SPACE_XS + 2.0)
        .width(Length::Fill);
    if let Some(target) = target {
        body = body.push(input_row(
            "Target model ID",
            &target.model_id,
            !active,
            move |value| Message::SetModelTargetField(id, tier, ModelTargetField::ModelId, value),
        ));
        match &target.transport {
            ModelTargetTransport::Http {
                base_url,
                api_key_env,
            } => {
                body = body
                    .push(input_row(
                        "Target base URL",
                        base_url,
                        !active,
                        move |value| {
                            Message::SetModelTargetField(
                                id,
                                tier,
                                ModelTargetField::HttpBaseUrl,
                                value,
                            )
                        },
                    ))
                    .push(input_row(
                        "Target API-key env (blank = none)",
                        api_key_env,
                        !active,
                        move |value| {
                            Message::SetModelTargetField(
                                id,
                                tier,
                                ModelTargetField::HttpApiKeyEnv,
                                value,
                            )
                        },
                    ));
            }
            ModelTargetTransport::Acp { config } => {
                let args_text = app
                    .active_tab()
                    .inspector_drafts
                    .get(&(id, format!("model_target_args_{}", tier.key())))
                    .cloned()
                    .unwrap_or_else(|| config.args.join(" "));
                let timeout_text = app
                    .active_tab()
                    .inspector_drafts
                    .get(&(id, format!("model_target_timeout_{}", tier.key())))
                    .cloned()
                    .unwrap_or_else(|| config.timeout_secs.to_string());
                body = body
                    .push(input_row("Target ACP command", &config.command, !active, move |value| {
                        Message::SetModelTargetField(id, tier, ModelTargetField::AcpCommand, value)
                    }))
                    .push(input_row(
                        "Target ACP arguments (space-separated)",
                        &args_text,
                        !active,
                        move |value| {
                            Message::SetModelTargetField(id, tier, ModelTargetField::AcpArgs, value)
                        },
                    ))
                    .push(input_row(
                        "Target ACP timeout (seconds)",
                        &timeout_text,
                        !active,
                        move |value| {
                            Message::SetModelTargetField(
                                id,
                                tier,
                                ModelTargetField::AcpTimeout,
                                value,
                            )
                        },
                    ))
                    .push(hint(
                        "ACP targets return final text to Switchyard and never emit OpenAI tool calls. Auth uses the subprocess environment (e.g. vibe login or MISTRAL_API_KEY).",
                    ));
            }
        }
    }
    container(body)
        .padding(style::SPACE_MD)
        .width(Length::Fill)
        .style(style::card_style)
        .into()
}

fn list_field<'a>(
    placeholder: &'static str,
    value: &'a str,
    active: bool,
    on_input: impl Fn(String) -> Message + 'a,
    on_remove: Message,
) -> Element<'a, Message> {
    let field = style::field(placeholder, value).width(Length::Fill);
    let field = if active {
        field
    } else {
        field.on_input(on_input)
    };
    container(
        row![
            field,
            button(text("Remove").size(style::TEXT_SECONDARY))
                .padding([style::SPACE_XS, style::SPACE_MD])
                .style(style::ghost_button)
                .on_press_maybe((!active).then_some(on_remove)),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
    )
    .padding(style::SPACE_MD)
    .width(Length::Fill)
    .style(style::card_style)
    .into()
}

fn add_row_button(
    label: &'static str,
    message: Message,
    active: bool,
) -> Element<'static, Message> {
    button(text(label).size(style::TEXT_BODY))
        .padding(style::BUTTON_PADDING)
        .style(style::secondary_button)
        .on_press_maybe((!active).then_some(message))
        .into()
}

fn header_card<'a>(
    id: crate::model::NodeId,
    active: bool,
    index: usize,
    name: &'a str,
    value: &'a str,
) -> Element<'a, Message> {
    let name_field = style::field("Header name", name).width(Length::Fill);
    let name_field = if active {
        name_field
    } else {
        name_field.on_input(move |edited| {
            Message::SetHttpHeader(id, index, HttpHeaderField::Name, edited)
        })
    };
    let value_field = style::field("Header value", value).width(Length::Fill);
    let value_field = if active {
        value_field
    } else {
        value_field.on_input(move |edited| {
            Message::SetHttpHeader(id, index, HttpHeaderField::Value, edited)
        })
    };
    container(
        column![
            row![
                name_field,
                button(text("Remove").size(style::TEXT_SECONDARY))
                    .padding([style::SPACE_XS, style::SPACE_MD])
                    .style(style::ghost_button)
                    .on_press_maybe((!active).then_some(Message::RemoveHttpHeader(id, index))),
            ]
            .spacing(style::SPACE_SM)
            .align_y(Alignment::Center),
            value_field,
        ]
        .spacing(style::SPACE_XS + 2.0)
        .width(Length::Fill),
    )
    .padding(style::SPACE_MD)
    .width(Length::Fill)
    .style(style::card_style)
    .into()
}

fn timeout_row<'a>(
    app: &'a Forseti,
    id: crate::model::NodeId,
    active: bool,
) -> Element<'a, Message> {
    let timeout = app.draft_ref(id, "timeout").unwrap_or("");
    column![
        input_row("Timeout seconds", timeout, !active, move |value| {
            Message::SetStageField(id, StageField::Timeout, value)
        }),
        crate::ui::field_error(app.field_error(id, "timeout")),
    ]
    .spacing(style::SPACE_XS + 2.0)
    .width(Length::Fill)
    .into()
}

fn max_bytes_row<'a>(
    app: &'a Forseti,
    id: crate::model::NodeId,
    active: bool,
) -> Element<'a, Message> {
    let limit = app.draft_ref(id, "max_bytes").unwrap_or("");
    column![
        input_row("Max bytes", limit, !active, move |value| {
            Message::SetStageField(id, StageField::MaxBytes, value)
        }),
        crate::ui::field_error(app.field_error(id, "max_bytes")),
    ]
    .spacing(style::SPACE_XS + 2.0)
    .width(Length::Fill)
    .into()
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
    value: &str,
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
