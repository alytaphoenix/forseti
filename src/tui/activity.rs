use std::collections::BTreeSet;

use crate::app::{ActivitySection, AttentionKind, Forseti, Message, ScheduleMode};
use crate::model::{GroupFlow, ReviewerKind, StartPolicy};
use crate::review::{
    DiffLineKind, DiffSide, ReviewAnchor, ReviewContent, ReviewKind, ReviewStatus,
};
use crate::store::RunLifecycle;
use crate::task::{GroupStatus, MessageAuthor, TaskStage};
use crate::ui::activity::push_run_tree;
use crate::ui::review::{
    DIFF_FILE_CAP, DIFF_LINE_CAP, PLAN_LINE_CAP, artifact_counts, truncation_summary,
};

use super::widgets::{PanelSpec, RowSpec};

pub fn activity_panels(app: &Forseti) -> Vec<PanelSpec> {
    vec![runs_panel(app), main_panel(app), actions_panel(app)]
}

fn runs_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let mut rows = Vec::new();

    let selected_run_record = tab
        .selected_run
        .and_then(|id| app.runtime_runs.iter().find(|run| run.id == id));
    let selected_active_owned = selected_run_record
        .is_some_and(|run| run.lifecycle == RunLifecycle::Active)
        && app.selected_is_owned();
    let can_cancel = selected_active_owned || tab.run_active();
    if let Some(run) = selected_run_record {
        if run.lifecycle == RunLifecycle::Active
            && run.external_runner.is_some()
            && app.selected_is_attached()
            && matches!(
                tab.run_status,
                crate::app::AppRunStatus::WaitingForAgent
                    | crate::app::AppRunStatus::WaitingForTasks
            )
            && app.visible_pending_human().is_none()
        {
            rows.push(RowSpec::note(format!(
                "Run status: {} · durable lifecycle: {}",
                crate::app::AppRunStatus::WaitingForAgent.label(),
                lifecycle_label(run.lifecycle)
            )));
        }
    }

    rows.push(RowSpec::button_if(
        "act:cancel-run",
        "Cancel run",
        Message::CancelRun,
        can_cancel,
        "no active owned or running run selected",
    ));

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

    if ordered_runs.is_empty() {
        rows.push(RowSpec::muted("No runs yet."));
    }
    for (run, depth) in ordered_runs {
        let indent = "   ".repeat(depth);
        let prefix = if depth > 0 {
            format!("{indent}↳ ")
        } else {
            String::new()
        };
        let id_text = run.id.0.to_string();
        let short_id = id_text.get(..8).unwrap_or(&id_text);
        let mut lifecycle = lifecycle_label(run.lifecycle).to_owned();
        if tab.selected_run == Some(run.id)
            && app.selected_is_attached()
            && run.lifecycle == RunLifecycle::Active
            && tab.run_status == crate::app::AppRunStatus::WaitingForAgent
        {
            lifecycle = tab.run_status.label().to_owned();
        }
        rows.push(
            RowSpec::button(
                format!("act:run:{}", run.id.0),
                format!("{prefix}{short_id} · {} · {lifecycle}", run.workflow.name),
                Message::SelectRun(run.id),
            )
            .selected(tab.selected_run == Some(run.id)),
        );
        let attach_label = if run.external_runner.is_some() {
            "Open live run"
        } else {
            "Attach run"
        };
        rows.push(RowSpec::button(
            format!("act:attach:{}", run.id.0),
            attach_label,
            Message::AttachRun(run.id),
        ));
    }

    rows.push(RowSpec::heading("Groups & tasks"));
    if tab.runtime_groups.is_empty() {
        if tab.runtime_tasks.is_empty() {
            rows.push(RowSpec::muted("No tasks yet."));
        }
        for task in &tab.runtime_tasks {
            rows.push(
                RowSpec::button(
                    format!("act:task:{}", task.id.0),
                    format!("{} · {}", task.agent_id, stage_label(task.stage)),
                    Message::SelectTask(task.id),
                )
                .selected(tab.selected_task == Some(task.id)),
            );
        }
    } else {
        for group in &tab.runtime_groups {
            rows.push(
                RowSpec::button(
                    format!("act:group:{}", group.id.0),
                    format!("{}", group.title),
                    Message::SelectGroup(group.id),
                )
                .selected(tab.selected_group == Some(group.id)),
            );
            rows.push(RowSpec::muted(format!(
                "   {} · {} · {}",
                group_status_label(group.status),
                flow_label(group.flow),
                start_label(group.start)
            )));
            let can_start = group.status == GroupStatus::Deferred && app.selected_is_attached();
            let start_reason = if group.status != GroupStatus::Deferred {
                "group is not deferred"
            } else {
                "run is not attached"
            };
            rows.push(RowSpec::button_if(
                format!("act:group-start:{}", group.id.0),
                "Start",
                Message::StartDeferredGroup(group.id),
                can_start,
                start_reason,
            ));
            for task_id in &group.member_task_ids {
                let Some(task) = tab.runtime_tasks.iter().find(|task| task.id == *task_id) else {
                    continue;
                };
                rows.push(
                    RowSpec::button(
                        format!("act:task:{}", task.id.0),
                        format!(
                            "   {} · {} · {}",
                            task.title,
                            task.agent_id,
                            stage_label(task.stage)
                        ),
                        Message::SelectTask(task.id),
                    )
                    .selected(tab.selected_task == Some(task.id)),
                );
            }
        }
    }

    if let Some(error) = &tab.runtime_error {
        rows.push(RowSpec::note(format!("Runtime error: {error}")));
        rows.push(RowSpec::button(
            "act:runtime-retry",
            "Retry",
            Message::OpenActivity,
        ));
    }

    PanelSpec::new("activity-runs", "Runs & Tasks", rows)
}

