//! The one Tokio runtime that Docker work runs on.
//!
//! GPUI has its own executor, which runs futures on the UI thread and on its
//! own background threads, but bollard needs Tokio. So the app starts one
//! multi-threaded Tokio runtime and keeps it in a GPUI *global*: a value of
//! which the [`App`] holds exactly one, reachable from any context with
//! `cx.global::<T>()`. Work is spawned onto it, and results come back over
//! channels that GPUI tasks await.

use gpui_kit::{App, Global};
use tokio::runtime::{Builder, Handle, Runtime};

pub struct Tokio(Runtime);

impl Global for Tokio {}

impl Tokio {
    /// Start the runtime and store it as a global. Call once at startup.
    pub fn init(cx: &mut App) -> std::io::Result<()> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("tugboat-tokio")
            .enable_all()
            .build()?;
        cx.set_global(Self(runtime));
        Ok(())
    }

    /// A handle for spawning onto the runtime.
    pub fn handle(cx: &App) -> Handle {
        cx.global::<Self>().0.handle().clone()
    }
}
