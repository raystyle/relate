//! CSV text parsing: record and field splitting and the `LOAD CSV`
//! row-value construction. Pure functions over text — no filesystem or
//! policy concerns (those live in [`super::policy`]).

use std::iter::Peekable;
use std::str::CharIndices;

use relate_core::{Error, Result, Value};

/// The field terminator classified once so scanning and record-break rules
/// match over typed variants instead of inspecting raw characters.
#[derive(Clone, Copy)]
enum Terminator {
    /// `FIELDTERMINATOR '\n'`: every line is one record, and a `\n` inside an
    /// open quote ends the scan as unterminated.
    Newline,
    /// `FIELDTERMINATOR '\r'`: a lone `\r` ends a field (never a record),
    /// while a `\r\n` pair still breaks the record.
    CarriageReturn,
    /// Any other single-character field delimiter.
    Field(char),
}

impl Terminator {
    fn from_delim(delim: char) -> Self {
        match delim {
            '\n' => Self::Newline,
            '\r' => Self::CarriageReturn,
            other => Self::Field(other),
        }
    }

    fn matches(self, c: char) -> bool {
        match self {
            Self::Newline => c == '\n',
            Self::CarriageReturn => c == '\r',
            Self::Field(delim) => c == delim,
        }
    }
}

/// Position of [`QuoteScan`] inside the current CSV field.
enum FieldState {
    /// Before the first character of a field (where `"` opens quotes).
    Start,
    /// Inside a quoted field whose opening `"` sits at this byte offset.
    InQuotes(usize),
    /// Inside an unquoted field.
    Unquoted,
    /// After a quoted field's closing `"`: only the field delimiter, a record
    /// break, or EOF may follow; any other character is refused by
    /// [`scan_record`].
    AfterClose,
}

/// Where in a field a [`QuoteEvent::Data`] step was emitted.
#[derive(Clone, Copy)]
enum DataContext {
    /// Inside a quoted field whose opening `"` sits at this byte offset.
    InQuotes(usize),
    /// Inside an unquoted field.
    Unquoted,
    /// After a quoted field's closing `"`.
    AfterClose,
}

/// A decoded non-delimiter character emitted by [`QuoteScan`], distinguishing
/// line-break characters (with `\r\n` pairing resolved on `\r` only) from
/// ordinary characters.
#[derive(Clone, Copy)]
enum DataChar {
    Char(char),
    Lf,
    Cr { crlf: bool },
}

impl DataChar {
    fn as_char(self) -> char {
        match self {
            Self::Char(c) => c,
            Self::Lf => '\n',
            Self::Cr { .. } => '\r',
        }
    }
}

/// What ended a CSV field in [`QuoteEvent::FieldEnd`].
enum FieldBoundary {
    /// A field delimiter outside quotes at byte offset `at`; `crlf` is true
    /// only for a `\r\n` pair under [`Terminator::CarriageReturn`].
    Delimiter { at: usize, crlf: bool },
    /// End of input, carrying the opening quote's byte offset if a quoted
    /// field was still open.
    Eof { open: Option<usize> },
}

/// What one decoded step of [`QuoteScan`] produces.
enum QuoteEvent {
    /// One non-delimiter character at byte offset `at` (including decoded
    /// `""`, `\"`, and `\\` escapes, delimiters and newlines inside quotes,
    /// a stray `"` outside quotes that cannot open a field, and any character
    /// following a closing `"`).
    Data {
        at: usize,
        kind: DataChar,
        context: DataContext,
    },
    /// A field boundary: either the field delimiter outside quotes or end of
    /// input (`quoted` reports whether the field opened with `"`).
    FieldEnd {
        boundary: FieldBoundary,
        quoted: bool,
    },
}