fn main_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let mut rows = Vec::new();
    for (section, label, key) in [
        (ActivitySection::Overview, "Overview", "act:tab:overview"),
        (ActivitySection::Reviews, "Reviews", "act:tab:reviews"),
        (ActivitySection::Audit, "Audit", "act:tab:audit"),
        (
            ActivitySection::Connection,
            "Connection",
            "act:tab:connection",
        ),
    ] {
        rows.push(
            RowSpec::button(key, label, Message::SelectActivitySection(section))
                .selected(tab.activity_section == section),
        );
    }

    match tab.activity_section {
        ActivitySection::Overview => overview_rows(app, &mut rows),
        ActivitySection::Reviews => review_rows(app, &mut rows),
        ActivitySection::Audit => audit_rows(app, &mut rows),
        ActivitySection::Connection => connection_rows(app, &mut rows),
    }

    PanelSpec::new("activity-main", "Activity", rows)
}

fn overview_rows(app: &Forseti, rows: &mut Vec<RowSpec>) {
    let tab = app.active_tab();
    let Some(task) = tab
        .selected_task
        .and_then(|id| tab.runtime_tasks.iter().find(|task| task.id == id))
    else {
        rows.push(RowSpec::note("Select a task"));
        rows.push(RowSpec::muted(
            "Choose a task in the run browser to inspect its output and conversation.",
        ));
        match tab.runtime_tasks.first() {
            Some(task) => rows.push(RowSpec::button(
                "act:select-first-task",
                "Select first task",
                Message::SelectTask(task.id),
            )),
            None => rows.push(RowSpec::button(
                "act:refresh-tasks",
                "Refresh tasks",
                Message::OpenActivity,
            )),
        }
        return;
    };

    rows.push(RowSpec::heading(task.title.clone()));
    rows.push(RowSpec::note(format!(
        "{} · {}",
        task.agent_id,
        stage_label(task.stage)
    )));
    if let Some(result) = &task.result {
        rows.push(RowSpec::note(result.clone()));
    }
    if let Some(error) = &task.error {
        rows.push(RowSpec::note(format!("Error: {error}")));
    }

    rows.push(RowSpec::heading("Task chat"));
    for message in &task.messages {
        let who = match message.author {
            MessageAuthor::User => "You",
            MessageAuthor::Agent => task.agent_id.as_str(),
            MessageAuthor::Reviewer => "Reviewer",
        };
        rows.push(RowSpec::note(format!("{who}: {}", message.body)));
    }

    let terminal = task.stage.is_terminal();
    let sending = tab.chat_send_in_flight;
    let can_send =
        app.selected_is_attached() && !terminal && !sending && !tab.chat_draft.trim().is_empty();
    let send_reason = if !app.selected_is_attached() {
        "run is not attached"
    } else if terminal {
        "task is terminal"
    } else if sending {
        "sending"
    } else {
        "message is empty"
    };

    rows.push(
        RowSpec::text_input(
            "act:chat-draft",
            "Task chat message",
            tab.chat_draft.clone(),
            false,
            Message::ChatDraft,
        )
        .enter_message(Message::SendChat),
    );
    rows.push(RowSpec::button_if(
        "act:chat-send",
        if sending { "Sending…" } else { "Send" },
        Message::SendChat,
        can_send,
        send_reason,
    ));
}

