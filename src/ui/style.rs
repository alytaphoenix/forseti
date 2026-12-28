//! Dark-studio design system: the single source of colors, spacing, and
//! component styles shared by every panel, dialog, and canvas overlay.

use iced::{
    Alignment, Background, Border, Color, Element, Font, Length, Shadow, Theme, Vector,
    font::Weight,
    widget::{
        button, column, container, row, scrollable, space, text,
        text_editor::{self},
        text_input::{self, TextInput},
        tooltip,
    },
};

use crate::{
    app::{AppRunStatus, Message},
    model::DataType,
    run::NodeStatus,
};

// ---------------------------------------------------------------- palette ---

pub const APP_BG: Color = Color::from_rgb8(0x0F, 0x11, 0x15);
pub const CANVAS_BG: Color = Color::from_rgb8(0x10, 0x14, 0x1A);
pub const PANEL: Color = Color::from_rgb8(0x17, 0x1B, 0x22);
pub const PANEL_RAISED: Color = Color::from_rgb8(0x1D, 0x23, 0x2D);
pub const PANEL_HOVER: Color = Color::from_rgb8(0x23, 0x2B, 0x38);
pub const FIELD_BG: Color = Color::from_rgb8(0x11, 0x16, 0x1D);
pub const BORDER: Color = Color::from_rgb8(0x2C, 0x35, 0x42);
pub const BORDER_STRONG: Color = Color::from_rgb8(0x3B, 0x47, 0x59);
pub const TEXT: Color = Color::from_rgb8(0xEE, 0xF2, 0xF7);
pub const TEXT_MUTED: Color = Color::from_rgb8(0x9A, 0xA8, 0xBC);
pub const TEXT_DIM: Color = Color::from_rgb8(0x85, 0x93, 0xA8);
pub const PRIMARY: Color = Color::from_rgb8(0x5A, 0xC8, 0xFA);
pub const PRIMARY_HOVER: Color = Color::from_rgb8(0x7D, 0xD3, 0xFC);
pub const PINK: Color = Color::from_rgb8(0xF4, 0x72, 0xB6);
pub const PINK_HOVER: Color = Color::from_rgb8(0xF9, 0xA8, 0xD4);
pub const SUCCESS: Color = Color::from_rgb8(0x34, 0xD3, 0x99);
pub const WARNING: Color = Color::from_rgb8(0xFB, 0xBF, 0x24);
pub const ERROR: Color = Color::from_rgb8(0xFB, 0x71, 0x85);
pub const TOOL: Color = Color::from_rgb8(0xFB, 0x92, 0x3C);
pub const NEUTRAL: Color = Color::from_rgb8(0x94, 0xA3, 0xB8);

/// Background of a disabled control.
pub const DISABLED_BG: Color = Color::from_rgb8(0x25, 0x30, 0x3C);
/// Background of a disabled text field.
const FIELD_BG_DISABLED: Color = Color::from_rgb8(0x0D, 0x11, 0x17);
/// Text on a saturated primary background.
const ON_PRIMARY: Color = Color::from_rgb8(0x08, 0x10, 0x18);
/// Text on a saturated danger background.
const ON_DANGER: Color = Color::from_rgb8(0x21, 0x06, 0x0B);
const DANGER_HOVER: Color = Color::from_rgb8(0xFC, 0x92, 0xA2);

// ---------------------------------------------------------------- spacing ---

pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;
pub const SPACE_2XL: f32 = 32.0;

/// Outer window padding.
pub const SHELL_PADDING: f32 = 16.0;
/// Gap between shell panels.
pub const PANEL_GAP: f32 = 12.0;
pub const TOOLBAR_HEIGHT: f32 = 72.0;
pub const CANVAS_HEADER_HEIGHT: f32 = 48.0;
pub const SIDEBAR_WIDTH: f32 = 248.0;
pub const INSPECTOR_WIDTH: f32 = 360.0;

// ------------------------------------------------------------- typography ---

pub const TEXT_BODY: f32 = 14.0;
pub const TEXT_SECONDARY: f32 = 13.0;
pub const TEXT_OVERLINE: f32 = 12.0;
pub const TEXT_PANEL_TITLE: f32 = 18.0;
pub const TEXT_TITLE: f32 = 20.0;
pub const TEXT_MONO: f32 = 13.0;

/// Comfortable pill button padding.
pub const BUTTON_PADDING: [f32; 2] = [9.0, 14.0];
/// Compact pill padding for inline row actions.
pub const COMPACT_PADDING: [f32; 2] = [6.0, 12.0];

