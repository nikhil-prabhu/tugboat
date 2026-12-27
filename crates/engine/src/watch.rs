//! Live lists of containers, images, volumes and networks, kept up to date
//! from the engine's event stream.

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
use crate::networks::{self, Network};
use crate::volumes::{self, Volume};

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
    /// The volumes, all of them, sorted by name: sent after `Connected` and
    /// whenever one is created or removed.
    Volumes(Vec<Volume>),
    /// The networks, likewise.
    Networks(Vec<Network>),
    /// The engine cannot be reached. The watcher tries again after
    /// `retry_in`. `endpoint` is `None` when it could not even be resolved.
    Failed {
        endpoint: Option<Endpoint>,
        error: ConnectError,
        retry_in: Duration,
    },
}

/// Watch the engine's containers, images, volumes and networks, and report
/// every change on `events`.
///
/// It sends [`WatchEvent::Connected`] with the full container list first,
/// then the other lists, then one event per change, taken from the engine's event stream; it never polls.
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

/// One connection: the full lists, then events until the stream ends.
async fn session(
    endpoint: Endpoint,
    events: &mpsc::Sender<WatchEvent>,
    backoff: &mut Backoff,
) -> SessionEnd {
    match watch_session(endpoint, events, backoff).await {
        Ok(()) => SessionEnd::StreamEnded,
        Err(end) => end,
    }
}

/// Send one event; a closed channel ends the session.
async fn send(events: &mpsc::Sender<WatchEvent>, event: WatchEvent) -> Result<(), SessionEnd> {
    events
        .send(event)
        .await
        .map_err(|_| SessionEnd::ReceiverGone)
}

fn failed(error: &bollard::errors::Error) -> SessionEnd {
    SessionEnd::Failed(classify(error))
}

/// [`session`], with every early end as an `Err`, so `?` can return it.
async fn watch_session(
    endpoint: Endpoint,
    events: &mpsc::Sender<WatchEvent>,
    backoff: &mut Backoff,
) -> Result<(), SessionEnd> {
    let engine = Engine::connect(endpoint.clone())
        .await
        .map_err(SessionEnd::Failed)?;

    // Ask for events from slightly before the lists are taken, so a change
    // between the two is not missed. Replaying an event is harmless: every
    // event only makes us fetch the current state again.
    let since = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|now| now.as_secs().saturating_sub(1))
        .unwrap_or(0)
        .to_string();

    let mut images = ImageIndex::load(&engine)
        .await
        .map_err(SessionEnd::Failed)?;
    let mut containers = list(&engine, None).await.map_err(SessionEnd::Failed)?;
    for container in &mut containers {
        container.image_page = images.page_for(container);
    }
    let volumes = volumes::list(&engine).await.map_err(|e| failed(&e))?;
    let networks = networks::list(&engine).await.map_err(|e| failed(&e))?;
    send(
        events,
        WatchEvent::Connected {
            endpoint,
            containers,
        },
    )
    .await?;
    send(events, WatchEvent::Images(images.images.clone())).await?;
    send(events, WatchEvent::Volumes(volumes)).await?;
    send(events, WatchEvent::Networks(networks)).await?;
    backoff.reset();

    let options = EventsOptions {
        since: Some(since),
        filters: Some(HashMap::from([(
            "type".to_owned(),
            ["container", "image", "volume", "network"]
                .map(str::to_owned)
                .to_vec(),
        )])),
        ..Default::default()
    };
    let mut stream = engine.docker.events(Some(options));
    while let Some(message) = stream.next().await {
        let message = message.map_err(|e| failed(&e))?;
        let action = message.action.as_deref().unwrap_or_default();
        let actor = message.actor.unwrap_or_default();
        // For a network's connect or disconnect: which network, and whether
        // the container joined it.
        let mut membership: Option<(String, bool)> = None;
        let container_id = match message.typ {
            // A pulled, built, tagged or removed image can change where an
            // image came from; containers pick that up on their next change.
            Some(EventMessageTypeEnum::IMAGE) => {
                images = ImageIndex::load(&engine)
                    .await
                    .map_err(SessionEnd::Failed)?;
                send(events, WatchEvent::Images(images.images.clone())).await?;
                continue;
            }
            // Mounts and unmounts, on every container start and stop, change
            // nothing the list shows.
            Some(EventMessageTypeEnum::VOLUME) => {
                if matches!(action, "create" | "destroy" | "prune") {
                    let volumes = volumes::list(&engine).await.map_err(|e| failed(&e))?;
                    send(events, WatchEvent::Volumes(volumes)).await?;
                }
                continue;
            }
            // A container joining or leaving a network changes that
            // container, which has no event of its own for it. (A stopped
            // container that joins one gets no event at all until it
            // starts; until then its row shows the old networks.)
            Some(EventMessageTypeEnum::NETWORK) => match action {
                "connect" | "disconnect" => {
                    let container = actor.attributes.and_then(|mut a| a.remove("container"));
                    let (Some(container), Some(network)) = (container, actor.id) else {
                        continue;
                    };
                    membership = Some((network, action == "connect"));
                    container
                }
                "create" | "destroy" | "remove" | "prune" => {
                    let networks = networks::list(&engine).await.map_err(|e| failed(&e))?;
                    send(events, WatchEvent::Networks(networks)).await?;
                    continue;
                }
                _ => continue,
            },
            _ => match actor.id {
                Some(id) => id,
                None => continue,
            },
        };
        let fetched = match &membership {
            Some((network, joined)) => fetch_member(&engine, &container_id, network, *joined)
                .await
                .map_err(SessionEnd::Failed)?,
            None => fetch(&engine, &container_id)
                .await
                .map_err(SessionEnd::Failed)?,
        };
        let update = match fetched {
            Some(mut container) => {
                // A container of an image we have not seen: list images again.
                if !images.knows(&container) {
                    images = ImageIndex::load(&engine)
                        .await
                        .map_err(SessionEnd::Failed)?;
                    send(events, WatchEvent::Images(images.images.clone())).await?;
                }
                container.image_page = images.page_for(&container);
                WatchEvent::Upsert(container)
            }
            None => WatchEvent::Removed(container_id),
        };
        send(events, update).await?;
    }
    Ok(())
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

