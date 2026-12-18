use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text},
};

use crate::{
    app::{Forseti, Message},
    ui::style,
};

const MODAL_WIDTH: f32 = 840.0;
const MODAL_HEIGHT: f32 = 640.0;

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let categories = [
        "Input", "Agent", "Tool", "Logic", "Control", "Pipeline", "Output",
    ];
    let mut filters = row![].spacing(style::SPACE_SM);
    filters = filters.push(filter_pill(
        "All",
        app.library_category.is_none(),
        Message::LibraryCategory(None),
    ));
    for category in categories {
        filters = filters.push(filter_pill(
            category,
            app.library_category.as_deref() == Some(category),
            Message::LibraryCategory(Some(category.into())),
        ));
    }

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
                "Add",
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

    let list: Element<'_, Message> = if matches == 0 {
        style::empty_state("No templates match", "Try a different search or category.")
    } else {
        scrollable(rows)
            .direction(style::scrollable_direction())
            .style(style::scrollable_style)
            .height(Length::Fill)
            .into()
    };
    body = body.push(list);

    let panel = container(body.padding(style::SPACE_XL))
        .width(Length::Fixed(MODAL_WIDTH))
        .height(Length::Fixed(MODAL_HEIGHT))
        .style(crate::ui::modal_panel_style);
    container(panel)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(crate::ui::modal_backdrop_style)
        .into()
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
