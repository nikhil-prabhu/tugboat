//! The Settings page, opened from the gear in the banner: light or dark,
//! the title bar, and the terminals' theme and font.
//!
//! gpui-component's `Settings` element draws the page: a list of sections
//! with search, and each setting with a reset button. Each field reads and
//! writes the `SettingsStore` global through closures, so the page holds
//! little state of its own: only the theme picker, which needs an entity.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::setting::{
    NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;

use crate::decorations::TITLEBAR_ENV;
use crate::settings::{
    self, DEFAULT_FONT_SIZE, DEFAULT_TERMINAL_THEME, FONT_SIZES, SettingsStore, ThemeSetting,
    TitleBarSetting,
};
use crate::terminal_look::{
    self, TerminalLook, import_themes, imported_themes_folder, list_themes, theme_folders,
};
use crate::theme::{MONO_FONT, THEME_ENV};

type ThemeList = SearchableVec<SharedString>;

pub struct SettingsPage {
    /// The terminal theme picker, with search: Ghostty installs hundreds.
    theme_picker: Entity<SelectState<ThemeList>>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current: SharedString = cx
            .global::<SettingsStore>()
            .settings
            .terminal
            .theme
            .clone()
            .into();
        // Only the current theme until the folders have been read.
        let theme_picker = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(vec![current]),
                Some(IndexPath::default()),
                window,
                cx,
            )
            .searchable(true)
        });
        let subscriptions = vec![
            cx.subscribe_in(
                &theme_picker,
                window,
                |_, _, event: &SelectEvent<ThemeList>, _, cx| {
                    if let SelectEvent::Confirm(Some(name)) = event {
                        let name = name.to_string();
                        settings::update(cx, |settings| settings.terminal.theme = name);
                    }
                },
            ),
            // A reset, or the file read again, can change the theme: keep
            // the picker in step.
            cx.observe_global_in::<SettingsStore>(window, |this, window, cx| {
                this.sync_picker(window, cx);
                cx.notify();
            }),
            cx.observe_global::<TerminalLook>(|_, cx| cx.notify()),
        ];
        let mut page = Self {
            theme_picker,
            _subscriptions: subscriptions,
        };
        page.load_themes(window, cx);
        page
    }

    /// List the theme folders in the background, then fill the picker.
    fn load_themes(&mut self, window: &Window, cx: &mut Context<Self>) {
        let listing = cx
            .background_executor()
            .spawn(async move { list_themes(&theme_folders()) });
        cx.spawn_in(window, async move |this, cx| {
            let names: Vec<SharedString> = listing.await.into_iter().map(Into::into).collect();
            let _ = this.update_in(cx, |this, window, cx| {
                this.theme_picker.update(cx, |picker, cx| {
                    picker.set_items(SearchableVec::new(names), window, cx);
                });
                this.sync_picker(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let theme: SharedString = cx
            .global::<SettingsStore>()
            .settings
            .terminal
            .theme
            .clone()
            .into();
        self.theme_picker.update(cx, |picker, cx| {
            if picker.selected_value() != Some(&theme) {
                picker.set_selected_value(&theme, window, cx);
            }
        });
    }

    fn appearance_page(&self) -> SettingPage {
        let env_note = |variable: &str| format!("Set by {variable}.");
        let theme_overridden = std::env::var_os(THEME_ENV).is_some();
        let title_bar_overridden = std::env::var_os(TITLEBAR_ENV).is_some();

        let theme = SettingItem::new(
            "App theme",
            SettingField::dropdown(
                vec![
                    ("system".into(), "System".into()),
                    ("light".into(), "Light".into()),
                    ("dark".into(), "Dark".into()),
                ],
                |cx: &App| {
                    match cx.global::<SettingsStore>().settings.appearance.theme {
                        ThemeSetting::System => "system",
                        ThemeSetting::Light => "light",
                        ThemeSetting::Dark => "dark",
                    }
                    .into()
                },
                |value: SharedString, cx: &mut App| {
                    let theme = match value.as_ref() {
                        "light" => ThemeSetting::Light,
                        "dark" => ThemeSetting::Dark,
                        _ => ThemeSetting::System,
                    };
                    settings::update(cx, |settings| settings.appearance.theme = theme);
                },
            )
            .default_value(SharedString::from("system")),
        )
        .disabled(theme_overridden);
        let theme = described(theme, theme_overridden.then(|| env_note(THEME_ENV)));

        let title_bar = SettingItem::new(
            "Title bar",
            SettingField::dropdown(
                vec![
                    ("native".into(), "Native".into()),
                    ("custom".into(), "Custom".into()),
                ],
                |cx: &App| {
                    match cx.global::<SettingsStore>().settings.appearance.title_bar {
                        TitleBarSetting::Native => "native",
                        TitleBarSetting::Custom => "custom",
                    }
                    .into()
                },
                |value: SharedString, cx: &mut App| {
                    let style = match value.as_ref() {
                        "custom" => TitleBarSetting::Custom,
                        _ => TitleBarSetting::Native,
                    };
                    settings::update(cx, |settings| settings.appearance.title_bar = style);
                },
            )
            .default_value(SharedString::from("native")),
        )
        .description(if title_bar_overridden {
            env_note(TITLEBAR_ENV)
        } else {
            "Takes effect after a restart.".to_owned()
        })
        .disabled(title_bar_overridden);

        SettingPage::new("Appearance")
            .default_open(true)
            .group(SettingGroup::new().items([theme, title_bar]))
    }

    /// Pick Ghostty theme files and copy them into Tugboat's themes folder,
    /// then use the first one added.
    fn add_themes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = imported_themes_folder() else {
            window.push_notification(
                Notification::error("Themes can't be added: no home folder."),
                cx,
            );
            return;
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(files))) = picked.await else {
                return;
            };
            let (added, refused) = cx
                .background_executor()
                .spawn(async move { import_themes(&files, &folder) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !refused.is_empty() {
                    let message = format!("Not a Ghostty theme: {}", refused.join(", "));
                    window.push_notification(Notification::error(message), cx);
                }
                if let Some(first) = added.first().cloned() {
                    this.load_themes(window, cx);
                    settings::update(cx, |settings| settings.terminal.theme = first);
                }
            });
        })
        .detach();
    }

    fn terminal_page(&self, page: WeakEntity<Self>, cx: &App) -> SettingPage {
        let look = cx.global::<TerminalLook>();
        let ghostty = look.ghostty.clone();
        let ghostty_theme = ghostty
            .as_ref()
            .is_some_and(|config| config.theme.is_some() || config.sets_colors);
        let ghostty_size = ghostty.as_ref().and_then(|config| config.font_size);

        let use_ghostty = SettingItem::new(
            "Use my Ghostty config",
            SettingField::switch(
                |cx: &App| {
                    cx.global::<SettingsStore>()
                        .settings
                        .terminal
                        .use_ghostty_config
                },
                |on: bool, cx: &mut App| {
                    settings::update(cx, |settings| settings.terminal.use_ghostty_config = on);
                },
            )
            .default_value(false),
        )
        .description("Use the theme and font from ~/.config/ghostty/config.");

        let picker = self.theme_picker.clone();
        let theme = SettingItem::new(
            "Theme",
            SettingField::render(move |_, _, _| {
                let page = page.clone();
                h_flex()
                    .gap_2()
                    .child(
                        div().w(px(240.)).child(
                            Select::new(&picker)
                                .small()
                                .search_placeholder("Search themes")
                                .disabled(ghostty_theme),
                        ),
                    )
                    .child(
                        Button::new("add-theme")
                            .small()
                            .outline()
                            .label("Add")
                            .disabled(ghostty_theme)
                            .on_click(move |_, window, cx| {
                                let _ = page.update(cx, |page, cx| page.add_themes(window, cx));
                            }),
                    )
            })
            .on_reset(
                |cx: &App| {
                    cx.global::<SettingsStore>().settings.terminal.theme != DEFAULT_TERMINAL_THEME
                },
                |_, cx: &mut App| {
                    settings::update(cx, |settings| {
                        settings.terminal.theme = DEFAULT_TERMINAL_THEME.to_owned();
                    });
                },
            ),
        )
        .disabled(ghostty_theme);
        let theme = described(
            theme,
            ghostty_theme.then(|| format!("{} (from Ghostty)", look.theme)),
        );

        let font_size = SettingItem::new(
            "Font size",
            SettingField::number_input(
                NumberFieldOptions {
                    min: f64::from(*FONT_SIZES.start()),
                    max: f64::from(*FONT_SIZES.end()),
                    step: 0.5,
                },
                |cx: &App| f64::from(cx.global::<SettingsStore>().settings.terminal.font_size),
                |size: f64, cx: &mut App| {
                    let size = (size as f32).clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
                    settings::update(cx, |settings| settings.terminal.font_size = size);
                },
            )
            .default_value(f64::from(DEFAULT_FONT_SIZE)),
        )
        .description(match ghostty_size {
            Some(size) => format!("{size} pt (from Ghostty)"),
            None => "In points.".to_owned(),
        })
        .disabled(ghostty_size.is_some());

        let preview = SettingItem::render(|_, _, cx| preview(cx).into_any_element());

        let mut items = vec![use_ghostty, theme, font_size, preview];
        if ghostty.is_some() {
            items.push(SettingItem::render(|_, _, _| reload_button()));
        }
        SettingPage::new("Terminal").group(SettingGroup::new().items(items))
    }
}

