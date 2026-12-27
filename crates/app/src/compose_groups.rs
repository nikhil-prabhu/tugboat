//! The Containers table's rows, with each Compose project's containers
//! grouped under a row for the project. No GPUI state here, so it can be
//! tested on its own.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::time::SystemTime;

use tugboat_engine::{Container, ContainerAction};

use crate::container_actions::{Target, applicable};
use crate::container_table::{Filter, Sort, SortColumn, is_running, status_rank};

/// One row of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Project(Project),
    /// Index into the container list. `nested` under a project row.
    Container {
        ix: usize,
        nested: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    /// Every container of the project, as indices into the list; actions
    /// on the project apply to them all, whatever the filter shows.
    pub members: Vec<usize>,
    /// The members the filter lets through, which are listed under it.
    pub shown: Vec<usize>,
    pub collapsed: bool,
}

/// Build the rows from the list.
///
/// - Projects and containers outside one are sorted together by `sort`,
///   each project as one unit, and a project's members among themselves.
/// - A project shows when any member passes the filter, with only those
///   members; the filter matches the project's name too, so searching for a
///   project lists all of it.
/// - A collapsed project hides its members, except while a filter is on,
///   so that no match is hidden.
pub fn group_rows(
    containers: &[Container],
    filter: &Filter,
    collapsed: &HashSet<String>,
    sort: Sort,
) -> Vec<Row> {
    let mut projects: BTreeMap<&str, Project> = BTreeMap::new();
    let mut entries: Vec<(SortKey, Row)> = Vec::new();

    for (ix, container) in containers.iter().enumerate() {
        let passes = filter.matches(container);
        match container.compose_project.as_deref() {
            Some(name) => {
                let project = projects.entry(name).or_insert_with(|| Project {
                    name: name.to_owned(),
                    members: Vec::new(),
                    shown: Vec::new(),
                    collapsed: collapsed.contains(name) && !filter.is_active(),
                });
                project.members.push(ix);
                if passes {
                    project.shown.push(ix);
                }
            }
            None if passes => entries.push((
                SortKey::of(container, sort.column),
                Row::Container { ix, nested: false },
            )),
            None => {}
        }
    }
    for (_, mut project) in projects {
        if project.shown.is_empty() {
            continue;
        }
        let key = SortKey::of_project(&project, containers, sort.column);
        project.shown.sort_by(|&a, &b| {
            sort.order(
                &SortKey::of(&containers[a], sort.column),
                &SortKey::of(&containers[b], sort.column),
            )
        });
        entries.push((key, Row::Project(project)));
    }
    entries.sort_by(|a, b| sort.order(&a.0, &b.0));

    let mut rows = Vec::with_capacity(entries.len());
    for (_, row) in entries {
        if let Row::Project(project) = &row {
            let members: Vec<Row> = if project.collapsed {
                Vec::new()
            } else {
                project
                    .shown
                    .iter()
                    .map(|&ix| Row::Container { ix, nested: true })
                    .collect()
            };
            rows.push(row);
            rows.extend(members);
        } else {
            rows.push(row);
        }
    }
    rows
}

/// What a row sorts by: the sorted column's value, then its name to break
/// ties, always A to Z.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SortKey {
    value: SortValue,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SortValue {
    /// Name and image, compared ignoring case.
    Text(String),
    Rank(u8),
    Time(Option<SystemTime>),
}

impl SortKey {
    fn of(container: &Container, column: SortColumn) -> Self {
        let value = match column {
            SortColumn::Name => SortValue::Text(container.name.to_lowercase()),
            SortColumn::Image => SortValue::Text(container.image.to_lowercase()),
            SortColumn::Status => SortValue::Rank(status_rank(container.state)),
            SortColumn::Created => SortValue::Time(container.created),
        };
        Self {
            value,
            name: container.name.to_lowercase(),
        }
    }

