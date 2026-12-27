//! The Networks table: which networks show, and in what order. No GPUI
//! state here, so it can be tested on its own.

use tugboat_engine::Network;

use crate::column_sort::ColumnSort;

/// What the search box and the switch let through.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkFilter {
    /// Matched, ignoring case, against the name, id, driver, subnets and
    /// project.
    pub query: String,
    /// Only networks without containers that can be removed: the built-in
    /// ones are left out.
    pub unused_only: bool,
}

impl NetworkFilter {
    fn matches(&self, network: &Network, members: usize) -> bool {
        if self.unused_only && (members > 0 || network.is_built_in()) {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&query);
        query.is_empty()
            || has(&network.name)
            || network.id.starts_with(&query)
            || has(&network.driver)
            || network.subnets.iter().any(|subnet| has(subnet))
            || network.compose_project.as_deref().is_some_and(has)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkSortColumn {
    Name,
    Containers,
    Created,
}

pub type NetworkSort = ColumnSort<NetworkSortColumn>;

impl Default for NetworkSort {
    fn default() -> Self {
        Self::ascending(NetworkSortColumn::Name)
    }
}

/// After a click on a header: names start A to Z, counts and dates largest
/// or newest first.
pub fn clicked(sort: NetworkSort, column: NetworkSortColumn) -> NetworkSort {
    sort.clicked(column, column != NetworkSortColumn::Name)
}

/// The rows: indices into `networks` that pass `filter`, in `sort` order.
/// `members` gives each network's container count.
pub fn network_rows(
    networks: &[Network],
    members: impl Fn(&Network) -> usize,
    filter: &NetworkFilter,
    sort: NetworkSort,
) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..networks.len())
        .filter(|&ix| filter.matches(&networks[ix], members(&networks[ix])))
        .collect();
    rows.sort_by(|&a, &b| {
        let (a, b) = (&networks[a], &networks[b]);
        let by_column = match sort.column {
            NetworkSortColumn::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            NetworkSortColumn::Containers => members(a).cmp(&members(b)),
            NetworkSortColumn::Created => a.created.cmp(&b.created),
        };
        sort.directed(by_column).then_with(|| a.id.cmp(&b.id))
    });
    rows
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    fn network(id: &str, name: &str, subnet: &str, created: u64) -> Network {
        Network {
            id: id.to_owned(),
            name: name.to_owned(),
            driver: "bridge".to_owned(),
            scope: "local".to_owned(),
            created: Some(UNIX_EPOCH + Duration::from_secs(created)),
            subnets: vec![subnet.to_owned()],
            gateways: Vec::new(),
            internal: false,
            attachable: false,
            labels: Vec::new(),
            options: Vec::new(),
            compose_project: None,
        }
    }

    fn networks() -> Vec<Network> {
        vec![
            network("c1", "shop_default", "172.22.0.0/16", 3),
            network("a1", "bridge", "172.17.0.0/16", 1),
            network("b1", "Lab", "10.0.0.0/24", 2),
        ]
    }

    fn names(networks: &[Network], rows: &[usize]) -> Vec<String> {
        rows.iter().map(|&ix| networks[ix].name.clone()).collect()
    }

    #[test]
    fn sorts_by_name_members_and_age() {
        let networks = networks();
        let members = |network: &Network| usize::from(network.name == "Lab") * 2;
        let rows = |sort| network_rows(&networks, members, &NetworkFilter::default(), sort);
        assert_eq!(
            names(&networks, &rows(NetworkSort::default())),
            ["bridge", "Lab", "shop_default"]
        );
        let most = clicked(NetworkSort::default(), NetworkSortColumn::Containers);
        assert_eq!(names(&networks, &rows(most))[0], "Lab");
        let newest = clicked(NetworkSort::default(), NetworkSortColumn::Created);
        assert_eq!(
            names(&networks, &rows(newest)),
            ["shop_default", "Lab", "bridge"]
        );
    }

    #[test]
    fn filters_by_text_and_use() {
        let networks = networks();
        let filter = |query: &str, unused_only| NetworkFilter {
            query: query.to_owned(),
            unused_only,
        };
        let rows =
            |filter: NetworkFilter| network_rows(&networks, |_| 0, &filter, NetworkSort::default());
        assert_eq!(names(&networks, &rows(filter("10.0", false))), ["Lab"]);
        assert_eq!(
            names(&networks, &rows(filter("c1", false))),
            ["shop_default"]
        );
        // Built-in networks are never offered as unused.
        assert_eq!(
            names(&networks, &rows(filter("", true))),
            ["Lab", "shop_default"]
        );
    }
}