/// A pill button in one of the shared button styles.
pub fn pill(
    label: impl Into<String>,
    button_style: fn(&Theme, button::Status) -> button::Style,
    on_press: Option<Message>,
) -> Element<'static, Message> {
    button(text(label.into()).size(TEXT_BODY))
        .padding(BUTTON_PADDING)
        .style(button_style)
        .on_press_maybe(on_press)
        .into()
}

pub fn tab_button(
    label: String,
    button_style: fn(&Theme, button::Status) -> button::Style,
    on_press: Option<Message>,
) -> Element<'static, Message> {
    button(text(label).size(TEXT_BODY))
        .padding(BUTTON_PADDING)
        .style(button_style)
        .on_press_maybe(on_press)
        .into()
}

/// A compact pill for inline rows.
pub fn compact_pill(
    label: impl Into<String>,
    button_style: fn(&Theme, button::Status) -> button::Style,
    on_press: Option<Message>,
) -> Element<'static, Message> {
    button(text(label.into()).size(TEXT_SECONDARY))
        .padding(COMPACT_PADDING)
        .style(button_style)
        .on_press_maybe(on_press)
        .into()
}

/// Semibold sans-serif, used for titles and emphasized labels.
pub fn semibold() -> Font {
    Font {
        weight: Weight::Semibold,
        ..Font::DEFAULT
    }
}

/// Monospace font for code, JSON, model ids, and diagnostics.
pub fn monospace() -> Font {
    Font::MONOSPACE
}

fn tint(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
}

/// Opaque blend of `accent` over `base`, for tinted surfaces that sit on panels.
fn blend(base: Color, accent: Color, factor: f32) -> Color {
    Color {
        r: base.r + (accent.r - base.r) * factor,
        g: base.g + (accent.g - base.g) * factor,
        b: base.b + (accent.b - base.b) * factor,
        a: 1.0,
    }
}

fn pill_style(background: Color, text_color: Color) -> button::Style {
    button::Style {
        background: Some(Background::Color(background)),
        text_color,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

fn disabled_button() -> button::Style {
    button::Style {
        background: Some(Background::Color(DISABLED_BG)),
        text_color: TEXT_DIM,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

// ---------------------------------------------------------------- buttons ---

pub fn primary_button(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active | button::Status::Pressed => pill_style(PRIMARY, ON_PRIMARY),
        button::Status::Hovered => pill_style(PRIMARY_HOVER, ON_PRIMARY),
        button::Status::Disabled => disabled_button(),
    }
}

pub fn secondary_button(_: &Theme, status: button::Status) -> button::Style {
    let base = button::Style {
        background: Some(Background::Color(PANEL_RAISED)),
        text_color: TEXT,
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 999.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    };
    match status {
        button::Status::Active => base,
        button::Status::Hovered | button::Status::Pressed => button::Style {
            background: Some(Background::Color(PANEL_HOVER)),
            border: Border {
                color: BORDER_STRONG,
                ..base.border
            },
            ..base
        },
        button::Status::Disabled => disabled_button(),
    }
}

pub fn ghost_button(_: &Theme, status: button::Status) -> button::Style {
    let base = button::Style {
        background: None,
        text_color: TEXT_MUTED,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    };
    match status {
        button::Status::Active => base,
        button::Status::Hovered => button::Style {
            background: Some(Background::Color(PANEL_HOVER)),
            text_color: TEXT,
            ..base
        },
        button::Status::Pressed => button::Style {
            background: Some(Background::Color(PANEL_RAISED)),
            text_color: TEXT,
            ..base
        },
        button::Status::Disabled => button::Style {
            text_color: TEXT_DIM,
            ..base
        },
    }
}

pub fn danger_button(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active | button::Status::Pressed => pill_style(ERROR, ON_DANGER),
        button::Status::Hovered => pill_style(DANGER_HOVER, ON_DANGER),
        button::Status::Disabled => disabled_button(),
    }
}

/// Ghost button that reads as selected: pink text on a raised surface.
pub fn selected_tab(_: &Theme, status: button::Status) -> button::Style {
    let base = button::Style {
        background: Some(Background::Color(PANEL_HOVER)),
        text_color: PINK,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    };
    match status {
        button::Status::Active => base,
        button::Status::Hovered => button::Style {
            text_color: PINK_HOVER,
            ..base
        },
        button::Status::Pressed => button::Style {
            background: Some(Background::Color(PANEL_RAISED)),
            ..base
        },
        button::Status::Disabled => button::Style {
            text_color: TEXT_DIM,
            ..base
        },
    }
}

// ----------------------------------------------------------------- fields ---

pub fn field_style(_: &Theme, status: text_input::Status) -> text_input::Style {
    let base = text_input::Style {
        background: Background::Color(FIELD_BG),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: SPACE_SM.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_DIM,
        value: TEXT,
        selection: tint(PRIMARY, 0.35),
    };
    match status {
        text_input::Status::Active => base,
        text_input::Status::Hovered => text_input::Style {
            border: Border {
                color: BORDER_STRONG,
                ..base.border
            },
            ..base
        },
        text_input::Status::Focused { .. } => text_input::Style {
            border: Border {
                color: PRIMARY,
                ..base.border
            },
            ..base
        },
        text_input::Status::Disabled => text_input::Style {
            background: Background::Color(FIELD_BG_DISABLED),
            value: TEXT_DIM,
            ..base
        },
    }
}

pub fn editor_style(_: &Theme, status: text_editor::Status) -> text_editor::Style {
    let base = text_editor::Style {
        background: Background::Color(FIELD_BG),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: SPACE_SM.into(),
        },
        placeholder: TEXT_DIM,
        value: TEXT,
        selection: tint(PRIMARY, 0.35),
    };
    match status {
        text_editor::Status::Active => base,
        text_editor::Status::Hovered => text_editor::Style {
            border: Border {
                color: BORDER_STRONG,
                ..base.border
            },
            ..base
        },
        text_editor::Status::Focused { .. } => text_editor::Style {
            border: Border {
                color: PRIMARY,
                ..base.border
            },
            ..base
        },
        text_editor::Status::Disabled => text_editor::Style {
            background: Background::Color(FIELD_BG_DISABLED),
            value: TEXT_DIM,
            ..base
        },
    }
}

/// A styled single-line text field.
///
/// The widget copies its value, so only the placeholder drives the lifetime.
pub fn field<'a>(placeholder: &'a str, value: &str) -> TextInput<'a, Message> {
    iced::widget::text_input(placeholder, value)
        .padding([SPACE_SM, SPACE_MD])
        .size(TEXT_BODY)
        .style(field_style)
}

