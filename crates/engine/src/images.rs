//! Images: the list, pulling with progress, removing and pruning.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, SystemTime};

use bollard::errors::Error as BollardError;
use bollard::models::{CreateImageInfo, ImageSummary};
use bollard::query_parameters::{CreateImageOptions, PruneImagesOptions, RemoveImageOptions};
use futures_util::StreamExt as _;
use tokio::sync::mpsc;

use crate::client::{Client, RequestError};
use crate::image_ref::{self, ImageOrigin};

/// One image, from the engine's image list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The full id, `sha256:` and 64 hex digits.
    pub id: String,
    /// Its tags, such as `nginx:1.29`. None for a dangling image.
    pub tags: Vec<String>,
    /// Its repository digests, such as `nginx@sha256:…`.
    pub digests: Vec<String>,
    pub size: u64,
    pub created: Option<SystemTime>,
    /// The web page of its repository, when it has a known one.
    pub page: Option<String>,
}

impl Image {
    /// The first 12 hex digits of the id, as `docker images` shows it.
    pub fn short_id(&self) -> &str {
        let hex = self.id.strip_prefix("sha256:").unwrap_or(&self.id);
        hex.get(..12).unwrap_or(hex)
    }

    /// An image without tags, which `docker image prune` removes.
    pub fn is_dangling(&self) -> bool {
        self.tags.is_empty()
    }

    /// What to call it: its first tag, else its repository with `<none>`.
    pub fn name(&self) -> String {
        if let Some(tag) = self.tags.first() {
            return tag.clone();
        }
        match self.digests.first().and_then(|d| d.split_once('@')) {
            Some((repository, _)) => format!("{repository}:<none>"),
            None => "<none>".to_owned(),
        }
    }

    pub(crate) fn from_summary(
        summary: &ImageSummary,
        origins: &HashMap<String, ImageOrigin>,
    ) -> Self {
        let tags: Vec<String> = summary
            .repo_tags
            .iter()
            .filter(|tag| tag.as_str() != "<none>:<none>")
            .cloned()
            .collect();
        let digests: Vec<String> = summary
            .repo_digests
            .iter()
            .filter(|digest| !digest.starts_with("<none>"))
            .cloned()
            .collect();
        let reference = tags.first().or(digests.first());
        let page = reference
            .and_then(|reference| image_ref::image_page(reference, origins.get(&summary.id)));
        Self {
            id: summary.id.clone(),
            tags,
            digests,
            size: u64::try_from(summary.size).unwrap_or_default(),
            created: u64::try_from(summary.created)
                .ok()
                .map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
            page,
        }
    }
}

/// The images from a list, each once: listing with manifests can name an
/// image more than once.
pub(crate) fn images_from(
    summaries: &[ImageSummary],
    origins: &HashMap<String, ImageOrigin>,
) -> Vec<Image> {
    let mut seen = std::collections::HashSet::new();
    summaries
        .iter()
        .filter(|summary| seen.insert(summary.id.clone()))
        .map(|summary| Image::from_summary(summary, origins))
        .collect()
}

/// Split a reference into what the pull request takes: the image and its
/// tag or digest. Without either, the tag is `latest`, as `docker pull`
/// does it: an empty tag would pull every tag of the repository.
fn pull_target(reference: &str) -> (String, String) {
    let reference = reference.trim();
    if let Some((image, digest)) = reference.split_once('@') {
        return (image.to_owned(), digest.to_owned());
    }
    // A colon after the last slash starts the tag; one before it is a
    // registry's port, as in `localhost:5000/app`.
    let last_part = reference.rfind('/').map_or(0, |slash| slash + 1);
    match reference[last_part..].rfind(':') {
        Some(colon) => {
            let colon = last_part + colon;
            (
                reference[..colon].to_owned(),
                reference[colon + 1..].to_owned(),
            )
        }
        None => (reference.to_owned(), "latest".to_owned()),
    }
}

/// How a pull is going.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullProgress {
    /// Bytes downloaded, of the layers' sizes known so far.
    pub downloaded: u64,
    pub total: u64,
    pub layers_done: usize,
    pub layers: usize,
    /// The engine's last message, such as `Downloading` or `Extracting`.
    pub step: String,
}

