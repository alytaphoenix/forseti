use std::collections::BTreeSet;

use iced::{
    Alignment, Element, Length,
    widget::{button, checkbox, column, container, row, scrollable, space, text, text_input},
};

use crate::{
    app::{ActivitySection, Forseti, Message, ScheduleMode},
    model::{GroupFlow, RunId, StartPolicy},
    store::RunLifecycle,
    task::{GroupStatus, TaskStage},
    ui::{chat, review, style},
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let tab = app.active_tab();
    let selected_run = tab.selected_run;
    let selected_active_owned = selected_run
        .and_then(|id| app.runtime_runs.iter().find(|run| run.id == id))
        .is_some_and(|run| run.lifecycle == RunLifecycle::Active)
        && app.selected_is_owned();
    let status = if app.selected_is_attached()
        && selected_run
            .and_then(|id| app.runtime_runs.iter().find(|run| run.id == id))
            .is_some_and(|run| run.lifecycle == RunLifecycle::Active)
        && tab.run_status == crate::app::AppRunStatus::WaitingForAgent
    {
        tab.run_status.label()
    } else {
        selected_run
            .and_then(|id| app.runtime_runs.iter().find(|run| run.id == id))
            .map(|run| lifecycle_label(run.lifecycle))
            .unwrap_or_else(|| tab.run_status.label())
    };

    let mut header = row![
        text("Activity")
            .size(style::TEXT_TITLE)
            .font(style::semibold())
            .color(style::TEXT),
        text(format!(
            "{} · run {} · {}",
            tab.workflow.name,
            selected_run
                .map(|id| id.0.to_string())
                .unwrap_or_else(|| "none".to_owned()),
            status
        ))
        .size(style::TEXT_SECONDARY)
        .color(style::TEXT_MUTED),
        space().width(Length::Fill),
        style::pill(
            "Back to workflow",
            style::secondary_button,
            Some(Message::CloseActivity)
        ),
    ]
    .spacing(style::SPACE_SM)
    .align_y(Alignment::Center);
    if selected_active_owned {
        header = header.push(style::pill(
            "Cancel run",
            style::danger_button,
            Some(Message::CancelRun),
        ));
    }

    let runs = run_list(app);
    let group_list = group_list(app);
    let browser = column![
        style::section_title("Runs"),
        scrollable(runs)
            .direction(style::scrollable_direction())
            .style(style::scrollable_style)
            .height(Length::FillPortion(2)),
        style::section_title("Groups & tasks"),
        scrollable(group_list)
            .direction(style::scrollable_direction())
            .style(style::scrollable_style)
            .height(Length::FillPortion(3)),
    ]
    .spacing(style::SPACE_SM)
    .padding(style::SPACE_MD)
    .width(Length::Fixed(280.0))
    .height(Length::Fill);

    let section_tabs = row![
        section_tab(app, ActivitySection::Overview, "Overview"),
        section_tab(app, ActivitySection::Reviews, "Reviews"),
        section_tab(app, ActivitySection::Audit, "Audit"),
        section_tab(app, ActivitySection::Connection, "Connection"),
    ]
    .spacing(style::SPACE_SM)
    .width(Length::Fill);

    let detail: Element<'_, Message> = match tab.activity_section {
        ActivitySection::Overview => overview(app),
        ActivitySection::Reviews => review::view(app),
        ActivitySection::Audit => audit(app),
        ActivitySection::Connection => connection(app),
    };
    let detail_column = column![section_tabs, detail]
        .spacing(style::SPACE_MD)
        .width(Length::Fill)
        .height(Length::Fill);

    let mut page = column![header]
        .spacing(style::SPACE_SM)
        .width(Length::Fill)
        .height(Length::Fill);
    if let Some(error) = &tab.runtime_error {
        page = page.push(style::error_callout(
            error,
            Some(("Retry", Message::OpenActivity)),
        ));
    }
    page = page.push(
        row![
            container(browser)
                .style(style::card_style)
                .height(Length::Fill),
            detail_column,
        ]
        .spacing(style::SPACE_MD)
        .height(Length::Fill),
    );
    page.into()
}

fn section_tab(app: &Forseti, section: ActivitySection, label: &str) -> Element<'static, Message> {
    style::tab_button(
        label.to_owned(),
        if app.active_tab().activity_section == section {
            style::selected_tab
        } else {
            style::ghost_button
        },
        Some(Message::SelectActivitySection(section)),
    )
}