/// A styled single-line field for code, JSON, or identifiers.
pub fn mono_field<'a>(placeholder: &'a str, value: &str) -> TextInput<'a, Message> {
    iced::widget::text_input(placeholder, value)
        .padding([SPACE_SM, SPACE_MD])
        .size(TEXT_MONO)
        .font(monospace())
        .style(field_style)
}

/// Padding applied to every styled code editor.
pub const EDITOR_PADDING: f32 = SPACE_SM;

// --------------------------------------------------------------- surfaces ---

pub fn app_background_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(APP_BG)),
        ..container::Style::default()
    }
}

/// Sidebar, canvas, inspector, and bottom panels.
pub fn panel_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(PANEL)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 14.0.into(),
        },
        ..container::Style::default()
    }
}

/// A raised card inside a panel.
pub fn card_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(PANEL_RAISED)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    }
}

pub fn modal_panel_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(PANEL)),
        border: Border {
            color: BORDER_STRONG,
            width: 1.0,
            radius: 16.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba8(0, 0, 0, 0.55),
            offset: Vector::new(0.0, 18.0),
            blur_radius: 48.0,
        },
        ..container::Style::default()
    }
}

pub fn modal_backdrop_style(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba8(5, 7, 10, 0.76))),
        ..container::Style::default()
    }
}

/// A slim, subtle scrollbar with a transparent track.
pub fn scrollable_style(_: &Theme, status: scrollable::Status) -> scrollable::Style {
    let scroller = match status {
        scrollable::Status::Active { .. } => blend(PANEL, TEXT_DIM, 0.45),
        scrollable::Status::Hovered { .. } => blend(PANEL, TEXT_MUTED, 0.75),
        scrollable::Status::Dragged { .. } => TEXT_MUTED,
    };
    let rail = scrollable::Rail {
        background: None,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: SPACE_XS.into(),
        },
        scroller: scrollable::Scroller {
            background: Background::Color(scroller),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: SPACE_XS.into(),
            },
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: Background::Color(PANEL_RAISED),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 999.0.into(),
            },
            shadow: Shadow::default(),
            icon: TEXT_MUTED,
        },
    }
}

/// Vertical scrollbar geometry that matches [`scrollable_style`].
pub fn scrollable_direction() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::default()
            .width(SPACE_SM)
            .scroller_width(SPACE_XS)
            .margin(2.0),
    )
}

// ------------------------------------------------------------------ colors ---

