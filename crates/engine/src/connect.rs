//! Finding the Docker Engine and connecting to it.

use std::error::Error as _;
use std::fmt;
use std::io;

use bollard::Docker;
use bollard::errors::Error as BollardError;

/// The host when nothing else names one, as in the Docker CLI. bollard has
/// the same constant but does not export it.
const DEFAULT_HOST: &str = "unix:///var/run/docker.sock";

/// Where the engine is: the Docker context it came from, if any, and its
/// host URL, such as `unix:///var/run/docker.sock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The Docker context name, or `None` when `DOCKER_HOST` or the default
    /// socket decided the host.
    pub context: Option<String>,
    pub host: String,
}

impl Endpoint {
    /// Resolve the endpoint as the Docker CLI does: `DOCKER_HOST`, then
    /// `DOCKER_CONTEXT`, then the current context in `~/.docker/config.json`,
    /// then the default socket.
    pub fn resolve() -> Result<Self, ConnectError> {
        let host =
            bollard::context::resolve_host(DEFAULT_HOST).map_err(|error| classify(&error))?;
        let context = if std::env::var_os("DOCKER_HOST").is_some_and(|host| !host.is_empty()) {
            None
        } else {
            bollard::context::current_context_name()
        };
        Ok(Self { context, host })
    }

    /// Whether this build can talk to the endpoint. SSH and TLS endpoints
    /// need bollard features that are not enabled yet.
    fn is_supported(&self) -> bool {
        let tls = std::env::var_os("DOCKER_TLS_VERIFY").is_some_and(|value| !value.is_empty());
        let host = self.host.as_str();
        host.starts_with("unix://")
            || (host.starts_with("tcp://") && !tls)
            || (host.starts_with("http://") && !tls)
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.context {
            Some(context) => write!(f, "{context} · {}", self.host),
            None => f.write_str(&self.host),
        }
    }
}

