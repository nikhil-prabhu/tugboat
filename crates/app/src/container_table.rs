//! The container table: filtering, check boxes and the cells.

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, SystemTime};

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::link::Link;
use gpui_kit::component::table::{Column, TableDelegate, TableState};
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::*;
use tugboat_engine::{Container, ContainerState};

use crate::containers::ContainersState;

/// Which containers to show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Matched, ignoring case, against the name, image, id, ports and
    /// Compose project.
    pub query: String,
    /// Only the containers `docker ps` lists without `-a`.
    pub running_only: bool,
}

impl Filter {
    fn is_active(&self) -> bool {
        !self.query.trim().is_empty() || self.running_only
    }

    pub fn matches(&self, container: &Container) -> bool {
        if self.running_only && !is_running(container.state) {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let fields = [
            container.name.as_str(),
            container.image.as_str(),
            container.id.as_str(),
            container.compose_project.as_deref().unwrap_or_default(),
        ];
        fields
            .iter()
            .any(|field| field.to_lowercase().contains(&query))
            || published_ports(container).contains(&query)
    }
}

/// Running in the sense of `docker ps`: paused and restarting count.
fn is_running(state: ContainerState) -> bool {
    matches!(
        state,
        ContainerState::Running | ContainerState::Paused | ContainerState::Restarting
    )
}

/// The data behind the `gpui-component` table.
///
/// gpui-component's table splits the work in two: a [`TableState`] entity
/// owns scrolling, selection and column widths, and asks a *delegate* (this
/// type) for the row count and for the element in each cell. The table is
/// virtualised: it only calls `render_td` for the rows on screen, so a long
/// list costs no more to draw than a short one.
///
/// The delegate keeps no copy of the containers. It holds a handle to the
/// [`ContainersState`] entity and the positions of the rows that pass the
/// filter, and reads the containers through `cx` when the table asks.
pub struct ContainerTable {
    containers: Entity<ContainersState>,
    columns: Vec<Column>,
    filter: Filter,
    /// Indices into the container list of the rows shown, in order.
    visible: Vec<usize>,
    /// Ids of the checked containers. Ids, not row numbers, so a check
    /// stays on its container when rows move.
    checked: HashSet<String>,
}

impl ContainerTable {
    const CHECK_COLUMN: usize = 0;

    pub fn new(containers: Entity<ContainersState>, cx: &App) -> Self {
        let columns = vec![
            Column::new("check", "")
                .width(px(44.))
                .resizable(false)
                .movable(false),
            Column::new("name", "Name").width(px(240.)),
            Column::new("id", "Container ID").width(px(130.)),
            Column::new("image", "Image").width(px(260.)),
            Column::new("ports", "Port(s)").width(px(140.)),
            Column::new("status", "Status").width(px(190.)),
            Column::new("created", "Created").width(px(100.)),
        ];
        let mut table = Self {
            containers,
            columns,
            filter: Filter::default(),
            visible: Vec::new(),
            checked: HashSet::new(),
        };
        table.refresh_rows(cx);
        table
    }

    pub fn filter(&self) -> &Filter {
        &self.filter
    }

    pub fn set_filter(&mut self, filter: Filter, cx: &App) {
        self.filter = filter;
        self.refresh_rows(cx);
    }

    /// How many containers are checked.
    pub fn checked_count(&self) -> usize {
        self.checked.len()
    }

