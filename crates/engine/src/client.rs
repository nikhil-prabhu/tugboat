//! The connection for one-off requests: actions, inspect and exec. The
//! container watcher keeps its own.

use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use bollard::errors::Error as BollardError;

use crate::connect::{ConnectError, Endpoint, Engine, classify};

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// The container no longer exists.
    NotFound,
    /// Docker refused in the container's current state; its own message
    /// says why, such as "Container … is not running".
    Conflict(String),
    /// The engine could not be reached.
    EngineUnreachable(ConnectError),
    Other(String),
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("The container no longer exists."),
            Self::Conflict(message) | Self::Other(message) => f.write_str(&sentence(message)),
            Self::EngineUnreachable(error) => {
                write!(f, "The engine could not be reached: {error}.")
            }
        }
    }
}

impl std::error::Error for RequestError {}

/// Docker's messages start in lowercase and lack a full stop.
fn sentence(message: &str) -> String {
    let message = message.trim();
    let mut chars = message.chars();
    let mut sentence: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return "Docker gave no reason.".to_owned(),
    };
    if !sentence.ends_with(['.', '!', '?']) {
        sentence.push('.');
    }
    sentence
}

pub(crate) fn request_error(error: &BollardError) -> RequestError {
    match error {
        BollardError::DockerResponseServerError {
            status_code,
            message,
        } => match status_code {
            404 => RequestError::NotFound,
            409 => RequestError::Conflict(message.clone()),
            _ => RequestError::Other(message.clone()),
        },
        _ => match classify(error) {
            ConnectError::Other(message) => RequestError::Other(message),
            unreachable => RequestError::EngineUnreachable(unreachable),
        },
    }
}

/// Makes requests to the current engine. Share it behind an `Arc`.
///
/// It connects on the first request and keeps the connection, resolving the
/// endpoint the same way the container watcher does. A connection that
/// fails is dropped, so the next request connects again.
#[derive(Debug, Default)]
pub struct Client {
    engine: Mutex<Option<Engine>>,
}

impl Client {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the connection, so the next request connects again: after the
    /// engine went away, or to follow a changed endpoint.
    pub fn reset(&self) {
        *self.slot() = None;
    }

    /// Run `request` on the engine, connecting first if needed, and sort
    /// its error. An unreachable engine drops the connection.
    pub(crate) async fn request<T, F>(&self, request: F) -> Result<T, RequestError>
    where
        F: AsyncFnOnce(Engine) -> Result<T, BollardError>,
    {
        let engine = self.engine().await?;
        request(engine)
            .await
            .map_err(|error| self.sort_error(&error))
    }

    /// Sort a failed request's error. An unreachable engine also drops the
    /// connection, so the next request connects again.
    pub(crate) fn sort_error(&self, error: &BollardError) -> RequestError {
        let error = request_error(error);
        if let RequestError::EngineUnreachable(_) = error {
            self.reset();
        }
        error
    }

    pub(crate) async fn engine(&self) -> Result<Engine, RequestError> {
        if let Some(engine) = self.slot().clone() {
            return Ok(engine);
        }
        // Connect without holding the lock: the lock is synchronous, and two
        // requests racing to connect only cost one extra ping.
        let endpoint = Endpoint::resolve().map_err(RequestError::EngineUnreachable)?;
        let engine = Engine::connect(endpoint)
            .await
            .map_err(RequestError::EngineUnreachable)?;
        *self.slot() = Some(engine.clone());
        Ok(engine)
    }

    fn slot(&self) -> MutexGuard<'_, Option<Engine>> {
        // The slot only ever holds a whole value, so a panic elsewhere
        // cannot leave it half-written.
        self.engine.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    fn server_error(status_code: u16, message: &str) -> BollardError {
        BollardError::DockerResponseServerError {
            status_code,
            message: message.to_owned(),
        }
    }

    #[test]
    fn sorts_docker_errors() {
        assert_eq!(
            request_error(&server_error(404, "No such container: x")),
            RequestError::NotFound
        );
        assert_eq!(
            request_error(&server_error(409, "container x is not running")),
            RequestError::Conflict("container x is not running".to_owned())
        );
        assert_eq!(
            request_error(&server_error(500, "boom")),
            RequestError::Other("boom".to_owned())
        );
        let refused = BollardError::IOError {
            err: io::Error::from(io::ErrorKind::ConnectionRefused),
        };
        assert_eq!(
            request_error(&refused),
            RequestError::EngineUnreachable(ConnectError::EngineNotRunning)
        );
    }

    #[test]
    fn messages_read_as_sentences() {
        assert_eq!(
            RequestError::Conflict("container x is not running".to_owned()).to_string(),
            "Container x is not running."
        );
        assert_eq!(RequestError::Other("done.".to_owned()).to_string(), "Done.");
        assert_eq!(
            RequestError::Other(String::new()).to_string(),
            "Docker gave no reason."
        );
    }
}
