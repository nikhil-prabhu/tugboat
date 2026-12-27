//! Containers as the rest of Tugboat sees them.

use std::fmt;
use std::time::{Duration, SystemTime};

use bollard::models::{
    ContainerSummary, ContainerSummaryStateEnum, MountPoint, PortSummary, PortSummaryTypeEnum,
};

/// The label Docker Compose puts on every container of a project.
pub const COMPOSE_PROJECT_LABEL: &str = "com.docker.compose.project";
/// The service, within the project, a container runs.
pub const COMPOSE_SERVICE_LABEL: &str = "com.docker.compose.service";
/// Which of the service's containers it is, from 1.
pub const COMPOSE_NUMBER_LABEL: &str = "com.docker.compose.container-number";

/// One container, from the engine's container list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    /// The full 64-character id.
    pub id: String,
    /// The name without Docker's leading `/`.
    pub name: String,
    /// The image as the container names it, such as `nginx:1.29`.
    pub image: String,
    /// The image's id, which identifies it even after it is re-tagged.
    pub image_id: Option<String>,
    /// The web page of the image's repository, when it has a known one.
    pub image_page: Option<String>,
    pub state: ContainerState,
    /// Docker's own summary, such as `Up 2 hours` or `Exited (0) 3 days ago`.
    pub status: String,
    pub ports: Vec<PortMapping>,
    /// When the container was created, if the engine said.
    pub created: Option<SystemTime>,
    /// The Compose project it belongs to, if any.
    pub compose_project: Option<String>,
    /// Its service in that project, and its number among the service's
    /// containers.
    pub compose_service: Option<String>,
    pub compose_number: Option<u32>,
    /// The volumes it mounts, in the engine's order.
    pub volumes: Vec<VolumeMount>,
    /// The networks it is attached to, sorted by name.
    pub networks: Vec<NetworkAttachment>,
}

/// A volume mounted into a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeMount {
    /// The volume's name.
    pub volume: String,
    /// The path inside the container.
    pub destination: String,
    pub read_only: bool,
}

impl VolumeMount {
    /// Only mounts of volumes: not bind mounts, tmpfs and the like.
    fn from_mount(mount: MountPoint) -> Option<Self> {
        if mount.typ.as_deref() != Some("volume") {
            return None;
        }
        Some(Self {
            volume: mount.name.filter(|name| !name.is_empty())?,
            destination: mount.destination.unwrap_or_default(),
            read_only: mount.rw == Some(false),
        })
    }
}

/// A container's place on a network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkAttachment {
    /// The network's id, when the engine gave one. A container sharing
    /// another's network stack has none.
    pub network_id: Option<String>,
    pub network: String,
    pub ip_address: Option<String>,
}

impl Container {
    /// The first 12 characters of the id, as `docker ps` shows it.
    pub fn short_id(&self) -> &str {
        self.id.get(..12).unwrap_or(&self.id)
    }

    /// Its name within its Compose project, such as `web-1`, which Compose
    /// itself names `shop-web-1`. `None` outside a project, or without the
    /// service label.
    pub fn compose_name(&self) -> Option<String> {
        self.compose_project.as_ref()?;
        let service = self.compose_service.as_deref()?;
        Some(match self.compose_number {
            Some(number) => format!("{service}-{number}"),
            None => service.to_owned(),
        })
    }

