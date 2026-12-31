//! The Containers page: a heading with counts, search, the running-only
//! switch, actions on checked containers and the list, or a screen that
//! explains why the engine cannot be reached.

use std::collections::HashSet;
use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tugboat_engine::{ConnectError, Container, ContainerAction, ContainerState};

use crate::action_bar;
use crate::compose_groups::{Project, ProjectStatus, Row, group_rows, shown_containers};
use crate::container_actions::{self, BULK_ACTIONS, Target, applicable, failure_message};
use crate::container_table::{
    Col, Filter, ROW_HEIGHT, Sort, SortColumn, created_text, image_chip, is_running, or_dash,
    published_ports, status_dot,
};
use crate::container_usage::{ContainerUsage, percent_text};
use crate::containers::{ActionsFinished, Connection, ContainersState};
use crate::list_keys::{
    self, CollapseRow, DeleteRow, ExpandRow, ListKeys, Motion, OpenRow, SelectFirst, SelectLast,
    SelectNext, SelectPageDown, SelectPageUp, SelectPrev, ToggleRow, mark_row,
};
use crate::log_buffer::thousands;
use crate::run_container::{self, ContainerStarted};
use crate::stats_history::bytes;
use crate::terminal_panel::TerminalPanel;
use crate::theme::MONO_FONT;

/// Emitted when a row is clicked: open the container with this id.
pub struct OpenContainer(pub String);

impl EventEmitter<OpenContainer> for ContainersPage {}

pub struct ContainersPage {
    containers: Entity<ContainersState>,
    /// Where the rows' Terminal buttons open shells.
    terminals: Entity<TerminalPanel>,
    /// The search box's state: its text, cursor and selection. gpui-component
    /// inputs keep this in an entity so it survives re-rendering.
    search: Entity<InputState>,
    filter: Filter,
    /// The rows shown, in order: containers, and Compose projects with
    /// their containers under them.
    rows: Vec<Row>,
    /// Projects whose containers are hidden, by name. Kept while the app
    /// runs.
    collapsed: HashSet<String>,
    sort: Sort,
    /// Ids of the checked containers. Ids, not row numbers, so a check
    /// stays on its container when rows move.
    checked: HashSet<String>,
    /// The list's focus, scroll position and cursor row.
    keys: ListKeys,
    /// Each running container's CPU and memory, followed while the list
    /// is on screen.
    usage: Entity<ContainerUsage>,
}

impl ContainersPage {
    pub fn new(
        containers: Entity<ContainersState>,
        terminals: Entity<TerminalPanel>,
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

        let keys = ListKeys::watched(window, cx);
        let usage = cx.new(|cx| ContainerUsage::new(containers.clone(), cx));
        cx.observe(&usage, |_, _, cx| cx.notify()).detach();
        let mut page = Self {
            containers,
            terminals,
            search,
            filter: Filter::default(),
            rows: Vec::new(),
            collapsed: HashSet::new(),
            sort: Sort::default(),
            checked: HashSet::new(),
            keys,
            usage,
        };
        page.refresh_rows(cx);
        page
    }

