use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text, text_editor, text_input},
};

use crate::{
    app::{BrowseKind, Forseti, Message, PathField, ScopeLimit},
    conversation::ConversationRecord,
    model::{NodeKind, RunId, StartDefinition, StartInputKind, Value},
    run::PendingHuman,
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let active = app.run_active();
    let count = app
        .active_tab()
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

    let mut content = column![
        row![
            text("Input")
                .size(style::TEXT_PANEL_TITLE)
                .font(style::semibold())
                .color(style::TEXT),
            style::count_badge(count),
            space().width(Length::Fill),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center)
    ]
    .spacing(style::SPACE_LG)
    .width(Length::Fill);

    if let Some((run_id, pending)) = app.visible_pending_human() {
        content = content.push(human_gate(app, run_id, pending));
    }
    if let Some(start) = app.chat_start() {
        content = content.push(conversation(
            app,
            app.active_tab().conversation.as_ref(),
            &start,
        ));
    }
    for approval in &app.active_tab().runtime_approvals {
        content = content.push(tool_approval(
            approval,
            app.selected_is_owned() && app.active_tab().approval_in_flight.is_none(),
            app.active_tab().approval_in_flight == Some(approval.approval.id),
        ));
    }

    let mut cards = column![].spacing(style::SPACE_LG).width(Length::Fill);
    for node in app.active_tab().workflow.nodes.values() {
        match &node.kind {
            NodeKind::Chat { .. } => {
                if let Some(editor) = app.active_tab().chat_contents.get(&node.id) {
                    let editor = text_editor(editor)
                        .padding(style::EDITOR_PADDING)
                        .size(style::TEXT_BODY)
                        .height(Length::Fixed(120.0))
                        .style(style::editor_style);
                    let editor = if active {
                        editor
                    } else {
                        editor.on_action(move |action| Message::ChatEdited(node.id, action))
                    };
                    cards = cards.push(card_with_header(
                        &node.title,
                        "Chat",
                        node.kind.template_category(),
                        editor.into(),
                    ));
                }
            }
            NodeKind::Contract(contract) => {
                let mut sections = column![].spacing(style::SPACE_SM).width(Length::Fill);
                for (index, section) in contract.sections.iter().enumerate() {
                    match section {
                        crate::model::ContractSection::Static(_) => {
                            if let Some(editor) =
                                app.active_tab().contract_contents.get(&(node.id, index))
                            {
                                let editor = text_editor(editor)
                                    .padding(style::EDITOR_PADDING)
                                    .size(style::TEXT_BODY)
                                    .height(Length::Fixed(90.0))
                                    .style(style::editor_style);
                                let editor = if active {
                                    editor
                                } else {
                                    editor.on_action(move |action| {
                                        Message::ContractEdited(node.id, index, action)
                                    })
                                };
                                sections = sections.push(column![
                                    text(format!("Section {} · Static", index + 1))
                                        .size(style::TEXT_OVERLINE)
                                        .color(style::TEXT_DIM),
                                    editor,
                                ]
                                .spacing(style::SPACE_XS));
                            }
                        }
                        crate::model::ContractSection::Skill(path) => {
                            let value = path.display().to_string();
                            let field = style::field("Skill path", &value).width(Length::Fill);
                            let field = if active {
                                field
                            } else {
                                field.on_input(move |value| {
                                    Message::SetContractSkill(node.id, index, value)
                                })
                            };
                            sections = sections.push(column![
                                text(format!("Section {} · Skill", index + 1))
                                    .size(style::TEXT_OVERLINE)
                                    .color(style::TEXT_DIM),
                                field,
                            ]
                            .spacing(style::SPACE_XS));
                        }
                        crate::model::ContractSection::Input => {
                            sections = sections.push(text(format!(
                                "Section {} · received input",
                                index + 1
                            ))
                            .size(style::TEXT_SECONDARY)
                            .color(style::TEXT_MUTED));
                        }
                    }
                }
                cards = cards.push(card_with_header(
                    &node.title,
                    "Contract",
                    node.kind.template_category(),
                    sections.into(),
                ));
            }
            NodeKind::Image { path } => {
                cards = cards.push(input_file_card(
                    node.id,
                    &node.title,
                    "Image",
                    path,
                    BrowseKind::Image,
                    PathField::Image,
                    active,
                ));
            }
            NodeKind::Media { path } => {
                cards = cards.push(input_file_card(
                    node.id,
                    &node.title,
                    "Media",
                    path,
                    BrowseKind::Media,
                    PathField::Media,
                    active,
                ));
            }
            NodeKind::Scope { root, .. } => {
                let max_file = app.draft(
                    node.id,
                    "max_file_bytes",
                    match &node.kind {
                        NodeKind::Scope { max_file_bytes, .. } => max_file_bytes.to_string(),
                        _ => String::new(),
                    },
                );
                let max_total = app.draft(
                    node.id,
                    "max_total_bytes",
                    match &node.kind {
                        NodeKind::Scope {
                            max_total_bytes, ..
                        } => max_total_bytes.to_string(),
                        _ => String::new(),
                    },
                );

                let root_value =
                    style::field("Scope root", root.to_str().unwrap_or("")).width(Length::Fill);
                let root_value = if active {
                    root_value
                } else {
                    root_value.on_input(move |value| {
                        Message::SetNodePathString(node.id, PathField::ScopeRoot, value)
                    })
                };
                let file_limit = style::field("Max file bytes", &max_file);
                let file_limit = if active {
                    file_limit
                } else {
                    file_limit.on_input(move |value| {
                        Message::SetScopeLimit(node.id, ScopeLimit::MaxFileBytes, value)
                    })
                };
                let total_limit = style::field("Max total bytes", &max_total);
                let total_limit = if active {
                    total_limit
                } else {
                    total_limit.on_input(move |value| {
                        Message::SetScopeLimit(node.id, ScopeLimit::MaxTotalBytes, value)
                    })
                };

                cards = cards.push(card_with_header(
                    &node.title,
                    "Scope",
                    node.kind.template_category(),
                    column![
                        row![
                            root_value,
                            style::pill(
                                "File",
                                style::secondary_button,
                                (!active).then_some(Message::BrowseNodePath(
                                    node.id,
                                    BrowseKind::ScopeFile
                                ))
                            ),
                            style::pill(
                                "Folder",
                                style::secondary_button,
                                (!active).then_some(Message::BrowseNodePath(
                                    node.id,
                                    BrowseKind::ScopeDirectory
                                ))
                            ),
                        ]
                        .spacing(style::SPACE_SM)
                        .align_y(Alignment::Center),
                        row![file_limit, total_limit]
                            .spacing(style::SPACE_SM)
                            .align_y(Alignment::Center),
                        crate::ui::field_error(app.field_error(node.id, "max_file_bytes")),
                        crate::ui::field_error(app.field_error(node.id, "max_total_bytes")),
                        text("Byte limits apply to each file and to the whole scope.")
                            .size(style::TEXT_SECONDARY)
                            .color(style::TEXT_DIM),
                    ]
                    .spacing(style::SPACE_MD)
                    .width(Length::Fill)
                    .into(),
                ));
            }
            _ => {}
        }
    }

    if count == 0 {
        if app.visible_pending_human().is_none() {
            content = content.push(style::actionable_empty_state(
                "No inputs yet",
                "Add an input node to provide values for a run.",
                vec![style::pill(
                    "Browse input blocks",
                    style::secondary_button,
                    Some(Message::OpenLibraryCategory(Some("Input".to_owned()))),
                )],
            ));
        }
    } else {
        content = content.push(cards);
    }

    scrollable(content)
        .direction(style::scrollable_direction())
        .style(style::scrollable_style)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn human_gate<'a>(
    app: &'a Forseti,
    run_id: RunId,
    pending: &'a PendingHuman,
) -> Element<'a, Message> {
    let mut incoming = row![].spacing(style::SPACE_SM).width(Length::Fill);
    for value in &pending.values {
        match value.value.as_ref() {
            Value::Image(image) => {
                incoming = incoming.push(
                    column![
                        text(value.source_title.clone())
                            .size(style::TEXT_OVERLINE)
                            .color(style::TEXT_MUTED),
                        thumbnail((*image.bytes).clone()),
                    ]
                    .spacing(2),
                );
            }
            other => {
                incoming = incoming.push(
                    container(
                        column![
                            text(value.source_title.clone())
                                .size(style::TEXT_OVERLINE)
                                .font(style::semibold())
                                .color(style::TEXT_MUTED),
                            text(other.text_preview())
                                .size(style::TEXT_SECONDARY)
                                .color(style::TEXT),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                    )
                    .width(Length::Fill)
                    .style(style::card_style)
                    .padding(style::SPACE_SM),
                );
            }
        }
    }

    let submitting = app.active_tab().human_decision_in_flight == Some((run_id, pending.node_id));
    let header = column![
        text(format!("Human gate: {}", pending.title))
            .size(style::TEXT_BODY)
            .font(style::semibold())
            .color(style::WARNING),
        text(if pending.instructions.is_empty() {
            "Approve or reject this run.".to_owned()
        } else {
            pending.instructions.clone()
        })
        .size(style::TEXT_SECONDARY)
        .color(style::TEXT_MUTED),
    ]
    .spacing(style::SPACE_XS)
    .width(Length::Fill);

    let mut answers = column![].spacing(style::SPACE_SM).width(Length::Fill);
    if !pending.parameters.is_empty() {
        answers = answers.push(
            text("ANSWERS")
                .size(style::TEXT_OVERLINE)
                .font(style::semibold())
                .color(style::TEXT_MUTED),
        );
    }
    let mut missing_required = false;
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
        let mut field = column![
            text(prompt)
                .size(style::TEXT_OVERLINE)
                .color(style::TEXT_MUTED),
            style::field(&parameter.name, &draft)
                .width(Length::Fill)
                .on_input(move |value| {
                    Message::SetHumanAnswer(pending.node_id, parameter.name.clone(), value)
                }),
        ]
        .spacing(2)
        .width(Length::Fill);
        if parameter.required && draft.trim().is_empty() {
            missing_required = true;
            field = field.push(
                text("Required before approval")
                    .size(style::TEXT_OVERLINE)
                    .color(style::ERROR),
            );
        }
        answers = answers.push(field);
    }
    let decision_label = if submitting {
        "Submitting…"
    } else {
        "Approve"
    };
    let reject_label = if submitting {
        "Submitting…"
    } else {
        "Reject"
    };
    let actions = row![
        style::pill(
            decision_label,
            style::primary_button,
            (!submitting && !missing_required).then_some(Message::HumanDecision(true)),
        ),
        style::pill(
            reject_label,
            style::danger_button,
            (!submitting).then_some(Message::HumanDecision(false)),
        ),
    ]
    .spacing(style::SPACE_SM);

    style::warning_panel(
        column![header, incoming, answers, actions]
            .spacing(style::SPACE_MD)
            .width(Length::Fill),
    )
}

