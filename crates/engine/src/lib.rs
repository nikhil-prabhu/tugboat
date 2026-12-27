//! Docker access and domain types for Tugboat.
//!
//! This crate must not depend on GPUI, and `bollard` types must not leak out
//! of its public API.

mod connect;
mod container;
mod image_ref;
mod watch;

pub use connect::{ConnectError, Endpoint, Engine};
pub use container::{COMPOSE_PROJECT_LABEL, Container, ContainerState, PortMapping};
pub use watch::{WatchEvent, watch_containers};