    /// The window says whether the list is on screen: its containers' use
    /// is followed only then.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.usage
            .update(cx, |usage, cx| usage.set_shown(shown, cx));
    }

    /// Recompute the visible rows. Call it whenever the list or the filter
    /// changes.
    fn refresh_rows(&mut self, cx: &App) {
        let containers = self.containers.read(cx).list().containers();
        self.rows = group_rows(containers, &self.filter, &self.collapsed, self.sort);
        // Forget checks on containers that are gone.
        let ids: HashSet<&str> = containers.iter().map(|c| c.id.as_str()).collect();
        self.checked.retain(|id| ids.contains(id.as_str()));
        let keys: Vec<&str> = self
            .rows
            .iter()
            .map(|row| match row {
                Row::Project(project) => project.name.as_str(),
                Row::Container { ix, .. } => containers.get(*ix).map_or("", |c| c.id.as_str()),
            })
            .collect();
        self.keys.cursor.follow(&keys);
    }

    /// What identifies a row's item, for the cursor to follow: a
    /// container's id, or a project's name.
    fn row_key(&self, row: usize, cx: &App) -> String {
        match self.rows.get(row) {
            Some(Row::Project(project)) => project.name.clone(),
            Some(Row::Container { ix, .. }) => self
                .container(*ix, cx)
                .map(|c| c.id.clone())
                .unwrap_or_default(),
            None => String::new(),
        }
    }

    /// Give the list the keyboard.
    pub fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keys.focus.focus(window, cx);
        cx.notify();
    }

    /// Escape: from the search box to the list; then it clears the checks.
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
        if !self.checked.is_empty() {
            self.checked.clear();
            cx.notify();
        }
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

    /// The containers a row stands for: its own, or its project's.
    fn row_targets(&self, row: usize, cx: &App) -> Vec<Target> {
        let list = self.containers.read(cx).list().containers();
        match self.rows.get(row) {
            Some(Row::Project(project)) => project
                .members
                .iter()
                .filter_map(|&ix| list.get(ix))
                .map(Target::from)
                .collect(),
            Some(Row::Container { ix, .. }) => {
                list.get(*ix).map(Target::from).into_iter().collect()
            }
            None => Vec::new(),
        }
    }

    fn open_row(&mut self, _: &OpenRow, _: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.keys.cursor.row() else {
            return;
        };
        match self.rows.get(row).cloned() {
            Some(Row::Project(project)) => self.toggle_project(&project.name, cx),
            Some(Row::Container { ix, .. }) => {
                if let Some(id) = self.container(ix, cx).map(|c| c.id.clone()) {
                    cx.emit(OpenContainer(id));
                }
            }
            None => {}
        }
    }

    /// Check the row's containers, or uncheck them if all are checked.
    fn toggle_row(&mut self, _: &ToggleRow, _: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.keys.cursor.row() else {
            return;
        };
        let ids: Vec<String> = self
            .row_targets(row, cx)
            .into_iter()
            .map(|t| t.id)
            .collect();
        let all_checked = !ids.is_empty() && ids.iter().all(|id| self.checked.contains(id));
        for id in ids {
            if all_checked {
                self.checked.remove(&id);
            } else {
                self.checked.insert(id);
            }
        }
        cx.notify();
    }

    /// Delete the checked containers, or, with none checked, the row's.
    fn delete_row(&mut self, _: &DeleteRow, window: &mut Window, cx: &mut Context<Self>) {
        let targets = if self.checked.is_empty() {
            match self.keys.cursor.row() {
                Some(row) => self.row_targets(row, cx),
                None => return,
            }
        } else {
            self.checked_targets(cx)
        };
        self.request(ContainerAction::Remove, targets, window, cx);
    }

    /// Left on a project collapses it; on a container in one, moves to it.
    fn collapse_row(&mut self, _: &CollapseRow, _: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.keys.cursor.row() else {
            return;
        };
        match self.rows.get(row) {
            Some(Row::Project(project)) if !project.collapsed => {
                let name = project.name.clone();
                self.toggle_project(&name, cx);
            }
            Some(Row::Container { nested: true, .. }) => {
                let project = self.rows[..row]
                    .iter()
                    .rposition(|row| matches!(row, Row::Project(_)));
                if let Some(project) = project {
                    let key = self.row_key(project, cx);
                    self.keys.cursor.set(project, key);
                    self.keys
                        .scroll
                        .scroll_to_item(project, ScrollStrategy::Nearest);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn expand_row(&mut self, _: &ExpandRow, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(Row::Project(project)) = self.keys.cursor.row().and_then(|r| self.rows.get(r))
            && project.collapsed
        {
            let name = project.name.clone();
            self.toggle_project(&name, cx);
        }
    }

    /// A click on a row puts the cursor there and the keyboard in the list.
    fn click_row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.row_key(row, cx);
        self.keys.cursor.set(row, key);
        self.keys.focus.focus(window, cx);
    }

    /// The container at `ix` in the list.
    fn container<'a>(&self, ix: usize, cx: &'a App) -> Option<&'a Container> {
        self.containers.read(cx).list().containers().get(ix)
    }

    fn toggle_project(&mut self, name: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(name) {
            self.collapsed.insert(name.to_owned());
        }
        self.refresh_rows(cx);
        cx.notify();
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

    fn request(
        &mut self,
        action: ContainerAction,
        targets: Vec<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        action_bar::request(&self.containers, action, targets, window, cx);
    }

    /// The containers shown, including those of collapsed projects.
    fn visible_ids(&self, cx: &App) -> Vec<String> {
        shown_containers(&self.rows)
            .into_iter()
            .filter_map(|ix| self.container(ix, cx).map(|c| c.id.clone()))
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
                    .children(self.render_usage(cx))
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

    /// All running containers' CPU and memory together, as Docker Desktop
    /// shows them: out of the engine machine's CPUs and memory.
    fn render_usage(&self, cx: &App) -> Vec<AnyElement> {
        let theme = cx.theme();
        let totals = self.usage.read(cx).totals();
        let figure = |id: &'static str, value: String, label: String, tip: String| {
            h_flex()
                .id(id)
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value),
                )
                .child(div().text_color(theme.muted_foreground).child(label))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .into_any_element()
        };
        let Some(totals) = totals else {
            return vec![
                figure("cpu-total", "…".into(), "CPU".into(), "Measuring…".into()),
                figure(
                    "memory-total",
                    "…".into(),
                    "memory".into(),
                    "Measuring…".into(),
                ),
            ];
        };
        let cpu_limit = thousands(totals.cpus as usize * 100);
        let cpu = figure(
            "cpu-total",
            percent_text(totals.cpu_percent),
            format!("CPU of {cpu_limit}%"),
            format!(
                "All running containers together. Each CPU counts 100%: {} CPUs make {cpu_limit}%.",
                totals.cpus
            ),
        );
        let memory_label = match totals.memory_total {
            0 => "memory".to_owned(),
            total => format!("memory of {}", bytes(total as f64)),
        };
        let memory = figure(
            "memory-total",
            bytes(totals.memory_used as f64),
            memory_label,
            "All running containers together, without page cache the kernel can reclaim, as \
             docker stats counts it."
                .to_owned(),
        );
        vec![cpu, memory]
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
            .when(checked == 0, |toolbar| {
                toolbar.child(
                    Button::new("new-container")
                        .primary()
                        .small()
                        .icon(IconName::Plus)
                        .label("New container")
                        .on_click(cx.listener(|this, _, window, cx| this.open_run(window, cx))),
                )
            })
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
                            .icon(action_bar::icon(action, !applies.is_empty(), cx))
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

    /// Open the "Run a container" dialog, to type an image in. The
    /// container's page opens once it has started.
    fn open_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        run_container::open(
            self.containers.clone(),
            None,
            window,
            cx,
            move |ContainerStarted(id), _, cx| {
                let _ = page.update(cx, |_, cx| cx.emit(OpenContainer(id.clone())));
            },
        );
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
            Connection::Connected if self.rows.is_empty() => {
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
        let (border, muted, foreground) = (theme.border, theme.muted_foreground, theme.foreground);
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
                } else if let Some(column) = SortColumn::of(col) {
                    // A sortable header: click to sort, again to reverse.
                    let active = self.sort.column == column;
                    let arrow = if self.sort.descending {
                        IconName::ArrowDown
                    } else {
                        IconName::ArrowUp
                    };
                    cell.child(
                        h_flex()
                            .id(("sort", col as usize))
                            .gap_1()
                            .cursor_pointer()
                            .hover(|title| title.text_color(foreground))
                            .when(active, |title| title.text_color(foreground))
                            .child(col.title())
                            .when(active, |title| title.child(Icon::new(arrow).size_3p5()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sort = this.sort.clicked(column);
                                this.refresh_rows(cx);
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
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let now = SystemTime::now();
                range
                    .filter_map(|row_ix| {
                        let cursor = this.keys.shows_cursor(row_ix);
                        this.render_row(row_ix, cursor, now, cx)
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
        row_ix: usize,
        cursor: bool,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let row = match self.rows.get(row_ix)?.clone() {
            Row::Project(project) => self.render_project_row(row_ix, &project, cx),
            Row::Container { ix, nested } => self.render_container_row(row_ix, ix, nested, now, cx),
        }?;
        Some(mark_row(row, cursor, cx))
    }

    /// A Compose project: click to show or hide its containers.
    fn render_project_row(
        &self,
        row_ix: usize,
        project: &Project,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.containers.read(cx).list().containers();
        let status = ProjectStatus::of(project, list);
        let targets: Vec<Target> = project
            .members
            .iter()
            .filter_map(|&ix| list.get(ix))
            .map(Target::from)
            .collect();
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.list_hover);
        // Green when all run, amber when some do, grey when none.
        let dot_color = match status.running {
            0 => theme.muted_foreground.opacity(0.5),
            n if n == status.total => theme.success,
            _ => theme.warning,
        };

        let ids: Vec<String> = targets.iter().map(|t| t.id.clone()).collect();
        let all_checked = !ids.is_empty() && ids.iter().all(|id| self.checked.contains(id));
        let check = Checkbox::new(("check-project", row_ix))
            .checked(all_checked)
            .accessibility_label(format!("Select the containers of {}", project.name))
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                for id in &ids {
                    if *checked {
                        this.checked.insert(id.clone());
                    } else {
                        this.checked.remove(id);
                    }
                }
                cx.notify();
            }));

        let name = h_flex()
            .gap_2()
            .child(
                Icon::new(if project.collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .text_color(muted),
            )
            .child(div().flex_none().size(px(8.)).rounded_full().bg(dot_color))
            .child(Icon::new(IconName::Layers).text_color(muted))
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            // Bold for a project, regular for a container:
                            // the weight shows what is a group.
                            .font_weight(FontWeight::BOLD)
                            .child(project.name.clone()),
                    )
                    .child(div().truncate().text_xs().text_color(muted).child(
                        match status.total {
                            1 => "Compose · 1 container".to_owned(),
                            n => format!("Compose · {n} containers"),
                        },
                    )),
            );

        let row = h_flex()
            .id(("project", row_ix))
            .w_full()
            .h(ROW_HEIGHT)
            .px_3()
            .border_b_1()
            .border_color(border.opacity(0.6))
            .hover(move |style| style.bg(hover))
            .cursor_pointer()
            .on_click({
                let name = project.name.clone();
                cx.listener(move |this, _, window, cx| {
                    this.click_row(row_ix, window, cx);
                    this.toggle_project(&name, cx);
                })
            })
            .child(
                Col::Check
                    .cell()
                    .id(("check-project-cell", row_ix))
                    .on_click(stop_click)
                    .child(check),
            )
            .child(Col::Name.cell().child(name))
            .child(Col::Id.cell())
            .child(Col::Image.cell())
            .child(Col::Ports.cell())
            .child(
                Col::Status
                    .cell()
                    .child(div().truncate().text_color(muted).child(status.text())),
            )
            .child(Col::Created.cell())
            .child(
                Col::Cpu.cell().child(
                    self.render_cpu(
                        project
                            .members
                            .iter()
                            .filter_map(|&ix| list.get(ix))
                            .map(|c| c.id.as_str()),
                        cx,
                    ),
                ),
            )
            .child(
                Col::Actions
                    .cell()
                    .id(("project-actions-cell", row_ix))
                    .on_click(stop_click)
                    .child(action_bar::project_buttons(
                        row_ix,
                        &project.name,
                        &self.containers,
                        targets,
                        cx,
                    )),
            );
        Some(row.into_any_element())
    }

    /// The CPU use of a container, or of a project's containers together:
    /// a dash when none runs, an ellipsis until the first rate is in.
    fn render_cpu<'a>(&self, ids: impl Iterator<Item = &'a str>, cx: &App) -> Div {
        let usage = self.usage.read(cx);
        let (mut total, mut any, mut waiting) = (0., false, false);
        for id in ids {
            if let Some(percent) = usage.cpu_percent(id) {
                total += percent;
                any = true;
            } else if usage.is_waiting(id) {
                waiting = true;
            }
        }
        let text = match (any, waiting) {
            (true, _) => percent_text(total),
            (false, true) => "…".to_owned(),
            (false, false) => "—".to_owned(),
        };
        div()
            .truncate()
            .font_family(MONO_FONT)
            .text_sm()
            .when(!any, |cell| cell.text_color(cx.theme().muted_foreground))
            .child(text)
    }

    fn render_container_row(
        &self,
        row_ix: usize,
        ix: usize,
        nested: bool,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let container = self.container(ix, cx)?.clone();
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

        // Under its project, a container goes by its service, such as
        // `web-1`, with its full name in a tooltip.
        let short_name = nested.then(|| container.compose_name()).flatten();
        let full_name = container.name.clone();
        let name = h_flex()
            .gap_3()
            // Indented to sit under the project's name.
            .when(nested, |name| name.pl(px(24.)))
            .child(status_dot(container.state, cx))
            .child(
                div()
                    .id(("name", row_ix))
                    .min_w_0()
                    .truncate()
                    .when_some(short_name.clone(), |name, _| {
                        name.tooltip(move |window, cx| {
                            Tooltip::new(full_name.clone()).build(window, cx)
                        })
                    })
                    .child(short_name.unwrap_or_else(|| container.name.clone())),
            );

        let image = image_chip(
            ("image", row_ix),
            &container.image,
            container.image_page.clone(),
            cx,
        );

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
            .cursor_pointer()
            .on_click({
                let id = container.id.clone();
                cx.listener(move |this, _, window, cx| {
                    this.click_row(row_ix, window, cx);
                    cx.emit(OpenContainer(id.clone()));
                })
            })
            .child(
                // A click on the checkbox, or beside it in its cell, only
                // checks the row.
                Col::Check
                    .cell()
                    .id(("check-cell", row_ix))
                    .on_click(stop_click)
                    .child(check),
            )
            .child(Col::Name.cell().child(name))
            .child(
                Col::Id
                    .cell()
                    .child(mono(container.short_id().to_owned()).text_color(muted)),
            )
            .child(
                Col::Image
                    .cell()
                    .id(("image-cell", row_ix))
                    .on_click(stop_click)
                    .child(image),
            )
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
                Col::Cpu
                    .cell()
                    .child(self.render_cpu(std::iter::once(container.id.as_str()), cx)),
            )
            // gpui-component's buttons do not stop their clicks, so a click
            // on one would also open the container's page: stop it here,
            // after the button has handled it. (A click on a disabled
            // button, or between buttons, stops here too.)
            .child(
                Col::Actions
                    .cell()
                    .id(("actions-cell", row_ix))
                    .on_click(stop_click)
                    .child(action_bar::buttons(
                        row_ix,
                        &self.containers,
                        &self.terminals,
                        &container,
                        cx,
                    )),
            );
        Some(row.into_any_element())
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keys.update_focus(window, cx);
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
                    .on_action(
                        cx.listener(|this, _: &SelectPrev, _, cx| this.step(Motion::Prev, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SelectNext, _, cx| this.step(Motion::Next, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SelectFirst, _, cx| this.step(Motion::First, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SelectLast, _, cx| this.step(Motion::Last, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SelectPageUp, _, cx| this.step(Motion::PageUp, cx)),
                    )
                    .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                        this.step(Motion::PageDown, cx)
                    }))
                    .on_action(cx.listener(Self::open_row))
                    .on_action(cx.listener(Self::toggle_row))
                    .on_action(cx.listener(Self::delete_row))
                    .on_action(cx.listener(Self::collapse_row))
                    .on_action(cx.listener(Self::expand_row))
                    .child(self.render_body(cx)),
            )
    }
}

/// A click handler that keeps the click from reaching the row, which would
/// open the container's page. Clicks bubble from the innermost element out,
/// so this runs after the buttons inside the cell.
pub(crate) fn stop_click(_: &ClickEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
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
pub(crate) fn notice(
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
pub(crate) fn describe_failure(error: &ConnectError, host: &str) -> (SharedString, SharedString) {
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
