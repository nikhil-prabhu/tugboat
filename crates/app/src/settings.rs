//! Tugboat's settings, kept in `settings.toml` in its config folder
//! (`$XDG_CONFIG_HOME/tugboat`, else `~/.config/tugboat`).
//!
//! The settings are a GPUI global. Views read them with
//! `cx.global::<SettingsStore>()` and redraw on a change with
//! `cx.observe_global::<SettingsStore>`; [`update`] changes them and saves
//! the file in the background.

use std::path::{Path, PathBuf};

use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};

/// The light or dark choice for the interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeSetting {
    /// Follow the desktop.
    #[default]
    System,
    Light,
    Dark,
}

/// Who draws the title bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TitleBarSetting {
    /// The compositor's own title bar.
    #[default]
    Native,
    /// Tugboat's black banner, with its own window buttons.
    Custom,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct AppearanceSettings {
    pub theme: ThemeSetting,
    /// Read when the window opens, so a change applies at the next start.
    pub title_bar: TitleBarSetting,
}

/// The theme gpui-cn draws with when no file is named: Ghostty's defaults.
pub const DEFAULT_TERMINAL_THEME: &str = "Ghostty Default";
/// In points, as Ghostty measures font sizes. 10 pt is the 13 px the
/// terminal used before it had a setting.
pub const DEFAULT_FONT_SIZE: f32 = 10.;
pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 6.0..=36.0;

/// The terminals' and the Logs tab's look.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct TerminalSettings {
    /// A Ghostty theme, by name: a file in a Ghostty themes folder.
    pub theme: String,
    /// In points. `12` reads as well as `12.0`.
    #[serde(deserialize_with = "number")]
    pub font_size: f32,
    /// Take the theme, colours and font from the user's Ghostty config,
    /// where it sets them.
    pub use_ghostty_config: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            theme: DEFAULT_TERMINAL_THEME.to_owned(),
            font_size: DEFAULT_FONT_SIZE,
            use_ghostty_config: false,
        }
    }
}

/// A float, or an integer such as `12`, which TOML keeps apart.
fn number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number {
        Float(f64),
        Integer(i64),
    }
    Ok(match Number::deserialize(deserializer)? {
        Number::Float(value) => value as f32,
        Number::Integer(value) => value as f32,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Settings {
    pub appearance: AppearanceSettings,
    pub terminal: TerminalSettings,
}

impl Settings {
    /// Read settings from TOML. Missing keys take their defaults.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut settings: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        let size = settings.terminal.font_size;
        settings.terminal.font_size = if size.is_finite() {
            size.clamp(*FONT_SIZES.start(), *FONT_SIZES.end())
        } else {
            DEFAULT_FONT_SIZE
        };
        Ok(settings)
    }

    pub fn to_toml(&self) -> Result<String, String> {
        toml::to_string_pretty(self).map_err(|error| error.to_string())
    }
}

/// The settings, where they are saved, and whether the file could be read.
pub struct SettingsStore {
    pub settings: Settings,
    /// `None` when there is no home folder to keep them in.
    pub path: Option<PathBuf>,
    /// Why the file could not be read; the defaults are in use meanwhile.
    pub load_error: Option<String>,
}

impl Global for SettingsStore {}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
pub fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

pub fn settings_path() -> Option<PathBuf> {
    config_home().map(|config| config.join("tugboat").join("settings.toml"))
}

impl SettingsStore {
    /// Read the settings file at startup. A missing file means defaults; a
    /// file that cannot be read or parsed also means defaults, with the
    /// reason kept to show on the settings page.
    pub fn load() -> Self {
        let path = settings_path();
        let (settings, load_error) = match path.as_deref().map(read) {
            None | Some(Ok(None)) => (Settings::default(), None),
            Some(Ok(Some(settings))) => (settings, None),
            Some(Err(error)) => (Settings::default(), Some(error)),
        };
        Self {
            settings,
            path,
            load_error,
        }
    }
}

/// The settings in `path`, `None` when there is no such file.
fn read(path: &Path) -> Result<Option<Settings>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Settings::parse(&text).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// Change the settings, then save them in the background. Views that
/// observe the global redraw.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let mut settings = cx.global::<SettingsStore>().settings.clone();
    change(&mut settings);
    if settings == cx.global::<SettingsStore>().settings {
        return;
    }
    // `global_mut` tells the observers.
    let store = cx.global_mut::<SettingsStore>();
    store.settings = settings.clone();
    // Saving replaces a file that could not be read.
    store.load_error = None;
    let Some(path) = store.path.clone() else {
        return;
    };
    cx.background_executor()
        .spawn(async move {
            if let Err(error) = save(&settings, &path) {
                eprintln!("tugboat: could not save {}: {error}", path.display());
            }
        })
        .detach();
}

/// Write to a temporary file beside it, then rename, so a crash midway
/// does not leave half a file.
fn save(settings: &Settings, path: &Path) -> Result<(), String> {
    let text = settings.to_toml()?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    let temporary = path.with_extension("toml.tmp");
    std::fs::write(&temporary, text).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, path).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_keys_take_their_defaults() {
        assert_eq!(Settings::parse(""), Ok(Settings::default()));
        let settings = Settings::parse("[terminal]\nuse-ghostty-config = true\n").unwrap();
        assert!(settings.terminal.use_ghostty_config);
        assert_eq!(settings.terminal.theme, DEFAULT_TERMINAL_THEME);
        assert_eq!(settings.appearance.theme, ThemeSetting::System);
    }

    #[test]
    fn round_trips_and_rejects_nonsense() {
        let mut settings = Settings::default();
        settings.appearance.theme = ThemeSetting::Dark;
        settings.appearance.title_bar = TitleBarSetting::Custom;
        settings.terminal.theme = "Catppuccin Mocha".to_owned();
        let text = settings.to_toml().unwrap();
        assert!(text.contains("theme = \"dark\""));
        assert!(text.contains("title-bar = \"custom\""));
        assert_eq!(Settings::parse(&text), Ok(settings));

        assert!(Settings::parse("[appearance]\ntheme = \"blue\"\n").is_err());
        assert!(Settings::parse("not toml").is_err());
    }

    #[test]
    fn keeps_font_sizes_in_range() {
        let tiny = Settings::parse("[terminal]\nfont-size = 1.0\n").unwrap();
        assert_eq!(tiny.terminal.font_size, 6.);
        let huge = Settings::parse("[terminal]\nfont-size = 99\n").unwrap();
        assert_eq!(huge.terminal.font_size, 36.);
    }

    #[test]
    fn saves_and_reads_back() {
        let folder = std::env::temp_dir().join(format!("tugboat-settings-{}", std::process::id()));
        let path = folder.join("nested").join("settings.toml");
        let mut settings = Settings::default();
        settings.terminal.font_size = 12.5;
        save(&settings, &path).unwrap();
        assert_eq!(read(&path), Ok(Some(settings)));
        assert_eq!(read(&folder.join("absent.toml")), Ok(None));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
