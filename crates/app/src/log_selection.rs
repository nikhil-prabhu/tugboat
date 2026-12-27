//! Selecting text in the Logs tab: which part of which lines is selected,
//! and the text that copies. No GPUI here, so it can be tested on its own.
//!
//! Points name a line by its number ([`Seq`]), not its row, so a selection
//! stays on its text while new lines arrive and old ones are dropped.

use std::ops::Range;

use tugboat_engine::LogLine;

use crate::log_buffer::{LogBuffer, Seq};

/// A place in the logs: a line, and a byte offset in its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LogPoint {
    pub seq: Seq,
    pub offset: usize,
}

impl LogPoint {
    pub fn new(seq: Seq, offset: usize) -> Self {
        Self { seq, offset }
    }
}

/// What a drag selects by: characters after a single click, words after a
/// double click, whole lines after a triple click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Char,
    Word,
    Line,
}

impl Unit {
    pub fn from_clicks(clicks: usize) -> Self {
        match clicks {
            0 | 1 => Self::Char,
            2 => Self::Word,
            _ => Self::Line,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSelection {
    unit: Unit,
    /// What the first click selected: an empty span for characters, else
    /// the word or line under it. The selection always contains it.
    origin: (LogPoint, LogPoint),
    /// The selected span, start before end.
    start: LogPoint,
    end: LogPoint,
}

impl LogSelection {
    /// Start a selection at `point`. `text` gives each line's text.
    pub fn begin<'a>(point: LogPoint, unit: Unit, text: impl Fn(Seq) -> Option<&'a str>) -> Self {
        let origin = span_at(point, unit, &text);
        Self {
            unit,
            origin,
            start: origin.0,
            end: origin.1,
        }
    }

    /// Every line in `lines`, which are `(number, length)` in order.
    pub fn lines(first: (Seq, usize), last: (Seq, usize)) -> Self {
        let (start, end) = (LogPoint::new(first.0, 0), LogPoint::new(last.0, last.1));
        Self {
            unit: Unit::Line,
            origin: (start, end),
            start,
            end,
        }
    }

    /// Move the free end to `point`, by the selection's unit.
    pub fn extend_to<'a>(&mut self, point: LogPoint, text: impl Fn(Seq) -> Option<&'a str>) {
        let (under_start, under_end) = span_at(point, self.unit, &text);
        if point < self.origin.0 {
            (self.start, self.end) = (under_start, self.origin.1);
        } else {
            (self.start, self.end) = (self.origin.0, under_end.max(self.origin.1));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    pub fn start(&self) -> LogPoint {
        self.start
    }

    pub fn end(&self) -> LogPoint {
        self.end
    }

    /// The selected bytes of line `seq`, whose text is `len` bytes long.
    pub fn span_on(&self, seq: Seq, len: usize) -> Option<Range<usize>> {
        if self.is_empty() || seq < self.start.seq || seq > self.end.seq {
            return None;
        }
        let from = if seq == self.start.seq {
            self.start.offset.min(len)
        } else {
            0
        };
        let to = if seq == self.end.seq {
            self.end.offset.min(len)
        } else {
            len
        };
        Some(from..to.max(from))
    }

    /// Whether the selection runs on past the end of line `seq`, so its
    /// line break is selected too.
    pub fn continues_after(&self, seq: Seq) -> bool {
        !self.is_empty() && seq >= self.start.seq && seq < self.end.seq
    }

    /// Keep to the lines still held, after older ones were dropped: `None`
    /// once every selected line is gone.
    pub fn trimmed(mut self, first_seq: Seq) -> Option<Self> {
        if self.end.seq < first_seq {
            return None;
        }
        let first = LogPoint::new(first_seq, 0);
        self.start = self.start.max(first);
        self.origin.0 = self.origin.0.max(first);
        self.origin.1 = self.origin.1.max(first);
        Some(self)
    }
}

/// What a click at `point` selects first.
fn span_at<'a>(
    point: LogPoint,
    unit: Unit,
    text: &impl Fn(Seq) -> Option<&'a str>,
) -> (LogPoint, LogPoint) {
    let line = text(point.seq).unwrap_or_default();
    let offset = floor_boundary(line, point.offset.min(line.len()));
    let at = |offset| LogPoint::new(point.seq, offset);
    match unit {
        Unit::Char => (at(offset), at(offset)),
        Unit::Word => {
            let word = word_at(line, offset);
            (at(word.start), at(word.end))
        }
        Unit::Line => (at(0), at(line.len())),
    }
}

fn floor_boundary(text: &str, mut offset: usize) -> usize {
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[derive(PartialEq)]
enum CharClass {
    Word,
    Space,
    Other,
}

fn class(c: char) -> CharClass {
    if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else if c.is_whitespace() {
        CharClass::Space
    } else {
        CharClass::Other
    }
}

/// The word around `offset`: a run of letters, digits and underscores, a
/// run of spaces, or one other character. At the end of the line, the
/// word before it.
fn word_at(text: &str, offset: usize) -> Range<usize> {
    let Some((at, c)) = text[offset..]
        .char_indices()
        .next()
        .map(|(ix, c)| (offset + ix, c))
        .or_else(|| text[..offset].char_indices().next_back())
    else {
        return offset..offset;
    };
    let kind = class(c);
    if kind == CharClass::Other {
        return at..at + c.len_utf8();
    }
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| class(*c) == kind)
        .last()
        .map_or(at, |(ix, _)| ix);
    let end = text[at..]
        .char_indices()
        .find(|(_, c)| class(*c) != kind)
        .map_or(text.len(), |(ix, _)| at + ix);
    start..end
}

/// A line as it copies: with its time first when timestamps are shown.
fn line_text(line: &LogLine, span: Range<usize>, timestamps: bool) -> String {
    let text = &line.text[span.clone()];
    match &line.time {
        // A line copied from its start gets its time, as the view shows it.
        Some(time) if timestamps && span.start == 0 => format!("{} {text}", time.display()),
        _ => text.to_owned(),
    }
}

/// The selected text of the rows shown, one line each.
pub fn selected_text(buffer: &LogBuffer, selection: &LogSelection, timestamps: bool) -> String {
    let first_row = buffer.row_at_or_after(selection.start().seq);
    let mut lines = Vec::new();
    for row in first_row..buffer.rows() {
        let Some((seq, line)) = buffer.row(row) else {
            break;
        };
        if seq > selection.end().seq {
            break;
        }
        if let Some(span) = selection.span_on(seq, line.text.len()) {
            lines.push(line_text(line, span, timestamps));
        }
    }
    lines.join("\n")
}

/// Every row shown, one line each.
pub fn all_text(buffer: &LogBuffer, timestamps: bool) -> String {
    (0..buffer.rows())
        .filter_map(|row| buffer.row(row))
        .map(|(_, line)| line_text(line, 0..line.text.len(), timestamps))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What is drawn behind each part of a line's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Match,
    Selected,
}

/// The search matches and the selected span of one line, as ranges that do
/// not overlap, in order. The selection wins where they meet.
pub fn marks(
    matches: &[Range<usize>],
    selected: Option<Range<usize>>,
) -> Vec<(Range<usize>, Mark)> {
    let selected = selected.filter(|span| !span.is_empty());
    let mut marks = Vec::new();
    for range in matches {
        match &selected {
            Some(span) if range.start < span.end && span.start < range.end => {
                if range.start < span.start {
                    marks.push((range.start..span.start, Mark::Match));
                }
                if span.end < range.end {
                    marks.push((span.end..range.end, Mark::Match));
                }
            }
            _ => marks.push((range.clone(), Mark::Match)),
        }
    }
    if let Some(span) = selected {
        marks.push((span, Mark::Selected));
    }
    marks.sort_by_key(|(range, _)| range.start);
    marks
}

#[cfg(test)]
mod tests {
    use tugboat_engine::LogStream;

    use super::*;

    const LINES: [&str; 3] = ["GET /a 200", "", "error: disk full"];

    fn text(seq: Seq) -> Option<&'static str> {
        LINES.get(usize::try_from(seq).ok()?).copied()
    }

    fn buffer() -> LogBuffer {
        let mut buffer = LogBuffer::new(10);
        buffer.push(
            LINES
                .iter()
                .map(|text| LogLine {
                    stream: LogStream::Stdout,
                    time: None,
                    text: (*text).to_owned(),
                })
                .collect(),
        );
        buffer
    }

    #[test]
    fn a_drag_selects_across_lines_in_either_direction() {
        let buffer = buffer();
        let mut selection = LogSelection::begin(LogPoint::new(0, 4), Unit::Char, text);
        assert!(selection.is_empty());
        selection.extend_to(LogPoint::new(2, 5), text);
        assert_eq!(selected_text(&buffer, &selection, false), "/a 200\n\nerror");
        assert_eq!(selection.span_on(1, 0), Some(0..0));
        assert!(selection.continues_after(1));
        assert!(!selection.continues_after(2));

        // Back past where it started.
        selection.extend_to(LogPoint::new(0, 0), text);
        assert_eq!(selected_text(&buffer, &selection, false), "GET ");
    }

    #[test]
    fn double_and_triple_clicks_select_words_and_lines() {
        let mut word = LogSelection::begin(LogPoint::new(2, 2), Unit::Word, text);
        assert_eq!(word.span_on(2, 16), Some(0..5));
        // Dragging on keeps whole words, and the first one.
        word.extend_to(LogPoint::new(2, 9), text);
        assert_eq!(word.span_on(2, 16), Some(0..11));
        word.extend_to(LogPoint::new(0, 9), text);
        assert_eq!(word.start(), LogPoint::new(0, 7));
        assert_eq!(word.end(), LogPoint::new(2, 5));

        let line = LogSelection::begin(LogPoint::new(0, 3), Unit::Line, text);
        assert_eq!(line.span_on(0, 10), Some(0..10));
    }

    #[test]
    fn finds_words_spaces_and_punctuation() {
        assert_eq!(word_at("error: disk", 2), 0..5);
        assert_eq!(word_at("error: disk", 5), 5..6);
        assert_eq!(word_at("a   b", 2), 1..4);
        // At the end, the word before.
        assert_eq!(word_at("disk", 4), 0..4);
        assert_eq!(word_at("", 0), 0..0);
        assert_eq!(word_at("é_1 x", 2), 0..4);
    }

    #[test]
    fn copies_only_the_rows_shown() {
        let mut buffer = buffer();
        buffer.set_query("e");
        let all = LogSelection::lines((0, 10), (2, 16));
        assert_eq!(
            selected_text(&buffer, &all, false),
            "GET /a 200\nerror: disk full"
        );
        assert_eq!(all_text(&buffer, false), "GET /a 200\nerror: disk full");
    }

    #[test]
    fn keeps_to_lines_still_held() {
        let mut selection = LogSelection::begin(LogPoint::new(1, 0), Unit::Char, text);
        selection.extend_to(LogPoint::new(3, 2), text);
        let trimmed = selection.clone().trimmed(2).expect("line 3 is still held");
        assert_eq!(trimmed.start(), LogPoint::new(2, 0));
        assert_eq!(selection.trimmed(4), None);
    }

    #[test]
    fn the_selection_wins_over_search_matches() {
        assert_eq!(
            marks(&[0..3, 5..9], Some(2..6)),
            [
                (0..2, Mark::Match),
                (2..6, Mark::Selected),
                (6..9, Mark::Match)
            ]
        );
        // An empty selection marks nothing.
        assert_eq!(
            marks(&[1..2, 4..6], Some(3..3)),
            [(1..2, Mark::Match), (4..6, Mark::Match)]
        );
    }
}
