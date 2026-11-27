use iced::{
    Alignment, Element, Length,
    widget::{button, checkbox, column, container, row, scrollable, space, text, text_input},
};

use crate::{
    app::{Forseti, Message, ScheduleMode},
    model::{GroupFlow, StartPolicy},
    task::{GroupStatus, TaskStage},
    ui::{chat, review, style},
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let runs = app
        .runtime_runs
        .iter()
        .fold(column![].spacing(style::SPACE_XS), |column, run| {
            let action: Element<'_, Message> = if run.external_runner.is_some() {
                button(text("Attach").size(style::TEXT_OVERLINE))
                    .padding(style::SPACE_XS)
                    .style(style::secondary_button)
                    .on_press(Message::AttachRun(run.id))
                    .into()
            } else {
                text("history")
                    .size(style::TEXT_OVERLINE)
                    .color(style::TEXT_DIM)
                    .into()
            };
            column.push(
                row![
                    button(
                        text(format!(
                            "{} · {} · {:?}",
                            &run.id.0.to_string()[..8],
                            run.workflow.name,
                            run.lifecycle
                        ))
                        .size(style::TEXT_SECONDARY)
                    )
                    .padding(style::SPACE_XS)
                    .width(Length::Fill)
                    .style(if app.selected_run == Some(run.id) {
                        style::selected_tab
                    } else {
                        style::ghost_button
                    })
                    .on_press(Message::SelectRun(run.id)),
                    action,
                ]
                .spacing(style::SPACE_XS),
            )
        });

    let mut group_list = column![].spacing(style::SPACE_SM);
    for group in &app.runtime_groups {
        group_list = group_list.push(
            container(
                column![
                    row![
                        text(group.title.clone())
                            .size(style::TEXT_BODY)
                            .font(style::semibold())
                            .color(style::TEXT),
                        space().width(Length::Fill),
                        text(format!(
                            "{} · {} · {}",
                            status_label(group.status),
                            flow_label(group.flow),
                            start_label(group.start)
                        ))
                        .size(style::TEXT_OVERLINE)
                        .color(style::TEXT_DIM),
                    ]
                    .align_y(Alignment::Center),
                    row![
                        button(text("Select").size(style::TEXT_OVERLINE))
                            .padding(style::SPACE_XS)
                            .style(style::ghost_button)
                            .on_press(Message::SelectGroup(group.id)),
                        button(text("Start").size(style::TEXT_OVERLINE))
                            .padding(style::SPACE_XS)
                            .style(style::primary_button)
                            .on_press_maybe(
                                (group.status == GroupStatus::Deferred
                                    && app.selected_is_attached())
                                .then_some(Message::StartDeferredGroup(group.id))
                            ),
                    ]
                    .spacing(style::SPACE_XS),
                ]
                .spacing(style::SPACE_XS),
            )
            .padding(style::SPACE_SM)
            .width(Length::Fill)
            .style(style::card_style),
        );
        for task_id in &group.member_task_ids {
            let Some(task) = app.runtime_tasks.iter().find(|task| task.id == *task_id) else {
                continue;
            };
            group_list = group_list.push(
                button(
                    row![
                        text(task.agent_id.clone())
                            .size(style::TEXT_SECONDARY)
                            .color(style::TEXT_MUTED),
                        text(task.title.clone())
                            .size(style::TEXT_SECONDARY)
                            .color(style::TEXT_DIM),
                        space().width(Length::Fill),
                        text(stage_label(task.stage))
                            .size(style::TEXT_OVERLINE)
                            .color(if task.stage == TaskStage::Failed {
                                style::ERROR
                            } else {
                                style::TEXT_DIM
                            }),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(Alignment::Center),
                )
                .padding(style::SPACE_XS)
                .width(Length::Fill)
                .style(if app.selected_task == Some(task.id) {
                    style::selected_tab
                } else {
                    style::ghost_button
                })
                .on_press(Message::SelectTask(task.id)),
            );
        }
    }

    let left = column![
        style::section_title("Runs"),
        scrollable(runs).height(Length::Fixed(130.0)),
        style::section_title("Groups & tasks"),
        scrollable(group_list).height(Length::Fill),
        delegation_form(app),
    ]
    .spacing(style::SPACE_SM)
    .width(Length::Fixed(330.0))
    .height(Length::Fill);

    let mut detail = column![].spacing(style::SPACE_SM).height(Length::Fill);
    if let Some(task) = app
        .selected_task
        .and_then(|id| app.runtime_tasks.iter().find(|task| task.id == id))
    {
        detail = detail.push(
            row![
                text(task.title.clone())
                    .size(style::TEXT_BODY)
                    .font(style::semibold())
                    .color(style::TEXT),
                text(format!("{} · {}", task.agent_id, stage_label(task.stage)))
                    .size(style::TEXT_OVERLINE)
                    .color(style::TEXT_DIM),
            ]
            .spacing(style::SPACE_SM),
        );
        if let Some(run_id) = app.selected_run {
            detail = detail.push(
                text(format!(
                    "forseti-mcp --database {} --run-id {} --agent-id {}",
                    app.database_path.display(),
                    run_id.0,
                    task.agent_id
                ))
                .size(style::TEXT_MONO)
                .font(style::monospace())
                .color(style::PRIMARY),
            );
        }
        if let Some(result) = &task.result {
            detail = detail.push(
                container(
                    text(result.clone())
                        .size(style::TEXT_MONO)
                        .font(style::monospace())
                        .color(style::SUCCESS),
                )
                .padding(style::SPACE_SM)
                .width(Length::Fill)
                .style(style::card_style),
            );
        }
        if let Some(error) = &task.error {
            detail = detail.push(style::error_callout(error, None));
        }
    }
    detail = detail.push(
        row![
            container(chat::view(app))
                .width(Length::FillPortion(1))
                .height(Length::Fill),
            container(review::view(app))
                .width(Length::FillPortion(1))
                .height(Length::Fill),
        ]
        .spacing(style::SPACE_MD)
        .height(Length::Fill),
    );

    let audit = app.runtime_audit.iter().rev().take(8).fold(
        column![].spacing(style::SPACE_XS),
        |column, event| {
            column.push(
                text(format!(
                    "{:04} · {} · {}",
                    event.sequence, event.kind, event.message
                ))
                .size(style::TEXT_OVERLINE)
                .color(style::TEXT_DIM),
            )
        },
    );

    let close = button(text("Close").size(style::TEXT_BODY))
        .padding(style::BUTTON_PADDING)
        .style(style::ghost_button)
        .on_press(Message::CloseActivity);
    let cancel = button(text("Cancel run").size(style::TEXT_BODY))
        .padding(style::BUTTON_PADDING)
        .style(style::danger_button)
        .on_press_maybe(
            (app.selected_is_attached() && app.run_active()).then_some(Message::CancelRun),
        );
    container(
        container(
            column![
                row![
                    style::section_title("Runtime activity"),
                    text(format!(
                        "{} · run {}",
                        app.database_path.display(),
                        app.selected_run
                            .map(|id| id.0.to_string())
                            .unwrap_or_else(|| "none".into())
                    ))
                    .size(style::TEXT_OVERLINE)
                    .color(style::TEXT_DIM),
                    space().width(Length::Fill),
                    cancel,
                    close,
                ]
                .spacing(style::SPACE_SM)
                .align_y(Alignment::Center),
                row![left, detail]
                    .spacing(style::SPACE_LG)
                    .height(Length::Fill),
                container(audit)
                    .padding(style::SPACE_SM)
                    .width(Length::Fill)
                    .style(style::card_style),
            ]
            .spacing(style::SPACE_MD)
            .padding(style::SPACE_LG)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(style::panel_style),
    )
    .padding(style::SPACE_LG)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(style::app_background_style)
    .into()
}

fn delegation_form(app: &Forseti) -> Element<'_, Message> {
    if !app.attached_durable_active() {
        return text("Attach the active durable run to delegate.")
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_DIM)
            .into();
    }
    let mut column = column![
        style::section_title("Delegate a root group"),
        text_input("Title", &app.delegate_title)
            .on_input(Message::DelegateTitle)
            .padding(style::SPACE_XS),
        text_input("Instructions", &app.delegate_instructions)
            .on_input(Message::DelegateInstructions)
            .padding(style::SPACE_XS),
        text_input("Agent IDs, comma separated", &app.delegate_agents)
            .on_input(Message::DelegateAgents)
            .padding(style::SPACE_XS),
        row![
            button(text("Sequential").size(style::TEXT_OVERLINE))
                .padding(style::SPACE_XS)
                .style(if app.delegate_flow == GroupFlow::Sequential {
                    style::selected_tab
                } else {
                    style::ghost_button
                })
                .on_press(Message::DelegateFlow(GroupFlow::Sequential)),
            button(text("Parallel").size(style::TEXT_OVERLINE))
                .padding(style::SPACE_XS)
                .style(if app.delegate_flow == GroupFlow::Parallel {
                    style::selected_tab
                } else {
                    style::ghost_button
                })
                .on_press(Message::DelegateFlow(GroupFlow::Parallel)),
        ]
        .spacing(style::SPACE_XS),
        row![
            schedule_button(app, ScheduleMode::Immediate, "Immediate"),
            schedule_button(app, ScheduleMode::Manual, "Manual"),
            schedule_button(app, ScheduleMode::Scheduled, "UTC"),
        ]
        .spacing(style::SPACE_XS),
    ]
    .spacing(style::SPACE_SM);
    if app.delegate_schedule == ScheduleMode::Scheduled {
        column = column.push(
            text_input("YYYY-MM-DD HH:MM", &app.delegate_schedule_text)
                .on_input(Message::DelegateScheduleText)
                .padding(style::SPACE_XS),
        );
    }
    column
        .push(
            checkbox(app.delegate_plan_review)
                .label("Require plan review")
                .on_toggle(Message::DelegatePlanReview),
        )
        .push(
            checkbox(app.delegate_diff_review)
                .label("Require diff review")
                .on_toggle(Message::DelegateDiffReview),
        )
        .push(
            button(text("Delegate").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::primary_button)
                .on_press(Message::SubmitDelegation),
        )
        .into()
}

