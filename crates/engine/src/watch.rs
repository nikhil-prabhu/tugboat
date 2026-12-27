//! A live container list, kept up to date from the engine's event stream.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime};

use bollard::models::EventMessageTypeEnum;
use bollard::query_parameters::{EventsOptions, ListContainersOptions, ListImagesOptions};
use futures_util::StreamExt as _;
use tokio::sync::mpsc;

use crate::connect::{ConnectError, Endpoint, Engine, classify};
use crate::container::Container;
use crate::image_ref::{self, ImageOrigin};
use crate::images::{Image, images_from};

/// What [`watch_containers`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// Connected (or reconnected): the full list, replacing any earlier one.
    Connected {
        endpoint: Endpoint,
        containers: Vec<Container>,
    },
    /// A container was created or changed.
    Upsert(Container),
    /// The container with this id is gone.
    Removed(String),
    /// The images, all of them: sent after `Connected` and whenever they
    /// change.
    Images(Vec<Image>),
    /// The engine cannot be reached. The watcher tries again after
    /// `retry_in`. `endpoint` is `None` when it could not even be resolved.
    Failed {
        endpoint: Option<Endpoint>,
        error: ConnectError,
        retry_in: Duration,
    },
}

/// Watch the engine's containers and report every change on `events`.
///
/// It sends [`WatchEvent::Connected`] with the full list first, then one
/// event per change, taken from the engine's event stream; it never polls.
/// When the connection fails or drops, it reports [`WatchEvent::Failed`] and
/// keeps retrying with backoff, resolving the endpoint again each time so a
/// changed `DOCKER_CONTEXT` or a started engine is picked up. After a
/// reconnect the full list is sent again.
///
/// It returns when the receiver of `events` is dropped, so dropping the
/// receiver (or aborting the task) stops it.
pub async fn watch_containers(events: mpsc::Sender<WatchEvent>) {
    let mut backoff = Backoff::default();
    loop {
        let (endpoint, error) = match Endpoint::resolve() {
            Ok(endpoint) => match session(endpoint.clone(), &events, &mut backoff).await {
                SessionEnd::ReceiverGone => return,
                // The engine closed the stream, for example on a restart.
                // Try again at once: a stopped engine fails to connect and
                // is reported then.
                SessionEnd::StreamEnded => continue,
                SessionEnd::Failed(error) => (Some(endpoint), error),
            },
            Err(error) => (None, error),
        };

        let retry_in = backoff.next_delay();
        let failed = WatchEvent::Failed {
            endpoint,
            error,
            retry_in,
        };
        if events.send(failed).await.is_err() {
            return;
        }
        tokio::time::sleep(retry_in).await;
    }
}

enum SessionEnd {
    ReceiverGone,
    StreamEnded,
    Failed(ConnectError),
}

/// One connection: the full list, then events until the stream ends.
async fn session(
    endpoint: Endpoint,
    events: &mpsc::Sender<WatchEvent>,
    backoff: &mut Backoff,
) -> SessionEnd {
    let engine = match Engine::connect(endpoint.clone()).await {
        Ok(engine) => engine,
        Err(error) => return SessionEnd::Failed(error),
    };

    // Ask for events from slightly before the list is taken, so a change
    // between the two is not missed. Replaying an event is harmless: every
    // event only makes us fetch that container's current state again.
    let since = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|now| now.as_secs().saturating_sub(1))
        .unwrap_or(0)
        .to_string();

    let mut images = match ImageIndex::load(&engine).await {
        Ok(images) => images,
        Err(error) => return SessionEnd::Failed(error),
    };
    let mut containers = match list(&engine, None).await {
        Ok(containers) => containers,
        Err(error) => return SessionEnd::Failed(error),
    };
    for container in &mut containers {
        container.image_page = images.page_for(container);
    }
    let connected = WatchEvent::Connected {
        endpoint,
        containers,
    };
    if events.send(connected).await.is_err()
        || events
            .send(WatchEvent::Images(images.images.clone()))
            .await
            .is_err()
    {
        return SessionEnd::ReceiverGone;
    }
    backoff.reset();

    let options = EventsOptions {
        since: Some(since),
        filters: Some(HashMap::from([(
            "type".to_owned(),
            vec!["container".to_owned(), "image".to_owned()],
        )])),
        ..Default::default()
    };
    let mut stream = engine.docker.events(Some(options));
    while let Some(message) = stream.next().await {
        let message = match message {
            Ok(message) => message,
            Err(error) => return SessionEnd::Failed(classify(&error)),
        };
        // A pulled, built, tagged or removed image can change where an
        // image came from; containers pick that up on their next change.
        if message.typ == Some(EventMessageTypeEnum::IMAGE) {
            match ImageIndex::load(&engine).await {
                Ok(loaded) => images = loaded,
                Err(error) => return SessionEnd::Failed(error),
            }
            if events
                .send(WatchEvent::Images(images.images.clone()))
                .await
                .is_err()
            {
                return SessionEnd::ReceiverGone;
            }
            continue;
        }
        let Some(id) = message.actor.and_then(|actor| actor.id) else {
            continue;
        };
        let update = match fetch(&engine, &id).await {
            Ok(Some(mut container)) => {
                // A container of an image we have not seen: list images again.
                if !images.knows(&container) {
                    match ImageIndex::load(&engine).await {
                        Ok(loaded) => images = loaded,
                        Err(error) => return SessionEnd::Failed(error),
                    }
                    if events
                        .send(WatchEvent::Images(images.images.clone()))
                        .await
                        .is_err()
                    {
                        return SessionEnd::ReceiverGone;
                    }
                }
                container.image_page = images.page_for(&container);
                WatchEvent::Upsert(container)
            }
            Ok(None) => WatchEvent::Removed(id),
            Err(error) => return SessionEnd::Failed(error),
        };
        if events.send(update).await.is_err() {
            return SessionEnd::ReceiverGone;
        }
    }
    SessionEnd::StreamEnded
}

