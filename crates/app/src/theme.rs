//! Tugboat's look: the bundled fonts and the icons it embeds.

use std::borrow::Cow;

use gpui_kit::assets::{Assets, icon_assets};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, AssetSource, Hsla, Result, SharedString, Window, WindowAppearance, rgb};

/// The interface font, as the font files name their family.
pub const UI_FONT: &str = "Inter";
/// The font for ids, ports and figures. gpui-cn registers it too, for the
/// terminal, under the same family name.
pub const MONO_FONT: &str = gpui_cn::theme::fonts::JETBRAINS_MONO;

/// The fonts Tugboat embeds, one file per weight: (file, family, weight).
///
/// Static faces, not variable fonts: on Linux, GPUI draws a variable font at
/// its default weight whatever weight is asked for (gpui-fast-wgpu 0.1.12
/// never sets the font's weight axis), so bold text would draw regular. With
/// a file per weight, GPUI picks the file whose weight is closest. Both are
/// SIL OFL; the licences are next to the files.
const FONTS: [(&[u8], &str, u16); 8] = [
    (
        include_bytes!("../assets/fonts/inter/Inter-Regular.ttf"),
        UI_FONT,
        400,
    ),
    (
        include_bytes!("../assets/fonts/inter/Inter-Medium.ttf"),
        UI_FONT,
        500,
    ),
    (
        include_bytes!("../assets/fonts/inter/Inter-SemiBold.ttf"),
        UI_FONT,
        600,
    ),
    (
        include_bytes!("../assets/fonts/inter/Inter-Bold.ttf"),
        UI_FONT,
        700,
    ),
    (
        include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Regular.ttf"),
        MONO_FONT,
        400,
    ),
    (
        include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Medium.ttf"),
        MONO_FONT,
        500,
    ),
    (
        include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-SemiBold.ttf"),
        MONO_FONT,
        600,
    ),
    (
        include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Bold.ttf"),
        MONO_FONT,
        700,
    ),
];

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
    /// Behind selected text.
    pub selection: Hsla,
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
        // A muted blue, distinct from the amber of matches.
        selection: hsla(0x3e, 0x5f, 0x8a),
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
        Minimize2,
        Package,
        CloudDownload,
        Copy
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

/// Register Inter and JetBrains Mono and make them the theme's fonts. Call
/// after `gpui_cn::init`.
pub fn init(cx: &mut App) {
    let fonts = FONTS
        .iter()
        .map(|(file, _, _)| Cow::Borrowed(*file))
        .collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        // Not fatal: the theme falls back to the platform font.
        eprintln!("tugboat: could not register the fonts: {error}");
        return;
    }
    // gpui-component's theme names the fonts every widget and the window's
    // root draw text with.
    Theme::update(cx, |theme| {
        theme.font_family = UI_FONT.into();
        theme.mono_font_family = MONO_FONT.into();
    });
}

/// The environment variable that picks light or dark until Tugboat has a
/// settings page: `light` or `dark`; anything else follows the desktop.
pub const THEME_ENV: &str = "TUGBOAT_THEME";

/// Which colours the interface uses. The logs and the terminal stay dark in
/// either, like a console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    /// Light or dark as the desktop prefers (the XDG portal's
    /// `color-scheme` on Linux), changing when it does.
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn from_env() -> Self {
        Self::parse(std::env::var(THEME_ENV).ok().as_deref())
    }

    fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("light") => Self::Light,
            Some(value) if value.eq_ignore_ascii_case("dark") => Self::Dark,
            _ => Self::System,
        }
    }

    /// The mode for a window whose desktop appearance is `desktop`.
    fn mode(self, desktop: WindowAppearance) -> ThemeMode {
        match self {
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
            Self::System => match desktop {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
                WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
            },
        }
    }
}

