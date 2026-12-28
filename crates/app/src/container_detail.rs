//! One container's page: a header with its actions, and tabs for its logs,
//! its stats and its configuration. Its shells open in the terminal panel.

use std::collections::HashSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tugboat_engine::{Container, ContainerDetails, ContainerState};

use crate::action_bar;
use crate::container_table::{image_chip, status_dot};
use crate::containers::{Connection, ContainersState};
use crate::containers_page::notice;
use crate::logs_view::LogsView;
use crate::page_parts::{detail_row, detail_section, detail_value, pair_rows};
use crate::runtime::Tokio;
use crate::stats_view::StatsView;
use crate::stop_notes::stop_note;
use crate::terminal_panel::TerminalPanel;
use crate::theme::MONO_FONT;
use crate::window::FocusSearch;

/// The tabs, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailTab {
    Logs,
    Stats,
    Inspect,
}

impl DetailTab {
    const ALL: [DetailTab; 3] = [Self::Logs, Self::Stats, Self::Inspect];

    fn label(self) -> &'static str {
        match self {
            Self::Logs => "Logs",
            Self::Stats => "Stats",
            Self::Inspect => "Inspect",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Logs => IconName::ScrollText,
            Self::Stats => IconName::ChartLine,
            Self::Inspect => IconName::Info,
        }
    }
}

/// Where the Inspect tab's data stands.
enum Inspection {
    Loading,
    Loaded(Box<ContainerDetails>),
    Failed(String),
}

/// Asks the window to go back to the list.
pub struct CloseDetail;

actions!(
    container_detail,
    [
        /// Show the next tab.
        NextTab,
        /// Show the previous tab.
        PrevTab,
    ]
);

const KEY_CONTEXT: &str = "ContainerDetail";

/// Ctrl+Tab and Ctrl+Page Down for the next tab, with Shift or Page Up
/// for the previous.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-tab", NextTab, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-pagedown", NextTab, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-shift-tab", PrevTab, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-pageup", PrevTab, Some(KEY_CONTEXT)),
    ]);
}

pub struct ContainerDetail {
    containers: Entity<ContainersState>,
    terminals: Entity<TerminalPanel>,
    id: String,
    /// The container as last seen in the list, so the header can still be
    /// drawn for a moment after it is gone.
    container: Container,
    tab: DetailTab,
    /// The open tab's view, when it is Logs or Stats. Each streams from
    /// Docker while it exists; switching tabs drops it, which stops that.
    logs: Option<Entity<LogsView>>,
    stats: Option<Entity<StatsView>>,
    inspection: Inspection,
    /// The state and status text the inspection was fetched for; a change
    /// of either fetches it again.
    inspected_for: Option<(ContainerState, String)>,
    _inspect_task: Option<Task<()>>,
    /// Environment variables whose masked value is shown.
    revealed: HashSet<String>,
    /// Set once the container is gone, so the window is told only once.
    closing: bool,
    /// Holds the keyboard when nothing inside, such as the logs, has it.
    focus: FocusHandle,
    _containers: Subscription,
}

impl Focusable for ContainerDetail {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EventEmitter<CloseDetail> for ContainerDetail {}

impl ContainerDetail {
    pub fn new(
        containers: Entity<ContainersState>,
        terminals: Entity<TerminalPanel>,
        container: Container,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // `observe_in` is `observe` with the window, which showing a
        // notification needs.
        let subscription = cx.observe_in(&containers, window, |this, _, window, cx| {
            this.containers_changed(window, cx);
        });
        let mut detail = Self {
            containers,
            terminals,
            id: container.id.clone(),
            container,
            tab: DetailTab::Logs,
            logs: None,
            stats: None,
            inspection: Inspection::Loading,
            inspected_for: None,
            _inspect_task: None,
            revealed: HashSet::new(),
            closing: false,
            focus: cx.focus_handle(),
            _containers: subscription,
        };
        detail.inspect(cx);
        detail.open_tab_view(window, cx);
        detail
    }

