//! How the terminals and the Logs tab look: their colours and font, from
//! the terminal settings and, when asked, the user's Ghostty config.
//!
//! Themes are Ghostty theme files, found where Ghostty keeps them: the
//! user's `~/.config/ghostty/themes` first, then the themes Ghostty
//! installs. Tugboat ships none of its own: each theme is its author's, under
//! its author's licence. "Ghostty Default" is gpui-cn's built-in colours,
//! always there.
//!
//! The result is the [`TerminalLook`] global. Reading it takes file reads,
//! so [`refresh`] works it out in the background.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui_cn::terminal::frame::Rgb;
use gpui_cn::terminal::{TerminalAppearance, TerminalColors};
use gpui_kit::component::Theme;
use gpui_kit::{App, Global, Hsla, px, rgb};

use crate::settings::{SettingsStore, TerminalSettings, config_home};

/// The Logs tab's colours, taken from the terminal theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConsoleColors {
    pub background: Hsla,
    pub foreground: Hsla,
    /// For timestamps and other secondary text.
    pub muted: Hsla,
    /// Behind search matches: the theme's yellow.
    pub highlight: Hsla,
    /// The mark beside stderr lines: the theme's red.
    pub error: Hsla,
    /// Behind selected text.
    pub selection: Hsla,
    /// Selected text.
    pub selection_text: Hsla,
}

fn hsla(color: Rgb) -> Hsla {
    rgb(u32::from(color.0) << 16 | u32::from(color.1) << 8 | u32::from(color.2)).into()
}

impl ConsoleColors {
    pub fn from_terminal(colors: &TerminalColors) -> Self {
        let foreground = hsla(colors.foreground());
        let background = hsla(colors.background());
        let palette = colors.palette();
        // As Ghostty draws a selection: a missing background is the
        // foreground, and missing text is the background. With neither,
        // Ghostty inverts the colours; the logs keep their text colour on
        // the theme's blue instead, which also keeps search marks readable.
        let (selection, selection_text) = match (
            colors.selection_background().map(hsla),
            colors.selection_foreground().map(hsla),
        ) {
            (Some(back), text) => (back, text.unwrap_or(background)),
            (None, Some(text)) => (foreground, text),
            (None, None) => (hsla(palette[4]).opacity(0.45), foreground),
        };
        Self {
            background,
            foreground,
            muted: foreground.opacity(0.55),
            highlight: hsla(palette[3]).opacity(0.45),
            error: hsla(palette[1]),
            selection,
            selection_text,
        }
    }
}

/// What the user's Ghostty config set, as far as Tugboat uses it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GhosttyConfig {
    /// The files read, in order: the config, then the ones it includes.
    pub files: Vec<PathBuf>,
    /// Every file's text, in order, for the colour keys.
    pub text: String,
    /// The `theme` value as written, such as `Nord` or
    /// `light:Nord Light,dark:Nord`.
    pub theme: Option<String>,
    pub font_families: Vec<String>,
    /// In points.
    pub font_size: Option<f32>,
    /// Whether it sets colours itself, beside or instead of a theme.
    pub sets_colors: bool,
    /// Files that could not be read, and why.
    pub problems: Vec<String>,
}

impl GhosttyConfig {
    /// The theme to use in light or dark mode.
    pub fn theme_for(&self, dark: bool) -> Option<String> {
        self.theme
            .as_deref()
            .and_then(|value| theme_for_mode(value, dark))
    }
}

/// From a `theme` value, the name for this mode: `light:A,dark:B` names
/// one for each, anything else one for both.
fn theme_for_mode(value: &str, dark: bool) -> Option<String> {
    let value = value.trim();
    if !value.contains("light:") && !value.contains("dark:") {
        return (!value.is_empty()).then(|| value.to_owned());
    }
    let wanted = if dark { "dark:" } else { "light:" };
    value
        .split(',')
        .find_map(|part| part.trim().strip_prefix(wanted))
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

const COLOR_KEYS: [&str; 6] = [
    "palette",
    "background",
    "foreground",
    "cursor-color",
    "selection-background",
    "selection-foreground",
];

/// A `key = value` line of a Ghostty config, the value unquoted.
fn config_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    let value = value.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value);
    Some((key.trim(), value))
}

