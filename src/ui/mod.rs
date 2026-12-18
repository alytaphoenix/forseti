pub mod activity;
pub mod canvas;
pub mod chat;
pub mod input;
pub mod inspector;
pub mod library;
pub mod output;
pub mod policy;
pub mod review;
pub mod sidebar;
pub mod style;

use iced::{
    Alignment, Background, Element, Length, Theme,
    widget::{column, container, row, space, stack, text},
};

use crate::app::{Forseti, Message};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let mut shell = column![toolbar(app)]
        .spacing(style::PANEL_GAP)
        .padding(style::SHELL_PADDING);
    if let Some(error) = app.errors.last() {
        shell = shell.push(style::error_callout(
            error.as_str(),
            Some(("Dismiss", Message::DismissError)),
        ));
    }
    let workflow = row![sidebar::view(app), canvas_panel(app), inspector::view(app),]
        .spacing(style::PANEL_GAP)
        .height(Length::FillPortion(3));
    let bottom = row![input::view(app), output::view(app)]
        .spacing(style::PANEL_GAP)
        .height(Length::FillPortion(2));
    let base = container(shell.push(workflow).push(bottom))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(app_background_style);

    let mut layers = vec![base.into()];
    if app.confirm_discard {
        layers.push(discard_overlay());
    }
    if app.library_open {
        layers.push(library::view(app));
    }
    if app.save_template_form.is_some() {
        layers.push(save_template_overlay(app));
    }
    if let Some(id) = &app.confirm_delete_template {
        layers.push(delete_template_overlay(id));
    }
    if app.activity_open {
        layers.push(activity::view(app));
    }
    if app.policy_open {
        layers.push(policy::view(app));
    }
    stack(layers)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn toolbar(app: &Forseti) -> Element<'_, Message> {
    let active = app.run_active();
    let name = if app.workflow.name.is_empty() {
        "Untitled"
    } else {
        app.workflow.name.as_str()
    };
    let subtitle: Element<'_, Message> = if app.dirty {
        row![
            style::dot(style::WARNING, 6.0),
            text("Unsaved")
                .size(style::TEXT_OVERLINE)
                .color(style::TEXT_DIM),
        ]
        .spacing(style::SPACE_XS + 2.0)
        .align_y(Alignment::Center)
        .into()
    } else {
        let caption = app
            .current_path
            .as_deref()
            .and_then(std::path::Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Not saved yet".into());
        text(caption)
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_DIM)
            .into()
    };
    let title = column![
        text(name)
            .size(style::TEXT_TITLE)
            .font(style::semibold())
            .color(style::TEXT),
        subtitle,
    ]
    .spacing(2)
    .align_x(Alignment::Start);

    let file_actions = row![
        style::pill(
            "New",
            style::ghost_button,
            (!active).then_some(Message::NewWorkflow)
        ),
        style::pill(
            "Open",
            style::ghost_button,
            (!active).then_some(Message::OpenWorkflow)
        ),
        style::pill(
            "Save",
            style::secondary_button,
            (!active).then_some(Message::SaveWorkflow)
        ),
        style::pill(
            "Save As",
            style::secondary_button,
            (!active).then_some(Message::SaveWorkflowAs)
        ),
    ]
    .spacing(style::SPACE_SM)
    .align_y(Alignment::Center);

    let runtime_actions = row![
        style::pill(
            "Activity",
            style::secondary_button,
            Some(Message::OpenActivity)
        ),
        style::pill(
            "Policy",
            style::secondary_button,
            (!active).then_some(Message::OpenPolicy)
        ),
    ]
    .spacing(style::SPACE_SM);

    let run_action: Element<'_, Message> = if active {
        style::pill("Cancel", style::danger_button, Some(Message::CancelRun))
    } else {
        style::pill("Run", style::primary_button, Some(Message::StartRun))
    };

    container(
        row![
            title,
            space().width(Length::Fill),
            file_actions,
            runtime_actions,
            space().width(Length::Fill),
            style::status_badge(
                app.run_status.label(),
                style::app_status_color(app.run_status)
            ),
            run_action,
        ]
        .spacing(style::SPACE_MD)
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .height(Length::Fixed(style::TOOLBAR_HEIGHT))
    .width(Length::Fill)
    .align_y(Alignment::Center)
    .into()
}

/// Canvas panel: a compact header that owns the zoom controls, then the graph.
fn canvas_panel(app: &Forseti) -> Element<'_, Message> {
    let header = container(
        row![
            text("Workflow")
                .size(style::TEXT_BODY)
                .font(style::semibold())
                .color(style::TEXT_MUTED),
            text(format!(
                "{} nodes · {} sections",
                app.workflow.nodes.len(),
                app.workflow.sections.len()
            ))
            .size(style::TEXT_OVERLINE)
            .color(style::TEXT_DIM),
            space().width(Length::Fill),
            style::pill(
                "Section",
                style::secondary_button,
                Some(Message::AddSection)
            ),
            style::pill("−", style::secondary_button, Some(Message::CanvasZoomOut)),
            style::pill("+", style::secondary_button, Some(Message::CanvasZoomIn)),
            style::pill("Fit", style::secondary_button, Some(Message::CanvasFit)),
        ]
        .spacing(style::SPACE_SM)
        .align_y(Alignment::Center),
    )
    .height(Length::Fixed(style::CANVAS_HEADER_HEIGHT))
    .padding([0.0, style::SPACE_MD])
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let divider = container(space())
        .height(Length::Fixed(1.0))
        .width(Length::Fill)
        .style(|_theme| iced::widget::container::Style {
            background: Some(Background::Color(style::BORDER)),
            ..iced::widget::container::Style::default()
        });

    container(
        column![
            header,
            divider,
            iced::widget::canvas(canvas::CanvasProgram::new(app))
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(1)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(style::panel_style)
    .into()
}

fn modal_panel<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(
        container(content)
            .padding(style::SPACE_XL)
            .style(modal_panel_style),
    )
    .center_x(Length::Fill)
    .center_y(Length::Fill)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(modal_backdrop_style)
    .into()
}