impl PullProgress {
    /// Done as a share from 0 to 1, by bytes when sizes are known, else by
    /// layers.
    pub fn fraction(&self) -> f32 {
        if self.total > 0 {
            (self.downloaded as f64 / self.total as f64) as f32
        } else if self.layers > 0 {
            self.layers_done as f32 / self.layers as f32
        } else {
            0.
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Layer {
    current: u64,
    total: u64,
    done: bool,
}

/// Adds up the engine's per-layer messages into one [`PullProgress`].
#[derive(Debug, Default)]
struct PullTracker {
    layers: BTreeMap<String, Layer>,
    step: String,
    /// The final `Status: …` line.
    summary: Option<String>,
}

impl PullTracker {
    fn update(&mut self, info: &CreateImageInfo) {
        let status = info.status.clone().unwrap_or_default();
        if let Some(summary) = status.strip_prefix("Status: ") {
            self.summary = Some(summary.to_owned());
            return;
        }
        // Messages about a layer carry its id; others, such as
        // `Pulling from library/nginx` or `Digest: …`, name the image.
        let Some(id) = info.id.as_ref().filter(|_| is_layer_status(&status)) else {
            return;
        };
        let layer = self.layers.entry(id.clone()).or_default();
        let detail = info.progress_detail.as_ref();
        let number = |value: Option<i64>| value.and_then(|v| u64::try_from(v).ok());
        match status.as_str() {
            "Downloading" => {
                if let Some(total) = number(detail.and_then(|d| d.total)) {
                    layer.total = total;
                }
                if let Some(current) = number(detail.and_then(|d| d.current)) {
                    layer.current = current;
                }
            }
            "Download complete" | "Verifying Checksum" => layer.current = layer.total,
            "Pull complete" | "Already exists" => {
                layer.current = layer.total;
                layer.done = true;
            }
            _ => {}
        }
        self.step = status;
    }

    fn progress(&self) -> PullProgress {
        PullProgress {
            downloaded: self.layers.values().map(|l| l.current.min(l.total)).sum(),
            total: self.layers.values().map(|l| l.total).sum(),
            layers_done: self.layers.values().filter(|l| l.done).count(),
            layers: self.layers.len(),
            step: self.step.clone(),
        }
    }
}

fn is_layer_status(status: &str) -> bool {
    matches!(
        status,
        "Pulling fs layer"
            | "Waiting"
            | "Downloading"
            | "Verifying Checksum"
            | "Download complete"
            | "Extracting"
            | "Pull complete"
            | "Already exists"
    )
}

/// What pruning removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PruneReport {
    pub deleted: usize,
    pub reclaimed: u64,
}

impl Client {
    /// Pull `reference`, sending progress as it changes. Returns the
    /// engine's summary, such as `Downloaded newer image for nginx:latest`.
    /// Dropping the future stops the pull.
    pub async fn pull_image(
        &self,
        reference: &str,
        progress: mpsc::Sender<PullProgress>,
    ) -> Result<String, RequestError> {
        let engine = self.engine().await?;
        let (image, tag) = pull_target(reference);
        let options = CreateImageOptions {
            from_image: Some(image),
            tag: Some(tag),
            ..Default::default()
        };
        let mut stream = engine.docker.create_image(Some(options), None, None);
        let mut tracker = PullTracker::default();
        while let Some(info) = stream.next().await {
            let info = match info {
                Ok(info) => info,
                // The engine reports a failed pull, such as an unknown
                // image, inside the stream.
                Err(BollardError::DockerStreamError { error }) => {
                    return Err(RequestError::Other(error));
                }
                Err(error) => return Err(self.sort_error(&error)),
            };
            tracker.update(&info);
            // A full channel only means the view is behind: skip an update
            // rather than wait for it.
            let _ = progress.try_send(tracker.progress());
        }
        Ok(tracker
            .summary
            .unwrap_or_else(|| format!("Pulled {reference}")))
    }

    /// Delete the image: each of its tags in turn, the last of which takes
    /// the image with it, or by id when it has none. The engine refuses
    /// while a container uses it; this never forces.
    pub async fn remove_image(&self, image: &Image) -> Result<(), RequestError> {
        let engine = self.engine().await?;
        let names: Vec<&str> = if image.tags.is_empty() {
            vec![image.id.as_str()]
        } else {
            image.tags.iter().map(String::as_str).collect()
        };
        for name in names {
            let options = RemoveImageOptions {
                force: false,
                noprune: false,
                platforms: None,
            };
            engine
                .docker
                .remove_image(name, Some(options), None)
                .await
                .map_err(|error| self.sort_error(&error))?;
        }
        Ok(())
    }

    /// Remove dangling images, as `docker image prune` without `-a` does.
    pub async fn prune_dangling_images(&self) -> Result<PruneReport, RequestError> {
        let engine = self.engine().await?;
        let options = PruneImagesOptions {
            filters: Some(HashMap::from([(
                "dangling".to_owned(),
                vec!["true".to_owned()],
            )])),
        };
        let response = engine
            .docker
            .prune_images(Some(options))
            .await
            .map_err(|error| self.sort_error(&error))?;
        Ok(PruneReport {
            deleted: response
                .images_deleted
                .iter()
                .flatten()
                .filter(|item| item.deleted.is_some())
                .count(),
            reclaimed: response
                .space_reclaimed
                .and_then(|bytes| u64::try_from(bytes).ok())
                .unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use bollard::models::ProgressDetail;

    use super::*;

    fn summary(id: &str, tags: &[&str], digests: &[&str]) -> ImageSummary {
        ImageSummary {
            id: id.to_owned(),
            repo_tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            repo_digests: digests.iter().map(|d| (*d).to_owned()).collect(),
            size: 1_000,
            created: 1_700_000_000,
            ..Default::default()
        }
    }

    #[test]
    fn maps_tagged_and_dangling_images() {
        let id = format!("sha256:{}", "ab".repeat(32));
        let image = Image::from_summary(
            &summary(&id, &["nginx:1.29", "nginx:latest"], &["nginx@sha256:00"]),
            &HashMap::new(),
        );
        assert_eq!(image.name(), "nginx:1.29");
        assert_eq!(image.short_id(), "abababababab");
        assert!(!image.is_dangling());
        assert_eq!(image.size, 1_000);
        // A bare name with no recorded origin may be a local build: no page.
        assert_eq!(image.page, None);
        let namespaced =
            Image::from_summary(&summary(&id, &["grafana/grafana:11"], &[]), &HashMap::new());
        assert!(namespaced.page.is_some());

        let dangling = Image::from_summary(
            &summary("sha256:1", &["<none>:<none>"], &["app@sha256:11"]),
            &HashMap::new(),
        );
        assert!(dangling.is_dangling());
        assert_eq!(dangling.name(), "app:<none>");

        let bare = Image::from_summary(&summary("sha256:2", &[], &[]), &HashMap::new());
        assert_eq!(bare.name(), "<none>");
    }

    #[test]
    fn lists_each_image_once() {
        let images = images_from(
            &[
                summary("a", &["x:1"], &[]),
                summary("a", &["x:1"], &[]),
                summary("b", &[], &[]),
            ],
            &HashMap::new(),
        );
        assert_eq!(images.len(), 2);
    }

    #[test]
    fn splits_references_for_the_pull_request() {
        let split = |r| pull_target(r);
        assert_eq!(split("nginx"), ("nginx".into(), "latest".into()));
        assert_eq!(split("nginx:alpine"), ("nginx".into(), "alpine".into()));
        assert_eq!(
            split("localhost:5000/app"),
            ("localhost:5000/app".into(), "latest".into())
        );
        assert_eq!(
            split("localhost:5000/app:2"),
            ("localhost:5000/app".into(), "2".into())
        );
        assert_eq!(
            split("nginx@sha256:abc"),
            ("nginx".into(), "sha256:abc".into())
        );
    }

    #[test]
    fn adds_up_layer_progress() {
        let info = |id: Option<&str>, status: &str, progress: Option<(i64, i64)>| CreateImageInfo {
            id: id.map(str::to_owned),
            status: Some(status.to_owned()),
            progress_detail: progress.map(|(current, total)| ProgressDetail {
                current: Some(current),
                total: Some(total),
            }),
            ..Default::default()
        };
        let mut tracker = PullTracker::default();
        tracker.update(&info(Some("latest"), "Pulling from library/nginx", None));
        tracker.update(&info(Some("a"), "Pulling fs layer", None));
        tracker.update(&info(Some("b"), "Already exists", None));
        tracker.update(&info(Some("a"), "Downloading", Some((25, 100))));
        let progress = tracker.progress();
        assert_eq!((progress.downloaded, progress.total), (25, 100));
        assert_eq!((progress.layers_done, progress.layers), (1, 2));
        assert_eq!(progress.fraction(), 0.25);
        assert_eq!(progress.step, "Downloading");

        tracker.update(&info(Some("a"), "Pull complete", None));
        tracker.update(&info(
            None,
            "Status: Downloaded newer image for nginx:latest",
            None,
        ));
        let progress = tracker.progress();
        assert_eq!(progress.downloaded, 100);
        assert_eq!(progress.layers_done, 2);
        assert_eq!(
            tracker.summary.as_deref(),
            Some("Downloaded newer image for nginx:latest")
        );
    }

    /// Needs a running engine and `alpine:latest`. It adds a tag of its own
    /// to that image and deletes only the tag; it pulls nothing and never
    /// prunes.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn deleting_an_extra_tag_keeps_the_image() {
        use bollard::query_parameters::TagImageOptions;

        let engine = crate::testing::engine().await;
        let tag = format!("tugboat-test/alpine:{}", std::process::id());
        let (repo, version) = tag.split_once(':').expect("a tag");
        engine
            .docker
            .tag_image(
                "alpine:latest",
                Some(TagImageOptions {
                    repo: Some(repo.to_owned()),
                    tag: Some(version.to_owned()),
                }),
            )
            .await
            .expect("tag alpine");
        let tagged = engine
            .docker
            .inspect_image(&tag, None::<bollard::query_parameters::InspectImageOptions>)
            .await
            .expect("the new tag");

        let image = Image {
            id: tagged.id.clone().unwrap_or_default(),
            tags: vec![tag.clone()],
            digests: Vec::new(),
            size: 0,
            created: None,
            page: None,
        };
        let removed = Client::new().remove_image(&image).await;
        let still_there = engine
            .docker
            .inspect_image(
                "alpine:latest",
                None::<bollard::query_parameters::InspectImageOptions>,
            )
            .await;
        let tag_gone = engine
            .docker
            .inspect_image(&tag, None::<bollard::query_parameters::InspectImageOptions>)
            .await
            .is_err();

        removed.expect("remove the tag");
        assert!(tag_gone, "the tag is still there");
        assert!(still_there.is_ok(), "alpine:latest went with the tag");
    }
}
