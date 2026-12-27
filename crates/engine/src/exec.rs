//! Interactive shells in containers, as `docker exec -it` runs them.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use bollard::errors::Error as BollardError;
use bollard::exec::{StartExecOptions, StartExecResults};
use bollard::models::ExecConfig;
use bollard::query_parameters::ResizeExecOptions;
use futures_util::StreamExt as _;
use tokio::io::{AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::client::{Client, RequestError};
use crate::connect::Engine;

/// The shells to try, in order.
const SHELLS: [&str; 2] = ["bash", "sh"];

/// Output chunks waiting for the reader. When they are not taken, the pump
/// stops reading from Docker, which stops reading from the container's
/// terminal, which holds the program back: memory stays bounded however
/// much a program writes.
const OUTPUT_CHUNKS: usize = 16;

/// The environment variable that marks every process of one session, so
/// that [`ShellControl::hang_up`] can find them.
const SESSION_VAR: &str = "TUGBOAT_SESSION";

/// Sends SIGHUP, then SIGKILL a second later, to every process whose
/// environment carries `$SESSION_VAR=$1`. `/proc/<pid>/environ` separates
/// entries with NUL bytes, hence `tr`. The script's own processes do not
/// carry the variable, so they are spared.
const HANG_UP: &str = r#"
pids() {
    for p in /proc/[0-9]*; do
        tr '\0' '\n' < "$p/environ" 2>/dev/null | grep -qx "TUGBOAT_SESSION=$1" && echo "${p#/proc/}"
    done
}
kill -HUP $(pids "$1") 2>/dev/null
sleep 1
kill -KILL $(pids "$1") 2>/dev/null
true
"#;

/// A terminal's size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub columns: u16,
    pub rows: u16,
}

/// Why a shell could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellError {
    /// The image has neither bash nor sh.
    NoShell,
    Request(RequestError),
}

impl fmt::Display for ShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoShell => f.write_str("This container has neither bash nor sh."),
            Self::Request(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ShellError {}

impl From<RequestError> for ShellError {
    fn from(error: RequestError) -> Self {
        Self::Request(error)
    }
}

/// A running shell, in three parts that can go to different owners.
pub struct Shell {
    pub output: ShellOutput,
    pub input: ShellInput,
    pub control: ShellControl,
}

/// What the shell writes. It ends when the shell exits.
pub struct ShellOutput {
    receiver: mpsc::Receiver<Vec<u8>>,
    _pump: AbortOnDrop,
}

impl ShellOutput {
    /// The next chunk, waiting for it; `None` once the shell's output ends.
    /// Blocks the thread, so it must not be called on an async runtime.
    pub fn blocking_recv(&mut self) -> Option<Vec<u8>> {
        self.receiver.blocking_recv()
    }

    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.receiver.recv().await
    }
}

/// The shell's standard input.
pub struct ShellInput {
    writer: Pin<Box<dyn AsyncWrite + Send>>,
}

impl ShellInput {
    /// Write `bytes` to the shell, waiting until Docker takes them all.
    pub async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes).await?;
        self.writer.flush().await
    }
}

/// Resize, read the exit code and hang up. Cheap to clone.
#[derive(Debug, Clone)]
pub struct ShellControl {
    engine: Engine,
    container: String,
    exec_id: String,
    marker: String,
}

/// Whether a shell still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellStatus {
    Running,
    /// Ended, with its exit code when Docker knows it.
    Exited(Option<i64>),
}

impl ShellControl {
    /// Tell the shell its terminal's new size.
    pub async fn resize(&self, size: TerminalSize) -> Result<(), RequestError> {
        let options = ResizeExecOptions {
            h: i32::from(size.rows),
            w: i32::from(size.columns),
        };
        self.engine
            .docker
            .resize_exec(&self.exec_id, options)
            .await
            .map_err(|error| crate::client::request_error(&error))
    }

    pub async fn status(&self) -> Result<ShellStatus, RequestError> {
        let inspect = self
            .engine
            .docker
            .inspect_exec(&self.exec_id)
            .await
            .map_err(|error| crate::client::request_error(&error))?;
        Ok(match inspect.running {
            Some(true) => ShellStatus::Running,
            _ => ShellStatus::Exited(inspect.exit_code),
        })
    }

