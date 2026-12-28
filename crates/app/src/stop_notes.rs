//! Why a container is not running, in words, for its page: how it ended,
//! and what that usually means. Docker gives only an exit code and, for a
//! start that failed, its own error.

use std::time::Duration;

use tugboat_engine::{ContainerDetails, ContainerState, is_bare_shell, join_command};

/// How long a run counts as "right after starting", the case that most
/// needs explaining.
const QUICK: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopNote {
    pub title: String,
    pub detail: Option<String>,
    /// A start that failed, or an exit that looks like a failure, rather
    /// than one that is routine.
    pub alarming: bool,
}

/// Such as `3 seconds`, `5 minutes` or `2 days`.
fn span(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (count, unit) = match seconds {
        0..60 => (seconds, "second"),
        60..3_600 => (seconds / 60, "minute"),
        3_600..86_400 => (seconds / 3_600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    match count {
        1 => format!("1 {unit}"),
        n => format!("{n} {unit}s"),
    }
}

/// The note for a container in `state`, from its inspection; `None`
/// while it runs, or before it was ever started.
pub fn stop_note(state: ContainerState, details: &ContainerDetails) -> Option<StopNote> {
    if matches!(
        state,
        ContainerState::Running | ContainerState::Paused | ContainerState::Restarting
    ) {
        return None;
    }
    if let Some(error) = &details.error {
        return Some(StopNote {
            title: "Docker couldn't start it".to_owned(),
            detail: Some(sentence(error)),
            alarming: true,
        });
    }
    if !matches!(state, ContainerState::Exited | ContainerState::Dead) {
        return None;
    }
    let code = details.exit_code.unwrap_or_default();
    let quick = details.ran_for.is_some_and(|ran| ran < QUICK);
    let when = match details.ran_for {
        Some(ran) if ran < Duration::from_secs(1) => " right after starting".to_owned(),
        Some(ran) if quick => format!(" {} after starting", span(ran)),
        Some(ran) => format!(" after running for {}", span(ran)),
        None => String::new(),
    };
    let command = join_command(&details.command);
    let named = if command.is_empty() {
        "Its command".to_owned()
    } else {
        format!("Its command, {command},")
    };
    let (detail, alarming) = if details.oom_killed {
        (
            "It ran out of memory, and the kernel stopped it.".to_owned(),
            true,
        )
    } else {
        match code {
            0 if quick && is_bare_shell(&details.command) && !details.open_stdin => (
                format!(
                    "{named} is a shell, which exits at once when it has no input. Run it \
                     with “Keep input open with a terminal” (docker run -it) to keep it running."
                ),
                true,
            ),
            0 if quick => (
                format!("{named} finished. A container runs only as long as its command does."),
                true,
            ),
            0 => (format!("{named} finished."), false),
            126 => (
                format!("{named} could not be run: it may not be executable."),
                true,
            ),
            127 => (format!("{named} was not found in the image."), true),
            // Killed (SIGKILL) and terminated (SIGTERM): how `docker stop`
            // and `docker kill` end a container.
            137 => (
                "It was killed (SIGKILL), as docker kill does, or docker stop when a container \
                 does not stop in time."
                    .to_owned(),
                quick,
            ),
            143 => ("It was asked to stop (SIGTERM).".to_owned(), quick),
            130 => ("It was interrupted (SIGINT).".to_owned(), quick),
            _ => (format!("{named} failed. Its logs may say why."), true),
        }
    };
    Some(StopNote {
        title: format!("Exited with code {code}{when}"),
        detail: Some(detail),
        alarming,
    })
}

/// Docker's errors start in lowercase and lack a full stop.
fn sentence(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let mut sentence: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return String::new(),
    };
    if !sentence.ends_with(['.', '!', '?']) {
        sentence.push('.');
    }
    sentence
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exited(code: i64, seconds: u64, command: &[&str]) -> ContainerDetails {
        ContainerDetails {
            exit_code: Some(code),
            ran_for: Some(Duration::from_secs(seconds)),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            ..Default::default()
        }
    }

    fn note(details: &ContainerDetails) -> StopNote {
        stop_note(ContainerState::Exited, details).expect("a note")
    }

    #[test]
    fn explains_a_shell_without_input() {
        let note = note(&exited(0, 0, &["/bin/sh"]));
        assert_eq!(note.title, "Exited with code 0 right after starting");
        assert!(note.detail.unwrap().contains("is a shell"));
        assert!(note.alarming);

        let kept_open = ContainerDetails {
            open_stdin: true,
            ..exited(0, 0, &["/bin/sh"])
        };
        assert!(
            !super::stop_note(ContainerState::Exited, &kept_open)
                .unwrap()
                .detail
                .unwrap()
                .contains("is a shell")
        );
    }

    #[test]
    fn tells_quick_exits_from_routine_ones() {
        let quick = note(&exited(0, 3, &["echo", "hi"]));
        assert_eq!(quick.title, "Exited with code 0 3 seconds after starting");
        assert!(quick.alarming);
        let routine = note(&exited(0, 7_200, &["backup"]));
        assert_eq!(
            routine.title,
            "Exited with code 0 after running for 2 hours"
        );
        assert!(!routine.alarming);
        let stopped = note(&exited(143, 86_400 * 3, &["nginx"]));
        assert!(!stopped.alarming);
        assert!(stopped.detail.unwrap().contains("SIGTERM"));
    }

    #[test]
    fn explains_failures() {
        assert!(
            note(&exited(127, 0, &["nope"]))
                .detail
                .unwrap()
                .contains("not found")
        );
        assert!(
            note(&exited(1, 0, &["app"]))
                .detail
                .unwrap()
                .contains("logs")
        );
        let oom = ContainerDetails {
            oom_killed: true,
            ..exited(137, 60, &["app"])
        };
        assert!(note(&oom).detail.unwrap().contains("memory"));
    }

    #[test]
    fn reports_a_failed_start_in_any_state() {
        let failed = ContainerDetails {
            error: Some("error mounting \"/nope\": no such file".to_owned()),
            ..Default::default()
        };
        let note = stop_note(ContainerState::Created, &failed).expect("a note");
        assert_eq!(note.title, "Docker couldn't start it");
        assert_eq!(
            note.detail.as_deref(),
            Some("Error mounting \"/nope\": no such file.")
        );
        assert!(note.alarming);
    }

    #[test]
    fn says_nothing_while_it_runs() {
        assert_eq!(
            stop_note(ContainerState::Running, &exited(0, 1, &["sh"])),
            None
        );
        assert_eq!(
            stop_note(ContainerState::Created, &ContainerDetails::default()),
            None
        );
    }
}
