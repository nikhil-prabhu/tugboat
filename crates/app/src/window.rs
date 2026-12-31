//! The main window: the black banner, a sidebar of pages and the current
//! page.

use gpui_kit::assets::IconName;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, InteractiveElementExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::container_detail::{CloseDetail, ContainerDetail};
use crate::containers::{Connection, ContainersState};
use crate::containers_page::{ContainersPage, OpenContainer};
use crate::image_actions::ImageActions;
use crate::images_page::ImagesPage;
use crate::networks_page::NetworksPage;
use crate::notices::Notice;
use crate::resource_actions::ResourceActions;
use crate::settings::SettingsStore;
use crate::settings_page::SettingsPage;
use crate::terminal_look;
use crate::terminal_panel::{Dock, PanelRequest, TerminalPanel};
use crate::theme::{self, MONO_FONT};
use crate::volumes_page::VolumesPage;

/// The banner is black in light and dark mode alike.
fn banner_background() -> Hsla {
    hsla(0., 0., 0.04, 1.)
}
fn banner_foreground() -> Hsla {
    hsla(0., 0., 0.98, 1.)
}
fn banner_muted() -> Hsla {
    hsla(0., 0., 1., 0.55)
}

const BANNER_HEIGHT: Pixels = px(52.);

actions!(
    tugboat,
    [
        /// Show the Containers page.
        ShowContainers,
        /// Show the Images page.
        ShowImages,
        /// Show the Volumes page.
        ShowVolumes,
        /// Show the Networks page.
        ShowNetworks,
        /// Show the Settings page.
        ShowSettings,
        /// Put the keyboard in the page's search box.
        FocusSearch,
        /// Leave the search box, close details, or go back to the list.
        GoBack,
        /// Move the keyboard from a terminal back to the page.
        LeaveTerminal,
    ]
);

/// The main window's key context.
const KEY_CONTEXT: &str = "Tugboat";

/// The window's shortcuts. None fires in a terminal (`!Terminal`), which
/// must receive every key the shell or its programs might use.
pub fn bind_keys(cx: &mut App) {
    let context = Some("Tugboat && !Terminal");
    cx.bind_keys([
        KeyBinding::new("ctrl-1", ShowContainers, context),
        KeyBinding::new("ctrl-2", ShowImages, context),
        KeyBinding::new("ctrl-3", ShowVolumes, context),
        KeyBinding::new("ctrl-4", ShowNetworks, context),
        KeyBinding::new("ctrl-,", ShowSettings, context),
        KeyBinding::new("ctrl-f", FocusSearch, context),
        KeyBinding::new("escape", GoBack, context),
        // The one shortcut that works in a terminal: the way out of one
        // without the mouse. Shells and terminal programs do not use it.
        KeyBinding::new("ctrl-shift-escape", LeaveTerminal, Some("Terminal")),
    ]);
}

/// The pages the sidebar switches between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Containers,
    Images,
    Volumes,
    Networks,
    Settings,
}

