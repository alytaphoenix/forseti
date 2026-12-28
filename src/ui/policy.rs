use iced::{
    Element, Length,
    widget::{button, column, row, text},
};

use crate::{
    app::{Forseti, Message, PolicyRuleField},
    model::{DefaultEffect, RuleEffect},
    ui::{style, text_input_field},
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let tab = app.active_tab();
    let default_choice = |label: &'static str, effect: DefaultEffect| {
        button(text(label).size(style::TEXT_BODY))
            .padding(style::BUTTON_PADDING)
            .style(if tab.policy_default_effect == effect {
                style::selected_tab
            } else {
                style::secondary_button
            })
            .on_press(Message::PolicyDefaultEffect(effect))
    };
    let mut content = column![
        style::section_title("Workflow policy"),
        text("Choose what happens when no rule matches a tool call. Matching rules take precedence; Deny beats Require approval, which beats Allow.")
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_MUTED)
            .width(Length::Fill),
        row![
            default_choice("Block unmatched tools (recommended)", DefaultEffect::Deny),
            default_choice("Allow unmatched tools", DefaultEffect::Allow),
        ]
        .spacing(style::SPACE_SM)
        .width(Length::Fill),
        text_input_field(
            "Maximum tool calls per run (blank = unlimited)",
            &tab.policy_max_calls,
            Message::PolicyMaxCalls,
        ),
        text_input_field(
            "Maximum tasks per run",
            &tab.policy_max_tasks,
            Message::PolicyMaxTasks,
        ),
        text_input_field(
            "Maximum nested delegation depth",
            &tab.policy_depth,
            Message::PolicyDepth,
        ),
        row![
            style::section_title("Rules"),
            space_fill(),
            style::pill("Add rule", style::secondary_button, Some(Message::PolicyAddRule)),
        ]
        .spacing(style::SPACE_SM)
        .align_y(iced::Alignment::Center),
    ]
    .spacing(style::SPACE_MD)
    .width(Length::Fill);

    if tab.policy_rules.is_empty() {
        content = content.push(
            text("No custom rules. The default policy applies to unmatched tools.")
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_DIM),
        );
    }
    for (index, rule) in tab.policy_rules.iter().enumerate() {
        let effect_choice = |label: &'static str, effect: RuleEffect| {
            button(text(label).size(style::TEXT_SECONDARY))
                .padding(style::COMPACT_PADDING)
                .style(if rule.effect == effect {
                    style::selected_tab
                } else {
                    style::ghost_button
                })
                .on_press(Message::PolicyRuleEffect(index, effect))
        };
        let card = column![
            row![
                text(format!("Rule {}", index + 1))
                    .size(style::TEXT_BODY)
                    .font(style::semibold())
                    .color(style::TEXT),
                space_fill(),
                style::pill(
                    "Remove",
                    style::ghost_button,
                    Some(Message::PolicyRemoveRule(index))
                ),
            ]
            .spacing(style::SPACE_SM)
            .align_y(iced::Alignment::Center),
            text_input_field("Rule ID", &rule.id, move |value| {
                Message::PolicyRuleText(index, PolicyRuleField::Id, value)
            }),
            text_input_field(
                "Agent IDs (comma-separated; empty = all)",
                &rule.agent_ids,
                move |value| { Message::PolicyRuleText(index, PolicyRuleField::Agents, value) }
            ),
            text_input_field(
                "Tool names (comma-separated; empty = all)",
                &rule.tool_names,
                move |value| { Message::PolicyRuleText(index, PolicyRuleField::Tools, value) }
            ),
            row![
                effect_choice("Allow", RuleEffect::Allow),
                effect_choice("Require approval", RuleEffect::RequireApproval),
                effect_choice("Deny", RuleEffect::Deny),
            ]
            .spacing(style::SPACE_SM),
            text_input_field(
                "Argument JSON Schema",
                &rule.argument_schema,
                move |value| { Message::PolicyRuleText(index, PolicyRuleField::Schema, value) }
            ),
        ]
        .spacing(style::SPACE_SM)
        .width(Length::Fill);
        content = content.push(crate::ui::card(card));
    }
    content.into()
}

fn space_fill() -> iced::widget::Space {
    iced::widget::space().width(Length::Fill)
}
