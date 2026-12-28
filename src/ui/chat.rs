use iced::{
    Element, Length,
    widget::{button, column, container, row, scrollable, text, text_input},
};

use crate::{
    app::{Forseti, Message},
    task::MessageAuthor,
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let Some(task) = app.active_tab().selected_task.and_then(|id| {
        app.active_tab()
            .runtime_tasks
            .iter()
            .find(|task| task.id == id)
    }) else {
        return style::empty_state("Task chat", "Select an active or completed task.");
    };
    let mut messages = column![].spacing(style::SPACE_SM).width(Length::Fill);
    for message in &task.messages {
        let label = match message.author {
            MessageAuthor::User => "You",
            MessageAuthor::Agent => task.agent_id.as_str(),
            MessageAuthor::Reviewer => "Reviewer",
        };
        let color = match message.author {
            MessageAuthor::User => style::PRIMARY,
            MessageAuthor::Agent => style::SUCCESS,
            MessageAuthor::Reviewer => style::PINK,
        };
        messages = messages.push(
            container(
                column![
                    text(label)
                        .size(style::TEXT_OVERLINE)
                        .font(style::semibold())
                        .color(color),
                    text(message.body.clone())
                        .size(style::TEXT_BODY)
                        .color(style::TEXT_MUTED)
                        .width(Length::Fill),
                ]
                .spacing(style::SPACE_XS),
            )
            .padding(style::SPACE_SM)
            .width(Length::Fill)
            .style(style::card_style),
        );
    }
    let terminal = task.stage.is_terminal();
    let sending = app.active_tab().chat_send_in_flight;
    let can_send = app.selected_is_attached()
        && !terminal
        && !sending
        && !app.active_tab().chat_draft.trim().is_empty();
    let composer_input = text_input(
        "Send a follow-up to this agent…",
        &app.active_tab().chat_draft,
    )
    .padding(style::SPACE_SM)
    .width(Length::Fill);
    let composer_input = if sending {
        composer_input
    } else {
        composer_input
            .on_input(Message::ChatDraft)
            .on_submit_maybe(can_send.then_some(Message::SendChat))
    };
    let composer = row![
        composer_input,
        button(text(if sending { "Sending…" } else { "Send" }).size(style::TEXT_BODY))
            .padding(style::BUTTON_PADDING)
            .style(style::primary_button)
            .on_press_maybe(can_send.then_some(Message::SendChat)),
    ]
    .spacing(style::SPACE_SM)
    .align_y(iced::Alignment::Center);

    column![
        row![
            text(task.title.clone())
                .size(style::TEXT_BODY)
                .font(style::semibold())
                .color(style::TEXT),
            text(format!("{:?}", task.stage))
                .size(style::TEXT_OVERLINE)
                .color(style::TEXT_DIM),
        ]
        .spacing(style::SPACE_SM),
        text(task.instructions.clone())
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_MUTED),
        scrollable(messages).height(Length::Fill),
        composer,
    ]
    .spacing(style::SPACE_MD)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}