fn run_list(app: &Forseti) -> Element<'_, Message> {
    let mut ordered_runs = Vec::new();
    let mut visited = BTreeSet::new();
    push_run_tree(
        &app.runtime_runs,
        None,
        0,
        &mut visited,
        &mut ordered_runs,
        false,
    );
    push_run_tree(
        &app.runtime_runs,
        None,
        0,
        &mut visited,
        &mut ordered_runs,
        true,
    );

    let runs = ordered_runs.into_iter().fold(
        column![].spacing(style::SPACE_XS),
        |column, (run, depth)| {
            let action: Element<'_, Message> = if run.external_runner.is_some() {
                button(text("Open live run").size(style::TEXT_OVERLINE))
                    .padding(style::SPACE_XS)
                    .style(style::secondary_button)
                    .on_press(Message::AttachRun(run.id))
                    .into()
            } else {
                text(lifecycle_label(run.lifecycle))
                    .size(style::TEXT_OVERLINE)
                    .color(style::TEXT_DIM)
                    .into()
            };
            let indent = "   ".repeat(depth);
            let prefix = if depth > 0 {
                format!("{indent}↳ ")
            } else {
                String::new()
            };
            column.push(
                row![
                    button(
                        text(format!(
                            "{prefix}{} · {} · {}",
                            &run.id.0.to_string()[..8],
                            run.workflow.name,
                            lifecycle_label(run.lifecycle)
                        ))
                        .size(style::TEXT_SECONDARY),
                    )
                    .padding(style::SPACE_XS)
                    .width(Length::Fill)
                    .style(if app.active_tab().selected_run == Some(run.id) {
                        style::selected_tab
                    } else {
                        style::ghost_button
                    })
                    .on_press(Message::SelectRun(run.id)),
                    action,
                ]
                .spacing(style::SPACE_XS),
            )
        },
    );
    runs.into()
}