fn review_rows(app: &Forseti, rows: &mut Vec<RowSpec>) {
    let tab = app.active_tab();
    let available: Vec<_> = tab
        .runtime_reviews
        .iter()
        .filter(|review| Some(review.task_id) == tab.selected_task)
        .collect();
    if available.is_empty() {
        rows.push(RowSpec::note("No review artifacts yet."));
        return;
    }
    let selected = tab
        .selected_review
        .and_then(|id| available.iter().find(|review| review.id == id))
        .copied()
        .or_else(|| available.last().copied())
        .expect("checked reviews");

    for review in &available {
        rows.push(
            RowSpec::button(
                format!("rev:version:{}", review.id.0),
                format!(
                    "{:?} v{} · {}",
                    review.kind,
                    review.version,
                    review_status_label(review.status)
                ),
                Message::SelectReview(review.id),
            )
            .selected(review.id == selected.id),
        );
    }
    if tab.selected_review != Some(selected.id) {
        rows.push(RowSpec::button(
            format!("rev:sync:{}", selected.id.0),
            format!("Select latest review v{}", selected.version),
            Message::SelectReview(selected.id),
        ));
    }

    let submitting = tab.review_submission.is_some();
    let pending =
        selected.status == ReviewStatus::Pending && app.selected_is_owned() && !submitting;
    let human_pending = selected.waiting_for_human() && app.selected_is_owned() && !submitting;
    let pending_reason = if submitting {
        "review submission in flight"
    } else if selected.status != ReviewStatus::Pending {
        "review is not pending"
    } else {
        "run is not owned"
    };
    let human_pending_reason = if submitting {
        "review submission in flight"
    } else if selected.status != ReviewStatus::Pending {
        "review is not pending"
    } else if !selected.waiting_for_human() {
        "waiting for Agent reviewer"
    } else {
        "run is not owned"
    };

    rows.push(RowSpec::muted(match selected.kind {
        ReviewKind::Plan => "Numbered plan",
        ReviewKind::Diff => "Git diff with old/new anchors",
    }));
    let reviewer_label = match selected.reviewer {
        ReviewerKind::Human => "Human".to_owned(),
        ReviewerKind::Agent => format!(
            "Agent {}",
            selected.reviewer_agent_id.as_deref().unwrap_or("(unassigned)")
        ),
        ReviewerKind::AgentThenHuman => format!(
            "Agent {} → Human",
            selected.reviewer_agent_id.as_deref().unwrap_or("(unassigned)")
        ),
    };
    rows.push(RowSpec::muted(format!("Reviewer: {reviewer_label}")));
    if let Some(agent_review) = &selected.agent_review {
        rows.push(RowSpec::note(format!(
            "Agent verdict: {} · {}",
            if agent_review.approved {
                "approved"
            } else {
                "changes requested"
            },
            agent_review.note
        )));
    }

    match &selected.content {
        ReviewContent::Plan { text } => {
            for (index, line) in text.lines().take(PLAN_LINE_CAP).enumerate() {
                let line_num = index as u32 + 1;
                let anchor = ReviewAnchor::PlanLine { line: line_num };
                let active = tab.review_anchor.as_ref() == Some(&anchor);
                rows.push(
                    RowSpec::button(
                        format!("rev:anchor:plan:{line_num}"),
                        format!("{:>4}  {}", index + 1, line),
                        Message::SetReviewAnchor(anchor),
                    )
                    .selected(active)
                    .enabled(pending, pending_reason),
                );
            }
        }
        ReviewContent::Diff(snapshot) => {
            let mut rendered = 0;
            for file in snapshot.files.iter().take(DIFF_FILE_CAP) {
                if rendered >= DIFF_LINE_CAP {
                    break;
                }
                let anchor = ReviewAnchor::DiffFile {
                    path: file.path.clone(),
                };
                let active = tab.review_anchor.as_ref() == Some(&anchor);
                rows.push(
                    RowSpec::button(
                        format!("rev:anchor:file:{}", file.path.display()),
                        format!("file  {} (accepts a file comment)", file.path.display()),
                        Message::SetReviewAnchor(anchor),
                    )
                    .selected(active)
                    .enabled(pending, pending_reason),
                );
                for hunk in &file.hunks {
                    if rendered >= DIFF_LINE_CAP {
                        break;
                    }
                    rows.push(RowSpec::note(hunk.header.clone()));
                    for line in hunk.lines.iter().take(DIFF_LINE_CAP - rendered) {
                        rendered += 1;
                        let (side, number) = match line.kind {
                            DiffLineKind::Added => (DiffSide::New, line.new_line),
                            DiffLineKind::Removed => (DiffSide::Old, line.old_line),
                            DiffLineKind::Context => (DiffSide::New, line.new_line),
                        };
                        let Some(number) = number else { continue };
                        let anchor = ReviewAnchor::DiffLine {
                            path: file.path.clone(),
                            side: side.clone(),
                            line: number,
                        };
                        let active = tab.review_anchor.as_ref() == Some(&anchor);
                        let side_tag = match side {
                            DiffSide::New => "new",
                            DiffSide::Old => "old",
                        };
                        rows.push(
                            RowSpec::button(
                                format!(
                                    "rev:anchor:diff:{}:{side_tag}:{number}",
                                    file.path.display()
                                ),
                                format!("{number:>4}  {}{}", diff_prefix(line.kind), line.text),
                                Message::SetReviewAnchor(anchor),
                            )
                            .selected(active)
                            .enabled(pending, pending_reason),
                        );
                    }
                }
            }
        }
    }

    let counts = artifact_counts(&selected.content);
    if counts.displayed_lines > 0 || counts.displayed_files > 0 {
        rows.push(RowSpec::muted(format!(
            "Rendered {} lines · {} files",
            counts.displayed_lines, counts.displayed_files
        )));
    }
    if let Some(summary) = truncation_summary(&selected.content) {
        rows.push(RowSpec::note(summary));
    }

    let copy_label = match selected.kind {
        ReviewKind::Plan => "Copy full plan",
        ReviewKind::Diff => "Copy full diff",
    };
    rows.push(RowSpec::button(
        "rev:copy-artifact",
        copy_label,
        Message::CopyReviewArtifact(selected.id),
    ));
    if let Some(notice) = &tab.action_notice {
        rows.push(RowSpec::note(notice.clone()));
    }

    rows.push(RowSpec::heading("Threads"));
    if selected.threads.is_empty() {
        rows.push(RowSpec::muted("No threads yet."));
    }
    for thread in &selected.threads {
        let last = thread
            .messages
            .last()
            .map(|message| message.body.as_str())
            .unwrap_or("");
        rows.push(RowSpec::note(format!(
            "[{:?}] {:?}: {}",
            thread.status, thread.anchor, last
        )));
    }

    let anchor_caption = tab
        .review_anchor
        .as_ref()
        .map(|anchor| format!("Selected anchor: {anchor:?}"))
        .unwrap_or_else(|| "No line selected".to_owned());
    rows.push(RowSpec::muted(anchor_caption));

    let can_comment =
        human_pending && tab.review_anchor.is_some() && !tab.comment_draft.trim().is_empty();
    let comment_reason = if !human_pending {
        human_pending_reason
    } else if tab.review_anchor.is_none() {
        "select a line first"
    } else {
        "comment is empty"
    };
    rows.push(RowSpec::text_input(
        "rev:comment-draft",
        "Comment",
        tab.comment_draft.clone(),
        false,
        Message::CommentDraft,
    ));
    rows.push(RowSpec::button_if(
        "rev:add-comment",
        "Comment",
        Message::AddReviewComment,
        can_comment,
        comment_reason,
    ));

    rows.push(RowSpec::text_input(
        "rev:decision-note",
        "Decision note (optional)",
        tab.decision_note.clone(),
        false,
        Message::DecisionNote,
    ));
    rows.push(RowSpec::button_if(
        "rev:approve",
        "Approve",
        Message::ReviewDecision(selected.id, true),
        human_pending,
        human_pending_reason,
    ));
    rows.push(RowSpec::button_if(
        "rev:request-changes",
        "Request changes",
        Message::ReviewDecision(selected.id, false),
        human_pending,
        human_pending_reason,
    ));
    if let Some(submission) = &tab.review_submission {
        let status = match submission {
            crate::app::ReviewSubmission::Decision(_) => "Submitting review decision…".to_owned(),
            crate::app::ReviewSubmission::Comment { .. } => "Submitting review comment…".to_owned(),
            crate::app::ReviewSubmission::Reply { .. } => "Submitting thread reply…".to_owned(),
            crate::app::ReviewSubmission::Resolve { .. } => "Resolving thread…".to_owned(),
            crate::app::ReviewSubmission::Reassign { .. } => "Reassigning thread…".to_owned(),
        };
        rows.push(RowSpec::note(status));
    }
}

