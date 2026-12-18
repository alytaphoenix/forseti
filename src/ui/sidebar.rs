use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text},
};

use crate::{
    app::{Forseti, Message},
    model::{NodeKind, SectionId},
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
        style::section_title("outline"),
        outline(app),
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

/// The workflow as the runner will walk it: every section as one group of
/// blocks, unsectioned blocks under "Other blocks".
fn outline(app: &Forseti) -> Element<'_, Message> {
    let order = app
        .workflow
        .section_aware_order()
        .unwrap_or_else(|_| app.workflow.nodes.keys().copied().collect());
    if order.is_empty() {
        return style::empty_state("Empty canvas", "Add a Start block to begin.");
    }
    let mut outline = column![].spacing(style::SPACE_XS).width(Length::Fill);
    let mut group: Option<SectionId> = None;
    let mut grouped = false;
    for id in order {
        let Some(node) = app.workflow.nodes.get(&id) else {
            continue;
        };
        let section = app.workflow.section_of(id);
        if !grouped || section != group {
            grouped = true;
            group = section;
            let frame = section.and_then(|id| app.workflow.sections.get(&id));
            let color = frame
                .and_then(|frame| {
                    app.runner
                        .as_ref()
                        .map(|runner| style::section_status_color(runner.section_status(frame.id)))
                })
                .unwrap_or(style::TEXT_DIM);
            let label = frame
                .map(|frame| frame.name.clone())
                .unwrap_or_else(|| "Other blocks".to_owned());
            outline = outline.push(
                button(
                    row![
                        style::dot(color, 7.0),
                        text(label)
                            .size(style::TEXT_SECONDARY)
                            .font(style::semibold())
                            .color(style::TEXT_MUTED),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                )
                .padding([2.0, style::SPACE_XS])
                .style(style::ghost_button)
                .on_press_maybe(section.map(Message::CanvasSelectSection)),
            );
        }
        let marker = match &node.kind {
            NodeKind::Start(_) | NodeKind::End(_) => node.kind.kind_label(),
            _ => "",
        };
        outline = outline.push(
            row![
                space().width(style::SPACE_MD),
                button(
                    row![
                        style::dot(style::kind_color(node.kind.template_category()), 6.0),
                        text(node.title.clone())
                            .size(style::TEXT_BODY)
                            .color(style::TEXT)
                            .width(Length::Fill),
                        text(marker)
                            .size(style::TEXT_OVERLINE)
                            .color(style::TEXT_DIM),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center)
                )
                .padding([2.0, style::SPACE_XS])
                .style(style::ghost_button)
                .on_press_maybe((!app.run_active()).then_some(Message::CanvasSelectNode(id))),
            ]
            .spacing(style::SPACE_XS)
            .width(Length::Fill),
        );
    }
    outline.into()
}
