//! What the Volumes and Networks pages ask of the engine: deletes, and the
//! volumes' sizes. The lists themselves come from the watch, in
//! `ContainersState`.

use std::collections::{HashMap, HashSet};
use std::future::Future;

use gpui_kit::{Context, Entity, EventEmitter, Task};
use tugboat_engine::{Network, RequestError, Volume};

use crate::containers::ContainersState;
use crate::notices::Notice;
use crate::runtime::Tokio;

/// Where the volumes' sizes stand. The engine measures every volume to
/// answer, so they are asked for when the Volumes page opens and on
/// request, not on every change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sizes {
    NotLoaded,
    Loading,
    Loaded,
    Failed(String),
}

pub struct ResourceActions {
    containers: Entity<ContainersState>,
    /// What is being deleted: `volume:<name>` or `network:<id>`.
    removing: HashSet<String>,
    sizes: HashMap<String, u64>,
    sizes_state: Sizes,
    _sizes_task: Option<Task<()>>,
}

impl EventEmitter<Notice> for ResourceActions {}

fn volume_key(name: &str) -> String {
    format!("volume:{name}")
}

fn network_key(id: &str) -> String {
    format!("network:{id}")
}

impl ResourceActions {
    pub fn new(containers: Entity<ContainersState>) -> Self {
        Self {
            containers,
            removing: HashSet::new(),
            sizes: HashMap::new(),
            sizes_state: Sizes::NotLoaded,
            _sizes_task: None,
        }
    }

    /// The volumes' sizes measured so far, by name.
    pub fn sizes(&self) -> &HashMap<String, u64> {
        &self.sizes
    }

    pub fn sizes_state(&self) -> &Sizes {
        &self.sizes_state
    }

    pub fn is_removing_volume(&self, name: &str) -> bool {
        self.removing.contains(&volume_key(name))
    }

    pub fn is_removing_network(&self, id: &str) -> bool {
        self.removing.contains(&network_key(id))
    }

    /// Measure the volumes again, unless that is already under way. The
    /// sizes from before stay shown until the new ones arrive.
    pub fn load_sizes(&mut self, cx: &mut Context<Self>) {
        if self.sizes_state == Sizes::Loading {
            return;
        }
        self.sizes_state = Sizes::Loading;
        cx.notify();
        let client = self.containers.read(cx).client().clone();
        let request = Tokio::handle(cx).spawn(async move { client.volume_sizes().await });
        self._sizes_task = Some(cx.spawn(async move |this, cx| {
            let result = request
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The request stopped.".into())));
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(sizes) => {
                        this.sizes = sizes;
                        this.sizes_state = Sizes::Loaded;
                    }
                    Err(error) => this.sizes_state = Sizes::Failed(error.to_string()),
                }
                cx.notify();
            });
        }));
    }

    /// Delete the volume. Its row disappears when the watch reports it.
    pub fn remove_volume(&mut self, volume: &Volume, cx: &mut Context<Self>) {
        let client = self.containers.read(cx).client().clone();
        let name = volume.name.clone();
        self.run_removal(
            volume_key(&name),
            format!("Couldn't delete the volume {}", volume.short_name()),
            async move { client.remove_volume(&name).await },
            cx,
        );
    }

    /// Delete the network. Its row disappears when the watch reports it.
    pub fn remove_network(&mut self, network: &Network, cx: &mut Context<Self>) {
        let client = self.containers.read(cx).client().clone();
        let id = network.id.clone();
        self.run_removal(
            network_key(&id),
            format!("Couldn't delete the network {}", network.name),
            async move { client.remove_network(&id).await },
            cx,
        );
    }

    /// Run `request` on Tokio, marking `key` as being removed meanwhile,
    /// and report a failure under `failure_title`.
    fn run_removal(
        &mut self,
        key: String,
        failure_title: String,
        request: impl Future<Output = Result<(), RequestError>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.removing.insert(key.clone()) {
            return;
        }
        cx.notify();
        let request = Tokio::handle(cx).spawn(request);
        cx.spawn(async move |this, cx| {
            let result = request
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The request stopped.".into())));
            let _ = this.update(cx, |this, cx| {
                this.removing.remove(&key);
                if let Err(error) = result {
                    cx.emit(Notice::error(failure_title, error.to_string()));
                }
                cx.notify();
            });
        })
        .detach();
    }
}