fn audit_rows(app: &Forseti, rows: &mut Vec<RowSpec>) {
    let mut events: Vec<_> = app.active_tab().runtime_audit.iter().collect();
    events.sort_by_key(|event| std::cmp::Reverse(event.sequence));
    if events.is_empty() {
        rows.push(RowSpec::muted("No audit events yet."));
    }
    for event in events {
        rows.push(RowSpec::note(format!(
            "{:04} · {} · {}",
            event.sequence, event.kind, event.message
        )));
    }
}

fn connection_rows(app: &Forseti, rows: &mut Vec<RowSpec>) {
    let tab = app.active_tab();
    let (run_id, agent_id) = app.agent_command_parts();
    let command = app.agent_command_text();
    rows.push(RowSpec::heading("Database path"));
    rows.push(RowSpec::note(app.database_path.display().to_string()));
    rows.push(RowSpec::heading("Run ID"));
    rows.push(RowSpec::note(
        run_id
            .map(|id| id.0.to_string())
            .unwrap_or_else(|| "none".to_owned()),
    ));
    rows.push(RowSpec::heading("Agent ID"));
    rows.push(RowSpec::note(agent_id));
    rows.push(RowSpec::heading("External agent command"));
    rows.push(RowSpec::note(command));
    rows.push(RowSpec::button(
        "act:copy-command",
        "Copy agent command",
        Message::CopyAgentCommand,
    ));
    if let Some(notice) = &tab.action_notice {
        rows.push(RowSpec::note(notice.clone()));
    }
}