/// Read the Ghostty config in `ghostty_folder` as Ghostty 1.4 does (checked
/// with `ghostty +show-config`): `config`, the older name, then
/// `config.ghostty`, then the files they include with `config-file`, in the
/// order named, after both. Later values win. Ghostty reads no system-wide
/// config (`$XDG_CONFIG_DIRS`).
pub fn read_ghostty_config(ghostty_folder: &Path) -> GhosttyConfig {
    let mut config = GhosttyConfig::default();
    let mut pending: Vec<(PathBuf, bool)> = ["config", "config.ghostty"]
        .into_iter()
        .map(|name| (ghostty_folder.join(name), true))
        .collect();
    let mut seen = HashSet::new();
    // Plenty for real configs, and an end to a loop of includes.
    while !pending.is_empty() && seen.len() < 32 {
        let (path, optional) = pending.remove(0);
        if !seen.insert(path.clone()) {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && optional => continue,
            Err(error) => {
                config.problems.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        let folder = path.parent().unwrap_or(ghostty_folder).to_owned();
        let mut includes = Vec::new();
        for (key, value) in text.lines().filter_map(config_line) {
            match key {
                "theme" => config.theme = (!value.is_empty()).then(|| value.to_owned()),
                // An empty value clears the list, as in Ghostty.
                "font-family" if value.is_empty() => config.font_families.clear(),
                "font-family" => config.font_families.push(value.to_owned()),
                "font-size" => {
                    config.font_size = value.parse().ok().filter(|size: &f32| *size > 0.)
                }
                "config-file" if !value.is_empty() => {
                    let (optional, file) = match value.strip_prefix('?') {
                        Some(file) => (true, file),
                        None => (false, value),
                    };
                    includes.push((resolve_path(file, &folder), optional));
                }
                key if COLOR_KEYS.contains(&key) => config.sets_colors = true,
                _ => {}
            }
        }
        config.text.push_str(&text);
        config.text.push('\n');
        config.files.push(path);
        // Included files load after every file already queued.
        pending.extend(includes);
    }
    config
}

/// A path from a config: `~/` is the home folder, and a relative path is
/// relative to the config's folder.
fn resolve_path(path: &str, folder: &Path) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        folder.join(path)
    }
}

