//! The Volumes page: the engine's volumes with their size and use, a
//! details view for each, and deleting.

use std::collections::HashMap;
use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tugboat_engine::Volume;

use crate::container_table::{ROW_HEIGHT, age_text};
use crate::containers::{Connection, ContainersState};
use crate::containers_page::{OpenContainer, describe_failure, notice, stop_click};
use crate::create_volume;
use crate::list_keys::{
    self, DeleteRow, ListKeys, Motion, OpenRow, SelectFirst, SelectLast, SelectNext,
    SelectPageDown, SelectPageUp, SelectPrev, mark_row,
};
use crate::log_buffer::thousands;
use crate::notices::Notice;
use crate::page_parts::{
    badge, container_link, containers_text, date_text, detail_row, detail_section, detail_value,
    page_heading, pair_rows, sort_title, table_header,
};
use crate::resource_actions::{ResourceActions, Sizes};
use crate::stats_history::bytes;
use crate::theme::MONO_FONT;
use crate::volume_table::{VolumeFilter, VolumeSort, VolumeSortColumn, clicked, volume_rows};

/// The table's columns, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VolumeCol {
    Name,
    Driver,
    Project,
    UsedBy,
    Size,
    Created,
    Actions,
}

impl VolumeCol {
    const ALL: [VolumeCol; 7] = [
        Self::Name,
        Self::Driver,
        Self::Project,
        Self::UsedBy,
        Self::Size,
        Self::Created,
        Self::Actions,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Driver => "Driver",
            Self::Project => "Project",
            Self::UsedBy => "Used by",
            Self::Size => "Size",
            Self::Created => "Created",
            Self::Actions => "",
        }
    }

    fn sort(self) -> Option<VolumeSortColumn> {
        match self {
            Self::Name => Some(VolumeSortColumn::Name),
            Self::Size => Some(VolumeSortColumn::Size),
            Self::Created => Some(VolumeSortColumn::Created),
            _ => None,
        }
    }

    /// A cell sized for this column, as the other tables size theirs.
    fn cell(self) -> Div {
        let (basis, grow, min) = match self {
            Self::Name => (320., 4., 160.),
            Self::Driver => (90., 0., 80.),
            Self::Project => (150., 1., 100.),
            Self::UsedBy => (130., 1., 100.),
            Self::Size => (100., 0., 90.),
            Self::Created => (90., 0., 80.),
            Self::Actions => (44., 0., 44.),
        };
        let cell = div()
            .flex_basis(px(basis))
            .flex_grow(grow)
            .min_w(px(min))
            .overflow_hidden()
            .pr_4();
        if grow == 0. {
            cell.flex_shrink_0()
        } else {
            cell.flex_shrink_1()
        }
    }
}

pub struct VolumesPage {
    containers: Entity<ContainersState>,
    actions: Entity<ResourceActions>,
    search: Entity<InputState>,
    filter: VolumeFilter,
    sort: VolumeSort,
    /// Indices into the volume list of the rows shown, in order.
    rows: Vec<usize>,
    /// The list's focus, scroll position and cursor row.
    keys: ListKeys,
    /// How many containers mount each volume, by name.
    users: HashMap<String, usize>,
    /// The volume whose details are shown in place of the list, by name.
    open: Option<String>,
}

// A click on a container in a volume's details opens that container.
impl EventEmitter<OpenContainer> for VolumesPage {}

impl VolumesPage {
    pub fn new(
        containers: Entity<ContainersState>,
        actions: Entity<ResourceActions>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search by name, driver or project"));
        cx.observe_in(&containers, window, |this, _, window, cx| {
            this.refresh_rows(cx);
            this.close_if_gone(window, cx);
            cx.notify();
        })
        .detach();
        // New sizes can reorder the rows.
        cx.observe(&actions, |this, _, cx| {
            this.refresh_rows(cx);
            cx.notify();
        })
        .detach();
        // Enter in the search box moves to the list, at its first row.
        cx.subscribe_in(
            &search,
            window,
            |this, search, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.filter.query = search.read(cx).value().to_string();
                    this.refresh_rows(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.focus_list(window, cx),
                _ => {}
            },
        )
        .detach();

        let keys = ListKeys::watched(window, cx);
        let mut page = Self {
            containers,
            actions,
            search,
            filter: VolumeFilter::default(),
            sort: VolumeSort::default(),
            rows: Vec::new(),
            keys,
            users: HashMap::new(),
            open: None,
        };
        page.refresh_rows(cx);
        page
    }

