//! Tugboat: GPUI views, state and the terminal adapter.

mod container_table;
mod containers;
mod runtime;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::table::{DataTable, TableState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use tugboat_engine::ConnectError;

use crate::container_table::ContainerTable;
use crate::containers::{Connection, ContainersState};
use crate::runtime::Tokio;

/// The root view of the main window.
///
/// In GPUI a *view* is any type that implements [`Render`]. It lives inside an
/// [`Entity`], a handle to state owned by the [`App`]. GPUI calls `render`
/// whenever the entity is marked dirty (with `cx.notify()`) and builds a fresh
/// tree of elements from it each frame; the view itself is long-lived.
struct TugboatWindow {
    /// The live container list and the connection status.
    containers: Entity<ContainersState>,
    /// The table's state: scroll position, selection and column widths, plus
    /// the delegate that supplies the rows.
    table: Entity<TableState<ContainerTable>>,
}

impl TugboatWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Child entities are created with `cx.new`. Each owns its own state
        // and can notify on its own; the window holds handles to them.
        let containers = cx.new(ContainersState::new);
        let table =
            cx.new(|cx| TableState::new(ContainerTable::new(containers.clone()), window, cx));

        // When the list changes, render this view again (the header and the
        // failure screens read it), and tell the table, whose delegate reads
        // the same entity, that its rows changed. `detach` keeps the
        // subscription alive for as long as both entities live.
        cx.observe(&containers, |this, _, cx| {
            this.table.update(cx, |_, cx| cx.notify());
            cx.notify();
        })
        .detach();

        Self { containers, table }
    }

    /// The bar at the top: the app name and the endpoint in use.
    fn render_header(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let list = self.containers.read(cx).list();
        let status = match list.connection() {
            Connection::Connecting => "connecting…".to_owned(),
            Connection::Connected => format!("{} containers", list.containers().len()),
            Connection::Failed { .. } => "disconnected".to_owned(),
        };
        let endpoint = list.endpoint().map(ToString::to_string).unwrap_or_default();

        h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Tugboat"))
            .child(div().text_color(theme.muted_foreground).child(endpoint))
            .child(div().flex_1())
            .child(div().text_color(theme.muted_foreground).child(status))
    }

    /// What fills the rest of the window, depending on the connection.
    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.containers.read(cx).list();
        match list.connection() {
            Connection::Connecting => centered_message("Connecting to Docker…", None, cx),
            Connection::Connected if list.containers().is_empty() => centered_message(
                "No containers",
                Some("Containers you create, for example with `docker run`, appear here.".into()),
                cx,
            ),
            Connection::Connected => DataTable::new(&self.table).stripe(true).into_any_element(),
            Connection::Failed { error, .. } => {
                let host = list.endpoint().map(|e| e.host.clone()).unwrap_or_default();
                let (title, detail) = describe_failure(error, &host);
                self.render_failure(title, detail, cx)
            }
        }
    }

    fn render_failure(
        &self,
        title: SharedString,
        detail: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(560.))
                    .text_center()
                    .text_color(theme.muted_foreground)
                    .child(detail),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Tugboat keeps retrying in the background."),
            )
            .child(
                // `cx.listener` turns a method-like closure into an event
                // handler: GPUI calls it with `&mut self` of this view.
                Button::new("retry")
                    .primary()
                    .label("Retry now")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.containers.update(cx, |state, cx| state.retry(cx));
                    })),
            )
            .into_any_element()
    }
}

impl Render for TugboatWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `cx.theme()` reads the global theme that gpui-component and gpui-cn
        // share, so this view follows light and dark mode with the widgets.
        let theme = cx.theme();
        let (background, foreground) = (theme.background, theme.foreground);

        // `flex_1` lets the body grow into the space under the header, and
        // `min_h_0` lets it shrink below its content's height, so the table
        // scrolls instead of overflowing the window.
        v_flex()
            .size_full()
            .bg(background)
            .text_color(foreground)
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().child(self.render_body(cx)))
    }
}

/// A title, and optionally a line of detail, in the middle of the body.
fn centered_message(title: &'static str, detail: Option<SharedString>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .child(div().text_lg().child(title))
        .children(detail.map(|detail| div().text_color(theme.muted_foreground).child(detail)))
        .into_any_element()
}

/// A title and an explanation for each way connecting can fail.
fn describe_failure(error: &ConnectError, host: &str) -> (SharedString, SharedString) {
    let (title, detail) = match error {
        ConnectError::ContextNotFound { name } => (
            "Docker context not found".to_owned(),
            format!(
                "The Docker context `{name}` is selected, by DOCKER_CONTEXT or \
                 `docker context use`, but it does not exist. Run `docker context ls` \
                 to see the contexts, or `docker context use default`."
            ),
        ),
        ConnectError::EngineNotRunning => (
            "The Docker Engine is not running".to_owned(),
            format!(
                "Nothing is answering at {host}. Start the engine, for example with \
                 `sudo systemctl start docker`, or `systemctl --user start docker` \
                 for rootless Docker."
            ),
        ),
        ConnectError::PermissionDenied => (
            "Permission denied on the Docker socket".to_owned(),
            format!(
                "Your user may not open {host}. Use rootless Docker, or ask an \
                 administrator to add you to the `docker` group and log in again; \
                 note that group membership is equivalent to root access. Tugboat \
                 never asks for root."
            ),
        ),
        ConnectError::UnsupportedEndpoint { host } => (
            "This endpoint is not supported yet".to_owned(),
            format!(
                "Tugboat cannot connect to SSH or TLS endpoints yet ({host}). To \
                 manage the local engine, start Tugboat with DOCKER_CONTEXT=default."
            ),
        ),
        ConnectError::Other(message) => ("Cannot connect to Docker".to_owned(), message.clone()),
    };
    (title.into(), detail.into())
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|ctx| {
            // `gpui_kit::init` already runs `gpui_kit::component::init` when
            // the `component` feature is on, so it is not called again here.
            gpui_kit::init(ctx);
            gpui_cn::init(ctx); // last, so it owns the shared theme

            if let Err(error) = Tokio::init(ctx) {
                eprintln!("tugboat: failed to start the async runtime: {error}");
                ctx.quit();
                return;
            }

            // GPUI keeps running after its last window closes; quit then.
            ctx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(1100.), px(700.)), ctx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Tugboat".into()),
                    ..Default::default()
                }),
                // The Wayland app id, which compositors use to match the
                // window to its desktop entry and icon.
                app_id: Some("tugboat".into()),
                ..Default::default()
            };

            if let Err(error) = gpui_kit::open_window(options, ctx, |window, cx| {
                cx.new(|cx| TugboatWindow::new(window, cx))
            }) {
                eprintln!("tugboat: failed to open the main window: {error:#}");
                ctx.quit();
            }

            ctx.activate(true);
        });
}