/// The container after it joined or left `network`, by id. The engine
/// sends the event a moment before its container list shows the change, so
/// fetch again, briefly, until it does; after half a second, take what the
/// list says.
async fn fetch_member(
    engine: &Engine,
    id: &str,
    network: &str,
    joined: bool,
) -> Result<Option<Container>, ConnectError> {
    let mut container = fetch(engine, id).await?;
    for _ in 0..10 {
        let Some(found) = &container else {
            break;
        };
        let member = found
            .networks
            .iter()
            .any(|attachment| attachment.network_id.as_deref() == Some(network));
        if member == joined {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        container = fetch(engine, id).await?;
    }
    Ok(container)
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

    /// Needs a running engine and `alpine:latest`. Creates a labelled
    /// volume, network and running container, joins the container to the
    /// network, and removes all three.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn reports_volumes_networks_and_a_joined_container() {
        use bollard::models::{NetworkConnectRequest, NetworkCreateRequest, VolumeCreateRequest};

        let engine = crate::testing::engine().await;
        let labels = || Some(HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())]));
        let name = format!("tugboat-test-watch-{}", std::process::id());

        let (sender, mut receiver) = mpsc::channel(64);
        let watcher = tokio::spawn(watch_containers(sender));
        wait_for(&mut receiver, |event| {
            matches!(event, WatchEvent::Networks(_)).then_some(())
        })
        .await;

        engine
            .docker
            .create_volume(VolumeCreateRequest {
                name: Some(name.clone()),
                labels: labels(),
                ..Default::default()
            })
            .await
            .expect("create a test volume");
        wait_for(&mut receiver, |event| match event {
            WatchEvent::Volumes(volumes) if volumes.iter().any(|v| v.name == name) => Some(()),
            _ => None,
        })
        .await;

        let network = engine
            .docker
            .create_network(NetworkCreateRequest {
                name: name.clone(),
                labels: labels(),
                ..Default::default()
            })
            .await
            .expect("create a test network")
            .id;
        wait_for(&mut receiver, |event| match event {
            WatchEvent::Networks(networks) if networks.iter().any(|n| n.id == network) => Some(()),
            _ => None,
        })
        .await;

        // Running: a stopped container that joins a network gets no event
        // until it starts.
        let container = crate::testing::running(&engine, "sleep 60").await;
        engine
            .docker
            .connect_network(
                &network,
                NetworkConnectRequest {
                    container: container.clone(),
                    ..Default::default()
                },
            )
            .await
            .expect("join the network");
        wait_for(&mut receiver, |event| match event {
            WatchEvent::Upsert(c)
                if c.id == container
                    && c.networks
                        .iter()
                        .any(|a| a.network_id.as_deref() == Some(network.as_str())) =>
            {
                Some(())
            }
            _ => None,
        })
        .await;

        crate::testing::remove(&engine, &container).await;
        let removed_network = engine.docker.remove_network(&network).await;
        let removed_volume = engine
            .docker
            .remove_volume(
                &name,
                None::<bollard::query_parameters::RemoveVolumeOptions>,
            )
            .await;
        removed_network.expect("remove the test network");
        removed_volume.expect("remove the test volume");
        wait_for(&mut receiver, |event| match event {
            WatchEvent::Volumes(volumes) if !volumes.iter().any(|v| v.name == name) => Some(()),
            _ => None,
        })
        .await;

        watcher.abort();
    }
}