/// The root view of the main window.
///
/// In GPUI a *view* is any type that implements [`Render`]. It lives inside an
/// [`Entity`], a handle to state owned by the [`App`]. GPUI calls `render`
/// whenever the entity is marked dirty (with `cx.notify()`) and builds a fresh
/// tree of elements from it each frame; the view itself is long-lived.
pub struct TugboatWindow {
    /// The live container list and the connection status, shared by the
    /// pages and the banner's engine status.
    containers: Entity<ContainersState>,
    containers_page: Entity<ContainersPage>,
    images_page: Entity<ImagesPage>,
    volumes_page: Entity<VolumesPage>,
    networks_page: Entity<NetworksPage>,
    settings_page: Entity<SettingsPage>,
    page: Page,
    /// The page Settings was opened from, for Escape to go back to.
    before_settings: Page,
    /// Focused when no page has a list to focus, so the window's key
    /// bindings still have somewhere to start from.
    focus: FocusHandle,
    _focus_lost: Subscription,
    /// The container whose page is open in place of the list, if any.
    detail: Option<Entity<ContainerDetail>>,
    /// A container to open once the watch lists it, such as one just run.
    pending_detail: Option<String>,
    /// Whether the Containers page was told its list is on screen.
    containers_shown: bool,
    /// Shells in containers, below or beside the page.
    terminals: Entity<TerminalPanel>,
    /// The sizes of the page and the panel, one state per side, so each
    /// side keeps the size it was given.
    bottom_split: Entity<ResizableState>,
    right_split: Entity<ResizableState>,
    /// The panel's own window, while it is popped out.
    popout: Option<AnyWindowHandle>,
    /// Set while the left button is held on the banner; the next mouse move
    /// then starts moving the window. Waiting for a move keeps a plain click
    /// or double click from turning into a drag.
    drag_pending: bool,
}

