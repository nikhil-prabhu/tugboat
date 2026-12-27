//! The Logs tab's lines: capped, searchable, and indexed so the list can
//! draw only the rows on screen.

use std::collections::VecDeque;
use std::ops::Range;

use tugboat_engine::{LogLine, LogTime};

/// How many lines the tab keeps; older ones are dropped.
pub const LOG_CAP: usize = 10_000;

/// Each line is numbered as it arrives, so a line keeps its number when
/// older lines are dropped and the search results stay valid.
pub type Seq = u64;

pub struct LogBuffer {
    lines: VecDeque<LogLine>,
    cap: usize,
    /// The number of `lines[0]`.
    first: Seq,
    /// What the search box holds, lower-cased. Empty shows every line.
    query: String,
    /// With a query: the numbers of the lines that match, in order.
    matches: VecDeque<Seq>,
}

impl LogBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            cap,
            first: 0,
            query: String::new(),
            matches: VecDeque::new(),
        }
    }

    pub fn push(&mut self, batch: Vec<LogLine>) {
        for line in batch {
            let seq = self.first + self.lines.len() as Seq;
            if !self.query.is_empty() && !find(&line.text, &self.query).is_empty() {
                self.matches.push_back(seq);
            }
            self.lines.push_back(line);
        }
        let extra = self.lines.len().saturating_sub(self.cap);
        if extra > 0 {
            self.lines.drain(..extra);
            self.first += extra as Seq;
            while self.matches.front().is_some_and(|seq| *seq < self.first) {
                self.matches.pop_front();
            }
        }
    }

    /// The time of the newest line, to carry on from after a restart.
    pub fn last_time(&self) -> Option<LogTime> {
        self.lines.iter().rev().find_map(|line| line.time.clone())
    }

    /// Every line, ignoring the search.
    pub fn total(&self) -> usize {
        self.lines.len()
    }

    /// The number of the oldest line held.
    pub fn first_seq(&self) -> Seq {
        self.first
    }

    /// The line numbered `seq`, if it is still held.
    pub fn line(&self, seq: Seq) -> Option<&LogLine> {
        self.lines
            .get(usize::try_from(seq.checked_sub(self.first)?).ok()?)
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Search for `query`, ignoring ASCII case.
    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_ascii_lowercase();
        self.matches = if self.query.is_empty() {
            VecDeque::new()
        } else {
            (self.first..)
                .zip(&self.lines)
                .filter(|(_, line)| !find(&line.text, &self.query).is_empty())
                .map(|(seq, _)| seq)
                .collect()
        };
    }

    /// The rows shown: every line, or with a query only those that match.
    pub fn rows(&self) -> usize {
        if self.query.is_empty() {
            self.lines.len()
        } else {
            self.matches.len()
        }
    }

    /// The line on row `row`, and its number.
    pub fn row(&self, row: usize) -> Option<(Seq, &LogLine)> {
        let seq = if self.query.is_empty() {
            self.first + row as Seq
        } else {
            *self.matches.get(row)?
        };
        Some((seq, self.line(seq)?))
    }

    /// The first row showing line `seq` or a later one, to keep the view in
    /// place when the search changes.
    pub fn row_at_or_after(&self, seq: Seq) -> usize {
        if self.query.is_empty() {
            usize::try_from(seq.saturating_sub(self.first)).unwrap_or(usize::MAX)
        } else {
            self.matches.partition_point(|m| *m < seq)
        }
        .min(self.rows().saturating_sub(1))
    }

    /// The row with the longest text, which the list measures to know how
    /// wide it can scroll.
    pub fn widest_row(&self) -> Option<usize> {
        (0..self.rows()).max_by_key(|row| self.row(*row).map_or(0, |(_, line)| line.text.len()))
    }

    /// Where the query appears in a row's text.
    pub fn highlights(&self, text: &str) -> Vec<Range<usize>> {
        find(text, &self.query)
    }
}

