//! A container's full configuration, as `docker inspect` shows it, in
//! Tugboat's own types.

use std::collections::BTreeMap;
use std::time::Duration;

use bollard::models::ContainerInspectResponse;

use crate::client::{Client, RequestError};

/// What the Inspect tab shows about a container.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerDetails {
    pub id: String,
    pub name: String,
    /// The image as the container was created from it, such as `nginx:1`.
    pub image: String,
    /// The image's id, such as `sha256:…`.
    pub image_id: Option<String>,
    /// The program and its arguments, entrypoint included.
    pub command: Vec<String>,
    pub created: Option<String>,
    pub started: Option<String>,
    pub finished: Option<String>,
    pub exit_code: Option<i64>,
    /// Why the container failed to start, when it did.
    pub error: Option<String>,
    /// How long it ran, from its last start to when it stopped; `None`
    /// while it runs, or when it never started.
    pub ran_for: Option<Duration>,
    /// Whether the kernel stopped it for running out of memory.
    pub oom_killed: bool,
    /// Whether its input is kept open (`docker run -i`), so a shell waits
    /// for input instead of exiting at once.
    pub open_stdin: bool,
    /// Such as `unless-stopped` or `on-failure (max 5)`.
    pub restart_policy: Option<String>,
    pub restart_count: i64,
    pub working_dir: Option<String>,
    pub user: Option<String>,
    pub hostname: Option<String>,
    /// Sorted by port number.
    pub ports: Vec<PortDetails>,
    pub mounts: Vec<MountDetails>,
    /// Sorted by network name.
    pub networks: Vec<NetworkDetails>,
    /// In the container's order: later entries win, as in the process.
    pub env: Vec<(String, String)>,
    /// Sorted by key.
    pub labels: Vec<(String, String)>,
}

