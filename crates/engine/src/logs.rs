//! A container's logs, as lines, followed as they are written.

use std::time::Duration;

use bollard::container::LogOutput;
use bollard::query_parameters::LogsOptions;
use futures_util::StreamExt as _;
use tokio::sync::mpsc;

use crate::client::{Client, RequestError};

/// Which output a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogStream {
    Stdout,
    Stderr,
    /// A container with a TTY has one combined output.
    Console,
}

/// When Docker received a line, to the nanosecond. Orders correctly, unlike
/// the RFC 3339 text, whose fraction of a second varies in length.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LogTime {
    /// `YYYY-MM-DDTHH:MM:SS`, in UTC.
    seconds: String,
    nanos: u32,
}

impl LogTime {
    /// Parse Docker's `2026-12-27T13:20:40.123456789Z`.
    fn parse(text: &str) -> Option<Self> {
        let text = text.strip_suffix('Z')?;
        let (seconds, fraction) = match text.split_once('.') {
            Some((seconds, fraction)) => (seconds, fraction),
            None => (text, ""),
        };
        if seconds.len() != 19
            || fraction.len() > 9
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let nanos = format!("{fraction:0<9}").parse().ok()?;
        Some(Self {
            seconds: seconds.to_owned(),
            nanos,
        })
    }

    /// The time as shown in the Logs tab: `2026-12-27 13:20:40.123`.
    pub fn display(&self) -> String {
        format!(
            "{}.{:03}",
            self.seconds.replace('T', " "),
            self.nanos / 1_000_000
        )
    }

    /// Seconds since 1970, for the `since` of a request.
    fn unix_seconds(&self) -> Option<i64> {
        let number = |range: std::ops::Range<usize>| self.seconds.get(range)?.parse::<i64>().ok();
        let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
        let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
        Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
    }
}

/// Days from 1970-01-01 to a date, by Howard Hinnant's algorithm.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// One line of a container's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub stream: LogStream,
    pub time: Option<LogTime>,
    /// Without its line ending or terminal escape codes.
    pub text: String,
}

/// Where to start reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogStart {
    /// The last lines written so far.
    Tail(usize),
    /// Only lines after this one, to carry on after a restart.
    After(LogTime),
}

/// How many lines a batch holds at most, and how long a line waits for
/// others to join its batch. Batches keep a chatty container from waking the
/// UI for every line.
const BATCH_LINES: usize = 500;
const BATCH_WAIT: Duration = Duration::from_millis(50);

impl Client {
    /// Read the container's logs from `start` and keep following them,
    /// sending lines in batches. Returns when the container stops, which
    /// ends Docker's stream, or when `batches` is dropped.
    ///
    /// The channel is bounded: while the receiver is behind, this stops
    /// reading, and Docker, which keeps the log, waits.
    pub async fn follow_logs(
        &self,
        id: &str,
        start: LogStart,
        batches: mpsc::Sender<Vec<LogLine>>,
    ) -> Result<(), RequestError> {
        let engine = self.engine().await?;
        let (tail, since, after) = match start {
            LogStart::Tail(lines) => (lines.to_string(), 0, None),
            // `since` counts whole seconds, so lines from the same second as
            // `after` come back too; they are skipped below.
            LogStart::After(time) => {
                let since = time.unix_seconds().and_then(|s| i32::try_from(s).ok());
                ("all".to_owned(), since.unwrap_or(0), Some(time))
            }
        };
        let options = LogsOptions {
            follow: true,
            stdout: true,
            stderr: true,
            since,
            until: 0,
            timestamps: true,
            tail,
        };
        let mut stream = engine.docker.logs(id, Some(options));
        let mut lines = LineSplitter::default();
        let mut batch = Vec::new();

        loop {
            // Wait as long as needed for the first line of a batch, then
            // only briefly for more.
            let next = if batch.is_empty() {
                stream.next().await
            } else {
                match tokio::time::timeout(BATCH_WAIT, stream.next()).await {
                    Ok(next) => next,
                    Err(_) => {
                        if batches.send(std::mem::take(&mut batch)).await.is_err() {
                            return Ok(());
                        }
                        continue;
                    }
                }
            };
            let Some(output) = next else { break };
            let output = output.map_err(|error| self.sort_error(&error))?;
            for line in lines.push(output) {
                if after
                    .as_ref()
                    .is_none_or(|after| line.time.as_ref() > Some(after))
                {
                    batch.push(line);
                }
            }
            if batch.len() >= BATCH_LINES && batches.send(std::mem::take(&mut batch)).await.is_err()
            {
                return Ok(());
            }
        }

        batch.extend(lines.finish());
        if !batch.is_empty() {
            let _ = batches.send(batch).await;
        }
        Ok(())
    }
}

