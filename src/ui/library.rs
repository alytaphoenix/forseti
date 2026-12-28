use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, space, text},
};

use crate::{
    app::{Forseti, Message},
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let first_categories = ["All", "Input", "Triggers", "Agent", "Tool"];
    let second_categories = ["Logic", "Control", "Pipeline", "Output"];
    let filters = column![
        filter_row(app, &first_categories),
        filter_row(app, &second_categories),
    ]
    .spacing(style::SPACE_SM);

    let query = app.library_search.to_lowercase();
    let mut rows = column![].spacing(style::SPACE_MD).width(Length::Fill);
    let mut matches = 0usize;
    for template in app.library.all() {
        if let Some(category) = &app.library_category {
            if template.blueprint.kind.template_category() != category {
                continue;
            }
        }
        let kind = template.blueprint.kind.kind_label();
        let category = template.blueprint.kind.template_category();
        if !query.is_empty()
            && !template.name.to_lowercase().contains(&query)
            && !template.description.to_lowercase().contains(&query)
            && !kind.to_lowercase().contains(&query)
        {
            continue;
        }
        let pinned = app.library.favorite_ids().contains(&template.id);
        let custom = template.id.as_str().starts_with("user:");
        let add_id = template.id.clone();
        let pin_id = template.id.clone();
        let duplicate_id = template.id.clone();
        let delete_id = template.id.clone();
        let mut controls = row![
            style::pill(
                "Add & configure",
                style::secondary_button,
                (!app.run_active()).then_some(Message::LibraryAdd(add_id))
            ),
            if pinned {
                style::pill(
                    "Unpin",
                    style::ghost_button,
                    (!app.library_read_only).then_some(Message::LibraryUnpin(pin_id)),
                )
            } else {
                style::pill(
                    "Pin",
                    style::ghost_button,
                    (!app.library_read_only).then_some(Message::LibraryPin(pin_id)),
                )
            },
            style::pill(
                "Duplicate",
                style::ghost_button,
                (!app.library_read_only).then_some(Message::LibraryDuplicate(duplicate_id))
            ),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center);
        if custom {
            controls = controls.push(style::pill(
                "Delete",
                style::danger_button,
                (!app.library_read_only).then_some(Message::LibraryDeleteRequest(delete_id)),
            ));
        }
        matches += 1;
        rows = rows.push(
            container(
                column![
                    row![
                        text(template.name.clone())
                            .size(15.0)
                            .font(style::semibold())
                            .color(style::TEXT),
                        style::badge(kind, style::kind_color(category)),
                        style::badge(category, style::NEUTRAL),
                        space().width(Length::Fill),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                    text(template.description.clone())
                        .size(style::TEXT_SECONDARY)
                        .color(style::TEXT_MUTED)
                        .width(Length::Fill),
                    controls,
                ]
                .spacing(style::SPACE_MD)
                .width(Length::Fill),
            )
            .padding(style::SPACE_LG)
            .width(Length::Fill)
            .style(style::card_style),
        );
    }

    let mut body = column![
        row![
            column![
                text("Template library")
                    .size(style::TEXT_TITLE)
                    .font(style::semibold())
                    .color(style::TEXT),
                text("Pin reusable building blocks to the sidebar.")
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_DIM),
            ]
            .spacing(style::SPACE_XS),
            space().width(Length::Fill),
            style::pill("Close", style::ghost_button, Some(Message::CloseLibrary)),
        ]
        .spacing(style::SPACE_MD)
        .align_y(Alignment::Center),
        style::field("Search name, description, or kind", &app.library_search)
            .id(crate::app::library_search_id())
            .width(Length::Fill)
            .on_input(Message::LibrarySearch),
        filters,
    ]
    .spacing(style::SPACE_LG)
    .width(Length::Fill);

    if app.library_read_only {
        body = body.push(style::warning_callout(
            "Library is read-only",
            "The library file could not be read. Built-ins are available read-only.",
        ));
    }
    if let Some(error) = &app.library_error {
        body = body.push(style::error_callout(error.as_str(), None));
    }

    body = body.push(if matches == 0 {
        style::empty_state("No templates match", "Try a different search or category.")
    } else {
        rows.into()
    });

    crate::ui::large_dialog(app, body, 840.0)
}

fn filter_row(app: &Forseti, categories: &[&'static str]) -> iced::widget::Row<'static, Message> {
    let mut filters = row![].spacing(style::SPACE_SM);
    for category in categories {
        let selected = match *category {
            "All" => app.library_category.is_none(),
            value => app.library_category.as_deref() == Some(value),
        };
        let message = match *category {
            "All" => Message::LibraryCategory(None),
            value => Message::LibraryCategory(Some(value.to_owned())),
        };
        filters = filters.push(filter_pill(*category, selected, message));
    }
    filters
}

fn filter_pill(label: &'static str, selected: bool, message: Message) -> Element<'static, Message> {
    button(text(label).size(style::TEXT_SECONDARY))
        .padding([style::SPACE_XS, style::SPACE_MD])
        .style(if selected {
            style::selected_tab
        } else {
            style::ghost_button
        })
        .on_press(message)
        .into()
}
