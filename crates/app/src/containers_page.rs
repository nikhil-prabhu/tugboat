//! The Containers page: a heading with counts, search, the running-only
//! switch, actions on checked containers and the list, or a screen that
//! explains why the engine cannot be reached.

use std::collections::HashSet;
use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::link::Link;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tugboat_engine::{ConnectError, Container, ContainerAction, ContainerState};

use crate::container_actions::{
    self, BULK_ACTIONS, Target, applicable, delete_confirmation, failure_message,
};
use crate::container_table::{
    Col, Filter, ROW_HEIGHT, created_text, is_running, or_dash, published_ports, status_dot,
};
use crate::containers::{ActionsFinished, Connection, ContainersState};
use crate::theme::MONO_FONT;

pub struct ContainersPage {
    containers: Entity<ContainersState>,
    /// The search box's state: its text, cursor and selection. gpui-component
    /// inputs keep this in an entity so it survives re-rendering.
    search: Entity<InputState>,
    filter: Filter,
    /// Indices into the container list of the rows shown, in order.
    visible: Vec<usize>,
    /// Ids of the checked containers. Ids, not row numbers, so a check
    /// stays on its container when rows move.
    checked: HashSet<String>,
}

impl ContainersPage {
    pub fn new(
        containers: Entity<ContainersState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search by name, image, ID or port"));

        // When the list changes, recompute the visible rows and render again.
        // `detach` keeps the subscription for as long as both entities live.
        cx.observe(&containers, |this, _, cx| {
            this.refresh_rows(cx);
            cx.notify();
        })
        .detach();

        // `observe` hears every `notify`; `subscribe` hears typed events an
        // entity emits. The input emits `InputEvent::Change` on each edit.
        cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter.query = search.read(cx).value().to_string();
                this.refresh_rows(cx);
                cx.notify();
            }
        })
        .detach();

        // `subscribe_in` is `subscribe` with the window: notifications are
        // shown in a window, so this handler needs it.
        cx.subscribe_in(
            &containers,
            window,
            |_, _, finished: &ActionsFinished, window, cx| {
                if let Some((title, message)) =
                    failure_message(finished.action, finished.total, &finished.failures)
                {
                    window.push_notification(Notification::error(message).title(title), cx);
                }
            },
        )
        .detach();

        let mut page = Self {
            containers,
            search,
            filter: Filter::default(),
            visible: Vec::new(),
            checked: HashSet::new(),
        };
        page.refresh_rows(cx);
        page
    }

    /// Recompute the visible rows. Call it whenever the list or the filter
    /// changes.
    fn refresh_rows(&mut self, cx: &App) {
        let containers = self.containers.read(cx).list().containers();
        self.visible = containers
            .iter()
            .enumerate()
            .filter(|(_, container)| self.filter.matches(container))
            .map(|(ix, _)| ix)
            .collect();
        // Forget checks on containers that are gone.
        let ids: HashSet<&str> = containers.iter().map(|c| c.id.as_str()).collect();
        self.checked.retain(|id| ids.contains(id.as_str()));
    }

    /// The container in visible row `row_ix`.
    fn container<'a>(&self, row_ix: usize, cx: &'a App) -> Option<&'a Container> {
        let ix = *self.visible.get(row_ix)?;
        self.containers.read(cx).list().containers().get(ix)
    }

    /// The checked containers, in list order.
    fn checked_targets(&self, cx: &App) -> Vec<Target> {
        self.containers
            .read(cx)
            .list()
            .containers()
            .iter()
            .filter(|container| self.checked.contains(&container.id))
            .map(Target::from)
            .collect()
    }

    /// Run `action` on `targets`; deleting asks first.
    fn request(
        &mut self,
        action: ContainerAction,
        targets: Vec<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        if action == ContainerAction::Remove {
            confirm_delete(self.containers.clone(), targets, window, cx);
        } else {
            self.containers
                .update(cx, |state, cx| state.perform(action, targets, cx));
        }
    }

    fn visible_ids(&self, cx: &App) -> Vec<String> {
        (0..self.visible.len())
            .filter_map(|row_ix| self.container(row_ix, cx).map(|c| c.id.clone()))
            .collect()
    }

    fn render_heading(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let containers = self.containers.read(cx).list().containers();
        let running = containers.iter().filter(|c| is_running(c.state)).count();
        let stopped = containers.len() - running;

        let count = |value: usize, label: &'static str, marker: AnyElement| {
            h_flex()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .child(marker)
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value.to_string()),
                )
                .child(div().text_color(theme.muted_foreground).child(label))
        };

        h_flex()
            .items_end()
            .justify_between()
            .gap_6()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_3xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Containers"),
                    )
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("Every container on this engine, updated as it changes."),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(count(
                        running,
                        "running",
                        status_dot(ContainerState::Running, cx).into_any_element(),
                    ))
                    .child(count(
                        stopped,
                        "stopped",
                        status_dot(ContainerState::Exited, cx).into_any_element(),
                    ))
                    .child(count(
                        containers.len(),
                        "total",
                        Icon::new(IconName::Container)
                            .text_color(theme.muted_foreground)
                            .into_any_element(),
                    )),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let checked = self.checked.len();

        h_flex()
            .gap_5()
            .child(
                div().w(px(420.)).child(
                    Input::new(&self.search)
                        .prefix(Icon::new(IconName::Search).text_color(muted))
                        .cleanable(true),
                ),
            )
            .child(
                Switch::new("running-only")
                    .checked(self.filter.running_only)
                    .label("Only show running containers")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.filter.running_only = *checked;
                        this.refresh_rows(cx);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .when(checked > 0, |toolbar| {
                let targets = self.checked_targets(cx);
                toolbar
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("{checked} selected")),
                    )
                    .children(BULK_ACTIONS.map(|action| {
                        let applies = applicable(action, &targets);
                        Button::new(("bulk", action as usize))
                            .outline()
                            .small()
                            .icon(action_icon(action, !applies.is_empty(), cx))
                            .label(format!(
                                "{} ({})",
                                container_actions::label(action),
                                applies.len()
                            ))
                            .disabled(applies.is_empty())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.request(action, applies.clone(), window, cx);
                            }))
                    }))
            })
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.containers.read(cx).list();
        match list.connection() {
            Connection::Connecting => notice(
                IconName::Container,
                "Connecting to Docker…".into(),
                None,
                cx,
            ),
            Connection::Connected if self.visible.is_empty() => {
                if self.filter.is_active() {
                    notice(
                        IconName::Search,
                        "No containers match".into(),
                        Some("Try another search, or show stopped containers too.".into()),
                        cx,
                    )
                } else {
                    notice(
                        IconName::Inbox,
                        "No containers yet".into(),
                        Some(
                            "Containers you create, for example with `docker run`, appear here."
                                .into(),
                        ),
                        cx,
                    )
                }
            }
            Connection::Connected => self.render_list(cx),
            Connection::Failed { error, .. } => {
                // Copy what the screen needs, so the borrow of the list ends
                // before rendering borrows `cx` mutably.
                let error = error.clone();
                let host = list.endpoint().map(|e| e.host.clone()).unwrap_or_default();
                self.render_failure(&error, &host, cx)
            }
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let visible_ids = self.visible_ids(cx);
        let all_checked =
            !visible_ids.is_empty() && visible_ids.iter().all(|id| self.checked.contains(id));

        let header = h_flex()
            .flex_none()
            .h(px(40.))
            .px_3()
            .border_b_1()
            .border_color(border)
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(muted)
            .children(Col::ALL.map(|col| {
                let cell = col.cell();
                if col == Col::Check {
                    cell.child(
                        Checkbox::new("check-all")
                            .checked(all_checked)
                            .accessibility_label("Select all shown containers")
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                for id in this.visible_ids(cx) {
                                    if *checked {
                                        this.checked.insert(id);
                                    } else {
                                        this.checked.remove(&id);
                                    }
                                }
                                cx.notify();
                            })),
                    )
                } else {
                    cell.child(col.title())
                }
            }));

        // `uniform_list` is GPUI's virtualised list: it measures one row,
        // then asks only for the rows in view. `cx.processor` turns the
        // closure into one that gets `&mut self` of this page, like
        // `cx.listener` does for events.
        let rows = uniform_list(
            "containers",
            self.visible.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let now = SystemTime::now();
                range
                    .filter_map(|row_ix| this.render_row(row_ix, now, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0();

        v_flex()
            .size_full()
            .child(header)
            .child(rows)
            .into_any_element()
    }

    fn render_row(
        &self,
        row_ix: usize,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let container = self.container(row_ix, cx)?.clone();
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.list_hover);
        let checked = self.checked.contains(&container.id);

        let id = container.id.clone();
        let check = Checkbox::new(("check", row_ix))
            .checked(checked)
            .accessibility_label(format!("Select {}", container.name))
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                if *checked {
                    this.checked.insert(id.clone());
                } else {
                    this.checked.remove(&id);
                }
                cx.notify();
            }));

        // The name, and under it the Compose project when there is one.
        let name = h_flex()
            .gap_3()
            .child(status_dot(container.state, cx))
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(container.name.clone()),
                    )
                    .when_some(container.compose_project.clone(), |cell, project| {
                        cell.child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{project} · compose")),
                        )
                    }),
            );

        let image = match container.image_page.clone() {
            // `Link` opens its `href` in the browser when clicked.
            Some(page) => Link::new(("image", row_ix))
                .href(page)
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().truncate().child(container.image.clone()))
                .into_any_element(),
            None => div()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(container.image.clone())
                .into_any_element(),
        };

        let mono = |text: String| {
            div()
                .truncate()
                .font_family(MONO_FONT)
                .text_sm()
                .child(text)
        };

        // `uniform_list` lays each row out at its content width unless the
        // row asks for the full width; without `w_full` the columns would
        // not line up with the header.
        let row = h_flex()
            .id(("row", row_ix))
            .w_full()
            .h(ROW_HEIGHT)
            .px_3()
            .border_b_1()
            .border_color(border.opacity(0.6))
            .hover(move |style| style.bg(hover))
            .when(checked, |row| row.bg(hover))
            .child(Col::Check.cell().child(check))
            .child(Col::Name.cell().child(name))
            .child(
                Col::Id
                    .cell()
                    .child(mono(container.short_id().to_owned()).text_color(muted)),
            )
            .child(Col::Image.cell().child(image))
            .child(
                Col::Ports
                    .cell()
                    .child(mono(or_dash(published_ports(&container)))),
            )
            .child(
                Col::Status.cell().child(
                    div()
                        .truncate()
                        .text_color(muted)
                        .child(container.status.clone()),
                ),
            )
            .child(
                Col::Created
                    .cell()
                    .child(div().text_color(muted).child(created_text(&container, now))),
            )
            .child(
                Col::Actions
                    .cell()
                    .child(self.render_actions(row_ix, &container, cx)),
            );
        Some(row.into_any_element())
    }

    /// The row's buttons: the main action (start, stop or unpause), a menu
    /// with the others, and delete. While an action runs on the container,
    /// the main button spins and all of them are disabled.
    fn render_actions(
        &self,
        row_ix: usize,
        container: &Container,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target = Target::from(container);
        let busy = self.containers.read(cx).pending(&container.id).is_some();
        // An empty slot keeps the buttons in the same place on every row.
        let slot = || div().size(px(28.)).flex_none();

        let primary = match container_actions::primary(container.state) {
            Some(action) => {
                let target = target.clone();
                Button::new(("primary", row_ix))
                    .ghost()
                    .small()
                    .icon(action_icon(action, !busy, cx))
                    .tooltip(container_actions::label(action))
                    .loading(busy)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request(action, vec![target.clone()], window, cx);
                    }))
                    .into_any_element()
            }
            None => slot().into_any_element(),
        };

        let secondary = container_actions::secondary(container.state);
        let more = if secondary.is_empty() {
            slot().into_any_element()
        } else {
            // The menu is built when it opens, in the menu's own context, so
            // it holds the containers entity rather than this page.
            let containers = self.containers.clone();
            let target = target.clone();
            Button::new(("more", row_ix))
                .ghost()
                .small()
                .icon(IconName::EllipsisVertical)
                .tooltip("More actions")
                .disabled(busy)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    secondary.iter().fold(menu, |menu, &action| {
                        let containers = containers.clone();
                        let target = target.clone();
                        menu.item(
                            PopupMenuItem::new(container_actions::label(action))
                                .icon(Icon::new(container_actions::icon(action)))
                                .on_click(move |_, _, cx| {
                                    containers.update(cx, |state, cx| {
                                        state.perform(action, vec![target.clone()], cx)
                                    });
                                }),
                        )
                    })
                })
                .into_any_element()
        };

        let delete = Button::new(("delete", row_ix))
            .ghost()
            .small()
            .icon(IconName::Trash)
            .tooltip("Delete")
            .disabled(busy || !ContainerAction::Remove.is_available(container.state))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.request(ContainerAction::Remove, vec![target.clone()], window, cx);
            }));

        h_flex().gap_1().child(primary).child(more).child(delete)
    }

    fn render_failure(
        &self,
        error: &ConnectError,
        host: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, detail) = describe_failure(error, host);
        let icon = match error {
            ConnectError::EngineNotRunning => IconName::Unplug,
            _ => IconName::CircleAlert,
        };
        let retry = Button::new("retry")
            .primary()
            .label("Retry now")
            .on_click(cx.listener(|this, _, _, cx| {
                this.containers.update(cx, |state, cx| state.retry(cx));
            }));
        let muted = cx.theme().muted_foreground;
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(notice_icon(icon, cx))
            .child(div().text_xl().font_weight(FontWeight::BOLD).child(title))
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
            .child(div().pt_2().child(retry))
            .into_any_element()
    }
}

