//! The one Tokio runtime that Docker work runs on.
//!
//! GPUI has its own executor, which runs futures on the UI thread and on its
//! own background threads, but bollard needs Tokio. So `main` starts one
//! multi-threaded Tokio runtime and gives GPUI a handle to it in a *global*:
//! a value of which the [`App`] holds exactly one, reachable from any
//! context with `cx.global::<T>()`. Work is spawned onto it, and results
//! come back over channels that GPUI tasks await.
//!
//! `main` owns the runtime itself, not GPUI, so that it outlives the event
//! loop: shells still open at quit are hung up after the loop ends.

use gpui_kit::{App, Global};
use tokio::runtime::{Builder, Handle, Runtime};

/// Start the runtime. Call once, in `main`.
pub fn start() -> std::io::Result<Runtime> {
    Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("tugboat-tokio")
        .enable_all()
        .build()
}

/// The runtime's handle, as a GPUI global.
pub struct Tokio(Handle);

impl Global for Tokio {}

impl Tokio {
    pub fn init(cx: &mut App, handle: Handle) {
        cx.set_global(Self(handle));
    }

    /// A handle for spawning onto the runtime.
    pub fn handle(cx: &App) -> Handle {
        cx.global::<Self>().0.clone()
    }
}