fn modal_title(title: &'static str) -> Element<'static, Message> {
    text(title)
        .size(style::TEXT_TITLE)
        .font(style::semibold())
        .color(style::TEXT)
        .into()
}

fn modal_caption(caption: impl Into<String>) -> Element<'static, Message> {
    text(caption.into())
        .size(style::TEXT_SECONDARY)
        .color(style::TEXT_MUTED)
        .into()
}

fn modal_actions(actions: Vec<Element<'static, Message>>) -> Element<'static, Message> {
    let mut actions_row = row![space().width(Length::Fill)].spacing(style::SPACE_SM);
    for action in actions {
        actions_row = actions_row.push(action);
    }
    actions_row.align_y(Alignment::Center).into()
}

fn discard_overlay() -> Element<'static, Message> {
    modal_panel(
        column![
            modal_title("Discard unsaved changes?"),
            modal_caption("Save before replacing the current workflow, discard it, or cancel."),
            modal_actions(vec![
                style::pill("Cancel", style::ghost_button, Some(Message::CancelDiscard)),
                style::pill(
                    "Save",
                    style::primary_button,
                    Some(Message::ConfirmDiscardSave)
                ),
                style::pill(
                    "Discard",
                    style::danger_button,
                    Some(Message::ConfirmDiscard)
                ),
            ]),
        ]
        .spacing(style::SPACE_LG)
        .width(Length::Fixed(460.0)),
    )
}

fn save_template_overlay(app: &Forseti) -> Element<'_, Message> {
    let Some(form) = &app.save_template_form else {
        return space().into();
    };
    modal_panel(
        column![
            modal_title("Save node to library"),
            modal_caption("The template copies this node's configuration and node kind only."),
            text_input_field("Name", &form.name, Message::SaveTemplateName),
            text_input_field(
                "Description",
                &form.description,
                Message::SaveTemplateDescription
            ),
            modal_actions(vec![
                style::pill(
                    "Cancel",
                    style::ghost_button,
                    Some(Message::CancelSaveTemplate)
                ),
                style::pill(
                    "Save",
                    style::primary_button,
                    Some(Message::ConfirmSaveTemplate)
                ),
            ]),
        ]
        .spacing(style::SPACE_LG)
        .width(Length::Fixed(480.0)),
    )
}

fn delete_template_overlay(id: &crate::library::TemplateId) -> Element<'static, Message> {
    modal_panel(
        column![
            modal_title("Delete this template?"),
            modal_caption(format!(
                "{} and its favorite entry will be removed.",
                id.as_str()
            )),
            modal_actions(vec![
                style::pill(
                    "Cancel",
                    style::ghost_button,
                    Some(Message::LibraryDeleteCancel)
                ),
                style::pill(
                    "Delete",
                    style::danger_button,
                    Some(Message::LibraryDeleteConfirm)
                ),
            ]),
        ]
        .spacing(style::SPACE_LG)
        .width(Length::Fixed(440.0)),
    )
}

pub fn text_input_field<'a>(
    label: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    column![
        style::field_label(label),
        style::field("", value).on_input(on_input),
    ]
    .spacing(style::SPACE_XS + 2.0)
    .width(Length::Fill)
    .into()
}

pub fn field_error<'a>(message: Option<&'a str>) -> Element<'a, Message> {
    match message {
        Some(message) => style::inline_error(message),
        None => space().into(),
    }
}

/// An aspect-preserving image inside a raised frame.
pub fn image_frame(bytes: Vec<u8>, max_width: f32, max_height: f32) -> Element<'static, Message> {
    let Some((width, height)) = image::load_from_memory(&bytes)
        .ok()
        .map(|image| (image.width(), image.height()))
        .filter(|(width, height)| *width > 0 && *height > 0)
    else {
        return text("Preview unavailable for this image.")
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_DIM)
            .into();
    };
    let scale = (max_width / width as f32)
        .min(max_height / height as f32)
        .min(1.0);
    let width = (width as f32 * scale).max(1.0);
    let height = (height as f32 * scale).max(1.0);
    container(
        container(
            iced::widget::image(iced::widget::image::Handle::from_bytes(bytes))
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .content_fit(iced::ContentFit::Contain),
        )
        .padding(style::SPACE_MD)
        .style(style::card_style),
    )
    .into()
}

/// Centered variant of [`image_frame`] for full-width result areas.
pub fn image_frame_centered(
    bytes: Vec<u8>,
    max_width: f32,
    max_height: f32,
) -> Element<'static, Message> {
    container(image_frame(bytes, max_width, max_height))
        .width(Length::Fill)
        .center_x(Length::Fill)
        .into()
}

pub fn card<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(style::SPACE_LG)
        .width(Length::Fill)
        .style(card_style)
        .into()
}

pub fn app_background_style(theme: &Theme) -> iced::widget::container::Style {
    style::app_background_style(theme)
}

pub fn card_style(theme: &Theme) -> iced::widget::container::Style {
    style::card_style(theme)
}

pub fn modal_panel_style(theme: &Theme) -> iced::widget::container::Style {
    style::modal_panel_style(theme)
}

pub fn modal_backdrop_style(theme: &Theme) -> iced::widget::container::Style {
    style::modal_backdrop_style(theme)
}