impl Render for ContainersPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `flex_1` with `min_h_0` lets the body take the height left under the
        // heading and toolbar, and shrink below its content, so the list
        // scrolls instead of overflowing the window.
        v_flex()
            .size_full()
            .px_8()
            .pt_7()
            .pb_4()
            .gap_6()
            .child(self.render_heading(cx))
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(self.render_body(cx)))
    }
}

/// An action's icon. Start and unpause are green and stop is red, the
/// status colours of what they lead to, so the main buttons read at a
/// glance; the rest stay in the text colour. A disabled button greys only
/// its text, so a disabled button's icon is left uncoloured to grey with it.
fn action_icon(action: ContainerAction, enabled: bool, cx: &App) -> Icon {
    let theme = cx.theme();
    let icon = Icon::new(container_actions::icon(action));
    if !enabled {
        return icon;
    }
    match action {
        ContainerAction::Start | ContainerAction::Unpause => icon.text_color(theme.success),
        ContainerAction::Stop => icon.text_color(theme.danger),
        _ => icon,
    }
}

/// Ask before deleting `targets`, naming each, then delete them.
fn confirm_delete(
    containers: Entity<ContainersState>,
    targets: Vec<Target>,
    window: &mut Window,
    cx: &mut App,
) {
    let confirmation = delete_confirmation(&targets);
    // The builder runs on every render of the dialog, hence the clones.
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let muted = cx.theme().muted_foreground;
        let containers = containers.clone();
        let targets = targets.clone();
        alert
            .confirm()
            .width(px(460.))
            .title(confirmation.title.clone())
            .child(
                v_flex()
                    .gap_3()
                    .child(v_flex().gap_0p5().children(
                        confirmation.names.iter().map(|name| {
                            div().font_weight(FontWeight::SEMIBOLD).child(name.clone())
                        }),
                    ))
                    .children(
                        confirmation
                            .notes
                            .iter()
                            .map(|note| div().text_sm().text_color(muted).child(note.clone())),
                    ),
            )
            .button_props(
                DialogButtonProps::default()
                    .ok_text("Delete")
                    .ok_variant(ButtonVariant::Danger)
                    .cancel_text("Cancel"),
            )
            .on_ok(move |_, _, cx| {
                let targets = targets.clone();
                containers.update(cx, |state, cx| {
                    state.perform(ContainerAction::Remove, targets, cx)
                });
                true
            })
    });
}

/// An icon in a soft circle, for empty and error states.
fn notice_icon(icon: IconName, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(56.))
        .rounded_full()
        .bg(theme.secondary)
        .child(
            Icon::new(icon)
                .size(px(24.))
                .text_color(theme.muted_foreground),
        )
}

/// An icon, a title and an optional line of detail, centred in the body.
fn notice(
    icon: IconName,
    title: SharedString,
    detail: Option<SharedString>,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .child(notice_icon(icon, cx))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .children(detail.map(|detail| div().text_color(muted).child(detail)))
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