/// Every place `query`, already lower-case, appears in `text`, ignoring
/// ASCII case. Lower-casing ASCII keeps every byte's place, and a valid
/// UTF-8 query cannot match from the middle of a character, so the ranges
/// fall on character boundaries of `text`.
fn find(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() || query.len() > text.len() {
        return Vec::new();
    }
    let text = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(query) {
        let start = from + at;
        found.push(start..start + query.len());
        from = start + query.len();
    }
    found
}

/// A count with thousands separated: `3,400`.
pub fn thousands(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (ix, digit) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Whether the list keeps following new lines, checked each time it is
/// drawn. Lines that just arrived have not been scrolled to yet, so they
/// keep it as it was; otherwise it follows while scrolled to the end, or
/// when everything fits (`at_end` is `None`).
pub fn keeps_following(following: bool, just_appended: bool, at_end: Option<bool>) -> bool {
    if just_appended {
        following
    } else {
        at_end.unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use tugboat_engine::LogStream;

    use super::*;

    fn line(text: &str) -> LogLine {
        LogLine {
            stream: LogStream::Stdout,
            time: None,
            text: text.to_owned(),
        }
    }

    fn texts(buffer: &LogBuffer) -> Vec<String> {
        (0..buffer.rows())
            .filter_map(|row| buffer.row(row).map(|(_, l)| l.text.clone()))
            .collect()
    }

    #[test]
    fn keeps_only_the_newest_lines() {
        let mut buffer = LogBuffer::new(3);
        buffer.push(["a", "b"].map(line).to_vec());
        buffer.push(["c", "d", "e"].map(line).to_vec());
        assert_eq!(texts(&buffer), ["c", "d", "e"]);
        assert_eq!(buffer.row(0).map(|(seq, _)| seq), Some(2));
    }

    #[test]
    fn search_filters_and_follows_new_and_dropped_lines() {
        let mut buffer = LogBuffer::new(4);
        buffer.push(
            ["GET /", "error: x", "GET /a", "Error again"]
                .map(line)
                .to_vec(),
        );
        buffer.set_query("ERROR");
        assert_eq!(texts(&buffer), ["error: x", "Error again"]);
        assert_eq!(buffer.total(), 4);

        // New lines are searched as they come; dropped ones leave.
        buffer.push(["third error", "GET /b"].map(line).to_vec());
        assert_eq!(texts(&buffer), ["Error again", "third error"]);

        buffer.set_query("");
        assert_eq!(buffer.rows(), 4);
    }

    #[test]
    fn finds_every_match_ignoring_case() {
        let mut buffer = LogBuffer::new(10);
        buffer.set_query("Ab");
        assert_eq!(buffer.highlights("abxAB ab"), [0..2, 3..5, 6..8]);
        // Non-ASCII text keeps its byte positions.
        assert_eq!(buffer.highlights("é ab"), vec![3..5]);
        buffer.set_query("");
        assert!(buffer.highlights("ab").is_empty());
    }

    #[test]
    fn finds_rows_to_return_to() {
        let mut buffer = LogBuffer::new(10);
        buffer.push(["a1", "b", "a2", "c", "a3"].map(line).to_vec());
        buffer.set_query("a");
        // Line 3 ("c") is not a match: the next match, "a3", is row 2.
        assert_eq!(buffer.row_at_or_after(3), 2);
        buffer.set_query("");
        assert_eq!(buffer.row_at_or_after(3), 3);
        assert_eq!(buffer.row_at_or_after(99), 4);
    }

    #[test]
    fn measures_the_widest_row() {
        let mut buffer = LogBuffer::new(10);
        assert_eq!(buffer.widest_row(), None);
        buffer.push(["a", "a long line", "ab"].map(line).to_vec());
        assert_eq!(buffer.widest_row(), Some(1));
    }

    #[test]
    fn separates_thousands() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(3_400), "3,400");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn following_stops_when_scrolled_up() {
        // Scrolled to the end, or nothing to scroll: follow.
        assert!(keeps_following(false, false, Some(true)));
        assert!(keeps_following(false, false, None));
        // Scrolled up: stop.
        assert!(!keeps_following(true, false, Some(false)));
        // New lines not scrolled to yet: no change.
        assert!(keeps_following(true, true, Some(false)));
        assert!(!keeps_following(false, true, Some(true)));
    }
}