/// The one quote-state rule (Neo4j's default `LOAD CSV` quoting,
/// `db.import.csv.legacy_quote_escaping = true`) shared by
/// [`RecordCursor::next_range`] and [`split_csv_line`], so the rule lives
/// once:
/// a `"` opens a quoted field only at a field start; inside quotes `""` and
/// `\"` are one literal `"`, `\\` is one literal `\`, any other `\` is
/// literal data, and a lone `"` closes the field; outside quotes backslashes
/// are always literal; every other character inside quotes — delimiter and
/// newline included — is field data. After the closing `"` only the delimiter
/// (or a record break) may follow: any other character is emitted under
/// [`DataContext::AfterClose`], which Neo4j refuses.
struct QuoteScan<'a> {
    chars: Peekable<CharIndices<'a>>,
    terminator: Terminator,
    state: FieldState,
}

impl<'a> QuoteScan<'a> {
    fn new(text: &'a str, terminator: Terminator) -> Self {
        Self {
            chars: text.char_indices().peekable(),
            terminator,
            state: FieldState::Start,
        }
    }

    /// Peek at the next unconsumed character in the input, if any.
    fn peek_char(&mut self) -> Option<char> {
        self.chars.peek().map(|&(_, ch)| ch)
    }

    /// True when `is_cr` and the next unconsumed character is `'\n'`. Only
    /// peeks the iterator for carriage returns that can form a `\r\n` break.
    fn crlf_follows(&mut self, is_cr: bool) -> bool {
        is_cr && self.peek_char() == Some('\n')
    }

    fn data(&mut self, at: usize, ch: char, context: DataContext) -> QuoteEvent {
        let kind = match ch {
            '\n' => DataChar::Lf,
            '\r' => DataChar::Cr {
                crlf: self.crlf_follows(!matches!(context, DataContext::InQuotes(_))),
            },
            other => DataChar::Char(other),
        };
        QuoteEvent::Data { at, kind, context }
    }

    fn delimiter(&mut self, at: usize, quoted: bool) -> QuoteEvent {
        let crlf = self.crlf_follows(matches!(self.terminator, Terminator::CarriageReturn));
        QuoteEvent::FieldEnd {
            boundary: FieldBoundary::Delimiter { at, crlf },
            quoted,
        }
    }

    /// Advance to the next decoded field character or boundary, consuming
    /// quote markers and two-character escapes (`""`, `\"`, `\\`) internally
    /// and emitting [`FieldBoundary::Eof`] once input is exhausted.
    fn next_event(&mut self) -> QuoteEvent {
        while let Some((i, c)) = self.chars.next() {
            match self.state {
                FieldState::InQuotes(open) => match (c, self.peek_char()) {
                    ('"', Some('"')) => {
                        self.chars.next();
                        return self.data(i, '"', DataContext::InQuotes(open));
                    }
                    ('"', _) => {
                        self.state = FieldState::AfterClose;
                    }
                    ('\\', Some(escaped @ ('"' | '\\'))) => {
                        self.chars.next();
                        return self.data(i, escaped, DataContext::InQuotes(open));
                    }
                    _ => return self.data(i, c, DataContext::InQuotes(open)),
                },
                FieldState::Start => {
                    if c == '"' {
                        self.state = FieldState::InQuotes(i);
                    } else if self.terminator.matches(c) {
                        return self.delimiter(i, false);
                    } else {
                        self.state = FieldState::Unquoted;
                        return self.data(i, c, DataContext::Unquoted);
                    }
                }
                FieldState::Unquoted => {
                    if self.terminator.matches(c) {
                        self.state = FieldState::Start;
                        return self.delimiter(i, false);
                    }
                    return self.data(i, c, DataContext::Unquoted);
                }
                FieldState::AfterClose => {
                    if self.terminator.matches(c) {
                        self.state = FieldState::Start;
                        return self.delimiter(i, true);
                    }
                    return self.data(i, c, DataContext::AfterClose);
                }
            }
        }
        let (quoted, open) = match self.state {
            FieldState::Start | FieldState::Unquoted => (false, None),
            FieldState::InQuotes(open) => (true, Some(open)),
            FieldState::AfterClose => (true, None),
        };
        QuoteEvent::FieldEnd {
            boundary: FieldBoundary::Eof { open },
            quoted,
        }
    }
}