impl TugboatWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Light or dark, as the settings (or `TUGBOAT_THEME`) say, following
        // the desktop for "system". The terminal look can depend on the
        // mode (a Ghostty `light:…,dark:…` theme), so work it out again.
        theme::apply_appearance(window, cx);
        terminal_look::refresh(cx);
        window
            .observe_window_appearance(|window, cx| {
                if theme::apply_appearance(window, cx) {
                    terminal_look::refresh(cx);
                }
            })
            .detach();
        cx.observe_global_in::<SettingsStore>(window, |_, window, cx| {
            theme::apply_appearance(window, cx);
            terminal_look::refresh(cx);
        })
        .detach();
        let settings_page = cx.new(|cx| SettingsPage::new(window, cx));
        // Child entities are created with `cx.new`. Each owns its own state
        // and can notify on its own; the window holds handles to them.
        let containers = cx.new(ContainersState::new);
        let terminals = cx.new(|cx| TerminalPanel::new(containers.clone(), cx));
        let containers_page =
            cx.new(|cx| ContainersPage::new(containers.clone(), terminals.clone(), window, cx));
        // Pulls live here, not in the page, so they are not tied to it.
        let image_actions = cx.new(|_| ImageActions::new(containers.clone()));
        let images_page =
            cx.new(|cx| ImagesPage::new(containers.clone(), image_actions, window, cx));
        // Deletes and volume sizes, shared by the Volumes and Networks pages.
        let resource_actions = cx.new(|_| ResourceActions::new(containers.clone()));
        cx.subscribe_in(
            &resource_actions,
            window,
            |_, _, notice: &Notice, window, cx| notice.show(window, cx),
        )
        .detach();
        let volumes_page =
            cx.new(|cx| VolumesPage::new(containers.clone(), resource_actions.clone(), window, cx));
        let networks_page =
            cx.new(|cx| NetworksPage::new(containers.clone(), resource_actions, window, cx));
        // The layout follows the panel: shown, hidden, docked, maximised.
        cx.observe(&terminals, |_, _, cx| cx.notify()).detach();
        // The panel asks; the main window opens and closes its window.
        cx.subscribe_in(
            &terminals,
            window,
            |this, _, request: &PanelRequest, window, cx| match request {
                PanelRequest::PopOut => this.pop_out(cx),
                PanelRequest::DockBack => this.dock_back(window, cx),
            },
        )
        .detach();

        // The banner shows the connection, so render again when it changes.
        // A container waiting to be opened opens once it is listed.
        cx.observe_in(&containers, window, |this, containers, window, cx| {
            let listed = this
                .pending_detail
                .as_deref()
                .is_some_and(|id| containers.read(cx).container(id).is_some());
            if listed && let Some(id) = this.pending_detail.take() {
                this.open_detail(&id, window, cx);
            }
            cx.notify();
        })
        .detach();

        // A click on a row, or on a container in a volume's or network's
        // details, opens that container's page.
        cx.subscribe_in(
            &containers_page,
            window,
            |this, _, OpenContainer(id), window, cx| this.open_detail(id, window, cx),
        )
        .detach();
        cx.subscribe_in(
            &images_page,
            window,
            |this, _, OpenContainer(id), window, cx| this.open_detail(id, window, cx),
        )
        .detach();
        cx.subscribe_in(
            &volumes_page,
            window,
            |this, _, OpenContainer(id), window, cx| this.open_detail(id, window, cx),
        )
        .detach();
        cx.subscribe_in(
            &networks_page,
            window,
            |this, _, OpenContainer(id), window, cx| this.open_detail(id, window, cx),
        )
        .detach();

        // When the focused element goes away, such as a list replaced by
        // its details, nothing has the focus and keys would reach no page:
        // give it back to the page.
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| this.focus_page(window, cx));
        let focus = cx.focus_handle();
        containers_page.update(cx, |page, cx| page.focus_list(window, cx));

        Self {
            before_settings: Page::Containers,
            focus,
            _focus_lost: focus_lost,
            containers,
            containers_page,
            images_page,
            volumes_page,
            networks_page,
            settings_page,
            page: Page::Containers,
            detail: None,
            pending_detail: None,
            containers_shown: false,
            terminals,
            bottom_split: cx.new(|_| ResizableState::default()),
            right_split: cx.new(|_| ResizableState::default()),
            popout: None,
            drag_pending: false,
        }
    }

    /// Give the keyboard to the page shown: its list, or the container's
    /// page.
    fn focus_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (self.page, &self.detail) {
            (Page::Containers, Some(detail)) => {
                let handle = detail.read(cx).focus_handle(cx);
                handle.focus(window, cx);
            }
            (Page::Containers, None) => self
                .containers_page
                .update(cx, |page, cx| page.focus_list(window, cx)),
            (Page::Images, _) => self
                .images_page
                .update(cx, |page, cx| page.focus_list(window, cx)),
            // Details have no list: the window holds the keyboard, for
            // Escape to reach it.
            (Page::Volumes, _) if self.volumes_page.read(cx).has_details() => {
                self.focus.focus(window, cx)
            }
            (Page::Networks, _) if self.networks_page.read(cx).has_details() => {
                self.focus.focus(window, cx)
            }
            (Page::Volumes, _) => self
                .volumes_page
                .update(cx, |page, cx| page.focus_list(window, cx)),
            (Page::Networks, _) => self
                .networks_page
                .update(cx, |page, cx| page.focus_list(window, cx)),
            (Page::Settings, _) => self.focus.focus(window, cx),
        }
    }

    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        match (self.page, &self.detail) {
            (Page::Containers, None) => self
                .containers_page
                .update(cx, |page, cx| page.focus_search(window, cx)),
            (Page::Images, _) => self
                .images_page
                .update(cx, |page, cx| page.focus_search(window, cx)),
            (Page::Volumes, _) => self
                .volumes_page
                .update(cx, |page, cx| page.focus_search(window, cx)),
            (Page::Networks, _) => self
                .networks_page
                .update(cx, |page, cx| page.focus_search(window, cx)),
            // A container's page handles it itself, for its Logs tab.
            _ => {}
        }
    }

    /// Escape: out of the search box, then out of details, then back from
    /// a container's page or Settings.
    fn go_back(&mut self, _: &GoBack, window: &mut Window, cx: &mut Context<Self>) {
        match (self.page, &self.detail) {
            (Page::Containers, Some(_)) => {
                self.close_detail(cx);
                self.focus_page(window, cx);
            }
            (Page::Containers, None) => self
                .containers_page
                .update(cx, |page, cx| page.escape(window, cx)),
            (Page::Images, _) => self
                .images_page
                .update(cx, |page, cx| page.escape(window, cx)),
            (Page::Volumes, _) => self
                .volumes_page
                .update(cx, |page, cx| page.escape(window, cx)),
            (Page::Networks, _) => self
                .networks_page
                .update(cx, |page, cx| page.escape(window, cx)),
            (Page::Settings, _) => self.show_page(self.before_settings, window, cx),
        }
    }

    fn open_detail(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Containers;
        let Some(container) = self.containers.read(cx).container(id).cloned() else {
            // Not listed yet: one just run, which the watch reports a
            // moment later. It opens then.
            self.pending_detail = Some(id.to_owned());
            cx.notify();
            return;
        };
        self.pending_detail = None;
        self.close_detail(cx);
        let (containers, terminals) = (self.containers.clone(), self.terminals.clone());
        let detail =
            cx.new(|cx| ContainerDetail::new(containers, terminals, container, window, cx));
        // The detail's back button, or the container's deletion, closes it.
        // The subscription lives as long as the detail entity.
        cx.subscribe_in(&detail, window, |this, _, _: &CloseDetail, window, cx| {
            this.close_detail(cx);
            this.focus_page(window, cx);
        })
        .detach();
        self.detail = Some(detail);
        self.focus_page(window, cx);
        cx.notify();
    }

    /// Switch to a page, and give it the keyboard. A container's page, if
    /// open, stays open for the way back; Containers again closes it.
    fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page == Page::Containers && self.page == Page::Containers {
            self.close_detail(cx);
        }
        if page == Page::Settings && self.page != Page::Settings {
            self.before_settings = self.page;
        }
        // The volumes are measured each time their page opens: the sizes
        // change without events.
        if page == Page::Volumes && self.page != Page::Volumes {
            self.volumes_page
                .update(cx, |volumes, cx| volumes.opened(cx));
        }
        self.page = page;
        self.focus_page(window, cx);
        cx.notify();
    }

    /// Move the terminal panel into a window of its own.
    fn pop_out(&mut self, cx: &mut Context<Self>) {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(900.), px(560.)), cx)),
            window_min_size: Some(size(px(480.), px(300.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Tugboat terminals".into()),
                ..Default::default()
            }),
            // Always the compositor's title bar: this window has no banner
            // to stand in for one.
            window_decorations: Some(WindowDecorations::Server),
            app_id: Some("tugboat".into()),
            ..Default::default()
        };
        let panel = self.terminals.clone();
        match gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| TerminalWindow::new(panel, window, cx))
        }) {
            Ok((handle, _)) => self.popout = Some(handle),
            Err(error) => eprintln!("tugboat: failed to open the terminal window: {error:#}"),
        }
    }

    /// Close the panel's window, and draw the panel here again.
    fn dock_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popout) = self.popout.take() {
            // `remove_window` does not ask `on_window_should_close`, so the
            // panel is told here instead.
            let _ = popout.update(cx, |_, window, _| window.remove_window());
        }
        self.terminals
            .update(cx, |panel, cx| panel.set_popped(false, window, cx));
    }

    /// Back to the list. The terminal panel, and its shells, stay.
    fn close_detail(&mut self, cx: &mut Context<Self>) {
        if self.detail.take().is_some() {
            cx.notify();
        }
    }

    /// The black bar across the top: the name, the engine status and, when
    /// the app draws its own window frame, the window buttons. It is also
    /// the handle the window is dragged by.
    fn render_banner(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Wayland compositors may draw the frame themselves (server-side
        // decorations); then they bring their own buttons and we add none.
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let layout = cx
            .button_layout()
            .unwrap_or_else(WindowButtonLayout::linux_default);

        let logo = h_flex()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(30.))
                    .rounded_md()
                    .bg(banner_foreground())
                    .child(
                        Icon::new(IconName::Ship)
                            .size(px(18.))
                            .text_color(banner_background()),
                    ),
            )
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child("Tugboat"),
            );

        h_flex()
            .id("banner")
            .flex_none()
            .h(BANNER_HEIGHT)
            .pl_4()
            // The window buttons sit flush with the edge; without them, pad.
            .when(!client_decorated, |banner| banner.pr_4())
            .gap_4()
            .bg(banner_background())
            .text_color(banner_foreground())
            // On the dark theme's near-black page the banner needs a line
            // to end at; on the light theme its own black does that.
            .when(cx.theme().is_dark(), |banner| {
                banner.border_b_1().border_color(cx.theme().border)
            })
            // As the title bar: drag to move, double-click to maximise and
            // right-click for the window menu. Under a native title bar the
            // banner is only a header, and the compositor's bar does this.
            .when(client_decorated, |banner| {
                banner
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.drag_pending = true),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.drag_pending = false),
                    )
                    .on_mouse_move(cx.listener(|this, _, window, _| {
                        if this.drag_pending {
                            this.drag_pending = false;
                            window.start_window_move();
                        }
                    }))
                    .on_double_click(|_, window, _| window.zoom_window())
                    .on_mouse_down(MouseButton::Right, |event, window, _| {
                        window.show_window_menu(event.position)
                    })
                    // The desktop decides which buttons sit on which side,
                    // from GNOME's and KDE's `button-layout` setting.
                    .child(window_controls(window, &layout.left))
            })
            .child(logo)
            .child(div().flex_1())
            .children(self.render_terminals_toggle(cx))
            .child(self.render_engine_status(cx))
            .child(self.render_settings_button(cx))
            .when(client_decorated, |banner| {
                banner.child(window_controls(window, &layout.right))
            })
    }

    /// The gear that opens the Settings page.
    fn render_settings_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.page == Page::Settings;
        div()
            .id("settings")
            .flex_none()
            .p_2()
            .rounded_full()
            .cursor_pointer()
            .when(open, |gear| gear.bg(hsla(0., 0., 1., 0.12)))
            .hover(|style| style.bg(hsla(0., 0., 1., 0.18)))
            // Keep a press here from starting a window drag.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Settings, window, cx)))
            .tooltip(|window, cx| {
                Tooltip::new("Settings")
                    .action(&ShowSettings, None)
                    .build(window, cx)
            })
            .child(
                Icon::new(IconName::Settings)
                    .size_4()
                    .text_color(banner_foreground()),
            )
    }

    /// Shows or hides the terminal panel, while it has shells. Hidden, the
    /// shells keep running, and this is the way back to them.
    fn render_terminals_toggle(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let panel = self.terminals.read(cx);
        let count = panel.tab_count();
        if count == 0 {
            return None;
        }
        let shown = panel.is_open() || panel.is_popped();
        Some(
            h_flex()
                .id("terminals-toggle")
                .gap_2()
                .px_3()
                .py_1()
                .rounded_full()
                .border_1()
                .border_color(hsla(0., 0., 1., 0.2))
                .text_sm()
                .when(shown, |pill| pill.bg(hsla(0., 0., 1., 0.12)))
                .hover(|style| style.bg(hsla(0., 0., 1., 0.18)))
                .cursor_pointer()
                // Keep a press here from starting a window drag.
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    // Popped out: bring its window forward instead.
                    if this.terminals.read(cx).is_popped()
                        && let Some(popout) = this.popout
                    {
                        let _ = popout.update(cx, |_, window, _| window.activate_window());
                        return;
                    }
                    this.terminals
                        .update(cx, |panel, cx| panel.toggle(window, cx));
                }))
                .child(Icon::new(IconName::SquareTerminal).size(px(14.)))
                .child(format!("Terminals ({count})")),
        )
    }

    /// The page, with the terminal panel below or beside it when open. The
    /// edge between them can be dragged.
    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let page = match (self.page, &self.detail) {
            (Page::Images, _) => self.images_page.clone().into_any_element(),
            (Page::Volumes, _) => self.volumes_page.clone().into_any_element(),
            (Page::Networks, _) => self.networks_page.clone().into_any_element(),
            (Page::Settings, _) => self.settings_page.clone().into_any_element(),
            (Page::Containers, Some(detail)) => detail.clone().into_any_element(),
            (Page::Containers, None) => self.containers_page.clone().into_any_element(),
        };
        let panel = self.terminals.read(cx);
        if !panel.is_open() {
            return page;
        }
        if panel.is_maximized() {
            return self.terminals.clone().into_any_element();
        }
        let terminals = self.terminals.clone();
        match panel.dock() {
            Dock::Bottom => v_resizable("bottom-split")
                .with_state(&self.bottom_split)
                .child(resizable_panel().child(page))
                .child(
                    // `fixed` keeps the panel's height when the window
                    // resizes; the page takes the difference.
                    resizable_panel()
                        .size(px(320.))
                        .size_range(px(140.)..px(10_000.))
                        .fixed()
                        .child(terminals),
                )
                .into_any_element(),
            Dock::Right => h_resizable("right-split")
                .with_state(&self.right_split)
                .child(resizable_panel().child(page))
                .child(
                    resizable_panel()
                        .size(px(560.))
                        .size_range(px(320.)..px(10_000.))
                        .fixed()
                        .child(terminals),
                )
                .into_any_element(),
        }
    }

    /// A pill with the engine's state and endpoint.
    fn render_engine_status(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let list = self.containers.read(cx).list();
        let (label, color) = match list.connection() {
            Connection::Connecting => ("Connecting", theme.warning),
            Connection::Connected => ("Engine running", theme.success),
            Connection::Failed { .. } => ("Engine unreachable", theme.danger),
        };
        let endpoint = list.endpoint().map(ToString::to_string);

        h_flex()
            .gap_2()
            .px_3()
            .py_1()
            .rounded_full()
            .border_1()
            .border_color(hsla(0., 0., 1., 0.14))
            .child(div().size(px(8.)).rounded_full().bg(color))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            )
            .when_some(endpoint, |pill, endpoint| {
                pill.child(
                    div()
                        .text_xs()
                        .font_family(MONO_FONT)
                        .text_color(banner_muted())
                        .child(endpoint),
                )
            })
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let menu =
            SidebarMenu::new()
                .child(
                    SidebarMenuItem::new("Containers")
                        .icon(IconName::Container)
                        .active(self.page == Page::Containers)
                        // Also the way back from a container's page.
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_detail(cx);
                            this.show_page(Page::Containers, window, cx);
                        })),
                )
                .child(
                    SidebarMenuItem::new("Images")
                        .icon(IconName::Package)
                        .active(self.page == Page::Images)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_page(Page::Images, window, cx)
                        })),
                )
                .child(
                    SidebarMenuItem::new("Volumes")
                        .icon(IconName::HardDrive)
                        .active(self.page == Page::Volumes)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_page(Page::Volumes, window, cx)
                        })),
                )
                .child(
                    SidebarMenuItem::new("Networks")
                        .icon(IconName::Network)
                        .active(self.page == Page::Networks)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_page(Page::Networks, window, cx)
                        })),
                );

        let version = div()
            .px_2()
            .text_xs()
            .font_family(MONO_FONT)
            .text_color(cx.theme().muted_foreground)
            .child(concat!("tugboat ", env!("CARGO_PKG_VERSION")));

        Sidebar::new("sidebar")
            .collapsible(false)
            .w(px(220.))
            .pt_3()
            .footer(version)
            .child(menu)
    }
}

