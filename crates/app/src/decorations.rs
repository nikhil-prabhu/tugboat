//! Who draws the window's title bar.
//!
//! On Wayland a client cannot place the compositor's own buttons inside its
//! own title bar. So Tugboat either lets the compositor draw the whole title
//! bar (native: the real buttons, window menu and snapping) or draws its own
//! black title bar with its own buttons (custom).

use gpui_kit::{TitlebarOptions, WindowBackgroundAppearance, WindowDecorations, WindowOptions};

use crate::settings::TitleBarSetting;

/// The environment variable that overrides the Title bar setting: `custom`
/// for Tugboat's own, `native` for the compositor's. Handy for testing.
pub const TITLEBAR_ENV: &str = "TUGBOAT_TITLEBAR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleBarStyle {
    /// The compositor draws the title bar; Tugboat's banner sits below it.
    Native,
    /// Tugboat's black banner is the title bar, buttons included.
    Custom,
}

impl TitleBarStyle {
    /// `TUGBOAT_TITLEBAR` if it is set to something it understands, else
    /// the setting.
    pub fn choose(setting: TitleBarSetting) -> Self {
        Self::parse(std::env::var(TITLEBAR_ENV).ok().as_deref()).unwrap_or(match setting {
            TitleBarSetting::Native => Self::Native,
            TitleBarSetting::Custom => Self::Custom,
        })
    }

    fn parse(value: Option<&str>) -> Option<Self> {
        match value.map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("custom") => Some(Self::Custom),
            Some(value) if value.eq_ignore_ascii_case("native") => Some(Self::Native),
            _ => None,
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
    fn the_environment_overrides_only_known_values() {
        assert_eq!(TitleBarStyle::parse(None), None);
        assert_eq!(
            TitleBarStyle::parse(Some("native")),
            Some(TitleBarStyle::Native)
        );
        assert_eq!(TitleBarStyle::parse(Some("nonsense")), None);
        assert_eq!(
            TitleBarStyle::parse(Some(" Custom ")),
            Some(TitleBarStyle::Custom)
        );
    }
}