fn actions_panel(app: &Forseti) -> PanelSpec {
    let tab = app.active_tab();
    let mut rows = Vec::new();

    let status = selected_run_status_label(app);
    rows.push(RowSpec::note(format!(
        "Selected run: {} · {status}",
        tab.selected_run
            .map(|id| id.0.to_string())
            .unwrap_or_else(|| "none".to_owned())
    )));
    rows.push(RowSpec::muted(format!(
        "Ownership: {} · Attachment: {}",
        if app.selected_is_owned() {
            "owned"
        } else {
            "not owned"
        },
        if app.selected_is_attached() {
            "attached"
        } else {
            "not attached"
        }
    )));

    let summary = app.tab_attention(app.active_tab);
    if summary.any() {
        if summary.human_gates > 0 {
            rows.push(RowSpec::button(
                "act:attention:gates",
                format!(
                    "{} gate{}",
                    summary.human_gates,
                    if summary.human_gates == 1 { "" } else { "s" }
                ),
                Message::OpenAttention(app.active_tab, AttentionKind::HumanGate),
            ));
        }
        if summary.approvals > 0 {
            rows.push(RowSpec::button(
                "act:attention:approvals",
                format!("{} approvals", summary.approvals),
                Message::OpenAttention(app.active_tab, AttentionKind::Approval),
            ));
        }
        if summary.reviews > 0 {
            rows.push(RowSpec::button(
                "act:attention:reviews",
                format!("{} reviews", summary.reviews),
                Message::OpenAttention(app.active_tab, AttentionKind::Review),
            ));
        }
    }

    let selected_active_owned = tab
        .selected_run
        .and_then(|id| app.runtime_runs.iter().find(|run| run.id == id))
        .is_some_and(|run| run.lifecycle == RunLifecycle::Active)
        && app.selected_is_owned();
    if selected_active_owned || tab.run_active() {
        rows.push(RowSpec::button(
            "act:actions-cancel-run",
            "Cancel run",
            Message::CancelRun,
        ));
    }

    if app.attached_durable_active() {
        delegation_rows(app, &mut rows);
    }

    PanelSpec::new("activity-actions", "Actions", rows)
}