/// Why the engine cannot be reached, sorted into the cases the UI explains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// `DOCKER_CONTEXT` or the CLI's current context names a context that
    /// does not exist.
    ContextNotFound { name: String },
    /// Nothing is listening: the socket is missing or refuses connections.
    EngineNotRunning,
    /// The socket exists, but this user may not open it.
    PermissionDenied,
    /// An SSH or TLS endpoint, which this build does not support yet.
    UnsupportedEndpoint { host: String },
    /// Anything else, with the library's message.
    Other(String),
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContextNotFound { name } => write!(f, "Docker context `{name}` not found"),
            Self::EngineNotRunning => f.write_str("the Docker Engine is not running"),
            Self::PermissionDenied => f.write_str("permission denied on the Docker socket"),
            Self::UnsupportedEndpoint { host } => write!(f, "unsupported endpoint {host}"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ConnectError {}

/// A connection to the Docker Engine. Cheap to clone.
///
/// It wraps bollard's client so that bollard types stay inside this crate.
#[derive(Debug, Clone)]
pub struct Engine {
    pub(crate) docker: Docker,
    endpoint: Endpoint,
}

impl Engine {
    /// Connect to `endpoint`, and check with a ping that the engine answers.
    pub async fn connect(endpoint: Endpoint) -> Result<Self, ConnectError> {
        if !endpoint.is_supported() {
            return Err(ConnectError::UnsupportedEndpoint {
                host: endpoint.host,
            });
        }
        // A missing socket fails here; a stopped engine or a permission
        // problem only fails on the first request, hence the ping.
        let docker = Docker::connect_with_host(&endpoint.host).map_err(|error| classify(&error))?;
        // bollard speaks the newest API version it knows. Agree on one the
        // engine supports, so an older engine does not reject every request.
        let docker = docker
            .negotiate_version()
            .await
            .map_err(|error| classify(&error))?;
        docker.ping().await.map_err(|error| classify(&error))?;
        Ok(Self { docker, endpoint })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
}

/// Sort a bollard error into a [`ConnectError`].
pub(crate) fn classify(error: &BollardError) -> ConnectError {
    match error {
        BollardError::DockerContextNotFoundError { name } => {
            ConnectError::ContextNotFound { name: name.clone() }
        }
        BollardError::SocketNotFoundError(_) => ConnectError::EngineNotRunning,
        BollardError::UnsupportedURISchemeError { uri } => {
            ConnectError::UnsupportedEndpoint { host: uri.clone() }
        }
        _ => match io_error_kind(error) {
            Some(io::ErrorKind::PermissionDenied) => ConnectError::PermissionDenied,
            Some(io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                ConnectError::EngineNotRunning
            }
            _ => ConnectError::Other(error.to_string()),
        },
    }
}

/// The kind of the I/O error behind `error`, if there is one.
fn io_error_kind(error: &BollardError) -> Option<io::ErrorKind> {
    // `IOError` is `#[error(transparent)]`, so `source()` skips the
    // `io::Error` it holds: match it directly.
    if let BollardError::IOError { err } = error {
        return Some(err.kind());
    }
    // Other variants, such as the HTTP client's, wrap it a few levels down.
    let mut source = error.source();
    while let Some(current) = source {
        if let Some(io_error) = current.downcast_ref::<io::Error>() {
            return Some(io_error.kind());
        }
        source = current.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    use super::*;

    /// A fresh directory for one test's socket.
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tugboat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn unix_endpoint(path: &std::path::Path) -> Endpoint {
        Endpoint {
            context: None,
            host: format!("unix://{}", path.display()),
        }
    }

    #[tokio::test]
    async fn missing_socket_means_engine_not_running() {
        let dir = temp_dir("missing");
        let error = Engine::connect(unix_endpoint(&dir.join("docker.sock")))
            .await
            .expect_err("no socket");
        assert_eq!(error, ConnectError::EngineNotRunning);
    }

    #[tokio::test]
    async fn socket_without_listener_means_engine_not_running() {
        let dir = temp_dir("refused");
        let path = dir.join("docker.sock");
        // Bind, then drop the listener: the file stays, nobody accepts.
        drop(UnixListener::bind(&path).expect("bind"));
        let error = Engine::connect(unix_endpoint(&path))
            .await
            .expect_err("refused");
        assert_eq!(error, ConnectError::EngineNotRunning);
    }

    #[tokio::test]
    async fn unreadable_socket_means_permission_denied() {
        let dir = temp_dir("denied");
        let path = dir.join("docker.sock");
        let _listener = UnixListener::bind(&path).expect("bind");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))
            .expect("chmod our own test socket");
        let result = Engine::connect(unix_endpoint(&path)).await;
        // Root ignores file permissions, so only check as a normal user.
        if !is_root() {
            assert_eq!(result.expect_err("denied"), ConnectError::PermissionDenied);
        }
    }

    #[tokio::test]
    async fn ssh_and_https_are_unsupported() {
        for host in ["ssh://user@example.com", "https://example.com:2376"] {
            let endpoint = Endpoint {
                context: None,
                host: host.to_owned(),
            };
            assert_eq!(
                Engine::connect(endpoint).await.expect_err("unsupported"),
                ConnectError::UnsupportedEndpoint {
                    host: host.to_owned()
                }
            );
        }
    }

    #[test]
    fn missing_context_is_reported_by_name() {
        let error = BollardError::DockerContextNotFoundError {
            name: "nope".to_owned(),
        };
        assert_eq!(
            classify(&error),
            ConnectError::ContextNotFound {
                name: "nope".to_owned()
            }
        );
    }

    #[test]
    fn endpoint_shows_its_context() {
        let endpoint = Endpoint {
            context: Some("rootless".to_owned()),
            host: "unix:///run/user/1000/docker.sock".to_owned(),
        };
        assert_eq!(
            endpoint.to_string(),
            "rootless · unix:///run/user/1000/docker.sock"
        );
    }

    fn is_root() -> bool {
        std::fs::metadata("/proc/self")
            .map(|meta| std::os::unix::fs::MetadataExt::uid(&meta) == 0)
            .unwrap_or(false)
    }
}