/// A port the container exposes, and where the host publishes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortDetails {
    /// Such as `80/tcp`.
    pub port: String,
    /// Host addresses, such as `0.0.0.0:8080`; empty when only exposed.
    pub published: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountDetails {
    /// `bind`, `volume`, `tmpfs` and so on.
    pub kind: String,
    /// The volume's name, or the path on the host.
    pub source: String,
    pub destination: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkDetails {
    pub name: String,
    pub ip_address: Option<String>,
    pub gateway: Option<String>,
}

impl Client {
    /// Everything `docker inspect` says about the container, in our types.
    pub async fn inspect(&self, id: &str) -> Result<ContainerDetails, RequestError> {
        self.request(async |engine| engine.docker.inspect_container(id, None).await)
            .await
            .map(ContainerDetails::from_inspect)
    }
}

/// An empty string as `None`.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

impl ContainerDetails {
    fn from_inspect(inspect: ContainerInspectResponse) -> Self {
        let config = inspect.config.unwrap_or_default();
        let state = inspect.state.unwrap_or_default();
        let host = inspect.host_config.unwrap_or_default();
        let network = inspect.network_settings.unwrap_or_default();

        let command = inspect
            .path
            .into_iter()
            .filter(|path| !path.is_empty())
            .chain(inspect.args.unwrap_or_default())
            .collect();

        let restart_policy = host.restart_policy.and_then(|policy| {
            let name = policy.name?.to_string();
            match policy.maximum_retry_count {
                Some(max) if max > 0 => Some(format!("{name} (max {max})")),
                _ if name.is_empty() => None,
                _ => Some(name),
            }
        });

        // Exposed ports, with the host addresses that publish them.
        let mut ports: BTreeMap<(u16, String), Vec<String>> = BTreeMap::new();
        let port_key = |port: &str| {
            let number = port.split('/').next().and_then(|n| n.parse().ok());
            (number.unwrap_or(u16::MAX), port.to_owned())
        };
        for port in config.exposed_ports.unwrap_or_default() {
            ports.entry(port_key(&port)).or_default();
        }
        for (port, bindings) in network.ports.unwrap_or_default() {
            let published = ports.entry(port_key(&port)).or_default();
            for binding in bindings.unwrap_or_default() {
                let ip = binding.host_ip.unwrap_or_default();
                let host_port = binding.host_port.unwrap_or_default();
                let address = match ip.contains(':') {
                    true => format!("[{ip}]:{host_port}"),
                    false => format!("{ip}:{host_port}"),
                };
                if !published.contains(&address) {
                    published.push(address);
                }
            }
        }
        let ports = ports
            .into_iter()
            .map(|((_, port), published)| PortDetails { port, published })
            .collect();

        let mounts = inspect
            .mounts
            .unwrap_or_default()
            .into_iter()
            .map(|mount| MountDetails {
                kind: mount.typ.unwrap_or_default(),
                source: non_empty(mount.name)
                    .or(non_empty(mount.source))
                    .unwrap_or_default(),
                destination: mount.destination.unwrap_or_default(),
                read_only: mount.rw == Some(false),
            })
            .collect();

        let networks: BTreeMap<String, NetworkDetails> = network
            .networks
            .unwrap_or_default()
            .into_iter()
            .map(|(name, endpoint)| {
                let ip_address = non_empty(endpoint.ip_address).map(|ip| {
                    match endpoint.ip_prefix_len.filter(|len| *len > 0) {
                        Some(len) => format!("{ip}/{len}"),
                        None => ip,
                    }
                });
                let details = NetworkDetails {
                    name: name.clone(),
                    ip_address,
                    gateway: non_empty(endpoint.gateway),
                };
                (name, details)
            })
            .collect();

        let env = config
            .env
            .unwrap_or_default()
            .into_iter()
            .map(|entry| match entry.split_once('=') {
                Some((key, value)) => (key.to_owned(), value.to_owned()),
                None => (entry, String::new()),
            })
            .collect();

        let labels: BTreeMap<String, String> =
            config.labels.unwrap_or_default().into_iter().collect();

        Self {
            id: inspect.id.unwrap_or_default(),
            name: inspect
                .name
                .unwrap_or_default()
                .trim_start_matches('/')
                .to_owned(),
            image: config.image.unwrap_or_default(),
            image_id: non_empty(inspect.image),
            command,
            created: inspect.created.as_deref().and_then(docker_time),
            started: state.started_at.as_deref().and_then(docker_time),
            finished: state.finished_at.as_deref().and_then(docker_time),
            exit_code: state.exit_code,
            error: non_empty(state.error),
            ran_for: ran_for(state.started_at.as_deref(), state.finished_at.as_deref()),
            oom_killed: state.oom_killed.unwrap_or_default(),
            open_stdin: config.open_stdin.unwrap_or_default(),
            restart_policy,
            restart_count: inspect.restart_count.unwrap_or_default(),
            working_dir: non_empty(config.working_dir),
            user: non_empty(config.user),
            hostname: non_empty(config.hostname),
            ports,
            mounts,
            networks: networks.into_values().collect(),
            env,
            labels: labels.into_iter().collect(),
        }
    }
}

/// The time from `started` to `finished`, when both are set and in order.
fn ran_for(started: Option<&str>, finished: Option<&str>) -> Option<Duration> {
    let started = crate::timestamp::parse(started?)?;
    let finished = crate::timestamp::parse(finished?)?;
    finished.duration_since(started).ok()
}

/// Docker's RFC 3339 time, such as `2026-12-27T13:20:40.123456789Z`, as
/// `2026-12-27 13:20:40 UTC`. Docker writes year 1 for "never".
fn docker_time(time: &str) -> Option<String> {
    if time.is_empty() || time.starts_with("0001-") {
        return None;
    }
    let (date, rest) = time.split_once('T')?;
    let clock = rest.get(..8).unwrap_or(rest);
    let zone = if rest.ends_with('Z') {
        "UTC".to_owned()
    } else {
        // An offset such as `+05:30`, after the fraction of a second.
        rest.rfind(['+', '-'])
            .map(|at| format!("UTC{}", &rest[at..]))
            .unwrap_or_default()
    };
    Some(format!("{date} {clock} {zone}").trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bollard::models::{
        ContainerConfig, ContainerState, EndpointSettings, HostConfig, MountPoint, NetworkSettings,
        PortBinding, RestartPolicy, RestartPolicyNameEnum,
    };

    use super::*;

    #[test]
    fn formats_docker_times() {
        assert_eq!(
            docker_time("2026-12-27T13:20:40.123456789Z").as_deref(),
            Some("2026-12-27 13:20:40 UTC")
        );
        assert_eq!(
            docker_time("2026-12-27T13:20:40+05:30").as_deref(),
            Some("2026-12-27 13:20:40 UTC+05:30")
        );
        assert_eq!(docker_time("0001-01-01T00:00:00Z"), None);
        assert_eq!(docker_time(""), None);
    }

    #[test]
    fn maps_an_inspect_response() {
        let inspect = ContainerInspectResponse {
            id: Some("abc".to_owned()),
            name: Some("/web".to_owned()),
            path: Some("nginx".to_owned()),
            args: Some(vec!["-g".to_owned(), "daemon off;".to_owned()]),
            image: Some("sha256:123".to_owned()),
            state: Some(ContainerState {
                started_at: Some("2026-12-27T13:20:40Z".to_owned()),
                finished_at: Some("0001-01-01T00:00:00Z".to_owned()),
                exit_code: Some(0),
                error: Some(String::new()),
                ..Default::default()
            }),
            host_config: Some(HostConfig {
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::ON_FAILURE),
                    maximum_retry_count: Some(5),
                }),
                ..Default::default()
            }),
            config: Some(ContainerConfig {
                image: Some("nginx:1".to_owned()),
                exposed_ports: Some(vec!["443/tcp".to_owned(), "80/tcp".to_owned()]),
                env: Some(vec!["A=1".to_owned(), "B=x=y".to_owned(), "C".to_owned()]),
                labels: Some(HashMap::from([
                    ("z".to_owned(), "1".to_owned()),
                    ("a".to_owned(), "2".to_owned()),
                ])),
                working_dir: Some(String::new()),
                ..Default::default()
            }),
            mounts: Some(vec![MountPoint {
                typ: Some("volume".to_owned()),
                name: Some("data".to_owned()),
                source: Some("/var/lib/docker/volumes/data/_data".to_owned()),
                destination: Some("/data".to_owned()),
                rw: Some(false),
                ..Default::default()
            }]),
            network_settings: Some(NetworkSettings {
                ports: Some(HashMap::from([(
                    "80/tcp".to_owned(),
                    Some(vec![
                        PortBinding {
                            host_ip: Some("0.0.0.0".to_owned()),
                            host_port: Some("8080".to_owned()),
                        },
                        PortBinding {
                            host_ip: Some("::".to_owned()),
                            host_port: Some("8080".to_owned()),
                        },
                    ]),
                )])),
                networks: Some(HashMap::from([(
                    "bridge".to_owned(),
                    EndpointSettings {
                        ip_address: Some("172.17.0.2".to_owned()),
                        ip_prefix_len: Some(16),
                        gateway: Some("172.17.0.1".to_owned()),
                        ..Default::default()
                    },
                )])),
                ..Default::default()
            }),
            ..Default::default()
        };

        let details = ContainerDetails::from_inspect(inspect);
        assert_eq!(details.name, "web");
        assert_eq!(details.command, ["nginx", "-g", "daemon off;"]);
        assert_eq!(details.started.as_deref(), Some("2026-12-27 13:20:40 UTC"));
        assert_eq!(details.finished, None);
        assert_eq!(details.error, None);
        assert_eq!(details.ran_for, None);
        assert!(!details.oom_killed && !details.open_stdin);
        assert_eq!(details.working_dir, None);
        assert_eq!(
            details.restart_policy.as_deref(),
            Some("on-failure (max 5)")
        );
        assert_eq!(
            details.ports,
            [
                PortDetails {
                    port: "80/tcp".to_owned(),
                    published: vec!["0.0.0.0:8080".to_owned(), "[::]:8080".to_owned()],
                },
                PortDetails {
                    port: "443/tcp".to_owned(),
                    published: vec![],
                },
            ]
        );
        assert_eq!(details.mounts[0].source, "data");
        assert!(details.mounts[0].read_only);
        assert_eq!(
            details.networks[0].ip_address.as_deref(),
            Some("172.17.0.2/16")
        );
        assert_eq!(
            details.env,
            [
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "x=y".to_owned()),
                ("C".to_owned(), String::new()),
            ]
        );
        assert_eq!(details.labels[0].0, "a");
    }

    #[test]
    fn measures_how_long_it_ran() {
        let ran = |started, finished| super::ran_for(Some(started), Some(finished));
        assert_eq!(
            ran("2026-12-27T13:20:40Z", "2026-12-27T13:20:42.5Z"),
            Some(Duration::from_millis(2500))
        );
        assert_eq!(ran("2026-12-27T13:20:40Z", "0001-01-01T00:00:00Z"), None);
        // Started again since it last stopped.
        assert_eq!(ran("2026-12-27T13:20:40Z", "2026-12-27T13:00:00Z"), None);
    }
}
