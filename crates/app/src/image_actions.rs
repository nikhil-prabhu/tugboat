//! What the Images page asks of the engine: pulls, which report progress
//! and run while their dialog is closed, deletes and the prune. The list
//! itself comes from the watch, in `ContainersState`.

use std::collections::HashSet;

use gpui_kit::{Context, Entity, EventEmitter, Task};
use tokio::sync::{mpsc, oneshot};
use tugboat_engine::{Image, PruneReport, PullProgress, RequestError};

use crate::containers::ContainersState;
use crate::runtime::{AbortOnDrop, Tokio};
use crate::stats_history::bytes;

/// Where a pull stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullState {
    Running(PullProgress),
    /// The engine's summary, such as `Image is up to date for nginx:latest`.
    Done(String),
    Failed(String),
}

pub struct Pull {
    pub reference: String,
    pub state: PullState,
    /// While it runs: the request on Tokio, and the task that hands its
    /// progress to this entity.
    _docker: Option<AbortOnDrop>,
    _reader: Option<Task<()>>,
}

impl Pull {
    pub fn is_running(&self) -> bool {
        matches!(self.state, PullState::Running(_))
    }
}

/// A result to show as a notification.
pub enum ImageNotice {
    Info { title: String, message: String },
    Error { title: String, message: String },
}

pub struct ImageActions {
    containers: Entity<ContainersState>,
    /// Newest last.
    pulls: Vec<Pull>,
    /// Ids of images being deleted.
    removing: HashSet<String>,
    pruning: bool,
}

impl EventEmitter<ImageNotice> for ImageActions {}

impl ImageActions {
    pub fn new(containers: Entity<ContainersState>) -> Self {
        Self {
            containers,
            pulls: Vec::new(),
            removing: HashSet::new(),
            pruning: false,
        }
    }

    pub fn pulls(&self) -> &[Pull] {
        &self.pulls
    }

    pub fn running_pulls(&self) -> usize {
        self.pulls.iter().filter(|pull| pull.is_running()).count()
    }

    pub fn is_pulling(&self, reference: &str) -> bool {
        self.pulls
            .iter()
            .any(|pull| pull.is_running() && pull.reference == reference)
    }

    pub fn is_removing(&self, id: &str) -> bool {
        self.removing.contains(id)
    }

    pub fn is_pruning(&self) -> bool {
        self.pruning
    }

    /// Forget finished pulls.
    pub fn clear_finished(&mut self, cx: &mut Context<Self>) {
        self.pulls.retain(Pull::is_running);
        cx.notify();
    }

    /// Pull `reference`, unless it is already being pulled.
    pub fn pull(&mut self, reference: &str, cx: &mut Context<Self>) {
        let reference = reference.trim().to_owned();
        if reference.is_empty() || self.is_pulling(&reference) {
            return;
        }
        // A finished pull of the same image makes way for the new one.
        self.pulls.retain(|pull| pull.reference != reference);

        let client = self.containers.read(cx).client().clone();
        // Small: the engine sends many updates, and only the latest matters.
        let (progress, mut updates) = mpsc::channel::<PullProgress>(8);
        let (done, finished) = oneshot::channel::<Result<String, RequestError>>();
        let docker = AbortOnDrop::spawn(cx, {
            let reference = reference.clone();
            async move {
                let _ = done.send(client.pull_image(&reference, progress).await);
            }
        });
        let reader = cx.spawn({
            let reference = reference.clone();
            async move |this, cx| {
                while let Some(update) = updates.recv().await {
                    let updated = this.update(cx, |this, cx| {
                        if let Some(pull) = this.pull_mut(&reference) {
                            pull.state = PullState::Running(update);
                            cx.notify();
                        }
                    });
                    if updated.is_err() {
                        return;
                    }
                }
                let result = finished
                    .await
                    .unwrap_or_else(|_| Err(RequestError::Other("The pull stopped.".into())));
                let _ = this.update(cx, |this, cx| this.pull_finished(&reference, result, cx));
            }
        });
        self.pulls.push(Pull {
            reference,
            state: PullState::Running(PullProgress::default()),
            _docker: Some(docker),
            _reader: Some(reader),
        });
        cx.notify();
    }

    fn pull_mut(&mut self, reference: &str) -> Option<&mut Pull> {
        self.pulls
            .iter_mut()
            .find(|pull| pull.is_running() && pull.reference == reference)
    }

    fn pull_finished(
        &mut self,
        reference: &str,
        result: Result<String, RequestError>,
        cx: &mut Context<Self>,
    ) {
        let Some(pull) = self.pull_mut(reference) else {
            return;
        };
        pull._docker = None;
        pull._reader = None;
        let notice = match result {
            Ok(summary) => {
                pull.state = PullState::Done(summary.clone());
                ImageNotice::Info {
                    title: format!("Pulled {reference}"),
                    message: summary,
                }
            }
            Err(error) => {
                pull.state = PullState::Failed(error.to_string());
                ImageNotice::Error {
                    title: format!("Couldn't pull {reference}"),
                    message: error.to_string(),
                }
            }
        };
        cx.emit(notice);
        cx.notify();
    }

    /// Delete the image. Its row disappears when the watch reports it.
    pub fn remove(&mut self, image: Image, cx: &mut Context<Self>) {
        if !self.removing.insert(image.id.clone()) {
            return;
        }
        cx.notify();
        let client = self.containers.read(cx).client().clone();
        let request = Tokio::handle(cx).spawn({
            let image = image.clone();
            async move { client.remove_image(&image).await }
        });
        cx.spawn(async move |this, cx| {
            let result = request
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The request stopped.".into())));
            let _ = this.update(cx, |this, cx| {
                this.removing.remove(&image.id);
                if let Err(error) = result {
                    cx.emit(ImageNotice::Error {
                        title: format!("Couldn't delete {}", image.name()),
                        message: error.to_string(),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Remove every dangling image.
    pub fn prune(&mut self, cx: &mut Context<Self>) {
        if self.pruning {
            return;
        }
        self.pruning = true;
        cx.notify();
        let client = self.containers.read(cx).client().clone();
        let request = Tokio::handle(cx).spawn(async move { client.prune_dangling_images().await });
        cx.spawn(async move |this, cx| {
            let result = request
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The request stopped.".into())));
            let _ = this.update(cx, |this, cx| {
                this.pruning = false;
                cx.emit(prune_notice(result));
                cx.notify();
            });
        })
        .detach();
    }
}

fn prune_notice(result: Result<PruneReport, RequestError>) -> ImageNotice {
    match result {
        Ok(PruneReport { deleted, reclaimed }) => ImageNotice::Info {
            title: match deleted {
                0 => "No dangling images to remove".to_owned(),
                1 => "Removed 1 dangling image".to_owned(),
                n => format!("Removed {n} dangling images"),
            },
            message: format!("{} freed.", bytes(reclaimed as f64)),
        },
        Err(error) => ImageNotice::Error {
            title: "Couldn't remove the dangling images".to_owned(),
            message: error.to_string(),
        },
    }
}
