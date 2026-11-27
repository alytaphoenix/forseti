use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text},
};

use crate::{
    app::{Forseti, Message},
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let favorites = app.library.favorites();
    let mut content = column![
        column![
            text("Library")
                .size(style::TEXT_PANEL_TITLE)
                .font(style::semibold())
                .color(style::TEXT),
            text("Reusable building blocks")
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_DIM),
        ]
        .spacing(style::SPACE_XS),
        button(text("Open Library").size(style::TEXT_BODY))
            .width(Length::Fill)
            .padding(style::BUTTON_PADDING)
            .style(style::secondary_button)
            .on_press(Message::OpenLibrary),
        style::section_title("favorites"),
    ]
    .spacing(style::SPACE_LG)
    .width(Length::Fill);

    if favorites.is_empty() {
        content = content.push(style::empty_state(
            "No favorites yet",
            "Pin templates from the Library",
        ));
    } else {
        for template in favorites {
            let id = template.id.clone();
            let add_id = id.clone();
            content = content.push(
                container(
                    column![
                        button(
                            container(
                                text(template.name.clone())
                                    .size(style::TEXT_BODY)
                                    .font(style::semibold())
                                    .color(style::TEXT)
                                    .width(Length::Fill)
                            )
                            .width(Length::Fill)
                        )
                        .padding(0)
                        .style(style::ghost_button)
                        .on_press(Message::AddTemplate(add_id)),
                        row![style::kind_badge(
                            template.blueprint.kind.template_category()
                        ),]
                        .spacing(style::SPACE_SM),
                        row![
                            style::compact_pill(
                                "Add",
                                style::secondary_button,
                                Some(Message::AddTemplate(id.clone()))
                            ),
                            style::compact_pill(
                                "Unpin",
                                style::ghost_button,
                                Some(Message::LibraryUnpin(id))
                            ),
                            space().width(Length::Fill),
                        ]
                        .spacing(style::SPACE_SM)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(style::SPACE_SM),
                )
                .padding(style::SPACE_MD)
                .width(Length::Fill)
                .style(style::card_style),
            );
        }
    }

    container(
        scrollable(content.padding(style::SPACE_LG))
            .direction(style::scrollable_direction())
            .style(style::scrollable_style),
    )
    .width(Length::Fixed(style::SIDEBAR_WIDTH))
    .height(Length::Fill)
    .style(style::panel_style)
    .into()
}