/// The record-breaking cursor — this module's one record policy, in its
/// streaming form: one record at a time, so a consumer (the `LOAD CSV`
/// feed, ADR-0555) walks a source's records without ever holding them.
/// The cursor owns its text — an `Arc<str>` from the reader's memo — and
/// one cursor spans one source; the feed drops both when the source is
/// spent.
pub(crate) struct RecordCursor<S> {
    text: S,
    pos: usize,
}

impl<S: AsRef<str>> RecordCursor<S> {
    pub(crate) fn new(text: S) -> Self {
        Self { text, pos: 0 }
    }

    /// The next physical record, or `None` once the text is spent. The
    /// record is a slice of the cursor's own text — the consumer copies
    /// only what it keeps, so a record is never cloned on the way out
    /// (the cursor holds the text for the whole source). A quoted field
    /// still open when the text ends is an error ([`missing_end_quote`]):
    /// the record that would have swallowed the rest of the source is
    /// refused, never returned.
    pub(crate) fn next_record(&mut self, delim: char) -> Result<Option<&str>> {
        let text = self.text.as_ref();
        let Some((start, end, next)) = Self::next_range(text, self.pos, delim)? else {
            return Ok(None);
        };
        self.pos = next;
        Ok(Some(&text[start..end]))
    }

    /// How many records remain from the cursor's position whose text
    /// `keep` admits — the materializing feed's charge fact (ADR-0463),
    /// counted without materializing any of them. `keep` is the
    /// consumer's own "this record yields a row" policy, so the count
    /// bills exactly what the walk will build. A source whose last quoted
    /// field never closes fails the count with the walk's own error.
    pub(crate) fn remaining_records(
        &self,
        delim: char,
        keep: impl Fn(&str) -> bool,
    ) -> Result<usize> {
        let text = self.text.as_ref();
        let mut count = 0;
        let mut pos = self.pos;
        while let Some((start, end, next)) = Self::next_range(text, pos, delim)? {
            if keep(&text[start..end]) {
                count += 1;
            }
            pos = next;
        }
        Ok(count)
    }

    /// The next record's `(start, end, next_pos)` byte range from `pos` —
    /// the one scan [`Self::next_record`] and [`Self::remaining_records`]
    /// both drive, so the record-breaking policy lives once. A record ends
    /// at a `\r\n`, a `\n` or a lone `\r` outside quotes, each one break.
    /// A `\n` field terminator would make every line break a field end,
    /// collapsing the whole text into one record, so the terminator never
    /// doubles as the record break: [`scan_record`] still ends a record at
    /// the line's end and each record's cells then split on the terminator
    /// (the one-row-per-line, single-cell behavior). A `\r` terminator is
    /// a field end, never a break.
    fn next_range(text: &str, pos: usize, delim: char) -> Result<Option<(usize, usize, usize)>> {
        if pos >= text.len() {
            return Ok(None);
        }
        match scan_record(&text[pos..], delim) {
            // A record break outside quotes ends the record.
            RecordScan::Break { end, next } => Ok(Some((pos, pos + end, pos + next))),
            // A quoted field still open at the end of the text (or of the
            // line, with a `\n` terminator) is malformed input, not a final
            // record: reading on would have folded every following line
            // into one field.
            RecordScan::Open(offset) => Err(missing_end_quote(text, pos + offset)),
            // Text after a closing quote is malformed too, in the header
            // record and data records alike.
            RecordScan::AfterClose(offset) => Err(text_after_closing_quote(text, pos + offset)),
            // The final record without a line ending still counts.
            RecordScan::Closed => Ok(Some((pos, text.len(), text.len()))),
        }
    }
}

/// What one scan of `text` under the [`QuoteScan`] rule found.
enum RecordScan {
    /// A record break outside quotes: the record ends at byte offset `end`
    /// and the next one starts at `next` (a `\r\n` pair is one break).
    Break { end: usize, next: usize },
    /// The text ended with a quoted field still open; it opened at this
    /// byte offset.
    Open(usize),
    /// A character other than the delimiter or a record break followed a
    /// quoted field's closing quote, at this byte offset.
    AfterClose(usize),
    /// The text ended with every quoted field closed.
    Closed,
}