    /// The exit code, once the shell has ended. Docker can mark the exec
    /// finished a moment after its output ends, so this asks a few times.
    pub async fn wait_exit(&self) -> Result<Option<i64>, RequestError> {
        for _ in 0..40 {
            if let ShellStatus::Exited(code) = self.status().await? {
                return Ok(code);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(None)
    }

    /// End the shell and everything it started, if it still runs.
    ///
    /// Docker keeps an exec running after its client disconnects, and has
    /// no request to stop one. So this runs a short second exec in the
    /// container that signals the session's processes, which carry a
    /// variable unique to the session. It acts only inside this container,
    /// as the shell's own user.
    pub async fn hang_up(&self) -> Result<(), RequestError> {
        if self.status().await? != ShellStatus::Running {
            return Ok(());
        }
        let command = ["sh", "-c", HANG_UP, "sh", &self.marker];
        run_to_end(&self.engine, &self.container, &command)
            .await
            .map(drop)
            .map_err(|error| crate::client::request_error(&error))
    }
}

impl Client {
    /// Open an interactive shell in the container: bash, or sh when it has
    /// no bash.
    pub async fn open_shell(
        &self,
        container: &str,
        size: TerminalSize,
    ) -> Result<Shell, ShellError> {
        let engine = self.engine().await?;
        let shell = find_shell(&engine, container, &SHELLS)
            .await
            .map_err(|error| self.sort_error(&error))?
            .ok_or(ShellError::NoShell)?;
        open(&engine, container, &[shell], size)
            .await
            .map_err(|error| self.sort_error(&error).into())
    }
}

/// The first of `shells` that runs in the container, if any.
async fn find_shell<'a>(
    engine: &Engine,
    container: &str,
    shells: &[&'a str],
) -> Result<Option<&'a str>, BollardError> {
    for shell in shells {
        // A missing program still starts an exec; it ends at once with
        // exit code 127 and the runtime's complaint as its output.
        if run_to_end(engine, container, &[shell, "-c", "true"]).await? == Some(0) {
            return Ok(Some(shell));
        }
    }
    Ok(None)
}

/// Run `command` in the container without a terminal, discard its output,
/// and return its exit code.
async fn run_to_end(
    engine: &Engine,
    container: &str,
    command: &[&str],
) -> Result<Option<i64>, BollardError> {
    let config = ExecConfig {
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        cmd: Some(command.iter().map(|part| (*part).to_owned()).collect()),
        ..Default::default()
    };
    let exec = engine.docker.create_exec(container, config).await?;
    if let StartExecResults::Attached { mut output, .. } =
        engine.docker.start_exec(&exec.id, None).await?
    {
        while output.next().await.is_some() {}
    }
    Ok(engine.docker.inspect_exec(&exec.id).await?.exit_code)
}

/// Start `command` in a terminal of `size`, attached.
async fn open(
    engine: &Engine,
    container: &str,
    command: &[&str],
    size: TerminalSize,
) -> Result<Shell, BollardError> {
    let marker = session_marker();
    let config = ExecConfig {
        attach_stdin: Some(true),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        tty: Some(true),
        // The size to start at, as [height, width], so the program never
        // sees a default 80 by 24 first.
        console_size: Some(vec![usize::from(size.rows), usize::from(size.columns)]),
        // Most images have no terminfo entry for Ghostty; this one they
        // have. It names only the terminfo entry: the emulator is the same.
        env: Some(vec![
            "TERM=xterm-256color".to_owned(),
            "COLORTERM=truecolor".to_owned(),
            format!("{SESSION_VAR}={marker}"),
        ]),
        cmd: Some(command.iter().map(|part| (*part).to_owned()).collect()),
        ..Default::default()
    };
    let exec = engine.docker.create_exec(container, config).await?;
    let options = StartExecOptions {
        detach: false,
        tty: true,
        output_capacity: None,
    };
    let StartExecResults::Attached { mut output, input } =
        engine.docker.start_exec(&exec.id, Some(options)).await?
    else {
        return Err(BollardError::DockerResponseServerError {
            status_code: 500,
            message: "Docker started the shell detached".to_owned(),
        });
    };

    let control = ShellControl {
        engine: engine.clone(),
        container: container.to_owned(),
        exec_id: exec.id,
        marker,
    };
    // Confirm the size now that the shell runs. A failure here is not
    // worth failing the session for: the next resize corrects it.
    let _ = control.resize(size).await;

    let (sender, receiver) = mpsc::channel(OUTPUT_CHUNKS);
    let pump = tokio::spawn(async move {
        while let Some(Ok(chunk)) = output.next().await {
            if sender.send(chunk.into_bytes().to_vec()).await.is_err() {
                break;
            }
        }
    });

    Ok(Shell {
        output: ShellOutput {
            receiver,
            _pump: AbortOnDrop(pump),
        },
        input: ShellInput { writer: input },
        control,
    })
}

/// A value no other session of this process, or of another one started at
/// another time, has.
fn session_marker() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|now| now.as_nanos())
        .unwrap_or_default();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{nanos:x}-{count}", std::process::id())
}