/// Use the light or dark theme, as `appearance` and the window's desktop
/// appearance say, and keep following the desktop while the window is open.
/// The theme is global, so this one window's observer is enough: every
/// window is redrawn when it changes.
pub fn follow_appearance(appearance: Appearance, window: &mut Window, cx: &mut App) {
    set_mode(appearance.mode(window.appearance()), cx);
    if appearance == Appearance::System {
        window
            .observe_window_appearance(move |window, cx| {
                set_mode(appearance.mode(window.appearance()), cx);
            })
            .detach();
    }
}

fn set_mode(mode: ThemeMode, cx: &mut App) {
    if Theme::global(cx).mode == mode {
        return;
    }
    // Changing mode loads that mode's registered theme over every field,
    // fonts included: keep the fonts `init` named.
    let fonts = {
        let theme = Theme::global(cx);
        (theme.font_family.clone(), theme.mono_font_family.clone())
    };
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        (theme.font_family, theme.mono_font_family) = fonts;
    });
}

#[cfg(test)]
mod tests {
    /// A font file's family, as font matching reads it (the typographic
    /// family, name 16, else the family, name 1), and its weight (OS/2).
    fn family_and_weight(file: &[u8]) -> Option<(String, u16)> {
        let u16_at = |at: usize| Some(u16::from_be_bytes(file.get(at..at + 2)?.try_into().ok()?));
        let u32_at = |at: usize| Some(u32::from_be_bytes(file.get(at..at + 4)?.try_into().ok()?));
        let table = |tag: &[u8; 4]| {
            (0..usize::from(u16_at(4)?)).find_map(|ix| {
                let record = 12 + 16 * ix;
                (file.get(record..record + 4)? == tag).then(|| u32_at(record + 8))?
            })
        };
        let names = table(b"name")? as usize;
        let strings = names + usize::from(u16_at(names + 4)?);
        let mut family = (None, None);
        for ix in 0..usize::from(u16_at(names + 2)?) {
            let record = names + 6 + 12 * ix;
            // Windows platform, US English.
            if u16_at(record)? != 3 || u16_at(record + 4)? != 0x409 {
                continue;
            }
            let (id, len, at) = (
                u16_at(record + 6)?,
                u16_at(record + 8)?,
                u16_at(record + 10)?,
            );
            let start = strings + usize::from(at);
            let units: Vec<u16> = file
                .get(start..start + usize::from(len))?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect();
            let text = String::from_utf16(&units).ok()?;
            match id {
                1 => family.0 = Some(text),
                16 => family.1 = Some(text),
                _ => {}
            }
        }
        let weight = u16_at(table(b"OS/2")? as usize + 4)?;
        Some((family.1.or(family.0)?, weight))
    }

    #[test]
    fn each_font_file_is_the_family_and_weight_it_is_listed_as() {
        for (file, family, weight) in super::FONTS {
            assert_eq!(
                family_and_weight(file),
                Some((family.to_owned(), weight)),
                "a font file is not {family} at weight {weight}"
            );
        }
    }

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
            IconName::ExternalLink,
            IconName::Copy,
            IconName::LoaderCircle,
            IconName::Pause,
            IconName::Play,
            IconName::RotateCw,
            IconName::Square,
            IconName::Trash,
            IconName::Container,
            IconName::HardDrive,
            IconName::Inbox,
            IconName::Package,
            IconName::CloudDownload,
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

    #[test]
    fn picks_the_appearance_from_the_environment() {
        use gpui_kit::WindowAppearance;
        use gpui_kit::component::ThemeMode;

        use super::Appearance;

        assert_eq!(Appearance::parse(Some(" Dark ")), Appearance::Dark);
        assert_eq!(Appearance::parse(Some("light")), Appearance::Light);
        assert_eq!(Appearance::parse(Some("blue")), Appearance::System);
        assert_eq!(Appearance::parse(None), Appearance::System);
        assert_eq!(
            Appearance::System.mode(WindowAppearance::VibrantDark),
            ThemeMode::Dark
        );
        assert_eq!(
            Appearance::Light.mode(WindowAppearance::Dark),
            ThemeMode::Light
        );
    }
}
