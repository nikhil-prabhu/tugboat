//! The Networks page: the engine's networks with their subnets and
//! containers, a details view for each, and deleting.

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
use tugboat_engine::Network;

use crate::container_table::{ROW_HEIGHT, age_text};
use crate::containers::{Connection, ContainersState};
use crate::containers_page::{OpenContainer, describe_failure, notice, stop_click};
use crate::create_network;
use crate::list_keys::{
    self, DeleteRow, ListKeys, Motion, OpenRow, SelectFirst, SelectLast, SelectNext,
    SelectPageDown, SelectPageUp, SelectPrev, mark_row,
};
use crate::log_buffer::thousands;
use crate::network_table::{NetworkFilter, NetworkSort, NetworkSortColumn, clicked, network_rows};
use crate::notices::Notice;
use crate::page_parts::{
    badge, container_link, containers_text, date_text, detail_row, detail_section, detail_value,
    page_heading, pair_rows, sort_title, table_header,
};
use crate::resource_actions::ResourceActions;
use crate::theme::MONO_FONT;

/// The table's columns, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetworkCol {
    Name,
    Id,
    Driver,
    Scope,
    Subnet,
    Project,
    Containers,
    Created,
    Actions,
}

impl NetworkCol {
    const ALL: [NetworkCol; 9] = [
        Self::Name,
        Self::Id,
        Self::Driver,
        Self::Scope,
        Self::Subnet,
        Self::Project,
        Self::Containers,
        Self::Created,
        Self::Actions,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Id => "Network ID",
            Self::Driver => "Driver",
            Self::Scope => "Scope",
            Self::Subnet => "Subnet",
            Self::Project => "Project",
            Self::Containers => "Containers",
            Self::Created => "Created",
            Self::Actions => "",
        }
    }

    fn sort(self) -> Option<NetworkSortColumn> {
        match self {
            Self::Name => Some(NetworkSortColumn::Name),
            Self::Containers => Some(NetworkSortColumn::Containers),
            Self::Created => Some(NetworkSortColumn::Created),
            _ => None,
        }
    }

    /// A cell sized for this column, as the other tables size theirs.
    fn cell(self) -> Div {
        let (basis, grow, min) = match self {
            Self::Name => (260., 4., 150.),
            Self::Id => (124., 0., 112.),
            Self::Driver => (80., 0., 70.),
            Self::Scope => (70., 0., 60.),
            Self::Subnet => (150., 1., 120.),
            Self::Project => (130., 1., 90.),
            Self::Containers => (110., 0., 100.),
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

pub struct NetworksPage {
    containers: Entity<ContainersState>,
    actions: Entity<ResourceActions>,
    search: Entity<InputState>,
    filter: NetworkFilter,
    sort: NetworkSort,
    /// Indices into the network list of the rows shown, in order.
    rows: Vec<usize>,
    /// The list's focus, scroll position and cursor row.
    keys: ListKeys,
    /// How many containers each network has, by id.
    members: HashMap<String, usize>,
    /// The network whose details are shown in place of the list, by id.
    open: Option<String>,
}

// A click on a container in a network's details opens that container.
impl EventEmitter<OpenContainer> for NetworksPage {}

impl NetworksPage {
    pub fn new(
        containers: Entity<ContainersState>,
        actions: Entity<ResourceActions>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search by name, ID, subnet or project")
        });
        cx.observe_in(&containers, window, |this, _, window, cx| {
            this.refresh_rows(cx);
            this.close_if_gone(window, cx);
            cx.notify();
        })
        .detach();
        cx.observe(&actions, |_, _, cx| cx.notify()).detach();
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
            filter: NetworkFilter::default(),
            sort: NetworkSort::default(),
            rows: Vec::new(),
            keys,
            members: HashMap::new(),
            open: None,
        };
        page.refresh_rows(cx);
        page
    }

    fn refresh_rows(&mut self, cx: &App) {
        let list = self.containers.read(cx).list();
        self.members = list
            .networks()
            .iter()
            .map(|network| (network.id.clone(), list.network_members(network).count()))
            .collect();
        let members = &self.members;
        self.rows = network_rows(
            list.networks(),
            |network| members.get(&network.id).copied().unwrap_or_default(),
            &self.filter,
            self.sort,
        );
        let networks = self.containers.read(cx).list().networks();
        let keys: Vec<&str> = self
            .rows
            .iter()
            .map(|&ix| networks.get(ix).map_or("", |item| item.id.as_str()))
            .collect();
        self.keys.follow(&keys);
    }

    /// Open the cursor's network's details.
    fn open_row(&mut self, _: &OpenRow, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.keys.cursor.row().and_then(|row| self.network(row, cx)) {
            self.open = Some(item.id.clone());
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
        self.network(row, cx)
            .map(|item| item.id.clone())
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

    /// Delete the cursor's network, unless its Delete button is disabled.
    fn delete_row(&mut self, _: &DeleteRow, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self
            .keys
            .cursor
            .row()
            .and_then(|row| self.network(row, cx))
            .cloned()
        else {
            return;
        };
        if delete_blocker(
            &item,
            self.members.get(&item.id).copied().unwrap_or_default(),
        )
        .is_none()
            && !self.actions.read(cx).is_removing_network(&item.id)
        {
            self.confirm_delete(item, window, cx);
        }
    }

    /// Back to the list when the open network is deleted.
    fn close_if_gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = &self.open else {
            return;
        };
        let list = self.containers.read(cx).list();
        // A failed connection empties the list, so only a connected list
        // without the network means it was deleted.
        if *list.connection() == Connection::Connected
            && !list.networks().iter().any(|network| network.id == *id)
        {
            window.push_notification(Notification::info("The network was deleted."), cx);
            self.open = None;
        }
    }

    fn network<'a>(&self, row: usize, cx: &'a App) -> Option<&'a Network> {
        let ix = *self.rows.get(row)?;
        self.containers.read(cx).list().networks().get(ix)
    }

    fn render_heading(&self, cx: &App) -> impl IntoElement {
        let networks = self.containers.read(cx).list().networks();
        let custom = networks.iter().filter(|n| !n.is_built_in()).count();
        let unused = networks
            .iter()
            .filter(|n| !n.is_built_in() && self.members.get(&n.id).is_none_or(|m| *m == 0))
            .count();
        page_heading(
            "Networks",
            "How containers reach each other and the world, updated as it changes.",
            vec![
                (thousands(networks.len()), "networks"),
                (thousands(custom), "custom"),
                (thousands(unused), "unused"),
            ],
            cx,
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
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
                Switch::new("unused-networks")
                    .checked(self.filter.unused_only)
                    .label("Only show unused networks")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.filter.unused_only = *checked;
                        this.refresh_rows(cx);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                Button::new("create-network")
                    .primary()
                    .small()
                    .icon(IconName::Plus)
                    .label("Create network")
                    .on_click(cx.listener(|this, _, window, cx| this.open_create(window, cx))),
            )
    }

    /// Open the "Create a network" dialog. Once Docker has made the
    /// network, the list's cursor moves to it as soon as the watch lists it.
    fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        create_network::open(
            self.containers.clone(),
            window,
            cx,
            move |created, window, cx| {
                Notice::Info {
                    title: "Network created".to_owned(),
                    message: created.name.clone(),
                }
                .show(window, cx);
                let id = created.id.clone();
                let _ = page.update(cx, |page, cx| {
                    page.keys.select_when_listed(id);
                    page.refresh_rows(cx);
                    page.focus_list(window, cx);
                });
            },
        );
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.containers.read(cx).list();
        match list.connection() {
            Connection::Connecting => {
                notice(IconName::Network, "Connecting to Docker…".into(), None, cx)
            }
            Connection::Failed { error, .. } => {
                let host = list.endpoint().map(|e| e.host.clone()).unwrap_or_default();
                let (title, detail) = describe_failure(error, &host);
                notice(IconName::Unplug, title, Some(detail), cx)
            }
            Connection::Connected if self.rows.is_empty() => notice(
                IconName::Search,
                "No networks match".into(),
                Some("Try another search, or show used networks too.".into()),
                cx,
            ),
            Connection::Connected => self.render_list(cx),
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let header = table_header(cx).children(NetworkCol::ALL.map(|col| {
            let cell = col.cell();
            let Some(column) = col.sort() else {
                return cell.child(col.title());
            };
            cell.child(
                sort_title(
                    ("network-sort", col as usize),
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
            "networks",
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
        let network = self.network(row, cx)?.clone();
        let members = self.members.get(&network.id).copied().unwrap_or_default();
        let removing = self.actions.read(cx).is_removing_network(&network.id);
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.list_hover);

        let name = h_flex()
            .gap_2()
            .min_w_0()
            .child(div().min_w_0().truncate().child(network.name.clone()))
            .when(network.is_built_in(), |name| {
                name.child(badge("built-in", cx))
            })
            .when(network.internal, |name| name.child(badge("internal", cx)));
        let muted_text = |text: String| div().truncate().text_color(muted).child(text);
        let mono = |text: String| {
            div()
                .truncate()
                .font_family(MONO_FONT)
                .text_sm()
                .child(text)
        };

        let delete = Button::new(("delete-network", row))
            .ghost()
            .small()
            .icon(IconName::Trash)
            .tooltip(delete_blocker(&network, members).unwrap_or_else(|| "Delete".to_owned()))
            .loading(removing)
            .disabled(removing || delete_blocker(&network, members).is_some())
            .on_click(cx.listener({
                let network = network.clone();
                move |this, _, window, cx| this.confirm_delete(network.clone(), window, cx)
            }));

        let open = network.id.clone();
        let row = h_flex()
            .id(("network-row", row))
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
            .child(NetworkCol::Name.cell().child(name))
            .child(
                NetworkCol::Id
                    .cell()
                    .child(mono(network.short_id().to_owned()).text_color(muted)),
            )
            .child(
                NetworkCol::Driver
                    .cell()
                    .child(muted_text(network.driver.clone())),
            )
            .child(
                NetworkCol::Scope
                    .cell()
                    .child(muted_text(network.scope.clone())),
            )
            .child(
                NetworkCol::Subnet
                    .cell()
                    .child(mono(network.subnets.join(", "))),
            )
            .child(NetworkCol::Project.cell().child(muted_text(
                network.compose_project.clone().unwrap_or_default(),
            )))
            .child(
                NetworkCol::Containers.cell().child(
                    div()
                        .truncate()
                        .when(members == 0, |text| text.text_color(muted))
                        .child(match members {
                            0 => "None".to_owned(),
                            n => thousands(n),
                        }),
                ),
            )
            .child(
                NetworkCol::Created
                    .cell()
                    .child(muted_text(age_text(network.created, now))),
            )
            // gpui-component's buttons do not stop their clicks, so stop
            // them here, or a click on one would also open the details.
            .child(
                NetworkCol::Actions
                    .cell()
                    .id(("network-actions", row))
                    .on_click(stop_click)
                    .child(delete),
            );
        Some(row.into_any_element())
    }

    fn confirm_delete(&mut self, network: Network, window: &mut Window, cx: &mut Context<Self>) {
        let actions = self.actions.clone();
        let title = format!("Delete the network {}?", network.name);
        let mut notes = Vec::new();
        if let Some(project) = &network.compose_project {
            notes.push(format!(
                "It belongs to the Compose project {project}. Starting the project again \
                 creates it anew."
            ));
        }
        notes.push("No containers are attached to it, and none are deleted with it.".to_owned());
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let muted = cx.theme().muted_foreground;
            let (actions, network) = (actions.clone(), network.clone());
            alert
                .confirm()
                .width(px(460.))
                .title(title.clone())
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            v_flex()
                                .gap_0p5()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(network.name.clone()),
                                )
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_sm()
                                        .text_color(muted)
                                        .child(format!(
                                            "{} · {}",
                                            network.short_id(),
                                            network.driver
                                        )),
                                ),
                        )
                        .children(
                            notes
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
                    actions.update(cx, |actions, cx| actions.remove_network(&network, cx));
                    true
                })
        });
    }

    /// The open network's details, in place of the list.
    fn render_details(&self, network: &Network, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let now = SystemTime::now();
        let members: Vec<_> = self
            .containers
            .read(cx)
            .list()
            .network_members(network)
            .cloned()
            .collect();
        let removing = self.actions.read(cx).is_removing_network(&network.id);
        let blocker = delete_blocker(network, members.len());

        let back = Button::new("back")
            .ghost()
            .small()
            .icon(IconName::ArrowLeft)
            .label("Networks")
            .on_click(cx.listener(|this, _, _, cx| {
                this.open = None;
                cx.notify();
            }));
        let delete = Button::new("delete-open-network")
            .outline()
            .small()
            .icon(IconName::Trash)
            .label("Delete")
            .when_some(blocker.clone(), |button, reason| button.tooltip(reason))
            .loading(removing)
            .disabled(removing || blocker.is_some())
            .on_click(cx.listener({
                let network = network.clone();
                move |this, _, window, cx| this.confirm_delete(network.clone(), window, cx)
            }));

        let subtitle = h_flex()
            .gap_3()
            .text_sm()
            .text_color(muted)
            .child(network.driver.clone())
            .child(network.scope.clone())
            .child(
                div()
                    .font_family(MONO_FONT)
                    .child(network.short_id().to_owned()),
            )
            .when(network.is_built_in(), |line| {
                line.child(badge("built-in", cx))
            })
            .when(network.internal, |line| line.child(badge("internal", cx)))
            .when_some(network.compose_project.clone(), |line, project| {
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
                                .child(network.name.clone()),
                        )
                        .child(subtitle),
                )
                .child(delete),
        );

        let yes_no = |flag: bool| if flag { "Yes" } else { "No" }.to_owned();
        let overview: Vec<AnyElement> = [
            ("ID", Some(network.id.clone())),
            ("Driver", Some(network.driver.clone())),
            ("Scope", Some(network.scope.clone())),
            ("Subnet", Some(network.subnets.join(", "))),
            ("Gateway", Some(network.gateways.join(", "))),
            ("Internal", Some(yes_no(network.internal))),
            ("Attachable", Some(yes_no(network.attachable))),
            (
                "Created",
                network.created.map(|created| date_text(created, now)),
            ),
        ]
        .into_iter()
        .filter_map(|(key, text)| {
            let text = text.filter(|text| !text.is_empty())?;
            Some(detail_row(
                key,
                detail_value(format!("network:{key}"), text),
                cx,
            ))
        })
        .collect();

        let containers: Vec<AnyElement> = members
            .iter()
            .enumerate()
            .map(|(ix, container)| {
                let address = container
                    .networks
                    .iter()
                    .find(|attachment| match &attachment.network_id {
                        Some(id) => *id == network.id,
                        None => attachment.network == network.name,
                    })
                    .and_then(|attachment| attachment.ip_address.clone())
                    .unwrap_or_else(|| "no address".to_owned());
                h_flex()
                    .gap_3()
                    .py_1()
                    .child(container_link(("network-member", ix), container, cx))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_sm()
                            .text_color(muted)
                            .child(address),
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
                    .id("network-details")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .gap_8()
                            .pb_8()
                            .child(detail_section("Overview", overview, cx))
                            .child(detail_section("Containers", containers, cx))
                            .child(detail_section(
                                "Labels",
                                pair_rows("network-label", &network.labels, cx),
                                cx,
                            ))
                            .child(detail_section(
                                "Driver options",
                                pair_rows("network-option", &network.options, cx),
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }
}

/// Why the network cannot be deleted now, if it cannot.
fn delete_blocker(network: &Network, members: usize) -> Option<String> {
    if network.is_built_in() {
        Some("Docker's own networks cannot be deleted".to_owned())
    } else if members > 0 {
        Some(format!(
            "{} attached; delete or disconnect those first",
            containers_text(members)
        ))
    } else {
        None
    }
}

impl Render for NetworksPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keys.update_focus(window, cx);
        let open = self.open.as_ref().and_then(|id| {
            self.containers
                .read(cx)
                .list()
                .networks()
                .iter()
                .find(|network| network.id == *id)
                .cloned()
        });
        let page = v_flex().size_full().px_8().pb_4();
        match open {
            Some(network) => page
                .pt_5()
                .child(self.render_details(&network, cx))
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
