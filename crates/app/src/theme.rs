//! Tugboat's look: the bundled fonts and the icons it embeds.

use std::borrow::Cow;

use gpui_kit::assets::{Assets, icon_assets};
use gpui_kit::component::Theme;
use gpui_kit::{App, AssetSource, Hsla, Result, SharedString, rgb};

/// The interface font, as the font file names its family.
pub const UI_FONT: &str = "Inter Variable";
/// The font for ids, ports and figures, registered by `gpui_cn::init` with
/// its `jetbrains-mono` feature.
pub const MONO_FONT: &str = gpui_cn::theme::fonts::JETBRAINS_MONO;

/// The colours of terminal-like output, dark in either app theme: the
/// terminal's own defaults (Ghostty's palette), which the Logs tab shares.
pub struct ConsoleColors {
    pub background: Hsla,
    pub foreground: Hsla,
    /// For timestamps and other secondary text.
    pub muted: Hsla,
    /// Behind search matches.
    pub highlight: Hsla,
    /// The mark beside stderr lines.
    pub error: Hsla,
}

pub fn console_colors() -> ConsoleColors {
    let colors = gpui_cn::terminal::TerminalColors::default();
    // gpui-cn does not export its `Rgb` type, but its fields are public.
    let hsla = |r: u8, g: u8, b: u8| -> Hsla {
        rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)).into()
    };
    let (fg, bg) = (colors.foreground(), colors.background());
    let foreground = hsla(fg.0, fg.1, fg.2);
    ConsoleColors {
        background: hsla(bg.0, bg.1, bg.2),
        foreground,
        muted: foreground.opacity(0.5),
        // Amber and red that stand out on the dark background.
        highlight: hsla(0xe5, 0xc0, 0x7b).opacity(0.45),
        error: hsla(0xe0, 0x6c, 0x75),
    }
}

// The icons Tugboat uses beyond the default set that `Assets` embeds. The
// macro embeds only these SVGs, so the binary does not carry all of Lucide.
icon_assets!(
    TugboatIcons,
    [
        Ship,
        Container,
        Layers,
        Inbox,
        Unplug,
        CircleAlert,
        Trash,
        ScrollText,
        ChartLine,
        Maximize2,
        Minimize2
    ]
);

/// Tugboat's icons first, then gpui-component's defaults.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match TugboatIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = TugboatIcons.list(path)?;
        paths.extend(Assets.list(path)?);
        Ok(paths)
    }
}

/// Register Inter and make it, and JetBrains Mono, the theme's fonts. Call
/// after `gpui_cn::init`.
pub fn init(cx: &mut App) {
    let fonts = vec![
        Cow::Borrowed(damascene_fonts_inter::INTER_VARIABLE),
        Cow::Borrowed(damascene_fonts_inter::INTER_VARIABLE_ITALIC),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        // Not fatal: the theme falls back to the platform font.
        eprintln!("tugboat: could not register the Inter font: {error}");
        return;
    }
    // gpui-component's theme names the fonts every widget and the window's
    // root draw text with.
    Theme::update(cx, |theme| {
        theme.font_family = UI_FONT.into();
        theme.mono_font_family = MONO_FONT.into();
    });
}

#[cfg(test)]
mod tests {
    use gpui_kit::AssetSource as _;
    use gpui_kit::assets::IconName;

    use super::AppAssets;

    /// An icon missing from the assets renders as nothing, silently.
    #[test]
    fn every_icon_the_app_uses_loads() {
        let used = [
            IconName::ArrowDown,
            IconName::ArrowLeft,
            IconName::ArrowUp,
            IconName::ChartLine,
            IconName::ChevronDown,
            IconName::ChevronRight,
            IconName::CircleAlert,
            IconName::Close,
            IconName::Maximize2,
            IconName::Minimize2,
            IconName::PanelBottom,
            IconName::PanelRight,
            IconName::Plus,
            IconName::Eye,
            IconName::EyeOff,
            IconName::Info,
            IconName::ScrollText,
            IconName::SquareTerminal,
            IconName::EllipsisVertical,
            IconName::LoaderCircle,
            IconName::Pause,
            IconName::Play,
            IconName::RotateCw,
            IconName::Square,
            IconName::Trash,
            IconName::Container,
            IconName::HardDrive,
            IconName::Inbox,
            IconName::Layers,
            IconName::Network,
            IconName::Search,
            IconName::Ship,
            IconName::Unplug,
            IconName::WindowClose,
            IconName::WindowMaximize,
            IconName::WindowMinimize,
            IconName::WindowRestore,
        ];
        for icon in used {
            let path = icon.path();
            let loaded = AppAssets.load(&path).ok().flatten();
            assert!(loaded.is_some(), "icon {path} is not embedded");
        }
    }
}