    /// Recompute the visible rows. Call it whenever the list changes.
    pub fn refresh_rows(&mut self, cx: &App) {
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

    /// Whether every visible row is checked (and there is at least one).
    fn all_visible_checked(&self, cx: &App) -> bool {
        !self.visible.is_empty()
            && (0..self.visible.len()).all(|row_ix| {
                self.container(row_ix, cx)
                    .is_some_and(|container| self.checked.contains(&container.id))
            })
    }

    fn set_all_visible_checked(&mut self, checked: bool, cx: &App) {
        let ids: Vec<String> = (0..self.visible.len())
            .filter_map(|row_ix| self.container(row_ix, cx).map(|c| c.id.clone()))
            .collect();
        for id in ids {
            if checked {
                self.checked.insert(id);
            } else {
                self.checked.remove(&id);
            }
        }
    }
}

impl TableDelegate for ContainerTable {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.visible.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix != Self::CHECK_COLUMN {
            return div()
                .size_full()
                .child(self.columns[col_ix].name.clone())
                .into_any_element();
        }
        // `cx.listener` makes an event handler that gets `&mut` access to
        // the entity this context belongs to, here the table state, whose
        // delegate is `self`.
        Checkbox::new("check-all")
            .checked(self.all_visible_checked(cx))
            .accessibility_label("Select all shown containers")
            .on_click(cx.listener(|table, checked: &bool, _, cx| {
                table.delegate_mut().set_all_visible_checked(*checked, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(container) = self.container(row_ix, cx) else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        match col_ix {
            Self::CHECK_COLUMN => {
                let id = container.id.clone();
                Checkbox::new(("check", row_ix))
                    .checked(self.checked.contains(&id))
                    .accessibility_label(format!("Select {}", container.name))
                    .on_click(cx.listener(move |table, checked: &bool, _, cx| {
                        let checked_ids = &mut table.delegate_mut().checked;
                        if *checked {
                            checked_ids.insert(id.clone());
                        } else {
                            checked_ids.remove(&id);
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
            1 => h_flex()
                .gap_2()
                .overflow_hidden()
                .child(status_dot(container.state, cx))
                .child(div().truncate().child(container.name.clone()))
                .into_any_element(),
            2 => div()
                .text_color(theme.muted_foreground)
                .child(container.short_id().to_owned())
                .into_any_element(),
            3 => match &container.image_page {
                // `Link` opens its `href` in the browser when clicked.
                Some(page) => Link::new(("image", row_ix))
                    .href(page.clone())
                    .child(div().truncate().child(container.image.clone()))
                    .into_any_element(),
                None => div()
                    .truncate()
                    .child(container.image.clone())
                    .into_any_element(),
            },
            4 => div()
                .truncate()
                .child(or_dash(published_ports(container)))
                .into_any_element(),
            5 => div()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(container.status.clone())
                .into_any_element(),
            6 => div()
                .text_color(theme.muted_foreground)
                .child(created_text(container, SystemTime::now()))
                .into_any_element(),
            _ => div().into_any_element(),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, cx: &App) -> Option<SharedString> {
        let container = self.container(row_ix, cx)?;
        let label = match col_ix {
            Self::CHECK_COLUMN => return None,
            1 => format!("{}, {}", container.name, container.state.label()),
            2 => container.short_id().to_owned(),
            3 => container.image.clone(),
            4 => or_dash(published_ports(container)),
            5 => container.status.clone(),
            6 => created_text(container, SystemTime::now()),
            _ => return None,
        };
        Some(label.into())
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let message = if self.filter.is_active() {
            "No containers match the search."
        } else {
            "No containers yet. Containers you create, for example with `docker run`, appear here."
        };
        h_flex()
            .size_full()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(message)
    }
}

/// A coloured dot for running states, a hollow ring for stopped ones.
fn status_dot(state: ContainerState, cx: &App) -> Div {
    let theme = cx.theme();
    let dot = div().flex_none().size(px(10.)).rounded_full();
    match state {
        ContainerState::Running => dot.bg(theme.success),
        ContainerState::Paused => dot.bg(theme.warning),
        ContainerState::Restarting => dot.bg(theme.info),
        ContainerState::Dead => dot.bg(theme.danger),
        ContainerState::Created
        | ContainerState::Stopping
        | ContainerState::Exited
        | ContainerState::Removing
        | ContainerState::Unknown => dot.border_1().border_color(theme.muted_foreground),
    }
}

/// Published ports as Docker Desktop shows them: `8080:80`, with `/udp` or
/// `/sctp` for those protocols. The IPv4 and IPv6 bindings of one port are
/// shown once, and unpublished ports are left out.
fn published_ports(container: &Container) -> String {
    let ports: BTreeSet<(u16, u16, &str)> = container
        .ports
        .iter()
        .filter_map(|port| Some((port.host_port?, port.container_port, port.protocol)))
        .collect();
    ports
        .into_iter()
        .map(|(host, inner, protocol)| match protocol {
            "tcp" => format!("{host}:{inner}"),
            _ => format!("{host}:{inner}/{protocol}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn or_dash(text: String) -> String {
    if text.is_empty() {
        "–".to_owned()
    } else {
        text
    }
}

/// How long ago the container was created, such as `3h ago`.
fn created_text(container: &Container, now: SystemTime) -> String {
    container
        .created
        .map(|created| {
            let age = now.duration_since(created).unwrap_or_default();
            format!("{} ago", format_age(age))
        })
        .unwrap_or_default()
}

/// A short age in the largest whole unit, such as `45s`, `5m`, `3h` or `2d`.
fn format_age(age: Duration) -> String {
    let seconds = age.as_secs();
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would bring in `gpui_kit::*`, whose `test`
    // attribute macro (for GPUI's own async tests) shadows the standard one.
    use std::time::{Duration, SystemTime};

    use tugboat_engine::{Container, ContainerState, PortMapping};

    use super::{Filter, created_text, format_age, published_ports};

    fn port(
        host_ip: &str,
        host_port: Option<u16>,
        inner: u16,
        protocol: &'static str,
    ) -> PortMapping {
        PortMapping {
            host_ip: Some(host_ip.to_owned()),
            host_port,
            container_port: inner,
            protocol,
        }
    }

    fn container(name: &str, state: ContainerState) -> Container {
        Container {
            id: format!("{name}-0123456789"),
            name: name.to_owned(),
            image: "nginx:1.29".to_owned(),
            image_id: None,
            image_page: None,
            state,
            status: String::new(),
            ports: vec![port("0.0.0.0", Some(8080), 80, "tcp")],
            created: None,
            compose_project: Some("shop".to_owned()),
        }
    }

    #[test]
    fn ages_use_the_largest_whole_unit() {
        let age = |seconds| format_age(Duration::from_secs(seconds));
        assert_eq!(age(0), "0s");
        assert_eq!(age(59), "59s");
        assert_eq!(age(60), "1m");
        assert_eq!(age(3599), "59m");
        assert_eq!(age(3600), "1h");
        assert_eq!(age(86_399), "23h");
        assert_eq!(age(86_400), "1d");
    }

    #[test]
    fn created_reads_as_time_ago() {
        let created = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let mut web = container("web", ContainerState::Running);
        web.created = Some(created);
        assert_eq!(
            created_text(&web, created + Duration::from_secs(7200)),
            "2h ago"
        );
    }

    #[test]
    fn ports_show_published_bindings_once() {
        let mut web = container("web", ContainerState::Running);
        web.ports = vec![
            port("0.0.0.0", Some(8080), 80, "tcp"),
            port("::", Some(8080), 80, "tcp"),
            port("0.0.0.0", Some(5353), 53, "udp"),
            port("", None, 443, "tcp"),
        ];
        assert_eq!(published_ports(&web), "5353:53/udp, 8080:80");
    }

    #[test]
    fn filter_matches_fields_ignoring_case() {
        let web = container("Web", ContainerState::Exited);
        let filter = |query: &str| Filter {
            query: query.to_owned(),
            running_only: false,
        };
        assert!(filter("").matches(&web));
        assert!(filter("  web ").matches(&web));
        assert!(filter("NGINX").matches(&web));
        assert!(filter("web-0123").matches(&web));
        assert!(filter("8080").matches(&web));
        assert!(filter("shop").matches(&web));
        assert!(!filter("postgres").matches(&web));
    }

    #[test]
    fn running_only_keeps_what_docker_ps_lists() {
        let running_only = Filter {
            query: String::new(),
            running_only: true,
        };
        assert!(running_only.matches(&container("a", ContainerState::Running)));
        assert!(running_only.matches(&container("b", ContainerState::Paused)));
        assert!(running_only.matches(&container("c", ContainerState::Restarting)));
        assert!(!running_only.matches(&container("d", ContainerState::Exited)));
        assert!(!running_only.matches(&container("e", ContainerState::Created)));
    }
}