    /// The page was opened: measure the volumes again.
    pub fn opened(&mut self, cx: &mut Context<Self>) {
        self.actions
            .update(cx, |actions, cx| actions.load_sizes(cx));
    }

    fn refresh_rows(&mut self, cx: &App) {
        let list = self.containers.read(cx).list();
        self.users = list
            .volumes()
            .iter()
            .map(|volume| (volume.name.clone(), list.volume_users(&volume.name).count()))
            .collect();
        let users = &self.users;
        self.rows = volume_rows(
            list.volumes(),
            |volume| users.get(&volume.name).copied().unwrap_or_default(),
            self.actions.read(cx).sizes(),
            &self.filter,
            self.sort,
        );
        let volumes = self.containers.read(cx).list().volumes();
        let keys: Vec<&str> = self
            .rows
            .iter()
            .map(|&ix| volumes.get(ix).map_or("", |item| item.name.as_str()))
            .collect();
        self.keys.follow(&keys);
    }

    /// Open the cursor's volume's details.
    fn open_row(&mut self, _: &OpenRow, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.keys.cursor.row().and_then(|row| self.volume(row, cx)) {
            self.open = Some(item.name.clone());
            cx.notify();
        }
    }

    /// Whether details are shown in place of the list.
    pub fn has_details(&self) -> bool {
        self.open.is_some()
    }