/// Aborts a Tokio task when dropped; Tokio tasks otherwise outlive their
/// handles.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bollard::models::ContainerCreateBody;
    use bollard::query_parameters::RemoveContainerOptions;

    use super::*;
    use crate::connect::Endpoint;

    const TEST_LABEL: &str = "tugboat.test";

    /// A running, labelled alpine container that a stop ends at once.
    async fn container(engine: &Engine) -> String {
        let created = engine
            .docker
            .create_container(
                None,
                ContainerCreateBody {
                    image: Some("alpine:latest".to_owned()),
                    cmd: Some(
                        ["sh", "-c", "trap 'exit 0' TERM; sleep 300 & wait"]
                            .map(str::to_owned)
                            .to_vec(),
                    ),
                    labels: Some(HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())])),
                    ..Default::default()
                },
            )
            .await
            .expect("create a test container");
        engine
            .docker
            .start_container(&created.id, None)
            .await
            .expect("start the test container");
        created.id
    }

    async fn remove(engine: &Engine, id: &str) {
        let options = RemoveContainerOptions {
            force: true,
            ..Default::default()
        };
        let _ = engine.docker.remove_container(id, Some(options)).await;
    }

    async fn engine() -> Engine {
        Engine::connect(Endpoint::resolve().expect("endpoint"))
            .await
            .expect("engine")
    }

    /// Everything the shell writes until it ends, as text.
    async fn read_all(output: &mut ShellOutput) -> String {
        let mut text = Vec::new();
        let read = async {
            while let Some(chunk) = output.recv().await {
                text.extend(chunk);
            }
        };
        tokio::time::timeout(Duration::from_secs(20), read)
            .await
            .expect("the shell ended");
        String::from_utf8_lossy(&text).into_owned()
    }

    const SIZE: TerminalSize = TerminalSize {
        columns: 100,
        rows: 30,
    };

    /// Needs a running engine and `alpine:latest`; pulls nothing:
    /// `cargo test -p tugboat-engine -- --ignored`.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn a_shell_runs_resizes_and_reports_its_exit_code() {
        let engine = engine().await;
        let id = container(&engine).await;

        let result = async {
            let client = Client::new();
            let mut shell = client.open_shell(&id, SIZE).await.expect("a shell");
            shell
                .input
                .write(b"stty size; exit 3\n")
                .await
                .expect("write");
            let text = read_all(&mut shell.output).await;
            let code = shell.control.wait_exit().await.expect("exit code");
            (text, code)
        }
        .await;

        remove(&engine, &id).await;
        let (text, code) = result;
        assert!(text.contains("30 100"), "no size in {text:?}");
        assert_eq!(code, Some(3));
    }

    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn a_missing_shell_is_reported() {
        let engine = engine().await;
        let id = container(&engine).await;
        let found = find_shell(&engine, &id, &["tugboat-no-such-shell"]).await;
        remove(&engine, &id).await;
        assert_eq!(found.expect("probe"), None);
    }

    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn hanging_up_ends_the_shell() {
        let engine = engine().await;
        let id = container(&engine).await;

        let result = async {
            let client = Client::new();
            let shell = client.open_shell(&id, SIZE).await.expect("a shell");
            let control = shell.control.clone();
            // Disconnect without exiting, as closing the tab does. Docker
            // 29 keeps the shell running then (checked on 2026-12-27),
            // which is why `hang_up` exists.
            drop(shell);
            tokio::time::sleep(Duration::from_secs(1)).await;
            control.hang_up().await.expect("hang up");
            control.status().await.expect("status")
        }
        .await;

        remove(&engine, &id).await;
        assert!(matches!(result, ShellStatus::Exited(_)), "{result:?}");
    }

    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn output_nobody_reads_holds_the_program_back() {
        let engine = engine().await;
        let id = container(&engine).await;

        let result = async {
            // 50 MB of output would take a few milliseconds without
            // backpressure.
            let command = ["head", "-c", "50000000", "/dev/zero"];
            let shell = open(&engine, &id, &command, SIZE).await.expect("open");
            tokio::time::sleep(Duration::from_secs(3)).await;
            let status = shell.control.status().await.expect("status");
            let control = shell.control.clone();
            drop(shell);
            control.hang_up().await.expect("hang up");
            status
        }
        .await;

        remove(&engine, &id).await;
        assert_eq!(result, ShellStatus::Running);
    }
}