/// A section inherits its colour from the blocks inside it: the frame is the
/// unit a person thinks about while a run is in flight.
pub fn section_status_color(status: crate::model::SectionStatus) -> Color {
    match status {
        crate::model::SectionStatus::Pending => NEUTRAL,
        crate::model::SectionStatus::Running => PRIMARY,
        crate::model::SectionStatus::Complete => SUCCESS,
        crate::model::SectionStatus::Failed => ERROR,
        crate::model::SectionStatus::Skipped => TEXT_DIM,
    }
}

pub fn section_status_label(status: crate::model::SectionStatus) -> &'static str {
    match status {
        crate::model::SectionStatus::Pending => "Pending",
        crate::model::SectionStatus::Running => "Running",
        crate::model::SectionStatus::Complete => "Complete",
        crate::model::SectionStatus::Failed => "Failed",
        crate::model::SectionStatus::Skipped => "Skipped",
    }
}

/// Accent color for a template category (`Input`, `Agent`, `Tool`, `Logic`,
/// `Control`, `Output`).
pub fn kind_color(category: &str) -> Color {
    match category {
        "Input" => PRIMARY,
        "Agent" => PINK,
        "Tool" => TOOL,
        "Logic" => WARNING,
        "Triggers" => WARNING,
        "Control" => SUCCESS,
        _ => NEUTRAL,
    }
}

pub fn data_type_color(data_type: DataType) -> Color {
    match data_type {
        DataType::Any => NEUTRAL,
        DataType::Text => PRIMARY,
        DataType::Image => PINK,
        DataType::File => SUCCESS,
        DataType::Boolean => WARNING,
        DataType::Tool => TOOL,
    }
}

pub fn node_status_color(status: NodeStatus) -> Color {
    match status {
        NodeStatus::Pending | NodeStatus::Skipped => TEXT_DIM,
        NodeStatus::Running => PRIMARY,
        NodeStatus::Waiting => WARNING,
        NodeStatus::Succeeded => SUCCESS,
        NodeStatus::Failed => ERROR,
    }
}

pub fn app_status_color(status: AppRunStatus) -> Color {
    match status {
        AppRunStatus::Idle => TEXT_MUTED,
        AppRunStatus::Running => PRIMARY,
        AppRunStatus::Waiting | AppRunStatus::WaitingForAgent | AppRunStatus::WaitingForTasks => {
            WARNING
        }
        AppRunStatus::Completed => SUCCESS,
        AppRunStatus::Failed => ERROR,
        AppRunStatus::Cancelled => TEXT_DIM,
    }
}

// --------------------------------------------------------------- fragments ---

/// Uppercase 11 px section label.
pub fn section_title(label: &str) -> Element<'static, Message> {
    text(label.to_uppercase())
        .size(TEXT_OVERLINE)
        .font(semibold())
        .color(TEXT_DIM)
        .into()
}

