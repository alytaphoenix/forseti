use iced::{
    Element, Length,
    widget::{button, column, container, row, scrollable, text, text_input},
};

use crate::{
    app::{Forseti, Message},
    review::{DiffLineKind, DiffSide, ReviewAnchor, ReviewContent, ReviewKind, ReviewStatus},
    ui::style,
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let available = app
        .runtime_reviews
        .iter()
        .filter(|review| Some(review.task_id) == app.selected_task)
        .collect::<Vec<_>>();
    if available.is_empty() {
        return style::empty_state("Plan & diff review", "No review artifacts yet.");
    }
    let selected = app
        .selected_review
        .and_then(|id| available.iter().find(|review| review.id == id))
        .copied()
        .or_else(|| available.last().copied())
        .expect("checked reviews");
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
            for (index, line) in text.lines().take(500).enumerate() {
                let anchor = ReviewAnchor::PlanLine {
                    line: index as u32 + 1,
                };
                content = content.push(anchor_row(
                    format!("{:>4}", index + 1),
                    line.to_owned(),
                    selected.status == ReviewStatus::Pending,
                    anchor,
                    app.review_anchor.as_ref(),
                ));
            }
        }
        ReviewContent::Diff(snapshot) => {
            let mut rendered = 0;
            for file in snapshot.files.iter().take(20) {
                if rendered >= 500 {
                    break;
                }
                let anchor = ReviewAnchor::DiffFile {
                    path: file.path.clone(),
                };
                content = content.push(anchor_row(
                    "file".to_owned(),
                    format!("{} (accepts a file comment)", file.path.display()),
                    selected.status == ReviewStatus::Pending,
                    anchor,
                    app.review_anchor.as_ref(),
                ));
                for (hunk_index, hunk) in file.hunks.iter().enumerate() {
                    content = content.push(
                        text(hunk.header.clone())
                            .size(style::TEXT_MONO)
                            .font(style::monospace())
                            .color(style::TEXT_DIM),
                    );
                    for line in hunk.lines.iter().take(500 - rendered.min(500)) {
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
                            selected.status == ReviewStatus::Pending,
                            anchor,
                            app.review_anchor.as_ref(),
                        ));
                    }
                    let _ = hunk_index;
                }
            }
        }
    }
    let mut comments = column![].spacing(style::SPACE_XS);
    for comment in &selected.comments {
        comments = comments.push(
            container(
                text(format!("{:?}: {}", comment.anchor, comment.body))
                    .size(style::TEXT_SECONDARY)
                    .color(style::TEXT_MUTED)
                    .width(Length::Fill),
            )
            .padding(style::SPACE_SM)
            .width(Length::Fill)
            .style(style::card_style),
        );
    }
    let pending = selected.status == ReviewStatus::Pending && app.selected_is_attached();
    let composer = row![
        text_input("Line or overall comment…", &app.comment_draft)
            .on_input(Message::CommentDraft)
            .padding(style::SPACE_SM)
            .width(Length::Fill),
        button(text("Comment").size(style::TEXT_BODY))
            .padding(style::BUTTON_PADDING)
            .style(style::secondary_button)
            .on_press_maybe(
                (pending && app.review_anchor.is_some()).then_some(Message::AddReviewComment)
            ),
    ]
    .spacing(style::SPACE_SM)
    .align_y(iced::Alignment::Center);
    let decision = row![
        button(text("Approve").size(style::TEXT_BODY))
            .padding(style::BUTTON_PADDING)
            .style(style::primary_button)
            .on_press_maybe(pending.then_some(Message::ReviewDecision(selected.id, true))),
        button(text("Request changes").size(style::TEXT_BODY))
            .padding(style::BUTTON_PADDING)
            .style(style::danger_button)
            .on_press_maybe(pending.then_some(Message::ReviewDecision(selected.id, false))),
    ]
    .spacing(style::SPACE_SM);

    column![
        header,
        text(match selected.kind {
            ReviewKind::Plan => "Numbered plan",
            ReviewKind::Diff => "Git diff with old/new anchors",
        })
        .size(style::TEXT_OVERLINE)
        .color(style::TEXT_DIM),
        scrollable(content).height(Length::Fill),
        comments,
        composer,
        decision,
    ]
    .spacing(style::SPACE_SM)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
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
