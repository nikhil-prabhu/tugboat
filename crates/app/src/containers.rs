//! The live container list: the state layer between the engine and views.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{Context, EventEmitter, Task};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tugboat_engine::{
    Client, ConnectError, Container, ContainerAction, Endpoint, Image, Network, RequestError,
    Volume, WatchEvent, watch_containers,
};

use crate::container_actions::Target;
use crate::runtime::Tokio;

/// How the connection to the engine stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Connected,
    /// Not connected; the watcher tries again after `retry_in`.
    Failed {
        error: ConnectError,
        retry_in: Duration,
    },
}

/// The list and the connection status, with no GPUI in it, so the logic
/// that applies engine events can be tested on its own.
#[derive(Debug)]
pub struct ContainerList {
    endpoint: Option<Endpoint>,
    connection: Connection,
    /// Sorted by name.
    containers: Vec<Container>,
    /// The engine's images, volumes and networks, from the same watch.
    /// Volumes and networks come sorted by name.
    images: Vec<Image>,
    volumes: Vec<Volume>,
    networks: Vec<Network>,
}

impl ContainerList {
    fn new() -> Self {
        Self {
            endpoint: None,
            connection: Connection::Connecting,
            containers: Vec::new(),
            images: Vec::new(),
            volumes: Vec::new(),
            networks: Vec::new(),
        }
    }

    pub fn endpoint(&self) -> Option<&Endpoint> {
        self.endpoint.as_ref()
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn containers(&self) -> &[Container] {
        &self.containers
    }

    pub fn images(&self) -> &[Image] {
        &self.images
    }

    pub fn volumes(&self) -> &[Volume] {
        &self.volumes
    }

    pub fn networks(&self) -> &[Network] {
        &self.networks
    }

    /// The containers, running or not, that mount the volume with this name.
    pub fn volume_users(&self, name: &str) -> impl Iterator<Item = &Container> {
        self.containers
            .iter()
            .filter(move |c| c.volumes.iter().any(|mount| mount.volume == name))
    }

    /// The containers attached to the network, running or not.
    pub fn network_members<'a>(
        &'a self,
        network: &'a Network,
    ) -> impl Iterator<Item = &'a Container> {
        self.containers.iter().filter(|c| {
            c.networks
                .iter()
                .any(|attachment| match &attachment.network_id {
                    Some(id) => *id == network.id,
                    None => attachment.network == network.name,
                })
        })
    }

    /// How many containers, running or not, use the image with this id.
    pub fn containers_using(&self, image_id: &str) -> usize {
        self.containers
            .iter()
            .filter(|c| c.image_id.as_deref() == Some(image_id))
            .count()
    }

    fn apply(&mut self, event: WatchEvent) {
        match event {
            WatchEvent::Connected {
                endpoint,
                containers,
            } => {
                self.endpoint = Some(endpoint);
                self.connection = Connection::Connected;
                self.containers = containers;
                self.sort();
            }
            WatchEvent::Upsert(container) => {
                match self.containers.iter_mut().find(|c| c.id == container.id) {
                    Some(existing) => *existing = container,
                    None => self.containers.push(container),
                }
                // A rename can move a row, so sort after a replace too.
                self.sort();
            }
            WatchEvent::Removed(id) => self.containers.retain(|c| c.id != id),
            WatchEvent::Images(images) => self.images = images,
            WatchEvent::Volumes(volumes) => self.volumes = volumes,
            WatchEvent::Networks(networks) => self.networks = networks,
            WatchEvent::Failed {
                endpoint,
                error,
                retry_in,
            } => {
                if endpoint.is_some() {
                    self.endpoint = endpoint;
                }
                self.connection = Connection::Failed { error, retry_in };
                // The list may be stale by the time we reconnect, and a
                // reconnect sends a full one, so do not show the old rows.
                self.containers.clear();
                self.images.clear();
                self.volumes.clear();
                self.networks.clear();
            }
        }
    }

    fn sort(&mut self) {
        self.containers.sort_by(|a, b| a.name.cmp(&b.name));
    }
}

/// The entity views read the container list from.
///
/// It runs [`watch_containers`] on the Tokio runtime and a GPUI task that
/// receives its events, applies them and calls `cx.notify()`, which tells
/// every view that observes this entity to render again.
pub struct ContainersState {
    list: ContainerList,
    watcher: Option<Watcher>,
    /// Makes requests other than the watch: actions, inspect and exec.
    /// Shared with the Tokio tasks that use it.
    client: Arc<Client>,
    /// The action running on each container, by id. A container has at
    /// most one at a time; its buttons are disabled meanwhile.
    pending: HashMap<String, ContainerAction>,
}

/// Emitted when an action, on one container or several, has finished on
/// all of them. Successes need no message: the list shows their effect,
/// from the engine's events.
#[derive(Debug)]
pub struct ActionsFinished {
    pub action: ContainerAction,
    pub total: usize,
    pub failures: Vec<(Target, RequestError)>,
}

