//! A table of made-up containers.
//!
//! It stands in for the real container list until the engine crate can
//! provide one.

use gpui_kit::component::table::{Column, TableDelegate, TableState};
use gpui_kit::*;

/// One row of fake data.
struct FakeContainer {
    name: String,
    image: &'static str,
    state: &'static str,
    ports: String,
    age_minutes: u64,
}

/// The data behind a `gpui-component` table.
///
/// gpui-component's table splits the work in two: a [`TableState`] entity
/// owns scrolling, selection and column widths, and asks a *delegate* (this
/// type) for the row count and for the element in each cell. The table is
/// virtualised: it only calls `render_td` for the rows on screen, so a long
/// list costs no more to draw than a short one.
pub struct FakeContainers {
    rows: Vec<FakeContainer>,
    columns: Vec<Column>,
}

impl FakeContainers {
    /// `count` deterministic rows, enough to exercise scrolling.
    pub fn new(count: usize) -> Self {
        const IMAGES: [&str; 5] = [
            "nginx:1.29",
            "postgres:18",
            "redis:8",
            "grafana/grafana:12",
            "alpine:3.23",
        ];
        const STATES: [&str; 4] = ["running", "running", "exited", "paused"];

        let rows = (0..count)
            .map(|ix| FakeContainer {
                name: format!("container-{ix:03}"),
                image: IMAGES[ix % IMAGES.len()],
                state: STATES[ix % STATES.len()],
                ports: if ix % 3 == 0 {
                    format!("0.0.0.0:{}->80/tcp", 8000 + ix)
                } else {
                    String::new()
                },
                age_minutes: (ix as u64 * 37) % 10_000,
            })
            .collect();

        let columns = vec![
            Column::new("name", "Name").width(px(200.)),
            Column::new("image", "Image").width(px(200.)),
            Column::new("state", "State").width(px(100.)),
            Column::new("ports", "Ports").width(px(220.)),
            Column::new("age", "Age").width(px(100.)),
        ];

        Self { rows, columns }
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize) -> SharedString {
        let Some(row) = self.rows.get(row_ix) else {
            return SharedString::default();
        };
        match col_ix {
            0 => row.name.clone().into(),
            1 => row.image.into(),
            2 => row.state.into(),
            3 => row.ports.clone().into(),
            4 => format_age(row.age_minutes).into(),
            _ => SharedString::default(),
        }
    }
}

impl TableDelegate for FakeContainers {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        self.cell_text(row_ix, col_ix)
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        Some(self.cell_text(row_ix, col_ix))
    }
}

/// A short, human age such as `5m`, `3h` or `2d`.
fn format_age(minutes: u64) -> String {
    match minutes {
        0..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would bring in `gpui_kit::*`, whose `test`
    // attribute macro (for GPUI's own async tests) shadows the standard one.
    use super::{FakeContainers, format_age};

    #[test]
    fn ages_use_the_largest_whole_unit() {
        assert_eq!(format_age(0), "0m");
        assert_eq!(format_age(59), "59m");
        assert_eq!(format_age(60), "1h");
        assert_eq!(format_age(1439), "23h");
        assert_eq!(format_age(1440), "1d");
    }

    #[test]
    fn rows_are_deterministic() {
        let table = FakeContainers::new(10);
        assert_eq!(table.rows.len(), 10);
        assert_eq!(table.cell_text(3, 0), "container-003");
        assert_eq!(table.cell_text(3, 3), "0.0.0.0:8003->80/tcp");
        assert_eq!(table.cell_text(99, 0), "");
    }
}