    /// Map the engine's summary. Returns `None` for a summary without an id,
    /// which the engine never sends in practice.
    pub(crate) fn from_summary(summary: ContainerSummary) -> Option<Self> {
        let id = summary.id?;
        let name = summary
            .names
            .and_then(|names| names.into_iter().next())
            .map(|name| name.trim_start_matches('/').to_owned())
            .unwrap_or_else(|| id.chars().take(12).collect());
        let created = summary
            .created
            .and_then(|seconds| u64::try_from(seconds).ok())
            .map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
        let mut labels = summary.labels.unwrap_or_default();
        let compose_project = labels.remove(COMPOSE_PROJECT_LABEL);
        let compose_service = labels.remove(COMPOSE_SERVICE_LABEL);
        let compose_number = labels
            .remove(COMPOSE_NUMBER_LABEL)
            .and_then(|number| number.parse().ok());
        let volumes = summary
            .mounts
            .unwrap_or_default()
            .into_iter()
            .filter_map(VolumeMount::from_mount)
            .collect();
        let mut networks: Vec<NetworkAttachment> = summary
            .network_settings
            .and_then(|settings| settings.networks)
            .unwrap_or_default()
            .into_iter()
            .map(|(network, endpoint)| NetworkAttachment {
                network,
                network_id: endpoint.network_id.filter(|id| !id.is_empty()),
                ip_address: endpoint.ip_address.filter(|ip| !ip.is_empty()),
            })
            .collect();
        networks.sort_by(|a, b| a.network.cmp(&b.network));

        Some(Self {
            id,
            name,
            image: summary.image.unwrap_or_default(),
            image_id: summary.image_id.filter(|id| !id.is_empty()),
            // Filled in by the watcher, which knows where images came from.
            image_page: None,
            state: summary
                .state
                .map_or(ContainerState::Unknown, ContainerState::from),
            status: summary.status.unwrap_or_default(),
            ports: summary
                .ports
                .unwrap_or_default()
                .into_iter()
                .map(PortMapping::from)
                .collect(),
            created,
            compose_project,
            compose_service,
            compose_number,
            volumes,
            networks,
        })
    }
}

/// The container's lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerState {
    Created,
    Running,
    Paused,
    Restarting,
    Stopping,
    Exited,
    Removing,
    Dead,
    Unknown,
}

impl ContainerState {
    /// The lowercase word Docker uses, such as `running`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Restarting => "restarting",
            Self::Stopping => "stopping",
            Self::Exited => "exited",
            Self::Removing => "removing",
            Self::Dead => "dead",
            Self::Unknown => "unknown",
        }
    }
}

impl From<ContainerSummaryStateEnum> for ContainerState {
    fn from(state: ContainerSummaryStateEnum) -> Self {
        match state {
            ContainerSummaryStateEnum::CREATED => Self::Created,
            ContainerSummaryStateEnum::RUNNING => Self::Running,
            ContainerSummaryStateEnum::PAUSED => Self::Paused,
            ContainerSummaryStateEnum::RESTARTING => Self::Restarting,
            ContainerSummaryStateEnum::STOPPING => Self::Stopping,
            ContainerSummaryStateEnum::EXITED | ContainerSummaryStateEnum::STOPPED => Self::Exited,
            ContainerSummaryStateEnum::REMOVING => Self::Removing,
            ContainerSummaryStateEnum::DEAD => Self::Dead,
            ContainerSummaryStateEnum::EMPTY => Self::Unknown,
        }
    }
}

/// A container port, and where it is published on the host, if it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortMapping {
    pub host_ip: Option<String>,
    pub host_port: Option<u16>,
    pub container_port: u16,
    pub protocol: &'static str,
}

impl From<PortSummary> for PortMapping {
    fn from(port: PortSummary) -> Self {
        Self {
            host_ip: port.ip.filter(|ip| !ip.is_empty()),
            host_port: port.public_port,
            container_port: port.private_port,
            protocol: match port.typ {
                Some(PortSummaryTypeEnum::UDP) => "udp",
                Some(PortSummaryTypeEnum::SCTP) => "sctp",
                _ => "tcp",
            },
        }
    }
}