    /// Create the open tab's view, and drop the other's.
    fn open_tab_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (containers, id) = (self.containers.clone(), self.id.clone());
        self.logs = (self.tab == DetailTab::Logs).then(|| {
            self.logs.take().unwrap_or_else(|| {
                cx.new(|cx| LogsView::new(containers.clone(), id.clone(), window, cx))
            })
        });
        self.stats = (self.tab == DetailTab::Stats).then(|| {
            self.stats
                .take()
                .unwrap_or_else(|| cx.new(|cx| StatsView::new(containers, id, cx)))
        });
    }

    fn containers_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.containers.read(cx);
        let connected = *state.list().connection() == Connection::Connected;
        match state.container(&self.id).cloned() {
            Some(container) => {
                self.container = container;
                if self.inspected_for.as_ref()
                    != Some(&(self.container.state, self.container.status.clone()))
                {
                    self.inspect(cx);
                }
            }
            // A failed connection empties the list, so only a connected
            // list without the container means it was deleted.
            None if connected && !self.closing => {
                self.closing = true;
                let message = format!("{} was deleted.", self.container.name);
                window.push_notification(Notification::info(message), cx);
                cx.emit(CloseDetail);
            }
            None => {}
        }
        cx.notify();
    }

    fn inspect(&mut self, cx: &mut Context<Self>) {
        self.inspected_for = Some((self.container.state, self.container.status.clone()));
        let client = self.containers.read(cx).client().clone();
        let id = self.id.clone();
        let request = Tokio::handle(cx).spawn(async move { client.inspect(&id).await });
        // Replacing the task drops, and so cancels, an older one.
        self._inspect_task = Some(cx.spawn(async move |this, cx| {
            let inspection = match request.await {
                Ok(Ok(details)) => Inspection::Loaded(Box::new(details)),
                Ok(Err(error)) => Inspection::Failed(error.to_string()),
                Err(_) => Inspection::Failed("The request stopped unexpectedly.".to_owned()),
            };
            let _ = this.update(cx, |this, cx| {
                this.inspection = inspection;
                cx.notify();
            });
        }));
    }

    fn select_tab(&mut self, tab: DetailTab, window: &mut Window, cx: &mut Context<Self>) {
        if tab != self.tab {
            self.tab = tab;
            self.open_tab_view(window, cx);
            cx.notify();
        }
    }

    /// The tab `delta` places along, wrapping around.
    fn cycle_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = DetailTab::ALL.len() as isize;
        let current = DetailTab::ALL
            .iter()
            .position(|tab| *tab == self.tab)
            .unwrap_or_default() as isize;
        let next = DetailTab::ALL[(current + delta).rem_euclid(count) as usize];
        self.select_tab(next, window, cx);
        // The old tab's view, which may have had the focus, is gone.
        self.focus.focus(window, cx);
    }

    /// Ctrl+F on the Logs tab searches the logs; elsewhere it does nothing.
    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(logs) = &self.logs {
            logs.update(cx, |logs, cx| logs.focus_search(window, cx));
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let container = &self.container;

        let back = Button::new("back")
            .ghost()
            .small()
            .icon(IconName::ArrowLeft)
            .label("Containers")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(CloseDetail)));

        let image = image_chip("image", &container.image, container.image_page.clone(), cx);

        v_flex().gap_3().child(h_flex().child(back)).child(
            h_flex()
                .gap_4()
                .justify_between()
                .child(
                    v_flex()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_3()
                                .child(status_dot(container.state, cx))
                                .child(
                                    div()
                                        .truncate()
                                        .text_3xl()
                                        .font_weight(FontWeight::BOLD)
                                        .child(container.name.clone()),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_3()
                                .text_sm()
                                .child(image)
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_color(muted)
                                        .child(container.short_id().to_owned()),
                                )
                                .child(div().text_color(muted).child(container.status.clone()))
                                .when_some(container.compose_project.clone(), |line, project| {
                                    line.child(
                                        div()
                                            .text_color(muted)
                                            .child(format!("Compose: {project}")),
                                    )
                                }),
                        ),
                )
                .child(action_bar::buttons(
                    0,
                    &self.containers,
                    &self.terminals,
                    container,
                    cx,
                )),
        )
    }

    /// While Docker cannot be reached, the page shows what was last seen:
    /// say so, rather than let it pass for current.
    fn render_disconnected(&self, cx: &App) -> Option<impl IntoElement> {
        let connection = self.containers.read(cx).list().connection();
        let text = match connection {
            Connection::Connected => return None,
            Connection::Connecting => "Reconnecting to Docker. This is the container as last seen.",
            Connection::Failed { .. } => {
                "Docker can't be reached. This is the container as last seen; Tugboat keeps \
                 retrying."
            }
        };
        let theme = cx.theme();
        Some(
            h_flex()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .bg(theme.secondary)
                .text_sm()
                .child(Icon::new(IconName::Unplug).text_color(theme.warning))
                .child(text),
        )
    }

    /// Why the container is not running, once its inspection is in: how
    /// it ended and what that usually means (`stop_notes`).
    fn render_stop_note(&self, cx: &App) -> Option<impl IntoElement> {
        let Inspection::Loaded(details) = &self.inspection else {
            return None;
        };
        // An inspection from before the latest change says nothing about
        // it: wait for the new one.
        let current = self.inspected_for.as_ref().is_some_and(|(state, status)| {
            *state == self.container.state && *status == self.container.status
        });
        if !current {
            return None;
        }
        let note = stop_note(self.container.state, details)?;
        let theme = cx.theme();
        let (icon, color) = if note.alarming {
            (IconName::CircleAlert, theme.warning)
        } else {
            (IconName::Info, theme.muted_foreground)
        };
        Some(
            h_flex()
                .items_start()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .bg(theme.secondary)
                .text_sm()
                .child(Icon::new(icon).text_color(color).mt_0p5())
                .child(
                    v_flex()
                        .gap_0p5()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(note.title))
                        .children(
                            note.detail.map(|detail| {
                                div().text_color(theme.muted_foreground).child(detail)
                            }),
                        ),
                ),
        )
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = DetailTab::ALL
            .iter()
            .position(|tab| *tab == self.tab)
            .unwrap_or_default();
        TabBar::new("detail-tabs")
            .underline()
            .selected_index(selected)
            .on_click(cx.listener(|this, ix: &usize, window, cx| {
                if let Some(tab) = DetailTab::ALL.get(*ix) {
                    this.select_tab(*tab, window, cx);
                }
            }))
            .children(
                // An icon of its own makes a tab icon-only; as a prefix, it
                // sits before the label.
                DetailTab::ALL.map(|tab| {
                    Tab::new()
                        .prefix(Icon::new(tab.icon()).size_4())
                        .label(tab.label())
                }),
            )
    }

    fn render_inspect(&self, cx: &mut Context<Self>) -> AnyElement {
        let details = match &self.inspection {
            Inspection::Loading => {
                return notice(IconName::Info, "Loading…".into(), None, cx);
            }
            Inspection::Failed(message) => {
                return notice(
                    IconName::CircleAlert,
                    "Could not inspect the container".into(),
                    Some(message.clone().into()),
                    cx,
                );
            }
            Inspection::Loaded(details) => details,
        };
        let value = detail_value;
        let row = |key: SharedString, value: AnyElement| detail_row(key, value, cx);
        let section = |title, rows| detail_section(title, rows, cx);

        let overview: Vec<AnyElement> = [
            ("ID", Some(details.id.clone())),
            ("Image", Some(details.image.clone())),
            ("Image ID", details.image_id.clone()),
            ("Command", Some(shell_words(&details.command))),
            ("Created", details.created.clone()),
            ("Started", details.started.clone()),
            ("Finished", details.finished.clone()),
            ("Exit code", details.exit_code.map(|code| code.to_string())),
            ("Error", details.error.clone()),
            ("Restart policy", details.restart_policy.clone()),
            (
                "Restarts",
                (details.restart_count > 0).then(|| details.restart_count.to_string()),
            ),
            ("Working directory", details.working_dir.clone()),
            ("User", details.user.clone()),
            ("Hostname", details.hostname.clone()),
        ]
        .into_iter()
        .filter_map(|(key, text)| {
            let text = text.filter(|text| !text.is_empty())?;
            Some(row(key.into(), value(format!("overview:{key}"), text)))
        })
        .collect();

        let ports = details
            .ports
            .iter()
            .map(|port| {
                let published = if port.published.is_empty() {
                    "exposed only".to_owned()
                } else {
                    port.published.join(", ")
                };
                row(
                    port.port.clone().into(),
                    value(format!("port:{}", port.port), published),
                )
            })
            .collect();

        let mounts = details
            .mounts
            .iter()
            .map(|mount| {
                let mode = if mount.read_only {
                    "read-only"
                } else {
                    "read-write"
                };
                row(
                    mount.destination.clone().into(),
                    value(
                        format!("mount:{}", mount.destination),
                        format!("{} {} · {mode}", mount.kind, mount.source),
                    ),
                )
            })
            .collect();

        let networks = details
            .networks
            .iter()
            .map(|network| {
                let mut parts = Vec::new();
                if let Some(ip) = &network.ip_address {
                    parts.push(format!("IP {ip}"));
                }
                if let Some(gateway) = &network.gateway {
                    parts.push(format!("gateway {gateway}"));
                }
                if parts.is_empty() {
                    parts.push("no address".to_owned());
                }
                row(
                    network.name.clone().into(),
                    value(format!("network:{}", network.name), parts.join(" · ")),
                )
            })
            .collect();

        let env = details
            .env
            .iter()
            .enumerate()
            .map(|(ix, (key, text))| {
                let secret = looks_secret(key);
                let shown = !secret || self.revealed.contains(key);
                let text = if shown {
                    text.clone()
                } else {
                    "••••••••".to_owned()
                };
                let mut line = h_flex()
                    .gap_2()
                    .child(div().min_w_0().child(value(format!("env:{ix}"), text)));
                if secret {
                    let key = key.clone();
                    line = line.child(
                        Button::new(("reveal", ix))
                            .ghost()
                            .xsmall()
                            .icon(if shown {
                                IconName::EyeOff
                            } else {
                                IconName::Eye
                            })
                            .tooltip(if shown { "Hide" } else { "Show" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.revealed.remove(&key) {
                                    this.revealed.insert(key.clone());
                                }
                                cx.notify();
                            })),
                    );
                }
                row(key.clone().into(), line.into_any_element())
            })
            .collect();

        let labels = pair_rows("label", &details.labels, cx);

        div()
            .id("inspect")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .gap_8()
                    .pb_8()
                    .child(section("Overview", overview))
                    .child(section("Ports", ports))
                    .child(section("Mounts", mounts))
                    .child(section("Networks", networks))
                    .child(section("Environment", env))
                    .child(section("Labels", labels)),
            )
            .into_any_element()
    }
}