fn thumbnail(bytes: Vec<u8>) -> Element<'static, Message> {
    crate::ui::image_frame(bytes, 110.0, 56.0)
}

fn tool_approval<'a>(
    approval: &'a crate::app::PendingApprovalView,
    enabled: bool,
    submitting: bool,
) -> Element<'a, Message> {
    use iced::widget::button;
    let approve_label = if submitting {
        "Submitting…"
    } else {
        "Approve"
    };
    let reject_label = if submitting {
        "Submitting…"
    } else {
        "Reject"
    };
    container(
        column![
            text(format!(
                "Approval required · {} · {}",
                approval.call.agent_id,
                approval.call.tool.name()
            ))
            .size(style::TEXT_BODY)
            .font(style::semibold())
            .color(style::WARNING),
            text(serde_json::to_string_pretty(&approval.call.arguments).unwrap_or_default())
                .size(style::TEXT_MONO)
                .font(style::monospace())
                .color(style::TEXT_MUTED),
            text(format!(
                "Rules: {}",
                approval.call.matched_rule_ids.join(", ")
            ))
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_DIM),
            row![
                button(text(approve_label).size(style::TEXT_BODY))
                    .padding(style::BUTTON_PADDING)
                    .style(style::primary_button)
                    .on_press_maybe(enabled.then_some(Message::ApproveCall(approval.approval.id))),
                button(text(reject_label).size(style::TEXT_BODY))
                    .padding(style::BUTTON_PADDING)
                    .style(style::danger_button)
                    .on_press_maybe(enabled.then_some(Message::RejectCall(approval.approval.id))),
            ]
            .spacing(style::SPACE_SM),
        ]
        .spacing(style::SPACE_SM),
    )
    .padding(style::SPACE_MD)
    .width(Length::Fill)
    .style(style::card_style)
    .into()
}

