use iced::{
    Alignment, Element, Length,
    widget::{button, column, container, row, scrollable, space, text},
};

use crate::{
    app::{Forseti, Message, SidebarSection},
    model::{NodeKind, SectionId},
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    match app.sidebar_section {
        SidebarSection::Blocks => blocks(app),
        SidebarSection::Outline => outline(app),
    }
}

fn blocks(app: &Forseti) -> Element<'_, Message> {
    let favorites = app.library.favorites();
    let query = app.sidebar_search.trim().to_lowercase();
    let mut content = column![
        button(text("Browse all blocks").size(style::TEXT_BODY))
            .width(Length::Fill)
            .padding(style::COMPACT_PADDING)
            .style(style::secondary_button)
            .on_press(Message::OpenLibraryCategory(None)),
        style::field("Search favorites", &app.sidebar_search)
            .width(Length::Fill)
            .on_input(Message::SidebarSearch),
        style::field_label("Favorites"),
    ]
    .spacing(style::SPACE_SM)
    .width(Length::Fill);

    let mut shown = 0;
    for template in favorites {
        if !query.is_empty() && !template.name.to_lowercase().contains(&query) {
            continue;
        }
        shown += 1;
        let id = template.id.clone();
        let add_id = id.clone();
        content = content.push(
            container(
                column![
                    button(
                        text(template.name.clone())
                            .size(style::TEXT_BODY)
                            .color(style::TEXT)
                            .width(Length::Fill),
                    )
                    .padding(0)
                    .style(style::ghost_button)
                    .on_press(Message::AddTemplate(add_id)),
                    row![
                        style::kind_badge(template.blueprint.kind.template_category()),
                        space().width(Length::Fill),
                        style::compact_pill(
                            "Add",
                            style::secondary_button,
                            Some(Message::AddTemplate(id.clone())),
                        ),
                        style::compact_pill(
                            "Unpin",
                            style::ghost_button,
                            Some(Message::LibraryUnpin(id)),
                        ),
                    ]
                    .spacing(style::SPACE_XS)
                    .align_y(Alignment::Center),
                ]
                .spacing(style::SPACE_XS),
            )
            .padding(style::SPACE_SM)
            .width(Length::Fill)
            .style(style::card_style),
        );
    }
    if shown == 0 {
        content = content.push(style::empty_state(
            "No favorites yet",
            "Pin templates from the Library",
        ));
    }
    scrollable(content)
        .direction(style::scrollable_direction())
        .style(style::scrollable_style)
        .height(Length::Fill)
        .into()
}

fn outline(app: &Forseti) -> Element<'_, Message> {
    let order = app
        .active_tab()
        .workflow
        .section_aware_order()
        .unwrap_or_else(|_| app.active_tab().workflow.nodes.keys().copied().collect());
    if order.is_empty() {
        return style::empty_state("Empty workflow", "Add blocks or use the agent starter.");
    }
    let mut items = column![].spacing(style::SPACE_XS).width(Length::Fill);
    let mut group: Option<SectionId> = None;
    let mut grouped = false;
    for id in order {
        let Some(node) = app.active_tab().workflow.nodes.get(&id) else {
            continue;
        };
        let section = app.active_tab().workflow.section_of(id);
        if !grouped || section != group {
            grouped = true;
            group = section;
            let frame = section.and_then(|id| app.active_tab().workflow.sections.get(&id));
            let color = frame
                .and_then(|frame| {
                    app.active_tab()
                        .runner
                        .as_ref()
                        .map(|runner| style::section_status_color(runner.section_status(frame.id)))
                })
                .unwrap_or(style::TEXT_DIM);
            let label = frame
                .map(|frame| frame.name.clone())
                .unwrap_or_else(|| "Other blocks".to_owned());
            items = items.push(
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
        items = items.push(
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
                    .align_y(Alignment::Center),
                )
                .padding([2.0, style::SPACE_XS])
                .style(style::ghost_button)
                .on_press_maybe((!app.run_active()).then_some(Message::CanvasSelectNode(id)),),
            ]
            .spacing(style::SPACE_XS)
            .width(Length::Fill),
        );
    }
    scrollable(items)
        .direction(style::scrollable_direction())
        .style(style::scrollable_style)
        .height(Length::Fill)
        .into()
}
