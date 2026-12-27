//! Lifecycle actions on containers: start, stop, restart, pause, unpause and
//! remove.

use std::fmt;
use std::sync::{Mutex, PoisonError};

use bollard::errors::Error as BollardError;
use bollard::query_parameters::RemoveContainerOptions;

use crate::connect::{ConnectError, Endpoint, Engine, classify};
use crate::container::ContainerState;

/// Something that can be done to a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Pause,
    Unpause,
    /// Remove the container, stopping it first if it runs. Its anonymous
    /// volumes are kept.
    Remove,
}

impl ContainerAction {
    /// The actions that make sense for a container in `state`, the main one
    /// first. Docker would refuse the others, or they would do nothing.
    pub fn available(state: ContainerState) -> &'static [Self] {
        use ContainerAction::*;
        match state {
            ContainerState::Running => &[Stop, Restart, Pause, Remove],
            ContainerState::Paused => &[Unpause, Stop, Remove],
            ContainerState::Restarting => &[Stop, Remove],
            ContainerState::Created | ContainerState::Exited => &[Start, Remove],
            // A dead container cannot be started again, and one that is
            // stopping is on its way out already: only removal helps.
            ContainerState::Dead | ContainerState::Stopping | ContainerState::Unknown => &[Remove],
            ContainerState::Removing => &[],
        }
    }

    pub fn is_available(self, state: ContainerState) -> bool {
        Self::available(state).contains(&self)
    }

    /// The verb, in lowercase: "start", "unpause".
    pub fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Pause => "pause",
            Self::Unpause => "unpause",
            Self::Remove => "delete",
        }
    }
}

/// Why an action failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionError {
    /// The container no longer exists.
    NotFound,
    /// Docker refused the action in the container's current state; its own
    /// message says why, such as "Container … is not running".
    Conflict(String),
    /// The engine could not be reached.
    EngineUnreachable(ConnectError),
    Other(String),
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("The container no longer exists."),
            Self::Conflict(message) | Self::Other(message) => f.write_str(&sentence(message)),
            Self::EngineUnreachable(error) => {
                write!(f, "The engine could not be reached: {error}.")
            }
        }
    }
}

impl std::error::Error for ActionError {}

/// Docker's messages start in lowercase and lack a full stop.
fn sentence(message: &str) -> String {
    let message = message.trim();
    let mut chars = message.chars();
    let mut sentence: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return "Docker gave no reason.".to_owned(),
    };
    if !sentence.ends_with(['.', '!', '?']) {
        sentence.push('.');
    }
    sentence
}

fn action_error(error: &BollardError) -> ActionError {
    match error {
        BollardError::DockerResponseServerError {
            status_code,
            message,
        } => match status_code {
            404 => ActionError::NotFound,
            409 => ActionError::Conflict(message.clone()),
            _ => ActionError::Other(message.clone()),
        },
        _ => match classify(error) {
            ConnectError::Other(message) => ActionError::Other(message),
            unreachable => ActionError::EngineUnreachable(unreachable),
        },
    }
}

/// Runs actions on the current engine. Cheap to share behind an `Arc`.
///
/// It connects on the first action and keeps the connection, resolving the
/// endpoint the same way the container watcher does. A failed connection is
/// dropped, so the next action connects again.
#[derive(Debug, Default)]
pub struct Actions {
    engine: Mutex<Option<Engine>>,
}

