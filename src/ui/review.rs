use iced::{
    Element, Length,
    widget::{button, column, container, row, scrollable, text, text_input},
};

use crate::{
    app::{Forseti, Message},
    review::{
        DiffLineKind, DiffSide, ReviewAnchor, ReviewContent, ReviewKind, ReviewStatus, ThreadStatus,
    },
    model::ReviewerKind,
    task::MessageAuthor,
    ui::style,
};

pub const PLAN_LINE_CAP: usize = 500;
pub const DIFF_FILE_CAP: usize = 20;
pub const DIFF_LINE_CAP: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtifactCounts {
    pub displayed_lines: usize,
    pub total_lines: usize,
    pub displayed_files: usize,
    pub total_files: usize,
}

pub fn artifact_counts(content: &ReviewContent) -> ArtifactCounts {
    match content {
        ReviewContent::Plan { text } => {
            let total_lines = text.lines().count();
            ArtifactCounts {
                displayed_lines: total_lines.min(PLAN_LINE_CAP),
                total_lines,
                displayed_files: 0,
                total_files: 0,
            }
        }
        ReviewContent::Diff(snapshot) => {
            let total_lines = snapshot
                .files
                .iter()
                .flat_map(|file| &file.hunks)
                .map(|hunk| hunk.lines.len())
                .sum();
            let mut displayed_lines = 0;
            let mut displayed_files = 0;
            for file in snapshot.files.iter().take(DIFF_FILE_CAP) {
                if displayed_lines >= DIFF_LINE_CAP {
                    break;
                }
                displayed_files += 1;
                for _line in file.hunks.iter().flat_map(|hunk| &hunk.lines) {
                    if displayed_lines >= DIFF_LINE_CAP {
                        break;
                    }
                    displayed_lines += 1;
                }
            }
            ArtifactCounts {
                displayed_lines,
                total_lines,
                displayed_files,
                total_files: snapshot.files.len(),
            }
        }
    }
}