/// Turns Docker's log messages into lines.
///
/// Without a TTY, each message bollard yields is one entry of Docker's log,
/// complete even when it has no newline: the last output before a program
/// exits often has none. With a TTY, the output is one byte stream, which
/// bollard splits at newlines over a Unix socket but not over TCP, so its
/// unfinished line waits for the rest.
#[derive(Debug, Default)]
struct LineSplitter {
    console: Vec<u8>,
}

impl LineSplitter {
    fn push(&mut self, output: LogOutput) -> Vec<LogLine> {
        let (stream, bytes) = match output {
            LogOutput::StdOut { message } => (LogStream::Stdout, message),
            LogOutput::StdErr { message } => (LogStream::Stderr, message),
            LogOutput::Console { message } => (LogStream::Console, message),
            LogOutput::StdIn { .. } => return Vec::new(),
        };
        if stream != LogStream::Console {
            let bytes = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
            return bytes
                .split(|&b| b == b'\n')
                .map(|line| parse_line(stream, line))
                .collect();
        }
        self.console.extend_from_slice(&bytes);
        let mut lines = Vec::new();
        while let Some(end) = self.console.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.console.drain(..=end).collect();
            lines.push(parse_line(stream, &line[..end]));
        }
        lines
    }

    /// The console's last line, unfinished when the stream ended.
    fn finish(&mut self) -> Option<LogLine> {
        let rest = std::mem::take(&mut self.console);
        (!rest.is_empty()).then(|| parse_line(LogStream::Console, &rest))
    }
}

/// One line as Docker sends it with timestamps: `<time> <text>`.
fn parse_line(stream: LogStream, bytes: &[u8]) -> LogLine {
    let text = String::from_utf8_lossy(bytes);
    let (time, rest) = match text.split_once(' ') {
        Some((time, rest)) => match LogTime::parse(time) {
            Some(time) => (Some(time), rest),
            None => (None, text.as_ref()),
        },
        None => match LogTime::parse(&text) {
            Some(time) => (Some(time), ""),
            None => (None, text.as_ref()),
        },
    };
    LogLine {
        stream,
        time,
        text: clean(rest),
    }
}

