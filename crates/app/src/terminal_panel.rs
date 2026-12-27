//! The terminal panel: shells in containers, one per tab, docked below or
//! beside the page, as in an IDE.

use gpui_cn::terminal::{
    Engine as TerminalEngine, EngineOptions, Terminal, TerminalConfig, TerminalEvent, TerminalState,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tugboat_engine::{Container, ContainerState};

use crate::container_table::status_dot;
use crate::containers::{Connection, ContainersState};
use crate::containers_page::notice;
use crate::exec_source::{DockerExecSource, OpenShells};
use crate::runtime::Tokio;
use crate::terminal_tabs::{SessionEnd, TabId, TabList};

/// Which side of the page the panel sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dock {
    Bottom,
    Right,
}

/// A tab's shell: the terminal's state, and the subscription that hears
/// when the shell ends.
struct Session {
    terminal: Entity<TerminalState>,
    _events: Subscription,
}

pub struct TerminalPanel {
    containers: Entity<ContainersState>,
    tabs: TabList<Session>,
    dock: Dock,
    /// The panel covers the page.
    maximized: bool,
    /// Hidden with its shells still running, or shown. A panel with no
    /// tabs is never drawn.
    shown: bool,
    _containers: Subscription,
}

impl TerminalPanel {
    pub fn new(containers: Entity<ContainersState>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&containers, |this, _, cx| this.containers_changed(cx));
        Self {
            containers,
            tabs: TabList::default(),
            dock: Dock::Bottom,
            maximized: false,
            shown: true,
            _containers: subscription,
        }
    }

    /// Whether the window should draw the panel.
    pub fn is_open(&self) -> bool {
        self.shown && !self.tabs.is_empty()
    }

    pub fn dock(&self) -> Dock {
        self.dock
    }

    pub fn is_maximized(&self) -> bool {
        self.maximized
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// The Terminal button of a container: show its newest live shell, or
    /// open one.
    pub fn open_for(&mut self, container: &Container, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = true;
        match self.tabs.live_for(&container.id) {
            Some(id) => self.activate(id, window, cx),
            None => self.new_shell(&container.id, &container.name, window, cx),
        }
    }

    /// Show or hide the panel; hidden, its shells keep running.
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = !self.shown;
        self.sync_visibility(cx);
        if self.shown {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    fn new_shell(
        &mut self,
        container_id: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = DockerExecSource::new(
            self.containers.read(cx).client().clone(),
            container_id.to_owned(),
            Tokio::handle(cx),
            cx.global::<OpenShells>().clone(),
        );
        // gpui-cn's `Engine` runs Ghostty's parser on its own thread, fed by
        // the source; `TerminalState` holds the frames it produces.
        let terminal = cx.new(|cx| {
            TerminalState::new(
                TerminalEngine::new(source, EngineOptions::default()),
                TerminalConfig::default(),
                window,
                cx,
            )
        });
        // The tab's id is not known until it is opened, so the handler
        // finds its tab by the terminal entity.
        let events = cx.subscribe(&terminal, |this, terminal, event: &TerminalEvent, cx| {
            let ended = match event {
                TerminalEvent::Exited(status) => SessionEnd::Exited(status.code()),
                TerminalEvent::Failed(message) => SessionEnd::Failed(message.to_string()),
                _ => return,
            };
            if let Some(tab) = this
                .tabs
                .iter_mut()
                .find(|tab| tab.payload.terminal == terminal)
            {
                tab.ended = Some(ended);
            }
            cx.notify();
        });
        let id = self.tabs.open(
            container_id,
            name,
            Session {
                terminal,
                _events: events,
            },
        );
        self.activate(id, window, cx);
    }

    fn activate(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.activate(id);
        self.sync_visibility(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Close a tab and end its shell.
    fn close_tab(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.close(id) {
            tab.payload
                .terminal
                .update(cx, |terminal, cx| terminal.close(cx));
        }
        if self.tabs.is_empty() {
            self.maximized = false;
        }
        self.sync_visibility(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Only the active tab's terminal draws, and none while hidden; the
    /// others keep their shells.
    fn sync_visibility(&self, cx: &mut Context<Self>) {
        let active = self.tabs.active().map(|tab| tab.id);
        for tab in self.tabs.tabs() {
            let visible = self.shown && Some(tab.id) == active;
            tab.payload
                .terminal
                .update(cx, |terminal, cx| terminal.set_visible(visible, cx));
        }
    }

    fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active() {
            tab.payload
                .terminal
                .read(cx)
                .focus_handle()
                .clone()
                .focus(window, cx);
        }
    }

    /// Follow renames, and mark the tabs of deleted containers.
    fn containers_changed(&mut self, cx: &mut Context<Self>) {
        let state = self.containers.read(cx);
        let connected = *state.list().connection() == Connection::Connected;
        let mut found = Vec::new();
        for tab in self.tabs.tabs() {
            found.push(state.container(&tab.container_id).map(|c| c.name.clone()));
        }
        for (tab, name) in self.tabs.iter_mut().zip(found) {
            match name {
                Some(name) => tab.container_name = name,
                // A failed connection empties the list: only a connected
                // list without the container means it is gone.
                None if connected => tab.deleted = true,
                None => {}
            }
        }
        cx.notify();
    }

    fn container_state(&self, id: &str, cx: &App) -> Option<ContainerState> {
        self.containers.read(cx).container(id).map(|c| c.state)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted, active_bg, hover) = (
            theme.border,
            theme.muted_foreground,
            theme.secondary,
            theme.list_hover,
        );
        let active = self.tabs.active().map(|tab| tab.id);

        let tabs = self.tabs.tabs().iter().map(|tab| {
            let id = tab.id;
            let is_active = Some(id) == active;
            let dot = if tab.is_live() {
                status_dot(ContainerState::Running, cx)
            } else {
                status_dot(ContainerState::Exited, cx)
            };
            h_flex()
                .id(("terminal-tab", id))
                .flex_none()
                .gap_2()
                .h(px(28.))
                .pl_2p5()
                .pr_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .when(is_active, |chip| {
                    chip.bg(active_bg).font_weight(FontWeight::SEMIBOLD)
                })
                .when(!is_active, |chip| chip.hover(move |style| style.bg(hover)))
                .on_click(cx.listener(move |this, _, window, cx| this.activate(id, window, cx)))
                .child(dot)
                .child(div().max_w(px(180.)).truncate().child(tab.title()))
                .when_some(tab.note(), |chip, note| {
                    chip.child(div().text_xs().text_color(muted).child(note))
                })
                .child(
                    Button::new(("close-terminal", id))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Close the terminal")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_tab(id, window, cx);
                        })),
                )
        });

        // Another shell in the active tab's container, while it runs.
        let new_shell = self.tabs.active().map(|tab| {
            let (container_id, name) = (tab.container_id.clone(), tab.container_name.clone());
            let running = self.container_state(&container_id, cx) == Some(ContainerState::Running);
            Button::new("new-shell")
                .ghost()
                .xsmall()
                .icon(IconName::Plus)
                .tooltip(format!("New shell in {name}"))
                .disabled(!running)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.new_shell(&container_id, &name, window, cx);
                }))
        });

        let dock_button = |dock: Dock, icon: IconName, tooltip: &'static str| {
            Button::new(tooltip)
                .ghost()
                .xsmall()
                .icon(icon)
                .tooltip(tooltip)
                .selected(self.dock == dock && !self.maximized)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dock = dock;
                    this.maximized = false;
                    cx.notify();
                }))
        };

        h_flex()
            .flex_none()
            .h(px(40.))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .id("terminal-tabs")
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(tabs)
                    .children(new_shell),
            )
            .child(dock_button(
                Dock::Bottom,
                IconName::PanelBottom,
                "Dock at the bottom",
            ))
            .child(dock_button(
                Dock::Right,
                IconName::PanelRight,
                "Dock on the right",
            ))
            .child(
                Button::new("maximize-terminal")
                    .ghost()
                    .xsmall()
                    .icon(if self.maximized {
                        IconName::Minimize2
                    } else {
                        IconName::Maximize2
                    })
                    .tooltip(if self.maximized {
                        "Restore"
                    } else {
                        "Maximize"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.maximized = !this.maximized;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("hide-terminal")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronDown)
                    .tooltip("Hide; the shells keep running")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx))),
            )
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(tab) = self.tabs.active() else {
            return div().into_any_element();
        };
        let (id, container_id, name) =
            (tab.id, tab.container_id.clone(), tab.container_name.clone());
        let running = self.container_state(&container_id, cx) == Some(ContainerState::Running);
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);

        let reopen = |label: &'static str, cx: &mut Context<Self>| {
            let (container_id, name) = (container_id.clone(), name.clone());
            Button::new("reopen-shell")
                .small()
                .icon(IconName::SquareTerminal)
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    // In place of the ended tab, so the list does not fill
                    // with dead ones.
                    this.close_tab(id, window, cx);
                    this.new_shell(&container_id, &name, window, cx);
                }))
        };

        if let Some(SessionEnd::Failed(message)) = &tab.ended {
            let message = message.clone();
            return v_flex()
                .size_full()
                .child(notice(
                    IconName::CircleAlert,
                    "Could not open a shell".into(),
                    Some(message.into()),
                    cx,
                ))
                .when(running, |column| {
                    column.child(
                        h_flex()
                            .justify_center()
                            .pb_6()
                            .child(reopen("Try again", cx)),
                    )
                })
                .into_any_element();
        }

        let ended = if tab.deleted {
            Some("The container was deleted.".to_owned())
        } else {
            match &tab.ended {
                Some(SessionEnd::Exited(Some(code))) => {
                    Some(format!("The shell exited with code {code}."))
                }
                Some(_) => Some("The shell ended.".to_owned()),
                None => None,
            }
        };
        let can_reopen = running && !tab.deleted;

        v_flex()
            .size_full()
            .when_some(ended, |column, ended| {
                column.child(
                    h_flex()
                        .flex_none()
                        .gap_3()
                        .px_3()
                        .py_1p5()
                        .border_b_1()
                        .border_color(border)
                        .child(div().flex_1().text_sm().text_color(muted).child(ended))
                        .when(can_reopen, |bar| bar.child(reopen("New shell", cx))),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .pt_1()
                    .child(Terminal::new(("terminal", id), &tab.payload.terminal)),
            )
            .into_any_element()
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, border) = (theme.background, theme.border);
        v_flex()
            .size_full()
            .bg(background)
            .border_color(border)
            .when(!self.maximized, |panel| match self.dock {
                Dock::Bottom => panel.border_t_1(),
                Dock::Right => panel.border_l_1(),
            })
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().child(self.render_body(cx)))
    }
}
