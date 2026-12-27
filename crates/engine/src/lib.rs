//! Docker access and domain types for Tugboat.
//!
//! This crate must not depend on GPUI, and `bollard` types must not leak out
//! of its public API.

mod actions;
mod client;
mod connect;
mod container;
mod exec;
mod image_ref;
mod images;
mod inspect;
mod logs;
mod stats;
#[cfg(test)]
mod testing;
mod watch;

pub use actions::ContainerAction;
pub use client::{Client, RequestError};
pub use connect::{ConnectError, Endpoint, Engine};
pub use container::{COMPOSE_PROJECT_LABEL, Container, ContainerState, PortMapping};
pub use exec::{
    Shell, ShellControl, ShellError, ShellInput, ShellOutput, ShellStatus, TerminalSize,
};
pub use images::{Image, PruneReport, PullProgress};
pub use inspect::{ContainerDetails, MountDetails, NetworkDetails, PortDetails};
pub use logs::{LogLine, LogStart, LogStream, LogTime};
pub use stats::StatsSample;
pub use watch::{WatchEvent, watch_containers};