/// Where theme files are looked for, first match first: the user's own,
/// then those Ghostty installs.
pub fn theme_folders() -> Vec<PathBuf> {
    let mut folders = Vec::new();
    if let Some(folder) = imported_themes_folder() {
        folders.push(folder);
    }
    if let Some(config) = config_home() {
        folders.push(config.join("ghostty").join("themes"));
    }
    if let Some(resources) = std::env::var_os("GHOSTTY_RESOURCES_DIR") {
        folders.push(PathBuf::from(resources).join("themes"));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    folders.extend(
        data_dirs
            .split(':')
            .filter(|dir| !dir.is_empty())
            .map(|dir| PathBuf::from(dir).join("ghostty").join("themes")),
    );
    folders
}

/// gpui-cn's built-in colours, Ghostty's defaults: no file.
pub const BUILT_IN_THEME: &str = "Ghostty Default";

/// Themes shipped in the binary, so there is a choice without Ghostty.
/// `assets/terminal-themes/LICENSES.md` has their sources and notices.
/// A theme file of the same name in a theme folder wins over these.
const BUNDLED: [(&str, &str); 16] = {
    macro_rules! theme {
        ($name:literal) => {
            (
                $name,
                include_str!(concat!("../assets/terminal-themes/", $name)),
            )
        };
    }
    [
        theme!("Tugboat Dark"),
        theme!("Tugboat Light"),
        theme!("Atom One Dark"),
        theme!("Atom One Light"),
        theme!("Catppuccin Frappe"),
        theme!("Catppuccin Latte"),
        theme!("Catppuccin Macchiato"),
        theme!("Catppuccin Mocha"),
        theme!("Everforest Dark Hard"),
        theme!("Everforest Light Med"),
        theme!("GitHub Dark"),
        theme!("GitHub Light Default"),
        theme!("Kanagawa Wave"),
        theme!("Rose Pine"),
        theme!("Rose Pine Dawn"),
        theme!("Rose Pine Moon"),
    ]
};

/// Listed first, in this order; the rest follow A to Z.
const PINNED: [&str; 3] = ["Tugboat Dark", "Tugboat Light", BUILT_IN_THEME];

/// Where "Add theme…" copies theme files: `~/.config/tugboat/themes`.
pub fn imported_themes_folder() -> Option<PathBuf> {
    config_home().map(|config| config.join("tugboat").join("themes"))
}

/// Every theme's name, once each: the pinned ones, then A to Z.
pub fn list_themes(folders: &[PathBuf]) -> Vec<String> {
    let mut names: Vec<String> = folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .chain(BUNDLED.iter().map(|(name, _)| (*name).to_owned()))
        .filter(|name| !PINNED.contains(&name.as_str()))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    PINNED
        .iter()
        .map(|name| (*name).to_owned())
        .chain(names)
        .collect()
}

/// A theme file's text by name, or by absolute path as Ghostty allows:
/// from the theme folders first, then the bundled themes. `Ok(None)` for
/// the built-in theme, which is no file.
fn theme_text(name: &str, folders: &[PathBuf]) -> Result<Option<String>, String> {
    if name == BUILT_IN_THEME {
        return Ok(None);
    }
    let path = Path::new(name);
    let file = if path.is_absolute() {
        Some(path.to_owned())
    } else if name.contains('/') || name.starts_with('.') {
        return Err(format!("Theme “{name}” not found."));
    } else {
        folders
            .iter()
            .map(|folder| folder.join(name))
            .find(|file| file.is_file())
    };
    match file {
        Some(file) => std::fs::read_to_string(&file)
            .map(Some)
            .map_err(|error| format!("Couldn't read theme “{name}”: {error}")),
        None => BUNDLED
            .iter()
            .find(|(bundled, _)| *bundled == name)
            .map(|(_, text)| Some((*text).to_owned()))
            .ok_or_else(|| format!("Theme “{name}” not found.")),
    }
}

/// Whether `text` is a Ghostty theme: it parses, and sets a colour.
fn is_theme(text: &str) -> bool {
    let sets_a_color = text
        .lines()
        .filter_map(config_line)
        .any(|(key, _)| COLOR_KEYS.contains(&key));
    sets_a_color && TerminalColors::from_ghostty_theme(text).is_ok()
}

/// Copy theme files into `folder`, each under its own file name, replacing
/// one of the same name. Returns the names added and the files refused.
pub fn import_themes(files: &[PathBuf], folder: &Path) -> (Vec<String>, Vec<String>) {
    let mut added = Vec::new();
    let mut refused = Vec::new();
    for file in files {
        let shown = file.file_name().map_or_else(
            || file.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.starts_with('.') && !PINNED.contains(name));
        let text = std::fs::read_to_string(file)
            .ok()
            .filter(|text| is_theme(text));
        let (Some(name), Some(text)) = (name, text) else {
            refused.push(shown);
            continue;
        };
        let written =
            std::fs::create_dir_all(folder).and_then(|()| std::fs::write(folder.join(name), text));
        match written {
            Ok(()) => added.push(name.to_owned()),
            Err(_) => refused.push(shown),
        }
    }
    (added, refused)
}

/// The terminals' look, and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalLook {
    pub colors: TerminalColors,
    pub appearance: TerminalAppearance,
    pub console: ConsoleColors,
    /// The theme in use.
    pub theme: String,
    /// The Ghostty config, when it is in use.
    pub ghostty: Option<GhosttyConfig>,
    /// What went wrong, if anything; the rest still applies.
    pub warnings: Vec<String>,
}

