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
mod names;
mod networks;
mod run;
mod stats;
mod subnet;
#[cfg(test)]
mod testing;
mod timestamp;
mod volumes;
mod watch;

pub use actions::ContainerAction;
pub use client::{Client, RequestError};
pub use connect::{ConnectError, Endpoint, Engine};
pub use container::{
    COMPOSE_PROJECT_LABEL, Container, ContainerState, NetworkAttachment, PortMapping, VolumeMount,
};
pub use exec::{
    Shell, ShellControl, ShellError, ShellInput, ShellOutput, ShellStatus, TerminalSize,
};
pub use images::{Image, PruneReport, PullProgress};
pub use inspect::{ContainerDetails, MountDetails, NetworkDetails, PortDetails};
pub use logs::{LogLine, LogStart, LogStream, LogTime};
pub use names::name_problem;
pub use networks::{Network, NewNetwork};
pub use run::{
    ImageDefaults, MountSource, NewContainer, NewMount, Protocol, PublishedPort, Restart,
    is_bare_shell, join_command, split_command,
};
pub use stats::{EngineResources, StatsSample};
pub use subnet::{Subnet, parse_gateway};
pub use volumes::Volume;
pub use watch::{WatchEvent, watch_containers};