pub fn truncation_summary(content: &ReviewContent) -> Option<String> {
    let counts = artifact_counts(content);
    match content {
        ReviewContent::Plan { .. } if counts.displayed_lines < counts.total_lines => Some(format!(
            "Showing {} of {} lines",
            counts.displayed_lines, counts.total_lines
        )),
        ReviewContent::Diff(_)
            if counts.displayed_lines < counts.total_lines
                || counts.displayed_files < counts.total_files =>
        {
            Some(format!(
                "Showing {} of {} diff lines in {} of {} files",
                counts.displayed_lines,
                counts.total_lines,
                counts.displayed_files,
                counts.total_files
            ))
        }
        _ => None,
    }
}

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let available = app
        .active_tab()
        .runtime_reviews
        .iter()
        .filter(|review| Some(review.task_id) == app.active_tab().selected_task)
        .collect::<Vec<_>>();
    if available.is_empty() {
        return style::empty_state("Plan & diff review", "No review artifacts yet.");
    }
    let selected = app
        .active_tab()
        .selected_review
        .and_then(|id| available.iter().find(|review| review.id == id))
        .copied()
        .or_else(|| available.last().copied())
        .expect("checked reviews");
    let tab = app.active_tab();
    let submitting = tab.review_submission.is_some();
    let pending =
        selected.status == ReviewStatus::Pending && app.selected_is_owned() && !submitting;
    let human_pending = selected.waiting_for_human() && app.selected_is_owned() && !submitting;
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
    let mut reviewer_info = column![text(format!("Reviewer: {reviewer_label}"))
        .size(style::TEXT_OVERLINE)
        .color(style::TEXT_DIM)]
    .spacing(style::SPACE_XS);
    if let Some(agent_review) = &selected.agent_review {
        reviewer_info = reviewer_info.push(
            text(format!(
                "Agent verdict: {} · {}",
                if agent_review.approved {
                    "approved"
                } else {
                    "changes requested"
                },
                agent_review.note
            ))
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_MUTED),
        );
    }

    let mut header = row![]
        .spacing(style::SPACE_SM)
        .align_y(iced::Alignment::Center);
    for review in &available {
        let label = format!(
            "{:?} v{} · {}",
            review.kind,
            review.version,
            status_label(review.status)
        );
        header = header.push(
            button(text(label).size(style::TEXT_OVERLINE))
                .padding([style::SPACE_XS, style::SPACE_SM])
                .style(if review.id == selected.id {
                    style::selected_tab
                } else {
                    style::ghost_button
                })
                .on_press(Message::SelectReview(review.id)),
        );
    }

    let mut content = column![].spacing(2).width(Length::Fill);
    match &selected.content {
        ReviewContent::Plan { text } => {
            for (index, line) in text.lines().take(PLAN_LINE_CAP).enumerate() {
                let anchor = ReviewAnchor::PlanLine {
                    line: index as u32 + 1,
                };
                content = content.push(anchor_row(
                    format!("{:>4}", index + 1),
                    line.to_owned(),
                    pending,
                    anchor,
                    tab.review_anchor.as_ref(),
                ));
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
                content = content.push(anchor_row(
                    "file".to_owned(),
                    format!("{} (accepts a file comment)", file.path.display()),
                    pending,
                    anchor,
                    tab.review_anchor.as_ref(),
                ));
                for hunk in &file.hunks {
                    if rendered >= DIFF_LINE_CAP {
                        break;
                    }
                    content = content.push(
                        text(hunk.header.clone())
                            .size(style::TEXT_MONO)
                            .font(style::monospace())
                            .color(style::TEXT_DIM),
                    );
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
                            side,
                            line: number,
                        };
                        content = content.push(anchor_row(
                            format!("{number:>4}"),
                            format!("{}{}", prefix(line.kind), line.text),
                            pending,
                            anchor,
                            tab.review_anchor.as_ref(),
                        ));
                    }
                }
            }
        }
    }

    let mut artifact_controls = column![].spacing(style::SPACE_SM).width(Length::Fill);
    if let Some(summary) = truncation_summary(&selected.content) {
        artifact_controls = artifact_controls.push(
            text(summary)
                .size(style::TEXT_SECONDARY)
                .color(style::WARNING),
        );
    }
    let copy_label = match selected.kind {
        ReviewKind::Plan => "Copy full plan",
        ReviewKind::Diff => "Copy full diff",
    };
    let mut copy_row = row![style::pill(
        copy_label,
        style::secondary_button,
        Some(Message::CopyReviewArtifact(selected.id)),
    ),]
    .spacing(style::SPACE_SM)
    .align_y(iced::Alignment::Center);
    if let Some(notice) = &tab.action_notice {
        copy_row = copy_row.push(
            text(notice.clone())
                .size(style::TEXT_SECONDARY)
                .color(style::SUCCESS),
        );
    }
    artifact_controls = artifact_controls.push(copy_row);

    let task_agent = tab
        .runtime_tasks
        .iter()
        .find(|task| task.id == selected.task_id)
        .map(|task| task.agent_id.clone())
        .unwrap_or_default();
    let mut threads = column![].spacing(style::SPACE_XS);
    for thread in &selected.threads {
        let effective = thread.effective_agent(&task_agent);
        let label = format!(
            "{} · {} · {:?} · {} message(s)",
            thread_status_label(thread.status),
            effective,
            thread.anchor,
            thread.messages.len()
        );
        let select = button(
            text(label)
                .size(style::TEXT_SECONDARY)
                .color(thread_status_color(thread.status)),
        )
        .padding([style::SPACE_XS, style::SPACE_SM])
        .width(Length::Fill)
        .style(if tab.selected_thread == Some(thread.id) {
            style::selected_tab
        } else {
            style::ghost_button
        })
        .on_press(Message::SelectThread(thread.id));
        let mut card = row![select]
            .spacing(style::SPACE_SM)
            .align_y(iced::Alignment::Center);
        if human_pending && thread.status != ThreadStatus::Resolved {
            card = card.push(
                button(text("Resolve").size(style::TEXT_OVERLINE))
                    .padding([style::SPACE_XS, style::SPACE_SM])
                    .style(style::secondary_button)
                    .on_press(Message::ResolveThread {
                        review_id: selected.id,
                        thread_id: thread.id,
                    }),
            );
        }
        threads = threads.push(
            container(card)
                .padding(style::SPACE_XS)
                .width(Length::Fill)
                .style(style::card_style),
        );
    }
    if selected.threads.is_empty() {
        threads = threads.push(
            text("No threads yet — select a line and open one below.")
                .size(style::TEXT_SECONDARY)
                .color(style::TEXT_DIM),
        );
    }

    // Selected thread: message history, reply composer, reassignment.
    let mut thread_detail = column![].spacing(style::SPACE_XS);
    if let Some(thread_id) = tab.selected_thread {
        if let Some(thread) = selected
            .threads
            .iter()
            .find(|thread| thread.id == thread_id)
        {
            for message in &thread.messages {
                let author = match message.author {
                    MessageAuthor::User => "You",
                    MessageAuthor::Agent => "Agent",
                    MessageAuthor::Reviewer => "Reviewer",
                };
                thread_detail = thread_detail.push(
                    text(format!("{author}: {}", message.body))
                        .size(style::TEXT_SECONDARY)
                        .color(style::TEXT_MUTED)
                        .width(Length::Fill),
                );
            }
            let reply_input =
                text_input("Reply in thread…", &tab.reply_draft).padding(style::SPACE_SM);
            let reply_input = if submitting {
                reply_input
            } else {
                reply_input.on_input(Message::ReplyDraft)
            };
            let can_reply = human_pending
                && thread.status != ThreadStatus::Stale
                && !tab.reply_draft.trim().is_empty();
            let reassign_input =
                text_input("Reassign to agent id…", &tab.reassign_draft).padding(style::SPACE_SM);
            let reassign_input = if submitting {
                reassign_input
            } else {
                reassign_input.on_input(Message::ReassignDraft)
            };
            let can_reassign = human_pending && !tab.reassign_draft.trim().is_empty();
            thread_detail = thread_detail
                .push(
                    row![
                        reply_input.width(Length::Fill),
                        button(text("Reply").size(style::TEXT_BODY))
                            .padding(style::BUTTON_PADDING)
                            .style(style::secondary_button)
                            .on_press_maybe(can_reply.then_some(Message::ReplyToThread {
                                review_id: selected.id,
                                thread_id: thread.id,
                            })),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(iced::Alignment::Center),
                )
                .push(
                    row![
                        reassign_input.width(Length::Fill),
                        button(text("Reassign").size(style::TEXT_BODY))
                            .padding(style::BUTTON_PADDING)
                            .style(style::ghost_button)
                            .on_press_maybe(can_reassign.then_some(Message::ReassignThread {
                                review_id: selected.id,
                                thread_id: thread.id,
                            })),
                    ]
                    .spacing(style::SPACE_SM)
                    .align_y(iced::Alignment::Center),
                );
        }
    }

    let can_comment =
        human_pending && tab.review_anchor.is_some() && !tab.comment_draft.trim().is_empty();
    let comment_input = text_input("Select a line, then open a thread…", &tab.comment_draft)
        .padding(style::SPACE_SM)
        .width(Length::Fill);
    let comment_input = if submitting {
        comment_input
    } else {
        comment_input.on_input(Message::CommentDraft)
    };
    let anchor_caption = tab
        .review_anchor
        .as_ref()
        .map(|anchor| format!("Selected anchor: {anchor:?}"))
        .unwrap_or_else(|| "No line selected".to_owned());
    let composer = column![
        text(anchor_caption)
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_DIM),
        row![
            comment_input,
            button(text("Open thread").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::secondary_button)
                .on_press_maybe(can_comment.then_some(Message::AddReviewComment)),
        ]
        .spacing(style::SPACE_SM)
        .align_y(iced::Alignment::Center),
    ]
    .spacing(style::SPACE_XS);

    let decision_note_input = text_input("Decision note (optional)", &tab.decision_note)
        .padding(style::SPACE_SM)
        .width(Length::Fill);
    let decision_note_input = if submitting {
        decision_note_input
    } else {
        decision_note_input.on_input(Message::DecisionNote)
    };
    let unresolved = selected.unresolved_threads().len();
    let blocking_caption = if human_pending && unresolved > 0 {
        text(format!("{unresolved} unresolved thread(s) block approval"))
            .size(style::TEXT_OVERLINE)
            .color(style::WARNING)
    } else {
        text("").size(style::TEXT_OVERLINE)
    };
    let decision = column![
        style::field_label("Decision note (optional)"),
        decision_note_input,
        blocking_caption,
        row![
            button(text("Approve").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::primary_button)
                .on_press_maybe(
                    (human_pending && unresolved == 0)
                        .then_some(Message::ReviewDecision(selected.id, true)),
                ),
            button(text("Request changes").size(style::TEXT_BODY))
                .padding(style::BUTTON_PADDING)
                .style(style::danger_button)
                .on_press_maybe(human_pending.then_some(Message::ReviewDecision(selected.id, false))),
        ]
        .spacing(style::SPACE_SM),
    ]
    .spacing(style::SPACE_XS);

    let mut layout = column![
        header,
        reviewer_info,
        text(match selected.kind {
            ReviewKind::Plan => "Numbered plan",
            ReviewKind::Diff => "Git diff with old/new anchors",
        })
        .size(style::TEXT_OVERLINE)
        .color(style::TEXT_DIM),
        artifact_controls,
        scrollable(content).height(Length::Fill),
        scrollable(threads).height(Length::Fixed(96.0)),
    ]
    .spacing(style::SPACE_SM)
    .width(Length::Fill)
    .height(Length::Fill);
    if tab.selected_thread.is_some() {
        layout = layout.push(scrollable(thread_detail).height(Length::Fixed(140.0)));
    }
    layout.push(composer).push(decision).into()
}

