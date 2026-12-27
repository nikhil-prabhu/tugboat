//! What the container actions look like in the UI: which button a row
//! shows, how many checked containers a bulk action applies to, and the
//! text of the delete confirmation and of failure notifications. No GPUI
//! state here, so it can be tested on its own.

use gpui_kit::assets::IconName;
use tugboat_engine::{Container, ContainerAction, ContainerState, RequestError};

/// A container an action is aimed at: its id for the engine, its name for
/// the messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub state: ContainerState,
}

impl From<&Container> for Target {
    fn from(container: &Container) -> Self {
        Self {
            id: container.id.clone(),
            name: container.name.clone(),
            state: container.state,
        }
    }
}

/// The actions the toolbar offers for checked containers, in order.
pub const BULK_ACTIONS: [ContainerAction; 4] = [
    ContainerAction::Start,
    ContainerAction::Stop,
    ContainerAction::Restart,
    ContainerAction::Remove,
];

pub fn label(action: ContainerAction) -> &'static str {
    match action {
        ContainerAction::Start => "Start",
        ContainerAction::Stop => "Stop",
        ContainerAction::Restart => "Restart",
        ContainerAction::Pause => "Pause",
        ContainerAction::Unpause => "Unpause",
        ContainerAction::Remove => "Delete",
    }
}

pub fn icon(action: ContainerAction) -> IconName {
    match action {
        ContainerAction::Start | ContainerAction::Unpause => IconName::Play,
        ContainerAction::Stop => IconName::Square,
        ContainerAction::Restart => IconName::RotateCw,
        ContainerAction::Pause => IconName::Pause,
        ContainerAction::Remove => IconName::Trash,
    }
}

/// The row's main button: start, stop or unpause, whichever applies.
pub fn primary(state: ContainerState) -> Option<ContainerAction> {
    ContainerAction::available(state)
        .iter()
        .copied()
        .find(|action| {
            matches!(
                action,
                ContainerAction::Start | ContainerAction::Stop | ContainerAction::Unpause
            )
        })
}

/// The actions in the row's "more" menu: what is left after the main button
/// and delete, which has a button of its own.
pub fn secondary(state: ContainerState) -> Vec<ContainerAction> {
    let primary = primary(state);
    ContainerAction::available(state)
        .iter()
        .copied()
        .filter(|action| Some(*action) != primary && *action != ContainerAction::Remove)
        .collect()
}

/// The targets among `targets` that `action` applies to.
pub fn applicable(action: ContainerAction, targets: &[Target]) -> Vec<Target> {
    targets
        .iter()
        .filter(|target| action.is_available(target.state))
        .cloned()
        .collect()
}

/// How many names a message lists before it says "and N more".
const NAMES_SHOWN: usize = 8;

/// The confirmation for deleting `targets`: a title, the names, and notes
/// on what happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteConfirmation {
    pub title: String,
    pub names: Vec<String>,
    pub notes: Vec<String>,
}

pub fn delete_confirmation(targets: &[Target]) -> DeleteConfirmation {
    let title = match targets {
        [only] => format!("Delete {}?", only.name),
        _ => format!("Delete {} containers?", targets.len()),
    };

    let mut names: Vec<String> = targets
        .iter()
        .take(NAMES_SHOWN)
        .map(|target| target.name.clone())
        .collect();
    if targets.len() > NAMES_SHOWN {
        names.push(format!("and {} more", targets.len() - NAMES_SHOWN));
    }

    let running: Vec<&Target> = targets
        .iter()
        .filter(|target| crate::container_table::is_running(target.state))
        .collect();
    let mut notes = Vec::new();
    match (targets, running.as_slice()) {
        (_, []) => {}
        ([_], [_]) => notes.push("It is running and will be stopped first.".to_owned()),
        (_, [one]) => notes.push(format!(
            "{} is running and will be stopped first.",
            one.name
        )),
        (_, many) => notes.push(format!(
            "{} of them are running and will be stopped first.",
            many.len()
        )),
    }
    notes.push(
        "Anonymous volumes are kept; images and named volumes are not affected. \
         This cannot be undone."
            .to_owned(),
    );

    DeleteConfirmation {
        title,
        names,
        notes,
    }
}

/// The confirmation for deleting a Compose project's containers. Tugboat
/// removes only the containers: the project's networks and volumes stay.
pub fn project_delete_confirmation(project: &str, targets: &[Target]) -> DeleteConfirmation {
    let mut confirmation = delete_confirmation(targets);
    confirmation.title = match targets {
        [_] => format!("Delete the container of {project}?"),
        _ => format!("Delete the {} containers of {project}?", targets.len()),
    };
    // The general note on volumes, said for a project instead.
    confirmation.notes.pop();
    confirmation.notes.push(format!(
        "Only the containers are deleted: the project's networks and volumes stay, \
         so no data is lost. `docker compose -p {project} down -v` removes those too. \
         This cannot be undone."
    ));
    confirmation
}

