use iced::{
    Element, Length,
    widget::{checkbox, column, text},
};

use crate::{
    app::{Forseti, Message},
    ui::{style, text_input_field},
};

pub fn view(app: &Forseti) -> Element<'_, Message> {
    let tab = app.active_tab();
    let mut content = column![
        style::section_title("Notifications"),
        text("Attention notifications deliver alerts when a human gate, tool approval, plan review, or diff review needs you. They are not an in-app inbox.")
            .size(style::TEXT_SECONDARY)
            .color(style::TEXT_MUTED)
            .width(Length::Fill),
        checkbox(tab.notifications_system)
            .label("System notifications (macOS)")
            .on_toggle(Message::NotificationsSystem),
        checkbox(tab.notifications_webhook_enabled)
            .label("JSON webhook notifications")
            .on_toggle(Message::NotificationsWebhook),
    ]
    .spacing(style::SPACE_MD)
    .width(Length::Fill);

    if tab.notifications_webhook_enabled {
        content = content
            .push(text_input_field(
                "Webhook URL",
                &tab.notifications_webhook_url,
                Message::NotificationsWebhookUrl,
            ))
            .push(text_input_field(
                "Bearer token environment variable (optional)",
                &tab.notifications_webhook_token_env,
                Message::NotificationsWebhookTokenEnv,
            ));
    }
    content.into()
}