fn schedule_button(
    app: &Forseti,
    mode: ScheduleMode,
    label: &'static str,
) -> Element<'static, Message> {
    button(text(label).size(style::TEXT_OVERLINE))
        .padding(style::SPACE_XS)
        .style(if app.delegate_schedule == mode {
            style::selected_tab
        } else {
            style::ghost_button
        })
        .on_press(Message::DelegateSchedule(mode))
        .into()
}

fn status_label(status: GroupStatus) -> &'static str {
    match status {
        GroupStatus::Deferred => "deferred",
        GroupStatus::Active => "active",
        GroupStatus::Completed => "completed",
        GroupStatus::Failed => "failed",
        GroupStatus::Cancelled => "cancelled",
    }
}

fn stage_label(stage: TaskStage) -> &'static str {
    match stage {
        TaskStage::Deferred => "deferred",
        TaskStage::Active => "active",
        TaskStage::WaitingPlanReview => "plan review",
        TaskStage::WaitingDiffReview => "diff review",
        TaskStage::Succeeded => "succeeded",
        TaskStage::Failed => "failed",
        TaskStage::Cancelled => "cancelled",
    }
}

fn flow_label(flow: GroupFlow) -> &'static str {
    match flow {
        GroupFlow::Sequential => "sequential",
        GroupFlow::Parallel => "parallel",
    }
}

fn start_label(start: StartPolicy) -> String {
    match start {
        StartPolicy::Immediate => "immediate".into(),
        StartPolicy::Manual => "manual".into(),
        StartPolicy::ScheduledAt(ms) => format!("at {ms}"),
    }
}
