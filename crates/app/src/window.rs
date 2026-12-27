//! The main window: a sidebar of pages and the current page.

use gpui_kit::assets::IconName;
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::*;

use crate::containers::{Connection, ContainersState};
use crate::containers_page::ContainersPage;

/// The root view of the main window.
///
/// In GPUI a *view* is any type that implements [`Render`]. It lives inside an
/// [`Entity`], a handle to state owned by the [`App`]. GPUI calls `render`
/// whenever the entity is marked dirty (with `cx.notify()`) and builds a fresh
/// tree of elements from it each frame; the view itself is long-lived.
pub struct TugboatWindow {
    /// The live container list and the connection status, shared by the
    /// pages and the sidebar's engine status.
    containers: Entity<ContainersState>,
    containers_page: Entity<ContainersPage>,
}

impl TugboatWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Child entities are created with `cx.new`. Each owns its own state
        // and can notify on its own; the window holds handles to them.
        let containers = cx.new(ContainersState::new);
        let containers_page = cx.new(|cx| ContainersPage::new(containers.clone(), window, cx));

        // The sidebar's footer shows the connection, so render again when it
        // changes.
        cx.observe(&containers, |_, _, cx| cx.notify()).detach();

        Self {
            containers,
            containers_page,
        }
    }

    fn render_sidebar(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let header = h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .child(Icon::new(IconName::Ship).text_color(theme.primary))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Tugboat"),
            );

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

        Sidebar::new("sidebar")
            .collapsible(false)
            .w(px(220.))
            .header(header)
            .footer(self.render_engine_status(cx))
            .child(menu)
    }

    /// The engine's state and endpoint, at the bottom of the sidebar.
    fn render_engine_status(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let list = self.containers.read(cx).list();
        let (label, color) = match list.connection() {
            Connection::Connecting => ("Connecting…", theme.warning),
            Connection::Connected => ("Engine running", theme.success),
            Connection::Failed { .. } => ("Engine unreachable", theme.danger),
        };
        let endpoint = list.endpoint().map(ToString::to_string).unwrap_or_default();

        v_flex()
            .w_full()
            .gap_1()
            .px_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().size(px(8.)).rounded_full().bg(color))
                    .child(div().text_sm().child(label)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(endpoint),
            )
    }
}

impl Render for TugboatWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `cx.theme()` reads the global theme that gpui-component and gpui-cn
        // share, so this view follows light and dark mode with the widgets.
        let theme = cx.theme();
        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.containers_page.clone()),
            )
    }
}