/// Window buttons for one side of the banner, in the order the desktop
/// lists them, in white for the black banner. They do not imitate any
/// desktop's buttons. The window manager says which it supports; a tiling
/// compositor may offer only close.
fn window_controls(window: &Window, side: &[Option<WindowButton>]) -> impl IntoElement {
    let supported = window.window_controls();
    let maximized = window.is_maximized();
    let controls = side
        .iter()
        .flatten()
        .copied()
        .filter(|control| match control {
            WindowButton::Minimize => supported.minimize,
            WindowButton::Maximize => supported.maximize,
            WindowButton::Close => true,
        });

    h_flex()
        .h_full()
        .flex_none()
        .children(controls.map(|control| {
            window_button(control, maximized).on_click(move |_, window, _| match control {
                WindowButton::Minimize => window.minimize_window(),
                WindowButton::Maximize => window.zoom_window(),
                WindowButton::Close => window.remove_window(),
            })
        }))
}

/// One full-height button: a light glyph that brightens on hover, on a
/// faint highlight, red for close.
fn window_button(control: WindowButton, maximized: bool) -> Stateful<Div> {
    let (icon, close) = match control {
        WindowButton::Minimize => (IconName::WindowMinimize, false),
        WindowButton::Maximize if maximized => (IconName::WindowRestore, false),
        WindowButton::Maximize => (IconName::WindowMaximize, false),
        WindowButton::Close => (IconName::WindowClose, true),
    };
    div()
        .id(control.id())
        .flex()
        .items_center()
        .justify_center()
        .w(px(46.))
        .h_full()
        .text_color(banner_muted())
        .hover(move |style| {
            style
                .bg(if close {
                    hsla(0., 0.72, 0.5, 1.)
                } else {
                    hsla(0., 0., 1., 0.1)
                })
                .text_color(banner_foreground())
        })
        // Keep a press on a button from starting a window drag.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .child(Icon::new(icon).size(px(16.)))
}