impl Global for TerminalLook {}

/// Points, as Ghostty sizes fonts, to GPUI's pixels at 96 dpi.
fn points_to_pixels(points: f32) -> f32 {
    points * 96. / 72.
}

impl TerminalLook {
    /// Work the look out from the settings, reading theme and config files.
    /// `dark` picks the side of a Ghostty `light:…,dark:…` theme.
    pub fn resolve(
        settings: &TerminalSettings,
        dark: bool,
        folders: &[PathBuf],
        ghostty_folder: Option<&Path>,
    ) -> Self {
        let mut warnings = Vec::new();
        let ghostty = settings
            .use_ghostty_config
            .then(|| ghostty_folder.map(read_ghostty_config).unwrap_or_default());
        if let Some(config) = &ghostty {
            if config.files.is_empty() && config.problems.is_empty() {
                warnings.push("No Ghostty config found.".to_owned());
            }
            warnings.extend(config.problems.iter().cloned());
        }

        let theme = ghostty
            .as_ref()
            .and_then(|config| config.theme_for(dark))
            .unwrap_or_else(|| settings.theme.clone());
        let mut text = match theme_text(&theme, folders) {
            Ok(text) => text.unwrap_or_default(),
            Err(warning) => {
                warnings.push(warning);
                String::new()
            }
        };
        // The config's own colours go over its theme's, as in Ghostty.
        if let Some(config) = &ghostty {
            text.push('\n');
            text.push_str(&config.text);
        }
        let colors = TerminalColors::from_ghostty_theme(&text).unwrap_or_else(|error| {
            warnings.push(format!("Some colours couldn't be read: {error}"));
            TerminalColors::default()
        });

        let size = ghostty
            .as_ref()
            .and_then(|config| config.font_size)
            .unwrap_or(settings.font_size);
        let mut appearance =
            TerminalAppearance::default().with_font_size(px(points_to_pixels(size)));
        if let Some((family, fallbacks)) = ghostty
            .as_ref()
            .and_then(|config| config.font_families.split_first())
        {
            appearance = appearance
                .with_font_family(family.clone())
                .with_font_fallbacks(fallbacks.to_vec());
        }

        Self {
            console: ConsoleColors::from_terminal(&colors),
            colors,
            appearance,
            theme,
            ghostty,
            warnings,
        }
    }

    /// The look for the current settings, read now: for startup, before
    /// the first window opens.
    pub fn load(cx: &App) -> Self {
        let settings = cx.global::<SettingsStore>().settings.terminal.clone();
        let dark = Theme::global(cx).is_dark();
        Self::resolve(
            &settings,
            dark,
            &theme_folders(),
            ghostty_folder().as_deref(),
        )
    }
}

pub fn ghostty_folder() -> Option<PathBuf> {
    config_home().map(|config| config.join("ghostty"))
}

/// Counts requests, so an older result arriving late is dropped.
#[derive(Default)]
struct Requests(u64);

impl Global for Requests {}