/// Build a [`RecordScan::Break`] at byte offset `at`, advancing 2 bytes for a
/// `\r\n` pair and 1 byte for a single `\n` or lone `\r`.
fn break_after(at: usize, crlf: bool) -> RecordScan {
    RecordScan::Break {
        end: at,
        next: at + if crlf { 2 } else { 1 },
    }
}

/// Classify a [`QuoteEvent`] for [`scan_record`] under `terminator`: a record
/// break outside quotes (`\n`, `\r\n`, or lone `\r` when not
/// [`Terminator::CarriageReturn`]), a `\n` ending an open quote under
/// [`Terminator::Newline`], trailing text after a closing quote, or EOF.
fn record_decision(event: QuoteEvent, terminator: Terminator) -> Option<RecordScan> {
    match event {
        QuoteEvent::Data { at, kind, context } => match context {
            DataContext::InQuotes(open) => (matches!(kind, DataChar::Lf)
                && matches!(terminator, Terminator::Newline))
            .then_some(RecordScan::Open(open)),
            DataContext::Unquoted | DataContext::AfterClose => match kind {
                DataChar::Lf => Some(break_after(at, false)),
                DataChar::Cr { crlf } => Some(break_after(at, crlf)),
                DataChar::Char(_) if matches!(context, DataContext::AfterClose) => {
                    Some(RecordScan::AfterClose(at))
                }
                DataChar::Char(_) => None,
            },
        },
        QuoteEvent::FieldEnd {
            boundary: FieldBoundary::Delimiter { at, crlf },
            ..
        } => match terminator {
            Terminator::Newline => Some(break_after(at, false)),
            Terminator::CarriageReturn if crlf => Some(break_after(at, true)),
            Terminator::CarriageReturn | Terminator::Field(_) => None,
        },
        QuoteEvent::FieldEnd {
            boundary: FieldBoundary::Eof { open },
            ..
        } => Some(open.map_or(RecordScan::Closed, RecordScan::Open)),
    }
}

/// The one record scan: walk `text` under the [`QuoteScan`] rule to the
/// first record break outside quotes (`\r\n`, `\n`, or lone `\r` when
/// `delim != '\r'`), or to its end, remembering where the quoted field now
/// open began. With a `'\n'` terminator a line is its own record, so a `\n`
/// also ends the scan inside an open quote, which cannot carry past the line.
/// [`RecordCursor::next_range`] reads it, so the quote rule and the
/// open-field fact live once.
fn scan_record(text: &str, delim: char) -> RecordScan {
    let terminator = Terminator::from_delim(delim);
    let mut scan = QuoteScan::new(text, terminator);
    loop {
        if let Some(decision) = record_decision(scan.next_event(), terminator) {
            return decision;
        }
    }
}

/// The character position of byte offset `offset`, counted from the start
/// of the source — the one position policy both refusals report.
fn char_position(text: &str, offset: usize) -> usize {
    text[..offset].chars().count()
}

/// The refusal of a quoted field that never closes: Neo4j's wording
/// (`22NAD`, "missing end quote in CSV field"), with the character position
/// of the field's opening quote counted from the start of the source. The
/// message carries neither the source nor any of its text (ADR-0081's
/// no-leak rule) — the position is what lets the author find the field.
fn missing_end_quote(text: &str, quote_open: usize) -> Error {
    let position = char_position(text, quote_open);
    Error::execution(format!(
        "LOAD CSV field has no closing quote: Missing end quote at position {position}"
    ))
}

/// The refusal of a character after a quoted field's closing quote: Neo4j's
/// wording, with the character position of the offending character counted
/// from the start of the source. Like [`missing_end_quote`] it carries no
/// source text (ADR-0081's no-leak rule).
fn text_after_closing_quote(text: &str, offending: usize) -> Error {
    let position = char_position(text, offending);
    Error::execution(format!(
        "LOAD CSV field has text after its closing quote: Characters after an \
         ending quote in a CSV field are not supported at position {position}"
    ))
}