impl Render for ContainerDetail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match (self.tab, &self.logs, &self.stats) {
            (DetailTab::Logs, Some(logs), _) => logs.clone().into_any_element(),
            (DetailTab::Stats, _, Some(stats)) => stats.clone().into_any_element(),
            _ => self.render_inspect(cx),
        };
        v_flex()
            .size_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| this.cycle_tab(-1, window, cx)))
            .on_action(cx.listener(Self::focus_search))
            .px_8()
            .pt_5()
            .pb_4()
            .gap_5()
            .child(self.render_header(cx))
            .children(self.render_disconnected(cx))
            .children(self.render_stop_note(cx))
            .child(self.render_tabs(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

/// Whether an environment variable's name suggests a secret, so its value
/// is masked until asked for.
fn looks_secret(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    [
        "PASSWORD",
        "PASSWD",
        "SECRET",
        "TOKEN",
        "KEY",
        "CREDENTIAL",
        "PRIVATE",
    ]
    .iter()
    .any(|word| key.contains(word))
}

/// A command as a shell would read it: words with spaces or quotes in
/// single quotes.
fn shell_words(words: &[String]) -> String {
    words
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./:=,@+%".contains(c));
            if plain {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::{looks_secret, shell_words};

    #[test]
    fn masks_names_that_look_secret() {
        assert!(looks_secret("POSTGRES_PASSWORD"));
        assert!(looks_secret("api_key"));
        assert!(looks_secret("GITHUB_TOKEN"));
        assert!(!looks_secret("PATH"));
        assert!(!looks_secret("TZ"));
    }

    #[test]
    fn quotes_words_a_shell_would_split() {
        let words = ["nginx", "-g", "daemon off;", "it's", ""].map(str::to_owned);
        assert_eq!(shell_words(&words), r"nginx -g 'daemon off;' 'it'\''s' ''");
    }
}