/// Work the look out again in the background, after the settings, the
/// app's light or dark mode, or the Ghostty config changed. Observers of
/// [`TerminalLook`] hear only when it differs.
pub fn refresh(cx: &mut App) {
    let settings = cx.global::<SettingsStore>().settings.terminal.clone();
    let dark = Theme::global(cx).is_dark();
    let request = {
        let requests = cx.default_global::<Requests>();
        requests.0 += 1;
        requests.0
    };
    let work = cx.background_executor().spawn(async move {
        TerminalLook::resolve(
            &settings,
            dark,
            &theme_folders(),
            ghostty_folder().as_deref(),
        )
    });
    cx.spawn(async move |cx| {
        let look = work.await;
        cx.update(|cx| {
            let latest = cx.global::<Requests>().0 == request;
            if latest && *cx.global::<TerminalLook>() != look {
                cx.set_global(look);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("tugboat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn picks_a_theme_for_the_mode() {
        assert_eq!(theme_for_mode("Nord", true).as_deref(), Some("Nord"));
        let pair = "light:Catppuccin Latte, dark:Catppuccin Mocha";
        assert_eq!(
            theme_for_mode(pair, false).as_deref(),
            Some("Catppuccin Latte")
        );
        assert_eq!(
            theme_for_mode(pair, true).as_deref(),
            Some("Catppuccin Mocha")
        );
        assert_eq!(theme_for_mode("dark:Nord", false), None);
    }

    #[test]
    fn reads_a_config_and_its_includes_in_order() {
        let ghostty = folder("ghostty");
        std::fs::write(
            ghostty.join("config"),
            "# mine\ntheme = \"Nord\"\nfont-family = Iosevka\nconfig-file = extra\n\
             config-file = ?missing\nfont-size = 11\n",
        )
        .unwrap();
        std::fs::write(
            ghostty.join("extra"),
            "font-family =\nfont-family = Fira Code\nbackground = #101010\n",
        )
        .unwrap();
        let config = read_ghostty_config(&ghostty);
        assert_eq!(config.files.len(), 2);
        assert_eq!(config.theme.as_deref(), Some("Nord"));
        assert_eq!(config.font_families, ["Fira Code"]);
        assert_eq!(config.font_size, Some(11.));
        assert!(config.sets_colors);
        assert!(config.problems.is_empty());
        let _ = std::fs::remove_dir_all(&ghostty);
    }

    #[test]
    fn includes_load_after_both_main_files() {
        // As Ghostty 1.4 reads it: 20, from `config`'s include, wins over
        // `config.ghostty`, and `config.ghostty` over `config`.
        let ghostty = folder("ghostty-order");
        std::fs::write(
            ghostty.join("config"),
            "font-size = 11\nconfig-file = inc\n",
        )
        .unwrap();
        std::fs::write(ghostty.join("inc"), "font-size = 20\n").unwrap();
        std::fs::write(ghostty.join("config.ghostty"), "font-size = 13\n").unwrap();
        let config = read_ghostty_config(&ghostty);
        assert_eq!(config.font_size, Some(20.));
        let names: Vec<_> = config.files.iter().filter_map(|f| f.file_name()).collect();
        assert_eq!(names, ["config", "config.ghostty", "inc"]);

        std::fs::remove_file(ghostty.join("inc")).unwrap();
        std::fs::write(ghostty.join("config"), "font-size = 11\n").unwrap();
        assert_eq!(read_ghostty_config(&ghostty).font_size, Some(13.));
        let _ = std::fs::remove_dir_all(&ghostty);
    }

    #[test]
    fn a_missing_include_is_a_problem_unless_optional() {
        let ghostty = folder("ghostty-missing");
        std::fs::write(ghostty.join("config"), "config-file = nowhere\n").unwrap();
        let config = read_ghostty_config(&ghostty);
        assert_eq!(config.problems.len(), 1);
        let _ = std::fs::remove_dir_all(&ghostty);
    }

    #[test]
    fn resolves_themes_and_ghostty_overrides() {
        let themes = folder("themes");
        std::fs::write(
            themes.join("Mine"),
            "background = #112233\npalette = 3=#ffcc00\n",
        )
        .unwrap();
        let folders = vec![themes.clone()];
        let names = list_themes(&folders);
        assert_eq!(names[..3], PINNED);
        assert!(names.contains(&"Mine".to_owned()));
        assert!(names.contains(&"Catppuccin Mocha".to_owned()));

        let mut settings = TerminalSettings {
            theme: "Mine".to_owned(),
            ..TerminalSettings::default()
        };
        let look = TerminalLook::resolve(&settings, true, &folders, None);
        assert_eq!(look.colors.background(), Rgb(0x11, 0x22, 0x33));
        assert!(look.warnings.is_empty());
        assert_eq!(look.appearance.font_size(), Some(px(points_to_pixels(10.))));

        settings.theme = "Gone".to_owned();
        let look = TerminalLook::resolve(&settings, true, &folders, None);
        assert_eq!(look.colors, TerminalColors::default());
        assert_eq!(look.warnings.len(), 1);

        // The Ghostty config's theme and colours win over the setting.
        let ghostty = folder("ghostty-look");
        std::fs::write(
            ghostty.join("config"),
            "theme = dark:Mine\nforeground = #eeeeee\nfont-size = 12\n",
        )
        .unwrap();
        settings.use_ghostty_config = true;
        let look = TerminalLook::resolve(&settings, true, &folders, Some(&ghostty));
        assert_eq!(look.theme, "Mine");
        assert_eq!(look.colors.background(), Rgb(0x11, 0x22, 0x33));
        assert_eq!(look.colors.foreground(), Rgb(0xee, 0xee, 0xee));
        assert_eq!(look.appearance.font_size(), Some(px(16.)));
        // In light mode it names no theme: the setting's applies.
        let look = TerminalLook::resolve(&settings, false, &folders, Some(&ghostty));
        assert_eq!(look.theme, "Gone");

        let _ = std::fs::remove_dir_all(&themes);
        let _ = std::fs::remove_dir_all(&ghostty);
    }

    #[test]
    fn selections_follow_ghostty() {
        let colors = |text: &str| {
            ConsoleColors::from_terminal(&TerminalColors::from_ghostty_theme(text).unwrap())
        };
        let both = colors("background = #000000\nselection-background = #ff0000\n");
        // Text in the background colour, over the given selection colour.
        assert_eq!(both.selection, hsla(Rgb(0xff, 0, 0)));
        assert_eq!(both.selection_text, hsla(Rgb(0, 0, 0)));
        let neither = colors("foreground = #ffffff\n");
        assert_eq!(neither.selection_text, hsla(Rgb(0xff, 0xff, 0xff)));
    }

    #[test]
    fn bundles_themes_and_lets_folders_override_them() {
        // Every bundled theme parses and names each name once.
        for (name, text) in BUNDLED {
            assert!(is_theme(text), "{name}");
        }
        let names = list_themes(&[]);
        assert_eq!(names.len(), BUNDLED.len() + 1);
        let mut unique = names.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), names.len());

        let mocha = theme_text("Catppuccin Mocha", &[]).unwrap().unwrap();
        assert!(mocha.contains("#1e1e2e"));
        let themes = folder("override");
        std::fs::write(themes.join("Catppuccin Mocha"), "background = #000000\n").unwrap();
        let mine = theme_text("Catppuccin Mocha", std::slice::from_ref(&themes));
        assert_eq!(mine, Ok(Some("background = #000000\n".to_owned())));
        let _ = std::fs::remove_dir_all(&themes);
    }

    #[test]
    fn imports_only_theme_files() {
        let from = folder("import-from");
        let to = folder("import-to").join("themes");
        std::fs::write(from.join("Mine"), "background = #101010\n").unwrap();
        std::fs::write(from.join("notes.txt"), "just some text\n").unwrap();
        std::fs::write(from.join("Tugboat Dark"), "background = #101010\n").unwrap();
        let files = ["Mine", "notes.txt", "Tugboat Dark", "absent"].map(|name| from.join(name));
        let (added, refused) = import_themes(&files, &to);
        assert_eq!(added, ["Mine"]);
        assert_eq!(refused, ["notes.txt", "Tugboat Dark", "absent"]);
        assert!(to.join("Mine").is_file());
        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(to.parent().unwrap());
    }

    #[test]
    fn refuses_theme_names_that_are_paths() {
        assert!(theme_text("../secret", &[]).is_err());
        assert_eq!(theme_text(BUILT_IN_THEME, &[]), Ok(None));
    }
}