fn group_list(app: &Forseti) -> Element<'_, Message> {
    let mut groups = column![].spacing(style::SPACE_SM);
    for group in &app.active_tab().runtime_groups {
        groups = groups.push(
            container(
                column![
                    text(group.title.clone())
                        .size(style::TEXT_BODY)
                        .font(style::semibold())
                        .color(style::TEXT),
                    text(format!(
                        "{} · {} · {}",
                        status_label(group.status),
                        flow_label(group.flow),
                        start_label(group.start)
                    ))
                    .size(style::TEXT_OVERLINE)
                    .color(style::TEXT_DIM),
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
                                .then_some(Message::StartDeferredGroup(group.id)),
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
            let Some(task) = app
                .active_tab()
                .runtime_tasks
                .iter()
                .find(|task| task.id == *task_id)
            else {
                continue;
            };
            groups = groups.push(
                button(
                    column![
                        text(task.title.clone())
                            .size(style::TEXT_SECONDARY)
                            .color(style::TEXT),
                        row![
                            text(task.agent_id.clone())
                                .size(style::TEXT_OVERLINE)
                                .color(style::TEXT_MUTED),
                            space().width(Length::Fill),
                            text(stage_label(task.stage))
                                .size(style::TEXT_OVERLINE)
                                .color(if task.stage == TaskStage::Failed {
                                    style::ERROR
                                } else {
                                    style::TEXT_DIM
                                }),
                        ]
                        .spacing(style::SPACE_XS),
                    ]
                    .spacing(2),
                )
                .padding(style::SPACE_XS)
                .width(Length::Fill)
                .style(if app.active_tab().selected_task == Some(task.id) {
                    style::selected_tab
                } else {
                    style::ghost_button
                })
                .on_press(Message::SelectTask(task.id)),
            );
        }
    }
    if app.active_tab().runtime_groups.is_empty() {
        for task in &app.active_tab().runtime_tasks {
            groups = groups.push(
                button(
                    text(format!("{} · {}", task.agent_id, stage_label(task.stage)))
                        .size(style::TEXT_SECONDARY),
                )
                .padding(style::SPACE_XS)
                .width(Length::Fill)
                .style(if app.active_tab().selected_task == Some(task.id) {
                    style::selected_tab
                } else {
                    style::ghost_button
                })
                .on_press(Message::SelectTask(task.id)),
            );
        }
    }
    groups.into()
}

fn overview(app: &Forseti) -> Element<'_, Message> {
    let Some(task) = app.active_tab().selected_task.and_then(|id| {
        app.active_tab()
            .runtime_tasks
            .iter()
            .find(|task| task.id == id)
    }) else {
        let action = app
            .active_tab()
            .runtime_tasks
            .first()
            .map(|task| Message::SelectTask(task.id))
            .unwrap_or(Message::OpenActivity);
        let label = if app.active_tab().runtime_tasks.is_empty() {
            "Refresh tasks"
        } else {
            "Select first task"
        };
        return style::actionable_empty_state(
            "Select a task",
            "Choose a task in the run browser to inspect its output and conversation.",
            vec![style::pill(label, style::secondary_button, Some(action))],
        );
    };

    let mut summary = column![
        row![
            text(task.title.clone())
                .size(style::TEXT_BODY)
                .font(style::semibold())
                .color(style::TEXT),
            text(format!("{} · {}", task.agent_id, stage_label(task.stage)))
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_MUTED),
            space().width(Length::Fill),
        ]
        .spacing(style::SPACE_SM),
    ]
    .spacing(style::SPACE_XS)
    .width(Length::Fill);
    if let Some(result) = &task.result {
        summary = summary.push(
            scrollable(
                text(result.clone())
                    .size(style::TEXT_MONO)
                    .font(style::monospace())
                    .color(style::SUCCESS),
            )
            .height(Length::Fixed(100.0)),
        );
    }
    if let Some(error) = &task.error {
        summary = summary.push(style::error_callout(error, None));
    }

    let mut body = row![
        container(chat::view(app))
            .width(Length::Fill)
            .height(Length::Fill)
    ]
    .spacing(style::SPACE_MD)
    .height(Length::Fill);
    if app.attached_durable_active() {
        body = body.push(
            container(
                scrollable(delegation_form(app))
                    .direction(style::scrollable_direction())
                    .style(style::scrollable_style)
                    .height(Length::Fill),
            )
            .padding(style::SPACE_SM)
            .width(Length::Fixed(300.0))
            .height(Length::Fill)
            .style(style::card_style),
        );
    }

    column![summary, body]
        .spacing(style::SPACE_MD)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn audit(app: &Forseti) -> Element<'_, Message> {
    let mut events: Vec<_> = app.active_tab().runtime_audit.iter().collect();
    events.sort_by_key(|event| std::cmp::Reverse(event.sequence));
    let rows = events.into_iter().fold(
        column![].spacing(style::SPACE_XS).width(Length::Fill),
        |column, event| {
            column.push(
                container(
                    text(format!(
                        "{:04} · {} · {}",
                        event.sequence, event.kind, event.message
                    ))
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_MUTED)
                    .width(Length::Fill),
                )
                .padding(style::SPACE_SM)
                .style(style::card_style),
            )
        },
    );
    scrollable(rows)
        .direction(style::scrollable_direction())
        .style(style::scrollable_style)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn connection(app: &Forseti) -> Element<'_, Message> {
    let tab = app.active_tab();
    let (run_id, agent_id) = app.agent_command_parts();
    let command = app.agent_command_text();
    let mut copy_row = row![style::pill(
        "Copy command",
        style::primary_button,
        Some(Message::CopyAgentCommand)
    ),]
    .spacing(style::SPACE_SM)
    .align_y(Alignment::Center);
    if let Some(notice) = &tab.action_notice {
        copy_row = copy_row.push(
            text(notice.clone())
                .size(style::TEXT_SECONDARY)
                .color(style::SUCCESS),
        );
    }
    container(
        column![
            style::field_label("Database path"),
            text(app.database_path.display().to_string()).font(style::monospace()),
            style::field_label("Run ID"),
            text(
                run_id
                    .map(|id| id.0.to_string())
                    .unwrap_or_else(|| "none".to_owned()),
            )
            .font(style::monospace()),
            style::field_label("Agent ID"),
            text(agent_id).font(style::monospace()),
            style::field_label("External agent command"),
            text(command)
                .size(style::TEXT_MONO)
                .font(style::monospace())
                .color(style::PRIMARY),
            copy_row,
        ]
        .spacing(style::SPACE_SM)
        .width(Length::Fill),
    )
    .padding(style::SPACE_LG)
    .width(Length::Fill)
    .style(style::card_style)
    .into()
}

pub(crate) fn push_run_tree<'a>(
    runs: &'a [crate::store::RunRecord],
    parent: Option<RunId>,
    depth: usize,
    visited: &mut BTreeSet<RunId>,
    out: &mut Vec<(&'a crate::store::RunRecord, usize)>,
    only_unvisited: bool,
) {
    for run in runs {
        let matches = if only_unvisited {
            !visited.contains(&run.id)
        } else {
            run.parent.map(|p| p.run_id) == parent
        };
        if !matches || !visited.insert(run.id) {
            continue;
        }
        out.push((run, if only_unvisited { 0 } else { depth }));
        push_run_tree(runs, Some(run.id), depth + 1, visited, out, false);
    }
}