/// A sample in the terminal look: the theme's colours and some text.
fn preview(cx: &App) -> Div {
    let look = cx.global::<TerminalLook>();
    let color = |c: gpui_cn::terminal::frame::Rgb| -> Hsla {
        rgb(u32::from(c.0) << 16 | u32::from(c.1) << 8 | u32::from(c.2)).into()
    };
    let palette = look.colors.palette();
    let swatches = |range: std::ops::Range<usize>| {
        h_flex()
            .gap_1()
            .children(range.map(|ix| div().size(px(18.)).rounded_sm().bg(color(palette[ix]))))
    };
    let console = look.console;
    let ansi = |ix: usize, text: &'static str| div().text_color(color(palette[ix])).child(text);
    v_flex()
        .gap_2()
        .p_3()
        .rounded(cx.theme().radius)
        // A light theme on the light app theme needs an edge.
        .border_1()
        .border_color(cx.theme().border)
        .bg(console.background)
        .text_color(console.foreground)
        .font_family(MONO_FONT)
        .text_sm()
        .child(
            h_flex()
                .gap_2()
                .child(ansi(2, "user@web"))
                .child(ansi(4, "/srv/app"))
                .child("$ docker logs web"),
        )
        .child(
            h_flex()
                .gap_2()
                .child(div().text_color(console.muted).child("12:04:01"))
                .child(ansi(1, "error"))
                .child("connection refused"),
        )
        .child(
            h_flex()
                .gap_2()
                .child(div().text_color(console.muted).child("12:04:02"))
                .child(ansi(3, "warn"))
                .child(div().bg(console.highlight).child("retrying"))
                .child("in")
                .child(
                    div()
                        .bg(console.selection)
                        .text_color(console.selection_text)
                        .child("5s"),
                ),
        )
        .child(swatches(0..8))
        .child(swatches(8..16))
        .children(look.warnings.iter().map(|warning| {
            div()
                .font_family(cx.theme().font_family.clone())
                .text_color(console.foreground)
                .child(format!("⚠ {warning}"))
        }))
}

