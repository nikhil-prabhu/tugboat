//! Where an image came from, and the web page of its repository.

use std::collections::HashMap;

use bollard::models::ImageSummary;

/// How an image got onto the engine, as the engine records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImageOrigin {
    /// Pulled from `repository`, such as `docker.io/library/alpine`.
    Pulled { repository: String },
    /// Built on this engine.
    Built,
}

/// The origin of each image, keyed by image id, from an image list taken
/// with `manifests` and `identity` set.
///
/// The engine reports origins per platform manifest. Docker 29 fills them in
/// at API version 1.57 but not at 1.53; images without one are left out.
pub(crate) fn origins(images: Vec<ImageSummary>) -> HashMap<String, ImageOrigin> {
    let mut origins = HashMap::new();
    for image in images {
        let identities = image
            .manifests
            .unwrap_or_default()
            .into_iter()
            .filter_map(|manifest| manifest.image_data?.identity);
        let mut origin = None;
        for identity in identities {
            let pulled = identity
                .pull
                .unwrap_or_default()
                .into_iter()
                .find_map(|pull| pull.repository);
            if let Some(repository) = pulled {
                origin = Some(ImageOrigin::Pulled { repository });
                break;
            }
            if identity.build.is_some_and(|builds| !builds.is_empty()) {
                origin = Some(ImageOrigin::Built);
            }
        }
        if let Some(origin) = origin {
            origins.insert(image.id, origin);
        }
    }
    origins
}

/// The repository page for an image, or `None` when there is none to show.
///
/// `reference` is the image as the container names it, such as
/// `nginx:1.29`; `origin` is what the engine recorded, if anything. A built
/// image gets no page. With no recorded origin (older engines), only a
/// reference with a namespace or a registry host is linked, because a bare
/// name like `myapp` is as likely a local build as an official image.
pub(crate) fn image_page(reference: &str, origin: Option<&ImageOrigin>) -> Option<String> {
    match origin {
        Some(ImageOrigin::Pulled { repository }) => registry_page(repository),
        Some(ImageOrigin::Built) => None,
        None => {
            let repository = strip_tag(reference);
            if repository.contains('/') {
                registry_page(repository)
            } else {
                None
            }
        }
    }
}

/// `nginx:1.29` → `nginx`; `host:5000/app@sha256:…` → `host:5000/app`.
fn strip_tag(reference: &str) -> &str {
    let without_digest = reference.split('@').next().unwrap_or(reference);
    // A tag's `:` comes after the last `/`; a registry port's comes before.
    match without_digest.rfind(':') {
        Some(colon) if !without_digest[colon..].contains('/') => &without_digest[..colon],
        _ => without_digest,
    }
}

/// The web page of a repository such as `docker.io/library/alpine`,
/// `grafana/grafana` or `ghcr.io/owner/name`. Registries other than Docker
/// Hub, GitHub's and Quay have no known page layout, so they get `None`.
fn registry_page(repository: &str) -> Option<String> {
    let repository = strip_tag(repository);
    if repository.starts_with("sha256:") {
        return None;
    }
    let (host, path) = match repository.split_once('/') {
        // The first component is a registry host if it looks like one, as
        // the Docker CLI decides it.
        Some((first, rest))
            if first.contains('.') || first.contains(':') || first == "localhost" =>
        {
            (first, rest)
        }
        _ => ("docker.io", repository),
    };
    match host {
        "docker.io" | "index.docker.io" | "registry-1.docker.io" => {
            match path.strip_prefix("library/") {
                Some(official) => Some(format!("https://hub.docker.com/_/{official}")),
                None if !path.contains('/') => Some(format!("https://hub.docker.com/_/{path}")),
                None => Some(format!("https://hub.docker.com/r/{path}")),
            }
        }
        // ghcr.io sends a browser on to the package's page on GitHub.
        "ghcr.io" => Some(format!("https://ghcr.io/{path}")),
        "quay.io" => Some(format!("https://quay.io/repository/{path}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use bollard::models::{
        BuildIdentity, Identity, ImageManifestSummary, ImageManifestSummaryImageData, PullIdentity,
    };

    use super::*;

    fn pulled(repository: &str) -> ImageOrigin {
        ImageOrigin::Pulled {
            repository: repository.to_owned(),
        }
    }

    #[test]
    fn pulled_images_link_to_their_registry() {
        let page = |repo| image_page("ignored", Some(&pulled(repo)));
        assert_eq!(
            page("docker.io/library/alpine").as_deref(),
            Some("https://hub.docker.com/_/alpine")
        );
        assert_eq!(
            page("docker.io/grafana/grafana").as_deref(),
            Some("https://hub.docker.com/r/grafana/grafana")
        );
        assert_eq!(
            page("ghcr.io/open-webui/open-webui").as_deref(),
            Some("https://ghcr.io/open-webui/open-webui")
        );
        assert_eq!(
            page("quay.io/prometheus/node-exporter").as_deref(),
            Some("https://quay.io/repository/prometheus/node-exporter")
        );
        assert_eq!(page("registry.example.com:5000/team/app"), None);
    }

    #[test]
    fn built_images_have_no_page() {
        assert_eq!(
            image_page("grafana/grafana:12", Some(&ImageOrigin::Built)),
            None
        );
    }

    #[test]
    fn without_an_origin_only_namespaced_references_link() {
        assert_eq!(image_page("myapp:latest", None), None);
        assert_eq!(image_page("nginx:1.29", None), None);
        assert_eq!(
            image_page("grafana/grafana:12", None).as_deref(),
            Some("https://hub.docker.com/r/grafana/grafana")
        );
        assert_eq!(
            image_page("ghcr.io/owner/tool@sha256:abc", None).as_deref(),
            Some("https://ghcr.io/owner/tool")
        );
        assert_eq!(image_page("localhost:5000/app:1", None), None);
        assert_eq!(image_page("sha256:0123", None), None);
    }

    #[test]
    fn strips_tags_but_not_registry_ports() {
        assert_eq!(strip_tag("nginx:1.29"), "nginx");
        assert_eq!(strip_tag("host:5000/app"), "host:5000/app");
        assert_eq!(strip_tag("host:5000/app:2"), "host:5000/app");
        assert_eq!(strip_tag("app@sha256:abc"), "app");
    }

    fn summary(id: &str, identity: Identity) -> ImageSummary {
        ImageSummary {
            id: id.to_owned(),
            manifests: Some(vec![ImageManifestSummary {
                image_data: Some(ImageManifestSummaryImageData {
                    identity: Some(identity),
                    ..Default::default()
                }),
                ..Default::default()
            }]),
            ..Default::default()
        }
    }

    #[test]
    fn reads_origins_from_manifest_identities() {
        let origins = origins(vec![
            summary(
                "pulled",
                Identity {
                    pull: Some(vec![PullIdentity {
                        repository: Some("docker.io/library/alpine".to_owned()),
                    }]),
                    ..Default::default()
                },
            ),
            summary(
                "built",
                Identity {
                    build: Some(vec![BuildIdentity::default()]),
                    ..Default::default()
                },
            ),
            ImageSummary {
                id: "old-engine".to_owned(),
                ..Default::default()
            },
        ]);
        assert_eq!(
            origins.get("pulled"),
            Some(&pulled("docker.io/library/alpine"))
        );
        assert_eq!(origins.get("built"), Some(&ImageOrigin::Built));
        assert_eq!(origins.get("old-engine"), None);
    }
}
