use iced::{
    Element, Length,
    widget::{button, checkbox, column, container, row, space, text},
};

use crate::{
    app::{Forseti, Message},
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    container(
        container(
            column![
                style::section_title("Workflow policy"),
                text("Deny wins over approval, which wins over allow. Empty selectors match all.")
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_MUTED),
                row![
                    checkbox(app.policy_default_allow)
                        .label("Default allow")
                        .on_toggle(Message::PolicyDefaultAllow),
                    space().width(Length::Fill),
                ],
                row![
                    labelled("Max calls", &app.policy_max_calls, Message::PolicyMaxCalls),
                    labelled("Max tasks", &app.policy_max_tasks, Message::PolicyMaxTasks),
                    labelled("Delegation depth", &app.policy_depth, Message::PolicyDepth),
                ]
                .spacing(style::SPACE_MD),
                style::field_label("Rules JSON"),
                style::mono_field("[]", &app.policy_rules)
                    .on_input(Message::PolicyRules)
                    .width(Length::Fill),
                text("Rule fields: id, agent_ids, tool_names, argument_schema, effect.")
                    .size(style::TEXT_OVERLINE)
                    .color(style::TEXT_DIM),
                row![
                    space().width(Length::Fill),
                    button(text("Cancel").size(style::TEXT_BODY))
                        .padding(style::BUTTON_PADDING)
                        .style(style::ghost_button)
                        .on_press(Message::ClosePolicy),
                    button(text("Apply").size(style::TEXT_BODY))
                        .padding(style::BUTTON_PADDING)
                        .style(style::primary_button)
                        .on_press(Message::ConfirmPolicy),
                ]
                .spacing(style::SPACE_SM),
            ]
            .spacing(style::SPACE_MD)
            .width(Length::Fill),
        )
        .padding(style::SPACE_XL)
        .width(Length::Fixed(680.0))
        .style(style::panel_style),
    )
    .center_x(Length::Fill)
    .center_y(Length::Fill)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(style::app_background_style)
    .into()
}

fn labelled<'a>(
    label: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    column![
        style::field_label(label),
        style::field("", value)
            .on_input(on_input)
            .width(Length::Fill),
    ]
    .spacing(style::SPACE_XS)
    .width(Length::Fill)
    .into()
}