    /// A project sorts by its name, its first image, its most active
    /// member, or its newest member.
    fn of_project(project: &Project, containers: &[Container], column: SortColumn) -> Self {
        let members = || project.members.iter().filter_map(|&ix| containers.get(ix));
        let value = match column {
            SortColumn::Name => SortValue::Text(project.name.to_lowercase()),
            SortColumn::Image => SortValue::Text(
                members()
                    .map(|c| c.image.to_lowercase())
                    .min()
                    .unwrap_or_default(),
            ),
            SortColumn::Status => SortValue::Rank(
                members()
                    .map(|c| status_rank(c.state))
                    .min()
                    .unwrap_or(u8::MAX),
            ),
            SortColumn::Created => SortValue::Time(members().filter_map(|c| c.created).max()),
        };
        Self {
            value,
            name: project.name.to_lowercase(),
        }
    }
}

impl Sort {
    fn order(self, a: &SortKey, b: &SortKey) -> Ordering {
        let by_value = a.value.cmp(&b.value);
        let by_value = if self.descending {
            by_value.reverse()
        } else {
            by_value
        };
        by_value.then_with(|| a.name.cmp(&b.name))
    }
}

/// The containers the rows show, including the members of collapsed
/// projects: what "select all" selects.
pub fn shown_containers(rows: &[Row]) -> Vec<usize> {
    let mut shown = Vec::new();
    for row in rows {
        match row {
            Row::Project(project) if project.collapsed => shown.extend(&project.shown),
            Row::Project(_) => {}
            Row::Container { ix, .. } => shown.push(*ix),
        }
    }
    shown
}

/// How many of a project's containers run, for its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectStatus {
    pub running: usize,
    pub total: usize,
}

impl ProjectStatus {
    pub fn of(project: &Project, containers: &[Container]) -> Self {
        let members = project.members.iter().filter_map(|&ix| containers.get(ix));
        Self {
            running: members.clone().filter(|c| is_running(c.state)).count(),
            total: members.count(),
        }
    }

    pub fn text(&self) -> String {
        format!("{} of {} running", self.running, self.total)
    }
}

/// The project's main button: stop while any member runs, otherwise start.
pub fn project_primary(targets: &[Target]) -> Option<ContainerAction> {
    [ContainerAction::Stop, ContainerAction::Start]
        .into_iter()
        .find(|action| !applicable(*action, targets).is_empty())
}

/// The actions in the project's "more" menu: those that apply to any
/// member, other than the main one and delete.
pub fn project_secondary(targets: &[Target]) -> Vec<ContainerAction> {
    let primary = project_primary(targets);
    [
        ContainerAction::Start,
        ContainerAction::Stop,
        ContainerAction::Restart,
        ContainerAction::Pause,
        ContainerAction::Unpause,
    ]
    .into_iter()
    .filter(|action| Some(*action) != primary && !applicable(*action, targets).is_empty())
    .collect()
}

#[cfg(test)]
mod tests {
    use tugboat_engine::ContainerState;

    use super::*;

    fn container(name: &str, project: Option<&str>, state: ContainerState) -> Container {
        Container {
            id: format!("id-{name}"),
            name: name.to_owned(),
            image: "alpine".to_owned(),
            image_id: None,
            image_page: None,
            state,
            status: String::new(),
            ports: Vec::new(),
            created: None,
            compose_project: project.map(str::to_owned),
            compose_service: None,
            compose_number: None,
            volumes: Vec::new(),
            networks: Vec::new(),
        }
    }