    /// Back from the details to the list.
    fn close_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            self.focus_list(window, cx);
        }
    }

    fn row_key(&self, row: usize, cx: &App) -> String {
        self.volume(row, cx)
            .map(|item| item.name.clone())
            .unwrap_or_default()
    }

    /// Give the list the keyboard.
    pub fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keys.focus.focus(window, cx);
        cx.notify();
    }

    /// Escape: from the search box to the list; then back from details.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .search
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
        {
            self.focus_list(window, cx);
            return;
        }
        self.close_details(window, cx);
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    fn step(&mut self, motion: Motion, cx: &mut Context<Self>) {
        if let Some(row) = self.keys.step(motion, self.rows.len()) {
            let key = self.row_key(row, cx);
            self.keys.cursor.set(row, key);
            cx.notify();
        }
    }

    /// Delete the cursor's volume, unless its Delete button is disabled.
    fn delete_row(&mut self, _: &DeleteRow, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self
            .keys
            .cursor
            .row()
            .and_then(|row| self.volume(row, cx))
            .cloned()
        else {
            return;
        };
        if self.users.get(&item.name).copied().unwrap_or_default() == 0
            && !self.actions.read(cx).is_removing_volume(&item.name)
        {
            self.confirm_delete(item, window, cx);
        }
    }

    /// Back to the list when the open volume is deleted.
    fn close_if_gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = &self.open else {
            return;
        };
        let list = self.containers.read(cx).list();
        // A failed connection empties the list, so only a connected list
        // without the volume means it was deleted.
        if *list.connection() == Connection::Connected
            && !list.volumes().iter().any(|volume| volume.name == *name)
        {
            let short: String = name.chars().take(24).collect();
            let message = format!("The volume {short} was deleted.");
            window.push_notification(Notification::info(message), cx);
            self.open = None;
        }
    }

    fn volume<'a>(&self, row: usize, cx: &'a App) -> Option<&'a Volume> {
        let ix = *self.rows.get(row)?;
        self.containers.read(cx).list().volumes().get(ix)
    }

    fn size_text(&self, name: &str, cx: &App) -> String {
        let actions = self.actions.read(cx);
        match (actions.sizes().get(name), actions.sizes_state()) {
            (Some(size), _) => bytes(*size as f64),
            (None, Sizes::Loading) => "…".to_owned(),
            (None, _) => "—".to_owned(),
        }
    }

    fn render_heading(&self, cx: &App) -> impl IntoElement {
        let list = self.containers.read(cx).list();
        let actions = self.actions.read(cx);
        let total: u64 = list
            .volumes()
            .iter()
            .filter_map(|volume| actions.sizes().get(&volume.name))
            .sum();
        let total = match actions.sizes_state() {
            Sizes::Loading if actions.sizes().is_empty() => "…".to_owned(),
            Sizes::NotLoaded | Sizes::Failed(_) if actions.sizes().is_empty() => "—".to_owned(),
            _ => bytes(total as f64),
        };
        let unused = self.users.values().filter(|users| **users == 0).count();
        page_heading(
            "Volumes",
            "Data that outlives containers, updated as it changes.",
            vec![
                (thousands(list.volumes().len()), "volumes"),
                (total, "in all"),
                (thousands(unused), "unused"),
            ],
            cx,
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let sizes_state = self.actions.read(cx).sizes_state().clone();
        let loading = sizes_state == Sizes::Loading;
        let tooltip = match &sizes_state {
            Sizes::Failed(message) => format!("Couldn't measure the volumes: {message}"),
            _ => "Docker measures every volume, which can take a while".to_owned(),
        };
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
                Switch::new("unused-volumes")
                    .checked(self.filter.unused_only)
                    .label("Only show unused volumes")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.filter.unused_only = *checked;
                        this.refresh_rows(cx);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                Button::new("refresh-sizes")
                    .outline()
                    .small()
                    .icon(if matches!(sizes_state, Sizes::Failed(_)) {
                        IconName::CircleAlert
                    } else {
                        IconName::RotateCw
                    })
                    .label(if loading {
                        "Measuring…"
                    } else {
                        "Refresh sizes"
                    })
                    .tooltip(tooltip)
                    .loading(loading)
                    .disabled(loading)
                    .on_click(cx.listener(|this, _, _, cx| this.opened(cx))),
            )
            .child(
                Button::new("create-volume")
                    .primary()
                    .small()
                    .icon(IconName::Plus)
                    .label("Create volume")
                    .on_click(cx.listener(|this, _, window, cx| this.open_create(window, cx))),
            )
    }

    /// Open the "Create a volume" dialog. Once Docker has made the volume,
    /// the list's cursor moves to it as soon as the watch lists it.
    fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        create_volume::open(
            self.containers.clone(),
            window,
            cx,
            move |created, window, cx| {
                let name = created.0.clone();
                Notice::Info {
                    title: "Volume created".to_owned(),
                    message: name.clone(),
                }
                .show(window, cx);
                let _ = page.update(cx, |page, cx| {
                    page.keys.select_when_listed(name);
                    page.refresh_rows(cx);
                    page.focus_list(window, cx);
                });
            },
        );
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.containers.read(cx).list();
        match list.connection() {
            Connection::Connecting => notice(
                IconName::HardDrive,
                "Connecting to Docker…".into(),
                None,
                cx,
            ),
            Connection::Failed { error, .. } => {
                let host = list.endpoint().map(|e| e.host.clone()).unwrap_or_default();
                let (title, detail) = describe_failure(error, &host);
                notice(IconName::Unplug, title, Some(detail), cx)
            }
            Connection::Connected if self.rows.is_empty() => {
                if self.filter.is_active() {
                    notice(
                        IconName::Search,
                        "No volumes match".into(),
                        Some("Try another search, or show used volumes too.".into()),
                        cx,
                    )
                } else {
                    notice(
                        IconName::HardDrive,
                        "No volumes".into(),
                        Some("Containers create them when they need to keep data.".into()),
                        cx,
                    )
                }
            }
            Connection::Connected => self.render_list(cx),
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let header = table_header(cx).children(VolumeCol::ALL.map(|col| {
            let cell = col.cell();
            let Some(column) = col.sort() else {
                return cell.child(col.title());
            };
            cell.child(
                sort_title(
                    ("volume-sort", col as usize),
                    col.title(),
                    self.sort.column == column,
                    self.sort.descending,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sort = clicked(this.sort, column);
                    this.refresh_rows(cx);
                    cx.notify();
                })),
            )
        }));

        let rows = uniform_list(
            "volumes",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let now = SystemTime::now();
                range
                    .filter_map(|row| {
                        let cursor = this.keys.shows_cursor(row);
                        let element = this.render_row(row, now, cx)?;
                        Some(mark_row(element, cursor, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.keys.scroll)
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
        row: usize,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let volume = self.volume(row, cx)?.clone();
        let users = self.users.get(&volume.name).copied().unwrap_or_default();
        let removing = self.actions.read(cx).is_removing_volume(&volume.name);
        let size = self.size_text(&volume.name, cx);
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.list_hover);

        let name = h_flex()
            .gap_2()
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(volume.anonymous, |name| {
                        name.font_family(MONO_FONT).text_color(muted)
                    })
                    .child(volume.short_name().to_owned()),
            )
            .when(volume.anonymous, |name| name.child(badge("anonymous", cx)));
        let muted_text = |text: String| div().truncate().text_color(muted).child(text);

        let delete = Button::new(("delete-volume", row))
            .ghost()
            .small()
            .icon(IconName::Trash)
            .tooltip(match users {
                0 => "Delete".to_owned(),
                n => format!("Used by {}; delete those first", containers_text(n)),
            })
            .loading(removing)
            .disabled(removing || users > 0)
            .on_click(cx.listener({
                let volume = volume.clone();
                move |this, _, window, cx| this.confirm_delete(volume.clone(), window, cx)
            }));

        let open = volume.name.clone();
        let row = h_flex()
            .id(("volume-row", row))
            .w_full()
            .h(ROW_HEIGHT)
            .px_3()
            .border_b_1()
            .border_color(border.opacity(0.6))
            .hover(move |style| style.bg(hover))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                let key = this.row_key(row, cx);
                this.keys.cursor.set(row, key);
                this.keys.focus.focus(window, cx);
                this.open = Some(open.clone());
                cx.notify();
            }))
            .child(VolumeCol::Name.cell().child(name))
            .child(
                VolumeCol::Driver
                    .cell()
                    .child(muted_text(volume.driver.clone())),
            )
            .child(VolumeCol::Project.cell().child(muted_text(
                volume.compose_project.clone().unwrap_or_default(),
            )))
            .child(
                VolumeCol::UsedBy.cell().child(
                    div()
                        .truncate()
                        .when(users == 0, |text| text.text_color(muted))
                        .child(match users {
                            0 => "Unused".to_owned(),
                            n => containers_text(n),
                        }),
                ),
            )
            .child(
                VolumeCol::Size.cell().child(
                    div()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_sm()
                        .child(size),
                ),
            )
            .child(
                VolumeCol::Created
                    .cell()
                    .child(muted_text(age_text(volume.created, now))),
            )
            // gpui-component's buttons do not stop their clicks, so stop
            // them here, or a click on one would also open the details.
            .child(
                VolumeCol::Actions
                    .cell()
                    .id(("volume-actions", row))
                    .on_click(stop_click)
                    .child(delete),
            );
        Some(row.into_any_element())
    }

    fn confirm_delete(&mut self, volume: Volume, window: &mut Window, cx: &mut Context<Self>) {
        let actions = self.actions.clone();
        let size = self.actions.read(cx).sizes().get(&volume.name).copied();
        let title = if volume.anonymous {
            "Delete this anonymous volume?".to_owned()
        } else {
            format!("Delete the volume {}?", volume.name)
        };
        let mut notes = vec![match size {
            Some(size) if size > 0 => format!(
                "Its data, {}, is lost for good: this cannot be undone.",
                bytes(size as f64)
            ),
            _ => "Everything stored in it is lost for good: this cannot be undone.".to_owned(),
        }];
        if let Some(project) = &volume.compose_project {
            notes.push(format!(
                "It belongs to the Compose project {project}. Starting the project again \
                 creates it anew, empty."
            ));
        }
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let muted = cx.theme().muted_foreground;
            let (actions, volume) = (actions.clone(), volume.clone());
            alert
                .confirm()
                .width(px(480.))
                .title(title.clone())
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(volume.anonymous, |name| {
                                    name.font_family(MONO_FONT).text_sm()
                                })
                                .child(volume.name.clone()),
                        )
                        .children(
                            notes
                                .iter()
                                .map(|note| div().text_sm().text_color(muted).child(note.clone())),
                        ),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Delete volume and data")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, _, cx| {
                    actions.update(cx, |actions, cx| actions.remove_volume(&volume, cx));
                    true
                })
        });
    }

    /// The open volume's details, in place of the list.
    fn render_details(&self, volume: &Volume, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let now = SystemTime::now();
        let list = self.containers.read(cx).list();
        let users: Vec<_> = list
            .volume_users(&volume.name)
            .flat_map(|container| {
                container
                    .volumes
                    .iter()
                    .filter(|mount| mount.volume == volume.name)
                    .map(move |mount| (container.clone(), mount.clone()))
            })
            .collect();
        let size = self.size_text(&volume.name, cx);
        let removing = self.actions.read(cx).is_removing_volume(&volume.name);

        let back = Button::new("back")
            .ghost()
            .small()
            .icon(IconName::ArrowLeft)
            .label("Volumes")
            .on_click(cx.listener(|this, _, _, cx| {
                this.open = None;
                cx.notify();
            }));
        let delete = Button::new("delete-open-volume")
            .outline()
            .small()
            .icon(IconName::Trash)
            .label("Delete")
            .when(!users.is_empty(), |button| {
                button.tooltip("Delete the containers using it first")
            })
            .loading(removing)
            .disabled(removing || !users.is_empty())
            .on_click(cx.listener({
                let volume = volume.clone();
                move |this, _, window, cx| this.confirm_delete(volume.clone(), window, cx)
            }));

        let subtitle = h_flex()
            .gap_3()
            .text_sm()
            .text_color(muted)
            .child(volume.driver.clone())
            .child(size.clone())
            .when(volume.anonymous, |line| line.child(badge("anonymous", cx)))
            .when_some(volume.compose_project.clone(), |line, project| {
                line.child(format!("Compose: {project}"))
            });
        let header = v_flex().gap_3().child(h_flex().child(back)).child(
            h_flex()
                .gap_4()
                .justify_between()
                .child(
                    v_flex()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_3xl()
                                .font_weight(FontWeight::BOLD)
                                .when(volume.anonymous, |title| title.font_family(MONO_FONT))
                                .child(volume.short_name().to_owned()),
                        )
                        .child(subtitle),
                )
                .child(delete),
        );

        let overview: Vec<AnyElement> = [
            ("Name", Some(volume.name.clone())),
            ("Driver", Some(volume.driver.clone())),
            ("Scope", Some(volume.scope.clone())),
            ("Mountpoint", Some(volume.mountpoint.clone())),
            ("Size", Some(size)),
            (
                "Created",
                volume.created.map(|created| date_text(created, now)),
            ),
        ]
        .into_iter()
        .filter_map(|(key, text)| {
            let text = text.filter(|text| !text.is_empty())?;
            Some(detail_row(
                key,
                detail_value(format!("volume:{key}"), text),
                cx,
            ))
        })
        .collect();

        let used_by: Vec<AnyElement> = users
            .iter()
            .enumerate()
            .map(|(ix, (container, mount))| {
                let mode = if mount.read_only {
                    "read-only"
                } else {
                    "read-write"
                };
                h_flex()
                    .gap_3()
                    .py_1()
                    .child(container_link(("volume-user", ix), container, cx))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(muted)
                            .child(format!("at {} · {mode}", mount.destination)),
                    )
                    .into_any_element()
            })
            .collect();

        v_flex()
            .size_full()
            .gap_6()
            .child(header)
            .child(
                div()
                    .id("volume-details")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .gap_8()
                            .pb_8()
                            .child(detail_section("Overview", overview, cx))
                            .child(detail_section("Used by", used_by, cx))
                            .child(detail_section(
                                "Labels",
                                pair_rows("volume-label", &volume.labels, cx),
                                cx,
                            ))
                            .child(detail_section(
                                "Driver options",
                                pair_rows("volume-option", &volume.options, cx),
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }
}

impl Render for VolumesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keys.update_focus(window, cx);
        let open = self.open.as_ref().and_then(|name| {
            self.containers
                .read(cx)
                .list()
                .volumes()
                .iter()
                .find(|volume| volume.name == *name)
                .cloned()
        });
        let page = v_flex().size_full().px_8().pb_4();
        match open {
            Some(volume) => page
                .pt_5()
                .child(self.render_details(&volume, cx))
                .into_any_element(),
            None => {
                page.pt_7()
                    .gap_6()
                    .child(self.render_heading(cx))
                    .child(self.render_toolbar(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            // The key context and focus handle make the list's key
                            // bindings (`list_keys`) reach the handlers here while
                            // it has the focus. They sit on the body, which is
                            // drawn even while the list is empty or connecting.
                            .key_context(list_keys::CONTEXT)
                            .track_focus(&self.keys.focus)
                            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| {
                                this.step(Motion::Prev, cx)
                            }))
                            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                                this.step(Motion::Next, cx)
                            }))
                            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                                this.step(Motion::First, cx)
                            }))
                            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                                this.step(Motion::Last, cx)
                            }))
                            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                                this.step(Motion::PageUp, cx)
                            }))
                            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                                this.step(Motion::PageDown, cx)
                            }))
                            .on_action(cx.listener(Self::open_row))
                            .on_action(cx.listener(Self::delete_row))
                            .child(self.render_body(cx)),
                    )
                    .into_any_element()
            }
        }
    }
}
