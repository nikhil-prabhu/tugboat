//! The container list's columns, rows and the text in them.
//!
//! The list is laid out like a table, but drawn as plain rows: each column
//! has a minimum width and a share of the spare width, so the columns grow
//! with the window together instead of the last one taking all the slack.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::*;
use tugboat_engine::{Container, ContainerState};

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
    pub fn is_active(&self) -> bool {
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
pub fn is_running(state: ContainerState) -> bool {
    matches!(
        state,
        ContainerState::Running | ContainerState::Paused | ContainerState::Restarting
    )
}

/// The list's columns, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    Check,
    Name,
    Id,
    Image,
    Ports,
    Status,
    Created,
    Cpu,
    Actions,
}

impl Col {
    pub const ALL: [Col; 9] = [
        Col::Check,
        Col::Name,
        Col::Id,
        Col::Image,
        Col::Ports,
        Col::Status,
        Col::Created,
        Col::Cpu,
        Col::Actions,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Col::Check => "",
            Col::Name => "Name",
            Col::Id => "Container ID",
            Col::Image => "Image",
            Col::Ports => "Port(s)",
            Col::Status => "Status",
            Col::Created => "Created",
            Col::Cpu => "CPU %",
            Col::Actions => "Actions",
        }
    }

    /// A cell sized for this column. In a flex row, `flex_basis` is a
    /// column's starting width, `flex_grow` its share of spare width and
    /// `flex_shrink` how readily it gives width back, down to `min_w`, when
    /// the window is narrow. Text in a squeezed cell is truncated.
    pub fn cell(self) -> Div {
        let (basis, grow, min) = match self {
            Col::Check => (36., 0., 36.),
            Col::Name => (200., 3., 120.),
            Col::Id => (124., 0., 112.),
            Col::Image => (180., 3., 100.),
            Col::Ports => (110., 1.5, 70.),
            Col::Status => (150., 2., 80.),
            Col::Created => (90., 0., 80.),
            Col::Cpu => (80., 0., 72.),
            // Four small icon buttons.
            Col::Actions => (136., 0., 136.),
        };
        let cell = div()
            .flex_basis(px(basis))
            .flex_grow(grow)
            .min_w(px(min))
            .overflow_hidden()
            .pr_4();
        // Fixed columns keep their width; the others shrink before them.
        if grow == 0. {
            cell.flex_shrink_0()
        } else {
            cell.flex_shrink_1()
        }
    }
}

/// The columns the table sorts by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Image,
    Status,
    Created,
}

impl SortColumn {
    /// The column a header sorts by, if it sorts.
    pub fn of(col: Col) -> Option<Self> {
        match col {
            Col::Name => Some(Self::Name),
            Col::Image => Some(Self::Image),
            Col::Status => Some(Self::Status),
            Col::Created => Some(Self::Created),
            _ => None,
        }
    }

    /// The first click's direction: A to Z, running first, but newest
    /// first for Created.
    fn starts_descending(self) -> bool {
        self == Self::Created
    }
}

/// How the table is sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub column: SortColumn,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            column: SortColumn::Name,
            descending: false,
        }
    }
}

impl Sort {
    /// After a click on `column`'s header: the same column turns around,
    /// another starts in its own first direction.
    pub fn clicked(self, column: SortColumn) -> Self {
        if column == self.column {
            Self {
                column,
                descending: !self.descending,
            }
        } else {
            Self {
                column,
                descending: column.starts_descending(),
            }
        }
    }
}

/// The order the Status column sorts in: the most active first.
pub fn status_rank(state: ContainerState) -> u8 {
    match state {
        ContainerState::Running => 0,
        ContainerState::Restarting => 1,
        ContainerState::Paused => 2,
        ContainerState::Stopping => 3,
        ContainerState::Created => 4,
        ContainerState::Exited => 5,
        ContainerState::Dead => 6,
        ContainerState::Removing => 7,
        ContainerState::Unknown => 8,
    }
}

/// A container's image as a chip: bold, on a tint of the text colour. With
/// a web page, such as Docker Hub's, it has a link icon and opens the page.
pub fn image_chip(
    id: impl Into<ElementId>,
    image: &str,
    page: Option<String>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (tint, muted) = (theme.foreground, theme.muted_foreground);
    let chip = h_flex()
        .id(id)
        .flex_none()
        .max_w_full()
        .min_w_0()
        .gap_1p5()
        .px_2()
        .py_0p5()
        .rounded(theme.radius)
        .bg(tint.opacity(0.07))
        .font_weight(FontWeight::BOLD)
        .child(div().min_w_0().truncate().child(image.to_owned()));
    // The chip sits in a flex row, so it is as wide as its text, not its
    // cell: a cell is a block, which stretches its children.
    let chip = match page {
        Some(page) => chip
            .cursor_pointer()
            .hover(move |chip| chip.bg(tint.opacity(0.13)))
            .child(
                Icon::new(IconName::ExternalLink)
                    .size_3()
                    .flex_none()
                    .text_color(muted),
            )
            // Keep the press from reaching the row, which would open the
            // container's page.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| cx.open_url(&page))
            .into_any_element(),
        None => chip.into_any_element(),
    };
    h_flex().min_w_0().child(chip).into_any_element()
}

/// How tall each row is. The list is virtualised with `uniform_list`, which
/// needs every row to be the same height.
pub const ROW_HEIGHT: Pixels = px(60.);

/// A coloured dot for running states, a hollow ring for stopped ones: the
/// only colour in the list.
pub fn status_dot(state: ContainerState, cx: &App) -> Div {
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
pub fn published_ports(container: &Container) -> String {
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

pub fn or_dash(text: String) -> String {
    if text.is_empty() {
        "–".to_owned()
    } else {
        text
    }
}

/// How long ago the container was created, such as `3h ago`.
pub fn created_text(container: &Container, now: SystemTime) -> String {
    age_text(container.created, now)
}

/// How long ago `created` was, such as `3d ago`, or a dash.
pub fn age_text(created: Option<SystemTime>, now: SystemTime) -> String {
    created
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
            compose_service: None,
            compose_number: None,
            volumes: Vec::new(),
            networks: Vec::new(),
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