/// Make a line of terminal output plain text:
/// - a carriage return starts the line over, so a progress bar keeps only
///   its last state;
/// - escape codes (colours, cursor movement, titles) are dropped;
/// - tabs become spaces, to the next multiple of 8 columns;
/// - other control characters are dropped.
fn clean(line: &str) -> String {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let line = line.rsplit('\r').next().unwrap_or(line);
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut column = 0;
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // CSI: parameters and intermediates, then a final byte.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC, DCS and the like: up to BEL or ESC \.
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // Anything else is ESC and one character.
                _ => {}
            },
            '\t' => {
                let spaces = 8 - column % 8;
                out.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            c if c.is_control() => {}
            c => {
                out.push(c);
                column += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdout(text: &str) -> LogOutput {
        LogOutput::StdOut {
            message: text.as_bytes().to_vec().into(),
        }
    }

    #[test]
    fn times_parse_order_and_convert() {
        let a = LogTime::parse("2026-12-27T13:20:40.1Z").expect("time");
        let b = LogTime::parse("2026-12-27T13:20:40.12Z").expect("time");
        let c = LogTime::parse("2026-12-27T13:20:41Z").expect("time");
        assert!(a < b && b < c, "the shorter fraction is the earlier time");
        assert_eq!(b.display(), "2026-12-27 13:20:40.120");
        assert_eq!(c.unix_seconds(), Some(1_798_377_641));
        assert_eq!(
            LogTime::parse("1970-01-01T00:00:00Z").and_then(|t| t.unix_seconds()),
            Some(0)
        );
        assert_eq!(LogTime::parse("not a time"), None);
    }

    #[test]
    fn messages_become_lines() {
        let mut lines = LineSplitter::default();
        // Without a TTY, a message is a whole entry, newline or not.
        let out = lines.push(stdout("2026-12-27T13:20:40Z hello\n"));
        assert_eq!(out[0].text, "hello");
        assert_eq!(out[0].time, LogTime::parse("2026-12-27T13:20:40Z"));
        let out = lines.push(stdout("2026-12-27T13:20:41Z no newline"));
        assert_eq!(out[0].text, "no newline");
        let err = lines.push(LogOutput::StdErr {
            message: b"2026-12-27T13:20:43Z oops\n".to_vec().into(),
        });
        assert_eq!(err[0].stream, LogStream::Stderr);

        // A TTY's output may arrive in pieces.
        let console = |text: &str| LogOutput::Console {
            message: text.as_bytes().to_vec().into(),
        };
        assert!(lines.push(console("2026-12-27T13:20:44Z hel")).is_empty());
        let out = lines.push(console("lo\r\n2026-12-27T13:20:45Z thi"));
        assert_eq!(out[0].text, "hello");
        assert_eq!(out[0].stream, LogStream::Console);
        assert_eq!(lines.finish().map(|l| l.text), Some("thi".to_owned()));
    }

    #[test]
    fn terminal_output_becomes_plain_text() {
        assert_eq!(clean("\x1b[1;31merror\x1b[0m: bad"), "error: bad");
        assert_eq!(clean("10%\r50%\r100% done"), "100% done");
        assert_eq!(clean("line\r"), "line");
        assert_eq!(clean("\x1b]0;title\x07text"), "text");
        assert_eq!(clean("a\tb"), "a       b");
        assert_eq!(clean("bell\x07"), "bell");
    }

    async fn collect(client: &Client, id: &str, start: LogStart) -> Vec<LogLine> {
        let (sender, mut receiver) = mpsc::channel(8);
        let follow = client.follow_logs(id, start, sender);
        let read = async {
            let mut lines = Vec::new();
            while let Some(batch) = receiver.recv().await {
                lines.extend(batch);
            }
            lines
        };
        let (result, lines) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(follow, read)
        })
        .await
        .expect("the logs ended");
        result.expect("follow logs");
        lines
    }

    /// Needs a running engine and `alpine:latest`; pulls nothing:
    /// `cargo test -p tugboat-engine -- --ignored`.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn follows_logs_and_carries_on_after_a_restart() {
        use crate::testing;

        let engine = testing::engine().await;
        // Three lines, one on stderr, then the container exits, which ends
        // the stream.
        let id = testing::running(&engine, "echo one; echo two >&2; printf 'three'").await;
        let client = Client::new();

        let result = async {
            let first = collect(&client, &id, LogStart::Tail(100)).await;
            let last = first.last().and_then(|l| l.time.clone()).expect("a time");
            engine
                .docker
                .start_container(&id, None)
                .await
                .expect("start again");
            let after = collect(&client, &id, LogStart::After(last)).await;
            (first, after)
        }
        .await;

        testing::remove(&engine, &id).await;
        let (first, after) = result;
        let texts = |lines: &[LogLine]| lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>();
        // stdout and stderr arrive separately, so only each one's own order
        // is certain.
        let mut sorted = texts(&first);
        sorted.sort();
        assert_eq!(sorted, ["one", "three", "two"]);
        assert!(
            first
                .iter()
                .any(|l| l.text == "two" && l.stream == LogStream::Stderr)
        );
        // The second run's lines only: nothing from the first again.
        let mut sorted = texts(&after);
        sorted.sort();
        assert_eq!(sorted, ["one", "three", "two"]);
    }
}
