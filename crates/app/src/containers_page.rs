//! The Containers page: title, search, the running-only switch and the
//! table, or a screen that explains why the engine cannot be reached.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::table::{DataTable, TableState};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tugboat_engine::ConnectError;

use crate::container_table::{ContainerTable, Filter};
use crate::containers::{Connection, ContainersState};

pub struct ContainersPage {
    containers: Entity<ContainersState>,
    table: Entity<TableState<ContainerTable>>,
    /// The search box's state: its text, cursor and selection. gpui-component
    /// inputs keep this in an entity so it survives re-rendering.
    search: Entity<InputState>,
}

impl ContainersPage {
    pub fn new(
        containers: Entity<ContainersState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let table = cx.new(|cx| {
            let delegate = ContainerTable::new(containers.clone(), cx);
            TableState::new(delegate, window, cx)
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));

        // When the list changes, recompute the visible rows and render this
        // page and the table again. `detach` keeps the subscription for as
        // long as both entities live.
        cx.observe(&containers, |this, _, cx| {
            this.table.update(cx, |table, cx| {
                table.delegate_mut().refresh_rows(cx);
                cx.notify();
            });
            cx.notify();
        })
        .detach();

        // `observe` hears every `notify`; `subscribe` hears typed events an
        // entity emits. The input emits `InputEvent::Change` on each edit.
        cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let query = search.read(cx).value().to_string();
                this.update_filter(cx, |filter| filter.query = query);
            }
        })
        .detach();

        Self {
            containers,
            table,
            search,
        }
    }

    fn update_filter(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Filter)) {
        self.table.update(cx, |table, cx| {
            let mut filter = table.delegate().filter().clone();
            change(&mut filter);
            table.delegate_mut().set_filter(filter, cx);
            cx.notify();
        });
        cx.notify();
    }

    fn render_heading(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Containers"),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child("All the containers on this engine, updated live."),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let table = self.table.read(cx).delegate();
        let running_only = table.filter().running_only;
        let checked = table.checked_count();
        let muted = cx.theme().muted_foreground;

        h_flex()
            .gap_4()
            .child(
                div().w(px(380.)).child(
                    Input::new(&self.search)
                        .prefix(Icon::new(IconName::Search).text_color(muted))
                        .cleanable(true),
                ),
            )
            .child(
                Switch::new("running-only")
                    .checked(running_only)
                    .label("Only show running containers")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let checked = *checked;
                        this.update_filter(cx, |filter| filter.running_only = checked);
                    })),
            )
            .child(div().flex_1())
            .when(checked > 0, |toolbar| {
                toolbar.child(div().text_color(muted).child(format!("{checked} selected")))
            })
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.containers.read(cx).list();
        match list.connection() {
            Connection::Connecting => h_flex()
                .size_full()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child("Connecting to Docker…")
                .into_any_element(),
            Connection::Connected => DataTable::new(&self.table).into_any_element(),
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
        let muted = cx.theme().muted_foreground;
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
                    .text_color(muted)
                    .child(detail),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("Tugboat keeps retrying in the background."),
            )
            .child(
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

impl Render for ContainersPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `flex_1` with `min_h_0` lets the body take the height left under the
        // heading and toolbar, and shrink below its content, so the table
        // scrolls instead of overflowing the window.
        v_flex()
            .size_full()
            .px_6()
            .pt_5()
            .pb_3()
            .gap_4()
            .child(self.render_heading(cx))
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(self.render_body(cx)))
    }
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