/// All containers, stopped ones included; with `id`, only that one.
async fn list(engine: &Engine, id: Option<&str>) -> Result<Vec<Container>, ConnectError> {
    let options = ListContainersOptions {
        all: true,
        filters: id.map(|id| HashMap::from([("id".to_owned(), vec![id.to_owned()])])),
        ..Default::default()
    };
    let summaries = engine
        .docker
        .list_containers(Some(options))
        .await
        .map_err(|error| classify(&error))?;
    Ok(summaries
        .into_iter()
        .filter_map(Container::from_summary)
        .collect())
}

/// The container with exactly this id, or `None` if it no longer exists.
async fn fetch(engine: &Engine, id: &str) -> Result<Option<Container>, ConnectError> {
    // The `id` filter matches prefixes, so check for the exact id.
    Ok(list(engine, Some(id))
        .await?
        .into_iter()
        .find(|container| container.id == id))
}

/// The engine's images: which exist, and where each came from.
struct ImageIndex {
    ids: HashSet<String>,
    origins: HashMap<String, ImageOrigin>,
    images: Vec<Image>,
}

impl ImageIndex {
    async fn load(engine: &Engine) -> Result<Self, ConnectError> {
        let options = ListImagesOptions {
            // Origins are reported per platform manifest.
            manifests: true,
            identity: true,
            ..Default::default()
        };
        let images = engine
            .docker
            .list_images(Some(options))
            .await
            .map_err(|error| classify(&error))?;
        let ids = images.iter().map(|image| image.id.clone()).collect();
        let origins = image_ref::origins(images.clone());
        let list = images_from(&images, &origins);
        Ok(Self {
            ids,
            origins,
            images: list,
        })
    }

    /// Whether the container's image was in the list. A container whose
    /// image id is unknown to the engine (`None`) counts as known.
    fn knows(&self, container: &Container) -> bool {
        container
            .image_id
            .as_ref()
            .is_none_or(|id| self.ids.contains(id))
    }

    fn page_for(&self, container: &Container) -> Option<String> {
        let origin = container
            .image_id
            .as_ref()
            .and_then(|id| self.origins.get(id));
        image_ref::image_page(&container.image, origin)
    }
}

/// Retry delays: 1 s, doubling up to 10 s.
#[derive(Debug, Default)]
struct Backoff {
    failures: u32,
}

impl Backoff {
    const FIRST: Duration = Duration::from_secs(1);
    const MAX: Duration = Duration::from_secs(10);

    fn next_delay(&mut self) -> Duration {
        let delay = Self::FIRST.saturating_mul(1 << self.failures.min(4));
        self.failures = self.failures.saturating_add(1);
        delay.min(Self::MAX)
    }

    fn reset(&mut self) {
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use bollard::models::ContainerCreateBody;
    use bollard::query_parameters::RemoveContainerOptions;

    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_cap_and_resets() {
        let mut backoff = Backoff::default();
        let delays: Vec<u64> = (0..6).map(|_| backoff.next_delay().as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 10, 10]);
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
    }

    /// The label every resource a test creates carries.
    const TEST_LABEL: &str = "tugboat.test";

    /// Wait for the first event that `pick` accepts.
    async fn wait_for<T>(
        receiver: &mut mpsc::Receiver<WatchEvent>,
        mut pick: impl FnMut(WatchEvent) -> Option<T>,
    ) -> T {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let event = receiver.recv().await.expect("watcher stopped");
                if let WatchEvent::Failed { error, .. } = &event {
                    panic!("watcher failed: {error}");
                }
                if let Some(found) = pick(event) {
                    return found;
                }
            }
        })
        .await
        .expect("timed out waiting for an event")
    }

    /// Needs a running engine and the `alpine:latest` image; the test pulls
    /// nothing, so that it only creates resources it labels:
    /// `cargo test -p tugboat-engine -- --ignored`.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn reports_a_created_and_a_removed_container() {
        const IMAGE: &str = "alpine:latest";

        let engine = Engine::connect(Endpoint::resolve().expect("endpoint"))
            .await
            .expect("engine");

        let (sender, mut receiver) = mpsc::channel(64);
        let watcher = tokio::spawn(watch_containers(sender));
        wait_for(&mut receiver, |event| {
            matches!(event, WatchEvent::Connected { .. }).then_some(())
        })
        .await;

        let created = engine
            .docker
            .create_container(
                None,
                ContainerCreateBody {
                    image: Some(IMAGE.to_owned()),
                    cmd: Some(vec!["true".to_owned()]),
                    labels: Some(HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())])),
                    ..Default::default()
                },
            )
            .await
            .expect("create a test container");
        let id = created.id;

        wait_for(&mut receiver, |event| match event {
            WatchEvent::Upsert(container) if container.id == id => Some(()),
            _ => None,
        })
        .await;

        engine
            .docker
            .remove_container(
                &id,
                Some(RemoveContainerOptions {
                    force: true,
                    ..Default::default()
                }),
            )
            .await
            .expect("remove the test container");

        wait_for(&mut receiver, |event| match event {
            WatchEvent::Removed(removed) if removed == id => Some(()),
            _ => None,
        })
        .await;

        watcher.abort();
    }
}