    /// Sorted by name, as the list keeps it.
    fn list() -> Vec<Container> {
        use ContainerState::{Exited, Running};
        let mut list = vec![
            container("alpha", None, Running),
            container("shop-db-1", Some("shop"), Running),
            container("shop-web-1", Some("shop"), Exited),
            container("zed", None, Exited),
            container("blog-app-1", Some("blog"), Running),
        ];
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    /// The rows as text: `[project]`, nested `  name`, or `name`.
    fn describe(rows: &[Row], containers: &[Container]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Row::Project(project) => format!("[{}]", project.name),
                Row::Container { ix, nested } => {
                    let indent = if *nested { "  " } else { "" };
                    format!("{indent}{}", containers[*ix].name)
                }
            })
            .collect()
    }

    #[test]
    fn groups_projects_among_the_other_containers() {
        let list = list();
        let rows = group_rows(&list, &Filter::default(), &HashSet::new(), Sort::default());
        assert_eq!(
            describe(&rows, &list),
            [
                "alpha",
                "[blog]",
                "  blog-app-1",
                "[shop]",
                "  shop-db-1",
                "  shop-web-1",
                "zed"
            ]
        );
    }

    #[test]
    fn collapsed_projects_hide_their_members_unless_filtering() {
        let list = list();
        let collapsed = HashSet::from(["shop".to_owned()]);
        let rows = group_rows(&list, &Filter::default(), &collapsed, Sort::default());
        assert_eq!(
            describe(&rows, &list),
            ["alpha", "[blog]", "  blog-app-1", "[shop]", "zed"]
        );
        // Select all still takes the hidden members.
        assert_eq!(shown_containers(&rows).len(), 5);

        let filter = Filter {
            query: "web".to_owned(),
            running_only: false,
        };
        let rows = group_rows(&list, &filter, &collapsed, Sort::default());
        assert_eq!(describe(&rows, &list), ["[shop]", "  shop-web-1"]);
    }

    #[test]
    fn a_filter_shows_matching_members_and_keeps_all_for_actions() {
        let list = list();
        let filter = Filter {
            query: String::new(),
            running_only: true,
        };
        let rows = group_rows(&list, &filter, &HashSet::new(), Sort::default());
        assert_eq!(
            describe(&rows, &list),
            ["alpha", "[blog]", "  blog-app-1", "[shop]", "  shop-db-1"]
        );
        let Some(Row::Project(shop)) = rows.get(3) else {
            panic!("expected the shop project");
        };
        assert_eq!(shop.members.len(), 2);
        assert_eq!(ProjectStatus::of(shop, &list).text(), "1 of 2 running");

        // Searching for the project's name lists all of it.
        let filter = Filter {
            query: "shop".to_owned(),
            running_only: false,
        };
        let rows = group_rows(&list, &filter, &HashSet::new(), Sort::default());
        assert_eq!(
            describe(&rows, &list),
            ["[shop]", "  shop-db-1", "  shop-web-1"]
        );
    }

    #[test]
    fn project_actions_follow_their_members() {
        use ContainerState::{Exited, Paused, Running};
        let target = |state| Target {
            id: String::new(),
            name: String::new(),
            state,
        };
        let mixed = [target(Running), target(Exited)];
        assert_eq!(project_primary(&mixed), Some(ContainerAction::Stop));
        assert_eq!(
            project_secondary(&mixed),
            [
                ContainerAction::Start,
                ContainerAction::Restart,
                ContainerAction::Pause
            ]
        );

        let stopped = [target(Exited)];
        assert_eq!(project_primary(&stopped), Some(ContainerAction::Start));
        assert!(project_secondary(&stopped).is_empty());

        let paused = [target(Paused)];
        assert_eq!(project_secondary(&paused), [ContainerAction::Unpause]);
    }

    #[test]
    fn sorts_projects_as_units_and_their_members_inside() {
        use std::time::{Duration, UNIX_EPOCH};

        let mut list = list();
        let at = |seconds| Some(UNIX_EPOCH + Duration::from_secs(seconds));
        for container in &mut list {
            container.created = match container.name.as_str() {
                "alpha" => at(10),
                "blog-app-1" => at(20),
                "shop-db-1" => at(30),
                "shop-web-1" => at(50),
                _ => at(40), // zed
            };
        }
        let rows = |sort| {
            describe(
                &group_rows(&list, &Filter::default(), &HashSet::new(), sort),
                &list,
            )
        };

        // Newest first: shop's newest member (50) puts it first.
        let newest = Sort::default().clicked(SortColumn::Created);
        assert!(newest.descending);
        assert_eq!(
            rows(newest),
            [
                "[shop]",
                "  shop-web-1",
                "  shop-db-1",
                "zed",
                "[blog]",
                "  blog-app-1",
                "alpha"
            ]
        );

        // Running first; ties by name. shop has a running member.
        let status = Sort::default().clicked(SortColumn::Status);
        assert_eq!(
            rows(status),
            [
                "alpha",
                "[blog]",
                "  blog-app-1",
                "[shop]",
                "  shop-db-1",
                "  shop-web-1",
                "zed"
            ]
        );

        // Clicking Name again turns it around.
        let reversed = Sort::default().clicked(SortColumn::Name);
        assert!(reversed.descending);
        assert_eq!(rows(reversed).first().map(String::as_str), Some("zed"));
        assert_eq!(rows(reversed).last().map(String::as_str), Some("alpha"));
    }
}