impl fmt::Display for PortMapping {
    /// As `docker ps` shows it: `0.0.0.0:8080->80/tcp`, or `80/tcp` when the
    /// port is not published.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(host_port) = self.host_port {
            match self.host_ip.as_deref() {
                // IPv6 addresses need brackets before the port.
                Some(ip) if ip.contains(':') => write!(f, "[{ip}]:{host_port}->")?,
                Some(ip) => write!(f, "{ip}:{host_port}->")?,
                None => write!(f, "{host_port}->")?,
            }
        }
        write!(f, "{}/{}", self.container_port, self.protocol)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bollard::models::{ContainerSummaryNetworkSettings, EndpointSettings};

    use super::*;

    fn summary() -> ContainerSummary {
        ContainerSummary {
            id: Some("a".repeat(64)),
            names: Some(vec!["/web".to_owned()]),
            image: Some("nginx:1.29".to_owned()),
            created: Some(1_700_000_000),
            state: Some(ContainerSummaryStateEnum::RUNNING),
            ports: Some(vec![PortSummary {
                ip: Some("0.0.0.0".to_owned()),
                private_port: 80,
                public_port: Some(8080),
                typ: Some(PortSummaryTypeEnum::TCP),
            }]),
            labels: Some(HashMap::from([
                (COMPOSE_PROJECT_LABEL.to_owned(), "shop".to_owned()),
                (COMPOSE_SERVICE_LABEL.to_owned(), "web".to_owned()),
                (COMPOSE_NUMBER_LABEL.to_owned(), "2".to_owned()),
            ])),
            mounts: Some(vec![
                MountPoint {
                    typ: Some("volume".to_owned()),
                    name: Some("shop_data".to_owned()),
                    destination: Some("/data".to_owned()),
                    rw: Some(false),
                    ..Default::default()
                },
                MountPoint {
                    typ: Some("bind".to_owned()),
                    source: Some("/srv".to_owned()),
                    destination: Some("/srv".to_owned()),
                    ..Default::default()
                },
            ]),
            network_settings: Some(ContainerSummaryNetworkSettings {
                networks: Some(HashMap::from([(
                    "shop_default".to_owned(),
                    EndpointSettings {
                        network_id: Some("n1".to_owned()),
                        ip_address: Some("172.22.0.2".to_owned()),
                        ..Default::default()
                    },
                )])),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn maps_a_summary() {
        let container = Container::from_summary(summary()).expect("has an id");
        assert_eq!(container.name, "web");
        assert_eq!(container.image, "nginx:1.29");
        assert_eq!(container.state, ContainerState::Running);
        assert_eq!(container.ports[0].to_string(), "0.0.0.0:8080->80/tcp");
        assert_eq!(
            container.created,
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        );
        assert_eq!(container.compose_project.as_deref(), Some("shop"));
        assert_eq!(container.compose_name().as_deref(), Some("web-2"));
        assert_eq!(container.short_id(), "aaaaaaaaaaaa");
        assert_eq!(
            container.volumes,
            [VolumeMount {
                volume: "shop_data".to_owned(),
                destination: "/data".to_owned(),
                read_only: true,
            }]
        );
        assert_eq!(
            container.networks,
            [NetworkAttachment {
                network_id: Some("n1".to_owned()),
                network: "shop_default".to_owned(),
                ip_address: Some("172.22.0.2".to_owned()),
            }]
        );
    }

    #[test]
    fn fills_gaps_in_a_sparse_summary() {
        let container = Container::from_summary(ContainerSummary {
            id: Some("0123456789abcdef".to_owned()),
            ..Default::default()
        })
        .expect("has an id");
        assert_eq!(container.name, "0123456789ab");
        assert_eq!(container.state, ContainerState::Unknown);
        assert!(container.ports.is_empty());
        assert_eq!(container.created, None);
        assert_eq!(container.compose_project, None);
    }

    #[test]
    fn a_summary_without_an_id_is_dropped() {
        assert_eq!(Container::from_summary(ContainerSummary::default()), None);
    }

    #[test]
    fn formats_ports_like_docker_ps() {
        let port = |host_ip: Option<&str>, host_port, protocol| PortMapping {
            host_ip: host_ip.map(str::to_owned),
            host_port,
            container_port: 53,
            protocol,
        };
        assert_eq!(port(None, None, "udp").to_string(), "53/udp");
        assert_eq!(
            port(Some("::"), Some(5353), "udp").to_string(),
            "[::]:5353->53/udp"
        );
        assert_eq!(port(None, Some(5353), "tcp").to_string(), "5353->53/tcp");
    }
}
