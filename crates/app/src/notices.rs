//! Results of actions on images, volumes and networks, shown as
//! notifications.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, Window};

/// A result to show as a notification.
pub enum Notice {
    Info { title: String, message: String },
    Error { title: String, message: String },
}

impl Notice {
    pub fn error(title: String, message: String) -> Self {
        Self::Error { title, message }
    }

    pub fn show(&self, window: &mut Window, cx: &mut App) {
        let notification = match self {
            Self::Info { title, message } => {
                Notification::success(message.clone()).title(title.clone())
            }
            Self::Error { title, message } => {
                Notification::error(message.clone()).title(title.clone())
            }
        };
        window.push_notification(notification, cx);
    }
}