/// The human side of a chat-started workflow: the transcript of every turn
/// (one turn is one run) and the composer that starts the next one.
fn conversation<'a>(
    app: &Forseti,
    record: Option<&ConversationRecord>,
    start: &StartDefinition,
) -> Element<'a, Message> {
    let active = app.run_active();
    let draft = app.active_tab().conversation_draft.as_str();
    let attached = |kind: StartInputKind| {
        app.active_tab()
            .conversation_attachments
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

    let mut body = column![].spacing(style::SPACE_MD).width(Length::Fill);

    let mut transcript = column![].spacing(style::SPACE_SM).width(Length::Fill);
    match record {
        None => {
            transcript = transcript.push(
                text("Send a message to start the first run of this workflow.")
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_DIM),
            )
        }
        Some(record) => {
            for message in &record.messages {
                let author = match message.author {
                    crate::task::MessageAuthor::User => "You",
                    _ => "Workflow",
                };
                let mut turn = column![
                    row![
                        text(author)
                            .size(style::TEXT_OVERLINE)
                            .font(style::semibold())
                            .color(style::TEXT_MUTED),
                        text(format!("run {}", message.run_id.0))
                            .size(style::TEXT_OVERLINE)
                            .color(style::TEXT_DIM),
                    ]
                    .spacing(style::SPACE_SM),
                    text(message.body.clone())
                        .size(style::TEXT_BODY)
                        .color(style::TEXT)
                        .width(Length::Fill),
                ]
                .spacing(style::SPACE_XS);
                for (kind, path) in &message.attachments {
                    turn = turn.push(
                        text(format!("{} · {}", kind.label(), path.display()))
                            .size(style::TEXT_OVERLINE)
                            .color(style::TEXT_DIM),
                    );
                }
                transcript = transcript.push(
                    container(turn)
                        .padding(style::SPACE_MD)
                        .width(Length::Fill)
                        .style(style::card_style),
                );
            }
        }
    }
    body = body.push(
        scrollable(transcript)
            .height(Length::Fixed(220.0))
            .style(style::scrollable_style),
    );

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
        body = body.push(
            text(format!("Starts with {summary}"))
                .size(style::TEXT_OVERLINE)
                .color(style::TEXT_DIM),
        );
    }

    let mut attachments = row![].spacing(style::SPACE_SM).align_y(Alignment::Center);
    for input in &start.inputs {
        if matches!(input.kind, StartInputKind::Text) {
            continue;
        }
        let (label, message) = match attached(input.kind) {
            Some(path) => (
                format!(
                    "{}: {}",
                    input.kind.label(),
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string())
                ),
                Message::ConversationRemoveAttachment(input.kind),
            ),
            None => (
                format!("Attach {}", input.kind.label()),
                Message::ConversationAttach(input.kind),
            ),
        };
        attachments = attachments.push(
            button(text(label).size(style::TEXT_SECONDARY))
                .padding(style::COMPACT_PADDING)
                .style(if matches!(message, Message::ConversationAttach(_)) {
                    style::ghost_button
                } else {
                    style::secondary_button
                })
                .on_press_maybe((!active).then_some(message)),
        );
    }
    body = body.push(attachments);

    body = body.push(
        text_input("Send a message to this workflow…", draft)
            .padding(style::BUTTON_PADDING)
            .size(style::TEXT_BODY)
            .style(style::field_style)
            .on_input(Message::ConversationDraft)
            .on_submit_maybe(can_send.then_some(Message::SendConversationMessage)),
    );
    body = body.push(
        row![
            button(text("Send").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::primary_button)
                .on_press_maybe(can_send.then_some(Message::SendConversationMessage)),
            button(text("New thread").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::ghost_button)
                .on_press_maybe((!active).then_some(Message::NewConversation)),
            space().width(Length::Fill),
        ]
        .spacing(style::SPACE_SM),
    );

    container(body)
        .padding(style::SPACE_LG)
        .width(Length::Fill)
        .style(style::card_style)
        .into()
}

