//! Lifecycle actions on containers: start, stop, restart, pause, unpause and
//! remove.

use bollard::errors::Error as BollardError;
use bollard::query_parameters::RemoveContainerOptions;

use crate::client::{Client, RequestError};
use crate::connect::Engine;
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

impl Client {
    /// Do `action` to the container with this id.
    ///
    /// Starting a running container, or stopping a stopped one, succeeds.
    pub async fn perform(&self, id: &str, action: ContainerAction) -> Result<(), RequestError> {
        self.request(async |engine| run(&engine, id, action).await)
            .await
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

    use bollard::models::{ContainerCreateBody, ContainerStateStatusEnum};

    use super::*;
    use crate::connect::Endpoint;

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
        let actions = Client::new();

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
            matches!(refused, Err(RequestError::Conflict(_))),
            "{refused:?}"
        );
        assert_eq!(removed, Ok(()));
        assert_eq!(again, Err(RequestError::NotFound));
    }
}
