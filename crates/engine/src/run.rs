//! Running a new container: what an image offers to start from, the
//! container asked for, and creating and starting it.

use std::collections::HashMap;

use bollard::models::{
    ContainerCreateBody, HostConfig, Mount, MountType, PortBinding, RestartPolicy,
    RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    CreateContainerOptions, InspectImageOptions, RemoveContainerOptions,
};

use crate::client::{Client, RequestError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Protocol {
    #[default]
    Tcp,
    Udp,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

/// What an image sets for the containers made from it, to start a form
/// from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImageDefaults {
    /// The ports it declares with `EXPOSE`, in order.
    pub exposed_ports: Vec<(u16, Protocol)>,
    pub env: Vec<(String, String)>,
    /// Its `CMD`, which a command given to the container replaces.
    pub command: Vec<String>,
    /// Its `ENTRYPOINT`, which the command is passed to, if it has one.
    pub entrypoint: Vec<String>,
}

/// Read `80/tcp` and the like.
fn exposed_port(text: &str) -> Option<(u16, Protocol)> {
    let (port, protocol) = text.split_once('/').unwrap_or((text, "tcp"));
    let protocol = match protocol {
        "tcp" => Protocol::Tcp,
        "udp" => Protocol::Udp,
        // SCTP, which the form does not offer.
        _ => return None,
    };
    Some((port.parse().ok()?, protocol))
}

impl ImageDefaults {
    fn from_config(config: bollard::models::ImageConfig) -> Self {
        let mut exposed_ports: Vec<_> = config
            .exposed_ports
            .unwrap_or_default()
            .iter()
            .filter_map(|port| exposed_port(port))
            .collect();
        exposed_ports.sort();
        let env = config
            .env
            .unwrap_or_default()
            .into_iter()
            .map(|pair| match pair.split_once('=') {
                Some((key, value)) => (key.to_owned(), value.to_owned()),
                None => (pair, String::new()),
            })
            .collect();
        Self {
            exposed_ports,
            env,
            command: config.cmd.unwrap_or_default(),
            entrypoint: config.entrypoint.unwrap_or_default(),
        }
    }
}

/// A port published on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishedPort {
    /// 0 for any free port, which Docker picks.
    pub host: u16,
    pub container: u16,
    pub protocol: Protocol,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountSource {
    /// A named volume, which Docker creates, empty, if it does not exist.
    Volume(String),
    /// An absolute path to a folder on the engine's machine.
    Folder(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMount {
    pub source: MountSource,
    /// The absolute path inside the container.
    pub target: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Restart {
    #[default]
    No,
    OnFailure,
    UnlessStopped,
    Always,
}

impl Restart {
    pub const ALL: [Restart; 4] = [Self::No, Self::OnFailure, Self::UnlessStopped, Self::Always];

    /// Docker's name, as `docker run --restart` takes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::OnFailure => "on-failure",
            Self::UnlessStopped => "unless-stopped",
            Self::Always => "always",
        }
    }

    fn model(self) -> RestartPolicyNameEnum {
        match self {
            Self::No => RestartPolicyNameEnum::NO,
            Self::OnFailure => RestartPolicyNameEnum::ON_FAILURE,
            Self::UnlessStopped => RestartPolicyNameEnum::UNLESS_STOPPED,
            Self::Always => RestartPolicyNameEnum::ALWAYS,
        }
    }
}

/// A container to create and start.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewContainer {
    /// A reference such as `nginx:alpine`, or an image id. It must be on
    /// the engine already.
    pub image: String,
    /// Without one, Docker makes one up.
    pub name: Option<String>,
    pub ports: Vec<PublishedPort>,
    pub mounts: Vec<NewMount>,
    /// Added to the image's, replacing any of the same name.
    pub env: Vec<(String, String)>,
    /// A network's name; `bridge` is Docker's default.
    pub network: String,
    pub restart: Restart,
    /// Replaces the image's `CMD`.
    pub command: Option<Vec<String>>,
    /// Keep input open and give it a terminal, as `docker run -it` does, so
    /// a shell waits for input instead of exiting at once.
    pub interactive: bool,
}

impl NewContainer {
    fn request(&self, labels: HashMap<String, String>) -> ContainerCreateBody {
        // Several host ports may publish one container port.
        let mut bindings: HashMap<String, Option<Vec<PortBinding>>> = HashMap::new();
        for port in &self.ports {
            let key = format!("{}/{}", port.container, port.protocol.as_str());
            let binding = PortBinding {
                host_ip: None,
                // Empty: any free port.
                host_port: Some(match port.host {
                    0 => String::new(),
                    host => host.to_string(),
                }),
            };
            bindings
                .entry(key)
                .or_insert_with(|| Some(Vec::new()))
                .get_or_insert_with(Vec::new)
                .push(binding);
        }
        let mut exposed: Vec<String> = bindings.keys().cloned().collect();
        exposed.sort();
        let mounts = self
            .mounts
            .iter()
            .map(|mount| {
                let (typ, source) = match &mount.source {
                    MountSource::Volume(name) => (MountType::VOLUME, name),
                    MountSource::Folder(path) => (MountType::BIND, path),
                };
                Mount {
                    target: Some(mount.target.clone()),
                    source: Some(source.clone()),
                    typ: Some(typ),
                    read_only: Some(mount.read_only),
                    ..Default::default()
                }
            })
            .collect();
        let env = self
            .env
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        ContainerCreateBody {
            image: Some(self.image.clone()),
            env: Some(env),
            cmd: self.command.clone(),
            tty: Some(self.interactive),
            open_stdin: Some(self.interactive),
            exposed_ports: Some(exposed),
            labels: Some(labels),
            host_config: Some(HostConfig {
                port_bindings: Some(bindings),
                mounts: Some(mounts),
                network_mode: Some(self.network.clone()),
                restart_policy: Some(RestartPolicy {
                    name: Some(self.restart.model()),
                    maximum_retry_count: None,
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

/// Whether `command` is a shell on its own, such as alpine's `/bin/sh`,
/// which exits at once unless its input is kept open.
pub fn is_bare_shell(command: &[String]) -> bool {
    let [program] = command else {
        return false;
    };
    let name = program.rsplit('/').next().unwrap_or(program);
    matches!(
        name,
        "sh" | "bash" | "ash" | "dash" | "zsh" | "fish" | "ksh" | "mksh"
    )
}

/// Split a command typed on one line into its arguments, as a shell would
/// split it, without expanding anything: spaces separate arguments, quotes
/// keep them together (`'…'` as written, `"…"` with `\"` and `\\`), and a
/// backslash outside quotes keeps the next character as it is.
pub fn split_command(text: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current: Option<String> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if let Some(arg) = current.take() {
                    args.push(arg);
                }
            }
            '\'' => {
                let arg = current.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => arg.push(c),
                        None => return Err("A ' quote is not closed.".to_owned()),
                    }
                }
            }
            '"' => {
                let arg = current.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\')) => arg.push(c),
                            Some(c) => {
                                arg.push('\\');
                                arg.push(c);
                            }
                            None => return Err("A \" quote is not closed.".to_owned()),
                        },
                        Some(c) => arg.push(c),
                        None => return Err("A \" quote is not closed.".to_owned()),
                    }
                }
            }
            '\\' => {
                let arg = current.get_or_insert_with(String::new);
                match chars.next() {
                    Some(c) => arg.push(c),
                    None => return Err("The command ends with a lone \\.".to_owned()),
                }
            }
            c => current.get_or_insert_with(String::new).push(c),
        }
    }
    args.extend(current);
    Ok(args)
}