/// An item with a line of text under its title, or none.
fn described(item: SettingItem, description: Option<String>) -> SettingItem {
    match description {
        Some(text) => item.description(text),
        None => item,
    }
}

/// A path with the home folder shown as `~`.
fn home_relative(path: &std::path::Path) -> String {
    std::env::var_os("HOME")
        .and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(
            || path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
}

fn reload_button() -> impl IntoElement {
    h_flex().child(
        Button::new("reload-ghostty")
            .small()
            .outline()
            .icon(IconName::RotateCw)
            .label("Reload Ghostty config")
            .on_click(|_, _, cx| terminal_look::refresh(cx)),
    )
}

impl Render for SettingsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = cx.global::<SettingsStore>();
        let file = match (&store.load_error, &store.path) {
            (Some(error), Some(path)) => format!(
                "Couldn't read {}: {error}. Using the defaults.",
                home_relative(path)
            ),
            (None, Some(path)) => home_relative(path),
            (_, None) => "Settings can't be saved: no home folder.".to_owned(),
        };
        let failed = store.load_error.is_some();
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        v_flex()
            .size_full()
            .child(
                Settings::new("settings")
                    .page(self.appearance_page())
                    .page(self.terminal_page(cx.weak_entity(), cx)),
            )
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(if failed { danger } else { muted })
                    .child(file),
            )
    }
}
