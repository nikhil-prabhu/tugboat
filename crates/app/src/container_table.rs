//! The container table.

use std::time::{Duration, SystemTime};

use gpui_kit::component::table::{Column, TableDelegate, TableState};
use gpui_kit::*;
use tugboat_engine::Container;

use crate::containers::ContainersState;

/// The data behind the `gpui-component` table.
///
/// gpui-component's table splits the work in two: a [`TableState`] entity
/// owns scrolling, selection and column widths, and asks a *delegate* (this
/// type) for the row count and for the element in each cell. The table is
/// virtualised: it only calls `render_td` for the rows on screen, so a long
/// list costs no more to draw than a short one.
///
/// The delegate keeps no rows of its own. It holds a handle to the
/// [`ContainersState`] entity and reads the current list through `cx` each
/// time the table asks, so there is one copy of the data.
pub struct ContainerTable {
    containers: Entity<ContainersState>,
    columns: Vec<Column>,
}

impl ContainerTable {
    pub fn new(containers: Entity<ContainersState>) -> Self {
        let columns = vec![
            Column::new("name", "Name").width(px(220.)),
            Column::new("image", "Image").width(px(240.)),
            Column::new("state", "State").width(px(100.)),
            Column::new("ports", "Ports").width(px(260.)),
            Column::new("age", "Age").width(px(80.)),
        ];
        Self {
            containers,
            columns,
        }
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, cx: &App) -> SharedString {
        let list = self.containers.read(cx).list();
        list.containers()
            .get(row_ix)
            .map(|container| cell_text(container, col_ix, SystemTime::now()))
            .unwrap_or_default()
    }
}

impl TableDelegate for ContainerTable {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, cx: &App) -> usize {
        self.containers.read(cx).list().containers().len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        self.cell_text(row_ix, col_ix, cx)
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, cx: &App) -> Option<SharedString> {
        Some(self.cell_text(row_ix, col_ix, cx))
    }
}

/// The text of one cell, with ages measured from `now`.
fn cell_text(container: &Container, col_ix: usize, now: SystemTime) -> SharedString {
    match col_ix {
        0 => container.name.clone().into(),
        1 => container.image.clone().into(),
        2 => container.state.label().into(),
        3 => container
            .ports
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
            .into(),
        4 => container
            .created
            .map(|created| format_age(now.duration_since(created).unwrap_or_default()))
            .unwrap_or_default()
            .into(),
        _ => SharedString::default(),
    }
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

    use super::{cell_text, format_age};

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
    fn cells_show_state_ports_and_age() {
        let created = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let container = Container {
            id: "id".to_owned(),
            name: "web".to_owned(),
            image: "nginx".to_owned(),
            state: ContainerState::Exited,
            ports: vec![
                PortMapping {
                    host_ip: Some("0.0.0.0".to_owned()),
                    host_port: Some(8080),
                    container_port: 80,
                    protocol: "tcp",
                },
                PortMapping {
                    host_ip: None,
                    host_port: None,
                    container_port: 443,
                    protocol: "tcp",
                },
            ],
            created: Some(created),
            compose_project: None,
        };
        let now = created + Duration::from_secs(7200);
        assert_eq!(cell_text(&container, 2, now), "exited");
        assert_eq!(
            cell_text(&container, 3, now),
            "0.0.0.0:8080->80/tcp, 443/tcp"
        );
        assert_eq!(cell_text(&container, 4, now), "2h");
    }
}