fn delegation_rows(app: &Forseti, rows: &mut Vec<RowSpec>) {
    let tab = app.active_tab();
    let Some(run_id) = tab.attached_run else {
        return;
    };
    let run = app.runtime_runs.iter().find(|run| run.id == run_id);
    let tasks = app
        .activity_by_run
        .get(&run_id)
        .map(|activity| activity.tasks.as_slice())
        .unwrap_or(tab.runtime_tasks.as_slice());

    rows.push(RowSpec::heading("Delegate"));
    rows.push(RowSpec::text_input(
        "act:del:title",
        "Title",
        tab.delegate_title.clone(),
        false,
        Message::DelegateTitle,
    ));
    rows.push(RowSpec::text_input(
        "act:del:instructions",
        "Instructions",
        tab.delegate_instructions.clone(),
        false,
        Message::DelegateInstructions,
    ));

    let mut block_reason = None;
    let mut inherited_reviews = None;
    if let (Some(run), Some(Ok(workers))) = (
        run,
        run.map(|run| crate::external::orchestrator_workers(run)),
    ) {
        rows.push(RowSpec::muted("Workers"));
        for worker in &workers {
            let checked = tab.delegate_workers.contains(&worker.agent_id);
            rows.push(RowSpec::toggle(
                format!("act:del:worker:{}", worker.agent_id),
                worker.agent_id.clone(),
                checked,
                Message::DelegateWorker(worker.agent_id.clone(), !checked),
            ));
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
        rows.push(RowSpec::muted(
            "Worker orchestration uses coordinator parent tasks; results appear in groups and tasks.",
        ));
    } else {
        rows.push(RowSpec::text_input(
            "act:del:agents",
            "Agent IDs, comma separated",
            tab.delegate_agents.clone(),
            false,
            Message::DelegateAgents,
        ));
    }

    rows.push(
        RowSpec::button(
            "act:del:flow-seq",
            "Sequential",
            Message::DelegateFlow(GroupFlow::Sequential),
        )
        .selected(tab.delegate_flow == GroupFlow::Sequential),
    );
    rows.push(
        RowSpec::button(
            "act:del:flow-par",
            "Parallel",
            Message::DelegateFlow(GroupFlow::Parallel),
        )
        .selected(tab.delegate_flow == GroupFlow::Parallel),
    );

    for (mode, label, key) in [
        (ScheduleMode::Immediate, "Immediate", "act:del:sched-imm"),
        (ScheduleMode::Manual, "Manual", "act:del:sched-man"),
        (ScheduleMode::Scheduled, "UTC", "act:del:sched-utc"),
    ] {
        rows.push(
            RowSpec::button(key, label, Message::DelegateSchedule(mode))
                .selected(tab.delegate_schedule == mode),
        );
    }
    if tab.delegate_schedule == ScheduleMode::Scheduled {
        rows.push(RowSpec::text_input(
            "act:del:sched-text",
            "YYYY-MM-DD HH:MM",
            tab.delegate_schedule_text.clone(),
            false,
            Message::DelegateScheduleText,
        ));
    }

    if let Some(inherited) = inherited_reviews {
        rows.push(RowSpec::muted(inherited));
        if let Some(reason) = &block_reason {
            rows.push(RowSpec::note(reason.clone()));
        }
        rows.push(RowSpec::button_if(
            "act:del:submit-workers",
            "Delegate to workers",
            Message::SubmitDelegation,
            block_reason.is_none(),
            block_reason.clone().unwrap_or_default(),
        ));
    } else {
        rows.push(RowSpec::toggle(
            "act:del:plan-review",
            "Plan before work",
            tab.delegate_plan_review,
            Message::DelegatePlanReview(!tab.delegate_plan_review),
        ));
        rows.push(RowSpec::toggle(
            "act:del:diff-review",
            "Review before push",
            tab.delegate_diff_review,
            Message::DelegateDiffReview(!tab.delegate_diff_review),
        ));
        rows.push(RowSpec::button(
            "act:del:submit",
            "Delegate",
            Message::SubmitDelegation,
        ));
    }
}

fn selected_run_status_label(app: &Forseti) -> String {
    let tab = app.active_tab();
    let selected_run = tab
        .selected_run
        .and_then(|id| app.runtime_runs.iter().find(|run| run.id == id));
    if app.selected_is_attached()
        && selected_run.is_some_and(|run| run.lifecycle == RunLifecycle::Active)
        && tab.run_status == crate::app::AppRunStatus::WaitingForAgent
    {
        tab.run_status.label().to_owned()
    } else {
        selected_run
            .map(|run| lifecycle_label(run.lifecycle).to_owned())
            .unwrap_or_else(|| tab.run_status.label().to_owned())
    }
}

fn lifecycle_label(lifecycle: RunLifecycle) -> &'static str {
    match lifecycle {
        RunLifecycle::Active => "active",
        RunLifecycle::Completed => "completed",
        RunLifecycle::Failed => "failed",
        RunLifecycle::Cancelled => "cancelled",
    }
}

fn group_status_label(status: GroupStatus) -> &'static str {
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

fn review_status_label(status: ReviewStatus) -> &'static str {
    match status {
        ReviewStatus::Pending => "pending",
        ReviewStatus::Approved => "approved",
        ReviewStatus::ChangesRequested => "changes requested",
        ReviewStatus::Superseded => "superseded",
    }
}

fn diff_prefix(kind: DiffLineKind) -> &'static str {
    match kind {
        DiffLineKind::Context => " ",
        DiffLineKind::Added => "+",
        DiffLineKind::Removed => "-",
    }
}