fn delegation_form(app: &Forseti) -> Element<'_, Message> {
    if !app.attached_durable_active() {
        return space().into();
    }
    let tab = app.active_tab();
    let Some(run_id) = tab.attached_run else {
        return space().into();
    };
    let run = app.runtime_runs.iter().find(|run| run.id == run_id);
    let tasks = app
        .activity_by_run
        .get(&run_id)
        .map(|activity| activity.tasks.as_slice())
        .unwrap_or(tab.runtime_tasks.as_slice());

    let mut column = column![
        style::section_title("Delegate"),
        text_input("Title", &tab.delegate_title)
            .on_input(Message::DelegateTitle)
            .padding(style::SPACE_XS),
        text_input("Instructions", &tab.delegate_instructions)
            .on_input(Message::DelegateInstructions)
            .padding(style::SPACE_XS),
    ]
    .spacing(style::SPACE_SM);

    let mut block_reason = None;
    let mut inherited_reviews = None;
    if let (Some(run), Some(Ok(workers))) = (
        run,
        run.map(|run| crate::external::orchestrator_workers(run)),
    ) {
        column = column.push(style::field_label("Workers"));
        for worker in &workers {
            let checked = tab.delegate_workers.contains(&worker.agent_id);
            column = column.push(checkbox(checked).label(worker.agent_id.clone()).on_toggle({
                let id = worker.agent_id.clone();
                move |checked| Message::DelegateWorker(id.clone(), checked)
            }));
        }
        if let Some(coordinator) = crate::orchestrator::coordinator_task(run, tasks) {
            inherited_reviews = Some(format!(
                "Inherited reviews: plan {:?}, diff {:?}",
                coordinator.reviews.plan, coordinator.reviews.diff
            ));
        }
        block_reason = crate::orchestrator::orchestrator_delegation_block_reason(
            run,
            tasks,
            tab.delegate_workers.len(),
            &tab.delegate_title,
            &tab.delegate_instructions,
        );
        column = column.push(
            text("Worker orchestration uses coordinator parent tasks; results appear in groups and tasks.")
                .size(style::TEXT_OVERLINE),
        );
    } else {
        column = column.push(
            text_input("Agent IDs, comma separated", &tab.delegate_agents)
                .on_input(Message::DelegateAgents)
                .padding(style::SPACE_XS),
        );
    }

    column = column
        .push(
            row![
                button(text("Sequential").size(style::TEXT_OVERLINE))
                    .padding(style::SPACE_XS)
                    .style(if tab.delegate_flow == GroupFlow::Sequential {
                        style::selected_tab
                    } else {
                        style::ghost_button
                    })
                    .on_press(Message::DelegateFlow(GroupFlow::Sequential)),
                button(text("Parallel").size(style::TEXT_OVERLINE))
                    .padding(style::SPACE_XS)
                    .style(if tab.delegate_flow == GroupFlow::Parallel {
                        style::selected_tab
                    } else {
                        style::ghost_button
                    })
                    .on_press(Message::DelegateFlow(GroupFlow::Parallel)),
            ]
            .spacing(style::SPACE_XS),
        )
        .push(
            row![
                schedule_button(app, ScheduleMode::Immediate, "Immediate"),
                schedule_button(app, ScheduleMode::Manual, "Manual"),
                schedule_button(app, ScheduleMode::Scheduled, "UTC"),
            ]
            .spacing(style::SPACE_XS),
        );
    if tab.delegate_schedule == ScheduleMode::Scheduled {
        column = column.push(
            text_input("YYYY-MM-DD HH:MM", &tab.delegate_schedule_text)
                .on_input(Message::DelegateScheduleText)
                .padding(style::SPACE_XS),
        );
    }
    if let Some(inherited) = inherited_reviews {
        column = column.push(
            text(inherited)
                .size(style::TEXT_OVERLINE)
                .color(style::TEXT_MUTED),
        );
        if let Some(reason) = &block_reason {
            column = column.push(
                text(reason.clone())
                    .size(style::TEXT_OVERLINE)
                    .color(style::WARNING),
            );
        }
        column = column.push(
            button(text("Delegate to workers").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::primary_button)
                .on_press_maybe(block_reason.is_none().then_some(Message::SubmitDelegation)),
        );
    } else {
        column = column
            .push(
                checkbox(tab.delegate_plan_review)
                    .label("Require plan review")
                    .on_toggle(Message::DelegatePlanReview),
            )
            .push(
                checkbox(tab.delegate_diff_review)
                    .label("Require diff review")
                    .on_toggle(Message::DelegateDiffReview),
            )
            .push(
                button(text("Delegate").size(style::TEXT_BODY))
                    .padding(style::BUTTON_PADDING)
                    .style(style::primary_button)
                    .on_press(Message::SubmitDelegation),
            );
    }
    column.into()
}

fn schedule_button(
    app: &Forseti,
    mode: ScheduleMode,
    label: &'static str,
) -> Element<'static, Message> {
    button(text(label).size(style::TEXT_OVERLINE))
        .padding(style::SPACE_XS)
        .style(if app.active_tab().delegate_schedule == mode {
            style::selected_tab
        } else {
            style::ghost_button
        })
        .on_press(Message::DelegateSchedule(mode))
        .into()
}

fn lifecycle_label(lifecycle: RunLifecycle) -> &'static str {
    match lifecycle {
        RunLifecycle::Active => "active",
        RunLifecycle::Completed => "completed",
        RunLifecycle::Failed => "failed",
        RunLifecycle::Cancelled => "cancelled",
    }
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
