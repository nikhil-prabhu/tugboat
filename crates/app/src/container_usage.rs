//! Live CPU and memory use of every running container, for the Containers
//! page: each row's CPU and the totals at the top, as `docker stats` adds
//! them up.
//!
//! Docker has no request for all containers' use at once, so this follows
//! one stats stream per running container, and only while the list is on
//! screen. Each stream sends about a sample a second; the page is drawn
//! again at most once a second, not on every sample.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::{Context, Entity, Task};
use tokio::sync::{mpsc, oneshot};
use tugboat_engine::{ContainerState, EngineResources, RequestError, StatsSample};

use crate::containers::ContainersState;
use crate::runtime::{AbortOnDrop, Tokio};

const REDRAW_EVERY: Duration = Duration::from_secs(1);

/// One container's stream.
struct Follow {
    /// Tells this stream from a newer one for the same container, such as
    /// after a quick restart, when the old one's end arrives late.
    generation: u64,
    _docker: AbortOnDrop,
    _reader: Task<()>,
}

/// The use of all running containers together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Totals {
    /// Summed as `docker stats` gives it per container: 100% is one CPU.
    pub cpu_percent: f64,
    /// Out of `100 × cpus`.
    pub cpus: u32,
    pub memory_used: u64,
    /// The engine machine's memory; 0 when unknown.
    pub memory_total: u64,
}

pub struct ContainerUsage {
    containers: Entity<ContainersState>,
    shown: bool,
    streams: HashMap<String, Follow>,
    next_generation: u64,
    /// Each running container's latest sample, by id.
    latest: HashMap<String, StatsSample>,
    resources: Option<EngineResources>,
    /// A sample arrived since the page was last told to redraw.
    changed: bool,
    _ticker: Option<Task<()>>,
    _resources: Option<Task<()>>,
}

/// Containers whose stats Docker sends: a paused one's too, its CPU at 0.
fn follows(state: ContainerState) -> bool {
    matches!(state, ContainerState::Running | ContainerState::Paused)
}

impl ContainerUsage {
    pub fn new(containers: Entity<ContainersState>, cx: &mut Context<Self>) -> Self {
        // A container started or stopped gains or loses its stream.
        cx.observe(&containers, |this, _, cx| this.sync(cx))
            .detach();
        Self {
            containers,
            shown: false,
            streams: HashMap::new(),
            next_generation: 0,
            latest: HashMap::new(),
            resources: None,
            changed: false,
            _ticker: None,
            _resources: None,
        }
    }

    /// Follow the containers while the list is on screen, and stop when it
    /// is not.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if shown == self.shown {
            return;
        }
        self.shown = shown;
        if shown {
            self.load_resources(cx);
            self._ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(REDRAW_EVERY).await;
                    let redrawn = this.update(cx, |this, cx| {
                        if std::mem::take(&mut this.changed) {
                            cx.notify();
                        }
                    });
                    if redrawn.is_err() {
                        return;
                    }
                }
            }));
            self.sync(cx);
        } else {
            // Dropping the streams stops them.
            self.streams.clear();
            self.latest.clear();
            self._ticker = None;
            cx.notify();
        }
    }

    fn load_resources(&mut self, cx: &mut Context<Self>) {
        let client = self.containers.read(cx).client().clone();
        let request = Tokio::handle(cx).spawn(async move { client.engine_resources().await });
        self._resources = Some(cx.spawn(async move |this, cx| {
            // Without them the totals still show, with the CPU count from
            // the samples and no memory total.
            if let Ok(Ok(resources)) = request.await {
                let _ = this.update(cx, |this, cx| {
                    this.resources = Some(resources);
                    cx.notify();
                });
            }
        }));
    }

    /// Start a stream for each running container without one, and drop
    /// those of containers no longer running.
    fn sync(&mut self, cx: &mut Context<Self>) {
        if !self.shown {
            return;
        }
        let running: HashSet<String> = self
            .containers
            .read(cx)
            .list()
            .containers()
            .iter()
            .filter(|container| follows(container.state))
            .map(|container| container.id.clone())
            .collect();
        let before = self.latest.len();
        self.streams.retain(|id, _| running.contains(id));
        self.latest.retain(|id, _| running.contains(id));
        if self.latest.len() != before {
            self.changed = true;
        }
        for id in running {
            if !self.streams.contains_key(&id) {
                self.follow(id, cx);
            }
        }
    }

    fn follow(&mut self, id: String, cx: &mut Context<Self>) {
        self.next_generation += 1;
        let generation = self.next_generation;
        let client = self.containers.read(cx).client().clone();
        // Only the latest sample matters.
        let (samples, mut received) = mpsc::channel::<StatsSample>(2);
        let (done, finished) = oneshot::channel::<Result<(), RequestError>>();
        let docker = AbortOnDrop::spawn(cx, {
            let id = id.clone();
            async move {
                let _ = done.send(client.follow_stats(&id, samples).await);
            }
        });
        let reader = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                while let Some(sample) = received.recv().await {
                    let stored = this.update(cx, |this, _| {
                        this.latest.insert(id.clone(), sample);
                        this.changed = true;
                    });
                    if stored.is_err() {
                        return;
                    }
                }
                // The container stopped, or the stream failed: forget it.
                // A container that starts again gets a new stream when the
                // list changes.
                let _ = finished.await;
                let _ = this.update(cx, |this, _| {
                    if this
                        .streams
                        .get(&id)
                        .is_some_and(|follow| follow.generation == generation)
                    {
                        this.streams.remove(&id);
                        this.latest.remove(&id);
                        this.changed = true;
                    }
                });
            }
        });
        self.streams.insert(
            id,
            Follow {
                generation,
                _docker: docker,
                _reader: reader,
            },
        );
    }

    /// The container's CPU use, once a second sample has given a rate.
    pub fn cpu_percent(&self, id: &str) -> Option<f64> {
        self.latest.get(id)?.cpu_percent
    }

    /// Whether the container is followed but has no CPU figure yet.
    pub fn is_waiting(&self, id: &str) -> bool {
        self.streams.contains_key(id) && self.cpu_percent(id).is_none()
    }

    /// The totals of the samples in so far; `None` until the engine's
    /// resources, or a first sample, give the CPU count.
    pub fn totals(&self) -> Option<Totals> {
        let cpus = self
            .resources
            .map(|resources| resources.cpus)
            .or_else(|| self.latest.values().map(|sample| sample.cpus).max())?;
        Some(Totals {
            cpu_percent: self
                .latest
                .values()
                .filter_map(|sample| sample.cpu_percent)
                .sum(),
            cpus,
            memory_used: self.latest.values().map(|sample| sample.memory_used).sum(),
            memory_total: self
                .resources
                .map(|resources| resources.memory)
                .unwrap_or_default(),
        })
    }
}

/// A CPU figure as `docker stats` shows it: two decimals, fewer once large.
pub fn percent_text(percent: f64) -> String {
    if percent < 10. {
        format!("{percent:.2}%")
    } else if percent < 100. {
        format!("{percent:.1}%")
    } else {
        format!("{percent:.0}%")
    }
}

#[cfg(test)]
mod tests {
    use super::percent_text;

    #[test]
    fn shows_percentages_like_docker_stats() {
        assert_eq!(percent_text(0.0), "0.00%");
        assert_eq!(percent_text(0.224), "0.22%");
        assert_eq!(percent_text(42.26), "42.3%");
        assert_eq!(percent_text(812.4), "812%");
    }
}