fn anchor_row(
    number: String,
    body: String,
    enabled: bool,
    anchor: ReviewAnchor,
    selected: Option<&ReviewAnchor>,
) -> Element<'static, Message> {
    let active = selected == Some(&anchor);
    button(
        row![
            text(number)
                .size(style::TEXT_MONO)
                .font(style::monospace())
                .color(style::TEXT_DIM)
                .width(Length::Fixed(48.0)),
            text(body)
                .size(style::TEXT_MONO)
                .font(style::monospace())
                .color(style::TEXT_MUTED),
        ]
        .spacing(style::SPACE_SM),
    )
    .padding([2.0, style::SPACE_XS])
    .width(Length::Fill)
    .style(if active {
        style::selected_tab
    } else {
        style::ghost_button
    })
    .on_press_maybe((enabled && !active).then_some(Message::SetReviewAnchor(anchor)))
    .into()
}

fn prefix(kind: DiffLineKind) -> &'static str {
    match kind {
        DiffLineKind::Context => " ",
        DiffLineKind::Added => "+",
        DiffLineKind::Removed => "-",
    }
}

fn status_label(status: ReviewStatus) -> &'static str {
    match status {
        ReviewStatus::Pending => "pending",
        ReviewStatus::Approved => "approved",
        ReviewStatus::ChangesRequested => "changes requested",
        ReviewStatus::Superseded => "superseded",
    }
}

fn thread_status_label(status: ThreadStatus) -> &'static str {
    match status {
        ThreadStatus::Open => "open",
        ThreadStatus::Answered => "answered",
        ThreadStatus::Resolved => "resolved",
        ThreadStatus::Stale => "stale",
    }
}

fn thread_status_color(status: ThreadStatus) -> iced::Color {
    match status {
        ThreadStatus::Open => style::WARNING,
        ThreadStatus::Answered => style::PRIMARY,
        ThreadStatus::Resolved => style::SUCCESS,
        ThreadStatus::Stale => style::TEXT_DIM,
    }
}
