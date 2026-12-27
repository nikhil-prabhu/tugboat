//! The main window: the black banner, a sidebar of pages and the current
//! page.

use gpui_kit::assets::IconName;
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, InteractiveElementExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::containers::{Connection, ContainersState};
use crate::containers_page::ContainersPage;
use crate::theme::MONO_FONT;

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
    /// Set while the left button is held on the banner; the next mouse move
    /// then starts moving the window. Waiting for a move keeps a plain click
    /// or double click from turning into a drag.
    drag_pending: bool,
}

impl TugboatWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Child entities are created with `cx.new`. Each owns its own state
        // and can notify on its own; the window holds handles to them.
        let containers = cx.new(ContainersState::new);
        let containers_page = cx.new(|cx| ContainersPage::new(containers.clone(), window, cx));

        // The banner shows the connection, so render again when it changes.
        cx.observe(&containers, |_, _, cx| cx.notify()).detach();

        Self {
            containers,
            containers_page,
            drag_pending: false,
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
            .child(self.render_engine_status(cx))
            .when(client_decorated, |banner| {
                banner.child(window_controls(window, &layout.right))
            })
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

    fn render_sidebar(&self, cx: &App) -> impl IntoElement {
        // Pages still to come are shown, greyed out, so the layout is settled.
        let soon = |label: &'static str, icon: IconName| {
            SidebarMenuItem::new(label)
                .icon(icon)
                .disable(true)
                .suffix(|_, cx| {
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("soon")
                })
        };
        let menu = SidebarMenu::new()
            .child(
                SidebarMenuItem::new("Containers")
                    .icon(IconName::Container)
                    .active(true),
            )
            .child(soon("Images", IconName::Layers))
            .child(soon("Volumes", IconName::HardDrive))
            .child(soon("Networks", IconName::Network));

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
        // `cx.theme()` reads the global theme that gpui-component and gpui-cn
        // share, so this view follows light and dark mode with the widgets.
        let theme = cx.theme();
        let (background, foreground) = (theme.background, theme.foreground);
        v_flex()
            .size_full()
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
                            .child(self.containers_page.clone()),
                    ),
            )
    }
}