/// Split one CSV record on `delim`, honoring Neo4j's default double-quoting:
/// a field starting with `"` runs to the closing `"` with delimiters and
/// newlines literal inside; inside quotes `""` and `\"` are one `"` and `\\`
/// is one `\` (every other backslash stays literal, as do all backslashes
/// outside quotes).
/// Records come from [`RecordCursor`], which finds the record breaks with
/// the same [`QuoteScan`] rule, and a record whose quote never closes or has
/// trailing text after a closing quote is refused there
/// ([`missing_end_quote`], [`text_after_closing_quote`]), so this splitter
/// only ever sees terminated quotes from `LOAD CSV`; given a stray open quote
/// or trailing text directly it keeps whatever was read (no silent data loss).
/// Leading/trailing spaces outside quotes are kept, matching the unquoted
/// splitter's behavior. An empty unquoted field is `None` — Neo4j reads it
/// as `null` — while a quoted empty field (`""`) is the empty string.
pub(crate) fn split_csv_line(line: &str, delim: char) -> Vec<Option<String>> {
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut scan = QuoteScan::new(line, Terminator::from_delim(delim));
    loop {
        match scan.next_event() {
            QuoteEvent::Data { kind, .. } => cur.push(kind.as_char()),
            QuoteEvent::FieldEnd { boundary, quoted } => {
                cells.push(field(std::mem::take(&mut cur), quoted));
                if matches!(boundary, FieldBoundary::Eof { .. }) {
                    return cells;
                }
            }
        }
    }
}

fn field(text: String, quoted: bool) -> Option<String> {
    (quoted || !text.is_empty()).then_some(text)
}

/// Split the `WITH HEADERS` header record into its names. An empty header
/// cell names the empty-string key (Neo4j's `keys()` reports `''`), quoted
/// or not.
pub(crate) fn split_csv_header(line: &str, delim: char) -> Vec<String> {
    split_csv_line(line, delim)
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect()
}

/// Resolve the `FIELDTERMINATOR` literal to the split delimiter. The
/// terminator must be exactly one character; a longer or empty string is a
/// type error rather than a silent truncation to its first character. The
/// parser already guarantees a string literal (relate-parser
/// `parse_load_csv`), but not its width — that is a property of the value,
/// so the check stays here at execution time rather than in the front-end's
/// lexical-shape validation.
pub(crate) fn field_terminator_char(field_terminator: Option<&str>) -> Result<char> {
    match field_terminator {
        None => Ok(','),
        Some(s) => {
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(c),
                _ => Err(Error::ty(
                    "LOAD CSV FIELDTERMINATOR must be exactly one character",
                )),
            }
        }
    }
}

/// Zip header names with row cells under the ragged-row width rule
/// (docs/api/cli/spec.md): a row with fewer cells than the header maps the
/// missing names to `null` — Neo4j's `LOAD CSV WITH HEADERS` semantics —
/// as does an empty unquoted cell, and extra cells past the header width
/// are dropped, so the row map is keyed by exactly the header names.
fn zip_with_header_nulls<'a>(
    headers: &'a [String],
    cells: &'a [Option<String>],
) -> impl Iterator<Item = (&'a String, Value)> + 'a {
    headers
        .iter()
        .enumerate()
        .map(|(i, key)| (key, cell_value(cells.get(i).and_then(Option::as_deref))))
}

fn cell_value(cell: Option<&str>) -> Value {
    cell.map_or(Value::Null, |text| Value::String(text.into()))
}

/// Build the `LOAD CSV` row value for one parsed record: a `Map` keyed by
/// the header row under `WITH HEADERS` (ragged rows follow
/// [`zip_with_header_nulls`]), a `List` of every cell otherwise — list
/// rows keep their natural width, never padded or truncated.
pub(crate) fn record_value(headers: Option<&[String]>, cells: Vec<Option<String>>) -> Value {
    match headers {
        Some(headers) => Value::map(
            zip_with_header_nulls(headers, &cells)
                .map(|(key, value)| (key.clone(), value))
                .collect::<relate_core::ValueMap>(),
        ),
        None => Value::List(
            cells
                .into_iter()
                .map(|c| cell_value(c.as_deref()))
                .collect::<Vec<_>>()
                .into(),
        ),
    }
}

#[cfg(test)]
mod tests;
