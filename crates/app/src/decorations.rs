//! Who draws the window's title bar.
//!
//! On Wayland a client cannot place the compositor's own buttons inside its
//! own title bar. So Tugboat either lets the compositor draw the whole title
//! bar (native: the real buttons, window menu and snapping) or draws its own
//! black title bar with its own buttons (custom).

use gpui_kit::{TitlebarOptions, WindowBackgroundAppearance, WindowDecorations, WindowOptions};

/// The environment variable that picks the title bar until Tugboat has a
/// settings page: `custom` for Tugboat's own, anything else for native.
pub const TITLEBAR_ENV: &str = "TUGBOAT_TITLEBAR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleBarStyle {
    /// The compositor draws the title bar; Tugboat's banner sits below it.
    Native,
    /// Tugboat's black banner is the title bar, buttons included.
    Custom,
}

impl TitleBarStyle {
    pub fn from_env() -> Self {
        Self::parse(std::env::var(TITLEBAR_ENV).ok().as_deref())
    }

    fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("custom") => Self::Custom,
            _ => Self::Native,
        }
    }

    /// Apply this style to the window's options.
    pub fn apply(self, options: WindowOptions) -> WindowOptions {
        match self {
            Self::Native => WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Tugboat".into()),
                    ..Default::default()
                }),
                window_decorations: Some(WindowDecorations::Server),
                ..options
            },
            Self::Custom => WindowOptions {
                // Hide the system title bar and ask the compositor to let the
                // app draw the frame; gpui-component's window root then adds
                // the resize edges and a drop shadow.
                titlebar: Some(TitlebarOptions {
                    title: Some("Tugboat".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_owns_titlebar_drag: true,
                // The frame leaves a margin around the window for its shadow.
                // The window must be transparent there, or the margin shows
                // as a white border.
                window_background: WindowBackgroundAppearance::Transparent,
                ..options
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TitleBarStyle;

    #[test]
    fn native_unless_custom_is_asked_for() {
        assert_eq!(TitleBarStyle::parse(None), TitleBarStyle::Native);
        assert_eq!(TitleBarStyle::parse(Some("native")), TitleBarStyle::Native);
        assert_eq!(
            TitleBarStyle::parse(Some("nonsense")),
            TitleBarStyle::Native
        );
        assert_eq!(
            TitleBarStyle::parse(Some(" Custom ")),
            TitleBarStyle::Custom
        );
    }
}