/// A small rounded dot, used for status and dirty indicators.
pub fn dot(color: Color, size: f32) -> Element<'static, Message> {
    container(space())
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 999.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// Small rounded chip used for category and status badges.
fn chip(label: impl Into<String>, color: Color, size: f32) -> Element<'static, Message> {
    container(text(label.into()).size(size).font(semibold()).color(color))
        .padding([2.0, SPACE_SM])
        .style(move |_theme| container::Style {
            background: Some(Background::Color(blend(PANEL, color, 0.18))),
            border: Border {
                color: blend(PANEL, color, 0.45),
                width: 1.0,
                radius: 999.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// Neutral badge with a label and accent color.
pub fn badge(label: &'static str, color: Color) -> Element<'static, Message> {
    chip(label, color, TEXT_OVERLINE)
}

/// Category badge: Input cyan, Agent pink, Tool orange, Logic amber,
/// Control green, Output neutral.
pub fn kind_badge(category: &'static str) -> Element<'static, Message> {
    badge(category, kind_color(category))
}

/// Small neutral counter chip.
pub fn count_badge(count: usize) -> Element<'static, Message> {
    container(
        text(count.to_string())
            .size(TEXT_OVERLINE)
            .font(semibold())
            .color(TEXT_MUTED),
    )
    .padding([2.0, SPACE_SM])
    .style(|_theme| container::Style {
        background: Some(Background::Color(PANEL_HOVER)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

/// Status badge: colored dot plus label.
pub fn status_badge(label: &'static str, color: Color) -> Element<'static, Message> {
    container(
        row![
            dot(color, 6.0),
            text(label).size(TEXT_SECONDARY).color(color)
        ]
        .spacing(SPACE_XS + 2.0)
        .align_y(Alignment::Center),
    )
    .padding([3.0, SPACE_SM])
    .style(move |_theme| container::Style {
        background: Some(Background::Color(blend(PANEL, color, 0.14))),
        border: Border {
            color: blend(PANEL, color, 0.40),
            width: 1.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

/// Centered placeholder for an empty list or unselected panel.
pub fn empty_state(title: &'static str, body: &'static str) -> Element<'static, Message> {
    actionable_empty_state(title, body, Vec::new())
}

pub fn actionable_empty_state(
    title: &'static str,
    body: &'static str,
    actions: Vec<Element<'static, Message>>,
) -> Element<'static, Message> {
    let mut content = column![
        text(title)
            .size(TEXT_BODY)
            .font(semibold())
            .color(TEXT_MUTED)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        text(body)
            .size(TEXT_SECONDARY)
            .color(TEXT_DIM)
            .align_x(Alignment::Center)
            .width(Length::Fill),
    ]
    .spacing(SPACE_SM)
    .width(Length::Fill);
    if !actions.is_empty() {
        let mut buttons = row![].spacing(SPACE_SM).align_y(Alignment::Center);
        for action in actions {
            buttons = buttons.push(action);
        }
        content = content.push(
            container(buttons)
                .width(Length::Fill)
                .center_x(Length::Fill),
        );
    }
    container(content)
        .padding([SPACE_XL, SPACE_MD])
        .width(Length::Fill)
        .style(card_style)
        .into()
}

pub fn with_tooltip<'a>(
    content: impl Into<Element<'a, Message>>,
    description: &str,
) -> Element<'a, Message> {
    tooltip(
        content,
        container(
            text(description.to_owned())
                .size(TEXT_SECONDARY)
                .color(TEXT),
        )
        .padding([SPACE_XS, SPACE_SM])
        .style(card_style),
        tooltip::Position::Top,
    )
    .into()
}

/// Tinted panel with a 4 px accent bar down its left edge.
fn edge_callout(
    accent: Color,
    padding: f32,
    content: Element<'_, Message>,
) -> Element<'_, Message> {
    container(
        container(content)
            .padding(padding)
            .width(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(blend(PANEL, accent, 0.10))),
                border: Border {
                    color: blend(PANEL, accent, 0.34),
                    width: 1.0,
                    radius: 9.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .padding(iced::Padding {
        top: 1.0,
        right: 1.0,
        bottom: 1.0,
        left: SPACE_XS,
    })
    .width(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(Background::Color(accent)),
        border: Border {
            color: blend(PANEL, accent, 0.34),
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

/// Shared error surface for structured, scrollable error summaries.
pub fn error_panel<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    edge_callout(ERROR, SPACE_MD, content.into())
}

/// Error callout with an optional dismiss action.
pub fn error_callout<'a>(
    message: &'a str,
    action: Option<(&'static str, Message)>,
) -> Element<'a, Message> {
    let mut content = row![
        text(message)
            .size(TEXT_SECONDARY)
            .color(TEXT)
            .width(Length::Fill)
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    if let Some((label, message)) = action {
        content = content.push(
            button(text(label).size(TEXT_SECONDARY))
                .padding([SPACE_XS, SPACE_MD])
                .style(ghost_button)
                .on_press(message),
        );
    }
    edge_callout(ERROR, SPACE_MD, content.into())
}

/// Warning callout with a title and one line of body text.
pub fn warning_callout<'a>(title: &'a str, body: &'a str) -> Element<'a, Message> {
    edge_callout(
        WARNING,
        SPACE_MD,
        column![
            text(title)
                .size(TEXT_SECONDARY)
                .font(semibold())
                .color(WARNING),
            text(body).size(TEXT_SECONDARY).color(TEXT_MUTED),
        ]
        .spacing(SPACE_XS)
        .width(Length::Fill)
        .into(),
    )
}

/// Warning surface with caller-composed content.
pub fn warning_panel<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    edge_callout(WARNING, SPACE_LG, content.into())
}

/// Compact error message shown directly beneath a field.
pub fn inline_error(message: &str) -> Element<'static, Message> {
    container(text(message.to_owned()).size(TEXT_OVERLINE).color(ERROR))
        .padding([SPACE_XS, SPACE_SM])
        .width(Length::Fill)
        .style(|_theme| container::Style {
            background: Some(Background::Color(blend(PANEL, ERROR, 0.12))),
            border: Border {
                color: blend(PANEL, ERROR, 0.40),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// Small muted caption above a field.
pub fn field_label(label: &str) -> Element<'static, Message> {
    text(label.to_owned())
        .size(TEXT_SECONDARY)
        .color(TEXT_MUTED)
        .into()
}
