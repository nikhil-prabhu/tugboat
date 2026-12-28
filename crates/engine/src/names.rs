//! The names Docker accepts for volumes and containers, checked before a
//! request so a form can say what is wrong while it is typed.

/// Why Docker would refuse `name` for a volume or a container, or `None`
/// when it is fine.
///
/// Docker's rule is `[a-zA-Z0-9][a-zA-Z0-9_.-]+`: at least two characters,
/// ASCII letters and digits, and `_`, `.` and `-` after the first.
/// Checked against Docker 29, which also gives the reasons below, less
/// plainly.
pub fn name_problem(name: &str) -> Option<String> {
    if let Some(bad) = name.chars().find(|&c| !allowed(c)) {
        let shown = if bad == ' ' {
            "spaces".to_owned()
        } else {
            format!("“{bad}”")
        };
        return Some(format!(
            "A name can't contain {shown}. Use the letters a to z, digits, and _ . -"
        ));
    }
    match name.chars().next() {
        None => Some("Type a name.".to_owned()),
        Some(first) if !first.is_ascii_alphanumeric() => {
            Some("A name must start with a letter or a digit.".to_owned())
        }
        Some(_) if name.len() < 2 => Some("A name needs at least two characters.".to_owned()),
        Some(_) => None,
    }
}

fn allowed(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_what_docker_accepts() {
        for name in ["ab", "ab-", "my_data.v2", "9lives", "A-B"] {
            assert_eq!(name_problem(name), None, "{name}");
        }
    }

    #[test]
    fn says_why_a_name_is_refused() {
        let problem = |name| name_problem(name).unwrap_or_default();
        assert_eq!(problem(""), "Type a name.");
        assert_eq!(problem("a"), "A name needs at least two characters.");
        assert_eq!(
            problem(".ab"),
            "A name must start with a letter or a digit."
        );
        assert_eq!(
            problem("-ab"),
            "A name must start with a letter or a digit."
        );
        assert!(problem("a/b").contains("“/”"));
        assert!(problem("a b").contains("spaces"));
        assert!(problem("é1").contains("“é”"));
    }
}