// Declares that this entity emits `ActionsFinished`, so views can
// `subscribe` to it.
impl EventEmitter<ActionsFinished> for ContainersState {}

/// The two halves of a running watch. Dropping it stops both.
struct Watcher {
    engine_task: tokio::task::JoinHandle<()>,
    /// A GPUI [`Task`] is cancelled when dropped, so holding it here ties
    /// the receiving loop to this entity's lifetime.
    _ui_task: Task<()>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Tokio tasks keep running when their handle is dropped, so abort it
        // explicitly. (It would also stop on its own once it notices that
        // the channel's receiver is gone.)
        self.engine_task.abort();
    }
}

impl ContainersState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut state = Self {
            list: ContainerList::new(),
            watcher: None,
            client: Arc::new(Client::new()),
            pending: HashMap::new(),
        };
        state.start(cx);
        state
    }

    pub fn list(&self) -> &ContainerList {
        &self.list
    }

    /// The client for requests to the engine.
    pub fn client(&self) -> &Arc<Client> {
        &self.client
    }

    /// The container with this id, if the list has it.
    pub fn container(&self, id: &str) -> Option<&Container> {
        self.list
            .containers
            .iter()
            .find(|container| container.id == id)
    }

    /// The action running on the container with this id, if any.
    pub fn pending(&self, id: &str) -> Option<ContainerAction> {
        self.pending.get(id).copied()
    }

    /// Reconnect now instead of waiting for the next automatic retry.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.client.reset();
        self.start(cx);
    }

    /// Do `action` to every target at once, skipping those that already
    /// have an action running, then emit [`ActionsFinished`].
    pub fn perform(
        &mut self,
        action: ContainerAction,
        targets: Vec<Target>,
        cx: &mut Context<Self>,
    ) {
        let targets: Vec<Target> = targets
            .into_iter()
            .filter(|target| !self.pending.contains_key(&target.id))
            .collect();
        if targets.is_empty() {
            return;
        }
        for target in &targets {
            self.pending.insert(target.id.clone(), action);
        }
        cx.notify();

        let total = targets.len();
        let ids: Vec<String> = targets.iter().map(|target| target.id.clone()).collect();
        let client = self.client.clone();
        // On Tokio, where bollard's requests must run: one task per
        // container, so a slow stop does not hold up the others.
        let engine_task = Tokio::handle(cx).spawn(async move {
            let mut running = JoinSet::new();
            for target in targets {
                let client = client.clone();
                running.spawn(async move {
                    let result = client.perform(&target.id, action).await;
                    (target, result)
                });
            }
            let mut failures = Vec::new();
            while let Some(joined) = running.join_next().await {
                // A task can only fail to join by panicking, which bollard
                // does not do on its results; nothing to report then.
                if let Ok((target, Err(error))) = joined {
                    failures.push((target, error));
                }
            }
            failures
        });

        // Back on the UI thread: wait for the Tokio task without blocking,
        // then clear the pending marks. `detach` lets the task run to the
        // end; it holds only a weak handle, so it cannot keep the state
        // alive.
        cx.spawn(async move |this, cx| {
            let failures = engine_task.await.unwrap_or_default();
            let _ = this.update(cx, |state, cx| {
                for id in &ids {
                    state.pending.remove(id);
                }
                cx.emit(ActionsFinished {
                    action,
                    total,
                    failures,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        // Stop any earlier watch first.
        self.watcher = None;
        self.list.connection = Connection::Connecting;
        cx.notify();

        let (sender, mut receiver) = mpsc::channel(256);
        let engine_task = Tokio::handle(cx).spawn(watch_containers(sender));

        // `cx.spawn` runs an async closure on GPUI's foreground executor,
        // the UI thread. It gets a *weak* handle to this entity, so the task
        // does not keep the entity alive, and `update` fails once the entity
        // is gone. Awaiting the Tokio channel here is fine: its `recv` works
        // on any executor, and waiting does not block the UI thread.
        let ui_task = cx.spawn(async move |this, cx| {
            while let Some(event) = receiver.recv().await {
                let applied = this.update(cx, |state, cx| {
                    // The next action connects afresh, to wherever the
                    // watcher reconnects.
                    if matches!(event, WatchEvent::Failed { .. }) {
                        state.client.reset();
                    }
                    state.list.apply(event);
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        });

        self.watcher = Some(Watcher {
            engine_task,
            _ui_task: ui_task,
        });
    }
}

#[cfg(test)]
mod tests {
    use tugboat_engine::ContainerState;

    use super::{Connection, ContainerList};
    use tugboat_engine::{ConnectError, Container, Endpoint, Network, WatchEvent};

    fn container(id: &str, name: &str) -> Container {
        Container {
            id: id.to_owned(),
            name: name.to_owned(),
            image: "alpine".to_owned(),
            image_id: None,
            image_page: None,
            state: ContainerState::Running,
            status: String::new(),
            ports: Vec::new(),
            created: None,
            compose_project: None,
            compose_service: None,
            compose_number: None,
            volumes: Vec::new(),
            networks: Vec::new(),
        }
    }

    fn endpoint() -> Endpoint {
        Endpoint {
            context: None,
            host: "unix:///var/run/docker.sock".to_owned(),
        }
    }

    fn names(list: &ContainerList) -> Vec<&str> {
        list.containers().iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn connected_replaces_the_list_sorted_by_name() {
        let mut list = ContainerList::new();
        list.apply(WatchEvent::Connected {
            endpoint: endpoint(),
            containers: vec![container("2", "web"), container("1", "db")],
        });
        assert_eq!(list.connection(), &Connection::Connected);
        assert_eq!(list.endpoint(), Some(&endpoint()));
        assert_eq!(names(&list), ["db", "web"]);
    }

    #[test]
    fn keeps_the_images_and_counts_their_containers() {
        let image = |id: &str| tugboat_engine::Image {
            id: id.to_owned(),
            tags: Vec::new(),
            digests: Vec::new(),
            size: 0,
            created: None,
            page: None,
        };
        let mut list = ContainerList::new();
        let mut web = container("1", "web");
        web.image_id = Some("sha256:a".to_owned());
        list.apply(WatchEvent::Connected {
            endpoint: endpoint(),
            containers: vec![web, container("2", "db")],
        });
        list.apply(WatchEvent::Images(vec![
            image("sha256:a"),
            image("sha256:b"),
        ]));
        assert_eq!(list.images().len(), 2);
        assert_eq!(list.containers_using("sha256:a"), 1);
        assert_eq!(list.containers_using("sha256:b"), 0);

        list.apply(WatchEvent::Failed {
            endpoint: None,
            error: ConnectError::EngineNotRunning,
            retry_in: std::time::Duration::from_secs(1),
        });
        assert!(list.images().is_empty());
    }

    #[test]
    fn finds_the_containers_of_a_volume_and_a_network() {
        use tugboat_engine::{NetworkAttachment, VolumeMount};

        let mut web = container("1", "web");
        web.volumes.push(VolumeMount {
            volume: "data".to_owned(),
            destination: "/data".to_owned(),
            read_only: false,
        });
        web.networks.push(NetworkAttachment {
            network_id: Some("n1".to_owned()),
            network: "renamed".to_owned(),
            ip_address: None,
        });
        let mut db = container("2", "db");
        db.networks.push(NetworkAttachment {
            network_id: None,
            network: "shop".to_owned(),
            ip_address: None,
        });
        let mut list = ContainerList::new();
        list.apply(WatchEvent::Connected {
            endpoint: endpoint(),
            containers: vec![web, db],
        });
        let network = Network {
            id: "n1".to_owned(),
            name: "shop".to_owned(),
            driver: "bridge".to_owned(),
            scope: "local".to_owned(),
            created: None,
            subnets: Vec::new(),
            gateways: Vec::new(),
            internal: false,
            attachable: false,
            labels: Vec::new(),
            options: Vec::new(),
            compose_project: None,
        };
        let names = |found: Vec<&Container>| -> Vec<String> {
            found.iter().map(|c| c.name.clone()).collect()
        };
        assert_eq!(names(list.volume_users("data").collect()), ["web"]);
        assert!(list.volume_users("other").next().is_none());
        // By id where the container has one, else by name.
        assert_eq!(
            names(list.network_members(&network).collect()),
            ["db", "web"]
        );
    }

    #[test]
    fn upsert_adds_or_replaces_and_removed_deletes() {
        let mut list = ContainerList::new();
        list.apply(WatchEvent::Connected {
            endpoint: endpoint(),
            containers: vec![container("1", "db")],
        });
        list.apply(WatchEvent::Upsert(container("2", "cache")));
        assert_eq!(names(&list), ["cache", "db"]);

        // Renaming container 1 replaces it and moves it.
        list.apply(WatchEvent::Upsert(container("1", "aardvark")));
        assert_eq!(names(&list), ["aardvark", "cache"]);

        list.apply(WatchEvent::Removed("2".to_owned()));
        assert_eq!(names(&list), ["aardvark"]);

        // Removing an unknown id is harmless.
        list.apply(WatchEvent::Removed("9".to_owned()));
        assert_eq!(names(&list), ["aardvark"]);
    }

    #[test]
    fn failure_clears_the_list_and_keeps_the_last_endpoint() {
        let mut list = ContainerList::new();
        list.apply(WatchEvent::Connected {
            endpoint: endpoint(),
            containers: vec![container("1", "db")],
        });
        list.apply(WatchEvent::Failed {
            endpoint: None,
            error: ConnectError::EngineNotRunning,
            retry_in: std::time::Duration::from_secs(1),
        });
        assert!(list.containers().is_empty());
        assert_eq!(list.endpoint(), Some(&endpoint()));
        assert!(matches!(
            list.connection(),
            Connection::Failed {
                error: ConnectError::EngineNotRunning,
                ..
            }
        ));
    }
}