impl Actions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the connection, so the next action connects again: after the
    /// engine went away, or to follow a changed endpoint.
    pub fn reset(&self) {
        *self.slot() = None;
    }

    /// Do `action` to the container with this id.
    ///
    /// Starting a running container, or stopping a stopped one, succeeds.
    pub async fn perform(&self, id: &str, action: ContainerAction) -> Result<(), ActionError> {
        let engine = self.engine().await?;
        let result = run(&engine, id, action)
            .await
            .map_err(|error| action_error(&error));
        if let Err(ActionError::EngineUnreachable(_)) = result {
            self.reset();
        }
        result
    }

    async fn engine(&self) -> Result<Engine, ActionError> {
        if let Some(engine) = self.slot().clone() {
            return Ok(engine);
        }
        // Connect without holding the lock: the lock is synchronous, and two
        // actions racing to connect only cost one extra ping.
        let endpoint = Endpoint::resolve().map_err(ActionError::EngineUnreachable)?;
        let engine = Engine::connect(endpoint)
            .await
            .map_err(ActionError::EngineUnreachable)?;
        *self.slot() = Some(engine.clone());
        Ok(engine)
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Engine>> {
        // The slot only ever holds a whole value, so a panic elsewhere
        // cannot leave it half-written.
        self.engine.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

async fn run(engine: &Engine, id: &str, action: ContainerAction) -> Result<(), BollardError> {
    let docker = &engine.docker;
    match action {
        // "Already started" and "already stopped" (HTTP 304) both count as
        // success: the container ends up as asked.
        ContainerAction::Start => docker.start_container(id, None).await.map(drop),
        // With no options, the engine waits for the container's own stop
        // timeout (10 seconds by default) before it kills it.
        ContainerAction::Stop => docker.stop_container(id, None).await.map(drop),
        ContainerAction::Restart => docker.restart_container(id, None).await,
        ContainerAction::Pause => docker.pause_container(id).await,
        ContainerAction::Unpause => docker.unpause_container(id).await,
        ContainerAction::Remove => {
            let options = RemoveContainerOptions {
                force: true,
                v: false,
                link: false,
            };
            docker.remove_container(id, Some(options)).await
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io;

    use bollard::models::{ContainerCreateBody, ContainerStateStatusEnum};

    use super::*;

    fn server_error(status_code: u16, message: &str) -> BollardError {
        BollardError::DockerResponseServerError {
            status_code,
            message: message.to_owned(),
        }
    }

    #[test]
    fn sorts_docker_errors() {
        assert_eq!(
            action_error(&server_error(404, "No such container: x")),
            ActionError::NotFound
        );
        assert_eq!(
            action_error(&server_error(409, "container x is not running")),
            ActionError::Conflict("container x is not running".to_owned())
        );
        assert_eq!(
            action_error(&server_error(500, "boom")),
            ActionError::Other("boom".to_owned())
        );
        let refused = BollardError::IOError {
            err: io::Error::from(io::ErrorKind::ConnectionRefused),
        };
        assert_eq!(
            action_error(&refused),
            ActionError::EngineUnreachable(ConnectError::EngineNotRunning)
        );
    }

    #[test]
    fn messages_read_as_sentences() {
        assert_eq!(
            ActionError::Conflict("container x is not running".to_owned()).to_string(),
            "Container x is not running."
        );
        assert_eq!(ActionError::Other("done.".to_owned()).to_string(), "Done.");
        assert_eq!(
            ActionError::Other(String::new()).to_string(),
            "Docker gave no reason."
        );
    }

    #[test]
    fn offers_actions_by_state() {
        use ContainerAction::*;
        assert_eq!(
            ContainerAction::available(ContainerState::Running),
            [Stop, Restart, Pause, Remove]
        );
        assert_eq!(
            ContainerAction::available(ContainerState::Exited),
            [Start, Remove]
        );
        assert!(Unpause.is_available(ContainerState::Paused));
        assert!(!Start.is_available(ContainerState::Dead));
        assert!(ContainerAction::available(ContainerState::Removing).is_empty());
    }

    /// The label every resource a test creates carries.
    const TEST_LABEL: &str = "tugboat.test";

    async fn status(engine: &Engine, id: &str) -> Option<ContainerStateStatusEnum> {
        let inspect = engine
            .docker
            .inspect_container(id, None)
            .await
            .expect("inspect the test container");
        inspect.state.and_then(|state| state.status)
    }

    /// Needs a running engine and the `alpine:latest` image; the test pulls
    /// nothing, so that it only creates resources it labels:
    /// `cargo test -p tugboat-engine -- --ignored`.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn runs_every_action() {
        use ContainerAction::*;
        use ContainerStateStatusEnum as S;

        let engine = Engine::connect(Endpoint::resolve().expect("endpoint"))
            .await
            .expect("engine");
        let created = engine
            .docker
            .create_container(
                None,
                ContainerCreateBody {
                    image: Some("alpine:latest".to_owned()),
                    // As PID 1, `sleep` would ignore SIGTERM, and every stop
                    // would wait out the 10-second timeout.
                    cmd: Some(
                        ["sh", "-c", "trap 'exit 0' TERM; sleep 300 & wait"]
                            .map(str::to_owned)
                            .to_vec(),
                    ),
                    labels: Some(HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())])),
                    ..Default::default()
                },
            )
            .await
            .expect("create a test container");
        let id = created.id;
        let actions = Actions::new();

        let steps = [
            (Start, S::RUNNING),
            // Starting a running container is "not modified": no error.
            (Start, S::RUNNING),
            (Pause, S::PAUSED),
            // Offered for paused containers, so it must work on them.
            (Stop, S::EXITED),
            (Start, S::RUNNING),
            (Restart, S::RUNNING),
            (Pause, S::PAUSED),
            (Unpause, S::RUNNING),
            (Stop, S::EXITED),
        ];
        for (action, expected) in steps {
            let result = actions.perform(&id, action).await;
            let now = status(&engine, &id).await;
            if result.is_err() || now != Some(expected) {
                let _ = actions.perform(&id, Remove).await;
                panic!("{action:?}: {result:?}, now {now:?}, expected {expected:?}");
            }
        }

        let refused = actions.perform(&id, Pause).await;
        let removed = actions.perform(&id, Remove).await;
        let again = actions.perform(&id, Remove).await;
        assert!(
            matches!(refused, Err(ActionError::Conflict(_))),
            "{refused:?}"
        );
        assert_eq!(removed, Ok(()));
        assert_eq!(again, Err(ActionError::NotFound));
    }
}
