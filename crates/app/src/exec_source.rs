//! The terminal adapter: a shell in a container, as a byte source for
//! gpui-cn's terminal.
//!
//! gpui-cn runs a terminal as an engine (Ghostty's parser and state) fed by
//! a [`ByteSource`]: something that produces the program's output and takes
//! its input. For a local shell that is a pty. Here it is a Docker exec
//! session, opened through the engine crate.
//!
//! Three loops run per session:
//! - output: a plain thread that waits for room in the terminal, then hands
//!   it the next chunk. Waiting there holds Docker back, and so the program.
//! - input: a Tokio task that writes queued keystrokes to Docker.
//! - resize: a Tokio task that forwards the latest grid size.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui_cn::terminal::{ByteHandle, ByteSink, ByteSource, ExitStatus, Viewport};
use gpui_kit::Global;
use tokio::runtime::{Handle, Runtime};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tugboat_engine::{Client, Shell, ShellControl, TerminalSize};

/// How many bytes of input may wait for Docker. Keystrokes are tiny; this
/// only matters for a large paste.
const INPUT_LIMIT: usize = 64 * 1024;

/// Every shell that may still run in a container, so that the ones left
/// open when the app quits can be hung up. Cheap to clone; a GPUI global.
#[derive(Clone, Default)]
pub struct OpenShells {
    shells: Arc<Mutex<HashMap<u64, ShellControl>>>,
    next: Arc<AtomicU64>,
}

impl Global for OpenShells {}

impl OpenShells {
    fn add(&self, control: ShellControl) -> u64 {
        let key = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.shells).insert(key, control);
        key
    }

    fn remove(&self, key: u64) {
        lock(&self.shells).remove(&key);
    }

    /// Hang up every shell still open, waiting at most `limit`. For `main`,
    /// after the event loop has ended.
    pub fn hang_up_all(&self, runtime: &Runtime, limit: Duration) {
        let controls: Vec<ShellControl> = lock(&self.shells).drain().map(|(_, c)| c).collect();
        if controls.is_empty() {
            return;
        }
        runtime.block_on(async {
            let mut hang_ups = JoinSet::new();
            for control in controls {
                hang_ups.spawn(async move { control.hang_up().await });
            }
            let _ = tokio::time::timeout(limit, hang_ups.join_all()).await;
        });
    }
}

/// A shell in `container`, opened when the terminal starts.
pub struct DockerExecSource {
    client: Arc<Client>,
    container: String,
    runtime: Handle,
    shells: OpenShells,
}

impl DockerExecSource {
    pub fn new(
        client: Arc<Client>,
        container: String,
        runtime: Handle,
        shells: OpenShells,
    ) -> Self {
        Self {
            client,
            container,
            runtime,
            shells,
        }
    }
}

fn size_of(viewport: Viewport) -> TerminalSize {
    TerminalSize {
        columns: viewport.columns(),
        rows: viewport.rows(),
    }
}

impl ByteSource for DockerExecSource {
    /// gpui-cn calls this on its engine's own thread, where blocking is
    /// fine, so the shell is opened right here, at the terminal's real size.
    /// An error, such as a container without a shell, becomes the
    /// terminal's failure message.
    fn start(
        self: Box<Self>,
        sink: ByteSink,
        viewport: Viewport,
    ) -> io::Result<Box<dyn ByteHandle>> {
        let Shell {
            mut output,
            mut input,
            control,
        } = self
            .runtime
            .block_on(self.client.open_shell(&self.container, size_of(viewport)))
            .map_err(io::Error::other)?;

        let key = self.shells.add(control.clone());
        let exit = Arc::new(Mutex::new(None));
        let closed = Arc::new(Notify::new());
        let budget = Arc::new(InputBudget::default());

        // Output. `wait_for_room` blocks while a megabyte waits for the
        // parser, and returns false once the terminal closes. While this
        // thread waits, nobody takes chunks from the shell's bounded
        // channel, so the engine stops reading from Docker.
        {
            let (sink, control, exit, closed) =
                (sink.clone(), control.clone(), exit.clone(), closed.clone());
            let shells = self.shells.clone();
            let runtime = self.runtime.clone();
            std::thread::Builder::new()
                .name("tugboat-exec-output".to_owned())
                .spawn(move || {
                    while sink.wait_for_room() {
                        // Wait for a chunk or for the terminal to close,
                        // whichever comes first.
                        let chunk = runtime.block_on(async {
                            tokio::select! {
                                chunk = output.recv() => Some(chunk),
                                () = closed.notified() => None,
                            }
                        });
                        match chunk {
                            Some(Some(chunk)) => {
                                if !sink.write(&chunk) {
                                    break;
                                }
                            }
                            // The shell's output ended: it exited, or the
                            // container stopped. gpui-cn asks for the exit
                            // status once, right after `finished`, so store
                            // it first.
                            Some(None) => {
                                let code = runtime.block_on(control.wait_exit()).ok().flatten();
                                let code = code.and_then(|code| i32::try_from(code).ok());
                                *lock(&exit) = Some(ExitStatus::new(code, None::<String>));
                                shells.remove(key);
                                sink.finished();
                                break;
                            }
                            None => break,
                        }
                    }
                })?;
        }

        // Input, in order, through an unbounded channel whose size the
        // budget bounds.
        let (input_sender, mut input_receiver) = mpsc::unbounded_channel::<Vec<u8>>();
        let writer = {
            let (sink, budget) = (sink.clone(), budget.clone());
            self.runtime.spawn(async move {
                while let Some(bytes) = input_receiver.recv().await {
                    if input.write(&bytes).await.is_err() {
                        break;
                    }
                    if budget.release(bytes.len()) {
                        sink.writable();
                    }
                }
            })
        };

        // Resizes, coalesced: only the latest size matters.
        let (size_sender, mut size_receiver) = watch::channel(size_of(viewport));
        let resizer = {
            let control = control.clone();
            self.runtime.spawn(async move {
                while size_receiver.changed().await.is_ok() {
                    let size = *size_receiver.borrow_and_update();
                    let _ = control.resize(size).await;
                }
            })
        };

        Ok(Box::new(DockerExecHandle {
            input: input_sender,
            budget,
            sink,
            size: size_sender,
            control,
            exit,
            closed,
            runtime: self.runtime,
            tasks: [writer, resizer],
            shells: self.shells,
            key,
        }))
    }
}