fn card_with_header<'a>(
    title: &str,
    kind: &'static str,
    category: &'static str,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    crate::ui::card(
        column![
            row![
                text(title.to_owned())
                    .size(style::TEXT_BODY)
                    .font(style::semibold())
                    .color(style::TEXT),
                style::badge(kind, style::kind_color(category)),
                space().width(Length::Fill),
            ]
            .spacing(style::SPACE_SM)
            .align_y(Alignment::Center),
            content,
        ]
        .spacing(style::SPACE_MD)
        .width(Length::Fill),
    )
}

fn input_file_card<'a>(
    id: crate::model::NodeId,
    title: &str,
    kind: &'static str,
    path: &'a std::path::Path,
    browse: BrowseKind,
    field: PathField,
    active: bool,
) -> Element<'a, Message> {
    let metadata = std::fs::metadata(path)
        .ok()
        .map(|metadata| format!("{} bytes", metadata.len()))
        .unwrap_or_else(|| "Not found until the run resolves it".into());
    let hint = match browse {
        BrowseKind::Image => "PNG, JPEG, GIF, or WebP",
        _ => "Any local file; not decoded before the run",
    };
    let path_input = style::field("", path.to_str().unwrap_or("")).width(Length::Fill);
    let path_input = if active {
        path_input
    } else {
        path_input.on_input(move |value| Message::SetNodePathString(id, field, value))
    };
    let mut body = column![
        row![
            path_input,
            style::pill(
                "Browse",
                style::secondary_button,
                (!active).then_some(Message::BrowseNodePath(id, browse))
            ),
            space().width(Length::Fill),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
        text(metadata)
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_MUTED),
        text(hint)
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_DIM),
    ]
    .spacing(style::SPACE_SM)
    .width(Length::Fill);
    if matches!(browse, BrowseKind::Image) {
        body = body.push(image_preview(path));
    }
    card_with_header(title, kind, "Input", body.into())
}

fn image_preview(path: &std::path::Path) -> Element<'_, Message> {
    if path.as_os_str().is_empty() {
        return text("Choose a supported image to preview it here.")
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_DIM)
            .into();
    }
    let Ok(bytes) = std::fs::read(path) else {
        return text("Preview unavailable: file is missing or unreadable.")
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_DIM)
            .into();
    };
    crate::ui::image_frame_centered(bytes, 280.0, 160.0)
}