/// Show arguments as one line that `split_command` reads back the same.
pub fn join_command(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            let plain = !arg.is_empty()
                && arg
                    .chars()
                    .all(|c| !c.is_whitespace() && !matches!(c, '\'' | '"' | '\\'));
            if plain {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', r#"'"'"'"#))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Client {
    /// What the image sets for its containers, or `None` when it is not on
    /// the engine (it must be pulled first).
    pub async fn image_defaults(
        &self,
        reference: &str,
    ) -> Result<Option<ImageDefaults>, RequestError> {
        let result = self
            .request(async |engine| {
                engine
                    .docker
                    .inspect_image(reference, None::<InspectImageOptions>)
                    .await
            })
            .await;
        match result {
            Ok(image) => Ok(Some(ImageDefaults::from_config(
                image.config.unwrap_or_default(),
            ))),
            Err(RequestError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Create the container and start it, and give back its id. When it
    /// cannot start, such as for a host port already in use, the container
    /// just made is removed again, so the same form can be sent once more.
    pub async fn run_container(&self, container: &NewContainer) -> Result<String, RequestError> {
        self.run_labelled_container(container, HashMap::new()).await
    }

    pub(crate) async fn run_labelled_container(
        &self,
        container: &NewContainer,
        labels: HashMap<String, String>,
    ) -> Result<String, RequestError> {
        let options = CreateContainerOptions {
            name: container.name.clone(),
            ..Default::default()
        };
        let body = container.request(labels);
        let created = self
            .request(async |engine| engine.docker.create_container(Some(options), body).await)
            .await
            .map_err(|error| match error {
                RequestError::NotFound => RequestError::Other(format!(
                    "the image {} is not on this machine",
                    container.image
                )),
                error => error,
            })?;
        let id = created.id;
        let started = self
            .request(async |engine| engine.docker.start_container(&id, None).await)
            .await;
        if let Err(error) = started {
            // Its anonymous volumes go with it; named ones stay.
            let options = RemoveContainerOptions {
                force: true,
                v: true,
                ..Default::default()
            };
            let _ = self
                .request(async |engine| engine.docker.remove_container(&id, Some(options)).await)
                .await;
            return Err(error);
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn splits_commands_as_a_shell_would() {
        let split = |text| split_command(text).expect(text);
        assert_eq!(split("  sleep   30 "), strings(&["sleep", "30"]));
        assert_eq!(
            split(r#"sh -c 'echo "hi there"; exit 3'"#),
            strings(&["sh", "-c", r#"echo "hi there"; exit 3"#])
        );
        assert_eq!(
            split(r#"echo "a \"b\" \n""#),
            strings(&["echo", r#"a "b" \n"#])
        );
        assert_eq!(split(r"echo a\ b ''"), strings(&["echo", "a b", ""]));
        assert_eq!(split("x'y'z"), strings(&["xyz"]));
        assert_eq!(split(""), Vec::<String>::new());
        assert!(split_command("echo 'open").is_err());
        assert!(split_command("echo \"open").is_err());
        assert!(split_command("echo \\").is_err());
    }

    #[test]
    fn spots_a_bare_shell() {
        assert!(is_bare_shell(&strings(&["/bin/sh"])));
        assert!(is_bare_shell(&strings(&["bash"])));
        assert!(!is_bare_shell(&strings(&["sh", "-c", "sleep 1"])));
        assert!(!is_bare_shell(&strings(&["nginx"])));
        assert!(!is_bare_shell(&[]));
    }

    #[test]
    fn joins_commands_back() {
        for args in [
            strings(&["nginx", "-g", "daemon off;"]),
            strings(&["sh", "-c", "echo 'it''s'"]),
            strings(&["printf", ""]),
            strings(&["a\\b", "\"q\""]),
        ] {
            assert_eq!(split_command(&join_command(&args)), Ok(args));
        }
        assert_eq!(
            join_command(&strings(&["nginx", "-g", "daemon off;"])),
            "nginx -g 'daemon off;'"
        );
    }

    #[test]
    fn reads_image_defaults() {
        let defaults = ImageDefaults::from_config(bollard::models::ImageConfig {
            exposed_ports: Some(strings(&["443/tcp", "80/tcp", "53/udp", "9/sctp"])),
            env: Some(strings(&["PATH=/usr/bin", "EMPTY", "X=a=b"])),
            cmd: Some(strings(&["nginx", "-g", "daemon off;"])),
            ..Default::default()
        });
        assert_eq!(
            defaults.exposed_ports,
            [
                (53, Protocol::Udp),
                (80, Protocol::Tcp),
                (443, Protocol::Tcp)
            ]
        );
        assert_eq!(
            defaults.env,
            [("PATH", "/usr/bin"), ("EMPTY", ""), ("X", "a=b")]
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
        );
        assert_eq!(defaults.command, strings(&["nginx", "-g", "daemon off;"]));
        assert!(defaults.entrypoint.is_empty());
    }

    #[test]
    fn builds_the_create_request() {
        let container = NewContainer {
            image: "nginx:alpine".to_owned(),
            name: Some("web".to_owned()),
            ports: vec![
                PublishedPort {
                    host: 8080,
                    container: 80,
                    protocol: Protocol::Tcp,
                },
                PublishedPort {
                    host: 0,
                    container: 80,
                    protocol: Protocol::Tcp,
                },
                PublishedPort {
                    host: 5353,
                    container: 53,
                    protocol: Protocol::Udp,
                },
            ],
            mounts: vec![
                NewMount {
                    source: MountSource::Volume("data".to_owned()),
                    target: "/data".to_owned(),
                    read_only: false,
                },
                NewMount {
                    source: MountSource::Folder("/srv/site".to_owned()),
                    target: "/usr/share/nginx/html".to_owned(),
                    read_only: true,
                },
            ],
            env: vec![("MODE".to_owned(), "dev".to_owned())],
            network: "bridge".to_owned(),
            restart: Restart::UnlessStopped,
            command: None,
            interactive: true,
        };
        let body = container.request(HashMap::new());
        assert_eq!(body.image.as_deref(), Some("nginx:alpine"));
        assert_eq!(body.env, Some(strings(&["MODE=dev"])));
        assert_eq!(body.cmd, None);
        assert_eq!((body.tty, body.open_stdin), (Some(true), Some(true)));
        assert_eq!(body.exposed_ports, Some(strings(&["53/udp", "80/tcp"])));
        let host = body.host_config.expect("host config");
        let bindings = host.port_bindings.expect("bindings");
        let ports = |key: &str| -> Vec<String> {
            bindings[key]
                .iter()
                .flatten()
                .map(|binding| binding.host_port.clone().unwrap_or_default())
                .collect()
        };
        assert_eq!(ports("80/tcp"), ["8080", ""]);
        assert_eq!(ports("53/udp"), ["5353"]);
        let mounts = host.mounts.expect("mounts");
        assert_eq!(mounts[0].typ, Some(MountType::VOLUME));
        assert_eq!(mounts[1].typ, Some(MountType::BIND));
        assert_eq!(mounts[1].read_only, Some(true));
        assert_eq!(host.network_mode.as_deref(), Some("bridge"));
        assert_eq!(
            host.restart_policy.and_then(|policy| policy.name),
            Some(RestartPolicyNameEnum::UNLESS_STOPPED)
        );
    }

    /// Needs a running engine and `alpine:latest`. Runs a labelled
    /// container with a name, a variable, a published port and a command;
    /// then a second on the same host port, which cannot start and is
    /// removed again.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn runs_a_container_and_cleans_up_one_that_cannot_start() {
        use crate::testing::{TEST_LABEL, engine, remove};

        let engine = engine().await;
        let client = Client::new();
        let labels = || HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())]);
        let name = format!("tugboat-test-run-{}", std::process::id());
        // A port unlikely to be in use.
        let port = 40_000 + (std::process::id() % 20_000) as u16;
        let container = NewContainer {
            image: "alpine:latest".to_owned(),
            name: Some(name.clone()),
            ports: vec![PublishedPort {
                host: port,
                container: 80,
                protocol: Protocol::Tcp,
            }],
            env: vec![("TUGBOAT_GREETING".to_owned(), "hello there".to_owned())],
            network: "bridge".to_owned(),
            restart: Restart::No,
            command: Some(split_command("sleep 30").expect("command")),
            ..Default::default()
        };
        let clash = NewContainer {
            name: Some(format!("{name}-clash")),
            ..container.clone()
        };

        let defaults = client.image_defaults("alpine:latest").await;
        let missing = client
            .image_defaults("tugboat-test/no-such-image:never")
            .await;
        let started = client.run_labelled_container(&container, labels()).await;
        let clashed = client.run_labelled_container(&clash, labels()).await;
        let details = match &started {
            Ok(id) => Some(client.inspect(id).await),
            Err(_) => None,
        };
        let leftover = engine
            .docker
            .inspect_container(&format!("{name}-clash"), None)
            .await;
        if let Ok(id) = &started {
            remove(&engine, id).await;
        }
        if leftover.is_ok() {
            remove(&engine, &format!("{name}-clash")).await;
        }

        assert!(defaults.expect("inspect alpine").is_some());
        assert_eq!(missing.expect("inspect a missing image"), None);
        started.expect("run the container");
        let details = details.expect("inspected").expect("inspect");
        assert!(
            details
                .env
                .iter()
                .any(|(key, value)| key == "TUGBOAT_GREETING" && value == "hello there"),
            "{:?}",
            details.env
        );
        assert!(clashed.is_err(), "{clashed:?}");
        assert!(
            leftover.is_err(),
            "the container that could not start was left behind"
        );
    }

    /// Needs a running engine and `alpine:latest`. Its command is a bare
    /// shell: without its input kept open it exits at once, with code 0;
    /// with it, it keeps running.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn a_shell_keeps_running_only_when_interactive() {
        use crate::testing::{TEST_LABEL, engine, remove};

        let engine = engine().await;
        let client = Client::new();
        let labels = || HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())]);
        let plain = NewContainer {
            image: "alpine:latest".to_owned(),
            network: "bridge".to_owned(),
            ..Default::default()
        };
        let interactive = NewContainer {
            interactive: true,
            ..plain.clone()
        };
        let plain = client.run_labelled_container(&plain, labels()).await;
        let interactive = client.run_labelled_container(&interactive, labels()).await;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let plain_details = match &plain {
            Ok(id) => Some(client.inspect(id).await),
            Err(_) => None,
        };
        let running = match &interactive {
            Ok(id) => Some(engine.docker.inspect_container(id, None).await),
            Err(_) => None,
        };
        for id in [&plain, &interactive].into_iter().flatten() {
            remove(&engine, id).await;
        }

        let details = plain_details.expect("ran").expect("inspect");
        assert_eq!(details.exit_code, Some(0));
        assert!(
            details.ran_for.is_some_and(|ran| ran.as_secs() < 2),
            "{:?}",
            details.ran_for
        );
        assert!(!details.open_stdin);
        assert!(is_bare_shell(&details.command), "{:?}", details.command);
        let running = running.expect("ran").expect("inspect");
        assert_eq!(running.state.and_then(|state| state.running), Some(true));
    }
}