/// The engine's side of a running session.
struct DockerExecHandle {
    input: mpsc::UnboundedSender<Vec<u8>>,
    budget: Arc<InputBudget>,
    sink: ByteSink,
    size: watch::Sender<TerminalSize>,
    control: ShellControl,
    exit: Arc<Mutex<Option<ExitStatus>>>,
    closed: Arc<Notify>,
    runtime: Handle,
    tasks: [JoinHandle<()>; 2],
    shells: OpenShells,
    key: u64,
}

impl ByteHandle for DockerExecHandle {
    /// Queue what fits and return how much that was. After a short write,
    /// the input task calls `writable` once Docker took enough, and the
    /// engine writes the rest.
    fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        let taken = self.budget.take(bytes.len());
        if taken > 0 {
            self.input
                .send(bytes[..taken].to_vec())
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        }
        Ok(taken)
    }

    fn resize(&self, viewport: Viewport) -> io::Result<()> {
        // `send_replace` stores the size even when the task is gone.
        self.size.send_replace(size_of(viewport));
        Ok(())
    }

    fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        Ok(lock(&self.exit).clone())
    }

    /// Stop the loops and end the shell: Docker would keep it running.
    fn close(&self) {
        self.closed.notify_one();
        // Wake the engine in case it waits for `writable`.
        self.sink.writable();
        for task in &self.tasks {
            task.abort();
        }
        // Forget the shell only once it is hung up: if the app quits first,
        // `main` hangs it up instead.
        let (control, shells, key) = (self.control.clone(), self.shells.clone(), self.key);
        self.runtime.spawn(async move {
            let _ = control.hang_up().await;
            shells.remove(key);
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Counts the input bytes queued for Docker, so writes never block and the
/// queue stays bounded.
#[derive(Debug, Default)]
struct InputBudget {
    queued: AtomicUsize,
    /// A write was cut short and waits for `writable`.
    short: AtomicBool,
}

impl InputBudget {
    /// Reserve room for up to `len` bytes; returns how many fit. When not
    /// all of them fit, the next [`Self::release`] asks for a wake-up.
    fn take(&self, len: usize) -> usize {
        let taken = self.reserve(len);
        if taken == len {
            return taken;
        }
        self.short.store(true, Ordering::Release);
        // A release that ran between the reservation and the flag missed
        // the flag, and may have emptied the queue: reserve again. If this
        // finds room, the wake-up that follows is merely early, which is
        // harmless; if it does not, bytes are still queued, and their
        // release sees the flag.
        taken + self.reserve(len - taken)
    }

    fn reserve(&self, len: usize) -> usize {
        let mut taken = 0;
        // The input task may release bytes at the same moment, hence a
        // compare-and-swap loop rather than a load and a store.
        let _ = self
            .queued
            .try_update(Ordering::AcqRel, Ordering::Acquire, |queued| {
                taken = len.min(INPUT_LIMIT.saturating_sub(queued));
                Some(queued + taken)
            });
        taken
    }

    /// `len` bytes reached Docker. Returns whether a short write waits to
    /// be told there is room again.
    fn release(&self, len: usize) -> bool {
        self.queued.fetch_sub(len, Ordering::AcqRel);
        self.short.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::{INPUT_LIMIT, InputBudget};

    #[test]
    fn input_takes_what_fits_and_asks_to_be_woken() {
        let budget = InputBudget::default();
        assert_eq!(budget.take(10), 10);
        assert!(!budget.release(10), "a full write needs no wake-up");

        assert_eq!(budget.take(INPUT_LIMIT - 4), INPUT_LIMIT - 4);
        assert_eq!(budget.take(10), 4, "only the room left");
        assert_eq!(budget.take(1), 0);
        assert!(budget.release(INPUT_LIMIT), "the short write is woken");
        assert!(!budget.release(0), "only once");
        assert_eq!(budget.take(10), 10);
    }
}
