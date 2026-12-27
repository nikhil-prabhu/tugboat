//! The live container list: the state layer between the engine and views.

use std::time::Duration;

use gpui_kit::{Context, Task};
use tokio::sync::mpsc;
use tugboat_engine::{ConnectError, Container, Endpoint, WatchEvent, watch_containers};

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
}

impl ContainerList {
    fn new() -> Self {
        Self {
            endpoint: None,
            connection: Connection::Connecting,
            containers: Vec::new(),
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
}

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
        };
        state.start(cx);
        state
    }

    pub fn list(&self) -> &ContainerList {
        &self.list
    }

    /// Reconnect now instead of waiting for the next automatic retry.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.start(cx);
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
    use tugboat_engine::{ConnectError, Container, Endpoint, WatchEvent};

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
