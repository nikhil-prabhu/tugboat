//! Helpers for the tests that need a live engine. They create and remove
//! only containers labelled `tugboat.test=true`, and pull nothing.

use std::collections::HashMap;

use bollard::models::ContainerCreateBody;
use bollard::query_parameters::RemoveContainerOptions;

use crate::connect::{Endpoint, Engine};

pub const TEST_LABEL: &str = "tugboat.test";

pub async fn engine() -> Engine {
    Engine::connect(Endpoint::resolve().expect("endpoint"))
        .await
        .expect("engine")
}

/// Create and start a labelled `alpine:latest` container running `script`
/// in `sh`.
pub async fn running(engine: &Engine, script: &str) -> String {
    let created = engine
        .docker
        .create_container(
            None,
            ContainerCreateBody {
                image: Some("alpine:latest".to_owned()),
                cmd: Some(vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()]),
                labels: Some(HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())])),
                ..Default::default()
            },
        )
        .await
        .expect("create a test container");
    engine
        .docker
        .start_container(&created.id, None)
        .await
        .expect("start the test container");
    created.id
}

pub async fn remove(engine: &Engine, id: &str) {
    let options = RemoveContainerOptions {
        force: true,
        ..Default::default()
    };
    let _ = engine.docker.remove_container(id, Some(options)).await;
}
