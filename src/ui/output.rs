use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text, text_editor},
};

use crate::{
    app::{Forseti, Message},
    model::{NodeKind, SectionId, Value},
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let mut outputs = app
        .active_tab()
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
    // Tabs follow the order the runner visits blocks, so the results of one
    // section are read together.
    let order = app
        .active_tab()
        .workflow
        .section_aware_order()
        .unwrap_or_default();
    outputs.sort_by_key(|node| {
        (
            order
                .iter()
                .position(|id| *id == node.id)
                .unwrap_or(usize::MAX),
            node.id,
        )
    });
    let selected = app
        .active_tab()
        .output_selected
        .filter(|id| outputs.iter().any(|node| node.id == *id))
        .or_else(|| outputs.first().map(|node| node.id));
    let node = selected.and_then(|id| app.active_tab().workflow.nodes.get(&id));
    let run = selected.and_then(|id| app.node_run(id));

    let mut actions = row![].spacing(style::SPACE_SM).align_y(Alignment::Center);
    if let (Some(id), Some(run)) = (selected, run) {
        if !run.received.is_empty() {
            actions = actions.push(style::pill(
                "Save",
                style::secondary_button,
                Some(Message::SaveOutput(id)),
            ));
        }
        let copy_text = output_copy_text(app, id);
        if copy_text.trim().is_empty() {
            actions = actions.push(
                text("Nothing textual to copy")
                    .size(style::TEXT_OVERLINE)
                    .color(style::TEXT_DIM),
            );
        } else {
            actions = actions.push(style::pill(
                "Copy",
                style::ghost_button,
                Some(Message::CopyOutput(id)),
            ));
        }
    }

    let mut content = column![
        row![
            text("Output")
                .size(style::TEXT_PANEL_TITLE)
                .font(style::semibold())
                .color(style::TEXT),
            style::count_badge(outputs.len()),
            space().width(Length::Fill),
            actions,
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center)
    ]
    .spacing(style::SPACE_LG)
    .width(Length::Fill);
    if let Some(notice) = &app.active_tab().action_notice {
        content = content.push(
            text(notice.clone())
                .size(style::TEXT_SECONDARY)
                .color(style::SUCCESS),
        );
    }

    if outputs.is_empty() {
        content = content.push(style::actionable_empty_state(
            "No output nodes",
            "Add an output node to inspect the results of a run.",
            vec![style::pill(
                "Browse output blocks",
                style::secondary_button,
                Some(Message::OpenLibraryCategory(Some("Output".to_owned()))),
            )],
        ));
        return panel(content);
    }

    let mut tabs = row![].spacing(style::SPACE_XS);
    let mut group: Option<SectionId> = None;
    let mut grouped = false;
    for node in &outputs {
        let section = app.active_tab().workflow.section_of(node.id);
        if !grouped || section != group {
            grouped = true;
            group = section;
            if let Some(frame) = section.and_then(|id| app.active_tab().workflow.sections.get(&id))
            {
                let label = match app.active_tab().runner.as_ref() {
                    Some(runner) => format!(
                        "{} · {}",
                        frame.name,
                        style::section_status_label(runner.section_status(frame.id))
                    ),
                    None => frame.name.clone(),
                };
                tabs = tabs.push(
                    text(label)
                        .size(style::TEXT_OVERLINE)
                        .color(style::TEXT_DIM),
                );
            }
        }
        let active = Some(node.id) == selected;
        tabs = tabs.push(
            button(text(node.title.clone()).size(style::TEXT_SECONDARY))
                .padding([style::SPACE_XS, style::SPACE_MD])
                .style(if active {
                    style::selected_tab
                } else {
                    style::ghost_button
                })
                .on_press(Message::SelectOutput(node.id)),
        );
    }
    content = content.push(container(tabs).padding(style::SPACE_XS).style(|_theme| {
        iced::widget::container::Style {
            background: Some(iced::Background::Color(style::PANEL_RAISED)),
            border: iced::Border {
                color: style::BORDER,
                width: 1.0,
                radius: 999.0.into(),
            },
            ..iced::widget::container::Style::default()
        }
    }));

    let Some(node) = node else {
        return panel(content);
    };
    let Some(run) = run else {
        content = content.push(style::actionable_empty_state(
            "No results yet",
            "Run the workflow to see this output.",
            if app.run_active() {
                Vec::new()
            } else {
                vec![style::pill(
                    "Run workflow",
                    style::primary_button,
                    Some(Message::StartRun),
                )]
            },
        ));
        return panel(content);
    };

    let mut result = column![].spacing(style::SPACE_MD).width(Length::Fill);
    if run.received.is_empty() {
        result = result.push(style::empty_state(
            "Nothing received",
            "This output did not receive a value.",
        ));
    }
    match &node.kind {
        NodeKind::TextOutput | NodeKind::End(_) => {
            result = result.push(
                text(
                    run.received
                        .iter()
                        .map(|value| match value.value.as_ref() {
                            Value::Text(value) => value.clone(),
                            Value::Boolean(value) => value.to_string(),
                            other => other.text_preview(),
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
                .size(style::TEXT_BODY)
                .color(style::TEXT)
                .width(Length::Fill),
            );
        }
        NodeKind::CodeOutput { language } => {
            if let Some(editor) = app.active_tab().output_contents.get(&node.id) {
                result = result.push(
                    text_editor(editor)
                        .padding(style::EDITOR_PADDING)
                        .size(style::TEXT_MONO)
                        .font(style::monospace())
                        .height(Length::Fixed(240.0))
                        .highlight(language, iced::highlighter::Theme::Base16Ocean)
                        .style(style::editor_style),
                );
            }
        }
        NodeKind::ImageOutput => {
            for received in &run.received {
                match received.value.as_ref() {
                    Value::Image(image) => {
                        result = result.push(crate::ui::image_frame_centered(
                            (*image.bytes).clone(),
                            520.0,
                            300.0,
                        ));
                    }
                    other => {
                        result = result.push(
                            text(other.text_preview())
                                .size(style::TEXT_SECONDARY)
                                .color(style::TEXT_MUTED),
                        );
                    }
                }
            }
        }
        NodeKind::MediaOutput => {
            for received in &run.received {
                match received.value.as_ref() {
                    Value::File(file) => {
                        let mime = mime_guess::from_path(&file.path).first_or_octet_stream();
                        result = result.push(
                            column![
                                text(
                                    file.path
                                        .file_name()
                                        .map(|name| name.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| "media".into())
                                )
                                .size(style::TEXT_BODY)
                                .font(style::semibold())
                                .color(style::TEXT),
                                text(file.path.to_string_lossy().into_owned())
                                    .size(style::TEXT_SECONDARY)
                                    .font(style::monospace())
                                    .color(style::TEXT_MUTED),
                                text(format!("{mime} · {} bytes", file.bytes.len()))
                                    .size(style::TEXT_SECONDARY)
                                    .color(style::TEXT_DIM),
                            ]
                            .spacing(style::SPACE_XS),
                        );
                    }
                    other => {
                        result = result.push(
                            text(other.text_preview())
                                .size(style::TEXT_SECONDARY)
                                .color(style::TEXT_MUTED),
                        );
                    }
                }
            }
        }
        _ => {}
    }

    content = content.push(
        container(result)
            .padding(style::SPACE_LG)
            .width(Length::Fill)
            .style(style::card_style),
    );

    for diagnostic in &run.diagnostics {
        content = content.push(style::error_callout(diagnostic, None));
    }

    panel(content)
}

pub fn output_copy_text(app: &Forseti, id: crate::model::NodeId) -> String {
    app.node_run(id)
        .map(|run| {
            run.received
                .iter()
                .filter(|received| received.value.is_textual())
                .map(|received| received.value.text_preview())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn panel(content: iced::widget::Column<'_, Message>) -> Element<'_, Message> {
    scrollable(content)
        .direction(style::scrollable_direction())
        .style(style::scrollable_style)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}
