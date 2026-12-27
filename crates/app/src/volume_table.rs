//! The Volumes table: which volumes show, and in what order. No GPUI state
//! here, so it can be tested on its own.

use std::collections::HashMap;

use tugboat_engine::Volume;

use crate::column_sort::ColumnSort;

/// What the search box and the switch let through.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VolumeFilter {
    /// Matched, ignoring case, against the name, driver and project.
    pub query: String,
    /// Only volumes no container uses.
    pub unused_only: bool,
}

impl VolumeFilter {
    pub fn is_active(&self) -> bool {
        !self.query.trim().is_empty() || self.unused_only
    }

    fn matches(&self, volume: &Volume, users: usize) -> bool {
        if self.unused_only && users > 0 {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        query.is_empty()
            || volume.name.to_lowercase().contains(&query)
            || volume.driver.to_lowercase().contains(&query)
            || volume
                .compose_project
                .as_ref()
                .is_some_and(|project| project.to_lowercase().contains(&query))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeSortColumn {
    Name,
    Size,
    Created,
}

pub type VolumeSort = ColumnSort<VolumeSortColumn>;

impl Default for VolumeSort {
    fn default() -> Self {
        Self::ascending(VolumeSortColumn::Name)
    }
}

/// After a click on a header: names start A to Z, sizes and dates largest
/// or newest first.
pub fn clicked(sort: VolumeSort, column: VolumeSortColumn) -> VolumeSort {
    sort.clicked(column, column != VolumeSortColumn::Name)
}

/// The rows: indices into `volumes` that pass `filter`, in `sort` order.
/// `users` gives each volume's container count; `sizes` the known sizes, by
/// name. Unknown sizes sort below every known one.
pub fn volume_rows(
    volumes: &[Volume],
    users: impl Fn(&Volume) -> usize,
    sizes: &HashMap<String, u64>,
    filter: &VolumeFilter,
    sort: VolumeSort,
) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..volumes.len())
        .filter(|&ix| filter.matches(&volumes[ix], users(&volumes[ix])))
        .collect();
    rows.sort_by(|&a, &b| {
        let (a, b) = (&volumes[a], &volumes[b]);
        let by_column = match sort.column {
            // Anonymous volumes, named by random hex, go after named ones.
            VolumeSortColumn::Name => a
                .anonymous
                .cmp(&b.anonymous)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            VolumeSortColumn::Size => sizes.get(&a.name).cmp(&sizes.get(&b.name)),
            VolumeSortColumn::Created => a.created.cmp(&b.created),
        };
        sort.directed(by_column).then_with(|| a.name.cmp(&b.name))
    });
    rows
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    fn volume(name: &str, anonymous: bool, created: u64) -> Volume {
        Volume {
            name: name.to_owned(),
            driver: "local".to_owned(),
            mountpoint: String::new(),
            created: Some(UNIX_EPOCH + Duration::from_secs(created)),
            scope: "local".to_owned(),
            labels: Vec::new(),
            options: Vec::new(),
            compose_project: (name == "db").then(|| "shop".to_owned()),
            anonymous,
        }
    }

    fn volumes() -> Vec<Volume> {
        vec![
            volume("db", false, 2),
            volume("0123abcd", true, 3),
            volume("Cache", false, 1),
        ]
    }

    fn names(volumes: &[Volume], rows: &[usize]) -> Vec<String> {
        rows.iter().map(|&ix| volumes[ix].name.clone()).collect()
    }

    #[test]
    fn sorts_by_name_size_and_age() {
        let volumes = volumes();
        let sizes = HashMap::from([("db".to_owned(), 50), ("Cache".to_owned(), 10)]);
        let rows = |sort| volume_rows(&volumes, |_| 0, &sizes, &VolumeFilter::default(), sort);
        // Anonymous last, case ignored.
        assert_eq!(
            names(&volumes, &rows(VolumeSort::default())),
            ["Cache", "db", "0123abcd"]
        );
        let largest = clicked(VolumeSort::default(), VolumeSortColumn::Size);
        assert_eq!(names(&volumes, &rows(largest)), ["db", "Cache", "0123abcd"]);
        let newest = clicked(VolumeSort::default(), VolumeSortColumn::Created);
        assert_eq!(names(&volumes, &rows(newest)), ["0123abcd", "db", "Cache"]);
    }

    #[test]
    fn filters_by_text_and_use() {
        let volumes = volumes();
        let sizes = HashMap::new();
        let by_project = VolumeFilter {
            query: "SHOP".to_owned(),
            unused_only: false,
        };
        let rows = volume_rows(&volumes, |_| 0, &sizes, &by_project, VolumeSort::default());
        assert_eq!(names(&volumes, &rows), ["db"]);

        let unused = VolumeFilter {
            query: String::new(),
            unused_only: true,
        };
        let users = |volume: &Volume| usize::from(volume.name == "db");
        let rows = volume_rows(&volumes, users, &sizes, &unused, VolumeSort::default());
        assert_eq!(names(&volumes, &rows), ["Cache", "0123abcd"]);
    }
}