impl Render for TugboatWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The Containers page follows its containers' CPU and memory only
        // while its list is on screen. Checked here, where every change of
        // page or container page ends up, and passed on when it changes.
        let shown = self.page == Page::Containers && self.detail.is_none();
        if shown != self.containers_shown {
            self.containers_shown = shown;
            self.containers_page
                .update(cx, |page, cx| page.set_shown(shown, cx));
        }
        // `cx.theme()` reads the global theme that gpui-component and gpui-cn
        // share, so this view follows light and dark mode with the widgets.
        let theme = cx.theme();
        let (background, foreground) = (theme.background, theme.foreground);
        // The key context and actions for the window's shortcuts. Every
        // page's focus sits inside this element, so they reach it from
        // anywhere but a terminal.
        v_flex()
            .size_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ShowContainers, window, cx| {
                this.show_page(Page::Containers, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowImages, window, cx| {
                this.show_page(Page::Images, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowVolumes, window, cx| {
                this.show_page(Page::Volumes, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowNetworks, window, cx| {
                this.show_page(Page::Networks, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| {
                this.show_page(Page::Settings, window, cx)
            }))
            .on_action(cx.listener(Self::focus_search))
            .on_action(cx.listener(Self::go_back))
            .on_action(
                cx.listener(|this, _: &LeaveTerminal, window, cx| this.focus_page(window, cx)),
            )
            .bg(background)
            .text_color(foreground)
            .child(self.render_banner(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.render_content(cx)),
                    ),
            )
    }
}

/// The terminal panel in a window of its own.
///
/// The panel entity is the same one the main window docks: its tabs and
/// shells move with it. Only one window draws it at a time.
pub struct TerminalWindow {
    panel: Entity<TerminalPanel>,
}

impl TerminalWindow {
    fn new(panel: Entity<TerminalPanel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        panel.update(cx, |panel, cx| panel.set_popped(true, window, cx));
        // Closing this window docks the panel again; the shells stay.
        let docking = panel.clone();
        window.on_window_should_close(cx, move |window, cx| {
            docking.update(cx, |panel, cx| panel.set_popped(false, window, cx));
            true
        });
        // Render again when the panel changes, such as its tabs.
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        Self { panel }
    }
}

impl Render for TerminalWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.panel.clone())
    }
}
