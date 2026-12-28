use iced::{
    Alignment, Element, Length,
    widget::{button, checkbox, column, container, row, space, text},
};

use crate::{
    app::{Forseti, Message},
    ui::{style, text_input_field},
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let Some(form) = &app.orchestrator_form else {
        return space().into();
    };
    let mut workers =
        column![style::field_label("Workers (External MCP agents)")].spacing(style::SPACE_SM);
    for (index, worker) in form.workers.iter().enumerate() {
        workers = workers.push(
            container(
                row![
                    column![
                        text_input_field("Worker ID", &worker.agent_id, move |value| {
                            Message::OrchestratorWorkerId(index, value)
                        },),
                        text_input_field("Instructions", &worker.instructions, move |value| {
                            Message::OrchestratorWorkerInstructions(index, value)
                        },),
                    ]
                    .spacing(style::SPACE_XS)
                    .width(Length::Fill),
                    style::pill(
                        "Remove",
                        style::ghost_button,
                        Some(Message::OrchestratorRemoveWorker(index)),
                    ),
                ]
                .spacing(style::SPACE_MD)
                .align_y(Alignment::Center),
            )
            .padding(style::SPACE_SM)
            .style(style::card_style),
        );
    }
    let error: Element<'_, Message> = match &form.error {
        Some(error) => style::inline_error(error.as_str()),
        None => space().into(),
    };
    crate::ui::large_dialog(
        app,
        column![
            style::section_title("New orchestrator workflow"),
            text("A guided Chat coordinator connected to Start and End, with disconnected External workers.")
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_MUTED),
            column![
                style::field_label("Workflow name"),
                iced::widget::text_input("Workflow name", &form.name)
                    .id(crate::app::orchestrator_name_id())
                    .on_input(Message::OrchestratorName)
                    .padding(style::SPACE_SM)
                    .style(style::field_style)
                    .width(Length::Fill),
            ]
            .spacing(style::SPACE_XS),
            text_input_field(
                "Coordinator agent ID",
                &form.coordinator_id,
                Message::OrchestratorCoordinator,
            ),
            workers,
            row![
                style::pill("Add worker", style::secondary_button, Some(Message::OrchestratorAddWorker)),
                space().width(Length::Fill),
            ],
            checkbox(form.plan_review)
                .label("Require coordinator plan review")
                .on_toggle(Message::OrchestratorPlanReview),
            checkbox(form.diff_review)
                .label("Require coordinator diff review")
                .on_toggle(Message::OrchestratorDiffReview),
            error,
            row![
                space().width(Length::Fill),
                style::pill("Cancel", style::ghost_button, Some(Message::CloseOrchestrator)),
                button(text("Create workflow").size(style::TEXT_BODY))
                    .padding(style::BUTTON_PADDING)
                    .style(style::primary_button)
                    .on_press(Message::ConfirmOrchestrator),
            ]
            .spacing(style::SPACE_SM)
            .align_y(Alignment::Center),
        ]
        .spacing(style::SPACE_MD)
        .width(Length::Fill),
        760.0,
    )
}