/// The notification for an action that failed on some of its targets: a
/// title and a message, or `None` when nothing failed.
pub fn failure_message(
    action: ContainerAction,
    total: usize,
    failures: &[(Target, RequestError)],
) -> Option<(String, String)> {
    let verb = action.verb();
    match failures {
        [] => None,
        [(target, error)] if total == 1 => Some((
            format!("Couldn't {verb} {}", target.name),
            error.to_string(),
        )),
        _ => {
            let mut lines: Vec<String> = failures
                .iter()
                .take(NAMES_SHOWN)
                .map(|(target, error)| format!("{}: {error}", target.name))
                .collect();
            if failures.len() > NAMES_SHOWN {
                lines.push(format!("and {} more", failures.len() - NAMES_SHOWN));
            }
            Some((
                format!("Couldn't {verb} {} of {total} containers", failures.len()),
                lines.join("\n"),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use tugboat_engine::{ContainerAction, ContainerState, RequestError};

    use super::{
        Target, applicable, delete_confirmation, failure_message, primary,
        project_delete_confirmation, secondary,
    };

    fn target(name: &str, state: ContainerState) -> Target {
        Target {
            id: format!("id-{name}"),
            name: name.to_owned(),
            state,
        }
    }

    #[test]
    fn rows_show_the_main_action_and_the_rest_in_a_menu() {
        use ContainerAction::*;
        assert_eq!(primary(ContainerState::Running), Some(Stop));
        assert_eq!(secondary(ContainerState::Running), [Restart, Pause]);
        assert_eq!(primary(ContainerState::Paused), Some(Unpause));
        assert_eq!(secondary(ContainerState::Paused), [Stop]);
        assert_eq!(primary(ContainerState::Exited), Some(Start));
        assert!(secondary(ContainerState::Exited).is_empty());
        assert_eq!(primary(ContainerState::Dead), None);
    }

    #[test]
    fn bulk_actions_apply_only_where_they_make_sense() {
        let targets = [
            target("web", ContainerState::Running),
            target("db", ContainerState::Exited),
            target("cache", ContainerState::Paused),
        ];
        let names = |action| -> Vec<String> {
            applicable(action, &targets)
                .into_iter()
                .map(|t| t.name)
                .collect()
        };
        assert_eq!(names(ContainerAction::Start), ["db"]);
        assert_eq!(names(ContainerAction::Stop), ["web", "cache"]);
        assert_eq!(names(ContainerAction::Restart), ["web"]);
        assert_eq!(names(ContainerAction::Remove), ["web", "db", "cache"]);
    }

    #[test]
    fn delete_confirmation_names_what_goes() {
        let one = delete_confirmation(&[target("web", ContainerState::Running)]);
        assert_eq!(one.title, "Delete web?");
        assert_eq!(one.names, ["web"]);
        assert_eq!(one.notes[0], "It is running and will be stopped first.");

        let mixed = delete_confirmation(&[
            target("web", ContainerState::Running),
            target("db", ContainerState::Exited),
        ]);
        assert_eq!(mixed.title, "Delete 2 containers?");
        assert_eq!(mixed.notes[0], "web is running and will be stopped first.");

        let many: Vec<Target> = (0..10)
            .map(|i| target(&format!("c{i}"), ContainerState::Exited))
            .collect();
        let many = delete_confirmation(&many);
        assert_eq!(many.names.len(), 9);
        assert_eq!(many.names[8], "and 2 more");
        // Nothing runs, so only the note about volumes.
        assert_eq!(many.notes.len(), 1);
    }

    #[test]
    fn failures_become_one_message() {
        let web = target("web", ContainerState::Exited);
        let refused = RequestError::Conflict("container web is not running".to_owned());

        assert_eq!(failure_message(ContainerAction::Pause, 1, &[]), None);
        assert_eq!(
            failure_message(ContainerAction::Pause, 1, &[(web.clone(), refused.clone())]),
            Some((
                "Couldn't pause web".to_owned(),
                "Container web is not running.".to_owned()
            ))
        );
        let (title, message) =
            failure_message(ContainerAction::Stop, 5, &[(web, RequestError::NotFound)])
                .expect("a message");
        assert_eq!(title, "Couldn't stop 1 of 5 containers");
        assert_eq!(message, "web: The container no longer exists.");
    }

    #[test]
    fn a_project_delete_names_its_containers_and_keeps_its_data() {
        let targets = [
            target("shop-db-1", ContainerState::Running),
            target("shop-web-1", ContainerState::Exited),
        ];
        let confirmation = project_delete_confirmation("shop", &targets);
        assert_eq!(confirmation.title, "Delete the 2 containers of shop?");
        assert_eq!(confirmation.names, ["shop-db-1", "shop-web-1"]);
        assert_eq!(confirmation.notes.len(), 2);
        assert!(confirmation.notes[0].starts_with("shop-db-1 is running"));
        assert!(confirmation.notes[1].contains("no data is lost"));
    }
}
